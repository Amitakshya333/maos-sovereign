// DESIGN.md D5 Inbox ("Threads" board) + CONTRACTS.md 5.5 & A8 cards.
// Zero industry words; non-blocking handoff composer; strict email cards never show "Always".
import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { CheckIcon, ChevronDownIcon, ChevronRightIcon, ClockIcon, PaperclipIcon, RefreshIcon, SendArrowIcon } from '../components/icons';
import { useSession } from '../api/sessionStore';
import { getApprovalButtonModel, resolveCardLifecycleStatus } from './ApprovalCard';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { CoworkerAvatar } from './CoworkerAvatar';
import { buildCoworkerRoster, formatRelativeTime, type CoworkerProfile } from './coworkerHelpers';
import { useModelSelector } from './useModelSelector';
import {
  getDiscoveryStatus,
  getInboxBrief,
  saveInboxBrief,
  getRingConfig,
  listInbox,
  resolveInboxItem,
  startRun,
} from './ringClient';
import type {
  BriefResponse,
  DomainModel,
  EmailPreview,
  InboxCounts,
  InboxItemPayload,
  InboxResolveAction,
  RingAgentInfo,
} from './ringTypes';

export interface InboxViewProps {
  onGoCoworkers: (botId?: string, threadId?: string) => void;
}

type InboxFilter = 'all' | 'needs_you' | 'working' | 'waiting' | 'done';

const EMPTY_COPY: Record<InboxFilter, { title: string; body: string }> = {
  all: { title: 'Nothing needs you.', body: 'Routine results and approvals land here.' },
  needs_you: {
    title: 'Nothing needs you.',
    body: 'Approvals and questions from coworkers will appear here.',
  },
  working: {
    title: 'Nothing is running right now.',
    body: 'Tasks your coworkers are working on will appear here.',
  },
  waiting: {
    title: 'Nothing is waiting.',
    body: 'Items paused for a reply will appear here.',
  },
  done: {
    title: 'Nothing completed yet.',
    body: 'Finished work will be kept here.',
  },
};

const PLAIN_TOOL_LABELS: Record<string, string> = {
  write_file: 'Write a file',
  run_sandbox: 'Run a command',
  code_run: 'Run code',
  code_edit: 'Edit code',
  read_document: 'Read a document',
  make_docx: 'Create a document',
  make_pptx: 'Create a presentation',
  make_xlsx: 'Create a spreadsheet',
};

function plainToolLabel(tool: string): string {
  const known = PLAIN_TOOL_LABELS[tool];
  if (known) return known;
  const spaced = tool.replace(/_/g, ' ').trim();
  return spaced ? spaced.charAt(0).toUpperCase() + spaced.slice(1) : tool;
}




function readBotId(item: InboxItemPayload): string {
  const b = item.ref_json?.bot_id;
  return typeof b === 'string' && b ? b : 'lead';
}

function readBucket(item: InboxItemPayload): 'needs_you' | 'working' | 'waiting' | 'done' {
  if (item.tab === 'needs_you') return 'needs_you';
  if (item.tab === 'done') return 'done';
  const bucket = item.ref_json?.bucket;
  if (bucket === 'working') return 'working';
  return 'waiting';
}

