use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceId {
    QwenVl,
    Flux,
    TtsTr,
}

impl ServiceId {
    pub fn all() -> [ServiceId; 3] {
        [ServiceId::QwenVl, ServiceId::Flux, ServiceId::TtsTr]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ServiceId::QwenVl => "qwen_vl",
            ServiceId::Flux => "flux",
            ServiceId::TtsTr => "tts_tr",
        }
    }

    pub fn session_name(&self) -> String {
        format!("colabdash-{}", self.as_str())
    }

    pub fn worker_script(&self) -> &'static str {
        match self {
            ServiceId::QwenVl => "qwen_vl_server.py",
            ServiceId::Flux => "flux_server.py",
            ServiceId::TtsTr => "tts_turkish_server.py",
        }
    }

    pub fn default_local_port(&self) -> u16 {
        match self {
            ServiceId::QwenVl => 18001,
            ServiceId::Flux => 18002,
            ServiceId::TtsTr => 18003,
        }
    }

    pub fn remote_port(&self) -> u16 {
        8000
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "qwen_vl" | "qwen-vl" | "qwen" | "chat" => Some(ServiceId::QwenVl),
            "flux" | "image" | "images" => Some(ServiceId::Flux),
            "tts_tr" | "tts-tr" | "tts" | "speech" => Some(ServiceId::TtsTr),
            _ => None,
        }
    }
}

impl fmt::Display for ServiceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GpuType {
    T4,
    L4,
    A100,
    H100,
    G4,
}

impl GpuType {
    pub fn as_cli_arg(&self) -> &'static str {
        match self {
            GpuType::T4 => "T4",
            GpuType::L4 => "L4",
            GpuType::A100 => "A100",
            GpuType::H100 => "H100",
            GpuType::G4 => "G4",
        }
    }

    pub fn vram_gb(&self) -> u32 {
        match self {
            GpuType::T4 => 16,
            GpuType::L4 => 24,
            GpuType::A100 => 40,
            GpuType::H100 => 80,
            GpuType::G4 => 96,
        }
    }

    /// Only T4 and A100 expose distinct Standard vs High-RAM shapes on Colab's
    /// `/tun/m/assign` endpoint; L4, H100, and G4 are single-shape accelerators
    /// where `shape=hm` causes HTTP 400 Bad Request.
    pub fn supports_high_mem(&self) -> bool {
        matches!(self, GpuType::T4 | GpuType::A100)
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "T4" => Some(GpuType::T4),
            "L4" => Some(GpuType::L4),
            "A100" => Some(GpuType::A100),
            "H100" => Some(GpuType::H100),
            "G4" => Some(GpuType::G4),
            _ => None,
        }
    }

    /// Computes ordered fallback GPUs when `requested` returns HTTP 503 (capacity unavailable).
    /// Only returns GPUs whose VRAM meets `min_vram_gb` and (when known) are in `eligible_gpus`.
    /// Prefers equal-or-higher VRAM tiers first so large models never silently OOM on smaller GPUs.
    pub fn fallback_candidates(
        requested: GpuType,
        min_vram_gb: u32,
        eligible_gpus: Option<&[GpuType]>,
    ) -> Vec<GpuType> {
        let all_by_vram = [
            GpuType::T4,
            GpuType::L4,
            GpuType::A100,
            GpuType::H100,
            GpuType::G4,
        ];
        let is_eligible = |gpu: GpuType| -> bool {
            if gpu == requested {
                return false;
            }
            if gpu.vram_gb() < min_vram_gb {
                return false;
            }
            match eligible_gpus {
                Some(list) if !list.is_empty() => list.contains(&gpu),
                _ => true,
            }
        };

        // 1. Equal or higher VRAM than requested (ascending VRAM: e.g. A100 -> H100 -> G4)
        let mut candidates: Vec<GpuType> = all_by_vram
            .iter()
            .copied()
            .filter(|g| g.vram_gb() >= requested.vram_gb() && is_eligible(*g))
            .collect();

        // 2. Lower VRAM than requested that still fits `min_vram_gb` (descending VRAM: e.g. L4 -> T4)
        let mut smaller: Vec<GpuType> = all_by_vram
            .iter()
            .copied()
            .filter(|g| g.vram_gb() < requested.vram_gb() && is_eligible(*g))
            .collect();
        smaller.reverse();
        candidates.extend(smaller);
        candidates
    }
}

impl fmt::Display for GpuType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_cli_arg())
    }
}

fn default_true() -> bool {
    true
}

fn default_idle_timeout() -> u64 {
    15
}

fn default_api_port() -> u16 {
    8765
}

fn default_mcp_port() -> u16 {
    8766
}

fn default_drive_cache_path() -> String {
    "/content/drive/MyDrive/colab-dashboard-cache".to_string()
}

fn default_language() -> String {
    "tr".to_string()
}

fn default_provision_retry_rounds() -> u32 {
    0
}

