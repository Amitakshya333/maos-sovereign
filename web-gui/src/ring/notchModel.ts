// OS-level Notch v2 "Sovereign Island" pure state machine + spring easing (no DOM/React).
// Priority: Drop/Hub (explicit user intent) > Needs-you > Working/Multi-working > Done (5s) > Failed (persistent) > Idle.
// Etiquette: Needs-you auto-expands ONLY when userIdleMs >= 2000 or mainFocused is true (and expandForApprovals is on).
// Privacy-red: forces visibility and overrides auto-hide / Hide-1h until Monitor is opened.

export type NotchVisual =
  | 'idle'
  | 'working'
  | 'multi-working'
  | 'needs-you'
  | 'needs-you-card'
  | 'done'
  | 'failed'
  | 'peek'
  | 'drop'
  | 'hub'
  | 'expanded'
  | 'composer';

export interface NotchSize {
  w: number;
  h: number;
}

export const NOTCH_SIZES: Record<NotchVisual, NotchSize> = {
  idle: { w: 120, h: 32 },
  working: { w: 340, h: 36 },
  'multi-working': { w: 230, h: 36 },
  'needs-you': { w: 260, h: 36 },
  'needs-you-card': { w: 400, h: 176 },
  done: { w: 260, h: 36 },
  failed: { w: 290, h: 36 },
  peek: { w: 300, h: 68 },
  drop: { w: 360, h: 112 },
  hub: { w: 440, h: 360 },
  expanded: { w: 440, h: 360 },
  composer: { w: 440, h: 360 },
};

export const DONE_AUTO_COLLAPSE_MS = 5000;
export const APPROVAL_TIMEOUT_MS = 300_000;
export const ROUTINE_COUNTDOWN_WINDOW_MS = 60_000;
export const APPROVAL_IDLE_AUTO_EXPAND_MS = 2000;
export const HOVER_PEEK_DELAY_MS = 400;

export const RESTING_WINDOW_MARGIN = {
  left: 10,
  right: 10,
  top: 4,
  bottom: 12,
} as const;

export const MORPH_WINDOW_MARGIN = {
  left: 16,
  right: 16,
  top: 6,
  bottom: 20,
} as const;

export interface NotchWindowGeometry {
  w: number;
  h: number;
  padLeft: number;
  padRight: number;
  padTop: number;
  padBottom: number;
}

export const HUB_SECTION_ORDER = [
  'needs-you',
  'working',
  'suggestions',
  'jump-actions',
  'recent',
] as const;

export type HubSectionId = (typeof HUB_SECTION_ORDER)[number];

export function visibleHubSections(presence: Record<HubSectionId, boolean>): HubSectionId[] {
  return HUB_SECTION_ORDER.filter((id) => Boolean(presence[id]));
}

export function hubTargetHeight(workAreaHeight: number): number {
  if (!Number.isFinite(workAreaHeight)) return 360;
  return Math.min(440, Math.max(280, Math.floor(workAreaHeight - 24)));
}

export function windowSizeForNotch(visual: NotchVisual, isMorphing = false): NotchWindowGeometry {
  const pill = NOTCH_SIZES[visual];
  const m = isMorphing ? MORPH_WINDOW_MARGIN : RESTING_WINDOW_MARGIN;
  return {
    w: pill.w + m.left + m.right,
    h: pill.h + m.top + m.bottom,
    padLeft: m.left,
    padRight: m.right,
    padTop: m.top,
    padBottom: m.bottom,
  };
}

export type NotchRunStatus = 'running' | 'waiting_approval' | 'completed' | 'partial' | 'failed' | 'cancelled';

export interface NotchRunSummary {
  run_id: string;
  coworkerName?: string;
  botId?: string;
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
  createdAtMs?: number;
  coworkerName?: string;
}

export interface NotchResultSummary {
  text: string;
  status: 'completed' | 'partial' | 'failed' | 'cancelled';
  failureReason?: string;
  coworkerName?: string;
  runId?: string;
}

export type PrivacyDot = 'green' | 'amber' | 'red';

