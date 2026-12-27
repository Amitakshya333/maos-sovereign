// Holds RingViewState for the viewed run plus per-thread background stream caching:
// switching threads in Workspace keeps background runs alive & preserves approvals/feed,
// and resume() continues from last_seq (C4-N02) so steps never duplicate.
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  cancelRun,
  decideRingApproval,
  getRun,
  isRingDisabled,
  listRuns,
  resumeRun,
  startRun,
  steerRun,
  streamRunEvents,
  undoJournal,
  RingApiError,
} from './ringClient';
import {
  initialRingState,
  mergeDelegation,
  reduceRingEvent,
  resumeReplayCursor,
  RingViewState,
  visualState,
} from './ringReducer';
import type { RingRunSummary, RingStreamEvent, UndoResult } from './ringTypes';

export interface UndoOutcome {
  journal_id: string;
  result: UndoResult;
}

export interface ThreadLiveIndicator {
  active: boolean;
  waiting_approval: boolean;
  run_id: string | null;
}

const TERMINAL_RING_STATUSES: readonly string[] = ['completed', 'partial', 'failed', 'cancelled', 'interrupted'];

export function useRingRun() {
  const [state, setState] = useState<RingViewState>(() => initialRingState());
  const [busy, setBusy] = useState(false);
  const [opError, setOpError] = useState<string | null>(null);
  const [lastRun, setLastRun] = useState<RingRunSummary | null>(null);
  const [undoOutcomes, setUndoOutcomes] = useState<UndoOutcome[]>([]);
  const [threadIndicators, setThreadIndicators] = useState<Record<string, ThreadLiveIndicator>>({});

  const stateRef = useRef(state);
  stateRef.current = state;
  const activeKeyRef = useRef<string>('__default__');
  const cacheRef = useRef<Map<string, RingViewState>>(new Map());
  const streamsRef = useRef<
    Map<string, { abort: AbortController; seenSeq: number; subToken: number; runId: string }>
  >(new Map());
  const attachSeq = useRef(0);
  const subCounter = useRef(0);

  const updateIndicatorForState = useCallback((key: string, s: RingViewState) => {
    if (!key || key === '__default__') return;
    const isActive = s.run_id !== null && s.terminal === null && !s.interrupted;
    const isWaiting = s.pending_approval !== null;
    setThreadIndicators((prev) => {
      const cur = prev[key];
      if (
        cur &&
        cur.active === isActive &&
        cur.waiting_approval === isWaiting &&
        cur.run_id === s.run_id
      ) {
        return prev;
      }
      return {
        ...prev,
        [key]: { active: isActive, waiting_approval: isWaiting, run_id: s.run_id },
      };
    });
  }, []);

  const stopStreamForKey = useCallback((key: string) => {
    const entry = streamsRef.current.get(key);
    if (entry) {
      entry.abort.abort();
      streamsRef.current.delete(key);
    }
  }, []);

  const stopAllStreams = useCallback(() => {
    for (const entry of streamsRef.current.values()) {
      entry.abort.abort();
    }
    streamsRef.current.clear();
  }, []);

  useEffect(() => stopAllStreams, [stopAllStreams]);

  const subscribeForKey = useCallback(
    async (key: string, run_id: string, after: number, emptyMsg?: string) => {
      stopStreamForKey(key);
      const ctrl = new AbortController();
      const mySub = ++subCounter.current;
      const streamRec = { abort: ctrl, seenSeq: after, subToken: mySub, runId: run_id };
      streamsRef.current.set(key, streamRec);
      let count = 0;

      // Tokens arrive ~50 times a second; drawing the workspace for each one makes typing lag.
      let pending: RingStreamEvent[] = [];
      let timer: number | undefined;
      const flush = () => {
        window.clearTimeout(timer);
        timer = undefined;
        const batch = pending;
        pending = [];
        const cur = streamsRef.current.get(key);
        if (batch.length === 0 || !cur || cur.subToken !== mySub) return;
        if (activeKeyRef.current === key) {
          setState((prev) => {
            const next = batch.reduce(reduceRingEvent, prev);
            cacheRef.current.set(key, next);
            updateIndicatorForState(key, next);
            return next;
          });
        } else {
          const prev = cacheRef.current.get(key) ?? initialRingState();
          const next = batch.reduce(reduceRingEvent, prev);
          cacheRef.current.set(key, next);
          updateIndicatorForState(key, next);
        }
      };

      const onEvent = (evt: RingStreamEvent) => {
        const cur = streamsRef.current.get(key);
        if (!cur || cur.subToken !== mySub) return;
        if (evt.seq != null) {
          if (evt.seq <= cur.seenSeq) return;
          cur.seenSeq = evt.seq;
        }
        count++;
        pending.push(evt);
        if (evt.name !== 'token') flush();
        else timer ??= window.setTimeout(flush, 50);
      };

      let cursor = after;
      for (let attempt = 0; ; attempt++) {
        try {
          cursor = await streamRunEvents(run_id, cursor, onEvent, ctrl.signal);
          flush();
          const cur = streamsRef.current.get(key);
          if (ctrl.signal.aborted || !cur || cur.subToken !== mySub) return;
          if (count === 0 && emptyMsg && activeKeyRef.current === key) {
            setOpError(emptyMsg);
            return;
          }
          const cached = cacheRef.current.get(key);
          if (cached && cached.terminal === null && !cached.interrupted && !emptyMsg) {
            const snap = await getRun(run_id).catch(() => null);
            if (snap && snap.run.status === 'interrupted') {
              setState((prev) => ({ ...prev, interrupted: true }));
            } else if (!snap || !TERMINAL_RING_STATUSES.includes(snap.run.status)) {
              if (activeKeyRef.current === key) {
                setOpError('Event stream ended before completion.');
              }
            }
          }
          return;
        } catch (err) {
          const cur = streamsRef.current.get(key);
          if (ctrl.signal.aborted || !cur || cur.subToken !== mySub) return;
          if (err instanceof RingApiError && err.status === 404 && emptyMsg) {
            if (activeKeyRef.current === key) setOpError(emptyMsg);
            return;
          }
          if (attempt >= 3) {
            if (activeKeyRef.current === key) {
              setOpError(err instanceof Error ? err.message : 'The event stream broke and did not recover.');
            }
            return;
          }
          await new Promise((r) => setTimeout(r, 1000));
          if (ctrl.signal.aborted) return;
        }
      }
    },
    [stopStreamForKey, updateIndicatorForState],
  );

  const attach = useCallback(
    async (run_id: string, threadKey?: string) => {
      const key = threadKey || activeKeyRef.current || '__default__';
      activeKeyRef.current = key;
      const mySeq = ++attachSeq.current;

      // Restore cached state immediately for the active live stream or a completed run.
      const existing = cacheRef.current.get(key);
      const existingStream = streamsRef.current.get(key);
      if (
        existing &&
        existing.run_id === run_id &&
        ((existingStream && existing.terminal === null) ||
          (existing.terminal !== null && (existing.reply !== null || existing.feed.length > 0)))
      ) {
        setState(existing);
        setOpError(null);
        return;
      }

      stopStreamForKey(key);
      setBusy(true);
      setOpError(null);
      try {
        const snap = await getRun(run_id);
        if (mySeq !== attachSeq.current || activeKeyRef.current !== key) return;
        let s = initialRingState();
        s.run_id = snap.run.run_id;
        s.thread_id = snap.run.thread_id ?? (threadKey ?? null);
        s.turn_index = snap.run.turn_index ?? null;
        s.prompt = snap.run.prompt;
        s.plan = snap.plan;
        s.delegations = (snap.delegations ?? []).reduce(mergeDelegation, []);
        s.artifacts = snap.artifacts ?? [];
        s.last_seq = snap.last_seq ?? 0;
        if (snap.pending_approval) s.pending_approval = snap.pending_approval;
        if (snap.run.status === 'interrupted') s.interrupted = true;
        cacheRef.current.set(key, s);
        updateIndicatorForState(key, s);
        setState(s);
        if (!TERMINAL_RING_STATUSES.includes(snap.run.status)) {
          void subscribeForKey(key, run_id, 0);
        } else {
          void subscribeForKey(key, run_id, 0, 'history not available');
        }
      } catch (err) {
        if (mySeq !== attachSeq.current) return;
        if (isRingDisabled(err)) {
          setState((s) => ({ ...s, disabled: true }));
        } else if (err instanceof RingApiError && err.status === 404) {
          stopStreamForKey(key);
          setState(initialRingState());
          setOpError('history not available');
        } else {
          setOpError(err instanceof Error ? err.message : 'Could not load the run.');
        }
      } finally {
        if (mySeq === attachSeq.current) setBusy(false);
      }
    },
    [stopStreamForKey, subscribeForKey, updateIndicatorForState],
  );

  const start = useCallback(
    async (
      prompt: string,
      opts?: {
        thread_id?: string;
        attachments?: string[];
        client?: 'overlay' | 'gui';
        model_id?: string | null;
        enable_thinking?: boolean;
      },
    ) => {
      const text = prompt.trim();
      if (!text || busy) return null;
      const key = opts?.thread_id ?? activeKeyRef.current ?? '__default__';
      activeKeyRef.current = key;
      attachSeq.current++;
      stopStreamForKey(key);
      setBusy(true);
      setOpError(null);
      setUndoOutcomes([]);
      try {
        const res = await startRun({
          prompt: text,
          client: opts?.client ?? 'overlay',
          ...(opts?.attachments && opts.attachments.length > 0 ? { attachments: opts.attachments } : {}),
          ...(opts?.thread_id ? { thread_id: opts.thread_id } : {}),
          ...(opts?.model_id ? { model_id: opts.model_id } : {}),
          ...(opts?.enable_thinking ? { enable_thinking: true } : {}),
        });
        const resolvedKey = res.thread_id ?? opts?.thread_id ?? res.run_id;
        activeKeyRef.current = resolvedKey;
        const fresh = {
          ...initialRingState(),
          run_id: res.run_id,
          thread_id: res.thread_id ?? opts?.thread_id ?? null,
          turn_index: res.turn_index ?? null,
          prompt: text,
        };
        cacheRef.current.set(resolvedKey, fresh);
        updateIndicatorForState(resolvedKey, fresh);
        setState(fresh);
        void subscribeForKey(resolvedKey, res.run_id, 0);
        return res;
      } catch (err) {
        if (err instanceof RingApiError && err.status === 409 && err.run_id) {
          await attach(err.run_id, opts?.thread_id);
        } else {
          setOpError(err instanceof Error ? err.message : 'Could not start the run.');
        }
        return null;
      } finally {
        setBusy(false);
      }
    },
    [attach, busy, stopStreamForKey, subscribeForKey, updateIndicatorForState],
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

  const steer = useCallback(async (action: 'cancel' | 'note', note?: string) => {
    const run_id = stateRef.current.run_id;
    if (!run_id) return false;
    setBusy(true);
    setOpError(null);
    try {
      await steerRun(run_id, action, note);
      return true;
    } catch (err) {
      setOpError(err instanceof Error ? err.message : 'Steer request failed.');
      return false;
    } finally {
      setBusy(false);
    }
  }, []);

  const resume = useCallback(async () => {
    const run_id = stateRef.current.run_id;
    if (!run_id) return;
    const key = activeKeyRef.current || stateRef.current.thread_id || run_id;
    setBusy(true);
    setOpError(null);
    try {
      await resumeRun(run_id);
      const streamRec = streamsRef.current.get(key);
      // C4-N02: continue strictly after last observed seq so existing feed items are never duplicated.
      const after = resumeReplayCursor(stateRef.current.last_seq, streamRec?.seenSeq ?? 0);
      setState((s) => {
        const next = { ...s, interrupted: false };
        cacheRef.current.set(key, next);
        return next;
      });
      void subscribeForKey(key, run_id, after);
    } catch (err) {
      setOpError(err instanceof Error ? err.message : 'Resume did not reach the daemon.');
    } finally {
      setBusy(false);
    }
  }, [subscribeForKey]);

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

  const reset = useCallback(
    (preserveBackgroundStreams = false) => {
      attachSeq.current++;
      if (!preserveBackgroundStreams) {
        stopStreamForKey(activeKeyRef.current);
      }
      activeKeyRef.current = '__default__';
      setState(initialRingState());
      setOpError(null);
      setUndoOutcomes([]);
    },
    [stopStreamForKey],
  );

  const selectThreadKey = useCallback((threadKey: string) => {
    activeKeyRef.current = threadKey;
    const cached = cacheRef.current.get(threadKey);
    if (cached) {
      setState(cached);
    } else {
      setState(initialRingState());
    }
    setOpError(null);
  }, []);

  const markDisabled = useCallback(() => {
    stopAllStreams();
    setState((s) => ({ ...initialRingState(), last_seq: s.last_seq, disabled: true }));
  }, [stopAllStreams]);

  const refreshLastRun = useCallback(async () => {
    try {
      const runs = await listRuns(1);
      setLastRun(runs[0] ?? null);
    } catch {
      setLastRun(null);
    }
  }, []);

  const reportError = useCallback((msg: string) => setOpError(msg), []);
  const clearOpError = useCallback(() => setOpError(null), []);

  return {
    state,
    visual: visualState(state),
    busy,
    opError,
    lastRun,
    undoOutcomes,
    threadIndicators,
    attach,
    start,
    decide,
    cancel,
    steer,
    resume,
    undo,
    reset,
    selectThreadKey,
    markDisabled,
    refreshLastRun,
    reportError,
    clearOpError,
  };
}
