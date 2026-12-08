// DESIGN.md D2 & D3: Floating Pill Island (36px black glass, top-centre)
// Shared collapsed status surface for both desktop shell and hotkey overlay.
// Hidden when completely idle; shown when a coworker is working, approvals wait,
// or a routine left an update.
import React from 'react';
import { CoworkerAvatar } from './CoworkerAvatar';
import type { AvatarGlyph } from './ringTypes';

export interface FloatingIslandProps {
  workingCoworker?: {
    id: string;
    name: string;
    initials: string;
    color?: string;
    glyph?: AvatarGlyph;
    stepLabel?: string;
  } | null;
  needsYouCount?: number;
  routineUpdates?: number;
  onActivate?: () => void;
  className?: string;
}

export const FloatingIsland: React.FC<FloatingIslandProps> = ({
  workingCoworker = null,
  needsYouCount = 0,
  routineUpdates = 0,
  onActivate,
  className = '',
}) => {
  const hasActivity = Boolean(workingCoworker) || needsYouCount > 0 || routineUpdates > 0;
  if (!hasActivity) return null;

  return (
    <button
      type="button"
      className={`cw-island ${className}`.trim()}
      onClick={onActivate}
      data-testid="floating-island"
      title={
        workingCoworker
          ? `Switch to ${workingCoworker.name}`
          : needsYouCount > 0
            ? 'Review waiting items'
            : 'Open routine updates'
      }
    >
      {workingCoworker && (
        <span className="cw-island-seg">
          <CoworkerAvatar
            name={workingCoworker.name}
            initials={workingCoworker.initials}
            color={workingCoworker.color}
            glyph={workingCoworker.glyph}
            size={20}
            working
          />
          <span className="cw-island-spinner" aria-hidden="true" />
          <span className="cw-island-primary">
            {workingCoworker.name} · {workingCoworker.stepLabel || 'Working'}
          </span>
        </span>
      )}

      {needsYouCount > 0 && (
        <span className="cw-island-seg cw-island-needs">
          <span className="cw-island-warn-dot" aria-hidden="true" />
          <span>{needsYouCount} need you</span>
        </span>
      )}

      {!workingCoworker && routineUpdates > 0 && (
        <span className="cw-island-seg">
          <span className="cw-island-ok-dot" aria-hidden="true" />
          <span>
            Routine ran · {routineUpdates} update{routineUpdates === 1 ? '' : 's'}
          </span>
        </span>
      )}
    </button>
  );
};
