import React, { useState } from 'react';
import { Check, Copy, ExternalLink, HardDrive } from 'lucide-react';
import { openExternalUrl } from '../api/tauri';
import type { DriveConnectionState } from '../types/api';
import type { Translations } from '../i18n/translations';
import { formatUserError } from '../i18n/errorMessages';

interface DriveAuthBannerProps {
  driveState: DriveConnectionState;
  t: Translations;
  onConfirmDriveAuth: () => Promise<DriveConnectionState | void>;
}

export const DriveAuthBanner: React.FC<DriveAuthBannerProps> = ({
  driveState,
  t,
  onConfirmDriveAuth,
}) => {
  const [confirming, setConfirming] = useState(false);
  const [copied, setCopied] = useState(false);
  const [confirmError, setConfirmError] = useState<string | null>(null);

  if (driveState.drive_status !== 'auth_required' || !driveState.drive_auth_url) {
    return null;
  }

  const handleCopy = async () => {
    if (!driveState.drive_auth_url) return;
    try {
      await navigator.clipboard.writeText(driveState.drive_auth_url);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      // ignore clipboard errors
    }
  };

  const handleConfirm = async () => {
    setConfirming(true);
    setConfirmError(null);
    try {
      await onConfirmDriveAuth();
    } catch (err) {
      setConfirmError(formatUserError(err, t));
    } finally {
      setConfirming(false);
    }
  };

  return (
    <div
      className="global-drive-banner"
      role="alert"
      data-testid="global-drive-auth-banner"
    >
      <div className="global-drive-banner-head">
        <HardDrive size={15} color="#7dd3fc" />
        <strong>{t.drive.authRequiredTitle}</strong>
      </div>
      <p className="drive-auth-prompt">{t.drive.authRequiredBody}</p>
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
        <a
          href={driveState.drive_auth_url}
          onClick={(e) => {
            e.preventDefault();
            void openExternalUrl(driveState.drive_auth_url!);
          }}
          className="btn btn-sm"
        >
          <ExternalLink size={13} />
          {t.drive.openUrl}
        </a>
        <button type="button" className="btn btn-sm" onClick={handleCopy}>
          {copied ? <Check size={13} color="#10b981" /> : <Copy size={13} />}
          {copied ? t.drive.copiedUrl : t.drive.copyUrl}
        </button>
        <button
          type="button"
          className="btn btn-sm btn-success"
          disabled={confirming}
          onClick={handleConfirm}
        >
          <Check size={13} />
          {confirming ? t.drive.confirming : t.drive.confirmAuth}
        </button>
      </div>
      {confirmError && <div className="service-error-box">{confirmError}</div>}
    </div>
  );
};
