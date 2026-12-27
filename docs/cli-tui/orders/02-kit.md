# Order 02: drawing kit and faces

Port the drawing layer of `prototype/draw.mjs` to Rust. No state, no network, no input. The rooms are built from these pieces, so exactness matters more than speed of delivery.

Create `crates/sovereign/src/tui/desk/{canvas,tone,text,face,kit}.rs`. `desk/mod.rs` and its line in `tui/mod.rs` already exist: add `pub mod` lines for these five files to `desk/mod.rs`. Order 03 extends it later. Do not edit `tui/mod.rs` or `tui/shell/`.

## 1. `canvas.rs`: the grid (JS `Grid`)

```rust
#[derive(Clone, PartialEq)]
pub struct Cell { pub ch: char, pub extra: Option<Box<str>>, pub fg: Rgb, pub bg: Rgb, pub bold: bool, pub italic: bool, pub underline: bool, pub reverse: bool }
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct Rgb(pub u8, pub u8, pub u8);
#[derive(Clone, Copy, Default)] pub struct Ink { pub bg: Option<Rgb>, pub bold: bool, pub italic: bool, pub underline: bool, pub reverse: bool }
pub struct Hit<A> { pub x: i32, pub y: i32, pub w: i32, pub h: i32, pub act: A }
#[derive(Clone, Copy, PartialEq, Eq)] pub struct Look { pub color: ColorMode, pub ascii: bool }

pub struct Canvas<A> { pub w: i32, pub h: i32, pub tones: Tones, pub look: Look, pub hits: Vec<Hit<A>>, /* cells */ }
impl<A: Clone> Canvas<A> {
    pub fn new(w: i32, h: i32, bg: Rgb, tones: Tones, look: Look) -> Self;
    pub fn put(&mut self, x: i32, y: i32, s: &str, fg: Rgb, ink: Ink) -> i32;   // returns the next free column
    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, bg: Rgb);
    pub fn under(&self, x: i32, y: i32) -> Rgb;
    pub fn hit(&mut self, x: i32, y: i32, w: i32, h: i32, act: A);
    pub fn dim(&mut self, t: f64);                 // also clears hits
    pub fn blit(&mut self, src: &Canvas<A>, sy: i32, x: i32, y: i32, h: i32);
    pub fn at(&self, x: i32, y: i32) -> Option<&A>; // last hit that contains the point
    pub fn row_text(&self, y: i32) -> String;       // for tests
    pub fn flush(&self, buf: &mut ratatui::buffer::Buffer, area: Rect);
}
```

- Coordinates are `i32`. Anything outside the grid is ignored, never an error.
- Characters: use `unicode_width`. Width 1 takes one cell. Width 2 takes its cell plus a blank cell to its right; if it does not fit, draw a space. Width 0 is added to `extra` of the previous cell. Overwriting half of a wide character blanks the other half.
- `put` keeps the existing background unless `ink.bg` is set, as in JS.

`flush` is the only place that knows about terminal limits:

| Mode | Colours |
|---|---|
| `TrueColor` | `Color::Rgb` |
| `Color256` | nearest index with `shell::theme::rgb_to_ansi256`, which is already `pub(crate)` |
| `Color16` | `Tones::ansi16` below |
| `NoColor` | no colour at all; keep bold, underline, reverse |

ASCII pass (when `look.ascii`), applied to every cell after drawing:

| Glyph | becomes | Glyph | becomes |
|---|---|---|---|
| `● ◉ ◆` | `*` | `○` | `o` |
| `✓` | `+` | `– ─ ┄ −` | `-` |
| `━` | `=` | `▔` | `-` |
| `│ ┃ ▌ ▐ ▎ ┊` | <code>&#124;</code> | `▀ ▄ ▖ ▘` | space |
| `• ·` | `.` | `▸ ›` | `>` |
| `‹` | `<` | `▾ ↓` | `v` |
| `↑` | `^` | `←` `→` | `<` `>` |
| `■ ▪` | `#` | spinner frames | the frame's index modulo 4 in `- \ \| /` |
| `…` | `.` | `×` | `x` |

Any other non-ASCII character becomes `?`.

## 2. `tone.rs`: colours (JS `THEMES`)

