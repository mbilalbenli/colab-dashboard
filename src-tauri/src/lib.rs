pub mod accounts;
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
pub mod updater;
pub mod usage_history;
pub mod watchdog;

use crate::config::AppConfig;
use crate::state::AppState;
use std::sync::{Arc, OnceLock};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

static EXIT_CLEANUP_STATE: OnceLock<Arc<AppState>> = OnceLock::new();
const TRAY_ICON_ID: &str = "colab-dashboard-tray";
const APP_ICON_PNG_512: &[u8] = include_bytes!("../icons/icon.png");
const APP_ICON_PNG_128: &[u8] = include_bytes!("../icons/128x128.png");
const APP_ICON_PNG_32: &[u8] = include_bytes!("../icons/32x32.png");

/// Installs user-local hicolor icons and `.desktop` entries on Linux so Wayland/KDE/GNOME
/// taskbars, titlebars, Alt+Tab, and `notify-send` notifications display the real app icon
/// even when launched from a local binary or AppImage.
#[cfg(target_os = "linux")]
fn ensure_linux_desktop_integration() {
    let Some(data_dir) = dirs::data_dir() else {
        return;
    };
    let icon_targets: &[(&str, &[u8])] = &[
        ("512x512", APP_ICON_PNG_512),
        ("128x128", APP_ICON_PNG_128),
        ("32x32", APP_ICON_PNG_32),
    ];
    for (size, bytes) in icon_targets {
        let dir = data_dir.join("icons").join("hicolor").join(size).join("apps");
        if std::fs::create_dir_all(&dir).is_ok() {
            let path = dir.join("colab-dashboard.png");
            let needs_write = std::fs::read(&path)
                .map(|existing| existing != *bytes)
                .unwrap_or(true);
            if needs_write {
                let _ = std::fs::write(&path, bytes);
            }
        }
    }

    let exec_cmd = std::env::var("APPIMAGE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "colab-dashboard".to_string());

    let apps_dir = data_dir.join("applications");
    if std::fs::create_dir_all(&apps_dir).is_ok() {
        let primary_desktop = format!(
            "[Desktop Entry]\nType=Application\nName=Colab Dashboard\nComment=GPU AI orchestrator for Google Colab\nExec=\"{exec_cmd}\"\nIcon=colab-dashboard\nTerminal=false\nCategories=Development;Utility;\nStartupWMClass=colab-dashboard\n"
        );
        let primary_path = apps_dir.join("colab-dashboard.desktop");
        if std::fs::read_to_string(&primary_path).ok().as_deref() != Some(&primary_desktop) {
            let _ = std::fs::write(&primary_path, primary_desktop);
        }

        // Hidden Wayland app_id alias for Tauri bundle identifier matching
        let alias_desktop = format!(
            "[Desktop Entry]\nType=Application\nName=Colab Dashboard\nExec=\"{exec_cmd}\"\nIcon=colab-dashboard\nTerminal=false\nNoDisplay=true\nStartupWMClass=io.github.colab-dashboard\n"
        );
        let alias_path = apps_dir.join("io.github.colab-dashboard.desktop");
        if std::fs::read_to_string(&alias_path).ok().as_deref() != Some(&alias_desktop) {
            let _ = std::fs::write(&alias_path, alias_desktop);
        }
    }
}

#[cfg(unix)]
fn single_instance_socket_path() -> std::path::PathBuf {
    let base = dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir);
    base.join("colab-dashboard.instance.sock")
}

/// Ensures only one desktop instance runs at a time (preventing duplicate system tray icons).
/// If another instance is already running, asks it to show/focus its window and returns `None`.
#[cfg(unix)]
fn acquire_single_instance() -> Option<std::os::unix::net::UnixListener> {
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};

    let sock_path = single_instance_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        let _ = stream.write_all(b"SHOW\n");
        let _ = stream.flush();
        return None;
    }
    let _ = std::fs::remove_file(&sock_path);
    if let Some(parent) = sock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match UnixListener::bind(&sock_path) {
        Ok(listener) => {
            let _ = listener.set_nonblocking(true);
            Some(listener)
        }
        Err(_) => None,
    }
}

extern "C" fn atexit_kill_child_groups() {
    if let Some(state) = EXIT_CLEANUP_STATE.get() {
        state.kill_all_child_groups_sync();
    }
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(single_instance_socket_path());
    }
}

pub fn run() {
    #[cfg(unix)]
    let single_instance_listener = match acquire_single_instance() {
        Some(listener) => Some(listener),
        None => {
            // Another instance is already running and has been signaled to focus its window.
            return;
        }
    };

    #[cfg(target_os = "linux")]
    ensure_linux_desktop_integration();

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
        .setup(move |app| {
            // Attach AppHandle to AppState for live Tauri event emission, then spawn background tasks
            let handle = app.handle().clone();

            #[cfg(unix)]
            if let Some(std_listener) = single_instance_listener {
                let focus_handle = handle.clone();
                tauri::async_runtime::spawn(async move {
                    if let Ok(listener) = tokio::net::UnixListener::from_std(std_listener) {
                        while let Ok((mut stream, _)) = listener.accept().await {
                            use tokio::io::AsyncReadExt;
                            let mut buf = [0u8; 32];
                            let _ = stream.read(&mut buf).await;
                            if let Some(win) = focus_handle.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.unminimize();
                                let _ = win.set_focus();
                            }
                        }
                    }
                });
            }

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

                // Background GitHub Releases update check on startup (when enabled in config)
                let startup_update_state = Arc::clone(&init_state);
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    let auto_check = startup_update_state.config.read().await.auto_check_updates;
                    if auto_check {
                        if let Err(e) = updater::check_for_updates(&startup_update_state).await {
                            startup_update_state
                                .push_log(
                                    None,
                                    state::LogLevel::Debug,
                                    format!("Startup update check skipped: {e}"),
                                )
                                .await;
                        }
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
            let mut tray_builder = TrayIconBuilder::with_id(TRAY_ICON_ID)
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

            let embedded_icon = tauri::image::Image::from_bytes(APP_ICON_PNG_512)
                .ok()
                .or_else(|| app.default_window_icon().cloned());

            if let Some(ref icon) = embedded_icon {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_icon(icon.clone());
                }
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
            commands::check_for_updates,
            commands::get_cached_update_status,
            commands::install_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Colab Dashboard Tauri application")
        .run(move |app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                let _ = app_handle.remove_tray_by_id(TRAY_ICON_ID);
                state_for_exit.kill_all_child_groups_sync();
                #[cfg(unix)]
                {
                    let _ = std::fs::remove_file(single_instance_socket_path());
                }
            }
        });
}
