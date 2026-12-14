import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  deleteChatSession,
  downloadArtifact,
  getChatSession,
  listChatSessions,
  patchChatSession,
} from '../api/client';
import { useSession } from '../api/sessionStore';
import type { StoredChatMessage } from '../api/sessionStore';
import { BrandMark } from '../components/BrandMark';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { ChatIcon, ChevronDownIcon, SidebarIcon } from '../components/icons';
import { usePinnedScroll } from '../hooks/usePinnedScroll';
import { useModelSelector } from '../ring/useModelSelector';
import type { ArtifactItem, ChatSessionDetail, ChatSessionSummary } from '../types';
import { ChatMessageItem } from './ChatMessageItem';
import { ChatSidebar } from './ChatSidebar';
import { ChatWorkspacePanel, type ChatWorkspaceOutput } from './ChatWorkspacePanel';
import '../styles/chat.css';

const ACTIVE_SESSION_PREFIX = 'maos:chat:session:';
const SESSION_META_KEY = 'maos:chat:session-meta';

interface LocalSessionMeta {
  title?: string;
  pinned?: boolean;
  archived?: boolean;
  updated_at?: string;
}

function newSessionId(): string {
  return typeof window.crypto?.randomUUID === 'function'
    ? window.crypto.randomUUID()
    : `chat_${Date.now()}_${Math.random().toString(36).slice(2, 9)}`;
}

function readActiveSession(botId: string): string | null {
  try { return window.localStorage.getItem(`${ACTIVE_SESSION_PREFIX}${botId}`); } catch { return null; }
}

function writeActiveSession(botId: string, id: string): void {
  try { window.localStorage.setItem(`${ACTIVE_SESSION_PREFIX}${botId}`, id); } catch { /* chat remains usable without storage */ }
}

function loadSessionMeta(): Record<string, LocalSessionMeta> {
  try { return JSON.parse(window.localStorage.getItem(SESSION_META_KEY) ?? '{}') as Record<string, LocalSessionMeta>; }
  catch { return {}; }
}

