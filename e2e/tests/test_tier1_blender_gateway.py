"""Tier 1: the Blender gateway + lifecycle against the REAL app, the REAL `blender_server.py` and
a fake `blender` binary (COLAB_BLENDER_TEST_MODE=1), with the `colab` shim standing in for the VM
filesystem (E2E_REMOTE_ROOT). The app's worker token reaches the worker only through
`colab upload`; there is no auth bypass anywhere.

Each scenario is much longer than the suite's global 45 s limit (F61): `@pytest.mark.timeout(180)`.
"""

from __future__ import annotations

import json
import os
import re
import stat
import time
from pathlib import Path
from typing import Any, Dict, List

import httpx
import pytest

from harness.blender_cli import Gateway, blender_api_key, mutate_scene, rescue_dir, rescue_files, wait_for
from harness.blender_vm import audit_has_remote
from harness.state_bus import find_worker_launch_calls

pytestmark = [pytest.mark.tier1, pytest.mark.timeout(180)]

FAST_WATCHDOG = {"COLAB_WATCHDOG_TICK_SECS": "1"}


def _audit_text(calls: List[Dict[str, Any]]) -> str:
    return json.dumps(calls, ensure_ascii=False)


@pytest.fixture
def booted(start_blender_app, blender_vm):
    """(dashboard, gateway) with Blender Running on the fake VM."""
    blender_vm.start_worker()
    dp = start_blender_app(extra_env=FAST_WATCHDOG)
    gw = Gateway(dp)
    gw.boot()
    return dp, gw


def test_t1_blender_01_five_services_listed_and_gateway_starts_the_vm(start_blender_app, blender_vm, shim_bus):
    """/health and /v1/services/status carry all five services. /start boots the worker."""
    blender_vm.start_worker()
    dp = start_blender_app(extra_env=FAST_WATCHDOG)
    health = httpx.get(f"{dp.api_base}/health", timeout=5).json()
    assert set(health["services"]) == {"qwen_vl", "flux", "tts_tr", "video", "blender"}
    assert health["services"]["blender"]["status"] == "sleeping"

    gw = Gateway(dp)
    st = gw.status()
    assert st["api_version"] == 1 and st["status"] == "sleeping"
    assert st["requested_gpu"] == "L4"

    r = gw.start()
    assert r.status_code == 202 and r.json()["started"] is True
    meta_status = gw.boot()
    assert meta_status["status"] == "running" and meta_status["tunnel_connected"] is True
    meta = meta_status["blender_meta"]
    assert meta["blender_version"].startswith("5.2")
    assert meta["drive_mounted"] is True

    health = httpx.get(f"{dp.api_base}/health", timeout=5).json()
    assert health["services"]["blender"]["status"] == "running"
    for other in ("qwen_vl", "flux", "tts_tr", "video"):
        assert health["services"][other]["status"] == "sleeping"

    # A second start while Running is a no-op answered with 200.
    again = gw.start()
    assert again.status_code == 200 and again.json()["started"] is False

    calls = shim_bus.read_logs()
    assert [c["argv"][0] for c in calls if c.get("subcmd") == "new"] == ["new"]
    # The worker script and its launch come through the shim; the token does not.
    assert audit_has_remote(calls, "upload", "/content/blender_server.py")
    launches = find_worker_launch_calls(calls, "blender_server.py")
    assert launches, "worker launch exec missing from the audit"
    launch_text = "\n".join(str(c.get("effective_cmd") or c.get("stdin") or "") for c in launches)
    assert "--token-file /run/colab-blender/token" in launch_text
    assert "--token-upload /run/colab-blender/token.upload" in launch_text
    assert "bwt-" not in _audit_text(calls)
    assert audit_has_remote(calls, "upload", "/run/colab-blender/token.upload"), "token must travel by `colab upload`"


