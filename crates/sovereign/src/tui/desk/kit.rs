//! Shared drawing helpers ported from `prototype/app.mjs` and `prototype/draw.mjs`.

use super::canvas::{Canvas, Ink, Rgb};
use super::text;
use super::tone::{js_round, mix};
use crate::tui::shell::theme::ColorMode;
use unicode_width::UnicodeWidthChar;

const SPIN_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn plain_box_mode<A: Clone>(c: &Canvas<A>) -> bool {
    c.look.color == ColorMode::NoColor || c.look.ascii
}

/// Rounded hairline surface box filled cleanly with `bg` using `border_col` for the border.
/// Falls back to single-line/ASCII box in NoColor/ASCII.
pub fn soft_border<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    bg: Rgb,
    border_col: Rgb,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let (tl, tr, bl, br, hz, vt) = if c.look.ascii {
        ("+", "+", "+", "+", "-", "|")
    } else if c.look.color == ColorMode::NoColor {
        ("┌", "┐", "└", "┘", "─", "│")
    } else {
        ("╭", "╮", "╰", "╯", "─", "│")
    };
    // Keep border cells on the surrounding canvas background so rounded corners stay crisp
    // with zero colored halo outside the frame; fill only the interior with `bg`.
    let border_ink = Ink::default();
    if h >= 2 && w >= 2 {
        let inner = (w - 2) as usize;
        let top = format!("{tl}{}{tr}", hz.repeat(inner));
        let bot = format!("{bl}{}{br}", hz.repeat(inner));
        c.put(x, y, &top, border_col, border_ink);
        for row in (y + 1)..(y + h - 1) {
            c.fill(x + 1, row, w - 2, 1, bg);
            c.put(x, row, vt, border_col, border_ink);
            c.put(x + w - 1, row, vt, border_col, border_ink);
        }
        c.put(x, y + h - 1, &bot, border_col, border_ink);
    } else {
        let bar = hz.repeat(w as usize);
        for row in y..(y + h) {
            c.put(x, row, &bar, border_col, border_ink);
        }
    }
}

/// Rounded hairline surface box filled cleanly with `bg`. Falls back to single-line/ASCII box in NoColor/ASCII.
pub fn soft<A: Clone>(c: &mut Canvas<A>, x: i32, y: i32, w: i32, h: i32, bg: Rgb) {
    soft_border(c, x, y, w, h, bg, c.tones.line);
}

/// Highlight a selected or hovered row. Sets `reverse` under NoColor/ASCII.
pub fn row_bg<A: Clone>(c: &mut Canvas<A>, x: i32, y: i32, w: i32, h: i32, bg: Rgb) {
    if w <= 0 || h <= 0 {
        return;
    }
    if plain_box_mode(c) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(c.w);
        let y1 = y.saturating_add(h).min(c.h);
        for row in y0..y1 {
            for col in x0..x1 {
                if let Some(cell) = c.cell_mut(col, row) {
                    cell.reverse = true;
                }
            }
        }
        return;
    }
    c.fill(x, y, w, h, bg);
}

