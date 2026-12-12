// TDD contract + helper verification for Fix Wave 4/4 (p5):
// - B5: CodeView user prompt replay (code.user.message / turn_started prompt) + dedupe + mid-turn cancel prune
// - FL-03/B6: CodeView pin-aware scroll (48px threshold + approval arrival) + 900x700 header layout
// - B4: RoutinesView Markdown run summaries + run.error surfaced without double "failed"
// - B6: CompanyVaultView stripped Markdown backlink snippets
import fs from 'node:fs';

function read(rel) {
  return fs.readFileSync(rel, 'utf8');
}

const codeView = read('web-gui/src/code/CodeView.tsx');
const codeCss = read('web-gui/src/code/code.css');
const routinesView = read('web-gui/src/ring/RoutinesView.tsx');
const vaultView = read('web-gui/src/ring/CompanyVaultView.tsx');

let failures = 0;
function check(label, ok) {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures++;
}

// 1. B5: Session replay user prompts + dedupe + mid-turn cancel empty assistant prune
check(
  'B5 handleEvent handles code.user.message',
  codeView.includes("case 'code.user.message'"),
);
check(
  'B5 handleEvent handles optional prompt on code.turn.started',
  /case 'code\.turn\.started'[\s\S]{0,600}(d\.prompt|d\.user_message)/.test(codeView),
);
check(
  'B5 tracks seen user turns by turn_id / pending local prompt to prevent duplicates',
  codeView.includes('seenUserTurnsRef') && codeView.includes('livePendingUserRef'),
);
check(
  'B5 resetTranscript clears user turn tracking',
  /resetTranscript[\s\S]{0,450}seenUserTurnsRef[\s\S]{0,120}livePendingUserRef/.test(codeView),
);
check(
  'B5 cancel prunes empty assistant message bubbles',
  /const cancel = useCallback[\s\S]{0,450}setMsgs[\s\S]{0,180}role !== 'assistant'\s*\|\|\s*m\.text\.trim/.test(codeView),
);
check(
  'B5 code.turn.completed also prunes empty assistant message bubbles (e.g. cancelled replay)',
  /case 'code\.turn\.completed'[\s\S]{0,450}setMsgs[\s\S]{0,180}role !== 'assistant'\s*\|\|\s*m\.text\.trim/.test(codeView),
);

// 2. FL-03 & B6: Pin-aware scroll (48px threshold + approval arrival) + 900x700 compact header
check(
  'FL-03 CodeView tracks pinnedToBottomRef with 48px threshold and onScroll',
  codeView.includes('pinnedToBottomRef') &&
    codeView.includes('<= 48') &&
    codeView.includes('onScroll={handleScroll}'),
);
check(
  'FL-03 approval arrival triggers single scroll-to-bottom',
  /approval\?\.approvalId/.test(codeView),
);
check(
  'B6 code.css has responsive <= 960px layout for .code-header / .code-repo-root / .code-session-select',
  /@media\s*\(max-width:\s*960px\)[\s\S]{0,500}\.code-repo-root/.test(codeCss),
);
check(
  'B6 CodeView uses compact basename label inside session switcher',
  codeView.includes('compactRepoLabel') || codeView.includes('stripVerbatimPrefix') && /split\(\s*\/\[\\\\\/\]\//.test(codeView),
);

// 3. B4: RoutinesView Markdown run drawer & error display without double "failed"
check(
  'B4 RoutinesView imports MarkdownText',
  routinesView.includes("from '../components/MarkdownText'"),
);
check(
  'B4 RoutinesView renders non-empty run summary with MarkdownText',
  /<MarkdownText\s+text=\{summaryText\}/.test(routinesView) ||
    /<MarkdownText\s+text=\{runRow\.summary/.test(routinesView),
);
check(
  'B4 RoutinesView displays runRow.error when summary is empty (never duplicating runRow.status)',
  routinesView.includes('runRow.error') && !routinesView.includes('{runRow.summary || runRow.status}'),
);

// 4. B6: CompanyVaultView strips Markdown formatting from backlink preview snippets
check(
  'B6 CompanyVaultView defines cleanBacklinkSnippet helper and uses it for backlink preview',
  vaultView.includes('function cleanBacklinkSnippet') && vaultView.includes('cleanBacklinkSnippet(bl.snippet)'),
);

// Pure behavior test for cleanBacklinkSnippet when defined
const snippetFnMatch = vaultView.match(/function cleanBacklinkSnippet\(raw:\s*string\):\s*string\s*\{[\s\S]*?\n\}/);
if (snippetFnMatch) {
  const jsBody = snippetFnMatch[0]
    .replace('function cleanBacklinkSnippet(raw: string): string', 'function cleanBacklinkSnippet(raw)');
  const fn = new Function(`${jsBody}; return cleanBacklinkSnippet;`)();
  const sample = '# M-101 ## Daily notes - [[daily/2026-11-15]] **urgent** [open](http://x)';
  const cleaned = fn(sample);
  check(
    'B6 cleanBacklinkSnippet strips #, -, [[...]], **, and [text](url) cleanly',
    !cleaned.includes('#') &&
      !cleaned.includes('[[') &&
      !cleaned.includes(']]') &&
      !cleaned.includes('**') &&
      cleaned.includes('M-101') &&
      cleaned.includes('daily/2026-11-15') &&
      cleaned.includes('open'),
  );
} else {
  check('B6 cleanBacklinkSnippet function parseable', false);
}

console.log(failures === 0 ? '\nP5 CODE/ROUTINES CHECK PASS' : `\nP5 CODE/ROUTINES CHECK FAIL (${failures})`);
process.exit(failures === 0 ? 0 : 1);