def test_t1_blender_02_token_reaches_the_worker_only_by_upload_and_is_private(booted, blender_vm, shim_bus):
    dp, gw = booted
    worker = f"http://127.0.0.1:{blender_vm.port}"
    # /health is open (the app polls it before it holds a token); everything under /v1/blender is not.
    assert httpx.get(f"{worker}/health", timeout=5).status_code == 200
    assert httpx.get(f"{worker}/v1/blender/scene", timeout=5).status_code == 401
    assert httpx.get(f"{worker}/v1/blender/scene", headers={"Authorization": "Bearer bwt-" + "0" * 64}, timeout=5).status_code == 401
    # The gateway's own key is not a worker token either.
    assert httpx.get(f"{worker}/v1/blender/scene", headers={"Authorization": f"Bearer {gw.key}"}, timeout=5).status_code == 401

    token_file = blender_vm.token_dir / "token"
    assert token_file.is_file()
    assert stat.S_IMODE(token_file.stat().st_mode) == 0o600, "the worker must tighten the uploaded 0644 token file"
    assert not blender_vm.token_upload.exists(), "the upload file is consumed"
    token = token_file.read_text(encoding="utf-8").strip()
    assert re.fullmatch(r"bwt-[0-9a-f]{64}", token)

    # The token shows up in neither the shim audit nor the app log; neither does the gateway key.
    logs = _audit_text(shim_bus.read_logs())
    app_log = dp.stdout_log.read_text(encoding="utf-8", errors="replace")
    for secret in (token, gw.key):
        assert secret not in logs
        assert secret not in app_log
    # The gateway key lives in its own 0600 file, not in config.json.
    key_file = Path(dp.env["XDG_CONFIG_HOME"]) / "colab-dashboard" / "blender_api_key"
    assert stat.S_IMODE(key_file.stat().st_mode) == 0o600
    assert gw.key not in dp.config_path.read_text(encoding="utf-8")


def test_t1_blender_03_gateway_rejects_missing_wrong_key_browsers_and_foreign_hosts(booted):
    dp, gw = booted
    base = gw.base
    assert httpx.get(f"{base}/status", timeout=5).status_code == 401
    assert httpx.get(f"{base}/status", headers={"Authorization": "Bearer sk-colab-nope"}, timeout=5).status_code == 401
    # (The Blender key is a separate secret: it is not the OpenAI/Anthropic api_key.)
    # Any Origin is refused even with the right key (a web page must not drive code execution).
    r = httpx.get(f"{base}/status", headers={**gw.headers(), "Origin": "http://evil.example"}, timeout=5)
    assert r.status_code == 403
    assert r.json()["error"]["code"] == "origin_forbidden"
    assert "access-control-allow-origin" not in {k.lower() for k in r.headers}
    pre = httpx.options(
        f"{base}/jobs",
        headers={"Origin": "http://evil.example", "Access-Control-Request-Method": "POST"},
        timeout=5,
    )
    assert pre.status_code in (401, 403)
    assert "access-control-allow-origin" not in {k.lower() for k in pre.headers}
    # DNS-rebinding style Host header.
    r = httpx.get(f"{base}/status", headers={**gw.headers(), "Host": "evil.example"}, timeout=5)
    assert r.status_code == 403
    assert r.json()["error"]["code"] == "host_forbidden"
    # Unknown routes answer in the gateway's error shape.
    r = gw.request("GET", "/does-not-exist")
    assert r.status_code == 404 and r.json()["error"]["code"] == "not_found"


def test_t1_blender_04_jobs_files_and_artifacts_through_the_gateway(booted, blender_vm, tmp_path):
    dp, gw = booted
    job = mutate_scene(gw)
    assert job["result"]["value"]["objects"] >= 1

    prev = gw.job("preview", {"res": [64, 64], "samples": 4})
    assert prev["status"] == "succeeded"
    art = prev["artifact"]
    assert art["size"] > 0 and art["path"].startswith("outputs/")
    r = gw.request("GET", f"/files/{art['path']}", params={"root": art.get("root", "workspace")})
    assert r.status_code == 200 and r.content[:8] == b"\x89PNG\r\n\x1a\n"

    exp = gw.job("export", {"format": "glb"})
    assert exp["status"] == "succeeded" and exp["artifact"]["path"].endswith(".glb")

    # Upload through the gateway, then read it back; hidden/escaping names are refused.
    put = httpx.put(
        f"{gw.base}/files/notes/hello.txt",
        params={"root": "workspace"},
        content=b"hello blender",
        headers={"Authorization": f"Bearer {gw.key}", "Content-Type": "application/octet-stream"},
        timeout=30,
    )
    assert put.status_code == 200, put.text
    got = gw.request("GET", "/files/notes/hello.txt", params={"root": "workspace"})
    assert got.status_code == 200 and got.content == b"hello blender"
    for bad in ("../escape.txt", ".hidden"):
        r = httpx.put(
            f"{gw.base}/files/{bad}",
            params={"root": "workspace"},
            content=b"x",
            headers={"Authorization": f"Bearer {gw.key}", "Content-Type": "application/octet-stream"},
            timeout=30,
        )
        assert r.status_code in (400, 403, 404), (bad, r.status_code, r.text)
    assert not (blender_vm.content / "escape.txt").exists()


