import { cacheLanguage, initialLanguage } from './lib/language';
import React, { Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  Code2,
  FileText,
  Image as ImageIcon,
  Info,
  LayoutDashboard,
  Loader2,
  MessageSquare,
  Plug,
  Route,
  Server,
  Settings,
  Volume2,
  X,
} from 'lucide-react';
import type {
  AppConfig,
  ColabAccountSummary,
  ColabSetupStatus,
  DashboardState,
  DriveConnectionState,
  LanguageCode,
  LogEntry,
  McpCallRecord,
  ModelEntry,
  OAuthPendingInfo,
  ServiceConfig,
  ServiceId,
  TourSectionId,
  UsageSnapshot,
} from './types/api';
import { translations } from './i18n/translations';
import { formatUserError } from './i18n/errorMessages';
import { parseEligibleGpus } from './lib/gpu';
import {
  addCustomModel,
  cancelAddAccount,
  checkColabSetup,
  clearLogs,
  completeAddAccount,
  completeTourSection,
  confirmDriveAuth,
  connectDrive,
  dismissOnboarding,
  getCachedUpdateStatus,
  getDashboardState,
  getLogs,
  getMcpActivity,
  importCliAccount,
  isTauriEnv,
  killAllVms,
  refreshAllAccountsUsage,
  refreshUsage,
  removeAccount,
  removeCustomModel,
  resetTutorials,
  saveConfig,
  setupPersistentDrive,
  startAddAccount,
  startService,
  stopService,
  stopServices,
  subscribeToBackendEvents,
  switchAccount,
  switchAccountWithStop,
  syncTutorialSha,
} from './api/tauri';
import { TopBar } from './components/TopBar';
import { QuickLaunchBar } from './components/QuickLaunchBar';
import { DriveAuthBanner } from './components/DriveAuthBanner';
import { OnboardingSetupCard } from './components/OnboardingSetupCard';
import { ServiceCard } from './components/ServiceCard';
import { ActiveVmsPanel } from './components/ActiveVmsPanel';
import { ConsolePanel, type LogFilter } from './components/ConsolePanel';
import { SnippetsDrawer } from './components/SnippetsDrawer';
import { SpotlightTour } from './tour/SpotlightTour';
import { TUTORIAL_SHA } from './tour/tutorialSha';
import { TOUR_SECTION_ORDER } from './tour/tourSteps';
import {
  remainingTourSections,
  shouldAutoStartTour,
  tourExitEffects,
  type TourExit,
} from './tour/guidance';

const ChatPlayground = React.lazy(() =>
  import('./components/ChatPlayground').then((m) => ({ default: m.ChatPlayground }))
);
const FluxPlayground = React.lazy(() =>
  import('./components/FluxPlayground').then((m) => ({ default: m.FluxPlayground }))
);
const TtsPlayground = React.lazy(() =>
  import('./components/TtsPlayground').then((m) => ({ default: m.TtsPlayground }))
);
const McpPage = React.lazy(() =>
  import('./components/McpPage').then((m) => ({ default: m.McpPage }))
);
const RouterPage = React.lazy(() =>
  import('./components/RouterPage').then((m) => ({ default: m.RouterPage }))
);
const MachinesPage = React.lazy(() =>
  import('./components/MachinesPage').then((m) => ({ default: m.MachinesPage }))
);
const LogsPage = React.lazy(() =>
  import('./components/LogsPage').then((m) => ({ default: m.LogsPage }))
);
const SettingsPage = React.lazy(() =>
  import('./components/SettingsPage').then((m) => ({ default: m.SettingsPage }))
);

type ViewId = TourSectionId | 'router' | 'machines';

type ToastTone = 'info' | 'error';

/** Errors carry longer, actionable text, so they stay up longer than confirmations. */
export const TOAST_DURATION_MS: Record<ToastTone, number> = { info: 3000, error: 7000 };

function usageTimestampMs(u: UsageSnapshot | null | undefined): number {
  if (!u) return 0;
  return Date.parse(u.last_refreshed_at ?? u.last_updated_at ?? '') || 0;
}

function emptyUsageSnapshot(accountId: string | null = null): UsageSnapshot {
  return {
    balance_cu: null,
    usage_rate_per_hour: null,
    active_assignments: 0,
    session_cu_spent: 0,
    daily_cu_spent: 0,
    daily_date: '',
    last_updated_at: null,
    last_refreshed_at: null,
    account_id: accountId,
    guardrail_triggered: false,
    guardrail_reason: null,
    raw_output: null,
  };
}

function resolveAccountsUpdateState(
  prev: DashboardState,
  rawAccounts: ColabAccountSummary[]
): Pick<DashboardState, 'accounts' | 'active_account_id' | 'usage'> {
  const list = Array.isArray(rawAccounts) ? rawAccounts : [];
  const active = list.find((a) => a.is_active) ?? null;

  let nextUsage = prev.usage;
  let preservePrevUsageOnActiveRow = false;

  if (!active) {
    nextUsage = prev.active_account_id != null ? emptyUsageSnapshot() : prev.usage;
  } else if (active.id !== prev.active_account_id) {
    nextUsage = active.usage ?? emptyUsageSnapshot(active.id);
  } else if (
    active.usage != null &&
    (usageTimestampMs(active.usage) >= usageTimestampMs(prev.usage) ||
      prev.usage.account_id !== active.id)
  ) {
    nextUsage = active.usage;
  } else if (active.usage != null && prev.usage.account_id === active.id) {
    preservePrevUsageOnActiveRow = true;
  }

  const nextAccounts = preservePrevUsageOnActiveRow
    ? list.map((acc) => (acc.id === active?.id ? { ...acc, usage: prev.usage } : acc))
    : list;

  return {
    accounts: nextAccounts,
    active_account_id: active?.id ?? null,
    usage: nextUsage,
  };
}

