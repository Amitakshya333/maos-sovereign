// DESIGN.md D5/D7 Create Coworker screen:
// Centered column (96px Ring-token avatar, 16 swatches + 5 glyphs/monogram, Name*,
// "What should this coworker help with?", Model row, Create button) + horizontal Suggestions row.
import React, { useEffect, useMemo, useState } from 'react';
import {
  AVATAR_GLYPHS,
  AVATAR_SWATCHES,
  AvatarGlyphButtonIcon,
  CoworkerAvatar,
} from './CoworkerAvatar';
import { getDiscoveryStatus } from './ringClient';
import { VisiFacePicker } from '../visi/VisiFacePicker';
import { defaultVisiLook, setVisiLook, type VisiLook } from '../visi/visiPrefs';
import type { AvatarGlyph, DomainModel } from './ringTypes';
import { useModelSelector } from './useModelSelector';

export const CUSTOM_COWORKERS_KEY = 'maos:cw:custom-coworkers';

export interface StoredCustomCoworker {
  id: string;
  name: string;
  role: string;
  avatar: string;
  avatarColor: string;
  avatarGlyph: AvatarGlyph;
  greeting: string;
  persona: string;
  skills: string[];
  modelId?: string | null;
}

const FALLBACK_SUGGESTIONS: Array<{
  id: string;
  name: string;
  role: string;
  persona: string;
  greeting: string;
  color: string;
  glyph: AvatarGlyph;
}> = [
  {
    id: 'sug_analyst',
    name: 'Budget Analyst',
    role: 'Analyses tables and compares baselines',
    persona: 'Calm, precise. Compares metrics against baseline and cites exact rows.',
    greeting: 'Ready to inspect workbooks, compare periods, and verify figures.',
    color: 'indigo',
    glyph: 'analyst',
  },
  {
    id: 'sug_monitor',
    name: 'Schedule Monitor',
    role: 'Watches folders and recurring routines',
    persona: 'Quiet watcher. Leaves short updates only when something changes.',
    greeting: 'I track connected sources and scheduled checks.',
    color: 'emerald',
    glyph: 'monitor',
  },
  {
    id: 'sug_writer',
    name: 'Brief Writer',
    role: 'Drafts crisp notes, emails, and summaries',
    persona: 'Clear colleague. Verifies every figure before proposing a draft.',
    greeting: 'Tell me who needs an update and I will draft it for review.',
    color: 'amber',
    glyph: 'writer',
  },
  {
    id: 'sug_librarian',
    name: 'Vault Librarian',
    role: 'Finds documents and cites pages',
    persona: 'Thorough reader. Links related notes and cites exact passages.',
    greeting: 'Ask about any folder or document and I will read and cite it.',
    color: 'sky',
    glyph: 'librarian',
  },
];

function computeInitials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length >= 2) return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
  if (parts.length === 1 && parts[0].length >= 2) return parts[0].slice(0, 2).toUpperCase();
  return 'CW';
}

export interface CreateCoworkerViewProps {
  emptyWorkspace?: boolean;
  onCreated: (coworker: StoredCustomCoworker) => void;
  onCancel: () => void;
  onOpenOnboarding?: () => void;
}

