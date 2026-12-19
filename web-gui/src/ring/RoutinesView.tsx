// DESIGN.md D5/D7 Routines View + Week Calendar + CONTRACTS.md 5.3 & A7 policies.
import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { ChevronDownIcon, ChevronRightIcon, PlusIcon, TrashIcon } from '../components/icons';
import { MarkdownText } from '../components/MarkdownText';
import { CoworkerAvatar } from './CoworkerAvatar';
import { buildCoworkerRoster, formatRelativeTime, type CoworkerProfile } from './coworkerHelpers';
import {
  createRoutine,
  deleteRoutine,
  getDiscoveryStatus,
  getRingConfig,
  listRoutineRuns,
  listRoutines,
  patchRoutine,
  runRoutineNow,
} from './ringClient';
import type { DomainModel, RingAgentInfo, RoutineRow, RoutineRunRow } from './ringTypes';

const DAY_META = [
  { key: 'mon', short: 'Mon', defaultSchedule: 'mondays 09:00' },
  { key: 'tue', short: 'Tue', defaultSchedule: 'tuesdays 09:00' },
  { key: 'wed', short: 'Wed', defaultSchedule: 'wednesdays 09:00' },
  { key: 'thu', short: 'Thu', defaultSchedule: 'thursdays 09:00' },
  { key: 'fri', short: 'Fri', defaultSchedule: 'fridays 16:00' },
  { key: 'sat', short: 'Sat', defaultSchedule: 'saturdays 10:00' },
  { key: 'sun', short: 'Sun', defaultSchedule: 'sundays 10:00' },
] as const;

interface WeekDaySlot {
  key: string;
  label: string;
  defaultSchedule: string;
  isToday: boolean;
  isFuture: boolean;
}

function getCurrentWeekSlots(now = new Date()): WeekDaySlot[] {
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const offsetFromMon = (startOfToday.getDay() + 6) % 7;
  const monday = new Date(startOfToday);
  monday.setDate(startOfToday.getDate() - offsetFromMon);

  return DAY_META.map((meta, idx) => {
    const d = new Date(monday);
    d.setDate(monday.getDate() + idx);
    const isToday = d.getTime() === startOfToday.getTime();
    const isFuture = d.getTime() > startOfToday.getTime();
    return {
      key: meta.key,
      label: `${meta.short} ${d.getDate()}`,
      defaultSchedule: meta.defaultSchedule,
      isToday,
      isFuture,
    };
  });
}

function routineOccursOnDay(schedule: string, dayKey: string): boolean {
  const s = schedule.toLowerCase();
  if (s.includes('daily') || s.includes('every ')) return true;
  if (s.includes('weekday')) return ['mon', 'tue', 'wed', 'thu', 'fri'].includes(dayKey);
  if (dayKey === 'mon' && s.includes('monday')) return true;
  if (dayKey === 'tue' && s.includes('tuesday')) return true;
  if (dayKey === 'wed' && s.includes('wednesday')) return true;
  if (dayKey === 'thu' && s.includes('thursday')) return true;
  if (dayKey === 'fri' && s.includes('friday')) return true;
  if (dayKey === 'sat' && s.includes('saturday')) return true;
  if (dayKey === 'sun' && s.includes('sunday')) return true;
  return false;
}

function statusBadgeInfo(r: RoutineRow): { label: string; cls: string } {
  if (r.running_since || r.last_status === 'running') {
    return { label: 'running', cls: 'cw-status-accent' };
  }
  if (!r.enabled) {
    return { label: 'paused', cls: 'cw-status-muted' };
  }
  if (r.last_status === 'needs_attention') {
    return { label: 'needs attention', cls: 'cw-status-warn' };
  }
  if (r.last_status === 'failed' || r.fail_count >= 3) {
    return { label: 'failed', cls: 'cw-status-danger' };
  }
  if (r.last_status === 'done' || r.last_status === 'completed') {
    return { label: 'done', cls: 'cw-status-ok' };
  }
  if (r.last_status === 'queued') {
    return { label: 'queued', cls: 'cw-status-muted' };
  }
  return { label: 'never run', cls: 'cw-status-muted' };
}

