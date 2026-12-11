import React, { useEffect, useState } from 'react';
import { Check, Copy, Eye, EyeOff, HardDrive, KeyRound, Link2 } from 'lucide-react';
import type {
  AppConfig,
  ColabAccountSummary,
  DriveConnectionState,
  DriveStatus,
} from '../../types/api';
import type { Translations } from '../../i18n/translations';
import { clearPersistentDrive, openExternalUrl } from '../../api/tauri';
import { formatStatusMessage, formatUserError } from '../../i18n/errorMessages';
import { formatNumber } from '../../lib/format';

interface DriveCacheSectionProps {
  draft: AppConfig;
  setDraft: React.Dispatch<React.SetStateAction<AppConfig>>;
  config: AppConfig;
  driveState?: DriveConnectionState;
  accounts: ColabAccountSummary[];
  activeAccountId: string | null;
  activeVms: number;
  t: Translations;
  onConnectDrive?: () => Promise<DriveConnectionState | void>;
  onConfirmDriveAuth?: () => Promise<DriveConnectionState | void>;
}

export const DriveCacheSection: React.FC<DriveCacheSectionProps> = ({
  draft,
  setDraft,
  config,
  driveState,
  accounts,
  activeAccountId,
  activeVms,
  t,
  onConnectDrive,
  onConfirmDriveAuth,
}) => {
  const [showHfToken, setShowHfToken] = useState(false);
  const [showClientSecret, setShowClientSecret] = useState(false);
  const [clientOpen, setClientOpen] = useState(
    Boolean(config.drive_client_id?.trim() || config.drive_client_secret?.trim())
  );
  const [driveBusy, setDriveBusy] = useState(false);
  const [driveActionError, setDriveActionError] = useState<string | null>(null);
  const [copiedDriveUrl, setCopiedDriveUrl] = useState(false);

  const effectiveDriveStatus: DriveStatus = driveState?.drive_status ?? 'disabled';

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
    if (!config.use_drive_cache || !draft.use_drive_cache) {
      setDriveActionError(null);
    }
  }, [config.use_drive_cache, draft.use_drive_cache]);

  const handleConnectDrive = async () => {
    if (!onConnectDrive) return;
    setDriveBusy(true);
    setDriveActionError(null);
    try {
      await onConnectDrive();
    } catch (err) {
      setDriveActionError(formatUserError(err, t));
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
      setDriveActionError(formatUserError(err, t));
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

  const clean = (v: string | null | undefined) => v?.trim() || null;
  const draftClientId = clean(draft.drive_client_id);
  const draftClientSecret = clean(draft.drive_client_secret);
  const savedClientId = clean(config.drive_client_id);
  const clientDirty =
    draftClientId !== savedClientId || draftClientSecret !== clean(config.drive_client_secret);
  const reauthNeeded = !clientDirty && driveState?.drive_client_reauth_needed === true;
  const clientInUse =
    !clientDirty &&
    savedClientId !== null &&
    driveState?.drive_persistent_configured === true &&
    driveState?.drive_client_reauth_needed !== true;

  // Open when there is something to see; afterwards the user's own toggle wins.
  const wantsOpen = savedClientId !== null || reauthNeeded;
  useEffect(() => {
    if (wantsOpen) setClientOpen(true);
  }, [wantsOpen]);

  const activeAcct = accounts.find((a) => a.id === activeAccountId) ?? accounts[0];
  const driveEmail = driveState?.drive_account_email ?? activeAcct?.email ?? null;
  const cacheGb = driveState?.drive_cache_used_gb;
  const usedGb = driveState?.drive_used_gb;
  const totalGb = driveState?.drive_total_gb;
  const storageParts: string[] = [];
  if (cacheGb != null && Number.isFinite(cacheGb)) {
    storageParts.push(`Cache ${formatNumber(cacheGb, t.locale, 1)} GB`);
  }
  if (usedGb != null && totalGb != null && totalGb > 0) {
    storageParts.push(`Drive ${formatNumber(usedGb, t.locale, 1)} / ${formatNumber(totalGb, t.locale, 0)} GB`);
  }

  return (
    <div className="card" id="settings-drive-card">
      <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
        <HardDrive size={16} color="#10b981" />
        <h3 style={{ fontSize: 15 }}>{t.settings.hfDriveSection}</h3>
      </div>

      <div className="field">
        <label>{t.settings.hfToken}</label>
        <div style={{ display: 'flex', gap: 6 }}>
          <input
            aria-label={t.settings.hfToken}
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
            aria-label={showHfToken ? t.settings.hideKey : t.settings.showKey}
            onClick={() => setShowHfToken((v) => !v)}
          >
            {showHfToken ? <EyeOff size={15} /> : <Eye size={15} />}
          </button>
        </div>
      </div>

      <details
        className="drive-client"
        data-testid="drive-client"
        open={clientOpen}
        onToggle={(e) => setClientOpen((e.currentTarget as HTMLDetailsElement).open)}
      >
        <summary>{t.settings.driveClientSection}</summary>
        <p className="drive-inline-hint">{t.settings.driveClientIntro}</p>
        <div className="field">
          <label htmlFor="drive-client-id">{t.settings.driveClientId}</label>
          <input
            id="drive-client-id"
            className="input"
            autoComplete="off"
            spellCheck={false}
            value={draft.drive_client_id ?? ''}
            onChange={(e) => setDraft((p) => ({ ...p, drive_client_id: e.target.value }))}
            placeholder={t.settings.driveClientIdPlaceholder}
            style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }}
          />
        </div>
        <div className="field">
          <label htmlFor="drive-client-secret">{t.settings.driveClientSecret}</label>
          <div style={{ display: 'flex', gap: 6 }}>
            <input
              id="drive-client-secret"
              className="input"
              type={showClientSecret ? 'text' : 'password'}
              autoComplete="off"
              spellCheck={false}
              value={draft.drive_client_secret ?? ''}
              onChange={(e) => setDraft((p) => ({ ...p, drive_client_secret: e.target.value }))}
              placeholder={t.settings.driveClientSecretPlaceholder}
              style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }}
            />
            <button
              type="button"
              className="btn btn-icon"
              aria-label={showClientSecret ? t.settings.hideKey : t.settings.showKey}
              onClick={() => setShowClientSecret((v) => !v)}
            >
              {showClientSecret ? <EyeOff size={15} /> : <Eye size={15} />}
            </button>
          </div>
        </div>
        {draftClientId !== null && draftClientSecret === null && (
          <p className="drive-inline-hint warn" data-testid="drive-client-secret-missing">
            {t.settings.driveClientSecretMissing}
          </p>
        )}
        {clientDirty && (
          <p className="drive-inline-hint" data-testid="drive-client-save-first">
            {t.settings.driveClientSaveFirst}
          </p>
        )}
        {reauthNeeded && (
          <p className="drive-inline-hint warn" data-testid="drive-client-reauth">
            {savedClientId !== null
              ? t.settings.driveClientReauth
              : t.settings.driveClientReauthShared}
            {!draft.use_drive_cache && ` ${t.settings.driveClientConnectNeedsCache}`}
          </p>
        )}
        {clientInUse && (
          <p className="drive-inline-hint ok" data-testid="drive-client-in-use">
            {t.settings.driveClientInUse}
          </p>
        )}
      </details>

      <div className="toggle-row">
        <span className="toggle-label" style={{ fontWeight: 500 }}>
          {t.settings.useDriveCache}
        </span>
        <button
          type="button"
          role="switch"
          aria-checked={draft.use_drive_cache}
          aria-label={t.settings.useDriveCache}
          className={`switch ${draft.use_drive_cache ? 'on' : ''}`}
          onClick={() => setDraft((p) => ({ ...p, use_drive_cache: !p.use_drive_cache }))}
        />
      </div>

      <div className="field">
        <label>{t.settings.driveCachePath}</label>
        <input
          aria-label={t.settings.driveCachePath}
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
        {/* Also with the model cache off: Blender uses the saved login on its own. */}
        {driveState?.drive_persistent_configured && (
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, marginLeft: 'auto' }}>
            <span className="drive-status-badge mounted">{t.settings.drivePersistentReady}</span>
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
                  setDriveActionError(formatUserError(err, t));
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
          <div>{driveActionError ?? formatStatusMessage(driveState?.drive_error, t)}</div>
          <div className="service-error-hint">{t.drive.settingsErrorHint}</div>
        </div>
      )}

      {!draft.use_drive_cache && <p className="drive-inline-hint">{t.onboarding.driveBody}</p>}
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
  );
};
