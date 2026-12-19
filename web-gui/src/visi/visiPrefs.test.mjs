import assert from 'node:assert/strict';
import test from 'node:test';
import { allowed } from '../vendor/visi/core/parts/figure.ts';
import { HEAD_NAMES } from '../vendor/visi/core/parts/heads.ts';
import { PAD_POINTS } from '../vendor/visi/core/pad.ts';
import { createVisi } from '../vendor/visi/core/state.ts';
import {
  clampSpikiness,
  defaultVisiLook,
  getVisiLook,
  pairForHead,
  reactionMeta,
  resetVisiLook,
  resolveVisiTint,
  sanitizeVisiLook,
  setVisiLook,
  spikinessForSurface,
  VISI_COLORS,
  VISI_HEADS,
  VISI_LOOKS_EVENT,
  VISI_LOOKS_KEY,
  VISI_MOODS,
  VISI_REACTIONS,
  VISI_SURFACES,
  visiLookKey,
} from './visiPrefs.ts';

function installMockWindow() {
  const store = new Map();
  const events = [];
  const listeners = new Map();
  const prev = globalThis.window;
  globalThis.window = {
    localStorage: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => { store.set(k, String(v)); },
      removeItem: (k) => { store.delete(k); },
    },
    addEventListener: (type, fn) => {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener: (type, fn) => {
      listeners.get(type)?.delete(fn);
    },
    dispatchEvent: (evt) => {
      events.push(evt);
      for (const fn of listeners.get(evt.type) ?? []) fn(evt);
      return true;
    },
  };
  return {
    store,
    events,
    restore: () => {
      if (prev === undefined) delete globalThis.window;
      else globalThis.window = prev;
    },
  };
}

test('exposes all 8 VISI heads with friendly labels and valid body pairings', () => {
  assert.equal(VISI_HEADS.length, 8);
  const exposedIds = VISI_HEADS.map((h) => h.id);
  for (const head of HEAD_NAMES) {
    assert.ok(exposedIds.includes(head), `missing head ${head}`);
    const body = pairForHead(head);
    assert.equal(allowed(head, body), true, `pair (${head}, ${body}) must be allowed`);
    const visi = createVisi({ head, body });
    assert.equal(visi.state.head, head);
    assert.equal(visi.state.body, body);
  }
  assert.equal(VISI_HEADS.find((h) => h.id === 'small')?.label, 'Orb');
  assert.equal(VISI_HEADS.find((h) => h.id === 'big')?.label, 'Fluff');
  assert.equal(VISI_HEADS.find((h) => h.id === 'block')?.label, 'Bot');
  assert.equal(VISI_HEADS.find((h) => h.id === 'drop')?.label, 'Spark');
  assert.equal(VISI_HEADS.find((h) => h.id === 'loaf')?.label, 'Loaf');
});

