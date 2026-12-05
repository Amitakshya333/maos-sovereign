// Pure event reducer: RingViewState is derived from the C4 event stream.
// Unknown event names are ignored, never thrown on.
import type {
  ApprovalRequiredPayload,
  ApprovalResolvedPayload,
  DelegationPayload,
  DonePayload,
  ErrorPayload,
  RingArtifact,
  RingPlan,
  RingStreamEvent,
  StepResultPayload,
  StepStartedPayload,
  ToolCallPayload,
  UndoAvailablePayload,
} from './ringTypes';

export type RingVisualState =
  | 'idle'
  | 'thinking'
  | 'plan'
  | 'running'
  | 'approval'
  | 'done'
  | 'partial'
  | 'error'
  | 'interrupted'
  | 'disabled';

export interface FeedToolEntry {
  kind: 'tool';
  seq: number;
  step_id: string;
  name: string;
  args_summary: string;
  result_summary: string | null;
  status: string;
}

export interface FeedLineEntry {
  kind: 'line';
  seq: number;
  text: string;
  level: 'info' | 'success' | 'warning';
}

export type FeedEntry = FeedToolEntry | FeedLineEntry;

export interface RingViewState {
  run_id: string | null;
  prompt: string;
  plan: RingPlan | null;
  saw_step_started: boolean;
  active_step: string | null;
  step_agent: Record<string, string[]>;
  step_titles: Record<string, string>;
  step_status: Record<string, string>;
  feed: FeedEntry[];
  live_text: string;
  live_step: string | null;
  pending_approval: ApprovalRequiredPayload | null;
  delegations: DelegationPayload[];
  progress_by_agent: Record<string, string>;
  artifacts: RingArtifact[];
  undo_available: UndoAvailablePayload[];
  done: DonePayload | null;
  error: ErrorPayload | null;
  terminal: 'done' | 'error' | null;
  interrupted: boolean;
  disabled: boolean;
  last_seq: number;
}

export function initialRingState(): RingViewState {
  return {
    run_id: null,
    prompt: '',
    plan: null,
    saw_step_started: false,
    active_step: null,
    step_agent: {},
    step_titles: {},
    step_status: {},
    feed: [],
    live_text: '',
    live_step: null,
    pending_approval: null,
    delegations: [],
    progress_by_agent: {},
    artifacts: [],
    undo_available: [],
    done: null,
    error: null,
    terminal: null,
    interrupted: false,
    disabled: false,
    last_seq: 0,
  };
}

export function visualState(s: RingViewState): RingVisualState {
  if (s.disabled) return 'disabled';
  if (s.terminal === 'error') return 'error';
  if (s.terminal === 'done' && s.done) {
    if (s.done.status === 'completed') return 'done';
    if (s.done.status === 'failed') return 'error';
    return 'partial';
  }
  if (s.interrupted) return 'interrupted';
  if (s.pending_approval) return 'approval';
  if (s.run_id && s.saw_step_started) return 'running';
  if (s.run_id && s.plan) return 'plan';
  if (s.run_id) return 'thinking';
  return 'idle';
}

function summarizeArgs(args: Record<string, unknown>): string {
  for (const k of ['root', 'path', 'dest', 'query', 'to']) {
    const v = args[k];
    if (typeof v === 'string' && v) return v;
  }
  return Object.keys(args).join(', ');
}

function withStepStatus(plan: RingPlan, step_id: string, status: string): RingPlan {
  return {
    ...plan,
    steps: plan.steps.map((s) => (s.id === step_id ? { ...s, status } : s)),
  };
}

function as<T>(data: Record<string, unknown>): T {
  return data as unknown as T;
}

