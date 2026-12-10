//! Parsing and startup validation of `COLAB_*` / `OAUTH_*` environment overrides.
//!
//! Every override has a safe default, so a typo used to be silently ignored (the app just ran
//! with the default and nobody noticed). This module reports each bad value once at startup
//! via `tracing::warn!` so misconfiguration is visible in the log. It never aborts startup:
//! the documented behaviour is "fall back to the default", we only make that loud.

/// Variables that must hold a positive integer.
pub(crate) const POSITIVE_INT_VARS: &[&str] = &[
    "COLAB_WATCHDOG_TICK_SECS",
    "COLAB_USAGE_POLL_INTERVAL_SECS",
    "COLAB_UPSTREAM_TIMEOUT_SECS",
    "COLAB_SSH_LAUNCH_TIMEOUT_SECS",
    "OAUTH_CALLBACK_TIMEOUT_SECS",
];

pub const DEFAULT_UPSTREAM_TIMEOUT_SECS: u64 = 300;

/// The value of a positive-integer override, or `None` when it is not one (empty, zero,
/// negative, non-numeric). Shared by the readers and the startup validator so both agree.
fn parse_positive_u64(raw: &str) -> Option<u64> {
    raw.trim().parse::<u64>().ok().filter(|&v| v > 0)
}

pub fn parse_positive_u64_env(raw: Option<&str>, default: u64) -> u64 {
    raw.and_then(parse_positive_u64).unwrap_or(default)
}

pub fn upstream_timeout_secs() -> u64 {
    parse_positive_u64_env(
        std::env::var("COLAB_UPSTREAM_TIMEOUT_SECS").ok().as_deref(),
        DEFAULT_UPSTREAM_TIMEOUT_SECS,
    )
}

#[cfg(test)]
pub(crate) static UPSTREAM_TIMEOUT_ENV_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// Variables that must hold an absolute http(s) URL.
pub(crate) const URL_VARS: &[&str] = &[
    "COLAB_API_BASE_URL",
    "OAUTH_AUTH_URL",
    "OAUTH_TOKEN_URL",
    "OAUTH_USERINFO_URL",
    "COLAB_DASHBOARD_UPDATE_API_BASE",
];

/// Returns one human-readable problem per misconfigured variable. `get` looks a variable up
/// (injected so tests need not mutate the process environment).
pub(crate) fn find_env_problems(get: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut problems = Vec::new();
    let set = |name: &str| get(name).filter(|v| !v.trim().is_empty());

    for name in POSITIVE_INT_VARS {
        if let Some(v) = set(name) {
            if parse_positive_u64(&v).is_none() {
                problems.push(format!(
                    "{name}={v:?} is not a positive integer; the built-in default is used instead"
                ));
            }
        }
    }
    for name in URL_VARS {
        if let Some(v) = set(name) {
            let t = v.trim();
            let ok = t
                .strip_prefix("https://")
                .or_else(|| t.strip_prefix("http://"))
                .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'));
            if !ok {
                problems.push(format!(
                    "{name}={v:?} is not an http(s) URL; requests to it will fail"
                ));
            }
        }
    }
    if let Some(v) = set("COLAB_DASHBOARD_UPDATE_REPO") {
        let t = v.trim();
        let mut parts = t.split('/');
        let ok = matches!((parts.next(), parts.next(), parts.next()),
            (Some(a), Some(b), None) if !a.is_empty() && !b.is_empty());
        if !ok {
            problems.push(format!(
                "COLAB_DASHBOARD_UPDATE_REPO={v:?} must look like `owner/repo`; update checks will fail"
            ));
        }
    }
    if let Some(v) = set("COLAB_DASHBOARD_LOG_FORMAT") {
        if !matches!(v.trim().to_ascii_lowercase().as_str(), "json" | "compact") {
            problems.push(format!(
                "COLAB_DASHBOARD_LOG_FORMAT={v:?} is not `json` or `compact`; compact is used"
            ));
        }
    }
    if let Some(v) = set("COLAB_DISABLE_NOTIFICATIONS") {
        if crate::notifications::parse_truthy(&v).is_none() {
            problems.push(format!(
                "COLAB_DISABLE_NOTIFICATIONS={v:?} is not a boolean (1/true/yes/on or 0/false/no/off); notifications stay enabled"
            ));
        }
    }
    if set("COLAB_OAUTH_CLIENT_ID").is_some() && set("COLAB_OAUTH_CLIENT_SECRET").is_none() {
        problems.push(
            "COLAB_OAUTH_CLIENT_ID is set without COLAB_OAUTH_CLIENT_SECRET; Google sign-in will likely be rejected"
                .to_string(),
        );
    }
    for name in ["COLAB_OAUTH_CLIENT_CONFIG", "COLAB_CLI_TOKEN_PATH"] {
        if let Some(v) = set(name) {
            if !std::path::Path::new(v.trim()).is_file() {
                problems.push(format!("{name}={v:?} does not point to an existing file"));
            }
        }
    }
    problems
}

