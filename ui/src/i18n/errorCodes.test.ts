import { describe, expect, it } from 'vitest';
import { BACKEND_ERROR_CODES, BackendError } from '../api/backendError';
import { formatUserError, mentionsRunningVm, messageForErrorCode } from './errorMessages';
import { translations } from './translations';

const { en, tr } = translations;

describe('formatUserError with backend error codes', () => {
  it('maps every known code to a non-empty localized message in each language', () => {
    for (const code of BACKEND_ERROR_CODES) {
      for (const t of [en, tr]) {
        const msg = messageForErrorCode(code, t);
        if (code === 'UNKNOWN') {
          expect(msg, code).toBeNull();
        } else {
          expect(msg, code).toBeTruthy();
          expect(msg, code).not.toBe(t.errors.generic);
        }
      }
    }
  });

  it('prefers the code over misleading English text', () => {
    // The text would match the generic "timed out" fallback; the code says otherwise.
    const err = new BackendError('ACCOUNT_NOT_FOUND', 'lookup timed out');
    expect(formatUserError(err, en)).toBe(en.errors.accountNotFound);
    expect(formatUserError(err, tr)).toBe(tr.errors.accountNotFound);
  });

  it('maps codes whose English text is not recognised by the fallback', () => {
    expect(
      formatUserError(
        new BackendError('PORT_IN_USE', 'Failed to bind API server on http://127.0.0.1:18400: port is already in use'),
        en
      )
    ).toBe(en.errors.portInUse);
    expect(formatUserError(new BackendError('ALREADY_STOPPED', 'gone'), tr)).toBe(tr.errors.alreadyStopped);
    expect(formatUserError(new BackendError('VM_STOP_FAILED', 'x'), en)).toBe(en.errors.stopMayRun);
    expect(formatUserError(new BackendError('UPDATE_NO_ASSET', 'x'), en)).toBe(en.errors.updateNoAsset);
  });

  it('accepts a raw {code, message} rejection object', () => {
    expect(formatUserError({ code: 'SERVICES_ACTIVE', message: 'x' }, en)).toBe(en.errors.activeVmsBlock);
  });

  it('falls back to English matching for UNKNOWN and unrecognised codes', () => {
    expect(formatUserError(new BackendError('UNKNOWN', 'Unassign failed: runtime busy'), en)).toBe(
      en.errors.stopFailed
    );
    expect(formatUserError({ code: 'SOME_FUTURE_CODE', message: 'Request timed out' }, en)).toBe(
      en.errors.timeout
    );
    expect(formatUserError(new BackendError('UNKNOWN', 'Model `x` is not in the catalog'), en)).toBe(
      'Model `x` is not in the catalog'
    );
  });

  it('never shows [object Object] for coded objects without a known code', () => {
    expect(formatUserError({ code: 'NEW_CODE', message: 'Disk full' }, en)).toBe('Disk full');
    expect(formatUserError({ code: 'NEW_CODE' }, en)).toBe(en.errors.generic);
  });

  it('still sanitizes the fallback text of a coded error', () => {
    const out = formatUserError(new BackendError('UNKNOWN', 'Cannot read /' + 'home/alice/.config/x: denied'), en);
    expect(out).not.toContain('alice');
    expect(out).toContain('<local-path>');
  });

  it('keeps plain string errors working as before', () => {
    expect(formatUserError('Account `a@b.c` not found.', en)).toBe(en.errors.accountNotFound);
    expect(formatUserError(new Error('Ports must be between 1 and 65535.'), en)).toBe(en.errors.invalidPort);
  });
});

describe('BackendError', () => {
  it('stringifies to the backend message so String(err) callers are unchanged', () => {
    const err = new BackendError('STOP_FAILED', 'Unassign failed: x');
    expect(String(err)).toBe('Unassign failed: x');
    expect(err.message).toBe('Unassign failed: x');
    expect(err).toBeInstanceOf(Error);
  });
});

describe('mentionsRunningVm with error codes', () => {
  it('trusts stop-failure codes even when the text has no running-VM wording', () => {
    expect(mentionsRunningVm('Fehler', 'VM_STOP_FAILED')).toBe(true);
    expect(mentionsRunningVm('x', 'KILL_ALL_PARTIAL')).toBe(true);
    expect(mentionsRunningVm('x', 'TIMEOUT')).toBe(false);
    expect(mentionsRunningVm('VM is still running', null)).toBe(true);
  });
});
