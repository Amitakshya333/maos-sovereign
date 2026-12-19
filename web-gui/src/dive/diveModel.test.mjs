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
