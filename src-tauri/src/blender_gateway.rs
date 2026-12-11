//! `/blender/v1/*` gateway (filled in by the gateway package) and the Blender pre-stop hook.
//!
//! The router is nested into the API router before `.with_state(state)`; it has no CORS layer
//! and is protected by its own guard (Host/Origin checks + `AppState::blender_api_key`).

use crate::state::{AppState, ServiceStatus};
use axum::Router;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Routes under `/blender/v1`.
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
}

/// Why a Blender VM is being stopped; selects the rescue time budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreStopReason {
    /// UI, CLI/API, MCP or the machines page.
    User,
    Idle,
    Guardrail,
    KillAll,
    /// The worker is relaunched on a live VM (reattach failed).
    Relaunch,
}

impl PreStopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            PreStopReason::User => "user",
            PreStopReason::Idle => "idle",
            PreStopReason::Guardrail => "guardrail",
            PreStopReason::KillAll => "kill_all",
            PreStopReason::Relaunch => "relaunch",
        }
    }

    /// Time allowed for flush + rescue before the stop continues anyway.
    pub fn budget(self) -> Duration {
        match self {
            PreStopReason::User | PreStopReason::Idle => Duration::from_secs(180),
            PreStopReason::Guardrail | PreStopReason::KillAll => Duration::from_secs(60),
            PreStopReason::Relaunch => Duration::from_secs(120),
        }
    }
}

/// What the pre-stop hook managed to save.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PreStopOutcome {
    pub flushed: bool,
    pub rescue_path: Option<PathBuf>,
    pub rescue_error: Option<String>,
}

/// Flushes Drive and downloads the autosave before a Blender VM is stopped. Never blocks the
/// stop: every failure ends up in `rescue_error`.
pub async fn pre_stop(
    state: &Arc<AppState>,
    reason: PreStopReason,
    prev: ServiceStatus,
) -> PreStopOutcome {
    let _ = (reason, prev);
    state.pre_stop_calls.fetch_add(1, Ordering::Relaxed);
    PreStopOutcome::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn reasons_have_stable_names_and_budgets() {
        assert_eq!(
            serde_json::to_value(PreStopReason::KillAll).unwrap(),
            serde_json::json!("kill_all")
        );
        for r in [
            PreStopReason::User,
            PreStopReason::Idle,
            PreStopReason::Guardrail,
            PreStopReason::KillAll,
            PreStopReason::Relaunch,
        ] {
            assert_eq!(serde_json::to_value(r).unwrap(), serde_json::json!(r.as_str()));
        }
        assert_eq!(PreStopReason::User.budget(), Duration::from_secs(180));
        assert_eq!(PreStopReason::Guardrail.budget(), Duration::from_secs(60));
        assert_eq!(PreStopReason::Relaunch.budget(), Duration::from_secs(120));
    }

    #[tokio::test]
    async fn pre_stop_stub_counts_calls_per_state() {
        let state = AppState::new(AppConfig::default());
        let out = pre_stop(&state, PreStopReason::User, ServiceStatus::Running).await;
        assert_eq!(out, PreStopOutcome::default());
        assert_eq!(state.pre_stop_calls.load(Ordering::Relaxed), 1);
    }
}
