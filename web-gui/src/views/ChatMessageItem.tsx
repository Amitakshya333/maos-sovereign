import React, { useState } from 'react';
import type { StoredChatMessage } from '../api/sessionStore';
import type { ArtifactItem, ApprovalItem } from '../types';
import { MarkdownText } from '../components/MarkdownText';
import { sanitizeToolLeak } from '../utils/sanitizeToolLeak';

function argRows(args: Record<string, unknown>): Array<{ label: string; value: string }> {
  const rows: Array<{ label: string; value: string }> = [];
  const add = (label: string, value: unknown) => {
    if (typeof value === 'string' && value.trim()) rows.push({ label, value });
    else if (typeof value === 'number' || typeof value === 'boolean') rows.push({ label, value: String(value) });
    else if (Array.isArray(value)) rows.push({ label, value: value.map(String).join(', ') });
    else if (value && typeof value === 'object') {
      for (const [key, child] of Object.entries(value as Record<string, unknown>)) add(`${label}.${key}`, child);
    }
  };
  for (const [key, value] of Object.entries(args)) add(key, value);
  return rows;
}

function toolLabel(value: string): string {
  return value.replace(/_/g, ' ').replace(/^./, (c) => c.toUpperCase());
}

export interface ChatMessageItemProps {
  message: StoredChatMessage;
  botName: string;
  canOpen: boolean;
  onEdit: (id: string, text: string) => void;
  onRetry: (id: string) => void;
  onOpenWorkspace: (message: StoredChatMessage) => void;
  onPreviewArtifact: (artifact: ArtifactItem) => void;
  onDownloadArtifact: (artifact: ArtifactItem) => void;
  onApproval: (approval: ApprovalItem, allow: boolean) => void;
}

export const ChatMessageItem: React.FC<ChatMessageItemProps> = ({
  message, botName, canOpen, onEdit, onRetry, onOpenWorkspace,
  onPreviewArtifact, onDownloadArtifact, onApproval,
}) => {
  const [editing, setEditing] = useState(false);
  const [editText, setEditText] = useState(message.text.replace(/\n\n\[Attachments:.*\]$/s, ''));
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const [confirmApproval, setConfirmApproval] = useState<string | null>(null);
  const isUser = message.sender === 'user';
  const isError = message.sender === 'error' || Boolean(message.error);

  const copyText = async () => {
    try {
      await navigator.clipboard.writeText(message.text);
      setCopied(true);
      setCopyError(false);
      window.setTimeout(() => setCopied(false), 1200);
    } catch {
      setCopyError(true);
    }
  };

  return (
    <article className={`p5-chat-message ${isUser ? 'user' : 'assistant'}`}>
      <div className="p5-chat-message-meta">
        <strong>{isUser ? 'You' : botName}</strong>
        {message.meta && <span>{message.meta}</span>}
        {message.streaming && <span>Generating…</span>}
      </div>

      {message.attachments?.length ? (
        <div className="p5-chat-attachment-pills">
          {message.attachments.map((path) => <span key={path} className="p5-chat-attachment-pill">{path}</span>)}
        </div>
      ) : null}

      {message.thinking && (
        <details className="p5-chat-thinking" open={Boolean(message.streaming && !message.text)}>
          <summary>Thinking</summary>
          <div>{message.thinking}</div>
        </details>
      )}

      {editing ? (
        <form className="p5-chat-edit-form" onSubmit={(e) => { e.preventDefault(); onEdit(message.id, editText); setEditing(false); }}>
          <textarea value={editText} onChange={(e) => setEditText(e.target.value)} aria-label="Edit prompt" autoFocus />
          <small>Saving replaces turns from here forward</small>
          <div>
            <button type="submit" className="p5-chat-primary" disabled={!editText.trim()}>Save and resend</button>
            <button type="button" className="p5-chat-quiet" onClick={() => setEditing(false)}>Cancel</button>
          </div>
        </form>
      ) : (
        <div className="p5-chat-message-body">
          {isError ? null : isUser ? message.text : message.text ? <MarkdownText text={sanitizeToolLeak(message.text)} /> : message.streaming ? '…' : null}
        </div>
      )}

      {(message.error || (isError && message.text)) && <div className="p5-chat-error" role="alert">{message.error?.message ?? message.text}</div>}

      {message.toolCalls.length > 0 && (
        <details className="p5-chat-tools">
          <summary>Tool activity · {message.toolCalls.length}</summary>
          {message.toolCalls.map((tool) => (
            <details key={tool.id} className="p5-chat-tool-item">
              <summary>{toolLabel(tool.name)}</summary>
              <dl>{argRows(tool.arguments).map((row) => <div key={row.label}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}</dl>
            </details>
          ))}
        </details>
      )}

      {message.approvals.map((approval) => {
        const highRisk = approval.risk.toLowerCase() === 'high';
        const needsConfirm = highRisk && confirmApproval !== approval.id;
        const values = argRows(approval.args);
        return (
          <section key={approval.id} className="p5-chat-approval">
            <div className="p5-chat-approval-head"><strong>Approval Request</strong><span className="p5-chat-risk">{approval.risk} risk</span></div>
            <p>{toolLabel(approval.tool)}</p>
            <dl>{values.map((row) => <div key={row.label}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}</dl>
            {approval.decision ? <small>Decision: {approval.decision}</small> : (
              <div className="p5-chat-approval-actions">
                {needsConfirm ? (
                  <button type="button" className="p5-chat-primary" disabled={approval.submitting} onClick={() => setConfirmApproval(approval.id)}>Allow</button>
                ) : (
                  <button type="button" className="p5-chat-primary" disabled={approval.submitting} onClick={() => { onApproval(approval, true); setConfirmApproval(null); }}>
                    {approval.submitting ? 'Submitting…' : highRisk ? 'Confirm Allow?' : 'Allow'}
                  </button>
                )}
                {confirmApproval === approval.id && <button type="button" className="p5-chat-quiet" onClick={() => setConfirmApproval(null)}>Cancel</button>}
                <button type="button" className="p5-chat-danger" disabled={approval.submitting} onClick={() => onApproval(approval, false)}>Deny</button>
              </div>
            )}
          </section>
        );
      })}

      {message.artifacts.map((artifact) => (
        <section key={artifact.id} className="p5-chat-artifact">
          <div><strong>{artifact.path.split(/[\\/]/).pop() || artifact.id}</strong><small>{artifact.kind}</small></div>
          <button type="button" className="p5-chat-quiet" onClick={() => onPreviewArtifact(artifact)}>Preview in Panel</button>
          <button type="button" className="p5-chat-quiet" onClick={() => onDownloadArtifact(artifact)}>Download</button>
        </section>
      ))}

      {!isUser && !message.streaming && (message.text || isError) && (
        <div className="p5-chat-response-actions">
          {message.text && !isError && <button type="button" className="p5-chat-quiet" onClick={() => void copyText()}>{copied ? 'Copied' : 'Copy'}</button>}
          <button type="button" className="p5-chat-quiet" onClick={() => onRetry(message.id)}>{isError ? 'Retry' : 'Regenerate'}</button>
          {canOpen && <button type="button" className="p5-chat-quiet" onClick={() => onOpenWorkspace(message)}>Open in Workspace</button>}
        </div>
      )}
      {copyError && <small className="p5-chat-error" role="status">Clipboard access is unavailable.</small>}
      {isUser && !editing && (
        <div className="p5-chat-response-actions"><button type="button" className="p5-chat-quiet" onClick={() => setEditing(true)}>Edit prompt</button></div>
      )}
    </article>
  );
};
