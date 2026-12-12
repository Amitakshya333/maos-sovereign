import React, { useCallback, useEffect, useMemo, useState } from 'react';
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

const PLAIN_TOOL_LABELS: Record<string, string> = {
  write_file: 'Write a file',
  run_sandbox: 'Run a command',
  code_run: 'Run code',
  code_edit: 'Edit code',
  read_document: 'Read a document',
  make_docx: 'Create a document',
  make_pptx: 'Create a presentation',
  make_xlsx: 'Create a spreadsheet',
};

function plainToolLabel(tool: string): string {
  const known = PLAIN_TOOL_LABELS[tool];
  if (known) return known;
  const spaced = tool.replace(/_/g, ' ').trim();
  return spaced ? spaced.charAt(0).toUpperCase() + spaced.slice(1) : tool;
}

function approvalArgRows(args: Record<string, unknown>): Array<{ label: string; value: string }> {
  const rows: Array<{ label: string; value: string }> = [];
  const push = (label: string, value: unknown) => {
    if (typeof value === 'string' && value.trim()) rows.push({ label, value });
    else if (typeof value === 'number' || typeof value === 'boolean') {
      rows.push({ label, value: String(value) });
    } else if (Array.isArray(value) && value.length > 0) {
      rows.push({ label, value: value.map((v) => String(v)).join(' ') });
    } else if (value && typeof value === 'object') {
      for (const [sub, subVal] of Object.entries(value as Record<string, unknown>)) {
        push(`${label}.${sub}`, subVal);
      }
    }
  };
  for (const [key, value] of Object.entries(args ?? {})) push(key, value);
  return rows;
}


function buildApprovalHistory(
  events: AuditEvent[],
  pendingItems: ApprovalItem[],
): ApprovalHistoryRow[] {
  const byId = new Map<string, ApprovalHistoryRow>();
  const cancelledRuns = new Set<string>();
  const pendingIds = new Set(pendingItems.map((p) => p.id));

  for (const entry of events) {
    if (entry.event?.kind === 'agent_run_cancelled' && typeof entry.event.run_id === 'string') {
      cancelledRuns.add(entry.event.run_id);
    }
  }

  for (const entry of events) {
    const ev = entry.event;
    const kind = String(ev.kind ?? '');
    const id = typeof ev.approval_id === 'string' ? ev.approval_id : '';
    if (!id) continue;

    const isRequested =
      kind === 'agent_approval_requested' ||
      kind === 'ring_approval_requested' ||
      kind === 'code_tool_call';
    const isResolved =
      kind === 'agent_approval_resolved' ||
      kind === 'ring_approval_resolved' ||
      kind === 'agent_approval_timeout' ||
      kind === 'ring_approval_timeout' ||
      kind === 'code_tool' ||
      kind === 'code_approval_resolved';
    if (!isRequested && !isResolved) continue;
    if (isRequested) {
      const runId = String(ev.run_id ?? '');
      const status = pendingIds.has(id)
        ? 'pending'
        : cancelledRuns.has(runId)
          ? 'cancelled'
          : 'aborted';
      byId.set(id, {
        approvalId: id,
        runId,
        tool: String(ev.tool ?? ''),
        risk: String(ev.risk ?? ''),
        decision: status,
        ts: entry.ts,
      });
    } else if (isResolved) {
      const existing = byId.get(id);
      const decision =
        kind.endsWith('timeout')
          ? 'timed_out'
          : String(ev.decision ?? ev.outcome ?? 'resolved');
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
  const {
    pendingApprovals,
    approvalsError,
    auditEvents,
    auditError,
    decideApproval,
    refreshApprovals,
    refreshAudit,
  } = useSession();

  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [submittingId, setSubmittingId] = useState<string | null>(null);
  const [confirmingAllowId, setConfirmingAllowId] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setRefreshing(true);
    setLocalError(null);
    try {
      await Promise.all([refreshApprovals(), refreshAudit()]);
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  }, [refreshApprovals, refreshAudit]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const history = useMemo(
    () => buildApprovalHistory(auditEvents, pendingApprovals),
    [auditEvents, pendingApprovals],
  );

  const handleDecision = async (id: string, allow: boolean) => {
    setConfirmingAllowId(null);
    setSubmittingId(id);
    setActionError(null);
    try {
      await decideApproval(id, allow);
      await refresh();
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmittingId(null);
    }
  };

  const error = localError ?? approvalsError ?? auditError;

  return (
    <div className="view-container" role="tabpanel" aria-label="Approvals Queue View" data-testid="approvals-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Operator Approval Queue</h1>
          <p className="view-desc">
            Live queue of consequential tool executions paused for explicit human Allow or Deny confirmation, backed by historical audit decisions.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void refresh()}
          disabled={refreshing}
          data-testid="approvals-refresh-btn"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </span>
        </button>
      </div>

      {error && (
        <div className="state-box surface-card" style={{ borderColor: 'var(--status-red)' }}>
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

      <section className="mc-card surface-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title tabular">Pending Approvals ({pendingApprovals.length})</h2>
        </div>

        {pendingApprovals.length === 0 ? (
          <div className="state-box surface-inset" data-testid="approvals-empty">
            <CheckCircleIcon size={22} className="state-icon" />
            <div className="state-title">No Pending Consequential Approvals</div>
            <p className="state-message">
              When an agent requests <code className="inline-code">write_file</code>,{' '}
              <code className="inline-code">run_sandbox</code>,{' '}
              <code className="inline-code">make_docx</code>,{' '}
              <code className="inline-code">make_pptx</code>, or{' '}
              <code className="inline-code">make_xlsx</code>, the pending checkpoint appears both inline in Team Chat and in this queue.
            </p>
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            {pendingApprovals.map((apr) => (
              <div key={apr.id} className="inline-card approval" data-testid={`queue-approval-${apr.id}`}>
                <div className="hit-head">
                  <span>
                    <strong>{apr.tool}</strong> · <span className="font-mono">{apr.id}</span>
                  </span>
                  <span className="status-tag status-pending">risk: {apr.risk}</span>
                </div>
                <pre className="code-block">
                  {approvalArgRows(apr.args ?? {})
                    .map((r) => `${r.label}: ${r.value}`)
                    .join('\n')}
                </pre>
                {confirmingAllowId === apr.id && (
                  <div className="inline-card approval" role="alert" data-testid={`queue-allow-confirm-${apr.id}`}>
                    <strong>High-risk action.</strong> Confirm allow for {plainToolLabel(apr.tool)}?
                    <div className="btn-row">
                      <button
                        type="button"
                        className="btn-allow"
                        disabled={submittingId === apr.id}
                        onClick={() => void handleDecision(apr.id, true)}
                      >
                        Confirm allow
                      </button>
                      <button
                        type="button"
                        className="btn-deny"
                        onClick={() => setConfirmingAllowId(null)}
                      >
                        Cancel
                      </button>
                    </div>
                  </div>
                )}
                <div className="btn-row">
                  <button
                    type="button"
                    className="btn-allow"
                    disabled={submittingId === apr.id}
                    onClick={() => {
                      if (apr.risk.toLowerCase().includes('high')) {
                        setConfirmingAllowId(apr.id);
                      } else {
                        void handleDecision(apr.id, true);
                      }
                    }}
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

      <section className="mc-card surface-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title tabular" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <ApprovalsIcon size={15} />
            Historical Approval Decisions ({history.length})
          </h2>
        </div>

        {history.length === 0 ? (
          <div className="text-muted" style={{ fontSize: 13 }}>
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
                    <td className="text-muted tabular">{row.ts}</td>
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
