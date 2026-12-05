//! Agent Hub: run Claude Code, Codex, the local Colab router and any
//! OpenAI-compatible API from one panel.
//!
//! - CLI agents (`claude`, `codex`) are spawned without a shell, with their
//!   JSON streaming output parsed into normalized [`AgentEvent`]s.
//! - HTTP providers (Colab router, custom OpenAI-compatible endpoints) are
//!   streamed through `/chat/completions` with SSE.
//!
//! Every event is pushed to the UI via the `agent-event` Tauri event and kept
//! in memory; finished runs are persisted to `<config>/colab-dashboard/agent_runs.json`.

use crate::state::AppState;
use chrono::Utc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{oneshot, Mutex};

const MAX_EVENTS_PER_RUN: usize = 2000;
const MAX_PERSISTED_RUNS: usize = 200;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    ClaudeCode,
    Codex,
    Colab,
    OpenaiCompatible,
}

/// A user-defined OpenAI-compatible endpoint (OpenRouter, Ollama, Gemini, ...).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomProvider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub default_model: String,
}

/// What the UI sees for each provider. Never contains secrets.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub available: bool,
    pub detail: String,
    pub default_model: String,
    pub base_url: Option<String>,
    pub has_api_key: bool,
    pub removable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Idle,
    Done,
    Error,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    User,
    Text,
    Tool,
    ToolResult,
    Status,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEvent {
    pub run_id: String,
    pub seq: u64,
    pub at: String,
    pub kind: EventKind,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRun {
    pub id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub kind: ProviderKind,
    pub title: String,
    pub model: String,
    pub cwd: Option<String>,
    pub permission_mode: String,
    pub status: RunStatus,
    pub created_at: String,
    pub updated_at: String,
    /// Claude Code session id / Codex thread id, used to continue a run.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub events: Vec<AgentEvent>,
    /// Chat history for HTTP providers (OpenAI message format).
    #[serde(default)]
    pub history: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentRunSummary {
    pub id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub kind: ProviderKind,
    pub title: String,
    pub model: String,
    pub cwd: Option<String>,
    pub status: RunStatus,
    pub created_at: String,
    pub updated_at: String,
    pub cost_usd: Option<f64>,
    pub event_count: usize,
    pub last_text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StartRunRequest {
    pub provider_id: String,
    pub prompt: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// Claude Code: "default" | "acceptEdits" | "plan". Codex: "read-only" | "workspace-write".
    #[serde(default)]
    pub permission_mode: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct ProvidersFile {
    #[serde(default)]
    providers: Vec<CustomProvider>,
}

// ---------------------------------------------------------------------------
// Hub state
// ---------------------------------------------------------------------------

pub struct AgentHub {
    dir: PathBuf,
    runs: Mutex<HashMap<String, AgentRun>>,
    stops: Mutex<HashMap<String, oneshot::Sender<()>>>,
    custom: Mutex<Vec<CustomProvider>>,
}

impl AgentHub {
    pub fn load() -> Self {
        let dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("colab-dashboard");
        Self::load_from_dir(dir)
    }

    pub fn load_from_dir(dir: PathBuf) -> Self {
        let custom = std::fs::read_to_string(dir.join("agent_providers.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<ProvidersFile>(&raw).ok())
            .map(|f| f.providers)
            .unwrap_or_default();
        let mut runs: HashMap<String, AgentRun> = std::fs::read_to_string(dir.join("agent_runs.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<AgentRun>>(&raw).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        // Anything that was running when the app closed is no longer running.
        for run in runs.values_mut() {
            if run.status == RunStatus::Running {
                run.status = RunStatus::Stopped;
            }
        }
        Self {
            dir,
            runs: Mutex::new(runs),
            stops: Mutex::new(HashMap::new()),
            custom: Mutex::new(custom),
        }
    }

    async fn persist_custom(&self) -> Result<(), String> {
        let list = self.custom.lock().await.clone();
        let raw = serde_json::to_string_pretty(&ProvidersFile { providers: list })
            .map_err(|e| e.to_string())?;
        write_private(&self.dir.join("agent_providers.json"), &raw)
    }

    async fn persist_runs(&self) {
        let mut list: Vec<AgentRun> = self.runs.lock().await.values().cloned().collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list.truncate(MAX_PERSISTED_RUNS);
        if let Ok(raw) = serde_json::to_string(&list) {
            if let Err(e) = write_private(&self.dir.join("agent_runs.json"), &raw) {
                tracing::warn!("agent runs persist failed: {e}");
            }
        }
    }
}

fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, contents).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn summarize(run: &AgentRun) -> AgentRunSummary {
    let last_text = run
        .events
        .iter()
        .rev()
        .find(|e| matches!(e.kind, EventKind::Text | EventKind::Error))
        .map(|e| truncate(&e.text, 160))
        .unwrap_or_default();
    AgentRunSummary {
        id: run.id.clone(),
        provider_id: run.provider_id.clone(),
        provider_name: run.provider_name.clone(),
        kind: run.kind.clone(),
        title: run.title.clone(),
        model: run.model.clone(),
        cwd: run.cwd.clone(),
        status: run.status.clone(),
        created_at: run.created_at.clone(),
        updated_at: run.updated_at.clone(),
        cost_usd: run.cost_usd,
        event_count: run.events.len(),
        last_text,
    }
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

// ---------------------------------------------------------------------------
// Provider detection
// ---------------------------------------------------------------------------

async fn cli_version(bin: &str) -> Option<String> {
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        tokio::process::Command::new(bin)
            .arg("--version")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Some(if text.is_empty() { "installed".into() } else { text })
}

struct ColabTarget {
    base_url: String,
    api_key: Option<String>,
    default_model: String,
}

async fn colab_target(app_state: &Arc<AppState>) -> ColabTarget {
    let cfg = app_state.config.read().await;
    let default_model = app_state
        .get_catalog()
        .await
        .into_iter()
        .next()
        .map(|m| m.id)
        .unwrap_or_default();
    ColabTarget {
        base_url: format!("http://127.0.0.1:{}/openai/v1", cfg.api_port),
        api_key: cfg.api_key.clone(),
        default_model,
    }
}

async fn list_providers_inner(hub: &AgentHub, app_state: &Arc<AppState>) -> Vec<ProviderInfo> {
    let (claude, codex) = tokio::join!(cli_version("claude"), cli_version("codex"));
    let colab = colab_target(app_state).await;
    let mut out = vec![
        ProviderInfo {
            id: "claude_code".into(),
            name: "Claude Code".into(),
            kind: ProviderKind::ClaudeCode,
            available: claude.is_some(),
            detail: claude.unwrap_or_else(|| "`claude` not found on PATH".into()),
            default_model: String::new(),
            base_url: None,
            has_api_key: false,
            removable: false,
        },
        ProviderInfo {
            id: "codex".into(),
            name: "Codex".into(),
            kind: ProviderKind::Codex,
            available: codex.is_some(),
            detail: codex.unwrap_or_else(|| "`codex` not found on PATH".into()),
            default_model: String::new(),
            base_url: None,
            has_api_key: false,
            removable: false,
        },
        ProviderInfo {
            id: "colab".into(),
            name: "Colab GPU".into(),
            kind: ProviderKind::Colab,
            available: true,
            detail: "Local router → Colab workers".into(),
            default_model: colab.default_model,
            base_url: Some(colab.base_url),
            has_api_key: colab.api_key.is_some(),
            removable: false,
        },
    ];
    for p in hub.custom.lock().await.iter() {
        out.push(ProviderInfo {
            id: p.id.clone(),
            name: p.name.clone(),
            kind: ProviderKind::OpenaiCompatible,
            available: true,
            detail: p.base_url.clone(),
            default_model: p.default_model.clone(),
            base_url: Some(p.base_url.clone()),
            has_api_key: !p.api_key.is_empty(),
            removable: true,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Event plumbing
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Emit {
    app: AppHandle,
    hub: Arc<AgentHub>,
    run_id: String,
}

impl Emit {
    async fn push(&self, kind: EventKind, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let ev = {
            let mut runs = self.hub.runs.lock().await;
            let Some(run) = runs.get_mut(&self.run_id) else { return };
            let seq = run.events.last().map(|e| e.seq + 1).unwrap_or(0);
            let ev = AgentEvent {
                run_id: self.run_id.clone(),
                seq,
                at: now(),
                kind,
                text,
            };
            run.events.push(ev.clone());
            if run.events.len() > MAX_EVENTS_PER_RUN {
                let drop = run.events.len() - MAX_EVENTS_PER_RUN;
                run.events.drain(0..drop);
            }
            run.updated_at = ev.at.clone();
            ev
        };
        let _ = self.app.emit("agent-event", &ev);
    }

    async fn set_status(&self, status: RunStatus) {
        let summary = {
            let mut runs = self.hub.runs.lock().await;
            let Some(run) = runs.get_mut(&self.run_id) else { return };
            run.status = status;
            run.updated_at = now();
            summarize(run)
        };
        let _ = self.app.emit("agent-run-updated", &summary);
    }

    async fn update<F: FnOnce(&mut AgentRun)>(&self, f: F) {
        let mut runs = self.hub.runs.lock().await;
        if let Some(run) = runs.get_mut(&self.run_id) {
            f(run);
        }
    }
}

// ---------------------------------------------------------------------------
// CLI agents
// ---------------------------------------------------------------------------

fn claude_args(prompt: &str, run: &AgentRun) -> Vec<String> {
    let mut args = vec![
        "-p".to_string(),
        prompt.to_string(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
    ];
    if !run.model.is_empty() {
        args.push("--model".into());
        args.push(run.model.clone());
    }
    match run.permission_mode.as_str() {
        "acceptEdits" | "plan" | "default" => {
            args.push("--permission-mode".into());
            args.push(run.permission_mode.clone());
        }
        _ => {}
    }
    if let Some(sid) = &run.session_id {
        args.push("--resume".into());
        args.push(sid.clone());
    }
    args
}

fn codex_args(prompt: &str, run: &AgentRun) -> Vec<String> {
    let mut args = vec!["exec".to_string()];
    if let Some(tid) = &run.session_id {
        args.push("resume".into());
        args.push(tid.clone());
    }
    args.push("--json".into());
    args.push("--skip-git-repo-check".into());
    if run.session_id.is_none() {
        let sandbox = match run.permission_mode.as_str() {
            "workspace-write" => "workspace-write",
            _ => "read-only",
        };
        args.push("--sandbox".into());
        args.push(sandbox.into());
    }
    if !run.model.is_empty() {
        args.push("--model".into());
        args.push(run.model.clone());
    }
    args.push(prompt.to_string());
    args
}

/// Normalize one Claude Code `stream-json` line.
pub(crate) fn parse_claude_line(v: &Value) -> Vec<(EventKind, String)> {
    let mut out = Vec::new();
    match v.get("type").and_then(Value::as_str) {
        Some("system") => {
            if v.get("subtype").and_then(Value::as_str) == Some("init") {
                let model = v.get("model").and_then(Value::as_str).unwrap_or("");
                out.push((EventKind::Status, format!("session started {model}").trim().to_string()));
            }
        }
        Some("assistant") => {
            if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                out.push((EventKind::Text, t.to_string()));
                            }
                        }
                        Some("tool_use") => {
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let input = b.get("input").map(describe_tool_input).unwrap_or_default();
                            out.push((EventKind::Tool, format!("{name} {input}").trim().to_string()));
                        }
                        _ => {}
                    }
                }
            }
        }
        Some("user") => {
            if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let text = match b.get("content") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Array(parts)) => parts
                                .iter()
                                .filter_map(|p| p.get("text").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join("\n"),
                            _ => String::new(),
                        };
                        out.push((EventKind::ToolResult, truncate(&text, 1200)));
                    }
                }
            }
        }
        Some("result") => {
            if v.get("is_error").and_then(Value::as_bool) == Some(true) {
                let msg = v
                    .get("result")
                    .and_then(Value::as_str)
                    .unwrap_or("Claude Code reported an error");
                out.push((EventKind::Error, msg.to_string()));
            }
        }
        _ => {}
    }
    out
}

/// Normalize one Codex `exec --json` line.
pub(crate) fn parse_codex_line(v: &Value) -> Vec<(EventKind, String)> {
    let mut out = Vec::new();
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "thread.started" => out.push((EventKind::Status, "thread started".into())),
        "turn.failed" | "error" => {
            let msg = v
                .pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Codex error");
            out.push((EventKind::Error, msg.to_string()));
        }
        "item.started" | "item.completed" => {
            let Some(item) = v.get("item") else { return out };
            let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
            let done = ty == "item.completed";
            match itype {
                "agent_message" if done => {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        out.push((EventKind::Text, t.to_string()));
                    }
                }
                "reasoning" if done => {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        out.push((EventKind::Status, truncate(t, 400)));
                    }
                }
                "command_execution" => {
                    let cmd = item.get("command").and_then(Value::as_str).unwrap_or("");
                    if done {
                        let output = item
                            .get("aggregated_output")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        out.push((EventKind::ToolResult, truncate(output, 1200)));
                    } else {
                        out.push((EventKind::Tool, format!("shell {cmd}")));
                    }
                }
                "file_change" if done => {
                    let files = item
                        .get("changes")
                        .and_then(Value::as_array)
                        .map(|c| {
                            c.iter()
                                .filter_map(|x| x.get("path").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    out.push((EventKind::Tool, format!("edit {files}")));
                }
                "mcp_tool_call" if !done => {
                    let tool = item.get("tool").and_then(Value::as_str).unwrap_or("mcp");
                    out.push((EventKind::Tool, tool.to_string()));
                }
                "error" => {
                    if let Some(t) = item.get("message").and_then(Value::as_str) {
                        out.push((EventKind::Error, t.to_string()));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    out
}

fn describe_tool_input(input: &Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "url", "description"] {
        if let Some(s) = input.get(key).and_then(Value::as_str) {
            return truncate(s, 200);
        }
    }
    truncate(&input.to_string(), 200)
}

async fn run_cli(emit: Emit, bin: &str, args: Vec<String>, cwd: Option<String>, mut stop: oneshot::Receiver<()>) -> RunStatus {
    let kind = { emit.hub.runs.lock().await.get(&emit.run_id).map(|r| r.kind.clone()) };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = &cwd {
        cmd.current_dir(dir);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            emit.push(EventKind::Error, format!("failed to start `{bin}`: {e}")).await;
            return RunStatus::Error;
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let stderr_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut tail: Vec<String> = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            tail.push(line);
            if tail.len() > 20 {
                tail.remove(0);
            }
        }
        tail.join("\n")
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut saw_error = false;
    loop {
        tokio::select! {
            _ = &mut stop => {
                let _ = child.kill().await;
                emit.push(EventKind::Status, "stopped").await;
                return RunStatus::Stopped;
            }
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    emit.push(EventKind::Status, truncate(&line, 400)).await;
                    continue;
                };
                // Capture session ids and cost before normalizing.
                match kind {
                    Some(ProviderKind::ClaudeCode) => {
                        if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
                            let sid = sid.to_string();
                            emit.update(|r| r.session_id = Some(sid)).await;
                        }
                        if let Some(cost) = v.get("total_cost_usd").and_then(Value::as_f64) {
                            emit.update(|r| r.cost_usd = Some(r.cost_usd.unwrap_or(0.0) + cost)).await;
                        }
                    }
                    Some(ProviderKind::Codex) => {
                        if let Some(tid) = v.get("thread_id").and_then(Value::as_str) {
                            let tid = tid.to_string();
                            emit.update(|r| r.session_id = Some(tid)).await;
                        }
                    }
                    _ => {}
                }
                let events = match kind {
                    Some(ProviderKind::Codex) => parse_codex_line(&v),
                    _ => parse_claude_line(&v),
                };
                for (k, t) in events {
                    if matches!(k, EventKind::Error) {
                        saw_error = true;
                    }
                    emit.push(k, t).await;
                }
            }
        }
    }
    let status = child.wait().await;
    let tail = stderr_task.await.unwrap_or_default();
    match status {
        Ok(s) if s.success() && !saw_error => RunStatus::Idle,
        Ok(s) => {
            if !tail.trim().is_empty() {
                emit.push(EventKind::Error, truncate(&tail, 2000)).await;
            } else if !saw_error {
                emit.push(EventKind::Error, format!("`{bin}` exited with {s}")).await;
            }
            RunStatus::Error
        }
        Err(e) => {
            emit.push(EventKind::Error, e.to_string()).await;
            RunStatus::Error
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP (OpenAI-compatible) agents
// ---------------------------------------------------------------------------

async fn run_http(
    emit: Emit,
    base_url: String,
    api_key: Option<String>,
    model: String,
    mut stop: oneshot::Receiver<()>,
) -> RunStatus {
    let history = {
        emit.hub
            .runs
            .lock()
            .await
            .get(&emit.run_id)
            .map(|r| r.history.clone())
            .unwrap_or_default()
    };
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            emit.push(EventKind::Error, e.to_string()).await;
            return RunStatus::Error;
        }
    };
    let mut req = client.post(&url).json(&json!({
        "model": model,
        "messages": history,
        "stream": true,
    }));
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }
    emit.push(EventKind::Status, format!("POST {url}")).await;

    let resp = tokio::select! {
        _ = &mut stop => return RunStatus::Stopped,
        r = req.send() => r,
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            emit.push(EventKind::Error, format!("request failed: {e}")).await;
            return RunStatus::Error;
        }
    };
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        emit.push(EventKind::Error, format!("HTTP {code}: {}", truncate(&body, 800))).await;
        return RunStatus::Error;
    }

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut answer = String::new();
    // Push partial text in chunks so the UI streams without one event per token.
    let mut pending = String::new();
    loop {
        let chunk = tokio::select! {
            _ = &mut stop => {
                if !pending.is_empty() { emit.push(EventKind::Text, std::mem::take(&mut pending)).await; }
                emit.push(EventKind::Status, "stopped").await;
                return RunStatus::Stopped;
            }
            c = stream.next() => c,
        };
        let Some(chunk) = chunk else { break };
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                emit.push(EventKind::Error, e.to_string()).await;
                return RunStatus::Error;
            }
        };
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find('\n') {
            let line: String = buf.drain(..=pos).collect();
            let line = line.trim();
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(data) {
                if let Some(delta) = v.pointer("/choices/0/delta/content").and_then(Value::as_str) {
                    answer.push_str(delta);
                    pending.push_str(delta);
                    if pending.len() > 240 || pending.contains("\n\n") {
                        emit.push(EventKind::Text, std::mem::take(&mut pending)).await;
                    }
                }
            }
        }
    }
    if !pending.is_empty() {
        emit.push(EventKind::Text, pending).await;
    }
    emit.update(|r| r.history.push(json!({"role": "assistant", "content": answer})))
        .await;
    RunStatus::Idle
}

// ---------------------------------------------------------------------------
// Turn driver
// ---------------------------------------------------------------------------

async fn launch_turn(
    app: AppHandle,
    hub: Arc<AgentHub>,
    app_state: Arc<AppState>,
    run_id: String,
    prompt: String,
) -> Result<(), String> {
    let (run, custom) = {
        let mut runs = hub.runs.lock().await;
        let run = runs.get_mut(&run_id).ok_or("run not found")?;
        if run.status == RunStatus::Running {
            return Err("run is still working".into());
        }
        run.status = RunStatus::Running;
        if matches!(run.kind, ProviderKind::Colab | ProviderKind::OpenaiCompatible) {
            run.history.push(json!({"role": "user", "content": prompt}));
        }
        let custom = hub
            .custom
            .lock()
            .await
            .iter()
            .find(|p| p.id == run.provider_id)
            .cloned();
        (run.clone(), custom)
    };
    let emit = Emit { app: app.clone(), hub: Arc::clone(&hub), run_id: run_id.clone() };
    emit.push(EventKind::User, prompt.clone()).await;
    emit.set_status(RunStatus::Running).await;

    let (tx, rx) = oneshot::channel();
    hub.stops.lock().await.insert(run_id.clone(), tx);

    tokio::spawn(async move {
        let status = match run.kind {
            ProviderKind::ClaudeCode => {
                run_cli(emit.clone(), "claude", claude_args(&prompt, &run), run.cwd.clone(), rx).await
            }
            ProviderKind::Codex => {
                run_cli(emit.clone(), "codex", codex_args(&prompt, &run), run.cwd.clone(), rx).await
            }
            ProviderKind::Colab => {
                let t = colab_target(&app_state).await;
                run_http(emit.clone(), t.base_url, t.api_key, run.model.clone(), rx).await
            }
            ProviderKind::OpenaiCompatible => match custom {
                Some(p) => run_http(emit.clone(), p.base_url, Some(p.api_key), run.model.clone(), rx).await,
                None => {
                    emit.push(EventKind::Error, "provider was removed").await;
                    RunStatus::Error
                }
            },
        };
        emit.hub.stops.lock().await.remove(&emit.run_id);
        emit.set_status(status).await;
        emit.hub.persist_runs().await;
    });
    Ok(())
}

fn validate_cwd(cwd: &Option<String>) -> Result<Option<String>, String> {
    match cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => {
            let expanded = if let Some(rest) = raw.strip_prefix("~/") {
                dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(raw))
            } else {
                PathBuf::from(raw)
            };
            if expanded.is_dir() {
                Ok(Some(expanded.to_string_lossy().into_owned()))
            } else {
                Err(format!("folder does not exist: {raw}"))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn agent_list_providers(
    hub: State<'_, Arc<AgentHub>>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ProviderInfo>, String> {
    Ok(list_providers_inner(&hub, &state).await)
}

#[tauri::command]
pub async fn agent_save_provider(
    hub: State<'_, Arc<AgentHub>>,
    provider: CustomProvider,
) -> Result<CustomProvider, String> {
    let name = provider.name.trim().to_string();
    let base_url = provider.base_url.trim().trim_end_matches('/').to_string();
    if name.is_empty() {
        return Err("name is required".into());
    }
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err("base URL must start with http:// or https://".into());
    }
    let mut list = hub.custom.lock().await;
    let id = if provider.id.trim().is_empty() {
        format!("custom-{}", uuid::Uuid::new_v4().simple())
    } else {
        provider.id.trim().to_string()
    };
    let existing_key = list.iter().find(|p| p.id == id).map(|p| p.api_key.clone());
    let saved = CustomProvider {
        id: id.clone(),
        name,
        base_url,
        // An empty key on edit keeps the stored one, so the UI never needs to read it back.
        api_key: if provider.api_key.trim().is_empty() {
            existing_key.unwrap_or_default()
        } else {
            provider.api_key.trim().to_string()
        },
        default_model: provider.default_model.trim().to_string(),
    };
    list.retain(|p| p.id != id);
    list.push(saved.clone());
    drop(list);
    hub.persist_custom().await?;
    Ok(CustomProvider { api_key: String::new(), ..saved })
}

#[tauri::command]
pub async fn agent_remove_provider(hub: State<'_, Arc<AgentHub>>, provider_id: String) -> Result<(), String> {
    hub.custom.lock().await.retain(|p| p.id != provider_id);
    hub.persist_custom().await
}

#[tauri::command]
pub async fn agent_list_runs(hub: State<'_, Arc<AgentHub>>) -> Result<Vec<AgentRunSummary>, String> {
    let runs = hub.runs.lock().await;
    let mut list: Vec<AgentRunSummary> = runs.values().map(summarize).collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(list)
}

#[tauri::command]
pub async fn agent_get_run(hub: State<'_, Arc<AgentHub>>, run_id: String) -> Result<AgentRun, String> {
    let runs = hub.runs.lock().await;
    let mut run = runs.get(&run_id).cloned().ok_or("run not found")?;
    run.history.clear();
    Ok(run)
}

#[tauri::command]
pub async fn agent_start_run(
    app: AppHandle,
    hub: State<'_, Arc<AgentHub>>,
    state: State<'_, Arc<AppState>>,
    request: StartRunRequest,
) -> Result<AgentRunSummary, String> {
    let prompt = request.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("prompt is empty".into());
    }
    let providers = list_providers_inner(&hub, &state).await;
    let provider = providers
        .into_iter()
        .find(|p| p.id == request.provider_id)
        .ok_or("unknown provider")?;
    if !provider.available {
        return Err(format!("{} is not available: {}", provider.name, provider.detail));
    }
    let cwd = validate_cwd(&request.cwd)?;
    if matches!(provider.kind, ProviderKind::ClaudeCode | ProviderKind::Codex) && cwd.is_none() {
        return Err("choose a project folder for this agent".into());
    }
    let model = request
        .model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or(provider.default_model.clone());
    if matches!(provider.kind, ProviderKind::Colab | ProviderKind::OpenaiCompatible) && model.is_empty() {
        return Err("model is required for this provider".into());
    }
    let default_perm = match provider.kind {
        ProviderKind::Codex => "read-only",
        _ => "default",
    };
    let ts = now();
    let run = AgentRun {
        id: uuid::Uuid::new_v4().to_string(),
        provider_id: provider.id.clone(),
        provider_name: provider.name.clone(),
        kind: provider.kind.clone(),
        title: truncate(&prompt, 60),
        model,
        cwd,
        permission_mode: request.permission_mode.unwrap_or_else(|| default_perm.into()),
        status: RunStatus::Idle,
        created_at: ts.clone(),
        updated_at: ts,
        session_id: None,
        cost_usd: None,
        events: Vec::new(),
        history: Vec::new(),
    };
    let id = run.id.clone();
    let summary = summarize(&run);
    hub.runs.lock().await.insert(id.clone(), run);
    launch_turn(app, Arc::clone(&hub), Arc::clone(&state), id, prompt).await?;
    Ok(summary)
}

#[tauri::command]
pub async fn agent_send(
    app: AppHandle,
    hub: State<'_, Arc<AgentHub>>,
    state: State<'_, Arc<AppState>>,
    run_id: String,
    prompt: String,
) -> Result<(), String> {
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("prompt is empty".into());
    }
    launch_turn(app, Arc::clone(&hub), Arc::clone(&state), run_id, prompt).await
}

