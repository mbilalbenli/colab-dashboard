"""Runs the real `colab-dashboard blender ...` CLI (and the `colab-blender` argv0 form)."""

from __future__ import annotations

import json
import os
import signal
import subprocess
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence

from harness.launcher import DashboardProcess, REPO_ROOT, resolve_dashboard_binary


def cli_env(dp: DashboardProcess, extra: Optional[Dict[str, str]] = None) -> Dict[str, str]:
    env = dict(dp.env)
    env["COLAB_DASHBOARD_URL"] = dp.api_base
    env.pop("DISPLAY", None)  # the CLI never opens a window
    if extra:
        env.update(extra)
    return env


def blender_api_key(dp: DashboardProcess, timeout: float = 5.0) -> str:
    """The app-created Blender key file (not part of config.json)."""
    path = Path(dp.env["XDG_CONFIG_HOME"]) / "colab-dashboard" / "blender_api_key"
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file() and path.read_text(encoding="utf-8").strip():
            return path.read_text(encoding="utf-8").strip()
        time.sleep(0.05)
    raise AssertionError(f"blender_api_key was not created at {path}")


def run_cli(
    dp: DashboardProcess,
    *args: str,
    stdin: Optional[str] = None,
    timeout: float = 60.0,
    cwd: Optional[Path] = None,
    extra_env: Optional[Dict[str, str]] = None,
) -> subprocess.CompletedProcess[str]:
    binary = str(resolve_dashboard_binary())
    cmd: List[str] = [binary, "blender", *args]
    return subprocess.run(
        cmd,
        input=stdin,
        capture_output=True,
        text=True,
        timeout=timeout,
        cwd=str(cwd or REPO_ROOT),
        env=cli_env(dp, extra_env),
    )


def spawn_cli(
    dp: DashboardProcess,
    *args: str,
    cwd: Optional[Path] = None,
    extra_env: Optional[Dict[str, str]] = None,
) -> subprocess.Popen[str]:
    """Starts the CLI in its own process group so a test can send SIGINT (Ctrl+C) to it."""
    return subprocess.Popen(
        [str(resolve_dashboard_binary()), "blender", *args],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        cwd=str(cwd or REPO_ROOT),
        env=cli_env(dp, extra_env),
        start_new_session=True,
    )


def sigint(proc: subprocess.Popen[Any]) -> None:
    try:
        os.killpg(os.getpgid(proc.pid), signal.SIGINT)
    except OSError:
        pass


def json_out(proc: subprocess.CompletedProcess[str]) -> Dict[str, Any]:
    return json.loads(proc.stdout)




# ------------------------------------------------------------------------------------------
# Gateway (HTTP) helpers
# ------------------------------------------------------------------------------------------
import httpx  # noqa: E402


class Gateway:
    """Authenticated client for the app's `/blender/v1/*` routes."""

    def __init__(self, dp: DashboardProcess, key: Optional[str] = None) -> None:
        self.dp = dp
        self.key = key if key is not None else blender_api_key(dp)

    @property
    def base(self) -> str:
        return f"{self.dp.api_base}/blender/v1"

    def headers(self, **extra: str) -> Dict[str, str]:
        h = {"Authorization": f"Bearer {self.key}", "Content-Type": "application/json"}
        h.update(extra)
        return h

    def request(
        self,
        method: str,
        path: str,
        *,
        json_body: Any = None,
        headers: Optional[Dict[str, str]] = None,
        timeout: float = 60.0,
        **kwargs: Any,
    ) -> httpx.Response:
        hdrs = self.headers() if headers is None else headers
        if json_body is not None or method.upper() == "POST":
            return httpx.request(
                method, self.base + path, headers=hdrs, json=json_body if json_body is not None else {}, timeout=timeout, **kwargs
            )
        return httpx.request(method, self.base + path, headers=hdrs, timeout=timeout, **kwargs)

    def status(self) -> Dict[str, Any]:
        r = self.request("GET", "/status")
        assert r.status_code == 200, r.text
        return r.json()

    def wait_status(self, *wanted: str, timeout: float = 90.0) -> Dict[str, Any]:
        deadline = time.monotonic() + timeout
        last: Dict[str, Any] = {}
        while time.monotonic() < deadline:
            last = self.status()
            if last.get("status") in wanted:
                return last
            time.sleep(0.25)
        raise AssertionError(f"status never became {wanted}; last={last}")

    def wait_meta(self, timeout: float = 30.0) -> Dict[str, Any]:
        """Waits until the watchdog has copied the worker's /health details into the status."""
        deadline = time.monotonic() + timeout
        last: Dict[str, Any] = {}
        while time.monotonic() < deadline:
            last = self.status()
            if last.get("blender_meta"):
                return last
            time.sleep(0.25)
        raise AssertionError(f"blender_meta never appeared; last={last}")

    def start(self, **body: Any) -> httpx.Response:
        return self.request("POST", "/start", json_body=body)

    def boot(self, timeout: float = 90.0) -> Dict[str, Any]:
        """POST /start and wait until Running with the worker details present."""
        r = self.start()
        assert r.status_code in (200, 202), r.text
        self.wait_status("running", timeout=timeout)
        return self.wait_meta()

    def job(self, job_type: str, params: Optional[Dict[str, Any]] = None, wait_secs: int = 30, **extra: Any) -> Dict[str, Any]:
        r = self.request(
            "POST",
            "/jobs",
            json_body={"type": job_type, "params": params or {}, "wait_secs": wait_secs, **extra},
            timeout=wait_secs + 30,
        )
        assert r.status_code in (200, 202), r.text
        job = r.json()
        deadline = time.monotonic() + 60
        while job.get("status") in ("queued", "running"):
            assert time.monotonic() < deadline, job
            job = self.request("GET", f"/jobs/{job['job_id']}", params={"wait_secs": 5}, timeout=30).json()
        return job

    def stop(self, force: bool = False, timeout: float = 240.0) -> httpx.Response:
        return self.request("POST", "/stop", json_body={"force": force}, timeout=timeout)


def mutate_scene(gw: Gateway) -> Dict[str, Any]:
    """Adds a cube so the worker reports a dirty scene (and writes an autosave)."""
    job = gw.job("exec", {"code": "import bpy\nbpy.ops.mesh.primitive_cube_add()\nRESULT = {'objects': len(bpy.data.objects)}"})
    assert job["status"] == "succeeded", job
    return job


def wait_for(predicate: Any, timeout: float = 30.0, interval: float = 0.2, what: str = "condition") -> Any:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(interval)
    raise AssertionError(f"timed out waiting for {what}")


def rescue_dir(dp: DashboardProcess) -> Path:
    return Path(dp.env["XDG_CACHE_HOME"]) / "colab-dashboard" / "blender-rescue"


def rescue_files(dp: DashboardProcess) -> List[Path]:
    d = rescue_dir(dp)
    return sorted(d.glob("*.blend")) if d.is_dir() else []
