// MAOS Dive island host (DV-05): phase/caption/Stop/confirm/mode picker/
// first-run consent, on CONTRACTS section 3 events. Transport: real SSE
// (/api/dive/events) with a scripted mock fallback for the demo and for
// before DV-03 lands. Caption engine shown is always "whisper" or "typed".

import { useCallback, useEffect, useRef, useState } from 'react';
import {
  applyDiveEvent,
  confirmSecondsLeft,
  divePhaseLabel,
  initialDiveState,
  isConfirmExpired,
  type DiveIslandState,
} from './diveModel';
import {
  createDiveRun,
  decideDiveApproval,
  startDiveVoice,
  stopDiveRun,
  stopDiveVoice,
  streamDiveEvents,
} from './diveClient';
import { startDiveMock, type DiveMockHandle } from './diveMock';
import type { DiveMode, DiveStreamEvent } from './diveTypes';
import { MaosVisi, type VisiMood } from '../visi/MaosVisi';
import './dive.css';

const CONSENT_KEY = 'maos-dive-consent-v1';
const MODES: { id: DiveMode; label: string }[] = [
  { id: 'dry_run', label: 'Dry run' },
  { id: 'background', label: 'Background' },
  { id: 'drive', label: 'Drive' },
];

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
  onClose?: () => void;
}

