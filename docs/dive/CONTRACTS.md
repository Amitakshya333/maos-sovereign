# MAOS Dive — Frozen Contracts (`CONTRACTS.md`)

> Status: **FROZEN candidate (DV-00)** — awaits `"CONTRACTS APPROVED"` from Claude (`wJ:p9`) before merge to `main`.
> Once merged, Eyes+Brain (`DV-01`/`DV-03`), Hands+Voice (`DV-02`/`DV-06`), Gate (`DV-04`/`DV-07`), and UI (`DV-05`) implement strictly against this file and **never edit it**.

---

## 1. `Desktop` Trait (`crates/sovereign-dive/src/desktop.rs`)

```rust
pub trait Desktop: Send + Sync {
    fn observe(&self, target: Target) -> DiveResult<Observation>;
    fn act(&self, obs_id: &ObsId, cmd: &Command, mode: Mode) -> DiveResult<ActOutcome>;
    fn settle(&self, before: &Observation, timeout: Duration) -> Settle;
}
```

### Core Types (`crates/sovereign-dive/src/types.rs`)

| Type | Key Fields / Variants | Invariant |
|---|---|---|
| `Target` | `pid: u32`, `start_time_100ns: u64`, `hwnd: usize` | Never bind by bare PID alone. |
| `ObsId` | `obs_<uuid-v4-simple>` | Single-use; consumed **before** OS side effect. |
| `Rect` | `x, y, w, h: i32` | Frame pixel coordinates on `AxElement`. |
| `AxElement` | `id: u32` (1-based `#N`), `role: String`, `name: String`, `value_preview: Option<String>`, `is_password: bool`, `enabled: bool`, `rect: Rect`, `in_dialog: bool`, `patterns: Vec<String>` | `is_password` unknown = `true`; `value_preview` is always `None` when `is_password == true`. Prompt table capped at 300 rows. |
| `Observation` | `obs_id`, `target`, `captured_at_ms: u64`, `frame_jpeg: Vec<u8>` (`#[serde(skip)]`, omitted from `Debug`), `frame_width`, `frame_height`, `physical_left`, `physical_top`, `physical_width`, `physical_height`, `dpi_scale: f32`, `foreground_hwnd: usize`, `elements: Vec<AxElement>`, `password_rects_redacted: u32` | Long edge ≤ `1280`, both sides multiples of `28`, JPEG q75. Password rects blacked out (RGB `0,0,0`) **before** JPEG encode. Pixels memory-only, TTL 5 min. Failed/timed-out UIA walk holds the frame (`DiveError::UiaUnavailable`). |
| `Mode` | `DryRun` (`dry_run`), `Background` (`background`), `Drive` (`drive`) | First-run default is `DryRun`. |
| `Settle` | `Changed { changed_ratio: f32 }` \| `Unchanged { changed_ratio: f32 }` | Thumbnail diff; `done` immediately after an unchanged mutating act is refused. |
| `ActOutcome` | `Applied { via, verified }`, `DryRun { description }`, `Refused { code, reason }`, `OutcomeUnknown { released_keys, reason }`, `StaleTarget { reason }`, `NeedQuestion { question }`, `Said { text }`, `Inspect { x, y, w, h }`, `Done { summary }`, `Fail { reason }` | Dispatch is never proof of success (`verified: false` unless explicitly verified). Never auto-retry side effects. |
| `DiveError` | `TargetNotFound`, `ProtectedApp`, `MaosWindowExcluded`, `UiaUnavailable`, `StaleObservation`, `InvalidCommand`, `PlatformUnsupported`, `Cancelled`, `Io`, `Internal` | MAOS-owned windows always return `MaosWindowExcluded`. |

### Threading Model (A3)
- `WinDesktop` owns all UIA COM objects on **one dedicated thread** (COM initialized on that thread) and is driven over channels, keeping `WinDesktop: Send + Sync`. Never share COM interface pointers across threads.
- The daemon invokes `Desktop` methods via `tokio::task::spawn_blocking`.

### `Desktop::act` Scope (A2)
- Only **OS verbs** (`press`, `type_el`, `focus`, `click`, `type`, `key`, `scroll`, `open`) reach `Desktop::act`.
- Loop-control verbs (`wait`, `inspect`, `ask`, `say`, `done`, `fail`) are handled by the Dive loop and **must return `DiveError::InvalidCommand`** if passed to `Desktop::act`.
- `Mode::DryRun` still consumes `obs_id` (same single-use contract as `Background` and `Drive`).

