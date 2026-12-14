import React, { useMemo, useState } from 'react';
import { CheckIcon, CloseIcon, EvidenceIcon } from '../components/icons';
import {
  computeLineDiff,
  fileBaseName,
  type DiffHunk,
  type DiffLine,
} from './codeWorkspaceModel';

export interface CodeDiffViewProps {
  path: string;
  before: string;
  after: string;
  title?: string;
  approvalId?: string;
  risk?: string;
  status?: 'pending' | 'accepted' | 'rejected' | 'applied';
  initialMode?: 'unified' | 'split';
  targetLine?: number;
  deciding?: boolean;
  onAccept?: () => void;
  onReject?: () => void;
  onJumpToLine?: (path: string, line: number) => void;
  onOpenInEditor?: (path: string, line?: number) => void;
}

interface SplitDiffRow {
  key: string;
  left: DiffLine | null;
  right: DiffLine | null;
}

function buildSplitRows(hunk: DiffHunk, hunkIndex: number): SplitDiffRow[] {
  const rows: SplitDiffRow[] = [];
  const lines = hunk.lines;
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    if (line.kind === 'ctx') {
      rows.push({
        key: `${hunkIndex}-ctx-${i}`,
        left: line,
        right: line,
      });
      i++;
      continue;
    }

    const dels: DiffLine[] = [];
    const adds: DiffLine[] = [];
    while (i < lines.length && lines[i].kind === 'del') {
      dels.push(lines[i]);
      i++;
    }
    while (i < lines.length && lines[i].kind === 'add') {
      adds.push(lines[i]);
      i++;
    }

    const pairCount = Math.max(dels.length, adds.length);
    for (let k = 0; k < pairCount; k++) {
      rows.push({
        key: `${hunkIndex}-chg-${i}-${k}`,
        left: dels[k] ?? null,
        right: adds[k] ?? null,
      });
    }
  }

  return rows;
}

function firstChangedLine(hunks: readonly DiffHunk[], fallback = 1): number {
  for (const h of hunks) {
    for (const l of h.lines) {
      if (l.kind !== 'ctx') {
        return l.newLine ?? l.oldLine ?? fallback;
      }
    }
  }
  return fallback;
}

