#!/usr/bin/env node
/*
 * verify-notch-v2.mjs — Sovereign Island v2 + Addendum A E2E, Visual Matrix,
 * Contrast Audit, and 60fps Morph Perf / GIF generator.
 *
 * Zero npm dependencies; Node 22+ + Edge CDP + Python Pillow (optional for GIF).
 */
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';

const REPO_ROOT = 'C:/maos-sovereign';
const DIST_DIR = path.join(REPO_ROOT, 'web-gui', 'dist');
const SHOTS_DIR = path.join(REPO_ROOT, 'docs', 'qa', 'notch-v2', 'shots');
fs.mkdirSync(SHOTS_DIR, { recursive: true });

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.json': 'application/json',
};

// Mutable mock state controlled by test stages
const scenario = {
  runs: [],
  pendingApproval: null,
  inboxItems: [],
  routines: [
    {
      id: 'rt_morning',
      user_id: 'local',
      bot_id: 'monitor',
      title_sentence: 'Morning Downloads check',
      trigger_kind: 'schedule',
      schedule: 'Weekdays 08:30',
      recipe_id: 'rec_1',
      mode: 'auto',
      enabled: true,
      fail_count: 0,
      next_run_at: new Date(Date.now() + 42_000).toISOString(),
    },
  ],
  sseClients: new Map(), // run_id -> Set<ServerResponse>
  calls: {
    approvals: [],
    inboxResolve: [],
    runsCreated: [],
  },
};

function resetScenario(over = {}) {
  for (const set of scenario.sseClients.values()) {
    for (const res of set) {
      try {
        res.end();
      } catch {
        // ignore
      }
    }
  }
  scenario.sseClients.clear();
  scenario.runs = over.runs ?? [];
  scenario.pendingApproval = over.pendingApproval ?? null;
  scenario.inboxItems = over.inboxItems ?? [];
  if (over.routines) scenario.routines = over.routines;
  scenario.calls.approvals = [];
  scenario.calls.inboxResolve = [];
  scenario.calls.runsCreated = [];
}

let sseSeq = 1;
function pushSse(runId, eventName, dataObj) {
  if (eventName === 'done') {
    scenario.runs = scenario.runs.map((r) =>
      r.run_id === runId ? { ...r, status: dataObj.status ?? 'completed' } : r,
    );
  }
  const set = scenario.sseClients.get(runId);
  if (!set) return 0;
  const payload = `id: ${sseSeq++}\nevent: ${eventName}\ndata: ${JSON.stringify(dataObj)}\n\n`;
  let count = 0;
  for (const res of set) {
    try {
      res.write(payload);
      count++;
    } catch {
      // ignore closed stream
    }
  }
  return count;
}

