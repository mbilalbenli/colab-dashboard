"""Tier 0: Harness self-tests and baseline sanity checks (must pass 100% on baseline)."""

from __future__ import annotations

import os
import subprocess
import time
from pathlib import Path
from typing import Any, Callable, Dict

import httpx
import pytest

from harness.launcher import (
    cleanup_lingering_pids,
    find_lingering_pids,
    resolve_dashboard_binary,
    run_mcp_stdio,
)
from harness.state_bus import ShimStateBus


@pytest.mark.tier0
def test_t0_01_isolated_env_leaves_user_config_untouched(
    start_dashboard: Callable[..., Any],
    shim_bus: ShimStateBus,
) -> None:
    """Verify launching colab-dashboard under isolated env never touches real user ~/.config/colab-dashboard/."""
    real_cfg_dir = Path.home() / ".config" / "colab-dashboard"
    before_snapshot: Dict[str, float] = {}
    if real_cfg_dir.is_dir():
        for p in real_cfg_dir.rglob("*"):
            before_snapshot[str(p)] = p.stat().st_mtime

    dash = start_dashboard()
    resp = httpx.get(f"{dash.api_base}/health", timeout=3.0)
    assert resp.status_code == 200
    assert resp.json()["status"] == "ok"

    # Also verify DBUS_SESSION_BUS_ADDRESS was scrubbed from the isolated env
    assert "DBUS_SESSION_BUS_ADDRESS" not in dash.env

    # Verify shim intercepted startup `colab usage` without hitting real user CLI
    deadline = time.monotonic() + 5.0
    calls = []
    while time.monotonic() < deadline:
        calls = shim_bus.read_logs()
        if any(c.get("tool") == "colab" and c.get("subcmd") == "usage" for c in calls):
            break
        time.sleep(0.1)
    assert any(c.get("tool") == "colab" and c.get("subcmd") == "usage" for c in calls)

    after_snapshot: Dict[str, float] = {}
    if real_cfg_dir.is_dir():
        for p in real_cfg_dir.rglob("*"):
            after_snapshot[str(p)] = p.stat().st_mtime
    assert before_snapshot == after_snapshot


@pytest.mark.tier0
def test_t0_02_xvfb_launch_health_and_services_status(
    start_dashboard: Callable[..., Any],
) -> None:
    """Verify real compiled binary launches under xvfb-run and serves /health and /v1/services/status."""
    dash = start_dashboard()
    r_health = httpx.get(f"{dash.api_base}/health", timeout=3.0)
    assert r_health.status_code == 200
    health = r_health.json()
    assert health["status"] == "ok"
    assert set(health["services"].keys()) == {"qwen_vl", "flux", "tts_tr", "video", "blender"}

    r_status = httpx.get(f"{dash.api_base}/v1/services/status", timeout=3.0)
    assert r_status.status_code == 200
    services = r_status.json()["services"]
    for sid in ("qwen_vl", "flux", "tts_tr", "video", "blender"):
        assert services[sid]["status"] == "sleeping"


@pytest.mark.tier0
def test_t0_03_gateway_v1_models_and_mcp_http_endpoints(
    start_dashboard: Callable[..., Any],
) -> None:
    """Verify /v1/models and dedicated MCP HTTP /mcp listener work on ephemeral ports."""
    dash = start_dashboard()
    r_models = httpx.get(f"{dash.api_base}/v1/models", timeout=3.0)
    assert r_models.status_code == 200
    models = r_models.json()["data"]
    assert len(models) >= 3

    r_mcp_info = httpx.get(dash.mcp_url, timeout=3.0)
    assert r_mcp_info.status_code == 200
    info = r_mcp_info.json()
    assert info["name"] == "colab-dashboard"
    assert info["tools_count"] == 11

    tools_list = dash.mcp_rpc("tools/list")
    tool_names = {t["name"] for t in tools_list["result"]["tools"]}
    assert "colab_status" in tool_names
    assert "colab_chat" in tool_names
    assert "colab_generate_video" in tool_names
    assert len(tool_names) == 11


