import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { MachinesPage } from './MachinesPage';
import { translations } from '../i18n/translations';
import * as api from '../api/tauri';
import { resetMockMachines } from '../api/tauri';
import type { UsageHistoryReport } from '../types/api';

// Runs against the mock backend in api/tauri.ts (no Tauri runtime in jsdom).
describe('MachinesPage', () => {
  beforeEach(() => {
    resetMockMachines();
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  });

  it('lists dashboard, CLI and external machines and samples live load on all machines with endpoints', async () => {
    const t = translations.tr;
    render(<MachinesPage t={t} language="tr" />);

    const external = await screen.findByTestId('machine-gpu-t4-s-mock-browser');
    expect(within(external).getByText(t.machines.origin.external)).toBeInTheDocument();
    expect(within(external).getByText(t.machines.unnamed)).toBeInTheDocument();
    const cli = screen.getByTestId('machine-gpu-l4-s-mock-cli');
    expect(within(cli).getByText('ball2')).toBeInTheDocument();
    const own = screen.getByTestId('machine-gpu-a100-s-mock-dashboard');
    expect(within(own).getByText(t.services.qwen_vl.title)).toBeInTheDocument();

    // Live load meters appear after the first zero-kernel HTTP probe on all machines with endpoints.
    for (const card of [own, cli, external]) {
      await waitFor(() => expect(within(card).getAllByRole('meter').length).toBe(5), { timeout: 3000 });
      expect(card).toHaveAttribute('aria-busy', 'false');
    }
  });

  it('renders credit tiles and both charts, and switches range', async () => {
    const t = translations.en;
    const user = userEvent.setup();
    render(<MachinesPage t={t} language="en" />);

    expect(await screen.findByRole('img', { name: t.machines.balanceChart })).toBeInTheDocument();
    expect(screen.getByRole('img', { name: t.machines.spendChart })).toBeInTheDocument();
    expect(screen.getByText(t.machines.spentInRange)).toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: t.machines.range['7d'] }));
    expect(screen.getByRole('tab', { name: t.machines.range['7d'] })).toHaveAttribute('aria-selected', 'true');

    await user.click(screen.getByRole('button', { name: t.machines.showTable }));
    expect(await screen.findByRole('table')).toBeInTheDocument();
  });

  it('asks for confirmation (with an external warning) before stopping a machine', async () => {
    const t = translations.en;
    const user = userEvent.setup();
    const onToast = vi.fn();
    render(<MachinesPage t={t} language="en" onToast={onToast} />);

    const external = await screen.findByTestId('machine-gpu-t4-s-mock-browser');
    await user.click(within(external).getByRole('button', { name: t.machines.stop }));

    const dialog = screen.getByRole('dialog', { name: t.machines.confirmTitle });
    expect(within(dialog).getByText(t.machines.confirmExternal)).toBeInTheDocument();

    await user.click(within(dialog).getByRole('button', { name: t.machines.confirmYes }));
    await waitFor(() =>
      expect(screen.queryByTestId('machine-gpu-t4-s-mock-browser')).not.toBeInTheDocument()
    );
    expect(onToast).toHaveBeenCalled();
  });

  it('shows skeletons while loading, then a measuring state before the first load sample', async () => {
    const t = translations.tr;
    render(<MachinesPage t={t} language="tr" />);

    // Before the list arrives: skeleton cards + credit skeleton, no empty-state text.
    expect(screen.getByRole('status', { name: t.machines.updating })).toBeInTheDocument();
    expect(screen.queryByText(t.machines.empty)).not.toBeInTheDocument();
    expect(screen.queryByText(t.machines.noHistory)).not.toBeInTheDocument();

    // List arrived, probe still running: per-card measuring caption.
    const card = await screen.findByTestId('machine-gpu-a100-s-mock-dashboard');
    expect(within(card).getByText(new RegExp(t.machines.loadPending))).toBeInTheDocument();
    expect(card).toHaveAttribute('aria-busy', 'true');

    // Probe finished: real meters replace the placeholders.
    await waitFor(() => expect(within(card).getAllByRole('meter').length).toBe(5), { timeout: 3000 });
    expect(within(card).queryByText(new RegExp(t.machines.loadPending))).not.toBeInTheDocument();
  });

  it('explains that live load is off instead of showing a spinner', async () => {
    const t = translations.en;
    const user = userEvent.setup();
    render(<MachinesPage t={t} language="en" />);
    await screen.findByTestId('machine-gpu-a100-s-mock-dashboard');
    await user.click(screen.getByRole('checkbox'));
    // Cards without a reading show the explanatory note.
    await waitFor(() => expect(screen.getAllByText(t.machines.loadOff).length).toBeGreaterThan(0));
  });

  it('does not probe while the window is unfocused', async () => {
    vi.mocked(document.hasFocus).mockReturnValue(false);
    const probe = vi.spyOn(api, 'probeMachineLoad');
    render(<MachinesPage t={translations.en} language="en" />);
    await screen.findByTestId('machine-gpu-a100-s-mock-dashboard');
    expect(probe).not.toHaveBeenCalled();
  });

  it('ignores stale out-of-order usage history responses when switching range rapidly', async () => {
    const user = userEvent.setup();
    let resolve24h!: (r: UsageHistoryReport) => void;
    let resolve7d!: (r: UsageHistoryReport) => void;
    const baseReport = (range: '24h' | '7d', totalSpent: number): UsageHistoryReport => ({
      account_key: 'default',
      range,
      from: '2026-12-08T00:00:00Z',
      to: '2026-12-09T00:00:00Z',
      samples: [
        {
          ts: '2026-12-09T00:00:00Z',
          balance_cu: 80.0,
          rate_per_hour: 1.0,
          active_assignments: 1,
        },
      ],
      buckets: [
        {
          start: '2026-12-09T00:00:00Z',
          end: '2026-12-09T01:00:00Z',
          spent_cu: totalSpent,
          topup_cu: 0,
          peak_rate_per_hour: 1.0,
          max_assignments: 1,
        },
      ],
      total_spent_cu: totalSpent,
      total_topup_cu: 0,
      current_balance_cu: 80.0,
      current_rate_per_hour: 1.0,
      peak_rate_per_hour: 1.0,
      avg_spent_per_hour: 1.0,
      hours_until_empty: 80.0,
      tracking_since: '2026-12-08T00:00:00Z',
    });

    vi.spyOn(api, 'getUsageHistory').mockImplementation((range) => {
      if (range === '24h') {
        return new Promise((r) => {
          resolve24h = r;
        });
      }
      return new Promise((r) => {
        resolve7d = r;
      });
    });

    render(<MachinesPage t={translations.en} language="en" />);
    await user.click(screen.getByRole('tab', { name: translations.en.machines.range['7d'] }));

    // Newer 7d resolves first with 42.5 CU spent; late 24h resolves after with 9.9 CU spent
    resolve7d(baseReport('7d', 42.5));
    await waitFor(() => expect(screen.getByText(/42\.50 CU/)).toBeInTheDocument());

    resolve24h(baseReport('24h', 9.9));
    await waitFor(() => expect(screen.getByText(/42\.50 CU/)).toBeInTheDocument());
    expect(screen.queryByText(/9\.90 CU/)).not.toBeInTheDocument();
  });
});
