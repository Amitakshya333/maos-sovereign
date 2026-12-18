// Ring wire types. Mirrors docs/ring/CONTRACTS.md C3-C5 & CONTRACTS_V2.md field for field.
// Wire names are the TypeScript names: no renaming, no camel-casing.

export interface RingRootStatus {
  name: string;
  available: boolean;
}

export interface RingMailConfig {
  enabled: boolean;
  from_address: string;
  allowed_recipient_domains: string[];
  send_delay_secs: number;
  reader: 'local' | 'mailpit' | 'none' | string;
  inbox_url: string | null;
  allowed_host_cidrs?: string[];
  ca_cert_path?: string | null;
  relay_enabled?: boolean;
}

export type AvatarGlyph = 'analyst' | 'monitor' | 'writer' | 'librarian' | 'specialist' | 'monogram';

export interface RingAgentInfo {
  id: string;
  name: string;
  role?: string;
  avatar?: string;
  avatar_color?: string;
  avatar_glyph?: AvatarGlyph;
  greeting?: string;
  persona?: string;
  memory_cap_chars?: number;
  skills?: string[];
}

export interface RingDisplayConfig {
  reasoning?: 'off' | 'on';
  tool_activity?: 'off' | 'summary' | 'full';
  developer_mode?: boolean;
}

export interface RingLimits {
  max_plan_steps: number;
  max_delegation_depth: number;
}

export interface RingConfig {
  enabled: boolean;
  mode: string;
  hotkey: string;
  user: string;
  current_user_id?: string;
  current_mail_address?: string;
  roots: RingRootStatus[];
  missing_roots: string[];
  mail: RingMailConfig;
  agents: RingAgentInfo[];
  limits: RingLimits;
  display?: RingDisplayConfig;
}

export interface StartRunRequest {
  prompt: string;
  attachments?: string[];
  mode?: 'run' | 'dry_run';
  auto_approve?: 'none' | 'safe';
  client?: 'overlay' | 'gui' | 'cli' | 'tui' | 'api';
  thread_id?: string;
  bot_id?: string;
  model_id?: string;
  enable_thinking?: boolean;
}

export interface StartRunResponse {
  run_id: string;
  thread_id?: string;
  turn_index?: number;
  events_url: string;
}

export type RingRunStatus =
  | 'running'
  | 'waiting_approval'
  | 'completed'
  | 'partial'
  | 'failed'
  | 'cancelled'
  | 'interrupted';

export interface RingRunSummary {
  run_id: string;
  prompt: string;
  status: RingRunStatus;
  route: string;
  recipe_id: string;
  created_at: string;
  finished_at: string;
  summary: string;
  undoable: string[];
  thread_id?: string | null;
  turn_index?: number;
  thinking_summary?: string | null;
  bot_id?: string | null;
}

export interface RingThreadSummary {
  thread_id: string;
  user_id: string;
  title: string;
  compacted_summary: string;
  active_run_id: string | null;
  waiting_approval: boolean;
  run_count: number;
  created_at: string;
  updated_at: string;
  bot_id?: string | null;
  pinned?: boolean;
  archived?: boolean;
}

export interface RingThreadDetail {
  thread: RingThreadSummary;
  runs: RingRunSummary[];
}

export interface TelemetryEntry {
  id: number;
  scope_id: string;
  user_id: string;
  source: string;
  event_time: string;
  metric_key: string;
  metric_val: string;
  tags: string;
  summary: string;
  raw_json: string;
  created_at: string;
}

export interface InsertTelemetryInput {
  scope_id: string;
  source: string;
  event_time?: string;
  metric_key: string;
  metric_val: string;
  tags?: string;
  summary: string;
  raw_json?: string;
}

export type ProfileCategory = 'style' | 'preference' | 'workflow' | 'reaction';

export interface ProfileEntry {
  id: number;
  category: ProfileCategory | string;
  key: string;
  value: string;
  source_run_id: string;
  confidence: number;
  tainted: boolean;
  updated_at: string;
}

