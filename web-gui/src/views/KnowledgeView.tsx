import React, { useMemo, useState } from 'react';
import { ingestPath, searchKb } from '../api/client';
import { useSession } from '../api/sessionStore';
import { SegmentedAllocationBar, type AllocationSegment } from '../components/TelemetryCharts';
import { AlertCircleIcon, CloseIcon, KnowledgeIcon, RefreshIcon } from '../components/icons';
import type { FailedIngestFile, IngestWarning, KbHit } from '../types';

function scoreColor(score: number): string {
  if (score >= 0.03) return 'var(--status-green)';
  if (score >= 0.015) return 'var(--status-amber)';
  return 'var(--text-muted)';
}

function truncate(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max)}…` : text;
}

export const KnowledgeView: React.FC = () => {
  const { kbStatus, refreshTelemetry, markAuthRequired } = useSession();

  const [ingestInput, setIngestInput] = useState('');
  const [ingesting, setIngesting] = useState(false);
  const [ingestStatus, setIngestStatus] = useState<string | null>(null);
  const [ingestError, setIngestError] = useState<string | null>(null);
  const [ingestFailures, setIngestFailures] = useState<FailedIngestFile[]>([]);
  const [ingestWarnings, setIngestWarnings] = useState<IngestWarning[]>([]);

  const [query, setQuery] = useState('');
  const [limit, setLimit] = useState(20);
  const [searching, setSearching] = useState(false);
  const [hits, setHits] = useState<KbHit[]>([]);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [hasSearched, setHasSearched] = useState(false);
  const [selectedHit, setSelectedHit] = useState<KbHit | null>(null);
  const [refreshingStatus, setRefreshingStatus] = useState(false);

  const handleRefreshStatus = async () => {
    setRefreshingStatus(true);
    try {
      await refreshTelemetry();
    } finally {
      setRefreshingStatus(false);
    }
  };

  const handleIngest = async (e: React.FormEvent) => {
    e.preventDefault();
    const target = ingestInput.trim().replace(/^["']|["']$/g, '');
    if (!target || ingesting) return;

    setIngesting(true);
    setIngestStatus(null);
    setIngestError(null);
    setIngestFailures([]);
    setIngestWarnings([]);

    try {
      const res = await ingestPath(target);
      const failures = res.failed_files ?? [];
      const warnings = res.warnings ?? [];
      setIngestFailures(failures);
      setIngestWarnings(warnings);
      const reviewNote =
        res.requires_review_count && res.requires_review_count > 0
          ? ` (${res.requires_review_count} flagged NEEDS REVIEW)`
          : '';
      const failedNote = failures.length > 0 ? `, ${failures.length} failed` : '';
      const warningNote = warnings.length > 0 ? `, ${warnings.length} warning(s)` : '';
      setIngestStatus(
        `Ingested ${res.ingested_docs} document(s)${reviewNote}${failedNote}${warningNote}.`,
      );
      await refreshTelemetry();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired();
      setIngestError(msg);
    } finally {
      setIngesting(false);
    }
  };

  const handleSearch = async (e: React.FormEvent) => {
    e.preventDefault();
    const q = query.trim();
    if (!q || searching) return;

    setSearching(true);
    setSearchError(null);
    setHasSearched(true);
    setSelectedHit(null);

    try {
      const data = await searchKb(q, limit);
      setHits(data);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) markAuthRequired();
      setSearchError(msg);
      setHits([]);
    } finally {
      setSearching(false);
    }
  };

  const indexSegments = useMemo<AllocationSegment[]>(() => {
    if (!kbStatus) return [];
    const clearDocs = Math.max(0, kbStatus.doc_count - kbStatus.requires_review_count);
    return [
      { id: 'clear', label: 'Verified Docs', value: clearDocs, tone: 'emerald' },
      { id: 'review', label: 'Needs Review', value: kbStatus.requires_review_count, tone: 'amber' },
      { id: 'vectors', label: 'Vector Embeddings', value: kbStatus.vector_count, tone: 'chrome' },
    ];
  }, [kbStatus]);

  return (
    <div className="view-container" role="tabpanel" aria-label="Knowledge Search View" data-testid="knowledge-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Knowledge Search &amp; Ingestion</h1>
          <p className="view-desc">
            Local SQLite FTS5 and vector hybrid index grounded directly in plant SOPs, drawings, and workspace files.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => void handleRefreshStatus()}
          disabled={refreshingStatus}
          title="Refresh KB counts"
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            {refreshingStatus ? 'Refreshing…' : 'Refresh Index'}
          </span>
        </button>
      </div>

      {/* Live KB Metrics from GET /api/kb/status */}
      <div className="kpi-strip glass-panel" data-testid="kb-status-box">
        <div className="kpi-cell">
          <span className="metric-label">KB Mode</span>
          <span className="metric-value tabular" data-testid="kb-mode-value">
            {kbStatus ? kbStatus.kb_mode.toUpperCase() : '--'}
          </span>
          <span className="metric-sub">Configured search engine</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Indexed Documents</span>
          <span className="metric-value tabular" data-testid="kb-doc-count">
            {kbStatus ? kbStatus.doc_count : '--'}
          </span>
          <span className="metric-sub">Distinct docs in sqlite</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Chunks / Vectors</span>
          <span className="metric-value tabular">
            {kbStatus ? `${kbStatus.chunk_count} / ${kbStatus.vector_count}` : '--'}
          </span>
          <span className="metric-sub">Indexed segments vs embeddings</span>
        </div>
        <div className="kpi-cell">
          <span className="metric-label">Requires Review</span>
          <span
            className="metric-value tabular"
            style={{
              color:
                kbStatus && kbStatus.requires_review_count > 0
                  ? 'var(--status-amber)'
                  : 'var(--text)',
            }}
          >
            {kbStatus ? kbStatus.requires_review_count : '--'}
          </span>
          <span className="metric-sub">Flagged OCR / low-confidence items</span>
        </div>
      </div>

      {kbStatus && kbStatus.doc_count > 0 && (
        <section className="mc-card glass-panel">
          <div className="mc-card-header">
            <h2 className="mc-card-title">Index Composition &amp; Review Balance</h2>
            <span className="text-muted tabular" style={{ fontSize: 12 }}>
              {kbStatus.chunk_count} indexed chunks
            </span>
          </div>
          <SegmentedAllocationBar segments={indexSegments} />
        </section>
      )}

      {/* Local Ingestion Form */}
      <section className="mc-card glass-panel">
        <div className="mc-card-header">
          <h2 className="mc-card-title">Ingest Confined Path</h2>
          <span className="text-muted" style={{ fontSize: 12 }}>
            Confined to workspace_root or configured ingest_roots
          </span>
        </div>
        <form className="form-row-responsive" onSubmit={(e) => void handleIngest(e)}>
          <input
            type="text"
            className="input font-mono"
            placeholder="Local file or folder inside workspace_root or [server].ingest_roots"
            value={ingestInput}
            onChange={(e) => setIngestInput(e.target.value)}
            disabled={ingesting}
            data-testid="kb-ingest-input"
          />
          <button
            type="submit"
            className="btn-primary"
            disabled={ingesting || !ingestInput.trim()}
            data-testid="kb-ingest-btn"
          >
            {ingesting ? 'Ingesting…' : 'Ingest Path'}
          </button>
        </form>

        {ingestStatus && (
          <div className="inline-card glass-inset" style={{ marginTop: 10 }}>
            {ingestStatus}
          </div>
        )}
        {ingestError && (
          <div className="inline-card approval" style={{ marginTop: 10 }} role="alert">
            <strong>Ingest error:</strong> {ingestError}
          </div>
        )}
        {ingestFailures.length > 0 && (
          <div className="inline-card approval" style={{ marginTop: 10 }}>
            <strong>Failed files ({ingestFailures.length}):</strong>
            <ul style={{ margin: '4px 0 0 18px' }}>
              {ingestFailures.map((f) => (
                <li key={`${f.path}:${f.reason}`} className="font-mono" style={{ fontSize: 11 }}>
                  {f.path}: {f.reason}
                </li>
              ))}
            </ul>
          </div>
        )}
        {ingestWarnings.length > 0 && (
          <div className="inline-card glass-inset" style={{ marginTop: 10 }}>
            <strong>Warnings ({ingestWarnings.length}):</strong>
            <ul style={{ margin: '4px 0 0 18px' }}>
              {ingestWarnings.map((w, idx) => (
                <li key={`${w.path}:${w.code}:${idx}`} style={{ fontSize: 11 }}>
                  <span className="status-tag status-pending">{w.code}</span>{' '}
                  <span className="font-mono">{w.path}</span>
                  {w.page !== null ? ` (p.${w.page})` : ''}: {w.message}
                </li>
              ))}
            </ul>
          </div>
        )}
      </section>

      {/* Search Form */}
      <section className="mc-card glass-panel">
        <div className="mc-card-header">
          <h2 className="mc-card-title">Search Indexed Knowledge</h2>
        </div>
        <form className="form-row-responsive" onSubmit={(e) => void handleSearch(e)}>
          <input
            type="text"
            className="input"
            placeholder="Search manuals, SOPs, vibration thresholds, tag numbers (e.g. P-12 vibration)…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            disabled={searching}
            data-testid="kb-query-input"
          />
          <select
            value={limit}
            onChange={(e) => setLimit(Number(e.target.value))}
            aria-label="Result limit"
            style={{ width: 108 }}
          >
            <option value={5}>Top 5</option>
            <option value={10}>Top 10</option>
            <option value={20}>Top 20</option>
            <option value={50}>Top 50</option>
          </select>
          <button
            type="submit"
            className="btn-primary"
            disabled={searching || !query.trim()}
            data-testid="kb-search-btn"
          >
            {searching ? 'Searching…' : 'Search'}
          </button>
        </form>

        {searchError && (
          <div className="state-box glass-inset" style={{ marginTop: 12, borderColor: 'var(--status-red)' }}>
            <AlertCircleIcon size={20} className="state-icon" />
            <div className="state-title" style={{ color: 'var(--status-red)' }}>
              Search Failed
            </div>
            <p className="state-message">{searchError}</p>
          </div>
        )}

        {hasSearched && hits.length === 0 && !searching && !searchError && (
          <div className="state-box glass-inset" style={{ marginTop: 12 }}>
            <KnowledgeIcon size={24} className="state-icon" />
            <div className="state-title">No Matching Chunks</div>
            <p className="state-message">
              No grounded evidence matched &ldquo;{query.trim()}&rdquo; in the local KB index.
            </p>
          </div>
        )}

        {hits.length > 0 && (
          <div className="hit-list" data-testid="kb-citations-list">
            {hits.map((hit, idx) => {
              const selected = selectedHit?.chunk_id === hit.chunk_id;
              return (
                <button
                  key={hit.chunk_id}
                  type="button"
                  className={`hit-card ${selected ? 'active' : ''}`}
                  onClick={() => setSelectedHit(hit)}
                  data-testid={`kb-citation-${idx}`}
                >
                  <div className="hit-head">
                    <span>
                      {idx + 1}. {hit.source_path}
                      {hit.page !== null ? ` · p.${hit.page}` : ''}
                    </span>
                    <span className="row">
                      {hit.requires_review && (
                        <span className="status-tag status-pending">NEEDS REVIEW</span>
                      )}
                      <span
                        className="badge tabular"
                        style={{ color: scoreColor(hit.score) }}
                      >
                        score {hit.score.toFixed(4)}
                      </span>
                    </span>
                  </div>
                  <div className="selectable" style={{ fontSize: 13, color: 'var(--text)' }}>
                    {truncate(hit.text, 320)}
                  </div>
                </button>
              );
            })}
          </div>
        )}

        {selectedHit && (
          <div className="mc-card glass-inset" style={{ marginTop: 14 }} data-testid="kb-citation-detail">
            <div className="mc-card-header">
              <div className="mc-card-title">Citation Detail</div>
              <button
                type="button"
                className="icon-btn glass-control"
                onClick={() => setSelectedHit(null)}
                aria-label="Close citation detail"
              >
                <CloseIcon size={15} />
              </button>
            </div>
            <div className="table-responsive" style={{ marginBottom: 10 }}>
              <table className="data-table">
                <tbody>
                  <tr>
                    <th style={{ width: 150 }}>Document ID</th>
                    <td className="font-mono">{selectedHit.doc_id}</td>
                  </tr>
                  <tr>
                    <th>Chunk ID</th>
                    <td className="font-mono">{selectedHit.chunk_id}</td>
                  </tr>
                  <tr>
                    <th>Source Path</th>
                    <td className="font-mono">{selectedHit.source_path}</td>
                  </tr>
                  <tr>
                    <th>Page</th>
                    <td className="tabular">{selectedHit.page ?? 'N/A'}</td>
                  </tr>
                  <tr>
                    <th>Score</th>
                    <td className="tabular">{selectedHit.score.toFixed(6)}</td>
                  </tr>
                  <tr>
                    <th>Human Review</th>
                    <td>
                      {selectedHit.requires_review ? (
                        <span className="status-tag status-pending">REQUIRES REVIEW</span>
                      ) : (
                        <span className="status-tag status-done">CLEAR</span>
                      )}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
            <div className="metric-label" style={{ marginBottom: 4 }}>
              Indexed Snippet (Data Only)
            </div>
            <pre className="code-block">{selectedHit.text}</pre>
          </div>
        )}
      </section>
    </div>
  );
};
