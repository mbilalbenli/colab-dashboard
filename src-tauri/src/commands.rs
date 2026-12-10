use crate::accounts;
use crate::api;
use crate::chats::ChatThread;
use crate::colab;
use crate::config::{AppConfig, GpuType, ModelEntry, ServiceId};
use crate::diagnostics::{self, DiagnosticExport, DiagnosticFormat, SavedDiagnosticFile};
use crate::errors::CommandError;
use crate::state::{
    AppState, ColabAccountSummary, ColabSetupStatus, DashboardState, DriveConnectionState,
    DriveStatus, LogEntry, LogLevel, McpCallRecord, McpConnectionInfo, OAuthPendingInfo,
    ServiceRuntimeState, UsageSnapshot,
};
use std::sync::Arc;
use tauri::State;

#[tauri::command]
pub async fn get_dashboard_state(
    state: State<'_, Arc<AppState>>,
) -> Result<DashboardState, CommandError> {
    Ok(state.ui_dashboard_snapshot().await)
}

#[tauri::command]
pub async fn get_config(state: State<'_, Arc<AppState>>) -> Result<AppConfig, CommandError> {
    Ok(state.config.read().await.clone())
}

pub(crate) async fn apply_drive_config_transition(
    state: &Arc<AppState>,
    prev_use_drive: bool,
    prev_cache_path: &str,
    new_cfg: &AppConfig,
) {
    if !new_cfg.use_drive_cache {
        state.cancel_pending_drive_auth().await;
        state
            .set_drive_state(
                DriveStatus::Disabled,
                None,
                None,
                Some(new_cfg.drive_cache_path.clone()),
            )
            .await;
    } else if !prev_use_drive || new_cfg.drive_cache_path != prev_cache_path {
        let drive = state.get_drive_state().await;
        if !prev_use_drive
            || matches!(
                drive.drive_status,
                DriveStatus::Disabled | DriveStatus::Error | DriveStatus::Configured
            )
        {
            state
                .set_drive_state(
                    DriveStatus::Configured,
                    None,
                    None,
                    Some(new_cfg.drive_cache_path.clone()),
                )
                .await;
        } else {
            state
                .set_drive_state(
                    drive.drive_status,
                    drive.drive_auth_url,
                    drive.drive_error,
                    Some(new_cfg.drive_cache_path.clone()),
                )
                .await;
        }
    }
}

#[tauri::command]
pub async fn save_config(
    state: State<'_, Arc<AppState>>,
    mut config: AppConfig,
) -> Result<AppConfig, CommandError> {
    config.normalize();

    let (prev_api_port, prev_mcp_port, prev_use_drive_cache, prev_drive_cache_path) = {
        let cfg = state.config.read().await;
        (
            cfg.api_port,
            cfg.mcp_port,
            cfg.use_drive_cache,
            cfg.drive_cache_path.clone(),
        )
    };

    if config.api_port != prev_api_port || config.mcp_port != prev_mcp_port {
        api::reconcile_servers(Arc::clone(state.inner()), config.api_port, config.mcp_port).await?;
    }

    state
        .mutate_config(None, |cfg| {
            *cfg = config.clone();
            Ok(())
        })
        .await?;

    apply_drive_config_transition(
        state.inner(),
        prev_use_drive_cache,
        &prev_drive_cache_path,
        &config,
    )
    .await;

    // Sync configured local ports into runtime state for sleeping services
    {
        let mut services = state.services.write().await;
        for svc in ServiceId::all() {
            if let (Some(svc_cfg), Some(rt)) = (config.services.get(&svc), services.get_mut(&svc)) {
                rt.local_port = svc_cfg.local_port;
            }
        }
    }

    state
        .push_log(None, LogLevel::Info, "Configuration saved.")
        .await;
    Ok(config)
}

#[tauri::command]
pub async fn check_colab_setup(
    state: State<'_, Arc<AppState>>,
) -> Result<ColabSetupStatus, CommandError> {
    Ok(colab::check_setup_for_state(state.inner()).await)
}

