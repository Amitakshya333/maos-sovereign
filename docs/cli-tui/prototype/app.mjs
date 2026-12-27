// MAOS Sovereign TUI blueprint: state, layout, input. Pure; the host calls render(w,h,t) and key()/click()/wheel().
import { Grid, T, setTheme, mix, cut, len, para, marks, wrap, doc, meter, shimmer, spin, CREW, SHAPES, face, braille } from './draw.mjs';
import * as D from './data.mjs';

const ROOMS = [['team', 'Team'], ['code', 'Code'], ['inbox', 'Inbox'], ['routines', 'Routines'], ['library', 'Library'], ['system', 'System']];
const TABS = { inbox: ['Queue', 'Mail', 'Contacts'], library: ['Vault', 'Files', 'Evidence', 'Memory'], system: ['Overview', 'Models', 'Activity', 'Settings'], routines: ['Week', 'List'] };
const IDS = Object.keys(CREW);
const SLASH = { team: [['/new', 'Start a new thread'], ['/steer', 'Change direction while it works'], ['/undo', 'Undo the last change'], ['/model', 'Pick a model'], ['/dry on', 'Show what would happen, change nothing']], code: [['/new', 'Start a clean session'], ['/run', 'Run a command here'], ['/test', 'Run the tests'], ['/explain', 'Explain the open file'], ['/fix', 'Fix the current problems'], ['/clear', 'Clear the message']], inbox: [['/send', 'Send the email you are looking at'], ['/undo', 'Undo the last change']] };

