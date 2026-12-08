// P1.1–P1.7 Coworker Workspace (#/ring, #/ring/<run_id>):
// Roster + day-grouped threads with search, reply-first conversation canvas,
// collapsed "Worked for Xs · N steps" row, Inspector drawer, right Context panel,
// non-blocking inline cards, one-line Undo toast, and drop/chip/@ composer.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { downloadArtifact, fetchNetmon } from '../api/client';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { AtSignIcon, PaperclipIcon, SearchIcon } from '../components/icons';
import { MarkdownText } from '../components/MarkdownText';
import { ApprovalCard } from './ApprovalCard';
import { ContextPanel } from './ContextPanel';
import {
  buildCoworkerRoster,
  buildPlainActivitySteps,
  buildSuggestionChips,
  cleanThreadTitle,
  displayNameForFilePath,
  extractPathsFromText,
  formatRelativeTime,
  groupThreadsByDay,
  type CoworkerProfile,
} from './coworkerHelpers';
import { CoworkerInspectorDrawer } from './CoworkerInspectorDrawer';
import { publishRingStage, seedDisplayPrefsFromConfig, useDisplayPrefs } from './displayPrefs';
import { PlanCard } from './PlanCard';
import {
  addContact,
  fetchArtifactTextPreview,
  getDiscoveryStatus,
  getRingConfig,
  getThreadDetail,
  getThreadFiles,
  isRingDisabled,
  listContacts,
  listRecipes,
  listRoutines,
  listRuns,
  listThreads,
  listUndo,
  patchRoutine,
  undoMemoryJournal,
} from './ringClient';
import type {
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
import { StepFeed } from './StepFeed';
import { useModelSelector } from './useModelSelector';
import { useRingRun } from './useRingRun';
import './ring.css';

const PINNED_KEY = 'maos:cw:pinned-threads';
const TITLES_KEY = 'maos:cw:thread-titles';
const HIDDEN_KEY = 'maos:cw:hidden-threads';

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

function readJsonMap(key: string): Record<string, string> {
  try {
    const raw = window.localStorage.getItem(key);
    const obj = raw ? (JSON.parse(raw) as unknown) : {};
    return obj && typeof obj === 'object' ? (obj as Record<string, string>) : {};
  } catch {
    return {};
  }
}

function writeJsonMap(key: string, map: Record<string, string>): void {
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
        compacted_summary: '',
        active_run_id: isActive ? r.run_id : null,
        waiting_approval: r.status === 'waiting_approval',
        run_count: 1,
        created_at: r.created_at,
        updated_at: r.finished_at || r.created_at,
      });
    } else {
      existing.run_count += 1;
      if (isActive && !existing.active_run_id) existing.active_run_id = r.run_id;
      if (r.status === 'waiting_approval') existing.waiting_approval = true;
    }
  }
  return [...byThread.values()];
}

function inferCoworkerForText(text: string, roster: CoworkerProfile[]): CoworkerProfile {
  const lead = roster[0] ?? {
    id: 'lead',
    name: 'Ring',
    role: 'Front desk · routes work',
    avatar: 'RI',
    colorIndex: 0,
    greeting: 'Hi — tell me what you need done, or tag a coworker with @.',
    persona: '',
    skills: [],
  };
  const m = /@([A-Za-z0-9_-]+)/.exec(text);
  if (m) {
    const needle = m[1].toLowerCase();
    const hit = roster.find((c) => c.id.toLowerCase() === needle || c.name.toLowerCase() === needle);
    if (hit) return hit;
  }
  return lead;
}

interface PreviewState {
  name: string;
  vpath?: string;
  loading: boolean;
  text: string;
  truncated: boolean;
  error: string | null;
}

interface InlineCardViewProps {
  card: CardPayload;
  onAction: (cardId: string, actionId: string) => void;
}

interface CardActionBtn {
  id: string;
  label: string;
  style?: string;
}

