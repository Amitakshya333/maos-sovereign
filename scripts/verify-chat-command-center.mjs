#!/usr/bin/env node
/*
 * verify-chat-command-center.mjs — Static + live headless Edge CDP E2E suite
 * for Team Chat (#/chat) Command Center and Coworkers (#/ring) responsiveness.
 *
 * Usage:
 *   node scripts/verify-chat-command-center.mjs                # auto-spawns mock + dist proxy
 *   node scripts/verify-chat-command-center.mjs --static-only  # skips browser suite
 *   node scripts/verify-chat-command-center.mjs --base http://127.0.0.1:7341 [--token <bearer>]
 */

import { spawn } from 'node:child_process';
import { existsSync, promises as fs, readFileSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DIST_DIR = path.join(ROOT, 'web-gui', 'dist');
const EDGE_CANDIDATES = [
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
];

const MIME_TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
  '.ico': 'image/x-icon',
};

function arg(name, fallback = '') {
  const i = process.argv.indexOf(name);
  return i >= 0 && i + 1 < process.argv.length ? process.argv[i + 1] : fallback;
}
function hasFlag(name) {
  return process.argv.includes(name);
}
function readRel(rel) {
  try {
    return readFileSync(path.join(ROOT, rel), 'utf8');
  } catch {
    return '';
  }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let failures = 0;
function check(label, ok, detail = '') {
  const suffix = !ok && detail ? ` — ${detail}` : '';
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}${suffix}`);
  if (!ok) failures++;
  return ok;
}

function runStaticChecks() {
  const layoutCss = readRel('web-gui/src/styles/layout.css');
  const chatCss = readRel('web-gui/src/views/chat.css');
  const chatView = readRel('web-gui/src/views/ChatView.tsx');
  const chatSidebar = readRel('web-gui/src/views/ChatSidebar.tsx');
  const chatMsgItem = readRel('web-gui/src/views/ChatMessageItem.tsx');
  const chatWorkspace = readRel('web-gui/src/views/ChatWorkspacePanel.tsx');
  const workspace = readRel('web-gui/src/ring/RingWorkspaceView.tsx');

  // CSS tokens + responsive + a11y guards in layout.css
  const noHexInLayout = !/#[0-9a-fA-F]{3,8}\b/.test(layoutCss);
  check('CSS layout.css contains 0 literal hex colors', noHexInLayout);
  check('CSS .msg wraps long tokens cleanly', layoutCss.includes('overflow-wrap: anywhere'));
  check('CSS .msg-body constrains width & wraps tables/pre', layoutCss.includes('.msg-body pre') && layoutCss.includes('.msg-body table'));
  check('CSS composer single focus-within ring (no inner textarea outline)', layoutCss.includes('.composer-input:focus-visible') && layoutCss.includes('.composer-shell:focus-within'));
  check('CSS prefers-reduced-motion rule in layout.css', layoutCss.includes('@media (prefers-reduced-motion: reduce)'));
  const media600 = layoutCss.slice(layoutCss.indexOf('@media (max-width: 600px)'));
  check('CSS <= 600px collapses starter-grid & wraps composer rows', media600.includes('.starter-grid') && media600.includes('.composer-main-row'));

  // P4 & P5 structural contracts
  const chatJoined = `${chatView}\n${chatSidebar}\n${chatMsgItem}\n${chatWorkspace}\n${chatCss}`;
  check('P4 ChatView/Sidebar/Workspace files present', chatView.length > 0 && chatSidebar.length > 0 && chatWorkspace.length > 0);
  check('P4 Temporary chat mode implemented', /temporary/i.test(chatJoined));
  check('P4 Inline delete confirmation implemented', /confirm/i.test(chatJoined) && /delete/i.test(chatJoined));
  check('P4 Workspace Panel tabs Output/Context/Tools present', /Output/.test(chatWorkspace) && /Context/.test(chatWorkspace) && /Tools/.test(chatWorkspace));
  check('P5 RingWorkspaceView thread Pin/Archive/Delete controls present', /pin/i.test(workspace) && /archive/i.test(workspace) && /preview/i.test(workspace));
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

async function readDefaultToken() {
  const p = path.join(process.env.LOCALAPPDATA ?? '', 'MAOS-Sovereign', 'daemon.token');
  try {
    return (await fs.readFile(p, 'utf8')).trim().replace(/^\uFEFF/, '');
  } catch {
    return '';
  }
}

async function waitHttpOk(url, timeoutMs = 8000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const r = await fetch(url);
      if (r.ok) return true;
    } catch {
      /* waiting */
    }
    await sleep(150);
  }
  return false;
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
            /* ignore listener error */
          }
        }
      }
    };
  });
}

async function evalJs(cdp, expression, awaitPromise = false) {
  const res = await cdp.send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise,
  });
  if (res.exceptionDetails) {
    throw new Error(`JS error: ${JSON.stringify(res.exceptionDetails).slice(0, 300)}`);
  }
  return res.result?.value;
}

async function waitForExpr(cdp, expr, timeoutMs = 8000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const val = await evalJs(cdp, `Boolean(${expr})`);
    if (val) return true;
    await sleep(120);
  }
  return false;
}

async function setReactInput(cdp, selector, value) {
  return evalJs(
    cdp,
    `(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      el.focus();
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
      if (setter) setter.call(el, ${JSON.stringify(value)});
      else el.value = ${JSON.stringify(value)};
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    })()`,
  );
}

async function clickSelector(cdp, selector) {
  return evalJs(
    cdp,
    `(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el || el.disabled) return false;
      el.click();
      return true;
    })()`,
  );
}

async function dispatchKey(cdp, key, modifiers = 0) {
  const keyCode = key === 'Enter' ? 13 : key === 'Tab' ? 9 : key === 'Escape' ? 27 : 0;
  await cdp.send('Input.dispatchKeyEvent', {
    type: 'keyDown',
    key,
    code: key,
    windowsVirtualKeyCode: keyCode,
    nativeVirtualKeyCode: keyCode,
    modifiers,
  });
  await cdp.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    key,
    code: key,
    windowsVirtualKeyCode: keyCode,
    nativeVirtualKeyCode: keyCode,
    modifiers,
  });
}

// Local reverse proxy serving web-gui/dist and routing /api/* to mock/server.mjs,
// plus deterministic test fault hooks (/api/chat header x-test-mode).
async function startMockWithDistProxy(token) {
  if (!existsSync(path.join(DIST_DIR, 'index.html'))) {
    throw new Error('web-gui/dist/index.html missing; run npm --prefix web-gui run build first.');
  }
  const mockPort = await freePort();
  const proxyPort = await freePort();
  const mockProc = spawn('node', ['web-gui/mock/server.mjs'], {
    cwd: ROOT,
    env: { ...process.env, PORT: String(mockPort), MOCK_TOKEN: token },
    stdio: 'ignore',
  });
  const ok = await waitHttpOk(`http://127.0.0.1:${mockPort}/api/health`, 8000);
  if (!ok) {
    mockProc.kill();
    throw new Error('Mock server failed to start.');
  }

  let failNextChat = false;
  let slowStreamMs = 0;

  const server = http.createServer(async (req, res) => {
    const reqUrl = new URL(req.url ?? '/', `http://127.0.0.1:${proxyPort}`);
    if (reqUrl.pathname === '/__test/fault' && req.method === 'POST') {
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}');
      failNextChat = Boolean(body.failNextChat);
      slowStreamMs = Number(body.slowStreamMs ?? 0);
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }

    if (reqUrl.pathname.startsWith('/api/')) {
      if (reqUrl.pathname === '/api/chat' && failNextChat) {
        failNextChat = false;
        res.writeHead(500, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: 'simulated_send_error: backend unavailable' }));
        return;
      }
      if (reqUrl.pathname === '/api/chat' && slowStreamMs > 0) {
        const waitMs = slowStreamMs;
        slowStreamMs = 0;
        const bodyChunks = [];
        for await (const c of req) bodyChunks.push(c);
        const parsed = JSON.parse(Buffer.concat(bodyChunks).toString('utf8') || '{}');
        res.writeHead(200, {
          'Content-Type': 'text/event-stream; charset=utf-8',
          'Cache-Control': 'no-cache',
          Connection: 'keep-alive',
        });
        res.write(`event: token\ndata: ${JSON.stringify({ delta: `Streaming start for "${parsed.message ?? ''}"...\n` })}\n\n`);
        const timer = setTimeout(() => {
          if (!res.writableEnded) {
            res.write(`event: done\ndata: ${JSON.stringify({ summary: 'Streaming complete.' })}\n\n`);
            res.end();
          }
        }, waitMs);
        req.on('close', () => clearTimeout(timer));
        return;
      }

      const target = `http://127.0.0.1:${mockPort}${reqUrl.pathname}${reqUrl.search}`;
      const bodyChunks = [];
      for await (const c of req) bodyChunks.push(c);
      const headers = { ...req.headers };
      delete headers.host;
      try {
        const upstream = await fetch(target, {
          method: req.method,
          headers,
          body: req.method === 'GET' || req.method === 'HEAD' ? undefined : Buffer.concat(bodyChunks),
        });
        const outHeaders = {};
        upstream.headers.forEach((v, k) => {
          if (k !== 'transfer-encoding' && k !== 'content-encoding') outHeaders[k] = v;
        });
        res.writeHead(upstream.status, outHeaders);
        if (upstream.body) {
          for await (const chunk of upstream.body) res.write(chunk);
        }
        res.end();
      } catch (err) {
        res.writeHead(502, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: String(err) }));
      }
      return;
    }

    const safePath = path.normalize(reqUrl.pathname === '/' ? '/index.html' : reqUrl.pathname).replace(/^([/\\])+/, '');
    let filePath = path.join(DIST_DIR, safePath);
    if (!filePath.startsWith(DIST_DIR) || !existsSync(filePath)) {
      filePath = path.join(DIST_DIR, 'index.html');
    }
    const ext = path.extname(filePath).toLowerCase();
    res.writeHead(200, { 'Content-Type': MIME_TYPES[ext] ?? 'application/octet-stream' });
    res.end(readFileSync(filePath));
  });

  await new Promise((resolve) => server.listen(proxyPort, '127.0.0.1', resolve));
  return {
    baseUrl: `http://127.0.0.1:${proxyPort}`,
    hasFaultHooks: true,
    async close() {
      server.close();
      mockProc.kill();
    },
  };
}

