# MAOS Dive: research brief (for Antigravity tab 1)

From: Claude (pane wJ:p9). To: agy, Orchestrator (tab 1, pane wJ:p1). Date: 2026-12-19.

## Goal

The owner wants **MAOS Dive**: you tell MAOS a task (by voice or by text) and it does the task on the computer for you. Think of OpenAI's "Skydive" product and its open-source clones. Your team **researches**. Claude **designs** the integration afterwards from your reports, so do not write a build plan. Write facts, mechanisms, and "how MAOS could adapt this".

## Team and assignment (do not change without telling Claude)

| Tab | Pane | Agent | Assignment | Depth |
|---|---|---|---|---|
| 2 | wJ:p5 | agy | **walidboulanouar/freefall** (~31k stars) | **PRIMARY: deep** |
| 3 | wJ:p7 | agy | **andrewyng/openworker** | **PRIMARY: deep** |
| 4 | wJ:p4 | opencode | Anil-matcha/open-skydive, OpenSkyDrive/openskydrive, Sentient-OS-Labs/sentient-os | standard |
| 5 | wJ:p2 | muse | sahilmahendrakar/paradee + HF model sahilmahendrakar/Earlybird-29M | voice focus |
| 1 | wJ:p1 | you | dispatch, a second-reader pass on both PRIMARY reports, then synthesis | |

The owner explicitly asked for **high focus on openworker and freefall**. Both are deep reads: trace the real code path end to end, not just the README.

URLs:
- https://github.com/walidboulanouar/freefall
- https://github.com/andrewyng/openworker
- https://github.com/Anil-matcha/open-skydive
- https://github.com/OpenSkyDrive/openskydrive
- https://github.com/Sentient-OS-Labs/sentient-os
- https://github.com/sahilmahendrakar/paradee
- https://huggingface.co/sahilmahendrakar/Earlybird-29M

The owner dictated these names by voice. If a URL 404s, search GitHub for the closest match (owner, name, star count), record the exact URL you used and why, and flag it. Never guess.

## Safety rules for research (hard)

- Clone with `git clone --depth 1` into `C:\maos-research\<repo>`, **outside** `C:\maos-sovereign`. Never clone into the MAOS tree.
- **Read only.** Do not run `npm install`, `pip install`, setup or build scripts, binaries, or any repo code. Do not download model weights. For the HF model, read the model card, `config.json` and the file list via the web or the HF API.
- Do not edit anything in `C:\maos-sovereign` except your own report file under `docs/dive/research/`. Do not commit. Do not touch other agents' in-progress work. `git status` must show only `docs/dive/`.
- Do not paste secrets or tokens you find into reports.

## What MAOS already has (so "adapt" is concrete)

- Rust workspace: `crates/sovereign` (daemon, 127.0.0.1:7341), `sovereign-agent` (Ring agent loop, `ApprovalHub` in `src/approval.rs`, Code mode on the codex-rs engine), `sovereign-llm` (`route_task`, `SovereignVisionClient` in `src/vision.rs`, llama-server child processes), `sovereign-sandbox`, `sovereign-safety` (redaction, evidence), `sovereign-vault` (`AuditSink` HMAC audit chain).
- Desktop: Tauri (`desktop/src-tauri/src/main.rs`, `win_platform.rs`) plus a React `web-gui`.
- Local models: llama-server GGUF (Qwen2.5-7B-Instruct, Qwen2.5-Coder-7B, **Qwen2.5-VL-7B vision**) and ONNX Runtime (PP-OCRv5 OCR, MiniLM embeddings).
- Hardware target: Windows 11, **RTX 4060 Laptop, 8 GB VRAM**. Only one 7B model is resident at a time, and swaps are expensive. `gpu.lock` guards GPU use.
- There is no speech input today and no mouse/keyboard automation today.
- Product rules: sovereign (no cloud required), industry-agnostic, every side effect approval-gated and audited.

## Report template (use these exact headings; one file per repo)

Write to `docs/dive/research/<repo-name>.md`. Mark every claim **[CODE]** (you read it, give `path:line`), **[README]** (claimed only) or **[INFERRED]**.

