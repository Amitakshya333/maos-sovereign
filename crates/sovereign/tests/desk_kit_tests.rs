//! Tests for Order 02: TUI desk drawing kit and vector-fitted faces.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use serde::Deserialize;
use sovereign::tui::desk::canvas::{Canvas, Ink, Look, Rgb};
use sovereign::tui::desk::face::{
    default_faces, looks_for, name_color, FaceSet, Faces, Mood, Pose, Shape,
};
use sovereign::tui::desk::kit::{
    braille, button, chips, meter, row_bg, scrollbar, shimmer, soft, spin, tabs,
};
use sovereign::tui::desk::text::{cut, doc, len, marks, plain, wrap, Mark};
use sovereign::tui::desk::tone::{for_theme, mix};
use sovereign::tui::shell::theme::{ColorMode, ThemeId};
use std::time::Instant;

#[derive(Deserialize)]
struct FaceFixture {
    set: String,
    shape: String,
    w: i32,
    h: i32,
    mood: String,
    up: f64,
    look: [f64; 2],
    ch: String,
    fg: Vec<u32>,
    bg: Vec<u32>,
}

fn true_look() -> Look {
    Look {
        color: ColorMode::TrueColor,
        ascii: false,
    }
}

fn ch_diff(a: u8, b: u8) -> u8 {
    a.abs_diff(b)
}

#[test]
fn faces_match_the_prototype() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/desk_faces.json"
    ))
    .expect("read desk_faces.json fixture");
    let fixtures: Vec<FaceFixture> = serde_json::from_str(&raw).expect("parse desk_faces.json");
    assert_eq!(fixtures.len(), 150, "expected 150 face fixtures");

    let tones = for_theme(ThemeId::Dark);
    let mut smooth_faces = Faces::new(FaceSet::Smooth);
    let mut simple_faces = Faces::new(FaceSet::Simple);

    for (idx, fx) in fixtures.iter().enumerate() {
        let (name, bot_id) = match fx.shape.as_str() {
            "round" => ("Analyst", "analyst"),
            "dome" => ("Ring", "lead"),
            "oval" => ("Writer", "writer"),
            "drop" => ("Librarian", "librarian"),
            "shield" => ("Monitor", "monitor"),
            other => panic!("unexpected shape {other} in fixture {idx}"),
        };
        let mood = match fx.mood.as_str() {
            "none" => None,
            "happy" => Some(Mood::Happy),
            "wink" => Some(Mood::Wink),
            "wow" => Some(Mood::Wow),
            "sleep" => Some(Mood::Sleep),
            other => panic!("unexpected mood {other} in fixture {idx}"),
        };
        let looks = looks_for(bot_id);
        let mut canvas =
            Canvas::<()>::new(fx.w, fx.h + 1, Rgb::from_hex(0x111114), tones, true_look());
        let pose = Pose {
            look: Some((fx.look[0], fx.look[1])),
            mood,
            up: fx.up,
            fade: 0.0,
            still: true,
        };
        let faces = match fx.set.as_str() {
            "smooth" => &mut smooth_faces,
            "simple" => &mut simple_faces,
            other => panic!("unexpected set {other} in fixture {idx}"),
        };
        faces.draw(&mut canvas, 0, 1, fx.w, fx.h, name, looks, 0.0, pose);

        let expected_chars: Vec<char> = fx.ch.chars().collect();
        let total = (fx.w * (fx.h + 1)) as usize;
        assert_eq!(expected_chars.len(), total, "fixture {idx} char length");
        assert_eq!(fx.fg.len(), total, "fixture {idx} fg length");
        assert_eq!(fx.bg.len(), total, "fixture {idx} bg length");

        for y in 0..=fx.h {
            for x in 0..fx.w {
                let i = (y * fx.w + x) as usize;
                let cell = canvas.cell(x, y).unwrap();
                let exp_ch = expected_chars[i];
                let exp_fg = Rgb::from_hex(fx.fg[i]);
                let exp_bg = Rgb::from_hex(fx.bg[i]);
                assert_eq!(
                    cell.ch, exp_ch,
                    "char mismatch in fixture {idx} ({} {} {}x{} mood={} up={} look={:?}) at ({x},{y}): got {:?} ({:#x}) expected {:?} ({:#x})",
                    fx.set, fx.shape, fx.w, fx.h, fx.mood, fx.up, fx.look, cell.ch, cell.ch as u32, exp_ch, exp_ch as u32
                );
                assert!(
                    ch_diff(cell.fg.0, exp_fg.0) <= 1
                        && ch_diff(cell.fg.1, exp_fg.1) <= 1
                        && ch_diff(cell.fg.2, exp_fg.2) <= 1,
                    "fg mismatch in fixture {idx} ({} {} {}x{}) at ({x},{y}): got {:?} expected {:?}",
                    fx.set, fx.shape, fx.w, fx.h, cell.fg, exp_fg
                );
                assert!(
                    ch_diff(cell.bg.0, exp_bg.0) <= 1
                        && ch_diff(cell.bg.1, exp_bg.1) <= 1
                        && ch_diff(cell.bg.2, exp_bg.2) <= 1,
                    "bg mismatch in fixture {idx} ({} {} {}x{}) at ({x},{y}): got {:?} expected {:?}",
                    fx.set, fx.shape, fx.w, fx.h, cell.bg, exp_bg
                );
            }
        }
    }
}

