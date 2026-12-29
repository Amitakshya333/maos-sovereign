import crypto from 'node:crypto';
import http from 'node:http';

const PORT = Number(process.env.PORT ?? 7341);
const HOST = process.env.HOST ?? '127.0.0.1';
const TOKEN = process.env.MOCK_TOKEN ?? 'demo-token';
const ALLOW_LAN = process.env.ALLOW_LAN === '1';

const BOTS = [
  {
    id: 'lead',
    name: 'Ring Lead',
    description: 'Auto-routes tasks by intent and coordinates deliverables.',
    model_role: 'reasoning',
    tools: [
      'kb_search',
      'read_file',
      'write_file',
      'run_sandbox',
      'make_xlsx',
      'make_docx',
      'make_pptx',
      'verify_calculation',
    ],
  },
  {
    id: 'analyst',
    name: 'Plant Analyst',
    description: 'Cross-checks inspection logs, OCR outputs, and SOP thresholds with verified calculations.',
    model_role: 'reasoning',
    tools: ['kb_search', 'read_file', 'run_sandbox', 'make_xlsx', 'verify_calculation'],
  },
  {
    id: 'engineer',
    name: 'Systems Engineer',
    description: 'Writes and executes isolated diagnostic scripts, data transforms, and engineering checks.',
    model_role: 'code',
    tools: ['kb_search', 'read_file', 'write_file', 'run_sandbox', 'make_xlsx', 'verify_calculation'],
  },
  {
    id: 'doc-writer',
    name: 'Doc Writer',
    description: 'Produces xlsx workbooks with charts, docx approval notes, and pptx briefs.',
    model_role: 'reasoning',
    tools: ['kb_search', 'read_file', 'write_file', 'make_xlsx', 'make_docx', 'make_pptx'],
  },
  {
    id: 'inspector',
    name: 'Visual Inspector',
    description: 'Inspects P&ID drawings, scanned logs, and equipment photos using on-device vision.',
    model_role: 'vision',
    tools: ['kb_search', 'read_file', 'verify_calculation'],
  },
];

const KB_DOCS = [
  {
    doc_id: 'doc_sop_p12',
    chunk_id: 'chk_1',
    text: 'Pump P-12 normal bearing vibration <= 4.5 mm/s RMS; alarm >= 7.1 mm/s; trip >= 11.2 mm/s per SOP-P12-REV4.',
    score: 0.048,
    source_path: 'demo/industrial/sop_pump_p12_monitoring.md',
    page: 1,
    requires_review: false,
  },
  {
    doc_id: 'doc_scan_p12',
    chunk_id: 'chk_2',
    text: 'Inspection scan OCR: Bearing DE peak velocity measured 8.4 mm/s during 14:30 run; recommend seal check.',
    score: 0.039,
    source_path: 'demo/industrial/pump_p12_inspection_scan.png',
    page: 1,
    requires_review: true,
  },
];

const ARTIFACTS = new Map([
  [
    'art_p12_mock',
    {
      id: 'art_p12_mock',
      kind: 'text',
      filename: 'p12_vibration_summary.txt',
      path: 'artifacts/p12_vibration_summary.txt',
      body: 'MAOS Sovereign Mock Deliverable\nPump: P-12\nMeasured Vibration: 8.4 mm/s RMS (Alarm >= 7.1 mm/s)\nAction: Schedule bearing inspection.\n',
    },
  ],
  [
    'art_invoices_xlsx',
    {
      id: 'art_invoices_xlsx',
      kind: 'xlsx',
      filename: 'invoices.xlsx',
      path: 'artifacts/invoices.xlsx',
      body: 'MAOS Sovereign Mock xlsx\ninvoice totals placeholder\n',
    },
  ],
]);

const PENDING_APPROVALS = new Map();
const AUDIT_LOG = [
  {
    seq: 1,
    ts: '2026-11-25T03:00:00Z',
    event: { kind: 'daemon_started', mode: 'mock', bind: `${HOST}:${PORT}` },
    prev_hash: '0'.repeat(64),
    hash: crypto.createHash('sha256').update('mock-init-1').digest('hex'),
  },
];

function appendAudit(event) {
  const prev = AUDIT_LOG[AUDIT_LOG.length - 1];
  const seq = prev.seq + 1;
  const ts = new Date().toISOString();
  const hash = crypto
    .createHash('sha256')
    .update(`${prev.hash}|${seq}|${ts}|${JSON.stringify(event)}`)
    .digest('hex');
  const entry = { seq, ts, event, prev_hash: prev.hash, hash };
  AUDIT_LOG.push(entry);
  return entry;
}

function isLoopbackHostHeader(value) {
  if (!value) return false;
  return /^(127\.0\.0\.1|localhost|\[::1\])(:\d+)?$/i.test(String(value).trim());
}

function isAllowedOrigin(origin) {
  const trimmed = String(origin).trim();
  return (
    /^https?:\/\/(127\.0\.0\.1|localhost|\[::1\])(:\d+)?$/i.test(trimmed) ||
    /^tauri:\/\/localhost$/i.test(trimmed) ||
    /^https?:\/\/tauri\.localhost(:\d+)?$/i.test(trimmed)
  );
}

function checkSecurity(req, res, requireAuth) {
  if (!ALLOW_LAN) {
    if (!isLoopbackHostHeader(req.headers.host)) {
      res.writeHead(403, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: 'forbidden_host' }));
      return false;
    }
    const origin = req.headers.origin;
    if (origin !== undefined && !isAllowedOrigin(origin)) {
      res.writeHead(403, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: 'forbidden_origin' }));
      return false;
    }
  }

  if (requireAuth) {
    const auth = req.headers.authorization ?? '';
    if (auth !== `Bearer ${TOKEN}`) {
      res.writeHead(401, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: 'unauthorized' }));
      return false;
    }
  }
  return true;
}

function sendJson(res, status, data) {
  res.writeHead(status, { 'Content-Type': 'application/json' });
  res.end(JSON.stringify(data));
}

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      try {
        resolve(chunks.length ? JSON.parse(Buffer.concat(chunks).toString('utf8')) : {});
      } catch (err) {
        reject(err);
      }
    });
    req.on('error', reject);
  });
}

function writeSse(res, event, data) {
  res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
}

function parseRequestUrl(req) {
  const raw = req.url ?? '/';
  if (raw.startsWith('//')) return null;
  try {
    return new URL(raw, `http://${HOST}:${PORT}`);
  } catch {
    return null;
  }
}

function safeDecodeParam(value) {
  try {
    return decodeURIComponent(value);
  } catch {
    return null;
  }
}

// --- Ring mock state and scripted timeline (RING-05, GUI.md G9) ---
const RING_RUNS = new Map();
const RING_UNDONE = new Set();
const RING_GAP_MS = 600;

const RING_JOURNALS = [
  {
    journal_id: 'jr_8812aa90c3de',
    run_id: 'rr_000000000001',
    kind: 'file_ops',
    label: 'Moved 14 files into 3 folders',
    op_count: 14,
    created_at: '2026-12-02T09:10:00Z',
    expires_at: '2026-12-16T09:10:00Z',
  },
];

const RING_MEMORY = [
  {
    id: 1,
    kind: 'fact',
    key: 'supervisor',
    value: 'Priya Nair',
    source_run_id: 'rr_000000000001',
    updated_at: '2026-12-02T09:10:00Z',
  },
];

const RING_CONTACTS = [
  { id: 1, name: 'Priya Nair', email: 'priya.nair@workspace.local', role: 'Lead', source: 'mock' },
];

const RING_ROUTINES = [
  {
    id: 'rt_morning_check',
    user_id: 'local:mock',
    title_sentence: 'Morning folder check',
    bot_id: 'monitor',
    trigger_kind: 'schedule',
    schedule: 'weekdays 08:30',
    recipe_id: 'file_organize',
    mode: 'tell',
    quiet_hours: '22:00-07:00',
    missed_policy: 'skip',
    overlap_policy: 'skip',
    run_location: 'thread',
    enabled: true,
    fail_count: 0,
    last_status: 'done',
    last_run_at: new Date(Date.now() - 3600_000).toISOString(),
    next_run_at: new Date(Date.now() + 72000_000).toISOString(),
  },
  {
    id: 'rt_weekly_digest',
    user_id: 'local:mock',
    title_sentence: 'Weekly summary draft',
    bot_id: 'writer',
    trigger_kind: 'schedule',
    schedule: 'fridays 16:00',
    recipe_id: 'email_summary',
    mode: 'act',
    quiet_hours: '21:00-08:00',
    missed_policy: 'run_once',
    overlap_policy: 'wait',
    run_location: 'thread',
    enabled: true,
    fail_count: 0,
    last_status: 'needs_attention',
    last_run_at: new Date(Date.now() - 7200_000).toISOString(),
    next_run_at: new Date(Date.now() + 172800_000).toISOString(),
  },
  {
    id: 'rt_budget_variance',
    user_id: 'local:mock',
    title_sentence: 'Compare Wednesday budget variance',
    bot_id: 'analyst',
    trigger_kind: 'schedule',
    schedule: 'wednesdays 09:00',
    recipe_id: 'budget_compare',
    mode: 'tell',
    quiet_hours: '22:00-07:00',
    missed_policy: 'run_once',
    overlap_policy: 'skip',
    run_location: 'main',
    enabled: true,
    fail_count: 0,
    last_status: 'queued',
    last_run_at: new Date(Date.now() - 86400_000).toISOString(),
    next_run_at: new Date(Date.now() + 43200_000).toISOString(),
  },
];

const ROUTINE_RUNS_V2 = [
  {
    id: 'rrn_morning_01',
    routine_id: 'rt_morning_check',
    run_id: 'rr_cw_today_01',
    triggered_at: new Date(Date.now() - 3600_000).toISOString(),
    finished_at: new Date(Date.now() - 3560_000).toISOString(),
    gate_outcome: 'ran',
    notify_outcome: 'notified',
    status: 'completed',
    summary: 'Scanned Downloads with zero conflicts and indexed 2 new documents.',
    error: null,
  },
  {
    id: 'rrn_weekly_01',
    routine_id: 'rt_weekly_digest',
    run_id: 'rr_cw_email_01',
    triggered_at: new Date(Date.now() - 7200_000).toISOString(),
    finished_at: null,
    gate_outcome: 'ran',
    notify_outcome: 'pending_approval',
    status: 'needs_attention',
    summary: 'Prepared weekly email draft for Priya Nair; waiting on Send approval.',
    error: null,
  },
  {
    id: 'rrn_budget_01',
    routine_id: 'rt_budget_variance',
    run_id: null,
    triggered_at: new Date(Date.now() - 86400_000).toISOString(),
    finished_at: new Date(Date.now() - 86380_000).toISOString(),
    gate_outcome: 'quiet_hours_skip',
    notify_outcome: 'dropped_normal',
    status: 'skipped',
    summary: 'Skipped during quiet hours (22:00-07:00).',
    error: null,
  },
];

// --- CW-12 Vault Sources, Discovery & Scoped Company Vault (CONTRACTS.md 5.1, 5.2) ---
const VAULT_SOURCES_V2 = [
  {
    source_id: 'src_ops_docs',
    kind: 'folder',
    location: 'documents:/Operations',
    scope: 'operations',
    labels: ['schedule', 'projects'],
    clearance: 'internal',
    retention_days: 90,
    enabled: true,
    last_polled_at: new Date(Date.now() - 180_000).toISOString(),
  },
  {
    source_id: 'src_finance_sheets',
    kind: 'drop_folder',
    location: 'documents:/Finance',
    scope: 'finance',
    labels: ['finance', 'budgets'],
    clearance: 'confidential',
    retention_days: 180,
    enabled: true,
    last_polled_at: new Date(Date.now() - 600_000).toISOString(),
  },
];

let DISCOVERY_STATE_V2 = {
  has_domain: true,
  confirmed: false,
  sources_profiled: 2,
  domain: null,
};

const TODAY_DATE = new Date().toISOString().slice(0, 10);
const YESTERDAY_DATE = new Date(Date.now() - 86400_000).toISOString().slice(0, 10);

const VAULT_NOTES_V2 = [
  {
    path: `operations/daily/${TODAY_DATE}.md`,
    title: `Operations Digest — ${TODAY_DATE}`,
    scope: 'operations',
    kind: 'daily',
    clearance: 'internal',
    date: TODAY_DATE,
    anomaly_count: 1,
    tags: ['daily', 'operations', 'budget'],
    content_md: `# Operations Digest (${TODAY_DATE})\n\nAll recurring schedules stayed on pace today except [[operations/entities/project-atlas]] travel spend.\n\n## Highlights\n- Total Q3 spending sits **4.2% under baseline** across 3 cost centers (see [[finance/quarterly-budget]]).\n- Overnight folder ingest indexed 2 vendor statements cleanly.\n- Contractor review scheduled with [[operations/topics/vendor-onboarding]].\n`,
  },
  {
    path: `operations/daily/${YESTERDAY_DATE}.md`,
    title: `Operations Digest — ${YESTERDAY_DATE}`,
    scope: 'operations',
    kind: 'daily',
    clearance: 'internal',
    date: YESTERDAY_DATE,
    anomaly_count: 0,
    tags: ['daily', 'operations'],
    content_md: `# Operations Digest (${YESTERDAY_DATE})\n\nRoutine file organization completed without conflicts.\n\n- Linked review: [[operations/entities/project-atlas]].\n- Preparation for [[finance/quarterly-budget]] weekly check.\n`,
  },
  {
    path: 'operations/entities/project-atlas.md',
    title: 'Project Atlas',
    scope: 'operations',
    kind: 'entity',
    clearance: 'internal',
    date: null,
    anomaly_count: 0,
    tags: ['projects', 'atlas', 'operations'],
    content_md: `# Project Atlas\n\nActive cross-team milestone tracker maintained by Analyst and Writer.\n\n## Current State\n- Lead reviewer: Priya Nair\n- Monthly deliverables stored under [[operations/topics/vendor-onboarding]].\n- Budget reference: [[finance/quarterly-budget]].\n`,
  },
  {
    path: 'operations/topics/vendor-onboarding.md',
    title: 'Vendor Onboarding Checklist',
    scope: 'operations',
    kind: 'topic',
    clearance: 'internal',
    date: null,
    anomaly_count: 0,
    tags: ['vendors', 'onboarding', 'operations'],
    content_md: `# Vendor Onboarding Checklist\n\n1. Verify signed agreement and tax registration.\n2. Confirm invoice payment window (14 days net).\n3. Link active engagements back to [[operations/entities/project-atlas]].\n`,
  },
  {
    path: 'finance/quarterly-budget.md',
    title: 'Q3 Quarterly Budget',
    scope: 'finance',
    kind: 'topic',
    clearance: 'confidential',
    date: null,
    anomaly_count: 1,
    tags: ['finance', 'budget', 'q3'],
    content_md: `# Q3 Quarterly Budget\n\nSigned baseline workbook compared weekly on Wednesdays.\n\n- Overall variance: **-4.2%** under July baseline.\n- Travel & training flagged 1 item on [[operations/daily/${TODAY_DATE}]].\n- Entity alignment: [[operations/entities/project-atlas]].\n`,
  },
  {
    path: 'finance/restricted-compensation.md',
    title: 'Executive Compensation Ledger (Restricted)',
    scope: 'finance',
    kind: 'topic',
    clearance: 'restricted',
    date: null,
    anomaly_count: 0,
    tags: ['restricted', 'compensation'],
    content_md: `# Restricted Compensation\n\nRestricted confidential personnel ledger referencing [[finance/quarterly-budget]].\n`,
  },
];

const CLEARANCE_RANK = { public: 0, internal: 1, confidential: 2, restricted: 3 };

