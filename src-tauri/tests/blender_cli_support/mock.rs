//! Tiny scripted mock of the `/blender/v1/*` gateway, shared by the CLI unit tests
//! (`src/blender_cli.rs`) and the binary integration test (`tests/blender_cli_bin.rs`).
//! It runs on its own thread with its own Tokio runtime so sync tests can use it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use serde_json::{json, Value};

#[derive(Clone)]
pub enum Reply {
    Json(u16, Value),
    Raw {
        status: u16,
        body: Vec<u8>,
        headers: Vec<(String, String)>,
    },
    /// Wait `ms` before answering with the inner reply.
    Delay(u64, Box<Reply>),
}

#[derive(Clone, Debug)]
pub struct Rec {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

struct Inner {
    recs: Mutex<Vec<Rec>>,
    routes: Mutex<HashMap<String, Vec<Reply>>>,
}

#[derive(Clone)]
pub struct Mock {
    port: u16,
    inner: Arc<Inner>,
}

impl Mock {
    pub fn start() -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gateway");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let inner = Arc::new(Inner {
            recs: Mutex::new(Vec::new()),
            routes: Mutex::new(HashMap::new()),
        });
        let served = inner.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let app = Router::new().fallback(handle).with_state(served);
                let l = tokio::net::TcpListener::from_std(listener).unwrap();
                let _ = axum::serve(l, app).await;
            });
        });
        Mock { port, inner }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// `key` is `"METHOD /path"`. Replies are served in order; the last one repeats.
    pub fn script(&self, key: &str, replies: Vec<Reply>) {
        self.inner
            .routes
            .lock()
            .unwrap()
            .insert(key.to_string(), replies);
    }

    pub fn requests(&self) -> Vec<Rec> {
        self.inner.recs.lock().unwrap().clone()
    }
}

async fn handle(State(inner): State<Arc<Inner>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, 256 * 1024 * 1024).await.unwrap_or_default();
    let headers = parts
        .headers
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    inner.recs.lock().unwrap().push(Rec {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        headers,
        body: bytes.to_vec(),
    });
    let key = format!("{} {}", parts.method, parts.uri.path());
    let mut reply = {
        let mut routes = inner.routes.lock().unwrap();
        match routes.get_mut(&key) {
            Some(v) if v.len() > 1 => v.remove(0),
            Some(v) if v.len() == 1 => v[0].clone(),
            _ => Reply::Json(
                404,
                json!({"error": {"code": "not_found", "message": "no such route", "retryable": false}}),
            ),
        }
    };
    loop {
        match reply {
            Reply::Delay(ms, next) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                reply = *next;
            }
            Reply::Json(status, v) => {
                return Response::builder()
                    .status(StatusCode::from_u16(status).unwrap())
                    .header("content-type", "application/json")
                    .body(Body::from(v.to_string()))
                    .unwrap();
            }
            Reply::Raw {
                status,
                body,
                headers,
            } => {
                let mut b = Response::builder().status(StatusCode::from_u16(status).unwrap());
                for (k, v) in headers {
                    b = b.header(k, v);
                }
                return b.body(Body::from(body)).unwrap();
            }
        }
    }
}
