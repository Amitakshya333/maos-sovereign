import test from 'node:test';
import assert from 'node:assert/strict';

import {
  CODE_LAYOUT_STORAGE_KEY,
  CODE_SHORTCUTS,
  COMPOSER_SLASH_COMMANDS,
  DEFAULT_CODE_LAYOUT,
  DIFF_MAX_LINES,
  MAX_PTY_TABS,
  buildExplorerTree,
  canAddPtyTab,
  computeLineDiff,
  detectAtMentionTrigger,
  detectSlashTrigger,
  extractAtMentions,
  flattenVisibleExplorerTree,
  formatCodeModelBadge,
  formatTerminalContext,
  getCodeResponsiveMode,
  getComposerAvailability,
  insertMentionChip,
  loadCodeLayout,
  matchCodeShortcut,
  matchSlashCommands,
  mergeComposerContextFiles,
  nextPtyShellTitle,
  openBottomTab,
  parseCargoProblems,
  parseLeadingSlashCommand,
  parseProblemsOutput,
  parseTscProblems,
  rankMentionCandidates,
  removeMentionChip,
  resetBottomHeight,
  resetLeftWidth,
  resetRightWidth,
  resizeBottomPanel,
  resizeLeftPanel,
  resizeRightPanel,
  saveCodeLayout,
  stripAnsi,
  summarizeToolSteps,
  toggleActivityTab,
  toggleBottomPanel,
  toggleLeftSidebar,
} from './codeWorkspaceModel.ts';

test('@file trigger, open-tab-first ranking, fuzzy match, and chip insert/remove', () => {
  const trigger = detectAtMentionTrigger('please inspect @mai', 19);
  assert.deepEqual(trigger, { query: 'mai', start: 15, end: 19 });

  // Email address mid-word should not open @file autocomplete
  assert.equal(detectAtMentionTrigger('email dev@example.com', 21), null);

  const files = [
    'crates/sovereign/src/lib.rs',
    'crates/sovereign/src/main.rs',
    'web-gui/src/code/CodeComposer.tsx',
    'web-gui/src/code/CodeView.tsx',
    'docs/README.md',
  ];

  // Active open tab comes first even before exact/shorter matches
  const ranked = rankMentionCandidates(files, 'main', {
    openPaths: ['crates/sovereign/src/main.rs', 'docs/README.md'],
    activePath: 'crates/sovereign/src/main.rs',
  });
  assert.equal(ranked[0].path, 'crates/sovereign/src/main.rs');
  assert.equal(ranked[0].isOpen, true);

  // Empty query offers open tabs first cleanly
  const openFirst = rankMentionCandidates(files, '', {
    openPaths: ['docs/README.md', 'web-gui/src/code/CodeView.tsx'],
    activePath: 'web-gui/src/code/CodeView.tsx',
  });
  assert.equal(openFirst[0].path, 'web-gui/src/code/CodeView.tsx');
  assert.equal(openFirst[0].isOpen, true);
  assert.equal(openFirst[1].path, 'docs/README.md');
  assert.equal(openFirst[1].isOpen, true);

  // Fuzzy subsequence matching finds CodeComposer via 'ccmp'
  const fuzzy = rankMentionCandidates(files, 'ccmp');
  assert.equal(fuzzy[0].path, 'web-gui/src/code/CodeComposer.tsx');

  // Insert & remove chips
  const checkTrigger = detectAtMentionTrigger('check @mai please', 10);
  assert.ok(checkTrigger);
  const inserted = insertMentionChip(
    'check @mai please',
    [],
    checkTrigger,
    'crates/sovereign/src/main.rs',
  );
  assert.deepEqual(inserted.chips, ['crates/sovereign/src/main.rs']);
  assert.equal(inserted.text, 'check please');
  assert.equal(inserted.text.includes('@mai'), false);

  const insertedSecond = insertMentionChip(
    'check @main.rs',
    ['crates/sovereign/src/main.rs'],
    { start: 6, end: 14 },
    'crates\\sovereign\\src\\main.rs',
  );
  assert.equal(insertedSecond.chips.length, 1);

  assert.deepEqual(extractAtMentions('@main.rs explain @docs/README.md'), [
    'main.rs',
    'docs/README.md',
  ]);
  assert.deepEqual(removeMentionChip(['crates/sovereign/src/main.rs', 'docs/README.md'], 'crates/sovereign/src/main.rs'), [
    'docs/README.md',
  ]);
});

