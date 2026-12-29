// DESIGN.md D5/D7 Routines View + Week Calendar + CONTRACTS.md 5.3 & A7 policies.
import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { ChevronDownIcon, ChevronRightIcon, PlusIcon, TrashIcon } from '../components/icons';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  Input,
  PageFrame,
  Row,
  SectionLabel,
  Select,
  Skeleton,
  Switch,
  Tabs,
  type Tone,
} from '../components/kit';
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
import './routines.css';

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

function statusBadgeInfo(r: RoutineRow): { label: string; tone: Tone; pulse?: boolean } {
  if (r.running_since || r.last_status === 'running') {
    return { label: 'running', tone: 'info', pulse: true };
  }
  if (!r.enabled) {
    return { label: 'paused', tone: 'muted' };
  }
  if (r.last_status === 'needs_attention') {
    return { label: 'needs attention', tone: 'warn' };
  }
  if (r.last_status === 'failed' || r.fail_count >= 3) {
    return { label: 'failed', tone: 'bad' };
  }
  if (r.last_status === 'done' || r.last_status === 'completed') {
    return { label: 'done', tone: 'ok' };
  }
  if (r.last_status === 'queued') {
    return { label: 'queued', tone: 'muted' };
  }
  return { label: 'never run', tone: 'muted' };
}

const WEEKDAY_RE =
  /^(monday|mondays|tuesday|tuesdays|wednesday|wednesdays|thursday|thursdays|friday|fridays|saturday|saturdays|sunday|sundays)$/;
const HH_MM_RE = /^([01]?\d|2[0-3]):([0-5]\d)$/;
const ISO_TS_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/i;

