import React from 'react';
import { useSession } from '../api/sessionStore';
import { useTheme } from './ThemeContext';
import { MoonIcon, ServerIcon, ShieldIcon, SidebarIcon, SunIcon } from './icons';

interface HeaderProps {
  sidebarCollapsed: boolean;
  onToggleSidebar: () => void;
}

export const Header: React.FC<HeaderProps> = ({ sidebarCollapsed, onToggleSidebar }) => {
  const { theme, toggleTheme } = useTheme();
  const { health, apiOnline, status, token, authNeeded } = useSession();

  const apiLabel =
    apiOnline === true ? 'HEALTHY' : apiOnline === false ? 'OFFLINE' : 'CHECKING';
  const apiDot =
    apiOnline === true ? '' : apiOnline === false ? 'red' : 'amber';

  const netLabel =
    status?.net_status.status === 'clean'
      ? 'NET: CLEAN'
      : status?.net_status.status === 'violation'
        ? 'NET: VIOLATION'
        : status?.net_status.status === 'monitor_error'
          ? 'NET: ERR'
          : 'NET: --';
  const netDot =
    status?.net_status.status === 'clean'
      ? ''
      : status?.net_status.status === 'violation'
        ? 'red'
        : status?.net_status.status === 'monitor_error'
          ? 'amber'
          : 'muted';

  const modelLabel = status?.model_resident
    ? `MODEL: ${status.model_resident}${status.model_role ? ` (${status.model_role})` : ''}`
    : 'MODEL: IDLE';
  const modelDot = status?.model_resident ? '' : 'muted';

  const auditLabel =
    status == null ? 'AUDIT: --' : status.audit_ok ? 'AUDIT: OK' : 'AUDIT: ALERT';
  const auditDot =
    status == null ? 'muted' : status.audit_ok ? '' : 'red';

  const modeTag = health?.mode ? health.mode.toUpperCase() : '--';
  const tokenLabel = !token || authNeeded ? 'TOKEN: REQUIRED' : 'TOKEN: READY';
  const tokenDot = !token || authNeeded ? 'amber' : '';

  return (
    <header className="app-header" role="banner">
      <div className="header-brand">
        <button
          type="button"
          className={`icon-btn ${!sidebarCollapsed ? 'active' : ''}`}
          onClick={onToggleSidebar}
          title={`${sidebarCollapsed ? 'Show' : 'Hide'} Mission Explorer (Alt+B)`}
          aria-label={sidebarCollapsed ? 'Show Mission Explorer' : 'Hide Mission Explorer'}
          aria-expanded={!sidebarCollapsed}
          data-testid="toggle-sidebar-btn"
        >
          <SidebarIcon size={15} />
        </button>
        <div className="brand-icon" aria-label="MAOS Logo">
          M
        </div>
        <span className="brand-name">MAOS SOVEREIGN // MISSION CONTROL</span>
        <span className="project-tag" title="Daemon network binding mode">
          {modeTag}
        </span>
      </div>

      <div className="header-status-group" aria-label="Daemon Telemetry">
        <div className="status-badge" title="Daemon /api/health status">
          <span className={`status-dot ${apiDot}`} />
          <ShieldIcon size={12} />
          <span className="status-badge-label">API: {apiLabel}</span>
        </div>

        <div className="status-badge" title="Bearer session token state">
          <span className={`status-dot ${tokenDot}`} />
          <span className="status-badge-label">{tokenLabel}</span>
        </div>

        <div className="status-badge" title={modelLabel}>
          <span className={`status-dot ${modelDot}`} />
          <ServerIcon size={12} />
          <span className="status-badge-label">{modelLabel}</span>
        </div>

        <div className="status-badge" title="Process network egress monitor">
          <span className={`status-dot ${netDot}`} />
          <span className="status-badge-label">{netLabel}</span>
        </div>

        <div className="status-badge" title="Hash-chained audit ledger status">
          <span className={`status-dot ${auditDot}`} />
          <span className="status-badge-label">{auditLabel}</span>
        </div>
      </div>

      <div className="header-actions">
        <button
          type="button"
          className="icon-btn"
          onClick={toggleTheme}
          title={`Switch to ${theme === 'dark' ? 'High-Contrast' : 'Dark'} mode (Alt+T)`}
          aria-label="Toggle Theme"
          data-testid="toggle-theme-btn"
        >
          {theme === 'dark' ? <MoonIcon size={16} /> : <SunIcon size={16} />}
        </button>
      </div>
    </header>
  );
};
