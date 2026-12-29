// Approval dialog. Switches on preview.kind: file_ops, email, memory,
// undo, step. Focus trap; Esc moves focus to Deny (never denies/hides).
import { useEffect, useMemo, useRef, useState } from 'react';
import type {
  ApprovalRequiredPayload,
  EmailPreview,
  FileOpPreview,
  FileOpsPreview,
  Taint,
} from './ringTypes';
import { Card, StatusDot } from '../components/kit';
import { AlertCircleIcon, CheckIcon, CloseIcon, PaperclipIcon } from '../components/icons';
import { addContact } from './ringClient';
import './mail.css';

function baseName(vpath: string): string {
  const i = vpath.lastIndexOf('/');
  return i >= 0 ? vpath.slice(i + 1) : vpath;
}

function dirName(vpath: string): string {
  const i = vpath.lastIndexOf('/');
  return i >= 0 ? vpath.slice(0, i + 1) : vpath;
}

function TaintBanner({ taint }: { taint: Taint[] }) {
  const [open, setOpen] = useState(false);
  const content = taint.filter((t) => t.level === 'content');
  if (content.length === 0) return null;
  return (
    <div className="ring-taint">
      <button type="button" onClick={() => setOpen((v) => !v)} aria-expanded={open} className="ring-link-btn">
        This run read untrusted content: {content.length} source{content.length === 1 ? '' : 's'}
      </button>
      {open && (
        <ul className="ring-taint-list">
          {content.map((t, i) => (
            <li key={i}>
              {t.source}: {t.ref}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function FileOpsDiff({
  preview,
  excluded,
  onToggle,
}: {
  preview: FileOpsPreview;
  excluded: Set<number>;
  onToggle: (idx: number) => void;
}) {
  const groups = useMemo(() => {
    const mkdirs: FileOpPreview[] = [];
    const byDir = new Map<string, FileOpPreview[]>();
    for (const op of preview.ops) {
      if (op.op === 'mkdir') {
        mkdirs.push(op);
        continue;
      }
      const dir = dirName(op.to);
      const list = byDir.get(dir) ?? [];
      list.push(op);
      byDir.set(dir, list);
    }
    return { mkdirs, byDir: [...byDir.entries()] };
  }, [preview]);

  return (
    <div className="ring-diff">
      {groups.mkdirs.length > 0 && (
        <div className="ring-diff-newdirs">
          <div className="ring-diff-group-title">New folders</div>
          {groups.mkdirs.map((op) => (
            <span key={op.idx} className="ring-diff-mkdir">
              + {baseName(op.to)}/
            </span>
          ))}
        </div>
      )}
      {groups.byDir.map(([dir, ops]) => (
        <div key={dir} className="ring-diff-group">
          <div className="ring-diff-group-title">
            {dir} ({ops.length})
          </div>
          {ops.map((op) => {
            const fromName = op.from ? baseName(op.from) : '';
            const toName = baseName(op.to);
            const renamed = op.conflict === 'renamed' || (fromName !== toName && op.op === 'move');
            const label = op.from ? `Move ${fromName} to ${dir}` : `${op.op} ${toName}`;
            return (
              <label key={op.idx} className="ring-diff-row">
                <input
                  type="checkbox"
                  checked={!excluded.has(op.idx)}
                  onChange={() => onToggle(op.idx)}
                  aria-label={label}
                />
                <span>{fromName || op.op}</span>
                {renamed && (
                  <span className="ring-inline-note">
                    {toName}
                    <AlertCircleIcon size={13} />
                  </span>
                )}
              </label>
            );
          })}
        </div>
      ))}
      {preview.truncated && (
        <div className="ring-muted">More ops exist; counts above are authoritative.</div>
      )}
    </div>
  );
}

function EmailPreviewView({
  preview,
  subject,
  body,
  onSubject,
  onBody,
}: {
  preview: EmailPreview;
  subject: string;
  body: string;
  onSubject: (v: string) => void;
  onBody: (v: string) => void;
}) {
  return (
    <div className="ring-email">
      <div className="ring-email-row ring-email-from">
        <span className="ring-email-label">From</span> {preview.from}
      </div>
      <div className="ring-email-row">
        <span className="ring-email-label">To</span> {preview.to.join(', ')}
      </div>
      {preview.cc.length > 0 && (
        <div className="ring-email-row">
          <span className="ring-email-label">Cc</span> {preview.cc.join(', ')}
        </div>
      )}
      <label className="ring-email-row">
        <span className="ring-email-label">Subj</span>
        <input type="text" value={subject} onChange={(e) => onSubject(e.target.value)} aria-label="Email subject" />
      </label>
      <label className="ring-email-body-label" htmlFor="ring-email-body">
        Body
      </label>
      <textarea
        id="ring-email-body"
        value={body}
        onChange={(e) => onBody(e.target.value)}
        rows={6}
        aria-label="Email body"
      />
      {preview.attachments.map((a) => (
        <div key={a.sha256} className="ring-muted">
          <PaperclipIcon size={13} className="ring-ic" />
          {a.name} · {(a.size / 1024).toFixed(1)} KB · sha256 {a.sha256.slice(0, 8)}…
        </div>
      ))}
      {preview.policy.ok && preview.verifier.ok && (
        <div className="ring-ok-line">
          <CheckIcon size={13} className="ring-ic" /> recipients allowed
          <CheckIcon size={13} className="ring-ic ring-ic-gap" /> numbers verified
        </div>
      )}
      {!preview.policy.ok &&
        preview.policy.violations.map((v, i) => (
          <div key={i} role="alert" className="ring-violation">
            <CloseIcon size={13} className="ring-ic" /> {v}
          </div>
        ))}
      {preview.verifier.unsupported.map((u, i) => (
        <div key={i} role="alert" className="ring-violation">
          <CloseIcon size={13} className="ring-ic" /> unsupported number “{u.text}”: {u.reason}
        </div>
      ))}
      <div className="ring-muted">Sends after {preview.send_delay_secs} s. You can cancel in that time.</div>
    </div>
  );
}

/** Send gating for email approvals (C3-15): blocked for any policy/verifier
 * failure, except when the ONLY policy violation is `unsupported_numbers`
 * and the user has edited subject or body (the daemon re-verifies the edit). */
export function emailSendBlocked(
  email: EmailPreview | null,
  subject: string,
  body: string,
): boolean {
  if (!email) return false;
  if (email.policy.ok && email.verifier.unsupported.length === 0) return false;
  const onlyUnsupported =
    !email.policy.ok &&
    email.policy.violations.length > 0 &&
    email.policy.violations.every((v) => v === 'unsupported_numbers');
  const edited = subject !== email.subject || body !== email.body;
  return !(onlyUnsupported && edited);
}

export function selfCheckEmailSendGate(): { ok: boolean; diff: string } {
  const email = {
    kind: 'email',
    draft_id: 'd_selfcheck',
    from: 'ring@maos.local',
    to: ['priya.nair@maos.local'],
    cc: [],
    subject: 'Report 2026-13-45',
    body: 'Total 42',
    attachments: [],
    policy: { ok: false, violations: ['unsupported_numbers'] },
    verifier: { ok: false, unsupported: [{ text: '2026-13-45', reason: 'bad date' }] },
    redaction_findings: [],
    send_delay_secs: 10,
    editable: ['subject', 'body'],
  } as unknown as EmailPreview;
  const ok =
    emailSendBlocked(email, email.subject, email.body) === true &&
    emailSendBlocked(email, 'Report', email.body) === false &&
    emailSendBlocked(email, email.subject, 'Total 43') === false;
  return { ok, diff: ok ? '' : 'email send gate failed' };
}

/**
 * Routine approvals hold until `now + 24h` (`expires_at`) and then count as deny.
 * Interactive approvals have `expires_at: null` and NEVER auto-expire on a timer.
 */
export function isRoutineCardExpired(
  expiresAt: string | null | undefined,
  isRoutine: boolean,
  nowMs = Date.now(),
): boolean {
  if (!isRoutine || !expiresAt) return false;
  const expiresMs = Date.parse(expiresAt);
  return Number.isFinite(expiresMs) && expiresMs <= nowMs;
}

export function resolveCardLifecycleStatus(opts: {
  status?: string;
  isRoutine?: boolean;
  expiresAt?: string | null;
  runTerminal?: boolean;
  nowMs?: number;
}): 'pending' | 'inactive' | 'denied' | 'expired' | 'resolved' {
  const status = opts.status ?? 'pending';
  if (status === 'resolved' || status === 'denied' || status === 'inactive') {
    return status;
  }
  if (status === 'expired' || isRoutineCardExpired(opts.expiresAt, Boolean(opts.isRoutine), opts.nowMs)) {
    // CONTRACTS A8: Unattended routine card expires after 24h and counts as deny.
    return 'denied';
  }
  if (!opts.isRoutine && opts.runTerminal) {
    return 'inactive';
  }
  return 'pending';
}

export interface ApprovalButtonSpec {
  id: 'deny' | 'keep_draft' | 'edit' | 'allow_always' | 'allow' | 'send';
  label: string;
  disabled: boolean;
  role: 'primary' | 'secondary' | 'deny';
}

export function getApprovalButtonModel(opts: {
  previewReady: boolean;
  isEmail: boolean;
  isStrict: boolean;
  hasAlwaysHandler: boolean;
  notActive: boolean;
  busy?: boolean;
  sendBlocked?: boolean;
  allowLabel?: string;
}): ApprovalButtonSpec[] {
  if (!opts.previewReady) {
    return [{ id: 'deny', label: 'Deny', disabled: Boolean(opts.busy), role: 'deny' }];
  }
  if (opts.isEmail) {
    const out: ApprovalButtonSpec[] = [
      { id: 'keep_draft', label: 'Keep draft', disabled: Boolean(opts.busy), role: 'secondary' },
    ];
    if (!opts.notActive) {
      out.push({ id: 'edit', label: 'Edit', disabled: Boolean(opts.busy), role: 'secondary' });
    }
    out.push({
      id: 'send',
      label: 'Send',
      disabled: Boolean(opts.busy || opts.sendBlocked || opts.notActive),
      role: 'primary',
    });
    // Strict tier (email send) NEVER includes "Always" (PLAN.md P7 / CONTRACTS A8).
    return out;
  }
  const out: ApprovalButtonSpec[] = [
    {
      id: 'deny',
      label: opts.notActive ? 'Dismiss' : 'Deny',
      disabled: Boolean(opts.busy),
      role: 'deny',
    },
  ];
  if (!opts.isStrict && opts.hasAlwaysHandler && !opts.notActive) {
    out.push({
      id: 'allow_always',
      label: 'Always allow',
      disabled: Boolean(opts.busy || opts.sendBlocked),
      role: 'secondary',
    });
  }
  out.push({
    id: 'allow',
    label: opts.allowLabel ?? 'Allow',
    disabled: Boolean(opts.busy || opts.sendBlocked || opts.notActive),
    role: 'primary',
  });
  return out;
}

export function selfCheckCardLifecycle(): { ok: boolean; diff: string } {
  const t0 = Date.UTC(2026, 11, 8, 9, 0, 0);
  const exp24h = new Date(t0 + 24 * 3600 * 1000).toISOString();

  // (a) Unattended routine card holds until 24h then expires as deny
  const before24h = resolveCardLifecycleStatus({
    status: 'pending',
    isRoutine: true,
    expiresAt: exp24h,
    runTerminal: true,
    nowMs: t0 + 24 * 3600 * 1000 - 1000,
  });
  const at24h = resolveCardLifecycleStatus({
    status: 'pending',
    isRoutine: true,
    expiresAt: exp24h,
    runTerminal: true,
    nowMs: t0 + 24 * 3600 * 1000,
  });

  // (b) Interactive card never expires on clock, goes inactive when run ends/cancels
  const interactiveLater = resolveCardLifecycleStatus({
    status: 'pending',
    isRoutine: false,
    expiresAt: null,
    runTerminal: false,
    nowMs: t0 + 48 * 3600 * 1000,
  });
  const interactiveCancelled = resolveCardLifecycleStatus({
    status: 'pending',
    isRoutine: false,
    expiresAt: null,
    runTerminal: true,
    nowMs: t0 + 1000,
  });

  // (c) Strict email card: ONLY Send / Edit / Keep draft (never Always allow); loading shows Deny only
  const emailButtons = getApprovalButtonModel({
    previewReady: true,
    isEmail: true,
    isStrict: true,
    hasAlwaysHandler: true,
    notActive: false,
  });
  const emailLabels = emailButtons.map((b) => b.label);
  const loadingButtons = getApprovalButtonModel({
    previewReady: false,
    isEmail: true,
    isStrict: true,
    hasAlwaysHandler: true,
    notActive: false,
  });

  const ok =
    before24h === 'pending' &&
    at24h === 'denied' &&
    interactiveLater === 'pending' &&
    interactiveCancelled === 'inactive' &&
    emailLabels.join('|') === 'Keep draft|Edit|Send' &&
    !emailLabels.some((l) => /always/i.test(l)) &&
    loadingButtons.map((b) => b.label).join('|') === 'Deny';

  return {
    ok,
    diff: ok
      ? ''
      : `before24h=${before24h} at24h=${at24h} interactiveLater=${interactiveLater} interactiveCancelled=${interactiveCancelled} email=${emailLabels.join(',')} loading=${loadingButtons.map((b) => b.label).join(',')}`,
  };
}

export function ApprovalCard({
  approval,
  busy,
  onAllow,
  onAllowAlways,
  onDeny,
  inactive = false,
  isRoutine = Boolean(approval.is_routine),
  nowMsOverride,
}: {
  approval: ApprovalRequiredPayload;
  busy: boolean;
  onAllow: (edits?: { subject?: string; body?: string }, exclude_ops?: number[]) => void;
  onAllowAlways?: (edits?: { subject?: string; body?: string }, exclude_ops?: number[]) => void;
  onDeny: () => void;
  inactive?: boolean;
  isRoutine?: boolean;
  nowMsOverride?: number;
}) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const allowRef = useRef<HTMLButtonElement>(null);
  const denyRef = useRef<HTMLButtonElement>(null);
  const [excluded, setExcluded] = useState<Set<number>>(new Set());
  const email = approval.preview?.kind === 'email' ? approval.preview : null;
  const [subject, setSubject] = useState(email?.subject ?? '');
  const [body, setBody] = useState(email?.body ?? '');
  const [editingEmail, setEditingEmail] = useState(false);
  const [quickName, setQuickName] = useState('');
  const [quickEmail, setQuickEmail] = useState('');
  const [quickBusy, setQuickBusy] = useState(false);
  const [quickMsg, setQuickMsg] = useState<string | null>(null);
  const [tickNowMs, setTickNowMs] = useState(() => Date.now());
  const effectiveNowMs = nowMsOverride ?? tickNowMs;

  const previewReady = Boolean(approval.preview);
  const isEmail = approval.preview?.kind === 'email';
  const isStrict = isEmail || approval.tier === 'strict';
  // DESIGN.md D3 & CONTRACTS A8: Interactive approvals have expires_at: null and never auto-expire;
  // unattended routine cards hold for 24h before expiring as deny.
  const expired = isRoutineCardExpired(approval.expires_at, isRoutine, effectiveNowMs);
  const notActive = inactive || expired;
  const titleId = `ring-approval-title-${approval.id}`;

  useEffect(() => {
    if (typeof nowMsOverride === 'number') return;
    const t = setInterval(() => setTickNowMs(Date.now()), 1000);
    return () => clearInterval(t);
  }, [nowMsOverride]);

  useEffect(() => {
    setExcluded(new Set());
    setSubject(email?.subject ?? '');
    setBody(email?.body ?? '');
    // Only focus when user isn't actively typing in a text field (P1.5: cards never block typing).
    const activeEl = document.activeElement;
    const isTyping =
      activeEl instanceof HTMLTextAreaElement ||
      (activeEl instanceof HTMLInputElement && activeEl.type !== 'button' && activeEl.type !== 'submit');
    if (isTyping) return;
    const t = setTimeout(() => {
      (isEmail ? denyRef.current : allowRef.current)?.focus();
    }, 0);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [approval.id]);

  const toggleOp = (idx: number) => {
    setExcluded((prev) => {
      const n = new Set(prev);
      if (n.has(idx)) n.delete(idx);
      else n.add(idx);
      return n;
    });
  };

  const fileOps = approval.preview?.kind === 'file_ops' ? approval.preview : null;
  const includedMoves = fileOps
    ? fileOps.ops.filter((o) => o.op !== 'mkdir' && !excluded.has(o.idx)).length
    : 0;

  const sendBlocked = emailSendBlocked(email, subject, body);
  const needsContactQuickAdd =
    email != null &&
    (email.to.length === 0 ||
      email.policy.violations.some((v) => /contact|recipient|unknown/i.test(v)));

  const handleQuickAddContact = async () => {
    if (!quickName.trim() || !quickEmail.trim() || quickBusy) return;
    setQuickBusy(true);
    setQuickMsg(null);
    try {
      await addContact(quickName.trim(), quickEmail.trim(), '');
      setQuickMsg(`Added ${quickName.trim()} (${quickEmail.trim()}). Deny & Retry to use new contact.`);
      setQuickName('');
      setQuickEmail('');
    } catch (err) {
      setQuickMsg(err instanceof Error ? err.message : 'Failed to add contact.');
    } finally {
      setQuickBusy(false);
    }
  };

  const handleDeny = () => {
    if (busy) return;
    onDeny();
  };

  const handleAllow = () => {
    if (busy || sendBlocked || notActive) return;
    if (email) {
      const edits: { subject?: string; body?: string } = {};
      if (subject !== email.subject) edits.subject = subject;
      if (body !== email.body) edits.body = body;
      onAllow(Object.keys(edits).length ? edits : undefined, undefined);
    } else if (fileOps) {
      onAllow(undefined, [...excluded]);
    } else {
      onAllow(undefined, undefined);
    }
  };

  return (
    <div
      ref={dialogRef}
      role="region"
      aria-labelledby={titleId}
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          // Esc moves focus to Deny without discarding the card.
          e.preventDefault();
          e.stopPropagation();
          denyRef.current?.focus();
          return;
        }
        if (!isEmail && e.altKey && (e.key === 'a' || e.key === 'A')) {
          e.preventDefault();
          handleAllow();
          return;
        }
        if (!isEmail && e.altKey && (e.key === 'd' || e.key === 'D')) {
          e.preventDefault();
          handleDeny();
        }
      }}
    >
      <Card
        className={isEmail ? 'cw-desk-card ring-approval ring-approval-email' : 'cw-desk-card ring-approval'}
        header={
          <span id={titleId} className="cw-desk-card-head-title">
            <StatusDot tone={isEmail ? 'warn' : 'info'} pulse={!notActive} />
            <span>{isEmail ? 'SEND EMAIL — leaves this computer' : `APPROVE · ${approval.tool.replace(/_/g, ' ')}`}</span>
          </span>
        }
      >
      <div className="cw-desk-card-body">
      <div className="ring-approval-summary">{approval.summary}</div>

      {fileOps && <FileOpsDiff preview={fileOps} excluded={excluded} onToggle={toggleOp} />}
      {email && (
        <>
          <EmailPreviewView preview={email} subject={subject} body={body} onSubject={setSubject} onBody={setBody} />
          {needsContactQuickAdd && (
            <div className="ring-missing-contact">
              <div className="ring-card-title">+ ADD CONTACT</div>
              <div className="ring-missing-contact-fields">
                <input
                  type="text"
                  value={quickName}
                  onChange={(e) => setQuickName(e.target.value)}
                  placeholder="Name"
                  aria-label="Quick contact name"
                />
                <input
                  type="email"
                  value={quickEmail}
                  onChange={(e) => setQuickEmail(e.target.value)}
                  placeholder="Email address"
                  aria-label="Quick contact email"
                />
                <button
                  type="button"
                  disabled={quickBusy || !quickName.trim() || !quickEmail.trim()}
                  onClick={() => void handleQuickAddContact()}
                  className="ring-btn"
                >
                  {quickBusy ? 'Adding…' : '+ Add'}
                </button>
              </div>
              {quickMsg && <div className="ring-muted">{quickMsg}</div>}
            </div>
          )}
        </>
      )}
      {approval.preview?.kind === 'memory' && (
        <ul className="ring-mem-list">
          {approval.preview.items.map((it, i) => (
            <li key={i}>
              {it.kind} · {it.key} = {it.value}
            </li>
          ))}
        </ul>
      )}
      {approval.preview?.kind === 'undo' && (
        <div>
          Undo “{approval.preview.label}” ({approval.preview.op_count} ops)
        </div>
      )}
      {approval.preview?.kind === 'step' && (
        <div>
          <div>
            {approval.preview.tool} {JSON.stringify(approval.preview.args)}
          </div>
          <div className="ring-muted">{approval.preview.reason}</div>
        </div>
      )}

      <TaintBanner taint={approval.taint} />
      {fileOps && !notActive && <div className="ring-muted">You can undo this afterwards.</div>}
      {inactive && (
        <div role="status" className="ring-violation" data-card-status="inactive">
          This approval is no longer active.
        </div>
      )}
      {!inactive && expired && (
        <div role="status" className="ring-violation" data-card-status="denied">
          This approval expired after 24h and was denied.
        </div>
      )}

      {!previewReady ? (
        <div className="ring-approval-btns">
          <button ref={denyRef} type="button" disabled={busy} onClick={handleDeny} className="ring-btn">
            Deny
          </button>
        </div>
      ) : (
        <div className="ring-approval-btns">
          <button ref={denyRef} type="button" disabled={busy} onClick={handleDeny} className="ring-btn">
            {isEmail ? 'Keep draft' : notActive ? 'Dismiss' : 'Deny'}
          </button>
          {isEmail && !notActive && (
            <button
              type="button"
              disabled={busy}
              onClick={() => {
                setEditingEmail((v) => !v);
                dialogRef.current?.querySelector<HTMLInputElement>('input[type="text"]')?.focus();
              }}
              className={editingEmail ? 'ring-btn active' : 'ring-btn'}
            >
              Edit
            </button>
          )}
          {!isStrict && onAllowAlways && !notActive && (
            <button
              type="button"
              disabled={busy || sendBlocked}
              onClick={() => onAllowAlways(undefined, fileOps ? [...excluded] : undefined)}
              className="ring-btn"
            >
              Always allow
            </button>
          )}
          <button
            ref={allowRef}
            type="button"
            disabled={busy || sendBlocked || notActive}
            onClick={handleAllow}
            className="ring-btn ring-btn-primary"
          >
            {isEmail
              ? 'Send'
              : fileOps
                ? `Allow (${includedMoves} move${includedMoves === 1 ? '' : 's'})`
                : 'Allow'}
          </button>
        </div>
      )}
      </div>
      </Card>
    </div>
  );
}
