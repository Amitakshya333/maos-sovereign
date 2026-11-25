# CORE Status

Owned by CORE (Tab 1) in `C:\maos-sovereign-wt\core` on `dev/core` (executed via LEAD Option A due to Low-IL `.git` lock denial on `wG:p7`).

## 12:30 C2 (`sovereign-llm` + live `/api/status`) — DONE
- Implemented `crates/sovereign-llm`:
  - `src/config.rs`: parses `[runtime]` and `[models.{code,reasoning,vision}]` (`Reasoning -> Code` fallback), validates binary/model sizes and SHA-256 via `ShaCacheStore` (`<data_dir>/sha256_cache.json` keyed by path, byte length, and `mtime`), avoiding repeated multi-GB hashes across swaps. Added `[profile.dev.package.{sha2,digest,block-buffer,cpufeatures}] opt-level = 3` in root `Cargo.toml` so debug hashes run in seconds rather than minutes.
  - `src/job.rs`: Windows `ChildProcessGuard` backed by `CreateJobObjectW` + `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
  - `src/supervisor.rs`: `LlmBackend` trait + `LlamaServerSupervisor` spawning `127.0.0.1:<ephemeral>` with `--parallel`, `-ngl`, `-c`, `-m`, `--alias`, `--mmproj`, `--image-min-tokens` (`>= 1024`), polling `/health`, and stopping the old server cleanly before loading a new model.
  - `src/client.rs`: `OpenAiCompatClient` (`POST /v1/chat/completions`, streaming + non-streaming, tool definitions, `json_schema`) and `OpenAiSseAssembler` reassembling fragmented tool-call deltas.
  - `src/queue.rs`: `GpuCoordinator` single-worker `BinaryHeap` priority queue (`Interactive > Ingest > Background`) with live `GpuStatusSnapshot`.
  - `src/router.rs` & `src/vram.rs` & `src/vision.rs`: deterministic rule router, `query_vram_nvidia_smi()` (`nvidia-smi` CSV parser with 2 s timeout returning `None` on failure), and `SovereignVisionClient` (`VisionClient`, max 20 MiB image validation).
  - `tests/llm_tests.rs`: 7 offline unit/mock tests + 1 `#[ignore]` RTX 4060 swap test (`stage0_real_llama_server_coder_vlm_swap_and_vision` under `C:\maos-sovereign-wt\gpu.lock`, completing Coder -> VLM -> PNG inspection -> unload in 41.38s and returning VRAM to 240 MiB).
- Wired `build_gpu_coordinator`, live `GpuCoordinator::status()`, `query_vram_nvidia_smi()`, and graceful `gpu.shutdown()` into `crates/sovereign` `/api/status`.
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `cargo test --workspace --offline` (all passing; 7 daemon tests in `sovereign` including `daemon_status_reflects_live_gpu_coordinator_residency_and_role`, 7 mock/unit tests in `sovereign-llm`).

## 12:00 C4-skel — DONE (awaiting C1 & bots/*.toml merge for int-3)
- Implemented `crates/sovereign` daemon & CLI skeleton on `dev/core` (synced with `main` @ `db16a81`):
  - `src/config.rs`: config precedence (`--config` > `SOVEREIGN_CONFIG` > `./sovereign.toml` > defaults), canonical absolute `data_dir`, `--data-dir` / `MAOS_DATA_DIR`, and `kb_mode` (`fts_only` when no ONNX embedder is present).
  - `src/bots.rs`: loads `bots/*.toml` in canonical roster order; degrades gracefully to empty roster + warning when `bots_dir` is absent.
  - `src/audit.rs`: single-writer thread over `audit.jsonl` + atomic `audit.head` checkpoint (monotonic `seq` across restarts, tamper + tail-truncation verification; ready to delegate to `sovereign-safety` once C1 merges).
  - `src/services.rs`: wires `SqliteKbStore` and `IngestPipeline` with optional Stage 0 `PdfiumExtractor` and `OarOcrEngine` (degrades cleanly when assets are absent).
  - `src/server.rs`: `axum` HTTP/SSE daemon (`127.0.0.1:<port>`, `--lan` mode), constant-time Bearer auth (`401`), loopback `Host` & `Origin` checks (`403`, allowing Tauri origins and absent `Origin` for CLI/curl), CSP/security headers, `spawn_blocking` KB/ingest routes (`/api/kb/ingest` returning `failed_files` + `warnings`), `/api/health` (+ `/health`), `/api/status`, `/api/bots`, `/api/audit`, `/api/audit/verify`, `/api/netmon` (1 s daemon process-tree monitor), static `web-gui/dist` serving, and RAII `daemon.token` cleanup on shutdown.
  - `src/main.rs`: `clap` CLI (`daemon`, `ingest`, `search`, `audit verify`, `status`, `chat` stub) preserving `workspace_links_all_crates`.
  - `tests/daemon_tests.rs`: 6 integration tests covering auth (`401`), foreign `Host`/`Origin` (`403`), Tauri `Origin`, missing `bots_dir`, KB ingest/search with space path, audit tamper & tail truncation, token cleanup, and static GUI serving.
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `cargo test --workspace --offline` (**63 passed, 0 failed, 2 ignored**).

