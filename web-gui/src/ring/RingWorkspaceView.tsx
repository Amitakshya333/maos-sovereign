// DESIGN.md D2-D8 Coworker Workspace (#/ring, #/ring/<run_id>):
// - Resizable chat-app Contacts column (All/Unread, Search Ctrl+Shift+F /, 44px D4 avatars,
//   last message time/preview, working dots)
// - Thread header tabs per coworker ([Coworker] [thread x] [+]), Auto model popover, right-panel toggle
// - Conversation feed with centred date separators, flat assistant bubbles, teal user bubbles,
//   D3 timings (queue banner, 400ms delay, 750ms shimmering activity + working ring, 5s timer,
//   300ms stream fade + 3s bottom anchor, collapsed Steps pill with reasoning hidden inline)
// - Fixed bottom pill composer (+ attach/chips, message, accent Send -> Stop square)
// - Right panel (Overview | Files | Threads | Settings with D4 16-swatch + 5 glyph customizer)
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { downloadArtifact, fetchNetmon } from '../api/client';
import { useOptionalSession } from '../api/sessionStore';
import { ComposerModelControls } from '../components/ComposerModelControls';
import {
  AtSignIcon,
  ChevronDownIcon,
  CloseIcon,
  ChevronRightIcon,
  FilterIcon,
  PanelRightIcon,
  PlusIcon,
  SearchIcon,
  SendArrowIcon,
  StopSquareIcon,
  ThumbsDownIcon,
  ThumbsUpIcon,
} from '../components/icons';
import { Button, Card, Kbd, StatusDot, Tabs } from '../components/kit';
import { MarkdownText } from '../components/MarkdownText';
import { ApprovalCard, resolveCardLifecycleStatus } from './ApprovalCard';
import { ContextPanel } from './ContextPanel';
import {
  AVATAR_GLYPHS,
  AVATAR_SWATCHES,
  AvatarGlyphButtonIcon,
  CoworkerAvatarLiveContext,
  CoworkerAvatar,
} from './CoworkerAvatar';
import { CUSTOM_COWORKERS_KEY, type StoredCustomCoworker } from './CreateCoworkerView';
import { MaosVisi } from '../visi/MaosVisi';
import { VisiFacePicker } from '../visi/VisiFacePicker';
import {
  buildCoworkerRoster,
  buildPlainActivitySteps,
  buildSuggestionChips,
  cleanThreadTitle,
  displayNameForFilePath,
  extractMentionQuery,
  extractPathsFromText,
  filterMentionRoster,
  findPreferredChatModelId,
  formatDateSeparator,
  formatRelativeTime,
  isCoderModelId,
  parseDiveMentionTask,
  plainProgressText,
  plainToolLabel,
  type CoworkerProfile,
} from './coworkerHelpers';
import { usePinnedScroll } from '../hooks/usePinnedScroll';
import { CoworkerInspectorDrawer } from './CoworkerInspectorDrawer';
import {
  onActivateIsland,
  publishIslandState,
  publishRingStage,
  seedDisplayPrefsFromConfig,
  useDisplayPrefs,
} from './displayPrefs';
import { PlanCard } from './PlanCard';
import {
  addContact,
  clearMemoryV2,
  deleteThread,
  fetchArtifactTextPreview,
  getDiscoveryStatus,
  getMemoryV2,
  getRingConfig,
  getThreadDetail,
  getThreadFiles,
  isRingDisabled,
  listContacts,
  listRecipes,
  listRoutines,
  listRuns,
  listThreadsFiltered,
  listUndo,
  patchRoutine,
  patchThread,
  recordTelemetry,
  RingApiError,
  undoMemoryJournal,
} from './ringClient';
import type {
  AvatarGlyph,
  CardPayload,
  DomainModel,
  JournalSummary,
  MemoryChangedPayload,
  RingAgentInfo,
  RingContact,
  RingPlan,
  RingRecipe,
  RingRunSummary,
  RingThreadSummary,
  RoutineRow,
  ThreadFileItem,
} from './ringTypes';
import { useModelSelector } from './useModelSelector';
import { useRingRun } from './useRingRun';
import './ring.css';
import './coworkers.css';

const PINNED_KEY = 'maos:cw:pinned-threads';
const TITLES_KEY = 'maos:cw:thread-titles';
const HIDDEN_KEY = 'maos:cw:hidden-threads';
const ARCHIVED_KEY = 'maos:cw:archived-threads';
const UNREAD_KEY = 'maos:cw:unread-threads';
const LOOK_PREFS_KEY = 'maos:cw:avatar-looks';
const BACKUP_MODEL_KEY = 'maos:cw:backup-models';
const INSTRUCTIONS_KEY = 'maos:cw:instructions';
const LAST_BOT_KEY = 'maos:cw:last-bot';
const LAST_THREAD_KEY = 'maos:cw:last-thread';
const RIGHT_TAB_KEY = 'maos:ring:right-tab';
const PERSISTED_RIGHT_TABS = new Set<RightTab>(['overview', 'files', 'threads', 'settings']);

function readRightTab(): RightTab {
  try {
    const raw = window.localStorage.getItem(RIGHT_TAB_KEY);
    if (raw && PERSISTED_RIGHT_TABS.has(raw as RightTab)) {
      return raw as RightTab;
    }
  } catch {
    // storage optional
  }
  return 'overview';
}

