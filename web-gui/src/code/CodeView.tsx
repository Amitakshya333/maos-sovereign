// Code workspace (Stage C-2): repo header, prompt composer, streaming agent
// output, structured tool timeline, edit log, and inline approval actions
// via POST /api/approvals/{id}. Backend contract lives in codeClient.ts.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  AlertCircleIcon,
  CheckIcon,
  ChevronDownIcon,
  ClockIcon,
  CloseIcon,
  SendArrowIcon,
  StopSquareIcon,
  TerminalIcon,
} from '../components/icons';
import { useOptionalSession } from '../api/sessionStore';
import { MarkdownText } from '../components/MarkdownText';
import { useModelSelector } from '../ring/useModelSelector';
import type { ConfiguredModelInfo } from '../types';
import { sanitizeToolLeak } from '../utils/sanitizeToolLeak';
import {
  cancelCodeSession,
  createCodeSession,
  decideCodeApproval,
  getCodeConfig,
  listCodeFiles,
  listCodeSessions,
  streamCodeEvents,
  streamCodeMessage,
  type CodeConfig,
  type CodeSessionListItem,
  type CodeStreamEvent,
} from './codeClient';
import './code.css';

interface ChatMsg {
  id: number;
  role: 'user' | 'assistant';
  text: string;
}

interface ToolEntry {
  callId: string;
  tool: string;
  argsSummary?: string;
  ok?: boolean;
  summary?: string;
  bytes?: number;
  turnId?: string;
}

interface EditEntry {
  path: string;
  startLine?: number;
  endLine?: number;
  sha?: string;
  turnId?: string;
}

interface TurnStatus {
  status: string;
  toolCalls: number;
}

interface PendingApproval {
  approvalId: string;
  tool: string;
  risk: string;
  preview: unknown;
  turnId?: string;
  callId?: string;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}

function stripVerbatimPrefix(p: string): string {
  return p.replace(/^\\\\\?\\(?:UNC\\)?/i, (m) => (m.toUpperCase().includes('UNC') ? '\\\\' : ''));
}

function compactRepoLabel(p: string): string {
  const clean = stripVerbatimPrefix(p).replace(/[\\/]+$/, '');
  const parts = clean.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? clean;
}

function formatElapsed(totalSeconds: number): string {
  const m = Math.floor(totalSeconds / 60);
  const s = totalSeconds % 60;
  return `${m}:${String(s).padStart(2, '0')}`;
}

function dedupeConsecutiveLines(text: string): string {
  const out: string[] = [];
  for (const line of text.split('\n')) {
    const prev = out[out.length - 1];
    if (line.trim() && prev !== undefined && prev.trim() === line.trim()) continue;
    out.push(line);
  }
  return out.join('\n');
}

function shortCodeModelLabel(id: string): string {
  const low = id.toLowerCase();
  if (low.includes('gemma')) {
    const size = low.match(/e\d+b|\d+b/)?.[0];
    return size ? `Gemma 4 ${size.toUpperCase()}` : 'Gemma 4';
  }
  if (low.includes('qwen2.5-coder')) {
    const size = low.match(/(\d+b)/)?.[1];
    return size ? `Qwen Coder ${size.toUpperCase()}` : 'Qwen Coder';
  }
  if (low.includes('qwen2.5-vl')) {
    const size = low.match(/(\d+b)/)?.[1];
    return size ? `Qwen VL ${size.toUpperCase()}` : 'Qwen VL';
  }
  if (low.includes('qwen2.5')) {
    const size = low.match(/(\d+b)/)?.[1];
    return size ? `Qwen 2.5 ${size.toUpperCase()}` : 'Qwen 2.5';
  }
  return id;
}

function formatArgsSummary(value: string | Record<string, unknown> | undefined): string | undefined {
  if (typeof value === 'string') {
    const clean = stripVerbatimPrefix(value);
    return clean.trim() ? clean : undefined;
  }
  if (!value || typeof value !== 'object') return undefined;
  const parts: string[] = [];
  const push = (v: unknown) => {
    if (typeof v === 'string' && v) parts.push(stripVerbatimPrefix(v));
    else if (typeof v === 'number' || typeof v === 'boolean') parts.push(String(v));
    else if (Array.isArray(v) && v.length > 0) parts.push(v.map((x) => String(x)).join(' '));
  };
  push(value.path);
  push(value.cwd);
  if (typeof value.start_line === 'number' && typeof value.end_line === 'number') {
    parts.push(`${value.start_line}-${value.end_line}`);
  }
  push(value.query);
  push(value.glob);
  push(value.argv);
  push(value.command ?? value.cmd);
  if (parts.length === 0) {
    for (const [k, v] of Object.entries(value)) {
      if (typeof v === 'string' && v) parts.push(`${k}: ${stripVerbatimPrefix(v)}`);
      else if (typeof v === 'number' || typeof v === 'boolean') parts.push(`${k}: ${v}`);
    }
  }
  return parts.length > 0 ? parts.join(' · ') : undefined;
}

function previewSegments(preview: unknown): Array<{ label: string; value: string }> {
  if (typeof preview === 'string') return preview ? [{ label: 'preview', value: stripVerbatimPrefix(preview) }] : [];
  if (!preview || typeof preview !== 'object') return [];
  const obj = preview as Record<string, unknown>;
  const rows: Array<{ label: string; value: string }> = [];
  const seen = new Set<string>();
  const push = (label: string, value: unknown) => {
    seen.add(label);
    if (typeof value === 'string' && value.trim()) rows.push({ label, value: stripVerbatimPrefix(value) });
    else if (typeof value === 'number' || typeof value === 'boolean') {
      rows.push({ label, value: String(value) });
    } else if (Array.isArray(value) && value.length > 0) {
      rows.push({ label, value: value.map((v) => String(v)).join(' ') });
    }
  };
  push('path', obj.path);
  push('cwd', obj.cwd);
  push('command', obj.command ?? obj.cmd);
  seen.add('cmd');
  push('argv', obj.argv);
  push('diff', obj.diff);
  push('before', obj.before);
  push('after', obj.after);
  push('summary', obj.summary);
  push('reason', obj.reason);
  push('notice', obj.notice);
  // Unknown keys (incl. alias spellings): labeled rows, one nesting level
  // flattened — never a raw JSON dump.
  for (const [key, value] of Object.entries(obj)) {
    if (seen.has(key)) continue;
    if (value && typeof value === 'object' && !Array.isArray(value)) {
      for (const [sub, subVal] of Object.entries(value as Record<string, unknown>)) {
        push(`${key}.${sub}`, subVal);
      }
    } else {
      push(key, value);
    }
  }
  return rows;
}

