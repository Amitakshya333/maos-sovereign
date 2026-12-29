import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { loadModel } from '../api/client';
import { VramGauge } from '../components/TelemetryCharts';
import { ModelsIcon, RefreshIcon } from '../components/icons';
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
} from '../components/kit';
import './system.css';

function formatBytes(bytes: number | null): string {
  if (bytes == null) return 'N/A';
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  }
  return `${Math.round(bytes / (1024 * 1024))} MiB`;
}

export const ModelsView: React.FC = () => {
  const { modelsData, modelsError, telemetryLoaded, refreshModels } = useSession();

  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [busyModelId, setBusyModelId] = useState<string | null>(null);

  const load = useCallback(async () => {
    setRefreshing(true);
    setLocalError(null);
    try {
      await refreshModels();
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  }, [refreshModels]);

  const handleLoadModel = useCallback(
    async (id: string) => {
      setBusyModelId(id);
      setLocalError(null);
      try {
        await loadModel(id);
        await refreshModels();
      } catch (err) {
        setLocalError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusyModelId(null);
      }
    },
    [refreshModels],
  );

  useEffect(() => {
    void load();
  }, [load]);

  const error = localError ?? modelsError;
  const loading = refreshing || (!telemetryLoaded && modelsData === null && !error);
  const used = modelsData?.vram_used_mb ?? null;
  const total = modelsData?.vram_total_mb ?? null;
  const pct = used != null && total != null && total > 0 ? Math.min(100, (used / total) * 100) : null;

  return (
    <PageFrame
      title={<>Models &amp; VRAM Runtime</>}
      subtitle={
        <>
          Configured local GGUF slots, active <code className="inline-code">llama-server</code> residency,
          priority GPU queue depth, and live nvidia-smi readings.
        </>
      }
      testId="models-view"
      actions={
        <Button
          type="button"
          variant="secondary"
          size="sm"
          icon={<RefreshIcon size={14} />}
          onClick={() => void load()}
          disabled={refreshing}
          testId="models-refresh-btn"
        >
          {refreshing ? 'Refreshing…' : 'Refresh'}
        </Button>
      }
    >
      {error && (
        <ErrorState
          title="Model Telemetry Error"
          message={error}
          testId="models-error"
          onRetry={() => void load()}
        />
      )}

      <div className="sys-kpi-strip" aria-label="Model and VRAM summary">
        <div className="sys-kpi">
          <span className="sys-kpi-label">Resident Model</span>
          <span
            className="sys-kpi-value"
            data-testid="models-resident"
            title={modelsData ? (modelsData.model_resident ?? 'IDLE') : undefined}
          >
            {modelsData ? (modelsData.model_resident ?? 'IDLE') : '--'}
          </span>
          <span className="sys-kpi-sub">
            {modelsData?.model_role ? `Active role: ${modelsData.model_role}` : 'No model currently loaded'}
          </span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">GPU Queue Depth</span>
          <span className="sys-kpi-value">{modelsData ? modelsData.gpu_queue_depth : '--'}</span>
          <span className="sys-kpi-sub">Single-worker priority queue</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">VRAM Usage</span>
          <span className="sys-kpi-value">
            {used != null && total != null ? `${used} / ${total} MiB` : 'N/A'}
          </span>
          <span className="sys-kpi-sub">
            {pct != null ? `${pct.toFixed(1)}% utilization` : 'nvidia-smi telemetry unavailable'}
          </span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Configured Roles</span>
          <span className="sys-kpi-value">{modelsData ? modelsData.models.length : '--'}</span>
          <span className="sys-kpi-sub">Declared in sovereign.toml</span>
        </div>
      </div>

      <Card testId="models-sharing-note">
        <p className="sys-note">
          Shared model: Code mode and Specialist automatically share the active text model on 8 GB
          GPUs (or when VRAM cannot hold two models) to avoid swap reloads unless you manually load
          another model below.
        </p>
      </Card>

      <Card
        header={
          <>
            <span className="sys-card-title">Live VRAM Allocation</span>
            <span className="sys-note">
              {used != null && total != null && pct != null
                ? `${used} MiB / ${total} MiB (${pct.toFixed(1)}%)`
                : 'Waiting for GPU telemetry'}
            </span>
          </>
        }
      >
        <VramGauge
          usedMb={used}
          totalMb={total}
          residentModel={modelsData?.model_resident ?? null}
        />
      </Card>

      <Card
        padded={false}
        header={
          <span className="sys-card-title">
            <ModelsIcon size={15} /> Configured Local Models Manifest
          </span>
        }
      >
        <div style={{ padding: 'var(--space-16)' }}>
          {error && !modelsData ? (
            <p className="sys-note">
              Unable to inspect configured models until <code className="inline-code">/api/models</code> succeeds.
            </p>
          ) : loading && !modelsData ? (
            <>
              <Skeleton variant="rows" rows={4} testId="models-loading" />
              <p className="sys-note">Loading Configured Models…</p>
            </>
          ) : !modelsData || modelsData.models.length === 0 ? (
            <EmptyState
              testId="models-empty"
              icon={<ModelsIcon size={24} />}
              title="No Local GGUF Models Configured"
              description={
                <>
                  The daemon started without <code className="inline-code">[models.reasoning]</code>,{' '}
                  <code className="inline-code">[models.code]</code>, or{' '}
                  <code className="inline-code">[models.vision]</code> entries in{' '}
                  <code className="inline-code">sovereign.toml</code>. KB search and audit verification
                  remain active; configure local GGUF paths to enable agent chat.
                </>
              }
            />
          ) : (
            <Table>
              <TableHead>
                <TableRow>
                  <TableHeaderCell>Model ID</TableHeaderCell>
                  <TableHeaderCell>Role</TableHeaderCell>
                  <TableHeaderCell>Multimodal (mmproj)</TableHeaderCell>
                  <TableHeaderCell numeric>Declared Size</TableHeaderCell>
                  <TableHeaderCell>Status</TableHeaderCell>
                  <TableHeaderCell>Action</TableHeaderCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {modelsData.models.map((m) => (
                  <TableRow key={`${m.role}-${m.id}`}>
                    <TableCell mono>{m.id}</TableCell>
                    <TableCell>
                      <Badge tone="muted">{m.role}</Badge>
                    </TableCell>
                    <TableCell>{m.has_mmproj ? 'Yes' : 'No'}</TableCell>
                    <TableCell mono numeric>{formatBytes(m.size_bytes)}</TableCell>
                    <TableCell>
                      <Badge tone={m.resident ? 'ok' : m.available === false ? 'bad' : 'muted'}>
                        {m.available === false ? 'MISSING ON DISK' : m.resident ? 'RESIDENT' : 'UNLOADED'}
                      </Badge>
                    </TableCell>
                    <TableCell>
                      {m.resident ? (
                        <Badge tone="ok">Loaded</Badge>
                      ) : m.available === false ? (
                        <Button
                          type="button"
                          variant="secondary"
                          size="sm"
                          disabled
                          testId={`models-load-btn-${m.id}`}
                          title={m.missing_reason ?? 'Model file is missing on disk.'}
                        >
                          Missing
                        </Button>
                      ) : (
                        <Button
                          type="button"
                          variant="secondary"
                          size="sm"
                          disabled={busyModelId === m.id}
                          onClick={() => void handleLoadModel(m.id)}
                          testId={`models-load-btn-${m.id}`}
                        >
                          {busyModelId === m.id ? 'Loading…' : 'Load'}
                        </Button>
                      )}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </div>
      </Card>
    </PageFrame>
  );
};
