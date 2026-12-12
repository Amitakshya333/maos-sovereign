// Contract checks for WAVE 2 W-01 UI half: 40px integrated titlebar,
// WindowControls, CommandOverlay quick switcher/palette, K-01/K-02
// shortcut fixes, popover anchor, reduced-motion (S2-15).
// Source-text contract style (same as verify-w2-code-ui.mjs).
import fs from 'node:fs';

function read(rel) {
  try { return fs.readFileSync(rel, 'utf8'); } catch { return ''; }
}

const header = read('web-gui/src/components/Header.tsx');
const app = read('web-gui/src/App.tsx');
const activityBar = read('web-gui/src/components/ActivityBar.tsx');
const ring = read('web-gui/src/ring/RingWorkspaceView.tsx');
const layoutCss = read('web-gui/src/styles/layout.css');
const tokensCss = read('web-gui/src/styles/tokens.css');
const windowControls = read('web-gui/src/components/WindowControls.tsx');
const commandOverlay = read('web-gui/src/components/CommandOverlay.tsx');

let failures = 0;
function check(label, ok) {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures++;
}

// --- WindowControls (Tauri global pattern, hidden in browser) ---
check('W-01 WindowControls.tsx exists', windowControls.length > 0);
check('W-01 uses __TAURI__ getCurrentWindow global', windowControls.includes('__TAURI__') && windowControls.includes('getCurrentWindow'));
check('W-01 hidden/no-op without Tauri bridge', /return null/.test(windowControls));
check('W-01 Minimize button aria-label', windowControls.includes('aria-label="Minimize"'));
check('W-01 Maximize/Restore button aria-label', /'Maximize'/.test(windowControls) && /'Restore'/.test(windowControls));
check('W-01 Close button aria-label', windowControls.includes('aria-label="Close"'));
check('W-01 Header renders WindowControls', header.includes('<WindowControls'));

// --- Integrated 40px topbar: drag regions, VRAM chip, quick chip, W-02 ---
check('W-01 header carries data-tauri-drag-region', header.includes('data-tauri-drag-region'));
check('W-01 interactive controls exempt from drag (false)', header.includes('data-tauri-drag-region="false"'));
check('W-01 VRAM chip testid', header.includes('data-testid="vram-chip"'));
check('W-01 VRAM chip honest unavailable state', header.includes('GPU Unavailable'));
check('W-01 quick switcher chip testid', header.includes('data-testid="quick-switcher-chip"'));
check('W-01 quick chip advertises Ctrl+K', header.includes('Ctrl+K'));
check('W-02 Authentication row actionable (focus-token event)', header.includes('maos:focus-token'));
check('W-01 app-shell flush top (no top padding)', /\.app-shell\s*\{[^}]*padding:\s*0\s/s.test(layoutCss));

// --- CommandOverlay + App wiring ---
check('W-01 CommandOverlay.tsx exists', commandOverlay.length > 0);
check('W-01 overlay testid', commandOverlay.includes('data-testid="command-overlay"'));
check('W-01 overlay input testid', commandOverlay.includes('data-testid="command-input"'));
check('W-01 palette action Switch model', commandOverlay.includes('Switch model'));
check('W-01 palette action New thread', commandOverlay.includes('New thread'));
check('W-01 palette action Toggle theme', commandOverlay.includes('Toggle theme'));
check('W-01 palette action Open settings', commandOverlay.includes('Open settings'));
check('W-01 palette action Copy window info', commandOverlay.includes('Copy window info'));
check('W-01 overlay ArrowDown navigation', commandOverlay.includes('ArrowDown'));
check('W-01 overlay Escape closes', commandOverlay.includes('Escape'));
check('W-01 App imports CommandOverlay', app.includes("from './components/CommandOverlay'"));
check('W-01 App renders CommandOverlay', app.includes('<CommandOverlay'));
check('W-01 App binds Ctrl+K switcher', app.includes("e.key.toLowerCase() === 'k'"));
check('W-01 App binds Ctrl+Shift+P palette', app.includes("e.key.toLowerCase() === 'p'"));

// --- K-01: Ring-local Ctrl+K rebound ---
check('K-01 Ring no longer binds plain Ctrl+K search', !/\(e\.ctrlKey \|\| e\.metaKey\) && e\.key\.toLowerCase\(\) === 'k'/.test(ring));
check('K-01 Ring search now Ctrl+Shift+F', ring.includes("e.key.toLowerCase() === 'f'") && ring.includes('e.shiftKey'));
check('K-01 Ring search placeholder updated', !ring.includes('Search (Ctrl+K)'));

// --- K-02: unique Alt+digit shortcuts in ActivityBar metadata ---
const shortcuts = [...activityBar.matchAll(/shortcut:\s*'(Alt\+\d)'/g)].map((m) => m[1]);
check('K-02 ActivityBar shortcuts unique', shortcuts.length === new Set(shortcuts).size && shortcuts.length > 0);
check('K-02 App Alt+digit binding is metadata-driven', app.includes('v.shortcut') || app.includes('.shortcut ==='));

// --- CSS fixes ---
check('CSS model popover opens upward (bottom anchor)', /\.cw-model-popover\s*\{[^}]*bottom:\s*calc\(100%/s.test(layoutCss));
check('S2-15 prefers-reduced-motion zeroes --dur-*', tokensCss.includes('@media (prefers-reduced-motion: reduce)') && tokensCss.includes('--dur-state: 0ms'));

console.log(failures === 0 ? '\nW2 W01 UI CHECK PASS' : `\nW2 W01 UI CHECK FAIL (${failures})`);
process.exit(failures === 0 ? 0 : 1);