// One entry per delegation id; the started payload's ts survives onto the
// finished entry so the tree can show elapsed time (G5). Snapshot arrays
// fold through this one payload at a time, same as stream events.
export function mergeDelegation(list: DelegationPayload[], p: DelegationPayload): DelegationPayload[] {
  const idx = list.findIndex((d) => d.delegation_id === p.delegation_id);
  const prev = idx >= 0 ? list[idx] : undefined;
  const started_ts =
    p.started_ts ??
    prev?.started_ts ??
    (prev?.status === 'started' ? prev.ts : undefined) ??
    (p.status === 'started' ? p.ts : undefined);
  const merged: DelegationPayload = started_ts === undefined ? { ...p } : { ...p, started_ts };
  return idx >= 0 ? list.map((d, i) => (i === idx ? merged : d)) : [...list, merged];
}

// Whole seconds between the finished and started events, or null when the
// delegation is still started or either timestamp is missing/unparseable.
export function delegationElapsedSecs(d: DelegationPayload): number | null {
  if (d.status === 'started' || !d.started_ts || !d.ts) return null;
  const ms = Date.parse(d.ts) - Date.parse(d.started_ts);
  if (!Number.isFinite(ms) || ms < 0) return null;
  return Math.round(ms / 1000);
}

export function reduceRingEvent(s: RingViewState, evt: RingStreamEvent): RingViewState {
  const seq = evt.seq ?? s.last_seq;
  const next: RingViewState = { ...s, last_seq: evt.seq ?? s.last_seq };
  switch (evt.name) {
    case 'run_started': {
      const p = as<{ run_id: string; prompt: string }>(evt.data);
      next.run_id = p.run_id;
      next.prompt = p.prompt;
      return next;
    }
    case 'route':
      return next;
    case 'plan': {
      const p = as<{ plan: RingPlan }>(evt.data);
      next.plan = p.plan;
      return next;
    }
    case 'step_started': {
      const p = as<StepStartedPayload>(evt.data);
      next.saw_step_started = true;
      next.active_step = p.step_id;
      next.live_step = p.step_id;
      next.live_text = '';
      next.step_agent = { ...next.step_agent, [p.step_id]: p.agent_path ?? ['lead'] };
      next.step_titles = { ...next.step_titles, [p.step_id]: p.title };
      next.step_status = { ...next.step_status, [p.step_id]: 'running' };
      if (next.plan) next.plan = withStepStatus(next.plan, p.step_id, 'running');
      return next;
    }
    case 'token': {
      const p = as<{ delta: string; step_id: string }>(evt.data);
      if (next.live_step !== p.step_id) {
        next.live_step = p.step_id;
        next.live_text = '';
      }
      next.live_text += p.delta ?? '';
      return next;
    }
    case 'tool_call': {
      const p = as<ToolCallPayload>(evt.data);
      next.feed = [
        ...next.feed,
        {
          kind: 'tool',
          seq,
          step_id: p.step_id,
          name: p.name,
          args_summary: summarizeArgs(p.arguments ?? {}),
          result_summary: null,
          status: 'running',
        },
      ];
      return next;
    }
    case 'step_result': {
      const p = as<StepResultPayload>(evt.data);
      next.step_status = { ...next.step_status, [p.step_id]: p.status };
      if (next.plan) next.plan = withStepStatus(next.plan, p.step_id, p.status);
      if (next.active_step === p.step_id) next.active_step = null;
      const path = next.step_agent[p.step_id];
      if (path && path.length > 0) {
        next.progress_by_agent = { ...next.progress_by_agent, [path[path.length - 1]]: p.summary };
      }
      const feed = [...next.feed];
      for (let i = feed.length - 1; i >= 0; i--) {
        const e = feed[i];
        if (e.kind === 'tool' && e.step_id === p.step_id && e.status === 'running') {
          feed[i] = { ...e, result_summary: p.summary, status: p.status };
          break;
        }
      }
      if (next.live_step === p.step_id && next.live_text) {
        feed.push({ kind: 'line', seq, text: next.live_text, level: 'info' });
        next.live_text = '';
        next.live_step = null;
      } else if (!feed.some((e) => e.kind === 'tool' && e.step_id === p.step_id) && p.summary) {
        feed.push({ kind: 'line', seq, text: p.summary, level: 'info' });
      }
      next.feed = feed;
      return next;
    }
    case 'checkpoint':
      return next;
    case 'delegation': {
      // Daemon frames omit `ts` (C3-32): stamp client arrival so the tree's
      // elapsed badge can render for live delegations.
      const p = as<DelegationPayload>(evt.data);
      const stamped = p.ts ? p : { ...p, ts: new Date().toISOString() };
      next.delegations = mergeDelegation(next.delegations, stamped);
      return next;
    }
    case 'approval_required': {
      const p = as<ApprovalRequiredPayload>(evt.data);
      next.pending_approval = p;
      if (next.plan) next.plan = withStepStatus(next.plan, p.step_id, 'waiting_approval');
      return next;
    }
    case 'approval_resolved': {
      const p = as<ApprovalResolvedPayload>(evt.data);
      const tool = next.pending_approval && next.pending_approval.id === p.id ? next.pending_approval.tool : 'approval';
      next.pending_approval = null;
      next.feed = [
        ...next.feed,
        { kind: 'line', seq, text: `approval ${tool} → ${p.decision} by ${p.by}`, level: 'info' },
      ];
      return next;
    }
    case 'artifact': {
      const p = as<RingArtifact & { run_id: string }>(evt.data);
      if (!next.artifacts.some((a) => a.id === p.id)) {
        next.artifacts = [...next.artifacts, { id: p.id, kind: p.kind, path: p.path, sha256: p.sha256, step_id: p.step_id }];
      }
      return next;
    }
    case 'verifier': {
      const p = as<{ ok: boolean; unsupported: { text: string }[] }>(evt.data);
      if (!p.ok) {
        next.feed = [
          ...next.feed,
          {
            kind: 'line',
            seq,
            text: `verifier: ${p.unsupported?.length ?? 0} unsupported number(s) need an edit`,
            level: 'warning',
          },
        ];
      }
      return next;
    }
    case 'undo_available': {
      const p = as<UndoAvailablePayload>(evt.data);
      if (!next.undo_available.some((u) => u.journal_id === p.journal_id)) {
        next.undo_available = [...next.undo_available, p];
      }
      return next;
    }
    case 'notify': {
      const p = as<{ title: string; body: string; level: 'info' | 'success' | 'warning' }>(evt.data);
      next.feed = [...next.feed, { kind: 'line', seq, text: `${p.title}: ${p.body}`, level: p.level ?? 'info' }];
      return next;
    }
    case 'done': {
      // done wins over an earlier error: the mock sends a transient error
      // before done to exercise this branch; the daemon never does.
      next.done = as<DonePayload>(evt.data);
      next.terminal = 'done';
      next.active_step = null;
      next.live_text = '';
      next.live_step = null;
      return next;
    }
    case 'error': {
      if (next.terminal !== 'done') {
        next.error = as<ErrorPayload>(evt.data);
        next.terminal = 'error';
      }
      return next;
    }
    default:
      return next;
  }
}