function readJsonBody(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      try {
        resolve(chunks.length ? JSON.parse(Buffer.concat(chunks).toString('utf8')) : {});
      } catch {
        resolve({});
      }
    });
  });
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  const p = url.pathname;

  if (p === '/api/health') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ status: 'ok', version: '0.1.0', mode: 'loopback' }));
  }
  if (p === '/api/status') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        model_resident: 'qwen2.5-7b-instruct',
        model_role: 'reasoning',
        gpu_queue_depth: 0,
        vram_used_mb: 3400,
        vram_total_mb: 8192,
        net_status: { status: 'clean' },
        audit_ok: true,
      }),
    );
  }
  if (p === '/api/netmon') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        root_pid: 4200,
        net_status: { status: 'clean' },
        observations: [],
      }),
    );
  }
  if (p === '/api/bots') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        bots: [
          { id: 'lead', name: 'Ring Lead', description: 'Front desk', model_role: 'reasoning', tools: [] },
          { id: 'analyst', name: 'Analyst', description: 'Analyses tables', model_role: 'reasoning', tools: [] },
          { id: 'writer', name: 'Doc Writer', description: 'Drafts documents', model_role: 'reasoning', tools: [] },
          { id: 'monitor', name: 'Monitor', description: 'Watches folders', model_role: 'vision', tools: [] },
        ],
      }),
    );
  }
  if (p === '/api/ring/config') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        agents: [
          { id: 'lead', name: 'Ring Lead', description: 'Front desk', avatar_color: 'teal', avatar_glyph: 'monogram' },
          { id: 'analyst', name: 'Analyst', description: 'Analyses tables', avatar_color: 'indigo', avatar_glyph: 'analyst' },
        ],
      }),
    );
  }
  if (p === '/api/models') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        models: [
          { id: 'qwen2.5-7b-instruct', role: 'reasoning', has_mmproj: false, resident: true, size_bytes: null },
        ],
      }),
    );
  }
  if (p === '/api/inbox/brief') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        date: '2026-12-14',
        llm_used: false,
        sections: [{ title: 'Highlights', bullets: [{ text: 'No open blockers.' }] }],
      }),
    );
  }
  if (p === '/api/discovery/status') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ status: 'idle', domain: null }));
  }
  if (p === '/api/vault/sources') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ sources: [] }));
  }
  if (p === '/api/audit') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ events: [] }));
  }
  if (p === '/api/ring/routines') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ routines: scenario.routines }));
  }
  if (p === '/api/ring/threads') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        threads: [
          { thread_id: 'th_mock_1', title: 'Weekly sales check', bot_id: 'analyst' },
        ],
      }),
    );
  }
  if (p === '/api/vault/tree') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        scopes: [
          {
            scope: 'operations',
            nodes: [
              { name: '2026-12-14.md', path: 'operations/daily/2026-12-14.md', title: 'Daily Digest', kind: 'note' },
            ],
          },
        ],
      }),
    );
  }
  if (p === '/api/ring/files') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        files: [
          { vpath: 'downloads:/weekly_sales.csv', name: 'weekly_sales.csv', kind: 'csv', role: 'read' },
        ],
      }),
    );
  }
  if (p === '/api/inbox') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(
      JSON.stringify({
        items: scenario.inboxItems,
        counts: { needs_you: scenario.inboxItems.length, fyi: 0, done: 0 },
      }),
    );
  }
  if (p.startsWith('/api/inbox/') && p.endsWith('/resolve') && req.method === 'POST') {
    const id = decodeURIComponent(p.slice('/api/inbox/'.length, -'/resolve'.length));
    const body = await readJsonBody(req);
    scenario.calls.inboxResolve.push({ id, body });
    scenario.inboxItems = scenario.inboxItems.filter((it) => it.item_id !== id);
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ resolved: true, item_id: id }));
  }
  if (p === '/api/ring/runs' && req.method === 'GET') {
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ runs: scenario.runs }));
  }
  if (p === '/api/ring/runs' && req.method === 'POST') {
    const body = await readJsonBody(req);
    const runId = `rr_mock_${scenario.calls.runsCreated.length + 1}`;
    scenario.calls.runsCreated.push(body);
    scenario.runs = [
      {
        run_id: runId,
        thread_id: 'th_mock_1',
        bot_id: body.bot_id ?? 'lead',
        prompt: body.prompt,
        summary: body.prompt.slice(0, 48),
        status: 'running',
        created_at: new Date().toISOString(),
      },
      ...scenario.runs,
    ];
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ run_id: runId, thread_id: 'th_mock_1', status: 'running' }));
  }
  if (p.startsWith('/api/ring/runs/') && p.endsWith('/events')) {
    const runId = decodeURIComponent(p.slice('/api/ring/runs/'.length, -'/events'.length));
    res.writeHead(200, {
      'Content-Type': 'text/event-stream',
      'Cache-Control': 'no-cache',
      Connection: 'keep-alive',
    });
    res.write(': connected\n\n');
    let set = scenario.sseClients.get(runId);
    if (!set) {
      set = new Set();
      scenario.sseClients.set(runId, set);
    }
    set.add(res);
    req.on('close', () => set.delete(res));
    return;
  }
  if (p.startsWith('/api/ring/runs/') && p.endsWith('/cancel') && req.method === 'POST') {
    const runId = decodeURIComponent(p.slice('/api/ring/runs/'.length, -'/cancel'.length));
    scenario.runs = scenario.runs.map((r) => (r.run_id === runId ? { ...r, status: 'cancelled' } : r));
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ ok: true, status: 'cancelled' }));
  }
  if (p.startsWith('/api/ring/runs/') && req.method === 'GET') {
    const runId = decodeURIComponent(p.slice('/api/ring/runs/'.length));
    const run = scenario.runs.find((r) => r.run_id === runId) ?? {
      run_id: runId,
      prompt: 'Mock task',
      status: 'running',
      created_at: new Date().toISOString(),
    };
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ run, pending_approval: scenario.pendingApproval }));
  }
  if (p.startsWith('/api/approvals/') && req.method === 'POST') {
    const id = decodeURIComponent(p.slice('/api/approvals/'.length));
    const body = await readJsonBody(req);
    scenario.calls.approvals.push({ id, body });
    const runId = scenario.runs[0]?.run_id ?? 'rr_1';
    scenario.pendingApproval = null;
    scenario.runs = scenario.runs.map((r) => (r.run_id === runId ? { ...r, status: 'completed' } : r));
    pushSse(runId, 'approval_resolved', { id, decision: body.allow ? 'allowed' : 'denied' });
    pushSse(runId, 'done', { status: 'completed', summary: 'Moved 3 invoice files cleanly.' });
    res.setHeader('Content-Type', 'application/json');
    return res.end(JSON.stringify({ ok: true, id, decision: body.allow ? 'allowed' : 'denied' }));
  }

  // Static files
  const rel = p === '/' ? 'index.html' : p.replace(/^\/+/, '');
  const full = path.join(DIST_DIR, rel);
  if (!fs.existsSync(full) || fs.statSync(full).isDirectory()) {
    res.statusCode = 404;
    return res.end('Not found');
  }
  res.setHeader('Content-Type', MIME[path.extname(full)] || 'application/octet-stream');
  fs.createReadStream(full).pipe(res);
});

await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const BASE_URL = `http://127.0.0.1:${server.address().port}`;
const notchUrl = `${BASE_URL}/?token=mocktok#/notch`;

const edgeExe = [
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
].find((p) => fs.existsSync(p));
if (!edgeExe) throw new Error('Microsoft Edge not found');

const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maos-notch-v2-'));
const edge = spawn(edgeExe, [
  '--headless=new',
  '--disable-gpu',
  '--no-first-run',
  '--remote-debugging-port=0',
  `--user-data-dir=${userDataDir}`,
  'about:blank',
]);

let wsUrl = null;
const deadline = Date.now() + 10_000;
while (!wsUrl && Date.now() < deadline) {
  const pf = path.join(userDataDir, 'DevToolsActivePort');
  if (fs.existsSync(pf)) {
    const lines = fs.readFileSync(pf, 'utf8').trim().split(/\r?\n/);
    if (lines.length >= 2) {
      const targets = await fetch(`http://127.0.0.1:${lines[0]}/json/list`).then((r) => r.json());
      const pg = targets.find((t) => t.type === 'page');
      if (pg) wsUrl = pg.webSocketDebuggerUrl;
    }
  }
  if (!wsUrl) await new Promise((r) => setTimeout(r, 100));
}
if (!wsUrl) throw new Error('Edge CDP endpoint did not start');

const ws = new WebSocket(wsUrl);
await new Promise((r) => ws.addEventListener('open', r, { once: true }));
let msgId = 0;
const pending = new Map();
const consoleErrors = [];
const pageErrors = [];
ws.addEventListener('message', (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && pending.has(m.id)) {
    const { resolve, reject } = pending.get(m.id);
    pending.delete(m.id);
    if (m.error) reject(new Error(m.error.message));
    else resolve(m.result);
  } else if (m.method === 'Runtime.consoleAPICalled' && m.params?.type === 'error') {
    consoleErrors.push(m.params.args?.map((a) => a.value ?? a.description).join(' '));
  } else if (m.method === 'Runtime.exceptionThrown') {
    const det = m.params.exceptionDetails;
    pageErrors.push(det?.exception?.description ?? det?.text ?? 'exception');
  }
});

