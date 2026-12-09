pub mod cli_import;
pub mod oauth;
pub mod store;
pub mod usage;

#[cfg(test)]
mod tests;

pub use cli_import::import_cli_account;
pub(crate) use cli_import::python_command_from_shebang;
pub use oauth::{
    cancel_add_account, complete_add_account, generate_pkce_verifier, parse_oauth_callback_input,
    pkce_challenge_s256, resolve_oauth_client_config, start_add_account, OAuthClientConfig,
};
pub use store::{
    list_accounts, remove_account, switch_account, AccountRecord, AccountsFile, AccountsStore,
    AuthorizedUserCredentials, CachedAccessToken, ColabAccountContext,
};
pub use usage::{
    ensure_valid_access_token, is_reauth_error, refresh_account_usage,
    refresh_all_accounts_usage, strip_xssi_prefix, CcuInfoResponse,
};

use crate::state::ColabAccountSummary;
use tokio::sync::oneshot;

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
];

pub(crate) fn default_authorized_user_type() -> String {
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

pub(crate) fn oauth_callback_timeout_secs() -> u64 {
    std::env::var("OAUTH_CALLBACK_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_OAUTH_CALLBACK_TIMEOUT_SECS)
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

#[cfg(test)]
pub(crate) static ACCOUNTS_TEST_ENV_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());
