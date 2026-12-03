// Tool chips + live text + status lines. role=log announces each finished
// step once; streaming tokens render in a live=off span until the step
// result lands as one announced line.
import { useState } from 'react';
import type { FeedEntry } from './ringReducer';

function ToolChip({ name, args_summary, result_summary, status }: { name: string; args_summary: string; result_summary: string | null; status: string }) {
  const [expanded, setExpanded] = useState(false);
  const label = args_summary ? `${name} ${args_summary}` : name;
  return (
    <div className="ring-tool-chip">
      <button
        type="button"
        aria-expanded={expanded}
        aria-label={`Tool activity: ${label}`}
        onClick={() => setExpanded((v) => !v)}
        className="ring-tool-chip-btn"
      >
        <span aria-hidden="true">{status === 'running' ? '…' : status === 'done' ? '✓' : '✕'}</span>
        <span>▸ {label}</span>
        {result_summary && <span className="ring-tool-result-inline">→ {result_summary}</span>}
      </button>
      {expanded && (
        <div className="ring-tool-detail">
          {!result_summary && <div>Running…</div>}
          {result_summary && <div>{result_summary}</div>}
          <div className="ring-muted">status: {status}</div>
        </div>
      )}
    </div>
  );
}

export function StepFeed({ feed, live_text, live }: { feed: FeedEntry[]; live_text: string; live: boolean }) {
  if (feed.length === 0 && !live_text) return null;
  return (
    <div role="log" aria-live="polite" aria-label="Run feed" className="ring-feed">
      {feed.map((e, i) =>
        e.kind === 'tool' ? (
          <ToolChip
            key={`${e.seq}-${i}`}
            name={e.name}
            args_summary={e.args_summary}
            result_summary={e.result_summary}
            status={e.status}
          />
        ) : (
          <div key={`${e.seq}-${i}`} className={`ring-feed-line ring-feed-${e.level}`}>
            {e.text}
          </div>
        ),
      )}
      {live_text && (
        <div className="ring-live-text">
          <span aria-live="off">{live_text}</span>
          {live && (
            <span data-testid="ring-live-caret" aria-hidden="true" className="ring-caret">
              {' '}
              ▌
            </span>
          )}
        </div>
      )}
    </div>
  );
}