test('/command detection, filtering, parsing, and disabled composer reasons', () => {
  assert.deepEqual(
    COMPOSER_SLASH_COMMANDS.map((c) => c.command),
    ['/new', '/run', '/test', '/explain', '/fix', '/clear'],
  );

  assert.deepEqual(detectSlashTrigger('/ex', 3), { query: 'ex', start: 0, end: 3 });
  assert.equal(detectSlashTrigger('src/main.rs', 11), null);

  const matched = matchSlashCommands('ex');
  assert.equal(matched[0].id, 'explain');

  const clearMatched = matchSlashCommands('cl');
  assert.equal(clearMatched[0].id, 'clear');

  const parsed = parseLeadingSlashCommand('/run cargo test --offline');
  assert.equal(parsed?.command.id, 'run');
  assert.equal(parsed?.rest, 'cargo test --offline');

  const noFolder = getComposerAvailability({ hasRoot: false });
  assert.equal(noFolder.disabled, true);
  assert.equal(noFolder.canSend, false);
  assert.equal(noFolder.reason, 'Pick a folder first');

  const nonAdmin = getComposerAvailability({ hasRoot: true, isAdmin: false });
  assert.equal(nonAdmin.disabled, true);
  assert.ok(nonAdmin.reason && nonAdmin.reason.length > 0);

  const ok = getComposerAvailability({ hasRoot: true, isAdmin: true, enabled: true });
  assert.equal(ok.disabled, false);
  assert.equal(ok.canSend, true);
  assert.equal(ok.reason, null);
});

test('panel layout defaults, persistence, clamping, toggling, and double-click resets', () => {
  assert.equal(DEFAULT_CODE_LAYOUT.activityTab, 'explorer');
  assert.equal(DEFAULT_CODE_LAYOUT.leftWidth, 260);
  assert.equal(DEFAULT_CODE_LAYOUT.rightWidth, 420);
  assert.equal(DEFAULT_CODE_LAYOUT.bottomHeightPct, 32);
  assert.equal(DEFAULT_CODE_LAYOUT.bottomOpen, false);
  assert.equal(DEFAULT_CODE_LAYOUT.bottomTab, 'terminal');

  // Toggle activity rail icon: active collapses to null, new tab switches
  let layout = toggleActivityTab(DEFAULT_CODE_LAYOUT, 'explorer');
  assert.equal(layout.activityTab, null);
  layout = toggleActivityTab(layout, 'search');
  assert.equal(layout.activityTab, 'search');
  layout = toggleLeftSidebar(layout);
  assert.equal(layout.activityTab, null);
  layout = toggleLeftSidebar(layout);
  assert.equal(layout.activityTab, 'explorer');

  // Clamping & min rightWidth = 340
  layout = resizeLeftPanel(layout, 999);
  assert.equal(layout.leftWidth, 480);
  layout = resizeRightPanel(layout, 200);
  assert.equal(layout.rightWidth, 340);
  layout = resizeBottomPanel(layout, 90);
  assert.equal(layout.bottomHeightPct, 75);

  // Opening bottom tab enables panel
  layout = openBottomTab(layout, 'problems');
  assert.equal(layout.bottomOpen, true);
  assert.equal(layout.bottomTab, 'problems');
  layout = toggleBottomPanel(layout);
  assert.equal(layout.bottomOpen, false);

  // Double-click reset helpers
  layout = resetLeftWidth(layout);
  layout = resetRightWidth(layout);
  layout = resetBottomHeight(layout);
  assert.equal(layout.leftWidth, 260);
  assert.equal(layout.rightWidth, 420);
  assert.equal(layout.bottomHeightPct, 32);

  // Persistence round-trip with in-memory storage mock
  const store = new Map();
  const mockStorage = {
    getItem: (k) => store.get(k) ?? null,
    setItem: (k, v) => store.set(k, v),
  };
  saveCodeLayout({ ...layout, activityTab: 'history', rightWidth: 460 }, mockStorage);
  assert.ok(store.has(CODE_LAYOUT_STORAGE_KEY));
  const restored = loadCodeLayout(mockStorage);
  assert.equal(restored.activityTab, 'history');
  assert.equal(restored.rightWidth, 460);
});

