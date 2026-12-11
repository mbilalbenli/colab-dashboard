//! `/blender/v1/*` gateway and the Blender pre-stop hook.
//!
//! The router is nested into the API router next to (not inside) the CORS-enabled inference
//! routes, so no CORS header is ever added here. Every route sits behind [`blender_guard`]:
//! loopback `Host` allowlist, no browser (`Origin` / cross-site `Sec-Fetch-Site`), and a Bearer
//! token compared in constant time against the separate Blender key
//! ([`AppState::blender_api_key`]; empty = gateway closed).
//!
//! Proxying never wakes the VM and never changes the service status (the watchdog owns that):
//! only `POST /start` starts Blender. The worker is reached on `127.0.0.1:<local_port>` with the
//! per-launch worker token; the client's `Authorization`/`Cookie` never leave this process.

use crate::config::{GpuType, ServiceId};
use crate::gateway::hold_until_body_done;
use crate::state::{AppState, BlenderRuntimeMeta, LogLevel, RescueInfo, ServiceStatus};
use axum::body::Body;
use axum::extract::{Path as AxPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Version of the `/blender/v1` wire contract, reported by `GET /status`. The CLI refuses a
/// different major version ("reinstall the CLI shortcut / skill").
pub const API_VERSION: u64 = 1;

/// Largest client `PUT /files` body (the worker enforces the same limit).
pub const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
/// Largest rescue file downloaded before a stop, and largest file `/restore` streams back.
pub const MAX_RESCUE_BYTES: u64 = 512 * 1024 * 1024;
/// Largest `.deps.json` kept next to a rescue file.
const MAX_DEPS_BYTES: u64 = 16 * 1024 * 1024;
/// Upper bound for `wait_secs` on job routes (the worker clamps to the same value).
const MAX_WAIT_SECS: u64 = 55;
/// Upper bound for `timeout_secs` of `POST /flush`.
const MAX_FLUSH_SECS: u64 = 120;
/// Workspace autosave the worker writes after each mutating op (see the worker contract).
const AUTOSAVE_NAME: &str = ".autosave.blend";
const AUTOSAVE_DEPS_NAME: &str = ".autosave.deps.json";
/// Name `/restore` uploads the rescue file under before opening it (workspace root).
pub const RESTORE_UPLOAD_NAME: &str = ".restore.blend";
/// Query keys forwarded to the worker; everything else is dropped.
/// How long `POST /start` waits for a spawned start to leave Sleeping/Error before answering.
const START_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

const QUERY_ALLOWLIST: [&str; 3] = ["wait_secs", "prefix", "root"];

// ---------------------------------------------------------------------------------------------
// Environment (injectable for tests)
// ---------------------------------------------------------------------------------------------

/// Per-route upstream time limits (§2.6). Tests shrink them.
#[derive(Debug, Clone)]
pub(crate) struct GatewayTimeouts {
    /// Added to `wait_secs` for `POST /jobs` and `GET /jobs/:id`.
    pub job_slack: Duration,
    pub delete: Duration,
    pub scene: Duration,
    pub list: Duration,
    /// Added to the requested `timeout_secs` of `POST /flush`.
    pub flush_slack: Duration,
    /// File transfers: abort when no byte moved for this long.
    pub idle: Duration,
    /// File transfers: total cap is `file_base + size / 256 KiB` seconds.
    pub file_base: Duration,
    /// Fresh `/health` reads (stop check, pre-stop).
    pub health: Duration,
}

impl Default for GatewayTimeouts {
    fn default() -> Self {
        Self {
            job_slack: Duration::from_secs(20),
            delete: Duration::from_secs(15),
            scene: Duration::from_secs(30),
            list: Duration::from_secs(30),
            flush_slack: Duration::from_secs(20),
            idle: Duration::from_secs(60),
            file_base: Duration::from_secs(120),
            health: Duration::from_secs(3),
        }
    }
}

impl GatewayTimeouts {
    fn file_total(&self, size: u64) -> Duration {
        self.file_base + Duration::from_secs(size / (256 * 1024))
    }
}

/// Captured output of one `colab` CLI call.
#[derive(Debug, Clone, Default)]
pub(crate) struct ColabOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Runs `colab` CLI commands for the tunnel-less rescue path. Injected so tests never reach the
/// real google-colab-cli.
pub(crate) trait ColabRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        state: &'a Arc<AppState>,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<ColabOutput, String>>;

    /// How a local path is spelled on the `colab` command line (WSL translates it).
    fn local_path(&self, path: &Path) -> String {
        path.display().to_string()
    }
}

/// Production runner: the resolved `colab` CLI with the active account's auth, in its own
/// session, killed (whole group) on timeout or when the caller is dropped.
pub(crate) struct CliColabRunner;

impl ColabRunner for CliColabRunner {
    fn run<'a>(
        &'a self,
        state: &'a Arc<AppState>,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<ColabOutput, String>> {
        Box::pin(async move {
            use std::process::Stdio;
            use tokio::io::AsyncWriteExt;
            let invoker = crate::colab::resolve_colab_invoker().ok_or_else(|| {
                "google-colab-cli (`colab`) not found in PATH (or WSL2 on Windows)".to_string()
            })?;
            let auth = state.active_account_context().await;
            let mut cmd = invoker.build_command();
            crate::process::configure_detached_session(&mut cmd);
            crate::colab::apply_non_interactive_ssh_env(&mut cmd, false);
            invoker.apply_auth_to_command(&mut cmd, auth.as_ref());
            cmd.args(&args)
                .stdin(if stdin.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("Failed to spawn `{}`: {e}", invoker.display_path()))?;
            let mut guard = crate::process::ProcessGroupDropGuard::new_tracked(
                child.id(),
                Arc::clone(&state.child_pgids),
            );
            if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
                tokio::spawn(async move {
                    let _ = pipe.write_all(&data).await;
                    let _ = pipe.shutdown().await;
                });
            }
            let cmd_name = args.first().cloned().unwrap_or_default();
            match tokio::time::timeout(timeout, child.wait_with_output()).await {
                Ok(Ok(out)) => {
                    guard.disarm();
                    Ok(ColabOutput {
                        success: out.status.success(),
                        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    })
                }
                // Dropping `guard` kills the group.
                Ok(Err(e)) => Err(format!("`colab {cmd_name}` failed: {e}")),
                Err(_) => Err(format!(
                    "`colab {cmd_name}` timed out after {}s",
                    timeout.as_secs()
                )),
            }
        })
    }

    fn local_path(&self, path: &Path) -> String {
        match crate::colab::resolve_colab_invoker() {
            Some(inv) => inv.format_local_path(path),
            None => path.display().to_string(),
        }
    }
}

/// Everything the gateway and the pre-stop hook need besides `AppState`.
#[derive(Clone)]
pub(crate) struct GatewayEnv {
    /// `<app_cache>/blender-rescue` (see [`rescue_dir`]).
    pub rescue_dir: PathBuf,
    pub max_rescue_bytes: u64,
    pub max_upload_bytes: u64,
    pub runner: Arc<dyn ColabRunner>,
    /// Replaces [`PreStopReason::budget`] (tests).
    pub budget_override: Option<Duration>,
    pub timeouts: GatewayTimeouts,
}

