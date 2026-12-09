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
      new Error('Failed at /home/bilal/.config/colab-dashboard/auth Bearer sk-colab-secret123456'),
      translations.en
    );
    expect(leaked).not.toContain('/home/bilal');
    expect(leaked).not.toContain('sk-colab-secret123456');
  });
});