export function DiveIslandHost({ defaultOpen = false, embedded = false, onClose }: DiveIslandHostProps = {}) {
  const [state, setState] = useState<DiveIslandState>(() => initialDiveState());
  const [mode, setMode] = useState<DiveMode>('dry_run');
  const [task, setTask] = useState('');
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

  const mockRef = useRef<DiveMockHandle | null>(null);
  const voiceSessionRef = useRef<string | null>(null);
  const decidedRef = useRef<Set<string>>(new Set());
  const stateRef = useRef(state);
  stateRef.current = state;

  const apply = useCallback((evt: DiveStreamEvent) => {
    setState((prev) => applyDiveEvent(prev, evt));
  }, []);

  const startMock = useCallback(
    (m: DiveMode, t?: string) => {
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
    if (talking) return;
    setTalking(true);
    setOpen(true);
    apply({
      name: 'dive_state',
      seq: null,
      data: { run_id: null, state: 'listening', mode, target_app: null, turn: 0, max_turns: 8, lease_expires_at: null, reason: null, ts: new Date().toISOString() },
    });
    if (mockRef.current) {
      apply({
        name: 'dive_caption',
        seq: null,
        data: { session_id: 'mock', text: 'scroll', is_final: false, engine: 'whisper', confidence: null, ts: new Date().toISOString() },
      });
      return;
    }
    try {
      const started = await startDiveVoice('island');
      voiceSessionRef.current = started.session_id;
    } catch {
      voiceSessionRef.current = null;
    }
  }, [apply, mode, talking]);

  const voiceRelease = useCallback(async () => {
    if (!talking) return;
    setTalking(false);
    const finalText = mockRef.current ? 'scroll down' : null;
    let text = finalText;
    if (!mockRef.current) {
      try {
        const stopped = await stopDiveVoice(voiceSessionRef.current ?? undefined);
        text = stopped.final_text;
      } catch {
        text = null;
      }
      voiceSessionRef.current = null;
    }
    if (text) {
      apply({
        name: 'dive_caption',
        seq: null,
        data: { session_id: 'island', text, is_final: true, engine: 'whisper', confidence: null, ts: new Date().toISOString() },
      });
      if (!stateRef.current.runId && !mockRef.current) {
        try {
          await createDiveRun({ task: text, mode, source: 'voice' });
        } catch {
          startMock(mode, text);
        }
      }
    } else {
      apply({
        name: 'dive_state',
        seq: null,
        data: { run_id: stateRef.current.runId, state: 'idle', mode, target_app: null, turn: 0, max_turns: 8, lease_expires_at: null, reason: null, ts: new Date().toISOString() },
      });
    }
  }, [apply, mode, startMock, talking]);

  // Tauri global hotkey (Ctrl+Alt+M) press/release -> voice start/stop.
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

  // Confirm countdown ticker.
  const confirm = state.confirm;
  useEffect(() => {
    if (!confirm) return;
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
        } catch {
          // Backend will surface the failure; local confirm clears below.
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

  const handleStart = useCallback(async () => {
    const t = task.trim();
    if (!t) return;
    try {
      await createDiveRun({ task: t, mode, source: 'island' });
      setOpen(true);
    } catch {
      startMock(mode, t);
    }
  }, [mode, startMock, task]);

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
      } catch {
        // dive_done arrives over SSE when the daemon processes the stop.
      }
    }
  }, [apply]);

  const acceptConsent = (demo: boolean) => {
    try {
      window.localStorage.setItem(CONSENT_KEY, demo ? 'demo' : 'ok');
    } catch {
      // storage unavailable: treat as consented for this session
    }
    setConsentPending(false);
    if (demo) startMock('dry_run');
  };

  const active = state.phase !== 'idle';
  const visible = open || active || consentPending;
  const secondsLeft = confirmSecondsLeft(confirm, nowMs);
  const confirmPct = confirm ? Math.max(0, Math.min(100, (secondsLeft / Math.max(1, confirm.countdownS)) * 100)) : 0;
  const captionShown = state.captionText || state.captionFinal;

  useEffect(() => {
    if (visible) return undefined;
    setPillIntro(true);
    const t = window.setTimeout(() => setPillIntro(false), 5500);
    return () => window.clearTimeout(t);
  }, [visible]);

  if (!visible) {
    if (embedded) return null;
    const showLabel = pillIntro || pillHovered;
    return (
      <div className="dv-root dv-root-pill">
        <button
          type="button"
          className={`dv-pill${pillIntro ? ' dv-pill-intro' : ''}`}
          onClick={() => setOpen(true)}
          onPointerEnter={() => setPillHovered(true)}
          onPointerLeave={() => setPillHovered(false)}
          aria-label="Open Dive desktop helper"
          title="Dive desktop helper · Mouse Wispr (Ctrl+Alt+M)"
          data-testid="dive-open"
        >
          <span className="dv-pill-orb" aria-hidden="true">
            <MaosVisi
              mood="idle"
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
            <span className="dv-pill-hint">Desktop helper</span>
          </span>
          <span className="dv-pill-dot" aria-hidden="true" />
        </button>
      </div>
    );
  }

  return (
    <div className={embedded ? 'dv-root dv-root-embedded' : 'dv-root'}>
      <section className="dv-card" aria-label="Dive" data-testid="dive-island">
        <div className="dv-header">
          <MaosVisi
            mood={diveMood(state.phase)}
            framing="face"
            coworkerId="dive"
            sizeHint={28}
            label="Dive figure"
            style={{ width: 28, height: 28 }}
            fallback={<span aria-hidden="true">◆</span>}
          />
          <span className="dv-title">Dive</span>
          <span className="dv-phase" role="status">{divePhaseLabel(state)}</span>
          <button
            type="button"
            className="dv-close"
            aria-label="Hide Dive panel"
            onClick={() => {
              setOpen(false);
              onClose?.();
            }}
          >
            ×
          </button>
        </div>

        {consentPending && (
          <div className="dv-consent">
            <div>
              Dive can look at your screen and click and type for you. It starts in Dry run:
              it shows you what it would do, and changes nothing until you switch it on.
              Screen pixels of the target app, kept in memory only, 0 bytes leave this device.
            </div>
            <div className="dv-row">
              <button type="button" className="dv-btn dv-btn-primary" onClick={() => acceptConsent(true)}>
                See it work first
              </button>
              <button type="button" className="dv-btn" onClick={() => acceptConsent(false)}>
                Got it
              </button>
            </div>
          </div>
        )}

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

        <div className="dv-row">
          <input
            className="dv-input"
            type="text"
            value={task}
            onChange={(e) => setTask(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleStart();
              if (e.key === 'Escape') void handleStop();
            }}
            placeholder="Tell Dive what to do…"
            aria-label="Task for Dive"
          />
          <button type="button" className="dv-btn dv-btn-primary" onClick={() => void handleStart()} disabled={!task.trim()}>
            Start
          </button>
        </div>

        <div className="dv-row">
          <button
            type="button"
            className="dv-btn dv-talk"
            aria-pressed={talking}
            aria-label="Hold to talk"
            onPointerDown={() => void voicePress()}
            onPointerUp={() => void voiceRelease()}
            onPointerLeave={() => void voiceRelease()}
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
            {talking ? 'Mouse Wispr listening… release to send' : 'Mouse Wispr · Ctrl+Alt+M'}
          </button>
          {(state.runId || mockRef.current) && (
            <button type="button" className="dv-btn dv-btn-danger" onClick={() => void handleStop()}>
              Stop
            </button>
          )}
          {state.phase === 'idle' && !mockRef.current && (
            <button type="button" className="dv-btn" onClick={() => startMock(mode)}>
              Demo
            </button>
          )}
        </div>

        <div className="dv-caption" role="status" aria-live="polite" data-listening={state.phase === 'listening'}>
          {captionShown ? (
            <span>
              {state.captionFinal || state.captionText}
              <span className="dv-status"> · {state.captionEngine}</span>
            </span>
          ) : (
            <span className="dv-caption-empty">Your words will appear here.</span>
          )}
        </div>

        {(state.targetApp || state.turn > 0) && (
          <div className="dv-status">
            {state.targetApp ? `On ${state.targetApp} · ` : ''}
            Turn {state.turn}/{state.maxTurns}
            {state.leaseExpiresAt ? ` · lease until ${new Date(state.leaseExpiresAt).toLocaleTimeString()}` : ''}
            {state.reason ? ` · ${state.reason}` : ''}
          </div>
        )}

        {confirm && (
          <div className="dv-confirm" role="alert" data-testid="dive-confirm">
            <div className="dv-confirm-summary">{confirm.summary}</div>
            <div className="dv-confirm-reason">
              {confirm.targetApp}
              {confirm.targetName ? ` → ${confirm.targetName}` : ''} — {confirm.reason}
            </div>
            <div className="dv-countbar" aria-hidden="true">
              <div className="dv-countbar-fill" style={{ width: '100%', transform: `scaleX(${confirmPct / 100})` }} />
            </div>
            <div className="dv-status">
              {secondsLeft > 0 ? `Saying no in ${secondsLeft}s if you do nothing.` : 'Time up — saying no.'}
            </div>
            {confirm.allowAlways && (
              <label className="dv-status">
                <input type="checkbox" defaultChecked /> Always allow this kind of step
              </label>
            )}
            <div className="dv-row">
              <button type="button" className="dv-btn dv-btn-primary" disabled={secondsLeft <= 0} onClick={() => void handleDecide(true)}>
                Allow
              </button>
              <button type="button" className="dv-btn dv-btn-danger" disabled={secondsLeft <= 0} onClick={() => void handleDecide(false)}>
                Don’t allow
              </button>
            </div>
          </div>
        )}

        {state.actions.length > 0 && (
          <div className="dv-actions" aria-label="Dive actions">
            {state.actions.slice(-6).map((a) => (
              <details key={`${a.seq}-${a.ts}`}>
                <summary>{a.human}</summary>
                <div className="dv-action-raw">{a.rawLine}</div>
              </details>
            ))}
          </div>
        )}

        {state.done && (
          <div className="dv-done" role="status">
            {state.done.status === 'done' || state.done.status === 'done_unverified'
              ? state.done.modelSummary ?? 'Finished.'
              : state.done.modelSummary ?? divePhaseLabel(state)}
            {state.done.verified === false && state.done.verifyReason ? ` (${state.done.verifyReason})` : ''}
          </div>
        )}
      </section>
    </div>
  );
}
