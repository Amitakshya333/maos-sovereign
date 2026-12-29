// Shared command palette + Sovereign Island Hub data, ranking, @mention parsing, and actions.
// Zero React/DOM dependencies so it runs identically in CommandOverlay, NotchWindow, and Node tests.

export interface AppDestination {
  id: string;
  label: string;
  shortLabel: string;
  group: 'Operations' | 'Intelligence' | 'Governance';
  shortcut: string;
  keywords?: string;
}

export const APP_DESTINATIONS: readonly AppDestination[] = [
  { id: 'ring', label: 'Coworkers', shortLabel: 'Coworkers', group: 'Operations', shortcut: 'Alt+1', keywords: 'home team agents' },
  { id: 'code', label: 'Code', shortLabel: 'Code', group: 'Operations', shortcut: 'Alt+2', keywords: 'editor ide terminal files' },
  { id: 'inbox', label: 'Inbox', shortLabel: 'Inbox', group: 'Operations', shortcut: 'Alt+3', keywords: 'approvals messages triage' },
  { id: 'routines', label: 'Routines', shortLabel: 'Routines', group: 'Operations', shortcut: 'Alt+4', keywords: 'schedule cron automations' },
  { id: 'mail', label: 'Mail', shortLabel: 'Mail', group: 'Operations', shortcut: 'Alt+5', keywords: 'email messages folders inbox sent' },
  { id: 'contacts', label: 'Contacts', shortLabel: 'Contacts', group: 'Operations', shortcut: '', keywords: 'address book people email addresses' },
  { id: 'library', label: 'Library', shortLabel: 'Library', group: 'Intelligence', shortcut: 'Alt+6', keywords: 'files deliverables documents' },
  { id: 'vault', label: 'Company vault', shortLabel: 'Vault', group: 'Intelligence', shortcut: '', keywords: 'notes wiki obsidian graph' },
  { id: 'memory', label: 'Memory', shortLabel: 'Memory', group: 'Intelligence', shortcut: '', keywords: 'facts preferences journal' },
  { id: 'knowledge', label: 'Knowledge Search', shortLabel: 'Knowledge', group: 'Intelligence', shortcut: '', keywords: 'rag fts vector index' },
  { id: 'audit', label: 'Activity', shortLabel: 'Activity', group: 'Governance', shortcut: 'Alt+7', keywords: 'audit ledger verify chain system' },
  { id: 'models', label: 'Models & VRAM', shortLabel: 'Models', group: 'Intelligence', shortcut: '', keywords: 'gpu gguf switch load' },
  { id: 'monitor', label: 'Network Monitor', shortLabel: 'Monitor', group: 'Governance', shortcut: '', keywords: 'privacy netmon audit external' },
  { id: 'artifacts', label: 'Artifacts Store', shortLabel: 'Artifacts', group: 'Governance', shortcut: '', keywords: 'outputs exports' },
  { id: 'approvals', label: 'Approvals Queue', shortLabel: 'Approvals', group: 'Governance', shortcut: '', keywords: 'gates confirm pending' },
  { id: 'evidence', label: 'Evidence Workbench', shortLabel: 'Evidence', group: 'Operations', shortcut: '', keywords: 'citations provenance' },
  { id: 'cockpit', label: 'Agent Cockpit', shortLabel: 'Cockpit', group: 'Operations', shortcut: '', keywords: 'orchestration' },
  { id: 'chat', label: 'Chat', shortLabel: 'Chat', group: 'Operations', shortcut: '', keywords: 'messages llm' },
  { id: 'settings', label: 'Settings', shortLabel: 'Settings', group: 'Governance', shortcut: 'Ctrl+,', keywords: 'config preferences notch island hotkey' },
];

export interface ShortcutRef {
  id: string;
  label: string;
  shortcut: string;
  viewId?: string;
}

