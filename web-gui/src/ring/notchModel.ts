// OS-level Notch state machine (pure, no DOM/React).
// Priority: Needs-you > Working > Composer/Expanded > Done > Idle.
// Concurrent runs surface a +N counter badge. Done auto-collapses after ~6s.
// Strict email approvals ONLY expose Keep draft / Edit / Send (never Always).
// Enter = primary action, Esc = dismiss to pill (NOT deny).

export type NotchVisual = 'idle' | 'working' | 'needs-you' | 'done' | 'expanded' | 'composer';

export interface NotchSize {
  w: number;
  h: number;
}

export const NOTCH_SIZES: Record<NotchVisual, NotchSize> = {
  idle: { w: 180, h: 32 },
  working: { w: 360, h: 40 },
  'needs-you': { w: 420, h: 210 },
  done: { w: 380, h: 88 },
  expanded: { w: 420, h: 320 },
  composer: { w: 420, h: 120 },
};

export const DONE_AUTO_COLLAPSE_MS = 6000;

export type NotchRunStatus = 'running' | 'waiting_approval' | 'completed' | 'partial' | 'failed' | 'cancelled';

export interface NotchRunSummary {
  run_id: string;
  coworkerName?: string;
  stepLabel?: string;
  startedAtMs?: number;
  doneSteps?: number;
  plannedSteps?: number;
  status: NotchRunStatus;
}

export type NotchApprovalKind = 'file_ops' | 'email' | 'memory' | 'undo' | 'step' | 'other';

export interface NotchApprovalSummary {
  id: string;
  tool: string;
  summary: string;
  tier?: string;
  previewKind?: NotchApprovalKind;
  isStrictEmail?: boolean;
}

export interface NotchResultSummary {
  text: string;
  status: 'completed' | 'partial' | 'failed' | 'cancelled';
  failureReason?: string;
}

export interface NotchInput {
  runs: NotchRunSummary[];
  pendingApproval: NotchApprovalSummary | null;
  lastResult: NotchResultSummary | null;
  doneAtMs: number | null;
  nowMs: number;
  expanded: boolean;
  composerOpen: boolean;
  dismissedApprovalId?: string | null;
}

export interface NotchOutput {
  visual: NotchVisual;
  size: NotchSize;
  badgeCount: number;
  activeRun: NotchRunSummary | null;
  showPulseOnce: boolean;
}

export type PrivacyDot = 'green' | 'amber' | 'red';

export function privacyDotFor(netStatus: string | null | undefined, externalCount: number): PrivacyDot {
  if (netStatus === 'violation') return 'red';
  if (netStatus === 'monitor_error') return 'amber';
  if ((externalCount ?? 0) > 0) return 'amber';
  if (netStatus === 'clean') return 'green';
  return 'amber';
}

