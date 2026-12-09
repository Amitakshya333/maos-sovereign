//! Generic tabular file readers (CSV, XLSX, JSON, NDJSON) for connectors and
//! the deterministic profiler. Every reader produces a [`Table`] (header plus
//! rows of [`Cell`]); column classification lives in `profile.rs`.

use sovereign_types::{Result, SovereignError};
use std::path::Path;

/// Supported file kinds (matches CONTRACTS `doc_manifest.media_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Csv,
    Xlsx,
    Json,
    Ndjson,
    Pdf,
    Docx,
    Md,
    Txt,
    Image,
}

impl MediaType {
    /// CONTRACTS media type string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Xlsx => "xlsx",
            Self::Json => "json",
            Self::Ndjson => "ndjson",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Md => "md",
            Self::Txt => "txt",
            Self::Image => "image",
        }
    }

    /// Tabular kinds readable via [`read_table`].
    pub fn is_tabular(self) -> bool {
        matches!(self, Self::Csv | Self::Xlsx | Self::Json | Self::Ndjson)
    }
}

/// Detect media type from the file extension (`None` = unsupported, skipped).
pub fn media_type_for_path(path: &Path) -> Option<MediaType> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "csv" => Some(MediaType::Csv),
        "xlsx" | "xlsm" => Some(MediaType::Xlsx),
        "json" => Some(MediaType::Json),
        "ndjson" => Some(MediaType::Ndjson),
        "pdf" => Some(MediaType::Pdf),
        "docx" => Some(MediaType::Docx),
        "md" | "markdown" => Some(MediaType::Md),
        "txt" => Some(MediaType::Txt),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => Some(MediaType::Image),
        _ => None,
    }
}

/// One table cell.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Num(f64),
    Text(String),
    Bool(bool),
}

impl Cell {
    /// Display text for entity keys and text pooling (`None` for Null).
    pub fn display(&self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Num(v) => Some(float_text(*v)),
            Self::Text(s) => Some(s.clone()),
            Self::Bool(b) => Some(b.to_string()),
        }
    }

    /// Finite numeric value: native numbers plus parseable text.
    pub fn coerced_num(&self) -> Option<f64> {
        match self {
            Self::Num(v) if v.is_finite() => Some(*v),
            Self::Text(s) => parse_finite(s),
            _ => None,
        }
    }
}

fn float_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn parse_finite(text: &str) -> Option<f64> {
    match sovereign_safety::numeric::parse_numeric(text) {
        Ok(v) if v.is_finite() => Some(v),
        _ => None,
    }
}

/// Header plus rows; short rows pad with Null, long rows truncate.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

impl Table {
    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name)
    }
}

/// Read any supported tabular file into a [`Table`].
pub fn read_table(path: &Path, media: MediaType) -> Result<Table> {
    match media {
        MediaType::Csv => {
            let bytes = std::fs::read(path).map_err(io_err)?;
            parse_csv_bytes(&bytes)
        }
        MediaType::Xlsx => read_xlsx_first_sheet(path),
        MediaType::Json => {
            let bytes = std::fs::read(path).map_err(io_err)?;
            parse_json_table(&bytes)
        }
        MediaType::Ndjson => {
            let bytes = std::fs::read(path).map_err(io_err)?;
            parse_ndjson_table(&bytes)
        }
        _ => Err(SovereignError::InvalidInput(format!(
            "not a tabular file: {}",
            path.display()
        ))),
    }
}

fn io_err(err: std::io::Error) -> SovereignError {
    SovereignError::Io(format!("failed to read table file: {err}"))
}

fn utf8_text(bytes: &[u8], what: &str) -> Result<String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| SovereignError::InvalidInput(format!("{what} is not valid UTF-8")))?;
    Ok(text.strip_prefix('\u{FEFF}').unwrap_or(text).to_owned())
}

/// Normalize a header row: trim, fill blanks, de-duplicate (deterministic).
fn normalize_header(raw: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    raw.into_iter()
        .enumerate()
        .map(|(idx, name)| {
            let stem = name.trim();
            let stem = if stem.is_empty() {
                format!("column_{}", idx + 1)
            } else {
                stem.to_owned()
            };
            let mut candidate = stem.clone();
            let mut suffix = 2;
            while seen.contains(&candidate) {
                candidate = format!("{stem}_{suffix}");
                suffix += 1;
            }
            seen.insert(candidate.clone());
            candidate
        })
        .collect()
}

