// Ring daemon client. Same hand-written fetch style as api/client.ts streamChat.
// Uses getSessionToken() because authHeaders() is not exported from api/client.ts.
import { getSessionToken } from '../api/client';
import type {
  AddMailPeerRequest,
  BriefResponse,
  DiscoveryConfirmResponse,
  DiscoveryDraftResponse,
  DiscoveryStatusResponse,
  DomainModel,
  EditPlanRequest,
  InboxListResponse,
  InboxResolveAction,
  InboxResolveResponse,
  InsertTelemetryInput,
  JournalSummary,
  MailAccount,
  MailMessageDetail,
  MailMessagesResponse,
  MailPeer,
  MailTestResponse,
  MemoryGetResponse,
  MemoryInclusion,
  MemoryJournalEntry,
  MemoryV2Item,
  PatchContactRequest,
  ProfileEntry,
  RingConfig,
  RingContact,
  RingMemoryItem,
  RingPlan,
  RingRecipe,
  RingRunSnapshot,
  RingRunStatus,
  RingRunSummary,
  RingStreamEvent,
  RingThreadDetail,
  RingThreadSummary,
  RoutineRow,
  RoutineRunRow,
  SourceProfile,
  StartRunRequest,
  StartRunResponse,
  TelemetryEntry,
  ThreadFileItem,
  UndoResult,
  UpsertMailAccountRequest,
  VaultBacklinkRow,
  VaultCalendarResponse,
  VaultGraphResponse,
  VaultNoteResponse,
  VaultSearchHit,
  VaultSourceRow,
  VaultTagRow,
  VaultTreeScope,
} from './ringTypes';

export class RingApiError extends Error {
  status: number;
  code: string;
  run_id?: string;

  constructor(status: number, code: string, message: string, run_id?: string) {
    super(message);
    this.name = 'RingApiError';
    this.status = status;
    this.code = code;
    this.run_id = run_id;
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
    let run_id: string | undefined;
    try {
      const parsed = JSON.parse(body) as { error?: string; run_id?: string };
      if (typeof parsed.error === 'string' && parsed.error.trim()) {
        detail = parsed.error.trim();
        code = detail.split(':')[0].trim() || code;
      }
      if (typeof parsed.run_id === 'string') run_id = parsed.run_id;
    } catch {
      // plain text fallback
    }
    throw new RingApiError(res.status, code, detail, run_id);
  }
  return res.json() as Promise<T>;
}

export function isRingDisabled(err: unknown): boolean {
  return err instanceof RingApiError && err.status === 404 && err.code === 'ring_disabled';
}

// GET /api/ring/config. Returns null when Ring is switched off (404 ring_disabled).
export async function getRingConfig(): Promise<RingConfig | null> {
  try {
    return await apiJson<RingConfig>('/api/ring/config');
  } catch (err) {
    if (isRingDisabled(err)) return null;
    throw err;
  }
}

export async function startRun(req: StartRunRequest): Promise<StartRunResponse> {
  return apiJson<StartRunResponse>('/api/ring/runs', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req),
  });
}

export async function listRuns(limit = 20, status?: RingRunStatus): Promise<RingRunSummary[]> {
  const qs = status ? `?limit=${limit}&status=${status}` : `?limit=${limit}`;
  const data = await apiJson<{ runs: RingRunSummary[] }>(`/api/ring/runs${qs}`);
  return data.runs ?? [];
}

export async function getRun(run_id: string): Promise<RingRunSnapshot> {
  return apiJson<RingRunSnapshot>(`/api/ring/runs/${encodeURIComponent(run_id)}`);
}

export async function cancelRun(run_id: string): Promise<{ ok: boolean; status: string }> {
  return apiJson(`/api/ring/runs/${encodeURIComponent(run_id)}/cancel`, { method: 'POST' });
}

export async function resumeRun(run_id: string): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/runs/${encodeURIComponent(run_id)}/resume`, { method: 'POST' });
}

export async function steerRun(
  run_id: string,
  action: 'cancel' | 'note',
  note?: string,
): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/runs/${encodeURIComponent(run_id)}/steer`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ action, ...(note ? { note } : {}) }),
  });
}