impl GatewayEnv {
    pub(crate) fn production() -> Self {
        Self {
            rescue_dir: rescue_dir(),
            max_rescue_bytes: MAX_RESCUE_BYTES,
            max_upload_bytes: MAX_UPLOAD_BYTES,
            runner: Arc::new(CliColabRunner),
            budget_override: None,
            timeouts: GatewayTimeouts::default(),
        }
    }
}

/// Local directory for pre-stop rescue downloads: `<cache>/colab-dashboard/blender-rescue`.
/// Unit tests get a per-process temp dir so they never touch the user's cache.
pub fn rescue_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!(
            "colab-dashboard-test-blender-rescue-{}",
            std::process::id()
        ));
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("colab-dashboard")
        .join("blender-rescue")
}

/// Shared upstream client for the Blender worker: never uses a system proxy (the worker is on
/// loopback) and never follows redirects. `state.http_client` has neither guarantee.
fn upstream_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("blender upstream client")
    })
}

// ---------------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------------

/// Gateway error envelope, same shape as the worker's: `{"error":{code,message,retryable}}`.
fn gw_error(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
    retryable: bool,
) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "code": code,
                "message": message.into(),
                "retryable": retryable,
            }
        })),
    )
        .into_response()
}

fn bad_request(message: impl Into<String>) -> Response {
    gw_error(StatusCode::BAD_REQUEST, "invalid_request", message, false)
}

fn path_invalid(message: impl Into<String>) -> Response {
    gw_error(StatusCode::BAD_REQUEST, "path_invalid", message, false)
}

// ---------------------------------------------------------------------------------------------
// Guard
// ---------------------------------------------------------------------------------------------

/// State of [`blender_guard`]: the app state plus the port this listener is bound to (the
/// `Host` allowlist). `None` falls back to `config.api_port`.
#[derive(Clone)]
pub(crate) struct GuardCtx {
    pub state: Arc<AppState>,
    pub port: Option<u16>,
}

/// SHA-256 both sides and XOR-fold, so the comparison time does not depend on where the inputs
/// differ or on their lengths.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let da = Sha256::digest(a);
    let db = Sha256::digest(b);
    let diff = da
        .iter()
        .zip(db.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

fn host_allowed(headers: &HeaderMap, uri_authority: Option<&str>, port: u16) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = match (hosts.next(), hosts.next()) {
        (Some(h), None) => match h.to_str() {
            Ok(v) => v.trim().to_ascii_lowercase(),
            Err(_) => return false,
        },
        (None, _) => match uri_authority {
            // HTTP/2 carries the authority in the URI instead of a Host header.
            Some(a) => a.trim().to_ascii_lowercase(),
            None => return false,
        },
        _ => return false,
    };
    [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ]
    .contains(&host)
}

fn is_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
        .unwrap_or(false)
}

/// Guard for every `/blender/v1` route (S2). Order: Host allowlist, browser signals, key
/// configured, exactly one Bearer header compared in constant time (`x-api-key` is not
/// accepted), JSON content type on POST.
pub(crate) async fn blender_guard(
    State(ctx): State<GuardCtx>,
    req: Request,
    next: Next,
) -> Response {
    let port = match ctx.port {
        Some(p) => p,
        None => ctx.state.config.read().await.api_port,
    };
    let headers = req.headers();
    let authority = req.uri().authority().map(|a| a.as_str().to_string());
    if !host_allowed(headers, authority.as_deref(), port) {
        return gw_error(
            StatusCode::FORBIDDEN,
            "host_forbidden",
            "The Blender gateway only answers requests addressed to 127.0.0.1, localhost or [::1] on its own port.",
            false,
        );
    }
    if headers.contains_key(header::ORIGIN) {
        return gw_error(
            StatusCode::FORBIDDEN,
            "origin_forbidden",
            "Browser requests are not allowed on the Blender gateway.",
            false,
        );
    }
    if let Some(site) = headers.get("sec-fetch-site") {
        let is_none = site
            .to_str()
            .map(|s| s.trim().eq_ignore_ascii_case("none"))
            .unwrap_or(false);
        if !is_none {
            return gw_error(
                StatusCode::FORBIDDEN,
                "origin_forbidden",
                "Browser requests are not allowed on the Blender gateway.",
                false,
            );
        }
    }
    let expected = ctx.state.blender_api_key.trim();
    if expected.is_empty() {
        return gw_error(
            StatusCode::FORBIDDEN,
            "gateway_disabled",
            "The Blender gateway has no API key configured.",
            false,
        );
    }
    let mut auths = headers.get_all(header::AUTHORIZATION).iter();
    let token = match (auths.next(), auths.next()) {
        (Some(v), None) => v.to_str().ok().and_then(|raw| {
            let raw = raw.trim();
            if raw.len() > 7 && raw[..7].eq_ignore_ascii_case("bearer ") {
                Some(raw[7..].trim().to_string())
            } else {
                None
            }
        }),
        _ => None,
    };
    let authorized = match token {
        Some(t) if !t.is_empty() => constant_time_eq(t.as_bytes(), expected.as_bytes()),
        _ => false,
    };
    if !authorized {
        return gw_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Invalid or missing Blender API key (send exactly one `Authorization: Bearer <key>`).",
            false,
        );
    }
    if req.method() == Method::POST && !is_json_content_type(req.headers()) {
        return gw_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_request",
            "POST requests must use `Content-Type: application/json`.",
            false,
        );
    }
    next.run(req).await
}

// ---------------------------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------------------------

/// Routes under `/blender/v1` without the guard (see [`guarded_router`]).
pub fn router() -> Router<Arc<AppState>> {
    router_with(GatewayEnv::production())
}

pub(crate) fn router_with(env: GatewayEnv) -> Router<Arc<AppState>> {
    Router::new()
        .route("/status", get(status_handler))
        .route("/start", post(start_handler))
        .route("/stop", post(stop_handler))
        .route("/restore", post(restore_handler))
        .route("/jobs", post(jobs_create))
        .route("/jobs/:id", get(jobs_get).delete(jobs_delete))
        .route("/scene", get(scene_get))
        .route("/files", get(files_list))
        .route("/files/*path", get(files_get).put(files_put))
        .route("/flush", post(flush_handler))
        .layer(Extension(env))
}

/// The router as mounted by the API server: guard on every route and an own fallback, so an
/// unknown `/blender/v1/...` path never falls through to the CORS-enabled outer router.
pub(crate) fn guarded_router(state: Arc<AppState>, port: Option<u16>) -> Router<Arc<AppState>> {
    guarded_router_with(state, port, GatewayEnv::production())
}

pub(crate) fn guarded_router_with(
    state: Arc<AppState>,
    port: Option<u16>,
    env: GatewayEnv,
) -> Router<Arc<AppState>> {
    router_with(env)
        .route_layer(axum::middleware::from_fn_with_state(
            GuardCtx { state, port },
            blender_guard,
        ))
        .fallback(|| async {
            gw_error(
                StatusCode::NOT_FOUND,
                "not_found",
                "Unknown Blender gateway route.",
                false,
            )
        })
}