function cdp(method, params = {}) {
  const id = ++msgId;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}
async function evalJs(expression) {
  const r = await cdp('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  return r.result?.value;
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitForSelector(sel, timeoutMs = 4000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    const ok = await evalJs(`Boolean(document.querySelector(${JSON.stringify(sel)}))`);
    if (ok) return true;
    await sleep(50);
  }
  throw new Error(`Timeout waiting for selector: ${sel}`);
}

let prevScriptId = null;

async function openNotch({ theme = 'dark', dpr = 1, w = 520, h = 420, tauriAutoExpand = true, backdropMode = 'acrylic', bgCss = '' } = {}) {
  await cdp('Emulation.setDeviceMetricsOverride', {
    width: w,
    height: h,
    deviceScaleFactor: dpr,
    mobile: false,
  });
  if (prevScriptId) {
    await cdp('Page.removeScriptToEvaluateOnNewDocument', { identifier: prevScriptId }).catch(() => undefined);
  }
  const added = await cdp('Page.addScriptToEvaluateOnNewDocument', {
    source: `
      if (location.protocol.startsWith('http')) {
        try { localStorage.setItem('maos-theme', ${JSON.stringify(theme)}); } catch {}
      }
      window.__NOTCH_INVOKES__ = [];
      window.__TAURI__ = {
        core: {
          invoke: async (cmd, args) => {
            window.__NOTCH_INVOKES__.push({ cmd, args });
            if (cmd === 'notch_backdrop_status') return { mode: ${JSON.stringify(backdropMode)}, acrylic: ${backdropMode === 'acrylic'} };
            if (cmd === 'notch_can_auto_expand') return ${tauriAutoExpand};
            if (cmd === 'notch_read_clipboard') return 'Q4 revenue rose 14% across North region.';
            return null;
          },
        },
        event: {
          listen: async () => () => {},
          emit: async () => {},
          emitTo: async () => {},
        },
      };
    `,
  });
  prevScriptId = added.identifier;
  await cdp('Page.navigate', { url: 'about:blank' });
  await cdp('Page.navigate', { url: notchUrl });
  await waitForSelector('[data-testid="notch-window"]');
  await sleep(150);
  if (bgCss) {
    await evalJs(`
      document.documentElement.style.background = ${JSON.stringify(bgCss)};
      document.body.style.background = ${JSON.stringify(bgCss)};
      document.body.style.minHeight = '100vh';
      document.body.style.paddingTop = '14px';
    `);
    await sleep(80);
  } else {
    await evalJs(`
      document.body.style.paddingTop = '10px';
      document.body.style.background = ${JSON.stringify(theme === 'light' ? 'rgb(242,243,245)' : 'rgb(22,24,28)')};
    `);
  }
}

async function captureNotch(filename, fullPage = false) {
  if (fullPage) {
    const { data } = await cdp('Page.captureScreenshot', { format: 'png' });
    fs.writeFileSync(path.join(SHOTS_DIR, filename), Buffer.from(data, 'base64'));
    return;
  }
  const box = await evalJs(`(() => {
    const el = document.querySelector('[data-testid="notch-window"]');
    const r = el.getBoundingClientRect();
    return {
      x: Math.max(0, Math.floor(r.left - 14)),
      y: Math.max(0, Math.floor(r.top - 10)),
      width: Math.ceil(r.width + 28),
      height: Math.ceil(r.height + 24),
    };
  })()`);
  const { data } = await cdp('Page.captureScreenshot', {
    format: 'png',
    clip: { ...box, scale: 1 },
  });
  fs.writeFileSync(path.join(SHOTS_DIR, filename), Buffer.from(data, 'base64'));
}

await cdp('Page.enable');
await cdp('Runtime.enable');

const results = { e2e: {}, matrix: [], contrast: [], perf: {} };

// ==================== E2E 1: Approval Ctrl+Enter ====================
resetScenario({
  runs: [{ run_id: 'rr_e2e1', bot_id: 'analyst', prompt: 'Organize invoice folder', status: 'running', created_at: new Date().toISOString() }],
});
await openNotch({ theme: 'dark', tauriAutoExpand: true });
await sleep(250);
pushSse('rr_e2e1', 'approval_required', {
  id: 'apr_e2e1',
  tool: 'move_files',
  summary: 'Move 3 invoice PDFs to Archive',
  tier: 'confirm',
  preview: { kind: 'file_ops' },
});
await waitForSelector('[data-testid="notch-approval-card"]');
await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', modifiers: 2, windowsVirtualKeyCode: 13 });
await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', modifiers: 2, windowsVirtualKeyCode: 13 });
await waitForSelector('[data-testid="notch-done"]');
const e2e1DoneText = await evalJs(`document.querySelector('[data-testid="notch-done"]')?.innerText`);
assert.equal(scenario.calls.approvals.length, 1);
assert.equal(scenario.calls.approvals[0].id, 'apr_e2e1');
assert.deepEqual(scenario.calls.approvals[0].body, { allow: true });
assert.ok(e2e1DoneText.includes('Moved 3 invoice files cleanly'));
results.e2e.e2e1 = { pass: true, approvalCall: scenario.calls.approvals[0], doneText: e2e1DoneText.trim() };

// ==================== E2E 2: Live token stream + markdown strip ====================
resetScenario({
  runs: [{ run_id: 'rr_e2e2', bot_id: 'analyst', prompt: 'Prepare revenue brief', status: 'running', created_at: new Date().toISOString() }],
});
await openNotch({ theme: 'dark' });
await waitForSelector('[data-testid="notch-working"]');
await sleep(250);
pushSse('rr_e2e2', 'token', { delta: '**Executive Summary:** Updated `cycle_time_s` metrics and ' });
pushSse('rr_e2e2', 'token', { delta: 'verified North region grew 14.2% quarter-over-quarter.' });
await sleep(150);
// Hover working pill for 450ms to open peek and verify ~80 char stream tail
const workCenter = await evalJs(`(() => { const r = document.querySelector('[data-testid="notch-working"]').getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()`);
await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: workCenter.x, y: workCenter.y });
await sleep(480);
await waitForSelector('[data-testid="notch-peek"]');
const streamTailText = await evalJs(`document.querySelector('[data-testid="notch-stream-tail"]')?.innerText`);
assert.ok(streamTailText && streamTailText.length <= 82, `stream tail length ${streamTailText?.length}`);
assert.ok(!streamTailText.includes('**') && !streamTailText.includes('`'));

