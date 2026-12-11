import { describe, expect, it } from 'vitest';
import type { ModelEntry } from '../../types/api';
import {
  buildGpuOptions,
  getFallbackGpuButtons,
  parseEligibleGpus,
  pickGpuForModel,
} from '../gpu';

const sampleKrea: ModelEntry = {
  id: 'krea-2-turbo-uncensored',
  service: 'flux',
  name: 'Krea 2 Turbo',
  hf_repo: 'unsloth/Krea-2-Turbo',
  recommended_gpu: 'A100',
  vram_gb: 34,
  description_en: '',
  description_tr: '',
  supports_vision: false,
  supports_voice_clone: false,
  default_voice: null,
  requires_hf_token: false,
  custom_allowed: true,
  is_custom: false,
};

const sampleQwen27B: ModelEntry = {
  ...sampleKrea,
  id: 'qwen38-27b-heretic-ara',
  service: 'qwen_vl',
  name: 'Qwen3.8 27B',
  recommended_gpu: 'A100',
  vram_gb: 20,
};

describe('gpu helpers', () => {
  it('parses eligibleGpus from Colab usage raw_output JSON', () => {
    const raw =
      '{"currentBalance":2491.1, "eligibleGpus":["H100", "G4", "A100", "L4", "T4"]}';
    expect(parseEligibleGpus(raw)).toEqual(['H100', 'G4', 'A100', 'L4', 'T4']);
    expect(parseEligibleGpus('not json')).toBeNull();
    expect(parseEligibleGpus(null)).toBeNull();
  });

  it('builds VRAM-annotated GPU options filtered by eligibility', () => {
    const opts = buildGpuOptions('A100', sampleKrea, ['T4', 'L4', 'A100']);
    expect(opts.map((o) => o.value)).toEqual(['T4', 'L4', 'A100']);
    expect(opts.find((o) => o.value === 'A100')?.badge).toBe('40 GB ★');
    expect(opts.find((o) => o.value === 'T4')?.badge).toBe('16 GB !');
  });

  it('auto-upgrades GPU when switching to a model that exceeds current VRAM', () => {
    expect(pickGpuForModel('T4', sampleKrea, ['T4', 'L4', 'A100', 'H100', 'G4'])).toBe('A100');
    expect(pickGpuForModel('H100', sampleKrea, ['T4', 'L4', 'A100', 'H100', 'G4'])).toBeNull();
  });

  it('returns only VRAM-sufficient eligible fallback GPUs for 503 recovery', () => {
    const kreaFallbacks = getFallbackGpuButtons('A100', sampleKrea, [
      'H100',
      'G4',
      'A100',
      'L4',
      'T4',
    ]);
    expect(kreaFallbacks.map((g) => g.id)).toEqual(['H100', 'G4']);

    const qwenFallbacks = getFallbackGpuButtons('A100', sampleQwen27B, [
      'H100',
      'G4',
      'A100',
      'L4',
      'T4',
    ]);
    expect(qwenFallbacks.map((g) => g.id)).toEqual(['H100', 'G4', 'L4']);

    const excludingBusy = getFallbackGpuButtons(
      'A100',
      sampleQwen27B,
      ['H100', 'G4', 'A100', 'L4', 'T4'],
      ['H100']
    );
    expect(excludingBusy.map((g) => g.id)).toEqual(['G4', 'L4']);

    const optsWithBusy = buildGpuOptions(
      'L4',
      sampleQwen27B,
      ['H100', 'G4', 'A100', 'L4', 'T4'],
      ['A100']
    );
    expect(optsWithBusy.find((o) => o.value === 'A100')?.badge).toBe('40 GB · busy');
  });
});

describe('GPU select options fit the service card', () => {
  it('labels each option with the short GPU id so the narrow select never shows "NVIDIA …"', () => {
    const opts = buildGpuOptions('A100', undefined, null);
    expect(opts.map((o) => o.label)).toEqual(['T4', 'L4', 'A100', 'H100', 'G4']);
  });

  it('takes the busy suffix from the caller so it can be translated', () => {
    const opts = buildGpuOptions('L4', undefined, null, ['A100'], 'kullanımda');
    expect(opts.find((o) => o.value === 'A100')?.badge).toBe('40 GB · kullanımda');
  });
});
