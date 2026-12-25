import { describe, expect, it } from 'vitest';
import type { AppConfig } from '../../types/api';
import { applyConfigPatch, diffConfig } from '../configPatch';

function baseConfig(): AppConfig {
  return {
    api_port: 8765,
    api_key: 'sk-colab-old',
    auto_wake: true,
    close_to_tray: true,
    hf_token: null,
    use_drive_cache: false,
    drive_cache_path: '/content/drive/MyDrive/cache',
    daily_cu_limit: 10,
    session_cu_limit: null,
    language: 'en',
    tutorial_completed: false,
    completed_tour_sections: ['dashboard'],
    services: {
      qwen_vl: { selected_model_id: 'q', gpu: 'A100', high_mem: false, idle_timeout_minutes: 15, local_port: 7861, retry_gpus: [] },
      flux: { selected_model_id: 'f', gpu: 'A100', high_mem: false, idle_timeout_minutes: 15, local_port: 7862, retry_gpus: [] },
      tts_tr: { selected_model_id: 't', gpu: 'T4', high_mem: false, idle_timeout_minutes: 15, local_port: 7863, retry_gpus: [] },
      video: { selected_model_id: 'b', gpu: 'A100', high_mem: false, idle_timeout_minutes: 15, local_port: 7865, retry_gpus: [], mount_drive: null },
      blender: { selected_model_id: 'b', gpu: 'L4', high_mem: false, idle_timeout_minutes: 15, local_port: 7864, retry_gpus: ['T4'], mount_drive: null },
    },
    custom_models: [],
  };
}

describe('diffConfig', () => {
  it('returns an empty patch when nothing changed', () => {
    expect(diffConfig(baseConfig(), structuredClone(baseConfig()))).toEqual({});
  });

  it('includes only changed top-level fields, with null for cleared optionals', () => {
    const next = { ...baseConfig(), api_port: 9123, api_key: null, daily_cu_limit: null };
    expect(diffConfig(baseConfig(), next)).toEqual({
      api_port: 9123,
      api_key: null,
      daily_cu_limit: null,
    });
  });

  it('diffs services per service and per field', () => {
    const base = baseConfig();
    const next = structuredClone(base);
    next.services.flux.gpu = 'L4';
    next.services.flux.retry_gpus = ['T4'];
    expect(diffConfig(base, next)).toEqual({ services: { flux: { gpu: 'L4', retry_gpus: ['T4'] } } });
  });

  it('compares arrays and objects structurally regardless of key order', () => {
    const base = baseConfig();
    const next = structuredClone(base);
    const { qwen_vl } = next.services;
    next.services.qwen_vl = {
      retry_gpus: [...(qwen_vl.retry_gpus ?? [])],
      local_port: qwen_vl.local_port,
      idle_timeout_minutes: qwen_vl.idle_timeout_minutes,
      high_mem: qwen_vl.high_mem,
      gpu: qwen_vl.gpu,
      selected_model_id: qwen_vl.selected_model_id,
    };
    next.completed_tour_sections = ['dashboard'];
    expect(diffConfig(base, next)).toEqual({});
  });

  it('never sends fields that are missing from the edited copy', () => {
    const base = { ...baseConfig(), mcp_port: 8766 };
    const next = { ...baseConfig(), mcp_port: undefined };
    expect(diffConfig(base, next)).toEqual({});
  });
});

describe('applyConfigPatch', () => {
  it('keeps unpatched fields and merges services per field', () => {
    const current = { ...baseConfig(), custom_models: [{ id: 'm' } as AppConfig['custom_models'][number]] };
    const merged = applyConfigPatch(current, { language: 'tr', services: { flux: { gpu: 'L4' } } });
    expect(merged.language).toBe('tr');
    expect(merged.custom_models).toEqual(current.custom_models);
    expect(merged.services.flux).toEqual({ ...current.services.flux, gpu: 'L4' });
    expect(merged.services.qwen_vl).toEqual(current.services.qwen_vl);
    expect(current.language).toBe('en');
  });
});