export async function editPlan(run_id: string, req: EditPlanRequest): Promise<{ ok: boolean; plan: RingPlan }> {
  return apiJson(`/api/ring/runs/${encodeURIComponent(run_id)}/plan`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req),
  });
}

export async function decideRingApproval(
  id: string,
  allow: boolean,
  edits?: { subject?: string; body?: string },
  exclude_ops?: number[],
): Promise<{ ok: boolean; id: string; decision: string }> {
  const body: Record<string, unknown> = { allow };
  if (edits && Object.keys(edits).length > 0) body.edits = edits;
  if (exclude_ops && exclude_ops.length > 0) body.exclude_ops = exclude_ops;
  return apiJson(`/api/approvals/${encodeURIComponent(id)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
}

export async function listThreadsFiltered(opts?: {
  limit?: number;
  q?: string;
  archived?: 'false' | 'true' | 'all';
}): Promise<RingThreadSummary[]> {
  const qs = new URLSearchParams();
  qs.set('limit', String(opts?.limit ?? 50));
  if (opts?.q && opts.q.trim()) qs.set('q', opts.q.trim());
  if (opts?.archived) qs.set('archived', opts.archived);
  try {
    const data = await apiJson<{ threads: RingThreadSummary[] }>(`/api/ring/threads?${qs.toString()}`);
    return data.threads ?? [];
  } catch (err) {
    // Fallback cleanly when connected to a daemon without /api/ring/threads.
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function listThreads(limit = 50): Promise<RingThreadSummary[]> {
  return listThreadsFiltered({ limit });
}

export async function getThreadDetail(thread_id: string): Promise<RingThreadDetail> {
  return apiJson<RingThreadDetail>(`/api/ring/threads/${encodeURIComponent(thread_id)}`);
}

export async function patchThread(
  thread_id: string,
  body: { title?: string; pinned?: boolean; archived?: boolean },
): Promise<RingThreadSummary> {
  const data = await apiJson<{ thread: RingThreadSummary }>(
    `/api/ring/threads/${encodeURIComponent(thread_id)}`,
    {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    },
  );
  return data.thread;
}

export async function deleteThread(
  thread_id: string,
): Promise<{ deleted: boolean; thread_id: string }> {
  return apiJson<{ deleted: boolean; thread_id: string }>(
    `/api/ring/threads/${encodeURIComponent(thread_id)}`,
    { method: 'DELETE' },
  );
}

export async function queryTelemetry(params?: {
  q?: string;
  scope?: string;
  metric_key?: string;
  limit?: number;
}): Promise<TelemetryEntry[]> {
  const qs = new URLSearchParams();
  if (params?.q) qs.set('q', params.q);
  if (params?.scope) qs.set('scope', params.scope);
  if (params?.metric_key) qs.set('metric_key', params.metric_key);
  qs.set('limit', String(params?.limit ?? 50));
  try {
    const data = await apiJson<{ items: TelemetryEntry[] }>(`/api/ring/telemetry?${qs.toString()}`);
    return data.items ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function recordTelemetry(input: InsertTelemetryInput): Promise<TelemetryEntry> {
  const data = await apiJson<{ item: TelemetryEntry }>('/api/ring/telemetry', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      ...input,
      tags: input.tags ?? '',
      raw_json: input.raw_json ?? '{}',
    }),
  });
  return data.item;
}

export async function listProfile(): Promise<ProfileEntry[]> {
  try {
    const data = await apiJson<{ items: ProfileEntry[] }>('/api/ring/profile');
    return data.items ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function upsertProfile(category: string, key: string, value: string): Promise<ProfileEntry> {
  const data = await apiJson<{ item: ProfileEntry }>('/api/ring/profile', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ category, key, value }),
  });
  return data.item;
}

export async function deleteProfile(id: number): Promise<{ deleted: boolean }> {
  return apiJson(`/api/ring/profile/${id}`, { method: 'DELETE' });
}

export interface ArtifactItem {
  id: string;
  kind: string;
  path: string;
  sha256?: string;
}

export async function listArtifacts(): Promise<ArtifactItem[]> {
  const data = await apiJson<{ artifacts?: ArtifactItem[] }>('/api/artifacts');
  return Array.isArray(data.artifacts) ? data.artifacts : [];
}

export async function fetchArtifactTextPreview(
  id: string,
  maxChars = 12000,
): Promise<{ text: string; truncated: boolean }> {
  const res = await fetch(`/api/artifacts/${encodeURIComponent(id)}`, {
    headers: headers(),
  });
  if (!res.ok) {
    const detail = (await res.text().catch(() => '')) || res.statusText;
    throw new RingApiError(res.status, `http_${res.status}`, detail);
  }
  const maxBytes = maxChars * 4;
  if (!res.body) {
    const full = await res.text();
    if (full.length <= maxChars) return { text: full, truncated: false };
    return { text: full.slice(0, maxChars), truncated: true };
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let text = '';
  let readBytes = 0;
  let truncated = false;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) {
        readBytes += value.byteLength;
        text += decoder.decode(value, { stream: true });
        if (text.length >= maxChars || readBytes >= maxBytes) {
          truncated = true;
          void reader.cancel().catch(() => {});
          break;
        }
      }
    }
    text += decoder.decode();
  } finally {
    reader.releaseLock();
  }
  if (text.length > maxChars) {
    return { text: text.slice(0, maxChars), truncated: true };
  }
  return { text, truncated };
}

export async function listUndo(): Promise<JournalSummary[]> {
  const data = await apiJson<{ journals: JournalSummary[] }>('/api/ring/undo');
  return data.journals ?? [];
}

export async function undoJournal(journal_id: string): Promise<UndoResult> {
  return apiJson(`/api/ring/undo/${encodeURIComponent(journal_id)}`, { method: 'POST' });
}

export async function listRecipes(): Promise<RingRecipe[]> {
  const data = await apiJson<{ recipes: RingRecipe[] }>('/api/ring/recipes');
  return data.recipes ?? [];
}

export async function listMemory(): Promise<RingMemoryItem[]> {
  const data = await apiJson<{ items: RingMemoryItem[] }>('/api/ring/memory');
  return data.items ?? [];
}

export async function saveMemory(kind: string, key: string, value: string): Promise<{ ok: boolean; id: number }> {
  return apiJson('/api/ring/memory', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ kind, key, value }),
  });
}

export async function deleteMemory(id: number): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/memory/${id}`, { method: 'DELETE' });
}

