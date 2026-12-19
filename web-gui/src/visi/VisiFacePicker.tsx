// Accessible head-only VISI face & reaction customizer card.
import { useState, type CSSProperties } from 'react';
import { MaosVisi, type VisiMood } from './MaosVisi';
import {
  defaultVisiLook,
  resetVisiLook,
  setVisiLook,
  useVisiLook,
  VISI_COLORS,
  VISI_HEADS,
  VISI_MOODS,
  VISI_REACTIONS,
  VISI_SURFACES,
  visiColorToken,
  type VisiHeadName,
  type VisiLook,
  type VisiRestingMood,
} from './visiPrefs';
import { useVisiSnapshot } from './visiSnapshots';
import './visiPicker.css';

type ReactionTest = {
  id: string;
  label: string;
  mood: VisiMood;
  feelingOverride?: VisiRestingMood;
};

const FEELING_TESTS: readonly ReactionTest[] = VISI_MOODS.map((mood) => ({
  id: mood.id,
  label: mood.id === 'delighted' ? 'Happy' : mood.label,
  mood: 'idle',
  feelingOverride: mood.id,
}));

const ACTIVITY_TESTS: readonly ReactionTest[] = [
  { id: 'thinking', label: 'Thinking', mood: 'thinking' },
  { id: 'working', label: 'Working', mood: 'working' },
  { id: 'listening', label: 'Listening', mood: 'listening' },
  { id: 'speaking', label: 'Speaking', mood: 'speaking' },
];

const REACTION_TESTS = [...FEELING_TESTS, ...ACTIVITY_TESTS];

interface PickerCommonProps {
  coworkerName: string;
}

interface SavedVisiFacePickerProps extends PickerCommonProps {
  coworkerId: string;
  value?: never;
  onChange?: never;
  onReset?: never;
}

interface DraftVisiFacePickerProps extends PickerCommonProps {
  coworkerId?: undefined;
  value: VisiLook;
  onChange: (patch: Partial<VisiLook>) => void;
  onReset?: () => void;
}

export type VisiFacePickerProps = SavedVisiFacePickerProps | DraftVisiFacePickerProps;

function HeadTile({
  head,
  label,
  selected,
  onSelect,
}: {
  head: VisiHeadName;
  label: string;
  selected: boolean;
  onSelect: () => void;
}) {
  const snapshotUrl = useVisiSnapshot({
    head,
    color: 'auto',
    restingMood: 'calm',
    surface: 'smooth',
  });

  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      className={`visi-picker-head-tile ${selected ? 'active' : ''}`}
      onClick={onSelect}
      data-testid={`visi-head-${head}`}
    >
      <span className="visi-picker-head-thumb" aria-hidden="true">
        {snapshotUrl ? (
          <img src={snapshotUrl} alt="" draggable={false} />
        ) : (
          <span className="visi-picker-head-placeholder" />
        )}
      </span>
      <span>{label}</span>
    </button>
  );
}

