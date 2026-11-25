# MAOS Sovereign — Stage 1 Completion Report

**Tag:** `stage1-night` (on `main`)  
**Workspace:** `C:\maos-sovereign` (worktrees `dev/core` and `dev/ingest` synchronized with `main`)  
**Scope Completed:** Full offline/air-gapped Stage 1 workstation architecture (`sovereign-types`, `sovereign-safety`, `sovereign-kb`, `sovereign-ingest`, `sovereign-office`, `sovereign-sandbox`, `sovereign-netmon`, `sovereign-llm`, `sovereign-agent`, `sovereign`, `bots/*.toml`, `web-gui/`, `desktop/src-tauri/`, and `scripts/e2e.ps1`).

---

## 1. Per-Step Milestone History

| Milestone | Scope | Key Outcome |
| :--- | :--- | :--- |
| `m0` | Workspace skeleton & docs | 10-crate workspace layout, `sovereign-types` traits, `API.md`, `ASSETS.md`, `sovereign.example.toml` |
| `int-1` | Ingestion & workstation crates (I1–I5) | `sovereign-kb` (SQLite FTS5 + TagGraph), `sovereign-ingest` (PDFium + PP-OCRv5 + VLM triage), `sovereign-office` (xlsx/docx/pptx), `sovereign-sandbox` (Windows AppContainer + JobObject), `sovereign-netmon`, `web-gui/`, `desktop/src-tauri/` |
| `int-2` | Workspace deps & harness alignment | Dependency lock, `desktop/src-tauri` token/status hardening, `scripts/e2e.ps1`, `web-gui/mock/server.mjs` |
| `int-3` | C1 (`sovereign-safety`), `bots/*.toml`, C4-skel (`sovereign`) | Single-writer SHA-256 hash-chained `AuditLog` + `audit.head` truncation check, deterministic RMS calculation verifier, credential redactor, 5 persona TOMLs (`lead`, `analyst`, `engineer`, `doc-writer`, `inspector`), `clap` CLI & `axum` HTTP daemon (`Host`/`Origin` + Bearer auth) (`14 PASS, 0 FAIL, 1 SKIP` CPU E2E) |
| `int-4` | C2 (`sovereign-llm`) + `/api/status` live GPU/VRAM | Cached SHA-256 verification, `ChildProcessGuard` (`KILL_ON_JOB_CLOSE`), single-worker priority `GpuCoordinator` (`Interactive > Ingest > Background`), OpenAI SSE client, rule router, `nvidia-smi` VRAM probe, `SovereignVisionClient` |
| `int-5` | C3 (`sovereign-agent`) + `VisionClient` ingest wiring | 8-step bounded loop, all 8 tools with canonical `workspace_root` & `data_dir/artifacts` confinement, `ApprovalHub` (5-min timeout + disconnect cancel), `Restart/Certification` calm refusal, `SovereignVisionClient` wired into daemon & CLI ingest (`--no-vision` opt-out for CPU E2E) |
| `int-6` | C4-full (streaming chat, approvals, artifacts, CLI chat) | `POST /api/chat` SSE (`token|tool_call|approval_required|artifact|done|error`) + `CancelOnDrop`, `POST /api/approvals/{id}`, ID-indexed `GET /api/artifacts/{id}`, streaming `sovereign chat`, Windows PID-reuse netmon fix |
| `stage1-night` | Hardened `-WithGpuChat` E2E + report | Qwen embedded tool-call extraction fix, synchronous `Release-GpuLock`, **16 PASS / 0 FAIL / 0 SKIP** `-WithGpuChat` E2E on fresh `data_dir`, verified `desktop/src-tauri` + `web-gui` + workspace |

---

## 2. Verification Matrix (Observed After Final Code Edits)

### Workspace Checks
| Check | Command | Observed Result |
| :--- | :--- | :--- |
| Rust Formatting | `cargo fmt --all -- --check` | Exit 0 (clean) |
| Workspace Lints | `cargo clippy --workspace --all-targets --offline -- -D warnings` | Exit 0 (0 warnings) |
| Workspace Tests (CPU/CI-safe) | `cargo test --workspace` (via `e2e.ps1`) | **144 passed, 0 failed, 3 ignored** |
| Real GPU Swap Test | `cargo test -p sovereign-llm --offline -- --ignored --nocapture` | **1 passed, 0 failed** in **41.38s** (Coder-7B -> VLM swap -> P-12 PNG inspection -> clean unload; VRAM returned to `240 / 8188 MiB`) |
| Web GUI Build | `npm --prefix web-gui run build` | Built `dist/index.html` (0.43 kB), CSS (6.24 kB), JS (164.49 kB) |
| Desktop Tauri Suite | `cd desktop/src-tauri && cargo fmt --all -- --check && cargo clippy --offline -- -D warnings && cargo test --offline` | **10 passed, 0 failed**, 0 warnings |

