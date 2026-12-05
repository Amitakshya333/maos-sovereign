// Result card: artifacts with Open, undo list with countdown + Cancel
// send for queued email, partial and interrupted variants.
import { useEffect, useState } from 'react';
import { downloadArtifact } from '../api/client';
import type { DonePayload, RingArtifact, UndoAvailablePayload } from './ringTypes';
import type { UndoOutcome } from './useRingRun';

function secsLeft(expires_at: string): number {
  return Math.max(0, Math.ceil((Date.parse(expires_at) - Date.now()) / 1000));
}

function UndoRow({
  journal,
  outcome,
  busy,
  onUndo,
}: {
  journal: UndoAvailablePayload;
  outcome?: UndoOutcome;
  busy: boolean;
  onUndo: (journal_id: string) => void;
}) {
  const isEmail = journal.kind === 'email';
  const [left, setLeft] = useState(() => secsLeft(journal.expires_at));
  useEffect(() => {
    if (!isEmail || outcome) return;
    const t = setInterval(() => setLeft(secsLeft(journal.expires_at)), 500);
    return () => clearInterval(t);
  }, [isEmail, journal.expires_at, outcome]);

  if (outcome) {
    const failed = outcome.result.failed ?? [];
    return (
      <div className="ring-undo-row">
        <span>
          {journal.label} — Undone: {outcome.result.undone} moved back
        </span>
        {failed.map((f) => (
          <div key={f.idx} role="alert" className="ring-violation">
            op {f.idx}: {f.reason}
          </div>
        ))}
      </div>
    );
  }
  if (isEmail && left > 0) {
    return (
      <div className="ring-undo-row ring-countdown">
        <span>
          Sending in {left} s… {journal.label}
        </span>
        <button type="button" disabled={busy} onClick={() => onUndo(journal.journal_id)} className="ring-btn">
          Cancel send
        </button>
      </div>
    );
  }
  if (isEmail) {
    return (
      <div className="ring-undo-row">
        <span>{journal.label}</span>
        <span className="ring-muted">send window passed</span>
      </div>
    );
  }
  return (
    <div className="ring-undo-row">
      <span>{journal.label}</span>
      <button type="button" disabled={busy} onClick={() => onUndo(journal.journal_id)} className="ring-btn">
        Undo
      </button>
    </div>
  );
}

export function DoneCard({
  done,
  run_status,
  artifacts,
  journals,
  undoOutcomes,
  busy,
  netmon,
  onUndo,
  onResume,
  onDiscard,
  onTryAgain,
}: {
  done: DonePayload | null;
  run_status: string;
  artifacts: RingArtifact[];
  journals: UndoAvailablePayload[];
  undoOutcomes: UndoOutcome[];
  busy: boolean;
  netmon: { text: string; ok: boolean } | null;
  onUndo: (journal_id: string) => void;
  onResume: () => void;
  onDiscard: () => void;
  onTryAgain: () => void;
}) {
  const [artError, setArtError] = useState<string | null>(null);
  const [artBusy, setArtBusy] = useState<string | null>(null);

  if (run_status === 'interrupted' && !done) {
    return (
      <div className="ring-card" aria-label="Run interrupted">
        <div className="ring-card-title">INTERRUPTED</div>
        <div>The app stopped while this run was working. Nothing was lost.</div>
        <div className="ring-approval-btns">
          <button type="button" onClick={onDiscard} className="ring-btn">
            Discard
          </button>
          <button type="button" onClick={onResume} className="ring-btn ring-btn-primary">
            Resume
          </button>
        </div>
      </div>
    );
  }
  if (!done) return null;

  const partial = done.status === 'partial' || done.status === 'cancelled';
  const failed = done.status === 'failed';

  const openArtifact = async (a: RingArtifact) => {
    if (artBusy) return;
    setArtBusy(a.id);
    setArtError(null);
    try {
      const filename = a.path.split('/').pop() || a.path;
      await downloadArtifact(a.id, filename);
    } catch (err) {
      setArtError(err instanceof Error ? err.message : 'The artifact could not be downloaded.');
    } finally {
      setArtBusy(null);
    }
  };

  return (
    <div className="ring-card" aria-label={failed ? 'Run failed' : partial ? 'Run stopped early' : 'Run result'}>
      <div className="ring-card-title">RESULT</div>
      <div className="ring-result">{done.summary}</div>
      {partial &&
        done.remaining.map((r, i) => (
          <div key={i} className="ring-remaining">
            · {r}
          </div>
        ))}
      {failed &&
        done.remaining.map((r, i) => (
          <div key={i} role="alert" className="ring-violation">
            {r}
          </div>
        ))}

      {artifacts.map((a) => (
        <div key={a.id} className="ring-artifact-row">
          <span>
            {(a.path.split('/').pop() || a.path)} · sha256 {a.sha256.slice(0, 8)}…
          </span>
          <button
            type="button"
            disabled={artBusy === a.id}
            onClick={() => void openArtifact(a)}
            className="ring-btn"
          >
            {artBusy === a.id ? 'Opening…' : 'Open'}
          </button>
        </div>
      ))}
      {artError && (
        <div role="alert" className="ring-violation">
          {artError}
        </div>
      )}

      {journals.length > 0 && (
        <div className="ring-undo">
          <div className="ring-card-title">UNDO</div>
          {journals.map((j) => (
            <UndoRow
              key={j.journal_id}
              journal={j}
              outcome={undoOutcomes.find((o) => o.journal_id === j.journal_id)}
              busy={busy}
              onUndo={onUndo}
            />
          ))}
        </div>
      )}

      {netmon !== null && <div className={netmon.ok ? 'ring-muted' : 'ring-violation'}>{netmon.text}</div>}

      {partial && (
        <div className="ring-approval-btns">
          <button type="button" onClick={onTryAgain} className="ring-btn ring-btn-primary">
            Try again
          </button>
        </div>
      )}
    </div>
  );
}
