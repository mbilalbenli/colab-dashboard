use crate::anthropic;
use crate::colab;
use crate::config::ServiceId;
use crate::mcp::{self, JsonRpcRequest};
use crate::state::{AppState, LogLevel, ServiceStatus};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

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

pub fn build_router(state: Arc<AppState>) -> Router {
    build_api_router(state, true)
}

fn openai_v1_routes(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/models", get(list_models))
        .route("/voices", get(list_voices))
        .route("/services/status", get(services_status))
        .route("/chat/completions", post(chat_completions))
        .route("/images/generations", post(images_generations))
        .route("/audio/speech", post(audio_speech))
        .route_layer(middleware::from_fn_with_state(state, openai_auth_middleware))
}

fn anthropic_v1_routes(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/messages", post(anthropic::messages))
        .route("/messages/count_tokens", post(anthropic::count_tokens))
        .route("/models", get(anthropic::list_models))
        .route_layer(middleware::from_fn_with_state(
            state,
            anthropic_auth_middleware,
        ))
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

fn resolve_request_id(headers: &HeaderMap) -> String {
    if let Some(raw) = headers.get("x-request-id").and_then(|v| v.to_str().ok()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 64
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'\\')
        {
            return trimmed.to_string();
        }
    }
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("req-{}", &hex[..8])
}

async fn request_correlation_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let req_id = resolve_request_id(req.headers());
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let started = std::time::Instant::now();
    state
        .metrics
        .http_requests_total
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let mut resp = REQUEST_ID.scope(req_id.clone(), next.run(req)).await;
    let status = resp.status();
    let elapsed_ms = started.elapsed().as_millis() as u64;

    if status.is_client_error() || status.is_server_error() {
        state
            .metrics
            .http_errors_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if let Ok(hdr_val) = HeaderValue::from_str(&req_id) {
        resp.headers_mut().insert("x-request-id", hdr_val);
    }
    if status.is_server_error() {
        tracing::warn!(
            req_id = %req_id,
            method = %method,
            path = %path,
            status = status.as_u16(),
            duration_ms = elapsed_ms,
            "http request failed"
        );
    } else if path != "/health" || status != StatusCode::OK {
        tracing::info!(
            req_id = %req_id,
            method = %method,
            path = %path,
            status = status.as_u16(),
            duration_ms = elapsed_ms,
            "http request completed"
        );
    }
    resp
}

pub fn build_api_router(state: Arc<AppState>, include_mcp: bool) -> Router {
    let mut router = Router::new()
        .route("/health", get(health))
        .nest("/openai/v1", openai_v1_routes(Arc::clone(&state)))
        .nest("/v1", openai_v1_routes(Arc::clone(&state)))
        .nest("/anthropic/v1", anthropic_v1_routes(Arc::clone(&state)));

    if include_mcp {
        let mcp_routes = Router::new()
            .route("/mcp", get(mcp_info).post(mcp_rpc))
            .route_layer(middleware::from_fn_with_state(
                Arc::clone(&state),
                openai_auth_middleware,
            ));
        router = router.merge(mcp_routes);
    }

    let corr_state = Arc::clone(&state);
    router
        .layer(middleware::from_fn_with_state(
            corr_state,
            request_correlation_middleware,
        ))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

pub fn build_mcp_router(state: Arc<AppState>) -> Router {
    let mcp_routes = Router::new()
        .route("/mcp", get(mcp_info).post(mcp_rpc))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            openai_auth_middleware,
        ));

    let corr_state = Arc::clone(&state);
    Router::new()
        .route("/health", get(health))
        .merge(mcp_routes)
        .layer(middleware::from_fn_with_state(
            corr_state,
            request_correlation_middleware,
        ))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn stop_listener(
    shutdown: &mut Option<tokio::sync::oneshot::Sender<()>>,
    task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    if let Some(tx) = shutdown.take() {
        let _ = tx.send(());
    }
    if let Some(mut handle) = task.take() {
        if tokio::time::timeout(std::time::Duration::from_millis(250), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
            let _ = handle.await;
        }
        tokio::task::yield_now().await;
    }
}

async fn bind_localhost_listener(
    addr: SocketAddr,
    retry_on_addr_in_use: bool,
) -> std::io::Result<tokio::net::TcpListener> {
    // ~1s total: a port we just released may still be held by a child process
    // that inherited the fd and has not exec'd yet (fork/exec window).
    let attempts = if retry_on_addr_in_use { 40 } else { 1 };
    for attempt in 0..attempts {
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.set_reuseaddr(true)?;
        match socket.bind(addr) {
            Ok(()) => return socket.listen(1024),
            Err(e)
                if retry_on_addr_in_use
                    && e.kind() == std::io::ErrorKind::AddrInUse
                    && attempt + 1 < attempts =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("loop always returns on final attempt")
}

fn spawn_bound_server(
    state: Arc<AppState>,
    listener: tokio::net::TcpListener,
    router: Router,
    label: &'static str,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = rx.await;
        });
        if let Err(e) = server.await {
            state
                .push_log(
                    None,
                    LogLevel::Error,
                    format!("{label} terminated with error: {e}"),
                )
                .await;
        }
    });
    (tx, handle)
}

/// Starts or live-rebinds the embedded OpenAI API and MCP HTTP listeners.
/// When `api_port == mcp_port`, both are served from a single listener.
/// When they differ, MCP runs on its own dedicated listener at `127.0.0.1:<mcp_port>/mcp`.
pub async fn reconcile_servers(
    state: Arc<AppState>,
    api_port: u16,
    mcp_port: u16,
) -> Result<(), String> {
    if api_port == 0 || mcp_port == 0 {
        return Err("Ports must be between 1 and 65535.".to_string());
    }

    let want_shared = api_port == mcp_port;
    let mut servers_guard = state.http_servers.lock().await;
    let servers = &mut *servers_guard;

    let already_matching = if want_shared {
        servers.api_port == Some(api_port)
            && servers.api_includes_mcp
            && servers.mcp_port.is_none()
    } else {
        servers.api_port == Some(api_port)
            && !servers.api_includes_mcp
            && servers.mcp_port == Some(mcp_port)
    };
    if already_matching {
        return Ok(());
    }

    let prev_api_port = servers.api_port;
    let prev_api_includes_mcp = servers.api_includes_mcp;
    let prev_mcp_port = servers.mcp_port;

    let need_restart_api = servers.api_port != Some(api_port)
        || servers.api_includes_mcp != want_shared
        || servers.api_task.is_none();
    let need_restart_mcp = if want_shared {
        servers.mcp_port.is_some() || servers.mcp_task.is_some()
    } else {
        servers.mcp_port != Some(mcp_port) || servers.mcp_task.is_none()
    };

    if need_restart_api {
        stop_listener(&mut servers.api_shutdown, &mut servers.api_task).await;
        servers.api_port = None;
        servers.api_includes_mcp = false;
    }
    if need_restart_mcp {
        stop_listener(&mut servers.mcp_shutdown, &mut servers.mcp_task).await;
        servers.mcp_port = None;
    }

    // Bind new listeners before spawning so port conflicts fail cleanly
    let new_api_listener = if need_restart_api {
        let addr = SocketAddr::from(([127, 0, 0, 1], api_port));
        let self_rebind = prev_api_port == Some(api_port) || prev_mcp_port == Some(api_port);
        match bind_localhost_listener(addr, self_rebind).await {
            Ok(l) => Some(l),
            Err(e) => {
                restore_previous_servers(
                    &state,
                    servers,
                    prev_api_port,
                    prev_api_includes_mcp,
                    prev_mcp_port,
                )
                .await;
                return Err(format!("Failed to bind API server on http://{addr}: {e}"));
            }
        }
    } else {
        None
    };

    let new_mcp_listener = if !want_shared && need_restart_mcp {
        let addr = SocketAddr::from(([127, 0, 0, 1], mcp_port));
        let self_rebind = prev_api_port == Some(mcp_port) || prev_mcp_port == Some(mcp_port);
        match bind_localhost_listener(addr, self_rebind).await {
            Ok(l) => Some(l),
            Err(e) => {
                drop(new_api_listener);
                restore_previous_servers(
                    &state,
                    servers,
                    prev_api_port,
                    prev_api_includes_mcp,
                    prev_mcp_port,
                )
                .await;
                return Err(format!("Failed to bind MCP server on http://{addr}: {e}"));
            }
        }
    } else {
        None
    };

    if let Some(listener) = new_api_listener {
        let addr = listener.local_addr().ok();
        let router = build_api_router(Arc::clone(&state), want_shared);
        let (tx, handle) = spawn_bound_server(
            Arc::clone(&state),
            listener,
            router,
            "Embedded API server",
        );
        servers.api_port = Some(api_port);
        servers.api_includes_mcp = want_shared;
        servers.api_shutdown = Some(tx);
        servers.api_task = Some(handle);
        if let Some(a) = addr {
            let msg = if want_shared {
                format!("OpenAI & Anthropic API + MCP server listening on http://{a}")
            } else {
                format!("Dual OpenAI & Anthropic API server listening on http://{a}")
            };
            state.push_log(None, LogLevel::Info, msg).await;
        }
    }

    if let Some(listener) = new_mcp_listener {
        let addr = listener.local_addr().ok();
        let router = build_mcp_router(Arc::clone(&state));
        let (tx, handle) = spawn_bound_server(
            Arc::clone(&state),
            listener,
            router,
            "Embedded MCP server",
        );
        servers.mcp_port = Some(mcp_port);
        servers.mcp_shutdown = Some(tx);
        servers.mcp_task = Some(handle);
        if let Some(a) = addr {
            state
                .push_log(
                    None,
                    LogLevel::Info,
                    format!("MCP HTTP server listening on http://{a}/mcp"),
                )
                .await;
        }
    }

    Ok(())
}