test('parseCargoProblems and parseTscProblems parse real multi-line diagnostics', () => {
  const cargoOutput = [
    '\u001b[1m\u001b[31merror[E0308]\u001b[0m: mismatched types',
    '  --> crates\\sovereign\\src\\main.rs:42:17',
    '   |',
    '42 |     let port: u16 = "17342";',
    '   |                     ^^^^^^^ expected `u16`, found `&str`',
    '',
    'warning[dead_code]: function `legacy_helper` is never used',
    '  --> crates/sovereign-agent/src/lib.rs:108:4',
    '   |',
    '108 | fn legacy_helper() {}',
    '',
    'error: could not compile `sovereign` (bin "sovereign") due to 1 previous error; 1 warning emitted',
  ].join('\n');

  const cargoProblems = parseCargoProblems(cargoOutput);
  assert.equal(cargoProblems.length, 2);
  assert.deepEqual(
    {
      source: cargoProblems[0].source,
      severity: cargoProblems[0].severity,
      code: cargoProblems[0].code,
      message: cargoProblems[0].message,
      file: cargoProblems[0].file,
      line: cargoProblems[0].line,
      col: cargoProblems[0].col,
    },
    {
      source: 'cargo',
      severity: 'error',
      code: 'E0308',
      message: 'mismatched types',
      file: 'crates/sovereign/src/main.rs',
      line: 42,
      col: 17,
    },
  );
  assert.equal(cargoProblems[1].severity, 'warning');
  assert.equal(cargoProblems[1].file, 'crates/sovereign-agent/src/lib.rs');
  assert.equal(cargoProblems[1].line, 108);
  assert.equal(cargoProblems[1].col, 4);

  const tscOutput = [
    'src/code/CodeView.tsx(128,15): error TS2345: Argument of type \'string\' is not assignable to parameter of type \'number\'.',
    'src/code/CodeComposer.tsx(45,7): error TS2322: Type \'number\' is not assignable to type \'string\'.',
    'src/code/CodeDiffView.tsx:19:5 - error TS6133: \'unused\' is declared but its value is never read.',
  ].join('\n');

  const tscProblems = parseTscProblems(tscOutput);
  assert.equal(tscProblems.length, 3);
  assert.equal(tscProblems[0].source, 'tsc');
  assert.equal(tscProblems[0].file, 'src/code/CodeView.tsx');
  assert.equal(tscProblems[0].line, 128);
  assert.equal(tscProblems[0].col, 15);
  assert.equal(tscProblems[0].code, 'TS2345');
  assert.match(tscProblems[0].message, /Argument of type/);
  assert.equal(tscProblems[2].code, 'TS6133');
  assert.equal(tscProblems[2].line, 19);

  const combined = parseProblemsOutput(`${cargoOutput}\n${tscOutput}`);
  assert.equal(combined.length, 5);
});

test('computeLineDiff handles insertions, deletions, context, and 5001-line tooLarge guard', () => {
  const before = ['fn main() {', '    let a = 1;', '    let b = 2;', '}'].join('\n');
  const after = ['fn main() {', '    let a = 1;', '    let c = 3;', '    println!("{c}");', '}'].join('\n');

  const diff = computeLineDiff(before, after);
  assert.equal(diff.tooLarge, false);
  assert.deepEqual(
    diff.lines.map((l) => [l.kind, l.oldLine, l.newLine, l.text]),
    [
      ['ctx', 1, 1, 'fn main() {'],
      ['ctx', 2, 2, '    let a = 1;'],
      ['del', 3, null, '    let b = 2;'],
      ['add', null, 3, '    let c = 3;'],
      ['add', null, 4, '    println!("{c}");'],
      ['ctx', 4, 5, '}'],
    ],
  );
  assert.equal(diff.stats.additions, 2);
  assert.equal(diff.stats.deletions, 1);
  assert.equal(diff.hunks.length, 1);

  assert.equal(DIFF_MAX_LINES, 5000);
  const largeDoc = new Array(5001).fill('let x = 1;').join('\n');
  const guarded = computeLineDiff(largeDoc, `${largeDoc}\nlet y = 2;`);
  assert.equal(guarded.tooLarge, true);
  assert.equal(guarded.beforeLines, 5001);
});

