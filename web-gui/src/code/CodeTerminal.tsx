// Ghostty-styled @xterm/xterm PTY terminal with FitAddon & multi-shell tabs (max 3).
// Zero chat-style <input> bar; Ctrl+L passes directly through to the active PTY shell.
import React, { useCallback, useEffect, useImperativeHandle, useRef, useState } from 'react';
import { Terminal, type IDisposable, type ITheme } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { AlertCircleIcon } from '../components/icons';
import {
  canAddPtyTab,
  formatTerminalContext,
  type CodePtyTab,
} from './codeWorkspaceModel';
import './terminal.css';

function readCssToken(name: string): string {
  if (typeof document === 'undefined') return '';
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function readCssPx(name: string, fallback: number): number {
  const raw = readCssToken(name);
  const parsed = Number.parseFloat(raw);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}

function readDocumentTheme(): string {
  if (typeof document === 'undefined') return 'dark';
  return document.documentElement.getAttribute('data-theme') || 'dark';
}

function toHexByte(n: number): string {
  return Math.max(0, Math.min(255, Math.round(n))).toString(16).padStart(2, '0');
}

function parseCssChannels(color: string): [number, number, number] | null {
  const c = color.trim();
  if (c.charCodeAt(0) === 35 && c.length === 7) {
    const r = Number.parseInt(c.slice(1, 3), 16);
    const g = Number.parseInt(c.slice(3, 5), 16);
    const b = Number.parseInt(c.slice(5, 7), 16);
    if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) return [r, g, b];
  }
  if (c.charCodeAt(0) === 35 && c.length === 4) {
    const r = Number.parseInt(c[1] + c[1], 16);
    const g = Number.parseInt(c[2] + c[2], 16);
    const b = Number.parseInt(c[3] + c[3], 16);
    if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) return [r, g, b];
  }
  const open = c.indexOf('(');
  const close = c.indexOf(')');
  if (open > 0 && close > open) {
    const parts = c
      .slice(open + 1, close)
      .split(/[\s,/]+/)
      .filter(Boolean)
      .map(Number);
    if (parts.length >= 3 && parts.slice(0, 3).every((n) => Number.isFinite(n))) {
      return [parts[0], parts[1], parts[2]];
    }
  }
  return null;
}

function withAlpha(color: string, alpha: number): string {
  const ch = parseCssChannels(color);
  if (!ch) return color;
  const prefix = String.fromCharCode(35);
  return `${prefix}${toHexByte(ch[0])}${toHexByte(ch[1])}${toHexByte(ch[2])}${toHexByte(alpha * 255)}`;
}

function buildTerminalTheme(): ITheme {
  const background = readCssToken('--surface-inset');
  const surfaceRaised = readCssToken('--surface-raised');
  const foreground = readCssToken('--text');
  const text2 = readCssToken('--text-2');
  const textMuted = readCssToken('--text-muted');
  const textDim = readCssToken('--text-dim') || textMuted;
  const accentText = readCssToken('--accent-text');
  const accentSubtle = readCssToken('--accent-subtle');
  const danger = readCssToken('--danger');
  const success = readCssToken('--success');
  const warning = readCssToken('--warning');
  const info = readCssToken('--info');
  const sliderBase = textMuted || surfaceRaised;

  return {
    background: background || undefined,
    foreground: foreground || undefined,
    cursor: accentText || foreground || undefined,
    cursorAccent: background || undefined,
    selectionBackground: accentSubtle || (accentText ? withAlpha(accentText, 0.24) : undefined),
    selectionInactiveBackground: surfaceRaised ? withAlpha(surfaceRaised, 0.5) : sliderBase ? withAlpha(sliderBase, 0.16) : undefined,
    scrollbarSliderBackground: sliderBase ? withAlpha(sliderBase, 0.22) : undefined,
    scrollbarSliderHoverBackground: sliderBase ? withAlpha(sliderBase, 0.38) : undefined,
    scrollbarSliderActiveBackground: sliderBase ? withAlpha(sliderBase, 0.52) : undefined,
    overviewRulerBorder: background || undefined,
    black: background || undefined,
    red: danger || undefined,
    green: success || undefined,
    yellow: warning || undefined,
    blue: info || undefined,
    magenta: accentText || undefined,
    cyan: accentText || undefined,
    white: text2 || foreground || undefined,
    brightBlack: textDim || textMuted || undefined,
    brightRed: danger || undefined,
    brightGreen: success || undefined,
    brightYellow: warning || undefined,
    brightBlue: info || undefined,
    brightMagenta: accentText || undefined,
    brightCyan: accentText || undefined,
    brightWhite: foreground || undefined,
  };
}