/// Re-binds whichever previous listeners were torn down by a failed reconcile.
///
/// The ports were ours a moment ago, but they can stay bound briefly after we
/// closed them (e.g. a child process spawned concurrently still holds the
/// inherited fd until it execs), so bind with the same AddrInUse retry used for
/// self-rebinds and log if the restore ultimately fails instead of leaving the
/// API silently offline.
async fn restore_previous_servers(
    state: &Arc<AppState>,
    servers: &mut crate::state::ManagedHttpServers,
    prev_api_port: Option<u16>,
    prev_api_includes_mcp: bool,
    prev_mcp_port: Option<u16>,
) {
    if servers.api_port.is_none() {
        if let Some(p) = prev_api_port {
            let addr = SocketAddr::from(([127, 0, 0, 1], p));
            match bind_localhost_listener(addr, true).await {
                Ok(listener) => {
                    let router = build_api_router(Arc::clone(state), prev_api_includes_mcp);
                    let (tx, handle) = spawn_bound_server(
                        Arc::clone(state),
                        listener,
                        router,
                        "Embedded API server",
                    );
                    servers.api_port = Some(p);
                    servers.api_includes_mcp = prev_api_includes_mcp;
                    servers.api_shutdown = Some(tx);
                    servers.api_task = Some(handle);
                }
                Err(e) => {
                    state
                        .push_log(
                            None,
                            LogLevel::Error,
                            format!("Failed to restore previous API server on http://{addr}: {e}"),
                        )
                        .await;
                }
            }
        }
    }
    if servers.mcp_port.is_none() {
        if let Some(p) = prev_mcp_port {
            let addr = SocketAddr::from(([127, 0, 0, 1], p));
            match bind_localhost_listener(addr, true).await {
                Ok(listener) => {
                    let router = build_mcp_router(Arc::clone(state));
                    let (tx, handle) = spawn_bound_server(
                        Arc::clone(state),
                        listener,
                        router,
                        "Embedded MCP server",
                    );
                    servers.mcp_port = Some(p);
                    servers.mcp_shutdown = Some(tx);
                    servers.mcp_task = Some(handle);
                }
                Err(e) => {
                    state
                        .push_log(
                            None,
                            LogLevel::Error,
                            format!("Failed to restore previous MCP server on http://{addr}/mcp: {e}"),
                        )
                        .await;
                }
            }
        }
    }
}

pub fn spawn_api_server(state: Arc<AppState>) {
    tokio::spawn(async move {
        let (api_port, mcp_port) = {
            let cfg = state.config.read().await;
            (cfg.api_port, cfg.mcp_port)
        };
        if let Err(e) = reconcile_servers(Arc::clone(&state), api_port, mcp_port).await {
            state.push_log(None, LogLevel::Error, e).await;
        }
    });
}

async fn openai_auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    auth_middleware_with_mode(state, req, next, false).await
}

async fn anthropic_auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    auth_middleware_with_mode(state, req, next, true).await
}

async fn auth_middleware_with_mode(
    state: Arc<AppState>,
    req: Request,
    next: Next,
    is_anthropic: bool,
) -> Response {
    let expected = state
        .config
        .read()
        .await
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if let Some(expected_key) = expected {
        let mut has_valid = false;
        let mut has_invalid = false;

        for val in req.headers().get_all(header::AUTHORIZATION) {
            match val.to_str() {
                Ok(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
                        let token = trimmed[7..].trim();
                        if !token.is_empty() && token == expected_key {
                            has_valid = true;
                        } else {
                            has_invalid = true;
                        }
                    } else {
                        has_invalid = true;
                    }
                }
                Err(_) => {
                    has_invalid = true;
                }
            }
        }

        for val in req.headers().get_all("x-api-key") {
            match val.to_str() {
                Ok(raw) => {
                    let token = raw.trim();
                    if !token.is_empty() && token == expected_key {
                        has_valid = true;
                    } else {
                        has_invalid = true;
                    }
                }
                Err(_) => {
                    has_invalid = true;
                }
            }
        }

        if !has_valid || has_invalid {
            return render_error(
                is_anthropic,
                StatusCode::UNAUTHORIZED,
                "invalid_api_key",
                "Invalid or missing API key.",
            );
        }
    }

    next.run(req).await
}

async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let services = state.services.read().await.clone();
    let metrics = state.metrics.snapshot();
    Json(json!({
        "status": "ok",
        "services": services,
        "metrics": metrics,
    }))
}

async fn list_models(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let catalog = state.get_catalog().await;
    let services = state.services.read().await;
    let created = chrono::Utc::now().timestamp();

    let data: Vec<Value> = catalog
        .into_iter()
        .map(|m| {
            let svc_status = services
                .get(&m.service)
                .map(|s| s.status)
                .unwrap_or(ServiceStatus::Sleeping);
            json!({
                "id": m.id,
                "object": "model",
                "created": created,
                "owned_by": if m.is_custom { "user" } else { "colab-dashboard" },
                "service": m.service,
                "status": svc_status,
                "name": m.name,
                "hf_repo": m.hf_repo,
                "recommended_gpu": m.recommended_gpu,
                "supports_vision": m.supports_vision,
                "supports_voice_clone": m.supports_voice_clone,
                "default_voice": m.default_voice,
            })
        })
        .collect();

    Json(json!({
        "object": "list",
        "data": data,
    }))
}

