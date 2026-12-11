"""Tier 2: the `colab-dashboard blender ...` CLI (the binary the `colab-blender` shim execs)
against the real app, the real worker and a fake `blender` binary.

Each scenario runs for tens of seconds, far above the suite's global 45 s limit (F61):
`@pytest.mark.timeout(180)`.
"""

from __future__ import annotations

import json
import re
import stat
import subprocess
import time
from pathlib import Path
from typing import Any, Dict, List

import httpx
import pytest

from harness.blender_cli import (
    Gateway,
    json_out,
    mutate_scene,
    rescue_files,
    run_cli,
    sigint,
    spawn_cli,
    wait_for,
)
from harness.blender_vm import audit_has_remote
from harness.state_bus import find_worker_launch_calls

pytestmark = [pytest.mark.tier2, pytest.mark.timeout(180)]

FAST_WATCHDOG = {"COLAB_WATCHDOG_TICK_SECS": "1"}
PNG = b"\x89PNG\r\n\x1a\n"


def _boot(dp) -> Gateway:
    gw = Gateway(dp)
    gw.boot()
    return gw


def _status(dp) -> Dict[str, Any]:
    r = run_cli(dp, "status", "--json")
    assert r.returncode == 0, r.stderr
    return json_out(r)


@pytest.fixture
def app(start_blender_app, blender_vm):
    blender_vm.start_worker()
    return start_blender_app(extra_env=FAST_WATCHDOG)


@pytest.fixture
def booted(app):
    _boot(app)
    return app


def test_t2_blender_01_cli_modeling_flow_start_exec_preview_export_batch_stop(app, blender_vm, shim_bus, tmp_path):
    """The full agent loop: start, exec, preview -o, export glb, save, batch to Drive, stop."""
    dp = app
    st = run_cli(dp, "status", "--json")
    assert st.returncode == 0 and json_out(st)["status"] == "sleeping"

    # `--no-wait` + status polling: the default wait is covered by test 02.
    r = run_cli(dp, "start", "--no-wait")
    assert r.returncode == 0, r.stderr
    wait_for(lambda: _status(dp)["status"] == "running", timeout=90, what="Blender running")
    wait_for(lambda: _status(dp).get("blender_meta"), what="worker details")

    ex = run_cli(dp, "exec", "import bpy\nbpy.ops.mesh.primitive_cube_add()\nRESULT = {'n': len(bpy.data.objects)}")
    assert ex.returncode == 0, ex.stderr
    assert json.loads(ex.stdout)["n"] >= 1
    assert re.search(r"^job [0-9a-f-]{36}$", ex.stderr, re.M), "every job prints its id on stderr"

    # ARGS go in, RESULT comes out; a Python error is exit 1 with the traceback on stderr.
    ex2 = run_cli(dp, "exec", "RESULT = ARGS['x'] * 2", "--args", '{"x": 21}')
    assert ex2.returncode == 0 and json.loads(ex2.stdout) == 42
    bad = run_cli(dp, "exec", "raise ValueError('boom')")
    assert bad.returncode == 1 and "boom" in bad.stderr

    png = tmp_path / "preview.png"
    pv = run_cli(dp, "preview", "-o", str(png), "--res", "64x64", "--samples", "4")
    assert pv.returncode == 0, pv.stderr
    assert png.read_bytes()[:8] == PNG
    assert "saved" in pv.stdout

    glb = tmp_path / "model.glb"
    ep = run_cli(dp, "export", "-o", str(glb))
    assert ep.returncode == 0, ep.stderr
    assert glb.stat().st_size > 0

    sv = run_cli(dp, "save", "drive:scenes/flow.blend")
    assert sv.returncode == 0, sv.stderr
    assert (blender_vm.drive / "scenes" / "flow.blend").is_file()

    b = run_cli(
        dp, "batch", "--blend", "drive:scenes/flow.blend", "--out", "drive:renders",
        "--frames", "1-3", "--samples", "4", "--res", "64x64", "--json", timeout=120,
    )
    assert b.returncode == 0, b.stderr
    job = json_out(b)
    assert job["status"] == "succeeded" and job["result"]["frames_written"] == 3 and job["result"]["missing"] == []
    frames = sorted(p.name for p in (blender_vm.drive / "renders").glob("frame_*.png"))
    assert frames == ["frame_0001.png", "frame_0002.png", "frame_0003.png"]
    assert all((blender_vm.drive / "renders" / f).read_bytes()[:8] == PNG for f in frames)

    # Re-running resumes: nothing is rendered again (valid frames are kept).
    again = run_cli(
        dp, "batch", "--blend", "drive:scenes/flow.blend", "--out", "drive:renders",
        "--frames", "1-3", "--samples", "4", "--res", "64x64", "--json", timeout=120,
    )
    assert again.returncode == 0, again.stderr

    # The scene is dirty and not yet on Drive: a non-interactive stop warns, rescues, then stops.
    run_cli(dp, "exec", "import bpy\nbpy.ops.mesh.primitive_cube_add()")
    shim_bus.clear_logs()
    stop = run_cli(dp, "stop", timeout=240)
    assert stop.returncode == 0, stop.stderr
    assert "unsaved changes" in stop.stderr and "rescue copy saved:" in stop.stderr
    files = rescue_files(dp)
    assert len(files) == 1 and stat.S_IMODE(files[0].stat().st_mode) == 0o600
    assert _status(dp)["status"] == "sleeping"
    assert [c["argv"] for c in shim_bus.read_logs() if c.get("subcmd") == "stop"] == [["stop", "-s", "colabdash-blender"]]


