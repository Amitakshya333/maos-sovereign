export type ActiveView =
  | 'ring'
  | 'code'
  | 'routines'
  | 'inbox'
  | 'mail'
  | 'contacts'
  | 'library'
  | 'vault'
  | 'memory'
  | 'settings'
  | 'onboarding'
  | 'create-coworker'
  | 'chat'
  | 'cockpit'
  | 'evidence'
  | 'knowledge'
  | 'approvals'
  | 'artifacts'
  | 'models'
  | 'audit'
  | 'monitor';

export type ModelRole = 'reasoning' | 'code' | 'vision';

export type NetStatus =
  | { status: 'clean' }
  | { status: 'lan_scoped'; detail: SocketObservation[] }
  | { status: 'violation'; detail: SocketObservation[] }
  | { status: 'monitor_error'; detail: string };

export interface SocketObservation {
  pid: number;
  protocol: string;
  local_addr: string;
  remote_addr: string;
}

export interface HealthResponse {
  status: string;
  version: string;
  mode: string;
}

export interface DaemonStatus {
  model_resident: string | null;
  model_role: ModelRole | null;
  gpu_queue_depth: number;
  vram_used_mb: number | null;
  vram_total_mb: number | null;
  net_status: NetStatus;
  audit_ok: boolean;
  sandbox_tier?: string;
  kb_mode?: string;
}

export interface BotPersona {
  id: string;
  name: string;
  description: string;
  model_role: ModelRole;
  tools: string[];
}

export interface ArtifactItem {
  id: string;
  kind: 'xlsx' | 'docx' | 'pptx' | 'png' | 'text';
  path: string;
  sha256: string;
}

export interface ApprovalItem {
  id: string;
  tool: string;
  args: Record<string, unknown>;
  risk: string;
  decision?: 'allowed' | 'denied' | 'expired';
  submitting?: boolean;
}

export interface ToolCallItem {
  id: string;
  name: string;
  arguments: Record<string, unknown>;
}

export interface ChatThreadMessage {
  id: string;
  sender: 'user' | 'bot' | 'error';
  botId: string;
  text: string;
  thinking?: string;
  toolCalls: ToolCallItem[];
  approvals: ApprovalItem[];
  artifacts: ArtifactItem[];
  streaming?: boolean;
  meta?: string;
}

export interface ChatSessionSummary {
  id: string;
  bot_id: string;
  title: string;
  pinned: boolean;
  archived: boolean;
  owner_user_id?: string;
  created_at?: string;
  updated_at: string;
  message_count?: number;
  preview?: string;
}

export interface PersistedChatMessage {
  id: string;
  sender: string;
  bot_id: string;
  text: string;
  created_at: string;
  attachments?: string[];
  thinking?: string;
  tool_calls?: Array<{ id: string; name: string; arguments: unknown }>;
  approvals?: ApprovalItem[];
  artifacts?: ArtifactItem[];
  meta?: unknown;
}

export interface ChatSessionDetail extends ChatSessionSummary {
  messages: PersistedChatMessage[];
}

export interface LiveSessionRun {
  id: string;
  botId: string;
  prompt: string;
  startedAt: string;
  finishedAt?: string;
  status: 'running' | 'waiting_approval' | 'completed' | 'failed' | 'cancelled';
  toolCalls: ToolCallItem[];
  approvals: ApprovalItem[];
  artifacts: ArtifactItem[];
  modelUsed?: string;
  auditSeq?: number;
  error?: string;
}

export interface SessionEventEntry {
  id: string;
  ts: string;
  source: 'sse' | 'audit' | 'ui';
  kind: string;
  detail: string;
}

export interface KbStatus {
  kb_mode: string;
  doc_count: number;
  chunk_count: number;
  vector_count: number;
  requires_review_count: number;
}

export interface KbHit {
  doc_id: string;
  chunk_id: string;
  text: string;
  score: number;
  source_path: string;
  page: number | null;
  requires_review?: boolean;
}

export interface FailedIngestFile {
  path: string;
  reason: string;
}

export interface IngestWarning {
  path: string;
  page: number | null;
  code: string;
  message: string;
}

export interface IngestResponse {
  ok: boolean;
  ingested_docs: number;
  requires_review_count?: number;
  failed_files?: FailedIngestFile[];
  warnings?: IngestWarning[];
}

export interface AuditEvent {
  seq: number;
  ts: string;
  event: Record<string, unknown>;
  prev_hash: string;
  hash: string;
}

export type AuditVerifyStatus = 'verified' | 'key_missing' | 'tampered' | 'io_error';

export interface AuditVerifyResult {
  ok: boolean;
  status?: AuditVerifyStatus;
  checked_events: number;
  error: string | null;
}

export interface NetmonSnapshot {
  root_pid: number;
  net_status: NetStatus;
  observations: SocketObservation[];
}

export interface ConfiguredModelInfo {
  id: string;
  role: ModelRole;
  has_mmproj: boolean;
  resident: boolean;
  size_bytes: number | null;
  supports_thinking?: boolean;
  available?: boolean;
  missing_reason?: string | null;
}

export interface LoadModelResponse {
  ok: boolean;
  model: ConfiguredModelInfo;
  model_resident: string | null;
  model_role: ModelRole | null;
}

export interface ModelsResponse {
  models: ConfiguredModelInfo[];
  model_resident: string | null;
  model_role: ModelRole | null;
  gpu_queue_depth: number;
  vram_used_mb: number | null;
  vram_total_mb: number | null;
}
