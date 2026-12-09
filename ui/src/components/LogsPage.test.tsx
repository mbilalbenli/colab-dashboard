import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import type { LogEntry } from '../types/api';
import { translations } from '../i18n/translations';
import { LogsPage } from './LogsPage';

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
