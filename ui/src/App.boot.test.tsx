import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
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

describe('boot screen guidance', () => {
  const t = translations.en;
  beforeEach(() => {
    window.__TAURI_INTERNALS__ = {};
    window.localStorage.setItem('colab-dashboard.language', 'en');
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    invokeMock.mockReset();
    delete window.__TAURI_INTERNALS__;
    window.localStorage.clear();
  });

  it('says what it is doing while settings load, and adds a hint when it takes long', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: false });
    invokeMock.mockImplementation(() => new Promise(() => {}));
    render(<App />);
    expect(screen.getByText(t.common.loading)).toBeInTheDocument();
    expect(screen.getByText(t.boot.hint)).toBeInTheDocument();
    expect(screen.queryByText(t.boot.slow)).toBeNull();
    await act(async () => {
      vi.advanceTimersByTime(9000);
    });
    expect(screen.getByText(t.boot.slow)).toBeInTheDocument();
  });

  it('explains a failed first load with a sanitized reason, the next step and a Retry button', async () => {
    let calls = 0;
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'get_dashboard_state') {
        calls += 1;
        throw new Error('IPC failed: connection refused at /' + 'home/alice/.local/share/colab-dashboard');
      }
      return null;
    });
    render(<App />);
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(t.boot.failedTitle);
    expect(alert).toHaveTextContent(t.errors.connectionRefused);
    expect(alert).toHaveTextContent(t.boot.failedHint);
    expect(alert.textContent).not.toMatch(/\/home\/alice/);
    const before = calls;
    fireEvent.click(screen.getByRole('button', { name: t.boot.retry }));
    await waitFor(() => expect(calls).toBeGreaterThan(before));
  });
});
