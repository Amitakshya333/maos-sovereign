// App-wide quick switcher (Ctrl/Cmd+K) and command palette (Ctrl/Cmd+Shift+P).
// Reuses the shared Sovereign Island command model from ./commandPaletteData
// so navigation, actions, ranking, and thread/routine/vault/library search
// have a single source of truth.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { verifyAudit } from '../api/client';
import { useDisplayPrefs, type ToolActivityDisplay } from '../ring/displayPrefs';
import {
  getVaultTree,
  listLibraryFiles,
  listRoutines,
  listThreads,
  listUndo,
  patchRoutine,
  runRoutineNow,
  undoJournal,
} from '../ring/ringClient';
import type { RingThreadSummary, RoutineRow, VaultTreeNode } from '../ring/ringTypes';
import type { ActiveView } from '../types';
import type { ViewNavItem } from './ActivityBar';
import {
  APP_DESTINATIONS,
  buildPaletteItems,
  buildQuickActions,
  filterAndRankCommandItems,
  pauseEnabledRoutinesClientSide,
  resumePausedRoutinesClientSide,
  type AppDestination,
  type CommandItemDeps,
  type PaletteItem,
  type RecentFileRef,
  type VaultNoteRef,
} from './commandPaletteData';
import { SearchIcon } from './icons';
import { Kbd } from './kit';
import { useTheme } from './ThemeContext';
import '../styles/commandPalette.css';

export type CommandOverlayMode = 'switch' | 'palette';

interface CommandOverlayProps {
  mode: CommandOverlayMode;
  navItems: ViewNavItem[];
  onClose: () => void;
  onSelectView: (view: ActiveView) => void;
  onToggleTheme: () => void;
}

const PAUSED_ROUTINES_KEY = 'maos:cmd:paused-routines';
const TOOL_ACTIVITY_ORDER: readonly ToolActivityDisplay[] = ['off', 'summary', 'full'];

function nextToolActivity(current: ToolActivityDisplay): ToolActivityDisplay {
  const idx = TOOL_ACTIVITY_ORDER.indexOf(current);
  return TOOL_ACTIVITY_ORDER[(idx + 1) % TOOL_ACTIVITY_ORDER.length];
}

