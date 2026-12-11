//! Plumbing shared by the HTTP front ends (OpenAI-compatible routes in `api`, Anthropic-compatible
//! routes in `anthropic`) and MCP tools: error envelopes, request correlation ids, waking and
//! readiness checks for a service's worker, upstream-failure bookkeeping, and keeping in-flight
//! requests visible to the idle watchdog until their body is streamed.

use crate::colab;
use crate::config::ServiceId;
use crate::state::{AppState, LogLevel, ServiceStatus};
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

#[derive(Debug)]
pub struct ApiReadyError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

pub fn render_error(
    is_anthropic: bool,
    status: StatusCode,
    code: &str,
    message: &str,
) -> Response {
    if is_anthropic {
        let err_type = match status {
            StatusCode::UNAUTHORIZED => "authentication_error",
            StatusCode::FORBIDDEN => "permission_error",
            StatusCode::NOT_FOUND => "not_found_error",
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "invalid_request_error",
            _ => "api_error",
        };
        (
            status,
            Json(json!({
                "type": "error",
                "error": {
                    "type": err_type,
                    "message": message,
                }
            })),
        )
            .into_response()
    } else {
        let err_type = match status {
            StatusCode::UNAUTHORIZED | StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                "invalid_request_error"
            }
            StatusCode::SERVICE_UNAVAILABLE => "service_unavailable",
            StatusCode::BAD_GATEWAY | StatusCode::GATEWAY_TIMEOUT => "upstream_error",
            _ => "api_error",
        };
        (
            status,
            Json(json!({
                "error": {
                    "message": message,
                    "type": err_type,
                    "code": code,
                }
            })),
        )
            .into_response()
    }
}

tokio::task_local! {
    /// Correlation id of the inbound HTTP request currently being served (and of any task
    /// it spawns via [`scope_request_id`]).
    static REQUEST_ID: String;
}

/// Returns the correlation id of the request being served on this task, if any.
pub(crate) fn current_request_id() -> Option<String> {
    REQUEST_ID.try_with(Clone::clone).ok()
}

/// Runs `fut` with `req_id` as the ambient correlation id (used for spawned stream tasks).
pub(crate) async fn scope_request_id<F: std::future::Future>(
    req_id: Option<String>,
    fut: F,
) -> F::Output {
    match req_id {
        Some(id) => REQUEST_ID.scope(id, fut).await,
        None => fut.await,
    }
}

/// Attaches the ambient `x-request-id` to an outbound worker request so worker logs can be
/// joined with gateway logs.
pub(crate) fn with_request_id(mut rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    if let Some(id) = current_request_id() {
        rb = rb.header("x-request-id", id);
    }
    rb
}

pub async fn ensure_service_ready(
    state: &Arc<AppState>,
    service: ServiceId,
) -> Result<u16, ApiReadyError> {
    state.touch_activity(service).await;

    let (status, local_port) = {
        let services = state.services.read().await;
        let rt = services.get(&service);
        (
            rt.map(|r| r.status).unwrap_or(ServiceStatus::Sleeping),
            rt.map(|r| r.local_port)
                .unwrap_or_else(|| service.default_local_port()),
        )
    };

    if status == ServiceStatus::Running {
        return match colab::ensure_tunnel_healthy(state, service).await {
            Ok(port) => Ok(port),
            Err(err) if err.starts_with("MODEL_LOADING:") => Err(ApiReadyError {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "model_loading",
                message: err.trim_start_matches("MODEL_LOADING:").trim().to_string(),
            }),
            Err(err) => Err(ApiReadyError {
                status: StatusCode::BAD_GATEWAY,
                code: "tunnel_unhealthy",
                message: err,
            }),
        };
    }

    let auto_wake = state.config.read().await.auto_wake;
    if !auto_wake {
        if status == ServiceStatus::Error {
            // A worker that crashed or lost its tunnel is not "sleeping": tell the client the
            // upstream failed (502) and why, instead of suggesting it was simply never started.
            let detail = state
                .services
                .read()
                .await
                .get(&service)
                .and_then(|r| r.error_message.clone())
                .unwrap_or_else(|| "the worker is unreachable".to_string());
            return Err(ApiReadyError {
                status: StatusCode::BAD_GATEWAY,
                code: "service_error",
                message: format!(
                    "Service `{service}` is in an error state ({detail}). Restart it from Colab Dashboard or enable auto_wake."
                ),
            });
        }
        let (message, code) = if status == ServiceStatus::Starting {
            (
                format!("Service `{service}` is currently starting. Wait for readiness and retry."),
                "service_starting",
            )
        } else {
            (
                format!("Service `{service}` is currently sleeping and auto_wake is disabled. Start it from Colab Dashboard or enable auto_wake."),
                "service_sleeping",
            )
        };
        return Err(ApiReadyError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code,
            message,
        });
    }

    if status == ServiceStatus::Starting {
        let notify = state
            .service_status_notify
            .get(&service)
            .cloned()
            .expect("service_status_notify initialized for all services");
        loop {
            let notified = notify.notified();
            let (cur_status, cur_port, cur_err) = {
                let services = state.services.read().await;
                let rt = services.get(&service);
                (
                    rt.map(|r| r.status).unwrap_or(ServiceStatus::Sleeping),
                    rt.map(|r| r.local_port)
                        .unwrap_or_else(|| service.default_local_port()),
                    rt.and_then(|r| r.error_message.clone()),
                )
            };
            match cur_status {
                ServiceStatus::Running => {
                    state.touch_activity(service).await;
                    return Ok(cur_port);
                }
                ServiceStatus::Starting => {
                    notified.await;
                }
                ServiceStatus::Error => {
                    return Err(ApiReadyError {
                        status: StatusCode::BAD_GATEWAY,
                        code: "auto_wake_failed",
                        message: cur_err.unwrap_or_else(|| {
                            format!("Service `{service}` failed to start.")
                        }),
                    });
                }
                ServiceStatus::Sleeping | ServiceStatus::Stopping => {
                    return Err(ApiReadyError {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        code: "service_sleeping",
                        message: format!("Service `{service}` stopped before becoming ready."),
                    });
                }
            }
        }
    }

    state
        .push_log(
            Some(service),
            LogLevel::Info,
            format!("Auto-waking sleeping service `{service}` for incoming API request..."),
        )
        .await;

    if let Err(err) = colab::start_service(state, service).await {
        return Err(ApiReadyError {
            status: StatusCode::BAD_GATEWAY,
            code: "auto_wake_failed",
            message: format!("Failed to auto-wake service `{service}`: {err}"),
        });
    }

    state.touch_activity(service).await;
    let updated_port = state
        .services
        .read()
        .await
        .get(&service)
        .map(|r| r.local_port)
        .unwrap_or(local_port);
    Ok(updated_port)
}

