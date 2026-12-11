import React, { useEffect, useState } from 'react';
import {
  Box,
  Check,
  Clock,
  ExternalLink,
  HardDrive,
  Image as ImageIcon,
  Loader2,
  MessageSquare,
  Play,
  Square,
  Volume2,
} from 'lucide-react';
import { openExternalUrl } from '../api/tauri';
import type {
  DriveConnectionState,
  DriveStatus,
  GpuType,
  ModelEntry,
  ServiceConfig,
  ServiceId,
  ServiceRuntimeState,
  VmResources,
} from '../types/api';
import type { Translations } from '../i18n/translations';
import {
  buildGpuOptions,
  getFallbackGpuButtons,
  getGpuSpec,
  GPU_SPECS,
  pickGpuForModel,
} from '../lib/gpu';
import { DarkSelect, type DarkSelectOption } from './DarkSelect';
import { computeBootPercent, getBootStageLabel } from './WakeStatusCard';
import { formatStatusMessage, formatUserError, mentionsRunningVm } from '../i18n/errorMessages';
import { formatNumber } from '../lib/format';
import { BlenderCardExtras } from './BlenderCardExtras';

const ICON_BOX_CLASS: Record<ServiceId, string> = {
  qwen_vl: 'qwen',
  flux: 'flux',
  tts_tr: 'tts',
  blender: 'blender',
};

interface ServiceCardProps {
  serviceId: ServiceId;
  config: ServiceConfig;
  runtime: ServiceRuntimeState;
  models: ModelEntry[];
  eligibleGpus?: GpuType[] | null;
  occupiedGpus?: GpuType[];
  t: Translations;
  busy: boolean;
  useDriveCache?: boolean;
  driveStatus?: DriveStatus;
  driveAuthUrl?: string | null;
  onConfirmDriveAuth?: () => Promise<DriveConnectionState | void>;
  onConfigChange: (patch: Partial<ServiceConfig>) => void;
  onStart: () => void;
  onStop: () => void;
  onOpenPlayground: () => void;
}

function computeRemainingSecs(
  lastActivityIso: string | null,
  idleTimeoutMinutes: number,
  nowMs: number
): number | null {
  if (!lastActivityIso) return null;
  const parsed = Date.parse(lastActivityIso);
  if (Number.isNaN(parsed)) return null;
  const elapsedSecs = Math.floor((nowMs - parsed) / 1000);
  const totalSecs = idleTimeoutMinutes * 60;
  // Clamp: a stale clock or a VM clock ahead of ours must not show more than the full timeout.
  return Math.max(0, Math.min(totalSecs, totalSecs - elapsedSecs));
}

