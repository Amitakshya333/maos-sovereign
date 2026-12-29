#!/usr/bin/env node
/**
 * Check Desk GUI rule-4 hard-coded values outside tokens.css and report
 * WCAG AA contrast ratios for key foreground/background token pairs across
 * dark, light, and high-contrast themes.
 *
 * Pure Node ESM, zero external dependencies.
 *
 * Usage:
 *   node scripts/check-gui-rules.mjs [--strict] [--tokens <path>] [paths...]
 */

import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..');
const DEFAULT_SRC_DIR = path.join(REPO_ROOT, 'web-gui', 'src');
const DEFAULT_TOKENS = path.join(DEFAULT_SRC_DIR, 'styles', 'tokens.css');

const SCAN_EXTS = new Set(['.css', '.ts', '.tsx', '.js', '.jsx']);

function parseArgs(argv) {
  let strict = false;
  let tokensPath = DEFAULT_TOKENS;
  const targets = [];

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--strict') {
      strict = true;
    } else if (arg === '--tokens' && argv[i + 1]) {
      tokensPath = path.resolve(argv[i + 1]);
      i += 1;
    } else if (arg.startsWith('--tokens=')) {
      tokensPath = path.resolve(arg.slice('--tokens='.length));
    } else if (arg === '--help' || arg === '-h') {
      console.log('Usage: node scripts/check-gui-rules.mjs [--strict] [--tokens <path>] [paths...]');
      process.exit(0);
    } else {
      targets.push(path.resolve(arg));
    }
  }

  return { strict, tokensPath, targets };
}

function collectFiles(target, excludedPath, out) {
  if (!fs.existsSync(target)) {
    return;
  }
  const stat = fs.statSync(target);
  if (stat.isFile()) {
    const full = path.resolve(target);
    if (full !== excludedPath && SCAN_EXTS.has(path.extname(full))) {
      out.push(full);
    }
    return;
  }
  if (!stat.isDirectory()) {
    return;
  }
  for (const entry of fs.readdirSync(target, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'dist' || entry.name.startsWith('.')) {
      continue;
    }
    const child = path.join(target, entry.name);
    if (entry.isDirectory()) {
      collectFiles(child, excludedPath, out);
    } else if (entry.isFile()) {
      if (entry.name.endsWith('.test.mjs') || entry.name.endsWith('.test.ts') || entry.name.endsWith('.test.tsx')) {
        continue;
      }
      const full = path.resolve(child);
      if (full !== excludedPath && SCAN_EXTS.has(path.extname(full))) {
        out.push(full);
      }
    }
  }
}

function stripComments(src, ext) {
  if (ext === '.css') {
    return src.replace(/\/\*[\s\S]*?\*\//g, '');
  }
  // Remove block comments and full/inline // comments without touching URL schemes (http://).
  return src
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/(^|[^:\\])\/\/[^\n]*/g, '$1');
}

function isAllowedZeroOrToken(value) {
  const v = value.trim().toLowerCase();
  if (!v) return true;
  if (v === '0' || v === '0px' || v === '0rem' || v === '0em' || v === 'none' || v === 'inherit' || v === 'initial' || v === 'unset' || v === 'auto' || v === 'normal' || v === 'transparent' || v === 'currentcolor') {
    return true;
  }
  if (v.startsWith('var(') && !/\d+(?:\.\d+)?(?:px|rem|em|pt|%)/.test(v.replace(/var\([^)]*\)/g, ''))) {
    return true;
  }
  return false;
}

