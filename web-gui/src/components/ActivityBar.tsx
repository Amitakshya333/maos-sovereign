import React, { useCallback, useEffect, useRef, useState } from 'react';
import type { ActiveView } from '../types';
import { useDisplayPrefs } from '../ring/displayPrefs';
import { RingMark } from '../ring/RingMark';
import {
  ApprovalsIcon,
  AtSignIcon,
  ArtifactsIcon,
  AuditIcon,
  ChatIcon,
  ChevronRightIcon,
  CockpitIcon,
  EvidenceIcon,
  InboxIcon,
  KnowledgeIcon,
  LibraryIcon,
  ModelsIcon,
  MonitorIcon,
  RoutinesIcon,
  SettingsIcon,
  TerminalIcon,
} from './icons';

export interface ViewNavItem {
  id: ActiveView;
  label: string;
  shortLabel: string;
  group: 'Operations' | 'Intelligence' | 'Governance';
  shortcut: string;
  icon: React.ReactNode;
}

export const VIEW_NAV_ITEMS: readonly ViewNavItem[] = [
  { id: 'ring', label: 'Coworkers', shortLabel: 'Coworkers', group: 'Operations', shortcut: 'Alt+1', icon: <RingMark state="idle" size={18} /> },
  { id: 'code', label: 'Code', shortLabel: 'Code', group: 'Operations', shortcut: '', icon: <TerminalIcon size={18} /> },
  { id: 'routines', label: 'Routines', shortLabel: 'Routines', group: 'Operations', shortcut: 'Alt+2', icon: <RoutinesIcon size={18} /> },
  { id: 'inbox', label: 'Inbox', shortLabel: 'Inbox', group: 'Operations', shortcut: 'Alt+3', icon: <InboxIcon size={18} /> },
  { id: 'mail', label: 'Mail', shortLabel: 'Mail', group: 'Operations', shortcut: '', icon: <AtSignIcon size={18} /> },
  { id: 'contacts', label: 'Contacts', shortLabel: 'Contacts', group: 'Operations', shortcut: '', icon: <KnowledgeIcon size={18} /> },
  { id: 'audit', label: 'Activity', shortLabel: 'Activity', group: 'Governance', shortcut: 'Alt+4', icon: <AuditIcon size={18} /> },
  { id: 'library', label: 'Library', shortLabel: 'Library', group: 'Intelligence', shortcut: 'Alt+5', icon: <LibraryIcon size={18} /> },
  { id: 'vault', label: 'Company vault', shortLabel: 'Vault', group: 'Intelligence', shortcut: 'Alt+6', icon: <KnowledgeIcon size={18} /> },
  { id: 'memory', label: 'Memory', shortLabel: 'Memory', group: 'Intelligence', shortcut: '', icon: <KnowledgeIcon size={18} /> },
  { id: 'settings', label: 'Settings', shortLabel: 'Settings', group: 'Governance', shortcut: '', icon: <SettingsIcon size={18} /> },
  { id: 'chat', label: 'Chat', shortLabel: 'Chat', group: 'Operations', shortcut: 'Alt+7', icon: <ChatIcon size={18} /> },
  { id: 'cockpit', label: 'Agent Cockpit', shortLabel: 'Cockpit', group: 'Operations', shortcut: '', icon: <CockpitIcon size={18} /> },
  { id: 'evidence', label: 'Evidence Workbench', shortLabel: 'Evidence', group: 'Operations', shortcut: 'Alt+8', icon: <EvidenceIcon size={18} /> },
  { id: 'knowledge', label: 'Knowledge Search', shortLabel: 'Knowledge', group: 'Intelligence', shortcut: 'Alt+9', icon: <KnowledgeIcon size={18} /> },
  { id: 'models', label: 'Models & VRAM', shortLabel: 'Models', group: 'Intelligence', shortcut: 'Alt+0', icon: <ModelsIcon size={18} /> },
  { id: 'approvals', label: 'Approvals Queue', shortLabel: 'Approvals', group: 'Governance', shortcut: '', icon: <ApprovalsIcon size={18} /> },
  { id: 'artifacts', label: 'Artifacts Store', shortLabel: 'Artifacts', group: 'Governance', shortcut: '', icon: <ArtifactsIcon size={18} /> },
  { id: 'monitor', label: 'Network Monitor', shortLabel: 'Monitor', group: 'Governance', shortcut: '', icon: <MonitorIcon size={18} /> },
];

interface ActivityBarProps {
  activeView: ActiveView;
  onSelectView: (view: ActiveView) => void;
  pendingApprovalCount: number;
  ringAvailable: boolean;
  codeAvailable?: boolean;
  isDrawerOpen: boolean;
  onToggleDrawer: () => void;
}

