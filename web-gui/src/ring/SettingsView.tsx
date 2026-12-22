// DESIGN.md D5 Full Settings view:
// Left nav sections: Organisation | Coworkers | Data | People | This computer.
// Grouped cards: title + description on left, control on right. Zero industry words.
import React, { useEffect, useState } from 'react';
import { fetchAudit, fetchModels, getSessionToken, loadModel, verifyAudit } from '../api/client';
import type { AuditEvent, ConfiguredModelInfo } from '../types';
import { CheckIcon } from '../components/icons';
import { useTheme } from '../components/ThemeContext';
import { useSession } from '../api/sessionStore';
import { useDisplayPrefs, useNotchPrefs } from './displayPrefs';
import { NOTCH_SIZES, hubTargetHeight } from './notchModel';
import {
  addMailPeer,
  confirmDiscoveryDomain,
  deleteMailAccount,
  deleteMailPeer,
  getDiscoveryStatus,
  getRingConfig,
  listMailAccounts,
  listMailPeers,
  listVaultSources,
  runVaultDigest,
  testMailConnection,
  upsertMailAccount,
} from './ringClient';
import { ContactsView } from './ContactsView';
import {
  DEMO_IDENTITIES_KEY,
  activateDemoIdentity,
  parseDemoIdentities,
  removeDemoIdentity,
  upsertDemoIdentity,
} from './mailModel';
import type { DemoIdentityEntry } from './mailModel';
import type {
  DiscoveryStatusResponse,
  MailAccount,
  MailPeer,
  RingConfig,
  VaultSourceRow,
} from './ringTypes';

type DiveStatusData = {
  enabled?: boolean;
  dive_available?: boolean;
  default_mode?: string;
  voice_enabled?: boolean;
  voice_engine?: string;
  voice_hotkey?: string;
  voice_error?: string | null;
  tts_enabled?: boolean;
  tts_voice?: string | null;
  tts_error?: string | null;
};

type SettingsSection =
  | 'org-general'
  | 'org-models'
  | 'org-personality'
  | 'cw-defaults'
  | 'cw-memory'
  | 'cw-routines'
  | 'data-sources'
  | 'data-discovery'
  | 'data-vault'
  | 'data-retention'
  | 'people-members'
  | 'people-mail'
  | 'people-contacts'
  | 'people-clearances'
  | 'people-audit'
  | 'pc-appearance'
  | 'pc-notifications'
  | 'pc-keyboard'
  | 'pc-island'
  | 'pc-developer';

const NAV_GROUPS: Array<{
  title: string;
  items: Array<{ id: SettingsSection; label: string }>;
}> = [
  {
    title: 'Organisation',
    items: [
      { id: 'org-general', label: 'General' },
      { id: 'org-models', label: 'Models' },
      { id: 'org-personality', label: 'Personality' },
    ],
  },
  {
    title: 'Coworkers',
    items: [
      { id: 'cw-defaults', label: 'Defaults' },
      { id: 'cw-memory', label: 'Memory' },
      { id: 'cw-routines', label: 'Routines' },
    ],
  },
  {
    title: 'Data',
    items: [
      { id: 'data-sources', label: 'Sources' },
      { id: 'data-discovery', label: 'Discovery' },
      { id: 'data-vault', label: 'Company vault' },
      { id: 'data-retention', label: 'Retention' },
    ],
  },
  {
    title: 'People',
    items: [
      { id: 'people-members', label: 'Members' },
      { id: 'people-mail', label: 'Mail & Members' },
      { id: 'people-contacts', label: 'Contacts' },
      { id: 'people-clearances', label: 'Groups and clearances' },
      { id: 'people-audit', label: 'Audit log' },
    ],
  },
  {
    title: 'This computer',
    items: [
      { id: 'pc-appearance', label: 'Appearance' },
      { id: 'pc-notifications', label: 'Notifications' },
      { id: 'pc-keyboard', label: 'Keyboard' },
      { id: 'pc-island', label: 'Island' },
      { id: 'pc-developer', label: 'Developer mode' },
    ],
  },
];

export interface SettingsViewProps {
  onOpenOnboarding: () => void;
  onOpenVault: () => void;
  onOpenMemory: () => void;
  onOpenRoutines: () => void;
}

