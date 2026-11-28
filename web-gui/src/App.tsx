import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from './api/sessionStore';
import { ActivityBar, VIEW_NAV_ITEMS } from './components/ActivityBar';
import { ContextDrawer } from './components/ContextDrawer';
import { Header } from './components/Header';
import { LiquidGlassFilters } from './components/LiquidGlassFilters';
import { NavigationSidebar } from './components/NavigationSidebar';
import { StatusBar } from './components/StatusBar';
import { useTheme } from './components/ThemeContext';
import type { ActiveView } from './types';
import { ApprovalsView } from './views/ApprovalsView';
import { ArtifactsView } from './views/ArtifactsView';
import { AuditView } from './views/AuditView';
import { ChatView } from './views/ChatView';
import { CockpitView } from './views/CockpitView';
import { EvidenceView } from './views/EvidenceView';
import { KnowledgeView } from './views/KnowledgeView';
import { ModelsView } from './views/ModelsView';
import { MonitorView } from './views/MonitorView';

const VALID_VIEWS: readonly ActiveView[] = VIEW_NAV_ITEMS.map((v) => v.id);

function readViewFromHash(): ActiveView {
  const clean = window.location.hash.replace(/^#\/?/, '').toLowerCase();
  if (VALID_VIEWS.includes(clean as ActiveView)) {
    return clean as ActiveView;
  }
  return 'chat';
}

export function App() {
  const [activeView, setActiveView] = useState<ActiveView>(() => readViewFromHash());
  const [isMobile, setIsMobile] = useState<boolean>(() =>
    typeof window !== 'undefined' ? window.innerWidth <= 900 : false,
  );
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() =>
    typeof window !== 'undefined' ? window.innerWidth <= 900 : false,
  );
  const [drawerOpen, setDrawerOpen] = useState<boolean>(false);
  const [tokenDraft, setTokenDraft] = useState<string>('');
  const { toggleTheme } = useTheme();
  const {
    authNeeded,
    authError,
    saveToken,
    pendingApprovals,
  } = useSession();

  useEffect(() => {
    const mq = window.matchMedia('(max-width: 900px)');
    const onChange = () => {
      const mobile = mq.matches;
      setIsMobile(mobile);
      if (mobile) {
        setSidebarCollapsed(true);
      }
    };
    onChange();
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  const selectView = useCallback(
    (view: ActiveView) => {
      setActiveView(view);
      const nextHash = `#/${view}`;
      if (window.location.hash !== nextHash) {
        window.location.hash = nextHash;
      }
      if (isMobile) {
        setSidebarCollapsed(true);
      }
    },
    [isMobile],
  );

  useEffect(() => {
    const onHash = () => setActiveView(readViewFromHash());
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && isMobile && !sidebarCollapsed) {
        setSidebarCollapsed(true);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;

      if (e.altKey && !e.ctrlKey && !e.metaKey) {
        const idx = Number.parseInt(e.key, 10);
        if (idx >= 1 && idx <= VIEW_NAV_ITEMS.length) {
          e.preventDefault();
          selectView(VIEW_NAV_ITEMS[idx - 1].id);
          return;
        }
        const key = e.key.toLowerCase();
        if (key === 't') {
          e.preventDefault();
          toggleTheme();
        } else if (key === 'c') {
          e.preventDefault();
          setDrawerOpen((prev) => !prev);
        } else if (key === 'b') {
          e.preventDefault();
          setSidebarCollapsed((prev) => !prev);
        }
      }

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'j') {
        e.preventDefault();
        setDrawerOpen((prev) => !prev);
      }
    };

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [isMobile, sidebarCollapsed, selectView, toggleTheme]);

  const handleSaveToken = (e: React.FormEvent) => {
    e.preventDefault();
    if (!tokenDraft.trim()) return;
    saveToken(tokenDraft);
    setTokenDraft('');
  };

  const showCompactDock = sidebarCollapsed || isMobile;

  return (
    <div className="app-root" data-rail={showCompactDock ? 'compact' : 'expanded'}>
      <LiquidGlassFilters />

      <div className="app-shell">
        <Header
          activeView={activeView}
          onSelectView={selectView}
          sidebarCollapsed={sidebarCollapsed}
          onToggleSidebar={() => setSidebarCollapsed((prev) => !prev)}
          drawerOpen={drawerOpen}
          onToggleDrawer={() => setDrawerOpen((prev) => !prev)}
        />

        {authNeeded && (
          <form className="token-banner surface-card" onSubmit={handleSaveToken} data-testid="token-banner">
            <span className="token-banner-badge">Auth Required</span>
            <span className="token-banner-text">
              {authError ?? 'Enter daemon session token from data_dir/daemon.token:'}
            </span>
            <input
              type="password"
              className="input"
              style={{ maxWidth: 300 }}
              placeholder="Paste daemon session token…"
              value={tokenDraft}
              onChange={(e) => setTokenDraft(e.target.value)}
              data-testid="token-input"
            />
            <button type="submit" className="btn-primary" data-testid="token-connect-btn">
              Connect
            </button>
          </form>
        )}

        <div className="app-body">
          <div className="side-glass-ambience" aria-hidden="true">
            <span className="side-glass-ribbon side-glass-ribbon-a" />
            <span className="side-glass-ribbon side-glass-ribbon-b" />
            <span className="side-glass-ribbon side-glass-ribbon-c" />
          </div>

          {isMobile && !sidebarCollapsed && (
            <div
              className="mobile-sidebar-scrim"
              onClick={() => setSidebarCollapsed(true)}
              aria-hidden="true"
            />
          )}

          {showCompactDock && (
            <ActivityBar
              activeView={activeView}
              onSelectView={selectView}
              pendingApprovalCount={pendingApprovals.length}
              isDrawerOpen={drawerOpen}
              onToggleDrawer={() => setDrawerOpen((prev) => !prev)}
            />
          )}

          <NavigationSidebar
            activeView={activeView}
            collapsed={sidebarCollapsed}
            isMobile={isMobile}
            isDrawerOpen={drawerOpen}
            onSelectView={selectView}
            onToggleCollapse={() => setSidebarCollapsed((prev) => !prev)}
            onToggleDrawer={() => setDrawerOpen((prev) => !prev)}
          />

          <div className="app-center">
            <main className="app-workspace" role="main">
              {activeView === 'chat' && <ChatView />}
              {activeView === 'cockpit' && <CockpitView />}
              {activeView === 'knowledge' && <KnowledgeView />}
              {activeView === 'monitor' && <MonitorView />}
              {activeView === 'audit' && <AuditView />}
              {activeView === 'evidence' && <EvidenceView />}
              {activeView === 'approvals' && <ApprovalsView />}
              {activeView === 'artifacts' && <ArtifactsView />}
              {activeView === 'models' && <ModelsView />}
            </main>

            <ContextDrawer
              isOpen={drawerOpen}
              onToggle={() => setDrawerOpen((prev) => !prev)}
            />
          </div>
        </div>

        <StatusBar />
      </div>
    </div>
  );
}
