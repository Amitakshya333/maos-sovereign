# D5 — MAOS Ring Platforms

Target grades: **Windows = demo-grade** (everything works and is rehearsed), **Linux = server-grade** (daemon, CLI, TUI and all tools; desktop overlay best-effort), **macOS = builds and passes CI, core features work**.

Each item below names the behaviour per OS, the fallback, and the automated test. "CI" means `.github/workflows/ci.yml` (3-OS matrix, no GPU). "Unit" tests use temp directories and need no GPU.

Contents: [Matrix](#matrix) · [P1 Global hotkey](#p1-global-hotkey) · [P2 Overlay window](#p2-overlay-window-transparency-and-always-on-top) · [P3 User folders](#p3-desktop-downloads-documents) · [P4 Trash](#p4-recycle-bin--trash) · [P5 SMTP credentials](#p5-smtp-credential-storage) · [P6 Sandbox tier](#p6-sandbox-tier) · [P7 File watching](#p7-file-watching) · [P8 Notifications](#p8-notifications) · [P9 File names and moves](#p9-file-names-paths-and-moves) · [P10 Netmon](#p10-netmon) · [P11 Mail sink](#p11-demo-mail-server-binary) · [P12 Scripts and CI jobs](#p12-scripts-and-ci-jobs)

---

## Matrix

| Item | Windows 10/11 | Linux X11 | Linux Wayland | macOS 13+ |
|---|---|---|---|---|
| Daemon, CLI, TUI, all Ring tools | ✓ | ✓ | ✓ | ✓ |
| Global hotkey | ✓ plugin | ✓ plugin | ✗ → DE shortcut runs `maos-sovereign-desktop --ring` | ✓ plugin, no permission prompt |
| Transparent overlay | ✓ | ✓ with a compositor, else opaque | ✓ | ✓ with `macOSPrivateApi` |
| Always on top | ✓ | ✓ | compositor decides → may not stay on top | ✓ |
| No taskbar entry | ✓ | ✓ (hint) | ✓ (hint) | overlay has no Dock icon; app keeps its one icon |
| Known folders | Known Folder API via `dirs` (OneDrive redirect followed) | XDG user-dirs via `dirs` | same | `~/Desktop` etc. via `dirs`; TCC prompt on first access |
| Trash | quarantine dir | quarantine dir | quarantine dir | quarantine dir |
| SMTP password store | DPAPI-sealed file | 0600 file | 0600 file | 0600 file |
| Sandbox tier | not used by Ring | not used | not used | not used |
| File watching | not used | not used | not used | not used |
| OS notification | ✓ toast | ✓ libnotify | ✓ | ✓ (permission prompt once) |
| Netmon "0 external" | ✓ | ✓ | ✓ | ✗ no implementation → shows "netmon unavailable" |
| Mailpit binary | `mailpit.exe` | `mailpit` | `mailpit` | `mailpit` |
| Installer with the overlay | NSIS, MSI (existing) | none (run from build) | none | none |

---

## P1 Global hotkey

Plugin: `tauri-plugin-global-shortcut` (Rust side only). Default `Ctrl+Shift+Space`; override with `[ring] hotkey` or env `MAOS_RING_HOTKEY`.

| OS | Behaviour | Fallback |
|---|---|---|
| Windows | `RegisterHotKey`. Fails if another app holds the combination | try `Ctrl+Alt+R`; then tray only (GUI.md G2.2) |
| Linux X11 | X key grab. Works on GNOME/KDE/XFCE under X11 | same chain |
| Linux Wayland | **Not possible** for an app to grab a global key; the plugin's registration fails or never fires. Detect with `XDG_SESSION_TYPE=wayland` and **skip registration** (do not show the failure notification). | The user binds a desktop-environment shortcut to the command `maos-sovereign-desktop --ring`. `tauri-plugin-single-instance` forwards `--ring` to the running app, which toggles the overlay. The tray item "Open Ring" also works. On first run under Wayland the shell prints this instruction to stderr and shows it once in the overlay's idle state |
| macOS | Carbon hotkey API. Needs **no** Accessibility permission (only event taps do). `Ctrl+Shift+Space` is free by default; `Cmd+Space` and `Ctrl+Space` are taken by Spotlight and input sources and must not be defaults | same chain |

Why not `Ctrl+Space` (the brief's suggestion): it switches the input method on Windows with more than one keyboard language installed and is autocomplete in most editors. The old Ring avoided it for this reason.

Tests:

| Test | Where |
|---|---|
| `hotkey_parse_accepts_default_and_fallback` — the two accelerator strings parse with the plugin's `Shortcut::from_str` | `desktop/src-tauri/src/main.rs` unit test, CI desktop job, 3 OSes |
| `wayland_session_skips_registration` — pure function `should_register_hotkey(env)` returns false for `XDG_SESSION_TYPE=wayland` | same |
| `second_instance_ring_arg_toggles` — pure function `parse_instance_args(["x","--ring"]) == InstanceAction::ToggleRing` | same |
| Real key press | manual smoke list, Windows only (GUI.md G9 item 10) |

---

## P2 Overlay window: transparency and always-on-top

| OS | Transparency | Always on top | Fallback |
|---|---|---|---|
| Windows | WebView2 transparent background works with `transparent(true)` + `decorations(false)` | ✓ | — |
| Linux X11 | Needs a compositing window manager. Without one the window background is black | ✓ | The shell appends `&opaque=1` to the overlay URL query when it cannot confirm compositing: `XDG_SESSION_TYPE=x11` **and** env `MAOS_RING_OPAQUE` is not `0`. Opaque is the X11 default; a user with a compositor sets `MAOS_RING_OPAQUE=0`. The page then uses a solid panel (GUI.md G6) |
| Linux Wayland | ✓ | Not guaranteed: Wayland has no always-on-top protocol for normal windows; GNOME ignores the request | Accept. The overlay is still reachable by the DE shortcut and the tray |
| macOS | Needs `"macOSPrivateApi": true` under `app` in `tauri.conf.json` and `tauri.bundle.conf.json`, and the `macos-private-api` feature on the `tauri` crate. This uses a private API; it rules out the Mac App Store, which is not a target | ✓; also `visible_on_all_workspaces` | If the feature flag breaks the macOS build, set `transparent(false)` under `#[cfg(target_os = "macos")]` and add `&opaque=1` |

All platforms: `prefers-reduced-transparency` forces the solid panel.

Tests:

| Test | Where |
|---|---|
| `overlay_url_appends_hash_and_opaque_flag` — pure function `overlay_url(base, opaque)` | `main.rs` unit test, CI desktop job |
| `ring_window_config_is_frameless_topmost_hidden` — pure function returning a `RingWindowSpec { decorations: false, always_on_top: true, skip_taskbar: true, visible: false, width: 480.0, height: 680.0 }` used by the builder | same |
| Shell crate compiles | CI desktop job: `cargo test` in `desktop/src-tauri` on the 3 OSes |
| Visual result | manual, Windows |

---

## P3 Desktop, Downloads, Documents

Resolution is done by `ring/roots.rs` with the `dirs` crate when a root is `"auto"`.

| OS | `desktop` | `downloads` | `documents` | Notes |
|---|---|---|---|---|
| Windows | `FOLDERID_Desktop` | `FOLDERID_Downloads` | `FOLDERID_Documents` | With OneDrive "Known Folder Move" these point inside `%OneDrive%`. `dirs` asks the shell, so the redirect is followed. Cloud-only files are placeholders: listing works; reading one makes the OneDrive client download it. That network use is by `OneDrive.exe`, not by the daemon's process tree. On an air-gapped machine the read fails with an I/O error, reported as `io_error` for that file |
| Linux | `XDG_DESKTOP_DIR` | `XDG_DOWNLOAD_DIR` | `XDG_DOCUMENTS_DIR` from `~/.config/user-dirs.dirs` | A headless server usually has none. `dirs` returns `None` → the root is dropped and listed in `missing_roots` |
| macOS | `~/Desktop` | `~/Downloads` | `~/Documents` | First access raises a TCC consent prompt attributed to the process that touches the folder (the `sovereign` daemon binary, or the terminal app when run from a shell). If the user refuses, the OS returns "Operation not permitted" → `io_error` with the hint `allow MAOS Sovereign under System Settings → Privacy & Security → Files and Folders` |

Rules for every OS:

- An explicit path in `[ring.roots]` always wins over `"auto"`.
- After resolution every root goes through `canonical_root(path, false)`. A root that is a symlink is rejected at startup (existing rule); a root whose folder is missing is dropped, not fatal.
- Two roots may not overlap each other (`paths_overlap`) — startup error naming both — except `workspace`, which may contain or be contained by another root, and `desktop`, `documents` and `downloads`, which may sit inside one another (Windows can keep Desktop inside Documents) but may not be the same folder; in those cases the longer path wins when mapping an absolute path back to a VPath.
- `workspace` is always `server.workspace_root`.
- Server use (Linux, no desktop folders): set explicit roots, for example `inbox = "/srv/ring/inbox"`.

Tests (`crates/sovereign-agent/tests/ring_fs_tests.rs`, CI, 3 OSes):

| Test | Asserts |
|---|---|
| `roots_explicit_paths_resolve_and_auto_missing_is_dropped` | explicit temp dirs resolve; a root pointing at a missing folder appears in `missing` and not in `available` |
| `roots_overlapping_data_dir_is_rejected` | error text contains `overlaps a protected directory` |
| `roots_overlapping_each_other_is_rejected` | error names both roots |
| `vpath_roundtrip_abs_to_vpath_and_back` | for a file in each root |
| `vpath_rejects_traversal_abs_unc_and_unknown_root` | four inputs, four errors |
| `auto_roots_do_not_panic_without_home` | with `HOME`/`USERPROFILE` unset the function returns, roots dropped |
| `windows_known_folder_matches_env_when_not_redirected` (`#[cfg(windows)]`) | `dirs::desktop_dir()` is a directory that exists |

---

## P4 Recycle bin / trash

**Decision: Ring does not use the OS recycle bin.** `trash_files` moves files to `<data_dir>/ring/quarantine/<journal_id>/<idx>__<name>` on every OS.

Why: one code path; undo is a plain move back; restoring from the Windows Recycle Bin or the macOS Trash programmatically is unreliable or impossible without scripting Finder; the quarantine is under `data_dir`, which no Ring tool can read.

| Concern | Handling |
|---|---|
| Quarantine on another volume than the file (Desktop on `D:`, OneDrive, a mounted share) | The move primitive falls back from `rename` to copy → fsync → verify SHA-256 → remove source (P9) |
| Disk space | No free-space pre-check (the standard library has no such call, and a crate for it is not justified). If a copy fails with "no space left", the partial destination file is removed, that op is `failed` with `io_error: not enough free space`, and **the batch stops** (remaining ops `skipped`). The source is untouched because it is removed only after the copy is verified. Ops already done are reported and undoable |
| Retention | purged after `undo_retention_days` at daemon start |
| The user wants the file back after purge | not possible; the done card and CLI say "kept for 14 days" next to every trash undo entry |
| OS trash as an option | not built. If asked for later: the `trash` crate, behind `[ring] trash = "os"` |

Tests (`ring_fs_tests.rs`, CI, 3 OSes):

| Test | Asserts |
|---|---|
| `trash_moves_to_quarantine_and_undo_restores_bytes` | original absent, quarantine copy has the journaled SHA-256, undo restores identical bytes |
| `trash_rejects_directories` | `invalid_input` |
| `retention_purge_removes_only_expired_quarantine` | a journal dated 15 days ago is purged and marked `expired`; one dated today is kept |
| `move_falls_back_to_copy_when_rename_fails` | uses a `FileHost` test double whose `rename` returns the cross-device error; destination has the bytes, source is gone |

---

## P5 SMTP credential storage

The demo mail server needs no password. Organisation servers do.

Stored as a sealed file next to the audit key (outside `data_dir`, in the directory `default_key_path_for_audit_dir` already uses), file name `ring-mail.secret`. Sealing reuses `crates/sovereign-safety/src/key_protect.rs`:

| OS | Protection | Tier |
|---|---|---|
| Windows | DPAPI (`CryptProtectData`, current user), same code path as the audit key | OS-protected |
| Linux | plain bytes in a file with mode `0600` in a `0700` directory | file fallback |
| macOS | same as Linux | file fallback |

Two new public functions in `key_protect.rs`:

```rust
/// Seal `secret` for the current user and write it to `path` (DPAPI on Windows, 0600 file elsewhere).
pub fn store_secret(path: &Path, secret: &[u8]) -> Result<()>;
/// Read and unseal a secret written by `store_secret`. `Ok(None)` when the file does not exist.
pub fn load_secret(path: &Path) -> Result<Option<Vec<u8>>>;
```

How the password gets there: `sovereign ring mail-password` — a hidden CLI action that reads the password from the terminal without echo (`console::Term::read_secure_line`) and calls `store_secret`. It is never read from `sovereign.toml`, an environment variable or a command-line argument.

At send time: if `smtp_username` is non-empty and no secret exists → `mail_unavailable: no SMTP password stored; run "sovereign ring mail-password"`.

Not built now (named so nobody assumes it): macOS Keychain and Linux Secret Service through the `keyring` crate. Upgrade when organisation mode ships.

Tests (`crates/sovereign-safety`, CI, 3 OSes): `store_secret_roundtrip`, `load_secret_missing_is_none`, `store_secret_file_is_0600` (`#[cfg(unix)]`), `stored_secret_is_not_plaintext` (`#[cfg(windows)]`: file bytes do not contain the secret).

---

## P6 Sandbox tier

Ring's tool catalogue has **no** `run_sandbox` and no `write_file`. No Ring step executes code. The sandbox tiers (AppContainer + JobObject on Windows, bwrap on Linux, none on macOS) are unchanged and still serve `/api/chat`.

Consequence per OS: none. Ring's safety on macOS does not depend on a sandbox that macOS lacks.

Delegating to `engineer` from Ring: the `engineer` bot's `ring_tools` list contains only read tools and `verify_calculation`; it cannot reach `run_sandbox` through Ring.

Test: `ring_catalogue_excludes_sandbox_and_write_file` (`ring_harness_tests.rs`, CI): for every bot, the resolved Ring catalogue contains neither name.

---

## P7 File watching

**Not used.** Ring has no file watcher and adds no watcher dependency.

Stale state is handled without one: every op is re-`stat`ed at apply time and fails with `conflict_changed` if size or mtime differ from the preview; undo checks size and SHA-256.

"What changed since last week" uses file modification times through `search_files`, not a watcher.

If live folder triggers are wanted later ("when a file lands in Downloads, file it"): the `notify` crate, with polling as the fallback on network shares. Not in scope.

Test: `apply_detects_file_changed_after_preview` (`ring_fs_tests.rs`, CI, 3 OSes).

---

## P8 Notifications

The daemon only emits a `notify` event. Each client shows it its own way.

| Client | Windows | Linux | macOS |
|---|---|---|---|
| Overlay / desktop app | `tauri-plugin-notification` toast (AUMID from the installer; from a dev build the toast shows the PowerShell app name, cosmetic) | libnotify through the plugin; needs a notification daemon, otherwise silently nothing | Notification Center; the OS asks permission once |
| CLI | terminal bell `\x07` + the `DONE` line | same | same |
| TUI | status-line message | same | same |
| Browser tab (web GUI without the shell) | none | none | none |

Fallback everywhere: the overlay's own state and the tray tooltip (`Ring: needs you` / `Ring: done`) are the signal if the OS toast does not appear.

Test: `notify_clips_title_and_body` — pure function used by `ring_notify` (CI desktop job).

---

## P9 File names, paths and moves

| Concern | Windows | Linux | macOS | Handling |
|---|---|---|---|---|
| Case sensitivity | insensitive | sensitive | insensitive by default | Conflict detection asks the file system (`symlink_metadata(dest)`), never compares strings |
| Reserved names (`CON`, `NUL`, `COM1`…) | invalid | valid | valid | Rejected on **all** OSes so a plan behaves the same everywhere |
| Forbidden characters `\ / : * ? " < > \|` | invalid | only `/` | only `/` (and `:` in Finder) | Rejected on all OSes for new names |
| Trailing dot or space | stripped by Win32 | valid | valid | Trimmed on all OSes |
| Path length | 260 without long-path support | 4096 | 1024 | `fs::canonicalize` returns `\\?\` verbatim paths on Windows, which pass the limit. A new file name is capped at 120 chars |
| Unicode normalisation | none | none | NFD on HFS+, preserved on APFS | Names are compared by the file system; handles avoid retyping names |
| Move across volumes | `rename` fails with `ERROR_NOT_SAME_DEVICE` | `EXDEV` | `EXDEV` | Detect with `ErrorKind::CrossesDevices`; fall back to copy → fsync → SHA-256 verify → remove source |
| File open in another program | sharing violation on move | move succeeds | move succeeds | That op fails with `io_error: file is in use`; the rest of the batch continues; the run ends `partial` |
| Read-only attribute | move works, delete of source after copy fails | — | — | Clear the read-only bit on the **copy source** only when the cross-volume fallback is used and restore it on the destination |
| Hidden / system files | attributes | dotfiles | dotfiles + flags | Skipped by `list_dir` and `search_files` on every OS (dot prefix; plus `FILE_ATTRIBUTE_HIDDEN`/`SYSTEM` on Windows via `std::os::windows::fs::MetadataExt::file_attributes`) |
| Symlinks / junctions | junctions, symlinks | symlinks | symlinks, aliases | Never listed, never followed (`symlink_metadata().file_type().is_symlink()`; junctions report as symlinks in Rust std) |
| Line endings in the repo | `core.autocrlf` warnings were seen on `git diff` | — | — | Workers do not change line-ending settings |

Tests (`ring_fs_tests.rs`, CI, 3 OSes): `conflict_is_renamed_never_overwritten`, `reserved_and_forbidden_names_rejected_on_every_os`, `hidden_and_symlink_entries_are_skipped`, `batch_continues_when_one_op_fails` (uses the `FileHost` test double), `long_file_name_is_capped`.

---

## P10 Netmon

| OS | State | Effect on Ring |
|---|---|---|
| Windows | implemented | The overlay, CLI and eval show and assert "0 external" |
| Linux | implemented | same |
| macOS | **not implemented** (`NetStatus::MonitorError("netmon unavailable on this OS")`) | The overlay and CLI show `netmon unavailable`; the eval skips the `netmon_clean` check on macOS and records `netmon=skipped` |

Mailpit runs as a child of the daemon, so it is inside the monitored process tree on Windows and Linux.

Test: `ring_eval` check `netmon_clean` on every task (EVAL.md E4).

---

## P11 Demo mail server binary

| OS | Asset | Location in the model pack |
|---|---|---|
| Windows x64 | `mailpit.exe` | `mail/mailpit.exe` |
| Linux x64 | `mailpit` | `mail/mailpit` |
| macOS arm64 | `mailpit` | `mail/mailpit` |

- One static Go binary per OS, no installer, no runtime. SHA-256 pinned in `sovereign.toml` and in `pack-manifest.json`; verified by `ShaCacheStore` before every start, like `llama-server`.
- Started by the daemon with explicit loopback binds for SMTP and the web UI, a database file under `<data_dir>/ring/mail/`, and the update check disabled. The exact flags are confirmed against the pinned binary's `--help` in RING-09 and recorded in `docs/ASSETS.md`.
- Supervised with the existing `ChildProcessGuard` (kill-on-close Job Object on Windows).
- If the binary is absent or `[ring.mail.demo_server]` is not set, the daemon starts nothing and uses whatever `smtp_host` says.
- Only Windows is rehearsed for the demo. Linux and macOS use the same code; CI does not download the binary and tests mail with an in-process fake SMTP listener.

Tests: `mail_smtp_transport_delivers_to_fake_listener` (an in-test TCP listener speaking minimal SMTP; CI, 3 OSes); `demo_server_sha_mismatch_refuses_start` (CI); live delivery to Mailpit in the eval (Windows, GPU box).

---

## P12 Scripts and CI jobs

Only `.ps1` scripts exist today. Ring adds one script in two forms.

| Script | Windows | Linux / macOS |
|---|---|---|
| `scripts/ring-eval.ps1` | ✓ primary | — |
| `scripts/ring-eval.sh` | — | ✓ same flags, same CSV; uses `flock` on `gpu.lock` when `RING_GPU_LOCK` is set |

CI additions (package RING-21), all without a GPU:

| Job | Matrix | Commands |
|---|---|---|
| `rust` (existing) | 3 OSes | unchanged; now also runs the Ring unit and scripted-model tests because they are ordinary `cargo test` targets |
| `web-gui` (existing) | 3 OSes | unchanged |
| `desktop` (new) | `ubuntu-22.04`, `macos-latest`, `windows-latest` | Linux only: `sudo apt-get update && sudo apt-get install -y build-essential pkg-config curl wget file libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev libx11-dev`. Then in `desktop/src-tauri`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` |
| `ring-eval-scripted` (new) | 3 OSes | `cargo test -p sovereign --test ring_eval -- scripted` (the eval runner with the scripted model; checks the harness, the fixtures and every check kind) |

The live eval (real model) runs only on the GPU box through `scripts/ring-eval.ps1`.
