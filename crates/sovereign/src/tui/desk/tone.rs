//! Truecolor palettes matching `prototype/draw.mjs` plus ANSI-16 mapping and colour blending.

use super::canvas::Rgb;
use crate::tui::shell::theme::ThemeId;
use ratatui::style::Color;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tones {
    pub canvas: Rgb,
    pub side: Rgb,
    pub surface: Rgb,
    pub raised: Rgb,
    pub hover: Rgb,
    pub text: Rgb,
    pub text2: Rgb,
    pub muted: Rgb,
    pub faint: Rgb,
    pub line: Rgb,
    pub accent: Rgb,
    pub accent_text: Rgb,
    pub bubble: Rgb,
    pub bubble_ink: Rgb,
    pub ok: Rgb,
    pub warn: Rgb,
    pub bad: Rgb,
    pub info: Rgb,
    pub add_bg: Rgb,
    pub del_bg: Rgb,
    pub scrim: Rgb,
    pub light: bool,
}

const DARK: Tones = Tones {
    canvas: Rgb::from_hex(0x0d0e11),
    side: Rgb::from_hex(0x090a0d),
    surface: Rgb::from_hex(0x14161b),
    raised: Rgb::from_hex(0x1c1f26),
    hover: Rgb::from_hex(0x252933),
    text: Rgb::from_hex(0xf5f7fa),
    text2: Rgb::from_hex(0xcad0dc),
    muted: Rgb::from_hex(0x8c93a3),
    faint: Rgb::from_hex(0x4b5162),
    line: Rgb::from_hex(0x282c36),
    accent: Rgb::from_hex(0x14b8a6),
    accent_text: Rgb::from_hex(0x5eead4),
    bubble: Rgb::from_hex(0x0f766e),
    bubble_ink: Rgb::from_hex(0xffffff),
    ok: Rgb::from_hex(0x34d399),
    warn: Rgb::from_hex(0xfbbf24),
    bad: Rgb::from_hex(0xf87171),
    info: Rgb::from_hex(0x60a5fa),
    add_bg: Rgb::from_hex(0x102820),
    del_bg: Rgb::from_hex(0x2c161a),
    scrim: Rgb::from_hex(0x000000),
    light: false,
};

const LIGHT: Tones = Tones {
    canvas: Rgb::from_hex(0xf8f8fa),
    side: Rgb::from_hex(0xf0f1f4),
    surface: Rgb::from_hex(0xffffff),
    raised: Rgb::from_hex(0xe9eaee),
    hover: Rgb::from_hex(0xdddfe5),
    text: Rgb::from_hex(0x111317),
    text2: Rgb::from_hex(0x383b42),
    muted: Rgb::from_hex(0x5c606b),
    faint: Rgb::from_hex(0xb4b7c0),
    line: Rgb::from_hex(0xdfe1e7),
    accent: Rgb::from_hex(0x0f766e),
    accent_text: Rgb::from_hex(0x0f766e),
    bubble: Rgb::from_hex(0x0f766e),
    bubble_ink: Rgb::from_hex(0xffffff),
    ok: Rgb::from_hex(0x167146),
    warn: Rgb::from_hex(0x96570a),
    bad: Rgb::from_hex(0xb02a2a),
    info: Rgb::from_hex(0x1d6fa5),
    add_bg: Rgb::from_hex(0xdcf1e5),
    del_bg: Rgb::from_hex(0xf8e0e0),
    scrim: Rgb::from_hex(0x1a1c22),
    light: true,
};

