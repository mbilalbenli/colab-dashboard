import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { LogEntry } from '../types/api';
import { translations } from '../i18n/translations';

const { formatSpy } = vi.hoisted(() => ({ formatSpy: vi.fn() }));

vi.mock('../lib/datetime', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/datetime')>();
  return {
    ...actual,
    formatClockTime: (...args: Parameters<typeof actual.formatClockTime>) => {
      formatSpy();
      return actual.formatClockTime(...args);
    },
  };
});

import { ConsolePanel } from './ConsolePanel';

const t = translations.en;

function makeLogs(n: number, start = 0): LogEntry[] {
  return Array.from({ length: n }, (_, i) => ({
    id: start + i,
    timestamp: new Date(Date.UTC(2026, 10, 28, 12, 0, (start + i) % 60)).toISOString(),
    service: i % 2 === 0 ? 'flux' : null,
    level: 'info',
    message: `line ${start + i}`,
  }));
}

describe('ConsolePanel', () => {
  it('renders each entry with timestamp, source and message', () => {
    render(
      <ConsolePanel logs={makeLogs(2)} filter="all" onFilterChange={() => {}} onClear={() => {}} t={t} />
    );
    expect(screen.getByText('line 0')).toBeInTheDocument();
    expect(screen.getByText('[flux]')).toBeInTheDocument();
    expect(screen.getByText('[system]')).toBeInTheDocument();
  });

  it('only renders the new row when a log is appended to a long list', () => {
    const logs = makeLogs(200);
    const props = { filter: 'all' as const, onFilterChange: () => {}, t };
    // A fresh onClear each render mirrors App, which passes an inline arrow.
    const { rerender } = render(<ConsolePanel {...props} logs={logs} onClear={() => {}} />);
    expect(formatSpy).toHaveBeenCalledTimes(200);

    const appended = [...logs, ...makeLogs(1, 200)];
    formatSpy.mockClear();
    rerender(<ConsolePanel {...props} logs={appended} onClear={() => {}} />);
    expect(screen.getByText('line 200')).toBeInTheDocument();
    expect(formatSpy).toHaveBeenCalledTimes(1);

    // An unrelated parent re-render (e.g. a state poll) must not re-render any rows.
    formatSpy.mockClear();
    rerender(<ConsolePanel {...props} logs={appended} onClear={() => {}} />);
    expect(formatSpy).toHaveBeenCalledTimes(0);
  });

  it('names the service filters like the service cards, in the current language', () => {
    for (const tt of [translations.tr, translations.en]) {
      const { unmount } = render(
        <ConsolePanel logs={[]} filter="all" onFilterChange={() => {}} onClear={() => {}} t={tt} />
      );
      for (const sid of ['qwen_vl', 'flux', 'tts_tr', 'blender'] as const) {
        expect(screen.getByRole('button', { name: tt.services[sid].title })).toBeInTheDocument();
      }
      expect(screen.queryByRole('button', { name: 'Qwen 2.5' })).not.toBeInTheDocument();
      unmount();
    }
  });
});
