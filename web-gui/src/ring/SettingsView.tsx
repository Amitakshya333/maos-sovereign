// DESIGN.md D5 Full Settings view:
// Left nav sections: Organisation | Coworkers | Data | People | This computer.
// Grouped cards: title + description on left, control on right. Zero industry words.
import React, { useEffect, useState } from 'react';
import { fetchAudit, fetchModels, loadModel, verifyAudit } from '../api/client';
import type { AuditEvent, ConfiguredModelInfo } from '../types';
import { CheckIcon } from '../components/icons';
import { useTheme } from '../components/ThemeContext';
import { useSession } from '../api/sessionStore';
import { useDisplayPrefs, useNotchPrefs } from './displayPrefs';
import { NOTCH_SIZES, hubTargetHeight } from './notchModel';
import {
  confirmDiscoveryDomain,
  getDiscoveryStatus,
  listVaultSources,
  runVaultDigest,
} from './ringClient';
import type { DiscoveryStatusResponse, VaultSourceRow } from './ringTypes';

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
  const { refreshModels } = useSession();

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
