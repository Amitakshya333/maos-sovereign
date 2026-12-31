// Pure state models, parsers, diff computation, and keyboard helpers for Code Workspace v2.
// Kept runtime-agnostic (Node 24 --test compatible, zero DOM/React dependencies).

export type ActivityTab = 'explorer' | 'search' | 'history' | null;
export type BottomPanelTab = 'terminal' | 'output' | 'problems';

export interface CodeWorkspaceLayout {
  activityTab: ActivityTab;
  leftWidth: number;
  rightWidth: number;
  bottomHeightPct: number;
  bottomOpen: boolean;
  bottomMaximized: boolean;
  bottomTab: BottomPanelTab;
}

export const CODE_LAYOUT_STORAGE_KEY = 'maos:code:workspace-layout:v2';

export const LAYOUT_LIMITS = {
  LEFT_MIN: 180,
  LEFT_MAX: 480,
  LEFT_DEFAULT: 260,
  RIGHT_MIN: 340,
  RIGHT_MAX: 760,
  RIGHT_DEFAULT: 420,
  BOTTOM_PCT_MIN: 15,
  BOTTOM_PCT_MAX: 75,
  BOTTOM_PCT_DEFAULT: 32,
} as const;

export const DEFAULT_CODE_LAYOUT: CodeWorkspaceLayout = {
  activityTab: 'explorer',
  leftWidth: LAYOUT_LIMITS.LEFT_DEFAULT,
  rightWidth: LAYOUT_LIMITS.RIGHT_DEFAULT,
  bottomHeightPct: LAYOUT_LIMITS.BOTTOM_PCT_DEFAULT,
  bottomOpen: false,
  bottomMaximized: false,
  bottomTab: 'terminal',
};

function clampNumber(value: unknown, min: number, max: number, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback;
  return Math.max(min, Math.min(max, Math.round(value)));
}

export function sanitizeCodeLayout(raw: unknown): CodeWorkspaceLayout {
  if (!raw || typeof raw !== 'object') return { ...DEFAULT_CODE_LAYOUT };
  const obj = raw as Record<string, unknown>;
  const activityTab: ActivityTab =
    obj.activityTab === 'explorer' ||
    obj.activityTab === 'search' ||
    obj.activityTab === 'history' ||
    obj.activityTab === null
      ? obj.activityTab
      : DEFAULT_CODE_LAYOUT.activityTab;
  const bottomTab: BottomPanelTab =
    obj.bottomTab === 'terminal' || obj.bottomTab === 'output' || obj.bottomTab === 'problems'
      ? obj.bottomTab
      : DEFAULT_CODE_LAYOUT.bottomTab;

  return {
    activityTab,
    leftWidth: clampNumber(
      obj.leftWidth,
      LAYOUT_LIMITS.LEFT_MIN,
      LAYOUT_LIMITS.LEFT_MAX,
      LAYOUT_LIMITS.LEFT_DEFAULT,
    ),
    rightWidth: clampNumber(
      obj.rightWidth,
      LAYOUT_LIMITS.RIGHT_MIN,
      LAYOUT_LIMITS.RIGHT_MAX,
      LAYOUT_LIMITS.RIGHT_DEFAULT,
    ),
    bottomHeightPct: clampNumber(
      obj.bottomHeightPct,
      LAYOUT_LIMITS.BOTTOM_PCT_MIN,
      LAYOUT_LIMITS.BOTTOM_PCT_MAX,
      LAYOUT_LIMITS.BOTTOM_PCT_DEFAULT,
    ),
    bottomOpen: typeof obj.bottomOpen === 'boolean' ? obj.bottomOpen : DEFAULT_CODE_LAYOUT.bottomOpen,
    bottomMaximized:
      typeof obj.bottomMaximized === 'boolean'
        ? obj.bottomMaximized
        : DEFAULT_CODE_LAYOUT.bottomMaximized,
    bottomTab,
  };
}

export interface StorageReader {
  getItem(key: string): string | null;
}

export interface StorageWriter {
  setItem(key: string, value: string): void;
}

export function loadCodeLayout(storage?: StorageReader | null): CodeWorkspaceLayout {
  try {
    const store = storage ?? (typeof window !== 'undefined' ? window.localStorage : null);
    if (!store) return { ...DEFAULT_CODE_LAYOUT };
    const raw = store.getItem(CODE_LAYOUT_STORAGE_KEY);
    if (!raw) return { ...DEFAULT_CODE_LAYOUT };
    return sanitizeCodeLayout(JSON.parse(raw));
  } catch {
    return { ...DEFAULT_CODE_LAYOUT };
  }
}

export function saveCodeLayout(layout: CodeWorkspaceLayout, storage?: StorageWriter | null): void {
  try {
    const store = storage ?? (typeof window !== 'undefined' ? window.localStorage : null);
    if (!store) return;
    store.setItem(CODE_LAYOUT_STORAGE_KEY, JSON.stringify(sanitizeCodeLayout(layout)));
  } catch {
    // storage optional
  }
}

export function toggleActivityTab(
  layout: CodeWorkspaceLayout,
  tab: Exclude<ActivityTab, null>,
): CodeWorkspaceLayout {
  return {
    ...layout,
    activityTab: layout.activityTab === tab ? null : tab,
  };
}

export function toggleLeftSidebar(
  layout: CodeWorkspaceLayout,
  fallbackTab: Exclude<ActivityTab, null> = 'explorer',
): CodeWorkspaceLayout {
  return {
    ...layout,
    activityTab: layout.activityTab === null ? fallbackTab : null,
  };
}

export function toggleBottomPanel(
  layout: CodeWorkspaceLayout,
  tab?: BottomPanelTab,
): CodeWorkspaceLayout {
  if (tab && layout.bottomOpen && layout.bottomTab !== tab) {
    return { ...layout, bottomTab: tab };
  }
  return {
    ...layout,
    bottomOpen: !layout.bottomOpen,
    bottomTab: tab ?? layout.bottomTab,
  };
}