#[tauri::command]
pub async fn refresh_usage(state: State<'_, Arc<AppState>>) -> Result<UsageSnapshot, CommandError> {
    colab::get_usage(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn start_service(
    state: State<'_, Arc<AppState>>,
    service: ServiceId,
) -> Result<DashboardState, CommandError> {
    colab::start_service(state.inner(), service).await?;
    Ok(state.ui_dashboard_snapshot().await)
}

#[tauri::command]
pub async fn start_service_with_options(
    state: State<'_, Arc<AppState>>,
    service: ServiceId,
    model_id: Option<String>,
    gpu: Option<GpuType>,
    high_mem: Option<bool>,
) -> Result<ServiceRuntimeState, CommandError> {
    colab::start_service_with_options(state.inner(), service, model_id, gpu, high_mem).await?;
    state
        .services
        .read()
        .await
        .get(&service)
        .cloned()
        .map(ServiceRuntimeState::with_error_code)
        .ok_or_else(|| format!("Missing runtime state for {service}"))
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn stop_service(
    state: State<'_, Arc<AppState>>,
    service: ServiceId,
) -> Result<DashboardState, CommandError> {
    colab::stop_service(state.inner(), service).await?;
    Ok(state.ui_dashboard_snapshot().await)
}

#[tauri::command]
pub async fn stop_services(
    state: State<'_, Arc<AppState>>,
    services: Vec<ServiceId>,
) -> Result<DashboardState, CommandError> {
    colab::stop_services(state.inner(), services).await?;
    Ok(state.ui_dashboard_snapshot().await)
}

#[tauri::command]
pub async fn kill_all_vms(state: State<'_, Arc<AppState>>) -> Result<DashboardState, CommandError> {
    colab::kill_all_vms(state.inner()).await?;
    Ok(state.ui_dashboard_snapshot().await)
}

#[tauri::command]
pub async fn list_machines(
    state: State<'_, Arc<AppState>>,
    refresh: Option<bool>,
) -> Result<crate::machines::MachinesSnapshot, CommandError> {
    Ok(crate::machines::list_machines(state.inner(), refresh.unwrap_or(true)).await)
}

#[tauri::command]
pub async fn stop_machine(
    state: State<'_, Arc<AppState>>,
    machine_id: String,
) -> Result<crate::machines::MachinesSnapshot, CommandError> {
    crate::machines::stop_machine(state.inner(), &machine_id)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn probe_machine_load(
    state: State<'_, Arc<AppState>>,
) -> Result<crate::machines::MachinesSnapshot, CommandError> {
    crate::machines::probe_machine_load(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn get_usage_history(
    state: State<'_, Arc<AppState>>,
    range: crate::usage_history::UsageHistoryRange,
) -> Result<crate::usage_history::UsageHistoryReport, CommandError> {
    let account_id = state.active_account_id().await;
    Ok(state
        .usage_history
        .report(account_id.as_deref(), range, chrono::Utc::now())
        .await)
}

#[tauri::command]
pub async fn connect_drive(
    state: State<'_, Arc<AppState>>,
) -> Result<DriveConnectionState, CommandError> {
    colab::connect_drive(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn confirm_drive_auth(
    state: State<'_, Arc<AppState>>,
) -> Result<DriveConnectionState, CommandError> {
    colab::confirm_drive_auth(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn get_logs(
    state: State<'_, Arc<AppState>>,
    service: Option<ServiceId>,
    limit: Option<usize>,
) -> Result<Vec<LogEntry>, CommandError> {
    Ok(state.get_logs(service, limit).await)
}

#[tauri::command]
pub async fn clear_logs(
    state: State<'_, Arc<AppState>>,
    service: Option<ServiceId>,
) -> Result<(), CommandError> {
    state.clear_logs(service).await;
    Ok(())
}

#[tauri::command]
pub async fn add_custom_model(
    state: State<'_, Arc<AppState>>,
    mut model: ModelEntry,
) -> Result<Vec<ModelEntry>, CommandError> {
    if model.id.trim().is_empty() || model.hf_repo.trim().is_empty() {
        return Err("Model `id` and `hf_repo` are required.".into());
    }
    model.id = model.id.trim().to_string();
    model.hf_repo = model.hf_repo.trim().to_string();
    model.is_custom = true;

    state
        .mutate_config(None, |cfg| {
            cfg.upsert_custom_model(model.clone());
            Ok(())
        })
        .await?;

    state
        .push_log(
            Some(model.service),
            LogLevel::Info,
            format!("Added custom model `{}` ({})", model.id, model.hf_repo),
        )
        .await;

    Ok(state.get_catalog().await)
}

#[tauri::command]
pub async fn remove_custom_model(
    state: State<'_, Arc<AppState>>,
    model_id: String,
) -> Result<Vec<ModelEntry>, CommandError> {
    state
        .mutate_config(None, |cfg| {
            let before = cfg.custom_models.len();
            cfg.custom_models.retain(|m| m.id != model_id);
            if cfg.custom_models.len() == before {
                return Err(format!("Custom model `{model_id}` not found."));
            }
            Ok(())
        })
        .await?;

    state
        .push_log(
            None,
            LogLevel::Info,
            format!("Removed custom model `{model_id}`"),
        )
        .await;

    Ok(state.get_catalog().await)
}

#[tauri::command]
pub async fn complete_tutorial(state: State<'_, Arc<AppState>>) -> Result<AppConfig, CommandError> {
    let ((), updated_cfg) = state
        .mutate_config(None, |cfg| {
            cfg.tutorial_completed = true;
            Ok(())
        })
        .await?;
    Ok(updated_cfg)
}

pub(crate) async fn set_onboarding_dismissed_to_path(
    state: &Arc<AppState>,
    dismissed: bool,
    save_path: Option<&std::path::Path>,
) -> Result<AppConfig, String> {
    let ((), updated_cfg) = state
        .mutate_config(save_path, |cfg| {
            cfg.onboarding_dismissed = dismissed;
            Ok(())
        })
        .await?;
    Ok(updated_cfg)
}

#[tauri::command]
pub async fn dismiss_onboarding(
    state: State<'_, Arc<AppState>>,
    dismissed: Option<bool>,
) -> Result<AppConfig, CommandError> {
    set_onboarding_dismissed_to_path(state.inner(), dismissed.unwrap_or(true), None)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn get_catalog(state: State<'_, Arc<AppState>>) -> Result<Vec<ModelEntry>, CommandError> {
    Ok(state.get_catalog().await)
}

#[tauri::command]
pub async fn export_diagnostics(
    state: State<'_, Arc<AppState>>,
    format: DiagnosticFormat,
    service: Option<ServiceId>,
) -> Result<DiagnosticExport, CommandError> {
    Ok(diagnostics::build_diagnostic_export(state.inner(), format, service).await)
}

#[tauri::command]
pub async fn save_diagnostics_file(
    state: State<'_, Arc<AppState>>,
    format: DiagnosticFormat,
    service: Option<ServiceId>,
) -> Result<SavedDiagnosticFile, CommandError> {
    let export = diagnostics::build_diagnostic_export(state.inner(), format, service).await;
    diagnostics::save_diagnostic_export(&export).map_err(CommandError::from)
}

#[tauri::command]
pub async fn sync_tutorial_sha(
    state: State<'_, Arc<AppState>>,
    sha: String,
) -> Result<AppConfig, CommandError> {
    // Only persist when the sha actually changed; otherwise just return the current config.
    {
        let cfg = state.config.read().await;
        if cfg.tutorial_sha.as_deref() == Some(sha.as_str()) {
            return Ok(cfg.clone());
        }
    }
    let (_, updated_cfg) = state
        .mutate_config(None, |cfg| Ok(cfg.sync_tutorial_sha(&sha)))
        .await?;
    Ok(updated_cfg)
}

#[tauri::command]
pub async fn complete_tour_section(
    state: State<'_, Arc<AppState>>,
    section: String,
    sha: String,
) -> Result<AppConfig, CommandError> {
    let ((), updated_cfg) = state
        .mutate_config(None, |cfg| {
            cfg.complete_tour_section(&section, &sha);
            Ok(())
        })
        .await?;
    Ok(updated_cfg)
}

#[tauri::command]
pub async fn reset_tutorials(
    state: State<'_, Arc<AppState>>,
    sha: String,
) -> Result<AppConfig, CommandError> {
    let ((), updated_cfg) = state
        .mutate_config(None, |cfg| {
            cfg.reset_tutorials(&sha);
            Ok(())
        })
        .await?;
    Ok(updated_cfg)
}

#[tauri::command]
pub async fn list_chats(state: State<'_, Arc<AppState>>) -> Result<Vec<ChatThread>, CommandError> {
    let store = state.chats.lock().await;
    Ok(store.list())
}

#[tauri::command]
pub async fn create_chat(
    state: State<'_, Arc<AppState>>,
    title: Option<String>,
    model_id: Option<String>,
    system_prompt: Option<String>,
) -> Result<ChatThread, CommandError> {
    let mut store = state.chats.lock().await;
    store
        .create(title, model_id, system_prompt)
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn save_chat(
    state: State<'_, Arc<AppState>>,
    chat: ChatThread,
) -> Result<ChatThread, CommandError> {
    let mut store = state.chats.lock().await;
    store.save(chat).map_err(CommandError::from)
}

#[tauri::command]
pub async fn rename_chat(
    state: State<'_, Arc<AppState>>,
    chat_id: String,
    title: String,
) -> Result<ChatThread, CommandError> {
    let mut store = state.chats.lock().await;
    store.rename(&chat_id, &title).map_err(CommandError::from)
}

#[tauri::command]
pub async fn delete_chat(
    state: State<'_, Arc<AppState>>,
    chat_id: String,
) -> Result<Vec<ChatThread>, CommandError> {
    let mut store = state.chats.lock().await;
    store.delete(&chat_id).map_err(CommandError::from)
}

#[tauri::command]
pub async fn list_image_history(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<crate::images::ImageHistoryEntry>, CommandError> {
    let store = state.images.lock().await;
    Ok(store.list())
}

#[tauri::command]
pub async fn save_image_history(
    state: State<'_, Arc<AppState>>,
    entry: crate::images::SaveImageRequest,
) -> Result<crate::images::ImageHistoryEntry, CommandError> {
    let mut store = state.images.lock().await;
    store.save(entry).map_err(CommandError::from)
}

#[tauri::command]
pub async fn delete_image_history(
    state: State<'_, Arc<AppState>>,
    image_id: String,
) -> Result<Vec<crate::images::ImageHistoryEntry>, CommandError> {
    let mut store = state.images.lock().await;
    store.delete(&image_id).map_err(CommandError::from)
}

#[tauri::command]
pub async fn clear_image_history(state: State<'_, Arc<AppState>>) -> Result<(), CommandError> {
    let mut store = state.images.lock().await;
    store.clear().map_err(CommandError::from)
}

#[tauri::command]
pub async fn test_notification(
    state: State<'_, Arc<AppState>>,
) -> Result<crate::notifications::NotificationPayload, CommandError> {
    crate::notifications::send_test_notification(&state)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn setup_persistent_drive(
    state: State<'_, Arc<AppState>>,
) -> Result<DriveConnectionState, CommandError> {
    colab::setup_persistent_drive_rclone(&state)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn clear_persistent_drive(
    state: State<'_, Arc<AppState>>,
) -> Result<DriveConnectionState, CommandError> {
    colab::clear_persistent_drive_rclone(&state)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn get_mcp_activity(
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
) -> Result<Vec<McpCallRecord>, CommandError> {
    Ok(state.get_mcp_activity(limit).await)
}

#[tauri::command]
pub async fn clear_mcp_activity(state: State<'_, Arc<AppState>>) -> Result<(), CommandError> {
    state.clear_mcp_activity().await;
    Ok(())
}

#[tauri::command]
pub async fn approve_mcp_call(
    state: State<'_, Arc<AppState>>,
    call_id: String,
) -> Result<McpCallRecord, CommandError> {
    state
        .resolve_mcp_approval(&call_id, true, None)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn reject_mcp_call(
    state: State<'_, Arc<AppState>>,
    call_id: String,
    reason: Option<String>,
) -> Result<McpCallRecord, CommandError> {
    state
        .resolve_mcp_approval(&call_id, false, reason)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn get_mcp_connection_info(
    state: State<'_, Arc<AppState>>,
) -> Result<McpConnectionInfo, CommandError> {
    Ok(state.get_mcp_connection_info().await)
}

#[tauri::command]
pub async fn list_accounts(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ColabAccountSummary>, CommandError> {
    Ok(accounts::list_accounts(state.inner()).await)
}

#[tauri::command]
pub async fn start_add_account(
    state: State<'_, Arc<AppState>>,
) -> Result<OAuthPendingInfo, CommandError> {
    accounts::start_add_account(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn complete_add_account(
    state: State<'_, Arc<AppState>>,
    code_or_redirect: Option<String>,
) -> Result<ColabAccountSummary, CommandError> {
    accounts::complete_add_account(state.inner(), code_or_redirect)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn cancel_add_account(state: State<'_, Arc<AppState>>) -> Result<(), CommandError> {
    accounts::cancel_add_account(state.inner()).await;
    Ok(())
}

#[tauri::command]
pub async fn import_cli_account(
    state: State<'_, Arc<AppState>>,
) -> Result<ColabAccountSummary, CommandError> {
    accounts::import_cli_account(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn remove_account(
    state: State<'_, Arc<AppState>>,
    account_id: String,
) -> Result<(), CommandError> {
    accounts::remove_account(state.inner(), account_id)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn switch_account(
    state: State<'_, Arc<AppState>>,
    account_id: String,
) -> Result<(), CommandError> {
    accounts::switch_account(state.inner(), account_id)
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn switch_account_with_stop(
    state: State<'_, Arc<AppState>>,
    account_id: String,
) -> Result<DashboardState, CommandError> {
    colab::kill_all_vms(state.inner()).await?;
    accounts::switch_account(state.inner(), account_id).await?;
    Ok(state.ui_dashboard_snapshot().await)
}

#[tauri::command]
pub async fn refresh_all_accounts_usage(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ColabAccountSummary>, CommandError> {
    accounts::refresh_all_accounts_usage(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn check_for_updates(
    state: State<'_, Arc<AppState>>,
) -> Result<crate::updater::UpdateCheckResult, CommandError> {
    crate::updater::check_for_updates(state.inner())
        .await
        .map_err(CommandError::from)
}

#[tauri::command]
pub async fn get_cached_update_status(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<crate::updater::UpdateCheckResult>, CommandError> {
    Ok(state.last_update_check.read().await.clone())
}

#[tauri::command]
pub async fn install_update(
    app_handle: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<crate::updater::UpdateInstallResult, CommandError> {
    crate::updater::install_update(state.inner(), Some(app_handle))
        .await
        .map_err(CommandError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn save_config_drive_toggle_updates_and_cancels_pending_auth() {
        let cfg = AppConfig {
            use_drive_cache: true,
            drive_cache_path: "/content/drive/MyDrive/initial".to_string(),
            ..Default::default()
        };
        let state = AppState::new(cfg.clone());

        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        state.register_pending_drive_auth(None, tx).await;
        state
            .set_drive_state(
                DriveStatus::AuthRequired,
                Some("https://accounts.google.com/o/oauth2/auth?x=1".to_string()),
                None,
                None,
            )
            .await;

        // Disabling Drive cache cancels pending auth and resets state to Disabled
        let mut disabled_cfg = cfg.clone();
        disabled_cfg.use_drive_cache = false;
        disabled_cfg.drive_cache_path = "/content/drive/MyDrive/updated".to_string();
        apply_drive_config_transition(&state, true, &cfg.drive_cache_path, &disabled_cfg).await;

        assert!(!rx.await.unwrap());
        let snap = state.get_drive_state().await;
        assert_eq!(snap.drive_status, DriveStatus::Disabled);
        assert_eq!(snap.drive_auth_url, None);
        assert_eq!(snap.drive_error, None);
        assert_eq!(snap.drive_cache_path, "/content/drive/MyDrive/updated");

        // Re-enabling Drive cache with a new cache path sets Configured until mounted and updates path
        let mut enabled_cfg = disabled_cfg.clone();
        enabled_cfg.use_drive_cache = true;
        enabled_cfg.drive_cache_path = "/content/drive/MyDrive/re-enabled".to_string();
        apply_drive_config_transition(&state, false, &disabled_cfg.drive_cache_path, &enabled_cfg)
            .await;
        let snap2 = state.get_drive_state().await;
        assert_eq!(snap2.drive_status, DriveStatus::Configured);
        assert_eq!(snap2.drive_cache_path, "/content/drive/MyDrive/re-enabled");

        // Error state with path change clears Error -> Configured
        state
            .set_drive_state(DriveStatus::Error, None, Some("boom".into()), None)
            .await;
        let mut recovered_cfg = enabled_cfg.clone();
        recovered_cfg.drive_cache_path = "/content/drive/MyDrive/recovered".to_string();
        apply_drive_config_transition(&state, true, &enabled_cfg.drive_cache_path, &recovered_cfg)
            .await;
        let snap_recovered = state.get_drive_state().await;
        assert_eq!(snap_recovered.drive_status, DriveStatus::Configured);
        assert_eq!(snap_recovered.drive_error, None);
        assert_eq!(
            snap_recovered.drive_cache_path,
            "/content/drive/MyDrive/recovered"
        );

        // Updating cache path while Mounted preserves Mounted status and updates path
        state
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        let mut moved_cfg = recovered_cfg.clone();
        moved_cfg.drive_cache_path = "/content/drive/MyDrive/moved".to_string();
        apply_drive_config_transition(&state, true, &recovered_cfg.drive_cache_path, &moved_cfg)
            .await;
        let snap3 = state.get_drive_state().await;
        assert_eq!(snap3.drive_status, DriveStatus::Mounted);
        assert_eq!(snap3.drive_cache_path, "/content/drive/MyDrive/moved");
    }

    #[tokio::test]
    async fn dismiss_onboarding_persists_true_and_false() {
        let tmp = std::env::temp_dir().join(format!(
            "colab-dashboard-cmd-onboarding-{}.json",
            uuid::Uuid::new_v4()
        ));
        let state = AppState::new(AppConfig::default());
        assert!(!state.config.read().await.onboarding_dismissed);

        let saved_true = set_onboarding_dismissed_to_path(&state, true, Some(&tmp))
            .await
            .unwrap();
        assert!(saved_true.onboarding_dismissed);
        assert!(AppConfig::load_from_path(&tmp).onboarding_dismissed);

        let saved_false = set_onboarding_dismissed_to_path(&state, false, Some(&tmp))
            .await
            .unwrap();
        assert!(!saved_false.onboarding_dismissed);
        assert!(!AppConfig::load_from_path(&tmp).onboarding_dismissed);

        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn concurrent_config_mutations_never_lose_updates_on_disk() {
        let dir =
            std::env::temp_dir().join(format!("colab-dashboard-cfg-race-{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        let state = AppState::new(AppConfig::default());
        let mut tasks = Vec::new();
        for i in 0..20 {
            let state = Arc::clone(&state);
            let path = path.clone();
            tasks.push(tokio::spawn(async move {
                state
                    .mutate_config(Some(&path), |cfg| {
                        let m: ModelEntry = serde_json::from_value(serde_json::json!({
                            "id": format!("m{i}"), "service": "qwen_vl", "name": "n", "description_en": "x".repeat(2000),
                            "hf_repo": format!("org/m{i}"), "recommended_gpu": "T4"
                        }))
                        .unwrap();
                        cfg.custom_models.push(m);
                        Ok(())
                    })
                    .await
                    .unwrap();
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        let mem = state.config.read().await.custom_models.len();
        let disk = AppConfig::load_from_path(&path).custom_models.len();
        assert_eq!(mem, 20);
        assert_eq!(disk, 20, "disk lost updates that memory has");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
