import test from 'node:test';
import assert from 'node:assert/strict';

import {
  INITIAL_EDITOR_STATE,
  applyModelEditEvent,
  closeEditorTab,
  dismissModelConflictKeepMine,
  langForFilePath,
  markTabSaved,
  openOrSelectTab,
  setTabError,
  updateTabContent,
} from './editorModel.ts';

test('langForFilePath resolves approved extensions cleanly', () => {
  assert.equal(langForFilePath('src/main.rs'), 'rust');
  assert.equal(langForFilePath('web-gui\\src\\code\\CodeView.tsx'), 'tsx');
  assert.equal(langForFilePath('scripts/build.py'), 'python');
  assert.equal(langForFilePath('package.json'), 'json');
  assert.equal(langForFilePath('README.md'), 'markdown');
  assert.equal(langForFilePath('index.html'), 'html');
  assert.equal(langForFilePath('styles/editor.css'), 'css');
  assert.equal(langForFilePath('index.js'), 'javascript');
  assert.equal(langForFilePath('notes.txt'), 'plain');
});

test('dirty state tracks edits relative to savedContent and clears on save or revert', () => {
  let state = openOrSelectTab(INITIAL_EDITOR_STATE, {
    path: 'src/lib.rs',
    content: 'pub fn hi() {}\n',
    sha256: 'sha_v1',
    size: 15,
  });
  assert.equal(state.activePath, 'src/lib.rs');
  assert.equal(state.tabs[0].dirty, false);

  state = updateTabContent(state, 'src/lib.rs', 'pub fn hi() { println!("yo"); }\n');
  assert.equal(state.tabs[0].dirty, true);

  // Reverting back to savedContent clears dirty
  state = updateTabContent(state, 'src/lib.rs', 'pub fn hi() {}\n');
  assert.equal(state.tabs[0].dirty, false);

  // Editing again then saving updates baseSha256 and clears dirty
  const edited = 'pub fn hi() { 42 }\n';
  state = updateTabContent(state, 'src/lib.rs', edited);
  assert.equal(state.tabs[0].dirty, true);
  state = markTabSaved(state, 'src/lib.rs', 'sha_v2', edited, edited.length);
  assert.equal(state.tabs[0].dirty, false);
  assert.equal(state.tabs[0].baseSha256, 'sha_v2');
  assert.equal(state.tabs[0].savedContent, edited);
});

test('model edit auto-reloads clean tab, shows conflict banner on dirty tab, and preserves baseSha on Keep mine', () => {
  let state = openOrSelectTab(INITIAL_EDITOR_STATE, {
    path: 'src\\main.rs',
    content: 'fn main() {}\n',
    sha256: 'sha_1',
    size: 13,
  });

  // Clean tab: model edit requests automatic reload
  const cleanRes = applyModelEditEvent(state, 'src/main.rs', 'sha_2');
  assert.equal(cleanRes.reloadPath, 'src/main.rs');
  assert.equal(cleanRes.nextState.tabs[0].modelConflict ?? null, null);

  // Reload applied cleanly
  state = openOrSelectTab(
    cleanRes.nextState,
    { path: 'src/main.rs', content: 'fn main() { /* v2 */ }\n', sha256: 'sha_2', size: 23 },
    { forceReload: true },
  );
  assert.equal(state.tabs[0].dirty, false);
  assert.equal(state.tabs[0].baseSha256, 'sha_2');

  // User makes unsaved edit -> dirty === true
  state = updateTabContent(state, 'src/main.rs', 'fn main() { /* mine */ }\n');
  assert.equal(state.tabs[0].dirty, true);

  // Model edits same file while dirty -> triggers conflict banner instead of overwriting user buffer
  const dirtyRes = applyModelEditEvent(state, 'src/main.rs', 'sha_3');
  assert.equal(dirtyRes.reloadPath, null);
  assert.deepEqual(dirtyRes.nextState.tabs[0].modelConflict, { sha: 'sha_3' });
  assert.equal(dirtyRes.nextState.tabs[0].content, 'fn main() { /* mine */ }\n');

  // Keep mine clears banner while retaining dirty state and stale sha_2 so saving catches 409
  state = dismissModelConflictKeepMine(dirtyRes.nextState, 'src/main.rs');
  assert.equal(state.tabs[0].modelConflict, null);
  assert.equal(state.tabs[0].dirty, true);
  assert.equal(state.tabs[0].baseSha256, 'sha_2');

  // Server 409 error attaches to tab without losing user edits
  state = setTabError(state, 'src/main.rs', 'file changed on disk');
  assert.equal(state.tabs[0].error, 'file changed on disk');
  assert.equal(state.tabs[0].dirty, true);

  // Reload force-replaces user buffer and clears conflict/error
  state = openOrSelectTab(
    state,
    { path: 'src/main.rs', content: 'fn main() { /* model v3 */ }\n', sha256: 'sha_3', size: 29 },
    { forceReload: true },
  );
  assert.equal(state.tabs[0].dirty, false);
  assert.equal(state.tabs[0].error, null);
  assert.equal(state.tabs[0].modelConflict, null);
  assert.equal(state.tabs[0].baseSha256, 'sha_3');
});

test('closeEditorTab selects adjacent tab cleanly', () => {
  let state = openOrSelectTab(INITIAL_EDITOR_STATE, {
    path: 'a.rs',
    content: 'a',
    sha256: '1',
    size: 1,
  });
  state = openOrSelectTab(state, { path: 'b.rs', content: 'b', sha256: '2', size: 1 });
  state = closeEditorTab(state, 'b.rs');
  assert.equal(state.activePath, 'a.rs');
  state = closeEditorTab(state, 'a.rs');
  assert.equal(state.activePath, null);
  assert.equal(state.tabs.length, 0);
});
