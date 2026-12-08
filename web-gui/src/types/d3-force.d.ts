declare module 'd3-force' {
  export interface SimulationNodeDatum {
    index?: number;
    x?: number;
    y?: number;
    vx?: number;
    vy?: number;
    fx?: number | null;
    fy?: number | null;
  }

  export interface SimulationLinkDatum<NodeDatum extends SimulationNodeDatum> {
    source: NodeDatum | string | number;
    target: NodeDatum | string | number;
    index?: number;
  }

  export interface Force<NodeDatum extends SimulationNodeDatum, LinkDatum = unknown> {
    (alpha: number): void;
    initialize?(nodes: NodeDatum[], random: () => number): void;
  }

  export interface ForceLink<
    NodeDatum extends SimulationNodeDatum,
    LinkDatum extends SimulationLinkDatum<NodeDatum>,
  > extends Force<NodeDatum, LinkDatum> {
    links(): LinkDatum[];
    links(links: LinkDatum[]): this;
    id(): (node: NodeDatum, i: number, nodesData: NodeDatum[]) => string | number;
    id(id: (node: NodeDatum, i: number, nodesData: NodeDatum[]) => string | number): this;
    distance(): (link: LinkDatum, i: number, links: LinkDatum[]) => number;
    distance(distance: number | ((link: LinkDatum, i: number, links: LinkDatum[]) => number)): this;
  }

  export interface ForceManyBody<NodeDatum extends SimulationNodeDatum>
    extends Force<NodeDatum, never> {
    strength(): (d: NodeDatum, i: number, data: NodeDatum[]) => number;
    strength(strength: number | ((d: NodeDatum, i: number, data: NodeDatum[]) => number)): this;
  }

  export interface ForceCenter<NodeDatum extends SimulationNodeDatum>
    extends Force<NodeDatum, never> {
    x(): number;
    x(x: number): this;
    y(): number;
    y(y: number): this;
  }

  export interface ForceCollide<NodeDatum extends SimulationNodeDatum>
    extends Force<NodeDatum, never> {
    radius(): (d: NodeDatum, i: number, data: NodeDatum[]) => number;
    radius(radius: number | ((d: NodeDatum, i: number, data: NodeDatum[]) => number)): this;
  }

  export interface Simulation<
    NodeDatum extends SimulationNodeDatum,
    LinkDatum extends SimulationLinkDatum<NodeDatum> | undefined = undefined,
  > {
    nodes(): NodeDatum[];
    nodes(nodesData: NodeDatum[]): this;
    force<F extends Force<NodeDatum, LinkDatum>>(name: string): F | undefined;
    force(name: string, force: Force<NodeDatum, LinkDatum> | null): this;
    alpha(alpha?: number): this;
    alphaTarget(target?: number): this;
    restart(): this;
    stop(): this;
    tick(iterations?: number): this;
    on(typenames: 'tick' | 'end', callback: () => void): this;
  }

  export function forceSimulation<NodeDatum extends SimulationNodeDatum>(
    nodesData?: NodeDatum[],
  ): Simulation<NodeDatum, SimulationLinkDatum<NodeDatum>>;

  export function forceLink<
    NodeDatum extends SimulationNodeDatum,
    LinkDatum extends SimulationLinkDatum<NodeDatum>,
  >(links?: LinkDatum[]): ForceLink<NodeDatum, LinkDatum>;

  export function forceManyBody<NodeDatum extends SimulationNodeDatum>(): ForceManyBody<NodeDatum>;
  export function forceCenter<NodeDatum extends SimulationNodeDatum>(
    x?: number,
    y?: number,
  ): ForceCenter<NodeDatum>;
  export function forceCollide<NodeDatum extends SimulationNodeDatum>(
    radius?: number | ((d: NodeDatum, i: number, data: NodeDatum[]) => number),
  ): ForceCollide<NodeDatum>;
}
