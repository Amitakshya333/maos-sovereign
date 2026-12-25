// Pure Dive island state machine over CONTRACTS section 3 SSE events.
// No DOM, no fetch: node --test covers this file directly (diveModel.test.mjs).

import type {
  DiveActionEvent,
  DiveConfirmEvent,
  DiveDoneEvent,
  DiveMode,
  DivePhase,
  DiveStreamEvent,
} from './diveTypes';

export interface DiveActionEntry {
  seq: number;
  verb: string;
  human: string;
  rawLine: string;
  gateVerdict: string;
  outcome: string;
  ts: string;
}

export interface DiveConfirmState {
  approvalId: string;
  scope: string;
  verb: string | null;
  summary: string;
  targetApp: string;
  targetName: string | null;
  reason: string;
  riskTier: string;
  countdownS: number;
  allowAlways: boolean;
  expiresAt: string;
}

export interface DiveDoneState {
  status: string;
  modelClaim: string;
  modelSummary: string | null;
  verified: boolean | null;
  verifyReason: string | null;
  turns: number;
  elapsedMs: number;
  modelSwaps: number;
}

export interface DiveIslandState {
  phase: DivePhase;
  runId: string | null;
  mode: DiveMode;
  targetApp: string | null;
  turn: number;
  maxTurns: number;
  leaseExpiresAt: string | null;
  reason: string | null;
  captionText: string;
  captionFinal: string;
  captionEngine: string;
  captionConfidence: number | null;
  actions: DiveActionEntry[];
  confirm: DiveConfirmState | null;
  done: DiveDoneState | null;
}

const MAX_ACTION_HISTORY = 24;

export const DIVE_TTS_MUTED_KEY = 'maos:dive:tts-muted';

export interface DiveStarterChip {
  id: string;
  label: string;
  prompt: string;
}

export const DIVE_STARTER_CHIPS: readonly DiveStarterChip[] = [
  { id: 'open-calculator', label: 'Open Calculator', prompt: 'Open Calculator.' },
  { id: 'open-file-manager', label: 'Open File Manager', prompt: 'Open File Manager.' },
  { id: 'read-screen', label: 'Read screen', prompt: 'Read what is on the screen.' },
];

/** Clean a wire target app name: trim, strip trailing `.exe`, hide the frame host. */
function cleanTargetAppName(targetApp: string | null | undefined): string | null {
  const clean = (targetApp ?? '').trim().replace(/\.exe$/i, '').trim();
  if (!clean || /^applicationframehost$/i.test(clean)) return null;
  return clean;
}

/**
 * Compact Auto target pill label.
 * Auto mode: `Auto · Calculator`, or `Auto · follows your task` when no app
 * is resolved yet. Manual override drops the Auto prefix (`notepad`).
 */
export function formatAutoTargetLabel(
  targetApp: string | null | undefined,
  manualOverride = false,
): string {
  const clean = cleanTargetAppName(targetApp);
  if (manualOverride) return clean ?? 'Open window';
  return clean ? `Auto · ${clean}` : 'Auto · follows your task';
}

/** Window handle to send on run start: omitted (undefined) in Auto mode. */
export function resolveTargetHwndPayload(
  manualOverride: boolean,
  selectedHwnd: number | null | undefined,
): number | undefined {
  if (!manualOverride) return undefined;
  if (typeof selectedHwnd !== 'number' || !Number.isFinite(selectedHwnd) || selectedHwnd <= 0) {
    return undefined;
  }
  return selectedHwnd;
}

/** Keep only the most recent `max` continuous-session steps (default 4), deduping consecutive repeats. */
export function capSessionSteps(
  steps: readonly string[] | null | undefined,
  max = 4,
): string[] {
  if (!Array.isArray(steps) || max <= 0) return [];
  const deduped: string[] = [];
  for (const raw of steps) {
    const trimmed = raw.trim();
    if (!trimmed) continue;
    const prev = deduped[deduped.length - 1];
    if (prev && prev.toLowerCase() === trimmed.toLowerCase()) continue;
    deduped.push(trimmed);
  }
  return deduped.slice(-max);
}

export interface FormattedTargetWindow {
  label: string;
  title: string;
}

/**
 * Format a window option for the Target dropdown:
 * - strips trailing `.exe`
 * - hides raw `ApplicationFrameHost` wrapper noise when the title is descriptive
 * - keeps the full window title (with clean app name when distinct) for hover tooltips
 */
