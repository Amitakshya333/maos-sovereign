import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useSession } from '../api/sessionStore';
import type { ActiveView } from '../types';
import { VIEW_NAV_ITEMS } from './ActivityBar';
import { LiquidChromeMark } from './LiquidChromeMark';
import { useTheme } from './ThemeContext';
import { MoonIcon, ServerIcon, ShieldIcon, SidebarIcon, SunIcon, TerminalIcon } from './icons';

interface HeaderProps {
  activeView: ActiveView;
  onSelectView: (view: ActiveView) => void;
  sidebarCollapsed: boolean;
  onToggleSidebar: () => void;
  drawerOpen: boolean;
  onToggleDrawer: () => void;
}

export const Header: React.FC<HeaderProps> = ({
  activeView,
  onSelectView,
  sidebarCollapsed,
  onToggleSidebar,
  drawerOpen,
  onToggleDrawer,
}) => {
  const { theme, toggleTheme, setTheme } = useTheme();
  const { health, apiOnline, status, token, authNeeded } = useSession();
  const statusGroupRef = useRef<HTMLDivElement | null>(null);
  const [statusFades, setStatusFades] = useState<{ left: boolean; right: boolean }>({
    left: false,
    right: false,
  });

  const updateStatusFades = useCallback(() => {
    const el = statusGroupRef.current;
    if (!el) return;
    const maxScroll = el.scrollWidth - el.clientWidth;
    if (maxScroll <= 2) {
      setStatusFades((prev) => (prev.left || prev.right ? { left: false, right: false } : prev));
      return;
    }
    const left = el.scrollLeft > 4;
    const right = el.scrollLeft < maxScroll - 4;
    setStatusFades((prev) => (prev.left === left && prev.right === right ? prev : { left, right }));
  }, []);

  useEffect(() => {
    updateStatusFades();
    const el = statusGroupRef.current;
    if (!el) return;
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(updateStatusFades) : null;
    ro?.observe(el);
    window.addEventListener('resize', updateStatusFades);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', updateStatusFades);
    };
  }, [updateStatusFades, status?.model_resident, apiOnline, authNeeded]);

  const currentNav = VIEW_NAV_ITEMS.find((item) => item.id === activeView);

  const apiLabel =
    apiOnline === true ? 'API Healthy' : apiOnline === false ? 'API Offline' : 'API Checking';
  const apiTone = apiOnline === true ? 'green' : apiOnline === false ? 'red' : 'amber';

  const netLabel =
    status?.net_status.status === 'clean'
      ? 'Air-Gap Clean'
      : status?.net_status.status === 'violation'
        ? 'Net Violation'
        : status?.net_status.status === 'monitor_error'
          ? 'Net Error'
          : 'Net --';
  const netTone =
    status?.net_status.status === 'clean'
      ? 'green'
      : status?.net_status.status === 'violation'
        ? 'red'
        : status?.net_status.status === 'monitor_error'
          ? 'amber'
          : 'muted';

  const modelLabel = status?.model_resident ? status.model_resident : 'Model Idle';
  const modelTitle = status?.model_resident
    ? `${status.model_resident}${status.model_role ? ` (${status.model_role})` : ''}: open Models & VRAM`
    : 'Open Models & VRAM';
  const modelTone = status?.model_resident ? 'green' : 'muted';

  const auditLabel =
    status == null ? 'Audit --' : status.audit_ok ? 'Audit Verified' : 'Audit Alert';
  const auditTone = status == null ? 'muted' : status.audit_ok ? 'green' : 'red';

  const modeTag = health?.mode ? (health.mode.toLowerCase() === 'lan' ? 'LAN' : 'Loopback') : 'Offline';
  const tokenLabel = !token || authNeeded ? 'Token Required' : 'Session Ready';
  const tokenTone = !token || authNeeded ? 'amber' : 'green';

  return (
    <header className="app-header glass-dock" role="banner">
      <div className="header-brand">
        <button
          type="button"
          className={`icon-btn glass-control ${!sidebarCollapsed ? 'active' : ''}`}
          onClick={onToggleSidebar}
          title={`${sidebarCollapsed ? 'Expand' : 'Collapse'} workspace sidebar (Alt+B)`}
          aria-label={sidebarCollapsed ? 'Show Workspace Sidebar' : 'Hide Workspace Sidebar'}
          aria-expanded={!sidebarCollapsed}
          data-testid="toggle-sidebar-btn"
        >
          <SidebarIcon size={15} />
        </button>

        <div className="brand-lockup">
          <LiquidChromeMark size={26} />
          <div className="brand-copy">
            <span className="brand-name">MAOS Sovereign</span>
            <span className="brand-crumb" aria-label="Active workspace breadcrumb">
              <span>{currentNav?.group ?? 'Operations'}</span>
              <span aria-hidden="true">/</span>
              <strong>{currentNav?.label ?? 'Team Chat'}</strong>
            </span>
          </div>
        </div>

        <span className="mode-pill tabular" title="Daemon network binding mode">
          {modeTag}
        </span>
      </div>

      <div
        ref={statusGroupRef}
        className="header-status-group"
        aria-label="Daemon Telemetry"
        data-fade-left={statusFades.left ? 'true' : 'false'}
        data-fade-right={statusFades.right ? 'true' : 'false'}
        onScroll={updateStatusFades}
      >
        <button
          type="button"
          className="status-badge glass-capsule"
          onClick={() => onSelectView('monitor')}
          title="Daemon /api/health status: open Network Monitor"
        >
          <span className={`status-dot ${apiTone}`} />
          <ShieldIcon size={12} />
          <span className="status-badge-label">{apiLabel}</span>
        </button>

        <div className="status-badge glass-capsule" title="Bearer session token state">
          <span className={`status-dot ${tokenTone}`} />
          <span className="status-badge-label">{tokenLabel}</span>
        </div>

        <button
          type="button"
          className="status-badge glass-capsule"
          onClick={() => onSelectView('models')}
          title={modelTitle}
        >
          <span className={`status-dot ${modelTone}`} />
          <ServerIcon size={12} />
          <span className="status-badge-label">{modelLabel}</span>
        </button>

        <button
          type="button"
          className="status-badge glass-capsule"
          onClick={() => onSelectView('monitor')}
          title="Process network egress monitor: open Network Monitor"
        >
          <span className={`status-dot ${netTone}`} />
          <span className="status-badge-label">{netLabel}</span>
        </button>

        <button
          type="button"
          className="status-badge glass-capsule"
          onClick={() => onSelectView('audit')}
          title="Hash-chained audit ledger: open Audit Trail"
        >
          <span className={`status-dot ${auditTone}`} />
          <span className="status-badge-label">{auditLabel}</span>
        </button>
      </div>

      <div className="header-actions">
        <button
          type="button"
          className={`icon-btn glass-control ${drawerOpen ? 'active' : ''}`}
          onClick={onToggleDrawer}
          title="Toggle Telemetry Drawer (Ctrl+J or Alt+C)"
          aria-label="Toggle Telemetry Drawer"
          aria-expanded={drawerOpen}
        >
          <TerminalIcon size={15} />
        </button>

        <div className="theme-segmented glass-capsule" role="group" aria-label="Appearance mode">
          <button
            type="button"
            className={`theme-seg-btn ${theme === 'light' ? 'active' : ''}`}
            onClick={() => setTheme('light')}
            title="Switch to Clear Light Glass & Chrome (Alt+T)"
            aria-pressed={theme === 'light'}
            data-testid={theme === 'dark' ? 'toggle-theme-btn' : undefined}
          >
            <SunIcon size={14} />
            <span className="theme-seg-label">Light</span>
          </button>
          <button
            type="button"
            className={`theme-seg-btn ${theme === 'dark' ? 'active' : ''}`}
            onClick={() => setTheme('dark')}
            title="Switch to Clear Obsidian Glass & Chrome (Alt+T)"
            aria-pressed={theme === 'dark'}
            data-testid={theme !== 'dark' ? 'toggle-theme-btn' : undefined}
          >
            <MoonIcon size={14} />
            <span className="theme-seg-label">Dark</span>
          </button>
          <button
            type="button"
            className="sr-only-focusable"
            onClick={toggleTheme}
            tabIndex={-1}
            aria-hidden="true"
          >
            Toggle Theme
          </button>
        </div>
      </div>
    </header>
  );
};
