# API and IPC Contract

Shared wire contracts between the Rust Tauri backend (`src-tauri/src/`) and desktop UI (`ui/src/`).

## Service Boot Progress (`ServiceBootProgress` / `BootStage`)

Emitted on `service-state-changed` and returned in `DashboardState.services.<id>.progress`:

| `stage` wire value | `stage_index` | `stage_total` | Meaning |
| --- | --- | --- | --- |
| `idle` | `0` | `8` | Service is sleeping or reset. |
| `checking_access` | `0` | `0` | Pre-VM Hugging Face token and repository access verification for a gated model. `detail` carries only the canonical `owner/repo` identifier. No Colab VM is allocated or adopted yet; progress is indeterminate. |
| `provisioning_vm` | `1` | `8` | Requesting or reusing a Colab GPU runtime. |
| `mounting_drive` | `2` | `8` | Mounting and verifying Google Drive cache. |
| `uploading_worker` | `3` | `8` | Uploading worker script (and Blender worker token). |
| `installing_deps` | `4` | `8` | Installing pinned worker Python dependencies. |
| `downloading_model` | `5` | `8` | Downloading model weights from Hugging Face. |
| `loading_model` | `6` | `8` | Loading model weights onto the GPU. |
| `opening_tunnel` | `7` | `8` | Opening SSH port-forward tunnel (or HTTPS runtime proxy). |
| `health_check` | `8` | `8` | Waiting for worker `/health` readiness. |
| `ready` | `8` | `8` | Service is running and healthy. |
| `error` | previous or `0` | `8` | Startup or runtime failed; `error_message` and UI `error_code` explain why. |

## Hugging Face Error Codes (`ErrorCode`)

Appended to the stable Tauri `CommandError` (`{"code": "<SCREAMING_SNAKE_CASE>", "message": "<English text>"}`) and UI `ServiceRuntimeState.error_code` contract (see `src-tauri/src/errors.rs` and `ui/src/api/backendError.ts`):

| Wire code | Meaning |
| --- | --- |
| `HF_TOKEN_REQUIRED` | Gated model (`requires_hf_token: true`) started without a saved non-blank Hugging Face token, or remote worker hit an unauthenticated gated-repo 401. |
| `HF_TOKEN_INVALID` | Hugging Face `/api/whoami-v2` rejected the configured token (HTTP 401/403), or remote worker reported invalid HF credentials. |
| `HF_TOKEN_SCOPE_INSUFFICIENT` | The fine-grained token lacks read permission for the gated model. Hugging Face can report this during preflight or a worker download. |
| `HF_ACCESS_DENIED` | Hugging Face reports an account or license restriction, or a gated denial with no clear token permission issue. Check the account’s access request and license acceptance on the model page. |
| `HF_REPO_NOT_FOUND` | Repository does not exist or is private without token permission (HTTP 404 or non-gated 401 without a token permission error on `/auth-check` after a valid `whoami-v2`). |
| `HF_PREFLIGHT_FAILED` | Transient network, timeout, rate-limit (HTTP 429), or upstream 5xx failure while verifying Hugging Face access. |

After `/api/whoami-v2` validates the token, `/api/models/{owner}/{name}/auth-check` determines repository access. A successful check overrides any apparent gap in the token’s permissions. On HTTP 401 or 403, an explicit token permission error maps to `HF_TOKEN_SCOPE_INSUFFICIENT`. For an ambiguous 403 or gated 401, preflight also checks whether `whoami-v2` reports `canReadGatedRepos: false` with no matching repository or owner permission. An explicit license or approval requirement takes precedence over that inference.

## Google Drive

`DashboardState` and the `drive-state-changed` event (`DriveConnectionState`) expose `drive_auth_auto_detect` while `drive_status` is `auth_required`. The field is optional and nullable. The value `checking` means the backend is polling for approval. The value `manual_only` means detection is unavailable or stopped after repeated errors. In either mode, open `drive_auth_url` to grant permission in Google. The argument-free Tauri command `confirm_drive_auth` resumes the pending CLI after approval and returns `DriveConnectionState` following verification.

