//! Tests for the `/blender/v1` gateway and the pre-stop hook. A mock worker (axum on a random
//! loopback port) stands in for the VM; a fake [`ColabRunner`] stands in for the `colab` CLI.

use super::*;
use crate::config::AppConfig;
use crate::state::WorkerToken;
use axum::body::to_bytes;
use axum::routing::put;
use std::sync::Mutex;

const KEY: &str = "sk-colab-blendertestkey0123456789";
const WORKER_TOKEN: &str = "bwt-00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

fn test_env(dir: &Path) -> GatewayEnv {
    GatewayEnv {
        rescue_dir: dir.to_path_buf(),
        max_rescue_bytes: MAX_RESCUE_BYTES,
        max_upload_bytes: MAX_UPLOAD_BYTES,
        runner: Arc::new(FakeRunner::default()),
        budget_override: None,
        timeouts: GatewayTimeouts::default(),
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("blender-gw-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The gateway served on a real loopback listener (`tower` is not a direct dependency, so
/// requests go over TCP). `port` is the listener's port and therefore the allowed Host port.
#[derive(Clone)]
struct TestServer {
    port: u16,
}

async fn serve(router_for_port: impl FnOnce(u16) -> Router) -> TestServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = router_for_port(port);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestServer { port }
}

async fn app(state: &Arc<AppState>, env: GatewayEnv) -> TestServer {
    let st = Arc::clone(state);
    serve(move |port| {
        Router::new()
            .nest(
                "/blender/v1",
                guarded_router_with(Arc::clone(&st), Some(port), env),
            )
            .with_state(st)
    })
    .await
}

impl TestServer {
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

/// Writes `r` verbatim (raw request target, headers, body) as HTTP/1.1 and parses the reply,
/// so percent-encoded paths reach the server exactly as written.
async fn send(srv: &TestServer, r: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (parts, body) = r.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let target = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let mut head = format!("{} {target} HTTP/1.1\r\n", parts.method);
    let host = parts
        .headers
        .get(header::HOST)
        .map(|h| h.to_str().unwrap().replace("{PORT}", &srv.port.to_string()));
    // Every request gets a Host unless the test opts out with `x-test-no-host`.
    if !parts.headers.contains_key("x-test-no-host") {
        let h = host.unwrap_or_else(|| format!("127.0.0.1:{}", srv.port));
        head.push_str(&format!("host: {h}\r\n"));
    }
    for (k, v) in parts.headers.iter() {
        if k == header::HOST || k.as_str() == "x-test-no-host" {
            continue;
        }
        head.push_str(&format!("{k}: {}\r\n", v.to_str().unwrap()));
    }
    let chunked = parts.headers.contains_key(header::TRANSFER_ENCODING);
    if !chunked
        && !parts.headers.contains_key(header::CONTENT_LENGTH)
        && (!body.is_empty() || parts.method == Method::POST || parts.method == Method::PUT)
    {
        head.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    head.push_str("connection: close\r\n\r\n");
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", srv.port))
        .await
        .unwrap();
    sock.write_all(head.as_bytes()).await.unwrap();
    if chunked {
        sock.write_all(format!("{:x}\r\n", body.len()).as_bytes())
            .await
            .unwrap();
        sock.write_all(&body).await.unwrap();
        sock.write_all(b"\r\n0\r\n\r\n").await.unwrap();
    } else {
        sock.write_all(&body).await.unwrap();
    }
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), sock.read_to_end(&mut raw)).await;
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> (StatusCode, HeaderMap, Value) {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("complete response head");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut rest = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let code: u16 = status_line.split(' ').nth(1).unwrap().parse().unwrap();
    let mut headers = HeaderMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.append(
                axum::http::HeaderName::from_bytes(k.trim().as_bytes()).unwrap(),
                HeaderValue::from_str(v.trim()).unwrap(),
            );
        }
    }
    let chunked = headers
        .get(header::TRANSFER_ENCODING)
        .map(|v| v.as_bytes().eq_ignore_ascii_case(b"chunked"))
        .unwrap_or(false);
    if chunked {
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(pos) = rest[i..].windows(2).position(|w| w == b"\r\n") {
            let len_str = String::from_utf8_lossy(&rest[i..i + pos]).into_owned();
            let len =
                usize::from_str_radix(len_str.split(';').next().unwrap().trim(), 16).unwrap_or(0);
            i += pos + 2;
            if len == 0 || i + len > rest.len() {
                break;
            }
            out.extend_from_slice(&rest[i..i + len]);
            i += len + 2;
        }
        rest = out;
    }
    let v = serde_json::from_slice(&rest).unwrap_or(Value::Null);
    (StatusCode::from_u16(code).unwrap(), headers, v)
}

fn keyed_state() -> Arc<AppState> {
    AppState::new_with_blender_key(AppConfig::default(), KEY.to_string())
}

async fn set_status(state: &Arc<AppState>, status: ServiceStatus, port: u16) {
    let mut services = state.services.write().await;
    let rt = services.get_mut(&ServiceId::Blender).unwrap();
    rt.status = status;
    rt.local_port = port;
}

async fn status_of(state: &Arc<AppState>) -> ServiceStatus {
    state.services.read().await[&ServiceId::Blender].status
}

/// Request with the right Host (`{PORT}` is replaced by the server's port) and key.
fn req(method: Method, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:{PORT}")
        .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
}

fn post_json(uri: &str, body: Value) -> Request<Body> {
    req(Method::POST, uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get_req(uri: &str) -> Request<Body> {
    req(Method::GET, uri).body(Body::empty()).unwrap()
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

/// What the mock worker saw.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: Option<String>,
    auth: Option<String>,
    cookie: bool,
    content_length: Option<String>,
    chunked: bool,
    body: Vec<u8>,
}

#[derive(Clone, Default)]
struct MockLog(Arc<Mutex<Vec<Seen>>>);

impl MockLog {
    fn all(&self) -> Vec<Seen> {
        self.0.lock().unwrap().clone()
    }
    fn paths(&self) -> Vec<String> {
        self.all().into_iter().map(|s| s.path).collect()
    }
}

async fn record(log: MockLog, req: Request) -> Request {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let h = &parts.headers;
    log.0.lock().unwrap().push(Seen {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().map(str::to_string),
        auth: h
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        cookie: h.contains_key(header::COOKIE),
        content_length: h
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        chunked: h
            .get(header::TRANSFER_ENCODING)
            .map(|v| v.as_bytes().eq_ignore_ascii_case(b"chunked"))
            .unwrap_or(false),
        body: bytes.to_vec(),
    });
    Request::from_parts(parts, Body::from(bytes))
}

/// Serves `router` on a random loopback port and records every request into the log.
async fn spawn_worker(router: Router, log: MockLog) -> u16 {
    let router = router.layer(axum::middleware::from_fn(
        move |req: Request, next: Next| {
            let log = log.clone();
            async move { next.run(record(log, req).await).await }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    port
}

fn health_json(dirty: bool, sync: &str) -> Value {
    json!({
        "status": "ok", "loaded": true, "stage": "ready", "percent": 100.0,
        "detail": "ready", "error": null,
        "busy": false, "blender_version": "5.2.5", "cycles_device": "OPTIX",
        "dirty_scene": dirty, "drive_sync_state": sync,
        "drive_sync_pending": sync == "pending", "daemon_state": "ready",
        "instance_id": "inst-1"
    })
}

async fn running_with_worker(router: Router) -> (Arc<AppState>, MockLog, u16) {
    let state = keyed_state();
    let log = MockLog::default();
    let port = spawn_worker(router, log.clone()).await;
    set_status(&state, ServiceStatus::Running, port).await;
    state.set_blender_worker_token(Some(WorkerToken::from_string(WORKER_TOKEN.to_string())));
    (state, log, port)
}

fn unused_port() -> u16 {
    crate::test_support::unique_free_port()
}

// ---------------------------------------------------------------------------------------------
// Fake colab runner
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct FakeRunner {
    calls: Mutex<Vec<Vec<String>>>,
    /// Content the fake `download` writes (and the size/sha the fake `exec` prints).
    content: Mutex<Option<Vec<u8>>>,
    exec_fails: bool,
    corrupt_download: bool,
}

impl FakeRunner {
    fn with_content(content: &[u8]) -> Self {
        Self {
            content: Mutex::new(Some(content.to_vec())),
            ..Default::default()
        }
    }
    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl ColabRunner for FakeRunner {
    fn run<'a>(
        &'a self,
        _state: &'a Arc<AppState>,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<ColabOutput, String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(args.clone());
            let content = self.content.lock().unwrap().clone();
            match args[0].as_str() {
                "exec" => {
                    let script = String::from_utf8(stdin.unwrap_or_default()).unwrap();
                    assert!(!script.contains("bwt-"), "no secret in the exec script");
                    if self.exec_fails {
                        return Ok(ColabOutput {
                            success: false,
                            stdout: String::new(),
                            stderr: "session not found".into(),
                        });
                    }
                    let marker = match &content {
                        Some(c) => json!({
                            "size": c.len(),
                            "sha256": hex(&Sha256::digest(c)),
                            "deps": true,
                        }),
                        None => json!({"error": "no_autosave"}),
                    };
                    Ok(ColabOutput {
                        success: true,
                        stdout: format!("noise\nCBP_RESCUE {marker}\n"),
                        stderr: String::new(),
                    })
                }
                "download" => {
                    let local = PathBuf::from(args.last().unwrap());
                    let data = if args[3].ends_with(".deps.json") {
                        b"{\"missing\": []}".to_vec()
                    } else if self.corrupt_download {
                        b"garbage".to_vec()
                    } else {
                        content.unwrap_or_default()
                    };
                    std::fs::write(local, data).unwrap();
                    Ok(ColabOutput {
                        success: true,
                        ..Default::default()
                    })
                }
                other => panic!("unexpected colab call {other}"),
            }
        })
    }
}

// ---------------------------------------------------------------------------------------------
// S2: guard
// ---------------------------------------------------------------------------------------------

#[test]
fn constant_time_eq_matches_only_identical_inputs() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd"));
    assert!(!constant_time_eq(b"abc", b"abcd"));
    assert!(!constant_time_eq(b"", b"a"));
}

#[tokio::test]
async fn guard_accepts_only_loopback_hosts_on_the_own_port() {
    let dir = TempDir::new();
    let state = keyed_state();
    let app = app(&state, test_env(&dir.0)).await;
    for host in [
        "127.0.0.1:{PORT}".to_string(),
        "localhost:{PORT}".to_string(),
        "LOCALHOST:{PORT}".to_string(),
        "[::1]:{PORT}".to_string(),
    ] {
        let r = Request::get("/blender/v1/status")
            .header(header::HOST, host.clone())
            .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
            .body(Body::empty())
            .unwrap();
        let (st, _, v) = send(&app, r).await;
        assert_eq!(st, StatusCode::OK, "{host}: {v}");
    }
    for host in [
        "evil.example".to_string(),
        "evil.example:{PORT}".to_string(),
        "127.0.0.1:1".to_string(),
        "127.0.0.1".to_string(),
        "127.0.0.2:{PORT}".to_string(),
    ] {
        let r = Request::get("/blender/v1/status")
            .header(header::HOST, host.clone())
            .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
            .body(Body::empty())
            .unwrap();
        let (st, _, v) = send(&app, r).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{host}");
        assert_eq!(code(&v), "host_forbidden");
    }
    // No Host at all.
    let r = Request::get("/blender/v1/status")
        .header("x-test-no-host", "1")
        .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn guard_falls_back_to_the_configured_api_port() {
    let state = AppState::new_with_blender_key(
        AppConfig {
            api_port: 23456,
            ..Default::default()
        },
        KEY.to_string(),
    );
    let st = Arc::clone(&state);
    let app = serve(move |_| {
        Router::new()
            .nest("/blender/v1", guarded_router(Arc::clone(&st), None))
            .with_state(st)
    })
    .await;
    let ok = Request::get("/blender/v1/status")
        .header(header::HOST, "127.0.0.1:23456")
        .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, ok).await.0, StatusCode::OK);
    let wrong = get_req("/blender/v1/status");
    assert_eq!(send(&app, wrong).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn guard_rejects_browser_requests() {
    let dir = TempDir::new();
    let state = keyed_state();
    let app = app(&state, test_env(&dir.0)).await;
    let r = req(Method::GET, "/blender/v1/status")
        .header(header::ORIGIN, "http://127.0.0.1:8765")
        .body(Body::empty())
        .unwrap();
    let (st, _, v) = send(&app, r).await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "origin_forbidden"));
    for site in ["cross-site", "same-site", "same-origin"] {
        let r = req(Method::GET, "/blender/v1/status")
            .header("sec-fetch-site", site)
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&app, r).await.0, StatusCode::FORBIDDEN, "{site}");
    }
    // A user typing the URL (`none`) is not cross-site.
    let r = req(Method::GET, "/blender/v1/status")
        .header("sec-fetch-site", "none")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::OK);
}

