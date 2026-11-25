# CORE Status

Owned by CORE (Tab 1) in `C:\maos-sovereign-wt\core` on `dev/core`.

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
