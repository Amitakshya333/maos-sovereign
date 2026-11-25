import { useState } from 'react';
import { ingestPath, searchKb } from '../api/client';
import type { KbHit } from '../types';

interface Props {
  onAuthError: () => void;
}

export function KnowledgeView({ onAuthError }: Props) {
  const [ingestInput, setIngestInput] = useState('');
  const [ingesting, setIngesting] = useState(false);
  const [ingestStatus, setIngestStatus] = useState<string | null>(null);

  const [query, setQuery] = useState('');
  const [searching, setSearching] = useState(false);
  const [hits, setHits] = useState<KbHit[]>([]);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [hasSearched, setHasSearched] = useState(false);

  const handleIngest = async (e: React.FormEvent) => {
    e.preventDefault();
    const target = ingestInput.trim().replace(/^["']|["']$/g, '');
    if (!target || ingesting) return;

    setIngesting(true);
    setIngestStatus(null);
    try {
      const res = await ingestPath(target);
      const reviewNote =
        res.requires_review_count && res.requires_review_count > 0
          ? ` (${res.requires_review_count} flagged NEEDS REVIEW)`
          : '';
      setIngestStatus(`Ingested ${res.ingested_docs} document(s)${reviewNote}.`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) onAuthError();
      setIngestStatus(`Ingest error: ${msg}`);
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
    try {
      const data = await searchKb(q, 20);
      setHits(data);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes('HTTP 401')) onAuthError();
      setSearchError(msg);
      setHits([]);
    } finally {
      setSearching(false);
    }
  };

  return (
    <div className="page-scroll">
      <section className="panel">
        <h2>Ingest Local Documents</h2>
        <p className="bot-desc" style={{ marginBottom: 10 }}>
          Index Markdown, PDF, scanned inspection images (ONNX PP-OCRv5), or spreadsheets on-device.
        </p>
        <form className="row" onSubmit={(e) => void handleIngest(e)}>
          <input
            type="text"
            className="input"
            placeholder="Local file or folder path (e.g. C:\maos\demo\industrial)"
            value={ingestInput}
            onChange={(e) => setIngestInput(e.target.value)}
            disabled={ingesting}
          />
          <button
            type="submit"
            className="btn primary"
            disabled={ingesting || !ingestInput.trim()}
          >
            {ingesting ? 'Ingesting…' : 'Ingest Path'}
          </button>
        </form>
        {ingestStatus && (
          <div style={{ marginTop: 10 }} className="bot-desc">
            {ingestStatus}
          </div>
        )}
      </section>

      <section className="panel">
        <h2>Search Knowledge Base (BM25 + Tag Graph)</h2>
        <form className="row" onSubmit={(e) => void handleSearch(e)}>
          <input
            type="text"
            className="input"
            placeholder="Search manuals, SOPs, vibration thresholds, tag numbers (e.g. P-12 vibration)…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            disabled={searching}
          />
          <button type="submit" className="btn primary" disabled={searching || !query.trim()}>
            {searching ? 'Searching…' : 'Search'}
          </button>
        </form>

        {searchError && (
          <div className="inline-card approval" style={{ marginTop: 12 }}>
            {searchError}
          </div>
        )}

        <div className="hit-list">
          {hasSearched && hits.length === 0 && !searching && !searchError && (
            <div className="bot-desc">No matching grounded chunks found.</div>
          )}

          {hits.map((hit) => (
            <article key={hit.chunk_id} className="hit-card">
              <div className="hit-head">
                <span>
                  {hit.source_path}
                  {hit.page !== null ? ` · p.${hit.page}` : ''}
                </span>
                <span className="row">
                  {hit.requires_review && <span className="pill amber">NEEDS REVIEW</span>}
                  <span className="pill">score {hit.score.toFixed(3)}</span>
                </span>
              </div>
              <div>{hit.text}</div>
            </article>
          ))}
        </div>
      </section>
    </div>
  );
}
