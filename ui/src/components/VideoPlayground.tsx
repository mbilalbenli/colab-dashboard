import { useCallback, useEffect, useId, useRef, useState, type ChangeEvent, type FormEvent } from 'react';
import { Download, Film, Loader2, Play, Sparkles, Square, Upload, X } from 'lucide-react';
import { buildAuthHeaders } from '../api/tauri';
import { GPU_SPECS, getGpuSpec, isKnownGpu } from '../lib/gpu';
import type { GpuType, ModelEntry, ServiceRuntimeState } from '../types/api';
import './video.css';

interface VideoPlaygroundProps {
  apiBaseUrl: string;
  apiKey?: string | null;
  runtime: ServiceRuntimeState;
  models: ModelEntry[];
  selectedModelId: string;
  gpu: GpuType;
  highMem: boolean;
  eligibleGpus: GpuType[] | null;
  onGpuChange: (choice: { gpu?: GpuType; high_mem?: boolean }) => void;
  onSelectModel: (id: string) => void;
  onStopService: () => void;
  onStartService: () => void;
  language: 'tr' | 'en';
  reference?: { dataUrl: string; token: number } | null;
  onExport: (base64: string) => Promise<string>;
}

type VideoSpec = {
  fps: number;
  reference: 'optional' | 'required' | 'forbidden';
  sizes?: string[];
  frames?: number[];
};
const h3: VideoSpec = { fps: 24, reference: 'optional', sizes: ['1344x768', '768x1344'], frames: [124] };
const MODEL_SPECS: Readonly<Record<string, VideoSpec | undefined>> = {
  'minimax-h3': h3,
  'hyperflow-h3-flash': h3,
  'sana-video-2.5': { fps: 24, reference: 'forbidden', sizes: ['1344x768'], frames: [120] },
  'sana-video-2.0': { fps: 16, reference: 'forbidden', sizes: ['1280x736'], frames: [81] },
  'wan-2.2-ti2v-5b': { fps: 24, reference: 'optional' },
  'wan-2.2-i2v-a14b': { fps: 16, reference: 'required' },
  'wan-2.2-t2v-a14b': { fps: 16, reference: 'forbidden' },
};
const OUTPUT_FPS = [24, 30, 48, 60];
const MAX_IMAGE_BYTES = 8 * 1024 * 1024;
const MAX_PROMPT = 2000;
const MAX_SEED = 2147483647;
const WAN_SIZES = [
  { value: '832x480', ratio: 832 / 480, en: 'Landscape', tr: 'Yatay' },
  { value: '480x832', ratio: 480 / 832, en: 'Portrait', tr: 'Dikey' },
  { value: '640x640', ratio: 1, en: 'Square', tr: 'Kare' },
];
const SIZES = [
  ...WAN_SIZES,
  { value: '1344x768', ratio: 1344 / 768, en: 'Landscape', tr: 'Yatay' },
  { value: '768x1344', ratio: 768 / 1344, en: 'Portrait', tr: 'Dikey' },
  { value: '1280x736', ratio: 1280 / 736, en: 'Landscape', tr: 'Yatay' },
];
const FRAME_COUNTS = [49, 81, 121];
const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp'];