test('summarizeToolSteps groups consecutive reads and formats test runs + keyboard map covers spec', () => {
  const groups = summarizeToolSteps([
    { callId: 'c1', tool: 'read_file', path: 'src/main.rs', ok: true, bytes: 400 },
    { callId: 'c2', tool: 'read_file', path: 'src/lib.rs', ok: true, bytes: 800 },
    { callId: 'c3', tool: 'code_read_file', path: 'Cargo.toml', ok: true, bytes: 300 },
    {
      callId: 'c4',
      tool: 'run_command',
      command: 'cargo test',
      ok: true,
      failedCount: 0,
      durationMs: 4200,
    },
  ]);

  assert.equal(groups.length, 2);
  assert.equal(groups[0].label, 'Read 3 files');
  assert.equal(groups[0].count, 3);
  assert.equal(groups[0].totalBytes, 1500);
  assert.equal(groups[1].label, 'Ran cargo test · 0 failed · 4.2s');
  assert.equal(groups[1].status, 'ok');

  assert.deepEqual(
    CODE_SHORTCUTS.map((s) => s.keys),
    ['Ctrl+P', 'Ctrl+Shift+F', 'Ctrl+`', 'Ctrl+L', 'Ctrl+N', 'Ctrl+S', 'Ctrl+W', 'Ctrl+B', 'Ctrl+J', 'Ctrl+Enter'],
  );
  assert.equal(matchCodeShortcut({ key: 'p', ctrlKey: true }), 'quick-open');
  assert.equal(matchCodeShortcut({ key: 'F', ctrlKey: true, shiftKey: true }), 'search-files');
  assert.equal(matchCodeShortcut({ key: '`', ctrlKey: true }), 'toggle-terminal');
  assert.equal(matchCodeShortcut({ key: 'Enter', ctrlKey: true }), 'approve-change');
});

test('buildExplorerTree nests folders sorted A-Z ahead of files A-Z and auto-expands when filtered', () => {
  const files = [
    'README.md',
    'Cargo.toml',
    'web-gui/src/App.tsx',
    'src/main.rs',
    'src/lib.rs',
    'crates/core/mod.rs',
    'src/nested/helper.rs',
  ];

  const tree = buildExplorerTree(files, '');
  // Folders first sorted A-Z: crates, src, web-gui; then files sorted A-Z: Cargo.toml, README.md
  assert.deepEqual(
    tree.map((n) => `${n.kind}:${n.name}`),
    ['folder:crates', 'folder:src', 'folder:web-gui', 'file:Cargo.toml', 'file:README.md'],
  );

  const srcNode = tree[1];
  assert.equal(srcNode.kind, 'folder');
  assert.deepEqual(
    srcNode.children.map((n) => `${n.kind}:${n.name}`),
    ['folder:nested', 'file:lib.rs', 'file:main.rs'],
  );

  // Collapsing 'src' hides its nested children when unfiltered
  const collapsed = new Set(['src']);
  const visibleCollapsed = flattenVisibleExplorerTree(tree, collapsed, false);
  assert.equal(
    visibleCollapsed.some((row) => row.node.path.startsWith('src/')),
    false,
  );
  assert.equal(
    visibleCollapsed.some((row) => row.node.path === 'src' && row.expanded === false),
    true,
  );

  // Active filter auto-expands matching branches even if collapsed
  const filteredTree = buildExplorerTree(files, 'helper');
  const visibleFiltered = flattenVisibleExplorerTree(filteredTree, collapsed, true);
  assert.deepEqual(
    visibleFiltered.map((row) => row.node.path),
    ['src', 'src/nested', 'src/nested/helper.rs'],
  );
  assert.equal(visibleFiltered[0].expanded, true);
});

test('getCodeResponsiveMode maps all 4 viewport breakpoints accurately', () => {
  assert.equal(getCodeResponsiveMode(390), 'single-pane');
  assert.equal(getCodeResponsiveMode(760), 'single-pane');
  assert.equal(getCodeResponsiveMode(761), 'agent-drawer');
  assert.equal(getCodeResponsiveMode(1024), 'agent-drawer');
  assert.equal(getCodeResponsiveMode(1025), 'side-overlay');
  assert.equal(getCodeResponsiveMode(1280), 'side-overlay');
  assert.equal(getCodeResponsiveMode(1281), 'desktop');
  assert.equal(getCodeResponsiveMode(1366), 'desktop');
  assert.equal(getCodeResponsiveMode(1920), 'desktop');
});

test('mergeComposerContextFiles merges pinned and @-mentioned same file into one chip cleanly', () => {
  const merged = mergeComposerContextFiles(
    ['Cargo.toml', '.\\src\\lib.rs'],
    ['Cargo.toml', 'src/main.rs', './src/lib.rs'],
  );
  assert.deepEqual(merged, [
    { path: 'Cargo.toml', pinned: true, mentioned: true },
    { path: 'src/lib.rs', pinned: true, mentioned: true },
    { path: 'src/main.rs', pinned: false, mentioned: true },
  ]);
});