function readPausedRoutineIds(): string[] {
  try {
    const raw = window.sessionStorage.getItem(PAUSED_ROUTINES_KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

function writePausedRoutineIds(ids: string[]): void {
  try {
    if (ids.length === 0) {
      window.sessionStorage.removeItem(PAUSED_ROUTINES_KEY);
    } else {
      window.sessionStorage.setItem(PAUSED_ROUTINES_KEY, JSON.stringify(ids));
    }
  } catch {
    // storage optional
  }
}

function flattenVaultNotes(nodes: readonly VaultTreeNode[], out: VaultNoteRef[], limit = 15): void {
  for (const node of nodes) {
    if (out.length >= limit) return;
    if (node.kind !== 'folder' && node.path) {
      out.push({ path: node.path, title: node.title || node.name });
    }
    if (node.children && node.children.length > 0) {
      flattenVaultNotes(node.children, out, limit);
    }
  }
}

function groupLabelFor(item: PaletteItem): string {
  if (item.group) return item.group;
  switch (item.kind) {
    case 'view':
      return 'go to';
    case 'thread':
      return 'threads';
    case 'routine':
      return 'routines';
    case 'note':
      return 'vault';
    case 'file':
      return 'files';
    case 'shortcut':
      return 'shortcuts';
    default:
      return 'actions';
  }
}

interface GroupedItems {
  group: string;
  entries: Array<{ item: PaletteItem; index: number }>;
}

function groupItems(items: readonly PaletteItem[]): GroupedItems[] {
  const groups: GroupedItems[] = [];
  const indexByGroup = new Map<string, number>();
  items.forEach((item, index) => {
    const group = groupLabelFor(item);
    const existing = indexByGroup.get(group);
    if (existing !== undefined) {
      groups[existing].entries.push({ item, index });
    } else {
      indexByGroup.set(group, groups.length);
      groups.push({ group, entries: [{ item, index }] });
    }
  });
  return groups;
}

export const CommandOverlay: React.FC<CommandOverlayProps> = ({
  mode,
  navItems,
  onClose,
  onSelectView,
  onToggleTheme,
}) => {
  const { theme, setTheme } = useTheme();
  const [displayPrefs, setDisplayPrefs] = useDisplayPrefs();
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const [threads, setThreads] = useState<RingThreadSummary[]>([]);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [vaultNotes, setVaultNotes] = useState<VaultNoteRef[]>([]);
  const [recentFiles, setRecentFiles] = useState<RecentFileRef[]>([]);
  const [pausedRoutineIds, setPausedRoutineIds] = useState<string[]>(readPausedRoutineIds);
  const inputRef = useRef<HTMLInputElement>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    let cancelled = false;
    void listRoutines()
      .then((lst) => {
        if (!cancelled) setRoutines(lst);
      })
      .catch(() => undefined);

    if (mode === 'switch') {
      void listThreads(5)
        .then((lst) => {
          if (!cancelled) setThreads(lst);
        })
        .catch(() => undefined);
      void getVaultTree()
        .then((scopes) => {
          if (cancelled) return;
          const notes: VaultNoteRef[] = [];
          for (const sc of scopes) {
            flattenVaultNotes(sc.nodes ?? [], notes, 15);
            if (notes.length >= 15) break;
          }
          setVaultNotes(notes);
        })
        .catch(() => undefined);
      void listLibraryFiles()
        .then((files) => {
          if (!cancelled) {
            setRecentFiles(files.slice(0, 10).map((f) => ({ path: f.vpath, name: f.name })));
          }
        })
        .catch(() => undefined);
    }
    return () => {
      cancelled = true;
    };
  }, [mode]);

  const destinations = useMemo<readonly AppDestination[]>(() => {
    if (navItems.length === 0) return APP_DESTINATIONS;
    const allowedIds = new Set<string>(navItems.map((n) => n.id));
    const filtered = APP_DESTINATIONS.filter((d) => allowedIds.has(d.id));
    return filtered.length > 0 ? filtered : APP_DESTINATIONS;
  }, [navItems]);

  const selectThread = useCallback(
    (threadId: string, botId?: string) => {
      try {
        window.localStorage.setItem('maos:cw:active-thread', threadId);
        if (botId) {
          window.localStorage.setItem('maos:cw:active-bot', botId);
        }
      } catch {
        // storage optional
      }
      window.dispatchEvent(
        new CustomEvent('maos:select-thread', {
          detail: { threadId, botId },
        }),
      );
      onSelectView('ring');
    },
    [onSelectView],
  );

  const deps = useMemo<CommandItemDeps>(
    () => ({
      onSelectView: (viewId) => onSelectView(viewId as ActiveView),
      onToggleTheme,
      onSetTheme: (nextTheme) => setTheme(nextTheme),
      currentTheme: theme,
      displayPrefs,
      onToggleDeveloperMode: () => {
        setDisplayPrefs({ developerMode: !displayPrefs.developerMode });
      },
      onToggleReasoning: () => {
        setDisplayPrefs({ reasoning: displayPrefs.reasoning === 'on' ? 'off' : 'on' });
      },
      onCycleToolActivity: () => {
        setDisplayPrefs({ toolActivity: nextToolActivity(displayPrefs.toolActivity) });
      },
      onNewThread: () => {
        try {
          window.localStorage.setItem('maos:cw:new-thread', '1');
        } catch {
          // storage optional
        }
        window.dispatchEvent(new CustomEvent('maos:new-thread'));
        onSelectView('ring');
      },
      onNewRoutine: () => {
        try {
          window.localStorage.setItem('maos:routines:new', '1');
        } catch {
          // storage optional
        }
        window.dispatchEvent(new CustomEvent('maos:new-routine'));
        onSelectView('routines');
      },
      onOpenSettings: () => onSelectView('settings'),
      onVerifyAudit: () => {
        void verifyAudit().catch(() => undefined);
        onSelectView('audit');
      },
      onUndoLast: () => {
        void listUndo()
          .then((entries) => {
            if (entries[0]) return undoJournal(entries[0].journal_id);
            return undefined;
          })
          .catch(() => undefined);
      },
      onRunRoutineNow: (routineId) => {
        void runRoutineNow(routineId).catch(() => undefined);
        onSelectView('routines');
      },
      onPauseAllRoutines: () => {
        void pauseEnabledRoutinesClientSide(routines, patchRoutine).then(({ pausedIds }) => {
          if (pausedIds.length > 0) {
            writePausedRoutineIds(pausedIds);
            setPausedRoutineIds(pausedIds);
          }
        });
      },
      onResumePausedRoutines: () => {
        void resumePausedRoutinesClientSide(pausedRoutineIds, patchRoutine).then(() => {
          writePausedRoutineIds([]);
          setPausedRoutineIds([]);
        });
      },
      onCopyWindowInfo: () => {
        const info = `MAOS Sovereign · ${window.innerWidth}×${window.innerHeight} · ${navigator.userAgent}`;
        void navigator.clipboard?.writeText(info).catch(() => undefined);
      },
      onSelectThread: selectThread,
      onOpenVaultNote: (notePath) => {
        try {
          window.localStorage.setItem('maos:vault:selected-path', notePath);
        } catch {
          // storage optional
        }
        onSelectView('vault');
      },
      onOpenLibraryFile: (filePath) => {
        try {
          window.localStorage.setItem('maos:library:selected-path', filePath);
        } catch {
          // storage optional
        }
        onSelectView('library');
      },
    }),
    [
      onSelectView,
      onToggleTheme,
      setTheme,
      theme,
      displayPrefs,
      setDisplayPrefs,
      routines,
      pausedRoutineIds,
      selectThread,
    ],
  );

  const items = useMemo<PaletteItem[]>(() => {
    if (mode === 'palette') {
      return buildQuickActions({ routines, pausedRoutineIds, deps });
    }
    return buildPaletteItems({
      destinations,
      threads,
      routines,
      vaultNotes,
      recentFiles,
      pausedRoutineIds,
      deps,
    });
  }, [mode, destinations, threads, routines, vaultNotes, recentFiles, pausedRoutineIds, deps]);

  const visible = useMemo(() => filterAndRankCommandItems(items, query), [items, query]);
  const grouped = useMemo(
    () => (query.trim().length === 0 ? groupItems(visible) : null),
    [visible, query],
  );

  useEffect(() => {
    setActiveIndex(0);
  }, [query, mode]);

  useEffect(() => {
    optionRefs.current[activeIndex]?.scrollIntoView({ block: 'nearest' });
  }, [activeIndex]);

  const runItem = (item: PaletteItem) => {
    onClose();
    item.run();
  };

  const renderOption = (item: PaletteItem, index: number) => (
    <button
      key={item.id}
      ref={(el) => {
        optionRefs.current[index] = el;
      }}
      type="button"
      role="option"
      aria-selected={index === activeIndex}
      className={`dk-cmd-item${index === activeIndex ? ' active' : ''}`}
      onClick={() => runItem(item)}
      onMouseEnter={() => setActiveIndex(index)}
    >
      <span className="dk-cmd-item-label">{item.label}</span>
      <span className="dk-cmd-item-right">
        {item.hint ? <span className="dk-cmd-item-hint">{item.hint}</span> : null}
        {item.shortcut ? <Kbd>{item.shortcut}</Kbd> : null}
      </span>
    </button>
  );

  return (
    <div
      className="dk-cmd-backdrop"
      data-testid="command-overlay"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="dk-cmd-panel"
        role="dialog"
        aria-modal="true"
        aria-label={mode === 'switch' ? 'Quick switcher' : 'Command palette'}
      >
        <div className="dk-cmd-input-row">
          <SearchIcon size={15} className="dk-cmd-input-icon" />
          <input
            ref={inputRef}
            className="dk-cmd-input"
            data-testid="command-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                if (visible.length > 0) setActiveIndex((i) => (i + 1) % visible.length);
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                if (visible.length > 0) {
                  setActiveIndex((i) => (i - 1 + visible.length) % visible.length);
                }
              } else if (e.key === 'Enter') {
                e.preventDefault();
                const item = visible[activeIndex];
                if (item) runItem(item);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                onClose();
              }
            }}
            placeholder={mode === 'switch' ? 'Switch or search…' : 'Type a command…'}
            aria-label={mode === 'switch' ? 'Quick switcher search' : 'Command search'}
          />
          <Kbd>Esc</Kbd>
        </div>
        <div className="dk-cmd-list" role="listbox" aria-label="Commands">
          {visible.length === 0 ? (
            <div className="dk-cmd-empty">No matches</div>
          ) : grouped ? (
            grouped.map((g) => (
              <div key={g.group} className="dk-cmd-group" role="group" aria-label={g.group}>
                <div className="dk-cmd-group-label" aria-hidden="true">
                  {g.group}
                </div>
                {g.entries.map(({ item, index }) => renderOption(item, index))}
              </div>
            ))
          ) : (
            visible.map((item, i) => renderOption(item, i))
          )}
        </div>
        <div className="dk-cmd-footer" aria-hidden="true">
          <div className="dk-cmd-footer-hints">
            <span className="dk-cmd-footer-pair">
              <Kbd>↑↓</Kbd>
              <span>move</span>
            </span>
            <span className="dk-cmd-footer-pair">
              <Kbd>↵</Kbd>
              <span>open</span>
            </span>
          </div>
          <span className="dk-cmd-footer-pair">
            <Kbd>Esc</Kbd>
            <span>close</span>
          </span>
        </div>
      </div>
    </div>
  );
};
