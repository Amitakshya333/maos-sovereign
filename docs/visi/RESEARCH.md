# VISI Research (`JOSHKIM456/VISI`)

- **Source:** `https://github.com/JOSHKIM456/VISI` (read-only clone at `C:\maos-research\visi`, no install scripts run)
- **Commit SHA:** `a33c73865b6911dc2fb98b63017af10dca7442cb` (`2026-12-12 23:26:24 +0000`, `Show the npm install command for visi-react`)
- **Package:** `visi-react@0.2.0`
- **License gate:** **PASS — MIT** (`Copyright (c) 2026 joshkim456`). Single `LICENSE` file in repo root. Notice recorded in `web-gui/THIRD_PARTY_NOTICES.md`.

## What VISI Ships

- **Engine:** Procedural WebGL fragment-shader avatar renderer (`src/core/shader/{shader,ball-glsl,colour-glsl}.ts`, `src/core/gl.ts`, `src/core/render.ts`). No sprites, no external fonts, no audio, no runtime image assets. All `.webp`/`.gif` files live strictly under `.github/readme/` (docs only).
- **Components & API (`src/react/index.ts`):**
  - React: `<Visi visi={store} target framing still className style label />`, `useVisi(store)`.
  - Store: `createVisi({ figure, restingMood, ... })` with `feel()`, `accent()`, `listen()`, `setRestingMood()`, etc.
  - Vocabulary: 11 feelings (`calm`, `warm`, `curious`, `unsure`, `delighted`, `startled`, `angry`, `deflated`, `docile`, `disdainful`, `neutral`), activities, accents, 7 figures, 8 heads, 7 bodies, PAD mood coordinates.
- **Dependencies:** **Zero runtime npm dependencies.** `peerDependencies: { "react": "^18.0.0 || ^19.0.0" }` (compatible with `web-gui`'s `react@^18.3.1`). `devDependencies`: `@types/react`, `react`, `react-dom`, `typescript` only.

## Bundle Size & Vendoring Decision

- **Raw TS source:** **264,234 bytes across 26 files** in `src/core` + `src/react` (including `accents.ts` 52 KB, `shader.ts` 28 KB, `feelings.ts` 23 KB, `render.ts` 23 KB, `state.ts` 21 KB).
- **Decision: vendor only what we use** under `web-gui/src/vendor/visi/` (no new npm dependency, zero `package.json`/`package-lock.json` changes, fully offline). Keep MIT notice header + `// ported from joshkim456/VISI@a33c7386:<path>` on vendored files, and record in `web-gui/THIRD_PARTY_NOTICES.md`.
- Note: `src/react/visi.tsx` uses `.ts`/`.tsx` relative extensions; adjust imports only as needed for `web-gui`'s `tsc -b` + Vite 6 build, and lazy-load `<Visi>` if it adds meaningfully to the initial bundle chunk.

## Critical MAOS Integration Constraints

1. **Unconditional `requestAnimationFrame` loop (`src/core/render.ts:395-402`):** VISI calls `raf = requestAnimationFrame(frame)` unconditionally every frame — even when `still` is `true`, the tab/window is hidden, or the avatar is idle. **This violates our 0 % idle CPU rule (`NOTCH-V2-SPEC.md` & `VISI-BRIEF.md`).**
   - Required patch in the vendored `render.ts`: **stop scheduling `rAF`** whenever `document.hidden`, `still`/reduced-motion is active (render once on state change, then stop), or the animation has settled to idle (wake on `visi` store event, hover, pointer move, or explicit `wake()`).
2. **Browser WebGL context cap (~8–16 per tab):** Do **not** mount `<Visi>` WebGL canvases on every chat row or roster avatar simultaneously. Use WebGL `<Visi>` only on the primary Sovereign Island / Notch, RingOverlay hero/header, Dive active states, and empty/onboarding hero (at most 1–2 live WebGL contexts per view). Use lightweight CSS compositor animations (`transform`/`opacity`, paused when idle/hidden) for roster lists, hover affordances, reply arrival, and `"Worked for Xs"` rows.
3. **Graceful fallback & accessibility:** If WebGL fails (or software renderer is unavailable), fall back cleanly to the existing MAOS glyph/avatar (no blank boxes). Keep `prefers-reduced-motion` static/fade-only, visible focus, unchanged `aria-live`, and existing `docs/dive/CONTRACTS.md` §3 state names.
4. **No industry words:** Keep `scripts/check-industry-words.ps1` green.