### Pre-`act` Guards (mandatory in `WinDesktop`)
1. Observation age ≤ `30 s` (`StaleObservation` otherwise).
2. Foreground root window still matches `target.hwnd` (in Drive/Background rules per PLAN §3.3).
3. For `#N` commands, element re-read live: role, name, and rect match within `±1 px` (`StaleTarget` otherwise).
4. `obs_id` consumed **before** invoking UIA pattern or `SendInput` (including in `DryRun`).
5. User holding any modifier/mouse button refuses `SendInput` (Drive mode).

---

## 2. Line Grammar v1 (`crates/sovereign-dive/src/command.rs`, PLAN §3.2)

One command per line. At most **6 commands** executed per model reply.
Coordinates are in the **sent frame's pixel space** (mapped back via `Observation::frame_to_physical`).

| Wire syntax | Rust `Command` variant | Mode / Notes |
|---|---|---|
| `press #N` | `Press { target_el }` | UIA order: `Invoke` → `Toggle` → `SelectionItem` → `ExpandCollapse` → `LegacyIAccessible.DoDefaultAction`. |
| `type #N "text"` | `TypeEl { target_el, text }` | Background: `ValuePattern.SetValue`; Drive: focus + 15 ms/char `SendInput`. |
| `focus #N` | `Focus { target_el }` | Refused in Background if it would steal foreground focus. |
| `click X Y [right\|double]` | `Click { x, y, button, double }` | **Drive only.** Pixel fallback when no `#N` fits; `ElementFromPoint` name checked for risky floor. |
| `type "text"` | `TypeText { text }` | **Drive only.** Types into currently focused field. |
| `key KEY[+KEY]` | `Key { keys }` | e.g. `key ctrl+s`. Dangerous combos checked by gate. |
| `scroll (#N\|X Y) up\|down N` | `Scroll { target, direction, amount }` | Scroll target element or point by `N` steps. |
| `open "App"` \| `open "https://..."` | `Open { target }` | Start-menu index (no shell) or `http://`/`https://` URLs only. |
| `wait MS` | `Wait { ms }` | Capped at `MAX_WAIT_MS = 5000`. |
| `inspect X Y W H` | `Inspect { x, y, w, h }` | Requests zoomed crop for next turn. |
| `ask "question"` | `Ask { question }` | Pauses run for owner question card. |
| `say "text"` | `Say { text }` | Short status caption on Island. |
| `done "summary"` | `Done { summary }` | Model claim only; verified by separate final VL check. |
| `fail "reason"` | `Fail { reason }` | Model failure claim. |

Parser leniency (DV-03, porting `openskydrive` `osd-command` + `freefall` `LineParser`):
- Strips leading bullets (`- `, `* `, `1. `), wrapping backticks, and smart quotes.
- Accepts `click(10, 20)` style calls.
- Prose lines are retained as narration and **never** executed.
- Truncated trailing lines are dropped before dispatch.

Instant (no-LLM) commands: `scroll up/down`, `next/previous tab`, `open <app>`, `go back`. Routed through the exact same gate and `AuditSink`; target `< 100 ms`.

---

## 3. SSE Events (`GET /api/dive/events`)

Follows `ring_api.rs` SSE format: `Event::default().id(seq).event(name).data(json_string)`.
Reconnect supports `Last-Event-ID`. Keep-alive every `15 s` with comment `"keep-alive"`.