/// Path used in request logs: file names under `/blender/v1/files/` are never logged (S13).
pub fn log_path_template(path: &str) -> std::borrow::Cow<'_, str> {
    const FILES: &str = "/blender/v1/files/";
    if path.starts_with(FILES) {
        std::borrow::Cow::Borrowed("/blender/v1/files/{path}")
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

// ---------------------------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------------------------

/// Gateway copy of the worker's `validate_relpath` (S8/S9), applied after percent-decoding.
fn validate_relpath(path: &str, for_put: bool) -> Result<Vec<String>, String> {
    if path.is_empty() || path.len() > 1024 {
        return Err("path must be 1-1024 bytes".into());
    }
    if path
        .chars()
        .any(|c| c == '\0' || c.is_control() || c == '\\')
    {
        return Err("path contains a control character or backslash".into());
    }
    if path.starts_with('/') || path.starts_with('~') {
        return Err("path must be relative".into());
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Err("drive-letter paths are not allowed".into());
    }
    let mut segs = Vec::new();
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("empty, `.` or `..` path segment".into());
        }
        if for_put && seg.starts_with('.') {
            return Err("uploaded names must not start with `.`".into());
        }
        segs.push(seg.to_string());
    }
    Ok(segs)
}

fn validate_job_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Allowlisted, validated query pairs for the worker.
// The error is the ready-made HTTP reply (axum handler helper).
#[allow(clippy::result_large_err)]
fn filter_query(q: &HashMap<String, String>) -> Result<Vec<(String, String)>, Response> {
    let mut out = Vec::new();
    for key in QUERY_ALLOWLIST {
        let Some(val) = q.get(key) else { continue };
        match key {
            "wait_secs" => {
                let n: u64 = val
                    .trim()
                    .parse()
                    .map_err(|_| bad_request("`wait_secs` must be a non-negative integer"))?;
                out.push((key.to_string(), n.min(MAX_WAIT_SECS).to_string()));
            }
            "root" => {
                if !matches!(val.as_str(), "workspace" | "outputs" | "drive") {
                    return Err(bad_request("`root` must be workspace, outputs or drive"));
                }
                out.push((key.to_string(), val.clone()));
            }
            "prefix" => {
                let trimmed = val.trim_end_matches('/');
                if !trimmed.is_empty() {
                    validate_relpath(trimmed, false).map_err(path_invalid)?;
                }
                out.push((key.to_string(), val.clone()));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Parses a POST body as a JSON object; an empty body counts as `{}`.
// The error is the ready-made HTTP reply (axum handler helper).
#[allow(clippy::result_large_err)]
fn parse_json_object(body: &Bytes) -> Result<serde_json::Map<String, Value>, Response> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(bad_request("Request body must be a JSON object.")),
        Err(_) => Err(bad_request("Request body is not valid JSON.")),
    }
}

// ---------------------------------------------------------------------------------------------
// Upstream plumbing
// ---------------------------------------------------------------------------------------------

/// Running worker endpoint + token, or the 503 to return.
struct Upstream {
    port: u16,
    token: crate::state::WorkerToken,
}

// The error is the ready-made HTTP reply (axum handler helper).
#[allow(clippy::result_large_err)]
async fn running_upstream(state: &Arc<AppState>) -> Result<Upstream, Response> {
    let (status, port) = {
        let services = state.services.read().await;
        let rt = services.get(&ServiceId::Blender);
        (
            rt.map(|r| r.status).unwrap_or(ServiceStatus::Sleeping),
            rt.map(|r| r.local_port)
                .unwrap_or_else(|| ServiceId::Blender.default_local_port()),
        )
    };
    match status {
        ServiceStatus::Running => {}
        ServiceStatus::Starting => {
            return Err(gw_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "service_starting",
                "Blender is starting; retry when `status` reports running.",
                true,
            ))
        }
        _ => {
            return Err(gw_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "service_not_running",
                "Blender is not running. Start it with `colab-blender start`.",
                true,
            ))
        }
    }
    let Some(token) = state.blender_worker_token() else {
        return Err(gw_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "token_missing",
            "The Blender worker token is not available yet; retry shortly.",
            true,
        ));
    };
    Ok(Upstream { port, token })
}

fn worker_url(port: u16, segments: &[&str], query: &[(String, String)]) -> reqwest::Url {
    let mut url =
        reqwest::Url::parse(&format!("http://127.0.0.1:{port}/")).expect("loopback url is valid");
    {
        let mut segs = url.path_segments_mut().expect("http url has path segments");
        segs.clear();
        for s in segments {
            segs.push(s);
        }
    }
    if !query.is_empty() {
        let mut qp = url.query_pairs_mut();
        for (k, v) in query {
            qp.append_pair(k, v);
        }
    }
    url
}

fn upstream_request(
    method: Method,
    url: reqwest::Url,
    token: &crate::state::WorkerToken,
) -> reqwest::RequestBuilder {
    let m = reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let rb = upstream_client().request(m, url).header(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", token.expose()),
    );
    crate::gateway::with_request_id(rb)
}

fn upstream_failure(err: &reqwest::Error) -> Response {
    // `without_url`: the URL can carry a file name (S13).
    let (code, msg) = if err.is_timeout() {
        (
            "upstream_timeout",
            "The Blender worker did not answer in time.",
        )
    } else {
        ("upstream_unreachable", "The Blender worker is unreachable.")
    };
    tracing::warn!(
        req_id = crate::gateway::current_request_id()
            .as_deref()
            .unwrap_or("-"),
        code,
        "blender.upstream_failed"
    );
    gw_error(StatusCode::BAD_GATEWAY, code, msg, true)
}

fn timeout_failure() -> Response {
    tracing::warn!(
        req_id = crate::gateway::current_request_id()
            .as_deref()
            .unwrap_or("-"),
        code = "upstream_timeout",
        "blender.upstream_failed"
    );
    gw_error(
        StatusCode::BAD_GATEWAY,
        "upstream_timeout",
        "The Blender worker did not answer in time.",
        true,
    )
}

/// Builds the client response from a worker response: status passes through, only
/// `content-type`, `content-length` and `content-disposition` are copied.
fn relay_headers(resp: &reqwest::Response) -> (StatusCode, HeaderMap) {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut headers = HeaderMap::new();
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_DISPOSITION,
    ] {
        if let Some(v) = resp.headers().get(name.as_str()) {
            if let Ok(hv) = HeaderValue::from_bytes(v.as_bytes()) {
                headers.insert(name, hv);
            }
        }
    }
    (status, headers)
}

/// Worker body stream that fails after `idle` without a chunk or at `deadline`.
fn guarded_stream(
    resp: reqwest::Response,
    idle: Duration,
    deadline: tokio::time::Instant,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    let inner = Box::pin(resp.bytes_stream());
    futures_util::stream::unfold((inner, false), move |(mut s, done)| async move {
        if done {
            return None;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Some((
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "transfer time limit",
                )),
                (s, true),
            ));
        }
        match tokio::time::timeout(idle.min(deadline - now), s.next()).await {
            Ok(Some(Ok(b))) => Some((Ok(b), (s, false))),
            Ok(Some(Err(e))) => Some((Err(std::io::Error::other(e.without_url())), (s, true))),
            Ok(None) => None,
            Err(_) => Some((
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "transfer stalled",
                )),
                (s, true),
            )),
        }
    })
}

async fn relay_small(
    rb: reqwest::RequestBuilder,
    timeout: Duration,
    guard: crate::state::InflightRequestGuard,
) -> Response {
    let resp = match rb.timeout(timeout).send().await {
        Ok(r) => r,
        Err(e) => return upstream_failure(&e),
    };
    let (status, headers) = relay_headers(&resp);
    let deadline = tokio::time::Instant::now() + timeout;
    let body = Body::from_stream(guarded_stream(resp, timeout, deadline));
    let mut out = Response::new(body);
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    hold_until_body_done(out, guard)
}

