// Shared pin-aware scroll following for streaming surfaces.
// While pinned (within `threshold` px of the bottom), new content keeps the
// viewport at the bottom; once the user scrolls up to read, following stops
// until they scroll back down or call jumpToBottom(). Smooth motion is
// disabled under prefers-reduced-motion.
import { useCallback, useEffect, useRef, useState } from 'react';

export interface UsePinnedScrollOptions {
  threshold?: number;
  revealDeps?: unknown[];
}

export function usePinnedScroll<T extends HTMLElement = HTMLDivElement>(
  opts?: UsePinnedScrollOptions,
) {
  const containerRef = useRef<T | null>(null);
  const endRef = useRef<T | null>(null);
  const pinnedRef = useRef(true);
  const prevClientHeightRef = useRef(0);
  const [isPinned, setIsPinned] = useState(true);
  // Jump pill: only unpin when the timeline is meaningfully scrollable
  // (overflow > 80px) AND the user has scrolled > 72px up from the bottom.
  // This keeps the pill from hovering over borders on short threads.
  const threshold = opts?.threshold ?? 72;

  const setPinned = useCallback((v: boolean) => {
    pinnedRef.current = v;
    setIsPinned(v);
  }, []);

  const scrollToBottom = useCallback((smooth: boolean) => {
    const el = containerRef.current;
    if (!el) {
      endRef.current?.scrollIntoView({
        behavior: smooth ? 'smooth' : 'auto',
        block: 'end',
      });
      return;
    }
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    if (smooth && !reduced) {
      el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' });
    } else {
      el.scrollTop = el.scrollHeight;
    }
  }, []);

  const jumpToBottom = useCallback(() => {
    setPinned(true);
    requestAnimationFrame(() => scrollToBottom(true));
  }, [scrollToBottom, setPinned]);

  const onScroll = useCallback(() => {
    const el = containerRef.current;
    if (!el) return;
    // Ignore resize-driven scroll events (same guard as ChatView's original):
    // a clientHeight jump is layout, not user intent.
    if (Math.abs(el.clientHeight - prevClientHeightRef.current) > 2) {
      prevClientHeightRef.current = el.clientHeight;
      return;
    }
    const overflow = el.scrollHeight - el.clientHeight;
    if (overflow <= 80) {
      setPinned(true);
      return;
    }
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    setPinned(distanceFromBottom <= threshold);
  }, [setPinned, threshold]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container || typeof ResizeObserver === 'undefined') return;
    prevClientHeightRef.current = container.clientHeight;
    const ro = new ResizeObserver(() => {
      prevClientHeightRef.current = container.clientHeight;
      if (pinnedRef.current) {
        container.scrollTop = container.scrollHeight;
      }
    });
    ro.observe(container);
    return () => ro.disconnect();
  }, []);

  const revealDeps = opts?.revealDeps ?? [];
  useEffect(() => {
    if (!pinnedRef.current) return;
    const raf = requestAnimationFrame(() => scrollToBottom(false));
    return () => cancelAnimationFrame(raf);
    // revealDeps is caller-controlled (identity changes drive following).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, revealDeps);

  return { containerRef, endRef, onScroll, isPinned, jumpToBottom };
}
