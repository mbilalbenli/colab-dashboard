import type { AppConfig, DriveConnectionState, ModelEntry } from '../types/api';
import { translations } from '../i18n/translations';
import { formatUserError } from '../i18n/errorMessages';
import {
  addCustomModel,
  confirmDriveAuth,
  connectDrive,
  diffConfig,
  getDashboardState,
  removeCustomModel,
  setupPersistentDrive,
  updateConfig,
} from '../api/tauri';
import { applyDriveState, buildRouterUrls, normalizeDashboardState } from './dashboardState';
import type { DashboardData } from './useDashboardData';
import type { ShowToast } from './useToast';

/** App settings saves, Drive connection flows and the custom model catalog. */
export function useConfigActions(dashboard: DashboardData, showToast: ShowToast) {
  const { state, setState, t, mutationEpochRef } = dashboard;

  // Callers pass a full config built from the copy they rendered (`state.config`); only the
  // fields that differ from it are sent, so a stale copy cannot overwrite custom models or tour
  // progress another writer stored meanwhile.
  const handleSaveConfig = async (nextConfig: AppConfig) => {
    mutationEpochRef.current += 1;
    try {
      const saved = await updateConfig(state ? diffConfig(state.config, nextConfig) : nextConfig);
      mutationEpochRef.current += 1;
      const urls = buildRouterUrls(saved.api_port);
      const portToken = `:${saved.api_port}/`;
      try {
        const fresh = await getDashboardState();
        setState(
          normalizeDashboardState({
            ...fresh,
            config: saved,
            api_base_url:
              fresh.api_base_url && fresh.api_base_url.includes(portToken)
                ? fresh.api_base_url
                : urls.api_base_url,
            openai_base_url:
              fresh.openai_base_url && fresh.openai_base_url.includes(portToken)
                ? fresh.openai_base_url
                : urls.openai_base_url,
            anthropic_base_url:
              fresh.anthropic_base_url && fresh.anthropic_base_url.includes(portToken)
                ? fresh.anthropic_base_url
                : urls.anthropic_base_url,
          })
        );
      } catch {
        setState((prev) =>
          prev
            ? {
                ...prev,
                config: saved,
                ...urls,
                drive_status: saved.use_drive_cache
                  ? prev.drive_status === 'disabled' || prev.drive_status === 'error'
                    ? 'configured'
                    : prev.drive_status ?? 'configured'
                  : 'disabled',
                drive_auth_url: saved.use_drive_cache ? prev.drive_auth_url ?? null : null,
                drive_error: saved.use_drive_cache ? prev.drive_error ?? null : null,
                drive_cache_path: saved.drive_cache_path,
              }
            : prev
        );
      }
      showToast(translations[saved.language].settings.saved);
    } catch (err) {
      showToast(formatUserError(err, t), 'error');
      throw err;
    }
  };

  const handleConnectDrive = async (): Promise<DriveConnectionState> => {
    mutationEpochRef.current += 1;
    try {
      const drive = await connectDrive();
      mutationEpochRef.current += 1;
      setState((prev) =>
        prev && drive
          ? {
              ...prev,
              config:
                drive.drive_status !== 'disabled' && !prev.config.use_drive_cache
                  ? { ...prev.config, use_drive_cache: true }
                  : prev.config,
              drive_status: drive.drive_status,
              drive_auth_url: drive.drive_auth_url,
              drive_error: drive.drive_error,
              drive_cache_path: drive.drive_cache_path,
            }
          : prev
      );
      return drive;
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleConfirmDriveAuth = async (): Promise<DriveConnectionState> => {
    mutationEpochRef.current += 1;
    try {
      const drive = await confirmDriveAuth();
      mutationEpochRef.current += 1;
      setState((prev) => (prev ? applyDriveState(prev, drive) : prev));
      return drive;
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleToggleFastMode = async (enabled: boolean): Promise<void> => {
    if (!state) return;
    await handleSaveConfig({
      ...state.config,
      fast_gpu_fallback: enabled,
    });
  };

  const handleSetupPersistentDriveFromBar = async (): Promise<void> => {
    mutationEpochRef.current += 1;
    try {
      const drive = await setupPersistentDrive();
      mutationEpochRef.current += 1;
      setState((prev) => (prev ? applyDriveState(prev, drive) : prev));
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    }
  };

  // Failures surface as a sanitized toast; the rejection is re-thrown so the form can keep
  // the user's input for a retry.
  const handleAddCustomModel = async (model: ModelEntry) => {
    try {
      const catalog = await addCustomModel(model);
      const fresh = await getDashboardState();
      setState(normalizeDashboardState({ ...fresh, catalog }));
      showToast(t.toasts.customModelAdded);
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleRemoveCustomModel = async (modelId: string) => {
    try {
      const catalog = await removeCustomModel(modelId);
      const fresh = await getDashboardState();
      setState(normalizeDashboardState({ ...fresh, catalog }));
      showToast(t.toasts.customModelRemoved);
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  return {
    handleSaveConfig,
    handleConnectDrive,
    handleConfirmDriveAuth,
    handleToggleFastMode,
    handleSetupPersistentDriveFromBar,
    handleAddCustomModel,
    handleRemoveCustomModel,
  };
}
