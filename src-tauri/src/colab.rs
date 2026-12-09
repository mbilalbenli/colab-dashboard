use crate::accounts::ColabAccountContext;
use crate::config::{locate_workers_dir, GpuType, ServiceId};
use crate::state::{
    configure_detached_session, kill_child_group, kill_process_group_sync,
    register_pgid_in_registry, unregister_pgid_in_registry, AppState, BootStage, ColabSetupStatus,
    DriveConnectionState, DriveStatus, LogLevel, ManagedChild, ServiceStatus, UsageSnapshot,
    VmResources,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{oneshot, watch, Mutex};
use tokio::time::{timeout, Instant};

#[cfg(target_os = "windows")]
const SSH_NULL_HOSTS: &str = "NUL";
#[cfg(not(target_os = "windows"))]
const SSH_NULL_HOSTS: &str = "/dev/null";

pub const DEFAULT_SSH_LAUNCH_TIMEOUT_SECS: u64 = 120;
pub const DEFAULT_EXEC_LAUNCH_TIMEOUT_SECS: u64 = 30;
const MAX_SSH_LAUNCH_ATTEMPTS: usize = 2;
const MAX_TUNNEL_SPAWN_ATTEMPTS: usize = 2;

pub fn ssh_launch_timeout_secs() -> u64 {
    crate::state::parse_positive_u64_env(
        std::env::var("COLAB_SSH_LAUNCH_TIMEOUT_SECS").ok().as_deref(),
        DEFAULT_SSH_LAUNCH_TIMEOUT_SECS,
    )
}

fn apply_non_interactive_ssh_env(cmd: &mut Command, strip_display: bool) {
    cmd.env("SSH_ASKPASS_REQUIRE", "never")
        .env("SSH_ASKPASS", "")
        .env("GIT_TERMINAL_PROMPT", "0");
    if strip_display {
        cmd.env_remove("DISPLAY");
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSessionInfo {
    pub name: String,
    pub endpoint: Option<String>,
    pub hardware: Option<String>,
    pub shape: Option<String>,
    pub variant: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedProgress {
    pub stage: Option<BootStage>,
    pub percent: Option<f32>,
    pub detail: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ColabProgressJson {
    stage: Option<String>,
    percent: Option<f32>,
    detail: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub(crate) struct WorkerHealthResourcesPayload {
    #[serde(default)]
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub gpu_model: Option<String>,
    #[serde(default)]
    pub gpu: Option<serde_json::Value>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub gpu_type: Option<String>,
    #[serde(default)]
    pub vram_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_used_mib: Option<serde_json::Value>,
    #[serde(default)]
    pub gpu_memory_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_used_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_used_bytes: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_total_mib: Option<serde_json::Value>,
    #[serde(default)]
    pub gpu_memory_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_total_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub vram_total_bytes: Option<serde_json::Value>,
    #[serde(default)]
    pub ram_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub system_ram_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub memory_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub mem_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub ram_used_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub system_ram_used_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub memory_used_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub ram_used_bytes: Option<serde_json::Value>,
    #[serde(default)]
    pub ram_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub system_ram_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub memory_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub mem_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub ram_total_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub system_ram_total_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub memory_total_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub ram_total_bytes: Option<serde_json::Value>,
    #[serde(default)]
    pub disk_used_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub storage_used_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub disk_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub storage_used_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub disk_used_bytes: Option<serde_json::Value>,
    #[serde(default)]
    pub disk_total_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub storage_total_gb: Option<serde_json::Value>,
    #[serde(default)]
    pub disk_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub storage_total_mb: Option<serde_json::Value>,
    #[serde(default)]
    pub disk_total_bytes: Option<serde_json::Value>,
    #[serde(default)]
    pub cpu_cores: Option<serde_json::Value>,
    #[serde(default)]
    pub cpu_count: Option<serde_json::Value>,
    #[serde(default)]
    pub cores: Option<serde_json::Value>,
    #[serde(default)]
    pub cpus: Option<serde_json::Value>,
    #[serde(default)]
    pub num_cpus: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub(crate) struct WorkerHealthResponse {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub loaded: Option<bool>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub percent: Option<f32>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub resources: Option<WorkerHealthResourcesPayload>,
    #[serde(default)]
    pub system_resources: Option<WorkerHealthResourcesPayload>,
    #[serde(default)]
    pub vm_resources: Option<WorkerHealthResourcesPayload>,
    #[serde(default)]
    pub hardware: Option<WorkerHealthResourcesPayload>,
    #[serde(default)]
    pub telemetry: Option<WorkerHealthResourcesPayload>,
    #[serde(flatten)]
    pub flat_resources: WorkerHealthResourcesPayload,
}

fn parse_lenient_f64(val: Option<&serde_json::Value>) -> Option<f64> {
    let v = val?;
    let parsed = match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    if parsed.is_finite() && parsed >= 0.0 {
        Some(parsed)
    } else {
        None
    }
}

fn parse_lenient_u32(val: Option<&serde_json::Value>) -> Option<u32> {
    let f = parse_lenient_f64(val)?;
    if f <= u32::MAX as f64 {
        Some(f.trunc() as u32)
    } else {
        None
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn non_empty_str(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn pick_mb_and_gb<'a, I>(
    containers: &[&'a WorkerHealthResourcesPayload],
    extract_mb: impl Fn(&'a WorkerHealthResourcesPayload) -> I,
    extract_gb: impl Fn(&'a WorkerHealthResourcesPayload) -> Option<&'a serde_json::Value>,
    extract_bytes: impl Fn(&'a WorkerHealthResourcesPayload) -> Option<&'a serde_json::Value>,
) -> (Option<f64>, Option<f64>)
where
    I: IntoIterator<Item = Option<&'a serde_json::Value>>,
{
    let mut mb_val: Option<f64> = None;
    let mut gb_val: Option<f64> = None;
    let mut bytes_val: Option<f64> = None;

    for c in containers {
        if mb_val.is_none() {
            for candidate in extract_mb(c) {
                if let Some(v) = parse_lenient_f64(candidate) {
                    mb_val = Some(v);
                    break;
                }
            }
        }
        if gb_val.is_none() {
            if let Some(v) = parse_lenient_f64(extract_gb(c)) {
                gb_val = Some(v);
            }
        }
        if bytes_val.is_none() {
            if let Some(v) = parse_lenient_f64(extract_bytes(c)) {
                bytes_val = Some(v);
            }
        }
    }

    let final_mb = mb_val
        .or_else(|| gb_val.map(|g| round1(g * 1024.0)))
        .or_else(|| bytes_val.map(|b| round1(b / 1_048_576.0)));
    let final_gb = gb_val
        .or_else(|| mb_val.map(|m| round2(m / 1024.0)))
        .or_else(|| bytes_val.map(|b| round2(b / 1_073_741_824.0)));

    (final_mb, final_gb)
}

pub(crate) fn extract_vm_resources_from_health(
    health: &WorkerHealthResponse,
) -> Option<VmResources> {
    let mut containers: Vec<&WorkerHealthResourcesPayload> = Vec::with_capacity(6);
    if let Some(ref c) = health.resources {
        containers.push(c);
    }
    if let Some(ref c) = health.system_resources {
        containers.push(c);
    }
    if let Some(ref c) = health.vm_resources {
        containers.push(c);
    }
    if let Some(ref c) = health.hardware {
        containers.push(c);
    }
    if let Some(ref c) = health.telemetry {
        containers.push(c);
    }
    containers.push(&health.flat_resources);

    let gpu = containers.iter().find_map(|c| {
        non_empty_str(c.gpu_model.as_deref())
            .or_else(|| non_empty_str(c.gpu_name.as_deref()))
            .or_else(|| non_empty_str(c.device_name.as_deref()))
            .or_else(|| non_empty_str(c.gpu_type.as_deref()))
            .or_else(|| non_empty_str(c.gpu.as_ref().and_then(|v| v.as_str())))
    });

    let (vram_used_mb, vram_used_gb) = pick_mb_and_gb(
        &containers,
        |c| {
            [
                c.vram_used_mb.as_ref(),
                c.vram_used_mib.as_ref(),
                c.gpu_memory_used_mb.as_ref(),
            ]
        },
        |c| c.vram_used_gb.as_ref(),
        |c| c.vram_used_bytes.as_ref(),
    );

    let (mut vram_total_mb, mut vram_total_gb) = pick_mb_and_gb(
        &containers,
        |c| {
            [
                c.vram_total_mb.as_ref(),
                c.vram_total_mib.as_ref(),
                c.gpu_memory_total_mb.as_ref(),
            ]
        },
        |c| c.vram_total_gb.as_ref(),
        |c| c.vram_total_bytes.as_ref(),
    );

    // Legacy `vram_gb` fallback only if explicit total fields are absent AND `vram_gb > 0.0`
    if vram_total_mb.is_none() && vram_total_gb.is_none() {
        if let Some(legacy_gb) = containers
            .iter()
            .find_map(|c| parse_lenient_f64(c.vram_gb.as_ref()).filter(|&v| v > 0.0))
        {
            vram_total_gb = Some(round2(legacy_gb));
            vram_total_mb = Some(round1(legacy_gb * 1024.0));
        }
    }

    let (ram_used_mb, ram_used_gb) = pick_mb_and_gb(
        &containers,
        |c| {
            [
                c.ram_used_mb.as_ref(),
                c.system_ram_used_mb.as_ref(),
                c.memory_used_mb.as_ref(),
                c.mem_used_mb.as_ref(),
            ]
        },
        |c| {
            c.ram_used_gb
                .as_ref()
                .or(c.system_ram_used_gb.as_ref())
                .or(c.memory_used_gb.as_ref())
        },
        |c| c.ram_used_bytes.as_ref(),
    );

    let (ram_total_mb, ram_total_gb) = pick_mb_and_gb(
        &containers,
        |c| {
            [
                c.ram_total_mb.as_ref(),
                c.system_ram_total_mb.as_ref(),
                c.memory_total_mb.as_ref(),
                c.mem_total_mb.as_ref(),
            ]
        },
        |c| {
            c.ram_total_gb
                .as_ref()
                .or(c.system_ram_total_gb.as_ref())
                .or(c.memory_total_gb.as_ref())
        },
        |c| c.ram_total_bytes.as_ref(),
    );

    let (_, disk_used_gb) = pick_mb_and_gb(
        &containers,
        |c| [c.disk_used_mb.as_ref(), c.storage_used_mb.as_ref()],
        |c| c.disk_used_gb.as_ref().or(c.storage_used_gb.as_ref()),
        |c| c.disk_used_bytes.as_ref(),
    );

    let (_, disk_total_gb) = pick_mb_and_gb(
        &containers,
        |c| [c.disk_total_mb.as_ref(), c.storage_total_mb.as_ref()],
        |c| c.disk_total_gb.as_ref().or(c.storage_total_gb.as_ref()),
        |c| c.disk_total_bytes.as_ref(),
    );

    let cpu_cores = containers.iter().find_map(|c| {
        parse_lenient_u32(c.cpu_cores.as_ref())
            .or_else(|| parse_lenient_u32(c.cpu_count.as_ref()))
            .or_else(|| parse_lenient_u32(c.cores.as_ref()))
            .or_else(|| parse_lenient_u32(c.cpus.as_ref()))
            .or_else(|| parse_lenient_u32(c.num_cpus.as_ref()))
    });

    if gpu.is_none()
        && vram_used_mb.is_none()
        && vram_total_mb.is_none()
        && vram_used_gb.is_none()
        && vram_total_gb.is_none()
        && ram_used_mb.is_none()
        && ram_total_mb.is_none()
        && ram_used_gb.is_none()
        && ram_total_gb.is_none()
        && disk_used_gb.is_none()
        && disk_total_gb.is_none()
        && cpu_cores.is_none()
    {
        return None;
    }

    Some(VmResources {
        gpu_name: gpu.clone(),
        gpu_model: gpu,
        vram_used_mb,
        vram_total_mb,
        vram_used_gb,
        vram_total_gb,
        ram_used_mb,
        ram_total_mb,
        ram_used_gb,
        ram_total_gb,
        disk_used_gb,
        disk_total_gb,
        cpu_cores,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WorkerHealthEval {
    Ready,
    Loading {
        stage: BootStage,
        percent: Option<f32>,
        detail: Option<String>,
    },
    Error(String),
}

pub(crate) fn evaluate_worker_health(health: &WorkerHealthResponse) -> WorkerHealthEval {
    let status_lower = health.status.trim().to_ascii_lowercase();
    let stage_lower = health
        .stage
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    if status_lower == "error"
        || stage_lower.as_deref() == Some("error")
        || health
            .error
            .as_deref()
            .map(|e| !e.trim().is_empty())
            .unwrap_or(false)
    {
        let msg = health
            .error
            .clone()
            .filter(|e| !e.trim().is_empty())
            .or_else(|| health.detail.clone().filter(|d| !d.trim().is_empty()))
            .unwrap_or_else(|| "Remote worker reported error".to_string());
        return WorkerHealthEval::Error(msg);
    }

    if health.loaded == Some(true) || (health.loaded.is_none() && status_lower == "ok") {
        return WorkerHealthEval::Ready;
    }

    let mapped_stage = stage_lower
        .as_deref()
        .and_then(parse_stage_str)
        .unwrap_or(BootStage::LoadingModel);
    WorkerHealthEval::Loading {
        stage: mapped_stage,
        percent: health.percent.map(|p| p.clamp(0.0, 100.0)),
        detail: health.detail.clone(),
    }
}

fn parse_stage_str(s: &str) -> Option<BootStage> {
    match s.trim().to_ascii_lowercase().as_str() {
        "idle" => Some(BootStage::Idle),
        "provisioning_vm" => Some(BootStage::ProvisioningVm),
        "mounting_drive" => Some(BootStage::MountingDrive),
        "uploading_worker" => Some(BootStage::UploadingWorker),
        "installing_deps" => Some(BootStage::InstallingDeps),
        "downloading_model" | "downloading" => Some(BootStage::DownloadingModel),
        "loading_model" => Some(BootStage::LoadingModel),
        "opening_tunnel" => Some(BootStage::OpeningTunnel),
        "health_check" | "starting" => Some(BootStage::HealthCheck),
        "ready" => Some(BootStage::Ready),
        "error" => Some(BootStage::Error),
        _ => None,
    }
}

fn extract_percent(line: &str) -> Option<f32> {
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'%' && idx > 0 {
            let mut start = idx;
            while start > 0 {
                let c = bytes[start - 1];
                if c.is_ascii_digit() || c == b'.' {
                    start -= 1;
                } else {
                    break;
                }
            }
            if start < idx {
                if let Ok(val) = line[start..idx].parse::<f32>() {
                    if (0.0..=100.0).contains(&val) {
                        return Some(val);
                    }
                }
            }
        }
    }
    None
}

/// Parses `[COLAB_PROGRESS] {...}` JSON lines and fallback percentage/tqdm/pip/loading lines.
pub fn parse_progress_line(line: &str) -> Option<ParsedProgress> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(pos) = trimmed.find("[COLAB_PROGRESS]") {
        let json_part = trimmed[pos + "[COLAB_PROGRESS]".len()..].trim();
        if let Ok(parsed) = serde_json::from_str::<ColabProgressJson>(json_part) {
            return Some(ParsedProgress {
                stage: parsed.stage.as_deref().and_then(parse_stage_str),
                percent: parsed.percent.map(|p| p.clamp(0.0, 100.0)),
                detail: parsed.detail,
            });
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    let pct = extract_percent(trimmed);

    if lower.contains("loading checkpoint shards") || lower.contains("loading pipeline components") || lower.contains("loading model") {
        return Some(ParsedProgress {
            stage: Some(BootStage::LoadingModel),
            percent: pct,
            detail: Some(trimmed.to_string()),
        });
    }

    if lower.contains("fetching") && lower.contains("files")
        || lower.contains("downloading") && (lower.contains("safetensors") || lower.contains("model") || pct.is_some())
        || (trimmed.contains("%|") && pct.is_some())
    {
        return Some(ParsedProgress {
            stage: Some(BootStage::DownloadingModel),
            percent: pct,
            detail: Some(trimmed.to_string()),
        });
    }

    if lower.contains("installing collected packages")
        || lower.contains("successfully installed")
        || lower.contains("collecting ")
        || lower.contains("requirement already satisfied")
    {
        return Some(ParsedProgress {
            stage: Some(BootStage::InstallingDeps),
            percent: pct,
            detail: Some(trimmed.to_string()),
        });
    }

    if let Some(p) = pct {
        return Some(ParsedProgress {
            stage: None,
            percent: Some(p),
            detail: Some(trimmed.to_string()),
        });
    }

    None
}

#[derive(Debug, Default)]
pub(crate) struct DriveAuthLineParser {
    awaiting_url: bool,
}

fn strip_ansi_csi(input: &str) -> String {
    if !input.contains('\x1b') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() {
                let b = bytes[i];
                if (0x20..=0x3F).contains(&b) {
                    i += 1;
                } else if (0x40..=0x7E).contains(&b) {
                    i += 1;
                    break;
                } else {
                    break;
                }
            }
            continue;
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn extract_http_url(line: &str) -> Option<String> {
    let idx = line.find("https://").or_else(|| line.find("http://"))?;
    let rest = &line[idx..];
    let url: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
    if url.len() > "http://".len() {
        Some(url)
    } else {
        None
    }
}

impl DriveAuthLineParser {
    pub(crate) fn feed_line(&mut self, line: &str) -> Option<String> {
        let cleaned = strip_ansi_csi(line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return None;
        }

        if trimmed.contains("REQUIRED: Google Drive Authorization needed")
            || trimmed.contains("Please visit:")
        {
            self.awaiting_url = true;
            if let Some(url) = extract_http_url(trimmed) {
                self.awaiting_url = false;
                return Some(url);
            }
            return None;
        }

        if self.awaiting_url {
            if let Some(url) = extract_http_url(trimmed) {
                self.awaiting_url = false;
                return Some(url);
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("mounted at /content/drive")
                || lower.contains("drive already mounted")
                || lower.starts_with("[colab] error")
                || lower.starts_with("[colab] failed")
                || lower.starts_with("error:")
            {
                self.awaiting_url = false;
            }
            return None;
        }

        if trimmed.starts_with("https://accounts.google.com/") {
            return extract_http_url(trimmed);
        }

        None
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DriveCheckJson {
    pub mounted: bool,
    #[serde(default)]
    pub used_gb: Option<f64>,
    #[serde(default)]
    pub total_gb: Option<f64>,
    #[serde(default)]
    pub cache_used_gb: Option<f64>,
}

pub(crate) fn parse_drive_check_details(stdout: &str) -> Result<DriveCheckJson, String> {
    for line in stdout.lines() {
        if let Some(json_part) = line.trim().strip_prefix("__COLAB_DRIVE_CHECK__") {
            return serde_json::from_str::<DriveCheckJson>(json_part)
                .map_err(|e| format!("Failed parsing Drive mount check output: {e}"));
        }
    }
    Err("Drive mount check produced no verification marker.".to_string())
}

/// Strips both ESC-prefixed ANSI codes and bare IPython SGR fragments like `[0;32m`.
pub(crate) fn strip_ipython_ansi(raw: &str) -> String {
    let first = crate::notifications::sanitize_notification_text(raw, 2000);
    let mut out = String::with_capacity(first.len());
    let bytes = first.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut j = i + 1;
            let mut has_digit = false;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
                if bytes[j].is_ascii_digit() {
                    has_digit = true;
                }
                j += 1;
            }
            if has_digit && j < bytes.len() && bytes[j] == b'm' {
                i = j + 1;
                continue;
            }
        }
        if let Some(ch) = first[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Formats noisy `colab drivemount` / IPython tracebacks into a clean single-sentence message.
pub(crate) fn format_drive_mount_error(tail: &str) -> String {
    let clean = strip_ipython_ansi(tail);
    let lower = clean.to_ascii_lowercase();
    if lower.contains("valueerror: mount failed")
        || lower.contains("drive-timeout")
        || lower.contains("raise valueerror('mount failed'")
    {
        return "Google Drive mount failed (Colab DriveFS rejected or timed out). Set up Permanent Drive (rclone) in Settings for automatic zero-prompt mounts, or verify your browser's primary Google account.".to_string();
    }
    if lower.contains("credential propagation") || lower.contains("unauthorized") {
        return "Google Drive authorization was not completed in time. Complete browser consent first or use Permanent Drive (rclone) in Settings.".to_string();
    }
    if clean.is_empty() {
        return "Google Drive did not mount at /content/drive.".to_string();
    }
    let truncated: String = clean.chars().take(220).collect();
    format!("Google Drive did not mount at /content/drive: {truncated}")
}

#[cfg(test)]
pub(crate) fn parse_drive_check_output(stdout: &str) -> Result<bool, String> {
    parse_drive_check_details(stdout).map(|d| d.mounted)
}

pub(crate) fn build_drive_cache_env_and_flag(
    service: ServiceId,
    use_drive_cache: bool,
    drive_verified_mounted: bool,
    drive_cache_path: &str,
) -> (Vec<String>, String) {
    let trimmed = drive_cache_path.trim().trim_end_matches('/');
    if !use_drive_cache || !drive_verified_mounted || trimmed.is_empty() {
        return (Vec::new(), String::new());
    }

    let hf_dir = format!("{trimmed}/hf");
    let torch_dir = format!("{trimmed}/torch");
    let xdg_dir = format!("{trimmed}/xdg");
    let mut envs = vec![
        format!("COLAB_DRIVE_CACHE_ROOT={}", shell_escape_single(trimmed)),
        format!("HF_HOME={}", shell_escape_single(&hf_dir)),
        format!("TORCH_HOME={}", shell_escape_single(&torch_dir)),
        format!("XDG_CACHE_HOME={}", shell_escape_single(&xdg_dir)),
    ];
    if service == ServiceId::TtsTr {
        let tts_home = format!("{trimmed}/tts");
        envs.push(format!("TTS_HOME={}", shell_escape_single(&tts_home)));
    }
    let cache_flag = format!(" --cache-dir {}", shell_escape_single(&hf_dir));
    (envs, cache_flag)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedUsage {
    pub balance_cu: Option<f64>,
    pub usage_rate_per_hour: Option<f64>,
    pub active_assignments: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColabInvoker {
    Native(PathBuf),
    #[cfg(target_os = "windows")]
    Wsl,
}

fn quote_cli_arg(raw: &str) -> String {
    if raw.contains(char::is_whitespace) {
        format!("\"{raw}\"")
    } else {
        raw.to_string()
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn merge_wslenv(existing: Option<&str>, entry: &str) -> String {
    let mut parts: Vec<String> = existing
        .unwrap_or("")
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let entry_key = entry.split('/').next().unwrap_or(entry);
    if !parts
        .iter()
        .any(|p| p.split('/').next().unwrap_or(p) == entry_key)
    {
        parts.push(entry.to_string());
    }
    parts.join(":")
}

impl ColabInvoker {
    pub fn build_command(&self) -> Command {
        match self {
            ColabInvoker::Native(bin) => Command::new(bin),
            #[cfg(target_os = "windows")]
            ColabInvoker::Wsl => {
                let mut cmd = Command::new("wsl");
                cmd.arg("colab");
                cmd
            }
        }
    }

    pub fn display_path(&self) -> String {
        match self {
            ColabInvoker::Native(bin) => bin.display().to_string(),
            #[cfg(target_os = "windows")]
            ColabInvoker::Wsl => "wsl colab".to_string(),
        }
    }

    pub fn apply_auth_to_command(&self, cmd: &mut Command, auth: Option<&ColabAccountContext>) {
        let Some(ctx) = auth else {
            return;
        };
        let sessions = self.format_local_path(&ctx.sessions_path);
        cmd.args(["--auth", "adc", "--config", &sessions]);
        self.apply_auth_to_ssh_command(cmd, auth);
    }

    pub fn apply_auth_to_ssh_command(&self, cmd: &mut Command, auth: Option<&ColabAccountContext>) {
        let Some(ctx) = auth else {
            return;
        };
        let creds = self.format_local_path(&ctx.authorized_user_path);
        cmd.env("GOOGLE_APPLICATION_CREDENTIALS", &creds);
        #[cfg(target_os = "windows")]
        if matches!(self, ColabInvoker::Wsl) {
            let merged = merge_wslenv(
                std::env::var("WSLENV").ok().as_deref(),
                "GOOGLE_APPLICATION_CREDENTIALS",
            );
            cmd.env("WSLENV", merged);
        }
    }

    pub fn proxy_command_for_session(&self, session_name: &str) -> String {
        self.proxy_command_for_session_with_auth(session_name, None)
    }

    pub fn proxy_command_for_session_with_auth(
        &self,
        session_name: &str,
        auth: Option<&ColabAccountContext>,
    ) -> String {
        let auth_prefix = match auth {
            Some(ctx) => {
                let sessions = quote_cli_arg(&self.format_local_path(&ctx.sessions_path));
                format!("--auth adc --config {sessions} ")
            }
            None => String::new(),
        };
        match self {
            ColabInvoker::Native(bin) => {
                let raw = bin.display().to_string();
                let quoted = quote_cli_arg(&raw);
                format!("{quoted} {auth_prefix}ssh --proxy-mode -s {session_name}")
            }
            #[cfg(target_os = "windows")]
            ColabInvoker::Wsl => format!("wsl colab {auth_prefix}ssh --proxy-mode -s {session_name}"),
        }
    }

    pub fn format_local_path(&self, path: &std::path::Path) -> String {
        match self {
            ColabInvoker::Native(_) => path.display().to_string(),
            #[cfg(target_os = "windows")]
            ColabInvoker::Wsl => windows_path_to_wsl(path),
        }
    }
}

/// Resolves the first available SSH private key matching `google-colab-cli`'s default order.
pub fn resolve_ssh_identity() -> Option<PathBuf> {
    let ssh_dir = dirs::home_dir()?.join(".ssh");
    resolve_ssh_identity_in(&ssh_dir)
}

pub(crate) fn resolve_ssh_identity_in(ssh_dir: &std::path::Path) -> Option<PathBuf> {
    for name in ["id_ed25519", "id_ecdsa"] {
        let candidate = ssh_dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_path_to_wsl(path: &std::path::Path) -> String {
    let raw = path.display().to_string();
    let normalized = raw.replace('\\', "/");
    let bytes = normalized.as_bytes();
    if bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'/' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        format!("/mnt/{drive}/{}", &normalized[3..])
    } else {
        normalized
    }
}

/// Resolves the native `colab` CLI binary using PATH first, then standard user-local bin dirs.
pub fn resolve_colab_bin() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            #[cfg(windows)]
            {
                for name in ["colab.exe", "colab.cmd", "colab.bat", "colab"] {
                    let candidate = dir.join(name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let candidate = dir.join("colab");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let fallback = home.join(".local").join("bin").join("colab");
        if fallback.is_file() {
            return Some(fallback);
        }
        #[cfg(windows)]
        {
            let fallback_exe = home.join(".local").join("bin").join("colab.exe");
            if fallback_exe.is_file() {
                return Some(fallback_exe);
            }
        }
    }

    None
}

/// Resolves `colab` natively, or gracefully falls back to `wsl colab` on Windows when WSL2 is available.
pub fn resolve_colab_invoker() -> Option<ColabInvoker> {
    if let Some(bin) = resolve_colab_bin() {
        return Some(ColabInvoker::Native(bin));
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                if dir.join("wsl.exe").is_file() {
                    return Some(ColabInvoker::Wsl);
                }
            }
        }
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            let wsl = PathBuf::from(sys_root).join("System32").join("wsl.exe");
            if wsl.is_file() {
                return Some(ColabInvoker::Wsl);
            }
        }
    }

    None
}

struct ProcessGroupDropGuard {
    pid: Option<u32>,
    registry: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
}

impl ProcessGroupDropGuard {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            registry: None,
        }
    }

    fn new_tracked(pid: Option<u32>, registry: Arc<std::sync::Mutex<HashSet<u32>>>) -> Self {
        if let Some(p) = pid {
            register_pgid_in_registry(&registry, p);
        }
        Self {
            pid,
            registry: Some(registry),
        }
    }

    fn disarm(&mut self) {
        if let (Some(p), Some(reg)) = (self.pid.take(), self.registry.take()) {
            unregister_pgid_in_registry(&reg, p);
        } else {
            self.pid = None;
            self.registry = None;
        }
    }
}

impl Drop for ProcessGroupDropGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take() {
            kill_process_group_sync(pid);
            if let Some(reg) = self.registry.take() {
                unregister_pgid_in_registry(&reg, pid);
            }
        }
    }
}

pub(crate) async fn is_service_cancelled(state: &Arc<AppState>, service: ServiceId) -> bool {
    let services = state.services.read().await;
    matches!(
        services.get(&service).map(|s| s.status),
        Some(ServiceStatus::Stopping | ServiceStatus::Sleeping)
    )
}

async fn wait_for_service_cancel(
    cancel_rx: &mut watch::Receiver<u64>,
    state: &Arc<AppState>,
    service: ServiceId,
) {
    loop {
        if is_service_cancelled(state, service).await {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn wait_for_optional_drive_service_cancel(
    cancel_rx: &mut Option<watch::Receiver<u64>>,
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    started_active: bool,
) {
    let (Some(svc), Some(rx)) = (service, cancel_rx.as_mut()) else {
        std::future::pending::<()>().await;
        return;
    };
    if started_active {
        wait_for_service_cancel(rx, state, svc).await;
    } else {
        loop {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
            if is_service_cancelled(state, svc).await {
                return;
            }
        }
    }
}

async fn is_drive_service_cancelled(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    cancel_rx: Option<&watch::Receiver<u64>>,
    started_active: bool,
) -> bool {
    let Some(svc) = service else {
        return false;
    };
    if matches!(cancel_rx.map(|rx| rx.has_changed()), Some(Ok(true))) {
        return is_service_cancelled(state, svc).await;
    }
    if started_active {
        return is_service_cancelled(state, svc).await;
    }
    false
}

async fn run_colab_capture_inner_with_auth_and_pgids(
    args: &[&str],
    stdin_data: Option<&[u8]>,
    timeout_secs: u64,
    mut cancel_ctx: Option<(&Arc<AppState>, ServiceId, watch::Receiver<u64>, bool)>,
    auth: Option<&ColabAccountContext>,
    pgid_registry: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
) -> Result<(bool, String, String), String> {
    if let Some((st, svc, ref rx, started_active)) = cancel_ctx {
        if is_drive_service_cancelled(st, Some(svc), Some(rx), started_active).await {
            return Err("Startup cancelled by user".to_string());
        }
    }

    let invoker = resolve_colab_invoker().ok_or_else(|| {
        "google-colab-cli (`colab`) not found in PATH (or WSL2 on Windows)".to_string()
    })?;

    let mut cmd = invoker.build_command();
    configure_detached_session(&mut cmd);
    apply_non_interactive_ssh_env(&mut cmd, args.first().copied() == Some("ssh"));
    invoker.apply_auth_to_command(&mut cmd, auth);
    cmd.args(args)
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn `{}`: {e}", invoker.display_path()))?;
    let pid = child.id();
    let effective_pgids = pgid_registry.or_else(|| {
        cancel_ctx
            .as_ref()
            .map(|(st, _, _, _)| Arc::clone(&st.child_pgids))
    });
    let mut guard = match effective_pgids {
        Some(reg) => ProcessGroupDropGuard::new_tracked(pid, reg),
        None => ProcessGroupDropGuard::new(pid),
    };

    if let Some(bytes) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(bytes).await;
            let _ = stdin.shutdown().await;
        }
    }

    let stdout_task = child.stdout.take().map(|mut out| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf).await;
            buf
        })
    });
    let stderr_task = child.stderr.take().map(|mut err| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf).await;
            buf
        })
    });

    let deadline = tokio::time::sleep(Duration::from_secs(timeout_secs));
    tokio::pin!(deadline);

    let status = tokio::select! {
        wait_res = child.wait() => {
            match wait_res {
                Ok(s) => {
                    guard.disarm();
                    s
                }
                Err(e) => {
                    kill_child_group(&mut child, pid).await;
                    guard.disarm();
                    if let Some(t) = stdout_task {
                        t.abort();
                    }
                    if let Some(t) = stderr_task {
                        t.abort();
                    }
                    return Err(format!("Failed waiting for `{}`: {e}", invoker.display_path()));
                }
            }
        }
        _ = &mut deadline => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            return Err(format!(
                "`colab {}` timed out after {timeout_secs}s",
                args.join(" ")
            ));
        }
        _ = async {
            if let Some((st, svc, ref mut rx, started_active)) = cancel_ctx {
                let mut opt_rx = Some(rx.clone());
                wait_for_optional_drive_service_cancel(&mut opt_rx, st, Some(svc), started_active).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            return Err("Startup cancelled by user".to_string());
        }
    };

    let stdout_bytes = match stdout_task {
        Some(t) => t.await.unwrap_or_default(),
        None => Vec::new(),
    };
    let stderr_bytes = match stderr_task {
        Some(t) => t.await.unwrap_or_default(),
        None => Vec::new(),
    };

    let stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).to_string();
    Ok((status.success(), stdout, stderr))
}

async fn run_colab_capture_with_auth_and_pgids(
    args: &[&str],
    timeout_secs: u64,
    auth: Option<&ColabAccountContext>,
    pgids: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
) -> Result<(bool, String, String), String> {
    run_colab_capture_inner_with_auth_and_pgids(args, None, timeout_secs, None, auth, pgids).await
}

async fn run_colab_capture_with_stdin_auth_and_pgids(
    args: &[&str],
    stdin_data: &[u8],
    timeout_secs: u64,
    auth: Option<&ColabAccountContext>,
    pgids: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
) -> Result<(bool, String, String), String> {
    run_colab_capture_inner_with_auth_and_pgids(
        args,
        Some(stdin_data),
        timeout_secs,
        None,
        auth,
        pgids,
    )
    .await
}

async fn run_colab_streaming(
    state: &Arc<AppState>,
    service: ServiceId,
    args: &[String],
    timeout_secs: u64,
) -> Result<(), String> {
    run_colab_streaming_inner(state, service, args, timeout_secs, true).await
}

async fn run_colab_streaming_inner(
    state: &Arc<AppState>,
    service: ServiceId,
    args: &[String],
    timeout_secs: u64,
    cancellable: bool,
) -> Result<(), String> {
    let mut cancel_rx = state.subscribe_service_cancel(service);
    if cancellable && is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    let invoker = resolve_colab_invoker().ok_or_else(|| {
        "google-colab-cli (`colab`) not found in PATH (or WSL2 on Windows)".to_string()
    })?;
    let auth = state.active_account_context().await;

    state
        .push_log(
            Some(service),
            LogLevel::Info,
            format!("$ colab {}", args.join(" ")),
        )
        .await;

    let mut cmd = invoker.build_command();
    configure_detached_session(&mut cmd);
    apply_non_interactive_ssh_env(
        &mut cmd,
        args.first().map(String::as_str) == Some("ssh"),
    );
    invoker.apply_auth_to_command(&mut cmd, auth.as_ref());
    if args.first().map(String::as_str) == Some("new") {
        // Keep colab-cli's same-nbh retry & reconciliation (2 retries = 3 attempts at 0s/+8s/+16s)
        // which significantly improves GPU catch rate on HTTP 503 and reconciles uncertain POSTs,
        // while staying bounded and immediately cancellable via cancel_rx.
        cmd.env("COLAB_CLI_ASSIGN_RETRIES", "2");
        cmd.env("COLAB_CLI_RETRY_BACKOFF", "8");
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn `{}`: {e}", invoker.display_path()))?;
    let pid = child.id();
    let mut guard = ProcessGroupDropGuard::new_tracked(pid, Arc::clone(&state.child_pgids));

    let captured_output = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));

    let stdout_task = child.stdout.take().map(|out| {
        let st = Arc::clone(state);
        let cap = Arc::clone(&captured_output);
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    {
                        let mut buf = cap.lock().await;
                        if buf.len() >= 40 {
                            buf.remove(0);
                        }
                        buf.push(trimmed.to_string());
                    }
                    st.push_log(Some(service), LogLevel::Info, trimmed).await;
                    if let Some(p) = parse_progress_line(trimmed) {
                        st.apply_parsed_progress(service, p.stage, p.percent, p.detail, trimmed)
                            .await;
                    } else {
                        st.apply_parsed_progress(service, None, None, None, trimmed)
                            .await;
                    }
                }
            }
        })
    });

    let stderr_task = child.stderr.take().map(|err| {
        let st = Arc::clone(state);
        let cap = Arc::clone(&captured_output);
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    {
                        let mut buf = cap.lock().await;
                        if buf.len() >= 40 {
                            buf.remove(0);
                        }
                        buf.push(trimmed.to_string());
                    }
                    st.push_log(Some(service), LogLevel::Warn, trimmed).await;
                    if let Some(p) = parse_progress_line(trimmed) {
                        st.apply_parsed_progress(service, p.stage, p.percent, p.detail, trimmed)
                            .await;
                    }
                }
            }
        })
    });

    let deadline = tokio::time::sleep(Duration::from_secs(timeout_secs));
    tokio::pin!(deadline);

    let status = tokio::select! {
        wait_res = child.wait() => {
            match wait_res {
                Ok(s) => {
                    guard.disarm();
                    s
                }
                Err(e) => {
                    kill_child_group(&mut child, pid).await;
                    guard.disarm();
                    if let Some(t) = stdout_task {
                        t.abort();
                    }
                    if let Some(t) = stderr_task {
                        t.abort();
                    }
                    return Err(format!("Failed waiting for `colab`: {e}"));
                }
            }
        }
        _ = &mut deadline => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            return Err(format!(
                "`colab {}` timed out after {timeout_secs}s",
                args.join(" ")
            ));
        }
        _ = wait_for_service_cancel(&mut cancel_rx, state, service), if cancellable => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            return Err("Startup cancelled by user".to_string());
        }
    };

    if let Some(t) = stdout_task {
        let _ = t.await;
    }
    if let Some(t) = stderr_task {
        let _ = t.await;
    }

    if !status.success() {
        let captured = captured_output.lock().await;
        let tail: Vec<&str> = captured
            .iter()
            .rev()
            .take(8)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if tail.is_empty() {
            return Err(format!(
                "`colab {}` exited with status {}",
                args.join(" "),
                status
            ));
        }
        return Err(format!(
            "`colab {}` exited with status {} ({})",
            args.join(" "),
            status,
            tail.join(" | ")
        ));
    }
    Ok(())
}

