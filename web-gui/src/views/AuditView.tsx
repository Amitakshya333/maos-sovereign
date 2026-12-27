import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { verifyAudit } from '../api/client';
import { useSession } from '../api/sessionStore';
import {
  AuditActivityMatrix,
  SegmentedAllocationBar,
  type AllocationSegment,
  type MatrixBucket,
} from '../components/TelemetryCharts';
import {
  AlertCircleIcon,
  AuditIcon,
  CloseIcon,
  RefreshIcon,
} from '../components/icons';
import type { AuditEvent, AuditVerifyResult } from '../types';

function truncateHash(hash: string, chars = 14): string {
  return hash.length > chars ? `${hash.slice(0, chars)}…` : hash;
}

function classifyAuditGroup(kind: string): string {
  if (kind.startsWith('ring_')) return 'Coworkers';
  if (kind.startsWith('vault_') || kind.startsWith('discovery_')) return 'Vault';
  if (kind.startsWith('code_')) return 'Code';
  if (kind.startsWith('memory_')) return 'Memory';
  if (kind.startsWith('routine_')) return 'Routines';
  if (kind.startsWith('kb_')) return 'KB';
  if (kind.startsWith('agent_tool')) return 'Tools';
  if (kind.startsWith('agent_approval')) return 'Approvals';
  if (kind.startsWith('agent_run')) return 'Runs';
  return 'System';
}

function summarizeAuditEvent(ev: AuditEvent): string {
  const kind = String(ev.event?.kind ?? 'event');
  const group = classifyAuditGroup(kind);
  const str = (k: string) => (typeof ev.event?.[k] === 'string' ? String(ev.event[k]) : '');
  const tool = str('tool');
  const decision = str('decision') || str('outcome');
  const path = str('path');
  const detail = [tool, decision, path].filter(Boolean).join(' · ');
  return detail ? `${group} · ${kind} · ${detail}` : `${group} · ${kind}`;
}

function auditDetailRows(ev: AuditEvent): Array<{ label: string; value: string }> {
  const rows: Array<{ label: string; value: string }> = [];
  for (const [k, v] of Object.entries(ev.event ?? {})) {
    if (typeof v === 'string' && v.trim()) rows.push({ label: k, value: v });
    else if (typeof v === 'number' || typeof v === 'boolean') rows.push({ label: k, value: String(v) });
    else if (Array.isArray(v) && v.length > 0) rows.push({ label: k, value: v.map((x) => String(x)).join(' ') });
  }
  return rows;
}

