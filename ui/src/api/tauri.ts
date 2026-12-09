import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AppConfig,
  ChatThread,
  ColabAccountSummary,
  ColabSetupStatus,
  DashboardState,
  DiagnosticExport,
  DiagnosticFormat,
  DriveConnectionState,
  GpuType,
  ImageHistoryEntry,
  LogEntry,
  LogLevel,
  MachineInfo,
  MachinesSnapshot,
  McpCallRecord,
  McpConnectionInfo,
  ModelEntry,
  OAuthPendingInfo,
  SaveImageRequest,
  SavedDiagnosticFile,
  ServiceBootProgress,
  ServiceId,
  ServiceRuntimeState,
  UsageHistoryRange,
  UsageHistoryReport,
  UsageSnapshot,
  VmResources,
} from '../types/api';

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriEnv(): boolean {
  return typeof window !== 'undefined' && Boolean(window.__TAURI_INTERNALS__);
}

export async function openExternalUrl(url: string): Promise<void> {
  if (isTauriEnv()) {
    await invoke<void>('open_external_url', { url });
    return;
  }
  if (typeof window !== 'undefined' && typeof window.open === 'function') {
    window.open(url, '_blank', 'noopener,noreferrer');
  }
}

function defaultProgress(): ServiceBootProgress {
  return {
    stage: 'idle',
    stage_index: 0,
    stage_total: 8,
    percent: null,
    detail: null,
    last_log_line: null,
    updated_at: null,
  };
}

