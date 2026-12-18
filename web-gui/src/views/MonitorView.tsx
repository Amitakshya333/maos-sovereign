import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { AlertCircleIcon, MonitorIcon, RefreshIcon, ShieldIcon } from '../components/icons';
import { formatSovereigntyStatus } from '../ring/mailModel';

export const MonitorView: React.FC = () => {
  const {
    netmon,
    netmonError,
    telemetryLoaded,
    status,
    refreshCore,
    refreshNetmon,
  } = useSession();
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [localError, setLocalError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setRefreshing(true);
    setLocalError(null);
    try {
      await Promise.all([refreshNetmon(), refreshCore()]);
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  }, [refreshCore, refreshNetmon]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const error = localError ?? netmonError;
  const loading = refreshing || (!telemetryLoaded && netmon === null && !error);
  const monitorErrored = netmon?.net_status.status === 'monitor_error';
  const sov = formatSovereigntyStatus({
    netStatus: netmon?.net_status ?? null,
    apiOnline: true,
    auditOk: status?.audit_ok ?? null,
    hasToken: true,
    authNeeded: false,
  });

  const netStatusLabel = error ? 'UNAVAILABLE' : netmon ? sov.monitorTag : 'CHECKING';

  const netStatusClass =
    netmon?.net_status.status === 'clean'
      ? 'status-done'
      : netmon?.net_status.status === 'violation'
        ? 'status-failed'
        : 'status-pending';

  const effectiveSockets =
    netmon && netmon.observations.length > 0 ? netmon.observations : sov.sockets;
  const obsCount = !netmon || error || monitorErrored ? '--' : effectiveSockets.length;

  return (
    <div className="view-container" role="tabpanel" aria-label="Network Monitor View" data-testid="monitor-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Network &amp; Sandbox Monitor</h1>
          <p className="view-desc">
            Inspects live socket observations across the sovereign daemon PID and spawned child worker processes.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void refresh()}
          disabled={refreshing}
          data-testid="monitor-refresh-btn"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </span>
        </button>
      </div>

      {error && (
        <div className="state-box surface-card" data-testid="monitor-error" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={20} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            Monitor Fetch Error
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      <div className="kpi-strip surface-card">
        <div className="kpi-cell">
          <span className="metric-label">Air-Gap Boundary</span>
          <div style={{ marginTop: 4 }}>
            <span className={`status-tag ${netStatusClass}`} data-testid="monitor-status-tag">
              {netStatusLabel}
            </span>
          </div>
          <span className="metric-sub">Daemon process-tree socket inspection</span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">Daemon Root PID</span>
          <span className="metric-value tabular">
            {netmon ? netmon.root_pid : '--'}
          </span>
          <span className="metric-sub">Active monitored root process</span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">Observed Sockets</span>
          <span className="metric-value tabular" data-testid="monitor-socket-count">
            {obsCount}
          </span>
          <span className="metric-sub">
            {monitorErrored
              ? 'Socket monitor failed on this host'
              : 'Non-loopback or flagged endpoints'}
          </span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">Sandbox Isolation Tier</span>
          <span
            className="metric-value metric-value-text tabular"
            title={status?.sandbox_tier ? status.sandbox_tier.toUpperCase() : undefined}
          >
            {status?.sandbox_tier ? status.sandbox_tier.toUpperCase() : '--'}
          </span>
          <span className="metric-sub">Command execution confinement</span>
        </div>
      </div>

      <div className="mc-card surface-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <ShieldIcon size={15} />
            Isolation Topology &amp; Measurement Boundary
          </h2>
          <span className={`status-tag ${netStatusClass}`}>{netStatusLabel}</span>
        </div>

        <div className="topology-strip surface-inset">
          <div className="topology-node">
            <span className="topology-meta">Host Process</span>
            <strong className="font-mono tabular">PID {netmon ? netmon.root_pid : '--'}</strong>
          </div>
          <span className="topology-connector" aria-hidden="true">→</span>
          <div className="topology-node">
            <span className="topology-meta">Worker Confinement</span>
            <strong>{status?.sandbox_tier ? status.sandbox_tier.toUpperCase() : 'UNMEASURED'}</strong>
          </div>
          <span className="topology-connector" aria-hidden="true">→</span>
          <div className="topology-node">
            <span className="topology-meta">Outbound Egress</span>
            <strong className="tabular">{obsCount} external socket(s)</strong>
          </div>
        </div>

        <p className="bot-desc" style={{ marginTop: 10 }}>
          {netmon?.net_status.status === 'lan_scoped'
            ? sov.monitorExplanation
            : 'Measured scope: MAOS inspects sockets owned by the daemon process tree and child workers (llama-server, sandbox subprocesses), verifying process isolation rather than claiming total host-wide OS silence.'}
        </p>
        {netmon?.net_status.status === 'monitor_error' && (
          <div className="inline-card approval" style={{ marginTop: 10 }}>
            <strong>Monitor error detail:</strong> {netmon.net_status.detail}
          </div>
        )}
      </div>

      <section className="mc-card surface-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <MonitorIcon size={15} />
            Socket Observations
          </h2>
        </div>

        {error ? (
          <div className="state-box surface-inset" data-testid="monitor-observations-unavailable">
            <AlertCircleIcon size={24} className="state-icon" />
            <div className="state-title">Socket Observations Unavailable</div>
            <p className="state-message">
              Could not read <code className="inline-code">/api/netmon</code> from the daemon. Network isolation status is unmeasured until the monitor responds.
            </p>
          </div>
        ) : loading ? (
          <div className="state-box surface-inset" data-testid="monitor-observations-loading">
            <MonitorIcon size={24} className="state-icon" />
            <div className="state-title">Inspecting Daemon Process Tree…</div>
            <p className="state-message">
              Querying live socket observations from the daemon.
            </p>
          </div>
        ) : monitorErrored ? (
          <div className="state-box surface-inset" data-testid="monitor-observations-error" style={{ borderColor: 'var(--status-amber)' }}>
            <AlertCircleIcon size={24} className="state-icon" />
            <div className="state-title" style={{ color: 'var(--status-amber)' }}>
              Socket Monitor Failed Closed
            </div>
            <p className="state-message">
              Process socket inspection failed on this host (<code className="inline-code">monitor_error</code>). Non-loopback socket silence cannot be confirmed from an unmeasured state.
            </p>
          </div>
        ) : netmon && effectiveSockets.length > 0 ? (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th className="num">PID</th>
                  <th>Protocol</th>
                  <th>Local Address</th>
                  <th>Remote Address</th>
                </tr>
              </thead>
              <tbody>
                {effectiveSockets.map((obs, idx) => (
                  <tr key={`${obs.pid}-${obs.local_addr}-${obs.remote_addr}-${idx}`}>
                    <td className="font-mono num tabular">{obs.pid}</td>
                    <td className="font-mono">{obs.protocol}</td>
                    <td className="font-mono">{obs.local_addr}</td>
                    <td className="font-mono">{obs.remote_addr}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="state-box surface-inset" data-testid="monitor-observations-clean">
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