export function createApp() {
  const S = { room: 'home', who: 'analyst', tab: { inbox: 'Queue', library: 'Vault', system: 'Overview', routines: 'Week' }, sel: {}, text: '', cur: 0, pop: 0, panel: true, side: true, theme: 'dark', over: null, q: '', os: 0, scroll: 0, run: null, toast: null, done: {}, graph: false, graphT: 0, now: 0, quit: false, hist: [], hi: -1, mouse: true, dive: null, make: { name: '', shape: 0, k: 0 }, grid: null, expand: false, codeAsk: true, open: false, pasted: false, poke: null, gaze: null, woke: 0, woke0: -9, size: {}, hs: -1, model: 'Auto · Qwen 14B', pal: null, still: false };
  const threads = structuredClone(D.THREADS), drafts = {}; let after = [];
  const say = (s, tone = 'ok') => { S.toast = { s, tone, t: S.now }; };
  const place = () => (S.room === 'team' ? `team ${S.who}` : `${S.room} ${S.tab[S.room] ?? ''}`);
  // A draft stays where it was typed: half a message to Analyst never turns up in the Inbox.
  const go = (room, tab, who = S.who) => { drafts[place()] = S.text; S.room = room; S.who = who; S.over = null; S.scroll = 0; S.open = false; S.hs = -1; if (tab) S.tab[room] = tab; S.text = drafts[place()] ?? ''; S.cur = len(S.text); S.pasted = !!S.text; };
  const talk = (who) => go('team', null, who);
  const narrow = () => (S.grid?.w ?? 152) < 84;
  const hidden = () => !!lists() && narrow() && !S.open; // one pane: the list is showing, the card is not
  const canType = () => ['home', 'team', 'code'].includes(S.room) || (['Queue', 'Vault'].includes(S.tab[S.room]) && !hidden());
  const age = () => (S.run ? S.now - S.run.t0 : 0);
  const runDone = () => S.run && age() > 14;
  const lists = () => ({ inbox: D.INBOX, library: D.LIBRARY, system: D.SYSTEM })[S.room]?.[S.tab[S.room]];
  const flat = () => (lists() ?? []).flatMap((g) => g.items).filter((i) => !S.done[i.id]);
  const picked = () => { const f = flat(); return f[Math.min(S.sel[S.room + S.tab[S.room]] ?? 0, f.length - 1)]; };
  const pick = (n) => { S.scroll = 0; S.sel[S.room + S.tab[S.room]] = Math.max(0, Math.min(flat().length - 1, n)); };
  const waiting = () => D.INBOX.Queue[0].items.filter((i) => !S.done[i.id]).length;

  function settle() {
    const r = S.run; if (!r) return;
    threads[r.who].items.push({ k: 'me', s: r.s }, ...(r.add ?? []).map((s) => ({ k: 'me', s })), { k: 'bot', who: 'librarian', note: 'joined to find the SOP limits', s: D.RUN_JOIN, files: ['SOP-P12.pdf'] }, { k: 'bot', who: r.who, at: 'now', s: D.RUN_ANSWER, files: ['inspection_log.xlsx', 'SOP-P12.pdf'], steps: '5 steps · 14s' });
    S.run = null;
  }
  function send() {
    const s = S.text.trim(); if (!s) return;
    S.hist.push(s); S.hi = -1; S.text = ''; S.cur = 0; S.scroll = 0;
    if (s === '/send') { const it = S.room === 'inbox' && S.tab.inbox === 'Queue' && !hidden() && picked(); if (it?.strict && S.pasted) say('Pasting cannot send an email. Type /send yourself.', 'warn'); else if (it?.strict) { S.done[it.id] = 1; S.open = false; say('Sent to Priya Nair. Recorded in Activity.'); } else say('There is no email open to send.', 'warn'); return; }
    if (s === '/undo') return say('Undone. 14 files are back in Downloads.');
    if (s === '/new') { if (S.room === 'team') { settle(); threads[S.who].items = []; } return; }
    if (S.room === 'code') { S.codeAsk = true; return say('In the real thing the code agent takes this. The demo keeps its script.', 'info'); }
    if (S.room === 'inbox' && picked()?.id === 'q') { S.done.q = 1; return say('Analyst has your answer and is back to work.'); }
    const at = s.match(/^@(\w+)\s*/); const who = at && IDS.find((i) => i.startsWith(at[1].toLowerCase()));
    if (s === '/model') { S.over = 'palette'; S.pal = 'model'; S.q = ''; S.os = 0; return; }
    if (S.run && !runDone() && S.room === 'team' && S.who === S.run.who && !who) { (S.run.add ??= []).push(s); return say(`${CREW[S.who].name} has it and is adjusting.`); } // steering, not a new job
    settle(); if (who) S.who = who; else if (!['team', 'home'].includes(S.room)) S.who = 'ring';
    S.run = { who: S.who, s: who ? s.slice(at[0].length) || s : s, t0: S.now, ok: null }; go('team');
  }
  function decide(yes) {
    if (S.dive) { if (S.now - S.dive > 3.6) { // a card that has only just appeared cannot catch a key meant for something else
      S.dive = null; S.over = null; say(yes ? 'Allowed once. Dive is carrying on.' : 'Denied. Dive stopped before the click.', yes ? 'ok' : 'warn'); } return; }
    if (S.room === 'team' && S.run?.who === S.who && runDone() && S.run.ok === null) { if (S.scroll > 2) { S.scroll = 0; return say('Here is what it is asking. Decide again.', 'info'); } S.run.ok = yes; return say(yes ? 'Saved Vibration_Memo.docx to the Library.' : 'Not saved. The draft stays in this chat.', yes ? 'ok' : 'warn'); }
    if (S.room === 'code' && S.codeAsk) { S.codeAsk = false; return say(yes ? 'Change kept. Tests are green.' : 'Change undone. budget.rs is back as it was.', yes ? 'ok' : 'warn'); }
    if (S.room === 'inbox' && S.tab.inbox === 'Queue') { const it = picked(); if (!it || it.live || it.ok) return; if (hidden()) return say('Open it first. Enter shows what it is asking.', 'info'); if (it.strict && yes) return say('Email leaves this device. Type /send to confirm.', 'warn'); S.done[it.id] = 1; S.open = false; return say(yes ? 'Allowed. Ring is moving the files.' : it.strict ? 'Kept as a draft.' : 'Denied. Nothing was changed.', yes ? 'ok' : 'warn'); }
    say('Nothing here is waiting for you.', 'info');
  }

  // ── Pieces ─────────────────────────────────────────────────────────────────────────────────────────────
  function button(g, x, y, label, key, act, kind) {
    const bg = kind === 'main' ? T.bubble : T.hover, w = len(label) + len(key) + 5;
    g.fill(x, y, w, 1, bg); g.put(x + 2, y, label, kind === 'main' ? T.bubbleInk : T.text, { b: 1 });
    g.put(x + 3 + len(label), y, key, kind === 'main' ? mix(T.bubble, T.bubbleInk, 0.75) : T.muted); g.hit(x, y, w, 1, act); return x + w + 1;
  }
  function chips(g, x, y, w, items, act) { for (const s of items) { if (x + len(s) + 2 > w) break; g.put(x, y, ` ${s} `, T.text2, { bg: T.raised }); g.hit(x, y, len(s) + 2, 1, () => act?.(s)); x += len(s) + 3; } }
  function tabs(g, x, y, room) { for (const n of TABS[room]) { const on = S.tab[room] === n; g.put(x, y, n, on ? T.text : T.muted, { b: on }); if (on) g.put(x, y + 1, '▔'.repeat(len(n)), T.accent); g.hit(x, y, len(n) + 2, 2, () => go(room, n)); x += len(n) + 3; } return x; }

  const popItems = () => {
    const at = S.text.match(/(?:^|\s)@(\w*)$/);
    if (at) return IDS.filter((i) => CREW[i].name.toLowerCase().startsWith(at[1].toLowerCase())).map((i) => ({ who: i, a: CREW[i].name, b: CREW[i].role })).concat(D.FILES.filter((f) => f.toLowerCase().startsWith(at[1].toLowerCase())).map((f) => ({ a: f, b: 'File' }))).slice(0, 8).map((p) => ({ ...p, put: S.text.replace(/@\w*$/, () => `@${p.a} `) }));
    if (/^\/\S*$/.test(S.text)) return (SLASH[S.room] ?? SLASH.team).filter(([c]) => c.startsWith(S.text) && c !== S.text).map(([a, b]) => ({ a, b, put: a === '/send' ? S.text : a }));
    return [];
  };
  const inputLines = (w) => { const out = []; let n = 0; for (const raw of S.text.split('\n')) { const c = [...raw]; do { out.push({ s: c.splice(0, w).join(''), n }); n += len(out.at(-1).s); } while (c.length); n++; } return out; };
  // Returns the top row so callers know how much room is left above it.
  function composer(g, x, bottom, w, who, hint, meta, t) {
    const iw = w - 6, lines = inputLines(iw), show = lines.slice(-6), air = g.h >= 28 ? 1 : 0, h = show.length + 3 + air, y = bottom - h + 1, k = who ? CREW[who].k : T.accent;
    g.soft(x, y, w, h, T.raised);
    g.put(x, y, '▖', k); for (let j = 1; j < h - 1; j++) g.put(x, y + j, '▌', k); g.put(x, y + h - 1, '▘', k);
    if (!S.text) { g.put(x + 3, y + 1, ' ', T.canvas, { bg: k }); g.put(x + 5, y + 1, cut(hint, iw - 3), T.muted); }
    show.forEach((l, j) => {
      if (S.text) g.put(x + 3, y + 1 + j, l.s, T.text);
      const c = S.cur - l.n; if (S.text && c >= 0 && c <= len(l.s) && (c < len(l.s) || j === show.length - 1 || show[j + 1].n > S.cur)) g.put(x + 3 + c, y + 1 + j, [...l.s][c] ?? ' ', T.canvas, { bg: k });
    });
    let cx = x + 3; const my = y + h - 2;
    if (who) { cx = g.put(cx, my, CREW[who].name, k, { b: 1 }) + 2; }
    g.put(cx, my, cut(meta, w - (cx - x) - 16), T.muted);
    const working = S.run && !runDone() && S.room === 'team', r = working ? 'ctrl x stop' : S.text ? 'enter send' : ''; g.put(x + w - len(r) - 3, my, r, T.muted);
    g.hit(x, y, w, h, () => {}); if (meta === S.model) g.hit(cx, my, len(meta), 1, () => { S.over = 'palette'; S.pal = 'model'; S.q = ''; S.os = 0; });
    const pop = popItems();
    if (pop.length) after.push(() => {
      S.pop = Math.min(S.pop, pop.length - 1); const ph = pop.length + 2, py = y - ph;
      g.soft(x, py, Math.min(w, 66), ph, T.hover);
      pop.forEach((p, i) => { const on = i === S.pop, bg = on ? T.bubble : T.hover, W = Math.min(w, 66); g.fill(x, py + 1 + i, W, 1, bg); if (p.who) g.put(x + 2, py + 1 + i, '●', CREW[p.who].k); g.put(x + 4, py + 1 + i, p.a, on ? T.bubbleInk : T.text, { b: 1 }); g.put(x + Math.max(16, len(p.a) + 6), py + 1 + i, cut(p.b, W - 8 - Math.max(10, len(p.a))), on ? T.bubbleInk : T.muted); g.hit(x, py + 1 + i, W, 1, () => { S.text = p.put; S.cur = len(S.text); }); });
    });
    return y;
  }

  function topbar(g, t) {
    const W = g.w; g.fill(0, 0, W, 1, T.side);
    g.put(2, 0, '◉', T.accentText); g.put(4, 0, 'maos', S.room === 'home' ? T.text : T.text2, { b: 1 }); g.hit(0, 0, 9, 1, () => go('home'));
    let x = 11;
    if (W >= 90) for (const [id, n] of ROOMS) {
      const on = S.room === id, badge = id === 'inbox' && waiting() ? ` ${waiting()}` : '';
      if (on) g.fill(x, 0, len(n + badge) + 2, 1, T.canvas);
      g.put(x + 1, 0, n, on ? T.text : T.muted, { b: on }); if (badge) g.put(x + 1 + len(n), 0, badge, T.warn, { b: 1 });
      g.hit(x, 0, len(n + badge) + 2, 1, () => go(id)); x += len(n + badge) + 3;
    } else { x = g.put(x, 0, ROOMS.find((r) => r[0] === S.room)?.[1] ?? 'Home', T.text, { b: 1 }) + 2; if (waiting()) x = g.put(x, 0, `${waiting()} need you`, T.warn) + 2; }
    // Right: what makes MAOS different, always in words.
    const trust = W >= 128 ? 'on this device · 0 external · audited' : W >= 64 ? '0 external' : '';
    let r = W - len(trust) - 2; g.put(r, 0, trust, T.muted); if (trust) g.put(r - 2, 0, '●', T.ok); r -= 4;
    if (W >= 140) { r -= 17; meter(g, r, 0, 6, 0.71, T.text2); g.put(r + 7, 0, '5.7/8 GB', T.muted); }
    // The island: one place that speaks. It shows a result, or work happening somewhere you are not looking.
    let s = null, col = T.text2, sp = false;
    if (S.toast && t - S.toast.t < 3.2) { s = S.toast.s; col = { ok: T.ok, warn: T.warn, info: T.info }[S.toast.tone]; }
    else if (S.run && (S.room !== 'team' || S.who !== S.run.who)) { const d = runDone(); if (!d || S.run.ok === null) { s = d ? `${CREW[S.run.who].name} needs you` : `${CREW[S.run.who].name} is working`; sp = !d; col = d ? T.warn : T.text2; } }
    if (s) {
      const room = r - x - 3; const wide = room >= len(s) + 6; const y = wide ? 0 : 1, iw = Math.min(len(s) + 6, W - 4), ix = wide ? x + Math.floor((room - len(s) - 6) / 2) + 1 : Math.floor((W - iw) / 2);
      g.fill(ix, y, iw, 1, T.hover); g.put(ix + 2, y, sp ? spin(t) : '●', col); g.put(ix + 4, y, cut(s, iw - 5), T.text); g.hit(ix, y, iw, 1, () => S.run && talk(S.run.who));
    }
  }
  function hints(g, list) {
    const y = g.h - 1; let x = 2; g.put(g.w - 8, y, '?', T.text2, { b: 1 }); g.put(g.w - 6, y, 'keys', T.muted); g.hit(g.w - 9, y, 9, 1, () => { S.over = 'help'; });
    for (const [k, l] of list) { if (x + len(k) + len(l) + 4 > g.w - 10) break; x = g.put(x, y, k, T.text2) + 1; x = g.put(x, y, l, T.muted) + 3; }
  }

  // ── Mascots ────────────────────────────────────────────────────────────────────────────────────────────
  // Click one and it answers. Click anywhere and they look. Leave them alone and they doze off. Clicks only:
  // following the pointer needs hover tracking, and that breaks selecting and copying text.
  const NAP = 45;
  const poke = (id) => { const p = S.poke; S.poke = { id, t: S.now, n: p && p.id === id && S.now - p.t < 1.5 ? p.n + 1 : 1 }; };
  const quip = () => (S.poke && S.now - S.poke.t < 2.4 ? (S.poke.n >= 4 ? 'All right, all right. What do you need?' : D.QUIPS[S.poke.id][(S.poke.n - 1) % 3]) : null);
  const asleep = () => S.now - S.woke > NAP && !S.text && !S.run;
  function mascot(g, x, y, w, h, id, t, o = {}, act) {
    const p = S.poke?.id === id ? t - S.poke.t : 9, n = S.poke?.n ?? 0, gz = S.gaze && t - S.gaze.t < 1.8 ? S.gaze : null, busy = busyWith(id);
    if (gz) o.look = [Math.max(-1, Math.min(1, (gz.x - x - w / 2) / 16)), Math.max(-1, Math.min(1, (gz.y - y - h / 2) / 7))]; else if (busy && !o.look) o.look = [Math.sin(t * 2.4), 0.6];
    if (asleep() && !busy) { o.mood = 'sleep'; if (Math.floor(t + x) % 3) g.put(x + w - 1, y + (Math.floor(t + x) % 3) - 1, 'z', T.muted); }
    else if (t - S.woke0 < 0.5) o.mood = 'wow';
    if (p < 2) { if (n >= 4) o.look = p < 1.2 ? [Math.cos(p * 11), Math.sin(p * 11)] : [0, 0]; else o.mood = ['happy', 'wink', 'wow'][(n - 1) % 3]; if (!S.still) { if (p < 0.36) o.up = Math.sin((p / 0.36) * Math.PI) * 0.95; } }
    face(g, x, y, w, h, id, t, o); g.hit(x, y, w, h, () => { act?.(); poke(id); });
  }
  const busyWith = (id) => (S.run?.who === id && !runDone()) || flatQ().some((i) => i.who === id && i.live);

  // ── Home ───────────────────────────────────────────────────────────────────────────────────────────────
  const desk = () => [...flatQ().filter((i) => !i.ok).slice(0, 4).map((i) => ({ who: i.who, s: i.t, r: i.r, live: i.live, ask: !i.live, open: () => { go('inbox', 'Queue'); pick(flat().findIndex((z) => z.id === i.id)); S.open = true; } })),
    ...D.AWAY.map(([who, s, r, room, tab]) => ({ who, s, r, away: 1, open: () => (room === 'team' ? talk(who) : go(room, tab)) }))];
  function home(g, t) {
    const { w: W, h: H } = g, n = IDS.length, at = IDS.indexOf(S.who), top = W >= 116 && H >= 36 ? 18 : W >= 84 && H >= 28 ? 14 : 10, rest = top === 18 ? 10 : top === 14 ? 8 : 6, gap = top === 18 ? 5 : W >= 76 ? 3 : 2;
    // The line-up: whoever you pick steps forward. Everyone stands on the same floor.
    IDS.forEach((id) => { const to = S.who === id ? top : rest, now = S.size[id] ?? to; S.size[id] = S.still || Math.abs(to - now) < 0.6 ? to : now + (to - now) * 0.34; });
    const size = IDS.map((id) => Math.round(S.size[id] / 2) * 2), tw = size.reduce((a, b) => a + b, 0) + (n - 1) * gap, fh = top / 2, cw = Math.min(top === 18 ? 124 : 96, W - 6), cx = Math.floor((W - cw) / 2), two = cw >= 104;
    const items = desk(), left = items.filter((i) => !i.away), right = items.filter((i) => i.away), L = Math.min(6, inputLines(Math.min(88, cw) - 6).length) + (H >= 28 ? 1 : 0), listH = H >= 22 ? Math.max(left.length, two ? right.length : 0, 1) + 2 : 0, day = H >= 38, block = fh + 3 + L + 3 + 1 + listH + (day ? 6 : 0);
    let y = Math.max(3, Math.floor((H - block) / 2)); let x = Math.floor((W - tw) / 2);
    const floor = y + fh; IDS.forEach((id, i) => {
      const w = size[i], h = w / 2, on = S.who === id, ask = left.some((q) => q.who === id && q.ask), busy = busyWith(id);
      mascot(g, x, floor - h, w, h, id, t, { look: S.text ? [Math.sign(at - i) * 0.6, 1] : undefined, fade: on ? 0 : 0.12 }, () => { S.who = id; });
      const nm = rest < 8 && !on ? '' : CREW[id].name, nx = x + Math.floor((w - len(nm)) / 2); g.put(nx, floor, nm, on ? CREW[id].k : T.muted, { b: on }); const dot = nm ? nx + len(nm) + 1 : nx; if (ask) g.put(dot, floor, '●', T.warn); else if (busy) g.put(dot, floor, spin(t), T.accentText);
      x += w + gap;
    });
    const said = quip(), line = said ?? CREW[S.who].role; g.put(Math.floor((W - len(line)) / 2), floor + 1, line, said ? T.text : T.muted); y = floor + (H >= 28 ? 4 : 3);
    const bw = Math.min(88, cw), hr = new Date().getHours(); composer(g, Math.floor((W - bw) / 2), y + 1 + L, bw, S.who, 'Hand it off. Come back to an answer.', S.model, t); y += L + 4;
    if (listH) {
      const lw = two ? Math.floor(cw * 0.54) : cw, rx = cx + lw + 4, c = waiting(), hi = `Good ${hr < 12 ? 'morning' : hr < 18 ? 'afternoon' : 'evening'}.`;
      g.put(cx + 2, y, hi, T.text, { b: 1 }); g.put(cx + 3 + len(hi), y, c ? `${['', 'One thing needs', 'Two things need', 'Three things need'][c]} you.` : 'Nothing needs you.', T.muted); if (two) g.put(rx + 2, y, 'While you were away', T.muted);
      const row = (it, X, Y, w) => { const i = items.indexOf(it), on = S.hs === i; if (on) g.fill(X, Y, w, 1, T.raised); g.put(X + 2, Y, it.ask ? '●' : it.live ? spin(t) : '✓', it.ask ? T.warn : it.live ? T.accentText : T.ok); g.put(X + 4, Y, CREW[it.who].name, CREW[it.who].k); g.put(X + 15, Y, cut(it.s, w - 19 - len(it.r)), on ? T.text : T.text2, { b: on }); g.put(X + w - 2 - len(it.r), Y, it.r, T.muted); g.hit(X, Y, w, 1, () => it.open()); };
      left.forEach((it, i) => row(it, cx, y + 2 + i, lw)); if (two) right.forEach((it, i) => row(it, rx, y + 2 + i, cw - lw - 4)); y += listH + 2;
    }
    if (day) { // the day as one line: what ran, what is next
      const a = 8, b = 18, X = cx + 2, w = cw - 4, px = (h) => X + Math.round(((h - a) / (b - a)) * (w - 1)), d = new Date(), now = d.getHours() + d.getMinutes() / 60, np = now <= a ? X : now >= b ? X + w : px(now);
      g.put(X, y, '─'.repeat(w), T.line); g.put(X, y, '─'.repeat(np - X), T.faint); if (now > a && now < b) { g.put(np, y, '┃', T.accentText); g.put(Math.min(np - 1, X + w - 3), y - 1, 'now', T.accentText); }
      for (const [h, who, s] of D.TODAY) { const p = px(h), done = now > h; g.put(p, y, '●', done ? T.faint : CREW[who].k); g.put(p, y + 1, `${String(Math.floor(h)).padStart(2, '0')}:${h % 1 ? '30' : '00'}`, T.muted); g.put(p, y + 2, s, done ? T.muted : T.text2); g.hit(p, y, len(s), 3, () => go('routines', 'Week')); }
    }
    hints(g, S.hs >= 0 ? [['↑↓', 'move'], ['enter', 'open'], ['esc', 'back to writing']] : [['← →', 'choose who'], ['enter', 'hand off'], ...(listH ? [['↓', 'what needs you']] : []), ['tab', 'next room'], ['ctrl k', 'anything']]);
  }
  const flatQ = () => D.INBOX.Queue.flatMap((g) => g.items).filter((i) => !S.done[i.id]);

  // ── Team ───────────────────────────────────────────────────────────────────────────────────────────────
  function roster(g, w, t) {
    const H = g.h, B = H >= 32 ? 3 : 2, P = B + 1, nx = B + 6; g.fill(0, 1, w, H - 2, T.side); const slim = w < 20;
    IDS.forEach((id, i) => {
      const y = 3 + i * P, on = S.who === id, m = CREW[id], work = S.run?.who === id && !runDone(), ask = S.run?.who === id && runDone() && S.run.ok === null;
      if (y + 2 >= H - 2) return;
      if (on) g.soft(1, y - 1, w - 2, B + 2, T.raised);
      face(g, 2, y, B + 3, B, id, t, { look: work ? [Math.sin(t * 3), 1] : S.text && on ? [0, 1] : undefined });
      if (ask) g.put(B + 4, y, '●', T.warn);
      if (!slim) {
        g.put(nx, y, m.name, on ? T.text : T.text2, { b: 1 }); const [at, last] = D.LAST[id];
        if (work) g.put(w - 4, y, spin(t), T.accentText); else g.put(w - 3 - len(at), y, at, T.muted);
        const line = work ? 'Working on it' : ask ? 'Needs you' : last; if (work) shimmer(g, nx, y + 1, line, t); else g.put(nx, y + 1, cut(line, w - nx - 3), ask ? T.warn : T.muted);
      }
      g.hit(0, y - 1, w, P, () => talk(id));
    });
    const y = 3 + IDS.length * P; if (!slim && y + 1 < H - 2) { g.put(4, y, '+', T.accentText); g.put(nx, y, 'New coworker', T.muted); g.hit(0, y, w, 1, () => { S.over = 'make'; }); }
  }
  function message(g, y, w, m, t, reveal) {
    if (m.k === 'date') { g.put(Math.floor((w - len(m.s)) / 2), y, m.s, T.muted); return y + 2; }
    if (m.k === 'me') {
      const cells = marks(m.s); let max = Math.min(w - 12, 62); const ly = wrap(cells, max).length; while (max > 12 && wrap(cells, max - 1).length === ly) max--; // balanced lines, no orphan word
      const tw = ly > 1 ? max : len(m.s), x = w - tw - 5;
      g.soft(x, y, tw + 4, ly + 2, T.bubble); para(g, x + 2, y + 1, max, m.s, T.bubbleInk); return y + ly + 3;
    }
    const k = CREW[m.who]; face(g, 0, y, 6, 3, m.who, t, {}); g.put(8, y, k.name, k.k, { b: 1 }); g.put(10 + len(k.name), y, m.note ?? m.at ?? '', T.muted);
    let e = doc(g, 8, y + 1, Math.min(w - 9, 84), m.s, reveal); if (reveal < len(m.s)) return e + 1;
    if (m.files) { e++; chips(g, 8, e, w, m.files, () => go('library', 'Files')); e++; }
    if (m.steps) { e++; g.put(8, e, S.expand ? '▾' : '▸', T.muted); g.put(10, e, m.steps, T.muted); g.hit(8, e, len(m.steps) + 3, 1, () => { S.expand = !S.expand; }); e++; if (S.expand) for (const s of ['Opened the files you named', 'Matched the categories', 'Recomputed every total']) { g.put(10, e, '✓', T.ok); g.put(12, e++, s, T.text2); } }
    return Math.max(e, y + 3) + 1;
  }
  function live(g, y, w, t) {
    const r = S.run, a = age(); y = message(g, y, w, { k: 'me', s: r.s }, t); if (a < 0.45) return y;
    const k = CREW[r.who], fin = a > 9.6;
    if (!fin) { face(g, 0, y, 6, 3, r.who, t, { look: [Math.sin(t * 2.4), 0.8] }); g.put(8, y, k.name, k.k, { b: 1 }); const now = a < 1 ? 'Working on it' : D.PLAN.find((p) => a < p[1])?.[0] ?? 'Pulling it together'; const e = shimmer(g, 10 + len(k.name), y, now, t); if (a > 5) g.put(e + 1, y, `${Math.floor(a)}s`, T.muted); y++; }
    if (a > 1 && !fin) { const pw = Math.min(w, 78); for (const [s, at, who] of D.PLAN) { const ok = a >= at, cur = !ok && D.PLAN.find((p) => a < p[1])[0] === s; g.put(8, y, ok ? '✓' : cur ? spin(t) : '○', ok ? T.ok : cur ? T.accentText : T.faint); g.put(10, y, cut(s, pw - 27), ok ? T.muted : cur ? T.text : T.text2); const note = who === 'you' ? 'asks you first' : who ? CREW[who].name : ''; if (who) g.put(pw - len(note), y, note, who === 'you' ? T.warn : CREW[who].k); y++; } }
    if (!fin) y = Math.max(y, 3) + 1 + (a <= 1 ? 1 : 0);
    for (const s of r.add ?? []) y = message(g, y, w, { k: 'me', s }, t);
    if (a > 3.2) { y = message(g, y, w, { who: 'librarian', note: 'joined to find the SOP limits', s: D.RUN_JOIN, files: a > 5.6 ? ['SOP-P12.pdf'] : null }, t, (a - 3.8) * 60); }
    if (fin) y = message(g, y, w, { who: r.who, s: D.RUN_ANSWER, files: ['inspection_log.xlsx', 'Vibration_Memo.docx'], steps: '5 steps · 14s' }, t, (a - 9.6) * 75);
    if (runDone()) y = askCard(g, y, w);
    return y;
  }
  function askCard(g, y, w) {
    const ok = S.run.ok, c = ok === null ? T.warn : ok ? T.ok : T.muted, W = Math.min(w - 9, 76);
    if (ok !== null) { g.put(8, y, ok ? '✓' : '–', c); g.put(10, y, ok ? 'Saved Vibration_Memo.docx to the Library' : 'Not saved', T.text2); if (ok) { g.put(52, y, 'Undo', T.accentText, { u: 1 }); g.hit(52, y, 4, 1, () => { S.run.ok = null; }); } return y + 2; }
    g.soft(8, y, W, 6, T.surface); for (let j = 1; j < 5; j++) g.put(8, y + j, '▌', c); g.put(8, y, '▖', c); g.put(8, y + 5, '▘', c);
    g.put(11, y + 1, 'Save the memo to the Library?', T.text, { b: 1 }); g.put(11, y + 2, cut('Vibration_Memo.docx · stays on this device · can be undone', W - 5), T.muted);
    const x = button(g, 11, y + 4, 'Save', 'ctrl y', () => decide(true), 'main'); button(g, x, y + 4, 'Not now', 'ctrl n', () => decide(false)); return y + 7;
  }
  function team(g, t) {
    const { w: W, h: H } = g, lw = !S.side || W < 72 ? 0 : W < 104 ? 9 : 30, rw = S.panel && W >= 130 ? 34 : 0, x = lw + 3, w = Math.min(W - lw - rw - 6, 100), X = x + Math.floor((W - lw - rw - 6 - w) / 2), who = CREW[S.who], th = threads[S.who];
    if (lw) roster(g, lw, t);
    let tx = X; th.tabs.forEach((n, i) => { g.put(tx, 2, n, i ? T.muted : T.text, { b: !i }); if (!i) g.put(tx, 3, '▔'.repeat(len(n)), who.k); tx += len(n) + 3; }); g.put(tx, 2, '+', T.muted); g.hit(tx - 1, 2, 3, 1, () => { settle(); th.items = []; });
    const ct = composer(g, X, H - 2, w, S.who, S.run && !runDone() ? 'Add something, or change direction…' : `Message ${who.name}…  @ brings in someone else`, S.model, t);
    const top = 4, vh = ct - top - 1, page = new Grid(w, 260); let y = 0;
    const mine = S.run?.who === S.who;
    if (!th.items.length && !mine) {
      const fh = Math.min(9, Math.max(3, vh - 9)), fw = fh * 2, fy = Math.max(0, Math.floor((vh - fh - 7) / 2)); mascot(g, X + Math.floor((w - fw) / 2), top + fy, fw, fh, S.who, t, { look: S.text ? [0, 1] : undefined });
      const s = `${who.name} is ready.`; g.put(X + Math.floor((w - len(s)) / 2), top + fy + fh + 1, s, T.text, { b: 1 }); g.put(X + Math.floor((w - len(who.role)) / 2), top + fy + fh + 2, who.role, T.muted);
      (D.STARTERS[S.who] ?? ['Start with a file, a folder or a question']).forEach((q, i) => { const qx = X + Math.floor((w - len(q)) / 2); g.put(qx, top + fy + fh + 4 + i, q, T.text2); g.hit(qx, top + fy + fh + 4 + i, len(q), 1, () => { S.text = q; S.cur = len(q); }); });
    } else {
      for (const m of th.items) y = message(page, y, w, m, t);
      if (mine) y = live(page, y, w, t);
      const max = Math.max(0, y - vh); S.scroll = Math.min(S.scroll, max); const sy = max - S.scroll;
      g.blit(page, sy, X, top, Math.min(vh, y)); scrollbar(g, X + w + 1, top, vh, y, sy);
      if (S.scroll > 2) { const s = ' ↓ latest '; g.put(X + Math.floor((w - 10) / 2), ct - 1, s, T.text, { bg: T.hover }); g.hit(X + Math.floor((w - 10) / 2), ct - 1, 10, 1, () => { S.scroll = 0; }); }
    }
    if (rw) aside(g, W - rw, rw, t);
    hints(g, S.run && runDone() && S.run.ok === null && mine ? [['ctrl y', 'save'], ['ctrl n', 'not now'], ['ctrl ↑↓', 'switch coworker'], ['ctrl k', 'anything']] : [['@', 'bring someone in'], ['/', 'commands'], ['ctrl ↑↓', 'switch coworker'], ['↑↓', 'scroll'], ['F2', 'details'], ['ctrl k', 'anything']]);
  }
  function scrollbar(g, x, y, h, total, off) { if (total <= h) return; const n = Math.max(1, Math.round((h * h) / total)), p = Math.round((off / (total - h)) * (h - n)); for (let j = 0; j < h; j++) g.put(x, y + j, '▐', j >= p && j < p + n ? T.faint : T.line); g.hit(x, y, 1, h, (cx, cy) => { S.scroll = Math.round((total - h) * (1 - (cy - y) / Math.max(1, h - 1))); }); }
  function aside(g, x, w, t) {
    const H = g.h, m = CREW[S.who]; g.fill(x, 1, w, H - 2, T.side); mascot(g, x + 3, 3, 10, 5, S.who, t); g.put(x + 15, 4, m.name, T.text, { b: 1 }); para(g, x + 15, 5, w - 17, quip() ?? m.role, quip() ? T.text2 : T.muted);
    let y = 10; const head = (s) => { g.put(x + 3, y++, s, T.muted); }, row = (a, b, c = T.text2) => { g.put(x + 3, y, cut(a, w - 8 - len(b)), c); g.put(x + w - 3 - len(b), y++, b, T.muted); };
    head('Files here'); (S.run?.who === S.who && age() > 2.2 ? [['inspection_log.xlsx', 'read'], ...(age() > 5.6 ? [['SOP-P12.pdf', 'read']] : []), ...(age() > 9 ? [['Vibration_Memo.docx', S.run.ok ? 'saved' : 'draft']] : [])] : [['Q3_Budget_Notes.csv', 'read'], ['Monthly_Baseline.md', 'read']]).forEach((r) => row(...r)); y++;
    head('Learned here'); [y] = para(g, x + 3, y, w - 6, 'Default baseline is `Monthly_Baseline.md`', T.text2); g.put(x + 3, y++, 'Forget this', T.accentText, { u: 1 }); y++;
    head('Runs on a schedule'); row('Budget variance', 'Wed 10:00'); row('Vendor sweep', 'Thu 14:00'); y++;
    head('Allowed to'); row('Read documents', 'yes'); row('Search the vault', 'yes'); row('Save files', 'asks'); row('Send email', 'types /send'); y++;
    if (y + 3 < H - 2) { head('Memory'); meter(g, x + 3, y, w - 6, 0.08, m.k); y++; g.put(x + 3, y, '199 of 2,400 characters', T.muted); }
  }

  // ── Code ───────────────────────────────────────────────────────────────────────────────────────────────
  const RUST = /(\/\/.*$)|("[^"]*")|\b(pub|fn|let|mut|for|in|if|break|return|impl|use|struct|match)\b|\b([A-Z]\w*|usize|str)\b|\b(\d+)\b|(\w+)(?=\()|([^\w\s]+|\w+|\s+)/g;
  function codeLine(g, x, y, w, s, bg) { let n = 0; for (const m of s.matchAll(RUST)) { const c = m[1] ? T.muted : m[2] ? T.ok : m[3] ? mix(0xb79cf5, T.text, S.theme === 'light' ? 0.35 : 0) : m[4] ? T.warn : m[5] ? T.info : m[6] ? T.accentText : T.text2; for (const ch of m[0]) { if (n < w) g.put(x + n, y, ch, S.theme === 'light' && m[3] ? 0x6a3fb5 : c, { i: !!m[1], bg }); n++; } } }
  function code(g, t) {
    const { w: W, h: H } = g, lw = S.side && W >= 124 ? 26 : 0, aw = W >= 96 ? Math.min(54, Math.floor(W * 0.36)) : W, ex = lw, ew = W - lw - aw, termH = H >= 34 ? 10 : 0;
    if (lw) { g.fill(0, 1, lw, H - 2, T.side); g.put(3, 2, 'maos-sovereign', T.text, { b: 1 }); g.put(3, 3, 'on main · 2 changed', T.muted); D.TREE.forEach(([a, n, d, m], i) => { const y = 5 + i, on = n === 'budget.rs'; if (y >= H - 2) return; if (on) g.fill(1, y, lw - 2, 1, T.raised); g.put(2 + d * 2, y, a, T.faint); g.put(4 + d * 2, y, cut(n, lw - 8 - d * 2), on ? T.text : m ? T.text2 : T.muted, { b: on }); if (m) g.put(lw - 3, y, m, m === 'A' ? T.ok : T.warn); }); }
    if (ew > 20) {
      g.put(ex + 3, 2, 'budget.rs', T.text, { b: 1 }); g.put(ex + 13, 2, '●', T.warn); g.put(ex + 17, 2, 'client.rs', T.muted); g.put(ex + 3, 3, '▔'.repeat(9), T.accent); const st = '+6 −2'; g.put(ex + ew - 9, 2, '+6', T.ok); g.put(ex + ew - 6, 2, '−2', T.bad);
      D.CODE.forEach(([n, k, s], i) => { const y = 4 + i; if (y >= H - 2 - termH) return; const bg = k === '+' ? T.addBg : k === '-' ? T.delBg : T.canvas; g.fill(ex + 1, y, ew - 2, 1, bg); g.put(ex + 2, y, String(n).padStart(4), k === ' ' ? T.faint : T.muted); g.put(ex + 7, y, k === '-' ? '−' : k, k === '+' ? T.ok : T.bad); codeLine(g, ex + 9, y, ew - 11, s, bg); });
      if (termH) { const y = H - 1 - termH; g.fill(ex, y, ew, termH, T.side); let tx = ex + 3; ['Terminal', 'Output', 'Problems'].forEach((n, i) => { g.put(tx, y + 1, n, i ? T.muted : T.text, { b: !i }); tx += len(n) + 3; }); D.TERM.slice(0, termH - 3).forEach(([k, s], i) => { let X = ex + 3; const Y = y + 2 + i; if (k === '$ ') X = g.put(X, Y, '$ ', T.accentText); if (k === 'ok') X = g.put(X, Y, '✓ ', T.ok); g.put(X, Y, cut(s, ew - 6), k === 'sum' ? T.ok : k === '$ ' ? T.text : T.muted, { b: k === 'sum' }); }); }
    }
    const x = W - aw, w = aw - 6; g.fill(x, 1, aw, H - 2, ew > 20 ? T.surface : T.canvas); const X = x + 3;
    const ct = composer(g, X - 1, H - 2, aw - 4, null, 'Ask for a change…  @ adds a file', 'Qwen Coder 7B · 62% context', t);
    let y = 2; g.put(X, y, 'Fit turns to the model window', T.text, { b: 1 }); y += 2;
    const box = new Grid(w, 80, ew > 20 ? T.surface : T.canvas); let b = message(box, 0, w, { k: 'me', s: 'Long chats overflow the window. Fix it and prove it.' }, t);
    b = doc(box, 0, b, w, 'The budget counted bytes, so accented text was undercounted, and nothing stopped at the limit. I count characters and stop **before** a turn that does not fit.') + 1;
    for (const [a, s, r] of [['✓', 'Read 3 files', '0.4s'], ['✓', 'Changed budget.rs', '+6 −2'], ['✓', 'Ran cargo test', '3 passed']]) { box.put(0, b, a, T.ok); box.put(2, b, s, T.text2); box.put(w - len(r), b++, r, T.muted); } b++;
    if (S.codeAsk) { box.put(0, b, '▌', T.warn); box.put(2, b, 'Keep this change?', T.text, { b: 1 }); box.put(0, b + 1, '▌', T.warn); box.put(2, b + 1, cut('1 file · can be undone afterwards', w - 2), T.muted); b += 3; const bx = button(box, 0, b, 'Keep', 'ctrl y', () => decide(true), 'main'); button(box, bx, b, 'Undo', 'ctrl n', () => decide(false)); b += 2; }
    const vh = ct - y - 1, sy = Math.max(0, b - vh); g.blit(box, sy, X, y, Math.min(vh, b));
    hints(g, [['@', 'add a file'], ['/', 'test, fix, explain'], ['ctrl p', 'go to file'], ['ctrl k', 'anything']]);
  }

  // ── List + detail rooms ────────────────────────────────────────────────────────────────────────────────
  function split(g, t) {
    const { w: W, h: H } = g, room = S.room, tab = S.tab[room], one = W < 84, lw = !one ? Math.min(50, Math.floor(W * 0.36)) : S.open ? 0 : W, f = flat(), it = picked();
    g.fill(0, 1, lw, H - 2, lw < W ? T.side : T.canvas); if (lw) tabs(g, 3, 2, room);
    const FB = H >= 32 ? 3 : 2; let y = 5; for (const gr of lw ? lists() : []) {
      const items = gr.items.filter((i) => !S.done[i.id]); if (!items.length && gr.h !== 'Needs you') continue;
      if (y > 5) y++; if (y < H - 3) g.put(3, y, gr.h, T.muted); y += 2; if (!items.length) { if (y < H - 3) g.put(3, y - 1, 'Nothing needs you.', T.text2); y++; continue; }
      for (const i of items) {
        const on = i === it, tall = i.who ? FB : 2, fx = i.who ? FB + 6 : 4; if (y + tall > H - 3) break;
        if (on) g.soft(1, y - 1, lw - 2, tall + 2, T.raised);
        if (i.who) face(g, 2, y, FB + 3, FB, i.who, t, { look: on ? [0.8, 0] : undefined }); if (i.un) g.put(2, y, '●', T.accentText);
        const r = i.r ?? ''; g.put(fx, y, cut(i.t, lw - fx - 4 - len(r)), on ? T.text : T.text2, { b: on || i.un }); g.put(lw - 3 - len(r), y, r, T.muted);
        g.put(fx, y + 1, cut(i.s ?? '', lw - fx - 5), i.tone === 'warn' ? T.warn : T.muted); if (i.live) g.put(lw - 4, y + 1, spin(t), T.accentText); if (i.ok) g.put(lw - 4, y + 1, '✓', T.ok);
        const n = f.indexOf(i); g.hit(0, y - 1, lw, tall + 1, () => { pick(n); if (one) S.open = true; }); y += tall + 1;
      }
    }
    if (lw >= W) { hints(g, [['↑↓', 'move'], ['← →', 'section'], ['enter', 'open'], ['ctrl k', 'anything']]); return; }
    const notes = room === 'library' && tab === 'Vault', rw = notes && W >= 126 ? 32 : 0, x = lw + 5, w = Math.min(W - lw - rw - 10, 84), ask = room === 'inbox' && tab === 'Queue';
    let bottom = H - 2; if (ask || notes) bottom = composer(g, x - 2, H - 2, w + 4, it?.who ?? 'ring', it?.strict ? 'Type /send, or say what to change…' : notes ? 'Ask a coworker about this note…' : `Reply to ${CREW[it?.who ?? 'ring'].name}, or hand off something new…`, notes ? 'reads this note' : S.model, t) - 1;
    if (notes && S.graph) graph(g, lw, 2, W - lw - rw, bottom - 2, t);
    else if (it) {
      const page = new Grid(w, 120), end = doc(page, 0, 0, w, it.d), acts = ask && !it.live && !it.ok, last = bottom - (acts ? 3 : 1), roomy = 10 + end <= last + 1;
      let dy = 3; if (one) { g.put(2, 2, `‹ ${tab}`, T.muted); g.hit(0, 1, 14, 2, () => { S.open = false; }); dy = 4; }
      if (it.who && ask && !roomy) { const k = CREW[it.who], e = g.put(x, dy, k.name, k.k, { b: 1 }) + 2; g.put(e, dy, cut(it.s, x + w - e), it.strict ? T.warn : T.muted); dy += 2; } else if (it.who && ask) { face(g, x, dy, 10, 5, it.who, t, { look: [-0.5, 0.6] }); g.put(x + 13, dy + 1, CREW[it.who].name, CREW[it.who].k, { b: 1 }); g.put(x + 13, dy + 2, it.live ? 'is working on this' : it.ok ? 'finished this' : 'is waiting for you', T.muted); g.put(x + 13, dy + 3, it.s, it.strict ? T.warn : T.muted); dy += 7; }
      const vh = Math.min(end, last - dy + 1); S.scroll = Math.max(0, Math.min(S.scroll, end - vh)); g.blit(page, S.scroll, x, dy, vh); dy += vh;
      if (end > S.scroll + vh) { const s = ` pgdn  ${end - S.scroll - vh} more lines `; g.put(x + w - len(s), dy - 1, s, T.text, { bg: T.hover }); } dy++;
      if (acts) { const bx = it.strict ? button(g, x, dy, 'Send', 'type /send', () => say('Type /send in the box below. A click cannot send an email.', 'info'), 'main') : button(g, x, dy, 'Allow', 'ctrl y', () => decide(true), 'main'); button(g, bx, dy, it.strict ? 'Keep draft' : 'Deny', 'ctrl n', () => decide(false)); }
    }
    if (rw) { const rx = W - rw; g.fill(rx, 1, rw, H - 2, T.side); let ry = 3; g.put(rx + 3, ry++, 'Linked from', T.muted); g.put(rx + 3, ry++, 'Q3 quarterly budget', T.text, { b: 1 }); [ry] = para(g, rx + 3, ry, rw - 6, 'Travel and training flagged 1 item on this day.', T.muted); ry++; g.put(rx + 3, ry++, 'Links to', T.muted); for (const s of ['project-atlas', 'quarterly-budget', 'vendor-onboarding']) g.put(rx + 3, ry++, s, T.accentText); ry++; g.put(rx + 3, ry++, 'Tags', T.muted); chips(g, rx + 3, ry, W - 1, ['daily', 'budget']); ry += 3; g.put(rx + 3, ry++, 'Who can see this', T.muted); g.put(rx + 3, ry, 'Operations, internal', T.text2); }
    hints(g, notes ? [['↑↓', 'move'], ['← →', 'section'], ['ctrl g', S.graph ? 'note' : 'graph'], ['ctrl k', 'anything']] : ask && it && !it.live && !it.ok ? [...(one ? [['esc', 'back']] : [['↑↓', 'move'], ['← →', 'section']]), it.strict ? ['/send', 'let it leave'] : ['ctrl y', 'allow'], ['ctrl n', it.strict ? 'keep the draft' : 'deny'], ['ctrl k', 'anything']] : one ? [['esc', 'back'], ['ctrl k', 'anything']] : [['↑↓', 'move'], ['← →', 'section'], ['ctrl k', 'anything']]);
  }
  function graph(g, x, y, w, h, t) {
    const e = 1 - Math.exp(-(S.now - S.graphT) * 5), P = D.GRAPH.nodes.map(([n, a, b, k], i) => [n, w / 2 + (a - 0.5) * (w - 26) * e + Math.sin(t * 0.5 + i) * 0.5, h / 2 + (b - 0.5) * (h - 3) * e + Math.cos(t * 0.4 + i) * 0.25, k]);
    braille(g, x, y, w, h, D.GRAPH.edges.map(([a, b]) => [P[a][1], P[a][2], P[b][1], P[b][2]]));
    P.forEach(([n, a, b, k], i) => { const X = x + Math.round(a), Y = y + Math.round(b); g.put(X - 1, Y, ' ● ', CREW[k].k); g.put(X + 2, Y, n, i ? T.text2 : T.text, { b: !i }); });
  }

  // ── Routines ───────────────────────────────────────────────────────────────────────────────────────────
  function routines(g, t) {
    const { w: W, h: H } = g, list = S.tab.routines === 'List' || W < 90, lw = list ? W : 42; g.fill(0, 1, lw, H - 2, list ? T.canvas : T.side); tabs(g, 3, 2, 'routines');
    D.ROUTINES.forEach((r, i) => { const y = 6 + i * 4, on = (S.sel.routines ?? 0) === i, W2 = Math.min(lw - 2, 100); if (y + 3 > H - 3) return; if (on) g.soft(1, y - 1, W2, 5, T.raised); face(g, 3, y, 6, 3, r.who, t); g.put(11, y, cut(r.t, W2 - 13), on ? T.text : T.text2, { b: on }); g.put(11, y + 1, r.s, T.muted); const c = { done: T.ok, 'needs you': T.warn, next: T.muted, paused: T.info }[r.st]; g.put(11, y + 2, r.st, c); g.put(12 + len(r.st), y + 2, `· ${r.r}`, T.muted); g.hit(0, y - 1, lw, 4, () => { S.sel.routines = i; }); });
    if (!list) {
      const now = new Date(), today = (now.getDay() + 6) % 7, x0 = lw + 8, dw = Math.floor((W - x0 - 2) / 7), top = 5, h0 = 7, rows = H - 8, per = rows / 12, Y = (h) => top + Math.round((h - h0) * per);
      ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].forEach((d, i) => { const date = new Date(now); date.setDate(now.getDate() - today + i); const on = i === today; if (on) g.fill(x0 + i * dw, 2, dw - 1, H - 4, T.surface); g.put(x0 + i * dw + 1, 3, d, on ? T.text : T.muted, { b: on }); g.put(x0 + i * dw + 5, 3, String(date.getDate()), on ? T.accentText : T.faint, { b: on }); });
      for (let h = 8; h <= 18; h += 2) { const y = Y(h); g.put(lw + 2, y, `${String(h).padStart(2, '0')}:00`, T.faint); for (let i = x0; i < x0 + dw * 7 - 1; i++) if (g.ch[y * W + i] === ' ') g.put(i, y, '·', T.line); }
      const sel = D.ROUTINES[S.sel.routines ?? 0];
      for (const [d, h, who, s] of D.WEEK) { const x = x0 + d * dw, y = Y(h), k = CREW[who].k, hot = sel.who === who, bg = mix(T.canvas, k, hot ? 0.34 : 0.16), n = Math.max(2, Math.round(per * 1.0)); g.fill(x, y, dw - 1, n, bg); for (let j = 0; j < n; j++) g.put(x, y + j, '▌', k); const ls = wrap(marks(s), Math.max(4, dw - 3)).slice(0, n); ls.forEach((l, j) => g.put(x + 2, y + j, cut(l.map((c) => c[0]).join('').trim(), dw - 3), hot ? T.text : T.text2, { b: hot })); if (ls.length < n) g.put(x + 2, y + ls.length, `${String(Math.floor(h)).padStart(2, '0')}:${h % 1 ? '30' : '00'}`, T.muted); g.hit(x, y, dw - 1, n, () => { S.sel.routines = D.ROUTINES.findIndex((r) => r.who === who); }); }
      const nh = now.getHours() + now.getMinutes() / 60; if (nh > h0 && nh < 19) { const y = Y(nh); g.put(x0 + today * dw, y, '━'.repeat(dw - 1), T.accent); g.put(lw + 2, y, 'now  ', T.accentText); }
    }
    hints(g, [['↑↓', 'move'], ['← →', 'week, list'], ['ctrl r', 'run now'], ['space', 'pause'], ['ctrl k', 'anything']]);
  }

  // ── System ─────────────────────────────────────────────────────────────────────────────────────────────
  function overview(g, t) {
    const { w: W, h: H } = g; tabs(g, 3, 2, 'system'); const w = Math.min(W - 8, 132), x = Math.floor((W - w) / 2); let y = H >= 40 ? 7 : 5;
    g.put(x, y, 'Nothing has left this machine.', T.text, { b: 1 }); g.put(x + 32, y, cut('checked 2 seconds ago across the daemon and its workers', w - 32), T.muted); y += 2;
    const bw = Math.floor((w - 12) / 4), parts = [['You', 'terminal, desktop', T.text2], ['Daemon', 'loopback only', T.accentText], ['Models', 'on the GPU', T.accentText], ['Sandbox', 'AppContainer', T.accentText]];
    if (bw >= 16) { parts.forEach(([a, b, c], i) => { const X = x + i * (bw + 1); g.soft(X, y, bw - 2, 4, T.surface); g.put(X + 2, y + 1, a, c, { b: 1 }); g.put(X + 2, y + 2, cut(b, bw - 5), T.muted); if (i < 3) { const p = Math.floor(t * 3 + i) % 3; for (let k = 0; k < 3; k++) g.put(X + bw - 2 + k, y + 1, '─', k === p ? T.accentText : T.faint); } }); for (let j = 0; j < 4; j++) g.put(x + w - 11, y + j, '┊', T.muted); g.put(x + w - 8, y + 1, '0 out', T.ok, { b: 1 }); g.put(x + w - 8, y + 2, 'internet', T.muted); y += 6; }
    const half = w >= 90 ? Math.floor(w / 2) - 3 : w;
    g.put(x, y, 'Video memory', T.text, { b: 1 }); const rr = '5.7 of 8.0 GB'; g.put(x + half - len(rr), y, rr, T.muted); y++;
    let mx = x; for (const [n, f, c] of [['Qwen 14B', 0.56, T.accent], ['context', 0.15, mix(T.accent, T.canvas, 0.45)]]) { const n2 = Math.round(f * half); g.fill(mx, y, n2, 1, c); if (n2 > len(n) + 1) g.put(mx + 1, y, n, T.bubbleInk); mx += n2; } g.fill(mx, y, x + half - mx, 1, T.raised); g.put(mx + 1, y, '2.3 free', T.muted); y += 3;
    const y0 = y; g.put(x, y, 'Activity, last 24 hours', T.text, { b: 1 }); y++; ['Runs', 'Tools', 'Approvals', 'Memory', 'Vault', 'Code'].forEach((n, r) => { if (y >= H - 3) return; g.put(x, y, n, T.muted); const cols = Math.min(48, half - 11), sz = Math.floor(cols / 24) || 1; for (let i = 0; i < 24; i++) { const v = Math.max(0, Math.sin(i * 0.42 + r * 1.3) * Math.sin((i - 5) / 24 * Math.PI) * (1 - r * 0.1)); g.put(x + 11 + i * sz, y, '■'.padEnd(sz), v < 0.08 ? T.raised : mix(T.raised, T.accentText, v)); } y++; });
    if (y < H - 3) { const sz = Math.floor(Math.min(48, half - 11) / 24) || 1; ['24h ago', '12h', 'now'].forEach((s, i) => g.put(x + 11 + [0, 12, 24][i] * sz - (i === 2 ? 4 : 0), y, s, T.faint)); y++; }
    if (half < w) { const X = x + half + 6, W2 = w - half - 6; let z = y0 - 4; g.put(X, z, 'Audit chain', T.text, { b: 1 }); g.put(X + 13, z, 'intact, 1,846 records', T.ok); z += 2; for (const [n, h, s] of [['1846', '7c1e09aa', 'Approval allowed'], ['1845', '5e1151a4', 'File saved'], ['1844', 'b20c77d1', 'Routine finished'], ['1843', '09af3e52', 'Note indexed'], ['1842', 'd417c8b6', 'Model loaded']]) { if (z >= H - 3) break; g.put(X, z, '◆', T.accentText); g.put(X + 3, z, s, T.text2); g.put(X + W2 - 14, z, h, T.muted); g.put(X + W2 - 4, z, n, T.muted); if (++z < H - 3 && n !== '1842') g.put(X, z++, '│', T.faint); } }
    y += 2; if (y + 4 < H - 2) { g.put(x, y, 'Runs today', T.text, { b: 1 }); y += 2; for (const [who, s, a, b, st] of D.RUNS) { if (y >= H - 2) break; g.put(x, y, st === 'live' ? spin(t) : st === 'ok' ? '✓' : '●', st === 'live' ? T.accentText : st === 'ok' ? T.ok : T.warn); g.put(x + 3, y, CREW[who].name, CREW[who].k); g.put(x + 15, y, cut(s, w - 50), T.text2); g.put(x + w - 28, y, a, T.muted); g.put(x + w - len(b), y, b, T.muted); g.hit(x, y, w, 1, () => talk(who)); y++; } }
    hints(g, [['← →', 'section'], ['enter', 'check the chain'], ['ctrl r', 'refresh'], ['ctrl k', 'anything']]);
  }

  // ── Overlays ───────────────────────────────────────────────────────────────────────────────────────────
  const paletteAll = () => S.pal === 'model' ? D.MODELS.map(([a, b]) => [a, b, () => { S.model = a === 'Auto' ? 'Auto · Qwen 14B' : a; }]) : [...ROOMS.map(([id, n]) => [n, 'Room', () => go(id), id]), ...Object.entries(TABS).flatMap(([r, a]) => a.map((n) => [n, ROOMS.find((z) => z[0] === r)[1], () => go(r, n), r])), ...IDS.map((i) => [CREW[i].name, 'Coworker', () => talk(i), 'who', i]), ['New coworker', 'Action', () => { S.over = 'make'; }], ['Ask Dive to use this computer', 'Action  F4', () => openDive()], ['Vault graph', 'Library  ctrl g', () => { go('library', 'Vault'); S.graph = true; S.graphT = S.now; }], ['Switch theme', 'Action  ctrl t', () => theme()], ['Pause all routines', 'Action', () => say('All routines are paused.', 'warn')], ['Check the audit chain', 'Action', () => say('Chain is intact. 1,846 records checked.')], ['Q3_Budget_Summary.xlsx', 'File', () => go('library', 'Files')], ['Operations digest, today', 'Note', () => go('library', 'Vault')]];
  const palette = () => { const q = S.q.toLowerCase(); return paletteAll().filter(([a, b]) => !q || (a + ' ' + b).toLowerCase().includes(q)).sort((a, b) => b[0].toLowerCase().startsWith(q) - a[0].toLowerCase().startsWith(q)); };
  const theme = () => { S.theme = S.theme === 'dark' ? 'light' : 'dark'; setTheme(S.theme); };
  const openDive = () => { S.over = null; S.dive = S.now; };
  const KEYS = [['Move', [['tab', 'next room'], ['alt 1 to 6', 'go to a room'], ['alt 0, esc', 'home'], ['ctrl k', 'find anything'], ['ctrl ↑ ↓', 'switch coworker'], ['↑ ↓', 'scroll, or move in a list'], ['← →', 'switch section']]], ['Decide', [['ctrl y', 'allow the card you can see'], ['ctrl n', 'deny it'], ['/send', 'the only way an email leaves'], ['ctrl x', 'stop the current work'], ['esc esc', 'stop Dive at once']]], ['Write', [['enter', 'send'], ['alt enter', 'new line'], ['@', 'bring in a coworker, or add a file'], ['/', 'commands'], ['ctrl w', 'delete a word'], ['ctrl u', 'clear the line']]], ['See', [['F2', 'show or hide details'], ['ctrl \\', 'show or hide the list'], ['F3', 'select text with the mouse'], ['F4', 'Dive'], ['ctrl g', 'vault graph'], ['ctrl t', 'theme']]]];
  function overlay(g, t) {
    const { w: W, h: H } = g; if (!S.over) return; g.dim(0.6);
    if (S.over === 'palette') {
      const w = Math.min(72, W - 4), items = palette(), n = Math.min(items.length, Math.max(3, H - 14), 14), x = Math.floor((W - w) / 2), y = Math.max(2, Math.floor(H * 0.16)); S.os = Math.max(0, Math.min(S.os, items.length - 1));
      g.soft(x, y, w, n + 5, T.raised); g.put(x + 3, y + 1, S.q || (S.pal === 'model' ? 'Which model should answer?' : 'Go to a room, coworker, file or action'), S.q ? T.text : T.muted); if (S.q) g.put(x + 3 + len(S.q), y + 1, ' ', T.canvas, { bg: T.accent }); g.put(x + 1, y + 2, '─'.repeat(w - 2), T.hover);
      const off = Math.max(0, S.os - n + 1); items.slice(off, off + n).forEach(([a, b, act, , who], i) => { const on = i + off === S.os, Y = y + 3 + i; if (on) g.fill(x, Y, w, 1, T.bubble); if (who) g.put(x + 3, Y, '●', CREW[who].k); g.put(x + (who ? 5 : 3), Y, cut(a, w - 24), on ? T.bubbleInk : T.text, { b: on }); g.put(x + w - 3 - len(b), Y, b, on ? T.bubbleInk : T.muted); g.hit(x, Y, w, 1, () => { S.over = null; act(); }); });
      if (!items.length) g.put(x + 3, y + 3, 'Nothing matches. Enter asks Ring instead.', T.muted);
    } else if (S.over === 'help') {
      const two = W >= 116, cw = 54, w = Math.min(W - 4, two ? cw * 2 + 4 : cw + 4), colH = [0, 0], cols = two ? [[0, 1], [2, 3]] : [[0, 1, 2, 3]], hh = Math.min(H - 2, (S.tall = Math.max(...cols.map((c) => c.reduce((a, i) => a + KEYS[i][1].length + 2, 0)))) + 4), x = Math.floor((W - w) / 2), y = Math.max(1, Math.floor((H - hh) / 2)); g.soft(x, y, w, hh, T.raised);
      const more = S.tall - 1 - (hh - 4); S.os = Math.max(0, Math.min(S.os, more)); const see = (Y) => Y > y && Y < y + hh - 2;
      const tip = more > 0 ? '↑ ↓ more   esc close' : 'Tab and arrows move you while the message is empty. Once you type, they edit it.'; g.put(x + 3, y + hh - 2, cut(tip, w - 6), T.muted);
      cols.forEach((c, k) => { let Y = y + 1 - S.os; for (const i of c) { if (see(Y)) g.put(x + 3 + k * cw, Y, KEYS[i][0], T.accentText, { b: 1 }); Y++; for (const [a, b] of KEYS[i][1]) { if (see(Y)) { g.put(x + 3 + k * cw, Y, a, T.text); g.put(x + 16 + k * cw, Y, cut(b, Math.min(cw, w) - 17), T.muted); } Y++; } Y++; } });
    } else if (S.over === 'make') {
      const w = Math.min(64, W - 4), h = Math.min(20, H - 2), x = Math.floor((W - w) / 2), y = Math.floor((H - h) / 2), sh = Object.keys(SHAPES), m = S.make, k = CREW[IDS[m.k]], me = { name: m.name || 'New', c: k.c, base: k.base, shape: sh[m.shape] }; g.soft(x, y, w, h, T.raised);
      face(g, x + Math.floor((w - 16) / 2), y + 1, 16, 8, me, t); const nm = m.name || 'Name your coworker'; const nx = x + Math.floor((w - len(nm)) / 2); g.put(nx, y + 10, nm, m.name ? k.k : T.muted, { b: !!m.name }); if (m.name) g.put(nx + len(nm), y + 10, ' ', T.canvas, { bg: k.k });
      if (h > 16) { let X = x + Math.floor((w - 41) / 2); sh.forEach((s, i) => { face(g, X, y + 12, 5, 2, { ...me, shape: s }, t, { fade: i === m.shape ? 0 : 0.55 }); g.hit(X, y + 12, 5, 2, () => { m.shape = i; }); X += 9; }); X = x + Math.floor((w - 23) / 2); IDS.forEach((i, j) => { g.put(X, y + 15, '███', CREW[i].k); if (j === m.k) g.put(X, y + 16, '▔▔▔', T.text); g.hit(X, y + 15, 3, 1, () => { m.k = j; }); X += 4; }); g.put(x + 3, y + 18, '← → shape   ↑ ↓ colour   enter create   esc cancel', T.muted); }
    }
  }
  function diveHud(g, t) {
    if (!S.dive) return; const a = t - S.dive, ask = a > 3, left = 15 - (a - 3); if (left <= 0) { S.dive = null; return say('Dive stopped. Nobody answered, so the answer is no.', 'warn'); }
    const w = Math.min(54, g.w - 4), h = ask ? 13 : 9, x = g.w - w - 2, y = g.h - h - 2; g.soft(x, y, w, h, T.hover); face(g, x + 3, y + 1, 10, 5, 'dive', t, { look: ask ? [-0.6, 0.6] : [Math.sin(t * 2), Math.cos(t * 1.4)] });
    g.put(x + 16, y + 1, 'Dive', CREW.dive.k, { b: 1 }); g.put(x + 21, y + 1, 'is using Excel', T.text2); [['Opened Q3_Budget_Summary', 0.6], ['Found the Travel row', 1.6], ['Ready to change one cell', 2.8]].forEach(([s, at], i) => { if (a > at - 0.8) { g.put(x + 16, y + 2 + i, a > at ? '✓' : spin(t), a > at ? T.ok : T.accentText); g.put(x + 18, y + 2 + i, cut(s, w - 20), T.muted); } });
    if (ask) { g.put(x + 3, y + 7, 'Type 6,480 into cell C14?', T.text, { b: 1 }); meter(g, x + 3, y + 8, w - 6, left / 15, left < 5 ? T.bad : T.warn); const s = `No answer in ${Math.ceil(left)}s means no`; const X = button(g, x + 3, y + 10, 'Allow once', 'ctrl y', () => decide(true), 'main'); button(g, X, y + 10, 'Deny', 'ctrl n', () => decide(false)); g.put(x + w - len(s) - 3 < X + 15 ? x + 3 : x + w - len(s) - 3, y + (x + w - len(s) - 3 < X + 15 ? 9 : 10), s, T.muted); }
    else g.put(x + 3, y + 7, 'esc esc stops it at once', T.muted);
  }

  function render(w, h, t) {
    S.now = t; after = []; setTheme(S.theme); const g = new Grid(w, h);
    if (w < 60 || h < 18) { const s = 'Make this pane at least 60 × 18'; face(g, Math.floor(w / 2) - 3, Math.max(0, Math.floor(h / 2) - 3), 5, 2, 'ring', t); g.put(Math.max(0, Math.floor((w - len(s)) / 2)), Math.floor(h / 2), cut(s, w), T.text2); return (S.grid = g); }
    ({ home, team, code, routines })[S.room]?.(g, t); if (S.room === 'system' && S.tab.system === 'Overview') overview(g, t); else if (['inbox', 'library', 'system'].includes(S.room)) split(g, t);
    after.forEach((f) => f()); // lists that open over the page are drawn after it
    for (let i = 0; i < w; i++) if (g.ch[w + i] === ' ') g.put(i, 1, '▀', T.side); // the top bar ends half a cell lower: softer than a rule
    topbar(g, t); diveHud(g, t); overlay(g, t);
    return (S.grid = g);
  }

  // ── Input. One rule: an empty composer means the arrows move you; once you type, they move the cursor. ────
  const edit = (a, b, s = '') => { if (!S.text) S.pasted = false; const c = [...S.text]; c.splice(a, b - a, ...s); S.text = c.join(''); S.cur = a + len(s); S.pop = 0; };
  const wordLeft = () => { const c = [...S.text]; let i = S.cur; while (i && /\s/.test(c[i - 1])) i--; while (i && !/\s/.test(c[i - 1])) i--; return i; };
  const step = (a, cur, d) => a[(a.indexOf(cur) + d + a.length) % a.length];
  let esc = -9;
  const wake = () => { if (asleep()) S.woke0 = S.now; S.woke = S.now; };
  function key(k) {
    wake();
    if (k === 'ctrl+c' || k === 'ctrl+q') { S.quit = true; return; }
    if (k === 'esc' && S.dive) { if (S.now - esc < 0.8) { S.dive = null; say('Dive stopped.', 'warn'); } esc = S.now; return; }
    if (k === 'ctrl+k' || k === 'ctrl+p') { S.over = S.over === 'palette' ? null : 'palette'; S.pal = null; S.q = ''; S.os = 0; return; }
    if (k === 'ctrl+t') return theme();
    if (S.over === 'palette') { const it = palette(); if (k === 'esc') S.over = null; else if (k === 'up') S.os--; else if (k === 'down') S.os++; else if (k === 'enter') { const a = it[S.os]; S.over = null; if (a) a[2](); else { S.text = S.q; S.who = 'ring'; send(); } } else if (k === 'backspace') { S.q = S.q.slice(0, -1); S.os = 0; } else if (len(k) === 1) { S.q += k; S.os = 0; } return; }
    if (S.over === 'help') { if (k === 'up' || k === 'down') S.os += k === 'up' ? -1 : 1; else S.over = null; return; }
    if (S.over === 'make') { const m = S.make; if (k === 'esc') S.over = null; else if (k === 'left' || k === 'right') m.shape = (m.shape + (k === 'left' ? 4 : 1)) % 5; else if (k === 'up' || k === 'down') m.k = (m.k + (k === 'up' ? 5 : 1)) % 6; else if (k === 'backspace') m.name = m.name.slice(0, -1); else if (k === 'enter') { S.over = null; say(m.name ? `${m.name} is ready to meet the team.` : 'Give your coworker a name first.', m.name ? 'ok' : 'warn'); } else if (len(k) === 1 && len(m.name) < 18) m.name += k; return; }
    const rooms = ['home', ...ROOMS.map((r) => r[0])], pop = popItems();
    const alt = k.match(/^alt\+([0-6])$/); if (alt) return go(rooms[+alt[1]]);
    switch (k) {
      case 'ctrl+y': return decide(true); case 'ctrl+n': return decide(false);
      case 'f2': S.panel = !S.panel; return; case 'ctrl+\\': S.side = !S.side; return; case 'f4': return S.dive ? undefined : openDive();
      case 'f3': S.mouse = !S.mouse; return say(S.mouse ? 'Clicks and wheel are back on.' : 'Drag to select text. F3 when you are done.', 'info');
      case 'ctrl+g': if (S.room !== 'library') go('library', 'Vault'); S.graph = !S.graph; S.graphT = S.now; return;
      case 'ctrl+x': if (S.run && !runDone()) { S.run = null; say('Stopped. Nothing was saved.', 'warn'); } return;
      case 'ctrl+up': case 'ctrl+down': return talk(step(IDS, S.who, k === 'ctrl+up' ? -1 : 1));
      case 'esc': if (S.hs >= 0) S.hs = -1; else if (S.text) { S.text = ''; S.cur = 0; } else if (S.open) S.open = false; else if (S.scroll) S.scroll = 0; else go('home'); return;
    }
    if (pop.length) { if (k === 'up') { S.pop = (S.pop + pop.length - 1) % pop.length; return; } if (k === 'down') { S.pop = (S.pop + 1) % pop.length; return; } if (k === 'tab' || k === 'enter') { S.text = pop[S.pop].put; S.cur = len(S.text); return; } }
    if (!canType() && !S.text && len(k) === 1 && k > ' ' && k !== '?') { S.over = 'palette'; S.pal = null; S.q = k; S.os = 0; return; } // no message box here: typing finds things, and Enter on no match asks Ring
    if (!S.text) {
      const tabset = TABS[S.room];
      if (k === '?') { S.over = 'help'; S.os = 0; return; }
      if (k === 'enter' && S.room === 'home' && S.hs >= 0) return desk()[S.hs]?.open(); if (len(k) === 1) S.hs = -1;
      if (k === 'enter' && hidden()) { S.open = true; return; } if (k === 'enter' && S.room === 'system' && S.tab.system === 'Overview') return say('Chain is intact. 1,846 records checked.');
      if (k === 'tab' || k === 'shift+tab') return go(step(rooms, S.room, k === 'tab' ? 1 : -1));
      if (k === 'left' || k === 'right') { const d = k === 'left' ? -1 : 1; if (S.room === 'home') S.who = step(IDS, S.who, d); else if (tabset) go(S.room, step(tabset, S.tab[S.room], d)); return; }
      if (k === 'up' || k === 'down') { const d = k === 'up' ? -1 : 1; if (S.room === 'home') { const n = S.grid.w >= 110 ? desk().length : desk().filter((i) => !i.away).length; S.hs = Math.max(-1, Math.min(n - 1, S.hs + d)); } else if (S.room === 'team') S.scroll = Math.max(0, S.scroll - d * 3); else if (S.room === 'routines') S.sel.routines = Math.max(0, Math.min(4, (S.sel.routines ?? 0) + d)); else if (lists()) pick(flat().indexOf(picked()) + d); return; }
      if (k === 'pgup' || k === 'pgdn') { S.scroll = Math.max(0, S.scroll + ((k === 'pgup') === !lists() ? 12 : -12)); return; } if (k === 'home') { S.scroll = 999; return; } if (k === 'end') { S.scroll = 0; return; }
      if (S.room === 'routines') { const r = D.ROUTINES[S.sel.routines ?? 0]; if (k === ' ') { r.st = r.st === 'paused' ? 'next' : 'paused'; return say(r.st === 'paused' ? 'Paused.' : 'Back on schedule.'); } if (k === 'ctrl+r') return say(`${CREW[r.who].name} is running it now.`); }
    }
    const n = len(S.text);
    if (k === 'enter') send(); else if (k === 'alt+enter' || k === 'shift+enter' || k === 'ctrl+j') edit(S.cur, S.cur, '\n');
    else if (k === 'backspace') S.cur && edit(S.cur - 1, S.cur); else if (k === 'delete') edit(S.cur, S.cur + 1); else if (k === 'ctrl+w' || k === 'ctrl+backspace') edit(wordLeft(), S.cur); else if (k === 'ctrl+u') edit(0, S.cur);
    else if (k === 'left') S.cur = Math.max(0, S.cur - 1); else if (k === 'right') S.cur = Math.min(n, S.cur + 1); else if (k === 'ctrl+left') S.cur = wordLeft(); else if (k === 'home' || k === 'ctrl+a') S.cur = 0; else if (k === 'end' || k === 'ctrl+e') S.cur = n;
    else if (len(k) === 1 && k >= ' ') { edit(S.cur, S.cur, k); }
  }
  const paste = (s) => { const c = s.replace(/\r\n?/g, '\n').replace(/[\x00-\x09\x0b-\x1f\x7f]/g, ' '); if (S.over || !canType()) return; edit(S.cur, S.cur, c); S.pasted = true; if (len(c) > 80) say(`Pasted ${len(c)} characters. Enter sends.`, 'info'); };
  const click = (x, y) => { wake(); S.gaze = { x, y, t: S.now }; const h = S.grid?.hits.findLast((h) => x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h); if (h) h.act(x, y); else if (S.over) S.over = null; };
  const wheel = (d) => { if (S.room === 'team') S.scroll = Math.max(0, S.scroll - d * 3); else if (S.over === 'palette') S.os += d; else if (lists()) pick(flat().indexOf(picked()) + d); };
  return { S, render, key, paste, click, wheel };
}
