// Delegation strip for the overlay. variant="tree" (full workspace tree)
// arrives in RING-13 and renders nothing yet.
import type { DelegationPayload } from './ringTypes';

export function DelegationTree({
  delegations,
  agent_names,
  progress_by_agent,
  variant,
}: {
  delegations: DelegationPayload[];
  agent_names: Record<string, string>;
  progress_by_agent: Record<string, string>;
  variant: 'strip' | 'tree';
}) {
  if (variant === 'tree') return null;
  if (delegations.length === 0) return null;
  const latest = delegations[delegations.length - 1];
  const leaf = latest.agent_path[latest.agent_path.length - 1] ?? latest.bot_id;
  const name = agent_names[latest.bot_id] ?? latest.bot_id;
  const progress = progress_by_agent[leaf] ?? progress_by_agent[latest.bot_id] ?? '';
  const live = latest.status === 'started';
  return (
    <div className="ring-card ring-agents" aria-label="Delegated agents">
      <span className="ring-card-title">AGENTS</span>{' '}
      <span className={live ? 'ring-agent-conn-live' : 'ring-agent-conn'}>
        lead ─▶ {name}
      </span>{' '}
      {live ? '◉' : latest.status === 'finished' ? '✓' : '✗'}
      {progress && <span className="ring-muted"> {progress}</span>}
    </div>
  );
}
