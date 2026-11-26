import React, { useCallback, useEffect, useState } from 'react';
import { fetchModels } from '../api/client';
import { useSession } from '../api/sessionStore';
import { AlertCircleIcon, ModelsIcon, RefreshIcon } from '../components/icons';
import type { ModelsResponse } from '../types';

function formatBytes(bytes: number | null): string {
  if (bytes == null) return 'N/A';
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  }
  return `${Math.round(bytes / (1024 * 1024))} MiB`;
}

export const ModelsView: React.FC = () => {
  const { modelsData: cachedModels, markAuthRequired } = useSession();

  const [data, setData] = useState<ModelsResponse | null>(cachedModels);
  const [loading, setLoading] = useState<boolean>(cachedModels === null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await fetchModels();
      setData(res);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired();
      setError(msg);
    } finally {
      setLoading(false);
    }
  }, [markAuthRequired]);

  useEffect(() => {
    void load();
  }, [load]);

  const used = data?.vram_used_mb ?? null;
  const total = data?.vram_total_mb ?? null;
  const pct = used != null && total != null && total > 0 ? Math.min(100, (used / total) * 100) : null;
  const barTone = pct != null && pct > 92 ? 'red' : pct != null && pct > 78 ? 'amber' : '';

  return (
    <div className="view-container" role="tabpanel" aria-label="Models and VRAM View" data-testid="models-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Models &amp; VRAM Runtime</h1>
          <p className="view-desc">
            Configured local GGUF slots, active `llama-server` residency, priority GPU queue depth, and live nvidia-smi VRAM readings (GET /api/models).
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void load()}
          disabled={loading}
          data-testid="models-refresh-btn"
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
            Model Telemetry Error
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      <div className="metrics-grid">
        <div className="metric-card">
          <span className="metric-label">Resident Model</span>
          <span className="metric-value" data-testid="models-resident">
            {data?.model_resident ?? 'IDLE'}
          </span>
          <span className="metric-sub">
            {data?.model_role ? `Active role: ${data.model_role}` : 'No model currently loaded'}
          </span>
        </div>

        <div className="metric-card">
          <span className="metric-label">GPU Queue Depth</span>
          <span className="metric-value">{data?.gpu_queue_depth ?? 0}</span>
          <span className="metric-sub">Single-worker priority queue</span>
        </div>

        <div className="metric-card">
          <span className="metric-label">VRAM Usage</span>
          <span className="metric-value">
            {used != null && total != null ? `${used} / ${total} MiB` : 'N/A'}
          </span>
          <span className="metric-sub">
            {pct != null ? `${pct.toFixed(1)}% utilization` : 'nvidia-smi telemetry unavailable'}
          </span>
        </div>

        <div className="metric-card">
          <span className="metric-label">Configured Roles</span>
          <span className="metric-value">{data ? data.models.length : '--'}</span>
          <span className="metric-sub">Declared in sovereign.toml</span>
        </div>
      </div>

      {pct != null && (
        <section className="mc-card">
          <div className="mc-card-header">
            <h2 className="mc-card-title">Live VRAM Allocation</h2>
            <span className="font-mono text-muted" style={{ fontSize: 12 }}>
              {used} MiB / {total} MiB ({pct.toFixed(1)}%)
            </span>
          </div>
          <div className="vram-bar-track" role="progressbar" aria-valuenow={Math.round(pct)} aria-valuemin={0} aria-valuemax={100}>
            <div className={`vram-bar-fill ${barTone}`} style={{ width: `${pct}%` }} />
          </div>
        </section>
      )}

      <section className="mc-card">
        <div className="mc-card-header">
          <h2 className="mc-card-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <ModelsIcon size={15} />
            Configured Local Models Manifest
          </h2>
        </div>

        {!data || data.models.length === 0 ? (
          <div className="state-box" data-testid="models-empty">
            <ModelsIcon size={24} className="state-icon" />
            <div className="state-title">No Local GGUF Models Configured</div>
            <p className="state-message">
              The daemon started without `[models.reasoning]`, `[models.code]`, or `[models.vision]` entries in `sovereign.toml`. KB search and audit verification remain active; configure local GGUF paths to enable agent chat.
            </p>
          </div>
        ) : (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Model ID</th>
                  <th>Role</th>
                  <th>Multimodal (mmproj)</th>
                  <th>Verified Size</th>
                  <th>Status</th>
                </tr>
              </thead>
              <tbody>
                {data.models.map((m) => (
                  <tr key={`${m.role}-${m.id}`}>
                    <td className="font-mono">{m.id}</td>
                    <td>
                      <span className="badge">{m.role}</span>
                    </td>
                    <td>{m.has_mmproj ? 'Yes' : 'No'}</td>
                    <td className="font-mono">{formatBytes(m.size_bytes)}</td>
                    <td>
                      <span className={`status-tag ${m.resident ? 'status-done' : ''}`}>
                        {m.resident ? 'RESIDENT' : 'UNLOADED'}
                      </span>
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