async fn list_voices(State(state): State<Arc<AppState>>) -> Response {
    let (is_running, local_port, active_model) = {
        let services = state.services.read().await;
        let rt = services.get(&ServiceId::TtsTr);
        (
            rt.map(|r| r.status == ServiceStatus::Running)
                .unwrap_or(false),
            rt.map(|r| r.local_port)
                .unwrap_or_else(|| ServiceId::TtsTr.default_local_port()),
            rt.and_then(|r| r.active_model_id.clone()),
        )
    };

    let configured_model = {
        let cfg = state.config.read().await;
        active_model.or_else(|| {
            cfg.services
                .get(&ServiceId::TtsTr)
                .map(|s| s.selected_model_id.clone())
        })
    };

    let catalog = state.get_catalog().await;
    let tts_models: Vec<_> = catalog
        .into_iter()
        .filter(|m| m.service == ServiceId::TtsTr)
        .collect();

    let resolved_entry = configured_model
        .as_deref()
        .and_then(|mid| tts_models.iter().find(|m| m.id == mid || m.hf_repo == mid))
        .or_else(|| tts_models.first());

    let fallback_model_id = resolved_entry
        .map(|m| m.id.clone())
        .or(configured_model)
        .unwrap_or_else(|| "chatterbox-multilingual-tr".to_string());
    let fallback_default_voice = resolved_entry
        .and_then(|m| m.default_voice.clone())
        .unwrap_or_else(|| "default".to_string());

    if is_running {
        let url = format!("http://127.0.0.1:{local_port}/v1/voices");
        if let Ok(resp) = state
            .http_client
            .get(&url)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(mut val) = resp.json::<Value>().await {
                    if let Some(obj) = val.as_object_mut() {
                        if obj.contains_key("voices") {
                            obj.entry("model_id".to_string())
                                .or_insert_with(|| Value::String(fallback_model_id.clone()));
                            obj.entry("default_voice".to_string())
                                .or_insert_with(|| Value::String(fallback_default_voice.clone()));
                            return (StatusCode::OK, Json(val)).into_response();
                        }
                    }
                }
            }
        }
    }

    let voices: Vec<Value> = tts_models
        .into_iter()
        .map(|m| {
            let dv = m.default_voice.unwrap_or_else(|| "default".to_string());
            json!({
                "model_id": m.id,
                "name": m.name,
                "default_voice": dv,
                "voices": [dv],
                "supports_voice_clone": m.supports_voice_clone,
            })
        })
        .collect();

    Json(json!({
        "model_id": fallback_model_id,
        "default_voice": fallback_default_voice,
        "voices": voices,
    }))
    .into_response()
}

async fn services_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let services = state.services.read().await.clone();
    Json(json!({ "services": services }))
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
            rt.resources = None;
        }
    }
    state.emit_service_state(service).await;
}

async fn proxy_post_json(
    state: Arc<AppState>,
    service: ServiceId,
    upstream_path: &str,
    body: Bytes,
) -> Response {
    let is_stream = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("stream").and_then(Value::as_bool))
        .unwrap_or(false);

    let (initial_status, auto_wake) = {
        let services = state.services.read().await;
        let status = services
            .get(&service)
            .map(|r| r.status)
            .unwrap_or(ServiceStatus::Sleeping);
        let auto_wake = state.config.read().await.auto_wake;
        (status, auto_wake)
    };

    if is_stream && initial_status != ServiceStatus::Running && auto_wake {
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(32);
        let wake_state = Arc::clone(&state);
        let upstream_path_owned = upstream_path.to_string();
        let spawn_req_id = current_request_id();
        tokio::spawn(scope_request_id(spawn_req_id, async move {
            use futures_util::StreamExt;
            let wake_fut = ensure_service_ready(&wake_state, service);
            tokio::pin!(wake_fut);
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(10));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Send initial keepalive immediately so HTTP clients stay alive during cold boot
            let _ = tx.send(Ok(Bytes::from_static(b": waking\n\n"))).await;
            let local_port = loop {
                tokio::select! {
                    res = &mut wake_fut => {
                        match res {
                            Ok(port) => break port,
                            Err(err) => {
                                log_not_ready(service, &err);
                                let payload = json!({
                                    "error": {
                                        "message": err.message,
                                        "type": "api_error",
                                        "code": err.code,
                                    }
                                });
                                let frame = format!("data: {payload}\n\ndata: [DONE]\n\n");
                                let _ = tx.send(Ok(Bytes::from(frame))).await;
                                return;
                            }
                        }
                    }
                    _ = interval.tick() => {
                        if tx.send(Ok(Bytes::from_static(b": waking\n\n"))).await.is_err() {
                            return;
                        }
                    }
                }
            };

            let url = format!("http://127.0.0.1:{local_port}{upstream_path_owned}");
            let timeout_secs = crate::env_check::upstream_timeout_secs();
            let req_builder = with_request_id(
                wake_state
                    .http_client
                    .post(&url)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body),
            );
            let send_res = tokio::time::timeout(
                std::time::Duration::from_secs(timeout_secs),
                req_builder.send(),
            )
            .await;
            let upstream_resp = match send_res {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    let err_msg = format!("Upstream worker `{service}` unreachable at {url}: {e}");
                    mark_upstream_error(&wake_state, service, err_msg.clone()).await;
                    let payload = json!({"error": {"message": err_msg, "type": "api_error", "code": "upstream_unreachable"}});
                    let _ = tx
                        .send(Ok(Bytes::from(format!("data: {payload}\n\ndata: [DONE]\n\n"))))
                        .await;
                    return;
                }
                Err(_) => {
                    let err_msg = format!("Upstream streaming headers timed out after {timeout_secs}s");
                    mark_upstream_error(&wake_state, service, err_msg.clone()).await;
                    let payload = json!({"error": {"message": err_msg, "type": "api_error", "code": "upstream_timeout"}});
                    let _ = tx
                        .send(Ok(Bytes::from(format!("data: {payload}\n\ndata: [DONE]\n\n"))))
                        .await;
                    return;
                }
            };

            wake_state.touch_activity(service).await;
            let mut stream = upstream_resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(bytes) => {
                        if tx.send(Ok(bytes)).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            req_id = current_request_id().as_deref().unwrap_or("-"),
                            service = service.as_str(),
                            error = %e,
                            "api.upstream_stream_aborted"
                        );
                        let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                        return;
                    }
                }
            }
        }));

        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(stream))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let local_port = match ensure_service_ready(&state, service).await {
        Ok(p) => p,
        Err(err) => {
            log_not_ready(service, &err);
            return render_error(false, err.status, err.code, &err.message);
        }
    };

    let url = format!("http://127.0.0.1:{local_port}{upstream_path}");
    let mut req_builder = with_request_id(
        state
            .http_client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body),
    );
    let timeout_secs = crate::env_check::upstream_timeout_secs();
    if !is_stream {
        req_builder = req_builder.timeout(std::time::Duration::from_secs(timeout_secs));
    }

    let send_res = if is_stream {
        match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), req_builder.send()).await {
            Ok(res) => res.map_err(|e| (e.is_timeout(), e.to_string())),
            Err(_) => Err((
                true,
                format!("Upstream streaming headers timed out after {timeout_secs}s"),
            )),
        }
    } else {
        req_builder
            .send()
            .await
            .map_err(|e| (e.is_timeout(), e.to_string()))
    };

    let upstream_resp = match send_res {
        Ok(r) => r,
        Err((is_timeout, err_text)) => {
            let err_msg = format!("Upstream worker `{service}` unreachable at {url}: {err_text}");
            mark_upstream_error(&state, service, err_msg.clone()).await;
            let status = if is_timeout {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::BAD_GATEWAY
            };
            let code = if is_timeout {
                "upstream_timeout"
            } else {
                "upstream_unreachable"
            };
            return render_error(false, status, code, &err_msg);
        }
    };

    state.touch_activity(service).await;

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let content_type = upstream_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/json"));

    let stream = upstream_resp.bytes_stream();
    let mut builder = Response::builder().status(status);
    builder = builder.header(header::CONTENT_TYPE, content_type);

    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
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

async fn proxy_tracked(
    state: Arc<AppState>,
    service: ServiceId,
    upstream_path: &str,
    body: Bytes,
) -> Response {
    let guard = state.begin_request(service);
    let resp = proxy_post_json(state, service, upstream_path, body).await;
    hold_until_body_done(resp, guard)
}

async fn chat_completions(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    proxy_tracked(state, ServiceId::QwenVl, "/v1/chat/completions", body).await
}

async fn images_generations(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    proxy_tracked(state, ServiceId::Flux, "/v1/images/generations", body).await
}

async fn audio_speech(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    proxy_tracked(state, ServiceId::TtsTr, "/v1/audio/speech", body).await
}

