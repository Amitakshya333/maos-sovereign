// Scripted mock Dive event stream (CONTRACTS section 3 shapes) for DV-05
// development and the first-run "See it work first" dry-run demo, until the
// DV-03 daemon lands. Emits only frozen event names/fields.

import type { DiveMode, DiveStreamEvent } from './diveTypes';

export interface DiveMockHandle {
  close(): void;
  decide(allow: boolean): void;
}

export function startDiveMock(
  onEvent: (evt: DiveStreamEvent) => void,
  opts?: { mode?: DiveMode; task?: string },
): DiveMockHandle {
  const mode: DiveMode = opts?.mode ?? 'dry_run';
  const task = opts?.task?.trim() || 'open notepad and type hello';
  let seq = 0;
  let closed = false;
  const timers: ReturnType<typeof setTimeout>[] = [];

  const emit = (name: string, data: Record<string, unknown>) => {
    if (closed) return;
    seq += 1;
    onEvent({ seq, name, data: { ...data, ts: new Date().toISOString() } });
  };
  const later = (ms: number, fn: () => void) => {
    timers.push(setTimeout(fn, ms));
  };

  const state = (s: string, turn: number, extra: Record<string, unknown> = {}) =>
    emit('dive_state', {
      run_id: 'run-mock-1',
      state: s,
      mode,
      target_app: 'Notepad',
      turn,
      max_turns: 8,
      lease_expires_at: null,
      reason: null,
      ...extra,
    });

  const words = task.split(/\s+/).filter(Boolean);
  later(50, () => state('listening', 0));
  words.forEach((_, i) => {
    later(350 + i * 450, () =>
      emit('dive_caption', {
        session_id: 'sess-mock-1',
        text: words.slice(0, i + 1).join(' '),
        is_final: false,
        engine: 'whisper',
        confidence: null,
      }),
    );
  });
  later(350 + words.length * 450, () => {
    emit('dive_caption', {
      session_id: 'sess-mock-1',
      text: task,
      is_final: true,
      engine: 'whisper',
      confidence: 0.93,
    });
    state('thinking', 1);
  });

  let step = 0;
  const script = () => {
    step += 1;
    if (step === 1) {
      state('working', 1);
      emit('dive_action', {
        run_id: 'run-mock-1', turn: 1, seq: 1, verb: 'click', human_summary: 'Click Save',
        raw_line: 'click #3', target_role: 'Button', target_name: 'Save',
        gate_verdict: 'allow', outcome: 'applied', settle: 'changed', typed_len: null,
      });
    } else if (step === 2) {
      emit('dive_action', {
        run_id: 'run-mock-1', turn: 1, seq: 2, verb: 'type_el', human_summary: 'Type into the page',
        raw_line: `type #7 "${task.slice(0, 12)}"`, target_role: 'Edit', target_name: 'Page',
        gate_verdict: 'allow', outcome: 'applied', settle: 'changed', typed_len: 12,
      });
    } else if (step === 3) {
      emit('dive_action', {
        run_id: 'run-mock-1', turn: 2, seq: 3, verb: 'click', human_summary: 'Click Delete',
        raw_line: 'click #9', target_role: 'Button', target_name: 'Delete',
        gate_verdict: 'confirm', outcome: 'awaiting_confirm', settle: 'na', typed_len: null,
      });
      emit('dive_confirm', {
        run_id: 'run-mock-1', approval_id: 'ap-mock-1', scope: 'action', verb: 'click',
        summary: 'Delete this file?', target_app: 'Notepad', target_name: 'Delete',
        reason: 'Deleting needs your OK first.', risk_tier: 'confirm_only',
        countdown_s: 15, allow_always: false,
        expires_at: new Date(Date.now() + 15000).toISOString(),
      });
      state('needs_you', 2);
    }
  };
  later(350 + words.length * 450 + 700, script);
  later(350 + words.length * 450 + 1600, script);
  later(350 + words.length * 450 + 2500, script);

  let decided = false;
  const decide = (allow: boolean) => {
    if (decided || closed) return;
    decided = true;
    if (allow) {
      emit('dive_action', {
        run_id: 'run-mock-1', turn: 2, seq: 4, verb: 'click', human_summary: 'Click Delete',
        raw_line: 'click #9', target_role: 'Button', target_name: 'Delete',
        gate_verdict: 'allow', outcome: 'applied', settle: 'changed', typed_len: null,
      });
      state('working', 3);
      later(700, () =>
        emit('dive_done', {
          run_id: 'run-mock-1', status: 'done', model_claim: 'done',
          model_summary: 'Finished in dry run. Nothing was changed on this computer.',
          verified: true, verify_reason: 'demo', turns: 3, elapsed_ms: 4200, model_swaps: 0,
        }),
      );
    } else {
      emit('dive_action', {
        run_id: 'run-mock-1', turn: 2, seq: 4, verb: 'click', human_summary: 'Click Delete',
        raw_line: 'click #9', target_role: 'Button', target_name: 'Delete',
        gate_verdict: 'deny', outcome: 'refused', settle: 'na', typed_len: null,
      });
      later(400, () =>
        emit('dive_done', {
          run_id: 'run-mock-1', status: 'stopped', model_claim: 'none',
          model_summary: 'Stopped at your confirm.', verified: null, verify_reason: null,
          turns: 2, elapsed_ms: 3100, model_swaps: 0,
        }),
      );
    }
  };

  return {
    close() {
      closed = true;
      for (const t of timers) clearTimeout(t);
      timers.length = 0;
    },
    decide,
  };
}
