// DESIGN.md D5 Inbox ("Threads" board) + CONTRACTS.md 5.5 & A8 cards.
// Reference page for the Desk GUI redesign (docs/gui/PLAN.md).
// Zero industry words; non-blocking handoff composer; strict email cards never show "Always".
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ChevronDownIcon,
  ChevronRightIcon,
  PaperclipIcon,
  RefreshIcon,
  SearchIcon,
  SendArrowIcon,
} from '../components/icons';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  Input,
  Kbd,
  PageFrame,
  Row,
  SectionLabel,
  Skeleton,
  StatusDot,
  Tabs,
  Textarea,
  type TabItem,
} from '../components/kit';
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
import './inbox.css';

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
  onResolve: (
    itemId: string,
    action: InboxResolveAction,
    opts?: { answer?: string; edits?: Record<string, unknown> },
  ) => void;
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

  const header = (
    <div className="inb-card-head">
      <div className="inb-card-who">
        <CoworkerAvatar
          name={coworker.name}
          initials={coworker.avatar}
          color={coworker.avatarColor}
          glyph={coworker.avatarGlyph}
          size={20}
        />
        <span className="inb-bot-name">{coworker.name}</span>
        <Badge tone="muted">{isRoutine ? 'Routine' : 'Live chat'}</Badge>
        {isStrict && (
          <Badge tone="warn" dot>
            Leaves device
          </Badge>
        )}
      </div>
      <span className="inb-time">{formatRelativeTime(item.created_at)}</span>
    </div>
  );

  const footer = (
    <div className="inb-card-actions">
      {notActive && cardKind !== 'question' && (
        <Button
          variant="secondary"
          size="md"
          disabled={busy}
          onClick={() => onResolve(item.item_id, 'dismiss')}
          testId={`inbox-dismiss-${item.item_id}`}
        >
          Dismiss
        </Button>
      )}
      {cardKind === 'question' ? (
        <form
          className="inb-answer-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (!answerText.trim() || busy || notActive) return;
            onResolve(item.item_id, 'answer', { answer: answerText.trim() });
          }}
        >
          <Input
            type="text"
            className="inb-answer-input"
            value={answerText}
            onChange={(e) => setAnswerText(e.target.value)}
            placeholder="Write a quick reply…"
            aria-label="Quick answer"
            disabled={busy || notActive}
          />
          <Button
            type="submit"
            variant="primary"
            size="md"
            disabled={busy || notActive || !answerText.trim()}
          >
            Reply
          </Button>
          <Button
            variant="secondary"
            size="md"
            disabled={busy}
            onClick={() => onResolve(item.item_id, 'dismiss')}
          >
            Dismiss
          </Button>
        </form>
      ) : (
        <div className="inb-btn-row">
          {buttons.map((b) => (
            <Button
              key={b.id}
              variant={
                b.role === 'primary' ? 'primary' : b.role === 'deny' ? 'danger' : 'secondary'
              }
              size="md"
              disabled={b.disabled}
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
            </Button>
          ))}
        </div>
      )}

      {item.thread_id && (
        <Button
          variant="ghost"
          size="sm"
          trailing={<ChevronRightIcon size={13} />}
          onClick={() => onOpenChat(readBotId(item), item.thread_id)}
        >
          Open chat
        </Button>
      )}
    </div>
  );

  return (
    <article
      className="inb-card-article"
      data-testid={`inbox-card-${item.item_id}`}
      data-card-status={lifecycleStatus}
      aria-live="assertive"
    >
      <Card header={header} footer={footer}>
        <div className="inb-card-body">
          <h3 className="inb-card-title">{item.title}</h3>
          {item.summary && <p className="inb-card-summary">{item.summary}</p>}

          {email && (
            <div className="inb-email-box">
              <div className="inb-email-meta">
                <span>To: {email.to.join(', ')}</span>
                {email.attachments.length > 0 && (
                  <span className="inb-attach">
                    <PaperclipIcon size={12} /> {email.attachments[0].name}
                  </span>
                )}
              </div>
              {editingEmail ? (
                <div className="inb-email-edit">
                  <Input
                    type="text"
                    value={subject}
                    onChange={(e) => setSubject(e.target.value)}
                    aria-label="Email subject"
                  />
                  <Textarea
                    rows={3}
                    value={body}
                    onChange={(e) => setBody(e.target.value)}
                    aria-label="Email body"
                  />
                </div>
              ) : (
                <div className="inb-email-preview">
                  <strong className="inb-email-subject">{subject}</strong>
                  <p className="inb-email-body">{body}</p>
                </div>
              )}
            </div>
          )}

          {lifecycleStatus === 'inactive' && (
            <div className="inb-status-note" role="status">
              This approval is no longer active.
            </div>
          )}
          {lifecycleStatus === 'denied' && (
            <div className="inb-status-note" role="status">
              Expired after 24h and marked denied.
            </div>
          )}
        </div>
      </Card>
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
  const pickerRef = useRef<HTMLDivElement | null>(null);

  const roster = useMemo(() => buildCoworkerRoster(agents, domain), [agents, domain]);
  const coworkerById = useMemo(() => {
    const m = new Map<string, CoworkerProfile>();
    for (const c of roster) m.set(c.id, c);
    return m;
  }, [roster]);
  const selectedCoworker = coworkerById.get(selectedBotId) ?? roster[0];
  const modelSel = useModelSelector();

  useEffect(() => {
    if (!pickerOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (ev.target instanceof Node && pickerRef.current && !pickerRef.current.contains(ev.target)) {
        setPickerOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        setPickerOpen(false);
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [pickerOpen]);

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
          (i) => i.title.toLowerCase().includes(q) || (i.summary ?? '').toLowerCase().includes(q),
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
  const hardError = Boolean(errorMsg) && !loading && items.length === 0 && pendingApprovals.length === 0;
  const visibleEmpty =
    !loading &&
    !hardError &&
    ((filter === 'all' && items.length === 0 && pendingApprovals.length === 0) ||
      (filter === 'needs_you' && totalNeedsYou === 0) ||
      (filter === 'working' && grouped.working.length === 0) ||
      (filter === 'waiting' && grouped.waiting.length === 0) ||
      (filter === 'done' && grouped.done.length === 0));

  const tabItems: ReadonlyArray<TabItem<InboxFilter>> = [
    { id: 'all', label: 'All', badge: items.length + pendingApprovals.length },
    { id: 'needs_you', label: 'Needs you', badge: totalNeedsYou },
    { id: 'working', label: 'Working', badge: grouped.working.length },
    { id: 'waiting', label: 'Waiting', badge: grouped.waiting.length },
    { id: 'done', label: 'Done', badge: Math.max(grouped.done.length, counts.done) },
  ];

  const renderSectionRow = (item: InboxItemPayload, kind: 'working' | 'waiting' | 'done') => {
    const cw = coworkerById.get(readBotId(item)) ?? roster[0];
    const dotTone = kind === 'done' ? 'ok' : kind === 'waiting' ? 'warn' : 'info';
    return (
      <Row
        key={item.item_id}
        testId={`inbox-row-${item.item_id}`}
        lead={
          <span className="inb-row-lead">
            <StatusDot tone={dotTone} pulse={kind === 'working'} />
            <CoworkerAvatar
              name={cw.name}
              initials={cw.avatar}
              color={cw.avatarColor}
              glyph={cw.avatarGlyph}
              size={20}
            />
          </span>
        }
        title={item.title}
        meta={item.summary}
        trailing={
          <span className="inb-row-trailing">
            <span className="inb-time">{formatRelativeTime(item.created_at)}</span>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => onGoCoworkers(cw.id, item.thread_id)}
            >
              Open
            </Button>
            {/* R2-S3-01: Dismiss only on active Waiting cards. Done cards are
                already resolved — rendering Dismiss there is a visual no-op. */}
            {kind === 'waiting' && (
              <Button
                variant="secondary"
                size="sm"
                disabled={resolvingId === item.item_id}
                onClick={() => void handleResolve(item.item_id, 'dismiss')}
                testId={`inbox-dismiss-${item.item_id}`}
              >
                Dismiss
              </Button>
            )}
          </span>
        }
      />
    );
  };

  return (
    <PageFrame
      title="Inbox"
      subtitle="Hand it off. Come back to an answer."
      testId="inbox-view"
      actions={
        <Button
          variant="ghost"
          size="sm"
          icon={<RefreshIcon size={13} />}
          disabled={loading}
          onClick={() => void loadAll()}
        >
          Refresh
        </Button>
      }
      tabs={
        <Tabs
          items={tabItems}
          value={filter}
          onChange={setFilter}
          ariaLabel="Inbox groups"
        />
      }
    >
      {/* Handoff Composer (D5) */}
      <div className="inb-composer-wrap">
        <form className="inb-composer" onSubmit={(e) => void handleHandoff(e)}>
          <input
            type="text"
            className="inb-composer-input"
            placeholder="What do you want done?"
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            aria-label="What do you want done?"
            data-testid="inbox-handoff-input"
          />

          <div className="inb-composer-bar">
            <div className="inb-composer-controls">
              <div ref={pickerRef} className="inb-picker-anchor">
                <button
                  type="button"
                  className="inb-picker-btn"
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
                  <div className="inb-picker-menu" role="listbox" aria-label="Coworkers">
                    {roster.map((cw) => {
                      const active = cw.id === selectedCoworker.id;
                      return (
                        <button
                          key={cw.id}
                          type="button"
                          role="option"
                          aria-selected={active}
                          className={`inb-picker-opt ${active ? 'inb-picker-opt--active' : ''}`}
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
                          <span className="inb-picker-opt-copy">
                            <span className="inb-picker-name">{cw.name}</span>
                            <span className="inb-picker-role">{cw.role}</span>
                          </span>
                        </button>
                      );
                    })}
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

            <button
              type="submit"
              className={
                prompt.trim() && !submitting ? 'inb-send-btn inb-send-btn--ready' : 'inb-send-btn'
              }
              disabled={!prompt.trim() || submitting}
              aria-label="Hand off task"
              title="Hand off task"
              data-testid="inbox-handoff-submit"
            >
              <SendArrowIcon size={15} />
            </button>
          </div>
        </form>
        <div className="inb-composer-hint">
          <span>
            <Kbd>enter</Kbd> send
          </span>
          <span>Send a task to any coworker or clear items waiting on you.</span>
        </div>
      </div>

      {errorMsg && !hardError && (
        <div className="inb-alert" role="alert">
          <span className="inb-alert-text">{errorMsg}</span>
          <Button variant="ghost" size="sm" onClick={() => void loadAll()}>
            Retry
          </Button>
        </div>
      )}

      {/* Daily brief (instant local summary, llm_used: false — editable in place + Ask about this) */}
      {brief && (
        <section data-testid="inbox-brief">
          <Card
            header={
              <div className="inb-brief-header">
                <button
                  type="button"
                  className="inb-brief-toggle"
                  onClick={() => setBriefOpen((v) => !v)}
                  aria-expanded={briefOpen}
                >
                  <span className="inb-brief-title">Daily brief</span>
                  <span className="inb-brief-meta">{brief.date}</span>
                  <Badge tone="muted">{brief.llm_used ? 'assisted' : 'zero model calls'}</Badge>
                  <span className="inb-brief-meta">{briefOpen ? 'Hide' : 'Show'}</span>
                </button>
                <div className="inb-brief-actions">
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => {
                      if (!briefEditing) {
                        setBriefNoteDraft(
                          brief.sections
                            .map(
                              (s) =>
                                `${s.title}:\n${s.bullets.map((b) => `- ${b.text}`).join('\n')}`,
                            )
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
                    testId="brief-edit-btn"
                  >
                    {briefEditing ? 'Save brief' : 'Edit'}
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    trailing={<ChevronRightIcon size={13} />}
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
                    testId="brief-ask-btn"
                  >
                    Ask about this
                  </Button>
                </div>
              </div>
            }
          >
            {briefPersistNote && (
              <div className="inb-brief-note" role="status" data-testid="brief-persist-note">
                <StatusDot tone="warn" />
                <span>{briefPersistNote}</span>
              </div>
            )}
            {briefOpen && briefEditing && (
              <Textarea
                rows={5}
                value={briefNoteDraft}
                onChange={(e) => setBriefNoteDraft(e.target.value)}
                aria-label="Edit daily brief"
                testId="brief-edit-textarea"
              />
            )}
            {briefOpen &&
              !briefEditing &&
              (brief.sections.length > 0 ? (
                <div className="inb-brief-grid">
                  {brief.sections.map((sec) => (
                    <div key={sec.title} className="inb-brief-sec">
                      <SectionLabel label={sec.title} />
                      <ul className="inb-brief-list">
                        {sec.bullets.map((b, i) => (
                          <li key={i}>{b.text}</li>
                        ))}
                      </ul>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="inb-brief-empty">
                  No brief highlights recorded for {brief.date} yet.
                </p>
              ))}
          </Card>
        </section>
      )}

      {/* Search bar */}
      <div className="inb-toolbar">
        <div className="inb-search-wrap">
          <span className="inb-search-icon" aria-hidden="true">
            <SearchIcon size={13} />
          </span>
          <Input
            type="search"
            className="inb-search-input"
            placeholder="Search inbox…"
            value={inboxQuery}
            onChange={(e) => setInboxQuery(e.target.value)}
            aria-label="Search inbox"
            testId="inbox-search-input"
          />
        </div>
      </div>

      {loading && <Skeleton variant="rows" rows={4} />}

      {hardError && errorMsg && (
        <ErrorState
          title="Could not load Inbox"
          message={errorMsg}
          hint="Check that the daemon is running, then retry."
          onRetry={() => void loadAll()}
        />
      )}

      {visibleEmpty && (
        <EmptyState
          testId="inbox-empty"
          title={EMPTY_COPY[filter].title}
          description={EMPTY_COPY[filter].body}
          action={
            <Button variant="secondary" onClick={() => onGoCoworkers()}>
              Go to Coworkers
            </Button>
          }
        />
      )}

      {!loading && (filter === 'all' || filter === 'needs_you') && totalNeedsYou > 0 && (
        <section className="inb-group" data-testid="inbox-group-needs-you">
          <SectionLabel label="needs you" count={totalNeedsYou} />
          <div className="inb-card-stack">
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
              <Card key={ap.id}>
                <div className="inb-pending-head">
                  <div className="inb-card-who">
                    <CoworkerAvatar
                      name={roster[0].name}
                      initials={roster[0].avatar}
                      color={roster[0].avatarColor}
                      glyph={roster[0].avatarGlyph}
                      size={20}
                    />
                    <div className="inb-pending-copy">
                      <span className="inb-bot-name">{plainToolLabel(ap.tool)}</span>
                      <span className="inb-time">
                        {ap.risk ? `Risk: ${ap.risk} · ` : ''}Waiting for your decision
                      </span>
                    </div>
                  </div>
                  <div className="inb-btn-row">
                    <Button
                      variant="primary"
                      size="md"
                      disabled={decidingId === ap.id}
                      testId={`inbox-approve-${ap.id}`}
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
                    </Button>
                    <Button
                      variant="danger"
                      size="md"
                      disabled={decidingId === ap.id}
                      testId={`inbox-deny-${ap.id}`}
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
                    </Button>
                  </div>
                </div>
              </Card>
            ))}
          </div>
        </section>
      )}

      {!loading && (filter === 'all' || filter === 'working') && grouped.working.length > 0 && (
        <section className="inb-group" data-testid="inbox-group-working">
          <SectionLabel label="working" count={grouped.working.length} />
          <div className="inb-row-list">
            {grouped.working.map((it) => renderSectionRow(it, 'working'))}
          </div>
        </section>
      )}

      {!loading && (filter === 'all' || filter === 'waiting') && grouped.waiting.length > 0 && (
        <section className="inb-group" data-testid="inbox-group-waiting">
          <SectionLabel label="waiting" count={grouped.waiting.length} />
          <div className="inb-row-list">
            {grouped.waiting.map((it) => renderSectionRow(it, 'waiting'))}
          </div>
        </section>
      )}

      {!loading && (filter === 'all' || filter === 'done') && grouped.done.length > 0 && (
        <section className="inb-group" data-testid="inbox-group-done">
          <SectionLabel label="done" count={grouped.done.length} />
          <div className="inb-row-list">
            {grouped.done.map((it) => renderSectionRow(it, 'done'))}
          </div>
        </section>
      )}
    </PageFrame>
  );
};