#[test]
fn wide_and_combining_text() {
    let tones = for_theme(ThemeId::Dark);
    let mut c = Canvas::<()>::new(12, 4, tones.canvas, tones, true_look());

    // Wide CJK glyphs occupy two columns each (head + blank continuation cell).
    let next = c.put(0, 0, "日本", tones.text, Ink::default());
    assert_eq!(next, 4);
    assert_eq!(c.cell(0, 0).unwrap().ch, '日');
    assert_eq!(c.cell(1, 0).unwrap().ch, ' ');
    assert_eq!(c.cell(2, 0).unwrap().ch, '本');
    assert_eq!(c.cell(3, 0).unwrap().ch, ' ');
    assert!(c.row_text(0).starts_with("日本"));

    // Overwriting the right half of a wide char blanks its left half.
    c.put(1, 0, "x", tones.text, Ink::default());
    assert_eq!(c.cell(0, 0).unwrap().ch, ' ');
    assert_eq!(c.cell(1, 0).unwrap().ch, 'x');
    assert_eq!(c.cell(2, 0).unwrap().ch, '本');

    // Clipping a wide char at the right edge draws a space instead of overflowing.
    let clip_next = c.put(9, 1, "日本", tones.text, Ink::default());
    assert_eq!(clip_next, 13);
    assert_eq!(c.cell(9, 1).unwrap().ch, '日');
    assert_eq!(c.cell(10, 1).unwrap().ch, ' ');
    assert_eq!(c.cell(11, 1).unwrap().ch, ' ');

    // Devanagari combining marks attach to previous cell's `extra`.
    let hi_next = c.put(0, 2, "हिन्दी", tones.text, Ink::default());
    assert!(hi_next > 0 && hi_next <= 12);
    assert!(c.row_text(2).starts_with("हिन्दी"));

    // Pre-decomposed e + U+0301 occupies 1 column with U+0301 in `extra`.
    let acc_next = c.put(0, 3, "e\u{0301}x", tones.text, Ink::default());
    assert_eq!(acc_next, 2);
    let e_cell = c.cell(0, 3).unwrap();
    assert_eq!(e_cell.ch, 'e');
    assert_eq!(e_cell.extra.as_deref(), Some("\u{0301}"));
    assert_eq!(c.cell(1, 3).unwrap().ch, 'x');
}

