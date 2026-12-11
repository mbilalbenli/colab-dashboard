"""A fake Blender VM for the app e2e tests.

The REAL `colab-workers/blender_server.py` runs on the host with the REAL embedded daemon source
and the `fake_blender.py` double standing in for the `blender` binary (COLAB_BLENDER_TEST_MODE=1).
The `colab` shim (E2E_REMOTE_ROOT) plays the VM filesystem: `/content` -> `<root>/content` and
`/run/colab-blender` -> `<root>/run/colab-blender`. The worker token reaches the worker only via
`colab upload` -> `token.upload`; there is no auth bypass.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import tempfile
from pathlib import Path
from typing import Any, Dict, List, Optional

import httpx

from harness.worker_runner import REPO_ROOT, WORKERS_DIR, WorkerProcess

FAKE_BLENDER = WORKERS_DIR / "tests" / "blender_doubles" / "fake_blender.py"
WORKER_SCRIPT = WORKERS_DIR / "blender_server.py"


def blender_hf_repo(default: str = "blender/5.2.5") -> str:
    try:
        catalog = json.loads((WORKERS_DIR / "models_catalog.json").read_text(encoding="utf-8"))
    except Exception:
        return default
    for entry in catalog:
        if entry.get("id") == "blender-5.2-lts":
            return str(entry.get("hf_repo") or default)
    return default


class BlenderVm:
    """One simulated VM: a sandbox root plus (re)startable worker process."""

    def __init__(self, base: Path, port: int, drive_mounted: bool = True) -> None:
        self.base = Path(base)
        self.root = self.base / "vm"
        self.port = port
        self.drive_mounted = drive_mounted
        self.worker: Optional[WorkerProcess] = None
        self.generation = 0
        self.timings: Dict[str, Any] = {}
        self.extra_env: Dict[str, str] = {}
        self._run_dirs: List[str] = []
        self.root.mkdir(parents=True, exist_ok=True)

    # ------------------------------------------------------------------ paths
    @property
    def content(self) -> Path:
        return self.root / "content"

    @property
    def workspace(self) -> Path:
        return self.content / "blender_workspace"

    @property
    def drive(self) -> Path:
        return self.content / "drive" / "MyDrive"

    @property
    def token_dir(self) -> Path:
        return self.root / "run" / "colab-blender"

    @property
    def token_upload(self) -> Path:
        return self.token_dir / "token.upload"

    @property
    def control_file(self) -> Path:
        return self.base / "fake_blender_control.json"

    def set_control(self, **knobs: Any) -> None:
        self.control_file.write_text(json.dumps(knobs), encoding="utf-8")

    # ---------------------------------------------------------------- lifecycle
    def _write_fake_blender_wrapper(self) -> str:
        import sys

        bin_dir = self.base / "fake_bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        wrapper = bin_dir / "blender"
        wrapper.write_text(f'#!/bin/sh\nexec "{sys.executable}" -B "{FAKE_BLENDER}" "$@"\n')
        wrapper.chmod(0o755)
        return str(wrapper)

    def start_worker(self, model: Optional[str] = None, wait_ready: bool = True, timeout: float = 30.0) -> WorkerProcess:
        """Boot a fresh worker (a new 'VM instance'): clean run dir, no token yet."""
        self.stop_worker()
        self.generation += 1
        self.token_dir.mkdir(parents=True, exist_ok=True)
        os.chmod(self.token_dir, 0o700)
        (self.content / "logs").mkdir(parents=True, exist_ok=True)
        self.drive.mkdir(parents=True, exist_ok=True)
        # Files the reattach probe reads on the VM.
        shutil.copyfile(WORKER_SCRIPT, self.content / "blender_server.py")
        if not self.control_file.exists():
            self.set_control()
        # AF_UNIX paths are short: keep the daemon socket dir out of the (long) pytest tmp path.
        run_dir = tempfile.mkdtemp(prefix="bpye")
        self._run_dirs.append(run_dir)
        env = {
            "COLAB_BLENDER_TEST_MODE": "1",
            "BLENDER_BIN": self._write_fake_blender_wrapper(),
            "FAKE_BLENDER_CONTROL": str(self.control_file),
            "FAKE_BLENDER_VERSION": "5.2.5",
            "BLENDER_CONTENT_ROOT": str(self.content),
            "BLENDER_RUN_DIR": run_dir,
            "BLENDER_SOCK_DIR": run_dir,
            "BLENDER_DRIVE_ROOT": str(self.drive),
            "BLENDER_FORCE_CPU": "1",
            "BLENDER_TEST_SKIP_WARMUP": "1",
            "BLENDER_TEST_DRIVE_MOUNTED": "1" if self.drive_mounted else "0",
        }
        if self.timings:
            env["BLENDER_TEST_TIMINGS"] = json.dumps(self.timings)
        env.update(self.extra_env)
        self.worker = WorkerProcess(
            service="blender",
            sandbox_dir=self.base / f"worker_gen{self.generation}",
            port=self.port,
            model=model or blender_hf_repo(),
            extra_args=[
                "--token-file",
                str(self.token_dir / "token"),
                "--token-upload",
                str(self.token_upload),
            ],
            env_overrides=env,
        )
        self.worker.start(wait_ready=wait_ready, timeout=timeout)
        if self.worker.proc is not None:
            (self.content / "logs" / "blender.pid").write_text(str(self.worker.proc.pid), encoding="utf-8")
        return self.worker

    def stop_worker(self) -> None:
        if self.worker is not None:
            self.worker.stop()
            self.worker = None
        for d in self._run_dirs:
            shutil.rmtree(d, ignore_errors=True)
        self._run_dirs.clear()
        for stale in (self.token_dir / "token", self.token_upload):
            try:
                stale.unlink()
            except OSError:
                pass

    def kill_vm(self) -> None:
        """The VM disappears: worker dies, `/content` is wiped (autosave included)."""
        self.stop_worker()
        shutil.rmtree(self.content, ignore_errors=True)

    # ----------------------------------------------------------------- helpers
    def health(self) -> Dict[str, Any]:
        return httpx.get(f"http://127.0.0.1:{self.port}/health", timeout=5).json()

    def script_sha256(self) -> str:
        return hashlib.sha256(WORKER_SCRIPT.read_bytes()).hexdigest()

    def autosave_exists(self) -> bool:
        return (self.workspace / ".autosave.blend").is_file() or (self.workspace / ".autosave.prev.blend").is_file()

    def cleanup(self) -> None:
        self.stop_worker()


def audit_has_remote(calls: List[Dict[str, Any]], subcmd: str, remote_suffix: str) -> List[Dict[str, Any]]:
    """Shim audit entries of `subcmd` whose argv mentions `remote_suffix`."""
    return [c for c in calls if c.get("subcmd") == subcmd and any(remote_suffix in str(a) for a in c.get("argv") or [])]


__all__ = ["BlenderVm", "REPO_ROOT", "audit_has_remote", "blender_hf_repo"]
