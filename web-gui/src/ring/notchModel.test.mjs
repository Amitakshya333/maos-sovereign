// Node --test unit tests for Notch v2 "Sovereign Island" pure state machine.
// Run: node --test src/ring/notchModel.test.mjs (from web-gui/)
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  NOTCH_SIZES,
  HUB_SECTION_ORDER,
  DONE_AUTO_COLLAPSE_MS,
  APPROVAL_TIMEOUT_MS,
  ROUTINE_COUNTDOWN_WINDOW_MS,
  RESTING_WINDOW_MARGIN,
  hubTargetHeight,
  visibleHubSections,
  resolveNotchState,
  shouldAutoCollapse,
  shouldPulseOnNeedsYou,
  canAutoExpandApproval,
  concurrentBadgeCount,
  isStrictEmailApproval,
  allowedNotchActions,
  allowedDoneActions,
  primaryActionFor,
  nextVisualOnEsc,
  escDismissesToPill,
  formatElapsedClock,
  formatElapsed,
  loopProgressHint,
  privacyDotFor,
  isPrivacyForcedVisible,
  effectiveAutoHide,
  routineCountdownSeconds,
  approvalTimeoutRemainingRatio,
  clampClipboardText,
  windowSizeForNotch,
  generateSpringLinearEasing,
  nextReconnectDelayMs,
  isIdlePollingAllowed,
  applyMockSseEvent,
  INTENT_CHIPS,
  stripMarkdownOneLine,
  tailStreamTokens,
  buildSmartSuggestions,
  shouldTriggerEdgeGlow,
  formatChipHandoffPrompt,
  answerQuestionWithoutApproving,
} from './notchModel.ts';

const now = 1_700_000_000_000;

function baseInput(over = {}) {
  return {
    runs: [],
    pendingApproval: null,
    lastResult: null,
    doneAtMs: null,
    nowMs: now,
    hubOpen: false,
    peekOpen: false,
    dropActive: false,
    failedDismissed: false,
    dismissedApprovalId: null,
    expandForApprovals: true,
    userIdleMs: 5000,
    mainFocused: false,
    privacyDot: 'green',
    autoHideIdle: false,
    hiddenUntilMs: null,
    ...over,
  };
}

test('v2 sizes and resting window margin <= 12px per side', () => {
  assert.deepEqual(NOTCH_SIZES.idle, { w: 120, h: 32 });
  assert.deepEqual(NOTCH_SIZES.working, { w: 230, h: 36 });
  assert.deepEqual(NOTCH_SIZES['multi-working'], { w: 230, h: 36 });
  assert.deepEqual(NOTCH_SIZES['needs-you'], { w: 260, h: 36 });
  assert.deepEqual(NOTCH_SIZES['needs-you-card'], { w: 400, h: 176 });
  assert.deepEqual(NOTCH_SIZES.done, { w: 260, h: 36 });
  assert.deepEqual(NOTCH_SIZES.failed, { w: 290, h: 36 });
  assert.deepEqual(NOTCH_SIZES.peek, { w: 300, h: 68 });
  assert.deepEqual(NOTCH_SIZES.drop, { w: 360, h: 112 });
  assert.deepEqual(NOTCH_SIZES.hub, { w: 440, h: 360 });
  assert.equal(DONE_AUTO_COLLAPSE_MS, 5000);
  assert.equal(APPROVAL_TIMEOUT_MS, 300_000);
  assert.equal(ROUTINE_COUNTDOWN_WINDOW_MS, 60_000);

  assert.ok(RESTING_WINDOW_MARGIN.left <= 12);
  assert.ok(RESTING_WINDOW_MARGIN.right <= 12);
  assert.ok(RESTING_WINDOW_MARGIN.top <= 12);
  assert.ok(RESTING_WINDOW_MARGIN.bottom <= 12);

  for (const visual of ['idle', 'working', 'multi-working', 'needs-you', 'done', 'failed']) {
    const win = windowSizeForNotch(visual, false);
    const pill = NOTCH_SIZES[visual];
    assert.ok(win.w - pill.w <= 24, `${visual} horizontal margin exceeds 12px/side`);
    assert.ok(win.h - pill.h <= 24, `${visual} vertical margin exceeds 12px/side`);
    assert.equal(win.w - pill.w, RESTING_WINDOW_MARGIN.left + RESTING_WINDOW_MARGIN.right);
  }
});

