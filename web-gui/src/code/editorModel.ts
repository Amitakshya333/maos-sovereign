// Pure CodeMirror editor state helpers (tabs, dirty tracking, model-edit reload/conflict, lang detection).
// Kept DOM-free so unit tests run directly with `node --test`.

export type EditorLang =
  | 'javascript'
  | 'typescript'
  | 'jsx'
  | 'tsx'
  | 'rust'
  | 'python'
  | 'json'
  | 'markdown'
  | 'html'
  | 'css'
  | 'plain';

export interface EditorTabState {
  path: string;
  savedContent: string;
  content: string;
  baseSha256: string;
  size: number;
  dirty: boolean;
  saving?: boolean;
  error?: string | null;
  modelConflict?: { sha?: string } | null;
}

export interface EditorState {
  tabs: EditorTabState[];
  activePath: string | null;
}

export const INITIAL_EDITOR_STATE: EditorState = {
  tabs: [],
  activePath: null,
};

export function normalizeEditorRelPath(raw: string): string {
  return raw.replace(/\\/g, '/').replace(/^\.\//, '').replace(/^\/+/, '').trim();
}

export function editorFileBaseName(raw: string): string {
  const clean = normalizeEditorRelPath(raw);
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

export function langForFilePath(raw: string): EditorLang {
  const name = editorFileBaseName(raw).toLowerCase();
  const dot = name.lastIndexOf('.');
  const ext = dot >= 0 ? name.slice(dot + 1) : '';
  switch (ext) {
    case 'js':
    case 'mjs':
    case 'cjs':
      return 'javascript';
    case 'jsx':
      return 'jsx';
    case 'ts':
    case 'mts':
    case 'cts':
      return 'typescript';
    case 'tsx':
      return 'tsx';
    case 'rs':
      return 'rust';
    case 'py':
    case 'pyw':
      return 'python';
    case 'json':
    case 'jsonc':
      return 'json';
    case 'md':
    case 'markdown':
    case 'mdx':
      return 'markdown';
    case 'html':
    case 'htm':
    case 'svg':
      return 'html';
    case 'css':
      return 'css';
    default:
      return 'plain';
  }
}

export function openOrSelectTab(
  state: EditorState,
  file: { path: string; content: string; sha256: string; size: number },
  opts?: { forceReload?: boolean },
): EditorState {
  const norm = normalizeEditorRelPath(file.path);
  const existingIdx = state.tabs.findIndex((t) => normalizeEditorRelPath(t.path) === norm);
  if (existingIdx >= 0) {
    const existing = state.tabs[existingIdx];
    const updated: EditorTabState =
      existing.dirty && !opts?.forceReload
        ? {
            ...existing,
            modelConflict:
              file.sha256 && file.sha256 !== existing.baseSha256
                ? { sha: file.sha256 }
                : existing.modelConflict ?? null,
          }
        : {
            path: norm,
            savedContent: file.content,
            content: file.content,
            baseSha256: file.sha256,
            size: file.size,
            dirty: false,
            saving: false,
            error: null,
            modelConflict: null,
          };
    const nextTabs = state.tabs.slice();
    nextTabs[existingIdx] = updated;
    return { tabs: nextTabs, activePath: norm };
  }
  const nextTab: EditorTabState = {
    path: norm,
    savedContent: file.content,
    content: file.content,
    baseSha256: file.sha256,
    size: file.size,
    dirty: false,
    saving: false,
    error: null,
    modelConflict: null,
  };
  return {
    tabs: [...state.tabs, nextTab],
    activePath: norm,
  };
}

export function selectEditorTab(state: EditorState, path: string): EditorState {
  const norm = normalizeEditorRelPath(path);
  if (!state.tabs.some((t) => normalizeEditorRelPath(t.path) === norm)) return state;
  return { ...state, activePath: norm };
}

export function updateTabContent(state: EditorState, path: string, nextContent: string): EditorState {
  const norm = normalizeEditorRelPath(path);
  let changed = false;
  const nextTabs = state.tabs.map((tab) => {
    if (normalizeEditorRelPath(tab.path) !== norm) return tab;
    if (tab.content === nextContent) return tab;
    changed = true;
    return {
      ...tab,
      content: nextContent,
      dirty: nextContent !== tab.savedContent,
      error: null,
    };
  });
  return changed ? { ...state, tabs: nextTabs } : state;
}

export function setTabSaving(state: EditorState, path: string, saving: boolean): EditorState {
  const norm = normalizeEditorRelPath(path);
  return {
    ...state,
    tabs: state.tabs.map((tab) =>
      normalizeEditorRelPath(tab.path) === norm ? { ...tab, saving, error: saving ? null : tab.error } : tab,
    ),
  };
}

export function setTabError(state: EditorState, path: string, error: string | null): EditorState {
  const norm = normalizeEditorRelPath(path);
  return {
    ...state,
    tabs: state.tabs.map((tab) =>
      normalizeEditorRelPath(tab.path) === norm ? { ...tab, saving: false, error } : tab,
    ),
  };
}

export function markTabSaved(
  state: EditorState,
  path: string,
  nextSha256: string,
  savedContent: string,
  nextSize?: number,
): EditorState {
  const norm = normalizeEditorRelPath(path);
  return {
    ...state,
    tabs: state.tabs.map((tab) => {
      if (normalizeEditorRelPath(tab.path) !== norm) return tab;
      const dirtyAfterSave = tab.content !== savedContent;
      return {
        ...tab,
        savedContent,
        baseSha256: nextSha256,
        size: typeof nextSize === 'number' ? nextSize : tab.size,
        dirty: dirtyAfterSave,
        saving: false,
        error: null,
        modelConflict: null,
      };
    }),
  };
}

export function applyModelEditEvent(
  state: EditorState,
  editedPath: string,
  newSha?: string,
): { nextState: EditorState; reloadPath: string | null } {
  const norm = normalizeEditorRelPath(editedPath);
  const idx = state.tabs.findIndex((t) => normalizeEditorRelPath(t.path) === norm);
  if (idx < 0) return { nextState: state, reloadPath: null };
  const target = state.tabs[idx];
  if (newSha && target.baseSha256 === newSha && !target.dirty) {
    return { nextState: state, reloadPath: null };
  }
  if (!target.dirty) {
    return { nextState: state, reloadPath: target.path };
  }
  const nextTabs = state.tabs.slice();
  nextTabs[idx] = {
    ...target,
    modelConflict: { sha: newSha },
  };
  return {
    nextState: { ...state, tabs: nextTabs },
    reloadPath: null,
  };
}

export function dismissModelConflictKeepMine(state: EditorState, path: string): EditorState {
  const norm = normalizeEditorRelPath(path);
  return {
    ...state,
    tabs: state.tabs.map((tab) =>
      normalizeEditorRelPath(tab.path) === norm ? { ...tab, modelConflict: null } : tab,
    ),
  };
}

export function closeEditorTab(state: EditorState, path: string): EditorState {
  const norm = normalizeEditorRelPath(path);
  const idx = state.tabs.findIndex((t) => normalizeEditorRelPath(t.path) === norm);
  if (idx < 0) return state;
  const nextTabs = state.tabs.filter((_, i) => i !== idx);
  let nextActive = state.activePath;
  if (normalizeEditorRelPath(state.activePath ?? '') === norm) {
    if (nextTabs.length === 0) {
      nextActive = null;
    } else {
      const neighbor = nextTabs[Math.min(idx, nextTabs.length - 1)];
      nextActive = neighbor.path;
    }
  }
  return { tabs: nextTabs, activePath: nextActive };
}
