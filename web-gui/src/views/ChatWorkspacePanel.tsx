import React, { useEffect, useState } from 'react';
import { fetchArtifactBlob, searchKb } from '../api/client';
import { fetchArtifactTextPreview } from '../ring/ringClient';
import { MarkdownText } from '../components/MarkdownText';
import type { ArtifactItem, BotPersona, KbHit } from '../types';

export type ChatWorkspaceOutput =
  | { kind: 'artifact'; artifact: ArtifactItem }
  | { kind: 'text'; title: string; text: string; format: 'code' | 'markdown' };

interface Props {
  output: ChatWorkspaceOutput | null;
  bot: BotPersona | null;
  attachments: string[];
  open: boolean;
  onClose: () => void;
  onRemoveAttachment: (path: string) => void;
  onAttach: (path: string) => void;
  onInsertReference: (path: string) => void;
}

const TOOL_DESCRIPTIONS: Record<string, string> = {
  read_document: 'Read a workspace document.',
  search_files: 'Find files in the workspace.',
  write_file: 'Create or update a workspace file after approval.',
  run_sandbox: 'Run a command in the isolated sandbox.',
  code_run: 'Execute code in the isolated workspace.',
  code_edit: 'Apply a code change in the workspace.',
  make_docx: 'Create a Word document.',
  make_pptx: 'Create a PowerPoint presentation.',
  make_xlsx: 'Create a spreadsheet.',
};

