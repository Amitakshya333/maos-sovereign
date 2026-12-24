// Domain-agnostic helpers for Coworker Roster, clean thread titles, day grouping,
// relative times, path-to-chip extraction, and reply-first activity summaries.
import type { RingViewState } from './ringReducer';
import type {
  ActivitySummaryStep,
  AvatarGlyph,
  DomainModel,
  RingAgentInfo,
  RingRecipe,
  RingThreadSummary,
  ThreadFileItem,
} from './ringTypes';

export interface CoworkerProfile {
  id: string;
  name: string;
  role: string;
  avatar: string;
  avatarColor: string;
  avatarGlyph: AvatarGlyph;
  colorIndex: number;
  greeting: string;
  persona: string;
  skills: string[];
}

const DEFAULT_AVATAR_STYLE: Record<string, { color: string; glyph: AvatarGlyph }> = {
  lead: { color: 'teal', glyph: 'specialist' },
  analyst: { color: 'indigo', glyph: 'analyst' },
  monitor: { color: 'emerald', glyph: 'monitor' },
  writer: { color: 'amber', glyph: 'writer' },
  librarian: { color: 'sky', glyph: 'librarian' },
  engineer: { color: 'violet', glyph: 'specialist' },
};

const DEFAULT_ROLES: Record<string, { role: string; skills: string[]; greeting: string }> = {
  lead: {
    role: 'Front desk · routes work',
    skills: ['route', 'files', 'documents', 'mail'],
    greeting: 'Hi — tell me what you need done, or tag a coworker with @.',
  },
  analyst: {
    role: 'Analyses data and finds anomalies',
    skills: ['tables', 'metrics', 'compare', 'reports'],
    greeting: 'Ready to inspect tables, compare periods, and check anomalies.',
  },
  monitor: {
    role: 'Watches sources and runs routines',
    skills: ['watch', 'routines', 'alerts', 'status'],
    greeting: 'I track connected sources and scheduled checks. Want an update?',
  },
  writer: {
    role: 'Writes reports, summaries, and drafts',
    skills: ['docx', 'xlsx', 'summaries', 'email'],
    greeting: 'Tell me what to draft or compile — I verify every number before sending.',
  },
  librarian: {
    role: 'Finds and reads documents',
    skills: ['search', 'pdf', 'notes', 'citations'],
    greeting: 'Ask about any document or folder and I will read and cite it.',
  },
  engineer: {
    role: 'Technical checks and structured transforms',
    skills: ['extract', 'verify', 'files', 'archives'],
    greeting: 'Ready for structured extraction, file cleanup, or verification tasks.',
  },
};

function hashIndex(id: string): number {
  let h = 0;
  for (let i = 0; i < id.length; i++) {
    h = (h * 31 + id.charCodeAt(i)) >>> 0;
  }
  return h % 6;
}

function initialsFor(name: string, fallbackId: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length >= 2) {
    return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
  }
  if (parts.length === 1 && parts[0].length >= 2) {
    return parts[0].slice(0, 2).toUpperCase();
  }
  return fallbackId.slice(0, 2).toUpperCase() || 'CW';
}

