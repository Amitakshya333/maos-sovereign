//! One-shot document reading for the Ring tools (`read_document`,
//! `extract_table`, `extract_fields`): bytes in, pages of text plus tables
//! out. Pure extraction over the existing PDFium / OCR backends; no KB
//! writes, no VLM, no network.
use crate::pipeline::IngestPipeline;
use crate::temp::TempWorkDir;
use calamine::Reader;
use sovereign_types::{Result, SovereignError};
use std::io::{Cursor, Read};

/// Document flavour, decided by lower-cased file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    Text,
    Csv,
    Pdf,
    Image,
    Docx,
    Xlsx,
}

/// Where a page's text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSource {
    TextLayer,
    Ocr,
    Cells,
}

/// One page of extracted text. `index` is 1-based (matches `read_document`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageText {
    pub index: u32,
    pub text: String,
    pub source: TextSource,
}

/// One table cell.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Text(String),
    Number(f64),
    Date(String /* YYYY-MM-DD */),
    Empty,
}

/// One detected table. `page` carries the 1-based sheet number for xlsx and
/// is `None` otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub name: String,
    pub header: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    pub page: Option<u32>,
}

/// Output of [`IngestPipeline::extract_document`].
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedDoc {
    pub kind: DocKind,
    pub pages: Vec<PageText>,
    pub tables: Vec<Table>,
    pub truncated: bool,
}

/// Output caps. Over a limit the output is cut and `truncated` is set;
/// limits never produce an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractLimits {
    pub max_bytes: u64,
    pub max_pages: u32,
    pub max_rows: u32,
    pub max_chars: usize,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_bytes: 20 * 1024 * 1024,
            max_pages: 30,
            max_rows: 5000,
            max_chars: 200_000,
        }
    }
}

/// Running output budget shared by pages and tables.
struct Budget {
    chars_left: usize,
    rows_left: u32,
    truncated: bool,
}

impl Budget {
    fn new(limits: &ExtractLimits) -> Self {
        Self {
            chars_left: limits.max_chars,
            rows_left: limits.max_rows,
            truncated: false,
        }
    }

    /// Claim `s`, cutting it at a char boundary when the budget is spent.
    fn take_text(&mut self, s: &str) -> String {
        let len = s.chars().count();
        if len <= self.chars_left {
            self.chars_left -= len;
            return s.to_owned();
        }
        self.truncated = true;
        let kept: String = s.chars().take(self.chars_left).collect();
        self.chars_left = 0;
        kept
    }

    /// How many of `n` rows still fit.
    fn take_rows(&mut self, n: usize) -> usize {
        let allowed = (self.rows_left as usize).min(n);
        if allowed < n {
            self.truncated = true;
        }
        self.rows_left -= allowed as u32;
        allowed
    }
}

