// Desk 48px Icon Rail (docs/gui/PLAN.md section 3.2).
// Top: 7 places (Coworkers, Code, Inbox, Routines, Mail, Library, System).
// Bottom: Settings (Ctrl+,) + BrandMark (opens sovereignty summary).
import React from 'react';
import type { ActiveView } from '../types';
import { BrandMark } from './BrandMark';
import { getPlaceForView, getVisiblePlaces, SETTINGS_PLACE } from './nav';

export interface IconRailProps {
  activeView: ActiveView;
  ringAvailable: boolean;
  codeAvailable: boolean;
  needsYouCount: number;
  onSelectView: (view: ActiveView) => void;
  onOpenSovereignty?: () => void;
}

export const IconRail: React.FC<IconRailProps> = ({
  activeView,
  ringAvailable,
  codeAvailable,
  needsYouCount,
  onSelectView,
  onOpenSovereignty,
}) => {
  const activePlace = getPlaceForView(activeView);
  const places = getVisiblePlaces(ringAvailable, codeAvailable);
  const settingsActive = activePlace.id === SETTINGS_PLACE.id;

  return (
    <nav
      className="cw-icon-rail"
      aria-label="Primary navigation"
      data-testid="icon-rail"
    >
      <div className="cw-rail-top">
        {places.map((place) => {
          const isActive = activePlace.id === place.id;
          return (
            <button
              key={place.id}
              type="button"
              className={`cw-rail-btn${isActive ? ' active' : ''}`}
              onClick={() => onSelectView(place.defaultView)}
              title={`${place.label} (${place.shortcut})`}
              aria-label={place.label}
              aria-current={isActive ? 'page' : undefined}
              data-testid={`activity-btn-${place.testId}`}
            >
              {place.icon}
              {place.id === 'inbox' && needsYouCount > 0 && (
                <span
                  className="cw-rail-badge tabular"
                  aria-label={`${needsYouCount} need you`}
                >
                  {needsYouCount}
                </span>
              )}
            </button>
          );
        })}
      </div>

      <div className="cw-rail-bottom">
        <button
          type="button"
          className={`cw-rail-btn${settingsActive ? ' active' : ''}`}
          onClick={() => onSelectView(SETTINGS_PLACE.defaultView)}
          title={`${SETTINGS_PLACE.label} (${SETTINGS_PLACE.shortcut})`}
          aria-label={SETTINGS_PLACE.label}
          aria-current={settingsActive ? 'page' : undefined}
          data-testid="rail-settings-btn"
        >
          {SETTINGS_PLACE.icon}
        </button>

        <button
          type="button"
          className="cw-rail-btn cw-rail-logo"
          onClick={onOpenSovereignty}
          title="MAOS Sovereign — view local security checks"
          aria-label="View sovereignty status"
        >
          <BrandMark size={18} />
        </button>
      </div>
    </nav>
  );
};
