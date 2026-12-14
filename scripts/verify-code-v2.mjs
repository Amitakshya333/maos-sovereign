#!/usr/bin/env node
/*
 * verify-code-v2.mjs — Code Workspace v2 Acceptance E2E, Visual Screenshot & Performance harness.
 * Zero npm deps (Node 22+ built-in http, fs, crypto, child_process, WebSocket + Edge CDP).
 * Serves built web-gui/dist + stateful mocked /api/code/*, /api/approvals/*, and /api/models endpoints.
 */

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import { existsSync, promises as fs } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');
const DIST_DIR = path.join(REPO_ROOT, 'web-gui', 'dist');
const SHOTS_DIR = path.join(REPO_ROOT, 'docs', 'qa', 'code-v2', 'shots');
const TOKEN = 'verify-code-v2-token';

const EDGE_CANDIDATES = [
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
];

const VIEWPORTS = [
  { name: '1920x1080', width: 1920, height: 1080 },
  { name: '1366x768', width: 1366, height: 768 },
];
const THEMES = ['dark', 'light'];

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const sha256 = (text) => crypto.createHash('sha256').update(text, 'utf8').digest('hex');

function assert(cond, msg) {
  if (!cond) throw new Error(`ASSERTION FAILED: ${msg}`);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.on('error', reject);
    s.listen(0, '127.0.0.1', () => {
      const addr = s.address();
      s.close(() => resolve(typeof addr === 'object' && addr ? addr.port : 0));
    });
  });
}

function connectCdp(wsUrl) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(wsUrl);
    let nextId = 1;
    const pending = new Map();
    const handlers = [];
    ws.onopen = () => {
      resolve({
        send(method, params = {}) {
          const id = nextId++;
          return new Promise((res, rej) => {
            pending.set(id, { res, rej });
            ws.send(JSON.stringify({ id, method, params }));
          });
        },
        onEvent(fn) {
          handlers.push(fn);
        },
        close() {
          ws.close();
        },
      });
    };
    ws.onerror = (e) => reject(new Error(`CDP error: ${e?.message ?? e}`));
    ws.onmessage = (ev) => {
      let msg;
      try {
        msg = JSON.parse(String(ev.data));
      } catch {
        return;
      }
      if (msg.id !== undefined && pending.has(msg.id)) {
        const { res, rej } = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) rej(new Error(`CDP ${msg.error.message ?? JSON.stringify(msg.error)}`));
        else res(msg.result ?? {});
      } else if (msg.method) {
        for (const h of handlers) {
          try {
            h(msg);
          } catch {
            /* ignore */
          }
        }
      }
    };
  });
}

async function evalJs(cdp, expression, awaitPromise = false) {
  const r = await cdp.send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise,
  });
  if (r.exceptionDetails) {
    throw new Error(`evalJs failed: ${JSON.stringify(r.exceptionDetails).slice(0, 400)}`);
  }
  return r.result?.value;
}

async function waitFor(cdp, expr, timeoutMs = 8000, label = expr) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const val = await evalJs(cdp, expr);
    if (val) return val;
    await sleep(60);
  }
  throw new Error(`Timed out waiting for: ${label}`);
}

async function pressShortcut(cdp, { key, code, windowsVirtualKeyCode, modifiers = 2 }) {
  await cdp.send('Input.dispatchKeyEvent', {
    type: 'keyDown',
    modifiers,
    key,
    code,
    windowsVirtualKeyCode,
  });
  await cdp.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    modifiers,
    key,
    code,
    windowsVirtualKeyCode,
  });
}

