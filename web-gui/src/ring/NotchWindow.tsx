// OS-level Notch window (#/notch). Standalone entry (no SessionProvider).
// Uses notchModel pure state machine + existing SSE/inbox/approvals APIs.
// Tauri: invoke('notch_set_state', {visual,w,h}) + invoke('notch_set_config', ...)
// when window.__TAURI__ exists; otherwise no-op (browser dev).
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { bootstrapSessionToken, fetchStatus, getSessionToken } from '../api/client';
import { CoworkerAvatar } from './CoworkerAvatar';
import {
  cancelRun,
  decideRingApproval,
  getRun,
  listContacts,
  listRoutines,
  listRuns,
  startRun,
  streamRunEvents,
} from './ringClient';
import type { RingContact, RingRunSummary, RoutineRow } from './ringTypes';
import type { DaemonStatus } from '../types';
import {
  DONE_AUTO_COLLAPSE_MS,
  allowedDoneActions,
  allowedNotchActions,
  concurrentBadgeCount,
  formatElapsed,
  isStrictEmailApproval,
  loopProgressHint,
  nextReconnectDelayMs,
  primaryActionFor,
  privacyDotFor,
  resolveNotchState,
  shouldPulseOnNeedsYou,
  type NotchApprovalSummary,
  type NotchResultSummary,
  type NotchRunSummary,
  type NotchVisual,
} from './notchModel';
import './notch.css';

interface TauriEventApi {
  listen?: (event: string, cb: (event: { payload: unknown }) => void) => Promise<() => void>;
}

