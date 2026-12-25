//! Shared validation runs before either entry point can request a billable VM.
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::Path,
};

pub const TIMEOUT_SECS: u64 = 1800;
const MAX_IMAGE: usize = 8 * 1024 * 1024;
const MAX_VIDEO: usize = 32 * 1024 * 1024;
const MIXED: &str = "wan-2.2-ti2v-5b";
const IMAGE: &str = "wan-2.2-i2v-a14b";
const TEXT: &str = "wan-2.2-t2v-a14b";
pub const MODELS: [&str; 3] = [MIXED, IMAGE, TEXT];

/// Refuse a mismatched GPU before provisioning. Never upgrade the user's tier automatically.
pub fn check_gpu(
    model: &crate::config::ModelEntry,
    gpu: crate::config::GpuType,
) -> Result<(), String> {
    if model.service == crate::config::ServiceId::Video && f64::from(gpu.vram_gb()) < model.vram_gb
    {
        return Err(format!(
            "{} needs an estimated {} GB VRAM. {} has {} GB. Select a larger GPU or a smaller video model.",
            model.name, model.vram_gb, gpu.as_cli_arg(), gpu.vram_gb()
        ));
    }
    Ok(())
}

/// Generation must never silently replace a running worker or switch GPU tiers.
pub async fn current_model(state: &crate::state::AppState) -> Result<String, String> {
    use crate::{config::ServiceId::Video, state::ServiceStatus};
    if let Some(rt) = state.services.read().await.get(&Video) {
        if matches!(rt.status, ServiceStatus::Running | ServiceStatus::Starting) {
            if let Some(model) = &rt.active_model_id {
                return Ok(model.clone());
            }
        }
    }
    state
        .config
        .read()
        .await
        .services
        .get(&Video)
        .map(|cfg| cfg.selected_model_id.clone())
        .ok_or_else(|| "Missing video service configuration".into())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frames: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fps: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

pub fn parse_request(body: &[u8], selected: &str) -> Result<Bytes, String> {
    if body.len() > 12 * 1024 * 1024 {
        return Err("Video request too large".into());
    }
    let mut r: Request =
        serde_json::from_slice(body).map_err(|_| "Invalid video request fields")?;
    r.prompt = r.prompt.trim().to_owned();
    if r.prompt.is_empty()
        || r.prompt.chars().count() > 2000
        || !matches!(r.frames, None | Some(49 | 81 | 121))
        || !matches!(
            r.size.as_deref(),
            None | Some("832x480" | "480x832" | "640x640")
        )
        || r.seed.is_some_and(|s| s > i32::MAX as u32)
    {
        return Err("Check video prompt (1–2000 characters), model, size, frames and seed".into());
    }
    if !MODELS.contains(&selected) {
        return Err("Unknown video model. Choose a built-in Wan model.".into());
    }
    if r.model.as_deref().is_some_and(|m| m != selected) {
        return Err(format!(
            "Select the requested video model before generation. Current model: {selected}"
        ));
    }
    r.model = Some(selected.to_owned());
    match (selected, r.image.is_some()) {
        (IMAGE, false) => return Err("Wan I2V requires a reference image".into()),
        (TEXT, true) => return Err("Wan T2V accepts text only".into()),
        _ => {}
    }
    if !(matches!(r.fps, None | Some(24 | 30 | 48 | 60)) || selected != MIXED && r.fps == Some(16))
    {
        return Err("Use the model frame rate or 24, 30, 48 or 60 fps".into());
    }
    if let Some(raw) = r.image.as_deref() {
        let b64 = raw.split_once(',').map_or(raw, |(_, data)| data);
        let bytes = STANDARD
            .decode(b64)
            .map_err(|_| "Invalid base64 reference")?;
        if bytes.len() > MAX_IMAGE
            || !(bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                || bytes.starts_with(&[255, 216, 255])
                || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")))
        {
            return Err("Use a PNG, JPEG or WebP reference up to 8 MiB".into());
        }
        r.image = Some(b64.to_owned());
    }
    serde_json::to_vec(&r)
        .map(Bytes::from)
        .map_err(|e| e.to_string())
}

fn decode_video(b64: &str) -> Result<Vec<u8>, String> {
    if b64.len() > MAX_VIDEO.div_ceil(3) * 4 {
        return Err("Video exceeds 32 MiB".into());
    }
    let bytes = STANDARD.decode(b64).map_err(|_| "Invalid base64 video")?;
    if bytes.len() > MAX_VIDEO || bytes.get(4..8) != Some(b"ftyp") {
        return Err("Invalid MP4 video".into());
    }
    Ok(bytes)
}

pub fn save_mp4(path: &Path, b64: &str) -> Result<(), String> {
    let bytes = decode_video(b64)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    if let Err(e) = file.write_all(&bytes) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}

#[tauri::command]
pub async fn export_video(base64: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let root = dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|p| p.join("Downloads")))
            .ok_or("No downloads directory")?
            .join("Colab Dashboard");
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let dir = root.join(format!(
            "Wan-{}-{}",
            chrono::Local::now().format("%Y%m%d-%H%M%S"),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("clip.mp4");
        if let Err(error) = save_mp4(&path, &base64) {
            let _ = fs::remove_dir(&dir);
            return Err(error);
        }
        Ok(path.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn video_checks_selected_and_fallback_gpu_capacity() {
        use crate::config::{GpuType, ServiceId};
        let catalog = crate::config::load_merged_catalog(&[]);
        for model in catalog.iter().filter(|m| m.service == ServiceId::Video) {
            assert!(check_gpu(model, GpuType::T4).is_err());
            assert_eq!(check_gpu(model, GpuType::L4).is_ok(), model.id == MIXED);
            assert!(check_gpu(model, GpuType::A100).is_ok());
            assert!(check_gpu(model, GpuType::H100).is_ok());
        }
    }

    #[test]
    fn video_limits_before_wake() {
        for invalid in [
            r#"{"prompt":" "}"#,
            r#"{"prompt":"a","frames":90}"#,
            r#"{"prompt":"a","size":"4k"}"#,
            r#"{"prompt":"a","image":"YWJj"}"#,
            r#"{"prompt":"a","stream":true}"#,
            r#"{"prompt":"a","seed":2147483648}"#,
        ] {
            assert!(parse_request(invalid.as_bytes(), MIXED).is_err());
        }
        assert!(parse_request(
            br#"{"prompt":"water","frames":121,"size":"480x832","seed":0}"#,
            MIXED
        )
        .is_ok());
    }

    #[test]
    fn video_model_and_rate_checked_before_wake() {
        let basic = br#"{"prompt":"clouds","fps":60}"#;
        assert!(parse_request(basic, IMAGE).is_err());
        assert!(parse_request(basic, "unknown").is_err());
        assert!(parse_request(br#"{"prompt":"x","model":"wan-2.2-t2v-a14b"}"#, MIXED).is_err());
        let with_image = br#"{"prompt":"x","image":"iVBORw0KGgo="}"#;
        assert!(parse_request(with_image, TEXT).is_err());
        assert!(parse_request(with_image, IMAGE).is_ok());
        for fps in [16, 23, 24, 30, 48, 60, 61] {
            let request =
                serde_json::to_vec(&serde_json::json!({"prompt":"sky","fps":fps})).unwrap();
            assert_eq!(
                parse_request(&request, MIXED).is_ok(),
                matches!(fps, 24 | 30 | 48 | 60)
            );
            assert_eq!(
                parse_request(&request, TEXT).is_ok(),
                matches!(fps, 16 | 24 | 30 | 48 | 60)
            );
        }
    }
}
