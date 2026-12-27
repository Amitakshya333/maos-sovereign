//! Column-width text helpers, inline marks, wrapping, streaming paragraph fade, and small doc renderer.

use super::canvas::{Canvas, Ink, Rgb};
use super::kit::meter;
use super::tone::mix;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Plain,
    Bold,
    Muted,
    Code,
    Link,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StyledChar {
    pub ch: char,
    pub mark: Mark,
}

/// Column width of `s` measured in terminal display columns.
pub fn len(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Escape leading `% ` and `= ` lines in daemon text with U+2060 so `doc` treats them as plain text.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (idx, line) in s.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.starts_with("% ") || line.starts_with("= ") {
            out.push('\u{2060}');
        }
        out.push_str(line);
    }
    out
}

/// Truncate `s` to at most `n` terminal display columns, appending `…` when clipped.
pub fn cut(s: &str, n: usize) -> String {
    if len(s) <= n {
        return s.to_owned();
    }
    if n < 1 {
        return String::new();
    }
    let limit = n - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        if ch == '\u{2060}' {
            out.push(ch);
            continue;
        }
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cw == 0 {
            if !out.is_empty() {
                out.push(ch);
            }
            continue;
        }
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

/// Parse inline marks: `**bold**`, `` `code` ``, `[[link]]`, `~muted~`.
/// Unclosed delimiters are emitted as plain characters.
pub fn marks(s: &str) -> Vec<StyledChar> {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s;
    let mut bold = false;
    let mut muted = false;

    let current_mark = |b: bool, m: bool| {
        if b {
            Mark::Bold
        } else if m {
            Mark::Muted
        } else {
            Mark::Plain
        }
    };

    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if bold || after.contains("**") {
                bold = !bold;
                rest = after;
                continue;
            }
            out.push(StyledChar {
                ch: '*',
                mark: current_mark(bold, muted),
            });
            out.push(StyledChar {
                ch: '*',
                mark: current_mark(bold, muted),
            });
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                if end > 0 {
                    for ch in after[..end].chars() {
                        out.push(StyledChar {
                            ch,
                            mark: Mark::Code,
                        });
                    }
                    rest = &after[end + 1..];
                    continue;
                }
            }
            out.push(StyledChar {
                ch: '`',
                mark: current_mark(bold, muted),
            });
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("[[") {
            if let Some(end) = after.find("]]") {
                if end > 0 {
                    for ch in after[..end].chars() {
                        out.push(StyledChar {
                            ch,
                            mark: Mark::Link,
                        });
                    }
                    rest = &after[end + 2..];
                    continue;
                }
            }
            out.push(StyledChar {
                ch: '[',
                mark: current_mark(bold, muted),
            });
            out.push(StyledChar {
                ch: '[',
                mark: current_mark(bold, muted),
            });
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix('~') {
            if muted || after.contains('~') {
                muted = !muted;
                rest = after;
                continue;
            }
            out.push(StyledChar {
                ch: '~',
                mark: current_mark(bold, muted),
            });
            rest = after;
            continue;
        }
        if let Some(ch) = rest.chars().next() {
            out.push(StyledChar {
                ch,
                mark: current_mark(bold, muted),
            });
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }
    out
}

fn styled_width(cells: &[StyledChar]) -> usize {
    cells
        .iter()
        .map(|sc| {
            if sc.ch == '\u{2060}' {
                0
            } else {
                UnicodeWidthChar::width(sc.ch).unwrap_or(0)
            }
        })
        .sum()
}

/// Word-wrap styled characters into lines of at most `w` terminal display columns.
pub fn wrap(cells: &[StyledChar], w: usize) -> Vec<Vec<StyledChar>> {
    let max_w = w.max(1);
    let mut lines: Vec<Vec<StyledChar>> = Vec::new();
    let mut line: Vec<StyledChar> = Vec::new();
    let mut line_w = 0usize;
    let mut word: Vec<StyledChar> = Vec::new();
    let mut word_w = 0usize;

    let flush_word = |lines: &mut Vec<Vec<StyledChar>>,
                      line: &mut Vec<StyledChar>,
                      line_w: &mut usize,
                      word: &mut Vec<StyledChar>,
                      word_w: &mut usize| {
        if *line_w > 0 && *line_w + *word_w > max_w {
            while let Some(last) = line.last() {
                if last.ch == ' ' {
                    line.pop();
                } else {
                    break;
                }
            }
            lines.push(std::mem::take(line));
            *line_w = 0;
        }
        line.append(word);
        *line_w += *word_w;
        *word_w = 0;
    };

    for &sc in cells {
        let cw = if sc.ch == '\u{2060}' {
            0
        } else {
            UnicodeWidthChar::width(sc.ch).unwrap_or(0)
        };
        if sc.ch == ' ' {
            word.push(sc);
            word_w += cw;
            flush_word(&mut lines, &mut line, &mut line_w, &mut word, &mut word_w);
            continue;
        }
        if cw > 0 && word_w > 0 && word_w + cw > max_w {
            flush_word(&mut lines, &mut line, &mut line_w, &mut word, &mut word_w);
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line_w = 0;
            }
        }
        word.push(sc);
        word_w += cw;
        if word_w >= max_w {
            flush_word(&mut lines, &mut line, &mut line_w, &mut word, &mut word_w);
            lines.push(std::mem::take(&mut line));
            line_w = 0;
        }
    }

    flush_word(&mut lines, &mut line, &mut line_w, &mut word, &mut word_w);
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    let _ = styled_width;
    lines
}

