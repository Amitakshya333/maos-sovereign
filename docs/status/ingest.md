# INGEST Status

Owned by INGEST (Tab 2) in `C:\maos-sovereign-wt\ingest` on `dev/ingest`.

## M7 Offline Packaging, Windows Installers & Clean-Profile E2E — DONE
- **Model Pack Verification & CLI:** Added `crates/sovereign/src/verify_pack.rs` (`verify_pack` subcommand supporting `--pack-dir`, `--manifest`, and `--config`, plus `--json`) reusing `sovereign_llm::ShaCacheStore` (`sha256_cache.json`), with `crates/sovereign/tests/verify_pack_tests.rs` (**8/8 pass**).
- **Installed Config & Tauri Desktop Shell Integration:** Updated `crates/sovereign/src/{config,main}.rs`, `desktop/src-tauri/src/main.rs` (**13/13** tests pass), `sovereign.example.toml`, and `desktop/src-tauri/{tauri.bundle.conf.json,.gitignore}` for installed `sovereign.toml` discovery, relative `data_dir` & resource fallback (`<exe_dir>\web-gui\dist`, `bots`, `assets\templates`), bundled `sovereign.exe` sidecar launch, and offline `webviewInstallMode = { type = "skip" }` + updater disabled.
- **Packaging, Model Pack & Documentation:** Added `scripts/package-windows.ps1`, `scripts/package-model-pack.ps1`, `scripts/offline-install-e2e.ps1`, and `docs/INSTALL.md`. Rebuilt offline after merging `main` (`demo-rc3` @ `3340a15`): `MAOS Sovereign_0.1.0_x64-setup.exe` (`14,235,773` B, sha256 `6e4cbe2af0f780e1bd0c50fe81ada9dac12543be81e6f5a03d2d949723e7689a`) and `MAOS Sovereign_0.1.0_x64_en-US.msi` (`21,340,160` B, sha256 `5efc91a64705e7e2c0d6b23a5169fd2d7a4200db454a14874d174c4e5ac336f3`).
- **Post-Merge Verification (`3340a15`):**
  - `cargo +1.100.0 fmt --all -- --check` & `cargo +1.100.0 clippy --workspace --all-targets --offline -- -D warnings` (0 warnings); `cargo +1.100.0 test --workspace --offline`: **197 passed, 0 failed, 5 ignored**; `desktop/src-tauri`: **13 passed, 0 failed** (verified both before and after `package-windows.ps1`).
  - `scripts/offline-install-e2e.ps1` (NSIS `.exe`): **9 PASS, 0 FAIL, 0 SKIP** (`verify-pack` `11/11` cached on pass 2, `ingest --no-vision` `27` indexed / `3` corrupt PNGs skipped, live `/api/netmon` `clean` `0` external connections, `sovereign-netmon` `10/10`, `scripts/e2e.ps1` CPU-only **15 PASS, 0 FAIL, 1 SKIP**).
  - `scripts/offline-install-e2e.ps1 -InstallerPath ".\dist\windows\MAOS Sovereign_0.1.0_x64_en-US.msi" -SkipRepoE2e`: **8 PASS, 0 FAIL, 1 SKIP**; 0 leftover `maos-clean-e2e*` temp dirs or `HKCU` uninstall entries.

## 12:19 C1 & bots/*.toml Review Hardening — DONE
Hardened edge cases uncovered during skeptical review of `sovereign-safety` and verified end-to-end against `int-3` `sovereign` daemon/CLI (`toml 0.9` + `AuditStore`):
- **`redaction.rs`:** Fixed unclosed-quote inline credential leaks (`password="secret`), trailing-secret bypasses when an inline value merely starts with `[REDACTED` (e.g. `password="[REDACTED] real_secret=..."` or `token=[REDACTED]_leak`), and camelCase inline credential prefixes (`dbPassword=...`, `myToken=...`) while keeping `oauth=...` unmangled.
- **`threshold.rs`:** Fail closed (`ComplianceStatus::Fail`) when any configured `ThresholdBound` contains a non-finite (`NaN`/`Infinity`) limit instead of silently evaluating comparisons to `Pass`.
- **`audit.rs`:** Reject empty paths and directory/non-regular-file targets immediately in `AuditLog::open_file` (`InvalidInput`), and verify companion `audit.head` matches live writer state before appending (`next_seq > 0`) so external deletion/tampering of `audit.head` while open fails closed (`PolicyDenied`) instead of silently overwriting evidence.
- **Added tests:** Unit tests covering the redaction bypasses, non-finite threshold bounds, invalid audit paths / live `audit.head` deletion, and BOM / multiline quoted / EOF trailing-comma CSV parsing (`sovereign-safety`: **70 passed, 0 failed**), plus verified real `sovereign.exe` CLI (`ingest`, `audit verify`) and daemon HTTP (`/api/bots` loading all 5 `bots/*.toml`, `/api/status`, `/api/audit/verify`).