test('color presets, moods, surfaces, and reactions match contract', () => {
  const colorIds = VISI_COLORS.map((c) => c.id);
  assert.deepEqual(colorIds, [
    'auto', 'blue', 'cyan', 'teal', 'emerald', 'lime',
    'amber', 'orange', 'coral', 'pink', 'violet', 'indigo', 'slate',
  ]);
  assert.equal(resolveVisiTint('auto'), undefined);
  for (const c of VISI_COLORS) {
    if (c.id === 'auto') continue;
    assert.match(resolveVisiTint(c.id) ?? '', /^#[0-9a-f]{6}$/i);
    assert.match(c.token, /^var\(--avatar-/);
  }

  for (const m of VISI_MOODS) {
    assert.ok(m.id in PAD_POINTS, `mood ${m.id} must exist in VISI PAD_POINTS`);
  }
  assert.equal(VISI_MOODS.length, 11);
  assert.ok(VISI_MOODS.some((m) => m.id === 'angry'));
  assert.ok(VISI_MOODS.some((m) => m.id === 'startled'));
  assert.ok(VISI_MOODS.some((m) => m.id === 'disdainful'));
  assert.ok(VISI_MOODS.some((m) => m.id === 'deflated'));

  assert.equal(spikinessForSurface('smooth'), 0);
  assert.equal(spikinessForSurface('soft'), 0.38);
  assert.equal(spikinessForSurface('fluffy'), 0.78);
  assert.equal(VISI_SURFACES.length, 3);

  assert.equal(VISI_REACTIONS.length, 3);
  assert.deepEqual(
    {
      followPointer: reactionMeta('lively').followPointer,
      ballWhileWorking: reactionMeta('lively').ballWhileWorking,
      still: reactionMeta('lively').still,
    },
    { followPointer: true, ballWhileWorking: true, still: false },
  );
  assert.deepEqual(
    {
      followPointer: reactionMeta('gentle').followPointer,
      ballWhileWorking: reactionMeta('gentle').ballWhileWorking,
      still: reactionMeta('gentle').still,
      gentleAccents: reactionMeta('gentle').gentleAccents,
    },
    { followPointer: true, ballWhileWorking: false, still: false, gentleAccents: true },
  );
  assert.deepEqual(
    {
      followPointer: reactionMeta('still').followPointer,
      ballWhileWorking: reactionMeta('still').ballWhileWorking,
      still: reactionMeta('still').still,
    },
    { followPointer: false, ballWhileWorking: false, still: true },
  );
});

test('clampSpikiness and sanitizeVisiLook reject bad inputs safely', () => {
  assert.equal(clampSpikiness(-2), 0);
  assert.equal(clampSpikiness(0.42), 0.42);
  assert.equal(clampSpikiness(3.5), 1);
  assert.equal(clampSpikiness(Number.NaN), 0);
  assert.equal(clampSpikiness(Number.POSITIVE_INFINITY), 0);

  const fallback = defaultVisiLook('lead');
  const cleaned = sanitizeVisiLook(
    {
      head: 'not-a-head',
      color: 'neon-banana',
      restingMood: 'furious',
      surface: 'spiky-metal',
      reaction: 'chaotic',
    },
    fallback,
  );
  assert.deepEqual(cleaned, fallback);

  const partial = sanitizeVisiLook(
    { head: 'loaf', surface: 'fluffy', color: 'bad' },
    fallback,
  );
  assert.equal(partial.head, 'loaf');
  assert.equal(partial.surface, 'fluffy');
  assert.equal(partial.color, fallback.color);
});

test('defaultVisiLook is deterministic and avoids capsule for automatic defaults', () => {
  assert.deepEqual(defaultVisiLook('analyst'), defaultVisiLook('analyst'));
  const builtins = ['lead', 'analyst', 'monitor', 'writer', 'librarian', 'engineer'];
  const heads = new Set(builtins.map((id) => defaultVisiLook(id).head));
  assert.equal(heads.size, builtins.length, 'built-in coworkers should have distinct heads');

  for (let i = 0; i < 64; i++) {
    const look = defaultVisiLook(`custom-bot-${i}`);
    assert.notEqual(look.head, 'capsule');
    assert.equal(allowed(look.head, pairForHead(look.head)), true);
  }
});

test('visiLookKey distinguishes visual fields and ignores reaction', () => {
  const a = visiLookKey({ head: 'big', color: 'teal', restingMood: 'warm', surface: 'soft' });
  const b = visiLookKey({ head: 'big', color: 'teal', restingMood: 'warm', surface: 'fluffy' });
  const c = visiLookKey({ head: 'loaf', color: 'teal', restingMood: 'warm', surface: 'soft' });
  assert.notEqual(a, b);
  assert.notEqual(a, c);
  assert.equal(a, 'big|teal|warm|soft');
});

test('persistence stores under maos:visi:looks, emits change events, and resets cleanly', () => {
  const mock = installMockWindow();
  try {
    const initial = getVisiLook('analyst');
    const updated = setVisiLook('analyst', {
      head: 'loaf',
      color: 'coral',
      restingMood: 'delighted',
      surface: 'fluffy',
      reaction: 'gentle',
    });
    assert.deepEqual(updated, {
      head: 'loaf',
      color: 'coral',
      restingMood: 'delighted',
      surface: 'fluffy',
      reaction: 'gentle',
    });
    assert.equal(mock.store.has(VISI_LOOKS_KEY), true);
    assert.deepEqual(getVisiLook('ANALYST'), updated);
    assert.equal(mock.events.at(-1)?.type, VISI_LOOKS_EVENT);

    // Invalid partial patch preserves previous valid values.
    const patched = setVisiLook('analyst', { head: 'invalid' });
    assert.equal(patched.head, 'loaf');
    assert.equal(patched.color, 'coral');

    // Corrupt localStorage JSON falls back cleanly without throwing.
    mock.store.set(VISI_LOOKS_KEY, '{not-json');
    assert.deepEqual(getVisiLook('analyst'), initial);

    setVisiLook('analyst', { head: 'capsule' });
    assert.equal(getVisiLook('analyst').head, 'capsule');
    const reset = resetVisiLook('analyst');
    assert.deepEqual(reset, initial);
    assert.deepEqual(getVisiLook('analyst'), initial);
    assert.equal(mock.events.at(-1)?.type, VISI_LOOKS_EVENT);
  } finally {
    mock.restore();
  }
});
