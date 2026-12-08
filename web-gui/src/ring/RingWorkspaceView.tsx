// Ring workspace view (#/ring, #/ring/<run_id>): multi-thread sidebar,
// scrollable conversation canvas with pinned multiline composer + Steer/Stop bar,
// inline Agent Cards, and collapsible right drawer (Agents | Memory & Contacts | Telemetry & Profile).
import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchNetmon } from '../api/client';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { MarkdownText } from '../components/MarkdownText';
import { ApprovalCard } from './ApprovalCard';
import { useModelSelector } from './useModelSelector';
import { DelegationTree } from './DelegationTree';
import { DoneCard } from './DoneCard';
import { PlanCard } from './PlanCard';
import { StepFeed } from './StepFeed';
import {
  addContact,
  deleteContact,
  deleteMemory,
  deleteProfile,
  getRingConfig,
  getThreadDetail,
  isRingDisabled,
  listContacts,
  listMemory,
  listProfile,
  listRuns,
  listThreads,
  listUndo,
  queryTelemetry,
  recordTelemetry,
  saveMemory,
  upsertProfile,
} from './ringClient';
import { useRingRun } from './useRingRun';
import type {
  JournalSummary,
  ProfileCategory,
  ProfileEntry,
  RingContact,
  RingMemoryItem,
  RingRunStatus,
  RingRunSummary,
  RingThreadSummary,
  TelemetryEntry,
} from './ringTypes';
import './ring.css';

const EXPAND_KEY = 'maos:ring:expand-run';

function runHashId(): string | null {
  const m = /^#\/ring\/([A-Za-z0-9_]+)\/?$/.exec(window.location.hash);
  return m ? m[1] : null;
}

function statusGlyph(s: RingRunStatus): string {
  if (s === 'completed') return '✓';
  if (s === 'partial' || s === 'interrupted') return '◐';
  if (s === 'failed' || s === 'cancelled') return '✗';
  return '◌';
}

function statusWord(s: RingRunStatus): string {
  if (s === 'waiting_approval') return 'waiting approval';
  return s;
}

function runsToFallbackThreads(runs: RingRunSummary[]): RingThreadSummary[] {
  const byThread = new Map<string, RingThreadSummary>();
  for (const r of runs) {
    const tid = r.thread_id || r.run_id;
    const existing = byThread.get(tid);
    const isActive = r.status === 'running' || r.status === 'waiting_approval';
    if (!existing) {
      byThread.set(tid, {
        thread_id: tid,
        user_id: 'local',
        title: r.prompt,
        compacted_summary: '',
        active_run_id: isActive ? r.run_id : null,
        waiting_approval: r.status === 'waiting_approval',
        run_count: 1,
        created_at: r.created_at,
        updated_at: r.finished_at || r.created_at,
      });
    } else {
      existing.run_count += 1;
      if (isActive && !existing.active_run_id) existing.active_run_id = r.run_id;
      if (r.status === 'waiting_approval') existing.waiting_approval = true;
    }
  }
  return [...byThread.values()];
}

type SideTab = 'agents' | 'memory' | 'telemetry';