fn fit_row(mut cells: Vec<Cell>, width: usize) -> Vec<Cell> {
    cells.truncate(width);
    while cells.len() < width {
        cells.push(Cell::Null);
    }
    cells
}

/// Parse CSV bytes (quotes with `""` escapes, CR/LF, first row is the header).
pub fn parse_csv_bytes(bytes: &[u8]) -> Result<Table> {
    if bytes.len() > sovereign_safety::parser::MAX_CSV_BYTES {
        return Err(SovereignError::InvalidInput(format!(
            "csv exceeds {} byte limit",
            sovereign_safety::parser::MAX_CSV_BYTES
        )));
    }
    let text = utf8_text(bytes, "csv")?;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut field = String::new();
    let mut row: Vec<String> = Vec::new();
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
        } else if c == '"' && field.is_empty() {
            in_quotes = true;
        } else if c == ',' {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            push_csv_row(&mut rows, std::mem::take(&mut row));
        } else {
            field.push(c);
        }
    }
    if in_quotes {
        return Err(SovereignError::InvalidInput(
            "csv has an unterminated quoted field".into(),
        ));
    }
    row.push(field);
    push_csv_row(&mut rows, row);
    let mut rows = rows.into_iter();
    let header = match rows.next() {
        Some(header) => normalize_header(header),
        None => {
            return Ok(Table {
                columns: Vec::new(),
                rows: Vec::new(),
            })
        }
    };
    let width = header.len();
    let table_rows = rows
        .map(|fields| {
            fit_row(
                fields
                    .into_iter()
                    .map(|f| {
                        let trimmed = f.trim().trim_end_matches('\r');
                        if trimmed.is_empty() {
                            Cell::Null
                        } else {
                            Cell::Text(trimmed.to_owned())
                        }
                    })
                    .collect(),
                width,
            )
        })
        .collect();
    Ok(Table {
        columns: header,
        rows: table_rows,
    })
}

fn push_csv_row(rows: &mut Vec<Vec<String>>, row: Vec<String>) {
    if row.iter().all(|f| f.trim().is_empty()) {
        return;
    }
    rows.push(
        row.into_iter()
            .map(|f| f.trim_end_matches('\r').to_owned())
            .collect(),
    );
}

/// Read the first sheet of an XLSX workbook (first non-empty row is the header).
pub fn read_xlsx_first_sheet(path: &Path) -> Result<Table> {
    use calamine::{open_workbook_from_rs, Data, Reader, Xlsx};
    let file = std::fs::File::open(path).map_err(io_err)?;
    let mut workbook: Xlsx<_> = open_workbook_from_rs(file)
        .map_err(|e| SovereignError::InvalidInput(format!("not a readable xlsx: {e}")))?;
    let sheet = workbook
        .sheet_names()
        .into_iter()
        .next()
        .ok_or_else(|| SovereignError::InvalidInput("xlsx has no sheets".to_owned()))?;
    let range = workbook
        .worksheet_range(&sheet)
        .map_err(|e| SovereignError::InvalidInput(format!("unreadable sheet: {e}")))?;
    let mut rows_iter = range
        .rows()
        .filter(|r| r.iter().any(|c| !matches!(c, Data::Empty)));
    let header = match rows_iter.next() {
        Some(cells) => normalize_header(
            cells
                .iter()
                .map(|c| xlsx_cell(c).display().unwrap_or_default())
                .collect(),
        ),
        None => {
            return Ok(Table {
                columns: Vec::new(),
                rows: Vec::new(),
            })
        }
    };
    let width = header.len();
    let table_rows = rows_iter
        .map(|cells| fit_row(cells.iter().map(xlsx_cell).collect(), width))
        .collect();
    Ok(Table {
        columns: header,
        rows: table_rows,
    })
}

