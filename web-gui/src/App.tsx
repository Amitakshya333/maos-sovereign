import React, { Suspense, lazy, useCallback, useEffect, useMemo, useState } from 'react';
import { useSession } from './api/sessionStore';
import { verifyAudit } from './api/client';
import { VIEW_NAV_ITEMS } from './components/ActivityBar';
import { CommandOverlay, type CommandOverlayMode } from './components/CommandOverlay';
import { ContextDrawer } from './components/ContextDrawer';
import { Header } from './components/Header';
import { IconRail } from './components/IconRail';
import { StatusBar } from './components/StatusBar';
import { useTheme } from './components/ThemeContext';
import type { ActiveView } from './types';
import { useDisplayPrefs } from './ring/displayPrefs';
import { getRingConfig } from './ring/ringClient';
import { getCodeConfig } from './code/codeClient';
const CodeView = lazy(() => import('./code/CodeView').then((m) => ({ default: m.CodeView })));
const CompanyVaultView = lazy(() => import('./ring/CompanyVaultView').then((m) => ({ default: m.CompanyVaultView })));
const CreateCoworkerView = lazy(() => import('./ring/CreateCoworkerView').then((m) => ({ default: m.CreateCoworkerView })));
const InboxView = lazy(() => import('./ring/InboxView').then((m) => ({ default: m.InboxView })));
const LibraryView = lazy(() => import('./ring/LibraryView').then((m) => ({ default: m.LibraryView })));
const ContactsView = lazy(() => import('./ring/ContactsView').then((m) => ({ default: m.ContactsView })));
const MailView = lazy(() => import('./ring/MailView').then((m) => ({ default: m.MailView })));
const MemoryView = lazy(() => import('./ring/MemoryView').then((m) => ({ default: m.MemoryView })));
const OnboardingWizardView = lazy(() => import('./ring/OnboardingWizardView').then((m) => ({ default: m.OnboardingWizardView })));
const RingWorkspaceView = lazy(() => import('./ring/RingWorkspaceView').then((m) => ({ default: m.RingWorkspaceView })));
const RoutinesView = lazy(() => import('./ring/RoutinesView').then((m) => ({ default: m.RoutinesView })));
const SettingsView = lazy(() => import('./ring/SettingsView').then((m) => ({ default: m.SettingsView })));
const ApprovalsView = lazy(() => import('./views/ApprovalsView').then((m) => ({ default: m.ApprovalsView })));
const ArtifactsView = lazy(() => import('./views/ArtifactsView').then((m) => ({ default: m.ArtifactsView })));
const AuditView = lazy(() => import('./views/AuditView').then((m) => ({ default: m.AuditView })));
const ChatView = lazy(() => import('./views/ChatView').then((m) => ({ default: m.ChatView })));
const CockpitView = lazy(() => import('./views/CockpitView').then((m) => ({ default: m.CockpitView })));
const EvidenceView = lazy(() => import('./views/EvidenceView').then((m) => ({ default: m.EvidenceView })));
const KnowledgeView = lazy(() => import('./views/KnowledgeView').then((m) => ({ default: m.KnowledgeView })));
const ModelsView = lazy(() => import('./views/ModelsView').then((m) => ({ default: m.ModelsView })));
const MonitorView = lazy(() => import('./views/MonitorView').then((m) => ({ default: m.MonitorView })));
import { DiveIslandHost } from './dive/DiveIsland';

const VALID_VIEWS: readonly ActiveView[] = VIEW_NAV_ITEMS.map((v) => v.id);