| Event name | JSON payload fields (all snake_case) |
|---|---|
| `dive_state` | `run_id: string\|null`, `state: "idle"\|"listening"\|"thinking"\|"working"\|"needs_you"\|"paused"\|"done"\|"stopped"\|"could_not"`, `mode: "dry_run"\|"background"\|"drive"`, `target_app: string\|null`, `turn: number`, `max_turns: number`, `lease_expires_at: string\|null` (RFC 3339), `reason: string\|null`, `ts: string` |
| `dive_caption` | `session_id: string`, `text: string`, `is_final: boolean`, `engine: "earlybird"\|"whisper"\|"typed"`, `confidence: number\|null`, `ts: string` |
| `dive_action` | `run_id: string`, `turn: number`, `seq: number`, `verb: string`, `human_summary: string`, `raw_line: string`, `target_role: string\|null`, `target_name: string\|null`, `gate_verdict: "allow"\|"confirm"\|"deny"`, `outcome: string`, `settle: "changed"\|"unchanged"\|"na"`, `typed_len: number\|null`, `ts: string` (**NEVER** includes raw typed text or pixels) |
| `dive_confirm` | `run_id: string`, `approval_id: string`, `scope: "run"\|"action"`, `verb: string\|null`, `summary: string`, `target_app: string`, `target_name: string\|null`, `reason: string`, `risk_tier: "standard"\|"confirm_only"`, `countdown_s: number` (default `15`), `allow_always: boolean` (**always `false`** for confirm-class actions), `expires_at: string`, `ts: string` |
| `dive_done` | `run_id: string`, `status: "done"\|"done_unverified"\|"stopped"\|"could_not"\|"stuck"\|"timeout"`, `model_claim: "done"\|"fail"\|"none"`, `model_summary: string\|null`, `verified: boolean\|null`, `verify_reason: string\|null`, `turns: number`, `elapsed_ms: number`, `model_swaps: number`, `ts: string` |

---

## 4. HTTP Endpoints (`/api/dive/*`)

**Auth rule (R4, A1):** Every `/api/dive/*` route requires **both**:
1. `resolve_caller_from_token` (`crates/sovereign/src/server.rs:1281-1293`) returning `Some(Caller::workstation_admin())` (the daemon session token), **AND**
2. `ConnectInfo<SocketAddr>` peer `ip().is_loopback()` (`127.0.0.1` / `::1`).

In `--lan` mode the daemon bearer token is distributed to LAN clients (`crates/sovereign/src/server.rs:1123-1128`), so the **loopback peer check is the real guard**.
Required R4 tests:
- LAN mode + daemon token + non-loopback peer → **`403 Forbidden`**.
- `ring_users` token from loopback → **`403 Forbidden`**.

| Method & Path | Request Body | Success Response | Key Error Codes |
|---|---|---|---|
| `POST /api/dive/runs` | `{ "task": string, "mode": "dry_run"\|"background"\|"drive", "target_app"?: string, "target_hwnd"?: number, "source": "text"\|"voice"\|"island"\|"ring"\|"cli" }` | `201 Created`: `{ "run_id": string, "state": string, "lease_id": string, "lease_expires_at": string, "approval_id": string\|null }` | `400` bad input / empty task, `403` non-loopback or non-owner, `409` active run already exists, `423` protected app / MAOS window, `503` GPU or vision model unavailable |
| `POST /api/dive/runs/{id}/stop` | `{ "reason"?: string }` (optional empty body `{}`) | `200 OK`: `{ "run_id": string, "stopped": true, "released_keys": string[] }` | `403` non-loopback/non-owner, `404` unknown run |
| `POST /api/dive/voice/start` | `{ "source"?: "hotkey"\|"island" }` | `200 OK`: `{ "session_id": string, "engine": string, "hotkey": string }` | `403` non-loopback/non-owner, `409` capture already active, `503` mic denied / ASR model missing or SHA mismatch |
| `POST /api/dive/voice/stop` | `{ "session_id"?: string, "cancel"?: boolean }` | `200 OK`: `{ "session_id": string, "final_text": string, "rtf": number, "duration_ms": number, "cancelled": boolean }` | `403` non-loopback/non-owner, `404` no active capture session |
| `GET /api/dive/events` | Query: none (supports `Last-Event-ID` header) | `200 OK`: `text/event-stream` emitting Section 3 events | `403` non-loopback/non-owner |

**Amendment (2026-12-20, Claude-approved):**
- `POST /api/dive/runs` accepts optional `"tts_muted"?: boolean` (default `false`); when `true`, the daemon suppresses on-device Paradee TTS playback for that run even when `source == "voice"`. Client-side browser `speechSynthesis` is disallowed so Paradee remains the single audited speech path (outcome summaries only, never typed text or secrets, mic muted during playback).
- `GET /api/dive/status` returns `{ enabled, default_mode, dive_available, voice_enabled, voice_engine, voice_hotkey, voice_error, tts_enabled, tts_voice, tts_error }`.
- `GET /api/dive/windows` returns eligible non-MAOS, non-protected visible top-level windows `{ windows: [{ hwnd, pid, app, title }] }`.