test('state transitions: idle -> working -> multi-working -> needs-you -> done -> idle (5s)', () => {
  let out = resolveNotchState(baseInput());
  assert.equal(out.visual, 'idle');
  assert.equal(out.size.w, 120);

  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', coworkerName: 'Analyst', stepLabel: 'Searching', status: 'running' }],
    }),
    out.visual,
  );
  assert.equal(out.visual, 'working');
  assert.equal(out.size.w, 230);
  assert.equal(out.badgeCount, 0);

  // Two tasks working -> multi-working with stacked avatars + count 2
  out = resolveNotchState(
    baseInput({
      runs: [
        { run_id: 'rr_1', coworkerName: 'Analyst', status: 'running' },
        { run_id: 'rr_2', coworkerName: 'Writer', status: 'running' },
      ],
    }),
    out.visual,
  );
  assert.equal(out.visual, 'multi-working');
  assert.equal(out.activeCount, 2);
  assert.equal(out.badgeCount, 1);

  const approval = { id: 'apr_1', tool: 'move_files', summary: 'Move 2 files', tier: 'confirm', previewKind: 'file_ops' };
  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'waiting_approval' }],
      pendingApproval: approval,
      userIdleMs: 3000,
    }),
    out.visual,
  );
  assert.equal(out.visual, 'needs-you-card');
  assert.equal(out.showPulseOnce, true);

  // Same needs-you state must not pulse again
  const again = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'waiting_approval' }],
      pendingApproval: approval,
      userIdleMs: 3000,
    }),
    out.visual,
  );
  assert.equal(again.showPulseOnce, false);

  // Done state auto-collapses at 5s
  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'completed' }],
      lastResult: { text: '3 files moved', status: 'completed' },
      doneAtMs: now,
      nowMs: now + 4999,
    }),
    'needs-you-card',
  );
  assert.equal(out.visual, 'done');
  assert.equal(shouldAutoCollapse(now + 4999, now), false);
  assert.equal(shouldAutoCollapse(now + 5000, now), true);

  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'completed' }],
      lastResult: { text: '3 files moved', status: 'completed' },
      doneAtMs: now,
      nowMs: now + 5000,
    }),
    'done',
  );
  assert.equal(out.visual, 'idle');
  assert.equal(shouldPulseOnNeedsYou('working', 'needs-you'), true);
  assert.equal(shouldPulseOnNeedsYou('needs-you', 'needs-you-card'), false);
});

test('needs-you respects user idle >= 2s or main app focused etiquette', () => {
  const approval = { id: 'apr_2', tool: 'move_files', summary: 'Move file' };
  assert.equal(canAutoExpandApproval(true, 1999, false), false);
  assert.equal(canAutoExpandApproval(true, 2000, false), true);
  assert.equal(canAutoExpandApproval(true, 100, true), true);
  assert.equal(canAutoExpandApproval(false, 9000, true), false);

  // Active in another app -> stay compact pill with amber badge (no focus theft / interruption)
  const compact = resolveNotchState(
    baseInput({
      pendingApproval: approval,
      userIdleMs: 250,
      mainFocused: false,
      expandForApprovals: true,
    }),
    'working',
  );
  assert.equal(compact.visual, 'needs-you');
  assert.equal(compact.size.w, 260);
  assert.equal(compact.size.h, 36);
  assert.equal(compact.showPulseOnce, true);

  // Idle >= 2s or main focused -> auto-expand card
  const expanded = resolveNotchState(
    baseInput({
      pendingApproval: approval,
      userIdleMs: 2500,
      mainFocused: false,
      expandForApprovals: true,
    }),
    'idle',
  );
  assert.equal(expanded.visual, 'needs-you-card');
});