export function buildCoworkerRoster(
  agents: RingAgentInfo[],
  domain: DomainModel | null,
): CoworkerProfile[] {
  const byId = new Map<string, CoworkerProfile>();

  const leadDef = DEFAULT_ROLES.lead;
  const leadStyle = DEFAULT_AVATAR_STYLE.lead;
  byId.set('lead', {
    id: 'lead',
    name: 'Ring',
    role: leadDef.role,
    avatar: 'RG',
    avatarColor: leadStyle.color,
    avatarGlyph: leadStyle.glyph,
    colorIndex: 0,
    greeting: leadDef.greeting,
    persona: 'Routes requests to the right coworker or handles quick tasks directly.',
    skills: leadDef.skills,
  });

  for (const a of agents) {
    const def = DEFAULT_ROLES[a.id] ?? {
      role: 'Specialist coworker',
      skills: ['search', 'read'],
      greeting: `Hi — I'm ${a.name}. Ask me anything in my area.`,
    };
    const style = DEFAULT_AVATAR_STYLE[a.id] ?? { color: 'teal', glyph: 'monogram' as AvatarGlyph };
    byId.set(a.id, {
      id: a.id,
      name: a.name,
      role: a.role?.trim() || def.role,
      avatar: a.avatar?.trim() || initialsFor(a.name, a.id),
      avatarColor: a.avatar_color?.trim() || style.color,
      avatarGlyph: a.avatar_glyph ?? style.glyph,
      colorIndex: hashIndex(a.id),
      greeting: a.greeting?.trim() || def.greeting,
      persona: a.persona?.trim() || def.role,
      skills: a.skills && a.skills.length > 0 ? a.skills : def.skills,
    });
  }

  for (const sc of domain?.suggested_coworkers ?? []) {
    const existing = byId.get(sc.id);
    const def = DEFAULT_ROLES[sc.role_template] ?? DEFAULT_ROLES.analyst;
    const style = DEFAULT_AVATAR_STYLE[sc.role_template] ?? { color: 'teal', glyph: 'specialist' as AvatarGlyph };
    if (existing) {
      byId.set(sc.id, {
        ...existing,
        name: sc.display_name || existing.name,
        greeting: sc.greeting || existing.greeting,
        persona: sc.persona || existing.persona,
      });
    } else {
      byId.set(sc.id, {
        id: sc.id,
        name: sc.display_name || sc.id,
        role: sc.persona || def.role,
        avatar: initialsFor(sc.display_name || sc.id, sc.id),
        avatarColor: style.color,
        avatarGlyph: style.glyph,
        colorIndex: hashIndex(sc.id),
        greeting: sc.greeting || def.greeting,
        persona: sc.persona || def.role,
        skills: def.skills,
      });
    }
  }

  // MAOS Dive (DV-05): synthetic roster entry so @Dive works in mentions.
  // Dive is not a bot persona; it drives the desktop (see dive/DiveIsland).
  if (!byId.has('dive')) {
    byId.set('dive', {
      id: 'dive',
      name: 'Dive',
      role: 'Desktop helper',
      avatar: 'DV',
      avatarColor: 'teal',
      avatarGlyph: 'specialist' as AvatarGlyph,
      colorIndex: hashIndex('dive'),
      greeting: 'Tell me what to do on this computer.',
      persona: 'Looks at the screen and carries out tasks step by step.',
      skills: ['look at the screen', 'click', 'type', 'scroll'],
    });
  }

  return [...byId.values()];
}

export function cleanThreadTitle(raw: string): string {
  let s = raw.trim();
  if (!s) return 'New conversation';

  // Strip @mention prefix if it starts the prompt
  s = s.replace(/^@[A-Za-z0-9_-]+\s+/, '');

  // Replace Windows/Unix/VPath full paths with basename
  s = s.replace(/[A-Za-z]:\\(?:[^\\/:*?"<>|\r\n]+\\)*([^\\/:*?"<>|\r\n\s]+)/g, '$1');
  s = s.replace(/(?:downloads|documents|desktop|workspace|artifact):\/(?:[^\s/]+\/)*([^\s/]+)/gi, '$1');
  s = s.replace(/\/(?:Users|home|var|tmp)\/(?:[^\s/]+\/)*([^\s/]+)/g, '$1');

  // Take first sentence or line
  const firstLine = s.split(/[\r\n]+/)[0] ?? s;
  const firstSentence = firstLine.split(/[.!?](?:\s|$)/)[0] ?? firstLine;

  let cleaned = firstSentence
    .replace(/^(?:please|can you|could you|would you|hi|hello|hey)\s+/i, '')
    .replace(/\s+/g, ' ')
    .trim();

  if (!cleaned) cleaned = 'New conversation';

  // Cap to ~6 words / 46 chars cleanly
  const words = cleaned.split(' ');
  if (words.length > 7) {
    cleaned = words.slice(0, 7).join(' ');
  }
  if (cleaned.length > 46) {
    cleaned = `${cleaned.slice(0, 45).trimEnd()}…`;
  }
  return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
}

