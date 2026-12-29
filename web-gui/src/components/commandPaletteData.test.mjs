// Node --test unit tests for shared Command Palette + Hub command field data/actions.
// Run: node --test src/components/commandPaletteData.test.mjs (from web-gui/)
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  APP_DESTINATIONS,
  KEYBOARD_SHORTCUTS,
  parseCoworkerHandoff,
  filterMentionCoworkers,
  buildQuickActions,
  buildPaletteItems,
  filterAndRankCommandItems,
  pauseEnabledRoutinesClientSide,
  resumePausedRoutinesClientSide,
} from './commandPaletteData.ts';

function spyFn(ret) {
  const fn = (...args) => {
    fn.calls.push(args);
    return typeof ret === 'function' ? ret(...args) : ret;
  };
  fn.calls = [];
  return fn;
}

test('@ mention lists coworkers and parses handoff prompt', () => {
  const contacts = [
    { id: 'analyst', name: 'Analyst', description: 'Reads files' },
    { id: 'doc_writer', name: 'Doc Writer', description: 'Drafts docs' },
    { id: 'monitor', name: 'Monitor', description: 'Checks telemetry' },
  ];

  const all = filterMentionCoworkers(contacts, '@');
  assert.equal(all.length, 3);

  const matched = filterMentionCoworkers(contacts, 'please @an');
  assert.deepEqual(matched.map((c) => c.id), ['analyst']);

  const handoff = parseCoworkerHandoff('@Analyst summarize Downloads', contacts);
  assert.deepEqual(handoff, {
    botId: 'analyst',
    botName: 'Analyst',
    prompt: 'summarize Downloads',
  });

  const nonHandoff = parseCoworkerHandoff('routines', contacts);
  assert.equal(nonHandoff, null);
});

test('typing "rout" ranks Routines destination and routine names high', () => {
  const routines = [
    { id: 'rt_1', title_sentence: 'Morning folder check', schedule: '08:30', enabled: true },
    { id: 'rt_2', title_sentence: 'Backup telemetry', schedule: '18:00', enabled: true },
  ];
  const deps = {
    onSelectView: spyFn(),
    onToggleTheme: spyFn(),
    onNewThread: spyFn(),
    onNewRoutine: spyFn(),
    onOpenSettings: spyFn(),
    onVerifyAudit: spyFn(),
    onUndoLast: spyFn(),
    onRunRoutineNow: spyFn(),
    onPauseAllRoutines: spyFn(),
    onResumePausedRoutines: spyFn(),
    onCopyWindowInfo: spyFn(),
    onSelectThread: spyFn(),
    onOpenVaultNote: spyFn(),
    onOpenLibraryFile: spyFn(),
  };
  const items = buildPaletteItems({
    destinations: APP_DESTINATIONS,
    threads: [{ thread_id: 'th_1', title: 'Weekly sales check', bot_id: 'analyst' }],
    routines,
    vaultNotes: [{ path: 'operations/daily/2026-11-15.md', title: 'Daily digest 2026-11-15' }],
    recentFiles: [{ path: 'downloads:/weekly_sales.csv', name: 'weekly_sales.csv' }],
    pausedRoutineIds: [],
    deps,
  });

  const ranked = filterAndRankCommandItems(items, 'rout');
  assert.ok(ranked.length >= 2);
  assert.equal(ranked[0].id, 'view-routines');
  assert.ok(
    ranked.some((item) => item.label.toLowerCase().includes('morning folder check')),
    'routine name should match query "rout" via category/hint',
  );
});