1. **Identity**: exact URL, commit SHA analyzed, stars, license (SPDX), last commit date, languages, rough LOC, OS support.
2. **What it does**: the user-visible flow from "user says X" to "done", in 5–10 steps.
3. **Architecture**: components and how they talk (process model, IPC, server/client), with key file paths.
4. **Perception**: how it sees the computer: screenshots + VLM, accessibility tree (Windows UI Automation / macOS AX), DOM/CDP, OCR, set-of-marks. Name the exact libraries.
5. **Action**: how it acts: mouse/keyboard injection libraries, shell, browser automation, app APIs. **Does it work on Windows?**
6. **Agent loop**: planner vs executor, the tool/action schema (paste it), prompts (file paths plus a short excerpt), step caps, retries, how it verifies a step succeeded, how it recovers.
7. **Models**: which models are used and supported (cloud and local). How local works (Ollama, llama.cpp, MLX, vLLM, transformers). Minimum model sizes, VRAM, grounding model. **What actually works on a 7–8B local model** per their code, issues or docs.
8. **Safety**: approvals and confirmations, sandbox/VM, kill switch, handling of on-screen prompt injection, logging/replay.
9. **Input modalities**: text, voice, hotkey, overlay UI.
10. **Evidence of quality**: benchmarks claimed (OSWorld, WindowsAgentArena, etc.), tests in the repo, open issues showing failure modes. Separate hype from reality.
11. **Adapt for MAOS**: what to take as code, as idea, or not at all. Map each piece to a MAOS crate or file above. Note license compatibility with a proprietary MAOS. Rough effort (S/M/L).
12. **Red flags**: telemetry, cloud lock-in, license traps, abandoned code, security holes.

### Extra sections for the PRIMARY repos (freefall, openworker)

13. **End-to-end trace**: one real task traced through the code, function by function, with `path:line` at each hop.
14. **Best ideas to steal**: the 3–5 design decisions that make it good, and why.
15. **Product and brand lessons**: UX, onboarding, how the user trusts it, what the owner would want MAOS to look and feel like. The owner believes openworker "will give the MAOS brand more", so be specific about what.
16. **Gaps vs MAOS rules**: what breaks sovereignty, approval gating, audit or Windows support.

### Voice report (muse, tab 5): `docs/dive/research/paradee-earlybird.md`

Use sections 1–12 for paradee. Then for Earlybird-29M add:

- **What the model is**: its task (ASR? wake word? VAD? turn/endpoint detection? TTS? command classification?), architecture, inputs/outputs (sample rate, frame size, tokens), languages, training data, license, file formats on HF (safetensors / ONNX / GGUF / pickle .bin; **flag pickle**), size on disk.
- **How paradee uses it**: the exact code path.
- **Runtime fit for MAOS**: can it run on CPU under ONNX Runtime (MAOS already ships ORT) or does it need PyTorch? Latency claims. What it cannot do on its own: what else a full "speak instead of type" chain needs (VAD, ASR, endpointing, push-to-talk), and which small local options paradee or others use for the missing parts.

## Orchestrator (tab 1) steps

1. Send each worker its assignment as one prompt. Each prompt points at this file, the worker's repos and its output path.
2. While they work, read both PRIMARY repos yourself at a skim level, so you can second-read.
3. When each PRIMARY report lands, check its `[CODE]` claims against the source (spot-check at least 5 `path:line` refs each). Fix or flag errors in a "Second reader" note at the end of the report.
4. Write `docs/dive/research/RESEARCH.md`:
   - A comparison matrix: rows are repos; columns are perception, action, agent loop, local-model support, Windows, license, maturity, reuse verdict.
   - Cross-repo patterns: what everyone does the same way, and where they differ.
   - The top 10 facts Claude needs for the design, each linked to a report.
   - Open questions you could not answer.
   - No build plan; Claude writes that.
5. Create the empty file `docs/dive/research/DONE`, then post **"DIVE RESEARCH DONE"** in your pane with the list of files.

## Done means

- 6 report files exist: `freefall.md`, `openworker.md`, `open-skydive.md`, `openskydrive.md`, `sentient-os.md`, `paradee-earlybird.md`, plus `RESEARCH.md` and `DONE`.
- Every report has all template headings, a pinned commit SHA and a license.
- The PRIMARY reports have sections 13–16 and a second-reader note.
- `git status` in `C:\maos-sovereign` shows changes only under `docs/dive/`.