export interface RingPlanStep {
  id: string;
  recipe: string;
  tool: string;
  title: string;
  agent: string;
  effect: string;
  tier: string;
  args: Record<string, unknown>;
  fill: string[];
  status: string;
}

export interface RingPlanPins {
  source_root: string[];
  dest_root: string[];
  recipients: string[];
}

export interface RingPlan {
  plan_id: string;
  run_id: string;
  revision: number;
  source: string;
  goal: string;
  pins: RingPlanPins;
  steps: RingPlanStep[];
  /** Real recipe slot values per instance letter (CONTRACTS Plan fields).
   * Absent on daemons older than the council fix round. */
  slots?: Record<string, Record<string, RingPlanSlotInfo>>;
}

export interface RingPlanSlotInfo {
  value: unknown;
  pin?: string | null;
  slot_type: string;
  required?: boolean;
  values?: string[];
  description?: string;
}

/** Mirrors the daemon draft status enum (CONTRACTS C7), incl. the
 * transitional `sending` state while the transport is delivering. */
export type RingDraftStatus =
  | 'draft'
  | 'blocked'
  | 'queued'
  | 'sending'
  | 'sent'
  | 'cancelled'
  | 'failed';

export interface RingArtifact {
  id: string;
  kind: string;
  path: string;
  sha256: string;
  step_id?: string;
}

export interface RingRunSnapshot {
  run: RingRunSummary;
  plan: RingPlan;
  pending_approval: ApprovalRequiredPayload | null;
  delegations: DelegationPayload[];
  artifacts: RingArtifact[];
  last_seq: number;
}

// --- C4 & V2 event payloads (every data object also carries run_id) ---

export interface RunStartedPayload {
  run_id: string;
  user: string;
  client: string;
  prompt: string;
  mode: string;
  ts: string;
  thread_id?: string;
  turn_index?: number;
}

export interface RoutePayload {
  run_id: string;
  kind: 'recipe' | 'planner' | 'chat';
  recipes: string[];
  family: string;
}

export interface PlanPayload {
  run_id: string;
  plan: RingPlan;
}

export interface StepStartedPayload {
  run_id: string;
  step_id: string;
  tool: string;
  title: string;
  agent_path: string[];
  attempt: number;
}

export interface TokenPayload {
  run_id: string;
  delta: string;
  step_id: string;
  draft?: boolean;
  verified?: boolean;
}

export interface ThinkingPayload {
  run_id: string;
  step_id: string;
  text: string;
  phase: 'plan' | 'step' | 'child';
  ts: string;
}

export interface AgentThoughtPayload {
  run_id: string;
  delegation_id: string;
  bot_id: string;
  agent_path: string[];
  step_title: string;
  text: string;
  tokens_used?: number;
  ts: string;
}

export interface MissingInputPayload {
  run_id: string;
  kind: 'contact' | 'file';
  query: string;
  slot: string;
  allowed_domains?: string[];
}

export interface ToolCallPayload {
  run_id: string;
  id: string;
  name: string;
  arguments: Record<string, unknown>;
  step_id: string;
}

export interface Taint {
  level: 'names' | 'content';
  source: 'file' | 'email' | 'kb' | 'agent';
  ref: string;
  step_id: string;
}

export interface StepResultPayload {
  run_id: string;
  step_id: string;
  status: 'done' | 'failed' | 'skipped' | 'skipped_dry_run' | 'denied';
  summary: string;
  output_preview: unknown;
  artifacts: string[];
  taint_added: Taint[];
  duration_ms: number;
  error: { code: string; message: string } | null;
}

export interface CheckpointPayload {
  run_id: string;
  step_id: string;
  seq: number;
}

export interface AgentFinding {
  claim: string;
  source: string;
}

