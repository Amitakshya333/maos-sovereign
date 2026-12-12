#!/usr/bin/env node
/*
 * verify-ui-enterprise.mjs — Stage C-3 UI smoke check (dark + light, zero errors).
 *
 * Standalone Node script with zero npm dependencies. Drives the locally
 * installed Microsoft Edge over CDP (global fetch + global WebSocket, Node 22+).
 * Visits every enterprise view — Coworkers (#/ring), Inbox (#/inbox),
 * Routines (#/routines), Library (#/library), Vault (#/vault), Memory (#/memory),
 * Settings (#/settings), Activity (#/audit) and CodeView (#/code) — in both
 * dark and light themes, saves one PNG per view+theme, and fails unless every
 * page renders its view marker with zero console.error / pageerror entries.
 *
 * Feature branching (read from the live daemon, never assumed):
 * - GET /api/code/config decides the CodeView path. When [code].enabled is
 *   true, #/code must render [data-testid="code-view"] with the composer and
 *   no disabled note. When false (or the endpoint 404s), #/code must show the
 *   disabled note (or redirect away) — still with zero console errors.
 * - GET /api/ring/config decides the Coworkers path. When Ring is off, #/ring
 *   must redirect to chat — still with zero console errors.
 *
 * Design-token crispness (explicit per-theme gates):
 * - NON_TOKEN_HEX_COUNT: hex colours in same-origin stylesheets outside the
 *   :root / [data-theme] token blocks of tokens.css that match no token value,
 *   plus hex literals in inline style attributes. Must be 0 (tokens.css is the
 *   single source of truth for colour).
 * - Computed border radii: every absolute px radius in a 2000-element sample
 *   must be <= 14px, except intentional pills/circles (>= 100px or %). Reports
 *   MAX_CRISP_RADIUS_PX and any violators.
 *
 * Usage:
 *   node scripts/verify-ui-enterprise.mjs [--app-url http://127.0.0.1:7341]
 *     [--token <bearer>] [--out scripts/ui-verify-out] [--settle-ms 2500]
 *
 * Token default: %LOCALAPPDATA%\MAOS-Sovereign\daemon.token (same file the
 * PowerShell harnesses read). Screenshots default to scripts/ui-verify-out/.
 * Nothing is committed; the script only reads the daemon and writes PNGs.
 */

import { spawn } from 'node:child_process';
import { promises as fs, existsSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const VIEWS = [
  { id: 'ring', label: 'Coworkers', markers: ['coworker-workspace', 'cw-empty-greeting'], gate: 'ring' },
  { id: 'inbox', label: 'Inbox', markers: ['inbox-view'] },
  { id: 'routines', label: 'Routines', markers: ['routines-view'] },
  { id: 'library', label: 'Library', markers: ['library-view'] },
  { id: 'vault', label: 'Vault', markers: ['company-vault-view'] },
  { id: 'memory', label: 'Memory', markers: ['memory-view'] },
  { id: 'settings', label: 'Settings', markers: ['settings-view'] },
  { id: 'audit', label: 'Activity', markers: ['audit-view'] },
  { id: 'code', label: 'CodeView', markers: ['code-view'], gate: 'code' },
];
const THEMES = ['dark', 'light'];

const EDGE_CANDIDATES = [
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
];

function arg(name, fallback) {
  const i = process.argv.indexOf(name);
  return i >= 0 && i + 1 < process.argv.length ? process.argv[i + 1] : fallback;
}

async function readDefaultToken() {
  const p = path.join(process.env.LOCALAPPDATA ?? '', 'MAOS-Sovereign', 'daemon.token');
  try {
    return (await fs.readFile(p, 'utf8')).trim().replace(/^\uFEFF/, '');
  } catch {
    return '';
  }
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

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/* Minimal CDP client over one page WebSocket. */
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
    ws.onerror = (e) => reject(new Error(`CDP websocket error: ${e?.message ?? e}`));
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
            /* collector must never throw */
          }
        }
      }
    };
  });
}

async function evaluate(cdp, expression) {
  const r = await cdp.send('Runtime.evaluate', {
    expression,
    returnByValue: true,
  });
  if (r.exceptionDetails) {
    throw new Error(`evaluate failed: ${JSON.stringify(r.exceptionDetails).slice(0, 300)}`);
  }
  return r.result?.value;
}

