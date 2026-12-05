use crate::xml::{normalize_zip_path, resolve_rels_target};
use quick_xml::events::Event;
use quick_xml::Reader;
use sovereign_types::{Result, SovereignError};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

const FORBIDDEN_EXTENSIONS: &[&str] = &[
    ".bin", ".exe", ".dll", ".bat", ".cmd", ".vbs", ".ps1", ".sh", ".scr", ".msi", ".com", ".jar",
];

const FORBIDDEN_PART_FRAGMENTS: &[&str] = &[
    "vbaproject.bin",
    "vbadata.xml",
    "activex",
    "customui/customui.xml",
];

const FORBIDDEN_SCHEMES: &[&str] = &[
    "http://",
    "https://",
    "ftp://",
    "file://",
    "javascript:",
    "data:",
    "vbscript:",
    "ms-appx:",
];

/// Reopens an OOXML package file (`.xlsx`, `.docx`, `.pptx`), checks
/// `[Content_Types].xml`, verifies every `.xml` and `.rels` part is
/// well-formed XML, and verifies every relationship `Target` resolves inside
/// the ZIP archive.
pub fn validate_ooxml(path: &Path) -> Result<()> {
    let file = File::open(path).map_err(|e| {
        SovereignError::Io(format!(
            "failed to open OOXML file '{}': {e}",
            path.display()
        ))
    })?;
    let archive = ZipArchive::new(file).map_err(|e| {
        SovereignError::InvalidInput(format!("invalid ZIP archive '{}': {e}", path.display()))
    })?;
    validate_archive(archive)
}

/// Validates an in-memory OOXML package buffer with the same checks as [`validate_ooxml`].
pub fn validate_ooxml_bytes(bytes: &[u8]) -> Result<()> {
    let archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| SovereignError::InvalidInput(format!("invalid ZIP archive bytes: {e}")))?;
    validate_archive(archive)
}

const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_ZIP_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: usize = 64 * 1024 * 1024;

fn validate_archive<R: Read + std::io::Seek>(mut archive: ZipArchive<R>) -> Result<()> {
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(SovereignError::InvalidInput(format!(
            "OOXML archive exceeds {MAX_ZIP_ENTRIES} entry limit"
        )));
    }
    let mut entries: HashMap<String, Vec<u8>> = HashMap::with_capacity(archive.len());
    let mut total_bytes: usize = 0;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            SovereignError::InvalidInput(format!("failed reading ZIP entry #{i}: {e}"))
        })?;
        let raw_name = entry.name().to_string();
        if raw_name.ends_with('/') {
            continue;
        }
        if raw_name.contains("..") || raw_name.starts_with('/') || raw_name.starts_with('\\') {
            return Err(SovereignError::InvalidInput(format!(
                "invalid ZIP entry path: '{raw_name}'"
            )));
        }
        let norm = normalize_zip_path(&raw_name);
        let lower = norm.to_ascii_lowercase();
        for ext in FORBIDDEN_EXTENSIONS {
            if lower.ends_with(ext) {
                return Err(SovereignError::PolicyDenied(format!(
                    "forbidden binary/script part in OOXML: '{norm}'"
                )));
            }
        }
        for frag in FORBIDDEN_PART_FRAGMENTS {
            if lower == *frag || lower.contains(frag) {
                return Err(SovereignError::PolicyDenied(format!(
                    "forbidden macro/ActiveX part in OOXML: '{norm}'"
                )));
            }
        }

        let cap = usize::try_from(entry.size())
            .unwrap_or(MAX_ZIP_ENTRY_BYTES)
            .min(MAX_ZIP_ENTRY_BYTES);
        let mut buf = Vec::with_capacity(cap);
        (&mut entry)
            .take((MAX_ZIP_ENTRY_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| {
                SovereignError::Io(format!("failed decompressing ZIP entry '{norm}': {e}"))
            })?;
        if buf.len() > MAX_ZIP_ENTRY_BYTES {
            return Err(SovereignError::InvalidInput(format!(
                "ZIP entry '{norm}' exceeds {MAX_ZIP_ENTRY_BYTES}-byte decompression limit"
            )));
        }
        total_bytes = total_bytes
            .checked_add(buf.len())
            .filter(|t| *t <= MAX_ZIP_TOTAL_BYTES)
            .ok_or_else(|| {
                SovereignError::InvalidInput(format!(
                    "OOXML archive exceeds {MAX_ZIP_TOTAL_BYTES}-byte total decompression limit"
                ))
            })?;
        entries.insert(norm, buf);
    }

    // 1. Check mandatory [Content_Types].xml and _rels/.rels
    let ct_bytes = entries.get("[Content_Types].xml").ok_or_else(|| {
        SovereignError::InvalidInput("missing mandatory '[Content_Types].xml'".into())
    })?;
    if !entries.contains_key("_rels/.rels") {
        return Err(SovereignError::InvalidInput(
            "missing mandatory '_rels/.rels'".into(),
        ));
    }

    let ct_xml = std::str::from_utf8(ct_bytes).map_err(|e| {
        SovereignError::InvalidInput(format!("'[Content_Types].xml' is not valid UTF-8: {e}"))
    })?;
    let entry_names: HashSet<String> = entries.keys().cloned().collect();
    validate_content_types(ct_xml, &entry_names)?;

    // 2. Verify every .xml and .rels entry is well-formed XML, and every .rels Target resolves inside the ZIP
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();

    for key in keys {
        let lower = key.to_ascii_lowercase();
        if lower.ends_with(".xml") || lower.ends_with(".rels") {
            let xml_str = std::str::from_utf8(&entries[key]).map_err(|e| {
                SovereignError::InvalidInput(format!("XML part '{key}' is not valid UTF-8: {e}"))
            })?;
            verify_xml_well_formed(xml_str, key)?;

            if lower.ends_with(".rels") {
                validate_rels_part(xml_str, key, &entry_names)?;
            }
        }
    }

    Ok(())
}

