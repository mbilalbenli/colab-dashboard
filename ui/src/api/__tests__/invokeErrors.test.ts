import { describe, expect, it, vi } from 'vitest';

const tauriInvoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...args: unknown[]) => tauriInvoke(...args) }));

import { BackendError, errorCodeOf } from '../backendError';
import { invoke } from '../client';

describe('invoke error normalization', () => {
  it('passes results and arguments through', async () => {
    tauriInvoke.mockResolvedValueOnce({ ok: true });
    await expect(invoke('get_config', { a: 1 })).resolves.toEqual({ ok: true });
    expect(tauriInvoke).toHaveBeenCalledWith('get_config', { a: 1 });
    expect(tauriInvoke.mock.calls[0]).toHaveLength(2);
  });

  it('rethrows {code, message} rejections as BackendError', async () => {
    tauriInvoke.mockRejectedValueOnce({ code: 'ACCOUNT_NOT_FOUND', message: 'Account `x` not found.' });
    const err = await invoke('switch_account', { accountId: 'x' }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BackendError);
    expect(errorCodeOf(err)).toBe('ACCOUNT_NOT_FOUND');
    expect((err as Error).message).toBe('Account `x` not found.');
    expect(String(err)).toBe('Account `x` not found.');
  });

  it('leaves plain string rejections untouched', async () => {
    tauriInvoke.mockRejectedValueOnce('command not found');
    await expect(invoke('nope')).rejects.toBe('command not found');
  });
});
