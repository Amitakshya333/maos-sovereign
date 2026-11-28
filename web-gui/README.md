# MAOS Sovereign Web GUI

Architectural operator workstation with a **Clear Liquid Glass side navigation rail** for the air-gapped `sovereign` daemon (`127.0.0.1:7341`) and Tauri desktop shell.

- **Zero external runtime dependencies**: pure React 18, TypeScript, CSS custom properties, procedural Canvas/SVG Snell refraction optics on the side navigation rail, and inline SVG iconography. Runs 100% offline inside bundled Tauri builds and loopback HTTP daemon assets with no CDNs or font requests.
- **Dual-theme parity**: crisp **Dark Carbon** (default) and **Daylight Studio** (light mode) workspaces paired with a crystal-clear optical **Clear Liquid Glass** side navigation rail (`NavigationSidebar` & compact `ActivityBar`), plus WCAG-safe `prefers-reduced-motion`, `prefers-reduced-transparency`, and `high-contrast` fallbacks.

---

## Architecture & File Map

| Module | Purpose |
| :--- | :--- |
| [src/components/LiquidGlassFilters.tsx](file:///C:/maos-sovereign/web-gui/src/components/LiquidGlassFilters.tsx) | Procedural Canvas-generated Snell's Law superellipse SDF displacement maps injected as `#lg-refract-sidebar` and `#lg-refract-rail` strictly for the side navigation Clear Liquid Glass rails. |
| [src/components/BrandMark.tsx](file:///C:/maos-sovereign/web-gui/src/components/BrandMark.tsx) | Minimal geometric hexagonal emblem (matching inline favicon in `index.html`). |
| [src/components/TelemetryCharts.tsx](file:///C:/maos-sovereign/web-gui/src/components/TelemetryCharts.tsx) | Real-data-only SVG `VramGauge`, dot-matrix `AuditActivityMatrix`, and `SegmentedAllocationBar` bound strictly to live `/api/*` daemon responses. |
| [src/components/ThemeContext.tsx](file:///C:/maos-sovereign/web-gui/src/components/ThemeContext.tsx) | Dual Light/Dark (`light` \| `dark` \| `high-contrast`) controller synced across `localStorage`, `sessionStorage`, and `data-theme`. |
| [src/styles/theme.css](file:///C:/maos-sovereign/web-gui/src/styles/theme.css) | Surface, semantic status, and side-rail Clear Liquid Glass design tokens (`--surface`, `--side-glass-bg`, `--side-glass-rim`, `--refract-sidebar`). |
| [src/styles/layout.css](file:///C:/maos-sovereign/web-gui/src/styles/layout.css) | Workstation shell (`Header`, Clear Liquid Glass `NavigationSidebar` / `ActivityBar`, unified `ChatView` composer, `ContextDrawer`, `StatusBar`, divided `.kpi-strip`, responsive mobile/tablet layout). |

---

## Local Verification & Commands

```bash
# Install (only needed on dev setup; zero runtime network deps)
cd c:\maos-sovereign\web-gui
npm ci

# Build production offline bundle (also checked by scripts/e2e.ps1 & CI)
npm run build

# Run local mock daemon for standalone frontend testing
npm run mock
# In another shell:
npm run dev
# Open http://localhost:5173/?token=demo-token
```