function relativePathError(path: string): string | null {
  const cleaned = path.trim().replace(/^['"]|['"]$/g, '');
  const normalized = cleaned.replace(/\\/g, '/');
  if (!normalized) return 'Enter a workspace-relative file path.';
  if (normalized.startsWith('/') || /^[a-z]:/i.test(normalized)) return 'Use a workspace-relative path, not an absolute path.';
  if (normalized.split('/').some((part) => part === '..')) return 'Parent-directory paths are not allowed.';
  if (normalized.includes('\0')) return 'The path contains an invalid character.';
  return null;
}

function looksLikePath(value: string): boolean {
  return /[\\/]/.test(value) || /\.[a-z0-9]{1,8}$/i.test(value) || value.startsWith('..');
}

function cleanPromptText(value: string): string {
  return value.replace(/\n\n\[Attachments:.*\]$/s, '').trim();
}

function makeLocalHistory(messages: StoredChatMessage[]): Array<{ role: 'user' | 'assistant'; content: string }> {
  const history = messages
    .filter((message) => !message.error && message.sender !== 'error' && !message.streaming && message.text.trim())
    .slice(-12)
    .map((message) => ({ role: message.sender === 'user' ? 'user' as const : 'assistant' as const, content: message.text }));
  let chars = 0;
  for (let i = history.length - 1; i >= 0; i--) {
    chars += history[i].content.length;
    if (chars > 6000) return history.slice(i + 1);
  }
  return history;
}

function fromPersisted(session: ChatSessionDetail): StoredChatMessage[] {
  return session.messages.map((message) => ({
    id: message.id,
    sender: message.sender === 'user' ? 'user' : 'bot',
    botId: session.bot_id,
    text: message.text,
    thinking: message.thinking,
    attachments: message.attachments ?? [],
    toolCalls: (message.tool_calls ?? []).map((call) => ({
      id: call.id,
      name: call.name,
      arguments: call.arguments && typeof call.arguments === 'object' && !Array.isArray(call.arguments)
        ? call.arguments as Record<string, unknown>
        : { value: call.arguments },
    })),
    approvals: message.approvals ?? [],
    artifacts: message.artifacts ?? [],
    meta: typeof message.meta === 'string' ? message.meta : message.meta ? JSON.stringify(message.meta) : undefined,
  }));
}

function snippetFromMessage(text: string): { title: string; text: string; format: 'code' | 'markdown' } | null {
  const code = text.match(/```[\w-]*\s*\n([\s\S]*?)```/);
  if (code) return { title: 'Code from conversation', text: code[1].trim(), format: 'code' };
  const lines = text.split('\n');
  const start = lines.findIndex((line, index) => line.includes('|') && lines[index + 1]?.match(/^\s*\|?\s*:?-{3,}/));
  if (start >= 0) {
    let end = start + 2;
    while (end < lines.length && lines[end].includes('|')) end++;
    return { title: 'Table from conversation', text: lines.slice(start, end).join('\n'), format: 'markdown' };
  }
  return null;
}

function titleFromMessages(messages: StoredChatMessage[]): string {
  const first = messages.find((message) => message.sender === 'user' && message.text.trim());
  return first ? cleanPromptText(first.text).replace(/\s+/g, ' ').slice(0, 72) || 'New conversation' : 'New conversation';
}

function messageTime(messages: StoredChatMessage[]): string {
  const last = messages[messages.length - 1];
  const stamp = last?.id.match(/(?:^|_)(\d{10,})/);
  return stamp ? new Date(Number(stamp[1])).toISOString() : new Date().toISOString();
}

function downloadFile(name: string, type: string, content: string): void {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export const ChatView: React.FC = () => {
  const {
    bots, botsError, modelsData, selectedBotId, setSelectedBotId, status,
    threads, setThreads, chatSending, chatDraft, setChatDraft, chatAttachments,
    setChatAttachments, sendChatMessage, stopChatRun, decideApproval, markAuthRequired,
  } = useSession();
  const [activeSessionId, setActiveSessionId] = useState(() => readActiveSession(selectedBotId) ?? newSessionId());
  const [temporary, setTemporary] = useState(false);
  const [search, setSearch] = useState('');
  const [showArchived, setShowArchived] = useState(false);
  const [serverSessionsSupported, setServerSessionsSupported] = useState<boolean | null>(null);
  const [serverPersisted, setServerPersisted] = useState(true);
  const [remoteSessions, setRemoteSessions] = useState<ChatSessionSummary[]>([]);
  const [activeSessionSummary, setActiveSessionSummary] = useState<ChatSessionSummary | null>(null);
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [sessionError, setSessionError] = useState<string | null>(null);
  const [localMeta, setLocalMeta] = useState(loadSessionMeta);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [workspaceOpen, setWorkspaceOpen] = useState(false);
  const [workspaceOutput, setWorkspaceOutput] = useState<ChatWorkspaceOutput | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [titleEditing, setTitleEditing] = useState(false);
  const [titleDraft, setTitleDraft] = useState('');
  const [confirmHeaderDelete, setConfirmHeaderDelete] = useState(false);
  const [pathError, setPathError] = useState<string | null>(null);
  const [downloadError, setDownloadError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [attachInput, setAttachInput] = useState('');
  const [contextOpen, setContextOpen] = useState(false);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const sessionRequestRef = useRef(0);
  const modelSel = useModelSelector(modelsData);
  const activeBot = bots.find((bot) => bot.id === selectedBotId) ?? bots[0] ?? null;
  const effectiveBotId = activeBot?.id ?? selectedBotId;
  const currentBotRef = useRef(effectiveBotId);
  const threadKey = temporary ? `tmp:${activeSessionId}` : activeSessionId;
  const messages = threads[threadKey] ?? [];
  const lastMessage = messages[messages.length - 1];
  const scrollSignature = lastMessage
    ? `${lastMessage.id}:${lastMessage.text.length}:${lastMessage.thinking?.length ?? 0}:${lastMessage.toolCalls.length}:${lastMessage.approvals.length}:${lastMessage.artifacts.length}:${lastMessage.streaming ? 1 : 0}`
    : 'empty';
  const { containerRef: messagesScrollRef, onScroll, isPinned, jumpToBottom } = usePinnedScroll<HTMLDivElement>({
    revealDeps: [messages.length, effectiveBotId, threadKey, scrollSignature, chatSending],
  });

  useEffect(() => {
    if (currentBotRef.current === effectiveBotId) return;
    currentBotRef.current = effectiveBotId;
    setActiveSessionSummary(null);
    if (temporary) {
      setActiveSessionId(newSessionId());
      setSidebarOpen(false);
      return;
    }
    const id = readActiveSession(effectiveBotId) ?? newSessionId();
    writeActiveSession(effectiveBotId, id);
    setTemporary(false);
    setActiveSessionId(id);
    setSidebarOpen(false);
  }, [effectiveBotId, temporary]);

  useEffect(() => {
    if (!temporary) writeActiveSession(effectiveBotId, activeSessionId);
  }, [effectiveBotId, activeSessionId, temporary]);

  useEffect(() => {
    try { window.localStorage.setItem(SESSION_META_KEY, JSON.stringify(localMeta)); } catch { /* metadata is optional */ }
  }, [localMeta]);

  useEffect(() => {
    const element = composerRef.current;
    if (!element) return;
    element.style.height = 'auto';
    element.style.height = `${Math.max(32, Math.min(element.scrollHeight, 180))}px`;
  }, [chatDraft]);

  useEffect(() => {
    if (serverSessionsSupported === false) return;
    let cancelled = false;
    setSessionsLoading(true);
    listChatSessions({ q: search.trim() || undefined, archived: showArchived ? 'true' : 'false' })
      .then((result) => {
        if (cancelled) return;
        setServerSessionsSupported(true);
        setServerPersisted(result.persisted);
        setRemoteSessions(result.sessions ?? []);
        setSessionError(null);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        const text = err instanceof Error ? err.message : String(err);
        if (/HTTP 404\b/.test(text)) {
          setServerSessionsSupported(false);
          setServerPersisted(false);
          setSessionError(null);
        } else {
          setSessionError(text);
          if (/HTTP 401\b/.test(text)) markAuthRequired(text);
        }
      })
      .finally(() => { if (!cancelled) setSessionsLoading(false); });
    return () => { cancelled = true; };
  }, [search, showArchived, serverSessionsSupported, messages.length, lastMessage?.id, markAuthRequired]);

  const localSessions = useMemo(() => {
    const ids = new Set(Object.keys(threads).filter((id) => !id.startsWith('tmp:')));
    if (!temporary) ids.add(activeSessionId);
    const rows: ChatSessionSummary[] = [...ids].map((id) => {
      const list = threads[id] ?? [];
      const meta = localMeta[id] ?? {};
      const botId = list[0]?.botId ?? (id === activeSessionId ? effectiveBotId : selectedBotId);
      const title = meta.title || titleFromMessages(list);
      return {
        id,
        bot_id: botId,
        title,
        pinned: Boolean(meta.pinned),
        archived: Boolean(meta.archived),
        updated_at: meta.updated_at || messageTime(list),
        message_count: list.length,
        preview: list.slice().reverse().find((message) => message.text)?.text.slice(0, 96) || botId,
      };
    }).filter((row) => row.message_count > 0 || row.id === activeSessionId);
    const needle = search.trim().toLowerCase();
    return rows.filter((row) => row.archived === showArchived && (
      !needle || row.title.toLowerCase().includes(needle) || (threads[row.id] ?? []).some((message) => message.text.toLowerCase().includes(needle))
    )).sort((a, b) => Number(b.pinned) - Number(a.pinned) || Date.parse(b.updated_at) - Date.parse(a.updated_at));
  }, [threads, localMeta, activeSessionId, effectiveBotId, selectedBotId, temporary, search, showArchived]);

  const sessions = useMemo(() => {
    if (serverSessionsSupported !== true) return localSessions;
    const rows = [...remoteSessions];
    if (!temporary && !rows.some((session) => session.id === activeSessionId) && messages.length > 0) {
      rows.push({
        id: activeSessionId, bot_id: effectiveBotId, title: localMeta[activeSessionId]?.title || titleFromMessages(messages),
        pinned: Boolean(localMeta[activeSessionId]?.pinned), archived: false, updated_at: messageTime(messages),
        message_count: messages.length, preview: lastMessage?.text.slice(0, 96) || effectiveBotId,
      });
    }
    return rows.sort((a, b) => Number(b.pinned) - Number(a.pinned) || Date.parse(b.updated_at) - Date.parse(a.updated_at));
  }, [serverSessionsSupported, localSessions, remoteSessions, temporary, activeSessionId, messages, effectiveBotId, localMeta, lastMessage]);

  const activeSummary = activeSessionSummary?.id === activeSessionId
    ? activeSessionSummary
    : sessions.find((session) => session.id === activeSessionId);
  const currentTitle = localMeta[activeSessionId]?.title || activeSummary?.title || (messages.length ? titleFromMessages(messages) : 'New conversation');
  const approvalAnnouncement = [...messages].reverse().flatMap((message) => message.approvals.filter((approval) => !approval.decision).map((approval) => `${approval.tool} approval required`))[0] ?? '';
  const politeStatus = chatSending ? 'Assistant is responding.' : lastMessage?.error?.message ? `Request failed: ${lastMessage.error.message}` : lastMessage?.sender === 'error' ? `Request failed: ${lastMessage.text}` : lastMessage?.streaming === false && lastMessage?.sender === 'bot' ? 'Response complete.' : '';

  const updateLocalSession = (session: ChatSessionSummary, patch: Partial<ChatSessionSummary>) => {
    setLocalMeta((prev) => ({ ...prev, [session.id]: { ...prev[session.id], ...patch, updated_at: new Date().toISOString() } }));
    setRemoteSessions((prev) => prev.map((item) => item.id === session.id ? { ...item, ...patch } : item));
    setActiveSessionSummary((prev) => prev?.id === session.id ? { ...prev, ...patch } : prev);
  };

  const patchSession = async (session: ChatSessionSummary, patch: { title?: string; pinned?: boolean; archived?: boolean }) => {
    setSessionError(null);
    if (serverSessionsSupported === true) {
      try {
        const result = await patchChatSession(session.id, patch);
        setRemoteSessions((prev) => prev.map((item) => item.id === session.id ? { ...item, ...result.session } : item));
        setActiveSessionSummary((prev) => prev?.id === session.id ? { ...prev, ...result.session } : prev);
        return;
      } catch (err) {
        const text = err instanceof Error ? err.message : String(err);
        setSessionError(text);
        if (/HTTP 401\b/.test(text)) markAuthRequired(text);
        return;
      }
    }
    updateLocalSession(session, patch);
  };

  const refreshCurrentPointer = (botId: string, id: string) => {
    writeActiveSession(botId, id);
    setActiveSessionId(id);
    setTemporary(false);
  };

  const startNewChat = () => {
    const id = newSessionId();
    setActiveSessionSummary(null);
    setActiveSessionId(id);
    if (!temporary) writeActiveSession(effectiveBotId, id);
    setChatDraft('');
    setChatAttachments([]);
    setSessionError(null);
    setSidebarOpen(false);
  };

  const toggleTemporary = (value: boolean) => {
    if (value === temporary) return;
    if (value) {
      setActiveSessionSummary(null);
      setActiveSessionId(newSessionId());
      setTemporary(true);
    } else {
      const id = readActiveSession(effectiveBotId) ?? newSessionId();
      setActiveSessionSummary(null);
      writeActiveSession(effectiveBotId, id);
      setActiveSessionId(id);
      setTemporary(false);
    }
    setChatDraft('');
    setChatAttachments([]);
  };

  const selectSession = async (session: ChatSessionSummary) => {
    sessionRequestRef.current++;
    const requestId = sessionRequestRef.current;
    setActiveSessionSummary(session);
    refreshCurrentPointer(session.bot_id, session.id);
    setSelectedBotId(session.bot_id);
    setSessionError(null);
    setSidebarOpen(false);
    if (serverSessionsSupported !== true) return;
    try {
      const result = await getChatSession(session.id);
      if (requestId !== sessionRequestRef.current) return;
      setThreads((prev) => ({ ...prev, [session.id]: fromPersisted(result.session) }));
    } catch (err) {
      if (requestId !== sessionRequestRef.current) return;
      const text = err instanceof Error ? err.message : String(err);
      setSessionError(text);
      if (/HTTP 401\b/.test(text)) markAuthRequired(text);
    }
  };

  const deleteSession = async (session: ChatSessionSummary) => {
    setSessionError(null);
    if (serverSessionsSupported === true) {
      try { await deleteChatSession(session.id); }
      catch (err) { setSessionError(err instanceof Error ? err.message : String(err)); return; }
      setRemoteSessions((prev) => prev.filter((item) => item.id !== session.id));
    }
    setThreads((prev) => { const next = { ...prev }; delete next[session.id]; return next; });
    setLocalMeta((prev) => { const next = { ...prev }; delete next[session.id]; return next; });
    if (session.id === activeSessionId) { setActiveSessionSummary(null); startNewChat(); }
  };

  const addWorkspacePath = (rawPath: string) => {
    const path = rawPath.trim().replace(/^['"]|['"]$/g, '');
    const invalid = relativePathError(path);
    if (invalid) { setPathError(invalid); return false; }
    setPathError(null);
    setChatAttachments((prev) => prev.includes(path) ? prev : [...prev, path]);
    return true;
  };

  const addAttachmentInput = () => {
    if (addWorkspacePath(attachInput)) setAttachInput('');
  };

  const handleSend = async (event: React.FormEvent) => {
    event.preventDefault();
    if (chatSending || (!chatDraft.trim() && chatAttachments.length === 0)) return;
    const prompt = chatDraft.trim() || 'Please review the attached files.';
    const attached = [...chatAttachments];
    const sessionAtSend = activeSessionId;
    const saved = !temporary;
    const keyAtSend = threadKey;
    if (saved) writeActiveSession(effectiveBotId, activeSessionId);
    setChatDraft('');
    setChatAttachments([]);
    setDownloadError(null);
    const started = await sendChatMessage(effectiveBotId, prompt, attached, {
      model_id: modelSel.selectedModelId,
      enable_thinking: modelSel.enableThinking,
      session_id: sessionAtSend,
      thread_key: keyAtSend,
      temporary: !saved,
    });
    if (!started) {
      setChatDraft((prev) => prev || prompt);
      setChatAttachments((prev) => prev.length ? prev : attached);
    } else if (saved) {
      setLocalMeta((prev) => ({
        ...prev,
        [sessionAtSend]: {
          ...prev[sessionAtSend],
          title: prev[sessionAtSend]?.title || titleFromMessages([...(threads[keyAtSend] ?? []), { id: `u_${Date.now()}`, sender: 'user', botId: effectiveBotId, text: prompt, toolCalls: [], approvals: [], artifacts: [] }]),
          updated_at: new Date().toISOString(),
        },
      }));
    }
  };

  const resendFromUser = async (userMessage: StoredChatMessage, index: number, promptOverride?: string) => {
    const prompt = promptOverride ?? cleanPromptText(userMessage.text);
    if (!prompt) return;
    const before = messages.slice(0, index);
    if (serverSessionsSupported === true && !temporary) {
      try { await patchChatSession(activeSessionId, { truncate_to_count: index }); }
      catch (err) { setSessionError(err instanceof Error ? err.message : String(err)); return; }
    }
    setThreads((prev) => ({ ...prev, [threadKey]: (prev[threadKey] ?? []).slice(0, index) }));
    setChatDraft('');
    const ok = await sendChatMessage(effectiveBotId, prompt, userMessage.attachments ?? [], {
      model_id: modelSel.selectedModelId,
      enable_thinking: modelSel.enableThinking,
      session_id: activeSessionId,
      thread_key: threadKey,
      temporary,
      history: makeLocalHistory(before),
    });
    if (!ok) {
      setChatDraft(prompt);
      setChatAttachments(userMessage.attachments ?? []);
    }
  };

  const retryMessage = (id: string) => {
    const index = messages.findIndex((message) => message.id === id);
    if (index < 0) return;
    const userIndex = messages.slice(0, index).map((message) => message.sender).lastIndexOf('user');
    if (userIndex < 0) return;
    void resendFromUser(messages[userIndex], userIndex);
  };

  const editPrompt = (id: string, prompt: string) => {
    const index = messages.findIndex((message) => message.id === id);
    if (index >= 0) void resendFromUser(messages[index], index, prompt);
  };

  const downloadOneArtifact = async (artifact: ArtifactItem) => {
    const filename = artifact.path.split(/[\\/]/).pop() || `${artifact.id}.${artifact.kind}`;
    try { await downloadArtifact(artifact.id, filename); setDownloadError(null); }
    catch (err) {
      const text = err instanceof Error ? err.message : String(err);
      if (text.includes('HTTP 401')) markAuthRequired(text);
      setDownloadError(text);
    }
  };

  const openMessageOutput = (message: StoredChatMessage) => {
    if (message.artifacts[0]) {
      setWorkspaceOutput({ kind: 'artifact', artifact: message.artifacts[0] });
      setWorkspaceOpen(true);
      return;
    }
    const snippet = snippetFromMessage(message.text);
    if (snippet) { setWorkspaceOutput({ kind: 'text', ...snippet }); setWorkspaceOpen(true); }
  };

  const transcript = messages.map((message) => `## ${message.sender === 'user' ? 'You' : activeBot?.name ?? message.botId}\n\n${message.text}`).join('\n\n---\n\n');
  const deleteCurrent = async () => {
    if (!activeSummary) return;
    await deleteSession(activeSummary);
    setConfirmHeaderDelete(false);
    setMenuOpen(false);
  };

  const handlePaste = (event: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const text = event.clipboardData.getData('text/plain').trim();
    const paths = text.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
    if (!paths.length || !paths.every(looksLikePath)) return;
    event.preventDefault();
    paths.forEach(addWorkspacePath);
  };

  const handleDrop = (event: React.DragEvent) => {
    event.preventDefault();
    setDragging(false);
    const files = Array.from(event.dataTransfer.files);
    if (files.length) {
      for (const file of files) {
        const path = (file as File & { path?: string }).path;
        if (!path) setPathError('This browser does not expose a dropped file path. Paste a workspace-relative path or use the desktop app.');
        else addWorkspacePath(path);
      }
      return;
    }
    const paths = event.dataTransfer.getData('text/plain').split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
    if (paths.length) paths.forEach(addWorkspacePath);
  };

  return (
    <div
      className={`p5-chat ${sidebarOpen ? 'sidebar-open' : ''} ${workspaceOpen ? 'workspace-open' : ''} ${dragging ? 'dragging' : ''}`}
      data-testid="chat-view"
      onDragEnter={(event) => { event.preventDefault(); setDragging(true); }}
      onDragOver={(event) => event.preventDefault()}
      onDragLeave={(event) => { if (event.currentTarget === event.target) setDragging(false); }}
      onDrop={handleDrop}
    >
      <ChatSidebar
        bots={bots}
        activeBotId={effectiveBotId}
        sessions={sessions}
        activeSessionId={temporary ? null : activeSessionId}
        temporary={temporary}
        loading={sessionsLoading && serverSessionsSupported !== false}
        query={search}
        archived={showArchived}
        onNew={startNewChat}
        onTemporaryChange={toggleTemporary}
        onSearch={setSearch}
        onArchivedChange={setShowArchived}
        onBotChange={setSelectedBotId}
        onSelect={(session) => void selectSession(session)}
        onRename={(session, title) => void patchSession(session, { title })}
        onPin={(session) => void patchSession(session, { pinned: !session.pinned })}
        onArchive={(session) => void patchSession(session, { archived: !session.archived })}
        onDelete={(session) => void deleteSession(session)}
      />

      <main className="p5-chat-main">
        <header className="p5-chat-header">
          <button type="button" className="p5-chat-icon-button" onClick={() => setSidebarOpen((open) => !open)} aria-label="Toggle conversations" aria-expanded={sidebarOpen} data-testid="chat-sidebar-toggle"><SidebarIcon size={16} /></button>
          <div className="p5-chat-heading">
            <div className="p5-chat-title-row">
              <ChatIcon size={17} />
              {titleEditing ? (
                <form onSubmit={(event) => { event.preventDefault(); if (activeSummary && titleDraft.trim()) void patchSession(activeSummary, { title: titleDraft.trim() }); else setLocalMeta((prev) => ({ ...prev, [activeSessionId]: { ...prev[activeSessionId], title: titleDraft.trim() } })); setTitleEditing(false); }}>
                  <input autoFocus className="p5-chat-title-input" value={titleDraft} onChange={(event) => setTitleDraft(event.target.value)} onKeyDown={(event) => { if (event.key === 'Escape') setTitleEditing(false); }} aria-label="Conversation title" />
                </form>
              ) : (
                <button type="button" className="p5-chat-title" onClick={() => { setTitleDraft(currentTitle); setTitleEditing(true); }}>{activeBot?.name ?? effectiveBotId} · {currentTitle}</button>
              )}
              {activeBot && <span className="p5-chat-role">{activeBot.model_role}</span>}
              <span className={`p5-chat-badge ${temporary ? 'temporary' : 'saved'}`}>{temporary ? 'Temporary · Not saved to history' : serverPersisted ? 'Saved' : 'Saved in this browser'}</span>
              {status?.model_resident && <span className="p5-chat-model-pill" title="Resident model">{status.model_resident}</span>}
              {chatAttachments.length > 0 && <span className="p5-chat-badge">{chatAttachments.length} attached</span>}
            </div>
            <div className="p5-chat-header-sub">{activeBot?.description ?? botsError ?? 'Select an agent persona'}</div>
          </div>
          <div className="p5-chat-header-actions">
            <button type="button" className="p5-chat-icon-button" onClick={() => setWorkspaceOpen((open) => !open)} aria-expanded={workspaceOpen} aria-label="Toggle workspace panel" data-testid="chat-workspace-toggle">Workspace</button>
            <div className="p5-chat-menu-wrap">
              <button type="button" className="p5-chat-icon-button" aria-label="Conversation actions" aria-haspopup="menu" aria-expanded={menuOpen} onClick={() => setMenuOpen((open) => !open)}>…</button>
              {menuOpen && <div className="p5-chat-menu" role="menu" aria-label="Conversation actions">
                <button role="menuitem" type="button" onClick={() => { downloadFile('conversation.md', 'text/markdown', transcript); setMenuOpen(false); }}>Export Markdown</button>
                <button role="menuitem" type="button" onClick={() => { downloadFile('conversation.json', 'application/json', JSON.stringify({ session_id: activeSessionId, bot_id: effectiveBotId, temporary, messages }, null, 2)); setMenuOpen(false); }}>Export JSON</button>
                <button role="menuitem" type="button" onClick={() => { void navigator.clipboard.writeText(transcript).catch(() => setSessionError('Clipboard access is unavailable.')); setMenuOpen(false); }}>Copy Transcript</button>
                {activeSummary && <button role="menuitem" type="button" onClick={() => { void patchSession(activeSummary, { archived: !activeSummary.archived }); setMenuOpen(false); }}>{activeSummary.archived ? 'Unarchive' : 'Archive'}</button>}
                {chatSending && <button role="menuitem" type="button" onClick={() => { stopChatRun(); setMenuOpen(false); }}>Stop Run</button>}
                <button role="menuitem" type="button" onClick={() => { setWorkspaceOpen((open) => !open); setMenuOpen(false); }}>Workspace panel</button>
                {activeSummary && <button role="menuitem" type="button" className="danger" onClick={() => { setConfirmHeaderDelete(true); setMenuOpen(false); }}>Delete</button>}
              </div>}
            </div>
          </div>
        </header>

        {confirmHeaderDelete && <div className="p5-chat-header-confirm" role="group" aria-label="Confirm conversation deletion"><span>Delete this conversation?</span><button type="button" className="p5-chat-danger" onClick={() => void deleteCurrent()}>Confirm</button><button type="button" className="p5-chat-quiet" onClick={() => setConfirmHeaderDelete(false)}>Cancel</button></div>}
        {(sessionError || downloadError || pathError) && <div className="p5-chat-banner" role="alert">{sessionError || downloadError || pathError}<button type="button" onClick={() => { setSessionError(null); setDownloadError(null); setPathError(null); }}>Dismiss</button></div>}
        {serverSessionsSupported === false && <div className="p5-chat-local-banner">Local browser only (daemon history endpoint unavailable)</div>}
        {serverSessionsSupported === true && !serverPersisted && <div className="p5-chat-local-banner">Daemon history is available for this run but is not persisted.</div>}

        <div className="p5-chat-content">
          <section className="p5-chat-conversation" aria-label="Conversation">
            <div ref={messagesScrollRef} className="p5-chat-timeline" onScroll={onScroll} aria-label="Messages">
              {messages.length === 0 ? (
                <div className="p5-chat-welcome">
                  <div className="p5-chat-brand"><BrandMark size={26} /></div>
                  <span>PRIVATE AGENT WORKSPACE</span>
                  <h2>{activeBot?.name ?? 'Sovereign Mission Chat'}</h2>
                  <p>Ask a question, attach workspace paths, and review tool approvals before they run.</p>
                </div>
              ) : messages.map((message) => {
                const canOpen = message.artifacts.length > 0 || Boolean(snippetFromMessage(message.text));
                return <ChatMessageItem
                  key={message.id}
                  message={message}
                  botName={activeBot?.name ?? message.botId}
                  canOpen={canOpen}
                  onEdit={editPrompt}
                  onRetry={retryMessage}
                  onOpenWorkspace={openMessageOutput}
                  onPreviewArtifact={(artifact) => { setWorkspaceOutput({ kind: 'artifact', artifact }); setWorkspaceOpen(true); }}
                  onDownloadArtifact={(artifact) => void downloadOneArtifact(artifact)}
                  onApproval={(approval, allow) => { if (!approval.submitting) void decideApproval(approval.id, allow).catch(() => {}); }}
                />;
              })}
            </div>
            {!isPinned && messages.length > 0 && (
              <div className="p5-chat-jump-wrap" role="status" aria-label="More messages below">
                <button
                  type="button"
                  className="p5-chat-jump"
                  onClick={jumpToBottom}
                  data-testid="chat-jump-latest"
                  aria-label="Jump to latest messages"
                >
                  <span aria-hidden="true" className="p5-chat-jump-icon">
                    <ChevronDownIcon size={13} />
                  </span>
                  <span>Jump to latest</span>
                </button>
              </div>
            )}
            <div className="p5-chat-live" aria-live="polite" role="status">{politeStatus}</div>
            <div className="p5-chat-live assertive" aria-live="assertive">{approvalAnnouncement}</div>

            <div className="p5-chat-composer-shell">
              {chatAttachments.length > 0 && <div className="p5-chat-attachment-pills">{chatAttachments.map((path) => <span key={path} className="p5-chat-attachment-pill">{path}<button type="button" aria-label={`Remove ${path}`} onClick={() => setChatAttachments((prev) => prev.filter((item) => item !== path))}>×</button></span>)}</div>}
              <div className="p5-chat-handoff-row">
                <span>{temporary ? 'Ephemeral — history stays in this tab · Not saved to history' : 'Saved'}</span>
                <button type="button" className="p5-chat-quiet" data-testid="chat-send-coworkers-btn" disabled={!chatDraft.trim() && messages.length === 0} onClick={() => {
                  const text =
                    chatDraft.trim() ||
                    [...messages].reverse().find((m) => m.sender === 'user' && m.text)?.text ||
                    '';
                  if (!text) return;
                  try { window.localStorage.setItem('maos:cw:draft-prompt', text); } catch { /* keep navigation available */ }
                  window.location.hash = '#/ring';
                }}>Send to Coworkers</button>
              </div>
              <form className="p5-chat-composer" onSubmit={(event) => void handleSend(event)}>
                <textarea
                  ref={composerRef}
                  className="p5-chat-textarea"
                  placeholder={`Message ${activeBot?.name ?? effectiveBotId}…`}
                  value={chatDraft}
                  onChange={(event) => setChatDraft(event.target.value)}
                  onPaste={handlePaste}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
                      event.preventDefault();
                      event.currentTarget.form?.requestSubmit();
                    }
                  }}
                  rows={1}
                  data-testid="chat-prompt-input"
                />
                <button type="button" className="p5-chat-quiet" onClick={() => setContextOpen((open) => !open)} aria-expanded={contextOpen} title="Attach workspace-relative path">+ Context</button>
                {chatSending ? <button type="button" className="p5-chat-danger" onClick={stopChatRun} data-testid="chat-stop-btn">Stop</button> : <button type="submit" className="p5-chat-primary" disabled={!chatDraft.trim() && chatAttachments.length === 0} data-testid="chat-send-btn">Send</button>}
              </form>
              {modelSel.models.length > 0 && <div className="p5-chat-model-controls"><ComposerModelControls
                models={modelSel.models} modelResident={modelSel.modelResident} selectedModelId={modelSel.selectedModelId}
                loadingModelId={modelSel.loadingModelId} enableThinking={modelSel.enableThinking}
                onSelectModel={(id) => void modelSel.selectModel(id)} onToggleThinking={() => void modelSel.toggleThinking()}
                disabled={chatSending} modelError={modelSel.modelError} compact
              /></div>}
              {contextOpen && <div className="p5-chat-path-entry"><label htmlFor="p5-chat-path">Workspace path</label><input id="p5-chat-path" className="p5-chat-input" value={attachInput} onChange={(event) => setAttachInput(event.target.value)} onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); addAttachmentInput(); } }} placeholder="notes.md" /><button type="button" className="p5-chat-quiet" disabled={!attachInput.trim()} onClick={addAttachmentInput}>Attach</button></div>}
            </div>
          </section>
          <ChatWorkspacePanel
            output={workspaceOutput} bot={activeBot} attachments={chatAttachments} open={workspaceOpen}
            onClose={() => setWorkspaceOpen(false)}
            onRemoveAttachment={(path) => setChatAttachments((prev) => prev.filter((item) => item !== path))}
            onAttach={addWorkspacePath}
            onInsertReference={(path) => setChatDraft((prev) => `${prev}${prev ? '\n' : ''}@${path}`)}
          />
        </div>
        {dragging && <div className="p5-chat-drop-overlay" aria-hidden="true">Drop a workspace path or file here</div>}
      </main>
    </div>
  );
};
