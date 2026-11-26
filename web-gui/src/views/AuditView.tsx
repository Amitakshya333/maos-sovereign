import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { verifyAudit } from '../api/client';
import { useSession } from '../api/sessionStore';
import {
  AlertCircleIcon,
  AuditIcon,
  CheckCircleIcon,
  CloseIcon,
  RefreshIcon,
} from '../components/icons';
import type { AuditEvent, AuditVerifyResult } from '../types';

function truncateHash(hash: string, chars = 14): string {
  return hash.length > chars ? `${hash.slice(0, chars)}…` : hash;
}

export const AuditView: React.FC = () => {
  const {
    auditEvents,
    auditError,
    telemetryLoaded,
    refreshAudit,
    markAuthRequired,
  } = useSession();
  const [verification, setVerification] = useState<AuditVerifyResult | null>(null);
  const [kindFilter, setKindFilter] = useState<string>('ALL');
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [verifying, setVerifying] = useState<boolean>(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [selectedEvent, setSelectedEvent] = useState<AuditEvent | null>(null);

  const loadAudit = useCallback(async () => {
    setRefreshing(true);
    setLocalError(null);
    try {
      const [, verRes] = await Promise.all([refreshAudit(), verifyAudit()]);
      setVerification(verRes);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired(msg);
      setLocalError(msg);
    } finally {
      setRefreshing(false);
    }
  }, [markAuthRequired, refreshAudit]);

  useEffect(() => {
    void loadAudit();
  }, [loadAudit]);

  const handleVerify = async () => {
    setVerifying(true);
    try {
      const res = await verifyAudit();
      setVerification(res);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired(msg);
      setVerification({ ok: false, checked_events: 0, error: msg });
    } finally {
      setVerifying(false);
    }
  };

  const handleExport = () => {
    const payload = JSON.stringify(
      {
        exported_at: new Date().toISOString(),
        verification,
        events: auditEvents,
      },
      null,
      2,
    );
    const blob = new Blob([payload], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `maos_audit_trail_${Date.now()}.json`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  };

  const kinds = useMemo(() => {
    const uniq = new Set<string>();
    for (const item of auditEvents) {
      const kind = item.event?.kind;
      if (typeof kind === 'string' && kind.trim()) {
        uniq.add(kind);
      }
    }
    return ['ALL', ...Array.from(uniq).sort()];
  }, [auditEvents]);

  const filteredEvents = useMemo(() => {
    const list =
      kindFilter === 'ALL'
        ? auditEvents
        : auditEvents.filter((e) => String(e.event?.kind ?? '') === kindFilter);
    return [...list].reverse();
  }, [auditEvents, kindFilter]);

  const latestHash = auditEvents.length > 0 ? auditEvents[auditEvents.length - 1].hash : null;
  const error = localError ?? auditError;
  const loading = refreshing || (!telemetryLoaded && auditEvents.length === 0 && !error);

  return (
    <div className="view-container" role="tabpanel" aria-label="Audit Trail View" data-testid="audit-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Tamper-Evident Audit Trail</h1>
          <p className="view-desc">
            Append-only HMAC/SHA-256 hash-chained log persisted in data_dir with secret redaction enforced before hashing (GET /api/audit, GET /api/audit/verify).
          </p>
        </div>
        <div className="row">
          <button
            type="button"
            className="btn-secondary"
            onClick={handleExport}
            disabled={auditEvents.length === 0}
            data-testid="btn-export-audit"
          >
            Export JSON
          </button>
          <button
            type="button"
            className="btn-primary"
            onClick={() => void handleVerify()}
            disabled={verifying}
            data-testid="btn-verify-audit"
          >
            {verifying ? 'Verifying…' : 'Verify Chain'}
          </button>
          <button
            type="button"
            className="btn-secondary"
            onClick={() => void loadAudit()}
            disabled={refreshing}
            aria-label="Refresh audit trail"
          >
            <RefreshIcon size={14} />
          </button>
        </div>
      </div>

      {/* Verification Metrics */}
      <div className="metrics-grid">
        <div className="metric-card">
          <span className="metric-label">Chain Verification</span>
          <div>
            {verification ? (
              <span
                className={`status-tag ${verification.ok ? 'status-done' : 'status-failed'}`}
                data-testid="audit-verification-badge"
              >
                {verification.ok
                  ? 'VERIFIED'
                  : (verification.status ?? 'FAILED').toUpperCase()}
              </span>
            ) : (
              <span className="status-tag">UNVERIFIED</span>
            )}
          </div>
          <span className="metric-sub">
            {verification?.error ? verification.error : 'External HMAC key check'}
          </span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Verified Events</span>
          <span className="metric-value" data-testid="audit-record-count">
            {verification ? verification.checked_events : auditEvents.length}
          </span>
          <span className="metric-sub">Sequential ledger entries</span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Latest Sequence</span>
          <span className="metric-value">
            {auditEvents.length > 0 ? `#${auditEvents[auditEvents.length - 1].seq}` : '0'}
          </span>
          <span className="metric-sub">Monotonic append counter</span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Head Hash</span>
          <span className="metric-value font-mono" data-testid="audit-latest-hash" title={latestHash ?? undefined}>
            {latestHash ? truncateHash(latestHash, 16) : '--'}
          </span>
          <span className="metric-sub">Tip of cryptographic chain</span>
        </div>
      </div>

      {error && (
        <div className="state-box" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={20} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            Audit Read Error
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      {verification?.ok && (
        <div className="inline-card" style={{ borderColor: 'var(--status-green)', flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <CheckCircleIcon size={15} />
          <span>
            Cryptographic audit chain verified across {verification.checked_events} sequential event(s).
          </span>
        </div>
      )}

      <section className="mc-card">
        <div className="mc-card-header">
          <div className="row">
            <label htmlFor="audit-kind-filter" className="text-muted" style={{ fontSize: 12 }}>
              Event Kind:
            </label>
            <select
              id="audit-kind-filter"
              value={kindFilter}
              onChange={(e) => setKindFilter(e.target.value)}
              data-testid="audit-category-select"
            >
              {kinds.map((k) => (
                <option key={k} value={k}>
                  {k}
                </option>
              ))}
            </select>
          </div>
          <span className="text-muted font-mono" style={{ fontSize: 11 }}>
            Showing {filteredEvents.length} of {auditEvents.length} event(s)
          </span>
        </div>

        {loading ? (
          <div className="state-box">
            <AuditIcon size={24} className="state-icon" />
            <div className="state-title">Loading Audit Ledger…</div>
          </div>
        ) : filteredEvents.length === 0 ? (
          <div className="state-box" data-testid="audit-empty">
            <AuditIcon size={24} className="state-icon" />
            <div className="state-title">No Audit Events Recorded</div>
            <p className="state-message">
              No ledger entries match the current filter.
            </p>
          </div>
        ) : (
          <div className="table-responsive" data-testid="audit-records-table">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Seq</th>
                  <th>Kind</th>
                  <th>Timestamp</th>
                  <th>Hash</th>
                  <th>Payload (Redacted)</th>
                </tr>
              </thead>
              <tbody>
                {filteredEvents.map((ev) => {
                  const kind = String(ev.event?.kind ?? 'event');
                  return (
                    <tr
                      key={ev.seq}
                      onClick={() => setSelectedEvent(ev)}
                      style={{ cursor: 'pointer' }}
                      data-testid={`audit-row-${ev.seq}`}
                    >
                      <td className="font-mono" style={{ whiteSpace: 'nowrap' }}>#{ev.seq}</td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        <span className="badge">{kind}</span>
                      </td>
                      <td className="font-mono text-muted" style={{ whiteSpace: 'nowrap' }}>{ev.ts}</td>
                      <td className="font-mono text-dim" style={{ whiteSpace: 'nowrap' }} title={ev.hash}>
                        {truncateHash(ev.hash, 14)}
                      </td>
                      <td className="font-mono text-muted" style={{ maxWidth: 420, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                        {JSON.stringify(ev.event)}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}

        {selectedEvent && (
          <div className="mc-card" style={{ marginTop: 14, background: 'var(--surface-elevated)' }}>
            <div className="mc-card-header">
              <div className="mc-card-title font-mono">
                Audit Entry #{selectedEvent.seq}
              </div>
              <button
                type="button"
                className="icon-btn"
                onClick={() => setSelectedEvent(null)}
                aria-label="Close audit detail"
              >
                <CloseIcon size={15} />
              </button>
            </div>
            <div className="bot-desc font-mono" style={{ marginBottom: 8 }}>
              ts: {selectedEvent.ts} · prev_hash: {selectedEvent.prev_hash} · hash: {selectedEvent.hash}
            </div>
            <pre className="code-block">{JSON.stringify(selectedEvent.event, null, 2)}</pre>
          </div>
        )}
      </section>
    </div>
  );
};
