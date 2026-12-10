use super::colab_api_base_url;
use super::oauth::refresh_oauth_access_token;
use super::store::CachedAccessToken;
use crate::colab;
use crate::state::{AppState, ColabAccountSummary, LogLevel, UsageSnapshot};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::stream::{self, StreamExt};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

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
            if !is_transient_account_error(&err) && is_reauth_error(&err) {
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

/// Extracts the HTTP status code from our own error strings
/// (`... HTTP 503 Service Unavailable ...` / `OAuth error (503 Service Unavailable): ...`).
fn http_status_in_error(err: &str) -> Option<u16> {
    for marker in ["HTTP ", "OAuth error ("] {
        if let Some(idx) = err.find(marker) {
            let digits: String = err[idx + marker.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if digits.len() == 3 {
                return digits.parse().ok();
            }
        }
    }
    None
}

/// Network failures and server-side/rate-limit responses say nothing about the
/// validity of the account's credentials and must never flag re-auth.
pub(crate) fn is_transient_account_error(err: &str) -> bool {
    if err.starts_with("Failed to reach ") {
        return true;
    }
    matches!(http_status_in_error(err), Some(s) if s >= 500 || s == 429 || s == 408)
}

/// True when an account usage/token error means the stored credentials need the
/// user to sign in again.
pub(crate) fn is_account_auth_failure(err: &str) -> bool {
    !is_transient_account_error(err) && (is_reauth_error(err) || colab::is_usage_auth_error(err))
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
            if is_account_auth_failure(&err) {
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

