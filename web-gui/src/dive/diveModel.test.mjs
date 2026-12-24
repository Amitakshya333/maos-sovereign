// Node --test unit tests for the Dive island pure state machine (CONTRACTS section 3).
// Run: node --test src/dive/diveModel.test.mjs (from web-gui/)
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  initialDiveState,
  applyDiveEvent,
  humanizeDiveAction,
  confirmSecondsLeft,
  isConfirmExpired,
  divePhaseLabel,
  DIVE_STARTER_CHIPS,
  formatTargetWindowOption,
  formatOutcomeSummary,
  buildSafeSpokenSummary,
  confirmKeyboardHint,
  resolveDivePanelVisibility,
  formatAutoTargetLabel,
  resolveTargetHwndPayload,
  capSessionSteps,
} from './diveModel.ts';

const TS = '2026-12-19T10:00:00Z';

function stateEvent(overrides = {}) {
  return {
    name: 'dive_state',
    data: {
      run_id: 'run-1',
      state: 'working',
      mode: 'dry_run',
      target_app: 'Notepad',
      turn: 2,
      max_turns: 8,
      lease_expires_at: null,
      reason: null,
      ts: TS,
      ...overrides,
    },
  };
}

test('initial state is idle in dry_run', () => {
  const s = initialDiveState();
  assert.equal(s.phase, 'idle');
  assert.equal(s.mode, 'dry_run');
  assert.equal(s.runId, null);
  assert.equal(s.captionText, '');
  assert.equal(s.confirm, null);
  assert.deepEqual(s.actions, []);
});

test('dive_state drives phase, run, mode, target and turn', () => {
  const s = applyDiveEvent(initialDiveState(), stateEvent({ state: 'thinking', turn: 3 }));
  assert.equal(s.phase, 'thinking');
  assert.equal(s.runId, 'run-1');
  assert.equal(s.mode, 'dry_run');
  assert.equal(s.targetApp, 'Notepad');
  assert.equal(s.turn, 3);
  assert.equal(s.maxTurns, 8);
});

test('caption partials update live text; final sets final text', () => {
  let s = applyDiveEvent(initialDiveState(), stateEvent({ state: 'listening', run_id: null }));
  s = applyDiveEvent(s, {
    name: 'dive_caption',
    data: { session_id: 'sess-1', text: 'open note', is_final: false, engine: 'whisper', confidence: null, ts: TS },
  });
  assert.equal(s.phase, 'listening');
  assert.equal(s.captionText, 'open note');
  assert.equal(s.captionFinal, '');
  assert.equal(s.captionEngine, 'whisper');
  s = applyDiveEvent(s, {
    name: 'dive_caption',
    data: { session_id: 'sess-1', text: 'open notepad', is_final: true, engine: 'whisper', confidence: 0.91, ts: TS },
  });
  assert.equal(s.captionFinal, 'open notepad');
  assert.equal(s.captionConfidence, 0.91);
});

test('caption engine earlybird is never surfaced (normalized to whisper)', () => {
  const s = applyDiveEvent(initialDiveState(), {
    name: 'dive_caption',
    data: { session_id: 's', text: 'hi', is_final: false, engine: 'earlybird', confidence: null, ts: TS },
  });
  assert.equal(s.captionEngine, 'whisper');
});

test('dive_action appends humanized line; raw line kept separately', () => {
  const action = {
    run_id: 'run-1', turn: 2, seq: 5, verb: 'type_el', human_summary: 'Type into title',
    raw_line: 'type #7 "hunter2secret"', target_role: 'Edit', target_name: 'Title',
    gate_verdict: 'allow', outcome: 'applied', settle: 'changed', typed_len: 13, ts: TS,
  };
  const s = applyDiveEvent(initialDiveState(), { name: 'dive_action', data: action });
  assert.equal(s.actions.length, 1);
  assert.equal(s.actions[0].rawLine, 'type #7 "hunter2secret"');
  const human = s.actions[0].human;
  assert.ok(!human.includes('hunter2secret'), `human line leaked typed text: ${human}`);
  assert.ok(human.includes('Title'), `human line should name the target: ${human}`);
  assert.ok(/13/.test(human), `human line should report typed length: ${human}`);
});