// ---------------------------------------------------------------------------------------------
// Proxied routes
// ---------------------------------------------------------------------------------------------

async fn jobs_create(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    body: Bytes,
) -> Response {
    let obj = match parse_json_object(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let wait = obj
        .get("wait_secs")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(MAX_WAIT_SECS);
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let url = worker_url(up.port, &["v1", "blender", "jobs"], &[]);
    let rb = upstream_request(Method::POST, url, &up.token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    relay_small(
        rb,
        Duration::from_secs(wait) + env.timeouts.job_slack,
        guard,
    )
    .await
}

async fn jobs_get(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    AxPath(id): AxPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !validate_job_id(&id) {
        return gw_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid job id.",
            false,
        );
    }
    let query = match filter_query(&q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let wait = query
        .iter()
        .find(|(k, _)| k == "wait_secs")
        .and_then(|(_, v)| v.parse::<u64>().ok())
        .unwrap_or(0);
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let url = worker_url(up.port, &["v1", "blender", "jobs", &id], &query);
    let rb = upstream_request(Method::GET, url, &up.token);
    relay_small(
        rb,
        Duration::from_secs(wait) + env.timeouts.job_slack,
        guard,
    )
    .await
}

async fn jobs_delete(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    AxPath(id): AxPath<String>,
) -> Response {
    if !validate_job_id(&id) {
        return gw_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid job id.",
            false,
        );
    }
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let url = worker_url(up.port, &["v1", "blender", "jobs", &id], &[]);
    let rb = upstream_request(Method::DELETE, url, &up.token);
    relay_small(rb, env.timeouts.delete, guard).await
}

async fn scene_get(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
) -> Response {
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let url = worker_url(up.port, &["v1", "blender", "scene"], &[]);
    let rb = upstream_request(Method::GET, url, &up.token);
    relay_small(rb, env.timeouts.scene, guard).await
}

async fn files_list(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let query = match filter_query(&q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let url = worker_url(up.port, &["v1", "blender", "files"], &query);
    let rb = upstream_request(Method::GET, url, &up.token);
    relay_small(rb, env.timeouts.list, guard).await
}

async fn flush_handler(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    body: Bytes,
) -> Response {
    let obj = match parse_json_object(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let secs = obj
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_FLUSH_SECS)
        .min(MAX_FLUSH_SECS);
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let url = worker_url(up.port, &["v1", "blender", "flush"], &[]);
    let rb = upstream_request(Method::POST, url, &up.token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    relay_small(
        rb,
        Duration::from_secs(secs) + env.timeouts.flush_slack,
        guard,
    )
    .await
}

async fn files_get(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    AxPath(path): AxPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let segs = match validate_relpath(&path, false) {
        Ok(s) => s,
        Err(e) => return path_invalid(e),
    };
    let query = match filter_query(&q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let mut parts: Vec<&str> = vec!["v1", "blender", "files"];
    parts.extend(segs.iter().map(String::as_str));
    let url = worker_url(up.port, &parts, &query);
    let t = &env.timeouts;
    let resp =
        match tokio::time::timeout(t.idle, upstream_request(Method::GET, url, &up.token).send())
            .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return upstream_failure(&e),
            Err(_) => return timeout_failure(),
        };
    let size = resp.content_length().unwrap_or(0);
    let (status, headers) = relay_headers(&resp);
    let deadline = tokio::time::Instant::now() + t.file_total(size);
    let mut out = Response::new(Body::from_stream(guarded_stream(resp, t.idle, deadline)));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    hold_until_body_done(out, guard)
}

const UPLOAD_OK: u8 = 0;
const UPLOAD_OVERFLOW: u8 = 1;
const UPLOAD_SHORT: u8 = 2;
const UPLOAD_STALLED: u8 = 3;

/// Client body counted against its declared `Content-Length` (and the limit) while streaming;
/// a mismatch fails the stream so the worker never sees a complete file.
fn counted_upload(
    body: Body,
    declared: u64,
    idle: Duration,
    flag: Arc<AtomicU8>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    let inner = body.into_data_stream();
    futures_util::stream::unfold(
        (inner, 0u64, false, flag),
        move |(mut s, sent, done, flag)| async move {
            if done {
                return None;
            }
            match tokio::time::timeout(idle, s.next()).await {
                Ok(Some(Ok(chunk))) => {
                    let sent = sent + chunk.len() as u64;
                    if sent > declared {
                        flag.store(UPLOAD_OVERFLOW, Ordering::SeqCst);
                        return Some((
                            Err(std::io::Error::other("body longer than Content-Length")),
                            (s, sent, true, flag),
                        ));
                    }
                    Some((Ok(chunk), (s, sent, false, flag)))
                }
                Ok(Some(Err(_))) => {
                    flag.store(UPLOAD_SHORT, Ordering::SeqCst);
                    Some((
                        Err(std::io::Error::other("client body failed")),
                        (s, sent, true, flag),
                    ))
                }
                Ok(None) => {
                    if sent < declared {
                        flag.store(UPLOAD_SHORT, Ordering::SeqCst);
                        return Some((
                            Err(std::io::Error::other("body shorter than Content-Length")),
                            (s, sent, true, flag),
                        ));
                    }
                    None
                }
                Err(_) => {
                    flag.store(UPLOAD_STALLED, Ordering::SeqCst);
                    Some((
                        Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "upload stalled",
                        )),
                        (s, sent, true, flag),
                    ))
                }
            }
        },
    )
}

async fn files_put(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    AxPath(path): AxPath<String>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let segs = match validate_relpath(&path, true) {
        Ok(s) => s,
        Err(e) => return path_invalid(e),
    };
    let query = match filter_query(&q) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let declared = match req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        Some(n) => n,
        None => {
            return gw_error(
                StatusCode::LENGTH_REQUIRED,
                "invalid_request",
                "`PUT /files` requires a Content-Length header.",
                false,
            )
        }
    };
    if declared > env.max_upload_bytes {
        return gw_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            format!(
                "Uploads are limited to {} MiB; put larger files on Google Drive.",
                env.max_upload_bytes / (1024 * 1024)
            ),
            false,
        );
    }
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let mut parts: Vec<&str> = vec!["v1", "blender", "files"];
    parts.extend(segs.iter().map(String::as_str));
    let url = worker_url(up.port, &parts, &query);
    let t = env.timeouts.clone();
    let flag = Arc::new(AtomicU8::new(UPLOAD_OK));
    let stream = counted_upload(req.into_body(), declared, t.idle, Arc::clone(&flag));
    let rb = upstream_request(Method::PUT, url, &up.token)
        .header(reqwest::header::CONTENT_LENGTH, declared)
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .body(reqwest::Body::wrap_stream(stream));
    let total = t.file_total(declared);
    let send = tokio::time::timeout(total, rb.send()).await;
    let upload_problem = match flag.load(Ordering::SeqCst) {
        UPLOAD_OVERFLOW => Some(gw_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "The body is longer than its Content-Length.",
            false,
        )),
        UPLOAD_SHORT => Some(bad_request("The body is shorter than its Content-Length.")),
        UPLOAD_STALLED => Some(gw_error(
            StatusCode::REQUEST_TIMEOUT,
            "invalid_request",
            "The upload stalled.",
            true,
        )),
        _ => None,
    };
    if let Some(r) = upload_problem {
        drop(guard);
        return r;
    }
    let resp = match send {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return upstream_failure(&e),
        Err(_) => return timeout_failure(),
    };
    let (status, headers) = relay_headers(&resp);
    let deadline = tokio::time::Instant::now() + t.list;
    let mut out = Response::new(Body::from_stream(guarded_stream(resp, t.list, deadline)));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    hold_until_body_done(out, guard)
}

