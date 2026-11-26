import React, { createContext, useCallback, useContext, useEffect, useState } from 'react';
import {
  bootstrapSessionToken,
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
  ModelsResponse,
  NetmonSnapshot,
  SessionEventEntry,
} from '../types';

interface SessionContextValue {
  token: string;
  authNeeded: boolean;
  saveToken: (raw: string) => void;
  markAuthRequired: () => void;

  health: HealthResponse | null;
  apiOnline: boolean | null;
  status: DaemonStatus | null;
  statusError: string | null;

  bots: BotPersona[];
  botsError: string | null;

  pendingApprovals: ApprovalItem[];
  artifacts: ArtifactItem[];
  modelsData: ModelsResponse | null;
  kbStatus: KbStatus | null;
  netmon: NetmonSnapshot | null;
  auditEvents: AuditEvent[];

  threads: Record<string, ChatThreadMessage[]>;
  setThreads: React.Dispatch<React.SetStateAction<Record<string, ChatThreadMessage[]>>>;

  runs: LiveSessionRun[];
  upsertRun: (id: string, updater: (prev: LiveSessionRun | undefined) => LiveSessionRun) => void;
  abortControllerRef: React.MutableRefObject<AbortController | null>;

  sseEvents: SessionEventEntry[];
  pushSseEvent: (kind: string, detail: string) => void;

  refreshCore: () => Promise<void>;
  refreshTelemetry: () => Promise<void>;
}

const SessionContext = createContext<SessionContextValue | null>(null);

export const SessionProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [token, setToken] = useState<string>(() => bootstrapSessionToken());
  const [authNeeded, setAuthNeeded] = useState<boolean>(() => !getSessionToken());

  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [apiOnline, setApiOnline] = useState<boolean | null>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);

  const [bots, setBots] = useState<BotPersona[]>([]);
  const [botsError, setBotsError] = useState<string | null>(null);

  const [pendingApprovals, setPendingApprovals] = useState<ApprovalItem[]>([]);
  const [artifacts, setArtifacts] = useState<ArtifactItem[]>([]);
  const [modelsData, setModelsData] = useState<ModelsResponse | null>(null);
  const [kbStatus, setKbStatus] = useState<KbStatus | null>(null);
  const [netmon, setNetmon] = useState<NetmonSnapshot | null>(null);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);

  const [threads, setThreads] = useState<Record<string, ChatThreadMessage[]>>({});
  const [runs, setRuns] = useState<LiveSessionRun[]>([]);
  const [sseEvents, setSseEvents] = useState<SessionEventEntry[]>([]);
  const abortControllerRef = React.useRef<AbortController | null>(null);

  const markAuthRequired = useCallback(() => {
    setAuthNeeded(true);
  }, []);

  const saveToken = useCallback((raw: string) => {
    const cleaned = raw.trim();
    if (!cleaned) return;
    setSessionToken(cleaned);
    setToken(cleaned);
    setAuthNeeded(false);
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

  const refreshCore = useCallback(async () => {
    try {
      const h = await fetchHealth();
      setHealth(h);
      setApiOnline(true);
    } catch {
      setApiOnline(false);
    }

    const [stRes, aprRes] = await Promise.allSettled([fetchStatus(), fetchApprovals()]);
    if (stRes.status === 'fulfilled') {
      setStatus(stRes.value);
      setStatusError(null);
      setAuthNeeded(false);
    } else {
      const msg = stRes.reason instanceof Error ? stRes.reason.message : String(stRes.reason);
      setStatusError(msg);
      if (msg.includes('HTTP 401')) setAuthNeeded(true);
    }

    if (aprRes.status === 'fulfilled') {
      setPendingApprovals(aprRes.value);
    }
  }, []);

  const refreshTelemetry = useCallback(async () => {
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
    } else {
      const msg = botsRes.reason instanceof Error ? botsRes.reason.message : String(botsRes.reason);
      setBotsError(msg);
      if (msg.includes('HTTP 401')) setAuthNeeded(true);
    }
    if (artRes.status === 'fulfilled') setArtifacts(artRes.value);
    if (modRes.status === 'fulfilled') setModelsData(modRes.value);
    if (kbRes.status === 'fulfilled') setKbStatus(kbRes.value);
    if (nmRes.status === 'fulfilled') setNetmon(nmRes.value);
    if (audRes.status === 'fulfilled') setAuditEvents(audRes.value);
  }, []);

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
        saveToken,
        markAuthRequired,
        health,
        apiOnline,
        status,
        statusError,
        bots,
        botsError,
        pendingApprovals,
        artifacts,
        modelsData,
        kbStatus,
        netmon,
        auditEvents,
        threads,
        setThreads,
        runs,
        upsertRun,
        abortControllerRef,
        sseEvents,
        pushSseEvent,
        refreshCore,
        refreshTelemetry,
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
