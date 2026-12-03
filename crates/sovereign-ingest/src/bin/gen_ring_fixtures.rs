//! One-shot generator for the EVAL E2 scan fixtures: text PDF, PDFium
//! render at 1200 px wide, 1.5-degree rotation, light noise, PNG plus
//! `manifest.json`. Verifies both PNGs through `extract_document` with the
//! real OCR models before exiting.
//!
//! Run once from the worktree root:
//! `cargo run -p sovereign-ingest --offline --bin gen_ring_fixtures`.
//! Optional argv[1] overrides the output directory.
use sovereign_ingest::{
    ExtractLimits, IngestPipeline, OarOcrConfig, OarOcrEngine, PdfExtractor, PdfiumExtractor,
};
use std::path::PathBuf;
use std::sync::Arc;

const ROTATION_DEG: f64 = 1.5;
const NOISE_HALF_RANGE: i16 = 6;

struct Invoice {
    file: &'static str,
    invoice_no: &'static str,
    vendor: &'static str,
    date: &'static str,
    total: &'static str,
}

const INVOICES: [Invoice; 2] = [
    Invoice {
        file: "scan_INV-1044.png",
        invoice_no: "INV-1044",
        vendor: "Delta Seals",
        date: "2026-11-21",
        total: "5,120.00",
    },
    Invoice {
        file: "scan_INV-1045.png",
        invoice_no: "INV-1045",
        vendor: "Eastern Valves",
        date: "2026-11-27",
        total: "9,875.25",
    },
];

/// Minimal one-page text PDF with correct xref offsets.
fn text_pdf(lines: &[String]) -> Vec<u8> {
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
    let objects = vec![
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

/// Deterministic xorshift64 (stable fixtures, no RNG dependency).
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn sample_bilinear(img: &image::RgbImage, x: f64, y: f64) -> [u8; 3] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let x0 = x.floor() as i64;
    let y0 = y.floor() as i64;
    let fx = (x - x0 as f64).clamp(0.0, 1.0);
    let fy = (y - y0 as f64).clamp(0.0, 1.0);
    let at = |xx: i64, yy: i64| -> [f64; 3] {
        if xx < 0 || yy < 0 || xx >= w || yy >= h {
            [255.0, 255.0, 255.0]
        } else {
            let p = img.get_pixel(xx as u32, yy as u32);
            [p[0] as f64, p[1] as f64, p[2] as f64]
        }
    };
    let a = at(x0, y0);
    let b = at(x0 + 1, y0);
    let c = at(x0, y0 + 1);
    let d = at(x0 + 1, y0 + 1);
    [
        (a[0] * (1.0 - fx) * (1.0 - fy)
            + b[0] * fx * (1.0 - fy)
            + c[0] * (1.0 - fx) * fy
            + d[0] * fx * fy)
            .round() as u8,
        (a[1] * (1.0 - fx) * (1.0 - fy)
            + b[1] * fx * (1.0 - fy)
            + c[1] * (1.0 - fx) * fy
            + d[1] * fx * fy)
            .round() as u8,
        (a[2] * (1.0 - fx) * (1.0 - fy)
            + b[2] * fx * (1.0 - fy)
            + c[2] * (1.0 - fx) * fy
            + d[2] * fx * fy)
            .round() as u8,
    ]
}

/// Rotate `deg` counter-clockwise about the centre onto an expanded white
/// canvas, then add uniform light noise in `[-NOISE_HALF_RANGE, +range]`.
fn rotate_and_noise(src: &image::RgbImage, deg: f64) -> image::RgbImage {
    let (w, h) = (src.width() as f64, src.height() as f64);
    let theta = deg.to_radians();
    let (cos, sin) = (theta.cos().abs(), theta.sin().abs());
    let nw = (w * cos + h * sin).ceil() as u32;
    let nh = (w * sin + h * cos).ceil() as u32;
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (ncx, ncy) = (nw as f64 / 2.0, nh as f64 / 2.0);
    let (cos_r, sin_r) = (theta.cos(), theta.sin());
    let mut out = image::RgbImage::new(nw, nh);
    let mut rng = XorShift(0x243F_6A88_85A3_0BDB);
    let span = (2 * NOISE_HALF_RANGE + 1) as u64;
    for y in 0..nh {
        for x in 0..nw {
            let dx = x as f64 - ncx;
            let dy = y as f64 - ncy;
            let sx = cos_r * dx + sin_r * dy + cx;
            let sy = -sin_r * dx + cos_r * dy + cy;
            let mut px = sample_bilinear(src, sx, sy);
            for channel in &mut px {
                let noise = (rng.next() % span) as i16 - NOISE_HALF_RANGE;
                *channel = (*channel as i16 + noise).clamp(0, 255) as u8;
            }
            out.put_pixel(x, y, image::Rgb(px));
        }
    }
    out
}

fn stage0_pdfium_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").expect("USERPROFILE is set");
    PathBuf::from(home)
        .join(".gemini/antigravity-cli/brain/41d7717b-cecc-47c6-a77e-bad60e34e167")
        .join("scratch/stage0/bin/pdfium/bin")
}

