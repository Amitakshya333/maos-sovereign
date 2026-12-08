// DESIGN.md D7: Clean placeholder views for Routines, Inbox, Library until CW-06 / CW-12.
// Zero industry words. Contrast-compliant flat surfaces on DESIGN.md D1 tokens.
import React from 'react';
import { useSession } from '../api/sessionStore';

export const RoutinesPlaceholderView: React.FC<{ onGoCoworkers: () => void }> = ({
  onGoCoworkers,
}) => (
  <div className="cw-d7-view" data-testid="routines-placeholder">
    <div className="cw-d7-card">
      <div className="cw-d7-ghost-cal" aria-hidden="true">
        {['Mon', 'Tue', 'Wed', 'Thu', 'Fri'].map((day, idx) => (
          <div key={day} className="cw-d7-cal-col">
            <span className="cw-d7-cal-day">{day}</span>
            {idx % 2 === 0 && <span className="cw-d7-cal-pill" />}
          </div>
        ))}
      </div>
      <h2 className="cw-d7-title">Set it once. Find it done.</h2>
      <p className="cw-d7-body">
        Coworkers keep their own schedule and leave a note each time.
      </p>
      <button type="button" className="cw-btn cw-btn-primary" onClick={onGoCoworkers}>
        Ask a coworker to set up a routine
      </button>
    </div>
  </div>
);

export const InboxPlaceholderView: React.FC<{ onGoCoworkers: () => void }> = ({
  onGoCoworkers,
}) => {
  const { pendingApprovals } = useSession();

  return (
    <div className="cw-d7-view" data-testid="inbox-placeholder">
      <div className="cw-d7-hero">
        <h2 className="cw-d7-hero-title">Hand it off. Come back to an answer.</h2>
        <p className="cw-d7-body">Waiting items and finished handoffs appear here.</p>
      </div>

      {pendingApprovals.length > 0 ? (
        <div className="cw-d7-list">
          <div className="cw-section-label">NEEDS YOU · {pendingApprovals.length}</div>
          {pendingApprovals.map((ap) => (
            <div key={ap.id} className="cw-d7-row">
              <div>
                <div className="cw-d7-row-title">{ap.tool.replace(/_/g, ' ')}</div>
                <div className="cw-d7-row-sub">Waiting for your decision in Coworkers</div>
              </div>
              <button type="button" className="cw-btn cw-btn-primary" onClick={onGoCoworkers}>
                Review
              </button>
            </div>
          ))}
        </div>
      ) : (
        <div className="cw-d7-card">
          <h3 className="cw-d7-title">Nothing needs you.</h3>
          <p className="cw-d7-body">Routine results and approvals land here.</p>
          <button type="button" className="cw-btn" onClick={onGoCoworkers}>
            Go to Coworkers
          </button>
        </div>
      )}
    </div>
  );
};

export const LibraryPlaceholderView: React.FC<{ onGoCoworkers: () => void }> = ({
  onGoCoworkers,
}) => (
  <div className="cw-d7-view" data-testid="library-placeholder">
    <div className="cw-d7-card">
      <h2 className="cw-d7-title">No files yet.</h2>
      <p className="cw-d7-body">
        Files you attach and files your coworkers make show up here.
      </p>
      <button type="button" className="cw-btn" onClick={onGoCoworkers}>
        Open Coworkers
      </button>
    </div>
  </div>
);
