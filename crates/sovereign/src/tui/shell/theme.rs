//! Theme tokens, color mode degradation, and glyph sets grounded in `web-gui/src/styles/tokens.css`.

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeId {
    #[default]
    Dark,
    Light,
    HighContrast,
}

impl ThemeId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::HighContrast => "high-contrast",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" | "obsidian" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "high-contrast" | "high_contrast" | "highcontrast" | "hc" => Some(Self::HighContrast),
            _ => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::HighContrast,
            Self::HighContrast => Self::Dark,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::HighContrast => "High Contrast",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMode {
    #[default]
    TrueColor,
    Color256,
    Color16,
    NoColor,
}

impl ColorMode {
    /// Detect terminal color support honoring `--no-color`, non-empty `NO_COLOR`,
    /// `COLORTERM`, `WT_SESSION` (Windows Terminal 24-bit TrueColor), and `TERM`.
    pub fn detect(no_color_flag: bool) -> Self {
        let no_color_env = std::env::var("NO_COLOR").ok();
        let colorterm = std::env::var("COLORTERM").ok();
        let term = std::env::var("TERM").ok();
        let wt_session = std::env::var("WT_SESSION").ok();
        Self::detect_from_env_with_wt(
            no_color_flag,
            no_color_env.as_deref(),
            colorterm.as_deref(),
            term.as_deref(),
            wt_session.as_deref(),
        )
    }

    pub fn detect_from_env_with_wt(
        no_color_flag: bool,
        no_color_env: Option<&str>,
        colorterm: Option<&str>,
        term: Option<&str>,
        wt_session: Option<&str>,
    ) -> Self {
        // Per https://no-color.org/: NO_COLOR disables color only when present and non-empty.
        if no_color_flag || no_color_env.is_some_and(|v| !v.is_empty()) {
            return Self::NoColor;
        }
        let term_lc = term.unwrap_or("").trim().to_ascii_lowercase();
        if term_lc == "dumb" {
            return Self::NoColor;
        }
        if wt_session.is_some_and(|v| !v.is_empty()) {
            return Self::TrueColor;
        }
        Self::detect_from_env(no_color_flag, no_color_env, colorterm, term)
    }

    pub fn detect_from_env(
        no_color_flag: bool,
        no_color_env: Option<&str>,
        colorterm: Option<&str>,
        term: Option<&str>,
    ) -> Self {
        // Per https://no-color.org/: NO_COLOR disables color only when present and non-empty.
        if no_color_flag || no_color_env.is_some_and(|v| !v.is_empty()) {
            return Self::NoColor;
        }
        let term_lc = term.unwrap_or("").trim().to_ascii_lowercase();
        if term_lc == "dumb" {
            return Self::NoColor;
        }
        let colorterm_lc = colorterm.unwrap_or("").trim().to_ascii_lowercase();
        if colorterm_lc.contains("truecolor") || colorterm_lc.contains("24bit") {
            return Self::TrueColor;
        }
        if term_lc.contains("256color") {
            return Self::Color256;
        }
        Self::Color16
    }
}

const UNICODE_SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const ASCII_SPINNER: &[&str] = &["-", "\\", "|", "/"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphSet {
    pub unicode: bool,
    pub reduced_motion: bool,
    pub v_rule: &'static str,
    pub h_rule: &'static str,
    pub pending: &'static str,
    pub done: &'static str,
    pub failed: &'static str,
    pub skipped: &'static str,
    pub denied: &'static str,
    pub badge: &'static str,
    pub active: &'static str,
    pub motion_static: &'static str,
    pub spinner: &'static [&'static str],
}

impl GlyphSet {
    pub const fn new(unicode: bool, reduced_motion: bool) -> Self {
        if unicode {
            Self {
                unicode: true,
                reduced_motion,
                v_rule: "│",
                h_rule: "─",
                pending: "○",
                done: "✓",
                failed: "✗",
                skipped: "–",
                denied: "⊘",
                badge: "#",
                active: "›",
                motion_static: "~",
                spinner: UNICODE_SPINNER,
            }
        } else {
            Self {
                unicode: false,
                reduced_motion,
                v_rule: "|",
                h_rule: "-",
                pending: "o",
                done: "+",
                failed: "x",
                skipped: "-",
                denied: "!",
                badge: "#",
                active: ">",
                motion_static: "~",
                spinner: ASCII_SPINNER,
            }
        }
    }