const WEEKDAY_RE = /^(monday|mondays|tuesday|tuesdays|wednesday|wednesdays|thursday|thursdays|friday|fridays|saturday|saturdays|sunday|sundays)$/;
const HH_MM_RE = /^([01]?\d|2[0-3]):([0-5]\d)$/;
const ISO_TS_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/i;

function validateRoutineSchedule(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null; // falls back to default weekdays 09:00
  const lower = trimmed.toLowerCase();
  if (lower.startsWith('every ')) {
    const spec = lower.slice(6).trim();
    const match = /^(\d+)\s*([smh])$/.exec(spec);
    if (match && Number(match[1]) > 0) return null;
    return 'Use a positive interval such as every 15m, every 2h, or every 30s.';
  }
  if (lower.startsWith('daily ')) {
    if (HH_MM_RE.test(lower.slice(6).trim())) return null;
    return 'Daily schedules must use 24-hour HH:MM time (e.g. daily 09:00).';
  }
  if (lower.startsWith('weekdays ')) {
    if (HH_MM_RE.test(lower.slice(9).trim())) return null;
    return 'Weekday schedules must use 24-hour HH:MM time (e.g. weekdays 08:30).';
  }
  const spaceIdx = lower.search(/\s/);
  if (spaceIdx > 0) {
    const head = lower.slice(0, spaceIdx);
    const rest = lower.slice(spaceIdx).trim();
    if (WEEKDAY_RE.test(head)) {
      if (HH_MM_RE.test(rest)) return null;
      return `Weekly schedules must use 24-hour HH:MM time (e.g. ${head} 09:00).`;
    }
  }
  const tsCandidate = /^at\s+/i.test(trimmed) ? trimmed.replace(/^at\s+/i, '').trim() : trimmed;
  if (ISO_TS_RE.test(tsCandidate) && Number.isFinite(Date.parse(tsCandidate))) {
    return null;
  }
  return 'Use weekdays 08:30, daily 09:00, Mondays 09:00, every 15m, or an ISO UTC timestamp (2026-12-20T09:00:00Z).';
}

function friendlyRoutineError(err: unknown, fallback: string): string {
  const raw = err instanceof Error ? err.message : fallback;
  const cleaned = raw.replace(/^HTTP \d+:\s*/i, '').replace(/^invalid_input:\s*/i, '').trim();
  if (/unsupported routine schedule|invalid interval/i.test(cleaned)) {
    return 'Enter a valid schedule such as weekdays 08:30, daily 09:00, Mondays 09:00, or every 15m.';
  }
  return cleaned || fallback;
}

function calendarSlotBadge(r: RoutineRow, day: WeekDaySlot): { label: string; cls: string } {
  if (r.running_since || r.last_status === 'running') {
    return { label: 'running', cls: 'cw-status-accent' };
  }
  if (!r.enabled) {
    return { label: 'paused', cls: 'cw-status-muted' };
  }
  if (day.isFuture) {
    return { label: 'scheduled', cls: 'cw-status-muted' };
  }
  if (day.isToday && !r.last_status && !r.last_run_at && r.fail_count === 0) {
    return { label: 'scheduled', cls: 'cw-status-muted' };
  }
  return statusBadgeInfo(r);
}

export interface RoutinesViewProps {
  onGoCoworkers: () => void;
}