fn default_provision_retry_cooldown_secs() -> u64 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceConfig {
    pub selected_model_id: String,
    pub gpu: GpuType,
    #[serde(default)]
    pub high_mem: bool,
    #[serde(default = "default_idle_timeout")]
    pub idle_timeout_minutes: u64,
    pub local_port: u16,
    #[serde(default)]
    pub retry_gpus: Vec<GpuType>,
}

impl ServiceConfig {
    pub fn default_for(service: ServiceId) -> Self {
        match service {
            ServiceId::QwenVl => Self {
                selected_model_id: "huihui-qwen38-27b-abliterated".to_string(),
                gpu: GpuType::A100,
                high_mem: false,
                idle_timeout_minutes: default_idle_timeout(),
                local_port: service.default_local_port(),
                retry_gpus: Vec::new(),
            },
            ServiceId::Flux => Self {
                selected_model_id: "krea-2-turbo-uncensored".to_string(),
                gpu: GpuType::A100,
                high_mem: false,
                idle_timeout_minutes: default_idle_timeout(),
                local_port: service.default_local_port(),
                retry_gpus: Vec::new(),
            },
            ServiceId::TtsTr => Self {
                selected_model_id: "coqui-xtts-v2-tr".to_string(),
                gpu: GpuType::T4,
                high_mem: false,
                idle_timeout_minutes: default_idle_timeout(),
                local_port: service.default_local_port(),
                retry_gpus: Vec::new(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub service: ServiceId,
    pub name: String,
    pub hf_repo: String,
    pub recommended_gpu: GpuType,
    #[serde(default)]
    pub vram_gb: f64,
    #[serde(default)]
    pub description_en: String,
    #[serde(default)]
    pub description_tr: String,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_voice_clone: bool,
    #[serde(default)]
    pub supports_image_reference: bool,
    #[serde(default)]
    pub max_reference_images: u8,
    #[serde(default)]
    pub default_voice: Option<String>,
    #[serde(default)]
    pub default_lora: Option<String>,
    #[serde(default)]
    pub requires_hf_token: bool,
    #[serde(default = "default_true")]
    pub custom_allowed: bool,
    #[serde(default)]
    pub is_custom: bool,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_api_port")]
    pub api_port: u16,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default = "default_true")]
    pub auto_wake: bool,
    #[serde(default = "default_true")]
    pub fast_gpu_fallback: bool,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub notification_sound: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default = "default_provision_retry_rounds")]
    pub provision_retry_rounds: u32,
    #[serde(default = "default_provision_retry_cooldown_secs")]
    pub provision_retry_cooldown_secs: u64,
    #[serde(default)]
    pub hf_token: Option<String>,
    #[serde(default)]
    pub use_drive_cache: bool,
    #[serde(default = "default_drive_cache_path")]
    pub drive_cache_path: String,
    #[serde(default)]
    pub daily_cu_limit: Option<f64>,
    #[serde(default)]
    pub session_cu_limit: Option<f64>,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub tutorial_completed: bool,
    #[serde(default)]
    pub onboarding_dismissed: bool,
    #[serde(default)]
    pub tutorial_sha: Option<String>,
    #[serde(default)]
    pub completed_tour_sections: Vec<String>,
    #[serde(default = "default_true")]
    pub mcp_enabled: bool,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    #[serde(default)]
    pub mcp_require_approval: bool,
    #[serde(default)]
    pub services: HashMap<ServiceId, ServiceConfig>,
    #[serde(default)]
    pub custom_models: Vec<ModelEntry>,
    /// Keys this build does not know about (written by a newer version). Preserved on save so a
    /// rollback followed by a roll-forward does not silently drop the newer version's settings.
    #[serde(flatten)]
    pub unknown_fields: serde_json::Map<String, serde_json::Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut services = HashMap::new();
        for svc in ServiceId::all() {
            services.insert(svc, ServiceConfig::default_for(svc));
        }
        Self {
            api_port: default_api_port(),
            api_key: None,
            auto_wake: true,
            fast_gpu_fallback: true,
            close_to_tray: true,
            notifications_enabled: true,
            notification_sound: true,
            auto_check_updates: true,
            provision_retry_rounds: default_provision_retry_rounds(),
            provision_retry_cooldown_secs: default_provision_retry_cooldown_secs(),
            hf_token: None,
            use_drive_cache: false,
            drive_cache_path: default_drive_cache_path(),
            daily_cu_limit: None,
            session_cu_limit: None,
            language: default_language(),
            tutorial_completed: false,
            onboarding_dismissed: false,
            tutorial_sha: None,
            completed_tour_sections: Vec::new(),
            mcp_enabled: true,
            mcp_port: default_mcp_port(),
            mcp_require_approval: false,
            services,
            custom_models: Vec::new(),
            unknown_fields: serde_json::Map::new(),
        }
    }
}

