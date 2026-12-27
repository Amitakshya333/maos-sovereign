// Terminal host.  node maos-tui.mjs        try it      node maos-tui.mjs --test    check every room at every size
import { createApp } from './app.mjs';
const app = createApp(), out = process.stdout, t0 = performance.now(), now = () => (performance.now() - t0) / 1000;

if (process.argv.includes('--fit')) { const { outline } = await import('./draw.mjs'), shape = process.argv.at(-1); for (const [w, h] of [[5, 2], [6, 3], [8, 4], [10, 5], [12, 6], [14, 7], [16, 8], [18, 9]]) { for (const [s, miss] of outline(shape, w, h, 0, [2, 2.12, 2.35, 2.8])) console.log(`'${shape} ${w}': ${JSON.stringify(s)}, // ${miss.toFixed(1)}`); } process.exit(0); }
// Exact references for the Rust port.  --shot <room> <WxH> ['{"theme":"light"}']  one frame as text (add --ansi for colour)      --faces  every face, cell by cell, as JSON
if (process.argv.includes('--shot')) {
  const [room, size, json] = process.argv.slice(process.argv.indexOf('--shot') + 1).filter((x) => x !== '--ansi'), [w, h] = size.split('x').map(Number), ansi = process.argv.includes('--ansi');
  Object.assign(app.S, { room, still: true }, JSON.parse(json ?? '{}')); app.render(w, h, 1); const g = app.render(w, h, 1), c = (n, v) => `\x1b[${n};2;${v >> 16};${(v >> 8) & 255};${v & 255}m`;
  for (let y = 0; y < h; y++) { let s = ''; for (let x = 0; x < w; x++) { const i = y * w + x; s += ansi ? c(38, g.fg[i]) + c(48, g.bg[i]) + g.ch[i] : g.ch[i]; } console.log(ansi ? `${s}\x1b[0m` : s.trimEnd()); }
  process.exit(0);
}
if (process.argv.includes('--faces')) {
  const { Grid, CREW, SHAPES, face, setFaces } = await import('./draw.mjs'), all = [], who = { round: 'analyst', dome: 'ring', oval: 'writer', drop: 'librarian', shield: 'monitor' };
  const add = (set, shape, w, mood, up, look = [0, 0]) => { const h = Math.floor(w / 2), g = new Grid(w, h + 1, 0x111114), o = { still: true, look, up }; if (mood) o.mood = mood; face(g, 0, 1, w, h, CREW[who[shape]], 0, o); all.push({ set, shape, w, h, mood: mood ?? 'none', up, look, ch: g.ch.join(''), fg: [...g.fg], bg: [...g.bg] }); };
  for (const set of ['smooth', 'simple']) { setFaces(set); for (const shape of Object.keys(SHAPES)) { for (const w of [5, 6, 8, 10, 12, 14, 16, 18]) add(set, shape, w, null, 0); if (set === 'smooth') { for (const w of [6, 10, 18]) for (const m of ['happy', 'wink', 'wow', 'sleep']) add(set, shape, w, m, 0); add(set, shape, 10, null, 0.5); add(set, shape, 18, null, 0, [1, -1]); } } }
  console.log(JSON.stringify(all)); process.exit(0);
}
if (process.argv.includes('--test')) {
  const wide = /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe6f\uff00-\uff60\u{1f000}-\u{1faff}]/u; let n = 0;
  for (const theme of ['dark', 'light']) for (const [w, h] of [[20, 8], [60, 18], [80, 24], [100, 30], [120, 36], [152, 42], [220, 60]]) for (const room of ['home', 'team', 'code', 'inbox', 'routines', 'library', 'system']) for (const over of [null, 'palette', 'help', 'make']) for (const text of ['', '/', '@', 'long '.repeat(90)]) {
    const a = createApp(); Object.assign(a.S, { theme, room, over, text, cur: text.length, graph: over === null, run: { who: 'analyst', s: 'check', t0: text ? -3 : -30, ok: null }, dive: over ? null : -5 });
    const g = a.render(w, h, 1); n++;
    if (g.ch.length !== w * h || g.ch.some((c) => c === undefined || wide.test(c))) throw Error(`bad cell in ${room} ${w}x${h}`);
  }
  // Safety behaviour the real build must keep.
  const a = createApp(), type = (s) => { for (const c of s) a.key(c); a.key('enter'); }, ok = (c, m) => { if (!c) throw Error(m); };
  a.S.room = 'inbox'; a.render(152, 42, 1); a.key('ctrl+y'); ok(!a.S.done.mail, 'ctrl+y must never send email'); type('/send'); ok(a.S.done.mail, '/send sends the visible email');
  a.S.dive = 1; a.render(152, 42, 30); ok(a.S.dive === null && /answer is no/.test(a.S.toast.s), 'an unanswered Dive card is a deny');
  a.key('h'); a.key('esc'); ok(a.S.text === '' && a.S.room === 'inbox', 'esc clears text before it leaves'); a.key('esc'); ok(a.S.room === 'home', 'second esc goes home');
  a.paste('one\r\ntwo'); ok(a.S.text === 'one\ntwo' && !a.S.run, 'paste never sends');
  const inbox = (w, h) => { const b = createApp(); b.S.room = 'inbox'; b.render(w, h, 1); return b; }, row = (b, s) => { const g = b.S.grid; for (let y = 0; y < g.h; y++) if (g.ch.slice(y * g.w, (y + 1) * g.w).join('').includes(s)) return true; return false; };
  for (const [w, h] of [[60, 18], [80, 24], [84, 24], [100, 30], [152, 42]]) { const b = inbox(w, h); if (w < 84) { b.key('down'); b.key('ctrl+y'); ok(!b.S.done.files && !Object.keys(b.S.done).length, 'nothing is approved from a list that hides the card'); b.key('up'); b.key('enter'); b.render(w, h, 2); } ok(row(b, 'Keep draft'), `the decision row is visible at ${w}x${h}`); }
  const p = inbox(152, 42); p.paste('/send'); p.key('enter'); ok(!p.S.done.mail, 'a pasted /send never sends'); p.key('/'); p.key('s'); p.key('enter'); p.key('enter'); ok(!p.S.done.mail, 'completion never sends');
  const c = createApp(); c.S.room = 'team'; c.S.run = { who: 'analyst', s: 'x', t0: -30, ok: null }; c.render(152, 42, 1); c.S.scroll = 9; c.key('ctrl+y'); ok(c.S.run.ok === null, 'a card scrolled out of view cannot be approved'); c.key('ctrl+y'); ok(c.S.run.ok === true, 'and can once it is back');
  const d = createApp(); d.S.room = 'team'; d.render(152, 42, 1); d.key('h'); d.key('alt+3'); ok(d.S.text === '', 'a draft stays with its thread'); d.key('alt+1'); ok(d.S.text === 'h', 'and is still there'); d.key('alt+6'); d.key('q'); ok(d.S.over === 'palette' && d.S.text === '', 'typing is never invisible');
  const e = createApp(); e.render(152, 42, 1); const hit = e.S.grid.hits.find((h) => h.h === 9); e.click(hit.x + 2, hit.y + 2); ok(e.S.poke?.id === e.S.who && e.S.room === 'home', 'clicking a coworker gets a reaction and stays on Home');
  e.render(152, 42, 2); e.key('down'); e.key('enter'); ok(e.S.room === 'inbox' && !Object.keys(e.S.done).length, 'Home opens a question, it never answers it');
  const f = createApp(); f.S.room = 'team'; f.S.run = { who: 'analyst', s: 'x', t0: 0, ok: null }; f.render(152, 42, 3); for (const c of 'only nights') f.key(c); f.key('enter'); ok(f.S.run.t0 === 0 && f.S.run.add[0] === 'only nights', 'writing to someone who is working steers the same job');
  console.log(`ok: ${n} frames, safety and input rules hold`); process.exit(0);
}
if (!out.isTTY || !process.stdin.isTTY) { console.error('Run this in an interactive terminal.'); process.exit(2); }

