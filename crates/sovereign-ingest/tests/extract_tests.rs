//! RING-15 extraction tests. Office documents are built in-test by hand
//! (stored zip entries, no compression) because `sovereign-office` is not a
//! dev-dependency of this crate.
use sovereign_ingest::{
    Cell, ExtractLimits, IngestPipeline, OarOcrConfig, OarOcrEngine, PdfiumExtractor,
};
use std::path::PathBuf;
use std::sync::Arc;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Minimal zip writer: stored (uncompressed) entries only.
fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    fn u16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        u32(&mut out, 0x0403_4B50);
        u16(&mut out, 20);
        u16(&mut out, 0);
        u16(&mut out, 0);
        u16(&mut out, 0);
        u16(&mut out, 0);
        u32(&mut out, crc32(data));
        u32(&mut out, data.len() as u32);
        u32(&mut out, data.len() as u32);
        u16(&mut out, name.len() as u16);
        u16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        u32(&mut central, 0x0201_4B50);
        u16(&mut central, 20);
        u16(&mut central, 20);
        u16(&mut central, 0);
        u16(&mut central, 0);
        u16(&mut central, 0);
        u16(&mut central, 0);
        u32(&mut central, crc32(data));
        u32(&mut central, data.len() as u32);
        u32(&mut central, data.len() as u32);
        u16(&mut central, name.len() as u16);
        u16(&mut central, 0);
        u16(&mut central, 0);
        u16(&mut central, 0);
        u16(&mut central, 0);
        u32(&mut central, 0);
        u32(&mut central, offset);
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    let central_len = out.len() as u32 - central_offset;
    u32(&mut out, 0x0605_4B50);
    u16(&mut out, 0);
    u16(&mut out, 0);
    u16(&mut out, files.len() as u16);
    u16(&mut out, files.len() as u16);
    u32(&mut out, central_len);
    u32(&mut out, central_offset);
    u16(&mut out, 0);
    out
}

fn para(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn test_docx() -> Vec<u8> {
    let cell = |t: &str| format!("<w:tc>{}</w:tc>", para(t));
    let row = |cells: &[String]| format!("<w:tr>{}</w:tr>", cells.join(""));
    let table = format!(
        "<w:tbl>{}{}</w:tbl>",
        row(&[cell("Alpha"), cell("Beta")]),
        row(&[cell("1"), cell("2")]),
    );
    let document = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
            "{}{}{}",
            r#"</w:body></w:document>"#,
        ),
        para("First paragraph."),
        para("Second paragraph."),
        table,
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    stored_zip(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ])
}

/// Excel serial date for 2026-11-02 (days since 1899-12-30).
const TEST_DATE_SERIAL: u32 = 46328;

fn test_xlsx() -> Vec<u8> {
    let content_types = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
        r#"<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#,
        r#"<Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#,
        r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
        r#"</Types>"#,
    );
    let rels = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>"#,
        r#"</Relationships>"#,
    );
    let workbook = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
        r#"<sheets><sheet name="Sales" sheetId="1" r:id="rId1"/><sheet name="Notes" sheetId="2" r:id="rId2"/></sheets>"#,
        r#"</workbook>"#,
    );
    let workbook_rels = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>"#,
        r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>"#,
        r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        r#"</Relationships>"#,
    );
    // Style 1 carries built-in date format 14 so calamine yields DateTime.
    let styles = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        r#"<numFmts count="0"/><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>"#,
        r#"<fills count="1"><fill><patternFill patternType="none"/></fill></fills>"#,
        r#"<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"#,
        r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
        r#"<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#,
        r#"<xf numFmtId="14" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs>"#,
        r#"</styleSheet>"#,
    );
    let inline = |r: &str, t: &str| format!(r#"<c r="{r}" t="inlineStr"><is><t>{t}</t></is></c>"#);
    let sheet1 = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
            r#"<row r="1">{}</row><row r="2">{}</row>"#,
            r#"</sheetData></worksheet>"#,
        ),
        inline("A1", "vendor") + &inline("B1", "date") + &inline("C1", "total"),
        inline("A2", "Delta Seals")
            + &format!(r#"<c r="B2" s="1"><v>{TEST_DATE_SERIAL}</v></c>"#)
            + r#"<c r="C2"><v>12450</v></c>"#,
    );
    let sheet2 = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
            r#"<row r="1">{}</row><row r="2">{}</row>"#,
            r#"</sheetData></worksheet>"#,
        ),
        inline("A1", "note"),
        inline("A2", "hello"),
    );
    stored_zip(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
        ("xl/worksheets/sheet2.xml", sheet2.as_bytes()),
    ])
}