/// Draw a clickable button with key hint; returns the next free column.
pub fn button<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    label: &str,
    key: &str,
    act: A,
    main: bool,
) -> i32 {
    let lw = text::len(label) as i32;
    let kw = text::len(key) as i32;
    if plain_box_mode(c) {
        let text_s = if key.is_empty() {
            format!("[ {label} ]")
        } else {
            format!("[ {label}  {key} ]")
        };
        let w = text::len(&text_s) as i32;
        c.put(
            x,
            y,
            &text_s,
            c.tones.text,
            Ink {
                bold: main,
                ..Ink::default()
            },
        );
        c.hit(x, y, w, 1, act);
        return x.saturating_add(w).saturating_add(1);
    }

    let bg = if main { c.tones.bubble } else { c.tones.hover };
    let w = if kw > 0 { lw + kw + 5 } else { lw + 4 };
    c.fill(x, y, w, 1, bg);
    let label_fg = if main {
        c.tones.bubble_ink
    } else {
        c.tones.text
    };
    let key_fg = if main {
        c.tones.bubble_ink
    } else {
        c.tones.muted
    };
    c.put(
        x + 2,
        y,
        label,
        label_fg,
        Ink {
            bold: true,
            bg: Some(bg),
            ..Ink::default()
        },
    );
    if kw > 0 {
        c.put(
            x + 3 + lw,
            y,
            key,
            key_fg,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
    }
    c.hit(x, y, w, 1, act);
    x.saturating_add(w).saturating_add(1)
}

/// Draw horizontal chips clipped to column `w`.
pub fn chips<A: Clone>(c: &mut Canvas<A>, mut x: i32, y: i32, w: i32, items: &[(String, A)]) {
    let fg = c.tones.text2;
    let bg = c.tones.raised;
    for (s, act) in items {
        let sw = text::len(s) as i32;
        if x.saturating_add(sw).saturating_add(2) > w {
            break;
        }
        let chip = format!(" {s} ");
        c.put(
            x,
            y,
            &chip,
            fg,
            Ink {
                bg: Some(bg),
                ..Ink::default()
            },
        );
        c.hit(x, y, sw + 2, 1, act.clone());
        x = x.saturating_add(sw + 3);
    }
}

/// Draw a horizontal tab bar with underline on `active`; returns next free column.
pub fn tabs<A: Clone>(
    c: &mut Canvas<A>,
    mut x: i32,
    y: i32,
    names: &[(&str, A)],
    active: usize,
    line: Rgb,
) -> i32 {
    for (i, (n, act)) in names.iter().enumerate() {
        let on = i == active;
        let nw = text::len(n) as i32;
        let fg = if on { c.tones.text } else { c.tones.muted };
        c.put(
            x,
            y,
            n,
            fg,
            Ink {
                bold: on,
                ..Ink::default()
            },
        );
        if on {
            let bar = "━".repeat(nw.max(0) as usize);
            c.put(x, y + 1, &bar, line, Ink::default());
        }
        c.hit(x, y, nw + 2, 2, act.clone());
        x = x.saturating_add(nw + 3);
    }
    x
}

/// Draw a horizontal progress bar.
pub fn meter<A: Clone>(c: &mut Canvas<A>, x: i32, y: i32, w: i32, v: f64, col: Rgb, track: Rgb) {
    if w <= 0 {
        return;
    }
    let clamped = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
    let n = (js_round(clamped * w as f64) as i32).max(if clamped > 0.0 { 1 } else { 0 });
    for i in 0..w {
        let (glyph, fg) = if i < n {
            ("━", col)
        } else {
            ("─", track)
        };
        c.put(x + i, y, glyph, fg, Ink::default());
    }
}

/// Draw text with a moving highlight wave, or plain muted text when `still`.
pub fn shimmer<A: Clone>(
    c: &mut Canvas<A>,
    mut x: i32,
    y: i32,
    s: &str,
    now: f64,
    still: bool,
) -> i32 {
    if still {
        return c.put(x, y, s, c.tones.muted, Ink::default());
    }
    let n = (text::len(s) + 14) as f64;
    let head = (now * 26.0).rem_euclid(n);
    let a = c.tones.muted;
    let b = c.tones.text;
    let mut single = [0u8; 4];
    let mut col_i = 0usize;
    for ch in s.chars() {
        let t = (-((col_i as f64 - head + 6.0).powi(2)) / 14.0).exp();
        let fg = mix(a, b, t);
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        let part = ch.encode_utf8(&mut single);
        x = c.put(x, y, part, fg, Ink::default());
        col_i += cw;
    }
    x
}

/// Current spinner frame, or static `◆` when `still`.
pub fn spin(now: f64, still: bool) -> &'static str {
    if still {
        "◆"
    } else {
        SPIN_FRAMES[((now * 12.0).floor() as i64).rem_euclid(10) as usize]
    }
}

/// Draw a vertical scrollbar with one hit entry per row.
pub fn scrollbar<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    h: i32,
    total: i32,
    offset: i32,
    act: impl Fn(i32) -> A,
) {
    if h <= 0 || total <= h {
        return;
    }
    let n = (js_round((h as f64 * h as f64) / total as f64) as i32).max(1);
    let max_off = (total - h).max(1);
    let off = offset.clamp(0, total - h);
    let p = js_round((off as f64 / max_off as f64) * (h - n) as f64) as i32;
    let thumb = c.tones.muted;
    let line = c.tones.line;
    for j in 0..h {
        let col = if j >= p && j < p + n { thumb } else { line };
        c.put(x, y + j, "▐", col, Ink::default());
        c.hit(x, y + j, 1, 1, act(j));
    }
}

/// Draw line segments using 2×4 braille dots per cell (or `.` in ASCII mode).
pub fn braille<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    lines: &[(f64, f64, f64, f64)],
) {
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return;
    }
    const BIT: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];
    let w_u = w as usize;
    let h_u = h as usize;
    let mut mask = vec![0u8; w_u * h_u];
    let max_px = w * 2;
    let max_py = h * 4;

    for &(x0, y0, x1, y1) in lines {
        let steps = ((x1 - x0).abs() * 2.0)
            .max((y1 - y0).abs() * 4.0)
            .ceil()
            .max(1.0) as i32;
        let mut k = 0i32;
        while k <= steps {
            let t = k as f64 / steps as f64;
            let px = js_round((x0 + (x1 - x0) * t) * 2.0) as i32;
            let py = js_round((y0 + (y1 - y0) * t) * 4.0) as i32;
            if px >= 0 && py >= 0 && px < max_px && py < max_py {
                let idx = ((py >> 2) as usize) * w_u + ((px >> 1) as usize);
                mask[idx] |= BIT[(py & 3) as usize][(px & 1) as usize];
            }
            k += 2;
        }
    }

    let faint = c.tones.faint;
    let mut single = [0u8; 4];
    for (i, &v) in mask.iter().enumerate() {
        if v == 0 {
            continue;
        }
        let cx = x.saturating_add((i % w_u) as i32);
        let cy = y.saturating_add((i / w_u) as i32);
        if c.look.ascii {
            c.put(cx, cy, ".", faint, Ink::default());
        } else if let Some(ch) = char::from_u32(0x2800 + u32::from(v)) {
            let s = ch.encode_utf8(&mut single);
            c.put(cx, cy, s, faint, Ink::default());
        }
    }
}