fn verify_xml_well_formed(xml: &str, part_name: &str) -> Result<()> {
    if xml.trim().is_empty() {
        return Err(SovereignError::InvalidInput(format!(
            "XML part '{part_name}' is empty"
        )));
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = true;
    reader.config_mut().check_comments = true;

    let mut depth: usize = 0;
    let mut saw_root = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) => {
                saw_root = true;
                depth += 1;
            }
            Ok(Event::Empty(_)) => {
                saw_root = true;
            }
            Ok(Event::End(_)) => {
                depth = depth.checked_sub(1).ok_or_else(|| {
                    SovereignError::InvalidInput(format!(
                        "unexpected closing tag in XML part '{part_name}'"
                    ))
                })?;
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => {
                return Err(SovereignError::InvalidInput(format!(
                    "malformed XML in '{part_name}': {e}"
                )));
            }
        }
    }

    if !saw_root || depth != 0 {
        return Err(SovereignError::InvalidInput(format!(
            "incomplete or unbalanced XML root in '{part_name}'"
        )));
    }

    Ok(())
}

fn validate_content_types(ct_xml: &str, entries: &HashSet<String>) -> Result<()> {
    verify_xml_well_formed(ct_xml, "[Content_Types].xml")?;

    let mut reader = Reader::from_str(ct_xml);
    let mut saw_types = false;
    let mut default_exts: HashSet<String> = HashSet::new();
    let mut override_parts: HashSet<String> = HashSet::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let local = e.local_name();
                match local.as_ref() {
                    b"Types" => {
                        saw_types = true;
                    }
                    b"Default" => {
                        let mut ext = None;
                        let mut content_type = None;
                        for attr in e.attributes() {
                            let attr = attr.map_err(|err| {
                                SovereignError::InvalidInput(format!(
                                    "invalid attribute in '[Content_Types].xml': {err}"
                                ))
                            })?;
                            let val = attr
                                .decode_and_unescape_value(reader.decoder())
                                .map_err(|err| {
                                    SovereignError::InvalidInput(format!(
                                        "invalid attribute value in '[Content_Types].xml': {err}"
                                    ))
                                })?
                                .into_owned();
                            match attr.key.local_name().as_ref() {
                                b"Extension" => ext = Some(val.to_ascii_lowercase()),
                                b"ContentType" => content_type = Some(val),
                                _ => {}
                            }
                        }
                        let ext = ext.filter(|s| !s.is_empty()).ok_or_else(|| {
                            SovereignError::InvalidInput(
                                "Default entry in '[Content_Types].xml' missing Extension".into(),
                            )
                        })?;
                        if content_type.as_deref().unwrap_or("").is_empty() {
                            return Err(SovereignError::InvalidInput(format!(
                                "Default extension '{ext}' in '[Content_Types].xml' missing ContentType"
                            )));
                        }
                        default_exts.insert(ext);
                    }
                    b"Override" => {
                        let mut part_name = None;
                        let mut content_type = None;
                        for attr in e.attributes() {
                            let attr = attr.map_err(|err| {
                                SovereignError::InvalidInput(format!(
                                    "invalid attribute in '[Content_Types].xml': {err}"
                                ))
                            })?;
                            let val = attr
                                .decode_and_unescape_value(reader.decoder())
                                .map_err(|err| {
                                    SovereignError::InvalidInput(format!(
                                        "invalid attribute value in '[Content_Types].xml': {err}"
                                    ))
                                })?
                                .into_owned();
                            match attr.key.local_name().as_ref() {
                                b"PartName" => part_name = Some(val),
                                b"ContentType" => content_type = Some(val),
                                _ => {}
                            }
                        }
                        let raw_part = part_name.filter(|s| !s.is_empty()).ok_or_else(|| {
                            SovereignError::InvalidInput(
                                "Override entry in '[Content_Types].xml' missing PartName".into(),
                            )
                        })?;
                        if content_type.as_deref().unwrap_or("").is_empty() {
                            return Err(SovereignError::InvalidInput(format!(
                                "Override PartName '{raw_part}' missing ContentType"
                            )));
                        }
                        let norm = normalize_zip_path(&raw_part);
                        if !entries.contains(&norm) {
                            return Err(SovereignError::InvalidInput(format!(
                                "[Content_Types].xml Override '{raw_part}' does not exist in ZIP"
                            )));
                        }
                        override_parts.insert(norm);
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => {
                return Err(SovereignError::InvalidInput(format!(
                    "failed parsing '[Content_Types].xml': {e}"
                )));
            }
        }
    }

    if !saw_types {
        return Err(SovereignError::InvalidInput(
            "'[Content_Types].xml' missing <Types> root element".into(),
        ));
    }

    for entry in entries {
        if entry == "[Content_Types].xml" {
            continue;
        }
        if override_parts.contains(entry) {
            continue;
        }
        let ext = entry.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if !default_exts.contains(&ext) {
            return Err(SovereignError::InvalidInput(format!(
                "ZIP part '{entry}' has no matching Default or Override in '[Content_Types].xml'"
            )));
        }
    }

    Ok(())
}