// ---------------------------------------------------------------------------------------------
// Control routes
// ---------------------------------------------------------------------------------------------

async fn status_payload(state: &Arc<AppState>) -> Value {
    let rt = state
        .services
        .read()
        .await
        .get(&ServiceId::Blender)
        .cloned();
    let requested_gpu = state
        .config
        .read()
        .await
        .services
        .get(&ServiceId::Blender)
        .map(|c| c.gpu);
    let meta = state.blender_meta_snapshot();
    let last_rescue = state.blender_last_rescue();
    match rt {
        Some(rt) => {
            let gpu = rt
                .resources
                .as_ref()
                .and_then(|r| r.gpu_name.clone().or_else(|| r.gpu_model.clone()));
            let error_code = rt
                .error_message
                .as_deref()
                .map(crate::errors::ErrorCode::classify);
            json!({
                "api_version": API_VERSION,
                "service": ServiceId::Blender,
                "status": rt.status,
                "boot_stage": rt.progress.stage,
                "progress": rt.progress,
                "gpu": gpu,
                "requested_gpu": requested_gpu,
                "model": rt.active_model_id,
                "started_at": rt.started_at,
                "tunnel_connected": rt.tunnel_connected,
                "error_message": rt.error_message,
                "error_code": error_code,
                "blender_meta": meta,
                "last_rescue": last_rescue,
            })
        }
        None => json!({
            "api_version": API_VERSION,
            "service": ServiceId::Blender,
            "status": ServiceStatus::Sleeping,
            "blender_meta": meta,
            "last_rescue": last_rescue,
        }),
    }
}

async fn status_handler(State(state): State<Arc<AppState>>) -> Response {
    Json(status_payload(&state).await).into_response()
}

async fn blender_status(state: &Arc<AppState>) -> ServiceStatus {
    state
        .services
        .read()
        .await
        .get(&ServiceId::Blender)
        .map(|r| r.status)
        .unwrap_or(ServiceStatus::Sleeping)
}

/// `POST /start {gpu?}`: the only route that can wake the VM. Starts in the background and
/// returns 202; poll `GET /status`.
async fn start_handler(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let obj = match parse_json_object(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let gpu = match obj.get("gpu") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match GpuType::from_str_loose(s) {
            Some(g) => Some(g),
            None => {
                let allowed: Vec<&str> = GpuType::all().iter().map(|g| g.as_cli_arg()).collect();
                return bad_request(format!(
                    "Unknown GPU `{s}`; use one of {}.",
                    allowed.join(", ")
                ));
            }
        },
        Some(_) => return bad_request("`gpu` must be a string."),
    };
    match blender_status(&state).await {
        ServiceStatus::Running => {
            // An explicit GPU that differs from the running VM's is refused (exit 6 in the CLI)
            // instead of being silently ignored; the VM and its scene are left untouched.
            if gpu.is_some() {
                if let Err(e) = crate::colab::refuse_gpu_change_of_running_blender(
                    &state,
                    ServiceId::Blender,
                    gpu,
                )
                .await
                {
                    return start_failed(&e);
                }
            }
            let mut payload = status_payload(&state).await;
            payload["started"] = json!(false);
            (StatusCode::OK, Json(payload)).into_response()
        }
        ServiceStatus::Starting => {
            let mut payload = status_payload(&state).await;
            payload["started"] = json!(false);
            (StatusCode::ACCEPTED, Json(payload)).into_response()
        }
        ServiceStatus::Stopping => gw_error(
            StatusCode::CONFLICT,
            "service_stopping",
            "Blender is stopping; start it again once `status` reports sleeping.",
            true,
        ),
        prev @ (ServiceStatus::Sleeping | ServiceStatus::Error) => {
            // A start already holding the lock (e.g. a second click) is not doubled.
            let busy = state
                .start_locks
                .get(&ServiceId::Blender)
                .map(|l| l.try_lock().is_err())
                .unwrap_or(false);
            if busy {
                let mut payload = status_payload(&state).await;
                payload["started"] = json!(false);
                return (StatusCode::ACCEPTED, Json(payload)).into_response();
            }
            let (tx, mut rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
            let st = Arc::clone(&state);
            tokio::spawn(async move {
                let res = crate::colab::start_service_with_options(
                    &st,
                    ServiceId::Blender,
                    None,
                    gpu,
                    None,
                )
                .await;
                if let Err(e) = &res {
                    st.push_log(
                        Some(ServiceId::Blender),
                        LogLevel::Error,
                        format!("Failed to start blender: {e}"),
                    )
                    .await;
                }
                let _ = tx.send(res);
            });
            // Answer only once the start has visibly begun (status left Sleeping/Error) or
            // ended, so the caller's first `status` poll never sees the stale state and
            // mistakes it for a failed start.
            let deadline = tokio::time::Instant::now() + START_SETTLE_TIMEOUT;
            let mut transitioned = false;
            let mut finished: Option<Result<(), String>> = None;
            loop {
                if blender_status(&state).await != prev {
                    transitioned = true;
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::select! {
                    r = &mut rx => {
                        finished = Some(r.unwrap_or_else(|_| Err("the start task ended unexpectedly".into())));
                        transitioned = blender_status(&state).await != prev;
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
            }
            if let Some(Err(e)) = &finished {
                if !transitioned {
                    // Refused before Starting (e.g. a model that is not allowed): the
                    // runtime state still shows the previous status, so report the error here.
                    return start_failed(e);
                }
            }
            let mut payload = status_payload(&state).await;
            if !transitioned && finished.is_none() {
                // Still in the start prelude after the settle window: it is starting.
                payload["status"] = json!("starting");
            }
            payload["started"] = json!(true);
            let code = if payload["status"] == json!("running") {
                StatusCode::OK
            } else {
                StatusCode::ACCEPTED
            };
            (code, Json(payload)).into_response()
        }
    }
}

/// `409 start_failed` for a start that was refused before the service left Sleeping/Error.
fn start_failed(message: &str) -> Response {
    let body = json!({
        "error": {"code": "start_failed", "message": message, "retryable": false},
        "error_code": crate::errors::ErrorCode::classify(message),
    });
    (StatusCode::CONFLICT, Json(body)).into_response()
}

/// Reads the worker's `/health` directly (bypassing the proxy, which refuses while Stopping).
async fn fetch_health_meta(port: u16, timeout: Duration) -> Option<BlenderRuntimeMeta> {
    let url = worker_url(port, &["health"], &[]);
    let resp = upstream_client()
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.bytes().await.ok()?;
    let health: crate::colab::WorkerHealthResponse = serde_json::from_slice(&body).ok()?;
    health.blender_meta()
}

fn needs_rescue_before_stop(meta: &BlenderRuntimeMeta) -> bool {
    meta.assume_dirty() && meta.drive_sync_state.as_deref() != Some("synced")
}

/// `POST /stop {force?}`. Without `force`, an unsaved scene (fresh `/health`, else the cached
/// details, else "dirty") answers 409 `dirty_scene_unsaved`. The pre-stop rescue itself runs
/// exactly once inside `colab::stop_service`.
async fn stop_handler(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    body: Bytes,
) -> Response {
    let obj = match parse_json_object(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let force = match obj.get("force") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return bad_request("`force` must be a boolean."),
    };
    let (status, port) = {
        let services = state.services.read().await;
        let rt = services.get(&ServiceId::Blender);
        (
            rt.map(|r| r.status).unwrap_or(ServiceStatus::Sleeping),
            rt.map(|r| r.local_port)
                .unwrap_or_else(|| ServiceId::Blender.default_local_port()),
        )
    };
    if !force && matches!(status, ServiceStatus::Running | ServiceStatus::Error) {
        let fresh = fetch_health_meta(port, env.timeouts.health).await;
        let meta = match fresh {
            Some(m) => {
                state.apply_blender_health(m);
                state.blender_meta_snapshot().unwrap_or_default()
            }
            None => state.blender_meta_snapshot().unwrap_or_default(),
        };
        if needs_rescue_before_stop(&meta) {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": {
                        "code": "dirty_scene_unsaved",
                        "message": "The scene has changes that are not saved to Google Drive. Save with `save drive:<name>` or stop with --force (a rescue copy is downloaded first).",
                        "retryable": false,
                    },
                    "dirty_scene": meta.dirty_scene,
                    "drive_sync_state": meta.drive_sync_state,
                })),
            )
                .into_response();
        }
    }
    let started = chrono::Utc::now();
    // Spawned so a client that disconnects (CLI timeout) cannot cancel the stop half-way and
    // leave the service stuck in Stopping.
    let st = Arc::clone(&state);
    let res =
        tokio::spawn(async move { crate::colab::stop_service(&st, ServiceId::Blender).await })
            .await
            .unwrap_or_else(|e| Err(format!("stop task failed: {e}")));
    let rescue = state.blender_last_rescue().filter(|r| r.at >= started);
    match res {
        Ok(()) => Json(json!({
            "stopped": true,
            "rescue_path": rescue.as_ref().and_then(|r| r.path.clone()),
            "rescue_error": rescue.as_ref().and_then(|r| r.error.clone()),
        }))
        .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": {
                    "code": "stop_failed",
                    "message": e,
                    "retryable": true,
                },
                "stopped": false,
                "rescue_path": rescue.as_ref().and_then(|r| r.path.clone()),
                "rescue_error": rescue.as_ref().and_then(|r| r.error.clone()),
            })),
        )
            .into_response(),
    }
}

