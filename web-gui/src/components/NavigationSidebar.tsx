import React from 'react';
import { useSession } from '../api/sessionStore';
import type { ActiveView } from '../types';
import { useDisplayPrefs } from '../ring/displayPrefs';
import { VIEW_NAV_ITEMS } from './ActivityBar';
import { CloseIcon, TerminalIcon } from './icons';

interface NavigationSidebarProps {
  activeView: ActiveView;
  collapsed: boolean;
  isMobile: boolean;
  isDrawerOpen: boolean;
  onSelectView: (view: ActiveView) => void;
  onToggleCollapse: () => void;
  onToggleDrawer: () => void;
}

const GROUPS: readonly ('Operations' | 'Intelligence' | 'Governance')[] = [
  'Operations',
  'Intelligence',
  'Governance',
];

export const NavigationSidebar: React.FC<NavigationSidebarProps> = ({
  activeView,
  collapsed,
  isMobile,
  isDrawerOpen,
  onSelectView,
  onToggleCollapse,
  onToggleDrawer,
}) => {
  const { status, kbStatus, pendingApprovals, runs } = useSession();
  const [prefs] = useDisplayPrefs();
  const navRef = React.useRef<HTMLElement | null>(null);

  React.useEffect(() => {
    if (navRef.current) {
      navRef.current.inert = collapsed;
    }
  }, [collapsed]);

  const vramUsed = status?.vram_used_mb;
  const vramTotal = status?.vram_total_mb;
  const vramPct =
    vramUsed != null && vramTotal != null && vramTotal > 0
      ? Math.min(100, Math.round((vramUsed / vramTotal) * 100))
      : null;
  const vramTone =
    vramPct == null ? 'muted' : vramPct > 92 ? 'red' : vramPct > 78 ? 'amber' : 'green';

  const vramDisplay =
    vramUsed != null && vramTotal != null ? `${vramUsed} / ${vramTotal} MiB` : 'Unavailable';

  const ownsPrimaryTestIds = !collapsed && !isMobile;

  return (
    <nav
      ref={navRef}
      className={`app-sidebar side-liquid-glass ${collapsed ? 'collapsed' : ''}`}
      aria-label="Workspace Explorer"
      aria-hidden={collapsed}
      data-testid="navigation-sidebar"
    >
      <div className="sidebar-header">
        <span className="sidebar-title">Workspaces</span>
        <button
          type="button"
          className="icon-btn icon-btn-sm"
          onClick={onToggleCollapse}
          title="Collapse Sidebar (Alt+B)"
          aria-label="Collapse Sidebar"
        >
          <CloseIcon size={13} />
        </button>
      </div>

      <div className="sidebar-content">
        {GROUPS.map((groupName) => {
          const items = VIEW_NAV_ITEMS.filter((item) => item.group === groupName);
          return (
            <div key={groupName} className="sidebar-group">
              <div className="sidebar-group-title">{groupName}</div>
              {items.map((item) => {
                const isActive = activeView === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    className={`sidebar-item ${isActive ? 'active' : ''}`}
                    onClick={() => onSelectView(item.id)}
                    title={item.shortcut ? `${item.label} (${item.shortcut})` : item.label}
                    aria-current={isActive ? 'page' : undefined}
                    data-testid={ownsPrimaryTestIds ? `activity-btn-${item.id}` : `sidebar-nav-${item.id}`}
                  >
                    <span className="sidebar-item-left">
                      <span className="sidebar-item-icon">{item.icon}</span>
                      <span>{item.label}</span>
                    </span>
                    {item.id === 'approvals' && pendingApprovals.length > 0 ? (
                      <span className="pill amber tabular">{pendingApprovals.length}</span>
                    ) : item.shortcut ? (
                      <span className="sidebar-shortcut tabular">{item.shortcut}</span>
                    ) : null}
                  </button>
                );
              })}
            </div>
          );
        })}
      </div>

      <div className="sidebar-footer">
        <div className="sidebar-pulse">
          <div className="sidebar-kv">
            <span>VRAM</span>
            <strong className="tabular">{vramDisplay}</strong>
          </div>
          {vramPct != null && (
            <div className="sidebar-vram-track" aria-hidden="true">
              <div
                className={`sidebar-vram-fill tone-${vramTone}`}
                style={{ width: `${vramPct}%` }}
              />
            </div>
          )}
          <div className="sidebar-pulse-grid tabular">
            <div className="sidebar-pulse-cell">
              <span className="sidebar-pulse-label">Docs</span>
              <strong>{kbStatus ? kbStatus.doc_count : '--'}</strong>
            </div>
            <div className="sidebar-pulse-cell">
              <span className="sidebar-pulse-label">Queue</span>
              <strong>{status?.gpu_queue_depth ?? 0}</strong>
            </div>
            <div className="sidebar-pulse-cell">
              <span className="sidebar-pulse-label">Runs</span>
              <strong>{runs.length}</strong>
            </div>
          </div>
        </div>

        {prefs.developerMode && (
          <button
            type="button"
            className={`sidebar-drawer-btn ${isDrawerOpen ? 'active' : ''}`}
            onClick={onToggleDrawer}
            aria-expanded={isDrawerOpen}
            data-testid={ownsPrimaryTestIds ? 'toggle-drawer-btn' : undefined}
          >
            <span className="sidebar-drawer-label">
              <TerminalIcon size={14} />
              <span>Telemetry Drawer</span>
            </span>
            <span className="kbd-hint tabular">Ctrl+J</span>
          </button>
        )}
      </div>
    </nav>
  );
};