/* One-shot design-token audit inside the page. Same-origin stylesheets only. */
const TOKEN_AUDIT_EXPR = `(() => {
  const out = { nonTokenHex: [], inlineHex: [], maxCrispRadiusPx: 0, radiusViolators: [], elementsSampled: 0 };
  try {
    const tokenHex = new Set();
    const used = new Map();
    for (const sheet of document.styleSheets) {
      let rules = null;
      try { rules = sheet.cssRules; } catch { continue; }
      if (!rules) continue;
      const href = sheet.href || '(inline)';
      const isTokenSheet = /tokens\\.css(\\?|$)/.test(href);
      const walk = (list) => {
        for (const r of list) {
          if (r.cssRules) { walk(r.cssRules); continue; }
          if (r.selectorText === undefined || !r.style) continue;
          const sel = r.selectorText || '';
          const text = String(r.style.cssText || '').replace(/url\\([^)]*\\)/g, '');
          const hexes = text.match(/#[0-9a-fA-F]{3,8}\\b/g) || [];
          if (!hexes.length) continue;
          if (isTokenSheet && /:root|\\[data-theme/.test(sel)) {
            for (const h of hexes) tokenHex.add(h.toLowerCase());
          } else {
            for (const h of hexes) {
              const k = h.toLowerCase();
              if (!used.has(k)) used.set(k, String(sel).slice(0, 80));
            }
          }
        }
      };
      try { walk(rules); } catch { continue; }
    }
    for (const [hex, sel] of used) {
      if (!tokenHex.has(hex) && out.nonTokenHex.length < 10) out.nonTokenHex.push(sel + ' :: ' + hex);
    }
    out.nonTokenHexCount = [...used.keys()].filter((h) => !tokenHex.has(h)).length;
    const els = document.querySelectorAll('*');
    const n = Math.min(els.length, 2000);
    out.elementsSampled = n;
    let violations = 0;
    for (let i = 0; i < n; i++) {
      const el = els[i];
      let cls = '';
      try { cls = (el.className && el.className.baseVal !== undefined) ? '' : String(el.className || '').split(' ')[0]; } catch { cls = ''; }
      const tag = ((el.tagName || '') + (cls ? '.' + cls : '')).slice(0, 60);
      let styleAttr = '';
      try { styleAttr = el.getAttribute('style') || ''; } catch { styleAttr = ''; }
      if (styleAttr) {
        const m = styleAttr.replace(/url\\([^)]*\\)/g, '').match(/#[0-9a-fA-F]{3,8}\\b/);
        if (m && out.inlineHex.length < 10) out.inlineHex.push(tag + ' :: ' + m[0].toLowerCase());
      }
      let cs = null;
      try { cs = getComputedStyle(el); } catch { continue; }
      for (const p of ['borderTopLeftRadius', 'borderTopRightRadius', 'borderBottomLeftRadius', 'borderBottomRightRadius']) {
        const v = String((cs && cs[p]) || '');
        const mpx = v.match(/^([0-9.]+)px/);
        if (!mpx) continue;
        const px = parseFloat(mpx[1]);
        if (px >= 100) continue;
        if (px > out.maxCrispRadiusPx) out.maxCrispRadiusPx = px;
        if (px > 14) {
          violations++;
          if (out.radiusViolators.length < 10) out.radiusViolators.push(tag + ' :: ' + v);
        }
      }
    }
    out.radiusViolationCount = violations;
  } catch (e) {
    out.auditError = String((e && e.message) || e).slice(0, 200);
  }
  return out;
})()`;

