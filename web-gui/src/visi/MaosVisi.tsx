// MAOS Visi host (DV-05b + head-only customizer): lazy-loads the vendored VISI
// WebGL head-only figure, caps live WebGL contexts per view, renders crisp
// 128x128 supersampled PNG snapshots for tiny/still/fallback slots, and reads
// per-coworker look overrides from `visiPrefs`.
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent, type ReactNode } from 'react';
import type { VisiStore } from '../vendor/visi/core/state.ts';
import {
  fastSwipeReactionCue,
  hoverReactionCue,
  pickAutonomousCue,
  pokeReactionCue,
  recordPokeTimestamps,
  type VisiReactionCue,
} from './visiLife';
import {
  defaultVisiLook,
  headForFigure,
  pairForHead,
  reactionMeta,
  sanitizeVisiLook,
  spikinessForSurface,
  useVisiLook,
  visiColoursOption,
  type VisiColorId,
  type VisiHeadName,
  type VisiReaction,
  type VisiRestingMood,
  type VisiSurface,
} from './visiPrefs';
import { peekVisiSnapshot, useVisiSnapshot } from './visiSnapshots';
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

const MAX_LIVE_WEBGL = 3;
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

function applyMood(
  store: VisiStore,
  mood: VisiMood,
  restingMood: VisiRestingMood,
  gentleAccents: boolean,
  ballWhileWorking: boolean,
  feelingOverride?: VisiRestingMood | null,
  explicitForm?: 'figure' | 'ball',
) {
  try {
    store.setRestingMood(restingMood);
    if (explicitForm === 'ball') {
      store.feel(null, { over: 0.35 });
      store.work();
      store.form('ball');
      return;
    }
    if (feelingOverride) {
      store.form('figure');
      store.idle();
      store.feel(feelingOverride, { over: 0.45 });
      return;
    }
    switch (mood) {
      case 'idle':
        store.form('figure');
        store.feel(null);
        store.idle();
        break;
      case 'thinking':
        store.form('figure');
        store.feel('curious');
        store.think();
        break;
      case 'working':
        store.feel(null, { over: 0.35 });
        store.work();
        if (ballWhileWorking) {
          store.form('ball');
        } else {
          store.form('figure');
        }
        break;
      case 'listening':
        store.form('figure');
        store.feel('warm');
        store.listen();
        break;
      case 'speaking':
        store.form('figure');
        store.speak();
        break;
      case 'needsYou':
        store.form('figure');
        store.idle();
        store.feel('startled', { hold: 2.5 });
        if (!gentleAccents) {
          try {
            store.accent('tilt');
          } catch {
            // Accent vocab is the vendor's; absence must never break the host UI.
          }
        }
        break;
      case 'done':
        store.form('figure');
        store.idle();
        store.feel('delighted', { hold: 3 });
        break;
      case 'failed':
        store.form('figure');
        store.idle();
        store.feel('deflated', { hold: 3 });
        break;
    }
  } catch {
    // A store failure must never take down the host surface.
  }
}

function playCue(store: VisiStore, cue: VisiReactionCue, gentleAccents: boolean) {
  try {
    if (store.state.activity !== 'idle') return;
    store.feel(cue.feeling, { hold: cue.holdSec, over: 0.35 });
    if (!gentleAccents && cue.accent) {
      try {
        store.accent(cue.accent);
      } catch {
        // Accent vocab is the vendor's; ignore unsupported accents.
      }
    }
  } catch {
    // Never break host UI on store errors.
  }
}

const SNAPSHOT_IMG_STYLE: CSSProperties = {
  width: '100%',
  height: '100%',
  objectFit: 'contain',
  display: 'block',
  pointerEvents: 'none',
};

export interface MaosVisiProps {
  mood: VisiMood;
  framing?: 'face' | 'bust';
  figure?: string;
  coworkerId?: string;
  head?: VisiHeadName;
  color?: VisiColorId;
  restingMood?: VisiRestingMood;
  /** Play any of the 11 VISI feelings immediately over the resting mood. */
  feelingOverride?: VisiRestingMood | null;
  /** Override the rendered VISI form (`figure` head or round working `ball`). */
  form?: 'figure' | 'ball';
  surface?: VisiSurface;
  reaction?: VisiReaction;
  /** Enable hover, fast-swipe, and poke reactions (delighted -> startled -> angry -> disdainful). */
  interactive?: boolean;
  /** Enable gentle autonomous mood drift while idle and visible in `lively` mode. */
  freeLife?: boolean;
  /** Optional callback fired with short live reaction text (e.g. "Happy!", "Stop poking!"). */
  onReactionLabel?: (label: string | null) => void;
  /** Allow live WebGL rendering even at small avatar sizes (e.g. 24px Notch buddy). */
  forceLive?: boolean;
  preferSnapshot?: boolean;
  sizeHint?: number;
  label?: string;
  className?: string;
  style?: CSSProperties;
  /** Existing MAOS glyph/avatar shown until (or unless) WebGL runs. */
  fallback: ReactNode;
}

