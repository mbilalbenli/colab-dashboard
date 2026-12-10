import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ColabSetupStatus } from '../types/api';
import { translations } from '../i18n/translations';
import { OnboardingSetupCard } from './OnboardingSetupCard';

const t = translations.en;

function status(over: Partial<ColabSetupStatus> = {}): ColabSetupStatus {
  return {
    cli_found: false,
    cli_path: null,
    cli_version: null,
    authenticated: false,
    error: null,
    accounts_count: 0,
    use_drive_cache: false,
    drive_status: 'disabled',
    drive_cache_path: '/content/drive/MyDrive/colab-dashboard-cache',
    onboarding_dismissed: false,
    ...over,
  };
}

function renderCard(props: Partial<React.ComponentProps<typeof OnboardingSetupCard>> = {}) {
  return render(
    <OnboardingSetupCard
      setupStatus={status()}
      accountsCount={0}
      useDriveCache={false}
      driveCachePath="/content/drive/MyDrive/colab-dashboard-cache"
      checking={false}
      t={t}
      onRecheckSetup={vi.fn()}
      onOpenAccountsSettings={vi.fn()}
      onEnableDriveCache={vi.fn(async () => {})}
      onSkip={vi.fn()}
      {...props}
    />
  );
}

describe('OnboardingSetupCard guidance', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('shows why the checklist exists and how far along the user is', () => {
    renderCard({ setupStatus: status({ cli_found: true, cli_version: '0.9.0' }) });
    expect(screen.getByTestId('onboarding-progress')).toHaveTextContent('1/3');
    expect(screen.getByText(t.onboarding.subtitle)).toBeInTheDocument();
  });

  it('says "checking" instead of an ellipsis while the CLI probe runs', () => {
    renderCard({ setupStatus: null });
    expect(screen.getByText(t.onboarding.checking)).toBeInTheDocument();
  });

  it('tells the user what to do next once everything is ready', () => {
    renderCard({
      setupStatus: status({ cli_found: true, authenticated: true }),
      accountsCount: 1,
      useDriveCache: true,
    });
    expect(screen.getByTestId('onboarding-progress')).toHaveTextContent('3/3');
    expect(screen.getByText(t.onboarding.allReady)).toBeInTheDocument();
  });

  it('copies the CLI install command with visible confirmation, and explains a failed copy', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error('denied'));
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    renderCard();
    expect(screen.getByText(t.onboarding.cliNext)).toBeInTheDocument();
    await user.click(screen.getByTestId('onboarding-copy-cli'));
    expect(writeText).toHaveBeenCalledWith(t.onboarding.cliInstallCmd);
    expect(await screen.findByText(t.onboarding.copied)).toBeInTheDocument();
    await user.click(screen.getByTestId('onboarding-copy-cli'));
    await waitFor(() => expect(screen.getByText(t.onboarding.copyFailed)).toBeInTheDocument());
  });
});
