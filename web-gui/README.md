# MAOS Sovereign Web GUI

Optical **Clear Liquid Glass + Liquid Metallic Chrome** operator workstation for the air-gapped `sovereign` daemon (`127.0.0.1:7341`) and Tauri desktop shell.

- **Zero external runtime dependencies**: pure React 18, TypeScript, CSS custom properties, WebGL2 shaders, procedural Canvas/SVG optics, and inline SVG iconography. Runs 100% offline inside bundled Tauri builds and loopback HTTP daemon assets with no CDNs or font requests.
- **Dual-theme parity**: crisp **Clear Obsidian Glass + Molten Mercury Chrome** (Dark default) and **Luminous Pearl Glass + Machined Obsidian Chrome** (Light mode), plus WCAG-safe `prefers-reduced-motion`, `prefers-reduced-transparency`, and `high-contrast` fallbacks.

---

## Architecture & File Map

| Module | Purpose |
| :--- | :--- |
| [src/components/LiquidGlassFilters.tsx](file:///C:/maos-sovereign/web-gui/src/components/LiquidGlassFilters.tsx) | Procedural Canvas-generated Snell's Law superellipse SDF displacement maps injected as `#lg-refract-panel` and RGB-dispersed `#lg-refract-chrome` SVG filters. |
| [src/components/OpticalBackdrop.tsx](file:///C:/maos-sovereign/web-gui/src/components/OpticalBackdrop.tsx) | GPU-driven WebGL2 liquid metallic chrome surface (`chromeSurface`, Fresnel reflection, thin-film crest dispersion, and architectural studio hairline grid) with automatic Canvas2D fallback and reduced-motion static frame support. |
| [src/components/LiquidChromeMark.tsx](file:///C:/maos-sovereign/web-gui/src/components/LiquidChromeMark.tsx) | Custom inline SVG hexagonal prism & sculpted liquid-chrome node emblem (including favicon match in `index.html`). |
| [src/components/TelemetryCharts.tsx](file:///C:/maos-sovereign/web-gui/src/components/TelemetryCharts.tsx) | Real-data-only SVG `VramChromeGauge`, dot-matrix `AuditActivityMatrix`, and `SegmentedAllocationBar` bound strictly to live `/api/*` daemon responses. |
| [src/components/ThemeContext.tsx](file:///C:/maos-sovereign/web-gui/src/components/ThemeContext.tsx) | Dual Light/Dark (`light` \| `dark` \| `high-contrast`) controller synced across `localStorage`, `sessionStorage`, and `data-theme`. |
| [src/styles/theme.css](file:///C:/maos-sovereign/web-gui/src/styles/theme.css) | Optical tokens (`--surface`, `--glass-rim-highlight`, `--glass-caustic`, `--chrome-cta-bg`, `--chrome-anchor-bg`, `--refract-panel`, `--refract-chrome`). |
| [src/styles/layout.css](file:///C:/maos-sovereign/web-gui/src/styles/layout.css) | Workstation shell (`Header`, grouped `NavigationSidebar`, `ActivityBar`, `ContextDrawer`, `StatusBar`, divided `.kpi-strip`, responsive mobile/tablet docks). |

---

## What We Learned Building Clear Liquid Glass + Liquid Chrome

1. **Clear Liquid Glass is refraction + Fresnel edge highlights, NOT heavy blur.**
   - Traditional glassmorphism uses `backdrop-filter: blur(20px)` and high opacity fills (`0.7`), turning panels into milky frosted plastic.
   - Inspired by `iyinchao/liquid-glass-studio`, real Clear Liquid Glass keeps the **interior optical aperture crystal-clear** (`blur <= 0.35px`, `saturate(1.25)`) so underlying light and geometry stay razor-sharp, while applying **Snell-Descartes refraction (`n1=1.0 -> n2=1.48`) strictly along a narrow rounded-rect / squircle bevel SDF**. Text inside the lens sits over `R=128, G=128` (zero displacement) so typography stays 100% crisp.

2. **Clear glass looks invisible unless the backdrop has sculpted studio light to bend.**
   - Putting transparent `rgba(255,255,255,0.04)` panels over a flat uniform `#000000` background produces flat wireframe boxes because there are no luminance gradients or specular edges for the bevel SDF to refract.
   - Rendering a smooth, low-distraction WebGL2 **Liquid Metallic Chrome wave + architectural hairline grid** (`OpticalBackdrop.tsx`) provides authentic mercury ribbons and fine grid lines that visibly bend along the panel bezels without hurting foreground text contrast.

3. **Critical SVG `backdrop-filter` implementation pitfalls in Chromium / WebView2:**
   - Always set `colorInterpolationFilters="sRGB"` on `<filter>`. Leaving the default `linearRGB` shifts the `128` neutral midpoint in `feDisplacementMap`, causing the entire panel interior to drift diagonally by several pixels.
   - Generate displacement maps with a **smooth C1 meniscus squircle cross-section normalized by `maxBend`** (`Math.pow(Math.sin(u * PI/2), 1.35)`) rather than an unnormalized small angle or hard step edge: unnormalized slopes waste 60%+ of 8-bit `0..255` precision, while hard steps create 1px interior seam artifacts under `feDisplacementMap`.
   - Use `preserveAspectRatio="none"` with a crisp bevel (`256x192`, `bevelPx=13`, `scale=36` on panels and `224x72`, `bevelPx=12`, `scale=40/29/18` RGB prism split on docks/capsules) so panels show genuine Snell edge curvature while keeping ~90% of the reading aperture crystal-sharp (`R=128, G=128`).
   - **Never apply RGB `feDisplacementMap` (`url(#lg-refract-chrome)`) to elements clipped inside a horizontal `overflow-x: auto` container** (such as narrow mobile status strips): sampling across the scroll clip boundary causes 1px RGB fringe bleed along the clipped edge. Use soft `blur(0.4px) saturate(1.22)` with edge fade masks (`mask-image`) inside scrollable strips instead.
   - Use heavier overlay sheet material (`rgba(..., 0.90)` + `blur(16px)`) exclusively when a mobile navigation drawer floats *over* workspace text, while keeping all stationary workspace panels crystal-clear non-frosted glass (`blur <= 0.2px`).
   - Use `mask-composite: exclude` (`-webkit-mask: linear-gradient(#fff 0 0) content-box, linear-gradient(#fff 0 0); -webkit-mask-composite: xor;`) on `::before` pseudo-elements for razor-sharp `1px` diagonal Fresnel + prismatic rim catchlights without layout shift.

4. **Balancing Liquid Chrome contrast across BOTH Light Mode and Dark Mode:**
   - **Dark Mode**: Obsidian clear glass (`rgba(7, 11, 19, 0.30)`) over sculpted molten mercury studio folds and thin-film specular ridges, paired with bright **specular platinum-silver primary CTAs** (`#ffffff -> #9eadc2 -> #ffffff`) and crisp silver top caustics (`inset 0 1px 0.5px`).
   - **Light Mode**: Luminous alabaster pearl studio + warm upper-right champagne studio glow, clear crystal glass panels (`rgba(255, 255, 255, 0.24)` with `rgba(255,255,255,0.98)` top highlights + soft slate shadows), anchored by **machined dark obsidian liquid-chrome CTAs**, dark machined chrome user bubbles, and high-contrast dark telemetry cards (such as the Cockpit `Ledger Activity Matrix` and Audit `Ledger Category Density`).

5. **Production SaaS discipline beats visual gimmicks:**
   - Avoid fake/simulated sparklines or hardcoded KPI counts: every badge, VRAM ring percentage, segmented outcome bar, and dot-matrix column maps strictly to live daemon endpoints (`/api/health`, `/api/status`, `/api/audit`, `/api/kb/status`, `/api/models`, `/api/netmon`).
   - Unify desktop navigation into one non-duplicated rail (expandable grouped sidebar with shortcuts vs collapsed icon rail / mobile bottom dock) and keep `data-testid` hooks strictly unique in the active DOM.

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
