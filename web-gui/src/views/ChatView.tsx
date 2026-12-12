import React, { useEffect, useRef, useState } from 'react';
import { downloadArtifact } from '../api/client';
import { useSession } from '../api/sessionStore';
import { BrandMark } from '../components/BrandMark';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { MarkdownText } from '../components/MarkdownText';
import { sanitizeToolLeak } from '../utils/sanitizeToolLeak';
import { AlertCircleIcon, ChatIcon, CheckCircleIcon, ChevronRightIcon, CloseIcon } from '../components/icons';
import { useModelSelector } from '../ring/useModelSelector';

const STARTER_PROMPTS: Record<string, readonly string[]> = {
  lead: [
    'Summarize my recent documents and highlight open action items.',
    'Draft a plan for this week based on my current priorities.',
  ],
  analyst: [
    'Summarize the data I attached and surface the key trends.',
    'Compare the figures in these documents and flag discrepancies.',
  ],
  engineer: [
    'Summarize this code or design note and list risks.',
    'Compare two approaches and note the trade-offs.',
  ],
  'doc-writer': [
    'Draft a concise summary of recent findings for the team.',
    'Write a polite follow-up email about next steps.',
  ],
  inspector: [
    'Check my recent documents for inconsistencies and missing details.',
    'Review the attached file and list anything that needs attention.',
  ],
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

function argRows(args: Record<string, unknown>): Array<{ label: string; value: string }> {
  const rows: Array<{ label: string; value: string }> = [];
  const push = (label: string, value: unknown) => {
    if (typeof value === 'string' && value.trim()) rows.push({ label, value });
    else if (typeof value === 'number' || typeof value === 'boolean') {
      rows.push({ label, value: String(value) });
    } else if (Array.isArray(value) && value.length > 0) {
      rows.push({ label, value: value.map((v) => String(v)).join(' ') });
    } else if (value && typeof value === 'object') {
      for (const [sub, subVal] of Object.entries(value as Record<string, unknown>)) {
        push(`${label}.${sub}`, subVal);
      }
    }
  };
  for (const [key, value] of Object.entries(args ?? {})) push(key, value);
  return rows;
}

function formatArgValue(v: unknown): string {
  if (typeof v === 'string') return v;
  if (typeof v === 'number' || typeof v === 'boolean') return String(v);
  if (Array.isArray(v)) return v.map((x) => String(x)).join(' ');
  if (v && typeof v === 'object') return `${Object.keys(v).length} fields`;
  return '';
}

export const ChatView: React.FC = () => {
  const {
    bots,
    botsError,
    modelsData,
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
    resetChatThread,
    stopChatRun,
    decideApproval,
    markAuthRequired,
  } = useSession();

  const [attachInput, setAttachInput] = useState('');
  const [contextOpen, setContextOpen] = useState(false);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [downloadError, setDownloadError] = useState<string | null>(null);
  const messagesScrollRef = useRef<HTMLDivElement | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const pinnedToBottomRef = useRef<boolean>(true);
  const prevClientHeightRef = useRef<number>(0);

  useEffect(() => {
    const el = composerRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.max(28, Math.min(el.scrollHeight, 160))}px`;
  }, [chatDraft]);

  const modelSel = useModelSelector(modelsData);
  const activeBot = bots.find((b) => b.id === selectedBotId) ?? bots[0] ?? null;
  const effectiveBotId = activeBot?.id ?? selectedBotId;
  const messages = threads[effectiveBotId] ?? [];
  const starters = STARTER_PROMPTS[effectiveBotId] ?? STARTER_PROMPTS.lead;
  const lastMsg = messages[messages.length - 1];
  const scrollSignature = lastMsg
    ? `${lastMsg.id}:${lastMsg.text.length}:${lastMsg.thinking?.length ?? 0}:${lastMsg.toolCalls.length}:${lastMsg.approvals.length}:${lastMsg.artifacts.length}:${lastMsg.streaming ? 1 : 0}`
    : 'empty';

  useEffect(() => {
    pinnedToBottomRef.current = true;
    setToolsOpen(false);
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
    await sendChatMessage(effectiveBotId, prompt, attached, {
      model_id: modelSel.selectedModelId,
      enable_thinking: modelSel.enableThinking,
    });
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
      <aside className="bot-roster surface-card" aria-label="Agent Roster">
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

      <section className="chat-pane surface-card">
        <div className="chat-header">
          <div className="chat-header-info">
            <div className="chat-header-title-row">
              <ChatIcon size={16} className="chat-header-icon" />
              <h1 className="chat-header-title">
                {activeBot ? activeBot.name : effectiveBotId}
              </h1>
              {status?.model_resident && (
                <span className="badge" title="Currently resident model in daemon">
                  {status.model_resident}
                </span>
              )}
            </div>
            <div className="bot-desc">
              {activeBot?.description ?? 'Select a specialist persona from the roster'}
            </div>
          </div>

          <div className="row" style={{ flexShrink: 0 }}>
            {messages.length > 0 && (
              <button
                type="button"
                className="pill pill-interactive"
                onClick={() => {
                  resetChatThread(effectiveBotId);
                  setChatDraft('');
                }}
                title="Clear this conversation and start fresh"
                data-testid="chat-new-btn"
              >
                New Chat
              </button>
            )}
            {activeBot && activeBot.tools.length > 0 && (
              <button
                type="button"
                className={`pill pill-interactive tabular ${toolsOpen ? 'active' : ''}`}
                onClick={() => setToolsOpen((prev) => !prev)}
                aria-expanded={toolsOpen}
                title={activeBot.tools.join(', ')}
              >
                {activeBot.tools.length} tools
              </button>
            )}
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
            {(chatSending || messages.length > 0) && (
              <span className="pill tabular">
                {chatSending ? 'Streaming…' : `${messages.length} msgs`}
              </span>
            )}
          </div>
        </div>

        {toolsOpen && activeBot && (
          <div className="chat-tools-drawer">
            <span className="chat-tools-label">Authorized tools</span>
            <div className="chat-tools-list">
              {activeBot.tools.map((tool) => (
                <code key={tool} className="inline-code">
                  {tool}
                </code>
              ))}
            </div>
          </div>
        )}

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
              <div className="chat-welcome-inner">
                <div className="chat-welcome-emblem">
                  <BrandMark size={24} />
                </div>
                <span className="chat-welcome-eyebrow font-mono">
                  {activeBot ? `${activeBot.model_role.toUpperCase()} AGENT` : 'SOVEREIGN WORKBENCH'}
                </span>
                <h2 className="chat-welcome-title">
                  {activeBot ? activeBot.name : 'Sovereign Mission Chat'}
                </h2>
                <p className="chat-welcome-sub">
                  Ask questions, draft documents, and coordinate tasks with approval-gated tools.
                </p>

                <div className="starter-grid">
                  {starters.map((promptText, idx) => (
                    <button
                      key={idx}
                      type="button"
                      className="starter-chip"
                      onClick={() => setChatDraft(promptText)}
                    >
                      <span className="starter-chip-body">
                        <span className="starter-chip-idx font-mono">0{idx + 1}</span>
                        <span className="starter-chip-text">{promptText}</span>
                      </span>
                      <span className="starter-chip-cue" aria-hidden="true"><ChevronRightIcon size={13} /></span>
                    </button>
                  ))}
                </div>
              </div>
            </div>
          ) : (
            messages.map((msg, msgIdx) => (
              <div key={msg.id} className={`msg ${msg.sender}`}>
                <div className="msg-meta">
                  <span>{msg.sender === 'user' ? 'Operator' : activeBot?.name ?? msg.botId}</span>
                  {msg.meta && <span className="tabular"> · {msg.meta}</span>}
                  {msg.streaming && <span> · generating…</span>}
                </div>

                {msg.thinking && (
                  <details className="chat-thinking-box" open={Boolean(msg.streaming && !msg.text)}>
                    <summary className="chat-thinking-summary">
                      <span
                        className={`composer-model-dot ${msg.streaming && !msg.text ? 'loading' : 'resident'}`}
                        aria-hidden="true"
                      />
                      <span>{msg.streaming && !msg.text ? 'Thinking…' : 'Thought Process'}</span>
                    </summary>
                    <div className="chat-thinking-body">{msg.thinking}</div>
                  </details>
                )}

                <div className="msg-body">
                  {msg.text ? (
                    msg.sender === 'user' ? (
                      <span style={{ whiteSpace: 'pre-wrap' }}>{msg.text}</span>
                    ) : (
                      <MarkdownText text={sanitizeToolLeak(msg.text)} />
                    )
                  ) : msg.streaming ? (
                    '…'
                  ) : (
                    ''
                  )}
                </div>

                {msg.error && (
                  <div className="inline-card approval chat-error-card" role="alert">
                    <div className="hit-head">
                      <span className="hit-title">
                        <AlertCircleIcon size={14} /> {msg.error.message}
                      </span>
                      <button
                        type="button"
                        className="btn-secondary"
                        onClick={() => {
                          const prevUser = [...messages.slice(0, msgIdx)]
                            .reverse()
                            .find((m) => m.sender === 'user');
                          if (!prevUser) return;
                          const retryPrompt = prevUser.text.replace(/\n\n\[Attachments:.*\]$/s, '');
                          void sendChatMessage(
                            effectiveBotId,
                            retryPrompt,
                            prevUser.attachments ?? [],
                          );
                        }}
                      >
                        Retry
                      </button>
                    </div>
                  </div>
                )}

                {msg.toolCalls.map((tc) => {
                  const isExpanded = Boolean(expandedTools[tc.id]);
                  const argPairs = Object.entries(tc.arguments ?? {});
                  const argSummary = argPairs
                    .map(([k, v]) => `${k}: ${formatArgValue(v)}`)
                    .join(' · ');
                  const detailRows = argRows(tc.arguments ?? {});
                  return (
                    <div key={tc.id} className="inline-card tool-call-card surface-inset">
                      <button
                        type="button"
                        className="tool-call-toggle"
                        onClick={() =>
                          setExpandedTools((prev) => ({ ...prev, [tc.id]: !prev[tc.id] }))
                        }
                        aria-expanded={isExpanded}
                      >
                        <span className="tool-call-summary">
                          <span className="tool-call-badge" title={tc.name}>{plainToolLabel(tc.name)}</span>
                          {argSummary && <span className="tool-call-arg font-mono">{argSummary}</span>}
                        </span>
                        <span
                          className={`tool-call-chevron ${isExpanded ? 'open' : ''}`}
                          aria-hidden="true"
                        >
                          <ChevronRightIcon size={13} />
                        </span>
                      </button>
                      {isExpanded &&
                        (detailRows.length > 0 ? (
                          <pre className="code-block">
                            {detailRows.map((r) => `${r.label}: ${r.value}`).join('\n')}
                          </pre>
                        ) : (
                          <div className="text-muted" style={{ fontSize: 12 }}>
                            No arguments.
                          </div>
                        ))}
                    </div>
                  );
                })}

                {msg.approvals.map((apr) => (
                  <div key={apr.id} className="inline-card approval" data-testid={`approval-card-${apr.id}`}>
                    <div className="hit-head">
                      <span title={apr.tool}>Approval Required · {plainToolLabel(apr.tool)}</span>
                      <span className="status-tag status-pending">risk: {apr.risk}</span>
                    </div>
                    <pre className="code-block">
                      {argRows(apr.args ?? {})
                        .map((r) => `${r.label}: ${r.value}`)
                        .join('\n')}
                    </pre>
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
                        className="btn-secondary"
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

        <div className="composer-shell">
          {chatAttachments.length > 0 && (
            <div className="composer-chips">
              {chatAttachments.map((p) => (
                <span key={p} className="pill">
                  <span className="font-mono">{p}</span>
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

          <div className="chat-handoff-row" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12, padding: '0 4px 6px' }}>
            <span className="text-muted" style={{ fontSize: 12 }}>
              Ephemeral — history stays in this tab
            </span>
            <button
              type="button"
              className="btn-secondary"
              data-testid="chat-send-coworkers-btn"
              disabled={!chatDraft.trim() && messages.length === 0}
              onClick={() => {
                const text =
                  chatDraft.trim() ||
                  [...messages].reverse().find((m) => m.sender === 'bot' && m.text)?.text ||
                  [...messages].reverse().find((m) => m.sender === 'user')?.text ||
                  '';
                if (!text) return;
                try {
                  window.localStorage.setItem('maos:cw:draft-prompt', text);
                } catch {
                  // storage unavailable: still switch views
                }
                window.location.hash = '#/ring';
              }}
            >
              Send to Coworkers
            </button>
          </div>

          <form className="composer-main-row" onSubmit={(e) => void handleSend(e)}>
            <textarea
              ref={composerRef}
              className="composer-input"
              placeholder={`Message ${activeBot?.name ?? effectiveBotId}…`}
              value={chatDraft}
              onChange={(e) => setChatDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault();
                  e.currentTarget.form?.requestSubmit();
                }
              }}
              rows={1}
              data-testid="chat-prompt-input"
            />
            <button
              type="button"
              className={`composer-context-toggle ${contextOpen || chatAttachments.length > 0 ? 'active' : ''}`}
              onClick={() => setContextOpen((prev) => !prev)}
              aria-expanded={contextOpen || chatAttachments.length > 0}
              title="Attach relative workspace file path"
            >
              + Context
            </button>
            <button
              type="submit"
              className="btn-primary"
              disabled={chatSending || !chatDraft.trim()}
              data-testid="chat-send-btn"
            >
              {chatSending ? 'Running…' : 'Send'}
            </button>
          </form>

          {modelSel.models.length > 0 && (
            <div className="composer-toolbar">
              <ComposerModelControls
                models={modelSel.models}
                modelResident={modelSel.modelResident}
                selectedModelId={modelSel.selectedModelId}
                loadingModelId={modelSel.loadingModelId}
                enableThinking={modelSel.enableThinking}
                onSelectModel={(id) => void modelSel.selectModel(id)}
                onToggleThinking={() => void modelSel.toggleThinking()}
                disabled={chatSending}
                modelError={modelSel.modelError}
              />
            </div>
          )}

          {(contextOpen || chatAttachments.length > 0) && (
            <div className="composer-attach-row">
              <span className="composer-attach-label">Context Path</span>
              <input
                type="text"
                className="composer-attach-input font-mono"
                placeholder="Relative workspace path (e.g. notes.md)"
                value={attachInput}
                onChange={(e) => setAttachInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    addAttachment();
                  }
                }}
              />
              <button
                type="button"
                className="composer-attach-btn"
                onClick={addAttachment}
                disabled={!attachInput.trim()}
              >
                Attach
              </button>
            </div>
          )}
        </div>
      </section>
    </div>
  );
};