// Move cursor off pill so Peek closes cleanly, then complete run
await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 10, y: 350 });
await sleep(120);
pushSse('rr_e2e2', 'done', {
  status: 'completed',
  summary: '**Summary:** Updated `cycle_time_s` and revenue brief ready.',
});
await waitForSelector('[data-testid="notch-done"]');
const e2e2Done = await evalJs(`document.querySelector('[data-testid="notch-done"]')?.innerText`);
assert.ok(!e2e2Done.includes('**') && !e2e2Done.includes('`'));
assert.ok(!e2e2Done.includes('/api/') && !e2e2Done.includes('POST '));
results.e2e.e2e2 = { pass: true, streamTail: streamTailText, doneText: e2e2Done.trim() };

// ==================== E2E 3: Inline question quick-reply (never resolves approval) ====================
resetScenario({
  runs: [{ run_id: 'rr_e2e3', bot_id: 'analyst', prompt: 'Sort receipts', status: 'waiting_approval', created_at: new Date().toISOString() }],
  pendingApproval: { id: 'apr_iso_1', tool: 'move_files', summary: 'Move 2 receipts', tier: 'confirm', preview: { kind: 'file_ops' } },
  inboxItems: [
    {
      item_id: 'inb_q_1',
      tab: 'needs_you',
      source: 'run',
      run_id: 'rr_e2e3',
      card_kind: 'question',
      title: 'Which folder should archive receipts?',
      summary: 'Waiting for folder choice',
      ref_json: { bot_id: 'analyst', kind: 'question' },
      created_at: new Date().toISOString(),
    },
  ],
});
await openNotch({ theme: 'dark', tauriAutoExpand: true });
await waitForSelector('[data-testid="notch-inline-question"]');
await evalJs(`document.querySelector('[data-testid="notch-question-input"]').focus()`);
await cdp('Input.insertText', { text: 'Archive 2026' });
await evalJs(`document.querySelector('[data-testid="notch-question-reply-btn"]').click()`);
await sleep(300);
assert.equal(scenario.calls.inboxResolve.length, 1);
assert.equal(scenario.calls.inboxResolve[0].id, 'inb_q_1');
assert.deepEqual(scenario.calls.inboxResolve[0].body, { action: 'answer', answer: 'Archive 2026' });
assert.equal(scenario.calls.approvals.length, 0);
const approvalStillPresent = await evalJs(`Boolean(document.querySelector('[data-testid="notch-approval-card"]'))`);
assert.equal(approvalStillPresent, true);
results.e2e.e2e3 = {
  pass: true,
  inboxResolveCall: scenario.calls.inboxResolve[0],
  approvalCallsCount: scenario.calls.approvals.length,
  approvalStillPresent,
};

// ==================== E2E 4: Hub <100ms + 5 sections order + pinned footer + ArrowDown scroll + 'rout' + '@Analyst summarize Downloads' ====================
resetScenario({
  runs: [
    { run_id: 'rr_hub_w1', bot_id: 'analyst', prompt: 'Checking quarterly metrics', status: 'running', created_at: new Date().toISOString() },
    { run_id: 'rr_hub_r1', bot_id: 'writer', prompt: 'Prepared team summary', status: 'completed', created_at: new Date(Date.now() - 120_000).toISOString(), thread_id: 'th_mock_done' },
  ],
  inboxItems: [
    {
      item_id: 'inb_q_hub',
      tab: 'needs_you',
      source: 'run',
      run_id: 'rr_hub_w1',
      card_kind: 'question',
      title: 'Include charts in weekly digest?',
      summary: 'Waiting for reply',
      ref_json: { bot_id: 'analyst', kind: 'question' },
      created_at: new Date().toISOString(),
    },
  ],
});
await openNotch({ theme: 'dark', h: 480 });
await waitForSelector('[data-testid="notch-working"]');
const hubPaintMs = await evalJs(`new Promise(resolve => {
  const t0 = performance.now();
  document.querySelector('[data-testid="notch-working"]').click();
  const poll = () => {
    if (document.querySelector('[data-testid="notch-hub"]')) {
      requestAnimationFrame(() => resolve(Number((performance.now() - t0).toFixed(2))));
    } else {
      requestAnimationFrame(poll);
    }
  };
  requestAnimationFrame(poll);
})`);
assert.ok(hubPaintMs < 100, `Hub click-to-paint exceeded 100ms: ${hubPaintMs}ms`);
await waitForSelector('[data-testid="notch-clipboard-chip"]');
await sleep(180);

// Assert all 5 middle sections appear in exact order + footer pinned inside Hub bounds
const hubLayoutCheck = await evalJs(`(() => {
  const hub = document.querySelector('[data-testid="notch-hub"]');
  const scroll = document.querySelector('[data-testid="notch-hub-scroll"]');
  const footer = document.querySelector('[data-testid="notch-hub-footer"]');
  const sections = [...scroll.querySelectorAll('[data-testid^="notch-section-"]')].map(el => el.getAttribute('data-testid'));
  const hr = hub.getBoundingClientRect();
  const fr = footer.getBoundingClientRect();
  return {
    sections,
    scrollTopBefore: scroll.scrollTop,
    scrollHeight: scroll.scrollHeight,
    clientHeight: scroll.clientHeight,
    footerBottom: Math.round(fr.bottom),
    hubBottom: Math.round(hr.bottom),
    footerInsideHub: fr.top >= hr.top && fr.bottom <= hr.bottom + 1,
  };
})()`);
assert.deepEqual(hubLayoutCheck.sections, [
  'notch-section-needs-you',
  'notch-section-working',
  'notch-section-suggestions',
  'notch-section-jump-actions',
  'notch-section-recent',
]);
assert.equal(hubLayoutCheck.footerInsideHub, true, 'Hub footer clipped outside Hub bounds');
assert.ok(hubLayoutCheck.scrollHeight > hubLayoutCheck.clientHeight, 'Expected scrollable middle container when all 5 sections populated');

