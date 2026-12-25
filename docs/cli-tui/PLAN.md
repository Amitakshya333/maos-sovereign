# MAOS Sovereign — Terminal CLI & TUI Plan (Mental Model v2)

> Status: Phases 1–4 implemented and verified on branch `feat/cli-tui` (Phase 5 smoke verification complete; interactive PTY & Windows build pending).
> Goal: Full operational GUI parity in the terminal — every capability in `web-gui` reachable through both a crisp scriptable CLI (`sovereign ...`) and an interactive Mission Control TUI (`sovereign tui`), with zero cloud dependency and all `docs/dive/PLAN.md` safety controls intact.

---

## 1. Existing TUI & Technology Decision

- **Existing surface**: `crates/sovereign/src/tui/` (~6.8k lines across `app.rs`, `client.rs`, `render.rs`, `state.rs`) already provides 8 tabs, `/send` strict-email gating, ANSI sanitization, and loopback `no_proxy()` daemon attachment.
- **Migration strategy**: **Migrate incrementally, do not discard silently.**
  - Shared backend lives in `daemon_client/`, `cli_output.rs`, and `terminal_prefs.rs` so CLI and TUI share one source of truth (no duplicate clients or sanitizers).
  - Existing behaviors preserved during migration: embedded daemon auto-start/attach, `/ring`, `/undo`, `/resume`, `/dry on|off`, `/send`, `Ctrl+X` cancel, non-TTY fail-closed behavior, and strict email gating.
- **TUI library decision**: **`ratatui` + `crossterm`** for Phase 3+. The current `console` crate cannot deliver reliable mouse events, live terminal resize events, or portable `Alt` chords across terminals/SSH. `ratatui` also gives buffer diffing (zero flicker) and deterministic `TestBackend` frame-snapshot tests. (Added in Phase 2 for the thin vertical slice shell; legacy `console` TUI remains accessible via `sovereign tui --classic` during incremental migration.)

---

## 2. Visual Design ("Matte Workstation" — grounded in `web-gui/src/styles/tokens.css`)

Single accent discipline matching the desktop GUI, with 256-color and 16-color fallbacks plus `NO_COLOR` / `NO_UNICODE` / ASCII locale (`C`/`POSIX`/`US-ASCII`) support:

| Token | Dark (`obsidian`, default) | Light (`light`) | High-Contrast (`high-contrast`) | Fallback role |
|---|---|---|---|---|
| Canvas / Frame | `#111114` / `#09090b` | `#f8f8fa` / `#f0f1f4` | `#000000` / `#000000` | Terminal default bg |
| Surface / Raised | `#18181c` / `#202026` | `#ffffff` / `#ffffff` | `#000000` / `#141414` | Subtle panel tint |
| Text / Secondary / Muted | `#f4f4f6` / `#c8c8d0` / `#8b8b96` | `#111317` / `#383b42` / `#5c606b` | `#ffffff` / `#ffffff` / `#f5f5f5` | Default / normal / dim |
| Accent (teal) | `#0f9e90` (text `#4fd1c5`, hover `#14b8a6`) | `#0f766e` (hover `#0d625b`) | `#2dd4bf` (text/hover `#5eead4`) | Cyan (16-color) |
| Success | `#3fb984` | `#1a8754` | `#00ff00` | Green |
| Warning | `#d9a441` | `#b4690e` | `#ffff00` | Yellow |
| Danger | `#e06363` | `#c43232` | `#ff6666` | Red |
| Info | `#5ea2d8` | `#1d6fa5` | `#00ffff` | Blue |

- **Accent hex reconciliation**: In `web-gui/src/styles/tokens.css`, `--accent` is `#0f9e90` (with `--accent-text: #4fd1c5`, `--accent-hover: #14b8a6`) for the default dark theme, `#0f766e` for `light`, and `#2dd4bf` (with `--accent-text`/`--accent-hover: #5eead4`) for `high-contrast`.

- **No nested boxes inside boxes**: One single vertical rule (`│` or `|`) separates nav rail, main stage, and inspector — recovering 6–8 horizontal columns over stacked rounded borders.
- **Status glyphs**:
  - Pending `○` / `o` · Running = calm braille/ASCII spinner (`~` when motion reduced — NOT `…`, which reads as truncation) · Done `✓` / `+` · Failed `✗` / `x` · Skipped `–` / `-` · Denied `⊘` / `!`.
  - Avoid ambiguous-width glyphs (`◈`, `●`) in aligned columns unless verified under `unicode-width` snapshot tests across East-Asian-ambiguous settings; provide ASCII fallbacks (`#`, `*`).
- **Status bar truncation order** (always show words, never color or dot alone):
  1. `VIOLATION` / `AUDIT TAMPERED` (never truncated)
  2. `N pending` approvals
  3. `air-gapped` / `LAN-scoped`
  4. `audit ok`
  5. Model + VRAM (`4.2/8.0 GB`)
  6. Key hints (`Ctrl+K` / `?`)
