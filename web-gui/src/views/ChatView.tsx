import React, { useEffect, useRef, useState } from 'react';
import { downloadArtifact } from '../api/client';
import { useSession } from '../api/sessionStore';
import { AlertCircleIcon, CheckCircleIcon, ChatIcon, CloseIcon } from '../components/icons';

export const ChatView: React.FC = () => {
  const {
    bots,
    botsError,
    selectedBotId,
    setSelectedBotId,
    status,
    threads,
    chatSending,
    chatDraft,
    setChatDraft,
    chatAttachments,
    setChatAttachments,
    sendChatMessage,
    stopChatRun,
    decideApproval,
    markAuthRequired,
  } = useSession();

  const [attachInput, setAttachInput] = useState('');
  const [downloadError, setDownloadError] = useState<string | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);

  const activeBot = bots.find((b) => b.id === selectedBotId) ?? bots[0] ?? null;
  const effectiveBotId = activeBot?.id ?? selectedBotId;
  const messages = threads[effectiveBotId] ?? [];

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'auto' });
  }, [messages.length, effectiveBotId]);

  const addAttachment = () => {
    const cleaned = attachInput.trim().replace(/^["']|["']$/g, '');
    if (!cleaned || chatAttachments.includes(cleaned)) return;
    setChatAttachments((prev) => [...prev, cleaned]);
    setAttachInput('');
  };

  const removeAttachment = (target: string) => {
    setChatAttachments((prev) => prev.filter((item) => item !== target));
  };

  const handleSend = async (e: React.FormEvent) => {
    e.preventDefault();
    const prompt = chatDraft.trim();
    if (!prompt || chatSending) return;
    const attached = [...chatAttachments];
    setChatDraft('');
    setChatAttachments([]);
    setDownloadError(null);
    await sendChatMessage(effectiveBotId, prompt, attached);
  };

  const handleApproval = async (aprId: string, allow: boolean) => {
    try {
      await decideApproval(aprId, allow);
    } catch {
      // error text is already recorded onto the thread message by decideApproval
    }
  };

  const handleDownload = async (id: string, filename: string) => {
    setDownloadError(null);
    try {
      await downloadArtifact(id, filename);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired(msg);
      setDownloadError(msg);
    }
  };

  return (
    <div className="chat-layout" data-testid="chat-view">
      <aside className="bot-roster" aria-label="Agent Roster">
        <div className="roster-label">Agent Personas</div>
        {bots.length === 0 ? (
          <div className="bot-desc" style={{ padding: '6px' }}>
            {botsError ?? 'Loading configured personas…'}
          </div>
        ) : (
          bots.map((bot) => (
            <button
              key={bot.id}
              type="button"
              className={`bot-card ${bot.id === effectiveBotId ? 'active' : ''}`}
              onClick={() => setSelectedBotId(bot.id)}
              data-testid={`bot-card-${bot.id}`}
            >
              <div className="bot-head">
                <span>{bot.name}</span>
                <span className="role-tag">{bot.model_role}</span>
              </div>
              <span className="bot-desc">{bot.description}</span>
            </button>
          ))
        )}
      </aside>

      <section className="chat-pane">
        <div className="chat-header">
          <div style={{ minWidth: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <ChatIcon size={15} />
              <strong>{activeBot ? activeBot.name : effectiveBotId}</strong>
              {status?.model_resident && (
                <span className="badge" title="Currently resident model in daemon">
                  {status.model_resident}
                </span>
              )}
            </div>
            <div className="bot-desc" style={{ marginTop: 2 }}>
              {activeBot
                ? `Allowed tools: ${activeBot.tools.join(', ') || 'none'}`
                : 'Select a bot persona from the roster'}
            </div>
          </div>

          <div className="row" style={{ flexShrink: 0 }}>
            {chatSending && (
              <button
                type="button"
                className="btn-deny"
                onClick={stopChatRun}
                data-testid="chat-stop-btn"
              >
                Stop Run
              </button>
            )}
            <span className="pill">{chatSending ? 'streaming…' : `${messages.length} msgs`}</span>
          </div>
        </div>

        <div className="messages-scroll">
          {downloadError && (
            <div className="inline-card approval" role="alert">
              Download error: {downloadError}
            </div>
          )}

          {messages.length === 0 ? (
            <div className="state-box" style={{ maxWidth: 640, alignSelf: 'center', marginTop: 24 }}>
              <ChatIcon size={28} className="state-icon" />
              <div className="state-title">Sovereign Mission Chat Ready</div>
              <p className="state-message">
                Select an on-device agent persona on the left, attach confined workspace file paths
                if needed, and issue a task. Document generation, file writes, and sandbox runs
                pause inline for Allow / Deny confirmation.
              </p>
              <span className="state-badge">
                POST /api/chat · SSE streaming · GET /api/artifacts/&#123;id&#125;
              </span>
            </div>
          ) : (
            messages.map((msg) => (
              <div key={msg.id} className={`msg ${msg.sender}`}>
                <div className="msg-meta">
                  {msg.sender === 'user' ? 'Operator' : activeBot?.name ?? msg.botId}
                  {msg.meta ? ` · ${msg.meta}` : ''}
                  {msg.streaming ? ' · generating…' : ''}
                </div>

                <div>{msg.text || (msg.streaming ? '…' : '')}</div>

                {msg.toolCalls.map((tc) => (
                  <div key={tc.id} className="inline-card">
                    <div className="msg-meta">
                      TOOL CALL · <strong>{tc.name}</strong> ({tc.id})
                    </div>
                    <pre className="code-block">{JSON.stringify(tc.arguments, null, 2)}</pre>
                  </div>
                ))}

                {msg.approvals.map((apr) => (
                  <div key={apr.id} className="inline-card approval" data-testid={`approval-card-${apr.id}`}>
                    <div className="hit-head">
                      <span>APPROVAL REQUIRED · {apr.tool}</span>
                      <span className="status-tag status-pending">risk: {apr.risk}</span>
                    </div>
                    <pre className="code-block">{JSON.stringify(apr.args, null, 2)}</pre>
                    {apr.decision ? (
                      <div className="btn-row">
                        <span
                          className={`status-tag ${
                            apr.decision === 'allowed'
                              ? 'status-done'
                              : apr.decision === 'expired'
                                ? 'status-pending'
                                : 'status-failed'
                          }`}
                          style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}
                        >
                          {apr.decision === 'allowed' ? (
                            <CheckCircleIcon size={11} />
                          ) : (
                            <AlertCircleIcon size={11} />
                          )}
                          Decision: {apr.decision.toUpperCase()}
                        </span>
                      </div>
                    ) : (
                      <div className="btn-row">
                        <button
                          type="button"
                          className="btn-allow"
                          disabled={apr.submitting}
                          onClick={() => void handleApproval(apr.id, true)}
                          data-testid={`approve-allow-${apr.id}`}
                        >
                          Allow
                        </button>
                        <button
                          type="button"
                          className="btn-deny"
                          disabled={apr.submitting}
                          onClick={() => void handleApproval(apr.id, false)}
                          data-testid={`approve-deny-${apr.id}`}
                        >
                          Deny
                        </button>
                      </div>
                    )}
                  </div>
                ))}

                {msg.artifacts.map((art) => {
                  const filename = art.path.split(/[\\/]/).pop() || `${art.id}.${art.kind}`;
                  return (
                    <div key={art.id} className="inline-card artifact" data-testid={`artifact-card-${art.id}`}>
                      <div style={{ minWidth: 0 }}>
                        <div>
                          <strong className="font-mono">{filename}</strong>{' '}
                          <span className="role-tag">{art.kind}</span>
                        </div>
                        <div className="bot-desc font-mono">
                          {art.path} · sha256: {art.sha256.slice(0, 12)}…
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn-primary"
                        onClick={() => void handleDownload(art.id, filename)}
                        data-testid={`download-artifact-${art.id}`}
                      >
                        Download
                      </button>
                    </div>
                  );
                })}
              </div>
            ))
          )}
          <div ref={bottomRef} />
        </div>

        <div className="composer">
          <div className="form-row-responsive">
            <input
              type="text"
              className="input"
              style={{ padding: '6px 10px', fontSize: 12 }}
              placeholder="Optional workspace-confined file path (relative to workspace_root, e.g. notes.md)"
              value={attachInput}
              onChange={(e) => setAttachInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  addAttachment();
                }
              }}
            />
            <button type="button" className="btn-secondary" onClick={addAttachment}>
              Attach Path
            </button>
          </div>

          {chatAttachments.length > 0 && (
            <div className="row" style={{ flexWrap: 'wrap' }}>
              {chatAttachments.map((p) => (
                <span key={p} className="pill">
                  <span>{p}</span>
                  <button
                    type="button"
                    aria-label={`Remove ${p}`}
                    onClick={() => removeAttachment(p)}
                    style={{ display: 'inline-flex', alignItems: 'center' }}
                  >
                    <CloseIcon size={11} />
                  </button>
                </span>
              ))}
            </div>
          )}

          <form className="row" onSubmit={(e) => void handleSend(e)}>
            <input
              type="text"
              className="input"
              placeholder={`Message ${activeBot?.name ?? effectiveBotId}…`}
              value={chatDraft}
              onChange={(e) => setChatDraft(e.target.value)}
              disabled={chatSending}
              data-testid="chat-prompt-input"
            />
            <button
              type="submit"
              className="btn-primary"
              disabled={chatSending || !chatDraft.trim()}
              data-testid="chat-send-btn"
            >
              {chatSending ? 'Running…' : 'Send'}
            </button>
          </form>
        </div>
      </section>
    </div>
  );
};