function buildRouterUrls(port: number) {
  return {
    api_base_url: `http://127.0.0.1:${port}/v1`,
    openai_base_url: `http://127.0.0.1:${port}/openai/v1`,
    anthropic_base_url: `http://127.0.0.1:${port}/anthropic`,
  };
}

function normalizeDashboardState(raw: DashboardState): DashboardState {
  const port = raw.config?.api_port ?? 8765;
  const fallback = buildRouterUrls(port);
  return {
    ...raw,
    api_base_url: raw.api_base_url || fallback.api_base_url,
    openai_base_url: raw.openai_base_url || fallback.openai_base_url,
    anthropic_base_url: raw.anthropic_base_url || fallback.anthropic_base_url,
    drive_status: raw.drive_status ?? 'disabled',
    drive_auth_url: raw.drive_auth_url ?? null,
    drive_error: raw.drive_error ?? null,
    drive_cache_path: raw.drive_cache_path ?? raw.config.drive_cache_path,
    accounts: Array.isArray(raw.accounts) ? raw.accounts : [],
    active_account_id: raw.active_account_id ?? null,
  };
}

export const App: React.FC = () => {
  const [view, setView] = useState<ViewId>('dashboard');
  const [state, setState] = useState<DashboardState | null>(null);
  const [usageLoading, setUsageLoading] = useState(true);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [mcpRecords, setMcpRecords] = useState<McpCallRecord[]>([]);
  const [consoleFilter, setConsoleFilter] = useState<LogFilter>('all');
  const [busyService, setBusyService] = useState<Record<ServiceId, boolean>>({
    qwen_vl: false,
    flux: false,
    tts_tr: false,
  });
  const [snippetsOpen, setSnippetsOpen] = useState(false);
  const [activeTour, setActiveTour] = useState<TourSectionId | null>(null);
  const [toast, setToast] = useState<{ text: string; tone: ToastTone } | null>(null);
  const [pendingPrompts, setPendingPrompts] = useState<
    Partial<Record<ServiceId, { text: string; token: number } | null>>
  >({});
  const quickLaunchTokenRef = useRef(0);
  const [setupStatus, setSetupStatus] = useState<ColabSetupStatus | null>(null);
  const [setupChecking, setSetupChecking] = useState(false);
  const [onboardingLocalDismissed, setOnboardingLocalDismissed] = useState(false);
  const [onboardingForcedOpen, setOnboardingForcedOpen] = useState(false);
  const [updateInfo, setUpdateInfo] = useState<import('./types/api').UpdateCheckResult | null>(
    null
  );
  const [updateProgress, setUpdateProgress] = useState<
    import('./types/api').UpdateProgressEvent | null
  >(null);

  const shaSyncedRef = useRef(false);
  const setupCheckedRef = useRef(false);
  const promptedSectionsRef = useRef<Set<TourSectionId>>(new Set());
  const mutationEpochRef = useRef(0);
  const oauthAttemptEpochRef = useRef(0);
  // Service-card config edits are applied optimistically and saved serially; while any is in
  // flight, `desiredConfigRef` holds the cumulative config so rapid edits never drop each other.
  const desiredConfigRef = useRef<AppConfig | null>(null);
  const configSaveChainRef = useRef<Promise<unknown>>(Promise.resolve());
  const configSavesInFlightRef = useRef(0);

  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dismissToast = useCallback(() => {
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = null;
    setToast(null);
  }, []);
  const showToast = useCallback((msg: string, tone: ToastTone = 'info') => {
    setToast({ text: msg, tone });
    // One timer for the single toast slot: an older timer must not dismiss a newer toast that
    // happens to carry the same text.
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => {
      toastTimerRef.current = null;
      setToast(null);
    }, TOAST_DURATION_MS[tone]);
  }, []);
  useEffect(
    () => () => {
      if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    },
    []
  );

  const syncSetup = useCallback(async () => {
    setSetupChecking(true);
    try {
      const res = await checkColabSetup();
      if (res && typeof res === 'object' && 'cli_found' in res) {
        setSetupStatus(res);
      }
    } catch {
      // ignore setup probe error on startup
    } finally {
      setSetupChecking(false);
    }
  }, []);

  // Before settings load there is no config yet; fall back to the cached/browser language so the
  // boot screen isn't always Turkish.
  const [bootLanguage] = useState<LanguageCode>(() => initialLanguage());
  const language: LanguageCode = state?.config.language ?? bootLanguage;
  const t = translations[language];
  const tRef = useRef(t);
  tRef.current = t;

  // Keep the document language in step with the UI so screen readers pick the right voice and
  // CSS `text-transform: uppercase` follows Turkish casing rules (i → İ) only for Turkish.
  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  const loadedLanguage = state?.config.language;
  useEffect(() => {
    if (loadedLanguage) cacheLanguage(loadedLanguage);
  }, [loadedLanguage]);

  const syncState = useCallback(async () => {
    const startEpoch = mutationEpochRef.current;
    try {
      const next = await getDashboardState();
      if (startEpoch !== mutationEpochRef.current) return;
      // A poll that starts and finishes during a pending config save would revert the edit.
      if (configSavesInFlightRef.current > 0 && shaSyncedRef.current) return;
      if (!shaSyncedRef.current) {
        shaSyncedRef.current = true;
        try {
          const syncedCfg = await syncTutorialSha(TUTORIAL_SHA);
          next.config = syncedCfg;
        } catch {
          // ignore if backend does not support sha sync yet
        }
        if (startEpoch !== mutationEpochRef.current) return;
      }
      setState(normalizeDashboardState(next));
      if (!setupCheckedRef.current && !next.config.onboarding_dismissed) {
        setupCheckedRef.current = true;
        void syncSetup();
      }
      if (
        next.usage.balance_cu != null ||
        next.usage.last_updated_at != null ||
        next.usage.last_refreshed_at != null
      ) {
        setUsageLoading(false);
      }
    } catch (e) {
      if (startEpoch === mutationEpochRef.current) {
        showToast(`${tRef.current.toasts.syncFailed} ${formatUserError(e, tRef.current)}`, 'error');
      }
    }
  }, [showToast, syncSetup]);

  const syncLogs = useCallback(async () => {
    try {
      const list = await getLogs(null, 400);
      setLogs(list);
    } catch {
      // ignore log polling error
    }
  }, []);

  const syncMcp = useCallback(async () => {
    try {
      const list = await getMcpActivity(200);
      setMcpRecords(list);
    } catch {
      // ignore mcp polling error
    }
  }, []);

  // Initial load + Tauri live event subscriptions
  useEffect(() => {
    void syncState();
    void syncLogs();
    void syncMcp();
    void getCachedUpdateStatus()
      .then((cached) => {
        if (cached) setUpdateInfo(cached);
      })
      .catch(() => {});

    const loadingCap = setTimeout(() => setUsageLoading(false), 6000);

    let unsub: (() => void) | null = null;
    void subscribeToBackendEvents({
      onNavigateTab: (tab) => {
        if (
          tab === 'dashboard' ||
          tab === 'chat' ||
          tab === 'flux' ||
          tab === 'tts' ||
          tab === 'machines' ||
          tab === 'router' ||
          tab === 'mcp' ||
          tab === 'logs' ||
          tab === 'settings'
        ) {
          setView(tab);
        }
      },
      onServiceStateChanged: (runtime) => {
        setState((prev) =>
          prev
            ? {
                ...prev,
                services: {
                  ...prev.services,
                  [runtime.service]: runtime,
                },
              }
            : prev
        );
      },
      onUsageUpdated: (usage) => {
        setUsageLoading(false);
        setState((prev) => {
          if (!prev) return prev;
          const targetId = usage.account_id ?? prev.active_account_id ?? null;
          const accounts = (prev.accounts ?? []).map((acc) =>
            (targetId && acc.id === targetId) || (!targetId && acc.is_active)
              ? { ...acc, usage }
              : acc
          );
          const isForActiveAccount =
            !usage.account_id || usage.account_id === prev.active_account_id;
          return {
            ...prev,
            usage: isForActiveAccount ? usage : prev.usage,
            accounts,
          };
        });
      },
      onDriveStateChanged: (drive) => {
        setState((prev) =>
          prev
            ? {
                ...prev,
                drive_status: drive.drive_status,
                drive_auth_url: drive.drive_auth_url,
                drive_error: drive.drive_error,
                drive_cache_path: drive.drive_cache_path,
                drive_account_email: drive.drive_account_email ?? prev.drive_account_email ?? null,
                drive_used_gb: drive.drive_used_gb ?? prev.drive_used_gb ?? null,
                drive_total_gb: drive.drive_total_gb ?? prev.drive_total_gb ?? null,
                drive_cache_used_gb: drive.drive_cache_used_gb ?? prev.drive_cache_used_gb ?? null,
                drive_persistent_configured:
                  drive.drive_persistent_configured ?? prev.drive_persistent_configured ?? false,
              }
            : prev
        );
      },
      onAccountsUpdated: (accounts) => {
        setState((prev) => {
          if (!prev) return prev;
          return {
            ...prev,
            ...resolveAccountsUpdateState(prev, accounts),
          };
        });
      },
      onLogAppended: (entry) => {
        setLogs((prev) => {
          if (prev.some((x) => x.id === entry.id)) return prev;
          const next = [...prev, entry];
          return next.length > 500 ? next.slice(-500) : next;
        });
      },
      onMcpActivityUpdated: (record) => {
        setMcpRecords((prev) => {
          const idx = prev.findIndex((x) => x.id === record.id);
          if (idx >= 0) {
            const copy = [...prev];
            copy[idx] = record;
            return copy;
          }
          return [record, ...prev].slice(0, 200);
        });
      },
      onUpdateAvailable: (info) => {
        setUpdateInfo(info);
      },
      onUpdateProgress: (progress) => {
        setUpdateProgress(progress);
      },
    }).then((fn) => {
      unsub = fn;
    });

    return () => {
      clearTimeout(loadingCap);
      unsub?.();
    };
  }, [syncState, syncLogs, syncMcp]);

  // Lightweight fallback polling
  useEffect(() => {
    const intervalMs = isTauriEnv() ? 5000 : 1200;
    const id = setInterval(() => {
      void syncState();
      if (!isTauriEnv()) void syncLogs();
    }, intervalMs);
    return () => clearInterval(id);
  }, [syncState, syncLogs]);

  // First-run setup checklist visibility. Computed before the early return so the tour gate
  // below can see it: the dashboard tour waits until the checklist is resolved or dismissed.
  const needsCli = setupStatus !== null && !setupStatus.cli_found;
  const needsAuth =
    setupStatus !== null && !setupStatus.authenticated && (state?.accounts?.length ?? 0) === 0;
  const needsDrive = state != null && !state.config.use_drive_cache;
  const showOnboarding =
    state != null &&
    (onboardingForcedOpen ||
      (!state.config.onboarding_dismissed &&
        !onboardingLocalDismissed &&
        (needsCli || needsAuth || needsDrive)));
  // While the first-run CLI/auth probe runs we don't yet know whether the checklist will appear;
  // hold the dashboard tour so it can't open first and end up covering the checklist.
  const setupGateActive =
    showOnboarding || (state != null && !state.config.onboarding_dismissed && setupChecking);

  // First-visit per-section spotlight tour trigger. Keyed on derived values only: depending on
  // the whole `state` made every poll/live event cancel the pending timer, losing the tour.
  const stateLoaded = state != null;
  const completedToursKey = (state?.config.completed_tour_sections ?? []).join(',');
  const tourOpen = activeTour != null;
  useEffect(() => {
    const completed = completedToursKey ? completedToursKey.split(',') : [];
    const decide = () =>
      shouldAutoStartTour({
        view,
        ready: stateLoaded && shaSyncedRef.current,
        completed,
        prompted: promptedSectionsRef.current,
        setupCardVisible: setupGateActive,
        tourOpen,
      });
    if (!decide()) return;
    const timer = setTimeout(() => {
      if (!decide()) return;
      promptedSectionsRef.current.add(view as TourSectionId);
      setActiveTour(view as TourSectionId);
    }, 280);
    return () => clearTimeout(timer);
  }, [view, stateLoaded, completedToursKey, setupGateActive, tourOpen]);

  const completedSections = state?.config.completed_tour_sections ?? [];

  const modelsByService = useMemo(() => {
    const map: Record<ServiceId, ModelEntry[]> = {
      qwen_vl: [],
      flux: [],
      tts_tr: [],
    };
    if (!state) return map;
    for (const m of state.catalog) {
      if (map[m.service]) map[m.service].push(m);
    }
    return map;
  }, [state]);

  const activeVmCount = useMemo(() => {
    if (!state) return 0;
    return Object.values(state.services).filter(
      (s) => s.status === 'running' || s.status === 'starting'
    ).length;
  }, [state]);

  const mcpAttentionCount = useMemo(
    () =>
      mcpRecords.filter(
        (r) => r.status === 'pending_approval' || r.status === 'running'
      ).length,
    [mcpRecords]
  );

  const dashboardLogs = useMemo(() => {
    if (consoleFilter === 'all') return logs.slice(-200);
    return logs.filter((l) => l.service === consoleFilter).slice(-200);
  }, [logs, consoleFilter]);

  const handleSaveConfig = async (nextConfig: AppConfig) => {
    mutationEpochRef.current += 1;
    try {
      const saved = await saveConfig(nextConfig);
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

    const run = configSaveChainRef.current.then(() => saveConfig(nextConfig));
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

  const handleRefreshUsage = async () => {
    setUsageLoading(true);
    try {
      const usage = await refreshUsage();
      setState((prev) => {
        if (!prev) return prev;
        const targetId = usage.account_id ?? prev.active_account_id ?? null;
        const accounts = (prev.accounts ?? []).map((acc) =>
          (targetId && acc.id === targetId) || (!targetId && acc.is_active)
            ? { ...acc, usage }
            : acc
        );
        const isForActiveAccount =
          !usage.account_id || usage.account_id === prev.active_account_id;
        return {
          ...prev,
          usage: isForActiveAccount ? usage : prev.usage,
          accounts,
        };
      });
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    } finally {
      setUsageLoading(false);
    }
  };

  const handleConnectDrive = async (): Promise<DriveConnectionState> => {
    mutationEpochRef.current += 1;
    try {
      const drive = await connectDrive();
      mutationEpochRef.current += 1;
      setState((prev) =>
        prev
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

  const handleEnableDriveFromOnboarding = async (cachePath: string): Promise<void> => {
    if (!state) return;
    await handleSaveConfig({
      ...state.config,
      use_drive_cache: true,
      drive_cache_path: cachePath,
      onboarding_dismissed: true,
    });
    setOnboardingLocalDismissed(true);
    setOnboardingForcedOpen(false);
  };

  const handleDismissOnboarding = async (): Promise<void> => {
    setOnboardingLocalDismissed(true);
    setOnboardingForcedOpen(false);
    if (!state) return;
    mutationEpochRef.current += 1;
    try {
      const updated = await dismissOnboarding(true);
      mutationEpochRef.current += 1;
      if (updated && typeof updated === 'object' && 'onboarding_dismissed' in updated) {
        setState((prev) => (prev ? { ...prev, config: updated } : prev));
      } else {
        setState((prev) =>
          prev
            ? { ...prev, config: { ...prev.config, onboarding_dismissed: true } }
            : prev
        );
      }
    } catch {
      try {
        await handleSaveConfig({ ...state.config, onboarding_dismissed: true });
      } catch {
        // local state already dismissed cleanly
      }
    }
  };

  const handleOpenOnboarding = () => {
    setOnboardingForcedOpen(true);
    setOnboardingLocalDismissed(false);
    setView('dashboard');
    void syncSetup();
  };

  const handleConfirmDriveAuth = async (): Promise<DriveConnectionState> => {
    mutationEpochRef.current += 1;
    try {
      const drive = await confirmDriveAuth();
      mutationEpochRef.current += 1;
      setState((prev) =>
        prev
          ? {
              ...prev,
              drive_status: drive.drive_status,
              drive_auth_url: drive.drive_auth_url,
              drive_error: drive.drive_error,
              drive_cache_path: drive.drive_cache_path,
              drive_account_email: drive.drive_account_email ?? prev.drive_account_email ?? null,
              drive_used_gb: drive.drive_used_gb ?? prev.drive_used_gb ?? null,
              drive_total_gb: drive.drive_total_gb ?? prev.drive_total_gb ?? null,
              drive_cache_used_gb: drive.drive_cache_used_gb ?? prev.drive_cache_used_gb ?? null,
              drive_persistent_configured:
                drive.drive_persistent_configured ?? prev.drive_persistent_configured ?? false,
            }
          : prev
      );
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
      setState((prev) =>
        prev
          ? {
              ...prev,
              drive_status: drive.drive_status,
              drive_auth_url: drive.drive_auth_url,
              drive_error: drive.drive_error,
              drive_cache_path: drive.drive_cache_path,
              drive_account_email: drive.drive_account_email ?? prev.drive_account_email ?? null,
              drive_used_gb: drive.drive_used_gb ?? prev.drive_used_gb ?? null,
              drive_total_gb: drive.drive_total_gb ?? prev.drive_total_gb ?? null,
              drive_cache_used_gb: drive.drive_cache_used_gb ?? prev.drive_cache_used_gb ?? null,
              drive_persistent_configured:
                drive.drive_persistent_configured ?? prev.drive_persistent_configured ?? false,
            }
          : prev
      );
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    }
  };

  const handleQuickLaunchSubmit = (service: ServiceId, promptText: string): void => {
    const token = ++quickLaunchTokenRef.current;
    setPendingPrompts((prev) => ({
      ...prev,
      [service]: { text: promptText, token },
    }));
    if (
      state &&
      !state.config.auto_wake &&
      state.services[service]?.status === 'sleeping'
    ) {
      void handleStartService(service);
    }
    setView(service === 'qwen_vl' ? 'chat' : service === 'flux' ? 'flux' : 'tts');
  };

  const handleSwitchAccount = async (accountId: string): Promise<void> => {
    mutationEpochRef.current += 1;
    try {
      await switchAccount(accountId);
      mutationEpochRef.current += 1;
      const fresh = await getDashboardState();
      setState(normalizeDashboardState(fresh));
      showToast(t.toasts.accountSwitched);
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleSwitchAccountWithStop = async (accountId: string): Promise<void> => {
    mutationEpochRef.current += 1;
    try {
      const fresh = await switchAccountWithStop(accountId);
      mutationEpochRef.current += 1;
      setState(normalizeDashboardState(fresh));
      showToast(t.toasts.accountSwitched);
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleRemoveAccount = async (accountId: string): Promise<void> => {
    mutationEpochRef.current += 1;
    try {
      await removeAccount(accountId);
      mutationEpochRef.current += 1;
      const fresh = await getDashboardState();
      setState(normalizeDashboardState(fresh));
      showToast(t.toasts.accountRemoved);
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleCancelAddAccount = useCallback(() => {
    oauthAttemptEpochRef.current += 1;
    void cancelAddAccount();
  }, []);

  const handleStartAddAccount = async (): Promise<OAuthPendingInfo> => {
    const attemptEpoch = ++oauthAttemptEpochRef.current;
    try {
      return await startAddAccount();
    } catch (e) {
      if (attemptEpoch === oauthAttemptEpochRef.current) {
        showToast(formatUserError(e, t), 'error');
      }
      throw e;
    }
  };

  const handleCompleteAddAccount = async (
    codeOrRedirect?: string | null
  ): Promise<ColabAccountSummary> => {
    const attemptEpoch = ++oauthAttemptEpochRef.current;
    mutationEpochRef.current += 1;
    try {
      const created = await completeAddAccount(codeOrRedirect ?? null);
      if (attemptEpoch !== oauthAttemptEpochRef.current) {
        return created;
      }
      mutationEpochRef.current += 1;
      const fresh = await getDashboardState();
      if (attemptEpoch !== oauthAttemptEpochRef.current) {
        return created;
      }
      setState(normalizeDashboardState(fresh));
      showToast(t.toasts.accountAdded.replace('{email}', created.email));
      return created;
    } catch (e) {
      if (attemptEpoch !== oauthAttemptEpochRef.current) {
        return undefined as unknown as ColabAccountSummary;
      }
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleImportCliAccount = async (): Promise<ColabAccountSummary> => {
    mutationEpochRef.current += 1;
    try {
      const imported = await importCliAccount();
      mutationEpochRef.current += 1;
      const fresh = await getDashboardState();
      setState(normalizeDashboardState(fresh));
      showToast(t.toasts.cliAccountImported.replace('{email}', imported.email));
      return imported;
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleRefreshAllAccountsUsage = async (): Promise<ColabAccountSummary[]> => {
    mutationEpochRef.current += 1;
    try {
      const list = await refreshAllAccountsUsage();
      mutationEpochRef.current += 1;
      setState((prev) => {
        if (!prev) return prev;
        return {
          ...prev,
          ...resolveAccountsUpdateState(prev, list),
        };
      });
      return list;
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
      throw e;
    }
  };

  const handleStartTourSection = (section: TourSectionId) => {
    setView(section);
    setTimeout(() => {
      setActiveTour(section);
    }, 120);
  };

  // Persist tour completion (finished, skipped or "skip all") optimistically, then confirm with
  // the backend. Every exit is remembered so a tour never auto-opens twice.
  const persistCompletedSections = async (sections: TourSectionId[]) => {
    if (sections.length === 0) return;
    mutationEpochRef.current += 1;
    setState((prev) => {
      if (!prev) return prev;
      const cur = prev.config.completed_tour_sections ?? [];
      const merged = [...cur, ...sections.filter((s) => !cur.includes(s))];
      return { ...prev, config: { ...prev.config, completed_tour_sections: merged } };
    });
    try {
      let updated: AppConfig | null = null;
      for (const section of sections) {
        updated = await completeTourSection(section, TUTORIAL_SHA);
      }
      mutationEpochRef.current += 1;
      if (updated) {
        const cfg = updated;
        setState((prev) => (prev ? { ...prev, config: cfg } : prev));
      }
    } catch (e) {
      mutationEpochRef.current += 1;
      showToast(formatUserError(e, t), 'error');
    }
  };

  const handleTourExit = (section: TourSectionId, exit: TourExit) => {
    setActiveTour(null);
    const { complete, feedback } = tourExitEffects(
      exit,
      section,
      state?.config.completed_tour_sections ?? []
    );
    if (exit === 'skippedAll') {
      for (const s of TOUR_SECTION_ORDER) promptedSectionsRef.current.add(s);
    }
    void persistCompletedSections(complete);
    if (feedback === 'skipped') showToast(t.tour.skippedToast);
    if (feedback === 'skippedAll') showToast(t.tour.skippedAllToast);
  };

  const handleSkipAllTips = () => {
    setActiveTour(null);
    for (const s of TOUR_SECTION_ORDER) promptedSectionsRef.current.add(s);
    void persistCompletedSections(remainingTourSections(state?.config.completed_tour_sections ?? []));
    showToast(t.tour.skippedAllToast);
  };

  const handleResetAllTours = async () => {
    try {
      const updated = await resetTutorials(TUTORIAL_SHA);
      promptedSectionsRef.current.clear();
      setState((prev) => (prev ? { ...prev, config: updated } : prev));
      setView('dashboard');
      setTimeout(() => {
        promptedSectionsRef.current.add('dashboard');
        setActiveTour('dashboard');
      }, 160);
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    }
  };

  const handleAddCustomModel = async (model: ModelEntry) => {
    const catalog = await addCustomModel(model);
    const fresh = await getDashboardState();
    setState(normalizeDashboardState({ ...fresh, catalog }));
    showToast(t.toasts.customModelAdded);
  };

  const handleRemoveCustomModel = async (modelId: string) => {
    const catalog = await removeCustomModel(modelId);
    const fresh = await getDashboardState();
    setState(normalizeDashboardState({ ...fresh, catalog }));
    showToast(t.toasts.customModelRemoved);
  };

  const handleClearLogs = async (service?: ServiceId | null) => {
    await clearLogs(service ?? null);
    if (service) {
      setLogs((prev) => prev.filter((l) => l.service !== service));
    } else {
      setLogs([]);
    }
  };

  if (!state) {
    return (
      <div className="app-boot" role="status" aria-live="polite">
        <img className="app-boot-logo" src="/app-icon.png" alt="" />
        <span className="app-boot-label">{t.common.loading}</span>
        <span className="app-boot-track" aria-hidden="true" />
      </div>
    );
  }

  const driveState: DriveConnectionState = {
    drive_status: state.drive_status ?? 'disabled',
    drive_auth_url: state.drive_auth_url ?? null,
    drive_error: state.drive_error ?? null,
    drive_cache_path: state.drive_cache_path ?? state.config.drive_cache_path,
    drive_account_email: state.drive_account_email ?? null,
    drive_used_gb: state.drive_used_gb ?? null,
    drive_total_gb: state.drive_total_gb ?? null,
    drive_cache_used_gb: state.drive_cache_used_gb ?? null,
    drive_persistent_configured: state.drive_persistent_configured ?? false,
  };
  const accounts = state.accounts ?? [];
  const activeAccountId = state.active_account_id ?? null;

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="sidebar-brand">
          <div className="brand-icon">
            <img src="/app-icon.png" alt="" />
          </div>
          <h1>{t.appName}</h1>
        </div>

        <nav className="sidebar-nav" aria-label={t.appName}>
          <button
            type="button"
            className={`nav-item ${view === 'dashboard' ? 'active' : ''}`}
            aria-current={view === 'dashboard' ? 'page' : undefined}
            onClick={() => setView('dashboard')}
          >
            <LayoutDashboard size={16} />
            <span>{t.nav.dashboard}</span>
          </button>

          <div className="nav-group-label" aria-hidden="true">
            {t.nav.groupStudios}
          </div>
          <button
            type="button"
            className={`nav-item ${view === 'chat' ? 'active' : ''}`}
            aria-current={view === 'chat' ? 'page' : undefined}
            onClick={() => setView('chat')}
          >
            <MessageSquare size={16} />
            <span>{t.nav.chat}</span>
            <span
              className={`nav-dot ${state.services.qwen_vl.status}`}
              title={t.status[state.services.qwen_vl.status]}
            />
            <span className="sr-only">{t.status[state.services.qwen_vl.status]}</span>
          </button>

          <button
            type="button"
            className={`nav-item ${view === 'flux' ? 'active' : ''}`}
            aria-current={view === 'flux' ? 'page' : undefined}
            onClick={() => setView('flux')}
          >
            <ImageIcon size={16} />
            <span>{t.nav.flux}</span>
            <span
              className={`nav-dot ${state.services.flux.status}`}
              title={t.status[state.services.flux.status]}
            />
            <span className="sr-only">{t.status[state.services.flux.status]}</span>
          </button>

          <button
            type="button"
            className={`nav-item ${view === 'tts' ? 'active' : ''}`}
            aria-current={view === 'tts' ? 'page' : undefined}
            onClick={() => setView('tts')}
          >
            <Volume2 size={16} />
            <span>{t.nav.tts}</span>
            <span
              className={`nav-dot ${state.services.tts_tr.status}`}
              title={t.status[state.services.tts_tr.status]}
            />
            <span className="sr-only">{t.status[state.services.tts_tr.status]}</span>
          </button>

          <div className="nav-group-label" aria-hidden="true">
            {t.nav.groupSystem}
          </div>

          <button
            type="button"
            className={`nav-item ${view === 'machines' ? 'active' : ''}`}
            aria-current={view === 'machines' ? 'page' : undefined}
            data-testid="nav-machines"
            onClick={() => setView('machines')}
          >
            <Server size={16} />
            <span>{t.nav.machines}</span>
            {state.usage.active_assignments > 0 && (
              <span className="nav-count">{state.usage.active_assignments}</span>
            )}
          </button>

          <button
            type="button"
            className={`nav-item ${view === 'router' ? 'active' : ''}`}
            aria-current={view === 'router' ? 'page' : undefined}
            data-tour="topbar-api"
            onClick={() => setView('router')}
          >
            <Route size={16} />
            <span>{t.nav.router}</span>
          </button>

          <button
            type="button"
            className={`nav-item ${view === 'mcp' ? 'active' : ''}`}
            aria-current={view === 'mcp' ? 'page' : undefined}
            onClick={() => setView('mcp')}
          >
            <Plug size={16} />
            <span>{t.nav.mcp}</span>
            {mcpAttentionCount > 0 && (
              <span className="nav-badge">{mcpAttentionCount}</span>
            )}
          </button>

          <button
            type="button"
            className={`nav-item ${view === 'logs' ? 'active' : ''}`}
            aria-current={view === 'logs' ? 'page' : undefined}
            onClick={() => setView('logs')}
          >
            <FileText size={16} />
            <span>{t.nav.logs}</span>
          </button>

          <button
            type="button"
            className={`nav-item ${view === 'settings' ? 'active' : ''}`}
            aria-current={view === 'settings' ? 'page' : undefined}
            onClick={() => setView('settings')}
          >
            <Settings size={16} />
            <span>{t.nav.settings}</span>
          </button>
        </nav>

        <div className="sidebar-footer">
          {!isTauriEnv() && (
            <div className="mock-banner">
              <Info size={13} />
              <span>{t.topbar.mockMode}</span>
            </div>
          )}
          <button type="button" className="btn" onClick={() => setSnippetsOpen(true)}>
            <Code2 size={14} />
            {t.dashboard.apiSnippets}
          </button>
        </div>
      </aside>

      <div className="main-column">
        <TopBar
          usage={state.usage}
          usageLoading={usageLoading}
          activeVms={activeVmCount}
          services={state.services}
          apiBaseUrl={state.api_base_url}
          openaiBaseUrl={state.openai_base_url}
          anthropicBaseUrl={state.anthropic_base_url}
          completedTourSections={completedSections}
          accounts={accounts}
          activeAccountId={activeAccountId}
          updateInfo={updateInfo}
          t={t}
          onStopServices={handleStopSelectedVms}
          onRefreshUsage={handleRefreshUsage}
          onSwitchAccount={handleSwitchAccount}
          onSwitchAccountWithStop={handleSwitchAccountWithStop}
          onAddAccountShortcut={() => setView('settings')}
          onRefreshAllAccountsUsage={handleRefreshAllAccountsUsage}
          onOpenAccountSettings={() => setView('settings')}
          onOpenUpdateSettings={() => setView('settings')}
          onOpenSnippets={() => setSnippetsOpen(true)}
          onStartTourSection={handleStartTourSection}
          onResetAllTours={handleResetAllTours}
          onSkipAllTips={handleSkipAllTips}
          onOpenOnboarding={handleOpenOnboarding}
        />

        <DriveAuthBanner
          driveState={driveState}
          t={t}
          onConfirmDriveAuth={handleConfirmDriveAuth}
        />

        <main className="content-area">
          {view === 'dashboard' && (
            <>
              <div className="section-header">
                <h2>{t.dashboard.title}</h2>
              </div>

              <QuickLaunchBar
                t={t}
                fastMode={state.config.fast_gpu_fallback ?? true}
                useDriveCache={state.config.use_drive_cache}
                driveState={driveState}
                services={state.services}
                onToggleFastMode={(enabled) => void handleToggleFastMode(enabled)}
                onSetupDrive={handleSetupPersistentDriveFromBar}
                onSubmit={handleQuickLaunchSubmit}
              />

              {showOnboarding && (
                <OnboardingSetupCard
                  setupStatus={setupStatus}
                  accountsCount={accounts.length}
                  useDriveCache={state.config.use_drive_cache}
                  driveCachePath={state.config.drive_cache_path}
                  checking={setupChecking}
                  t={t}
                  onRecheckSetup={syncSetup}
                  onOpenAccountsSettings={() => setView('settings')}
                  onEnableDriveCache={handleEnableDriveFromOnboarding}
                  onSkip={handleDismissOnboarding}
                />
              )}

              <ActiveVmsPanel
                services={state.services}
                catalog={state.catalog}
                busyService={busyService}
                t={t}
                onStopService={handleStopService}
              />

              <div className="services-grid" data-tour="services-grid">
                {(['qwen_vl', 'flux', 'tts_tr'] as ServiceId[]).map((sid) => {
                  const occupiedGpus = (['qwen_vl', 'flux', 'tts_tr'] as ServiceId[])
                    .filter((other) => {
                      if (other === sid) return false;
                      const st = state.services[other]?.status;
                      return st === 'running' || st === 'starting';
                    })
                    .map((other) => state.config.services[other].gpu);
                  return (
                  <ServiceCard
                    key={sid}
                    serviceId={sid}
                    config={state.config.services[sid]}
                    runtime={state.services[sid]}
                    models={modelsByService[sid]}
                    eligibleGpus={parseEligibleGpus(state.usage.raw_output)}
                    occupiedGpus={occupiedGpus}
                    t={t}
                    busy={busyService[sid]}
                    useDriveCache={state.config.use_drive_cache}
                    driveStatus={driveState.drive_status}
                    driveAuthUrl={driveState.drive_auth_url}
                    onConfirmDriveAuth={handleConfirmDriveAuth}
                    onConfigChange={(patch) => handleServiceConfigPatch(sid, patch)}
                    onStart={() => handleStartService(sid)}
                    onStop={() => handleStopService(sid)}
                    onOpenPlayground={() =>
                      setView(sid === 'qwen_vl' ? 'chat' : sid === 'flux' ? 'flux' : 'tts')
                    }
                  />
                  );
                })}
              </div>

              <ConsolePanel
                logs={dashboardLogs}
                filter={consoleFilter}
                onFilterChange={setConsoleFilter}
                onClear={() =>
                  void handleClearLogs(consoleFilter === 'all' ? null : consoleFilter)
                }
                t={t}
              />
            </>
          )}

          <Suspense
            fallback={
              <div className="view-loading" role="status" aria-live="polite">
                <Loader2 size={16} className="spin" aria-hidden="true" />
                <span>{t.common.loading}</span>
              </div>
            }
          >
            {view === 'chat' && (
              <ChatPlayground
                apiBaseUrl={state.openai_base_url ?? state.api_base_url}
                apiKey={state.config.api_key}
                autoWake={state.config.auto_wake}
                runtime={state.services.qwen_vl}
                models={modelsByService.qwen_vl}
                selectedModelId={state.config.services.qwen_vl.selected_model_id}
                driveState={driveState}
                onConfirmDriveAuth={handleConfirmDriveAuth}
                pendingPrompt={pendingPrompts.qwen_vl ?? null}
                onPendingPromptConsumed={() =>
                  setPendingPrompts((prev) => ({ ...prev, qwen_vl: null }))
                }
                t={t}
                onStartService={() => void handleStartService('qwen_vl')}
              />
            )}

            {view === 'flux' && (
              <FluxPlayground
                apiBaseUrl={state.openai_base_url ?? state.api_base_url}
                apiKey={state.config.api_key}
                autoWake={state.config.auto_wake}
                runtime={state.services.flux}
                models={modelsByService.flux}
                selectedModelId={state.config.services.flux.selected_model_id}
                driveState={driveState}
                onConfirmDriveAuth={handleConfirmDriveAuth}
                pendingPrompt={pendingPrompts.flux ?? null}
                onPendingPromptConsumed={() =>
                  setPendingPrompts((prev) => ({ ...prev, flux: null }))
                }
                t={t}
                onStartService={() => void handleStartService('flux')}
              />
            )}

            {view === 'tts' && (
              <TtsPlayground
                apiBaseUrl={state.openai_base_url ?? state.api_base_url}
                apiKey={state.config.api_key}
                autoWake={state.config.auto_wake}
                runtime={state.services.tts_tr}
                models={modelsByService.tts_tr}
                selectedModelId={state.config.services.tts_tr.selected_model_id}
                driveState={driveState}
                onConfirmDriveAuth={handleConfirmDriveAuth}
                pendingPrompt={pendingPrompts.tts_tr ?? null}
                onPendingPromptConsumed={() =>
                  setPendingPrompts((prev) => ({ ...prev, tts_tr: null }))
                }
                t={t}
                onStartService={() => void handleStartService('tts_tr')}
              />
            )}

            {view === 'machines' && (
              <MachinesPage t={t} language={language} onToast={showToast} />
            )}

            {view === 'router' && (
              <RouterPage
                config={state.config}
                openaiBaseUrl={
                  state.openai_base_url ??
                  `http://127.0.0.1:${state.config.api_port}/openai/v1`
                }
                anthropicBaseUrl={
                  state.anthropic_base_url ??
                  `http://127.0.0.1:${state.config.api_port}/anthropic`
                }
                compatBaseUrl={state.api_base_url}
                catalog={state.catalog}
                t={t}
                onSaveConfig={handleSaveConfig}
              />
            )}

            {view === 'mcp' && (
              <McpPage
                config={state.config}
                records={mcpRecords}
                t={t}
                onSaveConfig={handleSaveConfig}
                onRecordsChange={setMcpRecords}
              />
            )}

            {view === 'logs' && (
              <LogsPage
                logs={logs}
                t={t}
                onClearLogs={handleClearLogs}
              />
            )}

            {view === 'settings' && (
              <SettingsPage
                config={state.config}
                openaiBaseUrl={state.openai_base_url}
                anthropicBaseUrl={state.anthropic_base_url}
                driveState={driveState}
                accounts={accounts}
                activeAccountId={activeAccountId}
                activeVms={activeVmCount}
                t={t}
                onSaveConfig={handleSaveConfig}
                onAddCustomModel={handleAddCustomModel}
                onRemoveCustomModel={handleRemoveCustomModel}
                onResetAllTours={handleResetAllTours}
                onOpenOnboarding={handleOpenOnboarding}
                onConnectDrive={handleConnectDrive}
                onConfirmDriveAuth={handleConfirmDriveAuth}
                onSwitchAccount={handleSwitchAccount}
                onSwitchAccountWithStop={handleSwitchAccountWithStop}
                onRemoveAccount={handleRemoveAccount}
                onStartAddAccount={handleStartAddAccount}
                onCompleteAddAccount={handleCompleteAddAccount}
                onCancelAddAccount={handleCancelAddAccount}
                onImportCliAccount={handleImportCliAccount}
                onRefreshAllAccountsUsage={handleRefreshAllAccountsUsage}
                updateInfo={updateInfo}
                updateProgress={updateProgress}
                onUpdateInfoChange={setUpdateInfo}
              />
            )}
          </Suspense>
        </main>
      </div>

      <SnippetsDrawer
        open={snippetsOpen}
        apiBaseUrl={state.api_base_url}
        openaiBaseUrl={state.openai_base_url}
        anthropicBaseUrl={state.anthropic_base_url}
        apiKey={state.config.api_key}
        qwenModel={state.config.services.qwen_vl.selected_model_id}
        fluxModel={state.config.services.flux.selected_model_id}
        ttsModel={state.config.services.tts_tr.selected_model_id}
        t={t}
        onClose={() => setSnippetsOpen(false)}
      />

      <SpotlightTour
        activeSection={activeTour}
        completedSections={completedSections}
        language={language}
        t={t}
        onSelectSection={handleStartTourSection}
        onExit={handleTourExit}
      />

      {/* The live region stays mounted so screen readers announce each new toast reliably. */}
      <div className="toast-region" role="status" aria-live="polite">
        {toast && (
          <div className={`toast toast-${toast.tone}`}>
            {toast.tone === 'error' ? (
              <AlertTriangle size={15} className="toast-icon" aria-hidden="true" />
            ) : (
              <CheckCircle2 size={15} className="toast-icon" aria-hidden="true" />
            )}
            <span className="toast-text">{toast.text}</span>
            <button
              type="button"
              className="toast-close"
              aria-label={t.toasts.dismiss}
              onClick={dismissToast}
            >
              <X size={14} aria-hidden="true" />
            </button>
          </div>
        )}
      </div>
    </div>
  );
};