- **Required non-happy visual states** (designed explicitly for every view): `empty`, `loading`, `disconnected / reconnecting` (with backoff timer), `daemon-down`, `stale-data` (age badge), and `terminal-too-small` (below `80×24`).
- **PTY pane** (`Code` view): child ANSI escape sequences must go through a real terminal emulator (e.g. `vt100` crate) OR launch full-screen passthrough — never pass interactive PTY output through `sanitize_terminal_text`.

---

## 3. Navigation, Keybindings & Responsive Breakpoints

Conflict-free bindings (avoiding `Ctrl+J` LF, `Ctrl+B` tmux prefix, and `Ctrl+D` EOF):

| Action | Key | Notes |
|---|---|---|
| Command Palette (fuzzy) | `Ctrl+K` | Views, bots, models, threads, vault notes, theme, Dive |
| Toggle Inspector Drawer | `F2` or `\` | Right drawer when unfocused or wide |
| Toggle Nav Rail | `F3` | Collapses/expands sidebar (also scrollable/group-collapsible on short heights) |
| Toggle Dive HUD Overlay | `F4` | Loopback + owner only; shows "unavailable (remote)" under remote `--url` |
| Quick View Jumps | `Alt+1..0` **and** `g` + letter | `g` chords work over SSH/terminals that swallow `Alt` |
| Pane Focus Cycle | `Tab` / `Shift+Tab` | Clear focus ring on active pane |
| List Move / Filter / Refresh | `j`/`k` or arrows, `/`, `r` | Standard vim-style navigation |
| Keybinding Help Sheet | `?` | Modal overlay |
| Cancel Active Run | `Ctrl+X` | Preserves existing TUI behavior |
| Dive Kill Switch | `Esc` `Esc` | Reserved exclusively for Dive emergency stop when Dive active; never overload double-`Esc` |
| Resolve Focused Safe/Confirm Card | `Ctrl+Y` / `Ctrl+N` | **Bound strictly to the focused, visible card's `approval_id`** (never blind "first pending") |
| Approve Strict Email | `/send` | Bound to **one `approval_id` + draft SHA-256 hash**; re-required if edited/refreshed; bracketed paste rejects pasted `/send` |

**Breakpoints**
- **Wide (`>= 140` cols)**: 3-pane (Rail `18` cols `│` Main Stage `│` Inspector `36` cols).
- **Standard (`96..139` cols)**: 2-pane (Rail `18` cols `│` Main Stage); Inspector opens on demand (`F2`/`\`).
- **Compact (`80..95` cols)**: Rail collapses to top breadcrumb + `Ctrl+K` / `g` navigation.
- **Below `80×24`**: Render clean "Resize terminal to at least 80×24" guard screen (safety bar still visible if possible).
- **Approval arrival**: Raises a badge + optional terminal bell when unfocused; **never** steals focus or opens a drawer mid-typing.

---

## 4. Three-Layer Backend Architecture (Phase 1 — BUILT ON VM)

1. **`crates/sovereign/src/daemon_client/`** — Shared loopback-safe (`.no_proxy()`) typed HTTP + SSE client:
   - `mod.rs`: `DaemonClient`, `ApiError` (status, code, message, `run_id`, typed predicates), `SseFrame { id, event, data }`, `SseFrameDecoder` (preserves `id:` + UTF-8 across chunk splits + multi-line `data:` + CRLF), `encode_path_segment` (RFC 3986 `%20`) vs `encode_query_component`, `ConnectionOptions`, `connect_or_start()`, `resolve_bearer_token()`.
   - `core.rs`: health (incl. `instance_id`), status, bots, models + load, KB status/search/ingest, audit + verify, netmon, chat sessions CRUD, streaming chat (`thinking` + `x-chat-session-id`), approvals (`edits` + `exclude_ops`), artifacts + bounded `fetch_artifact_preview`.
   - `ring.rs`: config, runs (start/list/get/plan with typed `BTreeMap` fields/cancel/resume/steer/SSE replay), threads (CRUD/close/files), library files, telemetry, profile, undo, recipes, memory v1 & v2 (+ clear/journal/undo), contacts, mail (messages/read/accounts/peers/test), routines (+ run/runs), inbox (+ resolve/brief get/put).
   - `vault.rs`: sources CRUD, discovery (status/profile/draft/confirm/baselines), digest run, tree, note, backlinks, tags, graph, calendar, search.
   - `code.rs`: config, sessions CRUD, files, search, file read/save (optimistic `base_sha256`), messages/events SSE replay (`code.turn.completed` terminal detection), cancel, PTY lifecycle.
   - `dive.rs`: status, windows, session reset, runs, stop, voice start/stop, events SSE (`Last-Event-ID`).
   - `reconnect.rs`: shared SSE reconnect supervisor (`ReconnectPolicy` capped exponential backoff, `StreamCursor` positive-`seq` dedupe & gap detection, `HealthInfo.instance_id` restart cursor reset, and Ring `GET /api/ring/runs/{id}` snapshot refetch + visible gap marker after unsequenced `token`/`thinking`/`seq = 0` frames).
2. **`crates/sovereign/src/cli_output.rs`** — Canonical exit codes (`0`, `1`, `2`, `3`, `130`), `OutputMode` separating single-object `--json` from streaming `Ndjson`, versioned envelopes (`"v": 1`), stdout=data / stderr=diagnostics contract, TTY/color/unicode detection (`NO_COLOR` non-empty check, POSIX `LC_ALL` > `LC_CTYPE` > `LANG` precedence), and `sanitize_terminal_text` / `sanitize_multiline_text` stripping CSI, 8-bit C1 CSI (`0x9B`), OSC (`ESC ]`), DCS/SOS/PM/APC, ISO 2022 charset designations, 2-char ESC controls, C0/C1 controls, and bidi overrides (incl. `U+061C`).
3. **`crates/sovereign/src/terminal_prefs.rs`** — `<data_dir>/terminal_prefs.json` with schema `version`, unknown-field tolerance (forward-compat), corrupt-file quarantine, atomic temp+sync+rename writes, and advisory-locked (`<path>.lock`) merge-preserving `update_field_atomic` / `update_with_atomic` so concurrent CLI & TUI edits never clobber unrelated keys.
4. **Daemon backend hardening**:
   - `crates/sovereign/src/dive_api.rs`: subscribe to broadcast channel *before* snapshotting replay buffer, dedupe overlap by `seq`, reset stale `Last-Event-ID > current_seq` cursors after restart instead of dropping live events, and close stream on `RecvError::Lagged` so clients reconnect cleanly via `Last-Event-ID`.
   - `crates/sovereign/src/code_api.rs`: pin + `.enable()` Tokio `Notify::notified()` before locking `session.events` so `code.turn.completed` and live events cannot hit a lost wakeup.
   - `crates/sovereign/src/server.rs` + `crates/sovereign-agent/src/approval.rs`: per-boot `instance_id` on `GET /api/health` for restart cursor resets, and atomic `ApprovalHub::pending_snapshot` enforcing strict owner-only resolution + early `derive_from_address` validation on `POST /api/approvals/{id}` (blocking admin bypass and disabled-mail-account sends on strict/`email_send` approvals to match `ring_api.rs::post_inbox_resolve`).

---

## 5. Full GUI-to-CLI-to-TUI Parity Matrix & Explicit Exclusions

| GUI Surface (`web-gui`) | Backend Module | CLI (Phase 2+) | TUI (Phase 3+) |
|---|---|---|---|
| Coworkers / Ring (incl. delegation tree, coworker inspector, steer, plan edit) | `ring.rs` | `sovereign ring ...` | `Coworkers` (`g r`) |
| Attachments (`@file` / `--attach`) | `core.rs`, `ring.rs` | `--attach <path|vpath>` | Composer `@` picker |
| Code (files, search, editor/diff, PTY) | `code.rs` | `sovereign code ...` | `Code` (`g c`) |
| Routines | `ring.rs` | `sovereign routines ...` | `Routines` (`g o`) |
| Inbox & Daily Brief | `ring.rs` | `sovereign inbox ...` | `Inbox` (`g i`) |
| Mail | `ring.rs` | `sovereign mail ...` | `Mail` (`g m`) |
| Contacts | `ring.rs` | `sovereign contacts ...` | `Contacts` (`g p`) |
| Activity / Audit | `core.rs` | `sovereign audit ...` | `Activity` (`g a`) |
| Library | `ring.rs`, `core.rs` | `sovereign library ...` | `Library` (`g l`) |
| Company Vault | `vault.rs` | `sovereign vault ...` | `Vault` (`g v`) |
| Onboarding / Discovery | `vault.rs` | `sovereign discovery ...` | `Onboarding` modal (`Ctrl+K`) |
| Memory v1 & v2 | `ring.rs` | `sovereign memory ...` | `Memory` (`g y`) |
| Settings | `core.rs`, `ring.rs`, `dive.rs`, `terminal_prefs.rs` | `sovereign prefs ...` | `Settings` (`g s`) |
| Chat & Sessions | `core.rs` | `sovereign chat`, `sovereign sessions ...` | `Chat` (`g h`) |
| Agent Cockpit | `core.rs`, `ring.rs` | `sovereign status [--watch]` | `Cockpit` (`g k`) |
| Evidence Workbench | `core.rs` | via `search` + `artifacts` + `audit` | `Evidence` (`g e`) |
| Knowledge Search | `core.rs` | `sovereign kb ...` | `Knowledge` (`g b`) |
| Models & VRAM | `core.rs` | `sovereign models ...` | `Models` (`g d`) |
| Approvals Queue | `core.rs` | `sovereign approvals ...` | `Approvals` (`g q`) |
| Artifacts Store | `core.rs` | `sovereign artifacts ...` | `Artifacts` (`g f`) |
| Network Monitor | `core.rs` | `sovereign netmon` | `Monitor` (`g n`) |
| Dive HUD, Voice, Pause & Kill Switch | `dive.rs` | `sovereign dive ...` | `Dive HUD` (`F4`, `Esc Esc` kill) |
| Daemon lifecycle (start / status / stop) | `daemon_client::connect_or_start` | `sovereign daemon` (status/stop follow-up) | Auto-attach or embedded |
| Notifications when unfocused | `cli_output.rs` | exit code + stderr | Optional terminal bell + badge |

**Explicit Exclusions (desktop-GUI-only, not terminal targets)**
- **MAOS Visi** animated face / picker (`web-gui/src/visi/`).
- **Floating Notch / Always-on-top Overlay** (`NotchWindow.tsx`, `RingOverlay.tsx`, `FloatingIsland.tsx`).
- **Dynamic Coworker TOML Creation** (no daemon write endpoint exists yet; read-only until requested).
- **`POST /api/vault/export`** (called by `ringClient.ts` but absent from `vault_api.rs`; deferred pending path-confinement security design).
- **Cross-platform Linux PTY** (`code_api.rs` PTY is `#[cfg(windows)]` today).

