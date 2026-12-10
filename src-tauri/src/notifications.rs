use crate::config::ServiceId;
use crate::state::AppState;
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationUrgency {
    Normal,
    Critical,
}

#[derive(Debug, Clone)]
pub enum NotificationEvent {
    ServiceReady {
        service: ServiceId,
        model_id: String,
    },
    ServiceFailed {
        service: ServiceId,
        reason: String,
    },
    DriveAuthRequired {
        service: Option<ServiceId>,
    },
    ServiceAutoStopped {
        service: ServiceId,
        idle_minutes: u64,
    },
    CuGuardrailTriggered {
        reason: String,
    },
    /// "Stop all VMs" (tray or otherwise) failed; some VMs may still be running and billing.
    KillAllFailed {
        reason: String,
    },
    TestNotification,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotificationPayload {
    pub title: String,
    pub body: String,
    pub urgency: NotificationUrgency,
}

fn service_label(service: ServiceId, is_tr: bool) -> &'static str {
    match (service, is_tr) {
        (ServiceId::QwenVl, true) => "Sohbet & Görüş",
        (ServiceId::QwenVl, false) => "Chat & Vision",
        (ServiceId::Flux, true) => "Görsel Stüdyosu",
        (ServiceId::Flux, false) => "Image Studio",
        (ServiceId::TtsTr, true) => "Türkçe TTS",
        (ServiceId::TtsTr, false) => "Turkish TTS",
    }
}

/// Strips ANSI escape sequences and trims notification body to a compact single-line summary.
pub fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\n' || ch == '\r' || ch == '\t' {
            cleaned.push(' ');
        } else if !ch.is_control() {
            cleaned.push(ch);
        }
    }
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let truncated: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{truncated}…")
}

pub fn format_notification(event: &NotificationEvent, language: &str) -> NotificationPayload {
    let is_tr = language.trim().eq_ignore_ascii_case("tr");
    match event {
        NotificationEvent::ServiceReady { service, model_id } => {
            let svc = service_label(*service, is_tr);
            let title = if is_tr {
                format!("{svc} Hazır")
            } else {
                format!("{svc} Ready")
            };
            let body = if is_tr {
                format!("{model_id} yüklendi, istek almaya hazır.")
            } else {
                format!("{model_id} is loaded and ready.")
            };
            NotificationPayload {
                title,
                body: sanitize_notification_text(&body, 180),
                urgency: NotificationUrgency::Normal,
            }
        }
        NotificationEvent::ServiceFailed { service, reason } => {
            let svc = service_label(*service, is_tr);
            let title = if is_tr {
                format!("{svc} Başlatılamadı")
            } else {
                format!("{svc} Failed")
            };
            NotificationPayload {
                title,
                body: sanitize_notification_text(reason, 180),
                urgency: NotificationUrgency::Critical,
            }
        }
        NotificationEvent::DriveAuthRequired { service } => {
            let title = if is_tr {
                "Google Drive İzni Gerekli".to_string()
            } else {
                "Google Drive Authorization Required".to_string()
            };
            let body = match (service, is_tr) {
                (Some(s), true) => format!(
                    "{} için tarayıcıda Drive iznini onaylayıp uygulamada Onayla'ya basın.",
                    service_label(*s, true)
                ),
                (Some(s), false) => format!(
                    "Complete Drive consent in your browser for {}, then click Confirm.",
                    service_label(*s, false)
                ),
                (None, true) => {
                    "Tarayıcıda Drive iznini onaylayıp uygulamada Onayla'ya basın.".to_string()
                }
                (None, false) => {
                    "Complete Drive consent in your browser, then click Confirm.".to_string()
                }
            };
            NotificationPayload {
                title,
                body,
                urgency: NotificationUrgency::Normal,
            }
        }
        NotificationEvent::ServiceAutoStopped {
            service,
            idle_minutes,
        } => {
            let svc = service_label(*service, is_tr);
            let title = if is_tr {
                format!("{svc} Otomatik Durduruldu")
            } else {
                format!("{svc} Auto-Stopped")
            };
            let body = if is_tr {
                format!("{idle_minutes} dakika boşta kaldığı için CU tasarrufu adına kapatıldı.")
            } else {
                format!("Stopped after {idle_minutes} min idle to save compute units.")
            };
            NotificationPayload {
                title,
                body,
                urgency: NotificationUrgency::Normal,
            }
        }
        NotificationEvent::CuGuardrailTriggered { reason } => {
            let title = if is_tr {
                "CU Güvenlik Limiti Aşıldı".to_string()
            } else {
                "CU Guardrail Triggered".to_string()
            };
            NotificationPayload {
                title,
                body: sanitize_notification_text(reason, 180),
                urgency: NotificationUrgency::Critical,
            }
        }
        NotificationEvent::KillAllFailed { reason } => NotificationPayload {
            title: if is_tr {
                "Tüm VM'ler Durdurulamadı".to_string()
            } else {
                "Could Not Stop All VMs".to_string()
            },
            body: sanitize_notification_text(reason, 180),
            urgency: NotificationUrgency::Critical,
        },
        NotificationEvent::TestNotification => NotificationPayload {
            title: if is_tr {
                "Colab Dashboard Bildirimleri Aktif".to_string()
            } else {
                "Colab Dashboard Notifications Active".to_string()
            },
            body: if is_tr {
                "Servis hazır olduğunda, hata verdiğinde veya Drive izni gerektiğinde bildirim alacaksınız."
                    .to_string()
            } else {
                "You will be notified when services become ready, fail, or need Drive approval."
                    .to_string()
            },
            urgency: NotificationUrgency::Normal,
        },
    }
}

