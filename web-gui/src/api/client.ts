import type {
  ApprovalItem,
  ArtifactItem,
  AuditEvent,
  AuditVerifyResult,
  BotPersona,
  ChatSessionDetail,
  ChatSessionSummary,
  DaemonStatus,
  HealthResponse,
  IngestResponse,
  KbHit,
  KbStatus,
  LoadModelResponse,
  ModelsResponse,
  NetmonSnapshot,
} from '../types';

const TOKEN_STORAGE_KEY = 'maos_sovereign_token';

export function bootstrapSessionToken(): string {
  const params = new URLSearchParams(window.location.search);
  const urlToken = params.get('token')?.trim();
  if (urlToken) {
    sessionStorage.setItem(TOKEN_STORAGE_KEY, urlToken);
    params.delete('token');
    const qs = params.toString();
    const cleanUrl = `${window.location.pathname}${qs ? `?${qs}` : ''}${window.location.hash}`;
    window.history.replaceState({}, '', cleanUrl);
    return urlToken;
  }
  return sessionStorage.getItem(TOKEN_STORAGE_KEY) ?? '';
}

export function setSessionToken(token: string): void {
  sessionStorage.setItem(TOKEN_STORAGE_KEY, token.trim());
}

export function clearSessionToken(): void {
  sessionStorage.removeItem(TOKEN_STORAGE_KEY);
}

export function getSessionToken(): string {
  return sessionStorage.getItem(TOKEN_STORAGE_KEY) ?? '';
}

function authHeaders(extra?: Record<string, string>): Record<string, string> {
  const token = getSessionToken();
  return {
    ...(token ? { Authorization: `Bearer ${token}` } : {}),
    ...extra,
  };
}

async function apiJson<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: authHeaders(init?.headers as Record<string, string> | undefined),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    let serverDetail = body || res.statusText;
    try {
      const parsed = JSON.parse(body) as { error?: string; message?: string };
      if (typeof parsed.error === 'string' && parsed.error.trim()) {
        serverDetail = parsed.error.trim();
      } else if (typeof parsed.message === 'string' && parsed.message.trim()) {
        serverDetail = parsed.message.trim();
      }
    } catch {
      // Plain text body fallback
    }
    if (res.status === 403 && path === '/api/kb/ingest') {
      throw new Error(
        `Ingestion blocked (403 Forbidden): target path must sit inside workspace_root or configured [server].ingest_roots (${serverDetail})`,
      );
    }
    if (res.status === 409 && path === '/api/kb/ingest') {
      throw new Error(
        'Another knowledge-base ingestion is already running (409 Busy); please wait for it to finish and retry.',
      );
    }
    throw new Error(`HTTP ${res.status}: ${serverDetail}`);
  }
  return res.json() as Promise<T>;
}

export async function fetchHealth(): Promise<HealthResponse> {
  return apiJson<HealthResponse>('/api/health');
}

export async function listChatSessions(params: {
  q?: string;
  archived?: 'false' | 'true' | 'all';
} = {}): Promise<{ sessions: ChatSessionSummary[]; persisted: boolean }> {
  const query = new URLSearchParams();
  if (params.q) query.set('q', params.q);
  query.set('archived', params.archived ?? 'false');
  return apiJson<{ sessions: ChatSessionSummary[]; persisted: boolean }>(`/api/chat/sessions?${query.toString()}`);
}

export async function getChatSession(id: string): Promise<{ session: ChatSessionDetail }> {
  return apiJson<{ session: ChatSessionDetail }>(`/api/chat/sessions/${encodeURIComponent(id)}`);
}