test('humanizeDiveAction is outcomes-first and handles gate verdicts', () => {
  const base = {
    run_id: 'r', turn: 1, seq: 1, verb: 'click', human_summary: '', raw_line: 'click #3',
    target_role: 'Button', target_name: 'Save', gate_verdict: 'allow', outcome: 'applied',
    settle: 'changed', typed_len: null, ts: TS,
  };
  assert.match(humanizeDiveAction(base), /Save/);
  assert.match(humanizeDiveAction(base), /done|applied/i);
  assert.match(humanizeDiveAction({ ...base, gate_verdict: 'deny', outcome: 'refused' }), /not allowed|refused|blocked/i);
  assert.match(humanizeDiveAction({ ...base, gate_verdict: 'confirm', outcome: 'awaiting_confirm' }), /waiting|confirm/i);
  assert.match(humanizeDiveAction({ ...base, verb: 'press', target_name: null, raw_line: 'press #9' }), /press/i);
});

test('dive_confirm sets pending confirm; countdown and expiry are computed', () => {
  const expires = '2026-12-19T10:00:15Z';
  const confirm = {
    run_id: 'run-1', approval_id: 'ap-1', scope: 'action', verb: 'click',
    summary: 'Delete this file?', target_app: 'Explorer', target_name: 'old.txt',
    reason: 'risky', risk_tier: 'confirm_only', countdown_s: 15, allow_always: false,
    expires_at: expires, ts: TS,
  };
  let s = applyDiveEvent(initialDiveState(), stateEvent({ state: 'needs_you' }));
  s = applyDiveEvent(s, { name: 'dive_confirm', data: confirm });
  assert.equal(s.phase, 'needs_you');
  assert.equal(s.confirm.approvalId, 'ap-1');
  assert.equal(s.confirm.allowAlways, false);
  // 10:00:00Z -> 10:00:10Z leaves 5s of the 15s window ending 10:00:15Z.
  assert.equal(confirmSecondsLeft(s.confirm, Date.parse('2026-12-19T10:00:10Z')), 5);
  assert.equal(isConfirmExpired(s.confirm, Date.parse('2026-12-19T10:00:10Z')), false);
  assert.equal(confirmSecondsLeft(s.confirm, Date.parse('2026-12-19T10:00:20Z')), 0);
  assert.equal(isConfirmExpired(s.confirm, Date.parse('2026-12-19T10:00:20Z')), true);
});

test('dive_done maps statuses to phases and clears confirm', () => {
  let s = applyDiveEvent(initialDiveState(), stateEvent({ state: 'needs_you' }));
  s = applyDiveEvent(s, {
    name: 'dive_done',
    data: {
      run_id: 'run-1', status: 'done_unverified', model_claim: 'done',
      model_summary: 'Saved the file', verified: null, verify_reason: null,
      turns: 4, elapsed_ms: 32000, model_swaps: 0, ts: TS,
    },
  });
  assert.equal(s.phase, 'done');
  assert.equal(s.done.status, 'done_unverified');
  assert.equal(s.done.verified, null);
  assert.equal(s.confirm, null);
});

test('unknown events leave state unchanged', () => {
  const before = initialDiveState();
  const after = applyDiveEvent(before, { name: 'something_else', data: { ts: TS } });
  assert.deepEqual(after, before);
});

test('phase labels are plain words', () => {
  assert.equal(divePhaseLabel({ ...initialDiveState(), phase: 'listening' }), 'Listening');
  assert.equal(divePhaseLabel({ ...initialDiveState(), phase: 'needs_you' }), 'Needs you');
  assert.equal(divePhaseLabel({ ...initialDiveState(), phase: 'could_not' }), 'Could not finish');
});

test('dive_done clears runId and stale events from old runs are ignored', () => {
  let s = applyDiveEvent(initialDiveState(), stateEvent({ run_id: 'run-2', state: 'working' }));
  // Stale dive_done / dive_state from an earlier run must not clobber run-2.
  s = applyDiveEvent(s, {
    name: 'dive_done',
    data: {
      run_id: 'run-1', status: 'stopped', model_claim: 'none',
      model_summary: null, verified: null, verify_reason: null,
      turns: 0, elapsed_ms: 0, model_swaps: 0, ts: TS,
    },
  });
  assert.equal(s.phase, 'working');
  assert.equal(s.runId, 'run-2');

  // Matching dive_done clears runId so next voice command starts a new run.
  s = applyDiveEvent(s, {
    name: 'dive_done',
    data: {
      run_id: 'run-2', status: 'done', model_claim: 'done',
      model_summary: 'Opened calculator', verified: null, verify_reason: null,
      turns: 1, elapsed_ms: 200, model_swaps: 0, ts: TS,
    },
  });
  assert.equal(s.phase, 'done');
  assert.equal(s.runId, null);

  // Starting local voice listening clears stale run artifacts and never forces thinking on caption alone.
  s = applyDiveEvent(s, stateEvent({ run_id: null, state: 'listening' }));
  assert.equal(s.runId, null);
  assert.equal(s.done, null);
  assert.deepEqual(s.actions, []);
  s = applyDiveEvent(s, {
    name: 'dive_caption',
    data: { session_id: 's1', text: 'open calculator', is_final: true, engine: 'whisper', confidence: null, ts: TS },
  });
  assert.equal(s.phase, 'listening');
});