### Full End-to-End Suite (`pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\e2e.ps1 -WithGpuChat`)
Executed against a fresh temporary `data_dir` and ephemeral workspace with `C:\maos\demo\industrial` under `C:\maos-sovereign-wt\gpu.lock`:
- **Totals:** **16 PASS, 0 FAIL, 0 SKIP**
- `sovereign ingest` (with VLM active under `gpu.lock`): `ingested=27, failed=3 corrupt PNG(s), 3 data file(s)`
- `sovereign search "P-12 vibration"`: matched `P-12` hit citing `source_path` and `page`
- `sovereign chat` (GPU CLI, `--bot analyst`): completed with grounded `P-12` citations
- `sovereign audit verify`: exit 0, audit hash chain verified
- `daemon /api/health`: `200 ok (version=0.1.0, mode=loopback)`
- `GET /api/status` (pre-chat): `200 net=clean audit_ok=true`
- `GET /api/bots`: `200 bots=[lead,analyst,engineer,doc-writer,inspector]`
- `GET /api/kb/search`: `200 hits=6`
- `GET /api/audit/verify` (pre-chat): `200 ok=true checked_events=6`
- `GET /` (`web-gui/dist`): `200 served web-gui/dist/index.html`
- Auth & Origin checks: unauthenticated `/api/status` -> `401 Unauthorized`; foreign `Origin: https://evil.example` -> `403 Forbidden`
- `POST /api/chat` (GPU SSE + approval + `.xlsx`): ran `doc-writer` against `qwen2.5-coder-7b` (`vram=5518/8188MB`), exercised `kb_search` + `make_xlsx`, approved **2** live `approval_required` events via `POST /api/approvals/{id}`, emitted `artifact` (`art_xlsx_9dfa2069fd`), downloaded **5348 B** valid OOXML `.xlsx` (`PK` header) via `GET /api/artifacts/{id}`, and verified post-chat audit chain (`audit_seq=17`)
- Post-exit GPU check: `Get-Process llama-server` returned empty, GPU VRAM returned to `639 / 8188 MiB`, `gpu.lock` removed.

---

## 3. Notable Engineering Fixes & Decisions

1. **Fast Debug Weight Hashing (`Cargo.toml`):** Unoptimized debug `sha2` initially took >4 minutes per 4.6 GB GGUF weight. Adding `[profile.dev.package.{sha2,digest,block-buffer,cpufeatures}] opt-level = 3` cut full model verification + two GPU swaps to 41.38s total, while `ShaCacheStore` (`<data_dir>/sha256_cache.json`) skips re-hashing unchanged `(path, size, mtime)` entries across runs.
2. **Embedded GGUF Tool-Call Compatibility (`crates/sovereign-llm/src/client.rs`):** Live testing revealed `qwen2.5-coder-7b-instruct-q4_k_m.gguf` emits double-braced `{{"name": ..., "arguments": ...}}` JSON inside `delta.content` instead of native OpenAI `delta.tool_calls` (alongside `null` `tool_calls` arrays on initial chunks). `OpenAiCompatClient` now handles both standard `delta.tool_calls` and validated embedded/tagged tool-call extraction filtered strictly against requested tool names.
3. **Windows PID Reuse Protection (`crates/sovereign-netmon/src/windows.rs`):** Live testing exposed a false external-socket violation when Windows reassigned an exited background process's PID to a test binary whose old unrelated child (`Wispr Flow.exe`) still existed. `collect_process_tree` now compares `GetProcessTimes` creation timestamps (`child_ct >= parent_ct`), eliminating false positives from OS PID reuse.
4. **Test Hermeticity (`scripts/e2e.ps1` & `daemon_tests.rs`):** Cleared `SOVEREIGN_CONFIG`/`MAOS_DATA_DIR` during the `cargo test --workspace` step and passed explicit `cli_data_dir` in `daemon_tests.rs` so parallel test daemons never collide on a shared `audit.head`.
5. **Security Boundaries Enforced:**
   - Constant-time Bearer token comparison, loopback `Host` (`127.0.0.1:<port>`/`localhost:<port>`) + `Origin` checks, and automatic `daemon.token` removal on clean shutdown.
   - Canonical `workspace_root` confinement on `read_file`/`write_file`/attachments/`make_docx`/`make_pptx` images (rejecting `..`, symlinks/reparse points, UNC prefixes, cross-drive paths, and ADS `:`), ID-indexed `ArtifactRegistry` under `<data_dir>/artifacts`, 5-minute approval timeout, and `CancelOnDrop` SSE cancellation releasing approval and GPU queue locks immediately.

