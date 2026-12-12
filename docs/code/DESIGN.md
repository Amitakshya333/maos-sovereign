# C-1/C-2 Code Loop — Design (Stage C-3 note)

Context: the C-0 spike (`eval/code-spike/RESULTS.md`) was a Gate G0 NO-GO.
Both Codex variants scored 3/15 with zero tool calls on T2–T5; the 7B model
answered with prose and patch blocks instead of Responses-API calls. The sidecar
path is dropped. C-1 replaces it with a MAOS-native ChatCompletions tool loop
pinned to `ModelRole::Code` (`qwen2.5-coder-7b-instruct-q4_k_m.gguf`), separate
from the existing Ring `run_agent_loop` path.

## Runtime architecture

A new `code_loop` turn driver (Tab 2, `crates/**`) calls
`GpuCoordinator` with `ModelRole::Code` plus 5 tool definitions, reusing the
existing ChatCompletions transport (`crates/sovereign-llm/src/client.rs`, tools
+ `extract_fallback_tool_calls`; `llama-server --jinja`). It does not generalize
`run_agent_loop`: Ring chat, approvals, and audit stay untouched. Each turn is
capped at 8 tool calls; `CancelSignal` is checked between calls; prompt budget
reuses `fit_messages_to_budget` (`loop_runner.rs`).

## Config and Gate G2

Global `[runtime] context_size = 8192` is unchanged (chat/ring already fit in
VRAM). A new `[code] context_window = 16384` applies only when the resident
model has role Code: `build_llama_args` picks `-c` per role at spawn time.
Acceptance requires a live measurement: peak `nvidia-smi` memory during T1–T5
must stay under ~7600 MiB on the 8 GiB card; fallback is 12288, then 8192 with
the compact schema. `eval/code-spike/run-local.ps1` records this peak.

## Gate G1 execution (`run_repo_command`)

`code_run` is the only tool that spawns a process, and it never uses the
AppContainer sandbox in C-1. Rules: no shell (`Command::new(argv[0])`); strict
argv allowlist (`cargo check|test|build|clippy` with up to 4 safe tokens, no
`--manifest-path|--target-dir|--config|-Z`; `git status|diff|log`, no
`-c|--git-dir|--work-tree|--output`); `cwd = repo_root` confined under
`workspace_root` and rejected on deny-root overlap; stripped environment (only
`PATH`, `SYSTEMROOT`, `USERPROFILE`, `TEMP`/`TMP`, `CARGO_HOME`, `RUSTUP_HOME`,
plus `CARGO_NET_OFFLINE=true`, `GIT_TERMINAL_PROMPT=0`, `GIT_CONFIG_NOSYSTEM=1`,
`GIT_CONFIG_GLOBAL=NUL`; never `*TOKEN*|*KEY*|*SECRET*|*PASSWORD*|*AUTH*|
*CREDENTIAL*|*PROXY*`); limits 120 s cargo / 15 s git, 256 KiB bounded pipes,
Windows Job Object kill-on-close (reuse `sovereign-sandbox`). Every call goes
through `ApprovalHub` (`code.run`, risk high, exact argv + cwd in the card;
approval on every call) and fail-closed `AuditStore` (`kind: "code_tool"`,
intent before spawn with `argv_sha256` + `approval_id`, result with
`exit_code`/`timed_out`/`stdout_bytes`/`stderr_bytes`; no bodies in audit).
`code.edit` is likewise approval-gated (risk medium with diff preview).

## C-3 hardening rules ( enforced by Tab 2, verified by Stage C-3 scripts)

- `git diff --no-index` is blocked: the flag would let a turn read arbitrary
  host files outside the repo into evidence, so it is rejected with
  `policy_denied` like the other escape flags, before approval is requested.
- Git trailing flags are enforced via a strict allowlist with no
  prefix-abbreviation bypass: git accepts unambiguous long-option prefixes, so
  blocking only exact spellings (`--config`, `--output`, …) is insufficient —
  abbreviated forms (`--con`, `--out`, …) are rejected the same way.
- The entire `.git` directory is in the effective deny roots for
  read/search/edit (not just `.git/hooks`), so `.git/config` (which may embed
  tokens/credential helpers), logs, and refs are never readable or writable
  through the code tools. The `git` CLI itself is unaffected.
- `create=true` is atomic: the pre-approval non-existence check is repeated
  after approval resolves, so two concurrent sessions cannot clobber the same
  new path (fail-closed `already_exists` instead of truncating write).
- Intent audit rows are fail-closed with `outcome: "pending"` (never `"ok"`):
  only the result row records the terminal outcome (`ok`/`denied`/`error`).

## Tools and read-before-edit guard

Five flat tools with one-sentence descriptions, no nested objects:
`code_list(path, depth 1–3)`, `code_search(query, glob)`, `code_read(path,
start_line, end_line)`, `code_edit(path, start_line, end_line, new_text,
create, whole_file)`, `code_run(argv[1–8])`. Ranged edits (not patch text)
match what a 7B model emits reliably. `code_edit` requires an explicit
`end_line` on every ranged edit (`end_line = start_line - 1` inserts), so an
omitted `end_line` can never silently overwrite a line. For small files
(`<= 200` lines) it also accepts `whole_file: true` to replace the entire
file — still strictly guarded by the `session_reads` SHA-256 read-before-edit
check, the post-approval SHA-256 re-check, and a full before/after diff
preview in the `ApprovalHub` card. The session keeps `session_reads:
path -> sha256`; an edit is rejected with `{"error":"stale_read"}` unless the
file was read this run and is unchanged. Tool calls run at
`temperature = 0.0` for deterministic JSON argument emission. Read-only tools
are Tier None; results are wrapped with `wrap_evidence` before re-entering the
message list.

## C-1/C-2 API and SSE

Under the existing protected `/api` nest (`require_auth`,
`enforce_host_and_origin`; no new auth path): `POST /api/code/sessions`
(`{session_id}`, workspace inside `workspace_root`), `POST
/api/code/sessions/{id}/messages` (one SSE turn), `GET
/api/code/sessions/{id}/events` (replay), `POST
/api/code/sessions/{id}/cancel`, `GET /api/code/config` (`enabled` flag).
`code.*` events (`turn.started`, `message.delta`, `tool.call`,
`tool.result`, `approval.required`, `approval.resolved`, `edit.applied`,
`turn.completed`, `error`) carry `{seq, session_id}`; tool-call events expose
paths/argv only, while full args stay in the approval card. Scripts in this
stage (`scripts/code-e2e.ps1`, `eval/code-spike/run-local.ps1`) exercise exactly
this surface. Acceptance: T1–T5 x3 ≥ 12/15 with T3 ≥ 2/3.

## Packaging

Inspected `scripts/package-windows.ps1` read-only: it stages `sovereign.exe`
as the Tauri sidecar plus `web-gui/dist`, `bots`, `assets/templates`,
`recipes`, and `sovereign.example.toml`. No external sidecar binary is required
anymore — the Codex path is gone and C-1 adds no new binary; `cargo`/`git`
resolve from `PATH` inside the allowlisted runner.
