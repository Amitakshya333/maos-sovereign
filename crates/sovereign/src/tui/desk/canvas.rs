//! Cell grid (`Canvas`) and the single flush pass that adapts truecolor to terminal limits.

use super::tone::Tones;
use crate::tui::shell::theme::{rgb_to_ansi256, ColorMode};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn from_hex(hex: u32) -> Self {
        Self(
            ((hex >> 16) & 0xff) as u8,
            ((hex >> 8) & 0xff) as u8,
            (hex & 0xff) as u8,
        )
    }

    pub const fn to_hex(self) -> u32 {
        ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | (self.2 as u32)
    }
}

fn is_unsafe_zero_width(ch: char) -> bool {
    matches!(
        ch,
        '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200B}'..='\u{200F}'
            | '\u{061C}'
            | '\u{FEFF}'
    )
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Ink {
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Cell {
    pub ch: char,
    pub extra: Option<Box<str>>,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
}

#[derive(Clone, Debug)]
pub struct Hit<A> {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub act: A,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Look {
    pub color: ColorMode,
    pub ascii: bool,
}

#[derive(Clone)]
pub struct Canvas<A> {
    pub w: i32,
    pub h: i32,
    pub tones: Tones,
    pub look: Look,
    pub hits: Vec<Hit<A>>,
    pub popup_anchor: Option<(i32, i32, i32)>,
    cells: Vec<Cell>,
}

impl<A: Clone> Canvas<A> {
    pub fn new(w: i32, h: i32, bg: Rgb, tones: Tones, look: Look) -> Self {
        let wc = w.max(0);
        let hc = h.max(0);
        let count = (wc as usize).saturating_mul(hc as usize);
        let blank = Cell {
            ch: ' ',
            extra: None,
            fg: tones.text,
            bg,
            bold: false,
            italic: false,
            underline: false,
            reverse: false,
        };
        Self {
            w: wc,
            h: hc,
            tones,
            look,
            hits: Vec::new(),
            popup_anchor: None,
            cells: vec![blank; count],
        }
    }

    pub fn cell(&self, x: i32, y: i32) -> Option<&Cell> {
        let idx = self.index(x, y)?;
        self.cells.get(idx)
    }

    pub fn cell_mut(&mut self, x: i32, y: i32) -> Option<&mut Cell> {
        let idx = self.index(x, y)?;
        self.cells.get_mut(idx)
    }

    pub fn put(&mut self, mut x: i32, y: i32, s: &str, fg: Rgb, ink: Ink) -> i32 {
        if y < 0 || y >= self.h || self.w <= 0 {
            for ch in s.chars() {
                if ch == '\u{2060}' || is_unsafe_zero_width(ch) {
                    continue;
                }
                if let Some(cw) = UnicodeWidthChar::width(ch) {
                    x = x.saturating_add(cw as i32);
                }
            }
            return x;
        }

        let mut prev_x: Option<i32> = None;
        for ch in s.chars() {
            if ch == '\u{2060}' || is_unsafe_zero_width(ch) {
                continue;
            }
            let Some(cw) = UnicodeWidthChar::width(ch) else {
                continue;
            };
            match cw {
                0 => {
                    if let Some(px) = prev_x {
                        if let Some(cell) = self.cell_mut(px, y) {
                            let mut next =
                                cell.extra.as_deref().map(str::to_owned).unwrap_or_default();
                            next.push(ch);
                            cell.extra = Some(next.into_boxed_str());
                        }
                    }
                }
                1 => {
                    if x >= 0 && x < self.w {
                        self.clear_wide_straddle(x, y);
                        if let Some(cell) = self.cell_mut(x, y) {
                            cell.ch = ch;
                            cell.extra = None;
                            cell.fg = fg;
                            if let Some(bg) = ink.bg {
                                cell.bg = bg;
                            }
                            cell.bold = ink.bold;
                            cell.italic = ink.italic;
                            cell.underline = ink.underline;
                            cell.reverse = ink.reverse;
                        }
                        prev_x = Some(x);
                    } else {
                        prev_x = None;
                    }
                    x = x.saturating_add(1);
                }
                _ => {
                    // Width 2 (full-width glyph): takes two cells or a single space if it does not fit.
                    if x >= 0 && x.saturating_add(1) < self.w {
                        let xr = x + 1;
                        self.clear_wide_straddle(x, y);
                        self.clear_wide_straddle(xr, y);
                        if let Some(cell) = self.cell_mut(x, y) {
                            cell.ch = ch;
                            cell.extra = None;
                            cell.fg = fg;
                            if let Some(bg) = ink.bg {
                                cell.bg = bg;
                            }
                            cell.bold = ink.bold;
                            cell.italic = ink.italic;
                            cell.underline = ink.underline;
                            cell.reverse = ink.reverse;
                        }
                        if let Some(right) = self.cell_mut(xr, y) {
                            right.ch = ' ';
                            right.extra = None;
                            right.fg = fg;
                            if let Some(bg) = ink.bg {
                                right.bg = bg;
                            }
                            right.bold = ink.bold;
                            right.italic = ink.italic;
                            right.underline = ink.underline;
                            right.reverse = ink.reverse;
                        }
                        prev_x = Some(x);
                    } else if x >= 0 && x < self.w {
                        self.clear_wide_straddle(x, y);
                        if let Some(cell) = self.cell_mut(x, y) {
                            cell.ch = ' ';
                            cell.extra = None;
                            cell.fg = fg;
                            if let Some(bg) = ink.bg {
                                cell.bg = bg;
                            }
                            cell.bold = ink.bold;
                            cell.italic = ink.italic;
                            cell.underline = ink.underline;
                            cell.reverse = ink.reverse;
                        }
                        prev_x = None;
                    } else {
                        prev_x = None;
                    }
                    x = x.saturating_add(2);
                }
            }
        }
        x
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, bg: Rgb) {
        if w <= 0 || h <= 0 || self.w <= 0 || self.h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.w);
        let y1 = y.saturating_add(h).min(self.h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let fg = self.tones.text;
        for row in y0..y1 {
            self.clear_wide_left_if_cont(x0, row);
            self.clear_wide_right_if_head(x1 - 1, row);
            for col in x0..x1 {
                if let Some(cell) = self.cell_mut(col, row) {
                    cell.ch = ' ';
                    cell.extra = None;
                    cell.fg = fg;
                    cell.bg = bg;
                    cell.bold = false;
                    cell.italic = false;
                    cell.underline = false;
                    cell.reverse = false;
                }
            }
        }
    }

    pub fn under(&self, x: i32, y: i32) -> Rgb {
        self.cell(x, y).map_or(self.tones.canvas, |cell| cell.bg)
    }

    pub fn hit(&mut self, x: i32, y: i32, w: i32, h: i32, act: A) {
        if w > 0 && h > 0 {
            self.hits.push(Hit { x, y, w, h, act });
        }
    }

    pub fn dim(&mut self, t: f64) {
        let scrim = self.tones.scrim;
        for cell in &mut self.cells {
            cell.fg = super::tone::mix(cell.fg, scrim, t);
            cell.bg = super::tone::mix(cell.bg, scrim, t);
        }
        self.hits.clear();
    }

    pub fn blit(&mut self, src: &Canvas<A>, sy: i32, x: i32, y: i32, h: i32) {
        if h <= 0 || src.w <= 0 || src.h <= 0 || self.w <= 0 || self.h <= 0 {
            return;
        }
        let j_start = 0i32.max(-sy).max(-y);
        let j_end = h
            .min(src.h.saturating_sub(sy))
            .min(self.h.saturating_sub(y));
        let i_start = 0i32.max(-x);
        let i_end = src.w.min(self.w.saturating_sub(x));
        if j_start < j_end && i_start < i_end {
            for j in j_start..j_end {
                let dst_y = y + j;
                let src_y = sy + j;
                self.clear_wide_left_if_cont(x + i_start, dst_y);
                self.clear_wide_right_if_head(x + i_end - 1, dst_y);
                for i in i_start..i_end {
                    let dst_x = x + i;
                    if let (Some(src_cell), Some(dst_idx)) =
                        (src.cell(i, src_y), self.index(dst_x, dst_y))
                    {
                        self.cells[dst_idx] = src_cell.clone();
                    }
                }
            }
        }
        let sy_end = sy.saturating_add(h);
        for hit in &src.hits {
            if hit.y >= sy && hit.y < sy_end {
                self.hits.push(Hit {
                    x: hit.x.saturating_add(x),
                    y: hit.y.saturating_sub(sy).saturating_add(y),
                    w: hit.w,
                    h: hit.h,
                    act: hit.act.clone(),
                });
            }
        }
    }

    pub fn at(&self, x: i32, y: i32) -> Option<&A> {
        self.hits
            .iter()
            .rev()
            .find(|hit| {
                x >= hit.x
                    && x < hit.x.saturating_add(hit.w)
                    && y >= hit.y
                    && y < hit.y.saturating_add(hit.h)
            })
            .map(|hit| &hit.act)
    }

    pub fn row_text(&self, y: i32) -> String {
        if y < 0 || y >= self.h || self.w <= 0 {
            return String::new();
        }
        let mut out = String::with_capacity(self.w as usize);
        let mut x = 0;
        while x < self.w {
            let Some(cell) = self.cell(x, y) else {
                break;
            };
            out.push(cell.ch);
            if let Some(extra) = cell.extra.as_deref() {
                out.push_str(extra);
            }
            let w = UnicodeWidthChar::width(cell.ch).unwrap_or(1);
            x += if w >= 2 { 2 } else { 1 };
        }
        out
    }

    pub fn flush(&self, buf: &mut Buffer, area: Rect) {
        let rows = self.h.min(i32::from(area.height));
        let cols = self.w.min(i32::from(area.width));
        if rows <= 0 || cols <= 0 {
            return;
        }
        let mut sym = String::with_capacity(4);
        for y in 0..rows {
            let by = area.y.saturating_add(y as u16);
            for x in 0..cols {
                let bx = area.x.saturating_add(x as u16);
                let Some(cell) = self.cell(x, y) else {
                    continue;
                };
                sym.clear();
                if self.look.ascii {
                    sym.push(ascii_char(cell.ch));
                } else {
                    sym.push(cell.ch);
                    if let Some(extra) = cell.extra.as_deref() {
                        sym.push_str(extra);
                    }
                }
                let style = self.style_for(cell);
                if let Some(dst) = buf.cell_mut((bx, by)) {
                    dst.set_symbol(&sym).set_style(style);
                }
            }
        }
    }

    fn style_for(&self, cell: &Cell) -> Style {
        let mut style = match self.look.color {
            ColorMode::TrueColor => Style::default()
                .fg(Color::Rgb(cell.fg.0, cell.fg.1, cell.fg.2))
                .bg(Color::Rgb(cell.bg.0, cell.bg.1, cell.bg.2)),
            ColorMode::Color256 => Style::default()
                .fg(Color::Indexed(rgb_to_ansi256(
                    cell.fg.0, cell.fg.1, cell.fg.2,
                )))
                .bg(Color::Indexed(rgb_to_ansi256(
                    cell.bg.0, cell.bg.1, cell.bg.2,
                ))),
            ColorMode::Color16 => Style::default()
                .fg(self.tones.ansi16(cell.fg, false))
                .bg(self.tones.ansi16(cell.bg, true)),
            ColorMode::NoColor => Style::default(),
        };
        let mut mods = Modifier::empty();
        if cell.bold {
            mods |= Modifier::BOLD;
        }
        if cell.italic && self.look.color != ColorMode::NoColor {
            mods |= Modifier::ITALIC;
        }
        if cell.underline {
            mods |= Modifier::UNDERLINED;
        }
        if cell.reverse {
            mods |= Modifier::REVERSED;
        }
        if !mods.is_empty() {
            style = style.add_modifier(mods);
        }
        style
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return None;
        }
        Some((y as usize) * (self.w as usize) + (x as usize))
    }

    fn is_wide_head(&self, x: i32, y: i32) -> bool {
        self.cell(x, y)
            .and_then(|c| UnicodeWidthChar::width(c.ch))
            .is_some_and(|w| w >= 2)
    }

    fn clear_wide_left_if_cont(&mut self, x: i32, y: i32) {
        if x > 0 && self.is_wide_head(x - 1, y) {
            if let Some(left) = self.cell_mut(x - 1, y) {
                left.ch = ' ';
                left.extra = None;
            }
        }
    }

    fn clear_wide_right_if_head(&mut self, x: i32, y: i32) {
        if x + 1 < self.w && self.is_wide_head(x, y) {
            if let Some(right) = self.cell_mut(x + 1, y) {
                right.ch = ' ';
                right.extra = None;
            }
        }
    }

    fn clear_wide_straddle(&mut self, x: i32, y: i32) {
        self.clear_wide_left_if_cont(x, y);
        self.clear_wide_right_if_head(x, y);
    }
}

const ASCII_SPIN: [char; 4] = ['-', '\\', '|', '/'];

fn ascii_char(ch: char) -> char {
    match ch {
        '●' | '◉' | '◆' => '*',
        '○' => 'o',
        '✓' => '+',
        '–' | '─' | '┄' | '−' => '-',
        '━' => '=',
        '▔' => '-',
        '│' | '┃' | '▌' | '▐' | '▎' | '┊' => '|',
        '▀' | '▄' | '▖' | '▘' => ' ',
        '•' | '·' => '.',
        '▸' | '›' => '>',
        '‹' => '<',
        '▾' | '↓' => 'v',
        '↑' => '^',
        '←' => '<',
        '→' => '>',
        '■' | '▪' => '#',
        '…' => '.',
        '×' => 'x',
        '⠋' => ASCII_SPIN[0],
        '⠙' => ASCII_SPIN[1],
        '⠹' => ASCII_SPIN[2],
        '⠸' => ASCII_SPIN[3],
        '⠼' => ASCII_SPIN[0],
        '⠴' => ASCII_SPIN[1],
        '⠦' => ASCII_SPIN[2],
        '⠧' => ASCII_SPIN[3],
        '⠇' => ASCII_SPIN[0],
        '⠏' => ASCII_SPIN[1],
        c if c.is_ascii() => c,
        _ => '?',
    }
}