    pub fn running_frame(&self, tick: usize) -> &'static str {
        if self.reduced_motion || self.spinner.is_empty() {
            self.motion_static
        } else {
            self.spinner[tick % self.spinner.len()]
        }
    }

    pub const fn diamond(&self) -> &'static str {
        if self.unicode { "◆" } else { "*" }
    }

    pub const fn mid_dot(&self) -> &'static str {
        if self.unicode { " · " } else { " | " }
    }

    pub const fn round_tl(&self) -> &'static str {
        if self.unicode { "╭" } else { "+" }
    }

    pub const fn round_tr(&self) -> &'static str {
        if self.unicode { "╮" } else { "+" }
    }

    pub const fn round_bl(&self) -> &'static str {
        if self.unicode { "╰" } else { "+" }
    }

    pub const fn round_br(&self) -> &'static str {
        if self.unicode { "╯" } else { "+" }
    }

    pub const fn prompt_glyph(&self) -> &'static str {
        if self.unicode { "›" } else { ">" }
    }

    pub const fn active_bar(&self) -> &'static str {
        if self.unicode { "▌" } else { ">" }
    }

    pub const fn status_dot(&self) -> &'static str {
        if self.unicode { "●" } else { "*" }
    }

    pub const fn gauge_fill(&self) -> &'static str {
        if self.unicode { "█" } else { "#" }
    }

    pub const fn gauge_empty(&self) -> &'static str {
        if self.unicode { "░" } else { "." }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SemanticSlot {
    Canvas,
    Frame,
    Surface,
    Raised,
    Text,
    Text2,
    Muted,
    Accent,
    AccentText,
    AccentHover,
    AccentInk,
    Success,
    Warning,
    Danger,
    Info,
    Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PaletteRgb {
    canvas: (u8, u8, u8),
    frame: (u8, u8, u8),
    surface: (u8, u8, u8),
    raised: (u8, u8, u8),
    text: (u8, u8, u8),
    text_2: (u8, u8, u8),
    muted: (u8, u8, u8),
    accent: (u8, u8, u8),
    accent_text: (u8, u8, u8),
    accent_hover: (u8, u8, u8),
    accent_ink: (u8, u8, u8),
    success: (u8, u8, u8),
    warning: (u8, u8, u8),
    danger: (u8, u8, u8),
    info: (u8, u8, u8),
    rule: (u8, u8, u8),
}

const DARK_PALETTE: PaletteRgb = PaletteRgb {
    canvas: (0x11, 0x11, 0x14),       // #111114
    frame: (0x09, 0x09, 0x0b),        // #09090b
    surface: (0x18, 0x18, 0x1c),      // #18181c
    raised: (0x20, 0x20, 0x26),       // #202026
    text: (0xf4, 0xf4, 0xf6),         // #f4f4f6
    text_2: (0xc8, 0xc8, 0xd0),       // #c8c8d0
    muted: (0x8b, 0x8b, 0x96),        // #8b8b96
    accent: (0x0f, 0x9e, 0x90),       // #0f9e90
    accent_text: (0x4f, 0xd1, 0xc5),  // #4fd1c5
    accent_hover: (0x14, 0xb8, 0xa6), // #14b8a6
    accent_ink: (0xff, 0xff, 0xff),   // #ffffff
    success: (0x3f, 0xb9, 0x84),      // #3fb984
    warning: (0xd9, 0xa4, 0x41),      // #d9a441
    danger: (0xe0, 0x63, 0x63),       // #e06363
    info: (0x5e, 0xa2, 0xd8),         // #5ea2d8
    rule: (0x3a, 0x3a, 0x44),         // #3a3a44
};

const LIGHT_PALETTE: PaletteRgb = PaletteRgb {
    canvas: (0xf8, 0xf8, 0xfa),       // #f8f8fa
    frame: (0xf0, 0xf1, 0xf4),        // #f0f1f4
    surface: (0xff, 0xff, 0xff),      // #ffffff
    raised: (0xff, 0xff, 0xff),       // #ffffff
    text: (0x11, 0x13, 0x17),         // #111317
    text_2: (0x38, 0x3b, 0x42),       // #383b42
    muted: (0x5c, 0x60, 0x6b),        // #5c606b
    accent: (0x0f, 0x76, 0x6e),       // #0f766e
    accent_text: (0x0f, 0x76, 0x6e),  // #0f766e
    accent_hover: (0x0d, 0x62, 0x5b), // #0d625b
    accent_ink: (0xff, 0xff, 0xff),   // #ffffff
    success: (0x1a, 0x87, 0x54),      // #1a8754
    warning: (0xb4, 0x69, 0x0e),      // #b4690e
    danger: (0xc4, 0x32, 0x32),       // #c43232
    info: (0x1d, 0x6f, 0xa5),         // #1d6fa5
    rule: (0xc9, 0xcd, 0xd6),         // #c9cdd6
};

const HIGH_CONTRAST_PALETTE: PaletteRgb = PaletteRgb {
    canvas: (0x00, 0x00, 0x00),       // #000000
    frame: (0x00, 0x00, 0x00),        // #000000
    surface: (0x00, 0x00, 0x00),      // #000000
    raised: (0x14, 0x14, 0x14),       // #141414
    text: (0xff, 0xff, 0xff),         // #ffffff
    text_2: (0xff, 0xff, 0xff),       // #ffffff
    muted: (0xf5, 0xf5, 0xf5),        // #f5f5f5
    accent: (0x2d, 0xd4, 0xbf),       // #2dd4bf
    accent_text: (0x5e, 0xea, 0xd4),  // #5eead4
    accent_hover: (0x5e, 0xea, 0xd4), // #5eead4
    accent_ink: (0x00, 0x00, 0x00),   // #000000
    success: (0x00, 0xff, 0x00),      // #00ff00
    warning: (0xff, 0xff, 0x00),      // #ffff00
    danger: (0xff, 0x66, 0x66),       // #ff6666
    info: (0x00, 0xff, 0xff),         // #00ffff
    rule: (0xff, 0xff, 0xff),         // #ffffff
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub id: ThemeId,
    pub color_mode: ColorMode,
    pub canvas: Color,
    pub frame: Color,
    pub surface: Color,
    pub raised: Color,
    pub text: Color,
    pub text_2: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub accent_hover: Color,
    pub accent_ink: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub info: Color,
    pub rule: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::new(ThemeId::default(), ColorMode::default())
    }
}

