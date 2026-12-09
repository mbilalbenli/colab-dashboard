import type {
  ColabAccountSummary,
  DashboardState,
  OAuthPendingInfo,
  UsageSnapshot,
} from '../types/api';
import { invoke, isTauriEnv } from './client';
import {
  activeMockServices,
  getMockPendingOAuth,
  makeMockUsage,
  mockState,
  nextMockAccountSeq,
  pushMockLog,
  recalcMockUsage,
  setMockPendingOAuth,
  syncActiveMockAccountUsage,
} from './mock';
import { getDashboardState, killAllVms } from './services';

export async function refreshUsage(): Promise<UsageSnapshot> {
  if (!isTauriEnv()) {
    recalcMockUsage();
    const now = new Date().toISOString();
    mockState.usage.last_updated_at = now;
    mockState.usage.last_refreshed_at = now;
    mockState.usage.account_id = mockState.active_account_id;
    syncActiveMockAccountUsage();
    return structuredClone(mockState.usage);
  }
  return invoke<UsageSnapshot>('refresh_usage');
}

export async function listAccounts(): Promise<ColabAccountSummary[]> {
  if (!isTauriEnv()) return structuredClone(mockState.accounts);
  return invoke<ColabAccountSummary[]>('list_accounts');
}

export async function startAddAccount(): Promise<OAuthPendingInfo> {
  if (!isTauriEnv()) {
    const state = `mock-oauth-${Date.now().toString(36)}`;
    const pending: OAuthPendingInfo = {
      auth_url: `https://accounts.google.com/o/oauth2/v2/auth?client_id=mock&redirect_uri=http%3A%2F%2F127.0.0.1%3A43210%2Fcallback&state=${state}`,
      state,
      redirect_uri: 'http://127.0.0.1:43210/callback',
    };
    setMockPendingOAuth(pending);
    return structuredClone(pending);
  }
  return invoke<OAuthPendingInfo>('start_add_account');
}

export async function completeAddAccount(
  codeOrRedirect?: string | null
): Promise<ColabAccountSummary> {
  if (!isTauriEnv()) {
    if (!getMockPendingOAuth()) {
      throw new Error('No OAuth account flow is currently pending.');
    }
    if (codeOrRedirect && codeOrRedirect.includes('error=')) {
      throw new Error('OAuth error returned in redirect URL.');
    }
    const seq = nextMockAccountSeq();
    const id = `acc-mock-${seq}`;
    const isFirst = mockState.accounts.length === 0;
    const usage = makeMockUsage(id, 100.0, 0.0);
    const created: ColabAccountSummary = {
      id,
      email: `user${seq}@example.com`,
      label: `Account ${seq}`,
      added_at: new Date().toISOString(),
      is_active: isFirst,
      reauth_required: false,
      usage,
    };
    mockState.accounts.push(created);
    if (isFirst) {
      mockState.active_account_id = id;
      mockState.usage = structuredClone(usage);
    }
    setMockPendingOAuth(null);
    pushMockLog(null, 'info', `Added account ${created.email} (mock).`);
    return structuredClone(created);
  }
  return invoke<ColabAccountSummary>('complete_add_account', {
    codeOrRedirect: codeOrRedirect ?? null,
  });
}

export async function cancelAddAccount(): Promise<void> {
  if (!isTauriEnv()) {
    setMockPendingOAuth(null);
    return;
  }
  await invoke<void>('cancel_add_account');
}

export async function importCliAccount(): Promise<ColabAccountSummary> {
  if (!isTauriEnv()) {
    const existing = mockState.accounts.find((a) => a.email === 'cli-imported@example.com');
    if (existing) return structuredClone(existing);
    const id = `acc-cli-${nextMockAccountSeq()}`;
    const isFirst = mockState.accounts.length === 0;
    const usage = makeMockUsage(id, 75.5, 0.5);
    const created: ColabAccountSummary = {
      id,
      email: 'cli-imported@example.com',
      label: 'CLI Imported',
      added_at: new Date().toISOString(),
      is_active: isFirst,
      usage,
    };
    mockState.accounts.push(created);
    if (isFirst) {
      mockState.active_account_id = id;
      mockState.usage = structuredClone(usage);
    }
    pushMockLog(null, 'info', 'Imported CLI account cli-imported@example.com (mock).');
    return structuredClone(created);
  }
  return invoke<ColabAccountSummary>('import_cli_account');
}

export async function removeAccount(accountId: string): Promise<void> {
  if (!isTauriEnv()) {
    const idx = mockState.accounts.findIndex((a) => a.id === accountId);
    if (idx < 0) {
      throw new Error(`Account \`${accountId}\` not found.`);
    }
    const target = mockState.accounts[idx];
    const active = activeMockServices();
    if (target.is_active && active.length > 0) {
      throw new Error(
        `Cannot remove the active account while services are active (${active.join(', ')}). Stop active services first.`
      );
    }
    mockState.accounts.splice(idx, 1);
    if (target.is_active) {
      const next = mockState.accounts[0] ?? null;
      if (next) {
        next.is_active = true;
        mockState.active_account_id = next.id;
        mockState.usage = structuredClone(next.usage ?? makeMockUsage(next.id, 0, 0));
      } else {
        mockState.active_account_id = null;
        mockState.usage = makeMockUsage(null, 0, 0);
        mockState.usage.balance_cu = null;
      }
    }
    pushMockLog(null, 'info', `Removed account ${target.email} (mock).`);
    return;
  }
  await invoke<void>('remove_account', { accountId });
}

export async function switchAccount(accountId: string): Promise<void> {
  if (!isTauriEnv()) {
    const target = mockState.accounts.find((a) => a.id === accountId);
    if (!target) {
      throw new Error(`Account \`${accountId}\` not found.`);
    }
    if (mockState.active_account_id === accountId) return;
    const active = activeMockServices();
    if (active.length > 0) {
      throw new Error(
        `Cannot switch accounts while services are active (${active.join(', ')}). Stop active services first.`
      );
    }
    for (const acc of mockState.accounts) {
      acc.is_active = acc.id === accountId;
    }
    mockState.active_account_id = accountId;
    mockState.drive = {
      drive_status: 'disabled',
      drive_auth_url: null,
      drive_error: null,
      drive_cache_path: mockState.config.drive_cache_path,
    };
    mockState.usage = structuredClone(target.usage ?? makeMockUsage(accountId, 0, 0));
    pushMockLog(null, 'info', `Switched active account to ${target.email} (mock).`);
    return;
  }
  await invoke<void>('switch_account', { accountId });
}

export async function switchAccountWithStop(accountId: string): Promise<DashboardState> {
  if (!isTauriEnv()) {
    await killAllVms();
    await switchAccount(accountId);
    return getDashboardState();
  }
  return invoke<DashboardState>('switch_account_with_stop', { accountId });
}

export async function refreshAllAccountsUsage(): Promise<ColabAccountSummary[]> {
  if (!isTauriEnv()) {
    const now = new Date().toISOString();
    for (const acc of mockState.accounts) {
      const base = acc.usage ?? makeMockUsage(acc.id, 50.0, 0.0);
      acc.usage = {
        ...base,
        last_updated_at: now,
        last_refreshed_at: now,
        account_id: acc.id,
      };
      if (acc.id === mockState.active_account_id) {
        mockState.usage = structuredClone(acc.usage);
      }
    }
    return structuredClone(mockState.accounts);
  }
  return invoke<ColabAccountSummary[]>('refresh_all_accounts_usage');
}
