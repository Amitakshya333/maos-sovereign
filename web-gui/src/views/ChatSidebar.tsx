import React, { useState } from 'react';
import type { BotPersona, ChatSessionSummary } from '../types';

interface ChatSidebarProps {
  bots: BotPersona[];
  activeBotId: string;
  sessions: ChatSessionSummary[];
  activeSessionId: string | null;
  temporary: boolean;
  loading: boolean;
  query: string;
  archived: boolean;
  onNew: () => void;
  onTemporaryChange: (value: boolean) => void;
  onSearch: (value: string) => void;
  onArchivedChange: (value: boolean) => void;
  onBotChange: (id: string) => void;
  onSelect: (session: ChatSessionSummary) => void;
  onRename: (session: ChatSessionSummary, title: string) => void;
  onPin: (session: ChatSessionSummary) => void;
  onArchive: (session: ChatSessionSummary) => void;
  onDelete: (session: ChatSessionSummary) => void;
}

export const ChatSidebar: React.FC<ChatSidebarProps> = (props) => {
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState('');
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const beginRename = (session: ChatSessionSummary) => {
    setRenamingId(session.id);
    setRenameValue(session.title);
    setDeletingId(null);
  };
  const saveRename = (session: ChatSessionSummary) => {
    const title = renameValue.trim();
    if (title) props.onRename(session, title);
    setRenamingId(null);
  };

  return (
    <aside className="p5-chat-sidebar" aria-label="Chat conversations">
      <div className="p5-chat-sidebar-head">
        <div>
          <strong>Conversations</strong>
          <span className="p5-chat-muted">{props.temporary ? 'Temporary' : 'Saved'}</span>
        </div>
        <button type="button" className="p5-chat-primary" onClick={props.onNew} data-testid="chat-new-btn">
          New chat
        </button>
      </div>

      <button
        type="button"
        className={`p5-chat-temporary ${props.temporary ? 'active' : ''}`}
        aria-pressed={props.temporary}
        onClick={() => props.onTemporaryChange(!props.temporary)}
      >
        <span>{props.temporary ? 'Temporary' : 'Saved'}</span>
        <small>{props.temporary ? 'Not saved to history · Ephemeral' : 'Saved to conversation history'}</small>
      </button>

      <span className="p5-chat-persona-label">Agent Personas</span>
      <div className="p5-chat-persona-options" role="group" aria-label="Agent Personas">
        {props.bots.map((bot) => (
          <button key={bot.id} type="button" className={`p5-chat-persona-option ${bot.id === props.activeBotId ? 'active' : ''}`} aria-pressed={bot.id === props.activeBotId} onClick={() => props.onBotChange(bot.id)} data-testid={`bot-card-${bot.id}`}>
            <span>{bot.name}</span><small>{bot.model_role}</small>
          </button>
        ))}
      </div>

      <div className="p5-chat-search-wrap">
        <input
          className="p5-chat-input"
          type="search"
          value={props.query}
          onChange={(e) => props.onSearch(e.target.value)}
          placeholder="Search conversations"
          aria-label="Search conversation titles and messages"
        />
        {props.query && <button type="button" className="p5-chat-quiet" onClick={() => props.onSearch('')}>Clear</button>}
      </div>

      <div className="p5-chat-filter-row">
        <button
          type="button"
          className="p5-chat-filter"
          data-testid="chat-filter-archived"
          aria-pressed={props.archived}
          onClick={() => props.onArchivedChange(!props.archived)}
        >
          {props.archived ? 'Archived' : 'Active'}
        </button>
        <span className="p5-chat-muted">{props.sessions.length}</span>
      </div>

      <div className="p5-chat-session-list" aria-busy={props.loading}>
        {props.loading && <div className="p5-chat-empty">Loading conversations…</div>}
        {!props.loading && props.sessions.length === 0 && (
          <div className="p5-chat-empty">
            {props.query ? `No conversations match “${props.query}”.` : `No ${props.archived ? 'archived' : 'active'} conversations yet.`}
          </div>
        )}
        {!props.loading && props.sessions.map((session) => (
          <div key={session.id} className={`p5-chat-session-row ${props.activeSessionId === session.id ? 'active' : ''}`}>
            {renamingId === session.id ? (
              <form
                className="p5-chat-rename"
                onSubmit={(e) => { e.preventDefault(); saveRename(session); }}
              >
                <input
                  autoFocus
                  className="p5-chat-input"
                  value={renameValue}
                  aria-label="Conversation title"
                  onChange={(e) => setRenameValue(e.target.value)}
                  onKeyDown={(e) => { if (e.key === 'Escape') setRenamingId(null); }}
                />
                <button type="submit" className="p5-chat-quiet">Save</button>
              </form>
            ) : (
              <button type="button" className="p5-chat-session-select" onClick={() => props.onSelect(session)}>
                <span className="p5-chat-session-title">
                  {session.pinned && <span aria-label="Pinned">Pinned · </span>}
                  {session.title || 'Untitled conversation'}
                </span>
                <span className="p5-chat-session-preview">{session.preview || session.bot_id}</span>
              </button>
            )}
            {deletingId === session.id ? (
              <div className="p5-chat-confirm-inline" role="group" aria-label="Confirm conversation deletion">
                <span>Delete?</span>
                <button type="button" className="p5-chat-danger" onClick={() => { props.onDelete(session); setDeletingId(null); }}>Confirm</button>
                <button type="button" className="p5-chat-quiet" onClick={() => setDeletingId(null)}>Cancel</button>
              </div>
            ) : renamingId !== session.id && (
              <div className="p5-chat-row-actions">
                <button type="button" className="p5-chat-quiet" aria-label={`Rename ${session.title}`} onClick={() => beginRename(session)}>Rename</button>
                <button type="button" className="p5-chat-quiet" onClick={() => props.onPin(session)}>{session.pinned ? 'Unpin' : 'Pin'}</button>
                <button type="button" className="p5-chat-quiet" onClick={() => props.onArchive(session)}>{session.archived ? 'Restore' : 'Archive'}</button>
                <button type="button" className="p5-chat-quiet" aria-label={`Delete ${session.title}`} onClick={() => setDeletingId(session.id)}>Delete</button>
              </div>
            )}
          </div>
        ))}
      </div>
    </aside>
  );
};
