// In-app per-user mail: folders, search, three-pane reader, coworker handoffs.
// Identity is scoped by the signed-in Bearer token; no external inbox URL is used.
import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Input,
  PageFrame,
  Skeleton,
  Tabs,
} from '../components/kit';
import { ContactsView } from './ContactsView';
import { stripEvidenceMarkers } from './mailModel';
import { getMailMessage, listMailMessages, markMailMessageRead } from './ringClient';
import type { MailAccount, MailMessageDetail, MailMessageSummary } from './ringTypes';
import './mail.css';

type Folder = 'inbox' | 'sent';
type Tab = 'messages' | 'contacts';

function sourceLabel(source: string): string {
  switch (source) {
    case 'local':
      return 'This computer';
    case 'peer':
      return 'LAN peer';
    case 'smtp':
      return 'Mail server';
    case 'mailpit':
      return 'Demo catch-all';
    default:
      return source;
  }
}

function fmtDate(value: string): string {
  const d = new Date(value);
  return Number.isNaN(d.getTime()) ? value : d.toLocaleString();
}

function errText(err: unknown, fallback: string): string {
  return err instanceof Error ? err.message : fallback;
}

export const MailView: React.FC<{ onGoCoworkers: (prompt: string) => void }> = ({
  onGoCoworkers,
}) => {
  const { token } = useSession();
  const [tab, setTab] = useState<Tab>('messages');
  const [folder, setFolder] = useState<Folder>('inbox');
  const [q, setQ] = useState('');
  const [debouncedQ, setDebouncedQ] = useState('');
  const [messages, setMessages] = useState<MailMessageSummary[]>([]);
  const [account, setAccount] = useState<MailAccount | null>(null);
  const [reader, setReader] = useState<string>('local');
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<MailMessageDetail | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const t = window.setTimeout(() => setDebouncedQ(q), 300);
    return () => window.clearTimeout(t);
  }, [q]);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await listMailMessages({
        folder,
        q: debouncedQ.trim() ? debouncedQ.trim() : undefined,
        limit: 50,
      });
      setMessages(res.messages ?? []);
      setAccount(res.account ?? null);
      setReader(res.reader ?? 'local');
      setSelectedId((prev) => {
        if (prev && (res.messages ?? []).some((m) => m.id === prev)) return prev;
        return null;
      });
      setDetail((prev) => (prev && (res.messages ?? []).some((m) => m.id === prev.id) ? prev : null));
    } catch (err) {
      setError(errText(err, 'Could not load mail.'));
    } finally {
      setLoading(false);
    }
  }, [folder, debouncedQ, token]);

  useEffect(() => {
    void load();
  }, [load]);

  const openMessage = async (msg: MailMessageSummary) => {
    setSelectedId(msg.id);
    setError(null);
    try {
      const full = await getMailMessage(msg.id);
      setDetail(full);
      if (folder === 'inbox' && msg.unread) {
        try {
          await markMailMessageRead(msg.id);
        } catch {
          // Read marking is best-effort; the message still displays.
        }
        setMessages((prev) => prev.map((m) => (m.id === msg.id ? { ...m, unread: false } : m)));
      }
    } catch (err) {
      setError(errText(err, 'Could not open message.'));
    }
  };

  const unreadCount = folder === 'inbox' ? messages.filter((m) => m.unread).length : 0;

  const handleCompose = () => {
    const to = detail?.to_addresses?.[0];
    onGoCoworkers(`Help me draft an email${to ? ` to ${to}` : ''} about the following:\n\n`);
  };

  const handleReply = () => {
    if (!detail) return;
    const body = stripEvidenceMarkers(detail.body_text ?? '');
    onGoCoworkers(
      `Reply to this email from ${detail.from_address} (subject: "${detail.subject}"):\n\n${body}\n\nMy reply:\n`,
    );
  };

  return (
    <PageFrame
      title="Mail"
      subtitle="Per-user local mailbox scoped to your session."
      wide
      testId="mail-view"
      actions={
        <div className="cw-mail-header-actions">
          {account ? (
            <span className="cw-mail-pill" data-testid="mail-account-pill">
              {account.display_name ? `${account.display_name} · ` : ''}
              {account.email_address}
            </span>
          ) : (
            <span className="cw-mail-pill" data-testid="mail-account-pill">
              No mailbox assigned
            </span>
          )}
          {reader === 'mailpit' && (
            <span className="cw-mail-warn-pill" data-testid="mail-demo-pill">
              Demo catch-all (Mailpit)
            </span>
          )}
          <Button variant="primary" size="sm" onClick={handleCompose}>
            Compose with Coworker
          </Button>
        </div>
      }
      tabs={
        <Tabs
          ariaLabel="Mail sections"
          value={tab}
          onChange={setTab}
          items={[
            { id: 'messages', label: 'Messages' },
            { id: 'contacts', label: 'Contacts' },
          ]}
        />
      }
    >
      {tab === 'contacts' ? (
        <ContactsView embedded />
      ) : (
        <div className="cw-mail-stack">
          {!account && !loading && (
            <div className="cw-mail-banner" data-testid="mail-no-account">
              <span>
                No mailbox is assigned to this signed-in user yet. Ask an admin to assign one in
                Settings, then reopen Mail.
              </span>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  window.location.hash = '#/settings';
                }}
              >
                Open Settings
              </Button>
            </div>
          )}

          <div className="cw-mail-workbench">
            <nav className="cw-mail-folders" aria-label="Folders">
              <button
                type="button"
                className={`cw-mail-folder-btn${folder === 'inbox' ? ' cw-mail-folder-btn--active' : ''}`}
                aria-current={folder === 'inbox' ? 'true' : undefined}
                onClick={() => {
                  setFolder('inbox');
                  setSelectedId(null);
                  setDetail(null);
                }}
                data-testid="mail-folder-inbox"
              >
                <span>Inbox</span>
                {unreadCount > 0 && (
                  <span className="cw-mail-folder-count">
                    <span>{unreadCount}</span>
                    <span className="cw-mail-unread-dot" aria-label="unread" />
                  </span>
                )}
              </button>
              <button
                type="button"
                className={`cw-mail-folder-btn${folder === 'sent' ? ' cw-mail-folder-btn--active' : ''}`}
                aria-current={folder === 'sent' ? 'true' : undefined}
                onClick={() => {
                  setFolder('sent');
                  setSelectedId(null);
                  setDetail(null);
                }}
                data-testid="mail-folder-sent"
              >
                <span>Sent</span>
              </button>
            </nav>

            <div className="cw-mail-list">
              <div className="cw-mail-list-head">
                <Input
                  className="cw-mail-search"
                  type="search"
                  value={q}
                  onChange={(e) => setQ(e.target.value)}
                  placeholder="Search mail…"
                  aria-label="Search mail"
                  testId="mail-search"
                />
              </div>
              {error && (
                <div className="cw-mail-list-state">
                  <ErrorState
                    title="Could not load mail"
                    message={error}
                    onRetry={() => void load()}
                  />
                </div>
              )}
              {loading && messages.length === 0 ? (
                <div className="cw-mail-list-state">
                  <Skeleton variant="rows" rows={5} />
                </div>
              ) : messages.length === 0 ? (
                <div className="cw-mail-list-state">
                  <EmptyState
                    title={folder === 'inbox' ? 'No incoming messages' : 'No sent messages'}
                    description={
                      folder === 'inbox'
                        ? 'Messages delivered to your mailbox appear here.'
                        : 'Messages you send appear here.'
                    }
                  />
                </div>
              ) : (
                messages.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    className={`cw-mail-row${m.unread ? ' unread' : ''}${selectedId === m.id ? ' selected' : ''}`}
                    onClick={() => void openMessage(m)}
                    data-testid={`mail-row-${m.id}`}
                  >
                    <span className="cw-mail-row-subject">
                      {m.unread && <span className="cw-mail-unread-dot" aria-label="unread" />}
                      <span>{m.subject || '(no subject)'}</span>
                    </span>
                    <span className="cw-mail-row-meta">
                      {folder === 'inbox' ? m.from_address : (m.to_addresses ?? []).join(', ')} ·{' '}
                      {fmtDate(m.sent_at || m.created_at || '')}
                    </span>
                    {m.snippet && <span className="cw-mail-row-snippet">{m.snippet}</span>}
                  </button>
                ))
              )}
            </div>

            <section className="cw-mail-reader" aria-label="Message reader" data-testid="mail-reader">
              {detail ? (
                <div className="cw-mail-reader-inner">
                  <div className="cw-mail-reader-head">
                    <h2 className="cw-mail-reader-subject">{detail.subject || '(no subject)'}</h2>
                    <span className="cw-mail-meta-line">
                      <strong>From:</strong> {detail.from_address}
                    </span>
                    <span className="cw-mail-meta-line">
                      <strong>To:</strong> {(detail.to_addresses ?? []).join(', ')}
                    </span>
                    {(detail.cc_addresses ?? []).length > 0 && (
                      <span className="cw-mail-meta-line">
                        <strong>Cc:</strong> {(detail.cc_addresses ?? []).join(', ')}
                      </span>
                    )}
                    <span className="cw-mail-meta-line">
                      {fmtDate(detail.sent_at || detail.created_at || '')}{' '}
                      <Badge tone="muted">{sourceLabel(detail.source)}</Badge>
                    </span>
                  </div>
                  <div className="cw-mail-body">{stripEvidenceMarkers(detail.body_text ?? '')}</div>
                  {(detail.attachments ?? []).length > 0 && (
                    <div className="cw-mail-meta-line">
                      {(detail.attachments ?? []).map((a) => a.name).join(', ')}
                    </div>
                  )}
                  <div className="cw-mail-actions">
                    <Button variant="primary" size="sm" onClick={handleReply}>
                      Reply with Coworker
                    </Button>
                    <Button variant="secondary" size="sm" onClick={handleCompose}>
                      Compose with Coworker
                    </Button>
                  </div>
                </div>
              ) : (
                <EmptyState
                  title="Select a message"
                  description="Choose a message from the list to read it here."
                />
              )}
            </section>
          </div>
        </div>
      )}
    </PageFrame>
  );
};
