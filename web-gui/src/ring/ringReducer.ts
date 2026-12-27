// Pure event reducer: RingViewState is derived from the C4 + V2 event stream.
// Unknown event names are ignored, never thrown on.
import type {
  ActivitySummaryPayload,
  AgentThoughtPayload,
  ApprovalRequiredPayload,
  ApprovalResolvedPayload,
  CardPayload,
  DelegationPayload,
  DonePayload,
  ErrorPayload,
  MemoryChangedPayload,
  MissingInputPayload,
  ReplyPayload,
  RingArtifact,
  RingPlan,
  RingStreamEvent,
  RunStartedPayload,
  StepResultPayload,
  StepStartedPayload,
  ThinkingPayload,
  ThreadFileItem,
  ThreadFilesPayload,
  TokenPayload,
  TokenUsage,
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
  arguments: Record<string, unknown>;
  result_summary: string | null;
  output_preview: unknown;
  duration_ms?: number;
  status: string;
  error?: string | null;
}

export interface FeedLineEntry {
  kind: 'line';
  seq: number;
  text: string;
  level: 'info' | 'success' | 'warning';
}

export type FeedEntry = FeedToolEntry | FeedLineEntry;

export interface ThinkingEntry {
  seq: number;
  step_id: string;
  text: string;
  phase: 'plan' | 'step' | 'child';
  ts: string;
}

export interface AgentThoughtEntry {
  seq: number;
  delegation_id: string;
  bot_id: string;
  agent_path: string[];
  step_title: string;
  text: string;
  tokens_used?: number;
  ts: string;
}

export interface RingViewState {
  run_id: string | null;
  thread_id: string | null;
  turn_index: number | null;
  bot_id: string | null;
  prompt: string;
  plan: RingPlan | null;
  saw_step_started: boolean;
  active_step: string | null;
  step_agent: Record<string, string[]>;
  step_titles: Record<string, string>;
  step_status: Record<string, string>;
  feed: FeedEntry[];
  thinking: ThinkingEntry[];
  step_errors: Record<string, string>;
  agent_thoughts: AgentThoughtEntry[];
  reply: ReplyPayload | null;
  activity_summary: ActivitySummaryPayload | null;
  memory_changes: MemoryChangedPayload[];
  cards: CardPayload[];
  thread_files: ThreadFileItem[];
  live_text: string;
  live_step: string | null;
  live_draft: boolean;
  live_verified: boolean;
  verifier_ok: boolean | null;
  pending_approval: ApprovalRequiredPayload | null;
  approval_inactive: boolean;
  missing_input: MissingInputPayload | null;
  delegations: DelegationPayload[];
  progress_by_agent: Record<string, string>;
  artifacts: RingArtifact[];
  undo_available: UndoAvailablePayload[];
  done: DonePayload | null;
  usage: TokenUsage | null;
  error: ErrorPayload | null;
  terminal: 'done' | 'error' | null;
  interrupted: boolean;
  disabled: boolean;
  last_seq: number;
}