impl Theme {
    pub fn new(id: ThemeId, color_mode: ColorMode) -> Self {
        let p = match id {
            ThemeId::Dark => DARK_PALETTE,
            ThemeId::Light => LIGHT_PALETTE,
            ThemeId::HighContrast => HIGH_CONTRAST_PALETTE,
        };
        let cvt = |rgb: (u8, u8, u8), slot: SemanticSlot| map_color(rgb, id, color_mode, slot);
        Self {
            id,
            color_mode,
            canvas: cvt(p.canvas, SemanticSlot::Canvas),
            frame: cvt(p.frame, SemanticSlot::Frame),
            surface: cvt(p.surface, SemanticSlot::Surface),
            raised: cvt(p.raised, SemanticSlot::Raised),
            text: cvt(p.text, SemanticSlot::Text),
            text_2: cvt(p.text_2, SemanticSlot::Text2),
            muted: cvt(p.muted, SemanticSlot::Muted),
            accent: cvt(p.accent, SemanticSlot::Accent),
            accent_text: cvt(p.accent_text, SemanticSlot::AccentText),
            accent_hover: cvt(p.accent_hover, SemanticSlot::AccentHover),
            accent_ink: cvt(p.accent_ink, SemanticSlot::AccentInk),
            success: cvt(p.success, SemanticSlot::Success),
            warning: cvt(p.warning, SemanticSlot::Warning),
            danger: cvt(p.danger, SemanticSlot::Danger),
            info: cvt(p.info, SemanticSlot::Info),
            rule: cvt(p.rule, SemanticSlot::Rule),
        }
    }

    pub fn base_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default().fg(Color::Reset).bg(Color::Reset);
        }
        Style::default().fg(self.text).bg(self.canvas)
    }

    pub fn frame_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default().fg(Color::Reset).bg(Color::Reset);
        }
        Style::default().fg(self.text_2).bg(self.frame)
    }

    pub fn surface_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default().fg(Color::Reset).bg(Color::Reset);
        }
        Style::default().fg(self.text).bg(self.surface)
    }

    pub fn raised_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .bg(Color::Reset)
                .add_modifier(Modifier::BOLD);
        }
        Style::default().fg(self.text).bg(self.raised)
    }

    pub fn muted_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::DIM);
        }
        Style::default().fg(self.muted)
    }

    pub fn secondary_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default().fg(Color::Reset);
        }
        Style::default().fg(self.text_2)
    }

    pub fn accent_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD);
        }
        Style::default().fg(self.accent_text)
    }

    pub fn accent_badge_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .bg(Color::Reset)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        Style::default()
            .fg(self.accent_ink)
            .bg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    pub fn success_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD);
        }
        Style::default().fg(self.success)
    }

    pub fn warning_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD);
        }
        Style::default().fg(self.warning)
    }

    pub fn danger_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        Style::default().fg(self.danger).add_modifier(Modifier::BOLD)
    }

    pub fn info_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default().fg(Color::Reset);
        }
        Style::default().fg(self.info)
    }

    pub fn rule_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::DIM);
        }
        Style::default().fg(self.rule)
    }

    pub fn focus_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .bg(Color::Reset)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        Style::default()
            .fg(self.accent_text)
            .add_modifier(Modifier::BOLD)
    }

    pub fn keycap_style(&self) -> Style {
        if self.color_mode == ColorMode::NoColor {
            return Style::default()
                .fg(Color::Reset)
                .bg(Color::Reset)
                .add_modifier(Modifier::REVERSED);
        }
        Style::default()
            .fg(self.text)
            .bg(self.raised)
            .add_modifier(Modifier::BOLD)
    }
}

