use super::cli::{
    is_service_cancelled, list_sessions_for_state, list_sessions_with_auth_and_pgids,
    refresh_usage_best_effort, resolve_colab_invoker, run_colab_capture_with_auth_and_pgids,
    run_colab_streaming, wait_for_service_cancel,
};
use super::drive::mount_and_verify_drive_with_cancel;
use super::progress::{
    build_drive_cache_env_and_flag, evaluate_worker_health, extract_vm_resources_from_health,
    parse_progress_line, WorkerHealthEval, WorkerHealthResponse,
};
use super::tunnel::{
    check_remote_worker_via_exec, kill_tunnel, spawn_http_proxy_tunnel_fallback, spawn_tunnel,
};
use super::worker::{
    append_default_lora_env, launch_remote_worker, pip_packages_for_service, shell_escape_single,
    RemoteWorkerLaunchParams,
};
use super::MAX_TUNNEL_SPAWN_ATTEMPTS;
use crate::config::{locate_workers_dir, GpuType, ServiceId};
use crate::state::{AppState, BootStage, DriveStatus, LogLevel, ServiceStatus, VmResources};
use chrono::Utc;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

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
pub(super) fn build_gpu_provision_plan(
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
pub(super) enum AssignErrorKind {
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

pub(super) fn classify_assign_error(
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
pub(super) fn is_retriable_assign_error(raw: &str) -> bool {
    matches!(
        classify_assign_error(raw, false, None),
        AssignErrorKind::TransientCapacity
    )
}

pub(super) fn format_colab_provision_error_detailed(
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
pub(super) fn format_colab_provision_error(gpu: &str, high_mem: bool, raw: &str) -> String {
    format_colab_provision_error_detailed(gpu, high_mem, raw, None)
}

pub(super) fn build_colab_new_args(session_name: &str, gpu: &str, high_mem: bool) -> Vec<String> {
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

/// Blender may only boot the pinned builds in [`crate::config::BLENDER_ALLOWED_HF_REPOS`]. The
/// check runs on the resolved catalog entry (after custom models are merged in), so a custom
/// entry that overrides a built-in id or arrives through a full config save is still refused.
pub(super) fn check_blender_model_allowed(
    service: ServiceId,
    model: &crate::config::ModelEntry,
) -> Result<(), String> {
    if service != ServiceId::Blender || crate::config::is_allowed_blender_repo(&model.hf_repo) {
        return Ok(());
    }
    Err(format!(
        "{}: `{}` ({}) is not a supported Blender build; allowed: {}.",
        crate::errors::BLENDER_MODEL_NOT_ALLOWED_PREFIX,
        model.id,
        model.hf_repo,
        crate::config::BLENDER_ALLOWED_HF_REPOS.join(", ")
    ))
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
    check_blender_model_allowed(service, &model)?;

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
            rt.clear_telemetry();
        }
    }
    state.notify_service_status_changed(service);
    let run_id = format!("run-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let provision_started = Instant::now();
    state
        .metrics
        .provision_attempts_total
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(
        run_id = %run_id,
        service = service.as_str(),
        gpu = desired_gpu.as_cli_arg(),
        model_id = %model.id,
        "provision.start"
    );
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
        ServiceStartParams {
            state,
            service,
            session_name: &session_name,
            desired_gpu,
            min_vram_gb: model.vram_gb.max(0.0).ceil() as u32,
            high_mem: desired_high_mem,
            retry_gpus: &svc_cfg.retry_gpus,
            local_port,
            remote_port,
            model_id: &model.id,
            hf_repo: &model.hf_repo,
            default_lora: model.default_lora.as_deref(),
            hf_token: cfg.hf_token.as_deref(),
            use_drive_cache: cfg.use_drive_cache,
            drive_cache_path: &cfg.drive_cache_path,
            allow_model_fallback,
            catalog: &catalog,
        },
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
                        rt.clear_telemetry();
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
                        "[{run_id}] Service {service} is RUNNING on http://127.0.0.1:{local_port} (model: {final_model_id}, {}ms)",
                        provision_started.elapsed().as_millis()
                    ),
                )
                .await;
            tracing::info!(
                run_id = %run_id,
                service = service.as_str(),
                model_id = %final_model_id,
                local_port,
                elapsed_ms = provision_started.elapsed().as_millis() as u64,
                "provision.ready"
            );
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
                    rt.clear_telemetry();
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
                    .metrics
                    .provision_failures_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
                        format!(
                            "[{run_id}] Failed to start {service} after {}ms: {err}",
                            provision_started.elapsed().as_millis()
                        ),
                    )
                    .await;
                if state.should_emit_critical_alert(
                    &format!("provision_fail:{service}"),
                    Duration::from_secs(60),
                ) {
                    crate::notifications::send_system_notification(
                        state,
                        crate::notifications::NotificationEvent::ServiceFailed {
                            service,
                            reason: err.clone(),
                        },
                    )
                    .await;
                }
            }
            if vm_allocated {
                refresh_usage_best_effort(state, &format!("start_service_error:{service}")).await;
            }
            Err(err)
        }
    }
}