`pub struct Tones` with one `Rgb` field per key of `THEMES.dark`: `canvas side surface raised hover text text2 muted faint line accent accent_text bubble bubble_ink ok warn bad info add_bg del_bg scrim`, plus `pub light: bool`. Copy `dark` and `light` from `draw.mjs` line for line. High contrast:

```
canvas 000000  side 000000  surface 000000  raised 141414  hover 2a2a2a  text ffffff  text2 ffffff  muted f5f5f5
faint 9a9a9a  line ffffff  accent 2dd4bf  accent_text 5eead4  bubble 2dd4bf  bubble_ink 000000
ok 00ff00  warn ffff00  bad ff6666  info 00ffff  add_bg 003300  del_bg 330000  scrim 000000
```

`pub fn for_theme(id: ThemeId) -> Tones`. `pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb` is JS `mix`.

`pub fn ansi16(&self, c: Rgb, is_bg: bool) -> Color`: look the value up in the token table; if it is not a token, take the token with the smallest squared distance.

| Token | Dark and high contrast | Light |
|---|---|---|
| canvas side surface add_bg del_bg scrim | `Reset` | `White` |
| raised hover | `DarkGray` | `Gray` |
| text | `White` | `Black` |
| text2 muted | `Gray` | `Black`, `DarkGray` |
| faint line | `DarkGray` | `DarkGray` |
| accent bubble | `Cyan` | `Blue` |
| accent_text | `LightCyan` | `Blue` |
| bubble_ink | `Black` | `White` |
| ok warn bad info | `Green` `Yellow` `LightRed` `LightBlue` | `Green` `Magenta` `Red` `Blue` |

## 3. `text.rs`

Port `cut`, `marks`, `wrap`, `para`, `doc`, with widths measured in columns (`unicode_width`), not characters. `len(s)` is the column width.

- `para` keeps the fade of the newest 12 characters (`reveal`). `f64::INFINITY` means everything is shown.
- `doc` must also accept what models really write. Add to the JS rules: `###` and deeper are drawn like `##`; `* ` is a bullet; `1. ` keeps its number in `muted` with the text indented 3; a fenced block (three backticks) is drawn line by line on `raised`, cut, not wrapped; a table line starting with `|` is drawn as is, cut to the width. Unclosed `**`, backtick or `[[` are drawn as plain characters.
- The `% ` and `= ` line types are only for our own text. Escape them in daemon text: `pub fn plain(s: &str) -> String` puts U+2060 before a leading `% ` or `= `; `put` ignores U+2060.

## 4. `face.rs`