fn stage0_ocr_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").expect("USERPROFILE is set");
    PathBuf::from(home).join(".cache/maos-models/ocr")
}

fn digits_only(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

fn fail(msg: &str) -> ! {
    eprintln!("gen_ring_fixtures: {msg}");
    std::process::exit(1);
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("eval/ring/fixtures/scans"));
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        fail(&format!("cannot create {}: {e}", out_dir.display()));
    }

    let pdfium = PdfiumExtractor::new(stage0_pdfium_dir());
    if let Err(e) = pdfium.check_available() {
        fail(&format!("PDFium unavailable: {e}"));
    }
    let ocr_dir = stage0_ocr_dir();
    let ocr = OarOcrEngine::new(OarOcrConfig::new(
        ocr_dir.join("pp-ocrv5_mobile_det.onnx"),
        ocr_dir.join("en_pp-ocrv5_mobile_rec.onnx"),
        ocr_dir.join("ppocrv5_en_dict.txt"),
    ));
    let ocr = match ocr {
        Ok(engine) => Arc::new(engine),
        Err(e) => fail(&format!("OCR models unavailable: {e}")),
    };

    let scratch = std::env::temp_dir().join(format!("ring_fixtures_{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&scratch) {
        fail(&format!("cannot create scratch dir: {e}"));
    }
    let render_dir = scratch.join("render");

    let mut files_json = serde_json::Map::new();
    for invoice in &INVOICES {
        let lines = vec![
            "INVOICE".to_owned(),
            format!("Invoice no: {}", invoice.invoice_no),
            format!("Vendor: {}", invoice.vendor),
            format!("Date: {}", invoice.date),
            format!("Total: {}", invoice.total),
            "Thank you for your business.".to_owned(),
        ];
        let pdf_path = scratch.join(format!("{}.pdf", invoice.invoice_no));
        if let Err(e) = std::fs::write(&pdf_path, text_pdf(&lines)) {
            fail(&format!("cannot write pdf: {e}"));
        }
        // Threshold renders every page at 1200 px wide regardless of text.
        let pages = match pdfium.extract_pages(&pdf_path, usize::MAX, &render_dir) {
            Ok(pages) => pages,
            Err(e) => fail(&format!("PDFium render failed: {e}")),
        };
        let rendered = pages
            .first()
            .and_then(|p| p.rendered_image_path.clone())
            .unwrap_or_else(|| fail("PDFium produced no render"));
        let src = match image::open(&rendered) {
            Ok(img) => img.to_rgb8(),
            Err(e) => fail(&format!("cannot open render: {e}")),
        };
        if src.width() != 1200 {
            fail(&format!("render is {} px wide, want 1200", src.width()));
        }
        let out_path = out_dir.join(invoice.file);
        rotate_and_noise(&src, ROTATION_DEG)
            .save(&out_path)
            .unwrap_or_else(|e| fail(&format!("cannot save {}: {e}", out_path.display())));
        println!("wrote {}", out_path.display());
        files_json.insert(
            invoice.file.to_owned(),
            serde_json::json!({
                "invoice_no": invoice.invoice_no,
                "vendor": invoice.vendor,
                "date": invoice.date,
                "total": invoice.total,
            }),
        );
    }

    let manifest = serde_json::json!({
        "generator": "gen_ring_fixtures",
        "rotation_deg": ROTATION_DEG,
        "noise": format!("uniform+-{NOISE_HALF_RANGE}"),
        "files": files_json,
    });
    let manifest_path = out_dir.join("manifest.json");
    if let Err(e) = std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    ) {
        fail(&format!("cannot write manifest: {e}"));
    }
    println!("wrote {}", manifest_path.display());

    // Verify through the real extraction path before declaring success.
    let pipeline = IngestPipeline::new().with_ocr(ocr);
    for invoice in &INVOICES {
        let bytes = match std::fs::read(out_dir.join(invoice.file)) {
            Ok(bytes) => bytes,
            Err(e) => fail(&format!("cannot reread {}: {e}", invoice.file)),
        };
        let doc = match pipeline.extract_document(&bytes, invoice.file, &ExtractLimits::default()) {
            Ok(doc) => doc,
            Err(e) => fail(&format!("extract failed for {}: {e}", invoice.file)),
        };
        let text = doc.pages.first().map(|p| p.text.as_str()).unwrap_or("");
        if !text.contains(invoice.invoice_no) {
            fail(&format!(
                "OCR text misses {} in {}:\n{text}",
                invoice.invoice_no, invoice.file
            ));
        }
        if !digits_only(text).contains(&digits_only(invoice.total)) {
            fail(&format!(
                "OCR text misses total digits in {}:\n{text}",
                invoice.file
            ));
        }
        println!("verified {}", invoice.file);
    }

    let _ = std::fs::remove_dir_all(&scratch);
    println!("done: 2 scans + manifest.json in {}", out_dir.display());
}