export interface NotchInput {
  runs: NotchRunSummary[];
  pendingApproval: NotchApprovalSummary | null;
  lastResult: NotchResultSummary | null;
  doneAtMs: number | null;
  nowMs: number;
  hubOpen?: boolean;
  peekOpen?: boolean;
  dropActive?: boolean;
  failedDismissed?: boolean;
  expanded?: boolean;
  composerOpen?: boolean;
  dismissedApprovalId?: string | null;
  expandForApprovals?: boolean;
  userIdleMs?: number;
  mainFocused?: boolean;
  privacyDot?: PrivacyDot;
  autoHideIdle?: boolean;
  hiddenUntilMs?: number | null;
}

export interface NotchOutput {
  visual: NotchVisual;
  size: NotchSize;
  windowGeometry: NotchWindowGeometry;
  activeCount: number;
  badgeCount: number;
  activeRun: NotchRunSummary | null;
  secondaryRun: NotchRunSummary | null;
  showPulseOnce: boolean;
  hidden: boolean;
  forceVisible: boolean;
}

export function privacyDotFor(netStatus: string | null | undefined, externalCount: number): PrivacyDot {
  if (netStatus === 'violation') return 'red';
  if (netStatus === 'lan_scoped') return 'amber';
  if (netStatus === 'monitor_error') return 'amber';
  if ((externalCount ?? 0) > 0) return 'amber';
  if (netStatus === 'clean') return 'green';
  return 'amber';
}

export function isPrivacyForcedVisible(dot: PrivacyDot | undefined): boolean {
  return dot === 'red';
}

export function effectiveAutoHide(autoHidePref: boolean, dot: PrivacyDot | undefined): boolean {
  if (isPrivacyForcedVisible(dot)) return false;
  return autoHidePref;
}

export function formatElapsedClock(startedAtMs: number, nowMs: number): string {
  const totalSecs = Math.max(0, Math.floor((nowMs - startedAtMs) / 1000));
  const mins = Math.floor(totalSecs / 60);
  const secs = totalSecs % 60;
  return `${mins}:${secs.toString().padStart(2, '0')}`;
}

export function formatElapsed(startedAtMs: number, nowMs: number): string {
  return formatElapsedClock(startedAtMs, nowMs);
}

export function loopProgressHint(doneSteps?: number, plannedSteps?: number): string {
  if (typeof doneSteps !== 'number' || typeof plannedSteps !== 'number') return '';
  if (plannedSteps <= 0) return '';
  return `${doneSteps}/${plannedSteps} steps`;
}

export function stepProgressRatio(doneSteps?: number, plannedSteps?: number): number {
  if (typeof doneSteps !== 'number' || typeof plannedSteps !== 'number' || plannedSteps <= 0) {
    return 0.15;
  }
  return Math.max(0.08, Math.min(1, doneSteps / plannedSteps));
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
  | 'stop'
  | 'dismiss';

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
  return (
    visual === 'hub' ||
    visual === 'drop' ||
    visual === 'peek' ||
    visual === 'needs-you-card' ||
    visual === 'expanded' ||
    visual === 'composer'
  );
}

export function nextVisualOnEsc(visual: NotchVisual): NotchVisual {
  if (escDismissesToPill(visual)) return 'idle';
  return visual;
}

export function shouldAutoCollapse(nowMs: number, doneAtMs: number | null): boolean {
  if (doneAtMs === null || doneAtMs === undefined) return false;
  return nowMs - doneAtMs >= DONE_AUTO_COLLAPSE_MS;
}

function isNeedsYouVisual(v: NotchVisual): boolean {
  return v === 'needs-you' || v === 'needs-you-card';
}

export function shouldPulseOnNeedsYou(prevVisual: NotchVisual, nextVisual: NotchVisual): boolean {
  return !isNeedsYouVisual(prevVisual) && isNeedsYouVisual(nextVisual);
}

export function canAutoExpandApproval(
  expandForApprovals = true,
  userIdleMs = 0,
  mainFocused = false,
): boolean {
  if (!expandForApprovals) return false;
  return mainFocused || userIdleMs >= APPROVAL_IDLE_AUTO_EXPAND_MS;
}

export function concurrentBadgeCount(runs: NotchRunSummary[]): number {
  const active = runs.filter((r) => r.status === 'running' || r.status === 'waiting_approval');
  return active.length > 1 ? active.length - 1 : 0;
}

