import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { fetchApprovals, fetchAudit, submitApproval } from '../api/client';
import { useSession } from '../api/sessionStore';
import { AlertCircleIcon, ApprovalsIcon, CheckCircleIcon, RefreshIcon } from '../components/icons';
import type { ApprovalItem, AuditEvent } from '../types';

interface ApprovalHistoryRow {
  approvalId: string;
  runId: string;
  tool: string;
  risk: string;
  decision: string;
  ts: string;
}

function buildApprovalHistory(events: AuditEvent[]): ApprovalHistoryRow[] {
  const byId = new Map<string, ApprovalHistoryRow>();

  for (const entry of events) {
    const ev = entry.event;
    const kind = String(ev.kind ?? '');
    const id = typeof ev.approval_id === 'string' ? ev.approval_id : '';
    if (!id) continue;

    if (kind === 'agent_approval_requested') {
      byId.set(id, {
        approvalId: id,
        runId: String(ev.run_id ?? ''),
        tool: String(ev.tool ?? ''),
        risk: String(ev.risk ?? ''),
        decision: 'pending_or_aborted',
        ts: entry.ts,
      });
    } else if (kind === 'agent_approval_resolved' || kind === 'agent_approval_timeout') {
      const existing = byId.get(id);
      const decision =
        kind === 'agent_approval_timeout'
          ? 'timed_out'
          : String(ev.decision ?? 'resolved');
      byId.set(id, {
        approvalId: id,
        runId: String(ev.run_id ?? existing?.runId ?? ''),
        tool: String(ev.tool ?? existing?.tool ?? ''),
        risk: existing?.risk ?? '',
        decision,
        ts: entry.ts,
      });
    }
  }

  return Array.from(byId.values()).reverse();
}

export const ApprovalsView: React.FC = () => {
  const { pendingApprovals: sharedPending, refreshCore, markAuthRequired } = useSession();

  const [pending, setPending] = useState<ApprovalItem[]>(sharedPending);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);
  const [loading, setLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [submittingId, setSubmittingId] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [pend, evs] = await Promise.all([fetchApprovals(), fetchAudit(0)]);
      setPending(pend);
      setAuditEvents(evs);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired();
      setError(msg);
    } finally {
      setLoading(false);
    }
  }, [markAuthRequired]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    setPending(sharedPending);
  }, [sharedPending]);

  const history = useMemo(() => buildApprovalHistory(auditEvents), [auditEvents]);

  const handleDecision = async (id: string, allow: boolean) => {
    setSubmittingId(id);
    setActionError(null);
    try {
      await submitApproval(id, allow);
      await Promise.all([refresh(), refreshCore()]);
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmittingId(null);
    }
  };

  return (
    <div className="view-container" role="tabpanel" aria-label="Approvals Queue View" data-testid="approvals-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Operator Approval Queue</h1>
          <p className="view-desc">
            Live queue of consequential tool executions paused awaiting explicit human Allow / Deny (GET /api/approvals, POST /api/approvals/&#123;id&#125;) plus historical decisions from /api/audit.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void refresh()}
          disabled={loading}
          data-testid="approvals-refresh-btn"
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
            Failed to Query Approvals
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      {actionError && (
        <div className="inline-card approval" role="alert">
          <strong>Approval action failed:</strong> {actionError}
        </div>
      )}

      {/* Active Pending Queue */}
      <section className="mc-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title">Pending Approvals ({pending.length})</h2>
        </div>

        {pending.length === 0 ? (
          <div className="state-box" data-testid="approvals-empty">
            <CheckCircleIcon size={24} className="state-icon" />
            <div className="state-title">No Pending Consequential Approvals</div>
            <p className="state-message">
              When an agent requests `write_file`, `run_sandbox`, `make_docx`, `make_pptx`, or `make_xlsx`, the pending checkpoint appears both inline in Chat and in this queue.
            </p>
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            {pending.map((apr) => (
              <div key={apr.id} className="inline-card approval" data-testid={`queue-approval-${apr.id}`}>
                <div className="hit-head">
                  <span>
                    <strong>{apr.tool}</strong> · <span className="font-mono">{apr.id}</span>
                  </span>
                  <span className="status-tag status-pending">risk: {apr.risk}</span>
                </div>
                <pre className="code-block">{JSON.stringify(apr.args, null, 2)}</pre>
                <div className="btn-row">
                  <button
                    type="button"
                    className="btn-allow"
                    disabled={submittingId === apr.id}
                    onClick={() => void handleDecision(apr.id, true)}
                  >
                    Allow
                  </button>
                  <button
                    type="button"
                    className="btn-deny"
                    disabled={submittingId === apr.id}
                    onClick={() => void handleDecision(apr.id, false)}
                  >
                    Deny
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Audit History of Approvals */}
      <section className="mc-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <ApprovalsIcon size={15} />
            Historical Approval Decisions ({history.length})
          </h2>
        </div>

        {history.length === 0 ? (
          <div className="text-muted" style={{ fontSize: 12 }}>
            No prior approval requests recorded in the audit ledger yet.
          </div>
        ) : (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Approval ID</th>
                  <th>Run ID</th>
                  <th>Tool</th>
                  <th>Risk</th>
                  <th>Decision</th>
                  <th>Timestamp</th>
                </tr>
              </thead>
              <tbody>
                {history.map((row) => (
                  <tr key={row.approvalId}>
                    <td className="font-mono">{row.approvalId}</td>
                    <td className="font-mono text-muted">{row.runId}</td>
                    <td className="font-mono">{row.tool}</td>
                    <td>{row.risk || '--'}</td>
                    <td>
                      <span
                        className={`status-tag ${
                          row.decision === 'allowed'
                            ? 'status-done'
                            : row.decision === 'denied' || row.decision === 'timed_out'
                              ? 'status-failed'
                              : 'status-pending'
                        }`}
                      >
                        {row.decision.toUpperCase()}
                      </span>
                    </td>
                    <td className="font-mono text-muted">{row.ts}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
};
