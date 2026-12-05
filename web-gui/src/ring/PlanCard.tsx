// Plan checklist with edit mode (RING-13): remove a pending step, edit a
// pending step's intent, change slot values of an unstarted instance.
// Save calls editPlan; a 409 shows the server message inline and leaves
// edit mode. Note: C3 defines no reorder field, so there are no move
// up/down buttons (reported in docs/status/ingest.md).
import { useEffect, useState } from 'react';
import { editPlan } from './ringClient';
import type { RingPlan } from './ringTypes';

function glyph(status: string): string {
  if (status === 'done') return '✓';
  if (status === 'running' || status === 'waiting_approval') return '…';
  if (status === 'failed' || status === 'denied') return '✕';
  if (status === 'skipped' || status === 'skipped_dry_run') return '–';
  return '○';
}
// Instance letter of a "<letter>.<step>" id, or null for loose "s<N>" steps.
function instanceOf(stepId: string): string | null {
  const m = /^([a-z])\./.exec(stepId);
  return m ? m[1] : null;
}

interface SlotField {
  letter: string;
  key: string;
  value: string;
}

/** Editable slot values come from the daemon's resolved per-instance slot
 * map (`plan.slots`, C3 CONTRACTS Plan fields): the keys ARE the recipe slot
 * names `set_slots` accepts, so no args-name guessing is needed (C3-14).
 * An instance is editable only while every one of its steps is still
 * pending; older daemons without `plan.slots` simply offer no fields. */
export function selfCheckPlanSlots(): { ok: boolean; diff: string } {
  const plan = {
    plan_id: 'pln_selfcheck',
    run_id: 'rr_selfcheck',
    revision: 1,
    source: 'planner',
    goal: 'g',
    pins: { source_root: [], dest_root: [], recipients: [] },
    steps: [
      { id: 'a.scan', recipe: 'file_organize', tool: 'search_files', title: 'Scan', agent: 'lead', effect: 'read', tier: 'none', args: { root: 'downloads:/' }, fill: [], status: 'pending' },
    ],
    slots: { a: { source: { value: 'downloads:/', slot_type: 'string', required: true } } },
  } as unknown as RingPlan;
  const fields = slotFields(plan);
  const ok = fields.length === 1 && fields[0].key === 'source' && fields[0].value === 'downloads:/';
  return { ok, diff: ok ? '' : `plan.slots fields failed: ${JSON.stringify(fields)}` };
}

export function slotFields(plan: RingPlan): SlotField[] {
  if (!plan.slots) return [];
  const started = new Set<string>();
  plan.steps.forEach((s) => {
    const letter = instanceOf(s.id);
    if (letter && s.status !== 'pending') started.add(letter);
  });
  const out: SlotField[] = [];
  for (const [letter, slots] of Object.entries(plan.slots)) {
    if (started.has(letter)) continue;
    for (const [key, info] of Object.entries(slots)) {
      out.push({
        letter,
        key,
        value: info.value == null ? '' : String(info.value),
      });
    }
  }
  return out;
}