// Press ArrowDown 8 times to navigate down into lower rows inside [data-testid='notch-hub-scroll']
await evalJs(`document.querySelector('[data-testid="notch-handoff-input"]').focus()`);
for (let i = 0; i < 8; i++) {
  await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 });
  await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowDown', code: 'ArrowDown', windowsVirtualKeyCode: 40 });
  await sleep(30);
}
await sleep(80);
const hubScrollAfterArrowDown = await evalJs(`(() => {
  const scroll = document.querySelector('[data-testid="notch-hub-scroll"]');
  const selected = scroll.querySelector('[data-hub-idx][aria-selected="true"]');
  const sr = scroll.getBoundingClientRect();
  const er = selected?.getBoundingClientRect();
  return {
    scrollTopAfter: Math.round(scroll.scrollTop),
    selectedIdx: selected?.getAttribute('data-hub-idx'),
    selectedVisible: er ? er.top >= sr.top - 1 && er.bottom <= sr.bottom + 1 : false,
  };
})()`);
assert.ok(hubScrollAfterArrowDown.scrollTopAfter > hubLayoutCheck.scrollTopBefore, 'ArrowDown did not scroll [data-testid="notch-hub-scroll"]');
assert.equal(hubScrollAfterArrowDown.selectedVisible, true, 'ArrowDown target row not scrolled cleanly into view');

// R3-P7-01: Single focus ring on .island-cmd-row only (zero inner outline on input)
await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 });
await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 });
await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Tab', code: 'Tab', modifiers: 8, windowsVirtualKeyCode: 9 });
await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Tab', code: 'Tab', modifiers: 8, windowsVirtualKeyCode: 9 });
await evalJs(`document.querySelector('[data-testid="notch-handoff-input"]').focus()`);
await sleep(60);
const focusRingCheck = await evalJs(`(() => {
  const row = document.querySelector('.island-cmd-row');
  const inp = document.querySelector('[data-testid="notch-handoff-input"]');
  const rcs = getComputedStyle(row);
  const ics = getComputedStyle(inp);
  return {
    rowOutlineStyle: rcs.outlineStyle,
    rowOutlineWidth: rcs.outlineWidth,
    inputOutlineStyle: ics.outlineStyle,
    inputOutlineWidth: ics.outlineWidth,
  };
})()`);
assert.equal(focusRingCheck.inputOutlineStyle, 'none', 'Inner Hub <input> should not render its own outline');
assert.notEqual(focusRingCheck.rowOutlineStyle, 'none', 'Outer .island-cmd-row should carry :focus-within outline');
await captureNotch('r3-hub-focus-dark.png');

await waitForSelector('[data-testid="notch-handoff-input"]');
await evalJs(`document.querySelector('[data-testid="notch-handoff-input"]').focus()`);
await cdp('Input.insertText', { text: 'rout' });
await sleep(100);
const firstMatchForRout = await evalJs(`document.querySelector('.island-cmd-list [role="option"]')?.innerText`);
assert.ok(firstMatchForRout && firstMatchForRout.toLowerCase().includes('routines'), `expected Routines first, got ${firstMatchForRout}`);

await evalJs(`(() => {
  const inp = document.querySelector('[data-testid="notch-handoff-input"]');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  setter.call(inp, '');
  inp.dispatchEvent(new Event('input', { bubbles: true }));
})()`);
await cdp('Input.insertText', { text: '@Analyst summarize Downloads' });
await sleep(100);
await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
await sleep(300);
assert.equal(scenario.calls.runsCreated.length, 1);
assert.equal(scenario.calls.runsCreated[0].bot_id, 'analyst');
assert.ok(scenario.calls.runsCreated[0].prompt.includes('summarize Downloads'));
results.e2e.e2e4 = {
  pass: true,
  hubPaintMs,
  hubLayoutCheck,
  hubScrollAfterArrowDown,
  firstMatchForRout: firstMatchForRout.replace(/\s+/g, ' ').trim(),
  runCall: scenario.calls.runsCreated[0],
};

// ==================== E2E 5: Drag-drop ====================
resetScenario({ runs: [] });
await openNotch({ theme: 'dark' });
await waitForSelector('[data-testid="notch-window"]');
const dropDebug = await evalJs(`(() => {
  const dt = new DataTransfer();
  dt.items.add(new File(['a,b\\n1,2'], 'weekly_report.csv', { type: 'text/csv' }));
  const el = document.querySelector('[data-testid="notch-window"]');
  el.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }));
  return { afterDragOverVisual: el.getAttribute('data-visual'), filesLen: dt.files.length };
})()`);
await sleep(80);
const dropDebug2 = await evalJs(`(() => {
  const dt = new DataTransfer();
  dt.items.add(new File(['a,b\\n1,2'], 'weekly_report.csv', { type: 'text/csv' }));
  const el = document.querySelector('[data-testid="notch-window"]');
  const ok = el.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
  return { afterDragOverVisualNow: el.getAttribute('data-visual'), dropDispatch: ok };
})()`);
await waitForSelector('[data-testid="notch-hub"]');
const dropAttachText = await evalJs(`document.querySelector('.notch-attachments')?.innerText`);
assert.ok(dropAttachText && dropAttachText.includes('weekly_report.csv'));
await evalJs(`document.querySelector('[data-testid="notch-handoff-input"]').focus()`);
await cdp('Input.insertText', { text: 'Summarize attached CSV' });
await evalJs(`document.querySelector('[data-testid="notch-hub-send"]').click()`);
await sleep(300);
assert.equal(scenario.calls.runsCreated.length, 1);
assert.ok(scenario.calls.runsCreated[0].prompt.includes('weekly_report.csv'));
results.e2e.e2e5 = { pass: true, attachText: dropAttachText.trim(), runCall: scenario.calls.runsCreated[0] };