/// Minimal one-page text PDF with correct xref offsets.
fn text_pdf(lines: &[&str]) -> Vec<u8> {
    fn escape(s: &str) -> String {
        s.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    }
    let mut content = String::from("BT /F1 18 Tf 72 720 Td\n");
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            content.push_str("0 -24 Td\n");
        }
        content.push_str(&format!("({}) Tj\n", escape(line)));
    }
    content.push_str("ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let xref_at = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
    pdf.push_str("0000000000 65535 f \n");
    for off in offsets {
        pdf.push_str(&format!("{off:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF",
        objects.len() + 1
    ));
    pdf.into_bytes()
}

fn plain_pipeline() -> IngestPipeline {
    IngestPipeline::new()
}

fn pdfium_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
    let dir = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("41d7717b-cecc-47c6-a77e-bad60e34e167")
        .join("scratch")
        .join("stage0")
        .join("bin")
        .join("pdfium")
        .join("bin");
    dir.is_dir().then_some(dir)
}

fn ocr_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
    let dir = home.join(".cache").join("maos-models").join("ocr");
    dir.is_dir().then_some(dir)
}

fn real_ocr() -> Option<OarOcrEngine> {
    let dir = ocr_dir()?;
    OarOcrEngine::new(OarOcrConfig::new(
        dir.join("pp-ocrv5_mobile_det.onnx"),
        dir.join("en_pp-ocrv5_mobile_rec.onnx"),
        dir.join("ppocrv5_en_dict.txt"),
    ))
    .ok()
}

fn scans_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../eval/ring/fixtures/scans")
}

/// Pull `"key": "value"` out of the flat manifest JSON without serde.
fn manifest_value(manifest: &str, file: &str, key: &str) -> String {
    let file_at = manifest
        .find(&format!("\"{file}\""))
        .expect("manifest names the scan");
    let after_file = &manifest[file_at..];
    let key_at = after_file
        .find(&format!("\"{key}\""))
        .expect("manifest carries the key");
    let after_key = &after_file[key_at..];
    let colon = after_key.find(':').expect("manifest value");
    let quoted = after_key[colon + 1..].trim_start();
    let inner = quoted
        .strip_prefix('"')
        .and_then(|s| s.find('"').map(|end| &s[..end]))
        .expect("manifest string value");
    inner.to_owned()
}

fn digits_only(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

#[test]
fn txt_text_layer_is_returned() {
    let doc = plain_pipeline()
        .extract_document(b"line one\nline two\n", "n.txt", &ExtractLimits::default())
        .expect("txt extracts");
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.pages[0].index, 1);
    assert_eq!(doc.pages[0].text, "line one\nline two\n");
    assert!(doc.tables.is_empty());
    assert!(!doc.truncated);
}

#[test]
fn csv_tables_and_numbers() {
    let doc = plain_pipeline()
        .extract_document(
            b"item,total\nWidget,\"12,450.00\"\n",
            "t.csv",
            &ExtractLimits::default(),
        )
        .expect("csv extracts");
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.tables.len(), 1);
    assert_eq!(doc.tables[0].header, vec!["item", "total"]);
    assert_eq!(doc.tables[0].rows.len(), 1);
    assert!(matches!(doc.tables[0].rows[0][0], Cell::Text(_)));
    assert!(matches!(doc.tables[0].rows[0][1], Cell::Number(n) if n == 12450.0));
    assert!(!doc.truncated);
}

#[test]
fn csv_semicolon_delimiter() {
    let doc = plain_pipeline()
        .extract_document(b"a;b\n1;2\n", "s.csv", &ExtractLimits::default())
        .expect("csv extracts");
    assert_eq!(doc.tables[0].header, vec!["a", "b"]);
    assert_eq!(doc.tables[0].rows.len(), 1);
}

#[test]
fn docx_paragraphs_and_table() {
    let bytes = test_docx();
    let doc = plain_pipeline()
        .extract_document(&bytes, "m.docx", &ExtractLimits::default())
        .expect("docx extracts");
    assert!(doc.pages[0].text.contains("First paragraph."));
    assert!(doc.pages[0].text.contains("Second paragraph."));
    assert_eq!(doc.tables.len(), 1);
    assert_eq!(doc.tables[0].header, vec!["Alpha", "Beta"]);
    assert_eq!(doc.tables[0].rows.len(), 1);
}