/// Logs every problem found in the real process environment (never prints secret values: only
/// the non-secret variables above are echoed).
pub fn warn_on_bad_environment() {
    for p in find_env_problems(&|k| std::env::var(k).ok()) {
        tracing::warn!("config.env_invalid: {p}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn probe(pairs: &[(&str, &str)]) -> Vec<String> {
        let m: HashMap<String, String> =
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        find_env_problems(&|k| m.get(k).cloned())
    }

    #[test]
    fn clean_environment_has_no_problems() {
        assert!(probe(&[]).is_empty());
        assert!(probe(&[
            ("COLAB_WATCHDOG_TICK_SECS", "20"),
            ("COLAB_API_BASE_URL", "https://example.test"),
            ("COLAB_DASHBOARD_UPDATE_REPO", "me/app"),
            ("COLAB_DISABLE_NOTIFICATIONS", "True"),
            ("COLAB_DASHBOARD_LOG_FORMAT", "JSON"),
        ])
        .is_empty());
    }

    #[test]
    fn flags_each_kind_of_bad_value() {
        let p = probe(&[
            ("COLAB_WATCHDOG_TICK_SECS", "abc"),
            ("COLAB_UPSTREAM_TIMEOUT_SECS", "0"),
            ("OAUTH_TOKEN_URL", "ftp://x"),
            ("COLAB_DASHBOARD_UPDATE_REPO", "justone"),
            ("COLAB_DASHBOARD_LOG_FORMAT", "xml"),
            ("COLAB_DISABLE_NOTIFICATIONS", "maybe"),
            ("COLAB_OAUTH_CLIENT_ID", "id"),
            ("COLAB_CLI_TOKEN_PATH", "/definitely/not/here.json"),
        ]);
        assert_eq!(p.len(), 8, "{p:#?}");
    }

    #[test]
    fn upstream_timeout_env_override_parses_positive_integers_and_falls_back() {
        assert_eq!(parse_positive_u64_env(None, 300), 300);
        assert_eq!(parse_positive_u64_env(Some(""), 300), 300);
        assert_eq!(parse_positive_u64_env(Some("0"), 300), 300);
        assert_eq!(parse_positive_u64_env(Some("-5"), 300), 300);
        assert_eq!(parse_positive_u64_env(Some("abc"), 300), 300);
        assert_eq!(parse_positive_u64_env(Some(" 45 "), 300), 45);

        let _guard = UPSTREAM_TIMEOUT_ENV_LOCK.blocking_lock();
        let prev = std::env::var_os("COLAB_UPSTREAM_TIMEOUT_SECS");
        std::env::set_var("COLAB_UPSTREAM_TIMEOUT_SECS", "42");
        let overridden = upstream_timeout_secs();
        std::env::set_var("COLAB_UPSTREAM_TIMEOUT_SECS", "0");
        let zero_fallback = upstream_timeout_secs();
        match prev {
            Some(v) => std::env::set_var("COLAB_UPSTREAM_TIMEOUT_SECS", v),
            None => std::env::remove_var("COLAB_UPSTREAM_TIMEOUT_SECS"),
        }
        assert_eq!(overridden, 42);
        assert_eq!(zero_fallback, DEFAULT_UPSTREAM_TIMEOUT_SECS);
    }

    #[test]
    fn validator_flags_exactly_the_positive_int_values_the_readers_ignore() {
        for v in ["45", " 45 ", "0", "-5", "abc", "4.5", "18446744073709551616"] {
            let flagged = !probe(&[("COLAB_WATCHDOG_TICK_SECS", v)]).is_empty();
            let falls_back = parse_positive_u64_env(Some(v), 0) == 0;
            assert_eq!(flagged, falls_back, "validator and reader disagree on {v:?}");
        }
    }

    #[test]
    fn blank_values_are_treated_as_unset() {
        assert!(probe(&[("COLAB_WATCHDOG_TICK_SECS", "  "), ("OAUTH_AUTH_URL", "")]).is_empty());
    }
}
