use crate::colab;
use crate::config::AppConfig;
use crate::state::{
    AppState, ColabAccountSummary, LogLevel, OAuthPendingInfo, UsageSnapshot,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use uuid::Uuid;

pub const DEFAULT_COLAB_API_BASE_URL: &str = "https://colab.research.google.com";
pub const DEFAULT_OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/auth";
pub const DEFAULT_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const DEFAULT_OAUTH_USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";
pub const DEFAULT_OAUTH_CALLBACK_TIMEOUT_SECS: u64 = 180;

pub const COLAB_OAUTH_SCOPES: &[&str] = &[
    "openid",
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/cloud-platform",
    "https://www.googleapis.com/auth/colaboratory",
    "https://www.googleapis.com/auth/drive.file",
];

fn default_authorized_user_type() -> String {
    "authorized_user".to_string()
}

pub fn colab_api_base_url() -> String {
    std::env::var("COLAB_API_BASE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_COLAB_API_BASE_URL.to_string())
}

pub fn oauth_auth_url(default_uri: &str) -> String {
    std::env::var("OAUTH_AUTH_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if default_uri.trim().is_empty() {
                DEFAULT_OAUTH_AUTH_URL.to_string()
            } else {
                default_uri.trim().to_string()
            }
        })
}

pub fn oauth_token_url(default_uri: &str) -> String {
    std::env::var("OAUTH_TOKEN_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if default_uri.trim().is_empty() {
                DEFAULT_OAUTH_TOKEN_URL.to_string()
            } else {
                default_uri.trim().to_string()
            }
        })
}

pub fn oauth_userinfo_url() -> String {
    std::env::var("OAUTH_USERINFO_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_OAUTH_USERINFO_URL.to_string())
}

fn oauth_callback_timeout_secs() -> u64 {
    std::env::var("COLAB_OAUTH_CALLBACK_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_OAUTH_CALLBACK_TIMEOUT_SECS)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountRecord {
    pub id: String,
    pub email: String,
    pub label: String,
    pub added_at: String,
    #[serde(default)]
    pub reauth_required: bool,
    #[serde(default)]
    pub last_usage: Option<UsageSnapshot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountsFile {
    #[serde(default)]
    pub active_account_id: Option<String>,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizedUserCredentials {
    #[serde(rename = "type", default = "default_authorized_user_type")]
    pub cred_type: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    pub refresh_token: String,
    #[serde(default, alias = "access_token", skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universe_domain: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColabAccountContext {
    pub account_id: String,
    pub authorized_user_path: PathBuf,
    pub sessions_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct CachedAccessToken {
    pub access_token: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct OAuthClientConfig {
    pub client_id: String,
    pub client_secret: String,
    pub auth_uri: String,
    pub token_uri: String,
}

pub type OAuthCallbackResult = Result<(String, Option<String>), String>;
pub type OAuthCompletionResult = Result<ColabAccountSummary, String>;

pub struct PendingOAuthSession {
    pub state: String,
    pub code_verifier: String,
    pub redirect_uri: String,
    pub client: OAuthClientConfig,
    pub rx: Option<oneshot::Receiver<OAuthCallbackResult>>,
    pub manual_tx: Option<oneshot::Sender<(String, oneshot::Sender<OAuthCompletionResult>)>>,
    pub task: tokio::task::JoinHandle<()>,
}

impl Drop for PendingOAuthSession {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug, Clone)]
pub struct AccountsStore {
    root_dir: Option<PathBuf>,
    pub active_account_id: Option<String>,
    pub accounts: Vec<AccountRecord>,
}

impl AccountsStore {
    pub fn empty() -> Self {
        Self {
            root_dir: None,
            active_account_id: None,
            accounts: Vec::new(),
        }
    }

    pub fn load_from_default_dir() -> Self {
        Self::load_from_dir(AppConfig::app_config_dir())
    }

    pub fn load_from_dir(root: PathBuf) -> Self {
        let accounts_path = root.join("accounts.json");
        let _ = ensure_private_dir_if_exists(&root);
        let _ = ensure_private_dir_if_exists(&root.join("accounts"));

        let mut parsed = if accounts_path.is_file() {
            let _ = enforce_private_file_perms(&accounts_path);
            match std::fs::read_to_string(&accounts_path) {
                Ok(raw) => match serde_json::from_str::<AccountsFile>(&raw) {
                    Ok(v) => v,
                    Err(e) => {
                        crate::config::quarantine_corrupt_json(
                            &accounts_path,
                            &format!("accounts.json parse error: {e}"),
                        );
                        AccountsFile::default()
                    }
                },
                Err(_) => AccountsFile::default(),
            }
        } else {
            AccountsFile::default()
        };

        // Deduplicate by ID and case-insensitive email
        let mut seen_ids = HashSet::new();
        let mut seen_emails = HashSet::new();
        let mut deduped = Vec::with_capacity(parsed.accounts.len());
        for mut acct in parsed.accounts.drain(..) {
            acct.id = acct.id.trim().to_string();
            acct.email = acct.email.trim().to_string();
            if acct.id.is_empty() || acct.email.is_empty() {
                continue;
            }
            let email_key = acct.email.to_ascii_lowercase();
            if !seen_ids.insert(acct.id.clone()) || !seen_emails.insert(email_key) {
                continue;
            }
            if acct.label.trim().is_empty() {
                acct.label = acct.email.clone();
            }
            let acct_dir = root.join("accounts").join(&acct.id);
            let _ = ensure_private_dir_if_exists(&acct_dir);
            let _ = enforce_private_file_perms(&acct_dir.join("authorized_user.json"));
            let _ = enforce_private_file_perms(&acct_dir.join("sessions.json"));
            deduped.push(acct);
        }

        let active = parsed
            .active_account_id
            .filter(|id| deduped.iter().any(|a| &a.id == id))
            .or_else(|| deduped.first().map(|a| a.id.clone()));

        Self {
            root_dir: Some(root),
            active_account_id: active,
            accounts: deduped,
        }
    }

    pub fn root_dir(&self) -> Option<&Path> {
        self.root_dir.as_deref()
    }

    pub fn accounts_json_path(&self) -> Option<PathBuf> {
        self.root_dir.as_ref().map(|r| r.join("accounts.json"))
    }

    pub fn account_dir(&self, account_id: &str) -> Option<PathBuf> {
        self.root_dir
            .as_ref()
            .map(|r| r.join("accounts").join(account_id))
    }

    pub fn authorized_user_path(&self, account_id: &str) -> Option<PathBuf> {
        self.account_dir(account_id)
            .map(|d| d.join("authorized_user.json"))
    }

    pub fn sessions_path(&self, account_id: &str) -> Option<PathBuf> {
        self.account_dir(account_id).map(|d| d.join("sessions.json"))
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(root) = &self.root_dir else {
            return Ok(());
        };
        ensure_private_dir(root)?;
        let file = AccountsFile {
            active_account_id: self.active_account_id.clone(),
            accounts: self.accounts.clone(),
        };
        let json = serde_json::to_string_pretty(&file)
            .map_err(|e| format!("Failed to serialize accounts registry: {e}"))?;
        write_private_file(&root.join("accounts.json"), json.as_bytes())
    }

    pub fn write_authorized_user(
        &self,
        account_id: &str,
        creds: &AuthorizedUserCredentials,
    ) -> Result<PathBuf, String> {
        let Some(root) = &self.root_dir else {
            return Err("In-memory test account store has no root directory".to_string());
        };
        ensure_private_dir(root)?;
        ensure_private_dir(&root.join("accounts"))?;
        let acct_dir = root.join("accounts").join(account_id);
        ensure_private_dir(&acct_dir)?;

        let mut normalized = creds.clone();
        normalized.cred_type = default_authorized_user_type();
        if normalized.token_uri.as_deref().unwrap_or("").trim().is_empty() {
            normalized.token_uri = Some(DEFAULT_OAUTH_TOKEN_URL.to_string());
        }

        let path = acct_dir.join("authorized_user.json");
        let json = serde_json::to_string_pretty(&normalized)
            .map_err(|e| format!("Failed to serialize authorized_user.json: {e}"))?;
        write_private_file(&path, json.as_bytes())?;
        Ok(path)
    }

    pub fn read_authorized_user(&self, account_id: &str) -> Result<AuthorizedUserCredentials, String> {
        let path = self
            .authorized_user_path(account_id)
            .ok_or_else(|| "Account store has no disk directory".to_string())?;
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            format!(
                "Failed to read credentials for account `{account_id}` at {}: {e}",
                path.display()
            )
        })?;
        let mut creds = serde_json::from_str::<AuthorizedUserCredentials>(&raw).map_err(|e| {
            format!(
                "Failed to parse credentials for account `{account_id}`: {e}"
            )
        })?;
        if creds.refresh_token.trim().is_empty() {
            return Err(format!(
                "Credentials for account `{account_id}` are missing refresh_token"
            ));
        }
        if creds.cred_type.trim().is_empty() {
            creds.cred_type = default_authorized_user_type();
        }
        Ok(creds)
    }

    pub fn ensure_sessions_file(&self, account_id: &str) -> Result<PathBuf, String> {
        let Some(root) = &self.root_dir else {
            return Err("Account store has no disk directory".to_string());
        };
        ensure_private_dir(root)?;
        ensure_private_dir(&root.join("accounts"))?;
        let acct_dir = root.join("accounts").join(account_id);
        ensure_private_dir(&acct_dir)?;
        let path = acct_dir.join("sessions.json");
        if !path.exists() {
            write_private_file(&path, b"{}")?;
        } else {
            let _ = enforce_private_file_perms(&path);
        }
        Ok(path)
    }

    pub fn account_context(&self, account_id: &str) -> Option<ColabAccountContext> {
        if !self.accounts.iter().any(|a| a.id == account_id) {
            return None;
        }
        let auth_path = self.authorized_user_path(account_id)?;
        let sessions_path = self
            .ensure_sessions_file(account_id)
            .ok()
            .or_else(|| self.sessions_path(account_id))?;
        Some(ColabAccountContext {
            account_id: account_id.to_string(),
            authorized_user_path: auth_path,
            sessions_path,
        })
    }
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    if !path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .map_err(|e| format!("Failed to create directory {}: {e}", path.display()))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(path)
                .map_err(|e| format!("Failed to create directory {}: {e}", path.display()))?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("Failed to set 0700 on {}: {e}", path.display()))?;
    }
    Ok(())
}

fn ensure_private_dir_if_exists(path: &Path) -> Result<(), String> {
    if path.is_dir() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("Failed to set 0700 on {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn write_private_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", Uuid::new_v4()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("Failed to open {} for writing: {e}", tmp.display()))?;
        file.write_all(data)
            .and_then(|_| file.sync_all())
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("Failed to write {}: {e}", tmp.display())
            })?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Failed to set 0600 on {}: {e}", tmp.display())
        })?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Failed to commit {}: {e}", path.display())
        })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp, data).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Failed to write {}: {e}", tmp.display())
        })?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Failed to commit {}: {e}", path.display())
        })?;
    }
    Ok(())
}

