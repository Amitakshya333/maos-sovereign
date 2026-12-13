// DESIGN.md D5 Memory View & History Drawer + CONTRACTS.md 5.4 & A6.
// Two groups ("Always used" and "Used when relevant") plus "About me" profile and History/Undo.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ClockIcon, MoreDotsIcon, PlusIcon, TrashIcon } from '../components/icons';
import { CoworkerAvatar } from './CoworkerAvatar';
import { buildCoworkerRoster, formatRelativeTime } from './coworkerHelpers';
import {
  addMemoryV2,
  clearMemoryV2,
  deleteMemoryV2,
  getDiscoveryStatus,
  getMemoryJournal,
  getMemoryV2,
  getRingConfig,
  patchMemoryV2,
  RingApiError,
  undoMemoryJournal,
} from './ringClient';
import type {
  DomainModel,
  MemoryGetResponse,
  MemoryInclusion,
  MemoryJournalEntry,
  MemoryV2Item,
  ProfileEntry,
  RingAgentInfo,
} from './ringTypes';

export interface MemoryViewProps {
  initialScope?: string; // 'about_me' or a bot_id
  onBack?: () => void;
}

// C-15: never surface a raw "Failed to fetch" — say it plainly, pair with Retry.
function friendlyLoadError(
  err: unknown,
  actionLabel = 'Memories could not be loaded.',
): string {
  const msg = err instanceof Error ? err.message : '';
  if (/failed to fetch|networkerror|load failed/i.test(msg)) {
    return `${actionLabel} Check your connection, then try again.`;
  }
  return msg || actionLabel;
}

