import React from 'react';
import '../views/system.css';

export interface AllocationSegment {
  id: string;
  label: string;
  value: number;
  tone: 'neutral' | 'emerald' | 'amber' | 'cyan' | 'muted';
}

export const SegmentedAllocationBar: React.FC<{
  segments: AllocationSegment[];
  emptyLabel?: string;
}> = ({ segments, emptyLabel = 'No recorded telemetry yet' }) => {
  const total = segments.reduce((acc, s) => acc + Math.max(0, s.value), 0);

  if (total <= 0) {
    return (
      <div className="alloc-wrap">
        <div className="alloc-track alloc-empty">
          <span className="alloc-empty-label">{emptyLabel}</span>
        </div>
      </div>
    );
  }

  return (
    <div className="alloc-wrap">
      <div className="alloc-track" role="img" aria-label="Proportional breakdown">
        {segments
          .filter((s) => s.value > 0)
          .map((seg) => {
            const pct = (seg.value / total) * 100;
            return (
              <div
                key={seg.id}
                className={`alloc-seg tone-${seg.tone}`}
                style={{ width: `${Math.max(pct, 3)}%` }}
                title={`${seg.label}: ${seg.value} (${pct.toFixed(1)}%)`}
              />
            );
          })}
      </div>
      <div className="alloc-legend">
        {segments.map((seg) => {
          const pct = total > 0 ? (seg.value / total) * 100 : 0;
          return (
            <span key={seg.id} className="alloc-legend-item">
              <span className={`alloc-dot tone-${seg.tone}`} aria-hidden="true" />
              <span className="alloc-legend-label">{seg.label}</span>
              <span className="alloc-legend-val tabular">
                {seg.value} ({pct.toFixed(0)}%)
              </span>
            </span>
          );
        })}
      </div>
    </div>
  );
};

export interface MatrixBucket {
  label: string;
  count: number;
  tone: 'neutral' | 'emerald' | 'amber' | 'crimson';
}

/**
 * Real-data dot-matrix telemetry grid bound directly to recorded /api/audit events.
 */
export const AuditActivityMatrix: React.FC<{
  buckets: MatrixBucket[];
  title?: string;
}> = ({ buckets, title = 'Event Distribution' }) => {
  const maxCount = Math.max(1, ...buckets.map((b) => b.count));
  const rows = 5;

  return (
    <div className="matrix-widget" aria-label={title}>
      <div className="matrix-cols">
        {buckets.map((bucket) => {
          const litRows =
            bucket.count === 0
              ? 0
              : Math.max(1, Math.min(rows, Math.round((bucket.count / maxCount) * rows)));
          return (
            <div key={bucket.label} className="matrix-col" title={`${bucket.label}: ${bucket.count}`}>
              <div className="matrix-dots">
                {Array.from({ length: rows }).map((_, rowIdx) => {
                  const fromBottom = rows - 1 - rowIdx;
                  const active = fromBottom < litRows;
                  return (
                    <span
                      key={rowIdx}
                      className={`matrix-dot ${active ? `active tone-${bucket.tone}` : ''}`}
                    />
                  );
                })}
              </div>
              <span className="matrix-count tabular">{bucket.count}</span>
              <span className="matrix-label">{bucket.label}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
};

export const VramGauge: React.FC<{
  usedMb: number | null;
  totalMb: number | null;
  residentModel: string | null;
}> = ({ usedMb, totalMb, residentModel }) => {
  const valid = usedMb != null && totalMb != null && totalMb > 0;
  const pct = valid ? Math.min(100, Math.max(0, (usedMb / totalMb) * 100)) : 0;
  const freeMb = valid ? Math.max(0, totalMb - usedMb) : null;
  const radius = 40;
  const circumference = 2 * Math.PI * radius;
  const dashOffset = circumference * (1 - pct / 100);
  const statusTone =
    !valid ? 'muted' : pct > 92 ? 'crimson' : pct > 78 ? 'amber' : 'emerald';

  return (
    <div className="vram-gauge-card">
      <div className="vram-ring-wrap">
        <svg
          viewBox="0 0 100 100"
          width="100"
          height="100"
          className="vram-ring-svg"
          role="img"
          aria-label={`VRAM utilization ${valid ? pct.toFixed(1) + '%' : 'unavailable'}`}
        >
          <circle
            cx="50"
            cy="50"
            r={radius}
            fill="none"
            stroke="var(--text-muted)"
            strokeWidth="7"
          />
          <circle
            cx="50"
            cy="50"
            r={radius}
            fill="none"
            stroke={
              statusTone === 'crimson'
                ? 'var(--danger)'
                : statusTone === 'amber'
                  ? 'var(--warning)'
                  : statusTone === 'emerald'
                    ? 'var(--success)'
                    : 'var(--text-muted)'
            }
            strokeWidth="7"
            strokeLinecap="round"
            strokeDasharray={circumference}
            strokeDashoffset={valid ? dashOffset : circumference}
            transform="rotate(-90 50 50)"
            className="vram-ring-arc"
          />
        </svg>
        <div className="vram-ring-center">
          <span className="vram-ring-pct tabular">
            {valid ? `${pct.toFixed(0)}%` : '--'}
          </span>
          <span className="vram-ring-sub">VRAM</span>
        </div>
      </div>

      <div className="vram-gauge-meta">
        <div className="vram-gauge-model" title={residentModel ?? undefined}>
          {residentModel ?? 'Idle (No model resident)'}
        </div>
        <div className="vram-gauge-specs tabular">
          <div className="vram-spec-row">
            <span className="text-muted">Allocated</span>
            <span>{valid ? `${usedMb} / ${totalMb} MiB` : 'Unavailable'}</span>
          </div>
          {freeMb != null && (
            <div className="vram-spec-row">
              <span className="text-muted">Headroom</span>
              <span>{freeMb} MiB free</span>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
