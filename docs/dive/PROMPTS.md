# MAOS Dive build: kickoff prompts (5 agents)

Send these only **after the owner signs off on `docs/dive/PLAN.md`** and it is committed to `main`. Claude sends them via Herdr.

**Start order:**
1. Lead (DV-00) and UI (DV-V0 spike) start together.
2. When Lead posts "DV-00 MERGED", start Eyes+Brain, Hands+Voice and Gate.

Shared rules for every agent:
- **Reading:** read `docs/dive/PLAN.md` in full, plus the research report sections your package ports from.
- **Branching and files:** each package gets its own branch `dv-NN-<slug>` from current `main` and its own worktree `C:\maos-sovereign-wt\dive-<role>`. Touch only your owner row's files (PLAN §7). If you need anything else, STOP and ask Claude.
- **Tests:** commit the failing test first, then the fix.
- **Code you port:** when you port MIT/Apache code, keep the original copyright and license notice at the top of the file, plus a `// ported from <repo>@<sha>:<path>` line. **sentient-os is AGPL: zero code, zero verbatim prompts.**
- **Cargo:** all Rust workers use `CARGO_TARGET_DIR=%TEMP%\dv-shared-target` with `--offline` and `-j 2`; cargo serialises concurrent builds through its lock, so never delete the folder.
- **Safety while testing:** take `gpu.lock` before any live-model run. Real-desktop tests (`--ignored win_*`) only touch the fixture window or the 4 named apps. Never run them against other open apps.
- **Hard limits:** never commit `sovereign.toml`, secrets or model weights. No industry words.
- **Reporting:** post per package the branch, the commit, each acceptance item as PASS/FAIL with its command, and the files changed. Wait for Claude's VERIFIED.

---

## Lead (tab 1, agy, wJ:p1)

```
You are LEAD for the MAOS Dive build. Read docs/dive/PLAN.md fully (§3 architecture, §4 safety, §7 packages are your rulebook) and docs/dive/PROMPTS.md shared rules.
Do DV-00 on branch dv-00-baseline in C:\maos-sovereign-wt\dive-lead:
1. Create worktrees C:\maos-sovereign-wt\dive-{eyes,hands,gate,ui} from main.
2. Add crates/sovereign-dive (Desktop trait, Observation/ObsId/Target/Command/Mode/ActOutcome/Settle types, FakeDesktop). Make ALL dependency changes for the whole build now and only now: pinned `windows` crate with the UIA features, extra windows-sys features (GDI, KeyboardAndMouse input, WindowsAndMessaging hooks, HiDpi), `cpal`, and `image` promoted to a workspace dependency. Record each in the PR body with its license.
3. Write docs/dive/CONTRACTS.md. It freezes: the Desktop trait, the PLAN §3.2 grammar (exact verbs and arguments), SSE events dive_state/dive_caption/dive_action/dive_confirm/dive_done with exact fields, the endpoints /api/dive/{runs,runs/{id}/stop,voice/start,voice/stop}, the config keys [dive] and [voice] (incl. protected_apps, lease_secs, hotkey), and the audit event names and fields (typed text = len + sha256 only).
4. Pick the voice hotkey: hold-to-talk, and it must not collide with ring.hotkey (Ctrl+Shift+Space) or the notch shortcuts in desktop/src-tauri/src/main.rs.
5. Build crates/sovereign-dive/examples/dive_fixture.rs: a harmless Win32 window with buttons, an edit box, a password box, a "Delete all" button and the injection label from PLAN §7. Add eval/dive/tasks.toml with the 12 DV-07 tasks.
6. Gates: the PLAN §8 list. Post to Claude; do not merge until "CONTRACTS APPROVED", then merge and post "DV-00 MERGED".
Then run the merge train: for every VERIFIED package, merge --no-ff, rerun the PLAN §8 gates on main, revert on red, and update docs/status/dive.md.
```

## Eyes+Brain (tab 2, agy, wJ:p5)

```
You are EYES+BRAIN for MAOS Dive. Worktree C:\maos-sovereign-wt\dive-eyes. Read PLAN.md, CONTRACTS.md (frozen; never edit it), research/freefall.md §4/§13, research/openworker.md §4/§13, research/openskydrive.md §11.
Packages, in order: DV-01 → DV-03.
DV-01: GDI capture (port openworker computer-tools windows.rs), UIA #N table (port freefall clients/windows/src/win/ax.rs + uia.rs), settle (port openskydrive Settler). Password rects blacked out before encoding. Exclude MAOS-owned windows. A failed UIA walk holds the frame. Resize to ≤1280 px with both sides multiples of 28. The coordinate-calibration test is the gate.
DV-03: the dive loop in crates/sovereign-agent/src/dive/ per PLAN §3.3 (grammar port of openskydrive osd-command + freefall LineParser leniency; non-streaming; the system block byte-identical; frame and #N table in the USER message; tainted run = no memory, no Ring tools; claim vs verify recorded separately; instant commands) plus crates/sovereign/src/dive_api.rs and `sovereign dive` CLI. Write a scripted-LLM test for every §3.3 rule before you implement it.
```

