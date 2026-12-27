//! Vector-fitted coworker faces using the GUI's vendored VISI head shapes and colours.
//!
//! Head equations and eye proportions are ported from
//! `web-gui/src/vendor/visi/core/parts/heads.ts` (MIT, joshkim456/VISI), and default
//! coworker looks/tints match `web-gui/src/visi/visiPrefs.ts` (`NAMED_DEFAULTS`).

use super::canvas::{Canvas, Ink, Rgb};
use super::tone::{js_round, mix, Tones};
use crate::tui::shell::theme::ColorMode;
use std::collections::HashMap;

/// The 8 VISI head silhouettes from `heads.ts`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Shape {
    Small,
    Capsule,
    Big,
    Block,
    Pebble,
    Drop,
    Dome,
    Loaf,
}

impl Shape {
    pub const ALL: [Shape; 8] = [
        Shape::Small,
        Shape::Capsule,
        Shape::Big,
        Shape::Block,
        Shape::Pebble,
        Shape::Drop,
        Shape::Dome,
        Shape::Loaf,
    ];

    const AUTO_POOL: [Shape; 7] = [
        Shape::Small,
        Shape::Big,
        Shape::Pebble,
        Shape::Dome,
        Shape::Block,
        Shape::Drop,
        Shape::Loaf,
    ];

    const fn spec(self) -> HeadSpec {
        match self {
            Shape::Small => HeadSpec {
                half: 0.105,
                wide: 0.115,
                mid: -0.1,
                low: 2.1,
                high: 2.0,
                eye_fx: 0.58,
                eye_fy: -0.15,
                eye_w: 0.022,
                eye_h: 0.022,
                eye_pill: 1.0,
                name_len: 5,
            },
            Shape::Capsule => HeadSpec {
                half: 0.19,
                wide: 0.105,
                mid: 0.0,
                low: 3.2,
                high: 3.2,
                eye_fx: 0.5,
                eye_fy: 0.15,
                eye_w: 0.052,
                eye_h: 0.1,
                eye_pill: 1.0,
                name_len: 7,
            },
            Shape::Big => HeadSpec {
                half: 0.17,
                wide: 0.16,
                mid: -0.15,
                low: 2.3,
                high: 2.1,
                eye_fx: 0.42,
                eye_fy: -0.05,
                eye_w: 0.058,
                eye_h: 0.062,
                eye_pill: 1.0,
                name_len: 3,
            },
            Shape::Block => HeadSpec {
                half: 0.12,
                wide: 0.125,
                mid: 0.6,
                low: 2.6,
                high: 2.95,
                eye_fx: 0.49,
                eye_fy: 0.15,
                eye_w: 0.052,
                eye_h: 0.036,
                eye_pill: 1.0,
                name_len: 5,
            },
            Shape::Pebble => HeadSpec {
                half: 0.115,
                wide: 0.16,
                mid: -0.1,
                low: 1.9,
                high: 1.8,
                eye_fx: 0.41,
                eye_fy: 0.05,
                eye_w: 0.03,
                eye_h: 0.052,
                eye_pill: 1.0,
                name_len: 6,
            },
            Shape::Drop => HeadSpec {
                half: 0.17,
                wide: 0.12,
                mid: -0.35,
                low: 2.2,
                high: 1.55,
                eye_fx: 0.4,
                eye_fy: 0.05,
                eye_w: 0.03,
                eye_h: 0.052,
                eye_pill: 1.0,
                name_len: 4,
            },
            Shape::Dome => HeadSpec {
                half: 0.13,
                wide: 0.135,
                mid: -0.7,
                low: 5.0,
                high: 2.0,
                eye_fx: 0.45,
                eye_fy: -0.15,
                eye_w: 0.08,
                eye_h: 0.08,
                eye_pill: 1.0,
                name_len: 4,
            },
            Shape::Loaf => HeadSpec {
                half: 0.095,
                wide: 0.19,
                mid: 0.0,
                low: 3.2,
                high: 3.2,
                eye_fx: 0.6,
                eye_fy: 0.0,
                eye_w: 0.052,
                eye_h: 0.06,
                eye_pill: 1.0,
                name_len: 4,
            },
        }
    }

    const fn name_len(self) -> usize {
        self.spec().name_len
    }
}