export async function listContacts(q?: string): Promise<RingContact[]> {
  const qs = q ? `?q=${encodeURIComponent(q)}` : '';
  const data = await apiJson<{ contacts: RingContact[] }>(`/api/ring/contacts${qs}`);
  return data.contacts ?? [];
}

export async function addContact(
  name: string,
  email: string,
  role: string,
  aliases?: string,
): Promise<{ ok: boolean; id: number; contact?: RingContact }> {
  return apiJson('/api/ring/contacts', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(aliases !== undefined ? { name, email, role, aliases } : { name, email, role }),
  });
}

export async function patchContact(
  id: number,
  req: PatchContactRequest,
): Promise<RingContact> {
  const data = await apiJson<RingContact | { contact: RingContact }>(
    `/api/ring/contacts/${encodeURIComponent(String(id))}`,
    {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(req),
    },
  );
  return 'contact' in data ? data.contact : data;
}

export async function deleteContact(id: number): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/contacts/${id}`, { method: 'DELETE' });
}

// --- Multi-user LAN & Local Mail APIs ---

export async function listMailMessages(opts?: {
  folder?: 'inbox' | 'sent';
  q?: string;
  limit?: number;
}): Promise<MailMessagesResponse> {
  const qs = new URLSearchParams();
  if (opts?.folder) qs.set('folder', opts.folder);
  if (opts?.q) qs.set('q', opts.q);
  qs.set('limit', String(opts?.limit ?? 50));
  return apiJson<MailMessagesResponse>(`/api/ring/mail/messages?${qs.toString()}`);
}

export async function getMailMessage(msgId: string): Promise<MailMessageDetail> {
  const data = await apiJson<{ message: MailMessageDetail }>(
    `/api/ring/mail/messages/${encodeURIComponent(msgId)}`,
  );
  return data.message;
}

export async function markMailMessageRead(msgId: string): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/mail/messages/${encodeURIComponent(msgId)}/read`, {
    method: 'POST',
  });
}

