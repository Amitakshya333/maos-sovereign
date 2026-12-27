//! Pane chrome shared by the split rooms: hairlines, dividers, section headers and empty states.

use super::super::canvas::{Canvas, Ink};
use super::super::text;
use crate::tui::shell::theme::ColorMode;

/// Row of the hairline under every pane header (titles and tabs sit on the row above).
pub(super) const HEAD: i32 = 3;

const BOLD: Ink = Ink {
    bg: None,
    bold: true,
    italic: false,
    underline: false,
    reverse: false,
};

pub(super) fn plain<A: Clone>(c: &Canvas<A>) -> bool {
    c.look.color == ColorMode::NoColor || c.look.ascii
}

/// Put one box-drawing joint; every joint is `+` in ASCII.
pub(super) fn joint<A: Clone>(c: &mut Canvas<A>, x: i32, y: i32, glyph: &str) {
    let g = if c.look.ascii { "+" } else { glyph };
    c.put(x, y, g, c.tones.line, Ink::default());
}

pub(super) fn rule<A: Clone>(c: &mut Canvas<A>, x: i32, y: i32, w: i32) {
    c.put(
        x,
        y,
        &"─".repeat(w.max(0) as usize),
        c.tones.line,
        Ink::default(),
    );
}

/// Full-height divider that joins the top bar and the header hairline.
pub(super) fn divider<A: Clone>(c: &mut Canvas<A>, x: i32) {
    for y in 2..(c.h - 1) {
        c.put(x, y, "│", c.tones.line, Ink::default());
    }
    joint(c, x, 1, "┬");
    joint(c, x, HEAD, "┼");
}

/// Header hairline across the room, plus the list/detail divider when `lw` splits it.
pub(super) fn frame<A: Clone>(c: &mut Canvas<A>, lw: i32) {
    rule(c, 0, HEAD, c.w);
    if lw > 0 && lw < c.w {
        divider(c, lw);
    }
}

/// Pane title on the header row.
pub(super) fn title<A: Clone>(c: &mut Canvas<A>, x: i32, w: i32, s: &str) {
    let shown = text::cut(s, w.max(1) as usize);
    c.put(x, HEAD - 1, &shown, c.tones.text2, BOLD);
}

/// `Title 3 ─────` section header, `w` columns wide.
pub(super) fn section<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    w: i32,
    name: &str,
    count: Option<usize>,
) {
    let shown = text::cut(name, w.max(1) as usize);
    let mut nx = c.put(x, y, &shown, c.tones.text2, BOLD) + 1;
    if let Some(n) = count {
        nx = c.put(nx, y, &n.to_string(), c.tones.muted, Ink::default()) + 1;
    }
    rule(c, nx, y, x + w - nx);
}

/// Centred empty state: a title, an optional sentence, and optional key hints.
/// Drops the hints, then the sentence, when the pane is too short.
#[allow(clippy::too_many_arguments)]
pub(super) fn empty<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    head: &str,
    body: &str,
    keys: &[(&str, &str)],
) {
    if w < 8 || h <= 0 {
        return;
    }
    let mut lines: Vec<String> = if body.is_empty() {
        Vec::new()
    } else {
        text::wrap(&text::marks(body), w.min(56) as usize)
            .iter()
            .map(|l| l.iter().map(|sc| sc.ch).collect::<String>())
            .collect()
    };
    let mut keys = keys;
    let rows = |lines: &[String], keys: &[(&str, &str)]| {
        let k = if keys.is_empty() { 0 } else { keys.len() + 1 };
        (1 + lines.len() + k) as i32
    };
    if rows(&lines, keys) > h {
        keys = &[];
    }
    if rows(&lines, keys) > h {
        lines.clear();
    }

    let centre = |s: &str| x + (w - text::len(s) as i32) / 2;
    let mut row = y + (h - rows(&lines, keys)) * 2 / 5;
    let shown = text::cut(head, w as usize);
    c.put(centre(&shown), row, &shown, c.tones.text2, BOLD);
    row += 1;
    for line in &lines {
        let l = line.trim_end();
        c.put(centre(l), row, l, c.tones.muted, Ink::default());
        row += 1;
    }
    row += 1;
    let kw = keys.iter().map(|(k, _)| text::len(k)).max().unwrap_or(0) as i32;
    let vw = keys.iter().map(|(_, v)| text::len(v)).max().unwrap_or(0) as i32;
    let kx = (x + (w - kw - 2 - vw) / 2).max(x);
    for (k, v) in keys {
        c.put(kx, row, k, c.tones.accent_text, BOLD);
        c.put(
            kx + kw + 2,
            row,
            &text::cut(v, (w - kw - 2).max(1) as usize),
            c.tones.muted,
            Ink::default(),
        );
        row += 1;
    }
}