export function formatDateSeparator(iso?: string | null): string {
  const ms = iso ? Date.parse(iso) : Date.now();
  const d = Number.isFinite(ms) ? new Date(ms) : new Date();
  const timeStr = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const bucket = dayBucketFor(d.toISOString());
  if (bucket === 'Today') return `Today ${timeStr}`;
  if (bucket === 'Yesterday') return `Yesterday ${timeStr}`;
  return `${d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })} ${timeStr}`;
}

export function formatRelativeTime(iso?: string | null): string {
  if (!iso) return '';
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return '';
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 45) return 'just now';
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m ago`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)}h ago`;
  const d = new Date(ms);
  const now = new Date();
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (
    d.getFullYear() === yesterday.getFullYear() &&
    d.getMonth() === yesterday.getMonth() &&
    d.getDate() === yesterday.getDate()
  ) {
    return 'Yesterday';
  }
  return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
}

export type DayBucket = 'Today' | 'Yesterday' | 'Earlier';

export function dayBucketFor(iso?: string | null): DayBucket {
  if (!iso) return 'Earlier';
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return 'Earlier';
  const d = new Date(ms);
  const now = new Date();
  const isSameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  if (isSameDay(d, now)) return 'Today';
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (isSameDay(d, yesterday)) return 'Yesterday';
  return 'Earlier';
}

export function groupThreadsByDay(
  threads: RingThreadSummary[],
  pinnedIds: Set<string>,
): Array<{ label: DayBucket; items: RingThreadSummary[] }> {
  const buckets: Record<DayBucket, RingThreadSummary[]> = {
    Today: [],
    Yesterday: [],
    Earlier: [],
  };
  const sorted = [...threads].sort((a, b) => {
    const ap = pinnedIds.has(a.thread_id) ? 1 : 0;
    const bp = pinnedIds.has(b.thread_id) ? 1 : 0;
    if (ap !== bp) return bp - ap;
    return Date.parse(b.updated_at || b.created_at) - Date.parse(a.updated_at || a.created_at);
  });
  for (const t of sorted) {
    buckets[dayBucketFor(t.updated_at || t.created_at)].push(t);
  }
  const order: DayBucket[] = ['Today', 'Yesterday', 'Earlier'];
  return order.filter((k) => buckets[k].length > 0).map((label) => ({ label, items: buckets[label] }));
}

export function buildSuggestionChips(
  coworker: CoworkerProfile,
  domain: DomainModel | null,
  recentFiles: ThreadFileItem[],
  recipes: RingRecipe[],
): string[] {
  const out: string[] = [];
  const pushUnique = (s: string) => {
    const trimmed = s.trim();
    if (trimmed && !out.includes(trimmed)) out.push(trimmed);
  };

  if (domain?.confirmed && domain.glossary) {
    const plural = domain.glossary.entity_plural || domain.glossary.entity_singular;
    if (plural) {
      pushUnique(`What changed across ${plural} today?`);
    }
    const metric = domain.metrics?.[0]?.name;
    if (metric && plural) {
      pushUnique(`Check ${metric} trends across ${plural}`);
    }
  }

  for (const f of recentFiles.slice(0, 2)) {
    pushUnique(`Summarize key points in ${f.name}`);
  }

  if (coworker.id === 'analyst') {
    pushUnique('Compare latest figures and highlight anomalies');
  } else if (coworker.id === 'librarian') {
    pushUnique('Find and summarize recent documents in Documents');
  } else if (coworker.id === 'writer') {
    pushUnique('Draft a concise status summary from recent files');
  } else if (coworker.id === 'monitor') {
    pushUnique('Show what changed since yesterday');
  }

  for (const r of recipes) {
    if (out.length >= 4) break;
    if (r.examples[0]) pushUnique(r.examples[0]);
  }

  // Deterministic neutral fallbacks (zero industry words)
  const fallbacks = [
    'What changed in my recent files today?',
    'Organize my Downloads into project folders',
    'Summarize the latest document I opened',
    'Check my recent messages for open action items',
  ];
  for (const fb of fallbacks) {
    if (out.length >= 4) break;
    pushUnique(fb);
  }
  return out.slice(0, 4);
}

