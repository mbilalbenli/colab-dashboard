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
    /// The Blender pre-stop hook saved (or failed to save) a local rescue copy of the scene.
    BlenderSceneRescued {
        /// Rescue file name (not the full path) when the copy was saved.
        file_name: Option<String>,
        /// Rescue error code (`budget_exceeded`, `transport_unavailable`, ...) otherwise.
        error: Option<String>,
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
        (ServiceId::Blender, _) => "Blender 3D",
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

/// Pattern-based redaction (home paths, tokens, emails) for text that came from tool output.
fn redact_reason(raw: &str) -> String {
    crate::diagnostics::redact_sensitive(raw, &crate::config::AppConfig::default()).0
}

/// Body for a failure notification. Turkish users get a localized, actionable sentence for the
/// failure categories the backend can identify; everything else is the redacted English detail.
fn failure_body(reason: &str, is_tr: bool) -> String {
    use crate::errors::ErrorCode;
    if is_tr {
        let tr = match ErrorCode::classify(reason) {
            ErrorCode::VmStopFailed => Some(
                "Colab VM durdurulamadı; hâlâ çalışıyor ve CU harcıyor olabilir. Uygulamada Durdur'u tekrar deneyin.",
            ),
            ErrorCode::KillAllPartial => Some(
                "Bazı VM'ler durdurulamadı ve CU harcamaya devam ediyor olabilir. Uygulamada Durdur'u tekrar deneyin.",
            ),
            ErrorCode::DuplicateStopFailed => Some(
                "Servisin mevcut oturumu durdurulamadığı için yinelenen VM oluşturmamak adına başlatma iptal edildi. Önce durdurup tekrar deneyin.",
            ),
            ErrorCode::AuthRequired => Some(
                "Google oturumunun süresi doldu. Ayarlardan hesabınızı yeniden bağlayın.",
            ),
            ErrorCode::Timeout => Some(
                "İşlem zaman aşımına uğradı. Bağlantınızı ve Colab durumunu kontrol edip tekrar deneyin.",
            ),
            ErrorCode::ConnectionRefused => {
                Some("Bağlantı reddedildi. Servisin çalıştığından emin olup tekrar deneyin.")
            }
            ErrorCode::BlenderModelNotAllowed => Some(
                "Bu Blender sürümü desteklenmiyor. Listeden yerleşik Blender sürümlerinden birini seçin.",
            ),
            ErrorCode::BlenderGpuMismatch => Some(
                "Çalışan Blender oturumu farklı bir GPU kullanıyor. Sahneyi korumak için oturum durdurulmadı; GPU değiştirmek için önce Blender'ı durdurun.",
            ),
            ErrorCode::DriveNotMounted => Some(
                "Google Drive bu VM'e bağlı değil. Drive bağlamayı açıp Blender'ı yeniden başlatın veya yerel bir yol kullanın.",
            ),
            ErrorCode::WorkerTokenDeliveryFailed => Some(
                "Servis erişim anahtarı Colab VM'e iletilemedi. Servisi yeniden başlatmayı deneyin.",
            ),
            _ => None,
        };
        if let Some(text) = tr {
            return text.to_string();
        }
    }
    sanitize_notification_text(&redact_reason(reason), 180)
}

/// Body for the CU guardrail notification: the limit that was hit and what the app is doing
/// about it (it stops every active VM right after notifying).
fn guardrail_body(reason: &str, is_tr: bool) -> String {
    let parsed = ["Daily", "Session"].iter().find_map(|kind| {
        let rest = reason
            .trim()
            .strip_prefix(kind)?
            .strip_prefix(" CU limit exceeded (")?
            .strip_suffix(')')?;
        let (spent, limit) = rest.split_once(" / ")?;
        let limit = limit.strip_suffix(" CU")?;
        Some((*kind, spent.to_string(), limit.to_string()))
    });
    match (parsed, is_tr) {
        (Some((kind, spent, limit)), true) => {
            let name = if kind == "Daily" { "Günlük" } else { "Oturum" };
            format!("{name} CU sınırı aşıldı ({spent} / {limit} CU). Tüm aktif Colab VM'leri durduruluyor.")
        }
        (Some(_), false) => format!(
            "{}. Stopping all active Colab VMs.",
            sanitize_notification_text(reason.trim().trim_end_matches('.'), 160)
        ),
        (None, _) => sanitize_notification_text(&redact_reason(reason), 180),
    }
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
                format!("{svc} Failed to Start")
            };
            NotificationPayload {
                title,
                body: failure_body(reason, is_tr),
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
                body: guardrail_body(reason, is_tr),
                urgency: NotificationUrgency::Critical,
            }
        }
        NotificationEvent::KillAllFailed { reason } => NotificationPayload {
            title: if is_tr {
                "Tüm VM'ler Durdurulamadı".to_string()
            } else {
                "Could Not Stop All VMs".to_string()
            },
            body: failure_body(reason, is_tr),
            urgency: NotificationUrgency::Critical,
        },
        NotificationEvent::BlenderSceneRescued { file_name, error } => match file_name {
            Some(name) => NotificationPayload {
                title: if is_tr {
                    "Blender Sahnesi Kurtarıldı".to_string()
                } else {
                    "Blender Scene Rescued".to_string()
                },
                body: sanitize_notification_text(
                    &if is_tr {
                        format!(
                            "VM durdurulmadan önce kaydedilmemiş sahne {name} olarak saklandı; `colab-blender restore` ile geri yükleyin."
                        )
                    } else {
                        format!(
                            "The unsaved scene was saved as {name} before the VM stopped; load it back with `colab-blender restore`."
                        )
                    },
                    180,
                ),
                urgency: NotificationUrgency::Normal,
            },
            None => NotificationPayload {
                title: if is_tr {
                    "Blender Sahnesi Kurtarılamadı".to_string()
                } else {
                    "Blender Scene Not Rescued".to_string()
                },
                body: sanitize_notification_text(
                    &if is_tr {
                        format!(
                            "VM durdurulmadan önce kaydedilmemiş sahne yerel olarak saklanamadı ({}).",
                            error.as_deref().unwrap_or("unknown")
                        )
                    } else {
                        format!(
                            "The unsaved scene could not be copied locally before the VM stopped ({}).",
                            error.as_deref().unwrap_or("unknown")
                        )
                    },
                    180,
                ),
                urgency: NotificationUrgency::Critical,
            },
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
    fn blender_failures_have_turkish_bodies_and_labels() {
        use crate::errors::{
            BLENDER_GPU_MISMATCH_PREFIX, BLENDER_MODEL_NOT_ALLOWED_PREFIX, DRIVE_NOT_MOUNTED_PREFIX,
            WORKER_TOKEN_DELIVERY_FAILED_PREFIX,
        };
        for (prefix, needle) in [
            (BLENDER_GPU_MISMATCH_PREFIX, "farklı bir GPU"),
            (BLENDER_MODEL_NOT_ALLOWED_PREFIX, "desteklenmiyor"),
            (DRIVE_NOT_MOUNTED_PREFIX, "Google Drive"),
            (WORKER_TOKEN_DELIVERY_FAILED_PREFIX, "iletilemedi"),
        ] {
            let reason = format!("{prefix}: details bwt-0123456789abcdef0123");
            let tr = failure_body(&reason, true);
            assert!(tr.contains(needle), "{prefix}: {tr}");
            assert!(!tr.contains("bwt-"), "{tr}");
        }
        assert_eq!(service_label(ServiceId::Blender, true), "Blender 3D");
        assert_eq!(service_label(ServiceId::Blender, false), "Blender 3D");
    }

    #[test]
    fn blender_rescue_notifications_are_localized() {
        let saved = NotificationEvent::BlenderSceneRescued {
            file_name: Some("20261211T101500123Z.blend".into()),
            error: None,
        };
        let tr = format_notification(&saved, "tr");
        assert_eq!(tr.title, "Blender Sahnesi Kurtarıldı");
        assert!(tr.body.contains("20261211T101500123Z.blend"), "{tr:?}");
        assert!(tr.body.contains("colab-blender restore"), "{tr:?}");
        assert_eq!(tr.urgency, NotificationUrgency::Normal);
        let en = format_notification(&saved, "en");
        assert_eq!(en.title, "Blender Scene Rescued");

        let failed = NotificationEvent::BlenderSceneRescued {
            file_name: None,
            error: Some("budget_exceeded".into()),
        };
        let tr = format_notification(&failed, "tr");
        assert_eq!(tr.title, "Blender Sahnesi Kurtarılamadı");
        assert!(tr.body.contains("budget_exceeded"), "{tr:?}");
        assert_eq!(tr.urgency, NotificationUrgency::Critical);
        assert_eq!(
            format_notification(&failed, "en").title,
            "Blender Scene Not Rescued"
        );
    }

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
        assert_eq!(fail_en.title, "Chat & Vision Failed to Start");
        assert_eq!(fail_en.urgency, NotificationUrgency::Critical);
    }
    #[test]
    fn guardrail_notification_is_localized_and_says_vms_are_stopping() {
        let reason = crate::watchdog::evaluate_cu_guardrail(
            &crate::state::UsageSnapshot {
                daily_cu_spent: 5.0,
                ..Default::default()
            },
            Some(5.0),
            None,
        )
        .expect("daily limit hit");
        let ev = NotificationEvent::CuGuardrailTriggered { reason };
        assert_eq!(
            format_notification(&ev, "tr").body,
            "Günlük CU sınırı aşıldı (5.00 / 5.00 CU). Tüm aktif Colab VM'leri durduruluyor."
        );
        assert_eq!(
            format_notification(&ev, "en").body,
            "Daily CU limit exceeded (5.00 / 5.00 CU). Stopping all active Colab VMs."
        );
        let odd = NotificationEvent::CuGuardrailTriggered { reason: "custom".into() };
        assert_eq!(format_notification(&odd, "tr").body, "custom");
    }

    #[test]
    fn failure_notifications_localize_known_categories_and_redact_details() {
        let kill = NotificationEvent::KillAllFailed {
            reason: format!("{}: colab-qwen: boom", crate::errors::KILL_ALL_PARTIAL_PREFIX),
        };
        let tr = format_notification(&kill, "tr");
        assert!(tr.body.starts_with("Bazı VM'ler durdurulamadı"), "{}", tr.body);
        assert!(!tr.body.contains("colab-qwen"));
        // English keeps the detail (which VMs) from the backend text.
        assert!(format_notification(&kill, "en").body.contains("colab-qwen"));

        let home = format!("/{}", "home/alice/.cache/colab");
        let failed = NotificationEvent::ServiceFailed {
            service: ServiceId::Flux,
            reason: format!("worker crashed reading {home} with Bearer abc123def456"),
        };
        for lang in ["en", "tr"] {
            let body = format_notification(&failed, lang).body;
            assert!(!body.contains("alice"), "{body}");
            assert!(!body.contains("abc123def456"), "{body}");
        }
        let auth = NotificationEvent::ServiceFailed {
            service: ServiceId::QwenVl,
            reason: "OAuth error (400): invalid_grant".into(),
        };
        assert!(format_notification(&auth, "tr").body.contains("yeniden bağlayın"));
        assert_eq!(
            format_notification(&auth, "tr").title,
            "Sohbet & Görüş Başlatılamadı"
        );
    }
}
