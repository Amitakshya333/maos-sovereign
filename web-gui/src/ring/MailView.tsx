// In-app per-user mail: folders, search, two-pane reader, coworker handoffs.
// Identity is scoped by the signed-in Bearer token; no external inbox URL is used.
import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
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

export const MailView: React.FC<{ onGoCoworkers: (prompt: string) => void }> = ({ onGoCoworkers }) => {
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
    <div className="cw-mail-page" data-testid="mail-view">
      <header className="cw-mail-head">
        <h1>Mail</h1>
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
        <span style={{ flex: 1 }} />
        <button type="button" className="cw-btn cw-btn-primary" onClick={handleCompose}>
          Compose with Coworker
        </button>
      </header>

      <div className="cw-mail-tabs" role="tablist" aria-label="Mail sections">
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'messages'}
          className={`cw-btn${tab === 'messages' ? ' cw-btn-primary' : ''}`}
          onClick={() => setTab('messages')}
        >
          Messages
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'contacts'}
          className={`cw-btn${tab === 'contacts' ? ' cw-btn-primary' : ''}`}
          onClick={() => setTab('contacts')}
        >
          Contacts
        </button>
      </div>

      {tab === 'contacts' ? (
        <ContactsView embedded />
      ) : (
        <>
          {!account && !loading && (
            <div className="cw-mail-empty" data-testid="mail-no-account">
              No mailbox is assigned to this signed-in user yet. Ask an admin to assign one in
              Settings, then reopen Mail.{' '}
              <button
                type="button"
                className="cw-btn"
                onClick={() => {
                  window.location.hash = '#/settings';
                }}
              >
                Open Settings
              </button>
            </div>
          )}
          <div className="cw-mail-tabs" aria-label="Folders">
            <button
              type="button"
              className={`cw-btn${folder === 'inbox' ? ' cw-btn-primary' : ''}`}
              onClick={() => {
                setFolder('inbox');
                setSelectedId(null);
                setDetail(null);
              }}
              data-testid="mail-folder-inbox"
            >
              Inbox{unreadCount > 0 ? ` (${unreadCount})` : ''}
              {unreadCount > 0 && <span className="cw-mail-unread-dot" aria-label="unread" />}
            </button>
            <button
              type="button"
              className={`cw-btn${folder === 'sent' ? ' cw-btn-primary' : ''}`}
              onClick={() => {
                setFolder('sent');
                setSelectedId(null);
                setDetail(null);
              }}
              data-testid="mail-folder-sent"
            >
              Sent
            </button>
          </div>

          <div className="cw-mail-layout">
            <div className="cw-mail-list">
              <input
                className="cw-mail-input cw-mail-search"
                type="search"
                value={q}
                onChange={(e) => setQ(e.target.value)}
                placeholder="Search mail…"
                aria-label="Search mail"
                data-testid="mail-search"
              />
              {error && (
                <div className="cw-mail-error" role="alert">
                  {error}
                </div>
              )}
              {loading && messages.length === 0 ? (
                <div className="cw-mail-empty">Loading mail…</div>
              ) : messages.length === 0 ? (
                <div className="cw-mail-empty">
                  {folder === 'inbox' ? 'No incoming messages.' : 'No sent messages yet.'}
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
                      {m.unread && <span className="cw-mail-unread-dot" aria-label="unread" />}{' '}
                      {m.subject || '(no subject)'}
                    </span>
                    <span className="cw-mail-row-meta">
                      {folder === 'inbox' ? m.from_address : (m.to_addresses ?? []).join(', ')} ·{' '}
                      {fmtDate(m.sent_at || m.created_at || '')}
                    </span>
                    {m.snippet && <span className="cw-mail-row-meta">{m.snippet}</span>}
                  </button>
                ))
              )}
            </div>

            <section className="cw-mail-reader" aria-label="Message reader" data-testid="mail-reader">
              {detail ? (
                <>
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
                      <span className="cw-mail-chip">{sourceLabel(detail.source)}</span>
                    </span>
                  </div>
                  <div className="cw-mail-body">{stripEvidenceMarkers(detail.body_text ?? '')}</div>
                  {(detail.attachments ?? []).length > 0 && (
                    <div className="cw-mail-meta-line">
                      {(detail.attachments ?? []).map((a) => a.name).join(', ')}
                    </div>
                  )}
                  <div className="cw-mail-actions">
                    <button type="button" className="cw-btn cw-btn-primary" onClick={handleReply}>
                      Reply with Coworker
                    </button>
                    <button type="button" className="cw-btn" onClick={handleCompose}>
                      Compose with Coworker
                    </button>
                  </div>
                </>
              ) : (
                <div className="cw-mail-empty">Select a message to read it.</div>
              )}
            </section>
          </div>
        </>
      )}
    </div>
  );
};
