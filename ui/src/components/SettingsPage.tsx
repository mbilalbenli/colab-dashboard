import React, { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  Bell,
  Check,
  Clock,
  Copy,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  HardDrive,
  KeyRound,
  Link2,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  ShieldAlert,
  Sparkles,
  Trash2,
  UserPlus,
  Users,
  X,
} from 'lucide-react';
import type {
  AppConfig,
  ColabAccountSummary,
  DriveConnectionState,
  DriveStatus,
  GpuType,
  LanguageCode,
  ModelEntry,
  OAuthPendingInfo,
  ServiceId,
  UpdateCheckResult,
  UpdateInstallResult,
  UpdateProgressEvent,
} from '../types/api';
import type { Translations } from '../i18n/translations';
import {
  checkForUpdates,
  clearPersistentDrive,
  installUpdate,
  openExternalUrl,
  testNotification,
} from '../api/tauri';
import { DarkSelect, type DarkSelectOption } from './DarkSelect';

interface SettingsPageProps {
  config: AppConfig;
  openaiBaseUrl?: string;
  anthropicBaseUrl?: string;
  driveState?: DriveConnectionState;
  accounts?: ColabAccountSummary[];
  activeAccountId?: string | null;
  activeVms?: number;
  t: Translations;
  onSaveConfig: (next: AppConfig) => Promise<void>;
  onAddCustomModel: (model: ModelEntry) => Promise<void>;
  onRemoveCustomModel: (modelId: string) => Promise<void>;
  onResetAllTours: () => Promise<void>;
  onOpenOnboarding?: () => void;
  onConnectDrive?: () => Promise<DriveConnectionState | void>;
  onConfirmDriveAuth?: () => Promise<DriveConnectionState | void>;
  onSwitchAccount?: (accountId: string) => Promise<void>;
  onSwitchAccountWithStop?: (accountId: string) => Promise<void>;
  onRemoveAccount?: (accountId: string) => Promise<void>;
  onStartAddAccount?: () => Promise<OAuthPendingInfo>;
  onCompleteAddAccount?: (codeOrRedirect?: string | null) => Promise<ColabAccountSummary>;
  onCancelAddAccount?: () => void;
  onImportCliAccount?: () => Promise<ColabAccountSummary>;
  onRefreshAllAccountsUsage?: () => Promise<ColabAccountSummary[]>;
  updateInfo?: UpdateCheckResult | null;
  updateProgress?: UpdateProgressEvent | null;
  onUpdateInfoChange?: (info: UpdateCheckResult | null) => void;
}

const GPU_OPTIONS: DarkSelectOption[] = [
  { value: 'T4', label: 'T4', badge: '16 GB' },
  { value: 'L4', label: 'L4', badge: '24 GB' },
  { value: 'A100', label: 'A100', badge: '40 GB' },
  { value: 'H100', label: 'H100', badge: '80 GB' },
  { value: 'G4', label: 'G4', badge: '96 GB' },
];

function generateRandomApiKey(): string {
  const bytes = new Uint8Array(24);
  crypto.getRandomValues(bytes);
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return `sk-colab-${hex}`;
}

function formatAccountTime(iso: string | null | undefined): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