/// Draw a wrapped paragraph with optional streaming reveal fade on the newest 12 characters.
#[allow(clippy::too_many_arguments)]
pub fn para<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    mut y: i32,
    w: i32,
    s: &str,
    fg: Rgb,
    reveal: f64,
    mut seen: usize,
) -> (i32, usize) {
    let wrap_w = w.max(4) as usize;
    let parsed = marks(s);
    let mut single = [0u8; 4];
    for line in wrap(&parsed, wrap_w) {
        let line_len = line.len();
        let mut col_x = x;
        let mut prev_col_x: Option<i32> = None;
        for sc in &line {
            let age = reveal - seen as f64;
            seen += 1;
            if sc.ch == '\u{2060}' {
                continue;
            }
            let cw = UnicodeWidthChar::width(sc.ch).unwrap_or(0);
            if age <= 0.0 {
                if cw > 0 {
                    col_x = col_x.saturating_add(cw as i32);
                }
                continue;
            }
            let draw_x = if cw == 0 {
                prev_col_x.unwrap_or(col_x)
            } else {
                col_x
            };
            let under = c.under(draw_x, y);
            let mut col = match sc.mark {
                Mark::Bold => c.tones.text,
                Mark::Muted => c.tones.muted,
                Mark::Code | Mark::Link => c.tones.accent_text,
                Mark::Plain => fg,
            };
            if age < 12.0 {
                col = mix(under, col, 0.25 + age / 16.0);
            }
            let ch_str = sc.ch.encode_utf8(&mut single);
            let ink = Ink {
                bold: sc.mark == Mark::Bold,
                underline: sc.mark == Mark::Link,
                ..Ink::default()
            };
            if cw == 0 {
                c.put(draw_x, y, ch_str, col, ink);
            } else {
                prev_col_x = Some(col_x);
                col_x = c.put(col_x, y, ch_str, col, ink);
            }
        }
        if reveal > (seen.saturating_sub(line_len)) as f64 {
            y = y.saturating_add(1);
        }
    }
    (y, seen)
}

fn parse_ordered_prefix(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i + 1 >= bytes.len() || bytes[i] != b'.' || bytes[i + 1] != b' ' {
        return None;
    }
    Some((&line[..=i], &line[i + 2..]))
}

