import React from 'react';
import { useSession } from '../api/sessionStore';
import type { ActiveView } from '../types';
import { VIEW_NAV_ITEMS } from './ActivityBar';
import { CloseIcon } from './icons';

interface NavigationSidebarProps {
  activeView: ActiveView;
  collapsed: boolean;
  onSelectView: (view: ActiveView) => void;
  onToggleCollapse: () => void;
}

export const NavigationSidebar: React.FC<NavigationSidebarProps> = ({
  activeView,
  collapsed,
  onSelectView,
  onToggleCollapse,
}) => {
  const { status, kbStatus, pendingApprovals, artifacts, auditEvents, runs } = useSession();
  const navRef = React.useRef<HTMLElement | null>(null);

  React.useEffect(() => {
    if (navRef.current) {
      navRef.current.inert = collapsed;
    }
  }, [collapsed]);

  const vramDisplay =
    status?.vram_used_mb != null && status?.vram_total_mb != null
      ? `${status.vram_used_mb} / ${status.vram_total_mb} MiB`
      : 'N/A';

  return (
    <nav
      ref={navRef}
      className={`app-sidebar ${collapsed ? 'collapsed' : ''}`}
      aria-label="Workspace Explorer"
      aria-hidden={collapsed}
      data-testid="navigation-sidebar"
    >
      <div className="sidebar-header">
        <span>Mission Explorer</span>
        <button
          type="button"
          className="icon-btn"
          onClick={onToggleCollapse}
          title="Collapse Explorer (Alt+B)"
          aria-label="Collapse Explorer"
          style={{ width: 24, height: 24 }}
        >
          <CloseIcon size={13} />
        </button>
      </div>

      <div className="sidebar-content">
        <div className="sidebar-section-label">Workspaces</div>
        {VIEW_NAV_ITEMS.map((item) => (
          <button
            key={item.id}
            type="button"
            className={`sidebar-item ${activeView === item.id ? 'active' : ''}`}
            onClick={() => onSelectView(item.id)}
          >
            <span>{item.label}</span>
            {item.id === 'approvals' && pendingApprovals.length > 0 ? (
              <span className="pill amber">{pendingApprovals.length}</span>
            ) : (
              <span className="text-dim font-mono" style={{ fontSize: 10 }}>
                {item.shortcut}
              </span>
            )}
          </button>
        ))}

        <div className="sidebar-section-label">Daemon Snapshot</div>
        <div className="sidebar-meta-card">
          <div className="sidebar-kv">
            <span>VRAM</span>
            <strong>{vramDisplay}</strong>
          </div>
          <div className="sidebar-kv">
            <span>GPU Queue</span>
            <strong>{status?.gpu_queue_depth ?? 0}</strong>
          </div>
          <div className="sidebar-kv">
            <span>KB Docs</span>
            <strong>{kbStatus ? kbStatus.doc_count : '--'}</strong>
          </div>
          <div className="sidebar-kv">
            <span>Needs Review</span>
            <strong>{kbStatus ? kbStatus.requires_review_count : '--'}</strong>
          </div>
          <div className="sidebar-kv">
            <span>Approvals</span>
            <strong>{pendingApprovals.length}</strong>
          </div>
          <div className="sidebar-kv">
            <span>Artifacts</span>
            <strong>{artifacts.length}</strong>
          </div>
          <div className="sidebar-kv">
            <span>Audit Seqs</span>
            <strong>{auditEvents.length}</strong>
          </div>
          <div className="sidebar-kv">
            <span>Session Runs</span>
            <strong>{runs.length}</strong>
          </div>
        </div>
      </div>
    </nav>
  );
};
