import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { loadModel } from '../api/client';
import { VramGauge } from '../components/TelemetryCharts';
import { AlertCircleIcon, ModelsIcon, RefreshIcon } from '../components/icons';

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
    <div className="view-container" role="tabpanel" aria-label="Models and VRAM View" data-testid="models-view">
      <div className="view-header">
        <div style={{ minWidth: 0, flex: '1 1 220px' }}>
          <h1 className="view-title">Models &amp; VRAM Runtime</h1>
          <p className="view-desc">
            Configured local GGUF slots, active <code className="inline-code">llama-server</code> residency, priority GPU queue depth, and live nvidia-smi readings.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void load()}
          disabled={refreshing}
          data-testid="models-refresh-btn"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </span>
        </button>
      </div>

      {error && (
        <div className="state-box surface-card" data-testid="models-error" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={20} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            Model Telemetry Error
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      <div className="kpi-strip kpi-strip-wide-first surface-card">
        <div className="kpi-cell">
          <span className="metric-label">Resident Model</span>
          <span
            className="metric-value metric-value-text tabular"
            data-testid="models-resident"
            title={modelsData ? (modelsData.model_resident ?? 'IDLE') : undefined}
          >
            {modelsData ? (modelsData.model_resident ?? 'IDLE') : '--'}
          </span>
          <span className="metric-sub">
            {modelsData?.model_role ? `Active role: ${modelsData.model_role}` : 'No model currently loaded'}
          </span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">GPU Queue Depth</span>
          <span className="metric-value tabular">{modelsData ? modelsData.gpu_queue_depth : '--'}</span>
          <span className="metric-sub">Single-worker priority queue</span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">VRAM Usage</span>
          <span className="metric-value tabular">
            {used != null && total != null ? `${used} / ${total} MiB` : 'N/A'}
          </span>
          <span className="metric-sub">
            {pct != null ? `${pct.toFixed(1)}% utilization` : 'nvidia-smi telemetry unavailable'}
          </span>
        </div>

        <div className="kpi-cell">
          <span className="metric-label">Configured Roles</span>
          <span className="metric-value tabular">{modelsData ? modelsData.models.length : '--'}</span>
          <span className="metric-sub">Declared in sovereign.toml</span>
        </div>
      </div>

      <div className="mc-card surface-card" data-testid="models-sharing-note">
        <span className="metric-sub">
          Shared model: Code mode and Specialist automatically share the active text model on 8 GB
          GPUs (or when VRAM cannot hold two models) to avoid swap reloads unless you manually load
          another model below.
        </span>
      </div>

      <section className="mc-card surface-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title">Live VRAM Allocation</h2>
          <span className="text-muted tabular" style={{ fontSize: 12 }}>
            {used != null && total != null && pct != null
              ? `${used} MiB / ${total} MiB (${pct.toFixed(1)}%)`
              : 'Waiting for GPU telemetry'}
          </span>
        </div>
        <VramGauge
          usedMb={used}
          totalMb={total}
          residentModel={modelsData?.model_resident ?? null}
        />
      </section>

      <section className="mc-card surface-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <ModelsIcon size={15} />
            Configured Local Models Manifest
          </h2>
        </div>

        {error && !modelsData ? (
          <div className="text-muted" style={{ fontSize: 12 }}>
            Unable to inspect configured models until <code className="inline-code">/api/models</code> succeeds.
          </div>
        ) : loading && !modelsData ? (
          <div className="state-box surface-inset" data-testid="models-loading">
            <ModelsIcon size={24} className="state-icon" />
            <div className="state-title">Loading Configured Models…</div>
          </div>
        ) : !modelsData || modelsData.models.length === 0 ? (
          <div className="state-box surface-inset" data-testid="models-empty">
            <ModelsIcon size={24} className="state-icon" />
            <div className="state-title">No Local GGUF Models Configured</div>
            <p className="state-message">
              The daemon started without <code className="inline-code">[models.reasoning]</code>,{' '}
              <code className="inline-code">[models.code]</code>, or{' '}
              <code className="inline-code">[models.vision]</code> entries in{' '}
              <code className="inline-code">sovereign.toml</code>. KB search and audit verification remain active; configure local GGUF paths to enable agent chat.
            </p>
          </div>
        ) : (
          <div className="table-responsive">
            <table className="data-table models-data-table">
              <thead>
                <tr>
                  <th>Model ID</th>
                  <th>Role</th>
                  <th>Multimodal (mmproj)</th>
                  <th className="num">Declared Size</th>
                  <th>Status</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {modelsData.models.map((m) => (
                  <tr key={`${m.role}-${m.id}`}>
                    <td className="font-mono" data-label="Model ID">{m.id}</td>
                    <td data-label="Role">
                      <span className="badge">{m.role}</span>
                    </td>
                    <td data-label="Multimodal">{m.has_mmproj ? 'Yes' : 'No'}</td>
                    <td className="num tabular" data-label="Size">{formatBytes(m.size_bytes)}</td>
                    <td data-label="Status">
                      <span className={`status-tag ${m.resident ? 'status-done' : ''}`}>
                        {m.available === false ? 'MISSING ON DISK' : m.resident ? 'RESIDENT' : 'UNLOADED'}
                      </span>
                    </td>
                    <td data-label="Action">
                      {m.resident ? (
                        <span className="status-tag status-done">Loaded</span>
                      ) : m.available === false ? (
                        <button
                          type="button"
                          className="btn-secondary"
                          disabled
                          data-testid={`models-load-btn-${m.id}`}
                          title={m.missing_reason ?? 'Model file is missing on disk.'}
                        >
                          Missing
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="btn-secondary"
                          disabled={busyModelId === m.id}
                          onClick={() => void handleLoadModel(m.id)}
                          data-testid={`models-load-btn-${m.id}`}
                        >
                          {busyModelId === m.id ? 'Loading…' : 'Load'}
                        </button>
                      )}
                    </td>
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
