"""Process launcher for real colab-dashboard binary under xvfb-run + env -i and --mcp stdio."""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import socket
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

import httpx

from harness.worker_runner import kill_process_group


REPO_ROOT = Path(__file__).resolve().parents[2]
SHIMS_DIR = Path(__file__).resolve().parents[1] / "shims"


def resolve_dashboard_binary() -> Path:
    override = os.environ.get("COLAB_DASHBOARD_BIN", "").strip()
    if override:
        p = Path(override)
        if p.is_file():
            return p
        raise FileNotFoundError(f"COLAB_DASHBOARD_BIN does not exist: {p}")

    candidates = [
        p
        for p in (
            REPO_ROOT / "src-tauri" / "target" / "release" / "colab-dashboard",
            REPO_ROOT / "src-tauri" / "target" / "debug" / "colab-dashboard",
        )
        if p.is_file()
    ]
    if candidates:
        return max(candidates, key=lambda p: p.stat().st_mtime)
    raise FileNotFoundError("Compiled colab-dashboard binary not found in src-tauri/target/{release,debug}/")


def load_models_catalog() -> List[Dict[str, Any]]:
    """Load colab-workers/models_catalog.json if present, else return empty list."""
    catalog_path = REPO_ROOT / "colab-workers" / "models_catalog.json"
    if catalog_path.is_file():
        try:
            data = json.loads(catalog_path.read_text(encoding="utf-8"))
            if isinstance(data, list):
                return data
        except Exception:
            pass
    return []


def resolve_default_model_id(service: str, fallback: str) -> str:
    """Resolve default model ID from models_catalog.json with safe fallback."""
    entries = [e for e in load_models_catalog() if e.get("service") == service]
    if not entries:
        return fallback
    # Prefer explicit default flag if M4 adds one
    for e in entries:
        if e.get("is_default") or e.get("default"):
            return str(e["id"])
    # Otherwise keep known baseline IDs if still present, else first entry without requiring hf_token
    ids = {str(e.get("id")): e for e in entries if e.get("id")}
    if fallback in ids:
        return fallback
    for e in entries:
        if not e.get("requires_hf_token", False) and e.get("id"):
            return str(e["id"])
    return str(entries[0].get("id") or fallback)


def build_isolated_env(
    sandbox_dir: Path,
    shims_dir: Optional[Path] = None,
    extra_env: Optional[Dict[str, str]] = None,
) -> Dict[str, str]:
    """Constructs a scrubbed env-i-equivalent environment completely isolated from user ~/.config & keyring."""
    sandbox = Path(sandbox_dir).resolve()
    home_dir = sandbox / "home"
    xdg_config = sandbox / "xdg_config"
    xdg_data = sandbox / "xdg_data"
    xdg_cache = sandbox / "xdg_cache"
    downloads_dir = home_dir / "Downloads"
    for d in (home_dir, xdg_config, xdg_data, xdg_cache, downloads_dir):
        d.mkdir(parents=True, exist_ok=True)

    shim_path = str((shims_dir or SHIMS_DIR).resolve())
    env: Dict[str, str] = {
        "PATH": f"{shim_path}:/usr/local/bin:/usr/bin:/bin",
        "HOME": str(home_dir),
        "XDG_CONFIG_HOME": str(xdg_config),
        "XDG_DATA_HOME": str(xdg_data),
        "XDG_CACHE_HOME": str(xdg_cache),
        "XDG_DOWNLOAD_DIR": str(downloads_dir),
        "LANG": "C.UTF-8",
        "LC_ALL": "C.UTF-8",
        "WEBKIT_DISABLE_COMPOSITING_MODE": "1",
        "PYTHONDONTWRITEBYTECODE": "1",
        "COLAB_E2E_STATE_FILE": str(sandbox / "shim_state.json"),
        "COLAB_E2E_LOG_FILE": str(sandbox / "shim_calls.jsonl"),
        "COLAB_E2E_SANDBOX_MARKER": str(sandbox),
    }
    # Deliberately omit DBUS_SESSION_BUS_ADDRESS to prevent SecretService keyring access.
    if extra_env:
        env.update(extra_env)
    return env


def write_isolated_config(env: Dict[str, str], config_data: Dict[str, Any]) -> Path:
    cfg_dir = Path(env["XDG_CONFIG_HOME"]) / "colab-dashboard"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    cfg_path = cfg_dir / "config.json"
    cfg_path.write_text(json.dumps(config_data, indent=2), encoding="utf-8")
    return cfg_path


