import React from 'react';
import type { ActiveView } from '../types';
import {
  ApprovalsIcon,
  ArtifactsIcon,
  AuditIcon,
  ChatIcon,
  CockpitIcon,
  EvidenceIcon,
  KnowledgeIcon,
  ModelsIcon,
  MonitorIcon,
  TerminalIcon,
} from './icons';

export interface ViewNavItem {
  id: ActiveView;
  label: string;
  shortcut: string;
  icon: React.ReactNode;
}

export const VIEW_NAV_ITEMS: readonly ViewNavItem[] = [
  { id: 'chat', label: 'Team Chat', shortcut: 'Alt+1', icon: <ChatIcon size={19} /> },
  { id: 'cockpit', label: 'Agent Cockpit', shortcut: 'Alt+2', icon: <CockpitIcon size={19} /> },
  { id: 'knowledge', label: 'Knowledge Search', shortcut: 'Alt+3', icon: <KnowledgeIcon size={19} /> },
  { id: 'monitor', label: 'Network Monitor', shortcut: 'Alt+4', icon: <MonitorIcon size={19} /> },
  { id: 'audit', label: 'Audit Trail', shortcut: 'Alt+5', icon: <AuditIcon size={19} /> },
  { id: 'evidence', label: 'Evidence Workbench', shortcut: 'Alt+6', icon: <EvidenceIcon size={19} /> },
  { id: 'approvals', label: 'Approvals Queue', shortcut: 'Alt+7', icon: <ApprovalsIcon size={19} /> },
  { id: 'artifacts', label: 'Artifacts Store', shortcut: 'Alt+8', icon: <ArtifactsIcon size={19} /> },
  { id: 'models', label: 'Models & VRAM', shortcut: 'Alt+9', icon: <ModelsIcon size={19} /> },
];

interface ActivityBarProps {
  activeView: ActiveView;
  onSelectView: (view: ActiveView) => void;
  pendingApprovalCount: number;
  isDrawerOpen: boolean;
  onToggleDrawer: () => void;
}

export const ActivityBar: React.FC<ActivityBarProps> = ({
  activeView,
  onSelectView,
  pendingApprovalCount,
  isDrawerOpen,
  onToggleDrawer,
}) => {
  return (
    <aside className="app-activity-bar" aria-label="Module Navigation">
      <div className="activity-group">
        {VIEW_NAV_ITEMS.map((item) => {
          const isActive = activeView === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`activity-btn ${isActive ? 'active' : ''}`}
              onClick={() => onSelectView(item.id)}
              title={`${item.label} (${item.shortcut})`}
              aria-label={item.label}
              aria-current={isActive ? 'page' : undefined}
              data-testid={`activity-btn-${item.id}`}
            >
              {item.icon}
              {item.id === 'approvals' && pendingApprovalCount > 0 && (
                <span className="activity-badge" title={`${pendingApprovalCount} pending approval(s)`}>
                  {pendingApprovalCount}
                </span>
              )}
            </button>
          );
        })}
      </div>

      <div className="activity-group">
        <button
          type="button"
          className={`activity-btn ${isDrawerOpen ? 'active' : ''}`}
          onClick={onToggleDrawer}
          title="Toggle Context Drawer (Ctrl+J or Alt+C)"
          aria-label="Toggle Context Drawer"
          aria-expanded={isDrawerOpen}
          data-testid="toggle-drawer-btn"
        >
          <TerminalIcon size={19} />
        </button>
      </div>
    </aside>
  );
};