/// Draw the shared document format (headings, bullets, ordered lists, quotes, fenced blocks,
/// tables, `% ` meters, and `= ` key-value rows).
pub fn doc<A: Clone>(c: &mut Canvas<A>, x: i32, mut y: i32, w: i32, src: &str, reveal: f64) -> i32 {
    if w <= 0 {
        return y;
    }
    let width = w as usize;
    let mut seen = 0usize;
    let mut in_fence = false;

    let go = |canvas: &mut Canvas<A>,
              cur_y: &mut i32,
              cur_seen: &mut usize,
              dx: i32,
              s: &str,
              fg: Rgb| {
        let (ny, ns) = para(canvas, x + dx, *cur_y, w - dx, s, fg, reveal, *cur_seen);
        *cur_y = ny;
        *cur_seen = ns;
    };

    for line in src.split('\n') {
        if (seen as f64) >= reveal {
            break;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            let raised = c.tones.raised;
            let text2 = c.tones.text2;
            c.fill(x, y, w, 1, raised);
            let clipped = cut(line, width);
            c.put(x, y, &clipped, text2, Ink::default());
            seen += clipped.chars().count().max(1);
            y = y.saturating_add(1);
            continue;
        }

        if line.is_empty() {
            y = y.saturating_add(1);
        } else if line == "---" {
            let rule = "─".repeat(width);
            let line_col = c.tones.line;
            c.put(x, y, &rule, line_col, Ink::default());
            y = y.saturating_add(1);
        } else if let Some(heading) = line.strip_prefix("# ") {
            let text2 = c.tones.text2;
            let wrapped = format!("**{heading}**");
            go(c, &mut y, &mut seen, 0, &wrapped, text2);
        } else if let Some(heading) = heading_level2_or_deeper(line) {
            let muted = c.tones.muted;
            go(c, &mut y, &mut seen, 0, heading, muted);
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let faint = c.tones.faint;
            let text2 = c.tones.text2;
            c.put(x, y, "•", faint, Ink::default());
            go(c, &mut y, &mut seen, 2, item, text2);
        } else if let Some((num_prefix, item)) = parse_ordered_prefix(line) {
            let muted = c.tones.muted;
            let text2 = c.tones.text2;
            c.put(x, y, num_prefix, muted, Ink::default());
            let indent = (len(num_prefix) as i32 + 1).max(3);
            go(c, &mut y, &mut seen, indent, item, text2);
        } else if let Some(quote) = line.strip_prefix("> ") {
            let y0 = y;
            let muted = c.tones.muted;
            let faint = c.tones.faint;
            go(c, &mut y, &mut seen, 2, quote, muted);
            for row in y0..y {
                c.put(x, row, "▎", faint, Ink::default());
            }
        } else if let Some(spec) = line.strip_prefix("% ") {
            let mut parts = spec.splitn(3, '|');
            let v_str = parts.next().unwrap_or("0");
            let left = parts.next().unwrap_or("");
            let right = parts.next().unwrap_or("");
            let v: f64 = v_str.trim().parse().unwrap_or(0.0);
            let text2 = c.tones.text2;
            let muted = c.tones.muted;
            let accent = c.tones.accent;
            let faint = c.tones.faint;
            c.put(x, y, &cut(left, width), text2, Ink::default());
            let rw = len(right) as i32;
            c.put(x + w - rw, y, right, muted, Ink::default());
            y = y.saturating_add(1);
            meter(c, x, y, w, v, accent, faint);
            y = y.saturating_add(1);
        } else if let Some(spec) = line.strip_prefix("= ") {
            let mut parts = spec.splitn(2, '|');
            let left = parts.next().unwrap_or("");
            let right = parts.next().unwrap_or("");
            let muted = c.tones.muted;
            let text2 = c.tones.text2;
            c.put(x, y, &cut(left, 17), muted, Ink::default());
            go(c, &mut y, &mut seen, 18, right, text2);
        } else if line.starts_with('|') {
            let text2 = c.tones.text2;
            let clipped = cut(line, width);
            c.put(x, y, &clipped, text2, Ink::default());
            seen += clipped.chars().count().max(1);
            y = y.saturating_add(1);
        } else {
            let text2 = c.tones.text2;
            go(c, &mut y, &mut seen, 0, line, text2);
        }
    }
    y
}

fn heading_level2_or_deeper(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut hashes = 0usize;
    while hashes < bytes.len() && bytes[hashes] == b'#' {
        hashes += 1;
    }
    if hashes >= 2 && hashes < bytes.len() && bytes[hashes] == b' ' {
        Some(&line[hashes + 1..])
    } else {
        None
    }
}
