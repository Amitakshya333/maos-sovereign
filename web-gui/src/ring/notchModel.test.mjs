// Node --test runnable unit tests for notchModel (pure state machine).
// Run: node --test src/ring/notchModel.test.mjs  (from web-gui/)
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  NOTCH_SIZES,
  DONE_AUTO_COLLAPSE_MS,
  resolveNotchState,
  shouldAutoCollapse,
  shouldPulseOnNeedsYou,
  concurrentBadgeCount,
  isStrictEmailApproval,
  allowedNotchActions,
  primaryActionFor,
  nextVisualOnEsc,
  escDismissesToPill,
  formatElapsed,
  loopProgressHint,
  privacyDotFor,
  nextReconnectDelayMs,
  isIdlePollingAllowed,
  applyMockSseEvent,
} from './notchModel.ts';

const now = 1_700_000_000_000;

function baseInput(over = {}) {
  return {
    runs: [],
    pendingApproval: null,
    lastResult: null,
    doneAtMs: null,
    nowMs: now,
    expanded: false,
    composerOpen: false,
    dismissedApprovalId: null,
    ...over,
  };
}

test('sizes match OS spec', () => {
  assert.deepEqual(NOTCH_SIZES.idle, { w: 180, h: 32 });
  assert.deepEqual(NOTCH_SIZES.working, { w: 360, h: 40 });
  assert.deepEqual(NOTCH_SIZES['needs-you'], { w: 420, h: 210 });
  assert.deepEqual(NOTCH_SIZES.done, { w: 380, h: 88 });
  assert.deepEqual(NOTCH_SIZES.expanded, { w: 420, h: 320 });
  assert.deepEqual(NOTCH_SIZES.composer, { w: 420, h: 120 });
  assert.equal(DONE_AUTO_COLLAPSE_MS, 6000);
});

test('idle -> working -> needs-you -> done -> idle (6s collapse)', () => {
  let out = resolveNotchState(baseInput());
  assert.equal(out.visual, 'idle');

  out = resolveNotchState(
    baseInput({ runs: [{ run_id: 'rr_1', status: 'running', stepLabel: 'Searching files' }] }),
    out.visual,
  );
  assert.equal(out.visual, 'working');
  assert.equal(out.size.w, 360);

  const approval = { id: 'apr_1', tool: 'move_files', summary: 'Move 3 files', tier: 'confirm', previewKind: 'file_ops' };
  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'waiting_approval' }],
      pendingApproval: approval,
    }),
    out.visual,
  );
  assert.equal(out.visual, 'needs-you');
  assert.equal(out.showPulseOnce, true);

  // second resolve with same needs-you must not re-pulse
  const again = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'waiting_approval' }],
      pendingApproval: approval,
    }),
    'needs-you',
  );
  assert.equal(again.showPulseOnce, false);

  // approval resolved + done
  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'completed' }],
      lastResult: { text: 'Moved 3 files', status: 'completed' },
      doneAtMs: now,
      nowMs: now + 1000,
    }),
    'needs-you',
  );
  assert.equal(out.visual, 'done');

  // after 6s -> idle
  assert.equal(shouldAutoCollapse(now + 5999, now), false);
  assert.equal(shouldAutoCollapse(now + 6000, now), true);
  out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'rr_1', status: 'completed' }],
      lastResult: { text: 'Moved 3 files', status: 'completed' },
      doneAtMs: now,
      nowMs: now + 6000,
    }),
    'done',
  );
  assert.equal(out.visual, 'idle');
  assert.equal(shouldPulseOnNeedsYou('done', 'needs-you'), true);
  assert.equal(shouldPulseOnNeedsYou('needs-you', 'needs-you'), false);
});

test('priority: needs-you > working > composer/expanded > done > idle', () => {
  const approval = { id: 'a', tool: 'move_files', summary: 'x' };
  const working = [{ run_id: 'r1', status: 'running' }];
  const done = { text: 'ok', status: 'completed' };
  assert.equal(
    resolveNotchState(baseInput({ runs: working, pendingApproval: approval, lastResult: done, doneAtMs: now, expanded: true, composerOpen: true })).visual,
    'needs-you',
  );
  assert.equal(
    resolveNotchState(baseInput({ runs: working, expanded: true, composerOpen: true, lastResult: done, doneAtMs: now })).visual,
    'expanded',
  );
  assert.equal(
    resolveNotchState(baseInput({ runs: working, composerOpen: true, lastResult: done, doneAtMs: now })).visual,
    'composer',
  );
  assert.equal(resolveNotchState(baseInput({ runs: working, lastResult: done, doneAtMs: now })).visual, 'working');
  assert.equal(
    resolveNotchState(baseInput({ runs: [{ run_id: 'r1', status: 'completed' }], lastResult: done, doneAtMs: now })).visual,
    'done',
  );
  assert.equal(resolveNotchState(baseInput()).visual, 'idle');
});