export function RingWorkspaceView() {
  const run = useRingRun();
  const { state } = run;
  const modelSel = useModelSelector();
  const [runs, setRuns] = useState<RingRunSummary[]>([]);
  const [threads, setThreads] = useState<RingThreadSummary[]>([]);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(null);
  const [threadTurns, setThreadTurns] = useState<RingRunSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(() => runHashId());
  const [editable, setEditable] = useState(false);
  const [instruction, setInstruction] = useState('');
  const [steerNote, setSteerNote] = useState('');
  const [drawerOpen, setDrawerOpen] = useState(true);
  const [sideTab, setSideTab] = useState<SideTab>('agents');
  const [agentNames, setAgentNames] = useState<Record<string, string>>({});
  const [availableRoots, setAvailableRoots] = useState<string[]>(['downloads', 'documents', 'desktop', 'workspace']);
  const [allowedDomains, setAllowedDomains] = useState<string[]>([]);
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [memory, setMemory] = useState<RingMemoryItem[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [telemetry, setTelemetry] = useState<TelemetryEntry[]>([]);
  const [telFilter, setTelFilter] = useState({ scope: '', q: '', metric_key: '' });
  const [telDraft, setTelDraft] = useState({
    scope_id: 'plant',
    source: 'operator',
    metric_key: '',
    metric_val: '',
    tags: '',
    summary: '',
  });
  const [showTelForm, setShowTelForm] = useState(false);
  const [profile, setProfile] = useState<ProfileEntry[]>([]);
  const [profileDraft, setProfileDraft] = useState<{ category: ProfileCategory; key: string; value: string }>({
    category: 'style',
    key: '',
    value: '',
  });
  const [showContactForm, setShowContactForm] = useState(false);
  const [contactDraft, setContactDraft] = useState({ name: '', email: '', role: '' });
  const [memoryDraft, setMemoryDraft] = useState({ kind: 'fact', key: '', value: '' });
  const [panelError, setPanelError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [disabled, setDisabled] = useState(false);
  const [netmon, setNetmon] = useState<{ text: string; ok: boolean } | null>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const endRef = useRef<HTMLDivElement>(null);

  const active = state.run_id !== null && state.terminal === null && !state.interrupted;

  const refreshLists = useCallback(async () => {
    const [r, t] = await Promise.all([listRuns(50), listThreads(50)]);
    setRuns(r);
    setThreads(t.length > 0 ? t : runsToFallbackThreads(r));
    return r;
  }, []);

  const refreshPanels = useCallback(async () => {
    try {
      const [m, c, p, tel] = await Promise.all([
        listMemory(),
        listContacts(),
        listProfile(),
        queryTelemetry({
          scope: telFilter.scope || undefined,
          q: telFilter.q || undefined,
          metric_key: telFilter.metric_key || undefined,
          limit: 30,
        }),
      ]);
      setMemory(m);
      setContacts(c);
      setProfile(p);
      setTelemetry(tel);
    } catch (err) {
      setPanelError(err instanceof Error ? err.message : 'Could not refresh Ring panels.');
    }
  }, [telFilter.metric_key, telFilter.q, telFilter.scope]);

  useEffect(() => {
    (async () => {
      try {
        const cfg = await getRingConfig();
        if (!cfg) {
          setDisabled(true);
          return;
        }
        setAvailableRoots((cfg.roots ?? []).filter((r) => r.available).map((r) => r.name));
        setAllowedDomains(cfg.mail?.allowed_recipient_domains ?? []);
        const names: Record<string, string> = {};
        for (const a of cfg.agents ?? []) names[a.id] = a.name;
        setAgentNames(names);
        const [, u] = await Promise.all([refreshLists(), listUndo(), refreshPanels()]);
        setJournals(u);
      } catch (err) {
        if (isRingDisabled(err)) setDisabled(true);
        else setLoadError(err instanceof Error ? err.message : 'Could not reach the Ring service.');
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Follow #/ring/<run_id>; bare #/ring consumes the overlay Expand handoff.
  useEffect(() => {
    const onHash = () => {
      const id = runHashId();
      if (id) {
        setSelectedId(id);
        return;
      }
      let handoff: string | null = null;
      try {
        handoff = window.localStorage.getItem(EXPAND_KEY);
        if (handoff) window.localStorage.removeItem(EXPAND_KEY);
      } catch {
        // storage unavailable
      }
      setSelectedId(handoff);
      if (handoff) window.location.hash = `#/ring/${handoff}`;
    };
    onHash();
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  // Load thread turns when selecting a run or thread.
  const loadThreadFor = useCallback(
    async (threadId: string | null, fallbackRunId: string | null) => {
      if (!threadId) {
        setThreadTurns([]);
        return;
      }
      try {
        const detail = await getThreadDetail(threadId);
        setThreadTurns(detail.runs);
      } catch {
        // Fallback for v1 daemons without /api/ring/threads/{id}
        const matching = runs.filter((r) => (r.thread_id || r.run_id) === threadId);
        if (matching.length > 0) {
          setThreadTurns([...matching].reverse());
        } else if (fallbackRunId) {
          const single = runs.find((r) => r.run_id === fallbackRunId);
          setThreadTurns(single ? [single] : []);
        }
      }
    },
    [runs],
  );

  // Attach to the selected run, preserving background thread streams.
  useEffect(() => {
    setEditable(false);
    if (selectedId) {
      const match = runs.find((r) => r.run_id === selectedId);
      const tid = match?.thread_id ?? selectedThreadId ?? selectedId;
      if (tid) setSelectedThreadId(tid);
      void run.attach(selectedId, tid ?? undefined);
      void loadThreadFor(tid, selectedId);
    } else if (!selectedThreadId) {
      run.reset(true);
      setThreadTurns([]);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedId]);

  useEffect(() => {
    if (!state.terminal) return;
    void refreshLists();
    listUndo().then(setJournals).catch(() => {});
    if (selectedThreadId || state.thread_id) {
      void loadThreadFor(state.thread_id ?? selectedThreadId, state.run_id);
    }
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
  }, [state.terminal]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.altKey && !e.ctrlKey && !e.metaKey && (e.key === 'p' || e.key === 'P')) {
        e.preventDefault();
        setEditable((v) => !v);
      } else if (e.ctrlKey && !e.altKey && !e.metaKey && e.key === '.') {
        e.preventDefault();
        if (active) void run.cancel();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [active, run]);

  useEffect(() => {
    const smooth = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    endRef.current?.scrollIntoView({ behavior: smooth ? 'smooth' : 'auto' });
  }, [state.feed.length, state.thinking.length, state.done, state.pending_approval, threadTurns.length]);

  const selectRun = useCallback((id: string, threadId?: string | null) => {
    if (threadId) setSelectedThreadId(threadId);
    window.location.hash = `#/ring/${id}`;
    setSelectedId(id);
  }, []);

  const selectThread = useCallback(
    async (t: RingThreadSummary) => {
      setSelectedThreadId(t.thread_id);
      run.selectThreadKey(t.thread_id);
      const cached = run.threadIndicators[t.thread_id];
      const targetRunId = cached?.run_id ?? t.active_run_id;
      if (targetRunId) {
        selectRun(targetRunId, t.thread_id);
        return;
      }
      try {
        const detail = await getThreadDetail(t.thread_id);
        setThreadTurns(detail.runs);
        const latest = detail.runs[detail.runs.length - 1];
        if (latest) selectRun(latest.run_id, t.thread_id);
      } catch {
        const fallback = runs.find((r) => (r.thread_id || r.run_id) === t.thread_id);
        if (fallback) selectRun(fallback.run_id, t.thread_id);
      }
    },
    [run, runs, selectRun],
  );

  const newThread = useCallback(() => {
    run.reset(true);
    setSelectedId(null);
    setSelectedThreadId(null);
    setThreadTurns([]);
    setEditable(false);
    setInstruction('');
    window.location.hash = '#/ring';
    inputRef.current?.focus();
  }, [run]);

  const sendPrompt = async (text: string) => {
    const trimmed = text.trim();
    if (!trimmed || active || run.busy) return;
    const tid = selectedThreadId ?? state.thread_id ?? undefined;
    const res = await run.start(trimmed, {
      client: 'gui',
      thread_id: tid,
      model_id: modelSel.selectedModelId ?? undefined,
      enable_thinking: modelSel.enableThinking,
    });
    if (res) {
      const nextTid = res.thread_id ?? tid ?? res.run_id;
      setSelectedThreadId(nextTid);
      window.location.hash = `#/ring/${res.run_id}`;
      setSelectedId(res.run_id);
      void refreshLists();
    }
  };

  const handleSend = (e?: React.FormEvent) => {
    e?.preventDefault();
    const text = instruction.trim();
    if (!text || active || run.busy) return;
    setInstruction('');
    void sendPrompt(text);
  };

  const handleSteer = (e?: React.FormEvent) => {
    e?.preventDefault();
    const note = steerNote.trim();
    if (!note || !active || run.busy) return;
    setSteerNote('');
    void run.steer('note', note);
  };

  const addMemoryItem = async () => {
    setPanelError(null);
    try {
      await saveMemory(memoryDraft.kind.trim(), memoryDraft.key.trim(), memoryDraft.value.trim());
      setMemoryDraft({ kind: 'fact', key: '', value: '' });
      await refreshPanels();
    } catch (err) {
      setPanelError(err instanceof Error ? err.message : 'Could not save the memory.');
    }
  };

  const addContactItem = async () => {
    setPanelError(null);
    try {
      await addContact(contactDraft.name.trim(), contactDraft.email.trim(), contactDraft.role.trim());
      setContactDraft({ name: '', email: '', role: '' });
      setShowContactForm(false);
      await refreshPanels();
    } catch (err) {
      setPanelError(err instanceof Error ? err.message : 'Could not add the contact.');
    }
  };

  const addTelemetryItem = async () => {
    setPanelError(null);
    try {
      await recordTelemetry({
        scope_id: telDraft.scope_id.trim() || 'plant',
        source: telDraft.source.trim() || 'operator',
        metric_key: telDraft.metric_key.trim(),
        metric_val: telDraft.metric_val.trim(),
        tags: telDraft.tags.trim(),
        summary: telDraft.summary.trim() || `${telDraft.metric_key} = ${telDraft.metric_val}`,
        raw_json: JSON.stringify({
          metric_key: telDraft.metric_key.trim(),
          metric_val: telDraft.metric_val.trim(),
        }),
      });
      setTelDraft({ scope_id: telDraft.scope_id, source: 'operator', metric_key: '', metric_val: '', tags: '', summary: '' });
      setShowTelForm(false);
      await refreshPanels();
    } catch (err) {
      setPanelError(err instanceof Error ? err.message : 'Could not record telemetry.');
    }
  };

  const addProfileItem = async () => {
    setPanelError(null);
    try {
      await upsertProfile(profileDraft.category, profileDraft.key.trim(), profileDraft.value.trim());
      setProfileDraft({ category: 'style', key: '', value: '' });
      await refreshPanels();
    } catch (err) {
      setPanelError(err instanceof Error ? err.message : 'Could not save profile preference.');
    }
  };

  const summary: RingRunSummary | undefined = runs.find((r) => r.run_id === state.run_id);
  const status: RingRunStatus =
    summary?.status ??
    (state.terminal === 'error'
      ? 'failed'
      : state.done
        ? state.done.status
        : active
          ? 'running'
          : 'completed');
  let duration = '';
  if (summary?.finished_at && summary.created_at) {
    const secs = Math.max(0, Math.round((Date.parse(summary.finished_at) - Date.parse(summary.created_at)) / 1000));
    duration = ` · ${secs} s`;
  }

  if (disabled) {
    return (
      <div className="ring-workspace">
        <div>Ring is switched off in sovereign.toml</div>
      </div>
    );
  }

  const priorTurns = threadTurns.filter((t) => t.run_id !== state.run_id);

  return (
    <div className={drawerOpen ? 'ring-workspace' : 'ring-workspace ring-workspace-no-side'}>
      <aside className="ring-ws-runs" aria-label="Threads">
        <button type="button" onClick={newThread} className="ring-btn ring-ws-new">
          + New thread
        </button>
        <ul className="ring-ws-run-list" aria-label="Runs">
          {threads.map((t) => {
            const liveInd = run.threadIndicators[t.thread_id];
            const isSelected = (selectedThreadId ?? state.thread_id ?? state.run_id) === t.thread_id;
            const isLive = liveInd?.active ?? Boolean(t.active_run_id);
            const isWaiting = liveInd?.waiting_approval ?? t.waiting_approval;
            const glyphStatus: RingRunStatus = isWaiting
              ? 'waiting_approval'
              : isLive
                ? 'running'
                : 'completed';
            return (
              <li key={t.thread_id}>
                <button
                  type="button"
                  onClick={() => void selectThread(t)}
                  data-run-id={t.active_run_id ?? t.thread_id}
                  aria-current={isSelected ? 'true' : undefined}
                  className={isSelected ? 'ring-ws-run ring-ws-run-active' : 'ring-ws-run'}
                  aria-label={`${t.title}, ${statusWord(glyphStatus)}`}
                >
                  <span aria-hidden="true" className="ring-ws-run-glyph">
                    {statusGlyph(glyphStatus)}
                  </span>
                  <span className="ring-ws-run-body">
                    <span className="ring-ws-run-title">{t.title}</span>
                    <span className="ring-ws-run-meta">
                      <span className="ring-muted tabular">{t.run_count}t</span>
                      {isWaiting && <span className="pill amber">needs you</span>}
                      {!isWaiting && isLive && <span className="pill green">live</span>}
                    </span>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      </aside>

      <section className="ring-ws-centre">
        <div className="ring-ws-headbar">
          <div className="ring-ws-run-head">
            {state.run_id ? (
              <>
                {state.thread_id ? `Thread ${state.thread_id} · ` : ''}
                Run {state.run_id} · {statusWord(status)}
                {duration}
              </>
            ) : (
              'Ring Sovereign Canvas'
            )}
          </div>
          <button
            type="button"
            onClick={() => setDrawerOpen((v) => !v)}
            className="ring-btn"
            aria-expanded={drawerOpen}
          >
            {drawerOpen ? 'Hide panel' : 'Show panel'}
          </button>
        </div>

        <div className="ring-ws-feed">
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

          {priorTurns.length > 0 && (
            <div className="ring-prior-turns" aria-label="Earlier turns in thread">
              {priorTurns.map((turn) => (
                <div key={turn.run_id} className="ring-prior-turn">
                  <div className="ring-user-msg">
                    <div className="ring-user-msg-label">
                      YOU · Turn {turn.turn_index ?? '?'}
                    </div>
                    {turn.prompt}
                  </div>
                  <div className="ring-card ring-prior-reply">
                    <div className="ring-prior-reply-head">
                      <span className="ring-card-title">
                        RING · {statusWord(turn.status)}
                      </span>
                      <button
                        type="button"
                        className="ring-link-btn ring-muted"
                        onClick={() => selectRun(turn.run_id, turn.thread_id ?? selectedThreadId)}
                      >
                        Inspect run
                      </button>
                    </div>
                    {turn.summary && <MarkdownText text={turn.summary} />}
                  </div>
                </div>
              ))}
            </div>
          )}

          {state.run_id ? (
            <>
              {state.prompt && (
                <div className="ring-user-msg">
                  <div className="ring-user-msg-label">
                    YOU{state.turn_index ? ` · Turn ${state.turn_index}` : ''}
                  </div>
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
                variant="cards"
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
                  onDiscard={() => newThread()}
                  onTryAgain={() => {
                    setInstruction(state.prompt);
                    inputRef.current?.focus();
                  }}
                  onContactAddedRetry={() => {
                    void refreshPanels();
                    void sendPrompt(state.prompt);
                  }}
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
            </>
          ) : (
            <div className="ring-ws-empty">Select a thread, or start a new conversation below.</div>
          )}
          <div ref={endRef} />
        </div>

        <div className="ring-ws-composer">
          {active ? (
            <form onSubmit={handleSteer} className="ring-steer-bar">
              <input
                type="text"
                aria-label="Steer active run"
                value={steerNote}
                onChange={(e) => setSteerNote(e.target.value)}
                placeholder="Send steering note to active run…"
              />
              <button type="submit" disabled={run.busy || !steerNote.trim()} className="ring-btn">
                Steer
              </button>
              <button type="button" onClick={() => void run.cancel()} className="ring-btn">
                Stop
              </button>
            </form>
          ) : (
            <form onSubmit={handleSend} className="ring-composer-box">
              <textarea
                aria-label="Ask Ring"
                ref={inputRef}
                rows={2}
                className="ring-textarea ring-composer-textarea"
                value={instruction}
                onChange={(e) => setInstruction(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && !e.shiftKey) {
                    e.preventDefault();
                    handleSend();
                  }
                }}
                placeholder={selectedThreadId ? 'Continue this thread… (Shift+Enter for newline)' : 'Ask Ring…'}
              />
              <div className="ring-composer-footer">
                <ComposerModelControls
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
        </div>
      </section>

      {drawerOpen && (
        <aside className="ring-ws-side" aria-label="Workspace Inspector">
          <div className="ring-drawer-tabs" role="tablist" aria-label="Inspector sections">
            <button
              type="button"
              role="tab"
              aria-selected={sideTab === 'agents'}
              className={sideTab === 'agents' ? 'ring-drawer-tab active' : 'ring-drawer-tab'}
              onClick={() => setSideTab('agents')}
            >
              Agents
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={sideTab === 'memory'}
              className={sideTab === 'memory' ? 'ring-drawer-tab active' : 'ring-drawer-tab'}
              onClick={() => setSideTab('memory')}
            >
              Memory
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={sideTab === 'telemetry'}
              className={sideTab === 'telemetry' ? 'ring-drawer-tab active' : 'ring-drawer-tab'}
              onClick={() => setSideTab('telemetry')}
            >
              Telemetry
            </button>
          </div>

          {panelError && (
            <div role="alert" className="ring-error">
              {panelError}
            </div>
          )}

          {sideTab === 'agents' && (
            <>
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
              <div className="ring-card ring-side-block" aria-label="Undo">
                <div className="ring-card-title">UNDO</div>
                {journals.length === 0 && <div className="ring-muted">Nothing to undo.</div>}
                {journals.map((j) => {
                  const outcome = run.undoOutcomes.find((o) => o.journal_id === j.journal_id);
                  return (
                    <div key={j.journal_id} className="ring-undo-row">
                      <span>{j.label}</span>
                      {outcome ? (
                        <span>Undone: {outcome.result.undone} moved back</span>
                      ) : (
                        <button
                          type="button"
                          onClick={() => void run.undo(j.journal_id)}
                          aria-label={`Undo ${j.label}`}
                          className="ring-btn"
                        >
                          ↶
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
            </>
          )}

          {sideTab === 'memory' && (
            <>
              <div className="ring-card ring-side-block" aria-label="Memory">
                <div className="ring-card-title">MEMORY</div>
                {memory.map((m) => (
                  <div key={m.id} className="ring-mem-row">
                    <span>
                      <span className="role-tag">{m.kind}</span> {m.key} = {m.value}
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        if (!window.confirm(`Delete memory "${m.key}"? This cannot be undone.`)) return;
                        void deleteMemory(m.id)
                          .then(refreshPanels)
                          .catch((err: unknown) =>
                            setPanelError(err instanceof Error ? err.message : 'Could not delete the memory.'),
                          );
                      }}
                      aria-label={`Delete memory ${m.key}`}
                      className="ring-btn"
                    >
                      ×
                    </button>
                  </div>
                ))}
                <div className="ring-side-form">
                  <select
                    value={memoryDraft.kind}
                    onChange={(e) => setMemoryDraft({ ...memoryDraft, kind: e.target.value })}
                    aria-label="Memory kind"
                  >
                    <option value="fact">fact</option>
                    <option value="project_folder">project_folder</option>
                    <option value="preference">preference</option>
                  </select>
                  <input
                    type="text"
                    value={memoryDraft.key}
                    onChange={(e) => setMemoryDraft({ ...memoryDraft, key: e.target.value })}
                    aria-label="Memory key"
                    placeholder="key"
                  />
                  <input
                    type="text"
                    value={memoryDraft.value}
                    onChange={(e) => setMemoryDraft({ ...memoryDraft, value: e.target.value })}
                    aria-label="Memory value"
                    placeholder="value"
                  />
                  <button
                    type="button"
                    onClick={() => void addMemoryItem()}
                    disabled={!memoryDraft.key.trim() || !memoryDraft.value.trim()}
                    className="ring-btn"
                  >
                    Add memory
                  </button>
                </div>
              </div>

              <div className="ring-card ring-side-block" aria-label="Contacts">
                <div className="ring-card-title">CONTACTS</div>
                {contacts.map((c) => (
                  <div key={c.id} className="ring-contact-row">
                    <span>
                      <span>{c.name}</span> <span className="ring-muted">{c.email}</span>
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        if (!window.confirm(`Delete contact "${c.name}"? This cannot be undone.`)) return;
                        void deleteContact(c.id)
                          .then(refreshPanels)
                          .catch((err: unknown) =>
                            setPanelError(err instanceof Error ? err.message : 'Could not delete the contact.'),
                          );
                      }}
                      aria-label={`Delete contact ${c.name}`}
                      className="ring-btn"
                    >
                      ×
                    </button>
                  </div>
                ))}
                {showContactForm ? (
                  <div className="ring-side-form">
                    <input
                      type="text"
                      value={contactDraft.name}
                      onChange={(e) => setContactDraft({ ...contactDraft, name: e.target.value })}
                      aria-label="Contact name"
                      placeholder="name"
                    />
                    <input
                      type="text"
                      value={contactDraft.email}
                      onChange={(e) => setContactDraft({ ...contactDraft, email: e.target.value })}
                      aria-label="Contact address"
                      placeholder="address"
                    />
                    <input
                      type="text"
                      value={contactDraft.role}
                      onChange={(e) => setContactDraft({ ...contactDraft, role: e.target.value })}
                      aria-label="Contact role (optional)"
                      placeholder="role (optional)"
                    />
                    <button
                      type="button"
                      onClick={() => void addContactItem()}
                      disabled={!contactDraft.name.trim() || !contactDraft.email.trim()}
                      className="ring-btn ring-btn-primary"
                    >
                      Add
                    </button>
                    <button type="button" onClick={() => setShowContactForm(false)} className="ring-btn">
                      Cancel
                    </button>
                  </div>
                ) : (
                  <button type="button" onClick={() => setShowContactForm(true)} className="ring-btn">
                    + Add contact
                  </button>
                )}
              </div>
            </>
          )}

          {sideTab === 'telemetry' && (
            <>
              <div className="ring-card ring-side-block" aria-label="Company Telemetry">
                <div className="ring-card-title">TELEMETRY · {telemetry.length}</div>
                <div className="ring-side-form">
                  <input
                    type="text"
                    value={telFilter.scope}
                    onChange={(e) => setTelFilter({ ...telFilter, scope: e.target.value })}
                    aria-label="Telemetry scope filter"
                    placeholder="scope (e.g. plant)"
                  />
                  <input
                    type="text"
                    value={telFilter.q}
                    onChange={(e) => setTelFilter({ ...telFilter, q: e.target.value })}
                    aria-label="Telemetry search query"
                    placeholder="search telemetry…"
                  />
                  <button type="button" onClick={() => void refreshPanels()} className="ring-btn">
                    Query
                  </button>
                </div>
                {telemetry.length === 0 && <div className="ring-muted">No telemetry records match.</div>}
                {telemetry.map((t) => (
                  <div key={t.id} className="ring-telemetry-row">
                    <div>
                      <span className="role-tag">{t.scope_id}</span>{' '}
                      <strong>{t.metric_key}</strong> = <span className="font-mono">{t.metric_val}</span>
                    </div>
                    <div className="ring-muted">{t.summary}</div>
                  </div>
                ))}
                {showTelForm ? (
                  <div className="ring-side-form">
                    <input
                      type="text"
                      value={telDraft.scope_id}
                      onChange={(e) => setTelDraft({ ...telDraft, scope_id: e.target.value })}
                      aria-label="Telemetry scope"
                      placeholder="scope_id"
                    />
                    <input
                      type="text"
                      value={telDraft.metric_key}
                      onChange={(e) => setTelDraft({ ...telDraft, metric_key: e.target.value })}
                      aria-label="Telemetry metric key"
                      placeholder="metric_key (e.g. p12_rms)"
                    />
                    <input
                      type="text"
                      value={telDraft.metric_val}
                      onChange={(e) => setTelDraft({ ...telDraft, metric_val: e.target.value })}
                      aria-label="Telemetry metric value"
                      placeholder="metric_val (e.g. 4.8 mm/s)"
                    />
                    <input
                      type="text"
                      value={telDraft.summary}
                      onChange={(e) => setTelDraft({ ...telDraft, summary: e.target.value })}
                      aria-label="Telemetry summary"
                      placeholder="summary"
                    />
                    <button
                      type="button"
                      onClick={() => void addTelemetryItem()}
                      disabled={!telDraft.metric_key.trim() || !telDraft.metric_val.trim()}
                      className="ring-btn ring-btn-primary"
                    >
                      Save metric
                    </button>
                    <button type="button" onClick={() => setShowTelForm(false)} className="ring-btn">
                      Cancel
                    </button>
                  </div>
                ) : (
                  <button type="button" onClick={() => setShowTelForm(true)} className="ring-btn">
                    + Record telemetry
                  </button>
                )}
              </div>

              <div className="ring-card ring-side-block" aria-label="Learned Profile">
                <div className="ring-card-title">LEARNED PROFILE · {profile.length}</div>
                {profile.length === 0 && <div className="ring-muted">No learned style/workflow rules yet.</div>}
                {profile.map((p) => (
                  <div key={p.id} className="ring-mem-row">
                    <span>
                      <span className="role-tag">{p.category}</span> {p.key} = {p.value}
                      {p.tainted && <span className="pill amber">tainted</span>}
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        void deleteProfile(p.id)
                          .then(refreshPanels)
                          .catch((err: unknown) =>
                            setPanelError(err instanceof Error ? err.message : 'Could not delete profile entry.'),
                          )
                      }
                      aria-label={`Delete profile ${p.key}`}
                      className="ring-btn"
                    >
                      ×
                    </button>
                  </div>
                ))}
                <div className="ring-side-form">
                  <select
                    value={profileDraft.category}
                    onChange={(e) =>
                      setProfileDraft({ ...profileDraft, category: e.target.value as ProfileCategory })
                    }
                    aria-label="Profile category"
                  >
                    <option value="style">style</option>
                    <option value="preference">preference</option>
                    <option value="workflow">workflow</option>
                    <option value="reaction">reaction</option>
                  </select>
                  <input
                    type="text"
                    value={profileDraft.key}
                    onChange={(e) => setProfileDraft({ ...profileDraft, key: e.target.value })}
                    aria-label="Profile key"
                    placeholder="key (e.g. brief_tone)"
                  />
                  <input
                    type="text"
                    value={profileDraft.value}
                    onChange={(e) => setProfileDraft({ ...profileDraft, value: e.target.value })}
                    aria-label="Profile value"
                    placeholder="value"
                  />
                  <button
                    type="button"
                    onClick={() => void addProfileItem()}
                    disabled={!profileDraft.key.trim() || !profileDraft.value.trim()}
                    className="ring-btn"
                  >
                    Save rule
                  </button>
                </div>
              </div>
            </>
          )}
        </aside>
      )}
    </div>
  );
}