struct ServiceStartParams<'a> {
    state: &'a Arc<AppState>,
    service: ServiceId,
    session_name: &'a str,
    desired_gpu: GpuType,
    min_vram_gb: u32,
    high_mem: bool,
    retry_gpus: &'a [GpuType],
    local_port: u16,
    remote_port: u16,
    model_id: &'a str,
    hf_repo: &'a str,
    default_lora: Option<&'a str>,
    hf_token: Option<&'a str>,
    use_drive_cache: bool,
    drive_cache_path: &'a str,
    allow_model_fallback: bool,
    catalog: &'a [crate::config::ModelEntry],
}

async fn start_service_inner(
    params: ServiceStartParams<'_>,
    vm_allocated: &mut bool,
) -> Result<(Option<VmResources>, Option<String>, Option<String>), String> {
    let ServiceStartParams {
        state,
        service,
        session_name,
        desired_gpu,
        min_vram_gb,
        high_mem,
        retry_gpus,
        local_port,
        remote_port,
        model_id,
        hf_repo,
        default_lora,
        hf_token,
        use_drive_cache,
        drive_cache_path,
        allow_model_fallback,
        catalog,
    } = params;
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
                let stop_res = run_colab_capture_with_auth_and_pgids(
                    &["stop", "-s", session_name],
                    25,
                    auth.as_ref(),
                    Some(Arc::clone(&state.child_pgids)),
                )
                .await;
                let stop_failure = match stop_res {
                    Ok((true, _, _)) => None,
                    Ok((false, stdout, stderr)) => {
                        let detail = if stderr.trim().is_empty() {
                            stdout.trim().to_string()
                        } else {
                            stderr.trim().to_string()
                        };
                        let lower = detail.to_ascii_lowercase();
                        (!lower.contains("not found") && !lower.contains("404")).then_some(detail)
                    }
                    Err(e) => Some(e),
                };
                // `colab new -s <same name>` would overwrite the CLI's local record of the VM
                // that is still assigned, orphaning it (untracked, still billing). Abort instead.
                if let Some(detail) = stop_failure {
                    return Err(format!(
                        "{} `{session_name}` (hardware {}) before reprovisioning {gpu}: {detail}. \
                         Refusing to create a duplicate VM; stop it and retry.",
                        crate::errors::DUPLICATE_STOP_FAILED_PREFIX,
                        existing.hardware.as_deref().unwrap_or("unknown")
                    ));
                }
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

    launch_remote_worker(RemoteWorkerLaunchParams {
        state,
        service,
        session_name,
        remote_script: &remote_script,
        remote_port,
        hf_repo: &active_hf_repo,
        pip_pkgs: &pip_pkgs,
        env_parts: &env_parts,
        cache_flag: &cache_flag,
        auth: auth.as_ref(),
    })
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
