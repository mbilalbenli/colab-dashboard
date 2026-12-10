import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { translations } from './i18n/translations';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import { App } from './App';

describe('boot screen language', () => {
  beforeEach(() => {
    window.__TAURI_INTERNALS__ = {};
    // Settings never load: the boot screen stays up.
    invokeMock.mockImplementation(() => new Promise(() => {}));
    window.localStorage.clear();
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    delete window.__TAURI_INTERNALS__;
    window.localStorage.clear();
  });

  it('uses the last-known language cached from a previous run', () => {
    window.localStorage.setItem('colab-dashboard.language', 'en');
    render(<App />);
    expect(screen.getByText(translations.en.common.loading)).toBeInTheDocument();
  });

  it('falls back to the browser language when nothing is cached', () => {
    vi.spyOn(navigator, 'language', 'get').mockReturnValue('en-GB');
    render(<App />);
    expect(screen.getByText(translations.en.common.loading)).toBeInTheDocument();
    cleanup();
    vi.spyOn(navigator, 'language', 'get').mockReturnValue('tr-TR');
    render(<App />);
    expect(screen.getByText(translations.tr.common.loading)).toBeInTheDocument();
  });
});