export const RoutinesView: React.FC<RoutinesViewProps> = ({ onGoCoworkers }) => {
  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [viewMode, setViewMode] = useState<'list' | 'calendar'>('list');
  const [loading, setLoading] = useState(true);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  // Expanded routine (A7 policies + run history)
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [runsById, setRunsById] = useState<Record<string, RoutineRunRow[]>>({});
  const [loadingRunsById, setLoadingRunsById] = useState<Record<string, boolean>>({});
  const [runsErrorById, setRunsErrorById] = useState<Record<string, string>>({});
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [routineQuery, setRoutineQuery] = useState('');
  const [routineCoworker, setRoutineCoworker] = useState<string>('all');
  const [busyId, setBusyId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

  // Create form (from button or clicking calendar slot)
  const [createOpen, setCreateOpen] = useState(false);
  const [titleDraft, setTitleDraft] = useState('');
  const [botId, setBotId] = useState('analyst');
  const [scheduleDraft, setScheduleDraft] = useState('weekdays 08:30');
  const [modeDraft, setModeDraft] = useState<'tell' | 'act'>('tell');
  const [missedPolicy, setMissedPolicy] = useState<'skip' | 'run_once'>('skip');
  const [overlapPolicy, setOverlapPolicy] = useState<'skip' | 'wait'>('skip');
  const [runLocation, setRunLocation] = useState<'thread' | 'main'>('thread');
  const [taskMode, setTaskMode] = useState<'freeform' | 'file_organize' | 'digest'>('freeform');

  const scheduleError = useMemo(() => validateRoutineSchedule(scheduleDraft), [scheduleDraft]);

  const resetCreateForm = useCallback(() => {
    setTitleDraft('');
    setBotId('analyst');
    setScheduleDraft('weekdays 08:30');
    setModeDraft('tell');
    setMissedPolicy('skip');
    setOverlapPolicy('skip');
    setRunLocation('thread');
    setTaskMode('freeform');
    setErrorMsg(null);
  }, []);

  const roster = useMemo(() => buildCoworkerRoster(agents, domain), [agents, domain]);
  const coworkerById = useMemo(() => {
    const m = new Map<string, CoworkerProfile>();
    for (const c of roster) m.set(c.id, c);
    return m;
  }, [roster]);

  const visibleRoutines = useMemo(() => {
    const q = routineQuery.trim().toLowerCase();
    return routines.filter((r) => {
      if (routineCoworker !== 'all' && r.bot_id !== routineCoworker) return false;
      if (q && !`${r.title_sentence} ${r.schedule}`.toLowerCase().includes(q)) return false;
      return true;
    });
  }, [routines, routineQuery, routineCoworker]);

  const loadAll = useCallback(async () => {
    setErrorMsg(null);
    try {
      const [cfgRes, domRes, rtnRes] = await Promise.all([
        getRingConfig().catch(() => null),
        getDiscoveryStatus().catch(() => null),
        listRoutines(),
      ]);
      setAgents(cfgRes?.agents ?? []);
      setDomain(domRes?.domain ?? null);
      setRoutines(rtnRes);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Unable to load routines.');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const loadRuns = useCallback(async (id: string) => {
    setLoadingRunsById((prev) => ({ ...prev, [id]: true }));
    try {
      const runs = await listRoutineRuns(id, 15);
      setRunsById((prev) => ({ ...prev, [id]: runs }));
      setRunsErrorById((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
    } catch (err) {
      setRunsErrorById((prev) => ({
        ...prev,
        [id]: err instanceof Error ? err.message : 'Could not load run history.',
      }));
    } finally {
      setLoadingRunsById((prev) => ({ ...prev, [id]: false }));
    }
  }, []);

  const toggleExpand = async (id: string) => {
    if (expandedId === id) {
      setExpandedId(null);
      return;
    }
    setExpandedId(id);
    await loadRuns(id);
  };

  const openRoutineFromCalendar = (id: string) => {
    setViewMode('list');
    setExpandedId(id);
    void loadRuns(id);
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    const title = titleDraft.trim();
    if (!title || scheduleError || creating) return;
    setCreating(true);
    setErrorMsg(null);
    try {
      const created = await createRoutine({
        bot_id: botId,
        title_sentence: title,
        trigger_kind: 'schedule',
        schedule: scheduleDraft.trim() || 'weekdays 09:00',
        recipe_id: taskMode,
        mode: modeDraft,
        missed_policy: missedPolicy,
        overlap_policy: overlapPolicy,
        run_location: runLocation,
      });
      setRoutines((prev) => [created, ...prev]);
      resetCreateForm();
      setCreateOpen(false);
    } catch (err) {
      setErrorMsg(friendlyRoutineError(err, 'Could not create routine.'));
    } finally {
      setCreating(false);
    }
  };

  const handlePatch = async (
    id: string,
    patch: Parameters<typeof patchRoutine>[1],
  ) => {
    setBusyId(id);
    setErrorMsg(null);
    try {
      const updated = await patchRoutine(id, patch);
      setRoutines((prev) => prev.map((r) => (r.id === id ? updated : r)));
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Could not update routine.');
    } finally {
      setBusyId(null);
    }
  };

  const handleRunNow = async (id: string) => {
    setBusyId(id);
    setErrorMsg(null);
    try {
      const runRow = await runRoutineNow(id);
      setRunsById((prev) => {
        const existing = prev[id] ?? [];
        const deduped = existing.filter((row) => row.id !== runRow.id);
        return {
          ...prev,
          [id]: [runRow, ...deduped],
        };
      });
      await Promise.all([loadAll(), loadRuns(id)]);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Routine run failed.');
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = async (id: string) => {
    setBusyId(id);
    setErrorMsg(null);
    try {
      await deleteRoutine(id);
      setConfirmDeleteId(null);
      setRoutines((prev) => prev.filter((r) => r.id !== id));
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Could not delete routine.');
    } finally {
      setBusyId(null);
    }
  };

  const openSlotCreator = (defaultSchedule: string) => {
    setErrorMsg(null);
    setScheduleDraft(defaultSchedule);
    setCreateOpen(true);
  };

  return (
    <div className="cw-page-scroll" data-testid="routines-view">
      <div className="cw-page-inner cw-page-wide">
        <header className="cw-mem-head">
          <div>
            <h1 className="cw-inbox-hero-title">Routines</h1>
            <p className="cw-inbox-hero-sub">
              Scheduled tasks that run on your device and leave a short update when done.
            </p>
          </div>
          <div className="cw-mem-head-actions">
            <input
              type="search"
              placeholder="Search routines…"
              value={routineQuery}
              onChange={(e) => setRoutineQuery(e.target.value)}
              aria-label="Search routines"
              data-testid="routine-search-input"
            />
            <select
              value={routineCoworker}
              onChange={(e) => setRoutineCoworker(e.target.value)}
              aria-label="Filter routines by coworker"
              data-testid="routine-coworker-filter"
            >
              <option value="all">All coworkers</option>
              {roster.map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>
            <div className="cw-segmented" role="tablist" aria-label="Routines display mode">
              <button
                type="button"
                role="tab"
                aria-selected={viewMode === 'list'}
                className={`cw-seg-btn ${viewMode === 'list' ? 'active' : ''}`}
                onClick={() => setViewMode('list')}
                data-testid="routines-tab-list"
              >
                List
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={viewMode === 'calendar'}
                className={`cw-seg-btn ${viewMode === 'calendar' ? 'active' : ''}`}
                onClick={() => setViewMode('calendar')}
                data-testid="routines-tab-calendar"
              >
                Week calendar
              </button>
            </div>
            <button
              type="button"
              className="cw-btn cw-btn-primary"
              onClick={() => {
                if (createOpen) {
                  resetCreateForm();
                  setCreateOpen(false);
                } else {
                  setCreateOpen(true);
                }
              }}
              data-testid="routines-new-btn"
            >
              <PlusIcon size={14} /> New routine
            </button>
          </div>
        </header>

        {errorMsg && (
          <div className="cw-inline-alert" role="alert">
            {errorMsg}
          </div>
        )}

        {/* Create routine form (A7 policies included) */}
        {createOpen && (
          <form className="cw-ctx-card cw-routine-create" onSubmit={(e) => void handleCreate(e)} data-testid="routines-create-form">
            <div className="cw-ctx-title">Schedule a routine</div>
            <div className="cw-onboard-grid">
              <label className="cw-form-field">
                <span className="cw-form-label">Coworker</span>
                <select value={botId} onChange={(e) => setBotId(e.target.value)} aria-label="Routine coworker">
                  {roster.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.name}
                    </option>
                  ))}
                </select>
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">Task sentence *</span>
                <input
                  type="text"
                  required
                  placeholder="e.g. Check monthly budget notes"
                  value={titleDraft}
                  onChange={(e) => setTitleDraft(e.target.value)}
                  data-testid="routine-title-input"
                />
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">Schedule</span>
                <input
                  type="text"
                  value={scheduleDraft}
                  onChange={(e) => setScheduleDraft(e.target.value)}
                  aria-label="Schedule"
                  aria-invalid={Boolean(scheduleError)}
                  data-testid="routine-schedule-input"
                />
                {scheduleError ? (
                  <span className="cw-form-error" role="alert" data-testid="routine-schedule-error">
                    {scheduleError}
                  </span>
                ) : (
                  <span className="cw-form-hint">
                    weekdays 08:30 · daily 09:00 · Mondays 09:00 · every 15m
                  </span>
                )}
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">Mode</span>
                <select value={modeDraft} onChange={(e) => setModeDraft(e.target.value as 'tell' | 'act')} aria-label="Mode">
                  <option value="tell">Tell (read & report)</option>
                  <option value="act">Act (prepare for approval)</option>
                </select>
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">Task mode</span>
                <select
                  value={taskMode}
                  onChange={(e) => setTaskMode(e.target.value as 'freeform' | 'file_organize' | 'digest')}
                  aria-label="Task mode"
                  data-testid="routine-task-mode-select"
                >
                  <option value="freeform">Freeform prompt</option>
                  <option value="file_organize">File organizer</option>
                  <option value="digest">Digest</option>
                </select>
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">If missed while offline</span>
                <select value={missedPolicy} onChange={(e) => setMissedPolicy(e.target.value as 'skip' | 'run_once')} aria-label="Missed policy">
                  <option value="skip">Skip missed slot</option>
                  <option value="run_once">Run once on wake</option>
                </select>
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">If already running</span>
                <select value={overlapPolicy} onChange={(e) => setOverlapPolicy(e.target.value as 'skip' | 'wait')} aria-label="Overlap policy">
                  <option value="skip">Skip overlapping run</option>
                  <option value="wait">Wait for previous run</option>
                </select>
              </label>
              <label className="cw-form-field">
                <span className="cw-form-label">Where it posts</span>
                <select value={runLocation} onChange={(e) => setRunLocation(e.target.value as 'thread' | 'main')} aria-label="Run location">
                  <option value="thread">Dedicated thread</option>
                  <option value="main">Main chat</option>
                </select>
              </label>
            </div>
            <div className="cw-create-submit-row">
              <button
                type="button"
                className="cw-btn"
                onClick={() => {
                  resetCreateForm();
                  setCreateOpen(false);
                }}
                data-testid="routine-cancel-btn"
              >
                Cancel
              </button>
              <button
                type="submit"
                className="cw-btn cw-btn-primary"
                disabled={!titleDraft.trim() || Boolean(scheduleError) || creating}
                data-testid="routine-save-btn"
              >
                {creating ? 'Saving…' : 'Save routine'}
              </button>
            </div>
          </form>
        )}

        {/* D7 Empty State */}
        {!loading && routines.length === 0 && viewMode === 'list' && (
          <div className="cw-d7-card" data-testid="routines-placeholder">
            <div className="cw-d7-ghost-cal" aria-hidden="true">
              {['Mon', 'Tue', 'Wed', 'Thu', 'Fri'].map((day, idx) => (
                <div key={day} className="cw-d7-cal-col">
                  <span className="cw-d7-cal-day">{day}</span>
                  {idx % 2 === 0 && <span className="cw-d7-cal-pill" />}
                </div>
              ))}
            </div>
            <h2 className="cw-d7-title">Set it once. Find it done.</h2>
            <p className="cw-d7-body">
              Coworkers keep their own schedule and leave a note each time.
            </p>
            <div className="cw-mem-row-actions">
              <button type="button" className="cw-btn cw-btn-primary" onClick={() => setCreateOpen(true)}>
                Create routine
              </button>
              <button type="button" className="cw-btn" onClick={onGoCoworkers}>
                Ask a coworker
              </button>
            </div>
          </div>
        )}

        {!loading && routines.length === 0 && viewMode === 'calendar' && (
          <div className="cw-inline-confirm" data-testid="routines-calendar-empty-banner">
            <div>
              <strong>No routines scheduled yet.</strong>{' '}
              <span className="cw-d7-body">
                Click + or any day slot below to schedule one.
              </span>
            </div>
            <div className="cw-mem-row-actions">
              <button type="button" className="cw-btn cw-btn-primary" onClick={() => setCreateOpen(true)}>
                Create routine
              </button>
              <button type="button" className="cw-btn" onClick={onGoCoworkers}>
                Ask a coworker
              </button>
            </div>
          </div>
        )}

        {!loading && routines.length > 0 && visibleRoutines.length === 0 && viewMode === 'list' && (
          <div className="cw-d7-card" data-testid="routines-no-match">
            <h2 className="cw-d7-title">No routines match your filters.</h2>
            <p className="cw-d7-body">Try a different search or coworker.</p>
            <button
              type="button"
              className="cw-btn"
              onClick={() => {
                setRoutineQuery('');
                setRoutineCoworker('all');
              }}
            >
              Clear filters
            </button>
          </div>
        )}

        {!loading && routines.length > 0 && visibleRoutines.length === 0 && viewMode === 'calendar' && (
          <div className="cw-inline-confirm" data-testid="routines-no-match">
            <div>
              <strong>No routines match your filters.</strong>{' '}
              <span className="cw-d7-body">Try a different search or coworker.</span>
            </div>
            <button
              type="button"
              className="cw-btn"
              onClick={() => {
                setRoutineQuery('');
                setRoutineCoworker('all');
              }}
            >
              Clear filters
            </button>
          </div>
        )}

        {/* List View */}
        {!loading && visibleRoutines.length > 0 && viewMode === 'list' && (
          <section className="cw-inbox-card-stack" data-testid="routines-list">
            {visibleRoutines.map((r) => {
              const cw = coworkerById.get(r.bot_id) ?? roster[0];
              const badge = statusBadgeInfo(r);
              const isExpanded = expandedId === r.id;
              const runs = runsById[r.id] ?? [];
              return (
                <article key={r.id} className="cw-inbox-card" data-testid={`routine-card-${r.id}`}>
                  <div className="cw-inbox-card-top">
                    <div className="cw-inbox-card-who">
                      <CoworkerAvatar
                        coworkerId={cw.id}
                        name={cw.name}
                        initials={cw.avatar}
                        color={cw.avatarColor}
                        glyph={cw.avatarGlyph}
                        size={20}
                      />
                      <span className="cw-inbox-bot-name">{cw.name}</span>
                      <span className={`cw-status-badge ${badge.cls}`}>{badge.label}</span>
                    </div>
                    <div className="cw-mem-row-actions">
                      <button
                        type="button"
                        className="cw-mini-btn"
                        disabled={busyId === r.id}
                        onClick={() => void handleRunNow(r.id)}
                        data-testid={`routine-run-${r.id}`}
                      >
                        Run now
                      </button>
                      <label className="cw-switch-label">
                        <input
                          type="checkbox"
                          checked={r.enabled}
                          disabled={busyId === r.id}
                          aria-label={`Toggle ${r.title_sentence}`}
                          onChange={(e) => void handlePatch(r.id, { enabled: e.target.checked })}
                        />
                        <span>{r.enabled ? 'On' : 'Off'}</span>
                      </label>
                    </div>
                  </div>

                  <div className="cw-routine-main">
                    <h3 className="cw-inbox-card-title">{r.title_sentence}</h3>
                    <p className="cw-inbox-card-summary">
                      {r.schedule}
                      {r.quiet_hours ? ` · quiet ${r.quiet_hours}` : ''}
                      {r.last_run_at ? ` · last ran ${formatRelativeTime(r.last_run_at)}` : ''}
                    </p>
                  </div>

                  <div className="cw-inbox-card-actions">
                    <button
                      type="button"
                      className="cw-link-inline"
                      aria-expanded={isExpanded}
                      onClick={() => void toggleExpand(r.id)}
                      data-testid={`routine-expand-${r.id}`}
                    >
                      {isExpanded ? <ChevronDownIcon size={13} /> : <ChevronRightIcon size={13} />}
                      <span>Policies & run history</span>
                    </button>
                    {confirmDeleteId === r.id ? (
                      <span className="cw-delete-confirm" data-testid={`routine-del-confirm-${r.id}`}>
                        <span>Delete?</span>
                        <button
                          type="button"
                          className="cw-mini-btn cw-mini-btn-danger"
                          disabled={busyId === r.id}
                          onClick={() => void handleDelete(r.id)}
                          data-testid={`routine-del-yes-${r.id}`}
                        >
                          Confirm
                        </button>
                        <button
                          type="button"
                          className="cw-mini-btn"
                          onClick={() => setConfirmDeleteId(null)}
                        >
                          Cancel
                        </button>
                      </span>
                    ) : (
                      <button
                        type="button"
                        className="cw-mini-btn"
                        aria-label={`Delete ${r.title_sentence}`}
                        title="Delete routine"
                        disabled={busyId === r.id}
                        onClick={() => setConfirmDeleteId(r.id)}
                        data-testid={`routine-del-${r.id}`}
                      >
                        <TrashIcon size={13} />
                      </button>
                    )}
                  </div>

                  {isExpanded && (
                    <div className="cw-routine-drawer">
                      <div className="cw-onboard-grid">
                        <label className="cw-form-field">
                          <span className="cw-form-label">Missed while offline</span>
                          <select
                            value={r.missed_policy ?? 'skip'}
                            onChange={(e) => void handlePatch(r.id, { missed_policy: e.target.value })}
                            aria-label="Missed policy"
                          >
                            <option value="skip">Skip missed slot</option>
                            <option value="run_once">Run once on wake</option>
                          </select>
                        </label>
                        <label className="cw-form-field">
                          <span className="cw-form-label">If already running</span>
                          <select
                            value={r.overlap_policy ?? 'skip'}
                            onChange={(e) => void handlePatch(r.id, { overlap_policy: e.target.value })}
                            aria-label="Overlap policy"
                          >
                            <option value="skip">Skip overlapping run</option>
                            <option value="wait">Wait for previous run</option>
                          </select>
                        </label>
                        <label className="cw-form-field">
                          <span className="cw-form-label">Posts to</span>
                          <select
                            value={r.run_location ?? 'thread'}
                            onChange={(e) => void handlePatch(r.id, { run_location: e.target.value })}
                            aria-label="Run location"
                          >
                            <option value="thread">Dedicated thread</option>
                            <option value="main">Main chat</option>
                          </select>
                        </label>
                      </div>

                      <div className="cw-section-label">RECENT RUNS · {runs.length}</div>
                      {runsErrorById[r.id] ? (
                        <div className="cw-inline-alert" role="alert" data-testid={`routine-runs-error-${r.id}`}>
                          <span>Run history unavailable: {runsErrorById[r.id]}</span>
                          <button
                            type="button"
                            className="cw-mini-btn"
                            onClick={() => void loadRuns(r.id)}
                            data-testid={`routine-runs-retry-${r.id}`}
                          >
                            Retry
                          </button>
                        </div>
                      ) : loadingRunsById[r.id] && runs.length === 0 ? (
                        <div className="cw-d7-body">Loading run history…</div>
                      ) : runs.length === 0 ? (
                        <div className="cw-d7-body">No runs recorded yet.</div>
                      ) : (
                        <div className="cw-mem-list">
                          {runs.map((runRow) => {
                            const summaryText = (runRow.summary || '').trim();
                            const errorText = (runRow.error || '').trim();
                            return (
                              <div key={runRow.id} className="cw-mem-row">
                                <div className="cw-mem-row-body">
                                  {summaryText ? (
                                    <div className="cw-mem-val">
                                      <MarkdownText text={summaryText} />
                                    </div>
                                  ) : errorText ? (
                                    <div className="cw-mem-val cw-inline-alert" role="status">
                                      {errorText}
                                    </div>
                                  ) : (
                                    <div className="cw-mem-val">No summary recorded.</div>
                                  )}
                                  {summaryText && errorText && (
                                    <div className="cw-inline-alert" role="status">
                                      {errorText}
                                    </div>
                                  )}
                                  <div className="cw-mem-quote">
                                    {runRow.status} · {runRow.gate_outcome} · {formatRelativeTime(runRow.triggered_at)}
                                  </div>
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  )}
                </article>
              );
            })}
          </section>
        )}

        {/* Week Calendar View (D5 + V2 dates, today highlight, future scheduled) */}
        {!loading && viewMode === 'calendar' && (
          <section className="cw-week-cal" data-testid="routines-week-calendar">
            {getCurrentWeekSlots().map((day) => {
              const dayRoutines = visibleRoutines.filter((r) => routineOccursOnDay(r.schedule, day.key));
              return (
                <div
                  key={day.key}
                  className={`cw-week-col ${day.isToday ? 'today' : ''}`}
                  aria-current={day.isToday ? 'date' : undefined}
                  data-testid={`week-col-${day.key}`}
                >
                  <div className="cw-week-col-head">
                    <span>{day.label}</span>
                    <button
                      type="button"
                      className="cw-mini-btn"
                      aria-label={`Add routine for ${day.label}`}
                      title={`Add routine for ${day.label}`}
                      onClick={() => openSlotCreator(day.defaultSchedule)}
                    >
                      +
                    </button>
                  </div>
                  <div className="cw-week-col-body">
                    {dayRoutines.length === 0 ? (
                      <button
                        type="button"
                        className="cw-week-slot-empty"
                        onClick={() => openSlotCreator(day.defaultSchedule)}
                      >
                        Click to schedule
                      </button>
                    ) : (
                      dayRoutines.map((r) => {
                        const cw = coworkerById.get(r.bot_id) ?? roster[0];
                        const badge = calendarSlotBadge(r, day);
                        return (
                          <div
                            key={`${day.key}-${r.id}`}
                            className={`cw-week-event ${r.enabled ? '' : 'paused'}`}
                          >
                            <button
                              type="button"
                              className="cw-week-event-main"
                              onClick={() => openRoutineFromCalendar(r.id)}
                            >
                              <div className="cw-week-event-top">
                                <CoworkerAvatar
                                  coworkerId={cw.id}
                                  name={cw.name}
                                  initials={cw.avatar}
                                  color={cw.avatarColor}
                                  glyph={cw.avatarGlyph}
                                  size={20}
                                />
                                <span className={`cw-status-badge ${badge.cls}`}>{badge.label}</span>
                              </div>
                              <div className="cw-week-event-title">{r.title_sentence}</div>
                              <div className="cw-week-event-time">{r.schedule}</div>
                            </button>
                            <div className="cw-week-event-actions">
                              <button
                                type="button"
                                className="cw-mini-btn"
                                disabled={busyId === r.id}
                                onClick={() => void handleRunNow(r.id)}
                                data-testid={`routine-week-run-${r.id}`}
                              >
                                Run now
                              </button>
                              <label className="cw-switch-label">
                                <input
                                  type="checkbox"
                                  checked={r.enabled}
                                  disabled={busyId === r.id}
                                  aria-label={`Toggle ${r.title_sentence}`}
                                  onChange={(e) => void handlePatch(r.id, { enabled: e.target.checked })}
                                  data-testid={`routine-week-toggle-${r.id}`}
                                />
                                <span>{r.enabled ? 'On' : 'Off'}</span>
                              </label>
                            </div>
                          </div>
                        );
                      })
                    )}
                  </div>
                </div>
              );
            })}
          </section>
        )}
      </div>
    </div>
  );
};