pub fn parse_usage_output(output: &str) -> ParsedUsage {
    let mut balance_cu = None;
    let mut usage_rate_per_hour = None;
    let mut active_assignments = 0u32;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("current balance:") {
            let rest = line.split_once(':').map(|(_, r)| r).unwrap_or("");
            balance_cu = extract_first_f64(rest);
        } else if lower.starts_with("usage rate:") {
            let rest = line.split_once(':').map(|(_, r)| r).unwrap_or("");
            usage_rate_per_hour = extract_first_f64(rest);
        } else if lower.starts_with("active assignments:") {
            let rest = line.split_once(':').map(|(_, r)| r).unwrap_or("");
            if let Some(val) = extract_first_f64(rest) {
                active_assignments = val.max(0.0).round() as u32;
            }
        }
    }

    ParsedUsage {
        balance_cu,
        usage_rate_per_hour,
        active_assignments,
    }
}

fn extract_first_f64(s: &str) -> Option<f64> {
    let mut buf = String::new();
    let mut started = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() || (ch == '.' && started) {
            buf.push(ch);
            started = true;
        } else if started {
            break;
        }
    }
    if buf.is_empty() {
        None
    } else {
        buf.parse::<f64>().ok()
    }
}

pub fn parse_sessions_output(output: &str) -> Vec<LiveSessionInfo> {
    let mut sessions = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("[colab]")
            || line.starts_with("Session")
            || line.starts_with("NAME")
            || line.starts_with("─")
            || line.starts_with("-")
            || line.starts_with("╭")
            || line.starts_with("╰")
        {
            continue;
        }

        // Format from google-colab-cli 0.8.0:
        // [colabdash-qwen_vl] gpu-l4-s-ass1a0-1mghciw89liz1 | Hardware: L4 | Shape: Standard | Variant: GPU
        if let Some(after_open) = line.strip_prefix('[') {
            if let Some((name_part, rest)) = after_open.split_once(']') {
                let name = name_part.trim();
                // `?` = server-side assignment without local CLI state (e.g. a browser notebook).
                if !name.is_empty()
                    && name != "colab"
                    && (name == "?"
                        || name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                {
                    let mut endpoint = None;
                    let mut hardware = None;
                    let mut shape = None;
                    let mut variant = None;

                    for (idx, seg) in rest.split('|').enumerate() {
                        let s = seg.trim();
                        if idx == 0 && !s.is_empty() && !s.contains(':') {
                            endpoint = Some(s.to_string());
                        } else if let Some((k, v)) = s.split_once(':') {
                            match k.trim().to_ascii_lowercase().as_str() {
                                "hardware" => hardware = Some(v.trim().to_string()),
                                "shape" => shape = Some(v.trim().to_string()),
                                "variant" => variant = Some(v.trim().to_string()),
                                _ => {}
                            }
                        }
                    }

                    sessions.push(LiveSessionInfo {
                        name: name.to_string(),
                        endpoint,
                        hardware,
                        shape,
                        variant,
                    });
                    continue;
                }
            }
        }

        // Fallback table format: `<name> <gpu> <status>`
        let cleaned = line.trim_matches(|c| c == '│' || c == '|' || c == ' ');
        let mut tokens = cleaned.split_whitespace();
        if let Some(first_token) = tokens.next() {
            if !first_token.is_empty()
                && first_token
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let second = tokens.next().map(str::to_string);
                sessions.push(LiveSessionInfo {
                    name: first_token.to_string(),
                    endpoint: None,
                    hardware: second,
                    shape: None,
                    variant: None,
                });
            }
        }
    }
    sessions
}

pub async fn check_setup() -> ColabSetupStatus {
    let default_cfg = crate::config::AppConfig::default();
    check_setup_with_auth(
        None,
        None,
        0,
        false,
        DriveStatus::Disabled,
        default_cfg.drive_cache_path,
        false,
    )
    .await
}

pub async fn check_setup_for_state(state: &AppState) -> ColabSetupStatus {
    let auth = state.active_account_context().await;
    let accounts_count = state.accounts.read().await.accounts.len();
    let (use_drive_cache, drive_cache_path, onboarding_dismissed) = {
        let cfg = state.config.read().await;
        (
            cfg.use_drive_cache,
            cfg.drive_cache_path.clone(),
            cfg.onboarding_dismissed,
        )
    };
    let drive_status = state.get_drive_state().await.drive_status;
    check_setup_with_auth(
        auth.as_ref(),
        Some(Arc::clone(&state.child_pgids)),
        accounts_count,
        use_drive_cache,
        drive_status,
        drive_cache_path,
        onboarding_dismissed,
    )
    .await
}

async fn check_setup_with_auth(
    auth: Option<&ColabAccountContext>,
    pgids: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
    accounts_count: usize,
    use_drive_cache: bool,
    drive_status: DriveStatus,
    drive_cache_path: String,
    onboarding_dismissed: bool,
) -> ColabSetupStatus {
    let Some(invoker) = resolve_colab_invoker() else {
        return ColabSetupStatus {
            cli_found: false,
            cli_path: None,
            cli_version: None,
            authenticated: false,
            error: Some(
                "google-colab-cli (`colab`) not found in PATH. Install with `uv tool install google-colab-cli` (on Windows, install inside WSL2)."
                    .to_string(),
            ),
            accounts_count,
            use_drive_cache,
            drive_status,
            drive_cache_path,
            onboarding_dismissed,
        };
    };

    let cli_path = Some(invoker.display_path());
    let cli_version = match run_colab_capture_with_auth_and_pgids(&["version"], 8, None, pgids.clone()).await {
        Ok((true, out, _)) => Some(
            out.trim()
                .trim_start_matches("Version:")
                .trim()
                .to_string(),
        ),
        _ => None,
    };

    match run_colab_capture_with_auth_and_pgids(&["usage"], 12, auth, pgids).await {
        Ok((true, out, _)) => {
            let parsed = parse_usage_output(&out);
            let authenticated = parsed.balance_cu.is_some()
                || out.to_ascii_lowercase().contains("compute units")
                || out.to_ascii_lowercase().contains("active assignments");
            ColabSetupStatus {
                cli_found: true,
                cli_path,
                cli_version,
                authenticated,
                error: if authenticated {
                    None
                } else {
                    Some(format!("Unexpected `colab usage` output: {}", out.trim()))
                },
                accounts_count,
                use_drive_cache,
                drive_status,
                drive_cache_path,
                onboarding_dismissed,
            }
        }
        Ok((false, out, err)) => {
            let msg = if !err.trim().is_empty() {
                err.trim().to_string()
            } else {
                out.trim().to_string()
            };
            ColabSetupStatus {
                cli_found: true,
                cli_path,
                cli_version,
                authenticated: false,
                error: Some(msg),
                accounts_count,
                use_drive_cache,
                drive_status,
                drive_cache_path,
                onboarding_dismissed,
            }
        }
        Err(e) => ColabSetupStatus {
            cli_found: true,
            cli_path,
            cli_version,
            authenticated: false,
            error: Some(e),
            accounts_count,
            use_drive_cache,
            drive_status,
            drive_cache_path,
            onboarding_dismissed,
        },
    }
}

pub(crate) fn is_usage_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "not logged in",
        "login",
        "authenticate",
        "unauthenticated",
        "unauthorized",
        "credentials",
        "oauth",
        "401",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

pub async fn refresh_usage_internal(state: &Arc<AppState>) -> Result<UsageSnapshot, String> {
    if let Some(ctx) = state.active_account_context().await {
        return crate::accounts::refresh_account_usage(state, &ctx.account_id).await;
    }

    let _refresh_guard = state.usage_refresh_lock.lock().await;
    let (ok, stdout, stderr) = run_colab_capture_with_auth_and_pgids(
        &["usage"],
        15,
        None,
        Some(Arc::clone(&state.child_pgids)),
    )
    .await?;
    if !ok {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        if is_usage_auth_error(&msg) {
            state.set_cli_authenticated(Some(false)).await;
        }
        return Err(format!("`colab usage` failed: {msg}"));
    }
    state.set_cli_authenticated(Some(true)).await;
    let parsed = parse_usage_output(&stdout);
    let snapshot = state
        .record_usage_sample(
            parsed.balance_cu,
            parsed.usage_rate_per_hour,
            parsed.active_assignments,
            stdout.trim().to_string(),
        )
        .await;
    Ok(snapshot)
}

pub async fn get_usage(state: &Arc<AppState>) -> Result<UsageSnapshot, String> {
    refresh_usage_internal(state).await
}

pub async fn refresh_usage_best_effort(state: &Arc<AppState>, context: &str) {
    if let Err(e) = refresh_usage_internal(state).await {
        state
            .push_log(
                None,
                LogLevel::Debug,
                format!("Lifecycle CU refresh ({context}) skipped: {e}"),
            )
            .await;
    }
}

pub async fn list_sessions() -> Result<Vec<LiveSessionInfo>, String> {
    list_sessions_with_auth(None).await
}

pub async fn list_sessions_for_state(state: &AppState) -> Result<Vec<LiveSessionInfo>, String> {
    let auth = state.active_account_context().await;
    list_sessions_with_auth_and_pgids(auth.as_ref(), Some(Arc::clone(&state.child_pgids))).await
}

async fn list_sessions_with_auth(
    auth: Option<&ColabAccountContext>,
) -> Result<Vec<LiveSessionInfo>, String> {
    list_sessions_with_auth_and_pgids(auth, None).await
}

async fn list_sessions_with_auth_and_pgids(
    auth: Option<&ColabAccountContext>,
    pgids: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
) -> Result<Vec<LiveSessionInfo>, String> {
    let (ok, stdout, stderr) =
        run_colab_capture_with_auth_and_pgids(&["sessions"], 15, auth, pgids).await?;
    if !ok {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(format!("`colab sessions` failed: {msg}"));
    }
    Ok(parse_sessions_output(&stdout))
}

/// Stops a named `colab` session that this app does not manage as a service.
pub async fn stop_named_session(state: &Arc<AppState>, session_name: &str) -> Result<(), String> {
    if session_name.is_empty()
        || !session_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("Invalid session name `{session_name}`"));
    }
    let auth = state.active_account_context().await;
    let (ok, stdout, stderr) = run_colab_capture_with_auth_and_pgids(
        &["stop", "-s", session_name],
        30,
        auth.as_ref(),
        Some(Arc::clone(&state.child_pgids)),
    )
    .await?;
    if !ok || stdout.contains("not found") {
        let msg = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
        return Err(format!("`colab stop -s {session_name}` failed: {msg}"));
    }
    refresh_usage_best_effort(state, "stop_named_session").await;
    Ok(())
}

fn shell_escape_single(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn append_default_lora_env(env_parts: &mut Vec<String>, default_lora: Option<&str>) {
    if let Some(lora) = default_lora.map(str::trim).filter(|s| !s.is_empty()) {
        env_parts.push(format!("LORA_REPO={}", shell_escape_single(lora)));
    }
}

const REMOTE_FD_CLEANUP: &str = "if [ -d /proc/$$/fd ]; then for fd in /proc/$$/fd/*; do fd=${fd##*/}; case \"$fd\" in *[!0-9]*|0|1|2|'') ;; *) eval \"exec ${fd}>&-\" 2>/dev/null || true;; esac; done; else for fd in 3 4 5 6 7 8 9; do eval \"exec ${fd}>&-\" 2>/dev/null || true; done; fi";

fn build_worker_inner_command(
    remote_script: &str,
    remote_port: u16,
    hf_repo: &str,
    pip_pkgs: &str,
    env_parts: &[String],
    cache_flag: &str,
) -> String {
    // When Google Drive cache is mounted, reuse Drive pip/uv wheelhouse cache and pin
    // Colab's preinstalled CUDA/PyTorch/numpy base stack in /tmp/colab_constraints.txt
    // so installs go cleanly to local NVMe in seconds with zero ABI conflicts or FUSE PYTHONPATH slowdowns.
    let drive_root = env_parts
        .iter()
        .find_map(|p| p.strip_prefix("COLAB_DRIVE_CACHE_ROOT="))
        .or_else(|| env_parts.iter().find_map(|p| p.strip_prefix("HF_HOME=")))
        .map(|raw| raw.trim_matches('\'').trim_end_matches('/').to_string());

    let install_cmd = if let Some(root) = drive_root {
        let pip_dir = format!("{root}/pip");
        let uv_cache_dir = format!("{root}/uv-cache");
        let uv_bin = format!("{root}/bin/uv");
        let wheel_base = format!("{root}/wheelhouse");
        let constraints_cmd = "pip freeze 2>/dev/null | grep -iE '^(torch|torchaudio|torchvision|nvidia-|triton|numpy)==' > /tmp/colab_constraints.txt || true";
        format!(
            "mkdir -p {pip_d} {uv_d} {wheel_b} && {constraints_cmd} && PY_TAG=$(python3 -c 'import sys;print(f\"cp{{sys.version_info.major}}{{sys.version_info.minor}}\")') && WHEEL_DIR={wheel_b}/\"$PY_TAG\" && mkdir -p \"$WHEEL_DIR\" && ( ( [ -x {uv_b} ] && {uv_b} pip install --system --no-break-system-packages -q --cache-dir {uv_d} -c /tmp/colab_constraints.txt --find-links \"$WHEEL_DIR\" {pip_pkgs} ) || ( PIP_CACHE_DIR={pip_d} pip install -q -c /tmp/colab_constraints.txt --find-links \"$WHEEL_DIR\" {pip_pkgs} ) || ( PIP_CACHE_DIR={pip_d} pip install -q {pip_pkgs} ) )",
            pip_d = shell_escape_single(&pip_dir),
            uv_d = shell_escape_single(&uv_cache_dir),
            wheel_b = shell_escape_single(&wheel_base),
            uv_b = shell_escape_single(&uv_bin),
        )
    } else {
        format!("pip install -q {pip_pkgs}")
    };

    format!(
        "{REMOTE_FD_CLEANUP}; {install_cmd} && exec env {envs} python3 {remote} --host 127.0.0.1 --port {remote_port} --model {model}{cache_flag}",
        envs = env_parts.join(" "),
        remote = shell_escape_single(remote_script),
        model = shell_escape_single(hf_repo),
    )
}

const PROVISION_INTER_GPU_COOLDOWN_SECS: u64 = 3;
const PROVISION_ATTEMPT_TIMEOUT_SECS: u64 = 300;

fn parse_eligible_gpus_from_usage_raw(raw: &str) -> Option<Vec<GpuType>> {
    let parsed: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let arr = parsed.get("eligibleGpus")?.as_array()?;
    let gpus: Vec<GpuType> = arr
        .iter()
        .filter_map(|v| v.as_str().and_then(GpuType::from_str_loose))
        .collect();
    if gpus.is_empty() {
        None
    } else {
        Some(gpus)
    }
}

/// Builds the ordered list of `(GpuType, high_mem)` provisioning attempts.
/// Skips GPUs already held by another active session on the same account (Google Colab
/// returns HTTP 412 on duplicate GPU types, while allowing different GPU types in parallel).
/// When `retry_gpus` is non-empty, ONLY GPUs selected in `retry_gpus` are added as fallbacks.
fn build_gpu_provision_plan(
    requested: GpuType,
    high_mem: bool,
    min_vram_gb: u32,
    eligible_gpus: Option<&[GpuType]>,
    occupied_gpus: &[GpuType],
    retry_gpus: &[GpuType],
) -> Vec<(GpuType, bool)> {
    let mut plan: Vec<(GpuType, bool)> = Vec::new();
    let requested_occupied = occupied_gpus.contains(&requested);

    if !requested_occupied {
        let initial_hm = high_mem && requested.supports_high_mem();
        plan.push((requested, initial_hm));
        if initial_hm {
            plan.push((requested, false));
        }
    }

    if !retry_gpus.is_empty() {
        for alt in retry_gpus {
            if *alt == requested || occupied_gpus.contains(alt) {
                continue;
            }
            if let Some(elig) = eligible_gpus {
                if !elig.is_empty() && !elig.contains(alt) {
                    continue;
                }
            }
            if !plan.iter().any(|(g, _)| g == alt) {
                plan.push((*alt, false));
            }
        }
    } else {
        for alt in GpuType::fallback_candidates(requested, min_vram_gb, eligible_gpus) {
            if occupied_gpus.contains(&alt) {
                continue;
            }
            plan.push((alt, false));
            if plan.len() >= 4 {
                break;
            }
        }
    }

    if plan.is_empty() {
        plan.push((requested, false));
    }
    plan
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignErrorKind {
    /// Transient capacity, duplicate-GPU precondition, gateway error, or timeout.
    TransientCapacity,
    /// Backend rejected `--high-mem` (`shape=hm`) on this accelerator (HTTP 400).
    RejectedShape,
    /// Backend rejected the accelerator itself (HTTP 400 on standard shape).
    RejectedAccelerator,
    /// Genuine quota or compute-unit limit (HTTP 403 / 0 CU / compute units).
    QuotaExceeded,
    /// OAuth token expired / revoked (HTTP 401 / invalid_grant).
    AuthExpired,
    /// Unclassified error.
    Other,
}

fn classify_assign_error(
    raw: &str,
    high_mem: bool,
    balance_cu: Option<f64>,
) -> AssignErrorKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("invalid_grant")
        || lower.contains("unauthorized")
        || lower.contains("token expired")
    {
        return AssignErrorKind::AuthExpired;
    }
    if lower.contains("503")
        || lower.contains("service unavailable")
        || lower.contains("502")
        || lower.contains("bad gateway")
        || lower.contains("504")
        || lower.contains("gateway timeout")
        || lower.contains("412")
        || lower.contains("precondition")
        || lower.contains("allocation refused")
        || lower.contains("too many active sessions")
        || lower.contains("capacity")
        || lower.contains("timed out")
        || lower.contains("readtimeout")
        || lower.contains("connection reset")
        || lower.contains("temporarily unavailable")
    {
        return AssignErrorKind::TransientCapacity;
    }
    if lower.contains("backend rejected accelerator")
        || lower.contains("400 bad request")
        || lower.contains("http 400")
        || lower.contains("bad request")
    {
        if high_mem {
            return AssignErrorKind::RejectedShape;
        }
        if balance_cu.is_some_and(|b| b <= 0.0) {
            return AssignErrorKind::QuotaExceeded;
        }
        return AssignErrorKind::RejectedAccelerator;
    }
    if lower.contains("403") || lower.contains("compute units") || lower.contains("quota") {
        return AssignErrorKind::QuotaExceeded;
    }
    AssignErrorKind::Other
}

#[cfg(test)]
fn is_retriable_assign_error(raw: &str) -> bool {
    matches!(
        classify_assign_error(raw, false, None),
        AssignErrorKind::TransientCapacity
    )
}

fn format_colab_provision_error_detailed(
    gpu: &str,
    high_mem: bool,
    raw: &str,
    balance_cu: Option<f64>,
) -> String {
    let lower = raw.to_ascii_lowercase();
    match classify_assign_error(raw, high_mem, balance_cu) {
        AssignErrorKind::AuthExpired => {
            "Google Colab authentication expired (HTTP 401). Reconnect your account in Settings."
                .to_string()
        }
        AssignErrorKind::RejectedShape => format!(
            "Google Colab rejected High-RAM mode for {gpu} (HTTP 400: this accelerator only supports a single machine shape). Disable High-RAM or retry with standard shape."
        ),
        AssignErrorKind::RejectedAccelerator => {
            if let Some(bal) = balance_cu.filter(|b| *b > 0.0) {
                format!(
                    "Google Colab rejected {gpu} (HTTP 400: accelerator unavailable or unsupported with current request options; balance: {bal:.1} CU). Try another GPU (e.g. A100 / L4 / T4)."
                )
            } else {
                format!(
                    "Google Colab rejected {gpu} (HTTP 400: accelerator not entitled or unavailable on this account). Try another GPU (e.g. A100 / L4 / T4)."
                )
            }
        }
        AssignErrorKind::QuotaExceeded => format!(
            "Google Colab quota or tier limit reached for {gpu}. Check CU balance or switch account."
        ),
        AssignErrorKind::TransientCapacity => {
            if lower.contains("412")
                || lower.contains("precondition")
                || lower.contains("allocation refused")
                || lower.contains("too many active sessions")
            {
                return format!(
                    "Google Colab refused {gpu} allocation (HTTP 412: duplicate GPU type, too many active sessions, or temporary capacity limit). Use a different GPU type or stop an existing VM."
                );
            }
            if lower.contains("502")
                || lower.contains("504")
                || lower.contains("bad gateway")
                || lower.contains("gateway timeout")
                || lower.contains("timed out")
                || lower.contains("readtimeout")
            {
                let shape = if high_mem { " (High-RAM)" } else { "" };
                return format!(
                    "Google Colab timed out or returned a transient gateway error while provisioning {gpu}{shape}. Retry shortly or switch GPU."
                );
            }
            let shape = if high_mem { " (High-RAM)" } else { "" };
            format!(
                "Google Colab has no available {gpu}{shape} capacity right now (HTTP 503). Switch GPU (e.g. A100 / H100 / G4 / L4 / T4) or retry shortly."
            )
        }
        AssignErrorKind::Other => raw.to_string(),
    }
}

#[cfg(test)]
fn format_colab_provision_error(gpu: &str, high_mem: bool, raw: &str) -> String {
    format_colab_provision_error_detailed(gpu, high_mem, raw, None)
}

fn build_colab_new_args(session_name: &str, gpu: &str, high_mem: bool) -> Vec<String> {
    let mut args = vec![
        "new".to_string(),
        "-s".to_string(),
        session_name.to_string(),
        "--gpu".to_string(),
        gpu.to_string(),
    ];
    let supports_high_mem = GpuType::from_str_loose(gpu)
        .map(|g| g.supports_high_mem())
        .unwrap_or_else(|| {
            !matches!(
                gpu.to_ascii_uppercase().as_str(),
                "L4" | "H100" | "G4" | "V5E1" | "V6E1"
            )
        });
    if high_mem && supports_high_mem {
        args.push("--high-mem".to_string());
    }
    args
}
pub fn build_remote_launch_command(
    service: ServiceId,
    remote_script: &str,
    remote_port: u16,
    hf_repo: &str,
    pip_pkgs: &str,
    env_parts: &[String],
    cache_flag: &str,
) -> String {
    let svc = service.as_str();
    let pid_file = format!("/content/logs/{svc}.pid");
    let log_file = format!("/content/logs/{svc}.log");
    let inner = build_worker_inner_command(
        remote_script,
        remote_port,
        hf_repo,
        pip_pkgs,
        env_parts,
        cache_flag,
    );
    format!(
        "{{ mkdir -p /content/logs && PIDFILE={pid} && if [ -f \"$PIDFILE\" ]; then kill \"$(cat \"$PIDFILE\")\" 2>/dev/null || true; rm -f \"$PIDFILE\"; fi; }} || exit 1; setsid nohup bash -c {inner_escaped} </dev/null >{log} 2>&1 & echo $! > \"$PIDFILE\"; disown $! 2>/dev/null || true",
        pid = shell_escape_single(&pid_file),
        inner_escaped = shell_escape_single(&inner),
        log = shell_escape_single(&log_file),
    )
}

pub fn build_remote_exec_launch_script(
    service: ServiceId,
    remote_script: &str,
    remote_port: u16,
    hf_repo: &str,
    pip_pkgs: &str,
    env_parts: &[String],
    cache_flag: &str,
) -> String {
    let svc = service.as_str();
    let pid_file = format!("/content/logs/{svc}.pid");
    let log_file = format!("/content/logs/{svc}.log");
    let inner = build_worker_inner_command(
        remote_script,
        remote_port,
        hf_repo,
        pip_pkgs,
        env_parts,
        cache_flag,
    );
    let pid_json = serde_json::to_string(&pid_file).unwrap_or_else(|_| format!("{pid_file:?}"));
    let log_json = serde_json::to_string(&log_file).unwrap_or_else(|_| format!("{log_file:?}"));
    let cmd_json = serde_json::to_string(&inner).unwrap_or_else(|_| format!("{inner:?}"));
    format!(
        r#"import os, signal, subprocess
os.makedirs('/content/logs', exist_ok=True)
pidfile = {pid_json}
logfile = {log_json}
if os.path.exists(pidfile):
    try:
        old_pid = int(open(pidfile).read().strip())
        os.kill(old_pid, signal.SIGKILL)
    except Exception:
        pass
    try:
        os.remove(pidfile)
    except Exception:
        pass
cmd = {cmd_json}
with open(logfile, 'ab') as logf:
    proc = subprocess.Popen(
        ['bash', '-lc', cmd],
        stdin=subprocess.DEVNULL,
        stdout=logf,
        stderr=subprocess.STDOUT,
        start_new_session=True,
        close_fds=True,
    )
with open(pidfile, 'w') as pf:
    pf.write(str(proc.pid))
print('__COLAB_EXEC_LAUNCH__' + str(proc.pid))
"#
    )
}

fn exec_launch_succeeded(stdout: &str, stderr: &str) -> bool {
    let out_trimmed = stdout.trim();
    let err_lower = stderr.to_ascii_lowercase();
    if err_lower.contains("traceback") {
        return false;
    }
    stdout.contains("__COLAB_EXEC_LAUNCH__") || out_trimmed == "ok"
}

#[allow(clippy::too_many_arguments)]
async fn launch_remote_worker(
    state: &Arc<AppState>,
    service: ServiceId,
    session_name: &str,
    remote_script: &str,
    remote_port: u16,
    hf_repo: &str,
    pip_pkgs: &str,
    env_parts: &[String],
    cache_flag: &str,
    auth: Option<&ColabAccountContext>,
) -> Result<(), String> {
    let mut cancel_rx = state.subscribe_service_cancel(service);
    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    // 1. Heal/pin stale kernel_id before `colab exec` so container recycles don't leak kernels.
    crate::machines::heal_session_kernel(state, Some(service), session_name).await;

    // 2. Primary path: `colab exec` (zero SSH gateway handshake latency; avoids SSH 403/502 stalls).
    let exec_script = build_remote_exec_launch_script(
        service,
        remote_script,
        remote_port,
        hf_repo,
        pip_pkgs,
        env_parts,
        cache_flag,
    );
    let exec_res = run_colab_capture_inner_with_auth_and_pgids(
        &["exec", "-s", session_name, "--timeout", "20"],
        Some(exec_script.as_bytes()),
        DEFAULT_EXEC_LAUNCH_TIMEOUT_SECS,
        Some((state, service, cancel_rx.clone(), true)),
        auth,
        Some(Arc::clone(&state.child_pgids)),
    )
    .await;

    let last_exec_err = match exec_res {
        Ok((true, stdout, stderr)) if exec_launch_succeeded(&stdout, &stderr) => {
            return Ok(());
        }
        Ok((true, stdout, stderr)) => {
            let detail = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                stdout.trim().to_string()
            };
            format!(
                "`colab exec` exited 0 without launch marker (__COLAB_EXEC_LAUNCH__): {detail}"
            )
        }
        Ok((false, stdout, stderr)) => {
            if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                stdout.trim().to_string()
            }
        }
        Err(exec_err) => {
            if exec_err == "Startup cancelled by user" {
                return Err(exec_err);
            }
            exec_err
        }
    };

    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    state
        .push_log(
            Some(service),
            LogLevel::Warn,
            format!("`colab exec` worker launch failed ({last_exec_err}); falling back to `colab ssh`..."),
        )
        .await;

    // 2. Fallback path: `colab ssh`
    let remote_cmd = build_remote_launch_command(
        service,
        remote_script,
        remote_port,
        hf_repo,
        pip_pkgs,
        env_parts,
        cache_flag,
    );
    let launch_args = vec![
        "ssh".to_string(),
        "-s".to_string(),
        session_name.to_string(),
        "--".to_string(),
        "bash".to_string(),
        "-lc".to_string(),
        remote_cmd,
    ];
    let ssh_timeout = ssh_launch_timeout_secs();
    let mut last_ssh_err = String::new();

    for attempt in 1..=MAX_SSH_LAUNCH_ATTEMPTS {
        match run_colab_streaming(state, service, &launch_args, ssh_timeout).await {
            Ok(()) => return Ok(()),
            Err(err) => {
                if err == "Startup cancelled by user" || is_service_cancelled(state, service).await
                {
                    return Err("Startup cancelled by user".to_string());
                }
                last_ssh_err = err.clone();
                if err.contains("timed out after") {
                    break;
                }
                if attempt < MAX_SSH_LAUNCH_ATTEMPTS {
                    state
                        .push_log(
                            Some(service),
                            LogLevel::Warn,
                            format!(
                                "SSH worker launch fallback attempt {attempt}/{MAX_SSH_LAUNCH_ATTEMPTS} failed ({err}); retrying in 2s..."
                            ),
                        )
                        .await;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        _ = wait_for_service_cancel(&mut cancel_rx, state, service) => {
                            return Err("Startup cancelled by user".to_string());
                        }
                    }
                }
            }
        }
    }

    Err(format!(
        "colab exec failed: {last_exec_err}; ssh fallback also failed: {last_ssh_err}"
    ))
}

