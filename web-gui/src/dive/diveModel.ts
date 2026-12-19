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
      line = target ? `Scrolled ${target}` : 'Scrolled';
      break;
    case 'key':
      line = 'Pressed keys';
      break;
    case 'open':
      line = target ? `Opened ${target}` : 'Opened an app';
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
  switch (event.name) {
    case 'dive_state': {
      const phase = (typeof d.state === 'string' ? d.state : state.phase) as DivePhase;
      return {
        ...state,
        phase,
        runId: strOrNull(d.run_id) ?? state.runId,
        mode: (typeof d.mode === 'string' ? d.mode : state.mode) as DiveMode,
        targetApp: strOrNull(d.target_app),
        turn: numOr(d.turn, state.turn),
        maxTurns: numOr(d.max_turns, state.maxTurns),
        leaseExpiresAt: strOrNull(d.lease_expires_at),
        reason: strOrNull(d.reason),
        done: phase === 'idle' ? null : state.done,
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
        phase: isFinal && state.phase === 'listening' ? 'thinking' : state.phase,
      };
    }
    case 'dive_action': {
      const action = d as unknown as DiveActionEvent;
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
      return { ...state, confirm, phase: 'needs_you' };
    }
    case 'dive_done': {
      const dn = d as unknown as DiveDoneEvent;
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