export const SettingsView: React.FC<SettingsViewProps> = ({
  onOpenOnboarding,
  onOpenVault,
  onOpenMemory,
  onOpenRoutines,
}) => {
  const [section, setSection] = useState<SettingsSection>('org-general');
  const { theme, setTheme } = useTheme();
  const [prefs, setPrefs] = useDisplayPrefs();
  const [notch, setNotch] = useNotchPrefs();
  const hubHeight = hubTargetHeight(
    typeof window !== 'undefined' ? window.screen?.availHeight || 864 : 864,
  );
  const hubSizeLabel = `${NOTCH_SIZES.hub.w}×${hubHeight}`;
  const { refreshModels, saveToken, refreshCore } = useSession();

  const [orgName, setOrgName] = useState(() => window.localStorage.getItem('maos:org:name') || 'Local Workspace');
  const [hotkeyDraft, setHotkeyDraft] = useState(() => notch.hotkey);
  const [briefTime, setBriefTime] = useState(() => window.localStorage.getItem('maos:brief:time') || '08:00');
  const [digestTime, setDigestTime] = useState(() => window.localStorage.getItem('maos:vault:digest') || '23:30');
  const [models, setModels] = useState<ConfiguredModelInfo[]>([]);
  const [activeModel, setActiveModel] = useState('');
  const [sources, setSources] = useState<VaultSourceRow[]>([]);
  const [discovery, setDiscovery] = useState<DiscoveryStatusResponse | null>(null);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);
  const [auditVerified, setAuditVerified] = useState<boolean | null>(null);
  const [verifyingAudit, setVerifyingAudit] = useState(false);
  const [statusNote, setStatusNote] = useState<string | null>(null);
  const [modelError, setModelError] = useState<string | null>(null);
  const [confirmingDiscovery, setConfirmingDiscovery] = useState(false);
  const [mailCfg, setMailCfg] = useState<RingConfig | null>(null);
  const [mailAccounts, setMailAccounts] = useState<MailAccount[]>([]);
  const [mailPeers, setMailPeers] = useState<MailPeer[]>([]);
  const [mailBusy, setMailBusy] = useState(false);
  const [accountDrafts, setAccountDrafts] = useState<
    Record<string, { email_address: string; display_name: string; smtp_username: string; enabled: boolean; password: string }>
  >({});
  const [newMember, setNewMember] = useState({ user_id: '', email_address: '', display_name: '', smtp_username: '', password: '' });
  const [confirmDeleteUserId, setConfirmDeleteUserId] = useState<string | null>(null);
  const [confirmDeletePeerId, setConfirmDeletePeerId] = useState<string | null>(null);
  const [newPeer, setNewPeer] = useState({ name: '', host: '', port: '587', tls_mode: 'starttls' });
  const [identities, setIdentities] = useState<DemoIdentityEntry[]>(() =>
    parseDemoIdentities(window.sessionStorage.getItem(DEMO_IDENTITIES_KEY)),
  );
  const [newIdentity, setNewIdentity] = useState({ label: '', email: '', token: '' });

  useEffect(() => {
    void Promise.all([
      fetchModels().then((m) => {
        setModels(m.models);
        const cur = m.models.find((x) => x.resident);
        if (cur) setActiveModel(cur.id);
      }).catch((err: unknown) => setStatusNote(`Models unavailable: ${err instanceof Error ? err.message : 'request failed'}`)),
      listVaultSources().then(setSources).catch((err: unknown) => setStatusNote(`Vault sources unavailable: ${err instanceof Error ? err.message : 'request failed'}`)),
      getDiscoveryStatus().then(setDiscovery).catch((err: unknown) => setStatusNote(`Discovery status unavailable: ${err instanceof Error ? err.message : 'request failed'}`)),
      fetchAudit(0).then(setAuditEvents).catch((err: unknown) => setStatusNote(`Audit ledger unavailable: ${err instanceof Error ? err.message : 'request failed'}`)),
    ]);
  }, []);

  useEffect(() => {
    if (section !== 'people-mail') return;
    let cancelled = false;
    void (async () => {
      try {
        const [cfg, accounts, peers] = await Promise.all([
          getRingConfig().catch(() => null),
          listMailAccounts().catch(() => [] as MailAccount[]),
          listMailPeers().catch(() => [] as MailPeer[]),
        ]);
        if (cancelled) return;
        setMailCfg(cfg);
        setMailAccounts(accounts);
        setMailPeers(peers);
        setAccountDrafts(
          Object.fromEntries(
            accounts.map((a) => [
              a.user_id,
              {
                email_address: a.email_address,
                display_name: a.display_name,
                smtp_username: a.smtp_username,
                enabled: a.enabled,
                password: '',
              },
            ]),
          ),
        );
      } catch (err: unknown) {
        if (!cancelled) setStatusNote(err instanceof Error ? err.message : 'Mail settings could not be loaded.');
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [section]);

  const [diveStatus, setDiveStatus] = useState<DiveStatusData | 'loading' | 'unavailable'>(
    'loading',
  );
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const token = getSessionToken();
        const res = await fetch('/api/dive/status', {
          headers: token ? { Authorization: `Bearer ${token}` } : {},
        });
        if (!res.ok) throw new Error(`status ${res.status}`);
        const data = (await res.json()) as DiveStatusData;
        if (!cancelled) setDiveStatus(data);
      } catch {
        if (!cancelled) setDiveStatus('unavailable');
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const renderSettingRow = (
    title: string,
    description: string,
    control: React.ReactNode,
  ) => (
    <div className="cw-settings-card-row">
      <div className="cw-settings-card-copy">
        <div className="cw-mem-val">{title}</div>
        <div className="cw-mem-quote">{description}</div>
      </div>
      <div className="cw-settings-card-ctrl">{control}</div>
    </div>
  );

  return (
    <div className="cw-split-page cw-settings-page" data-testid="settings-view">
      <aside className="cw-split-nav cw-settings-nav" aria-label="Settings sections">
        {NAV_GROUPS.map((grp) => (
          <div key={grp.title} className="cw-settings-nav-group">
            <div className="cw-section-label">{grp.title.toUpperCase()}</div>
            {grp.items.map((it) => (
              <button
                key={it.id}
                type="button"
                className={`cw-nav-item ${section === it.id ? 'active' : ''}`}
                onClick={() => {
                  setSection(it.id);
                  setStatusNote(null);
                }}
                data-testid={`settings-nav-${it.id}`}
              >
                {it.label}
              </button>
            ))}
          </div>
        ))}
      </aside>

      <div className="cw-page-scroll cw-split-main cw-settings-main">
        <div className="cw-page-inner">
          <header className="cw-mem-head">
            <div>
              <h1 className="cw-inbox-hero-title">Settings</h1>
              <p className="cw-inbox-hero-sub">
                Workspace configuration, local data privacy, and device preferences.
              </p>
            </div>
          </header>

          {statusNote && (
            <div className="cw-inline-confirm" role="status">
              <span>{statusNote}</span>
            </div>
          )}

          {section === 'org-general' && (
            <>
              <div className="cw-settings-cards">
                {renderSettingRow(
                  'Workspace name',
                  'Shown in your top bar and exported briefs.',
                  <input
                    type="text"
                    value={orgName}
                    onChange={(e) => {
                      setOrgName(e.target.value);
                      window.localStorage.setItem('maos:org:name', e.target.value);
                    }}
                    aria-label="Workspace name"
                  />,
                )}
                {renderSettingRow(
                  'Daily brief schedule',
                  'Instant summary assembled from scoped metrics (zero external or model calls).',
                  <input
                    type="time"
                    value={briefTime}
                    onChange={(e) => {
                      setBriefTime(e.target.value);
                      window.localStorage.setItem('maos:brief:time', e.target.value);
                    }}
                    aria-label="Daily brief schedule"
                  />,
                )}
              </div>

              <div className="cw-settings-cards" data-testid="dive-status-card">
                {renderSettingRow(
                  'Dive',
                  'Tell this computer what to do, by voice or typing.',
                  <span>
                    {diveStatus === 'loading'
                      ? 'Checking…'
                      : diveStatus === 'unavailable'
                        ? 'Status unavailable'
                        : !diveStatus.enabled
                          ? 'Off'
                          : diveStatus.dive_available === false
                            ? 'Needs setup'
                            : 'Enabled'}
                  </span>,
                )}
                {renderSettingRow(
                  'Mouse Wispr',
                  'Talk instead of type, right on this device. Hold the hotkey, let go to send.',
                  <span>
                    {diveStatus === 'loading'
                      ? 'Checking…'
                      : diveStatus === 'unavailable'
                        ? 'Status unavailable'
                        : diveStatus.voice_enabled
                          ? `Ready · ${(diveStatus.voice_engine || 'whisper').toLowerCase() === 'whisper' ? 'Whisper' : diveStatus.voice_engine}${diveStatus.voice_hotkey ? ` (${diveStatus.voice_hotkey})` : ''}`
                          : `Not set up${diveStatus.voice_error ? ` — ${diveStatus.voice_error}` : ''}`}
                  </span>,
                )}
                {renderSettingRow(
                  'Talk-back voice',
                  'Speaks a short outcome summary after voice runs, right on this device.',
                  <span>
                    {diveStatus === 'loading'
                      ? 'Checking…'
                      : diveStatus === 'unavailable'
                        ? 'Status unavailable'
                        : diveStatus.tts_enabled
                          ? `Ready · Paradee${diveStatus.tts_voice ? ` (${diveStatus.tts_voice})` : ''}`
                          : diveStatus.tts_error
                            ? `Not set up — ${diveStatus.tts_error}`
                            : 'Off'}
                  </span>,
                )}
                {renderSettingRow(
                  'Mode',
                  'What a run does first when it starts.',
                  <span>
                    {diveStatus === 'loading'
                      ? 'Checking…'
                      : diveStatus === 'unavailable'
                        ? 'Status unavailable'
                        : diveStatus.default_mode === 'background'
                          ? 'Background'
                          : diveStatus.default_mode === 'drive'
                            ? 'Drive'
                            : 'Dry run'}
                  </span>,
                )}
              </div>
            </>
          )}

          {section === 'org-models' && (
            <div className="cw-settings-cards">
              {modelError && (
                <div className="inline-card approval" role="alert">
                  <div className="hit-head">
                    <span className="hit-title">{modelError}</span>
                  </div>
                </div>
              )}
              {renderSettingRow(
                'Active local model',
                'Used on-device for coworker replies and document summaries.',
                <select
                  value={activeModel}
                  aria-label="Active local model"
                  onChange={(e) => {
                    const id = e.target.value;
                    const prevModel = activeModel;
                    setActiveModel(id);
                    setModelError(null);
                    if (id) {
                      void loadModel(id)
                        .then(() => {
                          void refreshModels().catch(() => undefined);
                          setStatusNote(`Loaded ${id} cleanly.`);
                        })
                        .catch((err: unknown) => {
                          setActiveModel(prevModel);
                          setModelError(err instanceof Error ? err.message : `Could not load ${id}.`);
                        });
                    }
                  }}
                >
                  <option value="">Auto (role routed)</option>
                  {models.map((m) => (
                    <option key={m.id} value={m.id} disabled={m.available === false}>
                      {m.id}
                    </option>
                  ))}
                </select>,
              )}
            </div>
          )}

          {section === 'org-personality' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Workspace tone',
                'Default style shared across new coworkers.',
                <select aria-label="Workspace tone" defaultValue="concise">
                  <option value="concise">Calm & direct (recommended)</option>
                  <option value="detailed">Detailed with full citations</option>
                </select>,
              )}
            </div>
          )}

          {section === 'cw-defaults' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Memory capture',
                'Automatically remember preferences from finished chats with inline Undo.',
                <span className="cw-inbox-badge">Enabled</span>,
              )}
            </div>
          )}

          {section === 'cw-memory' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Coworker memory & About me',
                'Review, edit, switch Always/Relevant modes, or undo past memory updates.',
                <button type="button" className="cw-btn cw-btn-primary" onClick={onOpenMemory}>
                  Open Memory
                </button>,
              )}
            </div>
          )}

          {section === 'cw-routines' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Scheduled routines',
                'Manage quiet hours, missed-slot behavior, and weekly schedule.',
                <button type="button" className="cw-btn cw-btn-primary" onClick={onOpenRoutines}>
                  Open Routines
                </button>,
              )}
            </div>
          )}

          {section === 'data-sources' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Connected folders',
                `${sources.length} folder${sources.length === 1 ? '' : 's'} connected to your local ingest pipeline.`,
                <button type="button" className="cw-btn cw-btn-primary" onClick={onOpenOnboarding}>
                  Manage sources
                </button>,
              )}
            </div>
          )}

          {section === 'data-discovery' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Domain model',
                discovery?.confirmed
                  ? `Confirmed: ${discovery.domain?.org_kind_guess ?? 'Custom workspace'}`
                  : 'Not yet confirmed. Connect sources and confirm your workspace model.',
                <div className="cw-mem-row-actions">
                  <button type="button" className="cw-btn" onClick={onOpenOnboarding}>
                    Open wizard
                  </button>
                  {discovery?.domain && !discovery.confirmed && (
                    <button
                      disabled={confirmingDiscovery}
                      type="button"
                      className="cw-btn cw-btn-primary"
                      onClick={() =>
                        void (async () => { setConfirmingDiscovery(true); try { await confirmDiscoveryDomain(discovery.domain!);
                          setStatusNote('Domain model confirmed.'); } catch (err: unknown) { setStatusNote(err instanceof Error ? err.message : 'Could not confirm domain model.'); } finally { setConfirmingDiscovery(false); } })()
                      }
                    >
                      Confirm now
                    </button>
                  )}
                </div>,
              )}
            </div>
          )}

          {section === 'data-vault' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Company vault viewer',
                'Browse scope-filtered nightly digests, backlinks, daily notes, and graph.',
                <button type="button" className="cw-btn cw-btn-primary" onClick={onOpenVault}>
                  Open Company vault
                </button>,
              )}
              {renderSettingRow(
                'Run nightly digest now',
                'Recompute facts and refresh daily Markdown notes on-device.',
                <div className="cw-mem-row-actions">
                  <input
                    type="time"
                    value={digestTime}
                    onChange={(e) => {
                      setDigestTime(e.target.value);
                      window.localStorage.setItem('maos:vault:digest', e.target.value);
                    }}
                    aria-label="Digest schedule"
                  />
                  <button
                    type="button"
                    className="cw-btn"
                    onClick={() =>
                      void runVaultDigest(undefined, new Date().toISOString().slice(0, 10))
                        .then((r) =>
                          setStatusNote(`Built ${r.digests_written} digest note cleanly.`),
                        )
                        .catch((err: unknown) =>
                          setStatusNote(err instanceof Error ? err.message : 'Digest failed.'),
                        )
                    }
                  >
                    Build digest
                  </button>
                </div>,
              )}
              {renderSettingRow(
                'Vault archive export',
                'Confined scope export to Markdown archives is unavailable on this daemon (export archive coming soon).',
                <button
                  type="button"
                  className="cw-btn"
                  disabled
                  aria-disabled="true"
                  title="Export archive coming soon"
                  data-testid="settings-vault-export-disabled"
                >
                  Unavailable
                </button>,
              )}
            </div>
          )}

          {section === 'data-retention' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Default source retention',
                'Each connector enforces its own retention window with audited deletion.',
                <span className="cw-inbox-badge">90–180 days</span>,
              )}
            </div>
          )}

          {section === 'people-members' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Workspace members',
                'Single-user workstation token maps to local admin.',
                <span className="cw-inbox-badge">Workstation Admin</span>,
              )}
            </div>
          )}

          {section === 'people-mail' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Your mailbox',
                mailCfg?.current_mail_address
                  ? `Signed in as ${mailCfg.current_user_id ?? 'this user'} — ${mailCfg.current_mail_address}.`
                  : 'No mailbox address is assigned to the signed-in user yet.',
                <span className="cw-inbox-badge">{mailCfg?.mail?.reader ?? 'local'}</span>,
              )}
              {renderSettingRow(
                'Mail reader & relay',
                `Reader: ${mailCfg?.mail?.reader ?? 'local'} · Relay: ${mailCfg?.mail?.relay_enabled ? 'on' : 'off'}`,
                <button
                  type="button"
                  className="cw-btn"
                  disabled={mailBusy}
                  onClick={() =>
                    void (async () => {
                      setMailBusy(true);
                      try {
                        const r = await testMailConnection({});
                        setStatusNote(r.ok ? `Mail server test passed: ${r.message}` : `Mail server test failed: ${r.message}`);
                      } catch (err: unknown) {
                        setStatusNote(err instanceof Error ? err.message : 'Mail server test failed.');
                      } finally {
                        setMailBusy(false);
                      }
                    })()
                  }
                >
                  Test mail server
                </button>,
              )}
              {renderSettingRow(
                'Approved host ranges',
                mailCfg?.mail?.allowed_host_cidrs?.length
                  ? mailCfg.mail.allowed_host_cidrs.join(', ')
                  : 'None — loopback only.',
                <span className="cw-inbox-badge">{mailCfg?.mail?.ca_cert_path ?? 'System trust store'}</span>,
              )}

              <div className="cw-mem-val">Member mailboxes</div>
              <div className="cw-mem-quote">
                Assign each member a mailbox address. Passwords are sealed per member and never shown back after saving.
              </div>
              {mailAccounts.length === 0 && <div className="cw-mail-empty">No member mailboxes yet.</div>}
              {mailAccounts.map((a) => {
                const d = accountDrafts[a.user_id] ?? {
                  email_address: a.email_address,
                  display_name: a.display_name,
                  smtp_username: a.smtp_username,
                  enabled: a.enabled,
                  password: '',
                };
                const patch = (p2: Partial<typeof d>) =>
                  setAccountDrafts((prev) => ({ ...prev, [a.user_id]: { ...(prev[a.user_id] ?? d), ...p2 } }));
                return (
                  <div key={a.user_id} className="cw-contacts-row" data-testid={`mail-account-${a.user_id}`}>
                    <span className="cw-mail-chip">{a.user_id}</span>
                    <input className="cw-mail-input" type="email" value={d.email_address} onChange={(e) => patch({ email_address: e.target.value })} placeholder="name@maos.local" aria-label={`Mailbox address for ${a.user_id}`} />
                    <input className="cw-mail-input" type="text" value={d.display_name} onChange={(e) => patch({ display_name: e.target.value })} placeholder="Display name" aria-label={`Display name for ${a.user_id}`} />
                    <input className="cw-mail-input" type="text" value={d.smtp_username} onChange={(e) => patch({ smtp_username: e.target.value })} placeholder="Server username" aria-label={`Server username for ${a.user_id}`} />
                    <input className="cw-mail-input" type="password" value={d.password} onChange={(e) => patch({ password: e.target.value })} placeholder={a.has_password ? 'Saved — leave blank to keep' : 'Password (sealed)'} aria-label={`Mailbox password for ${a.user_id}`} autoComplete="off" />
                    <select className="cw-mail-input" value={d.enabled ? 'enabled' : 'disabled'} onChange={(e) => patch({ enabled: e.target.value === 'enabled' })} aria-label={`Mailbox state for ${a.user_id}`}>
                      <option value="enabled">Enabled</option>
                      <option value="disabled">Disabled</option>
                    </select>
                    <button
                      type="button"
                      className="cw-btn cw-btn-primary"
                      disabled={mailBusy}
                      onClick={() =>
                        void (async () => {
                          setMailBusy(true);
                          try {
                            const saved = await upsertMailAccount(a.user_id, { ...d, password: d.password || undefined });
                            setMailAccounts((prev) => prev.map((x) => (x.user_id === a.user_id ? saved : x)));
                            setAccountDrafts((prev) => ({ ...prev, [a.user_id]: { ...saved, password: '' } }));
                            setStatusNote('Mailbox saved.');
                          } catch (err: unknown) {
                            setStatusNote(err instanceof Error ? err.message : 'Could not save mailbox.');
                          } finally {
                            setMailBusy(false);
                          }
                        })()
                      }
                    >
                      Save
                    </button>
                    {confirmDeleteUserId === a.user_id ? (
                      <button
                        type="button"
                        className="cw-btn cw-btn-primary"
                        disabled={mailBusy}
                        onClick={() =>
                          void (async () => {
                            setMailBusy(true);
                            try {
                              await deleteMailAccount(a.user_id);
                              setMailAccounts((prev) => prev.filter((x) => x.user_id !== a.user_id));
                              setConfirmDeleteUserId(null);
                              setStatusNote('Mailbox deleted.');
                            } catch (err: unknown) {
                              setStatusNote(err instanceof Error ? err.message : 'Could not delete mailbox.');
                            } finally {
                              setMailBusy(false);
                            }
                          })()
                        }
                      >
                        Confirm delete
                      </button>
                    ) : (
                      <button type="button" className="cw-btn" disabled={mailBusy} onClick={() => setConfirmDeleteUserId(a.user_id)}>
                        Delete
                      </button>
                    )}
                  </div>
                );
              })}
              <div className="cw-mail-form-row" data-testid="mail-add-member-form">
                <input className="cw-mail-input" type="text" value={newMember.user_id} onChange={(e) => setNewMember((m) => ({ ...m, user_id: e.target.value }))} placeholder="Member id" aria-label="New member id" />
                <input className="cw-mail-input" type="email" value={newMember.email_address} onChange={(e) => setNewMember((m) => ({ ...m, email_address: e.target.value }))} placeholder="name@maos.local" aria-label="New member mailbox address" />
                <input className="cw-mail-input" type="text" value={newMember.display_name} onChange={(e) => setNewMember((m) => ({ ...m, display_name: e.target.value }))} placeholder="Display name" aria-label="New member display name" />
                <input className="cw-mail-input" type="text" value={newMember.smtp_username} onChange={(e) => setNewMember((m) => ({ ...m, smtp_username: e.target.value }))} placeholder="Server username" aria-label="New member server username" />
                <input className="cw-mail-input" type="password" value={newMember.password} onChange={(e) => setNewMember((m) => ({ ...m, password: e.target.value }))} placeholder="Password (sealed)" aria-label="New member password" autoComplete="off" />
                <button
                  type="button"
                  className="cw-btn cw-btn-primary"
                  disabled={mailBusy || !newMember.user_id.trim()}
                  onClick={() =>
                    void (async () => {
                      setMailBusy(true);
                      try {
                        const saved = await upsertMailAccount(newMember.user_id.trim(), {
                          email_address: newMember.email_address,
                          display_name: newMember.display_name,
                          smtp_username: newMember.smtp_username,
                          enabled: true,
                          password: newMember.password || undefined,
                        });
                        setMailAccounts((prev) => [...prev.filter((x) => x.user_id !== saved.user_id), saved]);
                        setAccountDrafts((prev) => ({ ...prev, [saved.user_id]: { ...saved, password: '' } }));
                        setNewMember({ user_id: '', email_address: '', display_name: '', smtp_username: '', password: '' });
                        setStatusNote('Mailbox saved.');
                      } catch (err: unknown) {
                        setStatusNote(err instanceof Error ? err.message : 'Could not save mailbox.');
                      } finally {
                        setMailBusy(false);
                      }
                    })()
                  }
                >
                  Add mailbox
                </button>
              </div>

              <div className="cw-mem-val">LAN peers</div>
              <div className="cw-mem-quote">Pinned peers on the approved host ranges above. Configure the same link ID and shared key on both paired PCs; remove a peer to stop relaying to it.</div>
              {mailPeers.map((peer) => (
                <div key={peer.id} className="cw-contacts-row" data-testid={`mail-peer-${peer.id}`}>
                  <div className="cw-contacts-main">
                    <span className="cw-contacts-name">{peer.name}</span>
                    <span className="cw-contacts-email">
                      {peer.host}:{peer.port} · {peer.tls_mode ?? 'starttls'}
                    </span>
                  </div>
                  {confirmDeletePeerId === peer.id ? (
                    <button
                      type="button"
                      className="cw-btn cw-btn-primary"
                      disabled={mailBusy}
                      onClick={() =>
                        void (async () => {
                          setMailBusy(true);
                          try {
                            await deleteMailPeer(peer.id);
                            setMailPeers((prev) => prev.filter((x) => x.id !== peer.id));
                            setConfirmDeletePeerId(null);
                            setStatusNote('Peer removed.');
                          } catch (err: unknown) {
                            setStatusNote(err instanceof Error ? err.message : 'Could not remove peer.');
                          } finally {
                            setMailBusy(false);
                          }
                        })()
                      }
                    >
                      Confirm remove
                    </button>
                  ) : (
                    <button type="button" className="cw-btn" disabled={mailBusy} onClick={() => setConfirmDeletePeerId(peer.id)}>
                      Remove
                    </button>
                  )}
                </div>
              ))}
              <div className="cw-mail-form-row" data-testid="mail-add-peer-form">
                <input className="cw-mail-input" type="text" value={newPeer.name} onChange={(e) => setNewPeer((m) => ({ ...m, name: e.target.value }))} placeholder="Peer name" aria-label="New peer name" />
                <input className="cw-mail-input" type="text" value={newPeer.host} onChange={(e) => setNewPeer((m) => ({ ...m, host: e.target.value }))} placeholder="192.168.1.50" aria-label="New peer host" />
                <input className="cw-mail-input" type="number" value={newPeer.port} onChange={(e) => setNewPeer((m) => ({ ...m, port: e.target.value }))} placeholder="587" aria-label="New peer port" />
                <select className="cw-mail-input" value={newPeer.tls_mode} onChange={(e) => setNewPeer((m) => ({ ...m, tls_mode: e.target.value }))} aria-label="New peer TLS mode">
                  <option value="starttls">STARTTLS</option>
                  <option value="tls">TLS</option>
                  <option value="plain">Plain (loopback only)</option>
                </select>
                <button
                  type="button"
                  className="cw-btn cw-btn-primary"
                  disabled={mailBusy || !newPeer.host.trim()}
                  onClick={() =>
                    void (async () => {
                      setMailBusy(true);
                      try {
                        const saved = await addMailPeer({
                          name: newPeer.name.trim() || newPeer.host.trim(),
                          host: newPeer.host.trim(),
                          port: Number(newPeer.port) || 587,
                          tls_mode: newPeer.tls_mode,
                          enabled: true,
                        });
                        setMailPeers((prev) => [...prev, saved]);
                        setNewPeer({ name: '', host: '', port: '587', tls_mode: 'starttls' });
                        setStatusNote('Peer added.');
                      } catch (err: unknown) {
                        setStatusNote(err instanceof Error ? err.message : 'Could not add peer.');
                      } finally {
                        setMailBusy(false);
                      }
                    })()
                  }
                >
                  Add peer
                </button>
              </div>

              <div className="cw-mem-val">Demo member switcher</div>
              <div className="cw-mem-quote">
                Session-only helper for shared workstations: saved member tokens stay in this browser session.
                Switching swaps the active token and refreshes account data right away. Tokens are never sent in the URL.
              </div>
              {identities.map((idn) => (
                <div key={idn.id} className="cw-contacts-row" data-testid={`demo-identity-${idn.id}`}>
                  <div className="cw-contacts-main">
                    <span className="cw-contacts-name">{idn.label}</span>
                    {idn.email && <span className="cw-contacts-email">{idn.email}</span>}
                  </div>
                  <button
                    type="button"
                    className="cw-btn cw-btn-primary"
                    onClick={() => {
                      const found = activateDemoIdentity(window.sessionStorage, idn.id);
                      if (found) {
                        saveToken(found.token);
                        void refreshCore();
                        setStatusNote(`Switched to ${found.label}. Open Mail to see that mailbox.`);
                      }
                    }}
                  >
                    Switch to {idn.label}
                  </button>
                  <button
                    type="button"
                    className="cw-btn"
                    onClick={() => setIdentities(removeDemoIdentity(window.sessionStorage, idn.id))}
                  >
                    Remove
                  </button>
                </div>
              ))}
              <div className="cw-mail-form-row" data-testid="demo-identity-add-form">
                <input className="cw-mail-input" type="text" value={newIdentity.label} onChange={(e) => setNewIdentity((m) => ({ ...m, label: e.target.value }))} placeholder="Label (e.g. Priya)" aria-label="Demo identity label" />
                <input className="cw-mail-input" type="email" value={newIdentity.email} onChange={(e) => setNewIdentity((m) => ({ ...m, email: e.target.value }))} placeholder="name@maos.local (optional)" aria-label="Demo identity email" />
                <input className="cw-mail-input" type="password" value={newIdentity.token} onChange={(e) => setNewIdentity((m) => ({ ...m, token: e.target.value }))} placeholder="Member token" aria-label="Demo identity token" autoComplete="off" />
                <button
                  type="button"
                  className="cw-btn"
                  disabled={!newIdentity.label.trim() || !newIdentity.token.trim()}
                  onClick={() => {
                    try {
                      const next = upsertDemoIdentity(window.sessionStorage, {
                        label: newIdentity.label,
                        email: newIdentity.email || undefined,
                        token: newIdentity.token,
                      });
                      setIdentities(next);
                      setNewIdentity({ label: '', email: '', token: '' });
                      setStatusNote('Demo identity saved in this session.');
                    } catch (err: unknown) {
                      setStatusNote(err instanceof Error ? err.message : 'Could not save demo identity.');
                    }
                  }}
                >
                  Save identity
                </button>
              </div>
            </div>
          )}

          {section === 'people-contacts' && (
            <div className="cw-settings-cards">
              <ContactsView embedded />
            </div>
          )}

          {section === 'people-clearances' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Access clearances & label packs',
                'Filtering executes inside SQL before ranking or AI synthesis.',
                <span className="cw-inbox-badge">public · internal · confidential</span>,
              )}
            </div>
          )}

          {section === 'people-audit' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Tamper-evident audit chain',
                `${auditEvents.length} signed local events recorded.`,
                <button
                  type="button"
                  className="cw-btn"
                  disabled={verifyingAudit}
                  onClick={() => {
                    if (verifyingAudit) return;
                    setVerifyingAudit(true);
                    void verifyAudit()
                      .then((r) => {
                        setAuditVerified(r.ok);
                        setStatusNote(
                          r.ok
                            ? `Audit chain intact (${r.checked_events} entries checked).`
                            : 'Audit mismatch detected.',
                        );
                      })
                      .catch((err: unknown) => {
                        setStatusNote(err instanceof Error ? err.message : 'Audit verification failed.');
                      })
                      .finally(() => setVerifyingAudit(false));
                  }}
                >
                  {verifyingAudit ? (
                    'Verifying…'
                  ) : auditVerified ? (
                    <>
                      Verified <CheckIcon size={13} className="ring-ic" />
                    </>
                  ) : (
                    'Verify chain'
                  )}
                </button>,
              )}
            </div>
          )}

          {section === 'pc-appearance' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Color theme',
                'Switch between Dark, Light, and High-Contrast surfaces.',
                <div className="cw-segmented" role="group" aria-label="Color theme">
                  {(['dark', 'light', 'high-contrast'] as const).map((t) => (
                    <button
                      key={t}
                      type="button"
                      className={`cw-seg-btn ${theme === t ? 'active' : ''}`}
                      onClick={() => setTheme(t)}
                    >
                      {t === 'dark' ? 'Dark' : t === 'light' ? 'Light' : 'Contrast'}
                    </button>
                  ))}
                </div>,
              )}
            </div>
          )}

          {section === 'pc-notifications' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Needs-you badge & quiet hours',
                'Approval requests highlight in the Inbox badge without interrupting typing.',
                <span className="cw-inbox-badge">Active</span>,
              )}
            </div>
          )}

          {section === 'pc-keyboard' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Global shortcuts',
                'Ctrl+K searches conversations; Ctrl+N starts a thread; Esc closes panels.',
                <kbd>Ctrl+K / Ctrl+N</kbd>,
              )}
            </div>
          )}

          {section === 'pc-island' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Floating status pill',
                `Top-center Sovereign Island pill (120×32 idle) and Hub (${hubSizeLabel}) appear cleanly when working, waiting on you, or summoned.`,
                <span className="cw-inbox-badge">Auto</span>,
              )}
              {renderSettingRow(
                'OS notch overlay',
                `Desktop Sovereign Island pill (Idle 120×32, Hub ${hubSizeLabel}). Persists via display prefs and updates Tauri notch_set_config.`,
                <label className="cw-settings-toggle">
                  <input
                    type="checkbox"
                    checked={notch.enabled}
                    aria-label="Enable OS notch overlay"
                    onChange={(e) => setNotch({ enabled: e.target.checked })}
                  />
                  <span>Enabled</span>
                </label>,
              )}
              {renderSettingRow(
                'Notch monitor',
                'Which display hosts the OS notch window.',
                <select
                  value={notch.monitor}
                  aria-label="Notch monitor"
                  onChange={(e) => setNotch({ monitor: e.target.value })}
                >
                  <option value="main">Main app monitor</option>
                  <option value="primary">Primary monitor</option>
                  <option value="cursor">Follow cursor</option>
                </select>,
              )}
              {renderSettingRow(
                'Notch hotkey',
                `Global keyboard shortcut to summon or dismiss the ${hubSizeLabel} Hub.`,
                <input
                  type="text"
                  className="input"
                  style={{ maxWidth: 180 }}
                  value={hotkeyDraft}
                  placeholder="Ctrl+Alt+Space"
                  aria-label="Notch hotkey"
                  data-testid="settings-notch-hotkey"
                  onChange={(e) => {
                    const next = e.target.value;
                    setHotkeyDraft(next);
                    if (next.trim()) setNotch({ hotkey: next.trim() });
                  }}
                  onBlur={() => {
                    const normalized = hotkeyDraft.trim() || 'Ctrl+Alt+Space';
                    setHotkeyDraft(normalized);
                    setNotch({ hotkey: normalized });
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      const normalized = hotkeyDraft.trim() || 'Ctrl+Alt+Space';
                      setHotkeyDraft(normalized);
                      setNotch({ hotkey: normalized });
                    }
                  }}
                />,
              )}
              {renderSettingRow(
                'Auto-hide when idle',
                'Collapse the OS island to nothing when Idle; otherwise keep the 120×32 pill.',
                <label className="cw-settings-toggle">
                  <input
                    type="checkbox"
                    checked={notch.autoHideIdle}
                    aria-label="Auto-hide notch when idle"
                    onChange={(e) => setNotch({ autoHideIdle: e.target.checked })}
                  />
                  <span>Auto-hide</span>
                </label>,
              )}
              {renderSettingRow(
                'Expand for approvals',
                'Auto-expand the 400×176 approval card when idle or focused; keep compact 260×36 pill while typing elsewhere.',
                <label className="cw-settings-toggle">
                  <input
                    type="checkbox"
                    checked={notch.expandForApprovals}
                    aria-label="Expand for approvals"
                    onChange={(e) => setNotch({ expandForApprovals: e.target.checked })}
                  />
                  <span>Expand</span>
                </label>,
              )}
              {renderSettingRow(
                'Show clipboard chip',
                `Offer a one-click clipboard summary chip inside the ${hubSizeLabel} Hub when opened.`,
                <label className="cw-settings-toggle">
                  <input
                    type="checkbox"
                    checked={notch.showClipboardChip}
                    aria-label="Show clipboard chip"
                    onChange={(e) => setNotch({ showClipboardChip: e.target.checked })}
                  />
                  <span>Show chip</span>
                </label>,
              )}
              {renderSettingRow(
                'Edge glow on finish',
                'Brief 1s bottom edge glow when runs longer than 20s complete or fail.',
                <label className="cw-settings-toggle">
                  <input
                    type="checkbox"
                    checked={notch.edgeGlow}
                    aria-label="Edge glow on finish"
                    onChange={(e) => setNotch({ edgeGlow: e.target.checked })}
                  />
                  <span>Edge glow</span>
                </label>,
              )}
              {renderSettingRow(
                'Open notch window',
                'Standalone #/notch route for browser preview (Tauri invoke is a no-op here).',
                <button
                  type="button"
                  className="cw-btn"
                  data-testid="settings-preview-notch"
                  onClick={() => window.open('#/notch', '_blank', `width=${NOTCH_SIZES.hub.w},height=${hubHeight}`)}
                >
                  Preview notch
                </button>,
              )}
            </div>
          )}

          {section === 'pc-developer' && (
            <div className="cw-settings-cards">
              {renderSettingRow(
                'Developer telemetry strip',
                'Reveals raw run IDs, stage status bar, and bottom developer drawer.',
                <input
                  type="checkbox"
                  checked={prefs.developerMode}
                  aria-label="Developer mode"
                  onChange={(e) => setPrefs({ developerMode: e.target.checked })}
                />,
              )}
              {renderSettingRow(
                'Reasoning inside Steps',
                'Shows intermediate coworker thoughts inside expanded Steps drawers.',
                <input
                  type="checkbox"
                  checked={prefs.reasoning === 'on'}
                  aria-label="Show reasoning in Steps"
                  onChange={(e) => setPrefs({ reasoning: e.target.checked ? 'on' : 'off' })}
                />,
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