/// Rescue file names are generated by [`pre_stop`]; only such plain names are accepted back.
fn valid_rescue_name(name: &str) -> bool {
    name.len() <= 128
        && name.ends_with(".blend")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && !name.contains("..")
}

fn latest_rescue(dir: &Path) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| valid_rescue_name(n))
        .collect();
    names.sort();
    names.pop()
}

/// `POST /restore {file?: "latest" | <name>}`: streams a local rescue file to the worker's
/// workspace and opens it. Answers the worker's job object plus `restore: {file, deps}`.
async fn restore_handler(
    State(state): State<Arc<AppState>>,
    Extension(env): Extension<GatewayEnv>,
    body: Bytes,
) -> Response {
    let obj = match parse_json_object(&body) {
        Ok(o) => o,
        Err(r) => return r,
    };
    let requested = match obj.get("file") {
        None | Some(Value::Null) => "latest".to_string(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(_) => return bad_request("`file` must be a string."),
    };
    let name = if requested == "latest" {
        match latest_rescue(&env.rescue_dir) {
            Some(n) => n,
            None => {
                return gw_error(
                    StatusCode::NOT_FOUND,
                    "rescue_not_found",
                    "No rescue file found.",
                    false,
                )
            }
        }
    } else if valid_rescue_name(&requested) {
        requested
    } else {
        return path_invalid("Invalid rescue file name.");
    };
    let path = env.rescue_dir.join(&name);
    // No symlinks: the file must be a regular file directly inside the rescue dir.
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_file() => m,
        _ => {
            return gw_error(
                StatusCode::NOT_FOUND,
                "rescue_not_found",
                "No such rescue file.",
                false,
            )
        }
    };
    let size = meta.len();
    if size > env.max_rescue_bytes {
        return gw_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "The rescue file is larger than the restore limit.",
            false,
        );
    }
    let up = match running_upstream(&state).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let guard = state.begin_request(ServiceId::Blender);
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(_) => {
            return gw_error(
                StatusCode::NOT_FOUND,
                "rescue_not_found",
                "The rescue file could not be read.",
                false,
            )
        }
    };
    let t = env.timeouts.clone();
    let stream = file_stream(file, size);
    let put_url = worker_url(
        up.port,
        &["v1", "blender", "files", RESTORE_UPLOAD_NAME],
        &[("root".to_string(), "workspace".to_string())],
    );
    let put = upstream_request(Method::PUT, put_url, &up.token)
        .header(reqwest::header::CONTENT_LENGTH, size)
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .body(reqwest::Body::wrap_stream(stream));
    let put_resp = match tokio::time::timeout(t.file_total(size), put.send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return upstream_failure(&e),
        Err(_) => return timeout_failure(),
    };
    if !put_resp.status().is_success() {
        let (status, headers) = relay_headers(&put_resp);
        let body = put_resp.bytes().await.unwrap_or_default();
        let mut out = Response::new(Body::from(body));
        *out.status_mut() = status;
        *out.headers_mut() = headers;
        return out;
    }
    let deps_path = env
        .rescue_dir
        .join(format!("{}.deps.json", name.trim_end_matches(".blend")));
    let deps: Value = std::fs::read(&deps_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let job_url = worker_url(up.port, &["v1", "blender", "jobs"], &[]);
    let job_body = json!({
        "type": "open",
        "params": {"source": RESTORE_UPLOAD_NAME},
        "wait_secs": MAX_WAIT_SECS,
    });
    let job = upstream_request(Method::POST, job_url, &up.token)
        .json(&job_body)
        .timeout(Duration::from_secs(MAX_WAIT_SECS) + t.job_slack)
        .send()
        .await;
    let resp = match job {
        Ok(r) => r,
        Err(e) => return upstream_failure(&e),
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut value: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return upstream_failure(&e),
    };
    if let Value::Object(ref mut map) = value {
        map.insert("restore".into(), json!({"file": name, "deps": deps}));
    }
    drop(guard);
    (status, Json(value)).into_response()
}

/// Reads `file` in 256 KiB chunks, stopping after `limit` bytes.
fn file_stream(
    file: tokio::fs::File,
    limit: u64,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures_util::stream::unfold((file, 0u64), move |(mut f, read)| async move {
        use tokio::io::AsyncReadExt;
        if read >= limit {
            return None;
        }
        let want = (limit - read).min(256 * 1024) as usize;
        let mut buf = vec![0u8; want];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), (f, read + n as u64)))
            }
            Err(e) => Some((Err(e), (f, limit))),
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Pre-stop hook
// ---------------------------------------------------------------------------------------------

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

/// Progress shared with the timed part of the hook, so a budget timeout still reports what
/// was done.
#[derive(Debug, Default, Clone)]
struct PreStopProgress {
    flushed: bool,
    rescue_needed: bool,
    rescue: Option<RescueFile>,
    rescue_error: Option<String>,
}

#[derive(Debug, Clone)]
struct RescueFile {
    path: PathBuf,
    deps_path: Option<PathBuf>,
    size: u64,
    sha256: String,
}