function InboxApprovalCard({
  item,
  coworker,
  busy,
  onResolve,
  onOpenChat,
}: {
  item: InboxItemPayload;
  coworker: CoworkerProfile;
  busy: boolean;
  onResolve: (itemId: string, action: InboxResolveAction, opts?: { answer?: string; edits?: Record<string, unknown> }) => void;
  onOpenChat: (botId: string, threadId?: string) => void;
}) {
  const ref = item.ref_json ?? {};
  const preview = (ref.preview as Record<string, unknown> | undefined) ?? null;
  const email = preview?.kind === 'email' ? (preview as unknown as EmailPreview) : null;
  const isEmail = email !== null;
  const tier = typeof ref.tier === 'string' ? ref.tier : isEmail ? 'strict' : 'confirm';
  const isStrict = isEmail || tier === 'strict';
  const isRoutine = Boolean(ref.is_routine) || item.source === 'routine';
  const expiresAt = typeof ref.expires_at === 'string' ? ref.expires_at : null;
  const cardKind = typeof ref.card_kind === 'string' ? ref.card_kind : 'approval';
  const rawStatus = typeof ref.card_status === 'string' ? ref.card_status : 'pending';

  const [nowMs, setNowMs] = useState(() => Date.now());
  const [editingEmail, setEditingEmail] = useState(false);
  const [subject, setSubject] = useState(email?.subject ?? '');
  const [body, setBody] = useState(email?.body ?? '');
  const [answerText, setAnswerText] = useState('');

  useEffect(() => {
    const t = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);

  const lifecycleStatus = resolveCardLifecycleStatus({
    status: rawStatus,
    isRoutine,
    expiresAt,
    runTerminal: false,
    nowMs,
  });
  const notActive = lifecycleStatus !== 'pending';
  const hasPreview = preview !== null || cardKind === 'question';
  const buttons = getApprovalButtonModel({
    previewReady: hasPreview,
    isEmail,
    isStrict,
    hasAlwaysHandler: !isStrict,
    notActive,
    busy,
    allowLabel: 'Allow',
  });

  return (
    <article
      className="cw-inbox-card"
      data-testid={`inbox-card-${item.item_id}`}
      data-card-status={lifecycleStatus}
      aria-live="assertive"
    >
      <div className="cw-inbox-card-top">
        <div className="cw-inbox-card-who">
          <CoworkerAvatar
            name={coworker.name}
            initials={coworker.avatar}
            color={coworker.avatarColor}
            glyph={coworker.avatarGlyph}
            size={20}
          />
          <span className="cw-inbox-bot-name">{coworker.name}</span>
          <span className="cw-inbox-badge">{isRoutine ? 'Routine' : 'Live chat'}</span>
          {isStrict && <span className="cw-inbox-badge-warn">Leaves device</span>}
        </div>
        <span className="cw-inbox-time">{formatRelativeTime(item.created_at)}</span>
      </div>

      <h3 className="cw-inbox-card-title">{item.title}</h3>
      {item.summary && <p className="cw-inbox-card-summary">{item.summary}</p>}

      {email && (
        <div className="cw-inbox-email-box">
          <div className="cw-inbox-email-meta">
            <span>To: {email.to.join(', ')}</span>
            {email.attachments.length > 0 && (
              <span className="cw-inbox-attach">
                {' '}
                · <PaperclipIcon size={12} /> {email.attachments[0].name}
              </span>
            )}
          </div>
          {editingEmail ? (
            <div className="cw-inbox-email-edit">
              <input
                type="text"
                className="cw-inbox-field"
                value={subject}
                onChange={(e) => setSubject(e.target.value)}
                aria-label="Email subject"
              />
              <textarea
                className="cw-inbox-field"
                rows={3}
                value={body}
                onChange={(e) => setBody(e.target.value)}
                aria-label="Email body"
              />
            </div>
          ) : (
            <div className="cw-inbox-email-preview">
              <strong>{subject}</strong>
              <p>{body}</p>
            </div>
          )}
        </div>
      )}

      {lifecycleStatus === 'inactive' && (
        <div className="cw-inbox-status-note" role="status">
          This approval is no longer active.
        </div>
      )}
      {lifecycleStatus === 'denied' && (
        <div className="cw-inbox-status-note" role="status">
          Expired after 24h and marked denied.
        </div>
      )}

      <div className="cw-inbox-card-actions">
        {notActive && cardKind !== 'question' && (
          <button
            type="button"
            className="ring-btn"
            disabled={busy}
            onClick={() => onResolve(item.item_id, 'dismiss')}
            data-testid={`inbox-dismiss-${item.item_id}`}
          >
            Dismiss
          </button>
        )}
        {cardKind === 'question' ? (
          <form
            className="cw-inbox-answer-form"
            onSubmit={(e) => {
              e.preventDefault();
              if (!answerText.trim() || busy || notActive) return;
              onResolve(item.item_id, 'answer', { answer: answerText.trim() });
            }}
          >
            <input
              type="text"
              className="cw-inbox-field"
              value={answerText}
              onChange={(e) => setAnswerText(e.target.value)}
              placeholder="Write a quick reply…"
              aria-label="Quick answer"
              disabled={busy || notActive}
            />
            <button
              type="submit"
              className="ring-btn ring-btn-primary"
              disabled={busy || notActive || !answerText.trim()}
            >
              Reply
            </button>
            <button
              type="button"
              className="ring-btn"
              disabled={busy}
              onClick={() => onResolve(item.item_id, 'dismiss')}
            >
              Dismiss
            </button>
          </form>
        ) : (
          <div className="cw-inbox-btn-row">
            {buttons.map((b) => (
              <button
                key={b.id}
                type="button"
                disabled={b.disabled}
                className={
                  b.role === 'primary'
                    ? 'ring-btn ring-btn-primary'
                    : b.role === 'deny'
                      ? 'ring-btn ring-btn-deny'
                      : 'ring-btn'
                }
                onClick={() => {
                  if (b.id === 'edit') {
                    setEditingEmail((v) => !v);
                    return;
                  }
                  if (b.id === 'keep_draft' || b.id === 'deny') {
                    onResolve(item.item_id, 'deny');
                    return;
                  }
                  if (b.id === 'allow_always') {
                    onResolve(item.item_id, 'approve_always');
                    return;
                  }
                  const edits =
                    email && (subject !== email.subject || body !== email.body)
                      ? { subject, body }
                      : undefined;
                  onResolve(item.item_id, 'approve_once', edits ? { edits } : undefined);
                }}
              >
                {b.label}
              </button>
            ))}
          </div>
        )}

        {item.thread_id && (
          <button
            type="button"
            className="cw-link-inline"
            onClick={() => onOpenChat(readBotId(item), item.thread_id)}
          >
            Open chat <ChevronRightIcon size={13} />
          </button>
        )}
      </div>
    </article>
  );
}

export const InboxView: React.FC<InboxViewProps> = ({ onGoCoworkers }) => {
  const { pendingApprovals, decideApproval } = useSession();
  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [items, setItems] = useState<InboxItemPayload[]>([]);
  const [counts, setCounts] = useState<InboxCounts>({ needs_you: 0, fyi: 0, done: 0 });
  const [brief, setBrief] = useState<BriefResponse | null>(null);
  const [briefOpen, setBriefOpen] = useState(true);
  const [briefEditing, setBriefEditing] = useState(false);
  const [briefNoteDraft, setBriefNoteDraft] = useState('');
  const [filter, setFilter] = useState<InboxFilter>('all');
  const [loading, setLoading] = useState(true);
  const [resolvingId, setResolvingId] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [briefPersistNote, setBriefPersistNote] = useState<string | null>(null);
  const [inboxQuery, setInboxQuery] = useState('');
  const [decidingId, setDecidingId] = useState<string | null>(null);

  // Hand-off composer state
  const [selectedBotId, setSelectedBotId] = useState<string>('lead');
  const [pickerOpen, setPickerOpen] = useState(false);
  const [prompt, setPrompt] = useState('');
  const [submitting, setSubmitting] = useState(false);

  const roster = useMemo(() => buildCoworkerRoster(agents, domain), [agents, domain]);
  const coworkerById = useMemo(() => {
    const m = new Map<string, CoworkerProfile>();
    for (const c of roster) m.set(c.id, c);
    return m;
  }, [roster]);
  const selectedCoworker = coworkerById.get(selectedBotId) ?? roster[0];
  const modelSel = useModelSelector();

  const loadAll = useCallback(async () => {
    setErrorMsg(null);
    const warnings: string[] = [];
    const warn = (label: string) => (err: unknown) => {
      warnings.push(`${label}: ${err instanceof Error ? err.message : 'failed'}`);
      return null;
    };
    try {
      const [cfgRes, domRes, inboxRes, briefRes] = await Promise.all([
        getRingConfig().catch(warn('Config')),
        getDiscoveryStatus().catch(warn('Discovery')),
        listInbox(undefined, 50),
        getInboxBrief().catch(warn('Daily brief')),
      ]);
      setAgents(cfgRes?.agents ?? []);
      setDomain(domRes?.domain ?? null);
      setItems(inboxRes.items);
      setCounts(inboxRes.counts);
      if (briefRes) {
        setBrief(briefRes);
      } else {
        try {
          const raw = window.localStorage.getItem('maos:inbox:brief');
          if (raw) {
            setBrief(JSON.parse(raw) as BriefResponse);
            setBriefPersistNote('Showing your locally saved brief.');
          }
        } catch {
          // malformed local brief: ignore
        }
      }
      if (warnings.length > 0) {
        setErrorMsg(`Some inbox panels could not load — ${warnings.join(' · ')}`);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Unable to load Inbox.');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleResolve = async (
    itemId: string,
    action: InboxResolveAction,
    opts?: { answer?: string; edits?: Record<string, unknown> },
  ) => {
    setResolvingId(itemId);
    setErrorMsg(null);
    try {
      await resolveInboxItem(itemId, {
        action,
        ...(opts?.answer ? { answer: opts.answer } : {}),
        ...(opts?.edits ? { edits: opts.edits } : {}),
      });
      await loadAll();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Action could not be completed.');
    } finally {
      setResolvingId(null);
    }
  };

  const handleHandoff = async (e: React.FormEvent) => {
    e.preventDefault();
    const text = prompt.trim();
    if (!text || submitting) return;
    setSubmitting(true);
    setErrorMsg(null);
    try {
      const started = await startRun({
        prompt: text,
        bot_id: selectedCoworker.id,
        client: 'gui',
        model_id: modelSel.selectedModelId ?? undefined,
        enable_thinking: modelSel.enableThinking,
      });
      const optimistic: InboxItemPayload = {
        item_id: `inb_live_${started.run_id}`,
        tab: 'fyi',
        source: 'run',
        thread_id: started.thread_id,
        run_id: started.run_id,
        title: text,
        summary: `${selectedCoworker.name} is working on this now.`,
        ref_json: { bot_id: selectedCoworker.id, bucket: 'working', card_status: 'working' },
        created_at: new Date().toISOString(),
      };
      setItems((prev) => [optimistic, ...prev]);
      setPrompt('');
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Could not start task.');
    } finally {
      setSubmitting(false);
    }
  };

  const grouped = useMemo(() => {
    const q = inboxQuery.trim().toLowerCase();
    const source = q
      ? items.filter(
          (i) =>
            i.title.toLowerCase().includes(q) || (i.summary ?? '').toLowerCase().includes(q),
        )
      : items;
    const needsYou: InboxItemPayload[] = [];
    const working: InboxItemPayload[] = [];
    const waiting: InboxItemPayload[] = [];
    const done: InboxItemPayload[] = [];
    for (const item of source) {
      const b = readBucket(item);
      if (b === 'needs_you') needsYou.push(item);
      else if (b === 'working') working.push(item);
      else if (b === 'waiting') waiting.push(item);
      else done.push(item);
    }
    return { needsYou, working, waiting, done };
  }, [items, inboxQuery]);

  const totalNeedsYou = grouped.needsYou.length + pendingApprovals.length;
  const visibleEmpty =
    !loading &&
    ((filter === 'all' && items.length === 0 && pendingApprovals.length === 0) ||
      (filter === 'needs_you' && totalNeedsYou === 0) ||
      (filter === 'working' && grouped.working.length === 0) ||
      (filter === 'waiting' && grouped.waiting.length === 0) ||
      (filter === 'done' && grouped.done.length === 0));

  const renderSectionRow = (item: InboxItemPayload, kind: 'working' | 'waiting' | 'done') => {
    const cw = coworkerById.get(readBotId(item)) ?? roster[0];
    return (
      <div key={item.item_id} className="cw-inbox-row" data-testid={`inbox-row-${item.item_id}`}>
        <span className={`cw-inbox-glyph cw-glyph-${kind}`} aria-hidden="true">
          {kind === 'done' ? <CheckIcon size={14} /> : kind === 'waiting' ? <ClockIcon size={14} /> : <RefreshIcon size={14} />}
        </span>
        <CoworkerAvatar
          name={cw.name}
          initials={cw.avatar}
          color={cw.avatarColor}
          glyph={cw.avatarGlyph}
          size={20}
        />
        <div className="cw-inbox-row-main">
          <div className="cw-inbox-row-title">{item.title}</div>
          {item.summary && <div className="cw-inbox-row-sub">{item.summary}</div>}
        </div>
        <span className="cw-inbox-time">{formatRelativeTime(item.created_at)}</span>
        <button
          type="button"
          className="cw-mini-btn"
          onClick={() => onGoCoworkers(cw.id, item.thread_id)}
        >
          Open
        </button>
        {/* R2-S3-01: Dismiss only on active Waiting cards. Done cards are
            already resolved — rendering Dismiss there is a visual no-op. */}
        {kind === 'waiting' && (
          <button
            type="button"
            className="cw-mini-btn"
            disabled={resolvingId === item.item_id}
            onClick={() => void handleResolve(item.item_id, 'dismiss')}
            data-testid={`inbox-dismiss-${item.item_id}`}
          >
            Dismiss
          </button>
        )}
      </div>
    );
  };

  return (
    <div className="cw-page-scroll" data-testid="inbox-view">
      <div className="cw-page-inner">
        <header className="cw-inbox-hero">
          <h1 className="cw-inbox-hero-title">Hand it off. Come back to an answer.</h1>
          <p className="cw-inbox-hero-sub">
            Send a task to any coworker or clear items waiting on you.
          </p>

          {/* Handoff Composer with Coworker Picker (D5) */}
          <form className="cw-inbox-composer" onSubmit={(e) => void handleHandoff(e)}>
            <div className="cw-inbox-composer-meta">
              <div className="cw-inbox-picker-anchor">
                <button
                  type="button"
                  className="cw-inbox-picker-btn"
                  onClick={() => setPickerOpen((v) => !v)}
                  aria-expanded={pickerOpen}
                  aria-label="Choose coworker"
                  data-testid="inbox-coworker-picker"
                >
                  <CoworkerAvatar
                    name={selectedCoworker.name}
                    initials={selectedCoworker.avatar}
                    color={selectedCoworker.avatarColor}
                    glyph={selectedCoworker.avatarGlyph}
                    size={20}
                  />
                  <span>{selectedCoworker.name}</span>
                  <ChevronDownIcon size={13} />
                </button>

                {pickerOpen && (
                  <div className="cw-inbox-picker-menu" role="listbox" aria-label="Coworkers">
                    {roster.map((cw) => (
                      <button
                        key={cw.id}
                        type="button"
                        role="option"
                        aria-selected={cw.id === selectedCoworker.id}
                        className={`cw-inbox-picker-opt ${cw.id === selectedCoworker.id ? 'active' : ''}`}
                        onClick={() => {
                          setSelectedBotId(cw.id);
                          setPickerOpen(false);
                        }}
                      >
                        <CoworkerAvatar
                          name={cw.name}
                          initials={cw.avatar}
                          color={cw.avatarColor}
                          glyph={cw.avatarGlyph}
                          size={20}
                        />
                        <span className="cw-inbox-picker-name">{cw.name}</span>
                        <span className="cw-inbox-picker-role">{cw.role}</span>
                      </button>
                    ))}
                  </div>
                )}
              </div>

              {modelSel.models.length > 0 && (
                <ComposerModelControls
                  models={modelSel.models}
                  modelResident={modelSel.modelResident}
                  selectedModelId={modelSel.selectedModelId}
                  loadingModelId={modelSel.loadingModelId}
                  enableThinking={modelSel.enableThinking}
                  onSelectModel={(id) => void modelSel.selectModel(id)}
                  onToggleThinking={() => void modelSel.toggleThinking()}
                  disabled={submitting}
                  modelError={modelSel.modelError}
                />
              )}
            </div>

            <div className="cw-inbox-composer-entry">
              <input
                type="text"
                className="cw-inbox-composer-input"
                placeholder="What do you want done?"
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                aria-label="What do you want done?"
                data-testid="inbox-handoff-input"
              />

              <button
                type="submit"
                className={prompt.trim() && !submitting ? 'cw-circle-send-btn ready' : 'cw-circle-send-btn'}
                disabled={!prompt.trim() || submitting}
                aria-label="Hand off task"
                title="Hand off task"
                data-testid="inbox-handoff-submit"
              >
                <SendArrowIcon size={16} />
              </button>
            </div>
          </form>
        </header>

        {errorMsg && (
          <div className="cw-inline-alert" role="alert">
            {errorMsg}
          </div>
        )}

        {/* Daily brief (instant local summary, llm_used: false — editable in place + Ask about this) */}
        {brief && (
          <section className="cw-brief-card" data-testid="inbox-brief">
            <div className="cw-brief-head-row">
              <button
                type="button"
                className="cw-brief-head"
                onClick={() => setBriefOpen((v) => !v)}
                aria-expanded={briefOpen}
              >
                <span className="cw-brief-title">
                  Daily brief · {brief.date}
                </span>
                <span className="cw-brief-meta">
                  Instant summary · {brief.llm_used ? 'assisted' : 'zero model calls'} ·{' '}
                  {briefOpen ? 'Hide' : 'Show'}
                </span>
              </button>
              <div className="cw-brief-head-actions">
                <button
                  type="button"
                  className="cw-mini-btn"
                  onClick={() => {
                    if (!briefEditing) {
                      setBriefNoteDraft(
                        brief.sections
                          .map((s) => `${s.title}:\n${s.bullets.map((b) => `- ${b.text}`).join('\n')}`)
                          .join('\n\n'),
                      );
                      setBriefOpen(true);
                    } else {
                      const lines = briefNoteDraft
                        .split(/\n+/)
                        .map((l) => l.replace(/^[-*]\s*/, '').trim())
                        .filter(Boolean);
                      const nextBrief: BriefResponse = {
                        ...brief,
                        sections: [
                          {
                            title: 'Edited brief',
                            bullets: lines.map((text) => ({ text })),
                          },
                        ],
                      };
                      setBrief(nextBrief);
                      void saveInboxBrief(nextBrief)
                        .then((res) => {
                          if (res.persisted === 'local') {
                            setBriefPersistNote(
                              'Saved on this device only — daemon brief storage is unavailable.',
                            );
                          } else {
                            setBriefPersistNote(null);
                          }
                        })
                        .catch((err: unknown) => {
                          setErrorMsg(
                            err instanceof Error ? err.message : 'Could not save the brief.',
                          );
                        });
                    }
                    setBriefEditing((v) => !v);
                  }}
                  data-testid="brief-edit-btn"
                >
                  {briefEditing ? 'Save brief' : 'Edit'}
                </button>
                <button
                  type="button"
                  className="cw-link-inline"
                  onClick={() => {
                    const summaryText = brief.sections
                      .flatMap((s) => s.bullets.map((b) => b.text))
                      .slice(0, 2)
                      .join('; ');
                    window.localStorage.setItem(
                      'maos:cw:draft-prompt',
                      `Walk me through today's brief: ${summaryText}`,
                    );
                    onGoCoworkers(selectedCoworker.id);
                  }}
                  data-testid="brief-ask-btn"
                >
                  Ask about this <ChevronRightIcon size={13} />
                </button>
              </div>
            </div>
            {briefPersistNote && (
              <div className="cw-brief-persist-note" role="status" data-testid="brief-persist-note">
                {briefPersistNote}
              </div>
            )}
            {briefOpen && briefEditing && (
              <div className="cw-brief-edit-wrap">
                <textarea
                  rows={5}
                  className="cw-inbox-field"
                  value={briefNoteDraft}
                  onChange={(e) => setBriefNoteDraft(e.target.value)}
                  aria-label="Edit daily brief"
                  data-testid="brief-edit-textarea"
                />
              </div>
            )}
            {briefOpen && !briefEditing && (
              brief.sections.length > 0 ? (
                <div className="cw-brief-grid">
                  {brief.sections.map((sec) => (
                    <div key={sec.title} className="cw-brief-sec">
                      <div className="cw-section-label">{sec.title}</div>
                      <ul className="cw-brief-list">
                        {sec.bullets.map((b, i) => (
                          <li key={i}>{b.text}</li>
                        ))}
                      </ul>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="cw-inbox-hero-sub">
                  No brief highlights recorded for {brief.date} yet.
                </p>
              )
            )}
          </section>
        )}

        {/* Group filter tabs: Needs you n · Working n · Waiting n · Done n */}
        <div className="cw-inbox-tabs" role="tablist" aria-label="Inbox groups">
          <button
            type="button"
            role="tab"
            aria-selected={filter === 'all'}
            className={`cw-filter-pill ${filter === 'all' ? 'active' : ''}`}
            onClick={() => setFilter('all')}
          >
            All · {items.length + pendingApprovals.length}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={filter === 'needs_you'}
            className={`cw-filter-pill ${filter === 'needs_you' ? 'active' : ''}`}
            onClick={() => setFilter('needs_you')}
          >
            Needs you · {totalNeedsYou}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={filter === 'working'}
            className={`cw-filter-pill ${filter === 'working' ? 'active' : ''}`}
            onClick={() => setFilter('working')}
          >
            Working · {grouped.working.length}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={filter === 'waiting'}
            className={`cw-filter-pill ${filter === 'waiting' ? 'active' : ''}`}
            onClick={() => setFilter('waiting')}
          >
            Waiting · {grouped.waiting.length}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={filter === 'done'}
            className={`cw-filter-pill ${filter === 'done' ? 'active' : ''}`}
            onClick={() => setFilter('done')}
          >
            Done · {Math.max(grouped.done.length, counts.done)}
          </button>
        </div>

        <div className="cw-inbox-search-row">
          <input
            type="search"
            className="cw-inbox-field"
            placeholder="Search inbox…"
            value={inboxQuery}
            onChange={(e) => setInboxQuery(e.target.value)}
            aria-label="Search inbox"
            data-testid="inbox-search-input"
          />
        </div>

        {visibleEmpty && (
          <div className="cw-d7-card" data-testid="inbox-empty">
            <h3 className="cw-d7-title">{EMPTY_COPY[filter].title}</h3>
            <p className="cw-d7-body">{EMPTY_COPY[filter].body}</p>
            <button type="button" className="cw-btn" onClick={() => onGoCoworkers()}>
              Go to Coworkers
            </button>
          </div>
        )}

        {(filter === 'all' || filter === 'needs_you') && totalNeedsYou > 0 && (
          <section className="cw-inbox-group" data-testid="inbox-group-needs-you">
            <div className="cw-section-label">NEEDS YOU · {totalNeedsYou}</div>
            <div className="cw-inbox-card-stack">
              {grouped.needsYou.map((item) => (
                <InboxApprovalCard
                  key={item.item_id}
                  item={item}
                  coworker={coworkerById.get(readBotId(item)) ?? roster[0]}
                  busy={resolvingId === item.item_id}
                  onResolve={(id, action, opts) => void handleResolve(id, action, opts)}
                  onOpenChat={(bid, tid) => onGoCoworkers(bid, tid)}
                />
              ))}
              {pendingApprovals.map((ap) => (
                <div key={ap.id} className="cw-inbox-row">
                  <CoworkerAvatar
                    name={roster[0].name}
                    initials={roster[0].avatar}
                    color={roster[0].avatarColor}
                    glyph={roster[0].avatarGlyph}
                    size={20}
                  />
                  <div className="cw-inbox-row-main">
                    <div className="cw-inbox-row-title">{plainToolLabel(ap.tool)}</div>
                    <div className="cw-inbox-row-sub">
                      {ap.risk ? `Risk: ${ap.risk} · ` : ''}Waiting for your decision
                    </div>
                  </div>
                  <button
                    type="button"
                    className="ring-btn ring-btn-primary"
                    disabled={decidingId === ap.id}
                    data-testid={`inbox-approve-${ap.id}`}
                    onClick={() => {
                      setDecidingId(ap.id);
                      void decideApproval(ap.id, true)
                        .catch((err: unknown) =>
                          setErrorMsg(err instanceof Error ? err.message : 'Could not approve.'),
                        )
                        .finally(() => setDecidingId(null));
                    }}
                  >
                    Approve
                  </button>
                  <button
                    type="button"
                    className="ring-btn"
                    disabled={decidingId === ap.id}
                    data-testid={`inbox-deny-${ap.id}`}
                    onClick={() => {
                      setDecidingId(ap.id);
                      void decideApproval(ap.id, false)
                        .catch((err: unknown) =>
                          setErrorMsg(err instanceof Error ? err.message : 'Could not deny.'),
                        )
                        .finally(() => setDecidingId(null));
                    }}
                  >
                    Deny
                  </button>
                </div>
              ))}
            </div>
          </section>
        )}

        {(filter === 'all' || filter === 'working') && grouped.working.length > 0 && (
          <section className="cw-inbox-group" data-testid="inbox-group-working">
            <div className="cw-section-label">WORKING · {grouped.working.length}</div>
            <div className="cw-inbox-row-list">
              {grouped.working.map((it) => renderSectionRow(it, 'working'))}
            </div>
          </section>
        )}

        {(filter === 'all' || filter === 'waiting') && grouped.waiting.length > 0 && (
          <section className="cw-inbox-group" data-testid="inbox-group-waiting">
            <div className="cw-section-label">WAITING · {grouped.waiting.length}</div>
            <div className="cw-inbox-row-list">
              {grouped.waiting.map((it) => renderSectionRow(it, 'waiting'))}
            </div>
          </section>
        )}

        {(filter === 'all' || filter === 'done') && grouped.done.length > 0 && (
          <section className="cw-inbox-group" data-testid="inbox-group-done">
            <div className="cw-section-label">DONE · {grouped.done.length}</div>
            <div className="cw-inbox-row-list">
              {grouped.done.map((it) => renderSectionRow(it, 'done'))}
            </div>
          </section>
        )}
      </div>
    </div>
  );
};
