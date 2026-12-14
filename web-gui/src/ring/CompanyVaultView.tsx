// PLAN P5.6 Company Vault Viewer (CONTRACTS.md 5.1, A2, A3):
// Scope-filtered file tree, Markdown w/ clickable [[wikilinks]], Backlinks pane (scoped),
// Tags & labels pane, interactive d3-force graph view, Daily notes calendar, KB search,
// and "Ask a coworker about this note". Zero hardcoded hex colors, zero industry words.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  forceCenter,
  forceCollide,
  forceLink,
  forceManyBody,
  forceSimulation,
  type SimulationLinkDatum,
  type SimulationNodeDatum,
} from 'd3-force';
import { ChevronRightIcon, SearchIcon } from '../components/icons';
import { MarkdownText } from '../components/MarkdownText';
import { useSession } from '../api/sessionStore';
import {
  getVaultBacklinks,
  getVaultCalendar,
  getVaultGraph,
  getVaultNote,
  getVaultTags,
  getVaultTree,
  searchVault,
} from './ringClient';
import type {
  VaultBacklinkRow,
  VaultCalendarDay,
  VaultGraphNode,
  VaultNoteResponse,
  VaultSearchHit,
  VaultTagRow,
  VaultTreeScope,
} from './ringTypes';

export interface CompanyVaultViewProps {
  onAskAboutNote: (notePath: string, title: string) => void;
}

