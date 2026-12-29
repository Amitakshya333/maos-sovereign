import React, { useMemo, useState } from 'react';
import { ingestPath, searchKb } from '../api/client';
import { useSession } from '../api/sessionStore';
import { SegmentedAllocationBar, type AllocationSegment } from '../components/TelemetryCharts';
import { CloseIcon, KnowledgeIcon, RefreshIcon } from '../components/icons';
import type { FailedIngestFile, IngestWarning, KbHit } from '../types';
import {
  Button,
  Card,
  EmptyState,
  ErrorState,
  IconButton,
  Input,
  PageFrame,
  Select,
  Table,
  TableBody,
  TableCell,
  TableHeaderCell,
  TableRow,
} from '../components/kit';
import './knowledge.css';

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
    ];
  }, [kbStatus]);

  return (
    <PageFrame
      title="Knowledge Search & Ingestion"
      subtitle="Local SQLite FTS5 and vector hybrid index grounded directly in indexed manuals, guides, and workspace documents."
      testId="knowledge-view"
      actions={
        <Button
          variant="secondary"
          size="sm"
          icon={<RefreshIcon size={14} />}
          onClick={() => void handleRefreshStatus()}
          disabled={refreshingStatus}
          title="Refresh KB counts"
        >
          {refreshingStatus ? 'Refreshing…' : 'Refresh Index'}
        </Button>
      }
    >

      <div className="kb-status-row" data-testid="kb-status-box">
        <div className="kb-status-cell">
          <span className="kb-status-label">KB Mode</span>
          <span className="kb-status-value" data-testid="kb-mode-value">
            {kbStatus ? kbStatus.kb_mode.toUpperCase() : '--'}
          </span>
          <span className="kb-status-sub">Configured search engine</span>
        </div>
        <div className="kb-status-cell">
          <span className="kb-status-label">Indexed Documents</span>
          <span className="kb-status-value" data-testid="kb-doc-count">
            {kbStatus ? kbStatus.doc_count : '--'}
          </span>
          <span className="kb-status-sub">Distinct docs in SQLite</span>
        </div>
        <div className="kb-status-cell">
          <span className="kb-status-label">Chunks / Vectors</span>
          <span className="kb-status-value">
            {kbStatus ? `${kbStatus.chunk_count} / ${kbStatus.vector_count}` : '--'}
          </span>
          <span className="kb-status-sub">Indexed segments vs embeddings</span>
        </div>
        <div className="kb-status-cell">
          <span className="kb-status-label">Requires Review</span>
          <span
            className={`kb-status-value${
              kbStatus && kbStatus.requires_review_count > 0 ? ' kb-status-value--warn' : ''
            }`}
          >
            {kbStatus ? kbStatus.requires_review_count : '--'}
          </span>
          <span className="kb-status-sub">Flagged OCR / low-confidence items</span>
        </div>
      </div>

      {kbStatus && kbStatus.doc_count > 0 && (
        <Card
          header={
            <div className="kb-card-head">
              <span className="kb-card-title">Document Review Balance</span>
              <span className="kb-card-meta">
                {kbStatus.doc_count} indexed doc(s) · {kbStatus.chunk_count} chunks
              </span>
            </div>
          }
        >
          <SegmentedAllocationBar segments={indexSegments} />
        </Card>
      )}

      <Card
        header={
          <div className="kb-card-head">
            <span className="kb-card-title">Ingest Confined Path</span>
            <span className="kb-card-meta">
              Confined to <code className="inline-code">workspace_root</code> or configured{' '}
              <code className="inline-code">ingest_roots</code>
            </span>
          </div>
        }
      >
        <form className="kb-form-row" onSubmit={(e) => void handleIngest(e)}>
          <Input
            type="text"
            mono
            placeholder="Local file or folder path inside workspace or ingest roots…"
            value={ingestInput}
            onChange={(e) => setIngestInput(e.target.value)}
            disabled={ingesting}
            testId="kb-ingest-input"
          />
          <Button
            type="submit"
            variant="primary"
            disabled={ingesting || !ingestInput.trim()}
            testId="kb-ingest-btn"
          >
            {ingesting ? 'Ingesting…' : 'Ingest Path'}
          </Button>
        </form>

        {ingestStatus && <div className="kb-note">{ingestStatus}</div>}
        {ingestError && (
          <div className="kb-note kb-note--error" role="alert">
            <strong>Ingest error:</strong> {ingestError}
          </div>
        )}
        {ingestFailures.length > 0 && (
          <div className="kb-note kb-note--error">
            <strong>Failed files ({ingestFailures.length}):</strong>
            <ul className="kb-failure-list">
              {ingestFailures.map((f) => (
                <li key={`${f.path}:${f.reason}`} className="font-mono">
                  {f.path}: {f.reason}
                </li>
              ))}
            </ul>
          </div>
        )}
        {ingestWarnings.length > 0 && (
          <div className="kb-note">
            <strong>Warnings ({ingestWarnings.length}):</strong>
            <ul className="kb-failure-list">
              {ingestWarnings.map((w, idx) => (
                <li key={`${w.path}:${w.code}:${idx}`}>
                  <span className="status-tag status-pending">{w.code}</span>{' '}
                  <span className="font-mono">{w.path}</span>
                  {w.page !== null ? ` (p.${w.page})` : ''}: {w.message}
                </li>
              ))}
            </ul>
          </div>
        )}
      </Card>

      <Card header={<span className="kb-card-title">Search Indexed Knowledge</span>}>
        <form className="kb-form-row" onSubmit={(e) => void handleSearch(e)}>
          <Input
            type="text"
            placeholder="Search indexed manuals, guides, and workspace documents (e.g. quarterly revenue summary)…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            disabled={searching}
            testId="kb-query-input"
          />
          <Select
            value={limit}
            onChange={(e) => setLimit(Number(e.target.value))}
            aria-label="Result limit"
            className="kb-limit-select"
          >
            <option value={5}>Top 5</option>
            <option value={10}>Top 10</option>
            <option value={20}>Top 20</option>
            <option value={50}>Top 50</option>
          </Select>
          <Button
            type="submit"
            variant="primary"
            disabled={searching || !query.trim()}
            testId="kb-search-btn"
          >
            {searching ? 'Searching…' : 'Search'}
          </Button>
        </form>

        {searchError && (
          <ErrorState title="Search Failed" message={searchError} className="kb-state-spaced" />
        )}

        {hasSearched && hits.length === 0 && !searching && !searchError && (
          <EmptyState
            className="kb-state-spaced"
            icon={<KnowledgeIcon size={24} />}
            title="No Matching Chunks"
            description={`No grounded evidence matched "${query.trim()}" in the local KB index.`}
          />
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
                  <div className="selectable kb-hit-text">
                    {truncate(hit.text, 320)}
                  </div>
                </button>
              );
            })}
          </div>
        )}

        {selectedHit && (
          <Card
            testId="kb-citation-detail"
            className="kb-state-spaced"
            header={
              <div className="kb-card-head">
                <span className="kb-card-title">Citation Detail</span>
                <IconButton
                  label="Close citation detail"
                  size="sm"
                  className="kb-close-btn"
                  onClick={() => setSelectedHit(null)}
                >
                  <CloseIcon size={15} />
                </IconButton>
              </div>
            }
          >
            <div className="kb-citation-table-wrap">
              <Table>
                <TableBody>
                  <TableRow>
                    <TableHeaderCell>Document ID</TableHeaderCell>
                    <TableCell className="font-mono">{selectedHit.doc_id}</TableCell>
                  </TableRow>
                  <TableRow>
                    <TableHeaderCell>Chunk ID</TableHeaderCell>
                    <TableCell className="font-mono">{selectedHit.chunk_id}</TableCell>
                  </TableRow>
                  <TableRow>
                    <TableHeaderCell>Source Path</TableHeaderCell>
                    <TableCell className="font-mono">{selectedHit.source_path}</TableCell>
                  </TableRow>
                  <TableRow>
                    <TableHeaderCell>Page</TableHeaderCell>
                    <TableCell className="tabular">{selectedHit.page ?? 'N/A'}</TableCell>
                  </TableRow>
                  <TableRow>
                    <TableHeaderCell>Score</TableHeaderCell>
                    <TableCell className="tabular">{selectedHit.score.toFixed(6)}</TableCell>
                  </TableRow>
                  <TableRow>
                    <TableHeaderCell>Human Review</TableHeaderCell>
                    <TableCell>
                      {selectedHit.requires_review ? (
                        <span className="status-tag status-pending">REQUIRES REVIEW</span>
                      ) : (
                        <span className="status-tag status-done">CLEAR</span>
                      )}
                    </TableCell>
                  </TableRow>
                </TableBody>
              </Table>
            </div>
            <div className="metric-label kb-citation-snippet-label">
              Indexed Snippet (Data Only)
            </div>
            <pre className="code-block">{selectedHit.text}</pre>
          </Card>
        )}
      </Card>
    </PageFrame>
  );
};