#[tokio::test]
async fn guard_is_closed_when_no_blender_key_is_configured() {
    let dir = TempDir::new();
    let state = AppState::new(AppConfig::default());
    let app = app(&state, test_env(&dir.0)).await;
    for auth in ["Bearer ", "Bearer x", ""] {
        let r = Request::get("/blender/v1/status")
            .header(header::HOST, "127.0.0.1:{PORT}".to_string())
            .header(header::AUTHORIZATION, auth)
            .body(Body::empty())
            .unwrap();
        let (st, _, v) = send(&app, r).await;
        assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "gateway_disabled"));
    }
}

#[tokio::test]
async fn guard_requires_exactly_one_matching_bearer_header() {
    let dir = TempDir::new();
    let state = keyed_state();
    let app = app(&state, test_env(&dir.0)).await;
    let base =
        || Request::get("/blender/v1/status").header(header::HOST, "127.0.0.1:{PORT}".to_string());
    let cases: Vec<Request<Body>> = vec![
        base().body(Body::empty()).unwrap(),
        base()
            .header(header::AUTHORIZATION, "Bearer wrong")
            .body(Body::empty())
            .unwrap(),
        base()
            .header(header::AUTHORIZATION, format!("Basic {KEY}"))
            .body(Body::empty())
            .unwrap(),
        base()
            .header(header::AUTHORIZATION, KEY)
            .body(Body::empty())
            .unwrap(),
        // x-api-key is not accepted, even with the right key.
        base().header("x-api-key", KEY).body(Body::empty()).unwrap(),
        // Two Authorization headers, even if one matches.
        base()
            .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
            .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
            .body(Body::empty())
            .unwrap(),
        // The main API key prefix with a different value.
        base()
            .header(header::AUTHORIZATION, "Bearer sk-colab-other")
            .body(Body::empty())
            .unwrap(),
    ];
    for r in cases {
        let (st, _, v) = send(&app, r).await;
        assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let lower = base()
        .header(header::AUTHORIZATION, format!("bearer {KEY}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, lower).await.0, StatusCode::OK);
}

#[tokio::test]
async fn guard_requires_json_content_type_on_post() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Running, unused_port()).await;
    let app = app(&state, test_env(&dir.0)).await;
    for ct in [
        None,
        Some("text/plain"),
        Some("application/x-www-form-urlencoded"),
    ] {
        let mut b = req(Method::POST, "/blender/v1/start");
        if let Some(ct) = ct {
            b = b.header(header::CONTENT_TYPE, ct);
        }
        let (st, _, _) = send(&app, b.body(Body::from("{}")).unwrap()).await;
        assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{ct:?}");
    }
    let r = req(Method::POST, "/blender/v1/start")
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(&app, r).await.0,
        StatusCode::OK,
        "empty JSON body counts as {{}}"
    );
}

