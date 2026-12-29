// P1.3 Right Context Panel: replaces Agents / Memory / Telemetry tabs.
// Renders ONLY non-empty sections in exact P1.3 order. Never shows an empty "nothing" box.
import React from 'react';
import { StatusDot } from '../components/kit';
import { CoworkerAvatar } from './CoworkerAvatar';
import type { CoworkerProfile } from './coworkerHelpers';
import type { RingViewState } from './ringReducer';
import type {
  JournalSummary,
  MemoryChangedPayload,
  RingArtifact,
  RingContact,
  RoutineRow,
  ThreadFileItem,
} from './ringTypes';
import type { UndoOutcome } from './useRingRun';

export interface ContextPanelProps {
  coworker: CoworkerProfile | null;
  agentNames: Record<string, string>;
  state: RingViewState;
  journals: JournalSummary[];
  undoOutcomes: UndoOutcome[];
  routines: RoutineRow[];
  contacts: RingContact[];
  previewingVpath?: string;
  onPreviewFile: (item: { name: string; id?: string; vpath?: string }) => void;
  onDownloadArtifact: (id: string, name: string) => void;
  onRevealPath: (path: string) => void;
  onUndoMemory: (journalId: string) => void;
  onUndoJournal: (journalId: string) => void;
  onToggleRoutine: (routine: RoutineRow) => void;
  onJumpToApproval: () => void;
}

