// Single shared offscreen WebGL snapshot renderer for VISI head-only faces.
// Renders 128x128 supersampled PNG data-URLs sequentially via a FIFO queue,
// caches by look key in memory, and releases the GL context ~250ms after the
// queue drains so idle live GL context count stays 0.
import { useEffect, useSyncExternalStore } from 'react';
import {
  pairForHead,
  spikinessForSurface,
  visiColoursOption,
  visiLookKey,
  type VisiLook,
} from './visiPrefs';

export type SnapshotLook = Pick<VisiLook, 'head' | 'color' | 'restingMood' | 'surface'> & {
  form?: 'figure' | 'ball';
};

function snapshotKey(look: SnapshotLook): string {
  const base = visiLookKey(look);
  return look.form === 'ball' ? `${base}|ball` : base;
}

const SNAPSHOT_PX = 128;
const IDLE_RELEASE_MS = 250;

type VisiLazyMod = typeof import('./visiLazy');
type RenderMod = typeof import('../vendor/visi/core/render.ts');

interface QueueItem {
  key: string;
  look: SnapshotLook;
}

const cache = new Map<string, string>();
const listeners = new Set<() => void>();
const queue: QueueItem[] = [];
const queuedKeys = new Set<string>();

let processing = false;
let pumpTimer: ReturnType<typeof setTimeout> | null = null;
let releaseTimer: ReturnType<typeof setTimeout> | null = null;
let webglUnavailable = false;
let modsPromise: Promise<[VisiLazyMod, RenderMod]> | null = null;

let offscreenCanvas: HTMLCanvasElement | null = null;
let offscreenGl: WebGLRenderingContext | null = null;

function canUseDomCanvas(): boolean {
  return (
    typeof document !== 'undefined' &&
    typeof document.createElement === 'function' &&
    !webglUnavailable
  );
}

function notify(): void {
  for (const listener of listeners) listener();
}

function releaseGlContext(): void {
  releaseTimer = null;
  if (processing || queue.length > 0) return;
  try {
    offscreenGl?.getExtension('WEBGL_lose_context')?.loseContext();
  } catch {
    // Ignore context loss errors on torn-down canvases.
  }
  offscreenGl = null;
  offscreenCanvas = null;
}

function scheduleRelease(): void {
  if (releaseTimer !== null) clearTimeout(releaseTimer);
  releaseTimer = setTimeout(releaseGlContext, IDLE_RELEASE_MS);
}

function cancelRelease(): void {
  if (releaseTimer !== null) {
    clearTimeout(releaseTimer);
    releaseTimer = null;
  }
}

function ensureOffscreenCanvas(): HTMLCanvasElement | null {
  if (!canUseDomCanvas()) return null;
  if (offscreenCanvas && offscreenGl && !offscreenGl.isContextLost()) {
    return offscreenCanvas;
  }
  try {
    const canvas = document.createElement('canvas');
    canvas.width = SNAPSHOT_PX;
    canvas.height = SNAPSHOT_PX;
    const gl = canvas.getContext('webgl', { antialias: false, premultipliedAlpha: true });
    if (!gl) {
      webglUnavailable = true;
      return null;
    }
    offscreenCanvas = canvas;
    offscreenGl = gl;
    return canvas;
  } catch {
    webglUnavailable = true;
    return null;
  }
}

function loadMods(): Promise<[VisiLazyMod, RenderMod]> {
  if (!modsPromise) {
    modsPromise = Promise.all([
      import('./visiLazy'),
      import('../vendor/visi/core/render.ts'),
    ]);
  }
  return modsPromise;
}

async function processNext(): Promise<void> {
  pumpTimer = null;
  if (processing) return;
  const item = queue.shift();
  if (!item) {
    scheduleRelease();
    return;
  }
  queuedKeys.delete(item.key);
  if (cache.has(item.key)) {
    schedulePump();
    return;
  }
  if (!canUseDomCanvas()) {
    queue.length = 0;
    queuedKeys.clear();
    notify();
    return;
  }

  processing = true;
  cancelRelease();
  try {
    const [visiMod, renderMod] = await loadMods();
    const canvas = ensureOffscreenCanvas();
    if (!canvas) {
      queue.length = 0;
      queuedKeys.clear();
      return;
    }
    const store = visiMod.createVisi({
      head: item.look.head,
      body: pairForHead(item.look.head),
      restingMood: item.look.restingMood,
      spikiness: spikinessForSurface(item.look.surface),
      followPointer: false,
      ballWhileWorking: false,
      colours: visiColoursOption(item.look.color),
    });
    if (item.look.form === 'ball') {
      store.form('ball');
    }
    const mounted = renderMod.mount(canvas, store, {
      framing: 'face',
      still: true,
      logicalSize: { width: SNAPSHOT_PX, height: SNAPSHOT_PX },
    });
    try {
      mounted.renderNow();
      const url = canvas.toDataURL('image/png');
      if (url && url.startsWith('data:image/png')) {
        cache.set(item.key, url);
        notify();
      }
    } finally {
      mounted.destroy();
    }
  } catch {
    // Missing WebGL / shader failure falls back cleanly to glyph badge.
    webglUnavailable = true;
    queue.length = 0;
    queuedKeys.clear();
    notify();
  } finally {
    processing = false;
    if (queue.length > 0) schedulePump();
    else scheduleRelease();
  }
}

function schedulePump(): void {
  if (pumpTimer !== null || processing) return;
  pumpTimer = setTimeout(() => {
    void processNext();
  }, 0);
}

/** Synchronously returns a cached PNG snapshot URL without enqueueing work. */
export function peekVisiSnapshot(look: SnapshotLook): string | null {
  return cache.get(snapshotKey(look)) ?? null;
}

/** Returns cached PNG data-URL if present, else enqueues a 128x128 offscreen render. */
export function requestVisiSnapshot(look: SnapshotLook): string | null {
  const key = snapshotKey(look);
  const existing = cache.get(key);
  if (existing) return existing;
  if (!canUseDomCanvas()) return null;
  if (!queuedKeys.has(key)) {
    queuedKeys.add(key);
    queue.push({ key, look: { ...look } });
    cancelRelease();
    schedulePump();
  }
  return null;
}

function subscribeSnapshots(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Subscribes to the cached 128x128 head-only snapshot PNG URL for a look. */
export function useVisiSnapshot(look: SnapshotLook, enabled = true): string | null {
  const key = snapshotKey(look);
  const url = useSyncExternalStore(
    subscribeSnapshots,
    () => (enabled ? cache.get(key) ?? null : null),
    () => null,
  );

  useEffect(() => {
    if (!enabled || url !== null) return;
    requestVisiSnapshot(look);
    // key uniquely identifies head/color/restingMood/surface.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, key, url]);

  return url;
}