export const CodeDiffView: React.FC<CodeDiffViewProps> = ({
  path,
  before,
  after,
  title,
  approvalId,
  risk,
  status = 'pending',
  initialMode = 'unified',
  targetLine,
  deciding = false,
  onAccept,
  onReject,
  onJumpToLine,
  onOpenInEditor,
}) => {
  const [mode, setMode] = useState<'unified' | 'split'>(initialMode);
  const diff = useMemo(() => computeLineDiff(before, after), [before, after]);
  const jumpLine = targetLine ?? firstChangedLine(diff.hunks, 1);

  const handleJump = (line = jumpLine) => {
    if (onJumpToLine) {
      onJumpToLine(path, line);
    } else if (onOpenInEditor) {
      onOpenInEditor(path, line);
    }
  };

  const canJump = Boolean(onJumpToLine || onOpenInEditor);
  const base = fileBaseName(path) || path;
  const riskLow = (risk ?? '').toLowerCase();

  return (
    <section
      className="code-diff-card"
      data-testid={approvalId ? `code-diff-${approvalId}` : 'code-diff-card'}
      aria-label={`Diff for ${path}`}
    >
      <header className="code-diff-header">
        <div className="code-diff-title-wrap">
          <EvidenceIcon size={14} className="code-diff-file-icon" />
          <span className="code-diff-path" title={path}>
            {title ?? base}
          </span>
          {title && title !== path && (
            <span className="code-diff-subpath" title={path}>
              {path}
            </span>
          )}
          {!diff.tooLarge && (
            <span className="code-diff-stats" aria-label="Diff line statistics">
              <span className="code-diff-stat-add">+{diff.stats.additions}</span>
              <span className="code-diff-stat-del">-{diff.stats.deletions}</span>
            </span>
          )}
          {risk && (
            <span
              className={`code-risk-badge ${
                riskLow === 'high' ? 'code-risk-high' : riskLow === 'medium' || riskLow === 'med' ? 'code-risk-med' : ''
              }`}
            >
              {risk}
            </span>
          )}
          {status !== 'pending' && (
            <span className={`code-diff-status is-${status}`}>{status}</span>
          )}
        </div>

        <div className="code-diff-controls">
          {!diff.tooLarge && (
            <div className="code-diff-mode-toggle" role="group" aria-label="Diff view mode">
              <button
                type="button"
                className={`code-diff-mode-btn${mode === 'unified' ? ' is-active' : ''}`}
                aria-pressed={mode === 'unified'}
                onClick={() => setMode('unified')}
                data-testid="code-diff-mode-unified"
              >
                Unified
              </button>
              <button
                type="button"
                className={`code-diff-mode-btn${mode === 'split' ? ' is-active' : ''}`}
                aria-pressed={mode === 'split'}
                onClick={() => setMode('split')}
                data-testid="code-diff-mode-split"
              >
                Side-by-side
              </button>
            </div>
          )}

          {canJump && (
            <button
              type="button"
              className="code-diff-action-btn"
              onClick={() => handleJump(jumpLine)}
              aria-label={`Jump to ${base} line ${jumpLine}`}
              title={`Open ${path}:${jumpLine} in editor`}
              data-testid="code-diff-jump-btn"
            >
              Open line {jumpLine}
            </button>
          )}
        </div>
      </header>

      {diff.tooLarge ? (
        <div className="code-diff-too-large" data-testid="code-diff-too-large">
          <div className="code-diff-too-large-title">Diff too large — open in editor</div>
          <div className="code-diff-too-large-meta">
            {diff.beforeLines.toLocaleString()} lines before · {diff.afterLines.toLocaleString()} lines after
          </div>
          {canJump && (
            <button
              type="button"
              className="code-btn code-btn-primary"
              onClick={() => handleJump(targetLine ?? 1)}
              data-testid="code-diff-open-large-btn"
            >
              Open in editor
            </button>
          )}
        </div>
      ) : diff.hunks.length === 0 ? (
        <div className="code-diff-empty">No textual changes</div>
      ) : mode === 'unified' ? (
        <div className="code-diff-body is-unified" role="region" aria-label="Unified diff">
          {diff.hunks.map((hunk, hunkIdx) => (
            <div key={`hunk-${hunkIdx}`} className="code-diff-hunk">
              <div className="code-diff-hunk-head">
                @@ -{hunk.oldStart},{hunk.oldCount} +{hunk.newStart},{hunk.newCount} @@
              </div>
              {hunk.lines.map((line, lineIdx) => {
                const target = line.newLine ?? line.oldLine ?? jumpLine;
                return (
                  <div
                    key={`u-${hunkIdx}-${lineIdx}`}
                    className={`code-diff-row is-${line.kind}`}
                  >
                    <button
                      type="button"
                      className="code-diff-ln"
                      disabled={!canJump}
                      onClick={() => handleJump(line.oldLine ?? target)}
                      aria-label={line.oldLine ? `Jump to old line ${line.oldLine}` : undefined}
                      tabIndex={canJump && line.oldLine ? 0 : -1}
                    >
                      {line.oldLine ?? ''}
                    </button>
                    <button
                      type="button"
                      className="code-diff-ln"
                      disabled={!canJump}
                      onClick={() => handleJump(line.newLine ?? target)}
                      aria-label={line.newLine ? `Jump to line ${line.newLine}` : undefined}
                      tabIndex={canJump && line.newLine ? 0 : -1}
                    >
                      {line.newLine ?? ''}
                    </button>
                    <span className="code-diff-sigil" aria-hidden="true">
                      {line.kind === 'add' ? '+' : line.kind === 'del' ? '-' : ' '}
                    </span>
                    <pre className="code-diff-code">{line.text}</pre>
                  </div>
                );
              })}
            </div>
          ))}
        </div>
      ) : (
        <div className="code-diff-body is-split" role="region" aria-label="Side-by-side diff">
          {diff.hunks.map((hunk, hunkIdx) => (
            <div key={`shunk-${hunkIdx}`} className="code-diff-hunk">
              <div className="code-diff-hunk-head">
                @@ -{hunk.oldStart},{hunk.oldCount} +{hunk.newStart},{hunk.newCount} @@
              </div>
              {buildSplitRows(hunk, hunkIdx).map((row) => (
                <div key={row.key} className="code-diff-split-row">
                  <div className={`code-diff-split-cell is-${row.left?.kind ?? 'pad'}`}>
                    <span className="code-diff-ln">{row.left?.oldLine ?? ''}</span>
                    <pre className="code-diff-code">{row.left?.text ?? ''}</pre>
                  </div>
                  <div className={`code-diff-split-cell is-${row.right?.kind ?? 'pad'}`}>
                    <span className="code-diff-ln">{row.right?.newLine ?? ''}</span>
                    <pre className="code-diff-code">{row.right?.text ?? ''}</pre>
                  </div>
                </div>
              ))}
            </div>
          ))}
        </div>
      )}

      {(onAccept || onReject) && (
        <footer className="code-diff-footer">
          <span className="code-diff-footer-hint">
            {status === 'pending' ? 'Review change · Ctrl+Enter accepts focused change' : `Change ${status}`}
          </span>
          <div className="code-diff-footer-actions">
            {onReject && (
              <button
                type="button"
                className="code-btn code-btn-danger"
                disabled={deciding || status !== 'pending'}
                onClick={onReject}
                data-testid={approvalId ? `code-diff-reject-${approvalId}` : 'code-diff-reject-btn'}
              >
                <CloseIcon size={13} />
                Reject
              </button>
            )}
            {onAccept && (
              <button
                type="button"
                className="code-btn code-btn-primary"
                disabled={deciding || status !== 'pending'}
                onClick={onAccept}
                title="Accept and apply change (Ctrl+Enter)"
                data-testid={approvalId ? `code-diff-accept-${approvalId}` : 'code-diff-accept-btn'}
              >
                <CheckIcon size={13} />
                {deciding ? 'Applying…' : 'Accept'}
              </button>
            )}
          </div>
        </footer>
      )}
    </section>
  );
};