// Development self-check: a fixed 16-event list must yield the fixed
// visualState sequence, and the delegation pair must merge ts/started_ts
// with a 21 s elapsed. Called once in DEV by RingOverlay.
export function selfCheckRingReducer(): { ok: boolean; diff: string } {
  const run_id = 'rr_selfcheck00';
  const plan = {
    plan_id: 'pln_self',
    run_id,
    revision: 1,
    source: 'recipe',
    goal: 'self check',
    pins: { source_root: [], dest_root: [], recipients: [] },
    steps: [
      { id: 'a.scan', recipe: 'r', tool: 'search_files', title: 'Scan', agent: 'lead', effect: 'read', tier: 'none', args: {}, fill: [], status: 'pending' },
      { id: 'a.move', recipe: 'r', tool: 'move_files', title: 'Move', agent: 'lead', effect: 'local_write', tier: 'confirm', args: {}, fill: [], status: 'pending' },
    ],
  };
  const ev = (name: string, data: Record<string, unknown>): RingStreamEvent => ({ seq: 0, name, data });
  const events: RingStreamEvent[] = [
    ev('run_started', { run_id, prompt: 'hi' }),
    ev('route', { run_id, kind: 'recipe' }),
    ev('plan', { run_id, plan }),
    ev('step_started', { run_id, step_id: 'a.scan', agent_path: ['lead'] }),
    ev('tool_call', { run_id, step_id: 'a.scan', name: 'search_files', arguments: { root: 'downloads:/' } }),
    ev('step_result', { run_id, step_id: 'a.scan', status: 'done', summary: '2 files' }),
    ev('step_started', { run_id, step_id: 'a.move', agent_path: ['lead'] }),
    ev('approval_required', { run_id, id: 'apr_self', step_id: 'a.move', tool: 'move_files', preview: { kind: 'step' } }),
    ev('approval_resolved', { run_id, id: 'apr_self', decision: 'allowed', by: 'local:u' }),
    ev('step_result', { run_id, step_id: 'a.move', status: 'done', summary: 'moved' }),
    ev('delegation', { run_id, delegation_id: 'dg_self', parent_step_id: 'a.move', agent_path: ['lead', 'analyst'], bot_id: 'analyst', task: 'Check', status: 'started', depth: 1, report: null, ts: '2026-01-01T00:00:00.000Z' }),
    ev('delegation', { run_id, delegation_id: 'dg_self', parent_step_id: 'a.move', agent_path: ['lead', 'analyst'], bot_id: 'analyst', task: 'Check', status: 'finished', depth: 1, tokens_used: 120, report: { summary: 'Checked.', findings: [], remaining: [] }, ts: '2026-01-01T00:00:21.000Z' }),
    ev('artifact', { run_id, id: 'art_self', kind: 'xlsx', path: 'a.xlsx', sha256: '00' }),
    ev('undo_available', { run_id, journal_id: 'jr_self', kind: 'file_ops', label: 'Moved', op_count: 1 }),
    ev('plan', { run_id, plan: { ...plan, revision: 2 } }),
    ev('done', { run_id, status: 'completed', summary: 'ok', remaining: [], undo: [] }),
  ];
  const expected: RingVisualState[] = [
    'thinking', 'thinking', 'plan',
    'running', 'running', 'running', 'running',
    'approval',
    'running', 'running', 'running', 'running', 'running', 'running', 'running',
    'done',
  ];
  let s = initialRingState();
  const actual: RingVisualState[] = [];
  for (const e of events) {
    s = reduceRingEvent(s, e);
    actual.push(visualState(s));
  }
  const visualsOk = actual.every((v, i) => v === expected[i]);
  // G5: the finished entry keeps the started event's ts and reports 21 s.
  const dg = s.delegations.find((d) => d.delegation_id === 'dg_self');
  const tsOk =
    dg?.started_ts === '2026-01-01T00:00:00.000Z' &&
    dg?.ts === '2026-01-01T00:00:21.000Z' &&
    (dg ? delegationElapsedSecs(dg) : -1) === 21;
  // C3-32: daemon delegation frames omit ts; client arrival stamping must
  // still produce a started_ts and a computable elapsed.
  let s2 = initialRingState();
  const dgBase = { run_id, delegation_id: 'dg_nots', parent_step_id: 'a.move', agent_path: ['lead', 'analyst'], bot_id: 'analyst', task: 'Check', depth: 1, report: null };
  s2 = reduceRingEvent(s2, ev('delegation', { ...dgBase, status: 'started' }));
  s2 = reduceRingEvent(s2, ev('delegation', { ...dgBase, status: 'finished' }));
  const dg2 = s2.delegations.find((d) => d.delegation_id === 'dg_nots');
  const stampOk = !!dg2?.ts && !!dg2?.started_ts && (dg2 ? delegationElapsedSecs(dg2) !== null : false);
  const ok = visualsOk && tsOk && stampOk;
  const diff = !visualsOk
    ? `expected ${expected.join(',')} got ${actual.join(',')}`
    : !tsOk
      ? `delegation ts merge failed: ${JSON.stringify(dg)}`
      : !stampOk
        ? `delegation arrival stamp failed: ${JSON.stringify(dg2)}`
        : '';
  return { ok, diff };
}
