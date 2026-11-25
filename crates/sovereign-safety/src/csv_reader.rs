//! Pure-Rust RFC 4180 CSV reader used by `parser` and `calculation` without
//! introducing external `csv` crate dependencies into the offline workspace lockfile.

#[derive(Debug, Clone, Copy)]
pub(crate) struct CsvReaderConfig {
    pub(crate) flexible: bool,
    pub(crate) trim_all: bool,
}

pub(crate) struct CsvReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    config: CsvReaderConfig,
    headers: Option<Vec<String>>,
}

impl<'a> CsvReader<'a> {
    pub(crate) fn new(input: &'a str, config: CsvReaderConfig) -> Self {
        let trimmed_bom = input.strip_prefix('\u{FEFF}').unwrap_or(input);
        Self {
            bytes: trimmed_bom.as_bytes(),
            pos: 0,
            config,
            headers: None,
        }
    }

    pub(crate) fn headers(&mut self) -> Result<Vec<String>, String> {
        if let Some(ref h) = self.headers {
            return Ok(h.clone());
        }
        match self.next_raw_record() {
            Some(Ok(h)) => {
                self.headers = Some(h.clone());
                Ok(h)
            }
            Some(Err(e)) => Err(format!("Failed to read CSV headers: {e}")),
            None => Err("CSV input is empty".to_string()),
        }
    }

    pub(crate) fn records(&mut self) -> CsvRecords<'_, 'a> {
        CsvRecords { reader: self }
    }

    fn skip_empty_lines(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\r' => {
                    self.pos += 1;
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\n' {
                        self.pos += 1;
                    }
                }
                b'\n' => {
                    self.pos += 1;
                }
                _ => break,
            }
        }
    }

    fn skip_rest_of_line(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'\n' {
                break;
            }
            if b == b'\r' {
                if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\n' {
                    self.pos += 1;
                }
                break;
            }
        }
    }

    fn next_raw_record(&mut self) -> Option<Result<Vec<String>, String>> {
        self.skip_empty_lines();
        if self.pos >= self.bytes.len() {
            return None;
        }

        let mut row = Vec::new();
        loop {
            if self.config.trim_all {
                while self.pos < self.bytes.len()
                    && (self.bytes[self.pos] == b' ' || self.bytes[self.pos] == b'\t')
                {
                    self.pos += 1;
                }
            }

            let field = if self.pos < self.bytes.len() && self.bytes[self.pos] == b'"' {
                self.pos += 1;
                let mut buf = Vec::new();
                let mut closed = false;
                while self.pos < self.bytes.len() {
                    let b = self.bytes[self.pos];
                    if b == b'"' {
                        if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'"' {
                            buf.push(b'"');
                            self.pos += 2;
                        } else {
                            self.pos += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        buf.push(b);
                        self.pos += 1;
                    }
                }
                if !closed {
                    return Some(Err("unclosed quoted field".to_string()));
                }
                if self.config.trim_all {
                    while self.pos < self.bytes.len()
                        && (self.bytes[self.pos] == b' ' || self.bytes[self.pos] == b'\t')
                    {
                        self.pos += 1;
                    }
                }
                if self.pos < self.bytes.len()
                    && !matches!(self.bytes[self.pos], b',' | b'\r' | b'\n')
                {
                    self.skip_rest_of_line();
                    return Some(Err("unexpected character after closing quote".to_string()));
                }
                match String::from_utf8(buf) {
                    Ok(s) => s,
                    Err(e) => return Some(Err(format!("invalid UTF-8 in quoted field: {e}"))),
                }
            } else {
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    let b = self.bytes[self.pos];
                    if matches!(b, b',' | b'\r' | b'\n') {
                        break;
                    }
                    if b == b'"' {
                        self.skip_rest_of_line();
                        return Some(Err("unexpected quote in unquoted field".to_string()));
                    }
                    self.pos += 1;
                }
                match std::str::from_utf8(&self.bytes[start..self.pos]) {
                    Ok(s) => s.to_string(),
                    Err(e) => return Some(Err(format!("invalid UTF-8 in field: {e}"))),
                }
            };

            let field = if self.config.trim_all {
                field.trim().to_string()
            } else {
                field
            };
            row.push(field);

            if self.pos >= self.bytes.len() {
                break;
            }
            match self.bytes[self.pos] {
                b',' => {
                    self.pos += 1;
                }
                b'\r' => {
                    self.pos += 1;
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\n' {
                        self.pos += 1;
                    }
                    break;
                }
                b'\n' => {
                    self.pos += 1;
                    break;
                }
                other => {
                    self.skip_rest_of_line();
                    return Some(Err(format!("unexpected byte 0x{other:02x}")));
                }
            }
        }

        Some(Ok(row))
    }
}

pub(crate) struct CsvRecords<'r, 'a> {
    reader: &'r mut CsvReader<'a>,
}

impl<'r, 'a> Iterator for CsvRecords<'r, 'a> {
    type Item = Result<Vec<String>, String>;

    fn next(&mut self) -> Option<Self::Item> {
        let expected_len = self.reader.headers.as_ref().map(|h| h.len());
        let item = self.reader.next_raw_record()?;
        match item {
            Ok(row) => {
                if !self.reader.config.flexible {
                    if let Some(exp) = expected_len {
                        if row.len() != exp {
                            return Some(Err(format!(
                                "CSV record has {} fields, expected {}",
                                row.len(),
                                exp
                            )));
                        }
                    }
                }
                Some(Ok(row))
            }
            Err(e) => Some(Err(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_crlf_quotes_and_trailing_comma() {
        let data = "a,b,c\r\n\"hello, world\",\"say \"\"hi\"\"\",\r\n1,2,3\r\n";
        let mut rdr = CsvReader::new(
            data,
            CsvReaderConfig {
                flexible: false,
                trim_all: true,
            },
        );
        let h = rdr.headers().unwrap();
        assert_eq!(h, vec!["a", "b", "c"]);
        let rows: Vec<_> = rdr.records().map(|r| r.unwrap()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], vec!["hello, world", "say \"hi\"", ""]);
        assert_eq!(rows[1], vec!["1", "2", "3"]);
    }

    #[test]
    fn rejects_mismatched_column_count_when_strict() {
        let data = "a,b\n1,2,3\n";
        let mut rdr = CsvReader::new(
            data,
            CsvReaderConfig {
                flexible: false,
                trim_all: false,
            },
        );
        assert_eq!(rdr.headers().unwrap(), vec!["a", "b"]);
        let row = rdr.records().next().unwrap();
        assert!(row.is_err());
    }

    #[test]
    fn rejects_unclosed_quote() {
        let data = "a,b\n\"unclosed,2\n";
        let mut rdr = CsvReader::new(
            data,
            CsvReaderConfig {
                flexible: true,
                trim_all: true,
            },
        );
        let _ = rdr.headers().unwrap();
        let row = rdr.records().next().unwrap();
        assert!(row.is_err());
    }

    #[test]
    fn handles_bom_multiline_quotes_and_trailing_comma_at_eof() {
        let data = "\u{FEFF}a,b,c\n\"line1\nline2\",2,\n3,4,";
        let mut rdr = CsvReader::new(
            data,
            CsvReaderConfig {
                flexible: false,
                trim_all: false,
            },
        );
        assert_eq!(rdr.headers().unwrap(), vec!["a", "b", "c"]);
        let rows: Vec<_> = rdr.records().map(|r| r.unwrap()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], vec!["line1\nline2", "2", ""]);
        assert_eq!(rows[1], vec!["3", "4", ""]);
    }
}