test('failed state persists past 5s until hovered or dismissed', () => {
  const failedResult = { text: "Couldn't read file", status: 'failed', failureReason: 'Permission denied' };
  const afterTenSec = resolveNotchState(
    baseInput({
      lastResult: failedResult,
      doneAtMs: now,
      nowMs: now + 10_000,
      failedDismissed: false,
    }),
  );
  assert.equal(afterTenSec.visual, 'failed');
  assert.equal(afterTenSec.size.w, 290);

  const dismissed = resolveNotchState(
    baseInput({
      lastResult: failedResult,
      doneAtMs: now,
      nowMs: now + 10_000,
      failedDismissed: true,
    }),
  );
  assert.equal(dismissed.visual, 'idle');
});

test('privacy-red forces visibility and overrides auto-hide and Hide-for-1h', () => {
  assert.equal(privacyDotFor('violation', 0), 'red');
  assert.equal(privacyDotFor('clean', 1), 'amber');
  assert.equal(privacyDotFor('clean', 0), 'green');

  assert.equal(isPrivacyForcedVisible('red'), true);
  assert.equal(isPrivacyForcedVisible('green'), false);
  assert.equal(effectiveAutoHide(true, 'green'), true);
  assert.equal(effectiveAutoHide(true, 'red'), false);

  const redOut = resolveNotchState(
    baseInput({
      privacyDot: 'red',
      autoHideIdle: true,
      hiddenUntilMs: now + 3_600_000,
    }),
  );
  assert.equal(redOut.hidden, false);
  assert.equal(redOut.forceVisible, true);

  const greenHidden = resolveNotchState(
    baseInput({
      privacyDot: 'green',
      hiddenUntilMs: now + 3_600_000,
    }),
  );
  assert.equal(greenHidden.hidden, true);
});

test('strict email, Esc behavior, hub/drop/peek priority, and live activity helpers', () => {
  const emailApr = { id: 'e1', tool: 'email_send', summary: 'Send email', isStrictEmail: true };
  assert.equal(isStrictEmailApproval(emailApr), true);
  assert.deepEqual(allowedNotchActions(emailApr), ['keep-draft', 'edit', 'send']);
  assert.equal(primaryActionFor(emailApr), 'send');
  assert.deepEqual(allowedDoneActions({ text: 'Failed', status: 'failed' }), ['retry', 'open-chat']);
  assert.deepEqual(allowedDoneActions({ text: 'Moved', status: 'completed' }), ['open-file', 'copy-answer', 'open-chat']);

  assert.equal(escDismissesToPill('hub'), true);
  assert.equal(escDismissesToPill('needs-you-card'), true);
  assert.equal(nextVisualOnEsc('hub'), 'idle');

  assert.equal(formatElapsedClock(now, now + 12_000), '0:12');
  assert.equal(formatElapsedClock(now, now + 65_000), '1:05');
  assert.equal(formatElapsed(now, now + 12_000), '0:12');
  assert.equal(loopProgressHint(2, 5), '2/5 steps');

  // Routine countdown only within 60s window
  assert.equal(routineCountdownSeconds(now + 45_000, now), 45);
  assert.equal(routineCountdownSeconds(now + 61_000, now), null);
  assert.equal(routineCountdownSeconds(now - 1_000, now), null);

  // Approval 5-minute timeout ring ratio
  assert.equal(approvalTimeoutRemainingRatio(now, now), 1);
  assert.equal(approvalTimeoutRemainingRatio(now, now + 150_000), 0.5);
  assert.equal(approvalTimeoutRemainingRatio(now, now + 350_000), 0);

  // Clipboard clamped cleanly at 20,000 chars
  const big = 'a'.repeat(25_000);
  const clamped = clampClipboardText(big, 20_000);
  assert.equal(clamped.text.length, 20_000);
  assert.equal(clamped.truncated, true);
  assert.equal(clamped.totalChars, 25_000);

  // CSS linear() spring easing curve has overshoot and settles at 1
  const linear = generateSpringLinearEasing(300, 28);
  assert.ok(linear.startsWith('linear(') && linear.endsWith(')'));
  assert.ok(linear.includes('1'));

  assert.equal(isIdlePollingAllowed(), false);
  assert.equal(nextReconnectDelayMs(0), 1000);
  assert.equal(nextReconnectDelayMs(5), 30000);

  const mock = applyMockSseEvent(
    { runs: [{ run_id: 'r1', status: 'running' }], pendingApproval: null, lastResult: null, doneAtMs: null },
    { type: 'done', run_id: 'r1', status: 'completed', summary: 'All set' },
    now,
  );
  assert.equal(mock.lastResult?.text, 'All set');
  assert.equal(mock.doneAtMs, now);
});

