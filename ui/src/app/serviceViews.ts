import type { InferenceServiceId, ServiceId } from '../types/api';
import type { ViewId } from './Sidebar';

export function assertNever(value: never, what = 'value'): never {
  throw new Error(`Unhandled ${what}: ${String(value)}`);
}

/**
 * Playground view that belongs to an inference service. Blender has none (it is driven through
 * the CLI and the skill), so its card must never navigate: callers get `null`.
 */
export function viewForService(service: ServiceId): ViewId | null {
  switch (service) {
    case 'qwen_vl':
      return 'chat';
    case 'flux':
      return 'flux';
    case 'video':
      return 'video';
    case 'tts_tr':
      return 'tts';
    case 'blender':
      return null;
    default:
      return assertNever(service, 'service');
  }
}

export function viewForInferenceService(service: InferenceServiceId): ViewId {
  return viewForService(service) ?? 'dashboard';
}