Desktop commands use the Google Drive API v3. Both `setup_persistent_drive()` and `clear_persistent_drive()` return `DriveConnectionState`. Setup opens browser consent for the active account and saves a separate Drive authorization locally. Clear removes the saved authorization. Both commands work independently of the `use_drive_cache` setting. `drive_persistent_configured` reports desktop authorization and `drive_client_reauth_needed` flags a client change. The VM uses its own mount and approval state.

The argument-free Tauri command `cancel_desktop_drive_auth()` returns a boolean indicating whether it cancelled a pending desktop authorization. To disconnect an existing login, use `clear_persistent_drive()`. The runtime approval flow remains independent.

The read-only Tauri command `inspect_drive_cache` takes no arguments. It uses the saved cache path and returns `DriveCacheSummary`.

| Fields | Type and meaning |
| --- | --- |
| `drive_cache_path`, `remote_subpath` | Strings for the saved VM path and its path relative to MyDrive. |
| `desktop_auth_configured`, `exists` | Booleans. Check desktop authorization before interpreting `exists` as folder availability. |
| `total_bytes`, `file_count` | Nonnegative integers for the full cache tree. |
| `drive_used_gb`, `drive_total_gb` | Nullable numbers for Drive usage and quota in GiB, when available. |
| `entries` | Top-level array of `{ name: string, is_dir: boolean, size_bytes: number or null, mod_time: string or null }`. |

### Drive cache inventory and removal

The argument-free Tauri command `drive_cache_inventory()` returns a snapshot of the active account’s saved cache folder.

```ts
type DriveCacheInventory = {
  summary: DriveCacheSummary
  scope: string
  repos: Array<{
    slug: string
    repo_id: string
    bytes: number
    status: "verified" | "partial" | "unverified" | "mismatch"
    files: Array<{ path: string, bytes: number, modified: string | null }>
    removable: boolean
  }>
}
```

The API skips shortcuts and fails on ambiguous duplicate paths or incomplete listings. Only files under `hub/models--*` contribute to repository rows. The full folder totals can include other data. Treat `scope` as opaque and use `removable` to enable the action.

| Status | Meaning |
| --- | --- |
| `verified` | The paths and byte sizes match the manifest exactly. File contents and upstream revisions are unchecked. |
| `partial` | The listing includes unfinished files. |
| `unverified` | No manifest is available. |
| `mismatch` | The manifest is invalid or differs from the listing. |

`trash_drive_cache_repo({ slug: string, scope: string })` returns `void`. Pass the selected slug and scope from the same snapshot. The backend checks the account, saved path and inventory again and requires a verified repository and no active service. Every file and its manifest must be eligible for trash in Drive. It uses Drive file IDs to move the selected cache files to trash, followed by their manifest. Empty directories can remain. Refresh after the operation to see the current contents.

## Audio Playback Capabilities & Native Fallback

Tauri IPC commands guarding Linux WebKit2GTK `<audio>` playback when `gst-plugins-good` is absent (see `src-tauri/src/audio_playback.rs` and `ui/src/api/extras.ts`):

- `get_audio_playback_capabilities()` → `AudioPlaybackCapabilities`:

| Field | Type and meaning |
| --- | --- |
| `webview_audio_supported` | Boolean. `true` on macOS/Windows, and on Linux only when GStreamer `autoaudiosink` and `wavparse` are available. The UI must not mount `<audio>` when `false`. |
| `native_playback_available` | Boolean. `true` when at least one supported local system player (`pw-play`, `paplay`, `ffplay`, `mpv`, `aplay`) is available on `PATH`. |
| `native_player` | Nullable string with the selected system player name. |
| `missing_gstreamer_elements` | Array of missing Linux GStreamer element names (e.g. `["autoaudiosink", "wavparse"]`). |

- `play_audio_clip({ audioB64, format })` → `void`: Validates `format` (`wav` | `mp3`) and base64 payload (up to 50 MiB), stops any prior active playback, writes a private temporary file, plays via the selected native player, and resolves when playback ends or is stopped.
- `stop_audio_clip()` → `void`: Stops any active native playback process and removes its temporary file.

## Image generation

