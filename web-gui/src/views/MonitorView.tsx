import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { MonitorIcon, RefreshIcon, ShieldIcon } from '../components/icons';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  PageFrame,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
  type Tone,
} from '../components/kit';
import './system.css';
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

  const netStatusTone: Tone =
    netmon?.net_status.status === 'clean'
      ? 'ok'
      : netmon?.net_status.status === 'violation'
        ? 'bad'
        : 'warn';

  const effectiveSockets =
    netmon && netmon.observations.length > 0 ? netmon.observations : sov.sockets;
  const obsCount = !netmon || error || monitorErrored ? '--' : effectiveSockets.length;

  return (
    <PageFrame
      title={<>Network &amp; Sandbox Monitor</>}
      subtitle="Inspects live socket observations across the sovereign daemon PID and spawned child worker processes."
      testId="monitor-view"
      actions={
        <Button
          type="button"
          variant="secondary"
          size="sm"
          icon={<RefreshIcon size={14} />}
          onClick={() => void refresh()}
          disabled={refreshing}
          testId="monitor-refresh-btn"
        >
          {refreshing ? 'Refreshing…' : 'Refresh'}
        </Button>
      }
    >
      {error && (
        <ErrorState
          title="Monitor Fetch Error"
          message={error}
          testId="monitor-error"
          onRetry={() => void refresh()}
        />
      )}

      <div className="sys-kpi-strip" aria-label="Network monitor summary">
        <div className="sys-kpi">
          <span className="sys-kpi-label">Air-Gap Boundary</span>
          <span>
            <Badge tone={netStatusTone} dot testId="monitor-status-tag">
              {netStatusLabel}
            </Badge>
          </span>
          <span className="sys-kpi-sub">Daemon process-tree socket inspection</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Daemon Root PID</span>
          <span className="sys-kpi-value">{netmon ? netmon.root_pid : '--'}</span>
          <span className="sys-kpi-sub">Active monitored root process</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Observed Sockets</span>
          <span className="sys-kpi-value" data-testid="monitor-socket-count">
            {obsCount}
          </span>
          <span className="sys-kpi-sub">
            {monitorErrored
              ? 'Socket monitor failed on this host'
              : 'Non-loopback or flagged endpoints'}
          </span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Sandbox Isolation Tier</span>
          <span
            className="sys-kpi-value"
            title={status?.sandbox_tier ? status.sandbox_tier.toUpperCase() : undefined}
          >
            {status?.sandbox_tier ? status.sandbox_tier.toUpperCase() : '--'}
          </span>
          <span className="sys-kpi-sub">Command execution confinement</span>
        </div>
      </div>

      <Card
        header={
          <>
            <span className="sys-card-title">
              <ShieldIcon size={15} /> Isolation Topology &amp; Measurement Boundary
            </span>
            <Badge tone={netStatusTone}>{netStatusLabel}</Badge>
          </>
        }
      >
        <div className="sys-topology">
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
        </div>

        <p className="sys-desc" style={{ marginTop: 10 }}>
          {netmon?.net_status.status === 'lan_scoped'
            ? sov.monitorExplanation
            : 'Measured scope: MAOS inspects sockets owned by the daemon process tree and child workers (llama-server, sandbox subprocesses), verifying process isolation rather than claiming total host-wide OS silence.'}
        </p>
        {netmon?.net_status.status === 'monitor_error' && (
          <div className="sys-alert" style={{ marginTop: 10 }}>
            <strong>Monitor error detail:</strong> {netmon.net_status.detail}
          </div>
        )}
      </Card>

      <Card
        padded={false}
        header={
          <span className="sys-card-title">
            <MonitorIcon size={15} /> Socket Observations
          </span>
        }
      >
        <div style={{ padding: 'var(--space-16)' }}>
          {error ? (
            <ErrorState
              title="Socket Observations Unavailable"
              message={
                <>
                  Could not read <code className="inline-code">/api/netmon</code> from the daemon. Network
                  isolation status is unmeasured until the monitor responds.
                </>
              }
              testId="monitor-observations-unavailable"
            />
          ) : loading ? (
            <>
              <Skeleton variant="rows" rows={4} testId="monitor-observations-loading" />
              <p className="sys-note">Inspecting Daemon Process Tree… Querying live socket observations.</p>
            </>
          ) : monitorErrored ? (
            <ErrorState
              title="Socket Monitor Failed Closed"
              message={
                <>
                  Process socket inspection failed on this host (<code className="inline-code">monitor_error</code>).
                  Non-loopback socket silence cannot be confirmed from an unmeasured state.
                </>
              }
              testId="monitor-observations-error"
            />
          ) : netmon && effectiveSockets.length > 0 ? (
            <Table>
              <TableHead>
                <TableRow>
                  <TableHeaderCell numeric>PID</TableHeaderCell>
                  <TableHeaderCell>Protocol</TableHeaderCell>
                  <TableHeaderCell>Local Address</TableHeaderCell>
                  <TableHeaderCell>Remote Address</TableHeaderCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {effectiveSockets.map((obs, idx) => (
                  <TableRow key={`${obs.pid}-${obs.local_addr}-${obs.remote_addr}-${idx}`}>
                    <TableCell mono numeric>{obs.pid}</TableCell>
                    <TableCell mono>{obs.protocol}</TableCell>
                    <TableCell mono>{obs.local_addr}</TableCell>
                    <TableCell mono>{obs.remote_addr}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          ) : (
            <EmptyState
              testId="monitor-observations-clean"
              icon={<ShieldIcon size={24} />}
              title="Zero Non-Loopback Sockets Observed"
              description="No outbound or non-loopback sockets detected within the monitored daemon process tree."
            />
          )}
        </div>
      </Card>
    </PageFrame>
  );
};
