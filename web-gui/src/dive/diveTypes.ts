// MAOS Dive wire types — frozen in docs/dive/CONTRACTS.md sections 3-4 (DV-00).
// Field names mirror the SSE/HTTP payloads exactly (snake_case on the wire).

export type DiveMode = 'dry_run' | 'background' | 'drive';

export type DivePhase =
  | 'idle'
  | 'listening'
  | 'thinking'
  | 'working'
  | 'needs_you'
  | 'paused'
  | 'done'
  | 'stopped'
  | 'could_not';

export interface DiveStateEvent {
  run_id: string | null;
  state: DivePhase;
  mode: DiveMode;
  target_app: string | null;
  turn: number;
  max_turns: number;
  lease_expires_at: string | null;
  reason: string | null;
  ts: string;
}

export interface DiveCaptionEvent {
  session_id: string;
  text: string;
  is_final: boolean;
  /** Wire value; the UI only ever surfaces "whisper" or "typed". */
  engine: string;
  confidence: number | null;
  ts: string;
}

export interface DiveActionEvent {
  run_id: string;
  turn: number;
  seq: number;
  verb: string;
  human_summary: string;
  raw_line: string;
  target_role: string | null;
  target_name: string | null;
  gate_verdict: 'allow' | 'confirm' | 'deny';
  outcome: string;
  settle: 'changed' | 'unchanged' | 'na';
  typed_len: number | null;
  ts: string;
}

export interface DiveConfirmEvent {
  run_id: string;
  approval_id: string;
  scope: 'run' | 'action';
  verb: string | null;
  summary: string;
  target_app: string;
  target_name: string | null;
  reason: string;
  risk_tier: 'standard' | 'confirm_only';
  countdown_s: number;
  /** Always false for confirm-class actions (CONTRACTS section 3). */
  allow_always: boolean;
  expires_at: string;
  ts: string;
}

export type DiveDoneStatus = 'done' | 'done_unverified' | 'stopped' | 'could_not' | 'stuck' | 'timeout';

export interface DiveDoneEvent {
  run_id: string;
  status: DiveDoneStatus;
  model_claim: 'done' | 'fail' | 'none';
  model_summary?: string | null;
  verified: boolean | null;
  verify_reason: string | null;
  turns: number;
  elapsed_ms: number;
  model_swaps: number;
  ts: string;
}

export interface DiveStreamEvent {
  seq: number | null;
  name: string;
  data: Record<string, unknown>;
}

// --- HTTP (CONTRACTS section 4) ---

export interface DiveCreateRunRequest {
  task: string;
  mode: DiveMode;
  target_app?: string;
  target_hwnd?: number;
  source: 'text' | 'voice' | 'island' | 'ring' | 'cli';
  /** Server-enforced mute flag for Paradee TTS talk-back on voice-initiated runs. */
  tts_muted?: boolean;
}

export interface DiveCreateRunResponse {
  run_id: string;
  state: string;
  lease_id: string;
  lease_expires_at: string;
  approval_id: string | null;
  resolved_target_app?: string;
  resolved_target_hwnd?: number;
  auto_targeted?: boolean;
}

export interface DiveStopRunResponse {
  run_id: string;
  stopped: boolean;
  released_keys: string[];
}

export interface DiveVoiceStartResponse {
  session_id: string;
  engine: string;
  hotkey: string;
}

export interface DiveVoiceStopResponse {
  session_id: string;
  final_text: string;
  rtf: number;
  duration_ms: number;
  cancelled: boolean;
}

export interface DiveStatusResponse {
  enabled: boolean;
  default_mode: DiveMode;
  voice_enabled: boolean;
  voice_engine: string;
  voice_hotkey: string;
  voice_error: string | null;
  dive_available: boolean;
  last_target_app?: string | null;
  last_target_hwnd?: number | null;
  session_steps?: string[];
}

export interface DiveTargetWindow {
  hwnd: number;
  pid: number;
  app: string;
  title: string;
}

export interface DiveWindowsResponse {
  windows: DiveTargetWindow[];
}