fn extension_of(file_name: &str) -> String {
    file_name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn file_stem_of(file_name: &str) -> String {
    match file_name.rfind('.') {
        Some(i) => file_name[..i].to_owned(),
        None => file_name.to_owned(),
    }
}

/// Cut `s` to at most `max_bytes` bytes at a char boundary.
fn cut_str_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Parse a cell as a number: plain floats plus thousands separators
/// (`12,450.00`). Anything else (including NaN/inf) is not a number.
fn parse_number_cell(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<f64>() {
        return n.is_finite().then_some(n);
    }
    let (neg, rest) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let mut dot = rest.split('.');
    let int_part = dot.next()?;
    let frac_part = dot.next();
    if dot.next().is_some() {
        return None;
    }
    let groups: Vec<&str> = int_part.split(',').collect();
    if groups.len() < 2 {
        return None;
    }
    if groups[0].is_empty() || groups[0].len() > 3 || !groups[0].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    for g in &groups[1..] {
        if g.len() != 3 || !g.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    if let Some(f) = frac_part {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let mut plain = String::with_capacity(rest.len());
    for g in groups {
        plain.push_str(g);
    }
    if let Some(f) = frac_part {
        plain.push('.');
        plain.push_str(f);
    }
    let mut n: f64 = plain.parse().ok()?;
    if neg {
        n = -n;
    }
    n.is_finite().then_some(n)
}

fn text_cell(s: &str) -> Cell {
    let t = s.trim();
    if t.is_empty() {
        return Cell::Empty;
    }
    if let Some(n) = parse_number_cell(t) {
        return Cell::Number(n);
    }
    Cell::Text(t.to_owned())
}

fn cell_to_string(cell: &Cell) -> String {
    match cell {
        Cell::Text(s) => s.clone(),
        Cell::Number(n) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                format!("{}", *n as i64)
            } else {
                format!("{n}")
            }
        }
        Cell::Date(s) => s.clone(),
        Cell::Empty => String::new(),
    }
}

/// Parse delimiter-separated text (quotes with `""` escapes; newlines may
/// hide inside quotes). Returns rows of raw fields.
fn parse_delimited(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == delimiter {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if c != '\r' {
            field.push(c);
        }
    }
    row.push(field);
    // A trailing newline leaves one empty phantom row; drop it.
    if row.iter().all(|f| f.is_empty()) && !rows.is_empty() {
        return rows;
    }
    rows.push(row);
    rows
}

/// Delimiter = the most frequent of `,` `;` tab in the first line.
fn detect_delimiter(first_line: &str) -> char {
    let mut best = ',';
    let mut best_count = 0;
    for d in [',', ';', '\t'] {
        let count = first_line.chars().filter(|&c| c == d).count();
        if count > best_count {
            best_count = count;
            best = d;
        }
    }
    best
}

fn extract_csv(text: &str, table_name: String, budget: &mut Budget) -> (Vec<PageText>, Vec<Table>) {
    let first_line = text.lines().next().unwrap_or("");
    let rows = parse_delimited(text, detect_delimiter(first_line));
    let mut table_rows: Vec<Vec<Cell>> = Vec::new();
    let mut header: Vec<String> = Vec::new();
    for (i, fields) in rows.iter().enumerate() {
        if i == 0 {
            header = fields.iter().map(|f| budget.take_text(f.trim())).collect();
        } else {
            table_rows.push(fields.iter().map(|f| text_cell(f)).collect());
        }
    }
    // Cell text shares the char budget with pages.
    for row in &table_rows {
        for cell in row {
            if let Cell::Text(s) = cell {
                let _ = budget.take_text(s);
            }
        }
    }
    let allowed = budget.take_rows(table_rows.len());
    table_rows.truncate(allowed);
    let pages = vec![PageText {
        index: 1,
        text: budget.take_text(text),
        source: TextSource::TextLayer,
    }];
    let tables = vec![Table {
        name: table_name,
        header,
        rows: table_rows,
        page: None,
    }];
    (pages, tables)
}

fn calamine_cell_to_cell(data: &calamine::Data) -> Cell {
    use calamine::Data;
    match data {
        Data::Empty => Cell::Empty,
        Data::String(s) => text_cell(s),
        Data::Float(f) => Cell::Number(*f),
        Data::Int(i) => Cell::Number(*i as f64),
        Data::Bool(b) => Cell::Text(b.to_string()),
        Data::DateTime(dt) => {
            let (y, m, d, _, _, _, _) = dt.to_ymd_hms_milli();
            Cell::Date(format!("{y:04}-{m:02}-{d:02}"))
        }
        Data::DateTimeIso(s) => {
            if s.len() >= 10 && s.is_char_boundary(10) && s.as_bytes()[4] == b'-' {
                Cell::Date(s[..10].to_owned())
            } else {
                Cell::Text(s.clone())
            }
        }
        Data::DurationIso(s) => Cell::Text(s.clone()),
        Data::Error(e) => Cell::Text(format!("{e:?}")),
    }
}

fn preflight_xlsx_zip_bomb(bytes: &[u8]) -> Result<()> {
    const MAX_XLSX_ENTRIES: usize = 2048;
    const MIN_XLSX_UNCOMPRESSED_FLOOR: u64 = 32 * 1024 * 1024;
    const MAX_XLSX_UNCOMPRESSED_CEIL: u64 = 128 * 1024 * 1024;
    let cursor = Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(cursor)
        .map_err(|e| SovereignError::InvalidInput(format!("not a readable xlsx: {e}")))?;
    if zip.len() > MAX_XLSX_ENTRIES {
        return Err(SovereignError::InvalidInput(format!(
            "xlsx archive has {} entries (max {MAX_XLSX_ENTRIES})",
            zip.len()
        )));
    }
    let limit = (bytes.len() as u64)
        .saturating_mul(50)
        .clamp(MIN_XLSX_UNCOMPRESSED_FLOOR, MAX_XLSX_UNCOMPRESSED_CEIL);
    let mut total_uncompressed: u64 = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| {
            SovereignError::InvalidInput(format!("invalid xlsx zip entry: {e}"))
        })?;
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > limit {
            return Err(SovereignError::InvalidInput(format!(
                "xlsx uncompressed payload exceeds {limit}-byte decompression limit"
            )));
        }
    }
    Ok(())
}