Approvals for `dive_confirm` cards reuse the existing `ApprovalHub` decision endpoint so confirm logic lives in one place (`expiry = deny`, never `"Always"` for confirm-class actions).

Error envelope: `{ "error": { "code": string, "message": string } }`.

---

## 5. Config Keys (`[dive]` and `[voice]`)

### `[dive]`
| Key | Type | Default | Notes |
|---|---|---|---|
| `enabled` | `bool` | `false` | Off by default (PLAN §4 Lease). |
| `default_mode` | `string` | `"dry_run"` | `"dry_run" \| "background" \| "drive"`. |
| `lease_secs` | `u64` | `600` | Memory-only lease TTL (10 min default, no auto-renew). Allowed range `60..=1800`. |
| `confirm_timeout_secs` | `u64` | `15` | Per-action confirm card countdown; expiry = deny. |
| `max_turns` | `u32` | `8` | Loop turn cap (PLAN §3.3). |
| `max_seconds` | `u64` | `180` | Wall-clock run cap. |
| `max_tokens` | `u32` | `300` | Max tokens per model reply. |
| `max_frame_edge` | `u32` | `1280` | Max long edge; rounded down to multiple of `28`. |
| `jpeg_quality` | `u8` | `75` | JPEG encode quality for frame sent to VLM. |
| `protected_apps` | `Vec<String>` | `["1password.exe", "bitwarden.exe", "keepassxc.exe", "keepass.exe", "dashlane.exe", "lastpass.exe", "nordpass.exe", "protonpass.exe", "sechealthui.exe", "securityhealthsystray.exe", "credentialuibroker.exe", "consent.exe"]` | Case-insensitive executable names. Pause/refuse when in foreground. |

### `[voice]`
| Key | Type | Default | Notes |
|---|---|---|---|
| `enabled` | `bool` | `false` | Off until DV-V0 winner model is installed & verified. |
| `hotkey` | `string` | `"Ctrl+Alt+M"` | **Hold-to-talk.** Press → `POST /api/dive/voice/start`; release → `POST /api/dive/voice/stop`. |
| `engine` | `string` | `"whisper"` | `"earlybird" \| "whisper"` (locked after DV-V0 verdict). |
| `model_path` | `string` | `""` | Path to ONNX model file; checked at startup like `[ocr]`. |
| `model_sha256` | `string` | `""` | Lowercase hex SHA-256 verified at startup before enabling mic. |
| `sample_rate` | `u32` | `16000` | Resampled mono target sample rate. |
| `threads` | `u32` | `2` | CPU ORT thread count (target RTF ≤ `0.5`). |

