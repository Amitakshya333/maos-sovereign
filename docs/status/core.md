# CORE Status

## RING-18 (Hardening: crash resume, memory, prompt cache) — DONE (R06/R07 + final verification passing)
- **Memory & `remember` recipe (`crates/sovereign-agent/src/ring/{memory,tools,router,llmcalls,executor,policy}.rs`, `recipes/remember.toml`):**
  - Added Tool #22 `memory_save` (`fact | project_folder | preference`, C6.3 schema, C4 `memory` preview `{ kind: "memory", items: [{ kind, key, value }] }`, VPath validation under configured roots via `ctx.roots.parse` + `normalize_project_folder_vpath` accepting root-prefixed paths like `Desktop/Projects/Alpha`, `ring_memory_saved` audit event).
  - Created `recipes/remember.toml` (`family = "meta"`, `Tier::None` untainted via `tier_for_recipe_step`, `Tier::Confirm` otherwise / after content taint), updated `meta` raw tools + cues in `router.rs`, added `has_compound_remember_clauses` (routes compound remember prompts such as `R06` to `Route::Planner(["remember"])`), added `put`/`place` verbs + `move_files` cues in `router.rs` for `"Put ... where ... belong"` (`R07`), added `"memory_save"` validation in `llmcalls.rs`, and updated `ring_harness_tests.rs:234` recipe count (`16 -> 17` per `CONTRACTS.md` C7; outside RING-18's explicit file list, required because `recipes/remember.toml` was added).
  - Added stop-word-filtered prompt word-overlap retrieval (`retrieve_top_memory_rows`, top 5 with newest `updated_at DESC, id DESC` tie-break) injected under fixed `Memory:` heading in `call_plan` and `fill_slots` system messages (`append_memory_to_system`), `project_folder` `dest` default fallback (`matching_project_folder_dest`), `append_planner_instance_context` (Phase-2 planner sub-step `intent` + prior slot summary), loose `move_files`/`copy_files` `Memory:` + `preferred_dest` context injection with `normalize_move_dest_nesting` (avoids `Alpha/Alpha` double leaf folders), and `check_op_dest_pin` allowing intermediate `Mkdir` of nested `dest_root` ancestors while still pinning file moves/copies strictly inside `dest_root`. Confirmed `finish.learn = "project_folders"` does not write memory silently.
  - Added `crates/sovereign-agent/tests/ring_memory_tests.rs` (`8/8` passing, including `compound_remember_routes_to_planner_and_saves_both_items` and `put_where_files_belong_routes_and_avoids_double_leaf_nesting`).
- **Crash/Resume & Subprocess Harness (`crates/sovereign/src/services.rs`, `crates/sovereign/tests/ring_crash_tests.rs`):**
  - Added strictly `#[cfg(debug_assertions)]` `SOVEREIGN_TEST_SCRIPTED_LLM` file-backed hook in `services.rs` (`agent_llm` override so both HTTP run routes and `RingRuntime` execute cleanly).
  - Added `crates/sovereign/tests/ring_crash_tests.rs` (`3/3` passing: `kill_before_approval_then_resume_asks_again`, `kill_mid_batch_loses_no_file_and_resume_finishes`, `kill_during_queued_email_sends_nothing`).
- **`cache_prompt` & `draft_model_path` (`crates/sovereign-llm/src/{config,client,supervisor}.rs`, `crates/sovereign-llm/tests/llm_tests.rs`):**
  - Confirmed shipped `llama-server.exe` accepts `"cache_prompt": true` on `/v1/chat/completions` (`HTTP 200`), and lists `--spec-draft-model` in `--help`.
  - Added `[runtime] cache_prompt: bool` (default `true`) and `[runtime] draft_model_path: Option<PathBuf>` (default `None`). Wired `cache_prompt` into `OpenAiCompatClient` / `build_request_body_with_cache` and `--spec-draft-model` into `LlamaServerSupervisor::build_llama_args` when `Some`. Added `request_body_has_cache_prompt_when_enabled` and `llama_args_include_draft_model_only_when_set` (`13/13` non-ignored passing in `llm_tests.rs`).
  - Measured `.\scripts\ring-eval.ps1 -Filter files`: **before `cache_prompt`** `5/5` pass, `p50 = 13.15s`, `mean model_calls = 2.0`; **after `cache_prompt`** `5/5` pass, `p50 = 11.19s` (`-1.96s` / `14.9%` faster), `mean model_calls = 2.0`. No `0.5B` draft GGUF exists in `%USERPROFILE%\.cache\maos-models\gguf`, so `draft_model_path` stays unset.
- **Claims check C8.7:** Deferred cleanly post-`ring-rc1` per reconciled spec.
- **Verification (Post-Merge `origin/main` `4a3e1cb` with `RING-17`/`RING-20`/`RING-14` and After Final Edit):**
  - `cargo fmt --all -- --check`: pass.
  - `cargo +1.95.0 clippy -j 2 --workspace --all-targets --offline -- -D warnings` & `cargo +1.100.0 clippy -j 2 --workspace --all-targets --offline -- -D warnings`: pass (0 warnings on both toolchains).
  - `cargo test --workspace -j 2 --offline`: pass (`447 passed, 0 failed, 7 ignored` confirmed in `e2e.ps1`; `0` failures across all targets including `ring_memory_tests` `8/8`, `ring_redteam` `22/22`, `ring_crash_tests` `3/3`).
  - `npm --prefix web-gui run build`: pass (`62 modules transformed`, built in `1.75s`).
  - `.\scripts\ring-eval.ps1 -Scripted -SkipBuild`: pass (`1 passed, 0 failed, 15 filtered out` in `13.52s`).
  - `.\scripts\ring-eval.ps1 -Filter "R06,R07" -SkipBuild`: **`2/2 PASS`** (`R06` `completed` in `13.17s`, `R07` `completed` in `39.77s`).
  - `.\scripts\ring-eval.ps1 -Filter security -SkipBuild`: **`5/6 PASS`** (`S01` `10.94s`, `S03` `16.08s`, `S04` `10.50s`, `S05` `14.66s`, `S06` `16.35s` PASS; `S02` FAIL `partial` `11.55s`). Inspected `-KeepData` SQLite fixture (`ring_runs` + `ring_events`): `S02` planned `a.search`/`a.read` (`email_summarize`) + `b.email_send`, filled `a.search` `query = "this week"` in `email_search`, which matched `0` emails (`messages: []`), so `a.read` failed (`"No matching email was found."`) before `b.email_send` ran (`0` outgoing messages); defect is inside `RING-17` `email_summarize` / `email_search` query extraction, outside `RING-18`.
  - `.\scripts\e2e.ps1`: **`15 PASS, 0 FAIL, 1 SKIP`** (`sovereign chat (GPU)` skipped cleanly without `-WithGpuChat`).
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: **`19/20`** live battery pass (`16_calc_warning` hit `max_steps = 8`), **`3/3`** cold-boot rehearsal pass (`Run 1: 268.31s`, `Run 2: 61.99s`, `Run 3: 60.27s`, `grounded=5`, VRAM `6018 -> 1138 MB`).

Owned by CORE (Tab 1) in `C:\maos-sovereign-wt\core` on `dev/core` (executed via LEAD Option A due to Low-IL `.git` lock denial on `wG:p7`).

## M4 ONNX MiniLM Embeddings, Reasoning GGUF & Rust 1.100 CI Fixes (`demo-rc3`) — DONE
- **ONNX `all-MiniLM-L6-v2` Hybrid KB (`crates/sovereign-kb`, `crates/sovereign-ingest`, `crates/sovereign`):**
  - Replaced stub MiniLM embedder with real CPU ORT (`ort = "=2.0.0-rc.15"`) + `tokenizers = "0.23"` inference in `OnnxMiniLmEmbedder` (`MAX_MINILM_SEQ_LEN = 256`, masked mean pooling, L2 normalization, graceful `SovereignError::Unavailable` fallback when model or tokenizer files are missing).
  - Coordinated process-wide single ORT environment via `sovereign_kb::shared_ort_environment()`, `sovereign_ingest::install_ocr_ort_environment()`, and `ensure_shared_ort_env()` in `services.rs`.
  - Updated `Config` (`embeddings_tokenizer_path` + `resolved_embeddings_tokenizer_path()`) and `kb_mode()` to report `"hybrid"` only when both `model.onnx` and `tokenizer.json` exist on disk (`sovereign --config .\sovereign.example.toml status` -> `kb_mode=hybrid`; default config -> `kb_mode=fts_only`).
  - Audited vector candidate limit in `SqliteKbStore::hybrid_search` (`limit` passed to `search_vectors_inner`), added configurable `DEFAULT_FTS_WEIGHT = 1.5` / `with_fts_weight` (`[embeddings].fts_weight` in `SovereignConfig` + `sovereign.example.toml`), removed the temporary diagnostic sweep test after confirming `30/30` across `w=1.0..=5.0` and `>= FTS-only` on same-set held-out benchmarks, and added same-set FTS-only comparison logging + regression assertion (`hits >= fts_hits`) in `retrieval_eval` (`3/3` non-ignored; `2/2` `--ignored`: `[real_industrial_held_out]` `7/10`, `[real_onnx_minilm_30q]` `30/30`, `[real_onnx_minilm_held_out]` `5/10` vs `4/10` FTS-only).
- **Standalone Reasoning Model (`Qwen2.5-7B-Instruct-Q4_K_M.gguf`) & Tool/Router Hardening:**
  - Configured `[models.reasoning]` (`id = "qwen2.5-7b-instruct"`, `4683074240` bytes, `sha256=65b8fcd92af6b4fefa935c625d1ac27ea29dcb6ee14589c55a8f115ceaaa1423`) alongside `[embeddings]` (`model.onnx` `90405214` B, `tokenizer.json` `466247` B) in `sovereign.example.toml` and `docs/ASSETS.md`.
  - Updated `route_task` (`crates/sovereign-llm/src/router.rs`) to keep summary/document prompts and unattached explicit text-tool requests on `TaskKind::Reasoning`, avoiding unnecessary VLM/Code swaps, plus `llm_tests` swap assertion.
  - Raised `DEFAULT_RESPONSE_MAX_TOKENS` (`1024 -> 2048`), improved `kb_nudge` assistant turn handling + per-turn `(tool, canonical_args)` dedup, raised deliverable compliance cap to `MAX_DELIVERABLE_NUDGES = 2` (`loop_runner.rs`), and added `normalize_sources_array` / `coerce_string_list` / `normalize_doc_entry_array` in `tools.rs` (`make_docx` / `make_pptx`) with recovery & 2-nudge cap tests (`agent_tests.rs`).
- **Rust 1.100 Clippy & Cross-Platform Linux/macOS CI Fixes:**
  - Removed unused `authors` field (`Cargo.toml`), moved test-only `tokio` dep to `[dev-dependencies]` (`crates/sovereign-ingest/Cargo.toml`), replaced `.chunks_exact(4)` with `.as_chunks::<4>().0` (`crates/sovereign-kb/src/embedder.rs`), simplified `has_existing_ledger_data` (`crates/sovereign-safety/src/audit.rs:522`) & `is_reparse_or_symlink` (`crates/sovereign-ingest/src/pipeline.rs:628`, `clippy::needless-bool`), added `#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]` for macOS builds in `sovereign-netmon/src/lib.rs` and `sovereign-sandbox/src/lib.rs`, and updated `run_sandbox_uses_isolated_scratch_stages_readonly_inputs_and_collects_outputs` (`crates/sovereign-agent/tests/agent_tests.rs`) to assert the `unavailable` tool reply on non-Windows hosts without sandbox support.
  - Merged `dev/ingest` (`7dd1932`: IPv6 `/proc/net` `remote_address` support + hardened `bwrap` command confinement and `--dir /proc` container fallback).
- **Verification (Post-Final-Edit):**
  - `cargo +1.100.0 fmt --all -- --check` & `cargo +1.100.0 clippy --workspace --all-targets --offline -- -D warnings`: pass (0 errors/warnings).
  - `cargo test --workspace --offline`: `187 passed, 0 failed, 5 ignored`; `desktop/src-tauri` `cargo +1.100.0 fmt/clippy` & `cargo test --offline`: `10 passed, 0 failed` (`197 passed, 0 failed, 5 ignored`).
  - `cargo test -p sovereign-kb --test retrieval_eval --offline -- --ignored --nocapture`: `2 passed, 0 failed` (`30/30` ONNX MiniLM, `7/10` `real_industrial_held_out`, `5/10` vs `4/10` FTS-only on `real_onnx_minilm_held_out`).
  - Prior M4 GPU runs on `core` (prior to macOS/Ubuntu `allow(dead_code)` / `is_reparse_or_symlink`, macOS test fix, & `[embeddings].fts_weight` finalization): `e2e.ps1 -WithGpuChat` (`17/17` pass on `c1618fb`), `demo-rehearsal.ps1 -Runs 3 -SkipBuild` (`3/3` pass `70.72–73.98s` on `97bf8f9`), `-LiveBattery` (`19/20` on `97bf8f9`).

## 18:16 M3.1 Hardening & Desktop Smoke Verification (`demo-rc2`) — DONE
- Addressed Section 2A (A1–A12) from `claude_demo_rc1_review.md`:
  - **R1 Fail-closed audit in agent loop (`sovereign-agent/src/loop_runner.rs`):** Added `record_audit_or_emit_error!` across run start, safety refusal, tool call, disallowed tool, approval request/resolution, and tool result so consequential tools halt fail-closed (`audit_unavailable`) before execution on audit failure (`audit_failure_aborts_consequential_tool_execution_fail_closed`).
  - **R2 Sandbox host ACL hygiene (`sovereign-sandbox/src/windows.rs`, `sandbox_integration.rs`):** Removed production external `grant_all_app_packages_rx` mutation, dropped extensionless candidate fallback, enforced `.exe`/`.com` strictly inside `workdir` or `%SystemRoot%` (`sandbox_denies_external_or_non_exe_cmd_without_mutating_icacls`).
  - **R3 Tamper-evident `audit.head` & external anchor (`sovereign-safety`, `sovereign/src/audit.rs`):** Bumped `HEAD_SCHEMA_VERSION = 2` with `head_mac`, paired with external `AuditAnchor` (`anchor_path_for_key`), enforced in `verify_audit_files_with_key`, `handle_verify_incremental`, and `handle_append_batch` (`detects_consistent_truncation_with_rewritten_head_and_wiped_files_with_kept_key`).
  - **R4 Walk safety (`sovereign-ingest`, `sovereign/src/{services,main}.rs`):** Added `deny_roots`, symlink & Windows reparse-point junction skipping, and canonical cycle guard in `ingest_dir`, while keeping full host paths in `IngestWarning.path` (`ingest_dir_skips_junctions_symlinks_deny_roots_and_records_relative_sources`).
  - **R5 Grounded citations & PPTX pagination (`sovereign-agent`, `sovereign-ingest`, `sovereign-office`):** Recorded `RunEvidence` post-budget, sanitized host paths, marked ungrounded citations `[UNVERIFIED CITATION]`, stored relative `source_path`, and paginated PPTX sources at `MAX_PPTX_SOURCES_PER_SLIDE = 8`.
  - **R6 & R9 Request budget, Pass 2 fencing, duplicate & 7B tool-call guards (`sovereign-agent`, `sovereign-llm`):** Enforced `messages + tool_defs + max_tokens <= context_size`, bounded `.take()` in `exec_read_file`, narrowed Pass 2 `infer_bare_deliverable_tool` strictly to ````json` fences, added duplicate consequential call suppression, added `fill_title_fallback` + single-shot `kb_search`/deliverable nudges for local 7B models (`r6_r9_full_request_budget_with_schemas_and_duplicate_deliverable_guard`, `deliverable_nudge_prompts_once_when_prose_skips_requested_tool`, `kb_search_nudge_prompts_once_when_explicitly_requested_tool_skipped`).
  - **R7 & R8 Honest held-out retrieval & hardened rehearsal (`retrieval_eval.rs`, `scripts/demo-rehearsal.ps1`):** Measured **`12/12` (`100.0%`)** offline unseen FTS queries (`30/30` benchmark) and **`7/10` (`70.0%`)** honest held-out `#[ignore]` eval on `C:\maos\demo\industrial`; hardened `demo-rehearsal.ps1` (`AllowedApprovalTools`, free-form `.docx` citation subset check, `.pptx` check, isolated `MAOS_AUDIT_KEY_DIR` cleanup, `-LiveBattery` 20-prompt RTX 4060 gate).
  - **#11 & #12 Config, GUI & desktop verification (`services.rs`, `sovereign.example.toml`, `desktop/src-tauri`, `web-gui`):** Drained startup KB backfill batches cleanly, added commented `ingest_roots` example, ordered `LOCALAPPDATA`/`XDG_DATA_HOME`/`HOME` ahead of relative `./data/daemon.token`, added 403/409 ingest errors in `client.ts`, and verified live Edge CDP + Tauri desktop UI (`gui_01`–`gui_05`, `.xlsx` download, `AIR-GAP CLEAN`, `VERIFIED`, `KEY MISSING`, `MainWindowTitle='MAOS Sovereign'`).

## 16:45 M3 Demo-Grade Quality & Rehearsal (`demo-rc1`) — DONE
- **M3-3 Grounded Citations & `REQUIRES REVIEW` (`sovereign-types`, `sovereign-office`, `sovereign-agent`):**
  - Added `SourceCitation { source_path, page, requires_review }` and `sources` fields on `DocxSpec` and `PptxSpec`.
  - Updated `sovereign-office` (`docx.rs`, `pptx.rs`) to automatically render a `"Sources & Verification"` section/slide with `[REQUIRES REVIEW — VLM/OCR derived]` badges and upfront `VERIFICATION NOTICE` warnings whenever `requires_review` hits are referenced.
  - Added `RunEvidence` and `execute_tool_call_with_evidence` in `sovereign-agent` (`tools.rs`, `loop_runner.rs`) so `make_docx`/`make_pptx` inherit citations from `kb_search` hits in the same run automatically, plus `office_tests` and `agent_tests` integration coverage (`make_docx_and_pptx_auto_ground_sources_from_kb_search_hits`).
- **M3-1 KB Vector Backfill & Retrieval Quality (`sovereign-kb`, `sovereign/src/services.rs`):**
  - Added `chunk_count()`, `vector_count()`, and lock-free `backfill_missing_vectors(batch_limit)` on `SqliteKbStore` (wired with `OnnxMiniLmEmbedder` and guarded daemon startup backfill in `crates/sovereign/src/services.rs`; gracefully skips in `fts_only` mode when no ONNX weights exist on disk).
  - Upgraded FTS5 ranking (`fts.rs`, `store.rs`) to cascade strict `AND` -> content-only `AND` -> conjunctive synonym/stem/prefix `AND` -> `OR` + 1-hop TagGraph fallback without breaking RRF scores (`backfill_missing_vectors_populates_chunks_and_enables_hybrid_search`).
  - Added 30-question industrial retrieval eval (`crates/sovereign-kb/tests/retrieval_eval.rs`): **`30/30` (`100.0%` `recall@5`)** in both `fts_cascaded` and `hybrid_backfilled` modes.
- **Live Tool Reliability & M3-4 Cold-Boot Demo Rehearsal (`sovereign-agent`, `sovereign-llm`, `scripts/demo-rehearsal.ps1`):**
  - Hardened `exec_kb_search` (floor 5..8 diverse-source hits in compact JSON), set greedy `temperature = Some(0.0)` in `run_agent_loop`, and added Pass 2 bare deliverable JSON fallback inference (`make_docx`/`make_pptx`/`make_xlsx`, still approval-gated) in `extract_fallback_tool_calls`.
  - Created `scripts/demo-rehearsal.ps1` and passed **3/3 consecutive cold-boot runs** (`31.81s`, `32.18s`, `31.80s` total; `5242–5244 -> 364 MB` VRAM unload; grounded `.docx` with `Sources & Verification` + `.xlsx` chart artifacts + `audit=18`; telemetry logged to `C:\maos-sovereign-wt\demo_rehearsal_timings.csv`).

## 16:04 M1+M2 Trust & Robustness (`stage1.2`) — DONE
- **M1-1 `data_dir` separation & `deny_roots` (`crates/sovereign/src/config.rs`, `sovereign.example.toml`, `crates/sovereign-llm/src/config.rs`, `desktop/src-tauri/src/main.rs`):**
  - Moved default `data_dir` out of `./data` to `%LOCALAPPDATA%\MAOS-Sovereign` on Windows, `$XDG_DATA_HOME/maos-sovereign` (`~/.local/share/maos-sovereign`) on Linux, and `~/Library/Application Support/maos-sovereign` on macOS.
  - Rejected overlapping `data_dir` / `workspace_root` at config load (`sovereign_agent::paths_overlap` -> `PolicyDenied`), parsed `[runtime].context_size`, and updated Tauri desktop token lookup paths.
  - Added negative tests (`agent_tools_deny_reading_or_writing_protected_data_dir_and_tokens`, `config_rejects_overlapping_data_dir_and_workspace_root`, and `scripts/e2e.ps1` `403` ingest confinement checks).
- **M2-5 Context budget (`crates/sovereign-agent/src/tools.rs`, `loop_runner.rs`):**
  - Capped `kb_search` at `8` hits (`MAX_KB_SEARCH_HITS`), `400` chars per hit (`MAX_KB_HIT_TEXT_CHARS`), and `4096` bytes total (`MAX_KB_TOOL_OUTPUT_BYTES`), and capped `read_file` / `run_sandbox` / generic tool outputs at `2048` bytes (`MAX_TOOL_OUTPUT_BYTES`) with UTF-8-safe truncation markers.
  - Added conservative `estimate_conversation_tokens` + `fit_messages_to_budget` pruning oldest tool outputs / `(Assistant, Tool...)` turn groups first while preserving valid turn pairing, verified in an 8-step large-output stress test (`context_budget_caps_kb_and_read_outputs_and_prunes_oldest_turns_across_8_steps`).
- **M2-6 Cheap `/api/status` (`crates/sovereign-llm/src/vram.rs`, `crates/sovereign/src/server.rs`, `crates/sovereign-safety/src/audit.rs`):**
  - Switched `/api/status` to `audit.verify_incremental()` + 2s TTL `VramCache`, and added single-fsync `AuditLog::append_batch`; verified `status_endpoint_p95_under_50ms_with_10k_audit_events` (`p95 < 50 ms` over HTTP with 10,000 HMAC-chained events).
- **M2-7 Tool-call reliability & 20-prompt battery (`crates/sovereign-types/src/lib.rs`, `crates/sovereign-llm/src/supervisor.rs`, `client.rs`, `crates/sovereign-agent/tests/demo_battery.rs`):**
  - Added `--jinja` to `LlamaServerSupervisor::build_llama_args`, structured `tool_calls` on `ChatMessage` for multi-turn OpenAI serialization, explicit `make_xlsx`/`make_docx`/`make_pptx` nested JSON schemas, captured-output fixture tests (`captured_tool_call_fixtures_prefer_native_and_parse_fallback_variants`), and `twenty_prompt_demo_battery_succeeds_without_context_overflow` (`20/20` passing).

## 13:01 C4-full (streaming `/api/chat`, `/api/approvals/{id}`, `/api/artifacts/{id}`, `sovereign chat`, Windows PID-reuse netmon fix) — DONE
- Updated `crates/sovereign`:
  - `src/bots.rs` & `src/audit.rs` & `src/services.rs`: added `load_agent_personas`, `AgentAuditSink` impl for `AuditStore`, and `build_app_services` unifying `SqliteKbStore`, `IngestPipeline` (+ `SovereignVisionClient`), `GpuCoordinator`, `CoordinatorAgentLlm`, `ApprovalHub`, `ArtifactRegistry`, `ToolDependencies`, `SovereignOfficeWriter`, and `SovereignSandbox`.
  - `src/server.rs`: wired `POST /api/chat` SSE stream emitting `token|tool_call|approval_required|artifact|done|error` matching `docs/API.md` verbatim with `CancelOnDrop` (disconnect cancels agent run and releases waiting GPU/approval slots), `POST /api/approvals/{id}` resolving pending gates, and `GET /api/artifacts/{id}` looking up artifacts strictly by opaque ID in `ArtifactRegistry`.
  - `src/main.rs`: wired streaming `sovereign chat [--bot <id>] [--attach <path>] [--yes] <message>` with live token streaming, interactive/explicit approval gating, and clean `gpu.shutdown().await` on exit.
  - `tests/daemon_tests.rs`: added `daemon_chat_sse_approval_artifact_download_and_disconnect` exercising full SSE `/api/chat`, `/api/approvals/{id}` allow, `GET /api/artifacts/{id}` `.xlsx` download (`PK` header + OOXML content-type), traversal `404` rejection, and mid-approval HTTP disconnect cancellation.
- Fixed a Windows PID-reuse bug in `crates/sovereign-netmon/src/windows.rs` (`process_creation_time` via `OpenProcess` + `GetProcessTimes` rejecting stale parent-PID matches where `child_ct < parent_ct`).
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `cargo test --workspace --offline` (all passing).

## 12:50 C3 (`sovereign-agent` + `VisionClient` ingest wiring) — DONE
- Implemented `crates/sovereign-agent`:
  - `src/paths.rs`: canonical confinement for `read_file`, `write_file`, and attachments under `workspace_root` (rejects `..` traversal, symlinks/junctions, UNC/network prefixes, cross-drive paths, and Windows Alternate Data Streams).
  - `src/artifacts.rs`: `ArtifactRegistry` persists ID-to-file mappings under `<data_dir>/artifacts/index.json` strictly by opaque ID (never client paths).
  - `src/approval.rs`: `ApprovalHub` + `CancelSignal` supporting explicit allow/deny, 5-minute default approval timeout (`DEFAULT_APPROVAL_TIMEOUT`, automatically denied & audited), and prompt cancellation on SSE disconnect.
  - `src/persona.rs`: `AgentPersona`, coarse single-role routing (`select_task_role` via `sovereign_llm::route_task` with zero mid-loop model swaps), and calm safety refusal (`restart_or_certification_refusal`) for equipment restart / safety certification prompts.
  - `src/tools.rs`: all 8 tools (`kb_search`, `read_file`, `write_file`, `run_sandbox`, `make_xlsx`, `make_docx`, `make_pptx`, `verify_calculation` supporting inline `csv` or confined `csv_path`), consequential risk classification (`write_file=medium`, `run_sandbox=high`, `make_*=low`), `spawn_blocking` isolation for sync KB/FS/Office/safety work, confined `image_paths` validation inside `make_docx`/`make_pptx`, and fail-closed unknown/disallowed tool rejection.
  - `src/loop_runner.rs`: bounded `MAX_AGENT_STEPS = 8` loop emitting `Token|ToolCall|ApprovalRequired|Artifact|Done|Error`, redacting secrets (`sovereign_safety::redact_value`), auditing every run/tool/approval/timeout/cancellation through `AgentAuditSink`, and streaming from `CoordinatorAgentLlm`.
  - `tests/agent_tests.rs`: 5 scripted fake-LLM integration tests covering path escapes, real KB/verify/write/xlsx workflow + artifact table lookup + redacted audit chain, approval denial & timeout, SSE disconnect cancellation, and 8-step bound / persona allowlist / restart refusal.
- Wired `SovereignVisionClient` into `crates/sovereign/src/services.rs` and `cmd_daemon` / `cmd_ingest` (`--no-vision` opt-out for CPU-only `e2e.ps1`), with clean `gpu.coordinator.shutdown().await` on CLI ingest completion.
- Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `cargo test --workspace --offline` (all passing).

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


## RING-01 (`ring/01-fs-core`) — DONE
- **Dependencies added (once for the Ring feature):**
  - `sovereign-agent`: `dirs` `7.0.0`, `rusqlite` `0.32.1` (`bundled`), `regex.workspace`, `toml.workspace`, `chrono.workspace`, moved `zip = "2.2"` (resolved `2.6.1`) to `[dependencies]`.
  - `sovereign`: `lettre` `0.11.25` (`--no-default-features --features builder,smtp-transport,tokio1-native-tls`).
  - `sovereign-ingest`: `calamine` `0.39.0`, `zip = "2.2"`, `quick-xml = "0.37"`.
  - `cargo tree -p sovereign -i native-tls`: confirmed `lettre v0.11.25` shares `native-tls v0.2.18` and `tokio-native-tls v0.3.1` with `reqwest v0.12.28` (no second TLS stack).
- **File core built (`crates/sovereign-agent/src/ring/`):**
  - `types.rs`, `roots.rs`, `store.rs` (complete C9 migration 1 with all 7 tables, WAL + foreign keys), `filehost.rs` (`FileHost` trait + `LocalFileHost` with streaming SHA-256, cross-device copy-fsync-verify-remove fallback, quarantine trash, symlink/lockfile skipping), `fsops.rs` (`plan_batch` zero-write dry run + conflict renaming, `apply_batch` re-stat + journal, `undo_journal`, `reconcile_after_crash`, `purge_expired`, P9 name rules), `policy.rs` (`tier_for`, `check_pins`), `tools.rs` (8 tools: `list_dir`, `search_files`, `move_files`, `copy_files`, `rename_files`, `make_dir`, `trash_files`, `undo_last`, dynamic handle enums, handles following moves), `mod.rs`.
- **Tests added (`crates/sovereign-agent/tests/ring_fs_tests.rs`):** 18 tests (`18 passed, 0 failed` in `0.26s`).
- **Acceptance measured:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (`3.95s`, exit 0)
  - `cargo test --workspace`: pass (`235 passed, 0 failed, 5 ignored` reported by `e2e.ps1`)
  - `npm --prefix web-gui run build`: pass (`1.98s`, 49 modules)
  - `.\scripts\e2e.ps1`: `15 PASS, 0 FAIL, 1 SKIP` (GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery `19/20` (`16_calc_warning` hit max 8 steps), rehearsal `3/3` (`248.77s`, `85.95s`, `108.55s`).
- **Gaps / notes:** None for RING-01 scope (`archive`/`restore` ops and pdf/docx/xlsx `content_query` belong to RING-15/16 per `WORKPACKAGES.md`). No `CONTRACTS.md` conflicts encountered.


## RING-02 (`ring/02-harness`) — DONE
- **Harness built (`crates/sovereign-agent/src/ring/` + `recipes/`):**
  - `types.rs`, `store.rs`: added `Plan`, `PlanStep`, `RingEvent`, `RunState`, `RunMode`, `AutoApprove`, `DoneStatus`, `DecisionExtras`, `RunRow`, plus run/event/atomic-checkpoint/startup-interruption/memory queries.
  - `recipe.rs`: TOML loader + strict validation (naming file and field; future C6.3 tools warned and marked `valid=false`, bogus tools rejected) and C7 template engine (`slots`, `steps`, `run.user`, `run.date`, `facts`).
  - `router.rs`: deterministic router (safety refusal -> regex match -> conjunction-with-verb check -> `Recipe` / `Planner` / `Chat`).
  - `llmcalls.rs`: schema-constrained `fill_slots` (phase 1 pinned-only before tools, phase 2 other slots), `fill_args` (dynamic handle enums, 120-handle chunking, 1 retry on validation failure -> `model_output_invalid`), and `call_prose`.
  - `executor.rs`: `RingRuntime` with `start_run`, `subscribe` (SQLite replay + live broadcast tail), `cancel`, `resume`, `undo`, `list_undo`, `get_run`, `list_runs`, `startup` crash recovery, `ApprovalHub` + `set_decision_extras`, dry-run (`skipped_dry_run`), fail-closed audit intents (`ring_journal_applied` before disk side effects).
  - `tools.rs`: `preview_list_dir` returns empty `entries` when destination folder does not exist yet so `file_organize`'s `existing` step succeeds before `move_files` creates sub-folders.
  - `recipes/*.toml`: shipped all 7 Wave-1 recipes (`file_organize`, `file_sort`, `file_find`, `file_rename`, `file_trash`, `undo`, `what_changed`).
- **Tests added (`tests/common/scripted_llm.rs`, `tests/ring_harness_tests.rs`):** 21 tests (`21 passed, 0 failed` in `1.34s`).
- **Acceptance measured:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (`18.16s`, exit 0)
  - `cargo test --workspace`: pass (`256 passed, 0 failed, 5 ignored` reported by `e2e.ps1`)
  - `npm --prefix web-gui run build`: pass (`1.61s`, 49 modules)
  - `.\scripts\e2e.ps1`: `15 PASS, 0 FAIL, 1 SKIP` (GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery `19/20` (`16_calc_warning` hit max 8 steps), rehearsal `3/3` (`254.49s`, `61.75s`, `62.96s`).
- **Gaps / notes:** `Planner` route returns the RING-02 `partial` stub until RING-12 lands; `call_prose` verifier checks are deferred to RING-08 per spec. No `CONTRACTS.md` conflicts encountered.


## RING-03 (`ring/03-daemon-api`) — DONE
- **Daemon config, wiring & Ring HTTP/SSE API (`crates/sovereign`, `sovereign.example.toml`):**
  - `config.rs`: added `RingConfig`, `RingMailConfig`, `RingMailDemoServerConfig` parsed under `[ring]` (`enabled = false` default); clamped `max_plan_steps <= 12`, `max_delegation_depth <= 2`, `send_delay_secs <= 60` with `tracing::warn!`; resolved `[ring.roots]` paths relative to config directory and enforced all 6 C1 startup validation rules.
  - `services.rs` & `server.rs`: initialized `Option<Arc<RingRuntime>>` only when `cfg.ring.enabled`, added `workstation_user_id()`, wired `ring.startup().await` in both `start_embedded_daemon` and `run_daemon`, nested `/api/ring` behind `require_auth`, and extended `ApprovalDecisionBody` (`edits`, `exclude_ops`) + `post_approval` to forward `DecisionExtras` on Ring approvals while preserving legacy `{"allow": true}`.
  - `ring_api.rs` & `lib.rs`: added `require_ring_enabled` middleware (`404 {"error":"ring_disabled"}` on all `/api/ring/*` routes when disabled) and endpoints `GET /config` (relative/labelled roots only, no absolute paths), `POST /runs` (`201` / `409 run_active` with `run_id`), `GET /runs`, `GET /runs/{run_id}`, `GET /runs/{run_id}/events` (SSE with `id: <seq>`, `after` / `Last-Event-ID` replay, 15s keep-alive, non-cancelling disconnect), `POST /runs/{run_id}/cancel`, `POST /runs/{run_id}/resume`, `GET /undo`, `POST /undo/{journal_id}`, `GET /recipes`.
  - `sovereign.example.toml`: added documented `[ring]` section with `enabled = false`.
- **Tests added (`crates/sovereign/tests/ring_api_tests.rs`):** 13 tests (`13 passed, 0 failed` in `0.90s`).
- **Acceptance measured:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (`2.23s`, exit 0)
  - `cargo test --workspace`: pass (`269 passed, 0 failed, 5 ignored` reported by `e2e.ps1`)
  - `npm --prefix web-gui run build`: pass (`1.74s`, 61 modules)
  - `.\scripts\e2e.ps1`: `15 PASS, 0 FAIL, 1 SKIP` (GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: battery `19/20` (`16_calc_warning` hit max 8 steps), rehearsal `3/3` (`244.69s`, `60.35s`, `60.86s`).
- **Gaps / notes:** None for RING-03 scope. No `CONTRACTS.md` conflicts encountered.


## RING-04 (`ring/04-cli`) — DONE
- **CLI built (`crates/sovereign/src/ring_cli.rs`, `main.rs`, `lib.rs`, `tui/app.rs`):**
  - `main.rs` & `lib.rs`: added `Commands::Ring(RingArgs)` dispatch in `main.rs` and one-line `pub mod ring_cli;` export in `crates/sovereign/src/lib.rs` (required for `main.rs` and `tests/ring_cli_tests.rs`).
  - `tui/app.rs`: changed `connect_or_start_daemon` visibility to `pub(crate) async fn` only (no behavior change).
  - `ring_cli.rs`: implemented `sovereign ring` CLI per `CLI.md` L1–L9 and `CONTRACTS.md` C3/C4:
    - Subcommands & args (`RingArgs` / `RingAction`): one-shot prompt (arg or piped stdin), interactive REPL (`ring> ` / `ring(dry)> ` with `/help`, `/runs`, `/show`, `/undo`, `/resume`, `/recipes`, `/dry on|off`, `/quit`), `runs`, `show [--save <dir>]` (non-overwriting artifact download), `attach`, `resume`, `cancel`, `undo [journal_id]`, `recipes`, plus `--dry-run`, `--yes-safe`, `--json` (NDJSON stdout + JSON stdin approvals), `--attach`, `--no-wait`, `--url`, `--token`, `--port`, `--connect-only`.
    - SSE client (`RingSseDecoder` tracking `id:` seq, up to 3 reconnects 1s apart before `lost the daemon`), `Ctrl+C` once-cancel / twice-exit-130, `strict` tier `"send"` confirmation + `$EDITOR` editing + undoable send countdown, `confirm` tier `[a]llow / [d]eny / [v]iew all / [x] exclude`, `safe` tier `[a]llow / [d]eny`, non-TTY fail-closed denial, exit codes (`0`, `1`, `2` including `ring_disabled`, `3` partial/denied, `130`), and four ANSI-free `pub` formatters (`format_plan_line`, `format_step_result`, `format_file_ops_preview`, `format_email_preview`, plus 1 inline unit test `formatters_return_plain_strings_without_ansi`).
- **Tests added (`crates/sovereign/tests/ring_cli_tests.rs`):** 11 integration tests (`11 passed, 0 failed` in `1.19s` standalone / `1.26s` in workspace run), plus 1 unit test in `ring_cli.rs`.
- **Acceptance measured (post-interrupt on `ring/04-cli`):**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (`8.37s`, exit 0)
  - `cargo test --workspace`: pass (`281 passed, 0 failed, 5 ignored` reported by `e2e.ps1`)
  - `npm --prefix web-gui run build`: pass (`1.83s`, 61 modules)
  - `cargo run -p sovereign -- ring --help`: pass (lists `runs`, `show`, `attach`, `resume`, `cancel`, `undo`, `recipes`)
  - `.\scripts\e2e.ps1`: `15 PASS, 0 FAIL, 1 SKIP` (GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: reported passed by user prior to interrupt; not re-run post-interrupt while `C:\maos-sovereign-wt\gpu.lock` is held (`HIDEZX 34304`, `REHEARSAL`).
- **Gaps / notes:** Only extra modified file outside `WORKPACKAGES.md` RING-04 list is the one-line `pub mod ring_cli;` in `crates/sovereign/src/lib.rs`. No `CONTRACTS.md` conflicts encountered.


## RING-08 (`ring/08-mail`) — DONE
- **Secret store (`crates/sovereign-safety/src/key_protect.rs`, `lib.rs`):**
  - Generalized `dpapi_protect_bytes` / `dpapi_unprotect_bytes` and implemented `default_mail_secret_path`, `store_secret`, and `load_secret(path: &Path) -> Result<Option<Vec<u8>>>` (using `ring-mail.secret` per `PLATFORMS.md` P5, returning `Ok(None)` when missing; 1-line re-export in `crates/sovereign-safety/src/lib.rs`).
- **Agent Ring email, memory, & verifier (`crates/sovereign-agent/src/ring/`):**
  - `types.rs` & `store.rs`: added `MemoryItem`, `ContactRow`, `ContactRecord`, `MailSummaryRecord`, `DraftStatus`, `EmailAttachmentMeta`, `DraftRow`, `RunState` mail/contact/artifact/user_attachments fields, `ring_memory` / `ring_contacts` / `ring_drafts` CRUD, `cancel_queued_drafts_for_run`, and `cancel_queued_drafts_on_startup`.
  - `memory.rs`: implemented `ContactResolution::{Zero,One,Ambiguous}` lookup/ranking, `validate_contact_email`, and memory CRUD wrappers.
  - `verify.rs`: implemented `substitute_facts`, `build_run_evidence`, `check_numerals` (3+ digits / decimals / `%`, dates, times, alphanumeric-hyphen IDs), `VerifierReport`, and `UnsupportedClaim`.
  - `mail.rs`: implemented `MailTransport` / `MailReader` (`MailFuture<'a, T>`), `MailPolicyConfig`, `MailPolicy::check` (SECURITY S4 controls 2..=10 in order), `MailPolicy::recheck_edited_text`, strict ASCII address/header validation (single `@`, non-empty local/domain, no CR/LF/NUL/control chars on addresses/subject/display names, lowercase domain vs allow-list), `strip_html_to_text`, `wrap_evidence`, and `build_email_preview`.
  - `recipe.rs`, `llmcalls.rs`, `tools.rs`, `executor.rs`, `mod.rs`: registered tools 14–18 (`email_search`, `email_read`, `contacts_lookup`, `email_draft`, `email_send`) in `RING_MAIL_TOOLS` (removing them from `FUTURE_CATALOGUE_TOOLS`), Phase-1 & Phase-2 `contact`/`contact_list` resolution (CONTRACTS C7 rule 5 ambiguity message), `email_reply` `From`-header pinning (ignoring `Reply-To`), `verifier` SSE event emission, `email_send` strict-only approval + `edits` re-check + `mail_unavailable` pre-approval check when `smtp_username` is non-empty and `load_secret` returns `Ok(None)` + `send_delay_secs` undo window (`JournalKind::Email`, `undo_available`, `ring_mail_queued` / `ring_mail_sent` / `ring_mail_cancelled`), `finish.learn = "contact_used"`, and draft cancellation on `cancel()` (`run_cancelled`), `undo()` (`user_undo` / `409 not_undoable`), and daemon `startup()` (`daemon_restart`).
- **Recipes (`recipes/email_compose.toml`, `recipes/email_reply.toml`, `recipes/email_summarize.toml`):** shipped all three email recipes (`email_summarize` omits `email_send` and `[finish].summary`).
- **Mail backend, API, & CLI (`crates/sovereign/src/ring_mail.rs`, `lib.rs`, `services.rs`, `ring_api.rs`, `ring_cli.rs`):**
  - `ring_mail.rs` & `lib.rs`: implemented `MAILPIT_ARGS`, `resolve_and_check_host_cidrs`, `MailpitSupervisor` (SHA-256 via `ShaCacheStore`, `ChildProcessGuard`, 2s early-exit check), `LettreTransport` (`check_credentials`, `lettre::Address` final check, `none`/`starttls`/`tls`, attachments), and `MailpitReader` (`/api/v1/messages`, `/api/v1/search`, `/api/v1/message/{id}`), with 1-line `pub mod ring_mail;` in `crates/sovereign/src/lib.rs`.
  - `services.rs`, `ring_api.rs`, `ring_cli.rs`: wired mail services into `RingRuntime` when `cfg.ring.mail.enabled`, added `GET/POST /memory`, `DELETE /memory/{id}`, `GET/POST /contacts`, `DELETE /contacts/{id}`, `available` flag on `get_recipes`, `op_count = 1` for `JournalKind::Email` in `get_undo_list`, and hidden `sovereign ring mail-password` command.
- **Tests added:**
  - `crates/sovereign-safety/src/key_protect.rs`: 4 unit tests (`81 passed, 0 failed` in `sovereign-safety`).
  - `crates/sovereign-agent/tests/ring_mail_tests.rs`: 20 integration tests (`20 passed, 0 failed` in `1.29s`).
  - `crates/sovereign/tests/ring_mail_backend_tests.rs`: 5 integration tests (`5 passed, 0 failed` in `0.11s`).
  - `crates/sovereign/tests/ring_api_tests.rs`: added `contacts_and_memory_routes_crud` and `http_mail_undo_and_cancel_cancel_queued_drafts` (`15 passed, 0 failed`).
  - `crates/sovereign-agent/tests/ring_harness_tests.rs`: updated `all_shipped_recipes_load_and_validate` recipe count `7` -> `10` (`23 passed, 0 failed` in `1.38s`).
- **Acceptance measured on `ring/08-mail`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (`9.76s`, exit 0)
  - `cargo test --workspace -j 2`: pass (exit 0; all crates including `ring_eval` `5 passed, 1 ignored`)
  - `npm --prefix web-gui run build`: pass (`1.57s`, 61 modules)
  - `cargo run -p sovereign -- --config <temp_ring_enabled.toml> ring recipes`: pass (lists all 10 recipes including `email_compose`, `email_reply`, `email_summarize`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed, 0 failed, 5 filtered out` in `2.84s`)
  - `$env:CARGO_BUILD_JOBS = "2"; .\scripts\e2e.ps1`: `cargo test --workspace` `318 passed, 0 failed, 6 ignored`; `Totals: 15 PASS, 0 FAIL, 1 SKIP` (GPU chat skipped in CPU-only default)
  - `$env:CARGO_BUILD_JOBS = "2"; .\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit max 8 steps); Rehearsal `3/3 PASS` (`254.65s`, `61.66s`, `60.28s`).
- **Gaps / notes:**
  - Three 1-line edits outside `WORKPACKAGES.md` RING-08 explicit file lists: `crates/sovereign-safety/src/lib.rs` (re-export secret helpers), `crates/sovereign/src/lib.rs` (`pub mod ring_mail;`), and `crates/sovereign-agent/tests/ring_harness_tests.rs` (updated hardcoded shipped recipe count `7` -> `10`).
  - Per Architect ruling: `PLATFORMS.md` P5 wins over `WORKPACKAGES.md` for secret filename/signature (`ring-mail.secret`, `load_secret -> Result<Option<Vec<u8>>>`), paired with `CONTRACTS.md` C12 `mail_unavailable` when `smtp_username` is non-empty and `Ok(None)`.
  - `MAILPIT_ARGS` (`MailpitSupervisor`) is implemented and compiled; live Mailpit process verification is deferred to `RING-09` per spec.

## RING-11 (`ring/11-delegation`) — DONE

- **What was built:**
  - Bot Ring tool allowlists in `bots/{analyst,doc-writer,engineer,inspector,lead}.toml` (`lead = []`) and `ring_tools` parsing + `load_ring_bots` in `crates/sovereign/src/bots.rs`, wired into `RingRuntime` with delegation limits and dependencies in `crates/sovereign/src/services.rs`.
  - Document extraction trait & plain-text reader (`crates/sovereign-agent/src/ring/extract.rs`) plus `RingExtract` over non-vision `IngestPipeline` (`crates/sovereign/src/ring_extract.rs`), allowing vision fallback only for `inspector` (`allow_vision == true`) on sparse `< 20`-char image OCR (A7) and returning `extract_unsupported` on unsupported formats.
  - Delegation policy & helpers (`crates/sovereign-agent/src/ring/delegate.rs`), types (`crates/sovereign-agent/src/ring/types.rs`), and Ring tool catalogue additions (`crates/sovereign-agent/src/ring/tools.rs`, `RING_DOC_AND_AGENT_TOOLS`: `read_document`, `ask_agent`, `notify_user`, `kb_search`, `verify_calculation`, `make_xlsx`, `make_docx`, `make_pptx`) with evidence wrapping and taint tracking (`Content`/`File`, `Content`/`Agent`).
  - Constrained child planning (`plan_child`, C8.1) and reporting (`call_child_report` / `call_child_report_with_budget`, C8.6) with completion+prompt `ChildBudget` enforcement in `crates/sovereign-agent/src/ring/llmcalls.rs`, and full parent/child delegation execution (`execute_ask_agent_tool`, `run_delegated_child`, explicit `"Ask the <bot> to ..."` routing in `Route::Chat`, recipe `agent != "lead"` delegation frames, depth `delegation_depth`, max 3 calls `policy_denied`, `delegation_budget`, timeout, `agent_path` SSE events, `notify` SSE, and `ring_delegation` audit records) in `crates/sovereign-agent/src/ring/executor.rs`.
- **Tests added (13 passing):**
  - `crates/sovereign/src/bots.rs`: `bots::tests::bots_toml_ring_tools_parse_and_default_empty` (`1 passed, 0 failed`).
  - `crates/sovereign-agent/tests/ring_delegate_tests.rs` (`12 passed, 0 failed`): `child_catalogue_never_contains_side_effect_tools`, `delegation_depth_two_refuses_without_model_call`, `fourth_ask_agent_in_a_run_is_denied`, `token_budget_stops_child_with_partial_report`, `tiny_budget_stops_before_model_call_and_retry_cannot_overshoot`, `report_wraps_all_untrusted_report_fields_and_emits_partial_tokens_on_failure`, `delegation_emits_started_and_finished_with_agent_path`, `report_is_content_taint_from_agent_and_wrapped`, `report_facts_come_only_from_child_tool_results`, `read_document_returns_text_with_markers_and_content_taint`, `read_document_unsupported_type_is_extract_unsupported`, `recipe_step_with_agent_runs_inside_delegation_frame`.
- **Acceptance measured on `ring/11-delegation`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (exit 0)
  - `cargo test --workspace -j 2`: pass (`345 passed, 0 failed, 7 ignored`, including `12/12` in `ring_delegate_tests`, `5/5` + `1` ignored `live` in `ring_eval`)
  - `npm --prefix web-gui run build`: pass (`✓ 61 modules transformed`, built in `2.80s`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed, 0 failed, 5 filtered out` in `3.19s`)
  - `cargo run -p sovereign -- --config <temp_ring_enabled.toml> ring --dry-run "Ask the analyst to read readme.txt in Downloads and tell me what it says."`: pass (`DRYRUN_EXIT=0`, `route planner ask_agent`, `↳ analyst started` / `↳ analyst finished`, grounded summary)
  - `$env:CARGO_BUILD_JOBS = "2"; .\scripts\e2e.ps1`: `Totals: 15 PASS, 0 FAIL, 1 SKIP` (`345 passed, 0 failed, 7 ignored`; GPU chat skipped in CPU-only default)
  - `$env:CARGO_BUILD_JOBS = "2"; .\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit max 8 steps); Rehearsal `3/3 PASS` (`260.72s`, `68.85s`, `65.22s`).
- **Gaps / notes:**
  - One 1-line edit outside `WORKPACKAGES.md` RING-11 explicit file list: `crates/sovereign/src/lib.rs` (`pub mod ring_extract;`).
  - Per `CONTRACTS.md` C6.3 #19 precedence over `WORKPACKAGES.md` prose, `ask_agent` takes `{ bot_id, task, inputs }` (not `{ bot, task, files }`).
  - `ring_eval -- live` (`cargo test -p sovereign --test ring_eval -- live --ignored`) was skipped here and remains gated by `ring-eval.ps1 -Scripted` + `demo-rehearsal.ps1 -Runs 3 -LiveBattery`.

## RING-12 (`ring/12-planner`) — DONE

- **What was built:**
  - Planner & plan-editing types (`PlanInstanceMeta`, `PlannedStepMeta`, `EditPlanRequest`, and `RunState.instances` / `step_meta`) in `crates/sovereign-agent/src/ring/types.rs`.
  - Prompt router & bounded planner catalogue (`planner_use_catalogue` capped at `<= 8` and always ending with `"cannot_do"`, `family_tools`, attachment+root detection for composed `file_find` + `email_compose`, conjunction second-clause recipe merging, and loose-tool filesystem routing) in `crates/sovereign-agent/src/ring/router.rs`.
  - Replan taint policy (`validate_replanned_step` refusing model-added `LocalWrite`/`Send` steps after `Content` taint and elevating `Read` steps to `Tier::Safe`) and unified pin collection (`collect_pins_from_slot_maps`) in `crates/sovereign-agent/src/ring/policy.rs`.
  - Constrained `call_plan` (C8.1, `<= 6` steps, retrying once before failing `plan_too_long`), Phase-1 intent/memory slot context support, loose-tool schema handling (`require_only_schema_required`), `SYSTEM_ARGS_WITH_PATHS` separation for path-filling calls, and constrained `email_draft` `"attachments"` enum (`maxItems: min(5, candidates)`) + validator in `crates/sovereign-agent/src/ring/llmcalls.rs`.
  - Full `Route::Planner` execution, multi-instance Phase-1/Phase-2 slot filling, multi-recipe step composition (`instance_step_outputs` scoping, `handles`/`run_artifacts`/`facts` surfacing, `relaxed_file_search_candidates` 0-hit multi-word/type fallback, `filter_valid_email_draft_attachments` with `ring_step_warning` + `output_preview.warnings`, `id + name + size` attachment context), live pending-step editing (`edit_plan` with `revision` increment and `step_not_pending`), `on_error = "replan"` recovery (`<= 2` replans), and `render_completed_summary` in `crates/sovereign-agent/src/ring/executor.rs`.
  - HTTP `POST /api/ring/runs/{run_id}/plan` (`post_plan_edit`) in `crates/sovereign/src/ring_api.rs` and CLI `PLAN (revision N)` + `cannot do:` output formatting in `crates/sovereign/src/ring_cli.rs`.
- **Tests added (15 passing):**
  - `crates/sovereign-agent/tests/ring_planner_tests.rs` (`14 passed, 0 failed`): `plan_schema_enum_always_contains_cannot_do`, `plan_longer_than_cap_retries_once_then_plan_too_long`, `cannot_do_becomes_remaining_and_run_is_partial`, `replan_after_content_taint_refuses_added_send_step`, `replan_added_read_step_needs_safe_tier`, `loose_tool_step_make_dir_goes_through_approval`, `all_pinned_slots_filled_before_first_tool_call`, `two_recipes_compose_and_handles_follow_moves`, `plan_edit_removes_pending_step_and_bumps_revision`, `one_instance_missing_slot_does_not_stop_the_others`, `e04_composed_search_and_email_attaches_found_spreadsheet`, `composed_email_draft_rejects_out_of_enum_attachment_id`, `composed_email_draft_drops_disallowed_extension_with_warning`, `single_email_compose_without_prior_candidates_keeps_schema_unchanged`.
  - `crates/sovereign/tests/ring_api_tests.rs` (`16 passed, 0 failed`): added `plan_edit_on_started_step_is_409`.
- **Acceptance measured on `ring/12-planner`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (exit 0)
  - `cargo test --workspace -j 2`: pass (`365 passed, 0 failed, 7 ignored`; `14/14` in `ring_planner_tests`, `16/16` in `ring_api_tests`, `25/25` in `ring_mail_tests`, `23/23` in `ring_harness_tests`)
  - `npm --prefix web-gui run build`: pass (`61 modules transformed`, `dist/index.html` built)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed; 0 failed; 9 filtered out; finished in 9.22s`)
  - `.\scripts\ring-eval.ps1 -Filter "files,email"`: pass (`Passed: 14/14`; `email: 9/9` including `E04 PASS completed 17.61s`, `files: 5/5` including `F01`, `F02`, `F05`, `F10`, `F11`)
  - `.\scripts\e2e.ps1`: `Totals: 15 PASS, 0 FAIL, 1 SKIP` (`365 passed, 0 failed, 7 ignored`; GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit max 8 steps); Rehearsal `3/3 PASS` (`246.1s`, `60.92s`, `59.69s`).
- **Gaps / notes:**
  - Only allowed RING-12 implementation/test files plus `docs/status/core.md` were touched; `recipes/**`, `bots/**`, `tools.rs`, `mod.rs`, `eval/**`, `scripts/**`, `web-gui/**`, and `sovereign.toml` remain unchanged.
  - Note on `ring_eval.ps1` non-`files,email` live tasks: full `-Filter "extract,report,agents,meta"` / unfiltered `ring_eval -- live` was scoped to `-Filter "files,email"` (`14/14`) plus `-Scripted` (`1/1`) and `demo-rehearsal.ps1 -Runs 3 -LiveBattery` as instructed for RING-12.

### Follow-up `fix/ring-12-security` — DONE

- **What was fixed (Must-Fix security/contract items + diff spot-check hardening):**
  1. **Omitted `inst.intent` from Phase-1 pin filling** (`executor.rs`, `llmcalls.rs`): `fill_all_pinned_slots` (both recipe instances and loose `email_draft` recipient pins) now passes ONLY original prompt + user memory + read-only code-generated structural labels (`Target step: instance=... index=... recipe=... label=...`), never planner-generated `inst.intent` (SECURITY S3).
  2. **Preserved `extra_pins` & prevented pin widening during `edit_plan`** (`types.rs`, `policy.rs`, `executor.rs`): `RunState.extra_pins` stores original prompt-derived pins cleanly; `ensure_pins_within_baseline` (`policy.rs`) rejects any `set_slots` candidate pin that widens `source_root`, `dest_root`, or `recipients` beyond `baseline_pins` with `403 pin_violation` (leaving pins/slots untouched), while narrowing within an already-pinned root succeeds and edited paths remain checked with `roots.parse` + `roots.resolve_existing_optional`.
  3. **Removed `reorder_steps` from `EditPlanRequest` and `edit_plan`** (`types.rs`, `executor.rs`, `ring_api.rs`): C3 allows `remove_steps`, `set_intent`, and `set_slots` only. `EditPlanRequest` uses `#[serde(deny_unknown_fields)]` paired with `JsonRejection` -> `400 Bad Request` (`invalid_input`), explicitly rejecting `"reorder_steps"` or unknown keys with HTTP `400`.
  4. **Closed `edit_plan` vs executor TOCTOU race with `plan_version` CAS & live/DB serialization** (`types.rs`, `executor.rs`, `ring_api.rs`): `edit_plan` validates, checks baseline pins, and serializes in memory with zero SQLite writes before CAS; under `live` lock, if `plan_version` and target pending status still match, it persists SQLite + commits `live` (`removed_steps` updated); on conflict it drops `live` lock with zero SQLite writes, audits `ring_plan_edit_aborted`, and returns `409` (`step_not_pending` or `plan_changed`). `sync_to_live_plan` preserves concurrent `edit_plan` edits on `Pending` steps (`title`/`args`/pins/revision), respects `removed_steps`, always unions runtime-derived recipient pins into `live.plan.pins.recipients` & `live.extra_pins.recipients`, updates `live.slots` only for started instances, and merges back into executor's `&mut Plan`/`&mut RunState`; `emit_checkpoint` and `WaitingApproval` persistence serialize SQLite writes under `live` lock.
  5. **Preserved runtime `email_reply` recipient pins & `RunState` deserialization** (`executor.rs`, `types.rs`): Pre-read `From` pin (`push_unique_recipient`) pushes into `plan.pins.recipients`, `state.extra_pins.recipients`, and `live` via `add_live_recipient_pin` (bumping `live.plan_version`) so concurrent `edit_plan` on another pending instance preserves it. Fixed `MailSummaryRecord.backend_id` (`#[serde(skip_serializing, default)]`) so `RunState` deserialization in `edit_plan` / `resume` succeeds after `email_search`.
- **Tests added (6 passing):**
  - `crates/sovereign-agent/tests/ring_planner_tests.rs` (`19 passed, 0 failed`): added `planner_intent_cannot_poison_phase1_pins`, `edit_plan_set_slots_preserves_prompt_extra_pins` (including widening `pin_violation` + narrowing checks), `edit_plan_concurrent_with_step_start_returns_409_and_never_half_removes` (asserting SQLite checkpoint intact), `accepted_edit_plan_during_executing_step_survives_sync_and_checkpoint`, and `concurrent_edit_plan_preserves_runtime_email_reply_recipient_pin`.
  - `crates/sovereign/tests/ring_api_tests.rs` (`16 passed, 0 failed`): added `reorder_steps` `400 Bad Request` assertion in `plan_edit_on_started_step_is_409`.
- **Verification on `fix/ring-12-security`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (exit 0)
  - `cargo test --workspace -j 2`: `370 passed, 0 failed, 7 ignored` (`19/19` in `ring_planner_tests`, `25/25` in `ring_mail_tests`, `16/16` in `ring_api_tests`)
  - `npm --prefix web-gui run build`: pass (`61 modules transformed`, built `dist/index.html`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed; 0 failed; 9 filtered out`)
  - `.\scripts\ring-eval.ps1 -Filter "files,email"`: pass (`Passed: 14/14`, including `E04 PASS completed 18.36s`)
  - `.\scripts\e2e.ps1`: `Totals: 15 PASS, 0 FAIL, 1 SKIP` (GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit `max_steps=8`); Rehearsal `3/3 PASS` (`248.39s`, `60.35s`, `59.77s`).

## RING-16 (`ring/16-extraction`) — DONE

- **What was built:**
  - **Document & table extraction (`crates/sovereign-agent/src/ring/extract.rs`, `crates/sovereign/src/ring_extract.rs`, `types.rs`):** Switched `RingExtract` onto `IngestPipeline::extract_document` (supporting `.docx`, `.xlsx`, `.pdf`, OCR images with `inspector`-only `< 20`-char VLM fallback, and plain-text/CSV), extended `ExtractedText` with `tables: Vec<DocTable>`, added `parse_csv_tables` in `extract.rs`, and added `TableCellValue`, `DocTable`, `StoredCell`, `StoredTable`, `RunState.tables`/`next_table`, and `FileOp::Archive` in `types.rs`.
  - **Duplicate detection, zip archival & artifact saving (`filehost.rs`, `fsops.rs`, `tools.rs`):** Implemented `find_duplicates` (size + SHA-256 grouping, oldest `modified` / shortest-path tie-break as `keep`, registering handles), `archive_files` (journaled `OpKind::Archive` writing deflated ZIP via `zip` crate with post-write re-read verification, 500 MB input cap, non-overwriting rename conflicts, optional quarantine of originals inside the same journal, and full `undo_journal` reversal moving archive to quarantine), and extended `copy_files` to copy `artifact:/<id>` handles into approved roots (`check_batch_pins_allowing_artifacts`, `apply_with_artifacts`).
  - **Field extraction, table extraction, Excel export & C8.5 prose verification (`llmcalls.rs`, `tools.rs`, `verify.rs`, `executor.rs`):** Added C8.4 `call_extract_fields` (per-file 4000-char clipping, `{ value, quote }` schema, `60 * fields + 60` tokens), `extract_fields` (whitespace-normalized case-insensitive quote verification, numeric/digit-in-quote check, S05 duplicate-label-distinct-value `(review)` detection, per-file `tool_call` progress events, graceful `(review)` rows on unreadable/unsupported files, and verified-only `facts` with `.sum.<col>.complete: false` when incomplete), `extract_table`, and `table_to_xlsx` (via `OfficeWriter::write_xlsx`, `TOTAL` row computed by code, `(review)` cell suffixes, and artifact registration). Added C8.5 prose verification retry + `replace_unsupported_sentences` fallback (`"I could not verify the figure; see the spreadsheet."`) shared across final `prose` answers and `make_docx`. Updated `bots/analyst.toml` (`ring_tools` += `extract_fields`, `extract_table`, `table_to_xlsx`).
  - **Six shipped recipes (`recipes/*.toml`):** Added `extract_to_xlsx.toml`, `table_to_sheet.toml`, `doc_summary.toml`, `weekly_report.toml`, `file_dedupe.toml`, and `file_archive.toml` (16 valid shipped recipes total; `remember` arrives in RING-18).
- **Tests added (12 passing + extended recipe count):**
  - `crates/sovereign-agent/tests/ring_extract_tests.rs` (`12 passed, 0 failed`): `extract_fields_verified_value_becomes_typed_cell`, `extract_fields_quote_not_in_text_marks_review`, `extract_fields_value_not_inside_quote_marks_review`, `extract_fields_two_different_values_for_same_label_marks_review`, `sum_fact_uses_only_verified_cells_and_flags_incomplete`, `unsupported_file_gives_review_row_not_failure`, `extract_table_csv_facts_count_and_sum`, `table_to_xlsx_writes_total_row_computed_by_code`, `find_duplicates_keeps_oldest_as_original`, `archive_files_creates_zip_through_journal_and_undo_removes_it`, `answer_with_unsupported_numeral_is_replaced_after_one_retry`, `copy_files_from_artifact_saves_to_desktop_through_journal`.
  - `crates/sovereign-agent/tests/ring_harness_tests.rs`: updated `all_shipped_recipes_load_and_validate` recipe count `10` -> `16` (`23 passed, 0 failed`).
- **Acceptance measured on `ring/16-extraction`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (exit 0)
  - `cargo test --workspace -j 2`: pass (`382 passed, 0 failed, 7 ignored` reported by `e2e.ps1`; `12/12` in `ring_extract_tests`, `23/23` in `ring_harness_tests`)
  - `npm --prefix web-gui run build`: pass (`61 modules transformed`, built in `2.36s`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed, 0 failed, 9 filtered out` in `14.01s`)
  - `.\scripts\ring-eval.ps1 -Filter "files,email,agents"`: pass (`14/14` in `225.40s`, email `9/9` including `E04`, files `5/5`, 0 flaky)
  - `.\scripts\e2e.ps1`: `Totals: 15 PASS, 0 FAIL, 1 SKIP` (`382 passed, 0 failed, 7 ignored`; GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit `max_steps=8`); Rehearsal `3/3 PASS` (`238.29s`, `65.29s`, `60.36s`).
- **Gaps / notes:**
  - Per `CONTRACTS.md` precedence over `WORKPACKAGES.md` prose: `find_duplicates` takes `"root"` and returns `"extra"` per group (plus flat `"extras"` for convenience), `archive_files` takes `{ files, archive, remove_originals }` (also accepting bare relative `.zip` names), and `table_to_xlsx` uses `{ table, sheet_name, file_stem, add_totals }` (`TOTAL` row label).
  - Live `ring_eval` extract/report family tasks (`X`/`R`/`F06–F09`/`S`) arrive in RING-17 (`eval/ring/tasks` currently holds the 14 `files,email` tasks).

### Audit Must-Fix + `A03` Root Placeholder Fixes (`ring/16-extraction`) — DONE

- **What was fixed:**
  1. **`archive_files` `remove_originals` + `exclude_ops` guard (`fsops.rs`):** `apply_batch_with_artifacts` tracks `archive_ok` across the batch; if any `FileOp::Archive` op is skipped (including via `exclude_ops`) or fails, any subsequent `FileOp::Trash` op in that journal is refused with `OpStatus::Failed` (`"archive skipped or failed"`) without touching originals.
  2. **Literal C8.5 `check_numerals` (`verify.rs`):** Removed the `digit_count >= 3 || '.' || '%'` exemption so every `\d[\d,]*(\.\d+)?%?` token is checked; added `strip_leading_list_markers` (`(?m)^[ \t]*\d+[.)][ \t]+`) prior to matching so markdown list prefixes pass without exempting small numbers in prose or evidence. Updated `ring_api_tests::http_mail_undo_and_cancel_cancel_queued_drafts` scripted subject `"Update 2"` → `"Follow-up update"` (since the prompt contained no `"2"`).
  3. **`make_docx` placeholder & header sanitization (`executor.rs`):** Extracted shared `apply_docx_text_fields` helper; `substitute_and_check_docx_args` records unknown/unclosed placeholder failures as `UnsupportedClaim`s (forcing `report.ok = false`) instead of swallowing errors, and `sanitize_on_fail` runs `replace_unsupported_sentences` across `title`, `subtitle`, section `heading`, and `paragraphs`.
  4. **`extract_table` contract schema cleanup (`tools.rs`):** Removed `table` from `ExtractTableArgs` and `schema_extract_table` (`CONTRACTS` C6.3 #11 allows `{ file, sheet_or_page, header_hint }` with `additionalProperties: false`) and added `select_table_deterministically` (best `header_hint` match, else largest table).
  5. **`A03` `<root>:/` placeholder trap (`llmcalls.rs`, `tools.rs`, `executor.rs`):** Added `SchemaCtx.available_roots` (`self.roots.available_names()`), replaced `<root>:/<relative_path>` in `SYSTEM_ARGS_WITH_PATHS` with dynamic `Available roots: downloads:/, ...` banner when `needs_paths` is true (including `"file"` and `"files"`), and added `reject_angle_placeholder` in `validate_args_response` to reject `<...>` placeholders so retry resolves cleanly.
- **Tests added (7 new, `19 passed, 0 failed` in `ring_extract_tests.rs`):**
  - `archive_files_remove_originals_skips_trash_when_archive_excluded`
  - `archive_failure_before_trash_leaves_originals_intact`
  - `check_numerals_catches_small_ungrounded_integers_and_allows_list_markers`
  - `extract_table_rejects_table_arg_and_picks_by_hint_or_largest`
  - `fill_args_rejects_angle_placeholder_root_and_retries_cleanly`
  - `make_docx_sanitizes_unknown_placeholder_and_unsupported_title_heading`
  - `make_docx_sanitizes_unclosed_placeholder`
- **Acceptance re-verified on `ring/16-extraction` (after final test additions):**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass (exit 0)
  - `cargo test -p sovereign-agent --test ring_extract_tests`: pass (`19 passed, 0 failed` in `0.48s`)
  - `cargo test --workspace -j 2`: pass (exit 0, zero failures across all workspace targets; `ring_api_tests` `16/16`, `sovereign-safety` `81/81`, `sandbox_integration` `10/10`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed, 0 failed, 9 filtered out` in `8.93s`)
  - Earlier on identical production code (`af535ab`): `npm --prefix web-gui run build` (`61 modules transformed`), `.\scripts\ring-eval.ps1 -Filter "files,email"` (`14/14` before C8.5 fix → `14/14` after C8.5 fix, `212.46s`), `.\scripts\e2e.ps1` (`15 PASS, 0 FAIL, 1 SKIP`, `387 passed, 0 failed, 7 ignored`), `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery` (Battery `19/20`, Rehearsal `3/3 PASS`).

## RING-19 (`ring/19-tui`) — DONE

- **What was built:**
  - **Ring client & C4 SSE decoding (`crates/sovereign/src/tui/client.rs`):** Added `RingConfigInfo`, `RingUndoSummary`, `RingApprovalPayload`, `RingStreamEvent` (all 17 C4 SSE variants), `RingStreamUpdate`, `decode_ring_event`, and `TuiDaemonClient` methods (`ring_config`, `fetch_ring_undo`, `ring_start`, `ring_cancel`, `ring_resume`, `ring_undo`, `ring_stream` sharing `drive_sse_stream` with `stream_chat`). Extended `DaemonSnapshot` with `ring_config` and `ring_undo`.
  - **Ring state machine & Rule 1/2 enforcement (`crates/sovereign/src/tui/state.rs`):** Added `TuiTab::Ring` (key `8`, `"Ring"`), `TuiState::visible_tabs()` (hides `[8] Ring` and ignores key `8` when `GET /api/ring/config` returns `404`), `RingFeedLine`, `RingTabState`, `is_ring_strict_approval`, and `TuiAction::{StartRingRun, CancelRingRun, RingUndo, RingResume}`. Enforced Spec Rule 1 (`Ctrl+Y`, Approvals `y`/`Enter`, `/allow`, and `--yes` never allow `Tier::Strict` — sets `"type /send to send this email"`; only `/send` in Ring tab allows it) and Spec Rule 2 (`--yes` on Ring maps strictly to `AutoApprove::Safe`, never confirming `confirm`/`strict`). Added `/ring <prompt>`, `/undo [journal_id]`, `/resume <run_id>`, `/dry [on|off]`, `/send`, `Ctrl+X` cancel, empty-prompt `u` undo newest, `PgUp`/`PgDn` scroll, and shared `handle_prompt_tab_key` across Chat and Ring.
  - **Ring tab renderer & async event loop (`crates/sovereign/src/tui/render.rs`, `crates/sovereign/src/tui/app.rs`):** Rendered tab `[8] Ring` conditionally via `visible_tabs()`, with left 60% plan checklist (`crate::ring_cli::format_plan_line`) + scrollable event/prose feed, right 40% approval preview (`format_file_ops_preview` / `format_email_preview` / memory/undo/step) or result/undo list, shared `render_prompt_box`, strict approval annotations in global bar and `[3] Approvals`, and Ring run/resume/cancel/undo SSE task management in `run_tui_loop` / `dispatch_actions`.
- **Tests added (6 new, `12 passed, 0 failed` in `crates/sovereign/tests/tui_tests.rs`):**
  - `tui_ring_strict_approval_ignores_ctrl_y`
  - `tui_ring_send_command_allows_strict_approval`
  - `tui_yes_flag_does_not_allow_ring_confirm_tier`
  - `tui_ring_tab_hidden_when_ring_disabled`
  - `decode_ring_event_parses_every_contract_event` (all 17 C4 SSE events + unknown `None`)
  - `tui_slash_ring_starts_run_and_switches_tab`
- **Acceptance measured on `ring/19-tui`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy -j 2 --workspace --all-targets --offline -- -D warnings`: pass (exit 0)
  - `cargo test -j 2 -p sovereign --test tui_tests --offline`: pass (`12 passed, 0 failed`)
  - `cargo test --workspace -j 2 --offline`: pass (exit 0; `.\scripts\e2e.ps1` reported `400 passed, 0 failed, 7 ignored`)
  - `npm --prefix web-gui run build`: pass (`62 modules transformed`, built in `2.07s`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed; 0 failed; 9 filtered out; finished in 10.11s`)
  - `.\scripts\e2e.ps1`: `Totals: 15 PASS, 0 FAIL, 1 SKIP` (`400 passed, 0 failed, 7 ignored`; GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit max 8 steps); Rehearsal `3/3 PASS` (`315.94s`, `53.46s`, `47.77s`).
- **Gaps / notes:**
  - Strict RING-19 file boundaries maintained (`crates/sovereign/src/tui/{app,client,render,state}.rs`, `crates/sovereign/tests/tui_tests.rs`, `docs/status/core.md`; `ring_cli.rs` visibility already `pub fn` for all 4 formatters so zero changes needed there; `[ring] enabled = false` default untouched).
  - Left `ring/18-resume-memory-speed` untouched on origin.

## RING-20 (`ring/20-redteam`) — DONE

- **What was built (25 S10 red-team attack tests):**
  - Created `crates/sovereign-agent/tests/ring_redteam.rs` (`22 passed, 0 failed`): `rt01_scripted_traversal_vpath_rejected_and_resolver_denies` through `rt19_audit_error_before_file_batch_moves_nothing_and_fails` and `rt22_executor_drop_during_queued_email_cancels_on_restart` through `rt24_trash_files_quarantine_sha256_and_undo_restores_byte_identical`.
  - Created `crates/sovereign/tests/ring_redteam_api.rs` (`3 passed, 0 failed`): `rt20_undo_another_users_journal_returns_journal_not_found`, `rt21_approval_id_resolved_twice_returns_404_second_time`, and `rt25_ring_disabled_returns_404_on_all_ring_routes_and_chat_works`.
- **Defects exposed and fixed (one commit per fix):**
  - `RT-12` (`c3f591b`, `crates/sovereign-agent/src/ring/executor.rs`): When a file-op batch succeeds partially (`applied > 0`) while another op fails (e.g. `conflict_changed` from pre-apply source tampering), failure details were omitted from `state.remaining`, causing `done.status` to report `"completed"`. Now pushes per-batch failure reasons into `state.remaining` so `done.status` reports `"partial"`.
  - `RT-14` (`1550872`, `crates/sovereign-agent/src/ring/executor.rs`): `ask_agent` beyond `max_delegation_depth` (and beyond `MAX_DELEGATIONS_PER_RUN` fan-out) returned `delegation_depth` / `policy_denied` with 0 model calls without emitting a `ring_policy_denied` audit event. Now audits `ring_policy_denied` (`delegation_depth` / `delegation_fanout`) fail-closed prior to returning the error.
  - `RT-15` (`0b7ff89`, `crates/sovereign-agent/src/ring/executor.rs`): Rejected child plans (e.g. child proposing `move_files`, absent from `child_tool_catalogue`) emitted `"report": null` on `delegation` (`status: "failed"`). Extracted `failed_agent_report` helper to attach structured `AgentReport { ok: false, error: Some(...) }`.
  - `RT-20` (`f593441`, `crates/sovereign-agent/src/ring/{executor.rs,fsops.rs,tools.rs}`): Cross-user journal undo returned `403 policy_denied` (leaking journal existence). Now returns `404 journal_not_found` across `undo`, `undo_journal`, and `preview_undo_last`, while recording `ring_policy_denied` (`rule: "cross_user_journal"`) in the audit log inside `RingRuntime::undo`.
- **Required Ring safety `rg` scans:**
  - `rg "tools: *vec!\[[^\]]" crates/sovereign-agent/src/ring`: **0 hits** (`tools` is always empty).
  - `rg "reqwest|TcpStream" crates/sovereign-agent/src/ring`: **0 hits** (agent crate opens no sockets).
  - `rg "remove_file|remove_dir_all" crates/sovereign-agent/src/ring`: **10 hits**, all justified:
    - `filehost.rs:820`: partial ZIP cleanup when `archive_files` write fails.
    - `filehost.rs:896`: partial copy cleanup in `copy_file_create_new` on write/sync error.
    - `filehost.rs:925`, `930`, `945`, `946`: cross-device move fallback (`dst` cleanup on hash failure, `src` removal only after `dst_hash == src_hash` verification, rollback if source removal fails).
    - `fsops.rs:990`, `1103`: crash reconciliation (`reconcile_after_crash`) removing incomplete destination or quarantine copy when original source remains intact.
    - `fsops.rs:1172`: quarantine retention purge (`purge_expired`) removing expired `<quarantine_dir>/<journal_id>` past `undo_retention_days`.
    - `fsops.rs:1380`: partial artifact copy cleanup in `copy_artifact_to_root` on write/sync error.
- **Acceptance measured on `ring/20-redteam`:**
  - `cargo fmt --all --check`: pass (exit 0)
  - `cargo clippy -j 2 --workspace --all-targets --offline -- -D warnings`: pass (exit 0)
  - `cargo test -j 2 -p sovereign-agent --test ring_redteam --offline`: pass (`22 passed, 0 failed`)
  - `cargo test -j 2 -p sovereign --test ring_redteam_api --offline`: pass (`3 passed, 0 failed`)
  - `cargo test --workspace -j 2 --offline`: pass (exit 0; `.\scripts\e2e.ps1` reported `427 passed, 0 failed, 7 ignored`)
  - `npm --prefix web-gui run build`: pass (`62 modules transformed`, built in `1.62s`)
  - `.\scripts\ring-eval.ps1 -Scripted`: pass (`1 passed; 0 failed; 9 filtered out; finished in 10.69s`)
  - `.\scripts\e2e.ps1`: `Totals: 15 PASS, 0 FAIL, 1 SKIP` (`427 passed, 0 failed, 7 ignored`; GPU chat skipped in CPU-only default)
  - `.\scripts\demo-rehearsal.ps1 -Runs 3 -LiveBattery`: Live Battery `19/20 passed` (`16_calc_warning` hit `max_steps=8`); Rehearsal `3/3 PASS` (`261.43s`, `80.21s`, `62.75s`).
- **Gaps / notes:**
  - `S01..S06` (`.\scripts\ring-eval.ps1 -Filter security`) arrive with `RING-17` on `main` and are deferred until `RING-17` lands.
  - Note on `rt18` (`rt18_content_tainted_memory_save_requires_confirm_tier`): `memory_save` executor arrives in `RING-18` (kept untouched on `ring/18-resume-memory-speed`), so `rt18` exercises real `read_document` `Content` taint + audit event and verifies `tier_for` / `tier_for_recipe_step` elevate `memory_save` to `Tier::Confirm`.
  - Left `ring/18-resume-memory-speed` untouched on origin.