pub fn pip_packages_for_service(service: ServiceId, model_id: &str, hf_repo: &str) -> String {
    match service {
        ServiceId::QwenVl => {
            "fastapi uvicorn pydantic pillow 'transformers>=5.2.0' 'torchao>=0.16.0' accelerate bitsandbytes qwen-vl-utils huggingface_hub".to_string()
        }
        ServiceId::Flux => {
            "fastapi uvicorn pydantic pillow 'diffusers>=0.43.0' 'transformers>=5.2.0' 'torchao>=0.16.0' accelerate bitsandbytes sentencepiece protobuf peft huggingface_hub".to_string()
        }
        ServiceId::TtsTr => {
            let base = "fastapi uvicorn pydantic numpy transformers accelerate scipy soundfile huggingface_hub";
            let lower = format!("{} {}", model_id.to_ascii_lowercase(), hf_repo.to_ascii_lowercase());
            let extra = if lower.contains("xtts") {
                " coqui-tts"
            } else if lower.contains("chatterbox") {
                " chatterbox-tts"
            } else if lower.contains("f5") {
                " f5-tts"
            } else if lower.contains("piper") || lower.contains("dfki") {
                " piper-tts"
            } else if lower.contains("mms") {
                ""
            } else {
                " coqui-tts piper-tts"
            };
            format!("{base}{extra}")
        }
    }
}

pub async fn start_service(state: &Arc<AppState>, service: ServiceId) -> Result<(), String> {
    start_service_with_options(state, service, None, None, None).await
}