export function openBottomTab(
  layout: CodeWorkspaceLayout,
  tab: BottomPanelTab,
): CodeWorkspaceLayout {
  return {
    ...layout,
    bottomOpen: true,
    bottomTab: tab,
  };
}

export function toggleBottomMaximized(layout: CodeWorkspaceLayout): CodeWorkspaceLayout {
  return {
    ...layout,
    bottomOpen: true,
    bottomMaximized: !layout.bottomMaximized,
  };
}

export function resizeLeftPanel(layout: CodeWorkspaceLayout, width: number): CodeWorkspaceLayout {
  return {
    ...layout,
    leftWidth: clampNumber(width, LAYOUT_LIMITS.LEFT_MIN, LAYOUT_LIMITS.LEFT_MAX, layout.leftWidth),
  };
}

export function resizeRightPanel(layout: CodeWorkspaceLayout, width: number): CodeWorkspaceLayout {
  return {
    ...layout,
    rightWidth: clampNumber(
      width,
      LAYOUT_LIMITS.RIGHT_MIN,
      LAYOUT_LIMITS.RIGHT_MAX,
      layout.rightWidth,
    ),
  };
}

export function resizeBottomPanel(
  layout: CodeWorkspaceLayout,
  heightPct: number,
): CodeWorkspaceLayout {
  return {
    ...layout,
    bottomHeightPct: clampNumber(
      heightPct,
      LAYOUT_LIMITS.BOTTOM_PCT_MIN,
      LAYOUT_LIMITS.BOTTOM_PCT_MAX,
      layout.bottomHeightPct,
    ),
    bottomMaximized: false,
  };
}

export function resetLeftWidth(layout: CodeWorkspaceLayout): CodeWorkspaceLayout {
  return { ...layout, leftWidth: LAYOUT_LIMITS.LEFT_DEFAULT };
}

export function resetRightWidth(layout: CodeWorkspaceLayout): CodeWorkspaceLayout {
  return { ...layout, rightWidth: LAYOUT_LIMITS.RIGHT_DEFAULT };
}

export function resetBottomHeight(layout: CodeWorkspaceLayout): CodeWorkspaceLayout {
  return { ...layout, bottomHeightPct: LAYOUT_LIMITS.BOTTOM_PCT_DEFAULT, bottomMaximized: false };
}

export function resetCodeLayout(): CodeWorkspaceLayout {
  return { ...DEFAULT_CODE_LAYOUT };
}

// ── Path helpers & @file / slash command composer parsing ─────────────────────

export function normalizeCodePath(filePath: string): string {
  return filePath.replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+/g, '/');
}

