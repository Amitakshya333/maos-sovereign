// Pure VISI look preferences & catalog (zero top-level DOM imports so `node --test` can import it).
import { useMemo, useSyncExternalStore } from 'react';
import { BODY_NAMES, type BodyName } from '../vendor/visi/core/parts/bodies.ts';
import { allowed, FIGURES, type FigureName } from '../vendor/visi/core/parts/figure.ts';
import { HEAD_NAMES, type HeadName } from '../vendor/visi/core/parts/heads.ts';

export type VisiHeadName = HeadName;

export type VisiColorId =
  | 'auto'
  | 'blue'
  | 'cyan'
  | 'teal'
  | 'emerald'
  | 'lime'
  | 'amber'
  | 'orange'
  | 'coral'
  | 'pink'
  | 'violet'
  | 'indigo'
  | 'slate';

export type VisiRestingMood =
  | 'calm'
  | 'warm'
  | 'curious'
  | 'delighted'
  | 'startled'
  | 'angry'
  | 'unsure'
  | 'deflated'
  | 'docile'
  | 'disdainful'
  | 'neutral';

export type VisiSurface = 'smooth' | 'soft' | 'fluffy';
export type VisiReaction = 'lively' | 'gentle' | 'still';

export interface VisiLook {
  head: VisiHeadName;
  color: VisiColorId;
  restingMood: VisiRestingMood;
  surface: VisiSurface;
  reaction: VisiReaction;
}

export interface VisiHeadMeta {
  id: VisiHeadName;
  label: string;
  description: string;
}

export interface VisiColorMeta {
  id: VisiColorId;
  label: string;
  /** Shader tint passed to VISI `colours.tint` (undefined = mood-driven auto palette). */
  tint?: string;
  /** CSS design-token reference for UI swatches and soft avatar glow (zero raw hex in CSS). */
  token: string;
}

export interface VisiMoodMeta {
  id: VisiRestingMood;
  label: string;
}

export interface VisiSurfaceMeta {
  id: VisiSurface;
  label: string;
  spikiness: number;
}

export interface VisiReactionMeta {
  id: VisiReaction;
  label: string;
  followPointer: boolean;
  ballWhileWorking: boolean;
  still: boolean;
  gentleAccents: boolean;
}

export const VISI_LOOKS_KEY = 'maos:visi:looks';
export const VISI_LOOKS_EVENT = 'maos:visi-looks-changed';

export const VISI_HEADS: readonly VisiHeadMeta[] = [
  { id: 'small', label: 'Orb', description: 'Round with wide-set eyes' },
  { id: 'capsule', label: 'Capsule', description: 'Tall pill silhouette' },
  { id: 'big', label: 'Fluff', description: 'Big bright eyes' },
  { id: 'block', label: 'Bot', description: 'Rounded cube with bar eyes' },
  { id: 'pebble', label: 'Pebble', description: 'Soft wide pebble' },
  { id: 'drop', label: 'Spark', description: 'Pointed teardrop crown' },
  { id: 'dome', label: 'Dome', description: 'Smooth dome with round eyes' },
  { id: 'loaf', label: 'Loaf', description: 'Plump wide loaf' },
] as const;