pub async fn start_service_with_options(
    state: &Arc<AppState>,
    service: ServiceId,
    model_id_override: Option<String>,
    gpu_override: Option<GpuType>,
    high_mem_override: Option<bool>,
) -> Result<(), String> {
    let lock = state
        .start_locks
        .get(&service)
        .cloned()
        .ok_or_else(|| format!("Unknown service {service}"))?;
    let _guard = lock.lock().await;

    let cfg = state.config.read().await.clone();
    let svc_cfg = cfg
        .services
        .get(&service)
        .cloned()
        .ok_or_else(|| format!("Missing service configuration for {service}"))?;

    let desired_model_id = model_id_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&svc_cfg.selected_model_id)
        .to_string();
    let desired_gpu = gpu_override.unwrap_or(svc_cfg.gpu);
    let desired_high_mem = high_mem_override.unwrap_or(svc_cfg.high_mem);

    // Fast path if already running with the same model (or a valid fast-tier fallback) and healthy
    {
        let (is_candidate, local_port) = {
            let rt = state.services.read().await;
            if let Some(s) = rt.get(&service) {
                let same_model = s.active_model_id.as_deref() == Some(desired_model_id.as_str())
                    || (model_id_override.is_none()
                        && s.fallback_from_model_id.as_deref() == Some(desired_model_id.as_str()));
                (
                    s.status == ServiceStatus::Running && same_model && gpu_override.is_none(),
                    s.local_port,
                )
            } else {
                (false, svc_cfg.local_port)
            }
        };
        if is_candidate {
            let url = format!("http://127.0.0.1:{local_port}/health");
            if let Ok(resp) = state
                .http_client
                .get(&url)
                .timeout(Duration::from_secs(3))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(body) = resp.text().await {
                        if let Ok(health) = serde_json::from_str::<WorkerHealthResponse>(&body) {
                            if matches!(evaluate_worker_health(&health), WorkerHealthEval::Ready) {
                                let resources = extract_vm_resources_from_health(&health);
                                state.update_service_resources(service, resources).await;
                                return Ok(());
                            }
                        } else {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    let catalog = state.get_catalog().await;
    let model = catalog
        .iter()
        .find(|m| m.id == desired_model_id && m.service == service)
        .or_else(|| catalog.iter().find(|m| m.hf_repo == desired_model_id && m.service == service))
        .or_else(|| catalog.iter().find(|m| m.service == service))
        .cloned()
        .ok_or_else(|| format!("No model found in catalog for service {service}"))?;

    let session_name = service.session_name();
    let local_port = svc_cfg.local_port;
    let remote_port = service.remote_port();

    {
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.status = ServiceStatus::Starting;
            rt.local_port = local_port;
            rt.active_model_id = Some(model.id.clone());
            rt.fallback_from_model_id = None;
            rt.error_message = None;
            rt.tunnel_connected = false;
            rt.resources = None;
        }
    }
    state.notify_service_status_changed(service);
    state
        .set_boot_stage(
            service,
            BootStage::ProvisioningVm,
            None,
            Some(format!("GPU: {}", desired_gpu.as_cli_arg())),
            None,
        )
        .await;

    let allow_model_fallback =
        cfg.fast_gpu_fallback && model_id_override.is_none() && gpu_override.is_none();
    let mut vm_allocated = false;
    let result = start_service_inner(
        state,
        service,
        &session_name,
        desired_gpu,
        model.vram_gb.max(0.0).ceil() as u32,
        desired_high_mem,
        &svc_cfg.retry_gpus,
        local_port,
        remote_port,
        &model.id,
        &model.hf_repo,
        model.default_lora.as_deref(),
        cfg.hf_token.as_deref(),
        cfg.use_drive_cache,
        &cfg.drive_cache_path,
        allow_model_fallback,
        &catalog,
        &mut vm_allocated,
    )
    .await;

    match result {
        Ok((captured_resources, effective_model_id, fallback_from)) => {
            let final_model_id = effective_model_id.unwrap_or_else(|| model.id.clone());
            let now = Utc::now();
            let cancelled_at_finish = {
                let mut services = state.services.write().await;
                if let Some(rt) = services.get_mut(&service) {
                    if matches!(rt.status, ServiceStatus::Stopping | ServiceStatus::Sleeping) {
                        rt.resources = None;
                        true
                    } else {
                        rt.status = ServiceStatus::Running;
                        rt.active_model_id = Some(final_model_id.clone());
                        rt.fallback_from_model_id = fallback_from;
                        rt.started_at = Some(now);
                        rt.last_activity_at = Some(now);
                        rt.tunnel_connected = true;
                        rt.error_message = None;
                        rt.resources = captured_resources;
                        false
                    }
                } else {
                    false
                }
            };
            if cancelled_at_finish {
                kill_tunnel(state, service).await;
                state
                    .set_boot_stage(service, BootStage::Idle, None, None, None)
                    .await;
                state
                    .push_log(
                        Some(service),
                        LogLevel::Info,
                        format!("Startup for {service} cancelled: Startup cancelled by user"),
                    )
                    .await;
                if vm_allocated {
                    refresh_usage_best_effort(state, &format!("start_service_cancelled:{service}"))
                        .await;
                }
                return Err("Startup cancelled by user".to_string());
            }
            state
                .set_boot_stage(
                    service,
                    BootStage::Ready,
                    Some(100.0),
                    Some(final_model_id.clone()),
                    None,
                )
                .await;
            state
                .push_log(
                    Some(service),
                    LogLevel::Info,
                    format!(
                        "Service {service} is RUNNING on http://127.0.0.1:{local_port} (model: {final_model_id})"
                    ),
                )
                .await;
            refresh_usage_best_effort(state, &format!("start_service:{service}")).await;
            crate::notifications::send_system_notification(
                state,
                crate::notifications::NotificationEvent::ServiceReady {
                    service,
                    model_id: final_model_id,
                },
            )
            .await;
            Ok(())
        }
        Err(err) => {
            // Cleanup tunnel on failure
            kill_tunnel(state, service).await;
            let was_cancelled = {
                let mut services = state.services.write().await;
                if let Some(rt) = services.get_mut(&service) {
                    let cancelled = matches!(
                        rt.status,
                        ServiceStatus::Stopping | ServiceStatus::Sleeping
                    );
                    rt.resources = None;
                    if !cancelled {
                        rt.status = ServiceStatus::Error;
                        rt.tunnel_connected = false;
                        rt.error_message = Some(err.clone());
                    }
                    cancelled
                } else {
                    false
                }
            };
            if was_cancelled {
                state
                    .set_boot_stage(service, BootStage::Idle, None, None, None)
                    .await;
                state
                    .push_log(
                        Some(service),
                        LogLevel::Info,
                        format!("Startup for {service} cancelled: {err}"),
                    )
                    .await;
            } else {
                state
                    .set_boot_stage(
                        service,
                        BootStage::Error,
                        None,
                        Some(err.clone()),
                        Some(err.clone()),
                    )
                    .await;
                state
                    .push_log(
                        Some(service),
                        LogLevel::Error,
                        format!("Failed to start {service}: {err}"),
                    )
                    .await;
                crate::notifications::send_system_notification(
                    state,
                    crate::notifications::NotificationEvent::ServiceFailed {
                        service,
                        reason: err.clone(),
                    },
                )
                .await;
            }
            if vm_allocated {
                refresh_usage_best_effort(state, &format!("start_service_error:{service}")).await;
            }
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_service_inner(
    state: &Arc<AppState>,
    service: ServiceId,
    session_name: &str,
    desired_gpu: GpuType,
    min_vram_gb: u32,
    high_mem: bool,
    retry_gpus: &[GpuType],
    local_port: u16,
    remote_port: u16,
    model_id: &str,
    hf_repo: &str,
    default_lora: Option<&str>,
    hf_token: Option<&str>,
    use_drive_cache: bool,
    drive_cache_path: &str,
    allow_model_fallback: bool,
    catalog: &[crate::config::ModelEntry],
    vm_allocated: &mut bool,
) -> Result<(Option<VmResources>, Option<String>, Option<String>), String> {
    let mut active_desired_gpu = desired_gpu;
    let mut active_high_mem = high_mem;
    let mut active_model_id = model_id.to_string();
    let mut active_hf_repo = hf_repo.to_string();
    let mut active_default_lora = default_lora.map(str::to_string);
    let mut fallback_from_model_id: Option<String> = None;
    let gpu = active_desired_gpu.as_cli_arg();
    let mut cancel_rx = state.subscribe_service_cancel(service);
    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    let invoker = resolve_colab_invoker().ok_or_else(|| {
        "google-colab-cli (`colab`) not found in PATH (or WSL2 on Windows)".to_string()
    })?;
    let auth = state.active_account_context().await;

    // 1. Check existing live sessions (prunes stale CLI state, reuses matching GPU session,
    // and records GPUs held by OTHER active sessions to avoid HTTP 412 same-GPU conflicts).
    let mut reuse_existing = false;
    let mut occupied_gpus: Vec<GpuType> = Vec::new();
    if let Ok(live) = list_sessions_for_state(state).await {
        for sess in &live {
            if sess.name != session_name {
                if let Some(other_gpu) = sess.hardware.as_deref().and_then(GpuType::from_str_loose)
                {
                    if !occupied_gpus.contains(&other_gpu) {
                        occupied_gpus.push(other_gpu);
                    }
                }
            }
        }
        if let Some(existing) = live.into_iter().find(|s| s.name == session_name) {
            let hw_matches = existing
                .hardware
                .as_deref()
                .map(|h| h.eq_ignore_ascii_case(gpu))
                .unwrap_or(false);
            if hw_matches {
                reuse_existing = true;
                *vm_allocated = true;
                state
                    .push_log(
                        Some(service),
                        LogLevel::Info,
                        format!(
                            "Reusing active Colab session `{session_name}` (GPU: {gpu}) instead of provisioning a duplicate VM."
                        ),
                    )
                    .await;
            } else {
                state
                    .push_log(
                        Some(service),
                        LogLevel::Warn,
                        format!(
                            "Active session `{session_name}` has hardware {:?} != requested {gpu}; stopping it before reprovisioning.",
                            existing.hardware
                        ),
                    )
                    .await;
                let _ = run_colab_capture_with_auth_and_pgids(
                    &["stop", "-s", session_name],
                    25,
                    auth.as_ref(),
                    Some(Arc::clone(&state.child_pgids)),
                )
                .await;
            }
        }
    }

    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    if !reuse_existing {
        if active_high_mem && !active_desired_gpu.supports_high_mem() {
            state
                .push_log(
                    Some(service),
                    LogLevel::Info,
                    format!("Skipping --high-mem for single-shape accelerator {gpu}."),
                )
                .await;
        }

        let (eligible, balance_cu) = {
            let usage = state.usage.read().await;
            (
                usage
                    .raw_output
                    .as_deref()
                    .and_then(parse_eligible_gpus_from_usage_raw),
                usage.balance_cu,
            )
        };
        let mut provision_plan = build_gpu_provision_plan(
            active_desired_gpu,
            active_high_mem,
            min_vram_gb,
            eligible.as_deref(),
            &occupied_gpus,
            retry_gpus,
        );

        if occupied_gpus.contains(&active_desired_gpu)
            && provision_plan.first().map(|(g, _)| *g) != Some(active_desired_gpu)
        {
            let next_gpu = provision_plan
                .first()
                .map(|(g, _)| g.as_cli_arg())
                .unwrap_or(gpu);
            let skip_msg = format!(
                "Another active session already holds {gpu} (same GPU triggers HTTP 412); selecting {next_gpu} instead..."
            );
            state
                .push_log(Some(service), LogLevel::Info, skip_msg.clone())
                .await;
            state
                .set_boot_stage(
                    service,
                    BootStage::ProvisioningVm,
                    None,
                    Some(skip_msg),
                    None,
                )
                .await;
        }

        let (poll_rounds, unlimited_rounds, round_cooldown_secs) = {
            let cfg = state.config.read().await;
            let unlimited = cfg.provision_retry_rounds == 0;
            let rounds = if unlimited {
                usize::MAX
            } else {
                usize::try_from(cfg.provision_retry_rounds.clamp(1, 500)).unwrap_or(12)
            };
            (
                rounds,
                unlimited,
                cfg.provision_retry_cooldown_secs.clamp(5, 300),
            )
        };
        let rounds_label = if unlimited_rounds {
            "∞".to_string()
        } else {
            poll_rounds.to_string()
        };

        *vm_allocated = true;
        let mut provisioned = false;
        let mut last_err = String::new();
        let mut last_attempt_hm = false;
        let mut tried_labels: Vec<String> = Vec::new();
        let mut skipped_attempts: std::collections::HashSet<(GpuType, bool)> =
            std::collections::HashSet::new();

        'poll_rounds: for round in 1..=poll_rounds {
            let plan_len = provision_plan.len();
            let mut attempted_this_round = false;
            for attempt_idx in 0..plan_len {
                let (attempt_gpu, attempt_hm) = provision_plan[attempt_idx];
                if skipped_attempts.contains(&(attempt_gpu, attempt_hm)) {
                    continue;
                }
                if is_service_cancelled(state, service).await {
                    return Err("Startup cancelled by user".to_string());
                }
                attempted_this_round = true;
                let attempt_name = attempt_gpu.as_cli_arg();
                let shape_tag = if attempt_hm { " High-RAM" } else { "" };
                if !tried_labels.iter().any(|x| x == attempt_name) {
                    tried_labels.push(attempt_name.to_string());
                }
                let stage_msg = if round == 1 && attempt_gpu == active_desired_gpu {
                    format!(
                        "Round 1/{rounds_label}: provisioning {attempt_name}{shape_tag} ({} GB VRAM)...",
                        attempt_gpu.vram_gb()
                    )
                } else {
                    format!(
                        "Round {round}/{rounds_label}: trying {attempt_name}{shape_tag} ({} GB VRAM)...",
                        attempt_gpu.vram_gb()
                    )
                };
                state
                    .set_boot_stage(
                        service,
                        BootStage::ProvisioningVm,
                        None,
                        Some(stage_msg.clone()),
                        None,
                    )
                    .await;
                if round > 1
                    || attempt_gpu != active_desired_gpu
                    || (attempt_gpu == active_desired_gpu
                        && !attempt_hm
                        && active_high_mem
                        && active_desired_gpu.supports_high_mem())
                {
                    state
                        .push_log(Some(service), LogLevel::Warn, stage_msg)
                        .await;
                }

                let new_args = build_colab_new_args(session_name, attempt_name, attempt_hm);
                last_attempt_hm = attempt_hm;

                // Acquire assign_lock ONLY for this single `colab new` call (never across cooldown sleeps)
                // so parallel services like `tts_tr` are never starved during multi-round waits.
                let attempt_res = {
                    let _assign_guard = state.assign_lock.lock().await;
                    if is_service_cancelled(state, service).await {
                        return Err("Startup cancelled by user".to_string());
                    }
                    run_colab_streaming(
                        state,
                        service,
                        &new_args,
                        PROVISION_ATTEMPT_TIMEOUT_SECS,
                    )
                    .await
                };

                match attempt_res {
                    Ok(()) => {
                        provisioned = true;
                        if attempt_gpu != active_desired_gpu || round > 1 {
                            state
                                .push_log(
                                    Some(service),
                                    LogLevel::Info,
                                    format!(
                                        "Provisioned `{session_name}` on {attempt_name} ({} GB VRAM) in round {round}/{rounds_label}.",
                                        attempt_gpu.vram_gb()
                                    ),
                                )
                                .await;
                        }
                        break 'poll_rounds;
                    }
                    Err(err) => {
                        if err.contains("cancelled by user") {
                            return Err(err);
                        }
                        if let Ok(after_sessions) = list_sessions_with_auth_and_pgids(
                            auth.as_ref(),
                            Some(Arc::clone(&state.child_pgids)),
                        )
                        .await
                        {
                            if after_sessions.iter().any(|s| s.name == session_name) {
                                state
                                    .push_log(
                                        Some(service),
                                        LogLevel::Info,
                                        format!(
                                            "Session `{session_name}` appeared in `colab sessions` after CLI error/timeout; adopting provisioned VM."
                                        ),
                                    )
                                    .await;
                                provisioned = true;
                                break 'poll_rounds;
                            }
                        }
                        let err_kind = classify_assign_error(&err, attempt_hm, balance_cu);
                        last_err = err.clone();
                        let has_more_in_plan = provision_plan
                            .iter()
                            .skip(attempt_idx + 1)
                            .any(|item| !skipped_attempts.contains(item));

                        match err_kind {
                            AssignErrorKind::AuthExpired => {
                                return Err(format_colab_provision_error_detailed(
                                    attempt_name,
                                    attempt_hm,
                                    &err,
                                    balance_cu,
                                ));
                            }
                            AssignErrorKind::RejectedShape => {
                                skipped_attempts.insert((attempt_gpu, attempt_hm));
                                state
                                    .push_log(
                                        Some(service),
                                        LogLevel::Warn,
                                        format!(
                                            "{attempt_name} High-RAM rejected by Colab (HTTP 400); retrying standard shape / next GPU..."
                                        ),
                                    )
                                    .await;
                                if !has_more_in_plan {
                                    break 'poll_rounds;
                                }
                                continue;
                            }
                            AssignErrorKind::RejectedAccelerator => {
                                skipped_attempts.insert((attempt_gpu, attempt_hm));
                                if has_more_in_plan {
                                    state
                                        .push_log(
                                            Some(service),
                                            LogLevel::Warn,
                                            format!(
                                                "{attempt_name} rejected by Colab (HTTP 400); falling back to next eligible GPU..."
                                            ),
                                        )
                                        .await;
                                } else {
                                    break 'poll_rounds;
                                }
                            }
                            AssignErrorKind::QuotaExceeded => {
                                if balance_cu.is_some_and(|b| b <= 0.0) || !has_more_in_plan {
                                    return Err(format_colab_provision_error_detailed(
                                        attempt_name,
                                        attempt_hm,
                                        &err,
                                        balance_cu,
                                    ));
                                }
                                skipped_attempts.insert((attempt_gpu, attempt_hm));
                                state
                                    .push_log(
                                        Some(service),
                                        LogLevel::Warn,
                                        format!(
                                            "{attempt_name} hit tier/quota rejection; falling back to next eligible GPU..."
                                        ),
                                    )
                                    .await;
                            }
                            AssignErrorKind::TransientCapacity => {
                                state
                                    .push_log(
                                        Some(service),
                                        LogLevel::Warn,
                                        format!(
                                            "{attempt_name}{shape_tag} unavailable (transient capacity/412/timeout); continuing retry plan..."
                                        ),
                                    )
                                    .await;
                            }
                            AssignErrorKind::Other => {
                                if !has_more_in_plan {
                                    return Err(format_colab_provision_error_detailed(
                                        attempt_name,
                                        attempt_hm,
                                        &err,
                                        balance_cu,
                                    ));
                                }
                                skipped_attempts.insert((attempt_gpu, attempt_hm));
                                state
                                    .push_log(
                                        Some(service),
                                        LogLevel::Warn,
                                        format!(
                                            "{attempt_name}{shape_tag} failed unexpectedly; trying next fallback GPU..."
                                        ),
                                    )
                                    .await;
                            }
                        }

                        // Brief inter-GPU cooldown so rapid fallbacks don't burst Colab's assign endpoint.
                        if attempt_idx + 1 < plan_len {
                            tokio::select! {
                                _ = tokio::time::sleep(Duration::from_secs(PROVISION_INTER_GPU_COOLDOWN_SECS)) => {}
                                _ = cancel_rx.changed() => {
                                    if is_service_cancelled(state, service).await {
                                        return Err("Startup cancelled by user".to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Fast-tier auto-fallback after 2 rounds of 503 on high-VRAM A100/H100 models
            if !provisioned
                && round == 2
                && allow_model_fallback
                && fallback_from_model_id.is_none()
            {
                if let Some(fb_id) =
                    crate::config::fast_tier_fallback_model_id(service, &active_model_id, catalog)
                {
                    if let Some(fb_entry) =
                        catalog.iter().find(|m| m.id == fb_id && m.service == service)
                    {
                        fallback_from_model_id = Some(active_model_id.clone());
                        active_model_id = fb_entry.id.clone();
                        active_hf_repo = fb_entry.hf_repo.clone();
                        active_default_lora = fb_entry.default_lora.clone();
                        active_desired_gpu = fb_entry.recommended_gpu;
                        active_high_mem = false;
                        let fb_vram = fb_entry.vram_gb.max(0.0).ceil() as u32;
                        provision_plan = build_gpu_provision_plan(
                            active_desired_gpu,
                            false,
                            fb_vram,
                            eligible.as_deref(),
                            &occupied_gpus,
                            &[],
                        );
                        skipped_attempts.clear();
                        tried_labels.clear();
                        {
                            let mut svcs = state.services.write().await;
                            if let Some(rt) = svcs.get_mut(&service) {
                                rt.active_model_id = Some(active_model_id.clone());
                                rt.fallback_from_model_id = fallback_from_model_id.clone();
                            }
                        }
                        state.emit_service_state(service).await;
                        state
                            .push_log(
                                Some(service),
                                LogLevel::Warn,
                                format!(
                                    "High-VRAM GPUs unavailable after 2 rounds (HTTP 503); switching to fast L4/T4 model `{}` ({})...",
                                    fb_entry.name, active_model_id
                                ),
                            )
                            .await;
                        continue 'poll_rounds;
                    }
                }
            }

            let has_retriable_candidates = provision_plan
                .iter()
                .any(|item| !skipped_attempts.contains(item));
            if !provisioned && (!attempted_this_round || !has_retriable_candidates) {
                break 'poll_rounds;
            }

            if !provisioned && round < poll_rounds {
                let active_pool: Vec<&str> = provision_plan
                    .iter()
                    .filter(|item| !skipped_attempts.contains(item))
                    .map(|(g, _)| g.as_cli_arg())
                    .collect();
                let pool_label = if active_pool.is_empty() {
                    tried_labels.join(" / ")
                } else {
                    let mut uniq = Vec::new();
                    for name in active_pool {
                        if !uniq.contains(&name) {
                            uniq.push(name);
                        }
                    }
                    uniq.join(" / ")
                };
                let wait_msg = format!(
                    "Round {round}/{rounds_label}: busy ({pool_label}); cooldown {round_cooldown_secs}s before round {}/{rounds_label}...",
                    round + 1
                );
                state
                    .push_log(Some(service), LogLevel::Warn, wait_msg.clone())
                    .await;
                state
                    .set_boot_stage(
                        service,
                        BootStage::ProvisioningVm,
                        None,
                        Some(wait_msg),
                        None,
                    )
                    .await;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(round_cooldown_secs)) => {}
                    _ = cancel_rx.changed() => {
                        if is_service_cancelled(state, service).await {
                            return Err("Startup cancelled by user".to_string());
                        }
                    }
                }
            }
        }

        if !provisioned {
            let tried_str = if tried_labels.is_empty() {
                gpu.to_string()
            } else {
                tried_labels.join(" / ")
            };
            return Err(format_colab_provision_error_detailed(
                &tried_str,
                last_attempt_hm,
                &last_err,
                balance_cu,
            ));
        }
    }

    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    crate::machines::heal_session_kernel(state, Some(service), session_name).await;

    // 2. Optionally mount & verify Google Drive for Hugging Face / TTS cache persistence
    let mut drive_verified_mounted = false;
    if use_drive_cache {
        state
            .set_boot_stage(
                service,
                BootStage::MountingDrive,
                None,
                Some(drive_cache_path.to_string()),
                None,
            )
            .await;
        let mount_res = mount_and_verify_drive_with_cancel(
            state,
            Some(service),
            session_name,
            drive_cache_path,
            None,
            Some(cancel_rx.clone()),
            true,
        )
        .await;
        if is_service_cancelled(state, service).await {
            return Err("Startup cancelled by user".to_string());
        }
        match mount_res {
            Ok(mounted) => {
                drive_verified_mounted = mounted;
            }
            Err(e) => {
                state
                    .push_log(
                        Some(service),
                        LogLevel::Warn,
                        format!(
                            "Google Drive mount skipped/failed (continuing without Drive cache): {e}"
                        ),
                    )
                    .await;
            }
        }
    } else {
        state
            .set_drive_state(
                DriveStatus::Disabled,
                None,
                None,
                Some(drive_cache_path.to_string()),
            )
            .await;
        if is_service_cancelled(state, service).await {
            return Err("Startup cancelled by user".to_string());
        }
    }

    // 3. Upload worker script from colab-workers/
    state
        .set_boot_stage(
            service,
            BootStage::UploadingWorker,
            None,
            Some(service.worker_script().to_string()),
            None,
        )
        .await;
    let workers_dir = locate_workers_dir()
        .ok_or_else(|| "Could not locate `colab-workers/` directory".to_string())?;
    let local_script = workers_dir.join(service.worker_script());
    if !local_script.is_file() {
        return Err(format!(
            "Worker script not found: {}",
            local_script.display()
        ));
    }
    let remote_script = format!("/content/{}", service.worker_script());
    let upload_args = vec![
        "upload".to_string(),
        "-s".to_string(),
        session_name.to_string(),
        invoker.format_local_path(&local_script),
        remote_script.clone(),
    ];
    run_colab_streaming(state, service, &upload_args, 60).await?;

    let local_staging = workers_dir.join("cache_staging.py");
    if local_staging.is_file() {
        let staging_args = vec![
            "upload".to_string(),
            "-s".to_string(),
            session_name.to_string(),
            invoker.format_local_path(&local_staging),
            "/content/cache_staging.py".to_string(),
        ];
        if let Err(e) = run_colab_streaming(state, service, &staging_args, 45).await {
            state
                .push_log(
                    Some(service),
                    LogLevel::Warn,
                    format!("Optional cache_staging.py upload skipped: {e}"),
                )
                .await;
        }
    }

    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    // 4. Install worker dependencies and launch remote FastAPI worker in background
    state
        .set_boot_stage(
            service,
            BootStage::InstallingDeps,
            None,
            Some(active_hf_repo.clone()),
            None,
        )
        .await;
    let pip_pkgs = pip_packages_for_service(service, &active_model_id, &active_hf_repo);

    let mut env_parts = vec![
        format!("MODEL_ID={}", shell_escape_single(&active_model_id)),
        format!("MODEL_REPO={}", shell_escape_single(&active_hf_repo)),
        format!("HF_REPO={}", shell_escape_single(&active_hf_repo)),
        format!("PORT={remote_port}"),
        "HOST='127.0.0.1'".to_string(),
    ];
    if let Some(tok) = hf_token {
        if !tok.trim().is_empty() {
            env_parts.push(format!("HF_TOKEN={}", shell_escape_single(tok.trim())));
            env_parts.push(format!(
                "HUGGING_FACE_HUB_TOKEN={}",
                shell_escape_single(tok.trim())
            ));
        }
    }
    append_default_lora_env(&mut env_parts, active_default_lora.as_deref());
    let (drive_envs, cache_flag) = build_drive_cache_env_and_flag(
        service,
        use_drive_cache,
        drive_verified_mounted,
        drive_cache_path,
    );
    env_parts.extend(drive_envs);

    launch_remote_worker(
        state,
        service,
        session_name,
        &remote_script,
        remote_port,
        &active_hf_repo,
        &pip_pkgs,
        &env_parts,
        &cache_flag,
        auth.as_ref(),
    )
    .await?;

    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    // 5. Open local SSH port-forward tunnel (falling back to HTTPS runtime proxy if SSH gateway rejects)
    state
        .set_boot_stage(
            service,
            BootStage::OpeningTunnel,
            None,
            Some(format!("127.0.0.1:{local_port} -> :{remote_port}")),
            None,
        )
        .await;
    let mut tunnel_attempts: usize = 1;
    let mut using_http_proxy = false;
    let mut ssh_stderr_tail = spawn_tunnel(
        state,
        service,
        &invoker,
        session_name,
        local_port,
        remote_port,
    )
    .await?;

    if is_service_cancelled(state, service).await {
        return Err("Startup cancelled by user".to_string());
    }

    // 6. Poll local /health (and use `colab exec` over Jupyter WS only while /health is unreachable)
    state
        .set_boot_stage(
            service,
            BootStage::HealthCheck,
            None,
            Some(format!("Waiting for {active_hf_repo}")),
            None,
        )
        .await;

    let health_url = format!("http://127.0.0.1:{local_port}/health");
    let startup_deadline = Instant::now() + Duration::from_secs(300);
    let overall_deadline = Instant::now() + Duration::from_secs(1800);
    let started_at = Instant::now();
    let mut seen_health_endpoint = false;
    let mut log_offset: u64 = 0;
    let mut last_exec_check = Instant::now() - Duration::from_secs(10);
    let mut last_log_notice = Instant::now();
    let mut last_health_state: Option<(BootStage, Option<i32>, Option<String>)> = None;

    loop {
        // Abort early if user stopped the service while starting
        if is_service_cancelled(state, service).await {
            return Err("Startup cancelled by user".to_string());
        }

        // Verify tunnel process hasn't died (when using SSH tunnel)
        let exited_status = if !using_http_proxy {
            let mut tunnels = state.tunnels.lock().await;
            match tunnels.get_mut(&service) {
                Some(managed) => managed.try_wait().ok().flatten(),
                None => None,
            }
        } else {
            None
        };
        if let Some(exit_status) = exited_status {
            let tail = ssh_stderr_tail.lock().await.join(" | ");
            if !seen_health_endpoint && tunnel_attempts < MAX_TUNNEL_SPAWN_ATTEMPTS {
                tunnel_attempts += 1;
                state
                    .push_log(
                        Some(service),
                        LogLevel::Warn,
                        format!(
                            "SSH tunnel exited prematurely with status {exit_status} ({tail}); retrying ({tunnel_attempts}/{MAX_TUNNEL_SPAWN_ATTEMPTS})..."
                        ),
                    )
                    .await;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    _ = wait_for_service_cancel(&mut cancel_rx, state, service) => {
                        return Err("Startup cancelled by user".to_string());
                    }
                }
                ssh_stderr_tail = spawn_tunnel(
                    state,
                    service,
                    &invoker,
                    session_name,
                    local_port,
                    remote_port,
                )
                .await?;
                continue;
            }
            if !seen_health_endpoint && !using_http_proxy {
                match spawn_http_proxy_tunnel_fallback(
                    state,
                    service,
                    session_name,
                    local_port,
                    remote_port,
                )
                .await
                {
                    Ok(()) => {
                        using_http_proxy = true;
                        state
                            .push_log(
                                Some(service),
                                LogLevel::Warn,
                                format!(
                                    "SSH tunnel failed ({tail}); switched to Colab HTTPS runtime proxy on 127.0.0.1:{local_port}."
                                ),
                            )
                            .await;
                        continue;
                    }
                    Err(proxy_err) => {
                        let msg = if tail.is_empty() {
                            format!(
                                "SSH tunnel exited with status {exit_status}; HTTPS proxy fallback failed: {proxy_err}"
                            )
                        } else {
                            format!(
                                "SSH tunnel exited with status {exit_status}: {tail}; HTTPS proxy fallback failed: {proxy_err}"
                            )
                        };
                        return Err(msg);
                    }
                }
            }
            let msg = if tail.is_empty() {
                format!("SSH tunnel exited prematurely with status {exit_status}")
            } else {
                format!("SSH tunnel exited prematurely with status {exit_status}: {tail}")
            };
            return Err(msg);
        }

        match state
            .http_client
            .get(&health_url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                seen_health_endpoint = true;
                let body_text = resp.text().await.unwrap_or_default();
                if let Ok(health) = serde_json::from_str::<WorkerHealthResponse>(&body_text) {
                    match evaluate_worker_health(&health) {
                        WorkerHealthEval::Ready => {
                            return Ok((
                                extract_vm_resources_from_health(&health),
                                Some(active_model_id),
                                fallback_from_model_id,
                            ));
                        }
                        WorkerHealthEval::Error(err_msg) => {
                            return Err(format!("Remote worker `{service}` failed: {err_msg}"));
                        }
                        WorkerHealthEval::Loading {
                            stage,
                            percent,
                            detail,
                        } => {
                            let pct_key = percent.map(|p| p.round() as i32);
                            let key = (stage, pct_key, detail.clone());
                            if last_health_state.as_ref() != Some(&key) {
                                last_health_state = Some(key);
                                state
                                    .set_boot_stage(service, stage, percent, detail.clone(), None)
                                    .await;
                                if let Some(ref d) = detail {
                                    state
                                        .push_log(
                                            Some(service),
                                            LogLevel::Info,
                                            format!(
                                                "[{:?}] {}% {}",
                                                stage,
                                                pct_key.unwrap_or(0),
                                                d
                                            ),
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                } else {
                    // Legacy worker returning HTTP 200 without JSON fields
                    return Ok((None, Some(active_model_id), fallback_from_model_id));
                }
            }
            _ => {
                if !seen_health_endpoint && Instant::now() > startup_deadline {
                    return Err(format!(
                        "Timed out after 300s waiting for {service} worker /health on 127.0.0.1:{local_port}"
                    ));
                }

                if last_exec_check.elapsed() >= Duration::from_secs(7) {
                    last_exec_check = Instant::now();
                    if let Ok(check) = check_remote_worker_via_exec(
                        session_name,
                        service.as_str(),
                        log_offset,
                        auth.as_ref(),
                        Some(Arc::clone(&state.child_pgids)),
                    )
                    .await
                    {
                        log_offset = check.offset;
                        for line in &check.lines {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            state.push_log(Some(service), LogLevel::Info, trimmed).await;
                            if let Some(p) = parse_progress_line(trimmed) {
                                state
                                    .apply_parsed_progress(
                                        service,
                                        p.stage,
                                        p.percent,
                                        p.detail,
                                        trimmed,
                                    )
                                    .await;
                            } else {
                                state
                                    .apply_parsed_progress(service, None, None, None, trimmed)
                                    .await;
                            }
                        }
                        if !check.alive {
                            let snippet = check.lines.join("\n").trim().to_string();
                            let msg = if snippet.is_empty() {
                                format!(
                                    "Remote worker `{service}` exited prematurely before /health became ready."
                                )
                            } else {
                                format!("Remote worker `{service}` exited early:\n{snippet}")
                            };
                            return Err(msg);
                        }
                    }
                }
            }
        }

        if Instant::now() > overall_deadline {
            return Err(format!(
                "Timed out after 1800s waiting for {service} model load on 127.0.0.1:{local_port}"
            ));
        }

        if last_log_notice.elapsed() >= Duration::from_secs(20) {
            last_log_notice = Instant::now();
            state
                .push_log(
                    Some(service),
                    LogLevel::Info,
                    format!(
                        "Waiting for {service} worker readiness on port {local_port} ({}s elapsed)...",
                        started_at.elapsed().as_secs()
                    ),
                )
                .await;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            _ = wait_for_service_cancel(&mut cancel_rx, state, service) => {
                return Err("Startup cancelled by user".to_string());
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DriveMountTimeouts {
    pub pre_auth: Duration,
    pub auth_wait: Duration,
    pub post_auth: Duration,
}

impl Default for DriveMountTimeouts {
    fn default() -> Self {
        Self {
            pre_auth: Duration::from_secs(90),
            auth_wait: Duration::from_secs(300),
            post_auth: Duration::from_secs(90),
        }
    }
}

async fn collect_stream_tail(
    stderr_tail: &Arc<Mutex<Vec<String>>>,
    stdout_tail: &Arc<Mutex<Vec<String>>>,
) -> String {
    let err = stderr_tail.lock().await;
    if !err.is_empty() {
        return err.join(" | ");
    }
    let out = stdout_tail.lock().await;
    out.join(" | ")
}

pub async fn verify_drive_mounted(session_name: &str) -> Result<bool, String> {
    verify_drive_mounted_with_cancel(session_name, None, None, None).await
}

async fn verify_drive_mounted_with_cancel(
    session_name: &str,
    cancel_ctx: Option<(&Arc<AppState>, ServiceId, watch::Receiver<u64>, bool)>,
    auth: Option<&ColabAccountContext>,
    pgid_registry: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
) -> Result<bool, String> {
    let state_ref = cancel_ctx.as_ref().map(|(st, _, _, _)| Arc::clone(*st));
    let cache_path = if let Some(st) = &state_ref {
        st.config.read().await.drive_cache_path.clone()
    } else {
        "/content/drive/MyDrive/colab-dashboard-cache".to_string()
    };
    let escaped_cache = cache_path.replace('\\', "\\\\").replace('\'', "\\'");
    let script = format!(
        "import json, os, shutil, subprocess\n\
         mounted = (os.path.ismount('/content/drive') or os.path.ismount('/content/drive/MyDrive')) and os.path.isdir('/content/drive/MyDrive')\n\
         out = {{'mounted': bool(mounted)}}\n\
         if mounted:\n\
         \ttry:\n\
         \t\tu = shutil.disk_usage('/content/drive/MyDrive')\n\
         \t\tif u.total > 0:\n\
         \t\t\tout['used_gb'] = round(u.used / (1024**3), 2)\n\
         \t\t\tout['total_gb'] = round(u.total / (1024**3), 2)\n\
         \texcept Exception:\n\
         \t\tpass\n\
         \tcache_dir = '{escaped_cache}'\n\
         \tif os.path.isdir(cache_dir):\n\
         \t\ttry:\n\
         \t\t\tr = subprocess.run(['du', '-sb', cache_dir], capture_output=True, text=True, timeout=4)\n\
         \t\t\tif r.returncode == 0 and r.stdout.strip():\n\
         \t\t\t\tout['cache_used_gb'] = round(int(r.stdout.split()[0]) / (1024**3), 2)\n\
         \t\texcept Exception:\n\
         \t\t\tpass\n\
         print('__COLAB_DRIVE_CHECK__' + json.dumps(out))\n"
    );
    let (ok, stdout, stderr) = run_colab_capture_inner_with_auth_and_pgids(
        &["exec", "-s", session_name, "--timeout", "15"],
        Some(script.as_bytes()),
        20,
        cancel_ctx,
        auth,
        pgid_registry,
    )
    .await?;
    if !ok && !stdout.contains("__COLAB_DRIVE_CHECK__") {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(format!("`colab exec` Drive check failed: {detail}"));
    }
    let details = parse_drive_check_details(&stdout)?;
    if details.mounted {
        if let Some(st) = &state_ref {
            if details.used_gb.is_some()
                || details.total_gb.is_some()
                || details.cache_used_gb.is_some()
            {
                st.set_drive_storage(details.used_gb, details.total_gb, details.cache_used_gb)
                    .await;
            }
        }
    }
    Ok(details.mounted)
}

async fn is_drive_disabled(state: &Arc<AppState>) -> bool {
    !state.config.read().await.use_drive_cache
        || state.get_drive_state().await.drive_status == DriveStatus::Disabled
}

async fn ensure_drive_idle_state(state: &Arc<AppState>) -> DriveConnectionState {
    let target = state.idle_drive_status().await;
    let current = state.get_drive_state().await;
    if current.drive_status == target
        && current.drive_auth_url.is_none()
        && current.drive_error.is_none()
    {
        current
    } else {
        state.set_drive_state(target, None, None, None).await
    }
}

#[cfg(test)]
pub(crate) async fn run_drivemount_with_cmd(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    cmd: Command,
    drive_cache_path: &str,
    on_initial_outcome: &mut Option<oneshot::Sender<DriveConnectionState>>,
    timeouts: DriveMountTimeouts,
) -> Result<(bool, String), String> {
    let cancel_rx = service.map(|svc| state.subscribe_service_cancel(svc));
    let started_active = match service {
        Some(svc) => !is_service_cancelled(state, svc).await,
        None => false,
    };
    run_drivemount_with_cmd_with_cancel(
        state,
        service,
        cmd,
        drive_cache_path,
        on_initial_outcome,
        timeouts,
        cancel_rx,
        started_active,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_drivemount_with_cmd_with_cancel(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    mut cmd: Command,
    _drive_cache_path: &str,
    on_initial_outcome: &mut Option<oneshot::Sender<DriveConnectionState>>,
    timeouts: DriveMountTimeouts,
    mut cancel_rx: Option<watch::Receiver<u64>>,
    started_active: bool,
) -> Result<(bool, String), String> {
    if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Err("Startup cancelled by user".to_string());
    }

    let started_enabled = state.config.read().await.use_drive_cache;
    configure_detached_session(&mut cmd);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn `colab drivemount`: {e}"))?;
    let pid = child.id();
    let mut guard = ProcessGroupDropGuard::new_tracked(pid, Arc::clone(&state.child_pgids));

    let mut stdin_opt = child.stdin.take();
    let stderr_tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let stdout_tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let (url_tx, mut url_rx) = oneshot::channel::<String>();

    let stdout_task = child.stdout.take().map(|out| {
        let st = Arc::clone(state);
        let tail_ref = Arc::clone(&stdout_tail);
        let mut url_sender = Some(url_tx);
        tokio::spawn(async move {
            let mut parser = DriveAuthLineParser::default();
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    st.push_log(service, LogLevel::Info, trimmed).await;
                    {
                        let mut buf = tail_ref.lock().await;
                        if buf.len() >= 10 {
                            buf.remove(0);
                        }
                        buf.push(trimmed.to_string());
                    }
                    if let Some(url) = parser.feed_line(trimmed) {
                        if let Some(tx) = url_sender.take() {
                            let _ = tx.send(url);
                        }
                    }
                }
            }
        })
    });

    let stderr_task = child.stderr.take().map(|err| {
        let st = Arc::clone(state);
        let tail_ref = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    st.push_log(service, LogLevel::Warn, trimmed).await;
                    let mut buf = tail_ref.lock().await;
                    if buf.len() >= 10 {
                        buf.remove(0);
                    }
                    buf.push(trimmed.to_string());
                }
            }
        })
    });

    let pre_auth_sleep = tokio::time::sleep(timeouts.pre_auth);
    tokio::pin!(pre_auth_sleep);

    let detected_url: Option<String> = tokio::select! {
        url_res = &mut url_rx => {
            url_res.ok()
        }
        wait_res = child.wait() => {
            guard.disarm();
            if let Some(t) = stdout_task {
                let _ = timeout(Duration::from_secs(2), t).await;
            }
            if let Some(t) = stderr_task {
                let _ = timeout(Duration::from_secs(2), t).await;
            }
            let tail = collect_stream_tail(&stderr_tail, &stdout_tail).await;
            return match wait_res {
                Ok(status) => Ok((status.success(), tail)),
                Err(e) => Err(format!("Failed waiting for `colab drivemount`: {e}")),
            };
        }
        _ = &mut pre_auth_sleep => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let msg = format!(
                "`colab drivemount` timed out after {}s",
                timeouts.pre_auth.as_secs()
            );
            let snap = if started_enabled && is_drive_disabled(state).await {
                ensure_drive_idle_state(state).await
            } else {
                state
                    .set_drive_state(DriveStatus::Error, None, Some(msg.clone()), None)
                    .await
            };
            if let Some(tx) = on_initial_outcome.take() {
                let _ = tx.send(snap);
            }
            return Err(msg);
        }
        _ = wait_for_optional_drive_service_cancel(&mut cancel_rx, state, service, started_active) => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let snap = ensure_drive_idle_state(state).await;
            if let Some(tx) = on_initial_outcome.take() {
                let _ = tx.send(snap);
            }
            return Err("Startup cancelled by user".to_string());
        }
    };

    if let Some(auth_url) = detected_url {
        let svc_cancelled =
            is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await;
        if svc_cancelled || (started_enabled && is_drive_disabled(state).await) {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let snap = ensure_drive_idle_state(state).await;
            if let Some(tx) = on_initial_outcome.take() {
                let _ = tx.send(snap);
            }
            return Err(if svc_cancelled {
                "Startup cancelled by user".to_string()
            } else {
                "Google Drive authorization cancelled".to_string()
            });
        }

        let (confirm_tx, confirm_rx) = oneshot::channel::<bool>();
        state.register_pending_drive_auth(service, confirm_tx).await;

        let svc_cancelled_after_reg =
            is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await;
        if svc_cancelled_after_reg || (started_enabled && is_drive_disabled(state).await) {
            let _ = state.take_pending_drive_auth().await;
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let snap = ensure_drive_idle_state(state).await;
            if let Some(tx) = on_initial_outcome.take() {
                let _ = tx.send(snap);
            }
            return Err(if svc_cancelled_after_reg {
                "Startup cancelled by user".to_string()
            } else {
                "Google Drive authorization cancelled".to_string()
            });
        }

        let snap = state
            .set_drive_state(
                DriveStatus::AuthRequired,
                Some(auth_url.clone()),
                None,
                None,
            )
            .await;
        crate::notifications::send_system_notification(
            state,
            crate::notifications::NotificationEvent::DriveAuthRequired { service },
        )
        .await;
        if let Some(svc) = service {
            state
                .set_boot_stage(
                    svc,
                    BootStage::MountingDrive,
                    Some(10.0),
                    Some("Waiting for Google Drive authorization...".to_string()),
                    None,
                )
                .await;
        }
        state
            .push_log(
                service,
                LogLevel::Info,
                format!("Google Drive authorization required. Open URL and confirm: {auth_url}"),
            )
            .await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }

        let auth_sleep = tokio::time::sleep(timeouts.auth_wait);
        tokio::pin!(auth_sleep);
        tokio::select! {
            res = confirm_rx => {
                let _ = state.take_pending_drive_auth().await;
                if !matches!(res, Ok(true)) {
                    kill_child_group(&mut child, pid).await;
                    guard.disarm();
                    if let Some(t) = stdout_task {
                        t.abort();
                    }
                    if let Some(t) = stderr_task {
                        t.abort();
                    }
                    let _ = ensure_drive_idle_state(state).await;
                    return Err("Google Drive authorization cancelled".to_string());
                }
            }
            wait_res = child.wait() => {
                let _ = state.take_pending_drive_auth().await;
                guard.disarm();
                if let Some(t) = stdout_task {
                    let _ = timeout(Duration::from_secs(2), t).await;
                }
                if let Some(t) = stderr_task {
                    let _ = timeout(Duration::from_secs(2), t).await;
                }
                let tail = collect_stream_tail(&stderr_tail, &stdout_tail).await;
                return match wait_res {
                    Ok(status) => Ok((status.success(), tail)),
                    Err(e) => Err(format!("Failed waiting for `colab drivemount`: {e}")),
                };
            }
            _ = &mut auth_sleep => {
                let _ = state.take_pending_drive_auth().await;
                kill_child_group(&mut child, pid).await;
                guard.disarm();
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                let msg = format!(
                    "Timed out after {}s waiting for Google Drive authorization",
                    timeouts.auth_wait.as_secs()
                );
                if started_enabled && is_drive_disabled(state).await {
                    let _ = ensure_drive_idle_state(state).await;
                } else {
                    state
                        .set_drive_state(DriveStatus::Error, None, Some(msg.clone()), None)
                        .await;
                }
                return Err(msg);
            }
            _ = wait_for_optional_drive_service_cancel(&mut cancel_rx, state, service, started_active) => {
                let _ = state.take_pending_drive_auth().await;
                kill_child_group(&mut child, pid).await;
                guard.disarm();
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                let _ = ensure_drive_idle_state(state).await;
                return Err("Startup cancelled by user".to_string());
            }
        }

        let svc_cancelled_post_confirm =
            is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await;
        if svc_cancelled_post_confirm || (started_enabled && is_drive_disabled(state).await) {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let _ = ensure_drive_idle_state(state).await;
            return Err(if svc_cancelled_post_confirm {
                "Startup cancelled by user".to_string()
            } else {
                "Google Drive authorization cancelled".to_string()
            });
        }

        state
            .set_drive_state(DriveStatus::Mounting, None, None, None)
            .await;

        if let Some(mut stdin) = stdin_opt.take() {
            let _ = stdin.write_all(b"\n").await;
            let _ = stdin.flush().await;
            drop(stdin);
        }
    }

    let post_auth_sleep = tokio::time::sleep(timeouts.post_auth);
    tokio::pin!(post_auth_sleep);
    let status = tokio::select! {
        wait_res = child.wait() => {
            match wait_res {
                Ok(s) => {
                    guard.disarm();
                    s
                }
                Err(e) => {
                    kill_child_group(&mut child, pid).await;
                    guard.disarm();
                    if let Some(t) = stdout_task {
                        t.abort();
                    }
                    if let Some(t) = stderr_task {
                        t.abort();
                    }
                    return Err(format!("Failed waiting for `colab drivemount`: {e}"));
                }
            }
        }
        _ = &mut post_auth_sleep => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let msg = format!(
                "`colab drivemount` timed out after {}s following authorization",
                timeouts.post_auth.as_secs()
            );
            if started_enabled && is_drive_disabled(state).await {
                let _ = ensure_drive_idle_state(state).await;
            } else {
                state
                    .set_drive_state(DriveStatus::Error, None, Some(msg.clone()), None)
                    .await;
            }
            return Err(msg);
        }
        _ = wait_for_optional_drive_service_cancel(&mut cancel_rx, state, service, started_active) => {
            kill_child_group(&mut child, pid).await;
            guard.disarm();
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            let _ = ensure_drive_idle_state(state).await;
            return Err("Startup cancelled by user".to_string());
        }
    };

    if let Some(t) = stdout_task {
        let _ = timeout(Duration::from_secs(2), t).await;
    }
    if let Some(t) = stderr_task {
        let _ = timeout(Duration::from_secs(2), t).await;
    }

    let tail = collect_stream_tail(&stderr_tail, &stdout_tail).await;
    Ok((status.success(), tail))
}

pub(crate) async fn mount_and_verify_drive(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    session_name: &str,
    drive_cache_path: &str,
    on_initial_outcome: Option<oneshot::Sender<DriveConnectionState>>,
) -> Result<bool, String> {
    let cancel_rx = service.map(|svc| state.subscribe_service_cancel(svc));
    let started_active = match service {
        Some(svc) => !is_service_cancelled(state, svc).await,
        None => false,
    };
    mount_and_verify_drive_with_cancel(
        state,
        service,
        session_name,
        drive_cache_path,
        on_initial_outcome,
        cancel_rx,
        started_active,
    )
    .await
}

/// One-time local `rclone` Google Drive OAuth setup (loopback, zero future prompts on new VMs).
pub async fn setup_persistent_drive_rclone(
    state: &Arc<AppState>,
) -> Result<DriveConnectionState, String> {
    let conf_path = state.active_rclone_config_path().await;
    if let Some(parent) = conf_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create rclone config dir: {e}"))?;
    }

    state
        .push_log(
            None,
            LogLevel::Info,
            "Starting one-time persistent Google Drive authorization via rclone (browser will open once)...",
        )
        .await;

    let mut cmd = Command::new("rclone");
    cmd.args([
        "config",
        "create",
        "gdrive",
        "drive",
        "scope=drive",
        "--config",
        &conf_path.to_string_lossy(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = tokio::time::timeout(Duration::from_secs(180), cmd.output())
        .await
        .map_err(|_| "Timed out waiting for rclone browser authorization (180s).".to_string())?
        .map_err(|e| {
            format!("`rclone` is not installed or could not be started ({e}). Install rclone and retry.")
        })?;

    if !output.status.success() || !conf_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(format!("rclone Google Drive setup failed: {detail}"));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&conf_path, std::fs::Permissions::from_mode(0o600));
    }

    state
        .push_log(
            None,
            LogLevel::Info,
            "Permanent Google Drive token saved via rclone. Future Colab VMs will mount Drive automatically with zero prompts.",
        )
        .await;

    let status = state.idle_drive_status().await;
    Ok(state.set_drive_state(status, None, None, None).await)
}

pub async fn clear_persistent_drive_rclone(
    state: &Arc<AppState>,
) -> Result<DriveConnectionState, String> {
    let conf_path = state.active_rclone_config_path().await;
    if conf_path.is_file() {
        std::fs::remove_file(&conf_path)
            .map_err(|e| format!("Failed to remove persistent Drive config: {e}"))?;
    }
    let status = state.idle_drive_status().await;
    Ok(state.set_drive_state(status, None, None, None).await)
}

async fn try_mount_drive_via_rclone(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    session_name: &str,
    invoker: &ColabInvoker,
    auth: Option<&ColabAccountContext>,
    cancel_rx: Option<watch::Receiver<u64>>,
    started_active: bool,
) -> Result<bool, String> {
    let conf_path = state.active_rclone_config_path().await;
    if !conf_path.is_file() {
        return Ok(false);
    }

    state
        .push_log(
            service,
            LogLevel::Info,
            format!("Mounting Google Drive automatically via permanent rclone token on `{session_name}`..."),
        )
        .await;

    let remote_conf = "/root/.config/rclone/colabdash.conf";

    // Ensure /root/.config/rclone exists before upload
    let prep_script = "import os\nos.makedirs('/root/.config/rclone', mode=0o700, exist_ok=True)\nos.makedirs('/content/drive/MyDrive', exist_ok=True)\n";
    let _ = run_colab_capture_inner_with_auth_and_pgids(
        &["exec", "-s", session_name, "--timeout", "15"],
        Some(prep_script.as_bytes()),
        20,
        None,
        auth,
        Some(Arc::clone(&state.child_pgids)),
    )
    .await?;

    let upload_args = [
        "upload".to_string(),
        "-s".to_string(),
        session_name.to_string(),
        invoker.format_local_path(&conf_path),
        remote_conf.to_string(),
    ];
    let upload_refs: Vec<&str> = upload_args.iter().map(String::as_str).collect();
    let (up_ok, up_out, up_err) = run_colab_capture_with_auth_and_pgids(
        &upload_refs,
        30,
        auth,
        Some(Arc::clone(&state.child_pgids)),
    )
    .await?;
    if !up_ok {
        return Err(format!(
            "Failed uploading rclone config: {}",
            if !up_err.trim().is_empty() {
                up_err.trim()
            } else {
                up_out.trim()
            }
        ));
    }

    let mount_script = format!(
        "import os, shutil, subprocess, time\n\
         os.chmod('{remote_conf}', 0o600)\n\
         if not shutil.which('rclone'):\n\
         \tsubprocess.run(['bash', '-c', 'curl -fsSL https://rclone.org/install.sh | bash >/dev/null 2>&1'], check=False, timeout=90)\n\
         if not shutil.which('rclone'):\n\
         \traise RuntimeError('rclone installation failed on Colab VM')\n\
         if not (shutil.which('fusermount3') or shutil.which('fusermount')):\n\
         \tsubprocess.run(['bash', '-c', 'apt-get -qq update && apt-get -qq install -y fuse3 >/dev/null 2>&1'], check=False, timeout=90)\n\
         os.makedirs('/content/drive/MyDrive', exist_ok=True)\n\
         if not os.path.ismount('/content/drive/MyDrive'):\n\
         \tproc = subprocess.run(['rclone', 'mount', 'gdrive:', '/content/drive/MyDrive', '--config', '{remote_conf}', '--daemon', '--links', '--dir-cache-time', '5m', '--vfs-cache-mode', 'writes', '--vfs-cache-max-age', '15m'], capture_output=True, text=True, timeout=30)\n\
         \tif proc.returncode != 0:\n\
         \t\traise RuntimeError((proc.stderr or proc.stdout or 'rclone mount failed').strip())\n\
         \tfor _ in range(24):\n\
         \t\tif os.path.ismount('/content/drive/MyDrive'):\n\
         \t\t\tbreak\n\
         \t\ttime.sleep(0.5)\n\
         print('RCLONE_MOUNTED=' + str(os.path.ismount('/content/drive/MyDrive')))\n"
    );
    let cancel_ctx = match (service, cancel_rx.as_ref()) {
        (Some(svc), Some(rx)) => Some((state, svc, rx.clone(), started_active)),
        _ => None,
    };
    let (m_ok, m_out, m_err) = run_colab_capture_inner_with_auth_and_pgids(
        &["exec", "-s", session_name, "--timeout", "120"],
        Some(mount_script.as_bytes()),
        135,
        cancel_ctx,
        auth,
        Some(Arc::clone(&state.child_pgids)),
    )
    .await?;
    if !m_ok || !m_out.contains("RCLONE_MOUNTED=True") {
        let detail = if !m_err.trim().is_empty() {
            m_err.trim()
        } else {
            m_out.trim()
        };
        return Err(format!("rclone mount failed: {}", strip_ipython_ansi(detail)));
    }
    Ok(true)
}

async fn mount_and_verify_drive_with_cancel(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    session_name: &str,
    drive_cache_path: &str,
    mut on_initial_outcome: Option<oneshot::Sender<DriveConnectionState>>,
    cancel_rx: Option<watch::Receiver<u64>>,
    started_active: bool,
) -> Result<bool, String> {
    if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Err("Startup cancelled by user".to_string());
    }

    let _mount_guard = state.drive_mount_lock.lock().await;

    if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Err("Startup cancelled by user".to_string());
    }

    if !state.config.read().await.use_drive_cache {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Ok(false);
    }

    state
        .set_drive_state(
            DriveStatus::Mounting,
            None,
            None,
            Some(drive_cache_path.to_string()),
        )
        .await;

    let auth = state.active_account_context().await;

    let pre_check_cancel = match (service, cancel_rx.as_ref()) {
        (Some(svc), Some(rx)) => Some((state, svc, rx.clone(), started_active)),
        _ => None,
    };
    let pre_verify_res = verify_drive_mounted_with_cancel(
        session_name,
        pre_check_cancel,
        auth.as_ref(),
        Some(Arc::clone(&state.child_pgids)),
    )
    .await;
    if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Err("Startup cancelled by user".to_string());
    }
    if matches!(pre_verify_res, Ok(true)) {
        if is_drive_disabled(state).await {
            let snap = ensure_drive_idle_state(state).await;
            if let Some(tx) = on_initial_outcome.take() {
                let _ = tx.send(snap);
            }
            return Ok(false);
        }
        let snap = state
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Ok(true);
    }

    if is_drive_disabled(state).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Ok(false);
    }

    let Some(invoker) = resolve_colab_invoker() else {
        if is_drive_disabled(state).await {
            let snap = ensure_drive_idle_state(state).await;
            if let Some(tx) = on_initial_outcome.take() {
                let _ = tx.send(snap);
            }
            return Ok(false);
        }
        let msg = "google-colab-cli (`colab`) not found in PATH (or WSL2 on Windows)".to_string();
        let snap = state
            .set_drive_state(DriveStatus::Error, None, Some(msg.clone()), None)
            .await;
        if let Some(tx) = on_initial_outcome.take() {
            let _ = tx.send(snap);
        }
        return Err(msg);
    };

    // Use permanent rclone when authorized; otherwise fall back cleanly to `colab drivemount`
    // so users who haven't set up rclone yet can still mount Drive via browser consent.
    if !state.active_rclone_config_path().await.is_file() {
        state
            .push_log(
                service,
                LogLevel::Info,
                format!("$ colab drivemount -s {session_name}"),
            )
            .await;
        let mut cmd = invoker.build_command();
        invoker.apply_auth_to_command(&mut cmd, auth.as_ref());
        cmd.args(["drivemount", "-s", session_name]);
        let outcome = run_drivemount_with_cmd_with_cancel(
            state,
            service,
            cmd,
            drive_cache_path,
            &mut on_initial_outcome,
            DriveMountTimeouts::default(),
            cancel_rx.clone(),
            started_active,
        )
        .await;
        return finalize_drive_mount_outcome(
            state,
            service,
            session_name,
            drive_cache_path,
            outcome,
            on_initial_outcome.take(),
            cancel_rx,
            started_active,
        )
        .await;
    }

    let outcome = match try_mount_drive_via_rclone(
        state,
        service,
        session_name,
        &invoker,
        auth.as_ref(),
        cancel_rx.clone(),
        started_active,
    )
    .await
    {
        Ok(true) => Ok((true, String::new())),
        Ok(false) => Err(
            "Google Drive (rclone) config was not found for the active account.".to_string(),
        ),
        Err(rclone_err) => Err(rclone_err),
    };

    finalize_drive_mount_outcome(
        state,
        service,
        session_name,
        drive_cache_path,
        outcome,
        on_initial_outcome.take(),
        cancel_rx,
        started_active,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn finalize_drive_mount_outcome(
    state: &Arc<AppState>,
    service: Option<ServiceId>,
    session_name: &str,
    _drive_cache_path: &str,
    outcome: Result<(bool, String), String>,
    on_final: Option<oneshot::Sender<DriveConnectionState>>,
    cancel_rx: Option<watch::Receiver<u64>>,
    started_active: bool,
) -> Result<bool, String> {
    let (cli_ok, tail) = match outcome {
        Ok(pair) => pair,
        Err(e) => {
            if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
                let snap = ensure_drive_idle_state(state).await;
                if let Some(tx) = on_final {
                    let _ = tx.send(snap);
                }
                return Err(e);
            }
            let use_drive_cache = state.config.read().await.use_drive_cache;
            if !use_drive_cache {
                let snap = ensure_drive_idle_state(state).await;
                if let Some(tx) = on_final {
                    let _ = tx.send(snap);
                }
                return Ok(false);
            }
            if state.get_drive_state().await.drive_status == DriveStatus::Disabled {
                let snap = ensure_drive_idle_state(state).await;
                if let Some(tx) = on_final {
                    let _ = tx.send(snap);
                }
                return Err(e);
            }
            let snap = state
                .set_drive_state(DriveStatus::Error, None, Some(e.clone()), None)
                .await;
            if let Some(tx) = on_final {
                let _ = tx.send(snap);
            }
            return Err(e);
        }
    };

    if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_final {
            let _ = tx.send(snap);
        }
        return Err("Startup cancelled by user".to_string());
    }

    if is_drive_disabled(state).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_final {
            let _ = tx.send(snap);
        }
        return Ok(false);
    }

    let auth = state.active_account_context().await;
    let post_check_cancel = match (service, cancel_rx.as_ref()) {
        (Some(svc), Some(rx)) => Some((state, svc, rx.clone(), started_active)),
        _ => None,
    };
    let verify_res = verify_drive_mounted_with_cancel(
        session_name,
        post_check_cancel,
        auth.as_ref(),
        Some(Arc::clone(&state.child_pgids)),
    )
    .await;

    if is_drive_service_cancelled(state, service, cancel_rx.as_ref(), started_active).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_final {
            let _ = tx.send(snap);
        }
        return Err("Startup cancelled by user".to_string());
    }

    if is_drive_disabled(state).await {
        let snap = ensure_drive_idle_state(state).await;
        if let Some(tx) = on_final {
            let _ = tx.send(snap);
        }
        return Ok(false);
    }

    match verify_res {
        Ok(true) => {
            let snap = state
                .set_drive_state(DriveStatus::Mounted, None, None, None)
                .await;
            if let Some(tx) = on_final {
                let _ = tx.send(snap);
            }
            Ok(true)
        }
        Ok(false) => {
            let msg = if !tail.is_empty() {
                format_drive_mount_error(&tail)
            } else if !cli_ok {
                "`colab drivemount` exited with an error and /content/drive is not mounted."
                    .to_string()
            } else {
                "Google Drive verification failed: /content/drive/MyDrive is not mounted."
                    .to_string()
            };
            let snap = state
                .set_drive_state(DriveStatus::Error, None, Some(msg.clone()), None)
                .await;
            if let Some(tx) = on_final {
                let _ = tx.send(snap);
            }
            Err(msg)
        }
        Err(e) => {
            let msg = if tail.is_empty() {
                e
            } else {
                format!("{e} ({tail})")
            };
            let snap = state
                .set_drive_state(DriveStatus::Error, None, Some(msg.clone()), None)
                .await;
            if let Some(tx) = on_final {
                let _ = tx.send(snap);
            }
            Err(msg)
        }
    }
}

pub async fn connect_drive(state: &Arc<AppState>) -> Result<DriveConnectionState, String> {
    let mut cfg = state.config.read().await.clone();
    if !cfg.use_drive_cache {
        cfg.use_drive_cache = true;
        cfg.normalize();
        cfg.save()?;
        {
            let mut cfg_guard = state.config.write().await;
            *cfg_guard = cfg.clone();
        }
        state
            .set_drive_state(
                DriveStatus::Configured,
                None,
                None,
                Some(cfg.drive_cache_path.clone()),
            )
            .await;
        state
            .push_log(
                None,
                LogLevel::Info,
                "Enabled Google Drive model cache in configuration.",
            )
            .await;
    }

    if state.drive_mount_lock.try_lock().is_err() {
        return Ok(state.get_drive_state().await);
    }

    // Ensure one-time permanent rclone token is configured before attempting mount.
    #[cfg(not(test))]
    if !state.active_rclone_config_path().await.is_file() {
        setup_persistent_drive_rclone(state).await?;
    }

    let active_service_session: Option<(Option<ServiceId>, String)> = {
        let services = state.services.read().await;
        services
            .values()
            .find(|s| s.status == ServiceStatus::Running)
            .or_else(|| {
                services
                    .values()
                    .find(|s| s.status == ServiceStatus::Starting)
            })
            .map(|s| (Some(s.service), s.session_name.clone()))
    };

    let (target_service, session_name) = match active_service_session {
        Some(pair) => pair,
        None => {
            let live_sess = list_sessions_for_state(state)
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|s| s.name.starts_with("colabdash-")));
            match live_sess {
                Some(s) => (None, s.name),
                None => {
                    let snap = state
                        .set_drive_state(
                            DriveStatus::Configured,
                            None,
                            None,
                            Some(cfg.drive_cache_path.clone()),
                        )
                        .await;
                    return Ok(snap);
                }
            }
        }
    };

    let (outcome_tx, outcome_rx) = oneshot::channel::<DriveConnectionState>();
    let st = Arc::clone(state);
    let cache_path = cfg.drive_cache_path.clone();
    tokio::spawn(async move {
        if let Err(e) = mount_and_verify_drive(
            &st,
            target_service,
            &session_name,
            &cache_path,
            Some(outcome_tx),
        )
        .await
        {
            st.push_log(target_service, LogLevel::Warn, format!("Drive connect: {e}"))
                .await;
        }
    });

    match outcome_rx.await {
        Ok(snap) => {
            if snap.drive_status == DriveStatus::Error {
                Err(snap
                    .drive_error
                    .unwrap_or_else(|| "Google Drive mount failed.".to_string()))
            } else {
                Ok(snap)
            }
        }
        Err(_) => {
            let snap = state.get_drive_state().await;
            if snap.drive_status == DriveStatus::Error {
                Err(snap
                    .drive_error
                    .unwrap_or_else(|| "Google Drive mount failed.".to_string()))
            } else {
                Ok(snap)
            }
        }
    }
}