test('formatCodeModelBadge provides consistent single source across Auto and explicit selection', () => {
  assert.equal(formatCodeModelBadge({ selectedModelId: null, residentModelId: null }), 'Auto');
  assert.equal(
    formatCodeModelBadge({ selectedModelId: null, residentModelId: 'qwen2.5-coder-7b-instruct' }),
    'Auto · Qwen Coder 7B',
  );
  assert.equal(
    formatCodeModelBadge({ selectedModelId: 'gemma-4-27b-it', residentModelId: 'qwen2.5-coder-7b-instruct' }),
    'Gemma 4 27B',
  );
});

test('stripAnsi removes CSI, OSC titles, and ConPTY CRLF sequences for problem parsing', () => {
  const noisy = [
    '\u001b]0;MINGW64:/c/repo\u0007',
    '\u001b[1;31merror[E0308]\u001b[0m: mismatched types\r',
    '  \u001b[36m-->\u001b[0m src/lib.rs:12:5\r',
    '\u001b[31msrc/app.ts(7,3): error TS2322: Type string is not assignable to number.\u001b[0m\r',
  ].join('\n');

  const cleaned = stripAnsi(noisy);
  assert.equal(cleaned.includes('\u001b'), false);
  assert.equal(cleaned.includes('\r'), false);
  assert.equal(cleaned.includes('MINGW64'), false);

  const problems = parseProblemsOutput(noisy);
  assert.equal(problems.length, 2);
  assert.equal(problems[0].file, 'src/lib.rs');
  assert.equal(problems[0].line, 12);
  assert.equal(problems[1].file, 'src/app.ts');
  assert.equal(problems[1].code, 'TS2322');
});

test('formatTerminalContext prefers selection and falls back to last 200 buffer lines', () => {
  const lines = Array.from({ length: 250 }, (_, i) => `\u001b[32mline-${i + 1}\u001b[0m`).join('\n');
  const fromBuf = formatTerminalContext({
    selection: '',
    bufferText: `${lines}\n\n`,
    cwd: 'C:\\repo\\app',
    statusLabel: 'exit 0',
  });
  assert.equal(fromBuf.includes('Terminal output (C:\\repo\\app · exit 0):'), true);
  assert.equal(fromBuf.includes('line-50\n'), false);
  assert.equal(fromBuf.includes('line-51'), true);
  assert.equal(fromBuf.includes('line-250'), true);
  assert.equal(fromBuf.includes('\u001b'), false);

  const fromSel = formatTerminalContext({
    selection: '  \u001b[31merror: custom selection\u001b[0m  ',
    bufferText: lines,
    cwd: 'C:\\repo\\app',
    statusLabel: 'running',
  });
  assert.equal(fromSel.includes('error: custom selection'), true);
  assert.equal(fromSel.includes('line-250'), false);
  assert.equal(formatTerminalContext({ selection: '   ', bufferText: '\n\n' }), '');
});

test('PTY multi-shell tab limit enforces max 3 shells cleanly', () => {
  assert.equal(MAX_PTY_TABS, 3);
  const tabs = [{ title: 'Shell 1' }, { title: 'Shell 2' }];
  assert.equal(canAddPtyTab(tabs), true);
  assert.equal(nextPtyShellTitle(tabs), 'Shell 3');
  const full = [...tabs, { title: 'Shell 3' }];
  assert.equal(canAddPtyTab(full), false);
  assert.equal(nextPtyShellTitle([{ title: 'Shell 1' }, { title: 'Shell 3' }]), 'Shell 2');
});

test('rankMentionCandidates ranks primary manifests ahead of lockfiles unless lock is queried', () => {
  const files = ['Cargo.lock', 'desktop/src-tauri/Cargo.lock', 'Cargo.toml', 'desktop/src-tauri/Cargo.toml'];
  const cargoHits = rankMentionCandidates(files, 'Cargo', {});
  assert.equal(cargoHits[0].path, 'Cargo.toml');
  assert.equal(cargoHits[1].path, 'desktop/src-tauri/Cargo.toml');
  const lockHits = rankMentionCandidates(files, 'Cargo.lock', {});
  assert.equal(lockHits[0].path, 'Cargo.lock');
});