const COPY = {
  en: {
    title: 'Video Studio', preview: 'Preview', empty: 'Your animation will appear here.',
    prompt: 'Motion prompt', placeholder: 'Clouds drift over a mountain lake as the camera slowly moves forward.',
    model: 'Model', modelUnavailable: 'Select a supported video model.',
    modelLocked: 'Stop the video service to change models.',
    mismatch: 'Restart the video service to load the selected model. Active model',
    unknownModel: 'Unknown', stop: 'Stop video service',
    outputFps: 'Output FPS', native: 'Native', interpolated: 'Interpolated',
    interpolationHint: 'Interpolation adds frames and can cause ghosting or warping, especially in fast motion.',
    source: 'Source', requiredReference: 'Reference image (required)',
    forbiddenReference: 'This model uses text only. Select H3, I2V or TI2V to use a reference image.',
    unavailable: 'The video service is unavailable. If the model is loading, wait and retry. If it stays unavailable, check the service status and logs.',
    orientation: 'Orientation', duration: 'Duration', seed: 'Seed', random: 'Random',
    reference: 'Reference image (optional)', upload: 'Upload image', replace: 'Replace image',
    remove: 'Remove image', imageHint: 'PNG, JPEG or WebP · up to 8 MiB',
    studioImage: 'Image Studio reference', reading: 'Reading reference image…',
    type: 'Choose a PNG, JPEG or WebP image.', oversized: 'The reference image exceeds 8 MiB.',
    unreadable: 'The reference image could not be opened.',
    seedError: 'Enter a whole number from 0 to 2147483647.',
    start: 'Start video service', starting: 'Video service is starting…', stopping: 'Video service is stopping…',
    offline: 'Start the video service to generate an animation.',
    generate: 'Generate video', generating: 'Generating video…',
    busy: 'The video service is already generating a video. Try again when it finishes.',
    invalid: 'The service returned an invalid video.', failed: 'Video generation failed.',
    playback: 'The preview could not be played. You can still export the video.',
    mp4: 'Save MP4', exporting: 'Exporting…',
    exportError: 'Export failed.', saved: 'Saved to', frameUnit: 'frames', secondUnit: 's',
  },
  tr: {
    title: 'Video Stüdyosu', preview: 'Önizleme', empty: 'Animasyonun burada görünecek.',
    prompt: 'Hareket açıklaması', placeholder: 'Kamera yavaşça ilerlerken bulutlar dağ gölünün üzerinde süzülür.',
    model: 'Model', modelUnavailable: 'Desteklenen bir video modeli seç.',
    modelLocked: 'Modeli değiştirmek için video servisini durdur.',
    mismatch: 'Seçili modeli yüklemek için video servisini yeniden başlat. Etkin model',
    unknownModel: 'Bilinmiyor', stop: 'Video servisini durdur',
    outputFps: 'Çıkış FPS', native: 'Doğal', interpolated: 'Ara kareli',
    interpolationHint: 'Ara kare üretimi özellikle hızlı hareketlerde gölgelenmeye veya görüntüde bozulmaya yol açabilir.',
    source: 'Kaynak', requiredReference: 'Referans görseli (zorunlu)',
    forbiddenReference: 'Bu model yalnızca metin kullanır. Referans görseli için H3, I2V veya TI2V seç.',
    unavailable: 'Video servisine erişilemiyor. Model yükleniyorsa bekleyip tekrar dene. Sorun sürerse servis durumunu ve günlüklerini kontrol et.',
    orientation: 'Yön', duration: 'Süre', seed: 'Seed', random: 'Rastgele',
    reference: 'Referans görseli (isteğe bağlı)', upload: 'Görsel yükle', replace: 'Görseli değiştir',
    remove: 'Görseli kaldır', imageHint: 'PNG, JPEG veya WebP · en fazla 8 MiB',
    studioImage: 'Görsel Stüdyosu referansı', reading: 'Referans görseli okunuyor…',
    type: 'PNG, JPEG veya WebP biçiminde bir görsel seç.', oversized: 'Referans görseli 8 MiB sınırını aşıyor.',
    unreadable: 'Referans görseli açılamadı.',
    seedError: '0 ile 2147483647 arasında bir tam sayı gir.',
    start: 'Video servisini başlat', starting: 'Video servisi başlatılıyor…', stopping: 'Video servisi durduruluyor…',
    offline: 'Animasyon üretmek için video servisini başlat.',
    generate: 'Video üret', generating: 'Video üretiliyor…',
    busy: 'Video servisi şu anda video üretiyor. İşlem bitince tekrar dene.',
    invalid: 'Servis geçersiz bir video döndürdü.', failed: 'Video üretilemedi.',
    playback: 'Önizleme oynatılamadı. Videoyu dışa aktarabilirsin.',
    mp4: 'MP4 kaydet', exporting: 'Dışa aktarılıyor…',
    exportError: 'Dışa aktarma başarısız.', saved: 'Kaydedilen konum', frameUnit: 'kare', secondUnit: 'sn',
  },
};

type ImageError = 'type' | 'oversized' | 'unreadable';
type GenerationError = { key: 'busy' | 'unavailable' | 'invalid' | 'failed'; status?: number; detail?: string };
type ReferenceImage = { dataUrl: string; name?: string };
type VideoResult = {
  base64: string;
  url: string;
  seed: number;
  frames: number;
  fps: number;
  sourceFrames: number;
  sourceFps: number;
  model: string;
  width: number;
  height: number;
};

