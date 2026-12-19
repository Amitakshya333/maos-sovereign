// Pure interactive & autonomous feeling engine for live VISI head-only agents.
// Zero DOM/React imports so `node --test` can import and verify every transition.
import type { VisiRestingMood } from './visiPrefs.ts';

export interface VisiReactionCue {
  feeling: VisiRestingMood;
  holdSec: number;
  label: string;
  accent?: 'tilt' | 'glance' | 'up-nod' | 'shake' | 'soft-nod';
}

export const POKE_WINDOW_MS = 2200;
export const HOVER_COOLDOWN_MS = 2600;
export const FAST_SWIPE_PX_PER_SEC = 900;
export const AUTONOMOUS_MIN_DELAY_MS = 7000;
export const AUTONOMOUS_MAX_DELAY_MS = 14500;

/** Trim poke timestamps to those inside the rolling window and append `nowMs`. */
export function recordPokeTimestamps(
  previous: readonly number[],
  nowMs: number,
  windowMs = POKE_WINDOW_MS,
): number[] {
  const cutoff = nowMs - windowMs;
  const kept = previous.filter((ts) => Number.isFinite(ts) && ts >= cutoff && ts <= nowMs);
  kept.push(nowMs);
  return kept.slice(-8);
}

/**
 * Escalating reaction when the user clicks/pokes an agent head:
 * 1st tap: happy/delighted pat
 * 2nd tap: startled jump
 * 3rd-4th rapid taps: angry puff + spiky glare
 * 5th+ rapid taps: sassy disdainful glare
 */
export function pokeReactionCue(recentPokeCount: number, gentle = false): VisiReactionCue {
  const count = Math.max(1, Math.floor(recentPokeCount));
  if (gentle) {
    if (count >= 4) {
      return { feeling: 'unsure', holdSec: 2.2, label: 'Hmm?' };
    }
    return { feeling: 'warm', holdSec: 2.2, label: 'Warm' };
  }
  if (count === 1) {
    return { feeling: 'delighted', holdSec: 2.4, label: 'Happy!', accent: 'up-nod' };
  }
  if (count === 2) {
    return { feeling: 'startled', holdSec: 2.0, label: 'Hey!', accent: 'tilt' };
  }
  if (count <= 4) {
    return { feeling: 'angry', holdSec: 3.4, label: 'Stop poking!', accent: 'shake' };
  }
  return { feeling: 'disdainful', holdSec: 3.6, label: 'Hmph.', accent: 'glance' };
}

/** Throttled reaction when the pointer moves onto an agent face. */
export function hoverReactionCue(
  nowMs: number,
  lastHoverMs: number,
  hoverCount: number,
  gentle = false,
): VisiReactionCue | null {
  if (nowMs - lastHoverMs < HOVER_COOLDOWN_MS) return null;
  if (gentle) {
    return { feeling: 'warm', holdSec: 2.2, label: 'Noticed you' };
  }
  return hoverCount % 2 === 0
    ? { feeling: 'curious', holdSec: 2.4, label: 'Curious', accent: 'tilt' }
    : { feeling: 'warm', holdSec: 2.2, label: 'Hi there!', accent: 'soft-nod' };
}

/** Reaction when the cursor swipes quickly across the agent's face. */
export function fastSwipeReactionCue(
  speedPxPerSec: number,
  nowMs: number,
  lastSwipeMs: number,
  gentle = false,
): VisiReactionCue | null {
  if (gentle || !Number.isFinite(speedPxPerSec)) return null;
  if (speedPxPerSec < FAST_SWIPE_PX_PER_SEC) return null;
  if (nowMs - lastSwipeMs < 3200) return null;
  return { feeling: 'startled', holdSec: 1.9, label: 'Whoa!', accent: 'tilt' };
}

const AUTONOMOUS_LABELS: Readonly<Record<VisiRestingMood, string>> = {
  calm: 'Calm',
  warm: 'Warm',
  curious: 'Curious',
  delighted: 'Playful',
  startled: 'Alert',
  angry: 'Grumpy',
  unsure: 'Thinking…',
  deflated: 'Sleepy',
  docile: 'Dreamy',
  disdainful: 'Sassy',
  neutral: 'Idle',
};

const AUTONOMOUS_POOL: readonly VisiRestingMood[] = [
  'curious',
  'warm',
  'docile',
  'delighted',
  'unsure',
  'calm',
  'neutral',
  'disdainful',
  'startled',
  'angry',
  'deflated',
];

const FEISTY_POOL: readonly VisiRestingMood[] = [
  'angry',
  'disdainful',
  'curious',
  'startled',
  'unsure',
  'warm',
];

/**
 * Picks a natural autonomous daydreaming moment for a `lively` idle agent so
 * it feels alive without getting stuck on one emotion.
 */
export function pickAutonomousCue(
  restingMood: VisiRestingMood,
  random: () => number = Math.random,
): VisiReactionCue & { nextDelayMs: number } {
  const r = Math.min(0.999999, Math.max(0, Number.isFinite(random()) ? random() : 0));
  const rDelay = Math.min(0.999999, Math.max(0, Number.isFinite(random()) ? random() : 0.5));
  const basePool =
    restingMood === 'angry' || restingMood === 'disdainful'
      ? FEISTY_POOL
      : AUTONOMOUS_POOL;
  const candidates = basePool.filter((m) => m !== restingMood);
  const pool = candidates.length > 0 ? candidates : basePool;
  const feeling = pool[Math.floor(r * pool.length)] ?? 'curious';
  const holdSec = feeling === 'angry' || feeling === 'startled' ? 2.6 : 3.4;
  const nextDelayMs = Math.round(
    AUTONOMOUS_MIN_DELAY_MS + rDelay * (AUTONOMOUS_MAX_DELAY_MS - AUTONOMOUS_MIN_DELAY_MS),
  );
  return {
    feeling,
    holdSec,
    label: AUTONOMOUS_LABELS[feeling],
    nextDelayMs,
  };
}
