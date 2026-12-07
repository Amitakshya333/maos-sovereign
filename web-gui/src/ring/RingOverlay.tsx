// Ring overlay page (#/ring-overlay): prompt, plan card, live step feed,
// approval dialogs, done card with undo. No SessionProvider above it.
import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchNetmon } from '../api/client';
import { ApprovalCard, selfCheckEmailSendGate } from './ApprovalCard';
import { DelegationTree } from './DelegationTree';
import { DoneCard } from './DoneCard';
import { PlanCard, selfCheckPlanSlots } from './PlanCard';
import { RingMark } from './RingMark';
import { StepFeed } from './StepFeed';
import { ringNative } from './native';
import { getRingConfig, isRingDisabled, listRecipes, listRuns, listUndo } from './ringClient';
import { selfCheckRingReducer, RingVisualState } from './ringReducer';
import type { JournalSummary, RingRecipe } from './ringTypes';
import { useRingRun } from './useRingRun';
import './ring.css';

const EXPAND_KEY = 'maos:ring:expand-run';

let selfChecked = false;

const STATUS_WORD: Record<RingVisualState, string> = {
  idle: 'Idle',
  thinking: 'planning…',
  plan: 'plan ready',
  running: 'working',
  approval: 'needs you',
  done: 'done',
  partial: 'stopped early',
  error: 'failed',
  interrupted: 'interrupted',
  disabled: 'switched off',
};

