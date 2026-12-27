// Zero-dependency safe JSX Markdown + GFM table + VPath renderer.
// Never uses dangerouslySetInnerHTML; restricts links to http(s) or copyable VPaths.
import React, { Fragment, memo, useState } from 'react';
import '../ring/ring.css';

const VPATH_RE = /^(downloads|documents|desktop|workspace|artifact):\/[^\s<>()]+$/i;
const SAFE_HTTP_RE = /^https?:\/\/[^\s<>()]+$/i;

function VPathBadge({ vpath }: { vpath: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    try {
      void navigator.clipboard?.writeText(vpath);
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    } catch {
      // clipboard optional in headless contexts
    }
  };
  return (
    <button
      type="button"
      onClick={copy}
      title={`Copy path: ${vpath}`}
      className="md-vpath-badge"
    >
      <span className="font-mono">{vpath}</span>
      {copied && <span className="md-vpath-copied">copied</span>}
    </button>
  );
}

// Parse inline tokens: `code`, [[wikilinks]], **bold**, __bold__, *italic*, _italic_, [text](url), bare VPaths.
function renderInline(
  text: string,
  keyPrefix: string,
  onWikiLink?: (target: string) => void,
): React.ReactNode[] {
  const out: React.ReactNode[] = [];
  let i = 0;
  let k = 0;

  const pushText = (s: string) => {
    if (!s) return;
    const prev = out[out.length - 1];
    if (typeof prev === 'string') {
      out[out.length - 1] = prev + s;
    } else {
      out.push(s);
    }
  };

  while (i < text.length) {
    // 1. Inline code: `...`
    if (text[i] === '`') {
      const end = text.indexOf('`', i + 1);
      if (end > i + 1) {
        out.push(
          <code key={`${keyPrefix}-c-${k++}`} className="inline-code">
            {text.slice(i + 1, end)}
          </code>,
        );
        i = end + 1;
        continue;
      }
    }

    // 1b. Wikilinks: [[target]] or [[target|alias]] when vault navigation handler is provided
    if (text[i] === '[' && text[i + 1] === '[') {
      const closeWiki = text.indexOf(']]', i + 2);
      if (closeWiki > i + 2) {
        const inner = text.slice(i + 2, closeWiki);
        const [rawPath, alias] = inner.split('|');
        const cleanPath = rawPath.trim();
        const fullPath = cleanPath.endsWith('.md') ? cleanPath : `${cleanPath}.md`;
        const label = (alias ?? cleanPath.split('/').pop() ?? cleanPath).trim();
        if (onWikiLink) {
          out.push(
            <button
              key={`${keyPrefix}-wl-${k++}`}
              type="button"
              className="cw-wikilink"
              onClick={() => onWikiLink(fullPath)}
            >
              {label}
            </button>,
          );
        } else {
          pushText(label);
        }
        i = closeWiki + 2;
        continue;
      }
    }

    // 2. Links: [label](url)
    if (text[i] === '[') {
      const closeBracket = text.indexOf(']', i + 1);
      if (closeBracket > i + 1 && text[closeBracket + 1] === '(') {
        const closeParen = text.indexOf(')', closeBracket + 2);
        if (closeParen > closeBracket + 2) {
          const label = text.slice(i + 1, closeBracket);
          const url = text.slice(closeBracket + 2, closeParen).trim();
          if (SAFE_HTTP_RE.test(url)) {
            out.push(
              <a
                key={`${keyPrefix}-a-${k++}`}
                href={url}
                target="_blank"
                rel="noopener noreferrer"
                className="md-link"
              >
                {renderInline(label, `${keyPrefix}-al-${k}`, onWikiLink)}
              </a>,
            );
          } else if (VPATH_RE.test(url)) {
            out.push(<VPathBadge key={`${keyPrefix}-vp-${k++}`} vpath={url} />);
          } else {
            pushText(label);
          }
          i = closeParen + 1;
          continue;
        }
      }
    }

    // 3. Bold: **...** or __...__
    if (
      (text[i] === '*' && text[i + 1] === '*') ||
      (text[i] === '_' && text[i + 1] === '_')
    ) {
      const marker = text.slice(i, i + 2);
      const end = text.indexOf(marker, i + 2);
      if (end > i + 2) {
        out.push(
          <strong key={`${keyPrefix}-b-${k++}`}>
            {renderInline(text.slice(i + 2, end), `${keyPrefix}-bi-${k}`, onWikiLink)}
          </strong>,
        );
        i = end + 2;
        continue;
      }
    }

    // 4. Italic: *...* or boundary-safe _..._ (never split snake_case identifiers)
    if (text[i] === '*' && text[i + 1] !== '*') {
      const end = text.indexOf('*', i + 1);
      if (end > i + 1 && !text.slice(i + 1, end).startsWith(' ')) {
        out.push(
          <em key={`${keyPrefix}-em-${k++}`}>
            {renderInline(text.slice(i + 1, end), `${keyPrefix}-emi-${k}`, onWikiLink)}
          </em>,
        );
        i = end + 1;
        continue;
      }
    }
    if (text[i] === '_' && text[i + 1] !== '_') {
      const prevCh = i > 0 ? text[i - 1] : ' ';
      if (!/[A-Za-z0-9]/.test(prevCh)) {
        const end = text.indexOf('_', i + 1);
        const nextCh = end >= 0 && end + 1 < text.length ? text[end + 1] : ' ';
        if (end > i + 1 && !/[A-Za-z0-9]/.test(nextCh)) {
          out.push(
            <em key={`${keyPrefix}-em-${k++}`}>
              {renderInline(text.slice(i + 1, end), `${keyPrefix}-emi-${k}`, onWikiLink)}
            </em>,
          );
          i = end + 1;
          continue;
        }
      }
    }

    // 5. Bare VPath token on word/whitespace boundary
    const slice = text.slice(i);
    const vpMatch = /^(?:downloads|documents|desktop|workspace|artifact):\/[A-Za-z0-9_./\-]+/.exec(slice);
    if (vpMatch && (i === 0 || /[\s(["']/.test(text[i - 1]))) {
      const vp = vpMatch[0].replace(/[.,;:!?]+$/, '');
      out.push(<VPathBadge key={`${keyPrefix}-bvp-${k++}`} vpath={vp} />);
      i += vp.length;
      continue;
    }

    pushText(text[i]);
    i += 1;
  }

  return out;
}

function splitTableCells(line: string): string[] {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (s.endsWith('|')) s = s.slice(0, -1);
  return s.split('|').map((c) => c.trim());
}

function parseTableAlignments(sepLine: string): ('left' | 'center' | 'right')[] | null {
  if (!sepLine.includes('|') && !sepLine.includes('-')) return null;
  const cells = splitTableCells(sepLine);
  if (cells.length === 0) return null;
  const aligns: ('left' | 'center' | 'right')[] = [];
  for (const c of cells) {
    if (!/^:?-{3,}:?$/.test(c)) return null;
    if (c.startsWith(':') && c.endsWith(':')) aligns.push('center');
    else if (c.endsWith(':')) aligns.push('right');
    else aligns.push('left');
  }
  return aligns;
}

function isTableHeaderPair(lines: string[], idx: number): ('left' | 'center' | 'right')[] | null {
  if (idx + 1 >= lines.length) return null;
  const head = lines[idx].trim();
  if (!head.includes('|')) return null;
  const aligns = parseTableAlignments(lines[idx + 1]);
  if (!aligns) return null;
  const headCells = splitTableCells(head);
  if (headCells.length === 0) return null;
  return aligns;
}

function renderMarkdown({
  text,
  className,
  onWikiLink,
}: {
  text: string;
  className?: string;
  onWikiLink?: (target: string) => void;
}) {
  if (!text) return null;
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const blocks: React.ReactNode[] = [];
  let i = 0;
  let b = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    // Fenced code block ```lang
    if (trimmed.startsWith('```')) {
      const lang = trimmed.slice(3).trim();
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].trim().startsWith('```')) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1;
      blocks.push(
        <div key={`blk-${b++}`} className="md-code-wrap">
          {lang && <div className="md-code-lang font-mono">{lang}</div>}
          <pre className="code-block">
            <code>{codeLines.join('\n')}</code>
          </pre>
        </div>,
      );
      continue;
    }

    // Heading #..######
    const hMatch = /^(#{1,6})\s+(.+)$/.exec(trimmed);
    if (hMatch) {
      const level = hMatch[1].length;
      const Tag = (`h${Math.min(6, level)}` as keyof JSX.IntrinsicElements);
      blocks.push(
        <Tag key={`blk-${b++}`} className={`md-h md-h${level}`}>
          {renderInline(hMatch[2], `h-${b}`, onWikiLink)}
        </Tag>,
      );
      i += 1;
      continue;
    }

    // Horizontal rule
    if (/^(?:---+|===+|\*\*\*+)$/.test(trimmed)) {
      blocks.push(<hr key={`blk-${b++}`} className="md-hr" />);
      i += 1;
      continue;
    }

    // GFM Table
    const aligns = isTableHeaderPair(lines, i);
    if (aligns) {
      const headers = splitTableCells(lines[i]);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].trim() && lines[i].includes('|')) {
        rows.push(splitTableCells(lines[i]));
        i += 1;
      }
      const colCount = Math.max(headers.length, aligns.length);
      blocks.push(
        <div key={`blk-${b++}`} className="md-table-wrap">
          <table className="md-table">
            <thead>
              <tr>
                {Array.from({ length: colCount }, (_, ci) => (
                  <th key={ci} style={{ textAlign: aligns[ci] ?? 'left' }}>
                    {renderInline(headers[ci] ?? '', `th-${b}-${ci}`, onWikiLink)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((r, ri) => (
                <tr key={ri}>
                  {Array.from({ length: colCount }, (_, ci) => (
                    <td key={ci} style={{ textAlign: aligns[ci] ?? 'left' }}>
                      {renderInline(r[ci] ?? '', `td-${b}-${ri}-${ci}`, onWikiLink)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>,
      );
      continue;
    }

    // Blockquote
    if (trimmed.startsWith('>')) {
      const qLines: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith('>')) {
        qLines.push(lines[i].trim().replace(/^>\s?/, ''));
        i += 1;
      }
      blocks.push(
        <blockquote key={`blk-${b++}`} className="md-quote">
          {qLines.map((ql, qi) => (
            <Fragment key={qi}>
              {qi > 0 && <br />}
              {renderInline(ql, `q-${b}-${qi}`, onWikiLink)}
            </Fragment>
          ))}
        </blockquote>,
      );
      continue;
    }

    // Unordered list
    if (/^[-*+]\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*[-*+]\s+/, ''));
        i += 1;
      }
      blocks.push(
        <ul key={`blk-${b++}`} className="md-list md-ul">
          {items.map((it, li) => (
            <li key={li}>{renderInline(it, `ul-${b}-${li}`, onWikiLink)}</li>
          ))}
        </ul>,
      );
      continue;
    }

    // Ordered list (supports sub-bullets nested inside items and preserves explicit start numbers)
    const olHead = /^(\d+)\.\s+/.exec(trimmed);
    if (olHead) {
      const startNum = Number(olHead[1]) || 1;
      const items: Array<{ text: string; subItems: string[] }> = [];
      while (i < lines.length) {
        const curTrim = lines[i].trim();
        if (/^\d+\.\s+/.test(curTrim)) {
          items.push({
            text: curTrim.replace(/^\d+\.\s+/, ''),
            subItems: [],
          });
          i += 1;
          continue;
        }
        // Nested unordered bullet immediately following an ordered list item
        if (/^[-*+]\s+/.test(curTrim) && items.length > 0) {
          items[items.length - 1].subItems.push(curTrim.replace(/^[-*+]\s+/, ''));
          i += 1;
          continue;
        }
        // Blank line followed by another ordered item or indented sub-bullet continues this list
        if (curTrim === '' && i + 1 < lines.length) {
          const nextTrim = lines[i + 1].trim();
          if (/^\d+\.\s+/.test(nextTrim) || (/^\s+[-*+]\s+/.test(lines[i + 1]) && items.length > 0)) {
            i += 1;
            continue;
          }
        }
        break;
      }
      blocks.push(
        <ol
          key={`blk-${b++}`}
          className="md-list md-ol"
          start={startNum !== 1 ? startNum : undefined}
        >
          {items.map((it, li) => (
            <li key={li}>
              {renderInline(it.text, `ol-${b}-${li}`, onWikiLink)}
              {it.subItems.length > 0 && (
                <ul className="md-list md-ul">
                  {it.subItems.map((sub, si) => (
                    <li key={si}>{renderInline(sub, `ol-${b}-${li}-sub-${si}`, onWikiLink)}</li>
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ol>,
      );
      continue;
    }

    // Paragraph (consume until blank line or structural block start)
    const paraLines: string[] = [];
    while (
      i < lines.length &&
      lines[i].trim() !== '' &&
      !lines[i].trim().startsWith('```') &&
      !/^#{1,6}\s+/.test(lines[i].trim()) &&
      !/^(?:---+|===+|\*\*\*+)$/.test(lines[i].trim()) &&
      !lines[i].trim().startsWith('>') &&
      !/^\s*[-*+]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i]) &&
      !isTableHeaderPair(lines, i)
    ) {
      paraLines.push(lines[i]);
      i += 1;
    }
    blocks.push(
      <p key={`blk-${b++}`} className="md-p">
        {paraLines.map((pl, pi) => (
          <Fragment key={pi}>
            {pi > 0 && <br />}
            {renderInline(pl, `p-${b}-${pi}`, onWikiLink)}
          </Fragment>
        ))}
      </p>,
    );
  }

  return <div className={className ? `md-root ${className}` : 'md-root'}>{blocks}</div>;
}

// DEV self-check: verifies safe link filtering, GFM tables, code blocks, and snake_case preservation.
/** Memoised: a long conversation must not be parsed again on every keystroke. */
export const MarkdownText = memo(renderMarkdown);

export function selfCheckMarkdownText(): { ok: boolean; diff: string } {
  const sample = [
    '# Pump P-12 Report',
    '',
    'Status for `pump_p12_rms` at downloads:/pump_p12.csv:',
    '',
    '| Metric | Value |',
    '| --- | ---: |',
    '| RMS | 4.5 |',
    '',
    '- [safe](https://example.local/doc)',
    '- [blocked](javascript:alert(1))',
    '',
    '```json',
    '{"ok": true}',
    '```',
  ].join('\n');
  try {
    const el = renderMarkdown({ text: sample });
    const serialized = JSON.stringify(el);
    const hasTable = serialized.includes('"type":"table"') && serialized.includes('4.5');
    const hasCode = serialized.includes('"type":"pre"') && serialized.includes('{\\"ok\\": true}');
    const hasSafeHref = serialized.includes('https://example.local/doc');
    const blocksJsHref = !serialized.includes('javascript:alert');
    const keepsSnake = serialized.includes('pump_p12_rms');
    const ok = hasTable && hasCode && hasSafeHref && blocksJsHref && keepsSnake;
    return {
      ok,
      diff: ok
        ? ''
        : `MarkdownText self-check failed: table=${hasTable} code=${hasCode} safe=${hasSafeHref} nojs=${blocksJsHref} snake=${keepsSnake}`,
    };
  } catch (err) {
    return { ok: false, diff: `MarkdownText threw: ${String(err)}` };
  }
}