/// Returns the fast L4/T4-compatible fallback model ID when an A100/H100 model hits
/// repeated HTTP 503 capacity errors under `fast_gpu_fallback`.
/// Vision capabilities are preserved for `QwenVl` (never falls back to text-only models).
pub fn fast_tier_fallback_model_id(
    service: ServiceId,
    current_model_id: &str,
    catalog: &[ModelEntry],
) -> Option<&'static str> {
    let cur_vram = catalog
        .iter()
        .find(|m| m.id == current_model_id)
        .map(|m| m.vram_gb)
        .unwrap_or(0.0);
    match service {
        ServiceId::Flux => {
            if matches!(
                current_model_id,
                "krea-2-turbo-uncensored" | "flux-2-dev-bnb-4bit" | "chroma1-hd"
            ) || cur_vram > 24.0
            {
                Some("krea-2-turbo-bnb-4bit")
            } else {
                None
            }
        }
        ServiceId::QwenVl => {
            let is_text_only = catalog
                .iter()
                .find(|m| m.id == current_model_id)
                .is_some_and(|m| !m.supports_vision);
            if is_text_only {
                return None;
            }
            if matches!(
                current_model_id,
                "huihui-qwen38-27b-abliterated"
                    | "qwen38-27b-heretic-ara"
                    | "huihui-qwen3-vl-32b-abliterated"
            ) || cur_vram >= 20.0
            {
                Some("gemma-4-12b-it-uncensored")
            } else {
                None
            }
        }
        ServiceId::TtsTr => None,
    }
}

impl AppConfig {
    /// Syncs the stored tutorial SHA. If it differs from `sha`, resets all completed tour sections.
    pub fn sync_tutorial_sha(&mut self, sha: &str) -> bool {
        if self.tutorial_sha.as_deref() != Some(sha) {
            self.completed_tour_sections.clear();
            self.tutorial_completed = false;
            self.tutorial_sha = Some(sha.to_string());
            true
        } else {
            false
        }
    }

    pub fn complete_tour_section(&mut self, section: &str, sha: &str) {
        self.tutorial_sha = Some(sha.to_string());
        if !self.completed_tour_sections.iter().any(|s| s == section) {
            self.completed_tour_sections.push(section.to_string());
        }
    }

    /// Adds `model` to `custom_models`, replacing any existing entry with the same id in place.
    pub fn upsert_custom_model(&mut self, model: ModelEntry) {
        if let Some(existing) = self.custom_models.iter_mut().find(|m| m.id == model.id) {
            *existing = model;
        } else {
            self.custom_models.push(model);
        }
    }

    pub fn reset_tutorials(&mut self, sha: &str) {
        self.completed_tour_sections.clear();
        self.tutorial_completed = false;
        self.tutorial_sha = Some(sha.to_string());
    }
    /// Ensures all 3 core services exist, trims optional keys, and normalizes defaults.
    pub fn normalize(&mut self) {
        for svc in ServiceId::all() {
            let entry = self
                .services
                .entry(svc)
                .or_insert_with(|| ServiceConfig::default_for(svc));
            if !entry.gpu.supports_high_mem() {
                entry.high_mem = false;
            }
            let primary = entry.gpu;
            let mut deduped = Vec::with_capacity(entry.retry_gpus.len());
            for g in &entry.retry_gpus {
                if *g != primary && !deduped.contains(g) {
                    deduped.push(*g);
                }
            }
            entry.retry_gpus = deduped;
        }
        self.api_key = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if self.language != "tr" && self.language != "en" {
            self.language = "tr".to_string();
        }
        if self.drive_cache_path.trim().is_empty() {
            self.drive_cache_path = default_drive_cache_path();
        }
        // The guardrail only enforces limits > 0; a persisted 0/negative/NaN limit means
        // "unlimited", exactly as the UI saves it (None).
        for limit in [&mut self.daily_cu_limit, &mut self.session_cu_limit] {
            if limit.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
                *limit = None;
            }
        }
        if self.api_port == 0 {
            self.api_port = default_api_port();
        }
        if self.mcp_port == 0 {
            self.mcp_port = default_mcp_port();
        }
    }

    pub fn generate_local_api_key() -> String {
        format!("sk-colab-{}", uuid::Uuid::new_v4().simple())
    }

    pub fn app_config_dir() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("colab-dashboard")
    }

    pub fn config_file_path() -> PathBuf {
        Self::app_config_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_file_path();
        Self::load_or_init_first_run_at(&path)
    }

    pub(crate) fn load_or_init_first_run_at(path: &Path) -> Self {
        if !path.exists() {
            let mut cfg = AppConfig {
                api_key: Some(Self::generate_local_api_key()),
                ..Default::default()
            };
            cfg.normalize();
            let _ = cfg.save_to_path(path);
            return cfg;
        }
        Self::load_from_path(path)
    }

    pub fn load_from_path(path: &Path) -> Self {
        let mut cfg = match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<AppConfig>(&raw) {
                Ok(parsed) => parsed,
                Err(e) => match salvage_config(path, &raw) {
                    Some(salvaged) => salvaged,
                    None => {
                        quarantine_corrupt_json(path, &format!("config.json parse error: {e}"));
                        AppConfig::default()
                    }
                },
            },
            Err(_) => AppConfig::default(),
        };
        cfg.normalize();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_file_path();
        self.save_to_path(&path)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        write_file_atomic(path, json.as_bytes())
    }
}

