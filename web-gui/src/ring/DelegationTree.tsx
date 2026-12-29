// Expandable inline Agent Cards (strip/cards for overlay & workspace centre)
// and full hierarchical tree (workspace drawer).
import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Card, StatusDot } from '../components/kit';
import { MarkdownText } from '../components/MarkdownText';
import { AgentThoughtEntry, delegationElapsedSecs } from './ringReducer';
import type { DelegationPayload, RingPlanStep } from './ringTypes';

function stateTone(status: string): 'ok' | 'bad' | 'info' {
  if (status === 'finished') return 'ok';
  if (status === 'failed') return 'bad';
  return 'info';
}

function stepTone(status: string): 'ok' | 'bad' | 'info' | 'muted' {
  if (status === 'done') return 'ok';
  if (status === 'failed' || status === 'denied') return 'bad';
  if (status === 'pending' || status === 'skipped' || status === 'skipped_dry_run') return 'muted';
  return 'info';
}

function stateWord(status: string): string {
  if (status === 'finished') return 'finished';
  if (status === 'failed') return 'failed';
  return 'working';
}

interface TreeNode {
  key: string;
  level: number;
  delegation: DelegationPayload | null;
  children: TreeNode[];
}

function buildTree(delegations: DelegationPayload[]): TreeNode {
  const root: TreeNode = { key: 'lead', level: 1, delegation: null, children: [] };
  const byPath = new Map<string, TreeNode>([['lead', root]]);
  const sorted = [...delegations].sort((a, b) => a.agent_path.length - b.agent_path.length);
  for (const d of sorted) {
    const path = d.agent_path.length > 0 ? d.agent_path : ['lead', d.bot_id];
    const node: TreeNode = { key: `dg:${d.delegation_id}`, level: path.length, delegation: d, children: [] };
    const parentKey = path.slice(0, -1).join('/') || 'lead';
    const parent = byPath.get(parentKey) ?? root;
    parent.children.push(node);
    if (!byPath.has(path.join('/'))) byPath.set(path.join('/'), node);
  }
  return root;
}

function visibleNodes(root: TreeNode, expanded: Set<string>): TreeNode[] {
  const out: TreeNode[] = [];
  const walk = (n: TreeNode) => {
    out.push(n);
    if (n.key === 'lead' || expanded.has(n.key)) {
      for (const c of n.children) walk(c);
    }
  };
  walk(root);
  return out;
}

interface OwnedStep {
  id: string;
  title: string;
  status: string;
}

function collectNodeSteps(
  d: DelegationPayload,
  step_agent?: Record<string, string[]>,
  steps?: RingPlanStep[],
  step_titles?: Record<string, string>,
  step_status?: Record<string, string>,
): OwnedStep[] {
  if (!step_agent) return [];
  const want = d.agent_path.join('/');
  const out: OwnedStep[] = [];
  const seen = new Set<string>();
  for (const s of steps ?? []) {
    if ((step_agent[s.id] ?? ['lead']).join('/') !== want) continue;
    seen.add(s.id);
    out.push({ id: s.id, title: s.title, status: step_status?.[s.id] ?? s.status });
  }
  for (const [id, path] of Object.entries(step_agent)) {
    if (seen.has(id) || path.join('/') !== want) continue;
    seen.add(id);
    out.push({ id, title: step_titles?.[id] ?? id, status: step_status?.[id] ?? 'running' });
  }
  return out;
}