export async function listMailAccounts(): Promise<MailAccount[]> {
  const data = await apiJson<{ accounts: MailAccount[] }>('/api/ring/mail/accounts');
  return data.accounts ?? [];
}

export async function upsertMailAccount(
  userId: string,
  req: UpsertMailAccountRequest,
): Promise<MailAccount> {
  const data = await apiJson<MailAccount | { account: MailAccount }>(
    `/api/ring/mail/accounts/${encodeURIComponent(userId)}`,
    {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(req),
    },
  );
  return 'account' in data ? data.account : data;
}

export async function deleteMailAccount(userId: string): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/mail/accounts/${encodeURIComponent(userId)}`, {
    method: 'DELETE',
  });
}

export async function listMailPeers(): Promise<MailPeer[]> {
  const data = await apiJson<{ peers: MailPeer[] }>('/api/ring/mail/peers');
  return data.peers ?? [];
}

export async function addMailPeer(req: AddMailPeerRequest): Promise<MailPeer> {
  const data = await apiJson<MailPeer | { peer: MailPeer }>('/api/ring/mail/peers', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req),
  });
  return 'peer' in data ? data.peer : data;
}

export async function deleteMailPeer(peerId: string): Promise<{ ok: boolean }> {
  return apiJson(`/api/ring/mail/peers/${encodeURIComponent(peerId)}`, {
    method: 'DELETE',
  });
}

export async function testMailConnection(req?: {
  host?: string;
  port?: number;
}): Promise<MailTestResponse> {
  return apiJson<MailTestResponse>('/api/ring/mail/test', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req ?? {}),
  });
}

export async function getThreadFiles(thread_id: string): Promise<ThreadFileItem[]> {
  try {
    const data = await apiJson<{ files: ThreadFileItem[] }>(`/api/threads/${encodeURIComponent(thread_id)}/files`);
    return data.files ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function getMemoryV2(bot_id?: string): Promise<MemoryGetResponse> {
  const qs = bot_id ? `?bot_id=${encodeURIComponent(bot_id)}` : '';
  return apiJson<MemoryGetResponse>(`/api/memory${qs}`);
}

export async function addMemoryV2(req: {
  target: 'about_me' | 'coworker';
  bot_id?: string;
  kind: string;
  key: string;
  value: string;
  inclusion?: MemoryInclusion;
  quote?: string;
}): Promise<{ item: MemoryV2Item | ProfileEntry; journal_id: string }> {
  return apiJson('/api/memory', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req),
  });
}

export async function patchMemoryV2(
  id: string | number,
  patch: {
    value?: string;
    inclusion?: MemoryInclusion;
    target?: 'about_me' | 'coworker';
    bot_id?: string;
  },
): Promise<{ item: MemoryV2Item | ProfileEntry; journal_id: string }> {
  return apiJson(`/api/memory/${encodeURIComponent(String(id))}`, {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  });
}

export async function deleteMemoryV2(
  id: string | number,
  target: 'about_me' | 'coworker',
  bot_id?: string,
): Promise<{ deleted: boolean; journal_id: string }> {
  const qs = new URLSearchParams({ target });
  if (bot_id) qs.set('bot_id', bot_id);
  return apiJson(`/api/memory/${encodeURIComponent(String(id))}?${qs.toString()}`, {
    method: 'DELETE',
  });
}

export async function clearMemoryV2(
  target: 'about_me' | 'coworker',
  bot_id?: string,
  ids?: Array<string | number>,
): Promise<{ cleared: number; journal_id: string }> {
  void ids; // bulk clear is server-side only; per-item fallback broke Undo (M-07).
  return apiJson('/api/memory/clear', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ target, ...(bot_id ? { bot_id } : {}) }),
  });
}

export async function getMemoryJournal(limit = 50): Promise<MemoryJournalEntry[]> {
  try {
    const data = await apiJson<{ entries: MemoryJournalEntry[] }>(`/api/memory/journal?limit=${limit}`);
    return data.entries ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function undoMemoryJournal(journal_id: string): Promise<{ undone: boolean; journal_id: string }> {
  return apiJson(`/api/memory/undo/${encodeURIComponent(journal_id)}`, { method: 'POST' });
}

export async function listInbox(
  tab?: 'needs_you' | 'fyi' | 'done',
  limit = 50,
): Promise<InboxListResponse> {
  const qs = new URLSearchParams({ limit: String(limit) });
  if (tab) qs.set('tab', tab);
  try {
    return await apiJson<InboxListResponse>(`/api/inbox?${qs.toString()}`);
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) {
      return { items: [], counts: { needs_you: 0, fyi: 0, done: 0 } };
    }
    throw err;
  }
}

export interface LibraryFileItem {
  vpath: string;
  name: string;
  kind: string;
  role: 'read' | 'produced';
  created_at?: string;
  doc_handle?: string;
  bot_id?: string;
}

// GET /api/ring/files -> [] when the endpoint is absent (404). Tolerates
// { files: [...] } or a bare array, entries as { vpath|path, ... } objects.
export async function listLibraryFiles(): Promise<LibraryFileItem[]> {
  let data: unknown;
  try {
    data = await apiJson<unknown>('/api/ring/files');
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
  const raw = Array.isArray(data) ? data : (data as { files?: unknown } | null)?.files;
  if (!Array.isArray(raw)) return [];
  const out: LibraryFileItem[] = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== 'object') continue;
    const e = entry as Record<string, unknown>;
    const vpath = typeof e.vpath === 'string' ? e.vpath : typeof e.path === 'string' ? e.path : '';
    if (!vpath) continue;
    out.push({
      vpath,
      name: typeof e.name === 'string' && e.name ? e.name : vpath.split(/[\\/]/).pop() || vpath,
      kind: typeof e.kind === 'string' && e.kind ? e.kind : 'file',
      role: e.role === 'produced' ? 'produced' : 'read',
      created_at: typeof e.created_at === 'string' ? e.created_at : undefined,
      doc_handle: typeof e.doc_handle === 'string' ? e.doc_handle : undefined,
      bot_id: typeof e.bot_id === 'string' ? e.bot_id : undefined,
    });
  }
  return out;
}

const INBOX_BRIEF_STORAGE_KEY = 'maos:inbox:brief';

// PUT /api/inbox/brief. Daemons predating the endpoint answer 404: fall back
// to localStorage so edits still persist on this device.
export async function saveInboxBrief(
  brief: BriefResponse,
): Promise<{ persisted: 'server' | 'local' }> {
  try {
    await apiJson('/api/inbox/brief', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ date: brief.date, sections: brief.sections }),
    });
    return { persisted: 'server' };
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) {
      try {
        window.localStorage.setItem(INBOX_BRIEF_STORAGE_KEY, JSON.stringify(brief));
      } catch {
        // storage unavailable: caller still keeps the in-memory brief
      }
      return { persisted: 'local' };
    }
    throw err;
  }
}

export async function getInboxBrief(date?: string): Promise<BriefResponse | null> {
  const qs = date ? `?date=${encodeURIComponent(date)}` : '';
  try {
    return await apiJson<BriefResponse>(`/api/inbox/brief${qs}`);
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return null;
    throw err;
  }
}

export async function resolveInboxItem(
  item_id: string,
  body: {
    action: InboxResolveAction;
    answer?: string;
    edits?: Record<string, unknown>;
  },
): Promise<InboxResolveResponse> {
  return apiJson<InboxResolveResponse>(`/api/inbox/${encodeURIComponent(item_id)}/resolve`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
}

export async function listRoutines(bot_id?: string): Promise<RoutineRow[]> {
  const qs = bot_id ? `?bot_id=${encodeURIComponent(bot_id)}` : '';
  try {
    const data = await apiJson<{ routines: RoutineRow[] }>(`/api/routines${qs}`);
    return data.routines ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function patchRoutine(
  id: string,
  patch: {
    enabled?: boolean;
    schedule?: string;
    quiet_hours?: string;
    mode?: string;
    missed_policy?: string;
    overlap_policy?: string;
    run_location?: string;
  },
): Promise<RoutineRow> {
  const data = await apiJson<{ routine: RoutineRow }>(`/api/routines/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  });
  return data.routine;
}