#[test]
fn put_never_panics_outside() {
    let tones = for_theme(ThemeId::Dark);
    let mut c = Canvas::<i32>::new(10, 5, tones.canvas, tones, true_look());
    let mut faces = Faces::new(FaceSet::Smooth);

    let coords = [-100, -1, 0, 10, 10_000, i32::MAX / 2, i32::MIN / 2];
    for &x in &coords {
        for &y in &coords {
            let _ = c.put(x, y, "hello 日本 e\u{0301}", tones.text, Ink::default());
            c.fill(x, y, 100, 100, tones.raised);
            let _ = c.under(x, y);
            c.hit(x, y, 5, 5, 1);
            let _ = c.at(x, y);
            let _ = c.row_text(y);
            soft(&mut c, x, y, 6, 4, tones.surface);
            row_bg(&mut c, x, y, 6, 2, tones.hover);
            let _ = button(&mut c, x, y, "Allow", "ctrl y", 2, true);
            chips(&mut c, x, y, 50, &[("chip".to_owned(), 3)]);
            let _ = tabs(&mut c, x, y, &[("Tab", 4)], 0, tones.accent);
            meter(&mut c, x, y, 8, 0.5, tones.accent, tones.faint);
            let _ = shimmer(&mut c, x, y, "Working", 1.2, false);
            scrollbar(&mut c, x, y, 5, 20, 4, |r| r);
            braille(&mut c, x, y, 6, 3, &[(-2.0, -2.0, 20.0, 20.0)]);
            faces.draw(
                &mut c,
                x,
                y,
                6,
                3,
                "Ring",
                looks_for("lead"),
                0.0,
                Pose::default(),
            );
            let _ = para(
                &mut c,
                x,
                y,
                12,
                "text **bold**",
                tones.text2,
                f64::INFINITY,
                0,
            );
            let _ = doc(&mut c, x, y, 12, "# Hi\n- item\n% 0.5|a|b", f64::INFINITY);
        }
    }
    let src = Canvas::<i32>::new(4, 3, tones.surface, tones, true_look());
    c.blit(&src, -5, -5, -5, 100);
    c.blit(&src, 0, 5, 2, i32::MAX);
    c.dim(0.5);
    assert!(c.hits.is_empty());
    let _ = spin(-10.0, false);
    let _ = spin(0.0, true);
    let _ = Canvas::<()>::new(-5, -5, tones.canvas, tones, true_look());
}

#[allow(clippy::too_many_arguments)]
fn para<A: Clone>(
    c: &mut Canvas<A>,
    x: i32,
    y: i32,
    w: i32,
    s: &str,
    fg: Rgb,
    reveal: f64,
    seen: usize,
) -> (i32, usize) {
    sovereign::tui::desk::text::para(c, x, y, w, s, fg, reveal, seen)
}

#[test]
fn flush_modes() {
    let tones = for_theme(ThemeId::Dark);
    let sample =
        "● ◉ ◆ ○ ✓ – ─ ┄ − ━ ▔ │ ┃ ▌ ▐ ▎ ┊ ▀ ▄ ▖ ▘ • · ▸ › ‹ ▾ ↓ ↑ ← → ■ ▪ … × ⠋ ⠙ ⠹ ⠸ 日本";

    // NoColor: no fg or bg on any cell, keeps bold/underline/reverse.
    let mut nc = Canvas::<()>::new(
        20,
        3,
        tones.canvas,
        tones,
        Look {
            color: ColorMode::NoColor,
            ascii: false,
        },
    );
    nc.put(
        0,
        0,
        "Styled",
        tones.accent,
        Ink {
            bg: Some(tones.bubble),
            bold: true,
            underline: true,
            reverse: true,
            italic: true,
        },
    );
    let area = Rect::new(0, 0, 20, 3);
    let mut buf = Buffer::empty(area);
    nc.flush(&mut buf, area);
    for y in 0..3 {
        for x in 0..20 {
            let cell = &buf[(x, y)];
            assert_eq!(cell.fg, Color::Reset, "NoColor fg at ({x},{y})");
            assert_eq!(cell.bg, Color::Reset, "NoColor bg at ({x},{y})");
        }
    }
    assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
    assert!(buf[(0, 0)].modifier.contains(Modifier::UNDERLINED));
    assert!(buf[(0, 0)].modifier.contains(Modifier::REVERSED));

    // ASCII: every flushed character is pure ASCII.
    let mut asc = Canvas::<()>::new(
        120,
        2,
        tones.canvas,
        tones,
        Look {
            color: ColorMode::TrueColor,
            ascii: true,
        },
    );
    asc.put(0, 0, sample, tones.text, Ink::default());
    let asc_area = Rect::new(0, 0, 120, 2);
    let mut asc_buf = Buffer::empty(asc_area);
    asc.flush(&mut asc_buf, asc_area);
    for y in 0..2 {
        for x in 0..120 {
            let sym = asc_buf[(x, y)].symbol();
            assert!(sym.is_ascii(), "non-ASCII symbol {sym:?} at ({x},{y})");
        }
    }
    assert_eq!(asc_buf[(0, 0)].symbol(), "*");
    assert_eq!(asc_buf[(2, 0)].symbol(), "*");
    assert_eq!(asc_buf[(4, 0)].symbol(), "*");

    // Color16: no Rgb and no Indexed anywhere.
    let mut c16 = Canvas::<()>::new(
        30,
        3,
        tones.canvas,
        tones,
        Look {
            color: ColorMode::Color16,
            ascii: false,
        },
    );
    c16.put(
        0,
        0,
        "ok",
        tones.ok,
        Ink {
            bg: Some(tones.raised),
            ..Ink::default()
        },
    );
    c16.put(
        0,
        1,
        "warn",
        tones.warn,
        Ink {
            bg: Some(tones.bubble),
            ..Ink::default()
        },
    );
    c16.put(
        0,
        2,
        "custom",
        mix(tones.accent, tones.bad, 0.4),
        Ink::default(),
    );
    let c16_area = Rect::new(0, 0, 30, 3);
    let mut c16_buf = Buffer::empty(c16_area);
    c16.flush(&mut c16_buf, c16_area);
    for y in 0..3 {
        for x in 0..30 {
            let cell = &c16_buf[(x, y)];
            assert!(
                !matches!(cell.fg, Color::Rgb(..) | Color::Indexed(..)),
                "Color16 fg {:?} at ({x},{y})",
                cell.fg
            );
            assert!(
                !matches!(cell.bg, Color::Rgb(..) | Color::Indexed(..)),
                "Color16 bg {:?} at ({x},{y})",
                cell.bg
            );
        }
    }

    // Color256: uses Indexed colors.
    let mut c256 = Canvas::<()>::new(
        10,
        1,
        tones.canvas,
        tones,
        Look {
            color: ColorMode::Color256,
            ascii: false,
        },
    );
    c256.put(0, 0, "hi", tones.accent_text, Ink::default());
    let c256_area = Rect::new(0, 0, 10, 1);
    let mut c256_buf = Buffer::empty(c256_area);
    c256.flush(&mut c256_buf, c256_area);
    assert!(matches!(c256_buf[(0, 0)].fg, Color::Indexed(_)));
    assert!(matches!(c256_buf[(0, 0)].bg, Color::Indexed(_)));
}