function cleanBacklinkSnippet(raw: string): string {
  // R2-P7-07: keep identifier underscores literally visible.
  // The old strip set nuked snake_case (metrics/item_count_n -> metrics/itemcountn).
  // MarkdownText already guards snake_case (boundary-safe _..._ + code spans), so
  // only strip *, `, ~ emphasis markers and leave _ alone.
  return raw
    .replace(/\[\[([^\]|]+)\|([^\]]+)\]\]/g, '$2')
    .replace(/\[\[([^\]]+)\]\]/g, '$1')
    .replace(/\[\[(?:[^\]|]*\|)?([^\]]*)$/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/(^|\s)#{1,6}\s+/g, '$1')
    .replace(/(^|\s)[-*+]\s+/g, '$1')
    .replace(/[*`~]+/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

interface ForceNode extends SimulationNodeDatum {
  id: string;
  label: string;
  scope: string;
  kind: string;
  degree: number;
}

interface ForceEdge extends SimulationLinkDatum<ForceNode> {
  source: string | ForceNode;
  target: string | ForceNode;
  kind: string;
}

const SHORT_MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

function stripYamlFrontmatter(md: string): string {
  const m = /^---\r?\n[\s\S]*?\r?\n---\r?\n*/.exec(md);
  return m ? md.slice(m[0].length) : md;
}

// R2-P7-01: server-provided wikilink resolution (local helper type, no ringTypes change).
// Backend GET /api/vault/note returns `links` plus optional `resolved_links`.
// Resolved  -> keep [[target|label]] so openNote(target) never 404s.
// Unresolved (resolved === false) -> plain-text label, never a clickable 404 link.
type VaultNoteWithResolved = VaultNoteResponse & {
  resolved_links?: Array<{ raw: string; target: string | null; resolved: boolean }>;
};

function basenameOf(p: string): string {
  const clean = p.trim().replace(/^\.\//, '');
  const parts = clean.split('/');
  return parts[parts.length - 1] ?? clean;
}

function normalizeWikiRaw(raw: string): string {
  return raw.trim().replace(/^\.\//, '');
}

function applyResolvedWikilinks(md: string, note: VaultNoteWithResolved): string {
  const resolved = Array.isArray(note.resolved_links) ? note.resolved_links : null;
  const links = Array.isArray(note.links) ? note.links : [];
  const scopePrefix = (note.scope || '').trim();

  const findInLinks = (rawPath: string): string | null => {
    const withMd = rawPath.endsWith('.md') ? rawPath : `${rawPath}.md`;
    const candidates = new Set<string>([
      rawPath,
      withMd,
      ...(scopePrefix ? [`${scopePrefix}/${rawPath}`, `${scopePrefix}/${withMd}`] : []),
    ]);
    for (const l of links) {
      if (candidates.has(l)) return l;
      if (l.endsWith(`/${withMd}`)) return l;
    }
    return null;
  };

  return md.replace(
    /\[\[([^\]|]+?)(?:\|([^\]]*))?\]\]/g,
    (full: string, rawPart: string, aliasPart?: string) => {
      const rawPath = normalizeWikiRaw(String(rawPart ?? ''));
      if (!rawPath) return full;
      const label =
        (aliasPart ?? '').trim() || basenameOf(rawPath).replace(/\.md$/, '') || rawPath;

      if (resolved) {
        const hit = resolved.find(
          (r) =>
            normalizeWikiRaw(r.raw) === rawPath ||
            (r.target !== null && (r.target === rawPath || r.target === `${rawPath}.md`)),
        );
        if (hit) {
          if (hit.resolved && hit.target) return `[[${hit.target}|${label}]]`;
          return label;
        }
      }

      const fallback = findInLinks(rawPath);
      if (fallback) return `[[${fallback}|${label}]]`;
      return full;
    },
  );
}

function formatGraphNodeLabel(node: VaultGraphNode, maxChars = 22): string {
  const id = node.id || node.path || '';
  const rawLabel = node.label || node.title || id.split('/').pop()?.replace(/\.md$/, '') || id;
  if (node.kind === 'daily') {
    const m = /(\d{4})-(\d{2})-(\d{2})/.exec(`${id} ${rawLabel}`);
    if (m) {
      const monthName = SHORT_MONTHS[Number(m[2]) - 1] ?? m[2];
      return `Daily · ${monthName} ${m[3]}`;
    }
  }
  return rawLabel.length > maxChars ? `${rawLabel.slice(0, maxChars - 2)}…` : rawLabel;
}

const GRAPH_VB_W = 760;
const GRAPH_VB_H = 460;
const GRAPH_PAD_X = 24;
const GRAPH_PAD_Y = 24;

function VaultForceGraph({
  nodes,
  edges,
  activePath,
  onSelectNode,
}: {
  nodes: VaultGraphNode[];
  edges: Array<{ source: string; target: string; kind: string }>;
  activePath: string | null;
  onSelectNode: (path: string) => void;
}) {
  const [view, setView] = useState<{ x: number; y: number; k: number }>({ x: 0, y: 0, k: 1 });
  const [nodePositions, setNodePositions] = useState<Record<string, { x: number; y: number }>>({});
  const [svgWidth, setSvgWidth] = useState<number>(GRAPH_VB_W);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const panRef = useRef<{ startX: number; startY: number; baseX: number; baseY: number } | null>(null);
  const dragRef = useRef<{
    nodeId: string;
    startX: number;
    startY: number;
    origX: number;
    origY: number;
    moved: boolean;
  } | null>(null);
  const suppressClickRef = useRef<string | null>(null);

  const layout = useMemo(() => {
    if (nodes.length === 0) return { simNodes: [] as ForceNode[], simEdges: [] as ForceEdge[] };
    const cx = GRAPH_VB_W / 2;
    const cy = GRAPH_VB_H / 2;
    const simNodes: ForceNode[] = nodes.map((n, i) => {
      const id = n.id || n.path || '';
      const label = n.label || n.title || id.split('/').pop()?.replace(/\.md$/, '') || id;
      return {
        ...n,
        id,
        label,
        x: cx + Math.cos(i * 1.4) * 180,
        y: cy + Math.sin(i * 1.4) * 140,
      };
    });
    const nodeIds = new Set(simNodes.map((n) => n.id));
    const simEdges: ForceEdge[] = edges
      .filter((e) => nodeIds.has(e.source) && nodeIds.has(e.target))
      .map((e) => ({ source: e.source, target: e.target, kind: e.kind }));

    const sim = forceSimulation<ForceNode>(simNodes)
      .force(
        'link',
        forceLink<ForceNode, ForceEdge>(simEdges)
          .id((d) => d.id)
          .distance(185),
      )
      .force('charge', forceManyBody<ForceNode>().strength(-740))
      .force('center', forceCenter<ForceNode>(cx, cy))
      .force('collide', forceCollide<ForceNode>(88))
      .stop();

    sim.tick(240);
    for (const n of simNodes) {
      n.x = Math.max(108, Math.min(GRAPH_VB_W - 108, n.x ?? cx));
      n.y = Math.max(66, Math.min(GRAPH_VB_H - 66, n.y ?? cy));
    }
    return { simNodes, simEdges };
  }, [nodes, edges]);

  useEffect(() => {
    setNodePositions({});
  }, [layout]);

  useEffect(() => {
    const el = svgRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.12 : 1 / 1.12;
      setView((v) => {
        const nextK = Math.max(0.4, Math.min(3.5, Number((v.k * factor).toFixed(3))));
        if (nextK === v.k) return v;
        const rect = el.getBoundingClientRect();
        if (rect.width > 0 && rect.height > 0) {
          const scaleFit = Math.min(rect.width / GRAPH_VB_W, rect.height / GRAPH_VB_H) || 1;
          const offsetX = (rect.width - GRAPH_VB_W * scaleFit) / 2;
          const offsetY = (rect.height - GRAPH_VB_H * scaleFit) / 2;
          const svgX = (e.clientX - rect.left - offsetX) / scaleFit;
          const svgY = (e.clientY - rect.top - offsetY) / scaleFit;
          const ratio = nextK / v.k;
          return {
            k: nextK,
            x: svgX - (svgX - v.x) * ratio,
            y: svgY - (svgY - v.y) * ratio,
          };
        }
        return { ...v, k: nextK };
      });
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [layout.simNodes.length]);

  useEffect(() => {
    const el = svgRef.current;
    if (!el) return;
    const measure = () => {
      const w = el.getBoundingClientRect().width;
      if (w > 0) setSvgWidth(w);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      const w = entries[0]?.contentRect.width ?? el.getBoundingClientRect().width;
      if (w > 0) setSvgWidth(w);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [layout.simNodes.length]);

  const isCompactSvg = svgWidth > 0 && svgWidth < 520;
  const nodeScale = isCompactSvg ? Math.min(1.5, Math.max(1.3, 520 / svgWidth)) : 1;
  const textScale = isCompactSvg ? Math.min(1.55, Math.max(1.35, 1.45)) : 1;
  const compactFontSize = isCompactSvg ? Math.round(11 * textScale * 10) / 10 : undefined;

  const zoomBy = (factor: number) => {
    const cx = GRAPH_VB_W / 2;
    const cy = GRAPH_VB_H / 2;
    setView((v) => {
      const nextK = Math.max(0.4, Math.min(3.5, Number((v.k * factor).toFixed(3))));
      if (nextK === v.k) return v;
      const ratio = nextK / v.k;
      return {
        k: nextK,
        x: cx - (cx - v.x) * ratio,
        y: cy - (cy - v.y) * ratio,
      };
    });
  };

  if (layout.simNodes.length === 0) {
    return (
      <div className="cw-d7-inline-empty">
        <div className="cw-d7-title">No linked notes in this scope yet</div>
        <p className="cw-d7-body">Notes connected by wikilinks appear here once built.</p>
      </div>
    );
  }

  return (
    <div className="cw-vault-graph-wrap" data-testid="vault-graph">
      <div className="cw-vault-graph-tools">
        <button
          type="button"
          className="cw-mini-btn"
          data-testid="vault-graph-zoom-in"
          aria-label="Zoom graph in"
          title="Zoom in"
          onClick={() => zoomBy(1.25)}
        >
          +
        </button>
        <button
          type="button"
          className="cw-mini-btn"
          data-testid="vault-graph-zoom-out"
          aria-label="Zoom graph out"
          title="Zoom out"
          onClick={() => zoomBy(1 / 1.25)}
        >
          -
        </button>
        <button
          type="button"
          className="cw-mini-btn"
          data-testid="vault-graph-reset"
          aria-label="Reset graph view"
          onClick={() => {
            setView({ x: 0, y: 0, k: 1 });
            setNodePositions({});
          }}
        >
          Reset
        </button>
        <span className="cw-mem-quote tabular" style={{ alignSelf: 'center', marginLeft: 'auto', paddingRight: 'var(--space-8)' }}>
          {Math.round(view.k * 100)}%
        </span>
      </div>
      <svg
        ref={svgRef}
        viewBox={`0 0 ${GRAPH_VB_W} ${GRAPH_VB_H}`}
        className="cw-vault-svg"
        role="img"
        aria-label="Company vault note graph"
        onPointerDown={(e) => {
          panRef.current = { startX: e.clientX, startY: e.clientY, baseX: view.x, baseY: view.y };
          e.currentTarget.setPointerCapture(e.pointerId);
        }}
        onPointerMove={(e) => {
          const pan = panRef.current;
          if (!pan) return;
          const rect = svgRef.current?.getBoundingClientRect();
          const scaleFit =
            rect && rect.width > 0 && rect.height > 0
              ? Math.min(rect.width / GRAPH_VB_W, rect.height / GRAPH_VB_H) || 1
              : 1;
          setView((v) => ({
            ...v,
            x: pan.baseX + (e.clientX - pan.startX) / scaleFit,
            y: pan.baseY + (e.clientY - pan.startY) / scaleFit,
          }));
        }}
        onPointerUp={(e) => {
          panRef.current = null;
          if (e.currentTarget.hasPointerCapture(e.pointerId)) {
            e.currentTarget.releasePointerCapture(e.pointerId);
          }
        }}
        onPointerCancel={() => {
          panRef.current = null;
        }}
      >
        <g transform={`translate(${view.x}, ${view.y}) scale(${view.k})`}>
        {layout.simEdges.map((edge, idx) => {
          const s = edge.source as ForceNode;
          const t = edge.target as ForceNode;
          const sPos = nodePositions[s.id] ?? { x: s.x, y: s.y };
          const tPos = nodePositions[t.id] ?? { x: t.x, y: t.y };
          if (typeof sPos.x !== 'number' || typeof sPos.y !== 'number' || typeof tPos.x !== 'number' || typeof tPos.y !== 'number') {
            return null;
          }
          const isConnected = activePath && (s.id === activePath || t.id === activePath);
          return (
            <line
              key={idx}
              x1={sPos.x}
              y1={sPos.y}
              x2={tPos.x}
              y2={tPos.y}
              className={isConnected ? 'cw-graph-edge active' : 'cw-graph-edge'}
            />
          );
        })}

        {layout.simNodes.map((node) => {
          const pos = nodePositions[node.id] ?? { x: node.x ?? GRAPH_VB_W / 2, y: node.y ?? GRAPH_VB_H / 2 };
          const x = pos.x;
          const y = pos.y;
          const isSelected = node.id === activePath;
          const r = (10 + Math.min(7, node.degree * 2)) * nodeScale;
          const shortLabel = formatGraphNodeLabel(node, isCompactSvg ? 14 : 22);
          const pillW = Math.max(64 * textScale, shortLabel.length * (6.8 * textScale) + 16 * textScale);
          const pillH = Math.round(20 * textScale);
          const pillAscent = Math.round(14 * textScale);
          const pillDescent = pillH - pillAscent;
          const padX = 6 * textScale;
          const labelGap = 8 * nodeScale;
          const centerGap = 4 * nodeScale;
          const dx = x - GRAPH_VB_W / 2;
          const dy = y - GRAPH_VB_H / 2;
          const rightFits = x + r + labelGap + pillW <= GRAPH_VB_W - GRAPH_PAD_X;
          const leftFits = x - (r + labelGap) - pillW >= GRAPH_PAD_X;
          let placement: 'left' | 'right' | 'center';
          if (Math.abs(dx) < 24) {
            placement = 'center';
          } else if (dx >= 0) {
            placement = rightFits ? 'right' : leftFits ? 'left' : 'center';
          } else {
            placement = leftFits ? 'left' : rightFits ? 'right' : 'center';
          }
          const lx = placement === 'right' ? r + labelGap : placement === 'left' ? -(r + labelGap) : 0;
          const belowLy = r + centerGap + pillAscent;
          const aboveLy = -(r + centerGap + pillDescent);
          let ly = placement === 'center' ? (dy >= 0 ? belowLy : aboveLy) : Math.round(4 * textScale);
          if (placement === 'center' && y + ly + pillDescent > GRAPH_VB_H - GRAPH_PAD_Y) ly = aboveLy;
          if (placement === 'center' && y + ly - pillAscent < GRAPH_PAD_Y) ly = belowLy;
          const anchor = placement === 'right' ? 'start' : placement === 'left' ? 'end' : 'middle';
          let rectX =
            anchor === 'start' ? lx - padX : anchor === 'end' ? lx - pillW + padX : -pillW / 2;
          if (x + rectX < GRAPH_PAD_X) rectX = GRAPH_PAD_X - x;
          if (x + rectX + pillW > GRAPH_VB_W - GRAPH_PAD_X) {
            rectX = GRAPH_VB_W - GRAPH_PAD_X - pillW - x;
          }
          let rectY = ly - pillAscent;
          if (y + rectY < GRAPH_PAD_Y) {
            rectY = GRAPH_PAD_Y - y;
            ly = rectY + pillAscent;
          }
          if (y + rectY + pillH > GRAPH_VB_H - GRAPH_PAD_Y) {
            rectY = GRAPH_VB_H - GRAPH_PAD_Y - pillH - y;
            ly = rectY + pillAscent;
          }
          const textX =
            anchor === 'start'
              ? rectX + padX
              : anchor === 'end'
                ? rectX + pillW - padX
                : rectX + pillW / 2;

          return (
            <g
              key={node.id}
              transform={`translate(${x}, ${y})`}
              className={`cw-graph-node ${isSelected ? 'active' : ''}`}
              role="button"
              tabIndex={0}
              aria-label={`Open ${node.label} (${node.scope})`}
              onPointerDown={(e) => {
                e.stopPropagation();
                dragRef.current = {
                  nodeId: node.id,
                  startX: e.clientX,
                  startY: e.clientY,
                  origX: x,
                  origY: y,
                  moved: false,
                };
                e.currentTarget.setPointerCapture(e.pointerId);
              }}
              onPointerMove={(e) => {
                const drag = dragRef.current;
                if (!drag || drag.nodeId !== node.id) return;
                const dxClient = e.clientX - drag.startX;
                const dyClient = e.clientY - drag.startY;
                if (!drag.moved && Math.hypot(dxClient, dyClient) > 4) {
                  drag.moved = true;
                }
                if (!drag.moved) return;
                const rect = svgRef.current?.getBoundingClientRect();
                const scaleFit =
                  rect && rect.width > 0 && rect.height > 0
                    ? Math.min(rect.width / GRAPH_VB_W, rect.height / GRAPH_VB_H) || 1
                    : 1;
                const factor = 1 / (scaleFit * view.k);
                const clampPad = Math.max(16, Math.ceil(r));
                const nextX = Math.max(
                  GRAPH_PAD_X + clampPad,
                  Math.min(GRAPH_VB_W - GRAPH_PAD_X - clampPad, drag.origX + dxClient * factor),
                );
                const nextY = Math.max(
                  GRAPH_PAD_Y + clampPad,
                  Math.min(GRAPH_VB_H - GRAPH_PAD_Y - clampPad, drag.origY + dyClient * factor),
                );
                setNodePositions((prev) => ({ ...prev, [node.id]: { x: nextX, y: nextY } }));
              }}
              onPointerUp={(e) => {
                const drag = dragRef.current;
                if (drag && drag.nodeId === node.id) {
                  if (drag.moved) suppressClickRef.current = node.id;
                  dragRef.current = null;
                }
                if (e.currentTarget.hasPointerCapture(e.pointerId)) {
                  e.currentTarget.releasePointerCapture(e.pointerId);
                }
              }}
              onPointerCancel={() => {
                dragRef.current = null;
              }}
              onClick={(e) => {
                e.stopPropagation();
                if (suppressClickRef.current === node.id) {
                  suppressClickRef.current = null;
                  return;
                }
                onSelectNode(node.id);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  onSelectNode(node.id);
                }
              }}
            >
              <title>{`${node.label} (${node.scope})`}</title>
              {isSelected && (
                <circle
                  r={r + 5 * nodeScale}
                  fill="none"
                  stroke="var(--accent)"
                  strokeWidth={1.5 * nodeScale}
                  opacity={0.45}
                />
              )}
              <circle r={r} className={`cw-graph-circle cw-scope-${node.kind}`} />
              <rect x={rectX} y={rectY} width={pillW} height={pillH} rx={6 * textScale} className="cw-graph-halo" />
              <text
                x={textX}
                y={ly}
                textAnchor={anchor}
                className="cw-graph-label"
                style={compactFontSize ? { fontSize: `${compactFontSize}px` } : undefined}
              >
                {shortLabel}
              </text>
            </g>
          );
        })}
        </g>
      </svg>
    </div>
  );
}

export const CompanyVaultView: React.FC<CompanyVaultViewProps> = ({ onAskAboutNote }) => {
  const { token, authNeeded } = useSession();
  const [scopeFilter, setScopeFilter] = useState<string>('');
  const [sideTab, setSideTab] = useState<'notes' | 'calendar' | 'tags' | 'search'>('notes');
  const [centerMode, setCenterMode] = useState<'note' | 'graph'>('note');

  const [treeScopes, setTreeScopes] = useState<VaultTreeScope[]>([]);
  const [activeNote, setActiveNote] = useState<VaultNoteResponse | null>(null);
  const [backlinks, setBacklinks] = useState<VaultBacklinkRow[]>([]);
  const [tags, setTags] = useState<VaultTagRow[]>([]);
  const [selectedTag, setSelectedTag] = useState<string | null>(null);
  const [graphData, setGraphData] = useState<{ nodes: VaultGraphNode[]; edges: Array<{ source: string; target: string; kind: string }> }>({
    nodes: [],
    edges: [],
  });
  const [calendarMonth, setCalendarMonth] = useState<string>(() => new Date().toISOString().slice(0, 7));
  const [calendarDays, setCalendarDays] = useState<VaultCalendarDay[]>([]);
  const [searchQ, setSearchQ] = useState('');
  const [searching, setSearching] = useState(false);
  const [searched, setSearched] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [backlinksError, setBacklinksError] = useState<string | null>(null);
  const [searchHits, setSearchHits] = useState<VaultSearchHit[]>([]);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const openNote = useCallback(async (notePath: string) => {
    setErrorMsg(null);
    setBacklinksError(null);
    try {
      const [noteRes, blRes] = await Promise.all([
        getVaultNote(notePath),
        getVaultBacklinks(notePath).catch((err: unknown) => {
          setBacklinksError(err instanceof Error ? err.message : 'Backlinks unavailable.');
          return [] as VaultBacklinkRow[];
        }),
      ]);
      setActiveNote(noteRes);
      setBacklinks(blRes);
      setCenterMode('note');
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Note is unavailable for your scope.');
    }
  }, []);

  const loadVaultWorkspace = useCallback(async (scopeVal: string, monthVal: string) => {
    setErrorMsg(null);
    try {
      const [treeRes, tagRes, graphRes, calRes] = await Promise.all([
        getVaultTree(scopeVal || undefined),
        getVaultTags(scopeVal || undefined),
        getVaultGraph(scopeVal || undefined),
        getVaultCalendar(monthVal, scopeVal || undefined),
      ]);
      setTreeScopes(treeRes);
      setTags(tagRes);
      setGraphData(graphRes);
      setCalendarDays(calRes.days);
      const firstPath = treeRes[0]?.nodes[0]?.path;
      if (firstPath) {
        await openNote(firstPath);
      } else {
        setActiveNote(null);
        setBacklinks([]);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Unable to load company vault.');
    }
  }, [openNote]);

  useEffect(() => {
    if (authNeeded || !token) return;
    void loadVaultWorkspace(scopeFilter, calendarMonth);
  }, [authNeeded, token, scopeFilter, calendarMonth, loadVaultWorkspace]);

  const runSearch = useCallback(
    async (q: string) => {
      setSearching(true);
      setSearchError(null);
      try {
        const hits = await searchVault(q, scopeFilter || undefined, 25);
        setSearchHits(hits);
        setSearched(true);
      } catch (err) {
        setSearchError(err instanceof Error ? err.message : 'Vault search failed.');
        setSearchHits([]);
        setSearched(true);
      } finally {
        setSearching(false);
      }
    },
    [scopeFilter],
  );

  const handleSearch = async (e: React.FormEvent) => {
    e.preventDefault();
    const q = searchQ.trim();
    if (q) void runSearch(q);
  };

  useEffect(() => {
    if (sideTab !== 'search') return;
    const q = searchQ.trim();
    if (!q) {
      setSearchHits([]);
      setSearched(false);
      return;
    }
    const timer = window.setTimeout(() => void runSearch(q), 300);
    return () => window.clearTimeout(timer);
  }, [searchQ, sideTab, runSearch]);

  const availableScopes = useMemo(
    () => [...new Set(treeScopes.map((s) => s.scope))],
    [treeScopes],
  );

  const nodeMetaByPath = useMemo(() => {
    const map = new Map<string, { title: string; tags: string[] }>();
    for (const group of treeScopes) {
      for (const n of group.nodes) {
        map.set(n.path, {
          title: n.title || n.name || n.path.split('/').pop() || n.path,
          tags: n.tags ?? [],
        });
      }
    }
    return map;
  }, [treeScopes]);

  const normalizedGraphNodes = useMemo(
    () =>
      graphData.nodes.map((n) => {
        const id = n.path || n.id || '';
        const label =
          n.label ||
          n.title ||
          nodeMetaByPath.get(id)?.title ||
          id.split('/').pop()?.replace(/\.md$/, '') ||
          id;
        return { ...n, id, label };
      }),
    [graphData.nodes, nodeMetaByPath],
  );

  const selectedTagNotes = useMemo(() => {
    if (!selectedTag) return [] as Array<{ path: string; title: string }>;
    const row = tags.find((t) => t.tag === selectedTag);
    if (row?.notes && row.notes.length > 0) {
      return row.notes.map((p) => ({
        path: p,
        title: nodeMetaByPath.get(p)?.title || p,
      }));
    }
    const out: Array<{ path: string; title: string }> = [];
    for (const [p, meta] of nodeMetaByPath.entries()) {
      if (meta.tags.includes(selectedTag)) {
        out.push({ path: p, title: meta.title });
      }
    }
    return out;
  }, [selectedTag, tags, nodeMetaByPath]);

  const activeNoteTitle =
    activeNote?.title ||
    (typeof activeNote?.frontmatter?.title === 'string' && activeNote.frontmatter.title) ||
    activeNote?.path.split('/').pop() ||
    'Note';

  // R2-P7-01: rewrite [[wikilinks]] against server resolution before render.
  const resolvedNoteText = useMemo(
    () =>
      activeNote
        ? applyResolvedWikilinks(
            stripYamlFrontmatter(activeNote.content_md),
            activeNote as VaultNoteWithResolved,
          )
        : '',
    [activeNote],
  );

  return (
    <div className="cw-vault-shell" data-testid="company-vault-view">
      {/* Left Sidebar: Scopes, File Tree, Daily Notes Calendar, Tags, KB Search */}
      <aside className="cw-vault-side" aria-label="Vault navigation">
        <div className="cw-vault-side-top">
          <div className="cw-section-label">COMPANY VAULT</div>
          <select
            value={scopeFilter}
            onChange={(e) => setScopeFilter(e.target.value)}
            aria-label="Filter by scope"
            data-testid="vault-scope-select"
          >
            <option value="">All cleared scopes</option>
            {availableScopes.map((sc) => (
              <option key={sc} value={sc}>
                {sc}
              </option>
            ))}
          </select>

          <div className="cw-segmented cw-vault-side-tabs" role="tablist" aria-label="Vault sections">
            {(['notes', 'calendar', 'tags', 'search'] as const).map((tab) => (
              <button
                key={tab}
                type="button"
                role="tab"
                aria-selected={sideTab === tab}
                className={`cw-seg-btn ${sideTab === tab ? 'active' : ''}`}
                onClick={() => setSideTab(tab)}
                data-testid={`vault-side-${tab}`}
              >
                {tab === 'notes' ? 'Notes' : tab === 'calendar' ? 'Daily' : tab === 'tags' ? 'Tags' : 'Search'}
              </button>
            ))}
          </div>
        </div>

        <div className="cw-vault-side-scroll">
          {sideTab === 'notes' && (
            <div className="cw-vault-tree" data-testid="vault-tree">
              {treeScopes.map((group) => (
                <div key={group.scope} className="cw-vault-scope-group">
                  <div className="cw-section-label">{group.scope.toUpperCase()}</div>
                  {group.nodes.map((node) => (
                    <button
                      key={node.path}
                      type="button"
                      className={`cw-nav-item ${activeNote?.path === node.path ? 'active' : ''}`}
                      onClick={() => void openNote(node.path)}
                      data-testid={`vault-node-${node.path}`}
                    >
                      <span className="cw-vault-node-kind">{node.kind}</span>
                      <span className="cw-vault-node-name">{node.title || node.name}</span>
                    </button>
                  ))}
                </div>
              ))}
            </div>
          )}

          {sideTab === 'calendar' && (
            <div className="cw-vault-cal-pane" data-testid="vault-calendar">
              <label className="cw-form-field">
                <span className="cw-form-label">Month</span>
                <input
                  type="month"
                  value={calendarMonth}
                  onChange={(e) => setCalendarMonth(e.target.value)}
                  aria-label="Daily notes month"
                />
              </label>
              {calendarDays.length === 0 ? (
                <p className="cw-d7-body">No daily notes in this month.</p>
              ) : (
                <div className="cw-mem-list">
                  {calendarDays.map((day) => (
                    <button
                      key={day.path}
                      type="button"
                      className={`cw-nav-item ${activeNote?.path === day.path ? 'active' : ''}`}
                      onClick={() => void openNote(day.path)}
                    >
                      <span>{day.date}</span>
                      {day.anomaly_count > 0 && (
                        <span className="cw-status-badge cw-status-warn">
                          {day.anomaly_count} noted
                        </span>
                      )}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          {sideTab === 'tags' && (
            <div className="cw-vault-tags-pane" data-testid="vault-tags">
              <div className="cw-chip-wrap">
                {tags.map((t) => (
                  <button
                    key={t.tag}
                    type="button"
                    className={`cw-filter-pill ${selectedTag === t.tag ? 'active' : ''}`}
                    onClick={() => setSelectedTag((prev) => (prev === t.tag ? null : t.tag))}
                  >
                    #{t.tag} · {t.count}
                  </button>
                ))}
              </div>
              {selectedTag && (
                <div className="cw-mem-list">
                  {selectedTagNotes.map((n) => (
                    <button
                      key={n.path}
                      type="button"
                      className={`cw-nav-item ${activeNote?.path === n.path ? 'active' : ''}`}
                      onClick={() => void openNote(n.path)}
                    >
                      <span className="cw-vault-node-name">{n.title}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          {sideTab === 'search' && (
            <div className="cw-vault-search-pane" data-testid="vault-search">
              <form className="cw-vault-search-form" onSubmit={(e) => void handleSearch(e)}>
                <div className="cw-search-wrap">
                  <SearchIcon size={14} className="cw-search-icon" />
                  <input
                    type="search"
                    className="cw-search-input cw-vault-search-input"
                    placeholder="Search cleared notes…"
                    value={searchQ}
                    onChange={(e) => setSearchQ(e.target.value)}
                    aria-label="Search company vault"
                  />
                </div>
                <button type="submit" className="cw-btn cw-btn-primary">
                  Search
                </button>
              </form>
              {searchError && (
                <div className="cw-inline-alert" role="alert" data-testid="vault-search-error">
                  {searchError}
                </div>
              )}
              {searching && <div className="cw-mem-quote" role="status">Searching…</div>}
              {!searching && searched && !searchError && searchHits.length === 0 && (
                <div className="cw-mem-quote" data-testid="vault-search-empty">
                  No notes matching “{searchQ.trim()}”.
                </div>
              )}
              {!searching && searched && searchHits.length > 0 && (
                <div className="cw-mem-quote tabular" data-testid="vault-search-count">
                  {searchHits.length} result{searchHits.length === 1 ? '' : 's'}
                </div>
              )}
              <div className="cw-mem-list">
                {searchHits.map((h) => (
                  <button
                    key={h.path}
                    type="button"
                    className="cw-nav-item cw-vault-hit"
                    onClick={() => void openNote(h.path)}
                  >
                    <div className="cw-vault-hit-title">{h.title}</div>
                    <div className="cw-mem-quote">{h.snippet}</div>
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>
      </aside>

      {/* Center Pane: Note Viewer w/ clickable [[wikilinks]] OR d3-force Graph View */}
      <main className="cw-vault-center">
        <div className="cw-vault-toolbar">
          <div className="cw-segmented" role="tablist" aria-label="Vault mode">
            <button
              type="button"
              role="tab"
              aria-selected={centerMode === 'note'}
              className={`cw-seg-btn ${centerMode === 'note' ? 'active' : ''}`}
              onClick={() => setCenterMode('note')}
              data-testid="vault-mode-note"
            >
              Note
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={centerMode === 'graph'}
              className={`cw-seg-btn ${centerMode === 'graph' ? 'active' : ''}`}
              onClick={() => setCenterMode('graph')}
              data-testid="vault-mode-graph"
            >
              Graph
            </button>
          </div>

          {activeNote && (
            <button
              type="button"
              className="cw-btn cw-btn-primary"
              onClick={() => onAskAboutNote(activeNote.path, activeNoteTitle)}
              data-testid="vault-ask-coworker"
              title="Ask a coworker about this note"
            >
              <span className="cw-vault-ask-label">Ask a coworker about this note</span>
            </button>
          )}
        </div>

        {errorMsg && (
          <div className="cw-inline-alert" role="alert">
            {errorMsg}
          </div>
        )}

        {centerMode === 'graph' ? (
          <div className="cw-vault-body">
            <VaultForceGraph
              nodes={normalizedGraphNodes}
              edges={graphData.edges}
              activePath={activeNote?.path ?? null}
              onSelectNode={(p) => void openNote(p)}
            />
          </div>
        ) : activeNote ? (
          <div className="cw-vault-body" data-testid="vault-note-content">
            <div className="cw-vault-frontmatter">
              <span className="cw-inbox-badge">Scope: {activeNote.scope}</span>
              <span
                className="cw-inbox-badge"
                data-testid="vault-provenance"
                title={`${activeNote.path} · sha256:${activeNote.sha256}`}
              >
                Local file · sha256:{activeNote.sha256.slice(0, 8)}
              </span>
              {typeof activeNote.frontmatter.clearance === 'string' && (
                <span className="cw-inbox-badge">{activeNote.frontmatter.clearance}</span>
              )}
              <span className="cw-inbox-time">{activeNote.path}</span>
            </div>
            <div className="cw-vault-md">
              <MarkdownText
                text={resolvedNoteText}
                onWikiLink={(targetPath) => void openNote(targetPath)}
              />
            </div>
          </div>
        ) : (
          <div className="cw-d7-card">
            <h2 className="cw-d7-title">No vault notes visible</h2>
            <p className="cw-d7-body">
              Connect a folder and run nightly digest to generate plain-Markdown company notes.
            </p>
          </div>
        )}
      </main>

      {/* Right Pane: Backlinks (strictly scope-filtered, A2/A3) & Links */}
      <aside className="cw-vault-inspector" aria-label="Note links and backlinks">
        <section className="cw-ctx-card" data-testid="vault-backlinks-pane">
          <div className="cw-ctx-title">Backlinks · {backlinks.length}</div>
          {backlinksError && (
            <div className="cw-inline-alert" role="alert" data-testid="vault-backlinks-error">
              {backlinksError}
            </div>
          )}
          {backlinks.length === 0 ? (
            <p className="cw-d7-body">No visible notes link to this page yet.</p>
          ) : (
            <div className="cw-mem-list">
              {backlinks.map((bl) => (
                <button
                  key={bl.source_path}
                  type="button"
                  className="cw-backlink-card"
                  onClick={() => void openNote(bl.source_path)}
                  data-testid={`backlink-${bl.source_path}`}
                >
                  <div className="cw-backlink-title">{bl.title}</div>
                  <div className="cw-mem-quote">{cleanBacklinkSnippet(bl.snippet)}</div>
                </button>
              ))}
            </div>
          )}
        </section>

        {activeNote && (
          <section className="cw-ctx-card">
            <div className="cw-ctx-title">Tags & links</div>
            <div className="cw-chip-wrap">
              {activeNote.tags.map((t) => (
                <button
                  key={t}
                  type="button"
                  className="cw-mini-chip"
                  onClick={() => {
                    setSideTab('tags');
                    setSelectedTag(t);
                  }}
                >
                  #{t}
                </button>
              ))}
            </div>
            {activeNote.links.length > 0 && (
              <div className="cw-mem-list">
                {activeNote.links.map((lk) => (
                  <button
                    key={lk}
                    type="button"
                    className="cw-link-inline"
                    onClick={() => void openNote(lk)}
                  >
                    <ChevronRightIcon size={13} className="ring-ic" />
                    {lk}
                  </button>
                ))}
              </div>
            )}
          </section>
        )}
      </aside>
    </div>
  );
};
