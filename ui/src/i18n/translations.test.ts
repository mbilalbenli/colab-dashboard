import { describe, expect, it } from 'vitest';
import { translations } from './translations';
import { formatUserError } from './errorMessages';

function collectLeafEntries(obj: unknown, prefix = ''): Map<string, string> {
  const out = new Map<string, string>();
  if (Array.isArray(obj)) {
    obj.forEach((item, idx) => {
      for (const [k, v] of collectLeafEntries(item, `${prefix}[${idx}]`)) {
        out.set(k, v);
      }
    });
    return out;
  }
  if (obj && typeof obj === 'object') {
    for (const [key, val] of Object.entries(obj as Record<string, unknown>)) {
      const next = prefix ? `${prefix}.${key}` : key;
      for (const [k, v] of collectLeafEntries(val, next)) {
        out.set(k, v);
      }
    }
    return out;
  }
  out.set(prefix, String(obj ?? ''));
  return out;
}

function extractPlaceholders(value: string): string[] {
  return [...value.matchAll(/\{([a-zA-Z0-9_]+)\}/g)].map((m) => m[1]).sort();
}

describe('translations parity & user error sanitization', () => {
  it('keeps 100% TR/EN leaf key parity, non-empty strings, and identical placeholders', () => {
    const trLeaves = collectLeafEntries(translations.tr);
    const enLeaves = collectLeafEntries(translations.en);

    expect([...trLeaves.keys()].sort()).toEqual([...enLeaves.keys()].sort());

    for (const [key, trVal] of trLeaves.entries()) {
      const enVal = enLeaves.get(key) ?? '';
      expect(trVal.trim().length, `empty TR leaf at ${key}`).toBeGreaterThan(0);
      expect(enVal.trim().length, `empty EN leaf at ${key}`).toBeGreaterThan(0);
      expect(extractPlaceholders(trVal), `placeholder mismatch at ${key}`).toEqual(
        extractPlaceholders(enVal)
      );
    }
  });

  it('maps technical errors to clear localized copy without leaking paths or secrets', () => {
    expect(formatUserError(new Error('OAuth invalid_grant'), translations.tr)).toBe(
      translations.tr.errors.authExpired
    );
    expect(formatUserError(new Error('Failed to fetch / ECONNREFUSED'), translations.en)).toBe(
      translations.en.errors.connectionRefused
    );

    const leaked = formatUserError(
      new Error('Failed at /' + 'home/bilal/.config/colab-dashboard/auth Bearer sk-colab-secret123456'),
      translations.en
    );
    expect(leaked).not.toContain('/' + 'home/bilal');
    expect(leaked).not.toContain('sk-colab-secret123456');
  });
  it('redacts Windows user paths (raw and JSON-escaped) from fallback error details', () => {
    const raw = formatUserError(
      new Error('Failed to read C:\\' + 'Users\\Alice\\AppData\\Roaming\\colab-dashboard\\config.json: denied'),
      translations.en
    );
    expect(raw).not.toContain('Alice');
    expect(raw).toContain('<local-path>');

    const escaped = formatUserError(
      new Error('Failed to read "C:\\\\' + 'Users\\\\Alice\\\\AppData\\\\config.json": denied'),
      translations.en
    );
    expect(escaped).not.toContain('Alice');
  });

  it('does not misclassify errors that merely contain 401 or timeout as substrings', () => {
    const portErr = formatUserError(
      new Error('Address already in use: 127.0.0.1:18401'),
      translations.en
    );
    expect(portErr).not.toBe(translations.en.errors.authExpired);
    expect(portErr).toContain('18401');

    const validation = formatUserError(
      new Error('idle_timeout_minutes must be between 1 and 240'),
      translations.en
    );
    expect(validation).not.toBe(translations.en.errors.timeout);
    expect(validation).toContain('idle_timeout_minutes');

    // Genuine cases keep mapping.
    expect(formatUserError(new Error('HTTP 401: Unauthorized'), translations.en)).toBe(
      translations.en.errors.authExpired
    );
    expect(formatUserError(new Error('request timeout after 30s'), translations.en)).toBe(
      translations.en.errors.timeout
    );
    expect(formatUserError(new Error('operation timed out'), translations.en)).toBe(
      translations.en.errors.timeout
    );
    for (const msg of ['TimeoutError: signal timed', 'reqwest ReadTimeout', 'ConnectTimeout to 127.0.0.1']) {
      expect(formatUserError(new Error(msg), translations.en), msg).toBe(translations.en.errors.timeout);
    }
  });
  it('maps backend-originated English errors to localized copy and hides raw HTTP bodies', () => {
    const en = translations.en;
    const tr = translations.tr;
    expect(formatUserError('Unassign failed: runtime busy', tr)).toBe(tr.errors.stopFailed);
    expect(formatUserError(new Error('The machine is no longer assigned (already stopped).'), en)).toBe(
      en.errors.alreadyStopped
    );
    expect(formatUserError(new Error('Account `acc-1` not found.'), en)).toBe(en.errors.accountNotFound);
    expect(formatUserError(new Error('Ports must be between 1 and 65535.'), tr)).toBe(tr.errors.invalidPort);
    expect(formatUserError(new Error('flux worker returned error: Traceback at /' + 'home/u/x.py'), en)).toBe(
      en.errors.workerError
    );
    expect(formatUserError(new Error('HTTP 502: <html>Bad gateway</html>'), en)).toBe(
      en.errors.httpServer.replace('{status}', '502')
    );
    expect(formatUserError(new Error('HTTP 429: slow down'), tr)).toBe(tr.errors.rateLimited);
    expect(formatUserError(new Error('HTTP 400: {"error":{"message":"size must be 1024x1024"}}'), en)).toBe(
      'size must be 1024x1024'
    );
    expect(formatUserError(new Error('Error: Something odd happened'), en)).toBe('Something odd happened');
  });
  it('maps stop-failure and updater errors, even when their details mention auth or timeouts', () => {
    const en = translations.en;
    const tr = translations.tr;
    expect(
      formatUserError('Failed to stop Colab VM `qwen`: HTTP 401 timed out. It may still be running; retry Stop.', en)
    ).toBe(en.errors.stopMayRun);
    expect(formatUserError('Kill All VMs could not stop every VM: qwen: boom', tr)).toBe(tr.errors.killAllPartial);
    expect(
      formatUserError('Could not stop existing session `s` (hardware A100) before reprovisioning: x. Refusing to create a duplicate VM', en)
    ).toBe(en.errors.duplicateGuard);
    expect(formatUserError('GitHub Releases API returned HTTP 403: rate limit /' + 'home/u/x', en)).toBe(
      en.errors.updateCheckFailed
    );
    expect(formatUserError('Failed to reach GitHub Releases API: connection refused', tr)).toBe(
      tr.errors.updateCheckFailed
    );
    expect(formatUserError('Download interrupted: reset by peer', en)).toBe(en.errors.updateDownloadFailed);
    expect(formatUserError('Downloaded update file is empty', en)).toBe(en.errors.updateFileInvalid);
    expect(formatUserError('No downloadable release asset matched this platform. Open https://x to update manually.', en)).toBe(
      en.errors.updateNoAsset
    );
    expect(
      formatUserError(
        'Release publishes no SHA-256 checksum for a.AppImage (a.AppImage.sha256, SHA256SUMS or GitHub digest); refusing to install an unverified update. Download it manually from GitHub Releases.',
        en
      )
    ).toBe(en.errors.updateUnverified);
    expect(
      formatUserError('Release is missing the signature a.sha256.sig; refusing to install an unsigned update', en)
    ).toBe(en.errors.updateUnverified);
    expect(formatUserError('Update signature verification FAILED; refusing to install', en)).toBe(
      en.errors.updateVerificationFailed
    );
    expect(
      formatUserError('Downloaded update failed SHA-256 verification (got a, expected b); refusing to install', en)
    ).toBe(en.errors.updateVerificationFailed);
  });

  it('names each studio the same way in the nav, on its service card and in the tour menu', () => {
    for (const lang of ['tr', 'en'] as const) {
      const t = translations[lang];
      expect(t.services.qwen_vl.title, lang).toBe(t.nav.chat);
      expect(t.services.flux.title, lang).toBe(t.nav.flux);
      expect(t.services.tts_tr.title, lang).toBe(t.nav.tts);
      expect(t.tour.sections.chat, lang).toBe(t.nav.chat);
      expect(t.tour.sections.flux, lang).toBe(t.nav.flux);
      expect(t.tour.sections.tts, lang).toBe(t.nav.tts);
      expect(t.tour.sections.logs, lang).toBe(t.nav.logs);
    }
  });

  it('calls the Logs page by its nav name in Turkish hints, and keeps button labels free of a literal plus', () => {
    const tr = translations.tr;
    expect(tr.services.errorHint).toContain(tr.nav.logs);
    expect(tr.services.errorHint).not.toMatch(/Loglar/);
    expect(tr.services.errorHintRunning).not.toMatch(/Loglar/);
    for (const t of [translations.tr, translations.en]) {
      expect(t.accounts.addAccount).not.toMatch(/^\+/);
      expect(t.topbar.addAccount).not.toMatch(/^\+/);
    }
  });

  it('has one CU rate unit per language, matching the Machines page suffix', () => {
    expect(translations.tr.common.cuPerHour).toBe('CU/sa');
    expect(translations.en.common.cuPerHour).toBe('CU/h');
    for (const t of [translations.tr, translations.en]) {
      expect(t.common.cuPerHour.endsWith(t.machines.perHour)).toBe(true);
    }
  });
});
