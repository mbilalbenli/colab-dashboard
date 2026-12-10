/**
 * Time-of-day formatting tied to the app language (TR/EN) rather than the OS locale, so a
 * Turkish UI on an English system shows 24h times and vice versa.
 */
export function formatClockTime(
  iso: string | null | undefined,
  locale: string,
  opts: { seconds?: boolean } = {}
): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString(locale, {
    hour: '2-digit',
    minute: '2-digit',
    ...(opts.seconds === false ? {} : { second: '2-digit' }),
  });
}