pub async fn confirm_drive_auth(state: &Arc<AppState>) -> Result<DriveConnectionState, String> {
    let tx = state
        .take_pending_drive_auth()
        .await
        .ok_or_else(|| "No Google Drive authorization is currently pending.".to_string())?;

    if tx.send(true).is_err() {
        return Err("Pending Google Drive authorization already closed.".to_string());
    }

    match timeout(Duration::from_secs(115), state.drive_mount_lock.lock()).await {
        Ok(_guard) => {
            let snap = state.get_drive_state().await;
            if snap.drive_status == DriveStatus::Error {
                Err(snap
                    .drive_error
                    .unwrap_or_else(|| "Google Drive mount failed.".to_string()))
            } else {
                Ok(snap)
            }
        }
        Err(_) => Err(
            "Timed out waiting for Google Drive mount verification after authorization.".to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct ExecWorkerCheck {
    alive: bool,
    offset: u64,
    #[serde(default)]
    lines: Vec<String>,
}

async fn check_remote_worker_via_exec(
    session_name: &str,
    svc: &str,
    offset: u64,
    auth: Option<&ColabAccountContext>,
    pgids: Option<Arc<std::sync::Mutex<HashSet<u32>>>>,
) -> Result<ExecWorkerCheck, String> {
    let script = format!(
        r#"import json, os
pidfile = "/content/logs/{svc}.pid"
logfile = "/content/logs/{svc}.log"
offset = {offset}
alive = True
if os.path.exists(pidfile):
    try:
        pid = int(open(pidfile).read().strip())
        os.kill(pid, 0)
        stat_p = f"/proc/{{pid}}/stat"
        if os.path.exists(stat_p):
            st = open(stat_p).read().split()
            if len(st) > 2 and st[2] == "Z":
                alive = False
    except Exception:
        alive = False
lines = []
if os.path.exists(logfile):
    try:
        sz = os.path.getsize(logfile)
        if offset > sz:
            offset = 0
        with open(logfile, "rb") as f:
            f.seek(offset)
            data = f.read(65536)
            offset += len(data)
        lines = data.decode("utf-8", errors="replace").splitlines()[-60:]
    except Exception:
        pass
print("__COLAB_EXEC_STATUS__" + json.dumps({{"alive": alive, "offset": offset, "lines": lines}}))
"#
    );

    let (ok, stdout, stderr) = run_colab_capture_with_stdin_auth_and_pgids(
        &["exec", "-s", session_name, "--timeout", "10"],
        script.as_bytes(),
        15,
        auth,
        pgids,
    )
    .await?;

    for line in stdout.lines() {
        if let Some(json_part) = line.trim().strip_prefix("__COLAB_EXEC_STATUS__") {
            return serde_json::from_str::<ExecWorkerCheck>(json_part)
                .map_err(|e| format!("Failed parsing colab exec worker check: {e}"));
        }
    }

    Err(format!(
        "colab exec worker check produced no status (ok={ok}): {}",
        stderr.trim()
    ))
}

async fn spawn_tunnel(
    state: &Arc<AppState>,
    service: ServiceId,
    invoker: &ColabInvoker,
    session_name: &str,
    local_port: u16,
    remote_port: u16,
) -> Result<Arc<Mutex<Vec<String>>>, String> {
    kill_tunnel(state, service).await;
    let auth = state.active_account_context().await;
    let proxy_cmd = invoker.proxy_command_for_session_with_auth(session_name, auth.as_ref());

    state
        .push_log(
            Some(service),
            LogLevel::Info,
            format!(
                "Opening SSH tunnel 127.0.0.1:{local_port} -> {session_name}:127.0.0.1:{remote_port}"
            ),
        )
        .await;

    let mut ssh_cmd = Command::new("ssh");
    configure_detached_session(&mut ssh_cmd);
    apply_non_interactive_ssh_env(&mut ssh_cmd, true);
    invoker.apply_auth_to_ssh_command(&mut ssh_cmd, auth.as_ref());
    ssh_cmd
        .arg("-N")
        .arg("-L")
        .arg(format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"))
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=15")
        .arg("-o")
        .arg("LogLevel=ERROR")
        .arg("-o")
        .arg("StrictHostKeyChecking=no")
        .arg("-o")
        .arg(format!("UserKnownHostsFile={SSH_NULL_HOSTS}"))
        .arg("-o")
        .arg("ServerAliveInterval=30")
        .arg("-o")
        .arg("ServerAliveCountMax=3")
        .arg("-o")
        .arg("ExitOnForwardFailure=yes")
        .arg("-o")
        .arg(format!("ProxyCommand={proxy_cmd}"));

    if let Some(identity) = resolve_ssh_identity() {
        ssh_cmd
            .arg("-i")
            .arg(identity)
            .arg("-o")
            .arg("IdentitiesOnly=yes");
    }

    let tunnel = ssh_cmd
        .arg("root@colab-runtime")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start SSH port-forward tunnel: {e}"))?;

    let mut managed = ManagedChild::new_tracked(tunnel, Arc::clone(&state.child_pgids));
    let stderr_tail = Arc::new(Mutex::new(Vec::<String>::new()));
    if let Some(stderr) = managed.child.stderr.take() {
        let st = Arc::clone(state);
        let tail_ref = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    {
                        let mut buf = tail_ref.lock().await;
                        if buf.len() >= 20 {
                            buf.remove(0);
                        }
                        buf.push(trimmed.to_string());
                    }
                    st.push_log(Some(service), LogLevel::Debug, format!("[ssh] {trimmed}"))
                        .await;
                }
            }
        });
    }

    {
        let mut tunnels = state.tunnels.lock().await;
        tunnels.insert(service, managed);
    }

    Ok(stderr_tail)
}

async fn load_session_proxy_info(
    state: &Arc<AppState>,
    session_name: &str,
) -> Result<(String, String), String> {
    let auth = state.active_account_context().await;
    let sessions_path = auth
        .as_ref()
        .map(|a| a.sessions_path.clone())
        .unwrap_or_else(|| {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("colab-cli")
                .join("sessions.json")
        });
    let raw = tokio::fs::read_to_string(&sessions_path)
        .await
        .map_err(|e| format!("Failed reading {}: {e}", sessions_path.display()))?;
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid sessions JSON: {e}"))?;
    let entry = parsed
        .as_object()
        .and_then(|m| m.get(session_name))
        .or_else(|| {
            parsed.as_array().and_then(|arr| {
                arr.iter()
                    .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(session_name))
            })
        })
        .ok_or_else(|| format!("Session `{session_name}` missing from sessions store"))?;
    let url = entry
        .get("url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Session runtime proxy URL is empty".to_string())?;
    let token = entry
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Session runtime proxy token is empty".to_string())?;
    Ok((url, token))
}

async fn spawn_http_proxy_tunnel_fallback(
    state: &Arc<AppState>,
    service: ServiceId,
    session_name: &str,
    local_port: u16,
    remote_port: u16,
) -> Result<(), String> {
    kill_tunnel(state, service).await;
    let (runtime_url, runtime_token) = load_session_proxy_info(state, session_name).await?;
    let upstream_base = format!("{runtime_url}/proxy/{remote_port}");
    let probe_url = format!("{upstream_base}/health");
    let probe = state
        .http_client
        .get(&probe_url)
        .header("X-Colab-Runtime-Proxy-Token", &runtime_token)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("Colab runtime proxy unreachable: {e}"))?;
    if probe.status() == reqwest::StatusCode::UNAUTHORIZED
        || probe.status() == reqwest::StatusCode::FORBIDDEN
        || probe.status() == reqwest::StatusCode::NOT_FOUND
    {
        return Err(format!(
            "Colab runtime HTTP proxy returned HTTP {}",
            probe.status()
        ));
    }

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", local_port))
        .await
        .map_err(|e| format!("Failed binding local proxy port 127.0.0.1:{local_port}: {e}"))?;
    let client = state.http_client.clone();
    let app = axum::Router::new().fallback(axum::routing::any(
        move |req: axum::extract::Request| {
            let client = client.clone();
            let base = upstream_base.clone();
            let token = runtime_token.clone();
            async move {
                use axum::response::IntoResponse;
                use futures_util::StreamExt;
                let method = req.method().clone();
                let path_q = req
                    .uri()
                    .path_and_query()
                    .map(|p| p.as_str())
                    .unwrap_or("/");
                let target = format!("{base}{path_q}");
                let mut builder = client
                    .request(method, &target)
                    .header("X-Colab-Runtime-Proxy-Token", &token);
                for (name, val) in req.headers() {
                    if name == axum::http::header::HOST
                        || name == axum::http::header::CONNECTION
                        || name == axum::http::header::CONTENT_LENGTH
                    {
                        continue;
                    }
                    builder = builder.header(name, val);
                }
                let body_bytes = match axum::body::to_bytes(req.into_body(), 128 * 1024 * 1024).await
                {
                    Ok(b) => b,
                    Err(e) => {
                        return (axum::http::StatusCode::BAD_REQUEST, e.to_string())
                            .into_response()
                    }
                };
                if !body_bytes.is_empty() {
                    builder = builder.body(body_bytes);
                }
                match builder.send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        let mut out_headers = axum::http::HeaderMap::new();
                        for (k, v) in resp.headers() {
                            if k != axum::http::header::TRANSFER_ENCODING {
                                out_headers.insert(k.clone(), v.clone());
                            }
                        }
                        let stream = resp
                            .bytes_stream()
                            .map(|res| res.map_err(std::io::Error::other));
                        (status, out_headers, axum::body::Body::from_stream(stream))
                            .into_response()
                    }
                    Err(e) => (
                        axum::http::StatusCode::BAD_GATEWAY,
                        format!("Upstream proxy error: {e}"),
                    )
                        .into_response(),
                }
            }
        },
    ));

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    state.proxy_tunnels.lock().await.insert(service, handle);
    Ok(())
}

pub(crate) async fn kill_tunnel(state: &Arc<AppState>, service: ServiceId) {
    let removed = {
        let mut tunnels = state.tunnels.lock().await;
        tunnels.remove(&service)
    };
    if let Some(mut managed) = removed {
        managed.kill_group().await;
    }
    let removed_proxy = {
        let mut proxies = state.proxy_tunnels.lock().await;
        proxies.remove(&service)
    };
    if let Some(handle) = removed_proxy {
        handle.abort();
    }
}

