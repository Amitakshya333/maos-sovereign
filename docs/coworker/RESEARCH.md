# Research: AI-coworker bots and company memory

Date: 2026-12-08. Four parallel source reads (GitHub source trees and official docs). Numbers and paths are as of that date; these repos change daily.

## R1 The category

Ring should feel like the **AI-coworker** category: xAI Grok Bot (2026-08), OpenAI Dots (~2026-09), Claude Duet (2026-10, research preview). Their open-source clones are listed below.

| Project | Repo | License | Lang | What it is |
|---|---|---|---|---|
| OpenMausBot | milind-soni/OpenMausBot | Apache-2.0 | TS | Bots as chat contacts, groups with @mentions, inbox. The best memory design in the group |
| OpenBot 1.0 | CopilotKit/OpenBot | MIT | TS | Eight fixed surfaces per bot, routines written as sentences, a policy gateway that writes the audit row before acting |
| Rakazo | elie222/rakazo | Apache-2.0 | TS | One continuous chat per bot. Tool activity **off by default**. Context selection with no LLM |
| OpenHuman | tinyhumansai/openhuman | GPL-3.0 | Rust | One assistant with a mascot. Cache-stable prompt, tool-output handles, `local_only` egress guard |
| DuskBot | DuskBotAI/duskbot | unclear | TS | Bots as contacts. A "notch" shows who is working and what needs you |
| OpenClaw | openclaw/openclaw | MIT | TS | Gateway connecting 20+ chat channels. Reasoning and verbose output **off by default**. Dreaming, compaction |
| Hermes Agent | NousResearch/hermes-agent | MIT | Python | Display matrix, capped memory files, background review prompts, two-phase compaction |
| nanobot | HKUDS/nanobot | MIT | Python | Notification gate, git-committed "Dream" consolidation, `tool_search` |
| ZeroClaw | zeroclaw-labs/zeroclaw | MIT/Apache | **Rust** | XML tool-call fallback, `run: N \| skip` heartbeat, SQLite hybrid memory, skill creator |
| IronClaw | nearai/ironclaw | — | **Rust** | Skill selection with no LLM (keyword scoring), RRF fusion, "recall is not evidence" framing |
| Orca | stablyai/orca | MIT | — | Orchestrator for coding agents. A **counter-example**: this is the look we are leaving |

## R2 The common UX pattern (what "feels like a coworker" means)

1. **A roster of named bots, each with one job.** A bot has a name, role, model, memory, skills, routines and its own threads.
2. **It feels like a chat app:** DMs, groups, @mentions, and an inbox with Needs you / For your info / Done.
3. **The final reply is the message.** The process collapses to a single row such as "Worked for 42s · 6 steps" (OpenMausBot, OpenClaw Control UI). Rakazo turns tool activity off by default, and OpenClaw does the same for reasoning. A full trace exists, but only in an inspector.
4. **Cards in the conversation do not block it:** Allow once / Always / Deny, a question, or plan review. Unanswered cards expire (Rakazo after 30 min; OpenHuman auto-denies after 10 min).
5. **Routines are created by asking in chat** and report back to that thread. Proactive output is one daily brief card, edited in place, and in OpenMausBot it is built **without AI**.
6. **Memory is plain text the user can read, edit, delete and undo.** Learned "About me" lines have a Remove button.
7. **When a bot changes itself** (memory, skill, routine), it shows one line with an Undo, never a modal.

## R3 Mechanisms that suit small local models

