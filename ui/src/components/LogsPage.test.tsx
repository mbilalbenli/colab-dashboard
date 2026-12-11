import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import type { LogEntry } from '../types/api';
import { translations } from '../i18n/translations';
import { LogsPage } from './LogsPage';
import * as api from '../api/tauri';

function makeLogs(count: number): LogEntry[] {
  const base = Date.parse('2026-12-09T12:00:00Z');
  return Array.from({ length: count }, (_, idx) => ({
    id: idx + 1,
    timestamp: new Date(base + idx * 1000).toISOString(),
    service: idx % 2 === 0 ? 'qwen_vl' : null,
    level: 'info',
    message: `Log entry #${idx + 1}`,
  }));
}

describe('LogsPage windowing & older log loading', () => {
  it('renders latest 150 rows first and loads older entries on demand', async () => {
    const user = userEvent.setup();
    const logs = makeLogs(420);

    const { container } = render(
      <LogsPage logs={logs} t={translations.en} onClearLogs={vi.fn(async () => {})} />
    );

    expect(container.querySelectorAll('.log-line').length).toBe(150);
    expect(screen.getByText('Log entry #420')).toBeTruthy();
    expect(screen.queryByText('Log entry #1')).toBeNull();

    const loadOlder = screen.getByTestId('logs-load-older');
    await user.click(loadOlder);
    expect(container.querySelectorAll('.log-line').length).toBe(300);

    await user.click(screen.getByTestId('logs-load-older'));
    expect(container.querySelectorAll('.log-line').length).toBe(420);
    expect(screen.queryByTestId('logs-load-older')).toBeNull();
    expect(screen.getByText('Log entry #1')).toBeTruthy();
  });
});

describe('LogsPage empty states guide the next step', () => {
  const t = translations.en;

  it('explains what will appear when nothing has been logged yet', () => {
    render(<LogsPage logs={[]} t={t} onClearLogs={vi.fn(async () => {})} />);
    const empty = screen.getByTestId('logs-empty');
    expect(empty).toHaveTextContent(t.logsPage.emptyNoLogsTitle);
    expect(empty).toHaveTextContent(t.logsPage.emptyNoLogs);
  });

  it('offers to clear filters when filters hide every entry, and clearing restores them', async () => {
    const user = userEvent.setup();
    const { container } = render(
      <LogsPage logs={makeLogs(3)} t={t} onClearLogs={vi.fn(async () => {})} />
    );
    await user.type(screen.getByPlaceholderText(t.logsPage.searchPlaceholder), 'no-such-text');
    const empty = screen.getByTestId('logs-empty-filtered');
    expect(empty).toHaveTextContent(t.logsPage.empty);
    await user.click(screen.getByRole('button', { name: t.logsPage.resetFilters }));
    expect(container.querySelectorAll('.log-line').length).toBe(3);
  });
});

describe('LogsPage diagnostics export errors', () => {
  it('shows a failed export as a sanitized error, not as success', async () => {
    const user = userEvent.setup();
    const spy = vi
      .spyOn(api, 'saveDiagnosticsFile')
      .mockRejectedValue(new Error('write failed: /' + 'home/alice/Downloads/diag.txt hf_abcdefghijk'));
    render(<LogsPage logs={makeLogs(3)} t={translations.en} onClearLogs={vi.fn(async () => {})} />);
    await user.click(screen.getByRole('button', { name: translations.en.logsPage.saveFile }));
    const feedback = await screen.findByTestId('logs-export-feedback');
    expect(feedback).toHaveAttribute('data-tone', 'error');
    expect(feedback).toHaveTextContent('write failed');
    expect(feedback.textContent).not.toMatch(/\/home\/alice|hf_abcdefghijk|^Error:/);
    spy.mockRestore();
  });
});

describe('LogsPage service filter', () => {
  it('lists services by their card titles instead of model names', async () => {
    const user = userEvent.setup();
    const t = translations.tr;
    render(<LogsPage logs={[]} t={t} onClearLogs={vi.fn(async () => {})} />);
    await user.click(screen.getByRole('button', { name: t.logsPage.serviceFilter }));
    for (const sid of ['qwen_vl', 'flux', 'tts_tr', 'blender'] as const) {
      expect(screen.getByRole('option', { name: t.services[sid].title })).toBeInTheDocument();
    }
    expect(screen.queryByText('Qwen 2.5')).not.toBeInTheDocument();
  });
});
