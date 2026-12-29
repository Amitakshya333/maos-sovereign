import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { downloadArtifact } from '../api/client';
import { useSession } from '../api/sessionStore';
import { SegmentedAllocationBar, type AllocationSegment } from '../components/TelemetryCharts';
import { ArtifactsIcon, RefreshIcon } from '../components/icons';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  Input,
  PageFrame,
  Select,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
} from '../components/kit';
import './system.css';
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
    <PageFrame
      title="Safe Artifact Store"
      subtitle="Registered deliverables inside confined workspace storage with SHA-256 checksums and ID-indexed downloads."
      testId="artifacts-view"
      actions={
        <Button
          type="button"
          variant="secondary"
          size="sm"
          icon={<RefreshIcon size={14} />}
          onClick={() => void load()}
          disabled={refreshing}
          testId="artifacts-refresh-btn"
        >
          {refreshing ? 'Refreshing…' : 'Refresh'}
        </Button>
      }
    >
      <div className="sys-kpi-strip" aria-label="Artifact summary">
        <div className="sys-kpi">
          <span className="sys-kpi-label">Total Artifacts</span>
          <span className="sys-kpi-value">{artifacts.length}</span>
          <span className="sys-kpi-sub">Registered outputs</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Spreadsheets (XLSX)</span>
          <span className="sys-kpi-value">{countByKind.xlsx}</span>
          <span className="sys-kpi-sub">Workbooks &amp; charts</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Memos (DOCX)</span>
          <span className="sys-kpi-value">{countByKind.docx}</span>
          <span className="sys-kpi-sub">Grounded Word reports</span>
        </div>
        <div className="sys-kpi">
          <span className="sys-kpi-label">Decks (PPTX)</span>
          <span className="sys-kpi-value">{countByKind.pptx}</span>
          <span className="sys-kpi-sub">Briefing presentations</span>
        </div>
      </div>

      {artifacts.length > 1 && (
        <Card
          header={
            <>
              <span className="sys-card-title">Deliverable Breakdown</span>
              <span className="sys-note">{artifacts.length} registered outputs</span>
            </>
          }
        >
          <SegmentedAllocationBar segments={kindSegments} />
        </Card>
      )}

      {error && (
        <ErrorState
          title="Artifact Registry Error"
          message={error}
          testId="artifacts-error"
          onRetry={() => void load()}
        />
      )}

      {downloadError && (
        <div className="sys-alert sys-alert--error" role="alert">
          Download error: {downloadError}
        </div>
      )}

      <Card
        padded={false}
        header={
          <>
            <span className="row" style={{ flex: '1 1 auto', gap: 'var(--space-8)', flexWrap: 'nowrap' }}>
              <Select
                value={kindFilter}
                onChange={(e) => setKindFilter(e.target.value)}
                aria-label="Filter artifact kind"
                className="sys-kind-select"
              >
                <option value="all">All Kinds</option>
                <option value="xlsx">xlsx</option>
                <option value="docx">docx</option>
                <option value="pptx">pptx</option>
                <option value="png">png</option>
                <option value="text">text</option>
              </Select>
              <Input
                type="text"
                placeholder="Search by artifact ID, filename, or SHA-256…"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                aria-label="Search artifacts"
              />
            </span>
            <span className="sys-note">Showing {filtered.length} artifact(s)</span>
          </>
        }
      >
        <div style={{ padding: 'var(--space-16)' }}>
          {error && artifacts.length === 0 ? (
            <p className="sys-note">
              Artifact list unavailable while <code className="inline-code">/api/artifacts</code> is failing.
            </p>
          ) : loading ? (
            <>
              <Skeleton variant="rows" rows={4} testId="artifacts-loading" />
              <p className="sys-note">Loading Artifacts Registry…</p>
            </>
          ) : filtered.length === 0 ? (
            <EmptyState
              testId="artifacts-empty"
              icon={<ArtifactsIcon size={24} />}
              title="No Artifacts Registered"
              description={
                <>
                  No deliverables match the current filter. Approved{' '}
                  <code className="inline-code">make_xlsx</code>,{' '}
                  <code className="inline-code">make_docx</code>,{' '}
                  <code className="inline-code">make_pptx</code>, and sandbox outputs appear here automatically.
                </>
              }
            />
          ) : (
            <Table>
              <TableHead>
                <TableRow>
                  <TableHeaderCell>Artifact ID</TableHeaderCell>
                  <TableHeaderCell>Kind</TableHeaderCell>
                  <TableHeaderCell>Relative Path</TableHeaderCell>
                  <TableHeaderCell>SHA-256 Digest</TableHeaderCell>
                  <TableHeaderCell>Action</TableHeaderCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {filtered.map((art) => (
                  <TableRow key={art.id} data-testid={`artifact-row-${art.id}`}>
                    <TableCell mono>{art.id}</TableCell>
                    <TableCell>
                      <Badge tone="muted">{art.kind}</Badge>
                    </TableCell>
                    <TableCell mono>{art.path}</TableCell>
                    <TableCell mono className="sys-digest-cell" title={art.sha256}>{art.sha256}</TableCell>
                    <TableCell>
                      <Button
                        type="button"
                        variant="primary"
                        size="sm"
                        onClick={() => void handleDownload(art)}
                      >
                        Download
                      </Button>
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
