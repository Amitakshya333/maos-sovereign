import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useSession } from '../api/sessionStore';
import {
  AuditActivityMatrix,
  SegmentedAllocationBar,
  VramChromeGauge,
  type AllocationSegment,
  type MatrixBucket,
} from '../components/TelemetryCharts';
import { AlertCircleIcon, CockpitIcon, RefreshIcon } from '../components/icons';
import type { AuditEvent, LiveSessionRun } from '../types';

interface ReconstructedStep {
  seq: number;
  ts: string;
  kind: string;
  label: string;
  detail: string;
  statusClass: 'status-done' | 'status-pending' | 'status-failed' | 'status-active';
}

interface ReconstructedRun {
  runId: string;
  bot: string;
  role: string;
  prompt: string;
  status: 'running' | 'waiting_approval' | 'completed' | 'failed' | 'cancelled';
  startedAt: string;
  finishedAt?: string;
  modelUsed?: string;
  error?: string;
  artifactIds: string[];
  steps: ReconstructedStep[];
  liveAbortable: boolean;
}

function formatRunsFromAudit(auditEvents: AuditEvent[]): ReconstructedRun[] {
  const map = new Map<string, ReconstructedRun>();

  for (const entry of auditEvents) {
    const ev = entry.event;
    const runId = typeof ev.run_id === 'string' ? ev.run_id : '';
    if (!runId) continue;

    let run = map.get(runId);
    if (!run) {
      run = {
        runId,
        bot: typeof ev.bot === 'string' ? ev.bot : 'unknown',
        role: typeof ev.role === 'string' ? ev.role : '',
        prompt: typeof ev.prompt === 'string' ? ev.prompt : '',
        status: 'running',
        startedAt: entry.ts,
        artifactIds: [],
        steps: [],
        liveAbortable: false,
      };
      map.set(runId, run);
    }

    const kind = String(ev.kind ?? 'event');
    if (kind === 'agent_run_started') {
      run.bot = typeof ev.bot === 'string' ? ev.bot : run.bot;
      run.role = typeof ev.role === 'string' ? ev.role : run.role;
      run.prompt = typeof ev.prompt === 'string' ? ev.prompt : run.prompt;
      run.startedAt = entry.ts;
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Run started (${run.bot})`,
        detail: run.prompt || 'Prompt recorded',
        statusClass: 'status-active',
      });
    } else if (kind === 'agent_tool_call') {
      const tool = String(ev.tool ?? 'tool');
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Tool call: ${tool}`,
        detail: JSON.stringify(ev.args ?? {}),
        statusClass: 'status-active',
      });
    } else if (kind === 'agent_approval_requested') {
      const tool = String(ev.tool ?? 'tool');
      const risk = String(ev.risk ?? 'medium');
      run.status = 'waiting_approval';
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Approval requested: ${tool} (${risk})`,
        detail: `id=${String(ev.approval_id ?? '')}`,
        statusClass: 'status-pending',
      });
    } else if (kind === 'agent_approval_resolved' || kind === 'agent_approval_timeout') {
      const tool = String(ev.tool ?? 'tool');
      const decision = String(ev.decision ?? 'denied');
      run.status = decision === 'allowed' ? 'running' : 'failed';
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Approval ${decision}: ${tool}`,
        detail: `id=${String(ev.approval_id ?? '')}`,
        statusClass: decision === 'allowed' ? 'status-done' : 'status-failed',
      });
    } else if (kind === 'agent_tool_result') {
      const tool = String(ev.tool ?? 'tool');
      const ok = Boolean(ev.ok);
      const arts = Array.isArray(ev.artifact_ids) ? ev.artifact_ids.map(String) : [];
      for (const id of arts) {
        if (!run.artifactIds.includes(id)) run.artifactIds.push(id);
      }
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Tool result: ${tool} (${ok ? 'ok' : 'failed'})`,
        detail: ev.error ? String(ev.error) : arts.length > 0 ? `artifacts: ${arts.join(', ')}` : 'ok',
        statusClass: ok ? 'status-done' : 'status-failed',
      });
    } else if (kind === 'agent_run_finished') {
      run.status = 'completed';
      run.finishedAt = entry.ts;
      run.modelUsed = typeof ev.model_used === 'string' ? ev.model_used : undefined;
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Completed (${run.modelUsed ?? 'model'})`,
        detail: `steps=${String(ev.steps ?? '')}`,
        statusClass: 'status-done',
      });
    } else if (kind === 'agent_safety_refusal') {
      run.status = 'completed';
      run.finishedAt = entry.ts;
      run.modelUsed = 'policy_guard';
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: 'Safety refusal enforced',
        detail: String(ev.reason ?? 'policy_guard'),
        statusClass: 'status-pending',
      });
    } else if (kind === 'agent_run_failed') {
      run.status = 'failed';
      run.finishedAt = entry.ts;
      run.error = typeof ev.error === 'string' ? ev.error : String(ev.code ?? 'failed');
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: `Run failed (${String(ev.code ?? 'error')})`,
        detail: run.error,
        statusClass: 'status-failed',
      });
    } else if (kind === 'agent_run_cancelled') {
      run.status = 'cancelled';
      run.finishedAt = entry.ts;
      run.steps.push({
        seq: entry.seq,
        ts: entry.ts,
        kind,
        label: 'Run cancelled',
        detail: 'SSE disconnected or operator cancelled',
        statusClass: 'status-pending',
      });
    }
  }

  return Array.from(map.values()).reverse();
}