fn enforce_private_file_perms(path: &Path) -> Result<(), String> {
    if path.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("Failed to set 0600 on {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct InstalledOAuthWrapper {
    installed: Option<RawOAuthClientJson>,
    web: Option<RawOAuthClientJson>,
    client_id: Option<String>,
    client_secret: Option<String>,
    auth_uri: Option<String>,
    token_uri: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawOAuthClientJson {
    client_id: String,
    #[serde(default)]
    client_secret: String,
    #[serde(default)]
    auth_uri: Option<String>,
    #[serde(default)]
    token_uri: Option<String>,
}

fn parse_oauth_client_config_str(raw: &str) -> Result<OAuthClientConfig, String> {
    let parsed: InstalledOAuthWrapper = serde_json::from_str(raw)
        .map_err(|e| format!("Invalid OAuth client config JSON: {e}"))?;
    let raw_client = parsed
        .installed
        .or(parsed.web)
        .or_else(|| {
            parsed.client_id.map(|cid| RawOAuthClientJson {
                client_id: cid,
                client_secret: parsed.client_secret.unwrap_or_default(),
                auth_uri: parsed.auth_uri,
                token_uri: parsed.token_uri,
            })
        })
        .ok_or_else(|| "OAuth client config JSON missing `installed` or `client_id`".to_string())?;

    if raw_client.client_id.trim().is_empty() {
        return Err("OAuth client config `client_id` is empty".to_string());
    }

    Ok(OAuthClientConfig {
        client_id: raw_client.client_id.trim().to_string(),
        client_secret: raw_client.client_secret.trim().to_string(),
        auth_uri: raw_client
            .auth_uri
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_OAUTH_AUTH_URL.to_string()),
        token_uri: raw_client
            .token_uri
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_OAUTH_TOKEN_URL.to_string()),
    })
}

fn load_oauth_client_config_file(path: &Path) -> Option<OAuthClientConfig> {
    let raw = std::fs::read_to_string(path).ok()?;
    parse_oauth_client_config_str(&raw).ok()
}

pub(crate) fn python_command_from_shebang(shebang: &str) -> Option<(String, Vec<String>)> {
    let mut parts = shebang.split_whitespace();
    let exe = parts.next()?.trim();
    if exe.is_empty() {
        return None;
    }
    let extra_args: Vec<String> = parts.map(ToString::to_string).collect();
    Some((exe.to_string(), extra_args))
}

const CLI_HELPER_TIMEOUT_SECS: u64 = 5;

async fn run_command_stdout_with_timeout(
    program: &str,
    args: &[String],
    timeout_secs: u64,
) -> Option<String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let child = cmd.spawn().ok()?;
    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

