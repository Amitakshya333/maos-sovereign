// Contract + behavioral checks for post-merge integration polish:
// SOV-1 mail CIDR notice (types + Settings), Inbox model switcher wiring +
// brief note reset, sanitizeToolLeak code-fence guard.
import fs from 'node:fs';

const types = fs.readFileSync('web-gui/src/types.ts', 'utf8');
const settings = fs.readFileSync('web-gui/src/ring/SettingsView.tsx', 'utf8');
const inbox = fs.readFileSync('web-gui/src/ring/InboxView.tsx', 'utf8');
const sanitizerSrc = fs.readFileSync('web-gui/src/utils/sanitizeToolLeak.ts', 'utf8');

let failures = 0;
function check(label, ok) {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures++;
}

// --- SOV-1 types + Settings notice ---
check('SOV-1 DaemonStatus.mail_non_loopback_warning typed', types.includes('mail_non_loopback_warning?: string'));
check('SOV-1 SettingsView reads status from session', settings.includes('mail_non_loopback_warning') && /const \{[^}]*status/.test(settings));
check('SOV-1 SettingsView renders notice testid', settings.includes('data-testid="settings-mail-warning"'));
check('SOV-1 SettingsView notice gated on non-empty warning', settings.includes('status?.mail_non_loopback_warning'));

// --- Inbox model switcher + brief note reset ---
check('INBOX imports useModelSelector', inbox.includes("from './useModelSelector'") || inbox.includes('from "../ring/useModelSelector"'));
check('INBOX imports ComposerModelControls', inbox.includes("from '../components/ComposerModelControls'"));
check('INBOX renders ComposerModelControls', inbox.includes('<ComposerModelControls'));
check('INBOX startRun passes model_id from selector', inbox.includes('model_id: modelSel.selectedModelId'));
check('INBOX startRun passes enable_thinking from selector', inbox.includes('enable_thinking: modelSel.enableThinking'));
check('INBOX brief note cleared on server persist', inbox.includes("res.persisted === 'local'") && inbox.includes('setBriefPersistNote(null)'));

// --- sanitizeToolLeak fence guard (behavioral, real module) ---
check('SANITIZER masks fences before bare-span scan', sanitizerSrc.includes('FENCE'));
let sanitizeToolLeak = null;
try {
  ({ sanitizeToolLeak } = await import('../web-gui/src/utils/sanitizeToolLeak.ts'));
} catch (err) {
  console.log('IMPORT_FAIL', err instanceof Error ? err.message : String(err));
}
check('SANITIZER module imports', typeof sanitizeToolLeak === 'function');

if (typeof sanitizeToolLeak === 'function') {
  const NOTE = 'Tool call could not be formatted cleanly.';
  const bare = sanitizeToolLeak('Run it {"name":"read_document","arguments":{"path":"a.txt"}} now please.');
  check('SANITIZER bare tool leak stripped', bare.includes(NOTE) && !bare.includes('read_document'));

  const fencedCode = 'Example:\n```ts\nconst payload = {"name":"read_document","arguments":{"path":"a.txt"}};\nsend(payload);\n```\nDone.';
  const fencedOut = sanitizeToolLeak(fencedCode);
  check('SANITIZER fenced JSON in code preserved', fencedOut.includes('const payload = {"name":"read_document","arguments":{"path":"a.txt"}};') && fencedOut.includes('send(payload);'));

  const fenceOnly = sanitizeToolLeak('Before\n```json\n{"name":"read_document","arguments":{"path":"a.txt"}}\n```\nAfter');
  check('SANITIZER fence-only tool JSON hidden', fenceOnly.includes(NOTE) && !fenceOnly.includes('"arguments"'));

  const plainFence = sanitizeToolLeak('Config:\n```json\n{"theme":"dark","level":3}\n```\nEnd.');
  check('SANITIZER plain fenced JSON preserved', plainFence.includes('{"theme":"dark","level":3}'));

  const mixed = sanitizeToolLeak('Leak {"name":"write_file","args":{"path":"x"}} outside.\n```js\nconst o = {"a":1};\n```');
  check('SANITIZER mixed: outside stripped, fence kept', !mixed.includes('write_file') && mixed.includes('const o = {"a":1};'));
}

console.log(failures === 0 ? '\nP5 POLISH CHECK PASS' : `\nP5 POLISH CHECK FAIL (${failures})`);
process.exit(failures === 0 ? 0 : 1);
