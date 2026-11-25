import { useCallback, useEffect, useState } from 'react';
import {
  bootstrapSessionToken,
  fetchBots,
  fetchStatus,
  getSessionToken,
  setSessionToken,
} from './api/client';
import type { ActiveTab, BotPersona, DaemonStatus } from './types';
import { KnowledgeView } from './views/KnowledgeView';
import { MonitorView } from './views/MonitorView';
import { TeamChatView } from './views/TeamChatView';

export function App() {
  const [activeTab, setActiveTab] = useState<ActiveTab>('chat');
  const [token, setToken] = useState<string>(() => bootstrapSessionToken());
  const [tokenDraft, setTokenDraft] = useState<string>('');
  const [authNeeded, setAuthNeeded] = useState<boolean>(() => !getSessionToken());

  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [bots, setBots] = useState<BotPersona[]>([]);
  const [botsError, setBotsError] = useState<string | null>(null);

  const loadStatus = useCallback(async () => {
    try {
      const s = await fetchStatus();
      setStatus(s);
      setAuthNeeded(false);
    } catch (err) {
      if (err instanceof Error && err.message.includes('HTTP 401')) {
        setAuthNeeded(true);
      }
    }
  }, []);

  const loadBots = useCallback(async () => {
    try {
      const list = await fetchBots();
      setBots(list);
      setBotsError(null);
      setAuthNeeded(false);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) {
        setAuthNeeded(true);
      }
      setBotsError(msg);
    }
  }, []);

  useEffect(() => {
    void loadStatus();
    void loadBots();
    const timer = window.setInterval(() => {
      void loadStatus();
    }, 3000);
    return () => window.clearInterval(timer);
  }, [token, loadStatus, loadBots]);

  const handleSaveToken = (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = tokenDraft.trim();
    if (!cleaned) return;
    setSessionToken(cleaned);
    setToken(cleaned);
    setTokenDraft('');
    setAuthNeeded(false);
  };

  const handleAuthError = useCallback(() => {
    setAuthNeeded(true);
  }, []);

  const vramText =
    status?.vram_used_mb != null && status?.vram_total_mb != null
      ? `VRAM ${status.vram_used_mb}/${status.vram_total_mb} MiB`
      : 'VRAM N/A';

  const vramClass =
    status?.vram_used_mb != null && status?.vram_total_mb
      ? status.vram_used_mb / status.vram_total_mb > 0.92
        ? 'amber'
        : 'green'
      : '';

  const netPill =
    status?.net_status.status === 'clean'
      ? { text: 'AIR-GAP CLEAN', cls: 'green' }
      : status?.net_status.status === 'violation'
        ? { text: 'NET VIOLATION', cls: 'red' }
        : status?.net_status.status === 'monitor_error'
          ? { text: 'NETMON ERR', cls: 'amber' }
          : { text: 'NET ?', cls: '' };

  const auditPill =
    status == null
      ? { text: 'AUDIT ?', cls: '' }
      : status.audit_ok
        ? { text: 'AUDIT OK', cls: 'green' }
        : { text: 'AUDIT BROKEN', cls: 'red' };

  return (
    <div className="app-shell">
      <header className="top-header">
        <div className="brand-nav">
          <div className="brand">
            <span className="brand-dot" aria-hidden="true" />
            <span>MAOS Sovereign</span>
          </div>

          <nav className="tabs" aria-label="Workspace Views">
            <button
              type="button"
              className={`tab-btn ${activeTab === 'chat' ? 'active' : ''}`}
              onClick={() => setActiveTab('chat')}
            >
              Team Chat
            </button>
            <button
              type="button"
              className={`tab-btn ${activeTab === 'knowledge' ? 'active' : ''}`}
              onClick={() => setActiveTab('knowledge')}
            >
              Knowledge Base
            </button>
            <button
              type="button"
              className={`tab-btn ${activeTab === 'monitor' ? 'active' : ''}`}
              onClick={() => setActiveTab('monitor')}
            >
              Air-Gap &amp; Audit
            </button>
          </nav>
        </div>

        <div className="telemetry-strip" aria-label="Daemon Telemetry">
          <span className="pill">
            {status?.model_resident ? `${status.model_resident}` : 'model: idle'}
            {status?.model_role ? ` (${status.model_role})` : ''}
          </span>
          {status?.kb_mode && <span className="pill">kb: {status.kb_mode}</span>}
          <span className={`pill ${vramClass}`}>{vramText}</span>
          {status && status.gpu_queue_depth > 0 && (
            <span className="pill amber">queue:{status.gpu_queue_depth}</span>
          )}
          <span className={`pill ${netPill.cls}`}>{netPill.text}</span>
          <span className={`pill ${auditPill.cls}`}>{auditPill.text}</span>
        </div>
      </header>

      {authNeeded && (
        <form className="token-banner" onSubmit={handleSaveToken}>
          <span>Session token required (from data_dir/daemon.token or demo-token for mock):</span>
          <input
            type="password"
            className="input"
            style={{ maxWidth: 320, padding: '5px 8px' }}
            placeholder="Paste daemon session token…"
            value={tokenDraft}
            onChange={(e) => setTokenDraft(e.target.value)}
          />
          <button type="submit" className="btn primary">
            Connect
          </button>
        </form>
      )}

      <main className="main-area">
        {activeTab === 'chat' && (
          <TeamChatView
            bots={bots}
            botsError={botsError}
            onRefreshStatus={() => void loadStatus()}
            onAuthError={handleAuthError}
          />
        )}
        {activeTab === 'knowledge' && <KnowledgeView onAuthError={handleAuthError} />}
        {activeTab === 'monitor' && <MonitorView onAuthError={handleAuthError} />}
      </main>
    </div>
  );
}
