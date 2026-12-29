// CodeMirror 6 IDE Editor pane for MAOS Code workspace.
// Language packs are dynamically imported by file extension so the main chunk stays compact.
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Compartment, EditorState as CmEditorState, type Extension } from '@codemirror/state';
import {
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
} from '@codemirror/view';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import {
  HighlightStyle,
  bracketMatching,
  defaultHighlightStyle,
  foldGutter,
  indentOnInput,
  syntaxHighlighting,
} from '@codemirror/language';
import { tags } from '@lezer/highlight';
import {
  highlightSelectionMatches,
  openSearchPanel,
  searchKeymap,
} from '@codemirror/search';
import { CloseIcon } from '../components/icons';
import {
  editorFileBaseName,
  langForFilePath,
  type EditorLang,
  type EditorTabState,
} from './editorModel';
import './editor.css';

export interface CodeEditorProps {
  tabs: EditorTabState[];
  activePath: string | null;
  loadingPath?: string | null;
  onSelectTab: (path: string) => void;
  onCloseTab: (path: string) => void;
  onChangeContent: (path: string, content: string) => void;
  onSaveTab: (path: string) => void;
  onReloadTab: (path: string) => void;
  onKeepMineConflict: (path: string) => void;
  onDismissError: (path: string) => void;
  onOpenFilesDrawer?: () => void;
}

async function loadLangExtension(lang: EditorLang): Promise<Extension> {
  switch (lang) {
    case 'javascript': {
      const m = await import('@codemirror/lang-javascript');
      return m.javascript();
    }
    case 'jsx': {
      const m = await import('@codemirror/lang-javascript');
      return m.javascript({ jsx: true });
    }
    case 'typescript': {
      const m = await import('@codemirror/lang-javascript');
      return m.javascript({ typescript: true });
    }
    case 'tsx': {
      const m = await import('@codemirror/lang-javascript');
      return m.javascript({ typescript: true, jsx: true });
    }
    case 'rust': {
      const m = await import('@codemirror/lang-rust');
      return m.rust();
    }
    case 'python': {
      const m = await import('@codemirror/lang-python');
      return m.python();
    }
    case 'json': {
      const m = await import('@codemirror/lang-json');
      return m.json();
    }
    case 'markdown': {
      const m = await import('@codemirror/lang-markdown');
      return m.markdown();
    }
    case 'html': {
      const m = await import('@codemirror/lang-html');
      return m.html();
    }
    case 'css': {
      const m = await import('@codemirror/lang-css');
      return m.css();
    }
    case 'plain':
    default:
      return [];
  }
}

