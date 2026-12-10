import { describe, expect, it, vi } from 'vitest';
import { formatNumber } from '../format';

describe('formatNumber', () => {
  it('uses the language decimal separator', () => {
    expect(`${formatNumber(12.5, 'tr-TR', 2)} CU`).toBe('12,50 CU');
    expect(`${formatNumber(12.5, 'en-US', 2)} CU`).toBe('12.50 CU');
    expect(formatNumber(98.44, 'tr-TR', 1)).toBe('98,4');
    expect(formatNumber(0, 'en-US', 1)).toBe('0.0');
  });

  it('does not group thousands (compact resource strips)', () => {
    expect(formatNumber(1234.5, 'en-US', 1)).toBe('1234.5');
    expect(formatNumber(1234.5, 'tr-TR', 1)).toBe('1234,5');
  });

  it('reuses one cached formatter per (locale, digits)', () => {
    const spy = vi.spyOn(Intl, 'NumberFormat');
    for (let i = 0; i < 20; i++) formatNumber(i, 'de-CH', 3);
    expect(spy).toHaveBeenCalledTimes(1);
    spy.mockRestore();
  });
});
