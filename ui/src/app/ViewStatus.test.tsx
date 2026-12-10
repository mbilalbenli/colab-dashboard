import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { translations } from '../i18n/translations';
import { ViewErrorBoundary, ViewLoading } from './ViewStatus';

const t = translations.en;

function Boom(): never {
  throw new Error('Failed to fetch dynamically imported module: /' + 'home/alice/app/assets/Chat.js');
}

describe('ViewLoading', () => {
  it('names the page being opened', () => {
    render(<ViewLoading t={t} view="chat" />);
    expect(screen.getByRole('status')).toHaveTextContent(
      t.common.loadingView.replace('{page}', t.nav.chat)
    );
  });
});

describe('ViewErrorBoundary', () => {
  afterEach(() => vi.restoreAllMocks());

  it('replaces a crashed page with guidance and a way back instead of a blank window', () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const onBack = vi.fn();
    render(
      <ViewErrorBoundary t={t} onBack={onBack}>
        <Boom />
      </ViewErrorBoundary>
    );
    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent(t.boot.viewFailedTitle);
    expect(alert).toHaveTextContent(t.boot.viewFailedBody);
    expect(alert.textContent).not.toMatch(/\/home\/alice/);
    expect(screen.getByRole('button', { name: t.boot.reload })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: t.boot.backToDashboard }));
    expect(onBack).toHaveBeenCalledTimes(1);
  });
});
