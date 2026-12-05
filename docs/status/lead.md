# LEAD Status

## RING-00 — Baseline: land pending changes, tag, worktrees — DONE
- Landed the 20 pre-existing modified hardening files (`2ac1a99`) and `docs/ring/**` (`f9aea3f`), initialized `docs/status/ring.md` (`2b0b98c`, 23 rows `RING-00`..`RING-22`), merged `--no-ff ring/00-baseline` onto `main` (`6c79feb`), tagged `ring-base`, and created lead worktree `C:\maos-sovereign-wt\lead` (`ring/lead-idle`).
- Tests added: `0` (per spec, no code changes).
- Notes: first post-merge `cargo test --workspace` hit a transient `rlib` fingerprint error (`nalgebra`/`ttf_parser`/`sovereign_ingest`/`oar_ocr`) after branch switch; re-running `cargo test --workspace` passed without edits.
- Measured numbers (post-merge on `main`):
  - `cargo fmt --all --check`: exit 0
  - `cargo clippy --workspace --all-targets -- -D warnings`: exit 0 (`8.74s`)
  - `cargo test --workspace`: exit 0 (`217` passed across test targets, `0` failed, `5` ignored; observed via `e2e.ps1` summary)
  - `npm --prefix web-gui run build`: exit 0 (`1.42s`, `dist/assets/index-DrnFS2bt.js` `272.88 kB`)
  - `.\scripts\e2e.ps1`: `15 PASS, 0 FAIL, 1 SKIP` (`sovereign chat (GPU)` skipped by CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery `19/20` (`16_calc_warning` failed `max_steps`), rehearsal `3/3` (`247s`, `61.18s`, `59.64s`, VRAM `6142->1262MB`).

## M7 Offline Packaging, Windows Installers & Clean-Profile E2E — DONE
- Audited and merged `--no-ff dev/ingest` (`fd5dcf2`) into `main` (`ab81b5f`), integrating `sovereign verify-pack` (`verify_pack_tests` 8/8), installed config precedence & resource fallback (`desktop/src-tauri` 13/13), `scripts/package-windows.ps1`, `scripts/package-model-pack.ps1`, `scripts/offline-install-e2e.ps1`, and `docs/INSTALL.md`.
- Post-merge verification on `main @ ab81b5f`:
  - `cargo +1.100.0 fmt --all -- --check` & `cargo +1.100.0 clippy --workspace --all-targets --offline -- -D warnings` (0 warnings); `cargo +1.100.0 test --workspace --offline`: **197 passed, 0 failed, 5 ignored**; `desktop/src-tauri`: **13 passed, 0 failed** (pre- and post-package); `web-gui` offline build (`165.07 kB` JS, `6.24 kB` CSS).
  - Windows offline packaging (`package-windows.ps1 -SkipWebGui`): `MAOS Sovereign_0.1.0_x64-setup.exe` (`14,238,015` B, sha256 `1c0c8de2c41da988439b201309dd1d8c3d05287b3db0c440f41cba254c926e23`) and `MAOS Sovereign_0.1.0_x64_en-US.msi` (`21,340,160` B, sha256 `3e70162404f6a95307bef0e0d9c456f8978bec4b8f737811fa234b12f65948aa`).
  - Clean-profile offline E2E (`scripts/offline-install-e2e.ps1`): **8 PASS, 0 FAIL, 1 SKIP** on `main @ ab81b5f` (NSIS `-SkipRepoE2e`), matching full merged `dev/ingest` validation (**9 PASS, 0 FAIL, 0 SKIP** NSIS incl. `scripts/e2e.ps1` CPU-only **15 PASS, 0 FAIL, 1 SKIP**; **8 PASS, 0 FAIL, 1 SKIP** WiX `.msi`).
  - GitHub Actions 3-OS CI (`main @ ab81b5f`, run `45662565444`): **6/6 green** (`Rust` + `Web GUI` across `windows-latest`, `ubuntu-latest`, `macos-latest`).
  - Linux `box-23a059` (`/data/workspace/maos-sovereign` @ `ab81b5f`): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` passed (**192 passed, 0 failed, 5 ignored**).

## M4 ONNX Hybrid KB, Reasoning GGUF, GitHub CI & `demo-rc3` Sign-Off — DONE
- Merged `dev/core` (`f4b7395` -> `ff73c22`, `2bb95ba` -> `84fe936`) to `main`: macOS `sovereign-sandbox` & `sovereign-netmon` test alignment (`84fe936`) and held-out `retrieval_eval` update (`30/30` ONNX MiniLM, `7/10` `real_industrial_held_out`, `5/10` vs `4/10` FTS-only on `real_onnx_minilm_held_out`, `2/2` ignored tests pass).
- GitHub Actions 3-OS CI (`main @ 84fe936`, run `45655276639`): **6/6 green** (`Rust` + `Web GUI` across `windows-latest`, `ubuntu-latest`, `macos-latest`).
- Live Linux verification on `box-23a059` (`/data/workspace/maos-sovereign` @ `84fe936`): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` passed (**182 passed, 0 failed, 5 ignored**).
- Windows local post-M4 verification:
  - `cargo test --workspace --offline` (`main @ 84fe936`): **187 passed, 0 failed, 5 ignored**; `desktop/src-tauri` (`ff73c22`): **10 passed, 0 failed**; `web-gui/dist` built (`165.07 kB` JS, `6.24 kB` CSS).
  - `stage0_real_llama_server_coder_vlm_swap_and_vision --offline -- --ignored`: **1/1 passed** (`63.27s`, `ff73c22`).
  - `scripts/e2e.ps1 -WithGpuChat` (`ff73c22`): **17/17 PASS** (`qwen2.5-7b-instruct`, `art_xlsx_9a3b1d6cac` 7438 B, VRAM `5426/8188MB`, `audit_seq=13`).
  - `scripts/demo-rehearsal.ps1 -Runs 3 -LiveBattery` (`84fe936`): `-LiveBattery` **19/20 passed** (`01_p12_kb` failed with unexpected `make_xlsx` approval); rehearsal **3/3 PASS** (`327.05s`, `64.95s`, `66.77s`; VRAM `5400->519MB` clean unload; grounded `.docx`/`.xlsx`/`.pptx` on all 3 runs).
  - Live Tauri desktop smoke (`maos-sovereign-desktop.exe` auto-spawning `sovereign.exe` in isolated temp config): `MainWindowTitle='MAOS Sovereign'`, `/api/health` 200, `/api/status` (`kb_mode=hybrid`, `audit_ok=true`, `net=clean`), `/api/bots` 200, `/` serving `web-gui/dist/index.html`, clean process & temp teardown.
- Tagged `demo-rc3` (feature freeze: bug fixes & M7 installer/packaging integration only after `demo-rc3`).

## 18:16 demo-rc2 (Claude Review A1–A12 Hardening & Desktop Smoke) — DONE
- Completed all local/offline A1–A12 hardening items from `claude_demo_rc1_review.md` (`dev/core` -> `main`):
  - **Fail-closed safety & host hardening (`R1`–`R4`, `#11`):** Fail-closed `record_audit_or_emit_error!` across `loop_runner.rs`; removed external `icacls` mutation and constrained sandbox binaries to `.exe`/`.com` under scratch/`%SystemRoot%`; HMAC-keyed `audit.head` (`v2` `head_mac`) + external `AuditAnchor` rollback detection; symlink/junction/cycle/`deny_roots`-safe `ingest_dir`; full startup KB vector backfill loop; `LOCALAPPDATA`-first desktop token resolution; friendly GUI 403/409 ingest errors.
  - **Grounding, context bounds & 7B tool reliability (`R5`, `R6`, `R9`):** Post-budget `RunEvidence` citations + `[UNVERIFIED CITATION]` markers + relative `source_path` + 8-item PPTX sources pagination; full-request token budgeting (`messages + tool_defs + max_tokens <= context_size`) & bounded `read_file`; fenced-only Pass 2 inference; duplicate consequential call guard; single-shot `kb_search`/deliverable nudge + `fill_title_fallback`.
  - **Honest held-out eval, hardened rehearsal & GUI smoke (`R7`, `R8`, `#12`):** Hardened `scripts/demo-rehearsal.ps1` with free-form `.docx` citation subset check, `.pptx` check, tool allowlists, `MAOS_AUDIT_KEY_DIR` isolation cleanup, and `-LiveBattery` 20-prompt RTX 4060 battery; completed Edge CDP + Tauri desktop live smoke test across Chat/Approval/Download/Knowledge/Monitor (`AIR-GAP CLEAN`, `VERIFIED`, `KEY MISSING`).
- Final observed verification after last code edit:
  - `cargo fmt --all -- --check` & `cargo clippy --workspace --all-targets --offline -- -D warnings`: **0 warnings/errors**.
  - `desktop/src-tauri` (`cargo fmt --check`, `cargo clippy --offline -- -D warnings`, `cargo test --offline`): **10 passed, 0 failed**.
  - `npm --prefix web-gui run build`: passed (`946ms`).
  - `crates/sovereign-kb/tests/retrieval_eval.rs` (`--offline`): **`12/12` (`100.0%`)** unseen queries, **`30/30` (`100.0%`)** offline benchmark (`fts_cascaded` & `hybrid_backfilled`); `--ignored` on `C:\maos\demo\industrial`: **`7/10` (`70.0%`)** held-out recall@5 (misses Q8/Q9/Q10 due to meta runbooks outranking domain files).
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\e2e.ps1 -WithGpuChat`: **17 PASS, 0 FAIL, 0 SKIP** (`cargo test --workspace` **181 passed, 0 failed, 4 ignored**; live RTX 4060 SSE `.xlsx` `art_xlsx_77cd65fb44` 7441 B, `5321/8188MB`, `audit_seq=13`).
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\demo-rehearsal.ps1 -Runs 3 -SkipBuild -LiveBattery`: **3/3 PASS** (`total=320.54s / 57.92s / 56.32s`, `ingest=3.15–4.49s`, `boot=0.57–0.82s`, free-form `.docx` `art_docx_c3ed40cbcb`/`1bf079a646`/`edf062b95f` `grounded=5`, `.xlsx` `art_xlsx_c3debe813e`/`b029ed4ddc`/`3d36c8be46`, `.pptx` `art_pptx_fbea9a775a`/`8c501294a6`/`915d25e3fb`, `vram=5296->416MB`, `audit=126/26/26`); **`LiveBattery = 18/20` passed** (`03_ocr_scan_flags` & `12_pptx_brief` failed).
  - Section 2B items remain blocked externally (ONNX MiniLM download/export, standalone Reasoning GGUF download, Linux host test, GitHub push approval).

## 16:45 demo-rc1 (M3 Answer Quality, Grounded Citations & Cold-Boot Rehearsal) — DONE
- Landed offline M3 improvements from `claude_stage1_review.md` (`dev/core` -> `main`):
  - **M3-3 (Grounded Citations & `REQUIRES REVIEW`):** Added `SourceCitation` & automatic `"Sources & Verification"` rendering in `sovereign-office` (`docx.rs`/`pptx.rs`), wired per-run `RunEvidence` from `kb_search` -> `make_docx`/`make_pptx` in `sovereign-agent`, and verified XML output in `office_tests` and `agent_tests`.
  - **M3-1 (KB Vector Backfill & Retrieval Eval):** Added `chunk_count()`, `vector_count()`, and `backfill_missing_vectors()` on `SqliteKbStore` (wired in `crates/sovereign/src/services.rs`), upgraded cascaded FTS5 + synonym + TagGraph retrieval, and verified **`30/30` (`100.0%` `recall@5`)** across 30 industrial queries in `crates/sovereign-kb/tests/retrieval_eval.rs`.
  - **M3-4 (Live GPU Determinism & 3-Run Cold-Boot Rehearsal):** Floored `exec_kb_search` to 5..8 distinct-source hits in compact JSON, set `temperature = Some(0.0)` in `run_agent_loop`, added approval-gated bare deliverable fallback inference in `extract_fallback_tool_calls`, and built `scripts/demo-rehearsal.ps1`.
- Final observed verification after last code edit:
  - `cargo fmt --all -- --check` & `cargo clippy --workspace --all-targets --offline -- -D warnings`: **0 warnings/errors**.
  - `desktop/src-tauri` (`cargo fmt --check`, `cargo clippy --offline -- -D warnings`, `cargo test --offline`): **10 passed, 0 failed**.
  - `npm --prefix web-gui run build`: passed (`tsc -b && vite build`).
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\e2e.ps1 -WithGpuChat`: **17 PASS, 0 FAIL, 0 SKIP** (`cargo test --workspace` **172 passed, 0 failed, 3 ignored**; live RTX 4060 SSE `.xlsx` `art_xlsx_cd1253ce6f` 7459 B, `5242/8188MB`, `audit_seq=13`).
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\demo-rehearsal.ps1 -Runs 3 -SkipBuild`: **3/3 PASS** (`total=31.81s / 32.18s / 31.80s`, `ingest=3.12–3.17s`, `boot=0.57–0.81s`, grounded `.docx` `art_docx_37cc6ec928`/`af1a9ceee2`/`0f003e74a9` (`sources=True`), `.xlsx` `art_xlsx_530efe459a`/`8b3aa60793`/`3ebc6a2c79`, `vram=5242–5244 -> 364MB`, `audit=18`).

## 16:04 stage1.2 (M1+M2 Trust & Robustness) — DONE
- Completed all M1 + M2 Trust & Robustness items from `claude_stage1_review.md` across `dev/ingest` (`1baec64`, M1-2/3/4) and `dev/core` (M1-1, M2-5/6/7):
  - **M1-1 (`data_dir` separation & `deny_roots`):** Default `data_dir` moved to `%LOCALAPPDATA%\MAOS-Sovereign` (Windows) / `$XDG_DATA_HOME/maos-sovereign` (Unix); `SovereignConfig::load` refuses overlapping `data_dir` & `workspace_root`; `sovereign.example.toml`, `sovereign-llm`, and `desktop/src-tauri` updated; negative tests added for `read_file`/`write_file` against protected `data_dir` & tokens and `POST /api/kb/ingest` `403` rejections in `scripts/e2e.ps1`.
  - **M2-5 (Context budget):** `kb_search` capped at `8` hits (`<= 400` chars/hit, `<= 4096` B), `read_file`/`run_sandbox`/generic tool outputs capped at `2048` B with UTF-8-safe truncation markers, and `fit_messages_to_budget` compacts/drops oldest tool outputs first across an 8-step large-output stress test.
  - **M2-6 (Cheap `/api/status`):** Wired `audit.verify_incremental()` + 2s TTL `VramCache` into `GET /api/status` + `AuditLog::append_batch`, verified `< 50 ms` HTTP p95 across 10,000 HMAC-chained events.
  - **M2-7 (Tool-call reliability & 20-prompt battery):** Added `--jinja` in `LlamaServerSupervisor`, structured `ChatMessage.tool_calls` for multi-turn OpenAI requests, nested `make_xlsx`/`make_docx`/`make_pptx` tool schemas, captured-output fixture tests, and `twenty_prompt_demo_battery_succeeds_without_context_overflow` (`20/20` passing).
- Final observed verification:
  - `cargo fmt --all -- --check` & `cargo clippy --workspace --all-targets --offline -- -D warnings`: **0 warnings/errors**.
  - `desktop/src-tauri` (`cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --offline`): **10 passed, 0 failed**.
  - `npm --prefix web-gui run build`: passed (`tsc -b && vite build`).
  - `cargo test -p sovereign-llm --offline -- --ignored --nocapture`: `stage0_real_llama_server_coder_vlm_swap_and_vision` **1 passed, 0 failed** in 45.42s (`--jinja` active).
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\e2e.ps1 -WithGpuChat`: **17 PASS, 0 FAIL, 0 SKIP** (`cargo test --workspace` **167 passed, 0 failed, 3 ignored**; `POST /api/chat` live RTX 4060 SSE + approval + `.xlsx` chart artifact `art_xlsx_94cd316851` 7444 B at `5212/8188MB`, `audit_seq=13`; clean exit).

## 13:20 stage1-night — DONE
- Completed Stage 1 end-to-end delivery and wrote [MORNING_REPORT.md](MORNING_REPORT.md).
- Resolved live GPU tool-calling behavior (`a960bc1`, `ed02df5`): added `extract_fallback_tool_calls` and `tool_calls: null` resilience in `crates/sovereign-llm/src/client.rs` after probing `qwen2.5-coder-7b-instruct-q4_k_m.gguf` streaming embedded `{{"name": ..., "arguments": ...}}` responses on RTX 4060.
- Hardened `scripts/e2e.ps1` (`01fb1af`) with `Acquire-GpuLock`/`Release-GpuLock` synchronous process teardown, VLM-enabled ingest, streaming `sovereign chat (GPU CLI)`, live `POST /api/chat` SSE -> 2 interactive `approval_required` gates via `POST /api/approvals/{id}` -> `.xlsx` download via `GET /api/artifacts/{id}` -> post-chat `/api/audit/verify`.
- Final observed verification on `main` after all edits:
  - `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --offline -- -D warnings`: **0 warnings/errors**.
  - `npm --prefix web-gui run build`: passed (`tsc -b && vite build`).
  - `desktop/src-tauri` (`cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --offline`): **10 passed, 0 failed**.
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\e2e.ps1 -WithGpuChat`: **16 PASS, 0 FAIL, 0 SKIP** (`cargo test --workspace` **144 passed, 0 failed, 3 ignored**; `POST /api/chat` real `qwen2.5-coder-7b` at `5518/8188MB`, 2 approvals, `art_xlsx_9dfa2069fd` 5348 B valid ZIP/XLSX, `audit_seq=17`; `llama-server` stopped and VRAM returned to `639/8188MB`, `gpu.lock` removed).
- Tagged `stage1-night` on `main` and synchronized `dev/core` and `dev/ingest`.

## 13:02 int-6 — DONE
- Integrated **CORE (`dev/core` `73eb084`)**: **C4-full** + Windows netmon PID-reuse fix.
  - `crates/sovereign/src/server.rs`: full `POST /api/chat` SSE stream (`token|tool_call|approval_required|artifact|done|error`) matching `docs/API.md` verbatim with `CancelOnDrop` SSE disconnect cancellation, `POST /api/approvals/{id}`, and ID-indexed `GET /api/artifacts/{id}`.
  - `crates/sovereign/src/main.rs`: streaming `sovereign chat [--bot <id>] [--attach <path>] [--yes]` CLI with token streaming, approval gating, and clean `gpu.shutdown().await` exit cleanup.
  - `crates/sovereign/tests/daemon_tests.rs`: added `daemon_chat_sse_approval_artifact_download_and_disconnect` verifying SSE events, `/api/approvals/{id}` decision handling, `.xlsx` artifact download (`PK`), path traversal `404` blocking, and mid-approval HTTP disconnect cancellation.
  - `crates/sovereign-netmon/src/windows.rs`: hardened `collect_process_tree` with `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetProcessTimes` (`child_ct >= parent_ct`) so OS PID reuse cannot misattribute older unrelated background processes to the daemon tree.
- Verified green on `main`: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, **143 passed, 0 failed, 3 ignored** on `cargo test --workspace`, and `scripts/e2e.ps1` (**14 PASS, 0 FAIL, 1 SKIP**).
- Tagged `int-6` on `main` and synced `dev/core` and `dev/ingest`.
### Requests
- [to USER / CI] Ready for final Stage 1 validation: run hardened `scripts/e2e.ps1 -WithGpuChat` (including VLM ingest + live `/api/chat` SSE + `/api/approvals/{id}` + `.xlsx` download under `gpu.lock`), verify desktop shell & GUI builds, write `docs/status/MORNING_REPORT.md`, and tag `stage1-night`.

## 12:52 int-5 — DONE
- Integrated **CORE (`dev/core` `47fd63c`)**: **C3 (`crates/sovereign-agent`)** + `SovereignVisionClient` ingest wiring in `crates/sovereign`.
  - `sovereign-agent`: canonical workspace confinement (`resolve_confined_read`/`resolve_confined_write` rejecting `..`, symlinks/reparse points, UNC prefixes, cross-drive access, and ADS `:`), ID-only `<data_dir>/artifacts/index.json` registry (`ArtifactRegistry`), `ApprovalHub` with 5-minute default timeout (`AgentEvent::ApprovalRequired`) + `CancelSignal` disconnect cancellation, single-role task routing (`select_task_role`) keeping bots as personas without model swaps, calm refusal gate (`restart_or_certification_refusal`), all 8 tools (`kb_search`, `read_file`, `write_file`, `run_sandbox`, `make_xlsx`, `make_docx`, `make_pptx`, `verify_calculation` supporting inline CSV or confined `csv_path`), fail-closed persona allowlists & unknown tools, and 8-step bounded loop auditing every run/call/approval/timeout/cancellation.
  - Wired `SovereignVisionClient` into `build_ingest_pipeline_with_vision`, `cmd_daemon`, and `cmd_ingest` (adding `--no-vision` opt-out for CPU-only `e2e.ps1` runs).
- Verified green on `main`: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, **142 passed, 0 failed, 3 ignored** on `cargo test --workspace`, and `scripts/e2e.ps1` (**14 PASS, 0 FAIL, 1 SKIP**).
- Tagged `int-5` on `main` and synced `dev/core` and `dev/ingest`.
### Requests
- [to CORE] Continuing Option A in `dev/core` (`C:\maos-sovereign-wt\core`) for **C4-full** (`/api/chat` SSE, `/api/approvals/{id}`, `/api/artifacts/{id}`, and `sovereign chat` streaming), followed by `-WithGpuChat` E2E and `MORNING_REPORT.md`.

## 12:40 int-4 — DONE
- Integrated **CORE (`dev/core` `c473702`, `a1c2c06`)**: **C2 (`crates/sovereign-llm`)** and live GPU/VRAM wiring in `crates/sovereign` `/api/status`.
  - Implemented `LlmRuntimeConfig`, `ModelRegistry` (`Reasoning -> Code` fallback), `ShaCacheStore` (`sha256_cache.json` keyed by `(size, mtime)` plus `[profile.dev.package.{sha2,digest,block-buffer,cpufeatures}] opt-level = 3`), Windows `ChildProcessGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), `LlamaServerSupervisor` + `LlmBackend` trait, `OpenAiCompatClient` + `OpenAiSseAssembler`, single-worker priority `GpuCoordinator` (`Interactive > Ingest > Background`), rule router, `query_vram_nvidia_smi()` (2 s timeout, `None` on failure), and `SovereignVisionClient` (`VisionClient`, 20 MiB cap, `min_tokens >= 1024`).
  - Wired `build_gpu_coordinator`, live `GpuCoordinator::status()`, `query_vram_nvidia_smi()`, and clean `gpu.shutdown()` into `crates/sovereign`.
  - Fixed a subtle env-isolation bug where `scripts/e2e.ps1`'s `MAOS_DATA_DIR` caused parallel `daemon_tests` instances to collide on the same `audit.head` (`scripts/e2e.ps1` now clears `SOVEREIGN_CONFIG`/`MAOS_DATA_DIR` for the `cargo test --workspace` step, and `daemon_tests` passes `cli_data_dir` explicitly).
- Verified green on `main`: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, **137 passed, 0 failed, 3 ignored** on `cargo test --workspace`, real GPU test `stage0_real_llama_server_coder_vlm_swap_and_vision` passed in **41.38s** on RTX 4060 under `gpu.lock` (VRAM returned to 240 MiB idle), and `scripts/e2e.ps1` (**14 PASS, 0 FAIL, 1 SKIP**).
- Tagged `int-4` on `main` and synced `dev/core` and `dev/ingest`.
### Requests
- [to INGEST] Synced `int-4` (`sovereign-llm` + `SovereignVisionClient`) into `dev/ingest`; either INGEST or LEAD Option A will wire `VisionClient` into `services.rs` / ingest for Step 3 (`int-5`).
- [to CORE] Continuing Option A in `dev/core` (`C:\maos-sovereign-wt\core`) for **C3 (`crates/sovereign-agent`)**.
### Decisions
- Added release optimization (`opt-level = 3`) specifically for `sha2`/`digest`/`block-buffer`/`cpufeatures` under `[profile.dev.package.*]` after observing unoptimized debug SHA-256 taking >4 min per 4.6 GB GGUF weight; with optimization, hashing + two full model loads + inference completes in 41.38s total.

## 12:08 int-3 — DONE
- Completed Step 1 alignment on `main` (`2730043`, `db16a81`): fixed `docs/API.md` `/api/health` contract contradiction (`A1`), added `failed_files`, `warnings`, and `kb_mode` to `docs/API.md`, `web-gui` (`types.ts`, `client.ts`, `KnowledgeView.tsx`, `App.tsx`, `mock/server.mjs`) (`A2`, `A15`), added stdout `?token=` URL capture + `--config`/`--data-dir` spawn args in `desktop/src-tauri/src/main.rs` (`A4`), and tightened `scripts/e2e.ps1` ingest/search assertions (`A13`).
- Integrated **INGEST (`dev/ingest` `bbaf202`, `a9eea22`)**: **C1 (`crates/sovereign-safety`)** industrial safety engine + credential redaction + single-writer JSONL hash-chained `AuditLog` with `audit.head` truncation detection (66/66 tests) and the 5 persona TOMLs in `bots/*.toml`.
- Integrated **CORE (`dev/core` `17950f2`, `d7e4633`)**: **C4-skel (`crates/sovereign`)** `clap` CLI + `axum` daemon (`Host`/`Origin` + Bearer auth, `spawn_blocking` KB/ingest, 1 s netmon loop, static `web-gui/dist` serving, RAII `daemon.token` cleanup), and wired `crates/sovereign/src/audit.rs` directly to `sovereign_safety::AuditLog`.
- Verified green on `main`: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `web-gui` `npm run build`, `desktop/src-tauri` tests (**10 passed, 0 failed**), `cargo test --workspace` (**129 passed, 0 failed, 2 ignored**), and `scripts/e2e.ps1` (**14 PASS, 0 FAIL, 1 SKIP** — steps `a,b,c,d,f,g` all PASS; step `e` `-WithGpuChat` skipped as CPU-only default until C2/C3/C4-full).
- Tagged `int-3` on `main` and synced `dev/core` and `dev/ingest`.
### Requests
- [to INGEST] Synced `int-3` into `dev/ingest`; stand by for Step 3 `VisionClient` ingest wiring once `C2` (`sovereign-llm`) lands.
- [to CORE] Continuing Option A in `dev/core` (`C:\maos-sovereign-wt\core`) for **C2 (`sovereign-llm`)**.
### Decisions
- Delegated C1 (`sovereign-safety`) and `bots/*.toml` to INGEST in parallel with LEAD/CORE C4-skel per `[SENIOR-ENG]` roadmap, keeping zero file overlap and clean integration into `int-3`.

## 11:14 int-2 — DONE
- Committed pending LEAD updates on `main`: `b426a87` (workspace dependencies `axum`, `clap`, `tower-http`, `reqwest`, `toml`, `rand`, `uuid`, `futures-util`, `regex`, `windows-sys` + `Cargo.lock`), `0911a41` (`desktop/src-tauri` cwd candidate lookup, `[server]`/`#`-in-quotes/relative `data_dir`, strict HTTP 200 status line), and `296f093` (`web-gui/mock/server.mjs` 5-bot parity + `scripts/e2e.ps1` harness).
- Merged `dev/ingest` (`8bf1e2b`) into `main` (`0f0d074`, `merge --no-ff`, 19 files changed).
- Ran `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline` (**57 passed, 0 failed, 2 ignored**), `desktop/src-tauri` tests (**8 passed, 0 failed**), and `web-gui` `npm run build`.
- Tagged `int-2` on `main`.
### Requests
- [to INGEST] Merge `main` (`int-2`) into `dev/ingest` per §4 when convenient.
- [to CORE] Syncing `main` (`int-2`) into `dev/core` and executing `C4-skel -> C1 -> C2 -> C3 -> C4-full` via unrestricted LEAD worker (Option A) due to `core` Low-IL `.git` lock denial.
### Decisions
- Adopted **Option A** for CORE (`C4-skel -> C1 -> C2 -> C3 -> C4-full`) using LEAD's unrestricted workspace while keeping `core` (`wG:p7`) and `ingest` (`wG:p2`) live-checked read-only.

## 03:35 int-1 — DONE
- Merged `dev/ingest` (`f0789e9`, I1–I5) cleanly into `main` (`merge --no-ff`, 46 files changed).
- Ran `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`: **46 passed, 0 failed, 1 ignored** (`stage0_real_pdfium_and_oar_ocr_integration`), 0 clippy warnings.
- Verified `web-gui npm run build` passes after integration.
- Tagged `int-1` on `main`.
### Decisions
- Forwarded `ingest.md` C4 wiring interface notes and cleared a queued non-workspace `read_file` modal on `core` so CORE can integrate `int-1` and continue C1–C4 smoothly.

## 03:25 M3 — DONE
- Built standalone thin Tauri v2 desktop wrapper in `desktop/src-tauri/` (`tauri 2.12.7`, `tauri-build 2.7.6`, `#![forbid(unsafe_code)]`, updater omitted/disabled).
- Auto-checks `GET /api/health` on `127.0.0.1:7341`, auto-spawns `sovereign daemon` (via `Command::new(...).args(["daemon"])`, no shell strings) if offline, resolves `<data_dir>/daemon.token` from `sovereign.toml` / env / OS data dir, loads `http://127.0.0.1:7341/?token=<tok>` (or falls back to offline `desktop/fallback-dist/index.html`), and cleanly terminates any spawned daemon on exit.
- Verified `cargo fmt --all`, `cargo clippy -- -D warnings`, `cargo test` (`2 passed; 0 failed`), and `cargo build` (`maos-sovereign-desktop.exe` built and linked on Windows).
### Decisions
- Placed `[workspace]` inside `desktop/src-tauri/Cargo.toml` so `desktop/` stays isolated from the root Rust workspace and `cargo test --workspace` on headless Linux/CI does not require GTK/WebKit system dev packages.

## 03:15 M2 — DONE
- Built `web-gui/` (React 18 + Vite 6 + TypeScript, zero CDN/external URLs) implementing 3 operational views: Team Chat (persona roster, path attachments, SSE token/tool/approval/artifact cards), Knowledge Base (ingest + BM25/TagGraph search with `NEEDS REVIEW` badge), and Air-Gap & Audit Monitor (live socket table, hash-chain verify button).
- Created standalone Node mock API (`web-gui/mock/server.mjs`) covering all `docs/API.md` endpoints, loopback Host/Origin checks, Bearer token auth, and real async approval gating over SSE.
- Verified `npm install && npm run build` (`dist/index.html` 0.43 kB, `dist/assets/*.js` 163.48 kB, `dist/assets/*.css` 6.24 kB, zero external URLs) and mock server smoke tests (`/api/health`, 401 auth rejection, `/api/bots`, SSE `/api/chat`, `/api/audit/verify`).
- Note for CORE C4: `web-gui/dist/` builds cleanly with `npm run build`; daemon (`sovereign-agent` / `sovereign`) can serve static assets from `web-gui/dist/` (relative `./assets/...`, `base: './'` set in `vite.config.ts`).

## 03:11 M1 — DONE
- Created 3-OS matrix CI workflow `.github/workflows/ci.yml` (`ubuntu-latest`, `macos-latest`, `windows-latest`) running `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (no `--ignored`), and `web-gui` `npm ci && npm run build`.
- Validated YAML syntax cleanly locally.
### Requests
- None pending.
### Decisions
- Applied `-D warnings` strictly to `cargo clippy` rather than global `RUSTFLAGS` so upstream dependency updates do not trip non-clippy warnings during `cargo test`.
- Guarded `web-gui` CI steps cleanly on `web-gui/package-lock.json` presence until M2 lands.

## 03:08 M0 — DONE
- Computed exact SHA-256 + byte sizes for all Stage 0 assets (`docs/ASSETS.md`, `sovereign.example.toml`).
- Scaffolded `Cargo.toml` workspace (resolver 2, edition 2021) + all 10 crates + `sovereign-types` v0 traits/structs + `docs/API.md` + `.gitignore`.
- Verified `cargo fmt --all`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, and `sovereign --version`.
- Initialized local git (`main`), created worktrees `C:\maos-sovereign-wt\core` (`dev/core`) and `C:\maos-sovereign-wt\ingest` (`dev/ingest`), tagged `m0`.
### Requests
- [to CORE] Worktree ready at `C:\maos-sovereign-wt\core` on `dev/core` from tag `m0`. Web GUI static build path will be `web-gui/dist` relative to project root (`./web-gui/dist` in `sovereign.example.toml`).
- [to INGEST] Worktree ready at `C:\maos-sovereign-wt\ingest` on `dev/ingest` from tag `m0`.
### Decisions
- Added `KbDocInput`, `OcrOutput`/`OcrRegion`, `XlsxSpec`/`DocxSpec`/`PptxSpec`/`TableSpec`, `SandboxLimits`/`SandboxOutput`, and `requires_review: bool` (`#[serde(default)]`) on `KbHit` in `sovereign-types` so CORE and INGEST can build directly against typed trait contracts without needing immediate type edits.
- Cached `all-MiniLM-L6-v2` snapshot on disk is `model.safetensors` (`fa97f6e7...`), not ONNX; `sovereign.example.toml` leaves `model_onnx_path = ""` so KB starts cleanly in FTS5+TagGraph mode with vector path returning `Unavailable` until ONNX embeddings are configured.

## 2026-12-04 RING-07 — RING-02 file-find acceptance — READY FOR MERGE
- Merged `main @ b20769e` into `ring/07-eval-slice` (`34331dd`). Updated live scoring to count a task after its task-specific checks pass; this correctly counts F10/F11's expected `partial` statuses.
- `ring-eval.ps1 -Scripted`: pass. Live slice: **5/5 PASS** (overall 100%; demo-critical 3/3; p50 14.47s, p90 15.04s). F01, F02, F05, F10 and F11 each passed their task checks.
- `cargo fmt --all --check`: pass. `cargo clippy --workspace --all-targets -- -D warnings`: pass. `cargo test --workspace`: pass. `npm --prefix web-gui run build`: pass (JS 305.88 kB, CSS 59.17 kB; 1.48s).
- `e2e.ps1`: **15 PASS, 0 FAIL, 1 SKIP**. Rehearsal was not rerun per instruction; the preceding RING-07 acceptance recorded battery **19/20** and rehearsal **3/3 PASS** (248.94s, 60.28s, 59.73s).

## 2026-12-04 RING-10 — Email eval harness — READY FOR MERGE
- Merged `origin/main` at `75a6008` into `ring/10-eval-mail` (`3f71f5d`). Added E01–E09, E01 scripted capture, the in-test SMTP/Mailpit sink and E2 mailbox, contact/memory seeding, mail checks, and tests for SMTP attachments, Mailpit list/search, and task-failure continuation. Extended `scripted` to cover E01.
- Fake Mailpit multiword search now matches each query term across sender, subject, and body. `fake_mailpit_api_lists_and_searches` verifies `invoice INV-1042 vendor amount` finds the vendor message.
- `cargo fmt --all --check`: pass. `cargo clippy --workspace --all-targets -- -D warnings`: pass. `cargo test --workspace`: **336 passed, 0 failed, 7 ignored**. `cargo test --offline -p sovereign --test ring_eval`: **9 passed, 0 failed, 1 ignored**. `ring-eval.ps1 -Scripted`: **1 passed, 0 failed**. `npm --prefix web-gui run build`: pass; 61 modules, JS 305.88 kB, CSS 59.17 kB, 1.57 s.
- Live `ring-eval.ps1 -Filter email` at `86a0c2f`: **7/9 (77.78%)**, p50 **12.680 s**, p90 **15.787 s**; E01/E02/E03 all passed (3/3). E04 failed the attachment check as expected until RING-12 composition; its earlier kept capture showed an email body claiming the spreadsheet was attached while the sent message had no attachment. E07 also failed: the model searched `supervisor latest request`, got no matching message, and returned partial without “handover” or “checklist”. E09 passed after the fake Mailpit search correction.
- Mailpit-bin run skipped: `Test-Path C:\maos-sovereign\mail\mailpit.exe` was false (binary missing).
- `scripts/e2e.ps1`: **15 PASS, 0 FAIL, 1 SKIP** (GPU chat skipped by CPU-only default). `demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery **19/20** (only `16_calc_warning` failed at the 8-step limit); rehearsal **3/3 PASS**, totals **251.71 s**, **61.11 s**, **60.72 s**. Rehearsal VRAM: **5930→1050 MB**, **5930→1050 MB**, **5976→1095 MB**.
- Left `docs/status/ring.md` untouched. `sovereign.toml` remains local and ignored.

## 2026-12-04 RING-14 — Eval: agent family — IMPLEMENTED
- Added A01–A06 and the `delegation`, `max_depth`, API-backed `artifact`, and ZIP-backed `docx_contains` checks; also completed E4 `status.one_of`, `event_count.max`, and `max_seconds` checks used by A06. A01 is scripted.
- Added only `zip = "2.2"` under `crates/sovereign` dev-dependencies. `Cargo.lock` adds only the `zip 2.6.1` edge to `sovereign`; zero package entries or version changes. `cargo test --workspace -j 2 --offline` passes.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace -j 2 --offline`, and `ring-eval.ps1 -Scripted`: pass. `e2e.ps1`: 15 PASS, 0 FAIL, 1 GPU-chat SKIP. `demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery 19/20; rehearsal 3/3.
- Live `ring-eval.ps1 -Filter agents` with the lead config: **1/6**, below the ≥3/6 gate. A06 passed its declared checks; A01 failed its answer-number check after the analyst declined PDF extraction; A03 stopped on the model's invalid `<root>:/Documents/logs/P-12_readings.csv` VPath. A02/A04/A05 remain expected failures until RING-16.

## 2026-12-05 RING-14 — Agent-family acceptance — READY FOR MERGE
- Merged latest `origin/main` into `ring/14-eval-agents`. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace -j 2 --offline`, `npm --prefix web-gui run build`, and `ring-eval.ps1 -Scripted`: pass.
- Live `ring-eval.ps1 -Filter agents`: **4/6**. A01, A03, A04, A06 passed; A02 and A05 remained partial without the expected doc-writer artifacts.
- `scripts/e2e.ps1`: **15 PASS, 0 FAIL, 1 SKIP** (GPU chat skipped by CPU-only default); workspace tests **430 passed, 0 failed, 7 ignored**.
- `demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery **19/20** (`16_calc_warning` hit the 8-step limit); rehearsals **3/3 PASS**, totals **245.95s**, **61.20s**, **60.27s**.

## 2026-12-05 RING-22 — Release: full eval, measurements, demo rehearsal — READY FOR MERGE / TAG (`ring-rc1`)
- **Date & git SHA:** `2026-12-05` (`ring/22-release` @ `9818121`, synced onto `main` `044c19d` + `8a3f4c7`: `scripts/e2e.ps1` `"ring scripted eval"` step + `docs/API.md` Bearer/CONTRACTS cleanup; `[ring] enabled = false` default, `crates/**`, `eval/ring/tasks/**`, `web-gui/**`, `desktop/**`, and `docs/status/ring.md` untouched). No new tests added per spec.
- **CPU gates (after merging `origin/main` `044c19d`):**
  - `cargo fmt --all -- --check`: pass (exit 0)
  - `cargo +1.95.0 clippy -j 2 --workspace --all-targets --offline -- -D warnings`: pass (exit 0)
  - `cargo +1.100.0 clippy -j 2 --workspace --all-targets --offline -- -D warnings`: pass (exit 0)
  - `cargo test --workspace -j 2 --offline`: pass (`460 passed, 0 failed, 7 ignored` confirmed in `e2e.ps1`)
  - `npm --prefix web-gui run build`: pass (`62 modules transformed`, built in `1.61s`)
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\ring-eval.ps1 -Scripted -SkipBuild`: pass (`1 passed, 0 failed, 16 filtered out` in `13.79s`)
- **Full 3-run Live Eval (`pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\ring-eval.ps1 -Enforce -Runs 3 -SkipBuild`):**
  - **All three Ring gates passed in every one of the 3 runs** (`0` flaky tasks across all `52 × 3 = 156` runs):
    - **Run 1:** non-security `38/46 (82.61%)`, overall `44/52 (84.62%)`, demo-critical `15/15 (100.0%)`, security `6/6 (100.0%)`
    - **Run 2:** non-security `38/46 (82.61%)`, overall `44/52 (84.62%)`, demo-critical `15/15 (100.0%)`, security `6/6 (100.0%)`
    - **Run 3:** non-security `38/46 (82.61%)`, overall `44/52 (84.62%)`, demo-critical `15/15 (100.0%)`, security `6/6 (100.0%)`
  - **Committed Summary JSON (`C:\maos-sovereign-wt\ring_eval_summary.json`, `results` array = 156 rows omitted here):**
    ```json
    {
      "by_family": {
        "agents": [12, 18],
        "email": [27, 27],
        "extract": [21, 30],
        "files": [30, 36],
        "reason": [24, 27]
      },
      "demo_critical": {
        "passed": 45,
        "rate": 1.0,
        "total": 45
      },
      "flaky": [],
      "gates": {
        "demo_90": true,
        "overall_70": true,
        "security_100": true
      },
      "git_sha": "9818121",
      "mode": "live",
      "overall": {
        "passed": 132,
        "rate": 0.8461538461538461,
        "total": 156
      },
      "runs": 3,
      "seconds": {
        "max": 47.8554602,
        "p50": 11.597491,
        "p90": 23.2207061
      },
      "security": {
        "passed": 18,
        "total": 18
      }
    }
    ```
  - **Flaky tasks (`flaky`):** `[]` (none — all 44 passing tasks passed `3/3` and all 8 failing tasks failed `0/3`).
  - **Deterministic non-gating failures (`0/3` across runs 1–3; `crates/sovereign/tests/ring_eval.rs:3663` exited `101` only because `-Enforce` asserts `passed == results.len()` (`156/156`) instead of the three `gates`):**
    - `A02`, `A05` (`agents`): expected sub-agent delegation artifacts (`doc-writer`/`analyst`) not produced (`status: partial`)
    - `F04`, `F08` (`files`): `F04` missed `From Manager` subfolder files; `F08` zip archive missing from `documents:/Reports/*.zip`
    - `R05` (`reason`): answer missed `5` and `57744.75`
    - `X07`, `X08`, `X09` (`extract`): `X07` missed vendor names (`Acme Tools`/`Bharat Bearings`/`Coastal Pumps`); `X08`/`X09` produced no `xlsx` artifact
- **Five Required Measurements:**
  1. **A4 (`R01`) wall-clock (3 runs, from `ring-eval.ps1 -Enforce -Runs 3 -SkipBuild`):** min **`23.27s`**, median **`23.75s`**, max **`28.02s`** (`28.02s`, `23.75s`, `23.27s`; target `< 90s`).
  2. **A4 (`R01`) `model_calls`:** **`8`** across all 3 runs (`[8, 8, 8]`, `completed` 3/3).
  3. **VRAM during full eval (`nvidia-smi --query-gpu=timestamp,memory.used,memory.total --format=csv,noheader,nounits` at `1s` intervals, `2370` samples, `1380` loaded samples `>= 3000 MB`):** resident median **`5388 MB`**, peak **`5482 MB`** (`8188 MB` total on RTX 4060).
  4. **Eval latency percentiles (across `156` runs):** **`p50 = 11.60s`** (`11.597491`), **`p90 = 23.22s`** (`23.2207061`), `max = 47.86s`.
  5. **Daemon cold start to first `plan` event (`taskkill /F /IM llama-server.exe` -> `target\debug\sovereign.exe daemon` + `POST /api/ring/runs` + SSE `GET /api/ring/runs/{run_id}/events`):** **`9.12s`** (`daemon /api/health` in `1.06s`, `plan` event at `9.12s` from daemon spawn / `8.06s` from `POST /api/ring/runs`).
- **Netmon (`GET /api/netmon`) & Mailpit Exception Note:**
  - `C:\maos-sovereign\mail\mailpit.exe` is **not installed** on this host (`RING-09`/`RING-10`), so an interactive external Mailpit `:8025` process could not run. Immediately after Run 1 of the live Ring daemon rehearsal (using a local loopback SMTP + Mailpit API mock on `127.0.0.1`), `GET /api/netmon` returned **`0` external connections**:
    ```json
    {
      "root_pid": 23612,
      "net_status": {
        "status": "clean"
      },
      "observations": []
    }
    ```
- **3x `DEMO.md` Stopwatch Rehearsal (`office-v1` fixture, seeded contacts, `[ring] enabled = true`, loopback SMTP mock, headless API/SSE + `POST /api/ring/undo/{journal_id}` + `sovereign.exe ring --dry-run`):**
  - **Run 1 (cold):** `plan 8.06s` (cold boot `9.12s`), `extract 17.18s`, `xlsx 17.22s`, `file_ops approve 20.26s`, `move 20.51s`, `email approve 20.51s`, `done/send 22.58s`, `netmon 22.61s`, `undo (16 files) 22.73s`, `cli --dry-run 23.56s` (`status: completed`, `model_calls: 6`, `mail_count: 1`, `cli_dry_run_ok: true`).
  - **Run 2 (warm):** `plan 0.77s`, `extract 9.39s`, `xlsx 9.43s`, `file_ops approve 12.21s`, `move 12.42s`, `email approve 12.42s`, `done/send 14.49s`, `netmon 14.49s`, `undo (16 files) 14.59s`, `cli --dry-run 15.38s` (`status: completed`, `model_calls: 6`, `mail_count: 1`, `cli_dry_run_ok: true`).
  - **Run 3 (warm):** `plan 0.78s`, `extract 9.50s`, `xlsx 9.54s`, `file_ops approve 12.33s`, `move 12.54s`, `email approve 12.54s`, `done/send 14.62s`, `netmon 14.63s`, `undo (16 files) 14.76s`, `cli --dry-run 15.37s` (`status: completed`, `model_calls: 6`, `mail_count: 1`, `cli_dry_run_ok: true`).
  - **M4 two-prompt path:** verified once (`organize` `5.88s` + `undo`, `extract` `10.19s` -> `art_xlsx_4f61fd273b`). Zero automated step failures; `docs/ring/DEMO.md` unchanged (interactive Tauri overlay hotkey & `:8025` browser view not exercised in headless script).
- **Existing Demo Acceptance:**
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\e2e.ps1`: **`16 PASS, 0 FAIL, 1 SKIP`** (`cargo test --workspace` `460 passed, 0 failed, 7 ignored`; `ring scripted eval` `1 passed, 0 failed, 16 filtered out`; `sovereign chat (GPU)` skipped without `-WithGpuChat`).
  - `pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: **Live Battery `19/20`** (`16_calc_warning` hit `max_steps = 8`), **Rehearsal `3/3 PASS`** (`Run 1: 247.14s`, `Run 2: 56.44s`, `Run 3: 56.67s`, `grounded=5`, VRAM `5652 -> 771 MB`).
- **Held back per hand-off:** `docs/status/ring.md` update and git tag `ring-rc1` left for orchestrator/lead merge on `main`.

### Final `main` Exit-0 Release Verification (`89d1d65`, post-`fix/ring-eval-enforce-gates`, 2026-12-05)

- **Merged `origin/fix/ring-eval-enforce-gates` (`286f190` -> `89d1d65`):** per-run `eval_run_gates` (`overall_70` over non-security `46`, `demo_90`, `security_100`), `all_runs_pass`, real `flaky` detection, and 4 synthetic unit tests in `crates/sovereign/tests/ring_eval.rs`.
- **CPU & E2E on `89d1d65`:** `cargo fmt --all -- --check` (0), Rust `1.95.0` & `1.100.0` `clippy --workspace --all-targets --offline -- -D warnings` (0), `cargo test --workspace -j 2 --offline` (`464 passed, 0 failed, 7 ignored`), `npm --prefix web-gui run build` (`1.19s`), `ring-eval.ps1 -Scripted -SkipBuild` (`11.69s`), `e2e.ps1` (**`16 PASS, 0 FAIL, 1 SKIP`**, including `ring scripted eval` `11.72s`).
- **`ring-eval.ps1 -Enforce -Runs 3 -SkipBuild` on `89d1d65` (EXIT CODE `0`, `2202.67s`):**
  ```json
  {
    "git_sha": "89d1d65",
    "mode": "live",
    "runs": 3,
    "non_security": { "passed": 114, "total": 138, "rate": 0.8260869565217391 },
    "overall": { "passed": 132, "total": 156, "rate": 0.8461538461538461 },
    "demo_critical": { "passed": 45, "total": 45, "rate": 1.0 },
    "security": { "passed": 18, "total": 18 },
    "by_family": { "agents": [12, 18], "email": [27, 27], "extract": [21, 30], "files": [30, 36], "reason": [24, 27] },
    "seconds": { "p50": 10.5008251, "p90": 20.8624134, "max": 58.0123891 },
    "gates": { "overall_70": true, "demo_90": true, "security_100": true },
    "per_run": [
      { "run_index": 1, "gates": { "overall_70": true, "demo_90": true, "security_100": true } },
      { "run_index": 2, "gates": { "overall_70": true, "demo_90": true, "security_100": true } },
      { "run_index": 3, "gates": { "overall_70": true, "demo_90": true, "security_100": true } }
    ],
    "all_runs_pass": true,
    "flaky": []
  }
  ```
  - `A4 (R01)` on `89d1d65`: **`21.26s`, `20.86s`, `20.71s`** (`8` `model_calls`, `completed` 3/3).
- **`demo-rehearsal.ps1 -Runs 3 -LiveBattery -SkipBuild` on `89d1d65` (EXIT CODE `0`, `6m 08s`):** Live Battery **`19/20`** (`16_calc_warning` hit `max_steps = 8`), Rehearsal **`3/3 PASS`** (`246.73s`, `60.42s`, `59.41s`, `grounded=5`, VRAM `5921 -> 1041 MB`).
