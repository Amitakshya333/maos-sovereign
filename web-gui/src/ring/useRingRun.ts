// Holds RingViewState for one run: starts it, subscribes to the stream,
// reconnects with after = last seq after a network error (3 tries, 1 s
// apart), and exposes approve/deny/cancel/resume/undo.
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  cancelRun,
  decideRingApproval,
  getRun,
  isRingDisabled,
  listRuns,
  resumeRun,
  startRun,
  streamRunEvents,
  undoJournal,
  RingApiError,
} from './ringClient';
import { initialRingState, mergeDelegation, reduceRingEvent, RingViewState, visualState } from './ringReducer';
import type { RingRunSummary, RingStreamEvent, UndoResult } from './ringTypes';

export interface UndoOutcome {
  journal_id: string;
  result: UndoResult;
}

// Terminal statuses are distinguished for snapshot handling; both live and
// finished runs subscribe from seq 0 so the feed is never truncated.
const TERMINAL_RING_STATUSES: readonly string[] = ['completed', 'partial', 'failed', 'cancelled', 'interrupted'];

export function useRingRun() {
  const [state, setState] = useState<RingViewState>(() => initialRingState());
  const [busy, setBusy] = useState(false);
  const [opError, setOpError] = useState<string | null>(null);
  const [lastRun, setLastRun] = useState<RingRunSummary | null>(null);
  const [undoOutcomes, setUndoOutcomes] = useState<UndoOutcome[]>([]);
  const abortRef = useRef<AbortController | null>(null);
  const stateRef = useRef(state);
  stateRef.current = state;
  const seenSeq = useRef(0);
  const attachSeq = useRef(0);
  const subSeq = useRef(0);

  const stopStream = useCallback(() => {
    abortRef.current?.abort();
    abortRef.current = null;
  }, []);

  useEffect(() => stopStream, [stopStream]);

  const subscribe = useCallback(
    async (run_id: string, after: number, emptyMsg?: string) => {
      stopStream();
      const ctrl = new AbortController();
      abortRef.current = ctrl;
      const mySub = ++subSeq.current;
      seenSeq.current = after;
      let count = 0;
      const onEvent = (evt: RingStreamEvent) => {
        // Superseded subscription: a run switch already moved on; drop this.
        if (mySub !== subSeq.current) return;
        // Dedupe by seq: a re-attach or a redelivering reconnect must never
        // duplicate events. Unsequenced frames (live tokens) always apply.
        if (evt.seq != null) {
          if (evt.seq <= seenSeq.current) return;
          seenSeq.current = evt.seq;
        }
        count++;
        setState((s) => reduceRingEvent(s, evt));
      };
      let cursor = after;
      for (let attempt = 0; ; attempt++) {
        try {
          cursor = await streamRunEvents(run_id, cursor, onEvent, ctrl.signal);
          if (ctrl.signal.aborted || mySub !== subSeq.current) return;
          if (count === 0 && emptyMsg) setOpError(emptyMsg);
          return;
        } catch (err) {
          if (ctrl.signal.aborted || mySub !== subSeq.current) return;
          if (err instanceof RingApiError && err.status === 404 && emptyMsg) {
            setOpError(emptyMsg);
            return;
          }
          if (attempt >= 3) {
            setOpError(err instanceof Error ? err.message : 'The event stream broke and did not recover.');
            return;
          }
          await new Promise((r) => setTimeout(r, 1000));
          if (ctrl.signal.aborted) return;
        }
      }
    },
    [stopStream],
  );

  const attach = useCallback(
    async (run_id: string) => {
      const mySeq = ++attachSeq.current;
      // Kill the old stream BEFORE awaiting: its late events must never leak
      // into the newly selected run.
      stopStream();
      subSeq.current++;
      setBusy(true);
      setOpError(null);
      try {
        const snap = await getRun(run_id);
        if (mySeq !== attachSeq.current) return;
        let s = initialRingState();
        s.run_id = snap.run.run_id;
        s.prompt = snap.run.prompt;
        s.plan = snap.plan;
        s.delegations = (snap.delegations ?? []).reduce(mergeDelegation, []);
        s.artifacts = snap.artifacts ?? [];
        s.last_seq = snap.last_seq ?? 0;
        if (snap.pending_approval) s.pending_approval = snap.pending_approval;
        if (snap.run.status === 'interrupted') s.interrupted = true;
        setState(s);
        if (!TERMINAL_RING_STATUSES.includes(snap.run.status)) {
          // Replay from 0 so the feed is whole; seq dedupe makes replay
          // idempotent against the snapshot-seeded state (C3-28).
          void subscribe(run_id, 0);
        } else {
          // Finished runs replay the full log (G4). The reducer replaces the
          // seeded plan/delegations/artifacts idempotently; the feed fills in.
          void subscribe(run_id, 0, 'history not available');
        }
      } catch (err) {
        if (mySeq !== attachSeq.current) return;
        if (isRingDisabled(err)) {
          setState((s) => ({ ...s, disabled: true }));
        } else if (err instanceof RingApiError && err.status === 404) {
          stopStream();
          setState(initialRingState());
          setOpError('history not available');
        } else {
          setOpError(err instanceof Error ? err.message : 'Could not load the run.');
        }
      } finally {
        if (mySeq === attachSeq.current) setBusy(false);
      }
    },
    [stopStream, subscribe],
  );

  const start = useCallback(
    async (prompt: string) => {
      const text = prompt.trim();
      if (!text || busy) return;
      attachSeq.current++;
      stopStream();
      subSeq.current++;
      setBusy(true);
      setOpError(null);
      setUndoOutcomes([]);
      try {
        const res = await startRun({ prompt: text, client: 'overlay' });
        setState(initialRingState());
        void subscribe(res.run_id, 0);
      } catch (err) {
        // One run at a time: a 409 attaches to the active run, not an error.
        if (err instanceof RingApiError && err.status === 409 && err.run_id) {
          await attach(err.run_id);
        } else {
          setOpError(err instanceof Error ? err.message : 'Could not start the run.');
        }
      } finally {
        setBusy(false);
      }
    },
    [attach, busy, stopStream, subscribe],
  );

  const decide = useCallback(
    async (id: string, allow: boolean, edits?: { subject?: string; body?: string }, exclude_ops?: number[]) => {
      setBusy(true);
      setOpError(null);
      try {
        await decideRingApproval(id, allow, edits, exclude_ops);
      } catch (err) {
        setOpError(err instanceof Error ? err.message : 'The decision did not reach the daemon.');
      } finally {
        setBusy(false);
      }
    },
    [],
  );

  const cancel = useCallback(async () => {
    const run_id = stateRef.current.run_id;
    if (!run_id) return;
    setBusy(true);
    try {
      await cancelRun(run_id);
    } catch (err) {
      setOpError(err instanceof Error ? err.message : 'Cancel did not reach the daemon.');
    } finally {
      setBusy(false);
    }
  }, []);

  const resume = useCallback(async () => {
    const run_id = stateRef.current.run_id;
    if (!run_id) return;
    setBusy(true);
    setOpError(null);
    try {
      await resumeRun(run_id);
      setState((s) => ({ ...s, interrupted: false }));
      void subscribe(run_id, 0);
    } catch (err) {
      setOpError(err instanceof Error ? err.message : 'Resume did not reach the daemon.');
    } finally {
      setBusy(false);
    }
  }, [subscribe]);

  const undo = useCallback(async (journal_id: string) => {
    setBusy(true);
    setOpError(null);
    try {
      const result = await undoJournal(journal_id);
      setUndoOutcomes((o) => [...o.filter((x) => x.journal_id !== journal_id), { journal_id, result }]);
    } catch (err) {
      setOpError(err instanceof Error ? err.message : 'Undo did not reach the daemon.');
    } finally {
      setBusy(false);
    }
  }, []);

  const reset = useCallback(() => {
    attachSeq.current++;
    stopStream();
    subSeq.current++;
    setState(initialRingState());
    setOpError(null);
    setUndoOutcomes([]);
  }, [stopStream]);

  const markDisabled = useCallback(() => {
    stopStream();
    setState((s) => ({ ...initialRingState(), last_seq: s.last_seq, disabled: true }));
  }, [stopStream]);

  const refreshLastRun = useCallback(async () => {
    try {
      const runs = await listRuns(1);
      setLastRun(runs[0] ?? null);
    } catch {
      setLastRun(null);
    }
  }, []);

  return {
    state,
    visual: visualState(state),
    busy,
    opError,
    lastRun,
    undoOutcomes,
    start,
    attach,
    decide,
    cancel,
    resume,
    undo,
    reset,
    markDisabled,
    refreshLastRun,
    reportError: (msg: string) => setOpError(msg),
    clearOpError: () => setOpError(null),
  };
}