interface TauriCore {
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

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

function isTauriShell(): boolean {
  return tauriCore() !== null;
}

function readAutoHideIdlePref(): boolean {
  try {
    return localStorage.getItem('maos:notch:auto-hide') === '1';
  } catch {
    return false;
  }
}

async function notifyNotchSize(
  visual: NotchVisual,
  w: number,
  h: number,
  growFirst: boolean,
): Promise<void> {
  const core = tauriCore();
  if (!core) return;
  try {
    if (visual === 'idle' && readAutoHideIdlePref()) {
      await core.invoke('notch_set_state', {
        stateW: 0,
        stateH: 0,
        focus: false,
        growFirst: false,
      });
      return;
    }
    const focus = visual === 'composer' || visual === 'expanded';
    await core.invoke('notch_set_state', {
      stateW: w,
      stateH: h,
      focus,
      growFirst,
    });
  } catch {
    // browser dev: no-op
  }
}

function toNotchRuns(runs: RingRunSummary[]): NotchRunSummary[] {
  return runs.slice(0, 8).map((r) => ({
    run_id: r.run_id,
    coworkerName: r.bot_id ?? 'Ring',
    stepLabel: r.summary ?? r.prompt.slice(0, 48),
    startedAtMs: r.created_at ? Date.parse(r.created_at) : undefined,
    status: r.status as NotchRunSummary['status'],
  }));
}

const QUICK_TEMPLATES = ['Summarize', 'Extract table', 'Ask...'] as const;

export const NotchWindow: React.FC = () => {
  const [tokenReady, setTokenReady] = useState(() => {
    try {
      bootstrapSessionToken();
      return Boolean(getSessionToken());
    } catch {
      return false;
    }
  });
  const [runs, setRuns] = useState<RingRunSummary[]>([]);
  const [pending, setPending] = useState<NotchApprovalSummary | null>(null);
  const [pendingRunId, setPendingRunId] = useState<string | null>(null);
  const [lastResult, setLastResult] = useState<NotchResultSummary | null>(null);
  const [doneAt, setDoneAt] = useState<number | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [composerOpen, setComposerOpen] = useState(false);
  const [dismissedId, setDismissedId] = useState<string | null>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [handoff, setHandoff] = useState('');
  const [handoffCw, setHandoffCw] = useState('');
  const [handoffTemplate, setHandoffTemplate] = useState<(typeof QUICK_TEMPLATES)[number]>('Summarize');
  const [attachments, setAttachments] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [pulse, setPulse] = useState(false);
  const prevVisualRef = useRef<NotchVisual>('idle');
  const prevAreaRef = useRef<number>(180 * 32);
  const handoffInputRef = useRef<HTMLInputElement | null>(null);
  const sseAbortRef = useRef<AbortController | null>(null);
  const reconnectAttemptRef = useRef(0);
  const doneTimerRef = useRef<number | null>(null);

  // Keep transparent window backdrop & sync light/dark theme across main <-> notch windows.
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
  }, []);

  // Listen for Tauri global hotkey Ctrl+Alt+Space composer toggle event.
  useEffect(() => {
    const evt = tauriWindowBridge().event;
    if (!evt?.listen) return;
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void evt
      .listen('notch-toggle-composer', (msg) => {
        const open = typeof msg.payload === 'boolean' ? msg.payload : true;
        setExpanded(false);
        setComposerOpen(open);
        if (open) {
          window.setTimeout(() => handoffInputRef.current?.focus(), 20);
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

  // One-shot bootstrap (no polling when idle).
  useEffect(() => {
    bootstrapSessionToken();
    setTokenReady(Boolean(getSessionToken()));
    void Promise.allSettled([
      fetchStatus().then(setStatus).catch(() => undefined),
      listContacts().then(setContacts).catch(() => [] as RingContact[]),
      listRoutines().then(setRoutines).catch(() => [] as RoutineRow[]),
      listRuns(8).then((r) => {
        setRuns(r);
        const waiting = r.find((x) => x.status === 'waiting_approval');
        if (waiting) void refreshPending(waiting.run_id);
      }).catch(() => undefined),
    ]);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const refreshPending = useCallback(async (runId: string) => {
    try {
      const snap = await getRun(runId);
      const pa = snap.pending_approval as unknown as {
        id: string;
        tool: string;
        summary?: string;
        tier?: string;
        preview?: { kind?: string };
      } | null;
      if (pa) {
        setPending({
          id: pa.id,
          tool: pa.tool,
          summary: pa.summary ?? pa.tool,
          tier: pa.tier,
          previewKind: (pa.preview?.kind as NotchApprovalSummary['previewKind']) ?? 'other',
        });
        setPendingRunId(runId);
        setDismissedId((d) => (d === pa.id ? null : d));
      } else {
        setPending(null);
        setPendingRunId(null);
      }
      if (snap.run.status === 'completed' || snap.run.status === 'partial' || snap.run.status === 'failed') {
        setLastResult({
          text: snap.run.summary ?? snap.run.prompt.slice(0, 120),
          status: snap.run.status as NotchResultSummary['status'],
        });
        setDoneAt(Date.now());
      }
    } catch {
      // keep last known
    }
  }, []);

  // SSE subscribe for the active run only; reconnect with backoff, no idle timers.
  useEffect(() => {
    const active = runs.find((r) => r.status === 'running' || r.status === 'waiting_approval');
    if (!active || !tokenReady) return;
    let cancelled = false;
    const ctrl = new AbortController();
    sseAbortRef.current?.abort();
    sseAbortRef.current = ctrl;
    (async () => {
      try {
        await streamRunEvents(
          active.run_id,
          0,
          (evt) => {
            if (cancelled || ctrl.signal.aborted) return;
            if (evt.name === 'approval_required') {
              const d = evt.data as { id: string; tool: string; summary?: string; tier?: string; preview?: { kind?: string } };
              setPending({
                id: String(d.id),
                tool: String(d.tool),
                summary: String(d.summary ?? d.tool),
                tier: d.tier,
                previewKind: (d.preview?.kind as NotchApprovalSummary['previewKind']) ?? 'other',
              });
              setPendingRunId(active.run_id);
              setDismissedId(null);
              reconnectAttemptRef.current = 0;
            } else if (evt.name === 'approval_resolved') {
              setPending(null);
              setPendingRunId(null);
            } else if (evt.name === 'done') {
              const d = evt.data as { status?: string; summary?: string };
              const st = (d.status ?? 'completed') as NotchResultSummary['status'];
              setLastResult({ text: String(d.summary ?? 'Done'), status: st });
              setDoneAt(Date.now());
              setPending(null);
              setPendingRunId(null);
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
  }, [runs, tokenReady, refreshPending]);

  // Ticking clock ONLY while working/needs-you (elapsed label); never when idle.
  const hasActive = runs.some((r) => r.status === 'running' || r.status === 'waiting_approval');
  useEffect(() => {
    if (!hasActive && !pending) return;
    const t = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [hasActive, pending]);

  const resolved = useMemo(() => {
    const input = {
      runs: toNotchRuns(runs),
      pendingApproval: dismissedId && pending?.id === dismissedId ? null : pending,
      lastResult,
      doneAtMs: doneAt,
      nowMs,
      expanded,
      composerOpen,
      dismissedApprovalId: dismissedId,
    };
    return resolveNotchState(input, prevVisualRef.current);
  }, [runs, pending, dismissedId, lastResult, doneAt, nowMs, expanded, composerOpen]);

  // Pulse once on entering needs-you + notify Tauri size on every visual change.
  useEffect(() => {
    const prev = prevVisualRef.current;
    const nextArea = resolved.size.w * resolved.size.h;
    const growFirst = nextArea >= prevAreaRef.current;
    prevAreaRef.current = nextArea;
    if (shouldPulseOnNeedsYou(prev, resolved.visual)) {
      setPulse(true);
      // Single 500ms pulse, no infinite loop (CSS animation runs once).
      const clear = window.setTimeout(() => setPulse(false), 650);
      prevVisualRef.current = resolved.visual;
      void notifyNotchSize(resolved.visual, resolved.size.w, resolved.size.h, growFirst);
      return () => window.clearTimeout(clear);
    }
    prevVisualRef.current = resolved.visual;
    void notifyNotchSize(resolved.visual, resolved.size.w, resolved.size.h, growFirst);
  }, [resolved.visual, resolved.size.w, resolved.size.h]);

  // Done auto-collapse after ~6s (one-shot, not polling).
  useEffect(() => {
    if (resolved.visual !== 'done' || doneAt === null) return;
    if (doneTimerRef.current !== null) window.clearTimeout(doneTimerRef.current);
    const remaining = Math.max(0, DONE_AUTO_COLLAPSE_MS - (Date.now() - doneAt));
    doneTimerRef.current = window.setTimeout(() => {
      setLastResult(null);
      setDoneAt(null);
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
      } catch (err) {
        setError(err instanceof Error ? err.message : 'Approval failed.');
      } finally {
        setBusy(false);
      }
    },
    [pending],
  );

  const onApprovalKey = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        const primary = primaryActionFor(pending);
        if (primary === 'send' || primary === 'allow') void decide(true);
        else if (primary) void decide(true);
      } else if (e.key === 'Escape') {
        e.preventDefault();
        // Esc dismisses to pill — never denies.
        if (pending) setDismissedId(pending.id);
        setExpanded(false);
        setComposerOpen(false);
      }
    },
    [pending, decide],
  );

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

  const startHandoff = useCallback(async () => {
    const text = handoff.trim();
    if (!text || busy) return;
    const mention = handoffCw ? `@${handoffCw} ` : '';
    const prompt = `${mention}${handoffTemplate}: ${text}${attachments.length ? ` [${attachments.join(', ')}]` : ''}`;
    setBusy(true);
    setError(null);
    try {
      await startRun({ prompt, client: 'gui' });
      setHandoff('');
      setAttachments([]);
      setComposerOpen(false);
      void listRuns(8).then(setRuns).catch(() => undefined);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not start run.');
    } finally {
      setBusy(false);
    }
  }, [handoff, handoffCw, handoffTemplate, attachments, busy]);

  const onDropFiles = useCallback((e: React.DragEvent) => {
    e.preventDefault();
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
      setComposerOpen(true);
    }
  }, []);

  const activeRun = resolved.activeRun;
  const badge = concurrentBadgeCount(toNotchRuns(runs));
  const strictEmail = isStrictEmailApproval(pending);
  const actions = allowedNotchActions(pending);
  const doneActions = allowedDoneActions(lastResult);
  const netDot = privacyDotFor(
    status?.net_status.status ?? null,
    status?.net_status.status === 'clean' ? 0 : 1,
  );
  const nextRoutine = useMemo(() => {
    const enabled = routines.filter((r) => r.enabled !== false);
    return enabled[0] ?? routines[0] ?? null;
  }, [routines]);
  const recentDone = useMemo(() => runs.filter((r) => ['completed', 'partial', 'failed'].includes(r.status)).slice(0, 3), [runs]);
  const mentionSuggestions = useMemo(() => {
    const q = /@([A-Za-z0-9_-]*)$/.exec(handoff)?.[1]?.toLowerCase() ?? null;
    if (q === null) return [];
    return contacts.filter((c) => c.name.toLowerCase().includes(q) || c.email.toLowerCase().includes(q)).slice(0, 5);
  }, [handoff, contacts]);

  return (
    <div
      className={`notch notch--${resolved.visual}${pulse ? ' notch--pulse-once' : ''}`}
      data-testid="notch-window"
      data-visual={resolved.visual}
      role="region"
      aria-label={`Sovereign notch, ${resolved.visual}`}
      onDragOver={(e) => e.preventDefault()}
      onDrop={onDropFiles}
      onKeyDown={resolved.visual === 'needs-you' ? onApprovalKey : undefined}
    >
      {resolved.visual === 'idle' && (
        <button
          type="button"
          className="notch-pill"
          data-testid="notch-idle-pill"
          aria-label={pending ? 'Needs you, open notch' : 'Sovereign idle, open notch'}
          onClick={() => setExpanded(true)}
        >
          <span className="notch-mark" aria-hidden="true">◆</span>
          <span className={`notch-dot notch-dot--${netDot}`} title={netDot === 'green' ? 'on-device · 0 external · audited' : 'network attention'} aria-label={netDot} />
          <span className="notch-idle-label">Sovereign</span>
          {badge > 0 && <span className="notch-badge" aria-label={`${badge + 1} concurrent runs`}>+{badge}</span>}
          {runs.some((r) => r.status === 'waiting_approval') && <span className="notch-needs" aria-label="Needs you">1</span>}
        </button>
      )}

      {resolved.visual === 'working' && activeRun && (
        <button
          type="button"
          className="notch-working"
          data-testid="notch-working"
          aria-label={`Working: ${activeRun.stepLabel ?? activeRun.run_id}, activate to expand`}
          onClick={() => setExpanded(true)}
        >
          <CoworkerAvatar name={activeRun.coworkerName ?? 'Ring'} initials={(activeRun.coworkerName ?? 'R').slice(0, 2)} size={20} working />
          <span className="notch-step">{activeRun.stepLabel ?? 'Working…'}</span>
          {typeof activeRun.startedAtMs === 'number' && (
            <span className="notch-elapsed tabular" aria-label="Elapsed time">{formatElapsed(activeRun.startedAtMs, nowMs)}</span>
          )}
          {activeRun.doneSteps !== undefined && (
            <span className="notch-progress tabular">{loopProgressHint(activeRun.doneSteps, activeRun.plannedSteps)}</span>
          )}
          {badge > 0 && <span className="notch-badge">+{badge}</span>}
        </button>
      )}

      {resolved.visual === 'needs-you' && pending && (
        <div className="notch-needs-card" role="alertdialog" aria-label={`Approval required: ${pending.tool}`} data-testid="notch-approval-card" tabIndex={-1}>
          <div className="notch-approval-head">
            <strong>{strictEmail ? 'Send email — leaves this computer' : `Approve · ${pending.tool.replace(/_/g, ' ')}`}</strong>
            {badge > 0 && <span className="notch-badge">+{badge}</span>}
          </div>
          <div className="notch-approval-summary">{pending.summary}</div>
          <div className="notch-approval-actions">
            {actions.includes('allow') && (
              <button type="button" className="notch-btn notch-btn-primary" disabled={busy} onClick={() => void decide(true)} data-testid="notch-allow" aria-label="Allow (Enter)">
                Allow
              </button>
            )}
            {actions.includes('send') && (
              <button type="button" className="notch-btn notch-btn-primary" disabled={busy} onClick={() => void decide(true)} data-testid="notch-send" aria-label="Send (Enter)">
                Send
              </button>
            )}
            {actions.includes('deny') && !strictEmail && (
              <button type="button" className="notch-btn" disabled={busy} onClick={() => void decide(false)} data-testid="notch-deny" aria-label="Deny">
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
              <button type="button" className="notch-btn" disabled={busy} onClick={() => setExpanded(true)} data-testid="notch-edit" aria-label="Edit before sending">
                Edit
              </button>
            )}
            <button
              type="button"
              className="notch-btn notch-btn-quiet"
              onClick={() => {
                if (pendingRunId) window.open(`#/ring/${pendingRunId}`, '_self');
                else window.open('#/ring', '_self');
              }}
              data-testid="notch-open"
              aria-label="Open in main app"
            >
              Open
            </button>
          </div>
          <div className="notch-hint">Enter = primary · Esc = dismiss to pill (never denies)</div>
          {error && <div className="notch-error" role="alert">{error}</div>}
        </div>
      )}

      {resolved.visual === 'done' && lastResult && (
        <div className="notch-done" role="status" data-testid="notch-done">
          <span className="notch-done-text">{lastResult.text.slice(0, 120)}</span>
          <span className="notch-done-actions">
            {doneActions.includes('retry') ? (
              <button type="button" className="notch-btn notch-btn-primary" onClick={() => setExpanded(true)} data-testid="notch-retry">
                Retry
              </button>
            ) : (
              <>
                <button type="button" className="notch-btn" onClick={() => window.open('#/ring', '_self')} data-testid="notch-open-file">
                  Open file
                </button>
                <button
                  type="button"
                  className="notch-btn"
                  onClick={() => {
                    try {
                      void navigator.clipboard?.writeText(lastResult.text);
                    } catch {
                      // clipboard optional
                    }
                  }}
                  data-testid="notch-copy"
                >
                  Copy answer
                </button>
                <button type="button" className="notch-btn notch-btn-quiet" onClick={() => window.open('#/ring', '_self')} data-testid="notch-open-chat">
                  Open chat
                </button>
              </>
            )}
          </span>
        </div>
      )}

      {resolved.visual === 'composer' && (
        <div className="notch-composer" data-testid="notch-composer">
          <div className="notch-expanded-head">
            <strong>Quick handoff</strong>
            <div className="notch-handoff-row-compact">
              <select
                value={handoffCw}
                onChange={(e) => setHandoffCw(e.target.value)}
                aria-label="Pick coworker"
                data-testid="notch-coworker-select"
              >
                <option value="">Ring</option>
                {contacts.slice(0, 8).map((c) => (
                  <option key={c.id} value={c.name}>{c.name}</option>
                ))}
              </select>
              <select value={handoffTemplate} onChange={(e) => setHandoffTemplate(e.target.value as (typeof QUICK_TEMPLATES)[number])} aria-label="Pick task">
                {QUICK_TEMPLATES.map((t) => (
                  <option key={t} value={t}>{t}</option>
                ))}
              </select>
              <button
                type="button"
                className="notch-btn notch-btn-quiet"
                onClick={() => { setComposerOpen(false); setExpanded(false); }}
                aria-label="Close composer (Esc)"
              >
                Esc
              </button>
            </div>
          </div>
          <input
            id="notch-handoff-input"
            ref={handoffInputRef}
            className="notch-handoff-input"
            data-testid="notch-handoff-input"
            value={handoff}
            onChange={(e) => setHandoff(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                if (mentionSuggestions[0] && /@[A-Za-z0-9_-]*$/.test(handoff)) {
                  setHandoff((prev) => prev.replace(/@[A-Za-z0-9_-]*$/, `@${mentionSuggestions[0].name} `));
                  return;
                }
                void startHandoff();
              } else if (e.key === 'Escape') {
                setComposerOpen(false);
                setExpanded(false);
              }
            }}
            placeholder="@coworker summarize downloads… (Enter to start)"
            aria-label="Quick handoff composer"
          />
          {mentionSuggestions.length > 0 && (
            <div className="notch-mentions" role="listbox" aria-label="Coworker autocomplete">
              {mentionSuggestions.map((c) => (
                <button
                  key={c.id}
                  type="button"
                  role="option"
                  aria-selected={false}
                  className="notch-mention-opt"
                  onClick={() => setHandoff((prev) => prev.replace(/@[A-Za-z0-9_-]*$/, `@${c.name} `))}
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
                  <button type="button" aria-label={`Remove ${a}`} onClick={() => setAttachments((p) => p.filter((x) => x !== a))}>×</button>
                </span>
              ))}
            </div>
          )}
          {error && <div className="notch-error" role="alert">{error}</div>}
        </div>
      )}

      {resolved.visual === 'expanded' && (
        <div className="notch-expanded" data-testid="notch-expanded">
          <div className="notch-expanded-head">
            <strong>Active runs</strong>
            <button type="button" className="notch-btn notch-btn-quiet" onClick={() => { setExpanded(false); setComposerOpen(false); }} aria-label="Collapse notch (Esc)">
              Collapse
            </button>
          </div>
          {runs.filter((r) => r.status === 'running' || r.status === 'waiting_approval').length === 0 && (
            <div className="notch-muted">No active runs.</div>
          )}
          {runs
            .filter((r) => r.status === 'running' || r.status === 'waiting_approval')
            .slice(0, 4)
            .map((r) => (
              <div key={r.run_id} className="notch-run-row">
                <span className="notch-run-label">{r.prompt.slice(0, 64)}</span>
                <button type="button" className="notch-btn" disabled={busy} onClick={() => void stopRun(r.run_id)} aria-label={`Stop run ${r.run_id}`}>
                  Stop
                </button>
              </div>
            ))}
          <div className="notch-expanded-head"><strong>Next routine</strong></div>
          <div className="notch-muted" data-testid="notch-next-routine">
            {nextRoutine ? `${nextRoutine.title_sentence ?? nextRoutine.id} · ${nextRoutine.schedule ?? ''}` : 'No routines scheduled.'}
          </div>
          <div className="notch-muted tabular" data-testid="notch-model-vram">
            {status?.model_resident ?? 'Model idle'}
            {typeof status?.vram_used_mb === 'number' && typeof status?.vram_total_mb === 'number'
              ? ` · VRAM ${(status.vram_used_mb / 1024).toFixed(1)}/${(status.vram_total_mb / 1024).toFixed(1)} GB`
              : ''}
          </div>
          <div className="notch-expanded-head"><strong>Last results</strong></div>
          {recentDone.length === 0 && <div className="notch-muted">No recent results.</div>}
          {recentDone.map((r) => (
            <div key={r.run_id} className="notch-run-row notch-run-done">
              <span className="notch-run-label">{(r.summary ?? r.prompt).slice(0, 80)}</span>
              <span className="notch-muted">{r.status}</span>
            </div>
          ))}
          <div className="notch-handoff">
            <label className="notch-handoff-label" htmlFor="notch-handoff-input">Quick handoff</label>
            <div className="notch-handoff-row">
              <select
                value={handoffCw}
                onChange={(e) => setHandoffCw(e.target.value)}
                aria-label="Pick coworker"
                data-testid="notch-coworker-select"
              >
                <option value="">Ring</option>
                {contacts.slice(0, 8).map((c) => (
                  <option key={c.id} value={c.name}>{c.name}</option>
                ))}
              </select>
              <select value={handoffTemplate} onChange={(e) => setHandoffTemplate(e.target.value as (typeof QUICK_TEMPLATES)[number])} aria-label="Pick task">
                {QUICK_TEMPLATES.map((t) => (
                  <option key={t} value={t}>{t}</option>
                ))}
              </select>
            </div>
            <input
              id="notch-handoff-input"
              className="notch-handoff-input"
              data-testid="notch-handoff-input"
              value={handoff}
              onChange={(e) => setHandoff(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  if (mentionSuggestions[0] && /@[A-Za-z0-9_-]*$/.test(handoff)) {
                    setHandoff((prev) => prev.replace(/@[A-Za-z0-9_-]*$/, `@${mentionSuggestions[0].name} `));
                    return;
                  }
                  void startHandoff();
                } else if (e.key === 'Escape') {
                  setComposerOpen(false);
                  setExpanded(false);
                }
              }}
              placeholder="@coworker Summarize inbox… (Enter to start)"
              aria-label="Quick handoff composer"
            />
            {mentionSuggestions.length > 0 && (
              <div className="notch-mentions" role="listbox" aria-label="Coworker autocomplete">
                {mentionSuggestions.map((c) => (
                  <button
                    key={c.id}
                    type="button"
                    role="option"
                    aria-selected={false}
                    className="notch-mention-opt"
                    onClick={() => setHandoff((prev) => prev.replace(/@[A-Za-z0-9_-]*$/, `@${c.name} `))}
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
                    <button type="button" aria-label={`Remove ${a}`} onClick={() => setAttachments((p) => p.filter((x) => x !== a))}>×</button>
                  </span>
                ))}
              </div>
            )}
            <div className="notch-hint">Drag &amp; drop a file onto the notch to attach · Enter starts run via POST /api/ring/runs</div>
            {error && <div className="notch-error" role="alert">{error}</div>}
          </div>
        </div>
      )}

      {isTauriShell() ? null : (
        <div className="notch-dev-note" aria-hidden="true">browser preview — Tauri notch_set_state no-op</div>
      )}
    </div>
  );
};

export default NotchWindow;
