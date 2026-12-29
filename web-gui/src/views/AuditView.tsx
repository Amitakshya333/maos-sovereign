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
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  IconButton,
  PageFrame,
  Select,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
} from '../components/kit';
import type { AuditEvent, AuditVerifyResult } from '../types';
import './system.css';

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
    <PageFrame
      title="Tamper-Evident Audit Trail"
      subtitle="Append-only HMAC/SHA-256 hash-chained log persisted in data directory with automatic credential redaction prior to hashing."
      testId="audit-view"
      actions={
        <>
          <Button
            type="button"
            variant="secondary"
            size="sm"
            onClick={handleExport}
            disabled={auditEvents.length === 0}
            testId="btn-export-audit"
          >
            Export JSON
          </Button>
          <Button
            type="button"
            variant="primary"
            size="sm"
            loading={verifying}
            onClick={() => void handleVerify()}
            disabled={adminDenied}
            title={adminDenied ? 'Administrator access required to verify the audit chain' : undefined}
            testId="btn-verify-audit"
          >
            {verifying ? 'Verifying…' : 'Verify Chain'}
          </Button>
          <IconButton
            label="Refresh audit trail"
            size="sm"
            onClick={() => void loadAudit()}
            disabled={refreshing}
          >
            <RefreshIcon size={14} />
          </IconButton>
        </>
      }
    >
      <div className="sys-kpi-strip" aria-label="Audit chain summary">
        <div className="sys-kpi">
          <span className="sys-kpi-label">Chain Verification</span>
          {verification ? (
            <Badge
              tone={verification.ok ? 'ok' : 'bad'}
              dot
              testId="audit-verification-badge"
            >
              {verification.ok ? 'VERIFIED' : (verification.status ?? 'FAILED').toUpperCase()}
            </Badge>
          ) : (
            <Badge tone="muted">UNVERIFIED</Badge>
          )}
          <span className="sys-kpi-sub">
            {verification?.error ? verification.error : 'External HMAC key check'}
          </span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Verified Events</span>
          <span className="sys-kpi-value" data-testid="audit-record-count">
            {verification ? verification.checked_events : auditEvents.length}
          </span>
          <span className="sys-kpi-sub">Sequential ledger entries</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Latest Sequence</span>
          <span className="sys-kpi-value">
            {auditEvents.length > 0 ? `#${auditEvents[auditEvents.length - 1].seq}` : '0'}
          </span>
          <span className="sys-kpi-sub">Monotonic append counter</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Head Hash</span>
          <span className="sys-kpi-value" data-testid="audit-latest-hash" title={latestHash ?? undefined}>
            {latestHash ? truncateHash(latestHash, 14) : '--'}
          </span>
          <span className="sys-kpi-sub">Tip of cryptographic chain</span>
        </div>
      </div>

      {auditEvents.length > 0 && (
        <div className="sys-overview-grid">
          <Card
            header={
              <>
                <span className="sys-card-title">Ledger Category Density</span>
                <span className="sys-note">{auditEvents.length} chained blocks</span>
              </>
            }
          >
            <AuditActivityMatrix buckets={matrixBuckets} title="Audit event category density" />
          </Card>
          <Card
            header={
              <>
                <span className="sys-card-title">Event Composition</span>
                <span className="sys-note">
                  {verification?.ok ? 'HMAC chain intact' : 'Pending verification'}
                </span>
              </>
            }
          >
            <SegmentedAllocationBar segments={categorySegments} />
          </Card>
        </div>
      )}

      {error && (
        <ErrorState
          title={adminDenied ? 'Administrator Access Required' : 'Audit Read Error'}
          message={
            adminDenied
              ? 'Administrator access is required to view or verify the audit trail.'
              : error
          }
          onRetry={() => void loadAudit()}
        />
      )}

      {verification && !verification.ok && (
        <div className="sys-alert sys-alert--error" role="alert">
          <AlertCircleIcon size={15} />
          <span>
            Audit verification alert: {verification.error ?? verification.status ?? 'verification failed'}.
          </span>
        </div>
      )}

      <Card
        padded={false}
        header={
          <>
            <span className="row" style={{ flexWrap: 'nowrap', gap: 'var(--space-8)' }}>
              <label htmlFor="audit-kind-filter" className="sys-note" style={{ whiteSpace: 'nowrap', flexShrink: 0 }}>
                Event Kind:
              </label>
              <Select
                id="audit-kind-filter"
                mono
                value={kindFilter}
                onChange={(e) => setKindFilter(e.target.value)}
                testId="audit-category-select"
                aria-label="Event Kind"
              >
                {kinds.map((k) => (
                  <option key={k} value={k}>
                    {k}
                  </option>
                ))}
              </Select>
            </span>
            <span className="sys-note">
              Showing {pagedEvents.length} of {filteredEvents.length} recent event(s)
            </span>
          </>
        }
      >
        {loading ? (
          <div style={{ padding: 'var(--space-16)' }}>
            <Skeleton variant="rows" rows={5} />
            <p className="sys-note">Loading Audit Ledger…</p>
          </div>
        ) : filteredEvents.length === 0 ? (
          <EmptyState
            testId="audit-empty"
            icon={<AuditIcon size={24} />}
            title="No Audit Events Recorded"
            description="No ledger entries match the current filter."
            action={
              <Button
                type="button"
                variant="secondary"
                size="sm"
                testId="audit-reset-filters"
                onClick={() => setKindFilter('ALL')}
              >
                Reset filters
              </Button>
            }
          />
        ) : (
          <>
            <Table testId="audit-records-table">
              <TableHead>
                <TableRow>
                  <TableHeaderCell numeric>Seq</TableHeaderCell>
                  <TableHeaderCell>Kind</TableHeaderCell>
                  <TableHeaderCell>Timestamp</TableHeaderCell>
                  <TableHeaderCell>Hash</TableHeaderCell>
                  <TableHeaderCell>Payload (Redacted)</TableHeaderCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {pagedEvents.map((ev) => {
                  const kind = String(ev.event?.kind ?? 'event');
                  return (
                    <TableRow
                      key={ev.seq}
                      interactive
                      selected={selectedEvent?.seq === ev.seq}
                      onClick={() => setSelectedEvent(ev)}
                      aria-selected={selectedEvent?.seq === ev.seq}
                      data-testid={`audit-row-${ev.seq}`}
                    >
                      <TableCell mono numeric>#{ev.seq}</TableCell>
                      <TableCell mono>
                        <Badge tone="muted">{kind}</Badge>
                      </TableCell>
                      <TableCell mono>{ev.ts}</TableCell>
                      <TableCell mono title={ev.hash}>
                        {truncateHash(ev.hash, 14)}
                      </TableCell>
                      <TableCell className="sys-cell-truncate" title={kind}>
                        {summarizeAuditEvent(ev)}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
            {totalPages > 1 && (
              <div
                className="row"
                style={{ justifyContent: 'flex-end', gap: 8, margin: 'var(--space-12) var(--space-16)' }}
              >
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  disabled={safePage === 0}
                  onClick={() => setPage((p) => Math.max(0, p - 1))}
                >
                  Prev
                </Button>
                <span className="sys-note">
                  Page {safePage + 1} / {totalPages}
                </span>
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  disabled={safePage >= totalPages - 1}
                  onClick={() => setPage((p) => Math.min(totalPages - 1, p + 1))}
                >
                  Next
                </Button>
              </div>
            )}
          </>
        )}

        {selectedEvent && (
          <div style={{ padding: '0 var(--space-16) var(--space-16)' }}>
            <Card
              padded={false}
              header={
                <>
                  <span className="sys-card-title">Audit Entry #{selectedEvent.seq}</span>
                  <IconButton
                    label="Close audit detail"
                    size="sm"
                    onClick={() => setSelectedEvent(null)}
                  >
                    <CloseIcon size={15} />
                  </IconButton>
                </>
              }
            >
              <div style={{ padding: 'var(--space-16)' }}>
                <div className="sys-desc" style={{ marginBottom: 8, fontFamily: 'var(--font-mono)' }}>
                  ts: {selectedEvent.ts} · prev_hash: {selectedEvent.prev_hash} · hash: {selectedEvent.hash}
                </div>
                <p className="sys-desc" style={{ marginBottom: 8 }}>{summarizeAuditEvent(selectedEvent)}</p>
                <pre className="code-block">
                  {auditDetailRows(selectedEvent)
                    .map((r) => `${r.label}: ${r.value}`)
                    .join('\n')}
                </pre>
              </div>
            </Card>
          </div>
        )}
      </Card>
    </PageFrame>
  );
};
