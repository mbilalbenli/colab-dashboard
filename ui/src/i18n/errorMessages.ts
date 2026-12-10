import type { Translations } from './translations';

function stripSensitiveDetails(raw: string): string {
  return raw
    .replace(/Bearer\s+[A-Za-z0-9._~+/-]+/gi, 'Bearer [redacted]')
    .replace(/\b(?:sk-colab-|hf_|ya29\.)[A-Za-z0-9_-]{6,}/g, '[redacted]')
    // Linux/macOS home dirs and Windows profiles (raw `C:\Users\x` or JSON-escaped `C:\\Users\\x`).
    .replace(/(?:\/(?:home|Users)\/[^\s:'"]+|\b[A-Z]:\\{1,2}Users\\{1,2}[^\s:'"]+)/gi, '<local-path>')
    .replace(/\s+/g, ' ')
    .replace(/^(?:[A-Za-z]*Error|error):\s*/, '')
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
  // Stop/provision failures first: their details can mention auth or timeouts, but the
  // important news is that a VM may still be running.
  if (lower.startsWith('failed to stop colab vm')) return t.errors.stopMayRun;
  if (lower.startsWith('kill all vms could not stop')) return t.errors.killAllPartial;
  if (lower.startsWith('could not stop existing session')) return t.errors.duplicateGuard;
  // Updater integrity errors. These must precede the generic GitHub Releases check because the
  // "no checksum" message points users at the GitHub Releases page.
  if (
    lower.includes('publishes no sha-256 checksum') ||
    lower.includes('has no signed checksum file') ||
    lower.includes('is missing the signature') ||
    lower.includes('checksum file has no sha-256 entry') ||
    lower.includes('malformed sha-256 entry') ||
    lower.includes('malformed update signature')
  ) {
    return t.errors.updateUnverified;
  }
  if (
    lower.includes('failed sha-256 verification') ||
    lower.includes('checksum mismatch between') ||
    lower.includes('signature verification failed') ||
    lower.includes('refusing to download update from untrusted location') ||
    lower.includes('does not carry the release version')
  ) {
    return t.errors.updateVerificationFailed;
  }
  if (
    lower.includes('github releases') ||
    lower.includes('github release json')
  ) {
    return t.errors.updateCheckFailed;
  }
  if (
    lower.startsWith('failed to download update') ||
    lower.startsWith('download interrupted') ||
    lower.startsWith('failed to build download client')
  ) {
    return t.errors.updateDownloadFailed;
  }
  if (lower.includes('downloaded update file is empty') || lower.includes('downloaded file size mismatch')) {
    return t.errors.updateFileInvalid;
  }
  if (lower.startsWith('no downloadable release asset')) return t.errors.updateNoAsset;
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
  if (/account\s+`?[^`\s]*`?\s+not found/.test(lower)) {
    return t.errors.accountNotFound;
  }
  if (lower.includes('no longer assigned')) {
    return t.errors.alreadyStopped;
  }
  if (
    lower.includes('unassign failed') ||
    lower.includes('unexpected unassign output') ||
    lower.includes('refusing to unassign')
  ) {
    return t.errors.stopFailed;
  }
  if (lower.includes('ports must be between')) {
    return t.errors.invalidPort;
  }
  if (/\bworker returned error\b/.test(lower)) {
    return t.errors.workerError;
  }
  if (lower.includes('upstream streaming error')) {
    return t.errors.streamError;
  }
  if (lower.includes('econnrefused') || lower.includes('connection refused') || lower.includes('failed to fetch')) {
    return t.errors.connectionRefused;
  }
  if (lower.includes('timed out') || /(?<!_)timeout(?!_)/.test(lower)) {
    return t.errors.timeout;
  }

  const http = /^HTTP (\d{3})\b:?\s*([\s\S]*)$/i.exec(trimmed);
  if (http) {
    const status = Number(http[1]);
    if (status === 429) return t.errors.rateLimited;
    if (status >= 500) return t.errors.httpServer.replace('{status}', String(status));
    const detail = extractJsonErrorMessage(http[2]);
    if (detail) return truncate(stripSensitiveDetails(detail));
  }

  const sanitized = stripSensitiveDetails(trimmed);
  if (!sanitized || lower.includes('stack backtrace') || lower.includes('traceback (most recent call last)')) {
    return t.errors.generic;
  }
  return truncate(sanitized);
}

/**
 * Backend *status* text (service `error_message`, `drive_error`, machine load-probe errors) is
 * already a human description, often with an appended "still running and consuming CU" warning.
 * Unlike {@link formatUserError} it is not collapsed into a generic category or cut at 180 chars,
 * which would drop that warning; it is only stripped of local paths and credentials.
 */
export function formatStatusMessage(raw: unknown, t: Translations): string {
  const text = raw instanceof Error ? raw.message : String(raw ?? '');
  const lower = text.toLowerCase();
  if (!text.trim() || lower.includes('stack backtrace') || lower.includes('traceback (most recent call last)')) {
    return t.errors.generic;
  }
  const sanitized = stripSensitiveDetails(text);
  if (!sanitized) return t.errors.generic;
  return sanitized.length > 600 ? `${sanitized.slice(0, 597)}...` : sanitized;
}

/** True when a backend status message warns that a Colab VM may still be running (and billing). */
export function mentionsRunningVm(raw: string | null | undefined): boolean {
  return /still running|burning cu|consuming (?:cu|compute)|retry stop|stop to terminate/i.test(raw ?? '');
}

function truncate(text: string): string {
  return text.length > 180 ? `${text.slice(0, 177)}...` : text;
}

/** Pulls a human-readable message out of `{"error":{"message":..}}`, `{"error":".."}` or `{"detail":".."}` bodies. */
function extractJsonErrorMessage(body: string): string | null {
  try {
    const parsed: unknown = JSON.parse(body);
    if (!parsed || typeof parsed !== 'object') return null;
    const obj = parsed as Record<string, unknown>;
    const err = obj.error;
    if (typeof err === 'string' && err.trim()) return err.trim();
    if (err && typeof err === 'object') {
      const msg = (err as Record<string, unknown>).message;
      if (typeof msg === 'string' && msg.trim()) return msg.trim();
    }
    if (typeof obj.detail === 'string' && obj.detail.trim()) return obj.detail.trim();
  } catch {
    // Not JSON; fall back to the sanitized raw text.
  }
  return null;
}
