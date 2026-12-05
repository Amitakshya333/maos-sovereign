use serde_json::json;
use sha2::{Digest, Sha256};
use sovereign_office::{
    office_stub_version, validate_ooxml, validate_ooxml_bytes, SovereignOfficeWriter,
};
use sovereign_types::{
    ArtifactKind, DocxSectionSpec, DocxSpec, OfficeWriter, PptxSlideSpec, PptxSpec, TableSpec,
    XlsxChartSpec, XlsxSeriesSpec, XlsxSpec,
};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_test_dir(prefix: &str) -> PathBuf {
    let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("sovereign_office_{prefix}_{pid}_{id}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

/// Generates a minimal, valid 2x2 RGBA PNG with valid IHDR, zlib-stored IDAT, and IEND CRCs.
fn make_test_png_bytes() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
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

    fn adler32(data: &[u8]) -> u32 {
        let mut a: u32 = 1;
        let mut b: u32 = 0;
        for &byte in data {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(chunk_type);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    // IHDR: 2x2, 8-bit RGBA (color type 6)
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_chunk(&mut png, b"IHDR", &ihdr);

    // Raw scanlines: 2 rows * (1 filter byte + 2*4 RGBA bytes) = 18 bytes
    let raw: [u8; 18] = [
        0, 255, 0, 0, 255, 0, 255, 0, 255, // row 0
        0, 0, 0, 255, 255, 255, 255, 0, 255, // row 1
    ];
    let len = raw.len() as u16;
    let nlen = !len;
    let mut zlib_stream = Vec::with_capacity(2 + 5 + raw.len() + 4);
    zlib_stream.push(0x78); // CMF
    zlib_stream.push(0x01); // FLG
    zlib_stream.push(0x01); // BFINAL=1, BTYPE=00 (stored)
    zlib_stream.extend_from_slice(&len.to_le_bytes());
    zlib_stream.extend_from_slice(&nlen.to_le_bytes());
    zlib_stream.extend_from_slice(&raw);
    zlib_stream.extend_from_slice(&adler32(&raw).to_be_bytes());
    push_chunk(&mut png, b"IDAT", &zlib_stream);

    push_chunk(&mut png, b"IEND", &[]);
    png
}

fn read_zip_text(archive_path: &Path, entry_name: &str) -> String {
    let file = File::open(archive_path).expect("open zip");
    let mut archive = ZipArchive::new(file).expect("parse zip");
    let mut entry = archive.by_name(entry_name).expect("entry exists");
    let mut out = String::new();
    entry.read_to_string(&mut out).expect("read utf8");
    out
}

fn zip_has_entry(archive_path: &Path, entry_name: &str) -> bool {
    let file = File::open(archive_path).expect("open zip");
    let mut archive = ZipArchive::new(file).expect("parse zip");
    let exists = archive.by_name(entry_name).is_ok();
    exists
}

fn file_sha256(path: &Path) -> String {
    let bytes = fs::read(path).expect("read artifact");
    hex::encode(Sha256::digest(bytes))
}

fn workspace_templates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("assets")
        .join("templates")
}

#[test]
fn stub_version_non_empty() {
    assert!(!office_stub_version().is_empty());
}

#[test]
fn base_templates_exist_and_validate() {
    let templates = workspace_templates_dir();
    let base_docx = templates.join("base.docx");
    let base_pptx = templates.join("base.pptx");
    assert!(base_docx.is_file(), "missing {}", base_docx.display());
    assert!(base_pptx.is_file(), "missing {}", base_pptx.display());

    validate_ooxml(&base_docx).expect("base.docx must validate");
    validate_ooxml(&base_pptx).expect("base.pptx must validate");
}

#[test]
fn write_xlsx_with_line_and_bar_charts_and_typed_cells() {
    let dir = temp_test_dir("xlsx");
    let writer = SovereignOfficeWriter::default();

    // 1. Line chart + all JSON cell types + space in output path
    let line_out = dir.join("space dir").join("turbine report.xlsx");
    let line_spec = XlsxSpec {
        sheet_name: "Turbine T-07".into(),
        headers: vec![
            "Sample".into(),
            "Vibration".into(),
            "Threshold".into(),
            "Alert".into(),
            "Notes".into(),
        ],
        rows: vec![
            vec![json!(1), json!(2.1), json!(7.1), json!(false), json!(null)],
            vec![
                json!(2),
                json!(8.3),
                json!(7.1),
                json!(true),
                json!("High RMS & spike"),
            ],
            vec![
                json!(3),
                json!(4.1),
                json!(7.1),
                json!(false),
                json!("Nominal"),
            ],
        ],
        chart: Some(XlsxChartSpec {
            title: "T-07 Vibration RMS".into(),
            chart_type: "line".into(),
            x_axis: "Sample".into(),
            y_axis: "mm/s".into(),
            series: vec![
                XlsxSeriesSpec {
                    name: "Vibration".into(),
                    category_col: 0,
                    value_col: 1,
                },
                XlsxSeriesSpec {
                    name: "Threshold".into(),
                    category_col: 0,
                    value_col: 2,
                },
            ],
        }),
    };

    let artifact = writer
        .write_xlsx(&line_spec, &line_out)
        .expect("write line xlsx");
    assert_eq!(artifact.kind, ArtifactKind::Xlsx);
    assert_eq!(artifact.sha256, file_sha256(&line_out));
    assert_eq!(artifact.path, line_out.to_string_lossy());
    validate_ooxml(&line_out).expect("line xlsx must pass validate_ooxml");
    let chart_xml = read_zip_text(&line_out, "xl/charts/chart1.xml");
    assert!(chart_xml.contains("<c:lineChart>"));

    // 2. Bar chart
    let bar_out = dir.join("bar_chart.xlsx");
    let bar_spec = XlsxSpec {
        sheet_name: "Pumps".into(),
        headers: vec!["Pump".into(), "Flow".into()],
        rows: vec![
            vec![json!("P-101"), json!(42.5)],
            vec![json!("P-102"), json!(38.0)],
        ],
        chart: Some(XlsxChartSpec {
            title: "Pump Flow".into(),
            chart_type: "bar".into(),
            x_axis: "Pump".into(),
            y_axis: "m3/h".into(),
            series: vec![XlsxSeriesSpec {
                name: "Flow".into(),
                category_col: 0,
                value_col: 1,
            }],
        }),
    };
    writer
        .write_xlsx(&bar_spec, &bar_out)
        .expect("write bar xlsx");
    validate_ooxml(&bar_out).expect("bar xlsx must pass validate_ooxml");
    let bar_chart_xml = read_zip_text(&bar_out, "xl/charts/chart1.xml");
    assert!(bar_chart_xml.contains("<c:barChart>"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_docx_with_table_png_escaping_and_space_path() {
    let dir = temp_test_dir("docx");
    let png_path = dir.join("pid_snapshot.png");
    fs::write(&png_path, make_test_png_bytes()).expect("write test png");

    let out = dir.join("space dir").join("inspection note.docx");
    let writer = SovereignOfficeWriter::new(workspace_templates_dir());

    let spec = DocxSpec {
        title: "Pump P-12 & Valve <V-04> Report".into(),
        subtitle: Some("ISO 10816-3 \"Zone C\" Inspection".into()),
        sections: vec![DocxSectionSpec {
            heading: "Measurements & Findings".into(),
            paragraphs: vec!["Observed RMS > 4.5 mm/s & < 7.1 mm/s; 'warning' state.".into()],
            tables: vec![TableSpec {
                headers: vec!["Tag".into(), "Value".into(), "Status".into()],
                rows: vec![
                    vec!["P-12".into(), "5.2 mm/s".into(), "WARN".into()],
                    vec!["V-04".into(), "2.0 mm/s".into(), "OK".into()],
                ],
            }],
            image_paths: vec![png_path.to_string_lossy().into_owned()],
        }],
        sources: Vec::new(),
    };

    let artifact = writer.write_docx(&spec, &out).expect("write docx");
    assert_eq!(artifact.kind, ArtifactKind::Docx);
    assert_eq!(artifact.sha256, file_sha256(&out));
    validate_ooxml(&out).expect("docx must pass validate_ooxml");

    let doc_xml = read_zip_text(&out, "word/document.xml");
    assert!(doc_xml.contains("Pump P-12 &amp; Valve &lt;V-04&gt; Report"));
    assert!(doc_xml.contains("<w:tbl>"));
    assert!(doc_xml.contains("<w:drawing>"));

    let rels_xml = read_zip_text(&out, "word/_rels/document.xml.rels");
    assert!(rels_xml.contains("media/image1.png"));
    assert!(zip_has_entry(&out, "word/media/image1.png"));

    let ct_xml = read_zip_text(&out, "[Content_Types].xml");
    assert!(ct_xml.contains("Extension=\"png\""));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_pptx_multi_slide_with_png_and_embedded_fallback() {
    let dir = temp_test_dir("pptx");
    let png_path = dir.join("slide_chart.png");
    fs::write(&png_path, make_test_png_bytes()).expect("write test png");

    // Use nonexistent templates_dir to exercise embedded include_bytes! fallback
    let writer = SovereignOfficeWriter::new(dir.join("nonexistent_templates"));
    let out = dir.join("space dir").join("exec summary.pptx");

    let spec = PptxSpec {
        deck_title: "MAOS Sovereign & Reliability Deck".into(),
        slides: vec![
            PptxSlideSpec {
                title: "Executive Summary".into(),
                bullets: vec![
                    "Bearing RMS < 7.1 mm/s limit".into(),
                    "Zero external network connections".into(),
                ],
                image_path: None,
            },
            PptxSlideSpec {
                title: "Thermal & Vibration Scan".into(),
                bullets: vec!["Annotated P&ID region captured".into()],
                image_path: Some(png_path.to_string_lossy().into_owned()),
            },
        ],
        sources: Vec::new(),
    };

    let artifact = writer.write_pptx(&spec, &out).expect("write pptx");
    assert_eq!(artifact.kind, ArtifactKind::Pptx);
    assert_eq!(artifact.sha256, file_sha256(&out));
    validate_ooxml(&out).expect("pptx must pass validate_ooxml");

    let pres_xml = read_zip_text(&out, "ppt/presentation.xml");
    assert!(pres_xml.contains("id=\"256\""));
    assert!(pres_xml.contains("id=\"257\""));

    let pres_rels = read_zip_text(&out, "ppt/_rels/presentation.xml.rels");
    assert!(pres_rels.contains("slides/slide1.xml"));
    assert!(pres_rels.contains("slides/slide2.xml"));

    let slide2_xml = read_zip_text(&out, "ppt/slides/slide2.xml");
    assert!(slide2_xml.contains("<p:pic>"));
    let slide2_rels = read_zip_text(&out, "ppt/slides/_rels/slide2.xml.rels");
    assert!(slide2_rels.contains("../media/image1.png"));
    assert!(zip_has_entry(&out, "ppt/media/image1.png"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn validate_ooxml_rejects_broken_target_and_malformed_xml() {
    let build_zip = |entries: Vec<(&str, &str)>| -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, content) in entries {
                zw.start_file(name, opts).unwrap();
                zw.write_all(content.as_bytes()).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    };

    // Broken target in _rels/.rels
    let broken_target_zip = build_zip(vec![
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://example.com" Target="missing/part.xml"/></Relationships>"#,
        ),
    ]);
    assert!(validate_ooxml_bytes(&broken_target_zip).is_err());

    // Malformed XML
    let bad_xml_zip = build_zip(vec![
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://example.com" Target="doc.xml"/></Relationships>"#,
        ),
        ("doc.xml", "<root><unclosed></root>"),
    ]);
    assert!(validate_ooxml_bytes(&bad_xml_zip).is_err());
}

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn rejects_corrupt_png_crc_and_empty_chart_series_and_is_send_sync() {
    assert_send_sync::<SovereignOfficeWriter>();

    let dir = temp_test_dir("edge_cases");
    let writer = SovereignOfficeWriter::default();

    // Corrupt PNG (zero IHDR CRC, mirroring C:\maos\demo\industrial\images\pid_drawing.png)
    let mut corrupt_png = make_test_png_bytes();
    corrupt_png[29..33].copy_from_slice(&0u32.to_be_bytes());
    let corrupt_path = dir.join("corrupt.png");
    fs::write(&corrupt_path, &corrupt_png).unwrap();

    let docx_err = writer
        .write_docx(
            &DocxSpec {
                title: "Bad Img".into(),
                subtitle: None,
                sections: vec![DocxSectionSpec {
                    heading: "S1".into(),
                    paragraphs: vec![],
                    tables: vec![],
                    image_paths: vec![corrupt_path.to_string_lossy().into_owned()],
                }],
                sources: Vec::new(),
            },
            &dir.join("out.docx"),
        )
        .expect_err("corrupt PNG IHDR CRC must be rejected by write_docx");
    assert!(docx_err.to_string().to_ascii_lowercase().contains("crc"));

    let pptx_err = writer
        .write_pptx(
            &PptxSpec {
                deck_title: "Bad Img".into(),
                slides: vec![PptxSlideSpec {
                    title: "S1".into(),
                    bullets: vec![],
                    image_path: Some(corrupt_path.to_string_lossy().into_owned()),
                }],
                sources: Vec::new(),
            },
            &dir.join("out.pptx"),
        )
        .expect_err("corrupt PNG IHDR CRC must be rejected by write_pptx");
    assert!(pptx_err.to_string().to_ascii_lowercase().contains("crc"));

    let xlsx_err = writer
        .write_xlsx(
            &XlsxSpec {
                sheet_name: "Data".into(),
                headers: vec!["A".into(), "B".into()],
                rows: vec![vec![json!(1), json!(2)]],
                chart: Some(XlsxChartSpec {
                    title: "Empty".into(),
                    chart_type: "line".into(),
                    x_axis: "X".into(),
                    y_axis: "Y".into(),
                    series: vec![],
                }),
            },
            &dir.join("empty_series.xlsx"),
        )
        .expect_err("empty chart series must be rejected");
    assert!(matches!(
        xlsx_err,
        sovereign_types::SovereignError::InvalidInput(_)
    ));

    // Truncated PNG (valid IHDR only, missing IDAT/IEND) must be rejected.
    let valid_png = make_test_png_bytes();
    let truncated_path = dir.join("truncated.png");
    fs::write(&truncated_path, &valid_png[..33]).unwrap();
    let trunc_err = writer
        .write_docx(
            &DocxSpec {
                title: "Truncated".into(),
                subtitle: None,
                sections: vec![DocxSectionSpec {
                    heading: "S1".into(),
                    paragraphs: vec![],
                    tables: vec![],
                    image_paths: vec![truncated_path.to_string_lossy().into_owned()],
                }],
                sources: Vec::new(),
            },
            &dir.join("trunc.docx"),
        )
        .expect_err("truncated PNG without IDAT/IEND must be rejected");
    assert!(trunc_err.to_string().contains("incomplete"));

    // Corrupt IDAT CRC (with valid IHDR CRC) must be rejected.
    let mut bad_idat = valid_png.clone();
    let last_idat_crc_idx = bad_idat.len() - 16; // right before 12-byte IEND
    bad_idat[last_idat_crc_idx] ^= 0xFF;
    let bad_idat_path = dir.join("bad_idat.png");
    fs::write(&bad_idat_path, &bad_idat).unwrap();
    let idat_err = writer
        .write_pptx(
            &PptxSpec {
                deck_title: "Bad IDAT".into(),
                slides: vec![PptxSlideSpec {
                    title: "S1".into(),
                    bullets: vec![],
                    image_path: Some(bad_idat_path.to_string_lossy().into_owned()),
                }],
                sources: Vec::new(),
            },
            &dir.join("bad_idat.pptx"),
        )
        .expect_err("corrupt IDAT CRC must be rejected");
    assert!(idat_err.to_string().contains("IDAT CRC"));

    // Empty TableSpec must not produce invalid zero-row <w:tbl> in WordprocessingML.
    let empty_tbl_docx = dir.join("empty_table.docx");
    writer
        .write_docx(
            &DocxSpec {
                title: "Empty Table".into(),
                subtitle: None,
                sections: vec![DocxSectionSpec {
                    heading: "S1".into(),
                    paragraphs: vec!["Paragraph text".into()],
                    tables: vec![TableSpec {
                        headers: vec![],
                        rows: vec![],
                    }],
                    image_paths: vec![],
                }],
                sources: Vec::new(),
            },
            &empty_tbl_docx,
        )
        .expect("empty TableSpec should produce valid docx");
    validate_ooxml(&empty_tbl_docx).unwrap();
    assert!(!read_zip_text(&empty_tbl_docx, "word/document.xml").contains("<w:tbl>"));

    // Sheet name with spaces + apostrophe and chart must produce valid OOXML.
    let quoted_sheet_xlsx = dir.join("quoted_sheet.xlsx");
    writer
        .write_xlsx(
            &XlsxSpec {
                sheet_name: "Pump 'P-12' Log".into(),
                headers: vec!["Sample".into(), "RMS".into()],
                rows: vec![vec![json!(1), json!(5.2)], vec![json!(2), json!(7.4)]],
                chart: Some(XlsxChartSpec {
                    title: "RMS".into(),
                    chart_type: "column".into(),
                    x_axis: "Sample".into(),
                    y_axis: "mm/s".into(),
                    series: vec![XlsxSeriesSpec {
                        name: "RMS".into(),
                        category_col: 0,
                        value_col: 1,
                    }],
                }),
            },
            &quoted_sheet_xlsx,
        )
        .expect("xlsx with apostrophe sheet name + chart should succeed");
    validate_ooxml(&quoted_sheet_xlsx).unwrap();

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_pptx_supports_single_line_minified_xml_template() {
    let dir = temp_test_dir("pptx_minified");
    let custom_templates = dir.join("templates");
    fs::create_dir_all(&custom_templates).unwrap();

    let src_bytes = fs::read(workspace_templates_dir().join("base.pptx")).unwrap();
    let mut src_zip = ZipArchive::new(Cursor::new(src_bytes)).unwrap();
    let mut out_buf = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut out_buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..src_zip.len() {
            let mut entry = src_zip.by_index(i).unwrap();
            let name = entry.name().to_string();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            if name == "ppt/_rels/presentation.xml.rels" || name == "[Content_Types].xml" {
                let s = String::from_utf8(data).unwrap();
                let minified: String = s.lines().map(str::trim).collect();
                data = minified.into_bytes();
            }
            zw.start_file(&name, opts).unwrap();
            zw.write_all(&data).unwrap();
        }
        zw.finish().unwrap();
    }
    fs::write(custom_templates.join("base.pptx"), out_buf.into_inner()).unwrap();

    let writer = SovereignOfficeWriter::new(&custom_templates);
    let out_pptx = dir.join("minified_out.pptx");
    writer
        .write_pptx(
            &PptxSpec {
                deck_title: "Minified Template Deck".into(),
                slides: vec![
                    PptxSlideSpec {
                        title: "Slide One".into(),
                        bullets: vec!["First bullet".into()],
                        image_path: None,
                    },
                    PptxSlideSpec {
                        title: "Slide Two".into(),
                        bullets: vec!["Second bullet".into()],
                        image_path: None,
                    },
                ],
                sources: Vec::new(),
            },
            &out_pptx,
        )
        .expect("write_pptx must handle single-line minified XML templates");
    validate_ooxml(&out_pptx).unwrap();
    let pres_rels = read_zip_text(&out_pptx, "ppt/_rels/presentation.xml.rels");
    assert!(pres_rels.contains("slideMaster1.xml"));
    assert!(pres_rels.contains("slides/slide1.xml"));
    assert!(pres_rels.contains("slides/slide2.xml"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_docx_and_pptx_render_grounded_sources_and_requires_review_notices() {
    use sovereign_types::SourceCitation;

    let dir = temp_test_dir("grounded_sources");
    let writer = SovereignOfficeWriter::default();

    let sources = vec![
        SourceCitation {
            source_path: "demo/industrial/sop_pump_p12_monitoring.md".into(),
            page: Some(1),
            requires_review: false,
        },
        SourceCitation {
            source_path: "demo/industrial/pump_p12_inspection_scan.png".into(),
            page: None,
            requires_review: true,
        },
    ];

    let out_docx = dir.join("grounded.docx");
    writer
        .write_docx(
            &DocxSpec {
                title: "P-12 Audit".into(),
                subtitle: None,
                sections: vec![DocxSectionSpec {
                    heading: "Findings".into(),
                    paragraphs: vec!["Vibration warning threshold 4.5 mm/s.".into()],
                    tables: vec![],
                    image_paths: vec![],
                }],
                sources: sources.clone(),
            },
            &out_docx,
        )
        .unwrap();
    validate_ooxml(&out_docx).unwrap();
    let doc_xml = read_zip_text(&out_docx, "word/document.xml");
    assert!(doc_xml.contains("Sources &amp; Verification"));
    assert!(doc_xml.contains("sop_pump_p12_monitoring.md (p. 1)"));
    assert!(doc_xml.contains("pump_p12_inspection_scan.png [REQUIRES REVIEW"));

    let out_pptx = dir.join("grounded.pptx");
    writer
        .write_pptx(
            &PptxSpec {
                deck_title: "P-12 Brief".into(),
                slides: vec![PptxSlideSpec {
                    title: "Overview".into(),
                    bullets: vec!["DE vibration exceeded 4.5 mm/s".into()],
                    image_path: None,
                }],
                sources,
            },
            &out_pptx,
        )
        .unwrap();
    validate_ooxml(&out_pptx).unwrap();
    let slide2 = read_zip_text(&out_pptx, "ppt/slides/slide2.xml");
    assert!(slide2.contains("Sources &amp; Verification"));
    assert!(slide2.contains("sop_pump_p12_monitoring.md (p. 1)"));
    assert!(slide2.contains("pump_p12_inspection_scan.png [REQUIRES REVIEW"));

    // Verify PPTX sources paginate cleanly at 8 entries per slide.
    let many_sources: Vec<sovereign_types::SourceCitation> = (1..=10)
        .map(|i| sovereign_types::SourceCitation {
            source_path: format!("industrial/doc_{i:02}.md"),
            page: Some(i),
            requires_review: i == 10,
        })
        .collect();
    let paged_pptx = dir.join("paged_sources.pptx");
    writer
        .write_pptx(
            &PptxSpec {
                deck_title: "Paged Sources".into(),
                slides: vec![PptxSlideSpec {
                    title: "Summary".into(),
                    bullets: vec!["Item 1".into()],
                    image_path: None,
                }],
                sources: many_sources,
            },
            &paged_pptx,
        )
        .unwrap();
    validate_ooxml(&paged_pptx).unwrap();
    let p_slide2 = read_zip_text(&paged_pptx, "ppt/slides/slide2.xml");
    let p_slide3 = read_zip_text(&paged_pptx, "ppt/slides/slide3.xml");
    assert!(p_slide2.contains("Sources &amp; Verification"));
    assert!(p_slide2.contains("industrial/doc_08.md"));
    assert!(!p_slide2.contains("industrial/doc_09.md"));
    assert!(p_slide3.contains("Sources &amp; Verification (2)"));
    assert!(p_slide3.contains("industrial/doc_09.md"));
    assert!(p_slide3.contains("industrial/doc_10.md (p. 10) [REQUIRES REVIEW"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_zip_bomb_entry_exceeding_decompressed_cap() {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated);
        zw.start_file("[Content_Types].xml", opts).unwrap();
        std::io::Write::write_all(
            &mut zw,
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#,
        )
        .unwrap();
        zw.start_file("_rels/.rels", opts).unwrap();
        std::io::Write::write_all(
            &mut zw,
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#,
        )
        .unwrap();
        zw.start_file("word/document.xml", opts).unwrap();
        let chunk = vec![b' '; 64 * 1024];
        for _ in 0..(17 * 16) {
            std::io::Write::write_all(&mut zw, &chunk).unwrap();
        }
        zw.finish().unwrap();
    }
    let err = validate_ooxml_bytes(&cursor.into_inner())
        .expect_err("oversized compressed ZIP entry must fail within decompressed limit");
    assert!(
        err.to_string().to_ascii_lowercase().contains("limit"),
        "{err}"
    );
}