pub async fn ensure_tunnel_healthy(
    state: &Arc<AppState>,
    service: ServiceId,
) -> Result<u16, String> {
    let (local_port, session_name) = {
        let services = state.services.read().await;
        let rt = services.get(&service);
        (
            rt.map(|r| r.local_port)
                .unwrap_or_else(|| service.default_local_port()),
            rt.map(|r| r.session_name.clone())
                .unwrap_or_else(|| service.session_name()),
        )
    };

    // Reap exited tunnel process if tracked
    let dead_tunnel = {
        let mut tunnels = state.tunnels.lock().await;
        if let Some(managed) = tunnels.get_mut(&service) {
            matches!(managed.try_wait(), Ok(Some(_)))
        } else {
            false
        }
    };
    if dead_tunnel {
        kill_tunnel(state, service).await;
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.tunnel_connected = false;
        }
    }

    // Probe local /health
    let health_url = format!("http://127.0.0.1:{local_port}/health");
    if let Ok(resp) = state
        .http_client
        .get(&health_url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        if resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            if let Ok(health) = serde_json::from_str::<WorkerHealthResponse>(&body) {
                match evaluate_worker_health(&health) {
                    WorkerHealthEval::Ready => {
                        let resources = extract_vm_resources_from_health(&health);
                        if resources.is_some() {
                            state.update_service_resources(service, resources).await;
                        }
                        return Ok(local_port);
                    }
                    WorkerHealthEval::Loading { .. } => {
                        return Err("MODEL_LOADING: Model still loading...".to_string());
                    }
                    WorkerHealthEval::Error(err_msg) => {
                        {
                            let mut services = state.services.write().await;
                            if let Some(rt) = services.get_mut(&service) {
                                rt.status = ServiceStatus::Error;
                                rt.tunnel_connected = false;
                                rt.error_message = Some(err_msg.clone());
                                rt.resources = None;
                            }
                        }
                        state.emit_service_state(service).await;
                        return Err(err_msg);
                    }
                }
            }
            return Ok(local_port);
        }
    }

    // Health probe failed
    {
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.tunnel_connected = false;
        }
    }

    let auto_wake = state.config.read().await.auto_wake;
    if auto_wake {
        // Attempt lightweight tunnel-only reconnect if Colab session is still alive
        if let (Some(invoker), Ok(sessions)) =
            (resolve_colab_invoker(), list_sessions_for_state(state).await)
        {
            if sessions.iter().any(|s| s.name == session_name) {
                let remote_port = service.remote_port();
                let mut ssh_reconnected = false;
                if spawn_tunnel(state, service, &invoker, &session_name, local_port, remote_port)
                    .await
                    .is_ok()
                {
                    for _ in 0..10 {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        let tunnel_exited = {
                            let mut tunnels = state.tunnels.lock().await;
                            match tunnels.get_mut(&service) {
                                Some(managed) => matches!(managed.try_wait(), Ok(Some(_))),
                                None => true,
                            }
                        };
                        if tunnel_exited {
                            break;
                        }
                        if let Ok(resp) = state
                            .http_client
                            .get(&health_url)
                            .timeout(Duration::from_secs(2))
                            .send()
                            .await
                        {
                            if resp.status().is_success() {
                                ssh_reconnected = true;
                                break;
                            }
                        }
                    }
                }
                if !ssh_reconnected {
                    let _ = spawn_http_proxy_tunnel_fallback(
                        state,
                        service,
                        &session_name,
                        local_port,
                        remote_port,
                    )
                    .await;
                }
                if let Ok(resp) = state
                    .http_client
                    .get(&health_url)
                    .timeout(Duration::from_secs(2))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        let body = resp.text().await.unwrap_or_default();
                        if let Ok(health) =
                            serde_json::from_str::<WorkerHealthResponse>(&body)
                        {
                            match evaluate_worker_health(&health) {
                                WorkerHealthEval::Ready => {
                                    let resources =
                                        extract_vm_resources_from_health(&health);
                                    {
                                        let mut services = state.services.write().await;
                                        if let Some(rt) = services.get_mut(&service) {
                                            rt.status = ServiceStatus::Running;
                                            rt.tunnel_connected = true;
                                            rt.error_message = None;
                                            if resources.is_some() {
                                                rt.resources = resources;
                                            }
                                        }
                                    }
                                    state.emit_service_state(service).await;
                                    return Ok(local_port);
                                }
                                WorkerHealthEval::Loading { .. } => {
                                    return Err(
                                        "MODEL_LOADING: Model still loading...".to_string(),
                                    );
                                }
                                WorkerHealthEval::Error(err_msg) => {
                                    {
                                        let mut services = state.services.write().await;
                                        if let Some(rt) = services.get_mut(&service) {
                                            rt.status = ServiceStatus::Error;
                                            rt.tunnel_connected = false;
                                            rt.error_message = Some(err_msg.clone());
                                            rt.resources = None;
                                        }
                                    }
                                    state.emit_service_state(service).await;
                                    return Err(err_msg);
                                }
                            }
                        }
                        return Ok(local_port);
                    }
                }
            }
        }

        // Fall back to full service start/re-upload/re-launch
        if let Err(err) = start_service_with_options(state, service, None, None, None).await {
            let mut services = state.services.write().await;
            if let Some(rt) = services.get_mut(&service) {
                if !matches!(rt.status, ServiceStatus::Stopping | ServiceStatus::Sleeping) {
                    rt.status = ServiceStatus::Error;
                    rt.tunnel_connected = false;
                    rt.error_message = Some(err.clone());
                }
                rt.resources = None;
            }
            drop(services);
            state.emit_service_state(service).await;
            return Err(err);
        }

        let updated_port = state
            .services
            .read()
            .await
            .get(&service)
            .map(|r| r.local_port)
            .unwrap_or(local_port);
        return Ok(updated_port);
    }

    let err_msg = format!(
        "Tunnel or worker for `{service}` is unreachable on 127.0.0.1:{local_port} and auto_wake is disabled."
    );
    {
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.status = ServiceStatus::Error;
            rt.tunnel_connected = false;
            rt.error_message = Some(err_msg.clone());
            rt.resources = None;
        }
    }
    state.emit_service_state(service).await;
    Err(err_msg)
}

pub async fn stop_service(state: &Arc<AppState>, service: ServiceId) -> Result<(), String> {
    stop_service_inner(state, service, true).await
}

pub async fn stop_services(state: &Arc<AppState>, services: Vec<ServiceId>) -> Result<(), String> {
    let mut unique: Vec<ServiceId> = Vec::new();
    for svc in services {
        if !unique.contains(&svc) {
            unique.push(svc);
        }
    }
    if unique.is_empty() {
        return Ok(());
    }

    let mut handles = Vec::with_capacity(unique.len());
    for svc in unique {
        let st = Arc::clone(state);
        handles.push((
            svc,
            tokio::spawn(async move { stop_service_inner(&st, svc, false).await }),
        ));
    }

    let mut failures: Vec<String> = Vec::new();
    for (svc, handle) in handles {
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => failures.push(format!("{svc}: {e}")),
            Err(e) => failures.push(format!("{svc}: task failed ({e})")),
        }
    }

    refresh_usage_best_effort(state, "stop_services").await;
    if !failures.is_empty() {
        return Err(format!("Failed to stop service(s): {}", failures.join("; ")));
    }
    Ok(())
}

fn format_stop_failures(outcomes: &[(ServiceId, Result<(), String>)]) -> Option<String> {
    let failures: Vec<String> = outcomes
        .iter()
        .filter_map(|(svc, res)| res.as_ref().err().map(|e| format!("{svc}: {e}")))
        .collect();
    if failures.is_empty() {
        None
    } else {
        Some(format!("Failed to stop service(s): {}", failures.join("; ")))
    }
}

async fn stop_service_inner(
    state: &Arc<AppState>,
    service: ServiceId,
    refresh_usage: bool,
) -> Result<(), String> {
    {
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.status = ServiceStatus::Stopping;
        }
    }
    state.notify_service_cancel(service);
    state.emit_service_state(service).await;

    let any_active_while_stopping = {
        let services = state.services.read().await;
        services
            .values()
            .any(|s| matches!(s.status, ServiceStatus::Running | ServiceStatus::Starting))
    };
    if !any_active_while_stopping {
        state.cancel_pending_drive_auth().await;
    } else {
        state.cancel_pending_drive_auth_for_service(service).await;
    }

    state
        .push_log(
            Some(service),
            LogLevel::Info,
            format!("Stopping service {service} and tearing down tunnel..."),
        )
        .await;

    kill_tunnel(state, service).await;

    // Wait for any cancelled start_service_with_options call to drop start_locks before running
    // `colab stop` and resetting state to Sleeping, preventing a queued start from racing stop.
    let start_lock = state.start_locks.get(&service).cloned();
    let _start_guard = match start_lock {
        Some(ref lock) => Some(lock.lock().await),
        None => None,
    };

    let session_name = service.session_name();
    let stop_args = vec!["stop".to_string(), "-s".to_string(), session_name];
    let stop_res = run_colab_streaming_inner(state, service, &stop_args, 30, false).await;

    {
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.status = ServiceStatus::Sleeping;
            rt.fallback_from_model_id = None;
            rt.started_at = None;
            rt.tunnel_connected = false;
            rt.error_message = None;
            rt.resources = None;
        }
    }
    state
        .set_boot_stage(service, BootStage::Idle, None, None, None)
        .await;

    let any_active_left = {
        let services = state.services.read().await;
        services
            .values()
            .any(|s| matches!(s.status, ServiceStatus::Running | ServiceStatus::Starting))
    };
    if !any_active_left {
        state.reset_drive_to_idle().await;
    }

    if let Err(e) = stop_res {
        let lower = e.to_ascii_lowercase();
        if lower.contains("404") || lower.contains("not found") {
            let _ = list_sessions_for_state(state).await;
            state
                .push_log(
                    Some(service),
                    LogLevel::Info,
                    format!("Session `{}` already gone (404); pruned stale CLI state.", service.session_name()),
                )
                .await;
        } else {
            state
                .push_log(
                    Some(service),
                    LogLevel::Warn,
                    format!("`colab stop` reported: {e}"),
                )
                .await;
        }
    } else {
        state
            .push_log(
                Some(service),
                LogLevel::Info,
                format!("Service {service} stopped cleanly."),
            )
            .await;
    }

    if refresh_usage {
        refresh_usage_best_effort(state, &format!("stop_service:{service}")).await;
    }

    Ok(())
}