export const ActivityBar: React.FC<ActivityBarProps> = ({
  activeView,
  onSelectView,
  pendingApprovalCount,
  ringAvailable,
  codeAvailable = false,
  isDrawerOpen,
  onToggleDrawer,
}) => {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [prefs] = useDisplayPrefs();
  const mountedRef = useRef<boolean>(false);
  const [scrollState, setScrollState] = useState<{ left: boolean; right: boolean }>({
    left: false,
    right: false,
  });

  const updateScrollState = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const maxScroll = el.scrollWidth - el.clientWidth;
    if (maxScroll <= 4) {
      setScrollState((prev) => (prev.left || prev.right ? { left: false, right: false } : prev));
      return;
    }
    const left = el.scrollLeft > 4;
    const right = el.scrollLeft < maxScroll - 4;
    setScrollState((prev) => (prev.left === left && prev.right === right ? prev : { left, right }));
  }, []);

  useEffect(() => {
    updateScrollState();
    const el = scrollRef.current;
    if (!el) return;
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(updateScrollState) : null;
    ro?.observe(el);
    window.addEventListener('resize', updateScrollState);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', updateScrollState);
    };
  }, [updateScrollState]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const isHorizontal = el.scrollWidth > el.clientWidth + 4;
    if (!isHorizontal) {
      mountedRef.current = true;
      return;
    }
    const activeBtn = el.querySelector<HTMLElement>(`[data-testid="activity-btn-${activeView}"]`);
    if (activeBtn) {
      const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
      const smooth = mountedRef.current && !reduced;
      activeBtn.scrollIntoView({
        behavior: smooth ? 'smooth' : 'auto',
        inline: 'center',
        block: 'nearest',
      });
      updateScrollState();
      if (smooth) {
        window.setTimeout(updateScrollState, 220);
      }
    }
    mountedRef.current = true;
  }, [activeView, updateScrollState]);

  const nudgeDock = (dir: -1 | 1) => {
    const el = scrollRef.current;
    if (!el) return;
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    el.scrollBy({
      left: dir * 180,
      behavior: reduced ? 'auto' : 'smooth',
    });
  };

  return (
    <aside className="app-activity-bar side-liquid-glass" aria-label="Compact Module Navigation">
      {scrollState.left && (
        <button
          type="button"
          className="dock-scroll-cue dock-scroll-left"
          onClick={() => nudgeDock(-1)}
          aria-label="Scroll earlier workspaces"
          title="Previous workspaces"
        >
          <span className="dock-scroll-icon-flip">
            <ChevronRightIcon size={13} />
          </span>
        </button>
      )}

      <div
        ref={scrollRef}
        className="activity-scroll"
        data-fade-left={scrollState.left ? 'true' : 'false'}
        data-fade-right={scrollState.right ? 'true' : 'false'}
        onScroll={updateScrollState}
      >
        <div className="activity-group">
          {VIEW_NAV_ITEMS.filter(
            (item) =>
              (item.id !== 'ring' || ringAvailable) && (item.id !== 'code' || codeAvailable),
          ).map((item) => {
            const isActive = activeView === item.id;
            return (
              <button
                key={item.id}
                type="button"
                className={`activity-btn ${isActive ? 'active' : ''}`}
                onClick={() => onSelectView(item.id)}
                title={item.shortcut ? `${item.label} (${item.shortcut})` : item.label}
                aria-label={item.label}
                aria-current={isActive ? 'page' : undefined}
                data-testid={`activity-btn-${item.id}`}
              >
                <span className="activity-btn-icon">{item.icon}</span>
                <span className="activity-mobile-label">{item.shortLabel}</span>
                {item.id === 'approvals' && pendingApprovalCount > 0 && (
                  <span className="activity-badge tabular" title={`${pendingApprovalCount} pending approval(s)`}>
                    {pendingApprovalCount}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {prefs.developerMode && (
          <div className="activity-group activity-group-end">
            <button
              type="button"
              className={`activity-btn ${isDrawerOpen ? 'active' : ''}`}
              onClick={onToggleDrawer}
              title="Toggle Context Drawer (Ctrl+J or Alt+C)"
              aria-label="Toggle Context Drawer"
              aria-expanded={isDrawerOpen}
              data-testid="toggle-drawer-btn"
            >
              <span className="activity-btn-icon">
                <TerminalIcon size={17} />
              </span>
              <span className="activity-mobile-label">Logs</span>
            </button>
          </div>
        )}
      </div>

      {scrollState.right && (
        <button
          type="button"
          className="dock-scroll-cue dock-scroll-right"
          onClick={() => nudgeDock(1)}
          aria-label="Scroll more workspaces"
          title="More workspaces"
        >
          <ChevronRightIcon size={13} />
        </button>
      )}
    </aside>
  );
};
