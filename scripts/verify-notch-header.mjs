#!/usr/bin/env node
/*
 * verify-notch-header.mjs — E2E & visual verification for Fix (1) solid notch opacity
 * and Fix (2) centered Ctrl+K header clearance around Sovereign Notch.
 * Zero npm deps (Node 22+ built-in http, fs, net, child_process, WebSocket + Edge CDP).
 */

import { spawn } from 'node:child_process';
import { existsSync, promises as fs } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');
const DIST_DIR = path.join(REPO_ROOT, 'web-gui', 'dist');
const SHOTS_DIR = path.join(REPO_ROOT, 'docs', 'qa', 'notch-polish', 'shots');
const TOKEN = 'verify-notch-header-token';

const EDGE_CANDIDATES = [
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
];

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
      if (msg.id && pending.has(msg.id)) {
        const { res, rej } = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) rej(new Error(JSON.stringify(msg.error)));
        else res(msg.result);
      } else if (msg.method) {
        for (const h of handlers) h(msg);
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

function startMockServer() {
  const server = http.createServer(async (req, res) => {
    const reqUrl = new URL(req.url ?? '/', 'http://127.0.0.1');
    const pathname = reqUrl.pathname;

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

    if (pathname === '/api/health') return sendJson(200, { status: 'ok', mode: 'loopback', version: '2.0.0' });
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
        models: [],
      });
    }
    if (pathname === '/api/bots' || pathname === '/api/ring/bots') return sendJson(200, { bots: [] });
    if (pathname === '/api/artifacts') return sendJson(200, { artifacts: [] });
    if (pathname === '/api/approvals') return sendJson(200, { pending: [] });
    if (pathname === '/api/kb/status') {
      return sendJson(200, { kb_mode: 'fts_only', doc_count: 0, chunk_count: 0, vector_count: 0, requires_review_count: 0 });
    }
    if (pathname === '/api/netmon') return sendJson(200, { root_pid: process.pid, net_status: { status: 'clean' }, observations: [] });
    if (pathname === '/api/audit') return sendJson(200, { events: [] });
    if (pathname === '/api/chat/sessions') return sendJson(200, { sessions: [], persisted: true });
    if (pathname === '/api/ring/config') {
      return sendJson(200, { enabled: true, mode: 'workstation', user: 'local:mock', roots: [], missing_roots: [] });
    }
    if (pathname === '/api/ring/inbox') return sendJson(200, { items: [], brief: null });
    if (pathname === '/api/routines') return sendJson(200, { routines: [] });
    if (pathname === '/api/events') {
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache', Connection: 'keep-alive' });
      res.write(': connected\n\n');
      req.on('close', () => res.end());
      return;
    }

    return sendJson(200, {});
  });
  return server;
}

