// MAOS Dive daemon client (CONTRACTS section 4). Same hand-written fetch
// style as ring/ringClient.ts. Approvals reuse the ApprovalHub endpoint via
// decideRingApproval so confirm logic lives in one place (CONTRACTS s4 note).

import { getSessionToken } from '../api/client';
import { decideRingApproval } from '../ring/ringClient';
import type {
  DiveCreateRunRequest,
  DiveCreateRunResponse,
  DiveStatusResponse,
  DiveStopRunResponse,
  DiveStreamEvent,
  DiveTargetWindow,
  DiveVoiceStartResponse,
  DiveVoiceStopResponse,
  DiveWindowsResponse,
} from './diveTypes';

export class DiveApiError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'DiveApiError';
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

async function diveJson<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: headers(init?.headers as Record<string, string> | undefined),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    let code = `http_${res.status}`;
    let detail = body || res.statusText;
    try {
      const parsed = JSON.parse(body) as {
        error?: { code?: string; message?: string } | string;
      };
      if (typeof parsed.error === 'string' && parsed.error.trim()) {
        detail = parsed.error.trim();
        code = detail.split(':')[0].trim() || code;
      } else if (parsed.error && typeof parsed.error === 'object') {
        code = parsed.error.code?.trim() || code;
        detail = parsed.error.message?.trim() || detail;
      }
    } catch {
      // plain text fallback
    }
    throw new DiveApiError(res.status, code, detail);
  }
  return res.json() as Promise<T>;
}

export function createDiveRun(body: DiveCreateRunRequest): Promise<DiveCreateRunResponse> {
  return diveJson<DiveCreateRunResponse>('/api/dive/runs', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
}

/** Start a fresh continuous Dive session. Returns false on any error. */
export async function resetDiveSession(): Promise<boolean> {
  try {
    await diveJson<unknown>('/api/dive/session/reset', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({}),
    });
    return true;
  } catch {
    return false;
  }
}

export async function getDiveStatus(): Promise<DiveStatusResponse | null> {
  try {
    return await diveJson<DiveStatusResponse>('/api/dive/status');
  } catch {
    return null;
  }
}

export async function listDiveWindows(): Promise<DiveTargetWindow[]> {
  try {
    const res = await diveJson<DiveWindowsResponse>('/api/dive/windows');
    return Array.isArray(res.windows) ? res.windows : [];
  } catch {
    return [];
  }
}

export function stopDiveRun(runId: string, reason?: string): Promise<DiveStopRunResponse> {
  return diveJson<DiveStopRunResponse>(`/api/dive/runs/${encodeURIComponent(runId)}/stop`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(reason ? { reason } : {}),
  });
}

export function startDiveVoice(source: 'hotkey' | 'island' = 'hotkey'): Promise<DiveVoiceStartResponse> {
  return diveJson<DiveVoiceStartResponse>('/api/dive/voice/start', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ source }),
  });
}

export function stopDiveVoice(
  sessionId?: string,
  cancel = false,
): Promise<DiveVoiceStopResponse> {
  return diveJson<DiveVoiceStopResponse>('/api/dive/voice/stop', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ session_id: sessionId, cancel }),
  });
}

/** ApprovalHub decision (CONTRACTS s4: confirm logic lives in one place). */
export function decideDiveApproval(approvalId: string, allow: boolean): Promise<unknown> {
  return decideRingApproval(approvalId, allow);
}

/**
 * GET /api/dive/events (CONTRACTS s3). Parses id:/event:/data: lines by hand
 * like streamRunEvents; reconnect carries Last-Event-ID. Resolves with the
 * last seen seq when the stream ends or the signal aborts.
 */
export async function streamDiveEvents(
  onEvent: (evt: DiveStreamEvent) => void,
  opts?: { signal?: AbortSignal; lastEventId?: number },
): Promise<number> {
  const extra: Record<string, string> = {};
  if (opts?.lastEventId && opts.lastEventId > 0) {
    extra['Last-Event-ID'] = String(opts.lastEventId);
  }
  const res = await fetch('/api/dive/events', {
    headers: headers(extra),
    signal: opts?.signal,
  });
  if (!res.ok || !res.body) {
    const errText = await res.text().catch(() => res.statusText);
    throw new DiveApiError(res.status, `http_${res.status}`, errText || 'Dive event stream failed');
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let lastSeq = opts?.lastEventId ?? 0;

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