export const ContextPanel: React.FC<ContextPanelProps> = ({
  coworker,
  agentNames,
  state,
  journals,
  undoOutcomes,
  routines,
  previewingVpath,
  onPreviewFile,
  onDownloadArtifact,
  onRevealPath,
  onUndoMemory,
  onUndoJournal,
  onToggleRoutine,
  onJumpToApproval,
}) => {
  // 1. Pulled-in coworkers from delegations
  const pulledIn: Array<{ id: string; name: string; status: string }> = [];
  const seenBots = new Set<string>();
  for (const d of state.delegations) {
    if (d.bot_id && !seenBots.has(d.bot_id)) {
      seenBots.add(d.bot_id);
      pulledIn.push({
        id: d.bot_id,
        name: agentNames[d.bot_id] ?? d.bot_id,
        status: d.status,
      });
    }
  }

  // 2. Files in this conversation (thread_files + artifacts)
  const files: Array<{
    key: string;
    name: string;
    role: string;
    vpath: string;
    artifact?: RingArtifact;
  }> = [];
  const seenPaths = new Set<string>();
  for (const tf of state.thread_files as ThreadFileItem[]) {
    if (!seenPaths.has(tf.vpath)) {
      seenPaths.add(tf.vpath);
      files.push({
        key: tf.doc_handle || tf.vpath,
        name: tf.name,
        role: tf.role,
        vpath: tf.vpath,
      });
    }
  }
  for (const art of state.artifacts) {
    const name = art.path.split(/[\\/]/).pop() || art.path;
    if (!seenPaths.has(art.path)) {
      seenPaths.add(art.path);
      files.push({
        key: art.id,
        name,
        role: 'produced',
        vpath: art.path,
        artifact: art,
      });
    }
  }

  // 3. Learned here (memory_changed in this thread)
  const learned: MemoryChangedPayload[] = state.memory_changes.filter((m) => m.op !== 'undo');

  // 4. Waiting for you (pending approval or pending cards)
  const pendingCards = state.cards.filter((c) => c.status === 'pending');
  const hasWaiting = Boolean(state.pending_approval) || pendingCards.length > 0;

  // 5. Routines from this thread
  const threadRoutines = routines.filter(
    (r) => !state.thread_id || r.thread_id === state.thread_id,
  );

  // 6. Can undo (only if an active undoable journal exists for this run/thread)
  const activeRunUndoIds = new Set(state.undo_available.map((u) => u.journal_id));
  const undoRows =
    state.undo_available.length > 0
      ? state.undo_available.map((u) => ({ journal_id: u.journal_id, label: u.label, kind: u.kind }))
      : journals
          .filter((j) => state.run_id && j.run_id === state.run_id)
          .map((j) => ({ journal_id: j.journal_id, label: j.label, kind: j.kind }));
  const visibleUndo = undoRows.filter(
    (u) => activeRunUndoIds.has(u.journal_id) || !undoOutcomes.some((o) => o.journal_id === u.journal_id),
  );

  const hasAnySection =
    Boolean(coworker) ||
    files.length > 0 ||
    learned.length > 0 ||
    hasWaiting ||
    threadRoutines.length > 0 ||
    visibleUndo.length > 0;

  if (!hasAnySection) return null;

  return (
    <aside className="cw-context-panel" aria-label="Conversation context">
      {coworker && (
        <section className="cw-ctx-card">
          <div className="cw-ctx-title">Working on this</div>
          <div className="cw-ctx-coworker">
            <CoworkerAvatar
              name={coworker.name}
              initials={coworker.avatar}
              color={coworker.avatarColor}
              glyph={coworker.avatarGlyph}
              size={28}
              working={state.run_id !== null && state.terminal === null && !state.interrupted}
            />
            <div className="cw-ctx-coworker-info">
              <div className="cw-ctx-coworker-name">{coworker.name}</div>
              <div className="cw-ctx-coworker-role">{coworker.role}</div>
            </div>
          </div>
          {coworker.skills.length > 0 && (
            <div className="cw-skill-chips">
              {coworker.skills.map((sk) => (
                <span key={sk} className="cw-skill-chip">
                  {sk}
                </span>
              ))}
            </div>
          )}
          {pulledIn.length > 0 && (
            <div className="cw-pulled-in">
              <div className="cw-ctx-sub">Pulled in</div>
              <div className="cw-pulled-list">
                {pulledIn.map((p) => (
                  <span key={p.id} className="cw-pulled-chip">
                    <StatusDot
                      tone={p.status === 'started' ? 'ok' : p.status === 'failed' ? 'bad' : 'muted'}
                      pulse={p.status === 'started'}
                    />
                    <span>{p.name}</span>
                  </span>
                ))}
              </div>
            </div>
          )}
        </section>
      )}

      {files.length > 0 && (
        <section className="cw-ctx-card">
          <div className="cw-ctx-title">Files in this conversation</div>
          <ul className="cw-ctx-file-list">
            {files.map((f) => (
              <li key={f.key} className="cw-ctx-file-row">
                <div className="cw-ctx-file-meta">
                  <span className="cw-ctx-file-name" title={f.vpath}>
                    {f.name}
                  </span>
                  <span className="cw-ctx-file-role">{f.role}</span>
                </div>
                <div className="cw-ctx-file-actions">
                  <button
                    type="button"
                    className={`cw-mini-btn${previewingVpath && previewingVpath === f.vpath ? ' active' : ''}`}
                    aria-pressed={Boolean(previewingVpath && previewingVpath === f.vpath)}
                    onClick={() =>
                      onPreviewFile({
                        name: f.name,
                        id: f.artifact?.id,
                        vpath: f.vpath,
                      })
                    }
                  >
                    Preview
                  </button>
                  {f.artifact && (
                    <button
                      type="button"
                      className="cw-mini-btn"
                      onClick={() => onDownloadArtifact(f.artifact!.id, f.name)}
                    >
                      Open
                    </button>
                  )}
                  <button
                    type="button"
                    className="cw-mini-btn"
                    title={`Copy / reveal ${f.vpath}`}
                    onClick={() => onRevealPath(f.vpath)}
                  >
                    Reveal
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      {learned.length > 0 && (
        <section className="cw-ctx-card">
          <div className="cw-ctx-title">Learned here</div>
          <ul className="cw-ctx-simple-list">
            {learned.map((m) => (
              <li key={m.journal_id} className="cw-ctx-learned-row">
                <span>{m.line}</span>
                <button
                  type="button"
                  className="cw-mini-btn"
                  onClick={() => onUndoMemory(m.journal_id)}
                >
                  Undo
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {hasWaiting && (
        <section className="cw-ctx-card cw-ctx-waiting">
          <div className="cw-ctx-title">Waiting for you</div>
          {state.pending_approval && (
            <div className="cw-ctx-wait-item">
              <span>{state.pending_approval.summary}</span>
              <button type="button" className="cw-mini-btn" onClick={onJumpToApproval}>
                Review
              </button>
            </div>
          )}
          {pendingCards.map((c) => (
            <div key={c.card_id} className="cw-ctx-wait-item">
              <span>{c.title}</span>
              <button type="button" className="cw-mini-btn" onClick={onJumpToApproval}>
                Review
              </button>
            </div>
          ))}
        </section>
      )}

      {threadRoutines.length > 0 && (
        <section className="cw-ctx-card">
          <div className="cw-ctx-title">Routines</div>
          <ul className="cw-ctx-simple-list">
            {threadRoutines.map((r) => (
              <li key={r.id} className="cw-ctx-routine-row">
                <span>{r.title_sentence}</span>
                <button
                  type="button"
                  role="switch"
                  aria-checked={r.enabled}
                  className={`cw-switch ${r.enabled ? 'on' : ''}`}
                  onClick={() => onToggleRoutine(r)}
                >
                  {r.enabled ? 'On' : 'Off'}
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {visibleUndo.length > 0 && (
        <section className="cw-ctx-card">
          <div className="cw-ctx-title">Can undo</div>
          <ul className="cw-ctx-simple-list">
            {visibleUndo.map((u) => {
              const outcome = undoOutcomes.find((o) => o.journal_id === u.journal_id);
              return (
                <li key={u.journal_id} className="cw-ctx-undo-row">
                  <span>{u.label}</span>
                  {outcome ? (
                    <span className="ring-muted">Undone ({outcome.result.undone})</span>
                  ) : (
                    <button
                      type="button"
                      className="cw-mini-btn"
                      onClick={() => onUndoJournal(u.journal_id)}
                    >
                      Undo
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </section>
      )}
    </aside>
  );
};
