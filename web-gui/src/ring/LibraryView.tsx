// DESIGN.md D5/D7 Library View:
// Left filter sidebar (All files · Recent · Not in a folder · per coworker) + Grid/List + Preview.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { downloadArtifact, fetchArtifacts } from '../api/client';
import { CoworkerAvatar } from './CoworkerAvatar';
import { buildCoworkerRoster, formatRelativeTime } from './coworkerHelpers';
import { fetchArtifactTextPreview, getDiscoveryStatus, getRingConfig, getThreadFiles, listLibraryFiles, listThreads } from './ringClient';
import type { DomainModel, RingAgentInfo } from './ringTypes';
import {
  Button,
  EmptyState,
  Input,
  PageFrame,
  Segmented,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
} from '../components/kit';
import './library.css';

interface LibraryFileRow {
  id: string;
  name: string;
  kind: string;
  vpath?: string;
  botId: string;
  createdAt: string;
  role: 'produced' | 'read';
  artifactId?: string;
}

export interface LibraryViewProps {
  onGoCoworkers: () => void;
}

export const LibraryView: React.FC<LibraryViewProps> = ({ onGoCoworkers }) => {
  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [files, setFiles] = useState<LibraryFileRow[]>([]);
  const [filter, setFilter] = useState<string>('all');
  const [layout, setLayout] = useState<'grid' | 'list'>('list');
  const [query, setQuery] = useState('');
  const [selectedFile, setSelectedFile] = useState<LibraryFileRow | null>(null);
  const [sortMode, setSortMode] = useState<'newest' | 'name'>('newest');
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewText, setPreviewText] = useState<string>('');
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // R2-P7-04: bring the preview card into view as soon as it opens/changes.
  const previewRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (selectedFile) {
      previewRef.current?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedFile]);

  const roster = useMemo(() => buildCoworkerRoster(agents, domain), [agents, domain]);

  const loadFiles = useCallback(async () => {
    setErrorMsg(null);
    try {
      const [cfgRes, domRes, arts, threads] = await Promise.all([
        getRingConfig().catch(() => null),
        getDiscoveryStatus().catch(() => null),
        fetchArtifacts(),
        listThreads(30),
      ]);
      setAgents(cfgRes?.agents ?? []);
      setDomain(domRes?.domain ?? null);

      const seen = new Map<string, LibraryFileRow>();
      const libraryFiles = await listLibraryFiles().catch(() => []);
      if (libraryFiles.length > 0) {
        for (const f of libraryFiles) {
          if (!seen.has(f.vpath)) {
            seen.set(f.vpath, {
              id: f.doc_handle || f.vpath,
              name: f.name,
              kind: f.kind,
              vpath: f.vpath,
              botId: f.bot_id || '',
              createdAt: f.created_at ?? '',
              role: f.role,
            });
          }
        }
      } else {
        const perThread = await Promise.all(
          threads.map(async (t) => ({
            botId: t.bot_id || 'lead',
            items: await getThreadFiles(t.thread_id).catch(() => []),
          })),
        );
        for (const group of perThread) {
          for (const f of group.items) {
            if (!seen.has(f.vpath)) {
              seen.set(f.vpath, {
                id: f.doc_handle || f.vpath,
                name: f.name,
                kind: f.kind,
                vpath: f.vpath,
                botId: group.botId,
                createdAt: f.created_at ?? '',
                role: f.role,
              });
            }
          }
        }
      }
      for (const a of arts) {
        const name = a.path.split(/[\\/]/).pop() || a.id;
        const matched = [...seen.values()].find(
          (row) => row.vpath === a.path || row.name === name,
        );
        seen.set(a.path || a.id, {
          id: a.id,
          name,
          kind: a.kind || 'file',
          vpath: a.path,
          botId: matched?.botId ?? '',
          createdAt: matched?.createdAt ?? (a as typeof a & { created_at?: string }).created_at ?? '',
          role: 'produced',
          artifactId: a.id,
        });
      }
      setFiles([...seen.values()]);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Unable to load library files.');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadFiles();
  }, [loadFiles]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const rows = files.filter((f) => {
      if (filter === 'unfiled' && /[\\/]/.test(f.vpath ?? '')) return false;
      if (filter === 'recent') {
        const ageMs = Date.now() - Date.parse(f.createdAt || '');
        if (Number.isFinite(ageMs) && ageMs > 7 * 86400_000) return false;
      }
      if (filter !== 'all' && filter !== 'recent' && filter !== 'unfiled' && f.botId !== filter) {
        return false;
      }
      if (q && !f.name.toLowerCase().includes(q) && !(f.vpath ?? '').toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
    return [...rows].sort((a, b) =>
      sortMode === 'name'
        ? a.name.localeCompare(b.name)
        : Date.parse(b.createdAt || '') - Date.parse(a.createdAt || ''),
    );
  }, [files, filter, query, sortMode]);

  const openPreview = async (row: LibraryFileRow) => {
    setSelectedFile(row);
    setPreviewError(null);
    const ext = row.name.split('.').pop()?.toLowerCase() ?? '';
    const isTextPreviewable =
      row.kind === 'text' || ['txt', 'md', 'csv', 'json', 'log', 'html', 'xml', 'yaml', 'yml'].includes(ext);
    if (row.artifactId && isTextPreviewable) {
      setPreviewText('Loading preview…');
      try {
        const res = await fetchArtifactTextPreview(row.artifactId);
        setPreviewText(res.truncated ? `${res.text}\n… (preview truncated)` : res.text);
        return;
      } catch (err) {
        setPreviewError(err instanceof Error ? err.message : 'Preview could not be loaded.');
        setPreviewText('');
        return;
      }
    }
    setPreviewText(`${row.name}\nKind: ${row.kind}\nLocation: ${row.vpath ?? 'Workspace'}\nRole: ${row.role}`);
  };

  return (
    <PageFrame
      wide
      title="Library"
      subtitle="Files you attached and deliverables created by your coworkers."
      testId="library-view"
      actions={
        <div className="lib-actions">
          <Input
            type="search"
            placeholder="Filter files…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="Filter library files"
          />
          <Segmented
            ariaLabel="Library sort"
            testId="library-sort"
            value={sortMode}
            onChange={(v) => setSortMode(v as 'newest' | 'name')}
            options={[
              { value: 'newest', label: 'Newest' },
              { value: 'name', label: 'Name' },
            ]}
          />
          <Segmented
            ariaLabel="Library layout"
            value={layout}
            onChange={(v) => setLayout(v as 'grid' | 'list')}
            options={[
              { value: 'list', label: 'List' },
              { value: 'grid', label: 'Grid' },
            ]}
          />
        </div>
      }
    >
      <div className="lib-split">
      <aside className="cw-split-nav" aria-label="Library filters">
        <div className="cw-section-label">LIBRARY</div>
        <button
          type="button"
          className={`cw-nav-item ${filter === 'all' ? 'active' : ''}`}
          onClick={() => setFilter('all')}
        >
          <span>All files</span>
          <span className="cw-settings-link-meta">{files.length}</span>
        </button>
        <button
          type="button"
          className={`cw-nav-item ${filter === 'recent' ? 'active' : ''}`}
          onClick={() => setFilter('recent')}
        >
          <span>Recent</span>
        </button>
        <button
          type="button"
          className={`cw-nav-item ${filter === 'unfiled' ? 'active' : ''}`}
          onClick={() => setFilter('unfiled')}
        >
          <span>Not in a folder</span>
        </button>

        <div className="cw-section-label">BY COWORKER</div>
        {roster.map((cw) => (
          <button
            key={cw.id}
            type="button"
            className={`cw-nav-item ${filter === cw.id ? 'active' : ''}`}
            onClick={() => setFilter(cw.id)}
          >
            <CoworkerAvatar
              name={cw.name}
              initials={cw.avatar}
              color={cw.avatarColor}
              glyph={cw.avatarGlyph}
              size={20}
            />
            <span>{cw.name}</span>
          </button>
        ))}
      </aside>

      <div className="cw-page-scroll cw-split-main">
        <div className="cw-page-inner cw-page-wide">

          {errorMsg && (
            <div role="alert" className="cw-error-banner">
              {errorMsg}
            </div>
          )}

          {!loading && !errorMsg && filtered.length === 0 && (
            <EmptyState
              testId="library-placeholder"
              title="No files yet."
              description="Files you attach and files your coworkers make show up here."
              action={
                <Button variant="secondary" size="sm" onClick={onGoCoworkers}>
                  Open Coworkers
                </Button>
              }
            />
          )}

          {filtered.length > 0 && (
            <div data-testid="library-items">
              {layout === 'grid' ? (
                <div className="cw-lib-grid">
                  {filtered.map((row) => (
                    <div key={row.id} className="cw-ctx-card cw-lib-card">
                      <div className="cw-mem-row-body">
                        <div className="cw-mem-val">{row.name}</div>
                        <div className="cw-mem-quote">
                          {row.kind.toUpperCase()} · {row.role === 'produced' ? 'Created' : 'Attached'}
                          {row.createdAt ? ` · ${formatRelativeTime(row.createdAt)}` : ''}
                        </div>
                      </div>
                      <div className="cw-mem-row-actions">
                        <Button size="sm" variant="ghost" onClick={() => void openPreview(row)}>
                          Preview
                        </Button>
                        {row.artifactId && (
                          <Button
                            size="sm"
                            variant="secondary"
                            onClick={() =>
                              void downloadArtifact(row.artifactId!, row.name).catch((err: unknown) =>
                                setErrorMsg(err instanceof Error ? err.message : 'Download failed.'),
                              )
                            }
                          >
                            Save copy
                          </Button>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              ) : (
                <Table>
                  <TableHead>
                    <TableRow>
                      <TableHeaderCell>Name</TableHeaderCell>
                      <TableHeaderCell>Kind</TableHeaderCell>
                      <TableHeaderCell>Source</TableHeaderCell>
                      <TableHeaderCell>Date</TableHeaderCell>
                      <TableHeaderCell>{''}</TableHeaderCell>
                    </TableRow>
                  </TableHead>
                  <TableBody>
                    {filtered.map((row) => (
                      <TableRow key={row.id}>
                        <TableCell>{row.name}</TableCell>
                        <TableCell className="font-mono">{row.kind.toUpperCase()}</TableCell>
                        <TableCell>{row.role === 'produced' ? 'Created' : 'Attached'}</TableCell>
                        <TableCell className="font-mono">
                          {row.createdAt ? formatRelativeTime(row.createdAt) : ''}
                        </TableCell>
                        <TableCell>
                          <Button size="sm" variant="ghost" onClick={() => void openPreview(row)}>
                            Preview
                          </Button>
                          {row.artifactId && (
                            <Button
                              size="sm"
                              variant="secondary"
                              onClick={() =>
                                void downloadArtifact(row.artifactId!, row.name).catch((err: unknown) =>
                                  setErrorMsg(err instanceof Error ? err.message : 'Download failed.'),
                                )
                              }
                            >
                              Save copy
                            </Button>
                          )}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </div>
          )}

          {selectedFile && (
            <section
              ref={previewRef}
              className="cw-ctx-card cw-lib-preview"
              data-testid="library-preview"
            >
              <div className="cw-inbox-card-top">
                <div className="cw-ctx-title">{selectedFile.name}</div>
                <Button size="sm" variant="ghost" onClick={() => setSelectedFile(null)}>
                  Close
                </Button>
              </div>
              {previewError && (
                <div role="alert" className="cw-error-banner" data-testid="library-preview-error">
                  <span>{previewError}</span>{' '}
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => void openPreview(selectedFile)}
                    testId="library-preview-retry"
                  >
                    Retry
                  </Button>
                </div>
              )}
              <pre className="ring-preview-pre">{previewText}</pre>
            </section>
          )}
        </div>
      </div>
      </div>
    </PageFrame>
  );
};
