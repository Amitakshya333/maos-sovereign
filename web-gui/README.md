# MAOS Sovereign Web GUI ("Desk")

Offline-first React 18 + TypeScript operator workstation for the air-gapped `sovereign` daemon (`127.0.0.1:7341`) and Tauri desktop shell (`desktop/`).

- **Unified "Desk" design system**: matches the terminal Desk TUI (`crates/sovereign/src/tui/desk/`). Grey-scale surfaces (`--frame`, `--canvas`, `--surface`), single teal accent (`--accent` for lines/indicators, `--accent-fill` with `--accent-ink` for filled controls and user bubbles), 1 px hairline borders, Inter for prose, system monospace for facts/keys/status, and zero runtime CDN or font requests.
- **Three accessible themes**: `dark` (default), `light`, and `high-contrast`, all verified at **>= 4.5:1 WCAG AA contrast (0/54 failures)** and `prefers-reduced-motion` compliant.
- **Seven places plus Settings**: **Coworkers** (`Alt+1`), **Code** (`Alt+2`), **Inbox** (`Alt+3`), **Routines** (`Alt+4`), **Mail** (`Alt+5`), **Library** (`Alt+6`), **System** (`Alt+7`), and **Settings** (`Ctrl+,`). Every `#/<view>` route remains reachable.

## Architecture & File Map

| Module | Purpose |
| :--- | :--- |
| `src/styles/tokens.css` | Single source of truth for colors, typography, spacing, radii, shadows, and `--glass*` tokens across all 3 themes. |
| `src/styles/kit.css` + `src/components/kit.tsx` | Shared Desk primitives (`PageFrame`, `Button`, `IconButton`, `Input`, `Textarea`, `Select`, `Segmented`, `Switch`, `Tabs`, `Kbd`, `StatusDot`, `Badge`, `SectionLabel`, `Row`, `Card`, `Table`, `EmptyState`, `ErrorState`, `Skeleton`, `Popover`, `Menu`, `Modal`). |
| `src/styles/shell.css` + `src/components/{Header,IconRail,StatusBar,nav,CommandOverlay}.tsx` | Slim 36 px title bar with `ctrl k` search, 48 px icon rail, always-on 24 px status line (sovereignty badge, resident model, VRAM, `n need you`), and command palette. |
| `src/ring/` | Coworkers (`RingWorkspaceView` + `coworkers.css`), `InboxView`, `RoutinesView`, `MailView`, `ContactsView`, `LibraryView`, `CompanyVaultView`, `MemoryView`, `SettingsView`, `NotchWindow` (`notch.css`), `RingOverlay`, and `CoworkerAvatar` (20/28/40/64 px rounded-square identity frames). |
| `src/code/` | Code workspace (`CodeView`, `CodeComposer`, `CodeDiffView`, `CodeEditor`, `CodeTerminal`) with token-driven CodeMirror 6 and xterm.js themes across all 3 themes. |
| `src/views/` | `ApprovalsView`, `KnowledgeView`, `AuditView`, `ModelsView`, `MonitorView`, `ArtifactsView`, `EvidenceView`, `CockpitView` (`system.css`), and `ChatView` suite (`styles/chat.css`). |
| `src/dive/` + `src/visi/` | Floating Dive island (`dive.css`) and Visi face picker/motion sheets. |
| `src/components/TelemetryCharts.tsx` | Real-data-only SVG `VramGauge`, dot-matrix `AuditActivityMatrix`, and `SegmentedAllocationBar` bound to `/api/*` responses. |

## Verification & Local Commands

```bash
cd web-gui
npm ci
npm run build                                         # tsc -b && vite build
node --test                                           # 75 unit tests across *.test.mjs
pwsh -NoProfile -File ../scripts/check-industry-words.ps1
node ../scripts/check-gui-rules.mjs --strict <files>  # Rule-4 tokens + 54 WCAG AA checks

# Standalone mock daemon + dev server
npm run mock
npm run dev   # http://localhost:5173/?token=demo-token
```
