import { useCallback, useEffect, useState } from 'react';
import { fetchAudit, fetchNetmon, verifyAudit } from '../api/client';
import type { AuditEvent, AuditVerifyResult, NetmonSnapshot } from '../types';

interface Props {
  onAuthError: () => void;
}

export function MonitorView({ onAuthError }: Props) {
  const [netmon, setNetmon] = useState<NetmonSnapshot | null>(null);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);
  const [verifyResult, setVerifyResult] = useState<AuditVerifyResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [verifying, setVerifying] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [nm, events] = await Promise.all([fetchNetmon(), fetchAudit(0)]);
      setNetmon(nm);
      setAuditEvents(events);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) onAuthError();
      setError(msg);
    } finally {
      setLoading(false);
    }
  }, [onAuthError]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleVerify = async () => {
    setVerifying(true);
    try {
      const res = await verifyAudit();
      setVerifyResult(res);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) onAuthError();
      setVerifyResult({ ok: false, checked_events: 0, error: msg });
    } finally {
      setVerifying(false);
    }
  };

  const netStatusLabel =
    netmon?.net_status.status === 'clean'
      ? 'AIR-GAP CLEAN'
      : netmon?.net_status.status === 'violation'
        ? 'VIOLATION DETECTED'
        : netmon?.net_status.status === 'monitor_error'
          ? 'MONITOR ERROR'
          : 'UNKNOWN';

  const netStatusClass =
    netmon?.net_status.status === 'clean'
      ? 'green'
      : netmon?.net_status.status === 'violation'
        ? 'red'
        : 'amber';

  return (
    <div className="page-scroll">
      <section className="panel">
        <div className="hit-head" style={{ marginBottom: 12 }}>
          <h2 style={{ marginBottom: 0, color: 'var(--text)' }}>
            Live Air-Gap Process Network Monitor
          </h2>
          <div className="row">
            <span className={`pill ${netStatusClass}`}>{netStatusLabel}</span>
            <button type="button" className="btn" onClick={() => void refresh()} disabled={loading}>
              {loading ? 'Refreshing…' : 'Refresh'}
            </button>
          </div>
        </div>

        {error && <div className="inline-card approval">{error}</div>}

        {netmon && (
          <div className="bot-desc" style={{ marginBottom: 10 }}>
            Monitored daemon root PID: <code>{netmon.root_pid}</code> · Active/observed sockets:{' '}
            {netmon.observations.length}
            {netmon.net_status.status === 'monitor_error' && ` · ${netmon.net_status.detail}`}
          </div>
        )}

        {netmon && netmon.observations.length > 0 ? (
          <table className="data-table">
            <thead>
              <tr>
                <th>PID</th>
                <th>Proto</th>
                <th>Local Address</th>
                <th>Remote Address</th>
              </tr>
            </thead>
            <tbody>
              {netmon.observations.map((obs, idx) => (
                <tr key={`${obs.pid}-${obs.local_addr}-${obs.remote_addr}-${idx}`}>
                  <td>{obs.pid}</td>
                  <td>{obs.protocol}</td>
                  <td>{obs.local_addr}</td>
                  <td>{obs.remote_addr}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <div className="bot-desc">
            Zero non-loopback sockets observed across the daemon and child process tree.
          </div>
        )}
      </section>

      <section className="panel">
        <div className="hit-head" style={{ marginBottom: 12 }}>
          <h2 style={{ marginBottom: 0, color: 'var(--text)' }}>Tamper-Evident Audit Chain</h2>
          <div className="row">
            {verifyResult && (
              <span className={`pill ${verifyResult.ok ? 'green' : 'red'}`}>
                {verifyResult.ok
                  ? `VERIFIED (${verifyResult.checked_events} events)`
                  : verifyResult.status === 'key_missing'
                    ? `KEY MISSING: ${verifyResult.error ?? 'external HMAC key not found'}`
                    : `FAILED: ${verifyResult.error ?? 'corrupt chain'}`}
              </span>
            )}
            <button
              type="button"
              className="btn primary"
              onClick={() => void handleVerify()}
              disabled={verifying}
            >
              {verifying ? 'Verifying…' : 'Verify Chain'}
            </button>
          </div>
        </div>

        {auditEvents.length === 0 ? (
          <div className="bot-desc">No audit events recorded yet.</div>
        ) : (
          <table className="data-table">
            <thead>
              <tr>
                <th>Seq</th>
                <th>Timestamp</th>
                <th>Event</th>
                <th>Hash Prefix</th>
              </tr>
            </thead>
            <tbody>
              {auditEvents.map((ev) => (
                <tr key={ev.seq}>
                  <td>#{ev.seq}</td>
                  <td>{ev.ts}</td>
                  <td>{JSON.stringify(ev.event)}</td>
                  <td>{ev.hash.slice(0, 14)}…</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>
    </div>
  );
}
