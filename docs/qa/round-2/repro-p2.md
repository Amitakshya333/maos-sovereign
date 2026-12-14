# Cross-Reproduction — Seat 2 (p2)

- **Target:** `http://127.0.0.1:17342` (live QA daemon, isolated token `%TEMP%\maos-qa-r2-20261214171501\data\daemon.token`; real AppData untouched)
- **Method:** real headless Microsoft Edge CDP, fresh profile per check. **ZERO source edits. ZERO GPU/LLM inference** (no Send/Allow/Run, no model load, no prompt submitted).
- **Screenshots:** `docs/qa/round-2/shots/p2/repro-p2-*.png` (+ `repro-p2-chat-personas-*-open.png`)

## Verdicts

| ID | Verdict | Proof |
|----|---------|-------|
| R2-P7-01 (`#/vault` wikilink `M-101` 404) | **CONFIRMED** | Fresh `#/vault` → opened `operations/daily/2026-11-15.md` (200 ×2) → clicked inline `.cw-wikilink` `M-101` → `GET /api/vault/note?path=entities%2FM-101.md → 404` (scope prefix `operations/` omitted) + error banner `not found: note 'entities/M-101.md'` (`role=alert` present). `repro-p2-vault-wikilink-dark-1440x900.png` shows banner + note still on `operations/daily/2026-11-15.md`. Matches p7 exactly (same URL, same 404 body). |
| R2-P7-03 (`#/library` @390x844 BY COWORKER overflow) | **CONFIRMED** | `#/library` @390x844 dark+light: all 7 coworker buttons right of viewport — `Ring 455..533 … Bob 1056..1131` vs `vw 390` (p7 reported `451..1051 / 529..1126` — same within rounding). Group `scrollWidth 1143` vs `390`; doc-level h-overflow `0` (strip itself overflows, page doesn't scroll). `repro-p2-library-dark/light-390x844.png` show `BY CO…` clipped at right edge. |
| R2-S3-06 (`#/settings` nav hiding 15 tabs incl. Island) | **CONFIRMED** | `#/settings` dark: nav `scrollWidth 2041` vs client `390` (`overflow-x:auto`), 18 `.cw-nav-item`s, off-screen `15` @390 (`Defaults…Developer mode`, `Island` not in view) and `12` @760 (`Sources…Developer mode`, `Island` not in view) — exactly p5's `15 @390 / 12 @760`. No scrollbar/chevron cue in screenshots. `repro-p2-settings-dark-390x844.png`, `repro-p2-settings-dark-760x720.png`. |
| R2-P7-08 chat-crop only (`#/chat` Agent Personas) | **CONFIRMED (crop part only; inference part explicitly NOT tested)** | No model load, no prompt sent. `#/chat` @1440x900 dark: persona wrap `69..323` (254px) vs `scrollWidth 419` (overflow 165); `Doc Writer` (`324..412`) + `Monitor` (`418..487`) clipped past wrap edge. @390x844 (sidebar opened via toggle): wrap `21..315` (294px) vs `scrollWidth 419` (overflow 125); same two buttons clipped (`Doc Writer 276..364`, `Monitor 370..439`), `overflow-x:auto` with no visible cue. Matches p7 (`Doc Writer`/`Monitor` cropped). `repro-p2-chat-personas-dark-1440x900.png` (matrix run), `repro-p2-chat-personas-dark/light-390x844-open.png` (sidebar-open retest). GPU/planning-response half of R2-P7-08 out of scope — not run. |

## Notes

- p7's R2-P7-01 network pair (`entities/M-101.md` + `metrics/cycle_time_s.md` 404s) reproduced for `M-101`; same handler serves all `[[entities/…]]`/`[[metrics/…]]` links (identical code path, single click suffices for the verdict).
- R2-P7-03/R2-S3-06/R2-P7-08 numbers reproduced in both themes where applicable (library dark+light identical; settings dark; chat crop dark+light identical at 390).
- Raw CDP measurements retained in `%TEMP%\repro-p2-raw.json` and `%TEMP%\repro-chat390` run output; screenshots above are the filed proof.
- No temp data created (all actions read-only GETs + local UI state); no cleanup needed.