export function fileBaseName(filePath: string): string {
  const clean = normalizeCodePath(filePath).replace(/\/+$/, '');
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

export interface TriggerSpan {
  query: string;
  start: number;
  end: number;
}

export function detectAtMentionTrigger(text: string, cursorPos = text.length): TriggerSpan | null {
  const end = Math.max(0, Math.min(cursorPos, text.length));
  const prefix = text.slice(0, end);
  const match = /(^|[\s([{"'])@([^\s@]*)$/.exec(prefix);
  if (!match) return null;
  const query = match[2] ?? '';
  const start = end - query.length - 1;
  return { query, start, end };
}

export function detectSlashTrigger(text: string, cursorPos = text.length): TriggerSpan | null {
  const end = Math.max(0, Math.min(cursorPos, text.length));
  const prefix = text.slice(0, end);
  // Only trigger at start of prompt or start of line (avoid file paths like src/main.rs)
  const match = /(^|\n)\s*\/([a-zA-Z-]*)$/.exec(prefix);
  if (!match) return null;
  const query = match[2] ?? '';
  const start = end - query.length - 1;
  return { query, start, end };
}

export function extractAtMentions(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const re = /(?:^|[\s([{"'])@([^\s@,;!?'"`()[\]{}]+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) {
    const clean = normalizeCodePath(m[1] ?? '');
    if (clean && !seen.has(clean)) {
      seen.add(clean);
      out.push(clean);
    }
  }
  return out;
}

export function fuzzyScorePath(query: string, filePath: string): number | null {
  const cleanPath = normalizeCodePath(filePath);
  const cleanQuery = normalizeCodePath(query).trim().toLowerCase();
  if (!cleanQuery) return 100;

  const lowerPath = cleanPath.toLowerCase();
  const base = fileBaseName(cleanPath).toLowerCase();

  if (base === cleanQuery || lowerPath === cleanQuery) return 10000 - cleanPath.length;
  if (base.startsWith(cleanQuery)) return 8000 - cleanPath.length;
  const baseIdx = base.indexOf(cleanQuery);
  if (baseIdx >= 0) return 6000 - baseIdx * 20 - cleanPath.length;
  const pathIdx = lowerPath.indexOf(cleanQuery);
  if (pathIdx >= 0) return 4000 - pathIdx * 5 - cleanPath.length;

  // Ordered subsequence match across basename first, then full path.
  const scoreTarget = (target: string, bonus: number): number | null => {
    let qi = 0;
    let score = bonus;
    let streak = 0;
    let prevMatch = -2;
    for (let ti = 0; ti < target.length && qi < cleanQuery.length; ti++) {
      if (target[ti] === cleanQuery[qi]) {
        const isBoundary =
          ti === 0 ||
          target[ti - 1] === '/' ||
          target[ti - 1] === '_' ||
          target[ti - 1] === '-' ||
          target[ti - 1] === '.';
        const isCamel =
          cleanPath[cleanPath.length - target.length + ti] !==
          target[ti];
        streak = prevMatch === ti - 1 ? streak + 1 : 0;
        score += 20 + streak * 15 + (isBoundary ? 25 : 0) + (isCamel ? 12 : 0);
        prevMatch = ti;
        qi++;
      }
    }
    return qi === cleanQuery.length ? score - target.length : null;
  };

  return scoreTarget(base, 2500) ?? scoreTarget(lowerPath, 1000);
}

export interface MentionCandidate {
  path: string;
  isOpen: boolean;
  isActive: boolean;
  score: number;
}

export interface RankMentionOptions {
  openPaths?: readonly string[];
  activePath?: string | null;
  excludePaths?: readonly string[];
  limit?: number;
}

export function rankMentionCandidates(
  files: readonly string[],
  query: string,
  options: RankMentionOptions = {},
): MentionCandidate[] {
  const activeClean = options.activePath ? normalizeCodePath(options.activePath) : null;
  const openSet = new Set((options.openPaths ?? []).map(normalizeCodePath));
  if (activeClean) openSet.add(activeClean);
  const excludeSet = new Set((options.excludePaths ?? []).map(normalizeCodePath));
  const limit = options.limit ?? 40;

  const deduped = new Set<string>();
  const allPaths: string[] = [];
  for (const p of [...openSet, ...files]) {
    const clean = normalizeCodePath(p);
    if (!clean || excludeSet.has(clean) || deduped.has(clean)) continue;
    deduped.add(clean);
    allPaths.push(clean);
  }

  const lowerQuery = query.trim().toLowerCase();
  const wantsLockfile = lowerQuery.includes('lock');
  const isLockfile = (p: string): boolean => {
    const base = fileBaseName(p).toLowerCase();
    return (
      base === 'cargo.lock' ||
      base === 'package-lock.json' ||
      base === 'pnpm-lock.yaml' ||
      base === 'yarn.lock' ||
      base === 'bun.lockb' ||
      base === 'bun.lock' ||
      base === 'poetry.lock' ||
      base === 'uv.lock' ||
      base === 'gemfile.lock' ||
      base === 'composer.lock'
    );
  };

  const candidates: MentionCandidate[] = [];
  for (const path of allPaths) {
    const baseScore = fuzzyScorePath(query, path);
    if (baseScore === null) continue;
    const isActive = activeClean !== null && path === activeClean;
    const isOpen = openSet.has(path);
    const openBonus = isActive ? 2_000_000 : isOpen ? 1_000_000 : 0;
    const lockPenalty = !wantsLockfile && !isOpen && isLockfile(path) ? -500 : 0;
    candidates.push({
      path,
      isOpen,
      isActive,
      score: openBonus + baseScore + lockPenalty,
    });
  }

  candidates.sort((a, b) => {
    if (b.score !== a.score) return b.score - a.score;
    return a.path.localeCompare(b.path);
  });

  return candidates.slice(0, limit);
}

export function insertMentionChip(
  draft: string,
  chips: readonly string[],
  trigger: TriggerSpan,
  filePath: string,
): { text: string; chips: string[]; cursorPos: number } {
  const cleanFile = normalizeCodePath(filePath);
  const before = draft.slice(0, trigger.start);
  const after = draft.slice(trigger.end);
  let joined: string;
  if (after.length === 0) {
    joined = before;
  } else if (before.endsWith(' ') && after.startsWith(' ')) {
    joined = `${before}${after.slice(1)}`;
  } else {
    joined = `${before}${after}`;
  }
  const normalizedText = joined.replace(/^ /, '');
  const nextChips = chips.some((c) => normalizeCodePath(c) === cleanFile)
    ? chips.map(normalizeCodePath)
    : [...chips.map(normalizeCodePath), cleanFile];
  const cursorPos = Math.min(normalizedText.length, trigger.start);
  return {
    text: normalizedText,
    chips: nextChips,
    cursorPos,
  };
}

export function removeMentionChip(chips: readonly string[], filePath: string): string[] {
  const target = normalizeCodePath(filePath);
  return chips.map(normalizeCodePath).filter((c) => c !== target);
}

export type ComposerSlashCommandId = 'new' | 'run' | 'test' | 'explain' | 'fix' | 'clear';

export interface ComposerSlashCommand {
  id: ComposerSlashCommandId;
  command: string;
  label: string;
  description: string;
  immediate?: boolean;
}

export const COMPOSER_SLASH_COMMANDS: readonly ComposerSlashCommand[] = [
  {
    id: 'new',
    command: '/new',
    label: 'New session',
    description: 'Start a clean agent session for this folder',
    immediate: true,
  },
  {
    id: 'run',
    command: '/run',
    label: 'Run command',
    description: 'Run a shell command in the workspace terminal',
  },
  {
    id: 'test',
    command: '/test',
    label: 'Run tests',
    description: 'Ask the agent or terminal to run the test suite',
    immediate: true,
  },
  {
    id: 'explain',
    command: '/explain',
    label: 'Explain code',
    description: 'Explain the active editor file or selected lines',
  },
  {
    id: 'fix',
    command: '/fix',
    label: 'Fix problems',
    description: 'Diagnose and fix current compiler or test problems',
  },
  {
    id: 'clear',
    command: '/clear',
    label: 'Clear composer',
    description: 'Clear draft text and attached chips',
    immediate: true,
  },
] as const;

export function matchSlashCommands(query: string): ComposerSlashCommand[] {
  const clean = query.trim().replace(/^\//, '').toLowerCase();
  if (!clean) return [...COMPOSER_SLASH_COMMANDS];
  const score = (cmd: ComposerSlashCommand): number => {
    if (cmd.id === clean) return 4;
    if (cmd.id.startsWith(clean)) return 3;
    if (cmd.command.slice(1).includes(clean)) return 2;
    if (cmd.description.toLowerCase().includes(clean)) return 1;
    return 0;
  };
  return COMPOSER_SLASH_COMMANDS.map((cmd, idx) => ({ cmd, idx, s: score(cmd) }))
    .filter((entry) => entry.s > 0)
    .sort((a, b) => (b.s !== a.s ? b.s - a.s : a.idx - b.idx))
    .map((entry) => entry.cmd);
}

export function parseLeadingSlashCommand(
  text: string,
): { command: ComposerSlashCommand; rest: string } | null {
  const trimmed = text.trim();
  if (!trimmed.startsWith('/')) return null;
  const match = /^\/([a-zA-Z-]+)(?:\s+([\s\S]*))?$/.exec(trimmed);
  if (!match) return null;
  const id = (match[1] ?? '').toLowerCase();
  const cmd = COMPOSER_SLASH_COMMANDS.find((c) => c.id === id);
  if (!cmd) return null;
  return { command: cmd, rest: (match[2] ?? '').trim() };
}

export function buildComposerSubmission(
  text: string,
  chips: readonly string[],
): { prompt: string; attachments: string[] } {
  const seen = new Set<string>();
  const attachments: string[] = [];
  for (const c of [...chips, ...extractAtMentions(text)]) {
    const clean = normalizeCodePath(c);
    if (clean && !seen.has(clean)) {
      seen.add(clean);
      attachments.push(clean);
    }
  }
  const inlineMentions = new Set(extractAtMentions(text));
  const extraChipPrefix = attachments
    .filter((a) => !inlineMentions.has(a))
    .map((a) => `@${a}`)
    .join(' ');
  const trimmed = text.trim();
  const prompt = extraChipPrefix && trimmed ? `${extraChipPrefix} ${trimmed}` : extraChipPrefix || trimmed;
  return { prompt, attachments };
}

export interface ComposerAvailabilityInput {
  enabled?: boolean;
  isAdmin?: boolean;
  hasRoot: boolean;
  sessionBusy?: boolean;
  modelLoading?: boolean;
  offline?: boolean;
}

export interface ComposerAvailability {
  disabled: boolean;
  canSend: boolean;
  reason: string | null;
}

export function getComposerAvailability(input: ComposerAvailabilityInput): ComposerAvailability {
  if (!input.hasRoot) {
    return { disabled: true, canSend: false, reason: 'Pick a folder first' };
  }
  if (input.enabled === false) {
    return { disabled: true, canSend: false, reason: 'Code workspace is disabled' };
  }
  if (input.isAdmin === false) {
    return { disabled: true, canSend: false, reason: 'Admin access required for Code' };
  }
  if (input.offline) {
    return { disabled: true, canSend: false, reason: 'Daemon disconnected — reconnecting…' };
  }
  if (input.modelLoading) {
    return { disabled: true, canSend: false, reason: 'Loading model…' };
  }
  if (input.sessionBusy) {
    return { disabled: false, canSend: false, reason: 'Agent is running — Stop to cancel' };
  }
  return { disabled: false, canSend: true, reason: null };
}

export function getContextualComposerHint(options: {
  disabledReason?: string | null;
  busy?: boolean;
  slashOpen?: boolean;
  mentionOpen?: boolean;
}): string {
  if (options.disabledReason) return options.disabledReason;
  if (options.busy) return 'Running… click Stop to interrupt';
  if (options.mentionOpen) return '↑/↓ navigate · Enter/Tab attach file · Esc close';
  if (options.slashOpen) return '↑/↓ navigate · Enter/Tab run command · Esc close';
  return 'Enter to send · Shift+Enter new line · @ file · / commands';
}

// ── Cargo & tsc Problems parsers ──────────────────────────────────────────────

export interface CodeProblem {
  id: string;
  source: 'cargo' | 'tsc';
  severity: 'error' | 'warning';
  code: string;
  message: string;
  file: string;
  line: number;
  col: number;
}

export function stripAnsi(text: string): string {
  // Strip OSC (e.g. window title / ConPTY CWD), CSI, and 2-char ESC sequences cleanly.
  // eslint-disable-next-line no-control-regex
  const noEsc = text
    .replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/g, '')
    .replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '')
    .replace(/\u001b[@-Z\\-_]/g, '');
  return noEsc.replace(/\r\n/g, '\n').replace(/\r/g, '');
}

const CARGO_HEADER_RE = /^(error|warning)(?:\[([^\]]+)\])?:\s+(.+)$/;
const CARGO_LOC_RE = /^\s*-->\s+(.+?):(\d+):(\d+)\s*$/;
const CARGO_SUMMARY_RE = /^(?:could not compile|aborting due to|\d+\s+warnings?\s+emitted)/i;

export function parseCargoProblems(output: string): CodeProblem[] {
  const clean = stripAnsi(output).replace(/\r\n/g, '\n');
  const lines = clean.split('\n');
  const problems: CodeProblem[] = [];

  for (let i = 0; i < lines.length; i++) {
    const headerMatch = CARGO_HEADER_RE.exec(lines[i].trimEnd());
    if (!headerMatch) continue;
    const severity = headerMatch[1] === 'warning' ? 'warning' : 'error';
    const code = headerMatch[2] ?? '';
    const message = headerMatch[3].trim();
    if (CARGO_SUMMARY_RE.test(message)) continue;

    // Look ahead up to 4 lines for primary `--> file:line:col` location.
    for (let j = i + 1; j < Math.min(lines.length, i + 5); j++) {
      if (CARGO_HEADER_RE.test(lines[j].trimEnd())) break;
      const locMatch = CARGO_LOC_RE.exec(lines[j]);
      if (locMatch) {
        const file = normalizeCodePath(locMatch[1].trim());
        const line = Number.parseInt(locMatch[2], 10);
        const col = Number.parseInt(locMatch[3], 10);
        if (file && Number.isFinite(line) && Number.isFinite(col)) {
          problems.push({
            id: `cargo:${file}:${line}:${col}:${code}:${problems.length}`,
            source: 'cargo',
            severity,
            code,
            message,
            file,
            line,
            col,
          });
        }
        i = j;
        break;
      }
    }
  }

  return problems;
}

const TSC_PAREN_RE = /^(.+?)\((\d+),(\d+)\):\s+(error|warning)\s+(TS\d+):\s+(.+)$/;
const TSC_COLON_RE = /^(.+?):(\d+):(\d+)\s+-\s+(error|warning)\s+(TS\d+):\s+(.+)$/;

export function parseTscProblems(output: string): CodeProblem[] {
  const clean = stripAnsi(output).replace(/\r\n/g, '\n');
  const problems: CodeProblem[] = [];

  for (const rawLine of clean.split('\n')) {
    const lineText = rawLine.trimEnd();
    const match = TSC_PAREN_RE.exec(lineText) ?? TSC_COLON_RE.exec(lineText);
    if (!match) continue;
    const file = normalizeCodePath(match[1].trim());
    const line = Number.parseInt(match[2], 10);
    const col = Number.parseInt(match[3], 10);
    const severity = match[4] === 'warning' ? 'warning' : 'error';
    const code = match[5];
    const message = match[6].trim();
    if (file && Number.isFinite(line) && Number.isFinite(col)) {
      problems.push({
        id: `tsc:${file}:${line}:${col}:${code}:${problems.length}`,
        source: 'tsc',
        severity,
        code,
        message,
        file,
        line,
        col,
      });
    }
  }

  return problems;
}

export function parseProblemsOutput(output: string): CodeProblem[] {
  const combined = [...parseCargoProblems(output), ...parseTscProblems(output)];
  const seen = new Set<string>();
  const deduped: CodeProblem[] = [];
  for (const item of combined) {
    const key = `${item.source}|${item.severity}|${item.code}|${item.file}|${item.line}|${item.col}|${item.message}`;
    if (seen.has(key)) continue;
    seen.add(key);
    deduped.push(item);
  }
  return deduped;
}

// ── Myers / LCS line diff with >5,000-line guard ──────────────────────────────

export const DIFF_MAX_LINES = 5000;

export type DiffLineKind = 'add' | 'del' | 'ctx';

export interface DiffLine {
  kind: DiffLineKind;
  text: string;
  oldLine: number | null;
  newLine: number | null;
}

export interface DiffHunk {
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  lines: DiffLine[];
}

export interface DiffStats {
  additions: number;
  deletions: number;
  unchanged: number;
}

export type LineDiffResult =
  | {
      tooLarge: true;
      totalLines: number;
      beforeLines: number;
      afterLines: number;
      lines: DiffLine[];
      hunks: DiffHunk[];
      stats: DiffStats;
    }
  | {
      tooLarge: false;
      totalLines: number;
      beforeLines: number;
      afterLines: number;
      lines: DiffLine[];
      hunks: DiffHunk[];
      stats: DiffStats;
    };

function splitLinesNormalized(text: string): string[] {
  if (text === '') return [];
  const norm = text.replace(/\r\n/g, '\n');
  const trimmed = norm.endsWith('\n') ? norm.slice(0, -1) : norm;
  return trimmed.split('\n');
}

function myersOps(a: readonly string[], b: readonly string[]): DiffLineKind[] {
  const n = a.length;
  const m = b.length;
  if (n === 0) return new Array(m).fill('add');
  if (m === 0) return new Array(n).fill('del');

  const maxD = n + m;
  // Guard pathological full-file rewrites near the 5,000-line ceiling against trace memory spikes.
  const MAX_TRACE_D = 1800;
  if (maxD > MAX_TRACE_D && n * m > 1_200_000) {
    const fallback: DiffLineKind[] = [];
    for (let i = 0; i < n; i++) fallback.push('del');
    for (let j = 0; j < m; j++) fallback.push('add');
    return fallback;
  }

  const offset = maxD;
  let v = new Int32Array(2 * maxD + 1);
  v.fill(-1);
  v[offset + 1] = 0;
  const trace: Int32Array[] = [];

  outer: for (let d = 0; d <= maxD; d++) {
    trace.push(v.slice());
    const next = v.slice();
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && v[offset + k - 1] < v[offset + k + 1])) {
        x = v[offset + k + 1];
      } else {
        x = v[offset + k - 1] + 1;
      }
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x++;
        y++;
      }
      next[offset + k] = x;
      if (x >= n && y >= m) {
        v = next;
        break outer;
      }
    }
    v = next;
  }

  const ops: DiffLineKind[] = [];
  let x = n;
  let y = m;
  for (let d = trace.length - 1; d >= 0; d--) {
    const snap = trace[d];
    const k = x - y;
    const prevK =
      k === -d || (k !== d && snap[offset + k - 1] < snap[offset + k + 1]) ? k + 1 : k - 1;
    const prevX = snap[offset + prevK];
    const prevY = prevX - prevK;

    while (x > prevX && y > prevY) {
      ops.push('ctx');
      x--;
      y--;
    }
    if (d > 0) {
      if (x === prevX) {
        ops.push('add');
      } else {
        ops.push('del');
      }
      x = prevX;
      y = prevY;
    }
  }
  ops.reverse();
  return ops;
}

function buildHunks(lines: readonly DiffLine[], contextLines = 3): DiffHunk[] {
  const changeIndices: number[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].kind !== 'ctx') changeIndices.push(i);
  }
  if (changeIndices.length === 0) return [];

  const ranges: Array<[number, number]> = [];
  for (const idx of changeIndices) {
    const start = Math.max(0, idx - contextLines);
    const end = Math.min(lines.length - 1, idx + contextLines);
    const prev = ranges[ranges.length - 1];
    if (prev && start <= prev[1] + 1) {
      prev[1] = Math.max(prev[1], end);
    } else {
      ranges.push([start, end]);
    }
  }

  return ranges.map(([start, end]) => {
    const slice = lines.slice(start, end + 1);
    let oldCount = 0;
    let newCount = 0;
    let oldStart = 0;
    let newStart = 0;
    for (const l of slice) {
      if (l.oldLine !== null) {
        if (oldStart === 0) oldStart = l.oldLine;
        oldCount++;
      }
      if (l.newLine !== null) {
        if (newStart === 0) newStart = l.newLine;
        newCount++;
      }
    }
    return { oldStart, oldCount, newStart, newCount, lines: slice };
  });
}

export function computeLineDiff(before: string, after: string, contextLines = 3): LineDiffResult {
  const a = splitLinesNormalized(before);
  const b = splitLinesNormalized(after);
  const totalLines = Math.max(a.length, b.length);

  if (a.length > DIFF_MAX_LINES || b.length > DIFF_MAX_LINES) {
    return {
      tooLarge: true,
      totalLines,
      beforeLines: a.length,
      afterLines: b.length,
      lines: [],
      hunks: [],
      stats: { additions: 0, deletions: 0, unchanged: 0 },
    };
  }

  let prefix = 0;
  const minLen = Math.min(a.length, b.length);
  while (prefix < minLen && a[prefix] === b[prefix]) {
    prefix++;
  }

  let suffix = 0;
  while (
    suffix < a.length - prefix &&
    suffix < b.length - prefix &&
    a[a.length - 1 - suffix] === b[b.length - 1 - suffix]
  ) {
    suffix++;
  }

  const midA = a.slice(prefix, a.length - suffix);
  const midB = b.slice(prefix, b.length - suffix);
  const ops = myersOps(midA, midB);

  const lines: DiffLine[] = [];
  let oldNum = 1;
  let newNum = 1;
  let additions = 0;
  let deletions = 0;
  let unchanged = 0;

  for (let i = 0; i < prefix; i++) {
    lines.push({ kind: 'ctx', text: a[i], oldLine: oldNum++, newLine: newNum++ });
    unchanged++;
  }

  let ai = 0;
  let bi = 0;
  for (const op of ops) {
    if (op === 'ctx') {
      lines.push({ kind: 'ctx', text: midA[ai], oldLine: oldNum++, newLine: newNum++ });
      ai++;
      bi++;
      unchanged++;
    } else if (op === 'del') {
      lines.push({ kind: 'del', text: midA[ai], oldLine: oldNum++, newLine: null });
      ai++;
      deletions++;
    } else {
      lines.push({ kind: 'add', text: midB[bi], oldLine: null, newLine: newNum++ });
      bi++;
      additions++;
    }
  }

  for (let i = 0; i < suffix; i++) {
    lines.push({
      kind: 'ctx',
      text: a[a.length - suffix + i],
      oldLine: oldNum++,
      newLine: newNum++,
    });
    unchanged++;
  }

  return {
    tooLarge: false,
    totalLines,
    beforeLines: a.length,
    afterLines: b.length,
    lines,
    hunks: buildHunks(lines, contextLines),
    stats: { additions, deletions, unchanged },
  };
}

// ── Grouped tool-step summarizer & keyboard shortcut map ──────────────────────

export interface ToolStepInput {
  callId: string;
  tool: string;
  argsSummary?: string;
  command?: string;
  path?: string;
  ok?: boolean;
  summary?: string;
  bytes?: number;
  durationMs?: number;
  failedCount?: number;
  exitCode?: number | null;
}

export type ToolStepCategory = 'read' | 'search' | 'edit' | 'command' | 'other';

export interface ToolStepGroup {
  id: string;
  kind: ToolStepCategory;
  label: string;
  count: number;
  status: 'pending' | 'ok' | 'fail';
  totalBytes: number;
  durationMs: number | null;
  items: ToolStepInput[];
}

function classifyTool(toolName: string): ToolStepCategory {
  const low = toolName.toLowerCase();
  if (low.includes('read') || low.includes('view')) return 'read';
  if (low.includes('search') || low.includes('grep') || low.includes('list') || low.includes('find')) {
    return 'search';
  }
  if (low.includes('edit') || low.includes('write') || low.includes('patch')) return 'edit';
  if (low.includes('run') || low.includes('exec') || low.includes('terminal') || low.includes('bash') || low.includes('command')) {
    return 'command';
  }
  return 'other';
}

function formatDurationSec(durationMs?: number): string | null {
  if (typeof durationMs !== 'number' || !Number.isFinite(durationMs) || durationMs < 0) {
    return null;
  }
  return `${(durationMs / 1000).toFixed(1)}s`;
}

function formatGroupLabel(kind: ToolStepCategory, items: readonly ToolStepInput[]): string {
  const first = items[0];
  if (!first) return '';

  if (kind === 'read') {
    if (items.length === 1) {
      const target = first.path ?? first.argsSummary ?? '1 file';
      return `Read ${fileBaseName(target) || target}`;
    }
    return `Read ${items.length} files`;
  }

  if (kind === 'search') {
    if (items.length === 1) {
      return `Searched ${first.argsSummary ?? first.path ?? 'workspace'}`;
    }
    return `Searched ${items.length} queries`;
  }

  if (kind === 'edit') {
    if (items.length === 1) {
      const target = first.path ?? first.argsSummary ?? '1 file';
      return `Edited ${fileBaseName(target) || target}`;
    }
    return `Edited ${items.length} files`;
  }

  if (kind === 'command') {
    const cmd = (first.command ?? first.argsSummary ?? first.tool).trim();
    const parts = [`Ran ${cmd}`];
    if (typeof first.failedCount === 'number') {
      parts.push(`${first.failedCount} failed`);
    } else if (typeof first.exitCode === 'number') {
      parts.push(first.exitCode === 0 ? '0 failed' : `exit ${first.exitCode}`);
    }
    const dur = formatDurationSec(first.durationMs);
    if (dur) parts.push(dur);
    return parts.join(' · ');
  }

  if (items.length === 1) {
    return first.summary ? `${first.tool} · ${first.summary}` : first.tool;
  }
  return `${first.tool} (${items.length})`;
}

export function summarizeToolSteps(steps: readonly ToolStepInput[]): ToolStepGroup[] {
  const groups: Array<{ kind: ToolStepCategory; items: ToolStepInput[] }> = [];

  for (const step of steps) {
    const kind = classifyTool(step.tool);
    const prev = groups[groups.length - 1];
    const canMerge =
      prev &&
      prev.kind === kind &&
      (kind === 'read' || kind === 'search' || kind === 'edit');
    if (canMerge) {
      prev.items.push(step);
    } else {
      groups.push({ kind, items: [step] });
    }
  }

  return groups.map((group, idx) => {
    const hasPending = group.items.some((s) => s.ok === undefined);
    const hasFail = group.items.some((s) => s.ok === false);
    const status: 'pending' | 'ok' | 'fail' = hasFail ? 'fail' : hasPending ? 'pending' : 'ok';
    const totalBytes = group.items.reduce((sum, s) => sum + (s.bytes ?? 0), 0);
    const durations = group.items
      .map((s) => s.durationMs)
      .filter((d): d is number => typeof d === 'number' && Number.isFinite(d));
    const durationMs =
      durations.length > 0 ? durations.reduce((sum, d) => sum + d, 0) : null;

    return {
      id: `${group.kind}-${group.items[0]?.callId ?? idx}`,
      kind: group.kind,
      label: formatGroupLabel(group.kind, group.items),
      count: group.items.length,
      status,
      totalBytes,
      durationMs,
      items: group.items,
    };
  });
}

export type CodeShortcutId =
  | 'quick-open'
  | 'search-files'
  | 'toggle-terminal'
  | 'focus-composer'
  | 'new-session'
  | 'save-file'
  | 'close-tab'
  | 'toggle-sidebar'
  | 'toggle-bottom'
  | 'approve-change';

export interface CodeShortcutSpec {
  id: CodeShortcutId;
  keys: string;
  description: string;
  scope: 'global' | 'editor' | 'agent' | 'terminal';
}

export const CODE_SHORTCUTS: readonly CodeShortcutSpec[] = [
  { id: 'quick-open', keys: 'Ctrl+P', description: 'Go to file', scope: 'global' },
  { id: 'search-files', keys: 'Ctrl+Shift+F', description: 'Search in files', scope: 'global' },
  { id: 'toggle-terminal', keys: 'Ctrl+`', description: 'Terminal', scope: 'terminal' },
  { id: 'focus-composer', keys: 'Ctrl+L', description: 'Focus composer', scope: 'agent' },
  { id: 'new-session', keys: 'Ctrl+N', description: 'New session', scope: 'agent' },
  { id: 'save-file', keys: 'Ctrl+S', description: 'Save', scope: 'editor' },
  { id: 'close-tab', keys: 'Ctrl+W', description: 'Close tab', scope: 'editor' },
  { id: 'toggle-sidebar', keys: 'Ctrl+B', description: 'Toggle side panel', scope: 'global' },
  { id: 'toggle-bottom', keys: 'Ctrl+J', description: 'Toggle bottom panel', scope: 'terminal' },
  { id: 'approve-change', keys: 'Ctrl+Enter', description: 'Approve focused change', scope: 'agent' },
] as const;

export interface ShortcutKeyInput {
  key: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  shiftKey?: boolean;
  altKey?: boolean;
}

export function matchCodeShortcut(ev: ShortcutKeyInput): CodeShortcutId | null {
  const mod = Boolean(ev.ctrlKey || ev.metaKey);
  if (!mod || ev.altKey) return null;
  const key = ev.key.toLowerCase();
  const shift = Boolean(ev.shiftKey);

  if (!shift && key === 'p') return 'quick-open';
  if (shift && key === 'f') return 'search-files';
  if (!shift && (key === '`' || key === '~')) return 'toggle-terminal';
  if (!shift && key === 'l') return 'focus-composer';
  if (!shift && key === 'n') return 'new-session';
  if (!shift && key === 's') return 'save-file';
  if (!shift && key === 'w') return 'close-tab';
  if (!shift && key === 'b') return 'toggle-sidebar';
  if (!shift && key === 'j') return 'toggle-bottom';
  if (!shift && key === 'enter') return 'approve-change';
  return null;
}

// ── Hierarchical Explorer Folder Tree ─────────────────────────────────────────

export interface ExplorerFolderNode {
  kind: 'folder';
  name: string;
  path: string;
  depth: number;
  children: ExplorerTreeNode[];
}

export interface ExplorerFileNode {
  kind: 'file';
  name: string;
  path: string;
  depth: number;
}

export type ExplorerTreeNode = ExplorerFolderNode | ExplorerFileNode;

export interface VisibleExplorerRow {
  node: ExplorerTreeNode;
  expanded: boolean;
}

interface MutableFolderBucket {
  name: string;
  path: string;
  folders: Map<string, MutableFolderBucket>;
  files: Map<string, string>;
}

function compareNamesAZ(a: string, b: string): number {
  const cmp = a.localeCompare(b, undefined, { sensitivity: 'base' });
  return cmp !== 0 ? cmp : a.localeCompare(b);
}

function finalizeBucket(bucket: MutableFolderBucket, depth: number): ExplorerTreeNode[] {
  const folderNodes: ExplorerFolderNode[] = [...bucket.folders.values()]
    .sort((a, b) => compareNamesAZ(a.name, b.name))
    .map((sub) => ({
      kind: 'folder',
      name: sub.name,
      path: sub.path,
      depth,
      children: finalizeBucket(sub, depth + 1),
    }));

  const fileNodes: ExplorerFileNode[] = [...bucket.files.entries()]
    .sort(([a], [b]) => compareNamesAZ(a, b))
    .map(([name, fullPath]) => ({
      kind: 'file',
      name,
      path: fullPath,
      depth,
    }));

  return [...folderNodes, ...fileNodes];
}

export function buildExplorerTree(
  files: readonly string[],
  filterQuery = '',
): ExplorerTreeNode[] {
  const q = filterQuery.trim().toLowerCase();
  const root: MutableFolderBucket = {
    name: '',
    path: '',
    folders: new Map(),
    files: new Map(),
  };

  for (const raw of files) {
    const clean = normalizeCodePath(raw).replace(/^\/+|\/+$/g, '');
    if (!clean) continue;
    if (q && !clean.toLowerCase().includes(q)) continue;

    const parts = clean.split('/').filter(Boolean);
    if (parts.length === 0) continue;

    let cur = root;
    for (let i = 0; i < parts.length - 1; i++) {
      const seg = parts[i];
      const folderPath = cur.path ? `${cur.path}/${seg}` : seg;
      let next = cur.folders.get(seg);
      if (!next) {
        next = { name: seg, path: folderPath, folders: new Map(), files: new Map() };
        cur.folders.set(seg, next);
      }
      cur = next;
    }

    const fileName = parts[parts.length - 1];
    cur.files.set(fileName, clean);
  }

  return finalizeBucket(root, 0);
}

export function flattenVisibleExplorerTree(
  nodes: readonly ExplorerTreeNode[],
  collapsedFolders: ReadonlySet<string>,
  forceExpandAll = false,
): VisibleExplorerRow[] {
  const rows: VisibleExplorerRow[] = [];

  const visit = (list: readonly ExplorerTreeNode[]) => {
    for (const node of list) {
      if (node.kind === 'folder') {
        const expanded = forceExpandAll || !collapsedFolders.has(node.path);
        rows.push({ node, expanded });
        if (expanded) {
          visit(node.children);
        }
      } else {
        rows.push({ node, expanded: false });
      }
    }
  };

  visit(nodes);
  return rows;
}

// ── Responsive Mode, Deduplicated Context Chips & Model Badge Helpers ─────────

export type CodeResponsiveMode = 'desktop' | 'side-overlay' | 'agent-drawer' | 'single-pane';
export type CodeSinglePaneView = 'explorer' | 'editor' | 'agent';

export function getCodeResponsiveMode(viewportWidth: number): CodeResponsiveMode {
  if (viewportWidth <= 760) return 'single-pane';
  if (viewportWidth <= 1024) return 'agent-drawer';
  if (viewportWidth <= 1280) return 'side-overlay';
  return 'desktop';
}

export interface MergedContextFileChip {
  path: string;
  pinned: boolean;
  mentioned: boolean;
}

export function mergeComposerContextFiles(
  pinnedFiles: readonly string[],
  mentionedFiles: readonly string[],
): MergedContextFileChip[] {
  const order: string[] = [];
  const map = new Map<string, MergedContextFileChip>();

  for (const raw of pinnedFiles) {
    const clean = normalizeCodePath(raw);
    if (!clean) continue;
    const existing = map.get(clean);
    if (existing) {
      existing.pinned = true;
    } else {
      const entry: MergedContextFileChip = { path: clean, pinned: true, mentioned: false };
      map.set(clean, entry);
      order.push(clean);
    }
  }

  for (const raw of mentionedFiles) {
    const clean = normalizeCodePath(raw);
    if (!clean) continue;
    const existing = map.get(clean);
    if (existing) {
      existing.mentioned = true;
    } else {
      const entry: MergedContextFileChip = { path: clean, pinned: false, mentioned: true };
      map.set(clean, entry);
      order.push(clean);
    }
  }

  return order.map((p) => map.get(p)!);
}

export function shortCodeModelDisplayName(id: string): string {
  const low = id.toLowerCase();
  if (low.includes('gemma')) {
    const size = low.match(/e\d+b|\d+b/)?.[0];
    return size ? `Gemma 4 ${size.toUpperCase()}` : 'Gemma 4';
  }
  if (low.includes('qwen2.5-coder')) {
    const size = low.match(/(\d+b)/)?.[1];
    return size ? `Qwen Coder ${size.toUpperCase()}` : 'Qwen Coder';
  }
  if (low.includes('qwen2.5-vl')) {
    const size = low.match(/(\d+b)/)?.[1];
    return size ? `Qwen VL ${size.toUpperCase()}` : 'Qwen VL';
  }
  if (low.includes('qwen2.5')) {
    const size = low.match(/(\d+b)/)?.[1];
    return size ? `Qwen 2.5 ${size.toUpperCase()}` : 'Qwen 2.5';
  }
  return id.split('/').pop() ?? id;
}

export function formatCodeModelBadge(options: {
  selectedModelId?: string | null;
  residentModelId?: string | null;
}): string {
  const selected = options.selectedModelId?.trim();
  const resident = options.residentModelId?.trim();
  if (selected) {
    return shortCodeModelDisplayName(selected);
  }
  if (resident) {
    return `Auto · ${shortCodeModelDisplayName(resident)}`;
  }
  return 'Auto';
}

// ── Multi-shell PTY tabs & Terminal Context ───────────────────────────────────

export const MAX_PTY_TABS = 3;
export const TERMINAL_CONTEXT_DEFAULT_LINES = 200;
export const TERMINAL_CONTEXT_DEFAULT_CHARS = 12000;

export interface CodePtyTab {
  ptyId: string;
  title: string;
  cwd: string;
  alive: boolean;
  exitCode: number | null;
}

export function canAddPtyTab(tabs: readonly unknown[]): boolean {
  return tabs.length < MAX_PTY_TABS;
}

export function nextPtyShellTitle(tabs: readonly Pick<CodePtyTab, 'title'>[]): string {
  const used = new Set(tabs.map((t) => t.title.trim()));
  for (let i = 1; i <= MAX_PTY_TABS + 1; i++) {
    const candidate = `Shell ${i}`;
    if (!used.has(candidate)) return candidate;
  }
  return `Shell ${tabs.length + 1}`;
}

export function formatTerminalContext(options: {
  selection?: string | null;
  bufferText?: string | null;
  cwd?: string | null;
  statusLabel?: string | null;
  maxLines?: number;
  maxChars?: number;
}): string {
  const maxLines = Math.max(1, options.maxLines ?? TERMINAL_CONTEXT_DEFAULT_LINES);
  const maxChars = Math.max(200, options.maxChars ?? TERMINAL_CONTEXT_DEFAULT_CHARS);
  const cleanSel = options.selection ? stripAnsi(options.selection).trim() : '';

  let body = cleanSel;
  if (!body && options.bufferText) {
    const cleanBuf = stripAnsi(options.bufferText);
    const lines = cleanBuf.split('\n');
    while (lines.length > 0 && lines[lines.length - 1].trim() === '') {
      lines.pop();
    }
    body = lines.slice(-maxLines).join('\n').trim();
  }
  if (!body) return '';

  const clipped =
    body.length > maxChars ? `…(truncated)\n${body.slice(-maxChars)}` : body;
  const cwdLabel = (options.cwd ?? '').trim() || 'workspace';
  const status = (options.statusLabel ?? '').trim();
  const header = status ? `${cwdLabel} · ${status}` : cwdLabel;
  return `Terminal output (${header}):\n\`\`\`text\n${clipped}\n\`\`\``;
}