function formatCountdown(secs: number | null): string {
  if (secs == null) return '—';
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m}:${s.toString().padStart(2, '0')}`;
}

function resolveResources(runtime: ServiceRuntimeState): VmResources | null {
  const res = runtime.resources ?? runtime.system_resources ?? runtime.vm_resources ?? null;
  if (!res) return null;
  const hasAny =
    Boolean((res.gpu_model || res.gpu_name || '').trim()) ||
    res.vram_used_mb != null ||
    res.vram_total_mb != null ||
    res.vram_used_gb != null ||
    res.vram_total_gb != null ||
    res.ram_used_mb != null ||
    res.ram_total_mb != null ||
    res.ram_used_gb != null ||
    res.ram_total_gb != null ||
    res.disk_used_gb != null ||
    res.disk_total_gb != null ||
    res.cpu_cores != null;
  return hasAny ? res : null;
}

function toFiniteGb(
  gbVal: number | null | undefined,
  mbVal: number | null | undefined
): number | null {
  if (gbVal != null && Number.isFinite(gbVal) && gbVal >= 0) return gbVal;
  if (mbVal != null && Number.isFinite(mbVal) && mbVal >= 0) return mbVal / 1024;
  return null;
}

function formatCapacity(
  usedGb: number | null,
  totalGb: number | null,
  loc: string
): { text: string; pct: number | null } {
  if (totalGb == null || !Number.isFinite(totalGb) || totalGb <= 0) {
    return { text: '—', pct: null };
  }
  const safeUsed =
    usedGb != null && Number.isFinite(usedGb) && usedGb >= 0 ? usedGb : null;
  if (safeUsed == null) {
    return { text: `— / ${formatNumber(totalGb, loc, 1)} GB`, pct: null };
  }
  const rawPct = (safeUsed / totalGb) * 100;
  const pct = Number.isFinite(rawPct) ? Math.max(0, Math.min(100, rawPct)) : 0;
  return {
    text: `${formatNumber(safeUsed, loc, 1)} / ${formatNumber(totalGb, loc, 1)} GB`,
    pct,
  };
}

export const ServiceCard: React.FC<ServiceCardProps> = ({
  serviceId,
  config,
  runtime,
  models,
  eligibleGpus = null,
  occupiedGpus = [],
  t,
  busy,
  useDriveCache,
  driveStatus = 'disabled',
  driveAuthUrl,
  onConfirmDriveAuth,
  onConfigChange,
  onStart,
  onStop,
  onOpenPlayground,
}) => {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [driveConfirming, setDriveConfirming] = useState(false);
  const [driveConfirmError, setDriveConfirmError] = useState<string | null>(null);
  const meta = t.services[serviceId];
  const isRunning = runtime.status === 'running';
  const isStarting = runtime.status === 'starting';
  const isTransitioning = isStarting || runtime.status === 'stopping';
  const isActive = isRunning || isTransitioning;
  const selectedModel = models.find((m) => m.id === config.selected_model_id);
  const currentGpuSpec = getGpuSpec(config.gpu);
  const gpuOptions = buildGpuOptions(
    config.gpu,
    selectedModel,
    eligibleGpus,
    occupiedGpus,
    t.services.gpuBusy
  );
  const vramInsufficient =
    selectedModel != null && currentGpuSpec.vramGb < selectedModel.vram_gb;
  const fallbackGpuButtons = getFallbackGpuButtons(
    config.gpu,
    selectedModel,
    eligibleGpus,
    occupiedGpus
  );

  useEffect(() => {
    if (!isRunning) return;
    // nowMs is otherwise frozen since mount / the last running period.
    setNowMs(Date.now());
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [isRunning]);

  useEffect(() => {
    if (driveStatus !== 'auth_required') {
      setDriveConfirmError(null);
    }
  }, [driveStatus]);

  const remainingSecs = isRunning
    ? computeRemainingSecs(
        runtime.last_activity_at ?? runtime.started_at,
        config.idle_timeout_minutes,
        nowMs
      )
    : null;

  const modelOptions: DarkSelectOption[] = models.map((m) => ({
    value: m.id,
    label: m.name,
    badge: m.recommended_gpu,
  }));

  const iconBoxClass = ICON_BOX_CLASS[serviceId];
  const isBlender = serviceId === 'blender';

  const progress = runtime.progress;
  const showProgress =
    isStarting ||
    (progress != null &&
      progress.stage !== 'idle' &&
      progress.stage !== 'ready' &&
      progress.stage !== 'error');

  const pct = computeBootPercent(runtime);
  const stageLabel = progress ? getBootStageLabel(progress.stage, t) : t.services.starting;
  const res = isRunning ? resolveResources(runtime) : null;
  const gpuLabel = res ? (res.gpu_model || res.gpu_name || '').trim() || '—' : '—';
  const vram = res
    ? formatCapacity(
        toFiniteGb(res.vram_used_gb, res.vram_used_mb),
        toFiniteGb(res.vram_total_gb, res.vram_total_mb),
        t.locale
      )
    : { text: '—', pct: null };
  const ram = res
    ? formatCapacity(
        toFiniteGb(res.ram_used_gb, res.ram_used_mb),
        toFiniteGb(res.ram_total_gb, res.ram_total_mb),
        t.locale
      )
    : { text: '—', pct: null };
  const disk = res
    ? formatCapacity(
        toFiniteGb(res.disk_used_gb, null),
        toFiniteGb(res.disk_total_gb, null),
        t.locale
      )
    : { text: '—', pct: null };
  const cpuText =
    res && res.cpu_cores != null && Number.isFinite(res.cpu_cores) && res.cpu_cores > 0
      ? `${Math.round(res.cpu_cores)} ${t.services.resources.coresUnit}`
      : '—';

  return (
    <div className={`card service-${runtime.status}`} data-testid={`service-card-${serviceId}`}>
      <div className="service-card-top">
        <div className="service-title-wrap">
          <div className={`service-icon-box ${iconBoxClass}`}>
            {serviceId === 'qwen_vl' && <MessageSquare size={17} />}
            {serviceId === 'flux' && <ImageIcon size={17} />}
            {serviceId === 'tts_tr' && <Volume2 size={17} />}
            {isBlender && <Box size={17} />}
          </div>
          <h3>{meta.title}</h3>
        </div>

        <span className={`status-badge ${runtime.status}`}>
          <span className="status-dot" />
          {t.status[runtime.status]}
        </span>
      </div>

      {runtime.fallback_from_model_id && (
        <div
          className="compact-tags"
          style={{ marginTop: -4, marginBottom: 6 }}
          data-testid={`service-fallback-badge-${serviceId}`}
        >
          <span className="meta-tag warn">
            {t.quickLaunch.fallbackActiveNotice.replace('{model}', runtime.fallback_from_model_id)}
          </span>
        </div>
      )}

      {/* Model Selector */}
      <div className="field">
        <label>
          <span>{t.services.model}</span>
          {selectedModel && (
            <span className="compact-tags">
              <span className="meta-tag">~{selectedModel.vram_gb}GB</span>
              {selectedModel.requires_hf_token && (
                <span className="meta-tag warn">{t.services.hfTokenTag}</span>
              )}
              {(serviceId === 'qwen_vl' || serviceId === 'flux') && !selectedModel.is_custom && (
                <span
                  className={`meta-tag${selectedModel.uncensored ? ' warn' : ''}`}
                  data-testid={`model-censor-tag-${serviceId}`}
                >
                  {selectedModel.uncensored ? t.services.uncensoredTag : t.services.standardTag}
                </span>
              )}
            </span>
          )}
        </label>
        <DarkSelect
          value={config.selected_model_id}
          options={modelOptions}
          disabled={isActive}
          ariaLabel={t.services.model}
          onChange={(val) => {
            const nextModel = models.find((m) => m.id === val);
            if (nextModel) {
              const autoGpu = pickGpuForModel(config.gpu, nextModel, eligibleGpus);
              if (autoGpu) {
                const nextSpec = getGpuSpec(autoGpu);
                onConfigChange({
                  selected_model_id: val,
                  gpu: autoGpu,
                  high_mem: nextSpec.supportsHighMem ? config.high_mem : false,
                });
                return;
              }
            }
            onConfigChange({ selected_model_id: val });
          }}
        />
      </div>

      {/* GPU + High-RAM */}
      <div className="row-2">
        <div className="field">
          <label>
            <span>{t.services.gpu}</span>
            <span className="compact-tags">
              <span className={`meta-tag${vramInsufficient ? ' warn' : ''}`}>
                {currentGpuSpec.vramGb}GB
              </span>
            </span>
          </label>
          <DarkSelect
            value={config.gpu}
            options={gpuOptions}
            disabled={isActive}
            ariaLabel={t.services.gpu}
            onChange={(val) => {
              const nextGpu = val as GpuType;
              const nextSpec = getGpuSpec(nextGpu);
              onConfigChange({
                gpu: nextGpu,
                ...(nextSpec.supportsHighMem ? {} : { high_mem: false }),
              });
            }}
          />
        </div>

        <div className="field">
          <label>{t.services.highRam}</label>
          <div className="toggle-row" style={{ height: 36 }}>
            <span className="toggle-label" style={{ fontSize: 12 }}>
              {!currentGpuSpec.supportsHighMem
                ? '—'
                : config.high_mem
                  ? t.services.highRamOn
                  : t.services.highRamOff}
            </span>
            <button
              type="button"
              role="switch"
              aria-checked={currentGpuSpec.supportsHighMem && config.high_mem}
              className={`switch ${currentGpuSpec.supportsHighMem && config.high_mem ? 'on' : ''}`}
              disabled={isActive || !currentGpuSpec.supportsHighMem}
              onClick={() => onConfigChange({ high_mem: !config.high_mem })}
              aria-label={t.services.highRam}
            />
          </div>
        </div>
      </div>

      {/* Retry GPUs (selective fallback) */}
      <div className="field" data-testid={`service-retry-gpus-${serviceId}`}>
        <label>
          <span>{t.services.retryGpus}</span>
          <span className="compact-tags">
            <span className="meta-tag">
              {(config.retry_gpus?.length ?? 0) > 0
                ? config.retry_gpus!.join(', ')
                : t.services.retryAuto}
            </span>
          </span>
        </label>
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
          {GPU_SPECS.filter((spec) => {
            if (spec.id === config.gpu) return false;
            if (eligibleGpus && eligibleGpus.length > 0 && !eligibleGpus.includes(spec.id)) {
              return false;
            }
            return true;
          }).map((spec) => {
            const currentRetry = config.retry_gpus ?? [];
            const selected = currentRetry.includes(spec.id);
            const busyOther = occupiedGpus.includes(spec.id);
            return (
              <button
                key={spec.id}
                type="button"
                className={`btn btn-sm${selected ? ' btn-primary' : ''}`}
                disabled={isActive}
                title={`${spec.label} (${spec.vramGb} GB)${busyOther ? ` · ${t.services.gpuBusy}` : ''}`}
                onClick={() => {
                  const next = selected
                    ? currentRetry.filter((g) => g !== spec.id)
                    : [...currentRetry, spec.id];
                  onConfigChange({ retry_gpus: next });
                }}
              >
                {spec.id}
              </button>
            );
          })}
        </div>
      </div>

      {vramInsufficient && selectedModel && !isActive && (
        <div
          className="service-error-box"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
            padding: '6px 10px',
          }}
        >
          <span>
            {currentGpuSpec.id} ({currentGpuSpec.vramGb} GB) &lt; ~{selectedModel.vram_gb} GB VRAM
          </span>
          <button
            type="button"
            className="btn btn-sm"
            disabled={busy}
            onClick={() => {
              const recSpec = getGpuSpec(selectedModel.recommended_gpu);
              onConfigChange({
                gpu: selectedModel.recommended_gpu,
                high_mem: recSpec.supportsHighMem ? config.high_mem : false,
              });
            }}
          >
            {selectedModel.recommended_gpu}
          </button>
        </div>
      )}

      {/* Inline Boot & Model Load Progress */}
      {showProgress && (
        <div className="boot-progress-box">
          <div className="boot-progress-top">
            <span className="boot-progress-stage">
              <Loader2 size={12} className="spin" color="#fbbf24" />
              <span>
                {stageLabel}
                {progress?.percent != null ? ` (${pct}%)` : ''}
              </span>
            </span>
            {progress && progress.stage_total > 0 && (
              <span className="boot-progress-step">
                {progress.stage_index}/{progress.stage_total}
              </span>
            )}
          </div>
          <div className="progress-track">
            <div className="progress-fill" style={{ width: `${pct}%` }} />
          </div>
          {(progress?.detail || progress?.last_log_line) && (
            <div
              className="boot-progress-log"
              title={progress.last_log_line ?? progress.detail ?? ''}
            >
              {progress.detail ?? progress.last_log_line}
            </div>
          )}
        </div>
      )}

      {!isBlender &&
        useDriveCache &&
        driveStatus === 'auth_required' &&
        driveAuthUrl &&
        (isStarting || progress?.stage === 'mounting_drive') && (
          <div className="drive-auth-box" data-testid={`service-drive-auth-${serviceId}`}>
            <p className="drive-auth-prompt">{t.drive.authRequiredBody}</p>
            <div className="drive-auth-actions">
              <a
                href={driveAuthUrl}
                onClick={(e) => {
                  e.preventDefault();
                  void openExternalUrl(driveAuthUrl);
                }}
                className="btn btn-sm"
              >
                <ExternalLink size={12} />
                {t.drive.openUrl}
              </a>
              {onConfirmDriveAuth && (
                <button
                  type="button"
                  className="btn btn-sm btn-success"
                  disabled={driveConfirming}
                  onClick={async () => {
                    setDriveConfirming(true);
                    setDriveConfirmError(null);
                    try {
                      await onConfirmDriveAuth();
                    } catch (err) {
                      setDriveConfirmError(formatUserError(err, t));
                    } finally {
                      setDriveConfirming(false);
                    }
                  }}
                >
                  <Check size={12} />
                  {driveConfirming ? t.drive.confirming : t.drive.confirmAuth}
                </button>
              )}
            </div>
            {driveConfirmError && <div className="service-error-box">{driveConfirmError}</div>}
          </div>
        )}

      {/* Live VM System Resources */}
      {isRunning && res && (
        <div className="vm-resources-box" data-testid={`service-resources-${serviceId}`}>
          <div className="vm-resource-header">
            <span className="vm-resource-gpu-label">{t.services.resources.gpu}</span>
            <span className="vm-resource-gpu-value" title={gpuLabel}>
              {gpuLabel}
            </span>
          </div>
          <div className="vm-resource-grid">
            <div className="vm-resource-row">
              <div className="vm-resource-line">
                <span className="vm-resource-key">{t.services.resources.vram}</span>
                <span className="vm-resource-val">{vram.text}</span>
              </div>
              {vram.pct != null && (
                <div className="vm-resource-track">
                  <div className="vm-resource-fill" style={{ width: `${vram.pct.toFixed(1)}%` }} />
                </div>
              )}
            </div>
            <div className="vm-resource-row">
              <div className="vm-resource-line">
                <span className="vm-resource-key">{t.services.resources.ram}</span>
                <span className="vm-resource-val">{ram.text}</span>
              </div>
              {ram.pct != null && (
                <div className="vm-resource-track">
                  <div className="vm-resource-fill" style={{ width: `${ram.pct.toFixed(1)}%` }} />
                </div>
              )}
            </div>
            <div className="vm-resource-row">
              <div className="vm-resource-line">
                <span className="vm-resource-key">{t.services.resources.disk}</span>
                <span className="vm-resource-val">{disk.text}</span>
              </div>
              {disk.pct != null && (
                <div className="vm-resource-track">
                  <div className="vm-resource-fill" style={{ width: `${disk.pct.toFixed(1)}%` }} />
                </div>
              )}
            </div>
            <div className="vm-resource-row">
              <div className="vm-resource-line">
                <span className="vm-resource-key">{t.services.resources.cpu}</span>
                <span className="vm-resource-val">{cpuText}</span>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Idle Countdown & Port */}
      <div className="service-meta">
        <span style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
          <Clock size={13} color={isRunning ? '#34d399' : '#64748b'} />
          {isRunning ? (
            <>
              {t.services.idleRemaining}:{' '}
              <strong style={{ color: '#e2e8f0', fontVariantNumeric: 'tabular-nums' }}>
                {formatCountdown(remainingSecs)}
              </strong>
            </>
          ) : (
            <>
              {t.services.idleSleeping}:{' '}
              <strong>
                {config.idle_timeout_minutes} {t.settings.minutesUnit}
              </strong>
            </>
          )}
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
          {!isBlender && useDriveCache !== undefined && (
            <span
              className={`drive-chip ${useDriveCache ? driveStatus : 'off'}`}
              data-testid="service-drive-indicator"
            >
              <HardDrive size={11} />
              <span>{useDriveCache ? t.services.driveStatus[driveStatus] : t.services.driveStatus.off}</span>
            </span>
          )}
          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--text-muted)' }}>
            :{config.local_port}
          </span>
        </span>
      </div>

      {runtime.error_message && (
        <div className="service-error-box" role="alert" data-testid="service-runtime-error">
          <div>{formatStatusMessage(runtime.error_message, t)}</div>
          <div className="service-error-hint">
            {mentionsRunningVm(runtime.error_message, runtime.error_code)
              ? t.services.errorHintRunning
              : t.services.errorHint}
          </div>
          {/503|service unavailable|capacity/i.test(runtime.error_message) &&
            !isActive &&
            fallbackGpuButtons.length > 0 && (
              <div style={{ display: 'flex', gap: 6, marginTop: 8, flexWrap: 'wrap' }}>
                {fallbackGpuButtons.map((altSpec) => (
                  <button
                    key={altSpec.id}
                    type="button"
                    className="btn btn-sm"
                    disabled={busy}
                    onClick={() => onConfigChange({ gpu: altSpec.id, high_mem: false })}
                  >
                    {altSpec.id} ({altSpec.vramGb} GB)
                  </button>
                ))}
              </div>
            )}
        </div>
      )}

      {/* Actions */}
      <div className="service-actions">
        {!isActive ? (
          <button
            type="button"
            className="btn btn-success"
            disabled={busy}
            onClick={onStart}
          >
            {busy ? <Loader2 size={14} className="spin" /> : <Play size={14} />}
            {busy ? t.services.starting : t.services.start}
          </button>
        ) : (
          <button
            type="button"
            className="btn btn-danger-soft"
            disabled={busy || runtime.status === 'stopping'}
            onClick={onStop}
          >
            {busy || runtime.status === 'stopping' ? (
              <Loader2 size={14} className="spin" />
            ) : (
              <Square size={14} />
            )}
            {busy || runtime.status === 'stopping' ? t.services.stopping : t.services.stop}
          </button>
        )}

        {!isBlender && (
          <button
            type="button"
            className="btn"
            style={{ flex: '0 0 auto' }}
            onClick={onOpenPlayground}
            title={t.services.openPlayground}
          >
            <ExternalLink size={14} />
            {t.services.openPlayground}
          </button>
        )}
      </div>

      {isBlender && <BlenderCardExtras t={t} runtime={runtime} />}
    </div>
  );
};
