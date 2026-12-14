// Code workspace v2 (Cursor/Zed IDE layout): workspace switcher header, E/S/H activity rail,
// lazy-loaded CodeMirror 6 editor with bottom Terminal/Output/Problems panel under editor only,
// resizable full-height right Agent panel with grouped tool steps, CodeDiffView, and CodeComposer.
import {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
} from 'react';
import {
  AlertCircleIcon,
  CheckIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  ClockIcon,
  CloseIcon,
  EvidenceIcon,
  HelpIcon,
  PlusIcon,
  RefreshIcon,
  SearchIcon,
  SidebarIcon,
  TerminalIcon,
} from '../components/icons';
import { useOptionalSession } from '../api/sessionStore';
import { MarkdownText } from '../components/MarkdownText';
import { useModelSelector } from '../ring/useModelSelector';
import type { ConfiguredModelInfo } from '../types';
import { sanitizeToolLeak } from '../utils/sanitizeToolLeak';
import { CodeComposer } from './CodeComposer';
import { CodeDiffView } from './CodeDiffView';
import {
  CODE_SHORTCUTS,
  buildExplorerTree,
  fileBaseName,
  flattenVisibleExplorerTree,
  formatCodeModelBadge,
  getCodeResponsiveMode,
  loadCodeLayout,
  matchCodeShortcut,
  normalizeCodePath,
  openBottomTab,
  parseProblemsOutput,
  rankMentionCandidates,
  resetBottomHeight,
  resetLeftWidth,
  resetRightWidth,
  resizeBottomPanel,
  resizeLeftPanel,
  resizeRightPanel,
  saveCodeLayout,
  summarizeToolSteps,
  toggleActivityTab,
  toggleBottomMaximized,
  toggleBottomPanel,
  toggleLeftSidebar,
  type CodeProblem,
  type CodeSinglePaneView,
  type CodeWorkspaceLayout,
  type ComposerSlashCommand,
} from './codeWorkspaceModel';
import {
  INITIAL_EDITOR_STATE,
  applyModelEditEvent,
  closeEditorTab,
  dismissModelConflictKeepMine,
  markTabSaved,
  openOrSelectTab,
  selectEditorTab,
  setTabError,
  setTabSaving,
  updateTabContent,
  type EditorState,
} from './editorModel';
import {
  CodeApiError,
  cancelCodeSession,
  cancelCodeTerminal,
  createCodeSession,
  decideCodeApproval,
  desktopRevealPath,
  getCodeConfig,
  getCodeFile,
  isCodeAdminDenied,
  isProtectedRootError,
  isTauriCodePickerAvailable,
  listCodeFiles,
  listCodeSessions,
  loadRecentCodeFolders,
  pickCodeFile,
  pickCodeFolder,
  runCodeTerminal,
  saveCodeFile,
  saveRecentCodeFolder,
  searchCodeFiles,
  streamCodeEvents,
  streamCodeMessage,
  type CodeConfig,
  type CodeSearchMatch,
  type CodeSessionListItem,
  type CodeStreamEvent,
} from './codeClient';
import './code.css';

const CodeEditor = lazy(() =>
  import('./CodeEditor').then((m) => ({ default: m.CodeEditor })),
);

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
  startedAt?: number;
  durationMs?: number;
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

interface TerminalLogEntry {
  id: number;
  kind: 'cmd' | 'stdout' | 'stderr' | 'meta';
  text: string;
}

interface OutputLogEntry {
  id: number;
  text: string;
  level: 'info' | 'warn' | 'error';
}

interface TerminalRunTracker {
  cmd: string;
  sseStarted: boolean;
  sseExited: boolean;
  sseOutput: string;
  httpSettled: boolean;
  httpOutput: string;
}

interface ApprovalDiffInfo {
  path: string;
  before: string;
  after: string;
  line?: number;
}

const SESSION_STORAGE_KEY = 'maos:code:session-id';
const PINNED_FILES_STORAGE_KEY = 'maos:code:pinned-files';
const RECENT_FILES_STORAGE_KEY = 'maos:code:recent-files';
const MAX_RECENT_FILES = 10;
const MAX_CHAT_TERMINAL_CHARS = 6000;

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