export async function patchChatSession(
  id: string,
  patch: { title?: string; pinned?: boolean; archived?: boolean; truncate_to_count?: number },
): Promise<{ session: ChatSessionDetail }> {
  return apiJson<{ session: ChatSessionDetail }>(`/api/chat/sessions/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  });
}

export async function deleteChatSession(id: string): Promise<{ deleted: true; id: string }> {
  return apiJson<{ deleted: true; id: string }>(`/api/chat/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' });
}

export async function fetchArtifactBlob(id: string): Promise<Blob> {
  const res = await fetch(`/api/artifacts/${encodeURIComponent(id)}`, { headers: authHeaders() });
  if (!res.ok) {
    const detail = (await res.text().catch(() => '')) || res.statusText;
    throw new Error(`HTTP ${res.status}: ${detail}`);
  }
  return res.blob();
}

export async function fetchStatus(): Promise<DaemonStatus> {
  return apiJson<DaemonStatus>('/api/status');
}

export async function fetchBots(): Promise<BotPersona[]> {
  const data = await apiJson<{ bots: BotPersona[] }>('/api/bots');
  return data.bots;
}

export async function fetchApprovals(): Promise<ApprovalItem[]> {
  const data = await apiJson<{ pending: ApprovalItem[] }>('/api/approvals');
  return data.pending ?? [];
}

export async function submitApproval(id: string, allow: boolean): Promise<void> {
  await apiJson(`/api/approvals/${encodeURIComponent(id)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ allow }),
  });
}

export async function fetchArtifacts(): Promise<ArtifactItem[]> {
  const data = await apiJson<{ artifacts: ArtifactItem[] }>('/api/artifacts');
  return data.artifacts ?? [];
}

export async function downloadArtifact(id: string, filename: string): Promise<void> {
  const res = await fetch(`/api/artifacts/${encodeURIComponent(id)}`, {
    headers: authHeaders(),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    let detail = body || res.statusText;
    try {
      const parsed = JSON.parse(body) as { error?: string; message?: string };
      detail = parsed.error?.trim() || parsed.message?.trim() || detail;
    } catch {
      // plain text fallback
    }
    throw new Error(`HTTP ${res.status}: ${detail}`);
  }
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

export async function fetchModels(): Promise<ModelsResponse> {
  return apiJson<ModelsResponse>('/api/models');
}

export async function loadModel(model_id: string): Promise<LoadModelResponse> {
  return apiJson<LoadModelResponse>('/api/models/load', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ model_id }),
  });
}

export async function fetchKbStatus(): Promise<KbStatus> {
  return apiJson<KbStatus>('/api/kb/status');
}

export async function searchKb(query: string, limit = 20): Promise<KbHit[]> {
  const data = await apiJson<{ hits: KbHit[] }>(
    `/api/kb/search?q=${encodeURIComponent(query)}&limit=${limit}`,
  );
  return data.hits;
}

export async function ingestPath(path: string): Promise<IngestResponse> {
  return apiJson<IngestResponse>('/api/kb/ingest', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path }),
  });
}

export async function fetchNetmon(): Promise<NetmonSnapshot> {
  return apiJson<NetmonSnapshot>('/api/netmon');
}

export async function fetchAudit(since = 0, limit = 200): Promise<AuditEvent[]> {
  const data = await apiJson<{ events: AuditEvent[] }>(`/api/audit?since=${since}&limit=${limit}`);
  return data.events;
}

export async function verifyAudit(full = false): Promise<AuditVerifyResult> {
  return apiJson<AuditVerifyResult>(`/api/audit/verify${full ? '?full=1' : ''}`);
}

export interface StreamHandlers {
  onOpen?: () => void;
  onThinking?: (delta: string) => void;
  onToken: (delta: string) => void;
  onToolCall: (tc: { id: string; name: string; arguments: Record<string, unknown> }) => void;
  onApprovalRequired: (req: {
    id: string;
    tool: string;
    args: Record<string, unknown>;
    risk: string;
  }) => void;
  onArtifact: (art: ArtifactItem) => void;
  onDone: (meta: { summary?: string; model_used?: string; audit_seq?: number }) => void;
  onError: (err: { code?: string; message: string }) => void;
}

export async function streamChat(
  bot: string,
  message: string,
  attachments: string[],
  handlers: StreamHandlers,
  signal?: AbortSignal,
  modelOptions?: {
    model_id?: string | null;
    enable_thinking?: boolean;
    session_id?: string;
    history?: Array<{ role: 'user' | 'assistant'; content: string }>;
    temporary?: boolean;
  },
): Promise<void> {
  const payloadBody: Record<string, unknown> = { bot, message, attachments };
  if (modelOptions?.session_id) payloadBody.session_id = modelOptions.session_id;
  if (modelOptions?.history && modelOptions.history.length > 0) {
    payloadBody.history = modelOptions.history;
  }
  if (modelOptions?.model_id) {
    payloadBody.model_id = modelOptions.model_id;
  }
  if (typeof modelOptions?.enable_thinking === 'boolean') {
    payloadBody.enable_thinking = modelOptions.enable_thinking;
  }
  if (typeof modelOptions?.temporary === 'boolean') payloadBody.temporary = modelOptions.temporary;
  const res = await fetch('/api/chat', {
    method: 'POST',
    headers: authHeaders({ 'Content-Type': 'application/json' }),
    body: JSON.stringify(payloadBody),
    signal,
  });

  if (!res.ok || !res.body) {
    const errText = await res.text().catch(() => res.statusText);
    handlers.onError({ code: `http_${res.status}`, message: errText || 'Chat request failed' });
    return;
  }

  handlers.onOpen?.();

  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let sawTerminal = false;

  const dispatchFrame = (frame: string) => {
    let eventName = 'message';
    const dataLines: string[] = [];
    for (const rawLine of frame.split(/\r?\n/)) {
      if (rawLine.startsWith('event:')) {
        eventName = rawLine.slice(6).trim();
      } else if (rawLine.startsWith('data:')) {
        dataLines.push(rawLine.slice(5).trimStart());
      }
    }
    if (dataLines.length === 0) return;
    let payload: Record<string, unknown>;
    try {
      payload = JSON.parse(dataLines.join('\n')) as Record<string, unknown>;
    } catch {
      return;
    }

    switch (eventName) {
      case 'thinking':
        handlers.onThinking?.(String(payload.delta ?? ''));
        break;
      case 'token':
        handlers.onToken(String(payload.delta ?? ''));
        break;
      case 'tool_call':
        handlers.onToolCall({
          id: String(payload.id ?? ''),
          name: String(payload.name ?? ''),
          arguments: (payload.arguments as Record<string, unknown>) ?? {},
        });
        break;
      case 'approval_required':
        handlers.onApprovalRequired({
          id: String(payload.id ?? ''),
          tool: String(payload.tool ?? ''),
          args: (payload.args as Record<string, unknown>) ?? {},
          risk: String(payload.risk ?? 'medium'),
        });
        break;
      case 'artifact':
        handlers.onArtifact({
          id: String(payload.id ?? ''),
          kind: (payload.kind as ArtifactItem['kind']) ?? 'text',
          path: String(payload.path ?? ''),
          sha256: String(payload.sha256 ?? ''),
        });
        break;
      case 'done':
        sawTerminal = true;
        handlers.onDone({
          summary: payload.summary ? String(payload.summary) : undefined,
          model_used: payload.model_used ? String(payload.model_used) : undefined,
          audit_seq: typeof payload.audit_seq === 'number' ? payload.audit_seq : undefined,
        });
        break;
      case 'error':
        sawTerminal = true;
        handlers.onError({
          code: payload.code ? String(payload.code) : undefined,
          message: String(payload.message ?? 'Unknown error'),
        });
        break;
    }
  };

  while (true) {
    const { done, value } = await reader.read();
    if (done) {
      buffer += decoder.decode();
      break;
    }
    buffer += decoder.decode(value, { stream: true });
    const parts = buffer.split(/\r?\n\r?\n/);
    buffer = parts.pop() ?? '';
    for (const part of parts) {
      if (part.trim()) dispatchFrame(part);
    }
  }
  if (buffer.trim()) {
    dispatchFrame(buffer);
  }
  if (!sawTerminal && !signal?.aborted) {
    handlers.onError({
      code: 'stream_closed',
      message: 'Chat SSE stream ended unexpectedly before completion.',
    });
  }
}