let prev = null, mouse = null;
const rgb = (c) => `${c >> 16};${(c >> 8) & 255};${c & 255}`;
function draw() {
  const W = out.columns, H = out.rows, g = app.render(W, H, now());
  if (app.S.quit) return quit();
  let s = '', F = -1, B = -1, A = -1; const full = !prev || prev.w !== W || prev.h !== H;
  if (full) s += '\x1b[2J';
  for (let y = 0; y < H; y++) { let at = -1; for (let x = 0; x < W; x++) {
    const i = y * W + x; if (!full && prev.ch[i] === g.ch[i] && prev.fg[i] === g.fg[i] && prev.bg[i] === g.bg[i] && prev.at[i] === g.at[i]) continue;
    if (at !== x) s += `\x1b[${y + 1};${x + 1}H`;
    if (g.at[i] !== A) { A = g.at[i]; s += `\x1b[0${A & 1 ? ';1' : ''}${A & 2 ? ';3' : ''}${A & 4 ? ';4' : ''}m`; F = B = -1; }
    if (g.fg[i] !== F) { F = g.fg[i]; s += `\x1b[38;2;${rgb(F)}m`; } if (g.bg[i] !== B) { B = g.bg[i]; s += `\x1b[48;2;${rgb(B)}m`; }
    s += g.ch[i]; at = x + 1;
  } }
  if (mouse !== app.S.mouse) { mouse = app.S.mouse; s += mouse ? '\x1b[?1000h\x1b[?1006h' : '\x1b[?1000l\x1b[?1006l'; }
  if (s) out.write(`\x1b[?2026h${s}\x1b[?2026l`); // synchronised update: no tearing where the terminal supports it
  prev = g;
}
let over = false;
function quit() { if (over) return; over = true; out.write('\x1b[0m\x1b[?1000l\x1b[?1006l\x1b[?2004l\x1b[?25h\x1b[?1049l'); process.exit(0); }
const NAMES = { '\r': 'enter', '\n': 'ctrl+j', '\t': 'tab', '\x7f': 'backspace', '\b': 'ctrl+backspace', '\x1b[Z': 'shift+tab', '\x1b\r': 'alt+enter', '\x1b[A': 'up', '\x1b[B': 'down', '\x1b[C': 'right', '\x1b[D': 'left', '\x1b[H': 'home', '\x1b[F': 'end', '\x1b[1~': 'home', '\x1b[4~': 'end', '\x1b[3~': 'delete', '\x1b[5~': 'pgup', '\x1b[6~': 'pgdn', '\x1b[1;5A': 'ctrl+up', '\x1b[1;5B': 'ctrl+down', '\x1b[1;5C': 'ctrl+right', '\x1b[1;5D': 'ctrl+left', '\x1bOQ': 'f2', '\x1bOR': 'f3', '\x1bOS': 'f4', '\x1b[12~': 'f2', '\x1b[13~': 'f3', '\x1b[14~': 'f4', '\x1b[[B': 'f2', '\x1b[[C': 'f3', '\x1b[[D': 'f4' };
let buf = '', timer;
function feed(flush) {
  while (buf) {
    let m;
    if (buf.startsWith('\x1b[200~')) { const e = buf.indexOf('\x1b[201~'); if (e < 0) return; app.paste(buf.slice(6, e)); buf = buf.slice(e + 6); continue; }
    if ((m = buf.match(/^\x1b\[<(\d+);(\d+);(\d+)([Mm])/))) { const b = +m[1]; if (b === 64 || b === 65) app.wheel(b === 64 ? -1 : 1); else if (b === 0 && m[4] === 'M') app.click(m[2] - 1, m[3] - 1); buf = buf.slice(m[0].length); continue; }
    if (buf[0] === '\x1b') {
      if ((m = buf.match(/^\x1b(\[\[[A-E]|\[[\d;?]*[A-Za-z~]|O[A-Z])/))) { if (NAMES[m[0]]) app.key(NAMES[m[0]]); buf = buf.slice(m[0].length); continue; }
      if (/^\x1b(\[[<\d;?[]*|O)?$/.test(buf) && !flush) { clearTimeout(timer); timer = setTimeout(() => { feed(true); }, buf.length > 1 ? 200 : 30); return; }
      if (buf.length > 1 && !/^\x1b[\[O]/.test(buf)) { app.key(buf[1] === '\r' ? 'alt+enter' : `alt+${buf[1]}`); buf = buf.slice(2); continue; }
      if (buf.length === 1) app.key('esc'); buf = ''; continue; // a severed mouse sequence is dropped, never typed
    }
    const c = String.fromCodePoint(buf.codePointAt(0)); buf = buf.slice(c.length); const n = c.charCodeAt(0);
    app.key(NAMES[c] ?? (n === 0 ? 'ctrl+`' : n === 28 ? 'ctrl+\\' : n < 27 ? `ctrl+${String.fromCharCode(n + 96)}` : c));
  }
  if (!over) draw();
}
process.on('uncaughtException', (e) => { try { out.write('\x1b[0m\x1b[?1000l\x1b[?1006l\x1b[?2004l\x1b[?25h\x1b[?1049l'); } finally { console.error(e); process.exit(1); } });
process.on('SIGTERM', quit);
out.write('\x1b[?1049h\x1b[?25l\x1b[?2004h');
process.stdin.setRawMode(true); process.stdin.setEncoding('utf8'); process.stdin.on('data', (d) => { clearTimeout(timer); buf += d; feed(); });
out.on('resize', () => { prev = null; draw(); });
setInterval(draw, 40); draw();
