// MAOS Dive island host (DV-05): phase/caption/Stop/confirm/mode picker/
// first-run consent, on CONTRACTS section 3 events. Transport: real SSE
// (/api/dive/events) with a scripted mock fallback for the demo and for
// before DV-03 lands. Caption engine shown is always "whisper" or "typed".

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  DIVE_STARTER_CHIPS,
  DIVE_TTS_MUTED_KEY,
  applyDiveEvent,
  buildSafeSpokenSummary,
  capSessionSteps,
  confirmKeyboardHint,
  confirmSecondsLeft,
  divePhaseLabel,
  formatAutoTargetLabel,
  formatOutcomeSummary,
  formatTargetWindowOption,
  initialDiveState,
  isConfirmExpired,
  resolveDivePanelVisibility,
  resolveTargetHwndPayload,
  type DiveIslandState,
} from './diveModel';
import {
  DiveApiError,
  createDiveRun,
  decideDiveApproval,
  getDiveStatus,
  listDiveWindows,
  resetDiveSession,
  startDiveVoice,
  stopDiveRun,
  stopDiveVoice,
  streamDiveEvents,
} from './diveClient';
import { startDiveMock, type DiveMockHandle } from './diveMock';
import type { DiveMode, DiveStatusResponse, DiveStreamEvent, DiveTargetWindow } from './diveTypes';
import { MaosVisi, type VisiMood } from '../visi/MaosVisi';
import './dive.css';

const CONSENT_KEY = 'maos-dive-consent-v1';
const MODES: { id: DiveMode; label: string }[] = [
  { id: 'dry_run', label: 'Dry run' },
  { id: 'background', label: 'Background' },
  { id: 'drive', label: 'Drive' },
];

const MODE_DESCRIPTIONS: Record<DiveMode, string> = {
  dry_run: 'Preview each step before Dive changes anything.',
  background: 'Work in the target app while you use the rest of your desktop.',
  drive: 'Dive uses the desktop; your own input pauses it.',
};

function errorMessage(error: unknown, fallback: string): string {
  const raw = error instanceof Error && error.message.trim() ? error.message.trim() : '';
  if (!raw) return fallback;
  if (/dive is disabled|\[dive\]\.enabled|dive_disabled/i.test(raw)) {
    return 'Dive is turned off on this device.';
  }
  if (/voice.*disabled|\[voice\]\.enabled|voice_unavailable/i.test(raw)) {
    return 'Mouse Wispr is not ready yet.';
  }
  if (/vision model unavailable|vision_unavailable/i.test(raw)) {
    return 'The vision model is not loaded yet.';
  }
  if (/cannot target the maos window|maos-owned windows are excluded|maos_window_excluded/i.test(raw)) {
    return 'Pick another app window above — Dive will not control the MAOS window.';
  }
  if (/protected application|protected_app/i.test(raw)) {
    return 'That app is protected, so Dive will not control it.';
  }
  if (/no target window|target_not_found/i.test(raw)) {
    return 'Open another app window and pick it in Dive first.';
  }
  if (/run denied by owner|dive_denied/i.test(raw)) {
    return 'Run cancelled — you did not allow it.';
  }
  if (/approval timed out|dive_approval_timeout/i.test(raw)) {
    return 'Approval timed out, so Dive did not start.';
  }
  return raw;
}

function SpeakerIcon({ muted }: { muted: boolean }) {
  if (muted) {
    return (
      <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M2.5 6h2.7L8.5 3.2v9.6L5.2 10H2.5z" />
        <path d="M11 6l3.5 4" />
        <path d="M14.5 6L11 10" />
      </svg>
    );
  }
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M2.5 6h2.7L8.5 3.2v9.6L5.2 10H2.5z" />
      <path d="M11 5.6a3.4 3.4 0 0 1 0 4.8" />
      <path d="M12.9 3.7a6 6 0 0 1 0 8.6" />
    </svg>
  );
}

function MicIcon({ listening }: { listening: boolean }) {
  if (listening) {
    return (
      <svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
        <rect x="4" y="4" width="8" height="8" rx="2" />
      </svg>
    );
  }
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="5.5" y="1.75" width="5" height="8" rx="2.5" />
      <path d="M3.25 7.75a4.75 4.75 0 0 0 9.5 0" />
      <path d="M8 12.5v2" />
      <path d="M5.75 14.5h4.5" />
    </svg>
  );
}

// CONTRACTS section 3 phase names stay the source of truth; this only maps
// them onto the VISI figure's mood (DV-05b).
function diveMood(phase: DiveIslandState['phase']): VisiMood {
  switch (phase) {
    case 'listening':
      return 'listening';
    case 'thinking':
      return 'thinking';
    case 'working':
      return 'working';
    case 'needs_you':
      return 'needsYou';
    case 'done':
      return 'done';
    case 'stopped':
    case 'could_not':
      return 'failed';
    default:
      return 'idle';
  }
}

type TauriEventApi = {
  listen?: (event: string, cb: (e: { payload: unknown }) => void) => Promise<() => void>;
};