---

## 4. Known Gaps & Remaining Work (Post-Stage 1)

- **GitHub 3-OS CI Execution:** `.github/workflows/ci.yml` is in place and all Windows local CI checks pass with `#[ignore]` gating GPU/Stage-0 tests, but the repo has not yet been pushed to a remote to observe live Windows/macOS/Linux GitHub Actions runners.
- **Linux Tier Verification:** `sovereign-sandbox/src/linux.rs` (`bwrap`) and `sovereign-netmon/src/linux.rs` (`/proc`) pass unit/parser checks and compile under target gating, but have not yet been executed end-to-end on a live Linux host (nor has `--lan` cross-host browsing).
- **Interactive Desktop Tauri Window Launch:** `desktop/src-tauri` compiles cleanly and passes all 10 unit/config/URL-capture tests; launching the WebView2 desktop GUI window manually on screen remains a visual smoke step for the demo rehearsal.
- **Dense Vector Embeddings (`kb_mode`):** Currently runs in `fts_only` mode (SQLite FTS5 + BM25 + industrial TagGraph) when `[embeddings].model_onnx_path` is absent/unset (`hybrid` RRF activates once an ONNX embedding model path is supplied).
- **Packaging / Installer:** Standalone Windows installer and offline model-pack manifest verifier remain planned post-Stage 1 tasks.

---

## 5. SIH Demo Runbook (RTX 4060 Local Box)

### Pre-flight (Once per Machine)
1. Ensure clean GPU & lock state (`Get-Process llama-server` empty, no `C:\maos-sovereign-wt\gpu.lock`).
2. Copy `sovereign.example.toml` to `sovereign.toml` (or pass `--config` pointing to Stage 0 paths for `llama-server.exe`, `pdfium.dll`, PP-OCRv5 ONNX, `qwen2.5-coder-7b-instruct-q4_k_m.gguf`, `Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf`, and `mmproj-F16.gguf`).
3. Pre-ingest the industrial demo corpus into your demo `--data-dir` (warms `<data_dir>/kb.sqlite`, `<data_dir>/sha256_cache.json`, and VLM drawing annotations):
   ```powershell
   cargo build --release -p sovereign
   .\target\release\sovereign.exe --config .\sovereign.toml --data-dir .\demo_data ingest C:\maos\demo\industrial
   .\target\release\sovereign.exe --config .\sovereign.toml --data-dir .\demo_data search "P-12 vibration"
   .\target\release\sovereign.exe --config .\sovereign.toml --data-dir .\demo_data audit verify
   ```

### Live Stage / Judge Flow
1. Start the daemon (or launch `maos-sovereign-desktop.exe` which spawns it automatically and captures `?token=` from stdout):
   ```powershell
   .\target\release\sovereign.exe --config .\sovereign.toml --data-dir .\demo_data daemon
   ```
2. Open the printed URL `http://127.0.0.1:7341/?token=...` (or use the Tauri desktop app):
   - **Monitor View:** Show live `net_status: Clean`, loopback-only canary result, `audit_ok: true`, resident GPU VRAM (`nvidia-smi`), and click **Verify Audit Chain**.
   - **Knowledge Base View:** Search `"P-12 vibration"`, highlight `source_path` + `page` citations and `NEEDS REVIEW` flags on OCR-degraded drawings.
   - **Team Chat View:** Select `Plant Analyst` or `Doc Writer`, ask for P-12 vibration summary + `.xlsx` deliverable, demonstrate the **human approval pause card** (`Allow`), and download the generated `.xlsx` workbook with embedded chart.
3. Re-run `.\target\release\sovereign.exe --config .\sovereign.toml --data-dir .\demo_data audit verify` (or click **Verify Audit Chain**) to confirm tamper-evident logging across the entire demo.