function extractWikiLinks(md) {
  const links = [];
  const re = /\[\[([^\]]+)\]\]/g;
  let m;
  while ((m = re.exec(md)) !== null) {
    const clean = m[1].split('|')[0].trim();
    const full = clean.endsWith('.md') ? clean : `${clean}.md`;
    if (!links.includes(full)) links.push(full);
  }
  return links;
}

function visibleVaultNotes(maxClearance = 'confidential', scopeFilter = '') {
  const rank = CLEARANCE_RANK[maxClearance] ?? 2;
  return VAULT_NOTES_V2.filter((n) => {
    if ((CLEARANCE_RANK[n.clearance] ?? 1) > rank) return false;
    if (scopeFilter && n.scope !== scopeFilter) return false;
    return true;
  });
}

const RING_THREAD_FILES = new Map();

// --- CW-06 Memory v2 & Inbox v2 state (CONTRACTS.md 5.4 & 5.5, A6, A8) ---
const ABOUT_ME_CAP = 1400;
const COWORKER_MEMORY_CAP = 2400;

const ABOUT_ME_V2 = [
  {
    id: 101,
    category: 'style',
    key: 'tone',
    value: 'Short paragraphs, lead with the conclusion, cite exact numbers.',
    source_run_id: 'rr_cw_today_01',
    confidence: 0.95,
    tainted: false,
    updated_at: '2026-12-06T08:15:00Z',
  },
  {
    id: 102,
    category: 'workflow',
    key: 'digest',
    value: 'Daily morning summary at 08:30 local time on weekdays.',
    source_run_id: 'rr_cw_today_01',
    confidence: 0.92,
    tainted: false,
    updated_at: '2026-12-06T08:15:00Z',
  },
];

const COWORKER_MEMORY_V2 = [
  {
    id: 'mem_1',
    bot_id: 'analyst',
    kind: 'preference',
    key: 'comparison_format',
    value: 'Present budget comparisons in a compact Markdown table with delta %.',
    inclusion: 'always',
    quote: 'Always show a delta % column next to budget variance.',
    source_run_id: 'rr_cw_today_01',
    updated_at: '2026-12-07T09:10:00Z',
  },
  {
    id: 'mem_2',
    bot_id: 'analyst',
    kind: 'fact',
    key: 'fiscal_baseline',
    value: 'Compare Q3 categories against the signed July baseline workbook.',
    inclusion: 'always',
    quote: 'Use the July baseline for Q3 variance.',
    source_run_id: 'rr_cw_today_01',
    updated_at: '2026-12-07T09:12:00Z',
  },
  {
    id: 'mem_3',
    bot_id: 'analyst',
    kind: 'fact',
    key: 'vendor_review',
    value: 'Highlight vendor invoices over 14 days when drafting monthly notes.',
    inclusion: 'relevant',
    quote: null,
    source_run_id: 'rr_cw_today_01',
    updated_at: '2026-12-06T14:20:00Z',
  },
  {
    id: 'mem_4',
    bot_id: 'lead',
    kind: 'fact',
    key: 'reviewer',
    value: 'Priya Nair reviews weekly summary drafts before external send.',
    inclusion: 'always',
    quote: null,
    source_run_id: 'rr_000000000001',
    updated_at: '2026-12-05T11:00:00Z',
  },
  {
    id: 'mem_5',
    bot_id: 'writer',
    kind: 'preference',
    key: 'subject_style',
    value: 'Keep email subjects concise without internal reference codes.',
    inclusion: 'relevant',
    quote: null,
    source_run_id: 'rr_cw_today_01',
    updated_at: '2026-12-05T16:30:00Z',
  },
];

const MEMORY_JOURNAL_V2 = [
  {
    journal_id: 'mj_seed_1',
    target_kind: 'memory',
    bot_id: 'analyst',
    item_key: 'table_format',
    op: 'add',
    before_json: null,
    after_json: JSON.stringify({
      key: 'table_format',
      value: 'Present budget comparisons in a compact Markdown table with delta %.',
    }),
    source_run_id: null,
    tainted: false,
    undone: false,
    created_at: new Date(Date.now() - 45 * 60_000).toISOString(),
    undone_at: null,
    snapshot: null,
  },
];

let memoryV2NextId = 10;

function computeMemoryStats(botId) {
  const aboutMeChars = ABOUT_ME_V2.reduce((sum, it) => sum + (it.value?.length ?? 0), 0);
  const relevantRows = botId ? COWORKER_MEMORY_V2.filter((m) => m.bot_id === botId) : COWORKER_MEMORY_V2;
  const coworkerChars = relevantRows.reduce((sum, it) => sum + (it.value?.length ?? 0), 0);
  return {
    about_me_chars: aboutMeChars,
    about_me_cap: ABOUT_ME_CAP,
    coworker_chars: coworkerChars,
    coworker_cap: COWORKER_MEMORY_CAP,
  };
}

const INBOX_ITEMS_V2 = [
  {
    item_id: 'inb_email_01',
    tab: 'needs_you',
    source: 'routine',
    thread_id: 'th_cw_today_01',
    run_id: 'rr_cw_email_01',
    routine_id: 'rt_weekly_digest',
    card_id: 'crd_email_send_01',
    title: 'Send weekly summary to Priya Nair',
    summary: 'Draft prepared with 3 verified budget metrics and November attachment.',
    ref_json: {
      bot_id: 'writer',
      tier: 'strict',
      is_routine: true,
      expires_at: new Date(Date.now() + 24 * 3600_000).toISOString(),
      card_kind: 'approval',
      card_status: 'pending',
      preview: {
        kind: 'email',
        draft_id: 'dr_weekly_01',
        from: 'ring@workspace.local',
        to: ['priya.nair@workspace.local'],
        cc: [],
        subject: 'Weekly budget & milestone summary',
        body: 'Hello Priya,\n\nTotal spend is 4.2% under baseline across 3 categories. The workbook is attached for review.\n\nBest,\nMaya',
        attachments: [{ name: 'Q3_Budget_Summary.xlsx', size: 14280, sha256: '3fa9c2d41b07', source: 'documents:/Q3_Budget_Summary.xlsx' }],
        policy: { ok: true, violations: [] },
        verifier: { ok: true, unsupported: [] },
        redaction_findings: [],
        send_delay_secs: 10,
        editable: ['subject', 'body'],
      },
    },
    read_at: null,
    resolved_at: null,
    created_at: new Date(Date.now() - 8 * 60_000).toISOString(),
  },
  {
    item_id: 'inb_fileops_02',
    tab: 'needs_you',
    source: 'run',
    thread_id: 'th_cw_today_01',
    run_id: 'rr_cw_today_01',
    card_id: 'crd_file_move_02',
    title: 'Organize 5 downloaded PDFs into Documents/Reports',
    summary: 'Interactive approval waits for your decision unless this run cancels.',
    ref_json: {
      bot_id: 'lead',
      tier: 'confirm',
      is_routine: false,
      expires_at: null,
      card_kind: 'approval',
      card_status: 'pending',
      preview: {
        kind: 'file_ops',
        journal_id: 'jr_move_preview_02',
        counts: { move: 5, mkdir: 1, conflicts: 0, skipped: 0 },
        ops: [
          { idx: 0, op: 'mkdir', to: 'documents:/Reports/2026', conflict: null },
          { idx: 1, op: 'move', from: 'downloads:/November_Summary.pdf', to: 'documents:/Reports/2026/November_Summary.pdf', conflict: null },
          { idx: 2, op: 'move', from: 'downloads:/Invoice_402.pdf', to: 'documents:/Reports/2026/Invoice_402.pdf', conflict: null },
        ],
        truncated: false,
      },
    },
    read_at: null,
    resolved_at: null,
    created_at: new Date(Date.now() - 15 * 60_000).toISOString(),
  },
  {
    item_id: 'inb_question_03',
    tab: 'needs_you',
    source: 'run',
    thread_id: 'th_cw_today_01',
    run_id: 'rr_cw_q_03',
    card_id: 'crd_q_03',
    title: 'Include contractor invoices in Q4 rollup?',
    summary: 'Two contractor PDFs matched the November folder scan.',
    ref_json: {
      bot_id: 'analyst',
      tier: 'ask',
      is_routine: false,
      expires_at: null,
      card_kind: 'question',
      card_status: 'pending',
    },
    read_at: null,
    resolved_at: null,
    created_at: new Date(Date.now() - 25 * 60_000).toISOString(),
  },
  {
    item_id: 'inb_working_04',
    tab: 'fyi',
    source: 'routine',
    routine_id: 'rt_morning_check',
    title: 'Morning folder check is running',
    summary: 'Scanning Downloads for new reports matching your baseline rule.',
    ref_json: {
      bot_id: 'monitor',
      bucket: 'working',
      card_status: 'working',
    },
    read_at: new Date(Date.now() - 2 * 60_000).toISOString(),
    resolved_at: null,
    created_at: new Date(Date.now() - 3 * 60_000).toISOString(),
  },
  {
    item_id: 'inb_waiting_05',
    tab: 'fyi',
    source: 'routine',
    routine_id: 'rt_weekly_digest',
    title: 'Friday summary scheduled at 16:00',
    summary: 'Waiting for next scheduled window; quiet hours 21:00–08:00.',
    ref_json: {
      bot_id: 'writer',
      bucket: 'waiting',
      card_status: 'waiting',
    },
    read_at: new Date(Date.now() - 60 * 60_000).toISOString(),
    resolved_at: null,
    created_at: new Date(Date.now() - 90 * 60_000).toISOString(),
  },
  {
    item_id: 'inb_done_06',
    tab: 'done',
    source: 'run',
    thread_id: 'th_cw_today_01',
    run_id: 'rr_cw_today_01',
    title: 'Compared Q3 budget against baseline',
    summary: '4.2% under baseline across 3 categories; saved Q3_Budget_Summary.xlsx.',
    ref_json: {
      bot_id: 'analyst',
      card_status: 'resolved',
      resolution: 'completed',
    },
    read_at: new Date(Date.now() - 12 * 60_000).toISOString(),
    resolved_at: new Date(Date.now() - 12 * 60_000).toISOString(),
    created_at: new Date(Date.now() - 18 * 60_000).toISOString(),
  },
];

function computeInboxCounts() {
  return {
    needs_you: INBOX_ITEMS_V2.filter((i) => i.tab === 'needs_you').length,
    fyi: INBOX_ITEMS_V2.filter((i) => i.tab === 'fyi').length,
    done: INBOX_ITEMS_V2.filter((i) => i.tab === 'done').length,
  };
}

function seedMockRuns() {
  const now = Date.now();
  const todayIso = new Date(now - 12 * 60_000).toISOString();
  const yesterdayIso = new Date(now - 26 * 3600_000).toISOString();
  const earlierIso = '2026-12-02T09:10:00Z';

  const makeCompleted = (opts) => {
    const run = {
      run_id: opts.run_id,
      thread_id: opts.thread_id,
      turn_index: 0,
      bot_id: opts.bot_id,
      prompt: opts.prompt,
      fail: false,
      interrupt: false,
      summarize: false,
      recipe: 'file_organize',
      status: 'completed',
      created_at: opts.ts,
      finished_at: opts.ts,
      summary: opts.summary,
      plan: opts.plan,
      events: [],
      seq: 0,
      waiters: new Set(),
      waiter: null,
      pending: null,
      journals: opts.journals ?? [],
      cancelled: false,
      denied: [],
      terminal: true,
    };
    let seq = 0;
    const push = (name, data) => {
      run.events.push({ seq: ++seq, name, data: { run_id: run.run_id, ...data } });
    };
    push('run_started', {
      user: 'local:mock',
      client: 'gui',
      prompt: run.prompt,
      mode: 'run',
      ts: opts.ts,
      thread_id: opts.thread_id,
      turn_index: 0,
    });
    if (opts.plan) push('plan', { plan: opts.plan });
    if (opts.delegation) push('delegation', opts.delegation);
    for (const st of opts.steps ?? []) {
      push('step_started', {
        step_id: st.step_id,
        tool: st.tool,
        title: st.label,
        agent_path: ['lead', opts.bot_id],
        attempt: 1,
      });
      push('step_result', {
        step_id: st.step_id,
        status: st.ok ? 'done' : 'failed',
        summary: st.label,
        output_preview: st.label,
        artifacts: [],
        taint_added: [],
        duration_ms: 420,
        error: null,
      });
    }
    for (const art of opts.artifacts ?? []) {
      push('artifact', art);
    }
    if (opts.files) {
      push('thread_files', { thread_id: opts.thread_id, files: opts.files });
      RING_THREAD_FILES.set(opts.thread_id, opts.files);
    }
    push('reply', {
      thread_id: opts.thread_id,
      bot_id: opts.bot_id,
      text_md: opts.reply_md,
      citations: opts.citations ?? [],
    });
    push('activity_summary', {
      duration_ms: opts.duration_ms ?? 3200,
      steps: opts.steps ?? [],
      tools_used: (opts.steps ?? []).length,
      on_device: true,
    });
    if (opts.memory_changed) {
      push('memory_changed', opts.memory_changed);
    }
    push('done', {
      status: 'completed',
      summary: opts.summary,
      model_used: 'gemma4:e2b (local)',
      audit_seq: 14,
      remaining: [],
      undo: (opts.journals ?? []).map((j) => j.journal_id),
      duration_ms: opts.duration_ms ?? 3200,
      model_calls: 2,
      usage: { input_tokens: 610, output_tokens: 185, total_tokens: 795 },
    });
    run.seq = seq;
    RING_RUNS.set(run.run_id, run);
  };

  makeCompleted({
    run_id: 'rr_000000000001',
    thread_id: 'th_cw_earl_01',
    bot_id: 'writer',
    ts: earlierIso,
    prompt: '@Writer Draft a concise status note for Friday sync',
    summary: 'Drafted Friday status note covering milestones and open questions.',
    reply_md: 'Here is a crisp draft for Friday’s sync:\n\n1. Budget check complete — operating costs 4.2% under target.\n2. Downloads archive sorted into project folders.\n3. Two open follow-ups scheduled for next week.',
    steps: [
      { step_id: 's1', tool: 'read_file', label: 'Gathered highlights from recent workspace notes', ok: true, agent: 'writer' },
      { step_id: 's2', tool: 'draft', label: 'Drafted 3-bullet status summary', ok: true, agent: 'writer' },
    ],
    duration_ms: 2100,
  });

  makeCompleted({
    run_id: 'rr_cw_yest_01',
    thread_id: 'th_cw_yest_01',
    bot_id: 'lead',
    ts: yesterdayIso,
    prompt: 'Organize my Downloads into project folders',
    summary: 'Moved 14 files into 3 project folders.',
    reply_md: 'Sorted **14 files** from Downloads into 3 folders (`Projects`, `Receipts`, and `Reference`). You can undo this anytime from the list on the right.',
    files: [
      { vpath: 'desktop:/Projects/Summary_2026.md', name: 'Summary_2026.md', kind: 'md', role: 'produced', char_count: 640 },
    ],
    steps: [
      { step_id: 's1', tool: 'search_files', label: 'Scanned 14 files in Downloads', ok: true, agent: 'lead' },
      { step_id: 's2', tool: 'move_files', label: 'Sorted files into 3 project folders', ok: true, agent: 'lead' },
    ],
    duration_ms: 4100,
    journals: [RING_JOURNALS[0]],
  });

  makeCompleted({
    run_id: 'rr_cw_today_01',
    thread_id: 'th_cw_today_01',
    bot_id: 'analyst',
    ts: todayIso,
    prompt: '@Analyst Compare the Q3 budget notes against last month’s baseline',
    summary: 'Q3 operating total sits 4.2% below baseline across three shared categories.',
    reply_md:
      'I compared **Q3_Budget_Notes.csv** against the prior baseline. Here is what changed:\n\n' +
      '- **Shared operations:** 4.2% under baseline (saved 1,840 across recurring vendors)\n' +
      '- **Equipment & tooling:** on target within 0.6%\n' +
      '- **Travel & training:** 1 item flagged for next Friday’s review\n\n' +
      'Everything stays local on your machine; click a cited file below to inspect the source rows.',
    citations: [
      { kind: 'file', ref: 'documents:/Q3_Budget_Notes.csv', label: 'Q3_Budget_Notes.csv' },
      { kind: 'file', ref: 'documents:/Monthly_Baseline.md', label: 'Monthly_Baseline.md' },
    ],
    files: [
      { vpath: 'documents:/Q3_Budget_Notes.csv', name: 'Q3_Budget_Notes.csv', kind: 'csv', role: 'read', char_count: 1420 },
      { vpath: 'documents:/Monthly_Baseline.md', name: 'Monthly_Baseline.md', kind: 'md', role: 'read', char_count: 890 },
    ],
    steps: [
      { step_id: 's1', tool: 'read_file', label: 'Read Q3 budget table and baseline notes', ok: true, agent: 'analyst' },
      { step_id: 's2', tool: 'compare', label: 'Calculated variance across 3 cost categories', ok: true, agent: 'analyst' },
      { step_id: 's3', tool: 'summarize', label: 'Drafted comparison with file citations', ok: true, agent: 'analyst' },
    ],
    memory_changed: {
      op: 'add',
      line: 'Default baseline reference is Monthly_Baseline.md',
      journal_id: 'jr_8812aa90c3de',
    },
    duration_ms: 3400,
    delegation: {
      delegation_id: 'dg_seed_analyst',
      parent_step_id: 's1',
      agent_path: ['lead', 'analyst'],
      bot_id: 'analyst',
      task: 'Compare Q3 budget notes against baseline',
      status: 'finished',
      ts: todayIso,
      started_ts: todayIso,
      depth: 1,
      tokens_used: 795,
      report: {
        summary: '4.2% under baseline across 3 categories.',
        findings: [{ claim: 'Variance is -4.2% overall', source: 'documents:/Q3_Budget_Notes.csv' }],
        remaining: [],
      },
    },
    plan: {
      plan_id: 'pln_seed_today',
      run_id: 'rr_cw_today_01',
      revision: 1,
      source: 'recipe',
      goal: 'Compare Q3 budget against baseline',
      pins: { source_root: ['documents'], dest_root: [], recipients: [] },
      steps: [
        { id: 's1', recipe: 'compare', tool: 'read_file', title: 'Read budget table and baseline notes', agent: 'analyst', effect: 'read', tier: 'none', args: {}, fill: [], status: 'done' },
        { id: 's2', recipe: 'compare', tool: 'compare', title: 'Calculate variance by category', agent: 'analyst', effect: 'read', tier: 'none', args: {}, fill: [], status: 'done' },
      ],
    },
    journals: [RING_JOURNALS[0]],
  });
}

