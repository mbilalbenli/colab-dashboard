import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  Cpu,
  ExternalLink,
  Gauge,
  HardDrive,
  Loader2,
  MemoryStick,
  RefreshCw,
  Server,
  Square,
  Thermometer,
  Zap,
} from 'lucide-react';
import type {
  DashboardState,
  LanguageCode,
  MachineInfo,
  MachinesSnapshot,
  ServiceId,
  ServiceRuntimeState,
  VmResources,
} from '../types/api';
import {
  getDashboardState,
  listMachines,
  openMainDashboard,
  probeMachineLoad,
  stopMachine,
  stopService,
  subscribeToBackendEvents,
} from '../api/tauri';
import { translations } from '../i18n/translations';
import { formatUserError } from '../i18n/errorMessages';

const REFRESH_INTERVAL_MS = 15_000;
const SERVICE_ORDER: ServiceId[] = ['qwen_vl', 'flux', 'tts_tr'];

interface MergedMachineRow {
  key: string;
  machineId: string | null;
  serviceId: ServiceId | null;
  title: string;
  hardware: string | null;
  origin: 'dashboard' | 'cli' | 'external';
  status: string;
  canStop: boolean;
  gpuPct: number | null;
  gpuTempC: number | null;
  vramUsedGb: number | null;
  vramTotalGb: number | null;
  cpuPct: number | null;
  cpuCores: number | null;
  ramUsedGb: number | null;
  ramTotalGb: number | null;
  diskUsedGb: number | null;
  diskTotalGb: number | null;
  hasLiveLoad: boolean;
}

function toGb(gb?: number | null, mb?: number | null): number | null {
  if (gb != null && Number.isFinite(gb) && gb >= 0) return gb;
  if (mb != null && Number.isFinite(mb) && mb >= 0) return mb / 1024;
  return null;
}

function pct(used: number | null, total: number | null): number | null {
  if (used == null || total == null || !(total > 0)) return null;
  return Math.max(0, Math.min(100, (used / total) * 100));
}

function loadLevel(p: number | null): 'low' | 'mid' | 'high' {
  if (p == null) return 'low';
  if (p >= 90) return 'high';
  if (p >= 60) return 'mid';
  return 'low';
}

function fmtGbPair(used: number | null, total: number | null): string {
  if (total == null || total <= 0) return '—';
  if (used == null) return `— / ${total.toFixed(1)} GB`;
  return `${used.toFixed(1)} / ${total.toFixed(1)} GB`;
}

function pickServiceResources(rt?: ServiceRuntimeState | null): VmResources | null {
  if (!rt) return null;
  return rt.resources ?? rt.system_resources ?? rt.vm_resources ?? null;
}

const ResourceBar: React.FC<{
  label: string;
  icon: React.ReactNode;
  valuePct: number | null;
  text: string;
}> = ({ label, icon, valuePct, text }) => (
  <div className="tray-meter" title={`${label}: ${text}`}>
    <div className="tray-meter-top">
      <span className="tray-meter-label">
        {icon}
        {label}
      </span>
      <span className="tray-meter-val">{text}</span>
    </div>
    <div className="vm-resource-track">
      <div
        className={`vm-resource-fill machine-fill-${loadLevel(valuePct)}`}
        style={{ width: `${(valuePct ?? 0).toFixed(1)}%` }}
      />
    </div>
  </div>
);