---

## 6. Safety Controls & Non-TTY Fail-Closed Contract

| Control | Terminal Behavior | Verification |
|---|---|---|
| Frozen Dive seam (`seam.rs`, `desktop.rs`) | Never modified by CLI/TUI work | `git diff` clean |
| R1–R10 Dive policy | No flag overrides `deny` or `confirm_only`; `allow_always` never shown | `dive_cli` + policy tests |
| Dive `confirm_only` | Dedicated card with 15 s countdown; expiry = deny; NO "always" | Phase 3/4 TUI test |
| Strict `email_send` | CLI requires typing `send`; TUI requires `/send` bound to `approval_id` + draft hash; bracketed paste blocks pasted `/send`; `--yes`/`--yes-safe` never approve | `ring_cli_tests` + `tui_tests` |
| Non-TTY matrix (`safe` / `confirm` / `strict`) | No `--json`: `safe` auto-allowed ONLY with `--yes-safe`, `confirm` & `strict` always denied (exit `3`). With `--json`: `safe`/`confirm` accept stdin JSON decision; EOF denies (exit `3`); **`strict` remains denied without TTY unless explicit interactive confirmation contract is configured (exit `3`)** | CLI process tests |
| Untrusted text injection | CSI, 8-bit C1 CSI (`0x9B`), OSC, DCS/APC/PM, C0/C1, bidi stripped | `cli_output::tests` |
| Remote `--url` | Dive displays `unavailable (loopback-only)` rather than error | Phase 3/4 test |
| Loopback proxy bypass | All HTTP & SSE clients use `.no_proxy()` | `daemon_client_tests` |