const TERMINAL_FONT_FAMILY =
  "'JetBrains Mono', ui-monospace, 'Cascadia Mono', 'SFMono-Regular', Menlo, Consolas, monospace";

export interface CodeTerminalHandle {
  writeOutput: (ptyId: string, data: string) => void;
  focusActive: () => void;
  getDims: () => { cols: number; rows: number } | null;
}

export interface CodeTerminalProps {
  visible: boolean;
  maximized?: boolean;
  tabs: CodePtyTab[];
  activePtyId: string | null;
  cwdLabel: string;
  error?: string | null;
  creating?: boolean;
  getBufferedOutput?: (ptyId: string) => string;
  onSelectTab: (ptyId: string) => void;
  onCreateTab: (dims?: { cols: number; rows: number }) => void;
  onCloseTab: (ptyId: string) => void;
  onSendInput: (ptyId: string, data: string) => void;
  onResize: (ptyId: string, cols: number, rows: number) => void;
  onSendToAgent: (formattedContext: string) => void;
  onClearBuffer: (ptyId: string) => void;
  onDismissError?: () => void;
}

interface PtyRuntimeEntry {
  term: Terminal;
  fit: FitAddon;
  disposables: IDisposable[];
  pendingInput: string;
  rafId: number | null;
  lastCols: number;
  lastRows: number;
  hydrated: boolean;
}

function readReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

function extractTailBufferLines(term: Terminal, maxLines = 200): string {
  const buf = term.buffer.active;
  const start = Math.max(0, buf.length - maxLines);
  const out: string[] = [];
  for (let row = start; row < buf.length; row++) {
    const line = buf.getLine(row);
    if (line) {
      out.push(line.translateToString(true));
    }
  }
  while (out.length > 0 && out[out.length - 1].trim() === '') {
    out.pop();
  }
  return out.join('\n');
}

