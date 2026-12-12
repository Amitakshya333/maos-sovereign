import React from 'react';
import { useSession } from '../api/sessionStore';
import { useLiveRingStage } from '../ring/displayPrefs';

export const StatusBar: React.FC = () => {
  const { apiOnline, health, status, pendingApprovals, runs } = useSession();
  const ringStage = useLiveRingStage();

  const activeChatRun =
    runs.find((r) => r.status === 'running' || r.status === 'waiting_approval') ?? runs[0];

  const apiStatus =
    apiOnline === true ? 'HEALTHY' : apiOnline === false ? 'OFFLINE' : 'CHECKING';

  // Agree with the live Ring run state when present so completed runs never show stale failures.
  const activeStage = ringStage
    ? `${ringStage.label.toUpperCase()} (${ringStage.status.toUpperCase()})`
    : activeChatRun
      ? `${activeChatRun.botId.toUpperCase()} (${activeChatRun.status.toUpperCase()})`
      : 'IDLE';

  const targetHost = typeof window !== 'undefined' ? window.location.host || '127.0.0.1' : '127.0.0.1';

  return (
    <footer className="app-status-bar" role="contentinfo" data-testid="app-status-bar">
      <div className="status-section status-section-left">
        <span className="status-item tabular" data-testid="status-api">
          <span className={`status-dot ${apiOnline === true ? 'green' : apiOnline === false ? 'red' : 'amber'}`} />
          <strong>API</strong>
          <span>{apiStatus}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item tabular" data-testid="status-mode">
          <strong>Mode</strong>
          <span>{(health?.mode ?? '--').toUpperCase()}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item tabular" data-testid="status-kb">
          <strong>KB</strong>
          <span>{(status?.kb_mode ?? '--').toUpperCase()}</span>
        </span>
      </div>

      <div className="status-section status-section-mid">
        <span className="status-item status-truncate tabular" data-testid="status-stage" title={activeStage}>
          <strong>Stage</strong>
          <span>{activeStage}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item tabular" data-testid="status-queue">
          <strong>Queue</strong>
          <span>{status ? status.gpu_queue_depth : '--'}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-item tabular" data-testid="status-approvals">
          <strong>Approvals</strong>
          <span>{pendingApprovals.length}</span>
        </span>
      </div>

      <div className="status-section status-section-right">
        <span className="status-item tabular" data-testid="status-target">
          <strong>Host</strong>
          <span>{targetHost}</span>
        </span>
        <span className="status-divider" aria-hidden="true" />
        <span className="status-hint tabular">Alt+1..9 Views</span>
        <span className="status-hint tabular">Ctrl+J Drawer</span>
      </div>
    </footer>
  );
};