fn extract_xlsx(bytes: &[u8], budget: &mut Budget) -> Result<(Vec<PageText>, Vec<Table>)> {
    preflight_xlsx_zip_bomb(bytes)?;
    let cursor = Cursor::new(bytes);
    let mut workbook: calamine::Xlsx<_> = calamine::open_workbook_from_rs(cursor)
        .map_err(|e| SovereignError::InvalidInput(format!("not a readable xlsx: {e}")))?;
    let mut pages = Vec::new();
    let mut tables = Vec::new();
    for (sheet_idx, sheet_name) in workbook.sheet_names().into_iter().enumerate() {
        if budget.rows_left == 0 {
            budget.truncated = true;
            break;
        }
        let range = workbook
            .worksheet_range(&sheet_name)
            .map_err(|e| SovereignError::InvalidInput(format!("unreadable sheet: {e}")))?;
        // First non-empty row is the header; all-empty rows are skipped.
        let mut rows_iter = range
            .rows()
            .filter(|r| r.iter().any(|c| !matches!(c, calamine::Data::Empty)));
        let header: Vec<String> = match rows_iter.next() {
            Some(cells) => cells
                .iter()
                .map(|c| budget.take_text(&cell_to_string(&calamine_cell_to_cell(c))))
                .collect(),
            None => Vec::new(),
        };
        let row_cap = budget.rows_left as usize;
        let mut table_rows: Vec<Vec<Cell>> = Vec::new();
        for cells in rows_iter {
            if table_rows.len() >= row_cap {
                budget.truncated = true;
                break;
            }
            let row: Vec<Cell> = cells.iter().map(calamine_cell_to_cell).collect();
            for cell in &row {
                if let Cell::Text(s) = cell {
                    let _ = budget.take_text(s);
                }
            }
            table_rows.push(row);
        }
        let allowed = budget.take_rows(table_rows.len());
        table_rows.truncate(allowed);
        let mut dump = String::new();
        if !header.is_empty() {
            dump.push_str(&header.join("\t"));
            dump.push('\n');
        }
        for row in &table_rows {
            let line: Vec<String> = row.iter().map(cell_to_string).collect();
            dump.push_str(&line.join("\t"));
            dump.push('\n');
        }
        pages.push(PageText {
            index: sheet_idx as u32 + 1,
            text: budget.take_text(dump.trim_end()),
            source: TextSource::Cells,
        });
        tables.push(Table {
            name: sheet_name,
            header,
            rows: table_rows,
            page: Some(sheet_idx as u32 + 1),
        });
    }
    Ok((pages, tables))
}