export async function createRoutine(req: {
  bot_id: string;
  title_sentence: string;
  trigger_kind: string;
  schedule: string;
  recipe_id: string;
  mode?: string;
  quiet_hours?: string;
  missed_policy?: string;
  overlap_policy?: string;
  run_location?: string;
  thread_id?: string;
}): Promise<RoutineRow> {
  const data = await apiJson<{ routine: RoutineRow }>('/api/routines', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req),
  });
  return data.routine;
}

export async function runRoutineNow(id: string): Promise<RoutineRunRow> {
  const data = await apiJson<{ routine_run: RoutineRunRow }>(`/api/routines/${encodeURIComponent(id)}/run`, {
    method: 'POST',
  });
  return data.routine_run;
}

export async function deleteRoutine(id: string): Promise<{ deleted: boolean; id: string }> {
  return apiJson(`/api/routines/${encodeURIComponent(id)}`, { method: 'DELETE' });
}

export async function listRoutineRuns(id: string, limit = 20): Promise<RoutineRunRow[]> {
  try {
    const data = await apiJson<{ runs: RoutineRunRow[] }>(`/api/routines/${encodeURIComponent(id)}/runs?limit=${limit}`);
    return data.runs ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function getDiscoveryStatus(): Promise<DiscoveryStatusResponse | null> {
  try {
    return await apiJson<DiscoveryStatusResponse>('/api/discovery/status');
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return null;
    throw err;
  }
}

export async function runDiscoveryProfile(source_id?: string): Promise<SourceProfile[]> {
  const data = await apiJson<{ profiles: SourceProfile[] }>('/api/discovery/profile', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(source_id ? { source_id } : {}),
  });
  return data.profiles ?? [];
}

export async function runDiscoveryDraft(source_ids?: string[]): Promise<DiscoveryDraftResponse> {
  return apiJson<DiscoveryDraftResponse>('/api/discovery/draft', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(source_ids ? { source_ids } : {}),
  });
}