/// Logs why an API request could not be routed to a worker (sleeping, loading, wake failed...).
pub(crate) fn log_not_ready(service: ServiceId, err: &ApiReadyError) {
    tracing::warn!(
        req_id = current_request_id().as_deref().unwrap_or("-"),
        service = service.as_str(),
        code = err.code,
        status = err.status.as_u16(),
        "api.service_not_ready"
    );
}

/// Counts and logs (redacted, correlated) a failed worker call.
pub(crate) fn mark_upstream_error_signals(state: &Arc<AppState>, service: ServiceId, err_msg: &str) {
    state
        .metrics
        .upstream_errors_total
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tracing::warn!(
        req_id = current_request_id().as_deref().unwrap_or("-"),
        service = service.as_str(),
        error = %state.redact_for_structured_log(err_msg),
        "api.upstream_failed"
    );
}

pub async fn mark_upstream_error(state: &Arc<AppState>, service: ServiceId, err_msg: String) {
    mark_upstream_error_signals(state, service, &err_msg);
    {
        let mut services = state.services.write().await;
        if let Some(rt) = services.get_mut(&service) {
            rt.tunnel_connected = false;
            rt.status = ServiceStatus::Error;
            rt.error_message = Some(err_msg);
            rt.clear_telemetry();
        }
    }
    state.emit_service_state(service).await;
}

/// Keeps `guard` (an in-flight marker for the idle-timeout watchdog) alive until the
/// response body has been fully streamed to the client or dropped.
pub(crate) fn hold_until_body_done(
    resp: Response,
    guard: crate::state::InflightRequestGuard,
) -> Response {
    use futures_util::StreamExt;
    let (parts, body) = resp.into_parts();
    let stream = body.into_data_stream().map(move |chunk| {
        let _keep_alive = &guard;
        chunk
    });
    Response::from_parts(parts, Body::from_stream(stream))
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    async fn ready_with(status: ServiceStatus, error: Option<&str>) -> ApiReadyError {
        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = status;
            rt.error_message = error.map(str::to_string);
        }
        ensure_service_ready(&state, ServiceId::QwenVl)
            .await
            .expect_err("service is not running and auto_wake is off")
    }

    #[tokio::test]
    async fn errored_service_without_auto_wake_is_a_bad_gateway_not_sleeping() {
        let err = ready_with(ServiceStatus::Error, Some("SSH tunnel exited")).await;
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(err.code, "service_error");
        assert!(err.message.contains("SSH tunnel exited"), "{}", err.message);
    }

    #[tokio::test]
    async fn sleeping_and_starting_services_without_auto_wake_stay_503() {
        let err = ready_with(ServiceStatus::Sleeping, None).await;
        assert_eq!((err.status, err.code), (StatusCode::SERVICE_UNAVAILABLE, "service_sleeping"));
        let err = ready_with(ServiceStatus::Starting, None).await;
        assert_eq!((err.status, err.code), (StatusCode::SERVICE_UNAVAILABLE, "service_starting"));
    }
}
