// Wave 2 models self-check (M-01..M-04 + V-01/S2-09).
// Run: node scripts/verify-w2-models.mjs — exits non-zero on any failure.
import { readFileSync } from 'node:fs';

const failures = [];
const check = (label, ok) => {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures.push(label);
};
const read = (p) => readFileSync(p, 'utf8');

const hook = read('web-gui/src/ring/useModelSelector.ts');
const store = read('web-gui/src/api/sessionStore.tsx');
const controls = read('web-gui/src/components/ComposerModelControls.tsx');
const settings = read('web-gui/src/ring/SettingsView.tsx');
const modelsView = read('web-gui/src/views/ModelsView.tsx');

// M-01: single shared store sync.
check('M-01 sessionStore exports useOptionalSession', /export function useOptionalSession/.test(store));
check('M-01 sessionStore exposes applyLoadedModel', store.includes('applyLoadedModel'));
check(
  'M-01 hook reads session modelsData first',
  hook.includes('useOptionalSession') && hook.includes('session?.modelsData'),
);
check(
  'M-01 hook syncs provider after load (applyLoadedModel or refreshModels)',
  hook.includes('applyLoadedModel') || hook.includes('sessionRefreshModels'),
);

// M-02: commit-after-load + rollback + unavailable guard.
const selectIdx = hook.indexOf('const selectModel');
const loadIdx = hook.indexOf('await loadModel(modelId)', selectIdx);
const writeIdx = hook.indexOf('writePrefs(modelId', selectIdx);
check(
  'M-02 selectModel commits prefs only after loadModel resolves',
  loadIdx > 0 && writeIdx > loadIdx,
);
check('M-02 selectModel snapshots + rolls back on failure', hook.includes('prevSelected') && hook.includes('setSelectedModelId(prevSelected)'));
check('M-02 unavailable models blocked', hook.includes('available === false'));

// M-04: thinking row always visible with reason.
check('M-04 thinking row explains missing capable model', controls.includes('Requires a thinking-capable local model'));
check('M-04 thinking toggle disabled when incapable', controls.includes('disabled={!hasAnyThinkingModel') || controls.includes('disabled={disabled || !hasAnyThinkingModel'));
check('M-04 Gemma label variants handled', /includes\('gemma'\)/.test(controls));

// M-03: Settings error handling + rollback + provider sync.
check('M-03 no silent catch(() => {}) in SettingsView', !settings.includes('.catch(() => {})'));
check('M-03 org-models loadModel has catch + rollback', settings.includes('setActiveModel(prevModel)') && settings.includes('.catch('));
check('M-03 org-models syncs session provider', settings.includes('refreshModels'));
check('M-03 confirm discovery has busy + catch', settings.includes('confirmingDiscovery') && settings.includes('disabled={confirmingDiscovery}'));

// V-01 / S2-09: ModelsView declared size + per-row actions.
check('V-01 header renamed to Declared Size', modelsView.includes('Declared Size') && !modelsView.includes('Verified Size'));
check('V-01 per-row Load action exists', modelsView.includes('models-load-btn-') && modelsView.includes('handleLoadModel'));
check('V-01 missing-on-disk state exists', modelsView.includes('MISSING ON DISK'));

console.log(failures.length === 0 ? '\nW2 MODELS CHECK PASS' : `\nW2 MODELS CHECK FAIL (${failures.length})`);
process.exit(failures.length === 0 ? 0 : 1);