function readImageFile(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => typeof reader.result === 'string' ? resolve(reader.result) : reject();
    reader.onerror = reader.onabort = () => reject();
    reader.readAsDataURL(file);
  });
}

function detectImageMime(base64: string): string | null {
  if (base64.startsWith('iVBORw0KGgo')) return 'image/png';
  if (base64.startsWith('/9j/')) return 'image/jpeg';
  if (base64.startsWith('UklGR') && base64.length >= 16) {
    try {
      if (atob(base64.slice(0, 16)).slice(8, 12) === 'WEBP') return 'image/webp';
    } catch {
      return null;
    }
  }
  return null;
}

function normalizeImageDataUrl(dataUrl: string): string {
  const match = /^data:([^;,]*);base64,(.+)$/i.exec(dataUrl);
  if (!match) return dataUrl;
  const [, mime, payload] = match;
  if (IMAGE_TYPES.includes(mime.toLowerCase())) return dataUrl;
  const detected = detectImageMime(payload);
  return detected ? `data:${detected};base64,${payload}` : dataUrl;
}

function referenceSize(dataUrl: string): ImageError | null {
  const prefix = /^data:image\/(?:png|jpeg|webp);base64,/i.exec(dataUrl);
  if (!prefix) return 'type';
  const padding = dataUrl.endsWith('==') ? 2 : Number(dataUrl.endsWith('='));
  const bytes = Math.floor((dataUrl.length - prefix[0].length) * 3 / 4) - padding;
  if (bytes > MAX_IMAGE_BYTES) return 'oversized';
  return bytes > 0 ? null : 'unreadable';
}

function getAspectRatio(dataUrl: string): Promise<number> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => {
      const ratio = img.naturalWidth / img.naturalHeight;
      if (!Number.isFinite(ratio) || ratio <= 0) {
        reject();
        return;
      }
      resolve(ratio);
    };
    img.onerror = () => reject();
    img.src = dataUrl;
  });
}

