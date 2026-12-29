// Result card: Markdown + GFM table summary, inline text/CSV artifact Preview,
// undo list with countdown + Cancel send, missing-contact inline quick-add, and retry.
import { useEffect, useState } from 'react';
import { downloadArtifact } from '../api/client';
import { Card } from '../components/kit';
import { MarkdownText } from '../components/MarkdownText';
import { addContact, fetchArtifactTextPreview } from './ringClient';
import type {
  DonePayload,
  MissingInputPayload,
  RingArtifact,
  TokenUsage,
  UndoAvailablePayload,
} from './ringTypes';
import type { UndoOutcome } from './useRingRun';

const TEXT_PREVIEW_EXTS = new Set(['csv', 'json', 'txt', 'md', 'log']);

function extOf(path: string): string {
  const file = path.split(/[\\/]/).pop() || '';
  const dot = file.lastIndexOf('.');
  return dot >= 0 ? file.slice(dot + 1).toLowerCase() : '';
}

function csvToMarkdownTable(raw: string, maxRows = 15): string {
  const lines = raw.replace(/\r\n?/g, '\n').split('\n').filter((l) => l.trim().length > 0);
  if (lines.length === 0) return '(empty csv)';
  const rows = lines.slice(0, maxRows + 1).map((l) => l.split(',').map((c) => c.trim().replace(/\|/g, '\\|')));
  const header = rows[0];
  const sep = header.map(() => '---');
  const body = rows.slice(1);
  const md = [
    `| ${header.join(' | ')} |`,
    `| ${sep.join(' | ')} |`,
    ...body.map((r) => `| ${header.map((_, i) => r[i] ?? '').join(' | ')} |`),
  ];
  if (lines.length > maxRows + 1) {
    md.push('', `*Showing first ${maxRows} of ${lines.length - 1} rows.*`);
  }
  return md.join('\n');
}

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
        <button
          type="button"
          className="ring-btn"
          onClick={() => {
            window.location.hash = '#/mail';
          }}
        >
          View in Mail
        </button>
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
  usage,
  missingInput,
  allowedDomains = [],
  onUndo,
  onResume,
  onDiscard,
  onTryAgain,
  onContactAddedRetry,
}: {
  done: DonePayload | null;
  run_status: string;
  artifacts: RingArtifact[];
  journals: UndoAvailablePayload[];
  undoOutcomes: UndoOutcome[];
  busy: boolean;
  netmon: { text: string; ok: boolean } | null;
  usage?: TokenUsage | null;
  missingInput?: MissingInputPayload | null;
  allowedDomains?: string[];
  onUndo: (journal_id: string) => void;
  onResume: () => void;
  onDiscard: () => void;
  onTryAgain: () => void;
  onContactAddedRetry?: () => void;
}) {
  const [artError, setArtError] = useState<string | null>(null);
  const [artBusy, setArtBusy] = useState<string | null>(null);
  const [previews, setPreviews] = useState<Record<string, { text: string; truncated: boolean; ext: string }>>({});
  const [openPreviews, setOpenPreviews] = useState<Record<string, boolean>>({});
  const [previewBusy, setPreviewBusy] = useState<string | null>(null);

  const missingContact =
    missingInput?.kind === 'contact'
      ? missingInput
      : done?.missing_contact?.kind === 'contact'
        ? done.missing_contact
        : null;

  const [contactName, setContactName] = useState(missingContact?.query ?? '');
  const [contactEmail, setContactEmail] = useState('');
  const [contactRole, setContactRole] = useState('');
  const [contactBusy, setContactBusy] = useState(false);
  const [contactError, setContactError] = useState<string | null>(null);

  useEffect(() => {
    if (missingContact?.query) {
      setContactName(missingContact.query);
    }
  }, [missingContact?.query]);

  if (run_status === 'interrupted' && !done) {
    return (
      <div aria-label="Run interrupted">
        <Card className="cw-desk-card" header={<span>INTERRUPTED</span>}>
          <div className="cw-desk-card-body">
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
        </Card>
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
      const filename = a.path.split(/[\\/]/).pop() || a.path;
      await downloadArtifact(a.id, filename);
    } catch (err) {
      setArtError(err instanceof Error ? err.message : 'The artifact could not be downloaded.');
    } finally {
      setArtBusy(null);
    }
  };

  const togglePreview = async (a: RingArtifact) => {
    if (openPreviews[a.id]) {
      setOpenPreviews((p) => ({ ...p, [a.id]: false }));
      return;
    }
    if (previews[a.id]) {
      setOpenPreviews((p) => ({ ...p, [a.id]: true }));
      return;
    }
    setPreviewBusy(a.id);
    setArtError(null);
    try {
      const ext = extOf(a.path);
      const res = await fetchArtifactTextPreview(a.id, 12000);
      setPreviews((p) => ({ ...p, [a.id]: { ...res, ext } }));
      setOpenPreviews((p) => ({ ...p, [a.id]: true }));
    } catch (err) {
      setArtError(err instanceof Error ? err.message : 'Preview could not be loaded.');
    } finally {
      setPreviewBusy(null);
    }
  };

  const handleAddContactAndRetry = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!contactName.trim() || !contactEmail.trim() || contactBusy) return;
    setContactBusy(true);
    setContactError(null);
    try {
      await addContact(contactName.trim(), contactEmail.trim(), contactRole.trim());
      if (onContactAddedRetry) onContactAddedRetry();
      else onTryAgain();
    } catch (err) {
      setContactError(err instanceof Error ? err.message : 'Could not save contact.');
    } finally {
      setContactBusy(false);
    }
  };

  const effectiveUsage = usage ?? done.usage;
  const domainHint =
    missingContact?.allowed_domains?.length
      ? missingContact.allowed_domains.join(', ')
      : allowedDomains.join(', ');

  return (
    <div aria-label={failed ? 'Run failed' : partial ? 'Run stopped early' : 'Run result'}>
      <Card className="cw-desk-card" header={<span>RESULT</span>}>
        <div className="cw-desk-card-body">
      <div className="ring-result">
        <MarkdownText text={done.summary} />
      </div>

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

      {missingContact && (
        <form className="ring-missing-contact" onSubmit={(e) => void handleAddContactAndRetry(e)}>
          <div className="ring-card-title">ADD MISSING CONTACT · “{missingContact.query}”</div>
          {domainHint && (
            <div className="ring-muted">Allowed domains: {domainHint}</div>
          )}
          <div className="ring-missing-contact-fields">
            <input
              type="text"
              value={contactName}
              onChange={(e) => setContactName(e.target.value)}
              placeholder="Contact name"
              aria-label="Missing contact name"
            />
            <input
              type="email"
              value={contactEmail}
              onChange={(e) => setContactEmail(e.target.value)}
              placeholder={domainHint ? `name@${domainHint.split(',')[0].trim()}` : 'Email address'}
              aria-label="Missing contact email"
            />
            <input
              type="text"
              value={contactRole}
              onChange={(e) => setContactRole(e.target.value)}
              placeholder="Role (optional)"
              aria-label="Missing contact role"
            />
          </div>
          {contactError && (
            <div role="alert" className="ring-violation">
              {contactError}
            </div>
          )}
          <div className="ring-approval-btns">
            <button
              type="submit"
              disabled={contactBusy || !contactName.trim() || !contactEmail.trim()}
              className="ring-btn ring-btn-primary"
            >
              {contactBusy ? 'Saving…' : '+ Add Contact & Retry'}
            </button>
          </div>
        </form>
      )}

      {artifacts.map((a) => {
        const filename = a.path.split(/[\\/]/).pop() || a.path;
        const ext = extOf(a.path);
        const canTextPreview = TEXT_PREVIEW_EXTS.has(ext);
        const preview = previews[a.id];
        const isOpen = !!openPreviews[a.id];

        return (
          <div key={a.id} className="ring-artifact-block">
            <div className="ring-artifact-row">
              <span>
                <span className="font-mono">{filename}</span>{' '}
                <span className="ring-muted">· {a.kind} · sha256 {a.sha256.slice(0, 8)}…</span>
              </span>
              <span className="ring-artifact-actions">
                {canTextPreview ? (
                  <button
                    type="button"
                    disabled={previewBusy === a.id}
                    onClick={() => void togglePreview(a)}
                    className="ring-btn"
                  >
                    {previewBusy === a.id ? 'Loading…' : isOpen ? 'Hide preview' : 'Preview'}
                  </button>
                ) : (
                  <button
                    type="button"
                    onClick={() => setOpenPreviews((p) => ({ ...p, [a.id]: !p[a.id] }))}
                    className="ring-btn"
                  >
                    {isOpen ? 'Hide info' : 'Info'}
                  </button>
                )}
                <button
                  type="button"
                  disabled={artBusy === a.id}
                  onClick={() => void openArtifact(a)}
                  className="ring-btn"
                >
                  {artBusy === a.id ? 'Opening…' : 'Open'}
                </button>
              </span>
            </div>
            {isOpen && canTextPreview && preview && (
              <div className="ring-artifact-preview">
                {preview.ext === 'csv' ? (
                  <MarkdownText text={csvToMarkdownTable(preview.text)} />
                ) : preview.ext === 'md' ? (
                  <MarkdownText text={preview.text} />
                ) : (
                  <pre className="code-block">{preview.text}</pre>
                )}
                {preview.truncated && (
                  <div className="ring-muted">Preview truncated; click Open for full file.</div>
                )}
              </div>
            )}
            {isOpen && !canTextPreview && (
              <div className="ring-artifact-preview ring-muted">
                <div>Path: <span className="font-mono">{a.path}</span></div>
                <div>Type: {a.kind} · SHA-256: <span className="font-mono">{a.sha256}</span></div>
              </div>
            )}
          </div>
        );
      })}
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

      <div className="ring-done-meta">
        {netmon !== null && <span className={netmon.ok ? 'ring-muted' : 'ring-violation'}>{netmon.text}</span>}
        {effectiveUsage && (
          <span className="ring-muted tabular">
            {effectiveUsage.prompt_tokens} in / {effectiveUsage.completion_tokens} out tokens
          </span>
        )}
        {done.model_used && <span className="ring-muted">{done.model_used}</span>}
      </div>

      {(partial || failed) && !missingContact && (
        <div className="ring-approval-btns">
          <button type="button" onClick={onTryAgain} className="ring-btn ring-btn-primary">
            Try again
          </button>
        </div>
      )}
        </div>
      </Card>
    </div>
  );
}
