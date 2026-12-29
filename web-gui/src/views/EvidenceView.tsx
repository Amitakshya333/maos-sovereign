import React, { useCallback, useEffect, useState } from 'react';
import { downloadArtifact, searchKb } from '../api/client';
import { useSession } from '../api/sessionStore';
import { EvidenceIcon, RefreshIcon } from '../components/icons';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  Input,
  PageFrame,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
  Tabs,
} from '../components/kit';
import './system.css';
import type { KbHit } from '../types';

export const EvidenceView: React.FC = () => {
  const { kbStatus, artifacts, refreshTelemetry, markAuthRequired } = useSession();

  const [tab, setTab] = useState<'search' | 'review' | 'artifacts'>('search');
  const [query, setQuery] = useState('quarterly revenue summary');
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
    void runSearch('quarterly revenue summary');
  }, [runSearch]);

  const visibleHits = reviewOnly ? hits.filter((h) => h.requires_review) : hits;
  const reviewHits = hits.filter((h) => h.requires_review);

  return (
    <PageFrame
      title="Evidence Workbench"
      subtitle="Inspect indexed source evidence, OCR and VLM human-review flags, and SHA-256 verified output deliverables."
      testId="evidence-view"
      actions={
        <Button
          type="button"
          variant="secondary"
          size="sm"
          icon={<RefreshIcon size={14} />}
          onClick={() => {
            void refreshTelemetry();
            void runSearch(query);
          }}
        >
          Refresh Evidence
        </Button>
      }
    >
      <div className="sys-kpi-strip" aria-label="Evidence summary">
        <div className="sys-kpi">
          <span className="sys-kpi-label">Indexed Evidence Docs</span>
          <span className="sys-kpi-value">{kbStatus ? kbStatus.doc_count : '--'}</span>
          <span className="sys-kpi-sub">Mode: {kbStatus?.kb_mode ?? '--'}</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Requires Operator Review</span>
          <span
            className="sys-kpi-value"
            style={{
              color:
                kbStatus && kbStatus.requires_review_count > 0
                  ? 'var(--warning)'
                  : 'var(--success)',
            }}
          >
            {kbStatus ? kbStatus.requires_review_count : '--'}
          </span>
          <span className="sys-kpi-sub">Scans flagged for visual inspection</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Query Matches</span>
          <span className="sys-kpi-value">{hits.length}</span>
          <span className="sys-kpi-sub">{reviewHits.length} require human review in set</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Registered Deliverables</span>
          <span className="sys-kpi-value">{artifacts.length}</span>
          <span className="sys-kpi-sub">SHA-256 tracked artifacts</span>
        </div>
      </div>

      <Tabs
        ariaLabel="Evidence sections"
        value={tab}
        onChange={setTab}
        items={[
          { id: 'search', label: `Evidence Index (${visibleHits.length})` },
          { id: 'review', label: `Review Triage (${kbStatus?.requires_review_count ?? 0})` },
          { id: 'artifacts', label: `Deliverables Cross-Check (${artifacts.length})` },
        ]}
      />

      {tab !== 'artifacts' && (
        <Card>
          <form
            className="form-row-responsive evidence-search-row"
            style={{ flexWrap: 'nowrap', gap: 'var(--space-8)', alignItems: 'center' }}
            onSubmit={(e) => {
              e.preventDefault();
              void runSearch(query);
            }}
          >
            <Input
              type="text"
              placeholder="Filter evidence chunks by keyword, tag, or filename…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Filter evidence chunks"
            />
            {tab === 'search' && (
              <Switch
                checked={reviewOnly}
                onChange={setReviewOnly}
                label="Flagged only"
              />
            )}
            <Button type="submit" variant="primary" size="sm" disabled={searching || !query.trim()}>
              {searching ? 'Searching…' : 'Query Evidence'}
            </Button>
          </form>

          {searchError && (
            <div style={{ marginTop: 12 }}>
              <ErrorState title="Evidence Query Error" message={searchError} />
            </div>
          )}

          {(() => {
            const list = tab === 'review' ? reviewHits : visibleHits;
            if (list.length === 0) {
              return (
                <div style={{ marginTop: 12 }}>
                  <EmptyState
                    icon={<EvidenceIcon size={24} />}
                    title={
                      tab === 'review'
                        ? 'No Review-Flagged Chunks in Current Query'
                        : 'No Indexed Evidence Matched'
                    }
                    description={
                      tab === 'review'
                        ? 'Try searching for a document filename (for example: scan, invoice, receipt, form) or ingest documents via Knowledge Search.'
                        : 'Enter a query above or ingest local documents in Knowledge Search.'
                    }
                  />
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
                      className={`hit-card ${selectedHit?.chunk_id === h.chunk_id ? 'active' : ''}`}
                      onClick={() => setSelectedHit(h)}
                    >
                      <div className="hit-head">
                        <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                          {h.source_path}
                          {h.page !== null ? ` · p.${h.page}` : ''}
                        </span>
                        {h.requires_review ? (
                          <Badge tone="warn">NEEDS REVIEW</Badge>
                        ) : (
                          <Badge tone="ok">VERIFIED TEXT</Badge>
                        )}
                      </div>
                      <div className="sys-desc" style={{ color: 'var(--text)' }}>
                        {h.text.slice(0, 180)}
                        {h.text.length > 180 ? '…' : ''}
                      </div>
                    </button>
                  ))}
                </div>

                <Card
                  padded={false}
                  header={
                    selectedHit ? (
                      <>
                        <span className="sys-card-title font-mono">{selectedHit.source_path}</span>
                        {selectedHit.requires_review ? (
                          <Badge tone="warn">NEEDS OPERATOR REVIEW</Badge>
                        ) : (
                          <Badge tone="ok" dot>INDEXED</Badge>
                        )}
                      </>
                    ) : undefined
                  }
                >
                  <div style={{ padding: 'var(--space-16)' }}>
                    {selectedHit ? (
                      <>
                        <div className="sys-desc" style={{ marginBottom: 8 }}>
                          doc: <span className="font-mono">{selectedHit.doc_id}</span> · chunk:{' '}
                          <span className="font-mono">{selectedHit.chunk_id}</span> · score:{' '}
                          {selectedHit.score.toFixed(5)}
                          {selectedHit.page !== null ? ` · page: ${selectedHit.page}` : ''}
                        </div>
                        <div className="metric-label" style={{ marginBottom: 4 }}>
                          Extracted Chunk (Data Only)
                        </div>
                        <pre className="code-block">{selectedHit.text}</pre>
                      </>
                    ) : (
                      <p className="sys-note">Select an evidence item to inspect details.</p>
                    )}
                  </div>
                </Card>
              </div>
            );
          })()}
        </Card>
      )}

      {tab === 'artifacts' && (
        <Card padded={false} header={<span className="sys-card-title">Deliverables Cross-Check</span>}>
          <div style={{ padding: 'var(--space-16)' }}>
            {downloadError && (
              <div className="sys-alert sys-alert--error" role="alert">
                {downloadError}
              </div>
            )}
            {artifacts.length === 0 ? (
              <EmptyState
                icon={<EvidenceIcon size={24} />}
                title="No Generated Artifacts Yet"
                description={
                  <>
                    Ask Team Chat to produce a <code className="inline-code">.docx</code>,{' '}
                    <code className="inline-code">.pptx</code>,{' '}
                    <code className="inline-code">.xlsx</code>, or workspace deliverable to cross-check
                    grounded outputs here.
                  </>
                }
              />
            ) : (
              <Table>
                <TableHead>
                  <TableRow>
                    <TableHeaderCell>ID</TableHeaderCell>
                    <TableHeaderCell>Kind</TableHeaderCell>
                    <TableHeaderCell>Path</TableHeaderCell>
                    <TableHeaderCell>SHA-256</TableHeaderCell>
                    <TableHeaderCell>Action</TableHeaderCell>
                  </TableRow>
                </TableHead>
                <TableBody>
                  {artifacts.map((art) => {
                    const fname = art.path.split(/[\/]/).pop() || `${art.id}.${art.kind}`;
                    return (
                      <TableRow key={art.id}>
                        <TableCell mono>{art.id}</TableCell>
                        <TableCell>
                          <Badge tone="muted">{art.kind}</Badge>
                        </TableCell>
                        <TableCell mono>{art.path}</TableCell>
                        <TableCell mono>{art.sha256}</TableCell>
                        <TableCell>
                          <Button
                            type="button"
                            variant="secondary"
                            size="sm"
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
                          </Button>
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
            )}
          </div>
        </Card>
      )}
    </PageFrame>
  );
};