export interface AgentReport {
  summary: string;
  findings: AgentFinding[];
  remaining: string[];
  // C6.3 #19: present on RING-11+ daemon reports, absent before.
  ok?: boolean;
  tables?: string[];
  artifacts?: string[];
  facts?: Record<string, string>;
  error?: { code: string; message: string } | null;
}

export interface DelegationPayload {
  run_id: string;
  delegation_id: string;
  parent_step_id: string;
  agent_path: string[];
  bot_id: string;
  task: string;
  status: 'started' | 'finished' | 'failed';
  depth: number;
  report: AgentReport | null;
  // Added by RING-11; absent on started events and pre-RING-11 daemons.
  tokens_used?: number;
  // Event time (G5 reads finished.ts - started.ts for the elapsed display).
  ts?: string;
  // Client-preserved: the started payload's ts, carried onto the finished
  // entry by mergeDelegation. Never sent to the daemon.
  started_ts?: string;
}

export interface FileOpPreview {
  idx: number;
  op: string;
  from?: string;
  to: string;
  size?: number;
  conflict: 'renamed' | 'skipped' | null;
}

export interface FileOpsPreview {
  kind: 'file_ops';
  journal_id: string;
  counts: { move: number; mkdir: number; conflicts: number; skipped: number };
  ops: FileOpPreview[];
  truncated: boolean;
}

export interface EmailAttachmentPreview {
  name: string;
  size: number;
  sha256: string;
  source: string;
}

export interface EmailPreview {
  kind: 'email';
  draft_id: string;
  from: string;
  to: string[];
  cc: string[];
  subject: string;
  body: string;
  attachments: EmailAttachmentPreview[];
  policy: { ok: boolean; violations: string[] };
  verifier: { ok: boolean; unsupported: { text: string; reason: string }[] };
  redaction_findings: string[];
  send_delay_secs: number;
  editable: string[];
}

export interface MemoryPreview {
  kind: 'memory';
  items: { kind: string; key: string; value: string }[];
}

export interface UndoPreview {
  kind: 'undo';
  journal_id: string;
  label: string;
  op_count: number;
}

export interface StepPreview {
  kind: 'step';
  tool: string;
  args: Record<string, unknown>;
  reason: string;
}

export type RingPreview = FileOpsPreview | EmailPreview | MemoryPreview | UndoPreview | StepPreview;

export interface ApprovalRequiredPayload {
  run_id: string;
  id: string;
  step_id: string;
  tool: string;
  args: Record<string, unknown>;
  risk: string;
  effect: string;
  tier: string;
  summary: string;
  taint: Taint[];
  preview: RingPreview;
  expires_at: string | null;
  is_routine?: boolean;
}

export interface ApprovalResolvedPayload {
  run_id: string;
  id: string;
  decision: 'allowed' | 'denied' | 'timed_out' | 'auto_allowed';
  by: string;
}

export interface VerifierPayload {
  run_id: string;
  step_id: string;
  ok: boolean;
  unsupported: { text: string; reason: string }[];
}

export interface UndoAvailablePayload {
  run_id: string;
  journal_id: string;
  kind: string;
  label: string;
  op_count: number;
  expires_at: string;
}

export interface NotifyPayload {
  run_id: string;
  title: string;
  body: string;
  level: 'info' | 'success' | 'warning';
}

export interface TokenUsage {
  prompt_tokens: number;
  completion_tokens: number;
}

export interface DonePayload {
  run_id: string;
  status: 'completed' | 'partial' | 'failed' | 'cancelled';
  summary: string;
  model_used: string;
  audit_seq: number;
  remaining: string[];
  undo: string[];
  duration_ms: number;
  model_calls: number;
  thread_id?: string;
  turn_index?: number;
  usage?: TokenUsage;
  missing_contact?: MissingInputPayload | null;
}

export interface ErrorPayload {
  run_id: string;
  code: string;
  message: string;
}

// One parsed SSE frame. token frames carry no id line, so seq is null for them.
export interface RingStreamEvent {
  seq: number | null;
  name: string;
  data: Record<string, unknown>;
}

