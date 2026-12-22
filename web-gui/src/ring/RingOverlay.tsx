// Ring overlay page (#/ring-overlay): prompt, plan card, expandable inline Agent Cards,
// thinking + redacted tool feed, approval dialogs, Markdown/preview done card, drawer toggle, and Steer/Stop.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ComposerModelControls } from '../components/ComposerModelControls';
import { AtSignIcon, PaperclipIcon, SendArrowIcon, StopSquareIcon } from '../components/icons';
import { CoworkerAvatar } from './CoworkerAvatar';
import { FloatingIsland } from './FloatingIsland';
import { useModelSelector } from './useModelSelector';
import { ApprovalCard, selfCheckEmailSendGate } from './ApprovalCard';
import {
  buildCoworkerRoster,
  buildPlainActivitySteps,
  displayNameForFilePath,
  extractMentionQuery,
  extractPathsFromText,
  filterMentionRoster,
  parseDiveMentionTask,
  type CoworkerProfile,
} from './coworkerHelpers';
import { CUSTOM_COWORKERS_KEY, type StoredCustomCoworker } from './CreateCoworkerView';
import { usePinnedScroll } from '../hooks/usePinnedScroll';
import { DelegationTree } from './DelegationTree';
import { MarkdownText, selfCheckMarkdownText } from '../components/MarkdownText';
import { PlanCard, selfCheckPlanSlots } from './PlanCard';
import { RingMark } from './RingMark';
import { MaosVisi, type VisiMood } from '../visi/MaosVisi';
import { DiveIslandHost } from '../dive/DiveIsland';
import { StepFeed } from './StepFeed';
import { ringNative } from './native';
import {
  getRingConfig,
  isRingDisabled,
  listContacts,
  listRecipes,
  listRuns,
  listUndo,
} from './ringClient';
import { selfCheckRingReducer, RingVisualState } from './ringReducer';
import type { JournalSummary, RingAgentInfo, RingContact, RingRecipe } from './ringTypes';
import { useRingRun } from './useRingRun';
import './ring.css';

const EXPAND_KEY = 'maos:ring:expand-run';

let selfChecked = false;

const RING_MOOD: Record<RingVisualState, VisiMood> = {
  idle: 'idle',
  thinking: 'thinking',
  plan: 'thinking',
  running: 'working',
  approval: 'needsYou',
  done: 'done',
  partial: 'failed',
  error: 'failed',
  interrupted: 'failed',
  disabled: 'idle',
};

const STATUS_WORD: Record<RingVisualState, string> = {
  idle: 'Idle',
  thinking: 'planning…',
  plan: 'plan ready',
  running: 'working',
  approval: 'needs you',
  done: 'done',
  partial: 'stopped early',
  error: 'failed',
  interrupted: 'interrupted',
  disabled: 'switched off',
};

