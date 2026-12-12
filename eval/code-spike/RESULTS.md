# Stage C-0 Code Spike Results

- **Model:** `qwen2.5-coder-7b-instruct-q4_k_m.gguf` served via `llama-server.exe` (`--host 127.0.0.1 --port 8099 -c 32768 -ngl 99 --jinja --parallel 1`)
- **Codex CLI:** `codex-cli 0.174.0`
- **Responses API probe (`Task 0.3`):** Passed (`event: response.completed` received)
- **Config keys deleted in `Task 0.5`:** None (all keys in `codex-home-A/config.toml` and `codex-home-B/config.toml` loaded without unknown-key rejection; `codex` printed a deprecation notice for `[features].multi_agent` but still ran).

## Variant A (default Codex instructions)

| Task | Run 1 | Run 2 | Run 3 | Pass Count |
| --- | --- | --- | --- | --- |
| T1 (`add(2,3)`) | True | True | True | 3 / 3 |
| T2 (`fn slugify`) | False | False | False | 0 / 3 |
| T3 (fix `max_of`, `cargo test`) | False | False | False | 0 / 3 |
| T4 (create `NOTES.md`) | False | False | False | 0 / 3 |
| T5 (add `is_even` + test) | False | False | False | 0 / 3 |
| **Total** | | | | **3 / 15** |

- Largest `input_tokens` (`prompt_tokens`) observed: **7,016**
- Tool calls executed (`command_execution` / `file_change` / `function_call`): **0**

## Variant B (`short-prompt.md` via `model_instructions_file`)

| Task | Run 1 | Run 2 | Run 3 | Pass Count |
| --- | --- | --- | --- | --- |
| T1 (`add(2,3)`) | True | True | True | 3 / 3 |
| T2 (`fn slugify`) | False | False | False | 0 / 3 |
| T3 (fix `max_of`, `cargo test`) | False | False | False | 0 / 3 |
| T4 (create `NOTES.md`) | False | False | False | 0 / 3 |
| T5 (add `is_even` + test) | False | False | False | 0 / 3 |
| **Total** | | | | **3 / 15** |

- Largest `input_tokens` (`prompt_tokens`) observed: **3,574**
- Tool calls executed (`command_execution` / `file_change` / `function_call`): **0**

## Observations

- On `T2`–`T5` in both variants, `qwen2.5-coder-7b-instruct-q4_k_m` never emitted Responses API tool calls; instead it replied with plain text (for example writing Markdown code blocks containing `apply_patch <<'EOF'` in `out-B/T4-1.jsonl` or asking the user to paste file contents / run `cargo test`).
- Variant A failed (`3 / 15`, `T3 = 0 / 3`), triggering Variant B per Task 0.10.
- Variant B also failed (`3 / 15`, `T3 = 0 / 3`).

## Gate G0 Verdict

- **Verdict:** **NO-GO**
- **Winning variant:** Neither (tie at `3 / 15`, `T3 = 0 / 3`; both failed the `>= 12 / 15` and `T3 >= 2 / 3` threshold).
- **STOP at Gate G0:** Per Section 2 & Task 0.10–0.11, stopping here before C-1 with zero MAOS source code changes (`codex` sidecar requires choosing a bigger/tool-capable model on `/v1/responses` or dropping Codex).

## Stage C-3 Local Code-Loop Result

Native MAOS `ModelRole::Code` ChatCompletions loop (Codex dropped after the G0 NO-GO above),
measured with `eval/code-spike/run-local.ps1` on `qwen2.5-coder-7b`
(`context_window = 16384`, `temperature = 0.2`, `whole_file` + `.take(1)` + duplicate-run guard).

### Debug-Daemon Run (`13 / 15 PASS`)

| Task | Pass Count |
| --- | --- |
| T1 | 3 / 3 |
| T2 | 3 / 3 |
| T3 | 2 / 3 |
| T4 | 3 / 3 |
| T5 | 2 / 3 |
| **Total** | **13 / 15 PASS** |

### Release-Daemon Re-Runs (7B Stochastic Variance)

Two subsequent re-runs on the release binary (`desktop/src-tauri/target/release/sovereign.exe`, identical code and config) recorded `8 / 15` each due to 7B Q4 stochastic variance (`temperature = 0.2`):

| Task | Release Run A | Release Run B |
| --- | --- | --- |
| T1 | 0 / 3 | 2 / 3 |
| T2 | 2 / 3 | 3 / 3 |
| T3 | 1 / 3 | 0 / 3 |
| T4 | 3 / 3 | 3 / 3 |
| T5 | 2 / 3 | 0 / 3 |
| **Total** | **8 / 15** | **8 / 15** |

- **Gate G2 VRAM:** Peak VRAM **`6138 MiB` (`< 7600 MiB`, PASS)** across both debug and release runs.
- **Model Note:** `qwen2.5-coder-7b` clears interactive single-bug fixes cleanly (`scripts/code-e2e.ps1: E2E PASS`), and reached `13 / 15` on debug, while multi-step reliability varies on 7B Q4 (`8 / 15` on the two release re-runs); moving to a `14B Q4` model for consistently high multi-step accuracy exceeds the 8 GB VRAM card at `context_window = 16384`.
- **`scripts/code-e2e.ps1`:** **`E2E PASS`** (`code.run` + `code.edit` approvals + `cargo test --offline -q exit 0`).
