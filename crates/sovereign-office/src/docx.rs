use crate::artifact_from_bytes;
use crate::templates::{load_template_bytes, TemplateKind};
use crate::xml::{
    escape_xml, fit_emu_dimensions, insert_before_marker, load_png_with_dimensions, max_rid_number,
    normalize_zip_path, pack_zip_entries,
};
use sovereign_types::{
    Artifact, ArtifactKind, DocxSpec, Result, SourceCitation, SovereignError, TableSpec,
};
use std::io::{Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

const DOCX_MAX_IMG_CX: i64 = 5_486_400; // 6.0 inches
const DOCX_MAX_IMG_CY: i64 = 7_315_200; // 8.0 inches

pub(crate) fn write_docx_impl(
    templates_dir: &Path,
    spec: &DocxSpec,
    out: &Path,
) -> Result<Artifact> {
    let template_bytes = load_template_bytes(templates_dir, TemplateKind::Docx)?;
    let mut archive = ZipArchive::new(Cursor::new(template_bytes)).map_err(|e| {
        SovereignError::InvalidInput(format!("invalid base.docx template archive: {e}"))
    })?;

    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(archive.len() + 8);
    let mut existing_media_count: usize = 0;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            SovereignError::InvalidInput(format!("failed reading base.docx entry #{i}: {e}"))
        })?;
        let name = normalize_zip_path(entry.name());
        if name.is_empty() || entry.name().ends_with('/') {
            continue;
        }
        if name.starts_with("word/media/") {
            existing_media_count += 1;
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut data).map_err(|e| {
            SovereignError::Io(format!("failed reading base.docx entry '{name}': {e}"))
        })?;
        entries.push((name, data));
    }

    let doc_rels_idx = entries
        .iter()
        .position(|(n, _)| n == "word/_rels/document.xml.rels")
        .ok_or_else(|| {
            SovereignError::InvalidInput("base.docx missing 'word/_rels/document.xml.rels'".into())
        })?;
    let mut doc_rels_xml = String::from_utf8(entries[doc_rels_idx].1.clone()).map_err(|e| {
        SovereignError::InvalidInput(format!("document.xml.rels is not UTF-8: {e}"))
    })?;

    let mut next_rid = max_rid_number(&doc_rels_xml) + 1;
    let mut media_counter = existing_media_count + 1;
    let mut doc_pr_id: u32 = 1;
    let mut added_png = false;

    let mut body_xml = String::new();
    body_xml.push_str(&render_paragraph(&spec.title, Some("Title")));
    if let Some(subtitle) = &spec.subtitle {
        body_xml.push_str(&render_paragraph(subtitle, Some("Subtitle")));
    }

    let mut new_media_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut new_rels_fragment = String::new();

    for section in &spec.sections {
        body_xml.push_str(&render_paragraph(&section.heading, Some("Heading1")));
        for para in &section.paragraphs {
            body_xml.push_str(&render_paragraph(para, None));
        }
        for table in &section.tables {
            body_xml.push_str(&render_table(table));
        }
        for img_path_str in &section.image_paths {
            let img_path = Path::new(img_path_str);
            let (png_bytes, w_px, h_px) = load_png_with_dimensions(img_path)?;
            let (cx, cy) = fit_emu_dimensions(w_px, h_px, DOCX_MAX_IMG_CX, DOCX_MAX_IMG_CY);

            let media_filename = format!("image{media_counter}.png");
            let zip_media_path = format!("word/media/{media_filename}");
            let rel_target = format!("media/{media_filename}");
            let rid = format!("rId{next_rid}");

            new_media_entries.push((zip_media_path, png_bytes));
            new_rels_fragment.push_str(&format!(
                "\n  <Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{rel_target}\"/>"
            ));
            body_xml.push_str(&render_drawing_paragraph(
                &rid,
                doc_pr_id,
                &media_filename,
                cx,
                cy,
            ));

            next_rid += 1;
            media_counter += 1;
            doc_pr_id += 1;
            added_png = true;
        }
    }

    if !spec.sources.is_empty() {
        body_xml.push_str(&render_sources_section(&spec.sources));
    }

    if added_png {
        doc_rels_xml = insert_before_marker(
            &doc_rels_xml,
            "</Relationships>",
            &format!("{new_rels_fragment}\n"),
        )?;
        entries[doc_rels_idx].1 = doc_rels_xml.into_bytes();

        let ct_idx = entries
            .iter()
            .position(|(n, _)| n == "[Content_Types].xml")
            .ok_or_else(|| {
                SovereignError::InvalidInput("base.docx missing '[Content_Types].xml'".into())
            })?;
        let mut ct_xml = String::from_utf8(entries[ct_idx].1.clone()).map_err(|e| {
            SovereignError::InvalidInput(format!("[Content_Types].xml is not UTF-8: {e}"))
        })?;
        if !ct_xml.contains("Extension=\"png\"") && !ct_xml.contains("Extension='png'") {
            ct_xml = insert_before_marker(
                &ct_xml,
                "</Types>",
                "  <Default Extension=\"png\" ContentType=\"image/png\"/>\n",
            )?;
            entries[ct_idx].1 = ct_xml.into_bytes();
        }
    }

    let doc_idx = entries
        .iter()
        .position(|(n, _)| n == "word/document.xml")
        .ok_or_else(|| {
            SovereignError::InvalidInput("base.docx missing 'word/document.xml'".into())
        })?;
    let doc_xml = String::from_utf8(entries[doc_idx].1.clone()).map_err(|e| {
        SovereignError::InvalidInput(format!("word/document.xml is not UTF-8: {e}"))
    })?;

    let updated_doc_xml = if doc_xml.contains("<w:sectPr") {
        insert_before_marker(&doc_xml, "<w:sectPr", &body_xml)?
    } else {
        insert_before_marker(&doc_xml, "</w:body>", &body_xml)?
    };
    entries[doc_idx].1 = updated_doc_xml.into_bytes();
    entries.extend(new_media_entries);

    let out_bytes = pack_zip_entries(&entries)?;
    crate::validate_ooxml_bytes(&out_bytes)?;
    artifact_from_bytes(ArtifactKind::Docx, out, &out_bytes)
}

