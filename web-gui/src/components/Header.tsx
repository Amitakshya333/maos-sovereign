import React, { useEffect, useRef, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { requestActivateIsland, useDisplayPrefs, useIslandState } from '../ring/displayPrefs';
import { FloatingIsland } from '../ring/FloatingIsland';
import type { ActiveView } from '../types';
import { VIEW_NAV_ITEMS } from './ActivityBar';
import { BrandMark } from './BrandMark';
import { useTheme } from './ThemeContext';
import { MoonIcon, SettingsIcon, SunIcon, TerminalIcon } from './icons';

interface HeaderProps {
  activeView: ActiveView;
  onSelectView: (view: ActiveView) => void;
  drawerOpen: boolean;
  onToggleDrawer: () => void;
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
  const sovRef = useRef<HTMLDivElement | null>(null);
  const settingsRef = useRef<HTMLDivElement | null>(null);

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

  // Single calm sovereignty badge summary (P1.1)
  const hasViolation = netStatus === 'violation' || status?.audit_ok === false || apiOnline === false;
  const hasWarn = !hasViolation && (apiOnline == null || netStatus === 'monitor_error' || !token || authNeeded);
  const badgeTone = hasViolation ? 'red' : hasWarn ? 'amber' : 'green';
  const badgeText = hasViolation
    ? 'on-device · attention needed'
    : `on-device · 0 external · ${status?.audit_ok === false ? 'audit alert' : 'audited'}`;

  return (
    <header className="app-header cw-topbar" role="banner">
      <div className="header-brand">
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

      <div className="cw-topbar-center">
        <FloatingIsland
          workingCoworker={island.workingCoworker}
          needsYouCount={island.needsYouCount}
          routineUpdates={island.routineUpdates}
          onActivate={() => {
            onSelectView('ring');
            requestActivateIsland(island.workingCoworker?.id);
          }}
        />
      </div>

      <div className="header-actions">
        <div className="header-popover-wrap" ref={sovRef}>
          <button
            type="button"
            className="sovereignty-badge tabular"
            aria-expanded={sovOpen}
            aria-haspopup="dialog"
            data-testid="sovereignty-badge"
            onClick={() => {
              setSovOpen((v) => !v);
              setSettingsOpen(false);
            }}
          >
            <span className={`status-dot ${badgeTone}`} />
            <span>{badgeText}</span>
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
                <div className="sov-check-row">
                  <span className={`status-dot ${tokenTone}`} />
                  <span className="sov-check-name">Authentication</span>
                  <span className="sov-check-val tabular">{tokenLabel}</span>
                </div>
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
      </div>
    </header>
  );
};