// ==================== Visual Matrix (10 states x 100%/150% DPI x Dark/Light) ====================
async function setupVisualState(stateName, theme, dpr) {
  if (stateName === 'idle') {
    resetScenario({ runs: [] });
    await openNotch({ theme, dpr });
  } else if (stateName === 'working') {
    resetScenario({ runs: [{ run_id: 'rr_w1', bot_id: 'analyst', prompt: 'Inspecting revenue totals', status: 'running', created_at: new Date(Date.now() - 12_000).toISOString() }] });
    await openNotch({ theme, dpr });
  } else if (stateName === 'multi-working') {
    resetScenario({
      runs: [
        { run_id: 'rr_m1', bot_id: 'analyst', prompt: 'Checking tables', status: 'running', created_at: new Date(Date.now() - 12_000).toISOString() },
        { run_id: 'rr_m2', bot_id: 'writer', prompt: 'Drafting summary', status: 'running', created_at: new Date(Date.now() - 8_000).toISOString() },
      ],
    });
    await openNotch({ theme, dpr });
  } else if (stateName === 'needs-you') {
    resetScenario({
      runs: [{ run_id: 'rr_n1', bot_id: 'writer', prompt: 'Move file', status: 'waiting_approval', created_at: new Date().toISOString() }],
      pendingApproval: { id: 'apr_n1', tool: 'move_files', summary: 'Move 2 files to Archive', tier: 'confirm' },
    });
    await openNotch({ theme, dpr, tauriAutoExpand: false });
  } else if (stateName === 'needs-you-card') {
    resetScenario({
      runs: [{ run_id: 'rr_nc1', bot_id: 'writer', prompt: 'Send weekly email', status: 'waiting_approval', created_at: new Date().toISOString() }],
      pendingApproval: { id: 'apr_nc1', tool: 'email_send', summary: 'Send weekly digest to team@local', tier: 'strict', preview: { kind: 'email' } },
    });
    await openNotch({ theme, dpr, tauriAutoExpand: true });
    await waitForSelector('[data-testid="notch-approval-card"]');
  } else if (stateName === 'done') {
    resetScenario({ runs: [{ run_id: 'rr_d1', bot_id: 'analyst', prompt: 'Weekly brief', status: 'running', created_at: new Date().toISOString() }] });
    await openNotch({ theme, dpr });
    await sleep(150);
    pushSse('rr_d1', 'done', { status: 'completed', summary: 'Weekly brief saved to Library.' });
    await waitForSelector('[data-testid="notch-done"]');
  } else if (stateName === 'failed') {
    resetScenario({ runs: [{ run_id: 'rr_f1', bot_id: 'monitor', prompt: 'Sync folder', status: 'running', created_at: new Date().toISOString() }] });
    await openNotch({ theme, dpr });
    await sleep(150);
    pushSse('rr_f1', 'done', { status: 'failed', summary: 'Folder permission denied.' });
    await waitForSelector('[data-testid="notch-failed"]');
  } else if (stateName === 'peek') {
    resetScenario({ runs: [{ run_id: 'rr_p1', bot_id: 'analyst', prompt: 'Analyzing sales', status: 'running', created_at: new Date(Date.now() - 10_000).toISOString() }] });
    await openNotch({ theme, dpr });
    await sleep(150);
    pushSse('rr_p1', 'token', { delta: 'Quarter totals look strong across all three product lines.' });
    const c = await evalJs(`(() => { const r = document.querySelector('[data-testid="notch-working"]').getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()`);
    await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: c.x, y: c.y });
    await sleep(480);
    await waitForSelector('[data-testid="notch-peek"]');
  } else if (stateName === 'drop') {
    resetScenario({ runs: [] });
    await openNotch({ theme, dpr });
    await evalJs(`(() => {
      const dt = new DataTransfer();
      dt.items.add(new File(['hi'], 'notes.txt', { type: 'text/plain' }));
      document.querySelector('[data-testid="notch-window"]').dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }));
    })()`);
    await waitForSelector('[data-testid="notch-drop"]');
  } else if (stateName === 'hub') {
    resetScenario({ runs: [] });
    await openNotch({ theme, dpr, w: 520, h: 480 });
    await evalJs(`document.querySelector('[data-testid="notch-idle-pill"]').click()`);
    await waitForSelector('[data-testid="notch-hub"]');
    await sleep(150);
  }
}

const MATRIX_STATES = ['idle', 'working', 'multi-working', 'needs-you', 'needs-you-card', 'done', 'failed', 'peek', 'drop', 'hub'];
for (const dpr of [1, 1.5]) {
  const dpiTag = dpr === 1 ? '100dpi' : '150dpi';
  for (const theme of ['dark', 'light']) {
    for (const st of MATRIX_STATES) {
      await setupVisualState(st, theme, dpr);
      await sleep(280);
      const fname = `state-${st}-${theme}-${dpiTag}.png`;
      await captureNotch(fname);
      const visualAttr = await evalJs(`document.querySelector('[data-testid="notch-window"]')?.getAttribute('data-visual')`);
      results.matrix.push({ state: st, theme, dpi: dpiTag, visual: visualAttr, file: fname });
    }
  }
}

// ==================== Legibility & Contrast Audit ====================
function relLum(rgb) {
  const [r, g, b] = rgb.map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function compositeOver(fg, alpha, bg) {
  return [
    Math.round(fg[0] * alpha + bg[0] * (1 - alpha)),
    Math.round(fg[1] * alpha + bg[1] * (1 - alpha)),
    Math.round(fg[2] * alpha + bg[2] * (1 - alpha)),
  ];
}
function contrastRatio(rgbA, rgbB) {
  const l1 = relLum(rgbA);
  const l2 = relLum(rgbB);
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return Number(((hi + 0.05) / (lo + 0.05)).toFixed(2));
}
function parseRgba(str) {
  const m = /rgba?\(([^)]+)\)/.exec(str || '');
  if (!m) return { rgb: [0, 0, 0], a: 1 };
  const parts = m[1].split(/[,\s/]+/).filter(Boolean).map(Number);
  return { rgb: [parts[0] ?? 0, parts[1] ?? 0, parts[2] ?? 0], a: parts[3] ?? 1 };
}