function readCssToken(name: string): string {
  if (typeof document === 'undefined') return '';
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function readDocumentTheme(): string {
  if (typeof document === 'undefined') return 'dark';
  return document.documentElement.getAttribute('data-theme') || 'dark';
}

function buildTokenHighlightStyle(): HighlightStyle | null {
  const accentText = readCssToken('--accent-text');
  const info = readCssToken('--info');
  const success = readCssToken('--success');
  const warning = readCssToken('--warning');
  const danger = readCssToken('--danger');
  const text = readCssToken('--text');
  const text2 = readCssToken('--text-2');
  const textMuted = readCssToken('--text-muted');

  if (!text || !accentText) return null;

  return HighlightStyle.define([
    { tag: [tags.meta, tags.comment], color: textMuted || text2 },
    {
      tag: [
        tags.link,
        tags.function(tags.variableName),
        tags.function(tags.propertyName),
        tags.definition(tags.variableName),
      ],
      color: info || text,
    },
    { tag: tags.link, textDecoration: 'underline' },
    { tag: tags.heading, textDecoration: 'underline', fontWeight: 'bold', color: accentText },
    { tag: tags.emphasis, fontStyle: 'italic' },
    { tag: tags.strong, fontWeight: 'bold' },
    { tag: tags.strikethrough, textDecoration: 'line-through' },
    { tag: [tags.keyword, tags.modifier, tags.macroName], color: accentText },
    { tag: [tags.typeName, tags.className, tags.namespace], color: success || info || text },
    { tag: [tags.string, tags.inserted, tags.special(tags.string)], color: success || text },
    {
      tag: [tags.number, tags.atom, tags.bool, tags.literal, tags.labelName, tags.regexp, tags.escape],
      color: warning || text,
    },
    { tag: [tags.operator, tags.punctuation, tags.bracket], color: text2 || text },
    {
      tag: [
        tags.variableName,
        tags.local(tags.variableName),
        tags.propertyName,
        tags.definition(tags.propertyName),
      ],
      color: text,
    },
    { tag: [tags.invalid, tags.deleted], color: danger || text },
  ]);
}

function highlightExtensionForTheme(): Extension {
  const style = buildTokenHighlightStyle();
  return syntaxHighlighting(style ?? defaultHighlightStyle, { fallback: true });
}

export const CodeEditor: React.FC<CodeEditorProps> = ({
  tabs,
  activePath,
  loadingPath,
  onSelectTab,
  onCloseTab,
  onChangeContent,
  onSaveTab,
  onReloadTab,
  onKeepMineConflict,
  onDismissError,
  onOpenFilesDrawer,
}) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const langCompRef = useRef(new Compartment());
  const themeCompRef = useRef(new Compartment());
  const highlightCompRef = useRef(new Compartment());
  const activePathRef = useRef<string | null>(activePath);
  const applyingExternalRef = useRef(false);
  const onChangeRef = useRef(onChangeContent);
  const onSaveRef = useRef(onSaveTab);

  const [themeName, setThemeName] = useState<string>(readDocumentTheme);
  const isDark = themeName !== 'light';

  useEffect(() => {
    onChangeRef.current = onChangeContent;
  }, [onChangeContent]);

  useEffect(() => {
    onSaveRef.current = onSaveTab;
  }, [onSaveTab]);

  useEffect(() => {
    activePathRef.current = activePath;
  }, [activePath]);

  const activeTab = useMemo(
    () => tabs.find((t) => t.path === activePath) ?? null,
    [tabs, activePath],
  );
  const activeLang: EditorLang = activeTab ? langForFilePath(activeTab.path) : 'plain';

  // Observe root data-theme changes so CodeMirror dark mode & highlight styling stay in sync across all 3 themes.
  useEffect(() => {
    if (typeof document === 'undefined' || typeof MutationObserver === 'undefined') return;
    const syncTheme = () => setThemeName(readDocumentTheme());
    syncTheme();
    const obs = new MutationObserver(syncTheme);
    obs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['data-theme'],
    });
    return () => obs.disconnect();
  }, []);

  // Create/destroy EditorView when activeTab presence transitions.
  useEffect(() => {
    const host = hostRef.current;
    if (!host || !activeTab) {
      if (viewRef.current) {
        viewRef.current.destroy();
        viewRef.current = null;
      }
      return;
    }

    if (viewRef.current) return;

    const saveKeyBinding = keymap.of([
      {
        key: 'Mod-s',
        preventDefault: true,
        run: () => {
          const p = activePathRef.current;
          if (p) onSaveRef.current(p);
          return true;
        },
      },
    ]);

    const state = CmEditorState.create({
      doc: activeTab.content,
      extensions: [
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightActiveLine(),
        history(),
        foldGutter(),
        indentOnInput(),
        bracketMatching(),
        highlightSelectionMatches(),
        highlightCompRef.current.of(highlightExtensionForTheme()),
        themeCompRef.current.of(EditorView.theme({}, { dark: isDark })),
        langCompRef.current.of([]),
        saveKeyBinding,
        keymap.of([...defaultKeymap, ...historyKeymap, ...searchKeymap, indentWithTab]),
        EditorView.updateListener.of((update) => {
          if (!update.docChanged || applyingExternalRef.current) return;
          const p = activePathRef.current;
          if (!p) return;
          onChangeRef.current(p, update.state.doc.toString());
        }),
      ],
    });

    const view = new EditorView({ state, parent: host });
    viewRef.current = view;

    return () => {
      view.destroy();
      viewRef.current = null;
    };
  }, [Boolean(activeTab)]); // eslint-disable-line react-hooks/exhaustive-deps

  // Reconfigure darkTheme flag & syntax HighlightStyle dynamically whenever data-theme changes.
  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({
      effects: [
        themeCompRef.current.reconfigure(EditorView.theme({}, { dark: isDark })),
        highlightCompRef.current.reconfigure(highlightExtensionForTheme()),
      ],
    });
  }, [isDark, themeName]);

  // Sync activeTab content & path into CodeMirror without clobbering active typing cursor.
  useEffect(() => {
    const view = viewRef.current;
    if (!view || !activeTab) return;
    const current = view.state.doc.toString();
    if (current !== activeTab.content) {
      applyingExternalRef.current = true;
      try {
        view.dispatch({
          changes: { from: 0, to: current.length, insert: activeTab.content },
        });
      } finally {
        applyingExternalRef.current = false;
      }
    }
  }, [activeTab?.path, activeTab?.content]); // eslint-disable-line react-hooks/exhaustive-deps

  // Lazy-load CodeMirror language extension only for the active file's language.
  useEffect(() => {
    const view = viewRef.current;
    if (!view || !activeTab) return;
    let cancelled = false;
    void loadLangExtension(activeLang)
      .then((ext) => {
        if (cancelled || viewRef.current !== view) return;
        view.dispatch({
          effects: langCompRef.current.reconfigure(ext),
        });
      })
      .catch(() => {
        // Fallback to plain text if dynamic import fails.
      });
    return () => {
      cancelled = true;
    };
  }, [activeLang, Boolean(activeTab)]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <section
      className="code-editor-pane"
      aria-label="Workspace file editor"
      data-testid="code-editor-pane"
    >
      {tabs.length > 0 && (
        <div className="code-editor-tabs" role="tablist" aria-label="Open files">
          {tabs.map((tab) => {
            const active = tab.path === activePath;
            const name = editorFileBaseName(tab.path);
            return (
              <div
                key={tab.path}
                className={`code-editor-tab-wrap${active ? ' is-active' : ''}`}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={active}
                  className="code-editor-tab"
                  data-testid="code-editor-tab"
                  title={tab.path}
                  onClick={() => onSelectTab(tab.path)}
                >
                  <span className="code-editor-tab-name">{name}</span>
                  {tab.dirty && (
                    <span
                      className="code-editor-dirty-dot"
                      data-testid="code-editor-dirty-dot"
                      aria-label="Unsaved changes"
                      title="Unsaved changes"
                    />
                  )}
                </button>
                <button
                  type="button"
                  className="code-editor-tab-close"
                  aria-label={`Close ${name}`}
                  title={`Close ${tab.path}`}
                  onClick={() => onCloseTab(tab.path)}
                >
                  <CloseIcon size={11} />
                </button>
              </div>
            );
          })}
        </div>
      )}

      {activeTab ? (
        <>
          <div className="code-editor-toolbar">
            <span className="code-editor-toolbar-path" title={activeTab.path}>
              <span>{activeTab.path}</span>
              <span className="code-editor-lang-pill">{activeLang}</span>
              {activeTab.dirty && <span>Modified</span>}
            </span>
            <div className="code-editor-toolbar-actions">
              <button
                type="button"
                className="code-btn"
                data-testid="code-editor-find-btn"
                title="Find in file (Ctrl+F)"
                onClick={() => {
                  if (viewRef.current) {
                    viewRef.current.focus();
                    openSearchPanel(viewRef.current);
                  }
                }}
              >
                Find
              </button>
              <button
                type="button"
                className="code-btn"
                data-testid="code-editor-reload-btn"
                disabled={Boolean(activeTab.saving)}
                title="Reload file from disk"
                onClick={() => onReloadTab(activeTab.path)}
              >
                Reload
              </button>
              <button
                type="button"
                className={`code-btn${activeTab.dirty ? ' code-btn-primary' : ''}`}
                data-testid="code-editor-save-btn"
                disabled={!activeTab.dirty || Boolean(activeTab.saving)}
                title="Save file (Ctrl+S)"
                onClick={() => onSaveTab(activeTab.path)}
              >
                {activeTab.saving ? 'Saving…' : 'Save'}
              </button>
            </div>
          </div>

          {activeTab.modelConflict && (
            <div
              className="code-editor-banner is-conflict"
              role="status"
              data-testid="code-editor-conflict-banner"
            >
              <span>Changed by model while you have unsaved edits.</span>
              <div className="code-editor-banner-actions">
                <button
                  type="button"
                  className="code-btn"
                  data-testid="code-editor-conflict-reload"
                  onClick={() => onReloadTab(activeTab.path)}
                >
                  Reload
                </button>
                <button
                  type="button"
                  className="code-btn"
                  data-testid="code-editor-conflict-keep"
                  onClick={() => onKeepMineConflict(activeTab.path)}
                >
                  Keep mine
                </button>
              </div>
            </div>
          )}

          {activeTab.error && (
            <div
              className="code-editor-banner is-error"
              role="alert"
              data-testid="code-editor-error-banner"
            >
              <span>{activeTab.error}</span>
              <div className="code-editor-banner-actions">
                {activeTab.error.toLowerCase().includes('changed on disk') && (
                  <button
                    type="button"
                    className="code-btn"
                    data-testid="code-editor-error-reload"
                    onClick={() => onReloadTab(activeTab.path)}
                  >
                    Reload
                  </button>
                )}
                <button
                  type="button"
                  className="code-icon-btn"
                  aria-label="Dismiss editor error"
                  onClick={() => onDismissError(activeTab.path)}
                >
                  <CloseIcon size={12} />
                </button>
              </div>
            </div>
          )}

          <div
            ref={hostRef}
            className="code-editor-host"
            data-testid="code-editor-host"
          />
        </>
      ) : (
        <div className="code-editor-empty" data-testid="code-editor-empty">
          <div className="code-editor-empty-title">
            {loadingPath ? `Opening ${loadingPath}…` : 'No file open in editor'}
          </div>
          <div>
            Pick a file from the Files drawer or pin a file to edit it directly here with Ctrl+S
            save and Ctrl+F search.
          </div>
          {onOpenFilesDrawer && (
            <button type="button" className="code-btn" onClick={onOpenFilesDrawer}>
              Browse Files
            </button>
          )}
        </div>
      )}
    </section>
  );
};
