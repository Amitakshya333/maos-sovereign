// MAOS Visi host (DV-05b): lazy-loads the vendored VISI WebGL figure,
// caps live WebGL contexts per view, and falls back cleanly to the
// existing MAOS glyph when WebGL is unavailable, the chunk fails, or the
// context budget is spent. Mood changes go through the VISI store; the
// vendored render loop stops when hidden/still/settled-idle (patched).
import { useEffect, useMemo, useState, type CSSProperties, type ReactNode } from 'react';
import type { VisiStore } from '../vendor/visi/core/state.ts';
import './visiMotion.css';

export type VisiMood =
  | 'idle'
  | 'thinking'
  | 'working'
  | 'listening'
  | 'speaking'
  | 'needsYou'
  | 'done'
  | 'failed';

type VisiModule = typeof import('./visiLazy');

const MAX_LIVE_WEBGL = 2;
let liveWebglCount = 0;
let webglProbe: boolean | null = null;

function webglAvailable(): boolean {
  if (webglProbe !== null) return webglProbe;
  try {
    const canvas = document.createElement('canvas');
    const gl = canvas.getContext('webgl');
    if (!gl) {
      webglProbe = false;
    } else {
      gl.getExtension('WEBGL_lose_context')?.loseContext();
      webglProbe = true;
    }
  } catch {
    webglProbe = false;
  }
  return webglProbe;
}

// CSS surface animations pause while the document is hidden.
let pauseListenerInstalled = false;
function installVisibilityPause() {
  if (pauseListenerInstalled || typeof document === 'undefined') return;
  pauseListenerInstalled = true;
  const sync = () => {
    document.documentElement.dataset.visiPaused = document.hidden ? 'true' : 'false';
  };
  document.addEventListener('visibilitychange', sync);
  sync();
}

function applyMood(store: VisiStore, mood: VisiMood) {
  try {
    switch (mood) {
      case 'idle':
        store.setRestingMood('calm');
        store.feel(null);
        store.idle();
        break;
      case 'thinking':
        store.feel('curious');
        store.think();
        break;
      case 'working':
        store.work();
        break;
      case 'listening':
        store.feel('warm');
        store.listen();
        break;
      case 'speaking':
        store.speak();
        break;
      case 'needsYou':
        store.idle();
        store.feel('startled', { hold: 2.5 });
        try {
          store.accent('tilt');
        } catch {
          // Accent vocab is the vendor's; absence must never break the host UI.
        }
        break;
      case 'done':
        store.idle();
        store.feel('delighted', { hold: 3 });
        break;
      case 'failed':
        store.idle();
        store.feel('deflated', { hold: 3 });
        break;
    }
  } catch {
    // A store failure must never take down the host surface.
  }
}

export interface MaosVisiProps {
  mood: VisiMood;
  framing?: 'face' | 'bust';
  figure?: string;
  label?: string;
  className?: string;
  style?: CSSProperties;
  /** Existing MAOS glyph/avatar shown until (or unless) WebGL runs. */
  fallback: ReactNode;
}

export function MaosVisi({
  mood,
  framing = 'face',
  figure = 'visitor',
  label,
  className = '',
  style,
  fallback,
}: MaosVisiProps) {
  installVisibilityPause();

  const [allowed, setAllowed] = useState(false);
  useEffect(() => {
    if (liveWebglCount < MAX_LIVE_WEBGL && webglAvailable()) {
      liveWebglCount += 1;
      setAllowed(true);
      return () => {
        liveWebglCount = Math.max(0, liveWebglCount - 1);
        setAllowed(false);
      };
    }
    setAllowed(false);
    return undefined;
  }, []);

  const [mod, setMod] = useState<VisiModule | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!allowed) return;
    let live = true;
    import('./visiLazy')
      .then((m) => {
        if (live) setMod(() => m);
      })
      .catch(() => {
        if (live) setFailed(true);
      });
    return () => {
      live = false;
    };
  }, [allowed]);

  const store = useMemo<VisiStore | null>(() => {
    if (!mod) return null;
    try {
      return mod.createVisi({ figure: figure as never, restingMood: 'calm' });
    } catch {
      return null;
    }
  }, [mod, figure]);

  useEffect(() => {
    if (store) applyMood(store, mood);
  }, [store, mood]);

  if (!allowed || failed || !mod || !store) {
    return (
      <span className={`maos-visi maos-visi-fallback ${className}`.trim()} style={style} data-visi-fallback="true">
        {fallback}
      </span>
    );
  }

  const { Visi } = mod;
  return (
    <span className={`maos-visi ${className}`.trim()} style={style} data-visi-live="true">
      <Visi visi={store} framing={framing} label={label} />
    </span>
  );
}
