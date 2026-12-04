use crate::ring::types::{DocTable, RingError, RingResult, TableCellValue};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

pub type ExtractFuture<'a, T> = Pin<Box<dyn Future<Output = RingResult<T>> + Send + 'a>>;

pub const PLAIN_TEXT_EXTENSIONS: &[&str] = &["txt", "md", "csv", "json", "log"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedText {
    pub pages: Vec<String>,
    pub kind: String,
    pub truncated: bool,
    #[serde(default)]
    pub requires_review: bool,
    #[serde(default)]
    pub tables: Vec<DocTable>,
}

pub trait DocExtractor: Send + Sync {
    fn extract<'a>(&'a self, bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText>;

    /// Extension hook allowing `inspector` (A7) to run vision on sparse-OCR images only.
    fn extract_for_agent<'a>(
        &'a self,
        bytes: Vec<u8>,
        name: &'a str,
        _allow_vision: bool,
    ) -> ExtractFuture<'a, ExtractedText> {
        self.extract(bytes, name)
    }
}

pub fn file_ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_plain_text_ext(ext: &str) -> bool {
    PLAIN_TEXT_EXTENSIONS.contains(&ext)
}

pub fn extract_plain_text_bytes(bytes: &[u8], ext: &str) -> RingResult<ExtractedText> {
    if !is_plain_text_ext(ext) {
        return Err(RingError::new(
            "extract_unsupported",
            format!("no extractor available for '.{ext}'"),
        ));
    }
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|e| RingError::invalid_input(format!("document is not valid UTF-8 text: {e}")))?;
    let tables = if ext == "csv" {
        parse_csv_tables(&text)
    } else {
        Vec::new()
    };
    Ok(ExtractedText {
        pages: vec![text],
        kind: ext.to_owned(),
        truncated: false,
        requires_review: false,
        tables,
    })
}

/// Parse CSV text into a single [`DocTable`] when non-empty.
pub fn parse_csv_tables(text: &str) -> Vec<DocTable> {
    let mut rows_iter = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .map(parse_csv_line);
    let Some(header) = rows_iter.next() else {
        return Vec::new();
    };
    if header.is_empty() {
        return Vec::new();
    }
    let cols = header.len();
    let mut rows = Vec::new();
    for raw_row in rows_iter {
        let mut cells = Vec::with_capacity(cols);
        for c in 0..cols {
            let cell = raw_row.get(c).map(String::as_str).unwrap_or("").trim();
            cells.push(classify_csv_cell(cell));
        }
        rows.push(cells);
    }
    vec![DocTable {
        name: "csv".to_owned(),
        header,
        rows,
        page: None,
    }]
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                out.push(cur.trim().to_owned());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    out.push(cur.trim().to_owned());
    out
}

fn classify_csv_cell(raw: &str) -> TableCellValue {
    if raw.is_empty() {
        return TableCellValue::Empty;
    }
    if let Ok(n) = raw.replace(',', "").parse::<f64>() {
        if n.is_finite() {
            return TableCellValue::Number(n);
        }
    }
    TableCellValue::Text(raw.to_owned())
}

/// Lightweight text-only [`DocExtractor`] for `txt`, `md`, `csv`, `json`, and `log` files.
pub struct PlainTextExtractor;

impl DocExtractor for PlainTextExtractor {
    fn extract<'a>(&'a self, bytes: Vec<u8>, name: &'a str) -> ExtractFuture<'a, ExtractedText> {
        Box::pin(async move {
            let ext = file_ext_lower(name);
            extract_plain_text_bytes(&bytes, &ext)
        })
    }
}
