// PLAN P5.3 Step 3 Onboarding & Discovery Wizard (CONTRACTS.md 5.1, 5.2):
// Connect source -> deterministic profile preview -> domain draft -> owner edit & confirm.
// Nothing goes live unconfirmed. Zero industry words.
import React, { useCallback, useEffect, useState } from 'react';
import { CheckIcon, PlusIcon, TrashIcon } from '../components/icons';
import {
  addVaultSource,
  confirmDiscoveryDomain,
  deleteVaultSource,
  getDiscoveryStatus,
  listVaultSources,
  runDiscoveryDraft,
  runDiscoveryProfile,
} from './ringClient';
import type {
  DomainModel,
  SourceProfile,
  VaultSourceRow,
} from './ringTypes';

export interface OnboardingWizardViewProps {
  onComplete: () => void;
  onBack: () => void;
}

export const OnboardingWizardView: React.FC<OnboardingWizardViewProps> = ({
  onComplete,
  onBack,
}) => {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [sources, setSources] = useState<VaultSourceRow[]>([]);
  const [profiles, setProfiles] = useState<SourceProfile[]>([]);
  const [draft, setDraft] = useState<DomainModel | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [confirmMsg, setConfirmMsg] = useState<string | null>(null);

  // Add source form
  const [kind, setKind] = useState('folder');
  const [location, setLocation] = useState('');
  const [scope, setScope] = useState('operations');
  const [clearance, setClearance] = useState('internal');

  // Owner edits before confirmation
  const [orgKindEdit, setOrgKindEdit] = useState('');

  const loadInitial = useCallback(async () => {
    try {
      const [srcRes, statusRes] = await Promise.all([
        listVaultSources(),
        getDiscoveryStatus(),
      ]);
      setSources(srcRes);
      if (statusRes?.confirmed && statusRes.domain) {
        setDraft(statusRes.domain);
        setOrgKindEdit(statusRes.domain.org_kind_guess ?? '');
        setConfirmed(true);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Unable to load workspace sources.');
    }
  }, []);

  useEffect(() => {
    void loadInitial();
  }, [loadInitial]);

  const handleAddSource = async (e: React.FormEvent) => {
    e.preventDefault();
    const loc = location.trim();
    if (!loc || busy) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const created = await addVaultSource({ kind, location: loc, scope, clearance });
      setSources((prev) => [...prev, created]);
      setLocation('');
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Could not add source.');
    } finally {
      setBusy(false);
    }
  };

  const handleRemoveSource = async (id: string) => {
    setBusy(true);
    setErrorMsg(null);
    try {
      await deleteVaultSource(id);
      setSources((prev) => prev.filter((s) => s.source_id !== id));
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Could not remove source.');
    } finally {
      setBusy(false);
    }
  };

  const handleProfileAndDraft = async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      const profs = await runDiscoveryProfile();
      setProfiles(profs);
      setStep(2);
      const draftRes = await runDiscoveryDraft(profs.map((p) => p.source_id));
      setDraft(draftRes.draft);
      setOrgKindEdit(draftRes.draft.org_kind_guess ?? '');
      setConfirmed(false);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Discovery profiling failed.');
    } finally {
      setBusy(false);
    }
  };

  const handleConfirm = async () => {
    if (!draft || busy) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const updatedDomain: DomainModel = {
        ...draft,
        org_kind_guess: orgKindEdit.trim() || draft.org_kind_guess,
      };
      const res = await confirmDiscoveryDomain(updatedDomain);
      setConfirmed(res.confirmed);
      setConfirmMsg(
        `Confirmed workspace model. Ready with ${res.coworkers_provisioned.length} coworkers.`,
      );
      setStep(3);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Could not confirm domain model.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="cw-page-scroll" data-testid="onboarding-wizard">
      <div className="cw-page-inner">
        <header className="cw-mem-head">
          <div>
            <button type="button" className="cw-link-inline" onClick={onBack}>
              ← Back to Coworkers
            </button>
            <h1 className="cw-inbox-hero-title">Set up your workspace data</h1>
            <p className="cw-inbox-hero-sub">
              Connect folders, review what MAOS detects, and confirm before anything goes live.
            </p>
          </div>
          <div className="cw-wizard-steps" aria-label="Onboarding progress">
            <span className={`cw-filter-pill ${step === 1 ? 'active' : ''}`}>1. Connect</span>
            <span className={`cw-filter-pill ${step === 2 ? 'active' : ''}`}>2. Review draft</span>
            <span className={`cw-filter-pill ${step === 3 ? 'active' : ''}`}>3. Active</span>
          </div>
        </header>

        {errorMsg && (
          <div className="cw-inline-alert" role="alert">
            {errorMsg}
          </div>
        )}

        {/* Step 1: Connect Sources */}
        {step === 1 && (
          <section className="cw-inbox-group" data-testid="onboarding-step-1">
            <div className="cw-section-label">CONNECTED SOURCES · {sources.length}</div>
            <div className="cw-mem-list">
              {sources.map((src) => (
                <div key={src.source_id} className="cw-mem-row">
                  <div className="cw-mem-row-body">
                    <div className="cw-mem-val">{src.location}</div>
                    <div className="cw-mem-quote">
                      {src.kind} · scope {src.scope} · {src.clearance} · retention {src.retention_days}d
                    </div>
                  </div>
                  <button
                    type="button"
                    className="cw-mini-btn"
                    aria-label={`Remove source ${src.location}`}
                    title="Remove source"
                    disabled={busy}
                    onClick={() => void handleRemoveSource(src.source_id)}
                  >
                    <TrashIcon size={13} />
                  </button>
                </div>
              ))}
            </div>

            <form className="cw-ctx-card cw-onboard-form" onSubmit={(e) => void handleAddSource(e)}>
              <div className="cw-ctx-title">Add data folder</div>
              <div className="cw-onboard-grid">
                <select value={kind} onChange={(e) => setKind(e.target.value)} aria-label="Source kind">
                  <option value="folder">Watched folder</option>
                  <option value="drop_folder">Drop folder</option>
                  <option value="csv">Spreadsheet folder</option>
                </select>
                <input
                  type="text"
                  placeholder="C:\Workspace\Documents or documents:/Team"
                  value={location}
                  onChange={(e) => setLocation(e.target.value)}
                  aria-label="Folder location"
                  data-testid="onboard-source-location"
                />
                <input
                  type="text"
                  placeholder="Scope (e.g. operations)"
                  value={scope}
                  onChange={(e) => setScope(e.target.value)}
                  aria-label="Scope"
                />
                <select
                  value={clearance}
                  onChange={(e) => setClearance(e.target.value)}
                  aria-label="Clearance level"
                >
                  <option value="public">Public</option>
                  <option value="internal">Internal</option>
                  <option value="confidential">Confidential</option>
                </select>
              </div>
              <div className="cw-create-submit-row">
                <button
                  type="submit"
                  className="cw-btn"
                  disabled={busy || !location.trim()}
                  data-testid="onboard-add-source-btn"
                >
                  <PlusIcon size={14} /> Add source
                </button>
                <button
                  type="button"
                  className="cw-btn cw-btn-primary"
                  disabled={busy || sources.length === 0}
                  onClick={() => void handleProfileAndDraft()}
                  data-testid="onboard-scan-btn"
                >
                  {busy ? 'Inspecting…' : 'Inspect & draft model ›'}
                </button>
              </div>
            </form>
          </section>
        )}

        {/* Step 2: Profile Preview & Domain Model Confirmation (Nothing goes live unconfirmed) */}
        {step === 2 && draft && (
          <section className="cw-inbox-group" data-testid="onboarding-step-2">
            <div className="cw-inbox-card">
              <div className="cw-inbox-card-top">
                <span className="cw-inbox-badge-warn">Draft — awaiting your confirmation</span>
                <span className="cw-inbox-time">{profiles.length} sources profiled</span>
              </div>
              <h2 className="cw-inbox-card-title">
                Looks like you run {orgKindEdit || draft.org_kind_guess}:{' '}
                {(draft.entities ?? []).map((e) => e.plural).join(', ')},{' '}
                {(draft.metrics ?? []).map((m) => m.name.toLowerCase()).join(' & ')}. Is that right?
              </h2>
              <label className="cw-form-field">
                <span className="cw-form-label">Workspace description</span>
                <input
                  type="text"
                  value={orgKindEdit}
                  onChange={(e) => setOrgKindEdit(e.target.value)}
                  aria-label="Workspace description"
                  data-testid="onboard-org-input"
                />
              </label>

              <div className="cw-onboard-preview-cols">
                <div className="cw-ctx-card">
                  <div className="cw-ctx-title">Detected entities & metrics</div>
                  <ul className="cw-brief-list">
                    {(draft.entities ?? []).map((ent) => (
                      <li key={ent.name}>
                        <strong>{ent.name}</strong> ({ent.id_column})
                      </li>
                    ))}
                    {(draft.metrics ?? []).map((met) => (
                      <li key={met.name}>
                        Metric: <strong>{met.name}</strong> ({met.unit})
                      </li>
                    ))}
                  </ul>
                </div>

                <div className="cw-ctx-card">
                  <div className="cw-ctx-title">Proposed coworkers & routines</div>
                  <ul className="cw-brief-list">
                    {(draft.suggested_coworkers ?? []).map((c) => (
                      <li key={c.id}>
                        <strong>{c.display_name}</strong> — {c.persona}
                      </li>
                    ))}
                    {(draft.suggested_routines ?? []).map((r, i) => (
                      <li key={i}>
                        Routine: {r.title_sentence} ({r.schedule})
                      </li>
                    ))}
                  </ul>
                </div>
              </div>

              <div className="cw-create-submit-row">
                <button type="button" className="cw-btn" onClick={() => setStep(1)}>
                  ‹ Back to sources
                </button>
                <button
                  type="button"
                  className="cw-btn cw-btn-primary"
                  disabled={busy}
                  onClick={() => void handleConfirm()}
                  data-testid="onboard-confirm-btn"
                >
                  <CheckIcon size={14} /> Confirm & activate
                </button>
              </div>
            </div>
          </section>
        )}

        {/* Step 3: Confirmed */}
        {step === 3 && confirmed && (
          <section className="cw-d7-card" data-testid="onboarding-step-3">
            <h2 className="cw-d7-title">Workspace active</h2>
            <p className="cw-d7-body">
              {confirmMsg || 'Your coworkers, routines, and nightly notes are ready.'}
            </p>
            <button
              type="button"
              className="cw-btn cw-btn-primary"
              onClick={onComplete}
              data-testid="onboard-done-btn"
            >
              Open Coworkers
            </button>
          </section>
        )}
      </div>
    </div>
  );
};