const legibilityCases = [
  { name: 'legibility-white-bg.png', mode: 'acrylic', bg: 'rgb(255, 255, 255)', pageBg: [255, 255, 255] },
  {
    name: 'legibility-busy-bg.png',
    mode: 'acrylic',
    bg: 'repeating-linear-gradient(45deg, rgb(255,255,255) 0 14px, rgb(20,184,166) 14px 28px, rgb(245,158,11) 28px 42px)',
    pageBg: [255, 255, 255],
  },
  {
    name: 'legibility-app-ui.png',
    mode: 'acrylic',
    bg: 'linear-gradient(180deg, rgb(248,250,252) 0%, rgb(226,232,240) 100%)',
    pageBg: [248, 250, 252],
  },
  { name: 'legibility-solid-fallback.png', mode: 'solid', bg: 'rgb(255, 255, 255)', pageBg: [255, 255, 255] },
];

for (const lc of legibilityCases) {
  resetScenario({ runs: [{ run_id: 'rr_leg', bot_id: 'analyst', prompt: 'Checking monthly totals', status: 'running', created_at: new Date(Date.now() - 14_000).toISOString() }] });
  await openNotch({ theme: 'light', dpr: 1, backdropMode: lc.mode, bgCss: lc.bg });
  await evalJs(`document.querySelector('[data-testid="notch-working"]').click()`);
  await waitForSelector('[data-testid="notch-hub"]');
  await sleep(150);
  await captureNotch(lc.name, true);
  const styles = await evalJs(`(() => {
    const shell = document.querySelector('[data-testid="notch-window"]');
    const label = document.querySelector('.island-cmd-row input, .island-hub-item');
    return {
      backdropAttr: shell.getAttribute('data-backdrop'),
      shellBg: getComputedStyle(shell).backgroundColor,
      textColor: getComputedStyle(label || shell).color,
    };
  })()`);
  const bgParsed = parseRgba(styles.shellBg);
  const fgParsed = parseRgba(styles.textColor);
  // In Windows DWM Acrylic mode (main.rs apply_notch_backdrop), Win32 composites
  // Color(10, 10, 12, 140) beneath the WebView before CSS --island-bg-smoked applies.
  const dwmBase =
    lc.mode === 'acrylic'
      ? compositeOver([10, 10, 12], 140 / 255, lc.pageBg)
      : lc.pageBg;
  const effectiveBg = compositeOver(bgParsed.rgb, bgParsed.a, dwmBase);
  const effectiveFg = compositeOver(fgParsed.rgb, fgParsed.a, effectiveBg);
  const cr = contrastRatio(effectiveFg, effectiveBg);
  assert.ok(cr >= 4.5, `Contrast below 4.5:1 for ${lc.name}: ${cr}`);
  results.contrast.push({ file: lc.name, backdrop: styles.backdropAttr, contrastRatio: cr });
}

// ==================== 60fps Morph Perf & GIF Recording ====================
const framesDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maos-morph-frames-'));
resetScenario({ runs: [{ run_id: 'rr_perf', bot_id: 'analyst', prompt: 'Preparing monthly brief', status: 'running', created_at: new Date().toISOString() }] });
await openNotch({ theme: 'dark', dpr: 1, w: 480, h: 400 });
await sleep(200);

// Sample rAF deltas across real transitions: working -> peek -> hub -> idle -> done
await evalJs(`(() => {
  window.__MORPH_DELTAS__ = [];
  window.__MORPH_ACTIVE__ = true;
  let last = performance.now();
  function tick(now) {
    window.__MORPH_DELTAS__.push(now - last);
    last = now;
    if (window.__MORPH_ACTIVE__) requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);
})()`);

let frameIdx = 0;
async function grabGifFrames(count, delayMs) {
  for (let i = 0; i < count; i++) {
    const { data } = await cdp('Page.captureScreenshot', { format: 'png' });
    fs.writeFileSync(path.join(framesDir, `f_${String(frameIdx++).padStart(3, '0')}.png`), Buffer.from(data, 'base64'));
    await sleep(delayMs);
  }
}

await grabGifFrames(4, 40);
// Working -> token + hover peek
pushSse('rr_perf', 'token', { delta: 'Compiling Q4 regional summary metrics for board review.' });
const wc = await evalJs(`(() => { const r = document.querySelector('[data-testid="notch-working"]').getBoundingClientRect(); return { x: r.left + r.width/2, y: r.top + r.height/2 }; })()`);
await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: wc.x, y: wc.y });
await grabGifFrames(6, 90);
// Peek -> Hub
await evalJs(`document.querySelector('[data-testid="notch-peek"] .island-row, [data-testid="notch-window"]')?.click()`);
await evalJs(`document.querySelector('[data-testid="notch-idle-pill"], [data-testid="notch-working"]')?.click()`);
// Ensure hub opens cleanly for animation capture
await evalJs(`(() => {
  const pill = document.querySelector('[data-testid="notch-idle-pill"], [data-testid="notch-working"]');
  if (pill) pill.click();
})()`);
await grabGifFrames(6, 70);
// Press Esc to return to pill, then push done
await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
await grabGifFrames(4, 70);
pushSse('rr_perf', 'done', { status: 'completed', summary: 'Q4 board brief complete.' });
await grabGifFrames(6, 90);

