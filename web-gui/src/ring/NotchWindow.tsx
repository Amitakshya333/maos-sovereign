// Sovereign Island v2 + Addendum A (#/notch). Standalone entry (no SessionProvider).
// Uses notchModel state machine, commandPaletteData command engine, and notch.css styling.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  bootstrapSessionToken,
  fetchBots,
  fetchNetmon,
  fetchStatus,
  getSessionToken,
  verifyAudit,
} from '../api/client';
import {
  APP_DESTINATIONS,
  buildPaletteItems,
  filterAndRankCommandItems,
  filterMentionCoworkers,
  parseCoworkerHandoff,
  pauseEnabledRoutinesClientSide,
  resumePausedRoutinesClientSide,
  type CommandItemDeps,
  type CoworkerRef,
  type PaletteItem,
  type RecentFileRef,
  type VaultNoteRef,
} from '../components/commandPaletteData';
import type { BotPersona, DaemonStatus, NetmonSnapshot } from '../types';
import { useNotchPrefs } from './displayPrefs';
import { MaosVisi } from '../visi/MaosVisi';
import {
  APPROVAL_TIMEOUT_MS,
  DONE_AUTO_COLLAPSE_MS,
  HOVER_PEEK_DELAY_MS,
  INTENT_CHIPS,
  ROUTINE_COUNTDOWN_WINDOW_MS,
  allowedDoneActions,
  allowedNotchActions,
  answerQuestionWithoutApproving,
  approvalTimeoutRemainingRatio,
  buildSmartSuggestions,
  clampClipboardText,
  concurrentBadgeCount,
  formatChipHandoffPrompt,
  formatElapsedClock,
  hubTargetHeight,
  isStrictEmailApproval,
  nextReconnectDelayMs,
  primaryActionFor,
  privacyDotFor,
  resolveNotchState,
  routineCountdownSeconds,
  shouldPulseOnNeedsYou,
  shouldTriggerEdgeGlow,
  stepProgressRatio,
  stripMarkdownOneLine,
  tailStreamTokens,
  type IntentChip,
  type NotchApprovalSummary,
  type NotchQuestionSummary,
  type NotchResultSummary,
  type NotchRunSummary,
  type NotchVisual,
} from './notchModel';
import {
  cancelRun,
  decideRingApproval,
  getRun,
  getVaultTree,
  listArtifacts,
  listInbox,
  listLibraryFiles,
  listRoutines,
  listRuns,
  listThreads,
  listUndo,
  patchRoutine,
  resolveInboxItem,
  runRoutineNow,
  startRun,
  streamActivity,
  streamRunEvents,
  undoJournal,
} from './ringClient';
import type {
  InboxItemPayload,
  RingRunSummary,
  RingThreadSummary,
  RoutineRow,
  VaultTreeNode,
} from './ringTypes';
import './notch.css';

type BackdropKind = 'acrylic' | 'mica' | 'solid';

interface TauriEventApi {
  listen?: (event: string, cb: (event: { payload: unknown }) => void) => Promise<() => void>;
  emit?: (event: string, payload?: unknown) => Promise<void>;
  emitTo?: (target: string, event: string, payload?: unknown) => Promise<void>;
}

