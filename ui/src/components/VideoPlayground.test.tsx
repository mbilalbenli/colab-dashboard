import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ModelEntry, ServiceRuntimeState } from '../types/api';
import { VideoPlayground } from './VideoPlayground';

const runtime = {
  service: 'video',
  status: 'running',
  session_name: 'colabdash-video',
  active_model_id: 'wan-2.2-ti2v-5b',
  local_port: 18005,
  started_at: null,
  last_activity_at: null,
  error_message: null,
  tunnel_connected: true,
} satisfies ServiceRuntimeState;

const defaultModel = runtime.active_model_id;
const imageModel = 'wan-2.2-i2v-a14b';
const textModel = 'wan-2.2-t2v-a14b';
const models: ModelEntry[] = ([
  { id: defaultModel, name: 'Wan TI2V', recommended_gpu: 'A100', vram_gb: 24 },
  { id: imageModel, name: 'Wan I2V', recommended_gpu: 'H100', vram_gb: 40 },
  { id: textModel, name: 'Wan T2V', recommended_gpu: 'H100', vram_gb: 40 },
] as const).map((model) => ({
  ...model,
  service: 'video',
  hf_repo: '',
  description_en: '',
  description_tr: '',
  supports_vision: false,
  supports_voice_clone: false,
  default_voice: null,
  requires_hf_token: false,
  custom_allowed: false,
  is_custom: false,
}));

const BASE64 = 'AAAAHGZ0eXA=';
const imageDataUrl = 'data:image/png;base64,AA==';
const baseProps = {
  apiBaseUrl: 'http://localhost:8765/openai/v1/',
  apiKey: ' local-key ',
  runtime,
  language: 'en' as const,
  models,
  gpu: 'A100' as const,
  highMem: false,
  eligibleGpus: null,
  onGpuChange: vi.fn(),
  selectedModelId: defaultModel,
  onSelectModel: vi.fn(),
  onStopService: vi.fn(),
  onStartService: vi.fn(),
  onExport: vi.fn(async () => '/tmp/clip.mp4'),
};

function videoResponse(metadata: {
  model?: string; frames?: number; fps?: number; source_frames?: number; source_fps?: number;
} = {}) {
  return new Response(JSON.stringify({
    data: [{ b64_json: BASE64 }],
    seed: 0,
    frames: 81,
    fps: 24,
    width: 480,
    height: 832,
    model: defaultModel,
    source_frames: 81,
    source_fps: 24,
    ...metadata,
  }));
}