fn xlsx_cell(data: &calamine::Data) -> Cell {
    use calamine::Data;
    match data {
        Data::Empty => Cell::Null,
        Data::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Cell::Null
            } else {
                Cell::Text(trimmed.to_owned())
            }
        }
        Data::Float(f) if f.is_finite() => Cell::Num(*f),
        Data::Float(_) => Cell::Null,
        Data::Int(i) => Cell::Num(*i as f64),
        Data::Bool(b) => Cell::Bool(*b),
        Data::DateTime(dt) => {
            let (y, m, d, hh, mm, ss, _) = dt.to_ymd_hms_milli();
            Cell::Text(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}"))
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => Cell::Text(s.clone()),
        Data::Error(_) => Cell::Null,
    }
}

/// Parse a JSON table: an array of objects, or a single object (one row).
pub fn parse_json_table(bytes: &[u8]) -> Result<Table> {
    let text = utf8_text(bytes, "json")?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| SovereignError::InvalidInput(format!("invalid json: {e}")))?;
    match value {
        serde_json::Value::Array(items) => objects_to_table(&items),
        serde_json::Value::Object(_) => objects_to_table(std::slice::from_ref(&value)),
        _ => Err(SovereignError::InvalidInput(
            "json table must be an array of objects or an object".into(),
        )),
    }
}

/// Parse NDJSON: one JSON object per non-empty line.
pub fn parse_ndjson_table(bytes: &[u8]) -> Result<Table> {
    let text = utf8_text(bytes, "ndjson")?;
    let mut items = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(line).map_err(|e| {
            SovereignError::InvalidInput(format!("invalid ndjson on line {}: {e}", idx + 1))
        })?;
        items.push(value);
    }
    objects_to_table(&items)
}

fn objects_to_table(items: &[serde_json::Value]) -> Result<Table> {
    let mut columns: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (idx, item) in items.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            SovereignError::InvalidInput(format!("json row {} is not an object", idx + 1))
        })?;
        for key in obj.keys() {
            if seen.insert(key.clone()) {
                columns.push(key.clone());
            }
        }
    }
    let columns = normalize_header(columns);
    let rows = items
        .iter()
        .map(|item| {
            let obj = item.as_object().expect("validated object");
            fit_row(
                columns
                    .iter()
                    .map(|col| obj.get(col).map(json_value_to_cell).unwrap_or(Cell::Null))
                    .collect(),
                columns.len(),
            )
        })
        .collect();
    Ok(Table { columns, rows })
}

fn json_value_to_cell(value: &serde_json::Value) -> Cell {
    match value {
        serde_json::Value::Null => Cell::Null,
        serde_json::Value::Bool(b) => Cell::Bool(*b),
        serde_json::Value::Number(n) => n.as_f64().map(Cell::Num).unwrap_or(Cell::Null),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Cell::Null
            } else {
                Cell::Text(trimmed.to_owned())
            }
        }
        array_or_object => Cell::Text(array_or_object.to_string()),
    }
}

/// Normalize a timestamp-ish string to RFC 3339 UTC (`...Z`); `None` when unparsable.
pub fn normalize_ts(text: &str) -> Option<String> {
    use chrono::SecondsFormat::AutoSi;
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&chrono::Utc).to_rfc3339_opts(AutoSi, true));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return Some(naive.and_utc().to_rfc3339_opts(AutoSi, true));
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if let Some(midnight) = date.and_hms_opt(0, 0, 0) {
            return Some(midnight.and_utc().to_rfc3339_opts(AutoSi, true));
        }
    }
    if (9..=11).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(secs) = s.parse::<i64>() {
            if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
                return Some(dt.to_rfc3339_opts(AutoSi, true));
            }
        }
    }
    None
}

/// Coarse format tag for profile `timestamp_column.format`.
pub fn ts_format_tag(text: &str) -> &'static str {
    let s = text.trim();
    if s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() {
        "date"
    } else if (9..=11).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        "epoch_secs"
    } else {
        "rfc3339_or_iso8601"
    }
}

