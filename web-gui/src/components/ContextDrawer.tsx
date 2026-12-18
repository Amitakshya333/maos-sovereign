import React, { useState } from 'react';
import { useSession } from '../api/sessionStore';
import { CloseIcon, TerminalIcon } from './icons';

interface ContextDrawerProps {
  isOpen: boolean;
  onToggle: () => void;
}

export const ContextDrawer: React.FC<ContextDrawerProps> = ({ isOpen, onToggle }) => {
  const [activeTab, setActiveTab] = useState<'events' | 'models' | 'network'>('events');
  const { auditEvents, sseEvents, modelsData, status, netmon, pendingApprovals } = useSession();
  const drawerRef = React.useRef<HTMLElement | null>(null);

  React.useEffect(() => {
    if (drawerRef.current) {
      drawerRef.current.inert = !isOpen;
    }
  }, [isOpen]);

  const combinedEvents = [
    ...sseEvents.map((ev) => ({
      id: ev.id,
      seqLabel: 'SSE',
      type: ev.kind,
      detail: ev.detail,
    })),
    ...[...auditEvents]
      .reverse()
      .slice(0, 40)
      .map((ev) => ({
        id: `audit-${ev.seq}`,
        seqLabel: `#${String(ev.seq).padStart(4, '0')}`,
        type: String(ev.event.kind ?? 'audit_event'),
        detail: JSON.stringify(ev.event),
      })),
  ].slice(0, 60);

  return (
    <section
      ref={drawerRef}
      className={`app-context-drawer surface-card ${isOpen ? '' : 'collapsed'}`}
      aria-label="Telemetry and Audit Drawer"
      aria-hidden={!isOpen}
      role="region"
      data-testid="context-drawer"
    >
      <div className="drawer-header">
        <div className="drawer-tabs">
          <button
            type="button"
            className={`drawer-tab ${activeTab === 'events' ? 'active' : ''}`}
            onClick={() => setActiveTab('events')}
            data-testid="drawer-tab-events"
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <TerminalIcon size={12} />
              Audit &amp; SSE Events ({combinedEvents.length})
            </span>
          </button>
          <button
            type="button"
            className={`drawer-tab ${activeTab === 'models' ? 'active' : ''}`}
            onClick={() => setActiveTab('models')}
            data-testid="drawer-tab-models"
          >
            Models &amp; VRAM ({modelsData?.models.length ?? 0})
          </button>
          <button
            type="button"
            className={`drawer-tab ${activeTab === 'network' ? 'active' : ''}`}
            onClick={() => setActiveTab('network')}
            data-testid="drawer-tab-network"
          >
            Network &amp; Approvals ({pendingApprovals.length})
          </button>
        </div>

        <button
          type="button"
          className="icon-btn icon-btn-sm"
          onClick={onToggle}
          title="Close Telemetry Drawer (Ctrl+J or Alt+C)"
          aria-label="Close Telemetry Drawer"
        >
          <CloseIcon size={14} />
        </button>
      </div>

      <div className="drawer-content">
        {activeTab === 'events' && (
          <div>
            {combinedEvents.length === 0 ? (
              <div className="text-muted" style={{ padding: '10px 4px' }}>
                No audit or SSE session events recorded yet.
              </div>
            ) : (
              combinedEvents.map((row) => (
                <div key={row.id} className="event-row">
                  <span className="event-seq font-mono tabular">{row.seqLabel}</span>
                  <span className="event-type font-mono">{row.type}</span>
                  <span className="event-detail font-mono" title={row.detail}>
                    {row.detail}
                  </span>
                </div>
              ))
            )}
          </div>
        )}

        {activeTab === 'models' && (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Model ID</th>
                  <th>Role</th>
                  <th>Multimodal</th>
                  <th className="num">Size</th>
                  <th>Residency</th>
                  <th className="num">GPU VRAM</th>
                </tr>
              </thead>
              <tbody>
                {!modelsData || modelsData.models.length === 0 ? (
                  <tr>
                    <td colSpan={6} className="text-muted">
                      No LLM roles configured in sovereign.toml yet.
                    </td>
                  </tr>
                ) : (
                  modelsData.models.map((m) => {
                    const vramUsed = modelsData.vram_used_mb ?? status?.vram_used_mb;
                    const vramTotal = modelsData.vram_total_mb ?? status?.vram_total_mb;
                    const sizeLabel =
                      m.size_bytes == null
                        ? '--'
                        : m.size_bytes >= 1024 ** 3
                          ? `${(m.size_bytes / 1024 ** 3).toFixed(2)} GiB`
                          : `${(m.size_bytes / 1024 ** 2).toFixed(1)} MiB`;
                    return (
                      <tr key={`${m.role}-${m.id}`}>
                        <td className="font-mono">{m.id}</td>
                        <td>{m.role}</td>
                        <td>{m.has_mmproj ? 'Yes' : 'No'}</td>
                        <td className="num tabular">{sizeLabel}</td>
                        <td>
                          <span className={`status-tag ${m.resident ? 'status-active' : ''}`}>
                            {m.resident ? 'Resident' : 'Unloaded'}
                          </span>
                        </td>
                        <td className="num tabular">
                          {m.resident && vramUsed != null && vramTotal != null
                            ? `${vramUsed} / ${vramTotal} MiB`
                            : '--'}
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
        )}

        {activeTab === 'network' && (
          <div className="table-responsive">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Source</th>
                  <th>Status</th>
                  <th>Detail</th>
                </tr>
              </thead>
              <tbody>
                <tr>
                  <td className="font-mono">netmon</td>
                  <td>
                    <span
                      className={`status-tag ${
                        netmon?.net_status.status === 'clean'
                          ? 'status-done'
                          : netmon?.net_status.status === 'violation'
                            ? 'status-failed'
                            : 'status-pending'
                      }`}
                    >
                      {netmon
                        ? netmon.net_status.status === 'lan_scoped'
                          ? 'APPROVED LAN'
                          : netmon.net_status.status.toUpperCase()
                        : 'UNAVAILABLE'}
                    </span>
                  </td>
                  <td className="font-mono">
                    {netmon
                      ? netmon.net_status.status === 'lan_scoped'
                        ? `Approved offline LAN mail connections only (${netmon.net_status.detail.length}); internet blocked · root_pid=${netmon.root_pid}`
                        : `root_pid=${netmon.root_pid}, observations=${netmon.observations.length}`
                      : 'Waiting for daemon netmon snapshot'}
                  </td>
                </tr>
                {pendingApprovals.map((apr) => (
                  <tr key={apr.id}>
                    <td className="font-mono">{apr.id}</td>
                    <td>
                      <span className="status-tag status-pending">APPROVAL</span>
                    </td>
                    <td className="font-mono">
                      {apr.tool} (risk: {apr.risk})
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </section>
  );
};