---

## 7. Phasing (Vertical Slice First)

1. **Phase 1 — Backend Foundation (this turn, VM)**: `cli_output.rs`, `terminal_prefs.rs`, `daemon_client/{mod,core,ring,vault,code,dive,reconnect}.rs`, `dive_api.rs` SSE lag/race fix, `code_api.rs` notify wakeup fix, `server.rs`/`approval.rs` `instance_id` + strict approval parity, HTTP-verb-aware bidirectional route-coverage test, real-daemon integration tests.
2. **Phase 2 — Thin Vertical Slice (first UI milestone)**: Ship `status` + `Ring` stream + bound `approval` card end-to-end in **both** CLI and `ratatui` + `crossterm` TUI shell (themes, rail, inspector, status bar, `Ctrl+K` skeleton, `<80×24` guard). Validate feel & contract before building remaining views.
3. **Phase 3 — Remaining CLI domains** (JSON + NDJSON + human tables/trees).
4. **Phase 4 — Remaining TUI views** (Code w/ `vt100` or passthrough PTY, Vault w/ graph/calendar, Inbox, Mail, Routines, Memory, Contacts, Models, Knowledge, Approvals, Artifacts, Monitor, Activity, Cockpit, Evidence, Settings, Onboarding, Dive HUD).
5. **Phase 5 — Polish & Verification**: `TestBackend` snapshots at `80×24`, `120×36`, `180×50`, dark/light/`NO_COLOR`/ASCII, escape-injection tests, real latency checks.
