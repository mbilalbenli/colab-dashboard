import React, { useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  ExternalLink,
  RefreshCw,
  Trash2,
  UserPlus,
  Users,
} from 'lucide-react';
import type { ColabAccountSummary, OAuthPendingInfo } from '../../types/api';
import type { Translations } from '../../i18n/translations';
import { openExternalUrl } from '../../api/tauri';
import { formatAccountTime } from './shared';
import { formatUserError } from '../../i18n/errorMessages';
import { formatNumber } from '../../lib/format';

interface AccountsSectionProps {
  accounts: ColabAccountSummary[];
  activeAccountId: string | null;
  activeVms: number;
  t: Translations;
  onSwitchAccount?: (accountId: string) => Promise<void>;
  onSwitchAccountWithStop?: (accountId: string) => Promise<void>;
  onRemoveAccount?: (accountId: string) => Promise<void>;
  onStartAddAccount?: () => Promise<OAuthPendingInfo>;
  onCompleteAddAccount?: (codeOrRedirect?: string | null) => Promise<ColabAccountSummary>;
  onCancelAddAccount?: () => void;
  onImportCliAccount?: () => Promise<ColabAccountSummary>;
  onRefreshAllAccountsUsage?: () => Promise<ColabAccountSummary[]>;
}

export const AccountsSection: React.FC<AccountsSectionProps> = ({
  accounts,
  activeAccountId,
  activeVms,
  t,
  onSwitchAccount,
  onSwitchAccountWithStop,
  onRemoveAccount,
  onStartAddAccount,
  onCompleteAddAccount,
  onCancelAddAccount,
  onImportCliAccount,
  onRefreshAllAccountsUsage,
}) => {
  const [accountBusy, setAccountBusy] = useState(false);
  const [oauthStarting, setOauthStarting] = useState(false);
  const [loopbackWaiting, setLoopbackWaiting] = useState(false);
  const [manualSubmitting, setManualSubmitting] = useState(false);
  const [accountError, setAccountError] = useState<string | null>(null);
  const [pendingOAuth, setPendingOAuth] = useState<OAuthPendingInfo | null>(null);
  const [manualOAuthInput, setManualOAuthInput] = useState('');
  const [copiedOAuthUrl, setCopiedOAuthUrl] = useState(false);
  const oauthAttemptRef = useRef(0);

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
      setAccountError(formatUserError(err, t));
    } finally {
      if (attempt === oauthAttemptRef.current) {
        setLoopbackWaiting(false);
        setManualSubmitting(false);
      }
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
      setAccountError(formatUserError(err, t));
      setOauthStarting(false);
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

  const runAccountAction = async (fn: () => Promise<unknown>) => {
    setAccountBusy(true);
    setAccountError(null);
    try {
      await fn();
    } catch (err) {
      setAccountError(formatUserError(err, t));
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
            onClick={() => onRefreshAllAccountsUsage && void runAccountAction(onRefreshAllAccountsUsage)}
          >
            <RefreshCw size={13} className={accountBusy ? 'spin' : ''} />
            {t.accounts.refreshAll}
          </button>

          <button
            type="button"
            className="btn btn-sm"
            disabled={listActionBusy || !onImportCliAccount}
            onClick={() => onImportCliAccount && void runAccountAction(onImportCliAccount)}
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
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 6,
                  fontSize: 12.5,
                  color: 'var(--emerald)',
                }}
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
                aria-label={t.accounts.oauthManualLabel}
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
          <span style={{ fontSize: 12.5, color: 'var(--text-muted)' }}>{t.accounts.empty}</span>
        ) : (
          accounts.map((acc) => {
            const isAct = activeAccountId ? acc.id === activeAccountId : acc.is_active;
            const u = acc.usage;
            const refreshed = formatAccountTime(u?.last_refreshed_at ?? u?.last_updated_at, t.locale);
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
                    {isAct && <span className="account-active-badge">{t.accounts.activeBadge}</span>}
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
                        {u?.balance_cu != null ? `${formatNumber(u.balance_cu, t.locale, 1)} CU` : '— CU'}
                      </strong>
                    </span>
                    <span>
                      {u?.usage_rate_per_hour != null
                        ? `${formatNumber(u.usage_rate_per_hour, t.locale, 2)} ${t.common.cuPerHour}`
                        : `${formatNumber(0, t.locale, 2)} ${t.common.cuPerHour}`}
                    </span>
                    <span>
                      {t.accounts.dailySpent}: {u ? formatNumber(u.daily_cu_spent, t.locale, 1) : formatNumber(0, t.locale, 1)}
                    </span>
                    <span>
                      {t.accounts.sessionSpent}: {u ? formatNumber(u.session_cu_spent, t.locale, 1) : formatNumber(0, t.locale, 1)}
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
                      onClick={() => void runAccountAction(() => onSwitchAccountWithStop(acc.id))}
                    >
                      {t.accounts.stopAndSwitch}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={isAct || listActionBusy || !onSwitchAccount}
                      onClick={() => onSwitchAccount && void runAccountAction(() => onSwitchAccount(acc.id))}
                    >
                      {t.accounts.switch}
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-sm btn-danger-soft"
                    disabled={listActionBusy || !onRemoveAccount}
                    onClick={() => onRemoveAccount && void runAccountAction(() => onRemoveAccount(acc.id))}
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
  );
};