test('Enter on a jump calls onSelectView / item opener for exact route', () => {
  const onSelectView = spyFn();
  const onSelectThread = spyFn();
  const onOpenVaultNote = spyFn();
  const deps = {
    onSelectView,
    onToggleTheme: spyFn(),
    onNewThread: spyFn(),
    onNewRoutine: spyFn(),
    onOpenSettings: spyFn(),
    onVerifyAudit: spyFn(),
    onUndoLast: spyFn(),
    onRunRoutineNow: spyFn(),
    onPauseAllRoutines: spyFn(),
    onResumePausedRoutines: spyFn(),
    onCopyWindowInfo: spyFn(),
    onSelectThread,
    onOpenVaultNote,
    onOpenLibraryFile: spyFn(),
  };
  const items = buildPaletteItems({
    destinations: APP_DESTINATIONS,
    threads: [{ thread_id: 'th_abc', title: 'Invoice review', bot_id: 'analyst' }],
    routines: [],
    vaultNotes: [{ path: 'operations/entities/M-101.md', title: 'M-101' }],
    recentFiles: [],
    pausedRoutineIds: [],
    deps,
  });

  const vaultDest = filterAndRankCommandItems(items, 'vault')[0];
  vaultDest.run();
  assert.deepEqual(onSelectView.calls[0], ['vault']);

  const noteItem = filterAndRankCommandItems(items, 'M-101')[0];
  noteItem.run();
  assert.deepEqual(onOpenVaultNote.calls[0], ['operations/entities/M-101.md']);

  const threadItem = filterAndRankCommandItems(items, 'Invoice review')[0];
  threadItem.run();
  assert.deepEqual(onSelectThread.calls[0], ['th_abc', 'analyst']);
});

test('quick actions invoke shared dependency handlers (verified by spy)', () => {
  const spies = {
    onSelectView: spyFn(),
    onToggleTheme: spyFn(),
    onNewThread: spyFn(),
    onNewRoutine: spyFn(),
    onOpenSettings: spyFn(),
    onVerifyAudit: spyFn(),
    onUndoLast: spyFn(),
    onRunRoutineNow: spyFn(),
    onPauseAllRoutines: spyFn(),
    onResumePausedRoutines: spyFn(),
    onCopyWindowInfo: spyFn(),
    onSelectThread: spyFn(),
    onOpenVaultNote: spyFn(),
    onOpenLibraryFile: spyFn(),
  };

  const actions = buildQuickActions({
    routines: [{ id: 'rt_9', title_sentence: 'Morning scan', schedule: '08:30', enabled: true }],
    pausedRoutineIds: [],
    deps: spies,
  });

  const runAction = actions.find((a) => a.id === 'action-run-routine-rt_9');
  assert.ok(runAction);
  runAction.run();
  assert.deepEqual(spies.onRunRoutineNow.calls[0], ['rt_9']);

  actions.find((a) => a.id === 'action-new-routine').run();
  assert.equal(spies.onNewRoutine.calls.length, 1);

  actions.find((a) => a.id === 'action-undo-last').run();
  assert.equal(spies.onUndoLast.calls.length, 1);

  actions.find((a) => a.id === 'action-pause-all-routines').run();
  assert.equal(spies.onPauseAllRoutines.calls.length, 1);

  actions.find((a) => a.id === 'action-switch-model').run();
  assert.deepEqual(spies.onSelectView.calls[0], ['models']);

  actions.find((a) => a.id === 'action-verify-audit').run();
  assert.equal(spies.onVerifyAudit.calls.length, 1);
});