Both `POST /v1/images/generations` and MCP `colab_generate_image` require a string `prompt`. Optional generation settings include `size` (default `1024x1024`), `steps`, `guidance_scale`, `seed`, `lora_repo` and `lora_scale`.

| Optional input | Interface | Behavior |
| --- | --- | --- |
| `negative_prompt` | Both | The pipeline receives the trimmed string when nonblank and supported. |
| `reference_images` | Both | Array of base64 strings or `data:<mime>;base64,...` URIs. The worker rejects references if the pipeline cannot accept images. |
| `reference_image_paths` | MCP | Array of local file paths on the dashboard host. MCP reads and encodes each file and appends it after the inline images. |

Each request can include up to four references in total, each at most 10 MiB decoded. Before waking the VM, MCP checks input types, base64 encoding, file readability, count and byte limits. The worker decodes the images and checks pipeline support.

- **HTTP** accepts `model`, `n` (1–4, default 1) and `response_format` (default `b64_json`). The worker returns `created` and a `data` array of objects containing `b64_json` and `revised_prompt`.
- **MCP** accepts optional `model_id`, `gpu` and `output_path`. It requests one PNG and returns `has_b64`, `saved_path`, `b64_json` and `replay_recipe`. With an output path, MCP writes the PNG locally and returns null for `b64_json`. Otherwise `saved_path` is null. The recipe records `negative_prompt` and `reference_image_count` and omits image bytes and paths.

## MCP transport

The main API and dedicated MCP HTTP routers each set a 64 MiB request body limit. The `colab-dashboard --mcp` stdio bridge forwards newline-delimited JSON-RPC requests concurrently. Match replies by `id` because they may arrive out of order. Closing stdin lets pending replies drain while stdout remains writable.

## Multilingual TTS (`tts_tr`)

Catalog entries (`ModelEntry`), `GET /v1/models`, and `GET /v1/voices` expose per-engine language capabilities:

