// App-wide quick switcher (Ctrl/Cmd+K) and command palette (Ctrl/Cmd+Shift+P).
// One overlay, two item sets: switch mode lists views + recent threads,
// palette mode lists actions. Arrow keys navigate, Enter runs, Esc closes.
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { listThreads } from '../ring/ringClient';
import type { RingThreadSummary } from '../ring/ringTypes';
import type { ActiveView } from '../types';
import type { ViewNavItem } from './ActivityBar';
import { SearchIcon } from './icons';

export type CommandOverlayMode = 'switch' | 'palette';

interface CommandOverlayProps {
  mode: CommandOverlayMode;
  navItems: ViewNavItem[];
  onClose: () => void;
  onSelectView: (view: ActiveView) => void;
  onToggleTheme: () => void;
}

interface OverlayItem {
  id: string;
  label: string;
  hint?: string;
  run: () => void;
}

export const CommandOverlay: React.FC<CommandOverlayProps> = ({
  mode,
  navItems,
  onClose,
  onSelectView,
  onToggleTheme,
}) => {
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const [threads, setThreads] = useState<RingThreadSummary[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    if (mode !== 'switch') return;
    let cancelled = false;
    void listThreads(5)
      .then((lst) => {
        if (!cancelled) setThreads(lst);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [mode]);

  const items = useMemo<OverlayItem[]>(() => {
    if (mode === 'palette') {
      return [
        {
          id: 'action-switch-model',
          label: 'Switch model…',
          hint: 'Models & VRAM',
          run: () => onSelectView('models'),
        },
        {
          id: 'action-new-thread',
          label: 'New thread',
          hint: 'Coworkers',
          run: () => {
            try {
              window.localStorage.setItem('maos:cw:new-thread', '1');
            } catch {
              // storage optional
            }
            window.dispatchEvent(new CustomEvent('maos:new-thread'));
            onSelectView('ring');
          },
        },
        {
          id: 'action-toggle-theme',
          label: 'Toggle theme',
          run: () => onToggleTheme(),
        },
        {
          id: 'action-open-settings',
          label: 'Open settings',
          run: () => onSelectView('settings'),
        },
        {
          id: 'action-copy-window-info',
          label: 'Copy window info',
          run: () => {
            const info = `MAOS Sovereign · ${window.innerWidth}×${window.innerHeight} · ${navigator.userAgent}`;
            void navigator.clipboard?.writeText(info).catch(() => undefined);
          },
        },
      ];
    }
    const viewItems: OverlayItem[] = navItems.map((v) => ({
      id: `view-${v.id}`,
      label: v.label,
      hint: v.shortcut || undefined,
      run: () => onSelectView(v.id),
    }));
    const threadItems: OverlayItem[] = threads.map((t) => ({
      id: `thread-${t.thread_id}`,
      label: t.title?.trim() ? t.title : 'Untitled thread',
      hint: 'Coworkers',
      run: () => {
        try {
          window.localStorage.setItem('maos:cw:active-thread', t.thread_id);
          if (t.bot_id) {
            window.localStorage.setItem('maos:cw:active-bot', t.bot_id);
          }
        } catch {
          // storage optional
        }
        window.dispatchEvent(
          new CustomEvent('maos:select-thread', {
            detail: { threadId: t.thread_id, botId: t.bot_id ?? undefined },
          }),
        );
        onSelectView('ring');
      },
    }));
    return [...viewItems, ...threadItems];
  }, [mode, navItems, threads, onSelectView, onToggleTheme]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (i) => i.label.toLowerCase().includes(q) || (i.hint ?? '').toLowerCase().includes(q),
    );
  }, [items, query]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query, mode]);

  const runItem = (item: OverlayItem) => {
    onClose();
    item.run();
  };

  return (
    <div
      className="command-overlay-backdrop"
      data-testid="command-overlay"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="command-overlay-panel surface-card"
        role="dialog"
        aria-modal="true"
        aria-label={mode === 'switch' ? 'Quick switcher' : 'Command palette'}
      >
        <div className="command-input-row">
          <SearchIcon size={15} className="command-input-icon" />
          <input
            ref={inputRef}
            className="command-input"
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
          <kbd className="command-kbd">Esc</kbd>
        </div>
        <div className="command-list" role="listbox" aria-label="Commands">
          {visible.length === 0 ? (
            <div className="command-empty">No matches</div>
          ) : (
            visible.map((item, i) => (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={i === activeIndex}
                className={`command-item${i === activeIndex ? ' active' : ''}`}
                onClick={() => runItem(item)}
                onMouseEnter={() => setActiveIndex(i)}
              >
                <span className="command-item-label">{item.label}</span>
                {item.hint ? <span className="command-item-hint tabular">{item.hint}</span> : null}
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
