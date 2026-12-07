// Tauri IPC for the overlay page. No npm package: calls go through the
// global injected with withGlobalTauri. Every function resolves false when
// the bridge is missing (G2.4 fallback: the page still works).
interface TauriCore {
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

function core(): TauriCore | null {
  const w = window as unknown as { __TAURI__?: { core?: TauriCore } };
  return w.__TAURI__?.core ?? null;
}

export const ringNative = {
  async hide(): Promise<boolean> {
    try {
      const c = core();
      if (!c) return false;
      await c.invoke('ring_hide');
      return true;
    } catch {
      return false;
    }
  },

  async expand(run_id?: string): Promise<boolean> {
    try {
      const c = core();
      if (!c) return false;
      // Tauri maps Rust `run_id` from a camelCase JS key.
      await c.invoke('ring_expand', { runId: run_id ?? null });
      return true;
    } catch {
      return false;
    }
  },

  async notify(title: string, body: string): Promise<boolean> {
    try {
      const c = core();
      if (!c) return false;
      await c.invoke('ring_notify', { title, body });
      return true;
    } catch {
      return false;
    }
  },

  async setOverlayExpanded(expanded: boolean): Promise<boolean> {
    try {
      const c = core();
      if (!c) return false;
      await c.invoke('ring_set_overlay_expanded', { expanded });
      return true;
    } catch {
      return false;
    }
  },
};
