# MAOS Sovereign — Offline Installation & Model Pack Guide

This guide covers building the Windows desktop + daemon installer, assembling and verifying the standalone offline model pack, and running clean-profile offline E2E verification with zero network calls.

---

## 1. Architecture & Packaging Split

MAOS Sovereign separates the **application installer** (~14–21 MB) from the **model & runtime pack** (~16.2 GB):

- **Windows Installer (`MAOS Sovereign_0.1.0_x64-setup.exe` / `.msi`):**
  Bundles `maos-sovereign-desktop.exe` (Tauri v2 shell, `#![forbid(unsafe_code)]`, updater disabled), `sovereign.exe` sidecar beside the desktop executable, prebuilt `web-gui/dist/`, persona manifests in `bots/*.toml` (`lead`, `analyst`, `engineer`, `doc-writer`, `inspector`), Office templates (`assets/templates/base.docx`, `base.pptx`), and `sovereign.example.toml`.
  - Uses `webviewInstallMode = { type = "skip" }` in `desktop/src-tauri/tauri.bundle.conf.json` so neither installation nor startup performs network calls or downloads WebView2 bootstrappers.
  - **Prerequisites on target Windows host:** Windows 10/11 x64 with Microsoft Edge WebView2 Runtime already present (Windows 11 includes Evergreen WebView2; offline targets without it must pre-install the Microsoft Edge WebView2 Runtime separately).

- **Separate Model Pack (`dist/model-pack/` or custom `-OutDir`):**
  Stages large binary assets outside the app installer:
  - `gguf/`: `qwen2.5-coder-7b-instruct-q4_k_m.gguf`, `Qwen2.5-7B-Instruct-Q4_K_M.gguf`, `Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf`, `mmproj-F16.gguf`
  - `ocr/`: `pp-ocrv5_mobile_det.onnx`, `en_pp-ocrv5_mobile_rec.onnx`, `ppocrv5_en_dict.txt`
  - `embeddings/all-MiniLM-L6-v2/`: `model.onnx`, `tokenizer.json`
  - `pdfium/bin/`: `pdfium.dll`
  - `llama/` *(optional with `-IncludeLlamaRuntime`)*: `llama-server.exe` plus companion CUDA/GGML DLLs
  - Manifests & portable config: `pack-manifest.json`, `SHA256SUMS.txt`, `sovereign.pack.toml`

---

## 2. Building the Windows Installers (Offline)

Build prerequisites on the packaging workstation:
- Rust toolchain + `cargo-tauri` (`tauri-cli` 2.x)
- Node.js & npm (with `web-gui` dependencies cached in npm cache)
- Tauri Windows bundle tools under `%LOCALAPPDATA%\tauri\` (`NSIS\makensis.exe` and `WixTools314\{candle,light}.exe`)

Run:

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-windows.ps1
```

