//! "Machines" page backend: every Colab runtime assigned to the active account, including the
//! ones opened outside this app (browser notebooks, plain `colab new`, other tools).
//!
//! Listing comes from `colab sessions`, which prints one line per server-side assignment. Lines
//! whose local name is `?` have no `colab` CLI state on this machine (typically a notebook opened
//! in the browser). Those cannot be stopped with `colab stop`, so we unassign them by endpoint
//! through the CLI's own Python environment (see [`HELPER_PY`]).

use crate::accounts::ColabAccountContext;
use crate::colab::{self, ColabInvoker, LiveSessionInfo};
use crate::config::ServiceId;
use crate::state::{configure_detached_session, AppState, LogLevel, UsageSnapshot};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const UNASSIGN_TIMEOUT_SECS: u64 = 45;
const PROBE_TIMEOUT_SECS: u64 = 75;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineOrigin {
    /// Started by this app (`colabdash-<service>`).
    Dashboard,
    /// Started with the `colab` CLI on this computer under another name.
    Cli,
    /// No local CLI state: browser notebook, another computer, another tool.
    External,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineInfo {
    /// Stable id for the UI: the endpoint when known, otherwise the session name.
    pub id: String,
    pub name: Option<String>,
    pub endpoint: Option<String>,
    pub hardware: Option<String>,
    pub shape: Option<String>,
    pub variant: Option<String>,
    pub origin: MachineOrigin,
    pub service: Option<ServiceId>,
    /// When this app first saw the assignment (lower bound of its uptime).
    pub first_seen_at: DateTime<Utc>,
    pub can_stop: bool,
    /// Latest live load sample (from `probe_machine_load`), if any.
    pub load: Option<MachineLoad>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachinesSnapshot {
    pub machines: Vec<MachineInfo>,
    pub fetched_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub usage: UsageSnapshot,
    pub account_id: Option<String>,
}

#[derive(Default)]
pub struct MachinesCache {
    pub last: Vec<MachineInfo>,
    pub fetched_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    /// First-seen timestamps keyed by machine id; survives across refreshes.
    first_seen: HashMap<String, DateTime<Utc>>,
    /// Latest load per machine id.
    loads: HashMap<String, MachineLoad>,
    account_id: Option<String>,
}

fn service_for_session_name(name: &str) -> Option<ServiceId> {
    ServiceId::all()
        .into_iter()
        .find(|svc| svc.session_name() == name)
}

pub(crate) fn classify(session: &LiveSessionInfo) -> (Option<String>, MachineOrigin, Option<ServiceId>) {
    let name = session.name.trim();
    if name.is_empty() || name == "?" {
        return (None, MachineOrigin::External, None);
    }
    if let Some(svc) = service_for_session_name(name) {
        return (Some(name.to_string()), MachineOrigin::Dashboard, Some(svc));
    }
    (Some(name.to_string()), MachineOrigin::Cli, None)
}

pub(crate) fn machine_id(session: &LiveSessionInfo) -> String {
    session
        .endpoint
        .clone()
        .filter(|e| !e.trim().is_empty())
        .unwrap_or_else(|| session.name.clone())
}

pub(crate) fn is_valid_endpoint(endpoint: &str) -> bool {
    !endpoint.is_empty()
        && endpoint.len() <= 128
        && endpoint
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Turns raw `colab sessions` rows into machines, carrying first-seen times forward.
pub(crate) fn build_machines(
    sessions: &[LiveSessionInfo],
    first_seen: &mut HashMap<String, DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Vec<MachineInfo> {
    let mut machines: Vec<MachineInfo> = sessions
        .iter()
        .map(|s| {
            let id = machine_id(s);
            let (name, origin, service) = classify(s);
            let first = *first_seen.entry(id.clone()).or_insert(now);
            let can_stop = match origin {
                MachineOrigin::Dashboard | MachineOrigin::Cli => true,
                MachineOrigin::External => s
                    .endpoint
                    .as_deref()
                    .map(is_valid_endpoint)
                    .unwrap_or(false),
            };
            MachineInfo {
                id,
                name,
                endpoint: s.endpoint.clone(),
                hardware: s.hardware.clone(),
                shape: s.shape.clone(),
                variant: s.variant.clone(),
                origin,
                service,
                first_seen_at: first,
                can_stop,
                load: None,
            }
        })
        .collect();
    let live_ids: Vec<String> = machines.iter().map(|m| m.id.clone()).collect();
    first_seen.retain(|k, _| live_ids.contains(k));
    machines.sort_by(|a, b| {
        let rank = |o: MachineOrigin| match o {
            MachineOrigin::Dashboard => 0,
            MachineOrigin::Cli => 1,
            MachineOrigin::External => 2,
        };
        rank(a.origin)
            .cmp(&rank(b.origin))
            .then_with(|| a.first_seen_at.cmp(&b.first_seen_at))
    });
    machines
}

/// Called by the watchdog whenever it already fetched `colab sessions`, so the page stays fresh
/// without extra CLI calls.
pub async fn ingest_sessions(state: &Arc<AppState>, sessions: &[LiveSessionInfo]) {
    let account_id = state.active_account_id().await;
    let snapshot = {
        let mut cache = state.machines.lock().await;
        if cache.account_id != account_id {
            *cache = MachinesCache {
                account_id: account_id.clone(),
                ..Default::default()
            };
        }
        let now = Utc::now();
        let mut machines = build_machines(sessions, &mut cache.first_seen, now);
        let live: Vec<String> = machines.iter().map(|m| m.id.clone()).collect();
        cache.loads.retain(|k, _| live.contains(k));
        for m in machines.iter_mut() {
            m.load = cache.loads.get(&m.id).cloned();
        }
        cache.last = machines;
        cache.fetched_at = Some(now);
        cache.error = None;
        cache.last.clone()
    };
    state.emit_machines(&snapshot).await;
}

async fn record_list_error(state: &Arc<AppState>, err: &str) {
    let mut cache = state.machines.lock().await;
    cache.error = Some(err.to_string());
}

pub async fn snapshot(state: &Arc<AppState>) -> MachinesSnapshot {
    let account_id = state.active_account_id().await;
    let usage = state.usage.read().await.clone();
    let cache = state.machines.lock().await;
    let same_account = cache.account_id == account_id;
    MachinesSnapshot {
        machines: if same_account { cache.last.clone() } else { Vec::new() },
        fetched_at: if same_account { cache.fetched_at } else { None },
        error: if same_account { cache.error.clone() } else { None },
        usage,
        account_id,
    }
}

/// Fetches the live list (and, best-effort, a fresh CU reading) and returns the snapshot.
pub async fn list_machines(state: &Arc<AppState>, refresh: bool) -> MachinesSnapshot {
    if refresh {
        match colab::list_sessions_for_state(state).await {
            Ok(sessions) => ingest_sessions(state, &sessions).await,
            Err(e) => record_list_error(state, &e).await,
        }
        colab::refresh_usage_best_effort(state, "list_machines").await;
    }
    snapshot(state).await
}

/// Stops one machine by id. Dashboard machines go through the normal service stop path so tunnels
/// and runtime state are cleaned up; other named CLI sessions use `colab stop`; nameless external
/// assignments are unassigned by endpoint.
pub async fn stop_machine(state: &Arc<AppState>, machine_id: &str) -> Result<MachinesSnapshot, String> {
    let sessions = colab::list_sessions_for_state(state).await?;
    ingest_sessions(state, &sessions).await;

    let target = sessions
        .iter()
        .find(|s| self::machine_id(s) == machine_id)
        .cloned()
        .ok_or_else(|| {
            format!("Machine `{machine_id}` is no longer active (it may have already stopped).")
        })?;
    let (name, origin, service) = classify(&target);
    let label = name.clone().unwrap_or_else(|| machine_id.to_string());
    let hw = target.hardware.clone().unwrap_or_else(|| "?".to_string());

    state
        .push_log(
            service,
            LogLevel::Warn,
            format!("Stopping {origin:?} machine `{label}` ({hw}) from the Machines page..."),
        )
        .await;

    let result = match (origin, service) {
        (MachineOrigin::Dashboard, Some(svc)) => colab::stop_service(state, svc).await,
        (MachineOrigin::Cli, _) | (MachineOrigin::Dashboard, None) => {
            let session_name = name.ok_or("Missing session name")?;
            colab::stop_named_session(state, &session_name).await
        }
        (MachineOrigin::External, _) => {
            let endpoint = target
                .endpoint
                .clone()
                .filter(|e| is_valid_endpoint(e))
                .ok_or("This machine has no usable endpoint to stop.")?;
            unassign_endpoint(state, &endpoint).await
        }
    };

    match &result {
        Ok(()) => {
            state
                .push_log(service, LogLevel::Info, format!("Machine `{label}` stopped."))
                .await
        }
        Err(e) => {
            state
                .push_log(
                    service,
                    LogLevel::Error,
                    format!("Failed to stop machine `{label}`: {e}"),
                )
                .await
        }
    }
    result?;

    Ok(list_machines(state, true).await)
}

/// Python run inside the `colab` CLI's own interpreter. It registers hidden subcommands on the
/// CLI's Typer app so global flags (`--auth`, `--config`) are parsed exactly like `colab` does.
///
/// * `dash-unassign ENDPOINT`: re-checks the endpoint is still assigned, then unassigns it.
/// * `dash-probe [ENDPOINT...]`: for each assignment, queries the runtime proxy's HTTP endpoints
///   (`/api/colab/resources` and `/api/status`) directly without opening any Jupyter kernel or
///   WebSocket, sampling GPU/VRAM/RAM/disk/uptime in parallel; emits one
///   `DASH_PROBE`/`DASH_PROBE_ERR` line per endpoint.
pub(crate) const HELPER_PY: &str = r#"import json
import sys
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from typing import List, Optional

import requests
import typer
from colab_cli.cli import app
from colab_cli.common import state

_XSSI_PREFIX = ")]}'\n"


def _strip_xssi(text: str) -> str:
    if text.startswith(_XSSI_PREFIX):
        return text[len(_XSSI_PREFIX):]
    if text.startswith(")]}'"):
        return text[4:].lstrip()
    return text


def _bytes_to_mb(val) -> Optional[float]:
    if isinstance(val, (int, float)):
        return round(float(val) / 1048576.0, 1)
    return None


@app.command(name="dash-unassign", hidden=True)
def _dash_unassign(endpoint: str):
    live = {a.endpoint for a in state.client.list_assignments()}
    if endpoint not in live:
        typer.echo("DASH_RESULT not_found")
        raise typer.Exit(3)
    state.client.unassign(endpoint)
    try:
        for name, sess in list(state.store.list().items()):
            if getattr(sess, "endpoint", None) == endpoint:
                state.store.remove(name)
    except Exception:
        pass
    typer.echo("DASH_RESULT unassigned")


def _probe_one(a):
    url = a.runtime_proxy_info.url.rstrip("/")
    headers = {
        "X-Colab-Runtime-Proxy-Token": a.runtime_proxy_info.token,
        "X-Colab-Client-Agent": "colab-cli",
        "Accept": "application/json",
    }
    try:
        resp = requests.get(f"{url}/api/colab/resources", headers=headers, timeout=15)
        resp.raise_for_status()
        data = json.loads(_strip_xssi(resp.text))
        r = {}

        gpus = []
        for g in data.get("gpus") or []:
            name = g.get("name") or ""
            util_raw = g.get("gpuUtilization")
            if isinstance(util_raw, (int, float)):
                u = float(util_raw)
                util_pct = round(min(100.0, max(0.0, u * 100.0 if u <= 1.0 else u)), 1)
            else:
                util_pct = None
            gpus.append([
                name,
                util_pct,
                _bytes_to_mb(g.get("memoryUsedBytes")),
                _bytes_to_mb(g.get("memoryTotalBytes")),
                None,
                None,
            ])
        r["gpus"] = gpus

        mem = data.get("memory") or {}
        mem_total = mem.get("totalBytes")
        mem_free = mem.get("freeBytes")
        if isinstance(mem_total, (int, float)) and isinstance(mem_free, (int, float)):
            r["mem_kb"] = [int(mem_total) // 1024, int(mem_free) // 1024]

        disks = data.get("disks") or []
        chosen_fs = None
        for d in disks:
            fs = (d or {}).get("filesystem") or {}
            if fs.get("label") == "kernel":
                chosen_fs = fs
                break
            if chosen_fs is None and isinstance(fs.get("totalBytes"), (int, float)) and fs["totalBytes"] > 0:
                chosen_fs = fs
        if chosen_fs is not None:
            r["disk"] = [chosen_fs.get("usedBytes"), chosen_fs.get("totalBytes")]

        try:
            st_resp = requests.get(f"{url}/api/status", headers=headers, timeout=10)
            if st_resp.ok:
                st = json.loads(_strip_xssi(st_resp.text))
                started = st.get("started")
                if isinstance(started, str) and started:
                    dt = datetime.fromisoformat(started.replace("Z", "+00:00"))
                    r["uptime"] = round(max(0.0, (datetime.now(timezone.utc) - dt).total_seconds()), 1)
        except Exception:
            pass

        return a.endpoint, json.dumps(r), None
    except Exception as e:
        return a.endpoint, None, (type(e).__name__ + ": " + str(e)).replace("\n", " ")[:300]


@app.command(name="dash-probe", hidden=True)
def _dash_probe(endpoints: Optional[List[str]] = typer.Argument(None)):
    wanted = set(endpoints or [])
    targets = [a for a in state.client.list_assignments() if not wanted or a.endpoint in wanted]
    if not targets:
        return
    with ThreadPoolExecutor(max_workers=min(6, len(targets))) as pool:
        for endpoint, payload, err in pool.map(_probe_one, targets):
            if payload is not None:
                typer.echo("DASH_PROBE " + endpoint + " " + payload)
            else:
                typer.echo("DASH_PROBE_ERR " + endpoint + " " + (err or "unknown error"))


sys.argv = ["colab"] + sys.argv[1:]
app()
"#;

/// Finds the Python interpreter of the `colab` CLI install.
fn resolve_native_colab_python(bin: &std::path::Path) -> Option<(String, Vec<String>)> {
    let real = std::fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
    for candidate in [real.as_path(), bin] {
        if let Ok(bytes) = std::fs::read(candidate) {
            let head = &bytes[..bytes.len().min(512)];
            if let Ok(text) = std::str::from_utf8(head) {
                if let Some(shebang) = text.lines().next().and_then(|l| l.strip_prefix("#!")) {
                    if let Some(cmd) = crate::accounts::python_command_from_shebang(shebang) {
                        return Some(cmd);
                    }
                }
            }
        }
    }

    // Windows trampolines (`colab.exe`) have no shebang: look for the tool's venv interpreter.
    let mut candidates = Vec::new();
    if let Some(dir) = real.parent() {
        candidates.push(dir.join("python.exe"));
        candidates.push(dir.join("python"));
    }
    for base in [dirs::data_dir(), dirs::data_local_dir()].into_iter().flatten() {
        for tools in [base.join("uv").join("tools"), base.join("uv").join("data").join("tools")] {
            let venv = tools.join("google-colab-cli");
            candidates.push(venv.join("Scripts").join("python.exe"));
            candidates.push(venv.join("bin").join("python"));
        }
    }
    if let Some(home) = dirs::home_dir() {
        let pipx = home.join(".local").join("pipx").join("venvs").join("google-colab-cli");
        candidates.push(pipx.join("Scripts").join("python.exe"));
        candidates.push(pipx.join("bin").join("python"));
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| (p.display().to_string(), Vec::new()))
}

fn build_helper_command(
    invoker: &ColabInvoker,
    auth: Option<&ColabAccountContext>,
    subcommand_args: &[&str],
) -> Result<Command, String> {
    let mut tail: Vec<String> = Vec::new();
    if let Some(ctx) = auth {
        tail.push("--auth".into());
        tail.push("adc".into());
        tail.push("--config".into());
        tail.push(invoker.format_local_path(&ctx.sessions_path));
    }
    tail.extend(subcommand_args.iter().map(|a| a.to_string()));

    let mut cmd = match invoker {
        ColabInvoker::Native(bin) => {
            let (exe, extra) = resolve_native_colab_python(bin).ok_or_else(|| {
                format!(
                    "Could not locate the Python interpreter of `{}` to manage machines outside this app.",
                    bin.display()
                )
            })?;
            let mut c = Command::new(exe);
            c.args(extra).arg("-");
            c
        }
        #[cfg(target_os = "windows")]
        ColabInvoker::Wsl => {
            let mut c = Command::new("wsl");
            c.args([
                "-e",
                "sh",
                "-c",
                r#"bin="$(command -v colab)" || exit 127; py="$(head -n1 "$(readlink -f "$bin")" | sed 's/^#!//')"; exec $py - "$@""#,
                "sh",
            ]);
            c
        }
    };
    cmd.args(&tail);
    invoker.apply_auth_to_ssh_command(&mut cmd, auth);
    Ok(cmd)
}

pub(crate) fn interpret_unassign_output(ok: bool, stdout: &str, stderr: &str) -> Result<(), String> {
    if stdout.contains("DASH_RESULT unassigned") {
        return Ok(());
    }
    if stdout.contains("DASH_RESULT not_found") {
        return Err("The machine is no longer assigned (already stopped).".to_string());
    }
    let detail = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
    let tail: String = detail.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
    if ok {
        Err(format!("Unexpected unassign output: {tail}"))
    } else {
        Err(format!("Unassign failed: {tail}"))
    }
}

/// Runs [`HELPER_PY`] with the given subcommand; returns (success, stdout, stderr).
async fn run_helper(
    state: &Arc<AppState>,
    subcommand_args: &[&str],
    timeout_secs: u64,
) -> Result<(bool, String, String), String> {
    let invoker = colab::resolve_colab_invoker()
        .ok_or("google-colab-cli (`colab`) not found in PATH (or WSL2 on Windows)")?;
    let auth = state.active_account_context().await;
    let mut cmd = build_helper_command(&invoker, auth.as_ref(), subcommand_args)?;
    configure_detached_session(&mut cmd);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start colab helper: {e}"))?;
    let pid = child.id();
    state.register_child_pgid(pid);
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(HELPER_PY.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output()).await;
    state.unregister_child_pgid(pid);
    match out {
        Ok(Ok(o)) => Ok((
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).to_string(),
            String::from_utf8_lossy(&o.stderr).to_string(),
        )),
        Ok(Err(e)) => Err(format!("colab helper failed: {e}")),
        Err(_) => Err(format!("colab helper timed out after {timeout_secs}s")),
    }
}

async fn unassign_endpoint(state: &Arc<AppState>, endpoint: &str) -> Result<(), String> {
    if !is_valid_endpoint(endpoint) {
        return Err(format!("Refusing to unassign invalid endpoint `{endpoint}`"));
    }
    let (ok, stdout, stderr) =
        run_helper(state, &["dash-unassign", endpoint], UNASSIGN_TIMEOUT_SECS).await?;
    interpret_unassign_output(ok, &stdout, &stderr)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuLoad {
    pub name: Option<String>,
    pub util_pct: Option<f64>,
    pub mem_used_mb: Option<f64>,
    pub mem_total_mb: Option<f64>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineLoad {
    pub gpus: Vec<GpuLoad>,
    pub cpu_pct: Option<f64>,
    pub cpu_cores: Option<u32>,
    pub load_avg_1m: Option<f64>,
    pub ram_used_gb: Option<f64>,
    pub ram_total_gb: Option<f64>,
    pub disk_used_gb: Option<f64>,
    pub disk_total_gb: Option<f64>,
    /// VM uptime reported by the runtime (`/proc/uptime`).
    pub uptime_secs: Option<f64>,
    pub sampled_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

fn num(v: Option<&serde_json::Value>) -> Option<f64> {
    match v? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite())
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub(crate) fn parse_probe_payload(raw: &str, now: DateTime<Utc>) -> Result<MachineLoad, String> {
    let v: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("bad probe JSON: {e}"))?;
    let gpus = v
        .get("gpus")
        .and_then(|g| g.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_array())
                .map(|cols| GpuLoad {
                    name: cols.first().and_then(|c| c.as_str()).map(|s| s.trim().to_string()),
                    util_pct: num(cols.get(1)),
                    mem_used_mb: num(cols.get(2)),
                    mem_total_mb: num(cols.get(3)),
                    temp_c: num(cols.get(4)),
                    power_w: num(cols.get(5)),
                })
                .collect()
        })
        .unwrap_or_default();
    let mem = v.get("mem_kb").and_then(|m| m.as_array());
    let mem_total_kb = mem.and_then(|m| num(m.first()));
    let mem_avail_kb = mem.and_then(|m| num(m.get(1)));
    let kb_to_gb = |kb: f64| round1(kb / 1024.0 / 1024.0);
    let disk = v.get("disk").and_then(|d| d.as_array());
    let b_to_gb = |b: f64| round1(b / 1e9);
    Ok(MachineLoad {
        gpus,
        cpu_pct: num(v.get("cpu_pct")).map(|p| p.clamp(0.0, 100.0)),
        cpu_cores: num(v.get("cpu_cores")).map(|c| c.max(0.0) as u32),
        load_avg_1m: num(v.get("load1")).map(|l| (l * 100.0).round() / 100.0),
        ram_used_gb: match (mem_total_kb, mem_avail_kb) {
            (Some(t), Some(a)) => Some(kb_to_gb((t - a).max(0.0))),
            _ => None,
        },
        ram_total_gb: mem_total_kb.map(kb_to_gb),
        disk_used_gb: disk.and_then(|d| num(d.first())).map(b_to_gb),
        disk_total_gb: disk.and_then(|d| num(d.get(1))).map(b_to_gb),
        uptime_secs: num(v.get("uptime")),
        sampled_at: Some(now),
        error: None,
    })
}

/// Parses `dash-probe` stdout into endpoint -> load (errors become a load with `error` set).
pub(crate) fn parse_probe_output(stdout: &str, now: DateTime<Utc>) -> HashMap<String, MachineLoad> {
    let mut out = HashMap::new();
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("DASH_PROBE ") {
            if let Some((endpoint, payload)) = rest.split_once(' ') {
                let load = parse_probe_payload(payload, now).unwrap_or_else(|e| MachineLoad {
                    sampled_at: Some(now),
                    error: Some(e),
                    ..Default::default()
                });
                out.insert(endpoint.to_string(), load);
            }
        } else if let Some(rest) = line.strip_prefix("DASH_PROBE_ERR ") {
            let (endpoint, msg) = rest.split_once(' ').unwrap_or((rest, "probe failed"));
            out.insert(
                endpoint.to_string(),
                MachineLoad {
                    sampled_at: Some(now),
                    error: Some(msg.trim().to_string()),
                    ..Default::default()
                },
            );
        }
    }
    out
}

/// Samples live load on every assigned machine. Overlapping calls are skipped (the in-flight
/// probe's result is returned to both callers via the cache).
pub async fn probe_machine_load(state: &Arc<AppState>) -> Result<MachinesSnapshot, String> {
    let Ok(_guard) = state.machine_probe_lock.try_lock() else {
        return Ok(snapshot(state).await);
    };
    let (ok, stdout, stderr) = run_helper(state, &["dash-probe"], PROBE_TIMEOUT_SECS).await?;
    let loads = parse_probe_output(&stdout, Utc::now());
    if loads.is_empty() && !ok {
        let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
        let last = detail.lines().last().unwrap_or("unknown error");
        return Err(format!("Load probe failed: {last}"));
    }
    let machines = {
        let mut cache = state.machines.lock().await;
        for (endpoint, load) in loads {
            // Keep the last good reading if this round failed for a machine.
            if load.error.is_some() {
                if let Some(prev) = cache.loads.get_mut(&endpoint) {
                    prev.error = load.error;
                    continue;
                }
            }
            cache.loads.insert(endpoint, load);
        }
        let loads = cache.loads.clone();
        for m in cache.last.iter_mut() {
            m.load = loads.get(&m.id).cloned();
        }
        cache.last.clone()
    };
    state.emit_machines(&machines).await;
    Ok(snapshot(state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sess(name: &str, endpoint: Option<&str>, hw: &str) -> LiveSessionInfo {
        LiveSessionInfo {
            name: name.to_string(),
            endpoint: endpoint.map(str::to_string),
            hardware: Some(hw.to_string()),
            shape: Some("Standard".into()),
            variant: Some("GPU".into()),
        }
    }

    #[test]
    fn classifies_dashboard_cli_and_external_sessions() {
        let (n, o, s) = classify(&sess("colabdash-flux", Some("ep1"), "L4"));
        assert_eq!((n.as_deref(), o, s), (Some("colabdash-flux"), MachineOrigin::Dashboard, Some(ServiceId::Flux)));
        let (n, o, s) = classify(&sess("ball2", Some("ep2"), "L4"));
        assert_eq!((n.as_deref(), o, s), (Some("ball2"), MachineOrigin::Cli, None));
        let (n, o, s) = classify(&sess("?", Some("ep3"), "T4"));
        assert_eq!((n, o, s), (None, MachineOrigin::External, None));
    }

    #[test]
    fn build_machines_keeps_first_seen_and_sorts_by_origin() {
        let t0 = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let t1 = t0 + chrono::Duration::minutes(5);
        let mut seen = HashMap::new();
        let first = build_machines(&[sess("?", Some("ext-1"), "A100")], &mut seen, t0);
        assert_eq!(first[0].first_seen_at, t0);
        assert!(first[0].can_stop);

        let second = build_machines(
            &[sess("?", Some("ext-1"), "A100"), sess("colabdash-qwen_vl", Some("d-1"), "L4")],
            &mut seen,
            t1,
        );
        assert_eq!(second[0].origin, MachineOrigin::Dashboard);
        assert_eq!(second[1].id, "ext-1");
        assert_eq!(second[1].first_seen_at, t0, "first-seen must survive refreshes");

        let third = build_machines(&[], &mut seen, t1);
        assert!(third.is_empty());
        assert!(seen.is_empty(), "gone machines are forgotten");
    }

    #[test]
    fn external_without_valid_endpoint_cannot_be_stopped() {
        let mut seen = HashMap::new();
        let m = build_machines(&[sess("?", Some("bad endpoint;rm"), "T4")], &mut seen, Utc::now());
        assert!(!m[0].can_stop);
        assert!(is_valid_endpoint("gpu-l4-s-ass1a0-1ah2ojz5du96i"));
        assert!(!is_valid_endpoint(""));
        assert!(!is_valid_endpoint("a/b"));
    }

    #[test]
    fn interprets_unassign_helper_output() {
        assert!(interpret_unassign_output(true, "DASH_RESULT unassigned\n", "").is_ok());
        let nf = interpret_unassign_output(false, "DASH_RESULT not_found\n", "").unwrap_err();
        assert!(nf.contains("no longer assigned"));
        let err = interpret_unassign_output(false, "", "Traceback\nModuleNotFoundError: colab_cli").unwrap_err();
        assert!(err.contains("ModuleNotFoundError"));
    }

    #[test]
    fn parses_probe_output_success_and_errors() {
        let now = Utc::now();
        let out = concat!(
            "DASH_PROBE gpu-l4-a {\"gpus\": [[\"NVIDIA L4\", \"37\", \"8120\", \"23034\", \"62\", \"17.51\"]], ",
            "\"cpu_pct\": 9.2, \"cpu_cores\": 12, \"load1\": 1.884, \"mem_kb\": [55530568, 52331808], ",
            "\"disk\": [34782515200, 253055008768], \"uptime\": 1621.57}\n",
            "DASH_PROBE_ERR gpu-t4-b TimeoutError: kernel did not start\n",
            "[colab] unrelated banner line\n",
        );
        let loads = parse_probe_output(out, now);
        assert_eq!(loads.len(), 2);
        let a = &loads["gpu-l4-a"];
        assert_eq!(a.gpus.len(), 1);
        assert_eq!(a.gpus[0].name.as_deref(), Some("NVIDIA L4"));
        assert_eq!(a.gpus[0].util_pct, Some(37.0));
        assert_eq!(a.gpus[0].mem_total_mb, Some(23034.0));
        assert_eq!(a.cpu_pct, Some(9.2));
        assert_eq!(a.cpu_cores, Some(12));
        assert_eq!(a.load_avg_1m, Some(1.88));
        assert_eq!(a.ram_total_gb, Some(53.0));
        assert_eq!(a.ram_used_gb, Some(3.1));
        assert_eq!(a.disk_total_gb, Some(253.1));
        assert_eq!(a.uptime_secs, Some(1621.57));
        assert!(a.error.is_none());
        assert!(loads["gpu-t4-b"].error.as_deref().unwrap().contains("TimeoutError"));
    }

    #[test]
    fn probe_payload_tolerates_missing_gpu_and_na_values() {
        let l = parse_probe_payload(r#"{"gpus": [["Tesla T4", "[N/A]", "0", "15360", "40", "[N/A]"]], "cpu_pct": 140}"#, Utc::now()).unwrap();
        assert_eq!(l.gpus[0].util_pct, None);
        assert_eq!(l.gpus[0].power_w, None);
        assert_eq!(l.cpu_pct, Some(100.0));
        let cpu_only = parse_probe_payload(r#"{"gpus": []}"#, Utc::now()).unwrap();
        assert!(cpu_only.gpus.is_empty());
        assert!(parse_probe_payload("not json", Utc::now()).is_err());
    }

    #[test]
    fn helper_py_uses_zero_kernel_http_endpoints() {
        assert!(!HELPER_PY.contains("ColabRuntime"));
        assert!(!HELPER_PY.contains("execute_code"));
        assert!(!HELPER_PY.contains("shutdown_kernel"));
        assert!(HELPER_PY.contains("/api/colab/resources"));
    }

    #[test]
    fn parses_zero_kernel_probe_payload() {
        let now = Utc::now();
        let l = parse_probe_payload(
            r#"{"gpus": [["NVIDIA L4", 37.0, 1160.0, 23034.0, null, null]], "mem_kb": [55530568, 51537504], "disk": [3206336512, 253055008768], "uptime": 1363.2}"#,
            now,
        )
        .unwrap();
        assert_eq!(l.gpus.len(), 1);
        assert_eq!(l.gpus[0].name.as_deref(), Some("NVIDIA L4"));
        assert_eq!(l.gpus[0].util_pct, Some(37.0));
        assert_eq!(l.gpus[0].mem_used_mb, Some(1160.0));
        assert_eq!(l.gpus[0].mem_total_mb, Some(23034.0));
        assert_eq!(l.gpus[0].temp_c, None);
        assert_eq!(l.cpu_pct, None);
        assert_eq!(l.ram_total_gb, Some(53.0));
        assert_eq!(l.disk_total_gb, Some(253.1));
        assert_eq!(l.uptime_secs, Some(1363.2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unassign_command_runs_helper_via_shebang_python_with_auth_flags() {
        use std::os::unix::fs::PermissionsExt;
        let Ok(py) = which_python3() else { return };
        let dir = std::env::temp_dir().join(format!("cd-unassign-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_bin = dir.join("colab");
        std::fs::write(&fake_bin, format!("#!{py}\nprint('unused')\n")).unwrap();
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ctx = ColabAccountContext {
            account_id: "acc".into(),
            authorized_user_path: dir.join("authorized_user.json"),
            sessions_path: dir.join("sessions.json"),
        };
        let invoker = ColabInvoker::Native(fake_bin);
        let mut cmd = build_helper_command(&invoker, Some(&ctx), &["dash-unassign", "ep-123"]).unwrap();
        // Replace the helper with a probe that echoes argv and the credentials env var.
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(b"import os, sys\nprint(sys.argv[1:], os.environ.get('GOOGLE_APPLICATION_CREDENTIALS'))\n")
            .await
            .unwrap();
        drop(stdin);
        let out = child.wait_with_output().await.unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("'--auth', 'adc', '--config'"), "{text}");
        assert!(text.contains("'dash-unassign', 'ep-123'"), "{text}");
        assert!(text.contains("authorized_user.json"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn which_python3() -> Result<String, ()> {
        let out = std::process::Command::new("sh")
            .args(["-c", "command -v python3"])
            .output()
            .map_err(|_| ())?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if p.is_empty() { Err(()) } else { Ok(p) }
    }
}