function tauriEventApi(): TauriEventApi | null {
  try {
    const w = window as unknown as { __TAURI__?: { event?: TauriEventApi } };
    return w.__TAURI__?.event ?? null;
  } catch {
    return null;
  }
}

export interface DiveIslandHostProps {
  defaultOpen?: boolean;
  embedded?: boolean;
  initialTask?: string;
  autoVoicePress?: number;
  onClose?: () => void;
}

export function DiveIslandHost({
  defaultOpen = false,
  embedded = false,
  initialTask,
  autoVoicePress,
  onClose,
}: DiveIslandHostProps = {}) {
  const [state, setState] = useState<DiveIslandState>(() => initialDiveState());
  const [mode, setMode] = useState<DiveMode>('dry_run');
  const [task, setTask] = useState(initialTask ?? '');
  const [open, setOpen] = useState(defaultOpen);
  const [pillHovered, setPillHovered] = useState(false);
  const [pillIntro, setPillIntro] = useState(true);
  const [consentPending, setConsentPending] = useState(() => {
    try {
      return !window.localStorage.getItem(CONSENT_KEY);
    } catch {
      return true;
    }
  });
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [talking, setTalking] = useState(false);
  const [diveStatus, setDiveStatus] = useState<DiveStatusResponse | null>(null);
  const [statusLoading, setStatusLoading] = useState(true);
  const [actionError, setActionError] = useState<string | null>(null);
  const [voiceHotkey, setVoiceHotkey] = useState<string | null>(null);
  const [copiedCaption, setCopiedCaption] = useState(false);
  const [ttsMuted, setTtsMuted] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(DIVE_TTS_MUTED_KEY) === '1';
    } catch {
      return false;
    }
  });
  const [targetWindows, setTargetWindows] = useState<DiveTargetWindow[]>([]);
  const [selectedHwnd, setSelectedHwnd] = useState<number | null>(null);
  const [windowsLoading, setWindowsLoading] = useState(false);
  // Auto is the default: Dive follows the task and resolves the window itself.
  // manualTarget=true reveals the window picker; run payloads then send target_hwnd.
  const [manualTarget, setManualTarget] = useState(false);
  const [autoTargetApp, setAutoTargetApp] = useState<string | null>(null);
  const [sessionSteps, setSessionSteps] = useState<string[]>([]);
  const [sessionResetting, setSessionResetting] = useState(false);

  const mockRef = useRef<DiveMockHandle | null>(null);
  const voiceSessionRef = useRef<string | null>(null);
  const talkingRef = useRef(false);
  const voiceStartingRef = useRef(false);
  const voiceReleasePendingRef = useRef(false);
  const decidedRef = useRef<Set<string>>(new Set());
  const modeInitializedRef = useRef(false);
  const stateRef = useRef(state);
  const diveStatusRef = useRef(diveStatus);
  const selectedHwndRef = useRef<number | null>(selectedHwnd);
  const manualTargetRef = useRef<boolean>(manualTarget);
  const ttsMutedRef = useRef<boolean>(ttsMuted);
  stateRef.current = state;
  diveStatusRef.current = diveStatus;
  selectedHwndRef.current = selectedHwnd;
  manualTargetRef.current = manualTarget;
  ttsMutedRef.current = ttsMuted;

  const apply = useCallback((evt: DiveStreamEvent) => {
    // Live-update the Auto pill from SSE dive_state target_app.
    if (evt.name === 'dive_state') {
      const targetApp = evt.data?.target_app;
      if (typeof targetApp === 'string' && targetApp.trim()) {
        setAutoTargetApp(targetApp);
      }
    }
    setState((prev) => applyDiveEvent(prev, evt));
  }, []);

  const handleCreateRunError = useCallback((error: unknown, fallback: string) => {
    if (
      error instanceof DiveApiError &&
      (error.code === 'dive_denied' || error.code === 'dive_approval_timeout')
    ) {
      setActionError(null);
      setState((prev) => {
        if (prev.done || prev.phase === 'stopped') {
          return { ...prev, runId: null, confirm: null };
        }
        return {
          ...prev,
          runId: null,
          phase: 'stopped',
          confirm: null,
          done: {
            status: 'stopped',
            modelClaim: 'none',
            modelSummary:
              error.code === 'dive_approval_timeout'
                ? 'Approval timed out, so Dive did not start.'
                : 'Run cancelled — you did not allow it.',
            verified: null,
            verifyReason: null,
            turns: prev.turn,
            elapsedMs: 0,
            modelSwaps: 0,
          },
        };
      });
      return;
    }
    setActionError(errorMessage(error, fallback));
    setState((prev) => ({ ...prev, runId: null, phase: 'idle', confirm: null, done: null }));
  }, []);

  const startMock = useCallback(
    (m: DiveMode, t?: string) => {
      setActionError(null);
      mockRef.current?.close();
      setState({ ...initialDiveState(), mode: m });
      mockRef.current = startDiveMock(apply, { mode: m, task: t });
      setOpen(true);
    },
    [apply],
  );

  // Real SSE subscription with reconnect (Last-Event-ID). Silent when the
  // daemon has no Dive endpoints yet (DV-03 pending): demo button covers it.
  useEffect(() => {
    const ctrl = new AbortController();
    let lastSeq = 0;
    let disposed = false;
    const loop = async () => {
      while (!disposed && !ctrl.signal.aborted) {
        try {
          lastSeq = await streamDiveEvents(apply, { signal: ctrl.signal, lastEventId: lastSeq });
        } catch {
          if (disposed || ctrl.signal.aborted) return;
          await new Promise((r) => setTimeout(r, 2000));
        }
      }
    };
    void loop();
    return () => {
      disposed = true;
      ctrl.abort();
    };
  }, [apply]);

  const voicePress = useCallback(async () => {
    if (talkingRef.current || voiceStartingRef.current) return;
    setActionError(null);
    talkingRef.current = true;
    voiceReleasePendingRef.current = false;
    setTalking(true);
    setOpen(true);
    apply({
      name: 'dive_state',
      seq: null,
      data: { run_id: null, state: 'listening', mode, target_app: null, turn: 0, max_turns: 12, lease_expires_at: null, reason: null, ts: new Date().toISOString() },
    });
    if (mockRef.current) {
      apply({
        name: 'dive_caption',
        seq: null,
        data: { session_id: 'mock', text: 'scroll', is_final: false, engine: 'whisper', confidence: null, ts: new Date().toISOString() },
      });
      return;
    }
    voiceStartingRef.current = true;
    try {
      const started = await startDiveVoice('island');
      voiceStartingRef.current = false;
      setVoiceHotkey(started.hotkey || null);
      if (voiceReleasePendingRef.current) {
        // User released before startDiveVoice resolved: stop immediately so mic never leaks open.
        voiceReleasePendingRef.current = false;
        voiceSessionRef.current = null;
        await stopDiveVoice(started.session_id, true).catch(() => undefined);
        apply({
          name: 'dive_state',
          seq: null,
          data: { run_id: null, state: 'idle', mode, target_app: null, turn: 0, max_turns: 12, lease_expires_at: null, reason: null, ts: new Date().toISOString() },
        });
        return;
      }
      voiceSessionRef.current = started.session_id;
    } catch (error) {
      voiceStartingRef.current = false;
      voiceReleasePendingRef.current = false;
      voiceSessionRef.current = null;
      talkingRef.current = false;
      setTalking(false);
      setActionError(errorMessage(error, 'Mouse Wispr could not start.'));
      apply({
        name: 'dive_state',
        seq: null,
        data: { run_id: null, state: 'idle', mode, target_app: null, turn: 0, max_turns: 12, lease_expires_at: null, reason: null, ts: new Date().toISOString() },
      });
    }
  }, [apply, mode]);

  const voiceRelease = useCallback(async () => {
    if (!talkingRef.current) return;
    talkingRef.current = false;
    setTalking(false);
    const resetIdle = () =>
      apply({
        name: 'dive_state',
        seq: null,
        data: { run_id: null, state: 'idle', mode, target_app: null, turn: 0, max_turns: 12, lease_expires_at: null, reason: null, ts: new Date().toISOString() },
      });
    if (!mockRef.current && voiceStartingRef.current) {
      voiceReleasePendingRef.current = true;
      resetIdle();
      return;
    }
    const finalText = mockRef.current ? 'scroll down' : null;
    let text = finalText;
    if (!mockRef.current) {
      const sid = voiceSessionRef.current ?? undefined;
      voiceSessionRef.current = null;
      if (!sid) {
        resetIdle();
        return;
      }
      try {
        const stopped = await stopDiveVoice(sid);
        text = stopped.final_text;
      } catch (error) {
        text = null;
        if (!(error instanceof DiveApiError && error.code === 'no_active_voice')) {
          setActionError(errorMessage(error, 'Mouse Wispr could not finish listening.'));
        }
      }
    }
    const cleaned = (text ?? '').trim();
    if (cleaned) {
      apply({
        name: 'dive_caption',
        seq: null,
        data: { session_id: 'island', text: cleaned, is_final: true, engine: 'whisper', confidence: null, ts: new Date().toISOString() },
      });
      setCopiedCaption(false);
      // Put dictated words into the composer immediately so the user can edit/copy them.
      setTask(cleaned);
      const diveEnabled = diveStatusRef.current?.enabled ?? false;
      const hasLiveRun =
        Boolean(stateRef.current.runId) &&
        !['idle', 'done', 'stopped', 'could_not'].includes(stateRef.current.phase);
      if (!hasLiveRun && !mockRef.current) {
        if (!diveEnabled) {
          setActionError(null);
          resetIdle();
          return;
        }
        setState({ ...initialDiveState(), mode, phase: 'thinking', captionText: cleaned, captionFinal: cleaned });
        try {
          const res = await createDiveRun({
            task: cleaned,
            mode,
            target_hwnd: resolveTargetHwndPayload(manualTargetRef.current, selectedHwndRef.current),
            source: 'voice',
            tts_muted: ttsMutedRef.current,
          });
          if (res.resolved_target_app?.trim()) {
            setAutoTargetApp(res.resolved_target_app);
          }
          setSessionSteps((prev) => capSessionSteps([...prev, cleaned]));
        } catch (error) {
          handleCreateRunError(error, 'Dive could not start that task.');
        }
      }
    } else {
      resetIdle();
    }
  }, [apply, handleCreateRunError, mode]);

  // Tauri global hotkey press/release -> voice start/stop.
  useEffect(() => {
    const evt = tauriEventApi();
    if (!evt?.listen) return;
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void evt
      .listen('dive-voice-hotkey', (msg) => {
        if (msg.payload === 'pressed') void voicePress();
        else if (msg.payload === 'released') void voiceRelease();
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
  }, [voicePress, voiceRelease]);

  // Allow @Dive mentions in RingWorkspaceView to open Dive with a prefilled task.
  useEffect(() => {
    if (embedded) return undefined;
    const onOpenTask = (ev: Event) => {
      const detail = (ev as CustomEvent<{ task?: string }>).detail;
      if (typeof detail?.task === 'string' && detail.task.trim()) {
        setTask(detail.task.trim());
      }
      setOpen(true);
    };
    window.addEventListener('maos:dive:open-task', onOpenTask);
    return () => window.removeEventListener('maos:dive:open-task', onOpenTask);
  }, [embedded]);

  useEffect(() => {
    if (typeof initialTask === 'string' && initialTask.trim()) {
      setTask(initialTask.trim());
    }
  }, [initialTask]);

  const lastAutoVoiceRef = useRef<number>(0);
  useEffect(() => {
    if (!autoVoicePress || autoVoicePress === lastAutoVoiceRef.current) return;
    lastAutoVoiceRef.current = autoVoicePress;
    void voicePress();
  }, [autoVoicePress, voicePress]);

  // Confirm countdown ticker.
  const confirm = state.confirm;
  useEffect(() => {
    if (!confirm) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 250);
    return () => window.clearInterval(id);
  }, [confirm]);

  const handleDecide = useCallback(
    async (allow: boolean) => {
      const c = stateRef.current.confirm;
      if (!c || decidedRef.current.has(c.approvalId)) return;
      decidedRef.current.add(c.approvalId);
      if (mockRef.current) {
        mockRef.current.decide(allow);
      } else {
        try {
          await decideDiveApproval(c.approvalId, allow);
        } catch (error) {
          setActionError(errorMessage(error, 'The approval could not be sent.'));
        }
      }
      setState((prev) => ({ ...prev, confirm: null }));
    },
    [],
  );

  // Expiry means deny (CONTRACTS s3): decide(false) exactly once.
  useEffect(() => {
    if (confirm && isConfirmExpired(confirm, nowMs)) {
      void handleDecide(false);
    }
  }, [confirm, nowMs, handleDecide]);

  const refreshWindows = useCallback(async () => {
    setWindowsLoading(true);
    try {
      const wins = await listDiveWindows();
      setTargetWindows(wins);
      setSelectedHwnd((prev) => {
        if (prev !== null && wins.some((w) => w.hwnd === prev)) return prev;
        return wins[0]?.hwnd ?? null;
      });
    } finally {
      setWindowsLoading(false);
    }
  }, []);

  const handleStart = useCallback(async () => {
    const t = task.trim();
    if (!t) return;
    setActionError(null);
    mockRef.current?.close();
    mockRef.current = null;
    setState({ ...initialDiveState(), mode, phase: 'thinking' });
    setOpen(true);
    try {
      const res = await createDiveRun({
        task: t,
        mode,
        target_hwnd: resolveTargetHwndPayload(manualTargetRef.current, selectedHwndRef.current),
        source: 'island',
        tts_muted: ttsMutedRef.current,
      });
      if (res.resolved_target_app?.trim()) {
        setAutoTargetApp(res.resolved_target_app);
      }
      setSessionSteps((prev) => capSessionSteps([...prev, t]));
    } catch (error) {
      handleCreateRunError(error, 'Dive could not start this task.');
    }
  }, [handleCreateRunError, mode, task]);

  const handleNewSession = useCallback(async () => {
    if (sessionResetting) return;
    if (mockRef.current) {
      setSessionSteps([]);
      return;
    }
    setSessionResetting(true);
    try {
      const ok = await resetDiveSession();
      if (ok) {
        setSessionSteps([]);
        setActionError(null);
      } else {
        setActionError('Could not start a new session. Try again.');
      }
    } finally {
      setSessionResetting(false);
    }
  }, [sessionResetting]);

  const handleStop = useCallback(async () => {
    const runId = stateRef.current.runId;
    if (mockRef.current) {
      mockRef.current.close();
      mockRef.current = null;
      apply({
        name: 'dive_done',
        seq: null,
        data: { run_id: runId ?? 'run-mock-1', status: 'stopped', model_claim: 'none', model_summary: 'Stopped by you.', verified: null, verify_reason: null, turns: stateRef.current.turn, elapsed_ms: 0, model_swaps: 0, ts: new Date().toISOString() },
      });
      return;
    }
    if (runId) {
      try {
        await stopDiveRun(runId, 'stopped_from_island');
      } catch (error) {
        if (error instanceof DiveApiError && (error.status === 404 || error.code === 'run_not_found')) {
          setActionError(null);
          setState((prev) => ({ ...prev, runId: null, phase: 'idle', confirm: null }));
          return;
        }
        setActionError(errorMessage(error, 'Dive could not stop this task.'));
      }
    }
  }, [apply]);

  const acceptConsent = () => {
    try {
      window.localStorage.setItem(CONSENT_KEY, 'ok');
    } catch {
      // storage unavailable: treat as consented for this session
    }
    setConsentPending(false);
  };

  const secondsLeft = confirmSecondsLeft(confirm, nowMs);
  const panelMeta = resolveDivePanelVisibility(open, state, secondsLeft);
  const visible = panelMeta.visible;
  const confirmPct = confirm ? Math.max(0, Math.min(100, (secondsLeft / Math.max(1, confirm.countdownS)) * 100)) : 0;
  const confirmHint = confirmKeyboardHint(secondsLeft);
  const captionShown = state.captionText || state.captionFinal;
  const canStop = useMemo(
    () =>
      Boolean(
        (state.runId && !['done', 'stopped', 'could_not'].includes(state.phase)) ||
        (mockRef.current && state.phase !== 'idle'),
      ),
    [state.phase, state.runId],
  );
  const phaseLabel = useMemo(() => divePhaseLabel(state), [state]);
  const doneSummary = useMemo(
    () => formatOutcomeSummary(state.done, phaseLabel),
    [state.done, phaseLabel],
  );
  const safeSpokenSummary = useMemo(
    () => buildSafeSpokenSummary(state, phaseLabel),
    [state, phaseLabel],
  );
  const formattedWindows = useMemo(
    () =>
      targetWindows.map((w) => ({
        hwnd: w.hwnd,
        ...formatTargetWindowOption(w),
      })),
    [targetWindows],
  );
  const selectedWindowTitle = useMemo(() => {
    const match = formattedWindows.find((w) => w.hwnd === selectedHwnd);
    return match?.title ?? undefined;
  }, [formattedWindows, selectedHwnd]);
  const hotkey = diveStatus?.voice_hotkey?.trim() || voiceHotkey || 'Ctrl+Shift+S';
  const diveOff = Boolean(diveStatus && !diveStatus.enabled);
  const availabilityNotices = useMemo(
    () => [
      ...(diveOff ? ['Dive automation is turned off. Mouse Wispr dictation is ready to use below.'] : []),
      ...(diveStatus && !diveStatus.dive_available && diveStatus.enabled
        ? ['Dive is not available right now.']
        : []),
      ...(diveStatus && !diveStatus.voice_enabled
        ? [diveStatus.voice_error ? `Mouse Wispr is not ready: ${diveStatus.voice_error}` : 'Mouse Wispr is not set up yet.']
        : []),
      ...(!statusLoading && !diveStatus ? ['Dive status is unavailable right now.'] : []),
    ],
    [diveOff, diveStatus, statusLoading],
  );
  const visibleError = useMemo(
    () =>
      actionError &&
      !(diveOff && /turned off/i.test(actionError)) &&
      !(state.done?.status === 'stopped' && /run cancelled|approval timed out/i.test(actionError))
        ? actionError
        : null,
    [actionError, diveOff, state.done?.status],
  );
  const toggleTtsMuted = useCallback(() => {
    setTtsMuted((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(DIVE_TTS_MUTED_KEY, next ? '1' : '0');
      } catch {
        // storage optional
      }
      return next;
    });
  }, []);
  const copyCaption = useCallback(() => {
    const val = (state.captionFinal || state.captionText || task).trim();
    if (!val) return;
    void navigator.clipboard?.writeText(val).then(() => {
      setCopiedCaption(true);
      window.setTimeout(() => setCopiedCaption(false), 1600);
    }).catch(() => undefined);
  }, [state.captionFinal, state.captionText, task]);
  const showStarterChips = !diveOff && state.phase === 'idle' && !task.trim() && !confirm;
  // Auto pill source of truth: live SSE target, then run response, then status seed.
  const effectiveTargetApp = state.targetApp ?? autoTargetApp ?? diveStatus?.last_target_app ?? null;
  const autoTargetLabel = useMemo(
    () => formatAutoTargetLabel(effectiveTargetApp, manualTarget),
    [effectiveTargetApp, manualTarget],
  );
  const displayedSessionSteps = useMemo(() => capSessionSteps(sessionSteps), [sessionSteps]);

  // Confirm card keyboard shortcuts: Enter -> Allow, Esc -> Deny (never auto-allow on Esc).
  useEffect(() => {
    if (!confirm) return undefined;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        void handleDecide(false);
        return;
      }
      if (e.key === 'Enter' && !e.shiftKey && secondsLeft > 0) {
        const tag = (e.target as HTMLElement | null)?.tagName;
        if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || tag === 'BUTTON') return;
        e.preventDefault();
        void handleDecide(true);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [confirm, handleDecide, secondsLeft]);

  useEffect(() => {
    if (!visible) return undefined;
    let current = true;
    setStatusLoading(true);
    void getDiveStatus().then((status) => {
      if (!current) return;
      setDiveStatus(status);
      if (status && !modeInitializedRef.current) {
        setMode(status.default_mode);
        modeInitializedRef.current = true;
      }
      if (status?.last_target_app?.trim()) {
        setAutoTargetApp((prev) => prev ?? status.last_target_app ?? null);
      }
      if (Array.isArray(status?.session_steps) && status.session_steps.length > 0) {
        setSessionSteps((prev) => (prev.length > 0 ? prev : capSessionSteps(status.session_steps)));
      }
      if (status?.enabled) {
        void refreshWindows();
      }
    }).finally(() => {
      if (current) setStatusLoading(false);
    });
    return () => {
      current = false;
    };
  }, [visible, refreshWindows]);

  useEffect(() => {
    if (visible) return undefined;
    setPillIntro(true);
    const t = window.setTimeout(() => setPillIntro(false), 5500);
    return () => window.clearTimeout(t);
  }, [visible]);

  if (!visible) {
    if (embedded) return null;
    const { needsYou, isWorking, label: pillHint } = panelMeta;
    const showLabel = pillIntro || pillHovered || needsYou;
    return (
      <div className="dv-root dv-root-pill">
        <button
          type="button"
          className={`dv-pill${pillIntro ? ' dv-pill-intro' : ''}${needsYou ? ' dv-pill-needs-you' : ''}`}
          onClick={() => setOpen(true)}
          onPointerEnter={() => setPillHovered(true)}
          onPointerLeave={() => setPillHovered(false)}
          aria-label={needsYou ? 'Open Dive — needs your confirmation' : 'Open Dive desktop helper'}
          title={needsYou ? 'Dive needs your confirmation' : `Dive desktop helper · Mouse Wispr (${hotkey})`}
          data-testid="dive-open"
        >
          <span className="dv-pill-orb" aria-hidden="true">
            <MaosVisi
              mood={needsYou ? 'needsYou' : isWorking ? diveMood(state.phase) : 'idle'}
              feelingOverride={pillHovered ? 'curious' : pillIntro ? 'delighted' : null}
              framing="face"
              coworkerId="dive"
              sizeHint={28}
              forceLive
              preferSnapshot={false}
              interactive
              freeLife
              label=""
              style={{ width: 28, height: 28 }}
              fallback={<span className="dv-pill-fallback">◆</span>}
            />
          </span>
          <span className={`dv-pill-meta${showLabel ? ' is-open' : ''}`}>
            <span className="dv-pill-name">Dive</span>
            <span className={`dv-pill-hint${needsYou ? ' is-needs-you' : ''}`}>
              {pillHint}
            </span>
          </span>
          <span className={`dv-pill-dot${needsYou ? ' is-needs-you' : ''}`} aria-hidden="true" />
        </button>
      </div>
    );
  }

  return (
    <div className={embedded ? 'dv-root dv-root-embedded' : 'dv-root'}>
      <section
        className="dv-card"
        aria-label="Dive"
        data-testid="dive-island"
        onKeyDown={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !diveOff && !canStop && !confirm && task.trim()) {
            e.preventDefault();
            void handleStart();
          }
        }}
      >
        <div className="dv-header">
          <MaosVisi
            mood={diveMood(state.phase)}
            framing="face"
            coworkerId="dive"
            sizeHint={28}
            preferSnapshot={false}
            interactive
            freeLife
            label="Dive figure"
            style={{ width: 28, height: 28 }}
            fallback={<span aria-hidden="true">◆</span>}
          />
          <span className="dv-title">Dive</span>
          <span className="dv-phase" data-phase={state.phase} role="status">{phaseLabel}</span>
          <button
            type="button"
            className="dv-mute-btn"
            aria-pressed={ttsMuted}
            aria-label={ttsMuted ? 'Unmute Dive voice' : 'Mute Dive voice'}
            title={ttsMuted ? 'Voice muted — click to unmute' : 'Voice on — click to mute'}
            onClick={toggleTtsMuted}
            data-testid="dive-tts-mute"
          >
            <SpeakerIcon muted={ttsMuted} />
          </button>
          <button
            type="button"
            className="dv-close"
            aria-label="Hide Dive panel"
            title="Close Dive"
            onClick={() => {
              setOpen(false);
              onClose?.();
            }}
          >
            ×
          </button>
        </div>

        {consentPending && (
          <div className="dv-notice dv-notice-consent">
            <p>
              Dive can look at your screen and click and type for you. It starts in Dry run:
              it shows you what it would do, and changes nothing until you switch it on.
              Screen pixels of the target app, kept in memory only, 0 bytes leave this device.
            </p>
            <button type="button" className="dv-btn" onClick={acceptConsent}>Got it</button>
          </div>
        )}

        {availabilityNotices.length > 0 && (
          <div className="dv-availability" role="status">
            {availabilityNotices.map((notice) => <p key={notice}>{notice}</p>)}
          </div>
        )}

        {!diveOff && (
          <>
            <div className="dv-modes" role="radiogroup" aria-label="Dive mode">
              {MODES.map((m) => (
                <button
                  key={m.id}
                  type="button"
                  role="radio"
                  aria-checked={mode === m.id}
                  className="dv-mode-btn"
                  data-active={mode === m.id}
                  onClick={() => setMode(m.id)}
                >
                  {m.label}
                </button>
              ))}
            </div>
            <p className="dv-mode-description">{MODE_DESCRIPTIONS[mode]}</p>
            {!manualTarget ? (
              <div className="dv-target-row">
                <span
                  className="dv-auto-target-pill"
                  role="status"
                  aria-label={`Target: ${autoTargetLabel}`}
                  title={effectiveTargetApp ?? undefined}
                  data-testid="dive-auto-target"
                >
                  {autoTargetLabel}
                </span>
                <button
                  type="button"
                  className="dv-target-change"
                  onClick={() => {
                    setManualTarget(true);
                    void refreshWindows();
                  }}
                  data-testid="dive-target-change"
                >
                  Change
                </button>
              </div>
            ) : (
              <div className="dv-target-row">
                <label className="dv-target-label" htmlFor="dv-target-select">Target</label>
                <div className="dv-target-select-wrap">
                  <select
                    id="dv-target-select"
                    className="dv-target-select"
                    value={selectedHwnd ?? ''}
                    onChange={(e) => setSelectedHwnd(e.target.value ? Number(e.target.value) : null)}
                    aria-label="Target window for Dive"
                    title={selectedWindowTitle}
                  >
                    {formattedWindows.length === 0 ? (
                      <option value="">{windowsLoading ? 'Looking for open apps…' : 'No other app window open'}</option>
                    ) : (
                      formattedWindows.map((w) => (
                        <option key={w.hwnd} value={w.hwnd} title={w.title}>
                          {w.label}
                        </option>
                      ))
                    )}
                  </select>
                </div>
                <button
                  type="button"
                  className="dv-target-refresh"
                  onClick={() => void refreshWindows()}
                  disabled={windowsLoading}
                  aria-label="Refresh open windows"
                  title="Refresh open windows"
                >
                  ↻
                </button>
                <button
                  type="button"
                  className="dv-target-use-auto"
                  onClick={() => setManualTarget(false)}
                  data-testid="dive-use-auto"
                >
                  Use Auto
                </button>
              </div>
            )}
          </>
        )}

        <div className="dv-composer">
          <input
            className="dv-input"
            type="text"
            spellCheck={false}
            autoComplete="off"
            value={task}
            onChange={(e) => setTask(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !diveOff) {
                e.preventDefault();
                void (canStop ? handleStop() : handleStart());
              }
              if (e.key === 'Escape') void handleStop();
            }}
            placeholder={diveOff ? `Hold ${hotkey} to dictate…` : 'Tell Dive what to do…'}
            aria-label="Task for Dive"
          />
          <button
            type="button"
            className="dv-mic"
            aria-pressed={talking}
            aria-label={talking ? 'Listening; release to transcribe' : `Hold to talk with Mouse Wispr (${hotkey})`}
            title={`Hold to talk · ${hotkey}`}
            onContextMenu={(e) => e.preventDefault()}
            onPointerDown={() => void voicePress()}
            onPointerUp={() => void voiceRelease()}
            onPointerLeave={() => void voiceRelease()}
            onPointerCancel={() => void voiceRelease()}
            onBlur={() => void voiceRelease()}
            onKeyDown={(e) => {
              if ((e.key === ' ' || e.key === 'Enter') && !e.repeat) {
                e.preventDefault();
                void voicePress();
              }
              if (e.key === 'Escape') void handleStop();
            }}
            onKeyUp={(e) => {
              if (e.key === ' ' || e.key === 'Enter') void voiceRelease();
            }}
          >
            <MicIcon listening={talking} />
          </button>
          {diveOff && !canStop ? (
            <button
              type="button"
              className="dv-primary-action"
              onClick={copyCaption}
              disabled={!task.trim()}
            >
              {copiedCaption ? 'Copied' : 'Copy'}
            </button>
          ) : (
            <button
              type="button"
              className={`dv-primary-action ${canStop ? 'is-stop' : ''}`}
              onClick={() => void (canStop ? handleStop() : handleStart())}
              disabled={!canStop && !task.trim()}
              title={canStop ? 'Stop (Esc)' : 'Start (Ctrl+Enter)'}
            >
              {canStop ? 'Stop' : 'Start'}
            </button>
          )}
        </div>

        {showStarterChips && (
          <div className="dv-starters" role="group" aria-label="Quick Dive tasks">
            {DIVE_STARTER_CHIPS.map((chip) => (
              <button
                key={chip.id}
                type="button"
                className="dv-starter-chip"
                onClick={() => setTask(chip.prompt)}
                title={chip.prompt}
                data-testid={`dive-starter-${chip.id}`}
              >
                {chip.label}
              </button>
            ))}
          </div>
        )}

        {displayedSessionSteps.length > 0 && (
          <div className="dv-session-strip" role="group" aria-label="Session steps" data-testid="dive-session-strip">
            <div className="dv-session-steps">
              {displayedSessionSteps.map((step, i) => (
                <span key={`${i}-${step}`} className="dv-session-step" title={step}>
                  {step}
                </span>
              ))}
            </div>
            <button
              type="button"
              className="dv-session-reset"
              onClick={() => void handleNewSession()}
              disabled={sessionResetting}
              data-testid="dive-new-session"
            >
              {sessionResetting ? 'Starting…' : 'New session'}
            </button>
          </div>
        )}

        {!diveOff && !canStop && task.trim().length > 0 && !confirm && (
          <p className="dv-shortcut-hint">Ctrl+Enter to start</p>
        )}

        {visibleError && <div className="dv-error" role="alert">{visibleError}</div>}

        {(state.phase === 'listening' || captionShown) && (
          <div className="dv-caption" role="status" aria-live="polite" data-listening={state.phase === 'listening'}>
            <span className="dv-caption-text">{captionShown || 'Listening…'}</span>
            {state.phase === 'listening' ? (
              <span className="dv-on-device">on-device</span>
            ) : (
              <button type="button" className="dv-copy-chip" onClick={copyCaption}>
                {copiedCaption ? 'Copied' : 'Copy'}
              </button>
            )}
          </div>
        )}

        {(state.targetApp || state.turn > 0) && (
          <div className="dv-run-status">
            {state.targetApp ? `On ${state.targetApp} · ` : ''}
            Turn {state.turn}/{state.maxTurns}
            {state.leaseExpiresAt ? ` · lease until ${new Date(state.leaseExpiresAt).toLocaleTimeString()}` : ''}
            {state.reason ? ` · ${state.reason}` : ''}
          </div>
        )}

        {confirm && (
          <div className="dv-confirm" role="alertdialog" aria-label="Confirm Dive action" data-testid="dive-confirm">
            <div className="dv-confirm-summary">{confirm.summary}</div>
            <div className="dv-confirm-reason">
              {confirm.scope === 'run'
                ? 'Dive needs your OK before it starts.'
                : `${confirm.targetApp}${confirm.targetName ? ` → ${confirm.targetName}` : ''} — ${confirm.reason}`}
            </div>
            <div className="dv-countbar" aria-hidden="true">
              <div className="dv-countbar-fill" style={{ width: '100%', transform: `scaleX(${confirmPct / 100})` }} />
            </div>
            <div className="dv-run-status">
              {secondsLeft > 0 ? `Saying no in ${secondsLeft}s if you do nothing.` : 'Time up — saying no.'}
            </div>
            {confirm.allowAlways && (
              <label className="dv-run-status">
                <input type="checkbox" defaultChecked /> Always allow this kind of step
              </label>
            )}
            <div className="dv-confirm-actions">
              <span className="dv-confirm-hint">{confirmHint}</span>
              <div className="dv-confirm-btns">
                <button type="button" className="dv-btn dv-btn-primary" disabled={secondsLeft <= 0} onClick={() => void handleDecide(true)}>
                  Allow
                </button>
                <button type="button" className="dv-btn dv-btn-danger" disabled={secondsLeft <= 0} onClick={() => void handleDecide(false)}>
                  Don’t allow
                </button>
              </div>
            </div>
          </div>
        )}

        {state.actions.length > 0 && (
          <details className="dv-actions">
            <summary>Activity <span>{state.actions.length}</span></summary>
            <div className="dv-action-list" aria-label="Dive actions">
              {state.actions.slice(-6).map((a) => (
                <details key={`${a.seq}-${a.ts}`}>
                  <summary>{a.human}</summary>
                  <div className="dv-action-raw">{a.rawLine}</div>
                </details>
              ))}
            </div>
          </details>
        )}

        {state.done && (
          <div className="dv-done" role="status">
            <span className="dv-done-text">{doneSummary}</span>
            {safeSpokenSummary && (
              <span
                className="dv-on-device"
                title={
                  ttsMuted
                    ? 'Talk-back voice is muted for new voice runs'
                    : 'Spoken on-device via Paradee after voice runs'
                }
              >
                {ttsMuted ? 'muted' : 'voice'}
              </span>
            )}
          </div>
        )}

        <footer className="dv-footer">
          <span>on-device · 0 bytes leave</span>
          {state.phase === 'idle' && !mockRef.current && (
            <button type="button" className="dv-demo-link" onClick={() => startMock(mode, task.trim() || undefined)}>
              Try demo
            </button>
          )}
        </footer>
      </section>
    </div>
  );
}