function activeRunsOrdered(runs: NotchRunSummary[]): NotchRunSummary[] {
  const waiting = runs.filter((r) => r.status === 'waiting_approval');
  const running = runs.filter((r) => r.status === 'running');
  return [...waiting, ...running];
}

export function routineCountdownSeconds(nextRunAtMs: number | null | undefined, nowMs: number): number | null {
  if (typeof nextRunAtMs !== 'number' || !Number.isFinite(nextRunAtMs)) return null;
  const delta = nextRunAtMs - nowMs;
  if (delta < 0 || delta > ROUTINE_COUNTDOWN_WINDOW_MS) return null;
  return Math.ceil(delta / 1000);
}

export function approvalTimeoutRemainingRatio(
  createdAtMs: number | null | undefined,
  nowMs: number,
  timeoutMs = APPROVAL_TIMEOUT_MS,
): number {
  if (typeof createdAtMs !== 'number' || !Number.isFinite(createdAtMs) || timeoutMs <= 0) {
    return 1;
  }
  const elapsed = Math.max(0, nowMs - createdAtMs);
  return Math.max(0, Math.min(1, 1 - elapsed / timeoutMs));
}

export function clampClipboardText(
  raw: string,
  maxChars = 20_000,
): { text: string; truncated: boolean; totalChars: number } {
  const totalChars = raw.length;
  if (totalChars <= maxChars) {
    return { text: raw, truncated: false, totalChars };
  }
  return { text: raw.slice(0, maxChars), truncated: true, totalChars };
}

/**
 * Compute normalized spring displacement values [0..1] (semi-implicit Euler) for
 * stiffness ~300, damping ~28 (~3% overshoot, 340 ms duration) into a CSS `linear()` curve.
 */
export function generateSpringLinearEasing(stiffness = 300, damping = 28, mass = 1, samples = 24): string {
  const dt = 0.34 / samples;
  let x = 0;
  let v = 0;
  const pts: string[] = ['0'];
  for (let i = 1; i < samples; i++) {
    const accel = (stiffness * (1 - x) - damping * v) / mass;
    v += accel * dt;
    x += v * dt;
    pts.push(x.toFixed(4));
  }
  pts.push('1');
  return `linear(${pts.join(', ')})`;
}

export const ISLAND_SPRING_EASING = generateSpringLinearEasing(300, 28, 1, 24);
export const ISLAND_SPRING_DURATION_MS = 340;

