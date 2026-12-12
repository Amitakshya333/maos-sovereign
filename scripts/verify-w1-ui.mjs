// Wave 1 UI self-check (S2-01 + M-07 client + T-01 guardrail).
// Run: node scripts/verify-w1-ui.mjs — exits non-zero on first failure list.
import { readFileSync } from 'node:fs';
import { sanitizeToolLeak } from '../web-gui/src/utils/sanitizeToolLeak.ts';

const failures = [];
const check = (label, ok) => {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures.push(label);
};

// --- Source assertions ---
const inbox = readFileSync('web-gui/src/ring/InboxView.tsx', 'utf8');
check(
  'InboxView does not force-prepend @coworker before startRun',
  !inbox.includes('`${selectedCoworker.id} ${text}`') &&
    !inbox.includes('@${selectedCoworker.id} ') &&
    inbox.includes('bot_id: selectedCoworker.id'),
);

const ringClient = readFileSync('web-gui/src/ring/ringClient.ts', 'utf8');
const clearIdx = ringClient.indexOf('export async function clearMemoryV2');
const clearBody = ringClient.slice(clearIdx, clearIdx + 1200);
check(
  'clearMemoryV2 has no loop-delete partial fallback',
  !clearBody.includes('lastJournalId') && !clearBody.includes('for (const id of ids)'),
);

// --- Sanitizer behaviour ---
const fenced = 'Before.\n\n```json\n{"name":"code_edit","arguments":{"path":"Main.java","new_text":"\'X\'"}}\n```\n\nAfter.';
const fencedOut = sanitizeToolLeak(fenced);
check('fenced leaked code_edit (with invalid escapes) stripped', !fencedOut.includes('code_edit') && fencedOut.includes('Tool call could not be formatted cleanly.') && fencedOut.includes('Before.') && fencedOut.includes('After.'));

const bare = 'I will read_document now: {"name":"read_document","arguments":{"path":"a.txt"}} done.';
const bareOut = sanitizeToolLeak(bare);
check('bare inline read_document stripped', !bareOut.includes('"read_document"') && !bareOut.includes('"arguments"') && bareOut.includes('Tool call could not be formatted cleanly.') && bareOut.includes('done.'));

const rust = 'Example:\n\n```rust\nfn main() { let s = serde_json::json!({"name": 1}); println!("{}", s); }\n```\n\nDone.';
check('legit Rust fence preserved', sanitizeToolLeak(rust) === rust);

const js = 'Use `JSON.stringify({name: "x"})` like:\n\n```js\nconst payload = JSON.stringify({name: "code_edit", arguments:{}});\nconsole.log(payload);\n```';
check('legit JS fence preserved', sanitizeToolLeak(js) === js);

const prose = 'The config {"name":"example","value":1} is documented.';
check('non-tool JSON prose preserved', sanitizeToolLeak(prose) === prose);

console.log(failures.length === 0 ? '\nW1 UI CHECK PASS' : `\nW1 UI CHECK FAIL (${failures.length})`);
process.exit(failures.length === 0 ? 0 : 1);