export function RingOverlay() {
  const run = useRingRun();
  const { state, visual } = run;
  const modelSel = useModelSelector();
  const [instruction, setInstruction] = useState('');
  const [steerNote, setSteerNote] = useState('');
  const [lastPrompt, setLastPrompt] = useState('');
  const [editable, setEditable] = useState(false);
  const [stepsOpen, setStepsOpen] = useState(false);
  const [attachments, setAttachments] = useState<string[]>([]);
  const [mentionOpen, setMentionOpen] = useState(false);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionQuery, setMentionQuery] = useState('');
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [diveOpen, setDiveOpen] = useState(false);
  const [diveInitialTask, setDiveInitialTask] = useState<string | undefined>(undefined);
  const [diveAutoVoice, setDiveAutoVoice] = useState(0);
  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [recipes, setRecipes] = useState<RingRecipe[]>([]);
  const [journals, setJournals] = useState<JournalSummary[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [availableRoots, setAvailableRoots] = useState<string[]>(['downloads', 'documents', 'desktop', 'workspace']);
  const [agentNames, setAgentNames] = useState<Record<string, string>>({});
  const [hotkey, setHotkey] = useState('Ctrl+Shift+Space');
  const [hint, setHint] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [, setTick] = useState(0);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const {
    containerRef: transcriptScrollRef,
    endRef,
    onScroll: onTranscriptScroll,
  } = usePinnedScroll<HTMLDivElement>({
    revealDeps: [
      state.feed.length,
      state.thinking.length,
      state.agent_thoughts.length,
      state.done,
      state.pending_approval,
      state.plan?.revision,
    ],
  });
  const prevPendingRef = useRef<string | null>(null);
  const prevDoneRef = useRef(false);
  const diveOpenRef = useRef(diveOpen);
  diveOpenRef.current = diveOpen;

  // DEV self-checks, once.
  useEffect(() => {
    const dev = (import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV === true;
    if (dev && !selfChecked) {
      selfChecked = true;
      const r = selfCheckRingReducer();
      if (!r.ok) console.error('ring reducer self-check failed', r.diff);
      const p = selfCheckPlanSlots();
      if (!p.ok) console.error('plan slots self-check failed', p.diff);
      const m = selfCheckEmailSendGate();
      if (!m.ok) console.error('email send gate self-check failed', m.diff);
      const md = selfCheckMarkdownText();
      if (!md.ok) console.error('markdown self-check failed', md.diff);
    }
  }, []);

  // Transparent page backdrop while mounted (the shell window is transparent).
  useEffect(() => {
    const doc = document.documentElement;
    const body = document.body;
    const root = document.getElementById('root');
    const prev = {
      html: doc.style.background,
      bodyBg: body.style.background,
      bodyBgc: body.style.backgroundColor,
      root: root ? root.style.background : '',
    };
    doc.style.background = 'transparent';
    body.style.background = 'transparent';
    body.style.backgroundColor = 'transparent';
    if (root) root.style.background = 'transparent';
    return () => {
      doc.style.background = prev.html;
      body.style.background = prev.bodyBg;
      body.style.backgroundColor = prev.bodyBgc;
      if (root) root.style.background = prev.root;
    };
  }, []);

  useEffect(() => {
    inputRef.current?.focus();
    const refocus = () => {
      if (document.hasFocus() && !diveOpenRef.current) inputRef.current?.focus();
    };
    window.addEventListener('focus', refocus);
    return () => window.removeEventListener('focus', refocus);
  }, []);

  // When Ring Overlay receives the Dive voice hotkey (Ctrl+Shift+S) while Dive is closed,
  // auto-open Dive and trigger voice capture immediately on the first press.
  useEffect(() => {
    const evtApi = (window as unknown as {
      __TAURI__?: {
        event?: {
          listen?: (event: string, cb: (e: { payload: unknown }) => void) => Promise<() => void>;
        };
      };
    }).__TAURI__?.event;
    if (!evtApi?.listen) return undefined;
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void evtApi
      .listen('dive-voice-hotkey', (msg) => {
        if (msg.payload === 'pressed' && !diveOpenRef.current) {
          setDiveOpen(true);
          setDiveAutoVoice((n) => n + 1);
        }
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

  useEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.max(32, Math.min(el.scrollHeight, 120))}px`;
  }, [instruction]);

  useEffect(() => {
    (async () => {
      try {
        const cfg = await getRingConfig();
        if (!cfg) {
          run.markDisabled();
          return;
        }
        setHotkey(cfg.hotkey || 'Ctrl+Shift+Space');
        setAvailableRoots((cfg.roots ?? []).filter((r) => r.available).map((r) => r.name));
        setAgents(cfg.agents ?? []);
        const names: Record<string, string> = {};
        for (const a of cfg.agents ?? []) names[a.id] = a.name;
        setAgentNames(names);
        const [recent, recs, undo, cts] = await Promise.all([
          listRuns(1),
          listRecipes(),
          listUndo(),
          listContacts().catch(() => [] as RingContact[]),
        ]);
        setRecipes(recs.slice(0, 3));
        setJournals(undo);
        setContacts(cts);
        await run.refreshLastRun();
        const r = recent[0];
        if (r && (r.status === 'running' || r.status === 'waiting_approval' || r.status === 'interrupted')) {
          await run.attach(r.run_id);
        }
      } catch (err) {
        if (isRingDisabled(err)) run.markDisabled();
        else setLoadError(err instanceof Error ? err.message : 'Could not reach the Ring service.');
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!state.done) return;
    inputRef.current?.focus();
    listUndo().then(setJournals).catch(() => {});
    run.refreshLastRun().catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.done]);

  useEffect(() => {
    const pendingId = state.pending_approval?.id ?? null;
    if (pendingId && pendingId !== prevPendingRef.current && document.hasFocus() === false) {
      void ringNative.notify('Ring needs you', state.pending_approval?.summary ?? 'An approval is waiting.');
    }
    prevPendingRef.current = pendingId;
    const isDone = state.done !== null;
    if (isDone && !prevDoneRef.current && document.hasFocus() === false) {
      void ringNative.notify('Ring finished', state.done?.summary ?? 'The run finished.');
    }
    prevDoneRef.current = isDone;
  }, [state.pending_approval, state.done]);

  const active = state.run_id !== null && state.terminal === null && !state.interrupted;
  useEffect(() => {
    if (state.run_id && !state.done && startedAt === null) setStartedAt(Date.now());
    if (!state.run_id) setStartedAt(null);
  }, [state.run_id, state.done, startedAt]);
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setTick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [active]);



  const doHide = useCallback(async () => {
    const ok = await ringNative.hide();
    if (!ok) {
      setInstruction('');
      setHint(`Press ${hotkey} to hide`);
    }
  }, [hotkey]);

  const doExpand = useCallback(async () => {
    const run_id = state.run_id ?? undefined;
    try {
      if (run_id) window.localStorage.setItem(EXPAND_KEY, run_id);
    } catch {
      // storage optional
    }
    const ok = await ringNative.expand(run_id);
    if (!ok) {
      setHint(
        run_id
          ? `Open #/ring/${run_id} from the main window's Ring nav item`
          : "Open #/ring from the main window's Ring nav item",
      );
    }
  }, [state.run_id]);

  const toggleDrawer = useCallback(() => {
    setDrawerOpen((prev) => {
      const next = !prev;
      void ringNative.setOverlayExpanded(next);
      return next;
    });
  }, []);

  const doAltU = useCallback(() => {
    const now = Date.now();
    const queuedEmail = state.undo_available.find((u) => u.kind === 'email' && Date.parse(u.expires_at) > now);
    if (queuedEmail) {
      void run.undo(queuedEmail.journal_id);
      return;
    }
    const newest = state.undo_available[state.undo_available.length - 1] ?? journals[0] ?? null;
    if (newest && !run.undoOutcomes.some((o) => o.journal_id === newest.journal_id)) {
      void run.undo(newest.journal_id);
    }
  }, [state.undo_available, journals, run]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        void doHide();
        return;
      }
      if (e.altKey && (e.key === 'e' || e.key === 'E')) {
        e.preventDefault();
        void doExpand();
      } else if (e.altKey && (e.key === 'u' || e.key === 'U')) {
        e.preventDefault();
        doAltU();
      } else if (e.altKey && (e.key === 'p' || e.key === 'P')) {
        e.preventDefault();
        setEditable((v) => !v);
      } else if (e.ctrlKey && e.key === '.') {
        e.preventDefault();
        if (active) void run.cancel();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [doHide, doExpand, doAltU, active, run]);

  const handleSend = (e?: React.FormEvent) => {
    e?.preventDefault();
    const text = instruction.trim();
    if ((!text && attachments.length === 0) || active || run.busy) return;
    const diveTask = parseDiveMentionTask(text);
    if (diveTask !== null) {
      setDiveInitialTask(diveTask || undefined);
      setDiveOpen(true);
      setInstruction('');
      setAttachments([]);
      setMentionOpen(false);
      setMentionQuery('');
      setHint(null);
      return;
    }
    const prompt = text || `Review the attached file${attachments.length === 1 ? '' : 's'}.`;
    const thread_id = state.thread_id ?? undefined;
    if (state.run_id) run.reset();
    setLastPrompt(prompt);
    setInstruction('');
    setAttachments([]);
    setMentionOpen(false);
    setMentionQuery('');
    setHint(null);
    void run.start(prompt, {
      client: 'overlay',
      thread_id,
      attachments: attachments.length > 0 ? attachments : undefined,
      model_id: modelSel.selectedModelId ?? undefined,
      enable_thinking: modelSel.enableThinking,
    });
  };

  const handleSteer = (e?: React.FormEvent) => {
    e?.preventDefault();
    const note = steerNote.trim();
    if (!note || !active || run.busy) return;
    setSteerNote('');
    void run.steer('note', note);
  };

  const retryPrompt = (promptText: string) => {
    if (!promptText.trim() || active || run.busy) return;
    const thread_id = state.thread_id ?? undefined;
    run.reset();
    void run.start(promptText, {
      client: 'overlay',
      thread_id,
      model_id: modelSel.selectedModelId ?? undefined,
      enable_thinking: modelSel.enableThinking,
    });
  };

  const roster = useMemo(() => {
    const base = buildCoworkerRoster(agents, null);
    let custom: StoredCustomCoworker[] = [];
    try {
      const raw = window.localStorage.getItem(CUSTOM_COWORKERS_KEY);
      custom = raw ? (JSON.parse(raw) as StoredCustomCoworker[]) : [];
    } catch {
      custom = [];
    }
    return [
      ...base,
      ...custom
        .filter((c) => !base.some((b) => b.id === c.id))
        .map((c, idx) => ({ ...c, colorIndex: idx % 6 })),
    ];
  }, [agents]);
  const mentionRoster = useMemo(
    () => filterMentionRoster(roster, mentionQuery),
    [roster, mentionQuery],
  );
  const insertMention = (coworker: CoworkerProfile) => {
    const token = `@${coworker.name} `;
    const val = instruction;
    const cursor = inputRef.current?.selectionStart ?? val.length;
    const before = val.slice(0, cursor);
    const after = val.slice(cursor);
    const match = extractMentionQuery(before);
    const nextVal = match
      ? `${before.slice(0, match.startIdx)}${token}${after}`
      : `${before}${before.length > 0 && !/\s$/.test(before) ? ' ' : ''}${token}${after}`;
    const nextCursor = match
      ? match.startIdx + token.length
      : `${before}${before.length > 0 && !/\s$/.test(before) ? ' ' : ''}${token}`.length;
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
  const { durationSecs, steps: plainSteps } = useMemo(() => buildPlainActivitySteps(state), [state]);
  const replyMd = state.reply?.text_md ?? state.done?.summary ?? '';

  const opaque = new URLSearchParams(window.location.search).has('opaque');
  const elapsed =
    state.done != null
      ? `${Math.max(1, Math.round(state.done.duration_ms / 1000))}s`
      : startedAt !== null
        ? `${Math.floor((Date.now() - startedAt) / 1000)}s`
        : null;

  const suggestions = recipes.map((r) => r.examples[0]).filter((x): x is string => Boolean(x));
  const idleUndo = journals[0] ?? null;
  const idleUndoOutcome = idleUndo ? run.undoOutcomes.find((o) => o.journal_id === idleUndo.journal_id) : undefined;

  return (
    <section
      aria-label="Ring overlay"
      className={[
        'ring-overlay',
        opaque ? 'ring-overlay-opaque' : '',
        drawerOpen ? 'ring-overlay-expanded' : '',
      ]
        .filter(Boolean)
        .join(' ')}
    >
      <header data-tauri-drag-region="deep" className="ring-header">
        <span className="ring-drag-grip" data-tauri-drag-region="deep" title="Drag to move" aria-hidden="true">
          <svg width="10" height="16" viewBox="0 0 10 16" fill="currentColor" focusable="false">
            <circle cx="2.5" cy="3" r="1.25" />
            <circle cx="7.5" cy="3" r="1.25" />
            <circle cx="2.5" cy="8" r="1.25" />
            <circle cx="7.5" cy="8" r="1.25" />
            <circle cx="2.5" cy="13" r="1.25" />
            <circle cx="7.5" cy="13" r="1.25" />
          </svg>
        </span>
        <MaosVisi
          mood={RING_MOOD[visual]}
          framing="face"
          coworkerId="lead"
          sizeHint={32}
          label={`Ring: ${STATUS_WORD[visual]}`}
          style={{ width: 32, height: 32 }}
          fallback={<RingMark state={visual} size={32} />}
        />
        <div className="ring-title-block">
          <div className="ring-title">Ring{elapsed && active ? ` · ${elapsed}` : ''}</div>
          <div className="ring-subtitle">local · 0 external</div>
        </div>
        <FloatingIsland
          workingCoworker={
            active
              ? {
                  id: 'lead',
                  name: 'Ring',
                  initials: 'RG',
                  color: 'teal',
                  glyph: 'specialist',
                  stepLabel: STATUS_WORD[visual],
                }
              : null
          }
          needsYouCount={visual === 'approval' ? 1 : 0}
        />
        <button
          type="button"
          data-tauri-drag-region="false"
          onClick={() => setDiveOpen((v) => !v)}
          aria-expanded={diveOpen}
          className="ring-btn"
          title="Toggle Dive & Mouse Wispr (Ctrl+Shift+S)"
        >
          {diveOpen ? 'Hide Dive' : 'Dive · Wispr'}
        </button>
        <button
          type="button"
          data-tauri-drag-region="false"
          onClick={toggleDrawer}
          aria-expanded={drawerOpen}
          className="ring-btn"
          title={drawerOpen ? 'Hide inspector' : 'Open inspector'}
        >
          {drawerOpen ? 'Hide' : 'Inspect'}
        </button>
        {active ? (
          <button type="button" data-tauri-drag-region="false" onClick={() => void run.cancel()} className="ring-btn">
            Stop
          </button>
        ) : (
          <button type="button" data-tauri-drag-region="false" onClick={() => void doExpand()} className="ring-btn">
            Expand
          </button>
        )}
        <button
          type="button"
          data-tauri-drag-region="false"
          onClick={() => void doHide()}
          aria-label="Hide overlay"
          className="ring-btn"
        >
          ×
        </button>
      </header>

      {visual === 'approval' && (
        <div role="status" className="ring-needs-you-banner">
          Needs you — an approval below is waiting for your decision.
        </div>
      )}

      {diveOpen && (
        <div className="ring-overlay-dive">
          <DiveIslandHost
            defaultOpen
            embedded
            initialTask={diveInitialTask}
            autoVoicePress={diveAutoVoice}
            onClose={() => setDiveOpen(false)}
          />
        </div>
      )}

      <div className={drawerOpen ? 'ring-overlay-body ring-overlay-body-split' : 'ring-overlay-body'}>
        <div
          ref={transcriptScrollRef}
          onScroll={onTranscriptScroll}
          className="ring-transcript"
          aria-live="polite"
          aria-relevant="additions text"
        >
          {visual === 'disabled' && <div>Ring is switched off in settings.</div>}
          {loadError && (
            <div role="status" className="cw-calm-note">
              {loadError}
            </div>
          )}
          {run.opError && (
            <div role="status" className="cw-calm-note">
              <span>{run.opError}</span>
              <button type="button" onClick={run.clearOpError} aria-label="Dismiss notice" className="ring-link-btn">
                dismiss
              </button>
            </div>
          )}

          {visual === 'idle' && (
            <>
              <div className="cw-overlay-greeting">Ask Ring or tag a coworker with @.</div>
              {suggestions.length > 0 && (
                <div className="ring-suggest">
                  {suggestions.slice(0, 3).map((s) => (
                    <button
                      key={s}
                      type="button"
                      className="cw-suggestion-chip"
                      onClick={() => {
                        setInstruction(s);
                        inputRef.current?.focus();
                      }}
                    >
                      {s}
                    </button>
                  ))}
                </div>
              )}
              {run.lastRun && (
                <div className="ring-last-run">
                  <span>Recent: {run.lastRun.summary || run.lastRun.prompt}</span>
                  {idleUndo && !idleUndoOutcome && (
                    <button type="button" onClick={() => void run.undo(idleUndo.journal_id)} className="ring-btn">
                      Undo
                    </button>
                  )}
                  {idleUndoOutcome && <span>Undone: {idleUndoOutcome.result.undone} restored</span>}
                </div>
              )}
            </>
          )}

          {state.run_id && state.prompt && (
            <div className="cw-msg cw-msg-user">
              <div className="cw-bubble-user">{state.prompt}</div>
            </div>
          )}

          <div aria-live="assertive">
            {state.pending_approval && (
              <ApprovalCard
                approval={state.pending_approval}
                busy={run.busy}
                inactive={Boolean(state.done || state.terminal)}
                onAllow={(edits, exclude_ops) => void run.decide(state.pending_approval!.id, true, edits, exclude_ops)}
                onAllowAlways={
                  state.pending_approval.preview?.kind === 'email' || state.pending_approval.tier === 'strict'
                    ? undefined
                    : (edits, exclude_ops) => void run.decide(state.pending_approval!.id, true, edits, exclude_ops)
                }
                onDeny={() => void run.decide(state.pending_approval!.id, false)}
              />
            )}
          </div>

          {(replyMd || (active && state.live_text)) && (
            <div className="cw-msg cw-msg-bot">
              <CoworkerAvatar
                coworkerId="lead"
                name="Ring"
                initials="RG"
                color="teal"
                glyph="specialist"
                size={28}
                working={active}
              />
              <div className="cw-bubble-bot cw-stream-fade">
                <MarkdownText text={replyMd || state.live_text} />
              </div>
            </div>
          )}

          {(state.run_id && (active || plainSteps.length > 0 || state.done || state.activity_summary)) && (
            <div className="cw-steps-wrap">
              {active ? (
                <div className="cw-activity-row">
                  <span className="cw-shimmer-label">
                    {STATUS_WORD[visual]}{elapsed ? ` · ${elapsed}` : ''}
                  </span>
                </div>
              ) : (
                <>
                  <button
                    type="button"
                    className="cw-steps-pill"
                    aria-expanded={stepsOpen}
                    onClick={() => setStepsOpen((v) => !v)}
                  >
                    <span aria-hidden="true">{stepsOpen ? '▾' : '▸'}</span>{' '}
                    Steps · {plainSteps.length} step{plainSteps.length === 1 ? '' : 's'} · {durationSecs}s
                  </button>
                  {stepsOpen && (
                    <div className="cw-steps-panel">
                      <ul className="cw-worked-list">
                        {plainSteps.map((s) => (
                          <li key={s.step_id} className="cw-worked-step">
                            <span className={s.ok ? 'cw-step-ok' : 'cw-step-fail'}>{s.ok ? '✓' : '✕'}</span>
                            <span>{s.label}</span>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </>
              )}
            </div>
          )}

          {state.interrupted && !state.done && (
            <div className="cw-calm-note" role="status">
              <span>Paused before finishing.</span>
              <button type="button" disabled={run.busy} onClick={() => void run.resume()} className="ring-btn ring-btn-primary">
                Resume
              </button>
            </div>
          )}

          {state.terminal === 'error' && state.error && (
            <div role="status" className="cw-calm-note">
              <span>{state.error.message || 'Stopped before finishing.'}</span>
              <button type="button" onClick={() => retryPrompt(state.prompt)} className="ring-btn ring-btn-primary">
                Try again
              </button>
            </div>
          )}
          <div ref={endRef} />
        </div>

        {drawerOpen && (
          <aside className="ring-overlay-drawer" aria-label="Inspector details">
            {state.plan && (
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
            <DelegationTree
              delegations={state.delegations}
              agent_names={agentNames}
              progress_by_agent={state.progress_by_agent}
              agent_thoughts={state.agent_thoughts}
              variant="tree"
              step_agent={state.step_agent}
              steps={state.plan?.steps}
              step_titles={state.step_titles}
              step_status={state.step_status}
            />
            <StepFeed
              feed={state.feed}
              thinking={state.thinking}
              live_text={state.live_text}
              live={active}
              live_draft={state.live_draft}
              live_verified={state.live_verified}
            />
            {journals.length > 0 && (
              <div className="ring-card ring-side-block">
                <div className="ring-card-title">CAN UNDO · {journals.length}</div>
                {journals.slice(0, 5).map((j) => (
                  <div key={j.journal_id} className="ring-undo-row">
                    <span>{j.label}</span>
                    <button type="button" onClick={() => void run.undo(j.journal_id)} className="ring-btn">
                      Undo
                    </button>
                  </div>
                ))}
              </div>
            )}
          </aside>
        )}
      </div>

      {hint && <div className="ring-hint">{hint}</div>}

      {active ? (
        <form onSubmit={handleSteer} className="ring-steer-bar">
          <input
            type="text"
            aria-label="Steer active run"
            value={steerNote}
            onChange={(e) => setSteerNote(e.target.value)}
            placeholder="Steer active run (note)…"
          />
          <button type="submit" disabled={run.busy || !steerNote.trim()} className="ring-btn">
            Steer
          </button>
          <button type="button" onClick={() => void run.cancel()} className="ring-btn" aria-label="Stop active run" title="Stop">
            <StopSquareIcon size={12} />
            <span>Stop</span>
          </button>
        </form>
      ) : (
        <form onSubmit={handleSend} className="ring-composer-box compact">
          {attachments.length > 0 && (
            <div className="cw-attach-chips">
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
                  </button>
                ))
              )}
            </div>
          )}
          <textarea
            aria-label="Ask Ring"
            ref={inputRef}
            rows={1}
            className="ring-textarea ring-composer-textarea"
            value={instruction}
            onChange={(e) => {
              const val = e.target.value;
              setInstruction(val);
              const cursor = e.target.selectionStart ?? val.length;
              const match = extractMentionQuery(val.slice(0, cursor));
              if (match) {
                setMentionQuery(match.query);
                setMentionIndex(0);
                setMentionOpen(true);
              } else {
                setMentionQuery('');
                setMentionOpen(false);
              }
            }}
            onPaste={(e) => {
              const pasted = e.clipboardData.getData('text/plain');
              if (!pasted) return;
              const { paths, cleanedText } = extractPathsFromText(pasted);
              if (paths.length === 0) return;
              e.preventDefault();
              setAttachments((prev) => [...new Set([...prev, ...paths])]);
              if (cleanedText) setInstruction((prev) => (prev ? `${prev} ${cleanedText}` : cleanedText));
            }}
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
              }
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault();
                handleSend();
              } else if (e.key === 'ArrowUp' && instruction === '' && lastPrompt) {
                e.preventDefault();
                setInstruction(lastPrompt);
              } else if (e.key === 'Escape' && mentionOpen) {
                setMentionOpen(false);
                setMentionQuery('');
              }
            }}
            placeholder={state.thread_id ? 'Follow up… (Shift+Enter for newline)' : 'Ask Ring…'}
          />
          <div className="ring-composer-footer">
            <div className="cw-composer-tools">
              <button
                type="button"
                className="cw-tool-icon-btn"
                aria-label="Attach path"
                title="Paste a path to attach"
                onClick={() => inputRef.current?.focus()}
              >
                <PaperclipIcon size={14} />
              </button>
              <button
                type="button"
                className="cw-tool-icon-btn"
                aria-label="Tag coworker with @"
                onClick={() =>
                  setMentionOpen((v) => {
                    const next = !v;
                    if (next) {
                      setMentionQuery('');
                      setMentionIndex(0);
                    }
                    return next;
                  })
                }
              >
                <AtSignIcon size={14} />
              </button>
              <ComposerModelControls
                compact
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
            <button
              type="submit"
              disabled={run.busy || (!instruction.trim() && attachments.length === 0)}
              className={`cw-circle-send-btn ${
                instruction.trim() || attachments.length > 0 ? 'ready' : ''
              }`}
              aria-label="Send message"
              title="Send"
            >
              <SendArrowIcon size={15} />
            </button>
          </div>
        </form>
      )}
    </section>
  );
}