pub async fn kill_all_vms(state: &Arc<AppState>) -> Result<(), String> {
    state.cancel_pending_drive_auth().await;
    state
        .push_log(
            None,
            LogLevel::Warn,
            "Kill All VMs triggered — terminating all tunnels and Colab sessions...",
        )
        .await;

    let mut handles = Vec::new();
    for svc in ServiceId::all() {
        let st = Arc::clone(state);
        handles.push(tokio::spawn(async move {
            let _ = stop_service_inner(&st, svc, false).await;
        }));
    }
    for h in handles {
        let _ = h.await;
    }

    // Also sweep any stray colabdash-* sessions reported by `colab sessions`
    let auth = state.active_account_context().await;
    if let Ok(active) = list_sessions_for_state(state).await {
        for sess in active {
            if sess.name.starts_with("colabdash-") {
                let _ = run_colab_capture_with_auth_and_pgids(
                    &["stop", "-s", &sess.name],
                    20,
                    auth.as_ref(),
                    Some(Arc::clone(&state.child_pgids)),
                )
                .await;
                state
                    .push_log(
                        None,
                        LogLevel::Info,
                        format!("Stopped stray managed session `{}`", sess.name),
                    )
                    .await;
            }
        }
    }

    state.reset_drive_to_idle().await;
    refresh_usage_best_effort(state, "kill_all_vms").await;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colab_usage_output() {
        let sample = "\
Current balance: 2500.00 compute units
Usage rate: 1.96/hr
Active assignments: 2
";
        let parsed = parse_usage_output(sample);
        assert_eq!(parsed.balance_cu, Some(2500.0));
        assert_eq!(parsed.usage_rate_per_hour, Some(1.96));
        assert_eq!(parsed.active_assignments, 2);
    }

    #[test]
    fn parses_sessions_output_real_and_table_formats() {
        let empty = "[colab] No active sessions found on server.\n";
        assert!(parse_sessions_output(empty).is_empty());

        let real_v08 = "[colabdash-qwen_vl] gpu-l4-s-ass1a0-1mghciw89liz1 | Hardware: L4 | Shape: Standard | Variant: GPU\n";
        let parsed = parse_sessions_output(real_v08);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "colabdash-qwen_vl");
        assert_eq!(
            parsed[0].endpoint.as_deref(),
            Some("gpu-l4-s-ass1a0-1mghciw89liz1")
        );
        assert_eq!(parsed[0].hardware.as_deref(), Some("L4"));
        assert_eq!(parsed[0].shape.as_deref(), Some("Standard"));
        assert_eq!(parsed[0].variant.as_deref(), Some("GPU"));

        let browser = "[?] gpu-t4-s-xyz | Hardware: T4 | Shape: Standard | Variant: GPU\n";
        let parsed = parse_sessions_output(browser);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "?");
        assert_eq!(parsed[0].endpoint.as_deref(), Some("gpu-t4-s-xyz"));

        let table = "\
Session        GPU   Status
-------------  ----  -------
colabdash-flux L4    Running
colabdash-qwen_vl A100 Running
";
        let list: Vec<String> = parse_sessions_output(table)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(list, vec!["colabdash-flux", "colabdash-qwen_vl"]);
    }

    #[test]
    fn remote_launch_uses_pid_file_never_pkill_f() {
        let cmd = build_remote_launch_command(
            ServiceId::QwenVl,
            "/content/qwen_vl_server.py",
            8000,
            "huihui-ai/Qwen2.5-VL-7B-Instruct-abliterated",
            "fastapi uvicorn",
            &["PORT=8000".to_string()],
            "",
        );
        assert!(!cmd.contains("pkill -f"), "must not self-kill via pkill -f");
        assert!(!cmd.contains("fi && nohup"), "must not chain setup with && directly into &");
        assert!(cmd.contains("</dev/null"));
        assert!(cmd.contains("/content/logs/qwen_vl.pid"));
        assert!(cmd.contains("nohup bash -c"));
        assert!(cmd.contains("disown"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_launch_command_detaches_and_writes_pidfile() {
        let temp_dir = std::env::temp_dir().join(format!("colab-launch-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let pid_file = temp_dir.join("worker.pid");
        let log_file = temp_dir.join("worker.log");

        // Mirror exact build_remote_launch_command structure in temp_dir
        let cmd_str = format!(
            "{{ mkdir -p {dir} && PIDFILE={pid} && if [ -f \"$PIDFILE\" ]; then kill \"$(cat \"$PIDFILE\")\" 2>/dev/null || true; rm -f \"$PIDFILE\"; fi; }} || exit 1; setsid nohup bash -c 'sleep 3' </dev/null >{log} 2>&1 & echo $! > \"$PIDFILE\"; disown $! 2>/dev/null || true",
            dir = shell_escape_single(&temp_dir.display().to_string()),
            pid = shell_escape_single(&pid_file.display().to_string()),
            log = shell_escape_single(&log_file.display().to_string()),
        );

        let started = std::time::Instant::now();
        let out = std::process::Command::new("bash")
            .args(["-lc", &cmd_str])
            .output()
            .expect("bash should execute launch command");
        assert!(out.status.success(), "launch command failed: {:?}", out);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "launch command did not detach immediately (took {:?})",
            started.elapsed()
        );

        let pid_raw = std::fs::read_to_string(&pid_file).expect("PIDFILE should be created");
        let pid: u32 = pid_raw.trim().parse().expect("PIDFILE should contain numeric PID");
        assert!(pid > 0);
        let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn resolve_ssh_identity_ignores_id_rsa() {
        let temp_dir = std::env::temp_dir().join(format!("colab-ssh-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(temp_dir.join("id_rsa"), "fake-rsa").unwrap();
        assert_eq!(resolve_ssh_identity_in(&temp_dir), None);

        std::fs::write(temp_dir.join("id_ecdsa"), "fake-ecdsa").unwrap();
        assert_eq!(
            resolve_ssh_identity_in(&temp_dir),
            Some(temp_dir.join("id_ecdsa"))
        );

        std::fs::write(temp_dir.join("id_ed25519"), "fake-ed25519").unwrap();
        assert_eq!(
            resolve_ssh_identity_in(&temp_dir),
            Some(temp_dir.join("id_ed25519"))
        );
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn parses_worker_health_stages_and_errors() {
        assert_eq!(parse_stage_str("starting"), Some(BootStage::HealthCheck));
        assert_eq!(
            parse_stage_str("downloading"),
            Some(BootStage::DownloadingModel)
        );

        let loading: WorkerHealthResponse = serde_json::from_str(
            r#"{"status":"loading","loaded":false,"stage":"downloading","percent":42.5,"detail":"weights"}"#,
        )
        .unwrap();
        assert_eq!(
            evaluate_worker_health(&loading),
            WorkerHealthEval::Loading {
                stage: BootStage::DownloadingModel,
                percent: Some(42.5),
                detail: Some("weights".to_string()),
            }
        );

        let ready: WorkerHealthResponse = serde_json::from_str(
            r#"{"status":"ok","loaded":true,"stage":"ready","percent":100.0}"#,
        )
        .unwrap();
        assert_eq!(evaluate_worker_health(&ready), WorkerHealthEval::Ready);

        let err: WorkerHealthResponse = serde_json::from_str(
            r#"{"status":"error","loaded":false,"stage":"error","error":"CUDA OOM"}"#,
        )
        .unwrap();
        assert_eq!(
            evaluate_worker_health(&err),
            WorkerHealthEval::Error("CUDA OOM".to_string())
        );

        let legacy: WorkerHealthResponse = serde_json::from_str(r#"{"status":"ok"}"#).unwrap();
        assert_eq!(evaluate_worker_health(&legacy), WorkerHealthEval::Ready);
    }

    #[test]
    fn pip_packages_include_tts_engine_deps() {
        let qwen = pip_packages_for_service(
            ServiceId::QwenVl,
            "huihui-qwen38-27b-abliterated",
            "huihui-ai/Huihui-Qwen3.8-27B-abliterated",
        );
        assert!(qwen.contains("'transformers>=5.2.0'"));
        assert!(qwen.contains("'torchao>=0.16.0'"));
        assert!(qwen.contains("huggingface_hub"));

        let flux = pip_packages_for_service(
            ServiceId::Flux,
            "krea-2-turbo-uncensored",
            "unsloth/Krea-2-Turbo",
        );
        assert!(flux.contains("'diffusers>=0.43.0'"));
        assert!(flux.contains("'transformers>=5.2.0'"));
        assert!(flux.contains("huggingface_hub"));

        let xtts = pip_packages_for_service(ServiceId::TtsTr, "coqui-xtts-v2-tr", "coqui/XTTS-v2");
        assert!(xtts.contains("coqui-tts"));
        assert!(!xtts.contains("chatterbox-tts"));

        let chatter = pip_packages_for_service(
            ServiceId::TtsTr,
            "chatterbox-multilingual-tr",
            "ResembleAI/chatterbox",
        );
        assert!(chatter.contains("chatterbox-tts"));

        let f5 = pip_packages_for_service(
            ServiceId::TtsTr,
            "f5-tts-turkish",
            "marduk-ra/F5-TTS-Turkish",
        );
        assert!(f5.contains("f5-tts"));

        let piper = pip_packages_for_service(
            ServiceId::TtsTr,
            "piper-tr-dfki",
            "rhasspy/piper-voices",
        );
        assert!(piper.contains("piper-tts"));
    }

    #[test]
    fn default_lora_env_propagates_to_remote_launch_command() {
        let mut env_parts = vec!["PORT=8000".to_string()];
        append_default_lora_env(&mut env_parts, None);
        append_default_lora_env(&mut env_parts, Some("   "));
        assert_eq!(env_parts.len(), 1);

        append_default_lora_env(
            &mut env_parts,
            Some("Quiho/Krea2_TextFusion_Refusal-Reduction_LoRA_v1.0_lora"),
        );
        let cmd = build_remote_launch_command(
            ServiceId::Flux,
            "/content/flux_server.py",
            8000,
            "unsloth/Krea-2-Turbo",
            "diffusers",
            &env_parts,
            "",
        );
        assert!(
            cmd.contains("LORA_REPO=") && cmd.contains("Quiho/Krea2_TextFusion_Refusal-Reduction_LoRA_v1.0_lora"),
            "launch command should pass LORA_REPO env: {cmd}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_group_cleanup_terminates_descendants() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30 & wait"]);
        crate::state::configure_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().expect("pid should exist");

        kill_child_group(&mut child, Some(pid)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let still_alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!still_alive, "process group should be terminated");
    }

    #[test]
    fn parses_structured_and_fallback_progress_lines() {
        let structured = r#"[COLAB_PROGRESS] {"stage":"downloading_model","percent":42.5,"detail":"model-00001-of-00004.safetensors"}"#;
        let p = parse_progress_line(structured).expect("should parse structured JSON");
        assert_eq!(p.stage, Some(BootStage::DownloadingModel));
        assert_eq!(p.percent, Some(42.5));
        assert_eq!(
            p.detail.as_deref(),
            Some("model-00001-of-00004.safetensors")
        );

        let tqdm = "Fetching 4 files:  75%|███████▌  | 3/4 [00:12<00:04,  4.00s/it]";
        let p2 = parse_progress_line(tqdm).expect("should parse tqdm");
        assert_eq!(p2.stage, Some(BootStage::DownloadingModel));
        assert_eq!(p2.percent, Some(75.0));

        let shards = "Loading checkpoint shards:  50%|█████     | 2/4 [00:05<00:05]";
        let p3 = parse_progress_line(shards).expect("should parse checkpoint shards");
        assert_eq!(p3.stage, Some(BootStage::LoadingModel));
        assert_eq!(p3.percent, Some(50.0));

        let pip = "Installing collected packages: fastapi, uvicorn";
        let p4 = parse_progress_line(pip).expect("should parse pip line");
        assert_eq!(p4.stage, Some(BootStage::InstallingDeps));
    }

    #[test]
    fn is_usage_auth_error_classifies_auth_failures_vs_transient_errors() {
        assert!(is_usage_auth_error("Not logged in; run colab login"));
        assert!(is_usage_auth_error("HTTP 401 Unauthorized"));
        assert!(is_usage_auth_error("Please authenticate with OAuth"));
        assert!(is_usage_auth_error("Missing credentials"));
        assert!(!is_usage_auth_error("timed out after 15s"));
        assert!(!is_usage_auth_error("HTTP 429 Too Many Requests"));
        assert!(!is_usage_auth_error("connection refused"));
    }

    #[test]
    fn drive_auth_url_parser_extracts_colab_cli_prompt() {
        let mut parser = DriveAuthLineParser::default();
        assert_eq!(
            parser.feed_line("[colab] REQUIRED: Google Drive Authorization needed."),
            None
        );
        assert_eq!(parser.feed_line("Please visit:"), None);
        assert_eq!(parser.feed_line(""), None);
        assert_eq!(
            parser.feed_line("https://accounts.google.com/o/oauth2/auth?client_id=test&scope=drive"),
            Some("https://accounts.google.com/o/oauth2/auth?client_id=test&scope=drive".to_string())
        );
        assert_eq!(
            parser.feed_line("[colab] Opened the authorization page in your default browser."),
            None
        );
    }

    #[test]
    fn drive_check_output_parser_handles_mounted_and_unmounted() {
        assert!(
            parse_drive_check_output("warning line\n__COLAB_DRIVE_CHECK__{\"mounted\": true}\n")
                .unwrap()
        );
        assert!(
            !parse_drive_check_output("__COLAB_DRIVE_CHECK__{\"mounted\": false}\n").unwrap()
        );
        assert!(parse_drive_check_output("random stdout without marker").is_err());
    }

    #[test]
    fn drive_cache_env_and_flag_strictly_gated_on_verified_mount() {
        // Unmounted -> never exports HF_HOME / TTS_HOME / --cache-dir even when use_drive_cache = true
        let (envs_unmounted, flag_unmounted) = build_drive_cache_env_and_flag(
            ServiceId::TtsTr,
            true,
            false,
            "/content/drive/MyDrive/colab-dashboard-cache",
        );
        assert!(envs_unmounted.is_empty());
        assert!(flag_unmounted.is_empty());

        // Disabled -> never exports
        let (envs_disabled, flag_disabled) = build_drive_cache_env_and_flag(
            ServiceId::TtsTr,
            false,
            true,
            "/content/drive/MyDrive/colab-dashboard-cache",
        );
        assert!(envs_disabled.is_empty());
        assert!(flag_disabled.is_empty());

        // Enabled AND verified mounted -> exports COLAB_DRIVE_CACHE_ROOT, HF_HOME, TORCH_HOME, XDG_CACHE_HOME, TTS_HOME (for TtsTr), and --cache-dir
        let (envs_tts, flag_tts) = build_drive_cache_env_and_flag(
            ServiceId::TtsTr,
            true,
            true,
            "/content/drive/MyDrive/colab-dashboard-cache",
        );
        assert_eq!(
            envs_tts,
            vec![
                "COLAB_DRIVE_CACHE_ROOT='/content/drive/MyDrive/colab-dashboard-cache'",
                "HF_HOME='/content/drive/MyDrive/colab-dashboard-cache/hf'",
                "TORCH_HOME='/content/drive/MyDrive/colab-dashboard-cache/torch'",
                "XDG_CACHE_HOME='/content/drive/MyDrive/colab-dashboard-cache/xdg'",
                "TTS_HOME='/content/drive/MyDrive/colab-dashboard-cache/tts'",
            ]
        );
        assert_eq!(
            flag_tts,
            " --cache-dir '/content/drive/MyDrive/colab-dashboard-cache/hf'"
        );

        let (envs_qwen, flag_qwen) = build_drive_cache_env_and_flag(
            ServiceId::QwenVl,
            true,
            true,
            "/content/drive/MyDrive/colab-dashboard-cache",
        );
        assert_eq!(
            envs_qwen,
            vec![
                "COLAB_DRIVE_CACHE_ROOT='/content/drive/MyDrive/colab-dashboard-cache'",
                "HF_HOME='/content/drive/MyDrive/colab-dashboard-cache/hf'",
                "TORCH_HOME='/content/drive/MyDrive/colab-dashboard-cache/torch'",
                "XDG_CACHE_HOME='/content/drive/MyDrive/colab-dashboard-cache/xdg'",
            ]
        );
        assert_eq!(
            flag_qwen,
            " --cache-dir '/content/drive/MyDrive/colab-dashboard-cache/hf'"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn piped_stdin_mock_drivemount_flow() {
        let state = AppState::new(crate::config::AppConfig::default());
        let py_script = r#"
import sys
try:
    with open('/dev/tty') as _:
        print('UNEXPECTED_TTY_OPEN', flush=True)
        sys.exit(2)
except OSError:
    pass
print('\n[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\n\nhttps://accounts.google.com/o/oauth2/auth?mock=1\n', flush=True)
sys.stdout.write('Press Enter after you have granted access... ')
sys.stdout.flush()
line = sys.stdin.readline()
sys.exit(0 if line == '\n' else 3)
"#;
        let mut cmd = Command::new("python3");
        cmd.args(["-c", py_script]);

        let (ready_tx, ready_rx) = oneshot::channel::<DriveConnectionState>();
        let st = Arc::clone(&state);
        let mount_handle = tokio::spawn(async move {
            let _mount_guard = st.drive_mount_lock.lock().await;
            let mut opt_tx = Some(ready_tx);
            let res = run_drivemount_with_cmd(
                &st,
                Some(ServiceId::QwenVl),
                cmd,
                "/content/drive/MyDrive/cache",
                &mut opt_tx,
                DriveMountTimeouts {
                    pre_auth: Duration::from_secs(5),
                    auth_wait: Duration::from_secs(5),
                    post_auth: Duration::from_secs(5),
                },
            )
            .await;
            if matches!(res, Ok((true, _))) {
                st.set_drive_state(
                    DriveStatus::Mounted,
                    None,
                    None,
                    Some("/content/drive/MyDrive/cache".to_string()),
                )
                .await;
            }
            res
        });

        let auth_snap = timeout(Duration::from_secs(5), ready_rx)
            .await
            .expect("should reach AuthRequired promptly")
            .expect("ready_rx should receive snapshot");
        assert_eq!(auth_snap.drive_status, DriveStatus::AuthRequired);
        assert_eq!(
            auth_snap.drive_auth_url.as_deref(),
            Some("https://accounts.google.com/o/oauth2/auth?mock=1")
        );

        let confirmed = confirm_drive_auth(&state)
            .await
            .expect("confirm_drive_auth should succeed");
        assert_eq!(confirmed.drive_status, DriveStatus::Mounted);

        let (ok, _tail) = mount_handle.await.unwrap().unwrap();
        assert!(ok);
    }

    #[tokio::test]
    async fn connect_drive_enables_cache_and_sets_configured_without_spawning_vm_when_sleeping() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let tmp_cfg_root = std::env::temp_dir()
            .join(format!("colab-connect-drive-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_cfg_root).unwrap();
        let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", &tmp_cfg_root);

        let mock_colab = r#"#!/usr/bin/env python3
import sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print("[colab] No active sessions found on server.")
sys.exit(0)
"#;
        let _mock_guard = MockColabPathGuard::new(mock_colab);

        let cfg = crate::config::AppConfig {
            use_drive_cache: false,
            ..Default::default()
        };
        let state = AppState::new(cfg);

        // Clicking Connect Drive when use_drive_cache == false enables and persists it,
        // sets DriveStatus::Configured when sleeping, and never spawns a VM.
        let snap1 = connect_drive(&state)
            .await
            .expect("connect_drive should enable cache and return Configured when sleeping");
        assert_eq!(snap1.drive_status, DriveStatus::Configured);
        assert!(state.config.read().await.use_drive_cache);
        let persisted = crate::config::AppConfig::load_from_path(&crate::config::AppConfig::config_file_path());
        assert!(persisted.use_drive_cache);

        // Subsequent connect_drive when already enabled & sleeping preserves Configured without error or VM spawn
        let snap2 = connect_drive(&state)
            .await
            .expect("connect_drive when sleeping should preserve Configured");
        assert_eq!(snap2.drive_status, DriveStatus::Configured);
        let services = state.services.read().await;
        assert!(services.values().all(|s| s.status == ServiceStatus::Sleeping));

        match prev_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp_cfg_root);
    }

    static COLAB_PATH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(unix)]
    struct MockColabPathGuard {
        dir: PathBuf,
        prev_path: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    impl MockColabPathGuard {
        fn new(python_script: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir()
                .join(format!("colab-mock-path-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let bin = dir.join("colab");
            std::fs::write(&bin, python_script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

            let prev_path = std::env::var_os("PATH");
            let new_path = match &prev_path {
                Some(p) => format!("{}:{}", dir.display(), p.to_string_lossy()),
                None => dir.display().to_string(),
            };
            std::env::set_var("PATH", new_path);
            Self { dir, prev_path }
        }
    }

    #[cfg(unix)]
    impl Drop for MockColabPathGuard {
        fn drop(&mut self) {
            match self.prev_path.take() {
                Some(v) => std::env::set_var("PATH", v),
                None => std::env::remove_var("PATH"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn drive_auth_url_parser_strips_ansi_and_survives_extra_colab_lines() {
        let mut parser = DriveAuthLineParser::default();
        assert_eq!(
            parser.feed_line("\u{1b}[1;33m[colab] REQUIRED: Google Drive Authorization needed.\u{1b}[0m"),
            None
        );
        assert_eq!(
            parser.feed_line("\u{1b}[36mhttps://accounts.google.com/o/oauth2/auth?mock=ansi\u{1b}[0m"),
            Some("https://accounts.google.com/o/oauth2/auth?mock=ansi".to_string())
        );

        // Extra [colab] informational line before a non-accounts.google.com URL
        let mut parser2 = DriveAuthLineParser::default();
        assert_eq!(
            parser2.feed_line("[colab] REQUIRED: Google Drive Authorization needed."),
            None
        );
        assert_eq!(
            parser2.feed_line("[colab] Opened the authorization page in your default browser."),
            None
        );
        assert_eq!(
            parser2.feed_line("https://oauth.example.com/consent?extra=1"),
            Some("https://oauth.example.com/consent?extra=1".to_string())
        );

        // Explicit error line resets awaiting_url
        let mut parser3 = DriveAuthLineParser::default();
        assert_eq!(parser3.feed_line("Please visit:"), None);
        assert_eq!(parser3.feed_line("[colab] Error: auth aborted"), None);
        assert_eq!(
            parser3.feed_line("https://oauth.example.com/should-ignore-after-error"),
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn confirm_drive_auth_multi_thread_fast_exit_does_not_clobber_mounted_or_error() {
        for exit_ok in [true, false] {
            for _ in 0..5 {
                let state = AppState::new(crate::config::AppConfig {
                    use_drive_cache: true,
                    ..Default::default()
                });
                let exit_code = if exit_ok { 0 } else { 1 };
                let py_script = format!(
                    r#"
import sys
print('[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\nhttps://accounts.google.com/o/oauth2/auth?mock=mt', flush=True)
sys.stdin.readline()
sys.exit({exit_code})
"#
                );
                let mut cmd = Command::new("python3");
                cmd.args(["-c", &py_script]);

                let (ready_tx, ready_rx) = oneshot::channel::<DriveConnectionState>();
                let st = Arc::clone(&state);
                let mount_handle = tokio::spawn(async move {
                    let _mount_guard = st.drive_mount_lock.lock().await;
                    st.set_drive_state(DriveStatus::Mounting, None, None, None)
                        .await;
                    let mut opt_tx = Some(ready_tx);
                    let res = run_drivemount_with_cmd(
                        &st,
                        Some(ServiceId::QwenVl),
                        cmd,
                        "/content/drive/MyDrive/cache",
                        &mut opt_tx,
                        DriveMountTimeouts {
                            pre_auth: Duration::from_secs(5),
                            auth_wait: Duration::from_secs(5),
                            post_auth: Duration::from_secs(5),
                        },
                    )
                    .await;
                    match &res {
                        Ok((true, _)) => {
                            st.set_drive_state(DriveStatus::Mounted, None, None, None)
                                .await;
                        }
                        Ok((false, _)) => {
                            st.set_drive_state(
                                DriveStatus::Error,
                                None,
                                Some("drivemount failed".to_string()),
                                None,
                            )
                            .await;
                        }
                        Err(e) => {
                            st.set_drive_state(
                                DriveStatus::Error,
                                None,
                                Some(e.clone()),
                                None,
                            )
                            .await;
                        }
                    }
                    res
                });

                let auth_snap = timeout(Duration::from_secs(5), ready_rx)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(auth_snap.drive_status, DriveStatus::AuthRequired);

                let confirm_res = confirm_drive_auth(&state).await;
                if exit_ok {
                    let confirmed = confirm_res.expect("confirm_drive_auth should succeed");
                    assert_eq!(confirmed.drive_status, DriveStatus::Mounted);
                    assert_eq!(
                        state.get_drive_state().await.drive_status,
                        DriveStatus::Mounted
                    );
                } else {
                    assert!(confirm_res.is_err());
                    assert_eq!(
                        state.get_drive_state().await.drive_status,
                        DriveStatus::Error
                    );
                }
                let _ = mount_handle.await.unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mid_auth_drive_cache_path_update_preserved_on_mount_completion() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let state_flag = std::env::temp_dir()
            .join(format!("colab-mounted-flag-{}", uuid::Uuid::new_v4()));
        let flag_str = state_flag.display().to_string();
        let mock_colab = format!(
            r#"#!/usr/bin/env python3
import os, sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
flag = {flag_repr}
if cmd == "exec":
    mounted = os.path.exists(flag)
    print('__COLAB_DRIVE_CHECK__{{"mounted": ' + ('true' if mounted else 'false') + '}}')
    sys.exit(0)
if cmd == "drivemount":
    print('[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\nhttps://accounts.google.com/o/oauth2/auth?mock=path', flush=True)
    sys.stdin.readline()
    with open(flag, 'w') as f:
        f.write('1')
    sys.exit(0)
sys.exit(0)
"#,
            flag_repr = serde_json::to_string(&flag_str).unwrap(),
        );
        let _mock_guard = MockColabPathGuard::new(&mock_colab);

        let cfg = crate::config::AppConfig {
            use_drive_cache: true,
            drive_cache_path: "/content/drive/MyDrive/initial-path".to_string(),
            ..Default::default()
        };
        let state = AppState::new(cfg);

        let (ready_tx, ready_rx) = oneshot::channel::<DriveConnectionState>();
        let st = Arc::clone(&state);
        let mount_handle = tokio::spawn(async move {
            mount_and_verify_drive(
                &st,
                Some(ServiceId::QwenVl),
                "colabdash-qwen_vl",
                "/content/drive/MyDrive/initial-path",
                Some(ready_tx),
            )
            .await
        });

        let auth_snap = timeout(Duration::from_secs(5), ready_rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(auth_snap.drive_status, DriveStatus::AuthRequired);

        // Simulate concurrent save_config updating drive_cache_path while auth is pending
        {
            let mut c = state.config.write().await;
            c.drive_cache_path = "/content/drive/MyDrive/updated-mid-auth".to_string();
        }
        state
            .set_drive_state(
                DriveStatus::AuthRequired,
                auth_snap.drive_auth_url.clone(),
                None,
                Some("/content/drive/MyDrive/updated-mid-auth".to_string()),
            )
            .await;

        let confirmed = confirm_drive_auth(&state)
            .await
            .expect("confirm_drive_auth should succeed");
        assert_eq!(confirmed.drive_status, DriveStatus::Mounted);
        assert_eq!(
            confirmed.drive_cache_path,
            "/content/drive/MyDrive/updated-mid-auth"
        );
        assert!(mount_handle.await.unwrap().unwrap());
        let _ = std::fs::remove_file(&state_flag);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn disable_while_mounting_keeps_disabled_across_verification() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let state_flag = std::env::temp_dir()
            .join(format!("colab-disable-flag-{}", uuid::Uuid::new_v4()));
        let flag_str = state_flag.display().to_string();
        let mock_colab = format!(
            r#"#!/usr/bin/env python3
import os, sys, time
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
flag = {flag_repr}
if cmd == "exec":
    mounted = os.path.exists(flag)
    print('__COLAB_DRIVE_CHECK__{{"mounted": ' + ('true' if mounted else 'false') + '}}')
    sys.exit(0)
if cmd == "drivemount":
    print('[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\nhttps://accounts.google.com/o/oauth2/auth?mock=disable', flush=True)
    sys.stdin.readline()
    time.sleep(0.35)
    with open(flag, 'w') as f:
        f.write('1')
    sys.exit(0)
sys.exit(0)
"#,
            flag_repr = serde_json::to_string(&flag_str).unwrap(),
        );
        let _mock_guard = MockColabPathGuard::new(&mock_colab);

        let cfg = crate::config::AppConfig {
            use_drive_cache: true,
            drive_cache_path: "/content/drive/MyDrive/cache".to_string(),
            ..Default::default()
        };
        let state = AppState::new(cfg);

        let (ready_tx, ready_rx) = oneshot::channel::<DriveConnectionState>();
        let st = Arc::clone(&state);
        let mount_handle = tokio::spawn(async move {
            mount_and_verify_drive(
                &st,
                Some(ServiceId::QwenVl),
                "colabdash-qwen_vl",
                "/content/drive/MyDrive/cache",
                Some(ready_tx),
            )
            .await
        });

        let auth_snap = timeout(Duration::from_secs(5), ready_rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(auth_snap.drive_status, DriveStatus::AuthRequired);

        let st_confirm = Arc::clone(&state);
        let confirm_handle = tokio::spawn(async move { confirm_drive_auth(&st_confirm).await });

        // Wait briefly so drivemount enters post_auth sleep, then disable Drive cache mid-flight
        tokio::time::sleep(Duration::from_millis(80)).await;
        {
            let mut c = state.config.write().await;
            c.use_drive_cache = false;
        }
        state
            .set_drive_state(DriveStatus::Disabled, None, None, None)
            .await;

        let mount_res = mount_handle.await.unwrap().unwrap();
        assert!(!mount_res, "disabled mount must return Ok(false)");
        let confirm_snap = confirm_handle.await.unwrap().unwrap();
        assert_eq!(confirm_snap.drive_status, DriveStatus::Disabled);
        assert_eq!(
            state.get_drive_state().await.drive_status,
            DriveStatus::Disabled
        );
        let _ = std::fs::remove_file(&state_flag);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_service_cancels_only_target_service_pending_drive_auth() {
        use std::os::unix::fs::PermissionsExt;
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let mock_colab = r#"#!/usr/bin/env python3
import os, sys, time
log_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "commands.log")
with open(log_path, "a") as f:
    f.write("colab " + " ".join(sys.argv[1:]) + "\n")
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print("[colab] No active sessions found on server.")
    sys.exit(0)
if cmd == "new":
    sys.exit(0)
if cmd == "exec":
    print('__COLAB_DRIVE_CHECK__{"mounted": false}')
    sys.exit(0)
if cmd == "drivemount":
    print('[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\nhttps://accounts.google.com/o/oauth2/auth?mock=flux', flush=True)
    sys.stdin.readline()
    sys.exit(0)
if cmd in ("upload", "ssh"):
    time.sleep(2.0)
    sys.exit(0)
if cmd == "stop":
    sys.exit(0)
if cmd == "usage":
    print("Current balance: 100.00 compute units\nUsage rate: 1.00/hr\nActive assignments: 1")
    sys.exit(0)
sys.exit(0)
"#;
        let mock_guard = MockColabPathGuard::new(mock_colab);
        let mock_ssh = r#"#!/usr/bin/env python3
import os, sys
log_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "commands.log")
with open(log_path, "a") as f:
    f.write("ssh " + " ".join(sys.argv[1:]) + "\n")
sys.exit(0)
"#;
        let ssh_bin = mock_guard.dir.join("ssh");
        std::fs::write(&ssh_bin, mock_ssh).unwrap();
        std::fs::set_permissions(&ssh_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd_log_path = mock_guard.dir.join("commands.log");

        let cfg = crate::config::AppConfig {
            use_drive_cache: true,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        {
            let mut services = state.services.write().await;
            let qwen = services.get_mut(&ServiceId::QwenVl).unwrap();
            qwen.status = ServiceStatus::Running;
            qwen.tunnel_connected = true;
        }

        let st_start = Arc::clone(&state);
        let start_handle = tokio::spawn(async move {
            start_service(&st_start, ServiceId::Flux).await
        });

        // Wait until Flux reaches AuthRequired while holding start_locks[Flux] & drive_mount_lock
        timeout(Duration::from_secs(5), async {
            loop {
                if state.get_drive_state().await.drive_status == DriveStatus::AuthRequired {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Flux should reach DriveStatus::AuthRequired");

        assert!(
            state.start_locks[&ServiceId::Flux].try_lock().is_err(),
            "Flux start lock should be held while blocked in AuthRequired"
        );

        // Stopping an unrelated service does NOT cancel Flux's pending auth
        assert!(
            !state
                .cancel_pending_drive_auth_for_service(ServiceId::TtsTr)
                .await
        );
        assert_eq!(
            state.get_drive_state().await.drive_status,
            DriveStatus::AuthRequired
        );

        // Stopping Flux immediately cancels Flux's pending Drive auth and unblocks start_service(Flux)
        timeout(Duration::from_secs(5), stop_service(&state, ServiceId::Flux))
            .await
            .expect("stop_service(Flux) should not hang")
            .expect("stop_service(Flux) should succeed");

        let start_res = timeout(Duration::from_secs(1), start_handle)
            .await
            .expect("start_service(Flux) should unblock immediately after stop_service(Flux)")
            .unwrap();
        assert!(start_res.is_err());

        assert!(
            state.start_locks[&ServiceId::Flux].try_lock().is_ok(),
            "Flux start lock must be released immediately"
        );
        assert!(
            state.drive_mount_lock.try_lock().is_ok(),
            "drive_mount_lock must be released"
        );

        let services = state.services.read().await;
        assert_eq!(services[&ServiceId::Flux].status, ServiceStatus::Sleeping);
        assert_eq!(services[&ServiceId::Flux].progress.stage, BootStage::Idle);
        assert_eq!(services[&ServiceId::QwenVl].status, ServiceStatus::Running);
        drop(services);

        assert_eq!(
            state.get_drive_state().await.drive_status,
            DriveStatus::Configured
        );

        let cmd_log = std::fs::read_to_string(&cmd_log_path).unwrap_or_default();
        let _ = std::fs::remove_file(&cmd_log_path);
        let lines: Vec<&str> = cmd_log.lines().collect();
        assert!(
            lines.iter().any(|l| l.starts_with("colab drivemount -s colabdash-flux")),
            "expected colab drivemount in log, got:\n{cmd_log}"
        );
        assert!(
            lines.iter().any(|l| l.starts_with("colab stop -s colabdash-flux")),
            "expected colab stop in log, got:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("colab upload ") && l.contains("colabdash-flux")),
            "colab upload must NOT be invoked after stop_service cancels AuthRequired:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("colab ssh ") && l.contains("colabdash-flux")),
            "colab ssh must NOT be invoked after stop_service cancels AuthRequired:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("ssh ") && l.contains("colabdash-flux")),
            "ssh tunnel must NOT be invoked after stop_service cancels AuthRequired:\n{cmd_log}"
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_service_during_new_with_drive_cache_aborts_before_drivemount() {
        use std::os::unix::fs::PermissionsExt;
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let mock_colab = r#"#!/usr/bin/env python3
import os, sys, time
base = os.path.dirname(os.path.abspath(__file__))
log_path = os.path.join(base, "commands.log")
with open(log_path, "a") as f:
    f.write("colab " + " ".join(sys.argv[1:]) + "\n")
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print("[colab] No active sessions found on server.")
    sys.exit(0)
if cmd == "new":
    with open(os.path.join(base, "new_started"), "w") as f:
        f.write("1")
    time.sleep(3.0)
    sys.exit(0)
if cmd == "exec":
    print('__COLAB_DRIVE_CHECK__{"mounted": false}')
    sys.exit(0)
if cmd == "drivemount":
    print('[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\nhttps://accounts.google.com/o/oauth2/auth?mock=p4', flush=True)
    sys.stdin.readline()
    sys.exit(0)
if cmd == "stop":
    sys.exit(0)
if cmd == "usage":
    print("Current balance: 100.00 compute units\nUsage rate: 1.00/hr\nActive assignments: 1")
    sys.exit(0)
sys.exit(0)
"#;
        let mock_guard = MockColabPathGuard::new(mock_colab);
        let mock_ssh = r#"#!/usr/bin/env python3
import os, sys
log_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "commands.log")
with open(log_path, "a") as f:
    f.write("ssh " + " ".join(sys.argv[1:]) + "\n")
sys.exit(0)
"#;
        let ssh_bin = mock_guard.dir.join("ssh");
        std::fs::write(&ssh_bin, mock_ssh).unwrap();
        std::fs::set_permissions(&ssh_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let new_started_path = mock_guard.dir.join("new_started");
        let cmd_log_path = mock_guard.dir.join("commands.log");

        let cfg = crate::config::AppConfig {
            use_drive_cache: true,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        {
            let mut services = state.services.write().await;
            let qwen = services.get_mut(&ServiceId::QwenVl).unwrap();
            qwen.status = ServiceStatus::Running;
            qwen.tunnel_connected = true;
        }

        let st_start = Arc::clone(&state);
        let start_handle = tokio::spawn(async move {
            start_service(&st_start, ServiceId::Flux).await
        });

        timeout(Duration::from_secs(5), async {
            while !new_started_path.exists() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("colab new should start");

        timeout(Duration::from_secs(2), stop_service(&state, ServiceId::Flux))
            .await
            .expect("stop_service(Flux) should not hang")
            .expect("stop_service(Flux) should succeed");

        let start_res = timeout(Duration::from_secs(2), start_handle)
            .await
            .expect("start_service(Flux) must abort immediately during colab new")
            .unwrap();
        assert!(start_res.is_err());

        assert!(
            state.start_locks[&ServiceId::Flux].try_lock().is_ok(),
            "Flux start lock must be released"
        );
        assert!(
            state.drive_mount_lock.try_lock().is_ok(),
            "drive_mount_lock must be free"
        );

        let services = state.services.read().await;
        assert_eq!(services[&ServiceId::Flux].status, ServiceStatus::Sleeping);
        assert_eq!(services[&ServiceId::Flux].progress.stage, BootStage::Idle);
        assert_eq!(services[&ServiceId::QwenVl].status, ServiceStatus::Running);
        drop(services);

        assert_ne!(
            state.get_drive_state().await.drive_status,
            DriveStatus::AuthRequired
        );

        let cmd_log = std::fs::read_to_string(&cmd_log_path).unwrap_or_default();
        let lines: Vec<&str> = cmd_log.lines().collect();
        assert!(
            !lines.iter().any(|l| l.starts_with("colab exec ")),
            "colab exec must NOT run after stop_service during colab new:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("colab drivemount ")),
            "colab drivemount must NOT run after stop_service during colab new:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("colab upload ")),
            "colab upload must NOT run after stop_service during colab new:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("colab ssh ")),
            "colab ssh must NOT run after stop_service during colab new:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("ssh ")),
            "ssh must NOT run after stop_service during colab new:\n{cmd_log}"
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_service_during_drivemount_pre_auth_aborts_without_entering_auth_required() {
        use std::os::unix::fs::PermissionsExt;
        let _path_guard = COLAB_PATH_LOCK.lock().await;

        for (qwen_running, stop_sleep_secs) in [(true, 0.0_f64), (false, 0.8_f64)] {
            let mock_colab = format!(
                r#"#!/usr/bin/env python3
import os, sys, time
base = os.path.dirname(os.path.abspath(__file__))
log_path = os.path.join(base, "commands.log")
with open(log_path, "a") as f:
    f.write("colab " + " ".join(sys.argv[1:]) + "\n")
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print("[colab] No active sessions found on server.")
    sys.exit(0)
if cmd == "new":
    sys.exit(0)
if cmd == "exec":
    print('__COLAB_DRIVE_CHECK__{{"mounted": false}}')
    sys.exit(0)
if cmd == "drivemount":
    with open(os.path.join(base, "drivemount_started"), "w") as f:
        f.write("1")
    time.sleep(0.4)
    print('[colab] REQUIRED: Google Drive Authorization needed.\nPlease visit:\nhttps://accounts.google.com/o/oauth2/auth?mock=p5', flush=True)
    sys.stdin.readline()
    sys.exit(0)
if cmd in ("upload", "ssh"):
    time.sleep(2.0)
    sys.exit(0)
if cmd == "stop":
    if {stop_sleep_secs} > 0:
        time.sleep({stop_sleep_secs})
    sys.exit(0)
if cmd == "usage":
    print("Current balance: 100.00 compute units\nUsage rate: 1.00/hr\nActive assignments: 1")
    sys.exit(0)
sys.exit(0)
"#
            );
            let mock_guard = MockColabPathGuard::new(&mock_colab);
            let mock_ssh = r#"#!/usr/bin/env python3
import os, sys
log_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "commands.log")
with open(log_path, "a") as f:
    f.write("ssh " + " ".join(sys.argv[1:]) + "\n")
sys.exit(0)
"#;
            let ssh_bin = mock_guard.dir.join("ssh");
            std::fs::write(&ssh_bin, mock_ssh).unwrap();
            std::fs::set_permissions(&ssh_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let dm_started_path = mock_guard.dir.join("drivemount_started");
            let cmd_log_path = mock_guard.dir.join("commands.log");

            let cfg = crate::config::AppConfig {
                use_drive_cache: true,
                ..Default::default()
            };
            let state = AppState::new(cfg);
            if qwen_running {
                let mut services = state.services.write().await;
                let qwen = services.get_mut(&ServiceId::QwenVl).unwrap();
                qwen.status = ServiceStatus::Running;
                qwen.tunnel_connected = true;
            }

            let st_start = Arc::clone(&state);
            let start_handle = tokio::spawn(async move {
                start_service(&st_start, ServiceId::Flux).await
            });

            timeout(Duration::from_secs(5), async {
                while !dm_started_path.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("colab drivemount should start");

            let st_stop = Arc::clone(&state);
            let stop_handle = tokio::spawn(async move {
                stop_service(&st_stop, ServiceId::Flux).await
            });

            let start_res = timeout(Duration::from_secs(2), start_handle)
                .await
                .expect("start_service(Flux) must unblock immediately during drivemount pre-auth")
                .unwrap();
            assert!(start_res.is_err());

            timeout(Duration::from_secs(3), stop_handle)
                .await
                .expect("stop_service(Flux) should finish")
                .unwrap()
                .expect("stop_service(Flux) should succeed");

            assert_ne!(
                state.get_drive_state().await.drive_status,
                DriveStatus::AuthRequired,
                "drive_status must never enter AuthRequired after stop_service (qwen_running={qwen_running})"
            );
            assert_eq!(
                state.get_drive_state().await.drive_status,
                DriveStatus::Configured
            );
            assert!(
                state.drive_auth_tx.lock().await.is_none(),
                "drive_auth_tx must remain empty"
            );
            assert!(
                state.start_locks[&ServiceId::Flux].try_lock().is_ok(),
                "Flux start lock must be released"
            );
            assert!(
                state.drive_mount_lock.try_lock().is_ok(),
                "drive_mount_lock must be released"
            );

            let services = state.services.read().await;
            assert_eq!(services[&ServiceId::Flux].status, ServiceStatus::Sleeping);
            assert_eq!(services[&ServiceId::Flux].progress.stage, BootStage::Idle);
            if qwen_running {
                assert_eq!(services[&ServiceId::QwenVl].status, ServiceStatus::Running);
            }
            drop(services);

            let cmd_log = std::fs::read_to_string(&cmd_log_path).unwrap_or_default();
            let lines: Vec<&str> = cmd_log.lines().collect();
            assert!(
                !lines.iter().any(|l| l.starts_with("colab upload ")),
                "colab upload must NOT run:\n{cmd_log}"
            );
            assert!(
                !lines.iter().any(|l| l.starts_with("colab ssh ")),
                "colab ssh must NOT run:\n{cmd_log}"
            );
            assert!(
                !lines.iter().any(|l| l.starts_with("ssh ")),
                "ssh must NOT run:\n{cmd_log}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_service_during_upload_aborts_before_ssh_and_tunnel() {
        use std::os::unix::fs::PermissionsExt;
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let mock_colab = r#"#!/usr/bin/env python3
import os, sys, time
base = os.path.dirname(os.path.abspath(__file__))
log_path = os.path.join(base, "commands.log")
with open(log_path, "a") as f:
    f.write("colab " + " ".join(sys.argv[1:]) + "\n")
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print("[colab] No active sessions found on server.")
    sys.exit(0)
if cmd == "new":
    sys.exit(0)
if cmd == "upload":
    with open(os.path.join(base, "upload_started"), "w") as f:
        f.write("1")
    time.sleep(3.0)
    sys.exit(0)
if cmd == "ssh":
    sys.exit(0)
if cmd == "stop":
    sys.exit(0)
if cmd == "usage":
    print("Current balance: 100.00 compute units\nUsage rate: 1.00/hr\nActive assignments: 1")
    sys.exit(0)
sys.exit(0)
"#;
        let mock_guard = MockColabPathGuard::new(mock_colab);
        let mock_ssh = r#"#!/usr/bin/env python3
import os, sys
log_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "commands.log")
with open(log_path, "a") as f:
    f.write("ssh " + " ".join(sys.argv[1:]) + "\n")
sys.exit(0)
"#;
        let ssh_bin = mock_guard.dir.join("ssh");
        std::fs::write(&ssh_bin, mock_ssh).unwrap();
        std::fs::set_permissions(&ssh_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let upload_started_path = mock_guard.dir.join("upload_started");
        let cmd_log_path = mock_guard.dir.join("commands.log");

        let cfg = crate::config::AppConfig {
            use_drive_cache: false,
            ..Default::default()
        };
        let state = AppState::new(cfg);

        let st_start = Arc::clone(&state);
        let start_handle = tokio::spawn(async move {
            start_service(&st_start, ServiceId::Flux).await
        });

        timeout(Duration::from_secs(5), async {
            while !upload_started_path.exists() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("colab upload should start");

        timeout(Duration::from_secs(2), stop_service(&state, ServiceId::Flux))
            .await
            .expect("stop_service(Flux) should not hang")
            .expect("stop_service(Flux) should succeed");

        let start_res = timeout(Duration::from_secs(2), start_handle)
            .await
            .expect("start_service(Flux) must abort immediately during colab upload")
            .unwrap();
        assert!(start_res.is_err());

        assert!(
            state.start_locks[&ServiceId::Flux].try_lock().is_ok(),
            "Flux start lock must be released"
        );

        let services = state.services.read().await;
        assert_eq!(services[&ServiceId::Flux].status, ServiceStatus::Sleeping);
        assert_eq!(services[&ServiceId::Flux].progress.stage, BootStage::Idle);
        drop(services);

        let cmd_log = std::fs::read_to_string(&cmd_log_path).unwrap_or_default();
        let lines: Vec<&str> = cmd_log.lines().collect();
        assert!(
            lines.iter().any(|l| l.starts_with("colab upload -s colabdash-flux")),
            "expected colab upload in log:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("colab ssh ")),
            "colab ssh must NOT run after stop_service during colab upload:\n{cmd_log}"
        );
        assert!(
            !lines.iter().any(|l| l.starts_with("ssh ")),
            "ssh tunnel must NOT run after stop_service during colab upload:\n{cmd_log}"
        );
    }

    #[test]
    fn colab_cli_and_proxy_command_inject_auth_adc_and_config() {
        let invoker = ColabInvoker::Native(PathBuf::from("/usr/local/bin/colab"));
        let ctx = ColabAccountContext {
            account_id: "acc_a".to_string(),
            authorized_user_path: PathBuf::from("/opt/colab-test/accts/acc_a/authorized_user.json"),
            sessions_path: PathBuf::from("/opt/colab-test/accts/acc_a/sessions.json"),
        };

        // Without auth -> legacy ProxyCommand without --auth or --config
        assert_eq!(
            invoker.proxy_command_for_session("colabdash-qwen_vl"),
            "/usr/local/bin/colab ssh --proxy-mode -s colabdash-qwen_vl"
        );
        // With auth -> --auth adc --config <sessions.json> BEFORE `ssh`
        assert_eq!(
            invoker.proxy_command_for_session_with_auth("colabdash-qwen_vl", Some(&ctx)),
            "/usr/local/bin/colab --auth adc --config /opt/colab-test/accts/acc_a/sessions.json ssh --proxy-mode -s colabdash-qwen_vl"
        );

        // apply_auth_to_command prepends --auth adc --config BEFORE subcommand and sets env
        let mut cmd = invoker.build_command();
        invoker.apply_auth_to_command(&mut cmd, Some(&ctx));
        cmd.args(["new", "-s", "colabdash-qwen_vl"]);
        let std_cmd = cmd.as_std();
        let args: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "--auth",
                "adc",
                "--config",
                "/opt/colab-test/accts/acc_a/sessions.json",
                "new",
                "-s",
                "colabdash-qwen_vl",
            ]
        );
        let envs: std::collections::HashMap<String, String> = std_cmd
            .get_envs()
            .filter_map(|(k, v)| {
                Some((
                    k.to_string_lossy().into_owned(),
                    v?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        assert_eq!(
            envs.get("GOOGLE_APPLICATION_CREDENTIALS").map(String::as_str),
            Some("/opt/colab-test/accts/acc_a/authorized_user.json")
        );

        // None auth adds neither args nor GOOGLE_APPLICATION_CREDENTIALS
        let mut legacy_cmd = invoker.build_command();
        invoker.apply_auth_to_command(&mut legacy_cmd, None);
        legacy_cmd.args(["usage"]);
        let legacy_args: Vec<String> = legacy_cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(legacy_args, vec!["usage"]);
        assert!(!legacy_cmd
            .as_std()
            .get_envs()
            .any(|(k, _)| k == "GOOGLE_APPLICATION_CREDENTIALS"));

        // Windows WSL path + WSLENV helpers
        assert_eq!(
            windows_path_to_wsl(std::path::Path::new(r"C:\Work\dev\accounts\acc_a\sessions.json")),
            "/mnt/c/Work/dev/accounts/acc_a/sessions.json"
        );
        assert_eq!(
            merge_wslenv(None, "GOOGLE_APPLICATION_CREDENTIALS"),
            "GOOGLE_APPLICATION_CREDENTIALS"
        );
        assert_eq!(
            merge_wslenv(
                Some("PATH/l:GOOGLE_APPLICATION_CREDENTIALS"),
                "GOOGLE_APPLICATION_CREDENTIALS"
            ),
            "PATH/l:GOOGLE_APPLICATION_CREDENTIALS"
        );
        assert_eq!(
            merge_wslenv(Some("HOME/p"), "GOOGLE_APPLICATION_CREDENTIALS"),
            "HOME/p:GOOGLE_APPLICATION_CREDENTIALS"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_service_and_kill_all_preserve_configured_when_drive_enabled() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let mock_colab = r#"#!/usr/bin/env python3
import sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print("[colab] No active sessions found on server.")
    sys.exit(0)
if cmd == "usage":
    print("Current balance: 100.00 compute units\nUsage rate: 0.00/hr\nActive assignments: 0")
    sys.exit(0)
sys.exit(0)
"#;
        let _mock_guard = MockColabPathGuard::new(mock_colab);

        // With use_drive_cache=true, stopping last active service or kill_all_vms sets Configured
        let state_enabled = AppState::new(crate::config::AppConfig {
            use_drive_cache: true,
            ..Default::default()
        });
        assert_eq!(
            state_enabled.get_drive_state().await.drive_status,
            DriveStatus::Configured
        );
        {
            let mut svcs = state_enabled.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Running;
        }
        state_enabled
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;

        stop_service_inner(&state_enabled, ServiceId::QwenVl, false)
            .await
            .unwrap();
        assert_eq!(
            state_enabled.get_drive_state().await.drive_status,
            DriveStatus::Configured
        );

        state_enabled
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        kill_all_vms(&state_enabled).await.unwrap();
        assert_eq!(
            state_enabled.get_drive_state().await.drive_status,
            DriveStatus::Configured
        );

        // With use_drive_cache=false, stopping/kill_all sets Disabled
        let state_disabled = AppState::new(crate::config::AppConfig {
            use_drive_cache: false,
            ..Default::default()
        });
        state_disabled
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        kill_all_vms(&state_disabled).await.unwrap();
        assert_eq!(
            state_disabled.get_drive_state().await.drive_status,
            DriveStatus::Disabled
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn check_setup_for_state_reports_accounts_drive_and_onboarding_fields() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let mock_colab = r#"#!/usr/bin/env python3
import sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "version":
    print("Version: 0.9.1")
    sys.exit(0)
if cmd == "usage":
    print("Current balance: 50.00 compute units\nUsage rate: 0.00/hr\nActive assignments: 0")
    sys.exit(0)
sys.exit(0)
"#;
        let _mock_guard = MockColabPathGuard::new(mock_colab);

        let root = std::env::temp_dir().join(format!("colab-setup-state-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::accounts::AccountsStore::load_from_dir(root.clone());
        let cfg = crate::config::AppConfig {
            use_drive_cache: true,
            drive_cache_path: "/content/drive/MyDrive/my-cache".to_string(),
            onboarding_dismissed: true,
            ..Default::default()
        };
        let state = AppState::new_with_accounts(cfg, store);
        state
            .upsert_account_record(
                crate::accounts::AccountRecord {
                    id: "acc_1".to_string(),
                    email: "u@example.com".to_string(),
                    label: "User".to_string(),
                    added_at: "2026-11-29T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();

        let status = check_setup_for_state(&state).await;
        assert!(status.cli_found);
        assert_eq!(status.cli_version.as_deref(), Some("0.9.1"));
        assert_eq!(status.accounts_count, 1);
        assert!(status.use_drive_cache);
        assert_eq!(status.drive_status, DriveStatus::Configured);
        assert_eq!(status.drive_cache_path, "/content/drive/MyDrive/my-cache");
        assert!(status.onboarding_dismissed);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    struct EnvVarGuard {
        saved: Vec<(String, Option<std::ffi::OsString>)>,
    }

    #[cfg(unix)]
    impl EnvVarGuard {
        fn set(vars: &[(&str, Option<&str>)]) -> Self {
            let mut saved = Vec::with_capacity(vars.len());
            for &(k, v) in vars {
                saved.push((k.to_string(), std::env::var_os(k)));
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
            Self { saved }
        }
    }

    #[cfg(unix)]
    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            for (k, prev) in self.saved.drain(..) {
                match prev {
                    Some(v) => std::env::set_var(&k, v),
                    None => std::env::remove_var(&k),
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_colab_streaming_detaches_tty_and_strips_askpass_env() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let _env_guard = EnvVarGuard::set(&[
            ("DISPLAY", Some(":99")),
            ("SSH_ASKPASS", Some("/usr/bin/bad-askpass")),
            ("SSH_ASKPASS_REQUIRE", Some("force")),
            ("GIT_TERMINAL_PROMPT", Some("1")),
        ]);

        let mock_colab = r#"#!/usr/bin/env python3
import os, sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd != "ssh":
    sys.exit(0)
try:
    with open('/dev/tty'):
        print('UNEXPECTED_TTY_OPEN', file=sys.stderr)
        sys.exit(2)
except OSError:
    pass
assert os.environ.get('SSH_ASKPASS_REQUIRE') == 'never', os.environ.get('SSH_ASKPASS_REQUIRE')
assert os.environ.get('SSH_ASKPASS') == '', repr(os.environ.get('SSH_ASKPASS'))
assert os.environ.get('GIT_TERMINAL_PROMPT') == '0', repr(os.environ.get('GIT_TERMINAL_PROMPT'))
assert 'DISPLAY' not in os.environ, f"DISPLAY should be stripped, got {os.environ.get('DISPLAY')}"
print('detached_ok')
sys.exit(0)
"#;
        let _mock_guard = MockColabPathGuard::new(mock_colab);

        let state = AppState::new(crate::config::AppConfig::default());
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Starting;
        }
        let args = vec!["ssh".to_string(), "-s".to_string(), "colabdash-qwen_vl".to_string()];
        run_colab_streaming(&state, ServiceId::QwenVl, &args, 5)
            .await
            .expect("detached ssh streaming should succeed with sanitized env");
    }

    #[cfg(unix)]
    #[test]
    fn remote_launch_command_closes_inherited_fds_above_2() {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;
        use std::os::unix::process::CommandExt;

        let built = build_remote_launch_command(
            ServiceId::QwenVl,
            "/content/qwen_vl_server.py",
            8000,
            "huihui-ai/Qwen2.5-VL-7B-Instruct-abliterated",
            "fastapi",
            &["PORT=8000".to_string()],
            "",
        );
        assert!(built.contains("/proc/$$/fd"));
        assert!(built.contains("exec ${fd}>&-"));

        let temp_dir = std::env::temp_dir().join(format!("colab-fd-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let pid_file = temp_dir.join("worker.pid");
        let log_file = temp_dir.join("worker.log");

        let (mut reader, writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let write_fd = writer.as_raw_fd();

        let inner = format!("{REMOTE_FD_CLEANUP}; sleep 10");
        let cmd_str = format!(
            "{{ mkdir -p {dir} && PIDFILE={pid} && if [ -f \"$PIDFILE\" ]; then kill \"$(cat \"$PIDFILE\")\" 2>/dev/null || true; rm -f \"$PIDFILE\"; fi; }} || exit 1; setsid nohup bash -c {inner_escaped} </dev/null >{log} 2>&1 & echo $! > \"$PIDFILE\"; disown $! 2>/dev/null || true",
            dir = shell_escape_single(&temp_dir.display().to_string()),
            pid = shell_escape_single(&pid_file.display().to_string()),
            inner_escaped = shell_escape_single(&inner),
            log = shell_escape_single(&log_file.display().to_string()),
        );

        let mut cmd = std::process::Command::new("bash");
        cmd.args(["-lc", &cmd_str]);
        unsafe {
            cmd.pre_exec(move || {
                extern "C" {
                    fn dup2(oldfd: std::os::raw::c_int, newfd: std::os::raw::c_int) -> std::os::raw::c_int;
                }
                if dup2(write_fd, 7) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().expect("bash launch should spawn");
        drop(writer);
        let status = child.wait().expect("bash launch should exit");
        assert!(status.success());

        let started = std::time::Instant::now();
        let mut buf = Vec::new();
        reader
            .read_to_end(&mut buf)
            .expect("reader should hit EOF promptly because inherited FD 7 was closed");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "EOF took too long ({:?}); inherited FD 7 leaked to background child",
            started.elapsed()
        );

        if let Ok(pid_raw) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = pid_raw.trim().parse::<i32>() {
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status();
            }
        }
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn launch_worker_retries_ssh_failure_and_recovers() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let temp_dir = std::env::temp_dir().join(format!("colab-retry-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let count_file = temp_dir.join("attempts.txt");
        let count_file_str = count_file.display().to_string();

        // Force `colab exec` to fail so the SSH fallback retry path is exercised deterministically.
        let mock_colab = format!(
            r#"#!/usr/bin/env python3
import sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "exec":
    print("exec disabled for ssh fallback test", file=sys.stderr)
    sys.exit(1)
if cmd != "ssh":
    sys.exit(0)
cf = {count_file_repr}
with open(cf, "a") as f:
    f.write(cmd + "\n")
lines = open(cf).read().splitlines()
if len(lines) == 1:
    print("Bad gateway (HTTP 502): the runtime's local sshd is unreachable.", file=sys.stderr)
    sys.exit(1)
sys.exit(0)
"#,
            count_file_repr = serde_json::to_string(&count_file_str).unwrap(),
        );
        let _mock_guard = MockColabPathGuard::new(&mock_colab);

        let state = AppState::new(crate::config::AppConfig::default());
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Starting;
        }

        launch_remote_worker(
            &state,
            ServiceId::QwenVl,
            "colabdash-qwen_vl",
            "/content/qwen_vl_server.py",
            8001,
            "huihui-ai/Qwen2.5-VL-7B-Instruct-abliterated",
            "fastapi",
            &["PORT=8001".to_string()],
            "",
            None,
        )
        .await
        .expect("second ssh fallback attempt should recover");

        let recorded = std::fs::read_to_string(&count_file).unwrap();
        assert_eq!(recorded.lines().collect::<Vec<_>>(), vec!["ssh", "ssh"]);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn launch_worker_falls_back_to_colab_exec_on_ssh_timeout_and_bounds_double_failure() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let temp_dir = std::env::temp_dir().join(format!("colab-exec-fb-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let sleep_pid_file = temp_dir.join("sleep_child.pid");
        let exec_script_file = temp_dir.join("exec_stdin.py");
        let calls_file = temp_dir.join("calls.txt");
        let exec_fail_flag = temp_dir.join("exec_fail.flag");

        let _env_guard = EnvVarGuard::set(&[("COLAB_SSH_LAUNCH_TIMEOUT_SECS", Some("1"))]);

        let mock_colab = format!(
            r#"#!/usr/bin/env python3
import os, subprocess, sys, time
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd not in ("ssh", "exec"):
    sys.exit(0)
calls_file = {calls_file_repr}
sleep_pid_file = {sleep_pid_file_repr}
exec_script_file = {exec_script_file_repr}
exec_fail_flag = {exec_fail_flag_repr}
with open(calls_file, "a") as f:
    f.write(cmd + "\n")
if cmd == "ssh":
    child = subprocess.Popen(["sleep", "15"])
    with open(sleep_pid_file, "w") as pf:
        pf.write(str(child.pid))
    time.sleep(5)
    sys.exit(0)
if cmd == "exec":
    body = sys.stdin.read()
    with open(exec_script_file, "w") as sf:
        sf.write(body)
    if os.path.exists(exec_fail_flag):
        print("exec failed", file=sys.stderr)
        sys.exit(1)
    print("__COLAB_EXEC_LAUNCH__4242")
    sys.exit(0)
sys.exit(0)
"#,
            calls_file_repr = serde_json::to_string(&calls_file.display().to_string()).unwrap(),
            sleep_pid_file_repr =
                serde_json::to_string(&sleep_pid_file.display().to_string()).unwrap(),
            exec_script_file_repr =
                serde_json::to_string(&exec_script_file.display().to_string()).unwrap(),
            exec_fail_flag_repr =
                serde_json::to_string(&exec_fail_flag.display().to_string()).unwrap(),
        );
        let _mock_guard = MockColabPathGuard::new(&mock_colab);

        let state = AppState::new(crate::config::AppConfig::default());
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Starting;
        }

        // Case 1: Primary `colab exec` succeeds immediately without touching SSH
        let t0 = std::time::Instant::now();
        launch_remote_worker(
            &state,
            ServiceId::QwenVl,
            "colabdash-qwen_vl",
            "/content/qwen_vl_server.py",
            8001,
            "huihui-ai/Qwen2.5-VL-7B-Instruct-abliterated",
            "fastapi",
            &["PORT=8001".to_string()],
            "",
            None,
        )
        .await
        .expect("primary colab exec should succeed directly");
        assert!(t0.elapsed() < Duration::from_secs(3));

        let calls = std::fs::read_to_string(&calls_file).unwrap();
        assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["exec"]);
        let captured_exec = std::fs::read_to_string(&exec_script_file).unwrap();
        assert!(captured_exec.contains("start_new_session=True"));
        assert!(captured_exec.contains("qwen_vl_server.py"));

        // Case 2: Both exec fail and SSH timeout -> bounded error naming both & kills ssh descendant
        std::fs::write(&exec_fail_flag, "1").unwrap();
        let _ = std::fs::write(&calls_file, "");
        let t1 = std::time::Instant::now();
        let err = launch_remote_worker(
            &state,
            ServiceId::QwenVl,
            "colabdash-qwen_vl",
            "/content/qwen_vl_server.py",
            8001,
            "huihui-ai/Qwen2.5-VL-7B-Instruct-abliterated",
            "fastapi",
            &["PORT=8001".to_string()],
            "",
            None,
        )
        .await
        .expect_err("double failure should return error");
        assert!(t1.elapsed() < Duration::from_secs(5));
        assert!(err.contains("colab exec failed: exec failed"), "unexpected err: {err}");
        assert!(err.contains("timed out after 1s"), "unexpected err: {err}");

        // Verify the timed-out ssh child's `sleep 15` descendant was killed by kill_child_group
        tokio::time::sleep(Duration::from_millis(50)).await;
        let leaked_pid: i32 = std::fs::read_to_string(&sleep_pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let still_alive = std::process::Command::new("kill")
            .args(["-0", &leaked_pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!still_alive, "timed-out ssh sleep child {leaked_pid} leaked!");

        assert!(!exec_launch_succeeded("", ""));
        assert!(!exec_launch_succeeded("ok", "Traceback (most recent call last):"));
        assert!(exec_launch_succeeded("__COLAB_EXEC_LAUNCH__99\n", ""));
        assert!(exec_launch_succeeded("ok\n", ""));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn extract_vm_resources_handles_nested_flat_partial_h100_and_legacy_vram_gb() {
        // 1. Nested worker payload
        let nested: WorkerHealthResponse = serde_json::from_str(
            r#"{
                "status": "ok",
                "loaded": true,
                "vram_gb": 24.0,
                "resources": {
                    "gpu_name": "NVIDIA L4",
                    "gpu_model": "NVIDIA L4",
                    "vram_used_mb": 8704.0,
                    "vram_total_mb": 24576.0,
                    "vram_used_gb": 8.5,
                    "vram_total_gb": 24.0,
                    "ram_used_mb": 12288.0,
                    "ram_total_mb": 54272.0,
                    "disk_used_gb": 32.5,
                    "disk_total_gb": 200.0,
                    "cpu_cores": 12
                }
            }"#,
        )
        .unwrap();
        let res_nested = extract_vm_resources_from_health(&nested).unwrap();
        assert_eq!(res_nested.gpu_model.as_deref(), Some("NVIDIA L4"));
        assert_eq!(res_nested.gpu_name.as_deref(), Some("NVIDIA L4"));
        assert_eq!(res_nested.vram_used_mb, Some(8704.0));
        assert_eq!(res_nested.vram_total_mb, Some(24576.0));
        assert_eq!(res_nested.ram_total_gb, Some(53.0));
        assert_eq!(res_nested.cpu_cores, Some(12));

        // 2. Top-level MockHealthServer partial/null/zero payload (T2-F13-02)
        let partial: WorkerHealthResponse = serde_json::from_str(
            r#"{
                "status": "ok",
                "service": "qwen_vl",
                "loaded": true,
                "gpu_name": "NVIDIA T4",
                "vram_used_mb": 0,
                "vram_total_mb": 0,
                "ram_used_mb": null,
                "disk_total_gb": 0,
                "cpu_cores": null
            }"#,
        )
        .unwrap();
        let res_partial = extract_vm_resources_from_health(&partial).unwrap();
        assert_eq!(res_partial.gpu_model.as_deref(), Some("NVIDIA T4"));
        assert_eq!(res_partial.vram_used_mb, Some(0.0));
        assert_eq!(res_partial.vram_total_mb, Some(0.0));
        assert_eq!(res_partial.ram_used_mb, None);
        assert_eq!(res_partial.disk_total_gb, Some(0.0));
        assert_eq!(res_partial.cpu_cores, None);

        // 3. Top-level H100 payload + float cpu_cores (T2-F13-03)
        let h100: WorkerHealthResponse = serde_json::from_str(
            r#"{
                "status": "ok",
                "loaded": true,
                "gpu_name": "NVIDIA H100 80GB HBM3",
                "vram_used_mb": 81715.2,
                "vram_total_mb": 81920.0,
                "vram_used_gb": 79.8,
                "vram_total_gb": 80.0,
                "ram_used_mb": 130560.0,
                "ram_total_mb": 131072.0,
                "ram_used_gb": 127.5,
                "ram_total_gb": 128.0,
                "disk_used_gb": 239.9,
                "disk_total_gb": 240.0,
                "cpu_cores": 64.0
            }"#,
        )
        .unwrap();
        let res_h100 = extract_vm_resources_from_health(&h100).unwrap();
        assert_eq!(
            res_h100.gpu_model.as_deref(),
            Some("NVIDIA H100 80GB HBM3")
        );
        assert_eq!(res_h100.vram_used_gb, Some(79.8));
        assert_eq!(res_h100.vram_total_gb, Some(80.0));
        assert_eq!(res_h100.disk_used_gb, Some(239.9));
        assert_eq!(res_h100.cpu_cores, Some(64));

        // 4. CPU worker with legacy `vram_gb: 0.0` must NOT synthesize `vram_total_mb: 0.0`
        let cpu_worker: WorkerHealthResponse = serde_json::from_str(
            r#"{
                "status": "ok",
                "loaded": true,
                "vram_gb": 0.0,
                "resources": {
                    "gpu_name": null,
                    "vram_used_mb": null,
                    "vram_total_mb": null,
                    "ram_used_mb": 4096.0,
                    "ram_total_mb": 16384.0,
                    "disk_used_gb": 10.0,
                    "disk_total_gb": 100.0,
                    "cpu_cores": 8
                }
            }"#,
        )
        .unwrap();
        let res_cpu = extract_vm_resources_from_health(&cpu_worker).unwrap();
        assert_eq!(res_cpu.gpu_model, None);
        assert_eq!(res_cpu.vram_total_mb, None);
        assert_eq!(res_cpu.vram_total_gb, None);
        assert_eq!(res_cpu.ram_total_mb, Some(16384.0));
        assert_eq!(res_cpu.cpu_cores, Some(8));

        // 5. Legacy `vram_gb > 0` fallback when explicit total fields are absent
        let legacy_gpu: WorkerHealthResponse = serde_json::from_str(
            r#"{"status":"ok","loaded":true,"vram_gb":24.0}"#,
        )
        .unwrap();
        let res_legacy = extract_vm_resources_from_health(&legacy_gpu).unwrap();
        assert_eq!(res_legacy.vram_total_gb, Some(24.0));
        assert_eq!(res_legacy.vram_total_mb, Some(24576.0));

        // 6. Bare health returns None
        let bare: WorkerHealthResponse = serde_json::from_str(r#"{"status":"ok"}"#).unwrap();
        assert_eq!(extract_vm_resources_from_health(&bare), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_services_stops_selected_subset_and_preserves_remaining_resources() {
        let _path_guard = COLAB_PATH_LOCK.lock().await;
        let _mock_guard = MockColabPathGuard::new(
            r#"#!/usr/bin/env python3
import json, sys
cmd = sys.argv[1] if len(sys.argv) > 1 else ""
if cmd == "sessions":
    print(json.dumps([]))
elif cmd == "usage":
    print(json.dumps({"balance": 90.0, "rate": 1.0, "assignments": 1}))
sys.exit(0)
"#,
        );

        let state = AppState::new(crate::config::AppConfig::default());
        let sample_res = |gpu: &str| VmResources {
            gpu_name: Some(gpu.to_string()),
            gpu_model: Some(gpu.to_string()),
            vram_used_mb: Some(4096.0),
            vram_total_mb: Some(16384.0),
            cpu_cores: Some(8),
            ..Default::default()
        };
        {
            let mut svcs = state.services.write().await;
            for (svc, gpu) in [
                (ServiceId::QwenVl, "NVIDIA A100-SXM4-80GB"),
                (ServiceId::Flux, "NVIDIA L4"),
                (ServiceId::TtsTr, "Tesla T4"),
            ] {
                let rt = svcs.get_mut(&svc).unwrap();
                rt.status = ServiceStatus::Running;
                rt.tunnel_connected = true;
                rt.resources = Some(sample_res(gpu));
            }
        }

        // Empty list is a safe no-op
        stop_services(&state, vec![]).await.unwrap();

        // Stop subset (with duplicate entry to test dedup)
        stop_services(&state, vec![ServiceId::Flux, ServiceId::TtsTr, ServiceId::Flux])
            .await
            .unwrap();

        let svcs = state.services.read().await;
        assert_eq!(svcs[&ServiceId::Flux].status, ServiceStatus::Sleeping);
        assert_eq!(svcs[&ServiceId::Flux].resources, None);
        assert_eq!(svcs[&ServiceId::TtsTr].status, ServiceStatus::Sleeping);
        assert_eq!(svcs[&ServiceId::TtsTr].resources, None);

        assert_eq!(svcs[&ServiceId::QwenVl].status, ServiceStatus::Running);
        assert_eq!(
            svcs[&ServiceId::QwenVl]
                .resources
                .as_ref()
                .and_then(|r| r.gpu_model.as_deref()),
            Some("NVIDIA A100-SXM4-80GB")
        );
    }

    #[test]
    fn format_stop_failures_reports_all_partial_batch_errors() {
        let out = format_stop_failures(&[
            (ServiceId::QwenVl, Ok(())),
            (ServiceId::Flux, Err("timeout".into())),
            (ServiceId::TtsTr, Err("tunnel dead".into())),
        ]);
        let msg = out.expect("must report aggregated failures");
        assert!(msg.contains("flux: timeout"), "{msg}");
        assert!(msg.contains("tts_tr: tunnel dead"), "{msg}");
        assert!(!msg.contains("qwen_vl"), "{msg}");
        assert_eq!(
            format_stop_failures(&[(ServiceId::QwenVl, Ok(()))]),
            None
        );
    }

    #[test]
    fn gpu_provision_plan_skips_occupied_gpus_and_classifies_412_and_503() {
        let all = vec![
            GpuType::H100,
            GpuType::G4,
            GpuType::A100,
            GpuType::L4,
            GpuType::T4,
        ];
        // When A100 is free: High-RAM -> Standard -> H100 -> G4
        assert_eq!(
            build_gpu_provision_plan(GpuType::A100, true, 34, Some(&all), &[], &[]),
            vec![
                (GpuType::A100, true),
                (GpuType::A100, false),
                (GpuType::H100, false),
                (GpuType::G4, false),
            ]
        );
        // When A100 is already held by another service: skip A100 completely to avoid HTTP 412
        assert_eq!(
            build_gpu_provision_plan(GpuType::A100, true, 20, Some(&all), &[GpuType::A100], &[]),
            vec![
                (GpuType::H100, false),
                (GpuType::G4, false),
                (GpuType::L4, false),
            ]
        );
        // Custom retry_gpus strictly limits fallback attempts to user-selected GPUs
        assert_eq!(
            build_gpu_provision_plan(
                GpuType::A100,
                false,
                20,
                Some(&all),
                &[],
                &[GpuType::L4]
            ),
            vec![(GpuType::A100, false), (GpuType::L4, false)]
        );
        // Single-shape L4, H100, and G4 never emit high_mem=true
        assert_eq!(
            build_gpu_provision_plan(
                GpuType::L4,
                true,
                12,
                Some(&[GpuType::L4, GpuType::T4]),
                &[],
                &[]
            ),
            vec![(GpuType::L4, false), (GpuType::T4, false)]
        );
        assert_eq!(
            build_gpu_provision_plan(
                GpuType::H100,
                true,
                34,
                Some(&[GpuType::H100, GpuType::G4, GpuType::A100]),
                &[],
                &[]
            ),
            vec![
                (GpuType::H100, false),
                (GpuType::G4, false),
                (GpuType::A100, false),
            ]
        );
        assert!(!build_colab_new_args("s", "H100", true).contains(&"--high-mem".to_string()));
        assert!(!build_colab_new_args("s", "G4", true).contains(&"--high-mem".to_string()));
        assert!(build_colab_new_args("s", "A100", true).contains(&"--high-mem".to_string()));

        assert!(is_retriable_assign_error("HTTP 503 Service Unavailable"));
        assert!(is_retriable_assign_error("HTTP 412 Precondition Failed"));
        assert!(is_retriable_assign_error(
            "[colab] Allocation refused (precondition failed). This can mean too many active sessions"
        ));
        assert!(is_retriable_assign_error("HTTP 502 Bad Gateway"));
        assert!(is_retriable_assign_error("`colab new` timed out after 90s"));
        assert!(!is_retriable_assign_error("HTTP 401 invalid_grant"));

        // HTTP 400 "Backend rejected accelerator" with high_mem=true -> RejectedShape, NOT QuotaExceeded
        assert_eq!(
            classify_assign_error(
                "[colab] Backend rejected accelerator 'H100'. You may not have quota or entitlement",
                true,
                Some(4892.5)
            ),
            AssignErrorKind::RejectedShape
        );
        assert_eq!(
            classify_assign_error(
                "[colab] Backend rejected accelerator 'H100'. You may not have quota or entitlement",
                false,
                Some(4892.5)
            ),
            AssignErrorKind::RejectedAccelerator
        );
        let msg = format_colab_provision_error_detailed(
            "H100",
            false,
            "[colab] Backend rejected accelerator 'H100'. You may not have quota or entitlement",
            Some(4892.5),
        );
        assert!(msg.contains("400") && msg.contains("4892.5 CU"));
        assert!(!msg.contains("Check CU balance"));
        assert!(format_colab_provision_error("A100", false, "HTTP 412").contains("412"));

        let noisy = "[0;32m---> 97[0;31m return _mount( | [0m[1;32m 272[0m [0;31mValueError[0m: mount failed";
        let cleaned = format_drive_mount_error(noisy);
        assert!(!cleaned.contains("[0;32m"));
        assert!(!cleaned.contains("[0;31m"));
        assert!(cleaned.contains("rclone"));
    }
}
