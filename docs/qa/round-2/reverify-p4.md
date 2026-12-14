# Round 2 cross-verification — Seat 2

Date: 2026-12-14 13:39 UTC  
Target: `http://127.0.0.1:17342`  
Browser: fresh headless Edge 159 process, unique temporary `--user-data-dir`, `--no-first-run`, `--disable-gpu-shader-disk-cache`. Loaded `assets/index-Brl-NskH.js`.  
Method: read-only UI/API verification plus the requested terminal ping. No source or Vault files were edited; no digest seed was run during this pass.

## Results

| ID | page/route | steps | expected | actual | severity | evidence |
| --- | --- | --- | --- | --- | --- | --- |
| R2-P7-01 | `#/vault` · `operations/daily/2026-11-15.md` | Open the daily note; inspect rendered text and `GET /api/vault/note?path=operations%2Fdaily%2F2026-11-15.md`. | No floating-point tails. | **PASS.** API and rendered note contain rounded values such as `82.55`, `81.23`, `95.3`, `81.67`, and `82.77`; no decimal run of 8 or more digits was found. | — | Note API returned 200. The full `content_md` check found no float-tail matches. |
| R2-P7-07 | `#/vault` · daily note backlinks | Open daily note and inspect rendered backlink cards. | Snake_case identifiers remain intact. | **PASS.** Backlink cards visibly preserve `cycle_time_s`, `head_temp_c`, and `reject_count`. | — | First card included `Metrics metrics/cycle_time_s metrics/head_temp_c metrics/reject_count`. |
| R2-P7-01/07 | `#/vault` · wikilinks, graph, backlinks | Inspect resolved links, click entity and metric wikilinks, compare daily-note graph edges and backlink sources. | Links open; graph and backlinks agree. | **PASS.** All seven distinct daily-note targets resolve (M-101..M-104 and the three metrics). Clicking M-101 selected `operations/entities/M-101.md`; clicking `cycle_time_s` selected `operations/metrics/cycle_time_s.md`. The graph has the same seven outgoing targets. Its five incoming sources exactly match API backlinks: four entity notes plus `operations/index.md`. | — | Note, graph, and backlinks APIs returned 200; both clicked pages rendered in the fresh Edge session. |
| P4-01 | `#/code` · Terminal, sample project | Run `ping -n 6 127.0.0.1`; while running, click the terminal output area and send Ctrl+C. | Input remains focused, `readOnly=true`, `disabled=false`; Ctrl+C in the panel cancels. | **PASS.** During the run `.code-terminal-input` reported `readOnly=true`, `disabled=false`, and focused. After Ctrl+C, the badge changed to `Cancelled (1)` and output ended with `^C Command cancelled.` | — | CWD showed the isolated `sample-proj` path. A ping reply streamed before cancellation; Stop button was not present afterward. |
| R2-P7-05 | `#/knowledge` · 1440×900 and 390×844 | Scan rendered text for `plant SOPs` and `P-12` at both viewport sizes. | Zero occurrences. | **PASS.** Both terms occurred 0 times at both viewport sizes. Document scroll width equaled viewport width at each size. | — | Body text scans at 1440×900 and 390×844. |
| R2-P7-06 | `#/evidence` · 1440×900 and 390×844 | Scan rendered text; inspect `.segmented-tabs` at both viewport sizes. | Zero legacy terms; tabs fit/wrap without horizontal clipping on mobile. | **PASS.** `plant SOPs` and `P-12` each occurred 0 times at both sizes. At 1440×900 all tabs fit in one row. At 390×844 the third tab wrapped to a second row; container `scrollWidth=366`, `clientWidth=366`, `overflow-x=visible`. The third tab's right edge was x=373, inside the 390 px viewport. | — | Mobile document `scrollWidth=390`; tab row height was 64 px and had no horizontal overflow. |

## Severity counts

| P0 | P1 | P2 |
| ---: | ---: | ---: |
| 0 | 0 | 0 |

All requested checks in this fresh-profile pass passed.