/// Minimal `word/document.xml` walk: body paragraphs plus one table per
/// `w:tbl` (first row = header). Table paragraphs stay out of the page text.
fn extract_docx(
    bytes: &[u8],
    max_xml_bytes: u64,
    budget: &mut Budget,
) -> Result<(Vec<PageText>, Vec<Table>)> {
    let cursor = Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(cursor)
        .map_err(|e| SovereignError::InvalidInput(format!("not a readable docx: {e}")))?;
    let entry = zip
        .by_name("word/document.xml")
        .map_err(|_| SovereignError::InvalidInput("docx without word/document.xml".to_owned()))?;
    let cap = (entry.size() as usize).min(max_xml_bytes.min(16 * 1024 * 1024) as usize);
    let mut xml_bytes = Vec::with_capacity(cap);
    entry
        .take(max_xml_bytes.saturating_add(1))
        .read_to_end(&mut xml_bytes)
        .map_err(|e| SovereignError::InvalidInput(format!("unreadable document.xml: {e}")))?;
    if (xml_bytes.len() as u64) > max_xml_bytes {
        return Err(SovereignError::InvalidInput(format!(
            "docx word/document.xml exceeds {max_xml_bytes}-byte decompression limit"
        )));
    }
    let xml = String::from_utf8(xml_bytes)
        .map_err(|e| SovereignError::InvalidInput(format!("unreadable document.xml: {e}")))?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut paragraphs: Vec<String> = Vec::new();
    let mut tables: Vec<Table> = Vec::new();
    let mut current_para = String::new();
    let mut in_para = false;
    let mut in_t = false;
    let mut table_depth: u32 = 0;
    let mut current_rows: Vec<Vec<Cell>> = Vec::new();
    let mut current_row: Vec<Cell> = Vec::new();
    let mut current_cell: Vec<String> = Vec::new();
    let mut in_cell = false;

    loop {
        let event = reader
            .read_event()
            .map_err(|e| SovereignError::InvalidInput(format!("malformed document.xml: {e}")))?;
        match &event {
            quick_xml::events::Event::Eof => break,
            quick_xml::events::Event::Start(e) | quick_xml::events::Event::Empty(e) => {
                match e.name().as_ref() {
                    b"w:tbl" => {
                        if table_depth == 0 {
                            current_rows.clear();
                        }
                        table_depth += 1;
                    }
                    b"w:tr" if table_depth == 1 => {
                        current_row.clear();
                    }
                    b"w:tc" => {
                        current_cell.clear();
                        in_cell = true;
                    }
                    b"w:p" => {
                        current_para.clear();
                        in_para = true;
                    }
                    b"w:tab" if in_para => {
                        current_para.push('\t');
                    }
                    b"w:br" | b"w:cr" if in_para => {
                        current_para.push('\n');
                    }
                    b"w:t" => {
                        in_t = true;
                    }
                    _ => {}
                }
                // Empty elements close immediately.
                if matches!(&event, quick_xml::events::Event::Empty(_)) {
                    match e.name().as_ref() {
                        b"w:p" => {
                            flush_para(
                                &mut current_para,
                                &mut in_para,
                                table_depth,
                                &mut paragraphs,
                                &mut current_cell,
                                in_cell,
                            );
                        }
                        b"w:tc" => {
                            flush_cell(&mut current_cell, &mut in_cell, &mut current_row);
                        }
                        _ => {}
                    }
                }
            }
            quick_xml::events::Event::End(e) => match e.name().as_ref() {
                b"w:p" => {
                    flush_para(
                        &mut current_para,
                        &mut in_para,
                        table_depth,
                        &mut paragraphs,
                        &mut current_cell,
                        in_cell,
                    );
                }
                b"w:t" => {
                    in_t = false;
                }
                b"w:tc" => {
                    flush_cell(&mut current_cell, &mut in_cell, &mut current_row);
                }
                b"w:tr" if table_depth == 1 && !current_row.is_empty() => {
                    current_rows.push(std::mem::take(&mut current_row));
                }
                b"w:tbl" => {
                    if table_depth == 1 && !current_rows.is_empty() {
                        let mut rows = std::mem::take(&mut current_rows);
                        let header: Vec<String> =
                            rows.remove(0).iter().map(cell_to_string).collect();
                        for h in &header {
                            let _ = budget.take_text(h);
                        }
                        for row in &rows {
                            for cell in row {
                                if let Cell::Text(s) = cell {
                                    let _ = budget.take_text(s);
                                }
                            }
                        }
                        let allowed = budget.take_rows(rows.len());
                        rows.truncate(allowed);
                        tables.push(Table {
                            name: format!("table_{}", tables.len() + 1),
                            header,
                            rows,
                            page: None,
                        });
                    }
                    table_depth = table_depth.saturating_sub(1);
                }
                _ => {}
            },
            quick_xml::events::Event::Text(e) if in_para && in_t => {
                let text = e.unescape().map_err(|e| {
                    SovereignError::InvalidInput(format!("malformed document.xml: {e}"))
                })?;
                current_para.push_str(&text);
            }
            _ => {}
        }
    }

    let joined = paragraphs.join("\n");
    let pages = vec![PageText {
        index: 1,
        text: budget.take_text(&joined),
        source: TextSource::TextLayer,
    }];
    Ok((pages, tables))
}