function createMockState() {
  const bigLines = [];
  for (let i = 1; i <= 2050; i++) {
    bigLines.push(`pub fn item_${i}() -> usize { ${i} }`);
  }
  const hugeBefore = Array.from({ length: 5005 }, (_, i) => `const LINE_${i + 1}: usize = ${i + 1};`).join('\n');
  const hugeAfter = `${hugeBefore}\nconst LINE_5006: usize = 5006;`;

  const files = new Map([
    [
      'src/main.rs',
      [
        'fn main() {',
        '    let mode = "init";',
        '    let tag = "HELLO_TOKEN";',
        '    println!("{mode}:{tag}");',
        '}',
        '',
      ].join('\n'),
    ],
    [
      'src/lib.rs',
      [
        'pub fn add(a: i32, b: i32) -> i32 {',
        '    a + b',
        '}',
        'pub fn broken_demo() -> u16 {',
        '    8080',
        '}',
        '',
      ].join('\n'),
    ],
    ['Cargo.toml', '[package]\nname = "maos-workspace"\nversion = "0.1.0"\nedition = "2021"\n'],
    ['web-gui/App.tsx', 'export function App() { return "code-v2"; }\n'],
    ['src/big_file.rs', `${bigLines.join('\n')}\n`],
    ['src/huge_5001.rs', `${hugeBefore}\n`],
  ]);

  const recorded = {
    requests: [],
    lazyChunksFetched: [],
    terminalChunksFetched: [],
    createdWorkspaces: [],
    savedFiles: [],
    promptsReceived: [],
    approvalsDecided: [],
    ptyCreated: [],
    ptyInputs: [],
    ptyResizes: [],
    ptyClosed: [],
  };

  let seq = 0;
  let ptySeq = 0;
  let configuredRoot = '';
  const sessions = new Map();
  const ptys = new Map(); // ptyId -> { sid, lineBuf }
  const pendingApprovals = new Map();
  const sseClients = new Map(); // sid -> Set<ServerResponse>

  const pushSessionEvent = (sid, name, data) => {
    const s = sessions.get(sid);
    if (!s) return;
    seq += 1;
    const frame = `id: ${seq}\nevent: ${name}\ndata: ${JSON.stringify({ seq, session_id: sid, ...data })}\n\n`;
    s.events.push(frame);
    const listeners = sseClients.get(sid);
    if (listeners) {
      for (const res of listeners) {
        try {
          res.write(frame);
        } catch {
          /* ignore closed */
        }
      }
    }
  };

  const server = http.createServer(async (req, res) => {
    const reqUrl = new URL(req.url ?? '/', 'http://127.0.0.1');
    const pathname = reqUrl.pathname;
    recorded.requests.push(`${req.method} ${pathname}`);

    if (pathname.startsWith('/assets/CodeEditor-')) {
      recorded.lazyChunksFetched.push(pathname);
    }
    if (pathname.startsWith('/assets/CodeTerminal-')) {
      recorded.terminalChunksFetched.push(pathname);
    }

    if (!pathname.startsWith('/api/')) {
      const rel = pathname === '/' ? '/index.html' : pathname;
      const diskPath = path.join(DIST_DIR, rel.replace(/^\/+/, ''));
      if (!diskPath.startsWith(DIST_DIR) || !existsSync(diskPath)) {
        res.writeHead(404);
        res.end('Not found');
        return;
      }
      const ext = path.extname(diskPath);
      res.writeHead(200, { 'Content-Type': MIME[ext] ?? 'application/octet-stream' });
      const buf = await fs.readFile(diskPath);
      res.end(buf);
      return;
    }

    const sendJson = (status, body) => {
      res.writeHead(status, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(body));
    };

    const readBody = () =>
      new Promise((resolve) => {
        const chunks = [];
        req.on('data', (c) => chunks.push(c));
        req.on('end', () => {
          try {
            const raw = Buffer.concat(chunks).toString('utf8');
            resolve(raw ? JSON.parse(raw) : {});
          } catch {
            resolve({});
          }
        });
      });

    if (pathname === '/api/health') return sendJson(200, { status: 'ok', mode: 'mock', version: '2.0.0' });
    if (pathname === '/api/status') {
      return sendJson(200, {
        model_resident: 'qwen2.5-coder-7b-instruct',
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
    if (pathname === '/api/models') {
      return sendJson(200, {
        model_resident: 'qwen2.5-coder-7b-instruct',
        model_role: 'code',
        gpu_queue_depth: 0,
        vram_used_mb: 5824,
        models: [
          {
            id: 'qwen2.5-coder-7b-instruct',
            role: 'code',
            has_mmproj: false,
            resident: true,
            available: true,
            supports_thinking: true,
            size_bytes: 4700000000,
          },
        ],
      });
    }
    if (pathname === '/api/models/load' && req.method === 'POST') {
      const body = await readBody();
      const mid = body.model_id ?? 'qwen2.5-coder-7b-instruct';
      return sendJson(200, {
        ok: true,
        model_resident: mid,
        model_role: 'code',
        model: {
          id: mid,
          role: 'code',
          has_mmproj: false,
          resident: true,
          available: true,
          supports_thinking: true,
          size_bytes: 4700000000,
        },
      });
    }
    if (pathname === '/api/bots' || pathname === '/api/ring/bots') return sendJson(200, { bots: [] });
    if (pathname === '/api/artifacts') return sendJson(200, { artifacts: [] });
    if (pathname === '/api/approvals' && req.method === 'GET') return sendJson(200, { pending: [] });
    if (pathname === '/api/kb/status') {
      return sendJson(200, {
        kb_mode: 'fts_only',
        doc_count: 0,
        chunk_count: 0,
        vector_count: 0,
        requires_review_count: 0,
      });
    }
    if (pathname === '/api/netmon') {
      return sendJson(200, {
        root_pid: process.pid,
        net_status: { status: 'clean' },
        observations: [],
      });
    }
    if (pathname === '/api/audit') return sendJson(200, { events: [] });
    if (pathname === '/api/chat/sessions') return sendJson(200, { sessions: [], persisted: true });
    if (pathname === '/api/ring/config') {
      return sendJson(200, {
        enabled: true,
        mode: 'workstation',
        user: 'local:mock',
        roots: [],
        missing_roots: [],
      });
    }
    if (pathname === '/api/ring/inbox') return sendJson(200, { items: [], brief: null });
    if (pathname === '/api/events') {
      res.writeHead(200, {
        'Content-Type': 'text/event-stream',
        'Cache-Control': 'no-cache',
        Connection: 'keep-alive',
      });
      res.write(': connected\n\n');
      req.on('close', () => res.end());
      return;
    }

    if (pathname === '/api/code/config') {
      return sendJson(200, {
        enabled: true,
        repo_root: configuredRoot,
        context_window: 16384,
        is_admin: true,
      });
    }

    if (pathname === '/api/code/sessions' && req.method === 'GET') {
      return sendJson(
        200,
        [...sessions.values()].map((s) => ({
          session_id: s.session_id,
          repo_root: s.repo_root,
          git_branch: s.git_branch,
          created_at: s.created_at,
          active: true,
        })),
      );
    }

    if (pathname === '/api/code/sessions' && req.method === 'POST') {
      const body = await readBody();
      const requested = typeof body.workspace === 'string' && body.workspace.trim()
        ? body.workspace.trim().replace(/[\\/]+$/, '')
        : configuredRoot || 'C:\\repo\\maos-workspace';
      // Ensure zero root doubling
      assert(!requested.toLowerCase().includes('maos-workspace\\maos-workspace'), `doubled workspace: ${requested}`);
      configuredRoot = requested;
      const sid = `cs_${sessions.size + 1}`;
      const session = {
        session_id: sid,
        repo_root: requested,
        git_branch: 'feat/code-workspace-v2',
        created_at: new Date().toISOString(),
        events: [],
      };
      sessions.set(sid, session);
      recorded.createdWorkspaces.push(requested);
      return sendJson(200, {
        session_id: sid,
        repo_root: requested,
        git_branch: session.git_branch,
        created_at: session.created_at,
      });
    }

    const sessionMatch = /^\/api\/code\/sessions\/([^/]+)(?:\/(.+))?$/.exec(pathname);
    if (sessionMatch) {
      const sid = decodeURIComponent(sessionMatch[1]);
      const sub = sessionMatch[2] ?? '';

      if (sub === 'files' && req.method === 'GET') {
        return sendJson(200, { files: [...files.keys()] });
      }

      if (sub === 'search' && req.method === 'GET') {
        const q = reqUrl.searchParams.get('q') ?? '';
        const caseSens = reqUrl.searchParams.get('case_sensitive') === 'true';
        const matches = [];
        const needle = caseSens ? q : q.toLowerCase();
        for (const [p, content] of files.entries()) {
          const lines = content.split('\n');
          for (let idx = 0; idx < lines.length; idx++) {
            const hay = caseSens ? lines[idx] : lines[idx].toLowerCase();
            const col = hay.indexOf(needle);
            if (col >= 0) {
              matches.push({ path: p, line: idx + 1, column: col + 1, text: lines[idx] });
            }
          }
        }
        return sendJson(200, { matches: matches.slice(0, 50), truncated: false });
      }

      if (sub === 'file' && req.method === 'GET') {
        const rel = reqUrl.searchParams.get('path') ?? '';
        const content = files.get(rel);
        if (content === undefined) return sendJson(404, { error: `file not found: ${rel}` });
        return sendJson(200, { path: rel, content, sha256: sha256(content), size: Buffer.byteLength(content) });
      }

      if (sub === 'file' && req.method === 'PUT') {
        const body = await readBody();
        const rel = body.path;
        const current = files.get(rel);
        if (current === undefined) return sendJson(404, { error: 'not found' });
        const curSha = sha256(current);
        if (body.base_sha256 !== curSha) {
          return sendJson(409, { error: 'File changed on disk' });
        }
        files.set(rel, body.content);
        const nextSha = sha256(body.content);
        recorded.savedFiles.push({ path: rel, content: body.content, base_sha256: body.base_sha256 });
        return sendJson(200, { ok: true, path: rel, sha256: nextSha, size: Buffer.byteLength(body.content) });
      }

      if (sub === 'pty' && req.method === 'POST') {
        const body = await readBody();
        ptySeq += 1;
        const ptyId = `pty_${ptySeq}`;
        const cols = Number(body.cols) || 80;
        const rows = Number(body.rows) || 14;
        const cwd = String(body.cwd ?? configuredRoot ?? 'C:\\repo\\maos-workspace');
        ptys.set(ptyId, { sid, lineBuf: '' });
        recorded.ptyCreated.push({ sid, ptyId, cols, rows, cwd });
        pushSessionEvent(sid, 'code.pty.output', {
          pty_id: ptyId,
          cwd,
          data: `\u001b[36mPS maos-workspace>\u001b[0m `,
        });
        return sendJson(200, { pty_id: ptyId, cols, rows, cwd });
      }

      const ptyMatch = /^pty\/([^/]+)(?:\/(input|resize))?$/.exec(sub);
      if (ptyMatch) {
        const ptyId = decodeURIComponent(ptyMatch[1]);
        const action = ptyMatch[2] ?? '';
        if (!action && req.method === 'DELETE') {
          ptys.delete(ptyId);
          recorded.ptyClosed.push({ sid, ptyId });
          pushSessionEvent(sid, 'code.pty.exit', { pty_id: ptyId, exit_code: 0 });
          return sendJson(200, { ok: true, closed: true });
        }
        if (action === 'resize' && req.method === 'POST') {
          const body = await readBody();
          const cols = Number(body.cols) || 80;
          const rows = Number(body.rows) || 14;
          recorded.ptyResizes.push({ sid, ptyId, cols, rows });
          return sendJson(200, { ok: true, cols, rows });
        }
        if (action === 'input' && req.method === 'POST') {
          const body = await readBody();
          const data = String(body.data ?? '');
          recorded.ptyInputs.push({ sid, ptyId, data });
          const state = ptys.get(ptyId) ?? { sid, lineBuf: '' };
          ptys.set(ptyId, state);
          if (data.includes('\x0c')) {
            pushSessionEvent(sid, 'code.pty.output', {
              pty_id: ptyId,
              data: '\u001b[2J\u001b[H\u001b[36mPS maos-workspace>\u001b[0m ',
            });
            return sendJson(200, { ok: true });
          }
          for (const ch of data) {
            if (ch === '\r' || ch === '\n') {
              const cmd = state.lineBuf.trim();
              state.lineBuf = '';
              let reply = '\r\n';
              if (cmd === 'cargo --version') {
                reply += '\u001b[32mcargo 1.84.0\u001b[0m (mock pty)\r\n';
              } else if (cmd === 'cargo check') {
                reply += [
                  '\u001b[1;31merror[E0308]\u001b[0m: mismatched types',
                  '  \u001b[36m-->\u001b[0m src/lib.rs:4:5',
                  '   |',
                  '4  |     let port: u16 = "8080";',
                  '   |                     ^^^^^^ expected `u16`, found `&str`',
                  '',
                ].join('\r\n');
              } else if (cmd) {
                reply += `${cmd}: ok\r\n`;
              }
              reply += '\u001b[36mPS maos-workspace>\u001b[0m ';
              pushSessionEvent(sid, 'code.pty.output', { pty_id: ptyId, data: reply });
            } else if (ch === '\x7f' || ch === '\b') {
              state.lineBuf = state.lineBuf.slice(0, -1);
            } else {
              state.lineBuf += ch;
              pushSessionEvent(sid, 'code.pty.output', { pty_id: ptyId, data: ch });
            }
          }
          return sendJson(200, { ok: true });
        }
      }

      if (sub === 'cancel' && req.method === 'POST') {
        return sendJson(200, { ok: true });
      }

      if (sub === 'events' && req.method === 'GET') {
        res.writeHead(200, {
          'Content-Type': 'text/event-stream',
          'Cache-Control': 'no-cache',
          Connection: 'keep-alive',
        });
        const s = sessions.get(sid);
        if (s) {
          for (const frame of s.events) res.write(frame);
        }
        if (!sseClients.has(sid)) sseClients.set(sid, new Set());
        sseClients.get(sid).add(res);
        req.on('close', () => sseClients.get(sid)?.delete(res));
        return;
      }

      if (sub === 'messages' && req.method === 'POST') {
        const body = await readBody();
        const prompt = String(body.prompt ?? '');
        recorded.promptsReceived.push(prompt);
        res.writeHead(200, {
          'Content-Type': 'text/event-stream',
          'Cache-Control': 'no-cache',
          Connection: 'keep-alive',
        });
        const writeEvt = (name, data) => {
          seq += 1;
          res.write(`id: ${seq}\nevent: ${name}\ndata: ${JSON.stringify({ seq, session_id: sid, ...data })}\n\n`);
        };
        const turnId = `turn_${seq + 1}`;
        writeEvt('code.turn.started', { turn_id: turnId, prompt });
        writeEvt('code.tool.call', { call_id: 'r1', tool: 'read_file', args_summary: { path: 'src/main.rs' } });
        writeEvt('code.tool.result', { call_id: 'r1', tool: 'read_file', ok: true, bytes: 120 });
        writeEvt('code.tool.call', { call_id: 'r2', tool: 'read_file', args_summary: { path: 'src/lib.rs' } });
        writeEvt('code.tool.result', { call_id: 'r2', tool: 'read_file', ok: true, bytes: 96 });
        writeEvt('code.tool.call', { call_id: 'r3', tool: 'read_file', args_summary: { path: 'Cargo.toml' } });
        writeEvt('code.tool.result', { call_id: 'r3', tool: 'read_file', ok: true, bytes: 64 });

        if (prompt.includes('huge_5001')) {
          pendingApprovals.set('apr_large_1', {
            path: 'src/huge_5001.rs',
            before: hugeBefore,
            after: hugeAfter,
          });
          writeEvt('code.message.delta', { text: 'Proposed edit to huge_5001.rs (exceeds 5000 lines).' });
          writeEvt('code.approval.required', {
            approval_id: 'apr_large_1',
            tool: 'edit_file',
            risk: 'medium',
            preview: { path: 'src/huge_5001.rs', before: hugeBefore, after: hugeAfter, start_line: 5005 },
          });
        } else if (prompt.includes('diff') || prompt.includes('explain')) {
          const beforeMain = files.get('src/main.rs') ?? '';
          const afterMain = beforeMain.replace('let mode = "init";', 'let mode = "v2_ready";');
          pendingApprovals.set('apr_diff_1', {
            path: 'src/main.rs',
            before: beforeMain,
            after: afterMain,
            start_line: 2,
          });
          writeEvt('code.message.delta', {
            text: 'Inspected `src/main.rs`. Proposed updating `mode` cleanly; review the diff below.',
          });
          writeEvt('code.approval.required', {
            approval_id: 'apr_diff_1',
            tool: 'edit_file',
            risk: 'low',
            preview: { path: 'src/main.rs', before: beforeMain, after: afterMain, start_line: 2 },
          });
        } else {
          writeEvt('code.message.delta', { text: 'Completed mock workspace check.' });
        }

        writeEvt('code.turn.completed', { status: 'completed', tool_calls: 3 });
        res.end();
        return;
      }
    }

    const aprMatch = /^\/api\/approvals\/([^/]+)$/.exec(pathname);
    if (aprMatch && req.method === 'POST') {
      const aprId = decodeURIComponent(aprMatch[1]);
      const body = await readBody();
      const allow = Boolean(body.allow);
      recorded.approvalsDecided.push({ id: aprId, allow });
      const item = pendingApprovals.get(aprId);
      const latestSid = [...sessions.keys()].pop();
      if (allow && item && latestSid) {
        files.set(item.path, item.after);
        pushSessionEvent(latestSid, 'code.approval.resolved', { approval_id: aprId, outcome: 'allowed' });
        pushSessionEvent(latestSid, 'code.edit.applied', {
          path: item.path,
          start_line: item.start_line ?? 1,
          end_line: (item.start_line ?? 1) + 1,
          new_sha256: sha256(item.after),
        });
      }
      return sendJson(200, { ok: true, id: aprId, decision: allow ? 'allow' : 'deny' });
    }

    return sendJson(404, { error: `Unhandled mock route: ${pathname}` });
  });

  return { server, recorded, files };
}

async function captureShots(cdp, prefix, outMetrics) {
  for (const theme of THEMES) {
    await evalJs(
      cdp,
      `localStorage.setItem('maos-theme', '${theme}'); document.documentElement.setAttribute('data-theme', '${theme}');`,
    );
    for (const vp of VIEWPORTS) {
      await cdp.send('Emulation.setDeviceMetricsOverride', {
        width: vp.width,
        height: vp.height,
        deviceScaleFactor: 1,
        mobile: false,
      });
      await sleep(200);
      const filename = `${prefix}.${theme}.${vp.name}.png`;
      const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
      await fs.writeFile(path.join(SHOTS_DIR, filename), Buffer.from(shot.data, 'base64'));
      outMetrics.shots.push(filename);
    }
  }
  // Restore default 1920x1080 dark for deterministic tests
  await evalJs(
    cdp,
    `localStorage.setItem('maos-theme', 'dark'); document.documentElement.setAttribute('data-theme', 'dark');`,
  );
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 1920,
    height: 1080,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await sleep(120);
}

async function main() {
  assert(existsSync(DIST_DIR), `Built dist not found at ${DIST_DIR}. Run npm run build first.`);
  const edgeBin = EDGE_CANDIDATES.find((p) => existsSync(p));
  assert(edgeBin, 'Microsoft Edge binary not found.');

  await fs.mkdir(SHOTS_DIR, { recursive: true });
  const { server, recorded, files } = createMockState();
  const httpPort = await freePort();
  await new Promise((resolve) => server.listen(httpPort, '127.0.0.1', resolve));
  const appUrl = `http://127.0.0.1:${httpPort}`;

  const cdpPort = await freePort();
  const profileDir = await fs.mkdtemp(path.join(os.tmpdir(), 'maos-code-v2-e2e-'));
  const edge = spawn(
    edgeBin,
    [
      `--remote-debugging-port=${cdpPort}`,
      `--user-data-dir=${profileDir}`,
      '--headless=new',
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
      'about:blank',
    ],
    { detached: true, stdio: 'ignore' },
  );
  edge.unref();

  const metrics = {
    shots: [],
    panelSwitchMs: {},
    largeFile2050Ms: 0,
    clsScore: 0,
    consoleErrors: [],
    checks: [],
  };

  try {
    let up = false;
    for (let i = 0; i < 50; i++) {
      try {
        const r = await fetch(`http://127.0.0.1:${cdpPort}/json/version`);
        if (r.ok) {
          up = true;
          break;
        }
      } catch {
        /* wait */
      }
      await sleep(150);
    }
    assert(up, 'Edge CDP endpoint did not come up.');

    const target = await fetch(`http://127.0.0.1:${cdpPort}/json/new?about:blank`, {
      method: 'PUT',
    }).then((r) => r.json());
    const cdp = await connectCdp(target.webSocketDebuggerUrl);
    await cdp.send('Runtime.enable');
    await cdp.send('Page.enable');
    cdp.onEvent((msg) => {
      if (msg.method === 'Runtime.consoleAPICalled' && msg.params?.type === 'error') {
        metrics.consoleErrors.push(JSON.stringify(msg.params.args));
      } else if (msg.method === 'Runtime.exceptionThrown') {
        metrics.consoleErrors.push(JSON.stringify(msg.params.exceptionDetails));
      }
    });

    await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
      source: `
        sessionStorage.setItem('maos_sovereign_token', '${TOKEN}');
        localStorage.setItem('maos-theme', 'dark');
        window.__clsEntries = [];
        try {
          new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) {
              if (!entry.hadRecentInput) window.__clsEntries.push(entry.value);
            }
          }).observe({ type: 'layout-shift', buffered: true });
        } catch {}
      `,
    });

    await cdp.send('Page.navigate', { url: `${appUrl}/#/code` });
    await waitFor(cdp, `document.querySelector('[data-testid="code-welcome-card"]') !== null`, 10000, 'welcome card');

    // Verify lazy chunks NOT fetched while empty / before opening file or terminal!
    assert(
      recorded.lazyChunksFetched.length === 0,
      `CodeEditor chunk should stay lazy until file opens; fetched: ${recorded.lazyChunksFetched.join(',')}`,
    );
    assert(
      recorded.terminalChunksFetched.length === 0,
      `CodeTerminal chunk should stay lazy until terminal opens; fetched: ${recorded.terminalChunksFetched.join(',')}`,
    );
    metrics.checks.push('PASS: CodeEditor & CodeTerminal lazy chunks deferred on empty state');

    // Empty state 1: No folder (4 screenshots)
    await captureShots(cdp, 'empty-no-folder', metrics);

    // 1a. Open folder -> Explorer real files & no doubled path
    await evalJs(cdp, `document.querySelector('[data-testid="code-workspace-switcher-btn"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-workspace-bar-btn"]') !== null`);
    await evalJs(cdp, `document.querySelector('[data-testid="code-workspace-bar-btn"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-workspace-path-input"]') !== null`);
    await evalJs(
      cdp,
      `(() => {
        const inp = document.querySelector('[data-testid="code-workspace-path-input"]');
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
        setter.call(inp, 'C:\\\\repo\\\\maos-workspace');
        inp.dispatchEvent(new Event('input', { bubbles: true }));
        inp.form.requestSubmit();
      })()`,
    );
    await waitFor(
      cdp,
      `document.querySelectorAll('[data-testid="code-drawer-file-open"]').length >= 5`,
      8000,
      'Explorer files populated',
    );
    assert(
      recorded.createdWorkspaces.includes('C:\\repo\\maos-workspace'),
      'Expected exact workspace root without path doubling',
    );
    metrics.checks.push('PASS: Folder open sets exact root and loads real tree');

    // Verify Explorer collapsible folder tree (expanded by default, collapse hides children, filter auto-expands, Pin/@ work)
    const treeInitialOk = await evalJs(
      cdp,
      `(() => {
        const srcDir = document.querySelector('[data-testid="code-explorer-folder"][data-folder-path="src"]');
        const mainBtn = document.querySelector('[data-testid="code-drawer-file-open"][data-path="src/main.rs"]');
        return Boolean(srcDir && srcDir.getAttribute('aria-expanded') === 'true' && mainBtn);
      })()`,
    );
    assert(treeInitialOk, 'Expected src folder expanded with src/main.rs visible by default');

    await evalJs(
      cdp,
      `document.querySelector('[data-testid="code-explorer-folder"][data-folder-path="src"]').click()`,
    );
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-explorer-folder"][data-folder-path="src"]')?.getAttribute('aria-expanded') === 'false' && document.querySelector('[data-testid="code-drawer-file-open"][data-path="src/main.rs"]') === null`,
      3000,
      'src folder collapsed',
    );

    // Filter auto-expands collapsed matching branches
    await evalJs(
      cdp,
      `(() => {
        const inp = document.querySelector('[data-testid="code-files-filter"]');
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
        setter.call(inp, 'main.rs');
        inp.dispatchEvent(new Event('input', { bubbles: true }));
      })()`,
    );
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-drawer-file-open"][data-path="src/main.rs"]') !== null`,
      3000,
      'filter auto-expanded src/main.rs',
    );
    // Clear filter and re-expand src folder
    await evalJs(
      cdp,
      `(() => {
        const inp = document.querySelector('[data-testid="code-files-filter"]');
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
        setter.call(inp, '');
        inp.dispatchEvent(new Event('input', { bubbles: true }));
      })()`,
    );
    await evalJs(
      cdp,
      `document.querySelector('[data-testid="code-explorer-folder"][data-folder-path="src"]').click()`,
    );
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-drawer-file-open"][data-path="src/main.rs"]') !== null`,
      3000,
      'src folder re-expanded',
    );
    // Verify Pin and @ buttons exist and toggle cleanly
    const pinAtOk = await evalJs(
      cdp,
      `(() => {
        const row = document.querySelector('[data-testid="code-drawer-file-open"][data-path="Cargo.toml"]')?.closest('.code-tree-row');
        if (!row) return false;
        const atBtn = row.querySelector('[data-testid="code-file-at-btn"]');
        const pinBtn = row.querySelector('[data-testid="code-file-pin-btn"]');
        return Boolean(atBtn && pinBtn);
      })()`,
    );
    assert(pinAtOk, 'Expected @ and Pin buttons on Explorer file row');
    metrics.checks.push('PASS: Explorer folder tree collapse/expand, filter auto-expand & Pin/@ intact');

    // Empty state 2: Folder open, no file in editor + agent no session (4 screenshots)
    await waitFor(cdp, `document.querySelector('[data-testid="code-editor-empty"]') !== null`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-agent-empty"]') !== null`);
    await captureShots(cdp, 'empty-folder-no-file', metrics);

    // Performance: panel switching < 50ms
    for (const [id, selector] of [
      ['search', '[data-testid="code-rail-search"]'],
      ['history', '[data-testid="code-rail-history"]'],
      ['explorer', '[data-testid="code-rail-explorer"]'],
    ]) {
      const ms = await evalJs(
        cdp,
        `new Promise((resolve) => {
          const t0 = performance.now();
          document.querySelector('${selector}').click();
          requestAnimationFrame(() => resolve(Number((performance.now() - t0).toFixed(2))));
        })`,
        true,
      );
      metrics.panelSwitchMs[id] = ms;
      assert(ms < 50, `Panel switch ${id} took ${ms}ms (>= 50ms)`);
    }
    metrics.checks.push(`PASS: Left panel switching < 50ms (${JSON.stringify(metrics.panelSwitchMs)})`);

    // 1b. Ctrl+Shift+F Search in files -> literal match -> jump to line
    await pressShortcut(cdp, { key: 'F', code: 'KeyF', windowsVirtualKeyCode: 70, modifiers: 2 | 8 });
    await waitFor(cdp, `document.querySelector('[data-testid="code-search-input"]') !== null`);
    await evalJs(
      cdp,
      `(() => {
        const inp = document.querySelector('[data-testid="code-search-input"]');
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
        setter.call(inp, 'HELLO_TOKEN');
        inp.dispatchEvent(new Event('input', { bubbles: true }));
        inp.form.requestSubmit();
      })()`,
    );
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-search-results"] .code-history-row') !== null`,
      6000,
      'search match',
    );
    await evalJs(cdp, `document.querySelector('[data-testid="code-search-results"] .code-history-row').click()`);
    await waitFor(cdp, `document.querySelector('.cm-editor') !== null`, 8000, 'CodeEditor mounted');
    assert(recorded.lazyChunksFetched.length >= 1, 'Expected lazy CodeEditor chunk load when file opens');
    const breadcrumbText = await evalJs(cdp, `document.querySelector('[data-testid="code-breadcrumbs"]').innerText`);
    assert(breadcrumbText.includes('main.rs') && breadcrumbText.includes(':3'), `Expected breadcrumb main.rs :3, got ${breadcrumbText}`);
    metrics.checks.push('PASS: Ctrl+Shift+F Search & file:line jump + lazy CodeEditor loaded');

    // Performance: open 2,050-line file < 300ms
    const bigOpenMs = await evalJs(
      cdp,
      `new Promise((resolve) => {
        const btns = [...document.querySelectorAll('[data-testid="code-rail-explorer"]')];
        btns[0].click();
        setTimeout(() => {
          const rows = [...document.querySelectorAll('[data-testid="code-drawer-file-open"]')];
          const bigBtn = rows.find((b) => b.getAttribute('data-path') === 'src/big_file.rs');
          const t0 = performance.now();
          bigBtn.click();
          const check = () => {
            const tabActive = document.querySelector('[data-testid="code-editor-tab"]')?.closest('.is-active')?.textContent ?? '';
            const cmText = document.querySelector('.cm-content')?.textContent ?? '';
            if (cmText.includes('item_1()')) {
              resolve(Number((performance.now() - t0).toFixed(2)));
            } else {
              requestAnimationFrame(check);
            }
          };
          requestAnimationFrame(check);
        }, 50);
      })`,
      true,
    );
    metrics.largeFile2050Ms = bigOpenMs;
    assert(bigOpenMs < 300, `2,050-line file took ${bigOpenMs}ms (>= 300ms)`);
    metrics.checks.push(`PASS: 2,050-line file opened in ${bigOpenMs}ms (< 300ms)`);

    // Select src/main.rs tab, edit content, Ctrl+S save with base_sha256
    await evalJs(
      cdp,
      `[...document.querySelectorAll('[data-testid="code-editor-tab"]')].find((el) => el.getAttribute('title') === 'src/main.rs').click()`,
    );
    await waitFor(cdp, `(document.querySelector('.cm-content')?.textContent ?? '').includes('HELLO_TOKEN')`);
    await evalJs(cdp, `document.querySelector('.cm-content').focus()`);
    await cdp.send('Input.insertText', { text: '// edited\n' });
    await waitFor(cdp, `document.querySelector('[data-testid="code-editor-dirty-dot"]') !== null`, 4000, 'dirty dot');
    await pressShortcut(cdp, { key: 's', code: 'KeyS', windowsVirtualKeyCode: 83, modifiers: 2 });
    await waitFor(cdp, `document.querySelector('[data-testid="code-editor-dirty-dot"]') === null`, 5000, 'dirty cleared on save');
    assert(recorded.savedFiles.length >= 1, 'Expected PUT /api/code/sessions/{id}/file save call');
    metrics.checks.push('PASS: Edit + dirty dot + Ctrl+S save with base_sha256');

    // 1c. Ctrl+` toggles Ghostty @xterm/xterm PTY panel UNDER EDITOR ONLY + lazy chunk + multi-shell + Problems
    assert((await evalJs(cdp, `document.querySelector('[data-testid="code-bottom-panel"]') === null`)), 'Bottom panel hidden initially');
    assert(
      recorded.terminalChunksFetched.length === 0,
      `CodeTerminal lazy chunk loaded prematurely: ${recorded.terminalChunksFetched.join(',')}`,
    );
    await pressShortcut(cdp, { key: '`', code: 'Backquote', windowsVirtualKeyCode: 192, modifiers: 2 });
    await waitFor(cdp, `document.querySelector('[data-testid="code-bottom-panel"]') !== null`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-pty-tab"]') !== null`, 6000, 'Shell 1 PTY created');
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-pty-viewport"] .xterm-rows') !== null`,
      5000,
      'xterm rendered',
    );
    assert(
      recorded.terminalChunksFetched.length > 0,
      'Expected CodeTerminal lazy chunk to load only after opening Terminal',
    );
    const termSurfaceAudit = await evalJs(
      cdp,
      `(() => {
        const bp = document.querySelector('[data-testid="code-bottom-panel"]').getBoundingClientRect();
        const ag = document.querySelector('[data-testid="code-agent-panel"]').getBoundingClientRect();
        const surf = document.querySelector('[data-testid="code-terminal-output"]');
        const inputCount = document.querySelectorAll('[data-testid="code-terminal-panel"] input').length;
        return {
          underEditorOnly: bp.right <= ag.left + 1,
          bg: surf ? getComputedStyle(surf).backgroundColor : null,
          inputCount,
        };
      })()`,
    );
    assert(termSurfaceAudit.underEditorOnly, 'Bottom panel must sit under editor only (never under agent panel)');
    assert(termSurfaceAudit.inputCount === 0, `Expected 0 chat <input> inside terminal, got ${termSurfaceAudit.inputCount}`);
    assert(termSurfaceAudit.bg === 'rgb(11, 13, 18)', `Expected Ghostty obsidian bg rgb(11, 13, 18), got ${termSurfaceAudit.bg}`);
    assert(recorded.ptyResizes.length >= 1, 'Expected initial FitAddon resize POST .../pty/{id}/resize');

    // Type cargo --version into xterm via keyboard input
    await evalJs(cdp, `document.querySelector('[data-testid="code-terminal-output"]').click()`);
    await sleep(80);
    await cdp.send('Input.insertText', { text: 'cargo --version' });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await waitFor(
      cdp,
      `(document.querySelector('[data-testid="code-pty-viewport"] .xterm-rows')?.innerText ?? '').includes('cargo 1.84.0')`,
      5000,
      'cargo --version xterm SSE output',
    );
    await captureShots(cdp, 'terminal-open', metrics);

    // Test multi-shell tabs (create up to 3, disabled at 3, switch back preserves buffer, close calls DELETE)
    await evalJs(cdp, `document.querySelector('[data-testid="code-pty-new-btn"]').click()`);
    await waitFor(cdp, `document.querySelectorAll('[data-testid="code-pty-tab"]').length === 2`, 4000, '2nd PTY shell');
    await evalJs(cdp, `document.querySelector('[data-testid="code-pty-new-btn"]').click()`);
    await waitFor(cdp, `document.querySelectorAll('[data-testid="code-pty-tab"]').length === 3`, 4000, '3rd PTY shell');
    assert(
      await evalJs(cdp, `document.querySelector('[data-testid="code-pty-new-btn"]').disabled === true`),
      'Expected + new shell button disabled at max 3 shells',
    );
    // Switch to Shell 2 and confirm Ctrl+L passes straight to PTY (\x0c) without focusing Composer, then switch back to Shell 1
    await evalJs(cdp, `document.querySelector('[data-testid="code-pty-tab"][data-pty-id="pty_2"] .code-pty-tab-select').click()`);
    await sleep(60);
    await evalJs(cdp, `document.querySelector('[data-testid="code-terminal-output"]').click()`);
    await pressShortcut(cdp, { key: 'l', code: 'KeyL', windowsVirtualKeyCode: 76, modifiers: 2 });
    await waitFor(
      cdp,
      `document.activeElement?.closest('.code-xterm-surface') !== null`,
      2000,
      'Ctrl+L stays in terminal',
    );
    await sleep(80);
    assert(
      recorded.ptyInputs.some((i) => i.ptyId === 'pty_2' && i.data.includes('\x0c')),
      'Expected Ctrl+L (\\x0c) to pass straight through to PTY shell',
    );
    await evalJs(cdp, `document.querySelector('[data-testid="code-pty-tab"][data-pty-id="pty_1"] .code-pty-tab-select').click()`);
    await waitFor(
      cdp,
      `!document.querySelector('[data-testid="code-pty-viewport"][data-pty-id="pty_1"]').classList.contains('is-hidden') && (document.querySelector('[data-testid="code-pty-viewport"][data-pty-id="pty_1"] .xterm-rows')?.innerText ?? '').includes('cargo 1.84.0')`,
      4000,
      'Shell 1 buffer preserved after switching tabs',
    );
    // Close Shell 3 via X button -> DELETE /pty/pty_3
    await evalJs(cdp, `document.querySelector('[data-testid="code-pty-tab"][data-pty-id="pty_3"] [data-testid="code-pty-close-btn"]').click()`);
    await waitFor(cdp, `document.querySelectorAll('[data-testid="code-pty-tab"]').length === 2`, 4000, 'Shell 3 closed');
    assert(recorded.ptyClosed.some((c) => c.ptyId === 'pty_3'), 'Expected DELETE /pty/pty_3 call');

    // Test Send to agent (reads last 200 buffer lines when no selection -> populates composer), then Clear input
    await evalJs(cdp, `document.querySelector('[data-testid="code-terminal-send-to-chat-btn"]').click()`);
    await waitFor(
      cdp,
      `(document.querySelector('[data-testid="code-composer-input"]')?.value ?? '').includes('cargo 1.84.0')`,
      3000,
      'Send to agent populated composer',
    );
    await evalJs(
      cdp,
      `(() => {
        const inp = document.querySelector('[data-testid="code-composer-input"]');
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
        setter.call(inp, '');
        inp.dispatchEvent(new Event('input', { bubbles: true }));
      })()`,
    );

    // Run cargo check inside xterm -> ANSI stripped -> Problems tab parses E0308 and click jumps to src/lib.rs:4
    await evalJs(cdp, `document.querySelector('[data-testid="code-terminal-output"]').click()`);
    await sleep(60);
    await cdp.send('Input.insertText', { text: 'cargo check' });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await waitFor(
      cdp,
      `(document.querySelector('[data-testid="code-pty-viewport"][data-pty-id="pty_1"] .xterm-rows')?.innerText ?? '').includes('error[E0308]')`,
      5000,
      'cargo check ANSI output in xterm',
    );
    await evalJs(cdp, `document.querySelector('[data-testid="code-bottom-tab-output"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-output-log"]') !== null`);
    const probMs = await evalJs(
      cdp,
      `new Promise((resolve) => {
        const t0 = performance.now();
        document.querySelector('[data-testid="code-bottom-tab-problems"]').click();
        requestAnimationFrame(() => resolve(Number((performance.now() - t0).toFixed(2))));
      })`,
      true,
    );
    metrics.panelSwitchMs.problems = probMs;
    assert(probMs < 50, `Problems tab switch took ${probMs}ms`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-problems-list"] .code-problem-row') !== null`);
    await evalJs(cdp, `document.querySelector('[data-testid="code-problems-list"] .code-problem-row').click()`);
    await waitFor(cdp, `(document.querySelector('[data-testid="code-breadcrumbs"]')?.innerText ?? '').includes('lib.rs')`);
    await waitFor(
      cdp,
      `[...document.querySelectorAll('.cm-content span')].some((s) => s.textContent === 'pub')`,
      5000,
      'Rust dark syntax highlighting spans',
    );
    const darkSyntaxContrast = await evalJs(
      cdp,
      `(() => {
        const parseRgb = (str) => {
          const m = String(str).match(/rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)/);
          return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
        };
        const lum = ([r, g, b]) => {
          const ch = [r, g, b].map((v) => {
            const x = v / 255;
            return x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
          });
          return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
        };
        const ratio = (c1, c2) => {
          const l1 = lum(c1);
          const l2 = lum(c2);
          return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
        };
        const editorBg = parseRgb(getComputedStyle(document.querySelector('.cm-editor')).backgroundColor);
        const spans = [...document.querySelectorAll('.cm-content span')];
        const out = { editorBg, tokens: {} };
        for (const word of ['pub', 'fn', 'add']) {
          const el = spans.find((s) => s.textContent.trim() === word);
          if (!el) continue;
          const fg = parseRgb(getComputedStyle(el).color);
          out.tokens[word] = { fg, ratio: fg && editorBg ? Number(ratio(fg, editorBg).toFixed(2)) : 0 };
        }
        return out;
      })()`,
    );
    assert(
      darkSyntaxContrast?.tokens?.pub?.ratio >= 4.5 &&
        darkSyntaxContrast?.tokens?.fn?.ratio >= 4.5 &&
        darkSyntaxContrast?.tokens?.add?.ratio >= 4.5,
      `Dark syntax contrast < 4.5:1: ${JSON.stringify(darkSyntaxContrast)}`,
    );
    metrics.darkSyntaxContrast = darkSyntaxContrast;
    metrics.checks.push(
      `PASS: Dark syntax contrast >= 4.5:1 (${JSON.stringify(darkSyntaxContrast.tokens)})`,
    );
    metrics.checks.push('PASS: Bottom terminal under editor only, cargo --version, Output & Problems jump');

    // 1d. Composer: Shift+Enter newline, @main.rs chip & send -> Read 3 files + inline diff
    await pressShortcut(cdp, { key: 'l', code: 'KeyL', windowsVirtualKeyCode: 76, modifiers: 2 });
    await evalJs(cdp, `document.querySelector('[data-testid="code-composer-input"]').focus()`);
    // Verify '/' slash command popover (/run, /clear, etc.)
    for (const ch of '/cl') {
      await cdp.send('Input.insertText', { text: ch });
      await sleep(30);
    }
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-slash-popover"]') !== null && document.querySelector('[data-testid="code-slash-clear"]') !== null && document.querySelector('[data-testid="code-slash-popover"] .code-slash-opt')?.getAttribute('data-testid') === 'code-slash-clear'`,
      3000,
      '/clear slash option first',
    );
    await sleep(50);
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await waitFor(cdp, `document.querySelector('[data-testid="code-composer-input"]').value === ''`, 3000, '/clear cleared input');

    // Verify '/' popover & Shift+Enter newline vs Enter send with @main.rs explain
    await cdp.send('Input.insertText', { text: '@main' });
    await waitFor(cdp, `document.querySelector('[data-testid="code-file-popover"]') !== null`, 3000, '@file popover');
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await waitFor(cdp, `document.querySelector('[data-testid="code-mention-chip-main.rs"]') !== null`, 3000, '@main.rs chip');
    await cdp.send('Input.insertText', { text: 'explain' });
    const countBeforeShiftEnter = recorded.promptsReceived.length;
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', modifiers: 8, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', modifiers: 8, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await sleep(80);
    assert(recorded.promptsReceived.length === countBeforeShiftEnter, 'Shift+Enter must not submit');
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await waitFor(
      cdp,
      `(document.querySelector('[data-testid="code-tool-timeline"]')?.innerText ?? '').includes('Read 3 files')`,
      6000,
      'grouped Read 3 files',
    );
    await waitFor(cdp, `document.querySelector('[data-testid="code-diff-apr_diff_1"]') !== null`, 6000, 'inline diff');
    assert(recorded.promptsReceived.some((p) => p.includes('@src/main.rs') && p.includes('explain')));

    // Capture active diff screenshots (dark + light, 1920x1080 + 1366x768)
    await captureShots(cdp, 'active-diff', metrics);

    // 1e. Inline diff Accept -> POST /api/approvals/apr_diff_1 (allow: true) & reloads clean tab + Undo works
    await evalJs(cdp, `document.querySelector('[data-testid="code-diff-accept-apr_diff_1"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-diff-apr_diff_1"]') === null`, 5000, 'diff accepted');
    assert(
      recorded.approvalsDecided.some((a) => a.id === 'apr_diff_1' && a.allow === true),
      'Expected POST /api/approvals/apr_diff_1 allow:true',
    );
    // Select main.rs tab and confirm updated content reloaded cleanly (no dirty dot)
    await evalJs(
      cdp,
      `[...document.querySelectorAll('[data-testid="code-editor-tab"]')].find((el) => el.getAttribute('title') === 'src/main.rs').click()`,
    );
    await waitFor(cdp, `(document.querySelector('.cm-content')?.textContent ?? '').includes('v2_ready')`, 5000, 'v2_ready reloaded');
    // Verify Undo via editor Undo (Ctrl+Z after manual edit round-trip)
    await evalJs(cdp, `document.querySelector('.cm-content').focus()`);
    await cdp.send('Input.insertText', { text: '// undo-check\n' });
    await waitFor(cdp, `(document.querySelector('.cm-content')?.textContent ?? '').includes('undo-check')`);
    await pressShortcut(cdp, { key: 'z', code: 'KeyZ', windowsVirtualKeyCode: 90, modifiers: 2 });
    await waitFor(cdp, `!(document.querySelector('.cm-content')?.textContent ?? '').includes('undo-check')`);
    metrics.checks.push('PASS: @main.rs explain chip, Read 3 files group, inline diff Accept, clean reload & Undo');

    // Verify >5,000 line guard in CodeDiffView
    await evalJs(cdp, `document.querySelector('[data-testid="code-composer-input"]').focus()`);
    await cdp.send('Input.insertText', { text: 'inspect huge_5001' });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    await waitFor(cdp, `document.querySelector('[data-testid="code-diff-too-large"]') !== null`, 6000, '>5000 line guard card');
    metrics.checks.push('PASS: >5,000-line diff guard card rendered cleanly');

    // 1f. '?' Keyboard map modal documents all 10 shortcuts
    await evalJs(cdp, `document.querySelector('[data-testid="code-help-btn"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-shortcuts-modal"]') !== null`);
    const kbdCount = await evalJs(cdp, `document.querySelectorAll('[data-testid="code-shortcuts-modal"] .code-kbd').length`);
    assert(kbdCount === 10, `Expected 10 shortcuts in help modal, got ${kbdCount}`);
    await evalJs(cdp, `document.querySelector('[data-testid="code-shortcuts-modal"]').click()`);
    metrics.checks.push('PASS: ? Keyboard map modal lists all 10 shortcuts');

    // Measure panel-toggle layout shift at steady 1920x1080 (excluding viewport resize screenshot sweeps)
    await evalJs(cdp, `window.__clsEntries = [];`);
    const beforeChromeRects = await evalJs(
      cdp,
      `({
        headerTop: Math.round(document.querySelector('.code-header').getBoundingClientRect().top),
        headerHeight: Math.round(document.querySelector('.code-header').getBoundingClientRect().height),
        statusTop: Math.round(document.querySelector('.code-status-bar').getBoundingClientRect().top),
        agentLeft: Math.round(document.querySelector('.code-agent-panel').getBoundingClientRect().left),
      })`,
    );
    await pressShortcut(cdp, { key: 'j', code: 'KeyJ', windowsVirtualKeyCode: 74, modifiers: 2 });
    await sleep(220);
    await pressShortcut(cdp, { key: 'j', code: 'KeyJ', windowsVirtualKeyCode: 74, modifiers: 2 });
    await sleep(220);
    await pressShortcut(cdp, { key: 'b', code: 'KeyB', windowsVirtualKeyCode: 66, modifiers: 2 });
    await sleep(220);
    await pressShortcut(cdp, { key: 'b', code: 'KeyB', windowsVirtualKeyCode: 66, modifiers: 2 });
    await sleep(220);
    const afterChromeRects = await evalJs(
      cdp,
      `({
        headerTop: Math.round(document.querySelector('.code-header').getBoundingClientRect().top),
        headerHeight: Math.round(document.querySelector('.code-header').getBoundingClientRect().height),
        statusTop: Math.round(document.querySelector('.code-status-bar').getBoundingClientRect().top),
        agentLeft: Math.round(document.querySelector('.code-agent-panel').getBoundingClientRect().left),
      })`,
    );
    assert(
      JSON.stringify(beforeChromeRects) === JSON.stringify(afterChromeRects),
      `Chrome shifted on panel toggles: ${JSON.stringify(beforeChromeRects)} -> ${JSON.stringify(afterChromeRects)}`,
    );
    const clsValues = await evalJs(cdp, `window.__clsEntries || []`);
    metrics.clsScore = Array.isArray(clsValues) ? Number(clsValues.reduce((s, v) => s + v, 0).toFixed(6)) : 0;
    assert(metrics.clsScore === 0, `Unexpected layout shift on panel toggles: CLS=${metrics.clsScore}`);
    metrics.checks.push(`PASS: Zero layout shift on panel toggles (CLS=${metrics.clsScore})`);

    // 1g. R3-P5-03: Single-source model text across Header badge & Status Bar
    const autoBadgeText = await evalJs(
      cdp,
      `({
        header: document.querySelector('[data-testid="code-header-model-badge"]')?.textContent?.trim(),
        status: document.querySelector('[data-testid="code-status-model"]')?.textContent?.replace(/^●\\s*/, '').trim(),
      })`,
    );
    assert(
      autoBadgeText.header === 'Auto · Qwen Coder 7B' && autoBadgeText.status === 'Auto · Qwen Coder 7B',
      `Expected identical 'Auto · Qwen Coder 7B' model text, got ${JSON.stringify(autoBadgeText)}`,
    );
    await evalJs(cdp, `document.querySelector('[data-testid="model-chip-btn"]').click()`);
    await waitFor(cdp, `document.querySelector('.cw-model-popover [role="menuitemradio"]') !== null`);
    await evalJs(
      cdp,
      `[...document.querySelectorAll('.cw-model-popover [role="menuitemradio"]')].find((el) => el.textContent.includes('Qwen Coder 7B')).click()`,
    );
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-header-model-badge"]')?.textContent?.trim() === 'Qwen Coder 7B' && document.querySelector('[data-testid="code-status-model"]')?.textContent?.replace(/^●\\s*/, '').trim() === 'Qwen Coder 7B'`,
      3000,
      'explicit model badge sync',
    );
    await evalJs(cdp, `document.querySelector('[data-testid="model-chip-btn"]').click()`);
    await waitFor(cdp, `document.querySelector('.cw-model-popover [role="menuitemradio"]') !== null`);
    await evalJs(
      cdp,
      `[...document.querySelectorAll('.cw-model-popover [role="menuitemradio"]')].find((el) => el.querySelector('.cw-model-opt-name')?.textContent?.trim() === 'Auto').click()`,
    );
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-header-model-badge"]')?.textContent?.trim() === 'Auto · Qwen Coder 7B' && document.querySelector('[data-testid="code-status-model"]')?.textContent?.replace(/^●\\s*/, '').trim() === 'Auto · Qwen Coder 7B'`,
      3000,
      'auto model badge sync restore',
    );
    metrics.checks.push('PASS: R3-P5-03 header badge & status bar read single model display string');

    // 1h. R3-P5-02: One merged pill when file is both pinned and @-mentioned
    await evalJs(
      cdp,
      `(() => {
        const row = document.querySelector('[data-testid="code-drawer-file-open"][data-path="src/main.rs"]').closest('.code-tree-row');
        const pinBtn = row.querySelector('[data-testid="code-file-pin-btn"]');
        const atBtn = row.querySelector('[data-testid="code-file-at-btn"]');
        if (!pinBtn.classList.contains('is-active')) pinBtn.click();
        atBtn.click();
      })()`,
    );
    await waitFor(
      cdp,
      `document.querySelectorAll('[data-testid="code-composer-context-row"] .code-ctx-pill[title="src/main.rs"]').length === 1`,
      3000,
      'single merged pill for pinned + @mentioned src/main.rs',
    );
    const mergedPillInfo = await evalJs(
      cdp,
      `(() => {
        const pills = [...document.querySelectorAll('[data-testid="code-composer-context-row"] .code-ctx-pill')];
        const mainPills = pills.filter((el) => el.getAttribute('title') === 'src/main.rs');
        return {
          mainCount: mainPills.length,
          hasPinnedClass: mainPills[0]?.classList.contains('is-pinned') ?? false,
          hasPinnedTag: (mainPills[0]?.textContent ?? '').includes('pinned'),
          testId: mainPills[0]?.getAttribute('data-testid') ?? null,
        };
      })()`,
    );
    assert(
      mergedPillInfo.mainCount === 1 &&
        mergedPillInfo.hasPinnedClass &&
        mergedPillInfo.hasPinnedTag &&
        mergedPillInfo.testId === 'code-mention-chip-main.rs',
      `Expected merged single pinned+mentioned pill, got ${JSON.stringify(mergedPillInfo)}`,
    );
    await evalJs(
      cdp,
      `document.querySelector('[data-testid="code-composer-context-row"] button[aria-label="Remove src/main.rs"]').click()`,
    );
    await waitFor(
      cdp,
      `document.querySelectorAll('[data-testid="code-composer-context-row"] .code-ctx-pill[title="src/main.rs"]').length === 0`,
      3000,
      'merged pill removed cleanly',
    );
    metrics.checks.push('PASS: R3-P5-02 pinned + @-mentioned file merges into single pill with pin icon');

    // 1i. R3-P5-01: 4-tier responsive matrix & DOM rect intersection audit (1366, 1024, 760, 390)
    const auditResponsiveGeometry = async (expectedMode) => {
      return evalJs(
        cdp,
        `(() => {
          const rectOf = (sel) => {
            const el = document.querySelector(sel);
            if (!el) return null;
            const cs = getComputedStyle(el);
            if (cs.display === 'none' || cs.visibility === 'hidden') return null;
            const r = el.getBoundingClientRect();
            if (r.width <= 1 || r.height <= 1) return null;
            return {
              left: r.left,
              top: r.top,
              right: r.right,
              bottom: r.bottom,
              width: r.width,
              height: r.height,
              isOverlay: el.classList.contains('is-overlay') || el.classList.contains('is-drawer'),
            };
          };
          const overlapArea = (a, b) => {
            if (!a || !b) return 0;
            const w = Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left) - 1);
            const h = Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) - 1);
            return Number((w * h).toFixed(2));
          };
          const view = document.querySelector('.code-view');
          const mode = view?.getAttribute('data-responsive');
          const header = rectOf('.code-header');
          const ideBody = rectOf('.code-ide-body');
          const rail = rectOf('.code-activity-rail');
          const side = rectOf('.code-side-panel');
          const center = rectOf('.code-center-pane');
          const editorSlot = rectOf('.code-center-editor-slot');
          const bottom = rectOf('[data-testid="code-bottom-panel"]');
          const agent = rectOf('[data-testid="code-agent-panel"]');
          const status = rectOf('[data-testid="code-status-bar"]');
          const dockedPairs = [
            ['header', header, 'ideBody', ideBody],
            ['header', header, 'status', status],
            ['ideBody', ideBody, 'status', status],
            ['rail', rail, 'center', center],
            ['editorSlot', editorSlot, 'bottom', bottom],
          ];
          if (side && !side.isOverlay) dockedPairs.push(['side', side, 'center', center], ['rail', rail, 'side', side]);
          if (agent && !agent.isOverlay) {
            dockedPairs.push(['center', center, 'agent', agent], ['bottom', bottom, 'agent', agent]);
            if (side && !side.isOverlay) dockedPairs.push(['side', side, 'agent', agent]);
          }
          const overlaps = [];
          for (const [n1, r1, n2, r2] of dockedPairs) {
            const area = overlapArea(r1, r2);
            if (area > 0) overlaps.push({ pair: n1 + '<->' + n2, area, r1, r2 });
          }
          return {
            mode,
            expectedOk: mode === '${expectedMode}',
            docOverflowX: document.documentElement.scrollWidth - window.innerWidth,
            innerWidth: window.innerWidth,
            innerHeight: window.innerHeight,
            statusInViewport: Boolean(status && status.bottom <= window.innerHeight + 1 && status.top >= 0 && status.height >= 20),
            statusRect: status,
            bottomRect: bottom,
            centerRect: center,
            agentRect: agent,
            sideRect: side,
            overlaps,
          };
        })()`,
      );
    };

    const responsiveResults = [];
    // Ensure bottom terminal panel is closed for initial 1366/1024 checks, then test open at narrow widths
    if (await evalJs(cdp, `document.querySelector('[data-testid="code-bottom-panel"]') !== null`)) {
      await pressShortcut(cdp, { key: 'j', code: 'KeyJ', windowsVirtualKeyCode: 74, modifiers: 2 });
      await waitFor(cdp, `document.querySelector('[data-testid="code-bottom-panel"]') === null`);
    }

    // Width 1: 1366x768 (desktop 3-pane)
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1366, height: 768, deviceScaleFactor: 1, mobile: false });
    await waitFor(cdp, `document.querySelector('.code-view')?.getAttribute('data-responsive') === 'desktop'`, 3000, 'desktop 1366');
    await sleep(160);
    const geo1366 = await auditResponsiveGeometry('desktop');
    assert(geo1366.expectedOk && geo1366.overlaps.length === 0 && geo1366.statusInViewport && geo1366.docOverflowX <= 0, `1366x768 layout fail: ${JSON.stringify(geo1366)}`);
    const shot1366 = await cdp.send('Page.captureScreenshot', { format: 'png' });
    await fs.writeFile(path.join(SHOTS_DIR, 'responsive-1366x768.png'), Buffer.from(shot1366.data, 'base64'));
    metrics.shots.push('responsive-1366x768.png');
    responsiveResults.push({ width: 1366, ...geo1366 });

    // Width 2: 1024x768 (agent-drawer + collapsed left rail)
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1024, height: 768, deviceScaleFactor: 1, mobile: false });
    await waitFor(cdp, `document.querySelector('.code-view')?.getAttribute('data-responsive') === 'agent-drawer'`, 3000, 'agent-drawer 1024');
    await sleep(160);
    const geo1024Closed = await auditResponsiveGeometry('agent-drawer');
    assert(
      geo1024Closed.expectedOk &&
        geo1024Closed.agentRect === null &&
        geo1024Closed.overlaps.length === 0 &&
        geo1024Closed.statusInViewport &&
        geo1024Closed.docOverflowX <= 0,
      `1024x768 closed layout fail: ${JSON.stringify(geo1024Closed)}`,
    );
    const shot1024 = await cdp.send('Page.captureScreenshot', { format: 'png' });
    await fs.writeFile(path.join(SHOTS_DIR, 'responsive-1024x768.png'), Buffer.from(shot1024.data, 'base64'));
    metrics.shots.push('responsive-1024x768.png');

    // Open slide-over Agent drawer via Header toggle -> verify drawer bounds & Esc/scrim close
    await evalJs(cdp, `document.querySelector('[data-testid="code-agent-drawer-btn"]').click()`);
    await waitFor(cdp, `getComputedStyle(document.querySelector('[data-testid="code-agent-panel"]')).display !== 'none'`, 3000, 'agent drawer opened');
    await sleep(160);
    const geo1024Drawer = await auditResponsiveGeometry('agent-drawer');
    assert(geo1024Drawer.agentRect !== null && geo1024Drawer.statusInViewport && geo1024Drawer.overlaps.length === 0, `1024x768 open drawer fail: ${JSON.stringify(geo1024Drawer)}`);
    const shot1024Drawer = await cdp.send('Page.captureScreenshot', { format: 'png' });
    await fs.writeFile(path.join(SHOTS_DIR, 'responsive-1024x768-drawer.png'), Buffer.from(shot1024Drawer.data, 'base64'));
    metrics.shots.push('responsive-1024x768-drawer.png');
    await evalJs(cdp, `document.querySelector('[data-testid="code-drawer-scrim"]').click()`);
    await waitFor(cdp, `getComputedStyle(document.querySelector('[data-testid="code-agent-panel"]')).display === 'none'`, 3000, 'agent drawer closed via scrim');
    // Ctrl+L opens drawer, Escape closes it cleanly
    await pressShortcut(cdp, { key: 'l', code: 'KeyL', windowsVirtualKeyCode: 76, modifiers: 2 });
    await waitFor(cdp, `getComputedStyle(document.querySelector('[data-testid="code-agent-panel"]')).display !== 'none'`, 3000, 'agent drawer opened via Ctrl+L');
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor(cdp, `getComputedStyle(document.querySelector('[data-testid="code-agent-panel"]')).display === 'none'`, 3000, 'agent drawer closed via Escape');
    responsiveResults.push({ width: 1024, ...geo1024Closed });

    // Width 3: 760x720 (single-pane + full-width bottom terminal under active pane)
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 760, height: 720, deviceScaleFactor: 1, mobile: false });
    await waitFor(cdp, `document.querySelector('.code-view')?.getAttribute('data-responsive') === 'single-pane'`, 3000, 'single-pane 760');
    await evalJs(cdp, `document.querySelector('[data-testid="code-pane-tab-editor"]').click()`);
    // Toggle bottom panel via status bar terminal button so full-width bottom pane is verified at 760 & 390
    await evalJs(cdp, `document.querySelector('[data-testid="code-terminal-toggle-btn"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="code-bottom-panel"]') !== null`, 3000, 'single-pane bottom panel opened');
    await sleep(180);
    const geo760 = await auditResponsiveGeometry('single-pane');
    assert(
      geo760.expectedOk &&
        geo760.sideRect === null &&
        geo760.overlaps.length === 0 &&
        geo760.statusInViewport &&
        geo760.docOverflowX <= 0 &&
        geo760.bottomRect &&
        geo760.bottomRect.width >= 756,
      `760x720 single-pane fail: ${JSON.stringify(geo760)}`,
    );
    const shot760 = await cdp.send('Page.captureScreenshot', { format: 'png' });
    await fs.writeFile(path.join(SHOTS_DIR, 'responsive-760x720.png'), Buffer.from(shot760.data, 'base64'));
    metrics.shots.push('responsive-760x720.png');
    // Verify switching Explorer & Agent tabs cleanly at 760
    await evalJs(cdp, `document.querySelector('[data-testid="code-pane-tab-explorer"]').click()`);
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="code-side-panel"]:not(.is-collapsed)') !== null && document.querySelector('[data-testid="code-explorer-tree"]') !== null && getComputedStyle(document.querySelector('[data-testid="code-agent-panel"]')).display === 'none'`,
    );
    await evalJs(cdp, `document.querySelector('[data-testid="code-pane-tab-agent"]').click()`);
    await waitFor(
      cdp,
      `getComputedStyle(document.querySelector('[data-testid="code-agent-panel"]')).display !== 'none' && document.querySelector('[data-testid="code-side-panel"].is-collapsed') !== null`,
    );
    await evalJs(cdp, `document.querySelector('[data-testid="code-pane-tab-editor"]').click()`);
    responsiveResults.push({ width: 760, ...geo760 });

    // Width 4: 390x844 (mobile single-pane + bottom terminal + sticky status bar)
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: false });
    await sleep(180);
    const geo390 = await auditResponsiveGeometry('single-pane');
    assert(
      geo390.expectedOk &&
        geo390.sideRect === null &&
        geo390.overlaps.length === 0 &&
        geo390.statusInViewport &&
        geo390.docOverflowX <= 0 &&
        geo390.bottomRect &&
        geo390.bottomRect.width >= 386,
      `390x844 single-pane fail: ${JSON.stringify(geo390)}`,
    );
    const shot390 = await cdp.send('Page.captureScreenshot', { format: 'png' });
    await fs.writeFile(path.join(SHOTS_DIR, 'responsive-390x844.png'), Buffer.from(shot390.data, 'base64'));
    metrics.shots.push('responsive-390x844.png');
    responsiveResults.push({ width: 390, ...geo390 });
    metrics.responsiveAudit = responsiveResults;
    metrics.checks.push(
      'PASS: R3-P5-01 responsive layout verified with 0 rect overlap & sticky status bar at 1366/1024/760/390',
    );

    assert(metrics.consoleErrors.length === 0, `Console errors observed: ${metrics.consoleErrors.join('; ')}`);
    metrics.checks.push('PASS: Zero console errors across entire Code v2 + responsive sweep');

    cdp.close();
  } catch (err) {
    console.error('DIAGNOSTICS:', JSON.stringify({
      consoleErrors: metrics.consoleErrors,
      requests: recorded.requests,
    }, null, 2));
    throw err;
  } finally {
    try {
      const killer = spawn('taskkill', ['/PID', String(edge.pid), '/T', '/F'], { stdio: 'ignore' });
      await new Promise((r) => {
        killer.on('exit', r);
        setTimeout(r, 4000);
      });
    } catch {
      /* ignore */
    }
    server.close();
    await fs.rm(profileDir, { recursive: true, force: true }).catch(() => {});
  }

  console.log(JSON.stringify(metrics, null, 2));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
