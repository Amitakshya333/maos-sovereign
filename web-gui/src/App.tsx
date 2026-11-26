import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from './api/sessionStore';
import { ActivityBar, VIEW_NAV_ITEMS } from './components/ActivityBar';
import { ContextDrawer } from './components/ContextDrawer';
import { Header } from './components/Header';
import { NavigationSidebar } from './components/NavigationSidebar';
import { StatusBar } from './components/StatusBar';
import { useTheme } from './components/ThemeContext';
import type { ActiveView } from './types';
import { KnowledgeView } from './views/KnowledgeView';
import { MonitorView } from './views/MonitorView';
import { TeamChatView } from './views/TeamChatView';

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
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(false);
  const [drawerOpen, setDrawerOpen] = useState<boolean>(false);
  const [tokenDraft, setTokenDraft] = useState<string>('');
  const { toggleTheme } = useTheme();
  const {
    authNeeded,
    saveToken,
    markAuthRequired,
    bots,
    botsError,
    pendingApprovals,
    refreshCore,
  } = useSession();

  const selectView = useCallback((view: ActiveView) => {
    setActiveView(view);
    const nextHash = `#/${view}`;
    if (window.location.hash !== nextHash) {
      window.location.hash = nextHash;
    }
  }, []);

  useEffect(() => {
    const onHash = () => setActiveView(readViewFromHash());
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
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
  }, [selectView, toggleTheme]);

  const handleSaveToken = (e: React.FormEvent) => {
    e.preventDefault();
    if (!tokenDraft.trim()) return;
    saveToken(tokenDraft);
    setTokenDraft('');
  };

  return (
    <div className="app-shell">
      <Header />

      {authNeeded && (
        <form className="token-banner" onSubmit={handleSaveToken}>
          <span>Session token required (from data_dir/daemon.token):</span>
          <input
            type="password"
            className="input"
            style={{ maxWidth: 320, padding: '5px 8px' }}
            placeholder="Paste daemon session token…"
            value={tokenDraft}
            onChange={(e) => setTokenDraft(e.target.value)}
          />
          <button type="submit" className="btn-primary">
            Connect
          </button>
        </form>
      )}

      <div className="app-body">
        <ActivityBar
          activeView={activeView}
          onSelectView={selectView}
          pendingApprovalCount={pendingApprovals.length}
          isDrawerOpen={drawerOpen}
          onToggleDrawer={() => setDrawerOpen((prev) => !prev)}
        />

        <NavigationSidebar
          activeView={activeView}
          collapsed={sidebarCollapsed}
          onSelectView={selectView}
          onToggleCollapse={() => setSidebarCollapsed((prev) => !prev)}
        />

        <div className="app-center">
          <main className="app-workspace" role="main">
            {activeView === 'chat' && (
              <TeamChatView
                bots={bots}
                botsError={botsError}
                onRefreshStatus={() => void refreshCore()}
                onAuthError={markAuthRequired}
              />
            )}
            {activeView === 'knowledge' && <KnowledgeView onAuthError={markAuthRequired} />}
            {activeView === 'monitor' && <MonitorView onAuthError={markAuthRequired} />}
            {activeView !== 'chat' && activeView !== 'knowledge' && activeView !== 'monitor' && (
              <div className="view-container">
                <div className="state-box">
                  <div className="state-title">{activeView.toUpperCase()} View Staging</div>
                  <p className="state-message">
                    Porting in next stage against real daemon endpoints.
                  </p>
                </div>
              </div>
            )}
          </main>

          <ContextDrawer
            isOpen={drawerOpen}
            onToggle={() => setDrawerOpen((prev) => !prev)}
          />
        </div>
      </div>

      <StatusBar />
    </div>
  );
}
