// Code workspace API client (Stage C-2). Mirrors ringClient.ts patterns:
// Bearer session token via getSessionToken(), hand-written SSE reader parsing
// id:/event:/data: frames, and POST /api/approvals/{id} decisions.
import { getSessionToken } from '../api/client';

export interface CodeConfig {
  enabled: boolean;
  repo_root: string;
  context_window: number;
}

export interface CodeSession {
  session_id: string;
  repo_root: string;
}

export interface CodeApprovalDecision {
  ok: boolean;
  id: string;
  decision: string;
}

export interface CodeEventData {
  seq?: number;
  session_id?: string;
  turn_id?: string;
  text?: string;
  call_id?: string;
  tool?: string;
  args_summary?: string | Record<string, unknown>;
  ok?: boolean;
  summary?: string;
  bytes?: number;
  approval_id?: string;
  risk?: string;
  preview?: unknown;
  outcome?: string;
  path?: string;
  start_line?: number;
  end_line?: number;
  new_sha256?: string;
  tool_calls?: number;
  status?: string;
  code?: string;
  message?: string;
  [key: string]: unknown;
}

export interface CodeStreamEvent {
  seq: number | null;
  name: string;
  data: CodeEventData;
}

export class CodeApiError extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, detail: string) {
    super(detail);
    this.name = 'CodeApiError';
    this.status = status;
    this.code = code;
  }
}

function headers(extra?: Record<string, string>): Record<string, string> {
  const token = getSessionToken();
  return {
    ...(token ? { Authorization: `Bearer ${token}` } : {}),
    ...extra,
  };
}

async function apiJson<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: headers(init?.headers as Record<string, string> | undefined),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    let code = `http_${res.status}`;
    let detail = body || res.statusText;
    try {
      const parsed = JSON.parse(body) as { error?: string; code?: string };
      if (typeof parsed.error === 'string' && parsed.error.trim()) {
        detail = parsed.error.trim();
        code = detail.split(':')[0].trim() || code;
      } else if (typeof parsed.code === 'string' && parsed.code.trim()) {
        code = parsed.code.trim();
      }
    } catch {
      // plain text fallback
    }
    throw new CodeApiError(res.status, code, detail);
  }
  return res.json() as Promise<T>;
}

export function isCodeDisabled(err: unknown): boolean {
  return err instanceof CodeApiError && err.status === 404;
}

// GET /api/code/config. Returns null when the endpoint is absent (404).
export async function getCodeConfig(): Promise<CodeConfig | null> {
  try {
    return await apiJson<CodeConfig>('/api/code/config');
  } catch (err) {
    if (isCodeDisabled(err)) return null;
    throw err;
  }
}

// POST /api/code/sessions (body { workspace?: string }).
export async function createCodeSession(workspace?: string): Promise<CodeSession> {
  return apiJson<CodeSession>('/api/code/sessions', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(workspace ? { workspace } : {}),
  });
}

export interface CodeSessionListItem {
  session_id: string;
  repo_root?: string;
  [key: string]: unknown;
}

// GET /api/code/sessions -> [] when the endpoint is absent (404) or malformed.
export async function listCodeSessions(): Promise<CodeSessionListItem[]> {
  try {
    const data = await apiJson<unknown>('/api/code/sessions');
    const raw = Array.isArray(data) ? data : (data as { sessions?: unknown } | null)?.sessions;
    if (!Array.isArray(raw)) return [];
    return raw
      .map((item) =>
        typeof item === 'string' ? { session_id: item } : (item as CodeSessionListItem | null),
      )
      .filter(
        (item): item is CodeSessionListItem =>
          typeof item?.session_id === 'string' && item.session_id.length > 0,
      );
  } catch (err) {
    if (isCodeDisabled(err)) return [];
    throw err;
  }
}