test('concurrent +N badge', () => {
  assert.equal(concurrentBadgeCount([]), 0);
  assert.equal(concurrentBadgeCount([{ run_id: 'a', status: 'running' }]), 0);
  assert.equal(
    concurrentBadgeCount([
      { run_id: 'a', status: 'running' },
      { run_id: 'b', status: 'waiting_approval' },
      { run_id: 'c', status: 'completed' },
    ]),
    1,
  );
  const out = resolveNotchState(
    baseInput({
      runs: [
        { run_id: 'a', status: 'running' },
        { run_id: 'b', status: 'running' },
        { run_id: 'c', status: 'running' },
      ],
    }),
  );
  assert.equal(out.badgeCount, 2);
  assert.equal(out.visual, 'working');
});

test('strict email: Keep draft / Edit / Send only, never Always', () => {
  const strict = { id: 'apr_e', tool: 'email_send', summary: 'Send Q report', tier: 'strict', previewKind: 'email' };
  assert.equal(isStrictEmailApproval(strict), true);
  assert.deepEqual(allowedNotchActions(strict), ['keep-draft', 'edit', 'send']);
  assert.ok(!allowedNotchActions(strict).includes('allow'));
  assert.equal(primaryActionFor(strict), 'send');

  const file = { id: 'apr_f', tool: 'move_files', summary: 'Move', tier: 'confirm', previewKind: 'file_ops' };
  assert.equal(isStrictEmailApproval(file), false);
  assert.deepEqual(allowedNotchActions(file), ['allow', 'deny', 'open']);
  assert.equal(primaryActionFor(file), 'allow');
});

test('Esc dismisses to pill, never denies', () => {
  assert.equal(escDismissesToPill('needs-you'), true);
  assert.equal(nextVisualOnEsc('needs-you'), 'idle');
  assert.equal(nextVisualOnEsc('expanded'), 'idle');
  assert.equal(nextVisualOnEsc('composer'), 'idle');
  assert.equal(nextVisualOnEsc('working'), 'working');
  assert.equal(nextVisualOnEsc('done'), 'done');
  // dismissed approval must not re-trigger needs-you
  const approval = { id: 'apr_x', tool: 'move_files', summary: 'x' };
  const out = resolveNotchState(
    baseInput({
      runs: [{ run_id: 'r1', status: 'waiting_approval' }],
      pendingApproval: approval,
      dismissedApprovalId: 'apr_x',
    }),
  );
  assert.notEqual(out.visual, 'needs-you');
});

test('mocked SSE approval flow (no network)', () => {
  let s = { runs: [{ run_id: 'rr_9', status: 'running' }], pendingApproval: null, lastResult: null, doneAtMs: null };
  s = applyMockSseEvent(
    s,
    { type: 'step_started', run_id: 'rr_9', label: 'Scanning downloads' },
    now,
  );
  assert.equal(s.runs[0].stepLabel, 'Scanning downloads');

  const approval = { id: 'apr_9', tool: 'move_files', summary: 'Move 2 files' };
  s = applyMockSseEvent(s, { type: 'approval_required', approval, run_id: 'rr_9' }, now + 500);
  assert.equal(s.pendingApproval?.id, 'apr_9');
  let out = resolveNotchState({ ...baseInput({ nowMs: now + 500 }), runs: s.runs, pendingApproval: s.pendingApproval });
  assert.equal(out.visual, 'needs-you');

  s = applyMockSseEvent(s, { type: 'approval_resolved', id: 'apr_9', decision: 'allowed' }, now + 800);
  assert.equal(s.pendingApproval, null);

  s = applyMockSseEvent(s, { type: 'done', run_id: 'rr_9', status: 'completed', summary: 'Moved 2 files' }, now + 5000);
  assert.equal(s.lastResult?.text, 'Moved 2 files');
  out = resolveNotchState({
    ...baseInput({ nowMs: now + 5000 }),
    runs: s.runs,
    pendingApproval: s.pendingApproval,
    lastResult: s.lastResult,
    doneAtMs: s.doneAtMs,
  });
  assert.equal(out.visual, 'done');
});

test('helpers: elapsed, progress, privacy dot, backoff, idle polling', () => {
  assert.equal(formatElapsed(now, now + 5000), '5s');
  assert.equal(formatElapsed(now, now + 65000), '1m 05s');
  assert.equal(loopProgressHint(3, 8), '3/8 steps');
  assert.equal(loopProgressHint(undefined, 8), '');
  assert.equal(privacyDotFor('clean', 0), 'green');
  assert.equal(privacyDotFor('violation', 0), 'red');
  assert.equal(privacyDotFor('monitor_error', 0), 'amber');
  assert.equal(privacyDotFor('clean', 3), 'amber');
  assert.equal(nextReconnectDelayMs(0), 1000);
  assert.equal(nextReconnectDelayMs(1), 2000);
  assert.equal(nextReconnectDelayMs(5), 30000);
  assert.equal(nextReconnectDelayMs(10), 30000);
  assert.equal(isIdlePollingAllowed(), false);
});