const deltas = await evalJs(`(() => { window.__MORPH_ACTIVE__ = false; return window.__MORPH_DELTAS__.slice(1); })()`);
const avgMs = deltas.reduce((a, b) => a + b, 0) / Math.max(1, deltas.length);
const sorted = [...deltas].sort((a, b) => a - b);
const p95Ms = sorted[Math.floor(sorted.length * 0.95)] ?? avgMs;
const maxMs = Math.max(...deltas);
const fps = Number((1000 / Math.max(1, avgMs)).toFixed(1));
results.perf = {
  framesSampled: deltas.length,
  avgFrameMs: Number(avgMs.toFixed(2)),
  p95FrameMs: Number(p95Ms.toFixed(2)),
  worstFrameMs: Number(maxMs.toFixed(2)),
  effectiveFps: fps,
};

// Assemble animated GIF via Python Pillow
const gifPath = path.join(SHOTS_DIR, 'notch-v2-morphs.gif');
execFileSync('python', [
  '-c',
  `
import glob, sys
from PIL import Image
frames = [Image.open(p).convert('RGBA') for p in sorted(glob.glob(sys.argv[1] + '/f_*.png'))]
if frames:
    frames[0].save(sys.argv[2], save_all=True, append_images=frames[1:], duration=110, loop=0)
    print('GIF frames:', len(frames))
`,
  framesDir,
  gifPath,
]);
results.perf.gifPath = gifPath;
results.perf.gifBytes = fs.statSync(gifPath).size;

// ==================== Round 3 Fixes Verification: Settings Island + Inbox 390x844 ====================
results.round3 = { hubFocus: focusRingCheck, inbox390: {} };

// R3-P7-02: Settings -> Island sizing copy & Preview notch popup dimensions match hubTargetHeight
await cdp('Emulation.setDeviceMetricsOverride', { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
await cdp('Page.navigate', { url: `${BASE_URL}/?token=mocktok#/settings` });
await waitForSelector('.cw-settings-nav');
await sleep(300);
await evalJs(`([...document.querySelectorAll('.cw-settings-nav button')].find(b => /Island/i.test(b.innerText)))?.click()`);
await sleep(250);
const settingsCheck = await evalJs(`(() => {
  const cardsText = document.querySelector('.cw-settings-cards')?.innerText ?? '';
  const availH = window.screen?.availHeight || 864;
  const expectedH = Math.min(440, Math.max(280, Math.floor(availH - 24)));
  let openedArgs = null;
  const origOpen = window.open;
  window.open = (...a) => { openedArgs = a; return null; };
  document.querySelector('[data-testid="settings-preview-notch"]')?.click();
  window.open = origOpen;
  return {
    expectedLabel: '440×' + expectedH,
    hasExpectedLabel: cardsText.includes('440×' + expectedH),
    hasStale360: /440\\s*[×x]\\s*360/i.test(cardsText),
    previewFeatures: openedArgs?.[2] ?? null,
    expectedFeatures: 'width=440,height=' + expectedH,
  };
})()`);
assert.equal(settingsCheck.hasExpectedLabel, true, 'Settings Island copy missing live Hub size');
assert.equal(settingsCheck.hasStale360, false, 'Settings Island copy still mentions stale 440x360');
assert.equal(settingsCheck.previewFeatures, settingsCheck.expectedFeatures, 'Preview notch window height mismatch');
results.round3.settingsIsland = settingsCheck;

// R3-P7-03: Inbox @ 390x844 (Dark & Light) composer wrap + Daily brief header layout
for (const theme of ['dark', 'light']) {
  await cdp('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
  await cdp('Page.navigate', { url: `${BASE_URL}/?token=mocktok#/inbox` });
  await waitForSelector('[data-testid="inbox-handoff-input"]');
  await evalJs(`document.documentElement.setAttribute('data-theme', ${JSON.stringify(theme)})`);
  await sleep(350);
  const inboxMetrics = await evalJs(`(() => {
    const meta = document.querySelector('.cw-inbox-composer-meta');
    const inp = document.querySelector('[data-testid="inbox-handoff-input"]');
    const briefTitle = document.querySelector('.cw-brief-title');
    const briefMeta = document.querySelector('.cw-brief-meta');
    const mr = meta?.getBoundingClientRect();
    const ir = inp?.getBoundingClientRect();
    const tr = briefTitle?.getBoundingClientRect();
    const br = briefMeta?.getBoundingClientRect();
    return {
      vw: window.innerWidth,
      docOverflowX: document.documentElement.scrollWidth > window.innerWidth,
      metaBottom: mr ? Math.round(mr.bottom) : null,
      inputTop: ir ? Math.round(ir.top) : null,
      inputWidth: ir ? Math.round(ir.width) : null,
      inputStackedBelowMeta: (mr && ir) ? ir.top >= mr.bottom - 2 : null,
      briefTitleH: tr ? Math.round(tr.height) : null,
      briefMetaH: br ? Math.round(br.height) : null,
    };
  })()`);
  assert.equal(inboxMetrics.docOverflowX, false, `Inbox 390 horizontal overflow (${theme})`);
  assert.equal(inboxMetrics.inputStackedBelowMeta, true, `Inbox composer input not stacked below coworker/model meta (${theme})`);
  assert.ok(inboxMetrics.inputWidth >= 240, `Inbox composer input too narrow at 390px (${inboxMetrics.inputWidth}px)`);
  assert.ok(inboxMetrics.briefTitleH <= 32, `Daily brief title wrapped excessively (${inboxMetrics.briefTitleH}px)`);
  await captureNotch(`r3-inbox-390-${theme}.png`, true);
  results.round3.inbox390[theme] = inboxMetrics;
}

assert.equal(consoleErrors.length, 0, `Console errors: ${consoleErrors.join('; ')}`);
assert.equal(pageErrors.length, 0, `Page errors: ${pageErrors.join('; ')}`);
results.diagnostics = { consoleErrors: consoleErrors.length, pageErrors: pageErrors.length };

console.log(JSON.stringify(results, null, 2));

ws.close();
edge.kill();
server.close();
try {
  fs.rmSync(userDataDir, { recursive: true, force: true });
  fs.rmSync(framesDir, { recursive: true, force: true });
} catch {
  // Windows Edge file lock grace
}
