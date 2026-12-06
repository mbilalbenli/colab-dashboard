import { render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { TrayDetailView } from './TrayDetailView';
import { resetMockMachines } from '../api/tauri';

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