function readViewFromHash(valid: readonly ActiveView[]): ActiveView {
  const clean = window.location.hash.replace(/^#\/?/, '').toLowerCase();
  if ((clean === 'ring' || clean.startsWith('ring/')) && valid.includes('ring')) {
    return 'ring';
  }
  if (clean === 'onboarding' || clean === 'create-coworker' || clean === 'vault' || clean === 'settings') {
    return clean;
  }
  if (valid.includes(clean as ActiveView)) {
    return clean as ActiveView;
  }
  return 'ring';
}

export function App() {
  const [activeView, setActiveView] = useState<ActiveView>(() => readViewFromHash(VALID_VIEWS));
  // Optimistic nav visibility was wrong (C3-16): start hidden, show only
  // after the daemon confirms Ring is enabled.
  const [ringOn, setRingOn] = useState<boolean>(false);
  const [ringChecked, setRingChecked] = useState<boolean>(false);
  const [codeOn, setCodeOn] = useState<boolean>(false);
  const [codeChecked, setCodeChecked] = useState<boolean>(false);
  const navItems = useMemo(
    () =>
      VIEW_NAV_ITEMS.filter(
        (v) => (v.id !== 'ring' || ringOn) && (v.id !== 'code' || codeOn),
      ),
    [ringOn, codeOn],
  );
  const navIds = useMemo<readonly ActiveView[]>(() => navItems.map((v) => v.id), [navItems]);
  const [isMobile, setIsMobile] = useState<boolean>(() =>
    typeof window !== 'undefined' ? window.innerWidth <= 900 : false,
  );
  const [drawerOpen, setDrawerOpen] = useState<boolean>(false);
  const [overlayMode, setOverlayMode] = useState<CommandOverlayMode | null>(null);
  const [tokenDraft, setTokenDraft] = useState<string>('');
  const [memoryScope, setMemoryScope] = useState<string>('analyst');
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
    const onChange = () => setIsMobile(mq.matches);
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
    },
    [],
  );

  // Re-fetch when auth completes (a token save swaps the client), so the
  // pre-auth failure doesn't stick for the session (C3-16).
  useEffect(() => {
    if (authNeeded) return;
    let cancelled = false;
    let retryTimer: number | null = null;
    const probeRing = (attempt: number) => {
      getRingConfig()
        .then((cfg) => {
          if (cancelled) return;
          setRingOn(cfg !== null);
          setRingChecked(true);
        })
        .catch(() => {
          if (cancelled) return;
          if (attempt < 2) {
            retryTimer = window.setTimeout(() => probeRing(attempt + 1), 1500);
          } else {
            setRingChecked(true);
          }
        });
    };
    probeRing(0);
    return () => {
      cancelled = true;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
    };
  }, [authNeeded]);

  // Once the check has resolved, a disabled Ring must not strand the user
  // on the ring view.
  useEffect(() => {
    if (ringChecked && !ringOn && activeView === 'ring') {
      selectView('chat');
    }
  }, [ringChecked, ringOn, activeView, selectView]);

  // Same probe pattern as Ring: Code stays hidden until the daemon confirms
  // /api/code/config reports enabled.
  useEffect(() => {
    if (authNeeded) return;
    let cancelled = false;
    let retryTimer: number | null = null;
    const probeCode = (attempt: number) => {
      getCodeConfig()
        .then((cfg) => {
          if (cancelled) return;
          setCodeOn(cfg?.enabled === true);
          setCodeChecked(true);
        })
        .catch(() => {
          if (cancelled) return;
          if (attempt < 2) {
            retryTimer = window.setTimeout(() => probeCode(attempt + 1), 1500);
          } else {
            setCodeChecked(true);
          }
        });
    };
    probeCode(0);
    return () => {
      cancelled = true;
      if (retryTimer !== null) window.clearTimeout(retryTimer);
    };
  }, [authNeeded]);

  // A disabled Code workspace must not strand the user on #/code.
  useEffect(() => {
    if (codeChecked && !codeOn && activeView === 'code') {
      selectView('chat');
    }
  }, [codeChecked, codeOn, activeView, selectView]);

  useEffect(() => {
    const onHash = () => setActiveView(readViewFromHash(navIds));
    const onOpenMemory = (ev: Event) => {
      const detail = (ev as CustomEvent<{ scope?: string }>).detail;
      if (detail?.scope) setMemoryScope(detail.scope);
      selectView('memory');
    };
    const onOpenView = (ev: Event) => {
      const detail = (ev as CustomEvent<{ view?: ActiveView }>).detail;
      if (detail?.view) selectView(detail.view);
    };
    const onOpenSwitcher = () => setOverlayMode('switch');
    const onOpenPalette = () => setOverlayMode('palette');
    const onFocusToken = () => {
      window.setTimeout(() => {
        document.querySelector<HTMLInputElement>('[data-testid="token-input"]')?.focus();
      }, 0);
    };
    window.addEventListener('hashchange', onHash);
    window.addEventListener('maos:open-memory', onOpenMemory);
    window.addEventListener('maos:open-view', onOpenView);
    window.addEventListener('maos:open-switcher', onOpenSwitcher);
    window.addEventListener('maos:open-palette', onOpenPalette);
    window.addEventListener('maos:focus-token', onFocusToken);
    return () => {
      window.removeEventListener('hashchange', onHash);
      window.removeEventListener('maos:open-memory', onOpenMemory);
      window.removeEventListener('maos:open-view', onOpenView);
      window.removeEventListener('maos:open-switcher', onOpenSwitcher);
      window.removeEventListener('maos:open-palette', onOpenPalette);
      window.removeEventListener('maos:focus-token', onFocusToken);
    };
  }, [navIds, selectView]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.shiftKey && e.key.toLowerCase() === 'p') {
        e.preventDefault();
        setOverlayMode('palette');
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setOverlayMode('switch');
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;

      if (e.altKey && !e.ctrlKey && !e.metaKey && /^[0-9]$/.test(e.key)) {
        const target = navItems.find((v) => v.shortcut === `Alt+${e.key}`);
        if (target) {
          e.preventDefault();
          selectView(target.id);
          return;
        }
      }
      if (e.altKey && !e.ctrlKey && !e.metaKey) {
        const key = e.key.toLowerCase();
        if (key === 't') {
          e.preventDefault();
          toggleTheme();
        } else if (key === 'c') {
          e.preventDefault();
          setDrawerOpen((prev) => !prev);
        }
      }

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'j') {
        e.preventDefault();
        setDrawerOpen((prev) => !prev);
      }
    };

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [selectView, toggleTheme, navItems]);

  // Bridge actions emitted by the standalone Sovereign Island (#/notch) into the main window.
  useEffect(() => {
    const w = window as unknown as {
      __TAURI__?: {
        event?: {
          listen?: (
            event: string,
            cb: (ev: { payload: unknown }) => void,
          ) => Promise<() => void>;
        };
      };
    };
    const listen = w.__TAURI__?.event?.listen;
    if (!listen) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void listen('notch-main-action', (msg) => {
      const p = (msg?.payload ?? {}) as Record<string, unknown>;
      const action =
        typeof p.action === 'string'
          ? p.action
          : typeof p.type === 'string'
            ? p.type
            : typeof p.kind === 'string'
              ? p.kind
              : '';
      if (action === 'open-view' && typeof p.view === 'string') {
        selectView(p.view as ActiveView);
      } else if (action === 'new-routine') {
        try {
          window.localStorage.setItem('maos:routines:new', '1');
        } catch {
          // storage optional
        }
        window.dispatchEvent(new CustomEvent('maos:new-routine'));
        selectView('routines');
      } else if (action === 'verify-audit') {
        void verifyAudit().catch(() => undefined);
        selectView('audit');
      } else if (action === 'select-thread') {
        const threadId =
          typeof p.threadId === 'string'
            ? p.threadId
            : typeof p.thread_id === 'string'
              ? p.thread_id
              : '';
        const botId =
          typeof p.botId === 'string'
            ? p.botId
            : typeof p.bot_id === 'string'
              ? p.bot_id
              : undefined;
        if (threadId) {
          try {
            window.localStorage.setItem('maos:cw:active-thread', threadId);
            if (botId) window.localStorage.setItem('maos:cw:active-bot', botId);
          } catch {
            // storage optional
          }
          window.dispatchEvent(
            new CustomEvent('maos:select-thread', { detail: { threadId, botId } }),
          );
        }
        selectView('ring');
      } else if (action === 'open-vault-note') {
        const notePath =
          typeof p.path === 'string'
            ? p.path
            : typeof p.notePath === 'string'
              ? p.notePath
              : '';
        if (notePath) {
          try {
            window.localStorage.setItem('maos:vault:selected-path', notePath);
          } catch {
            // storage optional
          }
        }
        selectView('vault');
      } else if (action === 'open-library-file') {
        const filePath =
          typeof p.path === 'string'
            ? p.path
            : typeof p.filePath === 'string'
              ? p.filePath
              : '';
        if (filePath) {
          try {
            window.localStorage.setItem('maos:library:selected-path', filePath);
          } catch {
            // storage optional
          }
        }
        selectView('library');
      } else if (action === 'toggle-theme') {
        toggleTheme();
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [selectView, toggleTheme]);

  const handleSaveToken = (e: React.FormEvent) => {
    e.preventDefault();
    if (!tokenDraft.trim()) return;
    saveToken(tokenDraft);
    setTokenDraft('');
  };

  return (
    <div className="app-root cw-app-root" data-rail={isMobile ? 'compact' : 'rail'} data-ring={ringOn ? 'on' : 'off'} data-code={codeOn ? 'on' : 'off'} data-view={activeView}>
      <div className="app-shell">
        <Header
          activeView={activeView}
          onSelectView={selectView}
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
          <IconRail
            activeView={activeView}
            ringAvailable={ringOn}
            codeAvailable={codeOn}
            needsYouCount={pendingApprovals.length}
            isDrawerOpen={drawerOpen}
            onSelectView={selectView}
            onToggleDrawer={() => setDrawerOpen((prev) => !prev)}
            onOpenSovereignty={() => window.dispatchEvent(new CustomEvent('maos:open-sovereignty'))}
          />

          <div className="app-center">
            <main className="app-workspace" role="main">
              <Suspense
                fallback={
                  <div className="view-loading" style={{ padding: 24, color: 'var(--text-muted)' }}>
                    Loading…
                  </div>
                }
              >
              {activeView === 'ring' && <RingWorkspaceView />}
              {activeView === 'code' && <CodeView />}
              {activeView === 'routines' && <RoutinesView onGoCoworkers={() => selectView('ring')} />}
              {activeView === 'inbox' && (
                <InboxView
                  onGoCoworkers={(botId, threadId) => {
                    if (botId) window.localStorage.setItem('maos:cw:active-bot', botId);
                    if (threadId) window.localStorage.setItem('maos:cw:active-thread', threadId);
                    selectView('ring');
                  }}
                />
              )}
              {activeView === 'mail' && (
                <MailView
                  onGoCoworkers={(prompt) => {
                    window.localStorage.setItem('maos:cw:draft-prompt', prompt);
                    selectView('ring');
                  }}
                />
              )}
              {activeView === 'contacts' && <ContactsView />}
              {activeView === 'memory' && (
                <MemoryView
                  initialScope={memoryScope}
                  onBack={() => selectView('ring')}
                />
              )}
              {activeView === 'library' && <LibraryView onGoCoworkers={() => selectView('ring')} />}
              {activeView === 'vault' && (
                <CompanyVaultView
                  onAskAboutNote={(notePath, title) => {
                    window.localStorage.setItem('maos:cw:active-bot', 'librarian');
                    window.localStorage.setItem(
                      'maos:cw:draft-prompt',
                      `Summarize the Company Vault note "${title}" (${notePath}) and highlight its key findings.`,
                    );
                    selectView('ring');
                  }}
                />
              )}
              {activeView === 'settings' && (
                <SettingsView
                  onOpenOnboarding={() => selectView('onboarding')}
                  onOpenVault={() => selectView('vault')}
                  onOpenMemory={() => selectView('memory')}
                  onOpenRoutines={() => selectView('routines')}
                />
              )}
              {activeView === 'onboarding' && (
                <OnboardingWizardView
                  onComplete={() => selectView('ring')}
                  onBack={() => selectView('ring')}
                />
              )}
              {activeView === 'create-coworker' && (
                <CreateCoworkerView
                  onCreated={(cw) => {
                    window.localStorage.setItem('maos:cw:active-bot', cw.id);
                    selectView('ring');
                  }}
                  onCancel={() => selectView('ring')}
                  onOpenOnboarding={() => selectView('onboarding')}
                />
              )}
              {activeView === 'chat' && <ChatView />}
              {activeView === 'cockpit' && <CockpitView />}
              {activeView === 'knowledge' && <KnowledgeView />}
              {activeView === 'monitor' && <MonitorView />}
              {activeView === 'audit' && <AuditView />}
              {activeView === 'evidence' && <EvidenceView />}
              {activeView === 'approvals' && <ApprovalsView />}
              {activeView === 'artifacts' && <ArtifactsView />}
              {activeView === 'models' && <ModelsView />}
              </Suspense>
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

      <DiveIslandHost />

      {overlayMode && (
        <CommandOverlay
          mode={overlayMode}
          navItems={navItems}
          onClose={() => setOverlayMode(null)}
          onSelectView={selectView}
          onToggleTheme={toggleTheme}
        />
      )}
    </div>
  );
}
