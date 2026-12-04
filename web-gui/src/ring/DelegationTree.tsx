// Delegation strip (overlay) and full tree (workspace Side column).
import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { delegationElapsedSecs } from './ringReducer';
import type { DelegationPayload, RingPlanStep } from './ringTypes';

function stateGlyph(status: string): string {
  if (status === 'finished') return '✓';
  if (status === 'failed') return '✗';
  return '◉';
}

function stateWord(status: string): string {
  if (status === 'finished') return 'finished';
  if (status === 'failed') return 'failed';
  return 'working';
}

interface TreeNode {
  key: string;
  level: number;
  delegation: DelegationPayload | null; // null = lead root
  children: TreeNode[];
}

// Nest delegations by agent_path under an implicit lead root.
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
    // Later same-path delegations become siblings: only first claims the path.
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

export function DelegationTree({
  delegations,
  agent_names,
  progress_by_agent,
  variant,
  step_agent,
  steps,
  step_titles,
  step_status,
}: {
  delegations: DelegationPayload[];
  agent_names: Record<string, string>;
  progress_by_agent: Record<string, string>;
  variant: 'strip' | 'tree';
  step_agent?: Record<string, string[]>;
  steps?: RingPlanStep[];
  step_titles?: Record<string, string>;
  step_status?: Record<string, string>;
}) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [focusKey, setFocusKey] = useState<string>('lead');
  const seen = useRef<Set<string>>(new Set());

  // Snapshots list every delegation payload (started AND finished share one
  // id), on the daemon as well as the mock: collapse to latest per id.
  const latestById = new Map<string, DelegationPayload>();
  for (const d of delegations) latestById.set(d.delegation_id, d);
  const unique = [...latestById.values()];

  // Delegations arrive after mount: default new nodes to expanded, but never
  // re-expand a node the user collapsed.
  useEffect(() => {
    setExpanded((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const d of unique) {
        const k = `dg:${d.delegation_id}`;
        if (!seen.current.has(k)) {
          seen.current.add(k);
          next.add(k);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [delegations]);

  if (unique.length === 0) return null;

  if (variant === 'strip') {
    // The strip shows the latest event; the tree below uses `unique`.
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

  const root = buildTree(unique);
  const visible = visibleNodes(root, expanded);

  const toggle = (key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const focusNode = (container: HTMLElement, key: string) => {
    setFocusKey(key);
    (container.querySelector(`[data-node-key="${key}"]`) as HTMLElement | null)?.focus();
  };

  interface OwnedStep {
    id: string;
    title: string;
    status: string;
  }

  // Plan steps plus child steps the daemon reports with ids outside the plan.
  const nodeSteps = (d: DelegationPayload): OwnedStep[] => {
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
  };

  const stepGlyph = (status: string): string => {
    if (status === 'done') return '✓';
    if (status === 'pending') return '○';
    if (status === 'failed' || status === 'denied') return '✕';
    if (status === 'skipped' || status === 'skipped_dry_run') return '–';
    return '…';
  };

  const renderNode = (n: TreeNode): ReactNode => {
    const d = n.delegation;
    const name = d ? (agent_names[d.bot_id] ?? d.bot_id) : 'lead';
    const elapsed = d ? delegationElapsedSecs(d) : null;
    const isOpen = n.key === 'lead' || expanded.has(n.key);
    const kids = n.children.map(renderNode);
    const owned = d ? nodeSteps(d) : [];
    return (
      <div
        key={n.key}
        role="treeitem"
        aria-level={n.level}
        aria-expanded={n.children.length > 0 || owned.length > 0 || !!d?.report ? isOpen : undefined}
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
                {stateGlyph(d.status)} {stateWord(d.status)}
              </span>
              {elapsed !== null && <span className="ring-muted"> · {elapsed} s</span>}
              {typeof d.tokens_used === 'number' && <span className="ring-muted"> · {d.tokens_used} tokens</span>}
            </>
          )}
        </button>
        {isOpen && d && (
          <div className="ring-tree-detail">
            <div className="ring-tree-task">{d.task}</div>
            {owned.length > 0 && (
              <ul className="ring-tree-steps" aria-label={`Steps of ${name}`}>
                {owned.map((s) => (
                  <li key={s.id}>
                    <span aria-hidden="true">{stepGlyph(s.status)}</span> {s.title}
                  </li>
                ))}
              </ul>
            )}
            {d.report && (
              <div className="ring-tree-report">
                <div>{d.report.summary}</div>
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
    <div className="ring-card ring-delegations" aria-label="Delegation tree">
      <div className="ring-card-title">AGENTS</div>
      <div
        role="tree"
        aria-label="Delegated agents"
        className="ring-tree"
        onKeyDown={(e) => {
          // Drive off DOM focus (screen readers and programmatic focus move
          // it without touching focusKey); fall back to the roving key.
          const domKey = (document.activeElement as HTMLElement | null)?.closest?.('[data-node-key]')?.getAttribute('data-node-key');
          const key = (domKey && visible.some((n) => n.key === domKey) ? domKey : focusKey);
          if (key !== focusKey) setFocusKey(key);
          const idx = visible.findIndex((n) => n.key === key);
          const cur = visible[idx];
          if (!cur) return;
          const container = e.currentTarget;
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault();
            const d = e.key === 'ArrowDown' ? 1 : -1;
            const n = visible[(idx + d + visible.length) % visible.length];
            focusNode(container, n.key);
          } else if (e.key === 'Home') {
            e.preventDefault();
            focusNode(container, visible[0].key);
          } else if (e.key === 'End') {
            e.preventDefault();
            focusNode(container, visible[visible.length - 1].key);
          } else if (e.key === 'ArrowRight') {
            e.preventDefault();
            if (cur.key !== 'lead' && !expanded.has(cur.key)) toggle(cur.key);
            else if (cur.children.length > 0) focusNode(container, cur.children[0].key);
          } else if (e.key === 'ArrowLeft') {
            e.preventDefault();
            if (cur.key !== 'lead' && expanded.has(cur.key)) toggle(cur.key);
            else {
              const parent = visible
                .slice(0, idx)
                .reverse()
                .find((n) => n.level === cur.level - 1);
              if (parent) focusNode(container, parent.key);
            }
          } else if (e.key === 'Enter' || e.key === ' ') {
            e.preventDefault();
            if (cur.key !== 'lead') toggle(cur.key);
          }
        }}
      >
        {renderNode(root)}
      </div>
    </div>
  );
}