#[test]
fn doc_accepts_broken_markdown() {
    let tones = for_theme(ThemeId::Dark);
    let long_word = "a".repeat(5_000);
    let mut fence = String::from("```rust\n");
    for i in 0..200 {
        fence.push_str(&format!("let x{i} = {i};\n"));
    }
    fence.push_str("```\n");

    let broken = format!(
        "**unclosed bold\n`unclosed code\n[[unclosed link\n~unclosed muted\n### deep heading\n* star bullet\n1. ordered item\n| col1 | col2 |\n{long_word}\n{fence}"
    );
    let mut c = Canvas::<()>::new(40, 200, tones.canvas, tones, true_look());
    let end = doc(&mut c, 0, 0, 4, &broken, f64::INFINITY);
    assert!(end > 100);

    // Empty input matches JS `"".split('\n')` -> single empty line.
    assert_eq!(doc(&mut c, 0, 5, 4, "", f64::INFINITY), 6);

    // Unclosed marks remain plain characters.
    let parsed = marks("**open `code [[link ~mute");
    assert!(parsed.iter().all(|sc| sc.mark == Mark::Plain));
    assert_eq!(len("ab"), 2);
    assert_eq!(cut("abcdef", 4), "abc…");
    let wrapped = wrap(&marks("one two three"), 7);
    assert!(wrapped.len() >= 2);
}

#[test]
fn daemon_text_cannot_use_our_marks() {
    let tones = for_theme(ThemeId::Dark);
    let mut c = Canvas::<()>::new(40, 6, tones.canvas, tones, true_look());

    let escaped = plain("% 0.9|a|b\n= left|right");
    assert!(escaped.starts_with('\u{2060}'));
    doc(&mut c, 0, 0, 40, &escaped, f64::INFINITY);

    assert_eq!(c.row_text(0).trim_end(), "% 0.9|a|b");
    assert!(
        !c.row_text(1).contains('━'),
        "meter must not render for escaped text"
    );
    assert_eq!(c.row_text(1).trim_end(), "= left|right");
}