function ringHex(n) {
  return crypto.randomBytes(n).toString('hex');
}

function ringSleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function ringInSecs(secs) {
  return new Date(Date.now() + secs * 1000).toISOString();
}

function ringPlan(run_id) {
  return {
    plan_id: `pln_${ringHex(6)}`,
    run_id,
    revision: 1,
    source: 'recipe',
    goal: 'Organize the files in Downloads into project folders',
    pins: { source_root: ['downloads'], dest_root: ['desktop'], recipients: [] },
    steps: [
      { id: 'a.scan', recipe: 'file_organize', tool: 'search_files', title: 'Find files in downloads:/', agent: 'lead', effect: 'read', tier: 'none', args: { root: 'downloads:/', recursive: false, limit: 200 }, fill: [], status: 'pending' },
      { id: 'a.list', recipe: 'file_organize', tool: 'list_dir', title: 'Look at existing folders in desktop:/Projects', agent: 'lead', effect: 'read', tier: 'none', args: { path: 'desktop:/Projects' }, fill: [], status: 'pending' },
      { id: 'a.move', recipe: 'file_organize', tool: 'move_files', title: 'Move files into folders under desktop:/Projects', agent: 'lead', effect: 'local_write', tier: 'confirm', args: { dest: 'desktop:/Projects', on_conflict: 'rename' }, fill: ['groups'], status: 'pending' },
      { id: 'a.extract', recipe: 'file_organize', tool: 'extract_fields', title: 'Extract invoice_no, vendor, date, total', agent: 'analyst', effect: 'read', tier: 'none', args: { fields: ['invoice_no', 'vendor', 'date', 'total'] }, fill: ['files'], status: 'pending' },
      { id: 'a.draft', recipe: 'file_organize', tool: 'email_draft', title: 'Draft email to priya.nair@plant.local', agent: 'lead', effect: 'meta', tier: 'none', args: { to: ['priya.nair@plant.local'] }, fill: ['summary'], status: 'pending' },
      { id: 'a.send', recipe: 'file_organize', tool: 'email_send', title: 'Send email', agent: 'lead', effect: 'send', tier: 'strict', args: {}, fill: ['draft_id'], status: 'pending' },
    ],
  };
}

function ringSummarizePlan(run_id) {
  return {
    plan_id: `pln_${ringHex(6)}`,
    run_id,
    revision: 1,
    source: 'recipe',
    goal: 'Summarize the matching email thread',
    pins: { source_root: [], dest_root: [], recipients: [] },
    steps: [
      { id: 'a.search', recipe: 'email_summarize', tool: 'email_search', title: 'Search emails matching the question', agent: 'lead', effect: 'read', tier: 'none', args: { query: 'Q3 budget', limit: 5 }, fill: [], status: 'pending' },
      { id: 'a.read', recipe: 'email_summarize', tool: 'email_read', title: 'Read selected email', agent: 'lead', effect: 'read', tier: 'none', args: {}, fill: ['message'], status: 'pending' },
    ],
  };
}

function ringFileOpsPreview(journal_id) {
  return {
    kind: 'file_ops',
    journal_id,
    counts: { move: 5, mkdir: 3, conflicts: 1, skipped: 0 },
    ops: [
      { idx: 0, op: 'mkdir', to: 'desktop:/Projects/Beta', conflict: null },
      { idx: 1, op: 'mkdir', to: 'desktop:/Projects/Gamma', conflict: null },
      { idx: 2, op: 'mkdir', to: 'desktop:/Projects/Invoices', conflict: null },
      { idx: 3, op: 'move', from: 'downloads:/Alpha_budget_Q3.xlsx', to: 'desktop:/Projects/Alpha/Alpha_budget_Q3.xlsx', size: 18220, conflict: null },
      { idx: 4, op: 'move', from: 'downloads:/Alpha_kickoff_notes.docx', to: 'desktop:/Projects/Alpha/Alpha_kickoff_notes.docx', size: 9120, conflict: null },
      { idx: 5, op: 'move', from: 'downloads:/report_draft.docx', to: 'desktop:/Projects/Alpha/report_draft (2).docx', size: 7400, conflict: 'renamed' },
      { idx: 6, op: 'move', from: 'downloads:/Beta_vendor_quote.pdf', to: 'desktop:/Projects/Beta/Beta_vendor_quote.pdf', size: 44100, conflict: null },
      { idx: 7, op: 'move', from: 'downloads:/inv_nov.pdf', to: 'desktop:/Projects/Invoices/inv_nov.pdf', size: 12040, conflict: null },
    ],
    truncated: false,
  };
}

function ringEmailPreview() {
  return {
    kind: 'email',
    draft_id: 'dr_5c1e09aa71',
    from: 'ring@plant.local',
    to: ['priya.nair@plant.local'],
    cc: [],
    subject: 'Invoice totals for November',
    body: 'Hello Priya,\n\nI organized this month\'s files and extracted 5 invoices. The total is 57,744.75. The spreadsheet is attached.',
    attachments: [
      {
        name: 'invoices.xlsx',
        size: 7421,
        sha256: '3fa9c2d41b07e8f6a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718',
        source: 'artifact:/art_invoices_xlsx',
      },
    ],
    policy: { ok: true, violations: [] },
    verifier: { ok: true, unsupported: [] },
    redaction_findings: [],
    send_delay_secs: 10,
    editable: ['subject', 'body'],
  };
}

function ringNewRun(prompt, opts = {}) {
  const run_id = `rr_${ringHex(6)}`;
  const thread_id = opts.thread_id || `th_${ringHex(6)}`;
  const lower = prompt.toLowerCase();
  const botMatch = /@(ring|lead|analyst|writer|librarian|monitor|engineer)\b/.exec(lower);
  const bot_id = botMatch ? (botMatch[1] === 'ring' ? 'lead' : botMatch[1]) : 'lead';
  const summarize = lower.includes('summarize') && !lower.includes('fail') && !lower.includes('interrupt');
  return {
    run_id,
    thread_id,
    turn_index: opts.turn_index ?? 0,
    bot_id,
    prompt,
    fail: lower.includes('fail'),
    interrupt: lower.includes('interrupt') && !lower.includes('fail'),
    summarize,
    recipe: summarize ? 'email_summarize' : 'file_organize',
    status: 'running',
    created_at: new Date().toISOString(),
    finished_at: null,
    summary: '',
    plan: summarize ? ringSummarizePlan(run_id) : ringPlan(run_id),
    events: [],
    seq: 0,
    waiters: new Set(),
    waiter: null,
    pending: null,
    journals: [],
    cancelled: false,
    denied: [],
    terminal: false,
  };
}

function ringSummary(run) {
  return {
    run_id: run.run_id,
    thread_id: run.thread_id ?? run.run_id,
    turn_index: run.turn_index ?? 0,
    bot_id: run.bot_id ?? 'lead',
    prompt: run.prompt,
    status: run.status,
    route: 'recipe',
    recipe_id: run.recipe ?? 'file_organize',
    created_at: run.created_at,
    finished_at: run.finished_at ?? '',
    summary: run.summary,
    undoable: run.journals.map((j) => j.journal_id),
  };
}

seedMockRuns();

function ringSeedSummary() {
  return {
    run_id: 'rr_000000000001',
    prompt: 'Organize my Downloads into project folders',
    status: 'completed',
    route: 'recipe',
    recipe_id: 'file_organize',
    created_at: '2026-12-02T09:10:00Z',
    finished_at: '2026-12-02T09:10:41Z',
    summary: 'Moved 14 files into 3 folders.',
    undoable: ['jr_8812aa90c3de'],
  };
}

function ringSeedSnapshot() {
  return {
    run: ringSeedSummary(),
    plan: { plan_id: 'pln_seed', run_id: 'rr_000000000001', revision: 1, source: 'recipe', goal: 'seed', pins: { source_root: [], dest_root: [], recipients: [] }, steps: [] },
    pending_approval: null,
    delegations: [],
    artifacts: [],
    last_seq: 0,
  };
}

function ringEmit(run, name, data, noId = false) {
  if (!noId && run.plan && data && typeof data.step_id === 'string') {
    const st = run.plan.steps.find((s) => s.id === data.step_id);
    if (st) {
      if (name === 'step_started') st.status = 'running';
      else if (name === 'step_result' && typeof data.status === 'string') st.status = data.status;
      else if (name === 'approval_required') st.status = 'waiting_approval';
    }
  }
  const frame = { seq: noId ? null : ++run.seq, name, data: { run_id: run.run_id, ...data } };
  if (!noId) run.events.push(frame);
  for (const w of [...run.waiters]) {
    try {
      w(frame);
    } catch {
      // a broken waiter must not stop the timeline
    }
  }
  if (name === 'done') run.terminal = true;
}

function ringWriteFrame(res, f) {
  let s = '';
  if (f.seq !== null) s += `id: ${f.seq}\n`;
  s += `event: ${f.name}\ndata: ${JSON.stringify(f.data)}\n\n`;
  res.write(s);
}

// One 600 ms gap. Returns false when the run was cancelled (done already sent).
async function ringAlive(run) {
  await ringSleep(RING_GAP_MS);
  if (run.cancelled) {
    run.status = 'cancelled';
    run.finished_at = new Date().toISOString();
    run.summary = 'Cancelled.';
    ringEmit(run, 'done', {
      status: 'cancelled',
      summary: run.summary,
      model_used: 'mock',
      audit_seq: 1,
      remaining: ['The run was cancelled.'],
      undo: run.journals.map((j) => j.journal_id),
      duration_ms: 1000,
      model_calls: 3,
    });
    return false;
  }
  return true;
}

async function ringWaitApproval(run, approval) {
  run.status = 'waiting_approval';
  run.pending = approval;
  ringEmit(run, 'approval_required', approval);
  const verdict = await new Promise((resolve) => {
    run.waiter = resolve;
    PENDING_APPROVALS.set(approval.id, {
      req: {
        id: approval.id,
        tool: approval.tool,
        args: { run_id: run.run_id, step_id: approval.step_id, summary: approval.summary, preview: approval.preview },
        risk: approval.risk,
      },
      resolve: (allow, body) => {
        PENDING_APPROVALS.delete(approval.id);
        run.waiter = null;
        resolve({ allow, body: body ?? {}, cancelled: false });
      },
    });
  });
  run.pending = null;
  run.status = 'running';
  ringEmit(run, 'approval_resolved', {
    id: approval.id,
    decision: verdict.cancelled ? 'denied' : verdict.allow ? 'allowed' : 'denied',
    by: 'local:mock',
  });
  return { allowed: verdict.allow === true && !verdict.cancelled };
}

function ringNamesTaint() {
  return [{ level: 'names', source: 'file', ref: 'downloads:/', step_id: 'a.scan' }];
}

async function ringPlaySummarize(run) {
  ringEmit(run, 'route', { kind: 'recipe', recipes: ['email_summarize'], family: 'email' });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'plan', { plan: run.plan });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_started', {
    step_id: 'a.search',
    tool: 'email_search',
    title: 'Search emails matching the question',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock_sum1',
    name: 'email_search',
    arguments: { query: 'Q3 budget', limit: 5 },
    step_id: 'a.search',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_result', {
    step_id: 'a.search',
    status: 'done',
    summary: 'Found 3 messages',
    output_preview: 'm1 m2 m3',
    artifacts: [],
    taint_added: [],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_started', {
    step_id: 'a.read',
    tool: 'email_read',
    title: 'Read selected email',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock_sum2',
    name: 'email_read',
    arguments: { message: 'm2' },
    step_id: 'a.read',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_result', {
    step_id: 'a.read',
    status: 'done',
    summary: 'Read message from priya.nair@plant.local',
    output_preview: 'Q3 budget review thread',
    artifacts: [],
    taint_added: [{ level: 'content', source: 'email', ref: 'mail:m2', step_id: 'a.read' }],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'token', { delta: 'The Q3 budget thread holds 3 messages. Priya asked for the revised totals by Friday. No action was requested of you.', step_id: 'a.read' }, true);
  if (!(await ringAlive(run))) return;
  run.status = 'completed';
  run.finished_at = new Date().toISOString();
  run.summary = 'Summarized the Q3 budget email thread (3 messages).';
  ringEmit(run, 'reply', {
    thread_id: run.thread_id,
    bot_id: run.bot_id ?? 'lead',
    text_md: 'The Q3 budget thread holds **3 messages**. Priya asked for the revised totals by Friday; no reply is required yet.',
    citations: [],
  });
  ringEmit(run, 'activity_summary', {
    duration_ms: 2400,
    steps: [
      { step_id: 'a.search', label: 'Searched matching messages', ok: true, agent: run.bot_id ?? 'lead' },
      { step_id: 'a.read', label: 'Read thread contents locally', ok: true, agent: run.bot_id ?? 'lead' },
    ],
    tools_used: 2,
    on_device: true,
  });
  ringEmit(run, 'done', {
    status: 'completed',
    summary: run.summary,
    model_used: 'gemma4:e2b (local)',
    audit_seq: 1,
    remaining: [],
    undo: [],
    duration_ms: 2400,
    model_calls: 2,
  });
}