function PickerControls({
  coworkerId,
  coworkerName,
  look,
  onChange,
  onReset,
}: {
  coworkerId?: string;
  coworkerName: string;
  look: VisiLook;
  onChange: (patch: Partial<VisiLook>) => void;
  onReset: () => void;
}) {
  const [activeTest, setActiveTest] = useState<string | null>(null);
  const [reactionLabel, setReactionLabel] = useState<string | null>(null);
  const testSpec = REACTION_TESTS.find((test) => test.id === activeTest);
  const previewMood = testSpec?.mood ?? 'idle';
  const headMeta = VISI_HEADS.find((head) => head.id === look.head) ?? VISI_HEADS[0];
  const moodMeta = VISI_MOODS.find((mood) => mood.id === look.restingMood) ?? VISI_MOODS[0];
  const surfaceMeta = VISI_SURFACES.find((surface) => surface.id === look.surface) ?? VISI_SURFACES[0];
  const reactionInfo = VISI_REACTIONS.find((reaction) => reaction.id === look.reaction) ?? VISI_REACTIONS[0];
  const glowToken = visiColorToken(look.color);
  const stageStyle = glowToken ? ({ '--visi-glow': glowToken } as CSSProperties) : undefined;

  const updateLook = (patch: Partial<VisiLook>) => {
    onChange(patch);
    setReactionLabel(null);
  };

  return (
    <div className="visi-picker" data-testid="visi-face-picker">
      <div className="visi-picker-stage" style={stageStyle}>
        <div className="visi-picker-orb">
          <MaosVisi
            coworkerId={coworkerId}
            head={look.head}
            color={look.color}
            restingMood={look.restingMood}
            surface={look.surface}
            reaction={look.reaction}
            mood={previewMood}
            feelingOverride={testSpec?.feelingOverride ?? null}
            framing="face"
            preferSnapshot={false}
            interactive
            freeLife
            onReactionLabel={setReactionLabel}
            sizeHint={112}
            label={`${coworkerName} face preview`}
            style={{ width: 112, height: 112 }}
            fallback={<span className="visi-picker-head-placeholder" aria-hidden="true" />}
          />
        </div>
        <div className="visi-picker-stage-meta">
          <div className="visi-picker-name">{coworkerName}</div>
          <div className="visi-picker-desc">
            {headMeta.label} · {moodMeta.label} · {surfaceMeta.label} · {reactionInfo.label}
          </div>
          <div
            className={`visi-picker-reaction-status ${reactionLabel ? 'is-reacting' : ''}`}
            role="status"
            aria-live="polite"
            aria-atomic="true"
            data-testid="visi-reaction-status"
          >
            {reactionLabel || 'Move cursor here or click to poke'}
          </div>
          <button
            type="button"
            className="visi-picker-reset"
            onClick={() => {
              onReset();
              setActiveTest(null);
              setReactionLabel(null);
            }}
            data-testid="visi-reset-btn"
          >
            Reset default
          </button>
        </div>
      </div>

      <div className="visi-picker-group">
        <div className="visi-picker-label">Preview reaction</div>
        <div className="visi-picker-test-row" role="radiogroup" aria-label="Preview reaction">
          {REACTION_TESTS.map((test) => (
            <button
              key={test.id}
              type="button"
              role="radio"
              aria-checked={activeTest === test.id}
              className={`visi-picker-test-btn ${activeTest === test.id ? 'active' : ''}`}
              onClick={() => {
                setActiveTest(test.id);
                setReactionLabel(null);
              }}
              data-testid={`visi-test-${test.id}`}
            >
              {test.label}
            </button>
          ))}
        </div>
      </div>

      <div className="visi-picker-group">
        <div className="visi-picker-label">Shape</div>
        <div className="visi-picker-heads" role="radiogroup" aria-label="Face shape">
          {VISI_HEADS.map((head) => (
            <HeadTile
              key={head.id}
              head={head.id}
              label={head.label}
              selected={look.head === head.id}
              onSelect={() => updateLook({ head: head.id })}
            />
          ))}
        </div>
      </div>

      <div className="visi-picker-group">
        <div className="visi-picker-label">Colour glow</div>
        <div className="visi-picker-swatches" role="radiogroup" aria-label="Colour glow">
          {VISI_COLORS.map((color) => {
            const isAuto = color.id === 'auto';
            const swatchStyle = isAuto ? undefined : ({ '--swatch-tone': color.token } as CSSProperties);
            return (
              <button
                key={color.id}
                type="button"
                role="radio"
                aria-checked={look.color === color.id}
                aria-label={color.label}
                title={color.label}
                style={swatchStyle}
                className={`visi-picker-swatch ${isAuto ? 'visi-picker-swatch-auto' : ''} ${look.color === color.id ? 'active' : ''}`}
                onClick={() => updateLook({ color: color.id })}
                data-testid={`visi-color-${color.id}`}
              />
            );
          })}
        </div>
      </div>

      <div className="visi-picker-group">
        <div className="visi-picker-label">Resting mood</div>
        <div className="visi-picker-chips" role="radiogroup" aria-label="Resting mood">
          {VISI_MOODS.map((mood) => (
            <button
              key={mood.id}
              type="button"
              role="radio"
              aria-checked={look.restingMood === mood.id}
              className={`visi-picker-chip ${look.restingMood === mood.id ? 'active' : ''}`}
              onClick={() => {
                updateLook({ restingMood: mood.id });
                setActiveTest(null);
              }}
              data-testid={`visi-mood-${mood.id}`}
            >
              {mood.label}
            </button>
          ))}
        </div>
      </div>

      <div className="visi-picker-group">
        <div className="visi-picker-label">Surface style</div>
        <div className="visi-picker-segmented" role="radiogroup" aria-label="Surface style">
          {VISI_SURFACES.map((surface) => (
            <button
              key={surface.id}
              type="button"
              role="radio"
              aria-checked={look.surface === surface.id}
              className={`visi-picker-seg-btn ${look.surface === surface.id ? 'active' : ''}`}
              onClick={() => updateLook({ surface: surface.id })}
              data-testid={`visi-surface-${surface.id}`}
            >
              {surface.label}
            </button>
          ))}
        </div>
      </div>

      <div className="visi-picker-group">
        <div className="visi-picker-label">Reaction style</div>
        <div className="visi-picker-segmented" role="radiogroup" aria-label="Reaction style">
          {VISI_REACTIONS.map((reaction) => (
            <button
              key={reaction.id}
              type="button"
              role="radio"
              aria-checked={look.reaction === reaction.id}
              className={`visi-picker-seg-btn ${look.reaction === reaction.id ? 'active' : ''}`}
              onClick={() => updateLook({ reaction: reaction.id })}
              data-testid={`visi-reaction-${reaction.id}`}
            >
              {reaction.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

function SavedVisiFacePicker({ coworkerId, coworkerName }: SavedVisiFacePickerProps) {
  const look = useVisiLook(coworkerId);
  return (
    <PickerControls
      coworkerId={coworkerId}
      coworkerName={coworkerName}
      look={look}
      onChange={(patch) => setVisiLook(coworkerId, patch)}
      onReset={() => resetVisiLook(coworkerId)}
    />
  );
}

function DraftVisiFacePicker({
  coworkerName,
  value,
  onChange,
  onReset,
}: DraftVisiFacePickerProps) {
  return (
    <PickerControls
      coworkerId={undefined}
      coworkerName={coworkerName}
      look={value}
      onChange={onChange}
      onReset={() => {
        onReset?.();
        if (!onReset) onChange(defaultVisiLook());
      }}
    />
  );
}

export function VisiFacePicker(props: VisiFacePickerProps) {
  return 'value' in props && props.value ? (
    <DraftVisiFacePicker {...props} />
  ) : (
    <SavedVisiFacePicker {...(props as SavedVisiFacePickerProps)} />
  );
}