def test_t1_blender_05_stop_without_force_refuses_a_dirty_scene_and_force_rescues_exactly_once(booted, blender_vm, shim_bus):
    dp, gw = booted
    mutate_scene(gw)
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("dirty_scene") is True, what="dirty scene in status")

    r = gw.stop(force=False)
    assert r.status_code == 409
    err = r.json()["error"]
    assert err["code"] == "dirty_scene_unsaved"
    assert r.json()["dirty_scene"] is True
    assert gw.status()["status"] == "running", "a refused stop must leave the VM alone"
    assert not [c for c in shim_bus.read_logs() if c.get("subcmd") == "stop"]
    assert rescue_files(dp) == []

    shim_bus.clear_logs()
    r = gw.stop(force=True)
    assert r.status_code == 200, r.text
    body = r.json()
    assert body["stopped"] is True and not body.get("rescue_error")
    rescue = Path(body["rescue_path"])
    assert rescue.is_file() and rescue.parent == rescue_dir(dp)
    assert stat.S_IMODE(rescue.stat().st_mode) == 0o600
    assert rescue_files(dp) == [rescue], "pre_stop must run exactly once for one stop"
    assert re.fullmatch(r"\d{8}T\d{9}Z(-\d+)?\.blend", rescue.name)

    calls = shim_bus.read_logs()
    assert [c["argv"] for c in calls if c.get("subcmd") == "stop"] == [["stop", "-s", "colabdash-blender"]]
    # The tunnel was up, so the rescue went through the worker's HTTP API: no CLI download.
    assert not [c for c in calls if c.get("subcmd") == "download"]
    st = gw.status()
    assert st["status"] == "sleeping"
    assert st["last_rescue"]["path"] == str(rescue)
    # A second stop on a sleeping service never creates another rescue.
    r2 = gw.stop(force=True)
    assert len(rescue_files(dp)) == 1 and r2.status_code in (200, 409)


def test_t1_blender_06_kill_all_rescues_the_scene_before_stopping_the_vm(booted, blender_vm, shim_bus):
    dp, gw = booted
    mutate_scene(gw)
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("dirty_scene") is True, what="dirty scene")
    shim_bus.clear_logs()
    res = dp.mcp_rpc("tools/call", {"name": "colab_kill_all", "arguments": {}}, timeout=120)
    assert "error" not in res, res
    files = wait_for(lambda: rescue_files(dp), timeout=30, what="kill-all rescue file")
    assert len(files) == 1 and files[0].stat().st_size > 0
    wait_for(lambda: gw.status()["status"] == "sleeping", what="Blender stopped")
    stops = [c for c in shim_bus.read_logs() if c.get("subcmd") == "stop"]
    blender_stops = [c["argv"] for c in stops if c["argv"][-1] == "colabdash-blender"]
    assert blender_stops == [["stop", "-s", "colabdash-blender"]], "exactly one Blender stop"
    assert len(rescue_files(dp)) == 1, "one rescue per kill-all"


