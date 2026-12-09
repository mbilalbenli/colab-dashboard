use super::oauth::{
    fetch_userinfo, generate_account_id, load_oauth_client_config_file,
    parse_oauth_client_config_str, refresh_oauth_access_token, resolve_oauth_client_config,
    OAuthClientConfig,
};
use super::store::{AccountRecord, AuthorizedUserCredentials, CachedAccessToken};
use super::usage::refresh_account_usage;
use super::{default_authorized_user_type, DEFAULT_OAUTH_TOKEN_URL};
use crate::colab;
use crate::state::{AppState, ColabAccountSummary, LogLevel};
use chrono::{Duration as ChronoDuration, Utc};
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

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

pub(crate) async fn find_installed_colab_cli_oauth_config() -> Option<OAuthClientConfig> {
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
