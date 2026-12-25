import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { translations } from '../i18n/translations';
import { buildMockDashboard } from '../api/mock';
import { listImageHistory } from '../api/tauri';
import { FluxPlayground } from './FluxPlayground';

vi.mock('../api/tauri', async (original) => ({
  ...(await original<typeof import('../api/tauri')>()),
  listImageHistory: vi.fn(),
}));

describe('Studio integration', () => {
  it('offers a saved image as a video reference', async () => {
    const state = buildMockDashboard();
    const onAnimate = vi.fn();
    const dataUrl = 'data:image/png;base64,iVBORw0KGgo=';
    vi.mocked(listImageHistory).mockResolvedValueOnce([{
      id: '1', prompt: 'water', model_id: 'krea-2-turbo-standard', steps: 8,
      created_at: new Date().toISOString(), size: '512x512', data_url: dataUrl,
    }]);
    render(<FluxPlayground apiBaseUrl="/v1" autoWake={false} runtime={state.services.flux}
      models={state.catalog.filter(m => m.service === 'flux')} selectedModelId="krea-2-turbo-standard"
      t={translations.tr} onStartService={vi.fn()} onAnimate={onAnimate} />);
    fireEvent.click(await screen.findByRole('button', {name: 'Videoya aktar'}));
    expect(onAnimate).toHaveBeenCalledWith(dataUrl);
  });
});
