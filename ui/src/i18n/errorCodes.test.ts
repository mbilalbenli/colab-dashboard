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

// Real texts produced by src-tauri (errors.rs prefixes) paired with the expected message key.
const RUST_MESSAGES: Array<[string, string, keyof typeof en.errors]> = [
  ['BIND_FAILED', 'Failed to bind API server on http://127.0.0.1:18400: Permission denied (os error 13)', 'bindFailed'],
  ['BIND_FAILED', 'Failed to bind MCP server on http://127.0.0.1:18401: connection refused', 'bindFailed'],
  ['PORT_IN_USE', 'Failed to bind API server on http://127.0.0.1:18400: port is already in use (os error 98)', 'portInUse'],
  ['OAUTH_CONFIG_MISSING', 'OAuth client configuration not found. Install google-colab-cli, set COLAB_OAUTH_CLIENT_ID/COLAB_OAUTH_CLIENT_CONFIG, or place oauth_config.json in the colab-dashboard config directory.', 'oauthConfigMissing'],
  ['OAUTH_FAILED', 'OAuth authorization denied: access_denied', 'oauthFailed'],
  ['OAUTH_FAILED', 'OAuth state mismatch — rejecting callback for security.', 'oauthFailed'],
  ['OAUTH_FAILED', 'Invalid OAuth redirect URL: relative URL without a base', 'oauthFailed'],
  ['OAUTH_FAILED', 'Failed to bind local OAuth callback listener: Address in use', 'oauthFailed'],
  ['CLI_TOKEN_MISSING', 'No existing google-colab-cli OAuth token found in keyring or ~/.config/colab-cli/token.json.', 'cliTokenMissing'],
  ['MODEL_INVALID', 'Model `id` and `hf_repo` are required.', 'modelInvalid'],
  ['MODEL_NOT_FOUND', 'Custom model `my-model` not found.', 'modelNotFound'],
  ['UPDATE_SOURCE_DIRTY', 'Local repository at /srv/app has uncommitted changes. Commit or stash changes before self-updating, or download v1.2.3 manually from GitHub Releases.', 'updateSourceDirty'],
  ['UPDATE_UP_TO_DATE', 'Already on the latest version (v1.2.3).', 'updateUpToDate'],
  ['UPDATE_INSTALL_FAILED', 'Package installation failed (exit code Some(100)). Package is saved at /tmp/x.deb', 'updateInstallFailed'],
  ['UPDATE_INSTALL_FAILED', 'git fetch failed: fatal: unable to access: Connection refused', 'updateInstallFailed'],
  ['UPDATE_INSTALL_FAILED', 'git pull --ff-only failed: HTTP 401 from remote', 'updateInstallFailed'],
  ['UPDATE_INSTALL_FAILED', 'Build failed during self-update: step timed out', 'updateInstallFailed'],
  // Blender pipeline (errors.rs `*_PREFIX` constants); tails mimic tool/OS output.
  ['BLENDER_MODEL_NOT_ALLOWED', 'Blender model not allowed: `blender/9.9` is not a supported Blender version.', 'blenderModelNotAllowed'],
  ['BLENDER_GPU_MISMATCH', 'Blender GPU mismatch: the live Blender session `colabdash-blender` runs on L4, but T4 was requested.', 'blenderGpuMismatch'],
  ['DRIVE_NOT_MOUNTED', 'Google Drive is not mounted on the VM (HTTP 412).', 'driveNotMounted'],
  ['SKILL_INSTALL_FAILED', 'Skill install failed: Permission denied (os error 13)', 'skillInstallFailed'],
  ['SKILL_TARGET_MANAGED_EXTERNALLY', 'Skill target is managed externally: the target is a symlink', 'skillManagedExternally'],
  ['SKILL_LOCALLY_MODIFIED', 'Skill was modified locally: installed sha256 differs from the manifest', 'skillLocallyModified'],
  ['CLI_SHIM_INSTALL_FAILED', 'CLI shortcut install failed: connection refused', 'cliShimInstallFailed'],
  ['WORKER_TOKEN_DELIVERY_FAILED', 'Worker token delivery failed: `colab upload` timed out after 60s (HTTP 401)', 'workerTokenDeliveryFailed'],
];

describe('Rust-originated user messages (command rejections)', () => {
  it.each(RUST_MESSAGES)('%s: %s', (code, message, key) => {
    for (const t of [en, tr]) {
      // By backend code ...
      expect(formatUserError(new BackendError(code, message), t)).toBe(t.errors[key]);
      // ... and by the English text alone (UNKNOWN / older backend).
      expect(formatUserError(new BackendError('UNKNOWN', message), t)).toBe(t.errors[key]);
      expect(formatUserError(message, t)).toBe(t.errors[key]);
    }
  });

  it('shows no internal details (env vars, config keys, shell paths, tool names) in any new message', () => {
    const keys = [
      'bindFailed', 'oauthConfigMissing', 'oauthFailed', 'cliTokenMissing', 'modelInvalid',
      'modelNotFound', 'updateInstallFailed', 'updateSourceDirty', 'updateUpToDate',
      'blenderModelNotAllowed', 'blenderGpuMismatch', 'driveNotMounted', 'skillInstallFailed',
      'skillManagedExternally', 'skillLocallyModified', 'cliShimInstallFailed', 'workerTokenDeliveryFailed',
    ] as const;
    for (const t of [en, tr]) {
      for (const k of keys) {
        const text = t.errors[k];
        expect(text, k).not.toMatch(/COLAB_OAUTH|hf_repo|\.config|token\.json|pkexec|--ff-only|os error|\{|\}/);
        expect(text.trim().length, k).toBeGreaterThan(10);
        expect(text, k).toMatch(/[.]$/);
      }
    }
    // Turkish strings are not accidental copies of the English ones.
    for (const k of keys) expect(tr.errors[k], k).not.toBe(en.errors[k]);
  });
});
