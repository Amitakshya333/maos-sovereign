// Code workspace API client (Stage C-2 + C-3 workspace picker & terminal).
// Mirrors ringClient.ts patterns: Bearer session token via getSessionToken(),
// hand-written SSE reader parsing id:/event:/data: frames, and POST /api/approvals/{id}.
import { getSessionToken } from '../api/client';

export const RECENT_CODE_FOLDERS_KEY = 'maos:code:recent-folders';
const MAX_RECENT_CODE_FOLDERS = 8;

export interface CodeConfig {
  enabled: boolean;
  repo_root: string;
  context_window: number;
  is_admin?: boolean;
}

export interface CodeSession {
  session_id: string;
  repo_root: string;
  created_at?: string;
  pinned_file?: string | null;
  git_branch?: string | null;
}

export type CodeSessionDetail = CodeSession;
export type CreateCodeSessionResponse = CodeSession;

export interface CodeSearchMatch {
  path: string;
  line: number;
  column: number;
  text: string;
}

export interface CodeSearchResult {
  matches: CodeSearchMatch[];
  truncated: boolean;
}

export interface CodeApprovalDecision {
  ok: boolean;
  id: string;
  decision: string;
}

export interface CodeFileReadResult {
  path: string;
  content: string;
  sha256: string;
  size: number;
}

export interface CodeFileSaveResult {
  ok: boolean;
  path: string;
  sha256: string;
  size: number;
}

export interface CodePtyCreateResult {
  pty_id: string;
  cols?: number;
  rows?: number;
  cwd?: string;
}

