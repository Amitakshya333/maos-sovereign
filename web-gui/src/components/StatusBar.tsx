import React from 'react';
import { useSession } from '../api/sessionStore';

export const StatusBar: React.FC = () => {
  const { apiOnline, health, status, pendingApprovals, runs } = useSession();

  const activeRun =
    runs.find((r) => r.status === 'running' || r.status === 'waiting_approval') ?? runs[0];

  const apiStatus =
    apiOnline === true ? 'HEALTHY' : apiOnline === false ? 'OFFLINE' : 'CHECKING';

  const activeStage = activeRun
    ? `${activeRun.botId.toUpperCase()} (${activeRun.status.toUpperCase()})`
    : 'IDLE';

  const targetHost = typeof window !== 'undefined' ? window.location.host || '127.0.0.1' : '127.0.0.1';

  return (
    <footer className="app-status-bar" role="contentinfo" data-testid="app-status-bar">
      <div className="status-section status-section-left">
        <span className="status-item" data-testid="status-api">
          <strong>API:</strong>
          <span>{apiStatus}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item" data-testid="status-mode">
          <strong>MODE:</strong>
          <span>{(health?.mode ?? 'loopback').toUpperCase()}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item" data-testid="status-kb">
          <strong>KB:</strong>
          <span>{(status?.kb_mode ?? 'unknown').toUpperCase()}</span>
        </span>
      </div>

      <div className="status-section status-section-mid">
        <span className="status-item status-truncate" data-testid="status-stage" title={activeStage}>
          <strong>STAGE:</strong>
          <span>{activeStage}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item" data-testid="status-queue">
          <strong>QUEUE:</strong>
          <span>{status?.gpu_queue_depth ?? 0}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item" data-testid="status-approvals">
          <strong>APPROVALS:</strong>
          <span>{pendingApprovals.length}</span>
        </span>
      </div>

      <div className="status-section status-section-right">
        <span className="status-item" data-testid="status-target">
          <strong>TARGET:</strong>
          <span>{targetHost}</span>
        </span>
        <span className="kbd-hint">Alt+1..9: Views</span>
        <span className="kbd-hint">Ctrl+J: Drawer</span>
      </div>
    </footer>
  );
};