function validateRoutineSchedule(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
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

function calendarSlotBadge(
  r: RoutineRow,
  day: WeekDaySlot,
): { label: string; tone: Tone; pulse?: boolean } {
  if (r.running_since || r.last_status === 'running') {
    return { label: 'running', tone: 'info', pulse: true };
  }
  if (!r.enabled) {
    return { label: 'paused', tone: 'muted' };
  }
  if (day.isFuture) {
    return { label: 'scheduled', tone: 'muted' };
  }
  if (day.isToday && !r.last_status && !r.last_run_at && r.fail_count === 0) {
    return { label: 'scheduled', tone: 'muted' };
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

  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [runsById, setRunsById] = useState<Record<string, RoutineRunRow[]>>({});
  const [loadingRunsById, setLoadingRunsById] = useState<Record<string, boolean>>({});
  const [runsErrorById, setRunsErrorById] = useState<Record<string, string>>({});
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [routineQuery, setRoutineQuery] = useState('');
  const [routineCoworker, setRoutineCoworker] = useState<string>('all');
  const [busyId, setBusyId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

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

  const handlePatch = async (id: string, patch: Parameters<typeof patchRoutine>[1]) => {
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
    <PageFrame
      title="Routines"
      subtitle="Scheduled tasks that run on your device and leave a short update when done."
      wide={viewMode === 'calendar'}
      testId="routines-view"
      actions={
        <div className="rtn-actions">
          <Input
            type="search"
            className="rtn-search"
            placeholder="Search routines…"
            value={routineQuery}
            onChange={(e) => setRoutineQuery(e.target.value)}
            aria-label="Search routines"
            testId="routine-search-input"
          />
          <Select
            className="rtn-filter"
            value={routineCoworker}
            onChange={(e) => setRoutineCoworker(e.target.value)}
            aria-label="Filter routines by coworker"
            testId="routine-coworker-filter"
          >
            <option value="all">All coworkers</option>
            {roster.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </Select>
          <Button
            variant="primary"
            size="sm"
            icon={<PlusIcon size={14} />}
            onClick={() => {
              if (createOpen) {
                resetCreateForm();
                setCreateOpen(false);
              } else {
                setCreateOpen(true);
              }
            }}
            testId="routines-new-btn"
          >
            New routine
          </Button>
        </div>
      }
      tabs={
        <Tabs
          ariaLabel="Routines display mode"
          value={viewMode}
          onChange={setViewMode}
          items={[
            { id: 'list', label: 'List', testId: 'routines-tab-list' },
            { id: 'calendar', label: 'Week calendar', testId: 'routines-tab-calendar' },
          ]}
        />
      }
    >
      <div className="rtn-stack">
        {loading && <Skeleton variant="rows" rows={4} />}

        {errorMsg && !loading && routines.length === 0 && !createOpen ? (
          <ErrorState
            title="Could not load routines"
            message={errorMsg}
            onRetry={() => void loadAll()}
          />
        ) : errorMsg ? (
          <div className="rtn-alert" role="alert">
            <span>{errorMsg}</span>
            <Button variant="ghost" size="sm" onClick={() => setErrorMsg(null)}>
              Dismiss
            </Button>
          </div>
        ) : null}

        {createOpen && (
          <form onSubmit={(e) => void handleCreate(e)} data-testid="routines-create-form">
            <Card
              header={<span className="rtn-form-title">Schedule a routine</span>}
              footer={
                <div className="rtn-form-actions">
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => {
                      resetCreateForm();
                      setCreateOpen(false);
                    }}
                    testId="routine-cancel-btn"
                  >
                    Cancel
                  </Button>
                  <Button
                    type="submit"
                    variant="primary"
                    size="sm"
                    disabled={!titleDraft.trim() || Boolean(scheduleError) || creating}
                    loading={creating}
                    testId="routine-save-btn"
                  >
                    {creating ? 'Saving…' : 'Save routine'}
                  </Button>
                </div>
              }
            >
              <div className="rtn-form-grid">
                <label className="rtn-field">
                  <span className="rtn-field-label">coworker</span>
                  <Select
                    value={botId}
                    onChange={(e) => setBotId(e.target.value)}
                    aria-label="Routine coworker"
                  >
                    {roster.map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.name}
                      </option>
                    ))}
                  </Select>
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">task sentence *</span>
                  <Input
                    type="text"
                    required
                    placeholder="e.g. Check monthly budget notes"
                    value={titleDraft}
                    onChange={(e) => setTitleDraft(e.target.value)}
                    testId="routine-title-input"
                  />
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">schedule</span>
                  <Input
                    type="text"
                    mono
                    value={scheduleDraft}
                    onChange={(e) => setScheduleDraft(e.target.value)}
                    aria-label="Schedule"
                    error={Boolean(scheduleError)}
                    testId="routine-schedule-input"
                  />
                  {scheduleError ? (
                    <span
                      className="rtn-field-error"
                      role="alert"
                      data-testid="routine-schedule-error"
                    >
                      {scheduleError}
                    </span>
                  ) : (
                    <span className="rtn-field-hint">
                      weekdays 08:30 · daily 09:00 · Mondays 09:00 · every 15m
                    </span>
                  )}
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">mode</span>
                  <Select
                    value={modeDraft}
                    onChange={(e) => setModeDraft(e.target.value as 'tell' | 'act')}
                    aria-label="Mode"
                  >
                    <option value="tell">Tell (read & report)</option>
                    <option value="act">Act (prepare for approval)</option>
                  </Select>
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">task mode</span>
                  <Select
                    value={taskMode}
                    onChange={(e) =>
                      setTaskMode(e.target.value as 'freeform' | 'file_organize' | 'digest')
                    }
                    aria-label="Task mode"
                    testId="routine-task-mode-select"
                  >
                    <option value="freeform">Freeform prompt</option>
                    <option value="file_organize">File organizer</option>
                    <option value="digest">Digest</option>
                  </Select>
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">if missed while offline</span>
                  <Select
                    value={missedPolicy}
                    onChange={(e) => setMissedPolicy(e.target.value as 'skip' | 'run_once')}
                    aria-label="Missed policy"
                  >
                    <option value="skip">Skip missed slot</option>
                    <option value="run_once">Run once on wake</option>
                  </Select>
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">if already running</span>
                  <Select
                    value={overlapPolicy}
                    onChange={(e) => setOverlapPolicy(e.target.value as 'skip' | 'wait')}
                    aria-label="Overlap policy"
                  >
                    <option value="skip">Skip overlapping run</option>
                    <option value="wait">Wait for previous run</option>
                  </Select>
                </label>
                <label className="rtn-field">
                  <span className="rtn-field-label">where it posts</span>
                  <Select
                    value={runLocation}
                    onChange={(e) => setRunLocation(e.target.value as 'thread' | 'main')}
                    aria-label="Run location"
                  >
                    <option value="thread">Dedicated thread</option>
                    <option value="main">Main chat</option>
                  </Select>
                </label>
              </div>
            </Card>
          </form>
        )}

        {!loading && routines.length === 0 && !errorMsg && viewMode === 'list' && (
          <EmptyState
            testId="routines-placeholder"
            title="Set it once. Find it done."
            description="Coworkers keep their own schedule and leave a note each time."
            action={
              <div className="rtn-actions">
                <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
                  Create routine
                </Button>
                <Button variant="secondary" size="sm" onClick={onGoCoworkers}>
                  Ask a coworker
                </Button>
              </div>
            }
          />
        )}

        {!loading && routines.length === 0 && viewMode === 'calendar' && (
          <div className="rtn-banner" data-testid="routines-calendar-empty-banner">
            <div>
              <strong>No routines scheduled yet.</strong>{' '}
              <span className="rtn-banner-sub">Click + or any day slot below to schedule one.</span>
            </div>
            <div className="rtn-banner-actions">
              <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
                Create routine
              </Button>
              <Button variant="secondary" size="sm" onClick={onGoCoworkers}>
                Ask a coworker
              </Button>
            </div>
          </div>
        )}

        {!loading && routines.length > 0 && visibleRoutines.length === 0 && viewMode === 'list' && (
          <EmptyState
            testId="routines-no-match"
            title="No routines match your filters."
            description="Try a different search or coworker."
            action={
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setRoutineQuery('');
                  setRoutineCoworker('all');
                }}
              >
                Clear filters
              </Button>
            }
          />
        )}

        {!loading &&
          routines.length > 0 &&
          visibleRoutines.length === 0 &&
          viewMode === 'calendar' && (
            <div className="rtn-banner" data-testid="routines-no-match">
              <div>
                <strong>No routines match your filters.</strong>{' '}
                <span className="rtn-banner-sub">Try a different search or coworker.</span>
              </div>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setRoutineQuery('');
                  setRoutineCoworker('all');
                }}
              >
                Clear filters
              </Button>
            </div>
          )}

        {!loading && visibleRoutines.length > 0 && viewMode === 'list' && (
          <div className="rtn-list-wrap">
            <SectionLabel label="routines" count={visibleRoutines.length} />
            <section className="rtn-list" data-testid="routines-list">
              {visibleRoutines.map((r) => {
                const cw = coworkerById.get(r.bot_id) ?? roster[0];
                const badge = statusBadgeInfo(r);
                const isExpanded = expandedId === r.id;
                const runs = runsById[r.id] ?? [];
                return (
                  <article key={r.id} className="rtn-item" data-testid={`routine-card-${r.id}`}>
                    <Row
                      lead={
                        <CoworkerAvatar
                          coworkerId={cw.id}
                          name={cw.name}
                          initials={cw.avatar}
                          color={cw.avatarColor}
                          glyph={cw.avatarGlyph}
                          size={20}
                        />
                      }
                      title={r.title_sentence}
                      meta={
                        <span className="rtn-row-meta">
                          {cw.name} · {r.schedule}
                          {r.quiet_hours ? ` · quiet ${r.quiet_hours}` : ''}
                          {r.last_run_at ? ` · last ran ${formatRelativeTime(r.last_run_at)}` : ''}
                        </span>
                      }
                      trailing={
                        <span className="rtn-row-trailing">
                          <Badge tone={badge.tone} dot pulse={badge.pulse}>
                            {badge.label}
                          </Badge>
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={busyId === r.id}
                            onClick={() => void handleRunNow(r.id)}
                            testId={`routine-run-${r.id}`}
                          >
                            Run now
                          </Button>
                          <Switch
                            checked={r.enabled}
                            disabled={busyId === r.id}
                            onChange={(checked) => void handlePatch(r.id, { enabled: checked })}
                            label={
                              <>
                                <span className="rtn-sr-only">Toggle {r.title_sentence} </span>
                                {r.enabled ? 'On' : 'Off'}
                              </>
                            }
                          />
                        </span>
                      }
                    />

                    <div className="rtn-item-foot">
                      <Button
                        variant="ghost"
                        size="sm"
                        aria-expanded={isExpanded}
                        icon={
                          isExpanded ? (
                            <ChevronDownIcon size={13} />
                          ) : (
                            <ChevronRightIcon size={13} />
                          )
                        }
                        onClick={() => void toggleExpand(r.id)}
                        testId={`routine-expand-${r.id}`}
                      >
                        Policies & run history
                      </Button>
                      {confirmDeleteId === r.id ? (
                        <span
                          className="rtn-delete-confirm"
                          data-testid={`routine-del-confirm-${r.id}`}
                        >
                          <span>Delete?</span>
                          <Button
                            variant="danger"
                            size="sm"
                            disabled={busyId === r.id}
                            onClick={() => void handleDelete(r.id)}
                            testId={`routine-del-yes-${r.id}`}
                          >
                            Confirm
                          </Button>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => setConfirmDeleteId(null)}
                          >
                            Cancel
                          </Button>
                        </span>
                      ) : (
                        <Button
                          variant="ghost"
                          size="sm"
                          aria-label={`Delete ${r.title_sentence}`}
                          title="Delete routine"
                          disabled={busyId === r.id}
                          onClick={() => setConfirmDeleteId(r.id)}
                          testId={`routine-del-${r.id}`}
                          icon={<TrashIcon size={13} />}
                        >
                          Delete
                        </Button>
                      )}
                    </div>

                    {isExpanded && (
                      <div className="rtn-drawer">
                        <div className="rtn-form-grid">
                          <label className="rtn-field">
                            <span className="rtn-field-label">missed while offline</span>
                            <Select
                              value={r.missed_policy ?? 'skip'}
                              onChange={(e) =>
                                void handlePatch(r.id, { missed_policy: e.target.value })
                              }
                              aria-label="Missed policy"
                            >
                              <option value="skip">Skip missed slot</option>
                              <option value="run_once">Run once on wake</option>
                            </Select>
                          </label>
                          <label className="rtn-field">
                            <span className="rtn-field-label">if already running</span>
                            <Select
                              value={r.overlap_policy ?? 'skip'}
                              onChange={(e) =>
                                void handlePatch(r.id, { overlap_policy: e.target.value })
                              }
                              aria-label="Overlap policy"
                            >
                              <option value="skip">Skip overlapping run</option>
                              <option value="wait">Wait for previous run</option>
                            </Select>
                          </label>
                          <label className="rtn-field">
                            <span className="rtn-field-label">posts to</span>
                            <Select
                              value={r.run_location ?? 'thread'}
                              onChange={(e) =>
                                void handlePatch(r.id, { run_location: e.target.value })
                              }
                              aria-label="Run location"
                            >
                              <option value="thread">Dedicated thread</option>
                              <option value="main">Main chat</option>
                            </Select>
                          </label>
                        </div>

                        <SectionLabel label="recent runs" count={runs.length} />
                        {runsErrorById[r.id] ? (
                          <div
                            className="rtn-alert"
                            role="alert"
                            data-testid={`routine-runs-error-${r.id}`}
                          >
                            <span>Run history unavailable: {runsErrorById[r.id]}</span>
                            <Button
                              variant="secondary"
                              size="sm"
                              onClick={() => void loadRuns(r.id)}
                              testId={`routine-runs-retry-${r.id}`}
                            >
                              Retry
                            </Button>
                          </div>
                        ) : loadingRunsById[r.id] && runs.length === 0 ? (
                          <Skeleton variant="rows" rows={2} />
                        ) : runs.length === 0 ? (
                          <p className="rtn-muted-note">No runs recorded yet.</p>
                        ) : (
                          <div className="rtn-runs-list">
                            {runs.map((runRow) => {
                              const summaryText = (runRow.summary || '').trim();
                              const errorText = (runRow.error || '').trim();
                              return (
                                <div key={runRow.id} className="rtn-run-row">
                                  {summaryText ? (
                                    <div className="rtn-run-summary">
                                      <MarkdownText text={summaryText} />
                                    </div>
                                  ) : errorText ? (
                                    <div className="rtn-alert" role="status">
                                      {errorText}
                                    </div>
                                  ) : (
                                    <div className="rtn-run-summary">No summary recorded.</div>
                                  )}
                                  {summaryText && errorText && (
                                    <div className="rtn-alert" role="status">
                                      {errorText}
                                    </div>
                                  )}
                                  <div className="rtn-run-meta">
                                    {runRow.status} · {runRow.gate_outcome} ·{' '}
                                    {formatRelativeTime(runRow.triggered_at)}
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
          </div>
        )}

        {!loading && viewMode === 'calendar' && (
          <section className="rtn-week-cal" data-testid="routines-week-calendar">
            {getCurrentWeekSlots().map((day) => {
              const dayRoutines = visibleRoutines.filter((r) =>
                routineOccursOnDay(r.schedule, day.key),
              );
              return (
                <div
                  key={day.key}
                  className={`rtn-week-col${day.isToday ? ' rtn-week-col--today' : ''}`}
                  aria-current={day.isToday ? 'date' : undefined}
                  data-testid={`week-col-${day.key}`}
                >
                  <div className="rtn-week-col-head">
                    <span>{day.label}</span>
                    <Button
                      variant="ghost"
                      size="sm"
                      aria-label={`Add routine for ${day.label}`}
                      title={`Add routine for ${day.label}`}
                      onClick={() => openSlotCreator(day.defaultSchedule)}
                    >
                      +
                    </Button>
                  </div>
                  <div className="rtn-week-col-body">
                    {dayRoutines.length === 0 ? (
                      <button
                        type="button"
                        className="rtn-week-slot-empty"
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
                            className={`rtn-week-event${r.enabled ? '' : ' rtn-week-event--paused'}`}
                          >
                            <button
                              type="button"
                              className="rtn-week-event-main"
                              onClick={() => openRoutineFromCalendar(r.id)}
                            >
                              <div className="rtn-week-event-top">
                                <CoworkerAvatar
                                  coworkerId={cw.id}
                                  name={cw.name}
                                  initials={cw.avatar}
                                  color={cw.avatarColor}
                                  glyph={cw.avatarGlyph}
                                  size={20}
                                />
                                <Badge tone={badge.tone} dot pulse={badge.pulse}>
                                  {badge.label}
                                </Badge>
                              </div>
                              <div className="rtn-week-event-title">{r.title_sentence}</div>
                              <div className="rtn-week-event-time">{r.schedule}</div>
                            </button>
                            <div className="rtn-week-event-actions">
                              <Button
                                variant="secondary"
                                size="sm"
                                disabled={busyId === r.id}
                                onClick={() => void handleRunNow(r.id)}
                                testId={`routine-week-run-${r.id}`}
                              >
                                Run now
                              </Button>
                              <Switch
                                checked={r.enabled}
                                disabled={busyId === r.id}
                                onChange={(checked) => void handlePatch(r.id, { enabled: checked })}
                                testId={`routine-week-toggle-${r.id}`}
                                label={
                                  <>
                                    <span className="rtn-sr-only">
                                      Toggle {r.title_sentence}{' '}
                                    </span>
                                    {r.enabled ? 'On' : 'Off'}
                                  </>
                                }
                              />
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
    </PageFrame>
  );
};