function InlineCardView({ card, onAction }: InlineCardViewProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    if (!card.expires_at) return;
    const t = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(t);
  }, [card.expires_at]);

  const expired = Boolean(card.expires_at && Number.isFinite(Date.parse(card.expires_at)) && Date.parse(card.expires_at) <= nowMs);
  const rawTier = typeof card.payload?.tier === 'string' ? card.payload.tier : '';
  const isStrict = rawTier === 'strict';
  const rawActions = Array.isArray(card.payload?.actions) ? (card.payload.actions as CardActionBtn[]) : null;
  const actions: CardActionBtn[] =
    rawActions ??
    (card.kind === 'approval'
      ? [
          { id: 'deny', label: 'Deny', style: 'deny' },
          { id: 'allow', label: 'Allow', style: 'primary' },
        ]
      : [{ id: 'dismiss', label: 'OK' }]);

  return (
    <div className="cw-inline-card" role="region" aria-label={card.title}>
      <div className="cw-inline-card-head">
        <span className="cw-inline-card-title">{card.title}</span>
        {expired && <span className="cw-pill-denied">Expired · denied</span>}
      </div>
      {card.body && <p className="cw-inline-card-body">{card.body}</p>}
      {actions.length > 0 && (
        <div className="cw-inline-card-actions">
          {actions.map((act) => {
            if (isStrict && /always/i.test(act.id + act.label)) return null;
            const disabled = expired && act.style !== 'deny';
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
  );
}

export function RingWorkspaceView() {
  const run = useRingRun();
  const { state } = run;
  const modelSel = useModelSelector();
  const [displayPrefs] = useDisplayPrefs();

  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [recipes, setRecipes] = useState<RingRecipe[]>([]);
  const [runs, setRuns] = useState<RingRunSummary[]>([]);
  const [threads, setThreads] = useState<RingThreadSummary[]>([]);
  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(null);
  const [threadTurns, setThreadTurns] = useState<RingRunSummary[]>([]);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(() => runHashId());
  const [activeCoworkerId, setActiveCoworkerId] = useState<string>('lead');

  const [searchQuery, setSearchQuery] = useState('');
  const [pinnedIds, setPinnedIds] = useState<Set<string>>(() => readJsonSet(PINNED_KEY));
  const [customTitles, setCustomTitles] = useState<Record<string, string>>(() => readJsonMap(TITLES_KEY));
  const [hiddenIds, setHiddenIds] = useState<Set<string>>(() => readJsonSet(HIDDEN_KEY));
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [menuThreadId, setMenuThreadId] = useState<string | null>(null);

  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [contextOpen, setContextOpen] = useState(true);
  const [stepsExpanded, setStepsExpanded] = useState(false);
  const [editable, setEditable] = useState(false);

  const [instruction, setInstruction] = useState('');
  const [attachments, setAttachments] = useState<string[]>([]);
  const [dragOver, setDragOver] = useState(false);
  const [attachOpen, setAttachOpen] = useState(false);
  const [attachPathInput, setAttachPathInput] = useState('');
  const [mentionOpen, setMentionOpen] = useState(false);
  const [mentionIndex, setMentionIndex] = useState(0);

  const [availableRoots, setAvailableRoots] = useState<string[]>(['downloads', 'documents', 'desktop', 'workspace']);
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [threadFiles, setThreadFiles] = useState<ThreadFileItem[]>([]);
  const [netmon, setNetmon] = useState<{ text: string; ok: boolean } | null>(null);

  const [feedbackMap, setFeedbackMap] = useState<Record<string, 'up' | 'down'>>({});
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [toast, setToast] = useState<{
    id: string;
    text: string;
    journalId?: string;
    threadId?: string | null;
  } | null>(null);
  const [rosterExpanded, setRosterExpanded] = useState(false);
  const [preview, setPreview] = useState<PreviewState | null>(null);
  const [dismissedCards, setDismissedCards] = useState<Set<string>>(new Set());
  const [quickContact, setQuickContact] = useState({ name: '', email: '' });
  const [quickContactMsg, setQuickContactMsg] = useState<string | null>(null);

  const [disabled, setDisabled] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  const inputRef = useRef<HTMLTextAreaElement>(null);
  const filePickerRef = useRef<HTMLInputElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const seenMemToastRef = useRef<Set<string>>(new Set());

  const active = state.run_id !== null && state.terminal === null && !state.interrupted;

  const roster = useMemo(() => buildCoworkerRoster(agents, domain), [agents, domain]);

  const agentNames = useMemo(() => {
    const map: Record<string, string> = {};
    for (const c of roster) map[c.id] = c.name;
    return map;
  }, [roster]);

  const currentBotId = useMemo(() => {
    if (state.bot_id) return state.bot_id;
    const firstDelegated = state.delegations[0]?.bot_id;
    if (firstDelegated) return firstDelegated;
    if (state.prompt) return inferCoworkerForText(state.prompt, roster).id;
    return activeCoworkerId;
  }, [activeCoworkerId, roster, state.bot_id, state.delegations, state.prompt]);

  const activeCoworker = useMemo(
    () => roster.find((c) => c.id === currentBotId) ?? roster[0],
    [currentBotId, roster],
  );

  // Publish live stage to StatusBar (when Developer mode is enabled).
  useEffect(() => {
    if (!state.run_id) {
      publishRingStage(null);
      return;
    }
    if (state.pending_approval) {
      publishRingStage({ label: 'Approval', status: 'WAITING' });
    } else if (active) {
      publishRingStage({ label: activeCoworker?.name ?? 'Ring', status: 'RUNNING' });
    } else if (state.terminal === 'error' || state.done?.status === 'failed') {
      publishRingStage({ label: activeCoworker?.name ?? 'Ring', status: 'FAILED' });
    } else if (state.done) {
      publishRingStage({ label: activeCoworker?.name ?? 'Ring', status: 'DONE' });
    } else {
      publishRingStage(null);
    }
    return () => publishRingStage(null);
  }, [active, activeCoworker?.name, state.done, state.pending_approval, state.run_id, state.terminal]);

  const refreshLists = useCallback(async () => {
    const [r, t] = await Promise.all([listRuns(50), listThreads(50)]);
    setRuns(r);
    setThreads(t.length > 0 ? t : runsToFallbackThreads(r));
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

  useEffect(() => {
    (async () => {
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
        if (initialId) {
          setSelectedRunId(initialId);
          await run.attach(initialId);
          const match = r.find((x) => x.run_id === initialId);
          if (match?.thread_id) setSelectedThreadId(match.thread_id);
        }
      } catch (err) {
        if (isRingDisabled(err)) setDisabled(true);
        else setLoadError(err instanceof Error ? err.message : 'Failed to load workspace.');
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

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
        // fallback to run list
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [selectedThreadId, state.done, state.run_id]);

  // Refresh lists and journals when a run reaches a terminal point.
  useEffect(() => {
    if (!state.done && !state.terminal) return;
    void refreshLists();
    void listUndo().then(setJournals).catch(() => {});
  }, [refreshLists, state.done, state.terminal]);

  // Show a calm one-line Undo toast for self-changes (memory_changed). Never a modal.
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

  // Keep selectedRunId & URL hash in sync.
  useEffect(() => {
    if (state.run_id && state.run_id !== selectedRunId) {
      setSelectedRunId(state.run_id);
      if (window.location.hash !== `#/ring/${state.run_id}`) {
        window.history.replaceState(null, '', `#/ring/${state.run_id}`);
      }
    }
  }, [selectedRunId, state.run_id]);

  // Auto-select latest thread if attach matched one.
  useEffect(() => {
    if (state.thread_id && state.thread_id !== selectedThreadId) {
      setSelectedThreadId(state.thread_id);
    }
  }, [selectedThreadId, state.thread_id]);

  // Collapse steps accordion cleanly when starting a fresh run.
  useEffect(() => {
    setStepsExpanded(false);
    setDismissedCards(new Set());
  }, [state.run_id]);

  const scrollToEnd = () => {
    endRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' });
  };

  useEffect(() => {
    if (state.reply || state.done || state.pending_approval) {
      scrollToEnd();
    }
  }, [state.done, state.pending_approval, state.reply]);

  const selectThread = async (thread: RingThreadSummary) => {
    setMenuThreadId(null);
    setToast(null);
    setSelectedThreadId(thread.thread_id);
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

  const selectRun = async (run_id: string, openInspector = false) => {
    setSelectedRunId(run_id);
    await run.attach(run_id, selectedThreadId ?? undefined);
    if (openInspector) setInspectorOpen(true);
  };

  const newThread = (coworkerId = 'lead') => {
    setToast(null);
    setActiveCoworkerId(coworkerId);
    setSelectedThreadId(null);
    setThreadTurns([]);
    setThreadFiles([]);
    setSelectedRunId(null);
    run.reset(true);
    window.history.replaceState(null, '', '#/ring');
    inputRef.current?.focus();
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

  const sendPrompt = async (promptText: string, extraAttachments = attachments) => {
    const trimmed = promptText.trim();
    if (!trimmed && extraAttachments.length === 0) return;

    const finalPrompt =
      trimmed || `Review the attached file${extraAttachments.length === 1 ? '' : 's'}.`;

    if (active) {
      const ok = await run.steer('note', finalPrompt);
      if (ok) {
        setInstruction('');
        setToast({ id: `steer-${Date.now()}`, text: `Note sent to ${activeCoworker.name}.` });
      }
      return;
    }

    const res = await run.start(finalPrompt, {
      client: 'gui',
      thread_id: selectedThreadId ?? undefined,
      attachments: extraAttachments.length > 0 ? extraAttachments : undefined,
      model_id: modelSel.selectedModelId ?? undefined,
      enable_thinking: modelSel.enableThinking || undefined,
    });
    if (res) {
      setInstruction('');
      setAttachments([]);
      if (res.thread_id) setSelectedThreadId(res.thread_id);
      setSelectedRunId(res.run_id);
      void refreshLists();
    }
  };

  const handleComposerChange = (val: string) => {
    setInstruction(val);
    const cursor = inputRef.current?.selectionStart ?? val.length;
    const beforeCursor = val.slice(0, cursor);
    if (/(?:^|\s)@[A-Za-z0-9_-]*$/.test(beforeCursor)) {
      setMentionOpen(true);
      setMentionIndex(0);
    } else {
      setMentionOpen(false);
    }
  };

  const insertMention = (coworker: CoworkerProfile) => {
    const token = `@${coworker.name} `;
    const val = instruction;
    const cursor = inputRef.current?.selectionStart ?? val.length;
    const before = val.slice(0, cursor);
    const after = val.slice(cursor);
    const match = /(?:^|\s)@([A-Za-z0-9_-]*)$/.exec(before);
    let nextVal: string;
    if (match) {
      const startIdx = before.length - match[0].length + (match[0].startsWith(' ') ? 1 : 0);
      nextVal = `${before.slice(0, startIdx)}${token}${after}`;
    } else {
      const needsSpace = before.length > 0 && !/\s$/.test(before);
      nextVal = `${before}${needsSpace ? ' ' : ''}${token}${after}`;
    }
    setInstruction(nextVal);
    setActiveCoworkerId(coworker.id);
    setMentionOpen(false);
    setTimeout(() => inputRef.current?.focus(), 0);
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
    setToast({
      id: `chip-${Date.now()}`,
      text: `Attached ${paths.length} path${paths.length === 1 ? '' : 's'} as chip${paths.length === 1 ? '' : 's'}.`,
    });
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
    if (!item.id) {
      setPreview({
        name: item.name,
        vpath: item.vpath,
        loading: false,
        text: item.vpath
          ? `Path: ${item.vpath}\n\nThis file is linked in the conversation.`
          : `${item.name} is attached to this conversation.`,
        truncated: false,
        error: null,
      });
      return;
    }
    setPreview({ name: item.name, vpath: item.vpath, loading: true, text: '', truncated: false, error: null });
    try {
      const res = await fetchArtifactTextPreview(item.id);
      setPreview({
        name: item.name,
        vpath: item.vpath,
        loading: false,
        text: res.text,
        truncated: res.truncated,
        error: null,
      });
    } catch (err) {
      setPreview({
        name: item.name,
        vpath: item.vpath,
        loading: false,
        text: '',
        truncated: false,
        error: err instanceof Error ? err.message : 'Preview unavailable for this file type.',
      });
    }
  };

  const handleRevealPath = (p: string) => {
    try {
      void navigator.clipboard?.writeText(p);
    } catch {
      // clipboard optional
    }
    setToast({ id: `reveal-${Date.now()}`, text: `Path copied: ${p}` });
  };

  const handleUndoMemory = async (journalId: string) => {
    try {
      await undoMemoryJournal(journalId);
      setToast({ id: `undone-${Date.now()}`, text: 'Memory change undone.' });
      await listUndo().then(setJournals).catch(() => {});
    } catch (err) {
      setToast({
        id: `undo-err-${Date.now()}`,
        text: err instanceof Error ? err.message : 'Could not undo memory change.',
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

  const togglePin = (tid: string) => {
    setPinnedIds((prev) => {
      const next = new Set(prev);
      if (next.has(tid)) next.delete(tid);
      else next.add(tid);
      writeJsonSet(PINNED_KEY, next);
      return next;
    });
    setMenuThreadId(null);
  };

  const hideThread = (tid: string) => {
    setHiddenIds((prev) => {
      const next = new Set(prev);
      next.add(tid);
      writeJsonSet(HIDDEN_KEY, next);
      return next;
    });
    setMenuThreadId(null);
    if (selectedThreadId === tid) newThread();
  };

  const commitRename = (tid: string) => {
    const trimmed = renameDraft.trim();
    if (trimmed) {
      setCustomTitles((prev) => {
        const next = { ...prev, [tid]: trimmed };
        writeJsonMap(TITLES_KEY, next);
        return next;
      });
    }
    setRenamingId(null);
  };

  // Filtered + day-grouped threads (excluding hidden).
  const groupedThreads = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const visible = threads.filter((t) => {
      if (hiddenIds.has(t.thread_id)) return false;
      if (!q) return true;
      const title = (customTitles[t.thread_id] ?? cleanThreadTitle(t.title)).toLowerCase();
      return title.includes(q) || t.compacted_summary.toLowerCase().includes(q);
    });
    return groupThreadsByDay(visible, pinnedIds);
  }, [customTitles, hiddenIds, pinnedIds, searchQuery, threads]);

  const activeThreadObj = useMemo(
    () => threads.find((t) => t.thread_id === selectedThreadId) ?? null,
    [selectedThreadId, threads],
  );

  const threadHeadingTitle = activeThreadObj
    ? customTitles[activeThreadObj.thread_id] ?? cleanThreadTitle(activeThreadObj.title)
    : state.prompt
      ? cleanThreadTitle(state.prompt)
      : 'New conversation';

  const priorTurns = useMemo(
    () => threadTurns.filter((t) => t.run_id !== state.run_id),
    [state.run_id, threadTurns],
  );

  const suggestionChips = useMemo(
    () => buildSuggestionChips(activeCoworker, domain, threadFiles, recipes),
    [activeCoworker, domain, recipes, threadFiles],
  );

  const { durationSecs, steps: plainSteps } = useMemo(() => buildPlainActivitySteps(state), [state]);

  const replyMd = state.reply?.text_md ?? state.done?.summary ?? '';
  const hasCurrentTurn = state.run_id !== null || state.prompt !== '';
  const showInlinePlan =
    planHasSideEffects(state.plan) && !state.done && state.terminal !== 'error';
  const showRawFeedInline =
    displayPrefs.reasoning === 'on' || displayPrefs.toolActivity === 'full';

  // Status summary text while actively running (when final reply isn't settled yet).
  const activeStepNote = useMemo(() => {
    for (let i = state.feed.length - 1; i >= 0; i--) {
      const f = state.feed[i];
      if (f.kind === 'tool' && f.status === 'running') {
        return `${f.name.replace(/_/g, ' ')}…`;
      }
      if (f.kind === 'line' && f.text) return f.text;
    }
    return state.live_text ? 'Writing reply…' : 'Working on it…';
  }, [state.feed, state.live_text]);

  // Citations merged from reply.citations and artifacts without duplicating names.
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
      {/* Left sidebar: Search + Coworker Roster + Day-grouped Threads */}
      <aside className="cw-sidebar" aria-label="Coworkers and conversations">
        <div className="cw-sidebar-top">
          <button type="button" onClick={() => newThread(activeCoworker.id)} className="cw-new-btn">
            + New conversation
          </button>
          <label className="cw-search-wrap">
            <SearchIcon size={14} className="cw-search-icon" />
            <input
              type="search"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Search conversations…"
              aria-label="Search conversations"
              className="cw-search-input"
            />
          </label>
        </div>

        <div className="cw-roster" aria-label="Coworker roster">
          <div className="cw-section-label">COWORKERS</div>
          <div className="cw-roster-list">
            {(rosterExpanded || roster.length <= 5 ? roster : roster.slice(0, 5)).map((cw) => {
              const isSelected = cw.id === activeCoworker.id && !selectedThreadId;
              const isDelegatedBusy =
                active &&
                (currentBotId === cw.id ||
                  state.delegations.some((d) => d.bot_id === cw.id && d.status === 'started'));
              const isWaiting = Boolean(state.pending_approval && currentBotId === cw.id);
              return (
                <button
                  key={cw.id}
                  type="button"
                  onClick={() => newThread(cw.id)}
                  className={isSelected ? 'cw-roster-item active' : 'cw-roster-item'}
                  title={`${cw.name} — ${cw.role}`}
                >
                  <span className={`cw-avatar cw-avatar-sm cw-avatar-c${cw.colorIndex}`}>
                    {cw.avatar}
                    <span
                      className={
                        isWaiting
                          ? 'cw-presence-dot waiting'
                          : isDelegatedBusy
                            ? 'cw-presence-dot busy'
                            : 'cw-presence-dot online'
                      }
                      aria-hidden="true"
                    />
                  </span>
                  <span className="cw-roster-meta">
                    <span className="cw-roster-name">{cw.name}</span>
                    <span className="cw-roster-role">{cw.role}</span>
                  </span>
                </button>
              );
            })}
            {roster.length > 5 && (
              <button
                type="button"
                className="cw-roster-more-btn"
                onClick={() => setRosterExpanded((v) => !v)}
              >
                {rosterExpanded ? 'Show fewer coworkers' : `+${roster.length - 5} more coworkers`}
              </button>
            )}
          </div>
        </div>

        <div className="cw-thread-list" role="navigation" aria-label="Conversations">
          {loadError && (
            <div role="alert" className="ring-error">
              {loadError}
            </div>
          )}
          {groupedThreads.length === 0 && (
            <div className="cw-empty-hint">
              {searchQuery.trim() ? 'No matching conversations.' : 'Start a conversation with any coworker.'}
            </div>
          )}
          {groupedThreads.map((group) => (
            <div key={group.label} className="cw-thread-group">
              <div className="cw-section-label">{group.label.toUpperCase()}</div>
              {group.items.map((t) => {
                const isSelected = t.thread_id === selectedThreadId;
                const live = run.threadIndicators[t.thread_id];
                const isLive = live ? live.active : Boolean(t.active_run_id);
                const isWait = live ? live.waiting_approval : t.waiting_approval;
                const isPinned = pinnedIds.has(t.thread_id);
                const title = customTitles[t.thread_id] ?? cleanThreadTitle(t.title);
                const cw = inferCoworkerForText(t.title, roster);
                const rel = formatRelativeTime(t.updated_at || t.created_at);

                if (renamingId === t.thread_id) {
                  return (
                    <form
                      key={t.thread_id}
                      className="cw-thread-rename-form"
                      onSubmit={(e) => {
                        e.preventDefault();
                        commitRename(t.thread_id);
                      }}
                    >
                      <input
                        type="text"
                        autoFocus
                        value={renameDraft}
                        onChange={(e) => setRenameDraft(e.target.value)}
                        onBlur={() => commitRename(t.thread_id)}
                        onKeyDown={(e) => {
                          if (e.key === 'Escape') setRenamingId(null);
                        }}
                        aria-label="Rename conversation"
                        className="cw-rename-input"
                      />
                    </form>
                  );
                }

                return (
                  <div
                    key={t.thread_id}
                    className={isSelected ? 'cw-thread-row active' : 'cw-thread-row'}
                  >
                    <button
                      type="button"
                      onClick={() => void selectThread(t)}
                      className="cw-thread-btn"
                      aria-current={isSelected ? 'page' : undefined}
                    >
                      <span className={`cw-avatar cw-avatar-xs cw-avatar-c${cw.colorIndex}`}>
                        {cw.avatar}
                      </span>
                      <span className="cw-thread-body">
                        <span className="cw-thread-title-row">
                          <span className="cw-thread-title">{title}</span>
                          {isPinned && (
                            <span className="cw-pin-mark" title="Pinned" aria-label="Pinned">
                              •
                            </span>
                          )}
                        </span>
                        <span className="cw-thread-sub">
                          <span>{cw.name}</span>
                          {rel && <span> · {rel}</span>}
                        </span>
                      </span>
                      {(isLive || isWait) && (
                        <span
                          className={isWait ? 'cw-dot cw-dot-waiting' : 'cw-dot cw-dot-live'}
                          aria-label={isWait ? 'Waiting for your decision' : 'Working'}
                        />
                      )}
                    </button>

                    <div className="cw-thread-menu-wrap">
                      <button
                        type="button"
                        className="cw-thread-more-btn"
                        aria-label={`Actions for ${title}`}
                        aria-expanded={menuThreadId === t.thread_id}
                        onClick={(e) => {
                          e.stopPropagation();
                          setMenuThreadId((cur) => (cur === t.thread_id ? null : t.thread_id));
                        }}
                      >
                        ⋯
                      </button>
                      {menuThreadId === t.thread_id && (
                        <div className="cw-thread-menu" role="menu">
                          <button
                            type="button"
                            role="menuitem"
                            onClick={() => {
                              setRenamingId(t.thread_id);
                              setRenameDraft(title);
                              setMenuThreadId(null);
                            }}
                          >
                            Rename
                          </button>
                          <button
                            type="button"
                            role="menuitem"
                            onClick={() => togglePin(t.thread_id)}
                          >
                            {isPinned ? 'Unpin' : 'Pin'}
                          </button>
                          <button
                            type="button"
                            role="menuitem"
                            className="cw-menu-danger"
                            onClick={() => hideThread(t.thread_id)}
                          >
                            Delete
                          </button>
                        </div>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          ))}
        </div>
      </aside>

      {/* Center Conversation Column */}
      <section className="cw-main" aria-label="Conversation">
        <header className="cw-thread-header">
          <div className="cw-thread-header-left">
            <span className={`cw-avatar cw-avatar-md cw-avatar-c${activeCoworker.colorIndex}`}>
              {activeCoworker.avatar}
            </span>
            <div className="cw-thread-header-meta">
              <div className="cw-thread-header-title">{threadHeadingTitle}</div>
              <div className="cw-thread-header-sub">
                {activeCoworker.name} · {activeCoworker.role}
              </div>
            </div>
          </div>
          <div className="cw-thread-header-actions">
            <button
              type="button"
              onClick={() => setInspectorOpen((v) => !v)}
              aria-expanded={inspectorOpen}
              className={inspectorOpen ? 'cw-header-btn active' : 'cw-header-btn'}
            >
              Inspect
            </button>
            <button
              type="button"
              onClick={() => setContextOpen((v) => !v)}
              aria-expanded={contextOpen}
              className={contextOpen ? 'cw-header-btn active' : 'cw-header-btn'}
            >
              Details
            </button>
          </div>
        </header>

        <div
          className="cw-feed"
          aria-live="polite"
          aria-relevant="additions text"
        >
          {run.opError && (
            <div role="status" className="cw-calm-note">
              <span>{run.opError}</span>
              <button type="button" onClick={run.clearOpError} className="ring-link-btn">
                Dismiss
              </button>
            </div>
          )}

          {/* P1.1 Empty / Greeting View */}
          {!hasCurrentTurn && priorTurns.length === 0 && (
            <div className="cw-empty-greeting" data-testid="cw-empty-greeting">
              <span className={`cw-avatar cw-avatar-lg cw-avatar-c${activeCoworker.colorIndex}`}>
                {activeCoworker.avatar}
              </span>
              <h2 className="cw-greeting-name">{activeCoworker.name}</h2>
              <p className="cw-greeting-role">{activeCoworker.role}</p>
              <p className="cw-greeting-text">{activeCoworker.greeting}</p>
              <div className="cw-suggestion-chips" role="list" aria-label="Suggested prompts">
                {suggestionChips.map((chip) => (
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

          {/* Prior turns in the selected thread */}
          {priorTurns.map((t) => {
            const turnBot = inferCoworkerForText(t.prompt, roster);
            const rel = formatRelativeTime(t.finished_at || t.created_at);
            return (
              <div key={t.run_id} className="cw-turn-pair">
                <div className="cw-msg cw-msg-user">
                  <div className="cw-bubble-user">
                    <div className="cw-bubble-text">{t.prompt}</div>
                    {rel && <div className="cw-bubble-time">{rel}</div>}
                  </div>
                </div>

                <div className="cw-msg cw-msg-bot">
                  <span className={`cw-avatar cw-avatar-sm cw-avatar-c${turnBot.colorIndex}`}>
                    {turnBot.avatar}
                  </span>
                  <div className="cw-bot-col">
                    <div className="cw-bot-head">
                      <span className="cw-bot-name">{turnBot.name}</span>
                      {rel && <span className="cw-bot-time">{rel}</span>}
                    </div>
                    <div className="cw-bubble-bot">
                      <MarkdownText text={t.summary || '(Finished)'} />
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
                        onClick={() => void sendPrompt(t.prompt)}
                      >
                        Retry
                      </button>
                      <button
                        type="button"
                        className={feedbackMap[t.run_id] === 'up' ? 'cw-action-btn active' : 'cw-action-btn'}
                        aria-label="Helpful"
                        onClick={() =>
                          setFeedbackMap((f) => ({
                            ...f,
                            [t.run_id]: f[t.run_id] === 'up' ? 'down' : 'up',
                          }))
                        }
                      >
                        👍
                      </button>
                      <button
                        type="button"
                        className={feedbackMap[t.run_id] === 'down' ? 'cw-action-btn active' : 'cw-action-btn'}
                        aria-label="Needs improvement"
                        onClick={() =>
                          setFeedbackMap((f) => ({
                            ...f,
                            [t.run_id]: 'down',
                          }))
                        }
                      >
                        👎
                      </button>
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
              <div className="cw-msg cw-msg-user">
                <div className="cw-bubble-user">
                  <div className="cw-bubble-text">{state.prompt}</div>
                  <div className="cw-bubble-time">just now</div>
                </div>
              </div>

              <div className="cw-msg cw-msg-bot">
                <span className={`cw-avatar cw-avatar-sm cw-avatar-c${activeCoworker.colorIndex}`}>
                  {activeCoworker.avatar}
                </span>
                <div className="cw-bot-col">
                  <div className="cw-bot-head">
                    <span className="cw-bot-name">{activeCoworker.name}</span>
                    {active ? (
                      <span className="cw-bot-working">
                        <span className="cw-working-dot" aria-hidden="true" />
                        {activeStepNote}
                      </span>
                    ) : (
                      <span className="cw-bot-time">just now</span>
                    )}
                  </div>

                  {/* Opt-in Developer detail feed when reasoning or full tool activity is on */}
                  {showRawFeedInline && (
                    <div className="cw-inline-debug">
                      <StepFeed
                        feed={state.feed}
                        thinking={state.thinking}
                        live_text={state.live_text}
                        live={active}
                        live_draft={state.live_draft}
                        live_verified={state.live_verified}
                      />
                    </div>
                  )}

                  {/* Plan card inline ONLY when the plan contains side-effect steps (P1.5) */}
                  {showInlinePlan && state.plan && (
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

                  {/* Non-blocking Approval Card */}
                  {state.pending_approval && (
                    <ApprovalCard
                      approval={state.pending_approval}
                      busy={run.busy}
                      onAllow={(edits, exclude_ops) =>
                        void run.decide(state.pending_approval!.id, true, edits, exclude_ops)
                      }
                      onAllowAlways={
                        state.pending_approval.preview.kind === 'email' ||
                        state.pending_approval.tier === 'strict'
                          ? undefined
                          : (edits, exclude_ops) =>
                              void run.decide(state.pending_approval!.id, true, edits, exclude_ops)
                      }
                      onDeny={() => void run.decide(state.pending_approval!.id, false)}
                    />
                  )}

                  {/* Interactive CARDS from CONTRACTS.md */}
                  {state.cards
                    .filter((c) => !dismissedCards.has(c.card_id))
                    .map((card) => (
                      <InlineCardView
                        key={card.card_id}
                        card={card}
                        onAction={(cid, actId) => {
                          setDismissedCards((prev) => new Set(prev).add(cid));
                          if (/deny|cancel|dismiss/i.test(actId) && state.pending_approval) {
                            void run.decide(state.pending_approval.id, false);
                          }
                        }}
                      />
                    ))}

                  {/* Primary Reply Bubble */}
                  {(replyMd || (active && state.live_text)) && (
                    <div className="cw-bubble-bot">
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
                              📄 {c.name}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  )}

                  {/* Calm plain-language error note (P1.2) */}
                  {(state.terminal === 'error' || state.done?.status === 'failed') && (
                    <div className="cw-calm-note" role="status">
                      <span>
                        {state.error?.message || 'Stopped before finishing. You can try again or check the details.'}
                      </span>
                      <div className="cw-calm-note-actions">
                        <button
                          type="button"
                          className="ring-btn ring-btn-primary"
                          onClick={() => void sendPrompt(state.prompt)}
                        >
                          Try again
                        </button>
                        <button
                          type="button"
                          className="ring-btn"
                          onClick={() => setInspectorOpen(true)}
                        >
                          Open Inspector
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Interrupted resume notice */}
                  {state.interrupted && !state.done && (
                    <div className="cw-calm-note" role="status">
                      <span>Paused before finishing. Resume from where it stopped?</span>
                      <div className="cw-calm-note-actions">
                        <button
                          type="button"
                          disabled={run.busy}
                          onClick={() => void run.resume()}
                          className="ring-btn ring-btn-primary"
                        >
                          Resume
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Missing contact inline quick-add */}
                  {state.missing_input && (
                    <div className="cw-inline-card">
                      <div className="cw-inline-card-head">
                        <span className="cw-inline-card-title">
                          Add {state.missing_input.query || 'contact'} to send to them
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
                          className="ring-btn ring-btn-primary"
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

                  {/* P1.2 "Worked for Xs · N steps" collapsed activity row */}
                  {!active && (plainSteps.length > 0 || state.done || state.activity_summary) && (
                    <div className="cw-worked-wrap">
                      <button
                        type="button"
                        className="cw-worked-toggle"
                        aria-expanded={stepsExpanded}
                        onClick={() => setStepsExpanded((v) => !v)}
                      >
                        <span aria-hidden="true">{stepsExpanded ? '▾' : '▸'}</span>{' '}
                        Worked for {durationSecs}s · {plainSteps.length} step{plainSteps.length === 1 ? '' : 's'}
                      </button>
                      {stepsExpanded && (
                        <ul className="cw-worked-list">
                          {plainSteps.map((s) => (
                            <li key={s.step_id} className="cw-worked-step">
                              <span className={s.ok ? 'cw-step-ok' : 'cw-step-fail'}>
                                {s.ok ? '✓' : '·'}
                              </span>
                              <span>{s.label}</span>
                              {s.agent && agentNames[s.agent] && (
                                <span className="cw-step-agent">{agentNames[s.agent]}</span>
                              )}
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  )}

                  {/* Hover / keyboard-accessible message action bar */}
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
                        onClick={() => void sendPrompt(state.prompt)}
                      >
                        Retry
                      </button>
                      <button
                        type="button"
                        className={feedbackMap[state.run_id ?? 'cur'] === 'up' ? 'cw-action-btn active' : 'cw-action-btn'}
                        aria-label="Helpful"
                        onClick={() =>
                          setFeedbackMap((f) => ({ ...f, [state.run_id ?? 'cur']: 'up' }))
                        }
                      >
                        👍
                      </button>
                      <button
                        type="button"
                        className={feedbackMap[state.run_id ?? 'cur'] === 'down' ? 'cw-action-btn active' : 'cw-action-btn'}
                        aria-label="Needs improvement"
                        onClick={() =>
                          setFeedbackMap((f) => ({ ...f, [state.run_id ?? 'cur']: 'down' }))
                        }
                      >
                        👎
                      </button>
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

        {/* Non-blocking one-line Undo toast for self-changes (thread-scoped & cleared on nav) */}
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
              onClick={() => setToast(null)}
            >
              ×
            </button>
          </div>
        )}

        {/* Composer with 📎, drag-drop, path→chip conversion, @ picker, primary Send */}
        <div
          className={dragOver ? 'cw-composer-wrap drag-over' : 'cw-composer-wrap'}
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
                  <span>📄 {displayNameForFilePath(p)}</span>
                  <button
                    type="button"
                    aria-label={`Remove ${displayNameForFilePath(p)}`}
                    onClick={() => setAttachments((prev) => prev.filter((x) => x !== p))}
                  >
                    ×
                  </button>
                </span>
              ))}
            </div>
          )}

          {mentionOpen && (
            <div className="cw-mention-popover" role="listbox" aria-label="Mention coworker">
              {roster.map((cw, idx) => (
                <button
                  key={cw.id}
                  type="button"
                  role="option"
                  aria-selected={idx === mentionIndex}
                  className={idx === mentionIndex ? 'cw-mention-opt active' : 'cw-mention-opt'}
                  onClick={() => insertMention(cw)}
                >
                  <span className={`cw-avatar cw-avatar-xs cw-avatar-c${cw.colorIndex}`}>{cw.avatar}</span>
                  <span className="cw-mention-name">@{cw.name}</span>
                  <span className="cw-mention-role">{cw.role}</span>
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
                  className="ring-btn ring-btn-primary"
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
                  className="ring-btn"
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
            className="cw-composer-box"
            onSubmit={(e) => {
              e.preventDefault();
              void sendPrompt(instruction);
            }}
          >
            <textarea
              ref={inputRef}
              rows={2}
              value={instruction}
              onChange={(e) => handleComposerChange(e.target.value)}
              onPaste={handlePaste}
              onKeyDown={(e) => {
                if (mentionOpen) {
                  if (e.key === 'ArrowDown') {
                    e.preventDefault();
                    setMentionIndex((i) => (i + 1) % roster.length);
                    return;
                  }
                  if (e.key === 'ArrowUp') {
                    e.preventDefault();
                    setMentionIndex((i) => (i - 1 + roster.length) % roster.length);
                    return;
                  }
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    if (roster[mentionIndex]) insertMention(roster[mentionIndex]);
                    return;
                  }
                  if (e.key === 'Escape') {
                    e.preventDefault();
                    setMentionOpen(false);
                    return;
                  }
                }
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault();
                  void sendPrompt(instruction);
                }
              }}
              placeholder={
                active
                  ? `Send a note to ${activeCoworker.name} while working…`
                  : `Message ${activeCoworker.name}… (drag files, paste paths, or @ to pick a coworker)`
              }
              aria-label={`Message ${activeCoworker.name}`}
              className="cw-composer-textarea"
            />
            <div className="cw-composer-footer">
              <div className="cw-composer-tools">
                <button
                  type="button"
                  className="cw-tool-icon-btn"
                  aria-label="Attach file or path"
                  title="Attach file or path"
                  aria-expanded={attachOpen}
                  onClick={() => {
                    setAttachOpen((v) => !v);
                    setMentionOpen(false);
                  }}
                >
                  <PaperclipIcon size={15} />
                </button>
                <button
                  type="button"
                  className="cw-tool-icon-btn"
                  aria-label="Tag coworker with @"
                  title="Tag coworker with @"
                  aria-expanded={mentionOpen}
                  onClick={() => {
                    setMentionOpen((v) => !v);
                    setAttachOpen(false);
                  }}
                >
                  <AtSignIcon size={15} />
                </button>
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
              </div>

              <div className="cw-composer-submit-row">
                {active && (
                  <button
                    type="button"
                    onClick={() => void run.cancel()}
                    className="cw-stop-btn"
                  >
                    Stop
                  </button>
                )}
                <button
                  type="submit"
                  disabled={!instruction.trim() && attachments.length === 0}
                  className={
                    instruction.trim() || attachments.length > 0
                      ? 'cw-send-btn ready'
                      : 'cw-send-btn'
                  }
                >
                  {active ? 'Send note' : 'Send'}
                </button>
              </div>
            </div>
          </form>
        </div>
      </section>

      {/* P1.3 Right Context Panel + P1.2 Inspector Drawer */}
      {contextOpen && !inspectorOpen && (
        <ContextPanel
          coworker={activeCoworker}
          agentNames={agentNames}
          state={{ ...state, thread_files: effectiveFiles }}
          journals={journals}
          undoOutcomes={run.undoOutcomes}
          routines={routines}
          contacts={contacts}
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

      {/* File / Artifact Preview Modal */}
      {preview && (
        <div
          className="cw-modal-backdrop"
          role="presentation"
          onClick={() => setPreview(null)}
        >
          <div
            className="cw-preview-modal"
            role="dialog"
            aria-modal="true"
            aria-label={`Preview ${preview.name}`}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (e.key === 'Escape') setPreview(null);
            }}
          >
            <div className="cw-preview-head">
              <div>
                <div className="cw-preview-title">{preview.name}</div>
                {preview.vpath && <div className="cw-preview-vpath font-mono">{preview.vpath}</div>}
              </div>
              <button type="button" className="ring-btn" onClick={() => setPreview(null)}>
                Close
              </button>
            </div>
            <div className="cw-preview-body">
              {preview.loading && <div className="ring-muted">Loading preview…</div>}
              {preview.error && <div className="ring-muted">{preview.error}</div>}
              {!preview.loading && !preview.error && (
                <>
                  <pre className="ring-preview-pre">{preview.text}</pre>
                  {preview.truncated && (
                    <div className="ring-muted">Showing first part of file.</div>
                  )}
                </>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