export const VISI_COLORS: readonly VisiColorMeta[] = [
  { id: 'auto', label: 'Auto', token: 'var(--accent)' },
  { id: 'blue', label: 'Blue', tint: '#3b82f6', token: 'var(--avatar-blue)' },
  { id: 'cyan', label: 'Cyan', tint: '#06b6d4', token: 'var(--avatar-cyan)' },
  { id: 'teal', label: 'Teal', tint: '#14b8a6', token: 'var(--avatar-teal)' },
  { id: 'emerald', label: 'Emerald', tint: '#10b981', token: 'var(--avatar-emerald)' },
  { id: 'lime', label: 'Lime', tint: '#84cc16', token: 'var(--avatar-lime)' },
  { id: 'amber', label: 'Amber', tint: '#f59e0b', token: 'var(--avatar-amber)' },
  { id: 'orange', label: 'Orange', tint: '#f97316', token: 'var(--avatar-orange)' },
  { id: 'coral', label: 'Coral', tint: '#f43f5e', token: 'var(--avatar-rose)' },
  { id: 'pink', label: 'Pink', tint: '#ec4899', token: 'var(--avatar-pink)' },
  { id: 'violet', label: 'Violet', tint: '#8b5cf6', token: 'var(--avatar-violet)' },
  { id: 'indigo', label: 'Indigo', tint: '#6366f1', token: 'var(--avatar-indigo)' },
  { id: 'slate', label: 'Slate', tint: '#64748b', token: 'var(--avatar-slate)' },
] as const;

export const VISI_MOODS: readonly VisiMoodMeta[] = [
  { id: 'calm', label: 'Calm' },
  { id: 'warm', label: 'Warm' },
  { id: 'curious', label: 'Curious' },
  { id: 'delighted', label: 'Delighted' },
  { id: 'startled', label: 'Startled' },
  { id: 'angry', label: 'Angry' },
  { id: 'unsure', label: 'Unsure' },
  { id: 'deflated', label: 'Sleepy' },
  { id: 'docile', label: 'Docile' },
  { id: 'disdainful', label: 'Sassy' },
  { id: 'neutral', label: 'Neutral' },
] as const;

export const VISI_SURFACES: readonly VisiSurfaceMeta[] = [
  { id: 'smooth', label: 'Smooth', spikiness: 0 },
  { id: 'soft', label: 'Soft', spikiness: 0.38 },
  { id: 'fluffy', label: 'Fluffy', spikiness: 0.78 },
] as const;

export const VISI_REACTIONS: readonly VisiReactionMeta[] = [
  {
    id: 'lively',
    label: 'Lively',
    followPointer: true,
    ballWhileWorking: true,
    still: false,
    gentleAccents: false,
  },
  {
    id: 'gentle',
    label: 'Gentle',
    followPointer: true,
    ballWhileWorking: false,
    still: false,
    gentleAccents: true,
  },
  {
    id: 'still',
    label: 'Still',
    followPointer: false,
    ballWhileWorking: false,
    still: true,
    gentleAccents: true,
  },
] as const;

const HEAD_SET = new Set<string>(HEAD_NAMES);
const COLOR_BY_ID = new Map<string, VisiColorMeta>(VISI_COLORS.map((c) => [c.id, c]));
const MOOD_SET = new Set<string>(VISI_MOODS.map((m) => m.id));
const SURFACE_BY_ID = new Map<string, VisiSurfaceMeta>(VISI_SURFACES.map((s) => [s.id, s]));
const REACTION_BY_ID = new Map<string, VisiReactionMeta>(VISI_REACTIONS.map((r) => [r.id, r]));

// Preferred rounded heads for automatic coworker defaults (capsule remains selectable).
const AUTO_HEAD_POOL: readonly VisiHeadName[] = [
  'small',
  'big',
  'pebble',
  'dome',
  'block',
  'drop',
  'loaf',
];

const AUTO_COLOR_POOL: readonly VisiColorId[] = [
  'teal',
  'indigo',
  'emerald',
  'amber',
  'blue',
  'violet',
  'cyan',
  'coral',
  'pink',
  'orange',
  'lime',
];

const AUTO_MOOD_POOL: readonly VisiRestingMood[] = [
  'warm',
  'calm',
  'curious',
  'docile',
  'delighted',
  'neutral',
];