async fn find_installed_colab_cli_oauth_config() -> Option<OAuthClientConfig> {
    if let Some(bin) = colab::resolve_colab_bin() {
        // Check Python shebang on Unix/script wrappers first without spawning a process
        if let Ok(content) = std::fs::read_to_string(&bin) {
            if let Some(first_line) = content.lines().next() {
                if let Some(shebang) = first_line.strip_prefix("#!") {
                    if let Some((exe, extra_args)) = python_command_from_shebang(shebang) {
                        if extra_args.is_empty() {
                            if let Some(bin_dir) = Path::new(&exe).parent() {
                                if let Some(venv_root) = bin_dir.parent() {
                                    let lib_dir = venv_root.join("lib");
                                    if let Ok(entries) = std::fs::read_dir(&lib_dir) {
                                        for entry in entries.flatten() {
                                            let candidate = entry
                                                .path()
                                                .join("site-packages")
                                                .join("colab_cli")
                                                .join("oauth_config.json");
                                            if let Some(cfg) =
                                                load_oauth_client_config_file(&candidate)
                                            {
                                                return Some(cfg);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        let mut args = extra_args;
                        args.push("-c".to_string());
                        args.push("import importlib.resources, colab_cli; print(importlib.resources.files(colab_cli).joinpath('oauth_config.json').read_text())".to_string());
                        if let Some(raw) =
                            run_command_stdout_with_timeout(&exe, &args, CLI_HELPER_TIMEOUT_SECS)
                                .await
                        {
                            if let Ok(cfg) = parse_oauth_client_config_str(&raw) {
                                return Some(cfg);
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    if matches!(colab::resolve_colab_invoker(), Some(colab::ColabInvoker::Wsl)) {
        let args = vec![
            "python3".to_string(),
            "-c".to_string(),
            "import importlib.resources, colab_cli; print(importlib.resources.files(colab_cli).joinpath('oauth_config.json').read_text())".to_string(),
        ];
        if let Some(raw) =
            run_command_stdout_with_timeout("wsl", &args, CLI_HELPER_TIMEOUT_SECS).await
        {
            if let Ok(cfg) = parse_oauth_client_config_str(&raw) {
                return Some(cfg);
            }
        }
    }

    None
}

pub async fn resolve_oauth_client_config(
    store_root: Option<&Path>,
) -> Result<OAuthClientConfig, String> {
    if let Ok(cid) = std::env::var("COLAB_OAUTH_CLIENT_ID") {
        let trimmed = cid.trim();
        if !trimmed.is_empty() {
            let secret = std::env::var("COLAB_OAUTH_CLIENT_SECRET")
                .unwrap_or_default()
                .trim()
                .to_string();
            return Ok(OAuthClientConfig {
                client_id: trimmed.to_string(),
                client_secret: secret,
                auth_uri: oauth_auth_url(DEFAULT_OAUTH_AUTH_URL),
                token_uri: oauth_token_url(DEFAULT_OAUTH_TOKEN_URL),
            });
        }
    }

    if let Ok(cfg_path) = std::env::var("COLAB_OAUTH_CLIENT_CONFIG") {
        let trimmed = cfg_path.trim();
        if !trimmed.is_empty() {
            let raw = std::fs::read_to_string(trimmed).map_err(|e| {
                format!("Failed to read COLAB_OAUTH_CLIENT_CONFIG at {trimmed}: {e}")
            })?;
            return parse_oauth_client_config_str(&raw);
        }
    }

    if let Some(root) = store_root {
        if let Some(cfg) = load_oauth_client_config_file(&root.join("oauth_config.json")) {
            return Ok(cfg);
        }
    }

    if let Some(cfg) =
        load_oauth_client_config_file(&AppConfig::app_config_dir().join("oauth_config.json"))
    {
        return Ok(cfg);
    }

    if let Some(home) = dirs::home_dir() {
        if let Some(cfg) = load_oauth_client_config_file(&home.join(".colab-cli-oauth-config.json"))
        {
            return Ok(cfg);
        }
    }

    if let Some(cfg) = find_installed_colab_cli_oauth_config().await {
        return Ok(cfg);
    }

    Err("OAuth client configuration not found. Install google-colab-cli, set COLAB_OAUTH_CLIENT_ID/COLAB_OAUTH_CLIENT_CONFIG, or place oauth_config.json in the colab-dashboard config directory.".to_string())
}

pub fn generate_pkce_verifier() -> String {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn pkce_challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn parse_oauth_callback_input(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("OAuth authorization code or redirect URL is empty.".to_string());
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|e| format!("Invalid OAuth redirect URL: {e}"))?;
        let mut code = None;
        let mut state = None;
        let mut err = None;
        let mut err_desc = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                "error_description" => err_desc = Some(v.into_owned()),
                _ => {}
            }
        }
        if let Some(e) = err {
            let detail = err_desc.unwrap_or(e);
            return Err(format!("OAuth authorization denied: {detail}"));
        }
        let auth_code = code
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .ok_or_else(|| "OAuth redirect URL did not contain a `code` parameter.".to_string())?;
        return Ok((auth_code, state));
    }

    if trimmed.contains("code=") || trimmed.contains("error=") {
        let query = trimmed.trim_start_matches('?');
        let dummy = format!("http://localhost/?{query}");
        return parse_oauth_callback_input(&dummy);
    }

    Ok((trimmed.to_string(), None))
}

fn parse_http_request_target(req_text: &str) -> Option<String> {
    let first_line = req_text.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?;
    if !method.eq_ignore_ascii_case("GET") {
        return None;
    }
    let target = parts.next()?;
    Some(target.to_string())
}

async fn run_oauth_loopback_listener(
    listener: TcpListener,
    tx: oneshot::Sender<OAuthCallbackResult>,
) {
    let mut tx_opt = Some(tx);
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let mut buf = vec![0u8; 8192];
        let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => continue,
        };
        let req_text = String::from_utf8_lossy(&buf[..n]);
        let Some(target) = parse_http_request_target(&req_text) else {
            let _ = stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        };

        if target.starts_with("/favicon.ico") {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }

        let full_url = format!("http://127.0.0.1{target}");
        let parsed = parse_oauth_callback_input(&full_url);
        let (status_line, body) = match &parsed {
            Ok(_) => (
                "HTTP/1.1 200 OK",
                "<!doctype html><html><body style=\"font-family:system-ui,sans-serif;background:#0b0e14;color:#f1f5f9;padding:2.5rem;text-align:center\"><h2>Authorization complete</h2><p style=\"color:#94a3b8\">Returning to Colab Dashboard. You may close this tab.</p><script>setTimeout(function(){try{window.close();}catch(e){}},600);</script></body></html>",
            ),
            Err(_) => (
                "HTTP/1.1 400 Bad Request",
                "<!doctype html><html><body style=\"font-family:system-ui,sans-serif;background:#0b0e14;color:#f1f5f9;padding:2.5rem;text-align:center\"><h2>Authorization failed</h2><p style=\"color:#94a3b8\">Return to Colab Dashboard and retry or paste the code manually.</p></body></html>",
            ),
        };
        let resp = format!(
            "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;

        if let Some(sender) = tx_opt.take() {
            let _ = sender.send(parsed);
        }
        break;
    }
}

pub async fn start_add_account(state: &Arc<AppState>) -> Result<OAuthPendingInfo, String> {
    let store_root = {
        let guard = state.accounts.read().await;
        guard.root_dir().map(|p| p.to_path_buf())
    };
    let client = resolve_oauth_client_config(store_root.as_deref()).await?;

    // Cancel any existing pending flow cleanly
    {
        let mut guard = state.pending_oauth.lock().await;
        if let Some(old) = guard.take() {
            old.task.abort();
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind local OAuth callback listener: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to read OAuth callback port: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}");

    let oauth_state = Uuid::new_v4().to_string();
    let code_verifier = generate_pkce_verifier();
    let code_challenge = pkce_challenge_s256(&code_verifier);
    let scope = COLAB_OAUTH_SCOPES.join(" ");

    let auth_base = oauth_auth_url(&client.auth_uri);
    let url = reqwest::Url::parse_with_params(
        &auth_base,
        &[
            ("client_id", client.client_id.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", scope.as_str()),
            ("state", oauth_state.as_str()),
            ("code_challenge", code_challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent select_account"),
        ],
    )
    .map_err(|e| format!("Failed to construct OAuth URL: {e}"))?;
    let auth_url = url.to_string();

    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(run_oauth_loopback_listener(listener, tx));

    {
        let mut guard = state.pending_oauth.lock().await;
        *guard = Some(PendingOAuthSession {
            state: oauth_state.clone(),
            code_verifier,
            redirect_uri: redirect_uri.clone(),
            client,
            rx: Some(rx),
            manual_tx: None,
            task,
        });
    }

    Ok(OAuthPendingInfo {
        auth_url,
        state: oauth_state,
        redirect_uri,
    })
}

#[derive(Debug, Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthErrorResponse {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserInfoResponse {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

fn format_oauth_http_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<OAuthErrorResponse>(body) {
        if let Some(err) = parsed.error {
            if let Some(desc) = parsed.error_description {
                return format!("OAuth error ({status}): {err} — {desc}");
            }
            return format!("OAuth error ({status}): {err}");
        }
    }
    format!("OAuth request failed with HTTP {status}: {}", body.trim())
}

async fn exchange_authorization_code(
    http: &reqwest::Client,
    client: &OAuthClientConfig,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<OAuthTokenResponse, String> {
    let token_endpoint = oauth_token_url(&client.token_uri);
    let resp = http
        .post(&token_endpoint)
        .timeout(Duration::from_secs(20))
        .form(&[
            ("client_id", client.client_id.as_str()),
            ("client_secret", client.client_secret.as_str()),
            ("code", code),
            ("code_verifier", code_verifier),
            ("redirect_uri", redirect_uri),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await
        .map_err(|e| format!("Failed to reach OAuth token endpoint: {e}"))?;

    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format_oauth_http_error(status, &body));
    }
    serde_json::from_str::<OAuthTokenResponse>(&body)
        .map_err(|e| format!("Invalid OAuth token response: {e}"))
}

async fn refresh_oauth_access_token(
    http: &reqwest::Client,
    creds: &AuthorizedUserCredentials,
) -> Result<OAuthTokenResponse, String> {
    let default_uri = creds
        .token_uri
        .as_deref()
        .unwrap_or(DEFAULT_OAUTH_TOKEN_URL);
    let token_endpoint = oauth_token_url(default_uri);
    let resp = http
        .post(&token_endpoint)
        .timeout(Duration::from_secs(20))
        .form(&[
            ("client_id", creds.client_id.as_str()),
            ("client_secret", creds.client_secret.as_str()),
            ("refresh_token", creds.refresh_token.as_str()),
            ("grant_type", "refresh_token"),
        ])
        .send()
        .await
        .map_err(|e| format!("Failed to reach OAuth token refresh endpoint: {e}"))?;

    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format_oauth_http_error(status, &body));
    }
    serde_json::from_str::<OAuthTokenResponse>(&body)
        .map_err(|e| format!("Invalid OAuth refresh response: {e}"))
}

async fn fetch_userinfo(
    http: &reqwest::Client,
    access_token: &str,
) -> Result<(String, Option<String>), String> {
    let url = oauth_userinfo_url();
    let resp = http
        .get(&url)
        .timeout(Duration::from_secs(15))
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Google userinfo: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format_oauth_http_error(status, &body));
    }
    let info = serde_json::from_str::<UserInfoResponse>(&body)
        .map_err(|e| format!("Invalid Google userinfo JSON: {e}"))?;
    let email = info
        .email
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google userinfo response missing email address".to_string())?;
    let name = info
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok((email, name))
}

fn generate_account_id(email: &str) -> String {
    let digest = Sha256::digest(email.trim().to_ascii_lowercase().as_bytes());
    let hex_part: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("acct_{hex_part}")
}

async fn finish_oauth_add_account(
    state: &Arc<AppState>,
    client: &OAuthClientConfig,
    code_verifier: &str,
    redirect_uri: &str,
    auth_code: &str,
) -> Result<ColabAccountSummary, String> {
    let token_resp = exchange_authorization_code(
        &state.http_client,
        client,
        auth_code,
        code_verifier,
        redirect_uri,
    )
    .await?;

    let refresh_token = token_resp
        .refresh_token
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            "OAuth token response did not include a refresh_token. Revoke prior app consent or retry with prompt=consent.".to_string()
        })?;

    let (email, name) = fetch_userinfo(&state.http_client, &token_resp.access_token).await?;

    let account_id = {
        let guard = state.accounts.read().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&email))
            .map(|a| a.id.clone())
            .unwrap_or_else(|| generate_account_id(&email))
    };

    let expires_at = Utc::now() + ChronoDuration::seconds(token_resp.expires_in.unwrap_or(3600));
    let scopes: Vec<String> = token_resp
        .scope
        .as_deref()
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| COLAB_OAUTH_SCOPES.iter().map(|s| (*s).to_string()).collect());

    let creds = AuthorizedUserCredentials {
        cred_type: default_authorized_user_type(),
        client_id: client.client_id.clone(),
        client_secret: client.client_secret.clone(),
        refresh_token,
        token: Some(token_resp.access_token.clone()),
        token_uri: Some(oauth_token_url(&client.token_uri)),
        scopes: Some(scopes),
        expiry: Some(expires_at.to_rfc3339()),
        account: Some(email.clone()),
        universe_domain: Some("googleapis.com".to_string()),
    };

    {
        let guard = state.accounts.read().await;
        if guard.root_dir().is_some() {
            guard.write_authorized_user(&account_id, &creds)?;
            guard.ensure_sessions_file(&account_id)?;
        }
    }

    {
        let mut cache = state.account_token_cache.lock().await;
        cache.insert(
            account_id.clone(),
            CachedAccessToken {
                access_token: token_resp.access_token,
                expires_at,
            },
        );
    }

    let record = AccountRecord {
        id: account_id.clone(),
        email: email.clone(),
        label: name.unwrap_or_else(|| email.clone()),
        added_at: Utc::now().to_rfc3339(),
        reauth_required: false,
        last_usage: None,
    };

    let summary = state.upsert_account_record(record, false).await?;
    state
        .push_log(
            None,
            LogLevel::Info,
            format!("Added Google/Colab account `{}`", summary.id),
        )
        .await;

    let _ = refresh_account_usage(state, &summary.id).await;
    state.focus_main_window().await;
    Ok(state
        .list_account_summaries()
        .await
        .into_iter()
        .find(|a| a.id == summary.id)
        .unwrap_or(summary))
}

pub async fn cancel_add_account(state: &Arc<AppState>) {
    let mut guard = state.pending_oauth.lock().await;
    if let Some(pending) = guard.take() {
        pending.task.abort();
    }
}

pub async fn complete_add_account(
    state: &Arc<AppState>,
    code_or_redirect: Option<String>,
) -> Result<ColabAccountSummary, String> {
    let manual_input = code_or_redirect
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(input) = manual_input {
        let forwarded_rx = {
            let mut guard = state.pending_oauth.lock().await;
            let pending = guard
                .as_mut()
                .ok_or_else(|| "No OAuth account flow is currently pending.".to_string())?;
            if let Some(tx) = pending.manual_tx.take() {
                let (res_tx, res_rx) = oneshot::channel();
                if tx.send((input.clone(), res_tx)).is_ok() {
                    Some(res_rx)
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(res_rx) = forwarded_rx {
            return res_rx
                .await
                .map_err(|_| "OAuth completion cancelled before manual code resolved.".to_string())?;
        }

        let pending = {
            let mut guard = state.pending_oauth.lock().await;
            guard
                .take()
                .ok_or_else(|| "No OAuth account flow is currently pending.".to_string())?
        };
        pending.task.abort();
        let (auth_code, returned_state) = parse_oauth_callback_input(&input)?;
        if let Some(st) = returned_state {
            if st != pending.state {
                return Err("OAuth state mismatch — rejecting callback for security.".to_string());
            }
        }
        return finish_oauth_add_account(
            state,
            &pending.client,
            &pending.code_verifier,
            &pending.redirect_uri,
            &auth_code,
        )
        .await;
    }

    let (expected_state, code_verifier, redirect_uri, client, rx, manual_rx) = {
        let mut guard = state.pending_oauth.lock().await;
        let pending = guard
            .as_mut()
            .ok_or_else(|| "No OAuth account flow is currently pending.".to_string())?;
        let rx = pending
            .rx
            .take()
            .ok_or_else(|| "OAuth callback channel unavailable.".to_string())?;
        let (m_tx, m_rx) = oneshot::channel();
        pending.manual_tx = Some(m_tx);
        (
            pending.state.clone(),
            pending.code_verifier.clone(),
            pending.redirect_uri.clone(),
            pending.client.clone(),
            rx,
            m_rx,
        )
    };

    let timeout_secs = oauth_callback_timeout_secs();
    tokio::select! {
        loopback_res = tokio::time::timeout(Duration::from_secs(timeout_secs), rx) => {
            {
                let mut guard = state.pending_oauth.lock().await;
                if let Some(pending) = guard.take() {
                    pending.task.abort();
                }
            }
            let inner = loopback_res
                .map_err(|_| {
                    format!("Timed out after {timeout_secs}s waiting for OAuth browser callback.")
                })?
                .map_err(|_| {
                    "OAuth callback listener closed before receiving authorization code.".to_string()
                })?;
            let (auth_code, returned_state) = inner?;
            match returned_state {
                Some(st) if st == expected_state => {}
                Some(_) => {
                    return Err("OAuth state mismatch — rejecting callback for security.".to_string());
                }
                None => {
                    return Err("OAuth loopback callback did not include expected `state` parameter.".to_string());
                }
            }
            finish_oauth_add_account(state, &client, &code_verifier, &redirect_uri, &auth_code).await
        }
        manual_msg = manual_rx => {
            {
                let mut guard = state.pending_oauth.lock().await;
                if let Some(pending) = guard.take() {
                    pending.task.abort();
                }
            }
            let Ok((input, res_tx)) = manual_msg else {
                return Err("OAuth sign-in cancelled.".to_string());
            };
            let result = match parse_oauth_callback_input(&input) {
                Ok((_auth_code, Some(st))) if st != expected_state => {
                    Err("OAuth state mismatch — rejecting callback for security.".to_string())
                }
                Ok((auth_code, _)) => {
                    finish_oauth_add_account(state, &client, &code_verifier, &redirect_uri, &auth_code).await
                }
                Err(e) => Err(e),
            };
            let _ = res_tx.send(result.clone());
            result
        }
    }
}

#[derive(Debug, Deserialize)]
struct CliStoredTokenJson {
    #[serde(default, alias = "access_token")]
    token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_uri: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    expiry: Option<String>,
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    universe_domain: Option<String>,
}

async fn read_cli_token_raw() -> Result<String, String> {
    if let Ok(override_path) = std::env::var("COLAB_CLI_TOKEN_PATH") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return std::fs::read_to_string(trimmed).map_err(|e| {
                format!("Failed to read Colab CLI token at {trimmed}: {e}")
            });
        }
    }

    // Try installed `colab` Python keyring with bounded timeout so a locked keyring cannot hang UI.
    if let Some(bin) = colab::resolve_colab_bin() {
        if let Ok(content) = std::fs::read_to_string(&bin) {
            if let Some(shebang) = content.lines().next().and_then(|l| l.strip_prefix("#!")) {
                if let Some((exe, extra_args)) = python_command_from_shebang(shebang) {
                    let mut args = extra_args;
                    args.push("-c".to_string());
                    args.push("import keyring; val = keyring.get_password('google-colab-cli', 'oauth_token'); print(val or '')".to_string());
                    if let Some(s) =
                        run_command_stdout_with_timeout(&exe, &args, CLI_HELPER_TIMEOUT_SECS).await
                    {
                        return Ok(s);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(s) = run_command_stdout_with_timeout(
        "secret-tool",
        &[
            "lookup".to_string(),
            "service".to_string(),
            "google-colab-cli".to_string(),
            "username".to_string(),
            "oauth_token".to_string(),
        ],
        CLI_HELPER_TIMEOUT_SECS,
    )
    .await
    {
        return Ok(s);
    }

    #[cfg(target_os = "macos")]
    if let Some(s) = run_command_stdout_with_timeout(
        "security",
        &[
            "find-generic-password".to_string(),
            "-s".to_string(),
            "google-colab-cli".to_string(),
            "-a".to_string(),
            "oauth_token".to_string(),
            "-w".to_string(),
        ],
        CLI_HELPER_TIMEOUT_SECS,
    )
    .await
    {
        return Ok(s);
    }

    if let Some(cfg_dir) = dirs::config_dir() {
        let candidate = cfg_dir.join("colab-cli").join("token.json");
        if candidate.is_file() {
            if let Ok(s) = std::fs::read_to_string(&candidate) {
                if !s.trim().is_empty() {
                    return Ok(s);
                }
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let candidate = home.join(".config").join("colab-cli").join("token.json");
        if candidate.is_file() {
            if let Ok(s) = std::fs::read_to_string(&candidate) {
                if !s.trim().is_empty() {
                    return Ok(s);
                }
            }
        }
    }

    Err("No existing google-colab-cli OAuth token found in keyring or ~/.config/colab-cli/token.json.".to_string())
}

pub async fn import_cli_account(state: &Arc<AppState>) -> Result<ColabAccountSummary, String> {
    let raw = read_cli_token_raw().await?;
    let parsed: CliStoredTokenJson = serde_json::from_str(&raw)
        .map_err(|e| format!("Corrupted google-colab-cli token JSON: {e}"))?;

    let refresh_token = parsed
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "google-colab-cli token is missing `refresh_token`.".to_string())?
        .to_string();

    let store_root = {
        let guard = state.accounts.read().await;
        guard.root_dir().map(|p| p.to_path_buf())
    };
    let fallback_client = resolve_oauth_client_config(store_root.as_deref()).await.ok();

    let client_id = parsed
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| fallback_client.as_ref().map(|c| c.client_id.clone()))
        .ok_or_else(|| "Imported CLI token is missing `client_id` and no OAuth client config was found.".to_string())?;

    let client_secret = parsed
        .client_secret
        .as_deref()
        .map(str::trim)
        .map(str::to_string)
        .or_else(|| fallback_client.as_ref().map(|c| c.client_secret.clone()))
        .unwrap_or_default();

    let token_uri = parsed
        .token_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| fallback_client.as_ref().map(|c| c.token_uri.clone()))
        .unwrap_or_else(|| DEFAULT_OAUTH_TOKEN_URL.to_string());

    let mut creds = AuthorizedUserCredentials {
        cred_type: default_authorized_user_type(),
        client_id,
        client_secret,
        refresh_token,
        token: parsed.token.filter(|s| !s.trim().is_empty()),
        token_uri: Some(token_uri),
        scopes: parsed.scopes,
        expiry: parsed.expiry,
        account: parsed.account.filter(|s| !s.trim().is_empty()),
        universe_domain: parsed
            .universe_domain
            .or_else(|| Some("googleapis.com".to_string())),
    };

    let refreshed = refresh_oauth_access_token(&state.http_client, &creds).await?;
    let access_token = refreshed.access_token;
    let expires_at = Utc::now() + ChronoDuration::seconds(refreshed.expires_in.unwrap_or(3600));
    creds.token = Some(access_token.clone());
    creds.expiry = Some(expires_at.to_rfc3339());
    if let Some(new_rt) = refreshed.refresh_token.filter(|s| !s.trim().is_empty()) {
        creds.refresh_token = new_rt;
    }

    let (email, name) = fetch_userinfo(&state.http_client, &access_token).await?;
    creds.account = Some(email.clone());

    let account_id = {
        let guard = state.accounts.read().await;
        guard
            .accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&email))
            .map(|a| a.id.clone())
            .unwrap_or_else(|| generate_account_id(&email))
    };

    {
        let guard = state.accounts.read().await;
        if guard.root_dir().is_some() {
            guard.write_authorized_user(&account_id, &creds)?;
            guard.ensure_sessions_file(&account_id)?;
        }
    }

    {
        let mut cache = state.account_token_cache.lock().await;
        cache.insert(
            account_id.clone(),
            CachedAccessToken {
                access_token,
                expires_at,
            },
        );
    }

    let record = AccountRecord {
        id: account_id.clone(),
        email: email.clone(),
        label: name.unwrap_or_else(|| email.clone()),
        added_at: Utc::now().to_rfc3339(),
        reauth_required: false,
        last_usage: None,
    };

    let summary = state.upsert_account_record(record, false).await?;
    state
        .push_log(
            None,
            LogLevel::Info,
            format!("Imported CLI account `{}`", summary.id),
        )
        .await;

    let _ = refresh_account_usage(state, &summary.id).await;
    Ok(state
        .list_account_summaries()
        .await
        .into_iter()
        .find(|a| a.id == summary.id)
        .unwrap_or(summary))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CcuInfoResponse {
    #[serde(default)]
    pub current_balance: Option<f64>,
    #[serde(default)]
    pub consumption_rate_hourly: Option<f64>,
    #[serde(default)]
    pub assignments_count: Option<u32>,
}

pub fn strip_xssi_prefix(body: &str) -> &str {
    let trimmed = body.trim_start();
    if let Some(rest) = trimmed.strip_prefix(")]}'") {
        rest.trim_start()
    } else {
        trimmed
    }
}

pub async fn ensure_valid_access_token(
    state: &Arc<AppState>,
    account_id: &str,
    force_refresh: bool,
) -> Result<String, String> {
    let now = Utc::now();
    if !force_refresh {
        let cache = state.account_token_cache.lock().await;
        if let Some(entry) = cache.get(account_id) {
            if entry.expires_at > now + ChronoDuration::seconds(60) {
                return Ok(entry.access_token.clone());
            }
        }
    }

    let mut creds = {
        let guard = state.accounts.read().await;
        guard.read_authorized_user(account_id)?
    };

    if !force_refresh {
        if let (Some(tok), Some(exp_str)) = (&creds.token, &creds.expiry) {
            if !tok.trim().is_empty() {
                if let Ok(exp) = DateTime::parse_from_rfc3339(exp_str) {
                    let exp_utc = exp.with_timezone(&Utc);
                    if exp_utc > now + ChronoDuration::seconds(60) {
                        let mut cache = state.account_token_cache.lock().await;
                        cache.insert(
                            account_id.to_string(),
                            CachedAccessToken {
                                access_token: tok.clone(),
                                expires_at: exp_utc,
                            },
                        );
                        return Ok(tok.clone());
                    }
                }
            }
        }
    }

    let refreshed = match refresh_oauth_access_token(&state.http_client, &creds).await {
        Ok(r) => {
            state.set_account_reauth_required(account_id, false).await;
            r
        }
        Err(err) => {
            if is_reauth_error(&err) {
                state.set_account_reauth_required(account_id, true).await;
            }
            return Err(err);
        }
    };
    let access_token = refreshed.access_token;
    let expires_at = Utc::now() + ChronoDuration::seconds(refreshed.expires_in.unwrap_or(3600));
    creds.token = Some(access_token.clone());
    creds.expiry = Some(expires_at.to_rfc3339());
    if let Some(new_rt) = refreshed.refresh_token.filter(|s| !s.trim().is_empty()) {
        creds.refresh_token = new_rt;
    }

    {
        let guard = state.accounts.read().await;
        if guard.root_dir().is_some() {
            let _ = guard.write_authorized_user(account_id, &creds);
        }
    }

    {
        let mut cache = state.account_token_cache.lock().await;
        cache.insert(
            account_id.to_string(),
            CachedAccessToken {
                access_token: access_token.clone(),
                expires_at,
            },
        );
    }

    Ok(access_token)
}

async fn fetch_ccu_info_for_account(
    state: &Arc<AppState>,
    account_id: &str,
) -> Result<(CcuInfoResponse, String), String> {
    let url = format!("{}/tun/m/ccu-info?authuser=0", colab_api_base_url());
    let mut token = ensure_valid_access_token(state, account_id, false).await?;

    for attempt in 0..2 {
        let resp = state
            .http_client
            .get(&url)
            .timeout(Duration::from_secs(15))
            .bearer_auth(&token)
            .header("Accept", "application/json")
            .header("X-Colab-Client-Agent", "colab-cli")
            .send()
            .await
            .map_err(|e| format!("Failed to reach Colab /tun/m/ccu-info: {e}"))?;

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();

        if status == reqwest::StatusCode::UNAUTHORIZED && attempt == 0 {
            token = ensure_valid_access_token(state, account_id, true).await?;
            continue;
        }
        if !status.is_success() {
            return Err(format!(
                "Colab /tun/m/ccu-info returned HTTP {status}: {}",
                body.trim()
            ));
        }

        let stripped = strip_xssi_prefix(&body);
        let parsed = serde_json::from_str::<CcuInfoResponse>(stripped)
            .map_err(|e| format!("Failed to parse /tun/m/ccu-info JSON: {e}"))?;
        return Ok((parsed, stripped.to_string()));
    }

    Err("Colab /tun/m/ccu-info failed after token refresh retry".to_string())
}

pub fn is_reauth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("invalid_grant")
        || lower.contains("unauthorized_client")
        || lower.contains("invalid_token")
        || lower.contains("revoked")
        || lower.contains("401")
}

async fn refresh_account_usage_unlocked(
    state: &Arc<AppState>,
    account_id: &str,
) -> Result<UsageSnapshot, String> {
    let is_active = state.active_account_id().await.as_deref() == Some(account_id);
    let (ccu, raw_json) = match fetch_ccu_info_for_account(state, account_id).await {
        Ok(res) => res,
        Err(err) => {
            if is_reauth_error(&err) || colab::is_usage_auth_error(&err) {
                state.set_account_reauth_required(account_id, true).await;
                if is_active {
                    state.set_cli_authenticated(Some(false)).await;
                }
            }
            return Err(err);
        }
    };

    state.set_account_reauth_required(account_id, false).await;
    if is_active {
        state.set_cli_authenticated(Some(true)).await;
    }

    let snapshot = state
        .record_usage_sample_for_account(
            Some(account_id),
            ccu.current_balance,
            ccu.consumption_rate_hourly,
            ccu.assignments_count.unwrap_or(0),
            raw_json,
        )
        .await;

    {
        let guard = state.accounts.read().await;
        if guard.root_dir().is_some() {
            let _ = guard.save();
        }
    }

    Ok(snapshot)
}

pub async fn refresh_account_usage(
    state: &Arc<AppState>,
    account_id: &str,
) -> Result<UsageSnapshot, String> {
    let _refresh_guard = state.usage_refresh_lock.lock().await;
    refresh_account_usage_unlocked(state, account_id).await
}

pub async fn refresh_all_accounts_usage(
    state: &Arc<AppState>,
) -> Result<Vec<ColabAccountSummary>, String> {
    let _refresh_guard = state.usage_refresh_lock.lock().await;
    let account_ids: Vec<String> = {
        let guard = state.accounts.read().await;
        guard.accounts.iter().map(|a| a.id.clone()).collect()
    };

    if account_ids.is_empty() {
        return Ok(Vec::new());
    }

    const REFRESH_CONCURRENCY: usize = 4;
    let results: Vec<(String, Result<UsageSnapshot, String>)> = stream::iter(account_ids)
        .map(|id| async move {
            let res = refresh_account_usage_unlocked(state, &id).await;
            (id, res)
        })
        .buffer_unordered(REFRESH_CONCURRENCY)
        .collect()
        .await;

    let mut successes = 0usize;
    let mut first_err: Option<String> = None;
    for (id, res) in results {
        match res {
            Ok(_) => successes += 1,
            Err(e) => {
                state
                    .push_log(
                        None,
                        LogLevel::Debug,
                        format!("CU poll failed for account `{id}`: {e}"),
                    )
                    .await;
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    if successes == 0 {
        if let Some(err) = first_err {
            return Err(err);
        }
    }

    Ok(state.list_account_summaries().await)
}

pub async fn list_accounts(state: &Arc<AppState>) -> Vec<ColabAccountSummary> {
    state.list_account_summaries().await
}

pub async fn remove_account(state: &Arc<AppState>, account_id: String) -> Result<(), String> {
    let _switch_guard = state.switch_account_lock.lock().await;
    let (_new_active, dir_to_remove) = state.remove_account_state(&account_id).await?;
    if let Some(dir) = dir_to_remove {
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    state
        .push_log(
            None,
            LogLevel::Info,
            format!("Removed Colab account `{account_id}`"),
        )
        .await;
    Ok(())
}

pub async fn switch_account(state: &Arc<AppState>, account_id: String) -> Result<(), String> {
    let _switch_guard = state.switch_account_lock.lock().await;
    let summary = state.switch_active_account_state(&account_id).await?;
    state
        .push_log(
            None,
            LogLevel::Info,
            format!("Switched active Colab account to `{}`", summary.id),
        )
        .await;
    Ok(())
}

#[cfg(test)]
pub(crate) static ACCOUNTS_TEST_ENV_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServiceId;
    use crate::state::{DriveStatus, ServiceStatus};
    use axum::extract::Form;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    struct EnvVarGuard {
        saved: Vec<(String, Option<std::ffi::OsString>)>,
    }

    impl EnvVarGuard {
        fn set(vars: &[(&str, Option<&str>)]) -> Self {
            let mut saved = Vec::with_capacity(vars.len());
            for (k, v) in vars {
                saved.push(((*k).to_string(), std::env::var_os(k)));
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
            Self { saved }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            for (k, prev) in self.saved.drain(..).rev() {
                match prev {
                    Some(v) => std::env::set_var(&k, v),
                    None => std::env::remove_var(&k),
                }
            }
        }
    }

    fn make_temp_root(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn oauth_pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_challenge_s256(verifier), expected_challenge);

        let random_verifier = generate_pkce_verifier();
        assert_eq!(random_verifier.len(), 43);
    }

    #[test]
    fn accounts_store_persistence_and_unix_0600_permissions() {
        let root = make_temp_root("colab-accts-store");
        let mut store = AccountsStore::load_from_dir(root.clone());
        assert!(store.accounts.is_empty());
        assert_eq!(store.active_account_id, None);

        store.accounts.push(AccountRecord {
            id: "acc_1".to_string(),
            email: "alice@example.com".to_string(),
            label: "Alice".to_string(),
            added_at: "2026-11-28T00:00:00Z".to_string(),
            last_usage: None,
            ..Default::default()
        });
        store.active_account_id = Some("acc_1".to_string());
        store.save().unwrap();

        let creds = AuthorizedUserCredentials {
            cred_type: "authorized_user".to_string(),
            client_id: "cid-1".to_string(),
            client_secret: "csec-1".to_string(),
            refresh_token: "mock-refresh-1".to_string(),
            token: None,
            token_uri: None,
            scopes: None,
            expiry: None,
            account: Some("alice@example.com".to_string()),
            universe_domain: None,
        };
        let auth_path = store.write_authorized_user("acc_1", &creds).unwrap();
        let sess_path = store.ensure_sessions_file("acc_1").unwrap();

        assert_eq!(std::fs::read_to_string(&sess_path).unwrap(), "{}");
        let auth_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&auth_path).unwrap()).unwrap();
        assert_eq!(auth_json["type"], "authorized_user");
        assert_eq!(auth_json["client_id"], "cid-1");
        assert_eq!(auth_json["client_secret"], "csec-1");
        assert_eq!(auth_json["refresh_token"], "mock-refresh-1");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let acct_json_mode = std::fs::metadata(root.join("accounts.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let auth_mode = std::fs::metadata(&auth_path).unwrap().permissions().mode() & 0o777;
            let sess_mode = std::fs::metadata(&sess_path).unwrap().permissions().mode() & 0o777;
            let dir_mode = std::fs::metadata(root.join("accounts").join("acc_1"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(acct_json_mode, 0o600);
            assert_eq!(auth_mode, 0o600);
            assert_eq!(sess_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
        }

        // Reloading preserves data and does not overwrite existing sessions.json (e.g., preseeded "[]")
        std::fs::write(&sess_path, "[]").unwrap();
        let reloaded = AccountsStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_account_id.as_deref(), Some("acc_1"));
        assert_eq!(reloaded.accounts.len(), 1);
        let ctx = reloaded.account_context("acc_1").unwrap();
        assert_eq!(std::fs::read_to_string(ctx.sessions_path).unwrap(), "[]");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn authorized_user_deserializes_with_and_without_type_field() {
        let root = make_temp_root("colab-accts-preseed");
        std::fs::write(
            root.join("accounts.json"),
            r#"{"active_account_id":"acc_p","accounts":[{"id":"acc_p","email":"pre@example.com","label":"P","added_at":"2026-11-28T00:00:00Z"}]}"#,
        )
        .unwrap();
        let acct_dir = root.join("accounts").join("acc_p");
        std::fs::create_dir_all(&acct_dir).unwrap();
        std::fs::write(
            acct_dir.join("authorized_user.json"),
            r#"{"refresh_token":"ref_p","client_id":"cid","client_secret":"csec"}"#,
        )
        .unwrap();

        let store = AccountsStore::load_from_dir(root.clone());
        let creds = store.read_authorized_user("acc_p").unwrap();
        assert_eq!(creds.cred_type, "authorized_user");
        assert_eq!(creds.refresh_token, "ref_p");
        let ctx = store.account_context("acc_p").unwrap();
        assert!(ctx.sessions_path.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn remove_account_reconciles_active_fallback_and_last_removal() {
        let root = make_temp_root("colab-accts-remove");
        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_a".to_string(),
                    email: "a@example.com".to_string(),
                    label: "A".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();
        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_b".to_string(),
                    email: "b@example.com".to_string(),
                    label: "B".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();

        {
            let guard = state.accounts.read().await;
            guard.ensure_sessions_file("acc_a").unwrap();
            guard.ensure_sessions_file("acc_b").unwrap();
        }

        // Nonexistent ID returns Err
        assert!(remove_account(&state, "missing".to_string()).await.is_err());

        // Removing active acc_a falls back to acc_b and removes directory
        remove_account(&state, "acc_a".to_string()).await.unwrap();
        assert_eq!(state.active_account_id().await.as_deref(), Some("acc_b"));
        assert!(!root.join("accounts").join("acc_a").exists());

        // Removing last remaining account sets active_account_id to None
        remove_account(&state, "acc_b".to_string()).await.unwrap();
        assert_eq!(state.active_account_id().await, None);
        assert!(list_accounts(&state).await.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn switch_account_updates_active_reconciles_state_and_guards_vms() {
        let root = make_temp_root("colab-accts-switch");
        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_a".to_string(),
                    email: "a@example.com".to_string(),
                    label: "A".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();
        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_b".to_string(),
                    email: "b@example.com".to_string(),
                    label: "B".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();

        state
            .record_usage_sample_for_account(Some("acc_a"), Some(250.0), Some(1.5), 1, "a".into())
            .await;
        state
            .record_usage_sample_for_account(Some("acc_b"), Some(45.0), Some(0.0), 0, "b".into())
            .await;

        // Nonexistent ID fails
        assert!(switch_account(&state, "nope".to_string()).await.is_err());

        // Guard rejects switching away while a service is Running or Starting
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Running;
        }
        assert!(switch_account(&state, "acc_b".to_string()).await.is_err());
        assert!(remove_account(&state, "acc_a".to_string()).await.is_err());
        // Removing inactive account succeeds even while service runs on active
        // Switching to same active ID is a no-op Ok(())
        assert!(switch_account(&state, "acc_a".to_string()).await.is_ok());

        // Stop QwenVl, leave Flux in Error, set Drive Mounted -> switch succeeds and reconciles
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Sleeping;
            svcs.get_mut(&ServiceId::Flux).unwrap().status = ServiceStatus::Error;
            svcs.get_mut(&ServiceId::Flux).unwrap().error_message = Some("old acct err".into());
        }
        state
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        state.set_cli_authenticated(Some(true)).await;

        switch_account(&state, "acc_b".to_string()).await.unwrap();
        assert_eq!(state.active_account_id().await.as_deref(), Some("acc_b"));
        assert_eq!(state.get_drive_state().await.drive_status, DriveStatus::Disabled);
        assert_eq!(state.cli_authenticated().await, None);
        {
            let svcs = state.services.read().await;
            assert_eq!(svcs[&ServiceId::Flux].status, ServiceStatus::Sleeping);
            assert_eq!(svcs[&ServiceId::Flux].error_message, None);
        }
        let active_usage = state.usage.read().await.clone();
        assert_eq!(active_usage.account_id.as_deref(), Some("acc_b"));
        assert_eq!(active_usage.balance_cu, Some(45.0));

        // When use_drive_cache is true, switching accounts resets Drive to Configured (not Disabled)
        {
            let mut cfg = state.config.write().await;
            cfg.use_drive_cache = true;
        }
        state
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        switch_account(&state, "acc_a".to_string()).await.unwrap();
        assert_eq!(
            state.get_drive_state().await.drive_status,
            DriveStatus::Configured
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[derive(Clone)]
    struct MockOAuthBackend {
        balance_cu: Arc<StdMutex<f64>>,
        require_refresh_once: Arc<StdMutex<bool>>,
    }

    #[tokio::test]
    async fn oauth2_loopback_manual_ccu_xssi_401_and_import_roundtrips() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-accts-oauth");

        let backend = MockOAuthBackend {
            balance_cu: Arc::new(StdMutex::new(100.0)),
            require_refresh_once: Arc::new(StdMutex::new(true)),
        };

        let b_token = backend.clone();
        let b_userinfo = backend.clone();
        let b_ccu = backend.clone();

        let app = Router::new()
            .route(
                "/token",
                post(move |Form(params): Form<HashMap<String, String>>| {
                    let _ = &b_token;
                    async move {
                        let grant = params.get("grant_type").map(String::as_str).unwrap_or("");
                        if grant == "authorization_code" {
                            let code = params.get("code").map(String::as_str).unwrap_or("");
                            if code == "bad_code" {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant", "error_description": "bad code"})),
                                )
                                    .into_response();
                            }
                            let tok = if code == "code_alice" { "mock-at-alice-1" } else { "mock-at-bob-1" };
                            let rt = if code == "code_alice" { "mock-rt-alice" } else { "mock-rt-bob" };
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": tok,
                                    "refresh_token": rt,
                                    "expires_in": 3600,
                                    "token_type": "Bearer"
                                })),
                            )
                                .into_response();
                        }
                        if grant == "refresh_token" {
                            let rt = params.get("refresh_token").map(String::as_str).unwrap_or("");
                            if rt == "mock-rt-alice" {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token": "mock-at-alice-refreshed",
                                        "expires_in": 3600,
                                        "token_type": "Bearer"
                                    })),
                                )
                                    .into_response();
                            }
                            if rt == "mock-rt-cli" {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token": "mock-at-cli-refreshed",
                                        "expires_in": 3600,
                                        "token_type": "Bearer"
                                    })),
                                )
                                    .into_response();
                            }
                        }
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "invalid_grant"})),
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/userinfo",
                get(move |headers: HeaderMap| {
                    let _ = &b_userinfo;
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth.contains("mock-at-alice") {
                            (
                                StatusCode::OK,
                                Json(json!({"email": "alice@example.com", "name": "Alice"})),
                            )
                                .into_response()
                        } else if auth.contains("mock-at-bob") {
                            (
                                StatusCode::OK,
                                Json(json!({"email": "bob@example.com", "name": "Bob"})),
                            )
                                .into_response()
                        } else if auth.contains("mock-at-cli") {
                            (
                                StatusCode::OK,
                                Json(json!({"email": "cli@example.com", "name": "CLI User"})),
                            )
                                .into_response()
                        } else {
                            (StatusCode::UNAUTHORIZED, Json(json!({"error": "invalid_token"})))
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/tun/m/ccu-info",
                get(move |headers: HeaderMap| {
                    let b = b_ccu.clone();
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth.contains("mock-at-alice-1") {
                            let mut once = b.require_refresh_once.lock().unwrap();
                            if *once {
                                *once = false;
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    Json(json!({"error": "expired"})),
                                )
                                    .into_response();
                            }
                        }
                        let bal = *b.balance_cu.lock().unwrap();
                        let payload = format!(
                            ")]}}'\n{{\"currentBalance\":{bal},\"consumptionRateHourly\":1.96,\"assignmentsCount\":1}}"
                        );
                        (StatusCode::OK, payload).into_response()
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let tok_url = format!("{base}/token");
        let ui_url = format!("{base}/userinfo");
        let auth_url = format!("{base}/auth");
        let cli_tok_file = root.join("legacy_cli_token.json");
        std::fs::write(
            &cli_tok_file,
            r#"{"token":"mock-at-stale","refresh_token":"mock-rt-cli","client_id":"cid","client_secret":"csec"}"#,
        )
        .unwrap();

        let _vars = EnvVarGuard::set(&[
            ("COLAB_OAUTH_CLIENT_ID", Some("test-cid")),
            ("COLAB_OAUTH_CLIENT_SECRET", Some("test-csec")),
            ("OAUTH_AUTH_URL", Some(&auth_url)),
            ("OAUTH_TOKEN_URL", Some(&tok_url)),
            ("OAUTH_USERINFO_URL", Some(&ui_url)),
            ("COLAB_API_BASE_URL", Some(&base)),
            ("COLAB_CLI_TOKEN_PATH", Some(cli_tok_file.to_str().unwrap())),
        ]);

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        // 1. Automatic loopback callback flow (Alice) -> first account becomes active
        let pending1 = start_add_account(&state).await.unwrap();
        assert!(pending1.auth_url.contains("code_challenge_method=S256"));
        let cb_url = format!(
            "{}/?code=code_alice&state={}",
            pending1.redirect_uri, pending1.state
        );
        let client = reqwest::Client::new();
        let cb_fut = client.get(&cb_url).send();
        let complete_fut = complete_add_account(&state, None);
        let (cb_res, acct1) = tokio::join!(cb_fut, complete_fut);
        assert!(cb_res.unwrap().status().is_success());
        let acct1 = acct1.unwrap();
        assert_eq!(acct1.email, "alice@example.com");
        assert!(acct1.is_active);
        // XSSI prefix stripped + 401 triggered refresh retry to mock-at-alice-refreshed
        assert_eq!(acct1.usage.as_ref().unwrap().balance_cu, Some(100.0));

        // 2. State mismatch rejection
        let pending_bad = start_add_account(&state).await.unwrap();
        let mismatch_err = complete_add_account(
            &state,
            Some(format!(
                "{}/?code=code_bob&state=wrong-state-{}",
                pending_bad.redirect_uri, pending_bad.state
            )),
        )
        .await
        .unwrap_err();
        assert!(mismatch_err.contains("mismatch"));

        // 3. Manual code fallback (Bob) -> second account does NOT steal active_account_id
        let _pending2 = start_add_account(&state).await.unwrap();
        let acct2 = complete_add_account(&state, Some("code_bob".to_string()))
            .await
            .unwrap();
        assert_eq!(acct2.email, "bob@example.com");
        assert!(!acct2.is_active);
        assert_eq!(
            state.active_account_id().await.as_deref(),
            Some(acct1.id.as_str())
        );

        // 4. Import CLI token (injects "type": "authorized_user")
        let acct3 = import_cli_account(&state).await.unwrap();
        assert_eq!(acct3.email, "cli@example.com");
        let auth_raw =
            std::fs::read_to_string(root.join("accounts").join(&acct3.id).join("authorized_user.json"))
                .unwrap();
        let auth_val: serde_json::Value = serde_json::from_str(&auth_raw).unwrap();
        assert_eq!(auth_val["type"], "authorized_user");

        // Corrupted CLI token returns Err cleanly
        std::fs::write(&cli_tok_file, "{not valid json").unwrap();
        assert!(import_cli_account(&state).await.is_err());

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shebang_handles_env_python3_and_direct_paths() {
        assert_eq!(
            python_command_from_shebang("/usr/bin/env python3"),
            Some(("/usr/bin/env".to_string(), vec!["python3".to_string()]))
        );
        assert_eq!(
            python_command_from_shebang(" /opt/venv/bin/python3 "),
            Some(("/opt/venv/bin/python3".to_string(), Vec::new()))
        );
        assert_eq!(python_command_from_shebang("   "), None);
    }

    #[tokio::test]
    async fn complete_add_account_manual_supersedes_active_loopback_and_cancel_aborts() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-oauth-race");

        let app = Router::new()
            .route(
                "/token",
                post(|| async move {
                    Json(json!({
                        "access_token": "mock-at-race",
                        "refresh_token": "mock-rt-race",
                        "expires_in": 3600
                    }))
                }),
            )
            .route(
                "/userinfo",
                get(|| async move {
                    Json(json!({ "email": "race@example.com", "name": "Race User" }))
                }),
            )
            .route(
                "/tun/m/ccu-info",
                get(|| async move {
                    ")]}\'\n{\"currentBalance\":50.0,\"consumptionRateHourly\":0.5,\"assignmentsCount\":0}"
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let tok_url = format!("{base}/token");
        let ui_url = format!("{base}/userinfo");
        let auth_url = format!("{base}/auth");
        let _vars = EnvVarGuard::set(&[
            ("COLAB_OAUTH_CLIENT_ID", Some("test-cid")),
            ("COLAB_OAUTH_CLIENT_SECRET", Some("test-csec")),
            ("OAUTH_AUTH_URL", Some(&auth_url)),
            ("OAUTH_TOKEN_URL", Some(&tok_url)),
            ("OAUTH_USERINFO_URL", Some(&ui_url)),
            ("COLAB_API_BASE_URL", Some(&base)),
        ]);

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        // 1. Start OAuth & begin waiting on loopback, then submit manual code concurrently.
        let _pending1 = start_add_account(&state).await.unwrap();
        let state_loop = Arc::clone(&state);
        let loopback_handle = tokio::spawn(async move { complete_add_account(&state_loop, None).await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        let manual_res = complete_add_account(&state, Some("code_race".to_string())).await;
        let loop_res = loopback_handle.await.unwrap();
        assert_eq!(manual_res.unwrap().email, "race@example.com");
        assert_eq!(loop_res.unwrap().email, "race@example.com");

        // 2. Start OAuth & begin waiting on loopback, then cancel_add_account aborts immediately.
        let _pending2 = start_add_account(&state).await.unwrap();
        let state_cancel = Arc::clone(&state);
        let cancel_handle = tokio::spawn(async move { complete_add_account(&state_cancel, None).await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_add_account(&state).await;
        let cancelled = tokio::time::timeout(Duration::from_secs(2), cancel_handle)
            .await
            .expect("cancel must wake waiting loopback immediately")
            .unwrap();
        assert!(cancelled.is_err());

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn refresh_all_accounts_usage_marks_reauth_required_on_invalid_grant_and_runs_concurrently() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-reauth-parallel");

        let app = Router::new()
            .route(
                "/token",
                post(|Form(params): Form<HashMap<String, String>>| async move {
                    if params.get("refresh_token").map(String::as_str) == Some("rt-revoked") {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "invalid_grant", "error_description": "Token expired or revoked"})),
                        )
                            .into_response();
                    }
                    Json(json!({
                        "access_token": "at-ok",
                        "expires_in": 3600
                    }))
                    .into_response()
                }),
            )
            .route(
                "/tun/m/ccu-info",
                get(|| async move {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    ")]}\'\n{\"currentBalance\":42.0,\"consumptionRateHourly\":0.0,\"assignmentsCount\":0}"
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let tok_url = format!("{base}/token");
        let _vars = EnvVarGuard::set(&[
            ("OAUTH_TOKEN_URL", Some(&tok_url)),
            ("COLAB_API_BASE_URL", Some(&base)),
        ]);

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        for (id, rt) in [("acc_ok1", "rt-ok-1"), ("acc_ok2", "rt-ok-2"), ("acc_bad", "rt-revoked")] {
            state
                .upsert_account_record(
                    AccountRecord {
                        id: id.to_string(),
                        email: format!("{id}@example.com"),
                        label: id.to_string(),
                        added_at: "2026-12-09T00:00:00Z".to_string(),
                        ..Default::default()
                    },
                    id == "acc_ok1",
                )
                .await
                .unwrap();
            let guard = state.accounts.read().await;
            guard
                .write_authorized_user(
                    id,
                    &AuthorizedUserCredentials {
                        cred_type: "authorized_user".into(),
                        client_id: "cid".into(),
                        client_secret: "csec".into(),
                        refresh_token: rt.into(),
                        token: None,
                        token_uri: Some(tok_url.clone()),
                        scopes: None,
                        expiry: None,
                        account: Some(format!("{id}@example.com")),
                        universe_domain: None,
                    },
                )
                .unwrap();
        }

        let summaries = refresh_all_accounts_usage(&state).await.unwrap();
        let bad = summaries.iter().find(|a| a.id == "acc_bad").unwrap();
        let ok1 = summaries.iter().find(|a| a.id == "acc_ok1").unwrap();
        assert!(bad.reauth_required, "revoked token must flag reauth_required");
        assert!(!ok1.reauth_required);
        assert_eq!(ok1.usage.as_ref().and_then(|u| u.balance_cu), Some(42.0));

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_from_dir_quarantines_corrupt_accounts_json_and_writes_atomically() {
        let root = make_temp_root("colab-accts-corrupt");
        let accts_path = root.join("accounts.json");
        std::fs::write(&accts_path, "{broken accounts json").unwrap();

        let store = AccountsStore::load_from_dir(root.clone());
        assert!(store.accounts.is_empty());

        let quarantined: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("accounts.json.corrupt."))
            .collect();
        assert_eq!(
            quarantined.len(),
            1,
            "corrupt accounts.json must be quarantined before falling back"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