export const TrayDetailView: React.FC = () => {
  const [dashboard, setDashboard] = useState<DashboardState | null>(null);
  const [machinesSnap, setMachinesSnap] = useState<MachinesSnapshot | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [probing, setProbing] = useState(false);
  const [stoppingKeys, setStoppingKeys] = useState<ReadonlySet<string>>(() => new Set());
  const [stopError, setStopError] = useState<string | null>(null);
  const probedOnceRef = useRef(false);

  const lang: LanguageCode = dashboard?.config?.language === 'tr' ? 'tr' : 'en';
  const t = translations[lang];

  const loadAll = useCallback(async (forceRefresh = false) => {
    if (forceRefresh) setRefreshing(true);
    try {
      const [dash, mach] = await Promise.all([
        getDashboardState().catch(() => null),
        listMachines(forceRefresh).catch(() => null),
      ]);
      if (dash) setDashboard(dash);
      if (mach) setMachinesSnap(mach);
    } finally {
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void loadAll(false);
    const timer = window.setInterval(() => {
      void loadAll(false);
    }, REFRESH_INTERVAL_MS);

    let unsub: (() => void) | undefined;
    void subscribeToBackendEvents({
      onServiceStateChanged: () => {
        void loadAll(false);
      },
      onUsageUpdated: () => {
        void loadAll(false);
      },
      onMachinesUpdated: () => {
        void loadAll(false);
      },
    }).then((fn) => {
      unsub = fn;
    });

    return () => {
      window.clearInterval(timer);
      unsub?.();
    };
  }, [loadAll]);

  // Auto-probe live resource load once machines are loaded without metrics
  useEffect(() => {
    const list = machinesSnap?.machines ?? [];
    if (probedOnceRef.current || list.length === 0) return;
    if (list.every((m) => m.load != null)) return;
    probedOnceRef.current = true;
    setProbing(true);
    void probeMachineLoad()
      .then((snap) => {
        setMachinesSnap(snap);
      })
      .catch(() => {
        // Ignore transient probe errors
      })
      .finally(() => {
        setProbing(false);
      });
  }, [machinesSnap]);

  const rows: MergedMachineRow[] = useMemo(() => {
    const services = dashboard?.services;
    const result: MergedMachineRow[] = [];
    const coveredServices = new Set<ServiceId>();

    const machines: MachineInfo[] = machinesSnap?.machines ?? [];
    for (const m of machines) {
      let rt: ServiceRuntimeState | undefined;
      if (m.service && services) {
        coveredServices.add(m.service);
        rt = services[m.service];
      }
      const svcRes = pickServiceResources(rt);
      const gpu = m.load?.gpus?.[0];
      const title = m.service
        ? t.services[m.service].title
        : m.name?.trim() || (lang === 'tr' ? 'Harici Notebook' : 'External Notebook');
      const hardware =
        gpu?.name ||
        m.hardware ||
        svcRes?.gpu_model ||
        svcRes?.gpu_name ||
        null;

      const vramUsedGb =
        toGb(null, gpu?.mem_used_mb) ?? toGb(svcRes?.vram_used_gb, svcRes?.vram_used_mb);
      const vramTotalGb =
        toGb(null, gpu?.mem_total_mb) ?? toGb(svcRes?.vram_total_gb, svcRes?.vram_total_mb);
      const ramUsedGb =
        m.load?.ram_used_gb ?? toGb(svcRes?.ram_used_gb, svcRes?.ram_used_mb);
      const ramTotalGb =
        m.load?.ram_total_gb ?? toGb(svcRes?.ram_total_gb, svcRes?.ram_total_mb);
      const diskUsedGb = m.load?.disk_used_gb ?? toGb(svcRes?.disk_used_gb, null);
      const diskTotalGb = m.load?.disk_total_gb ?? toGb(svcRes?.disk_total_gb, null);
      const cpuCores = m.load?.cpu_cores ?? svcRes?.cpu_cores ?? null;

      result.push({
        key: m.id,
        machineId: m.id,
        serviceId: m.service ?? null,
        title,
        hardware,
        origin: m.origin,
        status: rt?.status ?? 'running',
        canStop: m.can_stop,
        gpuPct: gpu?.util_pct ?? null,
        gpuTempC: gpu?.temp_c ?? null,
        vramUsedGb,
        vramTotalGb,
        cpuPct: m.load?.cpu_pct ?? null,
        cpuCores,
        ramUsedGb,
        ramTotalGb,
        diskUsedGb,
        diskTotalGb,
        hasLiveLoad: Boolean(m.load || svcRes),
      });
    }

    if (services) {
      for (const sid of SERVICE_ORDER) {
        if (coveredServices.has(sid)) continue;
        const rt = services[sid];
        if (!rt || (rt.status !== 'running' && rt.status !== 'starting' && rt.status !== 'stopping')) {
          continue;
        }
        const svcRes = pickServiceResources(rt);
        result.push({
          key: `svc-${sid}`,
          machineId: null,
          serviceId: sid,
          title: t.services[sid].title,
          hardware: svcRes?.gpu_model || svcRes?.gpu_name || null,
          origin: 'dashboard',
          status: rt.status,
          canStop: true,
          gpuPct: null,
          gpuTempC: null,
          vramUsedGb: toGb(svcRes?.vram_used_gb, svcRes?.vram_used_mb),
          vramTotalGb: toGb(svcRes?.vram_total_gb, svcRes?.vram_total_mb),
          cpuPct: null,
          cpuCores: svcRes?.cpu_cores ?? null,
          ramUsedGb: toGb(svcRes?.ram_used_gb, svcRes?.ram_used_mb),
          ramTotalGb: toGb(svcRes?.ram_total_gb, svcRes?.ram_total_mb),
          diskUsedGb: toGb(svcRes?.disk_used_gb, null),
          diskTotalGb: toGb(svcRes?.disk_total_gb, null),
          hasLiveLoad: Boolean(svcRes),
        });
      }
    }

    return result;
  }, [dashboard, machinesSnap, lang, t]);

  const usage = machinesSnap?.usage ?? dashboard?.usage;
  const activeCount = Math.max(rows.length, usage?.active_assignments ?? 0);
  const activeAccount = dashboard?.accounts?.find((a) => a.is_active) ?? null;

  const handleProbe = async () => {
    setProbing(true);
    try {
      const snap = await probeMachineLoad();
      setMachinesSnap(snap);
    } finally {
      setProbing(false);
    }
  };

  const handleStop = async (row: MergedMachineRow) => {
    if (stoppingKeys.has(row.key)) return;
    setStoppingKeys((prev) => new Set(prev).add(row.key));
    setStopError(null);
    try {
      if (row.machineId) {
        await stopMachine(row.machineId);
      } else if (row.serviceId) {
        await stopService(row.serviceId);
      }
      await loadAll(true);
    } catch (err) {
      setStopError(formatUserError(err, t));
    } finally {
      setStoppingKeys((prev) => {
        const next = new Set(prev);
        next.delete(row.key);
        return next;
      });
    }
  };

  const balanceText =
    usage?.balance_cu != null && Number.isFinite(usage.balance_cu)
      ? `${usage.balance_cu.toFixed(1)} CU`
      : '—';
  const burnText =
    usage?.usage_rate_per_hour != null && usage.usage_rate_per_hour > 0
      ? `-${usage.usage_rate_per_hour.toFixed(1)} CU/h`
      : lang === 'tr'
        ? 'Boşta'
        : 'Idle';

  return (
    <div className="tray-detail-shell" data-testid="tray-detail-view">
      <header className="tray-detail-header">
        <div className="tray-detail-brand">
          <img
            src="./app-icon.png"
            alt="Colab Dashboard"
            className="tray-detail-logo"
            width={24}
            height={24}
          />
          <div>
            <div className="tray-detail-title">
              {lang === 'tr' ? 'Açık Makineler & Kaynaklar' : 'Active Machines & Resources'}
            </div>
            {activeAccount?.email && (
              <div className="tray-detail-sub">{activeAccount.email}</div>
            )}
          </div>
        </div>
        <div className="tray-detail-actions">
          <span
            className={`tray-count-pill ${activeCount > 0 ? 'active' : 'idle'}`}
            data-testid="tray-detail-count"
          >
            <Server size={12} />
            {activeCount}
          </span>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={() => void loadAll(true)}
            disabled={refreshing}
            title={lang === 'tr' ? 'Yenile' : 'Refresh'}
          >
            <RefreshCw size={13} className={refreshing ? 'spin' : ''} />
          </button>
          <button
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => void openMainDashboard('machines')}
          >
            <ExternalLink size={12} />
            {lang === 'tr' ? 'Paneli Aç' : 'Open App'}
          </button>
        </div>
      </header>

      <div className="tray-detail-summary">
        <div className="tray-kpi">
          <span className="tray-kpi-label">
            <Zap size={12} />
            {lang === 'tr' ? 'Kredi Bakiyesi' : 'CU Balance'}
          </span>
          <strong className="tray-kpi-val">{balanceText}</strong>
        </div>
        <div className="tray-kpi">
          <span className="tray-kpi-label">
            <Activity size={12} />
            {lang === 'tr' ? 'Tüketim Hızı' : 'Burn Rate'}
          </span>
          <strong className="tray-kpi-val">{burnText}</strong>
        </div>
      </div>

      <main className="tray-detail-body">
        {stopError && (
          <div className="service-error-box" role="alert">
            {stopError}
          </div>
        )}
        {loading ? (
          <div className="tray-detail-empty">
            <Loader2 size={18} className="spin" />
            <span>{lang === 'tr' ? 'Makine durumu yükleniyor…' : 'Loading machines…'}</span>
          </div>
        ) : rows.length === 0 ? (
          <div className="tray-detail-empty">
            <Server size={22} />
            <div>
              <strong>
                {lang === 'tr' ? 'Açık makine yok' : 'No active machines'}
              </strong>
              <p>
                {lang === 'tr'
                  ? 'Bir servis veya Colab oturumu başlattığınızda kaynak kullanımı burada canlı görünür.'
                  : 'Start a service or Colab session to monitor live resource usage here.'}
              </p>
            </div>
          </div>
        ) : (
          <div className="tray-machine-list">
            {rows.map((row) => {
              const vramPct = pct(row.vramUsedGb, row.vramTotalGb);
              const ramPct = pct(row.ramUsedGb, row.ramTotalGb);
              const diskPct = pct(row.diskUsedGb, row.diskTotalGb);
              const cpuText =
                row.cpuPct != null
                  ? `${row.cpuPct.toFixed(0)}%${row.cpuCores ? ` (${row.cpuCores}c)` : ''}`
                  : row.cpuCores != null
                    ? `${row.cpuCores} ${t.services.resources.coresUnit}`
                    : '—';

              return (
                <article key={row.key} className="tray-machine-card">
                  <div className="tray-machine-head">
                    <div className="tray-machine-meta">
                      <span className={`status-badge ${row.status}`}>
                        <span className="status-dot" />
                        {row.title}
                      </span>
                      {row.hardware && (
                        <span className="tray-hw-pill">{row.hardware}</span>
                      )}
                      {row.gpuTempC != null && (
                        <span className="tray-temp-pill">
                          <Thermometer size={11} />
                          {row.gpuTempC.toFixed(0)}°C
                        </span>
                      )}
                    </div>
                    <div className="tray-machine-btns">
                      {row.machineId && (
                        <button
                          type="button"
                          className="btn btn-xs btn-ghost"
                          disabled={probing}
                          onClick={() => void handleProbe()}
                          aria-label={t.machines.refresh}
                          title={t.machines.refresh}
                        >
                          <RefreshCw
                            size={11}
                            className={probing ? 'spin' : ''}
                          />
                        </button>
                      )}
                      {row.canStop && (
                        <button
                          type="button"
                          className="btn btn-xs btn-danger-soft"
                          disabled={stoppingKeys.has(row.key)}
                          onClick={() => void handleStop(row)}
                          aria-label={t.services.stop}
                          title={t.services.stop}
                        >
                          <Square size={10} />
                        </button>
                      )}
                    </div>
                  </div>

                  {row.hasLiveLoad ? (
                    <div className="tray-meters-grid">
                      <ResourceBar
                        label={t.machines.gpuUtil}
                        icon={<Gauge size={11} />}
                        valuePct={row.gpuPct}
                        text={row.gpuPct != null ? `${row.gpuPct.toFixed(0)}%` : '—'}
                      />
                      <ResourceBar
                        label={t.machines.vram}
                        icon={<Activity size={11} />}
                        valuePct={vramPct}
                        text={fmtGbPair(row.vramUsedGb, row.vramTotalGb)}
                      />
                      <ResourceBar
                        label={t.machines.cpu}
                        icon={<Cpu size={11} />}
                        valuePct={row.cpuPct}
                        text={cpuText}
                      />
                      <ResourceBar
                        label={t.machines.ram}
                        icon={<MemoryStick size={11} />}
                        valuePct={ramPct}
                        text={fmtGbPair(row.ramUsedGb, row.ramTotalGb)}
                      />
                      <ResourceBar
                        label={t.machines.disk}
                        icon={<HardDrive size={11} />}
                        valuePct={diskPct}
                        text={fmtGbPair(row.diskUsedGb, row.diskTotalGb)}
                      />
                    </div>
                  ) : (
                    <div className="tray-machine-collecting">
                      <Loader2 size={12} className="spin" />
                      <span>{t.services.resources.collecting}</span>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )}
      </main>
    </div>
  );
};
