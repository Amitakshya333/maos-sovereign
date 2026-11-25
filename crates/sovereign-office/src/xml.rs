use sovereign_types::{Result, SovereignError};
use std::path::Path;

/// Strips disallowed XML 1.0 control characters (preserving `\t`, `\n`, `\r`)
/// and escapes `&`, `<`, `>`, `"`, `'`.
pub(crate) fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        let is_valid_xml_char = code == 0x09
            || code == 0x0A
            || code == 0x0D
            || (0x20..=0xD7FF).contains(&code)
            || (0xE000..=0xFFFD).contains(&code)
            || (0x10000..=0x10FFFF).contains(&code);
        if !is_valid_xml_char {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Reads a PNG file from disk, verifies its PNG signature, chunk structure,
/// CRC-32 checksums through `IEND`, and returns `(bytes, width_px, height_px)`.
pub(crate) fn load_png_with_dimensions(path: &Path) -> Result<(Vec<u8>, u32, u32)> {
    let bytes = std::fs::read(path)
        .map_err(|e| SovereignError::Io(format!("failed to read PNG '{}': {e}", path.display())))?;
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return Err(SovereignError::InvalidInput(format!(
            "file '{}' is not a valid PNG image",
            path.display()
        )));
    }
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if ihdr_len != 13 {
        return Err(SovereignError::InvalidInput(format!(
            "PNG '{}' has invalid IHDR length ({ihdr_len})",
            path.display()
        )));
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return Err(SovereignError::InvalidInput(format!(
            "PNG '{}' has zero dimensions ({width}x{height})",
            path.display()
        )));
    }

    let mut offset = 8usize;
    let mut saw_idat = false;
    let mut saw_iend = false;
    while offset < bytes.len() {
        if bytes.len() - offset < 12 {
            return Err(SovereignError::InvalidInput(format!(
                "PNG '{}' is truncated at byte offset {offset}",
                path.display()
            )));
        }
        let chunk_len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_end = offset
            .checked_add(12)
            .and_then(|v| v.checked_add(chunk_len))
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| {
                SovereignError::InvalidInput(format!(
                    "PNG '{}' has truncated chunk at byte offset {offset}",
                    path.display()
                ))
            })?;

        let chunk_type = &bytes[offset + 4..offset + 8];
        let crc_start = offset + 8 + chunk_len;
        let stored_crc = u32::from_be_bytes([
            bytes[crc_start],
            bytes[crc_start + 1],
            bytes[crc_start + 2],
            bytes[crc_start + 3],
        ]);
        let computed_crc = crc32_ieee(&bytes[offset + 4..crc_start]);
        if stored_crc != computed_crc {
            let chunk_name = String::from_utf8_lossy(chunk_type);
            return Err(SovereignError::InvalidInput(format!(
                "PNG '{}' has corrupt {chunk_name} CRC (stored 0x{stored_crc:08x}, expected 0x{computed_crc:08x})",
                path.display()
            )));
        }

        if chunk_type == b"IDAT" {
            saw_idat = true;
        } else if chunk_type == b"IEND" {
            if chunk_len != 0 {
                return Err(SovereignError::InvalidInput(format!(
                    "PNG '{}' has non-empty IEND chunk ({chunk_len} bytes)",
                    path.display()
                )));
            }
            saw_iend = true;
            break;
        }

        offset = chunk_end;
    }

    if !saw_idat || !saw_iend {
        return Err(SovereignError::InvalidInput(format!(
            "PNG '{}' is incomplete (saw_idat={saw_idat}, saw_iend={saw_iend})",
            path.display()
        )));
    }

    Ok((bytes, width, height))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Scales pixel dimensions into OOXML EMUs (`9525` EMUs per pixel at 96 DPI)
/// clamped proportionally inside `(max_cx, max_cy)`.
pub(crate) fn fit_emu_dimensions(
    width_px: u32,
    height_px: u32,
    max_cx: i64,
    max_cy: i64,
) -> (i64, i64) {
    let raw_cx = (width_px as f64) * 9525.0;
    let raw_cy = (height_px as f64) * 9525.0;
    let scale_x = (max_cx as f64) / raw_cx;
    let scale_y = (max_cy as f64) / raw_cy;
    let scale = scale_x.min(scale_y).min(1.0);
    let cx = (raw_cx * scale).round().max(1.0) as i64;
    let cy = (raw_cy * scale).round().max(1.0) as i64;
    (cx, cy)
}

/// Normalizes a ZIP entry path to forward slashes without leading slashes.
pub(crate) fn normalize_zip_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_string()
}

/// Resolves a relationship `Target` relative to the `.rels` file's owner directory.
pub(crate) fn resolve_rels_target(rels_path: &str, target: &str) -> Option<String> {
    let target_no_frag = target.split('#').next().unwrap_or("").trim();
    if target_no_frag.is_empty() {
        return None;
    }

    let normalized_target = target_no_frag.replace('\\', "/");
    let norm_rels = normalize_zip_path(rels_path);
    let mut parts: Vec<&str> = Vec::new();

    if !normalized_target.starts_with('/') {
        // Example:
        //   "_rels/.rels" -> owner dir is ""
        //   "word/_rels/document.xml.rels" -> owner dir is "word"
        //   "ppt/slides/_rels/slide1.xml.rels" -> owner dir is "ppt/slides"
        let owner_dir = if norm_rels == "_rels/.rels" {
            ""
        } else if let Some(idx) = norm_rels.rfind("/_rels/") {
            &norm_rels[..idx]
        } else if let Some(idx) = norm_rels.rfind('/') {
            &norm_rels[..idx]
        } else {
            ""
        };
        if !owner_dir.is_empty() {
            parts.extend(owner_dir.split('/').filter(|s| !s.is_empty()));
        }
    }

    for seg in normalized_target.trim_start_matches('/').split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }

    Some(parts.join("/"))
}

/// Inserts `fragment` immediately before the closing tag (or first match of `marker`).
pub(crate) fn insert_before_marker(xml: &str, marker: &str, fragment: &str) -> Result<String> {
    let pos = xml.find(marker).ok_or_else(|| {
        SovereignError::InvalidInput(format!("expected marker '{marker}' not found in XML part"))
    })?;
    let mut out = String::with_capacity(xml.len() + fragment.len());
    out.push_str(&xml[..pos]);
    out.push_str(fragment);
    out.push_str(&xml[pos..]);
    Ok(out)
}

/// Extracts the highest numeric suffix from `rId{N}` attributes in a `.rels` XML string.
pub(crate) fn max_rid_number(rels_xml: &str) -> u32 {
    let mut max_id = 0u32;
    let mut rest = rels_xml;
    while let Some(idx) = rest.find("Id=\"rId") {
        let after = &rest[idx + 7..];
        if let Some(end) = after.find('"') {
            if let Ok(num) = after[..end].parse::<u32>() {
                max_id = max_id.max(num);
            }
        }
        rest = &rest[idx + 7..];
    }
    max_id
}

/// Packs `(path, bytes)` entries into a Deflate-compressed OOXML ZIP buffer.
pub(crate) fn pack_zip_entries(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(name, opts).map_err(|e| {
                SovereignError::Internal(format!("zip start_file '{name}' failed: {e}"))
            })?;
            writer.write_all(data).map_err(|e| {
                SovereignError::Internal(format!("zip write_all '{name}' failed: {e}"))
            })?;
        }
        writer
            .finish()
            .map_err(|e| SovereignError::Internal(format!("zip finish failed: {e}")))?;
    }
    Ok(cursor.into_inner())
}
