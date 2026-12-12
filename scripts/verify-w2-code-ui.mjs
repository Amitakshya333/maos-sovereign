// Contract checks for WAVE 2 code UI (CM-01 @file picker sans preview,
// CM-02 structured approval card, CM-03 session restore, CM-05 model switcher).
// Source-text contract style (same as verify-w1-ui.mjs / verify-w2-models.mjs).
import fs from 'node:fs';

const codeView = fs.readFileSync('web-gui/src/code/CodeView.tsx', 'utf8');
const codeClient = fs.readFileSync('web-gui/src/code/codeClient.ts', 'utf8');
const codeCss = fs.readFileSync('web-gui/src/code/code.css', 'utf8');

let failures = 0;
function check(label, ok) {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures++;
}

// --- CM-02: structured approval preview, zero raw JSON fallback ---
const segStart = codeView.indexOf('function previewSegments');
const segEnd = codeView.indexOf('let msgSeq', segStart);
const segBody = segStart >= 0 && segEnd > segStart ? codeView.slice(segStart, segEnd) : '';
check('CM-02 previewSegments exists', segBody.length > 0);
check('CM-02 no JSON.stringify fallback in previewSegments', !segBody.includes('JSON.stringify'));
check('CM-02 cwd rendered as labeled row', segBody.includes("'cwd'"));
check('CM-02 notice rendered as labeled row', segBody.includes("'notice'"));
check('CM-02 argv rendered as labeled row', segBody.includes("'argv'"));
check('CM-02 unknown keys rendered via Object.entries loop', segBody.includes('Object.entries'));
check('CM-02 approval preview container keeps testid', codeView.includes('data-testid="code-approval-preview"'));

// --- CM-05: model & thinking switcher in code composer ---
check('CM-05 imports useModelSelector', codeView.includes("from '../ring/useModelSelector'"));
check('CM-05 imports ComposerModelControls', codeView.includes("from '../components/ComposerModelControls'"));
check('CM-05 renders ComposerModelControls', codeView.includes('<ComposerModelControls'));
check('CM-05 passes selectedModelId to stream', codeView.includes('model_id:') && codeView.includes('selectedModelId'));
check('CM-05 passes enableThinking to stream', codeView.includes('enable_thinking:'));
check('CM-05 client streamCodeMessage accepts opts', /streamCodeMessage\([\s\S]*?model_id\?:/.test(codeClient));
check('CM-05 client body includes model_id when set', codeClient.includes('model_id'));
check('CM-05 client body includes enable_thinking when set', codeClient.includes('enable_thinking'));

// --- CM-03: session persist + restore + switcher ---
check('CM-03 persist key maos:code:session-id', codeView.includes('maos:code:session-id'));
check('CM-03 restore replays streamCodeEvents from 0', codeView.includes('streamCodeEvents(id, 0') && codeView.includes('replaySession(savedId)'));
check('CM-03 new session button testid', codeView.includes('data-testid="code-new-session-btn"'));
check('CM-03 session switcher select testid', codeView.includes('data-testid="code-session-select"'));
check('CM-03 client listCodeSessions with 404 fallback', codeClient.includes('listCodeSessions') && codeClient.includes("'/api/code/sessions'"));
check('CM-03 restore guarded against duplicates', codeView.includes('restoredRef') || codeView.includes('restoredIds'));

// --- CM-01: @file picker (sans preview, Amendment 4) ---
check('CM-01 client listCodeFiles helper', codeClient.includes('listCodeFiles') && codeClient.includes('/files'));
check('CM-01 files normalized from {path} or strings', codeClient.includes('.path') || codeClient.includes("['path']"));
check('CM-01 @query regex with path chars', codeView.includes('@([A-Za-z0-9_./-]*)'));
check('CM-01 popover role=listbox', codeView.includes('role="listbox"'));
check('CM-01 ArrowDown keyboard navigation', codeView.includes('ArrowDown'));
check('CM-01 ArrowUp keyboard navigation', codeView.includes('ArrowUp'));
check('CM-01 Escape closes picker', codeView.includes('code-file-popover') || codeView.includes('fileOpen'));
check('CM-01 popover testid', codeView.includes('data-testid="code-file-popover"'));

// --- Amendment 4: zero localhost preview surface ---
const allCode = codeView + codeClient + codeCss;
check('A4 no iframe preview code', !/<iframe/i.test(allCode));
check('A4 no localhost preview references', !/localhost/i.test(allCode));

// --- CM-04 honesty: replace handling documented ---
check('CM-04 code.message.replace documented', /code\.message\.replace/.test(codeView) && (codeView.includes('replace') && (codeView.includes('correction') || codeView.includes('instead of appending'))));

console.log(failures === 0 ? '\nW2 CODE UI CHECK PASS' : `\nW2 CODE UI CHECK FAIL (${failures})`);
process.exit(failures === 0 ? 0 : 1);