def test_t2_blender_02_cli_start_waits_until_running(app):
    r = run_cli(app, "start", "--wait", "90", timeout=120)
    assert r.returncode == 0, r.stderr
    assert "running on" in r.stdout
    assert _status(app)["status"] == "running"


def test_t2_blender_03_exit_codes_for_app_down_missing_key_not_ready_and_usage(app, tmp_path):
    dp = app
    # Not started: jobs are exit 6 (service not ready), not a crash.
    r = run_cli(dp, "exec", "RESULT = 1")
    assert r.returncode == 6, (r.returncode, r.stderr)
    # A wrong key is exit 3, nothing is sent anywhere else.
    keyfile = tmp_path / "key"
    keyfile.write_text("sk-colab-wrong\n")
    keyfile.chmod(0o600)
    r = run_cli(dp, "status", "--api-key-file", str(keyfile))
    assert r.returncode == 3, (r.returncode, r.stderr)
    # Usage errors are exit 2.
    r = run_cli(dp, "preview")
    assert r.returncode == 2
    r = run_cli(dp, "no-such-command")
    assert r.returncode == 2
    # App not running -> exit 5.
    dp.stop()
    r = run_cli(dp, "status")
    assert r.returncode == 5, (r.returncode, r.stderr)


def _submit_long_render(gw: Gateway) -> str:
    r = gw.request("POST", "/jobs", json_body={"type": "render", "params": {"res": [32, 32], "samples": 1}, "wait_secs": 0})
    assert r.status_code in (200, 202), r.text
    return r.json()["job_id"]


def test_t2_blender_04_ctrl_c_cancels_the_followed_job(booted, blender_vm):
    dp = booted
    gw = Gateway(dp)
    blender_vm.set_control(render_secs=60)
    job_id = _submit_long_render(gw)
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("busy") is True, timeout=30, what="render running")
    proc = spawn_cli(dp, "job", job_id, "--wait", "100")
    try:
        time.sleep(2)
        sigint(proc)
        out, err = proc.communicate(timeout=60)
    finally:
        if proc.poll() is None:
            proc.kill()
    assert proc.returncode == 130, (proc.returncode, err)
    assert "cancel requested" in err
    # The worker really cancels it (SIGINT to Blender) and is usable again.
    final = wait_for(
        lambda: (lambda j: j if j["status"] in ("cancelled", "failed", "succeeded") else None)(gw.request("GET", f"/jobs/{job_id}").json()),
        timeout=60,
        what="job end after cancel",
    )
    assert final["status"] == "cancelled", final
    blender_vm.set_control()
    ok = run_cli(dp, "exec", "RESULT = 7")
    assert ok.returncode == 0 and json.loads(ok.stdout) == 7


