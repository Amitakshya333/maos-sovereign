// Ring overlay page (#/ring-overlay): prompt, plan card, expandable inline Agent Cards,
// thinking + redacted tool feed, approval dialogs, Markdown/preview done card, drawer toggle, and Steer/Stop.
import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchNetmon } from '../api/client';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { selfCheckMarkdownText } from '../components/MarkdownText';
import { useModelSelector } from './useModelSelector';
import { ApprovalCard, selfCheckEmailSendGate } from './ApprovalCard';
import { DelegationTree } from './DelegationTree';
import { DoneCard } from './DoneCard';
import { PlanCard, selfCheckPlanSlots } from './PlanCard';
import { RingMark } from './RingMark';
import { StepFeed } from './StepFeed';
import { ringNative } from './native';
import {
  getRingConfig,
  isRingDisabled,
  listContacts,
  listRecipes,
  listRuns,
  listUndo,
} from './ringClient';
import { selfCheckRingReducer, RingVisualState } from './ringReducer';
import type { JournalSummary, RingContact, RingRecipe } from './ringTypes';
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
  const modelSel = useModelSelector();
  const [instruction, setInstruction] = useState('');
  const [steerNote, setSteerNote] = useState('');
  const [lastPrompt, setLastPrompt] = useState('');
  const [editable, setEditable] = useState(false);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [recipes, setRecipes] = useState<RingRecipe[]>([]);
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [availableRoots, setAvailableRoots] = useState<string[]>(['downloads', 'documents', 'desktop', 'workspace']);
  const [allowedDomains, setAllowedDomains] = useState<string[]>([]);
  const [agentNames, setAgentNames] = useState<Record<string, string>>({});
  const [hotkey, setHotkey] = useState('Ctrl+Shift+Space');
  const [hint, setHint] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [netmon, setNetmon] = useState<{ text: string; ok: boolean } | null>(null);
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [, setTick] = useState(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const prevPendingRef = useRef<string | null>(null);
  const prevDoneRef = useRef(false);

  // DEV self-checks, once.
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
      const md = selfCheckMarkdownText();
      if (!md.ok) console.error('markdown self-check failed', md.diff);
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

  useEffect(() => {
    inputRef.current?.focus();
    const refocus = () => {
      if (document.hasFocus()) inputRef.current?.focus();
    };
    window.addEventListener('focus', refocus);
    return () => window.removeEventListener('focus', refocus);
  }, []);

  useEffect(() => {
    (async () => {
      try {
        const cfg = await getRingConfig();
        if (!cfg) {
          run.markDisabled();
          return;
        }
        setHotkey(cfg.hotkey || 'Ctrl+Shift+Space');
        setAvailableRoots((cfg.roots ?? []).filter((r) => r.available).map((r) => r.name));
        setAllowedDomains(cfg.mail?.allowed_recipient_domains ?? []);
        const names: Record<string, string> = {};
        for (const a of cfg.agents ?? []) names[a.id] = a.name;
        setAgentNames(names);
        const [recent, recs, undo, cts] = await Promise.all([
          listRuns(1),
          listRecipes(),
          listUndo(),
          listContacts().catch(() => [] as RingContact[]),
        ]);
        setRecipes(recs.slice(0, 3));
        setJournals(undo);
        setContacts(cts);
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

  useEffect(() => {
    const smooth = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    endRef.current?.scrollIntoView({ behavior: smooth ? 'smooth' : 'auto' });
  }, [state.feed.length, state.thinking.length, state.agent_thoughts.length, state.done, state.pending_approval, state.plan?.revision]);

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
      // storage optional
    }
    const ok = await ringNative.expand(run_id);
    if (!ok) {
      setHint(
        run_id
          ? `Open #/ring/${run_id} from the main window's Ring nav item`
          : "Open #/ring from the main window's Ring nav item",
      );
    }
  }, [state.run_id]);

  const toggleDrawer = useCallback(() => {
    setDrawerOpen((prev) => {
      const next = !prev;
      void ringNative.setOverlayExpanded(next);
      return next;
    });
  }, []);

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
    const thread_id = state.thread_id ?? undefined;
    if (state.run_id) run.reset();
    setLastPrompt(text);
    setInstruction('');
    setHint(null);
    void run.start(text, {
      client: 'overlay',
      thread_id,
      model_id: modelSel.selectedModelId ?? undefined,
      enable_thinking: modelSel.enableThinking,
    });
  };

  const handleSteer = (e?: React.FormEvent) => {
    e?.preventDefault();
    const note = steerNote.trim();
    if (!note || !active || run.busy) return;
    setSteerNote('');
    void run.steer('note', note);
  };

  const retryPrompt = (promptText: string) => {
    if (!promptText.trim() || active || run.busy) return;
    const thread_id = state.thread_id ?? undefined;
    run.reset();
    void run.start(promptText, {
      client: 'overlay',
      thread_id,
      model_id: modelSel.selectedModelId ?? undefined,
      enable_thinking: modelSel.enableThinking,
    });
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
    <section
      aria-label="Ring overlay"
      className={[
        'ring-overlay',
        opaque ? 'ring-overlay-opaque' : '',
        drawerOpen ? 'ring-overlay-expanded' : '',
      ]
        .filter(Boolean)
        .join(' ')}
    >
      <header data-tauri-drag-region="deep" className="ring-header">
        <span className="ring-drag-grip" data-tauri-drag-region="deep" title="Drag to move" aria-hidden="true">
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
        <button
          type="button"
          data-tauri-drag-region="false"
          onClick={toggleDrawer}
          aria-expanded={drawerOpen}
          className="ring-btn"
          title={drawerOpen ? 'Collapse details drawer' : 'Expand details drawer'}
        >
          {drawerOpen ? 'Compact' : 'Drawer'}
        </button>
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

      <div className={drawerOpen ? 'ring-overlay-body ring-overlay-body-split' : 'ring-overlay-body'}>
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
              availableRoots={availableRoots}
              contacts={contacts}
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
            agent_thoughts={state.agent_thoughts}
            variant="strip"
            step_agent={state.step_agent}
            steps={state.plan?.steps}
            step_titles={state.step_titles}
            step_status={state.step_status}
          />
          <StepFeed
            feed={state.feed}
            thinking={state.thinking}
            live_text={state.live_text}
            live={active}
            live_draft={state.live_draft}
            live_verified={state.live_verified}
          />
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
              usage={state.usage}
              missingInput={state.missing_input}
              allowedDomains={allowedDomains}
              onUndo={(jid) => void run.undo(jid)}
              onResume={() => void run.resume()}
              onDiscard={() => run.reset()}
              onTryAgain={() => {
                setInstruction(state.prompt);
                inputRef.current?.focus();
              }}
              onContactAddedRetry={() => retryPrompt(state.prompt)}
            />
          )}
          {state.terminal === 'error' && state.error && (
            <div role="alert" className="ring-card ring-error-card">
              <div className="ring-error">
                {state.error.code}: {state.error.message}
              </div>
              <div className="ring-approval-btns">
                <button
                  type="button"
                  onClick={() => {
                    setInstruction(state.prompt);
                    inputRef.current?.focus();
                  }}
                  className="ring-btn ring-btn-primary"
                >
                  Try again
                </button>
              </div>
            </div>
          )}
          <div ref={endRef} />
        </div>

        {drawerOpen && (
          <aside className="ring-overlay-drawer" aria-label="Overlay details drawer">
            <DelegationTree
              delegations={state.delegations}
              agent_names={agentNames}
              progress_by_agent={state.progress_by_agent}
              agent_thoughts={state.agent_thoughts}
              variant="tree"
              step_agent={state.step_agent}
              steps={state.plan?.steps}
              step_titles={state.step_titles}
              step_status={state.step_status}
            />
            <div className="ring-card ring-side-block">
              <div className="ring-card-title">UNDO · {journals.length}</div>
              {journals.length === 0 && <div className="ring-muted">Nothing to undo.</div>}
              {journals.slice(0, 5).map((j) => (
                <div key={j.journal_id} className="ring-undo-row">
                  <span>{j.label}</span>
                  <button type="button" onClick={() => void run.undo(j.journal_id)} className="ring-btn">
                    ↶
                  </button>
                </div>
              ))}
            </div>
          </aside>
        )}
      </div>

      {hint && <div className="ring-hint">{hint}</div>}

      {active ? (
        <form onSubmit={handleSteer} className="ring-steer-bar">
          <input
            type="text"
            aria-label="Steer active run"
            value={steerNote}
            onChange={(e) => setSteerNote(e.target.value)}
            placeholder="Steer active run (note)…"
          />
          <button type="submit" disabled={run.busy || !steerNote.trim()} className="ring-btn">
            Steer
          </button>
          <button type="button" onClick={() => void run.cancel()} className="ring-btn">
            Stop
          </button>
        </form>
      ) : (
        <form onSubmit={handleSend} className="ring-composer-box compact">
          <textarea
            aria-label="Ask Ring"
            ref={inputRef}
            rows={1}
            className="ring-textarea ring-composer-textarea"
            value={instruction}
            onChange={(e) => setInstruction(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault();
                handleSend();
              } else if (e.key === 'ArrowUp' && instruction === '' && lastPrompt) {
                e.preventDefault();
                setInstruction(lastPrompt);
              }
            }}
            placeholder={state.thread_id ? 'Follow up in this thread… (Shift+Enter for newline)' : 'Ask Ring…'}
          />
          <div className="ring-composer-footer">
            <ComposerModelControls
              compact
              models={modelSel.models}
              modelResident={modelSel.modelResident}
              selectedModelId={modelSel.selectedModelId}
              loadingModelId={modelSel.loadingModelId}
              enableThinking={modelSel.enableThinking}
              onSelectModel={(id) => void modelSel.selectModel(id)}
              onToggleThinking={() => void modelSel.toggleThinking()}
              disabled={run.busy}
              modelError={modelSel.modelError}
            />
            <button type="submit" disabled={run.busy || !instruction.trim()} className="ring-btn ring-btn-primary">
              Send
            </button>
          </div>
        </form>
      )}
    </section>
  );
}