function toSessionRelPath(rawPath: string, currentRoot: string): string {
  const cleanRaw = stripVerbatimPrefix(rawPath).replace(/\\/g, '/').replace(/\/+$/, '');
  const cleanRoot = stripVerbatimPrefix(currentRoot).replace(/\\/g, '/').replace(/\/+$/, '');
  if (cleanRoot && cleanRaw.toLowerCase().startsWith(`${cleanRoot.toLowerCase()}/`)) {
    return cleanRaw.slice(cleanRoot.length + 1);
  }
  return cleanRaw.replace(/^\.\//, '');
}

function formatElapsed(totalSeconds: number): string {
  const m = Math.floor(totalSeconds / 60);
  const s = totalSeconds % 60;
  return `${m}:${String(s).padStart(2, '0')}`;
}

function formatRelativeTime(iso?: string): string {
  if (!iso) return 'recent';
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return iso;
  const diffMin = Math.max(0, Math.round((Date.now() - ms) / 60000));
  if (diffMin < 1) return 'just now';
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.round(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  const diffDays = Math.round(diffHr / 24);
  return `${diffDays}d ago`;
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
  if (typeof preview === 'string') {
    return preview ? [{ label: 'preview', value: stripVerbatimPrefix(preview) }] : [];
  }
  if (!preview || typeof preview !== 'object') return [];
  const obj = preview as Record<string, unknown>;
  const rows: Array<{ label: string; value: string }> = [];
  const seen = new Set<string>();
  const push = (label: string, value: unknown) => {
    seen.add(label);
    if (typeof value === 'string' && value.trim()) {
      rows.push({ label, value: stripVerbatimPrefix(value) });
    } else if (typeof value === 'number' || typeof value === 'boolean') {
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

function extractApprovalDiff(preview: unknown): ApprovalDiffInfo | null {
  if (!preview || typeof preview !== 'object') return null;
  const obj = preview as Record<string, unknown>;
  const path = typeof obj.path === 'string' && obj.path.trim() ? stripVerbatimPrefix(obj.path) : '';
  const line =
    typeof obj.start_line === 'number'
      ? obj.start_line
      : typeof obj.line === 'number'
        ? obj.line
        : undefined;
  if (typeof obj.before === 'string' && typeof obj.after === 'string') {
    return { path: path || 'pending change', before: obj.before, after: obj.after, line };
  }
  if (typeof obj.diff === 'string' && obj.diff.trim()) {
    const beforeLines: string[] = [];
    const afterLines: string[] = [];
    for (const raw of obj.diff.split(/\r?\n/)) {
      if (raw.startsWith('---') || raw.startsWith('+++') || raw.startsWith('@@')) continue;
      if (raw.startsWith('-')) {
        beforeLines.push(raw.slice(1));
      } else if (raw.startsWith('+')) {
        afterLines.push(raw.slice(1));
      } else if (raw.startsWith(' ')) {
        const text = raw.slice(1);
        beforeLines.push(text);
        afterLines.push(text);
      } else {
        beforeLines.push(raw);
        afterLines.push(raw);
      }
    }
    return {
      path: path || 'pending change',
      before: beforeLines.join('\n'),
      after: afterLines.join('\n'),
      line,
    };
  }
  return null;
}

function loadPinnedFilesMap(): Record<string, string> {
  try {
    const raw = window.localStorage.getItem(PINNED_FILES_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, string>) : {};
  } catch {
    return {};
  }
}

function savePinnedFileForSession(sessionId: string, pinned: string | null): void {
  try {
    const map = loadPinnedFilesMap();
    if (pinned && pinned.trim()) {
      map[sessionId] = pinned.trim();
    } else {
      delete map[sessionId];
    }
    window.localStorage.setItem(PINNED_FILES_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // storage unavailable
  }
}

function loadRecentFilesMap(): Record<string, string[]> {
  try {
    const raw = window.localStorage.getItem(RECENT_FILES_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, string[]>) : {};
  } catch {
    return {};
  }
}

function saveRecentFileForRoot(root: string, relPath: string): string[] {
  const key = normalizeCodePath(stripVerbatimPrefix(root || 'default')).toLowerCase();
  const clean = normalizeCodePath(relPath);
  const map = loadRecentFilesMap();
  const existing = Array.isArray(map[key]) ? map[key] : [];
  const next = [clean, ...existing.filter((p) => p !== clean)].slice(0, MAX_RECENT_FILES);
  map[key] = next;
  try {
    window.localStorage.setItem(RECENT_FILES_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // storage unavailable
  }
  return next;
}

function readRecentFilesForRoot(root: string): string[] {
  const key = normalizeCodePath(stripVerbatimPrefix(root || 'default')).toLowerCase();
  const map = loadRecentFilesMap();
  return Array.isArray(map[key]) ? map[key] : [];
}

let msgSeq = 0;
function nextMsgId(): number {
  msgSeq += 1;
  return msgSeq;
}

let termSeq = 0;
function nextTermId(): number {
  termSeq += 1;
  return termSeq;
}

let outSeq = 0;
function nextOutputId(): number {
  outSeq += 1;
  return outSeq;
}

export function CodeView() {
  const [config, setConfig] = useState<CodeConfig | null>(null);
  const [configChecked, setConfigChecked] = useState(false);
  const [configError, setConfigError] = useState<string | null>(null);
  const [adminDenied, setAdminDenied] = useState(false);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [repoRoot, setRepoRoot] = useState('');
  const [gitBranch, setGitBranch] = useState<string | null>(null);
  const [pinnedFile, setPinnedFile] = useState<string | null>(null);
  const [msgs, setMsgs] = useState<ChatMsg[]>([]);
  const [tools, setTools] = useState<ToolEntry[]>([]);
  const [edits, setEdits] = useState<EditEntry[]>([]);
  const [approval, setApproval] = useState<PendingApproval | null>(null);
  const [busy, setBusy] = useState(false);
  const [deciding, setDeciding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [statusNote, setStatusNote] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [attachedChips, setAttachedChips] = useState<string[]>([]);
  const [phase, setPhase] = useState('Thinking…');
  const [elapsedSec, setElapsedSec] = useState(0);
  const [turnStatus, setTurnStatus] = useState<TurnStatus | null>(null);
  const [currentTurnId, setCurrentTurnId] = useState<string | null>(null);
  const [sessions, setSessions] = useState<CodeSessionListItem[]>([]);
  const [repoFiles, setRepoFiles] = useState<string[]>([]);
  const [filesLoading, setFilesLoading] = useState(false);
  const [drawerFilter, setDrawerFilter] = useState('');
  const [collapsedFolders, setCollapsedFolders] = useState<Set<string>>(() => new Set());
  const [workspaceBarOpen, setWorkspaceBarOpen] = useState(false);
  const [workspaceMode, setWorkspaceMode] = useState<'folder' | 'file'>('folder');
  const [workspacePathInput, setWorkspacePathInput] = useState('');
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  const [switchingWorkspace, setSwitchingWorkspace] = useState(false);
  const [recentFolders, setRecentFolders] = useState<string[]>(() => loadRecentCodeFolders());
  const [recentFiles, setRecentFiles] = useState<string[]>([]);

  // Search-in-files panel state
  const [searchQuery, setSearchQuery] = useState('');
  const [searchCaseSensitive, setSearchCaseSensitive] = useState(false);
  const [searchBusy, setSearchBusy] = useState(false);
  const [searchMatches, setSearchMatches] = useState<CodeSearchMatch[]>([]);
  const [searchTruncated, setSearchTruncated] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);

  // Header switcher, Quick Open (Ctrl+P), Shortcuts Help (?)
  const [switcherOpen, setSwitcherOpen] = useState(false);
  const [quickOpenVisible, setQuickOpenVisible] = useState(false);
  const [quickOpenQuery, setQuickOpenQuery] = useState('');
  const [quickOpenIdx, setQuickOpenIdx] = useState(0);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);

  // IDE split layout state (persisted) & responsive breakpoint overlays/drawers
  const [layout, setLayout] = useState<CodeWorkspaceLayout>(() => loadCodeLayout());
  const [draggingSplit, setDraggingSplit] = useState<'left' | 'right' | 'bottom' | null>(null);
  const [expandedStepGroups, setExpandedStepGroups] = useState<Record<string, boolean>>({});
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window !== 'undefined' ? window.innerWidth : 1440,
  );
  const [sideOverlayOpen, setSideOverlayOpen] = useState(false);
  const [agentDrawerOpen, setAgentDrawerOpen] = useState(false);
  const [singlePane, setSinglePane] = useState<CodeSinglePaneView>('editor');

  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  const responsiveMode = useMemo(() => getCodeResponsiveMode(viewportWidth), [viewportWidth]);

  useEffect(() => {
    if (responsiveMode === 'desktop') {
      setSideOverlayOpen(false);
      setAgentDrawerOpen(false);
    } else if (responsiveMode === 'side-overlay') {
      setAgentDrawerOpen(false);
    }
  }, [responsiveMode]);

  // Built-in terminal, Output & Editor state
  const [termCwd, setTermCwd] = useState('');
  const [termCommand, setTermCommand] = useState('');
  const [termEntries, setTermEntries] = useState<TerminalLogEntry[]>([]);
  const [outputEntries, setOutputEntries] = useState<OutputLogEntry[]>([]);
  const [termBusy, setTermBusy] = useState(false);
  const [termExitCode, setTermExitCode] = useState<number | null>(null);
  const [termCancelled, setTermCancelled] = useState(false);
  const [termError, setTermError] = useState<string | null>(null);
  const [termHistory, setTermHistory] = useState<string[]>([]);
  const [editorState, setEditorState] = useState<EditorState>(INITIAL_EDITOR_STATE);
  const [editorLoadingPath, setEditorLoadingPath] = useState<string | null>(null);
  const [activeLineHint, setActiveLineHint] = useState<number | null>(null);

  const updateLayout = useCallback(
    (updater: (prev: CodeWorkspaceLayout) => CodeWorkspaceLayout) => {
      setLayout((prev) => {
        const next = updater(prev);
        saveCodeLayout(next);
        return next;
      });
    },
    [],
  );

  const sessionRef = useRef<string | null>(null);
  const repoRootRef = useRef('');
  repoRootRef.current = repoRoot;
  const editorStateRef = useRef<EditorState>(editorState);
  editorStateRef.current = editorState;
  const switcherRef = useRef<HTMLDivElement>(null);
  const centerPaneRef = useRef<HTMLDivElement>(null);
  const busyRef = useRef(false);
  const termBusyRef = useRef(false);
  const decidingRef = useRef(false);
  const seqRef = useRef(0);
  const seenSeqRef = useRef<Set<number>>(new Set());
  const turnAbortRef = useRef<AbortController | null>(null);
  const eventsAbortRef = useRef<AbortController | null>(null);
  const assistantIdRef = useRef<number | null>(null);
  const turnDoneRef = useRef(false);
  const turnCounterRef = useRef(0);
  const currentTurnIdRef = useRef<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const termScrollRef = useRef<HTMLDivElement>(null);
  const termInputRef = useRef<HTMLInputElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const quickOpenInputRef = useRef<HTMLInputElement>(null);
  const workspaceInputRef = useRef<HTMLInputElement>(null);
  const restoredRef = useRef<Set<string>>(new Set());
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const filesForRef = useRef<string | null>(null);
  const allowBtnRef = useRef<HTMLButtonElement>(null);
  const denyBtnRef = useRef<HTMLButtonElement>(null);
  const pinnedToBottomRef = useRef(true);
  const lastApprovalScrollRef = useRef<string | null>(null);
  const seenUserTurnsRef = useRef<Set<string>>(new Set());
  const livePendingUserRef = useRef<string | null>(null);
  const pendingTermRunRef = useRef<TerminalRunTracker | null>(null);
  const termHistoryIdxRef = useRef(-1);
  const termDraftBeforeHistoryRef = useRef('');
  const lastUserPromptRef = useRef<string | null>(null);
  const pendingJumpRef = useRef<{ path: string; line: number } | null>(null);

  const setBusyBoth = useCallback((v: boolean) => {
    busyRef.current = v;
    setBusy(v);
  }, []);

  const setTermBusyBoth = useCallback((v: boolean) => {
    termBusyRef.current = v;
    setTermBusy(v);
  }, []);

  const appendOutput = useCallback((text: string, level: OutputLogEntry['level'] = 'info') => {
    const clean = text.trim();
    if (!clean) return;
    setOutputEntries((prev) => [...prev.slice(-299), { id: nextOutputId(), text: clean, level }]);
  }, []);

  const appendTermEntry = useCallback((entry: TerminalLogEntry) => {
    setTermEntries((prev) => {
      const last = prev[prev.length - 1];
      if (last && last.kind === entry.kind && (entry.kind === 'stdout' || entry.kind === 'stderr')) {
        const next = [...prev];
        next[next.length - 1] = { ...last, text: last.text + entry.text };
        return next;
      }
      return [...prev, entry];
    });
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
  const resolvedResidentId =
    modelSel.modelResident ??
    codeModels.find((m) => m.resident)?.id ??
    null;
  const modelDisplayText = useMemo(
    () =>
      formatCodeModelBadge({
        selectedModelId: modelSel.selectedModelId,
        residentModelId: resolvedResidentId,
      }),
    [modelSel.selectedModelId, resolvedResidentId],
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

  useEffect(() => {
    if (!switcherOpen) return undefined;
    const onDocDown = (e: MouseEvent) => {
      if (switcherRef.current && !switcherRef.current.contains(e.target as Node)) {
        setSwitcherOpen(false);
      }
    };
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setSwitcherOpen(false);
    };
    document.addEventListener('mousedown', onDocDown);
    window.addEventListener('keydown', onEsc);
    return () => {
      document.removeEventListener('mousedown', onDocDown);
      window.removeEventListener('keydown', onEsc);
    };
  }, [switcherOpen]);

  useEffect(() => {
    if (authNeeded) return;
    let cancelled = false;
    setConfigError(null);
    setAdminDenied(false);
    getCodeConfig()
      .then((cfg) => {
        if (cancelled) return;
        setConfig(cfg);
        if (cfg?.is_admin === false) {
          setAdminDenied(true);
        }
        if (cfg?.repo_root) {
          setRepoRoot(cfg.repo_root);
          setTermCwd(stripVerbatimPrefix(cfg.repo_root));
          setRecentFiles(readRecentFilesForRoot(cfg.repo_root));
        }
        setConfigChecked(true);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        if (isCodeAdminDenied(err)) {
          setAdminDenied(true);
          setConfigError('Administrator access is required to use the Code workspace.');
        } else {
          setConfigError(err instanceof Error ? err.message : 'Could not load code configuration.');
        }
        setConfigChecked(true);
      });
    return () => {
      cancelled = true;
      turnAbortRef.current?.abort();
      eventsAbortRef.current?.abort();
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
    const el = termScrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [termEntries, layout.bottomOpen, layout.bottomTab]);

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

  // Focus Allow when an approval arrives, unless user is typing in textarea/input.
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

  const scrollEditorToPendingLine = useCallback((relPath: string) => {
    const pending = pendingJumpRef.current;
    if (!pending || normalizeCodePath(pending.path) !== normalizeCodePath(relPath)) return;
    const targetLine = Math.max(1, pending.line);
    pendingJumpRef.current = null;
    setActiveLineHint(targetLine);
    let attempts = 0;
    const tryScroll = () => {
      const scroller = centerPaneRef.current?.querySelector('.cm-scroller');
      if (scroller instanceof HTMLElement) {
        scroller.scrollTop = Math.max(0, (targetLine - 4) * 18);
        return;
      }
      attempts += 1;
      if (attempts < 12) {
        window.requestAnimationFrame(tryScroll);
      }
    };
    window.requestAnimationFrame(tryScroll);
  }, []);

  useEffect(() => {
    if (editorState.activePath) {
      scrollEditorToPendingLine(editorState.activePath);
    }
  }, [editorState.activePath, scrollEditorToPendingLine]);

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

  const handleEvent = useCallback(
    (evt: CodeStreamEvent) => {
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
          const tid =
            typeof d.turn_id === 'string' && d.turn_id
              ? d.turn_id
              : `turn-${turnCounterRef.current}`;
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
          appendOutput(`Turn started (${tid})`);
          break;
        }
        case 'code.message.delta':
        case 'code.message.replace': {
          const text = typeof d.text === 'string' ? d.text : '';
          if (!text) break;
          const replace = evt.name === 'code.message.replace';
          setMsgs((prev) => {
            const targetId = assistantIdRef.current;
            let idx =
              targetId != null
                ? prev.findIndex((m) => m.id === targetId && m.role === 'assistant')
                : -1;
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
          const argsSummary = formatArgsSummary(d.args_summary);
          setPhase(`Running ${toolName}…`);
          appendOutput(`Tool call: ${toolName}${argsSummary ? ` (${argsSummary})` : ''}`);
          setTools((prev) =>
            prev.some((t) => t.callId === callId)
              ? prev
              : [
                  ...prev,
                  {
                    callId,
                    tool: toolName,
                    argsSummary,
                    turnId: currentTurnIdRef.current ?? undefined,
                    startedAt: Date.now(),
                  },
                ],
          );
          setMsgs((prev) => {
            const targetId = assistantIdRef.current;
            const idx =
              targetId != null
                ? prev.findIndex((m) => m.id === targetId && m.role === 'assistant')
                : -1;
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
          const now = Date.now();
          setTools((prev) =>
            prev.map((t) =>
              t.callId === d.call_id
                ? {
                    ...t,
                    tool: typeof d.tool === 'string' ? d.tool : t.tool,
                    ok: typeof d.ok === 'boolean' ? d.ok : t.ok,
                    summary: typeof d.summary === 'string' ? d.summary : t.summary,
                    bytes: typeof d.bytes === 'number' ? d.bytes : t.bytes,
                    durationMs: t.startedAt ? Math.max(0, now - t.startedAt) : t.durationMs,
                  }
                : t,
            ),
          );
          if (typeof d.summary === 'string' && d.summary.trim()) {
            appendOutput(d.summary, d.ok === false ? 'warn' : 'info');
          }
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
          appendOutput(`Approval requested for ${typeof d.tool === 'string' ? d.tool : 'tool'}`, 'warn');
          break;
        }
        case 'code.approval.resolved': {
          setApproval((prev) =>
            prev && typeof d.approval_id === 'string' && prev.approvalId !== d.approval_id
              ? prev
              : null,
          );
          if (typeof d.outcome === 'string') {
            setStatusNote(`Approval ${d.outcome}.`);
            appendOutput(`Approval ${d.outcome}`);
          }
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
          appendOutput(`Edit applied: ${stripVerbatimPrefix(nextEntry.path)}`);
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
          if (typeof d.path === 'string' && d.path.trim()) {
            const normEditPath = toSessionRelPath(d.path, repoRootRef.current);
            const editSha = typeof d.new_sha256 === 'string' ? d.new_sha256 : undefined;
            const { nextState, reloadPath } = applyModelEditEvent(
              editorStateRef.current,
              normEditPath,
              editSha,
            );
            editorStateRef.current = nextState;
            setEditorState(nextState);
            if (reloadPath) {
              const activeSid = sessionRef.current;
              if (activeSid) {
                void getCodeFile(activeSid, reloadPath)
                  .then((res) => {
                    if (sessionRef.current !== activeSid) return;
                    setEditorState((prev) => openOrSelectTab(prev, res, { forceReload: true }));
                  })
                  .catch(() => undefined);
              }
            }
          }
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
          appendOutput(`Turn ${status} (${calls} tool calls)`);
          const activeSid = sessionRef.current;
          const activeTabPath = editorStateRef.current.activePath;
          if (activeSid && activeTabPath) {
            void getCodeFile(activeSid, activeTabPath)
              .then((res) => {
                if (sessionRef.current !== activeSid) return;
                const { nextState, reloadPath } = applyModelEditEvent(
                  editorStateRef.current,
                  res.path,
                  res.sha256,
                );
                if (reloadPath) {
                  setEditorState((prev) => openOrSelectTab(prev, res, { forceReload: true }));
                } else if (nextState !== editorStateRef.current) {
                  editorStateRef.current = nextState;
                  setEditorState(nextState);
                }
              })
              .catch(() => undefined);
          }
          break;
        }
        case 'code.error': {
          turnDoneRef.current = true;
          assistantIdRef.current = null;
          setBusyBoth(false);
          const errMsg =
            typeof d.message === 'string' && d.message.trim()
              ? d.message
              : typeof d.code === 'string' && d.code.trim()
                ? d.code
                : 'Code turn failed.';
          setError(errMsg);
          appendOutput(errMsg, 'error');
          break;
        }
        case 'terminal_started': {
          const cmd =
            typeof d.command === 'string'
              ? d.command
              : typeof d.cmd === 'string'
                ? d.cmd
                : '';
          const cwd = typeof d.cwd === 'string' ? stripVerbatimPrefix(d.cwd) : '';
          if (cwd) setTermCwd(cwd);
          const run = pendingTermRunRef.current;
          if (run && !run.sseStarted && run.cmd === cmd.trim()) {
            run.sseStarted = true;
            if (!run.httpSettled) {
              setTermBusyBoth(true);
              setTermExitCode(null);
              setTermCancelled(false);
              setTermError(null);
            }
          } else {
            setTermBusyBoth(true);
            setTermExitCode(null);
            setTermCancelled(false);
            setTermError(null);
            if (cmd) {
              appendTermEntry({ id: nextTermId(), kind: 'cmd', text: `$ ${cmd}` });
            }
          }
          break;
        }
        case 'terminal_output': {
          const run = pendingTermRunRef.current;
          if (run && run.httpSettled && run.sseOutput === '' && run.httpOutput !== '') {
            break;
          }
          const rawChunk =
            typeof d.chunk === 'string'
              ? d.chunk
              : typeof d.output === 'string'
                ? d.output
                : typeof d.text === 'string'
                  ? d.text
                  : typeof d.line === 'string'
                    ? `${d.line}\n`
                    : '';
          if (rawChunk) {
            if (run) run.sseOutput += rawChunk;
            const kind = d.stream === 'stderr' ? 'stderr' : 'stdout';
            appendTermEntry({ id: nextTermId(), kind, text: rawChunk });
          }
          break;
        }
        case 'terminal_exited': {
          const code =
            typeof d.exit_code === 'number'
              ? d.exit_code
              : typeof d.exitCode === 'number'
                ? d.exitCode
                : typeof d.code === 'number'
                  ? d.code
                  : null;
          const cancelled = Boolean(d.cancelled);
          const run = pendingTermRunRef.current;
          if (run) {
            run.sseExited = true;
            if (run.httpSettled) {
              pendingTermRunRef.current = null;
            }
          }
          setTermBusyBoth(false);
          setTermExitCode(code);
          setTermCancelled(cancelled);
          if (
            cancelled &&
            (!run || !run.httpSettled || run.sseOutput !== '' || run.httpOutput === '')
          ) {
            appendTermEntry({ id: nextTermId(), kind: 'meta', text: '^C Command cancelled.' });
          }
          const termSid = sessionRef.current;
          const activeEdPath = editorStateRef.current.activePath;
          if (termSid && activeEdPath) {
            void getCodeFile(termSid, activeEdPath)
              .then((res) => {
                if (sessionRef.current !== termSid) return;
                const { nextState, reloadPath } = applyModelEditEvent(
                  editorStateRef.current,
                  res.path,
                  res.sha256,
                );
                if (reloadPath) {
                  setEditorState((prev) => openOrSelectTab(prev, res, { forceReload: true }));
                } else if (nextState !== editorStateRef.current) {
                  editorStateRef.current = nextState;
                  setEditorState(nextState);
                }
              })
              .catch(() => undefined);
          }
          break;
        }
        default:
          break;
      }
    },
    [appendOutput, appendTermEntry, recordUserTurn, setBusyBoth, setTermBusyBoth, tools.length],
  );

  const handleEventRef = useRef(handleEvent);
  handleEventRef.current = handleEvent;

  const refreshFilesForSession = useCallback(async (sid: string) => {
    filesForRef.current = sid;
    setFilesLoading(true);
    try {
      const files = await listCodeFiles(sid);
      if (filesForRef.current === sid) setRepoFiles(files);
    } catch {
      if (filesForRef.current === sid) setRepoFiles([]);
    } finally {
      if (filesForRef.current === sid) setFilesLoading(false);
    }
  }, []);

  const adoptSession = useCallback(
    (id: string, root?: string, nextPinned?: string | null, branch?: string | null) => {
      if (sessionRef.current !== id) {
        seenSeqRef.current.clear();
        setCollapsedFolders(new Set());
      }
      sessionRef.current = id;
      setSessionId(id);
      try {
        window.localStorage.setItem(SESSION_STORAGE_KEY, id);
      } catch {
        // storage unavailable
      }
      if (root) {
        setRepoRoot(root);
        setTermCwd(stripVerbatimPrefix(root));
        setRecentFiles(readRecentFilesForRoot(root));
      }
      if (branch !== undefined) {
        setGitBranch(branch);
      }
      if (nextPinned !== undefined) {
        const cleanPin = nextPinned && nextPinned.trim() ? nextPinned.trim() : null;
        setPinnedFile(cleanPin);
        savePinnedFileForSession(id, cleanPin);
      } else {
        const savedMap = loadPinnedFilesMap();
        setPinnedFile(savedMap[id] ?? null);
      }
      filesForRef.current = null;
      setRepoFiles([]);
      setSessions((prev) =>
        prev.some((s) => s.session_id === id)
          ? prev.map((s) =>
              s.session_id === id
                ? {
                    ...s,
                    repo_root: root ?? s.repo_root,
                    pinned_file: nextPinned !== undefined ? nextPinned : s.pinned_file,
                    git_branch: branch !== undefined ? branch : s.git_branch,
                  }
                : s,
            )
          : [
              {
                session_id: id,
                repo_root: root,
                pinned_file: nextPinned ?? undefined,
                git_branch: branch ?? undefined,
                created_at: new Date().toISOString(),
              },
              ...prev,
            ],
      );
    },
    [],
  );

  const resetTranscript = useCallback(() => {
    turnAbortRef.current?.abort();
    turnAbortRef.current = null;
    eventsAbortRef.current?.abort();
    eventsAbortRef.current = null;
    assistantIdRef.current = null;
    turnDoneRef.current = false;
    seqRef.current = 0;
    seenSeqRef.current.clear();
    seenUserTurnsRef.current.clear();
    livePendingUserRef.current = null;
    pinnedToBottomRef.current = true;
    lastApprovalScrollRef.current = null;
    currentTurnIdRef.current = null;
    pendingTermRunRef.current = null;
    setMsgs([]);
    setTools([]);
    setEdits([]);
    setApproval(null);
    setTurnStatus(null);
    setStatusNote(null);
    setError(null);
    setCurrentTurnId(null);
    setBusyBoth(false);
    setTermEntries([]);
    setOutputEntries([]);
    setTermExitCode(null);
    setTermCancelled(false);
    setTermError(null);
    setTermBusyBoth(false);
    setSearchMatches([]);
    setSearchTruncated(false);
    setSearchError(null);
    editorStateRef.current = INITIAL_EDITOR_STATE;
    setEditorState(INITIAL_EDITOR_STATE);
    setEditorLoadingPath(null);
    setActiveLineHint(null);
  }, [setBusyBoth, setTermBusyBoth]);

  const replaySession = useCallback(
    (id: string) => {
      eventsAbortRef.current?.abort();
      const controller = new AbortController();
      eventsAbortRef.current = controller;
      void streamCodeEvents(id, 0, handleEventRef.current, controller.signal)
        .then((last) => {
          seqRef.current = last;
        })
        .catch(() => undefined)
        .finally(() => {
          if (eventsAbortRef.current === controller) {
            eventsAbortRef.current = null;
            if (!turnAbortRef.current) setBusyBoth(false);
          }
        });
    },
    [setBusyBoth],
  );

  const ensureSession = useCallback(async (): Promise<string> => {
    if (sessionRef.current) return sessionRef.current;
    const created = await createCodeSession();
    restoredRef.current.add(created.session_id);
    adoptSession(
      created.session_id,
      created.repo_root,
      created.pinned_file ?? null,
      created.git_branch ?? null,
    );
    replaySession(created.session_id);
    void refreshFilesForSession(created.session_id);
    return created.session_id;
  }, [adoptSession, refreshFilesForSession, replaySession]);

  const openFileInEditor = useCallback(
    async (
      rawPath: string,
      opts?: { forceReload?: boolean; sessionOverride?: string; line?: number },
    ) => {
      const rel = toSessionRelPath(rawPath, repoRootRef.current);
      if (!rel) return;
      if (responsiveMode === 'side-overlay' || responsiveMode === 'agent-drawer') {
        setSideOverlayOpen(false);
      } else if (responsiveMode === 'single-pane') {
        setSinglePane('editor');
      }
      if (typeof opts?.line === 'number' && opts.line > 0) {
        pendingJumpRef.current = { path: rel, line: opts.line };
        setActiveLineHint(opts.line);
      } else {
        setActiveLineHint(null);
      }
      setEditorLoadingPath(rel);
      try {
        const sid = opts?.sessionOverride ?? (await ensureSession());
        const res = await getCodeFile(sid, rel);
        if (sessionRef.current !== sid) return;
        setEditorState((prev) => openOrSelectTab(prev, res, { forceReload: opts?.forceReload }));
        setRecentFiles(saveRecentFileForRoot(repoRootRef.current, res.path));
        scrollEditorToPendingLine(res.path);
      } catch (err) {
        const msg = err instanceof Error ? err.message : `Could not open ${rel}.`;
        setEditorState((prev) => {
          const hasTab = prev.tabs.some((t) => t.path === rel);
          return hasTab ? setTabError(prev, rel, msg) : prev;
        });
        setError(msg);
      } finally {
        setEditorLoadingPath((curr) => (curr === rel ? null : curr));
      }
    },
    [ensureSession, responsiveMode, scrollEditorToPendingLine],
  );

  const handleSaveEditorTab = useCallback(async (tabPath: string) => {
    const sid = sessionRef.current;
    if (!sid) return;
    const tab = editorStateRef.current.tabs.find((t) => t.path === tabPath);
    if (!tab || tab.saving) return;
    const contentToSave = tab.content;
    const baseSha = tab.baseSha256;
    setEditorState((prev) => setTabSaving(prev, tabPath, true));
    try {
      const saved = await saveCodeFile(sid, {
        path: tab.path,
        content: contentToSave,
        base_sha256: baseSha,
      });
      if (sessionRef.current !== sid) return;
      setEditorState((prev) =>
        markTabSaved(prev, saved.path || tab.path, saved.sha256, contentToSave, saved.size),
      );
      setStatusNote(`Saved ${fileBaseName(saved.path || tab.path)}.`);
    } catch (err) {
      if (sessionRef.current !== sid) return;
      const msg =
        err instanceof CodeApiError && err.status === 409
          ? err.message || 'File changed on disk. Reload before saving.'
          : err instanceof Error
            ? err.message
            : 'Could not save file.';
      setEditorState((prev) => setTabError(prev, tabPath, msg));
    }
  }, []);

  const switchSession = useCallback(
    (id: string) => {
      if (!id || busyRef.current || termBusyRef.current || sessionRef.current === id) return;
      const meta = sessions.find((s) => s.session_id === id);
      resetTranscript();
      restoredRef.current.add(id);
      adoptSession(id, meta?.repo_root, meta?.pinned_file, meta?.git_branch ?? null);
      replaySession(id);
      void refreshFilesForSession(id);
      const nextPin = meta?.pinned_file ?? loadPinnedFilesMap()[id] ?? null;
      if (nextPin) {
        void openFileInEditor(nextPin, { sessionOverride: id });
      }
    },
    [
      adoptSession,
      openFileInEditor,
      refreshFilesForSession,
      replaySession,
      resetTranscript,
      sessions,
    ],
  );

  const openWorkspace = useCallback(
    async (requestedWorkspace?: string, opts?: { rememberRecent?: boolean; closeBar?: boolean }) => {
      if (busyRef.current || termBusyRef.current || switchingWorkspace) return false;
      setWorkspaceError(null);
      setSwitchingWorkspace(true);
      try {
        const created = await createCodeSession(requestedWorkspace);
        resetTranscript();
        restoredRef.current.add(created.session_id);
        adoptSession(
          created.session_id,
          created.repo_root,
          created.pinned_file ?? null,
          created.git_branch ?? null,
        );
        replaySession(created.session_id);
        if (opts?.rememberRecent !== false && requestedWorkspace?.trim()) {
          const nextRecent = saveRecentCodeFolder(stripVerbatimPrefix(created.repo_root));
          setRecentFolders(nextRecent);
        }
        if (opts?.closeBar !== false) {
          setWorkspaceBarOpen(false);
        }
        setWorkspacePathInput('');
        void refreshFilesForSession(created.session_id);
        if (created.pinned_file) {
          void openFileInEditor(created.pinned_file, {
            forceReload: true,
            sessionOverride: created.session_id,
          });
        }
        return true;
      } catch (err) {
        if (isCodeAdminDenied(err)) {
          setAdminDenied(true);
          setWorkspaceError('Administrator access is required to manage code workspaces.');
        } else if (isProtectedRootError(err)) {
          setWorkspaceError(
            `Protected location refused: ${err instanceof Error ? err.message : 'Folder cannot be opened.'}`,
          );
        } else {
          setWorkspaceError(
            err instanceof Error ? err.message : 'Could not open the requested workspace.',
          );
        }
        return false;
      } finally {
        setSwitchingWorkspace(false);
      }
    },
    [
      adoptSession,
      openFileInEditor,
      refreshFilesForSession,
      replaySession,
      resetTranscript,
      switchingWorkspace,
    ],
  );

  const newSession = useCallback(async () => {
    await openWorkspace(repoRootRef.current || undefined, { rememberRecent: false, closeBar: true });
  }, [openWorkspace]);

  // Restore session and load sessions/files on mount when Code is enabled.
  useEffect(() => {
    if (config?.enabled !== true || adminDenied) return;
    let cancelled = false;
    const savedId = window.localStorage.getItem(SESSION_STORAGE_KEY);
    if (savedId && !restoredRef.current.has(savedId) && !sessionRef.current) {
      restoredRef.current.add(savedId);
      adoptSession(savedId);
      replaySession(savedId);
      void refreshFilesForSession(savedId);
    }
    void listCodeSessions()
      .then((lst) => {
        if (cancelled) return;
        setSessions(lst);
        if (savedId && sessionRef.current === savedId) {
          const matched = lst.find((s) => s.session_id === savedId);
          if (matched?.repo_root) {
            setRepoRoot(matched.repo_root);
            setTermCwd(stripVerbatimPrefix(matched.repo_root));
            setRecentFiles(readRecentFilesForRoot(matched.repo_root));
          }
          if (matched?.git_branch !== undefined) {
            setGitBranch(matched.git_branch ?? null);
          }
          if (!busyRef.current && !matched) {
            eventsAbortRef.current?.abort();
            eventsAbortRef.current = null;
            sessionRef.current = null;
            setSessionId(null);
            setPinnedFile(null);
            try {
              window.localStorage.removeItem(SESSION_STORAGE_KEY);
            } catch {
              // storage unavailable
            }
          }
        } else if (!sessionRef.current && lst.length === 0 && config?.repo_root) {
          void ensureSession();
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        if (isCodeAdminDenied(err)) {
          setAdminDenied(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [
    config?.enabled === true,
    config?.repo_root,
    adminDenied,
    adoptSession,
    ensureSession,
    refreshFilesForSession,
    replaySession,
  ]);

  const sendPrompt = useCallback(
    async (rawPrompt: string) => {
      let prompt = rawPrompt.trim();
      const pinned = pinnedFile?.trim();
      if (prompt && pinned) {
        const escaped = pinned.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        if (!new RegExp(`(?:^|\\s)@${escaped}(?:\\s|$)`).test(prompt)) {
          prompt = `@${pinned} ${prompt}`;
        }
      }
      if (!prompt || busyRef.current) return;
      lastUserPromptRef.current = rawPrompt.trim();
      setError(null);
      setStatusNote(null);
      setTurnStatus(null);
      setPhase('Thinking…');
      turnDoneRef.current = false;
      livePendingUserRef.current = prompt;
      setMsgs((prev) => [...prev, { id: nextMsgId(), role: 'user', text: prompt }]);
      turnAbortRef.current?.abort();
      const controller = new AbortController();
      turnAbortRef.current = controller;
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
          if (isCodeAdminDenied(err)) setAdminDenied(true);
          setError(err instanceof Error ? err.message : 'Code turn failed.');
        }
      } finally {
        if (turnAbortRef.current === controller) turnAbortRef.current = null;
        setBusyBoth(false);
      }
    },
    [ensureSession, handleEvent, pinnedFile, setBusyBoth],
  );

  const handleOpenFolderClick = useCallback(async () => {
    setSwitcherOpen(false);
    if (busyRef.current || termBusyRef.current || switchingWorkspace) return;
    setWorkspaceError(null);
    if (isTauriCodePickerAvailable()) {
      try {
        const picked = await pickCodeFolder();
        if (picked) {
          await openWorkspace(picked, { rememberRecent: true, closeBar: true });
        }
      } catch (err) {
        setWorkspaceError(
          err instanceof Error ? err.message : 'Could not open folder picker.',
        );
      }
      return;
    }
    setWorkspaceMode('folder');
    setWorkspaceBarOpen(true);
    window.setTimeout(() => workspaceInputRef.current?.focus(), 0);
  }, [openWorkspace, switchingWorkspace]);

  const handlePickFileClick = useCallback(async () => {
    setSwitcherOpen(false);
    if (busyRef.current || termBusyRef.current || switchingWorkspace) return;
    setWorkspaceError(null);
    if (isTauriCodePickerAvailable()) {
      try {
        const picked = await pickCodeFile();
        if (picked) {
          await openWorkspace(picked, { rememberRecent: true, closeBar: true });
        }
      } catch (err) {
        setWorkspaceError(
          err instanceof Error ? err.message : 'Could not open file picker.',
        );
      }
      return;
    }
    setWorkspaceMode('file');
    setWorkspaceBarOpen(true);
    window.setTimeout(() => workspaceInputRef.current?.focus(), 0);
  }, [openWorkspace, switchingWorkspace]);

  const handleRemovePinnedFile = useCallback((pathToRemove: string) => {
    setPinnedFile((curr) => {
      const next = curr === pathToRemove ? null : curr;
      if (sessionRef.current && next !== curr) {
        savePinnedFileForSession(sessionRef.current, next);
      }
      return next;
    });
  }, []);

  const handlePinRepoFile = useCallback((filePath: string) => {
    const clean = filePath.trim();
    if (!clean) return;
    setPinnedFile((prev) => {
      const next = prev === clean ? null : clean;
      if (sessionRef.current) {
        savePinnedFileForSession(sessionRef.current, next);
      }
      return next;
    });
  }, []);

  const executeTerminalCommand = useCallback(
    async (rawCmd: string) => {
      const cmd = rawCmd.trim();
      if (!cmd || termBusyRef.current || adminDenied) return;
      updateLayout((prev) => openBottomTab(prev, 'terminal'));
      setTermError(null);
      setTermExitCode(null);
      setTermCancelled(false);
      setTermCommand('');
      termHistoryIdxRef.current = -1;
      termDraftBeforeHistoryRef.current = '';
      setTermHistory((prev) => (prev[0] === cmd ? prev : [cmd, ...prev].slice(0, 50)));

      const runTracker: TerminalRunTracker = {
        cmd,
        sseStarted: false,
        sseExited: false,
        sseOutput: '',
        httpSettled: false,
        httpOutput: '',
      };
      pendingTermRunRef.current = runTracker;
      appendTermEntry({ id: nextTermId(), kind: 'cmd', text: `$ ${cmd}` });
      setTermBusyBoth(true);

      try {
        const sid = await ensureSession();
        const res = await runCodeTerminal(sid, cmd);
        runTracker.httpSettled = true;
        runTracker.httpOutput = res.output ?? '';
        if (runTracker.sseOutput === '' && runTracker.httpOutput) {
          appendTermEntry({ id: nextTermId(), kind: 'stdout', text: runTracker.httpOutput });
        }
        setTermExitCode(res.exit_code);
        setTermCancelled(res.cancelled);
        if (res.cancelled && runTracker.sseOutput === '' && !runTracker.sseExited) {
          appendTermEntry({ id: nextTermId(), kind: 'meta', text: '^C Command cancelled.' });
        }
        if (runTracker.sseExited && pendingTermRunRef.current === runTracker) {
          pendingTermRunRef.current = null;
        }
      } catch (err) {
        runTracker.httpSettled = true;
        if (pendingTermRunRef.current === runTracker) {
          pendingTermRunRef.current = null;
        }
        if (isCodeAdminDenied(err)) {
          setAdminDenied(true);
        }
        setTermError(err instanceof Error ? err.message : 'Terminal command failed.');
      } finally {
        setTermBusyBoth(false);
        window.setTimeout(() => termInputRef.current?.focus(), 0);
      }
    },
    [adminDenied, appendTermEntry, ensureSession, setTermBusyBoth, updateLayout],
  );

  const cancelTerminalCommand = useCallback(async () => {
    const sid = sessionRef.current;
    if (!sid) return;
    try {
      await cancelCodeTerminal(sid);
    } catch (err) {
      if (isCodeAdminDenied(err)) setAdminDenied(true);
      setTermError(err instanceof Error ? err.message : 'Could not cancel terminal command.');
    }
  }, []);

  const sendTerminalOutputToChat = useCallback(() => {
    const body = termEntries
      .map((entry) => entry.text.replace(/\r\n/g, '\n'))
      .join('\n')
      .trim();
    if (!body) return;
    const clipped =
      body.length > MAX_CHAT_TERMINAL_CHARS
        ? `…(truncated)\n${body.slice(-MAX_CHAT_TERMINAL_CHARS)}`
        : body;
    const cwdLabel = stripVerbatimPrefix(termCwd || repoRoot || 'maos-workspace');
    const exitLabel = termCancelled
      ? 'cancelled'
      : termExitCode !== null
        ? `exit ${termExitCode}`
        : 'running';
    const snippet = `Terminal output (${cwdLabel} · ${exitLabel}):\n\`\`\`text\n${clipped}\n\`\`\``;
    setDraft((prev) => (prev.trim() ? `${prev.trimEnd()}\n\n${snippet}\n` : `${snippet}\n`));
    window.setTimeout(() => textareaRef.current?.focus(), 0);
  }, [repoRoot, termCancelled, termCwd, termEntries, termExitCode]);

  const runWorkspaceSearch = useCallback(
    async (queryText = searchQuery, caseFlag = searchCaseSensitive) => {
      const q = queryText.trim();
      if (!q) {
        setSearchMatches([]);
        setSearchTruncated(false);
        setSearchError(null);
        return;
      }
      setSearchBusy(true);
      setSearchError(null);
      try {
        const sid = await ensureSession();
        const res = await searchCodeFiles(sid, q, caseFlag);
        setSearchMatches(res.matches);
        setSearchTruncated(res.truncated);
      } catch (err) {
        setSearchMatches([]);
        setSearchError(err instanceof Error ? err.message : 'Search failed.');
      } finally {
        setSearchBusy(false);
      }
    },
    [ensureSession, searchCaseSensitive, searchQuery],
  );

  const cancel = useCallback(() => {
    turnAbortRef.current?.abort();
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

  // Parsed compiler/test Problems from terminal & tool outputs
  const problems: CodeProblem[] = useMemo(() => {
    const combinedText = [
      ...termEntries.map((e) => e.text),
      ...tools.map((t) => t.summary ?? '').filter(Boolean),
    ].join('\n');
    return parseProblemsOutput(combinedText);
  }, [termEntries, tools]);

  const handleSlashCommand = useCallback(
    async (cmd: ComposerSlashCommand, rest: string) => {
      if (cmd.id === 'new') {
        await newSession();
        return;
      }
      if (cmd.id === 'clear') {
        setDraft('');
        setAttachedChips([]);
        return;
      }
      if (cmd.id === 'run') {
        updateLayout((prev) => openBottomTab(prev, 'terminal'));
        if (rest.trim()) {
          await executeTerminalCommand(rest.trim());
        } else {
          window.setTimeout(() => termInputRef.current?.focus(), 0);
        }
        return;
      }
      if (cmd.id === 'test') {
        const prompt = rest.trim()
          ? `Run the tests: ${rest.trim()}`
          : 'Run the test suite and fix or report any failures.';
        await sendPrompt(prompt);
        return;
      }
      if (cmd.id === 'explain') {
        const target = editorStateRef.current.activePath;
        const base = target ? `Explain @${target}` : 'Explain this code';
        await sendPrompt(rest.trim() ? `${base}: ${rest.trim()}` : `${base}.`);
        return;
      }
      if (cmd.id === 'fix') {
        const probSummary =
          problems.length > 0
            ? `\nDiagnostics:\n${problems
                .slice(0, 8)
                .map((p) => `- ${p.file}:${p.line}:${p.col} ${p.code} ${p.message}`)
                .join('\n')}`
            : '';
        await sendPrompt(
          `${rest.trim() || 'Diagnose and fix the current build/test problems.'}${probSummary}`,
        );
      }
    },
    [executeTerminalCommand, newSession, problems, sendPrompt, updateLayout],
  );

  // Drag resizing for left, right, and bottom splitters
  useEffect(() => {
    if (!draggingSplit) return undefined;
    const onMove = (e: MouseEvent) => {
      if (draggingSplit === 'left') {
        const leftStart = 40; // activity rail
        updateLayout((prev) => resizeLeftPanel(prev, e.clientX - leftStart));
      } else if (draggingSplit === 'right') {
        const vw = window.innerWidth;
        updateLayout((prev) => resizeRightPanel(prev, vw - e.clientX));
      } else if (draggingSplit === 'bottom') {
        const centerEl = centerPaneRef.current;
        if (!centerEl) return;
        const rect = centerEl.getBoundingClientRect();
        if (rect.height <= 0) return;
        const nextPct = ((rect.bottom - e.clientY) / rect.height) * 100;
        updateLayout((prev) => resizeBottomPanel(prev, nextPct));
      }
    };
    const onUp = () => setDraggingSplit(null);
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };
  }, [draggingSplit, updateLayout]);

  // Quick open candidates
  const openPaths = useMemo(() => editorState.tabs.map((t) => t.path), [editorState.tabs]);
  const quickOpenCandidates = useMemo(
    () =>
      rankMentionCandidates(repoFiles, quickOpenQuery, {
        openPaths,
        activePath: editorState.activePath,
        limit: 30,
      }),
    [repoFiles, quickOpenQuery, openPaths, editorState.activePath],
  );

  useEffect(() => {
    setQuickOpenIdx(0);
  }, [quickOpenQuery, quickOpenVisible]);

  // Escape closes active responsive overlay/drawer cleanly.
  useEffect(() => {
    if (!sideOverlayOpen && !agentDrawerOpen) return undefined;
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setSideOverlayOpen(false);
        setAgentDrawerOpen(false);
      }
    };
    window.addEventListener('keydown', onEsc);
    return () => window.removeEventListener('keydown', onEsc);
  }, [sideOverlayOpen, agentDrawerOpen]);

  // All 10 global IDE keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const matched = matchCodeShortcut(e);
      if (!matched) return;

      switch (matched) {
        case 'quick-open': {
          e.preventDefault();
          setQuickOpenQuery('');
          setQuickOpenVisible(true);
          window.setTimeout(() => quickOpenInputRef.current?.focus(), 0);
          return;
        }
        case 'search-files': {
          e.preventDefault();
          updateLayout((prev) => ({ ...prev, activityTab: 'search' }));
          if (responsiveMode === 'side-overlay' || responsiveMode === 'agent-drawer') {
            setSideOverlayOpen(true);
            setAgentDrawerOpen(false);
          } else if (responsiveMode === 'single-pane') {
            setSinglePane('explorer');
          }
          window.setTimeout(() => searchInputRef.current?.focus(), 0);
          return;
        }
        case 'toggle-terminal': {
          e.preventDefault();
          updateLayout((prev) => toggleBottomPanel(prev, 'terminal'));
          window.setTimeout(() => termInputRef.current?.focus(), 0);
          return;
        }
        case 'focus-composer': {
          e.preventDefault();
          if (responsiveMode === 'agent-drawer') {
            setAgentDrawerOpen(true);
            setSideOverlayOpen(false);
          } else if (responsiveMode === 'single-pane') {
            setSinglePane('agent');
          }
          window.setTimeout(() => textareaRef.current?.focus(), 0);
          return;
        }
        case 'new-session': {
          e.preventDefault();
          void newSession();
          return;
        }
        case 'save-file': {
          const ap = editorStateRef.current.activePath;
          if (ap) {
            e.preventDefault();
            void handleSaveEditorTab(ap);
          }
          return;
        }
        case 'close-tab': {
          const ap = editorStateRef.current.activePath;
          if (ap) {
            e.preventDefault();
            setEditorState((prev) => closeEditorTab(prev, ap));
          }
          return;
        }
        case 'toggle-sidebar': {
          e.preventDefault();
          if (responsiveMode === 'side-overlay' || responsiveMode === 'agent-drawer') {
            setSideOverlayOpen((v) => {
              const next = !v;
              if (next) {
                setAgentDrawerOpen(false);
                updateLayout((prev) =>
                  prev.activityTab ? prev : { ...prev, activityTab: 'explorer' },
                );
              }
              return next;
            });
          } else if (responsiveMode === 'single-pane') {
            setSinglePane((p) => (p === 'explorer' ? 'editor' : 'explorer'));
          } else {
            updateLayout((prev) => toggleLeftSidebar(prev, 'explorer'));
          }
          return;
        }
        case 'toggle-bottom': {
          e.preventDefault();
          updateLayout((prev) => toggleBottomPanel(prev));
          return;
        }
        case 'approve-change': {
          if (approval && !decidingRef.current) {
            e.preventDefault();
            decide(true);
          }
          return;
        }
        default:
          return;
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [approval, decide, handleSaveEditorTab, newSession, responsiveMode, updateLayout]);

  const disabled = configChecked && (config?.enabled !== true || adminDenied);
  const canUseTerminal = Boolean(configChecked && config?.enabled === true && !adminDenied);
  const displayRepoRoot = stripVerbatimPrefix(repoRoot);
  const displayTermCwd = stripVerbatimPrefix(termCwd || repoRoot || 'maos-workspace');
  const hasRoot = displayRepoRoot.length > 0;
  const isDefaultWorkspace =
    !config?.repo_root ||
    stripVerbatimPrefix(config.repo_root).toLowerCase() === displayRepoRoot.toLowerCase();
  const hasTerminalOutput = termEntries.length > 0;
  const canRevealInExplorer =
    typeof window !== 'undefined' &&
    typeof (window as unknown as { __TAURI__?: { core?: { invoke?: unknown } } }).__TAURI__?.core
      ?.invoke === 'function';

  const explorerTree = useMemo(
    () => buildExplorerTree(repoFiles, drawerFilter),
    [repoFiles, drawerFilter],
  );
  const visibleExplorerRows = useMemo(
    () => flattenVisibleExplorerTree(explorerTree, collapsedFolders, Boolean(drawerFilter.trim())),
    [explorerTree, collapsedFolders, drawerFilter],
  );
  const toggleExplorerFolder = useCallback((folderPath: string) => {
    setCollapsedFolders((prev) => {
      const next = new Set(prev);
      if (next.has(folderPath)) next.delete(folderPath);
      else next.add(folderPath);
      return next;
    });
  }, []);

  const currentTools = useMemo(
    () => (currentTurnId ? tools.filter((t) => !t.turnId || t.turnId === currentTurnId) : tools),
    [currentTurnId, tools],
  );
  const groupedToolSteps = useMemo(() => summarizeToolSteps(currentTools), [currentTools]);

  const currentEdits = useMemo(
    () => (currentTurnId ? edits.filter((e) => !e.turnId || e.turnId === currentTurnId) : edits),
    [currentTurnId, edits],
  );

  const approvalDiff = useMemo(
    () => (approval ? extractApprovalDiff(approval.preview) : null),
    [approval],
  );

  const previewRows = useMemo(
    () => (approval ? previewSegments(approval.preview) : []),
    [approval],
  );

  const errorCount = useMemo(
    () => problems.filter((p) => p.severity === 'error').length,
    [problems],
  );
  const warningCount = useMemo(
    () => problems.filter((p) => p.severity === 'warning').length,
    [problems],
  );

  const estimatedUsedTokens = useMemo(() => {
    const chars = msgs.reduce((sum, m) => sum + m.text.length, 0) + draft.length;
    const est = Math.round(chars / 4);
    const maxW = config?.context_window ?? 0;
    return maxW > 0 ? Math.min(maxW, est) : est;
  }, [config?.context_window, draft.length, msgs]);

  const guidingRecentFiles = useMemo(() => {
    if (recentFiles.length > 0) return recentFiles.slice(0, 5);
    return repoFiles.slice(0, 5);
  }, [recentFiles, repoFiles]);

  const activeSegments = useMemo(() => {
    if (editorState.activePath) {
      return normalizeCodePath(editorState.activePath).split('/').filter(Boolean);
    }
    const label = compactRepoLabel(displayRepoRoot);
    return label ? [label] : [];
  }, [displayRepoRoot, editorState.activePath]);

  const starterPrompts = useMemo(() => {
    const rootName = compactRepoLabel(displayRepoRoot) || 'this project';
    return [
      `Explain the architecture of ${rootName}`,
      'Run the tests and summarize any failures',
      'Find TODOs or incomplete handlers across the codebase',
    ];
  }, [displayRepoRoot]);

  const handleEditorAuxClick = useCallback((e: ReactMouseEvent<HTMLDivElement>) => {
    if (e.button !== 1) return;
    const target = e.target as HTMLElement | null;
    const tabBtn = target?.closest('[data-testid="code-editor-tab"]');
    const tabPath = tabBtn?.getAttribute('title');
    if (tabPath) {
      e.preventDefault();
      setEditorState((prev) => closeEditorTab(prev, tabPath));
    }
  }, []);

  const toggleRailTab = useCallback(
    (tab: 'explorer' | 'search' | 'history') => {
      if (responsiveMode === 'desktop') {
        updateLayout((prev) => toggleActivityTab(prev, tab));
      } else if (responsiveMode === 'side-overlay' || responsiveMode === 'agent-drawer') {
        if (sideOverlayOpen && (layout.activityTab ?? 'explorer') === tab) {
          setSideOverlayOpen(false);
        } else {
          updateLayout((prev) => ({ ...prev, activityTab: tab }));
          setSideOverlayOpen(true);
          setAgentDrawerOpen(false);
        }
      } else {
        updateLayout((prev) => ({ ...prev, activityTab: tab }));
        setSinglePane('explorer');
      }
    },
    [layout.activityTab, responsiveMode, sideOverlayOpen, updateLayout],
  );

  const effectiveSideTab = layout.activityTab ?? 'explorer';
  const sideExpanded =
    responsiveMode === 'desktop'
      ? layout.activityTab !== null
      : responsiveMode === 'single-pane'
        ? singlePane === 'explorer'
        : sideOverlayOpen;
  const centerVisible = responsiveMode !== 'single-pane' || singlePane === 'editor';
  const agentVisible =
    responsiveMode === 'desktop' || responsiveMode === 'side-overlay'
      ? true
      : responsiveMode === 'agent-drawer'
        ? agentDrawerOpen
        : singlePane === 'agent';
  const scrimVisible =
    (responsiveMode === 'side-overlay' && sideOverlayOpen) ||
    (responsiveMode === 'agent-drawer' && (sideOverlayOpen || agentDrawerOpen));

  const bottomPanelBlock =
    layout.bottomOpen && canUseTerminal ? (
      <>
        {!layout.bottomMaximized && responsiveMode !== 'single-pane' && (
          <div
            className={`code-splitter-h${draggingSplit === 'bottom' ? ' is-dragging' : ''}`}
            role="separator"
            aria-orientation="horizontal"
            aria-label="Resize bottom panel (double-click to reset)"
            data-testid="code-splitter-bottom"
            onMouseDown={() => setDraggingSplit('bottom')}
            onDoubleClick={() => updateLayout(resetBottomHeight)}
          />
        )}
        <section
          id="code-bottom-panel"
          className={`code-bottom-panel${layout.bottomMaximized ? ' is-maximized' : ''}${
            responsiveMode === 'single-pane' ? ' is-single-pane-bottom' : ''
          }`}
          style={
            layout.bottomMaximized || responsiveMode === 'single-pane'
              ? undefined
              : { height: `${layout.bottomHeightPct}%` }
          }
          aria-label="Bottom workspace panel"
          data-testid="code-bottom-panel"
        >
          <div className="code-bottom-tabs">
            <div className="code-bottom-tab-list" role="tablist" aria-label="Bottom views">
              <button
                type="button"
                role="tab"
                aria-selected={layout.bottomTab === 'terminal'}
                className={`code-bottom-tab${
                  layout.bottomTab === 'terminal' ? ' is-active' : ''
                }`}
                data-testid="code-bottom-tab-terminal"
                onClick={() => updateLayout((prev) => openBottomTab(prev, 'terminal'))}
              >
                Terminal
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={layout.bottomTab === 'output'}
                className={`code-bottom-tab${layout.bottomTab === 'output' ? ' is-active' : ''}`}
                data-testid="code-bottom-tab-output"
                onClick={() => updateLayout((prev) => openBottomTab(prev, 'output'))}
              >
                Output
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={layout.bottomTab === 'problems'}
                className={`code-bottom-tab${
                  layout.bottomTab === 'problems' ? ' is-active' : ''
                }`}
                data-testid="code-bottom-tab-problems"
                onClick={() => updateLayout((prev) => openBottomTab(prev, 'problems'))}
              >
                Problems
                {problems.length > 0 && (
                  <span className={`code-bottom-count${errorCount > 0 ? ' has-errors' : ''}`}>
                    {problems.length}
                  </span>
                )}
              </button>
            </div>

            <div className="code-terminal-actions">
              {responsiveMode !== 'single-pane' && (
                <button
                  type="button"
                  className="code-btn"
                  aria-label={layout.bottomMaximized ? 'Restore panel size' : 'Maximize panel'}
                  title={layout.bottomMaximized ? 'Restore panel' : 'Maximize panel'}
                  onClick={() => updateLayout(toggleBottomMaximized)}
                >
                  {layout.bottomMaximized ? 'Restore' : 'Maximize'}
                </button>
              )}
              <button
                type="button"
                className="code-icon-btn"
                aria-label="Hide bottom panel (Ctrl+J)"
                title="Hide bottom panel (Ctrl+J)"
                onClick={() => updateLayout((prev) => toggleBottomPanel(prev))}
              >
                <CloseIcon size={13} />
              </button>
            </div>
          </div>

          {layout.bottomTab === 'terminal' && (
            <div
              className="code-terminal-panel"
              data-testid="code-terminal-panel"
              onKeyDown={(e) => {
                if (!termBusy || !(e.ctrlKey || e.metaKey) || e.key.toLowerCase() !== 'c') {
                  return;
                }
                const insideOutput =
                  termScrollRef.current !== null &&
                  e.target instanceof Node &&
                  termScrollRef.current.contains(e.target);
                const selected = insideOutput ? (window.getSelection()?.toString() ?? '') : '';
                if (!selected) {
                  e.preventDefault();
                  e.stopPropagation();
                  void cancelTerminalCommand();
                }
              }}
            >
              <div className="code-terminal-head">
                <span className="code-terminal-cwd" data-testid="code-terminal-cwd" title={displayTermCwd}>
                  {displayTermCwd}
                </span>
                {(termBusy || termExitCode !== null || termCancelled) && (
                  <span
                    className={`code-terminal-badge${
                      termBusy
                        ? ' is-running'
                        : termCancelled
                          ? ' is-cancelled'
                          : termExitCode === 0
                            ? ' is-ok'
                            : ' is-fail'
                    }`}
                    data-testid="code-terminal-exit-badge"
                  >
                    {termBusy
                      ? 'Running…'
                      : termCancelled
                        ? `Cancelled${termExitCode !== null ? ` (${termExitCode})` : ''}`
                        : `Exit ${termExitCode}`}
                  </span>
                )}
                <div className="code-terminal-actions">
                  <button
                    type="button"
                    className="code-btn"
                    data-testid="code-terminal-send-to-chat-btn"
                    disabled={!hasTerminalOutput}
                    onClick={sendTerminalOutputToChat}
                  >
                    Send to agent
                  </button>
                  <button
                    type="button"
                    className="code-btn"
                    data-testid="code-terminal-clear-btn"
                    disabled={!hasTerminalOutput && !termError}
                    onClick={() => {
                      setTermEntries([]);
                      setTermExitCode(null);
                      setTermCancelled(false);
                      setTermError(null);
                    }}
                  >
                    Clear
                  </button>
                </div>
              </div>

              <div
                ref={termScrollRef}
                className="code-terminal-output"
                role="log"
                aria-live="polite"
                tabIndex={0}
                data-testid="code-terminal-output"
              >
                {termEntries.length === 0 ? (
                  <div className="code-terminal-empty">
                    Run a command in {compactRepoLabel(displayTermCwd) || 'workspace'}…
                  </div>
                ) : (
                  termEntries.map((entry) => (
                    <pre key={entry.id} className={`code-terminal-line is-${entry.kind}`}>
                      {entry.text}
                    </pre>
                  ))
                )}
              </div>

              {termError && (
                <div className="code-terminal-err" role="alert" data-testid="code-terminal-error">
                  <AlertCircleIcon size={14} />
                  <span>{termError}</span>
                </div>
              )}

              <div className="code-terminal-input-row">
                <span className="code-terminal-prompt" aria-hidden="true">
                  $
                </span>
                <input
                  ref={termInputRef}
                  type="text"
                  className="code-terminal-input"
                  data-testid="code-terminal-input"
                  aria-label="Terminal command"
                  placeholder="Enter command… (↑/↓ history, Ctrl+C to stop)"
                  value={termCommand}
                  readOnly={termBusy}
                  onChange={(e) => {
                    setTermCommand(e.target.value);
                    if (termHistoryIdxRef.current === -1) {
                      termDraftBeforeHistoryRef.current = e.target.value;
                    }
                  }}
                  onKeyDown={(e) => {
                    if (termBusy) {
                      if (e.key === 'Enter' || e.key === 'ArrowUp' || e.key === 'ArrowDown') {
                        e.preventDefault();
                      }
                      return;
                    }
                    if (e.key === 'Enter') {
                      e.preventDefault();
                      void executeTerminalCommand(termCommand);
                      return;
                    }
                    if (e.key === 'ArrowUp' && termHistory.length > 0) {
                      e.preventDefault();
                      if (termHistoryIdxRef.current === -1) {
                        termDraftBeforeHistoryRef.current = termCommand;
                      }
                      const nextIdx = Math.min(termHistoryIdxRef.current + 1, termHistory.length - 1);
                      termHistoryIdxRef.current = nextIdx;
                      setTermCommand(termHistory[nextIdx]);
                      return;
                    }
                    if (e.key === 'ArrowDown' && termHistoryIdxRef.current >= 0) {
                      e.preventDefault();
                      const nextIdx = termHistoryIdxRef.current - 1;
                      termHistoryIdxRef.current = nextIdx;
                      setTermCommand(
                        nextIdx === -1 ? termDraftBeforeHistoryRef.current : termHistory[nextIdx],
                      );
                    }
                  }}
                />
              </div>
            </div>
          )}

          {layout.bottomTab === 'output' && (
            <div className="code-terminal-output" data-testid="code-output-log">
              {outputEntries.length === 0 ? (
                <div className="code-terminal-empty">No session output yet.</div>
              ) : (
                outputEntries.map((entry) => (
                  <pre
                    key={entry.id}
                    className={`code-terminal-line${
                      entry.level === 'error'
                        ? ' is-stderr'
                        : entry.level === 'warn'
                          ? ' is-meta'
                          : ''
                    }`}
                  >
                    {entry.text}
                  </pre>
                ))
              )}
            </div>
          )}

          {layout.bottomTab === 'problems' && (
            <div className="code-problems-list" data-testid="code-problems-list">
              {problems.length === 0 ? (
                <div className="code-terminal-empty">
                  No compiler or test problems detected in terminal output.
                </div>
              ) : (
                problems.map((prob) => (
                  <button
                    key={prob.id}
                    type="button"
                    className="code-problem-row"
                    onClick={() => void openFileInEditor(prob.file, { line: prob.line })}
                    title={`Open ${prob.file}:${prob.line}:${prob.col}`}
                  >
                    <span className={`code-problem-sev is-${prob.severity}`}>
                      {prob.code || prob.severity}
                    </span>
                    <span className="code-problem-msg">{prob.message}</span>
                    <span className="code-problem-loc">
                      {prob.file}:{prob.line}:{prob.col}
                    </span>
                  </button>
                ))
              )}
            </div>
          )}
        </section>
      </>
    ) : null;

  return (
    <div className="code-view" data-testid="code-view" data-responsive={responsiveMode}>
      {/* 32px Single-Row Header */}
      <header className="code-header">
        <div className="code-header-left">
          <div ref={switcherRef} className="code-switcher-wrap">
            <button
              type="button"
              className="code-switcher-btn"
              data-testid="code-workspace-switcher-btn"
              aria-expanded={switcherOpen}
              aria-haspopup="menu"
              disabled={disabled}
              title={displayRepoRoot || 'Select workspace folder'}
              onClick={() => setSwitcherOpen((v) => !v)}
            >
              <SidebarIcon size={13} />
              <span className="code-switcher-label">
                {compactRepoLabel(displayRepoRoot) || (configChecked ? 'Select folder' : 'Loading…')}
              </span>
              <ChevronDownIcon size={12} />
            </button>

            {switcherOpen && !disabled && (
              <div className="code-switcher-menu" role="menu" aria-label="Workspace actions">
                <button
                  type="button"
                  role="menuitem"
                  className="code-switcher-item"
                  data-testid="code-open-folder-btn"
                  disabled={busy || termBusy || switchingWorkspace}
                  onClick={() => void handleOpenFolderClick()}
                >
                  <span>Open folder…</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="code-switcher-item"
                  data-testid="code-pick-file-btn"
                  disabled={busy || termBusy || switchingWorkspace}
                  onClick={() => void handlePickFileClick()}
                >
                  <span>Open file…</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="code-switcher-item"
                  data-testid="code-workspace-bar-btn"
                  onClick={() => {
                    setSwitcherOpen(false);
                    setWorkspaceBarOpen((v) => !v);
                  }}
                >
                  <span>Enter path manually…</span>
                </button>
                <div className="code-switcher-sep" />
                {recentFolders.length > 0 && (
                  <>
                    {recentFolders.slice(0, 8).map((folder) => (
                      <button
                        key={folder}
                        type="button"
                        role="menuitem"
                        className="code-switcher-item"
                        data-testid="code-recent-folder-chip"
                        title={folder}
                        disabled={busy || termBusy || switchingWorkspace}
                        onClick={() => {
                          setSwitcherOpen(false);
                          void openWorkspace(folder, { rememberRecent: true, closeBar: true });
                        }}
                      >
                        <span>Recent: {compactRepoLabel(folder)}</span>
                      </button>
                    ))}
                    <div className="code-switcher-sep" />
                  </>
                )}
                <button
                  type="button"
                  role="menuitem"
                  className="code-switcher-item"
                  disabled={!canRevealInExplorer || !displayRepoRoot}
                  title={
                    canRevealInExplorer
                      ? `Reveal ${displayRepoRoot}`
                      : 'Reveal in Explorer is available in the desktop app'
                  }
                  onClick={() => {
                    setSwitcherOpen(false);
                    void desktopRevealPath(displayRepoRoot, displayRepoRoot);
                  }}
                >
                  <span>Reveal in Explorer</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="code-switcher-item"
                  disabled={!displayRepoRoot}
                  onClick={() => {
                    setSwitcherOpen(false);
                    if (displayRepoRoot && navigator.clipboard?.writeText) {
                      void navigator.clipboard.writeText(displayRepoRoot);
                      setStatusNote('Copied workspace path.');
                    }
                  }}
                >
                  <span>Copy path</span>
                </button>
              </div>
            )}
          </div>

          <nav className="code-breadcrumbs" aria-label="Breadcrumb" data-testid="code-breadcrumbs">
            {activeSegments.map((seg, idx) => (
              <span key={`${seg}-${idx}`} style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                <span className="code-breadcrumb-sep" aria-hidden="true">
                  ›
                </span>
                <span
                  className={`code-breadcrumb-seg${
                    idx === activeSegments.length - 1 ? ' is-leaf' : ''
                  }`}
                >
                  {seg}
                </span>
              </span>
            ))}
            {activeLineHint && editorState.activePath && (
              <span className="code-breadcrumb-seg">:{activeLineHint}</span>
            )}
          </nav>
        </div>

        <div className="code-header-right">
          {!disabled && (
            <button
              type="button"
              className="code-quick-open-pill"
              data-testid="code-quick-open-btn"
              title="Go to file (Ctrl+P)"
              aria-label="Go to file (Ctrl+P)"
              onClick={() => {
                setQuickOpenQuery('');
                setQuickOpenVisible(true);
                window.setTimeout(() => quickOpenInputRef.current?.focus(), 0);
              }}
            >
              <span className="code-kbd">Ctrl+P</span>
              <span>Go to file</span>
            </button>
          )}
          {responsiveMode === 'agent-drawer' && !disabled && (
            <button
              type="button"
              className={`code-btn code-agent-drawer-btn${agentDrawerOpen ? ' is-active' : ''}`}
              data-testid="code-agent-drawer-btn"
              aria-expanded={agentDrawerOpen}
              title="Toggle Agent drawer (Ctrl+L)"
              onClick={() => {
                setAgentDrawerOpen((v) => !v);
                setSideOverlayOpen(false);
              }}
            >
              Agent
            </button>
          )}
          <span
            className={`code-meta-badge${busy ? ' is-accent' : ''}`}
            data-testid="code-header-model-badge"
          >
            {modelDisplayText}
          </span>
          {config?.context_window ? (
            <span className="code-meta-badge">
              {Math.round(config.context_window / 1000)}k ctx
            </span>
          ) : null}
          <button
            type="button"
            className="code-icon-btn"
            data-testid="code-help-btn"
            aria-label="Keyboard shortcuts help"
            title="Keyboard shortcuts (?)"
            onClick={() => setShortcutsOpen(true)}
          >
            <HelpIcon size={14} />
          </button>
        </div>
      </header>

      {responsiveMode === 'single-pane' && !disabled && (
        <div
          className="code-single-pane-tabs"
          role="tablist"
          aria-label="Workspace pane switcher"
          data-testid="code-single-pane-tabs"
        >
          <button
            type="button"
            role="tab"
            aria-selected={singlePane === 'explorer'}
            className={`code-bottom-tab${singlePane === 'explorer' ? ' is-active' : ''}`}
            data-testid="code-pane-tab-explorer"
            onClick={() => setSinglePane('explorer')}
          >
            Explorer
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={singlePane === 'editor'}
            className={`code-bottom-tab${singlePane === 'editor' ? ' is-active' : ''}`}
            data-testid="code-pane-tab-editor"
            onClick={() => setSinglePane('editor')}
          >
            Editor
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={singlePane === 'agent'}
            className={`code-bottom-tab${singlePane === 'agent' ? ' is-active' : ''}`}
            data-testid="code-pane-tab-agent"
            onClick={() => setSinglePane('agent')}
          >
            Agent
          </button>
        </div>
      )}

      {/* Optional manual path bar (browser fallback & direct entry) */}
      {workspaceBarOpen && !disabled && (
        <div className="code-workspace-bar" data-testid="code-workspace-bar">
          <form
            className="code-workspace-form"
            onSubmit={(e) => {
              e.preventDefault();
              void openWorkspace(workspacePathInput.trim() || undefined, {
                rememberRecent: Boolean(workspacePathInput.trim()),
                closeBar: true,
              });
            }}
          >
            <input
              ref={workspaceInputRef}
              type="text"
              className="code-workspace-input"
              data-testid="code-workspace-path-input"
              aria-label={
                workspaceMode === 'file' ? 'File path to open and pin' : 'Workspace folder or file path'
              }
              placeholder={
                workspaceMode === 'file'
                  ? 'Enter file path to open and pin (e.g. C:\\projects\\app\\src\\main.rs)…'
                  : 'Enter folder path (leave empty for maos-workspace)…'
              }
              value={workspacePathInput}
              disabled={switchingWorkspace}
              onChange={(e) => setWorkspacePathInput(e.target.value)}
            />
            <button
              type="submit"
              className="code-btn code-btn-primary"
              data-testid="code-workspace-open-btn"
              disabled={switchingWorkspace || busy || termBusy}
            >
              {switchingWorkspace ? 'Opening…' : 'Open'}
            </button>
            {!isDefaultWorkspace && (
              <button
                type="button"
                className="code-btn"
                data-testid="code-workspace-default-btn"
                disabled={switchingWorkspace || busy || termBusy}
                onClick={() =>
                  void openWorkspace(undefined, { rememberRecent: false, closeBar: true })
                }
              >
                Use maos-workspace
              </button>
            )}
            <button
              type="button"
              className="code-icon-btn"
              aria-label="Close workspace path bar"
              title="Close"
              onClick={() => setWorkspaceBarOpen(false)}
            >
              <CloseIcon size={14} />
            </button>
          </form>
        </div>
      )}

      {workspaceError && (
        <div className="code-workspace-error" role="alert" data-testid="code-workspace-error">
          <AlertCircleIcon size={15} />
          <span className="code-workspace-error-text">{workspaceError}</span>
          <button
            type="button"
            className="code-icon-btn"
            aria-label="Dismiss workspace error"
            title="Dismiss"
            onClick={() => setWorkspaceError(null)}
          >
            <CloseIcon size={14} />
          </button>
        </div>
      )}

      {disabled ? (
        <div className="code-disabled-note" data-testid="code-disabled-note">
          {configError ?? 'The code workspace is not enabled on this computer.'}
        </div>
      ) : (
        <>
          <div className="code-ide-body">
            {scrimVisible && (
              <div
                className="code-drawer-scrim"
                data-testid="code-drawer-scrim"
                onClick={() => {
                  setSideOverlayOpen(false);
                  setAgentDrawerOpen(false);
                }}
              />
            )}

            {/* Activity Rail (E / S / H) */}
            {(responsiveMode !== 'single-pane' || singlePane === 'explorer') && (
              <aside className="code-activity-rail" aria-label="Workspace activity" data-testid="code-activity-rail">
                <button
                  type="button"
                  className={`code-rail-btn${
                    sideExpanded && effectiveSideTab === 'explorer' ? ' is-active' : ''
                  }`}
                  data-testid="code-rail-explorer"
                  aria-label="Explorer"
                  aria-pressed={sideExpanded && effectiveSideTab === 'explorer'}
                  title="Explorer (Ctrl+B)"
                  onClick={() => toggleRailTab('explorer')}
                >
                  <EvidenceIcon size={15} />
                </button>
                <button
                  type="button"
                  className={`code-rail-btn${
                    sideExpanded && effectiveSideTab === 'search' ? ' is-active' : ''
                  }`}
                  data-testid="code-rail-search"
                  aria-label="Search in files"
                  aria-pressed={sideExpanded && effectiveSideTab === 'search'}
                  title="Search in files (Ctrl+Shift+F)"
                  onClick={() => {
                    toggleRailTab('search');
                    window.setTimeout(() => searchInputRef.current?.focus(), 0);
                  }}
                >
                  <SearchIcon size={15} />
                </button>
                <button
                  type="button"
                  className={`code-rail-btn${
                    sideExpanded && effectiveSideTab === 'history' ? ' is-active' : ''
                  }`}
                  data-testid="code-rail-history"
                  aria-label="Session history"
                  aria-pressed={sideExpanded && effectiveSideTab === 'history'}
                  title="Session history"
                  onClick={() => toggleRailTab('history')}
                >
                  <ClockIcon size={15} />
                </button>
              </aside>
            )}

            {/* Collapsible Side Panel (docked on desktop, overlay <=1280, full pane on <=760 when active) */}
            <aside
              id="code-side-panel"
              className={`code-side-panel${!sideExpanded ? ' is-collapsed' : ''}${
                responsiveMode === 'side-overlay' || responsiveMode === 'agent-drawer'
                  ? ' is-overlay'
                  : ''
              }`}
              style={
                responsiveMode === 'single-pane'
                  ? undefined
                  : { width: sideExpanded ? layout.leftWidth : 0 }
              }
              aria-label="Workspace side panel"
              data-testid="code-side-panel"
            >
              {effectiveSideTab === 'explorer' && (
                <>
                  <div className="code-panel-head">
                    <span className="code-panel-title">Explorer</span>
                    <div className="code-files-head-actions">
                      <span className="code-meta-badge">{repoFiles.length}</span>
                      <button
                        type="button"
                        className="code-icon-btn"
                        aria-label="Refresh workspace files"
                        title="Refresh files"
                        disabled={filesLoading}
                        onClick={() => {
                          if (sessionRef.current) {
                            void refreshFilesForSession(sessionRef.current);
                          } else {
                            void ensureSession().then((sid) => refreshFilesForSession(sid));
                          }
                        }}
                      >
                        <RefreshIcon size={13} />
                      </button>
                    </div>
                  </div>
                  <div className="code-files-search-wrap">
                    <input
                      type="text"
                      className="code-files-search"
                      data-testid="code-files-filter"
                      aria-label="Filter files"
                      placeholder="Filter files…"
                      value={drawerFilter}
                      onChange={(e) => setDrawerFilter(e.target.value)}
                    />
                  </div>
                  <div className="code-tree-list" data-testid="code-explorer-tree">
                    {!hasRoot ? (
                      <div className="code-file-empty">Pick a folder to inspect files.</div>
                    ) : filesLoading ? (
                      <div className="code-file-empty">Loading files…</div>
                    ) : visibleExplorerRows.length === 0 ? (
                      <div className="code-file-empty">No files found</div>
                    ) : (
                      visibleExplorerRows.map(({ node, expanded }) => {
                        if (node.kind === 'folder') {
                          return (
                            <button
                              key={`dir:${node.path}`}
                              type="button"
                              className="code-tree-folder-row"
                              data-testid="code-explorer-folder"
                              data-folder-path={node.path}
                              aria-expanded={expanded}
                              title={node.path}
                              style={{ paddingLeft: `${8 + node.depth * 12}px` }}
                              onClick={() => toggleExplorerFolder(node.path)}
                            >
                              <span className="code-tree-chevron" aria-hidden="true">
                                {expanded ? '▾' : '▸'}
                              </span>
                              <span className="code-tree-row-name">{node.name}</span>
                            </button>
                          );
                        }
                        const file = node.path;
                        const isPinned = pinnedFile === file;
                        const isActive = editorState.activePath === file;
                        return (
                          <div
                            key={`file:${file}`}
                            className={`code-tree-row${isActive ? ' is-active' : ''}${
                              isPinned ? ' is-pinned' : ''
                            }`}
                            style={{ paddingLeft: `${20 + node.depth * 12}px` }}
                          >
                            <button
                              type="button"
                              className="code-drawer-file-btn"
                              data-testid="code-drawer-file-open"
                              data-path={file}
                              title={`Open ${file}`}
                              onClick={() => void openFileInEditor(file)}
                            >
                              {node.name}
                            </button>
                            <button
                              type="button"
                              className="code-drawer-pin-btn"
                              data-testid="code-file-at-btn"
                              aria-label={`Attach ${file} to composer`}
                              title={`Attach @${file}`}
                              onClick={() => {
                                const norm = normalizeCodePath(file);
                                setAttachedChips((prev) =>
                                  prev.includes(norm) ? prev : [...prev, norm],
                                );
                                textareaRef.current?.focus();
                              }}
                            >
                              @
                            </button>
                            <button
                              type="button"
                              className={`code-drawer-pin-btn${isPinned ? ' is-active' : ''}`}
                              data-testid="code-file-pin-btn"
                              aria-label={isPinned ? `Unpin ${file}` : `Pin ${file}`}
                              title={isPinned ? 'Unpin focus file' : 'Pin as focus file'}
                              onClick={() => handlePinRepoFile(file)}
                            >
                              {isPinned ? 'Pinned' : 'Pin'}
                            </button>
                          </div>
                        );
                      })
                    )}
                  </div>
                </>
              )}

              {effectiveSideTab === 'search' && (
                <>
                  <div className="code-panel-head">
                    <span className="code-panel-title">Search</span>
                    <button
                      type="button"
                      className={`code-drawer-pin-btn${searchCaseSensitive ? ' is-active' : ''}`}
                      data-testid="code-search-case-btn"
                      aria-pressed={searchCaseSensitive}
                      aria-label="Toggle case sensitivity"
                      title="Match case"
                      onClick={() => {
                        const next = !searchCaseSensitive;
                        setSearchCaseSensitive(next);
                        if (searchQuery.trim()) void runWorkspaceSearch(searchQuery, next);
                      }}
                    >
                      Aa
                    </button>
                  </div>
                  <div className="code-files-search-wrap">
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        void runWorkspaceSearch();
                      }}
                    >
                      <input
                        ref={searchInputRef}
                        type="text"
                        className="code-files-search"
                        data-testid="code-search-input"
                        aria-label="Search in files"
                        placeholder="Search literal text… (Enter)"
                        value={searchQuery}
                        onChange={(e) => setSearchQuery(e.target.value)}
                      />
                    </form>
                  </div>
                  <div className="code-tree-list" data-testid="code-search-results">
                    {searchBusy ? (
                      <div className="code-file-empty">Searching…</div>
                    ) : searchError ? (
                      <div className="code-file-empty">{searchError}</div>
                    ) : searchMatches.length === 0 ? (
                      <div className="code-file-empty">
                        {searchQuery.trim() ? 'No matches found' : 'Type query and press Enter'}
                      </div>
                    ) : (
                      <>
                        {searchTruncated && (
                          <div className="code-file-empty">Showing truncated results</div>
                        )}
                        {searchMatches.map((m, idx) => (
                          <button
                            key={`${m.path}:${m.line}:${m.column}:${idx}`}
                            type="button"
                            className="code-history-row"
                            onClick={() => void openFileInEditor(m.path, { line: m.line })}
                            title={`${m.path}:${m.line}:${m.column}`}
                          >
                            <span className="code-history-title">
                              {fileBaseName(m.path)}:{m.line}
                            </span>
                            <span className="code-history-meta">{m.text.trim() || m.path}</span>
                          </button>
                        ))}
                      </>
                    )}
                  </div>
                </>
              )}

              {effectiveSideTab === 'history' && (
                <>
                  <div className="code-panel-head">
                    <span className="code-panel-title">History</span>
                    <button
                      type="button"
                      className="code-icon-btn"
                      data-testid="code-new-session-btn"
                      aria-label="New session"
                      title="New session (Ctrl+N)"
                      disabled={busy || termBusy || switchingWorkspace}
                      onClick={() => void newSession()}
                    >
                      <PlusIcon size={14} />
                    </button>
                  </div>
                  <div className="code-tree-list" data-testid="code-history-list">
                    {sessions.length === 0 ? (
                      <div className="code-file-empty">No previous sessions</div>
                    ) : (
                      sessions.map((s) => {
                        const isCur = s.session_id === sessionId;
                        return (
                          <button
                            key={s.session_id}
                            type="button"
                            className={`code-history-row${isCur ? ' is-active' : ''}`}
                            disabled={busy || termBusy || switchingWorkspace}
                            onClick={() => switchSession(s.session_id)}
                            title={s.repo_root ? stripVerbatimPrefix(s.repo_root) : s.session_id}
                          >
                            <span className="code-history-title">
                              {s.repo_root ? compactRepoLabel(s.repo_root) : s.session_id.slice(0, 8)}
                            </span>
                            <span className="code-history-meta">
                              {s.session_id.slice(0, 8)} · {formatRelativeTime(s.created_at)} ·{' '}
                              {isCur ? (busy ? 'running' : 'active') : s.active ? 'open' : 'saved'}
                            </span>
                          </button>
                        );
                      })
                    )}
                  </div>
                </>
              )}
            </aside>

            {responsiveMode === 'desktop' && layout.activityTab !== null && (
              <div
                className={`code-splitter-v${draggingSplit === 'left' ? ' is-dragging' : ''}`}
                role="separator"
                aria-orientation="vertical"
                aria-label="Resize side panel (double-click to reset)"
                data-testid="code-splitter-left"
                onMouseDown={() => setDraggingSplit('left')}
                onDoubleClick={() => updateLayout(resetLeftWidth)}
              />
            )}

            {/* Center Workspace: Editor + Bottom Panel UNDER EDITOR ONLY (or full-width under active pane <= 760px) */}
            <main
              ref={centerPaneRef}
              className={`code-center-pane${centerVisible ? '' : ' is-hidden'}`}
            >
              {!hasRoot && configChecked ? (
                <div className="code-welcome-wrap" data-testid="code-welcome-card">
                  <div className="code-welcome-card">
                    <h2 className="code-welcome-title">Open a workspace</h2>
                    <p className="code-welcome-sub">
                      Choose a local folder to browse files, run commands, and collaborate with the
                      coding agent.
                    </p>
                    <button
                      type="button"
                      className="code-btn code-btn-primary"
                      onClick={() => void handleOpenFolderClick()}
                    >
                      Open folder…
                    </button>
                    {recentFolders.length > 0 && (
                      <div className="code-starter-prompts">
                        <div className="code-section-label">Recent folders</div>
                        {recentFolders.slice(0, 5).map((folder) => (
                          <button
                            key={folder}
                            type="button"
                            className="code-starter-btn"
                            title={folder}
                            onClick={() =>
                              void openWorkspace(folder, { rememberRecent: true, closeBar: true })
                            }
                          >
                            <span>{compactRepoLabel(folder)}</span>
                            <span className="code-history-meta">{folder}</span>
                          </button>
                        ))}
                      </div>
                    )}
                    <div className="code-welcome-shortcuts">
                      <div className="code-welcome-shortcut">
                        <span className="code-kbd">Ctrl+P</span>
                        <span>Go to file</span>
                      </div>
                      <div className="code-welcome-shortcut">
                        <span className="code-kbd">Ctrl+`</span>
                        <span>Terminal</span>
                      </div>
                      <div className="code-welcome-shortcut">
                        <span className="code-kbd">Ctrl+L</span>
                        <span>Focus agent</span>
                      </div>
                    </div>
                  </div>
                </div>
              ) : (
                <div
                  className={`code-center-editor-slot${
                    layout.bottomOpen && layout.bottomMaximized ? ' is-hidden' : ''
                  }`}
                  onAuxClick={handleEditorAuxClick}
                >
                  {editorState.tabs.length === 0 && !editorLoadingPath ? (
                    <div className="code-editor-empty" data-testid="code-editor-empty">
                      <div className="code-editor-empty-title">
                        Open a file from Explorer or press Ctrl+P
                      </div>
                      <div>
                        Ctrl+S saves changes · Ctrl+Shift+F searches across files · Ctrl+` toggles
                        terminal
                      </div>
                      {guidingRecentFiles.length > 0 && (
                        <div className="code-starter-prompts" style={{ width: '100%', maxWidth: 420 }}>
                          {guidingRecentFiles.map((filePath) => (
                            <button
                              key={filePath}
                              type="button"
                              className="code-starter-btn"
                              onClick={() => void openFileInEditor(filePath)}
                            >
                              <span>{fileBaseName(filePath)}</span>
                              <span className="code-history-meta">{filePath}</span>
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  ) : (
                    <Suspense
                      fallback={
                        <div className="code-editor-empty">Loading editor…</div>
                      }
                    >
                      <CodeEditor
                        tabs={editorState.tabs}
                        activePath={editorState.activePath}
                        loadingPath={editorLoadingPath}
                        onSelectTab={(path) => setEditorState((prev) => selectEditorTab(prev, path))}
                        onCloseTab={(path) => setEditorState((prev) => closeEditorTab(prev, path))}
                        onChangeContent={(path, content) =>
                          setEditorState((prev) => updateTabContent(prev, path, content))
                        }
                        onSaveTab={(path) => void handleSaveEditorTab(path)}
                        onReloadTab={(path) => void openFileInEditor(path, { forceReload: true })}
                        onKeepMineConflict={(path) =>
                          setEditorState((prev) => dismissModelConflictKeepMine(prev, path))
                        }
                        onDismissError={(path) =>
                          setEditorState((prev) => setTabError(prev, path, null))
                        }
                        onOpenFilesDrawer={() =>
                          updateLayout((prev) => ({ ...prev, activityTab: 'explorer' }))
                        }
                      />
                    </Suspense>
                  )}
                </div>
              )}

              {/* Bottom Panel UNDER EDITOR ONLY on >760px (hidden until first used) */}
              {responsiveMode !== 'single-pane' && bottomPanelBlock}
            </main>

            {/* Right Splitter */}
            {(responsiveMode === 'desktop' || responsiveMode === 'side-overlay') && (
              <div
                className={`code-splitter-v${draggingSplit === 'right' ? ' is-dragging' : ''}`}
                role="separator"
                aria-orientation="vertical"
                aria-label="Resize agent panel (double-click to reset)"
                data-testid="code-splitter-right"
                onMouseDown={() => setDraggingSplit('right')}
                onDoubleClick={() => updateLayout(resetRightWidth)}
              />
            )}

            {/* Right Full-Height Agent Panel (docked >1024, slide-over drawer <=1024, pane <=760) */}
            <aside
              className={`code-agent-panel${
                responsiveMode === 'agent-drawer' ? ' is-drawer' : ''
              }${agentVisible ? '' : ' is-hidden'}`}
              style={
                responsiveMode === 'desktop'
                  ? { width: layout.rightWidth }
                  : responsiveMode === 'side-overlay'
                    ? { width: Math.min(layout.rightWidth, 380) }
                    : undefined
              }
              aria-label="Coding agent"
              data-testid="code-agent-panel"
            >
              <div className="code-agent-head">
                <span className="code-panel-title">Agent</span>
                <div className="code-files-head-actions">
                  {busy && (
                    <span className="code-activity" role="status" data-testid="code-activity">
                      <span>{phase}</span>
                      <span className="tabular">{formatElapsed(elapsedSec)}</span>
                    </span>
                  )}
                  <button
                    type="button"
                    className="code-icon-btn"
                    aria-label="New agent session (Ctrl+N)"
                    title="New session (Ctrl+N)"
                    disabled={busy || termBusy || switchingWorkspace}
                    onClick={() => void newSession()}
                  >
                    <PlusIcon size={14} />
                  </button>
                  {responsiveMode === 'agent-drawer' && (
                    <button
                      type="button"
                      className="code-icon-btn"
                      aria-label="Close agent drawer (Esc)"
                      title="Close agent drawer (Esc)"
                      onClick={() => setAgentDrawerOpen(false)}
                    >
                      <CloseIcon size={13} />
                    </button>
                  )}
                </div>
              </div>

              <div
                ref={scrollRef}
                className="code-agent-timeline"
                onScroll={handleScroll}
                data-testid="code-agent-timeline"
              >
                {msgs.length === 0 && tools.length === 0 && !busy && (
                  <div className="code-agent-empty" data-testid="code-agent-empty">
                    <div className="code-empty-title">Ask the coding agent</div>
                    <div className="code-starter-prompts">
                      {starterPrompts.map((starter) => (
                        <button
                          key={starter}
                          type="button"
                          className="code-starter-btn"
                          onClick={() => {
                            setDraft(starter);
                            window.setTimeout(() => textareaRef.current?.focus(), 0);
                          }}
                        >
                          <span>{starter}</span>
                        </button>
                      ))}
                    </div>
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

                {/* Grouped Collapsible Tool Steps */}
                {groupedToolSteps.length > 0 && (
                  <div className="code-starter-prompts" data-testid="code-tool-timeline">
                    {groupedToolSteps.map((group) => {
                      const isExpanded = Boolean(expandedStepGroups[group.id]);
                      return (
                        <div key={group.id} className="code-step-group">
                          <button
                            type="button"
                            className="code-step-group-toggle"
                            aria-expanded={isExpanded}
                            onClick={() =>
                              setExpandedStepGroups((prev) => ({
                                ...prev,
                                [group.id]: !prev[group.id],
                              }))
                            }
                          >
                            {isExpanded ? (
                              <ChevronDownIcon size={13} />
                            ) : (
                              <ChevronRightIcon size={13} />
                            )}
                            {group.status === 'ok' ? (
                              <CheckIcon size={13} className="code-tool-ok" />
                            ) : group.status === 'fail' ? (
                              <CloseIcon size={13} className="code-tool-fail" />
                            ) : (
                              <ClockIcon size={13} className="code-tool-pending" />
                            )}
                            <span style={{ flex: 1, minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                              {group.label}
                            </span>
                            {group.totalBytes > 0 && (
                              <span className="code-tool-bytes">{formatBytes(group.totalBytes)}</span>
                            )}
                          </button>
                          {isExpanded && (
                            <div className="code-step-group-items">
                              {group.items.map((item) => (
                                <div key={item.callId} className="code-tool-row">
                                  {item.ok === true ? (
                                    <CheckIcon size={12} className="code-tool-ok" />
                                  ) : item.ok === false ? (
                                    <CloseIcon size={12} className="code-tool-fail" />
                                  ) : (
                                    <ClockIcon size={12} className="code-tool-pending" />
                                  )}
                                  <span className="code-tool-name">{item.tool}</span>
                                  {item.argsSummary && (
                                    <span className="code-tool-args">{item.argsSummary}</span>
                                  )}
                                  {item.summary && (
                                    <span className="code-tool-summary">{item.summary}</span>
                                  )}
                                </div>
                              ))}
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}

                {/* Applied edits list */}
                {currentEdits.length > 0 && (
                  <div className="code-edit-log" data-testid="code-edit-log">
                    {currentEdits.map((e, i) => {
                      const displayPath = stripVerbatimPrefix(e.path);
                      const range =
                        e.startLine != null && e.endLine != null
                          ? `${displayPath}:${e.startLine}-${e.endLine}`
                          : displayPath;
                      return (
                        <div key={`${e.path}-${i}`} className="code-edit-entry">
                          <button
                            type="button"
                            className="code-edit-link"
                            title={`Open ${displayPath} in editor`}
                            onClick={() => void openFileInEditor(e.path, { line: e.startLine })}
                          >
                            {range}
                            {e.sha ? `  sha256:${e.sha.slice(0, 12)}` : ''}
                          </button>
                        </div>
                      );
                    })}
                  </div>
                )}

                {/* Plain error + Retry + collapsible raw Details */}
                {error && (
                  <div className="code-error-line" role="alert" data-testid="code-error" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6 }}>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                      <AlertCircleIcon size={15} />
                      <span style={{ flex: 1 }}>The last action could not be completed.</span>
                      {lastUserPromptRef.current && (
                        <button
                          type="button"
                          className="code-btn"
                          onClick={() => {
                            if (lastUserPromptRef.current) {
                              void sendPrompt(lastUserPromptRef.current);
                            }
                          }}
                        >
                          Retry
                        </button>
                      )}
                    </div>
                    <details>
                      <summary style={{ cursor: 'pointer', fontSize: 'var(--text-xs)' }}>
                        Details
                      </summary>
                      <pre className="code-terminal-line" style={{ marginTop: 4 }}>
                        {error}
                      </pre>
                    </details>
                  </div>
                )}

                {/* Inline Diffs via CodeDiffView or Command Approval Card */}
                {approval && approvalDiff ? (
                  <CodeDiffView
                    path={approvalDiff.path}
                    before={approvalDiff.before}
                    after={approvalDiff.after}
                    approvalId={approval.approvalId}
                    risk={approval.risk}
                    targetLine={approvalDiff.line}
                    deciding={deciding}
                    onAccept={() => decide(true)}
                    onReject={() => decide(false)}
                    onJumpToLine={(p, line) => void openFileInEditor(p, { line })}
                  />
                ) : (
                  approval && (
                    <div
                      className="code-approval"
                      role="region"
                      aria-label="Approval required"
                      data-testid="code-approval-card"
                    >
                      <div className="code-approval-head">
                        <span className="code-approval-title">Command approval</span>
                        <span className="code-approval-tool">{approval.tool}</span>
                        {approval.risk && (
                          <span
                            className={`code-risk-badge${
                              approval.risk.toLowerCase().includes('high')
                                ? ' code-risk-high'
                                : approval.risk.toLowerCase().includes('med')
                                  ? ' code-risk-med'
                                  : ''
                            }`}
                          >
                            {approval.risk}
                          </span>
                        )}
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
                        <span className="code-approval-hint">Ctrl+Enter to run</span>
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
                          Run
                        </button>
                      </div>
                    </div>
                  )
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

              {/* Codex-grade Composer anchored to bottom of Agent panel */}
              <CodeComposer
                textareaRef={textareaRef}
                value={draft}
                onChangeValue={setDraft}
                attachedFiles={attachedChips}
                onChangeAttachedFiles={setAttachedChips}
                files={repoFiles}
                openFiles={openPaths}
                activeFile={editorState.activePath}
                pinnedFiles={pinnedFile ? [pinnedFile] : []}
                onRemovePinnedFile={handleRemovePinnedFile}
                onOpenFile={(path) => void openFileInEditor(path)}
                hasRoot={hasRoot}
                enabled={!configChecked || config?.enabled === true}
                isAdmin={!adminDenied}
                busy={busy}
                models={codeModels}
                selectedModelId={modelSel.selectedModelId}
                residentModelId={modelSel.modelResident}
                loadingModelId={modelSel.loadingModelId}
                modelLabel={modelDisplayText}
                modelError={modelSel.modelError}
                thinkingEnabled={effectiveThinking}
                thinkingSupported={thinkingSupported}
                onSelectModel={(id) => void modelSel.selectModel(id)}
                onToggleThinking={() => void modelSel.toggleThinking()}
                contextUsedTokens={estimatedUsedTokens}
                contextWindowTokens={config?.context_window ?? 0}
                onSend={async ({ prompt, slashCommand }) => {
                  if (slashCommand?.command.id === 'run') {
                    await handleSlashCommand(slashCommand.command, slashCommand.rest);
                    setDraft('');
                    return;
                  }
                  setDraft('');
                  setAttachedChips([]);
                  await sendPrompt(prompt);
                }}
                onCancel={cancel}
                onSlashCommand={handleSlashCommand}
              />
            </aside>
          </div>

          {responsiveMode === 'single-pane' && bottomPanelBlock}

          {/* 24px Status Bar */}
          <footer className="code-status-bar" data-testid="code-status-bar">
            <div className="code-status-group">
              {gitBranch && (
                <span className="code-status-item" title={`Git branch: ${gitBranch}`}>
                  ⎇ {gitBranch}
                </span>
              )}
              <span className="code-status-item" title={displayRepoRoot}>
                {compactRepoLabel(displayRepoRoot) || 'no root'}
              </span>
              {approval && (
                <button
                  type="button"
                  className="code-status-item"
                  title="Jump to pending approval/diff in agent panel"
                  onClick={() => {
                    if (scrollRef.current) {
                      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
                    }
                  }}
                >
                  1 change pending
                </button>
              )}
              <button
                type="button"
                className="code-status-item"
                title="Open Problems panel"
                onClick={() => updateLayout((prev) => openBottomTab(prev, 'problems'))}
              >
                {errorCount} err · {warningCount} warn
              </button>
            </div>

            <div className="code-status-group">
              {canUseTerminal && (
                <button
                  type="button"
                  className="code-status-item"
                  data-testid="code-terminal-toggle-btn"
                  title="Toggle terminal (Ctrl+`)"
                  onClick={() => {
                    updateLayout((prev) => toggleBottomPanel(prev, 'terminal'));
                    window.setTimeout(() => termInputRef.current?.focus(), 0);
                  }}
                >
                  <TerminalIcon size={12} />
                  <span>{termBusy ? 'Terminal running…' : 'Terminal (Ctrl+`)'}</span>
                </button>
              )}
              <span className="code-status-item" data-testid="code-status-model">
                ● {modelDisplayText}
              </span>
              {config?.context_window ? (
                <span className="code-status-item">
                  ctx {estimatedUsedTokens.toLocaleString()}/{config.context_window.toLocaleString()}
                </span>
              ) : null}
            </div>
          </footer>
        </>
      )}

      {/* Ctrl+P Quick Open Modal */}
      {quickOpenVisible && (
        <div
          className="cw-modal-backdrop"
          onClick={() => setQuickOpenVisible(false)}
          data-testid="code-quick-open-modal"
        >
          <div
            className="cw-preview-modal"
            onClick={(e) => e.stopPropagation()}
            role="dialog"
            aria-modal="true"
            aria-label="Go to file"
          >
            <div className="cw-preview-head">
              <input
                ref={quickOpenInputRef}
                type="text"
                className="code-files-search"
                aria-label="Search file by name"
                placeholder="Type file name to open…"
                value={quickOpenQuery}
                onChange={(e) => setQuickOpenQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') {
                    e.preventDefault();
                    setQuickOpenVisible(false);
                  } else if (e.key === 'ArrowDown' && quickOpenCandidates.length > 0) {
                    e.preventDefault();
                    setQuickOpenIdx((i) => (i + 1) % quickOpenCandidates.length);
                  } else if (e.key === 'ArrowUp' && quickOpenCandidates.length > 0) {
                    e.preventDefault();
                    setQuickOpenIdx(
                      (i) => (i - 1 + quickOpenCandidates.length) % quickOpenCandidates.length,
                    );
                  } else if (e.key === 'Enter' && quickOpenCandidates.length > 0) {
                    e.preventDefault();
                    const picked = quickOpenCandidates[quickOpenIdx];
                    if (picked) {
                      setQuickOpenVisible(false);
                      void openFileInEditor(picked.path);
                    }
                  }
                }}
              />
              <button
                type="button"
                className="code-icon-btn"
                aria-label="Close quick open"
                onClick={() => setQuickOpenVisible(false)}
              >
                <CloseIcon size={14} />
              </button>
            </div>
            <div className="cw-preview-body" role="listbox" aria-label="Files">
              {quickOpenCandidates.length === 0 ? (
                <div className="code-file-empty">No matching files</div>
              ) : (
                quickOpenCandidates.map((cand, idx) => (
                  <button
                    key={cand.path}
                    type="button"
                    role="option"
                    aria-selected={idx === quickOpenIdx}
                    className={`code-file-opt${idx === quickOpenIdx ? ' active' : ''}`}
                    onClick={() => {
                      setQuickOpenVisible(false);
                      void openFileInEditor(cand.path);
                    }}
                    onMouseEnter={() => setQuickOpenIdx(idx)}
                  >
                    <span className="code-file-opt-main">
                      <EvidenceIcon size={13} />
                      <span className="code-file-opt-name">{fileBaseName(cand.path)}</span>
                      <span className="code-file-opt-path">{cand.path}</span>
                    </span>
                    {cand.isOpen && (
                      <span className="code-file-opt-tag">
                        {cand.isActive ? 'active' : 'open'}
                      </span>
                    )}
                  </button>
                ))
              )}
            </div>
          </div>
        </div>
      )}

      {/* ? Keyboard Map Help Modal */}
      {shortcutsOpen && (
        <div
          className="cw-modal-backdrop"
          onClick={() => setShortcutsOpen(false)}
          data-testid="code-shortcuts-modal"
        >
          <div
            className="cw-preview-modal"
            onClick={(e) => e.stopPropagation()}
            role="dialog"
            aria-modal="true"
            aria-label="Keyboard shortcuts"
          >
            <div className="cw-preview-head">
              <span className="cw-preview-title">Code Workspace Shortcuts</span>
              <button
                type="button"
                className="code-icon-btn"
                aria-label="Close keyboard shortcuts"
                onClick={() => setShortcutsOpen(false)}
              >
                <CloseIcon size={14} />
              </button>
            </div>
            <div className="cw-preview-body">
              <div className="code-shortcuts-grid">
                {CODE_SHORTCUTS.map((sc) => (
                  <div key={sc.id} style={{ display: 'contents' }}>
                    <span className="code-kbd">{sc.keys}</span>
                    <span>{sc.description}</span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