export function formatElapsed(startedAtMs: number, nowMs: number): string {
  const secs = Math.max(0, Math.floor((nowMs - startedAtMs) / 1000));
  if (secs < 60) return `${secs}s`;
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m}m ${s.toString().padStart(2, '0')}s`;
}

export function loopProgressHint(doneSteps?: number, plannedSteps?: number): string {
  if (typeof doneSteps !== 'number' || typeof plannedSteps !== 'number') return '';
  if (plannedSteps <= 0) return '';
  return `${doneSteps}/${plannedSteps} steps`;
}

export function isStrictEmailApproval(approval: NotchApprovalSummary | null | undefined): boolean {
  if (!approval) return false;
  if (approval.isStrictEmail) return true;
  if (approval.previewKind === 'email') return true;
  if (approval.tier === 'strict') return true;
  return false;
}

export type NotchActionId =
  | 'allow'
  | 'deny'
  | 'open'
  | 'keep-draft'
  | 'edit'
  | 'send'
  | 'open-file'
  | 'copy-answer'
  | 'open-chat'
  | 'retry'
  | 'stop';

export function allowedNotchActions(approval: NotchApprovalSummary | null | undefined): NotchActionId[] {
  if (!approval) return [];
  if (isStrictEmailApproval(approval)) {
    return ['keep-draft', 'edit', 'send'];
  }
  return ['allow', 'deny', 'open'];
}

export function allowedDoneActions(result: NotchResultSummary | null | undefined): NotchActionId[] {
  if (!result) return [];
  if (result.status === 'failed' || result.status === 'cancelled') {
    return ['retry', 'open-chat'];
  }
  return ['open-file', 'copy-answer', 'open-chat'];
}

export function primaryActionFor(approval: NotchApprovalSummary | null | undefined): NotchActionId | null {
  if (!approval) return null;
  if (isStrictEmailApproval(approval)) return 'send';
  return 'allow';
}

export function escDismissesToPill(visual: NotchVisual): boolean {
  return visual === 'needs-you' || visual === 'expanded' || visual === 'composer';
}

export function nextVisualOnEsc(visual: NotchVisual): NotchVisual {
  if (visual === 'needs-you' || visual === 'expanded' || visual === 'composer') return 'idle';
  return visual;
}

export function shouldAutoCollapse(nowMs: number, doneAtMs: number | null): boolean {
  if (doneAtMs === null || doneAtMs === undefined) return false;
  return nowMs - doneAtMs >= DONE_AUTO_COLLAPSE_MS;
}

export function shouldPulseOnNeedsYou(prevVisual: NotchVisual, nextVisual: NotchVisual): boolean {
  return prevVisual !== 'needs-you' && nextVisual === 'needs-you';
}

export function concurrentBadgeCount(runs: NotchRunSummary[]): number {
  const active = runs.filter((r) => r.status === 'running' || r.status === 'waiting_approval');
  return active.length > 1 ? active.length - 1 : 0;
}

function activeRunFor(runs: NotchRunSummary[]): NotchRunSummary | null {
  const waiting = runs.find((r) => r.status === 'waiting_approval');
  if (waiting) return waiting;
  const running = runs.find((r) => r.status === 'running');
  return running ?? null;
}

export function resolveNotchState(input: NotchInput, prevVisual?: NotchVisual): NotchOutput {
  const runs = input.runs ?? [];
  const approval = input.pendingApproval && input.dismissedApprovalId !== input.pendingApproval.id
    ? input.pendingApproval
    : input.dismissedApprovalId
      ? null
      : input.pendingApproval;
  const hasApproval = Boolean(approval);
  const active = activeRunFor(runs);
  const hasWorking = Boolean(active);
  const doneExpired = shouldAutoCollapse(input.nowMs, input.doneAtMs);
  const hasFreshDone = Boolean(input.lastResult) && !doneExpired;

  let visual: NotchVisual = 'idle';
  if (hasApproval) {
    visual = 'needs-you';
  } else if (input.expanded) {
    visual = 'expanded';
  } else if (input.composerOpen) {
    visual = 'composer';
  } else if (hasWorking) {
    visual = 'working';
  } else if (hasFreshDone) {
    visual = 'done';
  } else {
    visual = 'idle';
  }

  return {
    visual,
    size: NOTCH_SIZES[visual],
    badgeCount: concurrentBadgeCount(runs),
    activeRun: active,
    showPulseOnce: prevVisual !== undefined ? shouldPulseOnNeedsYou(prevVisual, visual) : visual === 'needs-you',
  };
}

export function nextReconnectDelayMs(attempt: number): number {
  const n = Math.max(0, Math.floor(attempt));
  const delay = 1000 * 2 ** n;
  return Math.min(30000, delay);
}

export function isIdlePollingAllowed(): boolean {
  return false;
}

// Pure SSE-event reducer for tests / NotchWindow (no network).
export type MockSseEvent =
  | { type: 'approval_required'; approval: NotchApprovalSummary; run_id: string }
  | { type: 'approval_resolved'; id: string; decision: 'allowed' | 'denied' }
  | { type: 'done'; run_id: string; status: 'completed' | 'partial' | 'failed' | 'cancelled'; summary: string }
  | { type: 'step_started'; run_id: string; label: string };

export interface MockNotchSseState {
  runs: NotchRunSummary[];
  pendingApproval: NotchApprovalSummary | null;
  lastResult: NotchResultSummary | null;
  doneAtMs: number | null;
}

export function applyMockSseEvent(
  state: MockNotchSseState,
  event: MockSseEvent,
  nowMs: number,
): MockNotchSseState {
  switch (event.type) {
    case 'approval_required':
      return {
        ...state,
        runs: state.runs.map((r) =>
          r.run_id === event.run_id ? { ...r, status: 'waiting_approval' as NotchRunStatus } : r,
        ),
        pendingApproval: event.approval,
      };
    case 'approval_resolved':
      if (!state.pendingApproval || state.pendingApproval.id !== event.id) return state;
      return { ...state, pendingApproval: null };
    case 'done':
      return {
        ...state,
        runs: state.runs.map((r) =>
          r.run_id === event.run_id ? { ...r, status: event.status } : r,
        ),
        pendingApproval: null,
        lastResult: { text: event.summary, status: event.status },
        doneAtMs: nowMs,
      };
    case 'step_started':
      return {
        ...state,
        runs: state.runs.map((r) =>
          r.run_id === event.run_id ? { ...r, stepLabel: event.label, status: 'running' as NotchRunStatus } : r,
        ),
      };
    default:
      return state;
  }
}