export interface CodePtyCloseResult {
  ok?: boolean;
  closed?: boolean;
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
  // PTY SSE fields (code.pty.output / code.pty.exit)
  pty_id?: string;
  data?: string;
  cwd?: string;
  chunk?: string;
  output?: string;
  exit_code?: number | null;
  exitCode?: number | null;
  cancelled?: boolean;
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
      const parsed = JSON.parse(body) as { error?: string; code?: string; message?: string };
      if (typeof parsed.error === 'string' && parsed.error.trim()) {
        detail = parsed.error.trim();
        code = detail.split(':')[0].trim() || code;
      } else if (typeof parsed.message === 'string' && parsed.message.trim()) {
        detail = parsed.message.trim();
        code = parsed.code?.trim() || detail.split(':')[0].trim() || code;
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

export function isCodeAdminDenied(err: unknown): boolean {
  if (!(err instanceof CodeApiError) || err.status !== 403) return false;
  const hay = `${err.code} ${err.message}`.toLowerCase();
  return hay.includes('admin required') || err.code.trim().toLowerCase() === 'forbidden';
}

export function isProtectedRootError(err: unknown): boolean {
  if (!(err instanceof CodeApiError)) return false;
  if (err.status !== 403 && err.status !== 400) return false;
  if (isCodeAdminDenied(err)) return false;
  const hay = `${err.code} ${err.message}`.toLowerCase();
  return (
    hay.includes('policy_denied') ||
    hay.includes('policy') ||
    hay.includes('denied') ||
    hay.includes('protected') ||
    hay.includes('refused') ||
    hay.includes('outside')
  );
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
  const trimmed = workspace?.trim();
  return apiJson<CodeSession>('/api/code/sessions', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(trimmed ? { workspace: trimmed } : {}),
  });
}

export interface CodeSessionListItem {
  session_id: string;
  repo_root?: string;
  created_at?: string;
  pinned_file?: string | null;
  git_branch?: string | null;
  active?: boolean;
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
export async function listCodeFiles(sessionId: string, relPath?: string): Promise<string[]> {
  try {
    const qs = relPath ? `?path=${encodeURIComponent(relPath)}` : '';
    const data = await apiJson<unknown>(
      `/api/code/sessions/${encodeURIComponent(sessionId)}/files${qs}`,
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

// GET /api/code/sessions/{id}/search?q=...&case_sensitive=... -> literal file matches.
export async function searchCodeFiles(
  sessionId: string,
  q: string,
  caseSensitive = false,
): Promise<CodeSearchResult> {
  try {
    const qs = `q=${encodeURIComponent(q)}&case_sensitive=${caseSensitive ? 'true' : 'false'}`;
    const data = await apiJson<unknown>(
      `/api/code/sessions/${encodeURIComponent(sessionId)}/search?${qs}`,
    );
    const obj = data && typeof data === 'object' ? (data as Record<string, unknown>) : {};
    const rawMatches = Array.isArray(obj.matches) ? obj.matches : [];
    const matches: CodeSearchMatch[] = rawMatches
      .map((item): CodeSearchMatch | null => {
        if (!item || typeof item !== 'object') return null;
        const rec = item as Record<string, unknown>;
        if (typeof rec.path !== 'string' || !rec.path) return null;
        return {
          path: rec.path,
          line: typeof rec.line === 'number' && Number.isFinite(rec.line) ? rec.line : 1,
          column: typeof rec.column === 'number' && Number.isFinite(rec.column) ? rec.column : 1,
          text: typeof rec.text === 'string' ? rec.text : '',
        };
      })
      .filter((item): item is CodeSearchMatch => item !== null);
    return {
      matches,
      truncated: Boolean(obj.truncated),
    };
  } catch (err) {
    if (isCodeDisabled(err)) return { matches: [], truncated: false };
    throw err;
  }
}

// GET /api/code/sessions/{id}/file?path=... -> file content + sha256 + size.
export async function getCodeFile(sessionId: string, relPath: string): Promise<CodeFileReadResult> {
  return apiJson<CodeFileReadResult>(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/file?path=${encodeURIComponent(relPath)}`,
  );
}

// PUT /api/code/sessions/{id}/file -> optimistic-locked write with base_sha256.
export async function saveCodeFile(
  sessionId: string,
  payload: { path: string; content: string; base_sha256: string },
): Promise<CodeFileSaveResult> {
  return apiJson<CodeFileSaveResult>(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/file`,
    {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    },
  );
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

// POST /api/code/sessions/{id}/pty with optional { cols, rows, cwd }.
export async function createCodePty(
  sessionId: string,
  options?: { cols?: number; rows?: number; cwd?: string },
): Promise<CodePtyCreateResult> {
  return apiJson<CodePtyCreateResult>(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/pty`,
    {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        ...(options?.cols !== undefined ? { cols: options.cols } : {}),
        ...(options?.rows !== undefined ? { rows: options.rows } : {}),
        ...(options?.cwd ? { cwd: options.cwd } : {}),
      }),
    },
  );
}

// POST /api/code/sessions/{id}/pty/{pty_id}/input with { data }.
export async function sendCodePtyInput(
  sessionId: string,
  ptyId: string,
  data: string,
): Promise<void> {
  const res = await fetch(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/pty/${encodeURIComponent(ptyId)}/input`,
    {
      method: 'POST',
      headers: headers({ 'Content-Type': 'application/json' }),
      body: JSON.stringify({ data }),
    },
  );
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    throw new CodeApiError(res.status, `http_${res.status}`, body || res.statusText);
  }
}

// POST /api/code/sessions/{id}/pty/{pty_id}/resize with { cols, rows }.
export async function resizeCodePty(
  sessionId: string,
  ptyId: string,
  cols: number,
  rows: number,
): Promise<void> {
  const res = await fetch(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/pty/${encodeURIComponent(ptyId)}/resize`,
    {
      method: 'POST',
      headers: headers({ 'Content-Type': 'application/json' }),
      body: JSON.stringify({ cols, rows }),
    },
  );
  if (!res.ok) {
    const body = await res.text().catch(() => '');
    throw new CodeApiError(res.status, `http_${res.status}`, body || res.statusText);
  }
}

// DELETE /api/code/sessions/{id}/pty/{pty_id}. Closes and cleans up a PTY shell.
export async function closeCodePty(
  sessionId: string,
  ptyId: string,
): Promise<CodePtyCloseResult> {
  return apiJson<CodePtyCloseResult>(
    `/api/code/sessions/${encodeURIComponent(sessionId)}/pty/${encodeURIComponent(ptyId)}`,
    {
      method: 'DELETE',
    },
  );
}

// POST /api/approvals/{id} with { allow } (shared with Ring approvals).
export async function decideCodeApproval(id: string, allow: boolean): Promise<CodeApprovalDecision> {
  return apiJson<CodeApprovalDecision>(`/api/approvals/${encodeURIComponent(id)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ allow }),
  });
}

// Desktop Tauri invoke bridge (native picker) + web recent folders persistence.
interface TauriInvokeFn {
  (cmd: string, args?: Record<string, unknown>): Promise<unknown>;
}

interface TauriWindowBridge {
  __TAURI_INTERNALS__?: { invoke?: TauriInvokeFn };
  __TAURI__?: { core?: { invoke?: TauriInvokeFn } };
}

export function isTauriCodePickerAvailable(): boolean {
  if (typeof window === 'undefined') return false;
  const w = window as unknown as TauriWindowBridge;
  return Boolean(w.__TAURI_INTERNALS__);
}

async function invokeDesktopPicker(cmd: 'code_pick_folder' | 'code_pick_file'): Promise<string | null> {
  if (typeof window === 'undefined') return null;
  const w = window as unknown as TauriWindowBridge;
  if (!w.__TAURI_INTERNALS__) return null;
  const invoke =
    typeof w.__TAURI__?.core?.invoke === 'function'
      ? w.__TAURI__.core.invoke
      : typeof w.__TAURI_INTERNALS__?.invoke === 'function'
        ? w.__TAURI_INTERNALS__.invoke
        : null;
  if (!invoke) {
    throw new Error('Desktop picker bridge is unavailable.');
  }
  const result = await invoke(cmd);
  if (typeof result === 'string') {
    const clean = result.trim();
    return clean.length > 0 ? clean : null;
  }
  return null;
}

export async function pickCodeFolder(): Promise<string | null> {
  return invokeDesktopPicker('code_pick_folder');
}

export async function pickCodeFile(): Promise<string | null> {
  return invokeDesktopPicker('code_pick_file');
}

export async function desktopRevealPath(
  path: string,
  workspaceRoot?: string,
): Promise<boolean> {
  if (typeof window === 'undefined') return false;
  const w = window as unknown as TauriWindowBridge;
  const invoke = w.__TAURI__?.core?.invoke;
  if (typeof invoke !== 'function') return false;
  await invoke('code_reveal_path', { path, workspaceRoot });
  return true;
}

export function loadRecentCodeFolders(): string[] {
  try {
    const raw = window.localStorage.getItem(RECENT_CODE_FOLDERS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const item of parsed) {
      if (typeof item !== 'string') continue;
      const clean = item.trim();
      if (!clean || seen.has(clean.toLowerCase())) continue;
      seen.add(clean.toLowerCase());
      out.push(clean);
      if (out.length >= MAX_RECENT_CODE_FOLDERS) break;
    }
    return out;
  } catch {
    return [];
  }
}

export function saveRecentCodeFolder(folder: string): string[] {
  const clean = folder.trim();
  if (!clean) return loadRecentCodeFolders();
  const deduped = loadRecentCodeFolders().filter(
    (entry) => entry.toLowerCase() !== clean.toLowerCase(),
  );
  const next = [clean, ...deduped].slice(0, MAX_RECENT_CODE_FOLDERS);
  try {
    window.localStorage.setItem(RECENT_CODE_FOLDERS_KEY, JSON.stringify(next));
  } catch {
    // storage unavailable
  }
  return next;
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