fn map_color(rgb: (u8, u8, u8), id: ThemeId, mode: ColorMode, slot: SemanticSlot) -> Color {
    match mode {
        ColorMode::TrueColor => Color::Rgb(rgb.0, rgb.1, rgb.2),
        ColorMode::Color256 => Color::Indexed(rgb_to_ansi256(rgb.0, rgb.1, rgb.2)),
        ColorMode::Color16 => slot_to_ansi16(id, slot),
        ColorMode::NoColor => Color::Reset,
    }
}

fn slot_to_ansi16(id: ThemeId, slot: SemanticSlot) -> Color {
    let light = id == ThemeId::Light;
    match slot {
        SemanticSlot::Canvas | SemanticSlot::Frame | SemanticSlot::Surface => {
            if light {
                Color::White
            } else {
                Color::Black
            }
        }
        SemanticSlot::Raised => {
            if light {
                Color::White
            } else {
                Color::DarkGray
            }
        }
        SemanticSlot::Text | SemanticSlot::Text2 => {
            if light {
                Color::Black
            } else {
                Color::White
            }
        }
        SemanticSlot::Muted | SemanticSlot::Rule => {
            if id == ThemeId::HighContrast {
                Color::White
            } else if light {
                Color::DarkGray
            } else {
                Color::Gray
            }
        }
        SemanticSlot::Accent => Color::Cyan,
        SemanticSlot::AccentText | SemanticSlot::AccentHover => {
            if light {
                Color::Cyan
            } else {
                Color::LightCyan
            }
        }
        SemanticSlot::AccentInk => {
            if id == ThemeId::HighContrast {
                Color::Black
            } else {
                Color::White
            }
        }
        SemanticSlot::Success => Color::Green,
        SemanticSlot::Warning => Color::Yellow,
        SemanticSlot::Danger => Color::Red,
        SemanticSlot::Info => Color::Blue,
    }
}

/// Map 24-bit RGB to the nearest xterm 256-color index across the 6×6×6 cube
/// (`16..=231`) and 24-step grayscale ramp (`232..=255`).
pub(crate) fn rgb_to_ansi256(r: u8, g: u8, b: u8) -> u8 {
    const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

    let nearest_level = |v: u8| -> (usize, u8) {
        let mut best_i = 0usize;
        let mut best_v = CUBE_LEVELS[0];
        let mut best_d = v.abs_diff(best_v);
        for (i, &lvl) in CUBE_LEVELS.iter().enumerate().skip(1) {
            let d = v.abs_diff(lvl);
            if d < best_d {
                best_d = d;
                best_i = i;
                best_v = lvl;
            }
        }
        (best_i, best_v)
    };

    let (ri, rv) = nearest_level(r);
    let (gi, gv) = nearest_level(g);
    let (bi, bv) = nearest_level(b);
    let cube_idx = 16u8 + (36 * ri + 6 * gi + bi) as u8;
    let cube_dist = sq_dist((r, g, b), (rv, gv, bv));

    let avg = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as i32;
    let gray_step = ((avg - 8 + 5) / 10).clamp(0, 23) as u8;
    let gray_val = 8u8 + 10 * gray_step;
    let gray_idx = 232u8 + gray_step;
    let gray_dist = sq_dist((r, g, b), (gray_val, gray_val, gray_val));

    if gray_dist < cube_dist {
        gray_idx
    } else {
        cube_idx
    }
}

fn sq_dist(a: (u8, u8, u8), b: (u8, u8, u8)) -> i32 {
    let dr = i32::from(a.0) - i32::from(b.0);
    let dg = i32::from(a.1) - i32::from(b.1);
    let db = i32::from(a.2) - i32::from(b.2);
    dr * dr + dg * dg + db * db
}
