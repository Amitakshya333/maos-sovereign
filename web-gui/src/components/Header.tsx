import React, { useEffect, useRef, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { requestActivateIsland, useDisplayPrefs, useIslandState } from '../ring/displayPrefs';
import { FloatingIsland } from '../ring/FloatingIsland';
import type { ActiveView } from '../types';
import { VIEW_NAV_ITEMS } from './ActivityBar';
import { BrandMark } from './BrandMark';
import { useTheme } from './ThemeContext';
import { MoonIcon, SearchIcon, SettingsIcon, SunIcon, TerminalIcon } from './icons';
import { headerSearchPlacement, resolveNotchClearancePayload } from './headerLayoutModel';
import { WindowControls } from './WindowControls';

interface HeaderProps {
  activeView: ActiveView;
  onSelectView: (view: ActiveView) => void;
  drawerOpen: boolean;
  onToggleDrawer: () => void;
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
  drawerOpen,
  onToggleDrawer,
}) => {
  const { theme, setTheme } = useTheme();
  const { health, apiOnline, status, token, authNeeded } = useSession();
  const [prefs, setPrefs] = useDisplayPrefs();
  const island = useIslandState();
  const [sovOpen, setSovOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [compactSearch, setCompactSearch] = useState<boolean>(readInitialNotchClearance);
  const sovRef = useRef<HTMLDivElement | null>(null);
  const settingsRef = useRef<HTMLDivElement | null>(null);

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

  useEffect(() => {
    const onOpenSov = () => {
      setSovOpen((v) => !v);
      setSettingsOpen(false);
    };
    window.addEventListener('maos:open-sovereignty', onOpenSov);
    return () => window.removeEventListener('maos:open-sovereignty', onOpenSov);
  }, []);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      const t = e.target as Node;
      if (sovOpen && sovRef.current && !sovRef.current.contains(t)) setSovOpen(false);
      if (settingsOpen && settingsRef.current && !settingsRef.current.contains(t)) setSettingsOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setSovOpen(false);
        setSettingsOpen(false);
      }
    };
    document.addEventListener('mousedown', onDocClick);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocClick);
      window.removeEventListener('keydown', onKey);
    };
  }, [sovOpen, settingsOpen]);

  const currentNav = VIEW_NAV_ITEMS.find((item) => item.id === activeView);

  const apiLabel =
    apiOnline === true ? 'API Healthy' : apiOnline === false ? 'API Offline' : 'API Checking';
  const apiTone = apiOnline === true ? 'green' : apiOnline === false ? 'red' : 'amber';

  const netStatus = status?.net_status.status;
  const netLabel =
    netStatus === 'clean'
      ? '0 external connections'
      : netStatus === 'violation'
        ? 'External egress detected'
        : netStatus === 'monitor_error'
          ? 'Egress monitor error'
          : 'Egress checking';
  const netTone =
    netStatus === 'clean'
      ? 'green'
      : netStatus === 'violation'
        ? 'red'
        : netStatus === 'monitor_error'
          ? 'amber'
          : 'muted';

  const modelLabel = status?.model_resident ? status.model_resident : 'Model Idle';
  const modelTone = status?.model_resident ? 'green' : 'muted';

  const auditLabel =
    status == null ? 'Audit pending' : status.audit_ok ? 'Audit verified' : 'Audit alert';
  const auditTone = status == null ? 'muted' : status.audit_ok ? 'green' : 'red';

  const tokenLabel = !token || authNeeded ? 'Session token required' : 'Session ready';
  const tokenTone = !token || authNeeded ? 'amber' : 'green';

  const modeTag = health?.mode ? (health.mode.toLowerCase() === 'lan' ? 'LAN' : 'Loopback') : 'Offline';

  const vramUsed = status?.vram_used_mb ?? null;
  const vramTotal = status?.vram_total_mb ?? null;
  const queueDepth = status?.gpu_queue_depth ?? 0;

  // Single calm sovereignty badge summary (P1.1)
  const hasViolation = netStatus === 'violation' || status?.audit_ok === false || apiOnline === false;
  const hasWarn = !hasViolation && (apiOnline == null || netStatus === 'monitor_error' || !token || authNeeded);
  const badgeTone = hasViolation ? 'red' : hasWarn ? 'amber' : 'green';
  const badgeText = hasViolation
    ? 'on-device · attention needed'
    : `on-device · 0 external · ${status?.audit_ok === false ? 'audit alert' : 'audited'}`;
  const searchPlacement = headerSearchPlacement(compactSearch);

  return (
    <header
      className={`app-header cw-topbar${searchPlacement.compact ? ' is-notch-cleared' : ''}`}
      role="banner"
      data-tauri-drag-region="deep"
    >
      <div className="header-brand" data-tauri-drag-region="deep">
        <div className="brand-lockup">
          <BrandMark size={18} />
          <div className="brand-copy">
            <span className="brand-name">MAOS Sovereign</span>
            <span className="brand-crumb" aria-label="Active workspace breadcrumb">
              <span className="brand-crumb-sep" aria-hidden="true">/</span>
              <strong>{currentNav?.label ?? 'Coworkers'}</strong>
            </span>
          </div>
        </div>

        {prefs.developerMode && (
          <span className="mode-pill tabular" title="Daemon network binding mode">
            {modeTag}
          </span>
        )}
      </div>

      <div className="cw-topbar-center" data-tauri-drag-region="false">
        {!isTauriDesktopShell() && !searchPlacement.compact && (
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
          <SearchIcon size={13} />
          {searchPlacement.showText && (
            <span>
              Ctrl+K<span className="quick-switcher-chip-extra"> · Switch or Search</span>
            </span>
          )}
        </button>
      </div>

      <div className="header-actions" data-tauri-drag-region="false">
        <span className="vram-chip tabular" data-testid="vram-chip" title="Local GPU memory">
          {vramUsed != null && vramTotal != null && vramTotal > 0
            ? `VRAM ${(vramUsed / 1024).toFixed(1)}/${(vramTotal / 1024).toFixed(1)} GB${queueDepth > 0 ? ` · Queue ${queueDepth}` : ''}`
            : 'GPU Unavailable'}
        </span>
        <div className="header-popover-wrap" ref={sovRef}>
          <button
            type="button"
            className="sovereignty-badge tabular"
            aria-expanded={sovOpen}
            aria-haspopup="dialog"
            aria-label={badgeText}
            title={badgeText}
            data-testid="sovereignty-badge"
            onClick={() => {
              setSovOpen((v) => !v);
              setSettingsOpen(false);
            }}
          >
            <span className={`status-dot ${badgeTone}`} />
            <span className="sov-badge-text">
              {hasViolation ? (
                badgeText
              ) : (
                <>
                  on-device<span className="sov-badge-mid"> · 0 external</span> ·{' '}
                  {status?.audit_ok === false ? 'audit alert' : 'audited'}
                </>
              )}
            </span>
          </button>

          {sovOpen && (
            <div className="header-popover surface-card" role="dialog" aria-label="Sovereignty checks" data-testid="sovereignty-popover">
              <div className="header-popover-title">Sovereignty Checks</div>
              <div className="sov-check-list">
                <button
                  type="button"
                  className="sov-check-row"
                  onClick={() => {
                    onSelectView('monitor');
                    setSovOpen(false);
                  }}
                >
                  <span className={`status-dot ${apiTone}`} />
                  <span className="sov-check-name">Local Daemon</span>
                  <span className="sov-check-val tabular">{apiLabel}</span>
                </button>
                <button
                  type="button"
                  className="sov-check-row"
                  onClick={() => {
                    setSovOpen(false);
                    if (authNeeded) {
                      window.setTimeout(
                        () => window.dispatchEvent(new CustomEvent('maos:focus-token')),
                        0,
                      );
                    } else {
                      onSelectView('settings');
                    }
                  }}
                >
                  <span className={`status-dot ${tokenTone}`} />
                  <span className="sov-check-name">Authentication</span>
                  <span className="sov-check-val tabular">{tokenLabel}</span>
                </button>
                <button
                  type="button"
                  className="sov-check-row"
                  onClick={() => {
                    onSelectView('models');
                    setSovOpen(false);
                  }}
                >
                  <span className={`status-dot ${modelTone}`} />
                  <span className="sov-check-name">Local Runtime</span>
                  <span className="sov-check-val tabular">{modelLabel}</span>
                </button>
                <button
                  type="button"
                  className="sov-check-row"
                  onClick={() => {
                    onSelectView('monitor');
                    setSovOpen(false);
                  }}
                >
                  <span className={`status-dot ${netTone}`} />
                  <span className="sov-check-name">Network Egress</span>
                  <span className="sov-check-val tabular">{netLabel}</span>
                </button>
                <button
                  type="button"
                  className="sov-check-row"
                  onClick={() => {
                    onSelectView('audit');
                    setSovOpen(false);
                  }}
                >
                  <span className={`status-dot ${auditTone}`} />
                  <span className="sov-check-name">HMAC Audit Chain</span>
                  <span className="sov-check-val tabular">{auditLabel}</span>
                </button>
              </div>
            </div>
          )}
        </div>

        {prefs.developerMode && (
          <button
            type="button"
            className={`icon-btn ${drawerOpen ? 'active' : ''}`}
            onClick={onToggleDrawer}
            title="Toggle Telemetry Drawer (Ctrl+J or Alt+C)"
            aria-label="Toggle Telemetry Drawer"
            aria-expanded={drawerOpen}
          >
            <TerminalIcon size={15} />
          </button>
        )}

        <div className="header-popover-wrap" ref={settingsRef}>
          <button
            type="button"
            className={`icon-btn ${settingsOpen ? 'active' : ''}`}
            onClick={() => {
              setSettingsOpen((v) => !v);
              setSovOpen(false);
            }}
            title="Appearance & display settings"
            aria-label="Settings"
            aria-expanded={settingsOpen}
            aria-haspopup="dialog"
            data-testid="settings-btn"
          >
            <SettingsIcon size={15} />
          </button>

          {settingsOpen && (
            <div className="header-popover settings-popover surface-card" role="dialog" aria-label="Settings" data-testid="settings-popover">
              <div className="header-popover-title">Settings</div>

              <div className="settings-section">
                <div className="settings-label">Appearance</div>
                <div className="theme-segmented" role="group" aria-label="Appearance mode">
                  <button
                    type="button"
                    className={`theme-seg-btn ${theme === 'light' ? 'active' : ''}`}
                    onClick={() => setTheme('light')}
                    aria-pressed={theme === 'light'}
                    data-testid={theme === 'dark' ? 'toggle-theme-btn' : undefined}
                  >
                    <SunIcon size={13} />
                    <span>Light</span>
                  </button>
                  <button
                    type="button"
                    className={`theme-seg-btn ${theme === 'dark' ? 'active' : ''}`}
                    onClick={() => setTheme('dark')}
                    aria-pressed={theme === 'dark'}
                    data-testid={theme !== 'dark' ? 'toggle-theme-btn' : undefined}
                  >
                    <MoonIcon size={13} />
                    <span>Dark</span>
                  </button>
                  <button
                    type="button"
                    className={`theme-seg-btn ${theme === 'high-contrast' ? 'active' : ''}`}
                    onClick={() => setTheme('high-contrast')}
                    aria-pressed={theme === 'high-contrast'}
                  >
                    <span>High</span>
                  </button>
                </div>
              </div>

              <div className="settings-section">
                <label className="settings-toggle-row">
                  <span>
                    <strong>Developer mode</strong>
                    <span className="settings-hint">Show bottom status bar and telemetry drawer</span>
                  </span>
                  <input
                    type="checkbox"
                    checked={prefs.developerMode}
                    onChange={(e) => setPrefs({ developerMode: e.target.checked })}
                    data-testid="developer-mode-toggle"
                  />
                </label>
              </div>

              <div className="settings-section">
                <div className="settings-label">Reasoning traces</div>
                <div className="theme-segmented" role="group" aria-label="Reasoning display">
                  {(['off', 'on'] as const).map((val) => (
                    <button
                      key={val}
                      type="button"
                      className={`theme-seg-btn ${prefs.reasoning === val ? 'active' : ''}`}
                      onClick={() => setPrefs({ reasoning: val })}
                      aria-pressed={prefs.reasoning === val}
                    >
                      {val}
                    </button>
                  ))}
                </div>
              </div>

              <div className="settings-section">
                <div className="settings-label">Tool activity</div>
                <div className="theme-segmented" role="group" aria-label="Tool activity display">
                  {(['off', 'summary', 'full'] as const).map((val) => (
                    <button
                      key={val}
                      type="button"
                      className={`theme-seg-btn ${prefs.toolActivity === val ? 'active' : ''}`}
                      onClick={() => setPrefs({ toolActivity: val })}
                      aria-pressed={prefs.toolActivity === val}
                    >
                      {val}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          )}
        </div>
        <WindowControls />
      </div>
    </header>
  );
};