/// Crash-safe replace: write to a unique sibling temp file, fsync it, rename over `path`.
/// Readers see either the old or the new complete file; the temp file is removed on failure.
pub(crate) fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create data directory: {e}"))?;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("dat");
    let tmp = path.with_extension(format!("{ext}.tmp.{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    result.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Failed to write `{}`: {e}", path.display())
    })
}

/// Rollback safety: a config written by a newer build may hold values this build cannot parse
/// (e.g. a GPU type added later). Instead of discarding the whole file, keep every key/service/
/// custom model that still parses, fall back to defaults for the rest, and keep a verbatim copy
/// of the original next to it. Returns `None` when the file is not a JSON object at all.
fn salvage_config(path: &Path, raw: &str) -> Option<AppConfig> {
    let serde_json::Value::Object(obj) = serde_json::from_str::<serde_json::Value>(raw).ok()?
    else {
        return None;
    };
    let parses = |k: &str, v: &serde_json::Value| -> bool {
        let mut m = serde_json::Map::new();
        m.insert(k.to_string(), v.clone());
        serde_json::from_value::<AppConfig>(serde_json::Value::Object(m)).is_ok()
    };
    let mut kept = serde_json::Map::new();
    let mut dropped: Vec<String> = Vec::new();
    for (k, v) in &obj {
        if parses(k, v) {
            kept.insert(k.clone(), v.clone());
            continue;
        }
        match (k.as_str(), v) {
            ("services", serde_json::Value::Object(map)) => {
                let mut ok = serde_json::Map::new();
                for (sk, sv) in map {
                    let mut probe = serde_json::Map::new();
                    probe.insert(sk.clone(), sv.clone());
                    if parses(k, &serde_json::Value::Object(probe)) {
                        ok.insert(sk.clone(), sv.clone());
                    } else {
                        dropped.push(format!("services.{sk}"));
                    }
                }
                kept.insert(k.clone(), serde_json::Value::Object(ok));
            }
            ("custom_models", serde_json::Value::Array(items)) => {
                let ok: Vec<_> = items
                    .iter()
                    .filter(|it| parses(k, &serde_json::Value::Array(vec![(*it).clone()])))
                    .cloned()
                    .collect();
                if ok.len() != items.len() {
                    dropped.push(format!("custom_models ({} entries)", items.len() - ok.len()));
                }
                kept.insert(k.clone(), serde_json::Value::Array(ok));
            }
            _ => dropped.push(k.clone()),
        }
    }
    let cfg = serde_json::from_value::<AppConfig>(serde_json::Value::Object(kept)).ok()?;
    let ts = chrono::Utc::now().timestamp_millis();
    let backup = path.with_file_name(format!(
        "{}.unreadable.{ts}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("config.json")
    ));
    let backup_ok = std::fs::write(&backup, raw).is_ok();
    tracing::warn!(
        dropped = ?dropped,
        backup_saved = backup_ok,
        "config.salvaged_unreadable_values: kept parsable settings, reset the rest to defaults"
    );
    Some(cfg)
}

