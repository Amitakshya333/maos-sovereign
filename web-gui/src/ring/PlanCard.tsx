// Plan checklist with edit mode (RING-13 + CL-11): sanitized step titles
// (never leak raw {{slots.*}}), typed slot editors (vpath_dir/enum/contact),
// and step/intent editing.
import { useEffect, useState } from 'react';
import { Card, StatusDot } from '../components/kit';
import { editPlan } from './ringClient';
import type { RingContact, RingPlan, RingPlanSlotInfo } from './ringTypes';

function statusTone(status: string): 'ok' | 'info' | 'bad' | 'muted' {
  if (status === 'done') return 'ok';
  if (status === 'running' || status === 'waiting_approval') return 'info';
  if (status === 'failed' || status === 'denied') return 'bad';
  return 'muted';
}

function instanceOf(stepId: string): string | null {
  const m = /^([a-z])\./.exec(stepId);
  return m ? m[1] : null;
}

const SLOT_FRIENDLY_NAME: Record<string, string> = {
  source: 'source folder',
  dest: 'destination folder',
  to: 'recipient',
  cc: 'CC recipient',
  since: 'recent window',
  name_filter: 'file filter',
  archive: 'archive path',
  topic: 'topic',
};

// CL-11: ensure raw `{{slots.*}}` or dangling `since ` never leak into PlanCard titles.
export function humanizeStepTitle(title: string): string {
  if (!title.includes('{{')) {
    return title.replace(/\bsince\s*$/i, '(all dates)').trim();
  }
  const cleaned = title
    .replace(/\{\{\s*slots\.([A-Za-z0-9_]+)\s*\}\}/g, (_, name: string) => {
      return SLOT_FRIENDLY_NAME[name] ?? name.replace(/_/g, ' ');
    })
    .replace(/\{\{[^}]+\}\}/g, 'value');
  return cleaned.replace(/\s{2,}/g, ' ').trim();
}

interface SlotField {
  letter: string;
  key: string;
  value: string;
  info: RingPlanSlotInfo;
}

export function selfCheckPlanSlots(): { ok: boolean; diff: string } {
  const plan = {
    plan_id: 'pln_selfcheck',
    run_id: 'rr_selfcheck',
    revision: 1,
    source: 'planner',
    goal: 'g',
    pins: { source_root: [], dest_root: [], recipients: [] },
    steps: [
      { id: 'a.scan', recipe: 'file_organize', tool: 'search_files', title: 'Scan {{slots.source}}', agent: 'lead', effect: 'read', tier: 'none', args: { root: 'downloads:/' }, fill: [], status: 'pending' },
    ],
    slots: { a: { source: { value: 'downloads:/', slot_type: 'vpath_dir', required: true } } },
  } as unknown as RingPlan;
  const fields = slotFields(plan);
  const titleClean = humanizeStepTitle(plan.steps[0].title) === 'Scan source folder';
  const ok = fields.length === 1 && fields[0].key === 'source' && fields[0].value === 'downloads:/' && titleClean;
  return {
    ok,
    diff: ok ? '' : `plan.slots fields failed: ${JSON.stringify(fields)} titleClean=${titleClean}`,
  };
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
        info,
      });
    }
  }
  return out;
}

