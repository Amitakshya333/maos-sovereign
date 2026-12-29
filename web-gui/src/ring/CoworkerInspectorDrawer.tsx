// P1.2 Inspector Drawer: preserves StepFeed, Thinking, PlanCard, DelegationTree,
// and raw IDs / token usage / netmon for auditors and judges, tucked away from default chat.
import React from 'react';
import { Card } from '../components/kit';
import { DelegationTree } from './DelegationTree';
import { PlanCard } from './PlanCard';
import { StepFeed } from './StepFeed';
import type { RingViewState } from './ringReducer';
import type { RingContact } from './ringTypes';

export interface CoworkerInspectorDrawerProps {
  open: boolean;
  onClose: () => void;
  state: RingViewState;
  active: boolean;
  agentNames: Record<string, string>;
  availableRoots: string[];
  contacts: RingContact[];
  editable: boolean;
  onEditableChange: (v: boolean) => void;
  netmon: { text: string; ok: boolean } | null;
}

export const CoworkerInspectorDrawer: React.FC<CoworkerInspectorDrawerProps> = ({
  open,
  onClose,
  state,
  active,
  agentNames,
  availableRoots,
  contacts,
  editable,
  onEditableChange,
  netmon,
}) => {
  if (!open) return null;

  const effectiveUsage = state.usage ?? state.done?.usage;

  return (
    <aside
      className="cw-inspector-drawer"
      role="complementary"
      aria-label="Run Inspector"
      data-testid="coworker-inspector-drawer"
    >
      <div className="cw-inspector-head">
        <div>
          <div className="cw-inspector-title">Inspector</div>
          <div className="cw-inspector-ids font-mono">
            {state.thread_id ? `${state.thread_id} · ` : ''}
            {state.run_id ?? 'No run selected'}
          </div>
        </div>
        <button type="button" className="ring-btn" onClick={onClose} aria-label="Close Inspector">
          Close
        </button>
      </div>

      <div className="cw-inspector-body">
        {state.plan && (
          <PlanCard
            plan={state.plan}
            agent_names={agentNames}
            availableRoots={availableRoots}
            contacts={contacts}
            editable={editable}
            collapsed={false}
            run_id={state.run_id}
            canEdit={active}
            onEditableChange={onEditableChange}
          />
        )}

        <DelegationTree
          delegations={state.delegations}
          agent_names={agentNames}
          progress_by_agent={state.progress_by_agent}
          agent_thoughts={state.agent_thoughts}
          variant="tree"
          step_agent={state.step_agent}
          steps={state.plan?.steps}
          step_titles={state.step_titles}
          step_status={state.step_status}
        />

        <StepFeed
          feed={state.feed}
          thinking={state.thinking}
          live_text={state.live_text}
          live={active}
          live_draft={state.live_draft}
          live_verified={state.live_verified}
        />

        {(state.done || effectiveUsage || netmon) && (
          <Card className="cw-desk-card cw-inspector-meta" header={<span>PROVENANCE</span>}>
            <div className="cw-desk-card-body">
            {state.done?.model_used && (
              <div className="ring-muted">Model: {state.done.model_used}</div>
            )}
            {effectiveUsage && (
              <div className="ring-muted tabular">
                Tokens: {effectiveUsage.prompt_tokens} in / {effectiveUsage.completion_tokens} out
              </div>
            )}
            {state.done && (
              <div className="ring-muted tabular">
                Audit seq: {state.done.audit_seq} · Calls: {state.done.model_calls}
              </div>
            )}
            {netmon && (
              <div className={netmon.ok ? 'ring-muted' : 'ring-violation'}>
                Egress: {netmon.text}
              </div>
            )}
            </div>
          </Card>
        )}
      </div>
    </aside>
  );
};