#[test]
fn selected_row_is_visible_without_colour() {
    let tones = for_theme(ThemeId::Dark);
    let mut c = Canvas::<i32>::new(
        40,
        8,
        tones.canvas,
        tones,
        Look {
            color: ColorMode::NoColor,
            ascii: true,
        },
    );
    c.put(2, 1, "Selected item", tones.text, Ink::default());
    row_bg(&mut c, 0, 1, 20, 1, tones.raised);
    assert!(c.cell(2, 1).unwrap().reverse);
    assert!(c.cell(19, 1).unwrap().reverse);
    assert!(!c.cell(20, 1).unwrap().reverse);

    soft(&mut c, 0, 3, 20, 3, tones.surface);
    assert_eq!(c.cell(0, 3).unwrap().ch, '+');
    assert_eq!(c.cell(1, 3).unwrap().ch, '-');
    assert_eq!(c.cell(0, 4).unwrap().ch, '|');
    assert_eq!(c.cell(0, 5).unwrap().ch, '+');

    let next_x = button(&mut c, 0, 6, "Allow", "ctrl y", 99, true);
    let btn_text = c.row_text(6);
    assert!(
        btn_text.starts_with("[ Allow  ctrl y ]"),
        "got {btn_text:?}"
    );
    assert!(c.cell(2, 6).unwrap().bold);
    assert_eq!(c.at(2, 6), Some(&99));
    assert_eq!(next_x, 18);

    braille(&mut c, 25, 0, 5, 3, &[(0.0, 0.0, 4.0, 2.0)]);
    assert!(c.row_text(0).contains('.') || c.row_text(1).contains('.'));
}

#[test]
fn looks_are_stable() {
    let lead = looks_for("lead");
    assert_eq!(lead.shape, Shape::Dome);
    assert_eq!(lead.base, Rgb::from_hex(0xc3d27a));
    assert_eq!(lead.low, Rgb::from_hex(0xa9c65a));

    let analyst = looks_for("analyst");
    assert_eq!(analyst.shape, Shape::Round);
    assert_eq!(analyst.base, Rgb::from_hex(0x86a8ff));
    assert_eq!(analyst.low, Rgb::from_hex(0x4a5fe0));

    assert_eq!(looks_for("doc-writer"), looks_for("writer"));
    assert_eq!(looks_for("engineer"), looks_for("librarian"));
    assert_eq!(looks_for("inspector"), looks_for("monitor"));

    let dive = looks_for("dive");
    assert_eq!(dive.shape, Shape::Round);
    assert_eq!(dive.base, Rgb::from_hex(0x62c8f8));
    assert_eq!(dive.low, Rgb::from_hex(0x2288e4));

    assert_eq!(looks_for("custom-helper"), looks_for("custom-helper"));

    let dark = for_theme(ThemeId::Dark);
    let light = for_theme(ThemeId::Light);
    assert_eq!(name_color(&lead, &dark), lead.base);
    assert_eq!(name_color(&lead, &light), mix(lead.base, Rgb(0, 0, 0), 0.5));

    assert_eq!(
        default_faces(&|k| (k == "WT_SESSION").then(|| "1".to_owned())),
        FaceSet::Smooth
    );
    assert_eq!(
        default_faces(&|k| (k == "KITTY_WINDOW_ID").then(|| "42".to_owned())),
        FaceSet::Smooth
    );
    assert_eq!(
        default_faces(&|k| (k == "TERM_PROGRAM").then(|| "ghostty".to_owned())),
        FaceSet::Smooth
    );
    assert_eq!(default_faces(&|_| None), FaceSet::Simple);

    // Speed check (print elapsed time, do not fail on it).
    let mut c = Canvas::<()>::new(152, 42, dark.canvas, dark, true_look());
    let mut faces = Faces::new(FaceSet::Smooth);
    let crew = [
        ("Ring", "lead"),
        ("Analyst", "analyst"),
        ("Writer", "writer"),
        ("Librarian", "librarian"),
        ("Monitor", "monitor"),
        ("Dive", "dive"),
    ];
    let area = Rect::new(0, 0, 152, 42);
    let mut buf = Buffer::empty(area);
    let t0 = Instant::now();
    for (i, (name, id)) in crew.iter().enumerate() {
        faces.draw(
            &mut c,
            10 + (i as i32) * 20,
            10,
            10,
            5,
            name,
            looks_for(id),
            0.0,
            Pose {
                still: true,
                ..Pose::default()
            },
        );
    }
    c.flush(&mut buf, area);
    println!("152x42 canvas + 6x 10x5 faces + flush: {:?}", t0.elapsed());
}