export function formatTargetWindowOption(w: {
  app: string;
  title: string;
}): FormattedTargetWindow {
  const cleanTitle = (w.title || '').trim();
  const cleanApp = (w.app || '')
    .trim()
    .replace(/\.exe$/i, '')
    .trim();
  const isFrameHost = /^applicationframehost$/i.test(cleanApp);

  if (!cleanTitle) {
    const fallback = isFrameHost || !cleanApp ? 'Open window' : cleanApp;
    return { label: fallback, title: fallback };
  }

  if (!cleanApp || isFrameHost) {
    return { label: cleanTitle, title: cleanTitle };
  }

  const titleLower = cleanTitle.toLowerCase();
  const appLower = cleanApp.toLowerCase();
  if (titleLower.includes(appLower)) {
    return { label: cleanTitle, title: cleanTitle };
  }

  return {
    label: `${cleanTitle} (${cleanApp})`,
    title: `${cleanTitle} — ${cleanApp}`,
  };
}

/** Plain-English outcome summary line shown in the Dive card. */
export function formatOutcomeSummary(done: DiveDoneState | null, phaseLabel: string): string {
  if (!done) return '';
  const base =
    done.status === 'done' || done.status === 'done_unverified'
      ? done.modelSummary ?? done.verifyReason ?? 'Finished.'
      : done.modelSummary ?? done.verifyReason ?? phaseLabel;
  if (done.verified === false && done.verifyReason && done.modelSummary) {
    return `${base} (${done.verifyReason})`;
  }
  return base;
}

const SECRET_LIKE_RE =
  /\b(?:sk-[a-z0-9_-]{12,}|bearer\s+\S+|ghp_[a-z0-9]{16,}|xox[baprs]-[a-z0-9-]{12,}|[a-f0-9]{32,})\b/i;

/**
 * Privacy-safe spoken summary for the client Replay button.
 * Mirrors the server TTS rule: never speak typed input or secret-like tokens;
 * falls back to a short structural outcome phrase.
 */
export function buildSafeSpokenSummary(state: DiveIslandState, phaseLabel: string): string {
  if (!state.done) return '';
  const hadTyped = state.actions.some(
    (a) => a.verb === 'type' || a.verb === 'type_el',
  );
  const structural = state.targetApp
    ? `${phaseLabel} on ${state.targetApp}.`
    : `${phaseLabel}.`;
  if (hadTyped) {
    return structural;
  }
  const summary = formatOutcomeSummary(state.done, phaseLabel).trim();
  if (!summary || SECRET_LIKE_RE.test(summary)) {
    return structural;
  }
  return summary.length > 220 ? `${summary.slice(0, 217).trimEnd()}…` : summary;
}

/** Inline keyboard hint for the confirm card (never auto-allows on Esc). */
export function confirmKeyboardHint(secondsLeft: number): string {
  return secondsLeft > 0 ? 'Enter Allow · Esc Deny' : 'Time up — Deny';
}

export function initialDiveState(): DiveIslandState {
  return {
    phase: 'idle',
    runId: null,
    mode: 'dry_run',
    targetApp: null,
    turn: 0,
    maxTurns: 8,
    leaseExpiresAt: null,
    reason: null,
    captionText: '',
    captionFinal: '',
    captionEngine: 'whisper',
    captionConfidence: null,
    actions: [],
    confirm: null,
    done: null,
  };
}

function asRecord(data: Record<string, unknown>): Record<string, unknown> {
  return data ?? {};
}

function strOrNull(v: unknown): string | null {
  return typeof v === 'string' ? v : null;
}

function numOr(v: unknown, fallback: number): number {
  return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
}

