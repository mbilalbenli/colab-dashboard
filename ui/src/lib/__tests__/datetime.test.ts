import { afterEach, describe, expect, it, vi } from 'vitest';
import { formatClockTime } from '../datetime';

const SAMPLES = [
  '2026-11-28T00:00:00Z',
  '2026-11-28T09:05:07Z',
  '2026-11-28T12:30:59.123Z',
  '2026-11-28T23:59:59Z',
  '2026-06-01T13:45:00+03:00',
];

describe('formatClockTime', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('matches Date#toLocaleTimeString for tr/en with and without seconds', () => {
    for (const locale of ['tr', 'en', 'tr-TR', 'en-US']) {
      for (const iso of SAMPLES) {
        const d = new Date(iso);
        expect(formatClockTime(iso, locale)).toBe(
          d.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit', second: '2-digit' })
        );
        expect(formatClockTime(iso, locale, { seconds: true })).toBe(
          d.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit', second: '2-digit' })
        );
        expect(formatClockTime(iso, locale, { seconds: false })).toBe(
          d.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' })
        );
      }
    }
  });

  it('passes through empty and unparseable input unchanged', () => {
    expect(formatClockTime(null, 'en')).toBeNull();
    expect(formatClockTime(undefined, 'en')).toBeNull();
    expect(formatClockTime('', 'en')).toBeNull();
    expect(formatClockTime('not-a-date', 'en')).toBe('not-a-date');
  });

  it('reuses one formatter per locale/precision instead of building one per call', () => {
    const spy = vi.spyOn(Intl, 'DateTimeFormat');
    const perCall = vi.spyOn(Date.prototype, 'toLocaleTimeString');
    // A locale no other test touches, so the cache starts cold for it.
    for (let i = 0; i < 50; i++) {
      formatClockTime(`2026-11-28T10:00:${String(i % 60).padStart(2, '0')}Z`, 'de-CH');
    }
    expect(perCall).not.toHaveBeenCalled();
    expect(spy).toHaveBeenCalledTimes(1);
  });
});

describe('formatClockTime time zone changes', () => {
  const originalTz = process.env.TZ;
  afterEach(() => {
    if (originalTz === undefined) delete process.env.TZ;
    else process.env.TZ = originalTz;
  });

  it('rebuilds the cached formatter when the system time zone changes', () => {
    const iso = '2026-11-28T12:00:00Z';
    process.env.TZ = 'UTC';
    expect(formatClockTime(iso, 'en-GB', { seconds: false })).toBe('12:00');
    process.env.TZ = 'Asia/Tokyo';
    expect(formatClockTime(iso, 'en-GB', { seconds: false })).toBe('21:00');
    process.env.TZ = 'America/New_York';
    expect(formatClockTime(iso, 'en-GB', { seconds: false })).toBe('07:00');
  });
});