export interface JournalSummary {
  journal_id: string;
  run_id: string;
  kind: string;
  label: string;
  op_count: number;
  created_at: string;
  expires_at: string;
}

export interface UndoResult {
  ok: boolean;
  undone: number;
  failed: { idx: number; reason: string }[];
}

export interface RingRecipe {
  id: string;
  title: string;
  description: string;
  family: string;
  examples: string[];
}

export interface RingMemoryItem {
  id: number;
  kind: string;
  key: string;
  value: string;
  source_run_id: string;
  updated_at: string;
}

export interface RingContact {
  id: number;
  name: string;
  email: string;
  role: string;
  aliases?: string;
  source: string;
  use_count?: number;
  created_at?: string;
}

export interface PatchContactRequest {
  name?: string;
  email?: string;
  role?: string;
  aliases?: string;
}

export interface EditPlanRequest {
  remove_steps?: string[];
  set_intent?: Record<string, string>;
  set_slots?: Record<string, Record<string, string>>;
}

// --- Coworker v2 contracts (docs/coworker/CONTRACTS.md Section 1, 5, 6) ---

export interface ReplyCitation {
  kind: string;
  ref: string;
  label: string;
  scope?: string;
}

export interface ReplyPayload {
  run_id: string;
  thread_id?: string;
  bot_id?: string;
  text_md: string;
  citations?: ReplyCitation[];
}

export interface ActivitySummaryStep {
  step_id: string;
  label: string;
  ok: boolean;
  agent?: string;
}

export interface ActivitySummaryPayload {
  run_id: string;
  duration_ms: number;
  steps: ActivitySummaryStep[];
  tools_used: number;
  on_device: boolean;
}

export interface MemoryChangedPayload {
  user_id?: string;
  bot_id?: string | null;
  op: 'add' | 'update' | 'delete' | 'consolidate' | 'undo';
  line: string;
  journal_id: string;
}

export interface CardPayload {
  card_id: string;
  thread_id?: string;
  run_id?: string;
  kind: 'approval' | 'question' | 'plan';
  title: string;
  body: string;
  status: 'pending' | 'resolved' | 'expired' | 'denied' | 'inactive';
  expires_at: string | null;
  is_routine?: boolean;
  payload?: Record<string, unknown>;
}

export interface InboxItemPayload {
  item_id: string;
  tab: 'needs_you' | 'fyi' | 'done';
  source: 'run' | 'routine' | 'brief' | 'discovery';
  thread_id?: string;
  run_id?: string;
  routine_id?: string;
  card_id?: string;
  title: string;
  summary: string;
  ref_json?: Record<string, unknown>;
  read_at?: string | null;
  resolved_at?: string | null;
  created_at: string;
}

export interface ThreadFileItem {
  doc_handle?: string;
  vpath: string;
  name: string;
  kind: string;
  role: 'read' | 'produced';
  sha256?: string;
  char_count?: number;
  created_at?: string;
}

export interface ThreadFilesPayload {
  thread_id: string;
  files: ThreadFileItem[];
}

export interface RoutineRow {
  id: string;
  user_id: string;
  bot_id: string;
  title_sentence: string;
  trigger_kind: string;
  schedule: string;
  recipe_id: string;
  mode: string;
  quiet_hours?: string;
  missed_policy?: 'skip' | 'run_once' | string;
  overlap_policy?: 'skip' | 'wait' | string;
  run_location?: 'thread' | 'main' | string;
  enabled: boolean;
  fail_count: number;
  running_since?: string | null;
  last_run_at?: string | null;
  next_run_at?: string | null;
  thread_id?: string | null;
  last_status?: 'queued' | 'running' | 'needs_attention' | 'done' | 'failed' | string;
}

