import React, { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react';
import {
  bootstrapSessionToken,
  clearSessionToken,
  fetchApprovals,
  fetchArtifacts,
  fetchAudit,
  fetchBots,
  fetchHealth,
  fetchKbStatus,
  fetchModels,
  fetchNetmon,
  fetchStatus,
  getSessionToken,
  setSessionToken,
  streamChat,
  submitApproval,
} from './client';
import type {
  ApprovalItem,
  ArtifactItem,
  AuditEvent,
  BotPersona,
  ChatThreadMessage,
  DaemonStatus,
  HealthResponse,
  KbStatus,
  LiveSessionRun,
  LoadModelResponse,
  ModelsResponse,
  NetmonSnapshot,
  SessionEventEntry,
} from '../types';

function extractErrMsg(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export type StoredChatMessage = ChatThreadMessage & {
  error?: { code?: string; message: string };
  attachments?: string[];
};

const CHAT_THREADS_STORAGE_KEY = 'maos:chat:threads';
const CHAT_SESSION_PREFIX = 'maos:chat:session:';
const CHAT_HISTORY_MAX_MESSAGES = 12;
const CHAT_HISTORY_MAX_CHARS = 6000;

function chatSessionStorageKey(botId: string): string {
  return `${CHAT_SESSION_PREFIX}${botId}`;
}

function getOrCreateChatSessionId(botId: string): string {
  try {
    const existing = window.localStorage.getItem(chatSessionStorageKey(botId));
    if (existing) return existing;
    const created =
      typeof window.crypto?.randomUUID === 'function'
        ? window.crypto.randomUUID()
        : `chat_${Date.now()}_${Math.random().toString(36).slice(2, 10)}`;
    window.localStorage.setItem(chatSessionStorageKey(botId), created);
    return created;
  } catch {
    return `chat_${botId}`;
  }
}

function loadStoredThreads(): Record<string, StoredChatMessage[]> {
  try {
    const raw = window.localStorage.getItem(CHAT_THREADS_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, StoredChatMessage[]>;
    const out: Record<string, StoredChatMessage[]> = {};
    for (const [botId, list] of Object.entries(parsed)) {
      if (!Array.isArray(list)) continue;
      const sessionId = window.localStorage.getItem(chatSessionStorageKey(botId)) ?? botId;
      out[sessionId] = list
        .filter((m) => m && typeof m.id === 'string' && typeof m.text === 'string')
        .slice(-60)
        .map((m) => ({ ...m, streaming: false }));
    }
    return out;
  } catch {
    return {};
  }
}

function buildChatHistory(
  thread: StoredChatMessage[] | undefined,
): Array<{ role: 'user' | 'assistant'; content: string }> {
  const completed = (thread ?? []).filter(
    (m) => !m.error && m.sender !== 'error' && !m.streaming && m.text.trim(),
  );
  const picked: Array<{ role: 'user' | 'assistant'; content: string }> = [];
  let total = 0;
  for (let i = completed.length - 1; i >= 0 && picked.length < CHAT_HISTORY_MAX_MESSAGES; i--) {
    const m = completed[i];
    const content = m.text;
    if (total + content.length > CHAT_HISTORY_MAX_CHARS && picked.length > 0) break;
    total += content.length;
    picked.unshift({ role: m.sender === 'user' ? 'user' : 'assistant', content });
  }
  return picked;
}

interface SessionContextValue {
  token: string;
  authNeeded: boolean;
  authError: string | null;
  saveToken: (raw: string) => void;
  markAuthRequired: (msg?: string) => void;

  health: HealthResponse | null;
  apiOnline: boolean | null;
  status: DaemonStatus | null;
  statusError: string | null;

  bots: BotPersona[];
  botsError: string | null;
  selectedBotId: string;
  setSelectedBotId: (botId: string) => void;

  pendingApprovals: ApprovalItem[];
  approvalsError: string | null;
  artifacts: ArtifactItem[];
  artifactsError: string | null;
  modelsData: ModelsResponse | null;
  modelsError: string | null;
  kbStatus: KbStatus | null;
  kbStatusError: string | null;
  netmon: NetmonSnapshot | null;
  netmonError: string | null;
  auditEvents: AuditEvent[];
  auditError: string | null;
  telemetryLoaded: boolean;

  threads: Record<string, StoredChatMessage[]>;
  setThreads: React.Dispatch<React.SetStateAction<Record<string, StoredChatMessage[]>>>;
  resetChatThread: (botId: string) => void;
  chatSending: boolean;
  chatDraft: string;
  setChatDraft: React.Dispatch<React.SetStateAction<string>>;
  chatAttachments: string[];
  setChatAttachments: React.Dispatch<React.SetStateAction<string[]>>;
  sendChatMessage: (
    botId: string,
    prompt: string,
    attachments: string[],
    modelOptions?: {
      model_id?: string | null;
      enable_thinking?: boolean;
      session_id?: string;
      thread_key?: string;
      temporary?: boolean;
      history?: Array<{ role: 'user' | 'assistant'; content: string }>;
    },
  ) => Promise<boolean>;
  stopChatRun: () => void;
  decideApproval: (aprId: string, allow: boolean) => Promise<void>;

  runs: LiveSessionRun[];
  upsertRun: (id: string, updater: (prev: LiveSessionRun | undefined) => LiveSessionRun) => void;
  abortControllerRef: React.MutableRefObject<AbortController | null>;

  sseEvents: SessionEventEntry[];
  pushSseEvent: (kind: string, detail: string) => void;

  refreshCore: () => Promise<void>;
  refreshTelemetry: () => Promise<void>;
  refreshAudit: () => Promise<AuditEvent[]>;
  refreshArtifacts: () => Promise<ArtifactItem[]>;
  refreshModels: () => Promise<ModelsResponse | null>;
  applyLoadedModel: (resp: LoadModelResponse) => void;
  refreshNetmon: () => Promise<NetmonSnapshot | null>;
  refreshApprovals: () => Promise<ApprovalItem[]>;
}

const SessionContext = createContext<SessionContextValue | null>(null);

export const SessionProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [token, setToken] = useState<string>(() => bootstrapSessionToken());
  const [authNeeded, setAuthNeeded] = useState<boolean>(() => !getSessionToken());
  const [authError, setAuthError] = useState<string | null>(null);

  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [apiOnline, setApiOnline] = useState<boolean | null>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);

  const [bots, setBots] = useState<BotPersona[]>([]);
  const [botsError, setBotsError] = useState<string | null>(null);
  const [selectedBotId, setSelectedBotId] = useState<string>('lead');

  const [pendingApprovals, setPendingApprovals] = useState<ApprovalItem[]>([]);
  const [approvalsError, setApprovalsError] = useState<string | null>(null);
  const [artifacts, setArtifacts] = useState<ArtifactItem[]>([]);
  const [artifactsError, setArtifactsError] = useState<string | null>(null);
  const [modelsData, setModelsData] = useState<ModelsResponse | null>(null);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [kbStatus, setKbStatus] = useState<KbStatus | null>(null);
  const [kbStatusError, setKbStatusError] = useState<string | null>(null);
  const [netmon, setNetmon] = useState<NetmonSnapshot | null>(null);
  const [netmonError, setNetmonError] = useState<string | null>(null);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);
  const [auditError, setAuditError] = useState<string | null>(null);
  const [telemetryLoaded, setTelemetryLoaded] = useState<boolean>(false);

  const [threads, setThreads] = useState<Record<string, StoredChatMessage[]>>(loadStoredThreads);
  const threadsRef = useRef(threads);
  threadsRef.current = threads;

  useEffect(() => {
    try {
      const bounded: Record<string, StoredChatMessage[]> = {};
      for (const [threadKey, list] of Object.entries(threads)) {
        if (threadKey.startsWith('tmp:')) continue;
        bounded[threadKey] = list.slice(-60).map((m) => ({ ...m, streaming: false }));
      }
      window.localStorage.setItem(CHAT_THREADS_STORAGE_KEY, JSON.stringify(bounded));
    } catch {
      // Quota or private-mode failures must never break chat.
    }
  }, [threads]);

  const resetChatThread = useCallback((botId: string) => {
    setThreads((prev) => {
      const next = { ...prev };
      delete next[botId];
      return next;
    });
    try {
      window.localStorage.removeItem(chatSessionStorageKey(botId));
    } catch {
      // ignore storage failures
    }
  }, []);
  const [chatSending, setChatSending] = useState<boolean>(false);
  const [chatDraft, setChatDraft] = useState<string>('');
  const [chatAttachments, setChatAttachments] = useState<string[]>([]);
  const [runs, setRuns] = useState<LiveSessionRun[]>([]);
  const [sseEvents, setSseEvents] = useState<SessionEventEntry[]>([]);
  const abortControllerRef = useRef<AbortController | null>(null);

  const markAuthRequired = useCallback((msg?: string) => {
    setAuthNeeded(true);
    if (msg) setAuthError(msg);
  }, []);

  const saveToken = useCallback((raw: string) => {
    const cleaned = raw.trim();
    if (!cleaned) return;
    setSessionToken(cleaned);
    setToken(cleaned);
    setAuthNeeded(false);
    setAuthError(null);
  }, []);

  const handlePossible401 = useCallback((msg: string) => {
    if (msg.includes('HTTP 401')) {
      clearSessionToken();
      setToken('');
      setAuthNeeded(true);
      setAuthError('Session token rejected by daemon (HTTP 401). Copy the active token from <data_dir>/daemon.token.');
    }
  }, []);

  const pushSseEvent = useCallback((kind: string, detail: string) => {
    const entry: SessionEventEntry = {
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      ts: new Date().toISOString(),
      source: 'sse',
      kind,
      detail,
    };
    setSseEvents((prev) => [entry, ...prev].slice(0, 80));
  }, []);

  const upsertRun = useCallback(
    (id: string, updater: (prev: LiveSessionRun | undefined) => LiveSessionRun) => {
      setRuns((prev) => {
        const idx = prev.findIndex((r) => r.id === id);
        if (idx === -1) {
          return [updater(undefined), ...prev].slice(0, 40);
        }
        const next = [...prev];
        next[idx] = updater(prev[idx]);
        return next;
      });
    },
    [],
  );

  const updateBotMessage = useCallback(
    (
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
    },
    [],
  );

  useEffect(() => {
    if (bots.length > 0 && !bots.some((b) => b.id === selectedBotId)) {
      setSelectedBotId(bots[0].id);
    }
  }, [bots, selectedBotId]);

  const refreshCore = useCallback(async () => {
    try {
      const h = await fetchHealth();
      setHealth(h);
      setApiOnline(true);
    } catch {
      setApiOnline(false);
    }

    if (!getSessionToken()) {
      setAuthNeeded(true);
      return;
    }

    const [stRes, aprRes] = await Promise.allSettled([fetchStatus(), fetchApprovals()]);
    if (stRes.status === 'fulfilled') {
      setStatus(stRes.value);
      setStatusError(null);
      setAuthNeeded(false);
      setAuthError(null);
    } else {
      const msg = extractErrMsg(stRes.reason);
      setStatusError(msg);
      handlePossible401(msg);
    }

    if (aprRes.status === 'fulfilled') {
      setPendingApprovals(aprRes.value);
      setApprovalsError(null);
    } else {
      const msg = extractErrMsg(aprRes.reason);
      setApprovalsError(msg);
      handlePossible401(msg);
    }
  }, [handlePossible401]);

  const refreshAudit = useCallback(async (): Promise<AuditEvent[]> => {
    try {
      const evs = await fetchAudit(0);
      setAuditEvents(evs);
      setAuditError(null);
      return evs;
    } catch (err) {
      const msg = extractErrMsg(err);
      setAuditError(msg);
      handlePossible401(msg);
      throw err;
    }
  }, [handlePossible401]);

  const refreshArtifacts = useCallback(async (): Promise<ArtifactItem[]> => {
    try {
      const list = await fetchArtifacts();
      setArtifacts(list);
      setArtifactsError(null);
      return list;
    } catch (err) {
      const msg = extractErrMsg(err);
      setArtifactsError(msg);
      handlePossible401(msg);
      throw err;
    }
  }, [handlePossible401]);

  const refreshModels = useCallback(async (): Promise<ModelsResponse | null> => {
    try {
      const data = await fetchModels();
      setModelsData(data);
      setModelsError(null);
      return data;
    } catch (err) {
      const msg = extractErrMsg(err);
      setModelsError(msg);
      handlePossible401(msg);
      throw err;
    }
  }, [handlePossible401]);

  const applyLoadedModel = useCallback((resp: LoadModelResponse) => {
    setModelsData((prev) =>
      prev
        ? {
            ...prev,
            model_resident: resp.model_resident,
            model_role: resp.model_role,
            models: prev.models.map((m) =>
              m.id === resp.model.id
                ? { ...m, ...resp.model, resident: m.id === resp.model_resident }
                : { ...m, resident: m.id === resp.model_resident },
            ),
          }
        : prev,
    );
    setModelsError(null);
  }, []);

  const refreshNetmon = useCallback(async (): Promise<NetmonSnapshot | null> => {
    try {
      const nm = await fetchNetmon();
      setNetmon(nm);
      setNetmonError(null);
      return nm;
    } catch (err) {
      const msg = extractErrMsg(err);
      setNetmonError(msg);
      handlePossible401(msg);
      throw err;
    }
  }, [handlePossible401]);

  const refreshApprovals = useCallback(async (): Promise<ApprovalItem[]> => {
    try {
      const pend = await fetchApprovals();
      setPendingApprovals(pend);
      setApprovalsError(null);
      return pend;
    } catch (err) {
      const msg = extractErrMsg(err);
      setApprovalsError(msg);
      handlePossible401(msg);
      throw err;
    }
  }, [handlePossible401]);

  const refreshTelemetry = useCallback(async () => {
    if (!getSessionToken()) {
      setTelemetryLoaded(true);
      return;
    }
    const [botsRes, artRes, modRes, kbRes, nmRes, audRes] = await Promise.allSettled([
      fetchBots(),
      fetchArtifacts(),
      fetchModels(),
      fetchKbStatus(),
      fetchNetmon(),
      fetchAudit(0),
    ]);

    if (botsRes.status === 'fulfilled') {
      setBots(botsRes.value);
      setBotsError(null);
      setAuthNeeded(false);
      setAuthError(null);
    } else {
      const msg = extractErrMsg(botsRes.reason);
      setBotsError(msg);
      handlePossible401(msg);
    }

    if (artRes.status === 'fulfilled') {
      setArtifacts(artRes.value);
      setArtifactsError(null);
    } else {
      const msg = extractErrMsg(artRes.reason);
      setArtifactsError(msg);
      handlePossible401(msg);
    }

    if (modRes.status === 'fulfilled') {
      setModelsData(modRes.value);
      setModelsError(null);
    } else {
      const msg = extractErrMsg(modRes.reason);
      setModelsError(msg);
      handlePossible401(msg);
    }

    if (kbRes.status === 'fulfilled') {
      setKbStatus(kbRes.value);
      setKbStatusError(null);
    } else {
      const msg = extractErrMsg(kbRes.reason);
      setKbStatusError(msg);
      handlePossible401(msg);
    }

    if (nmRes.status === 'fulfilled') {
      setNetmon(nmRes.value);
      setNetmonError(null);
    } else {
      const msg = extractErrMsg(nmRes.reason);
      setNetmonError(msg);
      handlePossible401(msg);
    }

    if (audRes.status === 'fulfilled') {
      setAuditEvents(audRes.value);
      setAuditError(null);
    } else {
      const msg = extractErrMsg(audRes.reason);
      setAuditError(msg);
      handlePossible401(msg);
    }

    setTelemetryLoaded(true);
  }, [handlePossible401]);

  const stopChatRun = useCallback(() => {
    abortControllerRef.current?.abort();
  }, []);

  const decideApproval = useCallback(
    async (aprId: string, allow: boolean) => {
      const decision: 'allowed' | 'denied' = allow ? 'allowed' : 'denied';
      setThreads((prev) => {
        const next: Record<string, ChatThreadMessage[]> = {};
        for (const [bId, list] of Object.entries(prev)) {
          next[bId] = list.map((m) =>
            m.approvals.some((a) => a.id === aprId)
              ? {
                  ...m,
                  approvals: m.approvals.map((a) =>
                    a.id === aprId ? { ...a, submitting: true } : a,
                  ),
                }
              : m,
          );
        }
        return next;
      });

      try {
        await submitApproval(aprId, allow);
        pushSseEvent('approval_decision', `${aprId} -> ${decision.toUpperCase()}`);
        setPendingApprovals((prev) => prev.filter((p) => p.id !== aprId));
        setThreads((prev) => {
          const next: Record<string, ChatThreadMessage[]> = {};
          for (const [bId, list] of Object.entries(prev)) {
            next[bId] = list.map((m) =>
              m.approvals.some((a) => a.id === aprId)
                ? {
                    ...m,
                    approvals: m.approvals.map((a) =>
                      a.id === aprId ? { ...a, submitting: false, decision } : a,
                    ),
                  }
                : m,
            );
          }
          return next;
        });
        setRuns((prev) =>
          prev.map((r) =>
            r.approvals.some((a) => a.id === aprId)
              ? {
                  ...r,
                  status: allow ? (r.status === 'waiting_approval' ? 'running' : r.status) : r.status,
                  approvals: r.approvals.map((a) => (a.id === aprId ? { ...a, decision } : a)),
                }
              : r,
          ),
        );
        void refreshCore();
      } catch (err) {
        const msg = extractErrMsg(err);
        handlePossible401(msg);
        setThreads((prev) => {
          const next: Record<string, ChatThreadMessage[]> = {};
          for (const [bId, list] of Object.entries(prev)) {
            next[bId] = list.map((m) =>
              m.approvals.some((a) => a.id === aprId)
                ? {
                    ...m,
                    approvals: m.approvals.map((a) =>
                      a.id === aprId ? { ...a, submitting: false } : a,
                    ),
                    text: `${m.text}\n[Approval error: ${msg}]`,
                  }
                : m,
            );
          }
          return next;
        });
        throw err;
      }
    },
    [handlePossible401, pushSseEvent, refreshCore],
  );

  const sendChatMessage = useCallback(
    async (
      botId: string,
      rawPrompt: string,
      attached: string[],
      modelOptions?: {
        model_id?: string | null;
        enable_thinking?: boolean;
        session_id?: string;
        thread_key?: string;
        temporary?: boolean;
        history?: Array<{ role: 'user' | 'assistant'; content: string }>;
      },
    ) => {
      const prompt = rawPrompt.trim();
      if (!prompt || chatSending) return false;

      const now = Date.now();
      const runId = `run_${now}`;
      const userMsgId = `u_${now}`;
      const botMsgId = `b_${now}`;
      const threadKey = modelOptions?.thread_key ?? botId;
      const chatSessionId = modelOptions?.session_id ?? getOrCreateChatSessionId(botId);
      const chatHistory = buildChatHistory(threadsRef.current[threadKey]);

      const userMsg: StoredChatMessage = {
        id: userMsgId,
        sender: 'user',
        botId,
        attachments: [...attached],
        text: attached.length > 0 ? `${prompt}\n\n[Attachments: ${attached.join(', ')}]` : prompt,
        toolCalls: [],
        approvals: [],
        artifacts: [],
      };

      const botMsg: StoredChatMessage = {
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
        [threadKey]: [...(prev[threadKey] ?? []), userMsg, botMsg],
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

      setChatSending(true);
      const controller = new AbortController();
      abortControllerRef.current = controller;
      let streamOpened = false;
      let immediateFailure = false;

      const finalizePendingApprovals = (fallback: 'denied' | 'expired') => {
        updateBotMessage(threadKey, botMsgId, (m) => ({
          ...m,
          approvals: m.approvals.map((a) => (a.decision ? a : { ...a, decision: fallback, submitting: false })),
        }));
      };

      try {
        await streamChat(
          botId,
          prompt,
          attached,
          {
            onOpen: () => {
              streamOpened = true;
            },
            onThinking: (delta) => {
              updateBotMessage(threadKey, botMsgId, (m) => ({
                ...m,
                thinking: (m.thinking ?? '') + delta,
              }));
            },
            onToken: (delta) => {
              updateBotMessage(threadKey, botMsgId, (m) => ({
                ...m,
                text: m.text + delta,
              }));
            },
            onToolCall: (tc) => {
              pushSseEvent('tool_call', `${tc.name} (${tc.id})`);
              updateBotMessage(threadKey, botMsgId, (m) => ({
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
              updateBotMessage(threadKey, botMsgId, (m) => ({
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
              updateBotMessage(threadKey, botMsgId, (m) => ({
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
              if (meta.model_used) parts.push(meta.model_used);
              if (typeof meta.audit_seq === 'number') parts.push(`Audit #${meta.audit_seq}`);
              pushSseEvent('chat_done', parts.join(' ') || 'completed');
              updateBotMessage(threadKey, botMsgId, (m) => ({
                ...m,
                streaming: false,
                text: m.text || meta.summary || '(completed)',
                meta: parts.join(' · ') || undefined,
                approvals: m.approvals.map((a) =>
                  a.decision ? a : { ...a, decision: 'expired', submitting: false },
                ),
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
              if (!streamOpened) immediateFailure = true;
              if (err.code === 'http_401') {
                markAuthRequired('Session token rejected by daemon (HTTP 401).');
              }
              pushSseEvent('chat_error', `${err.code ?? 'error'}: ${err.message}`);
              updateBotMessage(threadKey, botMsgId, (m) => ({
                ...m,
                sender: 'error',
                streaming: false,
                text: m.text ? `${m.text}\n\n[Error: ${err.message}]` : err.message,
                meta: err.code ? `error:${err.code}` : 'error',
                approvals: m.approvals.map((a) =>
                  a.decision ? a : { ...a, decision: 'expired', submitting: false },
                ),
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
          {
            ...modelOptions,
            session_id: modelOptions?.session_id ?? chatSessionId,
            history: modelOptions?.history ?? chatHistory,
          },
        );
      } catch (err) {
        const aborted = err instanceof DOMException && err.name === 'AbortError';
        if (!streamOpened && !aborted) immediateFailure = true;
        const msg = aborted ? 'Cancelled by operator.' : extractErrMsg(err);
        pushSseEvent(aborted ? 'chat_cancelled' : 'chat_error', msg);
        finalizePendingApprovals(aborted ? 'denied' : 'expired');
        updateBotMessage(threadKey, botMsgId, (m) => ({
          ...m,
          streaming: false,
          ...(aborted
            ? { meta: 'cancelled' as const }
            : {
                error: {
                  code:
                    err instanceof Error && 'code' in err
                      ? String((err as { code?: unknown }).code ?? '') || undefined
                      : undefined,
                  message: msg,
                },
                meta: 'error' as const,
              }),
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
        setChatSending(false);
        void refreshCore();
        void refreshTelemetry();
      }
      return !immediateFailure;
    },
    [chatSending, markAuthRequired, pushSseEvent, refreshCore, refreshTelemetry, updateBotMessage, upsertRun],
  );

  useEffect(() => {
    void refreshCore();
    void refreshTelemetry();
    const fast = window.setInterval(() => {
      void refreshCore();
    }, 3000);
    const slow = window.setInterval(() => {
      void refreshTelemetry();
    }, 8000);
    return () => {
      window.clearInterval(fast);
      window.clearInterval(slow);
    };
  }, [token, refreshCore, refreshTelemetry]);

  return (
    <SessionContext.Provider
      value={{
        token,
        authNeeded,
        authError,
        saveToken,
        markAuthRequired,
        health,
        apiOnline,
        status,
        statusError,
        bots,
        botsError,
        selectedBotId,
        setSelectedBotId,
        pendingApprovals,
        approvalsError,
        artifacts,
        artifactsError,
        modelsData,
        modelsError,
        kbStatus,
        kbStatusError,
        netmon,
        netmonError,
        auditEvents,
        auditError,
        telemetryLoaded,
        threads,
        setThreads,
        resetChatThread,
        chatSending,
        chatDraft,
        setChatDraft,
        chatAttachments,
        setChatAttachments,
        sendChatMessage,
        stopChatRun,
        decideApproval,
        runs,
        upsertRun,
        abortControllerRef,
        sseEvents,
        pushSseEvent,
        refreshCore,
        refreshTelemetry,
        refreshAudit,
        refreshArtifacts,
        refreshModels,
        applyLoadedModel,
        refreshNetmon,
        refreshApprovals,
      }}
    >
      {children}
    </SessionContext.Provider>
  );
};

export function useSession(): SessionContextValue {
  const ctx = useContext(SessionContext);
  if (!ctx) throw new Error('useSession must be used inside SessionProvider');
  return ctx;
}

export function useOptionalSession(): SessionContextValue | null {
  return useContext(SessionContext);
}
