import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { TrayDetailView } from './TrayDetailView';
import { resetMockMachines } from '../api/tauri';
import * as api from '../api/tauri';
import { translations } from '../i18n/translations';

describe('TrayDetailView', () => {
  beforeEach(() => resetMockMachines());

  it('displays active machine count and live resource usage meters', async () => {
    render(<TrayDetailView />);

    expect(await screen.findByTestId('tray-detail-view')).toBeInTheDocument();
    await waitFor(
      () => {
        expect(screen.getByTestId('tray-detail-count').textContent).toContain('3');
      },
      { timeout: 3000 }
    );

    // Probed resource usage metrics (VRAM / RAM / GPU) should appear
    await waitFor(
      () => {
        expect(screen.getAllByText(/GB/).length).toBeGreaterThan(0);
      },
      { timeout: 3000 }
    );
  });
});

describe('TrayDetailView copy', () => {
  beforeEach(() => resetMockMachines());

  it('takes its header and balance labels from the translation tables', async () => {
    render(<TrayDetailView />);
    const tr = translations.tr.tray;
    expect(await screen.findByText(tr.title)).toBeInTheDocument();
    expect(screen.getByText(tr.balance)).toBeInTheDocument();
    expect(screen.getByText(tr.burnRate)).toBeInTheDocument();
    expect(screen.getByText(tr.openApp)).toBeInTheDocument();
  });

  it('exposes the title as a heading and keeps <html lang> in sync with the tray language', async () => {
    document.documentElement.lang = 'en';
    render(<TrayDetailView />);
    expect(
      await screen.findByRole('heading', { level: 1, name: translations.tr.tray.title })
    ).toBeInTheDocument();
    await waitFor(() => expect(document.documentElement.lang).toBe('tr'));
  });
});

describe('TrayDetailView stop actions', () => {
  beforeEach(() => resetMockMachines());
  afterEach(() => vi.restoreAllMocks());

  it('keeps every in-flight stop locked and reports stop failures', async () => {
    const pending = new Map<string, { resolve: () => void; reject: (e: unknown) => void }>();
    vi.spyOn(api, 'probeMachineLoad').mockImplementation(() => new Promise(() => {}));
    const stopSpy = vi.spyOn(api, 'stopMachine').mockImplementation(
      (id) =>
        new Promise((resolve, reject) => {
          pending.set(id, {
            resolve: () => resolve(undefined as never),
            reject,
          });
        })
    );
    const user = userEvent.setup();
    render(<TrayDetailView />);
    // Tray language follows the (mock) dashboard config.
    const stopName = new RegExp(`^(${translations.tr.services.stop}|${translations.en.services.stop})$`);
    await waitFor(() => expect(screen.getAllByRole('button', { name: stopName }).length).toBe(3));
    const [first, second] = screen.getAllByRole('button', { name: stopName });

    await user.click(first);
    await user.click(second);
    // Starting a second stop must not unlock the first (no duplicate stop requests).
    expect(first).toBeDisabled();
    expect(second).toBeDisabled();
    await user.click(first);
    expect(stopSpy).toHaveBeenCalledTimes(2);

    const [firstId, secondId] = [...pending.keys()];
    await act(async () => {
      pending.get(firstId)!.reject(new Error('Unassign failed: runtime busy'));
    });
    expect(await screen.findByRole('alert')).toHaveTextContent(translations.tr.errors.stopFailed);
    expect(second).toBeDisabled();
    await act(async () => {
      pending.get(secondId)!.resolve();
    });
  });
});