/// The real API router: Blender routes carry no CORS headers (not even on preflight or unknown
/// paths) while the inference routes keep theirs.
#[tokio::test]
async fn blender_routes_have_no_cors_but_inference_routes_keep_it() {
    // A main API key and no auto-wake: the inference request below must never start a VM.
    let state = AppState::new_with_blender_key(
        AppConfig {
            api_key: Some("main-api-key".into()),
            auto_wake: false,
            ..Default::default()
        },
        KEY.to_string(),
    );
    let st = Arc::clone(&state);
    let api = serve(move |port| crate::api::build_api_router_on(st, true, Some(port))).await;
    let acao = |h: &HeaderMap| h.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN);

    let status = req(Method::GET, "/blender/v1/status")
        .body(Body::empty())
        .unwrap();
    let (st, h, _) = send(&api, status).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!acao(&h));

    for path in ["/blender/v1/status", "/blender/v1/jobs", "/blender/v1/nope"] {
        let preflight = Request::builder()
            .method(Method::OPTIONS)
            .uri(path)
            .header(header::HOST, "127.0.0.1:{PORT}".to_string())
            .header(header::ORIGIN, "http://evil.example")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .body(Body::empty())
            .unwrap();
        let (_, h, _) = send(&api, preflight).await;
        assert!(!acao(&h), "{path} must not answer CORS");
    }
    let unknown = req(Method::GET, "/blender/v1/nope")
        .header(header::ORIGIN, "http://evil.example")
        .body(Body::empty())
        .unwrap();
    let (st, h, _) = send(&api, unknown).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(!acao(&h));

    // Regression: inference routes still answer CORS.
    let preflight = Request::builder()
        .method(Method::OPTIONS)
        .uri("/v1/chat/completions")
        .header(header::ORIGIN, "http://localhost:3000")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .unwrap();
    let (_, h, _) = send(&api, preflight).await;
    assert!(acao(&h), "chat completions preflight keeps CORS");
    let chat = Request::post("/v1/chat/completions")
        .header(header::ORIGIN, "http://localhost:3000")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"messages\":[]}"))
        .unwrap();
    let (st, h, _) = send(&api, chat).await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "no key: rejected before any VM work"
    );
    assert!(acao(&h), "chat completions response keeps CORS");
    let health = Request::get("/health")
        .header(header::ORIGIN, "http://localhost:3000")
        .body(Body::empty())
        .unwrap();
    let (_, h, _) = send(&api, health).await;
    assert!(acao(&h));
}

#[test]
fn file_paths_are_templated_in_logs() {
    assert_eq!(
        log_path_template("/blender/v1/files/secret/name.blend"),
        "/blender/v1/files/{path}"
    );
    assert_eq!(log_path_template("/blender/v1/files"), "/blender/v1/files");
    assert_eq!(log_path_template("/v1/models"), "/v1/models");
}

// ---------------------------------------------------------------------------------------------
// Proxy
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn proxy_never_wakes_the_vm() {
    let dir = TempDir::new();
    let state = keyed_state();
    let app = app(&state, test_env(&dir.0)).await;
    for (status, expect) in [
        (ServiceStatus::Sleeping, "service_not_running"),
        (ServiceStatus::Error, "service_not_running"),
        (ServiceStatus::Stopping, "service_not_running"),
        (ServiceStatus::Starting, "service_starting"),
    ] {
        set_status(&state, status, unused_port()).await;
        let (st, _, v) = send(
            &app,
            post_json("/blender/v1/jobs", json!({"type": "scene"})),
        )
        .await;
        assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, expect));
        assert_eq!(v["error"]["retryable"], true);
        assert_eq!(status_of(&state).await, status, "status is never changed");
    }
    assert_eq!(state.request_activity(ServiceId::Blender).in_flight, 0);
}

#[tokio::test]
async fn proxy_without_worker_token_is_503() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Running, unused_port()).await;
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(&app, get_req("/blender/v1/scene")).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::SERVICE_UNAVAILABLE, "token_missing")
    );
}

#[tokio::test]
async fn proxy_swaps_client_credentials_for_the_worker_token_and_filters_headers() {
    let worker = Router::new().route(
        "/v1/blender/jobs",
        post(|| async {
            let mut r = (
                StatusCode::ACCEPTED,
                Json(json!({"job_id": "j1", "status": "running"})),
            )
                .into_response();
            r.headers_mut()
                .insert("x-internal", HeaderValue::from_static("1"));
            r.headers_mut()
                .insert(header::SET_COOKIE, HeaderValue::from_static("a=b"));
            r
        }),
    );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    let r = req(Method::POST, "/blender/v1/jobs")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, "session=1")
        .body(Body::from(
            json!({"type": "exec", "params": {"code": "x=1"}}).to_string(),
        ))
        .unwrap();
    let (st, h, v) = send(&app, r).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(v["job_id"], "j1");
    assert!(h.get(header::CONTENT_TYPE).is_some());
    assert!(h.get("x-internal").is_none());
    assert!(h.get(header::SET_COOKIE).is_none());
    let seen = log.all();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/blender/jobs");
    assert_eq!(
        seen[0].auth.as_deref(),
        Some(format!("Bearer {WORKER_TOKEN}").as_str())
    );
    assert!(!seen[0].cookie);
    assert!(!String::from_utf8_lossy(&seen[0].body).contains(KEY));
}