export interface RoutineRunRow {
  id: string;
  routine_id: string;
  run_id?: string | null;
  triggered_at: string;
  finished_at?: string | null;
  gate_outcome: string;
  notify_outcome: string;
  status: 'completed' | 'skipped' | 'failed' | 'waiting_approval' | 'needs_attention' | string;
  summary: string;
  error?: string | null;
}

export interface DomainModel {
  version?: number;
  confirmed: boolean;
  org_kind_guess?: string;
  glossary?: Record<string, string>;
  entities?: Array<{ name: string; plural: string; id_column: string; sources: string[] }>;
  metrics?: Array<{ name: string; unit: string; entity: string; source_column: string; good_direction: string }>;
  events?: Array<string | { name: string; source_column?: string; description?: string }>;
  suggested_scopes?: string[];
  suggested_coworkers?: Array<{
    id: string;
    role_template: string;
    display_name: string;
    persona: string;
    greeting: string;
  }>;
  suggested_routines?: Array<{
    title_sentence: string;
    trigger_kind: string;
    schedule: string;
    recipe_id: string;
    mode: string;
  }>;
}

export interface DiscoveryStatusResponse {
  has_domain: boolean;
  confirmed: boolean;
  sources_profiled: number;
  domain: DomainModel | null;
}

// --- CW-12 Vault, Discovery & Sources contracts (CONTRACTS.md 5.1–5.3) ---

export interface VaultSourceRow {
  source_id: string;
  kind: 'folder' | 'drop_folder' | 'csv' | 'sqlite' | 'imap' | string;
  location: string;
  scope: string;
  labels: string[];
  clearance: 'public' | 'internal' | 'confidential' | 'restricted' | string;
  retention_days: number;
  enabled: boolean;
  last_polled_at?: string | null;
}

export interface SourceProfile {
  source_id: string;
  kind: string;
  row_count: number;
  entity_columns: string[];
  metric_columns: string[];
  timestamp_column?: string | null;
  sample_headings?: string[];
}

export interface DiscoveryDraftResponse {
  draft: DomainModel;
  validation_warnings: string[];
}

export interface DiscoveryConfirmResponse {
  confirmed: boolean;
  confirmed_at: string;
  coworkers_provisioned: string[];
}

export interface VaultTreeNode {
  path: string;
  name: string;
  kind: 'daily' | 'entity' | 'topic' | 'folder' | 'note' | string;
  title?: string;
  date?: string | null;
  tags?: string[];
  anomaly_count?: number;
  updated_at?: string;
  children?: VaultTreeNode[];
}

export interface VaultTreeScope {
  scope: string;
  nodes: VaultTreeNode[];
}

export interface VaultNoteResponse {
  path: string;
  scope: string;
  title?: string;
  kind?: string;
  date?: string | null;
  anomaly_count?: number;
  frontmatter: Record<string, unknown>;
  content_md: string;
  links: string[];
  backlinks?: string[];
  tags: string[];
  sha256: string;
}

export interface VaultBacklinkRow {
  source_path: string;
  title: string;
  snippet: string;
}

export interface VaultTagRow {
  tag: string;
  count: number;
  notes?: string[];
}

export interface VaultGraphNode {
  id?: string;
  path?: string;
  label?: string;
  title?: string;
  scope: string;
  kind: string;
  degree: number;
}

export interface VaultGraphEdge {
  source: string;
  target: string;
  kind: string;
}

export interface VaultGraphResponse {
  nodes: VaultGraphNode[];
  edges: VaultGraphEdge[];
}

export interface VaultCalendarDay {
  date: string;
  path: string;
  scope?: string;
  title?: string;
  anomaly_count: number;
}

export interface VaultCalendarResponse {
  month: string;
  days: VaultCalendarDay[];
}

export interface VaultSearchHit {
  doc_id?: string;
  title: string;
  path: string;
  scope: string;
  snippet: string;
  score: number;
}

// --- CW-06 Memory v2 & Inbox v2 contracts (CONTRACTS.md 5.4 & 5.5, A6, A8) ---

