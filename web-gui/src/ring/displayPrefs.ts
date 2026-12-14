// Shared UI display preferences + live Ring run stage sync for Developer Mode StatusBar.
import { useEffect, useState } from 'react';

export type ReasoningDisplay = 'off' | 'on';
export type ToolActivityDisplay = 'off' | 'summary' | 'full';

export interface RingDisplayPrefs {
  developerMode: boolean;
  reasoning: ReasoningDisplay;
  toolActivity: ToolActivityDisplay;
}

export interface NotchPrefs {
  enabled: boolean;
  monitor: string;
  autoHideIdle: boolean;
  hotkey: string;
  expandForApprovals: boolean;
  showClipboardChip: boolean;
  edgeGlow: boolean;
}

export interface LiveRingStage {
  label: string;
  status: string;
}

const DEV_KEY = 'maos:dev-mode';
const REASONING_KEY = 'maos:ring:reasoning';
const TOOL_KEY = 'maos:ring:tool-activity';
const NOTCH_ENABLED_KEY = 'maos:notch:enabled';
const NOTCH_MONITOR_KEY = 'maos:notch:monitor';
const NOTCH_AUTOHIDE_KEY = 'maos:notch:autohide';
const NOTCH_HOTKEY_KEY = 'maos:notch:hotkey';
const NOTCH_EXPAND_APPROVALS_KEY = 'maos:notch:expand-approvals';
const NOTCH_CLIPBOARD_CHIP_KEY = 'maos:notch:clipboard-chip';
const NOTCH_EDGE_GLOW_KEY = 'maos:notch:edge-glow';
const DEFAULT_NOTCH_HOTKEY = 'Ctrl+Alt+Space';
const PREFS_EVENT = 'maos:display-prefs-changed';
const STAGE_EVENT = 'maos:ring-stage-changed';

let currentStage: LiveRingStage | null = null;

function readBool(key: string, fallback: boolean): boolean {
  try {
    const v = localStorage.getItem(key);
    if (v === '1' || v === 'true') return true;
    if (v === '0' || v === 'false') return false;
  } catch {
    // ignore
  }
  return fallback;
}

function readStr<T extends string>(key: string, allowed: readonly T[], fallback: T): T {
  try {
    const v = localStorage.getItem(key) as T | null;
    if (v && allowed.includes(v)) return v;
  } catch {
    // ignore
  }
  return fallback;
}

export function getDisplayPrefs(): RingDisplayPrefs {
  return {
    developerMode: readBool(DEV_KEY, false),
    reasoning: readStr(REASONING_KEY, ['off', 'on'] as const, 'off'),
    toolActivity: readStr(TOOL_KEY, ['off', 'summary', 'full'] as const, 'summary'),
  };
}

export function getNotchPrefs(): NotchPrefs {
  let monitor = 'main';
  let hotkey = DEFAULT_NOTCH_HOTKEY;
  try {
    const raw = localStorage.getItem(NOTCH_MONITOR_KEY);
    if (raw && raw.trim()) monitor = raw.trim().slice(0, 64);
    const rawKey = localStorage.getItem(NOTCH_HOTKEY_KEY);
    if (rawKey && rawKey.trim()) hotkey = rawKey.trim().slice(0, 48);
  } catch {
    // ignore
  }
  return {
    enabled: readBool(NOTCH_ENABLED_KEY, true),
    monitor,
    autoHideIdle: readBool(NOTCH_AUTOHIDE_KEY, false),
    hotkey,
    expandForApprovals: readBool(NOTCH_EXPAND_APPROVALS_KEY, true),
    showClipboardChip: readBool(NOTCH_CLIPBOARD_CHIP_KEY, true),
    edgeGlow: readBool(NOTCH_EDGE_GLOW_KEY, true),
  };
}

export function setNotchPrefs(patch: Partial<NotchPrefs>): void {
  try {
    if (patch.enabled !== undefined) {
      localStorage.setItem(NOTCH_ENABLED_KEY, patch.enabled ? '1' : '0');
    }
    if (patch.monitor !== undefined) {
      localStorage.setItem(NOTCH_MONITOR_KEY, patch.monitor);
    }
    if (patch.autoHideIdle !== undefined) {
      localStorage.setItem(NOTCH_AUTOHIDE_KEY, patch.autoHideIdle ? '1' : '0');
    }
    if (patch.hotkey !== undefined) {
      const cleaned = patch.hotkey.trim() || DEFAULT_NOTCH_HOTKEY;
      localStorage.setItem(NOTCH_HOTKEY_KEY, cleaned.slice(0, 48));
    }
    if (patch.expandForApprovals !== undefined) {
      localStorage.setItem(NOTCH_EXPAND_APPROVALS_KEY, patch.expandForApprovals ? '1' : '0');
    }
    if (patch.showClipboardChip !== undefined) {
      localStorage.setItem(NOTCH_CLIPBOARD_CHIP_KEY, patch.showClipboardChip ? '1' : '0');
    }
    if (patch.edgeGlow !== undefined) {
      localStorage.setItem(NOTCH_EDGE_GLOW_KEY, patch.edgeGlow ? '1' : '0');
    }
  } catch {
    // ignore
  }
  window.dispatchEvent(new CustomEvent(PREFS_EVENT));
  void notifyNotchConfig();
}