const WIN_PATH_RE = /(?:"([A-Za-z]:\\[^"\r\n]+)"|([A-Za-z]:\\[^\s"'<>|]+))/g;
const VPATH_CHIP_RE = /\b((?:downloads|documents|desktop|workspace):\/[^\s"'<>|]+)/gi;

export function extractPathsFromText(raw: string): { paths: string[]; cleanedText: string } {
  const paths: string[] = [];
  let text = raw;

  const collect = (p: string) => {
    const trimmed = p.trim().replace(/[.,;:!?]+$/, '');
    if (trimmed && !paths.includes(trimmed)) paths.push(trimmed);
  };

  text = text.replace(WIN_PATH_RE, (_m, quoted: string | undefined, bare: string | undefined) => {
    collect(quoted ?? bare ?? '');
    return '';
  });
  text = text.replace(VPATH_CHIP_RE, (m) => {
    collect(m);
    return '';
  });

  return {
    paths,
    cleanedText: text.replace(/\s{2,}/g, ' ').trim(),
  };
}

export function displayNameForFilePath(p: string): string {
  const norm = p.replace(/\\/g, '/');
  const last = norm.split('/').pop() || p;
  return last;
}

const PLAIN_TOOL_LABELS: Record<string, string> = {
  write_file: 'Write a file',
  read_document: 'Read a document',
  ask_agent: 'Ask a coworker',
  run_sandbox: 'Run a command',
  code_run: 'Run code',
  code_edit: 'Edit code',
  search_files: 'Search files',
  list_files: 'List files',
  make_docx: 'Create a document',
  make_pptx: 'Create a presentation',
  make_xlsx: 'Create a spreadsheet',
  create_thread: 'Start a thread',
  send_message: 'Send a message',
};

export function plainToolLabel(tool: string): string {
  const known = PLAIN_TOOL_LABELS[tool];
  if (known) return known;
  const spaced = tool.replace(/_/g, ' ').trim();
  return spaced ? spaced.charAt(0).toUpperCase() + spaced.slice(1) : tool;
}

const JARGON_RE = /artifact:\/|\/art_[a-z]+_|\bcatalogue\b|\bsrtn\b/i;

export function plainStepLabel(raw: string | null | undefined, tool?: string): string {
  const text = (raw ?? '').trim();
  const fallback = tool ? plainToolLabel(tool) : 'Completed a step';
  if (!text) return fallback;
  if (tool && text.startsWith(`${tool}:`)) return plainToolLabel(tool);
  if (JARGON_RE.test(text)) return fallback;
  if (tool && text.includes(tool)) return plainToolLabel(tool);
  return text;
}

export function plainProgressText(text: string): string {
  const trimmed = text.trim();
  if (!trimmed) return trimmed;
  if (JARGON_RE.test(trimmed) || trimmed.startsWith('{')) return 'Working on the next step…';
  return trimmed.replace(/\b[a-z][a-z0-9]*_[a-z0-9_]+\b/g, (w) =>
    PLAIN_TOOL_LABELS[w] ? PLAIN_TOOL_LABELS[w].toLowerCase() : w.replace(/_/g, ' '),
  );
}

function plainStepErrorText(message: string): string {
  const scrubbed = plainProgressText(message);
  return scrubbed === 'Working on the next step…' ? 'This step did not complete.' : scrubbed;
}

export interface PlainActivityStep extends ActivitySummaryStep {
  error?: string;
}

export function buildPlainActivitySteps(state: RingViewState): {
  durationSecs: number;
  steps: PlainActivityStep[];
} {
  if (state.activity_summary) {
    return {
      durationSecs: Math.max(1, Math.round(state.activity_summary.duration_ms / 1000)),
      steps: state.activity_summary.steps.map((s) => {
        const rawError = (s as { error?: unknown }).error;
        const errorText =
          typeof rawError === 'string'
            ? rawError
            : rawError && typeof rawError === 'object'
              ? String((rawError as { message?: unknown }).message ?? '')
              : '';
        return {
          ...s,
          label: plainStepLabel(s.label),
          error: errorText ? plainStepErrorText(errorText) : undefined,
        };
      }),
    };
  }
  const steps: PlainActivityStep[] = [];
  if (state.plan?.steps) {
    for (const s of state.plan.steps) {
      if (s.status === 'pending' || s.status === 'skipped' || s.status === 'skipped_dry_run') continue;
      const cleanedTitle = s.title.replace(/\{\{[^}]+\}\}/g, '').trim();
      steps.push({
        step_id: s.id,
        label: cleanedTitle ? plainStepLabel(cleanedTitle, s.tool) : plainToolLabel(s.tool),
        ok: s.status === 'done',
        agent: s.agent,
        error: state.step_errors[s.id] ? plainStepErrorText(state.step_errors[s.id]) : undefined,
      });
    }
  }
  if (steps.length === 0) {
    for (const f of state.feed) {
      if (f.kind === 'tool') {
        steps.push({
          step_id: f.step_id,
          label: plainStepLabel(f.result_summary, f.name),
          ok: f.status === 'done',
          error: f.error ? plainStepErrorText(f.error) : undefined,
        });
      }
    }
  }
  const durationSecs = state.done ? Math.max(1, Math.round(state.done.duration_ms / 1000)) : 1;
  return { durationSecs, steps };
}

export interface MentionMatch {
  query: string;
  startIdx: number;
}

/**
 * Find an active `@query` mention token immediately before the cursor
 * (ignoring email addresses like `alice@plant.local`).
 */
export function extractMentionQuery(beforeCursor: string): MentionMatch | null {
  const m = /(?:^|\s)@([A-Za-z0-9_-]*)$/.exec(beforeCursor);
  if (!m) return null;
  const leadingSpace = m[0].startsWith('@') ? 0 : 1;
  return {
    query: m[1] ?? '',
    startIdx: beforeCursor.length - m[0].length + leadingSpace,
  };
}

/**
 * Filter coworkers for the `@` mention menu by prefix or substring (case-insensitive).
 * Prefix matches sort ahead of substring matches while keeping roster order within each tier.
 */
export function filterMentionRoster(
  roster: CoworkerProfile[],
  query: string,
): CoworkerProfile[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return roster;
  const prefixes: CoworkerProfile[] = [];
  const substrings: CoworkerProfile[] = [];
  for (const cw of roster) {
    const name = cw.name.toLowerCase();
    const id = cw.id.toLowerCase();
    if (name.startsWith(needle) || id.startsWith(needle)) {
      prefixes.push(cw);
    } else if (name.includes(needle) || id.includes(needle)) {
      substrings.push(cw);
    }
  }
  return [...prefixes, ...substrings];
}

/**
 * Extract the task body when a prompt explicitly targets `@Dive`
 * (so `@Dive ...` routes to the Dive panel instead of Ring chat).
 */
export function parseDiveMentionTask(prompt: string): string | null {
  const trimmed = prompt.trim();
  if (!trimmed) return null;
  const m = /^(?:(?:please|hey|hi|ask|tell)\s+)?@dive\b[\s,:-]*(?:to\s+)?(.*)$/i.exec(trimmed);
  if (!m) return null;
  return (m[1] ?? '').trim();
}

const CODER_MODEL_RE = /coder|codestral|starcoder|codegemma/i;

/** True when a model id smells code-tuned (weak at chat/tool-calling prose). */
export function isCoderModelId(modelId: string | null | undefined): boolean {
  if (!modelId || !modelId.trim()) return false;
  return CODER_MODEL_RE.test(modelId);
}

/**
 * Pick the best chat model id from a catalogue: a non-coder `reasoning`
 * model first, then an *-instruct/*-chat id, then any non-coder/non-vision
 * model. Returns null when only coder/vision models exist.
 */
export function findPreferredChatModelId(
  models: readonly { id: string; role?: string }[],
): string | null {
  const isCoder = (m: { id: string; role?: string }) =>
    m.role === 'code' || isCoderModelId(m.id);
  const reasoning = models.find((m) => !isCoder(m) && m.role === 'reasoning');
  if (reasoning) return reasoning.id;
  const instruct = models.find((m) => !isCoder(m) && /instruct|chat|general/i.test(m.id));
  if (instruct) return instruct.id;
  const fallback = models.find((m) => !isCoder(m) && m.role !== 'vision');
  return fallback ? fallback.id : null;
}