export type MemoryInclusion = 'always' | 'relevant';

export interface MemoryV2Item {
  id: string | number;
  bot_id?: string | null;
  kind: string;
  key: string;
  value: string;
  inclusion: MemoryInclusion;
  quote?: string | null;
  source_run_id?: string | null;
  updated_at: string;
}

export interface MemoryStats {
  about_me_chars: number;
  about_me_cap: number;
  coworker_chars: number;
  coworker_cap: number;
}

export interface MemoryGetResponse {
  about_me: ProfileEntry[];
  coworker_memory: {
    always: MemoryV2Item[];
    relevant: MemoryV2Item[];
  };
  stats: MemoryStats;
}

export interface MemoryJournalEntry {
  id?: number;
  journal_id: string;
  user_id?: string;
  target?: 'about_me' | 'coworker';
  target_kind?: 'profile' | 'memory' | string;
  bot_id?: string | null;
  item_key?: string;
  op: 'add' | 'update' | 'delete' | 'consolidate' | 'undo' | 'bulk_clear' | string;
  summary?: string;
  quote?: string | null;
  item_id?: string | number | null;
  before_json?: string | null;
  after_json?: string | null;
  source_run_id?: string | null;
  tainted?: boolean;
  undone: boolean;
  created_at: string;
  undone_at?: string | null;
}

export interface BriefSectionBullet {
  text: string;
  scope?: string;
  ref?: string;
}

export interface BriefSection {
  title: string;
  bullets: BriefSectionBullet[];
}

export interface BriefResponse {
  date: string;
  generated_at: string;
  llm_used: boolean;
  sections: BriefSection[];
}

export interface InboxCounts {
  needs_you: number;
  fyi: number;
  done: number;
}

export interface InboxListResponse {
  items: InboxItemPayload[];
  counts: InboxCounts;
}

export type InboxResolveAction =
  | 'approve_once'
  | 'approve_always'
  | 'deny'
  | 'answer'
  | 'dismiss';

export interface InboxResolveResponse {
  item: InboxItemPayload;
  card_status: 'pending' | 'resolved' | 'expired' | 'denied' | 'inactive' | string;
}

// --- Multi-user LAN & Local Mail (wave-1 contract) ---

export interface MailAccount {
  user_id: string;
  email_address: string;
  display_name: string;
  smtp_username: string;
  enabled: boolean;
  has_password?: boolean;
  created_at?: string;
  updated_at?: string;
}

export interface UpsertMailAccountRequest {
  email_address: string;
  display_name: string;
  smtp_username: string;
  enabled: boolean;
  password?: string;
}

export interface MailMessageSummary {
  id: string;
  folder: 'inbox' | 'sent' | string;
  from_address: string;
  to_addresses: string[];
  cc_addresses?: string[];
  subject: string;
  snippet?: string;
  source: 'local' | 'peer' | 'smtp' | 'mailpit' | string;
  unread: boolean;
  sent_at: string;
  created_at?: string;
  has_attachments?: boolean;
}

export interface MailMessageDetail extends MailMessageSummary {
  body_text: string;
  body_html?: string | null;
  attachments?: { name: string; size?: number; content_type?: string }[];
  run_id?: string | null;
  reply_to_id?: string | null;
}

export interface MailMessagesResponse {
  reader: 'local' | 'mailpit' | 'none' | string;
  account: MailAccount | null;
  messages: MailMessageSummary[];
}

export interface MailPeer {
  id: string;
  name: string;
  host: string;
  port: number;
  tls_mode?: 'starttls' | 'tls' | 'plain' | string;
  allowed_domains?: string[];
  enabled?: boolean;
  created_at?: string;
}

export interface AddMailPeerRequest {
  name: string;
  host: string;
  port: number;
  tls_mode?: string;
  allowed_domains?: string[];
  enabled?: boolean;
}

export interface MailTestResponse {
  ok: boolean;
  message: string;
}