export function resolveNotchState(input: NotchInput, prevVisual?: NotchVisual): NotchOutput {
  const runs = input.runs ?? [];
  const activeOrdered = activeRunsOrdered(runs);
  const active = activeOrdered[0] ?? null;
  const secondary = activeOrdered[1] ?? null;
  const approval =
    input.pendingApproval && input.dismissedApprovalId !== input.pendingApproval.id
      ? input.pendingApproval
      : null;

  const hubRequested = Boolean(input.hubOpen || input.expanded || input.composerOpen);
  const hasApproval = Boolean(approval);
  const hasWorking = activeOrdered.length > 0;
  const isFailure = input.lastResult?.status === 'failed' || input.lastResult?.status === 'cancelled';
  const doneExpired = shouldAutoCollapse(input.nowMs, input.doneAtMs);
  const hasFreshDone = Boolean(input.lastResult) && !isFailure && !doneExpired;
  const hasPersistentFailure = Boolean(input.lastResult) && isFailure && !input.failedDismissed;

  let visual: NotchVisual = 'idle';
  if (input.dropActive) {
    visual = 'drop';
  } else if (hubRequested) {
    visual = 'hub';
  } else if (hasApproval) {
    visual = canAutoExpandApproval(
      input.expandForApprovals ?? true,
      input.userIdleMs ?? 0,
      Boolean(input.mainFocused),
    )
      ? 'needs-you-card'
      : 'needs-you';
  } else if (input.peekOpen && (hasWorking || hasFreshDone || hasPersistentFailure)) {
    visual = 'peek';
  } else if (hasWorking) {
    visual = activeOrdered.length >= 2 ? 'multi-working' : 'working';
  } else if (hasFreshDone) {
    visual = 'done';
  } else if (hasPersistentFailure) {
    visual = 'failed';
  } else {
    visual = 'idle';
  }

  const privacyDot = input.privacyDot ?? 'green';
  const forceVisible = isPrivacyForcedVisible(privacyDot);
  const temporarilyHidden =
    !forceVisible &&
    typeof input.hiddenUntilMs === 'number' &&
    input.nowMs < input.hiddenUntilMs &&
    !hubRequested &&
    !input.dropActive &&
    !hasApproval;
  const hiddenByIdle =
    !forceVisible &&
    Boolean(input.autoHideIdle) &&
    visual === 'idle';
  const hidden = temporarilyHidden || hiddenByIdle;

  return {
    visual,
    size: NOTCH_SIZES[visual],
    windowGeometry: windowSizeForNotch(visual, false),
    activeCount: activeOrdered.length,
    badgeCount: concurrentBadgeCount(runs),
    activeRun: active,
    secondaryRun: secondary,
    showPulseOnce:
      prevVisual !== undefined
        ? shouldPulseOnNeedsYou(prevVisual, visual)
        : isNeedsYouVisual(visual),
    hidden,
    forceVisible,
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
  | { type: 'done'; run_id: string; status: 'completed' | 'partial' | 'failed' | 'cancelled'; summary: string; failureReason?: string }
  | { type: 'step_started'; run_id: string; label: string; doneSteps?: number; plannedSteps?: number };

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
        lastResult: {
          text: event.summary,
          status: event.status,
          failureReason: event.failureReason,
          runId: event.run_id,
        },
        doneAtMs: nowMs,
      };
    case 'step_started':
      return {
        ...state,
        runs: state.runs.map((r) =>
          r.run_id === event.run_id
            ? {
                ...r,
                stepLabel: event.label,
                doneSteps: event.doneSteps ?? r.doneSteps,
                plannedSteps: event.plannedSteps ?? r.plannedSteps,
                status: 'running' as NotchRunStatus,
              }
            : r,
        ),
      };
    default:
      return state;
  }
}

export const INTENT_CHIPS = ['Summarize', 'Extract', 'Draft', 'Ask'] as const;
export type IntentChip = (typeof INTENT_CHIPS)[number];

export interface NotchQuestionSummary {
  itemId: string;
  question: string;
  botId?: string;
  coworkerName?: string;
  runId?: string;
  threadId?: string;
  createdAtMs?: number;
}

export interface SmartSuggestionInput {
  recentDownloadsCount?: number;
  anomalyCount?: number;
  pendingDraftAgeMs?: number | null;
  clipboardChars?: number;
  failedCount?: number;
  defaultCoworkerName?: string;
}

export interface SmartSuggestion {
  id: string;
  kind: 'review-draft' | 'open-anomalies' | 'clipboard-ask' | 'summarize-downloads' | 'retry-failed';
  label: string;
  actionLabel: string;
  prompt?: string;
  targetView?: string;
}

