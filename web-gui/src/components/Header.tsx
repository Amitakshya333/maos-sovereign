import React, { useEffect, useState } from 'react';
import { requestActivateIsland, useIslandState } from '../ring/displayPrefs';
import { FloatingIsland } from '../ring/FloatingIsland';
import type { ActiveView } from '../types';
import { BrandMark } from './BrandMark';
import { headerSearchPlacement, resolveNotchClearancePayload } from './headerLayoutModel';
import { SearchIcon } from './icons';
import { Kbd } from './kit';
import { getPlaceBreadcrumbLabel } from './nav';
import { WindowControls } from './WindowControls';

interface HeaderProps {
  activeView: ActiveView;
  onSelectView: (view: ActiveView) => void;
  ringAvailable: boolean;
}

function isTauriDesktopShell(): boolean {
  try {
    const w = window as unknown as { __TAURI__?: unknown; __TAURI_INTERNALS__?: unknown };
    return Boolean(w.__TAURI__ || w.__TAURI_INTERNALS__);
  } catch {
    return false;
  }
}

function readInitialNotchClearance(): boolean {
  try {
    const w = window as unknown as { __MAOS_TEST_NOTCH_CLEARANCE__?: unknown };
    if (typeof w.__MAOS_TEST_NOTCH_CLEARANCE__ === 'boolean') {
      return w.__MAOS_TEST_NOTCH_CLEARANCE__;
    }
  } catch {
    /* ignore */
  }
  return false;
}

export const Header: React.FC<HeaderProps> = ({
  activeView,
  onSelectView,
  ringAvailable,
}) => {
  const island = useIslandState();
  const [compactSearch, setCompactSearch] = useState<boolean>(readInitialNotchClearance);

  useEffect(() => {
    const onTestClearance = (ev: Event) => {
      const next = resolveNotchClearancePayload((ev as CustomEvent<unknown>).detail);
      if (next !== null) setCompactSearch(next);
    };
    window.addEventListener('maos:test-notch-clearance', onTestClearance);

    if (!isTauriDesktopShell()) {
      return () => {
        window.removeEventListener('maos:test-notch-clearance', onTestClearance);
      };
    }

    let disposed = false;
    let unlisten: (() => void) | null = null;
    const w = window as unknown as {
      __TAURI__?: {
        core?: { invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T> };
        event?: {
          listen?: (event: string, cb: (ev: { payload: unknown }) => void) => Promise<() => void>;
        };
      };
    };

    const core = w.__TAURI__?.core;
    if (core?.invoke) {
      void core
        .invoke<boolean>('notch_header_clearance')
        .then((res) => {
          if (!disposed && typeof res === 'boolean') {
            setCompactSearch(res);
          }
        })
        .catch(() => undefined);
    }

    const evtListen = w.__TAURI__?.event?.listen;
    if (evtListen) {
      void evtListen('notch-header-clearance', (msg) => {
        const next = resolveNotchClearancePayload(msg?.payload);
        if (!disposed && next !== null) {
          setCompactSearch(next);
        }
      })
        .then((fn) => {
          if (disposed) fn();
          else unlisten = fn;
        })
        .catch(() => undefined);
    }

    return () => {
      disposed = true;
      window.removeEventListener('maos:test-notch-clearance', onTestClearance);
      if (unlisten) unlisten();
    };
  }, []);

  const placeLabel = getPlaceBreadcrumbLabel(activeView);
  const searchPlacement = headerSearchPlacement(compactSearch);

  return (
    <header
      className={`app-header cw-topbar${searchPlacement.compact ? ' is-notch-cleared' : ''}`}
      role="banner"
      data-tauri-drag-region="deep"
    >
      <div className="dk-shell-brand" data-tauri-drag-region="deep">
        <BrandMark size={18} />
        <span className="dk-shell-crumb" aria-label="Active workspace breadcrumb">
          maos / <strong>{placeLabel}</strong>
        </span>
      </div>

      <div className="cw-topbar-center" data-tauri-drag-region="false">
        {ringAvailable && !isTauriDesktopShell() && !searchPlacement.compact && (
          <FloatingIsland
            workingCoworker={island.workingCoworker}
            needsYouCount={island.needsYouCount}
            routineUpdates={island.routineUpdates}
            onActivate={() => {
              onSelectView('ring');
              requestActivateIsland(island.workingCoworker?.id);
            }}
          />
        )}
        <button
          type="button"
          className={searchPlacement.className}
          data-testid="quick-switcher-chip"
          title={searchPlacement.title}
          aria-label={searchPlacement.ariaLabel}
          data-tauri-drag-region="false"
          onClick={() => window.dispatchEvent(new CustomEvent('maos:open-switcher'))}
        >
          <span className="dk-search-lead">
            <SearchIcon size={13} />
            {searchPlacement.showText && (
              <span className="dk-search-placeholder">search or jump…</span>
            )}
          </span>
          {searchPlacement.showText && <Kbd>ctrl k</Kbd>}
        </button>
      </div>

      <div className="header-actions" data-tauri-drag-region="false">
        <WindowControls />
      </div>
    </header>
  );
};