function countRule4Violations(filePath) {
  const ext = path.extname(filePath);
  const raw = fs.readFileSync(filePath, 'utf8');
  const text = stripComments(raw, ext);

  let hex = 0;
  let rgb = 0;
  let fontSize = 0;
  let borderRadius = 0;
  let boxShadow = 0;

  // Hex colours inside property values or JS strings/templates.
  const hexRe = /(?<=[:,\s("'`;])#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})\b/g;
  const hexMatches = text.match(hexRe);
  if (hexMatches) hex = hexMatches.length;

  // rgb() / rgba()
  const rgbRe = /\brgba?\s*\(/gi;
  const rgbMatches = text.match(rgbRe);
  if (rgbMatches) rgb = rgbMatches.length;

  if (ext === '.css') {
    for (const m of text.matchAll(/\bfont-size\s*:\s*([^;{}]+)/gi)) {
      const val = m[1].replace(/!important/gi, '').trim();
      if (!isAllowedZeroOrToken(val) && /\d/.test(val)) fontSize += 1;
    }
    for (const m of text.matchAll(/\bborder(?:-(?:top|bottom)-(?:left|right))?-radius\s*:\s*([^;{}]+)/gi)) {
      const val = m[1].replace(/!important/gi, '').trim();
      if (!isAllowedZeroOrToken(val) && /[1-9]\d*(?:\.\d+)?(?:px|rem|em|pt|%)|0?\.\d+(?:px|rem|em|pt|%)/i.test(val)) {
        borderRadius += 1;
      }
    }
    for (const m of text.matchAll(/\bbox-shadow\s*:\s*([^;{}]+)/gi)) {
      const val = m[1].replace(/!important/gi, '').trim();
      if (!isAllowedZeroOrToken(val)) boxShadow += 1;
    }
  } else {
    for (const m of text.matchAll(/\bfontSize\s*:\s*(?:'([^']+)'|"([^"]+)"|([0-9.]+))/g)) {
      const val = (m[1] ?? m[2] ?? m[3] ?? '').trim();
      if (!isAllowedZeroOrToken(val) && /\d/.test(val)) fontSize += 1;
    }
    for (const m of text.matchAll(/\bborder(?:TopLeft|TopRight|BottomLeft|BottomRight)?Radius\s*:\s*(?:'([^']+)'|"([^"]+)"|([0-9.]+))/g)) {
      const val = (m[1] ?? m[2] ?? m[3] ?? '').trim();
      if (!isAllowedZeroOrToken(val) && /[1-9]|\.[1-9]/.test(val)) borderRadius += 1;
    }
    for (const m of text.matchAll(/\bboxShadow\s*:\s*(?:'([^']+)'|"([^"]+)")/g)) {
      const val = (m[1] ?? m[2] ?? '').trim();
      if (!isAllowedZeroOrToken(val)) boxShadow += 1;
    }
  }

  return { hex, rgb, fontSize, borderRadius, boxShadow };
}

function parseTokenBlocks(css) {
  const clean = css.replace(/\/\*[\s\S]*?\*\//g, '');
  const themes = { dark: {}, light: {}, 'high-contrast': {} };

  const blockRe = /(:root|\[data-theme=['"](light|high-contrast)['"]\])\s*\{([\s\S]*?)\}/g;
  for (const m of clean.matchAll(blockRe)) {
    const target = m[2] ?? 'dark';
    const body = m[3];
    for (const d of body.matchAll(/(--[a-zA-Z0-9_-]+)\s*:\s*([^;]+);/g)) {
      themes[target][d[1]] = d[2].trim();
    }
  }
  return themes;
}

function resolveToken(themes, theme, name, depth = 0) {
  if (depth > 8) return null;
  const raw = themes[theme]?.[name] ?? themes.dark?.[name];
  if (!raw) return null;
  const varMatch = /^var\(\s*(--[a-zA-Z0-9_-]+)(?:\s*,\s*([^)]+))?\s*\)$/.exec(raw.trim());
  if (varMatch) {
    return resolveToken(themes, theme, varMatch[1], depth + 1) ?? varMatch[2]?.trim() ?? null;
  }
  return raw.trim();
}

function parseColor(str) {
  if (!str) return null;
  const s = str.trim().toLowerCase();
  if (s === 'transparent') return [0, 0, 0, 0];
  if (s === 'white') return [255, 255, 255, 1];
  if (s === 'black') return [0, 0, 0, 1];

  const hex = /^#([0-9a-f]+)$/i.exec(s);
  if (hex) {
    const h = hex[1];
    if (h.length === 3) {
      return [parseInt(h[0] + h[0], 16), parseInt(h[1] + h[1], 16), parseInt(h[2] + h[2], 16), 1];
    }
    if (h.length === 4) {
      return [parseInt(h[0] + h[0], 16), parseInt(h[1] + h[1], 16), parseInt(h[2] + h[2], 16), parseInt(h[3] + h[3], 16) / 255];
    }
    if (h.length === 6) {
      return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16), 1];
    }
    if (h.length === 8) {
      return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16), parseInt(h.slice(6, 8), 16) / 255];
    }
  }

  const rgb = /^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)$/i.exec(s);
  if (rgb) {
    return [Number(rgb[1]), Number(rgb[2]), Number(rgb[3]), rgb[4] !== undefined ? Number(rgb[4]) : 1];
  }
  return null;
}

function composite(fg, bg) {
  const a = fg[3];
  return [
    fg[0] * a + bg[0] * (1 - a),
    fg[1] * a + bg[1] * (1 - a),
    fg[2] * a + bg[2] * (1 - a),
    1,
  ];
}

function luminance([r, g, b]) {
  const ch = (v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b);
}

function contrastRatio(c1, c2) {
  const l1 = luminance(c1);
  const l2 = luminance(c2);
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function checkContrast(tokensPath) {
  if (!fs.existsSync(tokensPath)) {
    console.log(`\nContrast check skipped: ${tokensPath} not found.`);
    return { failed: 0, checked: 0 };
  }
  const css = fs.readFileSync(tokensPath, 'utf8');
  const themes = parseTokenBlocks(css);
  const pairs = [
    ['--text', '--canvas'],
    ['--text', '--surface'],
    ['--text', '--frame'],
    ['--text-2', '--canvas'],
    ['--text-2', '--surface'],
    ['--text-muted', '--canvas'],
    ['--text-muted', '--surface'],
    ['--text-muted', '--frame'],
    ['--accent-text', '--canvas'],
    ['--accent-text', '--surface'],
    ['--accent-ink', 'ACCENT_FILL_OR_ACCENT'],
    ['--pill-green-ink', '--pill-green-bg'],
    ['--pill-amber-ink', '--pill-amber-bg'],
    ['--pill-red-ink', '--pill-red-bg'],
    ['--success', '--canvas'],
    ['--warning', '--canvas'],
    ['--danger', '--canvas'],
    ['--info', '--canvas'],
  ];

  let failed = 0;
  let checked = 0;

  console.log('\nWCAG AA contrast check (min 4.5:1 for normal text):');
  for (const theme of ['dark', 'light', 'high-contrast']) {
    const canvas = parseColor(resolveToken(themes, theme, '--canvas')) ?? [0, 0, 0, 1];
    const surface = parseColor(resolveToken(themes, theme, '--surface')) ?? canvas;
    const hasAccentFill = Boolean(resolveToken(themes, theme, '--accent-fill'));
    console.log(`\n  [${theme}]`);
    for (const [fgTok, rawBgTok] of pairs) {
      const bgTok = rawBgTok === 'ACCENT_FILL_OR_ACCENT'
        ? (hasAccentFill ? '--accent-fill' : '--accent')
        : rawBgTok;
      const fgRaw = parseColor(resolveToken(themes, theme, fgTok));
      const bgRaw = parseColor(resolveToken(themes, theme, bgTok));
      if (!fgRaw || !bgRaw) continue;
      const base = bgTok.startsWith('--pill-') ? surface : canvas;
      const bg = bgRaw[3] < 1 ? composite(bgRaw, base) : bgRaw;
      const fg = fgRaw[3] < 1 ? composite(fgRaw, bg) : fgRaw;
      const ratio = contrastRatio(fg, bg);
      checked += 1;
      const ok = ratio >= 4.5;
      if (!ok) failed += 1;
      const tag = ok ? 'PASS' : 'FAIL';
      console.log(`    ${tag} ${ratio.toFixed(2).padStart(5)}:1  ${fgTok} on ${bgTok}`);
    }
  }
  return { failed, checked };
}

function main() {
  const { strict, tokensPath, targets } = parseArgs(process.argv.slice(2));
  const scanRoots = targets.length > 0 ? targets : [DEFAULT_SRC_DIR];
  const excluded = path.resolve(tokensPath);

  const files = [];
  for (const root of scanRoots) {
    collectFiles(root, excluded, files);
  }
  files.sort();

  const totals = { hex: 0, rgb: 0, fontSize: 0, borderRadius: 0, boxShadow: 0 };
  const rows = [];
  for (const file of files) {
    const counts = countRule4Violations(file);
    const sum = counts.hex + counts.rgb + counts.fontSize + counts.borderRadius + counts.boxShadow;
    if (sum > 0) {
      rows.push({
        file: path.relative(REPO_ROOT, file).replace(/\\/g, '/'),
        ...counts,
        sum,
      });
      totals.hex += counts.hex;
      totals.rgb += counts.rgb;
      totals.fontSize += counts.fontSize;
      totals.borderRadius += counts.borderRadius;
      totals.boxShadow += counts.boxShadow;
    }
  }

  rows.sort((a, b) => b.sum - a.sum);
  const grandTotal = totals.hex + totals.rgb + totals.fontSize + totals.borderRadius + totals.boxShadow;

  console.log(`Rule-4 scan (${files.length} files scanned, excluding ${path.relative(REPO_ROOT, excluded).replace(/\\/g, '/')}):`);
  if (rows.length === 0) {
    console.log('  0 violations.');
  } else {
    console.log('  total   hex   rgb  font   rad  shad  file');
    for (const r of rows) {
      console.log(
        `  ${String(r.sum).padStart(5)} ${String(r.hex).padStart(5)} ${String(r.rgb).padStart(5)} ${String(r.fontSize).padStart(5)} ${String(r.borderRadius).padStart(5)} ${String(r.boxShadow).padStart(5)}  ${r.file}`,
      );
    }
    console.log('  ----- ----- ----- ----- ----- -----');
    console.log(
      `  ${String(grandTotal).padStart(5)} ${String(totals.hex).padStart(5)} ${String(totals.rgb).padStart(5)} ${String(totals.fontSize).padStart(5)} ${String(totals.borderRadius).padStart(5)} ${String(totals.boxShadow).padStart(5)}  TOTAL (${rows.length} files with hits)`,
    );
  }

  const contrast = checkContrast(tokensPath);
  console.log(`\nSummary: ${grandTotal} rule-4 hits across ${rows.length} files; ${contrast.failed}/${contrast.checked} contrast failures.`);

  if (strict && (grandTotal > 0 || contrast.failed > 0)) {
    process.exit(1);
  }
}

main();
