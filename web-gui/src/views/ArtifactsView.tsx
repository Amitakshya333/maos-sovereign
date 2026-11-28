import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { downloadArtifact } from '../api/client';
import { useSession } from '../api/sessionStore';
import { SegmentedAllocationBar, type AllocationSegment } from '../components/TelemetryCharts';
import { AlertCircleIcon, ArtifactsIcon, RefreshIcon } from '../components/icons';
import type { ArtifactItem } from '../types';

export const ArtifactsView: React.FC = () => {
  const {
    artifacts,
    artifactsError,
    telemetryLoaded,
    refreshArtifacts,
    markAuthRequired,
  } = useSession();

  const [kindFilter, setKindFilter] = useState<string>('all');
  const [searchQuery, setSearchQuery] = useState<string>('');
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [downloadError, setDownloadError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setRefreshing(true);
    setLocalError(null);
    try {
      await refreshArtifacts();
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  }, [refreshArtifacts]);

  useEffect(() => {
    void load();
  }, [load]);

  const error = localError ?? artifactsError;
  const loading = refreshing || (!telemetryLoaded && artifacts.length === 0 && !error);

  const filtered = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return artifacts.filter((art) => {
      if (kindFilter !== 'all' && art.kind !== kindFilter) return false;
      if (!q) return true;
      return (
        art.id.toLowerCase().includes(q) ||
        art.path.toLowerCase().includes(q) ||
        art.sha256.toLowerCase().includes(q)
      );
    });
  }, [artifacts, kindFilter, searchQuery]);

  const countByKind = useMemo(() => {
    const counts: Record<string, number> = { xlsx: 0, docx: 0, pptx: 0, png: 0, text: 0 };
    for (const a of artifacts) {
      counts[a.kind] = (counts[a.kind] ?? 0) + 1;
    }
    return counts;
  }, [artifacts]);

  const kindSegments = useMemo<AllocationSegment[]>(() => {
    return [
      { id: 'xlsx', label: 'XLSX', value: countByKind.xlsx, tone: 'emerald' },
      { id: 'docx', label: 'DOCX', value: countByKind.docx, tone: 'cyan' },
      { id: 'pptx', label: 'PPTX', value: countByKind.pptx, tone: 'amber' },
      { id: 'other', label: 'PNG / Text', value: countByKind.png + countByKind.text, tone: 'neutral' },
    ];
  }, [countByKind]);

  const handleDownload = async (art: ArtifactItem) => {
    const fname = art.path.split(/[\\/]/).pop() || `${art.id}.${art.kind}`;
    setDownloadError(null);
    try {
      await downloadArtifact(art.id, fname);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired(msg);
      setDownloadError(msg);
    }
  };

  return (
    <div className="view-container" role="tabpanel" aria-label="Artifact Store View" data-testid="artifacts-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Safe Artifact Store</h1>
          <p className="view-desc">
            Registered deliverables inside confined workspace storage with SHA-256 checksums and ID-indexed downloads.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void load()}
          disabled={refreshing}
          data-testid="artifacts-refresh-btn"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </span>
        </button>
      </div>

      <div className="kpi-strip surface-card">
        <div className="kpi-cell">
          <span className="metric-label">Total Artifacts</span>
          <span className="metric-value tabular">{artifacts.length}</span>
          <span className="metric-sub">Registered outputs</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Spreadsheets (XLSX)</span>
          <span className="metric-value tabular">{countByKind.xlsx}</span>
          <span className="metric-sub">Workbooks &amp; charts</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Memos (DOCX)</span>
          <span className="metric-value tabular">{countByKind.docx}</span>
          <span className="metric-sub">Grounded Word reports</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Decks (PPTX)</span>
          <span className="metric-value tabular">{countByKind.pptx}</span>
          <span className="metric-sub">Briefing presentations</span>
        </div>
      </div>

      {artifacts.length > 1 && (
        <section className="mc-card surface-card">
          <div className="mc-card-header">
            <h2 className="mc-card-title">Deliverable Breakdown</h2>
            <span className="text-muted tabular" style={{ fontSize: 12 }}>
              {artifacts.length} registered outputs
            </span>
          </div>
          <SegmentedAllocationBar segments={kindSegments} />
        </section>
      )}

      {error && (
        <div className="state-box surface-card" data-testid="artifacts-error" style={{ borderColor: 'var(--status-red)' }}>
          <AlertCircleIcon size={20} className="state-icon" />
          <div className="state-title" style={{ color: 'var(--status-red)' }}>
            Artifact Registry Error
          </div>
          <p className="state-message">{error}</p>
        </div>
      )}

      {downloadError && (
        <div className="inline-card approval" role="alert">
          Download error: {downloadError}
        </div>
      )}

      <section className="mc-card surface-card">
        <div className="mc-card-header">
          <div className="form-row-responsive" style={{ flex: '1 1 auto' }}>
            <select
              value={kindFilter}
              onChange={(e) => setKindFilter(e.target.value)}
              aria-label="Filter artifact kind"
            >
              <option value="all">All Kinds</option>
              <option value="xlsx">xlsx</option>
              <option value="docx">docx</option>
              <option value="pptx">pptx</option>
              <option value="png">png</option>
              <option value="text">text</option>
            </select>
            <input
              type="text"
              className="input"
              placeholder="Search by artifact ID, filename, or SHA-256…"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>
          <span className="text-muted tabular" style={{ fontSize: 12 }}>
            Showing {filtered.length} artifact(s)
          </span>
        </div>

        {error && artifacts.length === 0 ? (
          <div className="text-muted" style={{ fontSize: 12 }}>
            Artifact list unavailable while <code className="inline-code">/api/artifacts</code> is failing.
          </div>
        ) : loading ? (
          <div className="state-box surface-inset" data-testid="artifacts-loading">
            <ArtifactsIcon size={24} className="state-icon" />
            <div className="state-title">Loading Artifacts Registry…</div>
          </div>
        ) : filtered.length === 0 ? (
          <div className="state-box surface-inset" data-testid="artifacts-empty">
            <ArtifactsIcon size={24} className="state-icon" />
            <div className="state-title">No Artifacts Registered</div>
            <p className="state-message">
              No deliverables match the current filter. Approved <code className="inline-code">make_xlsx</code>,{' '}
              <code className="inline-code">make_docx</code>,{' '}
              <code className="inline-code">make_pptx</code>, and sandbox outputs appear here automatically.
            </p>
          </div>
        ) : (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Artifact ID</th>
                  <th>Kind</th>
                  <th>Relative Path</th>
                  <th>SHA-256 Digest</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((art) => (
                  <tr key={art.id} data-testid={`artifact-row-${art.id}`}>
                    <td className="font-mono">{art.id}</td>
                    <td>
                      <span className="badge">{art.kind}</span>
                    </td>
                    <td className="font-mono" style={{ whiteSpace: 'nowrap' }}>{art.path}</td>
                    <td className="font-mono text-muted" style={{ wordBreak: 'break-all' }}>
                      {art.sha256}
                    </td>
                    <td>
                      <button
                        type="button"
                        className="btn-primary"
                        onClick={() => void handleDownload(art)}
                      >
                        Download
                      </button>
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
