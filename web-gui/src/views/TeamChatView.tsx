import { useEffect, useRef, useState } from 'react';
import { downloadArtifact, streamChat, submitApproval } from '../api/client';
import type { BotPersona, ChatThreadMessage } from '../types';

interface Props {
  bots: BotPersona[];
  botsError: string | null;
  onRefreshStatus: () => void;
  onAuthError: () => void;
}

export function TeamChatView({ bots, botsError, onRefreshStatus, onAuthError }: Props) {
  const [selectedBotId, setSelectedBotId] = useState<string>('lead');
  const [threads, setThreads] = useState<Record<string, ChatThreadMessage[]>>({});
  const [draft, setDraft] = useState('');
  const [attachInput, setAttachInput] = useState('');
  const [attachments, setAttachments] = useState<string[]>([]);
  const [sending, setSending] = useState(false);
  const bottomRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (bots.length > 0 && !bots.some((b) => b.id === selectedBotId)) {
      setSelectedBotId(bots[0].id);
    }
  }, [bots, selectedBotId]);

  const activeBot = bots.find((b) => b.id === selectedBotId) ?? bots[0] ?? null;
  const messages = threads[selectedBotId] ?? [];

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'smooth' });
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

  const handleSend = async (e: React.FormEvent) => {
    e.preventDefault();
    const prompt = draft.trim();
    if (!prompt || sending) return;

    const botId = activeBot?.id ?? selectedBotId;
    const now = Date.now();
    const userMsgId = `u_${now}`;
    const botMsgId = `b_${now}`;
    const attached = [...attachments];

    const userMsg: ChatThreadMessage = {
      id: userMsgId,
      sender: 'user',
      botId,
      text:
        attached.length > 0
          ? `${prompt}\n\n[Attachments: ${attached.join(', ')}]`
          : prompt,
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
    setDraft('');
    setAttachments([]);
    setSending(true);

    try {
      await streamChat(botId, prompt, attached, {
        onToken: (delta) => {
          updateBotMessage(botId, botMsgId, (m) => ({
            ...m,
            text: m.text + delta,
          }));
        },
        onToolCall: (tc) => {
          updateBotMessage(botId, botMsgId, (m) => ({
            ...m,
            toolCalls: [...m.toolCalls, tc],
          }));
        },
        onApprovalRequired: (req) => {
          updateBotMessage(botId, botMsgId, (m) => ({
            ...m,
            approvals: [...m.approvals, { ...req }],
          }));
        },
        onArtifact: (art) => {
          updateBotMessage(botId, botMsgId, (m) => ({
            ...m,
            artifacts: [...m.artifacts, art],
          }));
        },
        onDone: (meta) => {
          const parts: string[] = [];
          if (meta.model_used) parts.push(`model:${meta.model_used}`);
          if (typeof meta.audit_seq === 'number') parts.push(`audit:#${meta.audit_seq}`);
          updateBotMessage(botId, botMsgId, (m) => ({
            ...m,
            streaming: false,
            text: m.text || meta.summary || '(completed)',
            meta: parts.join(' · ') || undefined,
          }));
        },
        onError: (err) => {
          if (err.code === 'http_401') {
            onAuthError();
          }
          updateBotMessage(botId, botMsgId, (m) => ({
            ...m,
            sender: 'error',
            streaming: false,
            text: err.message,
            meta: err.code ? `error:${err.code}` : 'error',
          }));
        },
      });
    } catch (err) {
      updateBotMessage(botId, botMsgId, (m) => ({
        ...m,
        sender: 'error',
        streaming: false,
        text: err instanceof Error ? err.message : String(err),
      }));
    } finally {
      setSending(false);
      onRefreshStatus();
    }
  };

  const handleApproval = async (botId: string, msgId: string, aprId: string, allow: boolean) => {
    updateBotMessage(botId, msgId, (m) => ({
      ...m,
      approvals: m.approvals.map((a) => (a.id === aprId ? { ...a, submitting: true } : a)),
    }));
    try {
      await submitApproval(aprId, allow);
      updateBotMessage(botId, msgId, (m) => ({
        ...m,
        approvals: m.approvals.map((a) =>
          a.id === aprId
            ? { ...a, submitting: false, decision: allow ? 'allowed' : 'denied' }
            : a,
        ),
      }));
    } catch (err) {
      updateBotMessage(botId, msgId, (m) => ({
        ...m,
        approvals: m.approvals.map((a) =>
          a.id === aprId ? { ...a, submitting: false } : a,
        ),
        text: `${m.text}\n[Approval error: ${err instanceof Error ? err.message : String(err)}]`,
      }));
    }
  };

  return (
    <div className="chat-layout">
      <aside className="bot-roster" aria-label="Agent Roster">
        <div className="roster-label">Workspace Team</div>
        {bots.length === 0 ? (
          <div className="bot-desc" style={{ padding: '6px' }}>
            {botsError ?? 'Loading configured personas...'}
          </div>
        ) : (
          bots.map((bot) => (
            <button
              key={bot.id}
              type="button"
              className={`bot-card ${bot.id === (activeBot?.id ?? selectedBotId) ? 'active' : ''}`}
              onClick={() => setSelectedBotId(bot.id)}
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
          <div>
            <strong>{activeBot ? activeBot.name : selectedBotId}</strong>
            <div className="bot-desc">
              {activeBot
                ? `Tools: ${activeBot.tools.join(', ') || 'none'}`
                : 'Select a bot persona from the roster'}
            </div>
          </div>
          <span className="pill">{sending ? 'streaming…' : `${messages.length} msgs`}</span>
        </div>

        <div className="messages-scroll">
          {messages.length === 0 ? (
            <div className="panel" style={{ maxWidth: 680 }}>
              <h2>Ready on-device</h2>
              <p className="bot-desc">
                Select a team persona on the left, attach local document paths if needed, and issue a
                task. High-risk tool invocations will pause here for operator Allow / Deny confirmation.
              </p>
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
                      TOOL CALL: <strong>{tc.name}</strong> ({tc.id})
                    </div>
                    <pre className="code-block">{JSON.stringify(tc.arguments, null, 2)}</pre>
                  </div>
                ))}

                {msg.approvals.map((apr) => (
                  <div key={apr.id} className="inline-card approval">
                    <div className="hit-head">
                      <span>APPROVAL REQUIRED · {apr.tool}</span>
                      <span className="pill amber">risk: {apr.risk}</span>
                    </div>
                    <pre className="code-block">{JSON.stringify(apr.args, null, 2)}</pre>
                    {apr.decision ? (
                      <div className="btn-row">
                        <span className={`pill ${apr.decision === 'allowed' ? 'green' : 'red'}`}>
                          Decision: {apr.decision.toUpperCase()}
                        </span>
                      </div>
                    ) : (
                      <div className="btn-row">
                        <button
                          type="button"
                          className="btn allow"
                          disabled={apr.submitting}
                          onClick={() => handleApproval(msg.botId, msg.id, apr.id, true)}
                        >
                          Allow
                        </button>
                        <button
                          type="button"
                          className="btn deny"
                          disabled={apr.submitting}
                          onClick={() => handleApproval(msg.botId, msg.id, apr.id, false)}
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
                    <div key={art.id} className="inline-card artifact">
                      <div>
                        <div>
                          <strong>{filename}</strong>{' '}
                          <span className="role-tag">{art.kind}</span>
                        </div>
                        <div className="bot-desc">
                          {art.path} · sha256: {art.sha256.slice(0, 12)}…
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn primary"
                        onClick={() => void downloadArtifact(art.id, filename)}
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

        <div className="composer" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 8 }}>
          <div className="row">
            <input
              type="text"
              className="input"
              style={{ padding: '6px 10px', fontSize: 12 }}
              placeholder="Optional local file path to attach (e.g. C:\maos\demo\industrial\...)"
              value={attachInput}
              onChange={(e) => setAttachInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  addAttachment();
                }
              }}
            />
            <button type="button" className="btn" onClick={addAttachment}>
              Attach Path
            </button>
          </div>

          {attachments.length > 0 && (
            <div className="row" style={{ flexWrap: 'wrap' }}>
              {attachments.map((path) => (
                <span key={path} className="pill">
                  {path}{' '}
                  <button
                    type="button"
                    aria-label={`Remove ${path}`}
                    style={{
                      background: 'none',
                      border: 'none',
                      color: 'inherit',
                      cursor: 'pointer',
                      marginLeft: 4,
                    }}
                    onClick={() => removeAttachment(path)}
                  >
                    ×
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
            />
            <button type="submit" className="btn primary" disabled={sending || !draft.trim()}>
              {sending ? 'Running…' : 'Send'}
            </button>
          </form>
        </div>
      </section>
    </div>
  );
}