export const KEYBOARD_SHORTCUTS: readonly ShortcutRef[] = [
  { id: 'shortcut-coworkers', label: 'Coworkers', shortcut: 'Alt+1', viewId: 'ring' },
  { id: 'shortcut-code', label: 'Code', shortcut: 'Alt+2', viewId: 'code' },
  { id: 'shortcut-inbox', label: 'Inbox', shortcut: 'Alt+3', viewId: 'inbox' },
  { id: 'shortcut-routines', label: 'Routines', shortcut: 'Alt+4', viewId: 'routines' },
  { id: 'shortcut-mail', label: 'Mail', shortcut: 'Alt+5', viewId: 'mail' },
  { id: 'shortcut-library', label: 'Library', shortcut: 'Alt+6', viewId: 'library' },
  { id: 'shortcut-system', label: 'System', shortcut: 'Alt+7', viewId: 'audit' },
  { id: 'shortcut-settings', label: 'Settings', shortcut: 'Ctrl+,', viewId: 'settings' },
  { id: 'shortcut-switcher', label: 'Quick switcher', shortcut: 'Ctrl+K' },
  { id: 'shortcut-palette', label: 'Command palette', shortcut: 'Ctrl+Shift+P' },
  { id: 'shortcut-close', label: 'Close dialog', shortcut: 'Esc' },
];

export interface CoworkerRef {
  id: string;
  name: string;
  description?: string;
}

export interface ThreadRef {
  thread_id: string;
  title?: string | null;
  bot_id?: string | null;
}

export interface RoutineRef {
  id: string;
  title_sentence: string;
  schedule?: string;
  enabled: boolean;
}

export interface VaultNoteRef {
  path: string;
  title?: string;
}

export interface RecentFileRef {
  path: string;
  name: string;
}

export interface ParsedCoworkerHandoff {
  botId: string;
  botName: string;
  prompt: string;
}

export function filterMentionCoworkers(contacts: readonly CoworkerRef[], query: string): CoworkerRef[] {
  const m = /(?:^|\s)@([A-Za-z0-9_ -]*)$/.exec(query);
  if (!m) return [];
  const needle = m[1].trim().toLowerCase();
  if (!needle) return [...contacts];
  return contacts.filter(
    (c) =>
      c.name.toLowerCase().includes(needle) ||
      c.id.toLowerCase().includes(needle),
  );
}

export function parseCoworkerHandoff(
  raw: string,
  contacts: readonly CoworkerRef[],
): ParsedCoworkerHandoff | null {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('@')) return null;
  const afterAt = trimmed.slice(1);
  // Match longest coworker name or id at start (case-insensitive)
  const ordered = [...contacts].sort((a, b) => b.name.length - a.name.length);
  for (const c of ordered) {
    for (const candidate of [c.name, c.id]) {
      const lowerCand = candidate.toLowerCase();
      if (
        afterAt.toLowerCase().startsWith(lowerCand) &&
        (afterAt.length === candidate.length || /\s/.test(afterAt[candidate.length]))
      ) {
        const prompt = afterAt.slice(candidate.length).trim();
        return { botId: c.id, botName: c.name, prompt };
      }
    }
  }
  const spaceIdx = afterAt.search(/\s/);
  if (spaceIdx > 0) {
    const token = afterAt.slice(0, spaceIdx);
    const prompt = afterAt.slice(spaceIdx + 1).trim();
    return { botId: token.toLowerCase(), botName: token, prompt };
  }
  return null;
}

export interface DisplayPrefSnapshot {
  developerMode: boolean;
  reasoning: 'off' | 'on';
  toolActivity: 'off' | 'summary' | 'full';
}

export interface CommandItemDeps {
  onSelectView: (viewId: string) => void;
  onToggleTheme: () => void;
  onSetTheme?: (theme: 'dark' | 'light' | 'high-contrast') => void;
  currentTheme?: 'dark' | 'light' | 'high-contrast';
  displayPrefs?: DisplayPrefSnapshot;
  onToggleDeveloperMode?: () => void;
  onToggleReasoning?: () => void;
  onCycleToolActivity?: () => void;
  onNewThread: () => void;
  onNewRoutine: () => void;
  onOpenSettings: () => void;
  onVerifyAudit: () => void;
  onUndoLast: () => void;
  onRunRoutineNow: (routineId: string) => void;
  onPauseAllRoutines: () => void;
  onResumePausedRoutines: () => void;
  onCopyWindowInfo: () => void;
  onSelectThread: (threadId: string, botId?: string) => void;
  onOpenVaultNote: (notePath: string) => void;
  onOpenLibraryFile: (filePath: string) => void;
}

