import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { translations } from '../i18n/translations';
import { DriveAuthBanner } from './DriveAuthBanner';
import { SnippetsDrawer } from './SnippetsDrawer';
import { WakeStatusCard } from './WakeStatusCard';
import { RouterPage } from './RouterPage';
import { TopBar } from './TopBar';
import type { AppConfig, DriveConnectionState, ServiceId, ServiceRuntimeState } from '../types/api';

const t = translations.en;

/** Installs a clipboard whose writes succeed or fail; must run after `userEvent.setup()`. */
function stubClipboard(ok: boolean) {
  const writeText = ok ? vi.fn().mockResolvedValue(undefined) : vi.fn().mockRejectedValue(new Error('denied'));
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  return writeText;
}

function sleepingServices() {
  const base = (service: string, local_port: number) => ({
    service,
    status: 'sleeping',
    session_name: `colabdash-${service}`,
    active_model_id: null,
    local_port,
    started_at: null,
    last_activity_at: null,
    error_message: null,
    tunnel_connected: false,
    resources: null,
  });
  return {
    qwen_vl: base('qwen_vl', 18001),
    flux: base('flux', 18002),
    tts_tr: base('tts_tr', 18003),
    video: base('video', 18005),
    blender: base('blender', 18004),
  } as unknown as Record<ServiceId, ServiceRuntimeState>;
}

const drive: DriveConnectionState = {
  drive_status: 'auth_required',
  drive_auth_url: 'https://accounts.google.com/o/oauth2/auth?x=1',
  drive_error: null,
  drive_cache_path: '/content/drive/MyDrive/cache',
};

describe('copy-to-clipboard feedback', () => {
  it('DriveAuthBanner reports success and failure', async () => {
    const user = userEvent.setup();
    const w = stubClipboard(false);
    render(<DriveAuthBanner driveState={drive} t={t} onConfirmDriveAuth={vi.fn()} />);
    await user.click(screen.getByRole('button', { name: t.drive.copyUrl }));
    expect(await screen.findByRole('button', { name: /Copy failed/ })).toBeInTheDocument();
    expect(w).toHaveBeenCalledWith(drive.drive_auth_url);
    stubClipboard(true);
    await user.click(screen.getByRole('button', { name: /Copy failed/ }));
    expect(await screen.findByRole('button', { name: t.drive.copiedUrl })).toBeInTheDocument();
  });

  it('WakeStatusCard reports a failed copy', async () => {
    const user = userEvent.setup();
    stubClipboard(false);
    const runtime = {
      service: 'qwen_vl',
      status: 'starting',
      session_name: 's',
      active_model_id: null,
      local_port: 1,
      started_at: null,
      last_activity_at: null,
      error_message: null,
      tunnel_connected: false,
      progress: null,
    } as unknown as ServiceRuntimeState;
    render(
      <WakeStatusCard runtime={runtime} autoWake isWaiting t={t} driveState={drive} onConfirmDriveAuth={vi.fn()} />
    );
    await user.click(screen.getByRole('button', { name: t.drive.copyUrl }));
    expect(await screen.findByRole('button', { name: /Copy failed/ })).toBeInTheDocument();
  });

  it('SnippetsDrawer reports a failed copy', async () => {
    const user = userEvent.setup();
    stubClipboard(false);
    render(
      <SnippetsDrawer
        open
        apiBaseUrl="http://127.0.0.1:9432/v1"
        openaiBaseUrl="http://127.0.0.1:9432/openai/v1"
        anthropicBaseUrl="http://127.0.0.1:9432/anthropic"
        apiKey="k"
        qwenModel="q"
        fluxModel="f"
        ttsModel="t"
        t={t}
        onClose={vi.fn()}
      />
    );
    const drawer = screen.getByTestId('snippets-drawer');
    await user.click(within(drawer).getAllByRole('button', { name: t.snippets.copy })[0]);
    expect(await within(drawer).findByRole('button', { name: /Copy failed/ })).toBeInTheDocument();
  });

  it('RouterPage flags a failed copy on the endpoint button', async () => {
    const user = userEvent.setup();
    stubClipboard(false);
    const config = {
      api_port: 8765,
      api_key: 'sk-colab-abc',
      services: { qwen_vl: { selected_model_id: 'm' } },
    } as unknown as AppConfig;
    const { container } = render(
      <RouterPage
        config={config}
        openaiBaseUrl="http://127.0.0.1:8765/openai/v1"
        anthropicBaseUrl="http://127.0.0.1:8765/anthropic"
        compatBaseUrl="http://127.0.0.1:8765/v1"
        catalog={[]}
        t={t}
        onSaveConfig={vi.fn()}
      />
    );
    const row = container.querySelector('.router-endpoint-row')!;
    await user.click(within(row as HTMLElement).getByRole('button'));
    await waitFor(() => expect(within(row as HTMLElement).getByTestId('copy-failed-icon')).toBeInTheDocument());
  });

  it('TopBar API dropdown flags a failed copy', async () => {
    const user = userEvent.setup();
    stubClipboard(false);
    render(
      <TopBar
        usage={{
          balance_cu: 1,
          usage_rate_per_hour: 0,
          active_assignments: 0,
          session_cu_spent: 0,
          daily_cu_spent: 0,
          daily_date: '2026-11-28',
          last_updated_at: null,
          last_refreshed_at: null,
          account_id: 'a',
          guardrail_triggered: false,
          guardrail_reason: null,
          raw_output: null,
        }}
        usageLoading={false}
        activeVms={0}
        services={sleepingServices()}
        apiBaseUrl="http://127.0.0.1:9432/v1"
        openaiBaseUrl="http://127.0.0.1:9432/openai/v1"
        anthropicBaseUrl="http://127.0.0.1:9432/anthropic"
        completedTourSections={[]}
        t={t}
        onStopServices={vi.fn()}
        onRefreshUsage={vi.fn()}
        onOpenSnippets={vi.fn()}
        onStartTourSection={vi.fn()}
        onResetAllTours={vi.fn()}
      />
    );
    await user.click(screen.getByTestId('topbar-api-pill'));
    const menu = screen.getByTestId('topbar-api-dropdown');
    await user.click(menu.querySelector('.api-dropdown-item') as HTMLElement);
    expect(await within(menu).findByTestId('copy-failed-icon')).toBeInTheDocument();
  });
});