export async function confirmDiscoveryDomain(domain: DomainModel): Promise<DiscoveryConfirmResponse> {
  return apiJson<DiscoveryConfirmResponse>('/api/discovery/confirm', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ domain }),
  });
}

// --- CONTRACTS 5.1 /api/vault/* ---

export async function listVaultSources(): Promise<VaultSourceRow[]> {
  try {
    const data = await apiJson<{ sources: VaultSourceRow[] }>('/api/vault/sources');
    return data.sources ?? [];
  } catch (err) {
    if (err instanceof RingApiError && err.status === 404) return [];
    throw err;
  }
}

export async function addVaultSource(req: {
  kind: string;
  location: string;
  scope: string;
  labels?: string[];
  clearance?: string;
  retention_days?: number;
}): Promise<VaultSourceRow> {
  const data = await apiJson<{ source: VaultSourceRow }>('/api/vault/sources', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(req),
  });
  return data.source;
}

export async function deleteVaultSource(id: string): Promise<{ deleted: boolean; source_id: string }> {
  return apiJson(`/api/vault/sources/${encodeURIComponent(id)}`, { method: 'DELETE' });
}

export async function getVaultTree(scope?: string): Promise<VaultTreeScope[]> {
  const qs = scope ? `?scope=${encodeURIComponent(scope)}` : '';
  const data = await apiJson<{ scopes: VaultTreeScope[] }>(`/api/vault/tree${qs}`);
  return data.scopes ?? [];
}