@pytest.mark.tier0
def test_t0_04_mcp_stdio_bridge_initialize_and_tools_list(
    start_dashboard: Callable[..., Any],
) -> None:
    """Verify `colab-dashboard --mcp` stdio bridge connects to live isolated config and speaks JSON-RPC."""
    dash = start_dashboard()
    responses = run_mcp_stdio(
        env=dash.env,
        messages=[
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-03-26"},
            },
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "colab_status", "arguments": {"refresh_usage": False}},
            },
        ],
    )
    assert len(responses) == 3
    assert responses[0]["id"] == 1
    assert responses[0]["result"]["protocolVersion"] == "2025-03-26"
    assert responses[1]["id"] == 2
    assert len(responses[1]["result"]["tools"]) == 11
    assert responses[2]["id"] == 3
    assert responses[2]["result"].get("isError") is not True


@pytest.mark.tier0
def test_t0_05_real_worker_runner_without_colab_workers_pycache(
    repo_root: Path,
    start_worker: Callable[..., Any],
) -> None:
    """Verify real worker scripts run under uvicorn with ML doubles without writing colab-workers/__pycache__."""
    workers_dir = repo_root / "colab-workers"
    pycache = workers_dir / "__pycache__"
    before_pyc = (
        {p.name: p.stat().st_mtime for p in pycache.iterdir()} if pycache.is_dir() else {}
    )

    wp = start_worker("qwen_vl", extra_args=["--lazy"])
    r = httpx.get(f"{wp.base_url}/health", timeout=3.0)
    assert r.status_code == 200
    assert r.json()["service"] == "qwen_vl"

    after_pyc = (
        {p.name: p.stat().st_mtime for p in pycache.iterdir()} if pycache.is_dir() else {}
    )
    assert after_pyc == before_pyc, "worker_runner must not write any new .pyc into colab-workers/__pycache__"


@pytest.mark.tier0
def test_t0_06_colab_ssh_shims_and_pgid_cleanup(
    isolated_env: Dict[str, str],
    shim_bus: ShimStateBus,
    ephemeral_ports: Dict[str, int],
    start_worker: Callable[..., Any],
) -> None:
    """Verify colab & ssh shims log calls, forward TCP to real worker, and leave zero lingering PIDs."""
    wp = start_worker("qwen_vl", extra_args=["--lazy"])
    local_port = ephemeral_ports["qwen_local_port"]
    shim_bus.set_tunnel_target(local_port=local_port, target_port=wp.port, mode="forward")

    # Verify colab version & usage shims
    out_ver = subprocess.check_output(
        ["colab", "version"], env=isolated_env, text=True, timeout=5.0
    )
    assert "0.8.0" in out_ver

    # Start ssh tunnel shim in its own process group and forward HTTP /health through it
    with subprocess.Popen(
        [
            "ssh",
            "-N",
            "-L",
            f"127.0.0.1:{local_port}:127.0.0.1:8000",
            "-o",
            "ProxyCommand=colab ssh --proxy-mode -s colabdash-qwen_vl",
            "root@colab-runtime",
        ],
        env=isolated_env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        start_new_session=True,
    ) as ssh_proc:
        try:
            deadline = time.monotonic() + 5.0
            forwarded_ok = False
            while time.monotonic() < deadline:
                try:
                    r = httpx.get(f"http://127.0.0.1:{local_port}/health", timeout=1.0)
                    if r.status_code == 200 and r.json()["service"] == "qwen_vl":
                        forwarded_ok = True
                        break
                except Exception:
                    time.sleep(0.05)
            assert forwarded_ok, "ssh shim did not forward TCP to local worker"
        finally:
            try:
                pgid = os.getpgid(ssh_proc.pid)
                os.killpg(pgid, 9)
            finally:
                try:
                    ssh_proc.wait(timeout=3.0)
                finally:
                    if ssh_proc.stderr is not None:
                        ssh_proc.stderr.close()

    marker = isolated_env["COLAB_E2E_SANDBOX_MARKER"]
    assert find_lingering_pids(marker) == []
    cleanup_lingering_pids(marker)

    logs = shim_bus.read_logs()
    ssh_logs = [c for c in logs if c.get("tool") == "ssh"]
    assert len(ssh_logs) == 1
    assert ssh_logs[0]["proxy_command"] == "colab ssh --proxy-mode -s colabdash-qwen_vl"


@pytest.mark.tier0
def test_t0_bytecode_disabled_for_all_spawned_interpreters(
    isolated_env: Dict[str, str],
) -> None:
    """The suite exports PYTHONDONTWRITEBYTECODE so no child can write colab-workers/__pycache__."""
    import os

    assert os.environ.get("PYTHONDONTWRITEBYTECODE") == "1"
    assert isolated_env.get("PYTHONDONTWRITEBYTECODE") == "1"