/// Removes a `.part` file on drop unless committed (budget timeouts drop the future).
struct PartGuard {
    path: Option<PathBuf>,
}

impl PartGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create rescue dir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot restrict rescue dir: {e}"))?;
    }
    Ok(())
}

async fn create_private_file(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts.open(path).await
}

/// Unique, sortable rescue stem (`20261211T101530123Z`, `-1`, `-2`... on collision).
fn rescue_stem(dir: &Path, now: chrono::DateTime<chrono::Utc>) -> String {
    let base = now.format("%Y%m%dT%H%M%S%3fZ").to_string();
    let mut stem = base.clone();
    let mut n = 1;
    while dir.join(format!("{stem}.blend")).exists()
        || dir.join(format!("{stem}.blend.part")).exists()
    {
        stem = format!("{base}-{n}");
        n += 1;
    }
    stem
}

/// Streams a workspace file from the worker into `dest` via `<dest>.part`; returns size and
/// SHA-256 once the size matched `Content-Length`.
async fn http_download(
    port: u16,
    token: &crate::state::WorkerToken,
    name: &str,
    dest: &Path,
    max: u64,
    idle: Duration,
) -> Result<(u64, String), String> {
    use tokio::io::AsyncWriteExt;
    let url = worker_url(
        port,
        &["v1", "blender", "files", name],
        &[("root".to_string(), "workspace".to_string())],
    );
    let resp = tokio::time::timeout(idle, upstream_request(Method::GET, url, token).send())
        .await
        .map_err(|_| "worker did not answer".to_string())?
        .map_err(|e| format!("worker unreachable: {}", e.without_url()))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("no_autosave".into());
    }
    if !resp.status().is_success() {
        return Err(format!("worker answered {}", resp.status().as_u16()));
    }
    let expected = resp.content_length();
    if expected.is_some_and(|n| n > max) {
        return Err("too_large".into());
    }
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let mut guard = PartGuard::new(part.clone());
    let mut file = create_private_file(&part)
        .await
        .map_err(|e| format!("cannot write rescue file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::time::timeout(idle, stream.next())
            .await
            .map_err(|_| "download stalled".to_string())?;
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| format!("download failed: {}", e.without_url()))?;
        size += chunk.len() as u64;
        if size > max {
            return Err("too_large".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("cannot write rescue file: {e}"))?;
    }
    if expected.is_some_and(|n| n != size) {
        return Err("size_mismatch".into());
    }
    file.sync_all()
        .await
        .map_err(|e| format!("cannot sync rescue file: {e}"))?;
    drop(file);
    std::fs::rename(&part, dest).map_err(|e| format!("cannot finalize rescue file: {e}"))?;
    guard.disarm();
    Ok((size, hex(&hasher.finalize())))
}

/// Python run by `colab exec` for the tunnel-less rescue: copies the autosave (and its deps
/// list) to non-hidden names under `/content` and prints size + SHA-256. No secrets inside.
fn rescue_copy_script(stem: &str, max: u64) -> String {
    format!(
        r#"import hashlib, json, os, shutil
ws = '/content/blender_workspace'
src = os.path.join(ws, '.autosave.blend')
if not os.path.isfile(src):
    src = os.path.join(ws, '.autosave.prev.blend')
out = {{}}
if not os.path.isfile(src):
    out['error'] = 'no_autosave'
elif os.path.getsize(src) > {max}:
    out['error'] = 'too_large'
else:
    dst = '/content/blender_rescue_{stem}.blend'
    shutil.copyfile(src, dst)
    h = hashlib.sha256()
    with open(dst, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    out['size'] = os.path.getsize(dst)
    out['sha256'] = h.hexdigest()
    deps = os.path.join(ws, '.autosave.deps.json')
    if os.path.isfile(deps) and os.path.getsize(deps) <= {deps_max}:
        shutil.copyfile(deps, '/content/blender_rescue_{stem}.deps.json')
        out['deps'] = True
print('CBP_RESCUE ' + json.dumps(out), flush=True)
"#,
        deps_max = MAX_DEPS_BYTES,
    )
}

fn parse_rescue_marker(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("CBP_RESCUE "))
        .and_then(|j| serde_json::from_str(j).ok())
}

fn file_sha256(path: &Path) -> std::io::Result<(u64, String)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok((size, hex(&hasher.finalize())))
}

