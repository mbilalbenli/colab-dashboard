import { useCallback, useRef } from 'react';
import type { ColabAccountSummary, OAuthPendingInfo } from '../types/api';
import { formatUserError } from '../i18n/errorMessages';
import {
  cancelAddAccount,
  completeAddAccount,
  getDashboardState,
  importCliAccount,
  refreshAllAccountsUsage,
  refreshUsage,
  removeAccount,
  startAddAccount,
  switchAccount,
  switchAccountWithStop,
} from '../api/tauri';
import {
  applyUsageUpdate,
  normalizeDashboardState,
  resolveAccountsUpdateState,
} from './dashboardState';
import type { DashboardData } from './useDashboardData';
import type { ShowToast } from './useToast';

/** Colab account switching, OAuth add/import/remove and CU usage refreshes. */
export function useAccountActions(dashboard: DashboardData, showToast: ShowToast) {
  const { setState, setUsageLoading, t, mutationEpochRef } = dashboard;
  // Each OAuth attempt bumps this so a superseded/cancelled attempt never surfaces errors.
  const oauthAttemptEpochRef = useRef(0);

  const handleRefreshUsage = async () => {
    setUsageLoading(true);
    try {
      const usage = await refreshUsage();
      setState((prev) => (prev ? applyUsageUpdate(prev, usage) : prev));
    } catch (e) {
      showToast(formatUserError(e, t), 'error');
    } finally {
      setUsageLoading(false);
    }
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

  return {
    handleRefreshUsage,
    handleSwitchAccount,
    handleSwitchAccountWithStop,
    handleRemoveAccount,
    handleCancelAddAccount,
    handleStartAddAccount,
    handleCompleteAddAccount,
    handleImportCliAccount,
    handleRefreshAllAccountsUsage,
  };
}