fn flush_para(
    current_para: &mut String,
    in_para: &mut bool,
    table_depth: u32,
    paragraphs: &mut Vec<String>,
    current_cell: &mut Vec<String>,
    in_cell: bool,
) {
    if !*in_para {
        return;
    }
    *in_para = false;
    let text = std::mem::take(current_para);
    if table_depth == 0 {
        paragraphs.push(text);
    } else if in_cell {
        current_cell.push(text);
    }
}

fn flush_cell(current_cell: &mut Vec<String>, in_cell: &mut bool, current_row: &mut Vec<Cell>) {
    if !*in_cell {
        return;
    }
    *in_cell = false;
    let joined = current_cell.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        current_row.push(Cell::Empty);
    } else {
        current_row.push(Cell::Text(trimmed.to_owned()));
    }
    current_cell.clear();
}

fn spill_to_temp_file(
    bytes: &[u8],
    file_name: &str,
    dir: &TempWorkDir,
) -> Result<std::path::PathBuf> {
    let safe: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.path().join(if safe.is_empty() {
        "input.bin".to_owned()
    } else {
        safe
    });
    std::fs::write(&path, bytes)
        .map_err(|e| SovereignError::Io(format!("failed to spill input file: {e}")))?;
    Ok(path)
}

impl IngestPipeline {
    /// Turn one file's bytes into pages of text plus tables. Decided by
    /// lower-cased extension; over a limit the output is cut and `truncated`
    /// is set instead of erroring. Unknown extensions are an error.
    pub fn extract_document(
        &self,
        bytes: &[u8],
        file_name: &str,
        limits: &ExtractLimits,
    ) -> Result<ExtractedDoc> {
        let ext = extension_of(file_name);
        let mut budget = Budget::new(limits);
        let over_bytes = (bytes.len() as u64) > limits.max_bytes;
        if over_bytes {
            budget.truncated = true;
        }

        let (kind, pages, tables) = match ext.as_str() {
            "txt" | "md" | "log" | "json" => {
                let full = String::from_utf8_lossy(bytes);
                let cut = if over_bytes {
                    cut_str_bytes(&full, limits.max_bytes as usize)
                } else {
                    &full
                };
                let pages = vec![PageText {
                    index: 1,
                    text: budget.take_text(cut),
                    source: TextSource::TextLayer,
                }];
                (DocKind::Text, pages, Vec::new())
            }
            "csv" => {
                let full = String::from_utf8_lossy(bytes);
                let cut = if over_bytes {
                    cut_str_bytes(&full, limits.max_bytes as usize)
                } else {
                    &full
                };
                let (pages, tables) = extract_csv(cut, file_stem_of(file_name), &mut budget);
                (DocKind::Csv, pages, tables)
            }
            "pdf" => {
                let (pages, tables) =
                    self.extract_pdf_pages(bytes, file_name, limits, &mut budget)?;
                (DocKind::Pdf, pages, tables)
            }
            "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp" => {
                let text = self.extract_image_text(bytes, file_name)?;
                let pages = vec![PageText {
                    index: 1,
                    text: budget.take_text(&text),
                    source: TextSource::Ocr,
                }];
                (DocKind::Image, pages, Vec::new())
            }
            "docx" => {
                let (pages, tables) = extract_docx(bytes, limits.max_bytes, &mut budget)?;
                (DocKind::Docx, pages, tables)
            }
            "xlsx" => {
                let (pages, tables) = extract_xlsx(bytes, &mut budget)?;
                (DocKind::Xlsx, pages, tables)
            }
            _ => {
                return Err(SovereignError::InvalidInput(format!(
                    "unsupported extension for extraction: {file_name}"
                )));
            }
        };

        Ok(ExtractedDoc {
            kind,
            pages,
            tables,
            truncated: budget.truncated,
        })
    }