// ---------- Browser Preview Mock Store ----------
const MOCK_CATALOG: ModelEntry[] = [
  {
    id: 'huihui-qwen38-27b-abliterated',
    service: 'qwen_vl',
    name: 'Huihui Qwen3.8 27B (Abliterated)',
    hf_repo: 'huihui-ai/Huihui-Qwen3.8-27B-abliterated',
    recommended_gpu: 'A100',
    vram_gb: 20,
    description_en: 'Flagship abliterated 27B multimodal model (4-bit on A100, BF16 on H100).',
    description_tr: 'Amiral gemisi sansursuz 27B gorsel-dil modeli (A100 4-bit, H100 BF16).',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: true,
  },
  {
    id: 'qwen38-27b-heretic-ara',
    service: 'qwen_vl',
    name: 'Qwen3.8 27B (Heretic-ARA)',
    hf_repo: 'trohrbaugh/Qwen3.8-27B-heretic-ara',
    recommended_gpu: 'A100',
    vram_gb: 20,
    description_en: 'Adaptive refusal-ablated Qwen3.8 27B multimodal model for A100/H100.',
    description_tr: 'A100/H100 icin uyarlanmis ret-azaltmali Qwen3.8 27B gorsel-dil modeli.',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'huihui-qwen3-vl-32b-abliterated',
    service: 'qwen_vl',
    name: 'Huihui Qwen3-VL 32B (Abliterated)',
    hf_repo: 'huihui-ai/Huihui-Qwen3-VL-32B-Instruct-abliterated',
    recommended_gpu: 'A100',
    vram_gb: 24,
    description_en: 'High-capacity 32B uncensored vision-language model for A100/H100.',
    description_tr: 'A100/H100 icin yuksek kapasiteli 32B sansursuz gorsel-dil modeli.',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'qwen36-35b-a3b-text-abliterated',
    service: 'qwen_vl',
    name: 'Qwen3.6 35B-A3B Text-Only (Abliterated)',
    hf_repo: 'Bahushruth/Qwen3.6-35B-A3B-abliterated-v4',
    recommended_gpu: 'H100',
    vram_gb: 70,
    description_en: 'Uncensored 35B MoE text-only reasoning model for H100.',
    description_tr: 'H100 icin sansursuz 35B MoE salt-metin muhakeme modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'gemma-4-12b-it-uncensored',
    service: 'qwen_vl',
    name: 'Gemma 4 12B IT (Uncensored)',
    hf_repo: 'TrevorJS/gemma-4-12B-it-uncensored',
    recommended_gpu: 'L4',
    vram_gb: 10,
    description_en: 'Fast uncensored 12B multimodal Gemma 4 model for L4 GPUs.',
    description_tr: 'L4 GPU icin hizli ve sansursuz 12B Gemma 4 gorsel-dil modeli.',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'huihui-qwen3-vl-8b-abliterated',
    service: 'qwen_vl',
    name: 'Huihui Qwen3-VL 8B (Abliterated)',
    hf_repo: 'huihui-ai/Huihui-Qwen3-VL-8B-Instruct-abliterated',
    recommended_gpu: 'L4',
    vram_gb: 18,
    description_en: 'Balanced 8B uncensored vision-language model for L4/T4 GPUs.',
    description_tr: 'L4/T4 GPU icin dengeli 8B sansursuz gorsel-dil modeli.',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'gemma-4-e4b-ultra-uncensored',
    service: 'qwen_vl',
    name: 'Gemma 4 E4B (Ultra Uncensored Heretic)',
    hf_repo: 'llmfan46/gemma-4-E4B-it-ultra-uncensored-heretic',
    recommended_gpu: 'T4',
    vram_gb: 6,
    description_en: 'Lightweight uncensored Gemma 4 E4B multimodal model for T4 GPUs.',
    description_tr: 'T4 GPU icin hafif sansursuz Gemma 4 E4B gorsel-dil modeli.',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'huihui-qwen3-vl-4b-abliterated',
    service: 'qwen_vl',
    name: 'Huihui Qwen3-VL 4B (Abliterated)',
    hf_repo: 'huihui-ai/Huihui-Qwen3-VL-4B-Instruct-abliterated',
    recommended_gpu: 'T4',
    vram_gb: 6,
    description_en: 'Fast 4B uncensored vision-language model for T4 GPUs.',
    description_tr: 'T4 GPU icin hizli 4B sansursuz gorsel-dil modeli.',
    supports_vision: true,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'krea-2-turbo-uncensored',
    service: 'flux',
    name: 'Krea 2 Turbo (Uncensored + Refusal LoRA)',
    hf_repo: 'unsloth/Krea-2-Turbo',
    recommended_gpu: 'A100',
    vram_gb: 34,
    description_en: '8-step Krea-2-Turbo paired with TextFusion refusal-reduction LoRA for A100/H100.',
    description_tr: 'A100/H100 icin TextFusion ret-azaltma LoRA ile 8 adimli sansursuz Krea-2-Turbo.',
    supports_vision: false,
    supports_voice_clone: false,
    supports_image_reference: true,
    max_reference_images: 4,
    default_voice: null,
    default_lora: 'Quiho/Krea2_TextFusion_Refusal-Reduction_LoRA_v1.0_lora',
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: true,
  },
  {
    id: 'krea-2-turbo-bnb-4bit',
    service: 'flux',
    name: 'Krea 2 Turbo (4-bit NF4 + Refusal LoRA)',
    hf_repo: 'OzzyGT/Krea_2_Turbo_bnb_nf4',
    recommended_gpu: 'L4',
    vram_gb: 12,
    description_en: 'Pre-quantized 4-bit NF4 Krea-2-Turbo with refusal-reduction LoRA for L4/T4.',
    description_tr: 'L4/T4 icin ret-azaltma LoRA ile on-kuantize 4-bit NF4 Krea-2-Turbo.',
    supports_vision: false,
    supports_voice_clone: false,
    supports_image_reference: true,
    max_reference_images: 4,
    default_voice: null,
    default_lora: 'Quiho/Krea2_TextFusion_Refusal-Reduction_LoRA_v1.0_lora',
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'moss-image-sft',
    service: 'flux',
    name: 'MOSS-Image-SFT (Native Uncensored)',
    hf_repo: 'OpenMOSS-Team/MOSS-Image-SFT',
    recommended_gpu: 'L4',
    vram_gb: 16,
    description_en: 'Apache-2.0 natively uncensored image model without requiring external LoRAs.',
    description_tr: 'Harici LoRA gerektirmeyen Apache-2.0 dogal sansursuz gorsel modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'z-image-turbo',
    service: 'flux',
    name: 'Z-Image-Turbo (Fast 8-Step Photorealism)',
    hf_repo: 'Tongyi-MAI/Z-Image-Turbo',
    recommended_gpu: 'L4',
    vram_gb: 16,
    description_en: 'Fast 8-step Apache-2.0 photorealistic image generator for L4/A100.',
    description_tr: 'L4/A100 icin hizli 8 adimli Apache-2.0 fotogerçekci gorsel uretici.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'flux-2-dev-bnb-4bit',
    service: 'flux',
    name: 'FLUX.2-dev (4-bit NF4, Ungated)',
    hf_repo: 'diffusers/FLUX.2-dev-bnb-4bit',
    recommended_gpu: 'A100',
    vram_gb: 24,
    description_en: 'Pre-quantized 4-bit FLUX.2-dev with safety checker disabled.',
    description_tr: 'Guvenlik filtresi kapali on-kuantize 4-bit FLUX.2-dev.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'chroma1-hd',
    service: 'flux',
    name: 'Chroma1-HD (Apache-2.0 Uncensored)',
    hf_repo: 'lodestones/Chroma1-HD',
    recommended_gpu: 'A100',
    vram_gb: 28,
    description_en: 'Fully uncensored Apache-2.0 FLUX-family model with negative prompt support.',
    description_tr: 'Negatif istem destekli tamamen sansursuz Apache-2.0 FLUX ailesi modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'flux-2-klein-4b',
    service: 'flux',
    name: 'FLUX.2-klein-4B (Fast 4-Step)',
    hf_repo: 'black-forest-labs/FLUX.2-klein-4B',
    recommended_gpu: 'T4',
    vram_gb: 13,
    description_en: 'Lightweight 4-step FLUX.2 model for T4/L4 GPUs.',
    description_tr: 'T4/L4 GPU icin hafif 4 adimli FLUX.2 modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'flux-1-dev-bnb-4bit',
    service: 'flux',
    name: 'FLUX.1-dev (4-bit NF4 Legacy)',
    hf_repo: 'diffusers/FLUX.1-dev-bnb-4bit',
    recommended_gpu: 'T4',
    vram_gb: 12,
    description_en: 'Legacy 4-bit NF4 FLUX.1-dev fallback for T4 GPUs.',
    description_tr: 'T4 GPU icin klasik 4-bit NF4 FLUX.1-dev yedek modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: null,
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'chatterbox-multilingual-tr',
    service: 'tts_tr',
    name: 'Chatterbox Multilingual (Turkish + Voice Clone)',
    hf_repo: 'ResembleAI/chatterbox',
    recommended_gpu: 'T4',
    vram_gb: 4,
    description_en: 'MIT-licensed multilingual TTS with native Turkish prosody and voice cloning.',
    description_tr: 'MIT lisansli dogal Turkce tonlamali ve ses klonlamali TTS modeli.',
    supports_vision: false,
    supports_voice_clone: true,
    default_voice: 'default',
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'coqui-xtts-v2-tr',
    service: 'tts_tr',
    name: 'Coqui XTTS-v2 (Turkish)',
    hf_repo: 'coqui/XTTS-v2',
    recommended_gpu: 'T4',
    vram_gb: 4,
    description_en: 'Turkish speech synthesis with 6-second voice cloning.',
    description_tr: '6 saniyelik referans ses ile Turkce konusma.',
    supports_vision: false,
    supports_voice_clone: true,
    default_voice: 'Claribel Dervla',
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'f5-tts-turkish',
    service: 'tts_tr',
    name: 'F5-TTS Turkish',
    hf_repo: 'marduk-ra/F5-TTS-Turkish',
    recommended_gpu: 'T4',
    vram_gb: 4,
    description_en: 'Turkish zero-shot voice cloning model.',
    description_tr: 'Turkce ses klonlama modeli.',
    supports_vision: false,
    supports_voice_clone: true,
    default_voice: 'default',
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'mms-tts-tur',
    service: 'tts_tr',
    name: 'Meta MMS-TTS Turkish',
    hf_repo: 'facebook/mms-tts-tur',
    recommended_gpu: 'T4',
    vram_gb: 1,
    description_en: 'Lightweight Turkish neural TTS model.',
    description_tr: 'Hafif Turkce TTS modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: 'mms-tur',
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
  {
    id: 'piper-tr-dfki',
    service: 'tts_tr',
    name: 'Piper Turkish (dfki)',
    hf_repo: 'rhasspy/piper-voices',
    recommended_gpu: 'T4',
    vram_gb: 1,
    description_en: 'Real-time Turkish ONNX voice model.',
    description_tr: 'Gercek zamanli Turkce ONNX ses modeli.',
    supports_vision: false,
    supports_voice_clone: false,
    default_voice: 'tr_TR-dfki-medium',
    default_lora: null,
    requires_hf_token: false,
    custom_allowed: true,
    is_custom: false,
    is_default: false,
  },
];

let mockLogSeq = 2;
let mockAccountSeq = 3;
let mockPendingOAuth: OAuthPendingInfo | null = null;

function buildMockResources(gpu: GpuType, highMem: boolean): VmResources {
  switch (gpu) {
    case 'A100':
      return {
        gpu_name: 'NVIDIA A100-SXM4-80GB',
        gpu_model: 'NVIDIA A100-SXM4-80GB',
        vram_used_mb: 22528,
        vram_total_mb: 81920,
        vram_used_gb: 22.0,
        vram_total_gb: 80.0,
        ram_used_mb: 16384,
        ram_total_mb: highMem ? 171008 : 85504,
        ram_used_gb: 16.0,
        ram_total_gb: highMem ? 167.0 : 83.5,
        disk_used_gb: 42.5,
        disk_total_gb: 235.7,
        cpu_cores: 12,
      };
    case 'H100':
      return {
        gpu_name: 'NVIDIA H100 80GB HBM3',
        gpu_model: 'NVIDIA H100 80GB HBM3',
        vram_used_mb: 24576,
        vram_total_mb: 81920,
        vram_used_gb: 24.0,
        vram_total_gb: 80.0,
        ram_used_mb: 32768,
        ram_total_mb: 171008,
        ram_used_gb: 32.0,
        ram_total_gb: 167.0,
        disk_used_gb: 55.0,
        disk_total_gb: 235.7,
        cpu_cores: 26,
      };
    case 'G4':
      return {
        gpu_name: 'NVIDIA RTX PRO 6000 (G4)',
        gpu_model: 'NVIDIA RTX PRO 6000 (G4)',
        vram_used_mb: 24576,
        vram_total_mb: 98304,
        vram_used_gb: 24.0,
        vram_total_gb: 96.0,
        ram_used_mb: 32768,
        ram_total_mb: 171008,
        ram_used_gb: 32.0,
        ram_total_gb: 167.0,
        disk_used_gb: 55.0,
        disk_total_gb: 235.7,
        cpu_cores: 24,
      };
    case 'L4':
      return {
        gpu_name: 'NVIDIA L4',
        gpu_model: 'NVIDIA L4',
        vram_used_mb: 6144,
        vram_total_mb: 24576,
        vram_used_gb: 6.0,
        vram_total_gb: 24.0,
        ram_used_mb: 12288,
        ram_total_mb: highMem ? 108544 : 54272,
        ram_used_gb: 12.0,
        ram_total_gb: highMem ? 106.0 : 53.0,
        disk_used_gb: 42.0,
        disk_total_gb: 235.7,
        cpu_cores: 12,
      };
    case 'T4':
    default:
      return {
        gpu_name: 'NVIDIA Tesla T4',
        gpu_model: 'NVIDIA Tesla T4',
        vram_used_mb: 4096,
        vram_total_mb: 15360,
        vram_used_gb: 4.0,
        vram_total_gb: 15.0,
        ram_used_mb: 8192,
        ram_total_mb: highMem ? 26624 : 13312,
        ram_used_gb: 8.0,
        ram_total_gb: highMem ? 26.0 : 13.0,
        disk_used_gb: 38.4,
        disk_total_gb: 112.6,
        cpu_cores: highMem ? 4 : 2,
      };
  }
}

function makeMockUsage(accountId: string | null, balanceCu = 98.4, dailySpent = 1.6): UsageSnapshot {
  const now = new Date().toISOString();
  return {
    balance_cu: balanceCu,
    usage_rate_per_hour: 0.0,
    active_assignments: 0,
    daily_cu_spent: dailySpent,
    session_cu_spent: 0.0,
    daily_date: now.slice(0, 10),
    last_updated_at: now,
    last_refreshed_at: now,
    account_id: accountId,
    guardrail_triggered: false,
    guardrail_reason: null,
    raw_output: 'Mock Colab Usage',
  };
}

const mockState: {
  config: AppConfig;
  services: Record<ServiceId, ServiceRuntimeState>;
  usage: UsageSnapshot;
  drive: DriveConnectionState;
  accounts: ColabAccountSummary[];
  active_account_id: string | null;
  logs: LogEntry[];
} = {
  config: {
    api_port: 8765,
    api_key: null,
    auto_wake: true,
    close_to_tray: true,
    notifications_enabled: true,
    notification_sound: true,
    provision_retry_rounds: 12,
    provision_retry_cooldown_secs: 30,
    fast_gpu_fallback: true,
    hf_token: null,
    use_drive_cache: false,
    drive_cache_path: '/content/drive/MyDrive/colab-dashboard-cache',
    daily_cu_limit: 50,
    session_cu_limit: 20,
    language: 'tr',
    tutorial_completed: false,
    onboarding_dismissed: false,
    tutorial_sha: null,
    completed_tour_sections: [],
    mcp_enabled: true,
    mcp_port: 8766,
    mcp_require_approval: false,
    services: {
      qwen_vl: {
        selected_model_id: 'huihui-qwen38-27b-abliterated',
        gpu: 'A100',
        high_mem: false,
        idle_timeout_minutes: 15,
        local_port: 18001,
      },
      flux: {
        selected_model_id: 'krea-2-turbo-uncensored',
        gpu: 'A100',
        high_mem: false,
        idle_timeout_minutes: 10,
        local_port: 18002,
      },
      tts_tr: {
        selected_model_id: 'coqui-xtts-v2-tr',
        gpu: 'T4',
        high_mem: false,
        idle_timeout_minutes: 15,
        local_port: 18003,
      },
    },
    custom_models: [],
  },
  services: {
    qwen_vl: {
      service: 'qwen_vl',
      status: 'sleeping',
      session_name: 'colabdash-qwen_vl',
      active_model_id: null,
      fallback_from_model_id: null,
      local_port: 18001,
      started_at: null,
      last_activity_at: null,
      error_message: null,
      tunnel_connected: false,
      progress: defaultProgress(),
      resources: null,
    },
    flux: {
      service: 'flux',
      status: 'sleeping',
      session_name: 'colabdash-flux',
      active_model_id: null,
      fallback_from_model_id: null,
      local_port: 18002,
      started_at: null,
      last_activity_at: null,
      error_message: null,
      tunnel_connected: false,
      progress: defaultProgress(),
      resources: null,
    },
    tts_tr: {
      service: 'tts_tr',
      status: 'sleeping',
      session_name: 'colabdash-tts_tr',
      active_model_id: null,
      fallback_from_model_id: null,
      local_port: 18003,
      started_at: null,
      last_activity_at: null,
      error_message: null,
      tunnel_connected: false,
      progress: defaultProgress(),
      resources: null,
    },
  },
  usage: makeMockUsage('acc-mock-1', 98.4, 1.6),
  drive: {
    drive_status: 'disabled',
    drive_auth_url: null,
    drive_error: null,
    drive_cache_path: '/content/drive/MyDrive/colab-dashboard-cache',
    drive_account_email: 'primary@example.com',
    drive_used_gb: null,
    drive_total_gb: null,
    drive_cache_used_gb: null,
    drive_persistent_configured: false,
  },
  accounts: [
    {
      id: 'acc-mock-1',
      email: 'primary@example.com',
      label: 'Primary Mock Account',
      added_at: new Date().toISOString(),
      is_active: true,
      usage: makeMockUsage('acc-mock-1', 98.4, 1.6),
    },
    {
      id: 'acc-mock-2',
      email: 'backup@example.com',
      label: 'Backup Mock Account',
      added_at: new Date().toISOString(),
      is_active: false,
      usage: makeMockUsage('acc-mock-2', 45.0, 0.0),
    },
  ],
  active_account_id: 'acc-mock-1',
  logs: [
    {
      id: 1,
      timestamp: new Date().toISOString(),
      service: null,
      level: 'info',
      message: 'Browser preview mode active (window.__TAURI_INTERNALS__ not detected).',
    },
  ],
};

function pushMockLog(service: ServiceId | null, level: LogLevel, message: string) {
  mockState.logs.push({
    id: mockLogSeq++,
    timestamp: new Date().toISOString(),
    service,
    level,
    message,
  });
  if (mockState.logs.length > 500) mockState.logs.shift();
}

function recalcMockUsage() {
  const active = Object.values(mockState.services).filter(
    (s) => s.status === 'running' || s.status === 'starting'
  ).length;
  mockState.usage.active_assignments = active;
  mockState.usage.usage_rate_per_hour = Number((active * 1.96).toFixed(2));
}

function activeMockServices(): string[] {
  return Object.values(mockState.services)
    .filter((s) => s.status === 'running' || s.status === 'starting' || s.status === 'stopping')
    .map((s) => s.service);
}

function syncActiveMockAccountUsage() {
  if (!mockState.active_account_id) return;
  const active = mockState.accounts.find((a) => a.id === mockState.active_account_id);
  if (active) {
    active.usage = structuredClone(mockState.usage);
  }
}

function buildMockDashboard(): DashboardState {
  const port = mockState.config.api_port;
  return {
    config: structuredClone(mockState.config),
    services: structuredClone(mockState.services),
    usage: structuredClone(mockState.usage),
    catalog: [...MOCK_CATALOG, ...mockState.config.custom_models],
    api_base_url: `http://127.0.0.1:${port}/v1`,
    openai_base_url: `http://127.0.0.1:${port}/openai/v1`,
    anthropic_base_url: `http://127.0.0.1:${port}/anthropic`,
    drive_status: mockState.drive.drive_status,
    drive_auth_url: mockState.drive.drive_auth_url,
    drive_error: mockState.drive.drive_error,
    drive_cache_path: mockState.drive.drive_cache_path,
    drive_account_email: mockState.drive.drive_account_email ?? null,
    drive_used_gb: mockState.drive.drive_used_gb ?? null,
    drive_total_gb: mockState.drive.drive_total_gb ?? null,
    drive_cache_used_gb: mockState.drive.drive_cache_used_gb ?? null,
    drive_persistent_configured: mockState.drive.drive_persistent_configured ?? false,
    accounts: structuredClone(mockState.accounts),
    active_account_id: mockState.active_account_id,
  };
}

// ---------- Typed Tauri v2 Command Wrappers ----------
export async function getDashboardState(): Promise<DashboardState> {
  if (!isTauriEnv()) return buildMockDashboard();
  return invoke<DashboardState>('get_dashboard_state');
}

export async function getConfig(): Promise<AppConfig> {
  if (!isTauriEnv()) return structuredClone(mockState.config);
  return invoke<AppConfig>('get_config');
}

export async function saveConfig(config: AppConfig): Promise<AppConfig> {
  if (!isTauriEnv()) {
    const prevUseDrive = mockState.config.use_drive_cache;
    mockState.config = structuredClone(config);
    mockState.drive.drive_cache_path = mockState.config.drive_cache_path;
    if (!mockState.config.use_drive_cache) {
      mockState.drive.drive_status = 'disabled';
      mockState.drive.drive_auth_url = null;
      mockState.drive.drive_error = null;
    } else if (
      !prevUseDrive ||
      mockState.drive.drive_status === 'disabled' ||
      mockState.drive.drive_status === 'error'
    ) {
      mockState.drive.drive_status = 'configured';
      mockState.drive.drive_auth_url = null;
      mockState.drive.drive_error = null;
    }
    pushMockLog(null, 'info', 'Configuration saved (mock).');
    return structuredClone(mockState.config);
  }
  return invoke<AppConfig>('save_config', { config });
}

export async function checkColabSetup(): Promise<ColabSetupStatus> {
  if (!isTauriEnv()) {
    return {
      cli_found: true,
      cli_path: '/usr/local/bin/colab',
      cli_version: 'google-colab-cli 0.8.0 (mock)',
      authenticated: true,
      error: null,
      accounts_count: mockState.accounts.length,
      use_drive_cache: mockState.config.use_drive_cache,
      drive_status: mockState.drive.drive_status,
      drive_cache_path: mockState.config.drive_cache_path,
      onboarding_dismissed: Boolean(mockState.config.onboarding_dismissed),
    };
  }
  return invoke<ColabSetupStatus>('check_colab_setup');
}

export async function refreshUsage(): Promise<UsageSnapshot> {
  if (!isTauriEnv()) {
    recalcMockUsage();
    const now = new Date().toISOString();
    mockState.usage.last_updated_at = now;
    mockState.usage.last_refreshed_at = now;
    mockState.usage.account_id = mockState.active_account_id;
    syncActiveMockAccountUsage();
    return structuredClone(mockState.usage);
  }
  return invoke<UsageSnapshot>('refresh_usage');
}

export async function connectDrive(): Promise<DriveConnectionState> {
  if (!isTauriEnv()) {
    if (!mockState.config.use_drive_cache) {
      mockState.config.use_drive_cache = true;
    }
    const active = activeMockServices();
    if (active.length === 0) {
      mockState.drive = {
        drive_status: 'configured',
        drive_auth_url: null,
        drive_error: null,
        drive_cache_path: mockState.config.drive_cache_path,
      };
      pushMockLog(null, 'info', 'Google Drive cache configured (mock).');
      return structuredClone(mockState.drive);
    }
    mockState.drive = {
      drive_status: 'auth_required',
      drive_auth_url: 'https://accounts.google.com/o/oauth2/auth?mock_drive=1',
      drive_error: null,
      drive_cache_path: mockState.config.drive_cache_path,
    };
    pushMockLog(null, 'info', 'Google Drive authorization required (mock).');
    return structuredClone(mockState.drive);
  }
  return invoke<DriveConnectionState>('connect_drive');
}

export async function confirmDriveAuth(): Promise<DriveConnectionState> {
  if (!isTauriEnv()) {
    if (mockState.drive.drive_status !== 'auth_required') {
      throw new Error('No Google Drive authorization is currently pending.');
    }
    mockState.drive = {
      drive_status: 'mounted',
      drive_auth_url: null,
      drive_error: null,
      drive_cache_path: mockState.config.drive_cache_path,
    };
    pushMockLog(null, 'info', 'Google Drive mounted (mock).');
    return structuredClone(mockState.drive);
  }
  return invoke<DriveConnectionState>('confirm_drive_auth');
}

export async function listAccounts(): Promise<ColabAccountSummary[]> {
  if (!isTauriEnv()) return structuredClone(mockState.accounts);
  return invoke<ColabAccountSummary[]>('list_accounts');
}

export async function startAddAccount(): Promise<OAuthPendingInfo> {
  if (!isTauriEnv()) {
    const state = `mock-oauth-${Date.now().toString(36)}`;
    mockPendingOAuth = {
      auth_url: `https://accounts.google.com/o/oauth2/v2/auth?client_id=mock&redirect_uri=http%3A%2F%2F127.0.0.1%3A43210%2Fcallback&state=${state}`,
      state,
      redirect_uri: 'http://127.0.0.1:43210/callback',
    };
    return structuredClone(mockPendingOAuth);
  }
  return invoke<OAuthPendingInfo>('start_add_account');
}

export async function completeAddAccount(
  codeOrRedirect?: string | null
): Promise<ColabAccountSummary> {
  if (!isTauriEnv()) {
    if (!mockPendingOAuth) {
      throw new Error('No OAuth account flow is currently pending.');
    }
    if (codeOrRedirect && codeOrRedirect.includes('error=')) {
      throw new Error('OAuth error returned in redirect URL.');
    }
    const seq = mockAccountSeq++;
    const id = `acc-mock-${seq}`;
    const isFirst = mockState.accounts.length === 0;
    const usage = makeMockUsage(id, 100.0, 0.0);
    const created: ColabAccountSummary = {
      id,
      email: `user${seq}@example.com`,
      label: `Account ${seq}`,
      added_at: new Date().toISOString(),
      is_active: isFirst,
      reauth_required: false,
      usage,
    };
    mockState.accounts.push(created);
    if (isFirst) {
      mockState.active_account_id = id;
      mockState.usage = structuredClone(usage);
    }
    mockPendingOAuth = null;
    pushMockLog(null, 'info', `Added account ${created.email} (mock).`);
    return structuredClone(created);
  }
  return invoke<ColabAccountSummary>('complete_add_account', {
    codeOrRedirect: codeOrRedirect ?? null,
  });
}

export async function cancelAddAccount(): Promise<void> {
  if (!isTauriEnv()) {
    mockPendingOAuth = null;
    return;
  }
  await invoke<void>('cancel_add_account');
}

export async function importCliAccount(): Promise<ColabAccountSummary> {
  if (!isTauriEnv()) {
    const existing = mockState.accounts.find((a) => a.email === 'cli-imported@example.com');
    if (existing) return structuredClone(existing);
    const id = `acc-cli-${mockAccountSeq++}`;
    const isFirst = mockState.accounts.length === 0;
    const usage = makeMockUsage(id, 75.5, 0.5);
    const created: ColabAccountSummary = {
      id,
      email: 'cli-imported@example.com',
      label: 'CLI Imported',
      added_at: new Date().toISOString(),
      is_active: isFirst,
      usage,
    };
    mockState.accounts.push(created);
    if (isFirst) {
      mockState.active_account_id = id;
      mockState.usage = structuredClone(usage);
    }
    pushMockLog(null, 'info', 'Imported CLI account cli-imported@example.com (mock).');
    return structuredClone(created);
  }
  return invoke<ColabAccountSummary>('import_cli_account');
}

export async function removeAccount(accountId: string): Promise<void> {
  if (!isTauriEnv()) {
    const idx = mockState.accounts.findIndex((a) => a.id === accountId);
    if (idx < 0) {
      throw new Error(`Account \`${accountId}\` not found.`);
    }
    const target = mockState.accounts[idx];
    const active = activeMockServices();
    if (target.is_active && active.length > 0) {
      throw new Error(
        `Cannot remove the active account while services are active (${active.join(', ')}). Stop active services first.`
      );
    }
    mockState.accounts.splice(idx, 1);
    if (target.is_active) {
      const next = mockState.accounts[0] ?? null;
      if (next) {
        next.is_active = true;
        mockState.active_account_id = next.id;
        mockState.usage = structuredClone(next.usage ?? makeMockUsage(next.id, 0, 0));
      } else {
        mockState.active_account_id = null;
        mockState.usage = makeMockUsage(null, 0, 0);
        mockState.usage.balance_cu = null;
      }
    }
    pushMockLog(null, 'info', `Removed account ${target.email} (mock).`);
    return;
  }
  await invoke<void>('remove_account', { accountId });
}

export async function switchAccount(accountId: string): Promise<void> {
  if (!isTauriEnv()) {
    const target = mockState.accounts.find((a) => a.id === accountId);
    if (!target) {
      throw new Error(`Account \`${accountId}\` not found.`);
    }
    if (mockState.active_account_id === accountId) return;
    const active = activeMockServices();
    if (active.length > 0) {
      throw new Error(
        `Cannot switch accounts while services are active (${active.join(', ')}). Stop active services first.`
      );
    }
    for (const acc of mockState.accounts) {
      acc.is_active = acc.id === accountId;
    }
    mockState.active_account_id = accountId;
    mockState.drive = {
      drive_status: 'disabled',
      drive_auth_url: null,
      drive_error: null,
      drive_cache_path: mockState.config.drive_cache_path,
    };
    mockState.usage = structuredClone(target.usage ?? makeMockUsage(accountId, 0, 0));
    pushMockLog(null, 'info', `Switched active account to ${target.email} (mock).`);
    return;
  }
  await invoke<void>('switch_account', { accountId });
}

export async function switchAccountWithStop(accountId: string): Promise<DashboardState> {
  if (!isTauriEnv()) {
    await killAllVms();
    await switchAccount(accountId);
    return getDashboardState();
  }
  return invoke<DashboardState>('switch_account_with_stop', { accountId });
}

export async function refreshAllAccountsUsage(): Promise<ColabAccountSummary[]> {
  if (!isTauriEnv()) {
    const now = new Date().toISOString();
    for (const acc of mockState.accounts) {
      const base = acc.usage ?? makeMockUsage(acc.id, 50.0, 0.0);
      acc.usage = {
        ...base,
        last_updated_at: now,
        last_refreshed_at: now,
        account_id: acc.id,
      };
      if (acc.id === mockState.active_account_id) {
        mockState.usage = structuredClone(acc.usage);
      }
    }
    return structuredClone(mockState.accounts);
  }
  return invoke<ColabAccountSummary[]>('refresh_all_accounts_usage');
}

export async function startService(service: ServiceId): Promise<DashboardState> {
  if (!isTauriEnv()) {
    const cfg = mockState.config.services[service];
    mockState.services[service] = {
      ...mockState.services[service],
      status: 'starting',
      active_model_id: cfg.selected_model_id,
      session_name: `colabdash-${service}`,
      error_message: null,
      tunnel_connected: false,
      progress: {
        stage: 'provisioning_vm',
        stage_index: 1,
        stage_total: 8,
        percent: 12,
        detail: `Allocating ${cfg.gpu}`,
        last_log_line: `colab new -s colabdash-${service} --gpu ${cfg.gpu}`,
        updated_at: new Date().toISOString(),
      },
    };
    recalcMockUsage();
    if (mockState.config.use_drive_cache && mockState.drive.drive_status !== 'mounted') {
      mockState.drive = {
        drive_status: 'mounting',
        drive_auth_url: null,
        drive_error: null,
        drive_cache_path: mockState.config.drive_cache_path,
      };
    }
    pushMockLog(service, 'info', `Provisioning Colab ${cfg.gpu} session for ${cfg.selected_model_id}`);
    setTimeout(() => {
      if (mockState.services[service].status !== 'starting') return;
      if (mockState.config.use_drive_cache) {
        mockState.drive = {
          drive_status: 'mounted',
          drive_auth_url: null,
          drive_error: null,
          drive_cache_path: mockState.config.drive_cache_path,
        };
      }
      mockState.services[service].progress = {
        stage: 'downloading_model',
        stage_index: 5,
        stage_total: 8,
        percent: 62,
        detail: 'model-00002-of-00003.safetensors',
        last_log_line: 'Downloading weights: 62%',
        updated_at: new Date().toISOString(),
      };
      pushMockLog(service, 'info', 'Downloading weights: 62%');
    }, 700);
    setTimeout(() => {
      if (mockState.services[service].status !== 'starting') return;
      const now = new Date().toISOString();
      mockState.services[service] = {
        ...mockState.services[service],
        status: 'running',
        started_at: now,
        last_activity_at: now,
        tunnel_connected: true,
        resources: buildMockResources(cfg.gpu, cfg.high_mem),
        progress: {
          stage: 'ready',
          stage_index: 8,
          stage_total: 8,
          percent: 100,
          detail: null,
          last_log_line: `Ready on 127.0.0.1:${cfg.local_port}`,
          updated_at: now,
        },
      };
      recalcMockUsage();
      pushMockLog(service, 'info', `Service ${service} ready on 127.0.0.1:${cfg.local_port}`);
    }, 1600);
    return buildMockDashboard();
  }
  return invoke<DashboardState>('start_service', { service });
}

export async function startServiceWithOptions(
  service: ServiceId,
  options?: {
    modelId?: string | null;
    gpu?: import('../types/api').GpuType | null;
    highMem?: boolean | null;
  }
): Promise<ServiceRuntimeState> {
  if (!isTauriEnv()) {
    const cfg = mockState.config.services[service];
    const targetModel = options?.modelId ?? cfg.selected_model_id;
    const targetGpu = options?.gpu ?? cfg.gpu;
    await startService(service);
    mockState.services[service] = {
      ...mockState.services[service],
      active_model_id: targetModel,
      progress: {
        ...mockState.services[service].progress!,
        detail: `Allocating ${targetGpu}`,
      },
    };
    return structuredClone(mockState.services[service]);
  }
  return invoke<ServiceRuntimeState>('start_service_with_options', {
    service,
    modelId: options?.modelId ?? null,
    gpu: options?.gpu ?? null,
    highMem: options?.highMem ?? null,
  });
}

export async function stopService(service: ServiceId): Promise<DashboardState> {
  if (!isTauriEnv()) {
    mockState.services[service] = {
      ...mockState.services[service],
      status: 'sleeping',
      active_model_id: null,
      started_at: null,
      last_activity_at: null,
      error_message: null,
      tunnel_connected: false,
      resources: null,
      progress: defaultProgress(),
    };
    recalcMockUsage();
    if (activeMockServices().length === 0) {
      mockState.drive = {
        drive_status: mockState.config.use_drive_cache ? 'configured' : 'disabled',
        drive_auth_url: null,
        drive_error: null,
        drive_cache_path: mockState.config.drive_cache_path,
      };
    }
    pushMockLog(service, 'warn', `Stopped Colab session colabdash-${service}`);
    return buildMockDashboard();
  }
  return invoke<DashboardState>('stop_service', { service });
}

export async function stopServices(services: ServiceId[]): Promise<DashboardState> {
  if (!isTauriEnv()) {
    for (const service of services) {
      if (!mockState.services[service]) continue;
      mockState.services[service] = {
        ...mockState.services[service],
        status: 'sleeping',
        active_model_id: null,
        started_at: null,
        last_activity_at: null,
        error_message: null,
        tunnel_connected: false,
        resources: null,
        progress: defaultProgress(),
      };
      pushMockLog(service, 'warn', `Stopped Colab session colabdash-${service}`);
    }
    recalcMockUsage();
    if (activeMockServices().length === 0) {
      mockState.drive = {
        drive_status: mockState.config.use_drive_cache ? 'configured' : 'disabled',
        drive_auth_url: null,
        drive_error: null,
        drive_cache_path: mockState.config.drive_cache_path,
      };
    }
    return buildMockDashboard();
  }
  return invoke<DashboardState>('stop_services', { services });
}

export async function killAllVms(): Promise<DashboardState> {
  if (!isTauriEnv()) {
    (['qwen_vl', 'flux', 'tts_tr'] as ServiceId[]).forEach((id) => {
      mockState.services[id].status = 'sleeping';
      mockState.services[id].active_model_id = null;
      mockState.services[id].started_at = null;
      mockState.services[id].last_activity_at = null;
      mockState.services[id].tunnel_connected = false;
      mockState.services[id].error_message = null;
      mockState.services[id].resources = null;
      mockState.services[id].progress = defaultProgress();
    });
    mockState.drive = {
      drive_status: mockState.config.use_drive_cache ? 'configured' : 'disabled',
      drive_auth_url: null,
      drive_error: null,
      drive_cache_path: mockState.config.drive_cache_path,
    };
    recalcMockUsage();
    pushMockLog(null, 'warn', 'Stopped all active Colab VMs.');
    return buildMockDashboard();
  }
  return invoke<DashboardState>('kill_all_vms');
}

export async function getLogs(service?: ServiceId | null, limit = 300): Promise<LogEntry[]> {
  if (!isTauriEnv()) {
    const filtered = service
      ? mockState.logs.filter((l) => l.service === service)
      : mockState.logs;
    return filtered.slice(-limit);
  }
  return invoke<LogEntry[]>('get_logs', { service: service ?? null, limit });
}

export async function clearLogs(service?: ServiceId | null): Promise<void> {
  if (!isTauriEnv()) {
    mockState.logs = service
      ? mockState.logs.filter((l) => l.service !== service)
      : [];
    return;
  }
  await invoke<void>('clear_logs', { service: service ?? null });
}

export async function addCustomModel(model: ModelEntry): Promise<ModelEntry[]> {
  if (!isTauriEnv()) {
    mockState.config.custom_models.push({ ...model, is_custom: true });
    pushMockLog(null, 'info', `Added custom model: ${model.hf_repo}`);
    return [...MOCK_CATALOG, ...mockState.config.custom_models];
  }
  return invoke<ModelEntry[]>('add_custom_model', { model });
}

export async function removeCustomModel(modelId: string): Promise<ModelEntry[]> {
  if (!isTauriEnv()) {
    mockState.config.custom_models = mockState.config.custom_models.filter((m) => m.id !== modelId);
    pushMockLog(null, 'info', `Removed custom model: ${modelId}`);
    return [...MOCK_CATALOG, ...mockState.config.custom_models];
  }
  return invoke<ModelEntry[]>('remove_custom_model', { modelId });
}

export async function completeTutorial(): Promise<AppConfig> {
  if (!isTauriEnv()) {
    mockState.config.tutorial_completed = true;
    return structuredClone(mockState.config);
  }
  return invoke<AppConfig>('complete_tutorial');
}

export async function dismissOnboarding(dismissed = true): Promise<AppConfig> {
  if (!isTauriEnv()) {
    mockState.config.onboarding_dismissed = dismissed;
    return structuredClone(mockState.config);
  }
  return invoke<AppConfig>('dismiss_onboarding', { dismissed });
}

export async function syncTutorialSha(sha: string): Promise<AppConfig> {
  if (!isTauriEnv()) {
    if (mockState.config.tutorial_sha !== sha) {
      mockState.config.tutorial_sha = sha;
      mockState.config.completed_tour_sections = [];
      mockState.config.tutorial_completed = false;
    }
    return structuredClone(mockState.config);
  }
  return invoke<AppConfig>('sync_tutorial_sha', { sha });
}

export async function completeTourSection(section: string, sha: string): Promise<AppConfig> {
  if (!isTauriEnv()) {
    const cur = mockState.config.completed_tour_sections ?? [];
    if (!cur.includes(section)) cur.push(section);
    mockState.config.completed_tour_sections = cur;
    mockState.config.tutorial_sha = sha;
    return structuredClone(mockState.config);
  }
  return invoke<AppConfig>('complete_tour_section', { section, sha });
}

export async function resetTutorials(sha: string): Promise<AppConfig> {
  if (!isTauriEnv()) {
    mockState.config.completed_tour_sections = [];
    mockState.config.tutorial_completed = false;
    mockState.config.tutorial_sha = sha;
    return structuredClone(mockState.config);
  }
  return invoke<AppConfig>('reset_tutorials', { sha });
}

export async function exportDiagnostics(
  format: DiagnosticFormat,
  service?: ServiceId | null
): Promise<DiagnosticExport> {
  if (!isTauriEnv()) {
    const ext = format === 'markdown' ? 'md' : format;
    const lines = mockState.logs
      .filter((l) => !service || l.service === service)
      .map((l) => `[${l.timestamp}] [${l.level}] [${l.service ?? 'system'}] ${l.message}`)
      .join('\n');
    const content =
      format === 'json'
        ? JSON.stringify({ services: mockState.services, logs: mockState.logs }, null, 2)
        : format === 'markdown'
        ? `### Colab Dashboard Diagnostics (Mock)\n\n\`\`\`log\n${lines}\n\`\`\`\n`
        : lines;
    return {
      filename: `colab-dashboard-diagnostics.${ext}`,
      content,
      redacted_count: 0,
    };
  }
  return invoke<DiagnosticExport>('export_diagnostics', {
    format,
    service: service ?? null,
  });
}

export async function saveDiagnosticsFile(
  format: DiagnosticFormat,
  service?: ServiceId | null
): Promise<SavedDiagnosticFile> {
  if (!isTauriEnv()) {
    const exp = await exportDiagnostics(format, service);
    return {
      path: `<DOWNLOADS>/${exp.filename}`,
      filename: exp.filename,
      redacted_count: exp.redacted_count,
    };
  }
  return invoke<SavedDiagnosticFile>('save_diagnostics_file', {
    format,
    service: service ?? null,
  });
}

export async function getCatalog(): Promise<ModelEntry[]> {
  if (!isTauriEnv()) {
    return [...MOCK_CATALOG, ...mockState.config.custom_models];
  }
  return invoke<ModelEntry[]>('get_catalog');
}

// ---------- Multi-Chat Persistence IPC (with localStorage fallback in preview) ----------
const MOCK_CHATS_STORAGE_KEY = 'colab_dashboard_mock_chats_v1';

function loadMockChats(): ChatThread[] {
  try {
    const raw = localStorage.getItem(MOCK_CHATS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) return parsed;
    }
  } catch {
    // ignore
  }
  return [];
}

