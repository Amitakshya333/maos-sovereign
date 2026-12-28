//! Embedded terminal area for Code, parsed strictly through `vt100`.
//!
//! Never writes raw PTY output to the host terminal and ignores OSC title /
//! clipboard sequences (callbacks remain `()`).

use crate::tui::desk::canvas::{Canvas, Ink, Rgb};
use crate::tui::desk::msg::Key;
use crate::tui::desk::text;
use crate::tui::desk::tone::Tones;
use std::fmt;
use std::num::NonZeroU16;
use unicode_width::UnicodeWidthChar;

const DEFAULT_SCROLLBACK: usize = 1000;
const RESIZE_THROTTLE_SECS: f64 = 0.1;

pub const CLOSED_NOTE: &str = "The terminal closed. F6 opens a new one.";
pub const WINDOWS_ONLY_NOTE: &str = "The terminal needs Windows for now.";

pub struct PtyState {
    pub pty_id: Option<String>,
    pub focused: bool,
    pub open_overlay: bool,
    pub closed_note: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub last_resize_at: f64,
    parser: vt100::Parser,
}

impl fmt::Debug for PtyState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PtyState")
            .field("pty_id", &self.pty_id)
            .field("focused", &self.focused)
            .field("open_overlay", &self.open_overlay)
            .field("closed_note", &self.closed_note)
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .finish()
    }
}

impl Default for PtyState {
    fn default() -> Self {
        Self::new(10, 80)
    }
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap_or(NonZeroU16::MIN)
}

impl PtyState {
    pub fn new(rows: u16, cols: u16) -> Self {
        let r = nz(rows);
        let c = nz(cols);
        Self {
            pty_id: None,
            focused: false,
            open_overlay: false,
            closed_note: None,
            cols: c.get(),
            rows: r.get(),
            last_resize_at: -1.0,
            parser: vt100::Parser::new(r, c, DEFAULT_SCROLLBACK),
        }
    }

