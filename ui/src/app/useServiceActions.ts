import { useState } from 'react';
import type { AppConfig, ServiceConfig, ServiceId } from '../types/api';
import { formatUserError } from '../i18n/errorMessages';
import { killAllVms, startService, stopService, stopServices, updateConfig } from '../api/tauri';
import { normalizeDashboardState } from './dashboardState';
import type { DashboardData } from './useDashboardData';
import type { ShowToast } from './useToast';

/** Service start/stop and per-service config edits (optimistic, saved serially). */
export function useServiceActions(
  dashboard: DashboardData,
  showToast: ShowToast,
  syncLogs: () => Promise<void>
) {
  const {
    state,
    setState,
    t,
    syncState,
    mutationEpochRef,
    desiredConfigRef,
    configSaveChainRef,
    configSavesInFlightRef,
  } = dashboard;
  const [busyService, setBusyService] = useState<Record<ServiceId, boolean>>({
    qwen_vl: false,
    flux: false,
    tts_tr: false,
    blender: false,
  });

  const handleServiceConfigPatch = async (
    serviceId: ServiceId,
    patch: Partial<ServiceConfig>
  ) => {
    if (!state) return;
    const base = desiredConfigRef.current ?? state.config;
    const nextConfig: AppConfig = {
      ...base,
      services: {
        ...base.services,
        [serviceId]: {
          ...base.services[serviceId],
          ...patch,
        },
      },
    };
    desiredConfigRef.current = nextConfig;
    configSavesInFlightRef.current += 1;
    mutationEpochRef.current += 1;
    setState((prev) => (prev ? { ...prev, config: nextConfig } : prev));

    // Send only this edit: the backend merges it into its latest config, so the save cannot
    // overwrite fields (custom models, tour progress) changed elsewhere since the UI loaded.
    const run = configSaveChainRef.current.then(() =>
      updateConfig({ services: { [serviceId]: patch } })
    );
    configSaveChainRef.current = run.catch(() => undefined);
    let failed = false;
    try {
      const saved = await run;
      mutationEpochRef.current += 1;
      if (configSavesInFlightRef.current === 1) {
        setState((prev) => (prev ? { ...prev, config: saved } : prev));
      }
    } catch (e) {
      failed = true;
      showToast(formatUserError(e, t), 'error');
    } finally {
      configSavesInFlightRef.current -= 1;
      if (configSavesInFlightRef.current === 0) {
        desiredConfigRef.current = null;
        // Roll the optimistic edit back to whatever the backend actually holds.
        if (failed) void syncState();
      }
    }
  };

  const handleStartService = async (serviceId: ServiceId) => {
    mutationEpochRef.current += 1;
    setBusyService((b) => ({ ...b, [serviceId]: true }));
    try {
      const next = await startService(serviceId);
      mutationEpochRef.current += 1;
      setState(normalizeDashboardState(next));
      void syncLogs();
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    } finally {
      setBusyService((b) => ({ ...b, [serviceId]: false }));
    }
  };

  const handleStopService = async (serviceId: ServiceId) => {
    mutationEpochRef.current += 1;
    setBusyService((b) => ({ ...b, [serviceId]: true }));
    try {
      const next = await stopService(serviceId);
      mutationEpochRef.current += 1;
      setState(normalizeDashboardState(next));
      void syncLogs();
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    } finally {
      setBusyService((b) => ({ ...b, [serviceId]: false }));
    }
  };

  const handleStopSelectedVms = async (ids: ServiceId[], stopAll: boolean) => {
    if (ids.length === 0 && !stopAll) return;
    mutationEpochRef.current += 1;
    try {
      const next = stopAll
        ? await killAllVms()
        : ids.length === 1
        ? await stopService(ids[0])
        : await stopServices(ids);
      mutationEpochRef.current += 1;
      setState(normalizeDashboardState(next));
      void syncLogs();
      showToast(
        stopAll
          ? t.toasts.allVmsStopped
          : t.toasts.vmsStoppedCount.replace('{count}', String(ids.length))
      );
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    }
  };

  return {
    busyService,
    handleServiceConfigPatch,
    handleStartService,
    handleStopService,
    handleStopSelectedVms,
  };
}