### Requests
- [to INGEST] Merge `C1` (`sovereign-safety`) + `bots/*.toml` when green so LEAD can swap `crates/sovereign/src/audit.rs` to `sovereign_safety` and run `scripts/e2e.ps1` for `int-3`.

## 10:16 int-1 merge & C4-skel — BLOCKED
- Verified `C:\maos-sovereign-wt\core` is on `dev/core` at `196166a` (`m0`) with uncommitted `docs/status/core.md`; `main` / `int-1` is at `719a49d` (76 files changed, including INGEST I1–I5 crates and `web-gui/`).
- Confirmed `$env:CARGO_TARGET_DIR = "$env:TEMP\maos-core-target"` works (`cargo check --workspace` exited 0 in 0.60s).
- `git add docs/status/core.md` failed with `fatal: Unable to create 'C:/maos-sovereign/.git/worktrees/core/index.lock': Permission denied` (exit 128) because `run_command` runs at Low IL and `.git` is unwritable. `git commit` and `git merge main` (`int-1`) cannot execute from this sandbox.

### Requests
- [to LEAD] Please commit or restore `docs/status/core.md` in `C:\maos-sovereign-wt\core`, run `git merge main` (`int-1`, `719a49d`) into `dev/core`, and confirm whether CORE should continue via `edit_file`/`write_file` + `$env:TEMP\maos-core-target` (with LEAD handling `git add`/`commit`) or via an unrestricted worker.
- [to LEAD] For C4-skel / C1–C4: `sovereign-types` v0 already matches `docs/API.md` and `web-gui/src/types.ts` (no `sovereign-types` change needed yet). Please add `axum`, `clap`, `tower-http`, `reqwest`, `toml`, `rand`, `uuid`, `futures-util`, `regex`, and `windows-sys` (`Win32_Foundation`, `Win32_System_JobObjects`, `Win32_System_Threading`) to `[workspace.dependencies]` in `Cargo.toml` (or prefetch `axum` + `clap` into `%USERPROFILE%\.cargo\registry\cache`, since they are not currently cached locally), and build `web-gui/dist` inside `C:\maos-sovereign-wt\core\web-gui` if runtime UI tests are needed there.

## 09:43 C1–C4 — STOPPED (past 08:30 hard stop; awaiting user directive)
- Waited for `m0` (`196166a`), verified `C:\maos-sovereign-wt\core` (`dev/core`), and reviewed `sovereign-types`, `sovereign.example.toml`, `docs/API.md`, `docs/ASSETS.md`, `docs/status/lead.md`, and `docs/status/ingest.md`.
- Swarm `researcher` completed read-only C1–C4 reference analysis of `C:\maos\rust\crates\maos-industrial-engine` and `C:\maos` / `C:\maos-oasis` patterns (recorded on the local swarm board `#3`).
- **Overnight stall:** A `read_file` on `C:\maos-sovereign-wt\core\.git` waited on a permission modal from `03:35:20` until `09:40:16` IST (alongside overnight model quota exhaustion). Between `03:27` and `09:40`, `run_command` (`BypassSandbox: false`) also failed with `sandbox configuration error: readonly /: non-absolute file path.`.
- **09:42 update:** `run_command` in sandbox recovered at `09:42:51` IST (`git log`/`tag`/`status` succeeded), and `[LEAD]`'s queued `int-1` notification (`719a49d`, INGEST I1–I5 merged on `main`) arrived at `09:42:26` IST. `herdr` is not on PATH inside the sandbox.
- **Hard Stop:** Because current local time (`09:43` IST) is past the `08:30` IST hard stop in `instruction.md` and the initial prompt, CORE has not merged `main` (`int-1`) or started C1–C4 new work, and is awaiting user instruction on whether to resume C1–C4 now.

### Requests
- [to USER] Confirm whether CORE should resume past the `08:30` hard stop to merge `main` (`int-1`) into `dev/core` and execute C1–C4.

### Decisions
- Respected `Stop new work at 08:30.` upon waking past `08:30` IST rather than starting C1–C4 automatically.
- Left `docs/status/core.md` updated in `C:\maos-sovereign-wt\core` (uncommitted pending user go-ahead).