export async function getVaultNote(path: string): Promise<VaultNoteResponse> {
  return apiJson<VaultNoteResponse>(`/api/vault/note?path=${encodeURIComponent(path)}`);
}

export async function getVaultBacklinks(path: string): Promise<VaultBacklinkRow[]> {
  const data = await apiJson<{ path: string; backlinks: VaultBacklinkRow[] }>(
    `/api/vault/backlinks?path=${encodeURIComponent(path)}`,
  );
  return data.backlinks ?? [];
}

export async function getVaultTags(scope?: string): Promise<VaultTagRow[]> {
  const qs = scope ? `?scope=${encodeURIComponent(scope)}` : '';
  const data = await apiJson<{ tags: VaultTagRow[] }>(`/api/vault/tags${qs}`);
  return data.tags ?? [];
}

export async function getVaultGraph(scope?: string): Promise<VaultGraphResponse> {
  const qs = scope ? `?scope=${encodeURIComponent(scope)}` : '';
  return apiJson<VaultGraphResponse>(`/api/vault/graph${qs}`);
}

export async function getVaultCalendar(month: string, scope?: string): Promise<VaultCalendarResponse> {
  const qs = new URLSearchParams({ month });
  if (scope) qs.set('scope', scope);
  return apiJson<VaultCalendarResponse>(`/api/vault/calendar?${qs.toString()}`);
}

export async function searchVault(q: string, scope?: string, limit = 20): Promise<VaultSearchHit[]> {
  const qs = new URLSearchParams({ q, limit: String(limit) });
  if (scope) qs.set('scope', scope);
  const data = await apiJson<{ hits: VaultSearchHit[] }>(`/api/vault/search?${qs.toString()}`);
  return data.hits ?? [];
}

export async function runVaultDigest(scope?: string, date?: string): Promise<{ digests_written: number; notes: string[] }> {
  const resolvedDate = date || new Date().toISOString().slice(0, 10);
  return apiJson('/api/vault/digest/run', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ date: resolvedDate, ...(scope ? { scope } : {}) }),
  });
}

export async function exportVaultScope(
  scope: string,
  dest_dir: string,
): Promise<{ exported_files: number; scope: string; dest_dir: string }> {
  try {
    return await apiJson('/api/vault/export', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ scope, dest_dir }),
    });
  } catch (err) {
    if (err instanceof RingApiError && (err.status === 404 || err.status === 405)) {
      throw new RingApiError(
        err.status,
        'export_unavailable',
        'External Markdown export is not enabled on this server.',
      );
    }
    throw err;
  }
}

// GET /api/ring/runs/{id}/events. Parses id:/event:/data: lines by hand like
// streamChat, ignores comment lines starting with ':', resolves the last seq.
export async function streamRunEvents(
  run_id: string,
  after: number,
  onEvent: (evt: RingStreamEvent) => void,
  signal?: AbortSignal,
): Promise<number> {
  return readEventStream(`/api/ring/runs/${encodeURIComponent(run_id)}/events?after=${after}`, after, onEvent, signal);
}

/** Fires on connect and whenever any of the user's runs starts or ends, whoever started it. */
export async function streamActivity(onChange: () => void, signal: AbortSignal): Promise<void> {
  await readEventStream('/api/ring/activity', 0, onChange, signal, onChange);
}

async function readEventStream(
  path: string,
  after: number,
  onEvent: (evt: RingStreamEvent) => void,
  signal?: AbortSignal,
  onOpen?: () => void,
): Promise<number> {
  const res = await fetch(path, {
    headers: headers(),
    signal,
  });
  if (!res.ok || !res.body) {
    const errText = await res.text().catch(() => res.statusText);
    throw new RingApiError(res.status, `http_${res.status}`, errText || 'Ring event stream failed');
  }
  onOpen?.();
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let lastSeq = after;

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
