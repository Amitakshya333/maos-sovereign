// Ring glyph. CSS animation, not SMIL, so prefers-reduced-motion applies.
import type { RingVisualState } from './ringReducer';

const LABEL: Record<RingVisualState, string> = {
  idle: 'Idle',
  thinking: 'Thinking',
  plan: 'Plan ready',
  running: 'Working',
  approval: 'Needs you',
  done: 'Done',
  partial: 'Stopped early',
  error: 'Failed',
  interrupted: 'Interrupted',
  disabled: 'Switched off',
};

export function RingMark({ state, size = 36 }: { state: RingVisualState; size?: number }) {
  const animated = state === 'thinking' || state === 'running';
  return (
    <span
      role="img"
      aria-label={'Ring: ' + LABEL[state]}
      data-state={state}
      className="ring-mark"
      style={{ width: size, height: size }}
    >
      <svg width={size} height={size} viewBox="0 0 44 44" aria-hidden="true" className="ring-mark-svg">
        <circle cx="22" cy="22" r="18" fill="none" strokeWidth="3" className="ring-mark-base" />
        {animated ? (
          <circle cx="22" cy="22" r="18" fill="none" strokeWidth="3" className="ring-mark-pulse" />
        ) : (
          <circle cx="22" cy="22" r="7" className="ring-mark-dot" />
        )}
      </svg>
    </span>
  );
}
