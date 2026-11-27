import React from 'react';

export interface AllocationSegment {
  id: string;
  label: string;
  value: number;
  tone: 'chrome' | 'emerald' | 'amber' | 'cyan' | 'muted';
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
  tone: 'chrome' | 'emerald' | 'amber' | 'crimson';
}

/**
 * Real-data dot-matrix telemetry grid inspired by precision industrial dashboards.
 * Every filled dot represents real recorded events from /api/audit (zero fake data).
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

export const VramChromeGauge: React.FC<{
  usedMb: number | null;
  totalMb: number | null;
  residentModel: string | null;
}> = ({ usedMb, totalMb, residentModel }) => {
  const valid = usedMb != null && totalMb != null && totalMb > 0;
  const pct = valid ? Math.min(100, Math.max(0, (usedMb / totalMb) * 100)) : 0;
  const radius = 44;
  const circumference = 2 * Math.PI * radius;
  const dashOffset = circumference * (1 - pct / 100);
  const statusTone =
    !valid ? 'muted' : pct > 92 ? 'crimson' : pct > 78 ? 'amber' : 'emerald';

  return (
    <div className="vram-gauge-card">
      <div className="vram-ring-wrap">
        <svg viewBox="0 0 112 112" width="112" height="112" className="vram-ring-svg" role="img" aria-label={`VRAM utilization ${valid ? pct.toFixed(1) + '%' : 'unavailable'}`}>
          <defs>
            <linearGradient id="vram-chrome-arc" x1="0%" y1="0%" x2="100%" y2="100%">
              <stop offset="0%" stopColor="var(--chrome-arc-start)" />
              <stop offset="50%" stopColor="var(--chrome-arc-mid)" />
              <stop offset="100%" stopColor="var(--chrome-arc-end)" />
            </linearGradient>
          </defs>
          <circle
            cx="56"
            cy="56"
            r={radius}
            fill="none"
            stroke="var(--glass-border)"
            strokeWidth="8"
          />
          <circle
            cx="56"
            cy="56"
            r={radius}
            fill="none"
            stroke={statusTone === 'crimson' ? 'var(--status-red)' : statusTone === 'amber' ? 'var(--status-amber)' : 'url(#vram-chrome-arc)'}
            strokeWidth="8"
            strokeLinecap="round"
            strokeDasharray={circumference}
            strokeDashoffset={valid ? dashOffset : circumference}
            transform="rotate(-90 56 56)"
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
        <div className="vram-gauge-reading tabular">
          {valid ? `${usedMb} / ${totalMb} MiB allocated` : 'GPU telemetry unavailable'}
        </div>
        <div className="vram-chrome-track" role="progressbar" aria-valuenow={Math.round(pct)} aria-valuemin={0} aria-valuemax={100}>
          <div className={`vram-chrome-fill tone-${statusTone}`} style={{ width: `${pct}%` }} />
        </div>
      </div>
    </div>
  );
};
