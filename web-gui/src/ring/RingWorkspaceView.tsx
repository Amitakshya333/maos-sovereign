// Ring workspace view (#/ring, #/ring/<run_id>): run history, the selected
// run with the same cards as the overlay, and the Side column with the
// delegation tree, undo list, memory and contacts.
import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchNetmon } from '../api/client';
import { ApprovalCard } from './ApprovalCard';
import { DelegationTree } from './DelegationTree';
import { DoneCard } from './DoneCard';
import { PlanCard } from './PlanCard';
import { StepFeed } from './StepFeed';
import {
  addContact,
  deleteContact,
  deleteMemory,
  getRingConfig,
  isRingDisabled,
  listContacts,
  listMemory,
  listRuns,
  listUndo,
  saveMemory,
  startRun,
  RingApiError,
} from './ringClient';
import { useRingRun } from './useRingRun';
import type { JournalSummary, RingContact, RingMemoryItem, RingRunSummary, RingRunStatus } from './ringTypes';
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

export function RingWorkspaceView() {
  const run = useRingRun();
  const { state } = run;
  const [runs, setRuns] = useState<RingRunSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(() => runHashId());
  const [editable, setEditable] = useState(false);
  const [instruction, setInstruction] = useState('');
  const [agentNames, setAgentNames] = useState<Record<string, string>>({});
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [memory, setMemory] = useState<RingMemoryItem[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [showContactForm, setShowContactForm] = useState(false);
  const [contactDraft, setContactDraft] = useState({ name: '', email: '', role: '' });
  const [memoryDraft, setMemoryDraft] = useState({ kind: 'fact', key: '', value: '' });
  const [panelError, setPanelError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [disabled, setDisabled] = useState(false);
  const [netmon, setNetmon] = useState<{ text: string; ok: boolean } | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const active = state.run_id !== null && state.terminal === null && !state.interrupted;

  // Mount: config, runs, side-panel data. No polling timers anywhere.
  useEffect(() => {
    (async () => {
      try {
        const cfg = await getRingConfig();
        if (!cfg) {
          setDisabled(true);
          return;
        }
        const names: Record<string, string> = {};
        for (const a of cfg.agents ?? []) names[a.id] = a.name;
        setAgentNames(names);
        const [r, u, m, c] = await Promise.all([listRuns(50), listUndo(), listMemory(), listContacts()]);
        setRuns(r);
        setJournals(u);
        setMemory(m);
        setContacts(c);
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
        // storage unavailable; stay unselected
      }
      setSelectedId(handoff);
      if (handoff) window.location.hash = `#/ring/${handoff}`;
    };
    onHash();
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  // Attach to the selected run; detach when nothing is selected.
  useEffect(() => {
    setEditable(false);
    if (selectedId) void run.attach(selectedId);
    else run.reset();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedId]);

  // When a run ends (done or errored): refresh the runs list, undo list
  // and netmon (C3-28).
  useEffect(() => {
    if (!state.terminal) return;
    listRuns(50).then(setRuns).catch(() => {});
    listUndo().then(setJournals).catch(() => {});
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

  // G8: Alt+P toggles plan edit mode; Ctrl+. stops the run.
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

  const selectRun = useCallback((id: string) => {
    window.location.hash = `#/ring/${id}`;
    setSelectedId(id);
  }, []);

  const newRun = useCallback(() => {
    run.reset();
    setSelectedId(null);
    setEditable(false);
    setInstruction('');
    window.location.hash = '#/ring';
    inputRef.current?.focus();
  }, [run]);

  const handleSend = (e?: React.FormEvent) => {
    e?.preventDefault();
    const text = instruction.trim();
    if (!text || active || run.busy) return;
    setInstruction('');
    // Clear the old run's cards first so the new run never renders stale state.
    run.reset();
    setSelectedId(null);
    (async () => {
      try {
        const res = await startRun({ prompt: text, client: 'gui' });
        // selectRun alone: the [selectedId] effect attaches exactly once
        // (attaching here too would double-subscribe, C3-28).
        selectRun(res.run_id);
      } catch (err) {
        // One run at a time: a 409 attaches to the active run, not an error.
        if (err instanceof RingApiError && err.status === 409 && err.run_id) {
          selectRun(err.run_id);
        } else {
          run.reportError(err instanceof Error ? err.message : 'Could not start the run.');
        }
      }
    })();
  };

  const refreshPanels = useCallback(async () => {
    try {
      const [m, c] = await Promise.all([listMemory(), listContacts()]);
      setMemory(m);
      setContacts(c);
    } catch (err) {
      setPanelError(err instanceof Error ? err.message : 'Could not refresh memory and contacts.');
    }
  }, []);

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

  return (
    <div className="ring-workspace">
      <div className="ring-ws-runs">
        <button type="button" onClick={newRun} className="ring-btn ring-ws-new">
          New run…
        </button>
        <ul className="ring-ws-run-list" aria-label="Runs">
          {runs.map((r) => (
            <li key={r.run_id}>
              <button
                type="button"
                onClick={() => selectRun(r.run_id)}
                data-run-id={r.run_id}
                aria-current={r.run_id === state.run_id ? 'true' : undefined}
                className={r.run_id === state.run_id ? 'ring-ws-run ring-ws-run-active' : 'ring-ws-run'}
                aria-label={`${r.prompt}, ${statusWord(r.status)}`}
              >
                <span aria-hidden="true" className="ring-ws-run-glyph">
                  {statusGlyph(r.status)}
                </span>{' '}
                <span className="ring-ws-run-title">{r.prompt}</span>
              </button>
            </li>
          ))}
        </ul>
      </div>

      <div className="ring-ws-centre">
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
        {state.run_id ? (
          <>
            <div className="ring-ws-run-head">
              Run {state.run_id} · {statusWord(status)}
              {duration}
            </div>
            {state.prompt && (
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
                collapsed={false}
                run_id={state.run_id}
                canEdit={active}
                onEditableChange={setEditable}
              />
            )}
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
                onDiscard={() => newRun()}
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
          </>
        ) : (
          <div className="ring-ws-empty">Select a run, or ask Ring to do something below.</div>
        )}
        <form onSubmit={handleSend} className="ring-input-row">
          <input
            aria-label="Ask Ring"
            ref={inputRef}
            value={instruction}
            onChange={(e) => setInstruction(e.target.value)}
            disabled={active}
            placeholder={active ? 'Ring is working…' : 'Ask Ring…'}
          />
          <button type="submit" disabled={active || run.busy || !instruction.trim()} className="ring-btn ring-btn-primary">
            Send
          </button>
        </form>
      </div>

      <div className="ring-ws-side">
        <DelegationTree
          delegations={state.delegations}
          agent_names={agentNames}
          progress_by_agent={state.progress_by_agent}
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
        <div className="ring-card ring-side-block" aria-label="Memory">
          <div className="ring-card-title">MEMORY</div>
          {panelError && (
            <div role="alert" className="ring-error">
              {panelError}
            </div>
          )}
          {memory.map((m) => (
            <div key={m.id} className="ring-mem-row">
              <span>
                {m.key} = {m.value}
              </span>
              <button
                type="button"
                onClick={() => {
                  if (!window.confirm(`Delete memory "${m.key}"? This cannot be undone.`)) return;
                  void deleteMemory(m.id).then(refreshPanels).catch((err: unknown) => setPanelError(err instanceof Error ? err.message : 'Could not delete the memory.'));
                }}
                aria-label={`Delete memory ${m.key}`}
                className="ring-btn"
              >
                ×
              </button>
            </div>
          ))}
          <div className="ring-side-form">
            <input type="text" value={memoryDraft.kind} onChange={(e) => setMemoryDraft({ ...memoryDraft, kind: e.target.value })} aria-label="Memory kind" placeholder="kind" />
            <input type="text" value={memoryDraft.key} onChange={(e) => setMemoryDraft({ ...memoryDraft, key: e.target.value })} aria-label="Memory key" placeholder="key" />
            <input type="text" value={memoryDraft.value} onChange={(e) => setMemoryDraft({ ...memoryDraft, value: e.target.value })} aria-label="Memory value" placeholder="value" />
            <button type="button" onClick={() => void addMemoryItem()} disabled={!memoryDraft.key.trim() || !memoryDraft.value.trim()} className="ring-btn">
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
                  void deleteContact(c.id).then(refreshPanels).catch((err: unknown) => setPanelError(err instanceof Error ? err.message : 'Could not delete the contact.'));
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
              <input type="text" value={contactDraft.name} onChange={(e) => setContactDraft({ ...contactDraft, name: e.target.value })} aria-label="Contact name" placeholder="name" />
              <input type="text" value={contactDraft.email} onChange={(e) => setContactDraft({ ...contactDraft, email: e.target.value })} aria-label="Contact address" placeholder="address" />
              <input type="text" value={contactDraft.role} onChange={(e) => setContactDraft({ ...contactDraft, role: e.target.value })} aria-label="Contact role (optional)" placeholder="role (optional)" />
              <button type="button" onClick={() => void addContactItem()} disabled={!contactDraft.name.trim() || !contactDraft.email.trim()} className="ring-btn ring-btn-primary">
                Add
              </button>{' '}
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
      </div>
    </div>
  );
}