def test_t2_blender_04b_ctrl_c_during_the_first_long_poll_still_cancels_the_job(booted, blender_vm):
    dp = booted
    gw = Gateway(dp)
    blender_vm.set_control(render_secs=60)
    proc = spawn_cli(dp, "render", "-o", str(Path(dp.sandbox_dir) / "never.png"), "--res", "32x32", "--samples", "1")
    try:
        wait_for(lambda: (gw.status().get("blender_meta") or {}).get("busy") is True, timeout=30, what="render running")
        sigint(proc)
        proc.communicate(timeout=60)
    finally:
        if proc.poll() is None:
            proc.kill()
    assert proc.returncode == 130
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("busy") is False, timeout=40, what="render cancelled")


def test_t2_blender_05_vm_loss_while_following_a_job_is_exit_8(start_blender_app, blender_vm, shim_bus):
    blender_vm.start_worker()
    dp = start_blender_app()  # default watchdog tick: the VM loss is first seen as 502s, as on Colab
    gw = Gateway(dp)
    gw.boot()
    mutate_scene(gw)
    blender_vm.set_control(render_secs=120)
    job_id = _submit_long_render(gw)
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("busy") is True, timeout=30, what="render running")
    proc = spawn_cli(dp, "job", job_id, "--wait", "100")
    try:
        time.sleep(2)
        blender_vm.kill_vm()  # preemption: worker gone, /content (autosave included) wiped
        out, err = proc.communicate(timeout=120)
    finally:
        if proc.poll() is None:
            proc.kill()
    assert proc.returncode == 8, (proc.returncode, err)

    # A replacement VM is a new instance: the old job id is simply gone (still exit 8).
    blender_vm.start_worker()
    gw.wait_status("error", "sleeping", "running", timeout=30)
    stop = gw.stop(force=True)
    assert stop.status_code in (200, 409, 502), stop.text
    r = run_cli(dp, "start", "--no-wait")
    assert r.returncode == 0, r.stderr
    wait_for(lambda: _status(dp)["status"] == "running", timeout=90, what="Blender running on the new VM")
    lost = run_cli(dp, "job", job_id)
    assert lost.returncode == 8, (lost.returncode, lost.stderr)