/// Best-effort unit from a column header: `name (UNIT)` wins, else the trailing
/// `_suffix` (1-6 alpha chars); `""` when neither applies.
pub fn parse_unit_from_header(name: &str) -> String {
    let trimmed = name.trim();
    if let Some(open) = trimmed.rfind('(') {
        if trimmed.ends_with(')') {
            let unit = trimmed[open + 1..trimmed.len() - 1].trim();
            if !unit.is_empty()
                && unit.len() <= 16
                && unit
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '%' | '-' | '.'))
            {
                return unit.to_owned();
            }
        }
    }
    if let Some((stem, suffix)) = trimmed.rsplit_once('_') {
        if stem.len() >= 2
            && (1..=6).contains(&suffix.len())
            && suffix.chars().all(|c| c.is_ascii_alphabetic())
        {
            return suffix.to_owned();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_handles_quotes_crlf_and_empty_fields() {
        let table = parse_csv_bytes(
            b"timestamp,entity_id,note,value_c\r\n2026-01-01T00:00:00Z,E-01,\"a, b\",12.5\r\n2026-01-01T01:00:00Z,E-02,,\r\n",
        )
        .unwrap();
        assert_eq!(
            table.columns,
            vec!["timestamp", "entity_id", "note", "value_c"]
        );
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0][2], Cell::Text("a, b".to_owned()));
        assert_eq!(table.rows[1][2], Cell::Null);
        assert_eq!(table.rows[1][3], Cell::Null);
    }

    #[test]
    fn csv_rejects_unterminated_quote() {
        assert!(parse_csv_bytes(b"a,b\n\"oops,1\n").is_err());
    }

    #[test]
    fn csv_dedupes_and_fills_headers() {
        let table = parse_csv_bytes(b"a,,a\n1,2,3\n").unwrap();
        assert_eq!(table.columns, vec!["a", "column_2", "a_2"]);
    }

    #[test]
    fn json_and_ndjson_share_table_shape() {
        let json = parse_json_table(br#"[{"id": "E-1", "v": 2.5}, {"id": "E-2"}]"#).unwrap();
        assert_eq!(json.columns, vec!["id", "v"]);
        assert_eq!(json.rows[1][1], Cell::Null);
        let ndjson =
            parse_ndjson_table(b"{\"id\": \"E-1\", \"v\": 2.5}\n\n{\"id\": \"E-2\"}\n").unwrap();
        assert_eq!(ndjson, json);
    }

    #[test]
    fn ts_normalization_covers_expected_inputs() {
        assert_eq!(
            normalize_ts("2026-11-08T00:00:00Z").as_deref(),
            Some("2026-11-08T00:00:00Z")
        );
        assert_eq!(
            normalize_ts("2026-11-08T05:30:00+05:30").as_deref(),
            Some("2026-11-08T00:00:00Z")
        );
        assert_eq!(
            normalize_ts("2026-11-08").as_deref(),
            Some("2026-11-08T00:00:00Z")
        );
        assert_eq!(
            normalize_ts("2026-11-08 01:02:03").as_deref(),
            Some("2026-11-08T01:02:03Z")
        );
        assert!(normalize_ts("not a time").is_none());
        assert!(normalize_ts("").is_none());
        assert_eq!(ts_format_tag("2026-11-08"), "date");
        assert_eq!(ts_format_tag("1792867200"), "epoch_secs");
        assert_eq!(ts_format_tag("2026-11-08T00:00:00Z"), "rfc3339_or_iso8601");
    }

    #[test]
    fn unit_parsing_prefers_parens_then_suffix() {
        assert_eq!(parse_unit_from_header("amount (USD)"), "USD");
        assert_eq!(parse_unit_from_header("temp_C"), "C");
        assert_eq!(parse_unit_from_header("cycle_s"), "s");
        assert_eq!(parse_unit_from_header("plain"), "");
        assert_eq!(parse_unit_from_header("entity_id"), "id");
    }

    #[test]
    fn media_detection_covers_expected_extensions() {
        assert_eq!(
            media_type_for_path(Path::new("a.CSV")),
            Some(MediaType::Csv)
        );
        assert_eq!(
            media_type_for_path(Path::new("a.xlsx")),
            Some(MediaType::Xlsx)
        );
        assert_eq!(
            media_type_for_path(Path::new("a.ndjson")),
            Some(MediaType::Ndjson)
        );
        assert_eq!(
            media_type_for_path(Path::new("a.pdf")),
            Some(MediaType::Pdf)
        );
        assert_eq!(
            media_type_for_path(Path::new("a.jpg")),
            Some(MediaType::Image)
        );
        assert_eq!(media_type_for_path(Path::new("a.dat")), None);
        assert_eq!(media_type_for_path(Path::new("noext")), None);
    }
}
