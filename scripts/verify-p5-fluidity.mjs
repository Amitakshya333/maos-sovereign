// Contract + behavioral checks for Fix Wave 2 UI fluidity:
// B1 chat handoff provenance, B3/FL-01 steps layout + per-step errors,
// FL-02 jargon scrub, FL-03/05 usePinnedScroll + panel motion, B6 responsive.
import fs from 'node:fs';

function read(rel) {
  try { return fs.readFileSync(rel, 'utf8'); } catch { return ''; }
}

const chat = read('web-gui/src/views/ChatView.tsx');
const workspace = read('web-gui/src/ring/RingWorkspaceView.tsx');
const stepFeed = read('web-gui/src/ring/StepFeed.tsx');
const helpers = read('web-gui/src/ring/coworkerHelpers.ts');
const reducer = read('web-gui/src/ring/ringReducer.ts');
const overlay = read('web-gui/src/ring/RingOverlay.tsx');
const ringCss = read('web-gui/src/ring/ring.css');
const layoutCss = read('web-gui/src/styles/layout.css');
const hook = read('web-gui/src/hooks/usePinnedScroll.ts');

let failures = 0;
function check(label, ok) {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures++;
}
function cssBlock(css, selector) {
  const i = css.lastIndexOf(selector);
  if (i < 0) return '';
  const j = css.indexOf('}', i);
  return css.slice(i, j);
}

// --- B1: handoff prefers the user's prompt, never the bot checklist ---
const handoffAt = chat.indexOf('chat-send-coworkers-btn');
const handoffSlice = handoffAt >= 0 ? chat.slice(handoffAt, handoffAt + 900) : '';
check('B1 handoff prefers latest USER message', handoffSlice.includes("m.sender === 'user'"));
check('B1 handoff never falls back to bot text', !handoffSlice.includes("m.sender === 'bot'"));

// --- B3/FL-01: wrap-safe rows + per-step errors ---
check('FL-01 .cw-worked-step wraps', cssBlock(ringCss, '.cw-worked-step {').includes('flex-wrap: wrap'));
check('FL-01 .cw-mini-btn never wraps text', cssBlock(ringCss, '.cw-mini-btn {').includes('white-space: nowrap'));
check('FL-01 .cw-step-err-detail full-row', cssBlock(ringCss, '.cw-step-err-detail {').includes('flex: 1 1 100%'));
check('B3 reducer captures per-step error', reducer.includes('step_errors') && reducer.includes('p.error?.message'));
check('B3 helpers carry per-step error', helpers.includes('step_errors') && helpers.includes('error?: string'));
check('B3 workspace shows per-step error first', workspace.includes('s.error ||'));

// --- FL-02: jargon scrub ---
check('FL-02 helpers export plainToolLabel', helpers.includes('export function plainToolLabel'));
check('FL-02 helpers export plainStepLabel', helpers.includes('export function plainStepLabel'));
check('FL-02 helpers export plainProgressText', helpers.includes('export function plainProgressText'));
check('FL-02 StepFeed uses plainToolLabel', stepFeed.includes('plainToolLabel(') && !stepFeed.includes('`${name} ${args_summary}`'));
check('FL-02 buildPlainActivitySteps scrubs result_summary', helpers.includes('plainStepLabel(f.result_summary'));

let plainToolLabel = null, plainStepLabel = null, plainProgressText = null;
try {
  ({ plainToolLabel, plainStepLabel, plainProgressText } = await import('../web-gui/src/ring/coworkerHelpers.ts'));
} catch (err) {
  console.log('IMPORT_FAIL', err instanceof Error ? err.message : String(err));
}
check('FL-02 helpers import', [plainToolLabel, plainStepLabel, plainProgressText].every((f) => typeof f === 'function'));
if (typeof plainStepLabel === 'function') {
  check('FL-02 read_document summary -> plain label',
    plainStepLabel('read_document: The artifact:/art_docx_x1 is a .docx file about budgets.', 'read_document') === 'Read a document');
  check('FL-02 ask_agent never shown raw', !/ask_agent/.test(plainStepLabel('ask_agent: delegated to analyst', 'ask_agent')));
  check('FL-02 clean summary preserved', plainStepLabel('Moved 3 files to Reports.', 'write_file') === 'Moved 3 files to Reports.');
}
if (typeof plainProgressText === 'function') {
  const scrubbed = plainProgressText('Selecting structured steps from constrained catalogue (8 options).');
  check('FL-02 catalogue narration scrubbed', !/catalogue/i.test(scrubbed) && scrubbed.length > 0);
  check('FL-02 clean prose untouched', plainProgressText('Checking your Downloads folder.') === 'Checking your Downloads folder.');
}

// --- FL-03/05: usePinnedScroll + wiring + panel motion ---
check('FL-03 hook file exists', hook.length > 0);
check('FL-03 hook 48px threshold', hook.includes('48'));
check('FL-03 hook ResizeObserver follow', hook.includes('ResizeObserver'));
check('FL-03 hook reduced-motion aware', hook.includes('prefers-reduced-motion'));
check('FL-03 hook returns pinned API', hook.includes('jumpToBottom') && hook.includes('containerRef') && hook.includes('onScroll') && hook.includes('isPinned'));
check('FL-03 ChatView uses hook', chat.includes('usePinnedScroll'));
check('FL-03 ChatView drops chatSending scroll override', !chat.includes('pinnedToBottomRef.current || chatSending'));
check('FL-03 Workspace uses hook on feed', workspace.includes('usePinnedScroll'));
check('FL-03 Overlay uses hook', overlay.includes('usePinnedScroll'));
check('FL-05 steps panel transition', cssBlock(ringCss, '.cw-steps-panel {').includes('transition'));

// --- B6: responsive overflow + preview strip ---
const media900 = layoutCss.slice(layoutCss.indexOf('@media (max-width: 900px)'));
const rosterAt = media900.indexOf('.bot-roster-list');
check('B6 chat roster strip wraps (no h-overflow)', rosterAt >= 0 && media900.slice(rosterAt, rosterAt + 400).includes('flex-wrap: wrap'));
check('B6 thread tab button can shrink', cssBlock(ringCss, '.cw-thread-tab-btn {').includes('min-width: 0'));
check('B6 contact preview strips markdown', workspace.includes('stripMarkdownSyntax') && workspace.includes('cw-contact-preview'));

console.log(failures === 0 ? '\nP5 FLUIDITY CHECK PASS' : `\nP5 FLUIDITY CHECK FAIL (${failures})`);
const exitCode = failures === 0 ? 0 : 1;
process.exitCode = exitCode;
// Force-exit after a tick: avoids an intermittent libuv teardown assertion
// on Windows when the type-stripped module graph is still draining.
setTimeout(() => process.exit(exitCode), 20);