test('humanizeDiveAction preserves scroll, key, and open summaries', () => {
  const base = {
    run_id: 'r', turn: 1, seq: 1, verb: 'scroll', human_summary: 'Scrolled down 3',
    raw_line: 'scroll down 3', target_role: null, target_name: null,
    gate_verdict: 'allow', outcome: 'dry_run', settle: 'na', typed_len: null, ts: TS,
  };
  assert.equal(humanizeDiveAction(base), 'Scrolled down 3 — dry run');
  assert.equal(
    humanizeDiveAction({ ...base, verb: 'open', human_summary: 'Opened calculator', outcome: 'applied' }),
    'Opened calculator — done',
  );
});

test('starter chips provide 3 compact one-click prompts', () => {
  assert.equal(DIVE_STARTER_CHIPS.length, 3);
  for (const chip of DIVE_STARTER_CHIPS) {
    assert.ok(chip.label.trim().length > 0);
    assert.ok(chip.prompt.trim().length > 0);
  }
  const prompts = DIVE_STARTER_CHIPS.map((c) => c.prompt).join(' ');
  assert.match(prompts, /Calculator/);
  assert.match(prompts, /File Manager/);
  assert.match(prompts, /Read/);
});

test('formatAutoTargetLabel strips .exe and ApplicationFrameHost noise', () => {
  assert.equal(formatAutoTargetLabel('Calculator.exe', false), 'Auto · Calculator');
  assert.equal(formatAutoTargetLabel('notepad.exe', false), 'Auto · notepad');
  assert.equal(formatAutoTargetLabel('ApplicationFrameHost.exe', false), 'Auto · follows your task');
  assert.equal(formatAutoTargetLabel('ApplicationFrameHost', false), 'Auto · follows your task');
  assert.equal(formatAutoTargetLabel(null, false), 'Auto · follows your task');
  assert.equal(formatAutoTargetLabel(undefined, false), 'Auto · follows your task');
  assert.equal(formatAutoTargetLabel('', false), 'Auto · follows your task');
  assert.equal(formatAutoTargetLabel('  Calculator.exe  ', false), 'Auto · Calculator');
  // Manual override drops the Auto prefix and shows the chosen app cleanly.
  assert.equal(formatAutoTargetLabel('notepad.exe', true), 'notepad');
  assert.equal(formatAutoTargetLabel(null, true), 'Open window');
});

test('resolveTargetHwndPayload omits target_hwnd in Auto mode', () => {
  assert.equal(resolveTargetHwndPayload(false, 1234), undefined);
  assert.equal(resolveTargetHwndPayload(false, null), undefined);
  assert.equal(resolveTargetHwndPayload(false, undefined), undefined);
  assert.equal(resolveTargetHwndPayload(true, 1234), 1234);
  assert.equal(resolveTargetHwndPayload(true, null), undefined);
  assert.equal(resolveTargetHwndPayload(true, undefined), undefined);
});

test('capSessionSteps keeps at most the most recent steps (default 4)', () => {
  assert.deepEqual(capSessionSteps(['a', 'b', 'c']), ['a', 'b', 'c']);
  assert.deepEqual(capSessionSteps(['a', 'b', 'c', 'd', 'e', 'f']), ['c', 'd', 'e', 'f']);
  assert.deepEqual(capSessionSteps(['a', 'b', 'c', 'd', 'e'], 2), ['d', 'e']);
  assert.deepEqual(capSessionSteps([], 4), []);
  assert.deepEqual(capSessionSteps(null), []);
  assert.deepEqual(capSessionSteps(undefined), []);
  assert.deepEqual(capSessionSteps(['a', 'b'], 0), []);
  assert.ok(capSessionSteps(['1', '2', '3', '4', '5', '6', '7']).length <= 4);
});

