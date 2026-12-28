import React, { useEffect, useRef, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { useDisplayPrefs, useLiveRingStage } from '../ring/displayPrefs';
import { formatSovereigntyStatus } from '../ring/mailModel';
import type { ActiveView } from '../types';
import { TerminalIcon } from './icons';

export interface StatusBarProps {
  onSelectView: (view: ActiveView) => void;
  drawerOpen: boolean;
  onToggleDrawer: () => void;
}

export const StatusBar: React.FC<StatusBarProps> = ({
  onSelectView,
  drawerOpen,
  onToggleDrawer,
}) => {
  const { apiOnline, health, status, token, authNeeded, pendingApprovals, runs } = useSession();
  const [prefs] = useDisplayPrefs();
  const ringStage = useLiveRingStage();
  const [sovOpen, setSovOpen] = useState(false);
  const sovRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const onOpenSov = () => setSovOpen((v) => !v);
    window.addEventListener('maos:open-sovereignty', onOpenSov);
    return () => window.removeEventListener('maos:open-sovereignty', onOpenSov);
  }, []);

  useEffect(() => {
    if (!sovOpen) return;
    const onDocClick = (e: MouseEvent) => {
      if (sovRef.current && !sovRef.current.contains(e.target as Node)) {
        setSovOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setSovOpen(false);
      }
    };
    document.addEventListener('mousedown', onDocClick);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocClick);
      window.removeEventListener('keydown', onKey);
    };
  }, [sovOpen]);

  const apiLabel =
    apiOnline === true ? 'API Healthy' : apiOnline === false ? 'API Offline' : 'API Checking';
  const apiTone = apiOnline === true ? 'green' : apiOnline === false ? 'red' : 'amber';

  const sov = formatSovereigntyStatus({
    netStatus: status?.net_status ?? null,
    apiOnline,
    auditOk: status?.audit_ok ?? null,
    hasToken: Boolean(token),
    authNeeded,
  });

  const netStatus = status?.net_status.status;
  const modelLabel = status?.model_resident ? status.model_resident : 'idle';
  const modelTone = status?.model_resident ? 'green' : 'muted';
  const auditLabel =
    status == null ? 'Audit pending' : status.audit_ok ? 'Audit verified' : 'Audit alert';
  const auditTone = status == null ? 'muted' : status.audit_ok ? 'green' : 'red';
  const tokenLabel = !token || authNeeded ? 'Session token required' : 'Session ready';
  const tokenTone = !token || authNeeded ? 'amber' : 'green';

  const vramUsed = status?.vram_used_mb ?? null;
  const vramTotal = status?.vram_total_mb ?? null;
  const queueDepth = status?.gpu_queue_depth ?? 0;
  const needsCount = pendingApprovals.length;

  const activeChatRun =
    runs.find((r) => r.status === 'running' || r.status === 'waiting_approval') ?? runs[0];
  const apiStatus =
    apiOnline === true ? 'HEALTHY' : apiOnline === false ? 'OFFLINE' : 'CHECKING';
  const activeStage = ringStage
    ? `${ringStage.label.toUpperCase()} (${ringStage.status.toUpperCase()})`
    : activeChatRun
      ? `${activeChatRun.botId.toUpperCase()} (${activeChatRun.status.toUpperCase()})`
      : 'IDLE';
  const targetHost = typeof window !== 'undefined' ? window.location.host || '127.0.0.1' : '127.0.0.1';

  return (
    <footer className="app-status-bar" role="contentinfo" data-testid="app-status-bar">
      <div className="dk-status-left">
        <div className="dk-sov-anchor" ref={sovRef}>
          <button
            type="button"
            className={`sovereignty-badge tabular${sov.hasViolation ? ' sovereignty-badge--violation' : ''}`}
            aria-expanded={sovOpen}
            aria-haspopup="dialog"
            aria-label={sov.badgeText}
            title={sov.badgeText}
            data-testid="sovereignty-badge"
            onClick={() => setSovOpen((v) => !v)}
          >
            <span className={`dk-status-dot dk-status-dot--${sov.badgeTone}`} />
            <span>
              {sov.hasViolation ? (
                sov.badgeText
              ) : netStatus === 'lan_scoped' && sov.badgeMidText ? (
                <>on-device{sov.badgeMidText}</>
              ) : (
                <>on-device · 0 external · {status?.audit_ok === false ? 'audit alert' : 'audited'}</>
              )}
            </span>
          </button>

          {sovOpen && (
            <div
              className="dk-sov-popover"
              role="dialog"
              aria-label="Sovereignty checks"
              data-testid="sovereignty-popover"
            >
              <div className="dk-sov-title">sovereignty checks</div>
              <div className="dk-sov-list">
                <button
                  type="button"
                  className="dk-sov-row"
                  onClick={() => {
                    onSelectView('monitor');
                    setSovOpen(false);
                  }}
                >
                  <span className={`dk-status-dot dk-status-dot--${apiTone}`} />
                  <span className="dk-sov-name">Local Daemon</span>
                  <span className="dk-sov-val tabular">{apiLabel}</span>
                </button>
                <button
                  type="button"
                  className="dk-sov-row"
                  onClick={() => {
                    setSovOpen(false);
                    if (authNeeded) {
                      window.setTimeout(
                        () => window.dispatchEvent(new CustomEvent('maos:focus-token')),
                        0,
                      );
                    } else {
                      onSelectView('settings');
                    }
                  }}
                >
                  <span className={`dk-status-dot dk-status-dot--${tokenTone}`} />
                  <span className="dk-sov-name">Authentication</span>
                  <span className="dk-sov-val tabular">{tokenLabel}</span>
                </button>
                <button
                  type="button"
                  className="dk-sov-row"
                  onClick={() => {
                    onSelectView('models');
                    setSovOpen(false);
                  }}
                >
                  <span className={`dk-status-dot dk-status-dot--${modelTone}`} />
                  <span className="dk-sov-name">Local Runtime</span>
                  <span className="dk-sov-val tabular">{modelLabel}</span>
                </button>
                <button
                  type="button"
                  className="dk-sov-row"
                  onClick={() => {
                    onSelectView('monitor');
                    setSovOpen(false);
                  }}
                >
                  <span className={`dk-status-dot dk-status-dot--${sov.netTone}`} />
                  <span className="dk-sov-name">Network Egress</span>
                  <span className="dk-sov-val tabular">{sov.netLabel}</span>
                </button>
                <button
                  type="button"
                  className="dk-sov-row"
                  onClick={() => {
                    onSelectView('audit');
                    setSovOpen(false);
                  }}
                >
                  <span className={`dk-status-dot dk-status-dot--${auditTone}`} />
                  <span className="dk-sov-name">HMAC Audit Chain</span>
                  <span className="dk-sov-val tabular">{auditLabel}</span>
                </button>
              </div>
            </div>
          )}
        </div>

        <span className="dk-status-sep" aria-hidden="true" />
        <span className="dk-status-item dk-status-truncate tabular" title={`Model: ${modelLabel}`}>
          <span className="dk-status-item-val">{modelLabel}</span>
        </span>
        <span className="dk-status-sep" aria-hidden="true" />
        <span className="vram-chip tabular" data-testid="vram-chip" title="Local GPU memory">
          {vramUsed != null && vramTotal != null && vramTotal > 0
            ? `${(vramUsed / 1024).toFixed(1)}/${(vramTotal / 1024).toFixed(1)} GB${queueDepth > 0 ? ` · q${queueDepth}` : ''}`
            : 'gpu unavailable'}
        </span>

        {prefs.developerMode && (
          <>
            <span className="dk-status-sep dk-status-dev-extra" aria-hidden="true" />
            <span className="dk-status-item dk-status-dev-extra tabular" data-testid="status-api">
              <span className={`dk-status-dot dk-status-dot--${apiTone}`} />
              <strong>API</strong>
              <span className="dk-status-item-val">{apiStatus}</span>
            </span>
            <span className="dk-status-item dk-status-dev-extra tabular" data-testid="status-mode">
              <strong>Mode</strong>
              <span className="dk-status-item-val">{(health?.mode ?? '--').toUpperCase()}</span>
            </span>
            <span className="dk-status-item dk-status-dev-extra tabular" data-testid="status-kb">
              <strong>KB</strong>
              <span className="dk-status-item-val">{(status?.kb_mode ?? '--').toUpperCase()}</span>
            </span>
            <span
              className="dk-status-item dk-status-dev-extra dk-status-truncate tabular"
              data-testid="status-stage"
              title={activeStage}
            >
              <strong>Stage</strong>
              <span className="dk-status-item-val">{activeStage}</span>
            </span>
            <span className="dk-status-item dk-status-dev-extra tabular" data-testid="status-queue">
              <strong>Queue</strong>
              <span className="dk-status-item-val">{status ? status.gpu_queue_depth : '--'}</span>
            </span>
            <span className="dk-status-item dk-status-dev-extra tabular" data-testid="status-approvals">
              <strong>Approvals</strong>
              <span className="dk-status-item-val">{needsCount}</span>
            </span>
            <span className="dk-status-item dk-status-dev-extra tabular" data-testid="status-target">
              <strong>Host</strong>
              <span className="dk-status-item-val">{targetHost}</span>
            </span>
          </>
        )}
      </div>

      <div className="dk-status-right">
        {prefs.developerMode && (
          <button
            type="button"
            className={`dk-status-btn${drawerOpen ? ' dk-status-btn--active' : ''}`}
            onClick={onToggleDrawer}
            title="Toggle Context Drawer (Ctrl+J or Alt+C)"
            aria-label="Toggle Context Drawer"
            aria-expanded={drawerOpen}
            data-testid="toggle-drawer-btn"
          >
            <TerminalIcon size={12} />
            <span>drawer</span>
          </button>
        )}

        <button
          type="button"
          className={`dk-status-btn tabular${needsCount > 0 ? ' dk-status-btn--warn' : ''}`}
          onClick={() => onSelectView('inbox')}
          title="Open Inbox"
        >
          {needsCount} need you
        </button>

        <span className="dk-status-sep" aria-hidden="true" />
        <span className="dk-status-hint">ctrl k search</span>
      </div>
    </footer>
  );
};