function downloadText(text: string, filename: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export const ChatWorkspacePanel: React.FC<Props> = ({
  output, bot, attachments, open, onClose, onRemoveAttachment, onAttach, onInsertReference,
}) => {
  const [tab, setTab] = useState<'output' | 'context' | 'tools'>('output');
  const [preview, setPreview] = useState('');
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [imageUrl, setImageUrl] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<KbHit[]>([]);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setPreview('');
    setPreviewError(null);
    setImageUrl(null);
    if (!output || output.kind !== 'artifact') return;
    if (output.artifact.kind === 'png') {
      let url: string | null = null;
      void fetchArtifactBlob(output.artifact.id).then((blob) => {
        if (cancelled) return;
        url = URL.createObjectURL(blob);
        setImageUrl(url);
      }).catch((err: unknown) => { if (!cancelled) setPreviewError(err instanceof Error ? err.message : String(err)); });
      return () => { cancelled = true; if (url) URL.revokeObjectURL(url); };
    }
    if (output.artifact.kind === 'text') {
      void fetchArtifactTextPreview(output.artifact.id).then((result) => {
        if (!cancelled) setPreview(result.text + (result.truncated ? '\n\nPreview truncated.' : ''));
      }).catch((err: unknown) => { if (!cancelled) setPreviewError(err instanceof Error ? err.message : String(err)); });
    }
    return () => { cancelled = true; };
  }, [output]);

  useEffect(() => {
    const trimmed = query.trim();
    if (trimmed.length < 2) { setHits([]); setSearchError(null); setSearching(false); return; }
    let cancelled = false;
    setSearching(true);
    const timer = window.setTimeout(() => {
      void searchKb(trimmed, 8).then((items) => {
        if (!cancelled) { setHits(items); setSearchError(null); }
      }).catch((err: unknown) => {
        if (!cancelled) setSearchError(err instanceof Error ? err.message : String(err));
      }).finally(() => { if (!cancelled) setSearching(false); });
    }, 250);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [query]);

  if (!open) return null;
  const title = output?.kind === 'artifact'
    ? output.artifact.path.split(/[\\/]/).pop() || output.artifact.id
    : output?.kind === 'text' ? output.title : 'Workspace';
  const outputText = output?.kind === 'text' ? output.text : preview;

  return (
    <aside className="p5-chat-workspace" aria-label="Chat workspace panel">
      <header className="p5-chat-workspace-head">
        <strong>{title}</strong>
        <button type="button" className="p5-chat-quiet" onClick={onClose} aria-label="Close workspace panel">Close</button>
      </header>
      <nav className="p5-chat-workspace-tabs" aria-label="Workspace tabs">
        {(['output', 'context', 'tools'] as const).map((name) => (
          <button key={name} type="button" aria-pressed={tab === name} onClick={() => setTab(name)}>{name[0].toUpperCase() + name.slice(1)}</button>
        ))}
      </nav>

      {tab === 'output' && (
        <div className="p5-chat-workspace-body">
          {!output && <p className="p5-chat-muted">Select an artifact or open code from the conversation.</p>}
          {previewError && <p className="p5-chat-error" role="alert">{previewError}</p>}
          {output?.kind === 'artifact' && output.artifact.kind === 'png' && imageUrl && <img className="p5-chat-image-preview" src={imageUrl} alt={title} />}
          {output?.kind === 'artifact' && output.artifact.kind !== 'text' && output.artifact.kind !== 'png' && (
            <p className="p5-chat-muted">This artifact is available to download. Text preview is not available for {output.artifact.kind} files.</p>
          )}
          {outputText && (output?.kind === 'text' && output.format === 'code'
            ? <pre className="p5-chat-code-preview"><code>{outputText}</code></pre>
            : <MarkdownText text={outputText} />)}
          {outputText && (
            <div className="p5-chat-response-actions">
              <button type="button" className="p5-chat-quiet" onClick={() => { void navigator.clipboard.writeText(outputText).then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 1200); }); }}>{copied ? 'Copied' : 'Copy'}</button>
              <button type="button" className="p5-chat-quiet" onClick={() => downloadText(outputText, `${title || 'chat-output'}.txt`)}>Download</button>
            </div>
          )}
          {output?.kind === 'artifact' && <small className="p5-chat-muted">{output.artifact.path} · SHA-256 {output.artifact.sha256.slice(0, 12)}</small>}
        </div>
      )}

      {tab === 'context' && (
        <div className="p5-chat-workspace-body">
          <h3>Attached workspace paths</h3>
          {attachments.length === 0 && <p className="p5-chat-muted">No paths attached.</p>}
          {attachments.map((path) => <div key={path} className="p5-chat-context-path"><code>{path}</code><button type="button" className="p5-chat-quiet" onClick={() => onRemoveAttachment(path)}>Remove</button></div>)}
          <label className="p5-chat-persona-label" htmlFor="p5-chat-kb-search">Knowledge Search</label>
          <input id="p5-chat-kb-search" className="p5-chat-input" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search your knowledge base" />
          {searching && <p className="p5-chat-muted">Searching…</p>}
          {searchError && <p className="p5-chat-error" role="alert">{searchError}</p>}
          {hits.map((hit) => (
            <article key={hit.chunk_id} className="p5-chat-kb-hit">
              <strong>{hit.source_path}</strong><p>{hit.text}</p>
              <div><button type="button" className="p5-chat-quiet" onClick={() => onAttach(hit.source_path)}>Attach</button><button type="button" className="p5-chat-quiet" onClick={() => onInsertReference(hit.source_path)}>Insert ref</button></div>
            </article>
          ))}
          {query.trim().length >= 2 && !searching && !searchError && hits.length === 0 && <p className="p5-chat-muted">No knowledge results.</p>}
        </div>
      )}

      {tab === 'tools' && (
        <div className="p5-chat-workspace-body">
          <h3>{bot?.name ?? 'Agent'} · authorized tools</h3>
          {bot?.tools.length ? bot.tools.map((tool) => (
            <article key={tool} className="p5-chat-tool-description"><strong>{tool.replace(/_/g, ' ')}</strong><p>{TOOL_DESCRIPTIONS[tool] ?? 'Available to this persona when needed.'}</p></article>
          )) : <p className="p5-chat-muted">No tools are authorized for this persona.</p>}
        </div>
      )}
    </aside>
  );
};
