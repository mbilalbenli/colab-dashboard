import type { LanguageCode } from '../types/api';

const STORAGE_KEY = 'colab-dashboard.language';

function isLanguage(v: unknown): v is LanguageCode {
  return v === 'tr' || v === 'en';
}

/**
 * Language to show before the settings have loaded (boot screen): the last language the user's
 * settings resolved to, else the browser/OS language, else Turkish (the app default).
 */
export function initialLanguage(): LanguageCode {
  try {
    const cached = window.localStorage.getItem(STORAGE_KEY);
    if (isLanguage(cached)) return cached;
  } catch {
    // storage unavailable (privacy mode, sandbox): fall through
  }
  const nav = typeof navigator !== 'undefined' ? navigator.language?.toLowerCase() : '';
  if (nav) return nav.startsWith('tr') ? 'tr' : 'en';
  return 'tr';
}

export function cacheLanguage(lang: LanguageCode): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, lang);
  } catch {
    // best effort only
  }
}