/** Outcomes-first human line. Never includes raw_line or typed text. */
export function humanizeDiveAction(a: DiveActionEvent): string {
  const target = a.target_name ?? a.target_role ?? null;
  const outcomeWord = (a.outcome || '').replace(/_/g, ' ').trim();
  let line: string;
  switch (a.verb) {
    case 'click':
      line = target ? `Clicked ${target}` : 'Clicked';
      break;
    case 'press':
      line = target ? `Pressed ${target}` : 'Pressed a control';
      break;
    case 'type_el':
      line =
        a.typed_len !== null
          ? `Typed ${a.typed_len} characters into ${target ?? 'the field'}`
          : `Typed into ${target ?? 'the field'}`;
      break;
    case 'type':
      line =
        a.typed_len !== null
          ? `Typed ${a.typed_len} characters`
          : 'Typed';
      break;
    case 'focus':
      line = target ? `Focused ${target}` : 'Focused a control';
      break;
    case 'scroll':
      line = a.human_summary?.trim()
        ? a.human_summary.trim()
        : target
          ? `Scrolled ${target}`
          : 'Scrolled';
      break;
    case 'key':
      line = a.human_summary?.trim() ? a.human_summary.trim() : 'Pressed keys';
      break;
    case 'open':
      line = a.human_summary?.trim()
        ? a.human_summary.trim()
        : target
          ? `Opened ${target}`
          : 'Opened an app';
      break;
    default:
      line = a.human_summary?.trim() ? a.human_summary.trim() : a.verb;
      if (target && !line.includes(target)) line = `${line} ${target}`;
      break;
  }
  if (a.gate_verdict === 'deny') {
    return `Not allowed: ${line} — refused`;
  }
  if (a.gate_verdict === 'confirm' || outcomeWord === 'awaiting confirm') {
    return `${line} — waiting for your confirm`;
  }
  if (outcomeWord === 'applied' || outcomeWord === 'done' || outcomeWord === 'ok') {
    return `${line} — done`;
  }
  if (outcomeWord) {
    return `${line} — ${outcomeWord}`;
  }
  return line;
}

export function applyDiveEvent(state: DiveIslandState, event: DiveStreamEvent): DiveIslandState {
  const d = asRecord(event.data);
  const terminal =
    state.phase === 'idle' ||
    state.phase === 'done' ||
    state.phase === 'stopped' ||
    state.phase === 'could_not';
  switch (event.name) {
    case 'dive_state': {
      const phase = (typeof d.state === 'string' ? d.state : state.phase) as DivePhase;
      const incomingRunId = strOrNull(d.run_id);
      // Local voice dictation starts with run_id=null; reset any finished run remnants.
      if (incomingRunId === null && phase === 'listening') {
        return {
          ...state,
          phase,
          runId: null,
          mode: (typeof d.mode === 'string' ? d.mode : state.mode) as DiveMode,
          targetApp: null,
          turn: 0,
          maxTurns: numOr(d.max_turns, state.maxTurns),
          leaseExpiresAt: null,
          reason: null,
          actions: [],
          confirm: null,
          done: null,
        };
      }
      // Ignore stale stopped/terminal updates from an earlier run while a newer run is active.
      if (
        incomingRunId &&
        state.runId &&
        incomingRunId !== state.runId &&
        !terminal &&
        (phase === 'stopped' || phase === 'done' || phase === 'could_not')
      ) {
        return state;
      }
      const isNewRun = Boolean(incomingRunId && incomingRunId !== state.runId && terminal);
      return {
        ...state,
        phase,
        runId: incomingRunId ?? (phase === 'idle' ? null : state.runId),
        mode: (typeof d.mode === 'string' ? d.mode : state.mode) as DiveMode,
        targetApp: strOrNull(d.target_app),
        turn: numOr(d.turn, isNewRun ? 0 : state.turn),
        maxTurns: numOr(d.max_turns, state.maxTurns),
        leaseExpiresAt: strOrNull(d.lease_expires_at),
        reason: strOrNull(d.reason),
        actions: isNewRun ? [] : state.actions,
        confirm: isNewRun ? null : state.confirm,
        done: phase === 'idle' || isNewRun ? null : state.done,
      };
    }
    case 'dive_caption': {
      const text = typeof d.text === 'string' ? d.text : '';
      const isFinal = d.is_final === true;
      const engine = d.engine === 'typed' ? 'typed' : 'whisper';
      return {
        ...state,
        captionText: text,
        captionFinal: isFinal ? text : state.captionFinal,
        captionEngine: engine,
        captionConfidence: typeof d.confidence === 'number' ? d.confidence : null,
      };
    }
    case 'dive_action': {
      const action = d as unknown as DiveActionEvent;
      if (
        typeof action.run_id === 'string' &&
        state.runId &&
        action.run_id !== state.runId &&
        !terminal
      ) {
        return state;
      }
      const entry: DiveActionEntry = {
        seq: numOr(action.seq, state.actions.length),
        verb: typeof action.verb === 'string' ? action.verb : '',
        human: humanizeDiveAction(action),
        rawLine: typeof action.raw_line === 'string' ? action.raw_line : '',
        gateVerdict: typeof action.gate_verdict === 'string' ? action.gate_verdict : '',
        outcome: typeof action.outcome === 'string' ? action.outcome : '',
        ts: typeof action.ts === 'string' ? action.ts : '',
      };
      const actions = [...state.actions, entry].slice(-MAX_ACTION_HISTORY);
      return { ...state, actions };
    }
    case 'dive_confirm': {
      const c = d as unknown as DiveConfirmEvent;
      const incomingRunId = strOrNull(c.run_id);
      if (incomingRunId && state.runId && incomingRunId !== state.runId && !terminal) {
        return state;
      }
      const confirm: DiveConfirmState = {
        approvalId: typeof c.approval_id === 'string' ? c.approval_id : '',
        scope: typeof c.scope === 'string' ? c.scope : 'action',
        verb: strOrNull(c.verb),
        summary: typeof c.summary === 'string' ? c.summary : '',
        targetApp: typeof c.target_app === 'string' ? c.target_app : '',
        targetName: strOrNull(c.target_name),
        reason: typeof c.reason === 'string' ? c.reason : '',
        riskTier: typeof c.risk_tier === 'string' ? c.risk_tier : 'standard',
        countdownS: numOr(c.countdown_s, 15),
        allowAlways: c.allow_always === true,
        expiresAt: typeof c.expires_at === 'string' ? c.expires_at : '',
      };
      return {
        ...state,
        runId: incomingRunId ?? state.runId,
        confirm,
        phase: 'needs_you',
      };
    }
    case 'dive_done': {
      const dn = d as unknown as DiveDoneEvent;
      const incomingRunId = strOrNull(dn.run_id);
      if (incomingRunId && state.runId && incomingRunId !== state.runId && !terminal) {
        return state;
      }
      const status = typeof dn.status === 'string' ? dn.status : 'could_not';
      const phase: DivePhase =
        status === 'done' || status === 'done_unverified'
          ? 'done'
          : status === 'stopped'
            ? 'stopped'
            : 'could_not';
      return {
        ...state,
        phase,
        runId: null,
        confirm: null,
        done: {
          status,
          modelClaim: typeof dn.model_claim === 'string' ? dn.model_claim : 'none',
          modelSummary: strOrNull(dn.model_summary),
          verified: typeof dn.verified === 'boolean' ? dn.verified : null,
          verifyReason: strOrNull(dn.verify_reason),
          turns: numOr(dn.turns, state.turn),
          elapsedMs: numOr(dn.elapsed_ms, 0),
          modelSwaps: numOr(dn.model_swaps, 0),
        },
      };
    }
    default:
      return state;
  }
}