fn render_sources_section(sources: &[SourceCitation]) -> String {
    let mut out = render_paragraph("Sources & Verification", Some("Heading1"));
    if sources.iter().any(|s| s.requires_review) {
        out.push_str(&render_paragraph(
            "VERIFICATION NOTICE: One or more cited sources are VLM/OCR-derived and marked REQUIRES REVIEW; verify readings against primary engineering drawings/logs.",
            None,
        ));
    }
    for src in sources {
        let page_part = match src.page {
            Some(p) => format!(" (p. {p})"),
            None => String::new(),
        };
        let review_part = if src.requires_review {
            " [REQUIRES REVIEW — VLM/OCR derived]"
        } else {
            ""
        };
        out.push_str(&render_paragraph(
            &format!("- {}{page_part}{review_part}", src.source_path),
            None,
        ));
    }
    out
}

fn render_paragraph(text: &str, style: Option<&str>) -> String {
    let p_pr = match style {
        Some(s) => format!("<w:pPr><w:pStyle w:val=\"{}\"/></w:pPr>", escape_xml(s)),
        None => String::new(),
    };
    format!(
        "<w:p>{p_pr}<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>\n",
        escape_xml(text)
    )
}

fn render_table(table: &TableSpec) -> String {
    if table.headers.is_empty() && table.rows.is_empty() {
        return String::new();
    }
    let col_count = table
        .headers
        .len()
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let col_width = 9360 / col_count;

    let mut grid_cols = String::new();
    for _ in 0..col_count {
        grid_cols.push_str(&format!("<w:gridCol w:w=\"{col_width}\"/>"));
    }

    let mut rows_xml = String::new();
    if !table.headers.is_empty() {
        rows_xml.push_str("<w:tr>");
        for idx in 0..col_count {
            let text = table.headers.get(idx).map(String::as_str).unwrap_or("");
            rows_xml.push_str(&render_cell(text, true, Some("F2F4F8"), col_width));
        }
        rows_xml.push_str("</w:tr>\n");
    }

    for row in &table.rows {
        rows_xml.push_str("<w:tr>");
        for idx in 0..col_count {
            let text = row.get(idx).map(String::as_str).unwrap_or("");
            rows_xml.push_str(&render_cell(text, false, None, col_width));
        }
        rows_xml.push_str("</w:tr>\n");
    }

    format!(
        r#"<w:tbl>
  <w:tblPr>
    <w:tblStyle w:val="TableGrid"/>
    <w:tblW w:w="5000" w:type="pct"/>
    <w:tblBorders>
      <w:top w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/>
      <w:left w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/>
      <w:bottom w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/>
      <w:right w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/>
      <w:insideH w:val="single" w:sz="4" w:space="0" w:color="E2E8F0"/>
      <w:insideV w:val="single" w:sz="4" w:space="0" w:color="E2E8F0"/>
    </w:tblBorders>
  </w:tblPr>
  <w:tblGrid>{grid_cols}</w:tblGrid>
  {rows_xml}
</w:tbl>
"#
    )
}

fn render_cell(text: &str, bold: bool, fill_hex: Option<&str>, width_dxa: usize) -> String {
    let shd = match fill_hex {
        Some(hex) => format!("<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{hex}\"/>"),
        None => String::new(),
    };
    let r_pr = if bold { "<w:rPr><w:b/></w:rPr>" } else { "" };
    format!(
        "<w:tc><w:tcPr><w:tcW w:w=\"{width_dxa}\" w:type=\"dxa\"/>{shd}</w:tcPr><w:p><w:r>{r_pr}<w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
        escape_xml(text)
    )
}

fn render_drawing_paragraph(rid: &str, doc_pr_id: u32, name: &str, cx: i64, cy: i64) -> String {
    let escaped_name = escape_xml(name);
    format!(
        r#"<w:p>
  <w:r>
    <w:drawing>
      <wp:inline distT="0" distB="0" distL="0" distR="0">
        <wp:extent cx="{cx}" cy="{cy}"/>
        <wp:effectExtent l="0" t="0" r="0" b="0"/>
        <wp:docPr id="{doc_pr_id}" name="{escaped_name}"/>
        <wp:cNvGraphicFramePr>
          <a:graphicFrameLocks xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" noChangeAspect="1"/>
        </wp:cNvGraphicFramePr>
        <a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
          <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
            <pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
              <pic:nvPicPr>
                <pic:cNvPr id="0" name="{escaped_name}"/>
                <pic:cNvPicPr/>
              </pic:nvPicPr>
              <pic:blipFill>
                <a:blip r:embed="{rid}"/>
                <a:stretch><a:fillRect/></a:stretch>
              </pic:blipFill>
              <pic:spPr>
                <a:xfrm>
                  <a:off x="0" y="0"/>
                  <a:ext cx="{cx}" cy="{cy}"/>
                </a:xfrm>
                <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
              </pic:spPr>
            </pic:pic>
          </a:graphicData>
        </a:graphic>
      </wp:inline>
    </w:drawing>
  </w:r>
</w:p>
"#
    )
}