interface TauriCore {
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

interface ArtifactSummary {
  id: string;
  name: string;
}

const PAUSED_ROUTINES_KEY = 'maos:cmd:paused-routines';
const SVG_RING_RADIUS = 7;
const SVG_RING_CIRCUMFERENCE = 2 * Math.PI * SVG_RING_RADIUS;

function tauriWindowBridge(): { core: TauriCore | null; event: TauriEventApi | null } {
  try {
    const w = window as unknown as {
      __TAURI__?: { core?: TauriCore; event?: TauriEventApi };
    };
    return {
      core: w.__TAURI__?.core ?? null,
      event: w.__TAURI__?.event ?? null,
    };
  } catch {
    return { core: null, event: null };
  }
}

function tauriCore(): TauriCore | null {
  return tauriWindowBridge().core;
}

function readPausedRoutineIds(): string[] {
  try {
    const raw = window.sessionStorage.getItem(PAUSED_ROUTINES_KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

function writePausedRoutineIds(ids: string[]): void {
  try {
    if (ids.length === 0) {
      window.sessionStorage.removeItem(PAUSED_ROUTINES_KEY);
    } else {
      window.sessionStorage.setItem(PAUSED_ROUTINES_KEY, JSON.stringify(ids));
    }
  } catch {
    // storage optional
  }
}

function prefersReducedMotion(): boolean {
  try {
    return window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false;
  } catch {
    return false;
  }
}

function flattenVaultNotes(nodes: readonly VaultTreeNode[], out: VaultNoteRef[], limit = 15): void {
  for (const node of nodes) {
    if (out.length >= limit) return;
    if (node.kind !== 'folder' && node.path) {
      out.push({ path: node.path, title: node.title || node.name });
    }
    if (node.children && node.children.length > 0) {
      flattenVaultNotes(node.children, out, limit);
    }
  }
}

function initialsForName(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length >= 2) return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
  return (parts[0] ?? 'R').slice(0, 2).toUpperCase();
}

function isCompactVisual(visual: NotchVisual): boolean {
  return (
    visual === 'idle' ||
    visual === 'working' ||
    visual === 'multi-working' ||
    visual === 'needs-you' ||
    visual === 'done' ||
    visual === 'failed'
  );
}

function normalizeBackdrop(raw: unknown): BackdropKind {
  if (raw === 'acrylic' || raw === 'mica' || raw === 'solid') return raw;
  if (raw && typeof raw === 'object') {
    const rec = raw as Record<string, unknown>;
    const candidate = rec.backdrop ?? rec.kind ?? rec.mode;
    if (candidate === 'acrylic' || candidate === 'mica' || candidate === 'solid') {
      return candidate;
    }
  }
  return 'solid';
}

function extractAutoExpandEtiquette(raw: unknown): { userIdleMs: number; mainFocused: boolean } {
  if (typeof raw === 'boolean') {
    return { userIdleMs: raw ? 5000 : 0, mainFocused: raw };
  }
  if (raw && typeof raw === 'object') {
    const rec = raw as Record<string, unknown>;
    if (rec.canExpand === true || rec.can_expand === true) {
      return { userIdleMs: 5000, mainFocused: true };
    }
    if (rec.canExpand === false || rec.can_expand === false) {
      return { userIdleMs: 0, mainFocused: false };
    }
    const idle =
      typeof rec.userIdleMs === 'number'
        ? rec.userIdleMs
        : typeof rec.user_idle_ms === 'number'
          ? rec.user_idle_ms
          : 5000;
    const focused =
      typeof rec.mainFocused === 'boolean'
        ? rec.mainFocused
        : typeof rec.main_focused === 'boolean'
          ? rec.main_focused
          : false;
    return { userIdleMs: idle, mainFocused: focused };
  }
  return { userIdleMs: 5000, mainFocused: document.hasFocus?.() ?? true };
}

/** Who is on a run right now and what they are doing, from its live events. */
interface LiveStep {
  botId?: string;
  label?: string;
}

function toNotchRuns(
  runs: RingRunSummary[],
  coworkerMap: Map<string, string>,
  live: Record<string, LiveStep>,
): NotchRunSummary[] {
  return runs.slice(0, 8).map((r) => {
    const step = live[r.run_id];
    const botId = step?.botId ?? r.bot_id ?? undefined;
    const cwName = (botId && coworkerMap.get(botId)) || botId || 'Ring';
    const doing = step?.label ?? stripMarkdownOneLine(r.summary ?? r.prompt, 48);
    return {
      run_id: r.run_id,
      botId,
      coworkerName: cwName,
      stepLabel: r.status === 'running' ? `${cwName} · ${doing}` : doing,
      startedAtMs: r.created_at ? Date.parse(r.created_at) : undefined,
      status: r.status as NotchRunSummary['status'],
    };
  });
}

function questionFromInbox(items: InboxItemPayload[], coworkerMap: Map<string, string>): NotchQuestionSummary | null {
  for (const item of items) {
    if (item.tab !== 'needs_you' || item.resolved_at) continue;
    const rawItem = item as unknown as { card_kind?: unknown };
    const refKind = item.ref_json?.kind ?? item.ref_json?.card_kind ?? rawItem.card_kind;
    if (item.card_id && refKind !== 'question') continue;
    const botId = typeof item.ref_json?.bot_id === 'string' ? item.ref_json.bot_id : undefined;
    return {
      itemId: item.item_id,
      question: stripMarkdownOneLine(item.title || item.summary || 'Coworker question', 110),
      botId,
      coworkerName: (botId && coworkerMap.get(botId)) || 'Coworker',
      runId: item.run_id,
      threadId: item.thread_id,
      createdAtMs: Date.parse(item.created_at) || undefined,
    };
  }
  return null;
}

async function emitMainAction(payload: Record<string, unknown>, focusMain = true): Promise<void> {
  const { core, event } = tauriWindowBridge();
  if (event) {
    try {
      if (event.emitTo) {
        await event.emitTo('main', 'notch-main-action', payload);
      } else if (event.emit) {
        await event.emit('notch-main-action', payload);
      }
      if (focusMain && core) {
        await core.invoke('notch_open_main').catch(() => undefined);
      }
      return;
    } catch {
      // fall through to browser navigation
    }
  }
  // Browser standalone fallback: apply action directly on opener or self
  const action = String(payload.action ?? '');
  const hashFor = (): string | null => {
    if (action === 'open-view' && typeof payload.view === 'string') return `#/${payload.view}`;
    if (action === 'new-routine') {
      try {
        window.localStorage.setItem('maos:routines:new', '1');
      } catch {
        // ignore
      }
      return '#/routines';
    }
    if (action === 'verify-audit') return '#/audit';
    if (action === 'select-thread') {
      if (typeof payload.threadId === 'string') {
        try {
          window.localStorage.setItem('maos:cw:active-thread', payload.threadId);
          if (typeof payload.botId === 'string') {
            window.localStorage.setItem('maos:cw:active-bot', payload.botId);
          }
        } catch {
          // ignore
        }
      }
      return '#/ring';
    }
    if (action === 'open-vault-note') {
      if (typeof payload.path === 'string') {
        try {
          window.localStorage.setItem('maos:vault:selected-path', payload.path);
        } catch {
          // ignore
        }
      }
      return '#/vault';
    }
    if (action === 'open-library-file') {
      if (typeof payload.path === 'string') {
        try {
          window.localStorage.setItem('maos:library:selected-path', payload.path);
        } catch {
          // ignore
        }
      }
      return '#/library';
    }
    return null;
  };
  const nextHash = hashFor();
  if (nextHash) {
    try {
      if (window.opener && !window.opener.closed) {
        window.opener.location.hash = nextHash;
        window.opener.focus?.();
        return;
      }
    } catch {
      // fallback to self navigation
    }
    window.open(nextHash, '_self');
  }
}

export const NotchWindow: React.FC = () => {
  const [notchPrefs] = useNotchPrefs();
  const [tokenReady, setTokenReady] = useState(() => {
    try {
      bootstrapSessionToken();
      return Boolean(getSessionToken());
    } catch {
      return false;
    }
  });
  const [backdrop, setBackdrop] = useState<BackdropKind>('solid');
  const [runs, setRuns] = useState<RingRunSummary[]>([]);
  const [liveSteps, setLiveSteps] = useState<Record<string, LiveStep>>({});
  const [pending, setPending] = useState<NotchApprovalSummary | null>(null);
  const [pendingRunId, setPendingRunId] = useState<string | null>(null);
  const [pendingQuestion, setPendingQuestion] = useState<NotchQuestionSummary | null>(null);
  const [questionDraft, setQuestionDraft] = useState('');
  const [lastResult, setLastResult] = useState<NotchResultSummary | null>(null);
  const [lastArtifact, setLastArtifact] = useState<ArtifactSummary | null>(null);
  const [doneAt, setDoneAt] = useState<number | null>(null);
  const [failedDismissed, setFailedDismissed] = useState(false);

  const [hubOpen, setHubOpen] = useState(false);
  const [idleHovered, setIdleHovered] = useState(false);
  const [peekOpen, setPeekOpen] = useState(false);
  const [dropActive, setDropActive] = useState(false);
  const [dismissedId, setDismissedId] = useState<string | null>(null);
  const [forceExpandApprovalId, setForceExpandApprovalId] = useState<string | null>(null);
  const [etiquette, setEtiquette] = useState<{ userIdleMs: number; mainFocused: boolean }>({
    userIdleMs: 5000,
    mainFocused: true,
  });
  const [hiddenUntilMs, setHiddenUntilMs] = useState<number | null>(null);

  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [netmon, setNetmon] = useState<NetmonSnapshot | null>(null);
  const [bots, setBots] = useState<BotPersona[]>([]);
  const [threads, setThreads] = useState<RingThreadSummary[]>([]);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [vaultNotes, setVaultNotes] = useState<VaultNoteRef[]>([]);
  const [recentFiles, setRecentFiles] = useState<RecentFileRef[]>([]);
  const [hubArtifacts, setHubArtifacts] = useState<ArtifactSummary[]>([]);
  const [pausedRoutineIds, setPausedRoutineIds] = useState<string[]>(readPausedRoutineIds);

  const [cmdQuery, setCmdQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const [selectedCoworkerId, setSelectedCoworkerId] = useState('lead');
  const [selectedIntent, setSelectedIntent] = useState<IntentChip | null>(null);
  const [attachments, setAttachments] = useState<string[]>([]);
  const [clipboardInfo, setClipboardInfo] = useState<{
    text: string;
    truncated: boolean;
    totalChars: number;
  } | null>(null);

  const [streamText, setStreamText] = useState('');
  const [edgeGlow, setEdgeGlow] = useState<'green' | 'red' | null>(null);
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [liveStatusMsg, setLiveStatusMsg] = useState('');
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [pulse, setPulse] = useState(false);

  const prevVisualRef = useRef<NotchVisual>('idle');
  const prevAreaRef = useRef<number>(120 * 32);
  const cmdInputRef = useRef<HTMLInputElement | null>(null);
  const hubScrollRef = useRef<HTMLDivElement | null>(null);
  const sseAbortRef = useRef<AbortController | null>(null);
  const reconnectAttemptRef = useRef(0);
  const doneTimerRef = useRef<number | null>(null);
  const peekTimerRef = useRef<number | null>(null);
  const edgeGlowTimerRef = useRef<number | null>(null);
  const draggingArtifactOutRef = useRef(false);
  const artifactDragCleanupRef = useRef<(() => void) | null>(null);
  const lastApprovedIdRef = useRef<string | null>(null);
  const runStartMsMapRef = useRef<Map<string, number>>(new Map());
  const streamTextRef = useRef('');

  const syncBackdropStatus = useCallback(async () => {
    const core = tauriCore();
    if (!core) {
      setBackdrop('solid');
      return;
    }
    try {
      const res = await core.invoke('notch_backdrop_status');
      setBackdrop(normalizeBackdrop(res));
    } catch {
      setBackdrop('solid');
    }
  }, []);

  // Transparent window backdrop, theme attribute sync, and Windows acrylic/mica detection.
  useEffect(() => {
    const search = new URLSearchParams(window.location.search);
    const opaque = search.get('opaque') === '1';
    const doc = document.documentElement;
    const body = document.body;
    const root = document.getElementById('root');
    const prev = {
      html: doc.style.background,
      bodyBg: body.style.background,
      bodyBgc: body.style.backgroundColor,
      root: root ? root.style.background : '',
    };
    if (!opaque) {
      doc.style.background = 'transparent';
      body.style.background = 'transparent';
      body.style.backgroundColor = 'transparent';
      if (root) root.style.background = 'transparent';
    }
    const syncThemeAttr = () => {
      try {
        const stored = localStorage.getItem('maos-theme');
        if (stored === 'light' || stored === 'dark' || stored === 'high-contrast') {
          doc.setAttribute('data-theme', stored);
        }
      } catch {
        // ignore
      }
      void syncBackdropStatus();
    };
    syncThemeAttr();
    const onStorage = (e: StorageEvent) => {
      if (e.key === 'maos-theme') syncThemeAttr();
    };
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener('storage', onStorage);
      doc.style.background = prev.html;
      body.style.background = prev.bodyBg;
      body.style.backgroundColor = prev.bodyBgc;
      if (root) root.style.background = prev.root;
    };
  }, [syncBackdropStatus]);

  useEffect(() => {
    document.documentElement.setAttribute('data-backdrop', backdrop);
  }, [backdrop]);

  useEffect(() => {
    void syncBackdropStatus();
  }, [notchPrefs.enabled, notchPrefs.monitor, syncBackdropStatus]);

  // Listen for Tauri global hotkey toggle -> opens/closes 440x360 Hub (<100ms).
  useEffect(() => {
    const evt = tauriWindowBridge().event;
    if (!evt?.listen) return;
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void evt
      .listen('notch-toggle-composer', (msg) => {
        const nextOpen = typeof msg.payload === 'boolean' ? msg.payload : undefined;
        setPeekOpen(false);
        setContextMenu(null);
        setHubOpen((prev) => {
          const open = nextOpen ?? !prev;
          if (open) {
            window.setTimeout(() => cmdInputRef.current?.focus(), 16);
          }
          return open;
        });
      })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const checkAutoExpandEtiquette = useCallback(async () => {
    const core = tauriCore();
    if (!core) {
      setEtiquette({ userIdleMs: 5000, mainFocused: document.hasFocus?.() ?? true });
      return;
    }
    try {
      const res = await core.invoke('notch_can_auto_expand');
      setEtiquette(extractAutoExpandEtiquette(res));
    } catch {
      setEtiquette({ userIdleMs: 5000, mainFocused: document.hasFocus?.() ?? true });
    }
  }, []);

  const contacts = useMemo<CoworkerRef[]>(() => {
    if (bots.length > 0) {
      return bots.slice(0, 8).map((b) => ({
        id: b.id,
        name: b.name,
        description: b.description,
      }));
    }
    return [
      { id: 'lead', name: 'Ring Lead', description: 'Routes work across coworkers' },
      { id: 'analyst', name: 'Analyst', description: 'Analyses tables and metrics' },
      { id: 'writer', name: 'Doc Writer', description: 'Drafts documents and emails' },
      { id: 'librarian', name: 'Librarian', description: 'Searches vault and files' },
    ];
  }, [bots]);

  const coworkerNameMap = useMemo(() => {
    const m = new Map<string, string>();
    for (const c of contacts) m.set(c.id, c.name);
    return m;
  }, [contacts]);

  const refreshPending = useCallback(async (runId: string) => {
    try {
      const snap = await getRun(runId);
      const pa = snap.pending_approval as unknown as {
        id: string;
        tool: string;
        summary?: string;
        tier?: string;
        created_at?: string;
        preview?: { kind?: string };
      } | null;
      if (pa) {
        const nextPa: NotchApprovalSummary = {
          id: pa.id,
          tool: pa.tool,
          summary: pa.summary ?? pa.tool.replace(/_/g, ' '),
          tier: pa.tier,
          previewKind: (pa.preview?.kind as NotchApprovalSummary['previewKind']) ?? 'other',
          createdAtMs: pa.created_at ? Date.parse(pa.created_at) : Date.now(),
          coworkerName: snap.run.bot_id ?? 'Coworker',
        };
        setPending(nextPa);
        setPendingRunId(runId);
        setDismissedId((d) => (d === pa.id ? null : d));
      } else {
        setPending(null);
        setPendingRunId(null);
      }
      if (snap.run.status === 'completed' || snap.run.status === 'partial' || snap.run.status === 'failed') {
        const isFail = snap.run.status === 'failed';
        setLastResult({
          text: stripMarkdownOneLine(snap.run.summary ?? snap.run.prompt, 110),
          status: snap.run.status as NotchResultSummary['status'],
          failureReason: isFail ? stripMarkdownOneLine(snap.run.summary ?? 'Task could not finish', 90) : undefined,
          runId: snap.run.run_id,
          coworkerName: snap.run.bot_id ?? 'Ring',
        });
        setFailedDismissed(false);
        setDoneAt(Date.now());
      }
    } catch {
      // keep last known
    }
  }, []);

  // One-shot bootstrap on mount (zero idle polling).
  useEffect(() => {
    bootstrapSessionToken();
    setTokenReady(Boolean(getSessionToken()));
    void Promise.allSettled([
      fetchStatus().then(setStatus).catch(() => undefined),
      fetchNetmon().then(setNetmon).catch(() => undefined),
      fetchBots().then(setBots).catch(() => undefined),
      listRoutines().then(setRoutines).catch(() => []),
      listInbox('needs_you', 10)
        .then((res) => setPendingQuestion(questionFromInbox(res.items ?? [], new Map())))
        .catch(() => undefined),
      listRuns(8)
        .then((r) => {
          setRuns(r);
          for (const run of r) {
            if (run.created_at) {
              const ms = Date.parse(run.created_at);
              if (Number.isFinite(ms)) runStartMsMapRef.current.set(run.run_id, ms);
            }
          }
          const waiting = r.find((x) => x.status === 'waiting_approval');
          if (waiting) void refreshPending(waiting.run_id);
        })
        .catch(() => undefined),
    ]);
  }, [refreshPending]);

  // Run arrival etiquette check ONCE per newly arrived approval ID.
  useEffect(() => {
    if (!pending?.id) {
      lastApprovedIdRef.current = null;
      return;
    }
    if (lastApprovedIdRef.current !== pending.id) {
      lastApprovedIdRef.current = pending.id;
      setForceExpandApprovalId(null);
      void checkAutoExpandEtiquette();
    }
  }, [pending?.id, checkAutoExpandEtiquette]);

  // Trigger clipboard read ONCE + background Hub refresh ONLY when Hub opens (zero polling).
  useEffect(() => {
    if (!hubOpen) return;
    let cancelled = false;
    window.setTimeout(() => cmdInputRef.current?.focus(), 16);

    if (notchPrefs.showClipboardChip) {
      const core = tauriCore();
      if (core) {
        void core
          .invoke('notch_read_clipboard')
          .then((raw) => {
            if (cancelled) return;
            const str =
              typeof raw === 'string'
                ? raw
                : raw && typeof raw === 'object' && typeof (raw as { text?: unknown }).text === 'string'
                  ? (raw as { text: string }).text
                  : '';
            setClipboardInfo(str.trim() ? clampClipboardText(str.trim(), 20_000) : null);
          })
          .catch(() => {
            if (!cancelled) setClipboardInfo(null);
          });
      } else if (navigator.clipboard?.readText && document.hasFocus?.()) {
        void navigator.clipboard
          .readText()
          .then((raw) => {
            if (cancelled) return;
            setClipboardInfo(raw.trim() ? clampClipboardText(raw.trim(), 20_000) : null);
          })
          .catch(() => {
            if (!cancelled) setClipboardInfo(null);
          });
      }
    } else {
      setClipboardInfo(null);
    }

    void Promise.allSettled([
      listThreads(6).then((lst) => {
        if (!cancelled) setThreads(lst);
      }),
      listRoutines().then((lst) => {
        if (!cancelled) setRoutines(lst);
      }),
      getVaultTree().then((scopes) => {
        if (cancelled) return;
        const notes: VaultNoteRef[] = [];
        for (const sc of scopes) {
          flattenVaultNotes(sc.nodes ?? [], notes, 15);
          if (notes.length >= 15) break;
        }
        setVaultNotes(notes);
      }),
      listLibraryFiles().then((files) => {
        if (!cancelled) {
          setRecentFiles(files.slice(0, 10).map((f) => ({ path: f.vpath, name: f.name })));
        }
      }),
      listArtifacts().then((items) => {
        if (cancelled) return;
        const mapped = items.slice(-6).reverse().map((a) => {
          const base = a.path.split(/[\\/]/).pop() || a.id;
          return { id: a.id, name: base };
        });
        setHubArtifacts(mapped);
      }),
      fetchStatus().then((st) => {
        if (!cancelled) setStatus(st);
      }),
      fetchNetmon().then((nm) => {
        if (!cancelled) setNetmon(nm);
      }),
      listInbox('needs_you', 10).then((res) => {
        if (!cancelled) setPendingQuestion(questionFromInbox(res.items ?? [], coworkerNameMap));
      }),
    ]);

    return () => {
      cancelled = true;
    };
  }, [hubOpen, notchPrefs.showClipboardChip, coworkerNameMap]);

  // Derive stable active-run identity so step_started updates never tear down & reopen SSE.
  const activeRunMeta = useMemo(() => {
    const active = runs.find((r) => r.status === 'running' || r.status === 'waiting_approval');
    return active
      ? { run_id: active.run_id, bot_id: active.bot_id, created_at: active.created_at }
      : null;
  }, [runs]);
  const activeRunId = activeRunMeta?.run_id ?? null;
  const activeRunBotId = activeRunMeta?.bot_id ?? null;
  const activeRunCreatedAt = activeRunMeta?.created_at ?? null;

  // Work can start anywhere (main window, terminal, a routine). The daemon says when the list changed.
  useEffect(() => {
    if (!tokenReady) return;
    const ctrl = new AbortController();
    let attempt = 0;
    void (async () => {
      while (!ctrl.signal.aborted) {
        try {
          await streamActivity(() => {
            attempt = 0;
            void listRuns(8).then(setRuns).catch(() => undefined);
          }, ctrl.signal);
        } catch {
          // reconnect below
        }
        await new Promise((done) => window.setTimeout(done, nextReconnectDelayMs(attempt++)));
      }
    })();
    return () => ctrl.abort();
  }, [tokenReady]);

  // SSE subscribe for the active run; handles steps, streaming token tail, approvals, and edge glow.
  useEffect(() => {
    if (!activeRunId || !tokenReady) return;
    const active = { run_id: activeRunId, bot_id: activeRunBotId, created_at: activeRunCreatedAt };
    let cancelled = false;
    const ctrl = new AbortController();
    sseAbortRef.current?.abort();
    sseAbortRef.current = ctrl;
    streamTextRef.current = '';
    setStreamText('');
    if (!runStartMsMapRef.current.has(active.run_id)) {
      const parsed = active.created_at ? Date.parse(active.created_at) : NaN;
      runStartMsMapRef.current.set(active.run_id, Number.isFinite(parsed) ? parsed : Date.now());
    }

    (async () => {
      try {
        await streamRunEvents(
          active.run_id,
          0,
          (evt) => {
            if (cancelled || ctrl.signal.aborted) return;
            const d = evt.data;
            if (evt.name === 'token') {
              const delta =
                typeof d.delta === 'string'
                  ? d.delta
                  : typeof d.token === 'string'
                    ? d.token
                    : typeof d.text === 'string'
                      ? d.text
                      : typeof d.content === 'string'
                        ? d.content
                        : '';
              if (d.reset === true || d.draft === false) streamTextRef.current = '';
              if (delta) {
                streamTextRef.current = (streamTextRef.current + delta).slice(-600);
                setStreamText(streamTextRef.current);
              }
            } else if (evt.name === 'step_started') {
              const path = Array.isArray(d.agent_path) ? d.agent_path : [];
              const botId = path.length > 0 ? String(path[path.length - 1]) : undefined;
              const label = typeof d.title === 'string' ? stripMarkdownOneLine(d.title, 48) : undefined;
              setLiveSteps((prev) => ({ ...prev, [active.run_id]: { botId, label } }));
            } else if (evt.name === 'route') {
              if (typeof d.bot_id === 'string') {
                const botId = d.bot_id;
                setLiveSteps((prev) => ({ ...prev, [active.run_id]: { ...prev[active.run_id], botId } }));
              }
            } else if (evt.name === 'approval_required') {
              const nextPa: NotchApprovalSummary = {
                id: String(d.id),
                tool: String(d.tool),
                summary: stripMarkdownOneLine(String(d.summary ?? d.tool), 120),
                tier: typeof d.tier === 'string' ? d.tier : undefined,
                previewKind: ((d.preview as { kind?: string } | undefined)?.kind as NotchApprovalSummary['previewKind']) ?? 'other',
                createdAtMs: Date.now(),
                coworkerName: coworkerNameMap.get(active.bot_id ?? '') ?? active.bot_id ?? 'Coworker',
              };
              setPending(nextPa);
              setPendingRunId(active.run_id);
              setDismissedId(null);
              reconnectAttemptRef.current = 0;
            } else if (evt.name === 'approval_resolved') {
              setPending(null);
              setPendingRunId(null);
            } else if (evt.name === 'question_required' || (evt.name === 'card' && (d.card_kind === 'question' || d.kind === 'question'))) {
              const qId = String(d.item_id ?? d.card_id ?? 'q_live');
              const qText = stripMarkdownOneLine(String(d.question ?? d.title ?? d.body ?? 'Coworker needs input'), 110);
              const qBot = typeof d.bot_id === 'string' ? d.bot_id : active.bot_id ?? undefined;
              setPendingQuestion({
                itemId: qId,
                question: qText,
                botId: qBot,
                coworkerName: (qBot && coworkerNameMap.get(qBot)) || 'Coworker',
                runId: active.run_id,
                createdAtMs: Date.now(),
              });
            } else if (evt.name === 'done') {
              const st = (d.status ?? 'completed') as NotchResultSummary['status'];
              const rawSummary = typeof d.summary === 'string' ? d.summary : typeof d.text === 'string' ? d.text : 'Done';
              const cleanSummary = stripMarkdownOneLine(rawSummary, 110) || (st === 'failed' ? 'Could not complete task' : 'Done');
              const isFailure = st === 'failed' || st === 'cancelled';
              const startedAt = runStartMsMapRef.current.get(active.run_id) ?? Date.now();
              const durationMs = Math.max(0, Date.now() - startedAt);
              const glow = shouldTriggerEdgeGlow(
                durationMs,
                st,
                prefersReducedMotion(),
                notchPrefs.edgeGlow,
              );
              if (glow) {
                setEdgeGlow(glow);
                if (edgeGlowTimerRef.current !== null) window.clearTimeout(edgeGlowTimerRef.current);
                edgeGlowTimerRef.current = window.setTimeout(() => setEdgeGlow(null), 1050);
              }
              const artId =
                typeof d.artifact_id === 'string'
                  ? d.artifact_id
                  : Array.isArray(d.artifacts) && d.artifacts[0] && typeof (d.artifacts[0] as { id?: unknown }).id === 'string'
                    ? String((d.artifacts[0] as { id: string }).id)
                    : null;
              const artName =
                typeof d.artifact_name === 'string'
                  ? d.artifact_name
                  : Array.isArray(d.artifacts) && d.artifacts[0] && typeof (d.artifacts[0] as { name?: unknown }).name === 'string'
                    ? String((d.artifacts[0] as { name: string }).name)
                    : 'Deliverable';
              setLastArtifact(artId ? { id: artId, name: artName } : null);
              setLastResult({
                text: cleanSummary,
                status: st,
                failureReason: isFailure ? cleanSummary : undefined,
                coworkerName: coworkerNameMap.get(active.bot_id ?? '') ?? active.bot_id ?? 'Ring',
                runId: active.run_id,
              });
              setFailedDismissed(false);
              setDoneAt(Date.now());
              setPending(null);
              setPendingRunId(null);
              streamTextRef.current = '';
              setStreamText('');
              setLiveStatusMsg(cleanSummary);
              void listRuns(8).then(setRuns).catch(() => undefined);
            }
          },
          ctrl.signal,
        );
        reconnectAttemptRef.current = 0;
      } catch {
        if (cancelled || ctrl.signal.aborted) return;
        const attempt = reconnectAttemptRef.current++;
        const delay = nextReconnectDelayMs(attempt);
        window.setTimeout(() => {
          if (!cancelled) void refreshPending(active.run_id);
        }, delay);
      }
    })();

    return () => {
      cancelled = true;
      ctrl.abort();
    };
  }, [activeRunId, activeRunBotId, activeRunCreatedAt, tokenReady, refreshPending, coworkerNameMap, notchPrefs.edgeGlow]);

  const nextRoutine = useMemo(() => {
    const enabled = routines.filter((r) => r.enabled !== false);
    return enabled[0] ?? routines[0] ?? null;
  }, [routines]);

  const nextRoutineRunMs = useMemo(() => {
    if (!nextRoutine?.next_run_at) return null;
    const ms = Date.parse(nextRoutine.next_run_at);
    return Number.isFinite(ms) ? ms : null;
  }, [nextRoutine]);

  // 1s clock ONLY while working/needs-you OR when next routine is inside the 60s countdown window.
  const hasActive = runs.some((r) => r.status === 'running' || r.status === 'waiting_approval');
  const countdownSecs = routineCountdownSeconds(nextRoutineRunMs, nowMs);
  const inCountdownWindow = countdownSecs !== null;

  useEffect(() => {
    if (hasActive || pending || inCountdownWindow) {
      const t = window.setInterval(() => setNowMs(Date.now()), 1000);
      return () => window.clearInterval(t);
    }
    if (nextRoutineRunMs !== null) {
      const msUntilWindow = nextRoutineRunMs - ROUTINE_COUNTDOWN_WINDOW_MS - Date.now();
      if (msUntilWindow > 0 && msUntilWindow < 86_400_000) {
        const wake = window.setTimeout(() => setNowMs(Date.now()), msUntilWindow + 25);
        return () => window.clearTimeout(wake);
      }
    }
    return undefined;
  }, [hasActive, pending, inCountdownWindow, nextRoutineRunMs]);

  const netStatusObj = netmon?.net_status ?? status?.net_status ?? null;
  const externalCount = netStatusObj?.status === 'violation' ? netStatusObj.detail.length : 0;
  const netDot = privacyDotFor(netStatusObj?.status ?? null, externalCount);

  const effectiveIdleForExpand =
    forceExpandApprovalId && pending?.id === forceExpandApprovalId ? 5000 : etiquette.userIdleMs;
  const effectiveMainFocused =
    forceExpandApprovalId && pending?.id === forceExpandApprovalId ? true : etiquette.mainFocused;

  // Shared mapping: computed once per runs/coworkers change, not per 1s tick.
  const notchRunsMemo = useMemo(
    () => toNotchRuns(runs, coworkerNameMap, liveSteps),
    [runs, coworkerNameMap, liveSteps],
  );

  const resolved = useMemo(() => {
    const notchRuns = notchRunsMemo;
    return resolveNotchState(
      {
        runs: notchRuns,
        pendingApproval: dismissedId && pending?.id === dismissedId ? null : pending,
        lastResult,
        doneAtMs: doneAt,
        nowMs,
        hubOpen,
        peekOpen,
        dropActive,
        failedDismissed,
        dismissedApprovalId: dismissedId,
        expandForApprovals:
          (forceExpandApprovalId && pending?.id === forceExpandApprovalId) ||
          notchPrefs.expandForApprovals,
        userIdleMs: effectiveIdleForExpand,
        mainFocused: effectiveMainFocused,
        privacyDot: netDot,
        autoHideIdle: notchPrefs.autoHideIdle,
        hiddenUntilMs,
      },
      prevVisualRef.current,
    );
  }, [
    runs,
    coworkerNameMap,
    notchRunsMemo,
    pending,
    dismissedId,
    lastResult,
    doneAt,
    nowMs,
    hubOpen,
    peekOpen,
    dropActive,
    failedDismissed,
    forceExpandApprovalId,
    notchPrefs.expandForApprovals,
    notchPrefs.autoHideIdle,
    effectiveIdleForExpand,
    effectiveMainFocused,
    netDot,
    hiddenUntilMs,
  ]);

  const hubHeight = hubTargetHeight(
    typeof window !== 'undefined' ? window.screen?.availHeight || 864 : 864,
  );
  const targetWindowH = resolved.visual === 'hub' ? hubHeight : resolved.size.h;
  const hubRenderHeight =
    typeof window !== 'undefined' && window.innerHeight > 80
      ? Math.min(hubHeight, window.innerHeight - 16)
      : hubHeight;

  // Pulse once on needs-you entry & resize Win32 SetWindowRgn cleanly via notch_set_state.
  useEffect(() => {
    const prev = prevVisualRef.current;
    const nextArea = resolved.size.w * targetWindowH;
    const growFirst = nextArea >= prevAreaRef.current;
    prevAreaRef.current = nextArea;

    if (shouldPulseOnNeedsYou(prev, resolved.visual)) {
      setPulse(true);
      const t = window.setTimeout(() => setPulse(false), 650);
      prevVisualRef.current = resolved.visual;
      void pushWindowState(resolved.visual, resolved.size.w, targetWindowH, growFirst, resolved.hidden, resolved.forceVisible);
      return () => window.clearTimeout(t);
    }
    prevVisualRef.current = resolved.visual;
    void pushWindowState(resolved.visual, resolved.size.w, targetWindowH, growFirst, resolved.hidden, resolved.forceVisible);
  }, [resolved.visual, resolved.size.w, targetWindowH, resolved.hidden, resolved.forceVisible, contextMenu, notchPrefs.enabled]);

  async function pushWindowState(
    visual: NotchVisual,
    w: number,
    h: number,
    growFirst: boolean,
    hidden: boolean,
    forceVisible: boolean,
  ): Promise<void> {
    const core = tauriCore();
    if (!core) return;
    try {
      const privacyBreach = forceVisible;
      if ((!notchPrefs.enabled && !privacyBreach) || (hidden && !privacyBreach)) {
        await core.invoke('notch_set_state', {
          stateW: 0,
          stateH: 0,
          cornerRadius: 0,
          focus: false,
          growFirst: false,
          privacyBreach,
        });
        return;
      }
      const compact = isCompactVisual(visual);
      const cornerRadius = compact ? Math.round(h / 2) : 28;
      const focus =
        visual === 'hub' || visual === 'needs-you-card' || visual === 'drop' || contextMenu !== null;
      await core.invoke('notch_set_state', {
        stateW: w,
        stateH: h,
        cornerRadius,
        focus,
        growFirst,
        privacyBreach,
      });
    } catch {
      // browser dev: no-op
    }
  }

  // Done 5s auto-collapse (one-shot, no polling).
  useEffect(() => {
    if (resolved.visual !== 'done' || doneAt === null) return;
    if (doneTimerRef.current !== null) window.clearTimeout(doneTimerRef.current);
    const remaining = Math.max(0, DONE_AUTO_COLLAPSE_MS - (Date.now() - doneAt));
    doneTimerRef.current = window.setTimeout(() => {
      setLastResult(null);
      setDoneAt(null);
      setPeekOpen(false);
    }, remaining);
    return () => {
      if (doneTimerRef.current !== null) window.clearTimeout(doneTimerRef.current);
    };
  }, [resolved.visual, doneAt]);

  const decide = useCallback(
    async (allow: boolean) => {
      if (!pending) return;
      setBusy(true);
      setError(null);
      try {
        await decideRingApproval(pending.id, allow);
        setPending(null);
        setPendingRunId(null);
        setDismissedId(null);
        setForceExpandApprovalId(null);
      } catch (err) {
        setError(err instanceof Error ? err.message : 'Approval action failed.');
      } finally {
        setBusy(false);
      }
    },
    [pending],
  );

  const submitQuestionReply = useCallback(async () => {
    if (!pendingQuestion || !questionDraft.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const next = await answerQuestionWithoutApproving(
        { pendingApproval: pending, pendingQuestion },
        questionDraft,
        async (itemId, answer) => resolveInboxItem(itemId, { action: 'answer', answer }),
      );
      setPendingQuestion(next.pendingQuestion);
      setQuestionDraft('');
      setLiveStatusMsg('Reply sent');
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not send reply.');
    } finally {
      setBusy(false);
    }
  }, [pendingQuestion, questionDraft, pending, busy]);

  const stopRun = useCallback(async (runId: string) => {
    setBusy(true);
    try {
      await cancelRun(runId);
      void listRuns(8).then(setRuns).catch(() => undefined);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Stop failed.');
    } finally {
      setBusy(false);
    }
  }, []);

  const launchPrompt = useCallback(
    async (rawText: string, coworkerOverrideId?: string) => {
      const text = rawText.trim();
      if (!text || busy) return;
      const parsed = parseCoworkerHandoff(text, contacts);
      const targetBot = coworkerOverrideId ?? parsed?.botId ?? selectedCoworkerId;
      const basePrompt = parsed ? parsed.prompt || text : text;
      const attachSuffix = attachments.length > 0 ? ` [${attachments.join(', ')}]` : '';
      setBusy(true);
      setError(null);
      try {
        const started = await startRun({
          prompt: `${basePrompt}${attachSuffix}`,
          bot_id: targetBot || undefined,
          client: 'gui',
        });
        runStartMsMapRef.current.set(started.run_id, Date.now());
        setCmdQuery('');
        setSelectedIntent(null);
        setAttachments([]);
        setHubOpen(false);
        setPeekOpen(false);
        setLiveStatusMsg('Started task');
        void listRuns(8).then(setRuns).catch(() => undefined);
      } catch (err) {
        setError(err instanceof Error ? err.message : 'Could not start task.');
      } finally {
        setBusy(false);
      }
    },
    [busy, contacts, selectedCoworkerId, attachments],
  );

  const navigateAndClose = useCallback((payload: Record<string, unknown>, focusMain = true) => {
    void emitMainAction(payload, focusMain).finally(() => setHubOpen(false));
  }, []);

  const commandDeps = useMemo<CommandItemDeps>(
    () => ({
      onSelectView: (viewId) => {
        navigateAndClose({ action: 'open-view', view: viewId });
      },
      onToggleTheme: () => {
        navigateAndClose({ action: 'toggle-theme' }, false);
      },
      onNewThread: () => {
        navigateAndClose({ action: 'select-thread', threadId: '' });
      },
      onNewRoutine: () => {
        navigateAndClose({ action: 'new-routine' });
      },
      onOpenSettings: () => {
        navigateAndClose({ action: 'open-view', view: 'settings' });
      },
      onVerifyAudit: () => {
        void verifyAudit().catch(() => undefined);
        navigateAndClose({ action: 'verify-audit' });
      },
      onUndoLast: () => {
        void listUndo()
          .then((entries) => {
            if (entries[0]) return undoJournal(entries[0].journal_id);
            return undefined;
          })
          .catch(() => undefined);
      },
      onRunRoutineNow: (routineId) => {
        void runRoutineNow(routineId).catch(() => undefined);
        navigateAndClose({ action: 'open-view', view: 'routines' });
      },
      onPauseAllRoutines: () => {
        void pauseEnabledRoutinesClientSide(routines, patchRoutine).then(({ pausedIds }) => {
          if (pausedIds.length > 0) {
            writePausedRoutineIds(pausedIds);
            setPausedRoutineIds(pausedIds);
          }
        });
      },
      onResumePausedRoutines: () => {
        void resumePausedRoutinesClientSide(pausedRoutineIds, patchRoutine).then(() => {
          writePausedRoutineIds([]);
          setPausedRoutineIds([]);
        });
      },
      onCopyWindowInfo: () => {
        const info = `MAOS Sovereign · ${window.innerWidth}×${window.innerHeight}`;
        void navigator.clipboard?.writeText(info).catch(() => undefined);
      },
      onSelectThread: (threadId, botId) => {
        navigateAndClose({ action: 'select-thread', threadId, botId });
      },
      onOpenVaultNote: (notePath) => {
        navigateAndClose({ action: 'open-vault-note', path: notePath });
      },
      onOpenLibraryFile: (filePath) => {
        navigateAndClose({ action: 'open-library-file', path: filePath });
      },
    }),
    [routines, pausedRoutineIds, navigateAndClose],
  );

  const paletteItems = useMemo<PaletteItem[]>(
    () =>
      buildPaletteItems({
        destinations: APP_DESTINATIONS,
        threads,
        routines,
        vaultNotes,
        recentFiles,
        pausedRoutineIds,
        deps: commandDeps,
      }),
    [threads, routines, vaultNotes, recentFiles, pausedRoutineIds, commandDeps],
  );

  const visiblePalette = useMemo(
    () => filterAndRankCommandItems(paletteItems, cmdQuery).slice(0, 8),
    [paletteItems, cmdQuery],
  );

  useEffect(() => {
    setActiveIndex(0);
  }, [cmdQuery, hubOpen]);

  const mentionMatches = useMemo(() => filterMentionCoworkers(contacts, cmdQuery), [contacts, cmdQuery]);

  const selectedCoworker = useMemo(
    () => contacts.find((c) => c.id === selectedCoworkerId) ?? contacts[0] ?? { id: 'lead', name: 'Ring Lead' },
    [contacts, selectedCoworkerId],
  );

  const smartSuggestions = useMemo(
    () =>
      buildSmartSuggestions({
        failedCount: runs.filter((r) => r.status === 'failed').length,
        clipboardChars: notchPrefs.showClipboardChip ? clipboardInfo?.totalChars ?? 0 : 0,
        recentDownloadsCount: recentFiles.length,
        anomalyCount: externalCount,
        defaultCoworkerName: selectedCoworker.name,
      }),
    [runs, notchPrefs.showClipboardChip, clipboardInfo?.totalChars, recentFiles.length, externalCount, selectedCoworker.name],
  );

  const activeRuns = useMemo(
    () => runs.filter((r) => r.status === 'running' || r.status === 'waiting_approval'),
    [runs],
  );

  const recentHubItems = useMemo(() => {
    const completed: Array<{
      id: string;
      label: string;
      hint: string;
      threadId: string;
      botId?: string;
    }> = runs
      .filter((r) => ['completed', 'partial', 'failed', 'cancelled'].includes(r.status))
      .slice(0, 3)
      .map((r) => ({
        id: `recent-run-${r.run_id}`,
        label: stripMarkdownOneLine(r.summary ?? r.prompt, 56),
        hint: String(r.status),
        threadId: r.thread_id ?? '',
        botId: r.bot_id ?? undefined,
      }));
    const seenThreads = new Set(completed.map((c) => c.threadId).filter(Boolean));
    for (const t of threads) {
      if (completed.length >= 4) break;
      if (seenThreads.has(t.thread_id)) continue;
      seenThreads.add(t.thread_id);
      completed.push({
        id: `recent-thread-${t.thread_id}`,
        label: stripMarkdownOneLine(t.title ?? 'Recent thread', 56),
        hint: 'Thread',
        threadId: t.thread_id,
        botId: t.bot_id ?? undefined,
      });
    }
    return completed;
  }, [runs, threads]);

  const hubNavActions = useMemo(() => {
    const actionsList: Array<() => void> = [];
    if (!cmdQuery.trim()) {
      for (const s of smartSuggestions) {
        actionsList.push(() => {
          if (s.prompt) {
            void launchPrompt(s.prompt, selectedCoworker.id);
          } else if (s.targetView) {
            setHubOpen(false);
            void emitMainAction({ action: 'open-view', view: s.targetView });
          }
        });
      }
    }
    for (const item of visiblePalette) {
      actionsList.push(() => item.run());
    }
    if (!cmdQuery.trim()) {
      for (const rec of recentHubItems) {
        actionsList.push(() => {
          setHubOpen(false);
          void emitMainAction({
            action: 'select-thread',
            threadId: rec.threadId,
            botId: rec.botId,
          });
        });
      }
    }
    return actionsList;
  }, [cmdQuery, smartSuggestions, visiblePalette, recentHubItems, launchPrompt, selectedCoworker.id]);

  const scrollHubItemIntoView = useCallback((idx: number) => {
    window.requestAnimationFrame(() => {
      const container = hubScrollRef.current;
      if (!container) return;
      const el = container.querySelector<HTMLElement>(`[data-hub-idx="${idx}"]`);
      el?.scrollIntoView({ block: 'nearest' });
    });
  }, []);

  // Keep the keyboard highlight inside the list when it shrinks (cmd query).
  useEffect(() => {
    if (hubNavActions.length > 0 && activeIndex >= hubNavActions.length) {
      setActiveIndex(hubNavActions.length - 1);
    }
  }, [hubNavActions.length, activeIndex]);

  const activeRun = resolved.activeRun;
  const secondaryRun = resolved.secondaryRun;
  const badge = useMemo(() => concurrentBadgeCount(notchRunsMemo), [notchRunsMemo]);
  const strictEmail = useMemo(() => isStrictEmailApproval(pending), [pending]);
  const actions = useMemo(() => allowedNotchActions(pending), [pending]);
  const doneActions = useMemo(() => allowedDoneActions(lastResult), [lastResult]);
  const streamTail = useMemo(() => tailStreamTokens(streamText, 80), [streamText]);
  const isStreaming = streamTail.length > 0;
  const compact = isCompactVisual(resolved.visual);

  const stepRatio = stepProgressRatio(activeRun?.doneSteps, activeRun?.plannedSteps);
  const stepDashOffset = SVG_RING_CIRCUMFERENCE * (1 - stepRatio);
  const timeoutRatio = approvalTimeoutRemainingRatio(pending?.createdAtMs, nowMs, APPROVAL_TIMEOUT_MS);
  const timeoutDashOffset = SVG_RING_CIRCUMFERENCE * (1 - timeoutRatio);

  // Hover Peek timing (400ms delay).
  const onShellMouseEnter = useCallback(() => {
    setIdleHovered(true);
    if (
      resolved.visual === 'working' ||
      resolved.visual === 'multi-working' ||
      resolved.visual === 'done' ||
      resolved.visual === 'failed'
    ) {
      if (peekTimerRef.current !== null) window.clearTimeout(peekTimerRef.current);
      peekTimerRef.current = window.setTimeout(() => {
        setPeekOpen(true);
      }, HOVER_PEEK_DELAY_MS);
    }
  }, [resolved.visual]);

  const onShellMouseLeave = useCallback(() => {
    setIdleHovered(false);
    if (peekTimerRef.current !== null) {
      window.clearTimeout(peekTimerRef.current);
      peekTimerRef.current = null;
    }
    if (peekOpen) setPeekOpen(false);
  }, [peekOpen]);

  // Drag & Drop handlers for Drop target view (360x112).
  const onShellDragOver = useCallback((e: React.DragEvent) => {
    if (draggingArtifactOutRef.current) return;
    e.preventDefault();
    if (!dropActive) setDropActive(true);
  }, [dropActive]);

  const onShellDragLeave = useCallback((e: React.DragEvent) => {
    if (draggingArtifactOutRef.current) return;
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
      setDropActive(false);
    }
  }, []);

  const handleDropOnCoworker = useCallback((e: React.DragEvent, targetCoworkerId?: string, targetCoworkerName?: string) => {
    e.preventDefault();
    e.stopPropagation();
    setDropActive(false);
    const names: string[] = [];
    if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      for (const f of Array.from(e.dataTransfer.files)) names.push(f.name);
    }
    const text = e.dataTransfer.getData('text/plain');
    if (text) {
      for (const line of text.split(/\r?\n/)) {
        const t = line.trim();
        if (t) names.push(t);
      }
    }
    if (names.length > 0) {
      setAttachments((prev) => [...new Set([...prev, ...names])].slice(0, 5));
    }
    if (targetCoworkerId) {
      setSelectedCoworkerId(targetCoworkerId);
      if (targetCoworkerName && !cmdQuery.trim()) {
        setCmdQuery(`@${targetCoworkerName} `);
      }
    }
    setHubOpen(true);
    setPeekOpen(false);
  }, [cmdQuery]);

  useEffect(() => {
    return () => {
      artifactDragCleanupRef.current?.();
      artifactDragCleanupRef.current = null;
    };
  }, []);

  const startArtifactPointerDrag = useCallback((e: React.PointerEvent, artifact: ArtifactSummary) => {
    // Only start native Win32 SHDoDragDrop on primary button; avoid HTML5 drag so
    // WebView2 never acquires its own competing OLE drag loop / mouse capture.
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    artifactDragCleanupRef.current?.();

    const startX = e.clientX;
    const startY = e.clientY;
    let started = false;

    const cleanup = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
      artifactDragCleanupRef.current = null;
    };

    const launch = () => {
      if (started) return;
      started = true;
      cleanup();
      draggingArtifactOutRef.current = true;
      setError(null);
      const core = tauriCore();
      if (!core) {
        draggingArtifactOutRef.current = false;
        setError('Drag-out requires the desktop app.');
        return;
      }
      void core
        .invoke('notch_start_artifact_drag', { artifactId: artifact.id })
        .catch((err) => {
          const msg = err instanceof Error ? err.message : String(err);
          setError(`Could not drag file: ${msg}`);
          setLiveStatusMsg(`Could not drag ${artifact.name}`);
        })
        .finally(() => {
          draggingArtifactOutRef.current = false;
        });
    };

    const onMove = (ev: PointerEvent) => {
      if (Math.hypot(ev.clientX - startX, ev.clientY - startY) >= 5) {
        launch();
      }
    };

    const onUp = () => {
      cleanup();
      draggingArtifactOutRef.current = false;
    };

    artifactDragCleanupRef.current = cleanup;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
  }, []);

  const onShellContextMenu = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    setContextMenu({
      x: Math.max(8, Math.min(e.clientX, window.innerWidth - 200)),
      y: Math.max(8, Math.min(e.clientY, window.innerHeight - 160)),
    });
  }, []);

