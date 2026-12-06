use crate::state::{AppState, LogLevel};
use chrono::Utc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::Emitter;
use tokio::io::AsyncWriteExt;

pub const DEFAULT_GITHUB_REPO: &str = "mbilalbenli/colab-dashboard";
pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub no_releases_yet: bool,
    pub release_name: Option<String>,
    pub release_notes: Option<String>,
    pub release_url: Option<String>,
    pub published_at: Option<String>,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size_bytes: Option<u64>,
    pub install_mode: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgressEvent {
    pub stage: String,
    pub percent: Option<u8>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInstallResult {
    pub installed_version: String,
    pub install_mode: String,
    pub restarting: bool,
    pub message: String,
    pub downloaded_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallMode {
    AppImage(PathBuf),
    WindowsInstaller,
    LinuxDeb,
    SourceCheckout(PathBuf),
    Manual,
}

impl InstallMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            InstallMode::AppImage(_) => "appimage",
            InstallMode::WindowsInstaller => "windows_installer",
            InstallMode::LinuxDeb => "linux_deb",
            InstallMode::SourceCheckout(_) => "source_checkout",
            InstallMode::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn github_repo() -> String {
    std::env::var("COLAB_DASHBOARD_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

fn github_api_base() -> String {
    std::env::var("COLAB_DASHBOARD_UPDATE_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_API_BASE.to_string())
}

/// Parses a SemVer string like `"v0.2.1"` or `"0.2.1-rc.1"` into `(major, minor, patch, is_prerelease)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let (core, is_pre) = match trimmed.split_once('-') {
        Some((c, _)) => (c, true),
        None => (trimmed, false),
    };
    let core = core.split('+').next().unwrap_or(core);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, is_pre))
}

/// Returns `true` when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some((c_maj, c_min, c_pat, c_pre)), Some((l_maj, l_min, l_pat, l_pre))) => {
            match (l_maj, l_min, l_pat).cmp(&(c_maj, c_min, c_pat)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => c_pre && !l_pre,
            }
        }
        _ => {
            let c = current.trim().trim_start_matches(['v', 'V']);
            let l = latest.trim().trim_start_matches(['v', 'V']);
            !l.is_empty() && l != c
        }
    }
}

pub fn detect_install_mode() -> InstallMode {
    #[cfg(target_os = "linux")]
    {
        if let Ok(appimage) = std::env::var("APPIMAGE") {
            let path = PathBuf::from(appimage.trim());
            if path.is_file() {
                return InstallMode::AppImage(path);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        return InstallMode::WindowsInstaller;
    }

    if let Ok(exe) = std::env::current_exe() {
        // Detect running from a local git checkout (`<repo>/src-tauri/target/...`)
        for ancestor in exe.ancestors() {
            if ancestor.join(".git").exists() && ancestor.join("scripts").join("setup.sh").exists()
            {
                return InstallMode::SourceCheckout(ancestor.to_path_buf());
            }
        }
        #[cfg(target_os = "linux")]
        {
            if exe.starts_with("/usr/bin") || exe.starts_with("/usr/local/bin") {
                return InstallMode::LinuxDeb;
            }
        }
    }

    InstallMode::Manual
}

fn current_arch_tokens() -> &'static [&'static str] {
    #[cfg(target_arch = "x86_64")]
    {
        &["amd64", "x86_64", "x64"]
    }
    #[cfg(target_arch = "aarch64")]
    {
        &["arm64", "aarch64"]
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        &[]
    }
}

fn asset_matches_arch(name_lower: &str) -> bool {
    let tokens = current_arch_tokens();
    if tokens.is_empty() {
        return true;
    }
    if tokens.iter().any(|t| name_lower.contains(t)) {
        return true;
    }
    // If asset has no arch tag at all, accept it as generic
    let all_arch = ["amd64", "x86_64", "x64", "arm64", "aarch64", "i386", "x86"];
    !all_arch.iter().any(|t| name_lower.contains(t))
}

fn select_release_asset<'a>(
    assets: &'a [GitHubAsset],
    mode: &InstallMode,
) -> Option<&'a GitHubAsset> {
    let preferred_exts: &[&str] = match mode {
        InstallMode::AppImage(_) => &[".appimage"],
        InstallMode::WindowsInstaller => &["-setup.exe", ".exe", ".msi"],
        InstallMode::LinuxDeb => &[".deb", ".appimage"],
        InstallMode::SourceCheckout(_) | InstallMode::Manual => {
            #[cfg(target_os = "linux")]
            {
                &[".appimage", ".deb"]
            }
            #[cfg(target_os = "windows")]
            {
                &["-setup.exe", ".exe", ".msi"]
            }
            #[cfg(target_os = "macos")]
            {
                &[".dmg", ".app.tar.gz"]
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            {
                &[]
            }
        }
    };

    for ext in preferred_exts {
        if let Some(asset) = assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(ext) && asset_matches_arch(&lower)
        }) {
            return Some(asset);
        }
    }
    for ext in preferred_exts {
        if let Some(asset) = assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(ext))
        {
            return Some(asset);
        }
    }
    None
}

fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("colab-dashboard/{}", current_app_version()))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

async fn emit_progress(
    state: &Arc<AppState>,
    stage: &str,
    percent: Option<u8>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    message: impl Into<String>,
) {
    let payload = UpdateProgressEvent {
        stage: stage.to_string(),
        percent,
        downloaded_bytes,
        total_bytes,
        message: message.into(),
    };
    if let Some(handle) = state.app_handle.read().await.as_ref() {
        let _ = handle.emit("update-progress", &payload);
    }
}

pub async fn check_for_updates(state: &Arc<AppState>) -> Result<UpdateCheckResult, String> {
    let repo = github_repo();
    let api_base = github_api_base();
    let mode = detect_install_mode();
    let current = current_app_version().to_string();
    let checked_at = Utc::now().to_rfc3339();

    let client = build_http_client()?;
    let latest_url = format!("{api_base}/repos/{repo}/releases/latest");
    let resp = client
        .get(&latest_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Failed to reach GitHub Releases API: {e}"))?;

    let release: Option<GitHubRelease> = if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // Fallback: check /releases?per_page=1 in case only prereleases exist or no release yet
        let list_url = format!("{api_base}/repos/{repo}/releases?per_page=5");
        let list_resp = client
            .get(&list_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("Failed to query GitHub Releases list: {e}"))?;
        if !list_resp.status().is_success() {
            let status = list_resp.status();
            let body = list_resp.text().await.unwrap_or_default();
            return Err(format!("GitHub Releases API returned HTTP {status}: {body}"));
        }
        let releases: Vec<GitHubRelease> = list_resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse GitHub releases JSON: {e}"))?;
        releases.into_iter().find(|r| !r.draft)
    } else if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("GitHub Releases API returned HTTP {status}: {body}"));
    } else {
        let parsed: GitHubRelease = resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))?;
        Some(parsed)
    };

    let result = match release {
        None => UpdateCheckResult {
            current_version: current,
            latest_version: None,
            update_available: false,
            no_releases_yet: true,
            release_name: None,
            release_notes: None,
            release_url: Some(format!("https://github.com/{repo}/releases")),
            published_at: None,
            asset_name: None,
            asset_url: None,
            asset_size_bytes: None,
            install_mode: mode.as_str().to_string(),
            checked_at,
        },
        Some(rel) => {
            let latest_clean = rel
                .tag_name
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string();
            let update_available = is_newer_version(&current, &rel.tag_name);
            let asset = select_release_asset(&rel.assets, &mode);
            UpdateCheckResult {
                current_version: current,
                latest_version: Some(latest_clean),
                update_available,
                no_releases_yet: false,
                release_name: rel.name.filter(|s| !s.trim().is_empty()).or(Some(rel.tag_name)),
                release_notes: rel.body,
                release_url: rel.html_url,
                published_at: rel.published_at,
                asset_name: asset.map(|a| a.name.clone()),
                asset_url: asset.map(|a| a.browser_download_url.clone()),
                asset_size_bytes: asset.map(|a| a.size),
                install_mode: mode.as_str().to_string(),
                checked_at,
            }
        }
    };

    {
        let mut slot = state.last_update_check.write().await;
        *slot = Some(result.clone());
    }

    if result.update_available {
        state
            .push_log(
                None,
                LogLevel::Info,
                format!(
                    "Update available: v{} -> v{}",
                    result.current_version,
                    result.latest_version.as_deref().unwrap_or("latest")
                ),
            )
            .await;
        if let Some(handle) = state.app_handle.read().await.as_ref() {
            let _ = handle.emit("update-available", &result);
        }
    }

    Ok(result)
}

fn updates_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("colab-dashboard")
        .join("updates")
}

