import React, { useCallback, useEffect, useState } from 'react';
import { fetchNetmon } from '../api/client';
import { useSession } from '../api/sessionStore';
import { AlertCircleIcon, MonitorIcon, RefreshIcon, ShieldIcon } from '../components/icons';
import type { NetmonSnapshot } from '../types';

export const MonitorView: React.FC = () => {
  const { netmon: sharedNetmon, status, refreshCore, markAuthRequired } = useSession();
  const [netmon, setNetmon] = useState<NetmonSnapshot | null>(sharedNetmon);
  const [loading, setLoading] = useState<boolean>(sharedNetmon === null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [nm] = await Promise.all([fetchNetmon(), refreshCore()]);
      setNetmon(nm);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired();
      setError(msg);
    } finally {
      setLoading(false);
    }
  }, [markAuthRequired, refreshCore]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const current = netmon ?? sharedNetmon;
  const netStatusLabel =
    current?.net_status.status === 'clean'
      ? 'AIR-GAP CLEAN'
      : current?.net_status.status === 'violation'
        ? 'VIOLATION DETECTED'
        : current?.net_status.status === 'monitor_error'
          ? 'MONITOR ERROR'
          : 'CHECKING';

  const netStatusClass =
    current?.net_status.status === 'clean'
      ? 'status-done'
      : current?.net_status.status === 'violation'
        ? 'status-failed'
        : 'status-pending';

  return (
    <div className="view-container" role="tabpanel" aria-label="Network Monitor View" data-testid="monitor-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Process Network &amp; Sandbox Monitor</h1>
          <p className="view-desc">
            Inspects live socket observations across the sovereign daemon PID and spawned child processes (GET /api/netmon).
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void refresh()}
          disabled={loading}
          data-testid="monitor-refresh-btn"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {loading ? 'Refreshing…' : 'Refresh'}
          </span>
        </button>
      </div>

      {error && (
        <div className="state-box" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={20} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            Monitor Fetch Error
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      <div className="metrics-grid">
        <div className="metric-card">
          <span className="metric-label">Air-Gap Boundary</span>
          <div>
            <span className={`status-tag ${netStatusClass}`} data-testid="monitor-status-tag">
              {netStatusLabel}
            </span>
          </div>
          <span className="metric-sub">Daemon process-tree socket inspection</span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Daemon Root PID</span>
          <span className="metric-value">
            {current ? current.root_pid : '--'}
          </span>
          <span className="metric-sub">Active monitored root process</span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Observed Sockets</span>
          <span className="metric-value">
            {current ? current.observations.length : '--'}
          </span>
          <span className="metric-sub">Non-loopback or flagged endpoints</span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Sandbox Isolation Tier</span>
          <span className="metric-value">
            {status?.sandbox_tier ? status.sandbox_tier.toUpperCase() : '--'}
          </span>
          <span className="metric-sub">Command execution confinement</span>
        </div>
      </div>

      <div className="mc-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <ShieldIcon size={15} />
            Measurement Boundary Notice
          </h2>
        </div>
        <p className="bot-desc">
          Measured fact: MAOS monitors sockets owned by the daemon process tree and child workers (`llama-server`, sandbox subprocesses). This check verifies process isolation rather than claiming total host-wide OS network silence.
        </p>
        {current?.net_status.status === 'monitor_error' && (
          <div className="inline-card approval" style={{ marginTop: 10 }}>
            <strong>Monitor error detail:</strong> {current.net_status.detail}
          </div>
        )}
      </div>

      <section className="mc-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <MonitorIcon size={15} />
            Socket Observations
          </h2>
        </div>

        {current && current.observations.length > 0 ? (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th>PID</th>
                  <th>Protocol</th>
                  <th>Local Address</th>
                  <th>Remote Address</th>
                </tr>
              </thead>
              <tbody>
                {current.observations.map((obs, idx) => (
                  <tr key={`${obs.pid}-${obs.local_addr}-${obs.remote_addr}-${idx}`}>
                    <td className="font-mono">{obs.pid}</td>
                    <td className="font-mono">{obs.protocol}</td>
                    <td className="font-mono">{obs.local_addr}</td>
                    <td className="font-mono">{obs.remote_addr}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="state-box">
            <ShieldIcon size={24} className="state-icon" />
            <div className="state-title">Zero Non-Loopback Sockets Observed</div>
            <p className="state-message">
              No outbound or non-loopback sockets detected within the monitored daemon process tree.
            </p>
          </div>
        )}
      </section>
    </div>
  );
};