/// Tunnel-less rescue: `colab exec` copy + `colab download` (base64 over the Contents API).
async fn colab_rescue(
    state: &Arc<AppState>,
    env: &GatewayEnv,
    stem: &str,
    dest: &Path,
) -> Result<RescueFile, String> {
    let session = ServiceId::Blender.session_name();
    let script = rescue_copy_script(stem, env.max_rescue_bytes);
    let out = env
        .runner
        .run(
            state,
            vec![
                "exec".into(),
                "-s".into(),
                session.clone(),
                "--timeout".into(),
                "60".into(),
            ],
            Some(script.into_bytes()),
            Duration::from_secs(70),
        )
        .await
        .map_err(|_| "transport_unavailable".to_string())?;
    let marker = match parse_rescue_marker(&out.stdout) {
        Some(m) if out.success => m,
        _ => {
            tracing::warn!(
                error = %state.redact_for_structured_log(out.stderr.trim()),
                "blender.rescue_exec_failed"
            );
            return Err("transport_unavailable".into());
        }
    };
    if let Some(err) = marker.get("error").and_then(Value::as_str) {
        return Err(err.to_string());
    }
    let size = marker
        .get("size")
        .and_then(Value::as_u64)
        .ok_or("transport_unavailable")?;
    let sha = marker
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or("transport_unavailable")?
        .to_ascii_lowercase();
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let mut guard = PartGuard::new(part.clone());
    let remote = format!("/content/blender_rescue_{stem}.blend");
    let dl = env
        .runner
        .run(
            state,
            vec![
                "download".into(),
                "-s".into(),
                session.clone(),
                remote,
                env.runner.local_path(&part),
            ],
            None,
            env.timeouts.file_total(size) + Duration::from_secs(60),
        )
        .await
        .map_err(|_| "transport_unavailable".to_string())?;
    if !dl.success {
        return Err("transport_unavailable".into());
    }
    let (got_size, got_sha) =
        file_sha256(&part).map_err(|_| "transport_unavailable".to_string())?;
    if got_size != size || got_sha != sha {
        return Err("size_mismatch".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&part, dest).map_err(|e| format!("cannot finalize rescue file: {e}"))?;
    guard.disarm();
    let mut deps_path = None;
    if marker.get("deps").and_then(Value::as_bool) == Some(true) {
        let deps_dest = dest.with_file_name(format!("{stem}.deps.json"));
        let deps_part = PathBuf::from(format!("{}.part", deps_dest.display()));
        let mut dguard = PartGuard::new(deps_part.clone());
        if let Ok(o) = env
            .runner
            .run(
                state,
                vec![
                    "download".into(),
                    "-s".into(),
                    session,
                    format!("/content/blender_rescue_{stem}.deps.json"),
                    env.runner.local_path(&deps_part),
                ],
                None,
                Duration::from_secs(60),
            )
            .await
        {
            if o.success && std::fs::rename(&deps_part, &deps_dest).is_ok() {
                dguard.disarm();
                deps_path = Some(deps_dest);
            }
        }
    }
    Ok(RescueFile {
        path: dest.to_path_buf(),
        deps_path,
        size,
        sha256: sha,
    })
}

async fn run_pre_stop(
    state: &Arc<AppState>,
    env: &GatewayEnv,
    budget: Duration,
    stem_time: chrono::DateTime<chrono::Utc>,
    progress: &std::sync::Mutex<PreStopProgress>,
) {
    let set = |f: &dyn Fn(&mut PreStopProgress)| {
        let mut g = progress.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g);
    };
    let port = state
        .services
        .read()
        .await
        .get(&ServiceId::Blender)
        .map(|r| r.local_port)
        .unwrap_or_else(|| ServiceId::Blender.default_local_port());
    let token = state.blender_worker_token();
    let t = &env.timeouts;

    // 1. Fresh state, else last known, else "dirty, sync unknown".
    let mut fresh = match token {
        Some(_) => fetch_health_meta(port, t.health).await,
        None => None,
    };
    if let Some(m) = fresh.clone() {
        state.apply_blender_health(m);
    }
    let mut meta = state.blender_meta_snapshot().unwrap_or_default();

    // 2. Flush pending Drive writes while the worker is reachable.
    if let (Some(tok), true) = (token.as_ref(), fresh.is_some()) {
        let pending = meta.drive_sync_state.as_deref() == Some("pending")
            || meta.drive_sync_pending == Some(true);
        if pending {
            let url = worker_url(port, &["v1", "blender", "flush"], &[]);
            // At most a third of the budget, so a slow Drive sync still leaves time to rescue.
            let share = budget / 3;
            let secs = share.as_secs().saturating_sub(5).clamp(1, MAX_FLUSH_SECS);
            let res = upstream_request(Method::POST, url, tok)
                .json(&json!({"timeout_secs": secs}))
                .timeout(share.max(Duration::from_millis(100)))
                .send()
                .await;
            if res.map(|r| r.status().is_success()).unwrap_or(false) {
                set(&|p| p.flushed = true);
                fresh = fetch_health_meta(port, t.health).await;
                if let Some(m) = fresh.clone() {
                    state.apply_blender_health(m);
                }
                meta = state.blender_meta_snapshot().unwrap_or_default();
            }
        }
    }

    // 3. Rescue when the scene may hold unsaved work.
    if !meta.assume_dirty() {
        return;
    }
    set(&|p| p.rescue_needed = true);
    if let Err(e) = ensure_private_dir(&env.rescue_dir) {
        set(&|p| p.rescue_error = Some(e.clone()));
        return;
    }
    let stem = rescue_stem(&env.rescue_dir, stem_time);
    let dest = env.rescue_dir.join(format!("{stem}.blend"));
    if let (Some(tok), true) = (token.as_ref(), fresh.is_some()) {
        match http_download(
            port,
            tok,
            AUTOSAVE_NAME,
            &dest,
            env.max_rescue_bytes,
            t.idle,
        )
        .await
        {
            Ok((size, sha)) => {
                let deps_dest = env.rescue_dir.join(format!("{stem}.deps.json"));
                let deps_path = http_download(
                    port,
                    tok,
                    AUTOSAVE_DEPS_NAME,
                    &deps_dest,
                    MAX_DEPS_BYTES,
                    t.idle,
                )
                .await
                .ok()
                .map(|_| deps_dest);
                let file = RescueFile {
                    path: dest.clone(),
                    deps_path,
                    size,
                    sha256: sha,
                };
                set(&|p| p.rescue = Some(file.clone()));
                return;
            }
            // Nothing to rescue, or the file is too big for any transport.
            Err(e) if e == "no_autosave" || e == "too_large" => {
                set(&|p| p.rescue_error = Some(e.clone()));
                return;
            }
            // Fall back to the tunnel-less path below.
            Err(_) => {}
        }
    }
    match colab_rescue(state, env, &stem, &dest).await {
        Ok(file) => set(&|p| p.rescue = Some(file.clone())),
        Err(e) => set(&|p| p.rescue_error = Some(e.clone())),
    }
}

/// Flushes Drive and downloads the autosave before a Blender VM is stopped (§2.7). Runs only
/// for a previous status of Running or Error. Never blocks the stop: every failure ends up in
/// `rescue_error`, and the whole hook is cut off at the reason's budget.
pub async fn pre_stop(
    state: &Arc<AppState>,
    reason: PreStopReason,
    prev: ServiceStatus,
) -> PreStopOutcome {
    pre_stop_with(state, reason, prev, &GatewayEnv::production()).await
}

pub(crate) async fn pre_stop_with(
    state: &Arc<AppState>,
    reason: PreStopReason,
    prev: ServiceStatus,
    env: &GatewayEnv,
) -> PreStopOutcome {
    if !matches!(prev, ServiceStatus::Running | ServiceStatus::Error) {
        return PreStopOutcome::default();
    }
    state.pre_stop_calls.fetch_add(1, Ordering::Relaxed);
    let budget = env.budget_override.unwrap_or_else(|| reason.budget());
    let now = chrono::Utc::now();
    let progress = std::sync::Mutex::new(PreStopProgress::default());
    let timed_out = tokio::time::timeout(budget, run_pre_stop(state, env, budget, now, &progress))
        .await
        .is_err();
    let p = progress.into_inner().unwrap_or_else(|e| e.into_inner());
    let rescue_error = match (&p.rescue, timed_out) {
        (Some(_), _) => None,
        (None, true) => Some("budget_exceeded".to_string()),
        (None, false) => p.rescue_error.clone(),
    };
    let rescue_attempted = p.rescue_needed || timed_out;
    if rescue_attempted {
        let info = RescueInfo {
            at: now,
            reason: reason.as_str().to_string(),
            path: p.rescue.as_ref().map(|r| r.path.clone()),
            deps_path: p.rescue.as_ref().and_then(|r| r.deps_path.clone()),
            size_bytes: p.rescue.as_ref().map(|r| r.size),
            sha256: p.rescue.as_ref().map(|r| r.sha256.clone()),
            error: rescue_error.clone(),
        };
        state.set_blender_last_rescue(Some(info));
        let msg = match (&p.rescue, &rescue_error) {
            (Some(r), _) => format!(
                "Blender scene rescued before stop ({}): {} ({} bytes)",
                reason.as_str(),
                r.path.display(),
                r.size
            ),
            (None, Some(e)) => format!(
                "Blender scene could not be rescued before stop ({}): {e}",
                reason.as_str()
            ),
            (None, None) => format!("Blender scene rescue skipped ({})", reason.as_str()),
        };
        state
            .push_log(Some(ServiceId::Blender), LogLevel::Warn, msg)
            .await;
        // "Nothing to rescue" is not worth a desktop alert; a saved copy or a real failure is.
        if p.rescue.is_some() || rescue_error.as_deref() != Some("no_autosave") {
            let file_name = p
                .rescue
                .as_ref()
                .and_then(|r| r.path.file_name().map(|n| n.to_string_lossy().into_owned()));
            crate::notifications::send_system_notification(
                state,
                crate::notifications::NotificationEvent::BlenderSceneRescued {
                    file_name,
                    error: rescue_error.clone(),
                    reason,
                },
            )
            .await;
        }
    }
    PreStopOutcome {
        flushed: p.flushed,
        rescue_path: p.rescue.map(|r| r.path),
        rescue_error,
    }
}

#[cfg(test)]
#[path = "blender_gateway_tests.rs"]
mod tests;