const AUDIT_PAGE_SIZE = 100;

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
  const [page, setPage] = useState<number>(0);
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
    if (adminDenied) return;
    setVerifying(true);
    try {
      const res = await verifyAudit(true);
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

  const totalPages = Math.max(1, Math.ceil(filteredEvents.length / AUDIT_PAGE_SIZE));
  const safePage = Math.min(page, totalPages - 1);
  const pagedEvents = useMemo(
    () =>
      filteredEvents.slice(
        safePage * AUDIT_PAGE_SIZE,
        (safePage + 1) * AUDIT_PAGE_SIZE,
      ),
    [filteredEvents, safePage],
  );

  useEffect(() => {
    setPage(0);
  }, [kindFilter]);

  const matrixBuckets = useMemo<MatrixBucket[]>(() => {
    const counts = new Map<string, number>();
    for (const ev of auditEvents) {
      const group = classifyAuditGroup(String(ev.event?.kind ?? 'other'));
      counts.set(group, (counts.get(group) ?? 0) + 1);
    }
    return [
      { label: 'System', count: counts.get('System') ?? 0, tone: 'neutral' },
      { label: 'KB', count: counts.get('KB') ?? 0, tone: 'neutral' },
      { label: 'Coworkers', count: counts.get('Coworkers') ?? 0, tone: 'emerald' },
      { label: 'Vault', count: counts.get('Vault') ?? 0, tone: 'emerald' },
      { label: 'Code', count: counts.get('Code') ?? 0, tone: 'amber' },
      { label: 'Memory', count: counts.get('Memory') ?? 0, tone: 'neutral' },
      { label: 'Routines', count: counts.get('Routines') ?? 0, tone: 'neutral' },
      { label: 'Runs', count: counts.get('Runs') ?? 0, tone: 'emerald' },
      { label: 'Tools', count: counts.get('Tools') ?? 0, tone: 'emerald' },
      { label: 'Approvals', count: counts.get('Approvals') ?? 0, tone: 'amber' },
    ];
  }, [auditEvents]);

  const categorySegments = useMemo<AllocationSegment[]>(() => {
    const toneMap: Record<string, AllocationSegment['tone']> = {
      System: 'neutral',
      KB: 'cyan',
      Coworkers: 'emerald',
      Vault: 'cyan',
      Code: 'amber',
      Memory: 'neutral',
      Routines: 'neutral',
      Runs: 'emerald',
      Tools: 'emerald',
      Approvals: 'amber',
    };
    return matrixBuckets.map((b) => ({
      id: b.label.toLowerCase(),
      label: b.label,
      value: b.count,
      tone: toneMap[b.label] ?? 'neutral',
    }));
  }, [matrixBuckets]);

  const latestHash = auditEvents.length > 0 ? auditEvents[auditEvents.length - 1].hash : null;
  const error = localError ?? auditError;
  const adminDenied = Boolean(
    error && (error.includes('403') || error.toLowerCase().includes('admin required')),
  );
  const loading = refreshing || (!telemetryLoaded && auditEvents.length === 0 && !error);

  return (
    <div className="view-container" role="tabpanel" aria-label="Audit Trail View" data-testid="audit-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Tamper-Evident Audit Trail</h1>
          <p className="view-desc">
            Append-only HMAC/SHA-256 hash-chained log persisted in data directory with automatic credential redaction prior to hashing.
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
            disabled={verifying || adminDenied}
            title={adminDenied ? 'Administrator access required to verify the audit chain' : undefined}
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

      <div className="kpi-strip surface-card">
        <div className="kpi-cell">
          <span className="metric-label">Chain Verification</span>
          <div style={{ marginTop: 4 }}>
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

        <div className="kpi-cell">
          <span className="metric-label">Verified Events</span>
          <span className="metric-value tabular" data-testid="audit-record-count">
            {verification ? verification.checked_events : auditEvents.length}
          </span>
          <span className="metric-sub">Sequential ledger entries</span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">Latest Sequence</span>
          <span className="metric-value tabular">
            {auditEvents.length > 0 ? `#${auditEvents[auditEvents.length - 1].seq}` : '0'}
          </span>
          <span className="metric-sub">Monotonic append counter</span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">Head Hash</span>
          <span className="metric-value metric-value-hash font-mono tabular" data-testid="audit-latest-hash" title={latestHash ?? undefined}>
            {latestHash ? truncateHash(latestHash, 14) : '--'}
          </span>
          <span className="metric-sub">Tip of cryptographic chain</span>
        </div>
      </div>

      {auditEvents.length > 0 && (
        <div className="cockpit-overview-grid">
          <section className="mc-card surface-card">
            <div className="mc-card-header">
              <h2 className="mc-card-title">Ledger Category Density</h2>
              <span className="text-muted tabular" style={{ fontSize: 12 }}>
                {auditEvents.length} chained blocks
              </span>
            </div>
            <AuditActivityMatrix buckets={matrixBuckets} title="Audit event category density" />
          </section>

          <section className="mc-card surface-card">
            <div className="mc-card-header">
              <h2 className="mc-card-title">Event Composition</h2>
              <span className="text-muted tabular" style={{ fontSize: 12 }}>
                {verification?.ok ? 'HMAC chain intact' : 'Pending verification'}
              </span>
            </div>
            <SegmentedAllocationBar segments={categorySegments} />
          </section>
        </div>
      )}

      {error && (
        <div className="state-box surface-card" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={20} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            {adminDenied ? 'Administrator Access Required' : 'Audit Read Error'}
          </div>
          <p className="state-message">
            {adminDenied ? 'Administrator access is required to view or verify the audit trail.' : error}
          </p>
        </div>
      )}

      {verification && !verification.ok && (
        <div className="inline-card approval" role="alert">
          <AlertCircleIcon size={15} />
          <span>
            Audit verification alert: {verification.error ?? verification.status ?? 'verification failed'}.
          </span>
        </div>
      )}

      <section className="mc-card surface-card">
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
          <span className="text-muted tabular" style={{ fontSize: 12 }}>
            Showing {pagedEvents.length} of {filteredEvents.length} recent event(s)
          </span>
        </div>

        {loading ? (
          <div className="state-box surface-inset">
            <AuditIcon size={24} className="state-icon" />
            <div className="state-title">Loading Audit Ledger…</div>
          </div>
        ) : filteredEvents.length === 0 ? (
          <div className="state-box surface-inset" data-testid="audit-empty">
            <AuditIcon size={24} className="state-icon" />
            <div className="state-title">No Audit Events Recorded</div>
            <p className="state-message">
              No ledger entries match the current filter.
            </p>
            <button
              type="button"
              className="btn-secondary"
              data-testid="audit-reset-filters"
              onClick={() => setKindFilter('ALL')}
            >
              Reset filters
            </button>
          </div>
        ) : (
          <div className="table-responsive" data-testid="audit-records-table">
            <table className="data-table">
              <thead>
                <tr>
                  <th className="num">Seq</th>
                  <th>Kind</th>
                  <th>Timestamp</th>
                  <th>Hash</th>
                  <th>Payload (Redacted)</th>
                </tr>
              </thead>
              <tbody>
                {pagedEvents.map((ev) => {
                  const kind = String(ev.event?.kind ?? 'event');
                  return (
                    <tr
                      key={ev.seq}
                      onClick={() => setSelectedEvent(ev)}
                      style={{ cursor: 'pointer' }}
                      aria-selected={selectedEvent?.seq === ev.seq}
                      data-testid={`audit-row-${ev.seq}`}
                    >
                      <td className="font-mono num tabular" style={{ whiteSpace: 'nowrap' }}>#{ev.seq}</td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        <span className="badge">{kind}</span>
                      </td>
                      <td className="text-muted tabular" style={{ whiteSpace: 'nowrap' }}>{ev.ts}</td>
                      <td className="font-mono text-dim" style={{ whiteSpace: 'nowrap' }} title={ev.hash}>
                        {truncateHash(ev.hash, 14)}
                      </td>
                      <td className="text-muted" style={{ maxWidth: 420, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={kind}>
                        {summarizeAuditEvent(ev)}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {totalPages > 1 && (
              <div
                className="row"
                style={{ justifyContent: 'flex-end', gap: 8, marginTop: 10 }}
              >
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={safePage === 0}
                  onClick={() => setPage((p) => Math.max(0, p - 1))}
                >
                  Prev
                </button>
                <span className="text-muted tabular" style={{ fontSize: 12 }}>
                  Page {safePage + 1} / {totalPages}
                </span>
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={safePage >= totalPages - 1}
                  onClick={() => setPage((p) => Math.min(totalPages - 1, p + 1))}
                >
                  Next
                </button>
              </div>
            )}
          </div>
        )}

        {selectedEvent && (
          <div className="mc-card surface-inset" style={{ marginTop: 14 }}>
            <div className="mc-card-header">
              <div className="mc-card-title tabular">
                Audit Entry #{selectedEvent.seq}
              </div>
              <button
                type="button"
                className="icon-btn icon-btn-sm"
                onClick={() => setSelectedEvent(null)}
                aria-label="Close audit detail"
              >
                <CloseIcon size={15} />
              </button>
            </div>
            <div className="bot-desc font-mono" style={{ marginBottom: 8 }}>
              ts: {selectedEvent.ts} · prev_hash: {selectedEvent.prev_hash} · hash: {selectedEvent.hash}
            </div>
            <p className="state-message" style={{ marginBottom: 8 }}>{summarizeAuditEvent(selectedEvent)}</p>
            <pre className="code-block">
              {auditDetailRows(selectedEvent)
                .map((r) => `${r.label}: ${r.value}`)
                .join('\n')}
            </pre>
          </div>
        )}
      </section>
    </div>
  );
};