export interface PaletteItem {
  id: string;
  kind: 'action' | 'view' | 'thread' | 'routine' | 'note' | 'file' | 'shortcut';
  label: string;
  hint?: string;
  group?: string;
  shortcut?: string;
  keywords?: string;
  run: () => void;
}

export function buildQuickActions(input: {
  routines: readonly RoutineRef[];
  pausedRoutineIds: readonly string[];
  deps: CommandItemDeps;
}): PaletteItem[] {
  const { routines, pausedRoutineIds, deps } = input;
  const activeTheme = deps.currentTheme;
  const prefs = deps.displayPrefs;
  const actions: PaletteItem[] = [
    {
      id: 'action-new-routine',
      kind: 'action',
      group: 'actions',
      label: 'New routine…',
      hint: 'Routines',
      keywords: 'create schedule automation cron',
      run: () => deps.onNewRoutine(),
    },
    {
      id: 'action-undo-last',
      kind: 'action',
      group: 'actions',
      label: 'Undo last action',
      hint: 'Rollback',
      keywords: 'revert journal restore',
      run: () => deps.onUndoLast(),
    },
    ...(pausedRoutineIds.length > 0
      ? [
          {
            id: 'action-resume-paused-routines',
            kind: 'action' as const,
            group: 'actions',
            label: `Resume paused routines (${pausedRoutineIds.length})`,
            hint: 'Routines',
            keywords: 'unpause enable routines',
            run: () => deps.onResumePausedRoutines(),
          },
        ]
      : []),
    {
      id: 'action-pause-all-routines',
      kind: 'action',
      group: 'actions',
      label: 'Pause all routines',
      hint: 'Routines',
      keywords: 'disable stop schedule',
      run: () => deps.onPauseAllRoutines(),
    },
    {
      id: 'action-switch-model',
      kind: 'action',
      group: 'actions',
      label: 'Switch model…',
      hint: 'Models & VRAM',
      keywords: 'qwen gemma gpu gguf',
      run: () => deps.onSelectView('models'),
    },
    {
      id: 'action-verify-audit',
      kind: 'action',
      group: 'actions',
      label: 'Verify audit chain',
      hint: 'Activity',
      keywords: 'integrity ledger check hash',
      run: () => deps.onVerifyAudit(),
    },
    {
      id: 'action-new-thread',
      kind: 'action',
      group: 'actions',
      label: 'New thread',
      hint: 'Coworkers',
      keywords: 'start chat conversation',
      run: () => deps.onNewThread(),
    },
    {
      id: 'action-open-settings',
      kind: 'action',
      group: 'actions',
      label: 'Open settings',
      hint: 'Settings',
      shortcut: 'Ctrl+,',
      keywords: 'preferences island hotkey',
      run: () => deps.onOpenSettings(),
    },
    {
      id: 'action-copy-window-info',
      kind: 'action',
      group: 'actions',
      label: 'Copy window info',
      hint: 'Diagnostics',
      keywords: 'clipboard viewport userAgent',
      run: () => deps.onCopyWindowInfo(),
    },
    {
      id: 'action-toggle-theme',
      kind: 'action',
      group: 'appearance',
      label: 'Toggle theme',
      hint: activeTheme ? `Current: ${activeTheme}` : 'Appearance',
      keywords: 'light dark mode appearance',
      run: () => deps.onToggleTheme(),
    },
  ];

  if (deps.onSetTheme) {
    const onSetTheme = deps.onSetTheme;
    actions.push(
      {
        id: 'action-theme-dark',
        kind: 'action',
        group: 'appearance',
        label: 'Theme: Dark',
        hint: activeTheme === 'dark' ? 'active' : 'Appearance',
        keywords: 'theme dark mode appearance obsidian',
        run: () => onSetTheme('dark'),
      },
      {
        id: 'action-theme-light',
        kind: 'action',
        group: 'appearance',
        label: 'Theme: Light',
        hint: activeTheme === 'light' ? 'active' : 'Appearance',
        keywords: 'theme light mode appearance',
        run: () => onSetTheme('light'),
      },
      {
        id: 'action-theme-high-contrast',
        kind: 'action',
        group: 'appearance',
        label: 'Theme: High contrast',
        hint: activeTheme === 'high-contrast' ? 'active' : 'Appearance',
        keywords: 'theme high contrast accessibility appearance',
        run: () => onSetTheme('high-contrast'),
      },
    );
  }

  if (deps.onToggleDeveloperMode) {
    const onToggleDeveloperMode = deps.onToggleDeveloperMode;
    actions.push({
      id: 'action-toggle-dev-mode',
      kind: 'action',
      group: 'display',
      label: 'Toggle developer mode',
      hint: prefs ? (prefs.developerMode ? 'on' : 'off') : 'Display',
      keywords: 'developer mode debug status bar drawer advanced',
      run: () => onToggleDeveloperMode(),
    });
  }

  if (deps.onToggleReasoning) {
    const onToggleReasoning = deps.onToggleReasoning;
    actions.push({
      id: 'action-toggle-reasoning',
      kind: 'action',
      group: 'display',
      label: 'Toggle reasoning display',
      hint: prefs ? prefs.reasoning : 'Display',
      keywords: 'reasoning thinking display show hide',
      run: () => onToggleReasoning(),
    });
  }

  if (deps.onCycleToolActivity) {
    const onCycleToolActivity = deps.onCycleToolActivity;
    actions.push({
      id: 'action-cycle-tool-activity',
      kind: 'action',
      group: 'display',
      label: 'Toggle tool activity display',
      hint: prefs ? prefs.toolActivity : 'Display',
      keywords: 'tool activity off summary full display',
      run: () => onCycleToolActivity(),
    });
  }

  for (const r of routines) {
    actions.push({
      id: `action-run-routine-${r.id}`,
      kind: 'routine',
      group: 'routines',
      label: `Run ${r.title_sentence} now`,
      hint: r.schedule ? `Routine · ${r.schedule}` : 'Routine',
      keywords: `routine ${r.title_sentence} execute`,
      run: () => deps.onRunRoutineNow(r.id),
    });
  }

  for (const sc of KEYBOARD_SHORTCUTS) {
    actions.push({
      id: sc.id,
      kind: 'shortcut',
      group: 'shortcuts',
      label: sc.label,
      shortcut: sc.shortcut,
      keywords: `shortcut key keyboard ${sc.shortcut} ${sc.label}`,
      run: () => {
        if (sc.viewId) deps.onSelectView(sc.viewId);
      },
    });
  }

  return actions;
}