function stripMarkdownSyntax(text: string): string {
  return text
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/[#>*`_~]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

// C-15: never surface a raw "Failed to fetch" — say it plainly, pair with Retry.
function friendlyFetchMessage(err: unknown, fallback: string): string {
  const msg = err instanceof Error ? err.message : '';
  if (/failed to fetch|networkerror|load failed/i.test(msg)) {
    return 'The app could not be reached. Check your connection, then try again.';
  }
  return msg || fallback;
}

const CALM_LINES = [
  'Working on it…',
  'Checking the numbers…',
  'Pulling it together…',
];

function runHashId(): string | null {
  const m = /^#\/ring\/([A-Za-z0-9_]+)\/?$/.exec(window.location.hash);
  return m ? m[1] : null;
}

function readJsonSet(key: string): Set<string> {
  try {
    const raw = window.localStorage.getItem(key);
    const arr = raw ? (JSON.parse(raw) as unknown) : [];
    return Array.isArray(arr) ? new Set(arr.filter((x): x is string => typeof x === 'string')) : new Set();
  } catch {
    return new Set();
  }
}

function writeJsonSet(key: string, set: Set<string>): void {
  try {
    window.localStorage.setItem(key, JSON.stringify([...set]));
  } catch {
    // storage optional
  }
}

function readJsonMap<T = string>(key: string): Record<string, T> {
  try {
    const raw = window.localStorage.getItem(key);
    const obj = raw ? (JSON.parse(raw) as unknown) : {};
    return obj && typeof obj === 'object' ? (obj as Record<string, T>) : {};
  } catch {
    return {};
  }
}

function writeJsonMap<T>(key: string, map: Record<string, T>): void {
  try {
    window.localStorage.setItem(key, JSON.stringify(map));
  } catch {
    // storage optional
  }
}

function planHasSideEffects(plan: RingPlan | null): boolean {
  if (!plan?.steps) return false;
  return plan.steps.some((s) => {
    if (s.effect && s.effect !== 'read') return true;
    const t = s.tool.toLowerCase();
    return /(move|write|delete|send|email|mkdir|archive|create|save|patch)/.test(t);
  });
}

function runsToFallbackThreads(runs: RingRunSummary[]): RingThreadSummary[] {
  const byThread = new Map<string, RingThreadSummary>();
  for (const r of runs) {
    const tid = r.thread_id || r.run_id;
    const existing = byThread.get(tid);
    const isActive = r.status === 'running' || r.status === 'waiting_approval';
    if (!existing) {
      byThread.set(tid, {
        thread_id: tid,
        user_id: 'local',
        title: r.prompt,
        compacted_summary: r.summary || '',
        active_run_id: isActive ? r.run_id : null,
        waiting_approval: r.status === 'waiting_approval',
        run_count: 1,
        created_at: r.created_at,
        updated_at: r.finished_at || r.created_at,
        bot_id: r.bot_id ?? 'lead',
      });
    } else {
      existing.run_count += 1;
      if (isActive && !existing.active_run_id) existing.active_run_id = r.run_id;
      if (r.status === 'waiting_approval') existing.waiting_approval = true;
    }
  }
  return [...byThread.values()];
}

function inferCoworkerIdForThread(
  thread: Pick<RingThreadSummary, 'title' | 'bot_id'>,
  roster: CoworkerProfile[],
): string {
  if (thread.bot_id && roster.some((c) => c.id === thread.bot_id)) {
    return thread.bot_id;
  }
  const m = /@([A-Za-z0-9_-]+)/.exec(thread.title);
  if (m) {
    const needle = m[1].toLowerCase();
    const hit = roster.find((c) => c.id.toLowerCase() === needle || c.name.toLowerCase() === needle);
    if (hit) return hit.id;
  }
  return roster[0]?.id ?? 'lead';
}

interface PreviewState {
  id?: string;
  name: string;
  vpath?: string;
  loading: boolean;
  text: string;
  truncated: boolean;
  error: string | null;
}

interface CardActionBtn {
  id: string;
  label: string;
  style?: string;
}

function InlineCardView({
  card,
  onAction,
}: {
  card: CardPayload;
  onAction: (cardId: string, actionId: string) => void;
}) {
  const isStrict = typeof card.payload?.tier === 'string' && card.payload.tier === 'strict';
  const lifecycle = resolveCardLifecycleStatus({
    status: card.status,
    isRoutine: Boolean(card.is_routine),
    expiresAt: card.expires_at,
  });
  const inactive = lifecycle !== 'pending';
  const rawActions = Array.isArray(card.payload?.actions) ? (card.payload.actions as CardActionBtn[]) : null;
  // C-06: an inactive (stale/cancelled) approval card offers only a local
  // Dismiss — its Allow/Deny actions must never stay clickable.
  const actions: CardActionBtn[] = inactive
    ? [{ id: 'dismiss', label: 'Dismiss' }]
    : (rawActions ??
      (card.kind === 'approval'
        ? [
            { id: 'deny', label: 'Deny', style: 'deny' },
            { id: 'allow', label: 'Allow', style: 'primary' },
          ]
        : [{ id: 'dismiss', label: 'OK' }]));

  return (
    <div role="region" aria-label={card.title} data-card-status={lifecycle}>
      <Card
        className="cw-desk-card cw-inline-card"
        header={
          <>
            <span className="cw-inline-card-title">{card.title}</span>
            {inactive && (
              <span className="cw-pill-muted">
                {lifecycle === 'denied' ? 'Expired after 24h (denied)' : 'This approval is no longer active'}
              </span>
            )}
          </>
        }
      >
        <div className="cw-desk-card-body">
          {card.body && <p className="cw-inline-card-body">{card.body}</p>}
          {actions.length > 0 && (
            <div className="cw-inline-card-actions">
              {actions.map((act) => {
                if (isStrict && /always/i.test(act.id + act.label)) return null;
                const disabled = inactive && act.id !== 'dismiss';
                return (
                  <button
                    key={act.id}
                    type="button"
                    disabled={disabled}
                    onClick={() => onAction(card.card_id, act.id)}
                    className={
                      act.style === 'primary'
                        ? 'ring-btn ring-btn-primary'
                        : act.style === 'deny'
                          ? 'ring-btn ring-btn-deny'
                          : 'ring-btn'
                    }
                  >
                    {act.label}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      </Card>
    </div>
  );
}

type RightTab = 'overview' | 'files' | 'threads' | 'settings' | 'preview';
type ContactsTab = 'all' | 'unread' | 'archived';

export function RingWorkspaceView() {
  const session = useOptionalSession();
  const authNeeded = session?.authNeeded ?? false;
  const run = useRingRun();
  const { state } = run;
  const modelSel = useModelSelector();
  const [displayPrefs] = useDisplayPrefs();
  // Coder-model tip above the composer (per-session dismiss only).
  const [coderBannerDismissed, setCoderBannerDismissed] = useState(false);
  const effectiveModelId = modelSel.selectedModelId ?? modelSel.modelResident;
  const effectiveModelIsCoder = Boolean(
    effectiveModelId &&
      (isCoderModelId(effectiveModelId) ||
        modelSel.models.find((m) => m.id === effectiveModelId)?.role === 'code'),
  );
  const preferredChatModelId = findPreferredChatModelId(modelSel.models);
  const showCoderBanner = Boolean(
    !coderBannerDismissed &&
      effectiveModelIsCoder &&
      preferredChatModelId &&
      preferredChatModelId !== effectiveModelId,
  );

  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [recipes, setRecipes] = useState<RingRecipe[]>([]);
  const [runs, setRuns] = useState<RingRunSummary[]>([]);
  const [threads, setThreads] = useState<RingThreadSummary[]>([]);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(null);
  const [threadTurns, setThreadTurns] = useState<RingRunSummary[]>([]);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(() => runHashId());
  const [activeCoworkerId, setActiveCoworkerId] = useState<string>('lead');

  // Local look overrides (D4 swatches + glyphs) & CW-06 coworker settings state
  const [lookOverrides, setLookOverrides] = useState<
    Record<string, { color?: string; glyph?: AvatarGlyph }>
  >(() => readJsonMap(LOOK_PREFS_KEY));
  const [backupModels, setBackupModels] = useState<Record<string, string>>(() =>
    readJsonMap(BACKUP_MODEL_KEY),
  );
  const [instructionsMap, setInstructionsMap] = useState<Record<string, string>>(() =>
    readJsonMap(INSTRUCTIONS_KEY),
  );
  const [instructionsOpen, setInstructionsOpen] = useState(false);
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [clearMemConfirm, setClearMemConfirm] = useState(false);
  const [coworkerMemIds, setCoworkerMemIds] = useState<Array<string | number>>([]);
  const [settingsNotice, setSettingsNotice] = useState<string | null>(null);

  // Resizable + collapsible Contacts column (Desk: 280px default)
  const [contactsWidth, setContactsWidth] = useState<number>(280);
  const [contactsCollapsed, setContactsCollapsed] = useState<boolean>(
    () => typeof window !== 'undefined' && window.innerWidth <= 900,
  );
  const [contactsTab, setContactsTab] = useState<ContactsTab>('all');
  const [searchQuery, setSearchQuery] = useState('');
  const [filterWorkingOnly, setFilterWorkingOnly] = useState(false);

  // Thread state persistence
  const [pinnedIds, setPinnedIds] = useState<Set<string>>(() => readJsonSet(PINNED_KEY));
  const [archivedIds, setArchivedIds] = useState<Set<string>>(() => readJsonSet(ARCHIVED_KEY));
  const [customTitles, setCustomTitles] = useState<Record<string, string>>(() => readJsonMap(TITLES_KEY));
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [confirmDeleteThreadId, setConfirmDeleteThreadId] = useState<string | null>(null);
  const [hiddenIds, setHiddenIds] = useState<Set<string>>(() => readJsonSet(HIDDEN_KEY));
  const [unreadIds, setUnreadIds] = useState<Set<string>>(() => readJsonSet(UNREAD_KEY));
  const [threadsLoading, setThreadsLoading] = useState(false);
  const [threadsSearchError, setThreadsSearchError] = useState<string | null>(null);
  const [searchedThreads, setSearchedThreads] = useState<RingThreadSummary[] | null>(null);

  // Right panel + Inspector + Create Coworker placeholder
  const [rightOpen, setRightOpen] = useState<boolean>(
    () => typeof window === 'undefined' || window.innerWidth > 1060,
  );
  const [rightTab, setRightTab] = useState<RightTab>(() => readRightTab());
  useEffect(() => {
    if (!PERSISTED_RIGHT_TABS.has(rightTab)) return;
    try {
      window.localStorage.setItem(RIGHT_TAB_KEY, rightTab);
    } catch {
      // storage optional
    }
  }, [rightTab]);
  const [previewExpanded, setPreviewExpanded] = useState<boolean>(false);
  const [filesSearch, setFilesSearch] = useState('');
  const [filesSort, setFilesSort] = useState<'recent' | 'name'>('recent');
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
  const [maxVisibleTabs, setMaxVisibleTabs] = useState<number>(2);
  const [tabsOverflowOpen, setTabsOverflowOpen] = useState<boolean>(false);

  // Steps pill expansion + failed step error disclosure (D3)
  const [stepsExpanded, setStepsExpanded] = useState(false);
  const [shownStepErrors, setShownStepErrors] = useState<Set<string>>(new Set());
  const [editable, setEditable] = useState(false);

  // Composer + queued prompt (D3 #1)
  const [instruction, setInstruction] = useState('');
  // Up/Down in an empty box walks through what was sent before.
  const sentRef = useRef<string[]>([]);
  const [recallIndex, setRecallIndex] = useState<number | null>(null);
  const [slashIndex, setSlashIndex] = useState(0);
  const [queuedPrompt, setQueuedPrompt] = useState<{ text: string; attachments: string[] } | null>(null);
  const [attachments, setAttachments] = useState<string[]>([]);
  const [dragOver, setDragOver] = useState(false);
  const [attachOpen, setAttachOpen] = useState(false);
  const [attachPathInput, setAttachPathInput] = useState('');
  const [mentionOpen, setMentionOpen] = useState(false);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionQuery, setMentionQuery] = useState('');

  // D3 Timing states (400ms delay, 750ms activity row, rotating calm lines, 5s timer, 3s bottom anchor)
  const [runStartMs, setRunStartMs] = useState<number | null>(null);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());

  const [availableRoots, setAvailableRoots] = useState<string[]>(['downloads', 'documents', 'desktop', 'workspace']);
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [threadFiles, setThreadFiles] = useState<ThreadFileItem[]>([]);
  const [netmon, setNetmon] = useState<{ text: string; ok: boolean } | null>(null);

  const [feedbackMap, setFeedbackMap] = useState<Record<string, 'up' | 'down'>>({});
  const [feedbackPending, setFeedbackPending] = useState<Record<string, boolean>>({});
  const [feedbackStatus, setFeedbackStatus] = useState<Record<string, 'saved' | 'error'>>({});
  const [editPromptNote, setEditPromptNote] = useState<string | null>(null);
  const [liveStatusAnnouncement, setLiveStatusAnnouncement] = useState<string>('');
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [toast, setToast] = useState<{
    id: string;
    text: string;
    journalId?: string;
    threadId?: string | null;
  } | null>(null);
  const [preview, setPreview] = useState<PreviewState | null>(null);
  const [dismissedCards, setDismissedCards] = useState<Set<string>>(new Set());
  // C-06: set the moment Stop is clicked so stale approval UI clears at once,
  // without waiting for the cancel round-trip / stream "done" event.
  const [stopRequestedRunId, setStopRequestedRunId] = useState<string | null>(null);
  const [quickContact, setQuickContact] = useState({ name: '', email: '' });
  const [quickContactMsg, setQuickContactMsg] = useState<string | null>(null);

  const [disabled, setDisabled] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  const inputRef = useRef<HTMLTextAreaElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const filePickerRef = useRef<HTMLInputElement>(null);
  const {
    containerRef: feedScrollRef,
    endRef,
    onScroll: onFeedScroll,
    isPinned: feedPinned,
    jumpToBottom: jumpFeedToBottom,
  } = usePinnedScroll<HTMLDivElement>({
    revealDeps: [state.feed.length, state.live_text, state.reply, state.done],
  });
  const tabsWrapRef = useRef<HTMLDivElement>(null);
  const tabsOverflowRef = useRef<HTMLDivElement>(null);
  const seenMemToastRef = useRef<Set<string>>(new Set());
  const resizingRef = useRef<boolean>(false);
  const initialLoadedRef = useRef<boolean>(false);

  const active = state.run_id !== null && state.terminal === null && !state.interrupted;

  // C-06: the reducer keeps `pending_approval` set after terminal events (it
  // only flags `approval_inactive`), so every surface must read this effective
  // value: one live approval, cleared immediately on Stop / terminal state.
  const stopRequested = stopRequestedRunId !== null && stopRequestedRunId === state.run_id;
  const runTerminal = Boolean(state.done) || state.terminal !== null;
  const approvalStale = stopRequested || runTerminal || state.approval_inactive;
  const effectivePendingApproval = approvalStale ? null : state.pending_approval;
  // An approval-kind card is the duplicate of the active ApprovalCard while
  // that approval is live; render/count each pending approval exactly once.
  const isApprovalCardDuplicate = (c: CardPayload) =>
    c.kind === 'approval' && c.status === 'pending' && Boolean(effectivePendingApproval);

  // Merge custom coworkers + avatar look overrides onto built roster cleanly
  const roster = useMemo(() => {
    const base = buildCoworkerRoster(agents, domain);
    let custom: StoredCustomCoworker[] = [];
    try {
      const raw = window.localStorage.getItem(CUSTOM_COWORKERS_KEY);
      custom = raw ? (JSON.parse(raw) as StoredCustomCoworker[]) : [];
    } catch {
      custom = [];
    }
    const merged = [
      ...base,
      ...custom
        .filter((c) => !base.some((b) => b.id === c.id))
        .map((c, idx) => ({
          ...c,
          colorIndex: idx % 6,
        })),
    ];
    return merged.map((c) => {
      const ov = lookOverrides[c.id];
      if (!ov) return c;
      return {
        ...c,
        avatarColor: ov.color ?? c.avatarColor,
        avatarGlyph: ov.glyph ?? c.avatarGlyph,
      };
    });
  }, [agents, domain, lookOverrides]);

  const agentNames = useMemo(() => {
    const map: Record<string, string> = {};
    for (const c of roster) map[c.id] = c.name;
    return map;
  }, [roster]);

  const activeCoworker = useMemo(
    () => roster.find((c) => c.id === activeCoworkerId) ?? roster[0],
    [activeCoworkerId, roster],
  );
  // A tagged coworker answers under their own face, not the front desk's.
  const answeringCoworker = roster.find((c) => c.id === state.bot_id) ?? activeCoworker;


  const mentionRoster = useMemo(
    () => filterMentionRoster(roster, mentionQuery),
    [roster, mentionQuery],
  );

  // D3 ticker while run active (elapsed display); scroll following is handled
  // by usePinnedScroll (pinned follow during active runs, no yank when read).
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setNowMs(Date.now()), 200);
    return () => clearInterval(t);
  }, [active]);

  useEffect(() => {
    if (active) {
      setRunStartMs((prev) => prev ?? Date.now());
    } else {
      setRunStartMs(null);
    }
  }, [active, state.done, state.reply, state.run_id]);

  // Status summary text while actively running (plain words only, no jargon!)
  const activeStepNote = useMemo(() => {
    for (let i = state.feed.length - 1; i >= 0; i--) {
      const f = state.feed[i];
      if (f.kind === 'tool' && f.status === 'running') {
        const cleanTool = plainToolLabel(f.name);
        return `${activeCoworker.name} is running ${cleanTool}…`;
      }
      if (f.kind === 'line' && f.text) return f.text;
    }
    const elapsed = runStartMs ? nowMs - runStartMs : 0;
    const calmIdx = Math.floor(elapsed / 2200) % CALM_LINES.length;
    return CALM_LINES[calmIdx];
  }, [activeCoworker.name, nowMs, runStartMs, state.feed]);

  // Publish live stage to StatusBar AND FloatingIsland snapshot
  useEffect(() => {
    const needsYouCount =
      (effectivePendingApproval ? 1 : 0) +
      state.cards.filter(
        (c) =>
          c.kind === 'approval' &&
          c.status === 'pending' &&
          !isApprovalCardDuplicate(c) &&
          resolveCardLifecycleStatus({
            status: c.status,
            isRoutine: Boolean(c.is_routine),
            expiresAt: c.expires_at,
          }) === 'pending',
      ).length;
    const activeWorker = active
      ? {
          id: activeCoworker.id,
          name: activeCoworker.name,
          initials: activeCoworker.avatar,
          color: activeCoworker.avatarColor,
          glyph: activeCoworker.avatarGlyph,
          stepLabel: effectivePendingApproval ? 'Needs you' : 'Working',
        }
      : null;

    publishIslandState({
      workingCoworker: activeWorker,
      needsYouCount,
      routineUpdates: 0,
    });

    if (!state.run_id) {
      publishRingStage(null);
    } else if (effectivePendingApproval) {
      publishRingStage({ label: 'Approval', status: 'WAITING' });
    } else if (active) {
      publishRingStage({ label: activeCoworker.name, status: 'RUNNING' });
    } else if (state.terminal === 'error' || state.done?.status === 'failed') {
      publishRingStage({ label: activeCoworker.name, status: 'FAILED' });
    } else if (state.done) {
      publishRingStage({ label: activeCoworker.name, status: 'DONE' });
    } else {
      publishRingStage(null);
    }

    return () => {
      publishRingStage(null);
    };
  }, [active, activeCoworker, effectivePendingApproval, state.cards, state.done, state.run_id, state.terminal, stopRequestedRunId]);

  const isThreadArchived = useCallback(
    (t: Pick<RingThreadSummary, 'thread_id' | 'archived'>) =>
      typeof t.archived === 'boolean' ? t.archived : archivedIds.has(t.thread_id),
    [archivedIds],
  );

  const isThreadPinned = useCallback(
    (t: Pick<RingThreadSummary, 'thread_id' | 'pinned'>) =>
      typeof t.pinned === 'boolean' ? t.pinned : pinnedIds.has(t.thread_id),
    [pinnedIds],
  );

  const refreshLists = useCallback(async () => {
    const [r, t] = await Promise.all([
      listRuns(50),
      listThreadsFiltered({ limit: 50, archived: 'all' }),
    ]);
    setRuns(r);
    setThreads(t.length > 0 ? t : runsToFallbackThreads(r));
    initialLoadedRef.current = true;
    return r;
  }, []);

  const refreshAuxiliary = useCallback(async () => {
    const [cRes, rRes, jRes, dRes] = await Promise.allSettled([
      listContacts(),
      listRoutines(),
      listUndo(),
      getDiscoveryStatus(),
    ]);
    if (cRes.status === 'fulfilled') setContacts(cRes.value);
    if (rRes.status === 'fulfilled') setRoutines(rRes.value);
    if (jRes.status === 'fulfilled') setJournals(jRes.value);
    if (dRes.status === 'fulfilled' && dRes.value?.domain) {
      setDomain(dRes.value.domain);
    }
  }, []);

  // C-15: one loader, reused by the initial mount and the Retry button.
  const loadWorkspace = async () => {
    setLoadError(null);
    setDisabled(false);
      try {
        const cfg = await getRingConfig();
        if (!cfg) {
          setDisabled(true);
          return;
        }
        seedDisplayPrefsFromConfig(cfg.display);
        if (cfg.agents) setAgents(cfg.agents);
        if (cfg.roots?.length) {
          const avail = cfg.roots.filter((r) => r.available).map((r) => r.name);
          if (avail.length > 0) setAvailableRoots(avail);
        }
        const [r, rec] = await Promise.all([refreshLists(), listRecipes().catch(() => [])]);
        setRecipes(rec);
        await refreshAuxiliary();
        try {
          const nm = await fetchNetmon();
          if (nm.net_status.status === 'clean') {
            setNetmon({ text: `${nm.observations.length} external connections`, ok: true });
          } else if (nm.net_status.status === 'violation') {
            setNetmon({ text: `network violation: ${nm.net_status.detail.length}`, ok: false });
          } else {
            setNetmon({ text: `network monitor: ${nm.net_status.detail}`, ok: false });
          }
        } catch {
          setNetmon(null);
        }
        const initialId = runHashId() ?? r[0]?.run_id ?? null;
        const handoffBot = window.localStorage.getItem('maos:cw:active-bot');
        const handoffThread = window.localStorage.getItem('maos:cw:active-thread');
        const handoffNew = window.localStorage.getItem('maos:cw:new-thread');
        const draftPrompt = window.localStorage.getItem('maos:cw:draft-prompt');
        const savedLastBot = window.localStorage.getItem(LAST_BOT_KEY);
        const savedLastThread = window.localStorage.getItem(LAST_THREAD_KEY);
        if (handoffBot) window.localStorage.removeItem('maos:cw:active-bot');
        if (handoffThread) window.localStorage.removeItem('maos:cw:active-thread');
        if (handoffNew) window.localStorage.removeItem('maos:cw:new-thread');
        if (draftPrompt) {
          window.localStorage.removeItem('maos:cw:draft-prompt');
          setInstruction(draftPrompt);
        }

        const effectiveThread = handoffThread ?? (!runHashId() ? savedLastThread : null);
        const effectiveBot = handoffBot ?? (!runHashId() ? savedLastBot : null);

        if (handoffNew) {
          setSelectedThreadId(null);
          setThreadTurns([]);
          setThreadFiles([]);
          setSelectedRunId(null);
          window.localStorage.removeItem(LAST_THREAD_KEY);
          run.reset(true);
        } else if (effectiveThread) {
          const threadRuns = r.filter((x) => (x.thread_id || x.run_id) === effectiveThread);
          const targetRun = threadRuns[0] ?? (effectiveBot ? r.find((x) => x.bot_id === effectiveBot) : undefined);
          setSelectedThreadId(effectiveThread);
          if (effectiveBot) setActiveCoworkerId(effectiveBot);
          if (targetRun) {
            setSelectedRunId(targetRun.run_id);
            await run.attach(targetRun.run_id, effectiveThread);
          } else {
            try {
              const detail = await getThreadDetail(effectiveThread);
              setThreadTurns(detail.runs);
              const tid = detail.thread.active_run_id ?? detail.runs[detail.runs.length - 1]?.run_id ?? null;
              if (tid) {
                setSelectedRunId(tid);
                await run.attach(tid, effectiveThread);
              }
            } catch {
              // Saved thread no longer exists; fall back cleanly.
              window.localStorage.removeItem(LAST_THREAD_KEY);
              if (initialId) {
                setSelectedRunId(initialId);
                const match = r.find((x) => x.run_id === initialId);
                const fallbackThread = match?.thread_id || match?.run_id || null;
                if (fallbackThread) setSelectedThreadId(fallbackThread);
                if (match?.bot_id) setActiveCoworkerId(match.bot_id);
                await run.attach(initialId, fallbackThread ?? undefined);
              }
            }
          }
        } else if (effectiveBot) {
          setActiveCoworkerId(effectiveBot);
          const botRun = r.find((x) => x.bot_id === effectiveBot);
          if (botRun) {
            const tid = botRun.thread_id || botRun.run_id;
            setSelectedRunId(botRun.run_id);
            setSelectedThreadId(tid);
            await run.attach(botRun.run_id, tid);
          }
        } else if (initialId) {
          setSelectedRunId(initialId);
          const match = r.find((x) => x.run_id === initialId);
          const fallbackThread = match?.thread_id || match?.run_id || null;
          if (fallbackThread) setSelectedThreadId(fallbackThread);
          if (match?.bot_id) setActiveCoworkerId(match.bot_id);
          await run.attach(initialId, fallbackThread ?? undefined);
        }
      } catch (err) {
        if (isRingDisabled(err)) setDisabled(true);
        else setLoadError(friendlyFetchMessage(err, 'Failed to load workspace.'));
      }
  };

  useEffect(() => {
    if (authNeeded) return;
    void loadWorkspace();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [authNeeded]);

  // Remember active coworker & thread across view switches (e.g. Ring -> Code -> Ring).
  useEffect(() => {
    try {
      window.localStorage.setItem(LAST_BOT_KEY, activeCoworkerId);
      if (selectedThreadId) {
        window.localStorage.setItem(LAST_THREAD_KEY, selectedThreadId);
      }
    } catch {
      // storage optional
    }
  }, [activeCoworkerId, selectedThreadId]);

  // Keep live coworker memory count synced for Settings -> Knows (D5)
  useEffect(() => {
    let cancelled = false;
    getMemoryV2(activeCoworkerId)
      .then((res) => {
        if (cancelled) return;
        const ids = [
          ...res.coworker_memory.always.map((m) => m.id),
          ...res.coworker_memory.relevant.map((m) => m.id),
        ];
        setCoworkerMemIds(ids);
      })
      .catch(() => {
        if (!cancelled) setCoworkerMemIds([]);
      });
    setClearMemConfirm(false);
    setSettingsNotice(null);
    return () => {
      cancelled = true;
    };
  }, [activeCoworkerId, state.memory_changes.length]);

  // Load turns + files whenever selectedThreadId changes.
  useEffect(() => {
    if (!selectedThreadId) {
      setThreadTurns([]);
      setThreadFiles([]);
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const [detail, files] = await Promise.all([
          getThreadDetail(selectedThreadId).catch(() => null),
          getThreadFiles(selectedThreadId).catch(() => []),
        ]);
        if (cancelled) return;
        if (detail?.runs) setThreadTurns(detail.runs);
        setThreadFiles(files);
      } catch {
        // fallback
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [selectedThreadId, state.done, state.run_id]);

  // Refresh lists when run reaches terminal point; announce status cleanly
  useEffect(() => {
    if (!state.done && !state.terminal) return;
    void refreshLists();
    void listUndo().then(setJournals).catch(() => {});
    const status = state.done?.status ?? (state.terminal === 'error' ? 'failed' : '');
    if (status === 'completed') {
      setLiveStatusAnnouncement(`${activeCoworker.name} finished.`);
    } else if (status === 'partial') {
      setLiveStatusAnnouncement(`${activeCoworker.name} finished with incomplete steps.`);
    } else if (status === 'cancelled') {
      setLiveStatusAnnouncement(`${activeCoworker.name} run was cancelled.`);
    } else if (status === 'failed' || state.terminal === 'error') {
      setLiveStatusAnnouncement(`${activeCoworker.name} stopped before finishing.`);
    }
  }, [activeCoworker.name, refreshLists, state.done, state.terminal]);

  // Server-backed thread search & Archived view query
  useEffect(() => {
    if (authNeeded || !initialLoadedRef.current) return;
    const trimmed = searchQuery.trim();
    if (!trimmed && contactsTab !== 'archived') {
      setSearchedThreads(null);
      setThreadsLoading(false);
      setThreadsSearchError(null);
      return;
    }
    let cancelled = false;
    setThreadsLoading(true);
    setThreadsSearchError(null);
    const timer = window.setTimeout(() => {
      listThreadsFiltered({
        limit: 50,
        q: trimmed || undefined,
        archived: contactsTab === 'archived' ? 'true' : 'all',
      })
        .then((res) => {
          if (cancelled) return;
          if (trimmed) {
            if (res.length > 0) {
              setSearchedThreads(res);
            } else {
              // Local fallback filter if daemon returned empty/v1 404
              const ql = trimmed.toLowerCase();
              setSearchedThreads(
                threads.filter(
                  (t) =>
                    !hiddenIds.has(t.thread_id) &&
                    (t.title.toLowerCase().includes(ql) ||
                      (customTitles[t.thread_id] ?? '').toLowerCase().includes(ql) ||
                      (t.compacted_summary || '').toLowerCase().includes(ql)),
                ),
              );
            }
          } else {
            setSearchedThreads(null);
            if (res.length > 0) {
              setThreads((prev) => {
                const byId = new Map(prev.map((x) => [x.thread_id, x]));
                for (const item of res) byId.set(item.thread_id, item);
                return [...byId.values()];
              });
            }
          }
        })
        .catch((err: unknown) => {
          if (cancelled) return;
          setThreadsSearchError(err instanceof Error ? err.message : 'Could not search threads.');
        })
        .finally(() => {
          if (!cancelled) setThreadsLoading(false);
        });
    }, 220);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [authNeeded, contactsTab, customTitles, hiddenIds, searchQuery, threads]);

  // Thread-scoped one-line Undo toast for self-changes (memory_changed).
  useEffect(() => {
    const latest: MemoryChangedPayload | undefined = state.memory_changes[state.memory_changes.length - 1];
    if (!latest) return;
    const ownerThreadId = state.thread_id ?? selectedThreadId;
    if (!ownerThreadId) return;
    const key = `${ownerThreadId}:${latest.journal_id}:${latest.line}`;
    if (seenMemToastRef.current.has(key)) return;
    seenMemToastRef.current.add(key);
    setToast({
      id: key,
      text: `Saved to memory: ${latest.line}`,
      journalId: latest.journal_id,
      threadId: ownerThreadId,
    });
  }, [selectedThreadId, state.memory_changes, state.thread_id]);

  useEffect(() => {
    if (!toast) return;
    const t = setTimeout(() => setToast(null), 8000);
    return () => clearTimeout(t);
  }, [toast]);

  // Sync URL hash + active thread
  useEffect(() => {
    if (state.run_id && state.run_id !== selectedRunId) {
      setSelectedRunId(state.run_id);
      if (window.location.hash !== `#/ring/${state.run_id}`) {
        window.history.replaceState(null, '', `#/ring/${state.run_id}`);
      }
    }
  }, [selectedRunId, state.run_id]);

  useEffect(() => {
    if (state.thread_id && state.thread_id !== selectedThreadId) {
      setSelectedThreadId(state.thread_id);
    }
  }, [selectedThreadId, state.thread_id]);

  useEffect(() => {
    setStepsExpanded(false);
    setShownStepErrors(new Set());
    setDismissedCards(new Set());
  }, [state.run_id]);

  // Global D8 shortcuts: Ctrl+Shift+F (or /) search, Ctrl+N new thread, Esc close overlays/panels
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // Ctrl+K is the app-wide switcher (App-level); Ring search lives on
      // Ctrl+Shift+F, or plain / when not typing in a field.
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setContactsCollapsed(false);
        setTimeout(() => searchRef.current?.focus(), 0);
        return;
      }
      if (!e.ctrlKey && !e.metaKey && !e.altKey && e.key === '/') {
        const focusTag = (e.target as HTMLElement | null)?.tagName;
        if (focusTag !== 'INPUT' && focusTag !== 'TEXTAREA' && focusTag !== 'SELECT') {
          e.preventDefault();
          setContactsCollapsed(false);
          setTimeout(() => searchRef.current?.focus(), 0);
          return;
        }
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        newThread(activeCoworker.id);
        return;
      }
      if (e.key === 'Escape') {
        if (tabsOverflowOpen) {
          setTabsOverflowOpen(false);
          return;
        }
        if (previewExpanded) {
          setPreviewExpanded(false);
          return;
        }
        if (preview) {
          setPreview(null);
          setRightTab('overview');
          return;
        }
        if (createOpen) {
          setCreateOpen(false);
          return;
        }
        if (inspectorOpen) {
          setInspectorOpen(false);
          return;
        }
        if (mentionOpen) {
          setMentionOpen(false);
          return;
        }
        if (attachOpen) {
          setAttachOpen(false);
          return;
        }
        if (rightOpen) {
          setRightOpen(false);
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeCoworker.id, attachOpen, createOpen, inspectorOpen, mentionOpen, preview, previewExpanded, rightOpen, tabsOverflowOpen]);

  // Measure header tabs bar so '+' never clips & overflowing tabs move into chevron menu (G1)
  useEffect(() => {
    const el = tabsWrapRef.current;
    if (!el) return;
    const compute = () => {
      const avail = el.clientWidth - 210; // reserve coworker chip + overflow chevron + '+'
      setMaxVisibleTabs(Math.max(1, Math.floor(Math.max(140, avail) / 156)));
    };
    compute();
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(compute) : null;
    ro?.observe(el);
    window.addEventListener('resize', compute);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', compute);
    };
  }, [contactsCollapsed, rightOpen]);

  useEffect(() => {
    if (!tabsOverflowOpen) return;
    const onDocClick = (e: MouseEvent) => {
      if (tabsOverflowRef.current && !tabsOverflowRef.current.contains(e.target as Node)) {
        setTabsOverflowOpen(false);
      }
    };
    document.addEventListener('mousedown', onDocClick);
    return () => document.removeEventListener('mousedown', onDocClick);
  }, [tabsOverflowOpen]);

  // Island click handler: switch to active coworker & scroll into view
  useEffect(() => {
    return onActivateIsland((cwId) => {
      if (cwId) {
        setActiveCoworkerId(cwId);
      }
      if (effectivePendingApproval) {
        document.querySelector('.ring-approval')?.scrollIntoView({ behavior: 'smooth', block: 'center' });
      }
    });
  }, [effectivePendingApproval]);

  // Resizable contacts column pointer drag
  useEffect(() => {
    const onMove = (e: PointerEvent) => {
      if (!resizingRef.current) return;
      const next = Math.min(360, Math.max(280, e.clientX - 56));
      setContactsWidth(next);
    };
    const onUp = () => {
      resizingRef.current = false;
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    return () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
  }, []);

  const threadsForCoworker = useCallback(
    (cid: string, includeArchived = false) => {
      return threads
        .filter((t) => {
          if (hiddenIds.has(t.thread_id)) return false;
          if (!includeArchived && isThreadArchived(t)) return false;
          return inferCoworkerIdForThread(t, roster) === cid;
        })
        .sort((a, b) => Number(isThreadPinned(b)) - Number(isThreadPinned(a)));
    },
    [hiddenIds, isThreadArchived, isThreadPinned, roster, threads],
  );

  const archivedThreadsList = useMemo(
    () => threads.filter((t) => !hiddenIds.has(t.thread_id) && isThreadArchived(t)),
    [hiddenIds, isThreadArchived, threads],
  );

  const selectThread = async (thread: RingThreadSummary, explicitCoworkerId?: string) => {
    setToast(null);
    const cid = explicitCoworkerId ?? inferCoworkerIdForThread(thread, roster);
    setActiveCoworkerId(cid);
    if (window.innerWidth <= 900) setContactsCollapsed(true);
    setSelectedThreadId(thread.thread_id);
    if (unreadIds.has(thread.thread_id)) {
      setUnreadIds((prev) => {
        const next = new Set(prev);
        next.delete(thread.thread_id);
        writeJsonSet(UNREAD_KEY, next);
        return next;
      });
    }
    run.selectThreadKey(thread.thread_id);
    try {
      const detail = await getThreadDetail(thread.thread_id);
      setThreadTurns(detail.runs);
      const targetRunId =
        detail.thread.active_run_id ?? detail.runs[detail.runs.length - 1]?.run_id ?? null;
      if (targetRunId) {
        setSelectedRunId(targetRunId);
        await run.attach(targetRunId, thread.thread_id);
      }
    } catch {
      const fallback = runs.find((r) => (r.thread_id || r.run_id) === thread.thread_id);
      if (fallback) {
        setSelectedRunId(fallback.run_id);
        await run.attach(fallback.run_id, thread.thread_id);
      }
    }
  };

  const selectCoworker = (cid: string) => {
    setToast(null);
    setActiveCoworkerId(cid);
    if (window.innerWidth <= 900) setContactsCollapsed(true);
    const list = threadsForCoworker(cid);
    if (list.length > 0) {
      void selectThread(list[0], cid);
    } else {
      setSelectedThreadId(null);
      setThreadTurns([]);
      setThreadFiles([]);
      setSelectedRunId(null);
      try {
        window.localStorage.removeItem(LAST_THREAD_KEY);
      } catch {
        // storage optional
      }
      run.reset(true);
      window.history.replaceState(null, '', '#/ring');
      inputRef.current?.focus();
    }
  };

  const newThread = useCallback(
    (coworkerId = activeCoworkerId) => {
      setToast(null);
      setActiveCoworkerId(coworkerId);
      setSelectedThreadId(null);
      setThreadTurns([]);
      setThreadFiles([]);
      setSelectedRunId(null);
      try {
        window.localStorage.removeItem(LAST_THREAD_KEY);
      } catch {
        // storage optional
      }
      run.reset(true);
      window.history.replaceState(null, '', '#/ring');
      inputRef.current?.focus();
    },
    [activeCoworkerId, run],
  );

  useEffect(() => {
    const onSelectThreadEv = (ev: Event) => {
      const detail = (ev as CustomEvent<{ threadId?: string; botId?: string }>).detail;
      const tid = detail?.threadId;
      if (!tid) return;
      try {
        window.localStorage.removeItem('maos:cw:active-thread');
        window.localStorage.removeItem('maos:cw:active-bot');
      } catch {
        // storage optional
      }
      const match = threads.find((t) => t.thread_id === tid);
      if (match) {
        void selectThread(match, detail?.botId ?? match.bot_id ?? undefined);
      } else {
        setSelectedThreadId(tid);
        if (detail?.botId) setActiveCoworkerId(detail.botId);
        void getThreadDetail(tid)
          .then((d) => {
            setThreadTurns(d.runs);
            const rid = d.thread.active_run_id ?? d.runs[d.runs.length - 1]?.run_id ?? null;
            if (rid) {
              setSelectedRunId(rid);
              void run.attach(rid, tid);
            }
          })
          .catch(() => undefined);
      }
    };
    const onNewThreadEv = () => {
      try {
        window.localStorage.removeItem('maos:cw:new-thread');
      } catch {
        // storage optional
      }
      newThread();
    };
    window.addEventListener('maos:select-thread', onSelectThreadEv);
    window.addEventListener('maos:new-thread', onNewThreadEv);
    return () => {
      window.removeEventListener('maos:select-thread', onSelectThreadEv);
      window.removeEventListener('maos:new-thread', onNewThreadEv);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [newThread, threads]);

  const selectRun = async (run_id: string, openInspector = false) => {
    setSelectedRunId(run_id);
    await run.attach(run_id, selectedThreadId ?? undefined);
    if (openInspector) setInspectorOpen(true);
  };

  const addAttachments = (paths: string[]) => {
    setAttachments((prev) => {
      const next = [...prev];
      for (const raw of paths) {
        const clean = raw.trim();
        if (clean && !next.includes(clean)) next.push(clean);
      }
      return next;
    });
  };

  const startPromptImmediately = useCallback(
    async (promptText: string, extraAttachments: string[]): Promise<boolean> => {
      const finalPrompt =
        promptText.trim() ||
        `Review the attached file${extraAttachments.length === 1 ? '' : 's'}.`;
      const tagged =
        activeCoworker.id !== 'lead' && !finalPrompt.includes('@')
          ? `@${activeCoworker.name} ${finalPrompt}`
          : finalPrompt;

      setRunStartMs(Date.now());
      const res = await run.start(tagged, {
        client: 'gui',
        thread_id: selectedThreadId ?? undefined,
        attachments: extraAttachments.length > 0 ? extraAttachments : undefined,
        model_id: modelSel.selectedModelId ?? undefined,
        enable_thinking: modelSel.enableThinking || undefined,
      });
      if (res) {
        const nextThreadId = res.thread_id ?? res.run_id;
        setSelectedThreadId(nextThreadId);
        setSelectedRunId(res.run_id);
        setThreads((prev) => {
          if (prev.some((t) => t.thread_id === nextThreadId)) return prev;
          const nowIso = new Date().toISOString();
          return [
            {
              thread_id: nextThreadId,
              user_id: 'local',
              title: promptText.trim().slice(0, 80) || activeCoworker.name,
              compacted_summary: '',
              active_run_id: res.run_id,
              waiting_approval: false,
              run_count: 1,
              created_at: nowIso,
              updated_at: nowIso,
              bot_id: activeCoworker.id,
            },
            ...prev,
          ];
        });
        void refreshLists();
        return true;
      }
      return false;
    },
    [
      activeCoworker.id,
      activeCoworker.name,
      modelSel.enableThinking,
      modelSel.selectedModelId,
      refreshLists,
      run,
      selectedThreadId,
    ],
  );

  // Auto-dispatch queued prompt once active turn reaches terminal state (D3 #1)
  useEffect(() => {
    if (!active && !run.busy && queuedPrompt && state.terminal !== null) {
      const next = queuedPrompt;
      setQueuedPrompt(null);
      setLiveStatusAnnouncement(`Starting queued message with ${activeCoworker.name}.`);
      void startPromptImmediately(next.text, next.attachments).then((started) => {
        if (!started) {
          setInstruction((cur) => cur || next.text);
          setAttachments((cur) => (cur.length > 0 ? cur : next.attachments));
        }
      });
    }
  }, [active, activeCoworker.name, queuedPrompt, run.busy, startPromptImmediately, state.terminal]);

  const sendPrompt = async (promptText: string, extraAttachments = attachments, afterThis = false) => {
    const trimmed = promptText.trim();
    if (!trimmed && extraAttachments.length === 0) return;
    setRecallIndex(null);
    if (trimmed) sentRef.current = [trimmed, ...sentRef.current.filter((t) => t !== trimmed)].slice(0, 50);

    const diveTask = parseDiveMentionTask(trimmed);
    if (diveTask !== null) {
      window.dispatchEvent(new CustomEvent('maos:dive:open-task', { detail: { task: diveTask } }));
      setInstruction('');
      setAttachments([]);
      setMentionOpen(false);
      setMentionQuery('');
      setEditPromptNote(null);
      setLiveStatusAnnouncement('Opened Dive with your request.');
      return;
    }

    // While a coworker is working, a message goes straight into that work.
    if (active && !afterThis && extraAttachments.length === 0 && trimmed.length <= 500) {
      setInstruction('');
      if (await run.steer('note', trimmed)) {
        setLiveStatusAnnouncement(`Passed on to ${activeCoworker.name}.`);
        return;
      }
      run.clearOpError(); // it finished in the meantime: send it as the next message
    }

    if (active) {
      setQueuedPrompt({ text: trimmed, attachments: extraAttachments });
      setLiveStatusAnnouncement(`Queued message for ${activeCoworker.name}.`);
      setInstruction('');
      setAttachments([]);
      setEditPromptNote(null);
      return;
    }

    const savedDraft = promptText;
    const savedAtt = [...extraAttachments];
    setInstruction('');
    setAttachments([]);
    setEditPromptNote(null);
    const started = await startPromptImmediately(trimmed, savedAtt);
    if (!started) {
      setInstruction((cur) => cur || savedDraft);
      setAttachments((cur) => (cur.length > 0 ? cur : savedAtt));
      setLiveStatusAnnouncement('Could not send message. Your draft has been kept.');
    }
  };

  // C-06: Stop clears stale approval UI immediately (see effectivePendingApproval).
  const handleStopRun = () => {
    if (state.run_id) setStopRequestedRunId(state.run_id);
    void run.cancel();
  };

  // C-06: Retry must actually re-submit. When a run is still active/busy,
  // populate the composer instead of silently queueing or dropping the prompt.
  const retryPrompt = (text: string) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    if (active || run.busy) {
      setInstruction(trimmed);
      inputRef.current?.focus();
      return;
    }
    void startPromptImmediately(trimmed, []);
  };

  const slashCommands = [
    { name: 'new', hint: 'Start a new conversation', run: () => newThread(activeCoworker.id) },
    { name: 'stop', hint: 'Stop the current work', run: () => active && handleStopRun() },
    {
      name: 'retry',
      hint: 'Send your last message again',
      run: () => sentRef.current[0] && void sendPrompt(sentRef.current[0], []),
    },
    { name: 'attach', hint: 'Attach a file or folder', run: () => setAttachOpen(true) },
    { name: 'ask', hint: 'Give the work to a coworker', run: () => handleComposerChange('@') },
  ];
  const slashQuery = /^\/([a-z]*)$/.exec(instruction)?.[1];
  const slashMatches =
    slashQuery === undefined ? [] : slashCommands.filter((cmd) => cmd.name.startsWith(slashQuery));
  const runSlash = (cmd: (typeof slashCommands)[number]) => {
    setInstruction('');
    setSlashIndex(0);
    cmd.run();
    inputRef.current?.focus();
  };

  const handleComposerChange = (val: string) => {
    setInstruction(val);
    setSlashIndex(0);
    setRecallIndex(null);
    const cursor = inputRef.current?.selectionStart ?? val.length;
    const beforeCursor = val.slice(0, cursor);
    const match = extractMentionQuery(beforeCursor);
    if (match) {
      setMentionQuery(match.query);
      setMentionOpen(true);
      setMentionIndex(0);
    } else {
      setMentionQuery('');
      setMentionOpen(false);
    }
  };

  useEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.max(32, Math.min(el.scrollHeight, 160))}px`;
  }, [instruction]);

  const insertMention = (coworker: CoworkerProfile) => {
    const token = `@${coworker.name} `;
    const val = instruction;
    const cursor = inputRef.current?.selectionStart ?? val.length;
    const before = val.slice(0, cursor);
    const after = val.slice(cursor);
    const match = extractMentionQuery(before);
    let nextVal: string;
    let nextCursor: number;
    if (match) {
      nextVal = `${before.slice(0, match.startIdx)}${token}${after}`;
      nextCursor = match.startIdx + token.length;
    } else {
      const needsSpace = before.length > 0 && !/\s$/.test(before);
      const prefix = `${before}${needsSpace ? ' ' : ''}${token}`;
      nextVal = `${prefix}${after}`;
      nextCursor = prefix.length;
    }
    setInstruction(nextVal);
    setMentionOpen(false);
    setMentionQuery('');
    setTimeout(() => {
      const el = inputRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(nextCursor, nextCursor);
      }
    }, 0);
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const pasted = e.clipboardData.getData('text/plain');
    if (!pasted) return;
    const { paths, cleanedText } = extractPathsFromText(pasted);
    if (paths.length === 0) return;
    e.preventDefault();
    addAttachments(paths);
    if (cleanedText) {
      setInstruction((prev) => (prev ? `${prev} ${cleanedText}` : cleanedText));
    }
  };

  const handleDrop = (e: React.DragEvent) => {
    e.preventDefault();
    setDragOver(false);
    const dropped: string[] = [];
    if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      for (const f of Array.from(e.dataTransfer.files)) {
        const pathMaybe = (f as File & { path?: string }).path;
        dropped.push(pathMaybe || f.name);
      }
    }
    const text = e.dataTransfer.getData('text/plain');
    if (text) {
      const { paths } = extractPathsFromText(text);
      for (const p of paths) dropped.push(p);
    }
    if (dropped.length > 0) addAttachments(dropped);
  };

  const handlePreviewFile = async (item: { name: string; id?: string; vpath?: string }) => {
    setInspectorOpen(false);
    setRightOpen(true);
    setRightTab('preview');
    setPreviewExpanded(false);
    if (!item.id) {
      setPreview({
        name: item.name,
        vpath: item.vpath,
        loading: false,
        text: item.vpath
          ? `Path: ${item.vpath}\n\nLinked in this conversation.`
          : `${item.name} is attached to this conversation.`,
        truncated: false,
        error: null,
      });
      return;
    }
    setPreview({ id: item.id, name: item.name, vpath: item.vpath, loading: true, text: '', truncated: false, error: null });
    try {
      const res = await fetchArtifactTextPreview(item.id);
      setPreview({
        id: item.id,
        name: item.name,
        vpath: item.vpath,
        loading: false,
        text: res.text,
        truncated: res.truncated,
        error: null,
      });
    } catch (err) {
      setPreview({
        id: item.id,
        name: item.name,
        vpath: item.vpath,
        loading: false,
        text: '',
        truncated: false,
        error: err instanceof Error ? err.message : 'Preview unavailable.',
      });
    }
  };

  const handleRevealPath = (p: string) => {
    try {
      void navigator.clipboard?.writeText(p);
    } catch {
      // optional
    }
    setToast({
      id: `reveal-${Date.now()}`,
      text: `Path copied: ${p}`,
      threadId: selectedThreadId,
    });
  };

  const handleUndoMemory = async (journalId: string) => {
    try {
      await undoMemoryJournal(journalId);
      setToast({ id: `undone-${Date.now()}`, text: 'Memory change undone.', threadId: selectedThreadId });
      await listUndo().then(setJournals).catch(() => {});
    } catch (err) {
      setToast({
        id: `undo-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not undo memory change.',
        threadId: selectedThreadId,
      });
    }
  };

  const handleToggleRoutine = async (routine: RoutineRow) => {
    try {
      const updated = await patchRoutine(routine.id, { enabled: !routine.enabled });
      setRoutines((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
    } catch (err) {
      setToast({
        id: `routine-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not update routine.',
        threadId: selectedThreadId,
      });
    }
  };

  const copyText = (id: string, text: string) => {
    try {
      void navigator.clipboard?.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
    } catch {
      // optional
    }
  };

  const hideThread = (tid: string) => {
    setHiddenIds((prev) => {
      const next = new Set(prev);
      next.add(tid);
      writeJsonSet(HIDDEN_KEY, next);
      return next;
    });
    if (selectedThreadId === tid) {
      const nextList = threadsForCoworker(activeCoworker.id).filter((t) => t.thread_id !== tid);
      if (nextList[0]) void selectThread(nextList[0], activeCoworker.id);
      else newThread(activeCoworker.id);
    }
  };

  const handleRenameThread = async (t: RingThreadSummary, rawTitle: string) => {
    const trimmed = rawTitle.trim();
    setRenamingId(null);
    if (!trimmed) return;
    const prevThreads = threads;
    const prevTitles = customTitles;
    setThreads((cur) => cur.map((x) => (x.thread_id === t.thread_id ? { ...x, title: trimmed } : x)));
    setCustomTitles((cur) => {
      const next = { ...cur, [t.thread_id]: trimmed };
      writeJsonMap(TITLES_KEY, next);
      return next;
    });
    try {
      const updated = await patchThread(t.thread_id, { title: trimmed });
      setThreads((cur) => cur.map((x) => (x.thread_id === updated.thread_id ? { ...x, ...updated } : x)));
    } catch (err) {
      if (err instanceof RingApiError && err.status === 404) return;
      setThreads(prevThreads);
      setCustomTitles(prevTitles);
      writeJsonMap(TITLES_KEY, prevTitles);
      setToast({
        id: `rename-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not rename conversation.',
        threadId: selectedThreadId,
      });
    }
  };

  const handleTogglePinThread = async (t: RingThreadSummary) => {
    const nextPinned = !isThreadPinned(t);
    const prevThreads = threads;
    const prevSet = pinnedIds;
    setThreads((cur) => cur.map((x) => (x.thread_id === t.thread_id ? { ...x, pinned: nextPinned } : x)));
    setPinnedIds((cur) => {
      const next = new Set(cur);
      if (nextPinned) next.add(t.thread_id);
      else next.delete(t.thread_id);
      writeJsonSet(PINNED_KEY, next);
      return next;
    });
    try {
      const updated = await patchThread(t.thread_id, { pinned: nextPinned });
      setThreads((cur) => cur.map((x) => (x.thread_id === updated.thread_id ? { ...x, ...updated } : x)));
    } catch (err) {
      if (err instanceof RingApiError && err.status === 404) return;
      setThreads(prevThreads);
      setPinnedIds(prevSet);
      writeJsonSet(PINNED_KEY, prevSet);
      setToast({
        id: `pin-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not update pin state.',
        threadId: selectedThreadId,
      });
    }
  };

  const handleToggleArchiveThread = async (t: RingThreadSummary) => {
    const nextArchived = !isThreadArchived(t);
    const prevThreads = threads;
    const prevSet = archivedIds;
    setThreads((cur) => cur.map((x) => (x.thread_id === t.thread_id ? { ...x, archived: nextArchived } : x)));
    setArchivedIds((cur) => {
      const next = new Set(cur);
      if (nextArchived) next.add(t.thread_id);
      else next.delete(t.thread_id);
      writeJsonSet(ARCHIVED_KEY, next);
      return next;
    });
    if (nextArchived && selectedThreadId === t.thread_id) {
      const nextList = threadsForCoworker(activeCoworker.id).filter((x) => x.thread_id !== t.thread_id);
      if (nextList[0]) void selectThread(nextList[0], activeCoworker.id);
      else newThread(activeCoworker.id);
    }
    try {
      const updated = await patchThread(t.thread_id, { archived: nextArchived });
      setThreads((cur) => cur.map((x) => (x.thread_id === updated.thread_id ? { ...x, ...updated } : x)));
      setToast({
        id: `arch-${Date.now()}`,
        text: nextArchived ? 'Conversation archived.' : 'Conversation restored.',
        threadId: selectedThreadId,
      });
    } catch (err) {
      if (err instanceof RingApiError && err.status === 404) return;
      setThreads(prevThreads);
      setArchivedIds(prevSet);
      writeJsonSet(ARCHIVED_KEY, prevSet);
      setToast({
        id: `arch-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not update archive state.',
        threadId: selectedThreadId,
      });
    }
  };

  const handleDeleteThread = async (t: RingThreadSummary) => {
    setConfirmDeleteThreadId(null);
    const prevThreads = threads;
    setThreads((cur) => cur.filter((x) => x.thread_id !== t.thread_id));
    if (selectedThreadId === t.thread_id) {
      const nextList = threadsForCoworker(activeCoworker.id).filter((x) => x.thread_id !== t.thread_id);
      if (nextList[0]) void selectThread(nextList[0], activeCoworker.id);
      else newThread(activeCoworker.id);
    }
    try {
      await deleteThread(t.thread_id);
      setToast({ id: `del-${Date.now()}`, text: 'Conversation deleted.', threadId: null });
    } catch (err) {
      if (err instanceof RingApiError && err.status === 404) {
        hideThread(t.thread_id);
        return;
      }
      setThreads(prevThreads);
      setToast({
        id: `del-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not delete conversation.',
        threadId: selectedThreadId,
      });
    }
  };

  const handleExportMarkdown = async (targetThread?: RingThreadSummary) => {
    const tid = targetThread?.thread_id ?? selectedThreadId;
    const rawTitle = targetThread
      ? customTitles[targetThread.thread_id] ?? cleanThreadTitle(targetThread.title)
      : state.prompt
        ? cleanThreadTitle(state.prompt)
        : `${activeCoworker.name} conversation`;
    let turnsToExport: RingRunSummary[] = tid === selectedThreadId ? [...threadTurns] : [];
    if (tid) {
      try {
        const detail = await getThreadDetail(tid);
        if (detail.runs.length > 0) turnsToExport = detail.runs;
      } catch {
        // use local threadTurns/current turn fallback
      }
    }
    const lines: string[] = [`# ${rawTitle}`, '', `_Coworker: ${activeCoworker.name}_`, ''];
    if (turnsToExport.length > 0) {
      turnsToExport.forEach((turn, idx) => {
        const botName = roster.find((c) => c.id === (turn.bot_id ?? activeCoworker.id))?.name ?? activeCoworker.name;
        lines.push(`## Turn ${idx + 1}`, '', `**You:** ${turn.prompt}`, '', `**${botName}:**`, '', turn.summary || '_No reply recorded._', '');
      });
    } else if (state.prompt) {
      lines.push('## Turn 1', '', `**You:** ${state.prompt}`, '', `**${activeCoworker.name}:**`, '', replyMd || state.live_text || '_In progress_', '');
    }
    const slug = rawTitle.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'conversation';
    const blob = new Blob([lines.join('\n')], { type: 'text/markdown;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${slug.slice(0, 48)}.md`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    setToast({ id: `exp-${Date.now()}`, text: `Exported ${slug.slice(0, 32)}.md`, threadId: selectedThreadId });
  };

  const handleFeedback = async (
    runId: string | null | undefined,
    vote: 'up' | 'down',
    promptText?: string,
  ) => {
    if (!runId) {
      setToast({
        id: `fb-no-run-${Date.now()}`,
        text: 'Feedback is available once the run starts.',
        threadId: selectedThreadId,
      });
      return;
    }
    const prevVote = feedbackMap[runId];
    setFeedbackMap((cur) => ({ ...cur, [runId]: vote }));
    setFeedbackPending((cur) => ({ ...cur, [runId]: true }));
    setFeedbackStatus((cur) => {
      const next = { ...cur };
      delete next[runId];
      return next;
    });
    try {
      await recordTelemetry({
        scope_id: runId,
        source: 'coworker_chat',
        metric_key: 'response_feedback',
        metric_val: vote,
        summary: (promptText ?? '').slice(0, 200),
      });
      setFeedbackStatus((cur) => ({ ...cur, [runId]: 'saved' }));
    } catch (err) {
      setFeedbackMap((cur) => {
        const next = { ...cur };
        if (prevVote) next[runId] = prevVote;
        else delete next[runId];
        return next;
      });
      setFeedbackStatus((cur) => ({ ...cur, [runId]: 'error' }));
      setToast({
        id: `fb-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not save feedback.',
        threadId: selectedThreadId,
      });
    } finally {
      setFeedbackPending((cur) => ({ ...cur, [runId]: false }));
    }
  };

  const handleEditPrompt = (promptText: string) => {
    setInstruction(promptText);
    setEditPromptNote('Continuing as a new turn in this thread; completed audit runs stay unchanged.');
    window.setTimeout(() => inputRef.current?.focus(), 0);
  };

  const updateCoworkerLook = (patch: { color?: string; glyph?: AvatarGlyph }) => {
    setLookOverrides((prev) => {
      const next = {
        ...prev,
        [activeCoworker.id]: { ...prev[activeCoworker.id], ...patch },
      };
      writeJsonMap(LOOK_PREFS_KEY, next);
      return next;
    });
  };

  // Build coworker rows for Contacts column (D2)
  const coworkerRows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return roster
      .map((cw) => {
        const list = threadsForCoworker(cw.id);
        const latest = list[0] ?? null;
        const isWorking =
          (active && activeCoworker.id === cw.id) ||
          list.some((t) => run.threadIndicators[t.thread_id]?.active || Boolean(t.active_run_id));
        const hasUnread = list.some((t) => unreadIds.has(t.thread_id));
        const hasNeedsYou =
          (Boolean(effectivePendingApproval) && activeCoworker.id === cw.id) ||
          list.some((t) => run.threadIndicators[t.thread_id]?.waiting_approval || t.waiting_approval);
        const previewText = latest
          ? latest.compacted_summary || cleanThreadTitle(latest.title)
          : cw.role;
        const tsIso = latest ? latest.updated_at || latest.created_at : null;
        return {
          cw,
          latest,
          isWorking,
          hasUnread,
          hasNeedsYou,
          previewText,
          tsIso,
          threadCount: list.length,
        };
      })
      .filter((row) => {
        if (contactsTab === 'unread' && !row.hasUnread && !row.hasNeedsYou) return false;
        if (filterWorkingOnly && !row.isWorking && !row.hasNeedsYou) return false;
        if (!q) return true;
        return (
          row.cw.name.toLowerCase().includes(q) ||
          row.cw.role.toLowerCase().includes(q) ||
          row.previewText.toLowerCase().includes(q)
        );
      });
  }, [
    active,
    activeCoworker.id,
    contactsTab,
    filterWorkingOnly,
    roster,
    effectivePendingApproval,
    run.threadIndicators,
    searchQuery,
    threadsForCoworker,
    unreadIds,
  ]);

  // Threads belonging strictly to activeCoworker (rendered as Header Tabs with overflow menu!)
  const coworkerThreads = useMemo(
    () => threadsForCoworker(activeCoworker.id),
    [activeCoworker.id, threadsForCoworker],
  );

  const { visibleTabs, overflowTabs } = useMemo(() => {
    if (coworkerThreads.length <= maxVisibleTabs) {
      return { visibleTabs: coworkerThreads, overflowTabs: [] as RingThreadSummary[] };
    }
    const vis = coworkerThreads.slice(0, maxVisibleTabs);
    const activeIdx = coworkerThreads.findIndex((t) => t.thread_id === selectedThreadId);
    if (activeIdx >= maxVisibleTabs) {
      vis[vis.length - 1] = coworkerThreads[activeIdx];
    }
    const visSet = new Set(vis.map((v) => v.thread_id));
    return {
      visibleTabs: vis,
      overflowTabs: coworkerThreads.filter((t) => !visSet.has(t.thread_id)),
    };
  }, [coworkerThreads, maxVisibleTabs, selectedThreadId]);

  const priorTurns = useMemo(
    () => threadTurns.filter((t) => t.run_id !== state.run_id),
    [state.run_id, threadTurns],
  );

  const suggestionChips = useMemo(
    () => buildSuggestionChips(activeCoworker, domain, threadFiles, recipes),
    [activeCoworker, domain, recipes, threadFiles],
  );

  const { durationSecs, steps: plainSteps } = useMemo(() => buildPlainActivitySteps(state), [state]);
  const failedStepsCount = plainSteps.filter((s) => !s.ok).length;

  const replyMd = state.reply?.text_md ?? state.done?.summary ?? '';
  const hasCurrentTurn = state.run_id !== null || state.prompt !== '';
  const elapsedMs = runStartMs ? Math.max(0, nowMs - runStartMs) : 0;
  const showDelayedLoading = active && !replyMd && !state.live_text && elapsedMs < 400;
  const showActivityRow = active;
  const showElapsedTimer = active && elapsedMs >= 1000;

  const citationItems = useMemo(() => {
    const out: Array<{ name: string; id?: string; vpath?: string }> = [];
    const seen = new Set<string>();
    for (const c of state.reply?.citations ?? []) {
      const key = c.ref || c.label;
      if (!seen.has(key)) {
        seen.add(key);
        const artMatch = state.artifacts.find((a) => a.path === c.ref || a.id === c.ref);
        out.push({
          name: c.label || displayNameForFilePath(c.ref),
          id: artMatch?.id,
          vpath: c.ref,
        });
      }
    }
    for (const a of state.artifacts) {
      const key = a.path || a.id;
      if (!seen.has(key)) {
        seen.add(key);
        out.push({ name: displayNameForFilePath(a.path), id: a.id, vpath: a.path });
      }
    }
    return out;
  }, [state.artifacts, state.reply?.citations]);

  const effectiveFiles = state.thread_files.length > 0 ? state.thread_files : threadFiles;
  const filteredRightFiles = useMemo(() => {
    const q = filesSearch.trim().toLowerCase();
    const list = effectiveFiles.filter(
      (f) => !q || f.name.toLowerCase().includes(q) || f.vpath.toLowerCase().includes(q),
    );
    if (filesSort === 'name') {
      return [...list].sort((a, b) => a.name.localeCompare(b.name));
    }
    return list;
  }, [effectiveFiles, filesSearch, filesSort]);

  if (disabled) {
    return (
      <div className="ring-ws-empty">
        <h2>Coworker workspace is off</h2>
        <p>Enable the Ring orchestrator in settings to work with your coworkers.</p>
      </div>
    );
  }

  return (
    <div className="cw-shell" data-testid="coworker-workspace">
      {/* D2 Contacts Column (resizable, collapsible) */}
      {!contactsCollapsed && (
        <aside
          className="cw-contacts-col"
          style={{ width: contactsWidth, minWidth: contactsWidth }}
          aria-label="Coworkers"
          data-testid="contacts-column"
        >
          <div className="cw-contacts-top">
            <div className="cw-contacts-search-row">
              <label className="cw-search-wrap">
                <SearchIcon size={14} className="cw-search-icon" />
                <input
                  ref={searchRef}
                  type="search"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder="Search (Ctrl+Shift+F)…"
                  aria-label="Search coworkers"
                  className="cw-search-input"
                />
              </label>
              <button
                type="button"
                className={`cw-icon-sq-btn ${filterWorkingOnly ? 'active' : ''}`}
                aria-label="Filter active coworkers"
                aria-pressed={filterWorkingOnly}
                title="Filter active & waiting coworkers"
                onClick={() => setFilterWorkingOnly((v) => !v)}
              >
                <FilterIcon size={14} />
              </button>
              <button
                type="button"
                className="cw-icon-sq-btn"
                aria-label="New coworker"
                title="Create coworker"
                onClick={() =>
                  window.dispatchEvent(
                    new CustomEvent('maos:open-view', { detail: { view: 'create-coworker' } }),
                  )
                }
                data-testid="new-coworker-btn"
              >
                <PlusIcon size={15} />
              </button>
            </div>

            <div className="cw-contacts-tabs" role="tablist" aria-label="Filter conversations">
              <button
                type="button"
                role="tab"
                aria-selected={contactsTab === 'all'}
                className={`cw-contacts-tab ${contactsTab === 'all' ? 'active' : ''}`}
                onClick={() => setContactsTab('all')}
                data-testid="contacts-tab-all"
              >
                All
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={contactsTab === 'unread'}
                className={`cw-contacts-tab ${contactsTab === 'unread' ? 'active' : ''}`}
                onClick={() => setContactsTab('unread')}
                data-testid="contacts-tab-unread"
              >
                Unread
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={contactsTab === 'archived'}
                className={`cw-contacts-tab ${contactsTab === 'archived' ? 'active' : ''}`}
                onClick={() => setContactsTab('archived')}
                data-testid="contacts-tab-archived"
              >
                Archived
              </button>
            </div>
            <button
              type="button"
              className="cw-icon-sq-btn cw-contacts-close-mobile"
              aria-label="Back to conversation"
              title="Back to conversation"
              onClick={() => setContactsCollapsed(true)}
              data-testid="contacts-close-mobile-btn"
            >
              <ChevronRightIcon size={16} />
            </button>
          </div>

          <div className="cw-contacts-list" role="listbox" aria-label="Coworker chats">
            {loadError && (
              <div role="alert" className="ring-error">
                <span>{loadError}</span>
                <button
                  type="button"
                  className="cw-mini-btn"
                  onClick={() => void loadWorkspace()}
                  data-testid="ring-load-retry-btn"
                >
                  Retry
                </button>
              </div>
            )}
            {threadsSearchError && (
              <div role="alert" className="ring-error">
                {threadsSearchError}
              </div>
            )}
            {contactsTab === 'archived' ? (
              threadsLoading ? (
                <div className="cw-empty-hint">Loading archived conversations…</div>
              ) : archivedThreadsList.length === 0 ? (
                <div className="cw-empty-hint" data-testid="archived-empty-hint">
                  No archived conversations.
                </div>
              ) : (
                archivedThreadsList.map((t) => {
                  const cid = inferCoworkerIdForThread(t, roster);
                  const label = customTitles[t.thread_id] ?? cleanThreadTitle(t.title);
                  const isDelConfirm = confirmDeleteThreadId === t.thread_id;
                  return (
                    <div key={t.thread_id} className="cw-contact-row cw-archived-row" data-testid={`archived-row-${t.thread_id}`}>
                      <button
                        type="button"
                        className="cw-right-thread-btn"
                        onClick={() => void selectThread(t, cid)}
                      >
                        <div className="cw-contact-top-line">
                          <span className="cw-contact-name">{label}</span>
                          <span className="cw-contact-time tabular">
                            {formatRelativeTime(t.updated_at || t.created_at)}
                          </span>
                        </div>
                        <div className="cw-contact-preview">
                          {stripMarkdownSyntax(t.compacted_summary || 'Archived conversation')}
                        </div>
                      </button>
                      <div className="cw-ctx-file-actions">
                        <button
                          type="button"
                          className="cw-mini-btn"
                          onClick={() => void handleToggleArchiveThread(t)}
                          data-testid={`thread-restore-${t.thread_id}`}
                        >
                          Restore
                        </button>
                        {isDelConfirm ? (
                          <>
                            <button
                              type="button"
                              className="cw-mini-btn cw-mini-btn-danger"
                              onClick={() => void handleDeleteThread(t)}
                              data-testid={`thread-del-yes-${t.thread_id}`}
                            >
                              Confirm
                            </button>
                            <button
                              type="button"
                              className="cw-mini-btn"
                              onClick={() => setConfirmDeleteThreadId(null)}
                            >
                              Cancel
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            className="cw-mini-btn"
                            onClick={() => setConfirmDeleteThreadId(t.thread_id)}
                            data-testid={`thread-del-${t.thread_id}`}
                          >
                            Delete
                          </button>
                        )}
                      </div>
                    </div>
                  );
                })
              )
            ) : (
              <>
                {threadsLoading && searchQuery.trim() && (
                  <div className="cw-empty-hint" data-testid="threads-searching-hint">
                    Searching conversations…
                  </div>
                )}
                {coworkerRows.length === 0 && (!searchedThreads || searchedThreads.length === 0) && !threadsLoading && (
                  <div className="cw-empty-hint">
                    {searchQuery.trim() ? 'No matching conversations.' : 'Nothing unread right now.'}
                  </div>
                )}
                {coworkerRows.map((row) => {
                  const isSelected = row.cw.id === activeCoworker.id;
                  const timeStr = row.tsIso ? formatRelativeTime(row.tsIso) : '';
                  return (
                    <button
                      key={row.cw.id}
                      type="button"
                      role="option"
                      aria-selected={isSelected}
                      onClick={() => selectCoworker(row.cw.id)}
                      className={`cw-contact-row ${isSelected ? 'active' : ''}`}
                      data-testid={`contact-row-${row.cw.id}`}
                    >
                      <CoworkerAvatar
                        coworkerId={row.cw.id}
                        name={row.cw.name}
                        initials={row.cw.avatar}
                        color={row.cw.avatarColor}
                        glyph={row.cw.avatarGlyph}
                        size={40}
                        live={row.cw.id === activeCoworker.id}
                        working={row.isWorking}
                        unread={row.hasUnread}
                        needsYou={row.hasNeedsYou}
                      />
                      <div className="cw-contact-body">
                        <div className="cw-contact-top-line">
                          <span className="cw-contact-name">{row.cw.name}</span>
                          {timeStr && <span className="cw-contact-time tabular">{timeStr}</span>}
                        </div>
                        <div className="cw-contact-preview">{stripMarkdownSyntax(row.previewText)}</div>
                      </div>
                    </button>
                  );
                })}
                {searchQuery.trim() && searchedThreads && searchedThreads.length > 0 && (
                  <div className="cw-search-threads-group" data-testid="search-threads-hits">
                    <div className="cw-section-label">MATCHING CONVERSATIONS · {searchedThreads.length}</div>
                    {searchedThreads.map((t) => {
                      const cid = inferCoworkerIdForThread(t, roster);
                      const label = customTitles[t.thread_id] ?? cleanThreadTitle(t.title);
                      return (
                        <button
                          key={t.thread_id}
                          type="button"
                          className={`cw-contact-row ${t.thread_id === selectedThreadId ? 'active' : ''}`}
                          onClick={() => void selectThread(t, cid)}
                        >
                          <div className="cw-contact-body">
                            <div className="cw-contact-top-line">
                              <span className="cw-contact-name">{label}</span>
                              <span className="cw-contact-time tabular">
                                {formatRelativeTime(t.updated_at || t.created_at)}
                              </span>
                            </div>
                            <div className="cw-contact-preview">
                              {stripMarkdownSyntax(t.compacted_summary || label)}
                            </div>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                )}
              </>
            )}
          </div>

          <div
            className="cw-resizer"
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize coworkers list"
            onPointerDown={() => {
              resizingRef.current = true;
            }}
          />
        </aside>
      )}

      {/* Center Conversation Column */}
      <section className="cw-main" aria-label="Conversation">
        {/* D2 Header: [Coworker] [thread x] [+] | Model Auto v | Right panel toggle */}
        <header className="cw-thread-header">
          <div
            ref={tabsWrapRef}
            className="cw-thread-tabs-bar"
            role="tablist"
            aria-label={`${activeCoworker.name} threads`}
          >
            {contactsCollapsed && (
              <button
                type="button"
                className="cw-icon-sq-btn"
                aria-label="Show coworkers column"
                title="Show coworkers"
                onClick={() => setContactsCollapsed(false)}
              >
                <ChevronRightIcon size={16} />
              </button>
            )}
            <div className="cw-header-coworker-chip">
              <CoworkerAvatar
                coworkerId={activeCoworker.id}
                name={activeCoworker.name}
                initials={activeCoworker.avatar}
                color={activeCoworker.avatarColor}
                glyph={activeCoworker.avatarGlyph}
                size={20}
                working={active}
              />
              <span>{activeCoworker.name}</span>
            </div>

            <div className="cw-thread-tabs">
              {visibleTabs.map((t) => {
                const isTabActive = t.thread_id === selectedThreadId;
                const label = customTitles[t.thread_id] ?? cleanThreadTitle(t.title);
                return (
                  <div
                    key={t.thread_id}
                    className={`cw-thread-tab ${isTabActive ? 'active' : ''}`}
                  >
                    <button
                      type="button"
                      role="tab"
                      aria-selected={isTabActive}
                      className="cw-thread-tab-btn"
                      onClick={() => void selectThread(t, activeCoworker.id)}
                      title={label}
                    >
                      {label}
                    </button>
                    <button
                      type="button"
                      className="cw-thread-tab-close"
                      aria-label={`Close ${label}`}
                      title="Close thread"
                      onClick={(e) => {
                        e.stopPropagation();
                        hideThread(t.thread_id);
                      }}
                    >
                      <CloseIcon size={13} />
                    </button>
                  </div>
                );
              })}

              {overflowTabs.length > 0 && (
                <div className="cw-tabs-overflow-wrap" ref={tabsOverflowRef}>
                  <button
                    type="button"
                    className={`cw-tabs-overflow-btn ${tabsOverflowOpen ? 'active' : ''}`}
                    aria-label={`${overflowTabs.length} more threads`}
                    title={`${overflowTabs.length} more thread${overflowTabs.length === 1 ? '' : 's'}`}
                    aria-expanded={tabsOverflowOpen}
                    aria-haspopup="menu"
                    onClick={() => setTabsOverflowOpen((v) => !v)}
                    data-testid="threads-overflow-btn"
                  >
                    <ChevronDownIcon size={13} />
                  </button>
                  {tabsOverflowOpen && (
                    <div className="cw-tabs-overflow-menu" role="menu" aria-label="Hidden threads">
                      {overflowTabs.map((t) => {
                        const label = customTitles[t.thread_id] ?? cleanThreadTitle(t.title);
                        return (
                          <button
                            key={t.thread_id}
                            type="button"
                            role="menuitem"
                            className="cw-tabs-overflow-item"
                            onClick={() => {
                              setTabsOverflowOpen(false);
                              void selectThread(t, activeCoworker.id);
                            }}
                          >
                            {label}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              )}

              <button
                type="button"
                className="cw-thread-tab-add"
                aria-label="New thread (Ctrl+N)"
                title="New thread (Ctrl+N)"
                onClick={() => newThread(activeCoworker.id)}
                data-testid="new-thread-tab-btn"
              >
                <PlusIcon size={14} />
              </button>
            </div>
          </div>

          <div className="cw-thread-header-actions">
            <button
              type="button"
              onClick={() => setRightOpen((v) => !v)}
              aria-expanded={rightOpen}
              aria-label={rightOpen ? 'Hide right panel' : 'Show right panel'}
              title={rightOpen ? 'Hide panel' : 'Show panel'}
              className={`cw-icon-sq-btn ${rightOpen ? 'active' : ''}`}
              data-testid="right-panel-toggle-btn"
            >
              <PanelRightIcon size={16} />
            </button>
          </div>
        </header>

        {/* Conversation Feed */}
        <div
          ref={feedScrollRef}
          onScroll={onFeedScroll}
          className="cw-feed"
          aria-live="polite"
          aria-relevant="additions text"
        >
          <div className="sr-only" aria-live="polite" data-testid="cw-status-live">
            {liveStatusAnnouncement}
          </div>
          {run.opError && (
            <div role="status" className="cw-calm-note">
              <span>{run.opError}</span>
              <button type="button" onClick={run.clearOpError} className="ring-link-btn">
                Dismiss
              </button>
            </div>
          )}

          {/* Desk Empty Chat (§3.4): left-aligned, 64px non-button face, ghost Change face, 3 rows */}
          {!hasCurrentTurn && priorTurns.length === 0 && (
            <div className="cw-empty-greeting" data-testid="cw-empty-greeting">
              <div className="cw-visi-greeting-frame">
                <MaosVisi
                  mood="idle"
                  framing="face"
                  coworkerId={activeCoworker.id}
                  preferSnapshot={false}
                  sizeHint={64}
                  label={`${activeCoworker.name} is ready`}
                  style={{ width: 64, height: 64 }}
                  fallback={
                    <CoworkerAvatar
                      coworkerId={activeCoworker.id}
                      name={activeCoworker.name}
                      initials={activeCoworker.avatar}
                      color={activeCoworker.avatarColor}
                      glyph={activeCoworker.avatarGlyph}
                      size={64}
                    />
                  }
                />
              </div>
              <h2 className="cw-greeting-name">{activeCoworker.name} is ready.</h2>
              <p className="cw-greeting-text">Ask, then watch it work.</p>
              <Button
                variant="ghost"
                size="sm"
                className="cw-visi-greeting-hint"
                onClick={() => {
                  setInspectorOpen(false);
                  setRightOpen(true);
                  setRightTab('settings');
                }}
                testId="cw-customize-face-btn"
              >
                Change face
              </Button>
              <div className="cw-suggestion-chips" role="list" aria-label="Suggested prompts">
                {suggestionChips.slice(0, 3).map((chip) => (
                  <button
                    key={chip}
                    type="button"
                    role="listitem"
                    className="cw-suggestion-chip"
                    onClick={() => void sendPrompt(chip)}
                  >
                    {chip}
                  </button>
                ))}
              </div>
            </div>
          )}

          {/* Prior turns */}
          {priorTurns.map((t, idx) => {
            const turnBot =
              roster.find((c) => c.id === (t.bot_id ?? activeCoworker.id)) ?? activeCoworker;
            const sep = idx === 0 ? formatDateSeparator(t.created_at) : null;
            return (
              <div key={t.run_id} className="cw-turn-pair">
                {sep && <div className="cw-date-sep">{sep}</div>}

                <div className="cw-msg cw-msg-user">
                  <div className="cw-bubble-user">
                    <div className="cw-bubble-text">{t.prompt}</div>
                  </div>
                </div>

                <div className="cw-msg cw-msg-bot">
                  <CoworkerAvatar
                    coworkerId={turnBot.id}
                    name={turnBot.name}
                    initials={turnBot.avatar}
                    color={turnBot.avatarColor}
                    glyph={turnBot.avatarGlyph}
                    size={28}
                  />
                  <div className="cw-bot-col">
                    <div className="cw-bubble-bot">
                      <MarkdownText text={t.summary || 'Done.'} />
                    </div>
                    <div className="cw-msg-actions">
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => copyText(t.run_id, t.summary || '')}
                      >
                        {copiedId === t.run_id ? 'Copied' : 'Copy'}
                      </button>
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => retryPrompt(t.prompt)}
                      >
                        Retry
                      </button>
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => handleEditPrompt(t.prompt)}
                        data-testid={`edit-prompt-${t.run_id}`}
                      >
                        Edit prompt
                      </button>
                      <button
                        type="button"
                        className={feedbackMap[t.run_id] === 'up' ? 'cw-action-btn active' : 'cw-action-btn'}
                        aria-label="Helpful"
                        title="Helpful"
                        disabled={Boolean(feedbackPending[t.run_id])}
                        onClick={() => void handleFeedback(t.run_id, 'up', t.prompt)}
                      >
                        <ThumbsUpIcon size={13} />
                      </button>
                      <button
                        type="button"
                        className={feedbackMap[t.run_id] === 'down' ? 'cw-action-btn active' : 'cw-action-btn'}
                        aria-label="Needs improvement"
                        title="Needs improvement"
                        disabled={Boolean(feedbackPending[t.run_id])}
                        onClick={() => void handleFeedback(t.run_id, 'down', t.prompt)}
                      >
                        <ThumbsDownIcon size={13} />
                      </button>
                      {feedbackPending[t.run_id] ? (
                        <span className="cw-feedback-state">Saving…</span>
                      ) : feedbackStatus[t.run_id] === 'saved' ? (
                        <span className="cw-feedback-state">Saved</span>
                      ) : null}
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => void selectRun(t.run_id, true)}
                      >
                        Inspect
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            );
          })}

          {/* Current turn */}
          {hasCurrentTurn && (
            <div className="cw-turn-pair" data-testid="cw-current-turn">
              {priorTurns.length === 0 && (
                <div className="cw-date-sep">
                  {formatDateSeparator(new Date().toISOString())}
                </div>
              )}

              <div className="cw-msg cw-msg-user">
                <div className="cw-bubble-user">
                  <div className="cw-bubble-text">{state.prompt}</div>
                </div>
              </div>

              <div className="cw-msg cw-msg-bot">
                <CoworkerAvatar
                  coworkerId={answeringCoworker.id}
                  name={answeringCoworker.name}
                  initials={answeringCoworker.avatar}
                  color={answeringCoworker.avatarColor}
                  glyph={answeringCoworker.avatarGlyph}
                  size={28}
                  working={showActivityRow}
                />
                <div className="cw-bot-col">
                  {/* 400ms delayed loading dots */}
                  {showDelayedLoading && (
                    <div className="cw-loading-dots" aria-label="Loading">
                      <span />
                      <span />
                      <span />
                    </div>
                  )}

                  {/* 750ms activity row + 5s elapsed timer */}
                  {showActivityRow && (
                    <div className="cw-activity-row" data-testid="cw-activity-row">
                      <StatusDot tone="info" pulse />
                      <span className="cw-shimmer-label">{activeStepNote}</span>
                      {showElapsedTimer && (
                        <span className="cw-elapsed-timer tabular">
                          · {Math.floor(elapsedMs / 1000)}s
                        </span>
                      )}
                    </div>
                  )}

                  {/* Side-effect plan card only when side effects exist */}
                  {planHasSideEffects(state.plan) && !state.done && state.terminal !== 'error' && state.plan && (
                    <PlanCard
                      plan={state.plan}
                      agent_names={agentNames}
                      availableRoots={availableRoots}
                      contacts={contacts}
                      editable={editable}
                      collapsed={false}
                      run_id={state.run_id}
                      canEdit={active}
                      onEditableChange={setEditable}
                    />
                  )}

                  {/* Assertive aria-live region for Approval cards (D8) */}
                  <div aria-live="assertive">
                    {effectivePendingApproval && (
                      <ApprovalCard
                        approval={effectivePendingApproval}
                        busy={run.busy}
                        inactive={false}
                        isRoutine={Boolean(effectivePendingApproval.is_routine)}
                        onAllow={(edits, exclude_ops) =>
                          void run.decide(effectivePendingApproval.id, true, edits, exclude_ops)
                        }
                        onAllowAlways={
                          effectivePendingApproval.preview?.kind === 'email' ||
                          effectivePendingApproval.tier === 'strict'
                            ? undefined
                            : (edits, exclude_ops) =>
                                void run.decide(effectivePendingApproval.id, true, edits, exclude_ops)
                        }
                        onDeny={() => void run.decide(effectivePendingApproval.id, false)}
                      />
                    )}

                    {state.cards
                      .filter((c) => !dismissedCards.has(c.card_id) && !isApprovalCardDuplicate(c))
                      .map((card) => (
                        <InlineCardView
                          key={card.card_id}
                          card={card}
                          onAction={(cid, actId) => {
                            setDismissedCards((prev) => new Set(prev).add(cid));
                            if (/deny|cancel|dismiss/i.test(actId) && effectivePendingApproval) {
                              void run.decide(effectivePendingApproval.id, false);
                            }
                          }}
                        />
                      ))}
                  </div>

                  {state.live_draft && !state.live_verified && (
                    <div>
                      <span className="cw-pill-muted">Draft — checking figures…</span>
                    </div>
                  )}

                  {/* Primary Assistant Bubble (flat, no border in dark mode, 300ms stream fade) */}
                  {(replyMd || (active && state.live_text)) && (
                    <div className="cw-bubble-bot cw-stream-fade">
                      <MarkdownText text={replyMd || state.live_text} />
                      {citationItems.length > 0 && (
                        <div className="cw-citations" aria-label="Cited files">
                          {citationItems.map((c) => (
                            <button
                              key={c.vpath || c.name}
                              type="button"
                              className="cw-citation-chip"
                              onClick={() => void handlePreviewFile(c)}
                            >
                              {c.name}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  )}

                  {/* Calm error / interrupted notice */}
                  {(state.terminal === 'error' || state.done?.status === 'failed') && (
                    <div className="cw-calm-note" role="status">
                      <span>
                        {state.error?.message || 'Stopped before finishing. Try again or inspect the steps.'}
                      </span>
                      <div className="cw-calm-note-actions">
                        <button
                          type="button"
                          className="cw-btn cw-btn-primary"
                          onClick={() => retryPrompt(state.prompt)}
                        >
                          Try again
                        </button>
                        <button
                          type="button"
                          className="cw-btn"
                          onClick={() => setInspectorOpen(true)}
                        >
                          Inspect
                        </button>
                      </div>
                    </div>
                  )}

                  {state.interrupted && !state.done && (
                    <div className="cw-calm-note" role="status">
                      <span>Paused before finishing. Resume from where it stopped?</span>
                      <button
                        type="button"
                        disabled={run.busy}
                        onClick={() => void run.resume()}
                        className="cw-btn cw-btn-primary"
                      >
                        Resume
                      </button>
                    </div>
                  )}

                  {state.missing_input && (
                    <div className="cw-inline-card">
                      <div className="cw-inline-card-head">
                        <span className="cw-inline-card-title">
                          Add {state.missing_input.query || 'contact'} to send
                        </span>
                      </div>
                      <div className="cw-quick-contact-row">
                        <input
                          type="text"
                          value={quickContact.name || state.missing_input.query || ''}
                          onChange={(e) => setQuickContact({ ...quickContact, name: e.target.value })}
                          placeholder="Name"
                          aria-label="Contact name"
                        />
                        <input
                          type="email"
                          value={quickContact.email}
                          onChange={(e) => setQuickContact({ ...quickContact, email: e.target.value })}
                          placeholder="Email address"
                          aria-label="Contact email"
                        />
                        <button
                          type="button"
                          className="cw-btn cw-btn-primary"
                          onClick={() => {
                            const n = (quickContact.name || state.missing_input?.query || '').trim();
                            const em = quickContact.email.trim();
                            if (!n || !em) return;
                            void addContact(n, em, '')
                              .then(() => {
                                setQuickContactMsg(`Added ${n}. Retry to continue.`);
                                void refreshAuxiliary();
                              })
                              .catch((err: unknown) =>
                                setQuickContactMsg(err instanceof Error ? err.message : 'Failed to save contact.'),
                              );
                          }}
                        >
                          Save
                        </button>
                      </div>
                      {quickContactMsg && <div className="ring-muted">{quickContactMsg}</div>}
                    </div>
                  )}

                  {/* D3 #6 & #7: Collapsed Steps pill; reasoning ONLY appears inside expanded Steps when reasoning='on' */}
                  {!active && (plainSteps.length > 0 || state.done || state.activity_summary) && (
                    <div className="cw-steps-wrap">
                      <button
                        type="button"
                        className="cw-steps-pill"
                        aria-expanded={stepsExpanded}
                        onClick={() => setStepsExpanded((v) => !v)}
                        data-testid="steps-pill"
                      >
                        <span aria-hidden="true" className={`cw-steps-chev${stepsExpanded ? ' open' : ''}`}>
                          <ChevronDownIcon size={14} />
                        </span>
                        <span>
                          Steps · {plainSteps.length} step{plainSteps.length === 1 ? '' : 's'}
                          {state.memory_changes.length > 0
                            ? ` · ${state.memory_changes.length} saved`
                            : ''}
                          {` · ${durationSecs}s`}
                        </span>
                        {failedStepsCount > 0 && (
                          <span className={state.done?.status === 'completed' ? 'cw-pill-muted' : 'cw-steps-fail-badge'}>
                            {failedStepsCount} {state.done?.status === 'completed' ? 'retried' : 'failed'}
                          </span>
                        )}
                      </button>

                      {stepsExpanded && (
                        <div className="cw-steps-panel">
                          <ul className="cw-worked-list">
                            {plainSteps.map((s) => (
                              <li key={s.step_id} className="cw-worked-step">
                                <StatusDot tone={s.ok ? 'ok' : 'bad'} />
                                <span>{s.label}</span>
                                {!s.ok && (
                                  <button
                                    type="button"
                                    className="cw-mini-btn"
                                    onClick={() =>
                                      setShownStepErrors((prev) => {
                                        const next = new Set(prev);
                                        if (next.has(s.step_id)) next.delete(s.step_id);
                                        else next.add(s.step_id);
                                        return next;
                                      })
                                    }
                                  >
                                    {shownStepErrors.has(s.step_id) ? 'Hide error' : 'Show error'}
                                  </button>
                                )}
                                {s.agent && agentNames[s.agent] && (
                                  <span className="cw-step-agent">{agentNames[s.agent]}</span>
                                )}
                                {!s.ok && shownStepErrors.has(s.step_id) && (
                                  <div className="cw-step-err-detail">
                                    {s.error || state.error?.message || 'Step did not complete.'}
                                  </div>
                                )}
                              </li>
                            ))}
                          </ul>

                          {displayPrefs.reasoning === 'on' && state.thinking.length > 0 && (
                            <div className="cw-steps-reasoning">
                              <div className="cw-section-label">REASONING</div>
                              {state.thinking.map((th, idx) => (
                                <div key={`${th.step_id}-${idx}`} className="cw-steps-reason-line">
                                  {plainProgressText(th.text)}
                                </div>
                              ))}
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  )}

                  {/* Hover actions */}
                  {!active && replyMd && (
                    <div className="cw-msg-actions">
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => copyText(state.run_id ?? 'cur', replyMd)}
                      >
                        {copiedId === (state.run_id ?? 'cur') ? 'Copied' : 'Copy'}
                      </button>
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => retryPrompt(state.prompt)}
                      >
                        Retry
                      </button>
                      {state.prompt && (
                        <button
                          type="button"
                          className="cw-action-btn"
                          onClick={() => handleEditPrompt(state.prompt)}
                          data-testid="edit-prompt-current"
                        >
                          Edit prompt
                        </button>
                      )}
                      <button
                        type="button"
                        className={
                          feedbackMap[state.run_id ?? 'cur'] === 'up'
                            ? 'cw-action-btn active'
                            : 'cw-action-btn'
                        }
                        aria-label="Helpful"
                        title="Helpful"
                        disabled={Boolean(state.run_id && feedbackPending[state.run_id])}
                        onClick={() => void handleFeedback(state.run_id, 'up', state.prompt)}
                      >
                        <ThumbsUpIcon size={13} />
                      </button>
                      <button
                        type="button"
                        className={
                          feedbackMap[state.run_id ?? 'cur'] === 'down'
                            ? 'cw-action-btn active'
                            : 'cw-action-btn'
                        }
                        aria-label="Needs improvement"
                        title="Needs improvement"
                        disabled={Boolean(state.run_id && feedbackPending[state.run_id])}
                        onClick={() => void handleFeedback(state.run_id, 'down', state.prompt)}
                      >
                        <ThumbsDownIcon size={13} />
                      </button>
                      {state.run_id && feedbackPending[state.run_id] ? (
                        <span className="cw-feedback-state">Saving…</span>
                      ) : state.run_id && feedbackStatus[state.run_id] === 'saved' ? (
                        <span className="cw-feedback-state">Saved</span>
                      ) : null}
                      <button
                        type="button"
                        className="cw-action-btn"
                        onClick={() => setInspectorOpen((v) => !v)}
                      >
                        Inspect
                      </button>
                    </div>
                  )}
                </div>
              </div>
            </div>
          )}

          <div ref={endRef} />
        </div>
        {!feedPinned && (
          <div className="cw-jump-wrap" role="status" aria-label="More messages below">
            <button
              type="button"
              className="cw-scroll-jump-btn"
              data-testid="cw-jump-latest-btn"
              onClick={jumpFeedToBottom}
              aria-label="Jump to latest messages"
            >
              <span aria-hidden="true" className="cw-jump-icon">
                <ChevronDownIcon size={13} />
              </span>
              <span>Jump to latest</span>
            </button>
          </div>
        )}

        {/* Thread-scoped Undo toast */}
        {toast && (!toast.threadId || toast.threadId === selectedThreadId) && (
          <div className="cw-toast" role="status" aria-live="polite">
            <span>{toast.text}</span>
            {toast.journalId && (
              <button
                type="button"
                className="cw-toast-undo"
                onClick={() => void handleUndoMemory(toast.journalId!)}
              >
                Undo
              </button>
            )}
            <button
              type="button"
              className="cw-toast-close"
              aria-label="Dismiss notification"
              title="Dismiss"
              onClick={() => setToast(null)}
            >
              <CloseIcon size={14} />
            </button>
          </div>
        )}

        {editPromptNote && (
          <div className="cw-queue-banner" role="status" data-testid="edit-prompt-banner">
            <span>{editPromptNote}</span>
            <button
              type="button"
              className="cw-mini-btn"
              onClick={() => setEditPromptNote(null)}
            >
              Dismiss
            </button>
          </div>
        )}

        {/* D3 #1 Queue banner above composer while running */}
        {queuedPrompt && (
          <div className="cw-queue-banner" role="status" data-testid="queue-banner">
            <span>
              Will send when {activeCoworker.name} finishes: “{cleanThreadTitle(queuedPrompt.text)}”
            </span>
            <button
              type="button"
              className="cw-mini-btn"
              onClick={() => {
                setInstruction(queuedPrompt.text);
                setQueuedPrompt(null);
              }}
            >
              Cancel
            </button>
          </div>
        )}

        {showCoderBanner && (
          <div className="cw-coder-banner" role="status" data-testid="coder-model-banner">
            <span>
              Using {effectiveModelId} (tuned for code) — chat and tool calls work much better with{' '}
              {preferredChatModelId}.
            </span>
            <span className="cw-coder-banner-actions">
              <button
                type="button"
                className="cw-mini-btn cw-coder-banner-switch"
                onClick={() => {
                  if (preferredChatModelId) void modelSel.selectModel(preferredChatModelId);
                }}
                data-testid="coder-model-switch"
              >
                Switch
              </button>
              <button
                type="button"
                className="cw-coder-banner-dismiss"
                aria-label="Dismiss model suggestion"
                title="Dismiss"
                onClick={() => setCoderBannerDismissed(true)}
              >
                ×
              </button>
            </span>
          </div>
        )}

        {/* D2 Pill Composer fixed at bottom */}
        <div
          className={`cw-composer-wrap ${dragOver ? 'drag-over' : ''}`}
          onDragOver={(e) => {
            e.preventDefault();
            setDragOver(true);
          }}
          onDragLeave={() => setDragOver(false)}
          onDrop={handleDrop}
        >
          {attachments.length > 0 && (
            <div className="cw-attach-chips" aria-label="Attached files">
              {attachments.map((p) => (
                <span key={p} className="cw-attach-chip">
                  <span>{displayNameForFilePath(p)}</span>
                  <button
                    type="button"
                    aria-label={`Remove ${displayNameForFilePath(p)}`}
                    title="Remove attachment"
                    onClick={() => setAttachments((prev) => prev.filter((x) => x !== p))}
                  >
                    <CloseIcon size={12} />
                  </button>
                </span>
              ))}
            </div>
          )}

          {mentionOpen && (
            <div className="cw-mention-popover" role="listbox" aria-label="Mention coworker">
              {mentionRoster.length === 0 ? (
                <div className="cw-mention-empty">No matching coworker</div>
              ) : (
                mentionRoster.map((cw, idx) => (
                  <button
                    key={cw.id}
                    type="button"
                    role="option"
                    aria-selected={idx === mentionIndex}
                    className={idx === mentionIndex ? 'cw-mention-opt active' : 'cw-mention-opt'}
                    onClick={() => insertMention(cw)}
                  >
                    <CoworkerAvatar
                      coworkerId={cw.id}
                      name={cw.name}
                      initials={cw.avatar}
                      color={cw.avatarColor}
                      glyph={cw.avatarGlyph}
                      size={20}
                    />
                    <span className="cw-mention-name">@{cw.name}</span>
                    <span className="cw-mention-role">{cw.role}</span>
                  </button>
                ))
              )}
            </div>
          )}

          {slashMatches.length > 0 && (
            <div className="cw-mention-popover" role="listbox" aria-label="Commands">
              {slashMatches.map((cmd, idx) => (
                <button
                  key={cmd.name}
                  type="button"
                  role="option"
                  aria-selected={idx === slashIndex}
                  className={idx === slashIndex ? 'cw-mention-opt active' : 'cw-mention-opt'}
                  onClick={() => runSlash(cmd)}
                >
                  <span className="cw-mention-name">/{cmd.name}</span>
                  <span className="cw-mention-role">{cmd.hint}</span>
                </button>
              ))}
            </div>
          )}

          {attachOpen && (
            <div className="cw-attach-popover" role="region" aria-label="Attach file or folder">
              <div className="cw-attach-popover-row">
                <input
                  type="text"
                  value={attachPathInput}
                  onChange={(e) => setAttachPathInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && attachPathInput.trim()) {
                      e.preventDefault();
                      addAttachments([attachPathInput.trim()]);
                      setAttachPathInput('');
                      setAttachOpen(false);
                    } else if (e.key === 'Escape') {
                      setAttachOpen(false);
                    }
                  }}
                  placeholder="Paste file path or documents:/file.pdf…"
                  aria-label="File path to attach"
                />
                <button
                  type="button"
                  className="cw-btn cw-btn-primary"
                  onClick={() => {
                    if (!attachPathInput.trim()) return;
                    addAttachments([attachPathInput.trim()]);
                    setAttachPathInput('');
                    setAttachOpen(false);
                  }}
                >
                  Attach
                </button>
                <button
                  type="button"
                  className="cw-btn"
                  onClick={() => filePickerRef.current?.click()}
                >
                  Browse…
                </button>
              </div>
              <input
                ref={filePickerRef}
                type="file"
                multiple
                style={{ display: 'none' }}
                onChange={(e) => {
                  const files = e.target.files ? Array.from(e.target.files) : [];
                  if (files.length > 0) {
                    addAttachments(files.map((f) => (f as File & { path?: string }).path || f.name));
                    setAttachOpen(false);
                  }
                  e.target.value = '';
                }}
              />
            </div>
          )}

          <form
            className="cw-pill-composer"
            onSubmit={(e) => {
              e.preventDefault();
              if (active && !instruction.trim() && attachments.length === 0) {
                handleStopRun();
                return;
              }
              void sendPrompt(instruction);
            }}
          >
            <textarea
              ref={inputRef}
              rows={1}
              value={instruction}
              onChange={(e) => handleComposerChange(e.target.value)}
              onPaste={handlePaste}
              onKeyDown={(e) => {
                if (mentionOpen && mentionRoster.length > 0) {
                  if (e.key === 'ArrowDown') {
                    e.preventDefault();
                    setMentionIndex((i) => (i + 1) % mentionRoster.length);
                    return;
                  }
                  if (e.key === 'ArrowUp') {
                    e.preventDefault();
                    setMentionIndex((i) => (i - 1 + mentionRoster.length) % mentionRoster.length);
                    return;
                  }
                  if (e.key === 'Enter' || e.key === 'Tab') {
                    e.preventDefault();
                    if (mentionRoster[mentionIndex]) insertMention(mentionRoster[mentionIndex]);
                    return;
                  }
                  if (e.key === 'Escape') {
                    e.preventDefault();
                    setMentionOpen(false);
                    setMentionQuery('');
                    return;
                  }
                } else if (mentionOpen && e.key === 'Escape') {
                  e.preventDefault();
                  setMentionOpen(false);
                  setMentionQuery('');
                  return;
                }
                if (slashMatches.length > 0) {
                  const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
                  if (step !== 0) {
                    e.preventDefault();
                    setSlashIndex((i) => (i + step + slashMatches.length) % slashMatches.length);
                    return;
                  }
                  if (e.key === 'Enter' || e.key === 'Tab') {
                    e.preventDefault();
                    runSlash(slashMatches[slashIndex] ?? slashMatches[0]);
                    return;
                  }
                  if (e.key === 'Escape') {
                    e.preventDefault();
                    setInstruction('');
                    return;
                  }
                }
                const recalling = recallIndex !== null || instruction === '';
                if (recalling && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
                  const next = (recallIndex ?? -1) + (e.key === 'ArrowUp' ? 1 : -1);
                  if (next < sentRef.current.length && (recallIndex !== null || next >= 0)) {
                    e.preventDefault();
                    setRecallIndex(next < 0 ? null : next);
                    setInstruction(next < 0 ? '' : sentRef.current[next]);
                  }
                  return;
                }
                if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  void sendPrompt(instruction, attachments, e.altKey);
                }
              }}
              placeholder={
                active
                  ? `Add something for ${activeCoworker.name}… (Alt+Enter to send it afterwards)`
                  : `Message ${activeCoworker.name}…  @ for a coworker, / for commands`
              }
              aria-label={`Message ${activeCoworker.name}`}
              className="cw-composer-textarea"
            />

            <div className="cw-composer-footer">
              <div className="cw-composer-footer-left">
                <button
                  type="button"
                  className="cw-composer-plus-btn"
                  aria-label="Attach file or path"
                  title="Attach file or path"
                  aria-expanded={attachOpen}
                  onClick={() => {
                    setAttachOpen((v) => !v);
                    setMentionOpen(false);
                  }}
                >
                  <PlusIcon size={16} />
                </button>

                <button
                  type="button"
                  className="cw-tool-icon-btn"
                  aria-label="Tag coworker with @"
                  title="Tag coworker with @"
                  aria-expanded={mentionOpen}
                  onClick={() => {
                    setMentionOpen((v) => {
                      const next = !v;
                      if (next) {
                        setMentionQuery('');
                        setMentionIndex(0);
                      }
                      return next;
                    });
                    setAttachOpen(false);
                  }}
                >
                  <AtSignIcon size={15} />
                </button>
              </div>

              <div className="cw-composer-footer-right">
                <ComposerModelControls
                  models={modelSel.models}
                  modelResident={modelSel.modelResident}
                  selectedModelId={modelSel.selectedModelId}
                  loadingModelId={modelSel.loadingModelId}
                  enableThinking={modelSel.enableThinking}
                  onSelectModel={(id) => void modelSel.selectModel(id)}
                  onToggleThinking={() => void modelSel.toggleThinking()}
                  disabled={run.busy}
                  modelError={modelSel.modelError}
                />

                {active && !instruction.trim() && attachments.length === 0 ? (
                  <button
                    type="submit"
                    className="cw-circle-stop-btn"
                    aria-label="Stop current run"
                    title="Stop"
                    data-testid="composer-stop-btn"
                  >
                    <StopSquareIcon size={13} />
                  </button>
                ) : (
                  <button
                    type="submit"
                    disabled={!instruction.trim() && attachments.length === 0}
                    className={`cw-circle-send-btn ${
                      instruction.trim() || attachments.length > 0 ? 'ready' : ''
                    }`}
                    aria-label={active ? 'Add to the current work' : 'Send message'}
                    title={active ? 'Add to the current work' : 'Send'}
                    data-testid="composer-send-btn"
                  >
                    <SendArrowIcon size={16} />
                  </button>
                )}
              </div>
            </div>
          </form>
          <div className="cw-composer-hint" aria-hidden="true">
            <span><Kbd>enter</Kbd> send</span>
            <span className="cw-composer-hint-sep">·</span>
            <span><Kbd>shift enter</Kbd> new line</span>
            <span className="cw-composer-hint-sep">·</span>
            <span><Kbd>ctrl n</Kbd> new chat</span>
          </div>
        </div>
      </section>

      {/* D2 Right Panel (380px, tabs: Overview | Files | Threads | Settings | Preview) */}
      {rightOpen && !inspectorOpen && (
        <aside className="cw-right-panel" aria-label="Details panel" data-testid="right-panel">
          <div className="cw-right-tabs-wrap">
            <Tabs
              ariaLabel="Right panel sections"
              value={rightTab}
              onChange={(tab) => setRightTab(tab)}
              items={[
                { id: 'overview', label: 'Overview' },
                { id: 'files', label: 'Files' },
                { id: 'threads', label: 'Threads' },
                { id: 'settings', label: 'Settings' },
                ...(preview
                  ? [{ id: 'preview' as const, label: 'Preview', testId: 'right-tab-preview-btn' }]
                  : []),
              ]}
            />
          </div>

          <div className="cw-right-body">
            {rightTab === 'preview' && preview && (
              <div className="cw-right-tab-stack cw-side-preview" data-testid="right-preview-panel">
                <div className="cw-side-preview-bar">
                  <button
                    type="button"
                    className="cw-mini-btn"
                    onClick={() => {
                      setRightTab('overview');
                      setPreview(null);
                    }}
                    data-testid="preview-back-overview-btn"
                  >
                    Back to Overview
                  </button>
                  <div className="cw-ctx-file-actions">
                    <button
                      type="button"
                      className="cw-mini-btn"
                      disabled={preview.loading || !preview.text}
                      onClick={() => copyText('preview', preview.text)}
                      data-testid="preview-copy-btn"
                    >
                      {copiedId === 'preview' ? 'Copied' : 'Copy'}
                    </button>
                    {preview.id && (
                      <button
                        type="button"
                        className="cw-mini-btn"
                        onClick={() => void downloadArtifact(preview.id!, preview.name)}
                        data-testid="preview-download-btn"
                      >
                        Download
                      </button>
                    )}
                    <button
                      type="button"
                      className="cw-mini-btn"
                      onClick={() => setPreviewExpanded(true)}
                      data-testid="preview-expand-btn"
                    >
                      Expand
                    </button>
                  </div>
                </div>
                <div className="cw-ctx-card cw-side-preview-card">
                  <div className="cw-preview-title">{preview.name}</div>
                  {preview.vpath && <div className="cw-preview-vpath font-mono">{preview.vpath}</div>}
                  <div className="cw-preview-body">
                    {preview.loading && <div className="ring-muted">Loading preview…</div>}
                    {preview.error && <div className="ring-muted">{preview.error}</div>}
                    {!preview.loading && !preview.error && (
                      <>
                        <pre className="ring-preview-pre">{preview.text}</pre>
                        {preview.truncated && <div className="ring-muted">Showing first part of file.</div>}
                      </>
                    )}
                  </div>
                </div>
              </div>
            )}

            {rightTab === 'overview' && (
              <CoworkerAvatarLiveContext.Provider value={activeCoworker.name.toLowerCase().trim()}>
                <ContextPanel
                  coworker={activeCoworker}
                  agentNames={agentNames}
                  state={{
                    ...state,
                    thread_files: effectiveFiles,
                    pending_approval: effectivePendingApproval,
                    cards: state.cards.filter(
                      (c) =>
                        !isApprovalCardDuplicate(c) &&
                        !(approvalStale && c.kind === 'approval' && c.status === 'pending' && !c.is_routine),
                    ),
                  }}
                  journals={journals}
                  undoOutcomes={run.undoOutcomes}
                  routines={routines}
                  contacts={contacts}
                  previewingVpath={preview?.vpath}
                  onPreviewFile={(item) => void handlePreviewFile(item)}
                  onDownloadArtifact={(id, name) => void downloadArtifact(id, name)}
                  onRevealPath={handleRevealPath}
                  onUndoMemory={(jid) => void handleUndoMemory(jid)}
                  onUndoJournal={(jid) => void run.undo(jid)}
                  onToggleRoutine={(r) => void handleToggleRoutine(r)}
                  onJumpToApproval={() => {
                    document.querySelector('.ring-approval')?.scrollIntoView({ behavior: 'smooth', block: 'center' });
                  }}
                />
              </CoworkerAvatarLiveContext.Provider>
            )}

            {rightTab === 'files' && (
              <div className="cw-right-tab-stack" data-testid="right-tab-files">
                <div className="cw-files-controls">
                  <input
                    type="search"
                    value={filesSearch}
                    onChange={(e) => setFilesSearch(e.target.value)}
                    placeholder="Filter files…"
                    aria-label="Filter files"
                  />
                  <select
                    value={filesSort}
                    onChange={(e) => setFilesSort(e.target.value as 'recent' | 'name')}
                    aria-label="Sort files"
                  >
                    <option value="recent">Recent</option>
                    <option value="name">Name</option>
                  </select>
                </div>

                {filteredRightFiles.length === 0 ? (
                  <div className="cw-d7-inline-empty">
                    <div className="cw-d7-title">No files yet.</div>
                    <p className="cw-d7-body">
                      Files you attach and files your coworkers make show up here.
                    </p>
                  </div>
                ) : (
                  <ul className="cw-ctx-file-list">
                    {filteredRightFiles.map((f) => (
                      <li key={f.vpath} className="cw-ctx-card cw-ctx-file-row">
                        <div className="cw-ctx-file-meta">
                          <span className="cw-ctx-file-name" title={f.vpath}>
                            {f.name}
                          </span>
                          <span className="cw-ctx-file-role">{f.role}</span>
                        </div>
                        <div className="cw-ctx-file-actions">
                          <button
                            type="button"
                            className="cw-mini-btn"
                            onClick={() => void handlePreviewFile({ name: f.name, vpath: f.vpath })}
                          >
                            Preview
                          </button>
                          <button
                            type="button"
                            className="cw-mini-btn"
                            onClick={() => handleRevealPath(f.vpath)}
                          >
                            Workspace folder
                          </button>
                        </div>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}

            {rightTab === 'threads' && (
              <div className="cw-right-tab-stack" data-testid="right-tab-threads">
                <div className="cw-threads-head-row">
                  <span className="cw-section-label">{activeCoworker.name.toUpperCase()} CONVERSATIONS</span>
                  <div className="cw-ctx-file-actions">
                    <button
                      type="button"
                      className="cw-mini-btn"
                      onClick={() => void handleExportMarkdown()}
                      data-testid="threads-export-md-btn"
                    >
                      Export Markdown
                    </button>
                    <button
                      type="button"
                      className="cw-mini-btn"
                      onClick={() => newThread(activeCoworker.id)}
                    >
                      + New thread
                    </button>
                  </div>
                </div>
                {coworkerThreads.length === 0 ? (
                  <div className="cw-d7-inline-empty">
                    <div className="cw-d7-title">Start a thread</div>
                    <p className="cw-d7-body">Send a message to begin working with {activeCoworker.name}.</p>
                  </div>
                ) : (
                  <div className="cw-right-thread-list">
                    {coworkerThreads.map((t) => {
                      const label = customTitles[t.thread_id] ?? cleanThreadTitle(t.title);
                      const pinned = isThreadPinned(t);
                      const isDelConfirm = confirmDeleteThreadId === t.thread_id;
                      if (renamingId === t.thread_id) {
                        return (
                          <form
                            key={t.thread_id}
                            className="cw-ctx-card"
                            onSubmit={(e) => {
                              e.preventDefault();
                              void handleRenameThread(t, renameDraft);
                            }}
                          >
                            <input
                              type="text"
                              autoFocus
                              value={renameDraft}
                              onChange={(e) => setRenameDraft(e.target.value)}
                              onKeyDown={(e) => {
                                if (e.key === 'Escape') setRenamingId(null);
                              }}
                              aria-label="Rename thread"
                            />
                          </form>
                        );
                      }
                      return (
                        <div
                          key={t.thread_id}
                          className={`cw-ctx-card cw-right-thread-row ${t.thread_id === selectedThreadId ? 'active' : ''}`}
                        >
                          <button
                            type="button"
                            className="cw-right-thread-btn"
                            onClick={() => void selectThread(t, activeCoworker.id)}
                          >
                            <span className="cw-ctx-file-name">
                              {pinned ? '★ ' : ''}
                              {label}
                            </span>
                            <span className="cw-ctx-file-role">
                              {formatRelativeTime(t.updated_at || t.created_at)}
                            </span>
                          </button>
                          <div className="cw-ctx-file-actions">
                            <button
                              type="button"
                              className="cw-mini-btn"
                              onClick={() => {
                                setRenamingId(t.thread_id);
                                setRenameDraft(label);
                              }}
                            >
                              Rename
                            </button>
                            <button
                              type="button"
                              className="cw-mini-btn"
                              onClick={() => void handleTogglePinThread(t)}
                            >
                              {pinned ? 'Unpin' : 'Pin'}
                            </button>
                            <button
                              type="button"
                              className="cw-mini-btn"
                              onClick={() => void handleToggleArchiveThread(t)}
                            >
                              Archive
                            </button>
                            {isDelConfirm ? (
                              <>
                                <button
                                  type="button"
                                  className="cw-mini-btn cw-mini-btn-danger"
                                  onClick={() => void handleDeleteThread(t)}
                                  data-testid={`thread-del-yes-${t.thread_id}`}
                                >
                                  Confirm
                                </button>
                                <button
                                  type="button"
                                  className="cw-mini-btn"
                                  onClick={() => setConfirmDeleteThreadId(null)}
                                >
                                  Cancel
                                </button>
                              </>
                            ) : (
                              <button
                                type="button"
                                className="cw-mini-btn"
                                onClick={() => setConfirmDeleteThreadId(t.thread_id)}
                                data-testid={`thread-del-${t.thread_id}`}
                              >
                                Delete
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}

            {rightTab === 'settings' && (
              <div className="cw-right-tab-stack" data-testid="right-tab-settings">
                {/* DESIGN.md D5: Brain card (Model · Backup model) */}
                <section className="cw-ctx-card">
                  <div className="cw-ctx-title">Brain</div>
                  <label className="cw-settings-field-row">
                    <span>Model</span>
                    <select
                      className="cw-settings-select"
                      value={modelSel.selectedModelId ?? ''}
                      aria-label="Primary model"
                      onChange={(e) => {
                        const val = e.target.value;
                        void modelSel.selectModel(val || null);
                      }}
                    >
                      <option value="">Auto (role routed)</option>
                      {modelSel.models.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.id}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="cw-settings-field-row">
                    <span>Backup model</span>
                    <select
                      className="cw-settings-select"
                      value={backupModels[activeCoworker.id] ?? ''}
                      aria-label="Backup model"
                      onChange={(e) => {
                        const val = e.target.value;
                        setBackupModels((prev) => {
                          const next = { ...prev, [activeCoworker.id]: val };
                          writeJsonMap(BACKUP_MODEL_KEY, next);
                          return next;
                        });
                      }}
                    >
                      <option value="">Stay on primary</option>
                      {modelSel.models.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.id}
                        </option>
                      ))}
                    </select>
                  </label>
                </section>

                {/* Look card (VISI head-only face & reaction customizer + fallback badge style) */}
                <section className="cw-ctx-card">
                  <div className="cw-ctx-title">Look</div>
                  <VisiFacePicker
                    coworkerId={activeCoworker.id}
                    coworkerName={activeCoworker.name}
                  />
                  <details className="cw-visi-fallback-details">
                    <summary>Fallback badge style</summary>
                    <div className="cw-settings-preview-row">
                      <CoworkerAvatar
                        coworkerId={activeCoworker.id}
                        name={activeCoworker.name}
                        initials={activeCoworker.avatar}
                        color={activeCoworker.avatarColor}
                        glyph={activeCoworker.avatarGlyph}
                        size={40}
                      />
                      <div>
                        <div className="cw-ctx-coworker-name">{activeCoworker.name}</div>
                        <div className="cw-ctx-coworker-role">{activeCoworker.role}</div>
                      </div>
                    </div>
                    <div className="cw-swatch-grid" role="group" aria-label="Chat colour">
                      {AVATAR_SWATCHES.map((sw) => (
                        <button
                          key={sw}
                          type="button"
                          className={`cw-swatch-btn cw-swatch-${sw} ${activeCoworker.avatarColor === sw ? 'active' : ''}`}
                          aria-label={`Color ${sw}`}
                          aria-pressed={activeCoworker.avatarColor === sw}
                          title={sw}
                          onClick={() => updateCoworkerLook({ color: sw })}
                        />
                      ))}
                    </div>
                    <div className="cw-glyph-row" role="group" aria-label="Avatar glyph">
                      {AVATAR_GLYPHS.map((gl) => (
                        <button
                          key={gl}
                          type="button"
                          className={`cw-glyph-btn ${activeCoworker.avatarGlyph === gl ? 'active' : ''}`}
                          aria-label={gl}
                          title={gl}
                          aria-pressed={activeCoworker.avatarGlyph === gl}
                          onClick={() => updateCoworkerLook({ glyph: gl })}
                        >
                          <AvatarGlyphButtonIcon
                            glyph={gl}
                            initials={activeCoworker.avatar}
                            size={15}
                          />
                        </button>
                      ))}
                    </div>
                  </details>
                </section>

                {/* Knows card (Instructions > · Memories n saved > · Skills >) */}
                <section className="cw-ctx-card">
                  <div className="cw-ctx-title">Knows</div>
                  <div className="cw-settings-link-list">
                    <button
                      type="button"
                      className="cw-settings-link-row"
                      aria-expanded={instructionsOpen}
                      onClick={() => setInstructionsOpen((v) => !v)}
                    >
                      <span>Instructions</span>
                      <span className="cw-settings-link-meta">
                        {(instructionsMap[activeCoworker.id] ?? '').trim() ? 'Custom' : 'Default'}
                        <ChevronRightIcon size={13} />
                      </span>
                    </button>
                    {instructionsOpen && (
                      <div className="cw-settings-inline-box">
                        <textarea
                          rows={3}
                          className="cw-inbox-field"
                          value={instructionsMap[activeCoworker.id] ?? activeCoworker.persona}
                          aria-label={`${activeCoworker.name} instructions`}
                          onChange={(e) => {
                            const val = e.target.value;
                            setInstructionsMap((prev) => {
                              const next = { ...prev, [activeCoworker.id]: val };
                              writeJsonMap(INSTRUCTIONS_KEY, next);
                              return next;
                            });
                          }}
                        />
                      </div>
                    )}

                    <button
                      type="button"
                      className="cw-settings-link-row"
                      data-testid="settings-open-memory"
                      onClick={() =>
                        window.dispatchEvent(
                          new CustomEvent('maos:open-memory', {
                            detail: { scope: activeCoworker.id },
                          }),
                        )
                      }
                    >
                      <span>Memories</span>
                      <span className="cw-settings-link-meta">
                        {coworkerMemIds.length} saved
                        <ChevronRightIcon size={13} />
                      </span>
                    </button>

                    <button
                      type="button"
                      className="cw-settings-link-row"
                      aria-expanded={skillsOpen}
                      onClick={() => setSkillsOpen((v) => !v)}
                    >
                      <span>Skills</span>
                      <span className="cw-settings-link-meta">
                        {activeCoworker.skills.length}
                        <ChevronRightIcon size={13} />
                      </span>
                    </button>
                    {skillsOpen && (
                      <div className="cw-chip-wrap">
                        {activeCoworker.skills.map((sk) => (
                          <span key={sk} className="cw-mini-chip">
                            {sk}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                </section>

                {/* Routines card */}
                <section className="cw-ctx-card">
                  <div className="cw-ctx-title">Routines</div>
                  {routines.filter((r) => r.bot_id === activeCoworker.id).length === 0 ? (
                    <div className="cw-d7-body">No routines scheduled for {activeCoworker.name} yet.</div>
                  ) : (
                    <div className="cw-settings-link-list">
                      {routines
                        .filter((r) => r.bot_id === activeCoworker.id)
                        .map((r) => (
                          <label key={r.id} className="cw-settings-link-row">
                            <span>
                              {r.title_sentence}
                              <span className="cw-settings-sub-meta"> · {r.schedule}</span>
                            </span>
                            <input
                              type="checkbox"
                              checked={r.enabled}
                              onChange={(e) => {
                                const enabled = e.target.checked;
                                void patchRoutine(r.id, { enabled }).then((updated) =>
                                  setRoutines((prev) =>
                                    prev.map((x) => (x.id === r.id ? updated : x)),
                                  ),
                                );
                              }}
                            />
                          </label>
                        ))}
                    </div>
                  )}
                </section>

                {/* Danger card (Clear memory · Remove coworker) */}
                <section className="cw-ctx-card cw-ctx-danger">
                  <div className="cw-ctx-title">Danger</div>
                  {settingsNotice && (
                    <div className="cw-d7-body" role="status">
                      {settingsNotice}
                    </div>
                  )}
                  <div className="cw-settings-danger-row">
                    {!clearMemConfirm ? (
                      <button
                        type="button"
                        className="cw-btn cw-btn-danger"
                        disabled={coworkerMemIds.length === 0}
                        onClick={() => setClearMemConfirm(true)}
                      >
                        Clear memory
                      </button>
                    ) : (
                      <div className="cw-settings-danger-row">
                        <button
                          type="button"
                          className="cw-btn cw-btn-danger"
                          onClick={() => {
                            void clearMemoryV2('coworker', activeCoworker.id, coworkerMemIds)
                              .then((res) => {
                                setCoworkerMemIds([]);
                                setClearMemConfirm(false);
                                setSettingsNotice(
                                  `Cleared ${res.cleared} memories from ${activeCoworker.name}.`,
                                );
                                if (res.journal_id) {
                                  setToast({
                                    id: res.journal_id,
                                    text: `Cleared ${res.cleared} memories from ${activeCoworker.name}`,
                                    journalId: res.journal_id,
                                    threadId: selectedThreadId,
                                  });
                                }
                              })
                              .catch((err: unknown) => {
                                setClearMemConfirm(false);
                                setSettingsNotice(
                                  err instanceof Error ? err.message : 'Could not clear memory.',
                                );
                              });
                          }}
                        >
                          Clear {coworkerMemIds.length} memories from {activeCoworker.name}
                        </button>
                        <button
                          type="button"
                          className="cw-btn"
                          onClick={() => setClearMemConfirm(false)}
                        >
                          Cancel
                        </button>
                      </div>
                    )}

                    <button
                      type="button"
                      className="cw-btn"
                      onClick={() =>
                        setSettingsNotice(
                          activeCoworker.id === 'lead'
                            ? 'Ring Lead cannot be removed.'
                            : 'Built-in role presets stay in your roster.',
                        )
                      }
                    >
                      Remove coworker
                    </button>
                  </div>
                </section>
              </div>
            )}
          </div>
        </aside>
      )}

      <CoworkerInspectorDrawer
        open={inspectorOpen}
        onClose={() => setInspectorOpen(false)}
        state={state}
        active={active}
        agentNames={agentNames}
        availableRoots={availableRoots}
        contacts={contacts}
        editable={editable}
        onEditableChange={setEditable}
        netmon={netmon}
      />

      {/* Optional Expanded Preview Modal (triggered explicitly via Expand button) */}
      {preview && previewExpanded && (
        <div
          className="cw-modal-backdrop"
          role="presentation"
          onClick={() => setPreviewExpanded(false)}
        >
          <div
            className="cw-preview-modal"
            role="dialog"
            aria-modal="true"
            aria-label={`Preview ${preview.name}`}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="cw-preview-head">
              <div>
                <div className="cw-preview-title">{preview.name}</div>
                {preview.vpath && <div className="cw-preview-vpath font-mono">{preview.vpath}</div>}
              </div>
              <button type="button" className="cw-btn" onClick={() => setPreviewExpanded(false)}>
                Close
              </button>
            </div>
            <div className="cw-preview-body">
              {preview.loading && <div className="ring-muted">Loading preview…</div>}
              {preview.error && <div className="ring-muted">{preview.error}</div>}
              {!preview.loading && !preview.error && (
                <>
                  <pre className="ring-preview-pre">{preview.text}</pre>
                  {preview.truncated && <div className="ring-muted">Showing first part of file.</div>}
                </>
              )}
            </div>
          </div>
        </div>
      )}

      {/* D7 Create Coworker Placeholder Modal */}
      {createOpen && (
        <div
          className="cw-modal-backdrop"
          role="presentation"
          onClick={() => setCreateOpen(false)}
        >
          <div
            className="cw-preview-modal"
            role="dialog"
            aria-modal="true"
            aria-label="Create coworker"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="cw-preview-head">
              <div className="cw-preview-title">Create coworker</div>
              <button type="button" className="cw-btn" onClick={() => setCreateOpen(false)}>
                Close
              </button>
            </div>
            <div className="cw-preview-body cw-create-placeholder">
              <CoworkerAvatar
                coworkerId="new"
                name="New"
                initials="CW"
                color="teal"
                glyph="specialist"
                size={64}
              />
              <h3 className="cw-d7-title">Meet your next coworker.</h3>
              <p className="cw-d7-body">
                Connect your data and MAOS suggests specialized coworkers tailored to your files. Custom creation finishes in CW-12.
              </p>
              <button
                type="button"
                className="cw-btn cw-btn-primary"
                onClick={() => setCreateOpen(false)}
              >
                Done
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