const NAMED_DEFAULTS: Readonly<Record<string, VisiLook>> = {
  lead: { head: 'big', color: 'teal', restingMood: 'warm', surface: 'soft', reaction: 'lively' },
  dive: { head: 'small', color: 'cyan', restingMood: 'curious', surface: 'smooth', reaction: 'lively' },
  analyst: { head: 'dome', color: 'indigo', restingMood: 'curious', surface: 'smooth', reaction: 'lively' },
  monitor: { head: 'block', color: 'emerald', restingMood: 'calm', surface: 'soft', reaction: 'lively' },
  writer: { head: 'pebble', color: 'amber', restingMood: 'warm', surface: 'fluffy', reaction: 'lively' },
  librarian: { head: 'drop', color: 'blue', restingMood: 'docile', surface: 'smooth', reaction: 'gentle' },
  engineer: { head: 'loaf', color: 'violet', restingMood: 'neutral', surface: 'soft', reaction: 'lively' },
};

/** Guaranteed-allowed body pairing for any VISI head so `createVisi` never throws. */
export function pairForHead(head: VisiHeadName): BodyName {
  const safeHead: VisiHeadName = HEAD_SET.has(head) ? head : 'big';
  const figureValues = Object.values(FIGURES) as readonly { head: HeadName; body: BodyName }[];
  const named = figureValues.find((f) => f.head === safeHead && allowed(safeHead, f.body));
  if (named) return named.body;
  const fallback = BODY_NAMES.find((body) => allowed(safeHead, body));
  if (!fallback) {
    throw new Error(`visiPrefs: no compatible body found for head "${safeHead}"`);
  }
  return fallback;
}

/** Maps a legacy VISI figure name to its head shape when no explicit head/coworkerId is given. */
export function headForFigure(figure?: string): VisiHeadName | undefined {
  if (!figure) return undefined;
  if (Object.prototype.hasOwnProperty.call(FIGURES, figure)) {
    return FIGURES[figure as FigureName].head;
  }
  return undefined;
}