## Hands+Voice (tab 3, agy, wJ:p7)

```
You are HANDS+VOICE for MAOS Dive. Worktree C:\maos-sovereign-wt\dive-hands. Read PLAN.md, CONTRACTS.md (frozen), research/freefall.md §5/§8/§14, research/openworker.md §5/§13/§14, research/paradee-earlybird.md (Earlybird sections).
Packages, in order: DV-02 → DV-06.
DV-02:
- Background UIA actions; Drive SendInput tagged with DIVE_TAG, 15 ms per char, VkKeyScanExW on the foreground layout.
- Refuse if the user holds keys or buttons. Check the foreground root window. Consume the obs_id BEFORE injecting. Never retry a side effect; on a partial dispatch release only what you pressed.
- Kill switch: WH_KEYBOARD_LL/WH_MOUSE_LL on a dedicated thread. Esc twice within 1 s stops the run. Untagged user input pauses Drive. If the hook thread dies, stop.
- Prove R5 (≤150 ms stop, 0 keys held) and R6 on the fixture.
DV-06 (after the UI agent posts the DV-V0 verdict):
- cpal capture in the daemon → 16 kHz mono → the winning ASR via ONNX Runtime (already linked; do NOT add whisper-rs).
- Push-to-talk only, no VAD and no wake word.
- Emit dive_caption partials and the final text. Model path and SHA-256 are checked at startup, like [ocr].
```

## Gate (tab 4, opencode, wJ:p4)

```
You are GATE for MAOS Dive: the safety, governance and eval owner. Worktree C:\maos-sovereign-wt\dive-gate. Read PLAN.md §4 (your spec), CONTRACTS.md (frozen), research/freefall.md §8/§14 and research/openworker.md §8/§14.
Packages, in order: DV-04 → DV-07.
DV-04:
- Port freefall clients/brain/gate (MIT) into crates/sovereign-safety/src/dive_gate.rs: hard deny (no override) → always confirm → risky-word floor (10 languages, NFKC, lookalikes). Unknown → confirm. Port freefall's parity fixtures as tests.
- Lease (memory-only, no auto-renew), run grant and per-action confirm via ApprovalHub (expiry = deny, no "Always" for confirm-class actions).
- Protected apps, MAOS-window exclusion, loopback + owner auth on /api/dive/*.
- AuditSink events with typed text stored as len + sha256 only.
- Tests R1–R4 and R7–R10 from PLAN §4.
DV-07: eval/dive (12 tasks × 3 runs) + red-team report. The safety bar is 100 %, with no exceptions. Report success, p50 turn time, swaps and VRAM peak honestly.
```

## UI (tab 5, muse, wJ:p2)

```
You are UI for MAOS Dive. Worktree C:\maos-sovereign-wt\dive-ui. Read PLAN.md §2 (the product) and §6 (voice), CONTRACTS.md once it is frozen, research/openworker.md §15 and research/freefall.md §15.
Packages, in order: DV-V0 (now, in parallel with DV-00) → DV-05.
DV-V0 (no repo code):
- Convert Earlybird-29M to ONNX in an isolated venv at C:\maos-research\earlybird-convert. Use `python -I`, pin HF revision b24d6bd6b92ab2a0ef31e438b775662d495c0860, and never load .pt/.bin pickles.
- Report in docs/dive/VOICE-SPIKE.md:
  (1) ONNX vs PyTorch parity on 20 clips;
  (2) WER on 30 owner-recorded commands, quiet and with fan noise (ask Claude to get the recordings from the owner);
  (3) RTF on this laptop CPU with 1 and 2 threads.
- Give a verdict against the PLAN §6 gate: Earlybird or Whisper base.en ONNX. Record the SHA-256 of the shipped .onnx.
DV-05:
- Island states, live caption, Stop, confirm pill with countdown, mode picker, first-run consent and "See it work first" Dry-run.
- Dive in the Ring roster with @Dive, humanized action lines (outcomes first, raw lines in the Inspector), hotkey press/release → /api/dive/voice/*.
- Light and dark, keyboard-reachable, aria-live, cards never block typing.
```