def find_lingering_pids(sandbox_marker: str) -> List[int]:
    """Scans /proc for any live processes whose environment or cmdline still carries the sandbox marker."""
    lingering: List[int] = []
    proc_root = Path("/proc")
    if not proc_root.is_dir():
        return lingering
    my_pid = os.getpid()
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        if pid == my_pid:
            continue
        try:
            stat = (entry / "stat").read_text(encoding="utf-8", errors="replace")
            # Ignore zombie processes (' Z ')
            if ") Z " in stat:
                continue
            cmdline = (entry / "cmdline").read_bytes().decode("utf-8", errors="replace")
            environ = (entry / "environ").read_bytes().decode("utf-8", errors="replace")
        except OSError:
            continue
        if sandbox_marker in cmdline or sandbox_marker in environ:
            lingering.append(pid)
    return lingering


def _is_running(pid: int) -> bool:
    """True while `pid` exists and is not a zombie."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False
    return ") Z " not in stat


def cleanup_lingering_pids(sandbox_marker: str) -> List[int]:
    pids = find_lingering_pids(sandbox_marker)
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
    if pids:
        time.sleep(0.15)
    return find_lingering_pids(sandbox_marker)


class DashboardProcess:
    """Manages a real colab-dashboard process under xvfb-run -a and isolated env."""

    def __init__(
        self,
        sandbox_dir: Path,
        config_data: Dict[str, Any],
        extra_env: Optional[Dict[str, str]] = None,
        binary_path: Optional[Path] = None,
    ) -> None:
        self.sandbox_dir = Path(sandbox_dir).resolve()
        self.binary_path = binary_path or resolve_dashboard_binary()
        self.env = build_isolated_env(self.sandbox_dir, extra_env=extra_env)
        self.config_path = write_isolated_config(self.env, config_data)
        self.api_port = int(config_data.get("api_port", 8765))
        self.mcp_port = int(config_data.get("mcp_port", 8766))
        self.api_key = config_data.get("api_key")
        self.stdout_log = self.sandbox_dir / "dashboard.stdout.log"
        self.proc: Optional[subprocess.Popen[str]] = None
        self._stdout_file: Any = None

    @property
    def api_base(self) -> str:
        return f"http://127.0.0.1:{self.api_port}"

    @property
    def openai_base(self) -> str:
        return f"http://127.0.0.1:{self.api_port}/openai/v1"

    @property
    def anthropic_base(self) -> str:
        return f"http://127.0.0.1:{self.api_port}/anthropic"

    @property
    def mcp_url(self) -> str:
        return f"http://127.0.0.1:{self.mcp_port}/mcp"

    def auth_headers(self, mode: str = "bearer") -> Dict[str, str]:
        headers = {"Content-Type": "application/json"}
        if self.api_key:
            if mode == "x-api-key":
                headers["x-api-key"] = self.api_key
            else:
                headers["Authorization"] = f"Bearer {self.api_key}"
        return headers

    def anthropic_headers(self, api_key: Optional[str] = None) -> Dict[str, str]:
        headers = {
            "Content-Type": "application/json",
            "anthropic-version": "2023-06-01",
        }
        key = api_key if api_key is not None else self.api_key
        if key:
            headers["x-api-key"] = key
        return headers

    def rebind_port(self, new_api_port: int, new_api_key: Optional[str] = None, wait: bool = True, timeout: float = 10.0) -> None:
        """Update tracked api_port/api_key after a live port rebind and optionally wait for /health."""
        self.api_port = int(new_api_port)
        if new_api_key is not None:
            self.api_key = new_api_key or None
        if wait:
            self.wait_ready(timeout=timeout)

    def start(self, timeout: float = 15.0) -> "DashboardProcess":
        # COLAB_E2E_DISPLAY (e.g. ":93") runs the app against an Xvfb the caller already started
        # instead of spawning one `xvfb-run -a` display per dashboard.
        fixed_display = os.environ.get("COLAB_E2E_DISPLAY", "").strip()
        xvfb = shutil.which("xvfb-run")
        if fixed_display:
            self.env["DISPLAY"] = fixed_display
            cmd = [str(self.binary_path)]
        elif xvfb:
            cmd = [xvfb, "-a", str(self.binary_path)]
        else:
            cmd = [str(self.binary_path)]

        self._stdout_file = open(self.stdout_log, "w", encoding="utf-8")
        self.proc = subprocess.Popen(
            cmd,
            cwd=str(REPO_ROOT),
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=self._stdout_file,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=True,
        )
        self.wait_ready(timeout=timeout)
        return self

    def wait_ready(self, timeout: float = 15.0) -> None:
        deadline = time.monotonic() + timeout
        last_err: Optional[Exception] = None
        while time.monotonic() < deadline:
            if self.proc is not None and self.proc.poll() is not None:
                log_txt = self.stdout_log.read_text(encoding="utf-8", errors="replace") if self.stdout_log.exists() else ""
                raise RuntimeError(
                    f"colab-dashboard exited prematurely (code={self.proc.returncode}):\n{log_txt}"
                )
            try:
                r_api = httpx.get(f"{self.api_base}/health", timeout=1.0)
                if r_api.status_code == 200:
                    self._wait_mcp_listener(min(3.0, max(0.0, deadline - time.monotonic())))
                    return
            except Exception as exc:
                last_err = exc
            time.sleep(0.15)
        log_txt = self.stdout_log.read_text(encoding="utf-8", errors="replace") if self.stdout_log.exists() else ""
        raise TimeoutError(f"colab-dashboard /health not ready within {timeout}s ({last_err}):\n{log_txt}")

    def _wait_mcp_listener(self, timeout: float) -> None:
        """The MCP listener is spawned right after the API one; under load a test could hit it
        first and get ECONNREFUSED. Best effort: a test that occupies the MCP port on purpose
        must still start, so this never fails."""
        deadline = time.monotonic() + timeout
        while True:
            try:
                with socket.create_connection(("127.0.0.1", self.mcp_port), timeout=0.5):
                    return
            except OSError:
                if time.monotonic() >= deadline:
                    return
                time.sleep(0.05)

    def mcp_rpc(self, method: str, params: Optional[Dict[str, Any]] = None, rpc_id: Any = 1, timeout: float = 20.0) -> Dict[str, Any]:
        payload: Dict[str, Any] = {"jsonrpc": "2.0", "id": rpc_id, "method": method}
        if params is not None:
            payload["params"] = params
        resp = httpx.post(self.mcp_url, headers=self.auth_headers(), json=payload, timeout=timeout)
        resp.raise_for_status()
        return resp.json()

    def mcp_status(self, refresh_usage: bool = False) -> Dict[str, Any]:
        res = self.mcp_rpc(
            "tools/call",
            {"name": "colab_status", "arguments": {"refresh_usage": refresh_usage}},
        )
        text = res["result"]["content"][0]["text"]
        return json.loads(text)

    def read_resource_json(self, uri: str) -> Any:
        res = self.mcp_rpc("resources/read", {"uri": uri})
        text = res["result"]["contents"][0]["text"]
        return json.loads(text)

    def app_pids(self) -> List[int]:
        """PIDs of the colab-dashboard process itself (not xvfb-run, Xvfb or its children)."""
        binary = str(self.binary_path)
        out: List[int] = []
        for pid in find_lingering_pids(self.env["COLAB_E2E_SANDBOX_MARKER"]):
            try:
                argv0 = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0", 1)[0]
            except OSError:
                continue
            if argv0.decode("utf-8", errors="replace") == binary:
                out.append(pid)
        return out

    def _terminate_app_first(self, timeout: float = 5.0) -> None:
        """SIGTERM only the app and wait for its graceful shutdown before the display goes away.

        Signalling the whole xvfb-run group kills Xvfb at the same moment, and GTK then `_exit`s
        on the lost display connection before the app's own child cleanup runs. That is the
        abnormal-death path (covered by its own test), not a normal shutdown.
        """
        pids = self.app_pids()
        for pid in pids:
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
        deadline = time.monotonic() + timeout
        while pids and time.monotonic() < deadline:
            pids = [p for p in pids if _is_running(p)]
            if pids:
                time.sleep(0.05)

    def stop(self) -> List[int]:
        if self.proc is not None:
            if self.proc.poll() is None:
                self._terminate_app_first()
            kill_process_group(self.proc)
            self.proc = None
        if self._stdout_file is not None:
            try:
                self._stdout_file.close()
            except OSError:
                pass
            self._stdout_file = None
        marker = self.env["COLAB_E2E_SANDBOX_MARKER"]
        # Children the app SIGTERMed during shutdown may still be exiting; allow a brief drain
        # window before flagging genuinely leaked processes.
        deadline = time.monotonic() + 2.5
        leaked = find_lingering_pids(marker)
        while leaked and time.monotonic() < deadline:
            time.sleep(0.05)
            leaked = find_lingering_pids(marker)
        if leaked:
            cleanup_lingering_pids(marker)
        return leaked


def run_mcp_stdio(
    env: Dict[str, str],
    messages: List[Dict[str, Any]],
    extra_args: Optional[List[str]] = None,
    timeout: float = 15.0,
    binary_path: Optional[Path] = None,
) -> List[Dict[str, Any]]:
    """Executes `colab-dashboard --mcp` with NDJSON stdin and returns parsed JSON-RPC lines."""
    bin_path = binary_path or resolve_dashboard_binary()
    cmd = [str(bin_path), "--mcp"] + list(extra_args or [])
    stdin_payload = "\n".join(json.dumps(m) for m in messages) + "\n"
    proc = subprocess.Popen(
        cmd,
        cwd=str(REPO_ROOT),
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    try:
        stdout, stderr = proc.communicate(input=stdin_payload, timeout=timeout)
        if proc.returncode not in (0, None):
            raise RuntimeError(f"--mcp exited with {proc.returncode}: {stderr}")
        responses: List[Dict[str, Any]] = []
        for line in stdout.splitlines():
            line = line.strip()
            if line:
                responses.append(json.loads(line))
        return responses
    finally:
        kill_process_group(proc)
