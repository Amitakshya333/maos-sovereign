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
    pending.resolve(allow);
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

  return sendJson(res, 404, { error: 'unknown_endpoint' });
});

server.listen(PORT, HOST, () => {
  console.log(`MAOS Sovereign mock API listening at http://${HOST}:${PORT} (token=${TOKEN})`);
});