function liveRunToReconstructed(lr: LiveSessionRun, canAbort: boolean): ReconstructedRun {
  const steps: ReconstructedStep[] = [];
  let seq = 1;
  for (const tc of lr.toolCalls) {
    steps.push({
      seq: seq++,
      ts: lr.startedAt,
      kind: 'sse_tool_call',
      label: `Tool call: ${tc.name}`,
      detail: JSON.stringify(tc.arguments),
      statusClass: 'status-active',
    });
  }
  for (const apr of lr.approvals) {
    const decision = apr.decision ?? 'pending';
    steps.push({
      seq: seq++,
      ts: lr.startedAt,
      kind: 'sse_approval',
      label: `Approval (${decision}): ${apr.tool}`,
      detail: `id=${apr.id} risk=${apr.risk}`,
      statusClass:
        decision === 'allowed'
          ? 'status-done'
          : decision === 'denied'
            ? 'status-failed'
            : 'status-pending',
    });
  }
  for (const art of lr.artifacts) {
    steps.push({
      seq: seq++,
      ts: lr.finishedAt ?? lr.startedAt,
      kind: 'sse_artifact',
      label: `Artifact (${art.kind}): ${art.id}`,
      detail: art.path,
      statusClass: 'status-done',
    });
  }
  if (lr.status === 'failed' && lr.error) {
    steps.push({
      seq: seq++,
      ts: lr.finishedAt ?? lr.startedAt,
      kind: 'sse_error',
      label: 'Run failed',
      detail: lr.error,
      statusClass: 'status-failed',
    });
  }

  return {
    runId: lr.id,
    bot: lr.botId,
    role: 'sse',
    prompt: lr.prompt,
    status: lr.status,
    startedAt: lr.startedAt,
    finishedAt: lr.finishedAt,
    modelUsed: lr.modelUsed,
    error: lr.error,
    artifactIds: lr.artifacts.map((a) => a.id),
    steps,
    liveAbortable:
      canAbort && (lr.status === 'running' || lr.status === 'waiting_approval'),
  };
}