function hashString(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

function normalizeId(id?: string): string {
  const trimmed = (id ?? 'lead').trim().toLowerCase();
  return trimmed || 'lead';
}

export function clampSpikiness(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.min(1, Math.max(0, value));
}

export function spikinessForSurface(surface: VisiSurface): number {
  return clampSpikiness(SURFACE_BY_ID.get(surface)?.spikiness ?? 0.38);
}

export function resolveVisiTint(color: VisiColorId): string | undefined {
  return COLOR_BY_ID.get(color)?.tint;
}

export function visiColoursOption(color: VisiColorId): { tint: string } | undefined {
  const tint = resolveVisiTint(color);
  return tint ? { tint } : undefined;
}

export function visiColorToken(color: VisiColorId): string | undefined {
  if (color === 'auto') return undefined;
  return COLOR_BY_ID.get(color)?.token;
}

export function reactionMeta(reaction: VisiReaction): VisiReactionMeta {
  return REACTION_BY_ID.get(reaction) ?? VISI_REACTIONS[0];
}

export function defaultVisiLook(id?: string): VisiLook {
  const key = normalizeId(id);
  const preset = NAMED_DEFAULTS[key];
  if (preset) return { ...preset };
  const h = hashString(key);
  return {
    head: AUTO_HEAD_POOL[h % AUTO_HEAD_POOL.length],
    color: AUTO_COLOR_POOL[(h >>> 4) % AUTO_COLOR_POOL.length],
    restingMood: AUTO_MOOD_POOL[(h >>> 9) % AUTO_MOOD_POOL.length],
    surface: (['smooth', 'soft', 'fluffy'] as const)[(h >>> 13) % 3],
    reaction: 'lively',
  };
}

export function sanitizeVisiLook(
  input: Partial<Record<keyof VisiLook, unknown>> | null | undefined,
  fallback: VisiLook,
): VisiLook {
  if (!input || typeof input !== 'object') return { ...fallback };
  return {
    head: typeof input.head === 'string' && HEAD_SET.has(input.head)
      ? (input.head as VisiHeadName)
      : fallback.head,
    color: typeof input.color === 'string' && COLOR_BY_ID.has(input.color)
      ? (input.color as VisiColorId)
      : fallback.color,
    restingMood: typeof input.restingMood === 'string' && MOOD_SET.has(input.restingMood)
      ? (input.restingMood as VisiRestingMood)
      : fallback.restingMood,
    surface: typeof input.surface === 'string' && SURFACE_BY_ID.has(input.surface)
      ? (input.surface as VisiSurface)
      : fallback.surface,
    reaction: typeof input.reaction === 'string' && REACTION_BY_ID.has(input.reaction)
      ? (input.reaction as VisiReaction)
      : fallback.reaction,
  };
}

export function visiLookKey(
  look: Pick<VisiLook, 'head' | 'color' | 'restingMood' | 'surface'>,
): string {
  return `${look.head}|${look.color}|${look.restingMood}|${look.surface}`;
}

function serializeLook(look: VisiLook): string {
  return `${look.head}|${look.color}|${look.restingMood}|${look.surface}|${look.reaction}`;
}

function parseSerializedLook(raw: string, fallback: VisiLook): VisiLook {
  const [head, color, restingMood, surface, reaction] = raw.split('|');
  return sanitizeVisiLook({ head, color, restingMood, surface, reaction }, fallback);
}

function readStorageMap(): Record<string, Partial<VisiLook>> {
  try {
    if (typeof window === 'undefined' || !window.localStorage) return {};
    const raw = window.localStorage.getItem(VISI_LOOKS_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    return parsed as Record<string, Partial<VisiLook>>;
  } catch {
    return {};
  }
}

function writeStorageMap(map: Record<string, Partial<VisiLook>>): void {
  try {
    if (typeof window === 'undefined' || !window.localStorage) return;
    window.localStorage.setItem(VISI_LOOKS_KEY, JSON.stringify(map));
  } catch {
    // Storage may be disabled or full; fail quietly.
  }
}

function emitChanged(id: string): void {
  try {
    if (typeof window === 'undefined') return;
    window.dispatchEvent(new CustomEvent(VISI_LOOKS_EVENT, { detail: { id } }));
  } catch {
    // EventTarget may be unavailable in non-browser runtimes.
  }
}

export function getVisiLook(id: string): VisiLook {
  const key = normalizeId(id);
  const base = defaultVisiLook(key);
  const map = readStorageMap();
  return sanitizeVisiLook(map[key], base);
}

export function setVisiLook(id: string, patch: Partial<VisiLook>): VisiLook {
  const key = normalizeId(id);
  const current = getVisiLook(key);
  const next = sanitizeVisiLook({ ...current, ...patch }, current);
  const map = readStorageMap();
  map[key] = next;
  writeStorageMap(map);
  emitChanged(key);
  return next;
}

export function resetVisiLook(id: string): VisiLook {
  const key = normalizeId(id);
  const map = readStorageMap();
  if (Object.prototype.hasOwnProperty.call(map, key)) {
    delete map[key];
    writeStorageMap(map);
  }
  emitChanged(key);
  return defaultVisiLook(key);
}

export function subscribeVisiLooks(listener: () => void): () => void {
  if (typeof window === 'undefined' || typeof window.addEventListener !== 'function') {
    return () => {};
  }
  const onLocal = () => listener();
  const onStorage = (evt: StorageEvent) => {
    if (evt.key === null || evt.key === VISI_LOOKS_KEY) listener();
  };
  window.addEventListener(VISI_LOOKS_EVENT, onLocal);
  window.addEventListener('storage', onStorage);
  return () => {
    window.removeEventListener(VISI_LOOKS_EVENT, onLocal);
    window.removeEventListener('storage', onStorage);
  };
}

export function useVisiLook(id: string): VisiLook {
  const key = normalizeId(id);
  const raw = useSyncExternalStore(
    subscribeVisiLooks,
    () => serializeLook(getVisiLook(key)),
    () => serializeLook(defaultVisiLook(key)),
  );
  return useMemo(() => parseSerializedLook(raw, defaultVisiLook(key)), [raw, key]);
}