def test_t2_blender_06_restart_the_app_then_start_reattaches_without_relaunching(start_blender_app, blender_vm, shim_bus):
    blender_vm.start_worker()
    dp1 = start_blender_app(extra_env=FAST_WATCHDOG)
    gw1 = _boot(dp1)
    mutate_scene(gw1)
    before = blender_vm.health()
    old_token = (blender_vm.token_dir / "token").read_text()
    assert dp1.stop() == []
    # The VM (session + worker) outlives the app.
    assert blender_vm.worker is not None and blender_vm.worker.proc.poll() is None

    shim_bus.clear_logs()
    dp2 = start_blender_app(extra_env=FAST_WATCHDOG)
    gw2 = Gateway(dp2)
    # The live VM is noticed at launch and reported as an orphan until `start` reattaches to it.
    orphan = gw2.wait_status("error", timeout=45)
    assert orphan["status"] == "error" and "Orphaned" in orphan["error_message"]
    gw2.boot()
    calls = shim_bus.read_logs()
    assert not find_worker_launch_calls(calls, "blender_server.py"), "reattach must not relaunch the worker"
    assert not audit_has_remote(calls, "upload", "/content/blender_server.py"), "reattach must not re-upload the worker"
    assert not [c for c in calls if c.get("subcmd") == "new"], "reattach must not create a session"
    assert audit_has_remote(calls, "upload", "/run/colab-blender/token.upload"), "a new token is uploaded on reattach"
    new_token = (blender_vm.token_dir / "token").read_text()
    assert new_token != old_token and re.fullmatch(r"bwt-[0-9a-f]{64}", new_token)
    assert not _status(dp2)["blender_meta"].get("restored_from"), "a reattach keeps the scene; nothing is restored"
    # Same worker instance, same scene.
    assert blender_vm.health()["instance_id"] == before["instance_id"]
    job = run_cli(dp2, "exec", "import bpy\nRESULT = len(bpy.data.objects)")
    assert job.returncode == 0 and json.loads(job.stdout) >= 4
    # The old app's token no longer opens the worker.
    r = httpx.get(f"http://127.0.0.1:{blender_vm.port}/v1/blender/scene", headers={"Authorization": f"Bearer {old_token}"}, timeout=5)
    assert r.status_code == 401


def test_t2_blender_07_gpu_mismatch_is_refused_and_leaves_the_vm_running(start_blender_app, blender_vm, shim_bus):
    blender_vm.start_worker()
    # A live T4 VM exists while the service asks for an L4 and has no retry GPU.
    shim_bus.update({"sessions": [{"name": "colabdash-blender", "endpoint": "m-s-colabdash-blender", "hardware": "T4", "shape": "Standard", "variant": "GPU"}]})
    dp = start_blender_app(
        config_overrides={"services": {"blender": {"gpu": "L4", "retry_gpus": []}}},
        extra_env=FAST_WATCHDOG,
    )
    gw = Gateway(dp)
    shim_bus.clear_logs()
    assert gw.start().status_code in (200, 202)
    st = gw.wait_status("error", timeout=60)
    assert st["error_code"] == "BLENDER_GPU_MISMATCH", st
    assert st["error_message"].startswith("Blender GPU mismatch")
    assert "left running" in st["error_message"].lower() or "running" in st["error_message"].lower()
    calls = shim_bus.read_logs()
    assert not [c for c in calls if c.get("subcmd") in ("stop", "new")], "a mismatch must not touch the live VM"
    sessions = shim_bus.read_state()["sessions"]
    assert [s["name"] for s in sessions] == ["colabdash-blender"]


def test_t2_blender_07b_start_with_another_gpu_while_running_is_refused(booted, shim_bus):
    # Live WP-F step 12: `start --gpu X` against a Running Blender on another GPU used to print
    # "running on ..." and exit 0, silently ignoring --gpu.
    live = [s for s in shim_bus.read_state()["sessions"] if s["name"] == "colabdash-blender"]
    assert live and live[0]["hardware"] == "L4", live
    shim_bus.clear_logs()
    r = run_cli(booted, "start", "--gpu", "T4")
    assert r.returncode == 6, (r.returncode, r.stdout, r.stderr)
    assert "GPU mismatch" in r.stderr and "BLENDER_GPU_MISMATCH" in r.stderr, r.stderr
    calls = shim_bus.read_logs()
    assert not [c for c in calls if c.get("subcmd") in ("stop", "new")], "a mismatch must not touch the live VM"
    # The running service is untouched and still answers.
    assert _status(booted)["status"] == "running"
    job = run_cli(booted, "exec", "RESULT = 1")
    assert job.returncode == 0, job.stderr
    # The matching GPU is still a plain "already running".
    same = run_cli(booted, "start", "--gpu", "L4")
    assert same.returncode == 0, same.stderr