async function main() {
  const scriptDir = path.dirname(fileURLToPath(import.meta.url));
  const appUrl = arg('--app-url', 'http://127.0.0.1:7341').replace(/\/$/, '');
  const token = arg('--token', '') || (await readDefaultToken());
  const outDir = path.resolve(arg('--out', path.join(scriptDir, 'ui-verify-out')));
  const settleMs = Number(arg('--settle-ms', '2500')) || 2500;

  if (!token) {
    console.error('FAIL: no bearer token (pass --token or run the daemon so daemon.token exists).');
    process.exit(2);
  }
  const edgeBin = arg('--edge-bin', '') || EDGE_CANDIDATES.find((p) => existsSync(p));
  if (!edgeBin) {
    console.error('FAIL: Microsoft Edge not found (checked Program Files locations; pass --edge-bin).');
    process.exit(2);
  }

  // Daemon must be up before we spend a browser on it.
  const health = await fetch(`${appUrl}/api/health`).then(
    (r) => ({ ok: r.ok, status: r.status }),
    (e) => ({ ok: false, status: String(e?.message ?? e) }),
  );
  if (!health.ok) {
    console.error(`FAIL: daemon not reachable at ${appUrl} (/api/health -> ${health.status}).`);
    process.exit(2);
  }
  const authHeaders = { Authorization: `Bearer ${token}` };

  // Feature flags decide which assertions apply per view (never assumed).
  let codeEnabled = false;
  let codeContextWindow = 0;
  const codeCfg = await fetch(`${appUrl}/api/code/config`, { headers: authHeaders }).then(
    (r) => ({ status: r.status, body: r.ok ? r.json().catch(() => null) : null }),
    (e) => ({ status: -1, body: null, err: String(e?.message ?? e) }),
  );
  if (codeCfg.status === 401) {
    console.error('FAIL: /api/code/config -> 401: bearer token rejected. Copy <data_dir>/daemon.token and pass --token.');
    process.exit(2);
  }
  if (codeCfg.status === 200) {
    const cfg = await codeCfg.body;
    if (!cfg || typeof cfg !== 'object' || Array.isArray(cfg)) {
      console.error('FAIL: /api/code/config -> 200 with a non-JSON-object body; cannot determine [code].enabled.');
      process.exit(2);
    }
    codeEnabled = cfg.enabled === true;
    if (typeof cfg.context_window === 'number') codeContextWindow = cfg.context_window;
  } else if (codeCfg.status !== 404) {
    console.error(`FAIL: /api/code/config -> ${codeCfg.status ?? codeCfg.err}: cannot determine [code].enabled.`);
    process.exit(2);
  }
  const ringCfg = await fetch(`${appUrl}/api/ring/config`, { headers: authHeaders }).then(
    (r) => ({ status: r.status }),
    () => ({ status: -1 }),
  );
  const ringEnabled = ringCfg.status === 200;
  console.log(`Flags: code.enabled=${codeEnabled} (context_window=${codeContextWindow || 'n/a'}) ring=${ringEnabled}`);

  await fs.mkdir(outDir, { recursive: true });
  const profileDir = await fs.mkdtemp(path.join(os.tmpdir(), 'maos-ui-verify-'));
  const port = await freePort();

  const edge = spawn(
    edgeBin,
    [
      `--remote-debugging-port=${port}`,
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

  const results = [];
  const themeMetrics = {};
  let fatal = '';
  try {
    // Wait for the DevTools endpoint.
    let debugVersion = null;
    for (let i = 0; i < 50; i++) {
      try {
        const r = await fetch(`http://127.0.0.1:${port}/json/version`);
        if (r.ok) {
          debugVersion = await r.json();
          break;
        }
      } catch {
        /* not up yet */
      }
      await sleep(200);
    }
    if (!debugVersion) throw new Error('CDP endpoint never came up.');

    // One page target reused across views.
    const target = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, {
      method: 'PUT',
    }).then((r) => r.json());
    const cdp = await connectCdp(target.webSocketDebuggerUrl);
    const problems = [];
    cdp.onEvent((msg) => {
      if (msg.method === 'Runtime.consoleAPICalled' && msg.params?.type === 'error') {
        const text = (msg.params.args ?? []).map((a) => a?.value ?? a?.description ?? '?').join(' ');
        problems.push(`console.error: ${String(text).slice(0, 300)}`);
      } else if (msg.method === 'Runtime.exceptionThrown') {
        const d = msg.params?.exceptionDetails;
        problems.push(`pageerror: ${String(d?.text ?? d?.exception?.description ?? '?').slice(0, 300)}`);
      } else if (msg.method === 'Log.entryAdded' && msg.params?.entry?.level === 'error') {
        problems.push(`log.error: ${String(msg.params.entry.text ?? '').slice(0, 300)}`);
      }
    });
    await cdp.send('Runtime.enable');
    await cdp.send('Log.enable');
    await cdp.send('Page.enable');

    for (const theme of THEMES) {
      // Preset theme + session token before any page script runs (first paint is
      // already themed and authenticated; no ?token= in the URL needed).
      const { identifier } = await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
        source: `try{localStorage.setItem('maos-theme','${theme}');sessionStorage.setItem('maos_sovereign_token',${JSON.stringify(token)});}catch(e){}`,
      });
      // Hash-only navigations (#/ring -> #/code) reuse the SAME document, so the
      // script above would never run for the second theme. Hop through
      // about:blank first to force a full document load with the new preset.
      await cdp.send('Page.navigate', { url: 'about:blank' });
      await sleep(500);
      let tokenStats = null;
      try {
        for (const view of VIEWS) {
          const before = problems.length;
          await cdp.send('Page.navigate', { url: `${appUrl}/#/${view.id}` });
          // Ready-state + fixed settle so the API probes (ring/code config) land.
          await sleep(settleMs);
          let rendered = null;
          for (let i = 0; i < 20; i++) {
            try {
              rendered = await evaluate(
                cdp,
                `({ready: document.readyState, hash: location.hash, theme: document.documentElement.getAttribute('data-theme'), rootChars: (document.querySelector('#root')?.innerText ?? '').trim().length, marks: Object.fromEntries(${JSON.stringify(view.markers)}.map((t) => [t, !!document.querySelector('[data-testid="' + t + '"]')])), codeDisabled: !!document.querySelector('[data-testid="code-disabled-note"]'), codeComposer: !!document.querySelector('[data-testid="code-composer-input"]')})`,
              );
              const hasExpectedMarker =
                view.markers.some((t) => rendered?.marks?.[t]) || rendered?.codeDisabled;
              if (
                rendered &&
                rendered.ready === 'complete' &&
                rendered.rootChars > 0 &&
                (hasExpectedMarker || i >= 12)
              ) {
                break;
              }
            } catch {
              /* retry */
            }
            await sleep(250);
          }
          const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
          const file = path.join(outDir, `${view.id}.${theme}.png`);
          await fs.writeFile(file, Buffer.from(shot.data, 'base64'));
          const viewProblems = problems.slice(before);
          const matched = view.markers.find((t) => rendered?.marks?.[t]);

          let ok = viewProblems.length === 0 && !!rendered && rendered.ready === 'complete' && (rendered.rootChars ?? 0) > 0;
          let note = matched ? `marker=${matched}` : 'marker=MISSING';
          note += ` data-theme=${rendered?.theme ?? '?'}`;
          // Wrong-theme screenshots are silent corruption: fail loudly if the
          // live document did not pick up this loop's theme.
          if (rendered && rendered.theme !== theme) {
            ok = false;
            viewProblems.push(`theme: expected data-theme="${theme}" but document has "${rendered.theme ?? 'none'}"`);
          }
          if (ok && view.gate === 'code') {
            if (codeEnabled) {
              if (!rendered.marks['code-view'] || !rendered.codeComposer || rendered.codeDisabled) {
                ok = false;
                note += ' (code enabled but code-view/composer missing or disabled note shown)';
              } else {
                note += ' (code enabled path)';
              }
            } else if (!rendered.codeDisabled && rendered.hash === '#/code') {
              ok = false;
              note += ' (code disabled but workspace renders without the disabled note)';
            } else {
              note += rendered.codeDisabled ? ' (code disabled-note path)' : ` (code disabled, redirected to ${rendered.hash || 'unknown'})`;
            }
          }
          if (ok && view.gate === 'ring' && !ringEnabled) {
            if (rendered.hash === '#/ring' && matched) {
              ok = false;
              note += ' (ring disabled but Coworkers still renders)';
            } else {
              note += ` (ring disabled, redirected to ${rendered.hash || 'unknown'})`;
            }
          }
          if (ok && !view.gate && !matched) {
            ok = false;
          }
          if (!ok && viewProblems.length === 0 && (!rendered || rendered.ready !== 'complete' || (rendered.rootChars ?? 0) === 0)) {
            viewProblems.push(`render: empty #root or ready=${rendered?.ready ?? 'unknown'}`);
          }
          results.push({ view: view.label, id: view.id, theme, file, ok, problems: viewProblems, note });
          console.log(
            `${ok ? 'PASS' : 'FAIL'}  ${view.label} [${theme}]  ${path.basename(file)}  ${note}${ok ? '' : `  :: ${viewProblems.join(' | ')}`}`,
          );

          // Design-token audit runs inside the same document on every view.
          try {
            const stats = await evaluate(cdp, TOKEN_AUDIT_EXPR);
            const cur = themeMetrics[theme] ?? { maxNonTokenHex: 0, maxInlineHex: 0, maxCrispRadiusPx: 0, radiusViolations: 0, details: [] };
            cur.maxNonTokenHex = Math.max(cur.maxNonTokenHex, stats.nonTokenHexCount ?? 0);
            cur.maxInlineHex = Math.max(cur.maxInlineHex, (stats.inlineHex ?? []).length);
            cur.maxCrispRadiusPx = Math.max(cur.maxCrispRadiusPx, stats.maxCrispRadiusPx ?? 0);
            cur.radiusViolations = Math.max(cur.radiusViolations, stats.radiusViolationCount ?? 0);
            for (const h of stats.nonTokenHex ?? []) cur.details.push(`${view.id}: ${h}`);
            for (const h of stats.inlineHex ?? []) cur.details.push(`${view.id} inline: ${h}`);
            for (const v of stats.radiusViolators ?? []) cur.details.push(`${view.id} radius: ${v}`);
            if (stats.auditError) cur.details.push(`${view.id} auditError: ${stats.auditError}`);
            themeMetrics[theme] = cur;
          } catch (e) {
            const cur = themeMetrics[theme] ?? { maxNonTokenHex: 0, maxInlineHex: 0, maxCrispRadiusPx: 0, radiusViolations: 0, details: [] };
            cur.details.push(`${view.id} auditError: ${e?.message ?? e}`);
            themeMetrics[theme] = cur;
          }
        }
      } finally {
        await cdp.send('Page.removeScriptToEvaluateOnNewDocument', { identifier }).catch(() => {});
      }
    }
    cdp.close();
  } catch (e) {
    fatal = e?.message ?? String(e);
  }

  // Best-effort Edge teardown (whole process tree).
  try {
    const killer = spawn('taskkill', ['/PID', String(edge.pid), '/T', '/F'], { stdio: 'ignore' });
    await new Promise((r) => {
      killer.on('exit', r);
      setTimeout(r, 5000);
    });
  } catch {
    try {
      edge.kill();
    } catch {
      /* ignore */
    }
  }
  await fs.rm(profileDir, { recursive: true, force: true }).catch(() => {});

  console.log('');
  console.log('=== UI Enterprise Verify ===');
  const pass = results.filter((r) => r.ok).length;
  console.log(`Views x themes: ${pass}/${results.length} PASS`);
  if (fatal) console.log(`Fatal: ${fatal}`);
  for (const [theme, m] of Object.entries(themeMetrics)) {
    const tokenGate = m.maxNonTokenHex === 0 && m.maxInlineHex === 0;
    const radiusGate = m.radiusViolations === 0 && m.maxCrispRadiusPx <= 14;
    console.log(
      `TOKENS [${theme}]: NON_TOKEN_HEX_COUNT=${m.maxNonTokenHex} inlineHex=${m.maxInlineHex} ` +
        `MAX_CRISP_RADIUS_PX=${m.maxCrispRadiusPx} radiusViolations=${m.radiusViolations} ` +
        `-> ${tokenGate && radiusGate ? 'PASS' : 'FAIL'}`,
    );
    if ((!tokenGate || !radiusGate) && m.details.length > 0) {
      for (const d of m.details.slice(0, 10)) console.log(`  detail ${d}`);
    }
  }
  const failures = results.filter((r) => !r.ok);
  for (const f of failures) console.log(`  FAIL ${f.view} [${f.theme}]: ${f.problems.join(' | ')}`);
  const metricFail = Object.entries(themeMetrics).some(
    ([, m]) => m.maxNonTokenHex !== 0 || m.maxInlineHex !== 0 || m.radiusViolations !== 0 || m.maxCrispRadiusPx > 14,
  );
  const totalErrors = results.reduce((n, r) => n + r.problems.length, 0);
  console.log(`console.error/pageerror entries: ${totalErrors} (required: 0)`);
  console.log(`Screenshots: ${outDir}`);

  if (fatal || failures.length > 0 || metricFail) process.exit(1);
  console.log('UI VERIFY PASS');
}
main().catch((e) => {
  console.error(`FAIL: ${e?.message ?? e}`);
  process.exit(2);
});