Port `SHAPES`, `WEDGE`, `BLOCKS`, `fit`, `SNAP`, `outline`, `face`, `q`. Copy `SNAP` exactly; do not search for curves at runtime. Cache `outline` results in a `HashMap` held by `pub struct Faces`, not in a global.

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash)] pub enum Shape { Round, Dome, Oval, Drop, Shield }
#[derive(Clone, Copy, PartialEq, Eq)] pub enum FaceSet { Smooth, Simple, Initials }
#[derive(Clone, Copy, PartialEq, Eq)] pub enum Mood { Happy, Wink, Wow, Sleep }
pub struct Looks { pub shape: Shape, pub base: Rgb, pub low: Rgb }     // base = JS k, low = JS c[1]
pub struct Pose { pub look: Option<(f64, f64)>, pub mood: Option<Mood>, pub up: f64, pub fade: f64, pub still: bool }
impl Faces { pub fn draw<A: Clone>(&mut self, c: &mut Canvas<A>, x: i32, y: i32, w: i32, h: i32, name: &str, looks: Looks, now: f64, pose: Pose); }
pub fn looks_for(bot_id: &str) -> Looks;
```

| Bot id | Shape | base | low |
|---|---|---|---|
| `lead` | Dome | `c3d27a` | `a9c65a` |
| `analyst` | Round | `86a8ff` | `4a5fe0` |
| `doc-writer`, `writer` | Oval | `ff9a76` | `ffa02e` |
| `engineer`, `librarian` | Drop | `7bd6a0` | `2a8a78` |
| `inspector`, `monitor` | Shield | `45cbc4` | `3a78e0` |
| `dive` | Round | `62c8f8` | `2288e4` |
| any other | by hash | by hash | by hash |

Hash: FNV-1a 32-bit of the id. Shape = the 5 shapes in enum order, `hash % 5`. Colours = the first 5 rows above in order, `(hash >> 8) % 5`.

`pub fn name_color(looks: &Looks, tones: &Tones) -> Rgb`: `base`; in the light theme `mix(base, black, 0.5)`.

When the terminal cannot draw a face:

| Case | Draw |
|---|---|
| `Color256` | the same shapes, one flat colour (`base`) |
| `Color16`, `NoColor`, ASCII, or `FaceSet::Initials` | `[An]`: the first letter upper case and second letter of the name, in the name colour, bold, centred in the box |

Which set to use, `pub fn default_faces(env: &dyn Fn(&str) -> Option<String>) -> FaceSet`: `Smooth` when `WT_SESSION` is set, when `TERM_PROGRAM` is `herdr`, `ghostty`, `WezTerm` or `iTerm.app`, or when `KITTY_WINDOW_ID` is set. Otherwise `Simple`. The setting `faces` (order 03) wins over this, for people on Windows Terminal older than 1.25.

**Exactness test.** Create the reference once: `node docs/cli-tui/prototype/maos-tui.mjs --faces > crates/sovereign/tests/fixtures/desk_faces.json` (150 faces). The test draws each entry on a canvas `w` by `h + 1` with background `111114`, the face at `(0, 1)`, name and looks of the matching coworker (`round` Analyst, `dome` Ring, `oval` Writer, `drop` Librarian, `shield` Monitor), `now = 0`, `still = true`, and compares every cell: same character; each colour channel within 1. All 150 must match.

## 5. `kit.rs`

Port from `app.mjs` and `draw.mjs`, same names and same spacing:

```rust
pub fn soft(c, x, y, w, h, bg);                       // half-block top and bottom edge
pub fn row_bg(c, x, y, w, h, bg);                     // selected or hovered rows
pub fn button(c, x, y, label, key, act, main: bool) -> i32;
pub fn chips(c, x, y, w, items: &[(String, A)]);
pub fn tabs(c, x, y, names: &[(&str, A)], active: usize, line: Rgb) -> i32;
pub fn meter(c, x, y, w, v: f64, col: Rgb, track: Rgb);
pub fn shimmer(c, x, y, s, now, still: bool) -> i32;  // still: plain text in `muted`
pub fn spin(now: f64, still: bool) -> &'static str;   // still: "◆"
pub fn scrollbar(c, x, y, h, total, offset, act: impl Fn(i32) -> A);  // one hit per row
pub fn braille(c, x, y, w, h, lines: &[(f64, f64, f64, f64)]);
```

Fallbacks live here so that rooms never think about them. With `NoColor` or ASCII:

- `soft` draws a single-line box (`┌ ─ ┐ │ └ ┘`, in ASCII `+ - |`) on its outer cells. The inside starts at the same column as before.
- `row_bg` sets `reverse` on the row.
- `button` draws `[ Allow  ctrl y ]`; the main button is bold.
- `braille` in ASCII draws `.`.

## 6. Tests (`crates/sovereign/tests/desk_kit_tests.rs`)

1. `faces_match_the_prototype` (section 4).
2. `wide_and_combining_text`: put `日本`, `हिन्दी` and `e` + U+0301; check columns, blanks and clipping at the right edge.
3. `put_never_panics_outside`: negative and huge coordinates for every function.
4. `flush_modes`: `NoColor` gives no fg or bg on any cell; ASCII gives only ASCII; `Color16` gives no `Rgb` and no `Indexed`.
5. `doc_accepts_broken_markdown`: unclosed marks, a 5,000-character word, empty input, a 200-line fenced block, width 4.
6. `daemon_text_cannot_use_our_marks`: `plain("% 0.9|a|b")` draws the text itself, no meter.
7. `selected_row_is_visible_without_colour`.
8. `looks_are_stable`: the same unknown id gives the same looks; the five known ids give the table.

Speed: drawing a 152x42 canvas with six 10x5 faces and flushing it takes under 5 ms in a debug test. Print the time, do not fail on it.