#[derive(Clone, Copy, Debug)]
struct HeadSpec {
    half: f64,
    wide: f64,
    mid: f64,
    low: f64,
    high: f64,
    eye_fx: f64,
    eye_fy: f64,
    eye_w: f64,
    eye_h: f64,
    eye_pill: f64,
    name_len: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaceSet {
    Smooth,
    Simple,
    Initials,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mood {
    Happy,
    Wink,
    Wow,
    Sleep,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Looks {
    pub shape: Shape,
    pub base: Rgb,
    pub low: Rgb,
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub look: Option<(f64, f64)>,
    pub mood: Option<Mood>,
    pub up: f64,
    pub fade: f64,
    pub still: bool,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            look: None,
            mood: None,
            up: 0.0,
            fade: 0.0,
            still: false,
        }
    }
}

// VISI_COLORS tints from `web-gui/src/visi/visiPrefs.ts` paired with deeper shade bottoms.
const AUTO_COLOR_POOL: [(u32, u32); 11] = [
    (0x14b8a6, 0x0a6c64), // teal
    (0x6366f1, 0x3636a8), // indigo
    (0x10b981, 0x087150), // emerald
    (0xf59e0b, 0xb26008), // amber
    (0x3b82f6, 0x1e40af), // blue
    (0x8b5cf6, 0x5529b0), // violet
    (0x06b6d4, 0x07688a), // cyan
    (0xf43f5e, 0xa81d38), // coral
    (0xec4899, 0xa31c60), // pink
    (0xf97316, 0xb34109), // orange
    (0x84cc16, 0x4b7a0a), // lime
];

pub fn looks_for(bot_id: &str) -> Looks {
    let key = bot_id.trim().to_ascii_lowercase();
    match key.as_str() {
        "" | "lead" => Looks {
            shape: Shape::Big,
            base: Rgb::from_hex(0x14b8a6), // teal
            low: Rgb::from_hex(0x0a6c64),
        },
        "dive" => Looks {
            shape: Shape::Small,
            base: Rgb::from_hex(0x06b6d4), // cyan
            low: Rgb::from_hex(0x07688a),
        },
        "analyst" => Looks {
            shape: Shape::Dome,
            base: Rgb::from_hex(0x6366f1), // indigo
            low: Rgb::from_hex(0x3636a8),
        },
        "monitor" | "inspector" => Looks {
            shape: Shape::Block,
            base: Rgb::from_hex(0x10b981), // emerald
            low: Rgb::from_hex(0x087150),
        },
        "writer" | "doc-writer" => Looks {
            shape: Shape::Pebble,
            base: Rgb::from_hex(0xf59e0b), // amber
            low: Rgb::from_hex(0xb26008),
        },
        "librarian" => Looks {
            shape: Shape::Drop,
            base: Rgb::from_hex(0x3b82f6), // blue
            low: Rgb::from_hex(0x1e40af),
        },
        "engineer" => Looks {
            shape: Shape::Loaf,
            base: Rgb::from_hex(0x8b5cf6), // violet
            low: Rgb::from_hex(0x5529b0),
        },
        other => {
            let h = fnv1a_32(other);
            let shape = Shape::AUTO_POOL[(h as usize) % Shape::AUTO_POOL.len()];
            let (base, low) = AUTO_COLOR_POOL[((h >> 4) as usize) % AUTO_COLOR_POOL.len()];
            Looks {
                shape,
                base: Rgb::from_hex(base),
                low: Rgb::from_hex(low),
            }
        }
    }
}

fn fnv1a_32(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn name_color(looks: &Looks, tones: &Tones) -> Rgb {
    if tones.light {
        mix(looks.base, Rgb(0, 0, 0), 0.5)
    } else {
        looks.base
    }
}

pub fn default_faces(env: &dyn Fn(&str) -> Option<String>) -> FaceSet {
    if env("WT_SESSION").is_some_and(|v| !v.is_empty())
        || env("KITTY_WINDOW_ID").is_some_and(|v| !v.is_empty())
    {
        return FaceSet::Smooth;
    }
    if let Some(prog) = env("TERM_PROGRAM") {
        if matches!(prog.as_str(), "herdr" | "ghostty" | "WezTerm" | "iTerm.app") {
            return FaceSet::Smooth;
        }
    }
    FaceSet::Simple
}

#[derive(Clone, Copy)]
struct GlyphMask {
    ch: char,
    m: [u8; 128],
}

#[derive(Clone, Copy)]
struct FitResult {
    ch: char,
    inv: bool,
}

#[derive(Clone, Copy)]
enum CellMask {
    Empty,
    Solid,
    Glyph(FitResult),
}

struct Wedge {
    ch: char,
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    cx: f64,
    cy: f64,
}

const WEDGE_SPECS: [(u8, u8, u8, u8, u8); 22] = [
    (0, 2, 1, 3, 0),
    (0, 2, 2, 3, 0),
    (0, 1, 1, 3, 0),
    (0, 1, 2, 3, 0),
    (0, 0, 1, 3, 0),
    (0, 1, 1, 0, 1),
    (0, 1, 2, 0, 1),
    (0, 2, 1, 0, 1),
    (0, 2, 2, 0, 1),
    (0, 3, 1, 0, 1),
    (0, 2, 2, 1, 1),
    (1, 3, 2, 2, 1),
    (0, 3, 2, 2, 1),
    (1, 3, 2, 1, 1),
    (0, 3, 2, 1, 1),
    (1, 3, 2, 0, 1),
    (1, 0, 2, 1, 0),
    (0, 0, 2, 1, 0),
    (1, 0, 2, 2, 0),
    (0, 0, 2, 2, 0),
    (1, 0, 2, 3, 0),
    (0, 1, 2, 2, 0),
];

fn in_wedge(z: &Wedge, x: f64, y: f64) -> bool {
    let side = |px: f64, py: f64| (z.bx - z.ax) * (py - z.ay) - (z.by - z.ay) * (px - z.ax);
    side(x, y) * side(z.cx, z.cy) > 0.0
}

fn bitmap(f: impl Fn(f64, f64) -> bool) -> [u8; 128] {
    let mut out = [0u8; 128];
    for (i, slot) in out.iter_mut().enumerate() {
        let x = ((i % 8) as f64 + 0.5) / 8.0;
        let y = ((i >> 3) as f64 + 0.5) / 16.0;
        if f(x, y) {
            *slot = 1;
        }
    }
    out
}

fn build_blocks() -> Vec<GlyphMask> {
    let mut out = Vec::with_capacity(20);
    out.push(GlyphMask {
        ch: ' ',
        m: [0u8; 128],
    });
    for (i, ch) in ['▁', '▂', '▃', '▄', '▅', '▆', '▇'].into_iter().enumerate() {
        let thresh = 1.0 - (i + 1) as f64 / 8.0;
        out.push(GlyphMask {
            ch,
            m: bitmap(|_, y| y > thresh),
        });
    }
    for (i, ch) in ['▏', '▎', '▍', '▌', '▋', '▊', '▉'].into_iter().enumerate() {
        let thresh = (i + 1) as f64 / 8.0;
        out.push(GlyphMask {
            ch,
            m: bitmap(|x, _| x < thresh),
        });
    }
    for (ch, mask) in [('▖', 4u8), ('▗', 8), ('▘', 1), ('▝', 2), ('▚', 9)] {
        out.push(GlyphMask {
            ch,
            m: bitmap(|x, y| {
                let shift = (if x > 0.5 { 1 } else { 0 }) + (if y > 0.5 { 2 } else { 0 });
                (mask & (1 << shift)) != 0
            }),
        });
    }
    out
}

fn build_smooth() -> Vec<GlyphMask> {
    let mut out = build_blocks();
    for (i, &(ax, ay, bx, by, right)) in WEDGE_SPECS.iter().enumerate() {
        let Some(ch) = char::from_u32(0x1fb3c + i as u32) else {
            continue;
        };
        let z = Wedge {
            ch,
            ax: f64::from(ax) / 2.0,
            ay: f64::from(ay) / 3.0,
            bx: f64::from(bx) / 2.0,
            by: f64::from(by) / 3.0,
            cx: f64::from(right),
            cy: 1.0,
        };
        out.push(GlyphMask {
            ch: z.ch,
            m: bitmap(|x, y| in_wedge(&z, x, y)),
        });
    }
    let extras = [
        ('\u{e0b8}', 0.0, 0.0, 1.0, 1.0, 0.0),
        ('\u{e0ba}', 0.0, 1.0, 1.0, 0.0, 1.0),
    ];
    for (ch, ax, ay, bx, by, cx) in extras {
        let z = Wedge {
            ch,
            ax,
            ay,
            bx,
            by,
            cx,
            cy: 1.0,
        };
        out.push(GlyphMask {
            ch: z.ch,
            m: bitmap(|x, y| in_wedge(&z, x, y)),
        });
    }
    out
}

const RIM: [u32; 128] = {
    let mut r = [1u32; 128];
    let mut i = 0usize;
    while i < 128 {
        if i.is_multiple_of(8) || i % 8 == 7 {
            r[i] = 4;
        } else if i < 8 || i > 119 {
            r[i] = 2;
        }
        i += 1;
    }
    r
};

const RIMS: u32 = {
    let mut s = 0u32;
    let mut i = 0usize;
    while i < 128 {
        s += RIM[i];
        i += 1;
    }
    s
};

fn q(n: f64, s: f64) -> f64 {
    js_round(n * s) / s
}

/// Evaluate VISI's exact closed-form head silhouette (`widthsFor` in `heads.ts`).
/// Note: in `heads.ts`, `y = -1` is the chin and `y = +1` is the crown, so we flip `v`.
fn inside_shape(shape: Shape, u: f64, v: f64) -> bool {
    let spec = shape.spec();
    let hy = -v;
    if !(-1.0..=1.0).contains(&hy) || u.abs() > 1.0 {
        return false;
    }
    let below = hy < spec.mid;
    let t = if below {
        (spec.mid - hy) / (spec.mid + 1.0)
    } else {
        (hy - spec.mid) / (1.0 - spec.mid)
    }
    .clamp(0.0, 1.0);
    let n = if below { spec.low } else { spec.high };
    let hw = (1.0 - t.powf(n)).max(0.0).powf(1.0 / n);
    u.abs() < hw
}

pub struct Faces {
    set: FaceSet,
    glyphs: Vec<GlyphMask>,
    fits: HashMap<[u8; 128], FitResult>,
    masks: HashMap<(Shape, i32, i32, i32), Vec<CellMask>>,
}

impl Default for Faces {
    fn default() -> Self {
        Self::new(FaceSet::Smooth)
    }
}

impl Faces {
    pub fn new(set: FaceSet) -> Self {
        let glyphs = match set {
            FaceSet::Simple => build_blocks(),
            FaceSet::Smooth | FaceSet::Initials => build_smooth(),
        };
        Self {
            set,
            glyphs,
            fits: HashMap::new(),
            masks: HashMap::new(),
        }
    }

    pub fn set(&self) -> FaceSet {
        self.set
    }

    pub fn set_faces(&mut self, set: FaceSet) {
        if self.set == set {
            return;
        }
        self.set = set;
        self.glyphs = match set {
            FaceSet::Simple => build_blocks(),
            FaceSet::Smooth | FaceSet::Initials => build_smooth(),
        };
        self.fits.clear();
        self.masks.clear();
    }

    fn fit(&mut self, want: &[u8; 128]) -> FitResult {
        if let Some(&hit) = self.fits.get(want) {
            return hit;
        }
        let mut best = u32::MAX;
        let mut hit = FitResult {
            ch: ' ',
            inv: false,
        };
        for gm in &self.glyphs {
            let mut d = 0u32;
            for i in 0..128 {
                if want[i] != gm.m[i] {
                    d += RIM[i];
                }
            }
            if d < best {
                best = d;
                hit = FitResult {
                    ch: gm.ch,
                    inv: false,
                };
            }
            let inv_d = RIMS - d;
            if inv_d < best {
                best = inv_d;
                hit = FitResult {
                    ch: gm.ch,
                    inv: true,
                };
            }
        }
        self.fits.insert(*want, hit);
        hit
    }

    fn outline(&mut self, shape: Shape, w: i32, h: i32, up_q: f64) -> Vec<CellMask> {
        let up_key = js_round(up_q * 4.0) as i32;
        let key = (shape, w, h, up_key);
        if let Some(cached) = self.masks.get(&key) {
            return cached.clone();
        }
        let h_f = h as f64;
        let w_f = w as f64;
        let mut cells = Vec::with_capacity(((h + 1) * w) as usize);
        for j in -1..h {
            for i in 0..w {
                let m = bitmap(|x, y| {
                    let v = ((j as f64 + y + up_q) / h_f) * 2.0 - 1.0;
                    let u = ((i as f64 + x) / w_f) * 2.0 - 1.0;
                    inside_shape(shape, u, v)
                });
                let n: u32 = m.iter().map(|&b| u32::from(b)).sum();
                let cell = if n < 5 {
                    CellMask::Empty
                } else if n > 123 {
                    CellMask::Solid
                } else {
                    CellMask::Glyph(self.fit(&m))
                };
                cells.push(cell);
            }
        }
        self.masks.insert(key, cells.clone());
        cells
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw<A: Clone>(
        &mut self,
        c: &mut Canvas<A>,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        name: &str,
        looks: Looks,
        now: f64,
        pose: Pose,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        if matches!(c.look.color, ColorMode::Color16 | ColorMode::NoColor)
            || c.look.ascii
            || self.set == FaceSet::Initials
        {
            draw_initials(c, x, y, w, h, name, looks);
            return;
        }

        let seed = name.chars().count() as f64 * 1.7 + looks.shape.name_len() as f64;
        let up = q(pose.up, 4.0);
        let out = self.outline(looks.shape, w, h, up);
        let look = pose
            .look
            .unwrap_or_else(|| (js_round((now * 0.45 + seed).sin()) * 0.7, 0.0));
        let blink = !pose.still && pose.mood.is_none() && (now + seed).rem_euclid(4.6) < 0.13;
        let k0 = looks.base;
        let flat = c.look.color == ColorMode::Color256;
        let canvas_bg = c.tones.canvas;
        let top_rgb = mix(k0, Rgb(255, 255, 255), 0.16);
        let bot_rgb = mix(k0, looks.low, 0.38);

        let tone = |j: f64| -> Rgb {
            let base = if flat {
                k0
            } else {
                let v = ((j + up) / h as f64).clamp(0.0, 1.0);
                mix(top_rgb, bot_rgb, v)
            };
            if pose.fade != 0.0 {
                mix(base, canvas_bg, pose.fade)
            } else {
                base
            }
        };

        let mut single = [0u8; 4];
        for j in -1..h {
            for i in 0..w {
                let cell = out[((j + 1) * w + i) as usize];
                let cx = x + i;
                let cy = y + j;
                match cell {
                    CellMask::Empty => {}
                    CellMask::Solid => {
                        let fg = tone(j as f64 + 0.25);
                        let bg = tone(j as f64 + 0.75);
                        c.put(
                            cx,
                            cy,
                            "▀",
                            fg,
                            Ink {
                                bg: Some(bg),
                                ..Ink::default()
                            },
                        );
                    }
                    CellMask::Glyph(fit) => {
                        let paper = c.under(cx, cy);
                        let ink = tone(j as f64 + 0.5);
                        let s = fit.ch.encode_utf8(&mut single);
                        if fit.inv {
                            c.put(
                                cx,
                                cy,
                                s,
                                paper,
                                Ink {
                                    bg: Some(ink),
                                    ..Ink::default()
                                },
                            );
                        } else {
                            c.put(
                                cx,
                                cy,
                                s,
                                ink,
                                Ink {
                                    bg: Some(paper),
                                    ..Ink::default()
                                },
                            );
                        }
                    }
                }
            }
        }

        // Eyes follow VISI's per-head eye proportions (`heads.ts`), quantized onto half-cells.
        let spec = looks.shape.spec();
        let big = w >= 9;
        let w_f = w as f64;
        let h_f = h as f64;
        let wow_scale = if pose.mood == Some(Mood::Wow) {
            1.35
        } else {
            1.0
        };
        let min_ew = if w >= 16 {
            1.0
        } else if big {
            0.75
        } else {
            0.5
        };
        let min_eh = if h >= 9 {
            1.0
        } else if h >= 6 {
            0.75
        } else {
            0.5
        };
        let ew = q(
            ((spec.eye_w / (2.0 * spec.wide)) * w_f * wow_scale).clamp(min_ew, w_f * 0.34),
            2.0,
        );
        let eh = q(
            ((spec.eye_h / (2.0 * spec.half)) * h_f * wow_scale).clamp(min_eh, h_f * 0.45),
            2.0,
        );
        // VISI eye_fy uses +1 = crown, -1 = chin; screen vertical uses 0 = top, 1 = bottom.
        let eye_cy_frac = ((1.0 - spec.eye_fy) * 0.5).clamp(0.28, 0.72);
        let eye_cx_off = (spec.eye_fx * 0.42).clamp(0.14, 0.28) * w_f;
        let left = q(w_f / 2.0 - eye_cx_off - ew / 2.0, 2.0).max(0.5);
        let slide = q(look.0 * w_f * 0.07, 2.0);
        let top = q(h_f * eye_cy_frac - eh / 2.0 + look.1 * h_f * 0.07 - up, 2.0);
        let eye_exp = if spec.eye_pill >= 0.8 { 4.0 } else { 2.0 };
        let white = if pose.fade != 0.0 {
            mix(Rgb(255, 255, 255), canvas_bg, pose.fade)
        } else {
            Rgb(255, 255, 255)
        };

        let eyes = [left, w_f - left - ew];
        for (n, mut ex) in eyes.into_iter().enumerate() {
            let shut = blink
                || pose.mood == Some(Mood::Sleep)
                || (pose.mood == Some(Mood::Wink) && n == 1);
            let joy = pose.mood == Some(Mood::Happy) && big;
            if shut || joy {
                let n2 = if joy {
                    if w > 15 {
                        3
                    } else {
                        2
                    }
                } else {
                    ew.ceil() as i32
                };
                let a = if big {
                    js_round(left) as i32 - if n2 > 2 { 1 } else { 0 }
                } else {
                    left.floor() as i32
                };
                let ex_i = (if n == 1 { w - a - n2 } else { a }) + js_round(slide) as i32;
                let ey_i = (top + eh / 2.0).floor() as i32;
                for i in 0..n2 {
                    let gx = ex_i + i;
                    if gx < 0 || gx >= w || ey_i < -1 || ey_i >= h {
                        continue;
                    }
                    if matches!(out[((ey_i + 1) * w + gx) as usize], CellMask::Solid) {
                        let ch = if joy {
                            if n2 > 2 {
                                match i {
                                    0 => "╭",
                                    1 => "─",
                                    _ => "╮",
                                }
                            } else if i == 0 {
                                "╭"
                            } else {
                                "╮"
                            }
                        } else {
                            "━"
                        };
                        let bg = tone(ey_i as f64 + 0.5);
                        c.put(
                            x + gx,
                            y + ey_i,
                            ch,
                            white,
                            Ink {
                                bg: Some(bg),
                                ..Ink::default()
                            },
                        );
                    }
                }
                continue;
            }

            ex += slide;
            let cx_eye = ex + ew / 2.0;
            let y0 = top;
            let half_w = ew / 2.0;
            let half_h = eh / 2.0;
            let in_eye = |a: f64, b: f64| -> bool {
                ((a - cx_eye) / half_w).abs().powf(eye_exp)
                    + ((b - y0 - half_h) / half_h).abs().powf(eye_exp)
                    < 1.0
            };
            let j_start = (y0.floor() as i32) - 1;
            let i_start = (ex.floor() as i32) - 2;
            let mut j = j_start;
            while (j as f64) <= y0 + eh + 1.0 {
                let mut i = i_start;
                while (i as f64) <= ex + ew + 2.0 {
                    if i >= 0
                        && i < w
                        && j >= -1
                        && j < h
                        && matches!(out[((j + 1) * w + i) as usize], CellMask::Solid)
                    {
                        let m = bitmap(|a, b| in_eye(i as f64 + a, j as f64 + b));
                        if m.contains(&1) {
                            let fit = self.fit(&m);
                            if fit.ch != ' ' || fit.inv {
                                let skin = tone(j as f64 + 0.5);
                                let s = fit.ch.encode_utf8(&mut single);
                                if fit.inv {
                                    c.put(
                                        x + i,
                                        y + j,
                                        s,
                                        skin,
                                        Ink {
                                            bg: Some(white),
                                            ..Ink::default()
                                        },
                                    );
                                } else {
                                    c.put(
                                        x + i,
                                        y + j,
                                        s,
                                        white,
                                        Ink {
                                            bg: Some(skin),
                                            ..Ink::default()
                                        },
                                    );
                                }
                            }
                        }
                    }
                    i += 1;
                }
                j += 1;
            }
        }
    }
}

fn draw_initials<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    name: &str,
    looks: Looks,
) {
    let mut chars = name.chars().filter(|ch| !ch.is_whitespace());
    let first = chars
        .next()
        .map(|ch| ch.to_ascii_uppercase())
        .unwrap_or('?');
    let second = chars.next().unwrap_or(' ');
    let badge = if second == ' ' {
        format!("[{first}]")
    } else {
        format!("[{first}{second}]")
    };
    let bw = badge.chars().count() as i32;
    let bx = x + (w - bw) / 2;
    let by = y + (h - 1) / 2;
    let fg = name_color(&looks, &c.tones);
    c.put(
        bx,
        by,
        &badge,
        fg,
        Ink {
            bold: true,
            ..Ink::default()
        },
    );
}
