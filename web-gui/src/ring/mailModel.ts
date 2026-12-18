// Pure logic helpers for Multi-User Mail, Contacts CRUD, Demo Mailbox Switching,
// and NetStatus::LanScoped UI formatting. Zero React/DOM dependencies.

import type { NetStatus, SocketObservation } from '../types';
import type { RingContact, RingMailConfig } from './ringTypes';

export const DEMO_IDENTITIES_KEY = 'maos.demo_identities';
export const TOKEN_STORAGE_KEY = 'maos_sovereign_token';

export type SovereigntyTone = 'green' | 'amber' | 'red' | 'muted';

export interface SovereigntyDisplay {
  badgeTone: SovereigntyTone;
  badgeText: string;
  badgeMidText: string | null;
  hasViolation: boolean;
  netTone: SovereigntyTone;
  netLabel: string;
  monitorTag: string;
  monitorExplanation: string;
  sockets: SocketObservation[];
}

export function formatSovereigntyStatus(input: {
  netStatus?: NetStatus | null;
  apiOnline: boolean | null;
  auditOk?: boolean | null;
  hasToken: boolean;
  authNeeded: boolean;
}): SovereigntyDisplay {
  const ns = input.netStatus ?? null;
  const kind = ns?.status ?? null;
  const lanSockets = ns?.status === 'lan_scoped' ? ns.detail : [];
  const violationSockets = ns?.status === 'violation' ? ns.detail : [];

  const hasViolation =
    kind === 'violation' || input.auditOk === false || input.apiOnline === false;
  const hasLan = !hasViolation && kind === 'lan_scoped';
  const hasWarn =
    !hasViolation &&
    (hasLan ||
      input.apiOnline == null ||
      kind === 'monitor_error' ||
      !input.hasToken ||
      input.authNeeded);

  const badgeTone: SovereigntyTone = hasViolation
    ? 'red'
    : hasWarn
      ? 'amber'
      : 'green';

  let badgeText = `on-device · 0 external · ${input.auditOk === false ? 'audit alert' : 'audited'}`;
  let badgeMidText: string | null = ' · 0 external';
  if (hasViolation) {
    badgeText = 'on-device · attention needed';
    badgeMidText = null;
  } else if (hasLan) {
    badgeText = `on-device · LAN (${lanSockets.length})`;
    badgeMidText = ` · LAN (${lanSockets.length})`;
  }

  let netTone: SovereigntyTone = 'muted';
  let netLabel = 'Egress checking';
  let monitorTag = 'CHECKING';
  let monitorExplanation = 'Waiting for socket inspection.';
  let sockets: SocketObservation[] = [];

  if (kind === 'clean') {
    netTone = 'green';
    netLabel = '0 external connections';
    monitorTag = 'AIR-GAP CLEAN';
    monitorExplanation = 'Zero non-loopback sockets observed in daemon process tree.';
  } else if (kind === 'lan_scoped') {
    netTone = 'amber';
    netLabel = `Approved LAN mail (${lanSockets.length})`;
    monitorTag = 'APPROVED LAN';
    monitorExplanation = 'Approved offline LAN mail connections only; internet blocked.';
    sockets = lanSockets;
  } else if (kind === 'violation') {
    netTone = 'red';
    netLabel = 'External egress detected';
    monitorTag = 'VIOLATION DETECTED';
    monitorExplanation = 'Non-loopback external socket observed outside approved LAN policy.';
    sockets = violationSockets;
  } else if (kind === 'monitor_error') {
    netTone = 'amber';
    netLabel = 'Egress monitor error';
    monitorTag = 'MONITOR ERROR';
    monitorExplanation =
      ns && ns.status === 'monitor_error'
        ? ns.detail
        : 'Process socket inspection failed on this host.';
  }

  return {
    badgeTone,
    badgeText,
    badgeMidText,
    hasViolation,
    netTone,
    netLabel,
    monitorTag,
    monitorExplanation,
    sockets,
  };
}