export function RingOverlay() {
  const run = useRingRun();
  const { state, visual } = run;
  const [instruction, setInstruction] = useState('');
  const [lastPrompt, setLastPrompt] = useState('');
  const [editable, setEditable] = useState(false);
  const [recipes, setRecipes] = useState<RingRecipe[]>([]);
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [agentNames, setAgentNames] = useState<Record<string, string>>({});
  const [hotkey, setHotkey] = useState('Ctrl+Shift+Space');
  const [hint, setHint] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [netmon, setNetmon] = useState<{ text: string; ok: boolean } | null>(null);
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [, setTick] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const prevPendingRef = useRef<string | null>(null);
  const prevDoneRef = useRef(false);

  // DEV self-check, once. (No vite/client types in this repo; read env defensively.)
  useEffect(() => {
    const dev = (import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV === true;
    if (dev && !selfChecked) {
      selfChecked = true;
      const r = selfCheckRingReducer();
      if (!r.ok) console.error('ring reducer self-check failed', r.diff);
      const p = selfCheckPlanSlots();
      if (!p.ok) console.error('plan slots self-check failed', p.diff);
      const m = selfCheckEmailSendGate();
      if (!m.ok) console.error('email send gate self-check failed', m.diff);
    }
  }, []);

  // Transparent page backdrop while mounted (the shell window is transparent).
  useEffect(() => {
    const doc = document.documentElement;
    const body = document.body;
    const root = document.getElementById('root');
    const prev = {
      html: doc.style.background,
      bodyBg: body.style.background,
      bodyBgc: body.style.backgroundColor,
      root: root ? root.style.background : '',
    };
    doc.style.background = 'transparent';
    body.style.background = 'transparent';
    body.style.backgroundColor = 'transparent';
    if (root) root.style.background = 'transparent';
    return () => {
      doc.style.background = prev.html;
      body.style.background = prev.bodyBg;
      body.style.backgroundColor = prev.bodyBgc;
      if (root) root.style.background = prev.root;
    };
  }, []);

  // Focus the input on mount and whenever the window regains focus.
  useEffect(() => {
    inputRef.current?.focus();
    const refocus = () => {
      if (document.hasFocus()) inputRef.current?.focus();
    };
    window.addEventListener('focus', refocus);
    return () => window.removeEventListener('focus', refocus);
  }, []);

  // Mount: config, reattach to the live run (hide-and-come-back), idle data.
  useEffect(() => {
    (async () => {
      try {
        const cfg = await getRingConfig();
        if (!cfg) {
          run.markDisabled();
          return;
        }
        setHotkey(cfg.hotkey || 'Ctrl+Shift+Space');
        const names: Record<string, string> = {};
        for (const a of cfg.agents ?? []) names[a.id] = a.name;
        setAgentNames(names);
        const [recent, recs, undo] = await Promise.all([listRuns(1), listRecipes(), listUndo()]);
        setRecipes(recs.slice(0, 3));
        setJournals(undo);
        await run.refreshLastRun();
        const r = recent[0];
        if (r && (r.status === 'running' || r.status === 'waiting_approval' || r.status === 'interrupted')) {
          await run.attach(r.run_id);
        }
      } catch (err) {
        if (isRingDisabled(err)) run.markDisabled();
        else setLoadError(err instanceof Error ? err.message : 'Could not reach the Ring service.');
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // After every done: refresh idle data, read netmon, focus the input.
  useEffect(() => {
    if (!state.done) return;
    inputRef.current?.focus();
    listUndo().then(setJournals).catch(() => {});
    run.refreshLastRun().catch(() => {});
    fetchNetmon()
      .then((snap) => {
        if (snap.net_status.status === 'clean') {
          setNetmon({ text: `${snap.observations.length} external connections`, ok: true });
        } else if (snap.net_status.status === 'violation') {
          setNetmon({ text: `network violation: ${snap.net_status.detail.length} external connection(s)`, ok: false });
        } else {
          setNetmon({ text: `network monitor error: ${snap.net_status.detail}`, ok: false });
        }
      })
      .catch(() => setNetmon(null));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.done]);

  // Notify when the window is not focused.
  useEffect(() => {
    const pendingId = state.pending_approval?.id ?? null;
    if (pendingId && pendingId !== prevPendingRef.current && document.hasFocus() === false) {
      void ringNative.notify('Ring needs you', state.pending_approval?.summary ?? 'An approval is waiting.');
    }
    prevPendingRef.current = pendingId;
    const isDone = state.done !== null;
    if (isDone && !prevDoneRef.current && document.hasFocus() === false) {
      void ringNative.notify('Ring finished', state.done?.summary ?? 'The run finished.');
    }
    prevDoneRef.current = isDone;
  }, [state.pending_approval, state.done]);

  // Elapsed clock while a run is active.
  const active = state.run_id !== null && state.terminal === null && !state.interrupted;
  useEffect(() => {
    if (state.run_id && !state.done && startedAt === null) setStartedAt(Date.now());
    if (!state.run_id) setStartedAt(null);
  }, [state.run_id, state.done, startedAt]);
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setTick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [active]);

  // Scroll to newest.
  useEffect(() => {
    const smooth = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    endRef.current?.scrollIntoView({ behavior: smooth ? 'smooth' : 'auto' });
  }, [state.feed.length, state.done, state.pending_approval, state.plan?.revision]);

  const doHide = useCallback(async () => {
    const ok = await ringNative.hide();
    if (!ok) {
      setInstruction('');
      setHint(`Press ${hotkey} to hide`);
    }
  }, [hotkey]);

  const doExpand = useCallback(async () => {
    const run_id = state.run_id ?? undefined;
    try {
      if (run_id) window.localStorage.setItem(EXPAND_KEY, run_id);
    } catch {
      // storage is a convenience; focusing the main window still helps
    }
    const ok = await ringNative.expand(run_id);
    if (!ok) {
      setHint(
        run_id
          ? `Open #/ring/${run_id} from the main window's Ring nav item`
          : 'Open #/ring from the main window\'s Ring nav item',
      );
    }
  }, [state.run_id]);

  const doAltU = useCallback(() => {
    const now = Date.now();
    const queuedEmail = state.undo_available.find((u) => u.kind === 'email' && Date.parse(u.expires_at) > now);
    if (queuedEmail) {
      void run.undo(queuedEmail.journal_id);
      return;
    }
    const newest = state.undo_available[state.undo_available.length - 1] ?? journals[0] ?? null;
    if (newest && !run.undoOutcomes.some((o) => o.journal_id === newest.journal_id)) {
      void run.undo(newest.journal_id);
    }
  }, [state.undo_available, journals, run]);

  // Window-level keys. Esc inside the approval dialog is stopped there.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        void doHide();
        return;
      }
      if (e.altKey && (e.key === 'e' || e.key === 'E')) {
        e.preventDefault();
        void doExpand();
      } else if (e.altKey && (e.key === 'u' || e.key === 'U')) {
        e.preventDefault();
        doAltU();
      } else if (e.altKey && (e.key === 'p' || e.key === 'P')) {
        e.preventDefault();
        setEditable((v) => !v);
      } else if (e.ctrlKey && e.key === '.') {
        e.preventDefault();
        if (active) void run.cancel();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [doHide, doExpand, doAltU, active, run]);

  const handleSend = (e?: React.FormEvent) => {
    e?.preventDefault();
    const text = instruction.trim();
    if (!text || active || run.busy) return;
    if (state.run_id) run.reset();
    setLastPrompt(text);
    setInstruction('');
    setHint(null);
    void run.start(text);
  };

  const opaque = new URLSearchParams(window.location.search).has('opaque');
  const elapsed =
    state.done != null
      ? `${Math.max(1, Math.round(state.done.duration_ms / 1000))}s`
      : startedAt !== null
        ? `${Math.floor((Date.now() - startedAt) / 1000)}s`
        : null;

  const suggestions = recipes.map((r) => r.examples[0]).filter((x): x is string => Boolean(x));
  const idleUndo = journals[0] ?? null;
  const idleUndoOutcome = idleUndo ? run.undoOutcomes.find((o) => o.journal_id === idleUndo.journal_id) : undefined;

  return (
    <section aria-label="Ring overlay" className={opaque ? 'ring-overlay ring-overlay-opaque' : 'ring-overlay'}>
      <header data-tauri-drag-region="deep" className="ring-header">
        <span
          className="ring-drag-grip"
          data-tauri-drag-region="deep"
          title="Drag to move"
          aria-hidden="true"
        >
          <svg width="10" height="16" viewBox="0 0 10 16" fill="currentColor" focusable="false">
            <circle cx="2.5" cy="3" r="1.25" />
            <circle cx="7.5" cy="3" r="1.25" />
            <circle cx="2.5" cy="8" r="1.25" />
            <circle cx="7.5" cy="8" r="1.25" />
            <circle cx="2.5" cy="13" r="1.25" />
            <circle cx="7.5" cy="13" r="1.25" />
          </svg>
        </span>
        <RingMark state={visual} size={36} />
        <div className="ring-title-block">
          <div className="ring-title">Ring{elapsed && active ? ` · working · ${elapsed}` : ''}</div>
          <div className="ring-subtitle">local · air-gapped · 0 external</div>
        </div>
        <div role="status" aria-label={'Ring state: ' + STATUS_WORD[visual]} className="ring-muted">
          {STATUS_WORD[visual]}
          {visual === 'done' && elapsed ? ` · ${elapsed}` : ''}
        </div>
        {active ? (
          <button type="button" data-tauri-drag-region="false" onClick={() => void run.cancel()} className="ring-btn">
            Stop
          </button>
        ) : (
          <button type="button" data-tauri-drag-region="false" onClick={() => void doExpand()} className="ring-btn">
            Expand
          </button>
        )}
        <button
          type="button"
          data-tauri-drag-region="false"
          onClick={() => void doHide()}
          aria-label="Hide overlay"
          className="ring-btn"
        >
          ×
        </button>
      </header>

      {visual === 'approval' && (
        <div role="status" className="ring-needs-you-banner">
          Needs you — an approval below is waiting for your decision.
        </div>
      )}

      <div className="ring-transcript">
        {visual === 'disabled' && <div>Ring is switched off in sovereign.toml</div>}
        {loadError && (
          <div role="alert" className="ring-error">
            {loadError}
          </div>
        )}
        {run.opError && (
          <div role="alert" className="ring-error">
            {run.opError}{' '}
            <button type="button" onClick={run.clearOpError} aria-label="Dismiss error" className="ring-link-btn">
              dismiss
            </button>
          </div>
        )}

        {visual === 'idle' && (
          <>
            <div>Ask Ring to do something.</div>
            {suggestions.length > 0 && (
              <div className="ring-suggest">
                <span>Try:</span>
                {suggestions.map((s) => (
                  <button
                    key={s}
                    type="button"
                    className="ring-suggest-btn"
                    onClick={() => {
                      setInstruction(s);
                      inputRef.current?.focus();
                    }}
                  >
                    · {s}
                  </button>
                ))}
              </div>
            )}
            {run.lastRun && (
              <div className="ring-last-run">
                <span>Last run: {run.lastRun.summary || run.lastRun.prompt}</span>
                {idleUndo && !idleUndoOutcome && (
                  <button type="button" onClick={() => void run.undo(idleUndo.journal_id)} className="ring-btn">
                    Undo
                  </button>
                )}
                {idleUndoOutcome && <span>Undone: {idleUndoOutcome.result.undone} moved back</span>}
              </div>
            )}
          </>
        )}

        {state.run_id && state.prompt && (
          <div className="ring-user-msg">
            <div className="ring-user-msg-label">YOU</div>
            {state.prompt}
          </div>
        )}
        {state.plan && (
          <PlanCard
            plan={state.plan}
            agent_names={agentNames}
            editable={editable}
            collapsed={state.done !== null}
            run_id={state.run_id}
            canEdit={active}
            onEditableChange={setEditable}
          />
        )}
        <DelegationTree
          delegations={state.delegations}
          agent_names={agentNames}
          progress_by_agent={state.progress_by_agent}
          variant="strip"
        />
        <StepFeed feed={state.feed} live_text={state.live_text} live={active} />
        {state.pending_approval && (
          <ApprovalCard
            approval={state.pending_approval}
            busy={run.busy}
            onAllow={(edits, exclude_ops) => void run.decide(state.pending_approval!.id, true, edits, exclude_ops)}
            onDeny={() => void run.decide(state.pending_approval!.id, false)}
          />
        )}
        {(state.done || state.interrupted) && (
          <DoneCard
            done={state.done}
            run_status={state.interrupted && !state.done ? 'interrupted' : (state.done?.status ?? '')}
            artifacts={state.artifacts}
            journals={state.undo_available}
            undoOutcomes={run.undoOutcomes}
            busy={run.busy}
            netmon={netmon}
            onUndo={(jid) => void run.undo(jid)}
            onResume={() => void run.resume()}
            onDiscard={() => run.reset()}
            onTryAgain={() => {
              setInstruction(state.prompt);
              inputRef.current?.focus();
            }}
          />
        )}
        {state.terminal === 'error' && state.error && (
          <div role="alert" className="ring-error">
            {state.error.code}: {state.error.message}
          </div>
        )}
        <div ref={endRef} />
      </div>

      {hint && <div className="ring-hint">{hint}</div>}

      <form onSubmit={handleSend} className="ring-input-row">
        <input
          aria-label="Ask Ring"
          ref={inputRef}
          value={instruction}
          onChange={(e) => setInstruction(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'ArrowUp' && instruction === '' && lastPrompt) {
              e.preventDefault();
              setInstruction(lastPrompt);
            }
          }}
          disabled={active}
          placeholder={active ? 'Ring is working…' : 'Ask Ring…'}
        />
        <button type="submit" disabled={active || run.busy || !instruction.trim()} className="ring-btn ring-btn-primary">
          Send
        </button>
      </form>
    </section>
  );
}