async function notifyNotchConfig(): Promise<boolean> {
  try {
    const w = window as unknown as { __TAURI__?: { core?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } } };
    const core = w.__TAURI__?.core;
    if (!core) return false;
    const prefs = getNotchPrefs();
    await core.invoke('notch_set_config', {
      enabled: prefs.enabled,
      monitorMode: prefs.monitor,
      autoHideWhenIdle: prefs.autoHideIdle,
      hotkey: prefs.hotkey,
      expandForApprovals: prefs.expandForApprovals,
      showClipboardChip: prefs.showClipboardChip,
    });
    return true;
  } catch {
    return false;
  }
}

export function useNotchPrefs(): [NotchPrefs, (patch: Partial<NotchPrefs>) => void] {
  const [prefs, setPrefs] = useState<NotchPrefs>(() => getNotchPrefs());
  useEffect(() => {
    const sync = () => setPrefs(getNotchPrefs());
    window.addEventListener(PREFS_EVENT, sync);
    window.addEventListener('storage', sync);
    return () => {
      window.removeEventListener(PREFS_EVENT, sync);
      window.removeEventListener('storage', sync);
    };
  }, []);
  return [prefs, setNotchPrefs];
}

export function setDisplayPrefs(patch: Partial<RingDisplayPrefs>): void {
  try {
    if (patch.developerMode !== undefined) {
      localStorage.setItem(DEV_KEY, patch.developerMode ? '1' : '0');
    }
    if (patch.reasoning !== undefined) {
      localStorage.setItem(REASONING_KEY, patch.reasoning);
    }
    if (patch.toolActivity !== undefined) {
      localStorage.setItem(TOOL_KEY, patch.toolActivity);
    }
  } catch {
    // ignore
  }
  window.dispatchEvent(new CustomEvent(PREFS_EVENT));
}

export function seedDisplayPrefsFromConfig(cfg?: {
  reasoning?: string;
  tool_activity?: string;
  developer_mode?: boolean;
}): void {
  if (!cfg) return;
  try {
    if (localStorage.getItem(DEV_KEY) === null && typeof cfg.developer_mode === 'boolean') {
      localStorage.setItem(DEV_KEY, cfg.developer_mode ? '1' : '0');
    }
    if (localStorage.getItem(REASONING_KEY) === null && (cfg.reasoning === 'off' || cfg.reasoning === 'on')) {
      localStorage.setItem(REASONING_KEY, cfg.reasoning);
    }
    if (
      localStorage.getItem(TOOL_KEY) === null &&
      (cfg.tool_activity === 'off' || cfg.tool_activity === 'summary' || cfg.tool_activity === 'full')
    ) {
      localStorage.setItem(TOOL_KEY, cfg.tool_activity);
    }
  } catch {
    // ignore
  }
  window.dispatchEvent(new CustomEvent(PREFS_EVENT));
}

export function useDisplayPrefs(): [RingDisplayPrefs, (patch: Partial<RingDisplayPrefs>) => void] {
  const [prefs, setPrefs] = useState<RingDisplayPrefs>(() => getDisplayPrefs());
  useEffect(() => {
    const sync = () => setPrefs(getDisplayPrefs());
    window.addEventListener(PREFS_EVENT, sync);
    window.addEventListener('storage', sync);
    return () => {
      window.removeEventListener(PREFS_EVENT, sync);
      window.removeEventListener('storage', sync);
    };
  }, []);
  return [prefs, setDisplayPrefs];
}

export function publishRingStage(stage: LiveRingStage | null): void {
  currentStage = stage;
  window.dispatchEvent(new CustomEvent(STAGE_EVENT));
}

export function useLiveRingStage(): LiveRingStage | null {
  const [stage, setStage] = useState<LiveRingStage | null>(() => currentStage);
  useEffect(() => {
    const sync = () => setStage(currentStage);
    window.addEventListener(STAGE_EVENT, sync);
    return () => window.removeEventListener(STAGE_EVENT, sync);
  }, []);
  return stage;
}

export interface IslandStateSnapshot {
  workingCoworker: {
    id: string;
    name: string;
    initials: string;
    color?: string;
    glyph?: 'analyst' | 'monitor' | 'writer' | 'librarian' | 'specialist' | 'monogram';
    stepLabel?: string;
  } | null;
  needsYouCount: number;
  routineUpdates: number;
}

const ISLAND_EVENT = 'maos:island-state-changed';
const ISLAND_ACTIVATE_EVENT = 'maos:island-activate';

let currentIsland: IslandStateSnapshot = {
  workingCoworker: null,
  needsYouCount: 0,
  routineUpdates: 0,
};

export function publishIslandState(snapshot: IslandStateSnapshot): void {
  currentIsland = snapshot;
  window.dispatchEvent(new CustomEvent(ISLAND_EVENT));
}

export function useIslandState(): IslandStateSnapshot {
  const [snap, setSnap] = useState<IslandStateSnapshot>(() => currentIsland);
  useEffect(() => {
    const sync = () => setSnap(currentIsland);
    window.addEventListener(ISLAND_EVENT, sync);
    return () => window.removeEventListener(ISLAND_EVENT, sync);
  }, []);
  return snap;
}

export function requestActivateIsland(coworkerId?: string): void {
  window.dispatchEvent(new CustomEvent(ISLAND_ACTIVATE_EVENT, { detail: { coworkerId } }));
}

export function onActivateIsland(handler: (coworkerId?: string) => void): () => void {
  const fn = (e: Event) => {
    const detail = (e as CustomEvent<{ coworkerId?: string }>).detail;
    handler(detail?.coworkerId);
  };
  window.addEventListener(ISLAND_ACTIVATE_EVENT, fn);
  return () => window.removeEventListener(ISLAND_ACTIVATE_EVENT, fn);
}