describe('VideoPlayground', () => {
  const fetchMock = vi.fn<typeof fetch>();
  const createObjectURL = vi.fn(() => 'blob:video-preview');
  const revokeObjectURL = vi.fn();

  beforeEach(() => {
    fetchMock.mockReset();
    vi.stubGlobal('fetch', fetchMock);
    vi.stubGlobal('URL', class extends URL {
      static createObjectURL = createObjectURL;
      static revokeObjectURL = revokeObjectURL;
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('submits one authenticated request, loops the preview and saves the MP4', async () => {
    let finish!: (response: Response) => void;
    fetchMock.mockImplementation(() => new Promise((resolve) => { finish = resolve; }));

    const { container, unmount } = render(<VideoPlayground {...baseProps} />);
    expect(screen.getByLabelText('Output FPS')).toHaveValue('');
    expect(screen.getByRole('option', { name: 'Native · 24 fps' })).toBeInTheDocument();
    expect(screen.queryByRole('option', { name: '16 fps' })).toBeNull();
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: '  Clouds drift  ' } });
    fireEvent.change(screen.getByLabelText('Orientation'), { target: { value: '480x832' } });
    fireEvent.change(screen.getByLabelText('Duration'), { target: { value: '81' } });
    fireEvent.change(screen.getByLabelText('Seed'), { target: { value: '0' } });

    const form = screen.getByRole('button', { name: 'Generate video' }).closest('form')!;
    act(() => {
      fireEvent.submit(form);
      fireEvent.submit(form);
    });

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, options] = fetchMock.mock.calls[0];
    expect(url).toBe('http://localhost:8765/openai/v1/videos/generations');
    expect(options?.method).toBe('POST');
    expect(new Headers(options?.headers).get('Authorization')).toBe('Bearer local-key');
    expect(new Headers(options?.headers).get('Content-Type')).toBe('application/json');
    expect(JSON.parse(String(options?.body))).toEqual({
      model: defaultModel, prompt: 'Clouds drift', size: '480x832', frames: 81, seed: 0,
    });
    expect(screen.getByRole('progressbar', { name: 'Generating video…' })).toBeInTheDocument();

    await act(async () => { finish(videoResponse()); });
    const player = container.querySelector('video');
    expect(player).toHaveAttribute('src', 'blob:video-preview');
    expect(player).toHaveAttribute('loop');
    expect(player).toHaveAttribute('controls');
    expect(createObjectURL.mock.calls).toHaveLength(1);

    fireEvent.click(screen.getByRole('button', { name: 'Save MP4' }));
    expect(await screen.findByText('/tmp/clip.mp4')).toBeInTheDocument();
    expect(baseProps.onExport).toHaveBeenCalledWith(BASE64);

    unmount();
    expect(revokeObjectURL).toHaveBeenCalledWith('blob:video-preview');
  });

  it('gates generation by service status and validates prompt and seed before POST', async () => {
    const sleeping = { ...runtime, status: 'sleeping' as const };
    fetchMock.mockResolvedValue(new Response(null, { status: 409 }));
    const { rerender } = render(<VideoPlayground {...baseProps} runtime={sleeping} />);
    const input = screen.getByLabelText('Motion prompt');
    const submit = screen.getByRole('button', { name: 'Generate video' });
    fireEvent.change(input, { target: { value: 'Moving clouds' } });
    expect(submit).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Start video service' }));
    expect(baseProps.onStartService).toHaveBeenCalledTimes(1);

    rerender(<VideoPlayground {...baseProps} />);
    fireEvent.change(input, { target: { value: 'x'.repeat(2001) } });
    expect(submit).toBeDisabled();
    fireEvent.change(input, { target: { value: '  Moving clouds  ' } });
    fireEvent.change(screen.getByLabelText('Seed'), { target: { value: '2147483648' } });
    expect(submit).toBeDisabled();
    expect(fetchMock).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText('Seed'), { target: { value: '' } });
    fireEvent.click(submit);
    expect(await screen.findByRole('alert')).toHaveTextContent('already generating');
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({
      model: defaultModel, prompt: 'Moving clouds', size: '832x480', frames: 49,
    });
    expect(submit).toBeEnabled();
  });

  it('applies a Studio reference once per token, chooses portrait, and rejects oversized replacements', async () => {
    vi.stubGlobal('Image', class {
      naturalWidth = 480;
      naturalHeight = 832;
      onload?: () => void;
      set src(_value: string) { queueMicrotask(() => this.onload?.()); }
    });

    const reference = { dataUrl: imageDataUrl, token: 1 };
    const { rerender } = render(<VideoPlayground {...baseProps} reference={reference} />);
    expect(await screen.findByAltText('Image Studio reference')).toHaveAttribute('src', imageDataUrl);
    expect(screen.getByLabelText('Orientation')).toHaveValue('480x832');

    fireEvent.click(screen.getByRole('button', { name: 'Remove image' }));
    rerender(<VideoPlayground {...baseProps} reference={{ ...reference }} />);
    expect(screen.queryByAltText('Image Studio reference')).toBeNull();

    const oversized = `data:image/png;base64,${'A'.repeat(Math.ceil((8 * 1024 * 1024 + 1) / 3) * 4)}`;
    rerender(<VideoPlayground {...baseProps} reference={{ dataUrl: oversized, token: 2 }} />);
    expect(await screen.findByRole('alert')).toHaveTextContent('exceeds 8 MiB');
    expect(screen.queryByAltText('Image Studio reference')).toBeNull();

    const file = new File([new Uint8Array([0])], 'replacement.webp', { type: 'image/webp' });
    fireEvent.change(screen.getByLabelText('Upload image'), { target: { files: [file] } });
    expect(await screen.findByAltText(file.name)).toHaveAttribute('src', 'data:image/webp;base64,AA==');
    expect(screen.queryByRole('alert')).toBeNull();

    fetchMock.mockResolvedValue(videoResponse());
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: 'Animate this pose' } });
    fireEvent.click(screen.getByRole('button', { name: 'Generate video' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Save MP4' })).toBeEnabled());
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body)).image).toBe('data:image/webp;base64,AA==');
  });
  it('locks model selection while the service is active and blocks generation on a mismatch', () => {
    const { rerender } = render(<VideoPlayground {...baseProps} runtime={{ ...runtime, status: 'sleeping' }} />);
    const model = screen.getByLabelText('Model');
    expect(screen.getByRole('option', { name: 'Wan I2V · H100 · ~40 GB VRAM' })).toBeInTheDocument();
    fireEvent.change(model, { target: { value: imageModel } });
    expect(baseProps.onSelectModel).toHaveBeenCalledWith(imageModel);

    rerender(<VideoPlayground {...baseProps} runtime={{ ...runtime, status: 'starting' }} selectedModelId={imageModel} />);
    expect(model).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Stop video service' }));
    expect(baseProps.onStopService).toHaveBeenCalledTimes(1);

    rerender(<VideoPlayground {...baseProps} selectedModelId={textModel} />);
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: 'Clouds drift' } });
    expect(screen.getByRole('button', { name: 'Generate video' })).toBeDisabled();
    expect(screen.getByText(/Restart the video service.*Wan TI2V/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Stop video service' }));
    expect(baseProps.onStopService).toHaveBeenCalledTimes(2);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('requires I2V input and reports interpolated duration using actual output metadata', async () => {
    vi.stubGlobal('Image', class {
      naturalWidth = 832;
      naturalHeight = 480;
      onload?: () => void;
      set src(_value: string) { queueMicrotask(() => this.onload?.()); }
    });

    const props = { ...baseProps, selectedModelId: imageModel, runtime: { ...runtime, active_model_id: imageModel } };
    const { rerender } = render(<VideoPlayground {...props} />);
    const submit = screen.getByRole('button', { name: 'Generate video' });
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: 'Clouds drift' } });
    expect(screen.getByRole('group', { name: 'Reference image (required)' })).toBeInTheDocument();
    expect(submit).toBeDisabled();
    expect(screen.getByRole('option', { name: 'Native · 16 fps' })).toBeInTheDocument();
    expect(screen.queryByRole('option', { name: '16 fps' })).toBeNull();

    const transferred = { dataUrl: imageDataUrl, token: 1 };
    rerender(<VideoPlayground {...props} selectedModelId={textModel} reference={transferred} />);
    expect(screen.queryByAltText('Image Studio reference')).toBeNull();
    rerender(<VideoPlayground {...props} reference={transferred} />);
    await screen.findByAltText('Image Studio reference');
    fireEvent.change(screen.getByLabelText('Output FPS'), { target: { value: '24' } });
    expect(screen.getByRole('option', { name: '24 fps · Interpolated' })).toBeInTheDocument();
    expect(screen.getByText(/ghosting or warping/)).toBeInTheDocument();
    expect(screen.getByRole('option', { name: '3.08 s · 49 frames (source)' })).toBeInTheDocument();

    fetchMock.mockResolvedValue(videoResponse({ model: imageModel, frames: 74, fps: 24, source_frames: 49, source_fps: 16 }));
    fireEvent.click(submit);
    expect(await screen.findByText('3.08 s · 74 frames · 24 fps (Interpolated)')).toBeInTheDocument();
    expect(screen.getByText('Source · 49 frames · 16 fps')).toBeInTheDocument();
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toMatchObject({
      model: imageModel, frames: 49, fps: 24, image: imageDataUrl,
    });

    rerender(<VideoPlayground {...props} selectedModelId={textModel} runtime={{ ...runtime, active_model_id: textModel }} />);
    expect(screen.queryByLabelText('Upload image')).toBeNull();
    expect(screen.getByLabelText('Output FPS')).toHaveValue('');
    fetchMock.mockResolvedValue(videoResponse({ model: textModel, frames: 49, fps: 16, source_frames: 49, source_fps: 16 }));
    fireEvent.click(submit);
    expect(await screen.findByText('3.06 s · 49 frames · 16 fps')).toBeInTheDocument();
    expect(JSON.parse(String(fetchMock.mock.calls[1][1]?.body))).toEqual({
      model: textModel, prompt: 'Clouds drift', size: '832x480', frames: 49,
    });
  });

  it.each([
    ['minimax-h3', '1344x768', 124, 24, true],
    ['hyperflow-h3-flash', '1344x768', 124, 24, true],
    ['sana-video-2.5', '1344x768', 120, 24, false],
    ['sana-video-2.0', '1280x736', 81, 16, false],
  ] as const)('uses the native shape and reference policy for %s', async (model, size, frames, fps, image) => {
    const { rerender } = render(<VideoPlayground {...baseProps} />);
    fireEvent.change(screen.getByLabelText('Duration'), { target: { value: '121' } });
    rerender(<VideoPlayground {...baseProps} models={[...models, { ...models[0], id: model, name: model }]}
      selectedModelId={model} runtime={{ ...runtime, active_model_id: model }} />);
    expect(screen.getByLabelText('Duration')).toHaveValue(String(frames));
    expect(screen.getByLabelText('Duration')).toBeDisabled();
    expect(screen.getByLabelText('Orientation')).toHaveValue(size);
    expect(!!screen.queryByLabelText('Upload image')).toBe(image);
    expect(screen.getByRole('option', { name: `Native · ${fps} fps` })).toBeInTheDocument();
    fetchMock.mockResolvedValue(videoResponse({ model, frames, fps, source_frames: frames, source_fps: fps }));
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: 'Clouds drift' } });
    fireEvent.click(screen.getByRole('button', { name: 'Generate video' }));
    await screen.findByRole('button', { name: 'Save MP4' });
    expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({ model, size, frames, prompt: 'Clouds drift' });
  });

  it('blocks a small GPU and lets the user choose an eligible one before starting', () => {
    render(<VideoPlayground {...baseProps} runtime={{ ...runtime, status: 'sleeping' }}
      gpu="L4" eligibleGpus={['L4', 'G4']} selectedModelId={imageModel} />);
    expect(screen.getByRole('button', { name: 'Start video service' })).toBeDisabled();
    fireEvent.change(screen.getByLabelText('GPU'), { target: { value: 'G4' } });
    expect(baseProps.onGpuChange).toHaveBeenCalledWith({ gpu: 'G4' });
    expect(baseProps.onStartService).not.toHaveBeenCalled();
  });

  it('discards an in-flight response when stopping the running service', async () => {
    let finish!: (response: Response) => void;
    fetchMock.mockImplementation(() => new Promise((resolve) => { finish = resolve; }));
    render(<VideoPlayground {...baseProps} />);
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: 'Clouds drift' } });
    fireEvent.click(screen.getByRole('button', { name: 'Generate video' }));
    fireEvent.click(screen.getByRole('button', { name: 'Stop video service' }));

    expect(baseProps.onStopService).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls[0][1]?.signal?.aborted).toBe(true);
    await act(async () => { finish(videoResponse()); });
    expect(screen.queryByRole('button', { name: 'Save MP4' })).toBeNull();
    expect(screen.queryByRole('progressbar')).toBeNull();
  });

  it('offers a localized retry hint for a 503', async () => {
    fetchMock.mockResolvedValue(new Response(null, { status: 503 }));
    render(<VideoPlayground {...baseProps} language="tr" />);
    fireEvent.change(screen.getByLabelText('Hareket açıklaması'), { target: { value: 'Bulutlar süzülür' } });
    fireEvent.click(screen.getByRole('button', { name: 'Video üret' }));
    expect(await screen.findByRole('alert')).toHaveTextContent(/Model yükleniyorsa bekleyip tekrar dene.*HTTP 503/);
  });

  it('surfaces backend JSON error details for failed requests', async () => {
    fetchMock.mockResolvedValue(new Response(
      JSON.stringify({ error: { message: 'Unsupported frame count for model.' } }),
      { status: 400, headers: { 'Content-Type': 'application/json' } },
    ));
    render(<VideoPlayground {...baseProps} />);
    fireEvent.change(screen.getByLabelText('Motion prompt'), { target: { value: 'Clouds drift' } });
    fireEvent.click(screen.getByRole('button', { name: 'Generate video' }));
    expect(await screen.findByRole('alert')).toHaveTextContent(/HTTP 400.*Unsupported frame count for model/);
  });

  it('accepts a valid PNG with empty File.type and rejects non-images with empty File.type', async () => {
    vi.stubGlobal('Image', class {
      naturalWidth = 832;
      naturalHeight = 480;
      onload?: () => void;
      set src(_value: string) { queueMicrotask(() => this.onload?.()); }
    });
    render(<VideoPlayground {...baseProps} />);
    const input = screen.getByLabelText('Upload image');
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d]);
    const validPng = new File([pngBytes], 'frame.png', { type: '' });
    fireEvent.change(input, { target: { files: [validPng] } });
    const preview = await screen.findByAltText('frame.png');
    expect(preview.getAttribute('src')).toMatch(/^data:image\/png;base64,/);

    const bogus = new File([new Uint8Array([0x48, 0x65, 0x6c, 0x6c, 0x6f])], 'notes.txt', { type: '' });
    fireEvent.change(input, { target: { files: [bogus] } });
    expect(await screen.findByRole('alert')).toHaveTextContent(/PNG, JPEG or WebP/);
  });

  it('locks form fields during generation and aborts when the service stops externally', async () => {
    let finish!: (response: Response) => void;
    fetchMock.mockImplementation(() => new Promise((resolve) => { finish = resolve; }));
    const { rerender } = render(<VideoPlayground {...baseProps} />);
    const prompt = screen.getByLabelText('Motion prompt');
    fireEvent.change(prompt, { target: { value: 'Clouds drift' } });
    fireEvent.click(screen.getByRole('button', { name: 'Generate video' }));

    expect(prompt).toBeDisabled();
    expect(screen.getByLabelText('Orientation')).toBeDisabled();
    expect(screen.getByLabelText('Duration')).toBeDisabled();
    expect(screen.getByLabelText('Output FPS')).toBeDisabled();
    expect(screen.getByLabelText('Seed')).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Upload image' })).toBeDisabled();

    rerender(<VideoPlayground {...baseProps} runtime={{ ...runtime, status: 'sleeping' }} />);
    expect(fetchMock.mock.calls[0][1]?.signal?.aborted).toBe(true);
    expect(screen.queryByRole('progressbar')).toBeNull();
    expect(prompt).toBeEnabled();
    await act(async () => { finish(videoResponse()); });
    expect(screen.queryByRole('button', { name: 'Save MP4' })).toBeNull();
  });
});