// GET /api/code/sessions/{id}/files -> normalized paths, [] on 404/malformed.
export async function listCodeFiles(sessionId: string): Promise<string[]> {
  try {
    const data = await apiJson<unknown>(
      `/api/code/sessions/${encodeURIComponent(sessionId)}/files`,
    );
    const raw = Array.isArray(data) ? data : (data as { files?: unknown } | null)?.files;
    if (!Array.isArray(raw)) return [];
    return raw
      .map((entry) =>
        typeof entry === 'string'
          ? entry
          : typeof (entry as { path?: unknown } | null)?.path === 'string'
            ? ((entry as { path: string }).path)
            : '',
      )
      .filter((entry) => entry.length > 0);
  } catch (err) {
    if (isCodeDisabled(err)) return [];
    throw err;
  }
}

// POST /api/code/sessions/{id}/cancel. Cancels the active turn, if any.
export async function cancelCodeSession(sessionId: string): Promise<void> {
  const res = await fetch(`/api/code/sessions/${encodeURIComponent(sessionId)}/cancel`, {
    method: 'POST',
    headers: headers(),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    throw new CodeApiError(res.status, `http_${res.status}`, body || res.statusText);
  }
}

// POST /api/approvals/{id} with { allow } (shared with Ring approvals).
export async function decideCodeApproval(id: string, allow: boolean): Promise<CodeApprovalDecision> {
  return apiJson<CodeApprovalDecision>(`/api/approvals/${encodeURIComponent(id)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ allow }),
  });
}

async function readSseStream(
  res: Response,
  fallbackSeq: number,
  onEvent: (evt: CodeStreamEvent) => void,
): Promise<number> {
  if (!res.ok || !res.body) {
    const errText = await res.text().catch(() => res.statusText);
    throw new CodeApiError(res.status, `http_${res.status}`, errText || 'Code event stream failed');
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let lastSeq = fallbackSeq;

  const dispatchFrame = (frame: string) => {
    let eventName = 'message';
    let seq: number | null = null;
    const dataLines: string[] = [];
    for (const rawLine of frame.split(/\r?\n/)) {
      if (rawLine.startsWith(':')) continue;
      if (rawLine.startsWith('id:')) {
        const n = Number(rawLine.slice(3).trim());
        if (Number.isInteger(n)) seq = n;
      } else if (rawLine.startsWith('event:')) {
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
    if (seq !== null) lastSeq = seq;
    else if (typeof payload.seq === 'number') lastSeq = payload.seq;
    onEvent({ seq, name: eventName, data: payload });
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
  if (buffer.trim()) dispatchFrame(buffer);
  return lastSeq;
}

// POST /api/code/sessions/{id}/messages (body { prompt }) -> SSE stream.
// Parses id:/event:/data: lines by hand like streamRunEvents; resolves the
// last seq seen so callers can resume with streamCodeEvents(after).
export async function streamCodeMessage(
  sessionId: string,
  prompt: string,
  onEvent: (evt: CodeStreamEvent) => void,
  signal?: AbortSignal,
  options?: { model_id?: string | null; enable_thinking?: boolean },
): Promise<number> {
  const res = await fetch(`/api/code/sessions/${encodeURIComponent(sessionId)}/messages`, {
    method: 'POST',
    headers: headers({ 'Content-Type': 'application/json' }),
    body: JSON.stringify({
      prompt,
      ...(options?.model_id ? { model_id: options.model_id } : {}),
      ...(typeof options?.enable_thinking === 'boolean'
        ? { enable_thinking: options.enable_thinking }
        : {}),
    }),
    signal,
  });
  return readSseStream(res, 0, onEvent);
}

// GET /api/code/sessions/{id}/events?after=N -> SSE replay from seq N.
export async function streamCodeEvents(
  sessionId: string,
  after: number,
  onEvent: (evt: CodeStreamEvent) => void,
  signal?: AbortSignal,
): Promise<number> {
  const res = await fetch(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/events?after=${after}`,
    { headers: headers(), signal },
  );
  return readSseStream(res, after, onEvent);
}