  const closeOverlayMenus = useCallback(() => {
    setHubOpen(false);
    setPeekOpen(false);
    setDropActive(false);
    setContextMenu(null);
    if (pending) {
      setForceExpandApprovalId(null);
      setDismissedId(pending.id);
    }
  }, [pending]);

  const onApprovalKey = useCallback(
    (e: React.KeyboardEvent | KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const isQuestionInput = target?.getAttribute('data-testid') === 'notch-question-input';
      if (isQuestionInput) return;
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey || target?.tagName !== 'INPUT')) {
        e.preventDefault();
        const primary = primaryActionFor(pending);
        if (primary) void decide(primary === 'allow' || primary === 'send');
      } else if (e.key === 'Escape') {
        e.preventDefault();
        closeOverlayMenus();
      }
    },
    [pending, decide, closeOverlayMenus],
  );

  // Allow Ctrl+Enter / Esc even when focus hasn't moved inside the approval card yet.
  useEffect(() => {
    if (resolved.visual !== 'needs-you-card' || !pending) return;
    const onWinKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
        onApprovalKey(e);
      } else if (e.key === 'Escape') {
        onApprovalKey(e);
      }
    };
    window.addEventListener('keydown', onWinKey);
    return () => window.removeEventListener('keydown', onWinKey);
  }, [resolved.visual, pending, onApprovalKey]);

  const onHubKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        if (hubNavActions.length > 0) {
          setActiveIndex((prev) => {
            const next = (prev + 1) % hubNavActions.length;
            scrollHubItemIntoView(next);
            return next;
          });
        }
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        if (hubNavActions.length > 0) {
          setActiveIndex((prev) => {
            const next = (prev - 1 + hubNavActions.length) % hubNavActions.length;
            scrollHubItemIntoView(next);
            return next;
          });
        }
      } else if (e.key === 'Tab' && contacts.length > 1) {
        e.preventDefault();
        const idx = contacts.findIndex((c) => c.id === selectedCoworker.id);
        const next = contacts[(idx + 1) % contacts.length];
        if (next) setSelectedCoworkerId(next.id);
      } else if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
        e.preventDefault();
        const prompt = cmdQuery.trim()
          ? formatChipHandoffPrompt(selectedCoworker.name, selectedIntent ?? 'Ask', cmdQuery)
          : '';
        if (prompt) void launchPrompt(prompt, selectedCoworker.id);
      } else if (e.key === 'Enter') {
        e.preventDefault();
        if (mentionMatches[0] && /(?:^|\s)@[A-Za-z0-9_ -]*$/.test(cmdQuery)) {
          setCmdQuery((prev) =>
            prev.replace(/(?:^|\s)@([A-Za-z0-9_ -]*)$/, (m, _g, offset) =>
              `${offset > 0 && m.startsWith(' ') ? ' ' : ''}@${mentionMatches[0].name} `,
            ),
          );
          return;
        }
        const handoff = parseCoworkerHandoff(cmdQuery, contacts);
        if (handoff && handoff.prompt) {
          void launchPrompt(cmdQuery, handoff.botId);
          return;
        }
        if (hubNavActions[activeIndex]) {
          hubNavActions[activeIndex]();
          return;
        }
        if (cmdQuery.trim()) {
          void launchPrompt(
            formatChipHandoffPrompt(selectedCoworker.name, selectedIntent ?? 'Ask', cmdQuery),
            selectedCoworker.id,
          );
        }
      } else if (e.key === 'Escape') {
        e.preventDefault();
        closeOverlayMenus();
      }
    },
    [
      hubNavActions,
      scrollHubItemIntoView,
      activeIndex,
      contacts,
      selectedCoworker.id,
      selectedCoworker.name,
      selectedIntent,
      cmdQuery,
      mentionMatches,
      launchPrompt,
      closeOverlayMenus,
    ],
  );

  const shellClasses = [
    'island-shell',
    `island-shell--${resolved.visual}`,
    compact ? 'island-shell--interactive' : '',
    pulse ? 'island-pulse-once' : '',
    edgeGlow === 'green' ? 'island-edge-glow--green' : '',
    edgeGlow === 'red' ? 'island-edge-glow--red' : '',
  ]
    .filter(Boolean)
    .join(' ');

  if (resolved.hidden && !resolved.forceVisible) {
    return (
      <div
        className="island-shell island-shell--idle"
        style={{ opacity: 0, pointerEvents: 'none' }}
        data-testid="notch-window"
        data-visual="idle"
        data-backdrop={backdrop}
        aria-hidden="true"
      />
    );
  }

  return (
    <>
      <div
        className={shellClasses}
        data-testid="notch-window"
        data-visual={resolved.visual}
        data-backdrop={backdrop}
        role="region"
        aria-label={`Sovereign Island, ${resolved.visual}`}
        style={{
          width: resolved.size.w,
          ...(resolved.visual === 'hub' ? { height: hubRenderHeight } : { minHeight: resolved.size.h }),
        }}
        onMouseEnter={onShellMouseEnter}
        onMouseLeave={onShellMouseLeave}
        onDragOver={onShellDragOver}
        onDragLeave={onShellDragLeave}
        onDrop={(e) => handleDropOnCoworker(e)}
        onContextMenu={onShellContextMenu}
        onKeyDown={resolved.visual === 'needs-you-card' || resolved.visual === 'needs-you' ? onApprovalKey : undefined}
      >
        {/* Polite live region for status announcements */}
        <span
          aria-live="polite"
          style={{
            position: 'absolute',
            width: 1,
            height: 1,
            overflow: 'hidden',
            clipPath: 'inset(50%)',
          }}
        >
          {liveStatusMsg}
        </span>

        {/* IDLE (120x32, leading/trailing split, ZERO text) */}
        {resolved.visual === 'idle' && (
          <button
            type="button"
            className="island-row"
            data-testid="notch-idle-pill"
            aria-label={
              netDot === 'red'
                ? 'Network attention required, open Sovereign Hub'
                : pending
                  ? 'Approval waiting, open Sovereign Hub'
                  : 'Open Sovereign Hub'
            }
            style={{ background: 'transparent', border: 'none', color: 'inherit', cursor: 'pointer' }}
            onClick={() => setHubOpen(true)}
          >
            <span className="island-leading">
              <span className="island-idle-avatar" aria-hidden="true">
                <MaosVisi
                  mood={pending ? 'needsYou' : 'idle'}
                  feelingOverride={!pending && idleHovered ? 'curious' : null}
                  framing="face"
                  coworkerId="lead"
                  sizeHint={24}
                  forceLive
                  preferSnapshot={false}
                  interactive
                  freeLife
                  label="Sovereign"
                  style={{ width: 24, height: 24 }}
                  fallback={<span className="notch-mark" aria-hidden="true">◆</span>}
                />
              </span>
              {pending && <span className="notch-needs" aria-label="Approval waiting">1</span>}
            </span>
            <span className="island-trailing">
              {countdownSecs !== null && (
                <span className="island-sublabel" data-testid="notch-routine-countdown" aria-label={`Routine in ${countdownSecs} seconds`}>
                  {countdownSecs}s
                </span>
              )}
              <span
                className={`notch-dot notch-dot--${netDot}`}
                title={netDot === 'green' ? 'on-device · 0 external · audited' : 'network attention'}
                aria-label={netDot === 'red' ? 'Privacy alert' : netDot}
                onClick={
                  netDot === 'red'
                    ? (e) => {
                        e.stopPropagation();
                        void emitMainAction({ action: 'open-view', view: 'monitor' });
                      }
                    : undefined
                }
              />
            </span>
          </button>
        )}

        {/* WORKING (230x36, avatar + step leading, 2px SVG ring + 0:12 trailing) */}
        {resolved.visual === 'working' && activeRun && (
          <button
            type="button"
            className="island-row"
            data-testid="notch-working"
            aria-label={`Working: ${activeRun.coworkerName ?? 'Coworker'} ${activeRun.stepLabel ?? ''}, open Hub`}
            style={{ background: 'transparent', border: 'none', color: 'inherit', cursor: 'pointer' }}
            onClick={() => {
              setPeekOpen(false);
              setHubOpen(true);
            }}
          >
            <span className="island-leading">
              <span className={`island-avatar${isStreaming ? ' island-avatar-orbit' : ''}`} aria-hidden="true">
                <MaosVisi
                  mood="working"
                  form="ball"
                  framing="face"
                  coworkerId={activeRun.botId ?? 'lead'}
                  sizeHint={22}
                  forceLive
                  preferSnapshot={false}
                  label=""
                  style={{ width: 22, height: 22 }}
                  fallback={initialsForName(activeRun.coworkerName ?? 'Ring')}
                />
              </span>
              <span className="island-label">{activeRun.stepLabel || activeRun.coworkerName || 'Working…'}</span>
            </span>
            <span className="island-trailing">
              <span className="island-ring-progress" aria-hidden="true">
                <svg viewBox="0 0 18 18">
                  <circle className="island-ring-track" cx="9" cy="9" r={SVG_RING_RADIUS} />
                  <circle
                    className="island-ring-fill"
                    cx="9"
                    cy="9"
                    r={SVG_RING_RADIUS}
                    strokeDasharray={SVG_RING_CIRCUMFERENCE}
                    strokeDashoffset={stepDashOffset}
                  />
                </svg>
              </span>
              {typeof activeRun.startedAtMs === 'number' && (
                <span className="island-sublabel" aria-label="Elapsed time">
                  {formatElapsedClock(activeRun.startedAtMs, nowMs)}
                </span>
              )}
            </span>
          </button>
        )}

        {/* MULTI-WORKING (230x36, stacked coworker avatars + count + ring) */}
        {resolved.visual === 'multi-working' && activeRun && (
          <button
            type="button"
            className="island-row"
            data-testid="notch-multi-working"
            aria-label={`${resolved.activeCount} coworkers active, open Hub`}
            style={{ background: 'transparent', border: 'none', color: 'inherit', cursor: 'pointer' }}
            onClick={() => {
              setPeekOpen(false);
              setHubOpen(true);
            }}
          >
            <span className="island-leading">
              <span className="island-avatar-stack" aria-hidden="true">
                <span className={`island-avatar${isStreaming ? ' island-avatar-orbit' : ''}`}>
                  <MaosVisi
                    mood="working"
                    form="ball"
                    framing="face"
                    coworkerId={activeRun.botId ?? 'lead'}
                    sizeHint={22}
                    forceLive
                    preferSnapshot={false}
                    label=""
                    style={{ width: 22, height: 22 }}
                    fallback={initialsForName(activeRun.coworkerName ?? 'R1')}
                  />
                </span>
                {secondaryRun && (
                  <span className="island-avatar">{initialsForName(secondaryRun.coworkerName ?? 'R2')}</span>
                )}
              </span>
              <span className="island-label">{resolved.activeCount} active</span>
            </span>
            <span className="island-trailing">
              <span className="island-ring-progress" aria-hidden="true">
                <svg viewBox="0 0 18 18">
                  <circle className="island-ring-track" cx="9" cy="9" r={SVG_RING_RADIUS} />
                  <circle
                    className="island-ring-fill"
                    cx="9"
                    cy="9"
                    r={SVG_RING_RADIUS}
                    strokeDasharray={SVG_RING_CIRCUMFERENCE}
                    strokeDashoffset={stepDashOffset}
                  />
                </svg>
              </span>
              {badge > 0 && <span className="notch-badge">+{badge}</span>}
            </span>
          </button>
        )}

        {/* NEEDS-YOU COMPACT (260x36, etiquette kept compact while user active elsewhere) */}
        {resolved.visual === 'needs-you' && pending && (
          <button
            type="button"
            className="island-row"
            data-testid="notch-needs-compact"
            aria-label={`Needs your decision: ${pending.summary}`}
            style={{ background: 'transparent', border: 'none', color: 'inherit', cursor: 'pointer' }}
            onClick={() => setForceExpandApprovalId(pending.id)}
          >
            <span className="island-leading">
              <span className="island-avatar" aria-hidden="true">
                <MaosVisi
                  mood="needsYou"
                  framing="face"
                  coworkerId="lead"
                  sizeHint={20}
                  preferSnapshot
                  label=""
                  style={{ width: 20, height: 20 }}
                  fallback={initialsForName(pending.coworkerName ?? 'R')}
                />
              </span>
              <span className="island-label">{pending.summary}</span>
            </span>
            <span className="island-trailing">
              <span className="island-timeout-ring" aria-hidden="true">
                <svg viewBox="0 0 18 18">
                  <circle className="island-ring-track" cx="9" cy="9" r={SVG_RING_RADIUS} />
                  <circle
                    className="island-ring-fill"
                    cx="9"
                    cy="9"
                    r={SVG_RING_RADIUS}
                    strokeDasharray={SVG_RING_CIRCUMFERENCE}
                    strokeDashoffset={timeoutDashOffset}
                  />
                </svg>
              </span>
              <span className="notch-needs">Needs you</span>
            </span>
          </button>
        )}

        {/* NEEDS-YOU CARD (400x176, approval card + inline question isolation) */}
        {resolved.visual === 'needs-you-card' && pending && (
          <div
            className="island-hub"
            role="alertdialog"
            aria-label={`Approval required: ${pending.tool}`}
            data-testid="notch-approval-card"
            tabIndex={-1}
          >
            <div className="notch-approval-head">
              <MaosVisi
                mood="needsYou"
                framing="face"
                coworkerId="lead"
                sizeHint={28}
                label="Sovereign"
                style={{ width: 28, height: 28 }}
                fallback={<span className="notch-mark" aria-hidden="true">◆</span>}
              />
              <strong>
                {strictEmail ? 'Send email — leaves this computer' : `Approve · ${pending.tool.replace(/_/g, ' ')}`}
              </strong>
              <span className="island-trailing">
                <span className="island-timeout-ring" aria-label="Approval timeout indicator">
                  <svg viewBox="0 0 18 18">
                    <circle className="island-ring-track" cx="9" cy="9" r={SVG_RING_RADIUS} />
                    <circle
                      className="island-ring-fill"
                      cx="9"
                      cy="9"
                      r={SVG_RING_RADIUS}
                      strokeDasharray={SVG_RING_CIRCUMFERENCE}
                      strokeDashoffset={timeoutDashOffset}
                    />
                  </svg>
                </span>
                {badge > 0 && <span className="notch-badge">+{badge}</span>}
              </span>
            </div>

            <div className="notch-approval-summary">{pending.summary}</div>

            <div className="notch-approval-actions">
              {actions.includes('allow') && (
                <button
                  type="button"
                  className="notch-btn notch-btn-primary"
                  disabled={busy}
                  onClick={() => void decide(true)}
                  data-testid="notch-allow"
                  aria-label="Allow (Enter)"
                >
                  Allow
                </button>
              )}
              {actions.includes('send') && (
                <button
                  type="button"
                  className="notch-btn notch-btn-primary"
                  disabled={busy}
                  onClick={() => void decide(true)}
                  data-testid="notch-send"
                  aria-label="Send (Enter)"
                >
                  Send
                </button>
              )}
              {actions.includes('deny') && !strictEmail && (
                <button
                  type="button"
                  className="notch-btn"
                  disabled={busy}
                  onClick={() => void decide(false)}
                  data-testid="notch-deny"
                  aria-label="Deny"
                >
                  Deny
                </button>
              )}
              {actions.includes('keep-draft') && (
                <button
                  type="button"
                  className="notch-btn"
                  disabled={busy}
                  onClick={() => void decide(false)}
                  data-testid="notch-keep-draft"
                  aria-label="Keep draft"
                >
                  Keep draft
                </button>
              )}
              {actions.includes('edit') && (
                <button
                  type="button"
                  className="notch-btn"
                  disabled={busy}
                  onClick={() => setHubOpen(true)}
                  data-testid="notch-edit"
                  aria-label="Edit before sending"
                >
                  Edit
                </button>
              )}
              <button
                type="button"
                className="notch-btn notch-btn-quiet"
                onClick={() => {
                  const target = pendingRunId ? `ring/${pendingRunId}` : 'ring';
                  void emitMainAction({ action: 'open-view', view: target });
                }}
                data-testid="notch-open"
                aria-label="Open in main app"
              >
                Open
              </button>
            </div>

            {pendingQuestion && (
              <div className="island-section" data-testid="notch-inline-question">
                <div className="island-section-title">{pendingQuestion.coworkerName} asks</div>
                <div className="island-cmd-row">
                  <input
                    type="text"
                    data-testid="notch-question-input"
                    value={questionDraft}
                    onChange={(e) => setQuestionDraft(e.target.value)}
                    placeholder={pendingQuestion.question}
                    aria-label="Reply to coworker question"
                    style={{
                      background: 'transparent',
                      color: 'var(--island-text)',
                      border: 'none',
                      boxShadow: 'none',
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault();
                        e.stopPropagation();
                        void submitQuestionReply();
                      }
                    }}
                  />
                  <button
                    type="button"
                    className="notch-btn"
                    disabled={busy || !questionDraft.trim()}
                    onClick={() => void submitQuestionReply()}
                    data-testid="notch-question-reply-btn"
                  >
                    Reply
                  </button>
                </div>
              </div>
            )}

            <div className="notch-hint">Enter = primary · Esc = collapse (never denies)</div>
            {error && <div className="notch-error" role="alert">{error}</div>}
          </div>
        )}

        {/* DONE (260x36, 5s auto-collapse + plain-line markdown stripping) */}
        {resolved.visual === 'done' && lastResult && (
          <div className="island-row" role="status" data-testid="notch-done">
            <span className="island-leading">
              <MaosVisi
                mood="done"
                framing="face"
                coworkerId="lead"
                sizeHint={20}
                preferSnapshot
                label=""
                style={{ width: 20, height: 20 }}
                fallback={<span className="notch-dot notch-dot--green" aria-hidden="true" />}
              />
              <span className="island-label">{stripMarkdownOneLine(lastResult.text, 64)}</span>
            </span>
            <span className="island-trailing">
              <button
                type="button"
                className="notch-btn notch-btn-quiet"
                onClick={() => {
                  try {
                    void navigator.clipboard?.writeText(lastResult.text);
                  } catch {
                    // ignore
                  }
                }}
                data-testid="notch-copy"
                aria-label="Copy summary"
              >
                Copy
              </button>
              <button
                type="button"
                className="notch-btn notch-btn-quiet"
                onClick={() => void emitMainAction({ action: 'open-view', view: 'ring' })}
                data-testid="notch-open-chat"
                aria-label="Open coworkers"
              >
                Open
              </button>
            </span>
          </div>
        )}

        {/* FAILED (290x36, persistent until hover+dismiss or retry) */}
        {resolved.visual === 'failed' && lastResult && (
          <div className="island-row" role="alert" data-testid="notch-failed">
            <span className="island-leading">
              <span className="notch-dot notch-dot--red" aria-hidden="true" />
              <span className="island-label">
                {stripMarkdownOneLine(lastResult.failureReason ?? lastResult.text, 56)}
              </span>
            </span>
            <span className="island-trailing">
              <button
                type="button"
                className="notch-btn"
                onClick={() => {
                  setFailedDismissed(true);
                  setHubOpen(true);
                }}
                data-testid="notch-retry"
              >
                Retry
              </button>
              <button
                type="button"
                className="notch-btn notch-btn-quiet"
                onClick={() => setFailedDismissed(true)}
                data-testid="notch-dismiss-failed"
                aria-label="Dismiss failure"
              >
                ×
              </button>
            </span>
          </div>
        )}

        {/* PEEK (300x68, opens after 400ms hover; shows streaming tail or actions + draggable artifact chip) */}
        {resolved.visual === 'peek' && (
          <div className="island-peek" data-testid="notch-peek">
            <div className="island-row" style={{ padding: 0, minHeight: 24 }}>
              <span className="island-leading">
                <span className={`island-avatar${isStreaming ? ' island-avatar-orbit' : ''}`} aria-hidden="true">
                  {initialsForName(activeRun?.coworkerName ?? lastResult?.coworkerName ?? 'Ring')}
                </span>
                <span className="island-label">
                  {activeRun
                    ? activeRun.stepLabel || activeRun.coworkerName || 'Working…'
                    : stripMarkdownOneLine(lastResult?.text ?? 'Update', 60)}
                </span>
              </span>
              <span className="island-trailing">
                {activeRun ? (
                  <button
                    type="button"
                    className="notch-btn"
                    disabled={busy}
                    onClick={() => void stopRun(activeRun.run_id)}
                    aria-label="Stop active task"
                  >
                    Stop
                  </button>
                ) : (
                  <>
                    {doneActions.includes('retry') ? (
                      <button
                        type="button"
                        className="notch-btn notch-btn-primary"
                        onClick={() => {
                          setPeekOpen(false);
                          setFailedDismissed(true);
                          setHubOpen(true);
                        }}
                        data-testid="notch-retry"
                      >
                        Retry
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="notch-btn"
                        onClick={() => void emitMainAction({ action: 'open-view', view: 'ring' })}
                        data-testid="notch-open-file"
                      >
                        Open
                      </button>
                    )}
                    {lastResult?.status === 'failed' && (
                      <button
                        type="button"
                        className="notch-btn notch-btn-quiet"
                        onClick={() => {
                          setFailedDismissed(true);
                          setPeekOpen(false);
                        }}
                        aria-label="Dismiss"
                      >
                        ×
                      </button>
                    )}
                  </>
                )}
              </span>
            </div>

            {streamTail ? (
              <div className="island-stream-tail" data-testid="notch-stream-tail">
                {streamTail}
              </div>
            ) : lastArtifact ? (
              <div className="island-chips-row">
                <span
                  className="notch-chip notch-chip--drag"
                  role="button"
                  tabIndex={0}
                  draggable={false}
                  onPointerDown={(e) => startArtifactPointerDrag(e, lastArtifact)}
                  title="Drag file onto Desktop or any app"
                  data-testid="notch-artifact-drag-chip"
                >
                  <span className="notch-chip-grip" aria-hidden="true">⋮⋮</span>
                  {lastArtifact.name}
                </span>
              </div>
            ) : (
              <div className="island-stream-tail">
                {secondaryRun
                  ? `Also active: ${secondaryRun.coworkerName ?? 'Coworker'}`
                  : activeRun?.startedAtMs !== undefined
                    ? `Running · ${formatElapsedClock(activeRun.startedAtMs, nowMs)}`
                    : stripMarkdownOneLine(lastResult?.text ?? '', 80)}
              </div>
            )}
          </div>
        )}

        {/* DROP (360x112, coworker drop targets) */}
        {resolved.visual === 'drop' && (
          <div className="island-drop" data-testid="notch-drop">
            <div>Drop files to send to a coworker</div>
            <div className="island-chips-row">
              {contacts.slice(0, 4).map((c) => (
                <button
                  key={c.id}
                  type="button"
                  className="island-clipboard-chip"
                  onDragOver={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                  }}
                  onDrop={(e) => handleDropOnCoworker(e, c.id, c.name)}
                >
                  <span className="island-avatar" aria-hidden="true">{initialsForName(c.name)}</span>
                  <span>{c.name}</span>
                </button>
              ))}
            </div>
          </div>
        )}

        {/* HUB (440x[280..440], <100ms open, pinned header+footer, single middle scroll, exact section order) */}
        {resolved.visual === 'hub' && (() => {
          const suggestionsOffset = 0;
          const paletteOffset = !cmdQuery.trim() ? smartSuggestions.length : 0;
          const recentOffset = paletteOffset + visiblePalette.length;
          const showNeedsYou = Boolean(pending || pendingQuestion);
          const showWorking = activeRuns.length > 0;
          const showSuggestions = !cmdQuery.trim() && smartSuggestions.length > 0;
          const showJumpActions = visiblePalette.length > 0;
          const showRecent = !cmdQuery.trim() && recentHubItems.length > 0;

          return (
          <div className="island-hub" data-testid="notch-hub">
            <div className="island-hub-header">
              <div className="island-cmd-row">
                <span className="island-cmd-glyph" aria-hidden="true">⌕</span>
                <input
                  id="notch-handoff-input"
                  ref={cmdInputRef}
                  data-testid="notch-handoff-input"
                  value={cmdQuery}
                  onChange={(e) => setCmdQuery(e.target.value)}
                  onKeyDown={onHubKeyDown}
                  placeholder={
                    selectedIntent
                      ? `${selectedIntent} with ${selectedCoworker.name}…`
                      : `Search or ask ${selectedCoworker.name}…`
                  }
                  aria-label="Sovereign Hub command and handoff input"
                />
                {cmdQuery && (
                  <button
                    type="button"
                    className="notch-btn notch-btn-quiet island-clear-btn"
                    onClick={() => {
                      setCmdQuery('');
                      cmdInputRef.current?.focus();
                    }}
                    aria-label="Clear search"
                  >
                    ×
                  </button>
                )}
                <button
                  type="button"
                  className="notch-btn notch-btn-primary island-send-btn"
                  disabled={busy || !cmdQuery.trim()}
                  onClick={() =>
                    void launchPrompt(
                      parseCoworkerHandoff(cmdQuery, contacts)
                        ? cmdQuery
                        : formatChipHandoffPrompt(selectedCoworker.name, selectedIntent ?? 'Ask', cmdQuery),
                      selectedCoworker.id,
                    )
                  }
                  data-testid="notch-hub-send"
                  aria-label="Send to coworker"
                >
                  Send
                </button>
                <button
                  type="button"
                  className="notch-btn notch-btn-quiet island-esc-btn"
                  onClick={closeOverlayMenus}
                  aria-label="Close Hub (Esc)"
                >
                  Esc
                </button>
              </div>

              {/* Row 1: Coworkers (never mixed with intents) */}
              <div className="island-chips-row island-chips-row--coworkers" role="group" aria-label="Coworkers">
                {contacts.slice(0, 4).map((c) => {
                  const selected = c.id === selectedCoworker.id;
                  return (
                    <button
                      key={c.id}
                      type="button"
                      className={`island-pill-chip${selected ? ' is-active' : ''}`}
                      aria-pressed={selected}
                      onClick={() => {
                        setSelectedCoworkerId(c.id);
                        const existing = parseCoworkerHandoff(cmdQuery, contacts);
                        if (existing) {
                          setCmdQuery(
                            existing.prompt
                              ? `@${c.name} ${existing.prompt}`
                              : `@${c.name} `,
                          );
                        }
                        cmdInputRef.current?.focus();
                      }}
                      data-testid={`notch-cw-chip-${c.id}`}
                    >
                      <span className="island-avatar island-avatar--chip" aria-hidden="true">
                        {initialsForName(c.name)}
                      </span>
                      <span className="island-pill-chip-label">{c.name}</span>
                    </button>
                  );
                })}
              </div>

              {/* Row 2: Intents + optional Clipboard chip */}
              <div className="island-chips-row island-chips-row--intents" role="group" aria-label="Quick intents">
                {INTENT_CHIPS.map((chip) => {
                  const active = selectedIntent === chip;
                  return (
                    <button
                      key={chip}
                      type="button"
                      className={`island-intent-chip${active ? ' is-active' : ''}`}
                      aria-pressed={active}
                      onClick={() => {
                        const next = active ? null : chip;
                        setSelectedIntent(next);
                        if (next && cmdQuery.trim()) {
                          const existing = parseCoworkerHandoff(cmdQuery, contacts);
                          const body = existing ? existing.prompt : cmdQuery.trim();
                          const cleaned = body.replace(/^(Summarize|Extract|Draft|Ask):\s*/i, '');
                          if (cleaned) {
                            setCmdQuery(
                              formatChipHandoffPrompt(
                                existing ? existing.botName : selectedCoworker.name,
                                next,
                                cleaned,
                              ),
                            );
                          }
                        }
                        cmdInputRef.current?.focus();
                      }}
                      data-testid={`notch-intent-${chip.toLowerCase()}`}
                    >
                      {chip}
                    </button>
                  );
                })}
                {notchPrefs.showClipboardChip && clipboardInfo && clipboardInfo.totalChars > 0 && (
                  <button
                    type="button"
                    className="island-clipboard-chip"
                    data-testid="notch-clipboard-chip"
                    onClick={() => {
                      const snippet = clipboardInfo.text.slice(0, 400);
                      setCmdQuery(
                        formatChipHandoffPrompt(selectedCoworker.name, selectedIntent ?? 'Summarize', snippet),
                      );
                      cmdInputRef.current?.focus();
                    }}
                  >
                    Clipboard · {clipboardInfo.totalChars}
                  </button>
                )}
              </div>

              {mentionMatches.length > 0 && (
                <div className="notch-mentions" role="listbox" aria-label="Coworker autocomplete">
                  {mentionMatches.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      role="option"
                      aria-selected={false}
                      className="notch-mention-opt"
                      onClick={() =>
                        setCmdQuery((prev) =>
                          prev.replace(/(?:^|\s)@([A-Za-z0-9_ -]*)$/, (m, _g, offset) =>
                            `${offset > 0 && m.startsWith(' ') ? ' ' : ''}@${c.name} `,
                          ),
                        )
                      }
                    >
                      @{c.name}
                    </button>
                  ))}
                </div>
              )}

              {attachments.length > 0 && (
                <div className="notch-attachments" aria-label="Attached files">
                  {attachments.map((a) => (
                    <span key={a} className="notch-chip">
                      {a}
                      <button
                        type="button"
                        aria-label={`Remove ${a}`}
                        onClick={() => setAttachments((p) => p.filter((x) => x !== a))}
                      >
                        ×
                      </button>
                    </span>
                  ))}
                </div>
              )}
            </div>

            <div
              ref={hubScrollRef}
              className="island-hub-scroll"
              data-testid="notch-hub-scroll"
              role="listbox"
              aria-label="Hub sections and quick jumps"
            >
              {/* 1. Needs you */}
              {showNeedsYou && (
                <div className="island-section" data-testid="notch-section-needs-you">
                  <div className="island-section-title">Needs you</div>
                  {pending && (
                    <div className="island-hub-item">
                      <span className="island-label">{pending.summary}</span>
                      <span className="island-trailing">
                        <button
                          type="button"
                          className="notch-btn notch-btn-primary"
                          disabled={busy}
                          onClick={() => void decide(true)}
                        >
                          {strictEmail ? 'Send' : 'Allow'}
                        </button>
                        <button
                          type="button"
                          className="notch-btn"
                          disabled={busy}
                          onClick={() => void decide(false)}
                        >
                          {strictEmail ? 'Keep draft' : 'Deny'}
                        </button>
                      </span>
                    </div>
                  )}
                  {pendingQuestion && (
                    <div data-testid="notch-hub-question">
                      <div className="island-sublabel" style={{ marginBottom: 4 }}>
                        {pendingQuestion.coworkerName} asks: {pendingQuestion.question}
                      </div>
                      <div className="island-cmd-row">
                        <input
                          type="text"
                          value={questionDraft}
                          onChange={(e) => setQuestionDraft(e.target.value)}
                          placeholder="Reply to coworker…"
                          aria-label="Reply to coworker question"
                          style={{
                            background: 'transparent',
                            color: 'var(--island-text)',
                            border: 'none',
                            boxShadow: 'none',
                          }}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') {
                              e.preventDefault();
                              void submitQuestionReply();
                            }
                          }}
                        />
                        <button
                          type="button"
                          className="notch-btn"
                          disabled={busy || !questionDraft.trim()}
                          onClick={() => void submitQuestionReply()}
                        >
                          Reply
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}

              {/* 2. Working */}
              {showWorking && (
                <div className="island-section" data-testid="notch-section-working">
                  <div className="island-section-title">Working</div>
                  {activeRuns.slice(0, 3).map((r) => (
                    <div key={r.run_id} className="island-hub-item">
                      <span className="island-label">
                        {notchRunsMemo.find((n) => n.run_id === r.run_id)?.stepLabel ??
                          stripMarkdownOneLine(r.prompt, 54)}
                      </span>
                      <button
                        type="button"
                        className="notch-btn"
                        disabled={busy}
                        onClick={() => void stopRun(r.run_id)}
                        aria-label={`Stop ${stripMarkdownOneLine(r.prompt, 24)}`}
                      >
                        Stop
                      </button>
                    </div>
                  ))}
                </div>
              )}

              {/* 3. Suggestions */}
              {showSuggestions && (
                <div className="island-section" data-testid="notch-section-suggestions">
                  <div className="island-section-title">Suggestions</div>
                  <div className="island-suggestions">
                    {smartSuggestions.map((s, sIdx) => {
                      const hubIdx = suggestionsOffset + sIdx;
                      return (
                        <button
                          key={s.id}
                          type="button"
                          role="option"
                          data-hub-idx={hubIdx}
                          aria-selected={hubIdx === activeIndex}
                          className="island-hub-item"
                          onMouseEnter={() => setActiveIndex(hubIdx)}
                          onClick={() => {
                            if (s.prompt) {
                              void launchPrompt(s.prompt, selectedCoworker.id);
                            } else if (s.targetView) {
                              navigateAndClose({ action: 'open-view', view: s.targetView });
                            }
                          }}
                        >
                          <span className="island-label">{s.label}</span>
                          <span className="island-sublabel">{s.actionLabel}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}

              {/* 4. Jump & Actions */}
              {showJumpActions && (
                <div className="island-section" data-testid="notch-section-jump-actions">
                  <div className="island-section-title">{cmdQuery.trim() ? 'Matches' : 'Jump & Actions'}</div>
                  <div className="island-cmd-list">
                    {visiblePalette.map((item, idx) => {
                      const hubIdx = paletteOffset + idx;
                      return (
                        <button
                          key={item.id}
                          type="button"
                          role="option"
                          data-hub-idx={hubIdx}
                          aria-selected={hubIdx === activeIndex}
                          className="island-hub-item"
                          onMouseEnter={() => setActiveIndex(hubIdx)}
                          onClick={() => item.run()}
                        >
                          <span className="island-label">{item.label}</span>
                          {item.hint && <span className="island-sublabel">{item.hint}</span>}
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}

              {/* 4b. Draggable Artifacts (.docx / deliverables) */}
              {!cmdQuery.trim() && hubArtifacts.length > 0 && (
                <div className="island-section" data-testid="notch-section-artifacts">
                  <div className="island-section-title">Artifacts (drag out)</div>
                  <div className="island-chips-row">
                    {hubArtifacts.map((art) => (
                      <span
                        key={art.id}
                        className="notch-chip notch-chip--drag"
                        role="button"
                        tabIndex={0}
                        draggable={false}
                        onPointerDown={(e) => startArtifactPointerDrag(e, art)}
                        title={`Drag ${art.name} to Desktop or another app`}
                        data-testid="notch-hub-artifact-chip"
                      >
                        <span className="notch-chip-grip" aria-hidden="true">⋮⋮</span>
                        {art.name}
                      </span>
                    ))}
                  </div>
                </div>
              )}

              {/* 5. Recent */}
              {showRecent && (
                <div className="island-section" data-testid="notch-section-recent">
                  <div className="island-section-title">Recent</div>
                  {recentHubItems.map((rec, rIdx) => {
                    const hubIdx = recentOffset + rIdx;
                    return (
                      <button
                        key={rec.id}
                        type="button"
                        role="option"
                        data-hub-idx={hubIdx}
                        aria-selected={hubIdx === activeIndex}
                        className="island-hub-item"
                        onMouseEnter={() => setActiveIndex(hubIdx)}
                        onClick={() => {
                          navigateAndClose({
                            action: 'select-thread',
                            threadId: rec.threadId,
                            botId: rec.botId,
                          });
                        }}
                      >
                        <span className="island-label">{rec.label}</span>
                        <span className="island-sublabel">{rec.hint}</span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            {error && <div className="notch-error" role="alert">{error}</div>}

            <div className="island-footer" data-testid="notch-hub-footer">
              <span className="island-leading" style={{ gap: 6 }}>
                <span className={`notch-dot notch-dot--${netDot}`} aria-hidden="true" />
                <span>
                  {netDot === 'green' ? 'on-device' : netDot === 'red' ? 'network alert' : 'check monitor'}
                </span>
                {status?.model_resident && <span>· {status.model_resident}</span>}
                {countdownSecs !== null && <span>· next {countdownSecs}s</span>}
              </span>
              <span className="island-sublabel">↑↓ · Enter · Tab · Esc</span>
            </div>
          </div>
          );
        })()}
      </div>

      {/* Context menu (Open app, Pause/Resume routines, Hide for 1h, Settings) */}
      {contextMenu && (
        <div
          className="island-context-menu"
          role="menu"
          aria-label="Sovereign Island menu"
          data-testid="notch-context-menu"
          style={{ position: 'fixed', left: contextMenu.x, top: contextMenu.y, zIndex: 100 }}
        >
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null);
              void emitMainAction({ action: 'open-view', view: 'ring' });
            }}
          >
            Open app
          </button>
          {pausedRoutineIds.length > 0 ? (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setContextMenu(null);
                commandDeps.onResumePausedRoutines();
              }}
            >
              Resume paused routines ({pausedRoutineIds.length})
            </button>
          ) : (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setContextMenu(null);
                commandDeps.onPauseAllRoutines();
              }}
            >
              Pause routines
            </button>
          )}
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null);
              setHubOpen(false);
              setPeekOpen(false);
              setHiddenUntilMs(Date.now() + 3_600_000);
            }}
          >
            Hide for 1h
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setContextMenu(null);
              void emitMainAction({ action: 'open-view', view: 'settings' });
            }}
          >
            Settings
          </button>
        </div>
      )}
    </>
  );
};

export default NotchWindow;