### Voice Hotkey Collision Check (DV-00)
Chosen default: **`Ctrl+Alt+M`** (hold-to-talk).
Verified free against every existing MAOS shortcut:
- `ring.hotkey`: `Ctrl+Shift+Space` (`sovereign.example.toml:87`) — no collision.
- Notch / composer hotkey: `Ctrl+Alt+Space` (`desktop/src-tauri/src/main.rs:624`) — no collision.
- `ApprovalCard` keys: `Alt+A` / `Alt+D` (`web-gui/src/ring/ApprovalCard.tsx:531-536`, note `Alt+D` does **not** guard `!e.ctrlKey`, which is why `Ctrl+Alt+D` was **rejected**) — `Ctrl+Alt+M` has no collision.
- `RingOverlay` keys: `Alt+E` / `Alt+U` / `Alt+P` (`web-gui/src/ring/RingOverlay.tsx:270-276`) — no collision.
- `Code` keys: `Ctrl+L` / `Ctrl+S` / ``Ctrl+` `` — no collision.
- Global search: `Ctrl+K` — no collision.
- Dive kill switches: `Esc` twice (≤ 1 s) and Windows `Ctrl+Alt+Esc` — no collision.
- Zero matches for `Alt+M` / `Ctrl+Alt+M` in `desktop/src-tauri/src` and `web-gui/src`.
- Note: `Ctrl+Alt+M` equals `AltGr+M` on some European keyboard layouts; keep `[voice].hotkey` configurable.

---

## 6. Audit Events (`sovereign_safety::AuditLog` HMAC chain)

Every event appends through `AuditStore` (`AuditLog`) so `sovereign audit verify` remains `OK`.
**Redaction rules (R10, non-negotiable):**
- Screenshot pixels are **never** logged.
- Typed text is **never** logged; store `typed_len: usize` + `typed_sha256: String` (64-char lowercase hex from `Command::typed_text_digest()`).
- Password field values are **never** read or logged.

| Event `type` | Required Fields |
|---|---|
| `dive_run_started` | `run_id`, `mode`, `source`, `target_app`, `target_pid`, `target_hwnd`, `task_len`, `task_sha256`, `tainted: true` |
| `dive_lease_granted` | `run_id`, `lease_id`, `target_app`, `lease_secs`, `expires_at` |
| `dive_lease_revoked` | `run_id`, `lease_id`, `reason` (`run_end \| stop \| kill_switch \| timeout \| app_exit \| protected_app`) |
| `dive_run_approved` | `run_id`, `approval_id`, `decision` (`allowed \| denied \| timed_out \| cancelled`), `mode`, `target_app` |
| `dive_action` | `run_id`, `turn`, `seq`, `verb`, `mode`, `target_role`, `target_name`, `gate_verdict`, `approval_id` (nullable), `outcome`, `settle`, `typed_len` (nullable), `typed_sha256` (nullable) |
| `dive_confirm_requested` | `run_id`, `approval_id`, `scope`, `verb`, `target_app`, `target_name`, `reason`, `countdown_s` |
| `dive_confirm_decided` | `run_id`, `approval_id`, `decision` (`allowed \| denied \| timed_out \| cancelled`), `decided_after_ms` |
| `dive_instant_command` | `run_id`, `intent`, `gate_verdict`, `outcome`, `elapsed_ms` |
| `dive_kill_switch` | `run_id`, `trigger` (`esc_twice \| user_takeover \| hook_dead \| ui_stop \| protected_app`), `released_keys`, `stop_latency_ms` |
| `dive_model_swap` | `run_id`, `from_model`, `to_model`, `reason` |
| `dive_run_finished` | `run_id`, `status`, `model_claim`, `verified`, `turns`, `elapsed_ms`, `model_swaps` |

---

## 7. Policy seam (frozen in DV-00b)

`crates/sovereign-agent/src/dive/seam.rs` decouples Brain (`DV-03`) from Gate (`DV-04`).
`sovereign-agent` and `sovereign-safety` depend on `sovereign-dive`; `sovereign-dive` depends on neither.

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    Allow,
    Confirm { reason: String },
    Deny { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub run_id: String,
    pub task: String,
    pub mode: Mode,
    pub target: Target,
    pub target_app: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub lease_id: String,
    pub run_id: String,
    pub target: Target,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeReason {
    RunEnd,
    Stop,
    KillSwitch,
    Timeout,
    AppExit,
    ProtectedApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    Denied,
    TimedOut,
    ProtectedApp(String),
    MaosWindow,
    Unauthorized,
}

#[async_trait]
pub trait DivePolicy: Send + Sync {
    /// Obtain run approval via `ApprovalHub` and mint a memory-only [`Lease`].
    async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError>;

    /// Checked before every `observe` and `act`.
    fn lease_alive(&self, lease: &Lease) -> bool;

    /// Pure, no-I/O gate evaluation for a single command.
    fn assess(&self, cmd: &Command, target: Option<&AxElement>, obs: &Observation) -> GateVerdict;

    /// Request per-action confirmation; returns `false` on deny or expiry.
    async fn confirm_action(&self, lease: &Lease, cmd: &Command, reason: &str) -> bool;

    /// Revoke the lease and record `dive_lease_revoked` with the matching reason.
    fn revoke(&self, lease: &Lease, reason: RevokeReason);
}
```

### Ownership rules
- DV-03 owns `crates/sovereign-agent/src/dive/**` EXCEPT `seam.rs` (frozen) and `policy.rs` (Gate).
- Gate owns `crates/sovereign/src/dive_auth.rs` (an axum middleware `fn require_dive_owner`); DV-03 owns `dive_api.rs` and applies that middleware.
- A package may add only its own `pub mod x;` line to a parent module file.
