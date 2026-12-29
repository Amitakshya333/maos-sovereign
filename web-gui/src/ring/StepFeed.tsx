// Thinking accordion + upgraded ToolChips (full redacted args/preview/duration)
// + draft/verified streaming status.
import { useState } from 'react';
import { StatusDot } from '../components/kit';
import { plainProgressText, plainToolLabel } from './coworkerHelpers';
import type { FeedEntry, ThinkingEntry } from './ringReducer';

function formatJsonPreview(val: unknown): string {
  if (val == null) return '';
  if (typeof val === 'string') return val;
  try {
    return JSON.stringify(val, null, 2);
  } catch {
    return String(val);
  }
}

function ToolChip({
  name,
  args_summary,
  args,
  result_summary,
  output_preview,
  duration_ms,
  status,
}: {
  name: string;
  args_summary: string;
  args: Record<string, unknown>;
  result_summary: string | null;
  output_preview: unknown;
  duration_ms?: number;
  status: string;
}) {
  const [expanded, setExpanded] = useState(false);
  const cleanArgs =
    args_summary && !args_summary.trim().startsWith('{') && !args_summary.includes('artifact:/')
      ? args_summary
      : '';
  const label = `${plainToolLabel(name)}${cleanArgs ? ` · ${cleanArgs}` : ''}`;
  const hasArgs = Object.keys(args).length > 0;
  const previewText = formatJsonPreview(output_preview);

  return (
    <div className="ring-tool-chip">
      <button
        type="button"
        aria-expanded={expanded}
        aria-label={`Tool activity: ${label}`}
        onClick={() => setExpanded((v) => !v)}
        className="ring-tool-chip-btn"
      >
        <StatusDot
          tone={status === 'done' ? 'ok' : status === 'running' ? 'info' : 'bad'}
          pulse={status === 'running'}
        />
        <span>{expanded ? '▾' : '▸'} {label}</span>
        {typeof duration_ms === 'number' && (
          <span className="ring-muted tabular">{duration_ms}ms</span>
        )}
        {result_summary && <span className="ring-tool-result-inline">→ {result_summary}</span>}
      </button>
      {expanded && (
        <div className="ring-tool-detail">
          {!result_summary && <div>Running…</div>}
          {result_summary && <div>{result_summary}</div>}
          {hasArgs && (
            <div className="ring-tool-detail-section">
              <div className="ring-muted">Arguments (redacted)</div>
              <pre className="code-block">{JSON.stringify(args, null, 2)}</pre>
            </div>
          )}
          {previewText && (
            <div className="ring-tool-detail-section">
              <div className="ring-muted">Output preview</div>
              <pre className="code-block">{previewText.slice(0, 2400)}</pre>
            </div>
          )}
          <div className="ring-muted">
            status: {status}
            {typeof duration_ms === 'number' ? ` · ${duration_ms} ms` : ''}
          </div>
        </div>
      )}
    </div>
  );
}

export function StepFeed({
  feed,
  thinking = [],
  live_text,
  live,
  live_draft = false,
  live_verified = false,
}: {
  feed: FeedEntry[];
  thinking?: ThinkingEntry[];
  live_text: string;
  live: boolean;
  live_draft?: boolean;
  live_verified?: boolean;
}) {
  const [thinkingOpen, setThinkingOpen] = useState(false);

  if (feed.length === 0 && thinking.length === 0 && !live_text) return null;

  return (
    <div role="log" aria-live="polite" aria-label="Run feed" className="ring-feed">
      {thinking.length > 0 && (
        <div className="ring-thinking-box">
          <button
            type="button"
            className="ring-thinking-toggle"
            aria-expanded={thinkingOpen}
            onClick={() => setThinkingOpen((v) => !v)}
          >
            <span className={live ? 'ring-thinking-dot live' : 'ring-thinking-dot'} aria-hidden="true" />
            <span>
              Reasoning &amp; Thinking · {thinking.length} {thinking.length === 1 ? 'entry' : 'entries'}
            </span>
            <span className="ring-muted">{thinkingOpen ? '▾ hide' : '▸ show'}</span>
          </button>
          {thinkingOpen && (
            <ul className="ring-thinking-list">
              {thinking.map((t, idx) => (
                <li key={`${t.seq}-${idx}`} className="ring-thinking-item">
                  <span className="role-tag">{t.phase}</span>
                  <span className="ring-muted font-mono">{t.step_id}</span>
                  <span>{plainProgressText(t.text)}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {feed.map((e, i) =>
        e.kind === 'tool' ? (
          <ToolChip
            key={`${e.seq}-${i}`}
            name={e.name}
            args_summary={e.args_summary}
            args={e.arguments}
            result_summary={e.result_summary}
            output_preview={e.output_preview}
            duration_ms={e.duration_ms}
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
          {(live_draft || live_verified) && (
            <div className="ring-live-badges">
              {live_draft && !live_verified && (
                <span className="pill amber">draft — verifying numbers…</span>
              )}
              {live_verified && <span className="pill green">verified</span>}
            </div>
          )}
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