test('appearance, display prefs, and keyboard shortcuts entries work when handlers are provided', () => {
  const onSetTheme = spyFn();
  const onToggleDeveloperMode = spyFn();
  const onToggleReasoning = spyFn();
  const onCycleToolActivity = spyFn();
  const onSelectView = spyFn();

  const actions = buildQuickActions({
    routines: [],
    pausedRoutineIds: [],
    deps: {
      onSelectView,
      onToggleTheme: spyFn(),
      onSetTheme,
      currentTheme: 'dark',
      displayPrefs: {
        developerMode: true,
        reasoning: 'on',
        toolActivity: 'summary',
      },
      onToggleDeveloperMode,
      onToggleReasoning,
      onCycleToolActivity,
      onNewThread: spyFn(),
      onNewRoutine: spyFn(),
      onOpenSettings: spyFn(),
      onVerifyAudit: spyFn(),
      onUndoLast: spyFn(),
      onRunRoutineNow: spyFn(),
      onPauseAllRoutines: spyFn(),
      onResumePausedRoutines: spyFn(),
      onCopyWindowInfo: spyFn(),
      onSelectThread: spyFn(),
      onOpenVaultNote: spyFn(),
      onOpenLibraryFile: spyFn(),
    },
  });

  const dark = actions.find((a) => a.id === 'action-theme-dark');
  const light = actions.find((a) => a.id === 'action-theme-light');
  const hc = actions.find((a) => a.id === 'action-theme-high-contrast');
  assert.equal(dark.hint, 'active');
  assert.equal(dark.group, 'appearance');
  dark.run();
  light.run();
  hc.run();
  assert.deepEqual(onSetTheme.calls, [['dark'], ['light'], ['high-contrast']]);

  const dev = actions.find((a) => a.id === 'action-toggle-dev-mode');
  const reasoning = actions.find((a) => a.id === 'action-toggle-reasoning');
  const tool = actions.find((a) => a.id === 'action-cycle-tool-activity');
  assert.equal(dev.group, 'display');
  assert.equal(dev.hint, 'on');
  assert.equal(reasoning.hint, 'on');
  assert.equal(tool.hint, 'summary');
  dev.run();
  reasoning.run();
  tool.run();
  assert.equal(onToggleDeveloperMode.calls.length, 1);
  assert.equal(onToggleReasoning.calls.length, 1);
  assert.equal(onCycleToolActivity.calls.length, 1);

  const shortcuts = actions.filter((a) => a.kind === 'shortcut');
  assert.equal(shortcuts.length, KEYBOARD_SHORTCUTS.length);
  for (const key of ['Alt+1', 'Alt+2', 'Alt+3', 'Alt+4', 'Alt+5', 'Alt+6', 'Alt+7', 'Ctrl+,', 'Ctrl+K']) {
    assert.ok(shortcuts.some((s) => s.shortcut === key), `missing shortcut ${key}`);
  }
  shortcuts.find((s) => s.shortcut === 'Alt+7').run();
  assert.deepEqual(onSelectView.calls[0], ['audit']);
});

test('pauseAllEnabledRoutines pauses only enabled routines and resumes only those (partial failures reported)', async () => {
  const routines = [
    { id: 'rt_1', title_sentence: 'Morning check', enabled: true },
    { id: 'rt_2', title_sentence: 'User disabled', enabled: false },
    { id: 'rt_3', title_sentence: 'Nightly report', enabled: true },
  ];
  const calls = [];
  const patchFn = async (id, patch) => {
    calls.push([id, patch]);
    if (id === 'rt_3' && patch.enabled === false) {
      throw new Error('locked');
    }
    return { id, enabled: patch.enabled };
  };

  const pauseRes = await pauseEnabledRoutinesClientSide(routines, patchFn);
  // rt_2 (already disabled) was NEVER patched
  assert.deepEqual(calls, [
    ['rt_1', { enabled: false }],
    ['rt_3', { enabled: false }],
  ]);
  assert.deepEqual(pauseRes.pausedIds, ['rt_1']);
  assert.deepEqual(pauseRes.failures, [{ id: 'rt_3', title: 'Nightly report', error: 'locked' }]);

  const resumeCalls = [];
  const resumeRes = await resumePausedRoutinesClientSide(pauseRes.pausedIds, async (id, patch) => {
    resumeCalls.push([id, patch]);
    return { id, enabled: patch.enabled };
  });
  assert.deepEqual(resumeCalls, [['rt_1', { enabled: true }]]);
  assert.deepEqual(resumeRes.resumedIds, ['rt_1']);
  assert.deepEqual(resumeRes.failures, []);
});