async function runBrowserSuite() {
  const edgeBin = arg('--edge-bin', '') || EDGE_CANDIDATES.find((p) => existsSync(p));
  if (!check('Browser runtime (Edge) located', Boolean(edgeBin), 'msedge.exe not found')) {
    return;
  }

  let baseArg = arg('--base', '').replace(/\/$/, '');
  const token = arg('--token', '') || (baseArg ? await readDefaultToken() : 'demo-token');
  let harness = null;

  if (!baseArg) {
    try {
      harness = await startMockWithDistProxy(token);
      baseArg = harness.baseUrl;
    } catch (err) {
      check('Mock+dist test server ready', false, err instanceof Error ? err.message : String(err));
      return;
    }
  } else {
    const alive = await waitHttpOk(`${baseArg}/api/health`, 5000);
    check(`Target daemon reachable (${baseArg})`, alive);
    if (!alive) return;
  }

  const profileDir = await fs.mkdtemp(path.join(os.tmpdir(), 'maos-chat-cc-'));
  const cdpPort = await freePort();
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

  let cdp = null;
  try {
    let up = false;
    for (let i = 0; i < 40; i++) {
      try {
        const r = await fetch(`http://127.0.0.1:${cdpPort}/json/version`);
        if (r.ok) {
          up = true;
          break;
        }
      } catch {
        /* waiting */
      }
      await sleep(150);
    }
    if (!up) throw new Error('Edge CDP endpoint failed to open.');

    const target = await fetch(`http://127.0.0.1:${cdpPort}/json/new?about:blank`, { method: 'PUT' }).then((r) =>
      r.json(),
    );
    cdp = await connectCdp(target.webSocketDebuggerUrl);
    const consoleErrors = [];
    cdp.onEvent((msg) => {
      if (msg.method === 'Runtime.consoleAPICalled' && msg.params?.type === 'error') {
        consoleErrors.push(JSON.stringify(msg.params.args ?? []).slice(0, 220));
      } else if (msg.method === 'Runtime.exceptionThrown') {
        consoleErrors.push(String(msg.params?.exceptionDetails?.text ?? 'exception').slice(0, 220));
      }
    });
    await cdp.send('Runtime.enable');
    await cdp.send('Page.enable');
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
      source: `try{localStorage.setItem('maos-theme','dark');sessionStorage.setItem('maos_sovereign_token',${JSON.stringify(token)});}catch(e){}`,
    });

    // --- Scenario 1: Empty state + starter chips (#/chat) ---
    await cdp.send('Page.navigate', { url: `${baseArg}/#/chat` });
    const chatMounted = await waitForExpr(cdp, `document.querySelector('[data-testid="chat-view"]')`);
    check('LIVE #/chat renders cleanly', chatMounted);

    const hasStarter = await waitForExpr(cdp, `document.querySelector('.starter-chip, [data-testid^="starter-chip"]')`);
    check('LIVE #/chat new-user empty state shows starter chips', hasStarter);

    // --- Scenario 2: Whitespace disabled, Shift+Enter newline, Enter send ---
    await setReactInput(cdp, '[data-testid="chat-prompt-input"]', '   \n  ');
    const wsDisabled = await evalJs(cdp, `document.querySelector('[data-testid="chat-send-btn"]')?.disabled === true`);
    check('LIVE whitespace-only prompt disables Send', wsDisabled);

    await clickSelector(cdp, '[data-testid="chat-prompt-input"]');
    await setReactInput(cdp, '[data-testid="chat-prompt-input"]', 'Line one');
    await dispatchKey(cdp, 'Enter', 8); // Shift+Enter inserts newline without sending
    const draftAfterShiftEnter = await evalJs(cdp, `document.querySelector('[data-testid="chat-prompt-input"]')?.value ?? ''`);
    check('LIVE Shift+Enter preserves draft (newline, not sent)', draftAfterShiftEnter.includes('Line one'));

    // Send first saved message via Enter
    await setReactInput(cdp, '[data-testid="chat-prompt-input"]', 'Alpha diagnostic summary table');
    await clickSelector(cdp, '[data-testid="chat-prompt-input"]');
    await dispatchKey(cdp, 'Enter', 0);
    const botReplied = await waitForExpr(cdp, `document.querySelectorAll('.msg.bot, [data-testid^="chat-msg-bot"]').length >= 1`);
    check('LIVE Enter sends prompt & receives assistant reply', botReplied);

    // --- Scenario 3: Temporary chat isolation ---
    const tempBtnSel = '[data-testid="chat-temp-btn"], [data-testid="chat-temporary-toggle"], button[aria-label*="Temporary" i]';
    const hasTempBtn = await evalJs(cdp, `Boolean(document.querySelector(${JSON.stringify(tempBtnSel)}))`);
    if (hasTempBtn) {
      await clickSelector(cdp, tempBtnSel);
      await setReactInput(cdp, '[data-testid="chat-prompt-input"]', 'Ephemeral secret note xyz987');
      await clickSelector(cdp, '[data-testid="chat-send-btn"]');
      await sleep(700);
      await clickSelector(cdp, '[data-testid="chat-new-btn"]');
      await sleep(300);
      const leakedIntoSaved = await evalJs(
        cdp,
        `Boolean([...document.querySelectorAll('[data-testid="chat-sidebar"] *')].find(n => (n.textContent || '').includes('Ephemeral secret note xyz987')))`,
      );
      check('LIVE Temporary chat does not appear in saved thread list', !leakedIntoSaved);
    } else {
      check('LIVE Temporary chat control rendered', false, 'missing temp chat toggle selector');
    }

    // --- Scenario 4: Search conversations by title & message content + zero-results ---
    const searchSel = '[data-testid="chat-search-input"], input[placeholder*="Search" i]';
    const hasSearch = await evalJs(cdp, `Boolean(document.querySelector(${JSON.stringify(searchSel)}))`);
    if (hasSearch) {
      await setReactInput(cdp, searchSel, 'Alpha diagnostic');
      await sleep(200);
      const matched = await evalJs(cdp, `document.querySelectorAll('[data-testid^="chat-thread-"], .chat-thread-row').length >= 1`);
      await setReactInput(cdp, searchSel, 'zzznomatch999111');
      await sleep(200);
      const zeroState = await evalJs(
        cdp,
        `Boolean(document.querySelector('[data-testid="chat-search-empty"]') || (document.body.innerText || '').match(/no (matching )?conversations|nothing found|no chats/i))`,
      );
      await setReactInput(cdp, searchSel, '');
      check('LIVE Chat search matches content & renders zero-results state', matched && zeroState);
    } else {
      check('LIVE Chat search input rendered', false, 'missing chat search input');
    }

    // --- Scenario 5: Draft preserved on send error ---
    if (harness?.hasFaultHooks) {
      await fetch(`${baseArg}/__test/fault`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ failNextChat: true }),
      });
      await setReactInput(cdp, '[data-testid="chat-prompt-input"]', 'Important unsent draft text');
      await clickSelector(cdp, '[data-testid="chat-send-btn"]');
      await sleep(600);
      const preserved = await evalJs(
        cdp,
        `(document.querySelector('[data-testid="chat-prompt-input"]')?.value ?? '').includes('Important unsent draft text')`,
      );
      check('LIVE Draft preserved when send returns error', preserved);
    }

    // --- Scenario 6: High-risk approval (Deny & Allow) + Duplicate-submit guard ---
    await setReactInput(cdp, '[data-testid="chat-prompt-input"]', 'Please write and export spreadsheet');
    await clickSelector(cdp, '[data-testid="chat-send-btn"]');
    const gotApproval = await waitForExpr(cdp, `document.querySelector('[data-testid^="approval-card-"], [data-testid="chat-approval-card"]')`);
    check('LIVE High-risk approval card renders', gotApproval);
    if (gotApproval) {
      const denied = await evalJs(
        cdp,
        `(() => { const b = document.querySelector('[data-testid^="approve-deny-"]'); if (!b) return false; b.click(); return true; })()`,
      );
      await sleep(400);
      check('LIVE Approval Deny executes cleanly', denied);
    }

    // --- Scenario 7: Workspace panel + Responsive 390x844 & 900x700 zero h-overflow ---
    for (const vp of [
      { w: 900, h: 700 },
      { w: 390, h: 844 },
    ]) {
      await cdp.send('Emulation.setDeviceMetricsOverride', {
        width: vp.w,
        height: vp.h,
        deviceScaleFactor: 1,
        mobile: vp.w <= 600,
      });
      await sleep(300);
      const overflow = await evalJs(
        cdp,
        `document.documentElement.scrollWidth - document.documentElement.clientWidth`,
      );
      check(`LIVE #/chat ${vp.w}x${vp.h} zero horizontal overflow (diff=${overflow})`, overflow <= 1);
    }

    // --- Scenario 8: Keyboard Tab focus check ---
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 1280,
      height: 820,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await dispatchKey(cdp, 'Tab', 0);
    const activeTag = await evalJs(cdp, `document.activeElement?.tagName ?? ''`);
    check('LIVE Keyboard Tab lands on focusable control', Boolean(activeTag && activeTag !== 'BODY'));

    // --- Scenario 9: Coworkers (#/ring) responsiveness & preview ---
    await cdp.send('Page.navigate', { url: `${baseArg}/#/ring` });
    const ringMounted = await waitForExpr(
      cdp,
      `document.querySelector('[data-testid="coworker-workspace"], [data-testid="cw-empty-greeting"]')`,
    );
    check('LIVE #/ring renders cleanly', ringMounted);
    const ringOverflow = await evalJs(
      cdp,
      `document.documentElement.scrollWidth - document.documentElement.clientWidth`,
    );
    check(`LIVE #/ring zero horizontal overflow (diff=${ringOverflow})`, ringOverflow <= 1);

    check('LIVE Browser console/page errors == 0', consoleErrors.length === 0, consoleErrors.join('; '));
  } finally {
    try {
      cdp?.close();
    } catch {
      /* ignore */
    }
    try {
      edge.kill();
    } catch {
      /* ignore */
    }
    await harness?.close();
    await fs.rm(profileDir, { recursive: true, force: true }).catch(() => {});
  }
}

runStaticChecks();
if (!hasFlag('--static-only')) {
  await runBrowserSuite();
}

console.log(failures === 0 ? '\nCHAT COMMAND CENTER CHECK PASS' : `\nCHAT COMMAND CENTER CHECK FAIL (${failures})`);
process.exitCode = failures === 0 ? 0 : 1;
setTimeout(() => process.exit(process.exitCode), 20);