export function MaosVisi({
  mood,
  framing = 'face',
  figure,
  coworkerId,
  head,
  color,
  restingMood,
  feelingOverride = null,
  form,
  surface,
  reaction,
  interactive = true,
  freeLife = false,
  onReactionLabel,
  forceLive = false,
  preferSnapshot = false,
  sizeHint,
  label,
  className = '',
  style,
  fallback,
}: MaosVisiProps) {
  installVisibilityPause();

  // Live WebGL must not spin rAF while the document is hidden (minimized /
  // backgrounded window). Track visibility; hidden forces keepAlive off.
  const [docVisible, setDocVisible] = useState<boolean>(() =>
    typeof document === 'undefined' ? true : !document.hidden,
  );
  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    const onVisibility = () => setDocVisible(!document.hidden);
    document.addEventListener('visibilitychange', onVisibility);
    onVisibility();
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, []);

  const savedLook = useVisiLook(coworkerId ?? 'lead');
  const effectiveLook = useMemo(() => {
    const base = coworkerId
      ? savedLook
      : defaultVisiLook('lead');
    const figureHead = !coworkerId ? headForFigure(figure) : undefined;
    return sanitizeVisiLook(
      {
        head: head ?? figureHead ?? base.head,
        color: color ?? base.color,
        restingMood: restingMood ?? base.restingMood,
        surface: surface ?? base.surface,
        reaction: reaction ?? base.reaction,
      },
      base,
    );
  }, [coworkerId, savedLook, figure, head, color, restingMood, surface, reaction]);

  const rx = reactionMeta(effectiveLook.reaction);
  const useSnapshotOnly =
    preferSnapshot ||
    !docVisible ||
    (!forceLive && sizeHint !== undefined && sizeHint <= 24) ||
    rx.still;

  const [allowed, setAllowed] = useState(false);
  useEffect(() => {
    if (useSnapshotOnly) {
      setAllowed(false);
      return undefined;
    }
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
  }, [useSnapshotOnly]);

  const [mod, setMod] = useState<VisiModule | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!allowed || useSnapshotOnly) return;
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
  }, [allowed, useSnapshotOnly]);

  const store = useMemo<VisiStore | null>(() => {
    if (!mod || useSnapshotOnly) return null;
    try {
      return mod.createVisi({
        head: effectiveLook.head,
        body: pairForHead(effectiveLook.head),
        restingMood: effectiveLook.restingMood,
        spikiness: spikinessForSurface(effectiveLook.surface),
        followPointer: rx.followPointer,
        ballWhileWorking: rx.ballWhileWorking,
        colours: visiColoursOption(effectiveLook.color),
      });
    } catch {
      return null;
    }
    // Head/restingMood/surface update live on the existing store so shape changes morph smoothly.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mod, useSnapshotOnly, effectiveLook.color, effectiveLook.reaction]);

  useEffect(() => {
    if (!store) return;
    try {
      const nextBody = pairForHead(effectiveLook.head);
      if (store.state.head !== effectiveLook.head || store.state.body !== nextBody) {
        store.character({ head: effectiveLook.head, body: nextBody });
      }
      const nextSpike = spikinessForSurface(effectiveLook.surface);
      if (Math.abs(store.state.spikiness - nextSpike) > 0.001) {
        store.setSpikiness(nextSpike);
      }
    } catch {
      // Keep current store alive if an update fails.
    }
  }, [store, effectiveLook.head, effectiveLook.surface]);

  useEffect(() => {
    if (store) {
      applyMood(
        store,
        mood,
        effectiveLook.restingMood,
        rx.gentleAccents,
        rx.ballWhileWorking,
        feelingOverride,
        form,
      );
    }
  }, [store, mood, effectiveLook.restingMood, rx.gentleAccents, rx.ballWhileWorking, feelingOverride, form]);

  const pokeTimesRef = useRef<number[]>([]);
  const lastHoverMsRef = useRef(0);
  const hoverCountRef = useRef(0);
  const lastSwipeMsRef = useRef(0);
  const lastMoveRef = useRef<{ x: number; y: number; t: number } | null>(null);
  const labelTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const onReactionLabelRef = useRef(onReactionLabel);
  onReactionLabelRef.current = onReactionLabel;

  const emitCue = useCallback(
    (cue: VisiReactionCue) => {
      if (!store) return;
      playCue(store, cue, rx.gentleAccents);
      onReactionLabelRef.current?.(cue.label);
      if (labelTimerRef.current !== null) clearTimeout(labelTimerRef.current);
      labelTimerRef.current = setTimeout(() => {
        labelTimerRef.current = null;
        onReactionLabelRef.current?.(null);
      }, Math.round(cue.holdSec * 1000));
    },
    [store, rx.gentleAccents],
  );

  useEffect(() => {
    return () => {
      if (labelTimerRef.current !== null) clearTimeout(labelTimerRef.current);
    };
  }, []);

  // Autonomous free-life mood drift for visible lively idle agents (stops when hidden or still).
  useEffect(() => {
    if (!store || useSnapshotOnly || !freeLife || effectiveLook.reaction !== 'lively' || mood !== 'idle' || feelingOverride) {
      return undefined;
    }
    let timer: ReturnType<typeof setTimeout> | null = null;
    let disposed = false;

    const scheduleNext = (delayMs: number) => {
      if (disposed || (typeof document !== 'undefined' && document.hidden)) return;
      timer = setTimeout(() => {
        timer = null;
        if (disposed || (typeof document !== 'undefined' && document.hidden)) return;
        const cue = pickAutonomousCue(effectiveLook.restingMood);
        emitCue(cue);
        scheduleNext(cue.nextDelayMs);
      }, delayMs);
    };

    const onVisibility = () => {
      if (document.hidden) {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
      } else if (timer === null) {
        scheduleNext(5500);
      }
    };

    document.addEventListener('visibilitychange', onVisibility);
    scheduleNext(6500);
    return () => {
      disposed = true;
      if (timer !== null) clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [store, useSnapshotOnly, freeLife, effectiveLook.reaction, effectiveLook.restingMood, mood, feelingOverride, emitCue]);

  const handlePointerEnter = useCallback(() => {
    if (!interactive || !store || mood !== 'idle' || feelingOverride || rx.still) return;
    const now = Date.now();
    const cue = hoverReactionCue(now, lastHoverMsRef.current, hoverCountRef.current, rx.gentleAccents);
    if (cue) {
      lastHoverMsRef.current = now;
      hoverCountRef.current += 1;
      emitCue(cue);
    }
  }, [interactive, store, mood, feelingOverride, rx.still, rx.gentleAccents, emitCue]);

  const handlePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLSpanElement>) => {
      if (!interactive || !store || mood !== 'idle' || feelingOverride || rx.still) return;
      const now = Date.now();
      const prev = lastMoveRef.current;
      lastMoveRef.current = { x: e.clientX, y: e.clientY, t: now };
      if (!prev) return;
      const dtSec = (now - prev.t) / 1000;
      if (dtSec <= 0.008 || dtSec > 0.25) return;
      const speed = Math.hypot(e.clientX - prev.x, e.clientY - prev.y) / dtSec;
      const cue = fastSwipeReactionCue(speed, now, lastSwipeMsRef.current, rx.gentleAccents);
      if (cue) {
        lastSwipeMsRef.current = now;
        emitCue(cue);
      }
    },
    [interactive, store, mood, feelingOverride, rx.still, rx.gentleAccents, emitCue],
  );

  const handlePointerDown = useCallback(() => {
    if (!interactive || !store || rx.still) return;
    const now = Date.now();
    const nextHistory = recordPokeTimestamps(pokeTimesRef.current, now);
    pokeTimesRef.current = nextHistory;
    const cue = pokeReactionCue(nextHistory.length, rx.gentleAccents);
    if (store.state.activity === 'idle') {
      emitCue(cue);
    }
  }, [interactive, store, rx.still, rx.gentleAccents, emitCue]);

  const snapshotForm: 'figure' | 'ball' =
    form ?? (mood === 'working' && rx.ballWhileWorking ? 'ball' : 'figure');
  const snapshotLook = useMemo(
    () => ({ ...effectiveLook, form: snapshotForm }),
    [effectiveLook, snapshotForm],
  );
  const wantSnapshot = useSnapshotOnly || !allowed || failed;
  const liveSnapshot = useVisiSnapshot(snapshotLook, wantSnapshot);
  const snapshotUrl = liveSnapshot ?? (useSnapshotOnly ? null : peekVisiSnapshot(snapshotLook));

  if (useSnapshotOnly || !allowed || failed || !mod || !store) {
    if (snapshotUrl) {
      return (
        <span
          className={`maos-visi maos-visi-snapshot ${className}`.trim()}
          style={style}
          data-visi-snapshot="true"
        >
          <img
            src={snapshotUrl}
            alt={label ?? ''}
            aria-hidden={label ? undefined : true}
            draggable={false}
            style={SNAPSHOT_IMG_STYLE}
          />
        </span>
      );
    }
    return (
      <span
        className={`maos-visi maos-visi-fallback ${className}`.trim()}
        style={style}
        data-visi-fallback="true"
      >
        {fallback}
      </span>
    );
  }

  const { Visi } = mod;
  // Let idle WebGL avatars settle after IDLE_SETTLE_MS; hover/pointer/mood changes wake them immediately.
  const keepAlive = false;
  return (
    <span
      className={`maos-visi ${interactive ? 'maos-visi-interactive' : ''} ${className}`.trim()}
      style={style}
      data-visi-live="true"
      onPointerEnter={handlePointerEnter}
      onPointerMove={handlePointerMove}
      onPointerDown={handlePointerDown}
    >
      <Visi visi={store} framing={framing} still={rx.still} keepAlive={keepAlive} label={label} />
    </span>
  );
}