#[tokio::test]
async fn proxy_forwards_only_allowlisted_query_parameters() {
    let worker = Router::new()
        .route(
            "/v1/blender/files",
            get(|| async { Json(json!({"files": []})) }),
        )
        .route(
            "/v1/blender/jobs/:id",
            get(|| async { Json(json!({"status": "running"})) }),
        );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, _) = send(
        &app,
        get_req("/blender/v1/files?prefix=renders%2Fa&root=drive&evil=1&token=x"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = send(&app, get_req("/blender/v1/jobs/abc-123?wait_secs=999")).await;
    assert_eq!(st, StatusCode::OK);
    let seen = log.all();
    assert_eq!(
        seen[0].query.as_deref(),
        Some("prefix=renders%2Fa&root=drive")
    );
    assert_eq!(
        seen[1].query.as_deref(),
        Some("wait_secs=55"),
        "wait is clamped"
    );

    for bad in [
        "/blender/v1/files?root=etc",
        "/blender/v1/files?prefix=..%2Fx",
        "/blender/v1/jobs/abc?wait_secs=-1",
        "/blender/v1/jobs/a.b",
    ] {
        let (st, _, _) = send(&app, get_req(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(
        log.all().len(),
        2,
        "invalid requests never reach the worker"
    );
}

#[tokio::test]
async fn file_paths_are_validated_before_reaching_the_worker() {
    let worker = Router::new()
        .route(
            "/v1/blender/files/*p",
            get(|| async { "x" }).put(|| async { "x" }),
        )
        .route("/v1/blender/jobs", post(|| async { "x" }));
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    for uri in [
        "/blender/v1/files/..%2Fjobs",
        "/blender/v1/files/%2e%2e/x",
        "/blender/v1/files/a%00b",
        "/blender/v1/files/a//b",
        "/blender/v1/files/a/./b",
        "/blender/v1/files/%2Fetc%2Fpasswd",
        "/blender/v1/files/~root",
        "/blender/v1/files/C:x",
        "/blender/v1/files/a%5Cb",
        "/blender/v1/files/a%0Ab",
    ] {
        let (st, _, v) = send(&app, get_req(uri)).await;
        assert_eq!(
            (st, code(&v)),
            (StatusCode::BAD_REQUEST, "path_invalid"),
            "{uri}"
        );
    }
    let put = req(Method::PUT, "/blender/v1/files/dir/.hidden")
        .header(header::CONTENT_LENGTH, "1")
        .body(Body::from("x"))
        .unwrap();
    assert_eq!(send(&app, put).await.0, StatusCode::BAD_REQUEST);
    assert!(
        log.all().is_empty(),
        "nothing reached the worker: {:?}",
        log.paths()
    );

    // Valid nested paths are rebuilt segment by segment (percent-encoded once).
    let (st, _, _) = send(
        &app,
        get_req("/blender/v1/files/renders/a%20b.png?root=outputs"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let seen = log.all();
    assert_eq!(seen[0].path, "/v1/blender/files/renders/a%20b.png");
    assert_eq!(seen[0].query.as_deref(), Some("root=outputs"));
}

#[tokio::test]
async fn put_streams_with_content_length_and_enforces_limits() {
    let worker = Router::new().route(
        "/v1/blender/files/*p",
        put(|| async { Json(json!({"path": "a.bin", "size": 5})) }),
    );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let mut env = test_env(&dir.0);
    env.max_upload_bytes = 16;
    let app = app(&state, env).await;

    // Missing Content-Length (chunked upload).
    let r = req(Method::PUT, "/blender/v1/files/a.bin")
        .header(header::TRANSFER_ENCODING, "chunked")
        .body(Body::from("hello"))
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::LENGTH_REQUIRED);
    // Declared size above the limit.
    let r = req(Method::PUT, "/blender/v1/files/a.bin")
        .header(header::CONTENT_LENGTH, "17")
        .body(Body::from(vec![0u8; 17]))
        .unwrap();
    let (st, _, v) = send(&app, r).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    assert!(log.all().is_empty());

    let before = log.all().len();
    let r = req(Method::PUT, "/blender/v1/files/dir/a.bin?root=workspace")
        .header(header::CONTENT_LENGTH, "5")
        .body(Body::from("hello"))
        .unwrap();
    let (st, _, v) = send(&app, r).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let seen = log.all();
    assert_eq!(seen.len(), before + 1);
    let last = seen.last().unwrap();
    assert_eq!(last.method, "PUT");
    assert_eq!(last.path, "/v1/blender/files/dir/a.bin");
    assert_eq!(last.body, b"hello");
    assert_eq!(last.content_length.as_deref(), Some("5"));
    assert!(!last.chunked, "the worker requires Content-Length framing");
}

/// hyper enforces Content-Length framing on a real socket, so a lying length is checked on the
/// counting stream itself (defense in depth for any other transport).
#[tokio::test]
async fn upload_counter_fails_bodies_that_do_not_match_their_content_length() {
    async fn drain(body: Body, declared: u64) -> (Vec<u8>, bool, u8) {
        let flag = Arc::new(AtomicU8::new(UPLOAD_OK));
        let mut s = Box::pin(counted_upload(
            body,
            declared,
            Duration::from_secs(5),
            flag.clone(),
        ));
        let mut got = Vec::new();
        let mut failed = false;
        while let Some(item) = s.next().await {
            match item {
                Ok(b) => got.extend_from_slice(&b),
                Err(_) => failed = true,
            }
        }
        (got, failed, flag.load(Ordering::SeqCst))
    }
    let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
        Ok(Bytes::from_static(b"abcd")),
        Ok(Bytes::from_static(b"efgh")),
    ];
    let (got, failed, flag) = drain(Body::from_stream(futures_util::stream::iter(chunks)), 4).await;
    assert!(failed);
    assert_eq!(flag, UPLOAD_OVERFLOW);
    assert_eq!(got, b"abcd", "the extra bytes are never forwarded");
    let (_, failed, flag) = drain(Body::from("abcd"), 10).await;
    assert!(failed);
    assert_eq!(flag, UPLOAD_SHORT);
    let (got, failed, flag) = drain(Body::from("abcd"), 4).await;
    assert!(!failed);
    assert_eq!((got.as_slice(), flag), (&b"abcd"[..], UPLOAD_OK));
}

#[tokio::test]
async fn upstream_timeout_is_502_and_leaves_the_service_status_alone() {
    let worker = Router::new().route(
        "/v1/blender/scene",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            Json(json!({}))
        }),
    );
    let (state, _, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let mut env = test_env(&dir.0);
    env.timeouts.scene = Duration::from_millis(300);
    let app = app(&state, env).await;
    let started = std::time::Instant::now();
    let (st, _, v) = send(&app, get_req("/blender/v1/scene")).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "per-route timeout applied"
    );
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_GATEWAY, "upstream_timeout")
    );
    assert_eq!(status_of(&state).await, ServiceStatus::Running);
    let rt = state.services.read().await[&ServiceId::Blender].clone();
    assert!(rt.error_message.is_none());
}