def test_t1_blender_07_error_with_a_dead_tunnel_stops_through_colab_download(booted, blender_vm, shim_bus):
    dp, gw = booted
    mutate_scene(gw)
    wait_for(blender_vm.autosave_exists, what="autosave on the fake VM")
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("dirty_scene") is True, what="dirty scene")
    # The worker dies behind a still-open tunnel: the watchdog marks the service Error.
    blender_vm.stop_worker()
    st = gw.wait_status("error", timeout=60)
    assert st["status"] == "error"

    shim_bus.clear_logs()
    r = gw.stop(force=True)
    assert r.status_code == 200, r.text
    body = r.json()
    assert not body.get("rescue_error"), body
    rescue = Path(body["rescue_path"])
    assert rescue.is_file() and stat.S_IMODE(rescue.stat().st_mode) == 0o600
    calls = shim_bus.read_logs()
    downloads = [c for c in calls if c.get("subcmd") == "download"]
    assert downloads, "no tunnel: the rescue must use `colab exec` + `colab download`"
    assert any("/content/blender_rescue_" in " ".join(c["argv"]) for c in downloads)
    assert any("CBP_RESCUE" in str(c.get("stdin")) for c in calls if c.get("subcmd") == "exec")
    # The copy is byte-identical to the VM's autosave.
    autosave = blender_vm.workspace / ".autosave.blend"
    prev = blender_vm.workspace / ".autosave.prev.blend"
    source = autosave if autosave.is_file() else prev
    assert rescue.read_bytes() == source.read_bytes()


def test_t1_blender_08_busy_render_keeps_the_vm_alive_past_the_idle_timeout(start_blender_app, blender_vm):
    blender_vm.start_worker()
    blender_vm.set_control(render_secs=100)
    dp = start_blender_app(
        config_overrides={"services": {"blender": {"idle_timeout_minutes": 1}}},
        extra_env=FAST_WATCHDOG,
    )
    gw = Gateway(dp)
    gw.boot()
    r = gw.request("POST", "/jobs", json_body={"type": "render", "params": {"res": [32, 32], "samples": 1}, "wait_secs": 0})
    assert r.status_code in (200, 202), r.text
    job_id = r.json()["job_id"]
    wait_for(lambda: (gw.status().get("blender_meta") or {}).get("busy") is True, what="busy flag")
    # Past 60 s of no requests the watchdog would stop an idle VM; a running job must keep it.
    time.sleep(70)
    st = gw.status()
    assert st["status"] == "running", st
    assert (st["blender_meta"] or {}).get("busy") is True
    cancelled = gw.request("DELETE", f"/jobs/{job_id}")
    assert cancelled.status_code in (200, 202), cancelled.text


def test_t1_blender_09_blender_builds_are_not_inference_models(start_blender_app, blender_vm):
    dp = start_blender_app()
    for path in ("/v1/models", "/openai/v1/models", "/anthropic/v1/models"):
        headers = {"anthropic-version": "2023-06-01"} if "anthropic" in path else {}
        r = httpx.get(f"{dp.api_base}{path}", headers=headers, timeout=5)
        assert r.status_code == 200, (path, r.text)
        ids = [m.get("id", "") for m in r.json()["data"]]
        assert ids and not [i for i in ids if i.startswith("blender")], (path, ids)
    # The MCP catalog (a management surface) still lists the two Blender builds.
    res = dp.mcp_rpc("tools/call", {"name": "colab_list_models", "arguments": {}})
    text = res["result"]["content"][0]["text"]
    assert "blender-5.2-lts" in text and "blender-4.5-lts" in text


def test_t1_blender_10_token_upload_failure_is_a_classified_error_and_leaves_no_token_behind(
    start_blender_app, blender_vm, shim_bus
):
    blender_vm.start_worker()
    shim_bus.update({"upload_fail_remote": ["token.upload"]})
    dp = start_blender_app(extra_env=FAST_WATCHDOG)
    gw = Gateway(dp)
    assert gw.start().status_code in (200, 202)
    st = gw.wait_status("error", timeout=90)
    assert st["error_code"] == "WORKER_TOKEN_DELIVERY_FAILED", st
    assert st["error_message"].startswith("Worker token delivery failed")
    assert "bwt-" not in json.dumps(st)
    staging = Path(dp.env["XDG_CACHE_HOME"]) / "colab-dashboard" / "blender-token"
    assert not list(staging.glob("token-*")), "the staged token file must be removed whatever the outcome"
    assert not (blender_vm.token_dir / "token").exists()