## 12:03 C1 & bots/*.toml — DONE
Implemented **C1 (`crates/sovereign-safety`)** and the 5 bot persona manifests in **`bots/*.toml`**, with zero modifications to `Cargo.toml` or `Cargo.lock` (`#![forbid(unsafe_code)]`, `safety_stub_version()` preserved, pure-Rust RFC 4180 CSV reader + pure-Rust credential redaction + `std::sync::mpsc` single-writer audit ledger). Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `cargo test --workspace --offline` (**123 passed, 0 failed, 2 ignored**; **`sovereign-safety`: 66 passed, 0 failed**).

- **C1 `crates/sovereign-safety`:**
  - Ported `protocol.rs`, `numeric.rs`, `parser.rs`, `threshold.rs`, `evidence.rs`, and `calculation.rs` from `C:\maos\rust\crates\maos-industrial-engine\src\` as library modules (plus internal `csv_reader.rs` replacing `csv` so `Cargo.lock` stays unmodified), preserving all original unit tests and adding `verify_calculation(...)` + `calculation` and `csv_reader` unit tests (including NaN/overflow/hash/unit/row-anomaly fail-closed checks).
  - Implemented `redaction.rs` (`is_sensitive_key`, `redact_sensitive_string`, `redact_value`, `REDACTED_MARKER`) patterned on `C:\maos\src\core\redaction.ts` (PEM private keys, `sk-`/`sk-ant-`/`key-` API keys, JWTs, Bearer/Basic headers, AWS `AKIA...`, inline `password`/`secret`/`api_key`/`token`/`auth` assignments, and recursive sensitive-key JSON object redaction).
  - Implemented `audit.rs` (`AuditLog` / `AuditChain` over `sovereign_types::AuditEvent` + SHA-256 canonical hashing):
    - **Single writer:** dedicated `sovereign-audit-writer` thread owns the append `File` handle and `audit.head`; `AuditLog` is `Clone + Send + Sync` and submits `Append`, `Verify`, and `EventsSince` over `std::sync::mpsc`.
    - **Redaction before hash/disk:** `redact_value` sanitizes every event payload prior to `hash_audit_event` and JSONL persistence.
    - **Monotonic `seq` across restarts:** `AuditLog::open(dir)` reloads `audit.jsonl` + `audit.head` so subsequent appends continue monotonically (`seq == 0` starts with `GENESIS_PREV_HASH = "0".repeat(64)`), failing closed (`SovereignError::PolicyDenied`) if on-disk state was tampered.
    - **Tamper + tail-truncation detection:** `audit.head` (`AuditHead { version, event_count, last_seq, last_hash, byte_len }`) is updated atomically via `.head.tmp` + `sync_data` + `rename`; `verify()` / `verify_audit_dir()` returns `AuditVerifyReport { ok, checked_events, error }` matching `/api/audit/verify` and catches mid-file edits/deletions/JSON corruption, head tampering/deletion, partial-line truncation, whole-line tail truncation, and full file wipes.
- **`bots/*.toml` (`lead.toml`, `analyst.toml`, `engineer.toml`, `doc-writer.toml`, `inspector.toml`):**
  - Created all 5 persona TOMLs matching `web-gui/mock/server.mjs` IDs, names, descriptions, `model_role` (`reasoning`/`code`/`vision`), and `tools` arrays verbatim, plus concise role-appropriate `system_prompt` strings for C3; verified all 5 parse cleanly via Python `tomllib`.

### Requests
- [to CORE] C1 `sovereign-safety` API summary for `C4-skel` / C3 wiring:
  - `sovereign_safety::AuditLog` (`AuditChain`): `AuditLog::open(dir)` / `AuditLog::open_file(jsonl_path)` (`Clone + Send + Sync`), `.append(serde_json::Value) -> Result<AuditEvent>`, `.verify() -> Result<AuditVerifyReport>`, `.events_since(since_seq: u64) -> Result<Vec<AuditEvent>>`, `.audit_path()`, `.head_path()`.
  - `sovereign_safety::verify_audit_dir(dir) -> AuditVerifyReport`, `AuditVerifyReport { ok: bool, checked_events: u64, error: Option<String> }` (serializes directly for `GET /api/audit/verify`).
  - `sovereign_safety::{redact_value, redact_sensitive_string, is_sensitive_key}`.
  - `sovereign_safety::{evaluate, ThresholdRule, ThresholdBound, EvaluationResult, ComplianceStatus}`, `sovereign_safety::{verify_calculation, VerifyCalculationRequest, CalculationVerificationResult}`, `sovereign_safety::{parse_csv, ParseConfig, ParseResult}`, `sovereign_safety::{parse_numeric, parse_unit, convert_units, Unit}`, `sovereign_safety::{canonical_json, hash_data, verify_chain, verify_chain_window, EvidenceRecord}`.

## 10:42 C4 Readiness & Hardening Review Fixes — DONE
Verified real Stage 0 CPU assets and hardened additional edge cases across all five INGEST crates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`: 57 passed, 0 failed, 2 ignored; `cargo test -p sovereign-ingest -- --ignored`: 2 passed, 0 failed).

- **Real Stage 0 CPU + full `C:\maos\demo\industrial` verification (`sovereign-ingest`):**
  - Ran `cargo test -p sovereign-ingest -- --ignored --nocapture` using Stage 0 `pdfium.dll` + PP-OCRv5 ONNX (`2 passed; 0 failed`, zero GPU usage).
  - Against full `C:\maos\demo\industrial` (`VisionClient = None`, read-only): **27 healthy docs indexed** (24 UTF-8 `.txt/.md/.csv/.json`, `turbine_inspection_scan.pdf` page 1 via PDFium+PP-OCRv5, `pump_p12_inspection_scan.png`, `images\pump_p12_photo.png`), and **3 corrupt zero-CRC PNGs** (`images\pid_drawing.png`, `images\pressure_gauge.png`, `images\turbine_nameplate.png`) cleanly isolated into `IngestReport.failed_files` with exact IHDR CRC decode reasons (`oar_ocr` error source chain surfaced via `format_error_chain`).
  - `SqliteKbStore::search("P-12 vibration", 10)` returns 6 hits including `pump_p12_vibration_log.csv`, `pump_p12_inspection_scan.png`, `sop_pump_p12_monitoring.md`, `maintenance_report_p12.txt`, and `DEMO_PACK_PROVENANCE.json`.
- **Ingest batch resilience & VLM degradation (`crates/sovereign-ingest`):**
  - `ingest_dir` records per-file outcomes (`file_outcomes: Vec<FileIngestRecord>`, `failed_files: Vec<FailedFile>`) and continues remaining files on single-file errors, returning `Err(...)` **only** when `ingested_docs == 0`. `ingest_file` remains strict (`Err(...)` bubbles).
  - Drawings when `vision` is `None` or returns `SovereignError::Unavailable` degrade to OCR text with `requires_review = true`, emit `IngestWarning` with `code = "vision_unavailable"` in `IngestReport.warnings`, and explicitly label the chunk as OCR-only fallback (never claiming VLM-verified tags).
  - `ingest_pdf_file` prepares all pages before writing to `KbStore` (no partial page 1 commit if page 2 fails).
  - Added `with_optional_ocr` / `with_optional_pdf` / `with_optional_vision`, `OarOcrConfig::with_det_limit_side_len` / `with_det_unclip_ratio`, and `PdfiumExtractor` direct shared-library path support (including missing `.dll`/`.so`/`.dylib` paths).
  - Added mixed-batch integration test (`valid .txt + valid drawing with VisionClient=None + non-UTF-8 .txt + corrupt PNG + corrupt PDF`).
- **KB, Office, Sandbox, Netmon audit & hardening:**
  - `sovereign-kb`: `SqliteKbStore::open(impl AsRef<Path>)` now sets 5s `busy_timeout` **before** `PRAGMA journal_mode = WAL;` (and tested under concurrent write-lock contention), plus `doc_count()` and `requires_review_count()`.
  - `sovereign-office`: `load_png_with_dimensions` now validates full PNG chunk framing, CRCs across every chunk through `IEND`, and `IDAT` presence; `write_docx` skips empty `TableSpec` (avoiding invalid zero-row `<w:tbl>`); `write_pptx` strips slide rels/content-type entries by XML element (handling single-line minified `base.pptx` templates); `write_xlsx` rejects empty chart `series` and runs `validate_ooxml`; `write_docx`/`write_pptx` run `validate_ooxml_bytes` before persisting.
  - `sovereign-sandbox`: Added `ACL_MUTEX` + RAII `WorkdirAclGuard` (`REVOKE_ACCESS`) so concurrent sandbox runs on a shared `workdir` do not race on DACL edits or leak temporary AppContainer SID ACEs; fixed `resolve_executable` to prioritize `.exe` without mangling dotted stems (e.g. `probe.v1` -> `probe.v1.exe`); fixed `is_under_system_root`; added `PATH` lookup; best-effort external binary ACL grant with clear `PolicyDenied` message if `CreateProcessW` hits `ERROR_ACCESS_DENIED (5)`; empty `workdir` validation; `TerminateProcess` cleanup if `JobObject` assignment fails while suspended; retry `CreateAppContainerProfile` on `ERROR_ALREADY_EXISTS`.
  - `sovereign-netmon`: `canary()` and `is_canary_blocked()` recognize both `CANARY_NET:*` and `sandbox_probe`'s `NET:BLOCKED` / `NET:LEAKED` markers, and `is_canary_blocked` returns `false` on `timed_out == true`.

### Requests
- [to CORE] Updated C4 wiring surface (backwards-compatible with `int-1`):
  - `IngestPipeline::new().with_optional_pdf(...).with_optional_ocr(...).with_optional_vision(...)`; check `report.ingested_docs`, `report.requires_review_count`, `report.failed_files`, and `report.warnings` (`code == "vision_unavailable"`).
  - `OarOcrConfig::new(det, rec, dict).with_det_limit_side_len(...).with_det_unclip_ratio(...)`.
  - `SqliteKbStore::open(path)` accepts `&Path`, `PathBuf`, `&str`; `doc_count()` / `requires_review_count()` available for status/ingest reporting.
  - Note on `run_sandbox` (Windows AppContainer): `SystemRoot` binaries (`cmd.exe`) and user-owned binaries/workdir run directly; per `icacls` inspection, external admin-installed runtimes lacking `ALL APPLICATION PACKAGES` RX ACL (such as host `C:\Python314` / `C:\Program Files\nodejs`) will fail `CreateProcessW` (`GetLastError=5` -> `SovereignError::PolicyDenied`) unless an admin grants RX on the runtime directory or a user-owned runtime is used.

### Decisions
- **Corrupt PNGs in `C:\maos\demo\industrial\images\`:** Confirmed all three small PNGs (`pid_drawing.png`, `pressure_gauge.png`, `turbine_nameplate.png`) have `0x00000000` chunk CRCs on disk; kept `C:\maos\demo\industrial` unmodified per §1 rule 1 and verified batch isolation + clear CRC error reporting.
- **`IngestReport` compatibility:** Added `failed_files`, `file_outcomes`, and `warnings` with `#[serde(default)]` while preserving all existing fields (`ingested_docs`, `requires_review_count`, `doc_ids`, `skipped_files`).

## 03:27 I1–I5 — DONE
All five INGEST crates ported from Stage 0 spikes (`spike_kb`, `spike_ocr`, `spike_office`, `spike_pdf_sandbox`, `spike_netmon`) and verified green across the workspace (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`: 46 passed, 0 failed, 1 ignored).

- **I1 `crates/sovereign-kb`** (`13/13` tests passing):
  - `SqliteKbStore` (`rusqlite 0.32` `bundled`, `Send + Sync`) implementing `sovereign_types::KbStore`.
  - Schema: `docs`, `chunks`, `chunks_fts` (FTS5 keeping `doc_id`, `chunk_id`, `page`, `text`), `vectors` (`f32` LE blob), `entities`, `edges` (`CO_OCCURS`, `MENTIONS`).
  - UTF-8-safe ~800-char chunking with 120-char overlap; FTS5 query sanitizer (auto-quotes hyphenated tags like `P-12`, `P-101A/B`); hybrid RRF (`k=60`) with `OnnxMiniLmEmbedder` returning `SovereignError::Unavailable` (logged, clean FTS5 fallback); equipment & SOP tag graph (`graph_neighbors`).
- **I2 `crates/sovereign-ingest`** (`8/8` unit/pipeline tests + `1/1` `#[ignore]` Stage 0 real PDFium/OCR integration test passing):
  - `OarOcrEngine` (`oar-ocr 0.11`) with Stage 0 settings (`limit_side_len=2200`, `LimitType::Max`, `unclip_ratio=1.8`), returning `Unavailable` if ONNX/dict files are absent.
  - `PdfiumExtractor` (`pdfium-render 0.8`) extracting page text and rasterizing sparse pages (`< 50` chars, `target_width=1200`) for OCR.
  - Drawing/P&ID detection + 2×2 tiling + strict JSON `{tags, values, notes}` `VisionClient` merge ingested into `&dyn KbStore` with `requires_review: true`.
  - Small fixtures (`~119 KB` total) in `crates/sovereign-ingest/tests/fixtures/`.
- **I3 `crates/sovereign-office`** (`6/6` tests passing):
  - `SovereignOfficeWriter` implementing `sovereign_types::OfficeWriter`.
  - `write_xlsx` (`rust_xlsxwriter 0.80`) with typed cells and line/bar charts using tuple ranges `("Sheet", r1, c1, r2, c2)`.
  - `write_docx` & `write_pptx` using committed base templates (`assets/templates/base.docx` 2,949 B, `assets/templates/base.pptx` 6,441 B) with XML escaping, tables, multi-slide generation, and PNG embedding.
  - Built-in `validate_ooxml` verifying ZIP structure, `[Content_Types].xml`, `quick-xml` well-formedness on all XML/rels parts, and relative relationship target resolution.
- **I4 `crates/sovereign-sandbox`** (`8/8` tests passing):
  - `SovereignSandbox` implementing `sovereign_types::Sandbox`.
  - Windows: per-run zero-capability AppContainer profile with RAII cleanup, DACL-preserving ACL grants, `CreateProcessW` with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` (no shell strings), `JobObject` (`KILL_ON_JOB_CLOSE`, `ActiveProcessLimit`, `ProcessMemoryLimit`), wall-clock timeout, bounded stdout/stderr, and `sandbox_probe` tests (network blocked, host read blocked, timeout kill, paths with spaces).
  - Linux (`bwrap --unshare-all` or `Unavailable`) and macOS (`Unavailable`) cross-OS `cfg` paths.
- **I5 `crates/sovereign-netmon`** (`10/10` tests passing):
  - `SovereignNetMonitor` implementing `sovereign_types::NetMonitor`, plus `canary()` / `is_canary_blocked()` over `&dyn Sandbox`.
  - Windows: Toolhelp32 process tree + `GetExtendedTcpTable` (`AF_INET`/`AF_INET6`) + `GetExtendedUdpTable` (`AF_INET`/`AF_INET6`), fail-closed `NetStatus::MonitorError` on any API failure.
  - Linux: `/proc/<pid>/stat` + `/proc/<pid>/fd` + `/proc/net/{tcp,tcp6,udp,udp6}` parser, fail-closed `MonitorError`.
  - Tested loopback-clean, `192.0.2.1` TCP/UDP violation detection, and mock-sandbox canary checks.

### Requests
- [to CORE] For C4 wiring:
  - `sovereign-kb`: `SqliteKbStore::open(path)` / `SqliteKbStore::open_in_memory()` implements `sovereign_types::KbStore`.
  - `sovereign-ingest`: `IngestPipeline` takes `&dyn KbStore`, `&dyn OcrEngine`, and `Option<&dyn VisionClient>`; construct `OarOcrEngine` and `PdfiumExtractor` from `sovereign.toml` `[ocr]` / `[pdf]` paths (both return `SovereignError::Unavailable` if assets are missing).
  - `sovereign-office`: `SovereignOfficeWriter::new(templates_dir)` implements `sovereign_types::OfficeWriter` (falls back to embedded templates if `templates_dir` is absent).
  - `sovereign-sandbox`: `SovereignSandbox::new()` implements `sovereign_types::Sandbox`.
  - `sovereign-netmon`: `SovereignNetMonitor::new()` implements `sovereign_types::NetMonitor`; `canary(sandbox, probe_cmd, probe_args, workdir, limits)` verifies sandbox network isolation.

### Decisions
- **Embeddings (I1 / §3):** `ASSETS.md` confirms only `model.safetensors` (no ONNX MiniLM) is present on disk. `sovereign-kb` implements FTS5 + vector table + RRF (`k=60`), while `OnnxMiniLmEmbedder` logs and returns `SovereignError::Unavailable` until an ONNX embedder is configured.
- **P&ID Fixture (I2):** `C:\maos\demo\industrial\images\pid_drawing.png` has an invalid PNG IHDR CRC (`0`); used the valid Stage 0 `test_pid_drawing.png` (2400x1600, 76 KB) as `tests/fixtures/pid_drawing.png`.
- **LibreOffice smoke check (I3):** Confirmed `soffice` is not installed on this workstation (`Get-Command soffice` empty, `C:\Program Files\LibreOffice` absent). Artifact integrity is verified programmatically via `validate_ooxml`.
- **Stub version helpers:** Preserved `ingest_stub_version()` and `netmon_stub_version()` (alongside `kb_stub_version()`, `office_stub_version()`, `sandbox_stub_version()`) so `crates/sovereign/src/main.rs` remains green during parallel development.

## RING-05 — Overlay page (web-gui) against the mock — DONE
Branch `ring/05-overlay` from `main` @ `5826f45` (ring-base). 13 new files under `web-gui/src/ring/` + `main.tsx` `#/ring-overlay` branch (no `SessionProvider`) + Ring mock in `web-gui/mock/server.mjs`. No new npm dependency; no `crates/`, `desktop/`, `scripts/` changes.
- **Built:** prompt/plan card/live feed, file-diff approval (grouped, per-op checkboxes, count on Allow), email approval (editable subject/body, taint banner, verifier line, Send blocked on policy/verifier failure, countdown + Cancel send), done card with undo, delegation strip, idle/disabled/interrupted states, full G8 keyboard map, Tauri `native.ts` with G2.4 fallbacks, mock timeline with all 17 C4 event names (600 ms gaps, approvals wait on `POST /api/approvals/:id`, `fail` → partial + 2 remaining, `interrupt` → resumable pause, `MOCK_RING=off` → 404 `ring_disabled`).
- **Tests added:** `selfCheckRingReducer()` (14-event visualState sequence; executed in Node against the tsc-compiled reducer → `{ok:true}`); headless-Chrome CDP suite (throwaway, in `$env:TEMP`, not committed): 23/23 checks incl. focus-on-Allow/Deny, uncheck recount, Alt+A, countdown, undo, ArrowUp/Esc/Alt+E, fail/interrupt/resume, disabled text, main-app render with zero console errors; SSE suite: 17/17 names, 40 frames, token live-only, `after=` replay verified.
- **Smoke G9 items 1–9:** all PASS (1 build 0 TS errors; 2 idle + no self-check error; 3 plan/steps/diff approval; 4 uncheck + Allow; 5 email edit + Send + countdown + done; 6 undo; 7 keyboard via synthetic events — physical-keyboard pass still recommended; 8 fail + interrupt/resume; 9 disabled text; Ring nav item is RING-13's, nothing to hide yet).
- **Gate (worktree root):** `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace` exit 0 (**217 passed, 0 failed, 5 ignored** per e2e summary); `npm --prefix web-gui run build` exit 0 (61 modules); `.\scripts\e2e.ps1` **15 PASS, 0 FAIL, 1 SKIP**; `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery` **battery 20/20, rehearsal 3/3**.
- **Sovereign:** 0 `http(s)` URLs and 0 color literals in `web-gui/src/ring/*`; dist URLs are pre-existing React framework strings only (error-decoder, XML namespaces).
- **Deviations (2, both forced by file lists):** (1) `ringClient.ts` builds auth headers from exported `getSessionToken()` because `authHeaders()` is not exported from `api/client.ts` (identical wire behavior). (2) `RingOverlay` reads `import.meta.env.DEV` through a defensive cast because the repo has no `vite/client` types and `vite-env.d.ts` is outside the package file list.
- **Note:** the mock sends a transient `error` event just before `done` (message-labeled as mock coverage) so the reducer's error branch is exercised; the reducer lets `done` override it. The daemon never sends this sequence.

## RING-06 -- Desktop shell -- BUILT+GATED, HOLDING for RING-03 smoke-10
Branch `ring/06-shell` from `main` @ `37ef03a`. Shell-only: 3 plugins (global-shortcut 2.4.1, notification 2.8.1, single-instance 2.5.5) + `tray-icon` feature + `serde_json` (G2.3) in shell Cargo.toml/lock; `capabilities/ring.json` new; `tauri.conf.json` + `build.rs` (AppManifest ring commands); Ring code + 8 tests in `main.rs`. No `crates/`, `web-gui/`, `scripts/` changes.
- **Built:** 480x680 ring window (bottom-right 24px, transparent, always-on-top, skip-taskbar, shadowless, hidden, close->hide), hotkey from daemon config with MAOS_RING_HOTKEY override (parse/register failure warns + tray balloon, app continues), tray (Open Ring / Open MAOS Sovereign / Quit, left-click toggles), single-instance --ring toggle, commands ring_hide/ring_expand/ring_notify, config fetch with 5s retry until first answer, Wayland skip, X11 opaque rule + ?opaque=1.
- **Tests:** shell suite 21 passed / 0 failed (13 existing + 5 package-named + clip/opaque/hotkey-env extras). All plugin/tray/capability APIs verified against tauri 2.12.7 + tauri-build 2.7.6 registry sources (allow-ring-* naming, remote.urls port wildcard confirmed).
- **Gate:** desktop fmt/test/clippy exit 0; workspace fmt/clippy exit 0; `cargo test --workspace` exit 0 (235 passed per e2e, incl. RING-01 tests); npm build exit 0; e2e **15 PASS, 0 FAIL, 1 SKIP**; rehearsal **battery 20/20, rehearsal 3/3**. (First workspace-test run hit a transient linker OOM; retry green.)
- **Disabled path (live):** shell vs current daemon logs exactly `[ring] disabled: no overlay window, tray item or hotkey`, main window titled "MAOS Sovereign", no hotkey/tray lines; no orphans after close.
- **Conflicts resolved for the lead:** (1) window position: WORKPACKAGES bottom-right wins over GUI G2.1 right-edge-centred (package tests pin 24px right+bottom). (2) hotkey failure: WORKPACKAGES balloon-only wins over GUI/P1 Ctrl+Alt+R retry. (3) macOS uses transparent(false)+opaque fallback (P2's own fallback); macOSPrivateApi + cargo feature deferred to RING-21 (unverifiable from Windows). (4) tauri.bundle.conf.json untouched per must-not-touch list. (5) `gen/` + `permissions/` build outputs left uncommitted (not in file lists; clean-tree rebuild proven to regenerate them, tests green).
- **Holding:** smoke item 10 vs real daemon needs RING-03 on main (GET /api/ring/config). Branch pushed; NOT ready to merge until smoke-10 passes.

## RING-06 -- smoke-10 vs real daemon (RING-03) -- DONE, READY FOR MERGE
Merged `origin/main` @ `bf3b11a` (RING-02 + RING-03) into `ring/06-shell` cleanly (6fc3288, no conflicts). Smoke-10 vs real daemon with `[ring] enabled = true`:
- Daemon `GET /api/ring/config` -> enabled True, hotkey Ctrl+Shift+Space, mode workstation.
- Shell logs: overlay window created (hidden), tray icon created, hotkey registered, enabled. All 4 lines present.
- Real Ctrl+Shift+Space keypress toggles overlay shown/hidden (log + window title flip Ring <-> MAOS Sovereign).
- Second launch `--ring`: forwarded, second process exited, overlay shown. Second launch without args: forwarded, main focused.
- Esc inside the loaded overlay hides it (title flips to MAOS Sovereign): full page -> invoke -> capability -> ring_hide round-trip proven live.
- `[ring] enabled = false`: API 404 `ring_disabled`, shell logs exactly `[ring] disabled...`, main window normal.
- Manual remainder (not drivable headless): tray-icon click, Expand button click, ring_notify on done (needs run execution from later packages).
- Re-ran full gate on merged state: desktop fmt/test(21/21)/clippy exit 0; workspace fmt/clippy/test exit 0; npm build exit 0; e2e **15 PASS, 0 FAIL, 1 SKIP** (269 workspace tests); rehearsal **battery 20/20, 3/3** (queued behind core's rehearsal per gpu.lock).
- Lead approved all 5 RING-06 conflict resolutions. No orphans left (shell, daemon, ports all clean).
## RING-15 -- Document reading (docx, xlsx, tables; scan fixtures) -- DONE, READY FOR MERGE
Branch `ring/15-doc-extract` from `main` @ `06b69c2`, merged `origin/main` (RING-07, ring-slice tag) cleanly (5858ca0, no conflicts). No `web-gui/`, `desktop/`, `scripts/` changes.
- **Built:** `extract.rs` document extractor (txt/csv/docx/xlsx/pdf/image via existing Pdfium + OAR OCR backends, no new deps); `ExtractedDoc`/`DocKind`/`Cell`/`Table` with row/cell limits; `lib.rs` exports `extract`; `pipeline.rs` exposes `pdf_backend()`/`ocr_backend()`/`combine_text_with_prefix`.
- **Fixtures:** `gen_ring_fixtures` generates `eval/ring/fixtures/scans/scan_INV-1044.png` (2,879,018 B), `scan_INV-1045.png` (2,880,805 B) + `manifest.json` (deterministic xorshift noise, 1.5deg rotation, 1200px); generator self-verifies via real `extract_document` before exit.
- **Tests:** `extract_tests` 8 passed / 1 ignored (hand-built stored-zip docx/xlsx, PDF text layer, semicolon CSV, max-rows cut); `-- --ignored scan_fixtures` 1 passed (real OCR reads INV-1044/1045 fields, 3.73s).
- **Gate:** workspace fmt/clippy exit 0; `cargo test --workspace` exit 0 (0 failed, 41 suites); npm build exit 0 (1.65s); `ring-eval.ps1 -Scripted` exit 0 (`scripted ... ok`, 2.41s). e2e **15 PASS, 0 FAIL, 1 SKIP** + rehearsal **battery 20/20, 3/3** passed pre-merge; lead runs full post-merge gate on main.
- **Clippy fixes:** collapsed 5 `collapsible_match` sites to if-guards; replaced 2 `vec!`-only-iterated with arrays (generator + tests). No conflicts with the plan; no deviations.
## RING-09 -- Mail packaging and GUI check (fallback: binary missing) -- DONE, READY FOR MERGE
Branch `ring/09-mail-pack-gui` from `main` @ `5203113` (RING-08 merge). `C:\maos-sovereign\mail\mailpit.exe` is absent, so per WORKPACKAGES step 1 fallback: steps 3-4 built and tested with a 1 KB placeholder in temp; steps 2 and 5 skipped; `docs/ASSETS.md` untouched (no version/hash to pin); no `web-gui/src/ring/**` changes (no defects found without the live check); `MAILPIT_ARGS` untouched.
- **Built:** `package-model-pack.ps1 -MailpitBin <path>` stages `mail/mailpit.exe`, adds manifest id `ring.mailpit` (same shape as `runtime.llama_server`) + SHA256SUMS line, prints the two `[ring.mail.demo_server]` lines (`bin = "./mail/mailpit.exe"`, matching CONTRACTS C1). Without the flag the pack is identical to main.
- **Docs:** `docs/INSTALL.md` new section 8 "Ring email (optional)" (`[ring.mail]` demo block, inbox `http://127.0.0.1:8025`, in-memory-only + loopback-only statement).
- **Mock:** `email_summarize` answer-only timeline on prompt containing `summarize` (route/plan, `email_search` + `email_read` steps, content taint `source: email`, token answer, `done completed`, no approval); live smoke on :7741 showed all 11 events in order. `node --check` clean.
- **Pack-diff test:** branch-no-flag vs main-script packs: 13 files each, zero diff; with-flag pack adds exactly `mail\mailpit.exe` + manifest hash `5f70bf18...` (placeholder) + printed config lines. (`-Mode HardLink`, same SourceConfig.)
- **Gate:** fmt/clippy exit 0; `cargo test --workspace -j 2` exit 0 (326 passed, 0 failed, 7 ignored per e2e); npm build exit 0 (1.73s); `ring-eval.ps1 -Scripted` exit 0 (`scripted ... ok`); e2e **15 PASS, 0 FAIL, 1 SKIP**; rehearsal **battery 20/20, 3/3**.
- **Notes:** (1) RING-08 shipped `ring-mail.secret` (canonical per P5/ruling); only the RING-08 spec-text name `ring_smtp.secret` disagrees � doc discrepancy, no code issue. (2) P11 says Mailpit starts "with a database file under `<data_dir>/ring/mail/`" but `MAILPIT_ARGS` carries no storage flag and INSTALL states memory-only; memory-only treated as authoritative. (3) First `cargo test` run failed with pagefile-exhaustion cascade (bogus E0277/E0463); lead freed C: to 21 GB, `-j 2` retry green. (4) `ring-eval.ps1`/`demo-rehearsal.ps1` must run unpiped (piped cargo stderr trips `$ErrorActionPreference='Stop'`); e2e pipes fine.
## RING-13 -- Phase 1 DONE (mock-verified), holding for RING-12 Phase 2
Branch `ring/13-workspace-gui` (7 commits). All 6 spec items built; verified against `web-gui/mock/server.mjs` only. Real-daemon A01 + `demo-rehearsal.ps1` wait for RING-12 on main.
- **Built:** `RingWorkspaceView.tsx` (runs list no-poll + centre + Side with tree/undo/memory/contacts), PlanCard edit mode (remove pending, intent edit, slot edit, Save via editPlan, 409 inline + leaves edit mode, G8 keys), DelegationTree `variant="tree"` (role=tree, arrows/Enter, steps + report), routing (`ring` first in Operations, Alt+1..Alt+0 renumber, `#/ring/<id>`, hidden on 404 via prop + `data-ring` CSS for the sidebar), mock (plan set_slots + 409 step_not_pending, two-level delegation with tokens_used, step-status tracking).
- **Phase 1 gate:** `npm run build` exit 0; `node --check` mock clean; `selfCheckRingReducer()` ok=true (16 events); G9 overlay regression 23/23; workspace CDP smoke 35/35 (layout, start/complete, tree+T3, keyboard F1-F3, undo, contacts/memory CRUD + bad-domain error, plan edit + rev2 API check, 409, direct + list replay, 0 console errors); MOCK_RING=off 4/4 (overlay text, nav hidden).
- **Smoke-found fixes (committed):** workspace submit resets stale cards; tree dedupes snapshot delegation rows by id (daemon lists started+finished, same as mock); new tree nodes default expanded; tree keyboard reads DOM focus; reducer tracks step_titles/step_status so non-plan child steps show; mock undo list includes run journals.
- **Conflict / out-of-list (needs lead eyes):** (1) Item 3 "move it up or down" has NO wire field: C3 POST .../plan defines only remove_steps/set_intent/set_slots, RING-12 does not touch CONTRACTS.md, G3/G8 show no reorder. Shipped without reorder buttons; can add in Phase 2 if a field is defined. (2) `useRingRun.ts` (not in file list) needed 4 lines: attach() subscribes after=0 on finished/interrupted runs, else G4 "selecting a finished run replays" is impossible (no other file can feed events into hook state); overlay active-run path unchanged.
