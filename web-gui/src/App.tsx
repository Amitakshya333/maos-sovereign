import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useSession } from './api/sessionStore';
import { ActivityBar, VIEW_NAV_ITEMS } from './components/ActivityBar';
import { ContextDrawer } from './components/ContextDrawer';
import { Header } from './components/Header';
import { LiquidGlassFilters } from './components/LiquidGlassFilters';
import { NavigationSidebar } from './components/NavigationSidebar';
import { StatusBar } from './components/StatusBar';
import { useTheme } from './components/ThemeContext';
import type { ActiveView } from './types';
import { useDisplayPrefs } from './ring/displayPrefs';
import { getRingConfig } from './ring/ringClient';
import { RingWorkspaceView } from './ring/RingWorkspaceView';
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

function readViewFromHash(valid: readonly ActiveView[]): ActiveView {
  const clean = window.location.hash.replace(/^#\/?/, '').toLowerCase();
  if ((clean === 'ring' || clean.startsWith('ring/')) && valid.includes('ring')) {
    return 'ring';
  }
  if (valid.includes(clean as ActiveView)) {
    return clean as ActiveView;
  }
  return 'chat';
}

export function App() {
  const [activeView, setActiveView] = useState<ActiveView>(() => readViewFromHash(VALID_VIEWS));
  // Optimistic nav visibility was wrong (C3-16): start hidden, show only
  // after the daemon confirms Ring is enabled.
  const [ringOn, setRingOn] = useState<boolean>(false);
  const [ringChecked, setRingChecked] = useState<boolean>(false);
  const navItems = useMemo(() => (ringOn ? VIEW_NAV_ITEMS : VIEW_NAV_ITEMS.filter((v) => v.id !== 'ring')), [ringOn]);
  const navIds = useMemo<readonly ActiveView[]>(() => navItems.map((v) => v.id), [navItems]);
  const [isMobile, setIsMobile] = useState<boolean>(() =>
    typeof window !== 'undefined' ? window.innerWidth <= 900 : false,
  );
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() =>
    typeof window !== 'undefined' ? window.innerWidth <= 900 : false,
  );
  const [drawerOpen, setDrawerOpen] = useState<boolean>(false);
  const [tokenDraft, setTokenDraft] = useState<string>('');
  const [displayPrefs] = useDisplayPrefs();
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

  // Re-fetch when auth completes (a token save swaps the client), so the
  // pre-auth failure doesn't stick for the session (C3-16).
  useEffect(() => {
    if (authNeeded) return;
    let cancelled = false;
    getRingConfig()
      .then((cfg) => {
        if (cancelled) return;
        setRingOn(cfg !== null);
        setRingChecked(true);
      })
      .catch(() => {
        if (!cancelled) setRingChecked(true);
      });
    return () => {
      cancelled = true;
    };
  }, [authNeeded]);

  // Once the check has resolved, a disabled Ring must not strand the user
  // on the ring view.
  useEffect(() => {
    if (ringChecked && !ringOn && activeView === 'ring') {
      selectView('chat');
    }
  }, [ringChecked, ringOn, activeView, selectView]);

  useEffect(() => {
    const onHash = () => setActiveView(readViewFromHash(navIds));
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, [navIds]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && isMobile && !sidebarCollapsed) {
        setSidebarCollapsed(true);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;

      if (e.altKey && !e.ctrlKey && !e.metaKey) {
        const idx = e.key === '0' ? navItems.length : Number.parseInt(e.key, 10);
        if (idx >= 1 && idx <= navItems.length) {
          e.preventDefault();
          selectView(navItems[idx - 1].id);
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
  }, [isMobile, sidebarCollapsed, selectView, toggleTheme, navItems]);

  const handleSaveToken = (e: React.FormEvent) => {
    e.preventDefault();
    if (!tokenDraft.trim()) return;
    saveToken(tokenDraft);
    setTokenDraft('');
  };

  const showCompactDock = sidebarCollapsed || isMobile;

  return (
    <div className="app-root" data-rail={showCompactDock ? 'compact' : 'expanded'} data-ring={ringOn ? 'on' : 'off'}>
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
              ringAvailable={ringOn}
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
              {activeView === 'ring' && <RingWorkspaceView />}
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

            {displayPrefs.developerMode && (
              <ContextDrawer
                isOpen={drawerOpen}
                onToggle={() => setDrawerOpen((prev) => !prev)}
              />
            )}
          </div>
        </div>

        {displayPrefs.developerMode && <StatusBar />}
      </div>
    </div>
  );
}