export const CodeTerminal = React.forwardRef<CodeTerminalHandle, CodeTerminalProps>(
  function CodeTerminal(props, ref) {
    const {
      visible,
      maximized = false,
      tabs,
      activePtyId,
      cwdLabel,
      error = null,
      creating = false,
      getBufferedOutput,
      onSelectTab,
      onCreateTab,
      onCloseTab,
      onSendInput,
      onResize,
      onSendToAgent,
      onClearBuffer,
      onDismissError,
    } = props;

    const surfaceRef = useRef<HTMLDivElement | null>(null);
    const slotRefs = useRef<Map<string, HTMLDivElement>>(new Map());
    const runtimesRef = useRef<Map<string, PtyRuntimeEntry>>(new Map());
    const queuedOutputsRef = useRef<Map<string, string[]>>(new Map());
    const callbacksRef = useRef({
      onSendInput,
      onResize,
      getBufferedOutput,
    });
    callbacksRef.current = { onSendInput, onResize, getBufferedOutput };

    const [reducedMotion, setReducedMotion] = useState<boolean>(readReducedMotion);
    const [themeName, setThemeName] = useState<string>(readDocumentTheme);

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

    useEffect(() => {
      const nextTheme = buildTerminalTheme();
      const nextFontSize = readCssPx('--text-md', 13);
      for (const entry of runtimesRef.current.values()) {
        entry.term.options.theme = nextTheme;
        entry.term.options.fontSize = nextFontSize;
      }
    }, [themeName]);

    useEffect(() => {
      if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
      const mq = window.matchMedia('(prefers-reduced-motion: reduce)');
      const onChange = () => setReducedMotion(mq.matches);
      mq.addEventListener('change', onChange);
      return () => mq.removeEventListener('change', onChange);
    }, []);

    useEffect(() => {
      for (const entry of runtimesRef.current.values()) {
        entry.term.options.cursorBlink = !reducedMotion;
      }
    }, [reducedMotion]);

    const fitAndSync = useCallback(
      (ptyId: string | null) => {
        if (!ptyId || !visible) return;
        const entry = runtimesRef.current.get(ptyId);
        const slot = slotRefs.current.get(ptyId);
        if (!entry || !slot || slot.clientWidth === 0 || slot.clientHeight === 0) return;
        try {
          entry.fit.fit();
          const { cols, rows } = entry.term;
          if (cols > 0 && rows > 0 && (cols !== entry.lastCols || rows !== entry.lastRows)) {
            entry.lastCols = cols;
            entry.lastRows = rows;
            callbacksRef.current.onResize(ptyId, cols, rows);
          }
        } catch {
          /* ignore transient unmounted resize races */
        }
      },
      [visible],
    );

    const disposeRuntime = useCallback((ptyId: string) => {
      const entry = runtimesRef.current.get(ptyId);
      if (!entry) return;
      if (entry.rafId !== null) {
        window.cancelAnimationFrame(entry.rafId);
      }
      for (const d of entry.disposables) {
        try {
          d.dispose();
        } catch {
          /* ignore */
        }
      }
      try {
        entry.term.dispose();
      } catch {
        /* ignore */
      }
      runtimesRef.current.delete(ptyId);
      queuedOutputsRef.current.delete(ptyId);
    }, []);

    // Create / clean up per-tab Terminal + FitAddon instances keeping each buffer alive.
    useEffect(() => {
      const activeIds = new Set(tabs.map((t) => t.ptyId));
      for (const existingId of [...runtimesRef.current.keys()]) {
        if (!activeIds.has(existingId)) {
          disposeRuntime(existingId);
        }
      }

      for (const tab of tabs) {
        if (runtimesRef.current.has(tab.ptyId)) continue;
        const slot = slotRefs.current.get(tab.ptyId);
        if (!slot) continue;

        const term = new Terminal({
          theme: buildTerminalTheme(),
          fontFamily: TERMINAL_FONT_FAMILY,
          fontSize: readCssPx('--text-md', 13),
          lineHeight: 1.25,
          cursorStyle: 'block',
          cursorBlink: !reducedMotion,
          scrollback: 5000,
          convertEol: false,
          allowProposedApi: false,
        });
        const fit = new FitAddon();
        term.loadAddon(fit);
        term.open(slot);

        // Let Ctrl+L pass straight through to the shell so interactive clear stays native.
        term.attachCustomKeyEventHandler((ev) => {
          if (ev.ctrlKey && !ev.altKey && !ev.metaKey && ev.key.toLowerCase() === 'l') {
            return true;
          }
          return true;
        });

        const entry: PtyRuntimeEntry = {
          term,
          fit,
          disposables: [],
          pendingInput: '',
          rafId: null,
          lastCols: 0,
          lastRows: 0,
          hydrated: false,
        };

        const dataSub = term.onData((chunk) => {
          entry.pendingInput += chunk;
          if (entry.rafId === null) {
            entry.rafId = window.requestAnimationFrame(() => {
              entry.rafId = null;
              const batch = entry.pendingInput;
              entry.pendingInput = '';
              if (batch) {
                callbacksRef.current.onSendInput(tab.ptyId, batch);
              }
            });
          }
        });
        entry.disposables.push(dataSub);

        const initialHist = callbacksRef.current.getBufferedOutput?.(tab.ptyId) ?? '';
        if (initialHist) {
          term.write(initialHist);
        } else {
          const earlyChunks = queuedOutputsRef.current.get(tab.ptyId);
          if (earlyChunks && earlyChunks.length > 0) {
            for (const c of earlyChunks) {
              term.write(c);
            }
          }
        }
        queuedOutputsRef.current.delete(tab.ptyId);
        entry.hydrated = true;

        runtimesRef.current.set(tab.ptyId, entry);
      }
    }, [disposeRuntime, reducedMotion, tabs]);

    // Dispose everything on unmount.
    useEffect(() => {
      return () => {
        for (const ptyId of [...runtimesRef.current.keys()]) {
          disposeRuntime(ptyId);
        }
      };
    }, [disposeRuntime]);

    // Refit whenever visibility, active tab, or maximize state changes.
    useEffect(() => {
      if (!visible || !activePtyId) return;
      const frame = window.requestAnimationFrame(() => {
        fitAndSync(activePtyId);
      });
      return () => window.cancelAnimationFrame(frame);
    }, [activePtyId, fitAndSync, maximized, tabs.length, visible]);

    // Observe container resize to fit & report new { cols, rows }.
    useEffect(() => {
      const el = surfaceRef.current;
      if (!el || typeof ResizeObserver === 'undefined') return;
      const ro = new ResizeObserver(() => {
        fitAndSync(activePtyId);
      });
      ro.observe(el);
      return () => ro.disconnect();
    }, [activePtyId, fitAndSync]);

    useImperativeHandle(
      ref,
      () => ({
        writeOutput: (ptyId: string, data: string) => {
          if (!data) return;
          const entry = runtimesRef.current.get(ptyId);
          if (entry) {
            entry.term.write(data);
            return;
          }
          const arr = queuedOutputsRef.current.get(ptyId) ?? [];
          arr.push(data);
          queuedOutputsRef.current.set(ptyId, arr);
        },
        focusActive: () => {
          if (!activePtyId) return;
          runtimesRef.current.get(activePtyId)?.term.focus();
        },
        getDims: () => {
          if (activePtyId) {
            const entry = runtimesRef.current.get(activePtyId);
            if (entry) {
              return { cols: entry.term.cols, rows: entry.term.rows };
            }
          }
          const el = surfaceRef.current;
          if (!el) return null;
          const cols = Math.max(40, Math.floor(Math.max(0, el.clientWidth - 20) / 8));
          const rows = Math.max(8, Math.floor(Math.max(0, el.clientHeight - 20) / 17));
          return { cols, rows };
        },
      }),
      [activePtyId],
    );

    const activeTab = tabs.find((t) => t.ptyId === activePtyId) ?? null;

    const handleSendToAgent = () => {
      if (!activeTab) return;
      const entry = runtimesRef.current.get(activeTab.ptyId);
      const selection = entry ? entry.term.getSelection() : '';
      const bufferText = entry
        ? extractTailBufferLines(entry.term, 200)
        : callbacksRef.current.getBufferedOutput?.(activeTab.ptyId) ?? '';
      const statusLabel = activeTab.alive
        ? 'running'
        : `exit ${activeTab.exitCode ?? 0}`;
      const formatted = formatTerminalContext({
        selection,
        bufferText,
        cwd: activeTab.cwd || cwdLabel,
        statusLabel,
        maxLines: 200,
      });
      if (formatted) {
        onSendToAgent(formatted);
      }
    };

    const handleClear = () => {
      if (!activeTab) return;
      const entry = runtimesRef.current.get(activeTab.ptyId);
      entry?.term.clear();
      onClearBuffer(activeTab.ptyId);
      entry?.term.focus();
    };

    const activeStatusText = activeTab
      ? activeTab.alive
        ? 'Running'
        : `Exit ${activeTab.exitCode ?? 0}`
      : creating
        ? 'Starting…'
        : 'Disconnected';

    return (
      <div
        className={`code-xterm-root${visible ? '' : ' is-hidden'}`}
        data-testid="code-terminal-panel"
      >
        <div className="code-xterm-strip">
          <div className="code-pty-tabs" role="tablist" aria-label="Shell tabs">
            {tabs.map((tab) => {
              const isCur = tab.ptyId === activePtyId;
              const dotClass = tab.alive
                ? ''
                : tab.exitCode === 0
                  ? ' is-exited'
                  : ' is-failed';
              return (
                <div
                  key={tab.ptyId}
                  className={`code-pty-tab${isCur ? ' is-active' : ''}`}
                  data-testid="code-pty-tab"
                  data-pty-id={tab.ptyId}
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={isCur}
                    className="code-pty-tab-select"
                    onClick={() => {
                      onSelectTab(tab.ptyId);
                      window.requestAnimationFrame(() => {
                        runtimesRef.current.get(tab.ptyId)?.term.focus();
                      });
                    }}
                  >
                    <span className={`code-pty-tab-dot${dotClass}`} aria-hidden="true" />
                    <span>{tab.title}</span>
                  </button>
                  <button
                    type="button"
                    className="code-pty-tab-close"
                    data-testid="code-pty-close-btn"
                    aria-label={`Close ${tab.title}`}
                    title={`Close ${tab.title}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onCloseTab(tab.ptyId);
                    }}
                  >
                    ×
                  </button>
                </div>
              );
            })}
            <button
              type="button"
              className="code-pty-add-btn"
              data-testid="code-pty-new-btn"
              aria-label="New shell"
              title={
                canAddPtyTab(tabs)
                  ? 'New shell'
                  : 'Maximum 3 shells per session reached'
              }
              disabled={creating || !canAddPtyTab(tabs)}
              onClick={() => {
                const el = surfaceRef.current;
                const dims = el
                  ? {
                      cols: Math.max(40, Math.floor(Math.max(0, el.clientWidth - 20) / 8)),
                      rows: Math.max(8, Math.floor(Math.max(0, el.clientHeight - 20) / 17)),
                    }
                  : undefined;
                onCreateTab(dims);
              }}
            >
              +
            </button>
          </div>

          <div className="code-xterm-meta">
            <span className="code-xterm-cwd" data-testid="code-terminal-cwd" title={cwdLabel}>
              {cwdLabel}
            </span>
            <span
              className={`code-xterm-badge${
                activeTab && !activeTab.alive
                  ? activeTab.exitCode === 0
                    ? ' is-ok'
                    : ' is-fail'
                  : ''
              }`}
              data-testid="code-terminal-exit-badge"
            >
              {activeStatusText}
            </span>
            <div className="code-xterm-actions">
              <button
                type="button"
                className="code-xterm-btn"
                data-testid="code-terminal-send-to-chat-btn"
                disabled={!activeTab}
                onClick={handleSendToAgent}
              >
                Send to agent
              </button>
              <button
                type="button"
                className="code-xterm-btn"
                data-testid="code-terminal-clear-btn"
                disabled={!activeTab}
                onClick={handleClear}
              >
                Clear
              </button>
            </div>
          </div>
        </div>

        <div
          ref={surfaceRef}
          className="code-xterm-surface"
          data-testid="code-terminal-output"
          onClick={() => {
            if (activePtyId) {
              runtimesRef.current.get(activePtyId)?.term.focus();
            }
          }}
        >
          {tabs.length === 0 ? (
            <div className="code-xterm-empty">
              {creating ? 'Starting interactive shell…' : 'Open or create a shell with +'}
            </div>
          ) : (
            tabs.map((tab) => (
              <div
                key={tab.ptyId}
                ref={(el) => {
                  if (el) slotRefs.current.set(tab.ptyId, el);
                  else slotRefs.current.delete(tab.ptyId);
                }}
                className={`code-xterm-slot${tab.ptyId === activePtyId ? '' : ' is-hidden'}`}
                data-testid="code-pty-viewport"
                data-pty-id={tab.ptyId}
              />
            ))
          )}
        </div>

        {error && (
          <div className="code-xterm-err" role="alert" data-testid="code-terminal-error">
            <AlertCircleIcon size={14} />
            <span style={{ flex: 1 }}>{error}</span>
            {onDismissError && (
              <button
                type="button"
                className="code-xterm-btn"
                aria-label="Dismiss terminal error"
                onClick={onDismissError}
              >
                Dismiss
              </button>
            )}
          </div>
        )}
      </div>
    );
  },
);