export function confirmSecondsLeft(confirm: DiveConfirmState | null, nowMs: number): number {
  if (!confirm || !confirm.expiresAt) return 0;
  const ms = Date.parse(confirm.expiresAt) - nowMs;
  if (!Number.isFinite(ms)) return 0;
  return Math.max(0, Math.round(ms / 1000));
}

export function isConfirmExpired(confirm: DiveConfirmState | null, nowMs: number): boolean {
  return confirmSecondsLeft(confirm, nowMs) <= 0;
}

const PHASE_LABELS: Record<DivePhase, string> = {
  idle: 'Idle',
  listening: 'Listening',
  thinking: 'Thinking',
  working: 'Working',
  needs_you: 'Needs you',
  paused: 'Paused',
  done: 'Done',
  stopped: 'Stopped',
  could_not: 'Could not finish',
};

export function divePhaseLabel(state: DiveIslandState): string {
  return PHASE_LABELS[state.phase] ?? 'Idle';
}

export function isDiveActive(state: DiveIslandState): boolean {
  return state.phase !== 'idle';
}

export interface DivePillMeta {
  visible: boolean;
  needsYou: boolean;
  isWorking: boolean;
  label: string;
}

/**
 * Pure visibility + badge helper for the Dive panel and collapsed pill.
 * The close button (`open = false`) always collapses the panel even after a
 * run finishes or while first-run consent is pending, while keeping any
 * pending confirmation visible as a "Needs you" badge on the pill.
 */
export function resolveDivePanelVisibility(
  open: boolean,
  state: DiveIslandState,
  confirmSeconds: number,
): DivePillMeta {
  const needsYou = Boolean(state.confirm) || state.phase === 'needs_you';
  const isWorking = ['listening', 'thinking', 'working'].includes(state.phase);
  const label = needsYou
    ? `Needs you${confirmSeconds > 0 ? ` · ${confirmSeconds}s` : ''}`
    : isWorking
      ? divePhaseLabel(state)
      : 'Desktop helper';
  return {
    visible: open,
    needsYou,
    isWorking,
    label,
  };
}