function parseJsonObject(raw?: string | null): Record<string, unknown> | null {
  if (!raw) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

export function formatJournalSummary(entry: MemoryJournalEntry): string {
  if (entry.summary && entry.summary.trim()) return entry.summary;
  const afterObj = parseJsonObject(entry.after_json);
  const beforeObj = parseJsonObject(entry.before_json);
  const value =
    (typeof afterObj?.value === 'string' && afterObj.value) ||
    (typeof beforeObj?.value === 'string' && beforeObj.value) ||
    '';
  const key =
    entry.item_key ||
    (typeof afterObj?.key === 'string' && afterObj.key) ||
    (typeof beforeObj?.key === 'string' && beforeObj.key) ||
    'memory';
  const verb =
    entry.op === 'add'
      ? 'Added'
      : entry.op === 'update'
        ? 'Updated'
        : entry.op === 'delete'
          ? 'Removed'
          : entry.op === 'undo'
            ? 'Reverted'
            : entry.op;
  return value ? `${verb} (${key}): ${value}` : `${verb} ${key}`;
}

export const MemoryView: React.FC<MemoryViewProps> = ({ initialScope, onBack }) => {
  const [agents, setAgents] = useState<RingAgentInfo[]>([]);
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [scope, setScope] = useState<string>(initialScope || 'analyst');
  const [memData, setMemData] = useState<MemoryGetResponse | null>(null);
  const [journal, setJournal] = useState<MemoryJournalEntry[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const [loading, setLoading] = useState(true);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  // Add form
  const [addingOpen, setAddingOpen] = useState(false);
  const [addValue, setAddValue] = useState('');
  const [addInclusion, setAddInclusion] = useState<MemoryInclusion>('always');
  const [addBusy, setAddBusy] = useState(false);

  // Inline edit & overflow menu
  const [editingId, setEditingId] = useState<string | number | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | number | null>(null);
  const [editValue, setEditValue] = useState('');
  const [moreOpen, setMoreOpen] = useState(false);
  const [clearConfirm, setClearConfirm] = useState(false);
  const moreRef = useRef<HTMLDivElement | null>(null);

  // One-line Undo toast & pending failed undo for Retry
  const [toast, setToast] = useState<{ text: string; journalId: string } | null>(null);
  const [pendingUndoId, setPendingUndoId] = useState<string | null>(null);

  const roster = useMemo(() => buildCoworkerRoster(agents, domain), [agents, domain]);
  const isAboutMe = scope === 'about_me';
  const activeCoworker = useMemo(
    () => roster.find((c) => c.id === scope) ?? roster[0],
    [roster, scope],
  );

  const loadMemory = useCallback(async (targetScope: string) => {
    setErrorMsg(null);
    try {
      const botId = targetScope === 'about_me' ? undefined : targetScope;
      const [memRes, journalRes] = await Promise.all([
        getMemoryV2(botId),
        getMemoryJournal(50),
      ]);
      setMemData(memRes);
      setJournal(journalRes);
    } catch (err) {
      setErrorMsg(friendlyLoadError(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void Promise.all([
      getRingConfig().then((c) => setAgents(c?.agents ?? [])).catch(() => {}),
      getDiscoveryStatus().then((d) => setDomain(d?.domain ?? null)).catch(() => {}),
    ]);
  }, []);

  useEffect(() => {
    setPendingUndoId(null);
    void loadMemory(scope);
  }, [scope, loadMemory]);

  useEffect(() => {
    if (!toast) return;
    const t = setTimeout(() => setToast(null), 8000);
    return () => clearTimeout(t);
  }, [toast]);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (moreRef.current && !moreRef.current.contains(e.target as Node)) {
        setMoreOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setHistoryOpen(false);
        setEditingId(null);
        setClearConfirm(false);
        setMoreOpen(false);
      }
    };
    document.addEventListener('mousedown', onDocClick);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocClick);
      window.removeEventListener('keydown', onKey);
    };
  }, []);

  const showUndoToast = (text: string, journalId: string) => {
    setToast({ text, journalId });
  };

  const handleUndo = async (journalId: string) => {
    setErrorMsg(null);
    try {
      await undoMemoryJournal(journalId);
      setPendingUndoId(null);
      setToast(null);
      await loadMemory(scope);
    } catch (err) {
      if (err instanceof RingApiError && err.status === 409) {
        setPendingUndoId(null);
        setErrorMsg(null);
        setToast({ text: 'Already undone', journalId: '' });
        await loadMemory(scope);
        return;
      }
      setPendingUndoId(journalId);
      setErrorMsg(friendlyLoadError(err, 'Could not undo change.'));
    }
  };

  const handleAdd = async (e: React.FormEvent) => {
    e.preventDefault();
    const val = addValue.trim();
    if (!val || addBusy) return;
    setAddBusy(true);
    setErrorMsg(null);
    try {
      const res = await addMemoryV2({
        target: isAboutMe ? 'about_me' : 'coworker',
        bot_id: isAboutMe ? undefined : activeCoworker.id,
        kind: isAboutMe ? 'preference' : 'fact',
        key: `note_${Date.now().toString(36)}`,
        value: val,
        ...(isAboutMe ? {} : { inclusion: addInclusion }),
      });
      setAddValue('');
      setAddingOpen(false);
      showUndoToast(`Remembered: ${val.slice(0, 48)}`, res.journal_id);
      await loadMemory(scope);
    } catch (err) {
      setErrorMsg(friendlyLoadError(err, 'Could not save memory.'));
    } finally {
      setAddBusy(false);
    }
  };

  const handleSaveEdit = async (id: string | number, aboutMeItem?: ProfileEntry) => {
    const val = editValue.trim();
    if (!val) return;
    setErrorMsg(null);
    try {
      // C-07: PATCH /api/memory/{id} only queries ring_memory, not user_profile.
      // For About me rows, POST /api/memory upserts by (user_id, category, key) in place.
      const res =
        isAboutMe && aboutMeItem
          ? await addMemoryV2({
              target: 'about_me',
              kind: aboutMeItem.category,
              key: aboutMeItem.key,
              value: val,
            })
          : await patchMemoryV2(id, {
              value: val,
              target: 'coworker',
              bot_id: activeCoworker.id,
            });
      setEditingId(null);
      showUndoToast('Updated memory', res.journal_id);
      await loadMemory(scope);
    } catch (err) {
      setErrorMsg(friendlyLoadError(err, 'Could not update memory.'));
    }
  };

  const handleToggleInclusion = async (item: MemoryV2Item) => {
    const nextMode: MemoryInclusion = item.inclusion === 'always' ? 'relevant' : 'always';
    setErrorMsg(null);
    try {
      const res = await patchMemoryV2(item.id, {
        inclusion: nextMode,
        target: 'coworker',
        bot_id: activeCoworker.id,
      });
      showUndoToast(
        nextMode === 'always' ? 'Moved to Always used' : 'Moved to Used when relevant',
        res.journal_id,
      );
      await loadMemory(scope);
    } catch (err) {
      setErrorMsg(friendlyLoadError(err, 'Could not switch mode.'));
    }
  };

  const handleDelete = async (id: string | number) => {
    setErrorMsg(null);
    try {
      const res = await deleteMemoryV2(
        id,
        isAboutMe ? 'about_me' : 'coworker',
        isAboutMe ? undefined : activeCoworker.id,
      );
      setConfirmDeleteId(null);
      showUndoToast('Removed memory', res.journal_id);
      await loadMemory(scope);
    } catch (err) {
      setErrorMsg(friendlyLoadError(err, 'Could not remove memory.'));
    }
  };

  const handleClearAll = async () => {
    if (!memData) return;
    setErrorMsg(null);
    try {
      const target = isAboutMe ? 'about_me' : 'coworker';
      const botId = isAboutMe ? undefined : activeCoworker.id;
      const ids = isAboutMe
        ? aboutMeItems.map((i) => i.id)
        : [...alwaysItems, ...relevantItems].map((i) => i.id);
      const res = await clearMemoryV2(target, botId, ids);
      setClearConfirm(false);
      setMoreOpen(false);
      if (res.journal_id) {
        const scopeName = isAboutMe ? 'About me' : activeCoworker.name;
        showUndoToast(`Cleared ${res.cleared} from ${scopeName}`, res.journal_id);
      }
      await loadMemory(scope);
    } catch (err) {
      setErrorMsg(friendlyLoadError(err, 'Could not clear memory.'));
    }
  };

  const alwaysItems = memData?.coworker_memory.always ?? [];
  const relevantItems = memData?.coworker_memory.relevant ?? [];
  const aboutMeItems = memData?.about_me ?? [];

  const searchNeedle = searchQuery.trim().toLowerCase();
  const matchesSearch = (value: string, extra = '') =>
    !searchNeedle ||
    value.toLowerCase().includes(searchNeedle) ||
    extra.toLowerCase().includes(searchNeedle);
  const filteredAboutMe = aboutMeItems.filter((i) => matchesSearch(i.value, `${i.category} ${i.key}`));
  const filteredAlways = alwaysItems.filter((i) => matchesSearch(i.value, i.quote ?? ''));
  const filteredRelevant = relevantItems.filter((i) => matchesSearch(i.value, i.quote ?? ''));
  const filteredCount = filteredAboutMe.length + filteredAlways.length + filteredRelevant.length;
  const stats = memData?.stats;

  const usedChars = isAboutMe ? (stats?.about_me_chars ?? 0) : (stats?.coworker_chars ?? 0);
  const capChars = isAboutMe ? (stats?.about_me_cap ?? 1400) : (stats?.coworker_cap ?? 2400);
  const pctUsed = capChars > 0 ? Math.min(100, Math.round((usedChars / capChars) * 100)) : 0;

  const itemCount = isAboutMe
    ? aboutMeItems.length
    : alwaysItems.length + relevantItems.length;

  const isEmpty = itemCount === 0;

  const renderDeleteControl = (id: string | number, label: string) =>
    confirmDeleteId === id ? (
      <span className="cw-delete-confirm" data-testid={`mem-del-confirm-${id}`}>
        <span>Delete?</span>
        <button
          type="button"
          className="cw-mini-btn cw-mini-btn-danger"
          onClick={() => void handleDelete(id)}
          data-testid={`mem-del-yes-${id}`}
        >
          Confirm
        </button>
        <button type="button" className="cw-mini-btn" onClick={() => setConfirmDeleteId(null)}>
          Cancel
        </button>
      </span>
    ) : (
      <button
        type="button"
        className="cw-mini-btn"
        aria-label={label}
        title={label}
        onClick={() => setConfirmDeleteId(id)}
        data-testid={`mem-del-${id}`}
      >
        <TrashIcon size={13} />
      </button>
    );

  const renderCoworkerRow = (item: MemoryV2Item) => {
    const isEditing = editingId === item.id;
    return (
      <div key={item.id} className="cw-mem-row" data-testid={`mem-row-${item.id}`}>
        {isEditing ? (
          <form
            className="cw-mem-edit-form"
            onSubmit={(e) => {
              e.preventDefault();
              void handleSaveEdit(item.id);
            }}
          >
            <input
              type="text"
              className="cw-inbox-field"
              autoFocus
              value={editValue}
              onChange={(e) => setEditValue(e.target.value)}
              aria-label="Edit memory"
            />
            <button type="submit" className="ring-btn ring-btn-primary">
              Save
            </button>
            <button type="button" className="ring-btn" onClick={() => setEditingId(null)}>
              Cancel
            </button>
          </form>
        ) : (
          <>
            <div className="cw-mem-row-body">
              <div className="cw-mem-val">{item.value}</div>
              {item.quote && <div className="cw-mem-quote">“{item.quote}”</div>}
            </div>
            <div className="cw-mem-row-actions">
              <button
                type="button"
                className="cw-mini-btn"
                onClick={() => void handleToggleInclusion(item)}
                title={
                  item.inclusion === 'always'
                    ? 'Switch to Used when relevant'
                    : 'Switch to Always used'
                }
                data-testid={`mem-toggle-${item.id}`}
              >
                {item.inclusion === 'always' ? 'Make relevant' : 'Make always'}
              </button>
              <button
                type="button"
                className="cw-mini-btn"
                onClick={() => {
                  setEditingId(item.id);
                  setEditValue(item.value);
                }}
                data-testid={`mem-edit-${item.id}`}
              >
                Edit
              </button>
              {renderDeleteControl(item.id, 'Remove memory')}
            </div>
          </>
        )}
      </div>
    );
  };

  const renderAboutMeRow = (item: ProfileEntry) => {
    const isEditing = editingId === item.id;
    return (
      <div key={item.id} className="cw-mem-row" data-testid={`aboutme-row-${item.id}`}>
        {isEditing ? (
          <form
            className="cw-mem-edit-form"
            onSubmit={(e) => {
              e.preventDefault();
              void handleSaveEdit(item.id, item);
            }}
          >
            <input
              type="text"
              className="cw-inbox-field"
              autoFocus
              value={editValue}
              onChange={(e) => setEditValue(e.target.value)}
              aria-label="Edit profile preference"
            />
            <button type="submit" className="ring-btn ring-btn-primary">
              Save
            </button>
            <button type="button" className="ring-btn" onClick={() => setEditingId(null)}>
              Cancel
            </button>
          </form>
        ) : (
          <>
            <div className="cw-mem-row-body">
              <div className="cw-mem-val">{item.value}</div>
              <div className="cw-mem-quote">
                {item.category} · {item.key}
              </div>
            </div>
            <div className="cw-mem-row-actions">
              <button
                type="button"
                className="cw-mini-btn"
                onClick={() => {
                  setEditingId(item.id);
                  setEditValue(item.value);
                }}
              >
                Edit
              </button>
              {renderDeleteControl(item.id, 'Remove preference')}
            </div>
          </>
        )}
      </div>
    );
  };

  return (
    <div className="cw-page-scroll" data-testid="memory-view">
      <div className="cw-page-inner">
        <header className="cw-mem-head">
          <div>
            {onBack && (
              <button type="button" className="cw-link-inline" onClick={onBack}>
                ← Back to Coworkers
              </button>
            )}
            <h1 className="cw-inbox-hero-title">What your coworkers know</h1>
            <p className="cw-inbox-hero-sub">
              Facts and preferences saved automatically, editable at any time.
            </p>
          </div>
          <div className="cw-mem-head-actions">
            <button
              type="button"
              className="cw-btn"
              onClick={() => setHistoryOpen(true)}
              data-testid="memory-history-btn"
            >
              <ClockIcon size={14} /> History
            </button>
            <button
              type="button"
              className="cw-btn cw-btn-primary"
              onClick={() => setAddingOpen((v) => !v)}
              data-testid="memory-add-btn"
            >
              <PlusIcon size={14} /> Add memory
            </button>
            <div className="cw-more-anchor" ref={moreRef}>
              <button
                type="button"
                className="cw-btn cw-icon-action-btn"
                aria-label="More memory actions"
                title="More actions"
                aria-expanded={moreOpen}
                aria-haspopup="menu"
                onClick={() => setMoreOpen((v) => !v)}
                data-testid="memory-more-btn"
              >
                <MoreDotsIcon size={16} />
              </button>
              {moreOpen && (
                <div className="cw-more-menu" role="menu" aria-label="Memory actions">
                  <button
                    type="button"
                    role="menuitem"
                    className="cw-danger-item"
                    disabled={isEmpty}
                    onClick={() => {
                      setMoreOpen(false);
                      setClearConfirm(true);
                    }}
                    data-testid="memory-clear-all-item"
                  >
                    <TrashIcon size={14} />
                    <span>Clear all memories…</span>
                  </button>
                </div>
              )}
            </div>
          </div>
        </header>

        {clearConfirm && (
          <div
            className="cw-inline-confirm cw-inline-confirm-danger"
            role="alertdialog"
            aria-label="Confirm clear memory"
            data-testid="memory-clear-confirm"
          >
            <span>
              Clear {itemCount}{' '}
              {isAboutMe
                ? `note${itemCount === 1 ? '' : 's'} from About me`
                : `memor${itemCount === 1 ? 'y' : 'ies'} from ${activeCoworker.name}`}
              ? You can undo this from History.
            </span>
            <div className="cw-mem-row-actions">
              <button
                type="button"
                className="cw-btn cw-btn-danger"
                onClick={() => void handleClearAll()}
                data-testid="memory-confirm-clear-btn"
              >
                Clear {itemCount} {isAboutMe ? (itemCount === 1 ? 'note' : 'notes') : itemCount === 1 ? 'memory' : 'memories'}
              </button>
              <button type="button" className="ring-btn" onClick={() => setClearConfirm(false)}>
                Cancel
              </button>
            </div>
          </div>
        )}

        {/* Scope switcher: About me + each coworker */}
        <div className="cw-inbox-tabs" role="tablist" aria-label="Memory scope">
          <button
            type="button"
            role="tab"
            aria-selected={isAboutMe}
            className={`cw-filter-pill ${isAboutMe ? 'active' : ''}`}
            onClick={() => setScope('about_me')}
            data-testid="memory-scope-about-me"
          >
            About me
          </button>
          {roster.map((cw) => (
            <button
              key={cw.id}
              type="button"
              role="tab"
              aria-selected={!isAboutMe && activeCoworker.id === cw.id}
              className={`cw-filter-pill cw-scope-pill ${!isAboutMe && activeCoworker.id === cw.id ? 'active' : ''}`}
              onClick={() => setScope(cw.id)}
              data-testid={`memory-scope-${cw.id}`}
            >
              <CoworkerAvatar
                name={cw.name}
                initials={cw.avatar}
                color={cw.avatarColor}
                glyph={cw.avatarGlyph}
                size={20}
              />
              <span>{cw.name}</span>
            </button>
          ))}
        </div>

        {/* C-08: instant client-side search across this scope's memories */}
        <div className="cw-mem-search-row">
          <input
            type="search"
            className="cw-inbox-field"
            placeholder="Search memory..."
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            aria-label="Search memory"
            data-testid="memory-search-input"
          />
        </div>

        {/* Budget bar */}
        <div className="cw-mem-budget" aria-label="Memory budget">
          <div className="cw-mem-budget-meta">
            <span>{isAboutMe ? 'About me profile' : `${activeCoworker.name} memory`}</span>
            <span className="tabular">
              {usedChars} / {capChars} characters
            </span>
          </div>
          <div className="cw-mem-budget-track">
            <div className="cw-mem-budget-fill" style={{ width: `${pctUsed}%` }} />
          </div>
        </div>

        {errorMsg && (
          <div className="cw-inline-alert" role="alert" data-testid="memory-error">
            <span>{errorMsg}</span>
            <button
              type="button"
              className="cw-mini-btn"
              onClick={() => {
                if (pendingUndoId) {
                  void handleUndo(pendingUndoId);
                } else {
                  setLoading(true);
                  void loadMemory(scope);
                }
              }}
              data-testid="memory-retry-btn"
            >
              Retry
            </button>
          </div>
        )}

        {/* Inline Add form */}
        {addingOpen && (
          <form className="cw-mem-add-form" onSubmit={(e) => void handleAdd(e)} data-testid="memory-add-form">
            <input
              type="text"
              className="cw-inbox-field"
              placeholder="Write something to remember…"
              value={addValue}
              onChange={(e) => setAddValue(e.target.value)}
              aria-label="New memory value"
              autoFocus
            />
            {!isAboutMe && (
              <select
                className="cw-inbox-select"
                value={addInclusion}
                onChange={(e) => setAddInclusion(e.target.value as MemoryInclusion)}
                aria-label="When used"
              >
                <option value="always">Always used</option>
                <option value="relevant">Used when relevant</option>
              </select>
            )}
            <button type="submit" className="ring-btn ring-btn-primary" disabled={addBusy || !addValue.trim()}>
              {addBusy ? 'Saving…' : 'Save'}
            </button>
            <button type="button" className="ring-btn" onClick={() => setAddingOpen(false)}>
              Cancel
            </button>
          </form>
        )}

        {!loading && isEmpty && !searchNeedle && (
          <div className="cw-d7-card" data-testid="memory-empty">
            <h3 className="cw-d7-title">Tell it once. It remembers.</h3>
            <p className="cw-d7-body">
              Preferences and working notes saved here carry into future conversations.
            </p>
            <button type="button" className="cw-btn cw-btn-primary" onClick={() => setAddingOpen(true)}>
              Add memory
            </button>
          </div>
        )}

        {!loading && searchNeedle && !isEmpty && filteredCount === 0 && (
          <div className="cw-d7-card" data-testid="memory-search-empty">
            <h3 className="cw-d7-title">No memories match your search.</h3>
            <p className="cw-d7-body">Try different words, or clear the search to see everything.</p>
            <button type="button" className="cw-btn" onClick={() => setSearchQuery('')}>
              Clear search
            </button>
          </div>
        )}

        {!loading && isAboutMe && filteredAboutMe.length > 0 && (
          <section className="cw-inbox-group" data-testid="memory-group-aboutme">
            <div className="cw-section-label">ABOUT ME · {filteredAboutMe.length}</div>
            <div className="cw-mem-list">{filteredAboutMe.map(renderAboutMeRow)}</div>
          </section>
        )}

        {!loading && !isAboutMe && filteredAlways.length > 0 && (
          <section className="cw-inbox-group" data-testid="memory-group-always">
            <div className="cw-section-label">ALWAYS USED · {filteredAlways.length}</div>
            <div className="cw-mem-list">{filteredAlways.map(renderCoworkerRow)}</div>
          </section>
        )}

        {!loading && !isAboutMe && filteredRelevant.length > 0 && (
          <section className="cw-inbox-group" data-testid="memory-group-relevant">
            <div className="cw-section-label">USED WHEN RELEVANT · {filteredRelevant.length}</div>
            <div className="cw-mem-list">{filteredRelevant.map(renderCoworkerRow)}</div>
          </section>
        )}

        {/* Non-blocking one-line toast with Undo (P7 / D5) */}
        {toast && (
          <div className="cw-toast" role="status" aria-live="polite" data-testid="memory-toast">
            <span>{toast.text}</span>
            {Boolean(toast.journalId) && (
              <button
                type="button"
                className="cw-toast-undo"
                onClick={() => void handleUndo(toast.journalId)}
                data-testid="memory-toast-undo"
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
              ×
            </button>
          </div>
        )}

        {/* History Drawer (GET /api/memory/journal + POST /api/memory/undo/{journal_id}) */}
        {historyOpen && (
          <div
            className="cw-drawer-backdrop"
            role="presentation"
            onClick={() => setHistoryOpen(false)}
          >
            <aside
              className="cw-drawer"
              role="dialog"
              aria-modal="true"
              aria-label="Memory history"
              data-testid="memory-history-drawer"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="cw-drawer-head">
                <div>
                  <div className="cw-drawer-title">Memory history</div>
                  <div className="cw-drawer-sub">Undo any recent addition, edit, or removal.</div>
                </div>
                <button type="button" className="cw-btn" onClick={() => setHistoryOpen(false)}>
                  Close
                </button>
              </div>
              <div className="cw-drawer-body">
                {journal.length === 0 ? (
                  <p className="cw-d7-body">No memory changes recorded yet.</p>
                ) : (
                  <div className="cw-mem-list">
                    {journal.map((entry) => (
                      <div key={entry.journal_id} className="cw-mem-row" data-testid={`journal-row-${entry.journal_id}`}>
                        <div className="cw-mem-row-body">
                          <div className="cw-mem-val">{formatJournalSummary(entry)}</div>
                          {entry.quote && <div className="cw-mem-quote">“{entry.quote}”</div>}
                          <div className="cw-mem-quote">
                            {entry.op} · {formatRelativeTime(entry.created_at)}
                            {entry.undone ? ' · Undone' : ''}
                          </div>
                        </div>
                        {!entry.undone && (
                          <button
                            type="button"
                            className="cw-mini-btn"
                            onClick={() => void handleUndo(entry.journal_id)}
                            data-testid={`journal-undo-${entry.journal_id}`}
                          >
                            Undo
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </aside>
          </div>
        )}
      </div>
    </div>
  );
};