function stripMarkdownSyntax(raw: string): string {
  return raw
    .replace(/\[\[([^\]|]+)\|([^\]]+)\]\]/g, '$2')
    .replace(/\[\[([^\]]+)\]\]/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/`{1,3}([^`]+)`{1,3}/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/__([^_]+)__/g, '$1')
    .replace(/(^|\s)\*([^*]+)\*(?=\s|$|[.,!?;:])/g, '$1$2')
    .replace(/(^|\s)#{1,6}\s+/g, '$1')
    .replace(/(^|\n)\s*[-*+]\s+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

export function stripMarkdownOneLine(raw: string, maxChars = 110): string {
  const clean = stripMarkdownSyntax(raw);
  if (!clean) return '';
  const sentenceEnd = /[.!?](?:\s|$)/.exec(clean);
  const firstSentence = sentenceEnd ? clean.slice(0, sentenceEnd.index + 1).trim() : clean;
  if (firstSentence.length <= maxChars) return firstSentence;
  return `${firstSentence.slice(0, Math.max(1, maxChars - 1)).trimEnd()}…`;
}

export function tailStreamTokens(raw: string, maxChars = 80): string {
  const clean = stripMarkdownSyntax(raw);
  if (clean.length <= maxChars) return clean;
  const slice = clean.slice(clean.length - maxChars).trimStart();
  return `…${slice}`;
}

export function buildSmartSuggestions(input: SmartSuggestionInput): SmartSuggestion[] {
  const out: Array<SmartSuggestion & { rank: number }> = [];
  const coworker = input.defaultCoworkerName?.trim() || 'Analyst';

  if ((input.failedCount ?? 0) > 0) {
    out.push({
      rank: 100,
      id: 'sug-failed',
      kind: 'retry-failed',
      label: `${input.failedCount} task${input.failedCount === 1 ? '' : 's'} need attention`,
      actionLabel: 'Review',
      targetView: 'inbox',
    });
  }
  if (typeof input.pendingDraftAgeMs === 'number' && input.pendingDraftAgeMs >= 60_000) {
    const mins = Math.floor(input.pendingDraftAgeMs / 60_000);
    const ageLabel = mins >= 60 ? `${Math.floor(mins / 60)}h` : `${mins}m`;
    out.push({
      rank: 95,
      id: 'sug-draft',
      kind: 'review-draft',
      label: `Draft waiting ${ageLabel}`,
      actionLabel: 'Review',
      targetView: 'inbox',
    });
  }
  if ((input.anomalyCount ?? 0) > 0) {
    out.push({
      rank: 90,
      id: 'sug-anomalies',
      kind: 'open-anomalies',
      label: `Check found ${input.anomalyCount} anomal${input.anomalyCount === 1 ? 'y' : 'ies'}`,
      actionLabel: 'Open',
      targetView: 'vault',
    });
  }
  if ((input.clipboardChars ?? 0) > 0) {
    out.push({
      rank: 80,
      id: 'sug-clipboard',
      kind: 'clipboard-ask',
      label: `Clipboard: ${input.clipboardChars} chars`,
      actionLabel: `Ask ${coworker}`,
      prompt: `@${coworker} Summarize clipboard`,
    });
  }
  if ((input.recentDownloadsCount ?? 0) > 0) {
    const n = input.recentDownloadsCount ?? 0;
    out.push({
      rank: 70,
      id: 'sug-downloads',
      kind: 'summarize-downloads',
      label: `${n} recent file${n === 1 ? '' : 's'} in Downloads`,
      actionLabel: 'Summarize',
      prompt: `@${coworker} Summarize the recent files in Downloads`,
    });
  }

  out.sort((a, b) => b.rank - a.rank);
  return out.slice(0, 3).map(({ rank: _rank, ...rest }) => rest);
}

export function shouldTriggerEdgeGlow(
  runDurationMs: number,
  status: 'completed' | 'partial' | 'failed' | 'cancelled',
  reducedMotion: boolean,
  edgeGlowEnabled = true,
): 'green' | 'red' | null {
  if (!edgeGlowEnabled || reducedMotion || runDurationMs <= 20_000) return null;
  if (status === 'failed' || status === 'cancelled') return 'red';
  return 'green';
}

export function formatChipHandoffPrompt(
  coworkerName: string,
  intent: IntentChip | string,
  topic: string,
): string {
  const cw = coworkerName.trim() || 'Ring Lead';
  const cleanTopic = topic.trim();
  if (!cleanTopic) return `@${cw} ${intent}`;
  return `@${cw} ${intent}: ${cleanTopic}`;
}

export async function answerQuestionWithoutApproving(
  state: {
    pendingApproval: NotchApprovalSummary | null;
    pendingQuestion: NotchQuestionSummary | null;
  },
  answer: string,
  resolveQuestionFn: (itemId: string, answerText: string) => Promise<unknown>,
): Promise<{
  pendingApproval: NotchApprovalSummary | null;
  pendingQuestion: NotchQuestionSummary | null;
}> {
  const trimmed = answer.trim();
  if (!state.pendingQuestion || !trimmed) return state;
  await resolveQuestionFn(state.pendingQuestion.itemId, trimmed);
  return {
    pendingApproval: state.pendingApproval,
    pendingQuestion: null,
  };
}