    /// PDF pages via the existing backend; pages under 20 non-space chars go
    /// through OCR. No table detection for PDF.
    fn extract_pdf_pages(
        &self,
        bytes: &[u8],
        file_name: &str,
        limits: &ExtractLimits,
        budget: &mut Budget,
    ) -> Result<(Vec<PageText>, Vec<Table>)> {
        let pdf = self.pdf_backend().ok_or_else(|| {
            SovereignError::Unavailable("PDF extractor is not configured".to_owned())
        })?;
        let dir = TempWorkDir::new("ring_extract_pdf")?;
        let path = spill_to_temp_file(bytes, file_name, &dir)?;
        let render_dir = dir.path().join("render");
        let pdf_pages = pdf.extract_pages_capped(&path, 20, Some(limits.max_pages), &render_dir)?;
        let mut pages = Vec::new();
        for (i, page) in pdf_pages.iter().enumerate() {
            if i as u32 >= limits.max_pages {
                budget.truncated = true;
                break;
            }
            if let Some(rendered) = page.rendered_image_path.as_deref() {
                let ocr = self.ocr_backend().ok_or_else(|| {
                    SovereignError::Unavailable("OCR engine is not configured".to_owned())
                })?;
                let out = ocr.extract_text(rendered)?;
                let prefix = if page.text.trim().is_empty() {
                    None
                } else {
                    Some(page.text.as_str())
                };
                let text = crate::pipeline::combine_text_with_prefix(prefix, &out.full_text);
                pages.push(PageText {
                    index: page.page_number,
                    text: budget.take_text(&text),
                    source: TextSource::Ocr,
                });
            } else {
                pages.push(PageText {
                    index: page.page_number,
                    text: budget.take_text(&page.text),
                    source: TextSource::TextLayer,
                });
            }
        }
        Ok((pages, Vec::new()))
    }

    /// Image bytes through the existing OCR engine, one page.
    fn extract_image_text(&self, bytes: &[u8], file_name: &str) -> Result<String> {
        let ocr = self.ocr_backend().ok_or_else(|| {
            SovereignError::Unavailable("OCR engine is not configured".to_owned())
        })?;
        let dir = TempWorkDir::new("ring_extract_img")?;
        let path = spill_to_temp_file(bytes, file_name, &dir)?;
        crate::pipeline::check_image_safety(&path)?;
        Ok(ocr.extract_text(&path)?.full_text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datetime_iso_multibyte_utf8_at_byte_ten_does_not_panic() {
        let s = "2026-01-9\u{00E9}1".to_owned();
        assert!(s.len() >= 10 && s.as_bytes()[4] == b'-' && !s.is_char_boundary(10));
        let cell = calamine_cell_to_cell(&calamine::Data::DateTimeIso(s.clone()));
        assert_eq!(cell, Cell::Text(s));
    }
}