export function initialRingState(): RingViewState {
  return {
    run_id: null,
    thread_id: null,
    turn_index: null,
    bot_id: null,
    prompt: '',
    plan: null,
    saw_step_started: false,
    active_step: null,
    step_agent: {},
    step_titles: {},
    step_status: {},
    feed: [],
    thinking: [],
    step_errors: {},
    agent_thoughts: [],
    reply: null,
    activity_summary: null,
    memory_changes: [],
    cards: [],
    thread_files: [],
    live_text: '',
    live_step: null,
    live_draft: false,
    live_verified: false,
    verifier_ok: null,
    pending_approval: null,
    approval_inactive: false,
    missing_input: null,
    delegations: [],
    progress_by_agent: {},
    artifacts: [],
    undo_available: [],
    done: null,
    usage: null,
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

const SUMMARY_ARG_KEYS = [
  'root',
  'roots',
  'path',
  'dest',
  'file',
  'query',
  'name_contains',
  'to',
  'metric_key',
  'scope_id',
  'bot_id',
];

function summarizeArgs(args: Record<string, unknown>): string {
  const parts: string[] = [];
  for (const k of SUMMARY_ARG_KEYS) {
    const v = args[k];
    if (typeof v === 'string' && v.trim()) {
      parts.push(`${k}=${v}`);
    } else if (Array.isArray(v) && v.length > 0) {
      parts.push(`${k}=${v.join(',')}`);
    }
    if (parts.length >= 3) break;
  }
  if (parts.length > 0) return parts.join(' · ');
  return Object.keys(args).slice(0, 4).join(', ');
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
      const p = as<RunStartedPayload>(evt.data);
      next.step_errors = {};
      next.run_id = p.run_id;
      next.prompt = p.prompt;
      next.approval_inactive = false;
      if (p.thread_id) next.thread_id = p.thread_id;
      if (typeof p.turn_index === 'number') next.turn_index = p.turn_index;
      return next;
    }
    case 'route': {
      const p = as<{ bot_id?: string }>(evt.data);
      if (p.bot_id) next.bot_id = p.bot_id;
      return next;
    }
    case 'plan': {
      const p = as<{ plan: RingPlan }>(evt.data);
      next.plan = p.plan;
      return next;
    }
    case 'thinking': {
      const p = as<ThinkingPayload>(evt.data);
      if (p.text && p.text.trim()) {
        const entry: ThinkingEntry = {
          seq,
          step_id: p.step_id || 'plan',
          text: p.text,
          phase: p.phase ?? 'step',
          ts: p.ts || '',
        };
        next.thinking = [...next.thinking.slice(-99), entry];
      }
      return next;
    }
    case 'agent_thought': {
      const p = as<AgentThoughtPayload>(evt.data);
      const entry: AgentThoughtEntry = {
        seq,
        delegation_id: p.delegation_id,
        bot_id: p.bot_id,
        agent_path: p.agent_path ?? ['lead', p.bot_id],
        step_title: p.step_title ?? '',
        text: p.text ?? '',
        tokens_used: p.tokens_used,
        ts: p.ts ?? '',
      };
      next.agent_thoughts = [...next.agent_thoughts.slice(-149), entry];
      const leaf = entry.agent_path[entry.agent_path.length - 1] ?? p.bot_id;
      if (p.text) {
        next.progress_by_agent = { ...next.progress_by_agent, [leaf]: p.text };
      }
      if (typeof p.tokens_used === 'number') {
        next.delegations = next.delegations.map((d) =>
          d.delegation_id === p.delegation_id ? { ...d, tokens_used: p.tokens_used } : d,
        );
      }
      return next;
    }
    case 'step_started': {
      const p = as<StepStartedPayload>(evt.data);
      next.saw_step_started = true;
      next.active_step = p.step_id;
      next.live_step = p.step_id;
      next.live_text = '';
      next.live_draft = false;
      next.live_verified = false;
      next.step_agent = { ...next.step_agent, [p.step_id]: p.agent_path ?? ['lead'] };
      next.step_titles = { ...next.step_titles, [p.step_id]: p.title };
      next.step_status = { ...next.step_status, [p.step_id]: 'running' };
      if (next.plan) next.plan = withStepStatus(next.plan, p.step_id, 'running');
      return next;
    }
    case 'token': {
      const p = as<TokenPayload>(evt.data);
      if ((p as TokenPayload & { reset?: boolean }).reset === true) {
        next.live_text = '';
        next.live_draft = false;
        next.live_verified = false;
      }
      if (next.live_step !== p.step_id) {
        next.live_step = p.step_id;
        next.live_text = '';
        next.live_draft = false;
        next.live_verified = false;
      }
      if (p.draft === false) {
        // Final verified or fallback payload replaces any provisional draft stream.
        if (p.delta) {
          next.live_text = p.delta;
        }
        next.live_draft = false;
        next.live_verified = p.verified === true;
      } else {
        next.live_text += p.delta ?? '';
        if (p.draft === true) {
          next.live_draft = true;
          next.live_verified = false;
        } else if (p.verified === true) {
          next.live_draft = false;
          next.live_verified = true;
        }
      }
      return next;
    }
    case 'tool_call': {
      const p = as<ToolCallPayload>(evt.data);
      const argsObj = p.arguments ?? {};
      next.feed = [
        ...next.feed,
        {
          kind: 'tool',
          seq,
          step_id: p.step_id,
          name: p.name,
          args_summary: summarizeArgs(argsObj),
          arguments: argsObj,
          result_summary: null,
          output_preview: null,
          status: 'running',
          error: null,
        },
      ];
      return next;
    }
    case 'step_result': {
      const p = as<StepResultPayload>(evt.data);
      if (p.error?.message) {
        next.step_errors = { ...next.step_errors, [p.step_id]: p.error.message };
      }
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
          feed[i] = {
            ...e,
            result_summary: p.summary,
            output_preview: p.output_preview ?? null,
            duration_ms: typeof p.duration_ms === 'number' ? p.duration_ms : undefined,
            status: p.status,
            error: p.error?.message ?? null,
          };
          break;
        }
      }
      if (next.live_step === p.step_id && next.live_text) {
        feed.push({ kind: 'line', seq, text: next.live_text, level: 'info' });
        next.live_text = '';
        next.live_step = null;
        next.live_draft = false;
        next.live_verified = false;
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
      next.approval_inactive = false;
      if (next.plan) next.plan = withStepStatus(next.plan, p.step_id, 'waiting_approval');
      return next;
    }
    case 'approval_resolved': {
      const p = as<ApprovalResolvedPayload>(evt.data);
      const tool = next.pending_approval && next.pending_approval.id === p.id ? next.pending_approval.tool : 'approval';
      next.pending_approval = null;
      next.approval_inactive = false;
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
      next.verifier_ok = p.ok;
      if (p.ok) {
        next.live_draft = false;
        next.live_verified = true;
      } else {
        // Verifier retry streams a fresh draft; drop the rejected attempt text.
        next.live_text = '';
        next.live_draft = false;
        next.live_verified = false;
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
    case 'missing_input': {
      const p = as<MissingInputPayload>(evt.data);
      next.missing_input = p;
      return next;
    }
    case 'reply': {
      const p = as<ReplyPayload>(evt.data);
      next.reply = p;
      if (p.bot_id) next.bot_id = p.bot_id;
      if (p.thread_id) next.thread_id = p.thread_id;
      return next;
    }
    case 'activity_summary': {
      const p = as<ActivitySummaryPayload>(evt.data);
      next.activity_summary = p;
      return next;
    }
    case 'memory_changed': {
      const p = as<MemoryChangedPayload>(evt.data);
      if (p.op === 'undo') {
        next.memory_changes = next.memory_changes.filter((m) => m.journal_id !== p.journal_id);
      } else if (!next.memory_changes.some((m) => m.journal_id === p.journal_id)) {
        next.memory_changes = [...next.memory_changes, p];
      }
      return next;
    }
    case 'card': {
      const p = as<CardPayload>(evt.data);
      const idx = next.cards.findIndex((c) => c.card_id === p.card_id);
      next.cards = idx >= 0 ? next.cards.map((c, i) => (i === idx ? p : c)) : [...next.cards, p];
      return next;
    }
    case 'thread_files': {
      const p = as<ThreadFilesPayload>(evt.data);
      next.thread_files = p.files ?? [];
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
      const done = as<DonePayload>(evt.data);
      next.done = done;
      if (done.thread_id) next.thread_id = done.thread_id;
      if (typeof done.turn_index === 'number') next.turn_index = done.turn_index;
      if (done.usage) next.usage = done.usage;
      if (done.missing_contact) next.missing_input = done.missing_contact;
      // CONTRACTS A8: Interactive approvals never expire on a timer, but become inactive when the run ends/cancels.
      if (next.pending_approval && !next.pending_approval.is_routine) {
        next.approval_inactive = true;
      }
      next.cards = next.cards.map((c) =>
        c.status === 'pending' && !c.is_routine && (!c.expires_at || c.expires_at === '')
          ? { ...c, status: 'inactive' }
          : c,
      );
      next.terminal = 'done';
      next.active_step = null;
      next.live_text = '';
      next.live_step = null;
      next.live_draft = false;
      next.live_verified = false;
      return next;
    }
    case 'error': {
      if (next.terminal !== 'done') {
        next.error = as<ErrorPayload>(evt.data);
        next.terminal = 'error';
        if (next.pending_approval && !next.pending_approval.is_routine) {
          next.approval_inactive = true;
        }
        next.cards = next.cards.map((c) =>
          c.status === 'pending' && !c.is_routine && (!c.expires_at || c.expires_at === '')
            ? { ...c, status: 'inactive' }
            : c,
        );
      }
      return next;
    }
    default:
      return next;
  }
}

// Resume cursor helper (C4-N02): never replay from 0 when prior feed entries are already mounted.
export function resumeReplayCursor(lastSeq: number, seenSeq: number): number {
  return Math.max(0, lastSeq, seenSeq);
}

// Development self-check: verifies visualState transitions, delegation ts merge,
// thinking + agent_thought + draft/verified token flags, ToolChip args/preview, and C4-N02 resume cursor.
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
  let seq = 1;
  const ev = (name: string, data: Record<string, unknown>): RingStreamEvent => ({ seq: seq++, name, data });
  const events: RingStreamEvent[] = [
    ev('run_started', { run_id, prompt: 'hi', thread_id: 'th_1', turn_index: 1 }),
    ev('route', { run_id, kind: 'recipe' }),
    ev('plan', { run_id, plan }),
    ev('thinking', { run_id, step_id: 'a.scan', text: 'Checking Downloads first.', phase: 'plan', ts: '2026-01-01T00:00:00Z' }),
    ev('step_started', { run_id, step_id: 'a.scan', agent_path: ['lead'] }),
    ev('tool_call', { run_id, step_id: 'a.scan', name: 'search_files', arguments: { root: 'downloads:/', name_contains: 'pump' } }),
    ev('step_result', { run_id, step_id: 'a.scan', status: 'done', summary: '2 files', output_preview: { count: 2 }, duration_ms: 42 }),
    ev('step_started', { run_id, step_id: 'a.move', agent_path: ['lead'] }),
    ev('approval_required', { run_id, id: 'apr_self', step_id: 'a.move', tool: 'move_files', preview: { kind: 'step' } }),
    ev('approval_resolved', { run_id, id: 'apr_self', decision: 'allowed', by: 'local:u' }),
    ev('step_result', { run_id, step_id: 'a.move', status: 'done', summary: 'moved' }),
    ev('delegation', { run_id, delegation_id: 'dg_self', parent_step_id: 'a.move', agent_path: ['lead', 'analyst'], bot_id: 'analyst', task: 'Check', status: 'started', depth: 1, report: null, ts: '2026-01-01T00:00:00.000Z' }),
    ev('agent_thought', { run_id, delegation_id: 'dg_self', bot_id: 'analyst', agent_path: ['lead', 'analyst'], step_title: 'Inspect', text: 'Comparing baseline 4.5', tokens_used: 90, ts: '2026-01-01T00:00:10.000Z' }),
    ev('delegation', { run_id, delegation_id: 'dg_self', parent_step_id: 'a.move', agent_path: ['lead', 'analyst'], bot_id: 'analyst', task: 'Check', status: 'finished', depth: 1, tokens_used: 120, report: { summary: 'Checked.', findings: [], remaining: [] }, ts: '2026-01-01T00:00:21.000Z' }),
    ev('token', { run_id, step_id: 'chat', delta: 'Draft 4.5 ', draft: true, verified: false }),
    ev('token', { run_id, step_id: 'chat', delta: 'Verified 4.5 mm/s', draft: false, verified: true }),
    ev('reply', { run_id, thread_id: 'th_1', bot_id: 'analyst', text_md: 'Verified 4.5 mm/s', citations: [] }),
    ev('activity_summary', { run_id, duration_ms: 1200, steps: [{ step_id: 'a.scan', label: 'Checked files', ok: true, agent: 'analyst' }], tools_used: 1, on_device: true }),
    ev('memory_changed', { bot_id: 'analyst', op: 'add', line: 'Prefer tabular summaries', journal_id: 'mj_1' }),
    ev('thread_files', { thread_id: 'th_1', files: [{ vpath: 'downloads:/a.xlsx', name: 'a.xlsx', kind: 'xlsx', role: 'produced' }] }),
    ev('artifact', { run_id, id: 'art_self', kind: 'xlsx', path: 'a.xlsx', sha256: '00' }),
    ev('undo_available', { run_id, journal_id: 'jr_self', kind: 'file_ops', label: 'Moved', op_count: 1 }),
    ev('plan', { run_id, plan: { ...plan, revision: 2 } }),
    ev('done', { run_id, status: 'completed', summary: 'ok', remaining: [], undo: [], usage: { prompt_tokens: 100, completion_tokens: 20 } }),
  ];
  const expected: RingVisualState[] = [
    'thinking', 'thinking', 'plan', 'plan',
    'running', 'running', 'running', 'running',
    'approval',
    'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running', 'running',
    'done',
  ];
  let s = initialRingState();
  const actual: RingVisualState[] = [];
  let sawDraftFlag = false;
  let sawVerifiedFlag = false;
  for (const e of events) {
    s = reduceRingEvent(s, e);
    if (e.name === 'token' && e.data.draft === true) sawDraftFlag = s.live_draft && !s.live_verified;
    if (e.name === 'token' && e.data.verified === true) sawVerifiedFlag = !s.live_draft && s.live_verified && s.live_text === 'Verified 4.5 mm/s';
    actual.push(visualState(s));
  }
  const visualsOk = actual.every((v, i) => v === expected[i]);
  const dg = s.delegations.find((d) => d.delegation_id === 'dg_self');
  const tsOk =
    dg?.started_ts === '2026-01-01T00:00:00.000Z' &&
    dg?.ts === '2026-01-01T00:00:21.000Z' &&
    (dg ? delegationElapsedSecs(dg) : -1) === 21;
  const toolEntry = s.feed.find((f) => f.kind === 'tool' && f.name === 'search_files');
  const v2Ok =
    s.thread_id === 'th_1' &&
    s.turn_index === 1 &&
    s.thinking.length === 1 &&
    s.agent_thoughts.length === 1 &&
    toolEntry?.kind === 'tool' &&
    toolEntry.arguments.name_contains === 'pump' &&
    toolEntry.duration_ms === 42 &&
    sawDraftFlag &&
    sawVerifiedFlag &&
    s.usage?.completion_tokens === 20 &&
    s.reply?.bot_id === 'analyst' &&
    s.activity_summary?.tools_used === 1 &&
    s.memory_changes.length === 1 &&
    s.thread_files.length === 1 &&
    resumeReplayCursor(s.last_seq, 5) === s.last_seq;
  let s2 = initialRingState();
  const dgBase = { run_id, delegation_id: 'dg_nots', parent_step_id: 'a.move', agent_path: ['lead', 'analyst'], bot_id: 'analyst', task: 'Check', depth: 1, report: null };
  s2 = reduceRingEvent(s2, ev('delegation', { ...dgBase, status: 'started' }));
  s2 = reduceRingEvent(s2, ev('delegation', { ...dgBase, status: 'finished' }));
  const dg2 = s2.delegations.find((d) => d.delegation_id === 'dg_nots');
  const stampOk = !!dg2?.ts && !!dg2?.started_ts && (dg2 ? delegationElapsedSecs(dg2) !== null : false);
  // CW-06 A8: Interactive approval + card become inactive when run cancels
  let sCancel = initialRingState();
  sCancel = reduceRingEvent(sCancel, ev('run_started', { run_id: 'rr_cancel01', prompt: 'send email', thread_id: 'th_cancel', turn_index: 0 }));
  sCancel = reduceRingEvent(sCancel, ev('approval_required', { run_id: 'rr_cancel01', id: 'apr_cancel', step_id: 's1', tool: 'send_email', tier: 'strict', expires_at: null, preview: { kind: 'step' } }));
  sCancel = reduceRingEvent(sCancel, ev('card', { card_id: 'crd_cancel', run_id: 'rr_cancel01', kind: 'approval', title: 'Approve send', body: 'Ready', status: 'pending', expires_at: null }));
  sCancel = reduceRingEvent(sCancel, ev('done', { run_id: 'rr_cancel01', status: 'cancelled', summary: 'Cancelled', remaining: [], undo: [] }));
  const cancelOk = sCancel.approval_inactive === true && sCancel.cards[0]?.status === 'inactive';

  const ok = visualsOk && tsOk && stampOk && v2Ok && cancelOk;
  const diff = !visualsOk
    ? `expected ${expected.join(',')} got ${actual.join(',')}`
    : !tsOk
      ? `delegation ts merge failed: ${JSON.stringify(dg)}`
      : !stampOk
        ? `delegation arrival stamp failed: ${JSON.stringify(dg2)}`
        : !v2Ok
          ? `v2 state checks failed: draft=${sawDraftFlag} verified=${sawVerifiedFlag} resume=${resumeReplayCursor(s.last_seq, 5)}`
          : !cancelOk
            ? `cancel inactive transition failed: approval_inactive=${sCancel.approval_inactive} card=${sCancel.cards[0]?.status}`
            : '';
  return { ok, diff };
}