Options:
- `-Targets all|nsis|msi` (default `all`)
- `-OutDir <path>` (default `dist\windows\`)
- `-SkipWebGui` / `-SkipReleaseBuild`

Outputs under `dist\windows\`:
- `MAOS Sovereign_0.1.0_x64-setup.exe` (NSIS per-user installer)
- `MAOS Sovereign_0.1.0_x64_en-US.msi` (WiX MSI installer)
- `installers-manifest.json` (SHA-256 and byte sizes of built installers)

---

## 3. Staging the Separate Model Pack

Assemble a portable model pack directory using the verified paths and SHA-256 digests from local `sovereign.toml`, or `sovereign.example.toml` when no local config exists (see `docs/ASSETS.md`):

```powershell
# Portable copy (e.g. for USB / offline media transfer) + llama-server runtime DLLs:
pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-model-pack.ps1 `
  -OutDir D:\maos-model-pack `
  -Mode Copy `
  -IncludeLlamaRuntime `
  -VerifyWith .\target\release\sovereign.exe
```

For fast local staging on the same NTFS volume without duplicating ~16.2 GB on disk, pass `-Mode HardLink`:

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-model-pack.ps1 `
  -OutDir C:\maos-model-pack `
  -Mode HardLink `
  -IncludeLlamaRuntime `
  -VerifyWith .\target\debug\sovereign.exe
```

---

## 4. Installing & Configuring on an Offline Host

### Silent Install

- **NSIS per-user install (no admin elevation required):**
  ```powershell
  & ".\MAOS Sovereign_0.1.0_x64-setup.exe" /S /NS /D=C:\Users\Operator\AppData\Local\Programs\MAOS Sovereign
  ```
  *(Note: NSIS requires `/D=<path>` to be the last parameter and unquoted even when the path contains spaces.)*

- **WiX MSI install:**
  ```powershell
  # Per-machine install (elevated Administrator shell):
  msiexec.exe /i ".\MAOS Sovereign_0.1.0_x64_en-US.msi" /qn

  # Non-elevated administrative extraction into a standalone folder:
  msiexec.exe /a ".\MAOS Sovereign_0.1.0_x64_en-US.msi" /qn TARGETDIR="C:\Tools\MAOS Sovereign"
  ```

### Configuration Precedence & Installed Paths

`maos-sovereign-desktop.exe` automatically discovers `sovereign.toml` in order:
1. `SOVEREIGN_CONFIG` environment variable
2. `%MAOS_DATA_DIR%\sovereign.toml`
3. `%LOCALAPPDATA%\MAOS-Sovereign\sovereign.toml` (or `maos-sovereign\sovereign.toml`)
4. `<install_dir>\sovereign.toml` (beside `maos-sovereign-desktop.exe`)
5. Working-directory relative `sovereign.toml`

When `sovereign.exe` runs from an installed directory, omitted `[server]` resource paths (`web_gui_dist`, `bots_dir`, `templates_dir`) automatically fall back to `<exe_dir>\web-gui\dist`, `<exe_dir>\bots`, and `<exe_dir>\assets\templates`.

To configure an installed host from `sovereign.pack.toml` (or `sovereign.example.toml`):
1. Copy `sovereign.pack.toml` to `%LOCALAPPDATA%\MAOS-Sovereign\sovereign.toml` (or `<install_dir>\sovereign.toml` if writable).
2. Update relative asset paths (`./gguf/...`, `./ocr/...`, `./embeddings/...`, `./pdfium/bin`, `./llama/llama-server.exe`) to point to the extracted model-pack directory.
3. Set `[server].workspace_root` to a writable user workspace folder outside `data_dir`, `<install_dir>`, and `<pack_dir>` (for example `../MAOS-Workspace` in `sovereign.pack.toml` or `C:/Users/<user>/maos-workspace`; never `.` inside `%LOCALAPPDATA%\MAOS-Sovereign`). Leave `[server].data_dir` unset (defaults to `%LOCALAPPDATA%\MAOS-Sovereign`) or set it outside `workspace_root` and outside the read-only install directory.
4. Optionally configure `[server].ingest_roots` if ingesting read-only document folders outside `workspace_root` via GUI/HTTP.

---

## 5. Verifying Integrity with `sovereign verify-pack`

`sovereign verify-pack` reuses `sovereign_llm::ShaCacheStore` (`<data_dir>\sha256_cache.json`, keyed by canonical path, file size, and mtime) so repeated checks avoid re-hashing unchanged multi-GB GGUF files while still failing non-zero on missing files, byte-length mismatches, or SHA-256 mismatches:

```powershell
# Verify a standalone model pack directory (pack-manifest.json or SHA256SUMS.txt):
sovereign.exe verify-pack --pack-dir C:\maos-model-pack

# Verify an explicit manifest file:
sovereign.exe verify-pack --manifest C:\maos-model-pack\SHA256SUMS.txt --json

# Verify all configured assets in sovereign.toml ([runtime], [models.*], [pdf], [ocr], [embeddings]):
sovereign.exe --config "%LOCALAPPDATA%\MAOS-Sovereign\sovereign.toml" verify-pack
```

All commands exit `0` when all configured/required assets pass and exit non-zero on any missing, empty, or tampered asset.

---

## 6. Clean-Profile Offline Install E2E Verification

`scripts/offline-install-e2e.ps1` validates the built installer in an isolated temporary user profile (`USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `MAOS_DATA_DIR`, `SOVEREIGN_CONFIG`, `MAOS_AUDIT_KEY_DIR`) without touching `%LOCALAPPDATA%\MAOS-Sovereign` or `C:\maos\demo\industrial`:

```powershell
# Full clean-profile E2E (defaults to newest installer in dist\windows\ and -PackMode HardLink):
pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\offline-install-e2e.ps1

# Explicit installer path (NSIS .exe or WiX .msi):
pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\offline-install-e2e.ps1 `
  -InstallerPath ".\dist\windows\MAOS Sovereign_0.1.0_x64-setup.exe"
```

What the harness verifies:
1. Silent installer deployment (`maos-sovereign-desktop.exe`, `sovereign.exe`, `web-gui/dist/`, 5 `bots/*.toml`, `assets/templates/base.{docx,pptx}`, `sovereign.example.toml`).
2. Model pack staging via `scripts/package-model-pack.ps1` and two-pass `sovereign.exe verify-pack` (`--pack-dir` followed by `--config` confirming `sha256_cache.json` cache hits).
3. Installed CLI `ingest --no-vision C:\maos\demo\industrial`, `search "P-12 vibration"`, and `audit verify`.
4. Live installed `sovereign.exe daemon` HTTP checks (`/api/health`, `/api/status` `kb_mode == "hybrid"` & `audit_ok == true`, `/api/bots` 5 personas, `/api/netmon` `status == "clean"` with `0` external connections, `/api/kb/search`, `/api/audit/verify`, static GUI `/`, and `401`/`403` auth & ingest confinement).
5. `cargo test -p sovereign-netmon --offline` socket/canary tests and CPU-only `scripts/e2e.ps1` (skip with `-SkipRepoE2e`), followed by silent uninstall and temporary directory/registry cleanup.

---

## 7. Air-Gap Pre-Demo Network Checklist (Windows 11)

Before running an air-gapped demonstration:
1. **Disable external network interfaces (elevated Administrator PowerShell on Windows 11 Home/Pro), or enable Windows Airplane Mode / switch off hardware Wi-Fi and unplug Ethernet:**
   ```powershell
   # Run in an elevated Administrator PowerShell:
   Disable-NetAdapter -Name "Wi-Fi" -Confirm:$false
   # Re-enable after demo:
   Enable-NetAdapter -Name "Wi-Fi" -Confirm:$false
   ```
   *(On unelevated Windows 11 Home shells, `Disable-NetAdapter` and firewall rule changes require UAC elevation; `scripts/offline-install-e2e.ps1` detects and logs this prerequisite automatically.)*
2. **Stop any external local LLM daemons** (e.g., Ollama) so all inference runs strictly through MAOS Sovereign's supervised `llama-server.exe`.
3. **Verify zero external connections inside the app:** open the **Air-Gap & Audit Monitor** view in `web-gui` (or query `GET /api/netmon` with the session Bearer token) and confirm `net_status.status == "clean"` and `observations == []` (`0` external sockets across the daemon process tree).

---

## 8. Ring email (optional)

Ring can send and read mail through the Mailpit demo mail server, staged into the model pack with `scripts/package-model-pack.ps1 -MailpitBin <path>` (see `docs/ASSETS.md` for the pinned version and SHA-256).

Demo packaging enables Ring automatically: `package-model-pack.ps1` and `scripts/offline-install-e2e.ps1` default `-EnableRingDemo` to on, so `sovereign.pack.toml` and the installed `sovereign.toml` get `[ring] enabled = true`, `[ring.mail]` loopback/Mailpit settings, and `[ring.mail.demo_server]` (`bin` + verified `sha256`) with no manual edits. Pass `-EnableRingDemo:$false` for a pack without Ring. The repo `sovereign.example.toml` keeps `[ring] enabled = false` as the baseline non-demo default.

To enable mail manually in `sovereign.toml` instead:

```toml
[ring.mail]
enabled = true

[ring.mail.demo_server]
bin = "./mail/mailpit.exe"
sha256 = "<sha256 printed by package-model-pack.ps1>"
```

With `bin` set (`[ring.mail.demo_server]`), the daemon verifies the binary's SHA-256 and supervises Mailpit on loopback as a child process; without `bin`, the daemon starts nothing and connects to the configured `smtp_host` (if non-loopback `smtp_host` + STARTTLS/TLS is explicitly configured by an org admin, outbound mail reaches that configured relay after policy checks and explicit user approval).

In the bundled demo/Mailpit configuration, Mailpit keeps mail in memory only and listens on loopback only, so no mail ever leaves the machine.

---

## 9. Ring on Linux and macOS

Ring runs on Linux and macOS from a source build (there are no installers for these systems yet; the Windows NSIS/MSI installers are unchanged). What differs per system:

| Area | Linux | macOS |
|---|---|---|
| Tray icon | Yes, with an Open Ring item | Yes, with an Open Ring item |
| Global hotkey (Ctrl+Shift+Space) | X11 only; GNOME asks for permission the first time | Asks for permission the first time |
| Wayland hotkey | Not possible; bind a desktop shortcut to `maos-sovereign-desktop --ring` instead | n/a |
| Transparent overlay | Yes, except on old X11 setups without blur (then the shell falls back to an opaque page) | Yes |
| Notifications | Permission is automatic | The system asks once the first time Ring notifies |
| Second copy | Opening a second copy toggles the running overlay | Same |
| Netmon | Yes | Unavailable |

What does not work: installers for Linux and macOS, a global hotkey under Wayland, and netmon on macOS. Everything else in this guide (daemon, web GUI, model pack) works the same on all three systems.

