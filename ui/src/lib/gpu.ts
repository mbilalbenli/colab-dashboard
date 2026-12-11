import type { DarkSelectOption } from '../components/DarkSelect';
import type { GpuType, ModelEntry } from '../types/api';

export interface GpuSpec {
  id: GpuType;
  label: string;
  vramGb: number;
  supportsHighMem: boolean;
}

export const GPU_SPECS: readonly GpuSpec[] = [
  { id: 'T4', label: 'NVIDIA T4', vramGb: 16, supportsHighMem: true },
  { id: 'L4', label: 'NVIDIA L4', vramGb: 24, supportsHighMem: false },
  { id: 'A100', label: 'NVIDIA A100', vramGb: 40, supportsHighMem: true },
  { id: 'H100', label: 'NVIDIA H100', vramGb: 80, supportsHighMem: false },
  { id: 'G4', label: 'NVIDIA G4', vramGb: 96, supportsHighMem: false },
] as const;

const GPU_SPEC_MAP: Record<GpuType, GpuSpec> = {
  T4: GPU_SPECS[0],
  L4: GPU_SPECS[1],
  A100: GPU_SPECS[2],
  H100: GPU_SPECS[3],
  G4: GPU_SPECS[4],
};

export function getGpuSpec(gpu: GpuType): GpuSpec {
  return GPU_SPEC_MAP[gpu] ?? GPU_SPECS[0];
}

export function isKnownGpu(val: string): val is GpuType {
  return val === 'T4' || val === 'L4' || val === 'A100' || val === 'H100' || val === 'G4';
}

export function parseEligibleGpus(rawOutput: string | null | undefined): GpuType[] | null {
  if (!rawOutput) return null;
  try {
    const parsed = JSON.parse(rawOutput.trim()) as { eligibleGpus?: unknown };
    if (!Array.isArray(parsed.eligibleGpus)) return null;
    const gpus: GpuType[] = [];
    for (const item of parsed.eligibleGpus) {
      if (typeof item === 'string') {
        const upper = item.trim().toUpperCase();
        if (isKnownGpu(upper) && !gpus.includes(upper)) {
          gpus.push(upper);
        }
      }
    }
    return gpus.length > 0 ? gpus : null;
  } catch {
    return null;
  }
}

export function buildGpuOptions(
  currentGpu: GpuType,
  model: ModelEntry | undefined,
  eligibleGpus: GpuType[] | null,
  occupiedGpus: GpuType[] = [],
  busyLabel = 'busy'
): DarkSelectOption[] {
  const allowed = GPU_SPECS.filter((spec) => {
    if (spec.id === currentGpu) return true;
    if (!eligibleGpus || eligibleGpus.length === 0) return true;
    return eligibleGpus.includes(spec.id);
  });

  return allowed.map((spec) => {
    const isRecommended = model?.recommended_gpu === spec.id;
    const isInsufficient = model != null && spec.vramGb < model.vram_gb;
    const isOccupied = occupiedGpus.includes(spec.id);
    let badge = `${spec.vramGb} GB`;
    if (isOccupied) {
      badge = `${spec.vramGb} GB · ${busyLabel}`;
    } else if (isRecommended) {
      badge = `${spec.vramGb} GB ★`;
    } else if (isInsufficient) {
      badge = `${spec.vramGb} GB !`;
    }
    return {
      value: spec.id,
      // The short id ("A100") fits the narrow select beside its VRAM badge; the full
      // "NVIDIA A100" was cut to "NVIDIA …" on every card.
      label: spec.id,
      badge,
    };
  });
}

export function pickGpuForModel(
  currentGpu: GpuType,
  nextModel: ModelEntry,
  eligibleGpus: GpuType[] | null
): GpuType | null {
  const currentSpec = getGpuSpec(currentGpu);
  if (currentSpec.vramGb >= nextModel.vram_gb) {
    return null;
  }
  const canUse = (gpu: GpuType) =>
    !eligibleGpus || eligibleGpus.length === 0 || eligibleGpus.includes(gpu);

  if (canUse(nextModel.recommended_gpu)) {
    return nextModel.recommended_gpu;
  }
  const fitting = GPU_SPECS.find((s) => s.vramGb >= nextModel.vram_gb && canUse(s.id));
  return fitting ? fitting.id : nextModel.recommended_gpu;
}

export function getFallbackGpuButtons(
  currentGpu: GpuType,
  model: ModelEntry | undefined,
  eligibleGpus: GpuType[] | null,
  occupiedGpus: GpuType[] = []
): GpuSpec[] {
  const minVram = model?.vram_gb ?? 0;
  const currentVram = getGpuSpec(currentGpu).vramGb;
  const isAllowed = (spec: GpuSpec) => {
    if (spec.id === currentGpu) return false;
    if (occupiedGpus.includes(spec.id)) return false;
    if (spec.vramGb < minVram) return false;
    if (eligibleGpus && eligibleGpus.length > 0 && !eligibleGpus.includes(spec.id)) {
      return false;
    }
    return true;
  };

  const higherOrEqual = GPU_SPECS.filter((s) => s.vramGb >= currentVram && isAllowed(s));
  const smaller = GPU_SPECS.filter((s) => s.vramGb < currentVram && isAllowed(s)).reverse();
  return [...higherOrEqual, ...smaller].slice(0, 3);
}