fn notifications_suppressed_by_env() -> bool {
    if cfg!(test) {
        return true;
    }
    std::env::var("COLAB_DISABLE_NOTIFICATIONS")
        .ok()
        .and_then(|v| parse_truthy(&v))
        .unwrap_or(false)
}

/// Case-insensitive boolean parsing for env flags. `None` means "not a recognised boolean".
pub(crate) fn parse_truthy(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Dispatches a native OS desktop notification asynchronously if enabled in config.
pub async fn send_system_notification(state: &Arc<AppState>, event: NotificationEvent) {
    let (enabled, sound_enabled, language) = {
        let cfg = state.config.read().await;
        (
            cfg.notifications_enabled,
            cfg.notification_sound,
            cfg.language.clone(),
        )
    };
    if !enabled {
        return;
    }
    let payload = format_notification(&event, &language);
    #[cfg(test)]
    state
        .notification_log
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(payload.clone());
    state.emit_notification(&payload).await;

    if notifications_suppressed_by_env() {
        return;
    }

    tokio::spawn(async move {
        if let Err(err) = dispatch_os_notification(&payload, sound_enabled).await {
            // A critical alert that never reached the desktop must still leave a log marker.
            tracing::warn!(
                critical = matches!(payload.urgency, NotificationUrgency::Critical),
                error = %err,
                "notify.dispatch_failed"
            );
        }
    });
}

/// Sends a test notification immediately (even when invoked from Settings "Test" button)
/// and returns an error only if the OS notification backend could not be invoked.
pub async fn send_test_notification(state: &Arc<AppState>) -> Result<NotificationPayload, String> {
    let (sound_enabled, language) = {
        let cfg = state.config.read().await;
        (cfg.notification_sound, cfg.language.clone())
    };
    let payload = format_notification(&NotificationEvent::TestNotification, &language);
    state.emit_notification(&payload).await;
    if !notifications_suppressed_by_env() {
        dispatch_os_notification(&payload, sound_enabled).await?;
    }
    Ok(payload)
}

#[cfg(target_os = "linux")]
async fn play_linux_sound(urgency: NotificationUrgency) {
    // Prefer warm, gentle KDE Ocean tones at soft ~40% volume instead of piercing default beeps.
    let candidates: &[&str] = match urgency {
        NotificationUrgency::Normal => &[
            "/usr/share/sounds/ocean/stereo/completion-success.oga",
            "/usr/share/sounds/ocean/stereo/button-pressed.oga",
            "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
            "/usr/share/sounds/freedesktop/stereo/dialog-information.oga",
        ],
        NotificationUrgency::Critical => &[
            "/usr/share/sounds/ocean/stereo/completion-fail.oga",
            "/usr/share/sounds/ocean/stereo/bell-window-system.oga",
            "/usr/share/sounds/freedesktop/stereo/dialog-warning.oga",
        ],
    };

    let chosen = candidates
        .iter()
        .copied()
        .find(|p| std::path::Path::new(p).is_file());

    if let Some(sound_file) = chosen {
        // pw-play supports float volume (0.40); paplay uses 0..65536 (~26000 = 40%).
        if let Ok(status) = tokio::process::Command::new("pw-play")
            .args(["--volume=0.40", sound_file])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
        {
            if status.success() {
                return;
            }
        }
        if let Ok(status) = tokio::process::Command::new("paplay")
            .args(["--volume=26000", sound_file])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
        {
            if status.success() {
                return;
            }
        }
    }

    let event_id = match urgency {
        NotificationUrgency::Normal => "message-new-instant",
        NotificationUrgency::Critical => "dialog-warning",
    };
    let _ = tokio::process::Command::new("canberra-gtk-play")
        .args(["-i", event_id, "-V", "-12"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
}

async fn dispatch_os_notification(
    payload: &NotificationPayload,
    sound_enabled: bool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let urgency = match payload.urgency {
            NotificationUrgency::Normal => "normal",
            NotificationUrgency::Critical => "critical",
        };
        let status = tokio::process::Command::new("notify-send")
            .args([
                "--app-name",
                "Colab Dashboard",
                "--icon",
                "colab-dashboard",
                "--hint",
                "string:desktop-entry:colab-dashboard",
                "--urgency",
                urgency,
                "--expire-time",
                "6000",
                &payload.title,
                &payload.body,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|e| format!("notify-send unavailable: {e}"))?;
        if sound_enabled {
            play_linux_sound(payload.urgency).await;
        }
        if status.success() {
            Ok(())
        } else {
            Err(format!("notify-send exited with status {status}"))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let sound_clause = if sound_enabled {
            match payload.urgency {
                NotificationUrgency::Normal => " sound name \"Glass\"",
                NotificationUrgency::Critical => " sound name \"Basso\"",
            }
        } else {
            ""
        };
        let script = format!(
            "display notification \"{}\" with title \"{}\"{}",
            esc(&payload.body),
            esc(&payload.title),
            sound_clause
        );
        let status = tokio::process::Command::new("osascript")
            .args(["-e", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|e| format!("osascript unavailable: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("osascript exited with status {status}"))
        }
    }

    #[cfg(target_os = "windows")]
    {
        let esc = |s: &str| s.replace('\'', "''");
        let sound_stmt = if sound_enabled {
            match payload.urgency {
                NotificationUrgency::Normal => "[System.Media.SystemSounds]::Asterisk.Play(); ",
                NotificationUrgency::Critical => "[System.Media.SystemSounds]::Hand.Play(); ",
            }
        } else {
            ""
        };
        let ps = format!(
            "{sound_stmt}[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
             $template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
             $nodes = $template.GetElementsByTagName('text'); \
             $nodes.Item(0).AppendChild($template.CreateTextNode('{}')) | Out-Null; \
             $nodes.Item(1).AppendChild($template.CreateTextNode('{}')) | Out-Null; \
             $toast = [Windows.UI.Notifications.ToastNotification]::new($template); \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Colab Dashboard').Show($toast);",
            esc(&payload.title),
            esc(&payload.body)
        );
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let status = cmd
            .status()
            .await
            .map_err(|e| format!("powershell notification failed: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("powershell notification exited with status {status}"))
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (payload, sound_enabled);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_ansi_and_truncates_cleanly() {
        let raw = "\x1b[0;31mValueError\x1b[0m:\n\tmount failed   details";
        assert_eq!(
            sanitize_notification_text(raw, 100),
            "ValueError: mount failed details"
        );
        let long = "a".repeat(50);
        let cut = sanitize_notification_text(&long, 10);
        assert_eq!(cut.chars().count(), 10);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn format_notification_supports_tr_and_en_and_urgency() {
        let ready_tr = format_notification(
            &NotificationEvent::ServiceReady {
                service: ServiceId::Flux,
                model_id: "krea-2-turbo-uncensored".to_string(),
            },
            "tr",
        );
        assert_eq!(ready_tr.title, "Görsel Stüdyosu Hazır");
        assert_eq!(ready_tr.urgency, NotificationUrgency::Normal);
        assert!(ready_tr.body.contains("krea-2-turbo-uncensored"));

        let fail_en = format_notification(
            &NotificationEvent::ServiceFailed {
                service: ServiceId::QwenVl,
                reason: "HTTP 503".to_string(),
            },
            "en",
        );
        assert_eq!(fail_en.title, "Chat & Vision Failed");
        assert_eq!(fail_en.urgency, NotificationUrgency::Critical);
    }
}