async fn download_release_asset(
    state: &Arc<AppState>,
    url: &str,
    dest_path: &Path,
    expected_size: Option<u64>,
) -> Result<u64, String> {
    if let Some(parent) = dest_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Failed to create updates directory: {e}"))?;
    }

    let client = reqwest::Client::builder()
        .user_agent(format!("colab-dashboard/{}", current_app_version()))
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| format!("Failed to build download client: {e}"))?;

    emit_progress(state, "downloading", Some(0), 0, expected_size, "Downloading update...").await;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to download update asset: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Failed to download update asset: HTTP {}",
            resp.status()
        ));
    }

    let total_bytes = resp.content_length().or(expected_size).filter(|n| *n > 0);
    let tmp_path = dest_path.with_extension("download.tmp");
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| format!("Failed to create temporary download file: {e}"))?;

    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Download interrupted: {e}"))?;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Failed writing update file: {e}"))?;
        downloaded += chunk.len() as u64;

        let pct = total_bytes
            .map(|t| ((downloaded.saturating_mul(100)) / t).min(100) as u8)
            .unwrap_or(0);
        if pct >= last_pct.saturating_add(5) || downloaded == total_bytes.unwrap_or(0) {
            last_pct = pct;
            emit_progress(
                state,
                "downloading",
                Some(pct),
                downloaded,
                total_bytes,
                format!("Downloading update ({pct}%)..."),
            )
            .await;
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Failed flushing downloaded file: {e}"))?;
    drop(file);

    emit_progress(
        state,
        "verifying",
        Some(100),
        downloaded,
        total_bytes,
        "Verifying downloaded package...",
    )
    .await;

    if downloaded == 0 {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err("Downloaded update file is empty".to_string());
    }
    if let Some(expected) = expected_size.filter(|n| *n > 0) {
        if downloaded != expected {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(format!(
                "Downloaded file size mismatch (got {downloaded} bytes, expected {expected} bytes)"
            ));
        }
    }

    tokio::fs::rename(&tmp_path, dest_path)
        .await
        .map_err(|e| format!("Failed moving downloaded update into place: {e}"))?;

    Ok(downloaded)
}