export function VideoPlayground({
  apiBaseUrl, apiKey, runtime, models, selectedModelId, gpu, highMem, eligibleGpus, onGpuChange, onSelectModel, onStopService, onStartService, language, reference, onExport,
}: VideoPlaygroundProps) {
  const t = COPY[language];
  const id = useId();
  const modelOptions = models.filter((model) => model.service === 'video' && Object.hasOwn(MODEL_SPECS, model.id));
  const selectedModel = modelOptions.find((model) => model.id === selectedModelId);
  const spec = selectedModel && MODEL_SPECS[selectedModel.id];
  const allowsImage = Boolean(spec && spec.reference !== 'forbidden');
  const requiresImage = spec?.reference === 'required';
  const nativeFps = spec?.fps ?? 24;
  const fpsOptions = OUTPUT_FPS.filter((fps) => fps > nativeFps);
  const [fpsChoice, setFpsChoice] = useState<{ model: string; fps: number } | null>(null);
  const requestedFps = fpsChoice?.model === selectedModelId ? fpsChoice.fps : undefined;
  const outputFps = requestedFps ?? nativeFps;
  const modelName = (modelId: string) => modelOptions.find((model) => model.id === modelId)?.name ?? modelId;
  const [prompt, setPrompt] = useState('');
  const [ratio, setRatio] = useState(WAN_SIZES[0].ratio);
  const [wanFrames, setWanFrames] = useState(FRAME_COUNTS[0]);
  const sizes = spec?.sizes ? SIZES.filter((option) => spec.sizes?.includes(option.value)) : WAN_SIZES;
  const distance = (option: (typeof SIZES)[number]) => Math.abs(Math.log(ratio / option.ratio));
  const size = sizes.reduce((best, option) => distance(option) < distance(best) ? option : best).value;
  const counts = spec?.frames ?? FRAME_COUNTS;
  const frames = spec?.frames?.[0] ?? wanFrames;
  const gpuFits = (candidate: GpuType) => getGpuSpec(candidate).vramGb >= (selectedModel?.vram_gb ?? 0)
    && (!eligibleGpus?.length || eligibleGpus.includes(candidate));
  const [seed, setSeed] = useState('');
  const [image, setImage] = useState<ReferenceImage | null>(null);
  const [imageError, setImageError] = useState<ImageError | null>(null);
  const [readingImage, setReadingImage] = useState(false);
  const [generating, setGenerating] = useState(false);
  const [generationError, setGenerationError] = useState<GenerationError | null>(null);
  const [video, setVideo] = useState<VideoResult | null>(null);
  const [playbackError, setPlaybackError] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);
  const [savedPath, setSavedPath] = useState('');

  const fileInput = useRef<HTMLInputElement>(null);
  const imageRevision = useRef(0);
  const lastReferenceToken = useRef<number | null>(null);
  const request = useRef<AbortController | null>(null);
  const exportPending = useRef(false);
  const videoUrl = video?.url;

  useEffect(() => () => request.current?.abort(), []);
  useEffect(() => {
    if (generating && runtime.status !== 'running') {
      request.current?.abort();
      request.current = null;
      setGenerating(false);
    }
  }, [generating, runtime.status]);
  useEffect(() => () => {
    if (videoUrl) URL.revokeObjectURL(videoUrl);
  }, [videoUrl]);

  const loadReference = useCallback(async (source: File | string) => {
    const revision = ++imageRevision.current;
    setReadingImage(true);
    setImageError(null);
    try {
      if (typeof source !== 'string') {
        if (source.type && !IMAGE_TYPES.includes(source.type)) {
          setImageError('type');
          return;
        }
        if (source.size > MAX_IMAGE_BYTES) {
          setImageError('oversized');
          return;
        }
      }

      const rawDataUrl = typeof source === 'string' ? source : await readImageFile(source);
      const dataUrl = typeof source === 'string' ? rawDataUrl : normalizeImageDataUrl(rawDataUrl);
      if (revision !== imageRevision.current) return;
      const error = referenceSize(dataUrl);
      if (error) {
        setImageError(error);
        return;
      }

      const orientation = await getAspectRatio(dataUrl);
      if (revision !== imageRevision.current) return;
      setImage({ dataUrl, name: typeof source === 'string' ? undefined : source.name });
      setRatio(orientation);
    } catch {
      if (revision === imageRevision.current) setImageError('unreadable');
    } finally {
      if (revision === imageRevision.current) setReadingImage(false);
    }
  }, []);

  useEffect(() => {
    if (allowsImage && reference && reference.token !== lastReferenceToken.current) {
      lastReferenceToken.current = reference.token;
      void loadReference(reference.dataUrl);
    }
  }, [reference, allowsImage, loadReference]);

  function handleFile(event: ChangeEvent<HTMLInputElement>) {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = '';
    if (file && !generating) void loadReference(file);
  }

  function removeReference() {
    if (generating) return;
    imageRevision.current++;
    setImage(null);
    setImageError(null);
    setReadingImage(false);
  }

  const trimmedPrompt = prompt.trim();
  const promptLength = Array.from(trimmedPrompt).length;
  const seedText = seed.trim();
  const validSeed = !seedText || (/^\d+$/.test(seedText) && Number(seedText) <= MAX_SEED);
  const running = runtime.status === 'running';
  const starting = runtime.status === 'starting';
  const stopping = runtime.status === 'stopping';
  const canStop = running || starting;
  const mismatch = running && runtime.active_model_id !== selectedModelId;
  const canGenerate = running && !!spec && !mismatch && !generating && !exporting
    && (!allowsImage || !readingImage) && (!requiresImage || !!image)
    && promptLength > 0 && promptLength <= MAX_PROMPT && validSeed;
  const seconds = (count: number, fps: number) =>
    (count / fps).toLocaleString(language, { maximumFractionDigits: 2 });

  async function generate(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!canGenerate || request.current || exportPending.current) return;

    const controller = new AbortController();
    request.current = controller;
    setGenerating(true);
    setGenerationError(null);

    const body = {
      model: selectedModelId,
      prompt: trimmedPrompt,
      size,
      frames,
      ...(requestedFps !== undefined && { fps: requestedFps }),
      ...(allowsImage && image && { image: image.dataUrl }),
      ...(seedText && { seed: Number(seedText) }),
    };

    try {
      const response = await fetch(`${apiBaseUrl.replace(/\/+$/, '')}/videos/generations`, {
        method: 'POST',
        headers: buildAuthHeaders(apiKey),
        body: JSON.stringify(body),
        signal: controller.signal,
      });
      if (controller.signal.aborted) return;
      if (!response.ok) {
        const status = response.status;
        const key = status === 409 ? 'busy' : status === 503 ? 'unavailable' : 'failed';
        let detail: string | undefined;
        try {
          const err = await response.json();
          if (typeof err?.error?.message === 'string' && err.error.message.trim()) {
            detail = err.error.message.trim().slice(0, 512);
          }
        } catch {
          // Fall back to the localized summary when the error body is empty or non-JSON.
        }
        if (controller.signal.aborted) return;
        setGenerationError({ key, status, detail });
        return;
      }

      try {
        const payload = await response.json();
        if (controller.signal.aborted) return;
        const base64: unknown = payload?.data?.[0]?.b64_json;
        const {
          seed: usedSeed, frames: count, fps, width, height,
          source_frames: sourceFrames, source_fps: sourceFps, model,
        } = payload ?? {};
        if (typeof base64 !== 'string' || !base64.trim()
          || !Number.isInteger(usedSeed) || usedSeed < 0 || usedSeed > MAX_SEED
          || model !== selectedModelId
          || ![count, fps, width, height, sourceFrames, sourceFps].every((value) => Number.isInteger(value) && value > 0)) {
          setGenerationError({ key: 'invalid' });
          return;
        }
        const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
        const url = URL.createObjectURL(new Blob([bytes], { type: 'video/mp4' }));
        setVideo({ base64, url, seed: usedSeed, frames: count, fps, sourceFrames, sourceFps, model, width, height });
        setPlaybackError(false);
        setSavedPath('');
        setExportError(null);
      } catch {
        if (!controller.signal.aborted) setGenerationError({ key: 'invalid' });
      }
    } catch {
      if (!controller.signal.aborted) setGenerationError({ key: 'failed' });
    } finally {
      if (request.current === controller) {
        request.current = null;
        setGenerating(false);
      }
    }
  }

  async function exportVideo() {
    if (!video || exportPending.current || request.current) return;
    exportPending.current = true;
    setExporting(true);
    setSavedPath('');
    setExportError(null);
    try {
      setSavedPath(await onExport(video.base64));
    } catch (error) {
      setExportError(error instanceof Error ? error.message : typeof error === 'string' ? error : '');
    } finally {
      exportPending.current = false;
      setExporting(false);
    }
  }

  return (
    <section className="video-studio" aria-labelledby={`${id}-title`}>
      <header className="video-studio-heading">
        <Film size={22} aria-hidden="true" />
        <h2 id={`${id}-title`}>{t.title}</h2>
      </header>

      <div className="video-studio-grid">
        <form className="card video-studio-form" onSubmit={(event) => void generate(event)}>
          <div className="video-studio-field">
            <label htmlFor={`${id}-model`}>{t.model}</label>
            <select id={`${id}-model`} className="input" value={selectedModel?.id ?? ''}
              disabled={canStop || stopping || generating || modelOptions.length === 0}
              onChange={(event) => {
                setFpsChoice(null);
                onSelectModel(event.target.value);
              }}>
              {!selectedModel && <option value="" disabled>{t.modelUnavailable}</option>}
              {modelOptions.map((model) => (
                <option key={model.id} value={model.id}>
                  {model.name} · {model.recommended_gpu} · ~{model.vram_gb} GB VRAM
                </option>
              ))}
            </select>
            {selectedModel && <small className="video-studio-hint">
              {language === 'tr' ? selectedModel.description_tr : selectedModel.description_en}
            </small>}
            {spec === h3 && <small className="video-studio-hint">
              {language === 'tr'
                ? 'MiniMax H3 lisansı ABD, AB, Birleşik Krallık ve Güney Kore’yi kapsamıyor. Önce Colab bölgesini ve kullanım koşullarını kontrol et.'
                : 'The MiniMax H3 license excludes the US, EU, UK and South Korea. Check your Colab region and the license before use.'}
            </small>}
          </div>

          <div className="video-studio-field">
            <label htmlFor={`${id}-gpu`}>GPU</label>
            <select id={`${id}-gpu`} className="input" value={gpu} disabled={canStop || stopping || generating}
              onChange={(event) => {
                const next = event.target.value;
                if (isKnownGpu(next) && gpuFits(next)) onGpuChange({ gpu: next });
              }}>
              {GPU_SPECS.filter(({ id }) => id === gpu || gpuFits(id)).map((option) => (
                <option key={option.id} value={option.id} disabled={!gpuFits(option.id)}>
                  {option.id} · {option.vramGb} GB
                </option>
              ))}
            </select>
            {!canStop && !gpuFits(gpu) && <small role="alert" className="video-studio-invalid">
              {language === 'tr' ? 'Bu model için uygun bir GPU seç.' : 'Choose an eligible GPU for this model.'}
            </small>}
            {getGpuSpec(gpu).supportsHighMem && (
              <label><input type="checkbox" checked={highMem} disabled={canStop || stopping || generating}
                onChange={(event) => onGpuChange({ high_mem: event.target.checked })} />
                {language === 'tr' ? ' Yüksek RAM' : ' High RAM'}
              </label>
            )}
          </div>

          <div className="video-studio-service">
            <span role="status">
              {mismatch ? `${t.mismatch} · ${runtime.active_model_id ? modelName(runtime.active_model_id) : t.unknownModel}`
                : starting ? t.starting : stopping ? t.stopping : running ? t.modelLocked : t.offline}
            </span>
            {runtime.status === 'error' && runtime.error_message && <span role="alert">{runtime.error_message}</span>}
            {canStop && (
              <button type="button" className="btn btn-sm" onClick={() => {
                request.current?.abort();
                onStopService();
              }}>
                <Square size={14} aria-hidden="true" /> {t.stop}
              </button>
            )}
            {!canStop && !stopping && (
              <button type="button" className="btn btn-sm" onClick={onStartService} disabled={!spec || generating || !gpuFits(gpu)}>
                <Play size={14} aria-hidden="true" /> {t.start}
              </button>
            )}
          </div>

          <div className="video-studio-field">
            <label htmlFor={`${id}-prompt`}>{t.prompt}</label>
            <textarea id={`${id}-prompt`} className="textarea" value={prompt} rows={4}
              disabled={generating} onChange={(event) => setPrompt(event.target.value)} placeholder={t.placeholder}
              required aria-invalid={promptLength > MAX_PROMPT}
              aria-describedby={`${id}-prompt-count`} />
            <span className="video-studio-count" id={`${id}-prompt-count`} data-invalid={promptLength > MAX_PROMPT}>
              {promptLength} / {MAX_PROMPT}
            </span>
          </div>

          {allowsImage && (
            <fieldset className="video-studio-reference">
              <legend>{requiresImage ? t.requiredReference : t.reference}</legend>
              <input ref={fileInput} type="file" aria-label={t.upload} accept={IMAGE_TYPES.join(',')} hidden onChange={handleFile} />
              {image && (
                <div className="video-studio-reference-preview">
                  <img src={image.dataUrl} alt={image.name ?? t.studioImage} />
                  <span title={image.name ?? t.studioImage}>{image.name ?? t.studioImage}</span>
                </div>
              )}
              <div className="video-studio-actions">
                <button type="button" className="btn btn-sm" disabled={generating} onClick={() => fileInput.current?.click()}>
                  <Upload size={14} aria-hidden="true" /> {image ? t.replace : t.upload}
                </button>
                {(image || readingImage) && (
                  <button type="button" className="btn btn-sm btn-ghost" disabled={generating} onClick={removeReference}>
                    <X size={14} aria-hidden="true" /> {t.remove}
                  </button>
                )}
              </div>
              <small>{t.imageHint}</small>
              {readingImage && <small role="status">{t.reading}</small>}
              {imageError && <div className="service-error-box" role="alert">{t[imageError]}</div>}
            </fieldset>
          )}
          {spec?.reference === 'forbidden' && <small className="video-studio-hint">{t.forbiddenReference}</small>}

          <div className="video-studio-options">
            <div className="video-studio-field">
              <label htmlFor={`${id}-orientation`}>{t.orientation}</label>
              <select id={`${id}-orientation`} className="input" value={size} disabled={generating || sizes.length === 1}
                onChange={(event) => setRatio(sizes[event.target.selectedIndex].ratio)}>
                {sizes.map((option) => <option key={option.value} value={option.value}>{option[language]} · {option.value.replace('x', '×')}</option>)}
              </select>
            </div>
            <div className="video-studio-field">
              <label htmlFor={`${id}-duration`}>{t.duration}</label>
              <select id={`${id}-duration`} className="input" value={frames} disabled={generating || counts.length === 1} onChange={(event) => setWanFrames(Number(event.target.value))}>
                {counts.map((count) => {
                  const encodedFrames = Math.round(count * outputFps / nativeFps);
                  return <option key={count} value={count}>{seconds(encodedFrames, outputFps)} {t.secondUnit} · {count} {t.frameUnit} ({t.source.toLowerCase()})</option>;
                })}
              </select>
            </div>
            <div className="video-studio-field">
              <label htmlFor={`${id}-fps`}>{t.outputFps}</label>
              <select id={`${id}-fps`} className="input" value={requestedFps ?? ''} disabled={generating}
                aria-describedby={outputFps !== nativeFps ? `${id}-interpolation` : undefined}
                onChange={(event) => setFpsChoice(event.target.value
                  ? { model: selectedModelId, fps: Number(event.target.value) } : null)}>
                <option value="">{t.native} · {nativeFps} fps</option>
                {fpsOptions.map((fps) => (
                  <option key={fps} value={fps}>{fps} fps · {t.interpolated}</option>
                ))}
              </select>
            </div>
            <div className="video-studio-field">
              <label htmlFor={`${id}-seed`}>{t.seed}</label>
              <input id={`${id}-seed`} className="input" inputMode="numeric" value={seed} disabled={generating}
                onChange={(event) => setSeed(event.target.value)} placeholder={t.random}
                aria-invalid={!validSeed} aria-describedby={!validSeed ? `${id}-seed-error` : undefined} />
              {!validSeed && <small id={`${id}-seed-error`} className="video-studio-invalid">{t.seedError}</small>}
            </div>
            {outputFps !== nativeFps && <small id={`${id}-interpolation`} className="video-studio-hint video-studio-interpolation">{t.interpolationHint}</small>}
          </div>

          <button type="submit" className="btn btn-primary video-studio-generate" disabled={!canGenerate}>
            {generating ? <Loader2 size={16} className="spin" aria-hidden="true" /> : <Sparkles size={16} aria-hidden="true" />}
            {generating ? t.generating : t.generate}
          </button>
          {generationError && (
            <div className="service-error-box" role="alert">
              {t[generationError.key]}{generationError.status ? ` (HTTP ${generationError.status})` : ''}{generationError.detail ? ` — ${generationError.detail}` : ''}
            </div>
          )}
        </form>

        <div className="card video-studio-preview">
          <h3>{t.preview}</h3>
          <div className="video-studio-stage">
            {video ? (
              <video key={video.url} src={video.url} controls loop playsInline preload="metadata"
                aria-label={t.preview} onError={() => setPlaybackError(true)} />
            ) : (
              <div className="video-studio-empty">
                <Film size={34} strokeWidth={1.5} aria-hidden="true" />
                <span>{t.empty}</span>
              </div>
            )}
          </div>
          {generating && <progress aria-label={t.generating} />}
          {video && (
            <>
              <div className="video-studio-meta">
                <span>{modelName(video.model)}</span>
                <span>{video.width}×{video.height}</span>
                <span>{seconds(video.frames, video.fps)} {t.secondUnit} · {video.frames} {t.frameUnit} · {video.fps} fps{video.fps !== video.sourceFps && ` (${t.interpolated})`}</span>
                {video.fps !== video.sourceFps && <span>{t.source} · {video.sourceFrames} {t.frameUnit} · {video.sourceFps} fps</span>}
                <span>{t.seed} {video.seed}</span>
              </div>
              {playbackError && <div className="service-error-box" role="alert">{t.playback}</div>}
              <div className="video-studio-actions">
                <button type="button" className="btn" disabled={exporting || generating} onClick={() => void exportVideo()}>
                  <Download size={15} aria-hidden="true" /> {t.mp4}
                </button>
              </div>
              {exporting && <span role="status">{t.exporting}</span>}
              {savedPath && <div className="video-studio-path" role="status">{t.saved} <code>{savedPath}</code></div>}
              {exportError !== null && <div className="service-error-box" role="alert">{t.exportError} {exportError}</div>}
            </>
          )}
        </div>
      </div>
    </section>
  );
}