async function main() {
  assert(existsSync(DIST_DIR), `Built dist not found at ${DIST_DIR}. Run npm run build first.`);
  const edgeBin = EDGE_CANDIDATES.find((p) => existsSync(p));
  assert(edgeBin, 'Microsoft Edge binary not found.');

  await fs.mkdir(SHOTS_DIR, { recursive: true });
  const server = startMockServer();
  const httpPort = await freePort();
  await new Promise((resolve) => server.listen(httpPort, '127.0.0.1', resolve));
  const appUrl = `http://127.0.0.1:${httpPort}`;

  const cdpPort = await freePort();
  const profileDir = await fs.mkdtemp(path.join(os.tmpdir(), 'maos-notch-header-'));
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

  const results = {
    solidNotchBg: null,
    viewports: [],
    shots: [],
    consoleErrors: [],
  };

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
        /* retry */
      }
      await sleep(150);
    }
    assert(up, 'Edge CDP endpoint did not come up.');

    const target = await fetch(`http://127.0.0.1:${cdpPort}/json/new?about:blank`, { method: 'PUT' }).then((r) =>
      r.json(),
    );
    const cdp = await connectCdp(target.webSocketDebuggerUrl);
    await cdp.send('Runtime.enable');
    await cdp.send('Page.enable');
    cdp.onEvent((msg) => {
      if (msg.method === 'Runtime.consoleAPICalled' && msg.params?.type === 'error') {
        results.consoleErrors.push(JSON.stringify(msg.params.args));
      } else if (msg.method === 'Runtime.exceptionThrown') {
        results.consoleErrors.push(JSON.stringify(msg.params.exceptionDetails));
      }
    });

    await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
      source: `
        if (location.origin !== 'null') {
          sessionStorage.setItem('maos_sovereign_token', '${TOKEN}');
          localStorage.setItem('maos-theme', 'dark');
        }
      `,
    });

    // 1. Check Fix (1): Solid notch background is fully opaque rgb(6, 6, 8)
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 520, height: 140, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Page.navigate', { url: `${appUrl}/#/notch` });
    await waitFor(cdp, `document.querySelector('[data-testid="notch-window"]') !== null`, 10000, 'notch window');
    await evalJs(
      cdp,
      `document.documentElement.setAttribute('data-backdrop', 'solid'); document.querySelector('[data-testid="notch-window"]').setAttribute('data-backdrop', 'solid');`,
    );
    await sleep(120);
    results.solidNotchBg = await evalJs(
      cdp,
      `getComputedStyle(document.querySelector('[data-testid="notch-window"]')).backgroundColor`,
    );
    assert(
      results.solidNotchBg === 'rgb(6, 6, 8)',
      `Expected opaque solid notch bg rgb(6, 6, 8), got ${results.solidNotchBg}`,
    );
    const notchShot = await cdp.send('Page.captureScreenshot', { format: 'png' });
    await fs.writeFile(path.join(SHOTS_DIR, 'notch-solid-backdrop.png'), Buffer.from(notchShot.data, 'base64'));
    results.shots.push('notch-solid-backdrop.png');

    // 2. Check Fix (2): Header clearance across 1280x800 and 1618x960 in dark & light themes
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Page.navigate', { url: 'about:blank' });
    await sleep(60);
    await cdp.send('Page.navigate', { url: `${appUrl}/#/` });
    await waitFor(cdp, `document.querySelector('[data-testid="quick-switcher-chip"]') !== null`, 10000, 'header chip');

    const measureHeader = () =>
      evalJs(
        cdp,
        `(() => {
          const vw = window.innerWidth;
          const centerX = vw / 2;
          const idleZone = { left: centerX - 60, top: 0, right: centerX + 60, bottom: 32 };
          const workZone = { left: centerX - 180, top: 0, right: centerX + 180, bottom: 48 };
          const overlap = (a, b) => {
            const w = Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left));
            const h = Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
            return Number((w * h).toFixed(2));
          };
          const chip = document.querySelector('[data-testid="quick-switcher-chip"]');
          const cr = chip.getBoundingClientRect();
          const chipRect = { left: cr.left, top: cr.top, right: cr.right, bottom: cr.bottom, width: cr.width, height: cr.height };
          const chipCenterX = (cr.left + cr.right) / 2;
          return {
            viewportWidth: vw,
            chipText: (chip.textContent || '').trim(),
            chipTitle: chip.getAttribute('title'),
            chipAriaLabel: chip.getAttribute('aria-label'),
            isCompactClass: chip.classList.contains('is-compact'),
            chipRect,
            chipCenterOffsetPx: Number(Math.abs(chipCenterX - centerX).toFixed(2)),
            overlapIdleZonePx2: overlap(chipRect, idleZone),
            overlapWorkingZonePx2: overlap(chipRect, workZone),
          };
        })()`,
      );

    for (const vp of [
      { name: '1280x800', width: 1280, height: 800 },
      { name: '1618x960', width: 1618, height: 960 },
    ]) {
      for (const theme of ['dark', 'light']) {
        await cdp.send('Emulation.setDeviceMetricsOverride', {
          width: vp.width,
          height: vp.height,
          deviceScaleFactor: 1,
          mobile: false,
        });
        await evalJs(
          cdp,
          `localStorage.setItem('maos-theme', '${theme}'); document.documentElement.setAttribute('data-theme', '${theme}');`,
        );

        // compactSearch = false (default centered)
        await evalJs(
          cdp,
          `window.dispatchEvent(new CustomEvent('maos:test-notch-clearance', { detail: { compactSearch: false } }))`,
        );
        await waitFor(
          cdp,
          `!document.querySelector('[data-testid="quick-switcher-chip"]').classList.contains('is-compact')`,
        );
        await sleep(120);
        const defMetrics = await measureHeader();
        assert(!defMetrics.isCompactClass, 'Expected non-compact when compactSearch=false');
        assert(
          defMetrics.chipText.includes('Ctrl+K') && defMetrics.chipText.includes('Switch or Search'),
          `Expected full Ctrl+K label, got ${JSON.stringify(defMetrics.chipText)}`,
        );
        assert(
          defMetrics.chipCenterOffsetPx < 30,
          `Expected centered search chip (<30px off center), got ${defMetrics.chipCenterOffsetPx}px`,
        );
        if (theme === 'dark' && vp.name === '1280x800') {
          const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
          const fname = `header-default.${theme}.${vp.name}.png`;
          await fs.writeFile(path.join(SHOTS_DIR, fname), Buffer.from(shot.data, 'base64'));
          results.shots.push(fname);
        }

        // compactSearch = true (cleared right of centered notch)
        await evalJs(
          cdp,
          `window.dispatchEvent(new CustomEvent('maos:test-notch-clearance', { detail: { compactSearch: true } }))`,
        );
        await waitFor(
          cdp,
          `document.querySelector('[data-testid="quick-switcher-chip"]').classList.contains('is-compact')`,
        );
        await sleep(120);
        const clrMetrics = await measureHeader();
        assert(clrMetrics.isCompactClass, 'Expected .is-compact when compactSearch=true');
        assert(clrMetrics.chipTitle === 'Search  Ctrl+K', `Unexpected title: ${clrMetrics.chipTitle}`);
        assert(clrMetrics.chipAriaLabel === 'Search  Ctrl+K', `Unexpected aria-label: ${clrMetrics.chipAriaLabel}`);
        assert(
          clrMetrics.overlapIdleZonePx2 === 0 && clrMetrics.overlapWorkingZonePx2 === 0,
          `Compact chip overlaps centered Notch zone: ${JSON.stringify(clrMetrics)}`,
        );
        const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
        const fname = `header-cleared.${theme}.${vp.name}.png`;
        await fs.writeFile(path.join(SHOTS_DIR, fname), Buffer.from(shot.data, 'base64'));
        results.shots.push(fname);

        results.viewports.push({
          viewport: vp.name,
          theme,
          default: defMetrics,
          cleared: clrMetrics,
        });
      }
    }

    // Verify clicking compact search chip opens command palette
    await evalJs(cdp, `document.querySelector('[data-testid="quick-switcher-chip"]').click()`);
    await waitFor(cdp, `document.querySelector('[data-testid="command-overlay"]') !== null`, 3000, 'command overlay opened');
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor(cdp, `document.querySelector('[data-testid="command-overlay"]') === null`, 3000, 'command overlay closed');

    // Verify Tauri bridge invoke + listen path deterministically
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
      source: `
        const listeners = {};
        window.__TAURI_INTERNALS__ = {};
        window.__TAURI__ = {
          core: {
            invoke: async (cmd) => (cmd === 'notch_header_clearance' ? true : null),
          },
          event: {
            listen: async (evt, cb) => {
              listeners[evt] = listeners[evt] || [];
              listeners[evt].push(cb);
              return () => {};
            },
          },
          window: {
            getCurrentWindow: () => ({
              minimize: async () => {},
              toggleMaximize: async () => {},
              close: async () => {},
              isMaximized: async () => false,
            }),
          },
        };
        window.__emitMockTauriClearance = (compactSearch) => {
          for (const fn of listeners['notch-header-clearance'] || []) {
            fn({ payload: { compactSearch } });
          }
        };
      `,
    });
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
    await cdp.send('Page.navigate', { url: 'about:blank' });
    await sleep(60);
    await cdp.send('Page.navigate', { url: `${appUrl}/#/` });
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="quick-switcher-chip"]')?.classList.contains('is-compact') === true`,
      8000,
      'tauri invoke notch_header_clearance applied',
    );
    const tauri1280 = await measureHeader();
    assert(
      tauri1280.overlapWorkingZonePx2 === 0,
      `Tauri header w/ WindowControls at 1280 overlaps notch zone: ${JSON.stringify(tauri1280)}`,
    );
    await evalJs(cdp, `window.__emitMockTauriClearance(false)`);
    await waitFor(
      cdp,
      `document.querySelector('[data-testid="quick-switcher-chip"]')?.classList.contains('is-compact') === false`,
      3000,
      'tauri event notch-header-clearance(false) applied',
    );
    results.tauriBridgeVerified = { initialCompactZeroOverlap: tauri1280, eventToggledBack: true };

    assert(results.consoleErrors.length === 0, `Console errors observed: ${results.consoleErrors.join('; ')}`);
    console.log(JSON.stringify(results, null, 2));
    cdp.close();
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
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
