// DESIGN.md D5/D7 Library View:
// Left filter sidebar (All files · Recent · Not in a folder · per coworker) + Grid/List + Preview.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { downloadArtifact, fetchArtifacts } from '../api/client';
import { CoworkerAvatar } from './CoworkerAvatar';
import { buildCoworkerRoster, formatRelativeTime } from './coworkerHelpers';
import { fetchArtifactTextPreview, getDiscoveryStatus, getRingConfig, getThreadFiles, listLibraryFiles, listThreads } from './ringClient';
import type { DomainModel, RingAgentInfo } from './ringTypes';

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
    <div className="cw-split-page" data-testid="library-view">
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
          <header className="cw-mem-head">
            <div>
              <h1 className="cw-inbox-hero-title">Library</h1>
              <p className="cw-inbox-hero-sub">
                Files you attached and deliverables created by your coworkers.
              </p>
            </div>
            <div className="cw-mem-head-actions">
              <input
                type="search"
                placeholder="Filter files…"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                aria-label="Filter library files"
              />
              <div className="cw-segmented" role="group" aria-label="Library sort" data-testid="library-sort">
                <button
                  type="button"
                  className={`cw-seg-btn ${sortMode === 'newest' ? 'active' : ''}`}
                  onClick={() => setSortMode('newest')}
                >
                  Newest
                </button>
                <button
                  type="button"
                  className={`cw-seg-btn ${sortMode === 'name' ? 'active' : ''}`}
                  onClick={() => setSortMode('name')}
                >
                  Name
                </button>
              </div>
              <div className="cw-segmented" role="group" aria-label="Library layout">
                <button
                  type="button"
                  className={`cw-seg-btn ${layout === 'list' ? 'active' : ''}`}
                  onClick={() => setLayout('list')}
                >
                  List
                </button>
                <button
                  type="button"
                  className={`cw-seg-btn ${layout === 'grid' ? 'active' : ''}`}
                  onClick={() => setLayout('grid')}
                >
                  Grid
                </button>
              </div>
            </div>
          </header>

          {errorMsg && (
            <div role="alert" className="cw-error-banner">
              {errorMsg}
            </div>
          )}

          {!loading && !errorMsg && filtered.length === 0 && (
            <div className="cw-d7-card" data-testid="library-placeholder">
              <h2 className="cw-d7-title">No files yet.</h2>
              <p className="cw-d7-body">
                Files you attach and files your coworkers make show up here.
              </p>
              <button type="button" className="cw-btn" onClick={onGoCoworkers}>
                Open Coworkers
              </button>
            </div>
          )}

          {filtered.length > 0 && (
            <div className={layout === 'grid' ? 'cw-lib-grid' : 'cw-mem-list'} data-testid="library-items">
              {filtered.map((row) => (
                <div key={row.id} className={layout === 'grid' ? 'cw-ctx-card cw-lib-card' : 'cw-mem-row'}>
                  <div className="cw-mem-row-body">
                    <div className="cw-mem-val">{row.name}</div>
                    <div className="cw-mem-quote">
                      {row.kind.toUpperCase()} · {row.role === 'produced' ? 'Created' : 'Attached'}
                      {row.createdAt ? ` · ${formatRelativeTime(row.createdAt)}` : ''}
                    </div>
                  </div>
                  <div className="cw-mem-row-actions">
                    <button type="button" className="cw-mini-btn" onClick={() => void openPreview(row)}>
                      Preview
                    </button>
                    {row.artifactId && (
                      <button
                        type="button"
                        className="cw-mini-btn"
                        onClick={() =>
                          void downloadArtifact(row.artifactId!, row.name).catch((err: unknown) =>
                            setErrorMsg(err instanceof Error ? err.message : 'Download failed.'),
                          )
                        }
                      >
                        Save copy
                      </button>
                    )}
                  </div>
                </div>
              ))}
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
                <button type="button" className="cw-mini-btn" onClick={() => setSelectedFile(null)}>
                  Close
                </button>
              </div>
              {previewError && (
                <div role="alert" className="cw-error-banner" data-testid="library-preview-error">
                  <span>{previewError}</span>{' '}
                  <button
                    type="button"
                    className="cw-mini-btn"
                    onClick={() => void openPreview(selectedFile)}
                    data-testid="library-preview-retry"
                  >
                    Retry
                  </button>
                </div>
              )}
              <pre className="ring-preview-pre">{previewText}</pre>
            </section>
          )}
        </div>
      </div>
    </div>
  );
};
