import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  ColabAccountSummary,
  DriveConnectionState,
  LogEntry,
  MachineInfo,
  McpCallRecord,
  ServiceRuntimeState,
  UpdateCheckResult,
  UpdateProgressEvent,
  UsageSnapshot,
} from '../types/api';

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export { invoke };

export function isTauriEnv(): boolean {
  return typeof window !== 'undefined' && Boolean(window.__TAURI_INTERNALS__);
}

export async function openExternalUrl(url: string): Promise<void> {
  if (isTauriEnv()) {
    await invoke<void>('open_external_url', { url });
    return;
  }
  if (typeof window !== 'undefined' && typeof window.open === 'function') {
    window.open(url, '_blank', 'noopener,noreferrer');
  }
}

export function buildAuthHeaders(apiKey?: string | null): Record<string, string> {
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
  };
  if (apiKey && apiKey.trim().length > 0) {
    headers['Authorization'] = `Bearer ${apiKey.trim()}`;
  }
  return headers;
}

export interface BackendEventHandlers {
  onServiceStateChanged?: (runtime: ServiceRuntimeState) => void;
  onUsageUpdated?: (usage: UsageSnapshot) => void;
  onDriveStateChanged?: (drive: DriveConnectionState) => void;
  onAccountsUpdated?: (accounts: ColabAccountSummary[]) => void;
  onLogAppended?: (entry: LogEntry) => void;
  onMcpActivityUpdated?: (record: McpCallRecord) => void;
  onMachinesUpdated?: (machines: MachineInfo[]) => void;
  onUpdateAvailable?: (info: UpdateCheckResult) => void;
  onUpdateProgress?: (progress: UpdateProgressEvent) => void;
  onNavigateTab?: (tab: string) => void;
}

export async function subscribeToBackendEvents(
  handlers: BackendEventHandlers
): Promise<() => void> {
  if (!isTauriEnv()) return () => {};

  const unlisteners: UnlistenFn[] = [];
  if (handlers.onServiceStateChanged) {
    unlisteners.push(
      await listen<ServiceRuntimeState>('service-state-changed', (ev) => {
        handlers.onServiceStateChanged?.(ev.payload);
      })
    );
  }
  if (handlers.onUsageUpdated) {
    unlisteners.push(
      await listen<UsageSnapshot>('usage-updated', (ev) => {
        handlers.onUsageUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onDriveStateChanged) {
    unlisteners.push(
      await listen<DriveConnectionState>('drive-state-changed', (ev) => {
        handlers.onDriveStateChanged?.(ev.payload);
      })
    );
  }
  if (handlers.onAccountsUpdated) {
    unlisteners.push(
      await listen<ColabAccountSummary[]>('accounts-updated', (ev) => {
        handlers.onAccountsUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onLogAppended) {
    unlisteners.push(
      await listen<LogEntry>('log-appended', (ev) => {
        handlers.onLogAppended?.(ev.payload);
      })
    );
  }
  if (handlers.onMcpActivityUpdated) {
    unlisteners.push(
      await listen<McpCallRecord>('mcp-activity-updated', (ev) => {
        handlers.onMcpActivityUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onMachinesUpdated) {
    unlisteners.push(
      await listen<MachineInfo[]>('machines-updated', (ev) => {
        handlers.onMachinesUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onUpdateAvailable) {
    unlisteners.push(
      await listen<UpdateCheckResult>('update-available', (ev) => {
        handlers.onUpdateAvailable?.(ev.payload);
      })
    );
  }
  if (handlers.onNavigateTab) {
    unlisteners.push(
      await listen<string>('navigate-tab', (ev) => {
        handlers.onNavigateTab?.(ev.payload);
      })
    );
  }
  if (handlers.onUpdateProgress) {
    unlisteners.push(
      await listen<UpdateProgressEvent>('update-progress', (ev) => {
        handlers.onUpdateProgress?.(ev.payload);
      })
    );
  }

  return () => {
    for (const fn of unlisteners) fn();
  };
}

export async function openMainDashboard(tab?: string): Promise<void> {
  if (!isTauriEnv()) {
    if (tab) {
      window.location.hash = '';
    }
    return;
  }
  await invoke<void>('open_main_dashboard', { tab: tab ?? null });
}