pub async fn install_update(
    state: &Arc<AppState>,
    app_handle: Option<tauri::AppHandle>,
) -> Result<UpdateInstallResult, String> {
    let info = check_for_updates(state).await?;
    if !info.update_available {
        return Err(format!(
            "Already on the latest version (v{}).",
            info.current_version
        ));
    }

    let latest_version = info
        .latest_version
        .clone()
        .unwrap_or_else(|| "latest".to_string());
    let mode = detect_install_mode();

    match &mode {
        InstallMode::AppImage(current_appimage) => {
            let asset_url = info
                .asset_url
                .as_deref()
                .ok_or_else(|| "No .AppImage asset found in the latest GitHub release.".to_string())?;
            let staged_path = current_appimage.with_extension("AppImage.new");
            download_release_asset(state, asset_url, &staged_path, info.asset_size_bytes).await?;

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(&staged_path, perms)
                    .map_err(|e| format!("Failed setting executable permission on AppImage: {e}"))?;
            }

            emit_progress(
                state,
                "installing",
                Some(100),
                info.asset_size_bytes.unwrap_or(0),
                info.asset_size_bytes,
                "Replacing AppImage and restarting...",
            )
            .await;

            std::fs::rename(&staged_path, current_appimage)
                .map_err(|e| format!("Failed replacing AppImage at {}: {e}", current_appimage.display()))?;

            emit_progress(
                state,
                "restarting",
                Some(100),
                info.asset_size_bytes.unwrap_or(0),
                info.asset_size_bytes,
                format!("Updated to v{latest_version}. Restarting..."),
            )
            .await;

            let relaunch_path = current_appimage.clone();
            let cleanup_state = Arc::clone(state);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                cleanup_state.kill_all_child_groups_sync();
                let _ = std::process::Command::new(&relaunch_path)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                if let Some(handle) = app_handle {
                    handle.exit(0);
                }
                std::process::exit(0);
            });

            Ok(UpdateInstallResult {
                installed_version: latest_version,
                install_mode: mode.as_str().to_string(),
                restarting: true,
                message: "AppImage updated successfully. Restarting application...".to_string(),
                downloaded_path: Some(current_appimage.display().to_string()),
            })
        }

        InstallMode::WindowsInstaller => {
            let asset_url = info
                .asset_url
                .as_deref()
                .ok_or_else(|| "No Windows installer (.exe / .msi) found in the latest GitHub release.".to_string())?;
            let asset_name = info
                .asset_name
                .as_deref()
                .unwrap_or("colab-dashboard-setup.exe");
            let dest = updates_cache_dir().join(asset_name);
            download_release_asset(state, asset_url, &dest, info.asset_size_bytes).await?;

            emit_progress(
                state,
                "installing",
                Some(100),
                info.asset_size_bytes.unwrap_or(0),
                info.asset_size_bytes,
                "Launching Windows installer...",
            )
            .await;

            let installer_path = dest.clone();
            let cleanup_state = Arc::clone(state);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                cleanup_state.kill_all_child_groups_sync();
                if installer_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("msi"))
                {
                    let _ = std::process::Command::new("msiexec")
                        .arg("/i")
                        .arg(&installer_path)
                        .spawn();
                } else {
                    let _ = std::process::Command::new(&installer_path).spawn();
                }
                if let Some(handle) = app_handle {
                    handle.exit(0);
                }
                std::process::exit(0);
            });

            Ok(UpdateInstallResult {
                installed_version: latest_version,
                install_mode: mode.as_str().to_string(),
                restarting: true,
                message: "Installer downloaded and launched. Closing current instance...".to_string(),
                downloaded_path: Some(dest.display().to_string()),
            })
        }

        InstallMode::LinuxDeb => {
            let asset_url = info
                .asset_url
                .as_deref()
                .ok_or_else(|| "No Linux package (.deb) found in the latest GitHub release.".to_string())?;
            let asset_name = info
                .asset_name
                .as_deref()
                .unwrap_or("colab-dashboard.deb");
            let dest = updates_cache_dir().join(asset_name);
            download_release_asset(state, asset_url, &dest, info.asset_size_bytes).await?;

            emit_progress(
                state,
                "installing",
                Some(100),
                info.asset_size_bytes.unwrap_or(0),
                info.asset_size_bytes,
                "Installing .deb package (authentication may be requested)...",
            )
            .await;

            let status = tokio::process::Command::new("pkexec")
                .args(["apt-get", "install", "-y", &dest.to_string_lossy()])
                .status()
                .await
                .map_err(|e| format!("Failed launching pkexec to install .deb: {e}"))?;

            if !status.success() {
                return Err(format!(
                    "Package installation failed (exit code {:?}). Package is saved at {}",
                    status.code(),
                    dest.display()
                ));
            }

            emit_progress(
                state,
                "restarting",
                Some(100),
                info.asset_size_bytes.unwrap_or(0),
                info.asset_size_bytes,
                format!("Updated to v{latest_version}. Restarting..."),
            )
            .await;

            let cleanup_state = Arc::clone(state);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                cleanup_state.kill_all_child_groups_sync();
                let _ = std::process::Command::new("colab-dashboard")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                if let Some(handle) = app_handle {
                    handle.exit(0);
                }
                std::process::exit(0);
            });

            Ok(UpdateInstallResult {
                installed_version: latest_version,
                install_mode: mode.as_str().to_string(),
                restarting: true,
                message: "Package installed successfully. Restarting application...".to_string(),
                downloaded_path: Some(dest.display().to_string()),
            })
        }

        InstallMode::SourceCheckout(repo_root) => {
            emit_progress(
                state,
                "downloading",
                Some(15),
                0,
                None,
                "Fetching latest release from GitHub...",
            )
            .await;

            let status_out = tokio::process::Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(repo_root)
                .output()
                .await
                .map_err(|e| format!("Failed running git status: {e}"))?;
            if !String::from_utf8_lossy(&status_out.stdout).trim().is_empty() {
                return Err(format!(
                    "Local repository at {} has uncommitted changes. Commit or stash changes before self-updating, or download v{latest_version} manually from GitHub Releases.",
                    repo_root.display()
                ));
            }

            let fetch = tokio::process::Command::new("git")
                .args(["fetch", "origin", "--tags"])
                .current_dir(repo_root)
                .output()
                .await
                .map_err(|e| format!("Failed running git fetch: {e}"))?;
            if !fetch.status.success() {
                return Err(format!(
                    "git fetch failed: {}",
                    String::from_utf8_lossy(&fetch.stderr).trim()
                ));
            }

            let pull = tokio::process::Command::new("git")
                .args(["pull", "--ff-only"])
                .current_dir(repo_root)
                .output()
                .await
                .map_err(|e| format!("Failed running git pull: {e}"))?;
            if !pull.status.success() {
                return Err(format!(
                    "git pull --ff-only failed: {}",
                    String::from_utf8_lossy(&pull.stderr).trim()
                ));
            }

            emit_progress(
                state,
                "installing",
                Some(55),
                0,
                None,
                "Rebuilding application via scripts/setup.sh...",
            )
            .await;

            let setup_script = repo_root.join("scripts").join("setup.sh");
            let build = tokio::process::Command::new(&setup_script)
                .current_dir(repo_root)
                .output()
                .await
                .map_err(|e| format!("Failed running scripts/setup.sh: {e}"))?;
            if !build.status.success() {
                return Err(format!(
                    "Build failed during self-update: {}",
                    String::from_utf8_lossy(&build.stderr).trim()
                ));
            }

            emit_progress(
                state,
                "restarting",
                Some(100),
                0,
                None,
                format!("Rebuilt v{latest_version}. Restarting..."),
            )
            .await;

            let bin_path = repo_root
                .join("src-tauri")
                .join("target")
                .join("release")
                .join("colab-dashboard");
            let cleanup_state = Arc::clone(state);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                cleanup_state.kill_all_child_groups_sync();
                let _ = std::process::Command::new(&bin_path)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                if let Some(handle) = app_handle {
                    handle.exit(0);
                }
                std::process::exit(0);
            });

            Ok(UpdateInstallResult {
                installed_version: latest_version,
                install_mode: mode.as_str().to_string(),
                restarting: true,
                message: "Source checkout updated and rebuilt. Restarting...".to_string(),
                downloaded_path: None,
            })
        }

        InstallMode::Manual => {
            if let Some(asset_url) = info.asset_url.as_deref() {
                let asset_name = info
                    .asset_name
                    .as_deref()
                    .unwrap_or("colab-dashboard-update");
                let dest = updates_cache_dir().join(asset_name);
                download_release_asset(state, asset_url, &dest, info.asset_size_bytes).await?;
                emit_progress(
                    state,
                    "completed",
                    Some(100),
                    info.asset_size_bytes.unwrap_or(0),
                    info.asset_size_bytes,
                    format!("Downloaded v{latest_version} to {}", dest.display()),
                )
                .await;
                Ok(UpdateInstallResult {
                    installed_version: latest_version,
                    install_mode: mode.as_str().to_string(),
                    restarting: false,
                    message: format!(
                        "Update package downloaded to {}. Please install it manually.",
                        dest.display()
                    ),
                    downloaded_path: Some(dest.display().to_string()),
                })
            } else {
                Err(format!(
                    "No downloadable release asset matched this platform. Open {} to update manually.",
                    info.release_url
                        .as_deref()
                        .unwrap_or("https://github.com/mbilalbenli/colab-dashboard/releases")
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.1.0", "1.0.0"));
        assert!(is_newer_version("0.2.0-rc.1", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.2.0", "v0.2.0-rc.1"));
    }

    #[test]
    fn asset_selection_matches_install_mode() {
        let assets = vec![
            GitHubAsset {
                name: "Colab-Dashboard_0.2.0_amd64.AppImage".to_string(),
                browser_download_url: "https://example.com/appimage".to_string(),
                size: 100,
            },
            GitHubAsset {
                name: "colab-dashboard_0.2.0_amd64.deb".to_string(),
                browser_download_url: "https://example.com/deb".to_string(),
                size: 200,
            },
            GitHubAsset {
                name: "Colab-Dashboard_0.2.0_x64-setup.exe".to_string(),
                browser_download_url: "https://example.com/exe".to_string(),
                size: 300,
            },
        ];

        let appimage = select_release_asset(
            &assets,
            &InstallMode::AppImage(PathBuf::from("/tmp/app.AppImage")),
        );
        assert_eq!(appimage.map(|a| a.name.as_str()), Some("Colab-Dashboard_0.2.0_amd64.AppImage"));

        let deb = select_release_asset(&assets, &InstallMode::LinuxDeb);
        assert_eq!(deb.map(|a| a.name.as_str()), Some("colab-dashboard_0.2.0_amd64.deb"));

        let win = select_release_asset(&assets, &InstallMode::WindowsInstaller);
        assert_eq!(win.map(|a| a.name.as_str()), Some("Colab-Dashboard_0.2.0_x64-setup.exe"));
    }
}