export const SettingsPage: React.FC<SettingsPageProps> = ({
  config,
  openaiBaseUrl,
  anthropicBaseUrl,
  driveState,
  accounts = [],
  activeAccountId = null,
  activeVms = 0,
  t,
  onSaveConfig,
  onAddCustomModel,
  onRemoveCustomModel,
  onResetAllTours,
  onOpenOnboarding,
  onConnectDrive,
  onConfirmDriveAuth,
  onSwitchAccount,
  onSwitchAccountWithStop,
  onRemoveAccount,
  onStartAddAccount,
  onCompleteAddAccount,
  onCancelAddAccount,
  onImportCliAccount,
  onRefreshAllAccountsUsage,
  updateInfo = null,
  updateProgress = null,
  onUpdateInfoChange,
}) => {
  const [draft, setDraft] = useState<AppConfig>(() => structuredClone(config));
  const [apiPortDraft, setApiPortDraft] = useState<string>(() => String(config.api_port));
  const lastSyncedConfigJsonRef = useRef<string>(JSON.stringify(config));
  const [saving, setSaving] = useState(false);
  const [savedFlag, setSavedFlag] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [showHfToken, setShowHfToken] = useState(false);
  const [showApiKey, setShowApiKey] = useState(true);
  const [copiedKey, setCopiedKey] = useState(false);
  const [copiedUrl, setCopiedUrl] = useState<'openai' | 'anthropic' | null>(null);

  const [driveBusy, setDriveBusy] = useState(false);
  const [driveActionError, setDriveActionError] = useState<string | null>(null);
  const [copiedDriveUrl, setCopiedDriveUrl] = useState(false);

  const [accountBusy, setAccountBusy] = useState(false);
  const [oauthStarting, setOauthStarting] = useState(false);
  const [loopbackWaiting, setLoopbackWaiting] = useState(false);
  const [manualSubmitting, setManualSubmitting] = useState(false);
  const [accountError, setAccountError] = useState<string | null>(null);
  const [pendingOAuth, setPendingOAuth] = useState<OAuthPendingInfo | null>(null);
  const [manualOAuthInput, setManualOAuthInput] = useState('');
  const [copiedOAuthUrl, setCopiedOAuthUrl] = useState(false);
  const oauthAttemptRef = useRef(0);

  const [cmService, setCmService] = useState<ServiceId>('qwen_vl');
  const [cmName, setCmName] = useState('');
  const [cmRepo, setCmRepo] = useState('');
  const [cmGpu, setCmGpu] = useState<GpuType>('T4');
  const [addingModel, setAddingModel] = useState(false);

  const [localUpdateInfo, setLocalUpdateInfo] = useState<UpdateCheckResult | null>(updateInfo);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [updateInstallResult, setUpdateInstallResult] = useState<UpdateInstallResult | null>(null);

  useEffect(() => {
    if (updateInfo) {
      setLocalUpdateInfo(updateInfo);
    }
  }, [updateInfo]);

  const effectiveUpdateInfo = localUpdateInfo ?? updateInfo;

  const handleCheckUpdates = async () => {
    setCheckingUpdate(true);
    setUpdateError(null);
    setUpdateInstallResult(null);
    try {
      const res = await checkForUpdates();
      setLocalUpdateInfo(res);
      onUpdateInfoChange?.(res);
    } catch (e) {
      setUpdateError(String(e));
    } finally {
      setCheckingUpdate(false);
    }
  };

  const handleInstallUpdate = async () => {
    setInstallingUpdate(true);
    setUpdateError(null);
    try {
      const res = await installUpdate();
      setUpdateInstallResult(res);
    } catch (e) {
      setUpdateError(String(e));
    } finally {
      setInstallingUpdate(false);
    }
  };

  useEffect(() => {
    const nextJson = JSON.stringify(config);
    if (nextJson !== lastSyncedConfigJsonRef.current) {
      lastSyncedConfigJsonRef.current = nextJson;
      setDraft(structuredClone(config));
      setApiPortDraft(String(config.api_port));
    }
  }, [config]);

  useEffect(() => {
    if (
      driveState?.drive_status === 'mounted' ||
      driveState?.drive_status === 'configured' ||
      driveState?.drive_status === 'disabled'
    ) {
      setDriveActionError(null);
    }
  }, [driveState?.drive_status]);

  useEffect(() => {
    setDriveActionError(null);
  }, [driveState?.drive_error]);

  useEffect(() => {
    if (!config.use_drive_cache) {
      setDriveActionError(null);
    }
  }, [config.use_drive_cache]);

  const serviceOptions: DarkSelectOption[] = [
    { value: 'qwen_vl', label: t.services.qwen_vl.title },
    { value: 'flux', label: t.services.flux.title },
    { value: 'tts_tr', label: t.services.tts_tr.title },
  ];

  const updateServiceTimeout = (serviceId: ServiceId, minutes: number) => {
    const safeMin = Math.max(1, Math.min(240, Number.isFinite(minutes) ? minutes : 15));
    setDraft((prev) => ({
      ...prev,
      services: {
        ...prev.services,
        [serviceId]: {
          ...prev.services[serviceId],
          idle_timeout_minutes: safeMin,
        },
      },
    }));
  };

  const handleSave = async () => {
    setSaving(true);
    setSaveError(null);
    try {
      await onSaveConfig({
        ...draft,
        api_port: Math.max(1024, Math.min(65535, Number(draft.api_port) || 8765)),
        mcp_port: Math.max(1024, Math.min(65535, Number(draft.mcp_port ?? 8766) || 8766)),
        api_key: draft.api_key && draft.api_key.trim() ? draft.api_key.trim() : null,
        hf_token: draft.hf_token && draft.hf_token.trim() ? draft.hf_token.trim() : null,
      });
      if (!draft.use_drive_cache) {
        setDriveActionError(null);
      }
      setSavedFlag(true);
      setTimeout(() => setSavedFlag(false), 2000);
    } catch (err) {
      setSaveError(String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleCopyApiKey = async () => {
    if (!draft.api_key) return;
    try {
      await navigator.clipboard.writeText(draft.api_key);
      setCopiedKey(true);
      setTimeout(() => setCopiedKey(false), 1600);
    } catch {
      // ignore
    }
  };

  const handleCopyRouterUrl = async (kind: 'openai' | 'anthropic', url: string) => {
    try {
      await navigator.clipboard.writeText(url);
      setCopiedUrl(kind);
      setTimeout(() => setCopiedUrl((prev) => (prev === kind ? null : prev)), 1600);
    } catch {
      // ignore
    }
  };

  const effectivePort = Math.max(1024, Math.min(65535, Number(draft.api_port) || 8765));
  const usePropsUrls = draft.api_port === config.api_port;
  const effectiveOpenaiUrl =
    usePropsUrls && openaiBaseUrl
      ? openaiBaseUrl
      : `http://127.0.0.1:${effectivePort}/openai/v1`;
  const effectiveAnthropicUrl =
    usePropsUrls && anthropicBaseUrl
      ? anthropicBaseUrl
      : `http://127.0.0.1:${effectivePort}/anthropic`;

  const handleAddModel = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!cmRepo.trim() || !cmName.trim() || addingModel) return;
    setAddingModel(true);
    try {
      const slug = cmRepo
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-|-$/g, '');
      const entry: ModelEntry = {
        id: `custom-${cmService}-${slug}-${Date.now().toString(36)}`,
        service: cmService,
        name: cmName.trim(),
        hf_repo: cmRepo.trim(),
        recommended_gpu: cmGpu,
        vram_gb: cmGpu === 'T4' ? 12 : cmGpu === 'L4' ? 20 : 36,
        description_en: cmRepo.trim(),
        description_tr: cmRepo.trim(),
        supports_vision: cmService === 'qwen_vl',
        supports_voice_clone: cmService === 'tts_tr',
        default_voice: cmService === 'tts_tr' ? 'default_tr' : null,
        default_lora: null,
        requires_hf_token: false,
        custom_allowed: true,
        is_custom: true,
      };
      await onAddCustomModel(entry);
      setCmName('');
      setCmRepo('');
    } finally {
      setAddingModel(false);
    }
  };

  const effectiveDriveStatus: DriveStatus = driveState?.drive_status ?? 'disabled';

  const handleConnectDrive = async () => {
    if (!onConnectDrive) return;
    setDriveBusy(true);
    setDriveActionError(null);
    try {
      await onConnectDrive();
    } catch (err) {
      setDriveActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setDriveBusy(false);
    }
  };

  const handleConfirmDriveAuth = async () => {
    if (!onConfirmDriveAuth) return;
    setDriveBusy(true);
    setDriveActionError(null);
    try {
      await onConfirmDriveAuth();
    } catch (err) {
      setDriveActionError(err instanceof Error ? err.message : String(err));
    } finally {
      setDriveBusy(false);
    }
  };

  const handleCopyDriveUrl = async () => {
    if (!driveState?.drive_auth_url) return;
    try {
      await navigator.clipboard.writeText(driveState.drive_auth_url);
      setCopiedDriveUrl(true);
      setTimeout(() => setCopiedDriveUrl(false), 1600);
    } catch {
      // ignore
    }
  };

  const handleStartAddAccount = async () => {
    if (!onStartAddAccount) return;
    const attempt = ++oauthAttemptRef.current;
    setOauthStarting(true);
    setLoopbackWaiting(false);
    setManualSubmitting(false);
    setAccountError(null);
    try {
      const info = await onStartAddAccount();
      if (attempt !== oauthAttemptRef.current) return;
      setPendingOAuth(info);
      setManualOAuthInput('');
      setOauthStarting(false);
      void openExternalUrl(info.auth_url).catch(() => {
        // Fallback link + Copy URL remain visible in oauth-pending-box
      });
      if (onCompleteAddAccount) {
        void handleCompleteAddAccount(null);
      }
    } catch (err) {
      if (attempt !== oauthAttemptRef.current) return;
      setAccountError(err instanceof Error ? err.message : String(err));
      setOauthStarting(false);
    }
  };

  const handleCompleteAddAccount = async (codeOrRedirect: string | null) => {
    if (!onCompleteAddAccount) return;
    const attempt = ++oauthAttemptRef.current;
    const isManual = codeOrRedirect !== null;
    setAccountError(null);
    if (isManual) {
      setLoopbackWaiting(false);
      setManualSubmitting(true);
    } else {
      setLoopbackWaiting(true);
    }
    try {
      await onCompleteAddAccount(codeOrRedirect);
      if (attempt !== oauthAttemptRef.current) return;
      setPendingOAuth(null);
      setManualOAuthInput('');
    } catch (err) {
      if (attempt !== oauthAttemptRef.current) return;
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      if (attempt === oauthAttemptRef.current) {
        setLoopbackWaiting(false);
        setManualSubmitting(false);
      }
    }
  };

  const handleCancelOAuth = () => {
    oauthAttemptRef.current += 1;
    onCancelAddAccount?.();
    setPendingOAuth(null);
    setLoopbackWaiting(false);
    setManualSubmitting(false);
    setOauthStarting(false);
    setAccountError(null);
    setManualOAuthInput('');
  };

  const handleImportCliAccount = async () => {
    if (!onImportCliAccount) return;
    setAccountBusy(true);
    setAccountError(null);
    try {
      await onImportCliAccount();
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountBusy(false);
    }
  };

  const handleSwitchAccount = async (accountId: string) => {
    if (!onSwitchAccount) return;
    setAccountBusy(true);
    setAccountError(null);
    try {
      await onSwitchAccount(accountId);
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountBusy(false);
    }
  };

  const handleSwitchAccountWithStop = async (accountId: string) => {
    if (!onSwitchAccountWithStop) return;
    setAccountBusy(true);
    setAccountError(null);
    try {
      await onSwitchAccountWithStop(accountId);
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountBusy(false);
    }
  };

  const handleRemoveAccount = async (accountId: string) => {
    if (!onRemoveAccount) return;
    setAccountBusy(true);
    setAccountError(null);
    try {
      await onRemoveAccount(accountId);
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountBusy(false);
    }
  };

  const handleRefreshAllAccounts = async () => {
    if (!onRefreshAllAccountsUsage) return;
    setAccountBusy(true);
    setAccountError(null);
    try {
      await onRefreshAllAccountsUsage();
    } catch (err) {
      setAccountError(err instanceof Error ? err.message : String(err));
    } finally {
      setAccountBusy(false);
    }
  };

  const handleCopyOAuthUrl = async () => {
    if (!pendingOAuth?.auth_url) return;
    try {
      await navigator.clipboard.writeText(pendingOAuth.auth_url);
      setCopiedOAuthUrl(true);
      setTimeout(() => setCopiedOAuthUrl(false), 1600);
    } catch {
      // ignore
    }
  };

  const oauthInFlight = oauthStarting || loopbackWaiting || manualSubmitting;
  const listActionBusy = accountBusy || oauthInFlight;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 18 }}>
      <div className="section-header">
        <h2>{t.settings.title}</h2>

        <button type="button" className="btn btn-primary" disabled={saving} onClick={handleSave}>
          {savedFlag ? <Check size={15} /> : <Save size={15} />}
          {saving ? t.settings.saving : savedFlag ? t.settings.saved : t.settings.save}
        </button>
      </div>

      {saveError && <div className="service-error-box">{saveError}</div>}

      <div className="settings-grid">
        {/* Per-Service Idle Timeout */}
        <div className="card" data-tour="settings-idle">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Clock size={16} color="#818cf8" />
            <h3 style={{ fontSize: 15 }}>{t.settings.idleSection}</h3>
          </div>

          {(['qwen_vl', 'flux', 'tts_tr'] as ServiceId[]).map((sid) => (
            <div key={sid} className="toggle-row">
              <span className="toggle-label" style={{ fontWeight: 500 }}>
                {t.services[sid].title}
              </span>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                <input
                  className="input"
                  type="number"
                  min={1}
                  max={240}
                  style={{ width: 76, textAlign: 'right' }}
                  value={draft.services[sid].idle_timeout_minutes}
                  onChange={(e) => updateServiceTimeout(sid, Number(e.target.value))}
                />
                <span style={{ fontSize: 12, color: 'var(--text-muted)', minWidth: 24 }}>
                  {t.settings.minutesUnit}
                </span>
              </div>
            </div>
          ))}

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.autoWakeTitle}
            </span>
            <button
              type="button"
              className={`switch ${draft.auto_wake ? 'on' : ''}`}
              onClick={() => setDraft((p) => ({ ...p, auto_wake: !p.auto_wake }))}
            />
          </div>
        </div>

        {/* Dedicated Notifications & GPU Retry Card */}
        <div className="card" data-testid="settings-notifications-card">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Bell size={16} color="#818cf8" />
            <h3 style={{ fontSize: 15 }}>{t.settings.notificationsSectionTitle}</h3>
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.notificationsTitle}
            </span>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  void testNotification().catch(() => {});
                }}
              >
                {t.settings.testNotification}
              </button>
              <button
                type="button"
                className={`switch ${draft.notifications_enabled !== false ? 'on' : ''}`}
                onClick={() =>
                  setDraft((p) => ({
                    ...p,
                    notifications_enabled: p.notifications_enabled === false,
                  }))
                }
              />
            </span>
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.notificationSoundTitle}
            </span>
            <button
              type="button"
              className={`switch ${
                draft.notifications_enabled !== false && draft.notification_sound !== false
                  ? 'on'
                  : ''
              }`}
              disabled={draft.notifications_enabled === false}
              onClick={() =>
                setDraft((p) => ({
                  ...p,
                  notification_sound: p.notification_sound === false,
                }))
              }
            />
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.retryRoundsLabel}
            </span>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <input
                className="input"
                type="number"
                min={0}
                max={500}
                title="0 = ∞ (unlimited)"
                style={{ width: 76, textAlign: 'right' }}
                value={draft.provision_retry_rounds ?? 12}
                onChange={(e) => {
                  const parsed = Number(e.target.value);
                  const val = Number.isFinite(parsed)
                    ? Math.max(0, Math.min(500, Math.floor(parsed)))
                    : 12;
                  setDraft((p) => ({ ...p, provision_retry_rounds: val }));
                }}
              />
            </div>
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.retryCooldownLabel}
            </span>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <input
                className="input"
                type="number"
                min={5}
                max={300}
                style={{ width: 76, textAlign: 'right' }}
                value={draft.provision_retry_cooldown_secs ?? 30}
                onChange={(e) => {
                  const val = Math.max(5, Math.min(300, Number(e.target.value) || 30));
                  setDraft((p) => ({ ...p, provision_retry_cooldown_secs: val }));
                }}
              />
              <span style={{ fontSize: 12, color: 'var(--text-muted)', minWidth: 24 }}>
                {t.settings.secondsUnit}
              </span>
            </div>
          </div>
        </div>

        {/* Local OpenAI API Server */}
        <div className="card">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <KeyRound size={16} color="#38bdf8" />
            <h3 style={{ fontSize: 15 }}>{t.settings.apiSection}</h3>
          </div>

          <div className="row-2">
            <div className="field">
              <label>{t.settings.apiPort}</label>
              <input
                className="input"
                type="number"
                min={1024}
                max={65535}
                value={apiPortDraft}
                onChange={(e) => {
                  const raw = e.target.value;
                  setApiPortDraft(raw);
                  const parsed = Number(raw);
                  if (raw.trim() !== '' && Number.isFinite(parsed) && parsed > 0) {
                    setDraft((p) => ({ ...p, api_port: Math.round(parsed) }));
                  }
                }}
                onBlur={() => {
                  const parsed = Number(apiPortDraft);
                  const clamped =
                    apiPortDraft.trim() !== '' && Number.isFinite(parsed) && parsed > 0
                      ? Math.max(1024, Math.min(65535, Math.round(parsed)))
                      : 8765;
                  setApiPortDraft(String(clamped));
                  setDraft((p) => ({ ...p, api_port: clamped }));
                }}
              />
            </div>

            <div className="field">
              <label>{t.settings.mcpPort}</label>
              <input
                className="input"
                type="number"
                min={1024}
                max={65535}
                value={draft.mcp_port ?? 8766}
                onChange={(e) =>
                  setDraft((p) => ({ ...p, mcp_port: Number(e.target.value) || 8766 }))
                }
              />
            </div>
          </div>

          <div className="field">
            <label>{t.settings.routerEndpointsLabel}</label>
            <div className="router-url-list">
              <div className="router-url-row" data-testid="settings-openai-url-row">
                <span className="router-url-badge">OpenAI</span>
                <code className="router-url-code">{effectiveOpenaiUrl}</code>
                <button
                  type="button"
                  className="btn btn-sm"
                  data-testid="settings-copy-openai-url"
                  onClick={() => void handleCopyRouterUrl('openai', effectiveOpenaiUrl)}
                >
                  {copiedUrl === 'openai' ? <Check size={13} color="#10b981" /> : <Copy size={13} />}
                  {copiedUrl === 'openai' ? t.snippets.copied : t.settings.copyKey}
                </button>
              </div>
              <div className="router-url-row" data-testid="settings-anthropic-url-row">
                <span className="router-url-badge">Anthropic</span>
                <code className="router-url-code">{effectiveAnthropicUrl}</code>
                <button
                  type="button"
                  className="btn btn-sm"
                  data-testid="settings-copy-anthropic-url"
                  onClick={() => void handleCopyRouterUrl('anthropic', effectiveAnthropicUrl)}
                >
                  {copiedUrl === 'anthropic' ? (
                    <Check size={13} color="#10b981" />
                  ) : (
                    <Copy size={13} />
                  )}
                  {copiedUrl === 'anthropic' ? t.snippets.copied : t.settings.copyKey}
                </button>
              </div>
            </div>
          </div>

          <div className="field">
            <label>{t.settings.apiKey}</label>
            <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
              <input
                className="input"
                type={showApiKey ? 'text' : 'password'}
                data-testid="settings-api-key-input"
                value={draft.api_key ?? ''}
                onChange={(e) => setDraft((p) => ({ ...p, api_key: e.target.value }))}
                placeholder={t.settings.apiKeyPlaceholder}
                style={{ fontFamily: 'var(--font-mono)', fontSize: 12, flex: 1, minWidth: 140 }}
              />
              <button
                type="button"
                className="btn btn-sm"
                data-testid="settings-toggle-api-key"
                onClick={() => setShowApiKey((v) => !v)}
                aria-label={showApiKey ? t.settings.hideKey : t.settings.showKey}
                title={showApiKey ? t.settings.hideKey : t.settings.showKey}
              >
                {showApiKey ? <EyeOff size={13} /> : <Eye size={13} />}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setDraft((p) => ({ ...p, api_key: generateRandomApiKey() }))}
              >
                <Sparkles size={13} />
                {t.settings.generateKey}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                data-testid="settings-copy-api-key"
                disabled={!draft.api_key}
                onClick={handleCopyApiKey}
              >
                {copiedKey ? <Check size={13} color="#10b981" /> : <Copy size={13} />}
                {copiedKey ? t.snippets.copied : t.settings.copyKey}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                data-testid="settings-clear-api-key"
                disabled={!draft.api_key}
                onClick={() => setDraft((p) => ({ ...p, api_key: '' }))}
                aria-label={t.settings.clearKey}
                title={t.settings.clearKey}
              >
                <X size={13} />
                {t.settings.clearKey}
              </button>
            </div>
          </div>

          <div className="toggle-row" style={{ marginTop: 4 }}>
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.closeToTrayTitle}
            </span>
            <button
              type="button"
              className={`switch ${draft.close_to_tray ? 'on' : ''}`}
              onClick={() => setDraft((p) => ({ ...p, close_to_tray: !p.close_to_tray }))}
            />
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.mcpEnabledTitle}
            </span>
            <button
              type="button"
              className={`switch ${(draft.mcp_enabled ?? true) ? 'on' : ''}`}
              onClick={() =>
                setDraft((p) => ({ ...p, mcp_enabled: !(p.mcp_enabled ?? true) }))
              }
            />
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.mcpApprovalTitle}
            </span>
            <button
              type="button"
              className={`switch ${(draft.mcp_require_approval ?? false) ? 'on' : ''}`}
              onClick={() =>
                setDraft((p) => ({
                  ...p,
                  mcp_require_approval: !(p.mcp_require_approval ?? false),
                }))
              }
            />
          </div>
        </div>

        {/* HF Token & Google Drive Cache */}
        <div className="card" id="settings-drive-card">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <HardDrive size={16} color="#10b981" />
            <h3 style={{ fontSize: 15 }}>{t.settings.hfDriveSection}</h3>
          </div>

          <div className="field">
            <label>{t.settings.hfToken}</label>
            <div style={{ display: 'flex', gap: 6 }}>
              <input
                className="input"
                type={showHfToken ? 'text' : 'password'}
                value={draft.hf_token ?? ''}
                onChange={(e) => setDraft((p) => ({ ...p, hf_token: e.target.value }))}
                placeholder={t.settings.hfTokenPlaceholder}
                style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }}
              />
              <button
                type="button"
                className="btn btn-icon"
                onClick={() => setShowHfToken((v) => !v)}
              >
                {showHfToken ? <EyeOff size={15} /> : <Eye size={15} />}
              </button>
            </div>
          </div>

          <div className="toggle-row">
            <span className="toggle-label" style={{ fontWeight: 500 }}>
              {t.settings.useDriveCache}
            </span>
            <button
              type="button"
              className={`switch ${draft.use_drive_cache ? 'on' : ''}`}
              onClick={() => setDraft((p) => ({ ...p, use_drive_cache: !p.use_drive_cache }))}
            />
          </div>

          <div className="field">
            <label>{t.settings.driveCachePath}</label>
            <input
              className="input"
              disabled={!draft.use_drive_cache}
              value={draft.drive_cache_path}
              onChange={(e) => setDraft((p) => ({ ...p, drive_cache_path: e.target.value }))}
              style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }}
            />
          </div>

          <div className="drive-status-row">
            <div className="drive-status-meta">
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
                {t.settings.driveStatusLabel}:
              </span>
              <span
                className={`drive-status-badge ${effectiveDriveStatus}`}
                data-testid="drive-status-badge"
              >
                {t.settings.driveStatusText[effectiveDriveStatus]}
              </span>
            </div>

            {draft.use_drive_cache && onConnectDrive && (
              <button
                type="button"
                className={`btn btn-sm${!driveState?.drive_persistent_configured ? ' btn-primary' : ''}`}
                disabled={driveBusy}
                onClick={handleConnectDrive}
              >
                {driveState?.drive_persistent_configured ? <Link2 size={13} /> : <KeyRound size={13} />}
                {effectiveDriveStatus === 'error'
                  ? t.settings.driveRetry
                  : effectiveDriveStatus === 'mounted'
                  ? t.settings.driveVerify
                  : t.settings.driveConnect}
              </button>
            )}
          </div>

          {(() => {
            const activeAcct = accounts.find((a) => a.id === activeAccountId) ?? accounts[0];
            const driveEmail = driveState?.drive_account_email ?? activeAcct?.email ?? null;
            const cacheGb = driveState?.drive_cache_used_gb;
            const usedGb = driveState?.drive_used_gb;
            const totalGb = driveState?.drive_total_gb;
            const storageParts: string[] = [];
            if (cacheGb != null && Number.isFinite(cacheGb)) {
              storageParts.push(`Cache ${cacheGb.toFixed(1)} GB`);
            }
            if (usedGb != null && totalGb != null && totalGb > 0) {
              storageParts.push(`Drive ${usedGb.toFixed(1)} / ${totalGb.toFixed(0)} GB`);
            }
            return (
              <div
                style={{
                  display: 'flex',
                  flexWrap: 'wrap',
                  gap: 12,
                  fontSize: 12,
                  color: 'var(--text-secondary)',
                  marginTop: 4,
                }}
                data-testid="drive-account-storage-meta"
              >
                <span>
                  {t.settings.driveAccountLabel}:{' '}
                  <strong style={{ color: 'var(--text-primary)', fontFamily: 'var(--font-mono)' }}>
                    {driveEmail ?? '—'}
                  </strong>
                </span>
                <span>
                  {t.settings.driveStorageLabel}:{' '}
                  <strong style={{ color: 'var(--text-primary)', fontFamily: 'var(--font-mono)' }}>
                    {storageParts.length > 0 ? storageParts.join(' · ') : '—'}
                  </strong>
                </span>
                {draft.use_drive_cache && driveState?.drive_persistent_configured && (
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, marginLeft: 'auto' }}>
                    <span className="drive-status-badge mounted">
                      {t.settings.drivePersistentReady}
                    </span>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      disabled={driveBusy}
                      onClick={async () => {
                        setDriveBusy(true);
                        setDriveActionError(null);
                        try {
                          await clearPersistentDrive();
                        } catch (err) {
                          setDriveActionError(err instanceof Error ? err.message : String(err));
                        } finally {
                          setDriveBusy(false);
                        }
                      }}
                    >
                      {t.settings.drivePersistentClear}
                    </button>
                  </span>
                )}
              </div>
            );
          })()}

          {effectiveDriveStatus === 'auth_required' && driveState?.drive_auth_url && (
            <div className="drive-auth-box" data-testid="drive-auth-box">
              <p className="drive-auth-prompt">{t.settings.driveAuthPrompt}</p>
              <a
                href={driveState.drive_auth_url}
                onClick={(e) => {
                  e.preventDefault();
                  void openExternalUrl(driveState.drive_auth_url!);
                }}
                className="drive-auth-url"
              >
                {driveState.drive_auth_url}
              </a>
              <div className="drive-auth-actions">
                <button type="button" className="btn btn-sm" onClick={handleCopyDriveUrl}>
                  {copiedDriveUrl ? <Check size={13} color="#10b981" /> : <Copy size={13} />}
                  {t.settings.driveCopyUrl}
                </button>
                {onConfirmDriveAuth && (
                  <button
                    type="button"
                    className="btn btn-sm btn-success"
                    disabled={driveBusy}
                    onClick={handleConfirmDriveAuth}
                  >
                    <Check size={13} />
                    {t.settings.driveConfirmAuth}
                  </button>
                )}
              </div>
            </div>
          )}

          {(driveActionError || driveState?.drive_error) && (
            <div className="service-error-box" data-testid="drive-error-box">
              {driveActionError ?? driveState?.drive_error}
            </div>
          )}

          {!draft.use_drive_cache && (
            <p className="drive-inline-hint">{t.onboarding.driveBody}</p>
          )}
          {draft.use_drive_cache && !config.use_drive_cache && (
            <p className="drive-inline-hint" data-testid="drive-unsaved-hint">
              {t.drive.saveFirstHint}
            </p>
          )}
          {draft.use_drive_cache &&
            config.use_drive_cache &&
            activeVms === 0 &&
            (effectiveDriveStatus === 'configured' || effectiveDriveStatus === 'disabled') && (
              <p className="drive-inline-hint" data-testid="drive-no-vm-hint">
                {t.drive.noVmHint}
              </p>
            )}
        </div>

        {/* CU Guardrails + Language + Tour Reset */}
        <div className="card" data-tour="settings-guardrails">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <ShieldAlert size={16} color="#f59e0b" />
            <h3 style={{ fontSize: 15 }}>{t.settings.guardrailsSection}</h3>
          </div>

          <div className="row-2">
            <div className="field">
              <label>{t.settings.dailyCuLimit}</label>
              <input
                className="input"
                type="number"
                min={0}
                step={0.5}
                value={draft.daily_cu_limit ?? ''}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    daily_cu_limit: e.target.value === '' ? null : Number(e.target.value),
                  }))
                }
                placeholder={t.settings.unlimitedPlaceholder}
              />
            </div>

            <div className="field">
              <label>{t.settings.sessionCuLimit}</label>
              <input
                className="input"
                type="number"
                min={0}
                step={0.5}
                value={draft.session_cu_limit ?? ''}
                onChange={(e) =>
                  setDraft((p) => ({
                    ...p,
                    session_cu_limit: e.target.value === '' ? null : Number(e.target.value),
                  }))
                }
                placeholder={t.settings.unlimitedPlaceholder}
              />
            </div>
          </div>

          <div
            style={{
              marginTop: 'auto',
              paddingTop: 12,
              borderTop: '1px solid var(--border-subtle)',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
              flexWrap: 'wrap',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <span style={{ fontSize: 12.5, color: 'var(--text-secondary)' }}>
                {t.settings.languageLabel}
              </span>
              <div className="lang-switch">
                <button
                  type="button"
                  className={draft.language === 'tr' ? 'active' : ''}
                  onClick={() => setDraft((p) => ({ ...p, language: 'tr' as LanguageCode }))}
                >
                  TR
                </button>
                <button
                  type="button"
                  className={draft.language === 'en' ? 'active' : ''}
                  onClick={() => setDraft((p) => ({ ...p, language: 'en' as LanguageCode }))}
                >
                  EN
                </button>
              </div>
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              {onOpenOnboarding && (
                <button
                  type="button"
                  className="btn btn-sm"
                  data-testid="settings-setup-check-btn"
                  onClick={onOpenOnboarding}
                >
                  {t.onboarding.settingsCheckBtn}
                </button>
              )}
              <button type="button" className="btn btn-sm" onClick={() => void onResetAllTours()}>
                <RotateCcw size={13} />
                {t.settings.replayTutorial}
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* Google / Colab Accounts Manager */}
      <div className="card" data-testid="accounts-settings-card">
        <div className="accounts-card-header">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Users size={16} color="#818cf8" />
            <h3 style={{ fontSize: 15 }}>{t.accounts.sectionTitle}</h3>
          </div>

          <div className="accounts-card-actions">
            <button
              type="button"
              className="btn btn-sm"
              disabled={listActionBusy || !onRefreshAllAccountsUsage}
              onClick={handleRefreshAllAccounts}
            >
              <RefreshCw size={13} className={accountBusy ? 'spin' : ''} />
              {t.accounts.refreshAll}
            </button>

            <button
              type="button"
              className="btn btn-sm"
              disabled={listActionBusy || !onImportCliAccount}
              onClick={handleImportCliAccount}
            >
              <Download size={13} />
              {t.accounts.importCli}
            </button>

            <button
              type="button"
              className="btn btn-sm btn-success"
              disabled={listActionBusy || !onStartAddAccount}
              onClick={handleStartAddAccount}
            >
              <UserPlus size={13} />
              {t.accounts.addAccount}
            </button>
          </div>
        </div>

        {activeVms > 0 && (
          <div className="account-vm-warning" role="status" data-testid="accounts-vm-warning">
            <AlertTriangle size={14} />
            <span>{t.accounts.activeVmWarning}</span>
          </div>
        )}

        {accountError && (
          <div className="service-error-box" role="alert" data-testid="accounts-error-box">
            {accountError}
          </div>
        )}

        {pendingOAuth && (
          <div className="oauth-pending-box" data-testid="oauth-pending-box">
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
              <strong style={{ fontSize: 13 }}>{t.accounts.oauthTitle}</strong>
              <button
                type="button"
                className="btn btn-sm"
                disabled={oauthStarting}
                onClick={handleCancelOAuth}
              >
                {t.accounts.cancel}
              </button>
            </div>

            <p style={{ fontSize: 12.5, color: 'var(--text-secondary)' }}>
              {t.accounts.oauthInstructions}
            </p>

            <a
              href={pendingOAuth.auth_url}
              onClick={(e) => {
                e.preventDefault();
                void openExternalUrl(pendingOAuth.auth_url);
              }}
              className="drive-auth-url"
            >
              {pendingOAuth.auth_url}
            </a>

            <div className="drive-auth-actions">
              <a
                href={pendingOAuth.auth_url}
                onClick={(e) => {
                  e.preventDefault();
                  void openExternalUrl(pendingOAuth.auth_url);
                }}
                className="btn btn-sm"
              >
                <ExternalLink size={13} />
                {t.accounts.oauthOpenLink}
              </a>
              <button type="button" className="btn btn-sm" onClick={handleCopyOAuthUrl}>
                {copiedOAuthUrl ? <Check size={13} color="#10b981" /> : <Copy size={13} />}
                {t.accounts.oauthCopyUrl}
              </button>
              {loopbackWaiting ? (
                <span
                  data-testid="oauth-loopback-waiting"
                  style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 12.5, color: 'var(--emerald)' }}
                >
                  <RefreshCw size={13} className="spin" />
                  {t.accounts.oauthAutoWaiting}
                </span>
              ) : (
                <button
                  type="button"
                  className="btn btn-sm btn-success"
                  disabled={accountBusy || manualSubmitting}
                  onClick={() => void handleCompleteAddAccount(null)}
                >
                  <Check size={13} />
                  {t.accounts.oauthRetryWait}
                </button>
              )}
            </div>

            <div className="field" style={{ marginTop: 4 }}>
              <label>{t.accounts.oauthManualLabel}</label>
              <div style={{ display: 'flex', gap: 6 }}>
                <input
                  className="input"
                  value={manualOAuthInput}
                  onChange={(e) => setManualOAuthInput(e.target.value)}
                  placeholder={t.accounts.oauthManualPlaceholder}
                  style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }}
                />
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={accountBusy || oauthStarting || manualSubmitting || !manualOAuthInput.trim()}
                  onClick={() => void handleCompleteAddAccount(manualOAuthInput.trim())}
                >
                  {t.accounts.oauthManualSubmit}
                </button>
              </div>
            </div>
          </div>
        )}

        <div className="accounts-list">
          {accounts.length === 0 ? (
            <span style={{ fontSize: 12.5, color: 'var(--text-muted)' }}>
              {t.accounts.empty}
            </span>
          ) : (
            accounts.map((acc) => {
              const isAct = activeAccountId ? acc.id === activeAccountId : acc.is_active;
              const u = acc.usage;
              const refreshed = formatAccountTime(u?.last_refreshed_at ?? u?.last_updated_at);
              return (
                <div
                  key={acc.id}
                  className={`account-row ${isAct ? 'active' : ''}`}
                  data-testid={`account-row-${acc.id}`}
                >
                  <div className="account-row-main">
                    <div className="account-row-title">
                      <strong>{acc.email}</strong>
                      {acc.label && acc.label !== acc.email && (
                        <span className="account-row-label">{acc.label}</span>
                      )}
                      {isAct && (
                        <span className="account-active-badge">{t.accounts.activeBadge}</span>
                      )}
                      {acc.reauth_required && (
                        <span
                          className="account-reauth-badge"
                          data-testid={`account-reauth-badge-${acc.id}`}
                          style={{
                            fontSize: 11,
                            padding: '2px 7px',
                            borderRadius: 999,
                            background: 'var(--amber-soft)',
                            color: 'var(--amber)',
                            fontWeight: 600,
                          }}
                        >
                          {t.accounts.reauthRequired}
                        </span>
                      )}
                    </div>

                    <div className="account-row-metrics">
                      <span>
                        <strong>
                          {u?.balance_cu != null ? `${u.balance_cu.toFixed(1)} CU` : '— CU'}
                        </strong>
                      </span>
                      <span>
                        {u?.usage_rate_per_hour != null
                          ? `${u.usage_rate_per_hour.toFixed(2)} CU/hr`
                          : '0.00 CU/hr'}
                      </span>
                      <span>
                        {t.accounts.dailySpent}: {u ? u.daily_cu_spent.toFixed(1) : '0.0'}
                      </span>
                      <span>
                        {t.accounts.sessionSpent}: {u ? u.session_cu_spent.toFixed(1) : '0.0'}
                      </span>
                      {refreshed && (
                        <span title={u?.last_refreshed_at ?? u?.last_updated_at ?? undefined}>
                          {t.accounts.lastRefreshed}: {refreshed}
                        </span>
                      )}
                    </div>
                  </div>

                  <div className="account-row-actions">
                    {acc.reauth_required && onStartAddAccount && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        data-testid={`account-reauth-btn-${acc.id}`}
                        disabled={listActionBusy}
                        onClick={() => void handleStartAddAccount()}
                      >
                        <RefreshCw size={13} />
                        {t.accounts.reauthAction}
                      </button>
                    )}
                    {!isAct && activeVms > 0 && onSwitchAccountWithStop ? (
                      <button
                        type="button"
                        className="btn btn-sm"
                        data-testid={`account-stop-switch-${acc.id}`}
                        disabled={listActionBusy}
                        onClick={() => void handleSwitchAccountWithStop(acc.id)}
                      >
                        {t.accounts.stopAndSwitch}
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={isAct || listActionBusy || !onSwitchAccount}
                        onClick={() => void handleSwitchAccount(acc.id)}
                      >
                        {t.accounts.switch}
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn btn-sm btn-danger-soft"
                      disabled={listActionBusy || !onRemoveAccount}
                      onClick={() => void handleRemoveAccount(acc.id)}
                    >
                      <Trash2 size={13} />
                      {t.accounts.remove}
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>

      {/* Custom Models Manager */}
      <div className="card" data-tour="settings-custom-models">
        <h3 style={{ fontSize: 15 }}>{t.settings.customModelsSection}</h3>

        <form onSubmit={handleAddModel} className="row-3" style={{ alignItems: 'end' }}>
          <div className="field">
            <label>{t.settings.serviceLabel}</label>
            <DarkSelect
              value={cmService}
              options={serviceOptions}
              onChange={(v) => setCmService(v as ServiceId)}
              ariaLabel={t.settings.serviceLabel}
            />
          </div>

          <div className="field">
            <label>{t.settings.modelNameLabel}</label>
            <input
              className="input"
              value={cmName}
              onChange={(e) => setCmName(e.target.value)}
              placeholder="My Model"
              required
            />
          </div>

          <div className="field">
            <label>{t.settings.hfRepoLabel}</label>
            <input
              className="input"
              value={cmRepo}
              onChange={(e) => setCmRepo(e.target.value)}
              placeholder="org/model-repo-id"
              required
            />
          </div>

          <div className="field">
            <label>{t.settings.gpuLabel}</label>
            <DarkSelect
              value={cmGpu}
              options={GPU_OPTIONS}
              onChange={(v) => setCmGpu(v as GpuType)}
              ariaLabel={t.settings.gpuLabel}
            />
          </div>

          <div style={{ gridColumn: 'span 2', display: 'flex', justifyContent: 'flex-end' }}>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={addingModel || !cmName.trim() || !cmRepo.trim()}
            >
              <Plus size={14} />
              {t.settings.addModel}
            </button>
          </div>
        </form>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 8, marginTop: 6 }}>
          {config.custom_models.length === 0 ? (
            <span style={{ fontSize: 12.5, color: 'var(--text-muted)' }}>
              {t.settings.noCustomModels}
            </span>
          ) : (
            config.custom_models.map((m) => (
              <div key={m.id} className="custom-model-row">
                <div>
                  <strong style={{ fontSize: 13 }}>{m.name}</strong>
                  <div
                    style={{
                      fontSize: 11.5,
                      color: 'var(--text-muted)',
                      fontFamily: 'var(--font-mono)',
                    }}
                  >
                    [{m.service}] {m.hf_repo} · {m.recommended_gpu}
                  </div>
                </div>
                <button
                  type="button"
                  className="btn btn-sm btn-danger-soft"
                  onClick={() => onRemoveCustomModel(m.id)}
                >
                  <Trash2 size={13} />
                  {t.settings.removeModel}
                </button>
              </div>
            ))
          )}
        </div>
      </div>

      {/* App Updates (GitHub Releases) */}
      <div className="panel-card" data-testid="settings-updates-card">
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: 12,
            flexWrap: 'wrap',
          }}
        >
          <div>
            <h3 style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <Download size={16} />
              {t.updates.title}
            </h3>
            <p style={{ fontSize: 12.5, color: 'var(--text-muted)', marginTop: 2 }}>
              {t.updates.subtitle}
            </p>
          </div>
          <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
            <span className="meta-tag">
              {t.updates.currentVersion}: v{effectiveUpdateInfo?.current_version ?? '0.2.5'}
            </span>
            {effectiveUpdateInfo?.install_mode && (
              <span className="meta-tag">
                {t.updates.installModeLabel}: {effectiveUpdateInfo.install_mode}
              </span>
            )}
          </div>
        </div>

        <div className="toggle-row" style={{ marginTop: 10 }}>
          <div>
            <div className="toggle-label">{t.updates.autoCheckLabel}</div>
            <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>
              {t.updates.autoCheckDesc}
            </div>
          </div>
          <button
            type="button"
            className={`switch ${(draft.auto_check_updates ?? true) ? 'on' : ''}`}
            onClick={() =>
              setDraft((d) => ({
                ...d,
                auto_check_updates: !(d.auto_check_updates ?? true),
              }))
            }
            aria-label={t.updates.autoCheckLabel}
          />
        </div>

        <div style={{ display: 'flex', gap: 10, alignItems: 'center', flexWrap: 'wrap', marginTop: 12 }}>
          <button
            type="button"
            className="btn"
            data-testid="check-updates-btn"
            disabled={checkingUpdate || installingUpdate}
            onClick={() => void handleCheckUpdates()}
          >
            <RefreshCw size={14} className={checkingUpdate ? 'spin' : ''} />
            {checkingUpdate ? t.updates.checking : t.updates.checkBtn}
          </button>

          {effectiveUpdateInfo?.update_available && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="install-update-btn"
              disabled={installingUpdate || checkingUpdate}
              onClick={() => void handleInstallUpdate()}
            >
              <Download size={14} />
              {installingUpdate ? t.updates.installing : t.updates.installBtn}
            </button>
          )}

          {effectiveUpdateInfo?.release_url && (
            <a
              href={effectiveUpdateInfo.release_url}
              onClick={(e) => {
                e.preventDefault();
                void openExternalUrl(effectiveUpdateInfo.release_url!);
              }}
              className="btn btn-sm"
              style={{ textDecoration: 'none' }}
            >
              <ExternalLink size={13} />
              {t.updates.viewOnGithub}
            </a>
          )}

          {effectiveUpdateInfo?.checked_at && (
            <span style={{ fontSize: 11.5, color: 'var(--text-muted)', marginLeft: 'auto' }}>
              {t.updates.lastChecked}: {formatAccountTime(effectiveUpdateInfo.checked_at)}
            </span>
          )}
        </div>

        {installingUpdate && updateProgress && (
          <div style={{ marginTop: 12 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12, marginBottom: 4 }}>
              <span>{updateProgress.message}</span>
              {updateProgress.percent != null && <span>{updateProgress.percent}%</span>}
            </div>
            <div
              style={{
                height: 6,
                borderRadius: 999,
                background: 'var(--surface-3, rgba(255,255,255,0.08))',
                overflow: 'hidden',
              }}
            >
              <div
                style={{
                  height: '100%',
                  width: `${Math.min(100, Math.max(0, updateProgress.percent ?? 15))}%`,
                  background: 'var(--accent, #7c5cff)',
                  transition: 'width 200ms ease',
                }}
              />
            </div>
          </div>
        )}

        {updateError && (
          <div className="service-error-box" style={{ marginTop: 10 }}>
            {updateError}
          </div>
        )}

        {updateInstallResult && (
          <div
            style={{
              marginTop: 10,
              padding: '8px 12px',
              borderRadius: 8,
              background: 'rgba(34, 197, 94, 0.12)',
              border: '1px solid rgba(34, 197, 94, 0.35)',
              fontSize: 12.5,
            }}
          >
            {updateInstallResult.message}
          </div>
        )}

        {effectiveUpdateInfo && !updateError && (
          <div
            style={{
              marginTop: 12,
              padding: '10px 12px',
              borderRadius: 8,
              background: effectiveUpdateInfo.update_available
                ? 'rgba(124, 92, 255, 0.12)'
                : 'rgba(255, 255, 255, 0.03)',
              border: effectiveUpdateInfo.update_available
                ? '1px solid rgba(124, 92, 255, 0.4)'
                : '1px solid var(--border)',
              fontSize: 12.5,
            }}
          >
            {effectiveUpdateInfo.no_releases_yet ? (
              <span style={{ color: 'var(--text-muted)' }}>{t.updates.noReleasesYet}</span>
            ) : effectiveUpdateInfo.update_available ? (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <strong>
                  {t.updates.availableTitle}: v{effectiveUpdateInfo.latest_version}
                </strong>
                {effectiveUpdateInfo.release_notes && (
                  <pre
                    style={{
                      margin: 0,
                      whiteSpace: 'pre-wrap',
                      fontFamily: 'inherit',
                      fontSize: 12,
                      color: 'var(--text-muted)',
                      maxHeight: 160,
                      overflowY: 'auto',
                    }}
                  >
                    {effectiveUpdateInfo.release_notes}
                  </pre>
                )}
              </div>
            ) : (
              <span style={{ color: 'var(--text-muted)' }}>
                {t.updates.upToDate}{' '}
                {effectiveUpdateInfo.latest_version && `(v${effectiveUpdateInfo.latest_version})`}
              </span>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
