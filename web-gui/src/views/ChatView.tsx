import React, { useEffect, useRef, useState } from 'react';
import { downloadArtifact } from '../api/client';
import { useSession } from '../api/sessionStore';
import { AlertCircleIcon, CheckCircleIcon, ChatIcon, CloseIcon } from '../components/icons';

const STARTER_PROMPTS: Record<string, readonly string[]> = {
  lead: [
    'Search the knowledge base for Pump P-12 vibration thresholds and summarize current plant anomalies.',
    'Check expected_findings and list items requiring operator inspection.',
  ],
  analyst: [
    'Use kb_search for P-12 vibration thresholds and compare against recent inspection logs.',
    'Search bearing overheating temperature limits and report exact thresholds.',
  ],
  engineer: [
    'Search maintenance_report_p12 and summarize mechanical observations.',
    'Check HX-201 maintenance findings and diagnostic steps.',
  ],
  'doc-writer': [
    'Search P-12 vibration thresholds and draft a concise engineering inspection memo.',
    'Build an XLSX threshold table comparing Pump P-12 Warning (4.5 mm/s) and Critical (7.1 mm/s) limits.',
  ],
  inspector: [
    'Search pump_p12_inspection_scan and highlight findings flagged for visual review.',
    'Review HX-201 inspection notes and list any low-confidence OCR observations.',
  ],
};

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
  const messagesScrollRef = useRef<HTMLDivElement | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const pinnedToBottomRef = useRef<boolean>(true);
  const prevClientHeightRef = useRef<number>(0);

  const activeBot = bots.find((b) => b.id === selectedBotId) ?? bots[0] ?? null;
  const effectiveBotId = activeBot?.id ?? selectedBotId;
  const messages = threads[effectiveBotId] ?? [];
  const starters = STARTER_PROMPTS[effectiveBotId] ?? STARTER_PROMPTS.lead;
  const lastMsg = messages[messages.length - 1];
  const scrollSignature = lastMsg
    ? `${lastMsg.id}:${lastMsg.text.length}:${lastMsg.toolCalls.length}:${lastMsg.approvals.length}:${lastMsg.artifacts.length}:${lastMsg.streaming ? 1 : 0}`
    : 'empty';

  useEffect(() => {
    pinnedToBottomRef.current = true;
  }, [effectiveBotId]);

  useEffect(() => {
    const raf = requestAnimationFrame(() => {
      const el = messagesScrollRef.current;
      if (el && (pinnedToBottomRef.current || chatSending)) {
        el.scrollTop = el.scrollHeight;
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [messages.length, effectiveBotId, scrollSignature, chatSending]);

  useEffect(() => {
    const container = messagesScrollRef.current;
    if (!container || typeof ResizeObserver === 'undefined') return;
    prevClientHeightRef.current = container.clientHeight;
    const ro = new ResizeObserver(() => {
      prevClientHeightRef.current = container.clientHeight;
      if (pinnedToBottomRef.current) {
        container.scrollTop = container.scrollHeight;
      }
    });
    ro.observe(container);
    return () => ro.disconnect();
  }, []);

  const handleMessagesScroll = () => {
    const el = messagesScrollRef.current;
    if (!el) return;
    if (Math.abs(el.clientHeight - prevClientHeightRef.current) > 2) {
      prevClientHeightRef.current = el.clientHeight;
      return;
    }
    pinnedToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight <= 48;
  };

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
      <aside className="bot-roster glass-panel" aria-label="Agent Roster">
        <div className="roster-header">
          <span className="roster-label">Agent Personas</span>
          <span className="roster-count tabular">{bots.length}</span>
        </div>

        {bots.length === 0 ? (
          <div className="bot-desc" style={{ padding: '8px 6px' }}>
            {botsError ?? 'Loading configured personas…'}
          </div>
        ) : (
          <div className="bot-roster-list">
            {bots.map((bot) => (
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
            ))}
          </div>
        )}
      </aside>

      <section className="chat-pane glass-panel">
        <div className="chat-header">
          <div className="chat-header-info">
            <div className="chat-header-title-row">
              <ChatIcon size={16} />
              <h1 className="view-title" style={{ fontSize: 17 }}>
                {activeBot ? activeBot.name : effectiveBotId}
              </h1>
              {status?.model_resident && (
                <span className="badge" title="Currently resident model in daemon">
                  {status.model_resident}
                </span>
              )}
            </div>
            <div className="bot-desc" title={activeBot ? activeBot.tools.join(', ') : undefined}>
              {activeBot
                ? `${activeBot.tools.length} authorized tools: ${activeBot.tools.join(', ') || 'none'}`
                : 'Select a specialist persona from the roster'}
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
            <span className="pill tabular">{chatSending ? 'Streaming…' : `${messages.length} msgs`}</span>
          </div>
        </div>

        <div
          ref={messagesScrollRef}
          className="messages-scroll"
          onScroll={handleMessagesScroll}
        >
          {downloadError && (
            <div className="inline-card approval" role="alert">
              Download error: {downloadError}
            </div>
          )}

          {messages.length === 0 ? (
            <div className="chat-welcome-stage">
              <div className="state-box glass-inset chat-welcome-box">
                <ChatIcon size={26} className="state-icon" />
                <div className="state-title">
                  {activeBot ? `${activeBot.name} Ready` : 'Sovereign Mission Chat Ready'}
                </div>
                <p className="state-message">
                  Run grounded on-device diagnostics, search local SOPs, or produce verifiable deliverables.
                  Consequential file writes and sandbox executions pause inline for explicit operator approval.
                </p>

                <div className="starter-grid">
                  {starters.map((promptText, idx) => (
                    <button
                      key={idx}
                      type="button"
                      className="starter-chip glass-control"
                      onClick={() => setChatDraft(promptText)}
                    >
                      {promptText}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          ) : (
            messages.map((msg) => (
              <div key={msg.id} className={`msg ${msg.sender}`}>
                <div className="msg-meta">
                  <span>{msg.sender === 'user' ? 'Operator' : activeBot?.name ?? msg.botId}</span>
                  {msg.meta && <span className="tabular"> · {msg.meta}</span>}
                  {msg.streaming && <span> · generating…</span>}
                </div>

                <div className="msg-body">{msg.text || (msg.streaming ? '…' : '')}</div>

                {msg.toolCalls.map((tc) => (
                  <div key={tc.id} className="inline-card glass-inset">
                    <div className="msg-meta">
                      Tool Call · <strong>{tc.name}</strong> ({tc.id})
                    </div>
                    <pre className="code-block">{JSON.stringify(tc.arguments, null, 2)}</pre>
                  </div>
                ))}

                {msg.approvals.map((apr) => (
                  <div key={apr.id} className="inline-card approval" data-testid={`approval-card-${apr.id}`}>
                    <div className="hit-head">
                      <span>Approval Required · {apr.tool}</span>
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
                  const dotIdx = filename.lastIndexOf('.');
                  const hasExt = dotIdx > 0 && dotIdx < filename.length - 1;
                  const stem = hasExt ? filename.slice(0, dotIdx) : filename;
                  const ext = hasExt ? filename.slice(dotIdx) : '';
                  return (
                    <div key={art.id} className="inline-card artifact" data-testid={`artifact-card-${art.id}`}>
                      <div className="artifact-card-meta">
                        <div className="artifact-filename-row">
                          <strong className="artifact-filename font-mono" title={filename}>
                            <span className="artifact-stem">{stem}</span>
                            {ext && <span className="artifact-ext">{ext}</span>}
                          </strong>
                          <span className="role-tag">{art.kind}</span>
                        </div>
                        <div
                          className="bot-desc font-mono artifact-subpath"
                          title={`${art.path} · sha256: ${art.sha256}`}
                        >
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
          <div ref={bottomRef} className="chat-scroll-anchor" aria-hidden="true" />
        </div>

        <div className="composer glass-inset">
          <div className="form-row-responsive">
            <input
              type="text"
              className="input"
              placeholder="Attach confined workspace file path (relative to workspace_root, e.g. notes.md)"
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