| Field | Type and meaning |
| --- | --- |
| `default_language` | Nullable string canonical language code (e.g. `"tr"`, `"en"`). Defaults to `"tr"` for legacy Turkish-default models and `"en"` for English-default engines. |
| `supported_languages` | Array of canonical language codes supported by the model/engine (e.g. `["en", "en-gb", "es", "fr", "hi", "it", "pt"]` for `kokoro-82m`). Empty for non-TTS services. |
| `voices_by_language` | Optional map (returned by the worker's `GET /v1/voices`) from language code to verified preset voices for engines whose voices vary by language (`kokoro-82m`, `mms-tts-tur`, `piper-tr-dfki`). |
| `languages` | Map of canonical language code to localized `{ en, tr }` display labels returned by the worker's `GET /v1/voices`. |

`POST /v1/audio/speech` (and MCP `colab_generate_speech`) accepts an optional `language` string alongside `model`, `input`, `voice`, `response_format` (`"wav"` or `"mp3"`), `speed`, `reference_audio_b64`, and `reference_text`:

- Omitting or leaving `language` blank uses the selected model's `default_language`.
- BCP-47 tags and common aliases (e.g. `zh-CN` -> `zh`, `en-GB` -> `en-gb` on Kokoro or `en` on other engines, `pt-BR` -> `pt`) are normalized before engine dispatch.
- Passing an unsupported `language`, an invalid `response_format`, blank `input`, an incompatible speaker/voice (`kokoro-82m`, `qwen3-tts-1.7b`), or omitting `reference_audio_b64` on F5-TTS models (`f5-tts-turkish`, `f5-tts-v1-base`) returns HTTP `400` (`invalid_request_error`).

## Custom Models (Hugging Face & Google Drive)

`ModelEntry` carries optional backward-compatible fields (`#[serde(default)]`):

| Field | Type and meaning |
| --- | --- |
| `source` | `"hugging_face"` (default) or `"google_drive"`. |
| `drive_path` | Nullable VM Drive path (`/content/drive/MyDrive/<rel>`) when `source == "google_drive"`; `hf_repo` is stored normalized as `drive:<rel>`. |
| `model_format` | Nullable validated format identifier: `transformers_safetensors` (`qwen_vl`), `diffusers_safetensors` (`flux`), `vits_safetensors` or `piper_onnx` (`tts_tr`). |

`ModelInspectionResult` reports static metadata and estimated capacity separately.

| Field | Type and meaning |
| --- | --- |
| `architecture` | String or `null`. Hugging Face inspection reads `architectures[0]` or falls back to `model_type`. This declaration alone cannot establish that the worker can run the model. Drive inspection and missing declarations yield `null`. |
| `total_size_bytes` | Number or `null`. Size used for the memory estimate when available. |
| `estimated_vram_gb` | Number. Estimated VRAM requirement, with a service default when size is unknown. |
| `recommended_gpu` | `GpuType` or `null`. A null value means the estimate exceeds every supported single GPU. The wizard blocks Details and Save in that case, even when `valid` is true. |

For example, inspecting 510 GB of weights returns `recommended_gpu: null`. A stored
`ModelEntry` still requires a concrete `recommended_gpu`.

Tauri commands for the dedicated Models page:

- `inspect_hf_model({ service, repo }) -> ModelInspectionResult` checks a canonical `owner/name` via the Hugging Face API. It checks model format, vision support and gated token requirements. Helper scripts such as `encoding/encoding.py` and `inference/run.sh` are excluded from downloads. Models requiring custom code or pickle-only weights are rejected.
- `browse_drive_models({ subpath? }) -> DriveBrowseResult` lists folders and files under My Drive using desktop authorization. The result includes `current_subpath`, `vm_path`, `desktop_auth_configured`, `exists` and `entries`.
- `inspect_drive_model({ service, path }) -> ModelInspectionResult` checks a Drive folder up to three levels deep or a Piper `.onnx` file via the Drive API. A single Piper file requires a sibling `.onnx.json`. Drive still rejects executable code and unsafe pickle weights.
- `add_custom_model({ model }) -> ModelEntry[]` & `remove_custom_model({ modelId }) -> ModelEntry[]`: Validate, normalize, and persist custom models (`upsert` by `id`); removing an active custom model resets the affected service back to its default catalog model.

## System tray confirmation

The [Rust tray handler](../src-tauri/src/tray.rs) sends `tray-confirm-action` to the `main` window. The [client](../ui/src/api/client.ts) reads the `action` field (`"kill_all"` or `"quit"`) to open the corresponding [confirmation prompt](STATES.md#system-tray).

Only explicit confirmation invokes a command. Neither command takes client arguments.

| Action | Command | Result |
| --- | --- | --- |
| `kill_all` | `kill_all_vms` | Updated `DashboardState` or `CommandError` |
| `quit` | `confirm_tray_quit` | Requests app exit with code 0, no response data |

## Machines & multi-account listing

`list_machines({ refresh?: boolean })` and `probe_machine_load()` return `MachinesSnapshot`:

```ts
type MachineAccountInfo = { id: string; email: string; label: string; is_active: boolean };

type MachineInfo = {
  id: string;                 // stable: endpoint when known, otherwise session name
  account_id: string | null;  // null in legacy single-account CLI mode
  name: string | null;
  endpoint: string | null;
  hardware: string | null;
  shape: string | null;
  variant: string | null;
  origin: 'dashboard' | 'cli' | 'external';
  service: ServiceId | null;
  first_seen_at: string;
  can_stop: boolean;
  load: MachineLoad | null;
};

type MachinesSnapshot = {
  machines: MachineInfo[];    // cached machines across every configured account
  fetched_at: string | null;
  error: string | null;       // latest listing failure(s), including partial account errors
  usage: UsageSnapshot;       // active account only
  account_id: string | null;  // active account, null in legacy mode
  accounts: MachineAccountInfo[];
  request?: MachineRequestInfo | null;
};
```

- `list_machines({ refresh: true })` runs `colab sessions` with each configured account's own credentials (up to 4 concurrent calls). A failure for one account is reported in `error` without hiding other accounts' cached machines. With no configured accounts it falls back to the legacy single-account context (`account_id: null`).
- `machines-updated` carries `MachineInfo[]` for every cached account. Consumers that are scoped to the active account (Dashboard machine picker, tray summary/window, machine-request release watcher) filter `account_id === snapshot.account_id` (where `null === null` is own in legacy mode).
- `stop_machine({ machineId, accountId?: string | null })` only stops machines owned by the active account. A non-active `accountId`, or a target found under another account, is rejected as read-only; direct IPC calls cannot bypass the read-only rule. On success it refreshes listings and returns the new snapshot.
- `probe_machine_load()` samples every cached machine with a valid endpoint, grouping helper calls by owning account and authenticating each helper with that account's context. Partial helper failures mark only the failed group's machines with load errors; all-groups failure returns an error.
- Only active-account machines are offered for service deployment (`adopt_machine_for_service`) and automatic spare-machine release (`on_sessions_listed`). The credit section (`usage`, `get_usage_history`, machine request panel) stays scoped to the active account; the Machines page filter never changes those.

## Video generation

Authenticated synchronous POST requests to `/openai/v1/videos/generations` and
`/v1/videos/generations` accept a JSON object. Send a trimmed `prompt` of 1–2000
characters. The optional `model` must match the active or selected service.

| Model ID | Reference image | Source FPS | Size | Source frames |
| --- | --- | --- | --- | --- |
| `minimax-h3` | Optional | 24 | 1344x768 or 768x1344 | 124 |
| `sana-video-2.5` | Unsupported | 24 | 1344x768 | 120 |
| `hyperflow-h3-flash` | Optional | 24 | 1344x768 or 768x1344 | 124 |
| `wan-2.2-i2v-a14b` | Required | 16 | 832x480, 480x832 or 640x640 | 49, 81 or 121 |
| `wan-2.2-t2v-a14b` | Unsupported | 16 | 832x480, 480x832 or 640x640 | 49, 81 or 121 |
| `sana-video-2.0` | Unsupported | 16 | 1280x736 | 81 |
| `wan-2.2-ti2v-5b` (default) | Optional | 24 | 832x480, 480x832 or 640x640 | 49, 81 or 121 |

- `image` accepts one PNG, JPEG or WebP as base64 or a data URI, up to 8 MiB decoded.
- Omit `size` and `frames` for the first values in the selected row.
- `seed` accepts integers from 0 to 2147483647. Omit it for a random seed.
- Omit `fps` for the source rate or choose 24, 30, 48 or 60. A14B and SANA 2.0 also accept
  16. Higher rates use motion interpolation on the VM. The encoder rounds
  duration to the nearest output frame, with half frames rounded up.

Check the [MiniMax H3 Community License](https://huggingface.co/VideoRebirthAI/hyperflow-h3-flash/blob/main/LICENSE)
before using either H3 model. Its territory excludes the US, EU, UK and South Korea,
including use of outputs. The dashboard cannot verify a Colab VM's location.
The H3 models use the first-frame partition. Generated audio is discarded.
SANA uses the eight-step 2.5 and four-step 2.0 text checkpoints.
GPU recommendations are estimates. For H3, plan for large downloads and ample
host memory, especially with CPU offload. HyperFlow on A100 can need over 90 GiB
of host RAM. Use high RAM or G4 if available.

```json
{"prompt":"Clouds drift across the mountains","frames":49,"fps":48,"seed":7}
```

For Wan 5B this returns 49 source frames and 98 output frames. The response includes
`data[0].b64_json` (silent H.264 MP4 up to 32 MiB), `model`, `seed`, `width`, `height`,
`source_frames`, `source_fps`, `frames` and `fps`. The last two describe the MP4.
A busy worker returns 409. Inference times out after 30 minutes. Disconnecting
can leave a job running on the VM.

MCP `colab_generate_video` accepts the same prompt, frames, fps, size and seed,
an optional local `image_path` and a required absolute `output_path` to a new
.mp4 in an existing directory. Use `model_id` to select a model on wake. Stop
an active service before switching models. For a specific GPU or high RAM use
`colab_start_service` first. The dashboard checks the catalog VRAM estimate
before provisioning. It rejects an undersized GPU and skips undersized retry
candidates. The desktop can suggest a larger GPU when switching models. Check the selected GPU before starting. The result contains the path and replay metadata,
including `frames` for reuse as input and `output_frames` for the saved clip.
Desktop IPC `export_video` takes {base64} and saves the MP4 to a unique
Downloads/Colab Dashboard subfolder.