    pub fn feed(&mut self, data: &str) {
        self.parser.process(data.as_bytes());
    }

    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let r = nz(rows);
        let c = nz(cols);
        self.rows = r.get();
        self.cols = c.get();
        self.parser.set_size(r, c);
    }

    /// Throttle resize requests to at most once every 100 ms.
    pub fn should_send_resize(&mut self, rows: u16, cols: u16, now: f64) -> bool {
        let r = rows.max(1);
        let c = cols.max(1);
        if r == self.rows && c == self.cols {
            return false;
        }
        if now - self.last_resize_at < RESIZE_THROTTLE_SECS {
            return false;
        }
        self.last_resize_at = now;
        self.resize(r, c);
        true
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    pub fn screen_contents(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn reset_for_new_session(&mut self, pty_id: String, rows: u16, cols: u16) {
        let r = nz(rows);
        let c = nz(cols);
        self.pty_id = Some(pty_id);
        self.closed_note = None;
        self.rows = r.get();
        self.cols = c.get();
        self.parser = vt100::Parser::new(r, c, DEFAULT_SCROLLBACK);
    }

    pub fn on_exit(&mut self) {
        self.pty_id = None;
        self.focused = false;
        self.closed_note = Some(CLOSED_NOTE.to_owned());
    }

    pub fn on_unsupported(&mut self) {
        self.pty_id = None;
        self.focused = false;
        self.closed_note = Some(WINDOWS_ONLY_NOTE.to_owned());
    }

    /// Render the terminal screen cell-by-cell onto `c` at `(x, y, w, h)`.
    pub fn draw<A: Clone>(&self, c: &mut Canvas<A>, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let tones = c.tones;
        let plain = c.look.color == crate::tui::shell::theme::ColorMode::NoColor || c.look.ascii;
        let term_bg = if plain { tones.canvas } else { tones.surface };
        let head_bg = if plain { tones.canvas } else { tones.raised };
        let left_ch = if c.look.ascii {
            "|"
        } else if self.focused {
            "┃"
        } else {
            "│"
        };
        let rule_ch = if c.look.ascii {
            if self.focused {
                "="
            } else {
                "-"
            }
        } else if self.focused {
            "━"
        } else {
            "─"
        };
        let border_col = if self.focused {
            tones.accent
        } else {
            tones.line
        };

        c.fill(x, y, w, h, term_bg);
        // Top divider rule.
        c.put(
            x,
            y,
            &rule_ch.repeat(w as usize),
            border_col,
            Ink::default(),
        );

        let header_y = if h >= 2 { y + 1 } else { y };
        if h >= 2 {
            c.fill(x, header_y, w, 1, head_bg);
            let dot_col = if self.focused {
                tones.accent_text
            } else if self.pty_id.is_some() {
                tones.ok
            } else {
                tones.muted
            };
            let dot_ch = if c.look.ascii {
                if self.focused {
                    "*"
                } else {
                    "o"
                }
            } else {
                "●"
            };
            c.put(
                x + 2,
                header_y,
                dot_ch,
                dot_col,
                Ink {
                    bg: Some(head_bg),
                    ..Ink::default()
                },
            );
            c.put(
                x + 4,
                header_y,
                "Terminal",
                if self.focused {
                    tones.text
                } else {
                    tones.text2
                },
                Ink {
                    bold: true,
                    reverse: plain && self.focused,
                    bg: Some(head_bg),
                    ..Ink::default()
                },
            );
            let hint = if self.focused {
                if c.look.ascii {
                    "active - F6 back"
                } else {
                    "active · F6 back"
                }
            } else {
                "F6 focus"
            };
            let hx = x + w - text::len(hint) as i32 - 2;
            if hx > x + 14 {
                c.put(
                    hx,
                    header_y,
                    hint,
                    if self.focused {
                        tones.accent_text
                    } else {
                        tones.muted
                    },
                    Ink {
                        bold: self.focused,
                        reverse: plain && self.focused,
                        bg: Some(head_bg),
                        ..Ink::default()
                    },
                );
            }
        }

        // Distinct left border bar down the full terminal height so it stands apart from the editor.
        for row in (y + 1)..(y + h) {
            let row_bg = if row == header_y && h >= 2 {
                head_bg
            } else {
                term_bg
            };
            c.put(
                x,
                row,
                left_ch,
                border_col,
                Ink {
                    bg: Some(row_bg),
                    ..Ink::default()
                },
            );
        }

        let body_y = if h >= 2 { y + 2 } else { y + 1 };
        let body_h = (h - (body_y - y)).max(0);
        if body_h <= 0 {
            return;
        }

        if let Some(ref note) = self.closed_note {
            if self.pty_id.is_none() {
                let clipped = text::cut(note, (w - 4).max(1) as usize);
                c.put(
                    x + 2,
                    body_y,
                    &clipped,
                    tones.muted,
                    Ink {
                        bg: Some(term_bg),
                        ..Ink::default()
                    },
                );
                return;
            }
        }

        let screen = self.parser.screen();
        let (srows, scols) = screen.size();
        let (cur_row, cur_col) = screen.cursor_position();
        let draw_cursor = !screen.hide_cursor();
        let draw_rows = body_h.min(i32::from(srows.get()));
        let draw_cols = (w - 3).max(0).min(i32::from(scols.get()));
        let mut single = [0u8; 4];

        for row in 0..draw_rows {
            let cy = body_y + row;
            for col in 0..draw_cols {
                let Some(cell) = screen.cell(row as u16, col as u16) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let raw_ch = cell.contents().chars().next().unwrap_or(' ');
                let safe_ch = if is_printable_terminal_char(raw_ch) {
                    raw_ch
                } else {
                    ' '
                };
                let is_cur = draw_cursor && row as u16 == cur_row && col as u16 == cur_col;
                let mut fg = vt_color_to_rgb(cell.fgcolor(), &tones, tones.text);
                let mut bg = vt_color_to_rgb(cell.bgcolor(), &tones, term_bg);
                let mut reverse = cell.inverse();
                if is_cur {
                    if self.focused && !plain {
                        fg = tones.canvas;
                        bg = tones.accent_text;
                    } else {
                        reverse = !reverse;
                    }
                }
                let ink = Ink {
                    bg: Some(bg),
                    bold: cell.bold() || is_cur,
                    italic: cell.italic(),
                    underline: cell.underline(),
                    reverse,
                };
                let s = safe_ch.encode_utf8(&mut single);
                c.put(x + 2 + col, cy, s, fg, ink);
            }
        }
    }
}

fn is_printable_terminal_char(ch: char) -> bool {
    if ch.is_control() {
        return false;
    }
    if matches!(
        ch,
        '\u{0080}'..='\u{009f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
    ) {
        return false;
    }
    UnicodeWidthChar::width(ch).is_some()
}

/// Convert a `vt100::Color` into a truecolor `Rgb` value.
pub fn vt_color_to_rgb(color: vt100::Color, tones: &Tones, default: Rgb) -> Rgb {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Idx(idx @ 0..=15) => match idx % 8 {
            0 => tones.faint,
            1 => tones.bad,
            2 => tones.ok,
            3 => tones.warn,
            4 => tones.info,
            5 => tones.accent_text,
            6 => tones.accent,
            _ => tones.text2,
        },
        vt100::Color::Idx(idx) => ansi256_to_rgb(idx),
        vt100::Color::Rgb(r, g, b) => Rgb(r, g, b),
    }
}

