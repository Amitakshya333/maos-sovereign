// Cell grid, colour, text, faces. No host dependencies: the terminal and the browser both render this grid.
export const THEMES = {
  dark: { canvas: 0x111114, side: 0x0c0c0e, surface: 0x18181c, raised: 0x222228, hover: 0x2b2b32, text: 0xf4f4f6, text2: 0xc8c8d0, muted: 0x8b8b96, faint: 0x4a4a54, line: 0x26262b, accent: 0x0f9e90, accentText: 0x4fd1c5, bubble: 0x0b7a70, bubbleInk: 0xffffff, ok: 0x3fb984, warn: 0xd9a441, bad: 0xe06363, info: 0x5ea2d8, addBg: 0x12291f, delBg: 0x2d1719, scrim: 0x000000 },
  light: { canvas: 0xf8f8fa, side: 0xf0f1f4, surface: 0xffffff, raised: 0xe9eaee, hover: 0xdddfe5, text: 0x111317, text2: 0x383b42, muted: 0x5c606b, faint: 0xb4b7c0, line: 0xdfe1e7, accent: 0x0f766e, accentText: 0x0f766e, bubble: 0x0f766e, bubbleInk: 0xffffff, ok: 0x167146, warn: 0x96570a, bad: 0xb02a2a, info: 0x1d6fa5, addBg: 0xdcf1e5, delBg: 0xf8e0e0, scrim: 0x1a1c22 },
};
export let T = THEMES.dark;
export const setTheme = (name) => { T = THEMES[name]; for (const m of Object.values(CREW)) { m.base ??= m.k; m.k = name === 'light' ? mix(m.base, 0, 0.5) : m.base; } }; // names stay readable on white

export const mix = (a, b, t) => {
  t = t < 0 ? 0 : t > 1 ? 1 : t;
  const f = (s) => Math.round(((a >> s) & 255) + (((b >> s) & 255) - ((a >> s) & 255)) * t) << s;
  return f(16) | f(8) | f(0);
};

export class Grid {
  constructor(w, h, bg = T.canvas) {
    this.w = w; this.h = h; this.hits = [];
    this.ch = new Array(w * h).fill(' ');
    this.fg = new Int32Array(w * h).fill(T.text);
    this.bg = new Int32Array(w * h).fill(bg);
    this.at = new Uint8Array(w * h);
  }
  put(x, y, s, fg = T.text, o = {}) {
    for (const c of String(s)) {
      if (x >= 0 && x < this.w && y >= 0 && y < this.h) {
        const i = y * this.w + x;
        this.ch[i] = c; this.fg[i] = fg; this.at[i] = (o.b ? 1 : 0) | (o.i ? 2 : 0) | (o.u ? 4 : 0);
        if (o.bg != null) this.bg[i] = o.bg;
      }
      x++;
    }
    return x;
  }
  fill(x, y, w, h, bg) { for (let j = y; j < y + h; j++) this.put(x, j, ' '.repeat(Math.max(0, w)), T.text, { bg }); }
  // Filled block whose first and last rows are half a cell tall, so it gets padding without wasting two rows.
  soft(x, y, w, h, bg) {
    this.put(x, y, '▄'.repeat(Math.max(0, w)), bg);
    this.fill(x, y + 1, w, h - 2, bg);
    this.put(x, y + h - 1, '▀'.repeat(Math.max(0, w)), bg);
  }
  under(x, y) { const i = y * this.w + x; return x >= 0 && x < this.w && y >= 0 && y < this.h ? this.bg[i] : T.canvas; }
  hit(x, y, w, h, act) { this.hits.push({ x, y, w, h, act }); }
  dim(t) { for (let i = 0; i < this.ch.length; i++) { this.fg[i] = mix(this.fg[i], T.scrim, t); this.bg[i] = mix(this.bg[i], T.scrim, t); } this.hits = []; }
  blit(src, sy, x, y, h) {
    for (let j = 0; j < h; j++) for (let i = 0; i < src.w; i++) {
      const a = (sy + j) * src.w + i, X = x + i, Y = y + j;
      if (sy + j < 0 || sy + j >= src.h || X < 0 || X >= this.w || Y < 0 || Y >= this.h) continue;
      const b = Y * this.w + X;
      this.ch[b] = src.ch[a]; this.fg[b] = src.fg[a]; this.bg[b] = src.bg[a]; this.at[b] = src.at[a];
    }
    for (const k of src.hits) if (k.y >= sy && k.y < sy + h) this.hits.push({ ...k, x: k.x + x, y: k.y - sy + y });
  }
}

