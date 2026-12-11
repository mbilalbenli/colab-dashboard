"""Tests for scripts/gui-pids.sh and the restart path of run.sh.

`colab-dashboard --mcp` (the stdio bridge AI clients keep open) and `colab-dashboard blender ...`
share the desktop app's executable name. A restart must stop only the desktop app.

Nothing here looks at the machine's real processes: gui-pids.sh is always given an explicit
candidate list (COLAB_DASHBOARD_CANDIDATE_PIDS), so a developer's running app is never touched.
"""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent.parent
GUI_PIDS = REPO / "scripts" / "gui-pids.sh"
RUN_SH = REPO / "run.sh"

pytestmark = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="/proc based")


def fake_proc(root: Path, pid: int, argv: list[str], environ: dict[str, str] | None = None) -> None:
    d = root / str(pid)
    d.mkdir(parents=True)
    (d / "cmdline").write_bytes(b"".join(a.encode() + b"\0" for a in argv))
    if environ is not None:
        (d / "environ").write_bytes(b"".join(f"{k}={v}".encode() + b"\0" for k, v in environ.items()))


def gui_pids(root: Path, candidates: str) -> list[str]:
    env = dict(os.environ, COLAB_DASHBOARD_PROC_ROOT=str(root), COLAB_DASHBOARD_CANDIDATE_PIDS=candidates)
    out = subprocess.run(["bash", str(GUI_PIDS)], env=env, capture_output=True, text=True, check=True)
    return out.stdout.split()


def test_only_desktop_app_instances_are_listed(tmp_path: Path) -> None:
    exe = "/opt/colab-dashboard/colab-dashboard"
    fake_proc(tmp_path, 100, [exe])
    fake_proc(tmp_path, 101, [exe, "--mcp"])
    fake_proc(tmp_path, 102, [exe, "--url", "http://127.0.0.1:8765", "--mcp", "--api-key", "x"])
    fake_proc(tmp_path, 103, [exe, "blender", "render", "-o", "out.png"])
    fake_proc(tmp_path, 104, ["/home/u/.local/bin/colab-blender", "status"])
    fake_proc(tmp_path, 105, ["/tmp/.mount_ColabX/usr/bin/colab-dashboard", "status"], {"ARGV0": "colab-blender"})
    fake_proc(tmp_path, 106, [exe, "--minimized"], {"ARGV0": "/apps/Colab-Dashboard.AppImage", "HOME": "/home/u"})
    # A file argument that merely mentions mcp/blender is still the desktop app.
    fake_proc(tmp_path, 107, [exe, "/home/u/blender/--mcp.txt"])
    assert gui_pids(tmp_path, "100 101 102 103 104 105 106 107") == ["100", "106", "107"]


def test_unreadable_vanished_and_malformed_candidates_are_skipped(tmp_path: Path) -> None:
    fake_proc(tmp_path, 200, ["colab-dashboard"])
    (tmp_path / "201").mkdir()  # exited between pgrep and the read: no cmdline
    fake_proc(tmp_path, 202, [])  # zombie / kernel thread: empty cmdline
    assert gui_pids(tmp_path, "200 201 202 999 abc -1 1;echo") == ["200"]
    assert gui_pids(tmp_path, "") == []


def test_run_sh_never_signals_by_name() -> None:
    """`pkill -x colab-dashboard` would also kill the MCP bridge and Blender CLI runs."""
    text = RUN_SH.read_text()
    code = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))
    assert "pkill" not in code
    assert "pgrep" not in code, "run.sh must list processes through scripts/gui-pids.sh"
    assert "scripts/gui-pids.sh" in code


def _wait(pred, timeout: float = 10.0) -> bool:
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if pred():
            return True
        time.sleep(0.05)
    return pred()


def test_run_sh_restart_stops_the_app_but_not_the_mcp_bridge_or_the_blender_cli(tmp_path: Path) -> None:
    root = tmp_path / "repo"
    (root / "scripts").mkdir(parents=True)
    shutil.copy(RUN_SH, root / "run.sh")
    shutil.copy(GUI_PIDS, root / "scripts" / "gui-pids.sh")
    release = root / "src-tauri" / "target" / "release"
    release.mkdir(parents=True)
    marker = tmp_path / "launched"
    new_bin = release / "colab-dashboard"
    new_bin.write_text(f"#!/bin/sh\necho started > '{marker}'\n")
    new_bin.chmod(0o755)

    # Stand-ins whose argv has the shape of the three process kinds (their exe is python, which
    # differs from the "new build" above, so run.sh sees an older instance that must be replaced).
    sleeper = "import time\ntime.sleep(120)\n"
    blender_script = tmp_path / "blender"
    blender_script.write_text(sleeper)
    gui = subprocess.Popen([sys.executable, "-c", sleeper])
    mcp = subprocess.Popen([sys.executable, "-c", sleeper, "--mcp"])
    cli = subprocess.Popen([sys.executable, "blender", "render"], cwd=tmp_path)
    procs = [gui, mcp, cli]
    try:
        env = dict(os.environ, COLAB_DASHBOARD_CANDIDATE_PIDS=" ".join(str(p.pid) for p in procs))
        env.pop("COLAB_DASHBOARD_PROC_ROOT", None)
        res = subprocess.run(
            ["bash", str(root / "run.sh"), "--no-build"], env=env, capture_output=True, text=True, timeout=60
        )
        assert res.returncode == 0, res.stderr
        assert "Stopping older running Colab Dashboard instance" in res.stdout
        assert marker.read_text().strip() == "started"
        assert _wait(lambda: gui.poll() is not None), "the desktop app instance must be stopped"
        assert gui.returncode == -signal.SIGTERM, "a clean TERM, not a forced kill"
        assert mcp.poll() is None, "the MCP stdio bridge must keep running"
        assert cli.poll() is None, "a running Blender CLI command must keep running"
    finally:
        for p in procs:
            if p.poll() is None:
                p.kill()
            p.wait(10)


def test_run_sh_does_not_restart_for_a_bridge_alone(tmp_path: Path) -> None:
    """Only an MCP bridge of an older build is running: nothing is stopped, the app just starts."""
    root = tmp_path / "repo"
    (root / "scripts").mkdir(parents=True)
    shutil.copy(RUN_SH, root / "run.sh")
    shutil.copy(GUI_PIDS, root / "scripts" / "gui-pids.sh")
    release = root / "src-tauri" / "target" / "release"
    release.mkdir(parents=True)
    new_bin = release / "colab-dashboard"
    new_bin.write_text("#!/bin/sh\nexit 0\n")
    new_bin.chmod(0o755)
    mcp = subprocess.Popen([sys.executable, "-c", "import time\ntime.sleep(120)\n", "--mcp"])
    try:
        env = dict(os.environ, COLAB_DASHBOARD_CANDIDATE_PIDS=str(mcp.pid))
        res = subprocess.run(
            ["bash", str(root / "run.sh"), "--no-build"], env=env, capture_output=True, text=True, timeout=60
        )
        assert res.returncode == 0, res.stderr
        assert "Stopping older" not in res.stdout
        assert mcp.poll() is None
    finally:
        mcp.kill()
        mcp.wait(10)