fn ansi256_to_rgb(idx: u8) -> Rgb {
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    if idx < 232 {
        let i = idx.saturating_sub(16) as usize;
        let r = CUBE[(i / 36) % 6];
        let g = CUBE[(i / 6) % 6];
        let b = CUBE[i % 6];
        Rgb(r, g, b)
    } else {
        let gray = 8u8.saturating_add(idx.saturating_sub(232).saturating_mul(10));
        Rgb(gray, gray, gray)
    }
}

/// Convert a desk `Key` into raw bytes for the PTY program.
/// Returns `None` for `F(6)` (which returns keyboard focus to the composer).
pub fn key_to_bytes(k: &Key, app_cursor: bool) -> Option<Vec<u8>> {
    match k {
        Key::F(6) => None,
        Key::Enter | Key::NewLine => Some(vec![b'\r']),
        Key::Backspace => Some(vec![0x7f]),
        Key::Tab => Some(vec![b'\t']),
        Key::Esc => Some(vec![0x1b]),
        Key::Up => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }.to_vec()),
        Key::Down => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }.to_vec()),
        Key::Right => Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" }.to_vec()),
        Key::Left => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }.to_vec()),
        Key::Home => Some(b"\x1b[H".to_vec()),
        Key::End => Some(b"\x1b[F".to_vec()),
        Key::PgUp => Some(b"\x1b[5~".to_vec()),
        Key::PgDn => Some(b"\x1b[6~".to_vec()),
        Key::Delete => Some(b"\x1b[3~".to_vec()),
        Key::DeleteWord => Some(vec![0x17]),
        Key::Ctrl(ch) => {
            if !ch.is_ascii() {
                return None;
            }
            let b = ch.to_ascii_lowercase() as u8;
            Some(vec![b & 0x1f])
        }
        Key::Char(ch) => {
            let mut buf = [0u8; 4];
            Some(ch.encode_utf8(&mut buf).as_bytes().to_vec())
        }
        Key::Alt(ch) => {
            let mut out = vec![0x1b];
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            Some(out)
        }
        Key::AltUp => Some(b"\x1b[1;3A".to_vec()),
        Key::AltDown => Some(b"\x1b[1;3B".to_vec()),
        Key::BackTab | Key::CtrlUp | Key::CtrlDown | Key::CtrlLeft | Key::F(_) => None,
    }
}

/// Strip bracketed-paste end markers (`ESC[201~`) repeatedly so pasted text cannot
/// terminate the bracket prematurely, and wrap when `bracketed_paste` is active.
pub fn encode_paste(raw: &str, bracketed_paste: bool) -> String {
    let mut cleaned = raw.to_owned();
    while cleaned.contains("\x1b[201~") {
        cleaned = cleaned.replace("\x1b[201~", "");
    }
    if bracketed_paste {
        format!("\x1b[200~{cleaned}\x1b[201~")
    } else {
        cleaned
    }
}