export const CreateCoworkerView: React.FC<CreateCoworkerViewProps> = ({
  emptyWorkspace = false,
  onCreated,
  onCancel,
  onOpenOnboarding,
}) => {
  const modelSel = useModelSelector();
  const [domain, setDomain] = useState<DomainModel | null>(null);
  const [name, setName] = useState('');
  const [purpose, setPurpose] = useState('');
  const [color, setColor] = useState('teal');
  const [glyph, setGlyph] = useState<AvatarGlyph>('specialist');
  const [draftLook, setDraftLook] = useState<VisiLook>(() => defaultVisiLook());
  const [selectedModel, setSelectedModel] = useState('');
  const [showD7Intro, setShowD7Intro] = useState(emptyWorkspace);

  useEffect(() => {
    getDiscoveryStatus()
      .then((res) => setDomain(res?.domain ?? null))
      .catch(() => {});
  }, []);

  const suggestions = useMemo(() => {
    const fromDomain = domain?.suggested_coworkers;
    if (fromDomain && fromDomain.length > 0) {
      return fromDomain.map((s) => ({
        id: s.id,
        name: s.display_name,
        role: s.persona,
        persona: s.persona,
        greeting: s.greeting,
        color:
          s.role_template === 'analyst'
            ? 'indigo'
            : s.role_template === 'monitor'
              ? 'emerald'
              : s.role_template === 'writer'
                ? 'amber'
                : 'sky',
        glyph: (['analyst', 'monitor', 'writer', 'librarian'].includes(s.role_template)
          ? s.role_template
          : 'specialist') as AvatarGlyph,
      }));
    }
    return FALLBACK_SUGGESTIONS;
  }, [domain]);

  const initials = computeInitials(name || 'New Coworker');

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const cleanName = name.trim();
    if (!cleanName) return;
    const id =
      cleanName
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-|-$/g, '') || `cw-${Date.now()}`;
    const newCoworker: StoredCustomCoworker = {
      id,
      name: cleanName,
      role: purpose.trim() || 'Custom workspace assistant',
      avatar: initials,
      avatarColor: color,
      avatarGlyph: glyph,
      greeting: `Hi — I can help with ${purpose.trim() || 'your tasks'}.`,
      persona: purpose.trim() || 'Helpful, concise coworker.',
      skills: ['files', 'notes', 'compare'],
      modelId: selectedModel || null,
    };
    try {
      const raw = window.localStorage.getItem(CUSTOM_COWORKERS_KEY);
      const list = raw ? (JSON.parse(raw) as StoredCustomCoworker[]) : [];
      const merged = [...list.filter((c) => c.id !== newCoworker.id), newCoworker];
      window.localStorage.setItem(CUSTOM_COWORKERS_KEY, JSON.stringify(merged));
    } catch {
      // storage optional
    }
    setVisiLook(newCoworker.id, draftLook);
    onCreated(newCoworker);
  };

  if (showD7Intro) {
    return (
      <div className="cw-page-scroll" data-testid="create-coworker-empty">
        <div className="cw-d7-card">
          <div className="cw-d7-ghost-avatars" aria-hidden="true">
            {FALLBACK_SUGGESTIONS.slice(0, 3).map((s) => (
              <CoworkerAvatar
                key={s.id}
                name={s.name}
                initials={computeInitials(s.name)}
                color={s.color}
                glyph={s.glyph}
                size={40}
              />
            ))}
          </div>
          <h2 className="cw-d7-title">Meet your first coworker.</h2>
          <p className="cw-d7-body">Connect your data and MAOS suggests who you need.</p>
          <div className="cw-mem-row-actions">
            {onOpenOnboarding && (
              <button
                type="button"
                className="cw-btn cw-btn-primary"
                onClick={onOpenOnboarding}
              >
                Start
              </button>
            )}
            <button type="button" className="cw-btn" onClick={() => setShowD7Intro(false)}>
              Create manually
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="cw-page-scroll" data-testid="create-coworker-view">
      <div className="cw-create-col">
        <div className="cw-create-top-row">
          <button type="button" className="cw-link-inline" onClick={onCancel}>
            ← Back to Coworkers
          </button>
          {onOpenOnboarding && (
            <button
              type="button"
              className="cw-link-inline"
              onClick={onOpenOnboarding}
              data-testid="open-onboarding-btn"
            >
              Connect data wizard ›
            </button>
          )}
        </div>

        <form className="cw-create-form-card" onSubmit={handleSubmit}>
          <VisiFacePicker
            value={draftLook}
            onChange={(patch) => setDraftLook((current) => ({ ...current, ...patch }))}
            onReset={() => setDraftLook(defaultVisiLook())}
            coworkerName={name.trim() || 'New Coworker'}
          />

          <label className="cw-form-field">
            <span className="cw-form-label">Name *</span>
            <input
              type="text"
              required
              placeholder="e.g. Budget Reviewer"
              value={name}
              onChange={(e) => setName(e.target.value)}
              data-testid="create-cw-name"
            />
          </label>

          <label className="cw-form-field">
            <span className="cw-form-label">What should this coworker help with?</span>
            <textarea
              rows={3}
              placeholder="Compare monthly files, spot variances, and draft short summaries…"
              value={purpose}
              onChange={(e) => setPurpose(e.target.value)}
              data-testid="create-cw-purpose"
            />
          </label>

          <label className="cw-form-field">
            <span className="cw-form-label">Model</span>
            <select
              value={selectedModel}
              onChange={(e) => setSelectedModel(e.target.value)}
              aria-label="Coworker model"
            >
              <option value="">Auto (role routed)</option>
              {modelSel.models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </select>
          </label>

          <details className="cw-visi-fallback-details">
            <summary>Fallback badge style</summary>
            <div className="cw-create-avatar-preview">
              <CoworkerAvatar
                name={name || 'New Coworker'}
                initials={initials}
                color={color}
                glyph={glyph}
                size={64}
              />
            </div>
            <div className="cw-create-look-block">
              <div className="cw-swatch-grid cw-swatch-grid-centered" role="group" aria-label="Chat colour">
                {AVATAR_SWATCHES.map((sw) => (
                  <button
                    key={sw}
                    type="button"
                    className={`cw-swatch-btn cw-swatch-${sw} ${color === sw ? 'active' : ''}`}
                    aria-label={`Color ${sw}`}
                    title={sw}
                    aria-pressed={color === sw}
                    onClick={() => setColor(sw)}
                  />
                ))}
              </div>
              <div className="cw-glyph-row cw-glyph-row-centered" role="group" aria-label="Avatar icon">
                {AVATAR_GLYPHS.map((gl) => (
                  <button
                    key={gl}
                    type="button"
                    className={`cw-glyph-btn ${glyph === gl ? 'active' : ''}`}
                    aria-label={gl}
                    title={gl}
                    aria-pressed={glyph === gl}
                    onClick={() => setGlyph(gl)}
                  >
                    <AvatarGlyphButtonIcon glyph={gl} initials={initials} size={15} />
                  </button>
                ))}
              </div>
            </div>
          </details>

          <div className="cw-create-submit-row">
            <button type="button" className="cw-btn" onClick={onCancel}>
              Cancel
            </button>
            <button
              type="submit"
              className="cw-btn cw-btn-primary"
              disabled={!name.trim()}
              data-testid="create-cw-submit"
            >
              Create coworker
            </button>
          </div>
        </form>

        {/* Horizontal Suggestions Row (D5) */}
        <section className="cw-suggestions-section" aria-label="Suggested coworkers">
          <div className="cw-section-label">SUGGESTIONS</div>
          <div className="cw-suggestions-strip">
            {suggestions.map((sug) => (
              <button
                key={sug.id}
                type="button"
                className="cw-suggestion-card"
                onClick={() => {
                  setName(sug.name);
                  setPurpose(sug.persona);
                  setColor(sug.color);
                  setGlyph(sug.glyph);
                  setDraftLook(defaultVisiLook(sug.id));
                }}
                data-testid={`suggestion-card-${sug.id}`}
              >
                <CoworkerAvatar
                  coworkerId={sug.id}
                  name={sug.name}
                  initials={computeInitials(sug.name)}
                  color={sug.color}
                  glyph={sug.glyph}
                  size={40}
                />
                <div className="cw-suggestion-name">{sug.name}</div>
                <div className="cw-suggestion-role">{sug.role}</div>
              </button>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
};
