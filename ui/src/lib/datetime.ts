/**
 * Time-of-day formatting tied to the app language (TR/EN) rather than the OS locale, so a
 * Turkish UI on an English system shows 24h times and vice versa.
 */

// `Date#toLocaleTimeString(locale, opts)` builds a fresh Intl.DateTimeFormat on every call
// (~45 µs each), which dominated re-rendering long log lists. One formatter per
// (locale, seconds) pair produces identical output at a fraction of the cost.
const formatterCache = new Map<string, Intl.DateTimeFormat>();

function clockFormatter(locale: string, seconds: boolean): Intl.DateTimeFormat {
  const key = `${seconds ? 's' : 'm'}|${locale}`;
  let fmt = formatterCache.get(key);
  if (!fmt) {
    fmt = new Intl.DateTimeFormat(locale, {
      hour: '2-digit',
      minute: '2-digit',
      ...(seconds ? { second: '2-digit' } : {}),
    });
    formatterCache.set(key, fmt);
  }
  return fmt;
}

export function formatClockTime(
  iso: string | null | undefined,
  locale: string,
  opts: { seconds?: boolean } = {}
): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return clockFormatter(locale, opts.seconds !== false).format(d);
}