fn validate_rels_part(rels_xml: &str, rels_path: &str, entries: &HashSet<String>) -> Result<()> {
    let mut reader = Reader::from_str(rels_xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"Relationship" {
                    let mut target = None;
                    let mut target_mode = None;
                    for attr in e.attributes() {
                        let attr = attr.map_err(|err| {
                            SovereignError::InvalidInput(format!(
                                "invalid attribute in '{rels_path}': {err}"
                            ))
                        })?;
                        let val = attr
                            .decode_and_unescape_value(reader.decoder())
                            .map_err(|err| {
                                SovereignError::InvalidInput(format!(
                                    "invalid attribute value in '{rels_path}': {err}"
                                ))
                            })?
                            .into_owned();
                        match attr.key.local_name().as_ref() {
                            b"Target" => target = Some(val),
                            b"TargetMode" => target_mode = Some(val),
                            _ => {}
                        }
                    }

                    if let Some(mode) = target_mode {
                        if mode.eq_ignore_ascii_case("External") {
                            return Err(SovereignError::PolicyDenied(format!(
                                "external relationship TargetMode=\"External\" forbidden in '{rels_path}'"
                            )));
                        }
                    }

                    let target = target.ok_or_else(|| {
                        SovereignError::InvalidInput(format!(
                            "Relationship in '{rels_path}' missing Target attribute"
                        ))
                    })?;

                    let lower_target = target.to_ascii_lowercase();
                    for scheme in FORBIDDEN_SCHEMES {
                        if lower_target.starts_with(scheme) || lower_target.contains(scheme) {
                            return Err(SovereignError::PolicyDenied(format!(
                                "external target URL '{target}' forbidden in '{rels_path}'"
                            )));
                        }
                    }

                    let resolved = resolve_rels_target(rels_path, &target).ok_or_else(|| {
                        SovereignError::InvalidInput(format!(
                            "relationship Target '{target}' in '{rels_path}' cannot be resolved inside package"
                        ))
                    })?;

                    if !entries.contains(&resolved) {
                        return Err(SovereignError::InvalidInput(format!(
                            "relationship Target '{target}' in '{rels_path}' resolves to '{resolved}' which is missing from ZIP"
                        )));
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => {
                return Err(SovereignError::InvalidInput(format!(
                    "failed parsing '{rels_path}': {e}"
                )));
            }
        }
    }
    Ok(())
}