export function stripEvidenceMarkers(raw: string): string {
  if (!raw) return '';
  const withoutBlocks = raw
    .replace(/\r\n?/g, '\n')
    .replace(/^---\s*EVIDENCE DATA[^\n]*---\s*$/gim, '')
    .replace(/^---\s*END EVIDENCE DATA\s*---\s*$/gim, '')
    .replace(/\[\/?\s*EVIDENCE(?:\s+DATA)?\s*\]/gi, '');
  return withoutBlocks
    .split('\n')
    .map((line) => line.replace(/[ \t]+$/g, ''))
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

export interface ContactDraft {
  name: string;
  email: string;
  role?: string;
  aliases?: string;
}

export interface NormalizedContactDraft {
  name: string;
  email: string;
  role: string;
  aliases: string;
}

const SIMPLE_EMAIL_RE = /^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+$/;

export function validateContactInput(
  input: ContactDraft,
): { ok: true; value: NormalizedContactDraft } | { ok: false; error: string } {
  const name = input.name.trim();
  const email = input.email.trim().toLowerCase();
  const role = (input.role ?? '').trim();
  const aliases = (input.aliases ?? '')
    .split(',')
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean)
    .join(', ');

  if (!name) {
    return { ok: false, error: 'Contact name is required.' };
  }
  if (!email || !SIMPLE_EMAIL_RE.test(email) || email.includes('..') || email.startsWith('.') || email.endsWith('.')) {
    return { ok: false, error: 'Enter a valid email address (for example name@maos.local).' };
  }
  return {
    ok: true,
    value: { name, email, role, aliases },
  };
}

export function applyContactPatch(
  contacts: readonly RingContact[],
  updated: RingContact,
): RingContact[] {
  const idx = contacts.findIndex((c) => c.id === updated.id);
  if (idx === -1) return [...contacts, updated];
  const next = [...contacts];
  next[idx] = updated;
  return next;
}

export function removeContactFromList(
  contacts: readonly RingContact[],
  id: number,
): RingContact[] {
  return contacts.filter((c) => c.id !== id);
}

export interface DemoIdentityEntry {
  id: string;
  label: string;
  email?: string;
  token: string;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export function parseDemoIdentities(raw: string | null): DemoIdentityEntry[] {
  if (!raw) return [];
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    const out: DemoIdentityEntry[] = [];
    const seen = new Set<string>();
    for (const item of parsed) {
      if (!item || typeof item !== 'object') continue;
      const obj = item as Record<string, unknown>;
      const label = typeof obj.label === 'string' ? obj.label.trim() : '';
      const token = typeof obj.token === 'string' ? obj.token.trim() : '';
      const email = typeof obj.email === 'string' && obj.email.trim() ? obj.email.trim() : undefined;
      const id =
        typeof obj.id === 'string' && obj.id.trim()
          ? obj.id.trim()
          : `${label.toLowerCase()}|${email ?? ''}`;
      if (!label || !token || seen.has(id)) continue;
      seen.add(id);
      out.push({ id, label, ...(email ? { email } : {}), token });
    }
    return out;
  } catch {
    return [];
  }
}

export function upsertDemoIdentity(
  storage: StorageLike,
  entry: { label: string; email?: string; token: string },
): DemoIdentityEntry[] {
  const label = entry.label.trim();
  const token = entry.token.trim();
  const email = entry.email?.trim() || undefined;
  if (!label || !token) {
    throw new Error('Label and member token are required.');
  }
  const existing = parseDemoIdentities(storage.getItem(DEMO_IDENTITIES_KEY));
  const id = `${label.toLowerCase()}|${email?.toLowerCase() ?? ''}`;
  const filtered = existing.filter((x) => x.id !== id && x.token !== token);
  const next = [...filtered, { id, label, ...(email ? { email } : {}), token }];
  storage.setItem(DEMO_IDENTITIES_KEY, JSON.stringify(next));
  return next;
}

export function removeDemoIdentity(storage: StorageLike, id: string): DemoIdentityEntry[] {
  const existing = parseDemoIdentities(storage.getItem(DEMO_IDENTITIES_KEY));
  const next = existing.filter((x) => x.id !== id);
  if (next.length === 0) {
    storage.removeItem(DEMO_IDENTITIES_KEY);
  } else {
    storage.setItem(DEMO_IDENTITIES_KEY, JSON.stringify(next));
  }
  return next;
}

export function activateDemoIdentity(
  storage: StorageLike,
  id: string,
): DemoIdentityEntry | null {
  const list = parseDemoIdentities(storage.getItem(DEMO_IDENTITIES_KEY));
  const found = list.find((x) => x.id === id) ?? null;
  if (!found) return null;
  storage.setItem(TOKEN_STORAGE_KEY, found.token);
  return found;
}

export type MailInboxDestination =
  | { kind: 'internal'; route: 'mail'; label: string }
  | { kind: 'disabled'; route: null; label: string };

export function resolveMailInboxDestination(
  mail?: Partial<RingMailConfig> | null,
): MailInboxDestination {
  if (mail && mail.enabled === false) {
    return { kind: 'disabled', route: null, label: 'Mail disabled' };
  }
  // Always route in-app to scoped #/mail rather than exposing external :8025 Mailpit catch-all UI.
  return { kind: 'internal', route: 'mail', label: 'View in Mail' };
}