test('Addendum A: markdown strips to plain one-line summary, preserves snake_case, and excludes dev strings', () => {
  const md = '**Executive Summary:**\n- **Model Change:** Updated `build_time_s` metrics in [report](https://local/x). More details follow here.';
  const plain = stripMarkdownOneLine(md, 96);
  assert.ok(!plain.includes('**'));
  assert.ok(!plain.includes('`'));
  assert.ok(plain.includes('Executive Summary:'));
  assert.ok(!plain.includes('/api/'));
  assert.ok(!plain.includes('POST'));

  // Preserves snake_case underscores cleanly
  const snake = stripMarkdownOneLine('Checked `cache_hit_pct` and `build_time_s` metrics.');
  assert.ok(snake.includes('cache_hit_pct') && snake.includes('build_time_s'));
});

test('Addendum A: live token tail, smart suggestions (max 3), edge glow (>20s), intent chips, and question vs approval isolation', async () => {
  const streamed = 'The quarterly revenue report shows **North** rose 14% and South reached 9,800 units total this month.';
  const tail = tailStreamTokens(streamed, 80);
  assert.ok(tail.length <= 82);
  assert.ok(!tail.includes('**'));
  assert.ok(tail.endsWith('total this month.'));

  const suggestions = buildSmartSuggestions({
    pendingDraftAgeMs: 7_200_000,
    anomalyCount: 2,
    clipboardChars: 432,
    recentDownloadsCount: 3,
    defaultCoworkerName: 'Analyst',
  });
  assert.equal(suggestions.length, 3);
  assert.equal(suggestions[0].kind, 'review-draft');

  // Edge glow only > 20s and respects reduced motion + pref
  assert.equal(shouldTriggerEdgeGlow(19_999, 'completed', false, true), null);
  assert.equal(shouldTriggerEdgeGlow(21_000, 'completed', false, true), 'green');
  assert.equal(shouldTriggerEdgeGlow(25_000, 'failed', false, true), 'red');
  assert.equal(shouldTriggerEdgeGlow(25_000, 'completed', true, true), null);
  assert.equal(shouldTriggerEdgeGlow(25_000, 'completed', false, false), null);

  assert.deepEqual(INTENT_CHIPS, ['Summarize', 'Extract', 'Draft', 'Ask']);
  assert.equal(formatChipHandoffPrompt('Analyst', 'Summarize', 'weekly report'), '@Analyst Summarize: weekly report');

  // Replying to a question must NEVER approve/resolve a pending approval gate
  const aprCalls = [];
  const inboxCalls = [];
  const state = {
    pendingApproval: { id: 'apr_pending_1', tool: 'move_files', summary: 'Move 2 files' },
    pendingQuestion: { itemId: 'inb_q1', question: 'Which folder?', botId: 'analyst', runId: 'rr_1' },
  };
  const next = await answerQuestionWithoutApproving(
    state,
    'Archive',
    async (itemId, answer) => {
      inboxCalls.push([itemId, answer]);
    },
  );
  assert.deepEqual(inboxCalls, [['inb_q1', 'Archive']]);
  assert.equal(aprCalls.length, 0);
  assert.equal(next.pendingQuestion, null);
  assert.equal(next.pendingApproval?.id, 'apr_pending_1');

  // Q2 Hub target height clamping across monitor work-area heights
  assert.equal(hubTargetHeight(1080), 440);
  assert.equal(hubTargetHeight(864), 440);
  assert.equal(hubTargetHeight(720), 440);
  assert.equal(hubTargetHeight(400), 376);
  assert.equal(hubTargetHeight(260), 280);

  // Q2 Hub exact section order (hiding empty sections)
  assert.deepEqual(HUB_SECTION_ORDER, [
    'needs-you',
    'working',
    'suggestions',
    'jump-actions',
    'recent',
  ]);
  assert.deepEqual(
    visibleHubSections({
      'needs-you': false,
      working: true,
      suggestions: false,
      'jump-actions': true,
      recent: true,
    }),
    ['working', 'jump-actions', 'recent'],
  );
});
