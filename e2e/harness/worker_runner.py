"""Launches the real colab-workers/*.py FastAPI servers with ML-library-only doubles and zero __pycache__."""

from __future__ import annotations

import json
import os
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

import httpx


REPO_ROOT = Path(__file__).resolve().parents[2]
WORKERS_DIR = REPO_ROOT / "colab-workers"
ML_DOUBLES_DIR = Path(__file__).resolve().parent / "ml_doubles"

WORKER_SCRIPTS: Dict[str, str] = {
    "qwen_vl": "qwen_vl_server.py",
    "flux": "flux_server.py",
    "tts_tr": "tts_turkish_server.py",
    "blender": "blender_server.py",
}


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def kill_process_group(proc: subprocess.Popen[Any], timeout: float = 3.0) -> None:
    if proc.poll() is not None:
        return
    try:
        pgid = os.getpgid(proc.pid)
    except OSError:
        return
    try:
        os.killpg(pgid, signal.SIGTERM)
    except OSError:
        pass
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            break
        time.sleep(0.05)
    if proc.poll() is None:
        try:
            os.killpg(pgid, signal.SIGKILL)
        except OSError:
            pass
        try:
            proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            pass


class WorkerProcess:
    """Manages a real colab-workers/*.py uvicorn subprocess."""

    def __init__(
        self,
        service: str,
        sandbox_dir: Path,
        port: Optional[int] = None,
        model: Optional[str] = None,
        cache_dir: Optional[str] = None,
        extra_args: Optional[List[str]] = None,
        env_overrides: Optional[Dict[str, str]] = None,
    ) -> None:
        if service not in WORKER_SCRIPTS:
            raise ValueError(f"Unknown worker service: {service}")
        self.service = service
        self.script = WORKERS_DIR / WORKER_SCRIPTS[service]
        self.sandbox_dir = Path(sandbox_dir)
        self.port = port or pick_free_port()
        self.model = model
        self.cache_dir = cache_dir
        self.extra_args = list(extra_args or [])
        self.env_overrides = dict(env_overrides or {})
        self.event_log = self.sandbox_dir / f"{service}_ml_events.jsonl"
        self.stdout_log = self.sandbox_dir / f"{service}_worker.stdout.log"
        self.proc: Optional[subprocess.Popen[str]] = None
        self._stdout_file: Any = None

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def start(self, wait_ready: bool = True, timeout: float = 15.0) -> "WorkerProcess":
        self.sandbox_dir.mkdir(parents=True, exist_ok=True)
        cmd = [
            sys.executable,
            "-B",
            str(self.script),
            "--host",
            "127.0.0.1",
            "--port",
            str(self.port),
        ]
        if self.model:
            cmd.extend(["--model", self.model])
        if self.cache_dir:
            cmd.extend(["--cache-dir", self.cache_dir])
        cmd.extend(self.extra_args)

        env = os.environ.copy()
        existing_pp = env.get("PYTHONPATH", "")
        env["PYTHONPATH"] = (
            f"{ML_DOUBLES_DIR}{os.pathsep}{existing_pp}" if existing_pp else str(ML_DOUBLES_DIR)
        )
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["E2E_ML_EVENT_LOG"] = str(self.event_log)
        env.setdefault("E2E_ML_VRAM_GB", "15.0")
        env.setdefault("E2E_ML_LOAD_DELAY_MS", "0")
        env.update(self.env_overrides)

        self._stdout_file = open(self.stdout_log, "w", encoding="utf-8")
        self.proc = subprocess.Popen(
            cmd,
            cwd=str(self.sandbox_dir),
            env=env,
            stdout=self._stdout_file,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=True,
        )

        if wait_ready:
            self.wait_for_health(timeout=timeout)
        return self

    def wait_for_health(self, timeout: float = 15.0) -> Dict[str, Any]:
        deadline = time.monotonic() + timeout
        last_err: Optional[Exception] = None
        while time.monotonic() < deadline:
            if self.proc is not None and self.proc.poll() is not None:
                log_txt = self.stdout_log.read_text(encoding="utf-8", errors="replace") if self.stdout_log.exists() else ""
                raise RuntimeError(
                    f"Worker {self.service} exited early (code={self.proc.returncode}):\n{log_txt}"
                )
            try:
                resp = httpx.get(f"{self.base_url}/health", timeout=1.0)
                if resp.status_code == 200:
                    return resp.json()
            except Exception as exc:
                last_err = exc
            time.sleep(0.1)
        log_txt = self.stdout_log.read_text(encoding="utf-8", errors="replace") if self.stdout_log.exists() else ""
        raise TimeoutError(f"Worker {self.service} /health did not respond within {timeout}s ({last_err}):\n{log_txt}")

    def read_ml_events(self) -> List[Dict[str, Any]]:
        if not self.event_log.exists():
            return []
        events: List[Dict[str, Any]] = []
        for line in self.event_log.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if line:
                events.append(json.loads(line))
        return events

    def stop(self) -> None:
        if self.proc is not None:
            kill_process_group(self.proc)
            self.proc = None
        if self._stdout_file is not None:
            try:
                self._stdout_file.close()
            except OSError:
                pass
            self._stdout_file = None