async function ringPlay(run) {
  ringEmit(run, 'run_started', {
    user: 'local:mock',
    client: 'overlay',
    prompt: run.prompt,
    mode: 'run',
    ts: new Date().toISOString(),
  });
  if (!(await ringAlive(run))) return;
  if (run.summarize) {
    await ringPlaySummarize(run);
    return;
  }
  ringEmit(run, 'route', { kind: 'recipe', recipes: ['file_organize'], family: 'files' });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'plan', { plan: run.plan });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_started', {
    step_id: 'a.scan',
    tool: 'search_files',
    title: 'Find files in downloads:/',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock1',
    name: 'search_files',
    arguments: { root: 'downloads:/' },
    step_id: 'a.scan',
  });
  if (!(await ringAlive(run))) return;
  if (run.interrupt) {
    run.status = 'interrupted';
    return;
  }
  await ringPlayTail(run);
}

async function ringPlayTail(run) {
  ringEmit(run, 'step_result', {
    step_id: 'a.scan',
    status: 'done',
    summary: 'Found 8 files',
    output_preview: '8 files',
    artifacts: [],
    taint_added: ringNamesTaint(),
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'checkpoint', { step_id: 'a.scan', seq: run.seq });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_started', {
    step_id: 'a.list',
    tool: 'list_dir',
    title: 'Look at existing folders',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock2',
    name: 'list_dir',
    arguments: { path: 'desktop:/Projects' },
    step_id: 'a.list',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_result', {
    step_id: 'a.list',
    status: 'done',
    summary: '1 entry',
    output_preview: '1 entry',
    artifacts: [],
    taint_added: [],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'checkpoint', { step_id: 'a.list', seq: run.seq });
  if (!(await ringAlive(run))) return;

  ringEmit(run, 'step_started', {
    step_id: 'a.move',
    tool: 'move_files',
    title: 'Move files into folders',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock3',
    name: 'move_files',
    arguments: { dest: 'desktop:/Projects' },
    step_id: 'a.move',
  });
  if (!(await ringAlive(run))) return;
  const fileJournalId = `jr_${ringHex(6)}`;
  const fileApproval = {
    run_id: run.run_id,
    id: `apr_${ringHex(5)}`,
    step_id: 'a.move',
    tool: 'move_files',
    args: {},
    risk: 'medium',
    effect: 'local_write',
    tier: 'confirm',
    summary: 'Move 5 files into 3 folders under desktop:/Projects',
    taint: ringNamesTaint(),
    preview: ringFileOpsPreview(fileJournalId),
    expires_at: ringInSecs(300),
  };
  const v1 = await ringWaitApproval(run, fileApproval);
  if (run.cancelled) {
    run.status = 'cancelled';
    run.finished_at = new Date().toISOString();
    run.summary = 'Cancelled.';
    ringEmit(run, 'done', {
      status: 'cancelled',
      summary: run.summary,
      model_used: 'mock',
      audit_seq: 1,
      remaining: ['The run was cancelled.'],
      undo: run.journals.map((j) => j.journal_id),
      duration_ms: 1000,
      model_calls: 3,
    });
    return;
  }
  if (!v1.allowed) run.denied.push('Move files into folders — you denied the approval');
  ringEmit(run, 'step_result', {
    step_id: 'a.move',
    status: v1.allowed ? 'done' : 'denied',
    summary: v1.allowed ? 'Moved 5 files' : 'Denied',
    output_preview: v1.allowed ? '5 moved' : 'denied',
    artifacts: [],
    taint_added: [],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  if (v1.allowed) {
    const journal = {
      journal_id: fileJournalId,
      run_id: run.run_id,
      kind: 'file_ops',
      label: 'Moved 5 files into 3 folders',
      op_count: 5,
      created_at: new Date().toISOString(),
      expires_at: ringInSecs(14 * 86400),
    };
    run.journals.push(journal);
    ringEmit(run, 'undo_available', {
      journal_id: journal.journal_id,
      kind: journal.kind,
      label: journal.label,
      op_count: journal.op_count,
      expires_at: journal.expires_at,
    });
    if (!(await ringAlive(run))) return;
  }
  ringEmit(run, 'checkpoint', { step_id: 'a.move', seq: run.seq });
  if (!(await ringAlive(run))) return;

  ringEmit(run, 'step_started', {
    step_id: 'a.extract',
    tool: 'extract_fields',
    title: 'Extract invoice fields',
    agent_path: ['lead', 'analyst'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  const delegationId = `dg_${ringHex(4)}`;
  ringEmit(run, 'delegation', {
    delegation_id: delegationId,
    parent_step_id: 'a.extract',
    agent_path: ['lead', 'analyst'],
    bot_id: 'analyst',
    task: 'Extract invoice_no, vendor, date, total from 5 invoices',
    status: 'started',
    ts: new Date().toISOString(),
    depth: 1,
    report: null,
    tokens_used: 0,
  });
  if (!(await ringAlive(run))) return;
  const engDelegationId = `dg_${ringHex(4)}`;
  ringEmit(run, 'delegation', {
    delegation_id: engDelegationId,
    parent_step_id: 'a.extract',
    agent_path: ['lead', 'analyst', 'engineer'],
    bot_id: 'engineer',
    task: 'Verify the November total against the ledger export',
    status: 'started',
    ts: new Date().toISOString(),
    depth: 2,
    report: null,
    tokens_used: 0,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_started', {
    step_id: 'a.extract.sub',
    tool: 'read_document',
    title: 'Read the ledger export',
    agent_path: ['lead', 'analyst', 'engineer'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock4eng',
    name: 'read_document',
    arguments: { file: 'downloads:/ledger_nov.pdf' },
    step_id: 'a.extract.sub',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_result', {
    step_id: 'a.extract.sub',
    status: 'done',
    summary: 'Ledger total matches: 57,744.75',
    output_preview: '57,744.75',
    artifacts: [],
    taint_added: [{ level: 'content', source: 'file', ref: 'downloads:/ledger_nov.pdf', step_id: 'a.extract.sub' }],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'delegation', {
    delegation_id: engDelegationId,
    parent_step_id: 'a.extract',
    agent_path: ['lead', 'analyst', 'engineer'],
    bot_id: 'engineer',
    task: 'Verify the November total against the ledger export',
    status: 'finished',
    ts: new Date().toISOString(),
    depth: 2,
    tokens_used: 842,
    report: {
      summary: 'Ledger matches the invoices.',
      findings: [{ claim: 'Ledger November total is 57,744.75', source: 'downloads:/ledger_nov.pdf' }],
      remaining: [],
    },
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock4',
    name: 'extract_fields',
    arguments: { fields: ['invoice_no'] },
    step_id: 'a.extract',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_result', {
    step_id: 'a.extract',
    status: 'done',
    summary: 'Extracted 5 invoices (total 57,744.75)',
    output_preview: '5 invoices',
    artifacts: ['art_invoices_xlsx'],
    taint_added: [{ level: 'content', source: 'file', ref: 'downloads:/inv_nov.pdf', step_id: 'a.extract' }],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'delegation', {
    delegation_id: delegationId,
    parent_step_id: 'a.extract',
    agent_path: ['lead', 'analyst'],
    bot_id: 'analyst',
    task: 'Extract invoice_no, vendor, date, total from 5 invoices',
    status: 'finished',
    ts: new Date().toISOString(),
    tokens_used: 2133,
    depth: 1,
    report: {
      summary: 'Extracted 5 invoices.',
      findings: [{ claim: 'November total is 57,744.75', source: 'downloads:/inv_nov.pdf' }],
      remaining: [],
    },
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'artifact', {
    id: 'art_invoices_xlsx',
    kind: 'xlsx',
    path: 'artifacts/invoices.xlsx',
    sha256: '3fa9c2d41b07e8f6a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718',
    step_id: 'a.extract',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'verifier', { step_id: 'a.send', ok: true, unsupported: [] });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'checkpoint', { step_id: 'a.extract', seq: run.seq });
  if (!(await ringAlive(run))) return;

  ringEmit(run, 'step_started', {
    step_id: 'a.draft',
    tool: 'email_draft',
    title: 'Draft email',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock5',
    name: 'email_draft',
    arguments: { to: ['priya.nair@plant.local'] },
    step_id: 'a.draft',
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'step_result', {
    step_id: 'a.draft',
    status: 'done',
    summary: 'Draft ready',
    output_preview: 'draft',
    artifacts: [],
    taint_added: [],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'checkpoint', { step_id: 'a.draft', seq: run.seq });
  if (!(await ringAlive(run))) return;

  ringEmit(run, 'step_started', {
    step_id: 'a.send',
    tool: 'email_send',
    title: 'Send email',
    agent_path: ['lead'],
    attempt: 1,
  });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'tool_call', {
    id: 'tc_mock6',
    name: 'email_send',
    arguments: { draft_id: 'dr_5c1e09aa71' },
    step_id: 'a.send',
  });
  if (!(await ringAlive(run))) return;
  const emailJournalId = `jr_${ringHex(6)}`;
  const emailApproval = {
    run_id: run.run_id,
    id: `apr_${ringHex(5)}`,
    step_id: 'a.send',
    tool: 'email_send',
    args: {},
    risk: 'high',
    effect: 'send',
    tier: 'strict',
    summary: 'Send email to priya.nair@plant.local',
    taint: [
      ...ringNamesTaint(),
      { level: 'content', source: 'file', ref: 'downloads:/inv_nov.pdf', step_id: 'a.extract' },
    ],
    preview: ringEmailPreview(),
    expires_at: ringInSecs(300),
  };
  const v2 = await ringWaitApproval(run, emailApproval);
  if (run.cancelled) {
    run.status = 'cancelled';
    run.finished_at = new Date().toISOString();
    run.summary = 'Cancelled.';
    ringEmit(run, 'done', {
      status: 'cancelled',
      summary: run.summary,
      model_used: 'mock',
      audit_seq: 1,
      remaining: ['The run was cancelled.'],
      undo: run.journals.map((j) => j.journal_id),
      duration_ms: 1000,
      model_calls: 3,
    });
    return;
  }
  if (!v2.allowed) run.denied.push('Send email — you denied the approval');
  ringEmit(run, 'step_result', {
    step_id: 'a.send',
    status: v2.allowed ? 'done' : 'denied',
    summary: v2.allowed ? 'Email queued' : 'Denied',
    output_preview: v2.allowed ? 'queued' : 'denied',
    artifacts: [],
    taint_added: [],
    duration_ms: 600,
    error: null,
  });
  if (!(await ringAlive(run))) return;
  if (v2.allowed) {
    const journal = {
      journal_id: emailJournalId,
      run_id: run.run_id,
      kind: 'email',
      label: 'Email to priya.nair@plant.local',
      op_count: 1,
      created_at: new Date().toISOString(),
      expires_at: ringInSecs(10),
    };
    run.journals.push(journal);
    ringEmit(run, 'undo_available', {
      journal_id: journal.journal_id,
      kind: journal.kind,
      label: journal.label,
      op_count: journal.op_count,
      expires_at: journal.expires_at,
    });
    if (!(await ringAlive(run))) return;
  }
  ringEmit(run, 'checkpoint', { step_id: 'a.send', seq: run.seq });
  if (!(await ringAlive(run))) return;

  ringEmit(run, 'notify', { title: 'Ring', body: 'Run nearly finished', level: 'success' });
  if (!(await ringAlive(run))) return;
  ringEmit(run, 'token', { delta: 'Moved 5 files into 3 folders. ', step_id: 'a.send' }, true);
  ringEmit(run, 'token', { delta: 'Emailed priya.nair@plant.local.', step_id: 'a.send' }, true);
  // Transient coverage event: the reducer's error branch is exercised, then
  // done overrides it. The daemon ends the stream at error; the mock does not.
  ringEmit(run, 'error', {
    code: 'mock_transient',
    message: 'Mock coverage event: the daemon would end the stream here; the mock continues to done.',
  });
  if (!(await ringAlive(run))) return;

  const status = run.fail ? 'partial' : run.denied.length > 0 ? 'partial' : 'completed';
  const remaining = run.fail
    ? ['Send email — you denied the approval', 'Extract totals from scan_INV-1045.png — the text could not be read']
    : [...run.denied];
  run.status = status;
  run.finished_at = new Date().toISOString();
  run.summary = run.fail
    ? 'Done: moved 5 files into 3 folders.'
    : 'Moved 5 files into 3 folders under desktop:/Projects and verified totals.';
  ringEmit(run, 'reply', {
    thread_id: run.thread_id,
    bot_id: run.bot_id ?? 'lead',
    text_md: run.fail
      ? 'Moved 5 files into 3 folders, though one scanned image could not be read cleanly.'
      : 'Moved **5 files** into 3 project folders under `desktop:/Projects` and saved the workbook extract.',
    citations: [
      { kind: 'file', ref: 'artifacts/invoices.xlsx', label: 'invoices.xlsx' },
    ],
  });
  ringEmit(run, 'activity_summary', {
    duration_ms: 4200,
    steps: [
      { step_id: 'a.scan', label: 'Scanned Downloads folder', ok: true, agent: 'lead' },
      { step_id: 'a.move', label: 'Organized files into project folders', ok: v1.allowed, agent: 'lead' },
      { step_id: 'a.extract', label: 'Extracted summary rows', ok: true, agent: 'analyst' },
    ],
    tools_used: 3,
    on_device: true,
  });
  ringEmit(run, 'done', {
    status,
    summary: run.summary,
    model_used: 'gemma4:e2b (local)',
    audit_seq: 1,
    remaining,
    undo: run.journals.map((j) => j.journal_id),
    duration_ms: 4200,
    model_calls: 3,
  });
}

const server = http.createServer(async (req, res) => {
  const url = parseRequestUrl(req);
  if (!url) {
    if (!checkSecurity(req, res, false)) return;
    return sendJson(res, 400, { error: 'bad_request' });
  }
  const path = url.pathname;

  if (req.method === 'GET' && path === '/api/health') {
    if (!checkSecurity(req, res, false)) return;
    return sendJson(res, 200, {
      status: 'ok',
      version: '0.1.0-mock',
      mode: ALLOW_LAN ? 'lan' : 'loopback',
    });
  }

  if (!path.startsWith('/api/')) {
    return sendJson(res, 404, { error: 'not_found', hint: 'Run Vite dev server for static UI' });
  }

  if (!checkSecurity(req, res, true)) return;

  if (req.method === 'GET' && path === '/api/status') {
    return sendJson(res, 200, {
      model_resident: 'qwen2.5-coder-7b (mock)',
      model_role: 'code',
      gpu_queue_depth: 0,
      vram_used_mb: 5824,
      vram_total_mb: 8188,
      net_status: { status: 'clean' },
      audit_ok: true,
      sandbox_tier: 'appcontainer-mock',
      kb_mode: 'fts_only',
    });
  }

  if (req.method === 'GET' && path === '/api/bots') {
    return sendJson(res, 200, { bots: BOTS });
  }

  if (req.method === 'GET' && path === '/api/models') {
    return sendJson(res, 200, {
      models: [
        {
          id: 'qwen3.5-27b (mock)',
          role: 'reasoning',
          has_mmproj: false,
          resident: false,
          size_bytes: 18500000000,
        },
        {
          id: 'qwen2.5-coder-7b (mock)',
          role: 'code',
          has_mmproj: false,
          resident: true,
          size_bytes: 4700000000,
        },
      ],
      model_resident: 'qwen2.5-coder-7b (mock)',
      model_role: 'code',
      gpu_queue_depth: 0,
      vram_used_mb: 5824,
      vram_total_mb: 8188,
    });
  }

  if (req.method === 'GET' && path === '/api/kb/status') {
    return sendJson(res, 200, {
      kb_mode: 'fts_only',
      doc_count: KB_DOCS.length,
      chunk_count: KB_DOCS.length,
      vector_count: 0,
      requires_review_count: KB_DOCS.filter((d) => d.requires_review).length,
    });
  }

  if (req.method === 'GET' && path === '/api/approvals') {
    const pending = Array.from(PENDING_APPROVALS.values()).map((entry) => entry.req);
    return sendJson(res, 200, { pending });
  }

  if (req.method === 'GET' && path === '/api/artifacts') {
    const artifacts = Array.from(ARTIFACTS.values()).map((art) => ({
      id: art.id,
      kind: art.kind,
      path: art.path,
      sha256: crypto.createHash('sha256').update(art.body).digest('hex'),
    }));
    return sendJson(res, 200, { artifacts });
  }

  if (req.method === 'GET' && path === '/api/kb/search') {
    const q = (url.searchParams.get('q') ?? '').trim().toLowerCase();
    const terms = q ? q.split(/\s+/).filter(Boolean) : [];
    const limit = Number(url.searchParams.get('limit') ?? 10);
    const hits = KB_DOCS.filter((d) => {
      if (terms.length === 0) return true;
      const haystack = `${d.text} ${d.source_path} ${d.doc_id}`.toLowerCase();
      return terms.every((t) => haystack.includes(t));
    }).slice(0, limit);
    return sendJson(res, 200, { hits });
  }

  if (req.method === 'POST' && path === '/api/kb/ingest') {
    const body = await readJsonBody(req).catch(() => ({}));
    appendAudit({ kind: 'kb_ingest', path: String(body.path ?? '') });
    return sendJson(res, 200, {
      ok: true,
      ingested_docs: 2,
      requires_review_count: 1,
      failed_files: [],
      warnings: [],
    });
  }

  if (req.method === 'GET' && path === '/api/netmon') {
    return sendJson(res, 200, {
      root_pid: process.pid,
      net_status: { status: 'clean' },
      observations: [],
    });
  }

  if (req.method === 'GET' && path === '/api/audit') {
    const since = Number(url.searchParams.get('since') ?? 0);
    return sendJson(res, 200, {
      events: AUDIT_LOG.filter((e) => e.seq >= since),
    });
  }

  if (req.method === 'GET' && path === '/api/audit/verify') {
    return sendJson(res, 200, {
      ok: true,
      checked_events: AUDIT_LOG.length,
      error: null,
    });
  }

  if (req.method === 'GET' && path.startsWith('/api/artifacts/')) {
    const id = safeDecodeParam(path.slice('/api/artifacts/'.length));
    if (id === null) return sendJson(res, 400, { error: 'invalid_encoding' });
    const art = ARTIFACTS.get(id);
    if (!art) return sendJson(res, 404, { error: 'artifact_not_found' });
    res.writeHead(200, {
      'Content-Type': 'text/plain; charset=utf-8',
      'Content-Disposition': `attachment; filename="${art.filename}"`,
    });
    return res.end(art.body);
  }

  if (req.method === 'POST' && path.startsWith('/api/approvals/')) {
    const id = safeDecodeParam(path.slice('/api/approvals/'.length));
    if (id === null) return sendJson(res, 400, { error: 'invalid_encoding' });
    const pending = PENDING_APPROVALS.get(id);
    if (!pending) return sendJson(res, 404, { error: `approval_not_found: ${id}` });
    const body = await readJsonBody(req).catch(() => ({ allow: false }));
    const allow = Boolean(body.allow);
    PENDING_APPROVALS.delete(id);
    pending.resolve(allow, body);
    return sendJson(res, 200, {
      ok: true,
      id,
      decision: allow ? 'allowed' : 'denied',
    });
  }

  if (req.method === 'POST' && path === '/api/chat') {
    const body = await readJsonBody(req).catch(() => ({}));
    const bot = String(body.bot ?? 'lead');
    const message = String(body.message ?? '');
    const needApproval = /\b(write|approve|export|spreadsheet|xlsx)\b/i.test(message);
    const runId = `run_${Date.now().toString(16)}`;
    const botMeta = BOTS.find((b) => b.id === bot) ?? BOTS[0];
    let closed = false;

    appendAudit({
      kind: 'agent_run_started',
      run_id: runId,
      bot,
      role: botMeta?.model_role ?? 'reasoning',
      prompt: message,
      attachments: Array.isArray(body.attachments) ? body.attachments : [],
    });

    res.writeHead(200, {
      'Content-Type': 'text/event-stream; charset=utf-8',
      'Cache-Control': 'no-cache',
      Connection: 'keep-alive',
    });

    const tcId = `tc_${Date.now()}`;
    const kbArgs = { query: message.slice(0, 64) || 'P-12' };
    appendAudit({
      kind: 'agent_tool_call',
      run_id: runId,
      step: 1,
      tool_call_id: tcId,
      tool: 'kb_search',
      args: kbArgs,
    });
    writeSse(res, 'tool_call', { id: tcId, name: 'kb_search', arguments: kbArgs });
    appendAudit({
      kind: 'agent_tool_result',
      run_id: runId,
      step: 1,
      tool_call_id: tcId,
      tool: 'kb_search',
      ok: true,
      artifact_ids: [],
    });
    writeSse(res, 'token', {
      delta: `[${bot}] Checked local knowledge base for "${message}".\n`,
    });

    if (needApproval && url.searchParams.get('no_wait') !== '1') {
      const aprId = `apr_${Date.now()}`;
      const aprReq = {
        id: aprId,
        tool: 'write_file',
        args: { path: 'artifacts/p12_vibration_summary.txt' },
        risk: 'medium',
      };
      appendAudit({
        kind: 'agent_approval_requested',
        run_id: runId,
        approval_id: aprId,
        tool: 'write_file',
        risk: 'medium',
      });
      writeSse(res, 'approval_required', aprReq);

      const decision = await new Promise((resolve) => {
        const timer = setTimeout(() => {
          PENDING_APPROVALS.delete(aprId);
          resolve('timeout');
        }, 12000);
        const onClose = () => {
          if (res.writableFinished) return;
          closed = true;
          clearTimeout(timer);
          PENDING_APPROVALS.delete(aprId);
          resolve('cancelled');
        };
        res.on('close', onClose);
        PENDING_APPROVALS.set(aprId, {
          req: aprReq,
          resolve: (allow) => {
            res.off('close', onClose);
            clearTimeout(timer);
            resolve(allow ? 'allowed' : 'denied');
          },
        });
      });

      if (decision === 'cancelled' || closed) {
        appendAudit({ kind: 'agent_run_cancelled', run_id: runId });
        return res.end();
      }

      appendAudit({
        kind: decision === 'timeout' ? 'agent_approval_timeout' : 'agent_approval_resolved',
        run_id: runId,
        approval_id: aprId,
        tool: 'write_file',
        decision: decision === 'allowed' ? 'allowed' : 'denied',
      });

      if (decision !== 'allowed') {
        writeSse(res, 'token', { delta: 'Write action was denied or timed out.\n' });
        const audit = appendAudit({
          kind: 'agent_run_finished',
          run_id: runId,
          bot,
          model_used: 'qwen2.5-coder-7b (mock)',
          steps: 1,
        });
        writeSse(res, 'done', {
          summary: 'Action skipped after approval gate.',
          model_used: 'qwen2.5-coder-7b (mock)',
          audit_seq: audit.seq,
        });
        return res.end();
      }
    }

    const art = ARTIFACTS.get('art_p12_mock');
    const sha256 = crypto.createHash('sha256').update(art.body).digest('hex');
    appendAudit({
      kind: 'agent_tool_result',
      run_id: runId,
      step: 2,
      tool_call_id: `tc_write_${Date.now()}`,
      tool: 'write_file',
      ok: true,
      artifact_ids: [art.id],
    });
    writeSse(res, 'artifact', {
      id: art.id,
      kind: art.kind,
      path: art.path,
      sha256,
    });
    writeSse(res, 'token', {
      delta: 'Finding: Pump P-12 scan reports 8.4 mm/s vs SOP alarm threshold 7.1 mm/s.',
    });
    const audit = appendAudit({
      kind: 'agent_run_finished',
      run_id: runId,
      bot,
      model_used: 'qwen2.5-coder-7b (mock)',
      steps: 2,
    });
    writeSse(res, 'done', {
      summary: 'Completed mock grounded run.',
      model_used: 'qwen2.5-coder-7b (mock)',
      audit_seq: audit.seq,
    });
    return res.end();
  }

  // --- Ring mock (RING-05, GUI.md G9) ---
  if (path.startsWith('/api/ring/')) {
    if (process.env.MOCK_RING === 'off') {
      return sendJson(res, 404, { error: 'ring_disabled' });
    }

    if (req.method === 'GET' && path === '/api/ring/config') {
      return sendJson(res, 200, {
        enabled: true,
        mode: 'workstation',
        hotkey: 'Ctrl+Shift+Space',
        user: 'local:mock',
        roots: [
          { name: 'desktop', available: true },
          { name: 'downloads', available: true },
          { name: 'documents', available: true },
          { name: 'workspace', available: true },
        ],
        missing_roots: [],
        mail: {
          enabled: true,
          from_address: 'ring@plant.local',
          allowed_recipient_domains: ['plant.local'],
          send_delay_secs: 10,
          reader: 'mailpit',
          inbox_url: 'http://127.0.0.1:8025',
        },
        agents: [
          {
            id: 'lead',
            name: 'Ring',
            role: 'Front desk · routes work',
            avatar: 'RI',
            avatar_color: 'teal',
            avatar_glyph: 'specialist',
            greeting: 'Hi — tell me what you need done, or tag a coworker with @.',
            skills: ['route', 'files', 'documents', 'mail'],
          },
          {
            id: 'analyst',
            name: 'Analyst',
            role: 'Analyses tables and finds anomalies',
            avatar: 'AN',
            avatar_color: 'indigo',
            avatar_glyph: 'analyst',
            greeting: 'Ready to inspect tables, compare periods, and highlight changes.',
            skills: ['tables', 'metrics', 'compare', 'reports'],
          },
          {
            id: 'writer',
            name: 'Writer',
            role: 'Drafts crisp summaries and notes',
            avatar: 'WR',
            avatar_color: 'amber',
            avatar_glyph: 'writer',
            greeting: 'Tell me what to draft or compile — I verify every number before sending.',
            skills: ['summaries', 'notes', 'drafts'],
          },
          {
            id: 'librarian',
            name: 'Librarian',
            role: 'Finds and cites documents',
            avatar: 'LI',
            avatar_color: 'sky',
            avatar_glyph: 'librarian',
            greeting: 'Ask about any document or folder and I will read and cite it.',
            skills: ['search', 'pdf', 'citations'],
          },
          {
            id: 'monitor',
            name: 'Monitor',
            role: 'Tracks sources and routines',
            avatar: 'MO',
            avatar_color: 'emerald',
            avatar_glyph: 'monitor',
            greeting: 'I track connected sources and scheduled checks.',
            skills: ['watch', 'routines', 'alerts'],
          },
        ],
        limits: { max_plan_steps: 8, max_delegation_depth: 2 },
        display: { reasoning: 'off', tool_activity: 'summary', developer_mode: false },
      });
    }

    if (req.method === 'GET' && path === '/api/ring/recipes') {
      return sendJson(res, 200, {
        recipes: [
          {
            id: 'file_organize',
            title: 'Organize files',
            description: 'Sort files into project folders.',
            family: 'files',
            examples: ['Organize my Downloads into project folders'],
          },
          {
            id: 'extract_totals',
            title: 'Summarize table totals',
            description: 'Pull key column totals into a summary sheet.',
            family: 'extract',
            examples: ['Summarize key totals into a spreadsheet'],
          },
          {
            id: 'email_summary',
            title: 'Email summary',
            description: 'Send the weekly summary by email.',
            family: 'mail',
            examples: ['Email my supervisor the weekly summary'],
          },
        ],
      });
    }

    if (req.method === 'POST' && path === '/api/ring/runs') {
      const body = await readJsonBody(req).catch(() => ({}));
      const prompt = String(body.prompt ?? '').trim();
      if (!prompt || prompt.length > 4000) {
        return sendJson(res, 400, { error: 'invalid_input: prompt must be 1..4000 chars' });
      }
      if (Array.isArray(body.attachments) && body.attachments.length > 10) {
        return sendJson(res, 400, { error: 'invalid_input: at most 10 attachments' });
      }
      for (const r of RING_RUNS.values()) {
        if (r.status === 'running' || r.status === 'waiting_approval') {
          return sendJson(res, 409, { error: `run_active: ${r.run_id}`, run_id: r.run_id });
        }
      }
      const existingRuns = body.thread_id
        ? [...RING_RUNS.values()].filter((r) => r.thread_id === body.thread_id)
        : [];
      const run = ringNewRun(prompt, {
        thread_id: body.thread_id || undefined,
        turn_index: existingRuns.length,
      });
      RING_RUNS.set(run.run_id, run);
      void ringPlay(run);
      return sendJson(res, 201, {
        run_id: run.run_id,
        thread_id: run.thread_id,
        turn_index: run.turn_index,
        events_url: `/api/ring/runs/${run.run_id}/events`,
      });
    }

    if (req.method === 'GET' && path === '/api/ring/runs') {
      const limit = Math.min(100, Math.max(1, Number(url.searchParams.get('limit') ?? 20)));
      const status = url.searchParams.get('status');
      let runs = [...RING_RUNS.values()].reverse().map(ringSummary);
      if (status) runs = runs.filter((r) => r.status === status);
      return sendJson(res, 200, { runs: runs.slice(0, limit) });
    }

    if (req.method === 'GET' && path === '/api/ring/threads') {
      const byThread = new Map();
      for (const r of [...RING_RUNS.values()].reverse()) {
        const tid = r.thread_id || r.run_id;
        const isActive = r.status === 'running' || r.status === 'waiting_approval';
        if (!byThread.has(tid)) {
          byThread.set(tid, {
            thread_id: tid,
            user_id: 'local:mock',
            title: r.prompt,
            compacted_summary: r.summary,
            active_run_id: isActive ? r.run_id : null,
            waiting_approval: r.status === 'waiting_approval',
            run_count: 1,
            created_at: r.created_at,
            updated_at: r.finished_at || r.created_at,
            bot_id: r.bot_id ?? 'lead',
          });
        } else {
          byThread.get(tid).run_count += 1;
        }
      }
      return sendJson(res, 200, { threads: [...byThread.values()] });
    }

    const threadMatch = path.match(/^\/api\/ring\/threads\/([^/]+)$/);
    if (req.method === 'GET' && threadMatch) {
      const tid = safeDecodeParam(threadMatch[1]);
      const runs = [...RING_RUNS.values()].filter((r) => (r.thread_id || r.run_id) === tid);
      if (runs.length === 0) return sendJson(res, 404, { error: 'thread_not_found' });
      const latest = runs[runs.length - 1];
      return sendJson(res, 200, {
        thread: {
          thread_id: tid,
          user_id: 'local:mock',
          title: runs[0].prompt,
          compacted_summary: latest.summary,
          active_run_id: latest.status === 'running' || latest.status === 'waiting_approval' ? latest.run_id : null,
          waiting_approval: latest.status === 'waiting_approval',
          run_count: runs.length,
          created_at: runs[0].created_at,
          updated_at: latest.finished_at || latest.created_at,
          bot_id: latest.bot_id ?? 'lead',
        },
        runs: runs.map(ringSummary),
      });
    }

    if (req.method === 'GET' && path === '/api/ring/undo') {
      return sendJson(res, 200, {
        journals: [...RING_JOURNALS, ...[...RING_RUNS.values()].flatMap((r) => r.journals)].filter(
          (j) => !RING_UNDONE.has(j.journal_id) && (j.kind !== 'email' || Date.parse(j.expires_at) > Date.now()),
        ),
      });
    }

    if (req.method === 'POST' && path.startsWith('/api/ring/undo/')) {
      const id = safeDecodeParam(path.slice('/api/ring/undo/'.length));
      if (id === null) return sendJson(res, 400, { error: 'invalid_encoding' });
      const journal =
        RING_JOURNALS.find((j) => j.journal_id === id) ??
        [...RING_RUNS.values()].flatMap((r) => r.journals).find((j) => j.journal_id === id);
      if (!journal) return sendJson(res, 404, { error: 'journal_not_found' });
      if (RING_UNDONE.has(id)) return sendJson(res, 409, { error: 'not_undoable: already undone' });
      if (journal.kind === 'email' && Date.parse(journal.expires_at) <= Date.now()) {
        return sendJson(res, 409, { error: 'not_undoable: the send window has passed' });
      }
      RING_UNDONE.add(id);
      return sendJson(res, 200, { ok: true, undone: journal.op_count, failed: [] });
    }

    if (req.method === 'GET' && path === '/api/ring/memory') {
      return sendJson(res, 200, { items: RING_MEMORY });
    }

    if (req.method === 'POST' && path === '/api/ring/memory') {
      const body = await readJsonBody(req).catch(() => ({}));
      const { kind, key, value } = body;
      if (!kind || !key || value === undefined) {
        return sendJson(res, 400, { error: 'invalid_input: kind, key and value are required' });
      }
      const prev = RING_MEMORY.find((m) => m.kind === kind && m.key === key);
      if (prev) {
        prev.value = String(value);
        return sendJson(res, 200, { ok: true, id: prev.id });
      }
      const id = RING_MEMORY.length ? Math.max(...RING_MEMORY.map((m) => m.id)) + 1 : 1;
      RING_MEMORY.push({
        id,
        kind: String(kind),
        key: String(key),
        value: String(value),
        source_run_id: '',
        updated_at: new Date().toISOString(),
      });
      return sendJson(res, 200, { ok: true, id });
    }

    if (req.method === 'DELETE' && path.startsWith('/api/ring/memory/')) {
      const id = Number(path.slice('/api/ring/memory/'.length));
      const idx = RING_MEMORY.findIndex((m) => m.id === id);
      if (idx < 0) return sendJson(res, 404, { error: 'memory_not_found' });
      RING_MEMORY.splice(idx, 1);
      return sendJson(res, 200, { ok: true });
    }

    if (req.method === 'GET' && path === '/api/ring/contacts') {
      const q = (url.searchParams.get('q') ?? '').trim().toLowerCase();
      const contacts = q
        ? RING_CONTACTS.filter((c) => `${c.name} ${c.email}`.toLowerCase().includes(q))
        : RING_CONTACTS;
      return sendJson(res, 200, { contacts });
    }

    if (req.method === 'POST' && path === '/api/ring/contacts') {
      const body = await readJsonBody(req).catch(() => ({}));
      const email = String(body.email ?? '');
      if (!email.endsWith('@plant.local')) {
        return sendJson(res, 400, { error: 'invalid_input: email domain must be plant.local' });
      }
      const id = RING_CONTACTS.length ? Math.max(...RING_CONTACTS.map((c) => c.id)) + 1 : 1;
      RING_CONTACTS.push({ id, name: String(body.name ?? ''), email, role: String(body.role ?? ''), source: 'mock' });
      return sendJson(res, 200, { ok: true, id });
    }

    if (req.method === 'DELETE' && path.startsWith('/api/ring/contacts/')) {
      const id = Number(path.slice('/api/ring/contacts/'.length));
      const idx = RING_CONTACTS.findIndex((c) => c.id === id);
      if (idx < 0) return sendJson(res, 404, { error: 'contact_not_found' });
      RING_CONTACTS.splice(idx, 1);
      return sendJson(res, 200, { ok: true });
    }

    const runEventsMatch = path.match(/^\/api\/ring\/runs\/([^/]+)\/events$/);
    if (req.method === 'GET' && runEventsMatch) {
      const id = safeDecodeParam(runEventsMatch[1]);
      const run = id === null ? undefined : RING_RUNS.get(id);
      if (!run) return sendJson(res, 404, { error: 'run_not_found' });
      const after = Number(url.searchParams.get('after') ?? 0);
      res.writeHead(200, {
        'Content-Type': 'text/event-stream; charset=utf-8',
        'Cache-Control': 'no-cache',
        Connection: 'keep-alive',
      });
      for (const f of run.events) {
        if (f.seq !== null && f.seq > after) ringWriteFrame(res, f);
      }
      if (run.terminal) return res.end();
      const onFrame = (f) => {
        ringWriteFrame(res, f);
        if (f.name === 'done') {
          run.waiters.delete(onFrame);
          res.end();
        }
      };
      run.waiters.add(onFrame);
      req.on('close', () => run.waiters.delete(onFrame));
      return;
    }

    const runSteerMatch = path.match(/^\/api\/ring\/runs\/([^/]+)\/steer$/);
    if (req.method === 'POST' && runSteerMatch) {
      const id = safeDecodeParam(runSteerMatch[1]);
      const run = id === null ? undefined : RING_RUNS.get(id);
      if (!run) return sendJson(res, 404, { error: 'run_not_found' });
      const body = await readJsonBody(req).catch(() => ({}));
      if (body.action === 'cancel') run.cancelled = true;
      return sendJson(res, 200, { ok: true });
    }

    const runCancelMatch = path.match(/^\/api\/ring\/runs\/([^/]+)\/cancel$/);
    if (req.method === 'POST' && runCancelMatch) {
      const id = safeDecodeParam(runCancelMatch[1]);
      const run = id === null ? undefined : RING_RUNS.get(id);
      if (!run) return sendJson(res, 404, { error: 'run_not_found' });
      if (run.terminal || run.status === 'interrupted') {
        return sendJson(res, 409, { error: 'run_finished: the run already ended' });
      }
      run.cancelled = true;
      if (run.waiter) {
        const w = run.waiter;
        run.waiter = null;
        if (run.pending) PENDING_APPROVALS.delete(run.pending.id);
        w({ allow: false, body: {}, cancelled: true });
      }
      return sendJson(res, 200, { ok: true, status: 'cancelled' });
    }

    const runResumeMatch = path.match(/^\/api\/ring\/runs\/([^/]+)\/resume$/);
    if (req.method === 'POST' && runResumeMatch) {
      const id = safeDecodeParam(runResumeMatch[1]);
      const run = id === null ? undefined : RING_RUNS.get(id);
      if (!run) return sendJson(res, 404, { error: 'run_not_found' });
      if (run.status !== 'interrupted') {
        return sendJson(res, 409, { error: 'not_resumable: the run is not interrupted' });
      }
      run.status = 'running';
      void ringPlayTail(run);
      return sendJson(res, 200, { ok: true });
    }

    const runPlanMatch = path.match(/^\/api\/ring\/runs\/([^/]+)\/plan$/);
    if (req.method === 'POST' && runPlanMatch) {
      const id = safeDecodeParam(runPlanMatch[1]);
      const run = id === null ? undefined : RING_RUNS.get(id);
      if (!run) return sendJson(res, 404, { error: 'run_not_found' });
      if (run.status !== 'running' && run.status !== 'waiting_approval') {
        return sendJson(res, 409, { error: 'run_finished: the run already ended' });
      }
      const body = await readJsonBody(req).catch(() => ({}));
      const remove = new Set(Array.isArray(body.remove_steps) ? body.remove_steps : []);
      const stepById = (sid) => run.plan.steps.find((s) => s.id === sid);
      for (const sid of remove) {
        const st = stepById(sid);
        if (!st || st.status !== 'pending') {
          return sendJson(res, 409, { error: `step_not_pending: step ${sid} is not pending` });
        }
      }
      for (const sid of Object.keys(body.set_intent ?? {})) {
        const st = stepById(sid);
        if (!st || st.status !== 'pending') {
          return sendJson(res, 409, { error: `step_not_pending: step ${sid} is not pending` });
        }
      }
      run.plan.steps = run.plan.steps.filter((s) => !remove.has(s.id));
      for (const [sid, intent] of Object.entries(body.set_intent ?? {})) {
        const step = run.plan.steps.find((s) => s.id === sid);
        if (step) step.title = String(intent);
      }
      for (const [letter, slots] of Object.entries(body.set_slots ?? {})) {
        for (const [key, value] of Object.entries(slots ?? {})) {
          const step = run.plan.steps.find((s) => s.id.startsWith(`${letter}.`) && typeof s.args[key] === 'string');
          if (step) step.args[key] = String(value);
        }
      }
      run.plan.revision += 1;
      ringEmit(run, 'plan', { plan: run.plan });
      return sendJson(res, 200, { ok: true, plan: run.plan });
    }

    const runMatch = path.match(/^\/api\/ring\/runs\/([^/]+)$/);
    if (req.method === 'GET' && runMatch) {
      const id = safeDecodeParam(runMatch[1]);
      const run = id === null ? undefined : RING_RUNS.get(id);
      if (!run) {
        if (id === 'rr_000000000001') return sendJson(res, 200, ringSeedSnapshot());
        return sendJson(res, 404, { error: 'run_not_found' });
      }
      return sendJson(res, 200, {
        run: ringSummary(run),
        plan: run.plan,
        pending_approval: run.pending,
        delegations: run.events.filter((f) => f.name === 'delegation').map((f) => f.data),
        artifacts: run.events.filter((f) => f.name === 'artifact').map((f) => f.data),
        last_seq: run.seq,
      });
    }
  }

  // Coworker v2 endpoints (CONTRACTS.md 5.3–5.6)
  const threadFilesMatch = path.match(/^\/api\/threads\/([^/]+)\/files$/);
  if (req.method === 'GET' && threadFilesMatch) {
    const tid = safeDecodeParam(threadFilesMatch[1]);
    return sendJson(res, 200, { files: RING_THREAD_FILES.get(tid) ?? [] });
  }

  if (req.method === 'GET' && path === '/api/routines') {
    const botId = url.searchParams.get('bot_id');
    const routines = botId ? RING_ROUTINES.filter((r) => r.bot_id === botId) : RING_ROUTINES;
    return sendJson(res, 200, { routines });
  }

  if (req.method === 'POST' && path === '/api/routines') {
    const body = await readJsonBody(req).catch(() => ({}));
    const title_sentence = String(body.title_sentence ?? '').trim();
    if (!title_sentence) return sendJson(res, 400, { error: 'invalid_input: title_sentence required' });
    const routine = {
      id: `rtn_${ringHex(6)}`,
      user_id: 'local:mock',
      bot_id: String(body.bot_id ?? 'lead'),
      title_sentence,
      trigger_kind: String(body.trigger_kind ?? 'schedule'),
      schedule: String(body.schedule ?? 'weekdays 09:00'),
      recipe_id: String(body.recipe_id ?? 'file_organize'),
      mode: String(body.mode ?? 'tell'),
      quiet_hours: String(body.quiet_hours ?? ''),
      missed_policy: body.missed_policy === 'run_once' ? 'run_once' : 'skip',
      overlap_policy: body.overlap_policy === 'wait' ? 'wait' : 'skip',
      run_location: body.run_location === 'main' ? 'main' : 'thread',
      enabled: true,
      fail_count: 0,
      last_status: 'queued',
      last_run_at: null,
      next_run_at: new Date(Date.now() + 86400_000).toISOString(),
      thread_id: body.thread_id ?? null,
    };
    RING_ROUTINES.unshift(routine);
    return sendJson(res, 201, { routine });
  }

  const routineRunNowMatch = path.match(/^\/api\/routines\/([^/]+)\/run$/);
  if (req.method === 'POST' && routineRunNowMatch) {
    const rid = safeDecodeParam(routineRunNowMatch[1]);
    const r = RING_ROUTINES.find((x) => x.id === rid);
    if (!r) return sendJson(res, 404, { error: 'routine_not_found' });
    const nowIso = new Date().toISOString();
    r.last_run_at = nowIso;
    r.last_status = 'done';
    const routine_run = {
      id: `rrn_${ringHex(6)}`,
      routine_id: r.id,
      run_id: `rr_${ringHex(6)}`,
      triggered_at: nowIso,
      finished_at: nowIso,
      gate_outcome: 'ran',
      notify_outcome: 'notified',
      status: 'completed',
      summary: `Completed "${r.title_sentence}" cleanly.`,
      error: null,
    };
    ROUTINE_RUNS_V2.unshift(routine_run);
    return sendJson(res, 200, { routine_run });
  }

  const routineRunsListMatch = path.match(/^\/api\/routines\/([^/]+)\/runs$/);
  if (req.method === 'GET' && routineRunsListMatch) {
    const rid = safeDecodeParam(routineRunsListMatch[1]);
    const limit = Math.min(100, Math.max(1, Number(url.searchParams.get('limit') ?? 20)));
    const runs = ROUTINE_RUNS_V2.filter((x) => x.routine_id === rid).slice(0, limit);
    return sendJson(res, 200, { runs });
  }

  const routinePatchMatch = path.match(/^\/api\/routines\/([^/]+)$/);
  if (req.method === 'PATCH' && routinePatchMatch) {
    const rid = safeDecodeParam(routinePatchMatch[1]);
    const body = await readJsonBody(req).catch(() => ({}));
    const r = RING_ROUTINES.find((x) => x.id === rid);
    if (!r) return sendJson(res, 404, { error: 'routine_not_found' });
    if (typeof body.enabled === 'boolean') r.enabled = body.enabled;
    if (typeof body.schedule === 'string') r.schedule = body.schedule;
    if (typeof body.quiet_hours === 'string') r.quiet_hours = body.quiet_hours;
    if (typeof body.mode === 'string') r.mode = body.mode;
    if (body.missed_policy === 'skip' || body.missed_policy === 'run_once') r.missed_policy = body.missed_policy;
    if (body.overlap_policy === 'skip' || body.overlap_policy === 'wait') r.overlap_policy = body.overlap_policy;
    if (body.run_location === 'thread' || body.run_location === 'main') r.run_location = body.run_location;
    return sendJson(res, 200, { routine: r });
  }

  if (req.method === 'DELETE' && routinePatchMatch) {
    const rid = safeDecodeParam(routinePatchMatch[1]);
    const idx = RING_ROUTINES.findIndex((x) => x.id === rid);
    if (idx < 0) return sendJson(res, 404, { error: 'routine_not_found' });
    RING_ROUTINES.splice(idx, 1);
    return sendJson(res, 200, { deleted: true, id: rid });
  }

  // --- CONTRACTS 5.4 /api/memory/* ---
  if (req.method === 'GET' && path === '/api/memory') {
    const botId = url.searchParams.get('bot_id') || '';
    const rows = botId ? COWORKER_MEMORY_V2.filter((m) => m.bot_id === botId) : COWORKER_MEMORY_V2;
    return sendJson(res, 200, {
      about_me: ABOUT_ME_V2,
      coworker_memory: {
        always: rows.filter((m) => m.inclusion === 'always'),
        relevant: rows.filter((m) => m.inclusion === 'relevant'),
      },
      stats: computeMemoryStats(botId || undefined),
    });
  }

  if (req.method === 'POST' && path === '/api/memory') {
    const body = await readJsonBody(req).catch(() => ({}));
    const target = body.target === 'about_me' ? 'about_me' : 'coworker';
    const value = String(body.value ?? '').trim();
    const key = String(body.key ?? 'note').trim() || 'note';
    const kind = String(body.kind ?? 'fact').trim() || 'fact';
    if (!value) return sendJson(res, 400, { error: 'invalid_input: value is required' });
    const botId = String(body.bot_id ?? 'analyst');
    const stats = computeMemoryStats(botId);

    if (target === 'about_me') {
      const existing = ABOUT_ME_V2.find((m) => m.category === kind && m.key === key);
      if (existing) {
        const delta = value.length - existing.value.length;
        if (stats.about_me_chars + delta > ABOUT_ME_CAP) {
          return sendJson(res, 409, { error: `memory_full: About me limit is ${ABOUT_ME_CAP} characters` });
        }
        const prev = { ...existing };
        existing.value = value;
        existing.updated_at = new Date().toISOString();
        const journal_id = `mj_${ringHex(5)}`;
        MEMORY_JOURNAL_V2.unshift({
          journal_id,
          target_kind: 'profile',
          bot_id: null,
          item_key: existing.key,
          op: 'update',
          before_json: JSON.stringify({ key: prev.key, value: prev.value }),
          after_json: JSON.stringify({ key: existing.key, value: existing.value }),
          source_run_id: null,
          tainted: false,
          undone: false,
          created_at: new Date().toISOString(),
          undone_at: null,
          snapshot: { action: 'update', target: 'about_me', prev },
        });
        return sendJson(res, 200, { item: existing, journal_id });
      }
      if (stats.about_me_chars + value.length > ABOUT_ME_CAP) {
        return sendJson(res, 409, { error: `memory_full: About me limit is ${ABOUT_ME_CAP} characters` });
      }
      const id = ++memoryV2NextId + 100;
      const item = {
        id,
        category: kind,
        key,
        value,
        source_run_id: '',
        confidence: 1,
        tainted: false,
        updated_at: new Date().toISOString(),
      };
      ABOUT_ME_V2.push(item);
      const journal_id = `mj_${ringHex(5)}`;
      MEMORY_JOURNAL_V2.unshift({
        journal_id,
        target_kind: 'profile',
        bot_id: null,
        item_key: key,
        op: 'add',
        before_json: null,
        after_json: JSON.stringify({ key, value }),
        source_run_id: null,
        tainted: false,
        undone: false,
        created_at: new Date().toISOString(),
        undone_at: null,
        snapshot: { action: 'add', target: 'about_me', id },
      });
      return sendJson(res, 201, { item, journal_id });
    }

    if (stats.coworker_chars + value.length > COWORKER_MEMORY_CAP) {
      return sendJson(res, 409, {
        error: `memory_full: Coworker memory limit (${COWORKER_MEMORY_CAP} chars) reached`,
      });
    }
    const id = `mem_${++memoryV2NextId}`;
    const item = {
      id,
      bot_id: botId,
      kind,
      key,
      value,
      inclusion: body.inclusion === 'relevant' ? 'relevant' : 'always',
      quote: body.quote ?? null,
      source_run_id: '',
      updated_at: new Date().toISOString(),
    };
    COWORKER_MEMORY_V2.push(item);
    const journal_id = `mj_${ringHex(5)}`;
    MEMORY_JOURNAL_V2.unshift({
      journal_id,
      target_kind: 'memory',
      bot_id: botId,
      item_key: key,
      op: 'add',
      before_json: null,
      after_json: JSON.stringify({ key, value }),
      source_run_id: null,
      tainted: false,
      undone: false,
      created_at: new Date().toISOString(),
      undone_at: null,
      snapshot: { action: 'add', target: 'coworker', id },
    });
    return sendJson(res, 201, { item, journal_id });
  }

  if (req.method === 'GET' && path === '/api/memory/journal') {
    const limit = Math.min(100, Math.max(1, Number(url.searchParams.get('limit') ?? 50)));
    return sendJson(res, 200, {
      entries: MEMORY_JOURNAL_V2.slice(0, limit).map(({ snapshot: _snap, ...rest }) => rest),
    });
  }

  const memUndoMatch = path.match(/^\/api\/memory\/undo\/([^/]+)$/);
  if (req.method === 'POST' && memUndoMatch) {
    const jid = safeDecodeParam(memUndoMatch[1]);
    if (!jid) return sendJson(res, 400, { error: 'invalid_encoding' });
    const jEntry = MEMORY_JOURNAL_V2.find((j) => j.journal_id === jid);
    if (jEntry) {
      if (jEntry.undone) {
        return sendJson(res, 409, { error: 'not_undoable: journal entry already undone' });
      }
      const snap = jEntry.snapshot;
      if (snap?.action === 'add') {
        if (snap.target === 'about_me') {
          const i = ABOUT_ME_V2.findIndex((x) => x.id === snap.id);
          if (i >= 0) ABOUT_ME_V2.splice(i, 1);
        } else {
          const i = COWORKER_MEMORY_V2.findIndex((x) => x.id === snap.id);
          if (i >= 0) COWORKER_MEMORY_V2.splice(i, 1);
        }
      } else if (snap?.action === 'update' && snap.prev) {
        if (snap.target === 'about_me') {
          const i = ABOUT_ME_V2.findIndex((x) => x.id === snap.prev.id);
          if (i >= 0) ABOUT_ME_V2[i] = { ...snap.prev };
        } else {
          const i = COWORKER_MEMORY_V2.findIndex((x) => x.id === snap.prev.id);
          if (i >= 0) COWORKER_MEMORY_V2[i] = { ...snap.prev };
        }
      } else if (snap?.action === 'delete' && snap.prev) {
        if (snap.target === 'about_me') ABOUT_ME_V2.push({ ...snap.prev });
        else COWORKER_MEMORY_V2.push({ ...snap.prev });
      } else if (snap?.action === 'clear' && Array.isArray(snap.items)) {
        for (const row of snap.items) {
          if (snap.target === 'about_me') ABOUT_ME_V2.push({ ...row });
          else COWORKER_MEMORY_V2.push({ ...row });
        }
      }
      jEntry.undone = true;
      jEntry.undone_at = new Date().toISOString();
      return sendJson(res, 200, { undone: true, journal_id: jid });
    }
    if (RING_UNDONE.has(jid)) {
      return sendJson(res, 409, { error: 'not_undoable: already undone' });
    }
    RING_UNDONE.add(jid);
    return sendJson(res, 200, { undone: true, journal_id: jid });
  }

  if (req.method === 'POST' && path === '/api/memory/clear') {
    const body = await readJsonBody(req).catch(() => ({}));
    const target = body.target === 'about_me' ? 'about_me' : 'coworker';
    const botId = body.bot_id ? String(body.bot_id) : undefined;
    if (target === 'about_me') {
      const removed = ABOUT_ME_V2.splice(0, ABOUT_ME_V2.length);
      if (removed.length === 0) return sendJson(res, 200, { cleared: 0, journal_id: '' });
      const journal_id = `mj_${ringHex(5)}`;
      MEMORY_JOURNAL_V2.unshift({
        journal_id,
        target: 'about_me',
        bot_id: null,
        op: 'delete',
        summary: `Cleared ${removed.length} profile note${removed.length === 1 ? '' : 's'} from About me`,
        quote: null,
        item_id: null,
        undone: false,
        created_at: new Date().toISOString(),
        snapshot: { action: 'clear', target: 'about_me', items: removed },
      });
      return sendJson(res, 200, { cleared: removed.length, journal_id });
    }
    const removed = [];
    for (let i = COWORKER_MEMORY_V2.length - 1; i >= 0; i--) {
      if (!botId || COWORKER_MEMORY_V2[i].bot_id === botId) {
        removed.unshift(...COWORKER_MEMORY_V2.splice(i, 1));
      }
    }
    if (removed.length === 0) return sendJson(res, 200, { cleared: 0, journal_id: '' });
    const journal_id = `mj_${ringHex(5)}`;
    MEMORY_JOURNAL_V2.unshift({
      journal_id,
      target: 'coworker',
      bot_id: botId ?? null,
      op: 'delete',
      summary: `Cleared ${removed.length} memor${removed.length === 1 ? 'y' : 'ies'} from ${botId ?? 'coworkers'}`,
      quote: null,
      item_id: null,
      undone: false,
      created_at: new Date().toISOString(),
      snapshot: { action: 'clear', target: 'coworker', items: removed },
    });
    return sendJson(res, 200, { cleared: removed.length, journal_id });
  }

  const memItemMatch = path.match(/^\/api\/memory\/([^/]+)$/);
  if (req.method === 'PATCH' && memItemMatch) {
    const id = safeDecodeParam(memItemMatch[1]);
    const body = await readJsonBody(req).catch(() => ({}));
    const cwItem = COWORKER_MEMORY_V2.find((m) => String(m.id) === id);
    if (cwItem) {
      const prev = { ...cwItem };
      if (typeof body.value === 'string') {
        const nextVal = body.value.trim();
        if (!nextVal) return sendJson(res, 400, { error: 'invalid_input: empty value' });
        const stats = computeMemoryStats(cwItem.bot_id);
        if (stats.coworker_chars - cwItem.value.length + nextVal.length > COWORKER_MEMORY_CAP) {
          return sendJson(res, 409, { error: `memory_full: exceeds ${COWORKER_MEMORY_CAP} char cap` });
        }
        cwItem.value = nextVal;
      }
      if (body.inclusion === 'always' || body.inclusion === 'relevant') {
        cwItem.inclusion = body.inclusion;
      }
      cwItem.updated_at = new Date().toISOString();
      const journal_id = `mj_${ringHex(5)}`;
      MEMORY_JOURNAL_V2.unshift({
        journal_id,
        target_kind: 'memory',
        bot_id: cwItem.bot_id,
        item_key: cwItem.key,
        op: 'update',
        before_json: JSON.stringify({ key: prev.key, value: prev.value }),
        after_json: JSON.stringify({ key: cwItem.key, value: cwItem.value }),
        source_run_id: null,
        tainted: false,
        undone: false,
        created_at: new Date().toISOString(),
        undone_at: null,
        snapshot: { action: 'update', target: 'coworker', prev },
      });
      return sendJson(res, 200, { item: cwItem, journal_id });
    }
    const amItem = ABOUT_ME_V2.find((m) => String(m.id) === id);
    if (amItem) {
      const prev = { ...amItem };
      if (typeof body.value === 'string') {
        const nextVal = body.value.trim();
        if (!nextVal) return sendJson(res, 400, { error: 'invalid_input: empty value' });
        const stats = computeMemoryStats();
        if (stats.about_me_chars - amItem.value.length + nextVal.length > ABOUT_ME_CAP) {
          return sendJson(res, 409, { error: `memory_full: exceeds ${ABOUT_ME_CAP} char cap` });
        }
        amItem.value = nextVal;
      }
      amItem.updated_at = new Date().toISOString();
      const journal_id = `mj_${ringHex(5)}`;
      MEMORY_JOURNAL_V2.unshift({
        journal_id,
        target: 'about_me',
        bot_id: null,
        op: 'update',
        summary: `Updated profile: ${amItem.value.slice(0, 60)}`,
        quote: null,
        item_id: String(amItem.id),
        undone: false,
        created_at: new Date().toISOString(),
        snapshot: { action: 'update', target: 'about_me', prev },
      });
      return sendJson(res, 200, { item: amItem, journal_id });
    }
    return sendJson(res, 404, { error: 'memory_not_found' });
  }

  if (req.method === 'DELETE' && memItemMatch) {
    const id = safeDecodeParam(memItemMatch[1]);
    const target = url.searchParams.get('target') === 'about_me' ? 'about_me' : 'coworker';
    if (target === 'about_me') {
      const idx = ABOUT_ME_V2.findIndex((m) => String(m.id) === id);
      if (idx < 0) return sendJson(res, 404, { error: 'memory_not_found' });
      const [removed] = ABOUT_ME_V2.splice(idx, 1);
      const journal_id = `mj_${ringHex(5)}`;
      MEMORY_JOURNAL_V2.unshift({
        journal_id,
        target_kind: 'profile',
        bot_id: null,
        item_key: removed.key,
        op: 'delete',
        before_json: JSON.stringify({ key: removed.key, value: removed.value }),
        after_json: null,
        source_run_id: null,
        tainted: false,
        undone: false,
        created_at: new Date().toISOString(),
        undone_at: null,
        snapshot: { action: 'delete', target: 'about_me', prev: removed },
      });
      return sendJson(res, 200, { deleted: true, journal_id });
    }
    const idx = COWORKER_MEMORY_V2.findIndex((m) => String(m.id) === id);
    if (idx < 0) return sendJson(res, 404, { error: 'memory_not_found' });
    const [removed] = COWORKER_MEMORY_V2.splice(idx, 1);
    const journal_id = `mj_${ringHex(5)}`;
    MEMORY_JOURNAL_V2.unshift({
      journal_id,
      target_kind: 'memory',
      bot_id: removed.bot_id,
      item_key: removed.key,
      op: 'delete',
      before_json: JSON.stringify({ key: removed.key, value: removed.value }),
      after_json: null,
      source_run_id: null,
      tainted: false,
      undone: false,
      created_at: new Date().toISOString(),
      undone_at: null,
      snapshot: { action: 'delete', target: 'coworker', prev: removed },
    });
    return sendJson(res, 200, { deleted: true, journal_id });
  }

  // --- CONTRACTS 5.5 /api/inbox/* ---
  if (req.method === 'GET' && path === '/api/inbox/brief') {
    const date = url.searchParams.get('date') || new Date().toISOString().slice(0, 10);
    return sendJson(res, 200, {
      date,
      generated_at: new Date().toISOString(),
      llm_used: false,
      sections: [
        {
          title: 'Completed overnight',
          bullets: [
            { text: 'Budget variance summary finished (-4.2% under baseline across 3 categories)', scope: 'analyst' },
            { text: 'Morning folder check scanned Downloads with zero conflicts', scope: 'monitor' },
          ],
        },
        {
          title: 'Needs your check',
          bullets: [
            { text: 'Weekly summary email draft for Priya Nair awaiting confirmation', scope: 'writer' },
          ],
        },
      ],
    });
  }

  if (req.method === 'GET' && path === '/api/inbox') {
    const tab = url.searchParams.get('tab');
    const limit = Math.min(100, Math.max(1, Number(url.searchParams.get('limit') ?? 50)));
    const items = tab ? INBOX_ITEMS_V2.filter((i) => i.tab === tab) : INBOX_ITEMS_V2;
    return sendJson(res, 200, {
      items: items.slice(0, limit),
      counts: computeInboxCounts(),
    });
  }

  const inboxResolveMatch = path.match(/^\/api\/inbox\/([^/]+)\/resolve$/);
  if (req.method === 'POST' && inboxResolveMatch) {
    const itemId = safeDecodeParam(inboxResolveMatch[1]);
    const item = INBOX_ITEMS_V2.find((i) => i.item_id === itemId);
    if (!item) return sendJson(res, 404, { error: 'inbox_item_not_found' });
    const body = await readJsonBody(req).catch(() => ({}));
    const action = String(body.action ?? '');
    const tier = item.ref_json?.tier ?? 'confirm';
    const isEmail = item.ref_json?.preview?.kind === 'email';
    if (action === 'approve_always' && (tier === 'strict' || isEmail)) {
      return sendJson(res, 403, { error: 'forbidden: always_allow is not allowed on strict actions' });
    }
    const cardStatus = action === 'deny' ? 'denied' : 'resolved';
    item.tab = 'done';
    item.resolved_at = new Date().toISOString();
    item.read_at = item.read_at ?? item.resolved_at;
    item.ref_json = {
      ...(item.ref_json ?? {}),
      card_status: cardStatus,
      resolution: action,
      ...(body.answer ? { answer: String(body.answer) } : {}),
      ...(body.edits ? { edits: body.edits } : {}),
    };
    return sendJson(res, 200, { item, card_status: cardStatus });
  }

  // --- CONTRACTS 5.2 /api/discovery/* ---
  if (req.method === 'GET' && path === '/api/discovery/status') {
    return sendJson(res, 200, DISCOVERY_STATE_V2);
  }

  if (req.method === 'POST' && path === '/api/discovery/profile') {
    const profiles = VAULT_SOURCES_V2.map((src) => ({
      source_id: src.source_id,
      kind: src.kind,
      row_count: src.scope === 'finance' ? 148 : 312,
      entity_columns: src.scope === 'finance' ? ['cost_center', 'budget_code'] : ['project_id', 'vendor_name'],
      metric_columns: src.scope === 'finance' ? ['actual_spend', 'baseline_amount'] : ['tasks_completed', 'open_items'],
      timestamp_column: 'recorded_at',
      sample_headings: src.scope === 'finance' ? ['Q3 Baseline', 'Variance Summary'] : ['Operations Digest', 'Vendor Onboarding'],
    }));
    DISCOVERY_STATE_V2.sources_profiled = profiles.length;
    return sendJson(res, 200, { profiles });
  }

  if (req.method === 'POST' && path === '/api/discovery/draft') {
    const draft = {
      version: 1,
      confirmed: false,
      org_kind_guess: 'project operations & budget workspace',
      glossary: {
        baseline: 'Signed quarterly budget workbook',
        digest: 'Nightly plain-Markdown summary built from scoped workspace metrics',
      },
      entities: [
        { name: 'Project', plural: 'projects', id_column: 'project_id', sources: ['src_ops_docs'] },
        { name: 'Cost Center', plural: 'cost centers', id_column: 'cost_center', sources: ['src_finance_sheets'] },
      ],
      metrics: [
        { name: 'Budget variance', unit: '%', entity: 'Cost Center', source_column: 'actual_spend', good_direction: 'lower' },
        { name: 'Open items', unit: 'count', entity: 'Project', source_column: 'open_items', good_direction: 'lower' },
      ],
      events: ['document_added', 'threshold_alert', 'weekly_digest_ready'],
      suggested_scopes: ['operations', 'finance'],
      suggested_coworkers: [
        {
          id: 'analyst',
          role_template: 'analyst',
          display_name: 'Budget Analyst',
          persona: 'Calm, precise. Compares metrics against baseline and cites rows.',
          greeting: 'Ready to inspect tables, compare periods, and verify calculations.',
        },
        {
          id: 'monitor',
          role_template: 'monitor',
          display_name: 'Schedule Monitor',
          persona: 'Quiet watcher. Flags unexpected changes without noise.',
          greeting: 'I watch your connected folders and notify you only when something shifts.',
        },
        {
          id: 'writer',
          role_template: 'writer',
          display_name: 'Brief Writer',
          persona: 'Concise colleague. Drafts clear summaries and verifies every number.',
          greeting: 'Tell me who needs an update and I will draft it for your sign-off.',
        },
      ],
      suggested_routines: [
        {
          title_sentence: 'Morning folder check',
          trigger_kind: 'schedule',
          schedule: 'weekdays 08:30',
          recipe_id: 'file_organize',
          mode: 'tell',
        },
        {
          title_sentence: 'Weekly summary draft',
          trigger_kind: 'schedule',
          schedule: 'fridays 16:00',
          recipe_id: 'email_summary',
          mode: 'act',
        },
      ],
    };
    return sendJson(res, 200, { draft, validation_warnings: [] });
  }

  if (req.method === 'POST' && path === '/api/discovery/confirm') {
    const body = await readJsonBody(req).catch(() => ({}));
    const domain = body.domain ?? {};
    domain.confirmed = true;
    DISCOVERY_STATE_V2 = {
      has_domain: true,
      confirmed: true,
      sources_profiled: VAULT_SOURCES_V2.length,
      domain,
    };
    const coworkers_provisioned = Array.isArray(domain.suggested_coworkers)
      ? domain.suggested_coworkers.map((c) => c.id || c.display_name)
      : ['analyst', 'monitor', 'writer'];
    return sendJson(res, 200, {
      confirmed: true,
      confirmed_at: new Date().toISOString(),
      coworkers_provisioned,
    });
  }

  // --- CONTRACTS 5.1 /api/vault/* (scoped & clearance filtered per A2/A3) ---
  if (req.method === 'GET' && path === '/api/vault/sources') {
    return sendJson(res, 200, { sources: VAULT_SOURCES_V2 });
  }

  if (req.method === 'POST' && path === '/api/vault/sources') {
    const body = await readJsonBody(req).catch(() => ({}));
    const location = String(body.location ?? '').trim();
    if (!location) return sendJson(res, 400, { error: 'invalid_input: location path is required' });
    const source = {
      source_id: `src_${ringHex(4)}`,
      kind: String(body.kind ?? 'folder'),
      location,
      scope: String(body.scope ?? 'operations'),
      labels: Array.isArray(body.labels) ? body.labels : ['documents'],
      clearance: String(body.clearance ?? 'internal'),
      retention_days: Number(body.retention_days ?? 90),
      enabled: true,
      last_polled_at: null,
    };
    VAULT_SOURCES_V2.push(source);
    return sendJson(res, 201, { source });
  }

  const vaultSourceMatch = path.match(/^\/api\/vault\/sources\/([^/]+)$/);
  if (req.method === 'DELETE' && vaultSourceMatch) {
    const sid = safeDecodeParam(vaultSourceMatch[1]);
    const idx = VAULT_SOURCES_V2.findIndex((s) => s.source_id === sid);
    if (idx < 0) return sendJson(res, 404, { error: 'source_not_found' });
    VAULT_SOURCES_V2.splice(idx, 1);
    return sendJson(res, 200, { deleted: true, source_id: sid });
  }

  // Clearance helper: callers only see up to query ?clearance= or default 'confidential' (so restricted note is hidden!)
  if (req.method === 'GET' && path === '/api/vault/tree') {
    const scopeFilter = url.searchParams.get('scope') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const notes = visibleVaultNotes(clearance, scopeFilter);
    const byScope = new Map();
    for (const n of notes) {
      if (!byScope.has(n.scope)) byScope.set(n.scope, []);
      byScope.get(n.scope).push({
        path: n.path,
        kind: n.kind,
        name: n.path.split('/').pop(),
        title: n.title,
        date: n.date ?? null,
        tags: n.tags ?? [],
        anomaly_count: n.anomaly_count ?? 0,
      });
    }
    return sendJson(res, 200, {
      scopes: [...byScope.entries()].map(([scope, nodes]) => ({ scope, nodes })),
    });
  }

  if (req.method === 'GET' && path === '/api/vault/note') {
    const notePath = url.searchParams.get('path') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const visible = visibleVaultNotes(clearance);
    const note = visible.find((n) => n.path === notePath);
    if (!note) return sendJson(res, 404, { error: 'note_not_found' });
    const links = extractWikiLinks(note.content_md).filter((p) => visible.some((v) => v.path === p));
    return sendJson(res, 200, {
      path: note.path,
      scope: note.scope,
      title: note.title,
      kind: note.kind,
      date: note.date ?? null,
      tags: note.tags,
      anomaly_count: note.anomaly_count ?? 0,
      sha256: crypto.createHash('sha256').update(note.content_md).digest('hex'),
      content_md: note.content_md,
      links,
      frontmatter: { title: note.title, kind: note.kind, date: note.date ?? null },
    });
  }

  if (req.method === 'GET' && path === '/api/vault/backlinks') {
    const notePath = url.searchParams.get('path') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const visible = visibleVaultNotes(clearance);
    const backlinks = visible
      .filter((other) => other.path !== notePath && extractWikiLinks(other.content_md).includes(notePath))
      .map((other) => {
        const line = other.content_md.split('\n').find((l) => l.includes(notePath.replace(/\.md$/, ''))) ?? other.title;
        return { source_path: other.path, title: other.title, snippet: line.trim() };
      });
    return sendJson(res, 200, { path: notePath, backlinks });
  }

  if (req.method === 'GET' && path === '/api/vault/tags') {
    const scopeFilter = url.searchParams.get('scope') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const visible = visibleVaultNotes(clearance, scopeFilter);
    const tagMap = new Map();
    for (const n of visible) {
      for (const t of n.tags) {
        tagMap.set(t, (tagMap.get(t) ?? 0) + 1);
      }
    }
    return sendJson(res, 200, {
      scope: scopeFilter || null,
      tags: [...tagMap.entries()].map(([tag, count]) => ({ tag, count })),
    });
  }

  if (req.method === 'GET' && path === '/api/vault/graph') {
    const scopeFilter = url.searchParams.get('scope') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const visible = visibleVaultNotes(clearance, scopeFilter);
    const visibleSet = new Set(visible.map((n) => n.path));
    const edges = [];
    const degreeMap = new Map();
    for (const n of visible) {
      for (const tgt of extractWikiLinks(n.content_md)) {
        if (visibleSet.has(tgt)) {
          edges.push({ source: n.path, target: tgt, kind: 'wikilink' });
          degreeMap.set(n.path, (degreeMap.get(n.path) ?? 0) + 1);
          degreeMap.set(tgt, (degreeMap.get(tgt) ?? 0) + 1);
        }
      }
    }
    return sendJson(res, 200, {
      nodes: visible.map((n) => ({
        path: n.path,
        kind: n.kind,
        scope: n.scope,
        degree: degreeMap.get(n.path) ?? 0,
      })),
      edges,
    });
  }

  if (req.method === 'GET' && path === '/api/vault/calendar') {
    const month = url.searchParams.get('month') || TODAY_DATE.slice(0, 7);
    const scopeFilter = url.searchParams.get('scope') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const visible = visibleVaultNotes(clearance, scopeFilter);
    const days = visible
      .filter((n) => n.kind === 'daily' && n.date && n.date.startsWith(month))
      .map((n) => ({ date: n.date, path: n.path, title: n.title, anomaly_count: n.anomaly_count ?? 0 }));
    return sendJson(res, 200, { month, days });
  }

  if (req.method === 'GET' && path === '/api/vault/search') {
    const q = (url.searchParams.get('q') || '').trim().toLowerCase();
    const scopeFilter = url.searchParams.get('scope') || '';
    const clearance = url.searchParams.get('clearance') || 'confidential';
    const limit = Math.min(50, Math.max(1, Number(url.searchParams.get('limit') ?? 20)));
    const visible = visibleVaultNotes(clearance, scopeFilter);
    const hits = visible
      .filter((n) => !q || n.title.toLowerCase().includes(q) || n.content_md.toLowerCase().includes(q) || n.tags.some((t) => t.includes(q)))
      .slice(0, limit)
      .map((n, idx) => ({
        path: n.path,
        title: n.title,
        scope: n.scope,
        snippet: n.content_md.split('\n').find((l) => l.trim() && !l.startsWith('#')) ?? n.title,
        score: 0.9 - idx * 0.05,
      }));
    return sendJson(res, 200, { hits });
  }

  if (req.method === 'POST' && path === '/api/vault/digest/run') {
    const body = await readJsonBody(req).catch(() => ({}));
    if (!body.date || typeof body.date !== 'string') {
      return sendJson(res, 422, { error: 'missing field: date' });
    }
    const scope = body.scope || 'operations';
    const date = body.date;
    return sendJson(res, 200, { digests_written: 1, notes: [`${scope}/daily/${date}.md`] });
  }

  if (req.method === 'POST' && path === '/api/vault/export') {
    const body = await readJsonBody(req).catch(() => ({}));
    const dest = String(body.dest_dir ?? '').trim();
    if (!dest || dest.includes('..') || /^[A-Za-z]:\\/.test(dest) && !dest.includes('exports')) {
      return sendJson(res, 400, { error: 'export_path_outside_root: destination must stay inside vault/exports' });
    }
    return sendJson(res, 200, { exported_files: 4, scope: String(body.scope ?? 'operations'), dest_dir: dest });
  }

  // --- Mock Code config route (prevents #/code redirect during GUI screenshots) ---
  if (req.method === 'GET' && path === '/api/code/config') {
    return sendJson(res, 200, {
      enabled: true,
      repo_root: '/mock/workspace',
      context_window: 128000,
    });
  }

  // --- Mock /api/ring/mail/* routes (matches crates/sovereign/src/ring_api.rs) ---
  const mockMailAccount = {
    user_id: 'local:owner',
    email_address: 'owner@workspace.local',
    display_name: 'Owner',
    smtp_username: 'owner',
    enabled: true,
    has_password: false,
  };
  const mockMailMessages = [
    {
      id: 'mail-1',
      folder: 'inbox',
      from_address: 'priya.nair@workspace.local',
      to_addresses: ['owner@workspace.local'],
      subject: 'Q3 budget variance notes',
      snippet: 'Thanks for sending the updated variance workbook.',
      body_text: 'Hi,\n\nThanks for sending the updated variance workbook. Everything matches our review notes.\n\nBest,\nPriya',
      source: 'local',
      unread: true,
      sent_at: '2026-12-28T09:12:00Z',
      has_attachments: false,
    },
    {
      id: 'mail-2',
      folder: 'sent',
      from_address: 'owner@workspace.local',
      to_addresses: ['priya.nair@workspace.local'],
      subject: 'Weekly budget & milestone summary',
      snippet: 'Total spend is 4.2% under baseline across 3 categories.',
      body_text: 'Hello Priya,\n\nTotal spend is 4.2% under baseline across 3 categories. The workbook is attached for review.\n\nBest,',
      source: 'local',
      unread: false,
      sent_at: '2026-12-28T08:40:00Z',
      has_attachments: true,
      attachments: [{ name: 'Q3_Budget_Summary.xlsx', size: 48120, content_type: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet' }],
    },
  ];
  if (path.startsWith('/api/ring/mail/')) {
    if (req.method === 'GET' && path === '/api/ring/mail/messages') {
      const folder = String(url.searchParams.get('folder') ?? 'inbox').toLowerCase();
      const q = String(url.searchParams.get('q') ?? '').trim().toLowerCase();
      const list = mockMailMessages
        .filter((m) => !folder || m.folder === folder)
        .filter((m) => !q || `${m.subject} ${m.from_address} ${m.snippet ?? ''}`.toLowerCase().includes(q))
        .map(({ body_text: _bt, attachments: _at, ...summary }) => summary);
      return sendJson(res, 200, { reader: 'local', account: mockMailAccount, messages: list });
    }
    const msgMatch = path.match(/^\/api\/ring\/mail\/messages\/([^/]+)$/);
    if (req.method === 'GET' && msgMatch) {
      const id = decodeURIComponent(msgMatch[1]);
      const found = mockMailMessages.find((m) => m.id === id) ?? mockMailMessages[0];
      return sendJson(res, 200, { message: found });
    }
    const readMatch = path.match(/^\/api\/ring\/mail\/messages\/([^/]+)\/read$/);
    if (req.method === 'POST' && readMatch) {
      return sendJson(res, 200, { ok: true });
    }
    if (req.method === 'GET' && path === '/api/ring/mail/accounts') {
      return sendJson(res, 200, { accounts: [mockMailAccount] });
    }
    const acctMatch = path.match(/^\/api\/ring\/mail\/accounts\/([^/]+)$/);
    if (req.method === 'PUT' && acctMatch) {
      const body = await readJsonBody(req).catch(() => ({}));
      return sendJson(res, 200, {
        account: { ...mockMailAccount, ...body, user_id: decodeURIComponent(acctMatch[1]) },
      });
    }
    if (req.method === 'DELETE' && acctMatch) {
      return sendJson(res, 200, { ok: true });
    }
    if (req.method === 'GET' && path === '/api/ring/mail/peers') {
      return sendJson(res, 200, { peers: [] });
    }
    if (req.method === 'POST' && path === '/api/ring/mail/peers') {
      const body = await readJsonBody(req).catch(() => ({}));
      return sendJson(res, 201, {
        peer: {
          id: 'peer-1',
          name: String(body.name ?? 'LAN peer'),
          host: String(body.host ?? '127.0.0.1'),
          port: Number(body.port ?? 2525),
          tls_mode: String(body.tls_mode ?? 'starttls'),
          enabled: true,
        },
      });
    }
    const peerMatch = path.match(/^\/api\/ring\/mail\/peers\/([^/]+)$/);
    if (req.method === 'DELETE' && peerMatch) {
      return sendJson(res, 200, { ok: true });
    }
    if (req.method === 'POST' && path === '/api/ring/mail/test') {
      return sendJson(res, 200, { ok: true, message: 'Mock mail connection ok.' });
    }
  }

  return sendJson(res, 404, { error: 'unknown_endpoint' });
});

server.listen(PORT, HOST, () => {
  console.log(`MAOS Sovereign mock API listening at http://${HOST}:${PORT} (token=${TOKEN})`);
});
