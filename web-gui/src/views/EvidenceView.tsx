import React, { useCallback, useEffect, useState } from 'react';
import { downloadArtifact, searchKb } from '../api/client';
import { useSession } from '../api/sessionStore';
import {
  AlertCircleIcon,
  CheckCircleIcon,
  EvidenceIcon,
  RefreshIcon,
} from '../components/icons';
import type { KbHit } from '../types';

export const EvidenceView: React.FC = () => {
  const { kbStatus, artifacts, refreshTelemetry, markAuthRequired } = useSession();

  const [tab, setTab] = useState<'search' | 'review' | 'artifacts'>('search');
  const [query, setQuery] = useState('P-12 vibration');
  const [hits, setHits] = useState<KbHit[]>([]);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [reviewOnly, setReviewOnly] = useState(false);
  const [selectedHit, setSelectedHit] = useState<KbHit | null>(null);
  const [downloadError, setDownloadError] = useState<string | null>(null);

  const runSearch = useCallback(
    async (qText: string) => {
      const cleaned = qText.trim();
      if (!cleaned) return;
      setSearching(true);
      setSearchError(null);
      try {
        const res = await searchKb(cleaned, 30);
        setHits(res);
        setSelectedHit(res[0] ?? null);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (msg.includes('HTTP 401')) markAuthRequired();
        setSearchError(msg);
        setHits([]);
      } finally {
        setSearching(false);
      }
    },
    [markAuthRequired],
  );

  useEffect(() => {
    void runSearch('P-12 vibration');
  }, [runSearch]);

  const visibleHits = reviewOnly ? hits.filter((h) => h.requires_review) : hits;
  const reviewHits = hits.filter((h) => h.requires_review);

  return (
    <div className="view-container" role="tabpanel" aria-label="Evidence Workbench View" data-testid="evidence-view">
      <div className="view-header">
        <div>
          <h1 className="view-title">Evidence Workbench</h1>
          <p className="view-desc">
            Inspect indexed source evidence, OCR/VLM human-review flags (`requires_review`), and SHA-256 verified output deliverables from the real daemon.
          </p>
        </div>
        <button
          type="button"
          className="btn-secondary"
          onClick={() => {
            void refreshTelemetry();
            void runSearch(query);
          }}
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <RefreshIcon size={14} />
            Refresh Evidence
          </span>
        </button>
      </div>

      {/* Real KB & Artifact Metrics */}
      <div className="metrics-grid">
        <div className="metric-card">
          <span className="metric-label">Indexed Evidence Docs</span>
          <span className="metric-value">{kbStatus ? kbStatus.doc_count : '--'}</span>
          <span className="metric-sub">Mode: {kbStatus?.kb_mode ?? '--'}</span>
        </div>
        <div className="metric-card">
          <span className="metric-label">Requires Operator Review</span>
          <span
            className="metric-value"
            style={{
              color:
                kbStatus && kbStatus.requires_review_count > 0
                  ? 'var(--status-amber)'
                  : 'var(--status-green)',
            }}
          >
            {kbStatus ? kbStatus.requires_review_count : '--'}
          </span>
          <span className="metric-sub">Scans flagged for visual inspection</span>
        </div>
        <div className="metric-card">
          <span className="metric-label">Query Matches</span>
          <span className="metric-value">{hits.length}</span>
          <span className="metric-sub">
            {reviewHits.length} require human review in set
          </span>
        </div>
        <div className="metric-card">
          <span className="metric-label">Registered Deliverables</span>
          <span className="metric-value">{artifacts.length}</span>
          <span className="metric-sub">SHA-256 tracked artifacts</span>
        </div>
      </div>

      {/* Sub-navigation Tabs */}
      <div className="row">
        <button
          type="button"
          className={tab === 'search' ? 'btn-primary' : 'btn-secondary'}
          onClick={() => setTab('search')}
        >
          Evidence Index ({visibleHits.length})
        </button>
        <button
          type="button"
          className={tab === 'review' ? 'btn-primary' : 'btn-secondary'}
          onClick={() => setTab('review')}
        >
          Review Triage ({kbStatus?.requires_review_count ?? 0})
        </button>
        <button
          type="button"
          className={tab === 'artifacts' ? 'btn-primary' : 'btn-secondary'}
          onClick={() => setTab('artifacts')}
        >
          Deliverables Cross-Check ({artifacts.length})
        </button>
      </div>

      {tab !== 'artifacts' && (
        <section className="mc-card">
          <form
            className="form-row-responsive"
            onSubmit={(e) => {
              e.preventDefault();
              void runSearch(query);
            }}
          >
            <input
              type="text"
              className="input"
              placeholder="Filter evidence chunks by keyword, tag, or filename…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            {tab === 'search' && (
              <label className="row text-muted" style={{ fontSize: 12, whiteSpace: 'nowrap', cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={reviewOnly}
                  onChange={(e) => setReviewOnly(e.target.checked)}
                />
                Flagged only
              </label>
            )}
            <button type="submit" className="btn-primary" disabled={searching || !query.trim()}>
              {searching ? 'Searching…' : 'Query Evidence'}
            </button>
          </form>

          {searchError && (
            <div className="state-box" style={{ marginTop: 12, borderColor: 'var(--status-red)' }}>
              <AlertCircleIcon size={20} className="state-icon" />
              <div className="state-title" style={{ color: 'var(--status-red)' }}>
                Evidence Query Error
              </div>
              <p className="state-message">{searchError}</p>
            </div>
          )}

          {(() => {
            const list = tab === 'review' ? reviewHits : visibleHits;
            if (list.length === 0) {
              return (
                <div className="state-box" style={{ marginTop: 12 }}>
                  <EvidenceIcon size={24} className="state-icon" />
                  <div className="state-title">
                    {tab === 'review'
                      ? 'No Review-Flagged Chunks in Current Query'
                      : 'No Indexed Evidence Matched'}
                  </div>
                  <p className="state-message">
                    {tab === 'review'
                      ? 'Try searching for a scanned asset filename (for example: scan, seal, boiler, plate) or ingest documents via Knowledge Search.'
                      : 'Enter a query above or ingest local documents in Knowledge Search.'}
                  </p>
                </div>
              );
            }
            return (
              <div className="evidence-grid">
                <div style={{ display: 'flex', flexDirection: 'column', gap: 8, minWidth: 0 }}>
                  {list.map((h) => (
                    <button
                      key={h.chunk_id}
                      type="button"
                      className="hit-card"
                      onClick={() => setSelectedHit(h)}
                      style={{
                        textAlign: 'left',
                        borderColor: selectedHit?.chunk_id === h.chunk_id ? 'var(--primary)' : undefined,
                        background: selectedHit?.chunk_id === h.chunk_id ? 'var(--surface-active)' : undefined,
                      }}
                    >
                      <div className="hit-head">
                        <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                          {h.source_path}
                          {h.page !== null ? ` · p.${h.page}` : ''}
                        </span>
                        {h.requires_review ? (
                          <span className="status-tag status-pending">NEEDS REVIEW</span>
                        ) : (
                          <span className="status-tag status-done">VERIFIED TEXT</span>
                        )}
                      </div>
                      <div className="bot-desc" style={{ color: 'var(--text)' }}>
                        {h.text.slice(0, 180)}
                        {h.text.length > 180 ? '…' : ''}
                      </div>
                    </button>
                  ))}
                </div>

                <div className="mc-card" style={{ background: 'var(--surface-elevated)' }}>
                  {selectedHit ? (
                    <>
                      <div className="mc-card-header">
                        <h3 className="mc-card-title font-mono" style={{ fontSize: 12 }}>
                          {selectedHit.source_path}
                        </h3>
                        {selectedHit.requires_review ? (
                          <span className="status-tag status-pending">NEEDS OPERATOR REVIEW</span>
                        ) : (
                          <span className="status-tag status-done">
                            <CheckCircleIcon size={11} /> INDEXED
                          </span>
                        )}
                      </div>
                      <div className="bot-desc font-mono" style={{ marginBottom: 8 }}>
                        doc: {selectedHit.doc_id} · chunk: {selectedHit.chunk_id} · score:{' '}
                        {selectedHit.score.toFixed(5)}
                        {selectedHit.page !== null ? ` · page: ${selectedHit.page}` : ''}
                      </div>
                      <div className="metric-label" style={{ marginBottom: 4 }}>
                        Extracted Chunk (DATA only)
                      </div>
                      <pre className="code-block">{selectedHit.text}</pre>
                    </>
                  ) : (
                    <div className="text-muted">Select an evidence item to inspect details.</div>
                  )}
                </div>
              </div>
            );
          })()}
        </section>
      )}

      {tab === 'artifacts' && (
        <section className="mc-card">
          {downloadError && (
            <div className="inline-card approval" style={{ marginBottom: 10 }}>
              {downloadError}
            </div>
          )}
          {artifacts.length === 0 ? (
            <div className="state-box">
              <EvidenceIcon size={24} className="state-icon" />
              <div className="state-title">No Generated Artifacts Yet</div>
              <p className="state-message">
                Ask Team Chat to produce a `.docx`, `.pptx`, `.xlsx`, or workspace deliverable to cross-check grounded outputs here.
              </p>
            </div>
          ) : (
            <div className="table-responsive">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>ID</th>
                    <th>Kind</th>
                    <th>Path</th>
                    <th>SHA-256</th>
                    <th>Action</th>
                  </tr>
                </thead>
                <tbody>
                  {artifacts.map((art) => {
                    const fname = art.path.split(/[\\/]/).pop() || `${art.id}.${art.kind}`;
                    return (
                      <tr key={art.id}>
                        <td className="font-mono">{art.id}</td>
                        <td>
                          <span className="badge">{art.kind}</span>
                        </td>
                        <td className="font-mono">{art.path}</td>
                        <td className="font-mono text-muted">{art.sha256}</td>
                        <td>
                          <button
                            type="button"
                            className="btn-secondary"
                            onClick={() => {
                              setDownloadError(null);
                              downloadArtifact(art.id, fname).catch((e) => {
                                const msg = e instanceof Error ? e.message : String(e);
                                if (msg.includes('HTTP 401')) markAuthRequired(msg);
                                setDownloadError(msg);
                              });
                            }}
                          >
                            Download
                          </button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
    </div>
  );
};
