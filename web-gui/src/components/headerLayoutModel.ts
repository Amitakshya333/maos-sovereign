// Pure layout helpers for Header Ctrl+K search bar clearance around the centered Sovereign Notch.

export interface HeaderRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface HeaderSearchPlacement {
  compact: boolean;
  align: 'center' | 'right';
  className: string;
  title: string;
  ariaLabel: string;
  showText: boolean;
}

export const NOTCH_CLEARANCE_ZONE_WIDTH = 360;
export const NOTCH_CLEARANCE_ZONE_HEIGHT = 48;

export function headerSearchPlacement(compactSearch: boolean): HeaderSearchPlacement {
  if (compactSearch) {
    return {
      compact: true,
      align: 'right',
      className: 'quick-switcher-chip is-compact',
      title: 'Search  Ctrl+K',
      ariaLabel: 'Search  Ctrl+K',
      showText: false,
    };
  }
  return {
    compact: false,
    align: 'center',
    className: 'quick-switcher-chip',
    title: 'Switch or search (Ctrl+K)',
    ariaLabel: 'Quick switcher (Ctrl+K)',
    showText: true,
  };
}

export function centeredNotchZone(
  viewportWidth: number,
  zoneWidth = NOTCH_CLEARANCE_ZONE_WIDTH,
  zoneHeight = NOTCH_CLEARANCE_ZONE_HEIGHT,
): HeaderRect {
  const half = zoneWidth / 2;
  const centerX = viewportWidth / 2;
  return {
    left: centerX - half,
    top: 0,
    right: centerX + half,
    bottom: zoneHeight,
  };
}

export function rectIntersectionArea(a: HeaderRect, b: HeaderRect): number {
  const w = Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left));
  const h = Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
  return w * h;
}

export function resolveNotchClearancePayload(payload: unknown): boolean | null {
  if (typeof payload === 'boolean') return payload;
  if (payload && typeof payload === 'object') {
    const obj = payload as Record<string, unknown>;
    if (typeof obj.compactSearch === 'boolean') return obj.compactSearch;
    if (typeof obj.compact_search === 'boolean') return obj.compact_search;
  }
  return null;
}