test('formatTargetWindowOption strips .exe and hides ApplicationFrameHost noise', () => {
  assert.deepEqual(
    formatTargetWindowOption({ app: 'ApplicationFrameHost.exe', title: 'Calculator' }),
    { label: 'Calculator', title: 'Calculator' },
  );
  assert.deepEqual(
    formatTargetWindowOption({ app: 'notepad.exe', title: 'notes.txt' }),
    { label: 'notes.txt (notepad)', title: 'notes.txt — notepad' },
  );
  assert.deepEqual(
    formatTargetWindowOption({ app: 'Notepad.exe', title: 'notes.txt — Notepad' }),
    { label: 'notes.txt — Notepad', title: 'notes.txt — Notepad' },
  );
  assert.deepEqual(
    formatTargetWindowOption({ app: 'ApplicationFrameHost.exe', title: '' }),
    { label: 'Open window', title: 'Open window' },
  );
});

test('buildSafeSpokenSummary refuses typed text and secret-like strings', () => {
  let s = applyDiveEvent(initialDiveState(), stateEvent({ run_id: 'r1', target_app: 'Notepad', state: 'working' }));
  s = applyDiveEvent(s, {
    name: 'dive_done',
    data: {
      run_id: 'r1', status: 'done', model_claim: 'done',
      model_summary: 'Saved your file.', verified: true, verify_reason: null,
      turns: 2, elapsed_ms: 1200, model_swaps: 0, ts: TS,
    },
  });
  assert.equal(formatOutcomeSummary(s.done, divePhaseLabel(s)), 'Saved your file.');
  assert.equal(buildSafeSpokenSummary(s, divePhaseLabel(s)), 'Saved your file.');

  // Secret-like summary falls back to structural phrase.
  const secretState = {
    ...s,
    done: { ...s.done, modelSummary: 'Authenticated with sk-testsecret1234567890abcdef' },
  };
  assert.equal(buildSafeSpokenSummary(secretState, divePhaseLabel(secretState)), 'Done on Notepad.');

  // Run that performed typing falls back to structural phrase.
  const typedState = {
    ...s,
    actions: [{ seq: 1, verb: 'type_el', human: 'Typed 10 characters', rawLine: '', gateVerdict: 'allow', outcome: 'applied', ts: TS }],
    done: { ...s.done, modelSummary: 'Typed my pin 4829' },
  };
  assert.equal(buildSafeSpokenSummary(typedState, divePhaseLabel(typedState)), 'Done on Notepad.');
});

test('confirmKeyboardHint shows Enter Allow / Esc Deny and safe expiry state', () => {
  assert.equal(confirmKeyboardHint(12), 'Enter Allow · Esc Deny');
  assert.equal(confirmKeyboardHint(0), 'Time up — Deny');
});

test('close button collapses panel in all phases and keeps Needs you badge on pill', () => {
  // Finished run (done / stopped / could_not) collapses cleanly when closed.
  for (const phase of ['idle', 'done', 'stopped', 'could_not']) {
    const meta = resolveDivePanelVisibility(false, { ...initialDiveState(), phase }, 0);
    assert.equal(meta.visible, false);
    assert.equal(meta.needsYou, false);
  }

  // Pending confirm keeps the panel collapsed while surfacing "Needs you" badge + countdown.
  const confirm = {
    run_id: 'run-1', approval_id: 'ap-close', scope: 'action', verb: 'open',
    summary: 'Switch Dive to explorer.exe?', target_app: 'WindowsTerminal.exe', target_name: null,
    reason: 'Switch Dive to explorer.exe?', risk_tier: 'confirm_only', countdown_s: 15,
    allow_always: false, expires_at: '2026-12-19T10:00:15Z', ts: TS,
  };
  const needsState = applyDiveEvent(initialDiveState(), { name: 'dive_confirm', data: confirm });
  const collapsed = resolveDivePanelVisibility(false, needsState, 7);
  assert.equal(collapsed.visible, false);
  assert.equal(collapsed.needsYou, true);
  assert.equal(collapsed.label, 'Needs you · 7s');
  assert.equal(isConfirmExpired(needsState.confirm, Date.parse('2026-12-19T10:00:16Z')), true);
});