export const cut = (s, n) => { const a = [...String(s)]; return a.length <= n ? a.join('') : n < 1 ? '' : a.slice(0, n - 1).join('') + '…'; };
export const len = (s) => [...String(s)].length;

// Inline marks: **bold**  `code`  [[link]]  ~muted~
export function marks(s) {
  const out = []; let b = false, m = false;
  for (const tok of s.split(/(\*\*|`[^`]+`|\[\[[^\]]+\]\]|~)/)) {
    if (tok === '**') b = !b; else if (tok === '~') m = !m;
    else if (/^`.+`$/.test(tok)) for (const c of tok.slice(1, -1)) out.push([c, 'code']);
    else if (/^\[\[/.test(tok)) for (const c of tok.slice(2, -2)) out.push([c, 'link']);
    else for (const c of tok) out.push([c, b ? 'b' : m ? 'm' : '']);
  }
  return out;
}
export function wrap(cells, w) {
  const lines = []; let line = [], word = [];
  const push = () => { if (line.length && line.length + word.length > w) { while (line.length && line.at(-1)[0] === ' ') line.pop(); lines.push(line); line = []; } line.push(...word); word = []; };
  for (const c of cells) {
    word.push(c);
    if (c[0] === ' ') push();
    else if (word.length >= w) { push(); lines.push(line); line = []; }
  }
  push(); lines.push(line);
  return lines;
}
// Paragraph. `reveal` = characters visible so far; the newest dozen fade in, which is what makes streaming look calm.
export function para(g, x, y, w, s, fg = T.text2, reveal = Infinity, seen = 0) {
  for (const line of wrap(marks(s), Math.max(4, w))) {
    line.forEach(([c, k], i) => {
      const age = reveal - seen++;
      if (age <= 0) return;
      const under = g.under(x + i, y);
      let col = k === 'b' ? T.text : k === 'm' ? T.muted : k === 'code' || k === 'link' ? T.accentText : fg;
      if (age < 12) col = mix(under, col, 0.25 + age / 16);
      g.put(x + i, y, c, col, { b: k === 'b', u: k === 'link' });
    });
    if (reveal > seen - line.length) y++;
  }
  return [y, seen];
}
// Small document language shared by replies, notes, mail and detail panes.
export function doc(g, x, y, w, src, reveal = Infinity) {
  let seen = 0; const go = (dx, s, fg) => { [y, seen] = para(g, x + dx, y, w - dx, s, fg, reveal, seen); };
  for (const l of src.split('\n')) {
    if (seen >= reveal) break;
    if (l === '') y++;
    else if (l === '---') g.put(x, y++, '─'.repeat(w), T.line);
    else if (l.startsWith('# ')) go(0, `**${l.slice(2)}**`);
    else if (l.startsWith('## ')) go(0, l.slice(3), T.muted);
    else if (l.startsWith('- ')) { g.put(x, y, '•', T.faint); go(2, l.slice(2)); }
    else if (l.startsWith('> ')) { const y0 = y; go(2, l.slice(2), T.muted); for (let j = y0; j < y; j++) g.put(x, j, '▎', T.faint); }
    else if (l.startsWith('% ')) { const [v, a, b] = l.slice(2).split('|'); g.put(x, y, cut(a, w), T.text2); g.put(x + w - len(b), y++, b, T.muted); meter(g, x, y++, w, +v); }
    else if (l.startsWith('= ')) { const [a, b] = l.slice(2).split('|'); g.put(x, y, cut(a, 17), T.muted); go(18, b, T.text2); }
    else go(0, l);
  }
  return y;
}
export function meter(g, x, y, w, v, col = T.accent, track = T.faint) {
  const n = Math.max(v > 0 ? 1 : 0, Math.round(v * w));
  for (let i = 0; i < w; i++) g.put(x + i, y, '━', i < n ? col : track);
}
export function shimmer(g, x, y, s, t, a = T.muted, b = T.text) {
  const n = len(s) + 14, head = (t * 26) % n;
  [...s].forEach((c, i) => g.put(x + i, y, c, mix(a, b, Math.exp(-((i - head + 6) ** 2) / 14))));
  return x + len(s);
}
export const SPIN = '⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏';
export const spin = (t) => SPIN[Math.floor(t * 12) % 10];

// ── Faces ────────────────────────────────────────────────────────────────────────────────────────────────
// Drawn as shapes, not pixels. Every cell on an outline gets the glyph that fits the curve best, out of eighth blocks,
// quadrants and the wedge glyphs. Windows Terminal 1.25+ draws all of these itself, so they do not depend on the font.
// setFaces('simple') leaves the wedges out for older terminals.
export const CREW = {
  ring: { name: 'Ring', role: 'Leads the team and hands work out', c: [0xf0a9c4, 0xa9c65a], k: 0xc3d27a, shape: 'dome' },
  analyst: { name: 'Analyst', role: 'Compares numbers and finds what moved', c: [0xa9d0ff, 0x4a5fe0], k: 0x86a8ff, shape: 'round' },
  writer: { name: 'Writer', role: 'Drafts memos, briefs and mail', c: [0xff6fb0, 0xffa02e], k: 0xff9a76, shape: 'oval' },
  librarian: { name: 'Librarian', role: 'Finds the document and cites it', c: [0x9be8b4, 0x2a8a78], k: 0x7bd6a0, shape: 'drop' },
  monitor: { name: 'Monitor', role: 'Watches folders, sources and scans', c: [0x35dcb8, 0x3a78e0], k: 0x45cbc4, shape: 'shield' },
  dive: { name: 'Dive', role: 'Uses this computer for you', c: [0x86ecff, 0x2288e4], k: 0x62c8f8, shape: 'round' },
};
// u, v run from -1 to 1. e = how square the curve is, s = vertical nudge, k = share of the height the body takes (whole rows).
const ball = (u, v, e, s) => Math.abs(v) < 1 && Math.abs(u) ** e + Math.abs(v * s) ** e < 1;
export const SHAPES = {
  round: (u, v, e, s) => ball(u, v, e, s),
  dome: (u, v, e, s) => (v < 0 ? ball(u, v, e, s) : v < 1 && Math.abs(u) ** 8 + Math.abs(v * s) ** 8 < 1),
  oval: (u, v, e, s, k) => ball(u, (v - 1 + k) / k, e, s),
  drop: (u, v, e, s, k, wide) => ball(u, (v - 1 + k) / k, e, s) || (v > -1 && v < 1 - k && Math.abs(u / wide) < (v + 1) / 2), // the tip widens one cell per row, which the diagonals draw exactly
  shield: (u, v, e, s) => ball(u, v, e + 2, s),
};
// Wedges U+1FB3C..51: a line between two points on the cell border, and the corner that is filled.
export const WEDGE = [[0, 2, 1, 3, 0], [0, 2, 2, 3, 0], [0, 1, 1, 3, 0], [0, 1, 2, 3, 0], [0, 0, 1, 3, 0], [0, 1, 1, 0, 1], [0, 1, 2, 0, 1], [0, 2, 1, 0, 1], [0, 2, 2, 0, 1], [0, 3, 1, 0, 1], [0, 2, 2, 1, 1], [1, 3, 2, 2, 1], [0, 3, 2, 2, 1], [1, 3, 2, 1, 1], [0, 3, 2, 1, 1], [1, 3, 2, 0, 1], [1, 0, 2, 1, 0], [0, 0, 2, 1, 0], [1, 0, 2, 2, 0], [0, 0, 2, 2, 0], [1, 0, 2, 3, 0], [0, 1, 2, 2, 0]]
  .map(([ax, ay, bx, by, right], i) => ({ c: String.fromCodePoint(0x1fb3c + i), a: [ax / 2, ay / 3], b: [bx / 2, by / 3], corner: [right, 1] }))
  .concat([['\ue0b8', 0, 0, 1, 1, 0], ['\ue0ba', 0, 1, 1, 0, 1]].map(([c, ax, ay, bx, by, right]) => ({ c, a: [ax, ay], b: [bx, by], corner: [right, 1] })));
const side = (z, x, y) => (z.b[0] - z.a[0]) * (y - z.a[1]) - (z.b[1] - z.a[1]) * (x - z.a[0]);
export const inWedge = (z, x, y) => side(z, x, y) * side(z, ...z.corner) > 0;
const bitmap = (f) => Uint8Array.from({ length: 128 }, (_, i) => (f(((i % 8) + 0.5) / 8, ((i >> 3) + 0.5) / 16) ? 1 : 0));
const BLOCKS = [[' ', () => false], ...[...'▁▂▃▄▅▆▇'].map((c, i) => [c, (x, y) => y > 1 - (i + 1) / 8]), ...[...'▏▎▍▌▋▊▉'].map((c, i) => [c, (x) => x < (i + 1) / 8]),
  ...[['▖', 4], ['▗', 8], ['▘', 1], ['▝', 2], ['▚', 9]].map(([c, m]) => [c, (x, y) => m & (1 << ((x > 0.5 ? 1 : 0) + (y > 0.5 ? 2 : 0)))])].map(([c, f]) => ({ c, m: bitmap(f) }));
const SMOOTH = [...BLOCKS, ...WEDGE.map((z) => ({ c: z.c, m: bitmap((x, y) => inWedge(z, x, y)) }))];
let glyphs = SMOOTH; const fits = new Map(), masks = new Map();
export const setFaces = (kind) => { glyphs = kind === 'simple' ? BLOCKS : SMOOTH; fits.clear(); masks.clear(); };
// Best glyph for a wanted 8×16 coverage. `inv` swaps ink and paper, which doubles the set for free.
function fit(want) {
  const key = want.join(''); let hit = fits.get(key); if (hit) return hit;
  // Mistakes on a cell's border count more: that is where neighbours must meet, and a step there reads as a bump.
  let best = 1e9; for (const { c, m } of glyphs) { let d = 0; for (let i = 0; i < 128; i++) if (want[i] !== m[i]) d += RIM[i]; if (d < best) { best = d; hit = [c, false, d]; } if (RIMS - d < best) { best = RIMS - d; hit = [c, true, best]; } }
  fits.set(key, hit); return hit;
}
const RIM = Array.from({ length: 128 }, (_, i) => (i % 8 === 0 || i % 8 === 7 ? 4 : i < 8 || i > 119 ? 2 : 1)), RIMS = RIM.reduce((a, b) => a + b);
const q = (n, s = 2) => Math.round(n * s) / s;
// Outline of a shape: one entry per cell, from one row above the box (room for a hop). null = empty, 1 = solid, or a fitted glyph.
// Curves nudged by a few percent to where the glyphs draw them cleanly. Candidates: node maos-tui.mjs --fit <shape>; the pick is by eye.
const SNAP = {
  'round 5': [1.12,1.12,2], 'round 6': [0.98,0.98,2], 'round 8': [0.96,1.05,2], 'round 10': [1.12,0.96,2.5], 'round 12': [1.04,0.98,2.12], 'round 14': [1,1.03,2.12], 'round 16': [1.06,1,2.5], 'round 18': [1,0.97,2],
  'dome 5': [0.96,1.01,2], 'dome 6': [0.96,0.98,2], 'dome 8': [0.96,1.05,2], 'dome 10': [1.12,0.96,2.5], 'dome 12': [0.96,0.98,2], 'dome 14': [1.08,1,2.12], 'dome 16': [0.96,0.98,2.12], 'dome 18': [0.96,0.96,2.35],
  'oval 5': [0.94,0.94,2.8], 'oval 6': [0.94,0.94,2.8], 'oval 8': [0.94,0.94,2.8], 'oval 10': [0.96,0.97,2], 'oval 12': [1.08,0.96,2], 'oval 14': [0.96,0.98,2], 'oval 16': [1.06,0.98,2.12], 'oval 18': [1.12,0.99,2.12],
  'shield 5': [0.98,0.96,2.12], 'shield 6': [0.96,0.97,2.12], 'shield 8': [0.96,0.96,2], 'shield 10': [1.08,0.96,2], 'shield 12': [0.98,0.97,2], 'shield 14': [0.96,0.96,2.12], 'shield 16': [1.06,0.96,2], 'shield 18': [0.96,0.97,2],
};
export function outline(shape, w, h, up, find) {
  const key = `${shape} ${w} ${h} ${up}`; let out = !find && masks.get(key); if (out) return out; const inside = SHAPES[shape];
  const trace = (su, sv, e) => { const cells = []; let miss = 0; for (let j = -1; j < h; j++) for (let i = 0; i < w; i++) {
    const m = bitmap((x, y) => { const v = ((j + y + up) / h) * 2 - 1; return inside((((i + x) / w) * 2 - 1) * su, v, e, sv, (h - (h > 6 ? 2 : h > 2 ? 1 : 0)) / h, su); }), n = m.reduce((a, b) => a + b, 0), f = n < 5 ? null : n > 123 ? 1 : fit(m);
    if (f?.[2]) miss += f[2]; cells.push(f);
  } return [miss, cells]; };
  const s = find ? null : SNAP[`${shape === 'drop' ? 'oval' : shape} ${w}`] ?? [1, 1, 2];
  if (find) return find.map((e) => { let best = 1e9, hit; for (let a = 0.96; a < 1.13; a += 0.02) for (let b = 0.96; b < 1.13; b += 0.01) { const miss = trace(a, b, e)[0]; if (miss < best) { best = miss; hit = [+a.toFixed(2), +b.toFixed(2), e]; } } return [hit, best / (w + h)]; });
  out = trace(...s)[1]; masks.set(key, out); return out;
}
// o: look [-1..1, -1..1], mood 'happy' | 'wink' | 'wow' | 'sleep', up (rows off the ground), fade, still
export function face(g, x, y, w, h, who, t, o = {}) {
  const me = typeof who === 'string' ? CREW[who] : who, seed = me.name.length * 1.7 + me.shape.length, up = q(o.up ?? 0, 4);
  const out = outline(me.shape, w, h, up), look = o.look ?? [Math.round(Math.sin(t * 0.45 + seed)) * 0.7, 0], blink = !o.still && !o.mood && (t + seed) % 4.6 < 0.13;
  const k0 = me.base ?? me.k ?? me.c[0]; // the same colour as the name, a little lighter on top
  const tone = (_, j) => { const v = Math.max(0, Math.min(1, (j + up) / h)), c = mix(mix(k0, 0xffffff, 0.16), mix(k0, me.c[1], 0.38), v); return o.fade ? mix(c, T.canvas, o.fade) : c; };
  for (let j = -1; j < h; j++) for (let i = 0; i < w; i++) {
    const c = out[(j + 1) * w + i]; if (!c) continue; const X = x + i, Y = y + j;
    if (c === 1) g.put(X, Y, '▀', tone(i + 0.5, j + 0.25), { bg: tone(i + 0.5, j + 0.75) });
    else { const paper = g.under(X, Y), ink = tone(i + 0.5, j + 0.5); if (c[1]) g.put(X, Y, c[0], paper, { bg: ink }); else g.put(X, Y, c[0], ink, { bg: paper }); }
  }
  // Eyes sit on half cells, so their edges are always sharp.
  const big = w >= 9, wow = o.mood === 'wow' ? 0.5 : 0, ew = w >= 16 ? 1.5 : big ? 1 : 0.5, eh = (h >= 9 ? 2 : h >= 6 ? 1.5 : big ? 1 : 0.5) + wow * (big ? 1 : 0), mid = me.shape === 'drop' ? 0.6 : me.shape === 'oval' ? 0.58 : 0.47;
  const left = q(w / 2 - w * 0.17 - ew / 2), slide = q(look[0] * w * 0.07), top = q(h * mid - eh / 2 + look[1] * h * 0.07 - up), white = o.fade ? mix(0xffffff, T.canvas, o.fade) : 0xffffff;
  [left, w - left - ew].forEach((ex, n) => {
    const shut = blink || o.mood === 'sleep' || (o.mood === 'wink' && n), joy = o.mood === 'happy' && big;
    if (shut || joy) { const n2 = joy ? (w > 15 ? 3 : 2) : Math.ceil(ew), a = big ? Math.round(left) - (n2 > 2 ? 1 : 0) : Math.floor(left), X = (n ? w - a - n2 : a) + Math.round(slide), Y = Math.floor(top + eh / 2); for (let i = 0; i < n2; i++) if (out[(Y + 1) * w + X + i] === 1) g.put(x + X + i, y + Y, joy ? (n2 > 2 ? '╭─╮' : '╭╮')[i] : '━', white, { bg: tone(0, Y + 0.5) }); return; }
    ex += slide;
    const r = 12, cx = ex + ew / 2, y0 = top, inEye = (a, b) => Math.abs((a - cx) / (ew / 2)) ** r + Math.abs((b - y0 - eh / 2) / (eh / 2)) ** r < 1;
    for (let j = Math.floor(y0) - 1; j <= y0 + eh + 1; j++) for (let i = Math.floor(ex) - 2; i <= ex + ew + 2; i++) {
      if (i < 0 || i >= w || j < -1 || j >= h || out[(j + 1) * w + i] !== 1) continue;
      const m = bitmap((a, b) => inEye(i + a, j + b)); if (!m.includes(1)) continue; const [c, inv] = fit(m), skin = tone(i + 0.5, j + 0.5); if (c === ' ' && !inv) continue;
      g.put(x + i, y + j, c, inv ? skin : white, { bg: inv ? white : skin });
    }
  });
}

// Braille plot: 2×4 dots per cell.
export function braille(g, x, y, w, h, segs) {
  const m = new Uint8Array(w * h), BIT = [[1, 8], [2, 16], [4, 32], [64, 128]];
  for (const [x0, y0, x1, y1] of segs) {
    const n = Math.ceil(Math.max(Math.abs(x1 - x0) * 2, Math.abs(y1 - y0) * 4)) || 1;
    for (let k = 0; k <= n; k += 2) { const X = Math.round((x0 + ((x1 - x0) * k) / n) * 2), Y = Math.round((y0 + ((y1 - y0) * k) / n) * 4); if (X >= 0 && Y >= 0 && X < w * 2 && Y < h * 4) m[(Y >> 2) * w + (X >> 1)] |= BIT[Y & 3][X & 1]; }
  }
  m.forEach((v, i) => v && g.put(x + (i % w), y + Math.floor(i / w), String.fromCharCode(0x2800 + v), T.faint));
}