pub(crate) fn quarantine_corrupt_json(path: &Path, reason: &str) {
    let ts = chrono::Utc::now().timestamp_millis();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let backup = path.with_file_name(format!("{file_name}.corrupt.{ts}"));
    match std::fs::rename(path, &backup) {
        Ok(()) => {
            tracing::error!(
                file = file_name,
                backup = %backup.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
                reason,
                "config.quarantined_corrupt_file"
            );
        }
        Err(e) => {
            tracing::error!(
                file = file_name,
                error = %e,
                reason,
                "config.quarantine_failed"
            );
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CatalogFileFormat {
    Array(Vec<ModelEntry>),
    Wrapped { models: Vec<ModelEntry> },
}

/// Files from `colab-workers/` that the app reads locally or uploads to Colab VMs.
///
/// Installed bundles (deb/AppImage/NSIS/MSI) do not ship the `colab-workers/` directory, so
/// they are compiled into the binary and materialised on disk when no checkout is found.
pub(crate) const EMBEDDED_WORKER_FILES: &[(&str, &str)] = &[
    (
        "qwen_vl_server.py",
        include_str!("../../colab-workers/qwen_vl_server.py"),
    ),
    (
        "flux_server.py",
        include_str!("../../colab-workers/flux_server.py"),
    ),
    (
        "tts_turkish_server.py",
        include_str!("../../colab-workers/tts_turkish_server.py"),
    ),
    (
        "cache_staging.py",
        include_str!("../../colab-workers/cache_staging.py"),
    ),
    (
        "models_catalog.json",
        include_str!("../../colab-workers/models_catalog.json"),
    ),
];

/// Locates the `colab-workers` directory: a checkout next to the working directory or the
/// executable (dev / `run.sh`), otherwise the embedded copy materialised in the cache dir.
pub fn locate_workers_dir() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    let exe = std::env::current_exe().ok();
    resolve_workers_dir(cwd.as_deref(), exe.as_deref(), &embedded_workers_dest())
}

pub(crate) fn resolve_workers_dir(
    cwd: Option<&Path>,
    exe: Option<&Path>,
    embedded_dest: &Path,
) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(cwd) = cwd {
        candidates.push(cwd.join("colab-workers"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("colab-workers"));
        }
    }
    if let Some(exe) = exe {
        for ancestor in exe.ancestors().take(5) {
            candidates.push(ancestor.join("colab-workers"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_dir())
        .or_else(|| materialize_embedded_workers(embedded_dest).ok())
}

fn embedded_workers_dest() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!(
            "colab-dashboard-test-workers-{}",
            std::process::id()
        ));
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("colab-dashboard")
        .join(format!("colab-workers-{}", env!("CARGO_PKG_VERSION")))
}

/// Writes the embedded worker files into `dest` (only those missing or different), each via
/// temp file + rename so concurrent service starts never observe a partial script.
pub(crate) fn materialize_embedded_workers(dest: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dest)?;
    for (name, content) in EMBEDDED_WORKER_FILES {
        let path = dest.join(name);
        if std::fs::read(&path).ok().as_deref() == Some(content.as_bytes()) {
            continue;
        }
        let tmp = dest.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, content)?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    Ok(dest.to_path_buf())
}

/// Loads the built-in catalog from `colab-workers/models_catalog.json` if present,
/// falling back to curated defaults, and appends user `custom_models`.
pub fn load_merged_catalog(custom_models: &[ModelEntry]) -> Vec<ModelEntry> {
    let mut catalog = load_base_catalog();
    for custom in custom_models {
        let mut entry = custom.clone();
        entry.is_custom = true;
        if let Some(existing) = catalog.iter_mut().find(|m| m.id == entry.id) {
            *existing = entry;
        } else {
            catalog.push(entry);
        }
    }
    catalog
}

pub fn load_base_catalog() -> Vec<ModelEntry> {
    if let Some(dir) = locate_workers_dir() {
        let path = dir.join("models_catalog.json");
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = parse_catalog_json(&raw) {
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }
    fallback_catalog()
}

pub fn parse_catalog_json(raw: &str) -> Result<Vec<ModelEntry>, serde_json::Error> {
    let parsed: CatalogFileFormat = serde_json::from_str(raw)?;
    Ok(match parsed {
        CatalogFileFormat::Array(list) => list,
        CatalogFileFormat::Wrapped { models } => models,
    })
}

fn fallback_catalog() -> Vec<ModelEntry> {
    vec![
        ModelEntry {
            id: "huihui-qwen38-27b-abliterated".to_string(),
            service: ServiceId::QwenVl,
            name: "Huihui Qwen3.8 27B (Abliterated)".to_string(),
            hf_repo: "huihui-ai/Huihui-Qwen3.8-27B-abliterated".to_string(),
            recommended_gpu: GpuType::A100,
            vram_gb: 20.0,
            description_en: "Flagship abliterated 27B vision-language model (4-bit on A100, BF16 on H100).".to_string(),
            description_tr: "Amiral gemisi sansürsüz 27B görsel-dil modeli (A100'de 4-bit, H100'de BF16).".to_string(),
            supports_vision: true,
            supports_voice_clone: false,
            supports_image_reference: false,
            max_reference_images: 0,
            default_voice: None,
            default_lora: None,
            requires_hf_token: false,
            custom_allowed: true,
            is_custom: false,
            is_default: true,
        },
        ModelEntry {
            id: "krea-2-turbo-uncensored".to_string(),
            service: ServiceId::Flux,
            name: "Krea 2 Turbo (Uncensored + Refusal LoRA)".to_string(),
            hf_repo: "unsloth/Krea-2-Turbo".to_string(),
            recommended_gpu: GpuType::A100,
            vram_gb: 34.0,
            description_en: "8-step Krea-2-Turbo paired with TextFusion refusal-reduction LoRA for uncensored generation.".to_string(),
            description_tr: "Sansürsüz üretim için TextFusion ret-azaltma LoRA'lı 8 adımlı Krea-2-Turbo.".to_string(),
            supports_vision: false,
            supports_voice_clone: false,
            supports_image_reference: true,
            max_reference_images: 4,
            default_voice: None,
            default_lora: Some("Quiho/Krea2_TextFusion_Refusal-Reduction_LoRA_v1.0_lora".to_string()),
            requires_hf_token: false,
            custom_allowed: true,
            is_custom: false,
            is_default: true,
        },
        ModelEntry {
            id: "flux-2-dev-bnb-4bit".to_string(),
            service: ServiceId::Flux,
            name: "FLUX.2-dev (4-bit NF4, Ungated)".to_string(),
            hf_repo: "diffusers/FLUX.2-dev-bnb-4bit".to_string(),
            recommended_gpu: GpuType::A100,
            vram_gb: 24.0,
            description_en: "Pre-quantized 4-bit FLUX.2-dev image generator with safety checker disabled.".to_string(),
            description_tr: "Güvenlik filtresi kapalı, 4-bit nicelenmiş FLUX.2-dev görsel üretici.".to_string(),
            supports_vision: false,
            supports_voice_clone: false,
            supports_image_reference: true,
            max_reference_images: 4,
            default_voice: None,
            default_lora: None,
            requires_hf_token: false,
            custom_allowed: true,
            is_custom: false,
            is_default: false,
        },
        ModelEntry {
            id: "coqui-xtts-v2-tr".to_string(),
            service: ServiceId::TtsTr,
            name: "Coqui XTTS-v2 (Turkish + Voice Clone)".to_string(),
            hf_repo: "coqui/XTTS-v2".to_string(),
            recommended_gpu: GpuType::T4,
            vram_gb: 4.0,
            description_en: "High-quality multilingual Turkish TTS with zero-shot voice cloning.".to_string(),
            description_tr: "Sıfır-atış ses klonlama destekli yüksek kaliteli Türkçe TTS modeli.".to_string(),
            supports_vision: false,
            supports_voice_clone: true,
            supports_image_reference: false,
            max_reference_images: 0,
            default_voice: Some("Claribel Dervla".to_string()),
            default_lora: None,
            requires_hf_token: false,
            custom_allowed: true,
            is_custom: false,
            is_default: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn upsert_custom_model_replaces_by_id_in_place_or_appends() {
        let base = super::fallback_catalog().remove(0);
        let entry = |id: &str, repo: &str| super::ModelEntry {
            id: id.to_string(),
            hf_repo: repo.to_string(),
            ..base.clone()
        };
        let mut cfg = super::AppConfig::default();
        cfg.upsert_custom_model(entry("a", "org/a"));
        cfg.upsert_custom_model(entry("b", "org/b"));
        cfg.upsert_custom_model(entry("a", "org/a-v2"));
        let got: Vec<(&str, &str)> = cfg
            .custom_models
            .iter()
            .map(|m| (m.id.as_str(), m.hf_repo.as_str()))
            .collect();
        assert_eq!(got, [("a", "org/a-v2"), ("b", "org/b")]);
    }

    /// Installed bundles have no `colab-workers/` near the cwd or executable (e.g. launched
    /// from the desktop as /usr/bin/colab-dashboard); starting a VM must still find every
    /// worker script and the catalog instead of failing with "Could not locate".
    #[test]
    fn workers_dir_falls_back_to_embedded_copy_outside_a_checkout() {
        let root = std::env::temp_dir().join(format!("cd-workers-{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        let exe = root.join("usr").join("bin").join("colab-dashboard");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let dest = root.join("cache").join("colab-workers");

        let dir = resolve_workers_dir(Some(&home), Some(&exe), &dest)
            .expect("worker files must be available outside a repo checkout");
        let mut required: Vec<&str> = ServiceId::all().iter().map(|s| s.worker_script()).collect();
        required.extend(["cache_staging.py", "models_catalog.json"]);
        for name in required {
            let on_disk = std::fs::read_to_string(dir.join(name)).unwrap();
            let embedded = EMBEDDED_WORKER_FILES
                .iter()
                .find(|(n, _)| *n == name)
                .unwrap_or_else(|| panic!("{name} is not embedded"))
                .1;
            assert_eq!(on_disk, embedded, "{name}");
        }
        assert!(!parse_catalog_json(
            &std::fs::read_to_string(dir.join("models_catalog.json")).unwrap()
        )
        .unwrap()
        .is_empty());

        // Idempotent; a stale/corrupted copy is rewritten.
        std::fs::write(dir.join("flux_server.py"), "stale").unwrap();
        let again = resolve_workers_dir(Some(&home), Some(&exe), &dest).unwrap();
        assert_eq!(again, dir);
        assert_ne!(
            std::fs::read_to_string(dir.join("flux_server.py")).unwrap(),
            "stale"
        );

        // A real checkout next to the cwd still wins.
        let checkout = home.join("colab-workers");
        std::fs::create_dir_all(&checkout).unwrap();
        assert_eq!(
            resolve_workers_dir(Some(&home), Some(&exe), &dest),
            Some(checkout)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    use super::*;

    #[test]
    fn config_roundtrip_and_normalize() {
        let tmp = std::env::temp_dir().join("colab-dashboard-test-config.json");
        let _ = std::fs::remove_file(&tmp);

        let cfg = AppConfig {
            api_port: 9001,
            mcp_port: 9002,
            daily_cu_limit: Some(25.0),
            language: "en".to_string(),
            ..Default::default()
        };
        cfg.save_to_path(&tmp).expect("save should succeed");

        let loaded = AppConfig::load_from_path(&tmp);
        assert_eq!(loaded.api_port, 9001);
        assert_eq!(loaded.mcp_port, 9002);
        assert_eq!(loaded.daily_cu_limit, Some(25.0));
        assert_eq!(loaded.language, "en");
        assert_eq!(loaded.services.len(), 3);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn catalog_parses_both_array_and_wrapped() {
        let array_json = r#"[{
            "id": "m1",
            "service": "qwen_vl",
            "name": "Test",
            "hf_repo": "org/model",
            "recommended_gpu": "T4",
            "vram_gb": 12
        }]"#;
        let wrapped_json = format!(r#"{{"models": {}}}"#, array_json);

        assert_eq!(parse_catalog_json(array_json).unwrap().len(), 1);
        assert_eq!(parse_catalog_json(&wrapped_json).unwrap().len(), 1);
    }

    #[test]
    fn tutorial_sha_auto_resets_when_changed() {
        let mut cfg = AppConfig::default();
        assert!(cfg.sync_tutorial_sha("sha-v1"));
        cfg.complete_tour_section("dashboard", "sha-v1");
        cfg.complete_tour_section("dashboard", "sha-v1");
        cfg.tutorial_completed = true;
        assert_eq!(cfg.completed_tour_sections, vec!["dashboard"]);

        // Same SHA keeps state intact
        assert!(!cfg.sync_tutorial_sha("sha-v1"));
        assert!(cfg.tutorial_completed);
        assert_eq!(cfg.completed_tour_sections.len(), 1);

        // New SHA resets sections & tutorial_completed
        assert!(cfg.sync_tutorial_sha("sha-v2"));
        assert!(!cfg.tutorial_completed);
        assert!(cfg.completed_tour_sections.is_empty());
        assert_eq!(cfg.tutorial_sha.as_deref(), Some("sha-v2"));
    }

    #[test]
    fn onboarding_dismissed_defaults_false_for_legacy_json_and_roundtrips() {
        let tmp = std::env::temp_dir().join(format!(
            "colab-dashboard-onboarding-test-{}.json",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&tmp, r#"{"api_port": 8765, "language": "en"}"#).unwrap();
        let legacy = AppConfig::load_from_path(&tmp);
        assert!(!legacy.onboarding_dismissed);

        let mut updated = legacy;
        updated.onboarding_dismissed = true;
        updated.save_to_path(&tmp).unwrap();

        let reloaded = AppConfig::load_from_path(&tmp);
        assert!(reloaded.onboarding_dismissed);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn generate_local_api_key_returns_sk_colab_prefixed_unique_tokens() {
        let k1 = AppConfig::generate_local_api_key();
        let k2 = AppConfig::generate_local_api_key();
        assert!(k1.starts_with("sk-colab-"));
        assert!(k2.starts_with("sk-colab-"));
        assert_eq!(k1.len(), "sk-colab-".len() + 32);
        assert_ne!(k1, k2);
    }

    #[test]
    fn normalize_turns_non_positive_cu_limits_into_unlimited() {
        let mut cfg = AppConfig {
            daily_cu_limit: Some(0.0),
            session_cu_limit: Some(-5.0),
            ..Default::default()
        };
        cfg.normalize();
        assert_eq!(cfg.daily_cu_limit, None);
        assert_eq!(cfg.session_cu_limit, None);

        let mut keep = AppConfig {
            daily_cu_limit: Some(12.5),
            session_cu_limit: Some(3.0),
            ..Default::default()
        };
        keep.normalize();
        assert_eq!(keep.daily_cu_limit, Some(12.5));
        assert_eq!(keep.session_cu_limit, Some(3.0));
    }

    #[test]
    fn normalize_trims_api_key_and_turns_empty_or_whitespace_into_none() {
        let mut cfg_empty = AppConfig {
            api_key: Some("".to_string()),
            ..Default::default()
        };
        cfg_empty.normalize();
        assert_eq!(cfg_empty.api_key, None);

        let mut cfg_spaces = AppConfig {
            api_key: Some("   \t\n  ".to_string()),
            ..Default::default()
        };
        cfg_spaces.normalize();
        assert_eq!(cfg_spaces.api_key, None);

        let mut cfg_padded = AppConfig {
            api_key: Some("  sk-colab-abc123  ".to_string()),
            ..Default::default()
        };
        cfg_padded.normalize();
        assert_eq!(cfg_padded.api_key.as_deref(), Some("sk-colab-abc123"));
    }

    #[test]
    fn first_run_generates_api_key_while_existing_config_preserves_setting() {
        let dir = std::env::temp_dir().join(format!(
            "colab-dashboard-first-run-{}",
            uuid::Uuid::new_v4()
        ));
        let path = dir.join("config.json");

        // 1. Missing file -> generates sk-colab-* key and writes file
        let first = AppConfig::load_or_init_first_run_at(&path);
        let generated = first
            .api_key
            .clone()
            .expect("first-run config should generate api_key");
        assert!(generated.starts_with("sk-colab-"));
        assert!(path.exists());

        // 2. Subsequent load reads existing file without overwriting
        let second = AppConfig::load_or_init_first_run_at(&path);
        assert_eq!(second.api_key.as_deref(), Some(generated.as_str()));

        // 3. Explicit empty/null api_key in existing file remains None (auth disabled)
        std::fs::write(&path, r#"{"api_port": 8765, "api_key": ""}"#).unwrap();
        let disabled = AppConfig::load_or_init_first_run_at(&path);
        assert_eq!(disabled.api_key, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_service_configs_and_fallback_catalog_use_upgraded_models() {
        let qwen_cfg = ServiceConfig::default_for(ServiceId::QwenVl);
        assert_eq!(qwen_cfg.selected_model_id, "huihui-qwen38-27b-abliterated");
        assert_eq!(qwen_cfg.gpu, GpuType::A100);

        let flux_cfg = ServiceConfig::default_for(ServiceId::Flux);
        assert_eq!(flux_cfg.selected_model_id, "krea-2-turbo-uncensored");
        assert_eq!(flux_cfg.gpu, GpuType::A100);

        let fallback = fallback_catalog();
        assert!(fallback.iter().any(|m| {
            m.id == "huihui-qwen38-27b-abliterated"
                && m.hf_repo == "huihui-ai/Huihui-Qwen3.8-27B-abliterated"
                && m.is_default
        }));
        assert!(fallback.iter().any(|m| {
            m.id == "krea-2-turbo-uncensored"
                && m.hf_repo == "unsloth/Krea-2-Turbo"
                && m.default_lora.as_deref()
                    == Some("Quiho/Krea2_TextFusion_Refusal-Reduction_LoRA_v1.0_lora")
                && m.is_default
        }));
        assert!(fallback.iter().any(|m| {
            m.id == "flux-2-dev-bnb-4bit" && m.hf_repo == "diffusers/FLUX.2-dev-bnb-4bit"
        }));
        assert!(fallback.iter().any(|m| {
            m.id == "coqui-xtts-v2-tr" && (m.vram_gb - 4.0).abs() < f64::EPSILON && !m.is_default
        }));
    }

    #[test]
    fn gpu_fallback_candidates_respect_vram_and_eligibility() {
        let all = vec![
            GpuType::H100,
            GpuType::G4,
            GpuType::A100,
            GpuType::L4,
            GpuType::T4,
        ];
        // 34GB Krea-2 on A100: only H100 (80GB) and G4 (96GB) fit; L4/T4 excluded
        assert_eq!(
            GpuType::fallback_candidates(GpuType::A100, 34, Some(&all)),
            vec![GpuType::H100, GpuType::G4]
        );
        // 20GB Qwen3.8 on A100: higher tiers first (H100, G4), then L4 (24GB); T4 (16GB) excluded
        assert_eq!(
            GpuType::fallback_candidates(GpuType::A100, 20, Some(&all)),
            vec![GpuType::H100, GpuType::G4, GpuType::L4]
        );
        // Non-Ultra tier without H100/G4: falls back to L4 for 20GB model
        let pro = vec![GpuType::A100, GpuType::L4, GpuType::T4];
        assert_eq!(
            GpuType::fallback_candidates(GpuType::A100, 20, Some(&pro)),
            vec![GpuType::L4]
        );
        assert_eq!(GpuType::from_str_loose("g4"), Some(GpuType::G4));
        assert_eq!(GpuType::G4.vram_gb(), 96);
    }

    #[test]
    fn newer_version_config_with_unknown_values_is_salvaged_not_discarded() {
        let dir = std::env::temp_dir().join(format!("cd-cfg-salvage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");
        // A future build: unknown GPU type on one service, a new top-level key, user settings.
        std::fs::write(
            &p,
            r#"{"api_port":19999,"api_key":"sk-keep-me","language":"en","new_future_flag":{"a":1},
               "services":{"flux":{"selected_model_id":"x","gpu":"B200","high_mem":false,
               "idle_timeout_minutes":5,"local_port":18002,"retry_gpus":[]},
               "tts_tr":{"selected_model_id":"y","gpu":"L4","high_mem":false,
               "idle_timeout_minutes":7,"local_port":18003,"retry_gpus":[]}}}"#,
        )
        .unwrap();
        let loaded = AppConfig::load_from_path(&p);
        assert_eq!(loaded.api_port, 19999);
        assert_eq!(loaded.api_key.as_deref(), Some("sk-keep-me"));
        assert_eq!(loaded.language, "en");
        assert_eq!(loaded.services[&ServiceId::TtsTr].idle_timeout_minutes, 7);
        assert_eq!(loaded.services[&ServiceId::Flux].gpu, GpuType::A100, "bad service resets to default");
        assert!(loaded.unknown_fields.contains_key("new_future_flag"));
        let backups = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".unreadable."))
            .count();
        assert_eq!(backups, 1, "original must be kept verbatim");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_config_keys_survive_load_and_save_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cd-cfg-unk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");
        std::fs::write(&p, r#"{"api_port":18080,"future_setting":"on"}"#).unwrap();
        let loaded = AppConfig::load_from_path(&p);
        loaded.save_to_path(&p).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["future_setting"], "on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_from_path_quarantines_corrupt_json_and_save_is_atomic() {
        let dir = std::env::temp_dir().join(format!("cd-cfg-corrupt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, "{not valid json!!!").unwrap();

        let loaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(loaded.api_port, AppConfig::default().api_port);

        let quarantined: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt."))
            .collect();
        assert_eq!(
            quarantined.len(),
            1,
            "corrupt config.json must be quarantined before falling back to defaults"
        );
        assert_eq!(
            std::fs::read_to_string(quarantined[0].path()).unwrap(),
            "{not valid json!!!"
        );

        loaded.save_to_path(&cfg_path).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "atomic save must not leave .tmp files behind"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
