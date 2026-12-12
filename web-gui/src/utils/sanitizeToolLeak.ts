// T-01 guardrail: hide leaked raw tool-call JSON in assistant prose.
// shortcut: balanced-brace scan, no full parser; upgrade if prose grows nested tool JSON.
const NOTE = 'Tool call could not be formatted cleanly.';

const KNOWN_TOOLS = new Set([
  'code_list',
  'code_search',
  'code_read',
  'code_edit',
  'code_run',
  'read_document',
  'write_file',
  'run_sandbox',
  'search_files',
  'read_file',
]);

function isToolObject(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('{')) return false;
  const candidates = [trimmed, trimmed.replace(/\\'/g, "'")];
  for (const c of candidates) {
    try {
      const v = JSON.parse(c) as { name?: unknown; arguments?: unknown; args?: unknown; parameters?: unknown };
      if (v && typeof v === 'object' && typeof v.name === 'string') {
        const hasArgs = 'arguments' in v || 'args' in v || 'parameters' in v;
        if (
          KNOWN_TOOLS.has(v.name) ||
          (hasArgs && /^[a-z][a-z0-9_]*_[a-z0-9_]+$/.test(v.name))
        ) {
          return true;
        }
      }
    } catch {
      // try lenient candidate
    }
  }
  return false;
}

function balancedSpans(text: string): Array<[number, number]> {
  const spans: Array<[number, number]> = [];
  let depth = 0;
  let start = -1;
  let inString = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (inString) {
      if (ch === '\\') i++;
      else if (ch === '"') inString = false;
      continue;
    }
    if (ch === '"') inString = true;
    else if (ch === '{') {
      if (depth === 0) start = i;
      depth++;
    } else if (ch === '}' && depth > 0) {
      depth--;
      if (depth === 0 && start >= 0) {
        spans.push([start, i + 1]);
        start = -1;
      }
    }
  }
  return spans;
}

export function sanitizeToolLeak(text: string): string {
  if (!text) return text;
  let out = text.replace(/```[^\n`]*\n([\s\S]*?)```/g, (whole, body: string) =>
    isToolObject(body) ? NOTE : whole,
  );
  // Mask remaining fenced code blocks so the bare-span scan below can never
  // mangle legitimate JSON/object literals inside prose code fences.
  const fences: string[] = [];
  out = out.replace(/```[^\n`]*\n[\s\S]*?```/g, (whole) => {
    fences.push(whole);
    return `\u0000FENCE${fences.length - 1}\u0000`;
  });
  const spans = balancedSpans(out);
  for (let i = spans.length - 1; i >= 0; i--) {
    const [s, e] = spans[i];
    if (isToolObject(out.slice(s, e))) {
      out = out.slice(0, s) + NOTE + out.slice(e);
    }
  }
  fences.forEach((fence, i) => {
    out = out.replace(`\u0000FENCE${i}\u0000`, () => fence);
  });
  return out.replace(/\n{3,}/g, '\n\n');
}
