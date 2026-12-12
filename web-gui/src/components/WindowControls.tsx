// Desktop window chrome (minimize / maximize-restore / close) via the global
// Tauri bridge injected with withGlobalTauri — same no-npm-package pattern as
// ring/native.ts. Renders nothing in a plain browser preview.
import React, { useEffect, useState } from 'react';
import { CloseIcon } from './icons';

interface TauriWindowHandle {
  minimize: () => Promise<void>;
  toggleMaximize: () => Promise<void>;
  close: () => Promise<void>;
  isMaximized: () => Promise<boolean>;
}

function currentWindow(): TauriWindowHandle | null {
  const w = window as unknown as {
    __TAURI__?: { window?: { getCurrentWindow?: () => TauriWindowHandle } };
  };
  try {
    return w.__TAURI__?.window?.getCurrentWindow?.() ?? null;
  } catch {
    return null;
  }
}

const MinimizeGlyph: React.FC = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" aria-hidden="true">
    <line x1="5" y1="12" x2="19" y2="12" />
  </svg>
);

const MaximizeGlyph: React.FC = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <rect x="5" y="5" width="14" height="14" rx="1" />
  </svg>
);

const RestoreGlyph: React.FC = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <rect x="8" y="8" width="12" height="12" rx="1" />
    <path d="M4 16V4h12" />
  </svg>
);

export const WindowControls: React.FC = () => {
  const [win, setWin] = useState<TauriWindowHandle | null>(null);
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const handle = currentWindow();
    if (!handle) return;
    setWin(handle);
    let cancelled = false;
    void handle
      .isMaximized()
      .then((v) => {
        if (!cancelled) setMaximized(v);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  if (!win) return null;

  const toggleMaximize = () => {
    void win
      .toggleMaximize()
      .then(() => win.isMaximized())
      .then(setMaximized)
      .catch(() => undefined);
  };

  return (
    <div className="window-controls" data-testid="window-controls">
      <button
        type="button"
        className="window-control-btn"
        aria-label="Minimize"
        title="Minimize"
        data-tauri-drag-region="false"
        onClick={() => void win.minimize().catch(() => undefined)}
      >
        <MinimizeGlyph />
      </button>
      <button
        type="button"
        className="window-control-btn"
        aria-label={maximized ? 'Restore' : 'Maximize'}
        title={maximized ? 'Restore' : 'Maximize'}
        data-tauri-drag-region="false"
        onClick={toggleMaximize}
      >
        {maximized ? <RestoreGlyph /> : <MaximizeGlyph />}
      </button>
      <button
        type="button"
        className="window-control-btn window-control-close"
        aria-label="Close"
        title="Close"
        data-tauri-drag-region="false"
        onClick={() => void win.close().catch(() => undefined)}
      >
        <CloseIcon size={14} />
      </button>
    </div>
  );
};