const HIGH_CONTRAST: Tones = Tones {
    canvas: Rgb::from_hex(0x000000),
    side: Rgb::from_hex(0x000000),
    surface: Rgb::from_hex(0x000000),
    raised: Rgb::from_hex(0x141414),
    hover: Rgb::from_hex(0x2a2a2a),
    text: Rgb::from_hex(0xffffff),
    text2: Rgb::from_hex(0xffffff),
    muted: Rgb::from_hex(0xf5f5f5),
    faint: Rgb::from_hex(0x9a9a9a),
    line: Rgb::from_hex(0xffffff),
    accent: Rgb::from_hex(0x2dd4bf),
    accent_text: Rgb::from_hex(0x5eead4),
    bubble: Rgb::from_hex(0x2dd4bf),
    bubble_ink: Rgb::from_hex(0x000000),
    ok: Rgb::from_hex(0x00ff00),
    warn: Rgb::from_hex(0xffff00),
    bad: Rgb::from_hex(0xff6666),
    info: Rgb::from_hex(0x00ffff),
    add_bg: Rgb::from_hex(0x003300),
    del_bg: Rgb::from_hex(0x330000),
    scrim: Rgb::from_hex(0x000000),
    light: false,
};

pub fn for_theme(id: ThemeId) -> Tones {
    match id {
        ThemeId::Dark => DARK,
        ThemeId::Light => LIGHT,
        ThemeId::HighContrast => HIGH_CONTRAST,
    }
}

/// JavaScript `Math.round(x)` semantics: half towards +infinity.
pub(crate) fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Linearly blend two RGB colours matching `prototype/draw.mjs::mix`.
pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let ch = |av: u8, bv: u8| -> u8 {
        let v = f64::from(av) + (f64::from(bv) - f64::from(av)) * t;
        js_round(v).clamp(0.0, 255.0) as u8
    };
    Rgb(ch(a.0, b.0), ch(a.1, b.1), ch(a.2, b.2))
}

fn sq_dist(a: Rgb, b: Rgb) -> i32 {
    let dr = i32::from(a.0) - i32::from(b.0);
    let dg = i32::from(a.1) - i32::from(b.1);
    let db = i32::from(a.2) - i32::from(b.2);
    dr * dr + dg * dg + db * db
}

impl Tones {
    pub fn ansi16(&self, c: Rgb, _is_bg: bool) -> Color {
        let table: [(Rgb, Color); 21] = if self.light {
            [
                (self.canvas, Color::White),
                (self.side, Color::White),
                (self.surface, Color::White),
                (self.add_bg, Color::White),
                (self.del_bg, Color::White),
                (self.scrim, Color::White),
                (self.raised, Color::Gray),
                (self.hover, Color::Gray),
                (self.text, Color::Black),
                (self.text2, Color::Black),
                (self.muted, Color::DarkGray),
                (self.faint, Color::DarkGray),
                (self.line, Color::DarkGray),
                (self.accent, Color::Blue),
                (self.bubble, Color::Blue),
                (self.accent_text, Color::Blue),
                (self.bubble_ink, Color::White),
                (self.ok, Color::Green),
                (self.warn, Color::Magenta),
                (self.bad, Color::Red),
                (self.info, Color::Blue),
            ]
        } else {
            [
                (self.canvas, Color::Reset),
                (self.side, Color::Reset),
                (self.surface, Color::Reset),
                (self.add_bg, Color::Reset),
                (self.del_bg, Color::Reset),
                (self.scrim, Color::Reset),
                (self.raised, Color::DarkGray),
                (self.hover, Color::DarkGray),
                (self.text, Color::White),
                (self.text2, Color::Gray),
                (self.muted, Color::Gray),
                (self.faint, Color::DarkGray),
                (self.line, Color::DarkGray),
                (self.accent, Color::Cyan),
                (self.bubble, Color::Cyan),
                (self.accent_text, Color::LightCyan),
                (self.bubble_ink, Color::Black),
                (self.ok, Color::Green),
                (self.warn, Color::Yellow),
                (self.bad, Color::LightRed),
                (self.info, Color::LightBlue),
            ]
        };

        for &(tok, color) in &table {
            if tok == c {
                return color;
            }
        }

        let mut best_color = table[0].1;
        let mut best_dist = sq_dist(c, table[0].0);
        for &(tok, color) in &table[1..] {
            let d = sq_dist(c, tok);
            if d < best_dist {
                best_dist = d;
                best_color = color;
            }
        }
        best_color
    }
}
