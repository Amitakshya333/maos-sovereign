# INGEST Status

Owned by INGEST (Tab 2) in `C:\maos-sovereign-wt\ingest` on `dev/ingest`.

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
