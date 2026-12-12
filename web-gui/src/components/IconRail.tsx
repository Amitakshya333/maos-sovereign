// DESIGN.md D2: 56px Icon Rail (--frame).
// Top: Coworkers · Routines · Inbox · Activity · Library · Overflow (...) with pin toggles.
// Bottom: Help · Settings · Org Logo (opens sovereignty summary).
import React, { useEffect, useRef, useState } from 'react';
import { useDisplayPrefs } from '../ring/displayPrefs';
import type { ActiveView } from '../types';
import { VIEW_NAV_ITEMS } from './ActivityBar';
import { BrandMark } from './BrandMark';
import { useTheme } from './ThemeContext';
import {
  ChevronRightIcon,
  HelpIcon,
  MoreDotsIcon,
  SettingsIcon,
  TerminalIcon,
} from './icons';

const PINNED_KEY = 'maos:rail:pinned';
const PRIMARY_IDS: readonly ActiveView[] = ['ring', 'routines', 'inbox', 'audit', 'library'];

function readPinned(): ActiveView[] {
  try {
    const raw = window.localStorage.getItem(PINNED_KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    return Array.isArray(parsed)
      ? parsed.filter((x): x is ActiveView => typeof x === 'string')
      : [];
  } catch {
    return [];
  }
}

export interface IconRailProps {
  activeView: ActiveView;
  ringAvailable: boolean;
  codeAvailable: boolean;
  needsYouCount: number;
  isDrawerOpen: boolean;
  onSelectView: (view: ActiveView) => void;
  onToggleDrawer: () => void;
  onOpenSovereignty?: () => void;
}

export const IconRail: React.FC<IconRailProps> = ({
  activeView,
  ringAvailable,
  codeAvailable,
  needsYouCount,
  isDrawerOpen,
  onSelectView,
  onToggleDrawer,
  onOpenSovereignty,
}) => {
  const { theme, setTheme } = useTheme();
  const [prefs, setPrefs] = useDisplayPrefs();
  const [pinned, setPinned] = useState<ActiveView[]>(() => readPinned());
  const [overflowOpen, setOverflowOpen] = useState(false);
  const [helpOpen, setHelpOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const wrapRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOverflowOpen(false);
        setHelpOpen(false);
        setSettingsOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOverflowOpen(false);
        setHelpOpen(false);
        setSettingsOpen(false);
      }
    };
    document.addEventListener('mousedown', onDocClick);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocClick);
      window.removeEventListener('keydown', onKey);
    };
  }, []);

  const togglePin = (id: ActiveView) => {
    setPinned((prev) => {
      const next = prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id];
      try {
        window.localStorage.setItem(PINNED_KEY, JSON.stringify(next));
      } catch {
        // optional
      }
      return next;
    });
  };

  const primaryItems = VIEW_NAV_ITEMS.filter((it) => {
    if (!ringAvailable && it.id === 'ring') return false;
    if (!codeAvailable && it.id === 'code') return false;
    return PRIMARY_IDS.includes(it.id);
  });
  const extraItems = VIEW_NAV_ITEMS.filter(
    (it) =>
      !PRIMARY_IDS.includes(it.id) &&
      (ringAvailable || it.id !== 'ring') &&
      (codeAvailable || it.id !== 'code'),
  );
  const pinnedExtras = extraItems.filter((it) => pinned.includes(it.id));

  return (
    <nav
      ref={wrapRef}
      className="cw-icon-rail"
      aria-label="Primary navigation"
      data-testid="icon-rail"
    >
      <div className="cw-rail-top">
        {primaryItems.map((item) => {
          const isActive = activeView === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`cw-rail-btn ${isActive ? 'active' : ''}`}
              onClick={() => onSelectView(item.id)}
              title={`${item.label}${item.shortcut ? ` (${item.shortcut})` : ''}`}
              aria-label={item.label}
              aria-current={isActive ? 'page' : undefined}
              data-testid={`activity-btn-${item.id}`}
            >
              {item.icon}
              {item.id === 'inbox' && needsYouCount > 0 && (
                <span className="cw-rail-badge tabular">{needsYouCount}</span>
              )}
            </button>
          );
        })}

        {pinnedExtras.map((item) => {
          const isActive = activeView === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`cw-rail-btn ${isActive ? 'active' : ''}`}
              onClick={() => onSelectView(item.id)}
              title={item.label}
              aria-label={item.label}
              aria-current={isActive ? 'page' : undefined}
              data-testid={`activity-btn-${item.id}`}
            >
              {item.icon}
            </button>
          );
        })}

        <div className="cw-rail-pop-anchor">
          <button
            type="button"
            className={`cw-rail-btn ${overflowOpen ? 'active' : ''}`}
            onClick={() => {
              setOverflowOpen((v) => !v);
              setHelpOpen(false);
              setSettingsOpen(false);
            }}
            title="More workspaces"
            aria-label="More workspaces"
            aria-expanded={overflowOpen}
            data-testid="rail-overflow-btn"
          >
            <MoreDotsIcon size={18} />
          </button>

          {overflowOpen && (
            <div className="cw-rail-popover" role="dialog" aria-label="Workspace tools">
              <div className="cw-rail-pop-title">Workspaces</div>
              <div className="cw-rail-pop-list">
                {extraItems.map((item) => {
                  const isPinned = pinned.includes(item.id);
                  return (
                    <div key={item.id} className="cw-rail-pop-row">
                      <button
                        type="button"
                        className={`cw-rail-pop-nav ${activeView === item.id ? 'active' : ''}`}
                        onClick={() => {
                          onSelectView(item.id);
                          setOverflowOpen(false);
                        }}
                      >
                        <span className="cw-rail-pop-ic">{item.icon}</span>
                        <span>{item.label}</span>
                      </button>
                      <button
                        type="button"
                        className={`cw-mini-btn ${isPinned ? 'active' : ''}`}
                        onClick={() => togglePin(item.id)}
                        aria-label={`${isPinned ? 'Unpin' : 'Pin'} ${item.label} to rail`}
                        title={isPinned ? 'Unpin from rail' : 'Pin to rail'}
                      >
                        {isPinned ? 'Pinned' : 'Pin'}
                      </button>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="cw-rail-bottom">
        {prefs.developerMode && (
          <button
            type="button"
            className={`cw-rail-btn ${isDrawerOpen ? 'active' : ''}`}
            onClick={onToggleDrawer}
            title="Toggle Developer Drawer (Ctrl+J)"
            aria-label="Toggle Developer Drawer"
            aria-pressed={isDrawerOpen}
          >
            <TerminalIcon size={17} />
          </button>
        )}

        <div className="cw-rail-pop-anchor">
          <button
            type="button"
            className={`cw-rail-btn ${helpOpen ? 'active' : ''}`}
            onClick={() => {
              setHelpOpen((v) => !v);
              setOverflowOpen(false);
              setSettingsOpen(false);
            }}
            title="Keyboard shortcuts & help"
            aria-label="Help and shortcuts"
            aria-expanded={helpOpen}
          >
            <HelpIcon size={18} />
          </button>

          {helpOpen && (
            <div className="cw-rail-popover" role="dialog" aria-label="Keyboard shortcuts">
              <div className="cw-rail-pop-title">Shortcuts</div>
              <ul className="cw-shortcut-list">
                <li><span>Search conversations</span><kbd>Ctrl+K</kbd></li>
                <li><span>New thread</span><kbd>Ctrl+N</kbd></li>
                <li><span>Close panel or menu</span><kbd>Esc</kbd></li>
                <li><span>Switch workspace</span><kbd>Alt+1..0</kbd></li>
              </ul>
            </div>
          )}
        </div>

        <div className="cw-rail-pop-anchor">
          <button
            type="button"
            className={`cw-rail-btn ${settingsOpen ? 'active' : ''}`}
            onClick={() => {
              setSettingsOpen((v) => !v);
              setOverflowOpen(false);
              setHelpOpen(false);
            }}
            title="Appearance & Preferences"
            aria-label="Preferences"
            aria-expanded={settingsOpen}
            data-testid="rail-settings-btn"
          >
            <SettingsIcon size={18} />
          </button>

          {settingsOpen && (
            <div className="cw-rail-popover settings-popover" role="dialog" aria-label="Preferences">
              <div className="cw-rail-pop-title">Appearance</div>
              <div className="theme-segmented" role="group" aria-label="Color theme">
                {(['dark', 'light', 'high-contrast'] as const).map((t) => (
                  <button
                    key={t}
                    type="button"
                    className={`theme-seg-btn ${theme === t ? 'active' : ''}`}
                    onClick={() => setTheme(t)}
                    aria-pressed={theme === t}
                  >
                    {t === 'dark' ? 'Dark' : t === 'light' ? 'Light' : 'Contrast'}
                  </button>
                ))}
              </div>
              <div className="cw-rail-pop-sep" />
              <div className="cw-rail-pop-title">Activity display</div>
              <label className="settings-toggle-row">
                <span>Show developer telemetry</span>
                <input
                  type="checkbox"
                  checked={prefs.developerMode}
                  onChange={(e) => setPrefs({ developerMode: e.target.checked })}
                />
              </label>
              <label className="settings-toggle-row">
                <span>Reasoning inside Steps</span>
                <input
                  type="checkbox"
                  checked={prefs.reasoning === 'on'}
                  onChange={(e) => setPrefs({ reasoning: e.target.checked ? 'on' : 'off' })}
                />
              </label>
              <div className="cw-rail-pop-sep" />
              <button
                type="button"
                className="cw-rail-pop-nav"
                onClick={() => {
                  onSelectView('memory');
                  setSettingsOpen(false);
                }}
                data-testid="rail-open-memory-btn"
              >
                <span>
                  Memory & About me <ChevronRightIcon size={13} />
                </span>
              </button>
              <button
                type="button"
                className="cw-rail-pop-nav"
                onClick={() => {
                  onSelectView('vault');
                  setSettingsOpen(false);
                }}
                data-testid="rail-open-vault-btn"
              >
                <span>
                  Company vault <ChevronRightIcon size={13} />
                </span>
              </button>
              <button
                type="button"
                className="cw-rail-pop-nav"
                onClick={() => {
                  onSelectView('settings');
                  setSettingsOpen(false);
                }}
                data-testid="rail-open-full-settings-btn"
              >
                <span>
                  All settings <ChevronRightIcon size={13} />
                </span>
              </button>
            </div>
          )}
        </div>

        <button
          type="button"
          className="cw-rail-btn cw-rail-logo"
          onClick={onOpenSovereignty}
          title="MAOS Sovereign — view local security checks"
          aria-label="View sovereignty status"
        >
          <BrandMark size={18} />
        </button>
      </div>
    </nav>
  );
};
