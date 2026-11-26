import React, { useEffect, useRef, useState } from 'react';
import { downloadArtifact, streamChat, submitApproval } from '../api/client';
import { useSession } from '../api/sessionStore';
import { CheckCircleIcon, ChatIcon, CloseIcon } from '../components/icons';
import type { ChatThreadMessage } from '../types';

export const ChatView: React.FC = () => {
  const {
    bots,
    botsError,
    status,
    threads,
    setThreads,
    upsertRun,
    abortControllerRef,
    pushSseEvent,
    refreshCore,
    refreshTelemetry,
    markAuthRequired,
  } = useSession();

  const [selectedBotId, setSelectedBotId] = useState<string>('lead');
  const [draft, setDraft] = useState('');
  const [attachInput, setAttachInput] = useState('');
  const [attachments, setAttachments] = useState<string[]>([]);
  const [sending, setSending] = useState(false);
  const [downloadError, setDownloadError] = useState<string | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (bots.length > 0 && !bots.some((b) => b.id === selectedBotId)) {
      setSelectedBotId(bots[0].id);
    }
  }, [bots, selectedBotId]);

  const activeBot = bots.find((b) => b.id === selectedBotId) ?? bots[0] ?? null;
  const messages = threads[selectedBotId] ?? [];

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'auto' });
  }, [messages.length, selectedBotId]);

  const updateBotMessage = (
    botId: string,
    msgId: string,
    updater: (msg: ChatThreadMessage) => ChatThreadMessage,
  ) => {
    setThreads((prev) => {
      const list = prev[botId] ?? [];
      return {
        ...prev,
        [botId]: list.map((m) => (m.id === msgId ? updater(m) : m)),
      };
    });
  };

  const addAttachment = () => {
    const cleaned = attachInput.trim().replace(/^["']|["']$/g, '');
    if (!cleaned || attachments.includes(cleaned)) return;
    setAttachments((prev) => [...prev, cleaned]);
    setAttachInput('');
  };

  const removeAttachment = (target: string) => {
    setAttachments((prev) => prev.filter((item) => item !== target));
  };

  const handleStop = () => {
    abortControllerRef.current?.abort();
  };

  const handleSend = async (e: React.FormEvent) => {
    e.preventDefault();
    const prompt = draft.trim();
    if (!prompt || sending) return;

    const botId = activeBot?.id ?? selectedBotId;
    const now = Date.now();
    const runId = `run_${now}`;
    const userMsgId = `u_${now}`;
    const botMsgId = `b_${now}`;
    const attached = [...attachments];

    const userMsg: ChatThreadMessage = {
      id: userMsgId,
      sender: 'user',
      botId,
      text: attached.length > 0 ? `${prompt}\n\n[Attachments: ${attached.join(', ')}]` : prompt,
      toolCalls: [],
      approvals: [],
      artifacts: [],
    };

    const botMsg: ChatThreadMessage = {
      id: botMsgId,
      sender: 'bot',
      botId,
      text: '',
      toolCalls: [],
      approvals: [],
      artifacts: [],
      streaming: true,
    };

    setThreads((prev) => ({
      ...prev,
      [botId]: [...(prev[botId] ?? []), userMsg, botMsg],
    }));

    upsertRun(runId, () => ({
      id: runId,
      botId,
      prompt,
      startedAt: new Date(now).toISOString(),
      status: 'running',
      toolCalls: [],
      approvals: [],
      artifacts: [],
    }));
    pushSseEvent('chat_started', `${botId}: ${prompt.slice(0, 80)}`);

    setDraft('');
    setAttachments([]);
    setDownloadError(null);
    setSending(true);

    const controller = new AbortController();
    abortControllerRef.current = controller;

    try {
      await streamChat(
        botId,
        prompt,
        attached,
        {
          onToken: (delta) => {
            updateBotMessage(botId, botMsgId, (m) => ({
              ...m,
              text: m.text + delta,
            }));
          },
          onToolCall: (tc) => {
            pushSseEvent('tool_call', `${tc.name} (${tc.id})`);
            updateBotMessage(botId, botMsgId, (m) => ({
              ...m,
              toolCalls: [...m.toolCalls, tc],
            }));
            upsertRun(runId, (r) =>
              r
                ? { ...r, toolCalls: [...r.toolCalls, tc] }
                : {
                    id: runId,
                    botId,
                    prompt,
                    startedAt: new Date(now).toISOString(),
                    status: 'running',
                    toolCalls: [tc],
                    approvals: [],
                    artifacts: [],
                  },
            );
          },
          onApprovalRequired: (req) => {
            pushSseEvent('approval_required', `${req.tool} (risk:${req.risk})`);
            updateBotMessage(botId, botMsgId, (m) => ({
              ...m,
              approvals: [...m.approvals, { ...req }],
            }));
            upsertRun(runId, (r) =>
              r
                ? {
                    ...r,
                    status: 'waiting_approval',
                    approvals: [...r.approvals, { ...req }],
                  }
                : {
                    id: runId,
                    botId,
                    prompt,
                    startedAt: new Date(now).toISOString(),
                    status: 'waiting_approval',
                    toolCalls: [],
                    approvals: [{ ...req }],
                    artifacts: [],
                  },
            );
            void refreshCore();
          },
          onArtifact: (art) => {
            pushSseEvent('artifact', `${art.id} (${art.path})`);
            updateBotMessage(botId, botMsgId, (m) => ({
              ...m,
              artifacts: [...m.artifacts, art],
            }));
            upsertRun(runId, (r) =>
              r
                ? { ...r, artifacts: [...r.artifacts, art] }
                : {
                    id: runId,
                    botId,
                    prompt,
                    startedAt: new Date(now).toISOString(),
                    status: 'running',
                    toolCalls: [],
                    approvals: [],
                    artifacts: [art],
                  },
            );
            void refreshTelemetry();
          },
          onDone: (meta) => {
            const parts: string[] = [];
            if (meta.model_used) parts.push(`model:${meta.model_used}`);
            if (typeof meta.audit_seq === 'number') parts.push(`audit:#${meta.audit_seq}`);
            pushSseEvent('chat_done', parts.join(' ') || 'completed');
            updateBotMessage(botId, botMsgId, (m) => ({
              ...m,
              streaming: false,
              text: m.text || meta.summary || '(completed)',
              meta: parts.join(' · ') || undefined,
            }));
            upsertRun(runId, (r) =>
              r
                ? {
                    ...r,
                    status: 'completed',
                    finishedAt: new Date().toISOString(),
                    modelUsed: meta.model_used,
                    auditSeq: meta.audit_seq,
                  }
                : {
                    id: runId,
                    botId,
                    prompt,
                    startedAt: new Date(now).toISOString(),
                    finishedAt: new Date().toISOString(),
                    status: 'completed',
                    toolCalls: [],
                    approvals: [],
                    artifacts: [],
                    modelUsed: meta.model_used,
                    auditSeq: meta.audit_seq,
                  },
            );
          },
          onError: (err) => {
            if (err.code === 'http_401') {
              markAuthRequired();
            }
            pushSseEvent('chat_error', `${err.code ?? 'error'}: ${err.message}`);
            updateBotMessage(botId, botMsgId, (m) => ({
              ...m,
              sender: 'error',
              streaming: false,
              text: err.message,
              meta: err.code ? `error:${err.code}` : 'error',
            }));
            upsertRun(runId, (r) =>
              r
                ? {
                    ...r,
                    status: 'failed',
                    finishedAt: new Date().toISOString(),
                    error: err.message,
                  }
                : {
                    id: runId,
                    botId,
                    prompt,
                    startedAt: new Date(now).toISOString(),
                    finishedAt: new Date().toISOString(),
                    status: 'failed',
                    toolCalls: [],
                    approvals: [],
                    artifacts: [],
                    error: err.message,
                  },
            );
          },
        },
        controller.signal,
      );
    } catch (err) {
      const aborted = err instanceof DOMException && err.name === 'AbortError';
      const msg = aborted
        ? 'Cancelled by operator.'
        : err instanceof Error
          ? err.message
          : String(err);
      pushSseEvent(aborted ? 'chat_cancelled' : 'chat_error', msg);
      updateBotMessage(botId, botMsgId, (m) => ({
        ...m,
        sender: aborted ? 'bot' : 'error',
        streaming: false,
        text: m.text ? `${m.text}\n\n[${msg}]` : msg,
        meta: aborted ? 'cancelled' : 'error',
      }));
      upsertRun(runId, (r) =>
        r
          ? {
              ...r,
              status: aborted ? 'cancelled' : 'failed',
              finishedAt: new Date().toISOString(),
              error: aborted ? undefined : msg,
            }
          : {
              id: runId,
              botId,
              prompt,
              startedAt: new Date(now).toISOString(),
              finishedAt: new Date().toISOString(),
              status: aborted ? 'cancelled' : 'failed',
              toolCalls: [],
              approvals: [],
              artifacts: [],
              error: aborted ? undefined : msg,
            },
      );
    } finally {
      abortControllerRef.current = null;
      setSending(false);
      void refreshCore();
      void refreshTelemetry();
    }
  };

  const handleApproval = async (botId: string, msgId: string, aprId: string, allow: boolean) => {
    updateBotMessage(botId, msgId, (m) => ({
      ...m,
      approvals: m.approvals.map((a) => (a.id === aprId ? { ...a, submitting: true } : a)),
    }));
    try {
      await submitApproval(aprId, allow);
      pushSseEvent('approval_decision', `${aprId} -> ${allow ? 'ALLOWED' : 'DENIED'}`);
      updateBotMessage(botId, msgId, (m) => ({
        ...m,
        approvals: m.approvals.map((a) =>
          a.id === aprId
            ? { ...a, submitting: false, decision: allow ? 'allowed' : 'denied' }
            : a,
        ),
      }));
      void refreshCore();
    } catch (err) {
      updateBotMessage(botId, msgId, (m) => ({
        ...m,
        approvals: m.approvals.map((a) => (a.id === aprId ? { ...a, submitting: false } : a)),
        text: `${m.text}\n[Approval error: ${err instanceof Error ? err.message : String(err)}]`,
      }));
    }
  };

  const handleDownload = async (id: string, filename: string) => {
    setDownloadError(null);
    try {
      await downloadArtifact(id, filename);
    } catch (err) {
      setDownloadError(err instanceof Error ? err.message : String(err));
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
              className={`bot-card ${bot.id === (activeBot?.id ?? selectedBotId) ? 'active' : ''}`}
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
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <ChatIcon size={15} />
              <strong>{activeBot ? activeBot.name : selectedBotId}</strong>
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
            {sending && (
              <button
                type="button"
                className="btn-deny"
                onClick={handleStop}
                data-testid="chat-stop-btn"
              >
                Stop Run
              </button>
            )}
            <span className="pill">{sending ? 'streaming…' : `${messages.length} msgs`}</span>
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
                Select an on-device agent persona on the left, attach confined workspace or KB
                document paths if needed, and issue a task. Document generation, file writes, and
                sandbox runs pause inline for Allow / Deny confirmation.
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
                            apr.decision === 'allowed' ? 'status-done' : 'status-failed'
                          }`}
                        >
                          <CheckCircleIcon size={11} /> Decision: {apr.decision.toUpperCase()}
                        </span>
                      </div>
                    ) : (
                      <div className="btn-row">
                        <button
                          type="button"
                          className="btn-allow"
                          disabled={apr.submitting}
                          onClick={() => void handleApproval(msg.botId, msg.id, apr.id, true)}
                          data-testid={`approve-allow-${apr.id}`}
                        >
                          Allow
                        </button>
                        <button
                          type="button"
                          className="btn-deny"
                          disabled={apr.submitting}
                          onClick={() => void handleApproval(msg.botId, msg.id, apr.id, false)}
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
          <div className="row">
            <input
              type="text"
              className="input"
              style={{ padding: '6px 10px', fontSize: 12 }}
              placeholder="Optional confined file path to attach (e.g. C:\maos\demo\industrial\...)"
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

          {attachments.length > 0 && (
            <div className="row" style={{ flexWrap: 'wrap' }}>
              {attachments.map((p) => (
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
              placeholder={`Message ${activeBot?.name ?? selectedBotId}…`}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              disabled={sending}
              data-testid="chat-prompt-input"
            />
            <button
              type="submit"
              className="btn-primary"
              disabled={sending || !draft.trim()}
              data-testid="chat-send-btn"
            >
              {sending ? 'Running…' : 'Send'}
            </button>
          </form>
        </div>
      </section>
    </div>
  );
};
