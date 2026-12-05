pub mod accounts;
pub mod agents;
pub mod anthropic;
pub mod api;
pub mod chats;
pub mod colab;
pub mod commands;
pub mod config;
pub mod diagnostics;
pub mod images;
pub mod machines;
pub mod mcp;
pub mod notifications;
pub mod state;
pub mod usage_history;
pub mod watchdog;

use crate::config::AppConfig;
use crate::state::AppState;
use std::sync::{Arc, OnceLock};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

static EXIT_CLEANUP_STATE: OnceLock<Arc<AppState>> = OnceLock::new();

extern "C" fn atexit_kill_child_groups() {
    if let Some(state) = EXIT_CLEANUP_STATE.get() {
        state.kill_all_child_groups_sync();
    }
}

pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "colab_dashboard_lib=info".into()),
        )
        .try_init();

    let cfg = AppConfig::load();
    let accounts_store = accounts::AccountsStore::load_from_default_dir();
    let app_state = AppState::new_with_accounts(cfg, accounts_store);
    let _ = EXIT_CLEANUP_STATE.set(Arc::clone(&app_state));
    #[cfg(unix)]
    unsafe {
        extern "C" {
            fn atexit(cb: extern "C" fn()) -> std::os::raw::c_int;
            fn signal(
                sig: std::os::raw::c_int,
                handler: extern "C" fn(std::os::raw::c_int),
            ) -> usize;
        }
        const SIGINT: std::os::raw::c_int = 2;
        const SIGTERM: std::os::raw::c_int = 15;
        atexit(atexit_kill_child_groups);
        signal(SIGTERM, state::signal_safe_term_child_groups);
        signal(SIGINT, state::signal_safe_term_child_groups);
    }

    let state_for_setup = Arc::clone(&app_state);
    let state_for_window = Arc::clone(&app_state);
    let state_for_exit = Arc::clone(&app_state);

    tauri::Builder::default()
        .manage(app_state)
        .manage(Arc::new(agents::AgentHub::load()))
        .setup(move |app| {
            // Attach AppHandle to AppState for live Tauri event emission, then spawn background tasks
            let handle = app.handle().clone();
            let init_state = Arc::clone(&state_for_setup);
            tauri::async_runtime::spawn(async move {
                #[cfg(unix)]
                {
                    let sig_state = Arc::clone(&init_state);
                    let sig_handle = handle.clone();
                    tokio::spawn(async move {
                        use tokio::signal::unix::{signal, SignalKind};
                        let mut sigterm = signal(SignalKind::terminate()).ok();
                        let mut sigint = signal(SignalKind::interrupt()).ok();
                        tokio::select! {
                            _ = async {
                                if let Some(ref mut s) = sigterm {
                                    let _ = s.recv().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => {}
                            _ = async {
                                if let Some(ref mut s) = sigint {
                                    let _ = s.recv().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => {}
                        }
                        let cleanup_state = Arc::clone(&sig_state);
                        let _ = tokio::task::spawn_blocking(move || {
                            cleanup_state.kill_all_child_groups_sync();
                        })
                        .await;
                        sig_handle.exit(0);
                        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                        std::process::exit(0);
                    });
                }

                init_state.set_app_handle(handle).await;
                api::spawn_api_server(Arc::clone(&init_state));
                watchdog::spawn_watchdog(Arc::clone(&init_state));

                // Auto-load CU balance on startup (and auto-import active CLI account if accounts list is empty)
                let startup_usage_state = Arc::clone(&init_state);
                tokio::spawn(async move {
                    let mut has_accounts = !startup_usage_state.list_account_summaries().await.is_empty();
                    if !has_accounts {
                        if let Ok(imported) = accounts::import_cli_account(&startup_usage_state).await {
                            startup_usage_state
                                .push_log(
                                    None,
                                    state::LogLevel::Info,
                                    format!("Auto-imported active CLI account: {}", imported.email),
                                )
                                .await;
                            has_accounts = true;
                        }
                    }
                    if has_accounts {
                        if let Err(e) = accounts::refresh_all_accounts_usage(&startup_usage_state).await {
                            startup_usage_state
                                .push_log(
                                    None,
                                    state::LogLevel::Debug,
                                    format!("Startup multi-account CU balance check skipped: {e}"),
                                )
                                .await;
                        }
                    } else if let Err(e) = colab::get_usage(&startup_usage_state).await {
                        startup_usage_state
                            .push_log(
                                None,
                                state::LogLevel::Debug,
                                format!("Startup CU balance check skipped: {e}"),
                            )
                            .await;
                    }
                });
            });

            // Build System Tray menu: Show Window, Kill All VMs, Quit
            let show_item = MenuItemBuilder::with_id("show", "Show Window").build(app)?;
            let kill_item = MenuItemBuilder::with_id("kill_all", "Kill All VMs").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

            let tray_menu = MenuBuilder::new(app)
                .item(&show_item)
                .item(&kill_item)
                .separator()
                .item(&quit_item)
                .build()?;

            let tray_state = Arc::clone(&state_for_setup);
            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .tooltip("Colab Dashboard")
                .on_menu_event(move |app_handle, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                    "kill_all" => {
                        let st = Arc::clone(&tray_state);
                        tauri::async_runtime::spawn(async move {
                            let _ = colab::kill_all_vms(&st).await;
                        });
                    }
                    "quit" => {
                        app_handle.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app_handle = tray.app_handle();
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }

            let _tray = tray_builder.build(app)?;
            Ok(())
        })
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let close_to_tray = state_for_window
                    .config
                    .try_read()
                    .map(|c| c.close_to_tray)
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_dashboard_state,
            commands::get_config,
            commands::save_config,
            commands::check_colab_setup,
            commands::refresh_usage,
            commands::start_service,
            commands::stop_service,
            commands::stop_services,
            commands::kill_all_vms,
            commands::connect_drive,
            commands::confirm_drive_auth,
            commands::get_logs,
            commands::clear_logs,
            commands::add_custom_model,
            commands::remove_custom_model,
            commands::complete_tutorial,
            commands::dismiss_onboarding,
            commands::test_notification,
            commands::setup_persistent_drive,
            commands::clear_persistent_drive,
            commands::get_catalog,
            commands::export_diagnostics,
            commands::save_diagnostics_file,
            commands::sync_tutorial_sha,
            commands::complete_tour_section,
            commands::reset_tutorials,
            commands::list_chats,
            commands::create_chat,
            commands::save_chat,
            commands::rename_chat,
            commands::delete_chat,
            commands::list_image_history,
            commands::save_image_history,
            commands::delete_image_history,
            commands::clear_image_history,
            commands::get_mcp_activity,
            commands::clear_mcp_activity,
            commands::approve_mcp_call,
            commands::reject_mcp_call,
            commands::get_mcp_connection_info,
            commands::list_accounts,
            commands::start_add_account,
            commands::complete_add_account,
            commands::import_cli_account,
            commands::remove_account,
            commands::switch_account,
            commands::refresh_all_accounts_usage,
            commands::list_machines,
            commands::stop_machine,
            commands::probe_machine_load,
            commands::get_usage_history,
            agents::agent_list_providers,
            agents::agent_save_provider,
            agents::agent_remove_provider,
            agents::agent_list_runs,
            agents::agent_get_run,
            agents::agent_start_run,
            agents::agent_send,
            agents::agent_stop_run,
            agents::agent_delete_run,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Colab Dashboard Tauri application")
        .run(move |_app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                state_for_exit.kill_all_child_groups_sync();
            }
        });
}