#[tauri::command]
pub async fn agent_stop_run(hub: State<'_, Arc<AgentHub>>, run_id: String) -> Result<(), String> {
    if let Some(tx) = hub.stops.lock().await.remove(&run_id) {
        let _ = tx.send(());
    }
    Ok(())
}

#[tauri::command]
pub async fn agent_delete_run(hub: State<'_, Arc<AgentHub>>, run_id: String) -> Result<(), String> {
    if let Some(tx) = hub.stops.lock().await.remove(&run_id) {
        let _ = tx.send(());
    }
    hub.runs.lock().await.remove(&run_id);
    hub.persist_runs().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with(kind: ProviderKind, perm: &str, session: Option<&str>) -> AgentRun {
        AgentRun {
            id: "r".into(),
            provider_id: "p".into(),
            provider_name: "P".into(),
            kind,
            title: String::new(),
            model: String::new(),
            cwd: None,
            permission_mode: perm.into(),
            status: RunStatus::Idle,
            created_at: String::new(),
            updated_at: String::new(),
            session_id: session.map(String::from),
            cost_usd: None,
            events: vec![],
            history: vec![],
        }
    }

    #[test]
    fn claude_args_resume_and_permission() {
        let args = claude_args("hi", &run_with(ProviderKind::ClaudeCode, "acceptEdits", Some("abc")));
        assert_eq!(&args[..2], &["-p", "hi"]);
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "acceptEdits"]));
        assert!(args.windows(2).any(|w| w == ["--resume", "abc"]));
    }

    #[test]
    fn claude_args_ignore_unknown_permission_mode() {
        let args = claude_args("hi", &run_with(ProviderKind::ClaudeCode, "bypassPermissions", None));
        assert!(!args.iter().any(|a| a == "bypassPermissions"));
    }

    #[test]
    fn codex_args_default_read_only_and_resume() {
        let args = codex_args("fix", &run_with(ProviderKind::Codex, "", None));
        assert!(args.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert_eq!(args.last().unwrap(), "fix");
        let args = codex_args("more", &run_with(ProviderKind::Codex, "", Some("t1")));
        assert_eq!(&args[..3], &["exec", "resume", "t1"]);
    }

    #[test]
    fn parses_claude_stream() {
        let v: Value = serde_json::from_str(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#,
        )
        .unwrap();
        let ev = parse_claude_line(&v);
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0].1, "Hello");
        assert_eq!(ev[1].1, "Bash ls");
        let err: Value = serde_json::from_str(r#"{"type":"result","is_error":true,"result":"boom"}"#).unwrap();
        assert!(matches!(parse_claude_line(&err)[0].0, EventKind::Error));
    }

    #[test]
    fn parses_codex_stream() {
        let msg: Value = serde_json::from_str(
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Done"}}"#,
        )
        .unwrap();
        assert_eq!(parse_codex_line(&msg)[0].1, "Done");
        let cmd: Value = serde_json::from_str(
            r#"{"type":"item.started","item":{"type":"command_execution","command":"ls -la"}}"#,
        )
        .unwrap();
        assert_eq!(parse_codex_line(&cmd)[0].1, "shell ls -la");
    }

    #[test]
    fn validate_cwd_rejects_missing_folder() {
        assert!(validate_cwd(&Some("/definitely/not/here".into())).is_err());
        assert_eq!(validate_cwd(&Some("  ".into())).unwrap(), None);
        assert!(validate_cwd(&Some("/tmp".into())).unwrap().is_some());
    }

    #[test]
    fn hub_marks_running_runs_stopped_on_load() {
        let dir = std::env::temp_dir().join(format!("agent-hub-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut run = run_with(ProviderKind::ClaudeCode, "default", None);
        run.status = RunStatus::Running;
        std::fs::write(dir.join("agent_runs.json"), serde_json::to_string(&vec![run]).unwrap()).unwrap();
        let hub = AgentHub::load_from_dir(dir.clone());
        let runs = hub.runs.try_lock().unwrap();
        assert_eq!(runs.get("r").unwrap().status, RunStatus::Stopped);
        let _ = std::fs::remove_dir_all(dir);
    }
}
