// Plan checklist. Read-only in RING-05; edit mode arrives in RING-13
// behind the editable prop (Alt+P toggles it in the overlay).
import { useState } from 'react';
import type { RingPlan } from './ringTypes';

function glyph(status: string): string {
  if (status === 'done') return '✓';
  if (status === 'running' || status === 'waiting_approval') return '…';
  if (status === 'failed' || status === 'denied') return '✕';
  if (status === 'skipped' || status === 'skipped_dry_run') return '–';
  return '○';
}

export function PlanCard({
  plan,
  agent_names,
  editable,
  collapsed,
}: {
  plan: RingPlan;
  agent_names: Record<string, string>;
  editable: boolean;
  collapsed?: boolean;
}) {
  const [focusIdx, setFocusIdx] = useState(0);
  const done = plan.steps.filter((s) => s.status === 'done').length;
  void editable;

  if (collapsed) {
    return (
      <div className="ring-card ring-plan" aria-label={`Plan: ${done} of ${plan.steps.length} steps done`}>
        <div className="ring-card-title">PLAN · {done}/{plan.steps.length} ✓</div>
      </div>
    );
  }

  return (
    <div className="ring-card ring-plan" aria-label={`Plan: ${done} of ${plan.steps.length} steps done`}>
      <div className="ring-card-title">
        PLAN · {done}/{plan.steps.length}
      </div>
      <ul
        role="list"
        className="ring-plan-list"
        aria-label="Plan steps"
        onKeyDown={(e) => {
          if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
          e.preventDefault();
          const d = e.key === 'ArrowDown' ? 1 : -1;
          const n = (focusIdx + d + plan.steps.length) % plan.steps.length;
          setFocusIdx(n);
          (e.currentTarget.querySelector(`[data-step-idx="${n}"]`) as HTMLElement | null)?.focus();
        }}
      >
        {plan.steps.map((s, i) => {
          const needsYou = s.tier === 'confirm' || s.tier === 'strict';
          const agent = s.agent && s.agent !== 'lead' ? (agent_names[s.agent] ?? s.agent) : null;
          return (
            <li
              key={s.id}
              data-step-idx={i}
              tabIndex={i === focusIdx ? 0 : -1}
              className="ring-plan-step"
              aria-label={`Step ${i + 1} of ${plan.steps.length}, ${s.title}${needsYou ? ', needs your approval' : ''}, ${s.status}`}
            >
              <span aria-hidden="true" className="ring-plan-glyph">
                {glyph(s.status)}
              </span>
              <span className="ring-plan-title">{s.title}</span>
              {needsYou && <span className="ring-needs-you">⚠ needs you</span>}
              {agent && <span className="ring-plan-agent">↳ {agent}</span>}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