export function buildPaletteItems(input: {
  destinations: readonly AppDestination[];
  threads: readonly ThreadRef[];
  routines: readonly RoutineRef[];
  vaultNotes: readonly VaultNoteRef[];
  recentFiles: readonly RecentFileRef[];
  pausedRoutineIds: readonly string[];
  deps: CommandItemDeps;
}): PaletteItem[] {
  const { destinations, threads, routines, vaultNotes, recentFiles, pausedRoutineIds, deps } = input;
  const viewItems: PaletteItem[] = destinations.map((v) => ({
    id: `view-${v.id}`,
    kind: 'view',
    group: 'go to',
    label: v.label,
    hint: v.group,
    shortcut: v.shortcut || undefined,
    keywords: v.keywords,
    run: () => deps.onSelectView(v.id),
  }));
  const threadItems: PaletteItem[] = threads.map((t) => ({
    id: `thread-${t.thread_id}`,
    kind: 'thread',
    group: 'threads',
    label: t.title?.trim() ? t.title.trim() : 'Untitled thread',
    hint: 'Coworkers',
    keywords: t.bot_id ?? '',
    run: () => deps.onSelectThread(t.thread_id, t.bot_id ?? undefined),
  }));
  const noteItems: PaletteItem[] = vaultNotes.map((n) => ({
    id: `note-${n.path}`,
    kind: 'note',
    group: 'vault',
    label: n.title?.trim() ? n.title.trim() : n.path,
    hint: n.path,
    keywords: n.path,
    run: () => deps.onOpenVaultNote(n.path),
  }));
  const fileItems: PaletteItem[] = recentFiles.map((f) => ({
    id: `file-${f.path}`,
    kind: 'file',
    group: 'files',
    label: f.name,
    hint: f.path,
    keywords: f.path,
    run: () => deps.onOpenLibraryFile(f.path),
  }));
  const quickActions = buildQuickActions({ routines, pausedRoutineIds, deps });
  return [...viewItems, ...quickActions, ...threadItems, ...noteItems, ...fileItems];
}

