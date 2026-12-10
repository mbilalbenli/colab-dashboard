import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AppConfig, McpCallRecord } from '../types/api';
import { translations } from '../i18n/translations';

const { formatSpy } = vi.hoisted(() => ({ formatSpy: vi.fn() }));

// Every audit row formats its timestamp exactly once per render, so the spy counts row renders.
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

import { McpPage } from './McpPage';

const t = translations.en;

const config = {
  api_port: 8765,
  mcp_enabled: true,
  mcp_port: 8766,
  mcp_require_approval: false,
} as AppConfig;

function makeRecords(n: number): McpCallRecord[] {
  return Array.from({ length: n }, (_, i) => ({
    id: `mcp-${i}`,
    timestamp: new Date(Date.UTC(2026, 11, 10, 12, 0, i % 60)).toISOString(),
    client_name: 'claude',
    tool_name: 'colab_status',
    target_service: 'flux',
    model_id: null,
    gpu: null,
    status: 'completed',
    arguments_preview: `{"i":${i}}`,
    result_preview: '{"ok":true}',
    error: null,
    duration_ms: 10 + i,
    replay_recipe: { tool: 'colab_status', arguments: { i } },
  }));
}

function renderPage(records: McpCallRecord[]) {
  const props = {
    config,
    t,
    onSaveConfig: vi.fn().mockResolvedValue(undefined),
    onRecordsChange: vi.fn(),
  };
  const utils = render(<McpPage {...props} records={records} />);
  return {
    ...utils,
    rerenderWith: (next: McpCallRecord[]) => utils.rerender(<McpPage {...props} records={next} />),
  };
}

describe('McpPage audit rows', () => {
  afterEach(() => {
    formatSpy.mockClear();
    vi.restoreAllMocks();
  });

  it('re-renders only the changed row when one record is updated in a long list', async () => {
    const records = makeRecords(200);
    const { rerenderWith } = renderPage(records);
    await waitFor(() => expect(document.querySelectorAll('.mcp-audit-item')).toHaveLength(200));

    formatSpy.mockClear();
    const updated = records.map((r) =>
      r.id === 'mcp-5' ? { ...r, status: 'error' as const, duration_ms: 999 } : r
    );
    rerenderWith(updated);
    expect(screen.getByText('999ms')).toBeInTheDocument();
    expect(formatSpy).toHaveBeenCalledTimes(1);

    // A parent re-render with the same records must not re-render any row.
    formatSpy.mockClear();
    rerenderWith(updated);
    expect(formatSpy).toHaveBeenCalledTimes(0);
  });

  it('re-renders only the toggled row when a row is expanded or collapsed', async () => {
    renderPage(makeRecords(200));
    const summaries = document.querySelectorAll<HTMLButtonElement>('.mcp-audit-summary');
    expect(summaries).toHaveLength(200);

    formatSpy.mockClear();
    fireEvent.click(summaries[3]);
    expect(screen.getByText('{"i":3}')).toBeInTheDocument();
    expect(formatSpy).toHaveBeenCalledTimes(1);

    formatSpy.mockClear();
    fireEvent.click(summaries[3]);
    expect(screen.queryByText('{"i":3}')).not.toBeInTheDocument();
    expect(formatSpy).toHaveBeenCalledTimes(1);
  });

  it('re-renders only the copied row when a replay recipe is copied', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    renderPage(makeRecords(200));
    const summaries = document.querySelectorAll<HTMLButtonElement>('.mcp-audit-summary');
    fireEvent.click(summaries[7]);
    fireEvent.click(summaries[8]);

    formatSpy.mockClear();
    const copyButtons = document.querySelectorAll<HTMLButtonElement>('.mcp-audit-details button');
    expect(copyButtons).toHaveLength(2);
    await act(async () => {
      fireEvent.click(copyButtons[0]);
    });
    expect(writeText).toHaveBeenCalledWith(
      JSON.stringify({ tool: 'colab_status', arguments: { i: 7 } }, null, 2)
    );
    expect(copyButtons[0]).toHaveTextContent(t.snippets.copied);
    expect(copyButtons[1]).toHaveTextContent(t.snippets.copy);
    expect(formatSpy).toHaveBeenCalledTimes(1);
  });
});
