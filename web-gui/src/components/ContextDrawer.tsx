import React, { useState } from 'react';
import { useSession } from '../api/sessionStore';
import { CloseIcon, TerminalIcon } from './icons';
import {
  Badge,
  IconButton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeaderCell,
  TableRow,
  Tabs,
} from './kit';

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
        <Tabs
          ariaLabel="Telemetry drawer sections"
          value={activeTab}
          onChange={setActiveTab}
          items={[
            {
              id: 'events',
              label: (
                <>
                  <TerminalIcon size={12} /> Audit &amp; SSE Events
                </>
              ),
              badge: combinedEvents.length,
              testId: 'drawer-tab-events',
            },
            {
              id: 'models',
              label: 'Models & VRAM',
              badge: modelsData?.models.length ?? 0,
              testId: 'drawer-tab-models',
            },
            {
              id: 'network',
              label: 'Network & Approvals',
              badge: pendingApprovals.length,
              testId: 'drawer-tab-network',
            },
          ]}
        />

        <IconButton
          label="Close Telemetry Drawer"
          size="sm"
          onClick={onToggle}
          title="Close Telemetry Drawer (Ctrl+J or Alt+C)"
        >
          <CloseIcon size={14} />
        </IconButton>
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
          <Table>
            <TableHead>
              <TableRow>
                <TableHeaderCell>Model ID</TableHeaderCell>
                <TableHeaderCell>Role</TableHeaderCell>
                <TableHeaderCell>Multimodal</TableHeaderCell>
                <TableHeaderCell numeric>Size</TableHeaderCell>
                <TableHeaderCell>Residency</TableHeaderCell>
                <TableHeaderCell numeric>GPU VRAM</TableHeaderCell>
              </TableRow>
            </TableHead>
            <TableBody>
              {!modelsData || modelsData.models.length === 0 ? (
                <TableRow>
                  <TableCell colSpan={6} className="text-muted">
                    No LLM roles configured in sovereign.toml yet.
                  </TableCell>
                </TableRow>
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
                    <TableRow key={`${m.role}-${m.id}`}>
                      <TableCell mono>{m.id}</TableCell>
                      <TableCell>{m.role}</TableCell>
                      <TableCell>{m.has_mmproj ? 'Yes' : 'No'}</TableCell>
                      <TableCell mono numeric>{sizeLabel}</TableCell>
                      <TableCell>
                        <Badge tone={m.resident ? 'ok' : 'muted'}>
                          {m.resident ? 'Resident' : 'Unloaded'}
                        </Badge>
                      </TableCell>
                      <TableCell mono numeric>
                        {m.resident && vramUsed != null && vramTotal != null
                          ? `${vramUsed} / ${vramTotal} MiB`
                          : '--'}
                      </TableCell>
                    </TableRow>
                  );
                })
              )}
            </TableBody>
          </Table>
        )}

        {activeTab === 'network' && (
          <Table>
            <TableHead>
              <TableRow>
                <TableHeaderCell>Source</TableHeaderCell>
                <TableHeaderCell>Status</TableHeaderCell>
                <TableHeaderCell>Detail</TableHeaderCell>
              </TableRow>
            </TableHead>
            <TableBody>
              <TableRow>
                <TableCell mono>netmon</TableCell>
                <TableCell>
                  <Badge
                    tone={
                      netmon?.net_status.status === 'clean'
                        ? 'ok'
                        : netmon?.net_status.status === 'violation'
                          ? 'bad'
                          : 'warn'
                    }
                  >
                    {netmon
                      ? netmon.net_status.status === 'lan_scoped'
                        ? 'APPROVED LAN'
                        : netmon.net_status.status.toUpperCase()
                      : 'UNAVAILABLE'}
                  </Badge>
                </TableCell>
                <TableCell mono>
                  {netmon
                    ? netmon.net_status.status === 'lan_scoped'
                      ? `Approved offline LAN mail connections only (${netmon.net_status.detail.length}); internet blocked · root_pid=${netmon.root_pid}`
                      : `root_pid=${netmon.root_pid}, observations=${netmon.observations.length}`
                    : 'Waiting for daemon netmon snapshot'}
                </TableCell>
              </TableRow>
              {pendingApprovals.map((apr) => (
                <TableRow key={apr.id}>
                  <TableCell mono>{apr.id}</TableCell>
                  <TableCell>
                    <Badge tone="warn">APPROVAL</Badge>
                  </TableCell>
                  <TableCell mono>
                    {apr.tool} (risk: {apr.risk})
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </div>
    </section>
  );
};