#[test]
fn xlsx_sheets_numbers_and_dates() {
    let bytes = test_xlsx();
    let doc = plain_pipeline()
        .extract_document(&bytes, "w.xlsx", &ExtractLimits::default())
        .expect("xlsx extracts");
    let names: Vec<&str> = doc.tables.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["Sales", "Notes"]);
    assert_eq!(doc.tables[0].header, vec!["vendor", "date", "total"]);
    assert_eq!(doc.tables[0].rows.len(), 1);
    assert!(matches!(doc.tables[0].rows[0][0], Cell::Text(_)));
    assert!(matches!(doc.tables[0].rows[0][1], Cell::Date(ref d) if d == "2026-11-02"));
    assert!(matches!(doc.tables[0].rows[0][2], Cell::Number(n) if n == 12450.0));
}

#[test]
fn table_rows_cut_at_max_rows() {
    let mut csv = String::from("h\n");
    for i in 0..6000 {
        csv.push_str(&format!("r{i}\n"));
    }
    let doc = plain_pipeline()
        .extract_document(csv.as_bytes(), "big.csv", &ExtractLimits::default())
        .expect("csv extracts");
    assert_eq!(doc.tables[0].rows.len(), 5000);
    assert!(doc.truncated);
}

#[test]
fn unsupported_extension_is_an_error() {
    let err = plain_pipeline()
        .extract_document(b"junk", "f.bin", &ExtractLimits::default())
        .expect_err(".bin must fail");
    assert!(err.to_string().contains("unsupported"), "{err}");
}

#[test]
fn docx_rejects_oversized_document_xml_read() {
    let big_para = para(&"X".repeat(2048));
    let document = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
            "{}",
            r#"</w:body></w:document>"#,
        ),
        big_para,
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#;
    let bytes = stored_zip(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ]);
    let limits = ExtractLimits {
        max_bytes: 512,
        ..ExtractLimits::default()
    };
    let err = plain_pipeline()
        .extract_document(&bytes, "bomb.docx", &limits)
        .expect_err("oversized word/document.xml must be capped and rejected");
    assert!(
        err.to_string().to_ascii_lowercase().contains("limit"),
        "{err}"
    );
}

#[test]
fn pdf_text_layer_is_returned() {
    let Some(dir) = pdfium_dir() else {
        eprintln!("skipping pdf_text_layer_is_returned: PDFium not configured");
        return;
    };
    let pdfium = PdfiumExtractor::new(dir);
    if pdfium.check_available().is_err() {
        eprintln!("skipping pdf_text_layer_is_returned: PDFium not configured");
        return;
    }
    let pipeline = IngestPipeline::new().with_pdf(Arc::new(pdfium));
    let bytes = text_pdf(&["Hello Ring PDF", "second line here"]);
    let doc = pipeline
        .extract_document(&bytes, "h.pdf", &ExtractLimits::default())
        .expect("pdf extracts");
    assert_eq!(doc.pages.len(), 1);
    assert!(doc.pages[0].text.contains("Hello Ring PDF"));
}

#[test]
#[ignore]
fn scan_fixtures_contain_invoice_fields() {
    let Some(ocr) = real_ocr() else {
        panic!("scan fixtures need the Stage 0 OCR models");
    };
    let pipeline = IngestPipeline::new().with_ocr(Arc::new(ocr));
    let dir = scans_dir();
    let manifest = std::fs::read_to_string(dir.join("manifest.json")).expect("scan manifest.json");
    for file in ["scan_INV-1044.png", "scan_INV-1045.png"] {
        let bytes = std::fs::read(dir.join(file)).expect("scan png");
        let doc = pipeline
            .extract_document(&bytes, file, &ExtractLimits::default())
            .expect("scan extracts");
        let invoice_no = manifest_value(&manifest, file, "invoice_no");
        let total = manifest_value(&manifest, file, "total");
        assert!(
            doc.pages[0].text.contains(&invoice_no),
            "missing {invoice_no} in: {}",
            doc.pages[0].text
        );
        assert!(
            digits_only(&doc.pages[0].text).contains(&digits_only(&total)),
            "missing total digits in: {}",
            doc.pages[0].text
        );
    }
}