export const CockpitView: React.FC = () => {
  const {
    auditEvents,
    auditError,
    telemetryLoaded,
    runs: liveRuns,
    status,
    pendingApprovals,
    chatSending,
    stopChatRun,
    refreshAudit,
  } = useSession();

  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [selectedRunId, setSelectedRunId] = useState<string>('');

  const loadRuns = useCallback(async () => {
    setRefreshing(true);
    setLocalError(null);
    try {
      await refreshAudit();
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  }, [refreshAudit]);

  useEffect(() => {
    void loadRuns();
  }, [loadRuns]);

  const combinedRuns = useMemo<ReconstructedRun[]>(() => {
    const audited = formatRunsFromAudit(auditEvents);
    const matchedAuditIndices = new Set<number>();
    const unmatchedLive: ReconstructedRun[] = [];

    for (const lr of liveRuns) {
      let matchIdx = -1;
      if (typeof lr.auditSeq === 'number' && lr.auditSeq > 0) {
        matchIdx = audited.findIndex(
          (ar, idx) =>
            !matchedAuditIndices.has(idx) &&
            ar.steps.some((s) => s.seq === lr.auditSeq),
        );
      }
      if (matchIdx === -1) {
        const lrMs = Date.parse(lr.startedAt);
        matchIdx = audited.findIndex((ar, idx) => {
          if (matchedAuditIndices.has(idx)) return false;
          if (ar.bot !== lr.botId || ar.prompt !== lr.prompt) return false;
          const arMs = Date.parse(ar.startedAt);
          if (Number.isNaN(lrMs) || Number.isNaN(arMs)) return true;
          return Math.abs(arMs - lrMs) < 30_000;
        });
      }

      if (matchIdx !== -1) {
        matchedAuditIndices.add(matchIdx);
        if (
          chatSending &&
          (lr.status === 'running' || lr.status === 'waiting_approval') &&
          (audited[matchIdx].status === 'running' ||
            audited[matchIdx].status === 'waiting_approval')
        ) {
          audited[matchIdx] = { ...audited[matchIdx], liveAbortable: true };
        }
      } else {
        unmatchedLive.push(liveRunToReconstructed(lr, chatSending));
      }
    }

    return [...unmatchedLive, ...audited].sort((a, b) =>
      b.startedAt.localeCompare(a.startedAt),
    );
  }, [auditEvents, liveRuns, chatSending]);

  useEffect(() => {
    if (combinedRuns.length > 0 && !combinedRuns.some((r) => r.runId === selectedRunId)) {
      setSelectedRunId(combinedRuns[0].runId);
    }
  }, [combinedRuns, selectedRunId]);

  const activeRun = combinedRuns.find((r) => r.runId === selectedRunId) ?? combinedRuns[0] ?? null;
  const error = localError ?? auditError;
  const loading = refreshing || (!telemetryLoaded && auditEvents.length === 0);

  const matrixBuckets = useMemo<MatrixBucket[]>(() => {
    let starts = 0;
    let tools = 0;
    let approvals = 0;
    let finished = 0;
    let errors = 0;
    for (const ev of auditEvents) {
      const k = String(ev.event?.kind ?? '');
      if (k === 'agent_run_started') starts++;
      else if (k === 'agent_tool_call' || k === 'agent_tool_result') tools++;
      else if (k.startsWith('agent_approval_')) approvals++;
      else if (k === 'agent_run_finished') finished++;
      else if (k === 'agent_run_failed' || k === 'agent_run_cancelled') errors++;
    }
    return [
      { label: 'Starts', count: starts, tone: 'chrome' },
      { label: 'Tools', count: tools, tone: 'chrome' },
      { label: 'Gates', count: approvals, tone: 'amber' },
      { label: 'Done', count: finished, tone: 'emerald' },
      { label: 'Alerts', count: errors, tone: 'crimson' },
    ];
  }, [auditEvents]);

  const outcomeSegments = useMemo<AllocationSegment[]>(() => {
    let completed = 0;
    let running = 0;
    let waiting = 0;
    let failed = 0;
    for (const r of combinedRuns) {
      if (r.status === 'completed') completed++;
      else if (r.status === 'running') running++;
      else if (r.status === 'waiting_approval') waiting++;
      else failed++;
    }
    return [
      { id: 'completed', label: 'Completed', value: completed, tone: 'emerald' },
      { id: 'running', label: 'Active', value: running, tone: 'chrome' },
      { id: 'waiting', label: 'Approval Hold', value: waiting, tone: 'amber' },
      { id: 'failed', label: 'Stopped / Failed', value: failed, tone: 'muted' },
    ];
  }, [combinedRuns]);

  const badgeClass = (st: ReconstructedRun['status']) => {
    if (st === 'completed') return 'status-done';
    if (st === 'failed') return 'status-failed';
    if (st === 'waiting_approval' || st === 'cancelled') return 'status-pending';
    return 'status-active';
  };

  return (
    <div className="view-container" role="tabpanel" aria-label="Agent Cockpit View" data-testid="cockpit-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Agent Cockpit</h1>
          <p className="view-desc">
            Authoritative operational timeline reconstructed from local audit ledger events and live SSE sessions.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void loadRuns()}
          disabled={refreshing}
          data-testid="cockpit-refresh-btn"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </span>
        </button>
      </div>

      {/* Unified Divided KPI Strip */}
      <div className="kpi-strip kpi-strip-wide-first glass-panel">
        <div className="kpi-cell">
          <span className="metric-label">Resident Model</span>
          <span
            className="metric-value metric-value-text tabular"
            title={status?.model_resident ?? 'Idle'}
          >
            {status?.model_resident ?? 'Idle'}
          </span>
          <span className="metric-sub">
            {status?.model_role ? `Active role: ${status.model_role}` : 'No model loaded in VRAM'}
          </span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">GPU Queue Depth</span>
          <span className="metric-value tabular">{status ? status.gpu_queue_depth : '--'}</span>
          <span className="metric-sub">Single-worker GPU slot</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Pending Approvals</span>
          <span className="metric-value tabular">{pendingApprovals.length}</span>
          <span className="metric-sub">Paused consequential actions</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Recorded Runs</span>
          <span className="metric-value tabular">{combinedRuns.length}</span>
          <span className="metric-sub">Verified audit + browser runs</span>
        </div>
      </div>

      {/* Real-Data Telemetry Overview Pair */}
      <div className="cockpit-overview-grid">
        <section className="mc-card chrome-anchor-card">
          <div className="mc-card-header">
            <h2 className="mc-card-title">Ledger Activity Matrix</h2>
            <span className="text-muted tabular" style={{ fontSize: 12 }}>
              {auditEvents.length} recorded events
            </span>
          </div>
          <AuditActivityMatrix buckets={matrixBuckets} title="Audit event activity matrix" />
        </section>

        <section className="mc-card glass-panel">
          <div className="mc-card-header">
            <h2 className="mc-card-title">GPU Residency &amp; Run Distribution</h2>
            <span className="text-muted tabular" style={{ fontSize: 12 }}>
              {combinedRuns.length} total runs
            </span>
          </div>
          <VramChromeGauge
            usedMb={status?.vram_used_mb ?? null}
            totalMb={status?.vram_total_mb ?? null}
            residentModel={status?.model_resident ?? null}
          />
          <div style={{ marginTop: 14 }}>
            <SegmentedAllocationBar
              segments={outcomeSegments}
              emptyLabel="No recorded runs yet. Send a task in Team Chat"
            />
          </div>
        </section>
      </div>

      {error && (
        <div className="state-box glass-panel" data-testid="cockpit-error" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={22} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            Unable to Load Cockpit Runs
          </div>
          <p className="state-message">{error}</p>
          <button type="button" className="btn-secondary" onClick={() => void loadRuns()}>
            Retry
          </button>
        </div>
      )}

      {!error && loading && combinedRuns.length === 0 && (
        <div className="state-box glass-panel" data-testid="cockpit-loading">
          <CockpitIcon size={24} className="state-icon" />
          <div className="state-title">Loading Run History…</div>
          <p className="state-message">Reading verified ledger entries from the local sovereign daemon.</p>
        </div>
      )}

      {!error && !loading && combinedRuns.length === 0 && (
        <div className="state-box glass-panel" data-testid="cockpit-empty">
          <CockpitIcon size={26} className="state-icon" />
          <div className="state-title">No Agent Runs Recorded Yet</div>
          <p className="state-message">
            The local audit ledger contains zero chat runs right now. Issue a prompt in Team Chat to observe tool invocations, approval checkpoints, and artifact outputs here.
          </p>
          <button
            type="button"
            className="btn-primary"
            onClick={() => {
              window.location.hash = '#/chat';
            }}
          >
            Open Team Chat
          </button>
        </div>
      )}

      {combinedRuns.length > 0 && (
        <div className="cockpit-grid">
          <section className="mc-card glass-panel">
            <div className="mc-card-header">
              <h2 className="mc-card-title">Runs ({combinedRuns.length})</h2>
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {combinedRuns.map((run) => {
                const selected = activeRun?.runId === run.runId;
                return (
                  <button
                    key={run.runId}
                    type="button"
                    className={`bot-card ${selected ? 'active' : ''}`}
                    onClick={() => setSelectedRunId(run.runId)}
                    data-testid={`cockpit-run-${run.runId}`}
                  >
                    <div className="bot-head">
                      <span className="font-mono" style={{ fontSize: 11 }}>{run.runId}</span>
                      <span className={`status-tag ${badgeClass(run.status)}`}>
                        {run.status}
                      </span>
                    </div>
                    <div className="bot-desc">
                      Bot: <strong>{run.bot}</strong>
                      {run.modelUsed ? ` · ${run.modelUsed}` : ''}
                    </div>
                    {run.prompt && (
                      <div className="bot-desc" style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', width: '100%' }}>
                        {run.prompt}
                      </div>
                    )}
                  </button>
                );
              })}
            </div>
          </section>

          <section className="mc-card glass-panel">
            {activeRun && (
              <>
                <div className="mc-card-header">
                  <div>
                    <h2 className="mc-card-title font-mono">{activeRun.runId}</h2>
                    <div className="bot-desc tabular">
                      Bot: {activeRun.bot} · Started: {activeRun.startedAt}
                      {activeRun.modelUsed ? ` · Model: ${activeRun.modelUsed}` : ''}
                    </div>
                  </div>
                  <div className="row">
                    {activeRun.liveAbortable && (
                      <button
                        type="button"
                        className="btn-deny"
                        onClick={stopChatRun}
                      >
                        Cancel Run
                      </button>
                    )}
                    <span className={`status-tag ${badgeClass(activeRun.status)}`}>
                      {activeRun.status.toUpperCase()}
                    </span>
                  </div>
                </div>

                {activeRun.prompt && (
                  <div className="inline-card glass-inset" style={{ marginBottom: 12 }}>
                    <span className="metric-label">Operator Prompt</span>
                    <div className="selectable" style={{ fontSize: 13 }}>{activeRun.prompt}</div>
                  </div>
                )}

                {activeRun.error && (
                  <div className="inline-card approval" style={{ marginBottom: 12 }}>
                    <strong>Failure detail:</strong> {activeRun.error}
                  </div>
                )}

                {activeRun.artifactIds.length > 0 && (
                  <div className="inline-card artifact" style={{ marginBottom: 12 }}>
                    <div>
                      <span className="metric-label">Generated Deliverables</span>
                      <div className="font-mono" style={{ fontSize: 12, marginTop: 2 }}>
                        {activeRun.artifactIds.join(', ')}
                      </div>
                    </div>
                  </div>
                )}

                <div className="table-responsive">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th style={{ width: 64 }}>Seq</th>
                        <th style={{ width: 220 }}>Stage / Event</th>
                        <th>Detail</th>
                      </tr>
                    </thead>
                    <tbody>
                      {activeRun.steps.length === 0 ? (
                        <tr>
                          <td colSpan={3} className="text-muted">
                            Run started; awaiting tool or completion events.
                          </td>
                        </tr>
                      ) : (
                        activeRun.steps.map((step) => (
                          <tr key={`${step.seq}-${step.kind}`}>
                            <td className="tabular">#{step.seq}</td>
                            <td>
                              <span className={`status-tag ${step.statusClass}`}>
                                {step.label}
                              </span>
                            </td>
                            <td className="font-mono text-muted" style={{ wordBreak: 'break-word' }}>
                              {step.detail}
                            </td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </div>
              </>
            )}
          </section>
        </div>
      )}
    </div>
  );
};