export function PlanCard({
  plan,
  agent_names,
  editable,
  collapsed,
  run_id,
  canEdit,
  onEditableChange,
}: {
  plan: RingPlan;
  agent_names: Record<string, string>;
  editable: boolean;
  collapsed?: boolean;
  run_id: string | null;
  canEdit: boolean;
  onEditableChange: (v: boolean) => void;
}) {
  const [focusIdx, setFocusIdx] = useState(0);
  const [removed, setRemoved] = useState<Set<string>>(new Set());
  const [intents, setIntents] = useState<Record<string, string>>({});
  const [slots, setSlots] = useState<Record<string, string>>({});
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const done = plan.steps.filter((s) => s.status === 'done').length;
  const editing = editable && canEdit && run_id !== null && !collapsed;

  // Fresh draft whenever an edit session starts or a new revision lands.
  useEffect(() => {
    setRemoved(new Set());
    setIntents({});
    setSlots({});
    if (editing) setSaveError(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editing, plan.plan_id, plan.revision]);

  if (collapsed) {
    return (
      <div className="ring-card ring-plan" aria-label={`Plan: ${done} of ${plan.steps.length} steps done`}>
        <div className="ring-card-title">PLAN · {done}/{plan.steps.length} ✓</div>
      </div>
    );
  }

  const fields = slotFields(plan);

  const save = async () => {
    if (!run_id || saving) return;
    const remove_steps = plan.steps.filter((s) => removed.has(s.id)).map((s) => s.id);
    const set_intent: Record<string, string> = {};
    for (const [id, v] of Object.entries(intents)) {
      const step = plan.steps.find((s) => s.id === id);
      if (step && v !== step.title) set_intent[id] = v;
    }
    const set_slots: Record<string, Record<string, string>> = {};
    for (const f of fields) {
      const k = `${f.letter}:${f.key}`;
      if (k in slots && slots[k] !== f.value) {
        (set_slots[f.letter] ??= {})[f.key] = slots[k];
      }
    }
    setSaving(true);
    try {
      await editPlan(run_id, { remove_steps, set_intent, set_slots });
      onEditableChange(false);
    } catch (err) {
      setSaveError(err instanceof Error ? err.message : 'The plan edit failed.');
      onEditableChange(false);
    } finally {
      setSaving(false);
    }
  };

  const removeStep = (id: string) => {
    setRemoved((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <div className="ring-card ring-plan" aria-label={`Plan: ${done} of ${plan.steps.length} steps done`}>
      <div className="ring-card-title">
        PLAN · {done}/{plan.steps.length}
        {canEdit && run_id && !editing && (
          <button type="button" onClick={() => onEditableChange(true)} className="ring-btn ring-plan-edit-btn">
            Edit
          </button>
        )}
      </div>
      {saveError && (
        <div role="alert" className="ring-error">
          {saveError}
        </div>
      )}
      {editing ? (
        <div
          role="form"
          aria-label="Edit plan"
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              e.preventDefault();
              // Don't let the overlay's window-level Esc-to-hide see this.
              e.stopPropagation();
              onEditableChange(false);
            } else if (e.key === 'Enter' && e.ctrlKey) {
              e.preventDefault();
              void save();
            } else if (e.key === 'Delete') {
              // Delete inside a text field edits text; it must not remove
              // the enclosing step (C4-02).
              const tgt = e.target as HTMLElement;
              if (tgt.closest('input, textarea, select, [contenteditable="true"]')) return;
              const li = (e.target as HTMLElement).closest('[data-step-id]');
              const id = li?.getAttribute('data-step-id');
              const step = plan.steps.find((s) => s.id === id);
              if (id && step && step.status === 'pending') {
                e.preventDefault();
                removeStep(id);
              }
            }
          }}
        >
          <ul role="list" className="ring-plan-list" aria-label="Plan steps">
            {plan.steps.map((s, i) => {
              const needsYou = s.tier === 'confirm' || s.tier === 'strict';
              const agent = s.agent && s.agent !== 'lead' ? (agent_names[s.agent] ?? s.agent) : null;
              const gone = removed.has(s.id);
              return (
                <li key={s.id} data-step-id={s.id} className="ring-plan-step" aria-label={`Step ${i + 1} of ${plan.steps.length}, ${s.title}, ${s.status}`}>
                  <span aria-hidden="true" className="ring-plan-glyph">
                    {glyph(gone ? 'skipped' : s.status)}
                  </span>
                  {s.status === 'pending' ? (
                    <>
                      <input
                        type="text"
                        value={gone ? intents[s.id] ?? s.title : (intents[s.id] ?? s.title)}
                        onChange={(e) => setIntents((prev) => ({ ...prev, [s.id]: e.target.value }))}
                        aria-label={`Intent of step ${i + 1}`}
                        className="ring-plan-intent"
                        disabled={gone}
                      />
                      <button
                        type="button"
                        onClick={() => removeStep(s.id)}
                        aria-label={gone ? `Keep step ${i + 1}` : `Remove step ${i + 1}`}
                        title={gone ? 'Keep' : 'Remove'}
                        className="ring-btn ring-plan-remove"
                      >
                        {gone ? '↩' : '×'}
                      </button>
                    </>
                  ) : (
                    <span className="ring-plan-title">{s.title}</span>
                  )}
                  {needsYou && <span className="ring-needs-you">⚠ needs you</span>}
                  {agent && <span className="ring-plan-agent">↳ {agent}</span>}
                </li>
              );
            })}
          </ul>
          {fields.length > 0 && (
            <div className="ring-plan-slots">
              {fields.map((f) => (
                <label key={`${f.letter}:${f.key}`} className="ring-plan-slot-row">
                  <span className="ring-plan-slot-key">
                    {f.letter}.{f.key}
                  </span>
                  <input
                    type="text"
                    value={slots[`${f.letter}:${f.key}`] ?? f.value}
                    onChange={(e) => setSlots((prev) => ({ ...prev, [`${f.letter}:${f.key}`]: e.target.value }))}
                    aria-label={`Slot ${f.letter}.${f.key}`}
                    className="ring-plan-slot-input"
                  />
                </label>
              ))}
            </div>
          )}
          <div className="ring-plan-edit-btns">
            <button type="button" onClick={() => onEditableChange(false)} className="ring-btn" disabled={saving}>
              Cancel edit
            </button>
            <button type="button" onClick={() => void save()} className="ring-btn ring-btn-primary" disabled={saving}>
              Save
            </button>
          </div>
        </div>
      ) : (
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
      )}
    </div>
  );
}