const SESSION_STORAGE_KEY = 'maos:code:session-id';

let msgSeq = 0;
function nextMsgId(): number {
  msgSeq += 1;
  return msgSeq;
}

export function CodeView() {
  const [config, setConfig] = useState<CodeConfig | null>(null);
  const [configChecked, setConfigChecked] = useState(false);
  const [configError, setConfigError] = useState<string | null>(null);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [repoRoot, setRepoRoot] = useState('');
  const [msgs, setMsgs] = useState<ChatMsg[]>([]);
  const [tools, setTools] = useState<ToolEntry[]>([]);
  const [edits, setEdits] = useState<EditEntry[]>([]);
  const [approval, setApproval] = useState<PendingApproval | null>(null);
  const [busy, setBusy] = useState(false);
  const [deciding, setDeciding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [statusNote, setStatusNote] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [phase, setPhase] = useState('Thinking…');
  const [elapsedSec, setElapsedSec] = useState(0);
  const [turnStatus, setTurnStatus] = useState<TurnStatus | null>(null);
  const [currentTurnId, setCurrentTurnId] = useState<string | null>(null);
  const [sessions, setSessions] = useState<CodeSessionListItem[]>([]);
  const [repoFiles, setRepoFiles] = useState<string[]>([]);
  const [fileOpen, setFileOpen] = useState(false);
  const [fileIndex, setFileIndex] = useState(0);
  const [fileQuery, setFileQuery] = useState<string | null>(null);
  const [modelOpen, setModelOpen] = useState(false);
  const [modelPopoverPos, setModelPopoverPos] = useState<{
    vertical: 'up' | 'down';
    horizontal: 'left' | 'right';
    maxHeight: number;
  }>({ vertical: 'up', horizontal: 'left', maxHeight: 340 });

  const sessionRef = useRef<string | null>(null);
  const modelWrapRef = useRef<HTMLDivElement>(null);
  const busyRef = useRef(false);
  const decidingRef = useRef(false);
  const seqRef = useRef(0);
  const seenSeqRef = useRef<Set<number>>(new Set());
  const abortRef = useRef<AbortController | null>(null);
  const assistantIdRef = useRef<number | null>(null);
  const turnDoneRef = useRef(false);
  const turnCounterRef = useRef(0);
  const currentTurnIdRef = useRef<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const restoredRef = useRef<Set<string>>(new Set());
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const filesForRef = useRef<string | null>(null);
  const allowBtnRef = useRef<HTMLButtonElement>(null);
  const denyBtnRef = useRef<HTMLButtonElement>(null);
  const pinnedToBottomRef = useRef(true);
  const lastApprovalScrollRef = useRef<string | null>(null);
  const seenUserTurnsRef = useRef<Set<string>>(new Set());
  const livePendingUserRef = useRef<string | null>(null);

  const setBusyBoth = useCallback((v: boolean) => {
    busyRef.current = v;
    setBusy(v);
  }, []);

  const session = useOptionalSession();
  const authNeeded = session?.authNeeded ?? false;
  const modelSel = useModelSelector();
  const codeModels = useMemo(() => {
    const seen = new Set<string>();
    const out: ConfiguredModelInfo[] = [];
    const roleRank = (r: string) => (r === 'code' ? 0 : r === 'reasoning' ? 1 : 2);
    const sorted = [...modelSel.models].sort((a, b) => roleRank(a.role) - roleRank(b.role));
    for (const m of sorted) {
      // Exclude vision models lacking mmproj (e.g. text-only fallback or unconfigured qwen2.5-vl-7b)
      if (m.role === 'vision' && !m.has_mmproj) continue;
      if (seen.has(m.id)) continue;
      seen.add(m.id);
      out.push(m);
    }
    return out;
  }, [modelSel.models]);

  const activeCodeModel = useMemo(
    () =>
      (modelSel.selectedModelId
        ? codeModels.find((m) => m.id === modelSel.selectedModelId)
        : codeModels.find((m) => m.id === modelSel.modelResident || m.resident)) ?? null,
    [codeModels, modelSel.selectedModelId, modelSel.modelResident],
  );
  const thinkingSupported = Boolean(activeCodeModel?.supports_thinking);
  const effectiveThinking = thinkingSupported && modelSel.enableThinking;

  const modelOptsRef = useRef<{ model_id: string | null; enable_thinking: boolean }>({
    model_id: null,
    enable_thinking: false,
  });
  modelOptsRef.current = {
    model_id: modelSel.selectedModelId,
    enable_thinking: effectiveThinking,
  };

  useLayoutEffect(() => {
    if (!modelOpen) return;
    const updatePlacement = () => {
      const el = modelWrapRef.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const spaceAbove = Math.max(0, rect.top - 12);
      const spaceBelow = Math.max(0, vh - rect.bottom - 12);
      const vertical: 'up' | 'down' = spaceAbove < 300 && spaceBelow > spaceAbove ? 'down' : 'up';
      const availableV = vertical === 'down' ? spaceBelow : spaceAbove;
      const maxHeight = Math.max(160, Math.min(360, Math.floor(availableV)));
      const popWidth = 280;
      const fitsLeft = rect.left + popWidth <= vw - 12;
      const fitsRight = rect.right >= popWidth + 12;
      const horizontal: 'left' | 'right' =
        !fitsRight || (fitsLeft && rect.left < vw / 2) ? 'left' : 'right';
      setModelPopoverPos({ vertical, horizontal, maxHeight });
    };
    updatePlacement();
    window.addEventListener('resize', updatePlacement);
    return () => window.removeEventListener('resize', updatePlacement);
  }, [modelOpen]);

  useEffect(() => {
    if (!modelOpen) return;
    const onDoc = (e: MouseEvent) => {
      if (modelWrapRef.current && !modelWrapRef.current.contains(e.target as Node)) {
        setModelOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setModelOpen(false);
    };
    document.addEventListener('mousedown', onDoc);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDoc);
      window.removeEventListener('keydown', onKey);
    };
  }, [modelOpen]);

  useEffect(() => {
    if (busy) setModelOpen(false);
  }, [busy]);

  useEffect(() => {
    if (authNeeded) return;
    let cancelled = false;
    setConfigError(null);
    getCodeConfig()
      .then((cfg) => {
        if (cancelled) return;
        setConfig(cfg);
        if (cfg?.repo_root) setRepoRoot(cfg.repo_root);
        setConfigChecked(true);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setConfigError(err instanceof Error ? err.message : 'Could not load code configuration.');
        setConfigChecked(true);
      });
    return () => {
      cancelled = true;
      abortRef.current?.abort();
    };
  }, [authNeeded]);


  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    pinnedToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight <= 48;
  }, []);

  useEffect(() => {
    const el = scrollRef.current;
    if (el && pinnedToBottomRef.current) el.scrollTop = el.scrollHeight;
  }, [msgs, tools, edits, busy]);

  useEffect(() => {
    const id = approval?.approvalId ?? null;
    if (!id || lastApprovalScrollRef.current === id) return;
    lastApprovalScrollRef.current = id;
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [approval?.approvalId]);

  useEffect(() => {
    if (!busy) return;
    setElapsedSec(0);
    const startedAt = Date.now();
    const timer = window.setInterval(() => {
      setElapsedSec(Math.floor((Date.now() - startedAt) / 1000));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [busy]);

  // Focus Allow when an approval arrives, unless the user is typing.
  useEffect(() => {
    if (!approval) return;
    const activeEl = document.activeElement;
    const isTyping =
      activeEl instanceof HTMLTextAreaElement ||
      (activeEl instanceof HTMLInputElement && activeEl.type !== 'button' && activeEl.type !== 'submit');
    if (isTyping) return;
    const t = window.setTimeout(() => allowBtnRef.current?.focus(), 0);
    return () => window.clearTimeout(t);
  }, [approval]);

  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.max(44, Math.min(el.scrollHeight, 160))}px`;
  }, [draft]);

  const recordUserTurn = useCallback((turnId: string | null, rawText: unknown) => {
    const text = typeof rawText === 'string' ? rawText.trim() : '';
    if (!text) return;
    if (turnId && seenUserTurnsRef.current.has(turnId)) return;
    if (turnId) seenUserTurnsRef.current.add(turnId);
    if (livePendingUserRef.current && livePendingUserRef.current === text) {
      livePendingUserRef.current = null;
      return;
    }
    setMsgs((prev) => [...prev, { id: nextMsgId(), role: 'user', text }]);
  }, []);

  const handleEvent = useCallback((evt: CodeStreamEvent) => {
    if (evt.seq !== null) {
      if (seenSeqRef.current.has(evt.seq)) return;
      seenSeqRef.current.add(evt.seq);
    }
    const d = evt.data;
    switch (evt.name) {
      case 'code.user.message': {
        const tid = typeof d.turn_id === 'string' && d.turn_id ? d.turn_id : null;
        recordUserTurn(tid, d.text ?? d.prompt);
        break;
      }
      case 'code.turn.started': {
        const id = nextMsgId();
        assistantIdRef.current = id;
        turnCounterRef.current += 1;
        const tid = typeof d.turn_id === 'string' && d.turn_id ? d.turn_id : `turn-${turnCounterRef.current}`;
        currentTurnIdRef.current = tid;
        setCurrentTurnId(tid);
        turnDoneRef.current = false;
        recordUserTurn(tid, d.prompt ?? d.user_message);
        setMsgs((prev) => [...prev, { id, role: 'assistant', text: '' }]);
        setBusyBoth(true);
        setError(null);
        setStatusNote(null);
        setTurnStatus(null);
        setPhase('Thinking…');
        break;
      }
      case 'code.message.delta':
      // code.message.replace: server correction of already-streamed text —
      // replaces the current assistant segment instead of appending a delta.
      case 'code.message.replace': {
        const text = typeof d.text === 'string' ? d.text : '';
        if (!text) break;
        const replace = evt.name === 'code.message.replace';
        setMsgs((prev) => {
          const targetId = assistantIdRef.current;
          let idx = targetId != null ? prev.findIndex((m) => m.id === targetId && m.role === 'assistant') : -1;
          if (idx < 0) {
            for (let i = prev.length - 1; i >= 0; i--) {
              if (prev[i].role === 'assistant') {
                idx = i;
                break;
              }
            }
          }
          if (idx < 0) {
            const id = nextMsgId();
            assistantIdRef.current = id;
            return [...prev, { id, role: 'assistant', text }];
          }
          const next = [...prev];
          next[idx] = { ...next[idx], text: replace ? text : next[idx].text + text };
          return next;
        });
        setPhase('Thinking…');
        break;
      }
      case 'code.tool.call': {
        const callId = typeof d.call_id === 'string' ? d.call_id : `tool-${tools.length}`;
        const toolName = typeof d.tool === 'string' ? d.tool : 'tool';
        setPhase(`Running ${toolName}…`);
        setTools((prev) =>
          prev.some((t) => t.callId === callId)
            ? prev
            : [
                ...prev,
                {
                  callId,
                  tool: toolName,
                  argsSummary: formatArgsSummary(d.args_summary),
                  turnId: currentTurnIdRef.current ?? undefined,
                },
              ],
        );
        // Clean step break before the next prose segment streams in.
        setMsgs((prev) => {
          const targetId = assistantIdRef.current;
          const idx = targetId != null ? prev.findIndex((m) => m.id === targetId && m.role === 'assistant') : -1;
          if (idx < 0) return prev;
          const cur = prev[idx].text;
          if (!cur || cur.endsWith('\n\n')) return prev;
          const next = [...prev];
          next[idx] = { ...next[idx], text: cur + '\n\n' };
          return next;
        });
        break;
      }
      case 'code.tool.result': {
        setPhase('Thinking…');
        setTools((prev) =>
          prev.map((t) =>
            t.callId === d.call_id
              ? {
                  ...t,
                  tool: typeof d.tool === 'string' ? d.tool : t.tool,
                  ok: typeof d.ok === 'boolean' ? d.ok : t.ok,
                  summary: typeof d.summary === 'string' ? d.summary : t.summary,
                  bytes: typeof d.bytes === 'number' ? d.bytes : t.bytes,
                }
              : t,
          ),
        );
        break;
      }
      case 'code.approval.required': {
        setApproval({
          approvalId: typeof d.approval_id === 'string' ? d.approval_id : '',
          tool: typeof d.tool === 'string' ? d.tool : 'tool',
          risk: typeof d.risk === 'string' ? d.risk : '',
          preview: d.preview,
          turnId: typeof d.turn_id === 'string' ? d.turn_id : undefined,
          callId: typeof d.call_id === 'string' ? d.call_id : undefined,
        });
        break;
      }
      case 'code.approval.resolved': {
        setApproval((prev) =>
          prev && typeof d.approval_id === 'string' && prev.approvalId !== d.approval_id ? prev : null,
        );
        if (typeof d.outcome === 'string') setStatusNote(`Approval ${d.outcome}.`);
        break;
      }
      case 'code.edit.applied': {
        const nextEntry: EditEntry = {
          path: typeof d.path === 'string' ? d.path : '(unknown path)',
          startLine: typeof d.start_line === 'number' ? d.start_line : undefined,
          endLine: typeof d.end_line === 'number' ? d.end_line : undefined,
          sha: typeof d.new_sha256 === 'string' ? d.new_sha256 : undefined,
          turnId: currentTurnIdRef.current ?? undefined,
        };
        setEdits((prev) =>
          prev.some(
            (e) =>
              e.path === nextEntry.path &&
              e.startLine === nextEntry.startLine &&
              e.endLine === nextEntry.endLine &&
              e.sha === nextEntry.sha &&
              e.turnId === nextEntry.turnId,
          )
            ? prev
            : [...prev, nextEntry],
        );
        break;
      }
      case 'code.turn.completed': {
        turnDoneRef.current = true;
        assistantIdRef.current = null;
        setMsgs((prev) => prev.filter((m) => m.role !== 'assistant' || m.text.trim().length > 0));
        setBusyBoth(false);
        const calls = typeof d.tool_calls === 'number' ? d.tool_calls : 0;
        const status = typeof d.status === 'string' ? d.status : 'completed';
        setTurnStatus({ status, toolCalls: calls });
        setStatusNote(null);
        break;
      }
      case 'code.error': {
        turnDoneRef.current = true;
        assistantIdRef.current = null;
        setBusyBoth(false);
        setError(
          typeof d.message === 'string' && d.message.trim()
            ? d.message
            : typeof d.code === 'string' && d.code.trim()
              ? d.code
              : 'Code turn failed.',
        );
        break;
      }
      default:
        break;
    }
  }, [recordUserTurn, setBusyBoth, tools.length]);

  const handleEventRef = useRef(handleEvent);
  handleEventRef.current = handleEvent;

  const adoptSession = useCallback((id: string, root?: string) => {
    if (sessionRef.current !== id) {
      seenSeqRef.current.clear();
    }
    sessionRef.current = id;
    setSessionId(id);
    try {
      window.localStorage.setItem(SESSION_STORAGE_KEY, id);
    } catch {
      // storage unavailable: session still works in-memory
    }
    if (root) setRepoRoot(root);
    filesForRef.current = null;
    setRepoFiles([]);
    setSessions((prev) =>
      prev.some((s) => s.session_id === id) ? prev : [{ session_id: id, repo_root: root }, ...prev],
    );
  }, []);

  const resetTranscript = useCallback(() => {
    abortRef.current?.abort();
    abortRef.current = null;
    assistantIdRef.current = null;
    turnDoneRef.current = false;
    seqRef.current = 0;
    seenSeqRef.current.clear();
    seenUserTurnsRef.current.clear();
    livePendingUserRef.current = null;
    pinnedToBottomRef.current = true;
    lastApprovalScrollRef.current = null;
    currentTurnIdRef.current = null;
    setMsgs([]);
    setTools([]);
    setEdits([]);
    setApproval(null);
    setTurnStatus(null);
    setStatusNote(null);
    setError(null);
    setCurrentTurnId(null);
    setFileOpen(false);
    setBusyBoth(false);
  }, [setBusyBoth]);

  const replaySession = useCallback(
    (id: string) => {
      abortRef.current?.abort();
      const controller = new AbortController();
      abortRef.current = controller;
      void streamCodeEvents(id, 0, handleEventRef.current, controller.signal)
        .then((last) => {
          seqRef.current = last;
        })
        .catch(() => undefined)
        .finally(() => {
          if (abortRef.current === controller) {
            abortRef.current = null;
            setBusyBoth(false);
          }
        });
    },
    [setBusyBoth],
  );

  const switchSession = useCallback(
    (id: string) => {
      if (!id || busyRef.current || sessionRef.current === id) return;
      resetTranscript();
      restoredRef.current.add(id);
      adoptSession(id);
      replaySession(id);
    },
    [adoptSession, replaySession, resetTranscript],
  );

  const newSession = useCallback(async () => {
    if (busyRef.current) return;
    resetTranscript();
    try {
      const created = await createCodeSession();
      restoredRef.current.add(created.session_id);
      adoptSession(created.session_id, created.repo_root);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not create a new code session.');
    }
  }, [adoptSession, resetTranscript]);

  const ensureSession = useCallback(async (): Promise<string> => {
    if (sessionRef.current) return sessionRef.current;
    const created = await createCodeSession();
    adoptSession(created.session_id, created.repo_root);
    return created.session_id;
  }, [adoptSession]);

  useEffect(() => {
    if (config?.enabled !== true) return;
    let cancelled = false;
    const savedId = window.localStorage.getItem(SESSION_STORAGE_KEY);
    if (savedId && !restoredRef.current.has(savedId) && !sessionRef.current) {
      restoredRef.current.add(savedId);
      adoptSession(savedId);
      replaySession(savedId);
    }
    void listCodeSessions()
      .then((lst) => {
        if (cancelled) return;
        setSessions(lst);
        if (
          savedId &&
          sessionRef.current === savedId &&
          !busyRef.current &&
          !lst.some((s) => s.session_id === savedId)
        ) {
          sessionRef.current = null;
          setSessionId(null);
          try {
            window.localStorage.removeItem(SESSION_STORAGE_KEY);
          } catch {
            // storage unavailable
          }
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [config?.enabled === true, adoptSession, replaySession]);

  const sendPrompt = useCallback(
    async (rawPrompt: string) => {
      const prompt = rawPrompt.trim();
      if (!prompt || busyRef.current) return;
      setModelOpen(false);
      setError(null);
      setStatusNote(null);
      setTurnStatus(null);
      setPhase('Thinking…');
      turnDoneRef.current = false;
      livePendingUserRef.current = prompt;
      setMsgs((prev) => [...prev, { id: nextMsgId(), role: 'user', text: prompt }]);
      abortRef.current?.abort();
      const controller = new AbortController();
      abortRef.current = controller;
      setBusyBoth(true);
      try {
        const sid = await ensureSession();
        let lastSeq = await streamCodeMessage(
          sid,
          prompt,
          handleEvent,
          controller.signal,
          modelOptsRef.current,
        );
        seqRef.current = lastSeq;
        // Stream ended without a terminal event: replay anything missed, but
        // bound the wait — the replay stream itself never terminates.
        if (busyRef.current && !turnDoneRef.current && !controller.signal.aborted) {
          const replay = streamCodeEvents(sid, lastSeq, handleEvent, controller.signal);
          const grace = new Promise<number>((resolve) =>
            window.setTimeout(() => resolve(seqRef.current), 4000),
          );
          const winner = await Promise.race([
            replay
              .then((v) => ({ kind: 'replay' as const, value: v }))
              .catch(() => ({ kind: 'timeout' as const, value: seqRef.current })),
            grace.then((v) => ({ kind: 'timeout' as const, value: v })),
          ]);
          if (winner.kind === 'timeout') {
            controller.abort();
          } else {
            lastSeq = winner.value;
            seqRef.current = lastSeq;
          }
        }
      } catch (err) {
        if (controller.signal.aborted) {
          if (!turnDoneRef.current) setStatusNote('Turn cancelled.');
          setMsgs((prev) => prev.filter((m) => m.role !== 'assistant' || m.text.trim().length > 0));
        } else {
          setError(err instanceof Error ? err.message : 'Code turn failed.');
        }
      } finally {
        if (abortRef.current === controller) abortRef.current = null;
        setBusyBoth(false);
      }
    },
    [ensureSession, handleEvent, setBusyBoth],
  );

  const syncFilePicker = useCallback(
    (val: string) => {
      const ta = textareaRef.current;
      const cursor = ta?.selectionStart ?? val.length;
      const match = /(?:^|\s)@([A-Za-z0-9_./-]*)$/.exec(val.slice(0, cursor));
      if (!match) {
        setFileOpen(false);
        setFileQuery(null);
        return;
      }
      setFileQuery(match[1]);
      setFileOpen(true);
      setFileIndex(0);
      const sid = sessionRef.current;
      if (sid && filesForRef.current !== sid) {
        filesForRef.current = sid;
        void listCodeFiles(sid)
          .then(setRepoFiles)
          .catch(() => setRepoFiles([]));
      } else if (!sid && filesForRef.current !== 'pending') {
        filesForRef.current = 'pending';
        void ensureSession()
          .then((newSid) => {
            filesForRef.current = newSid;
            return listCodeFiles(newSid);
          })
          .then(setRepoFiles)
          .catch(() => {
            filesForRef.current = null;
            setRepoFiles([]);
          });
      }
    },
    [ensureSession],
  );

  const insertFile = useCallback(
    (path: string) => {
      const ta = textareaRef.current;
      const val = draft;
      const cursor = ta?.selectionStart ?? val.length;
      const before = val.slice(0, cursor);
      const after = val.slice(cursor);
      const match = /(?:^|\s)@([A-Za-z0-9_./-]*)$/.exec(before);
      const token = `@${path} `;
      let nextVal: string;
      if (match) {
        const startIdx = before.length - match[0].length + (match[0].startsWith(' ') ? 1 : 0);
        nextVal = `${before.slice(0, startIdx)}${token}${after}`;
      } else {
        const needsSpace = before.length > 0 && !/\s$/.test(before);
        nextVal = `${before}${needsSpace ? ' ' : ''}${token}${after}`;
      }
      setDraft(nextVal);
      setFileOpen(false);
      window.setTimeout(() => {
        const el = textareaRef.current;
        if (el) {
          el.focus();
          const pos = nextVal.length - after.length;
          el.setSelectionRange(pos, pos);
        }
      }, 0);
    },
    [draft],
  );

  const visibleFiles = (
    fileQuery
      ? repoFiles.filter((f) => f.toLowerCase().includes(fileQuery.toLowerCase()))
      : repoFiles
  ).slice(0, 8);

  const send = useCallback(async () => {
    const prompt = draft.trim();
    if (!prompt || busyRef.current) return;
    setDraft('');
    setFileOpen(false);
    setModelOpen(false);
    await sendPrompt(prompt);
  }, [draft, sendPrompt]);

  const cancel = useCallback(() => {
    abortRef.current?.abort();
    const sid = sessionRef.current;
    if (sid) {
      void cancelCodeSession(sid).catch(() => undefined);
    }
    assistantIdRef.current = null;
    livePendingUserRef.current = null;
    setMsgs((prev) => prev.filter((m) => m.role !== 'assistant' || m.text.trim().length > 0));
    setBusyBoth(false);
    setStatusNote('Turn cancelled.');
  }, [setBusyBoth]);

  const decide = useCallback(
    (allow: boolean) => {
      if (!approval || decidingRef.current) return;
      decidingRef.current = true;
      setDeciding(true);
      decideCodeApproval(approval.approvalId, allow)
        .then(() => {
          setApproval(null);
          setStatusNote(allow ? 'Approval allowed.' : 'Approval denied.');
        })
        .catch((err: unknown) => {
          setError(err instanceof Error ? err.message : 'Could not record approval decision.');
        })
        .finally(() => {
          decidingRef.current = false;
          setDeciding(false);
        });
    },
    [approval],
  );

  const disabled = configChecked && config?.enabled !== true;
  const riskClass = approval?.risk.toLowerCase().includes('high')
    ? ' code-risk-high'
    : approval?.risk.toLowerCase().includes('med')
      ? ' code-risk-med'
      : '';
  const previewRows = approval ? previewSegments(approval.preview) : [];
  const editLines = edits.map((e) => {
    const displayPath = stripVerbatimPrefix(e.path);
    const range =
      e.startLine != null && e.endLine != null
        ? `${displayPath}:${e.startLine}-${e.endLine}`
        : displayPath;
    return e.sha ? `${range}  sha256:${e.sha.slice(0, 12)}` : range;
  });
  const currentTools = currentTurnId
    ? tools.filter((t) => !t.turnId || t.turnId === currentTurnId)
    : tools;
  const currentEdits = currentTurnId
    ? edits.filter((e) => !e.turnId || e.turnId === currentTurnId)
    : edits;
  const currentEditLines = editLines.filter((_, i) => {
    const e = edits[i];
    return !currentTurnId || !e.turnId || e.turnId === currentTurnId;
  });
  const prevTurnSummaries: string[] = [];
  if (currentTurnId) {
    const seen: string[] = [];
    for (const t of tools) {
      if (t.turnId && t.turnId !== currentTurnId && !seen.includes(t.turnId)) seen.push(t.turnId);
    }
    for (const e of edits) {
      if (e.turnId && e.turnId !== currentTurnId && !seen.includes(e.turnId)) seen.push(e.turnId);
    }
    for (const tid of seen) {
      const tc = tools.filter((t) => t.turnId === tid).length;
      const ec = edits.filter((e) => e.turnId === tid).length;
      prevTurnSummaries.push(`Previous turn · ${tc} tool call${tc === 1 ? '' : 's'} · ${ec} edit${ec === 1 ? '' : 's'}`);
    }
  }
  const displayRepoRoot = stripVerbatimPrefix(repoRoot);

  return (
    <div className="code-view" data-testid="code-view">
      <div className="code-header">
        <span className="code-title">Code</span>
        <span className="code-repo-root" data-testid="code-repo-root" title={displayRepoRoot}>
          {displayRepoRoot || (configChecked ? 'No workspace configured' : 'Loading workspace…')}
        </span>
        <span className="code-header-meta">
          {sessions.length > 0 && (
            <select
              className="code-session-select"
              data-testid="code-session-select"
              aria-label="Code session"
              value={sessionId ?? ''}
              disabled={busy}
              onChange={(e) => switchSession(e.target.value)}
            >
              <option value="" disabled>
                Session…
              </option>
              {sessions.map((s) => (
                <option
                  key={s.session_id}
                  value={s.session_id}
                  title={s.repo_root ? stripVerbatimPrefix(s.repo_root) : s.session_id}
                >
                  {s.session_id.slice(0, 8)}
                  {s.repo_root ? ` · ${compactRepoLabel(s.repo_root)}` : ''}
                </option>
              ))}
            </select>
          )}
          <button
            type="button"
            className="code-btn"
            data-testid="code-new-session-btn"
            disabled={busy || disabled}
            onClick={() => void newSession()}
          >
            New session
          </button>
          {config?.context_window ? (
            <span className="code-meta-badge">Context {config.context_window.toLocaleString()}</span>
          ) : null}
          <span className={`code-meta-badge${busy ? ' is-accent' : ''}`}>
            {busy ? 'Working' : sessionId ? 'Session ready' : 'No session'}
          </span>
        </span>
      </div>

      {disabled ? (
        <div className="code-disabled-note" data-testid="code-disabled-note">
          {configError ?? 'The code workspace is not enabled on this computer.'}
        </div>
      ) : (
        <>
          <div className="code-scroll" ref={scrollRef} onScroll={handleScroll}>
            <div className="code-feed">
              {msgs.length === 0 && tools.length === 0 && !busy && (
                <div className="code-empty">
                  <TerminalIcon size={32} />
                  <div className="code-empty-title">Describe a coding task to begin.</div>
                  <div>Changes and commands pause for approval before they run.</div>
                </div>
              )}
              {msgs.map((m) =>
                m.role === 'user' ? (
                  <div key={m.id} className="code-msg-user">
                    {m.text}
                  </div>
                ) : (
                  <div key={m.id} className="code-msg-assistant">
                    <MarkdownText text={dedupeConsecutiveLines(sanitizeToolLeak(m.text))} />
                  </div>
                ),
              )}
              {busy && (
                <div className="code-activity" role="status" data-testid="code-activity">
                  <ClockIcon size={13} className="code-tool-pending" />
                  <span>{phase}</span>
                  <span className="tabular">{formatElapsed(elapsedSec)}</span>
                </div>
              )}
              {prevTurnSummaries.length > 0 && (
                <div className="code-prev-turns" data-testid="code-prev-turns">
                  {prevTurnSummaries.map((s, i) => (
                    <div key={`${s}-${i}`}>{s}</div>
                  ))}
                </div>
              )}
              {currentTools.length > 0 && (
                <div>
                  <div className="code-section-label">Tool timeline</div>
                  <div className="code-tool-timeline" data-testid="code-tool-timeline" role="log" aria-label="Tool timeline">
                    {currentTools.map((t) => (
                      <div key={t.callId} className="code-tool-row">
                        {t.ok === true ? (
                          <CheckIcon size={14} className="code-tool-ok" />
                        ) : t.ok === false ? (
                          <CloseIcon size={14} className="code-tool-fail" />
                        ) : (
                          <ClockIcon size={14} className="code-tool-pending" />
                        )}
                        <span className="code-tool-name">{t.tool}</span>
                        {t.argsSummary ? <span className="code-tool-args">{t.argsSummary}</span> : null}
                        {t.summary ? <span className="code-tool-summary">{t.summary}</span> : null}
                        {typeof t.bytes === 'number' ? (
                          <span className="code-tool-bytes">{formatBytes(t.bytes)}</span>
                        ) : null}
                      </div>
                    ))}
                  </div>
                </div>
              )}
              {currentEdits.length > 0 && (
                <div>
                  <div className="code-section-label">Edits applied</div>
                  <pre className="code-edit-log" data-testid="code-edit-log">
                    {currentEditLines.join('\n')}
                  </pre>
                </div>
              )}
              {error && (
                <div className="code-error-line" role="alert" data-testid="code-error">
                  <AlertCircleIcon size={15} />
                  <span>{error}</span>
                </div>
              )}
              {approval && (
                <div
                  className="code-approval"
                  role="region"
                  aria-label="Approval required"
                  data-testid="code-approval-card"
                  onKeyDown={(e) => {
                    if (e.key === 'Escape') {
                      e.preventDefault();
                      denyBtnRef.current?.focus();
                      return;
                    }
                    if (e.altKey && (e.key === 'a' || e.key === 'A')) {
                      e.preventDefault();
                      decide(true);
                      return;
                    }
                    if (e.altKey && (e.key === 'd' || e.key === 'D')) {
                      e.preventDefault();
                      decide(false);
                      return;
                    }
                    if (e.key === 'Enter') {
                      const target = e.target as HTMLElement;
                      if (target.tagName !== 'TEXTAREA' && target.tagName !== 'INPUT') {
                        e.preventDefault();
                        decide(true);
                      }
                    }
                  }}
                >
                  <div className="code-approval-head">
                    <span className="code-approval-title">Approval required</span>
                    <span className="code-approval-tool">{approval.tool}</span>
                    {approval.risk ? (
                      <span className={`code-risk-badge${riskClass}`}>{approval.risk}</span>
                    ) : null}
                  </div>
                  {previewRows.length > 0 && (
                    <div className="code-approval-preview" data-testid="code-approval-preview">
                      {previewRows.map((r, i) => (
                        <div className="code-approval-row" key={`${r.label}-${i}`}>
                          <span className="code-approval-label">{r.label}</span>
                          <span className="code-approval-value">{r.value}</span>
                        </div>
                      ))}
                    </div>
                  )}
                  <div className="code-approval-actions">
                    <span className="code-approval-hint">Enter / Alt+A to allow · Alt+D to deny</span>
                    <button
                      ref={denyBtnRef}
                      type="button"
                      className="code-btn code-btn-danger"
                      disabled={deciding}
                      onClick={() => decide(false)}
                      data-testid="code-approval-deny"
                    >
                      Deny
                    </button>
                    <button
                      ref={allowBtnRef}
                      type="button"
                      className="code-btn code-btn-primary"
                      disabled={deciding}
                      onClick={() => decide(true)}
                      data-testid="code-approval-allow"
                    >
                      Allow
                    </button>
                  </div>
                </div>
              )}
              {turnStatus && !busy && (
                <div
                  className={`code-turn-note${
                    turnStatus.status === 'step_limit'
                      ? ' code-turn-note-step-limit'
                      : turnStatus.status === 'error'
                        ? ' code-turn-note-error'
                        : ''
                  }`}
                  role="status"
                  data-testid="code-turn-status"
                >
                  <span>
                    Turn {turnStatus.status} · {turnStatus.toolCalls} tool call
                    {turnStatus.toolCalls === 1 ? '' : 's'}
                  </span>
                  {turnStatus.status === 'step_limit' && (
                    <button
                      type="button"
                      className="code-btn"
                      onClick={() =>
                        void sendPrompt(
                          'Continue from where you left off. Finish the task and verify the result.',
                        )
                      }
                      data-testid="code-continue-btn"
                    >
                      Continue
                    </button>
                  )}
                </div>
              )}
              {statusNote && !busy && (
                <div className="code-status-line" role="status" data-testid="code-status">
                  {statusNote}
                </div>
              )}
            </div>
          </div>

          <div className="code-composer-wrap">
            {fileOpen && (
              <div
                className="code-file-popover"
                role="listbox"
                aria-label="Files"
                data-testid="code-file-popover"
              >
                {visibleFiles.length === 0 ? (
                  <div className="code-file-empty">No matching files</div>
                ) : (
                  visibleFiles.map((f, i) => (
                    <div
                      key={f}
                      role="option"
                      aria-selected={i === fileIndex}
                      className={`code-file-opt${i === fileIndex ? ' active' : ''}`}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        insertFile(f);
                      }}
                      onMouseEnter={() => setFileIndex(i)}
                    >
                      {f}
                    </div>
                  ))
                )}
              </div>
            )}
            <div className="code-composer">
              <textarea
                ref={textareaRef}
                className="code-composer-textarea"
                value={draft}
                onChange={(e) => {
                  setDraft(e.target.value);
                  syncFilePicker(e.target.value);
                }}
                onKeyDown={(e) => {
                  if (fileOpen && e.key === 'Escape') {
                    e.preventDefault();
                    setFileOpen(false);
                    return;
                  }
                  if (fileOpen && visibleFiles.length > 0) {
                    if (e.key === 'ArrowDown') {
                      e.preventDefault();
                      setFileIndex((i) => (i + 1) % visibleFiles.length);
                      return;
                    }
                    if (e.key === 'ArrowUp') {
                      e.preventDefault();
                      setFileIndex((i) => (i - 1 + visibleFiles.length) % visibleFiles.length);
                      return;
                    }
                    if (e.key === 'Enter') {
                      e.preventDefault();
                      const chosen = visibleFiles[fileIndex];
                      if (chosen) insertFile(chosen);
                      return;
                    }
                  }
                  if (e.key === 'Enter' && !e.shiftKey) {
                    e.preventDefault();
                    void send();
                  }
                }}
                placeholder="Describe the change to make… (@ to reference a file)"
                aria-label="Code prompt"
                data-testid="code-composer-input"
                rows={2}
              />
              {busy ? (
                <button
                  type="button"
                  className="code-btn"
                  onClick={cancel}
                  data-testid="code-cancel-btn"
                >
                  <StopSquareIcon size={14} />
                  Cancel
                </button>
              ) : (
                <button
                  type="button"
                  className="code-btn code-btn-primary"
                  disabled={!draft.trim() || disabled}
                  onClick={() => void send()}
                  data-testid="code-send-btn"
                >
                  <SendArrowIcon size={15} />
                  Send
                </button>
              )}
            </div>
            {codeModels.length > 0 && (
              <div className="code-composer-toolbar">
                <div ref={modelWrapRef} className="composer-model-controls">
                  <button
                    type="button"
                    className={`cw-model-chip ${modelSel.selectedModelId !== null ? 'pinned' : ''}`}
                    disabled={busy || modelSel.loadingModelId !== null}
                    aria-expanded={modelOpen}
                    aria-haspopup="menu"
                    aria-label="Choose model"
                    title="Choose model or switch Auto mode"
                    onClick={() => setModelOpen((v) => !v)}
                    data-testid="model-chip-btn"
                  >
                    <span className="cw-model-chip-dot" aria-hidden="true" />
                    <span>
                      {modelSel.loadingModelId !== null
                        ? 'Loading…'
                        : modelSel.selectedModelId
                          ? shortCodeModelLabel(modelSel.selectedModelId)
                          : 'Auto'}
                    </span>
                    {effectiveThinking && <span className="cw-model-think-tag">· Think</span>}
                    <span className="cw-model-caret" aria-hidden="true">
                      <ChevronDownIcon size={13} />
                    </span>
                  </button>

                  {modelOpen && (
                    <div
                      className={`cw-model-popover pos-${modelPopoverPos.vertical} align-${modelPopoverPos.horizontal}`}
                      style={{ maxHeight: `${modelPopoverPos.maxHeight}px` }}
                      role="menu"
                      aria-label="Models"
                    >
                      <div className="cw-model-pop-head">Model selection</div>
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={modelSel.selectedModelId === null}
                        className={`cw-model-opt ${modelSel.selectedModelId === null ? 'active' : ''}`}
                        onClick={() => {
                          void modelSel.selectModel(null);
                          setModelOpen(false);
                        }}
                      >
                        <div className="cw-model-opt-main">
                          <span className="cw-model-opt-name">Auto</span>
                          <span className="cw-model-opt-sub">
                            Uses resident text model unless swapped
                          </span>
                        </div>
                        {modelSel.selectedModelId === null && (
                          <span className="cw-model-check">
                            <CheckIcon size={14} />
                          </span>
                        )}
                      </button>

                      <div className="cw-model-pop-sep" />

                      {codeModels.map((m) => {
                        const isSelected = modelSel.selectedModelId === m.id;
                        const isResident = modelSel.modelResident === m.id || m.resident;
                        const isLoading = modelSel.loadingModelId === m.id;
                        return (
                          <button
                            key={m.id}
                            type="button"
                            role="menuitemradio"
                            aria-checked={isSelected}
                            disabled={busy || modelSel.loadingModelId !== null || m.available === false}
                            className={`cw-model-opt ${isSelected ? 'active' : ''}`}
                            data-testid={`model-switch-${m.id}`}
                            onClick={() => {
                              void modelSel.selectModel(m.id);
                              setModelOpen(false);
                            }}
                          >
                            <span
                              className={`composer-model-dot ${
                                isLoading ? 'loading' : isResident ? 'resident' : ''
                              }`}
                              aria-hidden="true"
                            />
                            <div className="cw-model-opt-main">
                              <span className="cw-model-opt-name">{shortCodeModelLabel(m.id)}</span>
                              <span className="cw-model-opt-sub font-mono">
                                {m.id} · {m.role}
                                {isResident ? ' · loaded' : ''}
                                {m.available === false ? ' · missing' : ''}
                              </span>
                            </div>
                            {isSelected && (
                              <span className="cw-model-check">
                                <CheckIcon size={14} />
                              </span>
                            )}
                          </button>
                        );
                      })}

                      <div className="cw-model-pop-sep" />
                      <button
                        type="button"
                        role="menuitemcheckbox"
                        aria-checked={effectiveThinking}
                        aria-disabled={!thinkingSupported}
                        className={`cw-model-opt ${effectiveThinking ? 'active' : ''}`}
                        data-testid="thinking-toggle-btn"
                        disabled={!thinkingSupported || busy || modelSel.loadingModelId !== null}
                        title={
                          !thinkingSupported
                            ? 'Unsupported by the loaded model'
                            : 'Toggle deeper reasoning'
                        }
                        onClick={() => {
                          if (!thinkingSupported) return;
                          void modelSel.toggleThinking();
                          setModelOpen(false);
                        }}
                      >
                        <div className="cw-model-opt-main">
                          <span className="cw-model-opt-name">Deeper reasoning</span>
                          <span className="cw-model-opt-sub">
                            {!thinkingSupported
                              ? `Unavailable — ${activeCodeModel ? shortCodeModelLabel(activeCodeModel.id) : 'loaded model'} does not support reasoning`
                              : effectiveThinking
                                ? 'Enabled (shown inside Steps)'
                                : 'Enable step-by-step reasoning'}
                          </span>
                        </div>
                        <span className={`cw-switch ${effectiveThinking ? 'on' : ''}`}>
                          {!thinkingSupported ? 'Unavailable' : effectiveThinking ? 'On' : 'Off'}
                        </span>
                      </button>
                    </div>
                  )}

                  {modelSel.modelError && (
                    <span className="composer-model-err" role="status">
                      {modelSel.modelError}
                    </span>
                  )}
                </div>
                <span className="code-model-shared-note" data-testid="code-shared-model-note">
                  Code runs on the resident text model unless explicitly swapped (shared on 8 GB GPUs).
                </span>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}
