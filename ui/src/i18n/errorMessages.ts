import type { Translations } from './translations';

function stripSensitiveDetails(raw: string): string {
  return raw
    .replace(/Bearer\s+[A-Za-z0-9._~+/-]+/gi, 'Bearer [redacted]')
    .replace(/\b(?:sk-colab-|hf_|ya29\.)[A-Za-z0-9_-]{6,}/g, '[redacted]')
    // Linux/macOS home dirs and Windows profiles (raw `C:\Users\x` or JSON-escaped `C:\\Users\\x`).
    .replace(/(?:\/(?:home|Users)\/[^\s:'"]+|\b[A-Z]:\\{1,2}Users\\{1,2}[^\s:'"]+)/gi, '<local-path>')
    .replace(/\s+/g, ' ')
    .trim();
}

/**
 * Converts raw backend/network errors into concise, localized user-facing messages
 * while stripping local filesystem paths and credentials from fallback details.
 */
export function formatUserError(err: unknown, t: Translations): string {
  const raw = err instanceof Error ? err.message : String(err ?? '');
  const trimmed = raw.trim();
  if (!trimmed) return t.errors.generic;

  const lower = trimmed.toLowerCase();
  // Bounded so ports like `:18401` or fields like `idle_timeout_minutes` do not match.
  if (lower.includes('invalid_grant') || lower.includes('token expired') || /\b401\b/.test(lower)) {
    return t.errors.authExpired;
  }
  if (
    lower.includes('while services are active') ||
    lower.includes('stop active services first')
  ) {
    return t.errors.activeVmsBlock;
  }
  if (lower.includes('oauth') && lower.includes('cancel')) {
    return t.errors.oauthCancelled;
  }
  if (lower.includes('timed out waiting for oauth') || lower.includes('oauth') && lower.includes('timed out')) {
    return t.errors.oauthTimeout;
  }
  if (lower.includes('service_sleeping') || (lower.includes('sleeping') && lower.includes('auto_wake'))) {
    return t.errors.serviceSleeping;
  }
  if (lower.includes('econnrefused') || lower.includes('connection refused') || lower.includes('failed to fetch')) {
    return t.errors.connectionRefused;
  }
  if (lower.includes('timed out') || /(?<!_)timeout(?!_)/.test(lower)) {
    return t.errors.timeout;
  }

  const sanitized = stripSensitiveDetails(trimmed);
  if (!sanitized || lower.includes('stack backtrace') || lower.includes('traceback (most recent call last)')) {
    return t.errors.generic;
  }
  return sanitized.length > 180 ? `${sanitized.slice(0, 177)}...` : sanitized;
}