export function PlanCard({
  plan,
  agent_names,
  availableRoots = ['downloads', 'documents', 'desktop', 'workspace'],
  contacts = [],
  editable,
  collapsed,
  run_id,
  canEdit,
  onEditableChange,
}: {
  plan: RingPlan;
  agent_names: Record<string, string>;
  availableRoots?: string[];
  contacts?: RingContact[];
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

  useEffect(() => {
    setRemoved(new Set());
    setIntents({});
    setSlots({});
    if (editing) setSaveError(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editing, plan.plan_id, plan.revision]);

  if (collapsed) {
    return (
      <div aria-label={`Plan: ${done} of ${plan.steps.length} steps done`}>
        <Card className="cw-desk-card ring-plan" header={<span>PLAN · {done}/{plan.steps.length}</span>}>
          <span className="sr-only">{done} of {plan.steps.length} steps done</span>
        </Card>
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
      if (step && v !== humanizeStepTitle(step.title)) set_intent[id] = v;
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

  const renderSlotControl = (f: SlotField) => {
    const k = `${f.letter}:${f.key}`;
    const current = slots[k] ?? f.value;
    const setVal = (v: string) => setSlots((prev) => ({ ...prev, [k]: v }));

    if (f.info.slot_type === 'enum' && Array.isArray(f.info.values) && f.info.values.length > 0) {
      return (
        <select
          value={current}
          onChange={(e) => setVal(e.target.value)}
          aria-label={`Slot ${f.letter}.${f.key}`}
          className="ring-plan-slot-input"
        >
          {!f.info.required && <option value="">(none)</option>}
          {f.info.values.map((v) => (
            <option key={v} value={v}>
              {v}
            </option>
          ))}
        </select>
      );
    }

    if (f.info.slot_type === 'vpath_dir' && availableRoots.length > 0) {
      const rootChoices = availableRoots.map((r) => `${r}:/`);
      const listId = `ring-roots-${f.letter}-${f.key}`;
      return (
        <>
          <input
            type="text"
            list={listId}
            value={current}
            onChange={(e) => setVal(e.target.value)}
            aria-label={`Slot ${f.letter}.${f.key}`}
            placeholder="downloads:/"
            className="ring-plan-slot-input"
          />
          <datalist id={listId}>
            {rootChoices.map((rc) => (
              <option key={rc} value={rc} />
            ))}
          </datalist>
        </>
      );
    }

    if ((f.info.slot_type === 'contact' || f.key === 'to' || f.key === 'cc') && contacts.length > 0) {
      const listId = `ring-contacts-${f.letter}-${f.key}`;
      return (
        <>
          <input
            type="text"
            list={listId}
            value={current}
            onChange={(e) => setVal(e.target.value)}
            aria-label={`Slot ${f.letter}.${f.key}`}
            placeholder="Recipient name or email"
            className="ring-plan-slot-input"
          />
          <datalist id={listId}>
            {contacts.map((c) => (
              <option key={c.id} value={c.email}>
                {c.name} ({c.email})
              </option>
            ))}
          </datalist>
        </>
      );
    }

    return (
      <input
        type="text"
        value={current}
        onChange={(e) => setVal(e.target.value)}
        aria-label={`Slot ${f.letter}.${f.key}`}
        placeholder={f.info.description}
        className="ring-plan-slot-input"
      />
    );
  };

  return (
    <div aria-label={`Plan: ${done} of ${plan.steps.length} steps done`}>
      <Card
        className="cw-desk-card ring-plan"
        header={
          <>
            <span>PLAN · {done}/{plan.steps.length}</span>
            {canEdit && run_id && !editing && (
              <button type="button" onClick={() => onEditableChange(true)} className="ring-btn ring-plan-edit-btn">
                Edit
              </button>
            )}
          </>
        }
      >
      <div className="cw-desk-card-body">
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
              e.stopPropagation();
              onEditableChange(false);
            } else if (e.key === 'Enter' && e.ctrlKey) {
              e.preventDefault();
              void save();
            } else if (e.key === 'Delete') {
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
              const safeTitle = humanizeStepTitle(s.title);
              return (
                <li
                  key={s.id}
                  data-step-id={s.id}
                  className="ring-plan-step"
                  aria-label={`Step ${i + 1} of ${plan.steps.length}, ${safeTitle}, ${s.status}`}
                >
                  <span aria-hidden="true" className="ring-plan-glyph">
                    <StatusDot
                      tone={statusTone(gone ? 'skipped' : s.status)}
                      pulse={!gone && (s.status === 'running' || s.status === 'waiting_approval')}
                    />
                  </span>
                  {s.status === 'pending' ? (
                    <>
                      <input
                        type="text"
                        value={intents[s.id] ?? safeTitle}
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
                    <span className="ring-plan-title">{safeTitle}</span>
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
                <label key={`${f.letter}:${f.key}`} className="ring-plan-slot-row" title={f.info.description}>
                  <span className="ring-plan-slot-key">
                    {f.letter}.{f.key}
                  </span>
                  {renderSlotControl(f)}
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
            if (e.key === 'ArrowDown') {
              e.preventDefault();
              setFocusIdx((i) => Math.min(plan.steps.length - 1, i + 1));
            } else if (e.key === 'ArrowUp') {
              e.preventDefault();
              setFocusIdx((i) => Math.max(0, i - 1));
            }
          }}
        >
          {plan.steps.map((s, i) => {
            const needsYou = s.tier === 'confirm' || s.tier === 'strict';
            const agent = s.agent && s.agent !== 'lead' ? (agent_names[s.agent] ?? s.agent) : null;
            const safeTitle = humanizeStepTitle(s.title);
            return (
              <li
                key={s.id}
                tabIndex={i === focusIdx ? 0 : -1}
                className="ring-plan-step"
                aria-label={`Step ${i + 1} of ${plan.steps.length}, ${safeTitle}, ${s.status}`}
              >
                <span aria-hidden="true" className="ring-plan-glyph">
                  <StatusDot
                    tone={statusTone(s.status)}
                    pulse={s.status === 'running' || s.status === 'waiting_approval'}
                  />
                </span>
                <span className="ring-plan-title">{safeTitle}</span>
                {needsYou && <span className="ring-needs-you">⚠ needs you</span>}
                {agent && <span className="ring-plan-agent">↳ {agent}</span>}
              </li>
            );
          })}
        </ul>
      )}
      </div>
      </Card>
    </div>
  );
}