function persistMockChats(chats: ChatThread[]) {
  try {
    localStorage.setItem(MOCK_CHATS_STORAGE_KEY, JSON.stringify(chats));
  } catch {
    // ignore
  }
}

export async function listChats(): Promise<ChatThread[]> {
  if (!isTauriEnv()) return loadMockChats();
  return invoke<ChatThread[]>('list_chats');
}

export async function createChat(params?: {
  title?: string | null;
  modelId?: string | null;
  systemPrompt?: string | null;
}): Promise<ChatThread> {
  if (!isTauriEnv()) {
    const now = new Date().toISOString();
    const thread: ChatThread = {
      id: `chat-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
      title: params?.title?.trim() || 'Yeni Sohbet',
      model_id: params?.modelId ?? null,
      system_prompt: params?.systemPrompt ?? '',
      created_at: now,
      updated_at: now,
      messages: [],
    };
    const chats = [thread, ...loadMockChats()];
    persistMockChats(chats);
    return thread;
  }
  return invoke<ChatThread>('create_chat', {
    title: params?.title ?? null,
    modelId: params?.modelId ?? null,
    systemPrompt: params?.systemPrompt ?? null,
  });
}

export async function saveChat(chat: ChatThread): Promise<ChatThread> {
  if (!isTauriEnv()) {
    const updated = { ...chat, updated_at: new Date().toISOString() };
    const chats = loadMockChats();
    const idx = chats.findIndex((c) => c.id === updated.id);
    if (idx >= 0) chats[idx] = updated;
    else chats.unshift(updated);
    persistMockChats(chats);
    return updated;
  }
  return invoke<ChatThread>('save_chat', { chat });
}

export async function renameChat(chatId: string, title: string): Promise<ChatThread> {
  if (!isTauriEnv()) {
    const chats = loadMockChats();
    const found = chats.find((c) => c.id === chatId);
    if (!found) throw new Error('Chat not found');
    found.title = title.trim() || found.title;
    found.updated_at = new Date().toISOString();
    persistMockChats(chats);
    return structuredClone(found);
  }
  return invoke<ChatThread>('rename_chat', { chatId, title });
}

export async function deleteChat(chatId: string): Promise<ChatThread[]> {
  if (!isTauriEnv()) {
    const next = loadMockChats().filter((c) => c.id !== chatId);
    persistMockChats(next);
    return next;
  }
  return invoke<ChatThread[]>('delete_chat', { chatId });
}

// ---------- MCP Audit & Approval IPC ----------
let mockMcpCalls: McpCallRecord[] = [
  {
    id: 'mcp-mock-1',
    timestamp: new Date().toISOString(),
    client_name: 'antigravity-preview',
    tool_name: 'colab_status',
    target_service: null,
    model_id: null,
    gpu: null,
    status: 'completed',
    arguments_preview: '{}',
    result_preview: '{"active_vms":0,"balance_cu":98.4}',
    error: null,
    duration_ms: 42,
    replay_recipe: null,
  },
];

export async function getMcpActivity(limit = 100): Promise<McpCallRecord[]> {
  if (!isTauriEnv()) return mockMcpCalls.slice(0, limit);
  return invoke<McpCallRecord[]>('get_mcp_activity', { limit });
}

export async function clearMcpActivity(): Promise<void> {
  if (!isTauriEnv()) {
    mockMcpCalls = [];
    return;
  }
  await invoke<void>('clear_mcp_activity');
}

export async function approveMcpCall(callId: string): Promise<McpCallRecord> {
  if (!isTauriEnv()) {
    const found = mockMcpCalls.find((c) => c.id === callId);
    if (!found) throw new Error('Call not found');
    found.status = 'completed';
    return structuredClone(found);
  }
  return invoke<McpCallRecord>('approve_mcp_call', { callId });
}

export async function rejectMcpCall(
  callId: string,
  reason?: string | null
): Promise<McpCallRecord> {
  if (!isTauriEnv()) {
    const found = mockMcpCalls.find((c) => c.id === callId);
    if (!found) throw new Error('Call not found');
    found.status = 'rejected';
    found.error = reason ?? 'Rejected by user';
    return structuredClone(found);
  }
  return invoke<McpCallRecord>('reject_mcp_call', {
    callId,
    reason: reason ?? null,
  });
}

export async function getMcpConnectionInfo(): Promise<McpConnectionInfo> {
  if (!isTauriEnv()) {
    const mcpPort = mockState.config.mcp_port ?? 8766;
    const httpUrl = `http://127.0.0.1:${mcpPort}/mcp`;
    return {
      enabled: mockState.config.mcp_enabled ?? true,
      require_approval: mockState.config.mcp_require_approval ?? false,
      port: mcpPort,
      http_url: httpUrl,
      stdio_command: 'colab-dashboard',
      stdio_args: ['--mcp'],
      config_snippet_json: JSON.stringify(
        {
          mcpServers: {
            'colab-dashboard': {
              command: 'colab-dashboard',
              args: ['--mcp'],
            },
          },
        },
        null,
        2
      ),
      tools_count: 10,
    };
  }
  return invoke<McpConnectionInfo>('get_mcp_connection_info');
}

// ---------- Tauri Live Event Subscriptions ----------
export interface BackendEventHandlers {
  onServiceStateChanged?: (runtime: ServiceRuntimeState) => void;
  onUsageUpdated?: (usage: UsageSnapshot) => void;
  onDriveStateChanged?: (drive: DriveConnectionState) => void;
  onAccountsUpdated?: (accounts: ColabAccountSummary[]) => void;
  onLogAppended?: (entry: LogEntry) => void;
  onMcpActivityUpdated?: (record: McpCallRecord) => void;
  onMachinesUpdated?: (machines: MachineInfo[]) => void;
  onUpdateAvailable?: (info: import('../types/api').UpdateCheckResult) => void;
  onUpdateProgress?: (progress: import('../types/api').UpdateProgressEvent) => void;
  onNavigateTab?: (tab: string) => void;
}

export async function subscribeToBackendEvents(
  handlers: BackendEventHandlers
): Promise<() => void> {
  if (!isTauriEnv()) return () => {};

  const unlisteners: UnlistenFn[] = [];
  if (handlers.onServiceStateChanged) {
    unlisteners.push(
      await listen<ServiceRuntimeState>('service-state-changed', (ev) => {
        handlers.onServiceStateChanged?.(ev.payload);
      })
    );
  }
  if (handlers.onUsageUpdated) {
    unlisteners.push(
      await listen<UsageSnapshot>('usage-updated', (ev) => {
        handlers.onUsageUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onDriveStateChanged) {
    unlisteners.push(
      await listen<DriveConnectionState>('drive-state-changed', (ev) => {
        handlers.onDriveStateChanged?.(ev.payload);
      })
    );
  }
  if (handlers.onAccountsUpdated) {
    unlisteners.push(
      await listen<ColabAccountSummary[]>('accounts-updated', (ev) => {
        handlers.onAccountsUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onLogAppended) {
    unlisteners.push(
      await listen<LogEntry>('log-appended', (ev) => {
        handlers.onLogAppended?.(ev.payload);
      })
    );
  }
  if (handlers.onMcpActivityUpdated) {
    unlisteners.push(
      await listen<McpCallRecord>('mcp-activity-updated', (ev) => {
        handlers.onMcpActivityUpdated?.(ev.payload);
      })
    );
  }

  if (handlers.onMachinesUpdated) {
    unlisteners.push(
      await listen<MachineInfo[]>('machines-updated', (ev) => {
        handlers.onMachinesUpdated?.(ev.payload);
      })
    );
  }
  if (handlers.onUpdateAvailable) {
    unlisteners.push(
      await listen<import('../types/api').UpdateCheckResult>('update-available', (ev) => {
        handlers.onUpdateAvailable?.(ev.payload);
      })
    );
  }
  if (handlers.onNavigateTab) {
    unlisteners.push(
      await listen<string>('navigate-tab', (ev) => {
        handlers.onNavigateTab?.(ev.payload);
      })
    );
  }
  if (handlers.onUpdateProgress) {
    unlisteners.push(
      await listen<import('../types/api').UpdateProgressEvent>('update-progress', (ev) => {
        handlers.onUpdateProgress?.(ev.payload);
      })
    );
  }

  return () => {
    for (const fn of unlisteners) fn();
  };
}

// ---------- Machines & CU history IPC ----------
const MOCK_T0 = Date.now();
function initialMockMachines(): MachineInfo[] {
  return [
  {
    id: 'gpu-a100-s-mock-dashboard',
    name: 'colabdash-qwen_vl',
    endpoint: 'gpu-a100-s-mock-dashboard',
    hardware: 'A100',
    shape: 'High-RAM',
    variant: 'GPU',
    origin: 'dashboard',
    service: 'qwen_vl',
    first_seen_at: new Date(MOCK_T0 - 52 * 60_000).toISOString(),
    can_stop: true,
    load: null,
  },
  {
    id: 'gpu-l4-s-mock-cli',
    name: 'ball2',
    endpoint: 'gpu-l4-s-mock-cli',
    hardware: 'L4',
    shape: 'Standard',
    variant: 'GPU',
    origin: 'cli',
    service: null,
    first_seen_at: new Date(MOCK_T0 - 27 * 60_000).toISOString(),
    can_stop: true,
    load: null,
  },
  {
    id: 'gpu-t4-s-mock-browser',
    name: null,
    endpoint: 'gpu-t4-s-mock-browser',
    hardware: 'T4',
    shape: 'Standard',
    variant: 'GPU',
    origin: 'external',
    service: null,
    first_seen_at: new Date(MOCK_T0 - 3 * 3600_000).toISOString(),
    can_stop: true,
    load: null,
  },
];
}
let mockMachines: MachineInfo[] = initialMockMachines();
let mockMachinesGen = 0;

/** Test helper: restores the browser-preview machine list. */
export function resetMockMachines(): void {
  mockMachines = initialMockMachines();
  mockMachinesGen += 1;
}

function mockLoadFor(m: MachineInfo): MachineInfo['load'] {
  const vram: Record<string, number> = { A100: 40960, L4: 23034, T4: 15360 };
  const total = vram[m.hardware ?? ''] ?? 16000;
  const util = Math.round(Math.random() * 100);
  return {
    gpus: [
      {
        name: `NVIDIA ${m.hardware ?? 'GPU'}`,
        util_pct: util,
        mem_used_mb: Math.round(total * (0.2 + Math.random() * 0.6)),
        mem_total_mb: total,
        temp_c: 40 + Math.round(util / 3),
        power_w: 20 + util,
      },
    ],
    cpu_pct: Math.round(Math.random() * 600) / 10,
    cpu_cores: m.hardware === 'A100' ? 12 : 8,
    load_avg_1m: Math.round(Math.random() * 400) / 100,
    ram_used_gb: Math.round(Math.random() * 300) / 10,
    ram_total_gb: m.shape === 'High-RAM' ? 83.5 : 53,
    disk_used_gb: 34.8,
    disk_total_gb: 253.1,
    uptime_secs: (Date.now() - Date.parse(m.first_seen_at)) / 1000,
    sampled_at: new Date().toISOString(),
    error: null,
  };
}

function buildMockMachinesSnapshot(): MachinesSnapshot {
  mockState.usage.active_assignments = mockMachines.length;
  return {
    machines: structuredClone(mockMachines),
    fetched_at: new Date().toISOString(),
    error: null,
    usage: structuredClone(mockState.usage),
    account_id: mockState.active_account_id,
  };
}

const mockDelay = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function listMachines(refresh = true): Promise<MachinesSnapshot> {
  if (!isTauriEnv()) {
    if (refresh) await mockDelay(300);
    return buildMockMachinesSnapshot();
  }
  return invoke<MachinesSnapshot>('list_machines', { refresh });
}

export async function stopMachine(machineId: string): Promise<MachinesSnapshot> {
  if (!isTauriEnv()) {
    const gen = mockMachinesGen;
    await new Promise((r) => setTimeout(r, 400));
    if (gen === mockMachinesGen) mockMachines = mockMachines.filter((m) => m.id !== machineId);
    return buildMockMachinesSnapshot();
  }
  return invoke<MachinesSnapshot>('stop_machine', { machineId });
}

export async function probeMachineLoad(): Promise<MachinesSnapshot> {
  if (!isTauriEnv()) {
    const gen = mockMachinesGen;
    await mockDelay(900);
    if (gen === mockMachinesGen) {
      mockMachines = mockMachines.map((m) => ({ ...m, load: mockLoadFor(m) }));
    }
    return buildMockMachinesSnapshot();
  }
  return invoke<MachinesSnapshot>('probe_machine_load');
}

function buildMockUsageHistory(range: UsageHistoryRange): UsageHistoryReport {
  const hours = range === '24h' ? 24 : range === '7d' ? 168 : 720;
  const bucketH = range === '24h' ? 1 : range === '7d' ? 6 : 24;
  const now = Date.now();
  const from = now - hours * 3600_000;
  const samples: UsageHistoryReport['samples'] = [];
  let bal = 240 + hours * 0.4;
  const step = Math.max(1, Math.floor(hours / 120));
  for (let h = 0; h <= hours; h += step) {
    const busy = Math.sin(h / 5) > 0.2;
    const rate = busy ? 1.96 + (h % 3) * 1.2 : 0;
    bal = Math.max(0, bal - rate * step);
    if (h === Math.floor(hours * 0.6)) bal += 100;
    samples.push({
      ts: new Date(from + h * 3600_000).toISOString(),
      balance_cu: Math.round(bal * 100) / 100,
      rate_per_hour: rate,
      active_assignments: busy ? 1 + (h % 2) : 0,
    });
  }
  // Shift the synthetic series so it ends at the mock account's live balance.
  const target = mockState.usage.balance_cu ?? bal;
  const shift = target - (samples[samples.length - 1].balance_cu ?? 0);
  for (const smp of samples) smp.balance_cu = Math.round(((smp.balance_cu ?? 0) + shift) * 100) / 100;
  const buckets: UsageHistoryReport['buckets'] = [];
  const n = hours / bucketH;
  const alignedEnd = Math.ceil(now / (bucketH * 3600_000)) * bucketH * 3600_000;
  for (let i = 0; i < n; i++) {
    const start = alignedEnd - (n - i) * bucketH * 3600_000;
    const end = start + bucketH * 3600_000;
    let spent = 0;
    let topup = 0;
    let peak: number | null = null;
    let maxA = 0;
    for (let k = 1; k < samples.length; k++) {
      const t = Date.parse(samples[k].ts);
      if (t < start || t >= end) continue;
      const d = (samples[k - 1].balance_cu ?? 0) - (samples[k].balance_cu ?? 0);
      if (d > 0) spent += d;
      else topup -= d;
      peak = Math.max(peak ?? 0, samples[k].rate_per_hour ?? 0);
      maxA = Math.max(maxA, samples[k].active_assignments);
    }
    buckets.push({
      start: new Date(start).toISOString(),
      end: new Date(end).toISOString(),
      spent_cu: Math.round(spent * 1000) / 1000,
      topup_cu: Math.round(topup * 1000) / 1000,
      peak_rate_per_hour: peak,
      max_assignments: maxA,
    });
  }
  const total = buckets.reduce((a, b) => a + b.spent_cu, 0);
  const last = samples[samples.length - 1];
  return {
    account_key: 'mock',
    range,
    from: new Date(from).toISOString(),
    to: new Date(now).toISOString(),
    samples,
    buckets,
    total_spent_cu: Math.round(total * 1000) / 1000,
    total_topup_cu: 100,
    current_balance_cu: last.balance_cu,
    current_rate_per_hour: last.rate_per_hour,
    peak_rate_per_hour: Math.max(...samples.map((s) => s.rate_per_hour ?? 0)),
    avg_spent_per_hour: Math.round((total / hours) * 1000) / 1000,
    hours_until_empty:
      last.rate_per_hour && last.balance_cu ? Math.round((last.balance_cu / last.rate_per_hour) * 10) / 10 : null,
    tracking_since: samples[0].ts,
  };
}

export async function getUsageHistory(range: UsageHistoryRange): Promise<UsageHistoryReport> {
  if (!isTauriEnv()) {
    await mockDelay(250);
    return buildMockUsageHistory(range);
  }
  return invoke<UsageHistoryReport>('get_usage_history', { range });
}

// ---------- Image History IPC ----------
const MOCK_IMAGES_STORAGE_KEY = 'colab-dashboard:mock-images:v1';

function readMockImages(): ImageHistoryEntry[] {
  try {
    const raw = window.localStorage.getItem(MOCK_IMAGES_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function writeMockImages(items: ImageHistoryEntry[]) {
  try {
    window.localStorage.setItem(MOCK_IMAGES_STORAGE_KEY, JSON.stringify(items.slice(0, 50)));
  } catch {
    // ignore quota errors in browser preview
  }
}

export async function listImageHistory(): Promise<ImageHistoryEntry[]> {
  if (!isTauriEnv()) return readMockImages();
  return invoke<ImageHistoryEntry[]>('list_image_history');
}

export async function saveImageHistory(entry: SaveImageRequest): Promise<ImageHistoryEntry> {
  if (!isTauriEnv()) {
    const saved: ImageHistoryEntry = {
      id: `img-${Date.now().toString(36)}`,
      ...entry,
      created_at: new Date().toISOString(),
    };
    const next = [saved, ...readMockImages()].slice(0, 50);
    writeMockImages(next);
    return saved;
  }
  return invoke<ImageHistoryEntry>('save_image_history', { entry });
}

export async function deleteImageHistory(imageId: string): Promise<ImageHistoryEntry[]> {
  if (!isTauriEnv()) {
    const next = readMockImages().filter((i) => i.id !== imageId);
    writeMockImages(next);
    return next;
  }
  return invoke<ImageHistoryEntry[]>('delete_image_history', { imageId });
}

export async function clearImageHistory(): Promise<void> {
  if (!isTauriEnv()) {
    writeMockImages([]);
    return;
  }
  await invoke<void>('clear_image_history');
}

// ---------- OpenAI Local HTTP Helpers ----------
export function buildAuthHeaders(apiKey?: string | null): Record<string, string> {
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
  };
  if (apiKey && apiKey.trim().length > 0) {
    headers['Authorization'] = `Bearer ${apiKey.trim()}`;
  }
  return headers;
}

export async function testNotification(): Promise<{ title: string; body: string }> {
  if (!isTauriEnv()) {
    return { title: 'Colab Dashboard', body: 'Test notification (preview)' };
  }
  return invoke<{ title: string; body: string }>('test_notification');
}

export async function setupPersistentDrive(): Promise<DriveConnectionState> {
  if (!isTauriEnv()) {
    return {
      drive_status: 'configured',
      drive_auth_url: null,
      drive_error: null,
      drive_cache_path: '/content/drive/MyDrive/colab-dashboard-cache',
      drive_persistent_configured: true,
    };
  }
  return invoke<DriveConnectionState>('setup_persistent_drive');
}

export async function clearPersistentDrive(): Promise<DriveConnectionState> {
  if (!isTauriEnv()) {
    return {
      drive_status: 'configured',
      drive_auth_url: null,
      drive_error: null,
      drive_cache_path: '/content/drive/MyDrive/colab-dashboard-cache',
      drive_persistent_configured: false,
    };
  }
  return invoke<DriveConnectionState>('clear_persistent_drive');
}

export async function checkForUpdates(): Promise<import('../types/api').UpdateCheckResult> {
  if (!isTauriEnv()) {
    return {
      current_version: '0.2.5',
      latest_version: '0.2.5',
      update_available: false,
      no_releases_yet: false,
      release_name: 'v0.2.5',
      release_notes: 'Browser preview mode.',
      release_url: 'https://github.com/mbilalbenli/colab-dashboard/releases',
      published_at: new Date().toISOString(),
      asset_name: null,
      asset_url: null,
      asset_size_bytes: null,
      install_mode: 'manual',
      checked_at: new Date().toISOString(),
    };
  }
  return invoke<import('../types/api').UpdateCheckResult>('check_for_updates');
}

export async function getCachedUpdateStatus(): Promise<
  import('../types/api').UpdateCheckResult | null
> {
  if (!isTauriEnv()) return null;
  return invoke<import('../types/api').UpdateCheckResult | null>('get_cached_update_status');
}

export async function installUpdate(): Promise<import('../types/api').UpdateInstallResult> {
  if (!isTauriEnv()) {
    return {
      installed_version: '0.1.0',
      install_mode: 'manual',
      restarting: false,
      message: 'Self-update is only available in the desktop app.',
      downloaded_path: null,
    };
  }
  return invoke<import('../types/api').UpdateInstallResult>('install_update');
}

export async function openMainDashboard(tab?: string): Promise<void> {
  if (!isTauriEnv()) {
    if (tab) {
      window.location.hash = '';
    }
    return;
  }
  await invoke<void>('open_main_dashboard', { tab: tab ?? null });
}
