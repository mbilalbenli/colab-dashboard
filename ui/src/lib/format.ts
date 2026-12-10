/**
 * Locale-aware number formatting for user-visible amounts (CU balances, GB, percentages).
 * Turkish shows '12,50', English '12.50'. Never use this for CSS values or SVG coordinates,
 * which must keep a '.' decimal separator.
 */

// One Intl.NumberFormat per (locale, digits) pair: construction is far more expensive than
// `format`, and these run on every render of resource strips.
const numberFormatCache = new Map<string, Intl.NumberFormat>();

function numberFormatter(locale: string, digits: number): Intl.NumberFormat {
  const key = `${digits}|${locale}`;
  let fmt = numberFormatCache.get(key);
  if (!fmt) {
    fmt = new Intl.NumberFormat(locale, {
      minimumFractionDigits: digits,
      maximumFractionDigits: digits,
      useGrouping: false,
    });
    numberFormatCache.set(key, fmt);
  }
  return fmt;
}

/** Fixed-decimals replacement for `Number#toFixed`, using the app language's separators. */
export function formatNumber(value: number, locale: string, digits = 1): string {
  return numberFormatter(locale, digits).format(value);
}
