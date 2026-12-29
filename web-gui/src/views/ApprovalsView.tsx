import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { CheckCircleIcon, RefreshIcon } from '../components/icons';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  PageFrame,
  SectionLabel,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
} from '../components/kit';
import type { ApprovalItem, AuditEvent } from '../types';
import './approvals.css';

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
      const decision = kind.endsWith('timeout')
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

function decisionTone(decision: string): 'ok' | 'bad' | 'warn' {
  if (decision === 'allowed') return 'ok';
  if (decision === 'denied' || decision === 'timed_out') return 'bad';
  return 'warn';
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
    <div className="apr-root" role="tabpanel" aria-label="Approvals Queue View">
      <PageFrame
        title="Approvals"
        subtitle="Consequential actions paused for explicit Allow or Deny confirmation, backed by the audit ledger."
        testId="approvals-view"
        actions={
          <Button
            variant="secondary"
            size="sm"
            icon={<RefreshIcon size={14} />}
            loading={refreshing}
            onClick={() => void refresh()}
            testId="approvals-refresh-btn"
          >
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </Button>
        }
      >
        <div className="apr-stack">
          {error && (
            <ErrorState
              title="Failed to query approvals"
              message={error}
              onRetry={() => void refresh()}
              retryLabel="Retry"
            />
          )}

          {actionError && (
            <div className="apr-alert" role="alert">
              <strong>Approval action failed:</strong> {actionError}
            </div>
          )}

          <section className="apr-group" aria-label="Pending approvals">
            <SectionLabel label="pending approvals" count={pendingApprovals.length} />

            {pendingApprovals.length === 0 ? (
              <EmptyState
                testId="approvals-empty"
                icon={<CheckCircleIcon size={20} />}
                title="No pending consequential approvals"
                description={
                  <>
                    When an agent requests <code className="apr-inline-code">write_file</code>,{' '}
                    <code className="apr-inline-code">run_sandbox</code>,{' '}
                    <code className="apr-inline-code">make_docx</code>,{' '}
                    <code className="apr-inline-code">make_pptx</code>, or{' '}
                    <code className="apr-inline-code">make_xlsx</code>, the checkpoint appears both
                    inline in Team Chat and in this queue.
                  </>
                }
              />
            ) : (
              <div className="apr-list">
                {pendingApprovals.map((apr) => (
                  <Card
                    key={apr.id}
                    className="apr-card"
                    testId={`queue-approval-${apr.id}`}
                    header={
                      <div className="apr-card-head">
                        <span className="apr-card-title">
                          <strong>{apr.tool}</strong>
                          <span className="apr-mono">· {apr.id}</span>
                        </span>
                        <Badge tone="warn">risk: {apr.risk}</Badge>
                      </div>
                    }
                    footer={
                      <div className="apr-btn-row">
                        <Button
                          variant="primary"
                          size="md"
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
                        </Button>
                        <Button
                          variant="secondary"
                          size="md"
                          disabled={submittingId === apr.id}
                          onClick={() => void handleDecision(apr.id, false)}
                        >
                          Deny
                        </Button>
                      </div>
                    }
                  >
                    <div className="apr-body">
                      <pre className="apr-code">
                        {approvalArgRows(apr.args ?? {})
                          .map((r) => `${r.label}: ${r.value}`)
                          .join('\n')}
                      </pre>
                      {confirmingAllowId === apr.id && (
                        <div
                          className="apr-confirm"
                          role="alert"
                          data-testid={`queue-allow-confirm-${apr.id}`}
                        >
                          <span>
                            <strong>High-risk action.</strong> Confirm allow for{' '}
                            {plainToolLabel(apr.tool)}?
                          </span>
                          <div className="apr-btn-row">
                            <Button
                              variant="primary"
                              size="md"
                              disabled={submittingId === apr.id}
                              onClick={() => void handleDecision(apr.id, true)}
                            >
                              Confirm allow
                            </Button>
                            <Button
                              variant="secondary"
                              size="md"
                              onClick={() => setConfirmingAllowId(null)}
                            >
                              Cancel
                            </Button>
                          </div>
                        </div>
                      )}
                    </div>
                  </Card>
                ))}
              </div>
            )}
          </section>

          <section className="apr-group" aria-label="Historical approval decisions">
            <SectionLabel label="historical decisions" count={history.length} />
            <Card padded={false}>
              {history.length === 0 ? (
                <p className="apr-empty-note">
                  No prior approval requests recorded in the audit ledger yet.
                </p>
              ) : (
                <Table>
                  <TableHead>
                    <TableRow>
                      <TableHeaderCell>Approval ID</TableHeaderCell>
                      <TableHeaderCell>Run ID</TableHeaderCell>
                      <TableHeaderCell>Tool</TableHeaderCell>
                      <TableHeaderCell>Risk</TableHeaderCell>
                      <TableHeaderCell>Decision</TableHeaderCell>
                      <TableHeaderCell>Timestamp</TableHeaderCell>
                    </TableRow>
                  </TableHead>
                  <TableBody>
                    {history.map((row) => (
                      <TableRow key={row.approvalId}>
                        <TableCell mono>{row.approvalId}</TableCell>
                        <TableCell mono className="apr-muted-cell">
                          {row.runId}
                        </TableCell>
                        <TableCell mono>{row.tool}</TableCell>
                        <TableCell>{row.risk || '--'}</TableCell>
                        <TableCell>
                          <Badge tone={decisionTone(row.decision)}>
                            {row.decision.toUpperCase()}
                          </Badge>
                        </TableCell>
                        <TableCell className="apr-muted-cell apr-tabular">{row.ts}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </Card>
          </section>
        </div>
      </PageFrame>
    </div>
  );
};