async fn mcp_info(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let info = state.get_mcp_connection_info().await;
    Json(json!({
        "name": "colab-dashboard",
        "version": env!("CARGO_PKG_VERSION"),
        "transport": ["http", "stdio"],
        "enabled": info.enabled,
        "require_approval": info.require_approval,
        "tools_count": 10
    }))
}

async fn mcp_rpc(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    let client_name = headers
        .get("x-mcp-client")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http-client")
        .to_string();

    match mcp::handle_jsonrpc(state, req, client_name).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[tokio::test]
    async fn health_and_models_endpoints_work() {
        let cfg = AppConfig {
            api_key: Some("secret-token".to_string()),
            auto_wake: false,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        let app = build_router(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();

        // /health is open
        let h = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(h.status(), 200);

        // /v1/models requires Bearer token
        let unauth = client
            .get(format!("http://{addr}/v1/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let authed = client
            .get(format!("http://{addr}/v1/models"))
            .bearer_auth("secret-token")
            .send()
            .await
            .unwrap();
        assert_eq!(authed.status(), 200);
        let body: Value = authed.json().await.unwrap();
        assert_eq!(body["object"], "list");
        assert!(body["data"].as_array().unwrap().len() >= 3);

        // /v1/services/status returns all 3 service states with boot progress
        let svc_status = client
            .get(format!("http://{addr}/v1/services/status"))
            .bearer_auth("secret-token")
            .send()
            .await
            .unwrap();
        assert_eq!(svc_status.status(), 200);
        let svc_body: Value = svc_status.json().await.unwrap();
        assert!(svc_body["services"]["qwen_vl"]["progress"]["stage"].is_string());

        // Sleeping service with auto_wake = false returns 503
        let chat = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .bearer_auth("secret-token")
            .json(&json!({"model": "qwen2.5-vl-7b-abliterated", "messages": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(chat.status(), 503);
    }

    // Ports come from `test_support` (outside the ephemeral range, unique per
    // process) so concurrent tests binding `:0` can never steal them between
    // reservation and `reconcile_servers` re-binding them.
    async fn pick_free_port() -> u16 {
        crate::test_support::unique_free_port()
    }

    async fn pick_distinct_free_ports<const N: usize>() -> [u16; N] {
        crate::test_support::unique_free_ports::<N>()
    }

    #[tokio::test]
    async fn mcp_port_runs_independently_and_hot_rebinds() {
        let [api_port, mcp_port_1, mcp_port_2] = pick_distinct_free_ports::<3>().await;

        let cfg = AppConfig {
            api_port,
            mcp_port: mcp_port_1,
            ..Default::default()
        };
        let state = AppState::new(cfg);

        reconcile_servers(Arc::clone(&state), api_port, mcp_port_1)
            .await
            .expect("initial bind should succeed");

        // Fresh connection per request: the listeners are torn down and re-bound between
        // requests, and a pooled keep-alive connection to the old (gracefully closing) server
        // can be reused and reset, which is not what this test is checking.
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .unwrap();

        // API port serves /v1/models but NOT /mcp when ports differ
        let models = client
            .get(format!("http://127.0.0.1:{api_port}/v1/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(models.status(), 200);
        let api_mcp = client
            .get(format!("http://127.0.0.1:{api_port}/mcp"))
            .send()
            .await
            .unwrap();
        assert_eq!(api_mcp.status(), 404);

        // Dedicated MCP port serves /mcp
        let mcp1 = client
            .get(format!("http://127.0.0.1:{mcp_port_1}/mcp"))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp1.status(), 200);

        // Live hot-rebind MCP to mcp_port_2
        reconcile_servers(Arc::clone(&state), api_port, mcp_port_2)
            .await
            .expect("hot-rebind to new mcp_port should succeed");

        let mcp2 = client
            .get(format!("http://127.0.0.1:{mcp_port_2}/mcp"))
            .send()
            .await
            .unwrap();
        assert_eq!(mcp2.status(), 200);
        assert!(client
            .get(format!("http://127.0.0.1:{mcp_port_1}/mcp"))
            .send()
            .await
            .is_err());

        // Live hot-rebind to shared mode (mcp_port == api_port)
        reconcile_servers(Arc::clone(&state), api_port, api_port)
            .await
            .expect("shared port rebind should succeed");

        let shared_mcp = client
            .get(format!("http://127.0.0.1:{api_port}/mcp"))
            .send()
            .await
            .unwrap();
        assert_eq!(shared_mcp.status(), 200);
        assert!(client
            .get(format!("http://127.0.0.1:{mcp_port_2}/mcp"))
            .send()
            .await
            .is_err());
    }

    /// A streamed OpenAI-compatible completion must count as in-flight (blocking the
    /// idle-timeout watchdog) until its body has been fully delivered.
    #[tokio::test]
    async fn streaming_requests_are_tracked_in_flight_until_body_completes() {
        let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel::<String>(4);
        let chunk_rx = Arc::new(tokio::sync::Mutex::new(Some(chunk_rx)));
        let mock_worker = Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(json!({"status": "ok", "service": "qwen_vl", "loaded": true, "stage": "ready"}))
                }),
            )
            .route(
            "/v1/chat/completions",
            post(move || {
                let chunk_rx = Arc::clone(&chunk_rx);
                async move {
                    let rx = chunk_rx.lock().await.take().expect("single upstream call");
                    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                        rx.recv()
                            .await
                            .map(|c| (Ok::<_, std::io::Error>(Bytes::from(c)), rx))
                    });
                    Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }),
        );
        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_worker).await;
        });

        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw = build_router(Arc::clone(&state));
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });

        assert_eq!(state.request_activity(ServiceId::QwenVl).in_flight, 0);
        let mut resp = reqwest::Client::new()
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .json(&json!({"stream": true, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        chunk_tx.send("data: {\"x\":1}\n\n".into()).await.unwrap();
        let first = resp.chunk().await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&first).contains("\"x\":1"));
        assert_eq!(
            state.request_activity(ServiceId::QwenVl).in_flight,
            1,
            "open stream must be tracked as in flight"
        );

        chunk_tx.send("data: [DONE]\n\n".into()).await.unwrap();
        drop(chunk_tx);
        while resp.chunk().await.unwrap().is_some() {}
        // The guard drops when the server finishes the body; allow the server task to run.
        for _ in 0..50 {
            if state.request_activity(ServiceId::QwenVl).in_flight == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let activity = state.request_activity(ServiceId::QwenVl);
        assert_eq!(activity.in_flight, 0);
        assert!(activity.last_finished_at.is_some());

        gw_handle.abort();
        mock_handle.abort();
    }

    /// Anthropic /messages: a request rejected by validation never reaches the VM and must
    /// not count as activity; a valid one is tracked until its body is delivered.
    #[tokio::test]
    async fn anthropic_messages_tracked_in_flight_only_after_validation() {
        let mock_worker = Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(json!({"status": "ok", "service": "qwen_vl", "loaded": true, "stage": "ready"}))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    Json(json!({
                        "id": "chatcmpl-a",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 1, "completion_tokens": 1}
                    }))
                }),
            );
        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_worker).await;
        });
        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw = build_router(Arc::clone(&state));
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });
        let client = reqwest::Client::new();

        let bad = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .body("not json")
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 400);
        let _ = bad.bytes().await;
        let activity = state.request_activity(ServiceId::QwenVl);
        assert_eq!(activity.in_flight, 0);
        assert!(
            activity.last_finished_at.is_none(),
            "rejected request must not reset the idle timer"
        );

        let ok = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({"model": "m", "max_tokens": 8, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        let _ = ok.bytes().await.unwrap();
        for _ in 0..50 {
            if state.request_activity(ServiceId::QwenVl).last_finished_at.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let activity = state.request_activity(ServiceId::QwenVl);
        assert_eq!(activity.in_flight, 0);
        assert!(activity.last_finished_at.is_some());

        gw_handle.abort();
        mock_handle.abort();
    }

    #[tokio::test]
    async fn proxy_forwards_mock_worker_and_marks_dead_tunnel_error() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mock_loaded = Arc::new(AtomicBool::new(true));
        let mock_loaded_health = Arc::clone(&mock_loaded);

        let mock_worker = Router::new()
            .route(
                "/health",
                get(move || {
                    let loaded = mock_loaded_health.load(Ordering::Relaxed);
                    async move {
                        Json(json!({
                            "status": if loaded { "ok" } else { "loading" },
                            "service": "qwen_vl",
                            "model": "test-model",
                            "loaded": loaded,
                            "stage": if loaded { "ready" } else { "downloading" },
                            "percent": if loaded { 100.0 } else { 40.0 },
                            "detail": "test",
                            "error": null,
                            "device": "cpu"
                        }))
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    Json(json!({
                        "id": "chatcmpl-test",
                        "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok" }, "finish_reason": "stop" }]
                    }))
                }),
            );

        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_worker).await;
        });

        let cfg = AppConfig {
            auto_wake: false,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }

        let gw = build_router(Arc::clone(&state));
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });

        let client = reqwest::Client::new();

        // 1. Healthy mock worker -> 200
        let ok_resp = client
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .json(&json!({"messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), 200);
        let ok_body: Value = ok_resp.json().await.unwrap();
        assert_eq!(ok_body["choices"][0]["message"]["content"], "ok");

        // 2. Loading mock worker -> 503
        mock_loaded.store(false, Ordering::Relaxed);
        let loading_resp = client
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .json(&json!({"messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(loading_resp.status(), 503);

        // 3. Dead mock worker / closed port -> 502 + ServiceStatus::Error + tunnel_connected=false
        mock_handle.abort();
        let dead_port = pick_free_port().await;
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = dead_port;
        }
        let dead_resp = client
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .json(&json!({"messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(dead_resp.status(), 502);
        let rt_after = state.services.read().await.get(&ServiceId::QwenVl).unwrap().clone();
        assert_eq!(rt_after.status, ServiceStatus::Error);
        assert!(!rt_after.tunnel_connected);
    }

    #[derive(Clone, Default)]
    struct LogCapture(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for LogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
        type Writer = LogCapture;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    /// Process-wide capture. A scoped `set_default` is flaky here because other tests hit the
    /// same callsites on other threads while no subscriber is installed (cached interest), so
    /// install one global JSON subscriber and let each test filter by its own unique ids.
    fn global_log_capture() -> LogCapture {
        static CAPTURE: std::sync::OnceLock<LogCapture> = std::sync::OnceLock::new();
        CAPTURE
            .get_or_init(|| {
                let capture = LogCapture::default();
                let subscriber = tracing_subscriber::fmt()
                    .json()
                    .with_writer(capture.clone())
                    .with_current_span(false)
                    .finish();
                tracing::subscriber::set_global_default(subscriber)
                    .expect("no other test may install a global tracing subscriber");
                capture
            })
            .clone()
    }

    #[tokio::test]
    async fn request_id_is_forwarded_upstream_and_upstream_failures_are_logged_with_it() {
        let seen: Arc<std::sync::Mutex<Vec<Option<String>>>> = Arc::default();
        let seen_w = Arc::clone(&seen);
        let mock_worker = Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(json!({
                        "status": "ok", "service": "qwen_vl", "model": "test-model",
                        "loaded": true, "stage": "ready", "percent": 100.0,
                        "detail": "test", "error": null, "device": "cpu"
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |headers: HeaderMap| {
                    let seen = Arc::clone(&seen_w);
                    async move {
                        seen.lock().unwrap().push(
                            headers
                                .get("x-request-id")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string),
                        );
                        Json(json!({"id": "x", "choices": []}))
                    }
                }),
            );
        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_worker).await;
        });

        let capture = global_log_capture();

        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }
        let gw = build_router(Arc::clone(&state));
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });
        let client = reqwest::Client::new();

        let body = json!({"messages": [{"role": "user", "content": "hi"}]});
        let ok = client
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .header("x-request-id", "corr-ok-1")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        assert_eq!(
            seen.lock().unwrap().first().cloned().flatten().as_deref(),
            Some("corr-ok-1"),
            "gateway must forward x-request-id to the worker"
        );

        // Dead worker -> upstream failure must be logged with req_id/service and counted.
        mock_handle.abort();
        let dead_port = pick_free_port().await;
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = dead_port;
        }
        let dead = client
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .header("x-request-id", "corr-dead-2")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(dead.status().is_server_error());

        let out = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        let line = out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| {
                v["fields"]["message"] == "api.service_not_ready"
                    && v["fields"]["req_id"] == "corr-dead-2"
            })
            .unwrap_or_else(|| panic!("no correlated upstream failure log in:\n{out}"));
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["fields"]["service"], "qwen_vl");
        assert_eq!(line["fields"]["code"], "tunnel_unhealthy");
        eprintln!("SERVICE_NOT_READY_LOG_EVIDENCE={line}");

        // A failed worker call (post-readiness) is logged with the ambient id, redacted, and counted.
        scope_request_id(
            Some("corr-direct-3".into()),
            mark_upstream_error(
                &state,
                ServiceId::QwenVl,
                "Upstream worker `qwen_vl` unreachable: connection refused".into(),
            ),
        )
        .await;
        let out = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        let failed = out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| {
                v["fields"]["message"] == "api.upstream_failed"
                    && v["fields"]["req_id"] == "corr-direct-3"
            })
            .unwrap_or_else(|| panic!("no api.upstream_failed log in:\n{out}"));
        assert_eq!(failed["fields"]["req_id"], "corr-direct-3");
        assert_eq!(failed["fields"]["service"], "qwen_vl");
        eprintln!("UPSTREAM_FAILED_LOG_EVIDENCE={failed}");

        let health: Value = client
            .get(format!("http://{gw_addr}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(health["metrics"]["upstream_errors_total"].as_u64().unwrap_or(0) >= 1);
    }

    #[tokio::test]
    async fn voices_endpoint_returns_consistent_schema() {
        let state = AppState::new(AppConfig::default());
        let app = build_router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        // Sleeping fallback schema
        let resp = client
            .get(format!("http://{addr}/v1/voices"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.unwrap();
        assert!(body["model_id"].is_string());
        assert!(body["default_voice"].is_string());
        let voices = body["voices"].as_array().unwrap();
        assert!(!voices.is_empty());
        assert!(voices[0]["model_id"].is_string());
        assert!(voices[0]["voices"].is_array());

        // Mock upstream /v1/voices when Running
        let mock_tts = Router::new().route(
            "/v1/voices",
            get(|| async {
                Json(json!({
                    "model_id": "coqui-xtts-v2-tr",
                    "default_voice": "Claribel Dervla",
                    "voices": [{ "model_id": "coqui-xtts-v2-tr", "name": "XTTS", "default_voice": "Claribel Dervla", "voices": ["Claribel Dervla"], "supports_voice_clone": true }]
                }))
            }),
        );
        let tts_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tts_port = tts_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(tts_listener, mock_tts).await;
        });
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::TtsTr).unwrap();
            rt.status = ServiceStatus::Running;
            rt.local_port = tts_port;
        }
        let live_resp = client
            .get(format!("http://{addr}/v1/voices"))
            .send()
            .await
            .unwrap();
        assert_eq!(live_resp.status(), 200);
        let live_body: Value = live_resp.json().await.unwrap();
        assert_eq!(live_body["model_id"], "coqui-xtts-v2-tr");
        assert_eq!(live_body["default_voice"], "Claribel Dervla");
    }

    #[tokio::test]
    async fn streaming_upstream_header_timeout_returns_504_upstream_timeout() {
        struct EnvRestore {
            prev: Option<std::ffi::OsString>,
        }
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                match self.prev.take() {
                    Some(v) => std::env::set_var("COLAB_UPSTREAM_TIMEOUT_SECS", v),
                    None => std::env::remove_var("COLAB_UPSTREAM_TIMEOUT_SECS"),
                }
            }
        }

        let _env_guard = crate::env_check::UPSTREAM_TIMEOUT_ENV_LOCK.lock().await;
        let _restore = EnvRestore {
            prev: std::env::var_os("COLAB_UPSTREAM_TIMEOUT_SECS"),
        };
        std::env::set_var("COLAB_UPSTREAM_TIMEOUT_SECS", "1");

        let slow_worker = Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(json!({
                        "status": "ok",
                        "service": "qwen_vl",
                        "model": "test-model",
                        "loaded": true,
                        "stage": "ready",
                        "percent": 100.0
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    Json(json!({ "id": "late" }))
                }),
            );

        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, slow_worker).await;
        });

        let cfg = AppConfig {
            auto_wake: false,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }

        let gw = build_router(Arc::clone(&state));
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });

        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://{gw_addr}/v1/chat/completions"))
            .json(&json!({
                "stream": true,
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .send()
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["error"]["code"], "upstream_timeout");

        gw_handle.abort();
        mock_handle.abort();
    }

    #[tokio::test]
    async fn dual_prefixes_auth_headers_live_clear_and_prefix_error_envelopes() {
        let cfg = AppConfig {
            api_key: Some("sk-colab-unit-key-123".to_string()),
            auto_wake: false,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        let app = build_router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();

        // /health is unauthenticated
        assert_eq!(
            client.get(format!("http://{addr}/health")).send().await.unwrap().status(),
            200
        );

        // Missing key -> 401 with OpenAI vs Anthropic error envelopes
        let unauth_oai = client
            .get(format!("http://{addr}/openai/v1/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_oai.status(), 401);
        let unauth_oai_json: Value = unauth_oai.json().await.unwrap();
        assert_eq!(unauth_oai_json["error"]["code"], "invalid_api_key");

        let unauth_ant = client
            .get(format!("http://{addr}/anthropic/v1/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_ant.status(), 401);
        let unauth_ant_json: Value = unauth_ant.json().await.unwrap();
        assert_eq!(unauth_ant_json["type"], "error");
        assert_eq!(unauth_ant_json["error"]["type"], "authentication_error");

        // Case-insensitive Bearer works on /openai/v1 and /v1 and /mcp
        for url in [
            format!("http://{addr}/openai/v1/models"),
            format!("http://{addr}/v1/models"),
            format!("http://{addr}/mcp"),
        ] {
            let r = client
                .get(&url)
                .header(header::AUTHORIZATION, "bearer sk-colab-unit-key-123")
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200, "failed for {url}");
        }

        // Trimmed x-api-key works on /anthropic/v1/models and /openai/v1/models
        let ant_models = client
            .get(format!("http://{addr}/anthropic/v1/models"))
            .header("x-api-key", "  sk-colab-unit-key-123  ")
            .send()
            .await
            .unwrap();
        assert_eq!(ant_models.status(), 200);
        let ant_models_json: Value = ant_models.json().await.unwrap();
        assert_eq!(ant_models_json["has_more"], false);
        assert_eq!(ant_models_json["data"][0]["type"], "model");

        let oai_xkey = client
            .get(format!("http://{addr}/openai/v1/models"))
            .header("x-api-key", "sk-colab-unit-key-123")
            .send()
            .await
            .unwrap();
        assert_eq!(oai_xkey.status(), 200);

        // Conflicting / malformed / empty headers rejected with 401
        let conflict = client
            .get(format!("http://{addr}/openai/v1/models"))
            .header(header::AUTHORIZATION, "Bearer sk-colab-unit-key-123")
            .header("x-api-key", "wrong-key")
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), 401);

        let basic_auth = client
            .get(format!("http://{addr}/openai/v1/models"))
            .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
            .send()
            .await
            .unwrap();
        assert_eq!(basic_auth.status(), 401);

        let empty_xkey = client
            .get(format!("http://{addr}/anthropic/v1/models"))
            .header("x-api-key", "")
            .send()
            .await
            .unwrap();
        assert_eq!(empty_xkey.status(), 401);

        // Cross-prefix isolation -> 404
        assert_eq!(
            client
                .post(format!("http://{addr}/openai/v1/messages"))
                .header(header::AUTHORIZATION, "Bearer sk-colab-unit-key-123")
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(
            client
                .post(format!("http://{addr}/anthropic/v1/chat/completions"))
                .header("x-api-key", "sk-colab-unit-key-123")
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );

        // Live clearing api_key unlocks routers immediately
        {
            let mut cfg_guard = state.config.write().await;
            cfg_guard.api_key = None;
        }
        assert_eq!(
            client
                .get(format!("http://{addr}/openai/v1/models"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .get(format!("http://{addr}/anthropic/v1/models"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );

        gw_handle.abort();
    }

    #[tokio::test]
    async fn port_rebind_conflict_restores_previous_listener() {
        let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        let [api_port, mcp_port] = pick_distinct_free_ports::<2>().await;

        let state = AppState::new(AppConfig {
            api_port,
            mcp_port,
            ..Default::default()
        });
        reconcile_servers(Arc::clone(&state), api_port, mcp_port)
            .await
            .expect("initial bind should succeed");

        let conflict_res = reconcile_servers(Arc::clone(&state), busy_port, mcp_port).await;
        assert!(conflict_res.is_err());

        // Previous listener must be restored
        let client = reqwest::Client::new();
        let health = client
            .get(format!("http://127.0.0.1:{api_port}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);
    }

    /// A port we just stopped listening on can stay bound for a moment when a
    /// concurrently spawned child process (colab CLI, ssh tunnel, ...) inherited
    /// the listener fd between fork and exec. Restoring the previous listener
    /// after a failed rebind must retry instead of silently leaving the API down.
    #[tokio::test]
    async fn restore_previous_servers_retries_while_port_is_briefly_held() {
        let api_port = crate::test_support::unique_free_port();
        let addr = SocketAddr::from(([127, 0, 0, 1], api_port));
        let state = AppState::new(AppConfig {
            api_port,
            mcp_port: api_port,
            ..Default::default()
        });

        // Simulate the inherited fd: another socket keeps listening on the port
        // for ~100ms, then goes away.
        let holder = std::net::TcpListener::bind(addr).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(holder);
        });

        {
            let mut guard = state.http_servers.lock().await;
            restore_previous_servers(&state, &mut guard, Some(api_port), true, None).await;
            assert_eq!(
                guard.api_port,
                Some(api_port),
                "previous API listener must be restored once the port frees up"
            );
        }
        release.join().unwrap();

        let health = reqwest::Client::new()
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);
    }

    #[tokio::test]
    async fn anthropic_messages_validation_translation_tools_vision_stream_and_count_tokens() {
        use tokio::sync::Mutex as TokioMutex;

        let captured_requests: Arc<TokioMutex<Vec<Value>>> = Arc::new(TokioMutex::new(Vec::new()));
        let captured_clone = Arc::clone(&captured_requests);

        let mock_worker = Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(json!({
                        "status": "ok",
                        "service": "qwen_vl",
                        "model": "test-model",
                        "loaded": true,
                        "stage": "ready",
                        "percent": 100.0
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |Json(body): Json<Value>| {
                    let cap = Arc::clone(&captured_clone);
                    async move {
                        cap.lock().await.push(body.clone());
                        let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                        let has_tools = body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
                        let last_role = body["messages"]
                            .as_array()
                            .and_then(|m| m.last())
                            .and_then(|m| m["role"].as_str())
                            .unwrap_or("");

                        if is_stream {
                            // Emit split TCP SSE frames to exercise line buffering
                            let chunks: Vec<Result<Bytes, std::io::Error>> = if has_tools {
                                vec![
                                    Ok(Bytes::from("data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n")),
                                    Ok(Bytes::from("\ndata: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking \"},\"finish_reason\":null}]}\n\n")),
                                    Ok(Bytes::from("data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}}]},\"finish_reason\":null}]}\n\n")),
                                    Ok(Bytes::from("data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":8}}\n\n")),
                                    Ok(Bytes::from("data: [DONE]\n\n")),
                                ]
                            } else {
                                vec![
                                    Ok(Bytes::from("data: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hel")),
                                    Ok(Bytes::from("lo\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n")),
                                    Ok(Bytes::from("data: [DONE]\n\n")),
                                ]
                            };
                            return Response::builder()
                                .status(200)
                                .header(header::CONTENT_TYPE, "text/event-stream")
                                .body(Body::from_stream(futures_util::stream::iter(chunks)))
                                .unwrap();
                        }

                        if has_tools && last_role == "user" {
                            return Json(json!({
                                "id": "chatcmpl-tool",
                                "model": "test-model",
                                "choices": [{
                                    "index": 0,
                                    "message": {
                                        "role": "assistant",
                                        "content": null,
                                        "tool_calls": [{
                                            "id": "call_abc",
                                            "type": "function",
                                            "function": { "name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}" }
                                        }]
                                    },
                                    "finish_reason": "tool_calls"
                                }],
                                "usage": { "prompt_tokens": 10, "completion_tokens": 6 }
                            }))
                            .into_response();
                        }

                        Json(json!({
                            "id": "chatcmpl-text",
                            "model": "test-model",
                            "choices": [{
                                "index": 0,
                                "message": { "role": "assistant", "content": "Sunny 22C" },
                                "finish_reason": "stop"
                            }],
                            "usage": { "prompt_tokens": 14, "completion_tokens": 4 }
                        }))
                        .into_response()
                    }
                }),
            );

        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_worker).await;
        });

        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        let gw = build_router(Arc::clone(&state));
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });

        let client = reqwest::Client::new();

        // 1. Sleeping service -> 503 with Anthropic error envelope
        let r_sleep = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_sleep.status(), 503);
        let sleep_json: Value = r_sleep.json().await.unwrap();
        assert_eq!(sleep_json["type"], "error");
        assert_eq!(sleep_json["error"]["type"], "api_error");

        // 2. Validation errors -> 400 Anthropic invalid_request_error
        for bad in [
            json!({"model": "m", "messages": [{"role": "user", "content": "no max"}]}),
            json!({"model": "m", "max_tokens": 64, "messages": []}),
            json!({"model": "m", "max_tokens": 64, "messages": [{"role": "system", "content": "bad"}]}),
        ] {
            let r_bad = client
                .post(format!("http://{gw_addr}/anthropic/v1/messages"))
                .json(&bad)
                .send()
                .await
                .unwrap();
            assert_eq!(r_bad.status(), 400);
            let bad_json: Value = r_bad.json().await.unwrap();
            assert_eq!(bad_json["type"], "error");
            assert_eq!(bad_json["error"]["type"], "invalid_request_error");
        }

        // 3. count_tokens returns input_tokens >= 1
        let r_cnt = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages/count_tokens"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "system": [{"type": "text", "text": "Be concise", "cache_control": {"type": "ephemeral"}}],
                "messages": [{"role": "user", "content": "Count my tokens please"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_cnt.status(), 200);
        let cnt_json: Value = r_cnt.json().await.unwrap();
        assert!(cnt_json["input_tokens"].as_u64().unwrap() >= 1);

        // Mark service Running with mock worker port
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }

        // 4. Non-streaming system array + base64 image + stop_sequences + stripped Anthropic fields + tool_use
        let r_tool = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "max_tokens": 128,
                "system": [{"type": "text", "text": "System framing", "cache_control": {"type": "ephemeral"}}],
                "stop_sequences": ["DONE_STOP"],
                "thinking": {"type": "enabled", "budget_tokens": 1024},
                "metadata": {"user_id": "u1"},
                "top_k": 20,
                "tools": [{
                    "name": "get_weather",
                    "description": "Weather lookup",
                    "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}
                }],
                "tool_choice": {"type": "any"},
                "messages": [{
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "Weather in Tokyo?"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}
                    ]
                }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_tool.status(), 200);
        let tool_resp: Value = r_tool.json().await.unwrap();
        assert_eq!(tool_resp["type"], "message");
        assert_eq!(tool_resp["stop_reason"], "tool_use");
        assert_eq!(tool_resp["content"][0]["type"], "tool_use");
        assert_eq!(tool_resp["content"][0]["name"], "get_weather");
        assert_eq!(tool_resp["content"][0]["input"]["city"], "Tokyo");

        let sent1 = captured_requests.lock().await.last().unwrap().clone();
        assert_eq!(sent1["messages"][0]["role"], "system");
        assert_eq!(sent1["messages"][0]["content"], "System framing");
        assert_eq!(sent1["messages"][1]["content"][1]["type"], "image_url");
        assert_eq!(sent1["messages"][1]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(sent1["stop"], json!(["DONE_STOP"]));
        assert_eq!(sent1["tool_choice"], "required");
        assert!(sent1.get("thinking").is_none());
        assert!(sent1.get("metadata").is_none());
        assert!(sent1.get("top_k").is_none());

        // 5. tool_result follow-up omits empty user turn
        let r_res = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "max_tokens": 128,
                "messages": [
                    {"role": "user", "content": "Weather in Tokyo?"},
                    {"role": "assistant", "content": [{"type": "tool_use", "id": "call_abc", "name": "get_weather", "input": {"city": "Tokyo"}}]},
                    {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "call_abc", "content": [{"type": "text", "text": "Sunny 22C"}]}]}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_res.status(), 200);
        let res_json: Value = r_res.json().await.unwrap();
        assert_eq!(res_json["stop_reason"], "end_turn");
        assert_eq!(res_json["content"][0]["text"], "Sunny 22C");
        let sent2 = captured_requests.lock().await.last().unwrap().clone();
        assert_eq!(sent2["messages"].as_array().unwrap().last().unwrap()["role"], "tool");

        // 6. Streaming SSE with text + tool_use + split chunks
        let r_stream = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "max_tokens": 128,
                "stream": true,
                "tools": [{
                    "name": "read_file",
                    "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}
                }],
                "messages": [{"role": "user", "content": "Read Cargo.toml"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_stream.status(), 200);
        let sse_text = r_stream.text().await.unwrap();
        assert!(sse_text.contains("event: message_start"));
        assert!(sse_text.contains("event: content_block_start"));
        assert!(sse_text.contains("\"type\":\"text_delta\""));
        assert!(sse_text.contains("\"type\":\"tool_use\""));
        assert!(sse_text.contains("\"type\":\"input_json_delta\""));
        assert!(sse_text.contains("event: content_block_stop"));
        assert!(sse_text.contains("event: message_delta"));
        assert!(sse_text.contains("\"stop_reason\":\"tool_use\""));
        assert!(sse_text.contains("event: message_stop"));

        // 7. Split TCP chunk text-only SSE
        let r_split = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "max_tokens": 64,
                "stream": true,
                "messages": [{"role": "user", "content": "Say hello"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_split.status(), 200);
        let split_text = r_split.text().await.unwrap();
        assert!(split_text.contains("\"text\":\"Hello\""));
        assert!(split_text.contains("\"stop_reason\":\"end_turn\""));

        gw_handle.abort();
        mock_handle.abort();
    }

    #[tokio::test]
    async fn anthropic_streaming_interleaved_parallel_tool_calls() {
        let mock_worker = Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(json!({
                        "status": "ok",
                        "service": "qwen_vl",
                        "model": "test-model",
                        "loaded": true,
                        "stage": "ready",
                        "percent": 100.0
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
                        Ok(Bytes::from("data: {\"id\":\"c_inter\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_w\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"ci\"}}]},\"finish_reason\":null}]}\n\n")),
                        Ok(Bytes::from("data: {\"id\":\"c_inter\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_t\",\"type\":\"function\",\"function\":{\"name\":\"get_time\",\"arguments\":\"{\\\"tz\"}}]},\"finish_reason\":null}]}\n\n")),
                        Ok(Bytes::from("data: {\"id\":\"c_inter\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"ty\\\": \\\"Osaka\\\"}\"}}]},\"finish_reason\":null}]}\n\n")),
                        Ok(Bytes::from("data: {\"id\":\"c_inter\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"\\\": \\\"UTC\\\"}\"}}]},\"finish_reason\":null}]}\n\n")),
                        Ok(Bytes::from("data: {\"id\":\"c_inter\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":9}}\n\n")),
                        Ok(Bytes::from("data: [DONE]\n\n")),
                    ];
                    Response::builder()
                        .status(200)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(futures_util::stream::iter(chunks)))
                        .unwrap()
                }),
            );

        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_worker).await;
        });

        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        {
            let mut services = state.services.write().await;
            let rt = services.get_mut(&ServiceId::QwenVl).unwrap();
            rt.status = ServiceStatus::Running;
            rt.tunnel_connected = true;
            rt.local_port = mock_port;
        }

        let gw = build_router(Arc::clone(&state));
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });

        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://{gw_addr}/anthropic/v1/messages"))
            .json(&json!({
                "model": "qwen25-vl-7b-abliterated",
                "max_tokens": 128,
                "stream": true,
                "tools": [
                    {"name": "get_weather", "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}},
                    {"name": "get_time", "input_schema": {"type": "object", "properties": {"tz": {"type": "string"}}}}
                ],
                "messages": [{"role": "user", "content": "Weather in Osaka and UTC time?"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let sse_text = resp.text().await.unwrap();

        let mut events: Vec<(String, Value)> = Vec::new();
        let mut cur_event = String::new();
        for line in sse_text.lines() {
            if let Some(ev) = line.strip_prefix("event: ") {
                cur_event = ev.trim().to_string();
            } else if let Some(data) = line.strip_prefix("data: ") {
                let parsed: Value = serde_json::from_str(data.trim()).unwrap();
                events.push((cur_event.clone(), parsed));
            }
        }

        assert_eq!(events.first().unwrap().0, "message_start");
        assert_eq!(events.last().unwrap().0, "message_stop");

        let mut open_idx: Option<u64> = None;
        let mut blocks: std::collections::BTreeMap<u64, (String, String, String)> =
            std::collections::BTreeMap::new();
        let mut stop_reason = String::new();

        for (ev, payload) in &events {
            match ev.as_str() {
                "content_block_start" => {
                    assert!(open_idx.is_none(), "previous block was not closed before opening new block");
                    let idx = payload["index"].as_u64().unwrap();
                    open_idx = Some(idx);
                    assert_eq!(payload["content_block"]["type"], "tool_use");
                    let id = payload["content_block"]["id"].as_str().unwrap().to_string();
                    let name = payload["content_block"]["name"].as_str().unwrap().to_string();
                    assert!(!name.is_empty(), "tool_use block must have non-empty name");
                    blocks.insert(idx, (id, name, String::new()));
                }
                "content_block_delta" => {
                    let idx = payload["index"].as_u64().unwrap();
                    assert_eq!(open_idx, Some(idx), "delta emitted for non-open block");
                    assert_eq!(payload["delta"]["type"], "input_json_delta");
                    let part = payload["delta"]["partial_json"].as_str().unwrap();
                    blocks.get_mut(&idx).unwrap().2.push_str(part);
                }
                "content_block_stop" => {
                    let idx = payload["index"].as_u64().unwrap();
                    assert_eq!(open_idx, Some(idx), "stopped non-open block");
                    open_idx = None;
                }
                "message_delta" => {
                    stop_reason = payload["delta"]["stop_reason"].as_str().unwrap().to_string();
                }
                _ => {}
            }
        }

        assert!(open_idx.is_none());
        assert_eq!(stop_reason, "tool_use");
        assert_eq!(blocks.len(), 2);

        let (id0, name0, json0) = &blocks[&0];
        assert_eq!(id0, "call_w");
        assert_eq!(name0, "get_weather");
        assert_eq!(serde_json::from_str::<Value>(json0).unwrap(), json!({"city": "Osaka"}));

        let (id1, name1, json1) = &blocks[&1];
        assert_eq!(id1, "call_t");
        assert_eq!(name1, "get_time");
        assert_eq!(serde_json::from_str::<Value>(json1).unwrap(), json!({"tz": "UTC"}));

        gw_handle.abort();
        mock_handle.abort();
    }

    #[tokio::test]
    async fn status_endpoints_expose_vm_resources_and_clear_on_upstream_error() {
        use crate::state::VmResources;

        let state = AppState::new(AppConfig::default());
        {
            let mut services = state.services.write().await;
            let qwen = services.get_mut(&ServiceId::QwenVl).unwrap();
            qwen.status = ServiceStatus::Running;
            qwen.tunnel_connected = true;
            qwen.resources = Some(VmResources {
                gpu_name: Some("NVIDIA L4".to_string()),
                gpu_model: Some("NVIDIA L4".to_string()),
                vram_used_mb: Some(8704.0),
                vram_total_mb: Some(24576.0),
                vram_used_gb: Some(8.5),
                vram_total_gb: Some(24.0),
                ram_used_mb: Some(12288.0),
                ram_total_mb: Some(54272.0),
                ram_used_gb: Some(12.0),
                ram_total_gb: Some(53.0),
                disk_used_gb: Some(32.5),
                disk_total_gb: Some(200.0),
                cpu_cores: Some(12),
            });
        }

        let gw = build_router(Arc::clone(&state));
        let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw_addr = gw_listener.local_addr().unwrap();
        let gw_handle = tokio::spawn(async move {
            let _ = axum::serve(gw_listener, gw).await;
        });

        let client = reqwest::Client::new();
        for path in ["/health", "/v1/services/status", "/openai/v1/services/status"] {
            let body: Value = client
                .get(format!("http://{gw_addr}{path}"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(
                body["services"]["qwen_vl"]["resources"]["gpu_model"],
                "NVIDIA L4",
                "expected resources on {path}"
            );
            assert_eq!(body["services"]["qwen_vl"]["resources"]["cpu_cores"], 12);
            assert!(body["services"]["flux"]["resources"].is_null());
        }

        mark_upstream_error(&state, ServiceId::QwenVl, "upstream lost".to_string()).await;
        let after: Value = client
            .get(format!("http://{gw_addr}/v1/services/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(after["services"]["qwen_vl"]["status"], "error");
        assert!(after["services"]["qwen_vl"]["resources"].is_null());

        gw_handle.abort();
    }

    #[tokio::test]
    async fn ensure_service_ready_single_flight_waits_for_starting_transition() {
        let cfg = AppConfig {
            auto_wake: true,
            ..Default::default()
        };
        let state = AppState::new(cfg);
        {
            let mut services = state.services.write().await;
            let flux = services.get_mut(&ServiceId::Flux).unwrap();
            flux.status = ServiceStatus::Starting;
            flux.local_port = 18999;
        }

        let st_wait = Arc::clone(&state);
        let waiter = tokio::spawn(async move { ensure_service_ready(&st_wait, ServiceId::Flux).await });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        {
            let mut services = state.services.write().await;
            services.get_mut(&ServiceId::Flux).unwrap().status = ServiceStatus::Running;
        }
        state.emit_service_state(ServiceId::Flux).await;

        let port = waiter.await.unwrap().expect("waiter should resolve when Running");
        assert_eq!(port, 18999);
    }

    #[tokio::test]
    async fn correlation_id_and_runtime_metrics_track_requests_and_errors() {
        let state = AppState::new(AppConfig {
            auto_wake: false,
            ..Default::default()
        });
        let app = build_router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();

        // 1. Auto-generated x-request-id when omitted
        let r1 = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 200);
        let gen_id = r1
            .headers()
            .get("x-request-id")
            .expect("x-request-id header should be attached")
            .to_str()
            .unwrap()
            .to_string();
        assert!(gen_id.starts_with("req-"), "unexpected request id: {gen_id}");

        // 2. Client-supplied x-request-id echoed back & sleeping 503 increments error counter
        let err_resp = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .header("x-request-id", "trace-e2e-42")
            .json(&json!({"model": "qwen2.5-vl-7b-abliterated", "messages": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(err_resp.status(), 503);
        assert_eq!(
            err_resp
                .headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok()),
            Some("trace-e2e-42")
        );

        let r2: Value = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(r2["metrics"]["http_requests_total"].as_u64().unwrap() >= 3);
        assert_eq!(r2["metrics"]["http_errors_total"].as_u64(), Some(1));

        handle.abort();
    }
}