function scoreMatch(item: PaletteItem, q: string): number {
  const label = item.label.toLowerCase();
  const hint = (item.hint ?? '').toLowerCase();
  const group = (item.group ?? '').toLowerCase();
  const shortcut = (item.shortcut ?? '').toLowerCase();
  const kw = (item.keywords ?? '').toLowerCase();
  if (label === q) return 1000;
  if (label.startsWith(q)) return 850 - label.length * 0.1;
  if (label.includes(` ${q}`)) return 700;
  if (label.includes(q)) return 600;
  if (hint.startsWith(q) || hint.includes(q) || group.includes(q) || shortcut.includes(q)) return 420;
  if (kw.includes(q)) return 320;
  // Ordered subsequence fallback
  let qi = 0;
  for (let i = 0; i < label.length && qi < q.length; i++) {
    if (label[i] === q[qi]) qi++;
  }
  if (qi === q.length) return 180;
  return -1;
}

export function filterAndRankCommandItems(items: readonly PaletteItem[], query: string): PaletteItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...items];
  const scored: Array<{ item: PaletteItem; score: number }> = [];
  for (const item of items) {
    const score = scoreMatch(item, q);
    if (score >= 0) scored.push({ item, score });
  }
  scored.sort((a, b) => b.score - a.score || a.item.label.localeCompare(b.item.label));
  return scored.map((s) => s.item);
}

export interface RoutinePatchFailure {
  id: string;
  title: string;
  error: string;
}

// shortcut: client-side bulk pause, add a server bulk endpoint if routines > 50
export async function pauseEnabledRoutinesClientSide(
  routines: readonly RoutineRef[],
  patchFn: (id: string, patch: { enabled: boolean }) => Promise<unknown>,
): Promise<{ pausedIds: string[]; failures: RoutinePatchFailure[] }> {
  const enabled = routines.filter((r) => r.enabled);
  const pausedIds: string[] = [];
  const failures: RoutinePatchFailure[] = [];
  for (const r of enabled) {
    try {
      await patchFn(r.id, { enabled: false });
      pausedIds.push(r.id);
    } catch (err) {
      failures.push({
        id: r.id,
        title: r.title_sentence,
        error: err instanceof Error ? err.message : String(err),
      });
    }
  }
  return { pausedIds, failures };
}

export async function resumePausedRoutinesClientSide(
  pausedIds: readonly string[],
  patchFn: (id: string, patch: { enabled: boolean }) => Promise<unknown>,
): Promise<{ resumedIds: string[]; failures: RoutinePatchFailure[] }> {
  const resumedIds: string[] = [];
  const failures: RoutinePatchFailure[] = [];
  for (const id of pausedIds) {
    try {
      await patchFn(id, { enabled: true });
      resumedIds.push(id);
    } catch (err) {
      failures.push({
        id,
        title: id,
        error: err instanceof Error ? err.message : String(err),
      });
    }
  }
  return { resumedIds, failures };
}