def test_t2_blender_08_restore_latest_loads_the_rescue_copy_into_a_new_vm(start_blender_app, blender_vm, shim_bus):
    blender_vm.start_worker()
    dp = start_blender_app(extra_env=FAST_WATCHDOG)
    gw = _boot(dp)
    ex = run_cli(dp, "exec", "import bpy\nbpy.ops.mesh.primitive_cube_add()\nbpy.data.objects[-1].name = 'Rescued'\nRESULT = 1")
    assert ex.returncode == 0, ex.stderr
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("dirty_scene") is True, what="dirty scene")
    stop = run_cli(dp, "stop", timeout=240)
    assert stop.returncode == 0, stop.stderr
    assert len(rescue_files(dp)) == 1

    # The VM is gone for good (preemption): a brand-new instance has an empty scene.
    blender_vm.kill_vm()
    blender_vm.start_worker()
    _boot_via_cli = run_cli(dp, "start", "--no-wait")
    assert _boot_via_cli.returncode == 0
    wait_for(lambda: _status(dp)["status"] == "running", timeout=90, what="Blender running again")
    wait_for(lambda: _status(dp).get("blender_meta"), what="worker details")
    names = run_cli(dp, "exec", "import bpy\nRESULT = [o.name for o in bpy.data.objects]")
    assert "Rescued" not in json.loads(names.stdout)

    shim_bus.clear_logs()
    rs = run_cli(dp, "restore", "latest", "--json", timeout=120)
    assert rs.returncode == 0, rs.stderr
    doc = json_out(rs)
    assert doc["restore"]["file"].endswith(".blend")
    after = run_cli(dp, "exec", "import bpy\nRESULT = [o.name for o in bpy.data.objects]")
    assert "Rescued" in json.loads(after.stdout)

    # A name that does not exist is a usage error, not a crash.
    missing = run_cli(dp, "restore", "19990101T000000000Z.blend")
    assert missing.returncode == 2, (missing.returncode, missing.stderr)


def test_t2_blender_09_drive_commands_without_a_mounted_drive_are_exit_7(start_blender_app, blender_vm):
    blender_vm.drive_mounted = False
    blender_vm.start_worker()
    dp = start_blender_app(extra_env=FAST_WATCHDOG)
    _boot(dp)
    r = run_cli(dp, "batch", "--blend", "drive:nothing.blend", "--out", "drive:out", "--frames", "1", timeout=60)
    assert r.returncode == 7, (r.returncode, r.stdout, r.stderr)
    meta = _status(dp)["blender_meta"]
    assert meta["drive_mounted"] is False


def test_t2_blender_10_colab_blender_argv0_dispatch_reaches_the_gateway(booted, tmp_path):
    dp = booted
    from harness.launcher import resolve_dashboard_binary
    from harness.blender_cli import cli_env

    link = tmp_path / "colab-blender"
    link.symlink_to(resolve_dashboard_binary())
    # argv0 dispatch (what the installed shim and the deb launcher rely on).
    r = subprocess.run(
        [str(link), "status", "--json"], capture_output=True, text=True, timeout=30, env=cli_env(dp)
    )
    assert r.returncode == 0, r.stderr
    assert json.loads(r.stdout)["status"] == "running"
    # The CLI is a plain loopback client: it passes the gateway's browser guard (no Origin header).
    assert run_cli(dp, "exec", "RESULT = 1").returncode == 0


def test_t2_blender_11_a_job_longer_than_one_long_poll_window_completes(booted, blender_vm):
    """A 60 s render outlives the 55 s POST long-poll: the CLI must keep following it (exit 0)."""
    dp = booted
    blender_vm.set_control(render_secs=60)
    out = Path(dp.sandbox_dir) / "long.png"
    t0 = time.monotonic()
    r = run_cli(dp, "render", "-o", str(out), "--res", "32x32", "--samples", "1", timeout=150)
    assert r.returncode == 0, (r.returncode, r.stderr)
    assert time.monotonic() - t0 > 55, "the job must have outlived a single long-poll"
    assert out.read_bytes()[:8] == PNG