#[tokio::test]
async fn job_wait_extends_the_request_timeout() {
    let worker = Router::new().route(
        "/v1/blender/jobs",
        post(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Json(json!({"status": "succeeded"}))
        }),
    );
    let (state, _, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let mut env = test_env(&dir.0);
    env.timeouts.job_slack = Duration::from_millis(500);
    let app = app(&state, env).await;
    let (st, _, v) = send(
        &app,
        post_json("/blender/v1/jobs", json!({"type": "scene"})),
    )
    .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_GATEWAY, "upstream_timeout")
    );
    let (st, _, v) = send(
        &app,
        post_json("/blender/v1/jobs", json!({"type": "scene", "wait_secs": 2})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn unreachable_worker_is_502_and_leaves_the_service_status_alone() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Running, unused_port()).await;
    state.set_blender_worker_token(Some(WorkerToken::from_string(WORKER_TOKEN.into())));
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(&app, get_req("/blender/v1/scene")).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_GATEWAY, "upstream_unreachable")
    );
    assert!(
        !v.to_string().contains("127.0.0.1"),
        "no URL in the error: {v}"
    );
    assert_eq!(status_of(&state).await, ServiceStatus::Running);
}

#[tokio::test]
async fn request_stays_in_flight_until_the_body_is_streamed() {
    let worker = Router::new().route(
        "/v1/blender/files/*p",
        get(|| async {
            let chunks = futures_util::stream::unfold(0u8, |i| async move {
                if i >= 3 {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
                Some((Ok::<_, std::io::Error>(Bytes::from(vec![i; 4])), i + 1))
            });
            Body::from_stream(chunks)
        }),
    );
    let (state, _, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(app.url("/blender/v1/files/out.png"))
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(state.request_activity(ServiceId::Blender).in_flight >= 1);
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.len(), 12);
    // The server drops the guard just after the last byte is written; poll for it.
    for _ in 0..100 {
        if state.request_activity(ServiceId::Blender).in_flight == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.request_activity(ServiceId::Blender).in_flight, 0);
    assert!(state
        .request_activity(ServiceId::Blender)
        .last_finished_at
        .is_some());
}

#[tokio::test]
async fn stalled_download_is_cut_off_by_the_idle_timeout() {
    let worker = Router::new().route(
        "/v1/blender/files/*p",
        get(|| async {
            let chunks = futures_util::stream::unfold(0u8, |i| async move {
                if i == 1 {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                if i >= 2 {
                    return None;
                }
                Some((Ok::<_, std::io::Error>(Bytes::from_static(b"data")), i + 1))
            });
            Body::from_stream(chunks)
        }),
    );
    let (state, _, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let mut env = test_env(&dir.0);
    env.timeouts.idle = Duration::from_millis(300);
    let app = app(&state, env).await;
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(app.url("/blender/v1/files/out.png"))
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap();
    let started = std::time::Instant::now();
    assert!(resp.bytes().await.is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
}

// ---------------------------------------------------------------------------------------------
// /status, /start, /stop
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn status_reports_api_version_and_blender_details() {
    let dir = TempDir::new();
    let state = keyed_state();
    state.update_blender_meta(|m| {
        m.blender_version = Some("5.2.5".into());
        m.dirty_scene = Some(true);
    });
    let app = app(&state, test_env(&dir.0)).await;
    let (st, h, v) = send(&app, get_req("/blender/v1/status")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!h.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    assert_eq!(v["api_version"], 1);
    assert_eq!(v["service"], "blender");
    assert_eq!(v["status"], "sleeping");
    assert_eq!(v["boot_stage"], "idle");
    assert_eq!(v["blender_meta"]["blender_version"], "5.2.5");
    assert_eq!(v["requested_gpu"], "L4");
    assert!(!v.to_string().contains(WORKER_TOKEN));
}

#[tokio::test]
async fn start_validates_gpu_and_does_not_double_start() {
    let dir = TempDir::new();
    let state = keyed_state();
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(
        &app,
        post_json("/blender/v1/start", json!({"gpu": "RTX9090"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("T4"));
    let (st, _, _) = send(&app, post_json("/blender/v1/start", json!({"gpu": 4}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    set_status(&state, ServiceStatus::Running, unused_port()).await;
    let (st, _, v) = send(&app, post_json("/blender/v1/start", json!({}))).await;
    assert_eq!((st, v["started"].as_bool()), (StatusCode::OK, Some(false)));
    set_status(&state, ServiceStatus::Starting, unused_port()).await;
    let (st, _, _) = send(&app, post_json("/blender/v1/start", json!({"gpu": "t4"}))).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    set_status(&state, ServiceStatus::Stopping, unused_port()).await;
    let (st, _, v) = send(&app, post_json("/blender/v1/start", json!({}))).await;
    assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "service_stopping"));

    // A start already in progress (lock held) is not started again.
    set_status(&state, ServiceStatus::Sleeping, unused_port()).await;
    let lock = state.start_locks[&ServiceId::Blender].clone();
    let _held = lock.lock().await;
    let (st, _, v) = send(&app, post_json("/blender/v1/start", json!({}))).await;
    assert_eq!(
        (st, v["started"].as_bool()),
        (StatusCode::ACCEPTED, Some(false))
    );
    assert_eq!(status_of(&state).await, ServiceStatus::Sleeping);
}

#[tokio::test]
async fn start_refused_before_starting_reports_the_error_not_the_stale_state() {
    // A Blender build that is not allowed is refused before the status changes, so the
    // previous Error (with its old message) is still in the runtime state. /start must
    // report the new refusal instead of the stale state.
    let mut cfg = AppConfig::default();
    let mut bad = crate::config::load_base_catalog()
        .into_iter()
        .find(|m| m.service == ServiceId::Blender)
        .unwrap();
    bad.id = "blender-unofficial".into();
    bad.hf_repo = "someone/blender-mod".into();
    cfg.custom_models.push(bad);
    cfg.services
        .get_mut(&ServiceId::Blender)
        .unwrap()
        .selected_model_id = "blender-unofficial".into();
    let state = AppState::new_with_blender_key(cfg, KEY.to_string());
    set_status(&state, ServiceStatus::Error, unused_port()).await;
    state
        .services
        .write()
        .await
        .get_mut(&ServiceId::Blender)
        .unwrap()
        .error_message = Some("an older failure".into());
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(&app, post_json("/blender/v1/start", json!({}))).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::CONFLICT, "start_failed"),
        "{v}"
    );
    assert_eq!(v["error_code"], "BLENDER_MODEL_NOT_ALLOWED", "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("someone/blender-mod"),
        "{v}"
    );
    assert_eq!(status_of(&state).await, ServiceStatus::Error);
}

#[tokio::test]
async fn stop_refuses_an_unsaved_scene_using_a_fresh_health_read() {
    // The cached details say "clean", but the worker turned dirty a moment ago.
    let worker = Router::new().route(
        "/health",
        get(|| async { Json(health_json(true, "pending")) }),
    );
    let (state, log, _) = running_with_worker(worker).await;
    state.set_blender_meta(Some(BlenderRuntimeMeta {
        dirty_scene: Some(false),
        drive_sync_state: Some("synced".into()),
        ..Default::default()
    }));
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(&app, post_json("/blender/v1/stop", json!({}))).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::CONFLICT, "dirty_scene_unsaved"),
        "{v}"
    );
    assert_eq!(v["dirty_scene"], true);
    assert_eq!(log.paths(), vec!["/health"]);
    assert_eq!(
        status_of(&state).await,
        ServiceStatus::Running,
        "nothing was stopped"
    );
    assert_eq!(state.pre_stop_calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn stop_assumes_dirty_when_the_worker_is_unreachable_and_nothing_is_known() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Error, unused_port()).await;
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(&app, post_json("/blender/v1/stop", json!({"force": false}))).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::CONFLICT, "dirty_scene_unsaved")
    );
    // The last known value before the worker went away counts too.
    state.set_blender_meta(Some(BlenderRuntimeMeta {
        last_known_dirty: Some(true),
        ..Default::default()
    }));
    let (st, _, _) = send(&app, post_json("/blender/v1/stop", json!({}))).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _, _) = send(&app, post_json("/blender/v1/stop", json!({"force": "yes"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(status_of(&state).await, ServiceStatus::Error);
}

#[cfg(unix)]
#[tokio::test]
async fn stop_of_a_saved_scene_stops_through_the_normal_stop_path() {
    use crate::test_support::{MockColabPathGuard, COLAB_PATH_LOCK};
    let _path_lock = COLAB_PATH_LOCK.lock().await;
    let _colab = MockColabPathGuard::new("#!/bin/sh\nexit 0\n");
    let worker = Router::new().route(
        "/health",
        get(|| async { Json(health_json(false, "synced")) }),
    );
    let (state, _, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let app = app(&state, test_env(&dir.0)).await;
    let (st, _, v) = send(&app, post_json("/blender/v1/stop", json!({}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["stopped"], true);
    assert!(v["rescue_path"].is_null());
    assert_eq!(status_of(&state).await, ServiceStatus::Sleeping);
}

// ---------------------------------------------------------------------------------------------
// /restore
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn restore_rejects_names_outside_the_rescue_dir() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Running, unused_port()).await;
    let app = app(&state, test_env(&dir.0)).await;
    for name in [
        "../x.blend",
        "a/b.blend",
        ".autosave.blend",
        "x.txt",
        "..blend",
        "/etc/x.blend",
    ] {
        let (st, _, v) = send(
            &app,
            post_json("/blender/v1/restore", json!({"file": name})),
        )
        .await;
        assert_eq!(
            (st, code(&v)),
            (StatusCode::BAD_REQUEST, "path_invalid"),
            "{name}"
        );
    }
    let (st, _, v) = send(&app, post_json("/blender/v1/restore", json!({}))).await;
    assert_eq!((st, code(&v)), (StatusCode::NOT_FOUND, "rescue_not_found"));
    #[cfg(unix)]
    {
        let outside = TempDir::new();
        std::fs::write(outside.0.join("secret.blend"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret.blend"), dir.0.join("link.blend"))
            .unwrap();
        let (st, _, _) = send(
            &app,
            post_json("/blender/v1/restore", json!({"file": "link.blend"})),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "symlinks are not followed");
    }
}

#[tokio::test]
async fn restore_streams_the_latest_rescue_and_opens_it() {
    let worker = Router::new()
        .route(
            "/v1/blender/files/*p",
            put(|| async { Json(json!({"path": ".restore.blend", "size": 9})) }),
        )
        .route(
            "/v1/blender/jobs",
            post(|| async { Json(json!({"job_id": "j-open", "status": "succeeded"})) }),
        );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    std::fs::write(dir.0.join("20261211T100000000Z.blend"), b"old-scene").unwrap();
    std::fs::write(dir.0.join("20261211T110000000Z.blend"), b"new-scene").unwrap();
    std::fs::write(
        dir.0.join("20261211T110000000Z.deps.json"),
        br#"{"missing":["tex.png"]}"#,
    )
    .unwrap();
    std::fs::write(dir.0.join("20261211T120000000Z.blend.part"), b"partial").unwrap();
    let mut env = test_env(&dir.0);
    let app_ok = app(&state, env.clone()).await;
    let (st, _, v) = send(
        &app_ok,
        post_json("/blender/v1/restore", json!({"file": "latest"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["job_id"], "j-open");
    assert_eq!(v["restore"]["file"], "20261211T110000000Z.blend");
    assert_eq!(v["restore"]["deps"]["missing"][0], "tex.png");
    let seen = log.all();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "PUT");
    assert_eq!(seen[0].path, "/v1/blender/files/.restore.blend");
    assert_eq!(seen[0].query.as_deref(), Some("root=workspace"));
    assert_eq!(seen[0].body, b"new-scene");
    assert_eq!(seen[0].content_length.as_deref(), Some("9"));
    assert_eq!(
        seen[0].auth.as_deref(),
        Some(format!("Bearer {WORKER_TOKEN}").as_str())
    );
    let job: Value = serde_json::from_slice(&seen[1].body).unwrap();
    assert_eq!(job["type"], "open");
    assert_eq!(job["params"]["source"], ".restore.blend");

    env.max_rescue_bytes = 4;
    let app_small = app(&state, env).await;
    let (st, _, _) = send(
        &app_small,
        post_json(
            "/blender/v1/restore",
            json!({"file": "20261211T100000000Z.blend"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(log.all().len(), 2);
}

// ---------------------------------------------------------------------------------------------
// pre_stop
// ---------------------------------------------------------------------------------------------

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[tokio::test]
async fn pre_stop_runs_only_for_running_or_error() {
    let dir = TempDir::new();
    let state = keyed_state();
    let env = test_env(&dir.0);
    for prev in [
        ServiceStatus::Sleeping,
        ServiceStatus::Stopping,
        ServiceStatus::Starting,
    ] {
        let out = pre_stop_with(&state, PreStopReason::User, prev, &env).await;
        assert_eq!(out, PreStopOutcome::default());
    }
    assert_eq!(state.pre_stop_calls.load(Ordering::Relaxed), 0);
    assert!(state.blender_last_rescue().is_none());
}

#[tokio::test]
async fn pre_stop_flushes_first_and_skips_the_rescue_once_synced() {
    let flushed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f1 = Arc::clone(&flushed);
    let f2 = Arc::clone(&flushed);
    let worker = Router::new()
        .route(
            "/health",
            get(move || {
                let done = f1.load(Ordering::SeqCst);
                async move {
                    Json(if done {
                        health_json(false, "synced")
                    } else {
                        health_json(true, "pending")
                    })
                }
            }),
        )
        .route(
            "/v1/blender/flush",
            post(move || {
                f2.store(true, Ordering::SeqCst);
                async { Json(json!({"drive_sync_pending": false})) }
            }),
        );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let env = test_env(&dir.0);
    let out = pre_stop_with(&state, PreStopReason::User, ServiceStatus::Running, &env).await;
    assert!(out.flushed);
    assert!(
        out.rescue_path.is_none() && out.rescue_error.is_none(),
        "{out:?}"
    );
    assert_eq!(log.paths(), vec!["/health", "/v1/blender/flush", "/health"]);
    let flush = &log.all()[1];
    assert_eq!(
        flush.auth.as_deref(),
        Some(format!("Bearer {WORKER_TOKEN}").as_str())
    );
    assert!(listing(&dir.0).is_empty());
    assert!(state.blender_last_rescue().is_none());
    assert_eq!(state.pre_stop_calls.load(Ordering::Relaxed), 1);
}

/// A flush that hangs only gets a third of the budget; the rescue still runs afterwards.
#[tokio::test]
async fn pre_stop_rescues_after_a_hanging_flush_within_the_budget() {
    let worker = Router::new()
        .route(
            "/health",
            get(|| async { Json(health_json(true, "pending")) }),
        )
        .route(
            "/v1/blender/flush",
            post(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Json(json!({}))
            }),
        )
        .route(
            "/v1/blender/files/*p",
            get(|AxPath(p): AxPath<String>| async move {
                if p == ".autosave.blend" {
                    (StatusCode::OK, Bytes::from_static(b"scene")).into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }),
        );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let mut env = test_env(&dir.0);
    env.budget_override = Some(Duration::from_secs(3));
    let started = std::time::Instant::now();
    let out = pre_stop_with(&state, PreStopReason::KillAll, ServiceStatus::Running, &env).await;
    assert!(
        started.elapsed() < Duration::from_millis(2900),
        "{:?}",
        started.elapsed()
    );
    assert!(!out.flushed);
    assert_eq!(
        std::fs::read(out.rescue_path.expect("rescued")).unwrap(),
        b"scene"
    );
    let paths = log.paths();
    assert_eq!(
        paths[..3],
        [
            "/health",
            "/v1/blender/flush",
            "/v1/blender/files/.autosave.blend"
        ]
    );
    let flush: Value = serde_json::from_slice(&log.all()[1].body).unwrap();
    assert_eq!(
        flush["timeout_secs"], 1,
        "the worker is told the short limit too"
    );
}

#[tokio::test]
async fn pre_stop_downloads_the_autosave_over_the_tunnel() {
    let worker = Router::new()
        .route(
            "/health",
            get(|| async { Json(health_json(true, "unverified")) }),
        )
        .route(
            "/v1/blender/files/*p",
            get(|AxPath(p): AxPath<String>| async move {
                match p.as_str() {
                    ".autosave.blend" => {
                        (StatusCode::OK, Bytes::from_static(b"BLENDER-scene")).into_response()
                    }
                    ".autosave.deps.json" => {
                        (StatusCode::OK, Bytes::from_static(br#"{"missing":[]}"#)).into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        );
    let (state, log, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let runner = Arc::new(FakeRunner::default());
    let mut env = test_env(&dir.0.join("rescue"));
    env.runner = runner.clone();
    let out = pre_stop_with(&state, PreStopReason::Idle, ServiceStatus::Running, &env).await;
    let path = out.rescue_path.clone().expect("rescued");
    assert!(out.rescue_error.is_none());
    assert_eq!(std::fs::read(&path).unwrap(), b"BLENDER-scene");
    let files = listing(&env.rescue_dir);
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files.iter().any(|f| f.ends_with(".deps.json")));
    assert!(files.iter().all(|f| !f.ends_with(".part")));
    let seen = log.all();
    assert_eq!(seen[1].query.as_deref(), Some("root=workspace"));
    assert_eq!(seen[1].path, "/v1/blender/files/.autosave.blend");
    assert!(
        runner.calls().is_empty(),
        "the tunnel worked, no colab fallback"
    );
    let info = state.blender_last_rescue().unwrap();
    assert_eq!(info.reason, "idle");
    assert_eq!(info.path.as_deref(), Some(path.as_path()));
    assert_eq!(info.size_bytes, Some(13));
    assert_eq!(
        info.sha256.as_deref(),
        Some(hex(&Sha256::digest(b"BLENDER-scene")).as_str())
    );
    assert!(info.deps_path.is_some());
    let notes = notifications(&state);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].title, "Blender Sahnesi Kurtarıldı");
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(notes[0].body.contains(&name), "{notes:?}");
    assert!(
        !notes[0]
            .body
            .contains(&env.rescue_dir.display().to_string()),
        "file name only, no local path: {notes:?}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&env.rescue_dir), 0o700);
        assert_eq!(mode(&path), 0o600);
    }
}

#[tokio::test]
async fn pre_stop_budget_exceeded_leaves_no_partial_rescue() {
    let worker = Router::new()
        .route(
            "/health",
            get(|| async { Json(health_json(true, "unverified")) }),
        )
        .route(
            "/v1/blender/files/*p",
            get(|| async {
                let chunks = futures_util::stream::unfold(0u32, |i| async move {
                    if i > 0 {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    Some((Ok::<_, std::io::Error>(Bytes::from(vec![7u8; 1024])), i + 1))
                });
                Body::from_stream(chunks)
            }),
        );
    let (state, _, _) = running_with_worker(worker).await;
    let dir = TempDir::new();
    let mut env = test_env(&dir.0);
    env.budget_override = Some(Duration::from_millis(800));
    let started = std::time::Instant::now();
    let out = pre_stop_with(
        &state,
        PreStopReason::Guardrail,
        ServiceStatus::Running,
        &env,
    )
    .await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the budget bounds the hook"
    );
    assert_eq!(out.rescue_error.as_deref(), Some("budget_exceeded"));
    assert!(out.rescue_path.is_none());
    assert!(
        listing(&dir.0).is_empty(),
        "no .blend and no .part: {:?}",
        listing(&dir.0)
    );
    let info = state.blender_last_rescue().unwrap();
    assert_eq!(info.error.as_deref(), Some("budget_exceeded"));
    assert_eq!(info.reason, "guardrail");
}

#[test]
fn guardrail_and_kill_all_get_the_short_budget() {
    assert_eq!(PreStopReason::Guardrail.budget(), Duration::from_secs(60));
    assert_eq!(PreStopReason::KillAll.budget(), Duration::from_secs(60));
    assert_eq!(PreStopReason::Idle.budget(), Duration::from_secs(180));
}

#[tokio::test]
async fn pre_stop_without_a_tunnel_uses_colab_exec_and_download() {
    let dir = TempDir::new();
    let state = keyed_state();
    // Error: tunnel gone, no token; the last known state was dirty.
    set_status(&state, ServiceStatus::Error, unused_port()).await;
    state.set_blender_meta(Some(BlenderRuntimeMeta {
        last_known_dirty: Some(true),
        ..Default::default()
    }));
    let runner = Arc::new(FakeRunner::with_content(b"scene-bytes"));
    let mut env = test_env(&dir.0);
    env.runner = runner.clone();
    let out = pre_stop_with(&state, PreStopReason::User, ServiceStatus::Error, &env).await;
    let path = out.rescue_path.expect("rescued via colab");
    assert_eq!(std::fs::read(&path).unwrap(), b"scene-bytes");
    let calls = runner.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(calls[0][..3], ["exec", "-s", "colabdash-blender"]);
    assert_eq!(calls[1][0], "download");
    assert!(calls[1][3].starts_with("/content/blender_rescue_") && calls[1][3].ends_with(".blend"));
    assert!(calls[1][4].ends_with(".blend.part"));
    assert!(calls[2][3].ends_with(".deps.json"));
    let files = listing(&dir.0);
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files.iter().all(|f| !f.ends_with(".part")));
}

#[tokio::test]
async fn pre_stop_colab_fallback_failures_are_reported_not_fatal() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Error, unused_port()).await;

    // exec fails (session gone) -> transport_unavailable.
    let runner = Arc::new(FakeRunner {
        exec_fails: true,
        ..FakeRunner::with_content(b"x")
    });
    let mut env = test_env(&dir.0);
    env.runner = runner.clone();
    let out = pre_stop_with(&state, PreStopReason::KillAll, ServiceStatus::Error, &env).await;
    assert_eq!(out.rescue_error.as_deref(), Some("transport_unavailable"));
    assert_eq!(runner.calls().len(), 1);

    // Download does not match the size/hash the VM printed -> nothing is kept.
    let runner = Arc::new(FakeRunner {
        corrupt_download: true,
        ..FakeRunner::with_content(b"the-real-scene")
    });
    env.runner = runner;
    let out = pre_stop_with(&state, PreStopReason::User, ServiceStatus::Error, &env).await;
    assert_eq!(out.rescue_error.as_deref(), Some("size_mismatch"));
    assert!(listing(&dir.0).is_empty(), "{:?}", listing(&dir.0));

    let notes = notifications(&state);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes
        .iter()
        .all(|n| n.title == "Blender Sahnesi Kurtarılamadı"
            && n.urgency == crate::notifications::NotificationUrgency::Critical));
    assert!(notes[0].body.contains("transport_unavailable"), "{notes:?}");

    // No autosave on the VM: nothing to rescue, so no desktop alert.
    env.runner = Arc::new(FakeRunner::default());
    let out = pre_stop_with(&state, PreStopReason::User, ServiceStatus::Error, &env).await;
    assert_eq!(out.rescue_error.as_deref(), Some("no_autosave"));
    assert_eq!(notifications(&state).len(), 2);
}

/// A worker relaunch runs the same hook but the VM keeps running: neither the saved nor the
/// failed rescue alert may say the VM stopped (it used to, for every reason).
#[tokio::test]
async fn pre_stop_for_a_relaunch_does_not_announce_a_vm_stop() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Error, unused_port()).await;
    let mut env = test_env(&dir.0);

    env.runner = Arc::new(FakeRunner::with_content(b"scene-bytes"));
    let out = pre_stop_with(&state, PreStopReason::Relaunch, ServiceStatus::Error, &env).await;
    assert!(out.rescue_path.is_some(), "{out:?}");
    env.runner = Arc::new(FakeRunner {
        exec_fails: true,
        ..FakeRunner::with_content(b"x")
    });
    let out = pre_stop_with(&state, PreStopReason::Relaunch, ServiceStatus::Error, &env).await;
    assert_eq!(out.rescue_error.as_deref(), Some("transport_unavailable"));
    // The same failure before a real stop, for contrast.
    pre_stop_with(&state, PreStopReason::Idle, ServiceStatus::Error, &env).await;

    let notes = notifications(&state);
    assert_eq!(notes.len(), 3, "{notes:?}");
    assert_eq!(notes[0].title, "Blender Sahnesi Kurtarıldı");
    assert_eq!(notes[1].title, "Blender Sahnesi Kurtarılamadı");
    for relaunch in &notes[..2] {
        assert!(!relaunch.body.contains("durdurulmadan"), "{relaunch:?}");
        assert!(relaunch.body.contains("VM açık kalıyor"), "{relaunch:?}");
    }
    assert!(notes[0].body.contains(".blend"), "{notes:?}");
    assert!(notes[1].body.contains("transport_unavailable"), "{notes:?}");
    assert!(notes[2].body.contains("VM durdurulmadan önce"), "{notes:?}");
    assert_eq!(state.blender_last_rescue().unwrap().reason, "idle");
}

fn notifications(state: &Arc<AppState>) -> Vec<crate::notifications::NotificationPayload> {
    state
        .notification_log
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[tokio::test]
async fn pre_stop_skips_the_rescue_for_a_known_clean_scene() {
    let dir = TempDir::new();
    let state = keyed_state();
    set_status(&state, ServiceStatus::Error, unused_port()).await;
    state.set_blender_meta(Some(BlenderRuntimeMeta {
        last_known_dirty: Some(false),
        ..Default::default()
    }));
    let runner = Arc::new(FakeRunner::with_content(b"x"));
    let mut env = test_env(&dir.0);
    env.runner = runner.clone();
    let out = pre_stop_with(&state, PreStopReason::User, ServiceStatus::Error, &env).await;
    assert_eq!(out, PreStopOutcome::default());
    assert!(runner.calls().is_empty());
    assert_eq!(state.pre_stop_calls.load(Ordering::Relaxed), 1);
}

#[test]
fn rescue_copy_script_has_no_secrets_and_a_size_cap() {
    let s = rescue_copy_script("20261211T101530123Z", 1234);
    assert!(s.contains("/content/blender_rescue_20261211T101530123Z.blend"));
    assert!(s.contains("> 1234"));
    assert!(!s.contains("bwt-") && !s.contains("HF_TOKEN"));
    assert_eq!(
        parse_rescue_marker("x\nCBP_RESCUE {\"size\": 3}\n").unwrap()["size"],
        3
    );
}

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
        assert_eq!(
            serde_json::to_value(r).unwrap(),
            serde_json::json!(r.as_str())
        );
    }
    assert_eq!(PreStopReason::User.budget(), Duration::from_secs(180));
    assert_eq!(PreStopReason::Guardrail.budget(), Duration::from_secs(60));
    assert_eq!(PreStopReason::Relaunch.budget(), Duration::from_secs(120));
}

#[test]
fn validate_relpath_rules() {
    assert!(validate_relpath("a/b.png", false).is_ok());
    assert!(validate_relpath(".autosave.blend", false).is_ok());
    for bad in [
        "", "/a", "~a", "C:a", "a//b", "a/./b", "a/../b", "..", "a\\b", "a\u{0}b",
    ] {
        assert!(validate_relpath(bad, false).is_err(), "{bad:?}");
    }
    assert!(validate_relpath(&"a".repeat(1025), false).is_err());
    assert!(validate_relpath("dir/.x", true).is_err());
    assert!(validate_relpath("dir/x", true).is_ok());
}