| # | Mechanism | Source | Ring status |
|---|---|---|---|
| 1 | Reasoning off, tool activity collapsed. `content` (what the model sees) is kept separate from `details` (UI metadata) | OpenClaw /tools/thinking; Hermes `display:`; Rakazo `tool-activity.md` | **Missing.** `StepFeed.tsx` leads with "Reasoning & Thinking" |
| 2 | Standing role block `<identity>`, `<role>` injected every turn | OpenBot `shared/bot-prompt.ts` | Partial: `bots/*.toml` `system_prompt` |
| 3 | Capped memory file: one fact per line, rewritten instead of appended, hard cap forces consolidation | Hermes (2200 / 1375 chars), Rakazo (4 KB), OpenMausBot (200 lines) | Partial: `ring_memory` and `ring_profile` have no cap |
| 4 | Recall goes into the **user message**, not the system prompt, so the KV-cache prefix stays stable | OpenMausBot `docs/memory.md`, nanobot `context.py`, OpenHuman | Fits our KV-cache work in ring-v2 |
| 5 | Capture grounded in a quote: a fact about the person must quote their own words. Never turn a one-off request into a standing preference | OpenMausBot; Hermes `background_review.py` | Missing |
| 6 | Memory journal with one-click undo | OpenMausBot; nanobot `/dream-restore` | Missing |
| 7 | Nightly consolidation while idle (dedupe, expire, strike contradictions) | OpenClaw dreaming, nanobot Dream, Letta sleep-time | Missing |
| 8 | Context selection with **no LLM**: last N exchanges verbatim, structured checkpoint with fixed headings, deterministic excerpt fallback | Rakazo, OpenMausBot `compaction-summary.ts`, Hermes `context_compressor.py` | Thin: `compacted_summary` is an 800-char string |
| 9 | Cheap proactive gate: a deterministic pre-check, a `run \| skip` decision, then a notification gate that drops "all normal" | ZeroClaw heartbeat, nanobot `evaluator.md`, NanoClaw gate scripts | Missing |
| 10 | Routines: schedule, a "when something changes" watch, `check_back` self-wake, skip-if-running, auto-disable after N failures | Rakazo `routines.md`, OpenMausBot | Missing |
| 11 | Tool-call loop guard (warn on the 3rd identical call, stop at a cap) | OpenClaw, ZeroClaw `loop_detector.rs` | Covered: recipes plus step caps |
| 12 | Recovery of tool calls written as text, XML dispatcher | ZeroClaw, OpenMausBot `chat-text-tool-calls.ts` | **Not needed.** Ring uses recipes with JSON-schema-constrained slot filling, which is stronger for 7–14B models than free tool loops |
| 13 | "Recall is not evidence; verify with a tool; newer evidence wins" | IronClaw `memory_recall_framing.md` | Missing. Add it to the prompt |

**Do not copy:**
- Unsupervised skill self-authoring (it needs frontier-grade judgement).
- Merge/supersede rewrites of long-term memory chosen by the model.
- Cloud memory backends (Honcho, CopilotKit Intelligence, CortexDB).
- Hosted voice and cloud computers.

## R4 Company memory layer

- **Obsidian is not open source.** It is proprietary freeware; its terms forbid redistribution (obsidian.md/terms), so we cannot bundle it. It is free for work since Feb 2025. Its vault is **plain Markdown**, which is the part worth copying.
- **Open-source vaults:**
  - SilverBullet (MIT, Rust, plain `.md`, no per-folder ACL)
  - Foam (MIT, VS Code)
  - Logseq (AGPL; the DB version is beta)
  - TriliumNext (AGPL, SQLite, single user)
  - Wiki.js (AGPL, Postgres, group page rules, git sync)
  - Outline (BSL, not OSI)
  - AFFiNE (server under an enterprise license)
  - Joplin Server (personal-use license)
- **Decision (v2):**
  - The Obsidian-like experience is **built into MAOS**: a Company view with wikilinks, backlinks, tags, graph (`d3-force`), a daily-notes calendar and KB search, all filtered by scope and label. The reason: an external app reading the folder would bypass MAOS access control.
  - The vault on disk stays plain Markdown.
  - As an opt-in, an admin can export a scope the user is cleared for, to open in SilverBullet (MIT, Rust; verified on github.com/silverbulletmd/silverbullet; it can be bundled), VS Code + Foam (MIT), Zettlr (GPL-3.0) or Logseq (AGPL).
- **Memory ideas to re-implement in Rust over SQLite (no Python services):**
  - From Graphiti: facts with two time axes, plus episode provenance.
  - From mem0: ADD/UPDATE/INVALIDATE/NOOP consolidation.
  - From Letta: sleep-time jobs.
  - From LightRAG: two-level retrieval (entities vs themes).
  - From GraphRAG, in cheap form: weekly and monthly rollups.
- **Telemetry storage:**
  - DuckDB+Parquet (`duckdb` crate, MIT) is the best analytics engine, but it is a large C++ build.
  - InfluxDB 3 Core and QuestDB are separate servers.
  - TimescaleDB needs Postgres, and part of it is under the TSL.
  - **Decision for now:** SQLite with hourly rollups; Parquet/DuckDB when a site passes ~100M rows.
- **Ingest:**
  - CSV historian drop folder, now.
  - MQTT/Sparkplug B (`rumqttc`, `srad`), stretch.
  - OPC UA (`async-opcua`, MPL-2.0) and Modbus (`tokio-modbus`), post-SIH.
- **Governance:**
  - Security trimming happens **inside the query**: every chunk, row and note carries `acl_groups` and `export_class`, and the filter runs before ranking (the Azure AI Search pattern).
  - Digests are built **per ACL scope**. A company-wide digest may only read company-wide-readable sources.
  - Export control: sharing EAR/ITAR technical data with a foreign-national employee is a "deemed export". Make `export_class` a hard filter against user attributes, and get a legal review before going live.
  - PII: redact with regex and checksum rules at digest time; raw data stays under its own ACL.
  - Retention per source class. Deletions go into the HMAC audit chain.
