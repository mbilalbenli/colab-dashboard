import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { translations } from './translations';
import { LogsPage } from '../components/LogsPage';
import { ConsolePanel } from '../components/ConsolePanel';
import { McpPage } from '../components/McpPage';
import { TopBar } from '../components/TopBar';
import { formatAccountTime } from '../components/settings/shared';
import type {
  AppConfig,
  LogEntry,
  McpCallRecord,
  ServiceId,
  ServiceRuntimeState,
  UsageSnapshot,
} from '../types/api';

// 15:04:05 UTC: renders as a 24h clock in tr-TR and a 12h AM/PM clock in en-US, so whichever
// locale the OS/test runner defaults to, one of the two languages differs from it.
const TS = '2026-12-10T15:04:05Z';
const LANGS = [
  ['tr', 'tr-TR'],
  ['en', 'en-US'],
] as const;

function clock(locale: string, seconds = true): string {
  return new Date(TS).toLocaleTimeString(locale, {
    hour: '2-digit',
    minute: '2-digit',
    ...(seconds ? { second: '2-digit' } : {}),
  });
}

const log: LogEntry = { id: 1, timestamp: TS, service: null, level: 'info', message: 'hello' };

describe('time-of-day formatting follows the app language, not the OS locale', () => {
  it.each(LANGS)('LogsPage (%s)', (lang, locale) => {
    const { container } = render(
      <LogsPage logs={[log]} t={translations[lang]} onClearLogs={vi.fn(async () => {})} />
    );
    expect(container.querySelector('.log-ts')?.textContent).toBe(clock(locale));
  });

  it.each(LANGS)('ConsolePanel (%s)', (lang, locale) => {
    const { container } = render(
      <ConsolePanel
        logs={[log]}
        filter="all"
        onFilterChange={() => {}}
        onClear={() => {}}
        t={translations[lang]}
      />
    );
    expect(container.querySelector('.log-ts')?.textContent).toBe(clock(locale));
  });

  it.each(LANGS)('McpPage activity (%s)', (lang, locale) => {
    const rec: McpCallRecord = {
      id: 'x',
      timestamp: TS,
      client_name: 'c',
      tool_name: 'colab_status',
      target_service: null,
      model_id: null,
      gpu: null,
      status: 'completed',
      arguments_preview: '{}',
      result_preview: null,
      error: null,
      duration_ms: 3,
      replay_recipe: null,
    };
    const { container } = render(
      <McpPage
        config={{ api_port: 8765, mcp_enabled: true, mcp_port: 8766 } as AppConfig}
        records={[rec]}
        t={translations[lang]}
        onSaveConfig={vi.fn(async () => {})}
        onRecordsChange={() => {}}
      />
    );
    expect(container.querySelector('.log-ts')?.textContent).toBe(clock(locale));
  });

  it.each(LANGS)('TopBar last-refreshed time (%s)', (lang, locale) => {
    const svc = (service: ServiceId, local_port: number): ServiceRuntimeState => ({
      service,
      status: 'sleeping',
      session_name: '',
      active_model_id: null,
      local_port,
      started_at: null,
      last_activity_at: null,
      error_message: null,
      tunnel_connected: false,
    });
    const usage: UsageSnapshot = {
      balance_cu: 10,
      usage_rate_per_hour: 0,
      active_assignments: 0,
      session_cu_spent: 0,
      daily_cu_spent: 0,
      daily_date: '2026-12-10',
      last_updated_at: TS,
      last_refreshed_at: TS,
      account_id: null,
      guardrail_triggered: false,
      guardrail_reason: null,
      raw_output: null,
    };
    render(
      <TopBar
        usage={usage}
        usageLoading={false}
        activeVms={0}
        services={{ qwen_vl: svc('qwen_vl', 1), flux: svc('flux', 2), tts_tr: svc('tts_tr', 3), video: svc('video', 5), blender: svc('blender', 4) }}
        apiBaseUrl="http://127.0.0.1:8765/v1"
        completedTourSections={[]}
        t={translations[lang]}
        onStopServices={vi.fn(async () => {})}
        onRefreshUsage={vi.fn(async () => {})}
        onStartTourSection={() => {}}
        onResetAllTours={vi.fn(async () => {})}
      />
    );
    expect(screen.getByText(new RegExp(` · ${clock(locale)}`))).toBeInTheDocument();
  });

  it.each(LANGS)('settings account/update timestamps (%s)', (lang, locale) => {
    expect(formatAccountTime(TS, translations[lang].locale)).toBe(clock(locale));
  });
});
