import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

type Listener = (ev: { payload: unknown }) => void;
const listeners = new Map<string, Listener>();
const unlistenCalls: string[] = [];

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (event: string, cb: Listener) => {
    listeners.set(event, cb);
    return () => {
      unlistenCalls.push(event);
    };
  }),
}));

import { listen } from '@tauri-apps/api/event';
import { subscribeToBackendEvents, type BackendEventHandlers } from '../client';

// Event name each handler is bound to; this is the backend contract (Rust `emit` names).
const EXPECTED: Array<[keyof BackendEventHandlers, string]> = [
  ['onServiceStateChanged', 'service-state-changed'],
  ['onUsageUpdated', 'usage-updated'],
  ['onDriveStateChanged', 'drive-state-changed'],
  ['onAccountsUpdated', 'accounts-updated'],
  ['onLogAppended', 'log-appended'],
  ['onMcpActivityUpdated', 'mcp-activity-updated'],
  ['onMachinesUpdated', 'machines-updated'],
  ['onUpdateAvailable', 'update-available'],
  ['onNavigateTab', 'navigate-tab'],
  ['onUpdateProgress', 'update-progress'],
];

describe('subscribeToBackendEvents', () => {
  beforeEach(() => {
    listeners.clear();
    unlistenCalls.length = 0;
    vi.mocked(listen).mockClear();
    window.__TAURI_INTERNALS__ = {};
  });

  afterEach(() => {
    delete window.__TAURI_INTERNALS__;
  });

  it('subscribes every handler to its backend event and forwards payloads', async () => {
    const handlers = Object.fromEntries(
      EXPECTED.map(([key]) => [key, vi.fn()])
    ) as unknown as Required<BackendEventHandlers>;

    const unsubscribe = await subscribeToBackendEvents(handlers);

    expect(vi.mocked(listen).mock.calls.map((c) => c[0])).toEqual(
      EXPECTED.map(([, event]) => event)
    );
    for (const [key, event] of EXPECTED) {
      listeners.get(event)!({ payload: { from: event } });
      expect(handlers[key]).toHaveBeenCalledTimes(1);
      expect(handlers[key]).toHaveBeenCalledWith({ from: event });
    }

    unsubscribe();
    expect(unlistenCalls).toEqual(EXPECTED.map(([, event]) => event));
  });

  it('only listens to events that have a handler', async () => {
    const onLogAppended = vi.fn();
    const onMachinesUpdated = vi.fn();
    const unsubscribe = await subscribeToBackendEvents({ onLogAppended, onMachinesUpdated });

    expect(vi.mocked(listen).mock.calls.map((c) => c[0])).toEqual([
      'log-appended',
      'machines-updated',
    ]);
    unsubscribe();
    expect(unlistenCalls).toEqual(['log-appended', 'machines-updated']);
  });

  it('does nothing outside Tauri', async () => {
    delete window.__TAURI_INTERNALS__;
    const unsubscribe = await subscribeToBackendEvents({ onLogAppended: vi.fn() });
    expect(listen).not.toHaveBeenCalled();
    expect(() => unsubscribe()).not.toThrow();
  });
});