export function DelegationTree({
  delegations,
  agent_names,
  progress_by_agent,
  agent_thoughts = [],
  variant,
  step_agent,
  steps,
  step_titles,
  step_status,
}: {
  delegations: DelegationPayload[];
  agent_names: Record<string, string>;
  progress_by_agent: Record<string, string>;
  agent_thoughts?: AgentThoughtEntry[];
  variant: 'strip' | 'cards' | 'tree';
  step_agent?: Record<string, string[]>;
  steps?: RingPlanStep[];
  step_titles?: Record<string, string>;
  step_status?: Record<string, string>;
}) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [focusKey, setFocusKey] = useState<string>('lead');
  const seen = useRef<Set<string>>(new Set());

  const latestById = new Map<string, DelegationPayload>();
  for (const d of delegations) latestById.set(d.delegation_id, d);
  const unique = [...latestById.values()];

  useEffect(() => {
    setExpanded((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const d of unique) {
        const k = `dg:${d.delegation_id}`;
        if (!seen.current.has(k)) {
          seen.current.add(k);
          // Auto-expand live/latest cards cleanly.
          next.add(k);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [delegations]);

  if (unique.length === 0) return null;

  const toggle = (key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  // Expandable inline Agent Cards for both Overlay ('strip') and Workspace ('cards').
  if (variant === 'strip' || variant === 'cards') {
    return (
      <div className="ring-agent-cards" aria-label="Delegated agents">
        <div className="ring-card-title">AGENTS · {unique.length}</div>
        <div className="ring-agent-card-list">
          {unique.map((d) => {
            const key = `dg:${d.delegation_id}`;
            const isOpen = expanded.has(key);
            const name = agent_names[d.bot_id] ?? d.bot_id;
            const leaf = d.agent_path[d.agent_path.length - 1] ?? d.bot_id;
            const progress = progress_by_agent[leaf] ?? progress_by_agent[d.bot_id] ?? '';
            const elapsed = delegationElapsedSecs(d);
            const thoughts = agent_thoughts.filter((t) => t.delegation_id === d.delegation_id);
            const owned = collectNodeSteps(d, step_agent, steps, step_titles, step_status);
            const live = d.status === 'started';

            return (
              <Card key={d.delegation_id} className="cw-desk-card ring-agent-card">
                <button
                  type="button"
                  aria-expanded={isOpen}
                  className="ring-agent-card-head"
                  onClick={() => toggle(key)}
                >
                  <span className="ring-agent-card-left">
                    <span className="ring-tree-caret" aria-hidden="true">
                      {isOpen ? '▾' : '▸'}
                    </span>
                    <span className="role-tag">{name}</span>
                    <span className={live ? 'ring-agent-conn-live' : 'ring-tree-state'}>
                      <StatusDot tone={stateTone(d.status)} pulse={live} /> {stateWord(d.status)}
                    </span>
                  </span>
                  <span className="ring-agent-card-meta tabular">
                    {elapsed !== null && <span>{elapsed}s</span>}
                    {typeof d.tokens_used === 'number' && d.tokens_used > 0 && (
                      <span>{d.tokens_used} tok</span>
                    )}
                  </span>
                </button>
                {!isOpen && progress && (
                  <div className="ring-muted ring-agent-card-preview">{progress}</div>
                )}
                {isOpen && (
                  <div className="ring-agent-card-body">
                    <div className="ring-agent-task">{d.task}</div>
                    {thoughts.length > 0 && (
                      <ul className="ring-agent-thoughts" aria-label={`Thoughts of ${name}`}>
                        {thoughts.slice(-6).map((t, idx) => (
                          <li key={`${t.seq}-${idx}`}>
                            {t.step_title && <span className="ring-muted">[{t.step_title}] </span>}
                            <span>{t.text}</span>
                          </li>
                        ))}
                      </ul>
                    )}
                    {owned.length > 0 && (
                      <ul className="ring-tree-steps" aria-label={`Steps of ${name}`}>
                        {owned.map((s) => (
                          <li key={s.id}>
                            <StatusDot
                              tone={stepTone(s.status)}
                              pulse={s.status === 'running' || s.status === 'waiting_approval'}
                            />{' '}
                            {s.title}
                          </li>
                        ))}
                      </ul>
                    )}
                    {d.report && (
                      <div className="ring-tree-report">
                        <MarkdownText text={d.report.summary} />
                        {d.report.findings.map((f, i) => (
                          <div key={i} className="ring-tree-finding">
                            <span>{f.claim}</span>{' '}
                            <span className="ring-muted">({f.source})</span>
                          </div>
                        ))}
                        {d.report.remaining.map((r, i) => (
                          <div key={i} className="ring-muted">
                            Remaining: {r}
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </Card>
            );
          })}
        </div>
      </div>
    );
  }

  const root = buildTree(unique);
  const visible = visibleNodes(root, expanded);

  const focusNode = (container: HTMLElement, key: string) => {
    setFocusKey(key);
    (container.querySelector(`[data-node-key="${key}"]`) as HTMLElement | null)?.focus();
  };

  const renderNode = (n: TreeNode): ReactNode => {
    const d = n.delegation;
    const name = d ? (agent_names[d.bot_id] ?? d.bot_id) : 'lead';
    const elapsed = d ? delegationElapsedSecs(d) : null;
    const isOpen = n.key === 'lead' || expanded.has(n.key);
    const kids = n.children.map(renderNode);
    const owned = d ? collectNodeSteps(d, step_agent, steps, step_titles, step_status) : [];
    const thoughts = d ? agent_thoughts.filter((t) => t.delegation_id === d.delegation_id) : [];

    return (
      <div
        key={n.key}
        role="treeitem"
        aria-level={n.level}
        aria-expanded={n.children.length > 0 || owned.length > 0 || thoughts.length > 0 || !!d?.report ? isOpen : undefined}
        aria-label={d ? `${name}, ${stateWord(d.status)}` : 'lead'}
        data-node-key={n.key}
        tabIndex={n.key === focusKey ? 0 : -1}
        className="ring-tree-node"
        onFocus={() => setFocusKey(n.key)}
      >
        <button
          type="button"
          className="ring-tree-row"
          onClick={() => {
            setFocusKey(n.key);
            if (n.key !== 'lead') toggle(n.key);
          }}
          aria-hidden="true"
          tabIndex={-1}
        >
          <span className="ring-tree-caret">{n.key === 'lead' ? '' : isOpen ? '▾' : '▸'}</span>
          <span className="ring-tree-name">{name}</span>{' '}
          {d && (
            <>
              <span className="ring-tree-state">
                <StatusDot tone={stateTone(d.status)} pulse={d.status === 'started'} /> {stateWord(d.status)}
              </span>
              {elapsed !== null && <span className="ring-muted"> · {elapsed} s</span>}
              {typeof d.tokens_used === 'number' && <span className="ring-muted"> · {d.tokens_used} tokens</span>}
            </>
          )}
        </button>
        {isOpen && d && (
          <div className="ring-tree-detail">
            <div className="ring-tree-task">{d.task}</div>
            {thoughts.length > 0 && (
              <ul className="ring-agent-thoughts" aria-label={`Thoughts of ${name}`}>
                {thoughts.slice(-5).map((t, idx) => (
                  <li key={`${t.seq}-${idx}`}>{t.text}</li>
                ))}
              </ul>
            )}
            {owned.length > 0 && (
              <ul className="ring-tree-steps" aria-label={`Steps of ${name}`}>
                {owned.map((s) => (
                  <li key={s.id}>
                    <StatusDot
                      tone={stepTone(s.status)}
                      pulse={s.status === 'running' || s.status === 'waiting_approval'}
                    />{' '}
                    {s.title}
                  </li>
                ))}
              </ul>
            )}
            {d.report && (
              <div className="ring-tree-report">
                <MarkdownText text={d.report.summary} />
                {d.report.findings.map((f, i) => (
                  <div key={i} className="ring-tree-finding">
                    <span>{f.claim}</span>{' '}
                    <span className="ring-muted">({f.source})</span>
                  </div>
                ))}
                {d.report.remaining.map((r, i) => (
                  <div key={i} className="ring-muted">
                    Remaining: {r}
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
        {isOpen && kids.length > 0 && <div className="ring-tree-children">{kids}</div>}
      </div>
    );
  };

  return (
    <div aria-label="Delegated agents">
      <Card className="cw-desk-card ring-side-block" header={<span>DELEGATIONS</span>}>
      <div
        role="tree"
        aria-label="Delegation tree"
        className="ring-tree"
        onKeyDown={(e) => {
          const treeEl = e.currentTarget;
          const idx = visible.findIndex((n) => n.key === focusKey);
          const cur = visible[idx] ?? root;
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            const next = visible[Math.min(visible.length - 1, idx + 1)];
            if (next) focusNode(treeEl, next.key);
          } else if (e.key === 'ArrowUp') {
            e.preventDefault();
            const prev = visible[Math.max(0, idx - 1)];
            if (prev) focusNode(treeEl, prev.key);
          } else if (e.key === 'ArrowRight') {
            e.preventDefault();
            if (cur.key !== 'lead' && !expanded.has(cur.key)) {
              toggle(cur.key);
            } else if (cur.children.length > 0) {
              focusNode(treeEl, cur.children[0].key);
            }
          } else if (e.key === 'ArrowLeft') {
            e.preventDefault();
            if (cur.key !== 'lead' && expanded.has(cur.key)) {
              toggle(cur.key);
            } else if (cur.level > 1) {
              const parent = visible.slice(0, idx).reverse().find((n) => n.level < cur.level);
              if (parent) focusNode(treeEl, parent.key);
            }
          } else if (e.key === 'Enter' || e.key === ' ') {
            if (cur.key !== 'lead') {
              e.preventDefault();
              toggle(cur.key);
            }
          }
        }}
      >
        {renderNode(root)}
      </div>
      </Card>
    </div>
  );
}
