import React from 'react';
import { Cpu, HardDrive, Loader2, MemoryStick, Monitor, Square } from 'lucide-react';
import { SERVICE_IDS } from '../types/api';
import type { ModelEntry, ServiceId, ServiceRuntimeState, VmResources } from '../types/api';
import type { Translations } from '../i18n/translations';
import { formatNumber } from '../lib/format';

interface ActiveVmsPanelProps {
  services: Record<ServiceId, ServiceRuntimeState>;
  catalog: ModelEntry[];
  busyService: Record<ServiceId, boolean>;
  t: Translations;
  onStopService: (sid: ServiceId) => void;
}

function toGb(gb?: number | null, mb?: number | null): number | null {
  if (gb != null && Number.isFinite(gb) && gb >= 0) return gb;
  if (mb != null && Number.isFinite(mb) && mb >= 0) return mb / 1024;
  return null;
}

function formatMetric(used: number | null, total: number | null, loc: string): { text: string; pct: number | null } {
  if (total == null || total <= 0) return { text: '—', pct: null };
  if (used == null) return { text: `— / ${formatNumber(total, loc, 1)} GB`, pct: null };
  const pct = Math.max(0, Math.min(100, (used / total) * 100));
  return { text: `${formatNumber(used, loc, 1)} / ${formatNumber(total, loc, 1)} GB`, pct };
}

function pickResources(rt: ServiceRuntimeState): VmResources | null {
  return rt.resources ?? rt.system_resources ?? rt.vm_resources ?? null;
}

export const ActiveVmsPanel: React.FC<ActiveVmsPanelProps> = ({
  services,
  catalog,
  busyService,
  t,
  onStopService,
}) => {
  const activeIds = SERVICE_IDS.filter((sid) => {
    const st = services[sid]?.status;
    return st === 'running' || st === 'starting' || st === 'stopping';
  });

  if (activeIds.length === 0) return null;

  return (
    <section className="active-vms-panel" data-testid="active-vms-panel" aria-label={t.services.resources.panelTitle}>
      <div className="active-vms-header">
        <span className="active-vms-title">
          <Monitor size={14} />
          <span>{t.services.resources.panelTitle}</span>
        </span>
        <span className="active-vms-count">{activeIds.length}</span>
      </div>

      <div className="active-vms-list">
        {activeIds.map((sid) => {
          const rt = services[sid];
          const res = pickResources(rt);
          const modelName =
            catalog.find((m) => m.id === rt.active_model_id)?.name ??
            rt.active_model_id ??
            '—';
          const gpuName = (res?.gpu_model || res?.gpu_name || '').trim() || '—';
          const vram = formatMetric(
            toGb(res?.vram_used_gb, res?.vram_used_mb),
            toGb(res?.vram_total_gb, res?.vram_total_mb),
            t.locale
          );
          const ram = formatMetric(
            toGb(res?.ram_used_gb, res?.ram_used_mb),
            toGb(res?.ram_total_gb, res?.ram_total_mb),
            t.locale
          );
          const disk = formatMetric(
            toGb(res?.disk_used_gb, null),
            toGb(res?.disk_total_gb, null),
            t.locale
          );
          const cpuText =
            res?.cpu_cores != null && Number.isFinite(res.cpu_cores) && res.cpu_cores > 0
              ? `${Math.round(res.cpu_cores)} ${t.services.resources.coresUnit}`
              : '—';

          return (
            <div key={sid} className="active-vm-row" data-testid={`active-vm-row-${sid}`}>
              <div className="active-vm-identity">
                <span className={`status-badge ${rt.status}`}>
                  <span className="status-dot" />
                  {t.status[rt.status]}
                </span>
                <strong className="active-vm-service">{t.services[sid].title}</strong>
                <span className="active-vm-model" title={modelName}>
                  {modelName}
                </span>
              </div>

              {rt.status === 'running' && res ? (
                <div className="active-vm-metrics">
                  <div className="active-vm-metric">
                    <span className="active-vm-metric-label">{t.services.resources.gpu}</span>
                    <span className="active-vm-metric-val" title={gpuName}>
                      {gpuName}
                    </span>
                  </div>

                  <div className="active-vm-metric bar">
                    <div className="active-vm-metric-top">
                      <span className="active-vm-metric-label">{t.services.resources.vram}</span>
                      <span className="active-vm-metric-val">{vram.text}</span>
                    </div>
                    <div className="vm-resource-track">
                      <div className="vm-resource-fill" style={{ width: `${(vram.pct ?? 0).toFixed(1)}%` }} />
                    </div>
                  </div>

                  <div className="active-vm-metric bar">
                    <div className="active-vm-metric-top">
                      <span className="active-vm-metric-label">
                        <MemoryStick size={11} />
                        {t.services.resources.ram}
                      </span>
                      <span className="active-vm-metric-val">{ram.text}</span>
                    </div>
                    <div className="vm-resource-track">
                      <div className="vm-resource-fill ram" style={{ width: `${(ram.pct ?? 0).toFixed(1)}%` }} />
                    </div>
                  </div>

                  <div className="active-vm-metric bar">
                    <div className="active-vm-metric-top">
                      <span className="active-vm-metric-label">
                        <HardDrive size={11} />
                        {t.services.resources.disk}
                      </span>
                      <span className="active-vm-metric-val">{disk.text}</span>
                    </div>
                    <div className="vm-resource-track">
                      <div className="vm-resource-fill disk" style={{ width: `${(disk.pct ?? 0).toFixed(1)}%` }} />
                    </div>
                  </div>

                  <div className="active-vm-metric">
                    <span className="active-vm-metric-label">
                      <Cpu size={11} />
                      {t.services.resources.cpu}
                    </span>
                    <span className="active-vm-metric-val">{cpuText}</span>
                  </div>
                </div>
              ) : (
                <div className="active-vm-pending">
                  <Loader2 size={13} className="spin" />
                  <span>{rt.progress?.detail || t.services.resources.collecting}</span>
                </div>
              )}

              <button
                type="button"
                className="btn btn-sm btn-danger-soft"
                disabled={busyService[sid] || rt.status === 'stopping'}
                onClick={() => onStopService(sid)}
              >
                <Square size={12} />
                {t.services.stop}
              </button>
            </div>
          );
        })}
      </div>
    </section>
  );
};
