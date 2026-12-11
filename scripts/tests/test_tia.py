"""Unit tests for scripts/tia.py Test Impact Analysis (TIA) runner."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import tia  # noqa: E402


def _cmd_by_suite(plan: tia.ImpactPlan, suite: str) -> list[tia.PlannedCommand]:
    return [c for c in plan.commands if c.suite == suite]


def test_rust_anthropic_maps_to_api_tests_and_targeted_e2e():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/src/anthropic.rs"])
    assert plan.full_suite is False
    assert plan.reason == "targeted"

    rust_cmds = _cmd_by_suite(plan, "rust")
    assert len(rust_cmds) == 1
    argv = rust_cmds[0].argv
    assert argv[:4] == ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]
    assert argv[4] == "--"
    assert set(argv[5:]) == {"anthropic::tests", "api::tests"}

    e2e_cmds = _cmd_by_suite(plan, "e2e")
    assert len(e2e_cmds) == 1
    assert "e2e/tests/test_tier1_f6_f7_routers_auth.py" in e2e_cmds[0].argv
    assert "e2e/tests/test_tier2_f6_f7_routers_auth.py" in e2e_cmds[0].argv


@pytest.mark.parametrize(
    ("module", "e2e_file"),
    [
        # Shared HTTP/MCP plumbing extracted from api.rs/anthropic.rs.
        ("gateway.rs", "e2e/tests/test_tier1_f6_f7_routers_auth.py"),
        # Child process-group lifecycle (shutdown reaping) extracted from state.rs.
        ("process.rs", "e2e/tests/test_tier1_f13_f14_resources_shutdown.py"),
    ],
)
def test_extracted_rust_modules_run_full_cargo_suite_and_their_e2e(module: str, e2e_file: str):
    plan = tia.plan_impact(REPO_ROOT, files=[f"src-tauri/src/{module}"], skip_e2e=True)
    rust_cmds = _cmd_by_suite(plan, "rust")
    assert rust_cmds[0].argv == ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]
    assert e2e_file in plan.impacted_e2e_files


def test_rust_multi_module_passes_multiple_filters_after_double_dash():
    plan = tia.plan_impact(
        REPO_ROOT,
        files=["src-tauri/src/diagnostics.rs", "src-tauri/src/mcp.rs"],
    )
    rust_cmds = _cmd_by_suite(plan, "rust")
    assert len(rust_cmds) == 1
    argv = rust_cmds[0].argv
    assert argv[:4] == ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]
    assert argv[4] == "--"
    assert set(argv[5:]) == {"api::tests", "commands::tests", "diagnostics::tests", "mcp::tests"}


def test_rust_broad_module_falls_back_to_full_cargo_test():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/src/config.rs"], skip_e2e=True)
    rust_cmds = _cmd_by_suite(plan, "rust")
    assert len(rust_cmds) == 1
    assert rust_cmds[0].argv == ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]
    assert _cmd_by_suite(plan, "e2e") == []
    assert "e2e/tests/test_tier1_f1_f3_drive_onboarding.py" in plan.impacted_e2e_files


def test_ui_component_uses_vitest_related_and_tour_triggers_sha_check():
    plan = tia.plan_impact(
        REPO_ROOT,
        files=["ui/src/components/TopBar.tsx", "ui/src/tour/tourSteps.ts"],
    )
    assert plan.full_suite is False
    ui_cmds = _cmd_by_suite(plan, "ui")
    argvs = [c.argv for c in ui_cmds]
    assert ["bunx", "tsc", "--noEmit"] in argvs
    assert ["bun", "run", "tour:sha", "--check"] in argvs
    assert [
        "bunx",
        "vitest",
        "related",
        "src/components/TopBar.tsx",
        "src/tour/tourSteps.ts",
        "--run",
    ] in argvs
    assert all(c.cwd == "ui" for c in ui_cmds)

    e2e_cmds = _cmd_by_suite(plan, "e2e")
    assert len(e2e_cmds) == 1
    assert "e2e/tests/test_tier1_f13_f14_resources_shutdown.py" in e2e_cmds[0].argv
    assert "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py" in e2e_cmds[0].argv


def test_worker_and_models_catalog_mapping():
    plan_worker = tia.plan_impact(REPO_ROOT, files=["colab-workers/qwen_vl_server.py"])
    worker_cmds = _cmd_by_suite(plan_worker, "workers")
    assert len(worker_cmds) == 1
    assert "colab-workers/tests/test_qwen_vl_server.py" in worker_cmds[0].argv
    assert "colab-workers/tests/test_drive_cache_wiring.py" in worker_cmds[0].argv
    assert worker_cmds[0].env.get("PYTHONDONTWRITEBYTECODE") == "1"

    plan_catalog = tia.plan_impact(REPO_ROOT, files=["colab-workers/models_catalog.json"])
    assert _cmd_by_suite(plan_catalog, "rust")[0].argv == [
        "cargo",
        "test",
        "--manifest-path",
        "src-tauri/Cargo.toml",
        "--",
        "config::tests",
    ]
    assert "colab-workers/tests/test_qwen_vl_server.py" in _cmd_by_suite(plan_catalog, "workers")[0].argv
    assert "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py" in _cmd_by_suite(plan_catalog, "e2e")[0].argv
    assert "e2e/tests/test_tier2_f8_f11_catalog_tour_hygiene.py" in _cmd_by_suite(plan_catalog, "e2e")[0].argv


def test_direct_e2e_and_scripts_tests_targeting():
    plan = tia.plan_impact(
        REPO_ROOT,
        files=["e2e/tests/test_tier0_harness.py", "scripts/tests/test_tia.py"],
    )
    assert plan.full_suite is False
    assert _cmd_by_suite(plan, "scripts")[0].argv[-1] == "scripts/tests/test_tia.py"
    e2e_cmd = _cmd_by_suite(plan, "e2e")[0]
    assert "-c" in e2e_cmd.argv and "e2e/pytest.ini" in e2e_cmd.argv
    assert e2e_cmd.argv[-1] == "e2e/tests/test_tier0_harness.py"


@pytest.mark.parametrize(
    "infra_file",
    [
        "src-tauri/Cargo.toml",
        "src-tauri/src/lib.rs",
        "ui/package.json",
        "e2e/conftest.py",
        "e2e/harness/app.py",
        "colab-workers/tests/conftest.py",
        "scripts/tia.py",
    ],
)
def test_shared_infra_triggers_full_suite(infra_file: str):
    plan = tia.plan_impact(REPO_ROOT, files=[infra_file])
    assert plan.full_suite is True
    assert plan.reason == "shared_infrastructure"
    suites = {c.suite for c in plan.commands}
    assert {"rust", "workers", "scripts", "ui", "e2e"}.issubset(suites)


def test_force_all_and_docs_only_noop():
    all_plan = tia.plan_impact(REPO_ROOT, files=["README.md"], force_all=True)
    assert all_plan.full_suite is True
    assert all_plan.reason == "forced_all"

    docs_plan = tia.plan_impact(REPO_ROOT, files=["README.md", "docs/notes.md"])
    assert docs_plan.full_suite is False
    assert docs_plan.reason == "docs_only"
    assert docs_plan.commands == []


def test_non_git_directory_graceful_fallback_via_subprocess(tmp_path: Path):
    proc = subprocess.run(
        [
            sys.executable,
            "-B",
            str(SCRIPTS_DIR / "tia.py"),
            "--repo-root",
            str(tmp_path),
            "--dry-run",
            "--json",
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr
    payload = json.loads(proc.stdout)
    assert payload["git_available"] is False
    assert payload["full_suite"] is True
    assert payload["reason"] == "not_a_git_repository"
    assert len(payload["commands"]) >= 5


def test_git_repo_diff_base_untracked_and_clean_state(tmp_path: Path):
    def git(*args: str) -> None:
        r = subprocess.run(["git", *args], cwd=tmp_path, capture_output=True, text=True, check=False)
        assert r.returncode == 0, f"git {' '.join(args)} failed: {r.stderr}"

    git("init")
    git("config", "user.email", "ci@example.org")
    git("config", "user.name", "CI")

    (tmp_path / "README.md").write_text("# test\n", encoding="utf-8")
    git("add", "README.md")
    git("commit", "-m", "init")

    # Clean working tree -> no_changes
    clean_plan = tia.plan_impact(tmp_path)
    assert clean_plan.git_available is True
    assert clean_plan.reason == "no_changes"
    assert clean_plan.commands == []

    # Untracked file -> detected by git ls-files
    (tmp_path / "colab-workers").mkdir()
    (tmp_path / "colab-workers" / "flux_server.py").write_text("# flux\n", encoding="utf-8")
    untracked_plan = tia.plan_impact(tmp_path)
    assert untracked_plan.reason == "targeted"
    assert untracked_plan.changed_files == ["colab-workers/flux_server.py"]
    assert "colab-workers/tests/test_flux_server.py" in _cmd_by_suite(untracked_plan, "workers")[0].argv

    # Committed change compared via --base
    git("add", "colab-workers/flux_server.py")
    git("commit", "-m", "add flux")
    base_plan = tia.plan_impact(tmp_path, base_ref="HEAD~1")
    assert base_plan.changed_files == ["colab-workers/flux_server.py"]
    assert base_plan.reason == "targeted"


def test_dotdot_traversal_normalizes_and_escaping_paths_force_full_suite():
    plan_infra = tia.plan_impact(REPO_ROOT, files=["ui/../src-tauri/Cargo.toml"])
    assert plan_infra.changed_files == ["src-tauri/Cargo.toml"]
    assert plan_infra.full_suite is True
    assert plan_infra.reason == "shared_infrastructure"
    assert len(plan_infra.commands) >= 5

    plan_worker = tia.plan_impact(REPO_ROOT, files=["scripts/../colab-workers/qwen_vl_server.py"])
    assert plan_worker.changed_files == ["colab-workers/qwen_vl_server.py"]
    assert plan_worker.full_suite is False
    assert plan_worker.reason == "targeted"
    worker_cmds = _cmd_by_suite(plan_worker, "workers")
    assert len(worker_cmds) == 1
    assert "colab-workers/tests/test_qwen_vl_server.py" in worker_cmds[0].argv

    for escaping in ("../../etc/passwd", "..", "/etc/passwd"):
        plan_escape = tia.plan_impact(REPO_ROOT, files=[escaping])
        assert plan_escape.full_suite is True
        assert plan_escape.reason == "shared_infrastructure"
        assert len(plan_escape.commands) >= 5


def test_scope_resolution_separates_local_and_remote():
    assert tia.resolve_scope("auto", environ={}) == "local"
    assert tia.resolve_scope("auto", environ={"CI": "true"}) == "remote"
    assert tia.resolve_scope("auto", environ={"GITHUB_ACTIONS": "true"}) == "remote"
    assert tia.resolve_scope("local", environ={"CI": "true"}) == "local"
    assert tia.resolve_scope("remote", environ={}) == "remote"


def test_receipt_prevents_rerun_until_watched_file_changes_and_isolates_scopes(tmp_path: Path):
    workers_dir = tmp_path / "colab-workers"
    tests_dir = workers_dir / "tests"
    tests_dir.mkdir(parents=True)

    src_file = workers_dir / "flux_server.py"
    test_file = tests_dir / "test_flux_server.py"
    drive_test = tests_dir / "test_drive_cache_wiring.py"
    src_file.write_text("VALUE = 1\n", encoding="utf-8")
    test_file.write_text("def test_ok():\n    assert True\n", encoding="utf-8")
    drive_test.write_text("def test_drive_ok():\n    assert True\n", encoding="utf-8")

    # 1. First local run: receipt_hit is False -> executes and writes local.json receipt
    plan1 = tia.plan_impact(
        tmp_path,
        files=["colab-workers/tests/test_flux_server.py"],
        skip_e2e=True,
        scope="local",
    )
    assert plan1.scope == "local"
    assert len(plan1.commands) == 1
    assert plan1.commands[0].receipt_hit is False
    assert tia.execute_plan(plan1, tmp_path) == 0
    assert (tmp_path / ".tia-receipts" / "local.json").is_file()
    assert not (tmp_path / ".tia-receipts" / "remote.json").is_file()

    # 2. Second local run without changing any file -> receipt_hit is True (skipped!)
    plan2 = tia.plan_impact(
        tmp_path,
        files=["colab-workers/tests/test_flux_server.py"],
        skip_e2e=True,
        scope="local",
    )
    assert plan2.commands[0].receipt_hit is True
    assert plan2.commands[0].input_hash == plan1.commands[0].input_hash

    # 3. Remote scope is completely isolated -> does NOT reuse local receipt
    plan_remote = tia.plan_impact(
        tmp_path,
        files=["colab-workers/tests/test_flux_server.py"],
        skip_e2e=True,
        scope="remote",
    )
    assert plan_remote.scope == "remote"
    assert plan_remote.commands[0].receipt_hit is False

    # 4. Modifying the watched source file invalidates local receipt -> must re-run
    test_file.write_text("def test_ok():\n    assert 1 == 1\n", encoding="utf-8")
    plan3 = tia.plan_impact(
        tmp_path,
        files=["colab-workers/tests/test_flux_server.py"],
        skip_e2e=True,
        scope="local",
    )
    assert plan3.commands[0].receipt_hit is False
    assert plan3.commands[0].input_hash != plan1.commands[0].input_hash

    # 5. Failing test invalidates receipt so subsequent run will not skip it
    test_file.write_text("def test_fail():\n    assert False\n", encoding="utf-8")
    plan_fail = tia.plan_impact(
        tmp_path,
        files=["colab-workers/tests/test_flux_server.py"],
        skip_e2e=True,
        scope="local",
    )
    assert tia.execute_plan(plan_fail, tmp_path) != 0
    plan_after_fail = tia.plan_impact(
        tmp_path,
        files=["colab-workers/tests/test_flux_server.py"],
        skip_e2e=True,
        scope="local",
    )
    assert plan_after_fail.commands[0].receipt_hit is False


def test_local_snapshot_tracks_only_changed_files_without_git(tmp_path: Path):
    workers_dir = tmp_path / "colab-workers"
    tests_dir = workers_dir / "tests"
    tests_dir.mkdir(parents=True)
    flux = workers_dir / "flux_server.py"
    flux.write_text("V = 1\n", encoding="utf-8")
    (tests_dir / "test_flux_server.py").write_text("def test_ok():\n    assert True\n", encoding="utf-8")
    (tests_dir / "test_drive_cache_wiring.py").write_text("def test_ok():\n    assert True\n", encoding="utf-8")

    # Initialize local baseline without running full suite
    assert tia.main(["--repo-root", str(tmp_path), "--scope", "local", "--init-baseline"]) == 0

    # No changes since baseline -> 0 commands
    clean = tia.plan_impact(tmp_path, scope="local", skip_e2e=True)
    assert clean.full_suite is False
    assert clean.mode == "local_snapshot"
    assert clean.reason == "no_changes"
    assert clean.commands == []

    # Edit a single (non-embedded) file -> strictly targeted, never full suite
    (tests_dir / "test_flux_server.py").write_text("def test_ok():\n    assert 1 == 1\n", encoding="utf-8")
    targeted = tia.plan_impact(tmp_path, scope="local", skip_e2e=True)
    assert targeted.full_suite is False
    assert targeted.mode == "local_snapshot"
    assert targeted.reason == "targeted"
    assert targeted.changed_files == ["colab-workers/tests/test_flux_server.py"]
    assert len(targeted.commands) == 1


def test_remote_git_scope_ignores_untracked_local_files(tmp_path: Path):
    def git(*args: str) -> None:
        r = subprocess.run(["git", *args], cwd=tmp_path, capture_output=True, text=True, check=False)
        assert r.returncode == 0, f"git {' '.join(args)} failed: {r.stderr}"

    git("init")
    git("config", "user.email", "ci@example.org")
    git("config", "user.name", "CI")

    (tmp_path / "colab-workers").mkdir()
    (tmp_path / "colab-workers" / "flux_server.py").write_text("# v1\n", encoding="utf-8")
    git("add", ".")
    git("commit", "-m", "init")

    # Commit a change to qwen_vl_server.py
    (tmp_path / "colab-workers" / "qwen_vl_server.py").write_text("# qwen\n", encoding="utf-8")
    git("add", "colab-workers/qwen_vl_server.py")
    git("commit", "-m", "add qwen")

    # Create an untracked local file (should be picked up by local scope, ignored by remote scope)
    (tmp_path / "colab-workers" / "tts_turkish_server.py").write_text("# local scratch\n", encoding="utf-8")

    local_plan = tia.plan_impact(tmp_path, scope="local", skip_e2e=True)
    assert local_plan.changed_files == ["colab-workers/tts_turkish_server.py"]

    remote_plan = tia.plan_impact(tmp_path, scope="remote", skip_e2e=True)
    assert remote_plan.changed_files == ["colab-workers/qwen_vl_server.py"]


def test_no_full_suite_keeps_broad_module_strictly_targeted():
    plan = tia.plan_impact(
        REPO_ROOT,
        files=["src-tauri/src/config.rs"],
        skip_e2e=True,
        no_full_suite=True,
    )
    assert plan.full_suite is False
    rust_cmd = _cmd_by_suite(plan, "rust")[0]
    assert "--" in rust_cmd.argv
    assert "config::tests" in rust_cmd.argv


@pytest.mark.parametrize(
    "path",
    ["ui/src/app/useDashboardData.ts", "ui/src/app/Sidebar.tsx", "ui/src/store/valueStore.ts"],
)
def test_code_moved_out_of_app_tsx_selects_the_same_e2e_tests_as_app_tsx(path: str):
    expected = set(tia.UI_E2E_MAP["ui/src/App.tsx"])
    plan = tia.plan_impact(REPO_ROOT, files=[path])
    e2e_cmds = _cmd_by_suite(plan, "e2e")
    assert len(e2e_cmds) == 1
    assert expected <= set(e2e_cmds[0].argv)


# --- Blender GPU pipeline mappings -------------------------------------------------------------


def _argv_tail_after_dashdash(cmd: tia.PlannedCommand) -> set[str]:
    assert "--" in cmd.argv
    return set(cmd.argv[cmd.argv.index("--") + 1 :])


def test_blender_gateway_maps_to_gateway_api_colab_tests_and_blender_e2e():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/src/blender_gateway.rs"])
    assert plan.reason == "targeted" and plan.full_suite is False
    rust = _cmd_by_suite(plan, "rust")
    assert len(rust) == 1
    assert _argv_tail_after_dashdash(rust[0]) == {
        "blender_gateway::tests",
        "api::tests",
        "colab::tests",
    }
    assert "e2e/tests/test_tier1_blender_gateway.py" in plan.impacted_e2e_files


def test_blender_gateway_tests_file_is_mapped_like_the_module():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/src/blender_gateway_tests.rs"], skip_e2e=True)
    rust = _cmd_by_suite(plan, "rust")
    assert plan.full_suite is False and len(rust) == 1
    assert "blender_gateway::tests" in _argv_tail_after_dashdash(rust[0])


def test_blender_cli_maps_to_lib_filter_and_bin_target():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/src/blender_cli.rs"], skip_e2e=True)
    rust = _cmd_by_suite(plan, "rust")
    assert any(
        c.argv[-2:] == ["--", "blender_cli::tests"] for c in rust
    ), [c.argv for c in rust]
    assert any(c.argv[-2:] == ["--test", "blender_cli_bin"] for c in rust)


def test_blender_cli_bin_test_file_runs_only_its_integration_target():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/tests/blender_cli_bin.rs"], skip_e2e=True)
    assert plan.commands, "a changed integration test must not produce an empty plan"
    assert [c.argv[-2:] for c in plan.commands] == [["--test", "blender_cli_bin"]]


def test_blender_cli_mock_support_runs_lib_and_bin_tests():
    plan = tia.plan_impact(
        REPO_ROOT, files=["src-tauri/tests/blender_cli_support/mock.rs"], skip_e2e=True
    )
    tails = [c.argv[-2:] for c in plan.commands]
    assert ["--", "blender_cli::tests"] in tails
    assert ["--test", "blender_cli_bin"] in tails


def test_unknown_integration_test_file_runs_full_rust_suite():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/tests/other_new_test.rs"], skip_e2e=True)
    rust = _cmd_by_suite(plan, "rust")
    assert rust[0].argv == ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]


def test_skill_markdown_is_not_doc_only_and_runs_skills_tests():
    plan = tia.plan_impact(REPO_ROOT, files=["skills/colab-blender/SKILL.md"], skip_e2e=True)
    assert plan.reason == "targeted"
    rust = _cmd_by_suite(plan, "rust")
    assert len(rust) == 1
    assert _argv_tail_after_dashdash(rust[0]) == {"skills::tests"}


def test_ordinary_markdown_stays_doc_only():
    plan = tia.plan_impact(REPO_ROOT, files=["docs/blender.md", "README.md"], skip_e2e=True)
    assert plan.reason == "docs_only" and plan.commands == []


def test_skills_rs_maps_to_skills_tests():
    plan = tia.plan_impact(REPO_ROOT, files=["src-tauri/src/skills.rs"], skip_e2e=True)
    rust = _cmd_by_suite(plan, "rust")
    assert _argv_tail_after_dashdash(rust[0]) == {"skills::tests"}


def test_blender_requirements_run_requirements_test_and_colab_tests():
    plan = tia.plan_impact(
        REPO_ROOT, files=["colab-workers/requirements/blender.txt"], skip_e2e=True
    )
    rust = _cmd_by_suite(plan, "rust")
    assert _argv_tail_after_dashdash(rust[0]) == {"colab::tests"}
    workers = _cmd_by_suite(plan, "workers")
    assert "colab-workers/tests/test_requirements.py" in workers[0].argv


def test_blender_worker_source_runs_worker_embed_and_e2e_tests():
    plan = tia.plan_impact(REPO_ROOT, files=["colab-workers/blender_server.py"])
    rust = _cmd_by_suite(plan, "rust")
    assert _argv_tail_after_dashdash(rust[0]) == {"config::tests"}
    workers = _cmd_by_suite(plan, "workers")
    assert "colab-workers/tests/test_blender_server.py" in workers[0].argv
    assert "e2e/tests/test_tier1_blender_gateway.py" in plan.impacted_e2e_files
    assert "e2e/tests/test_tier2_blender_cli.py" in plan.impacted_e2e_files


def test_blender_worker_test_doubles_run_blender_worker_tests_only():
    plan = tia.plan_impact(
        REPO_ROOT,
        files=["colab-workers/tests/blender_doubles/fake_blender.py"],
        skip_e2e=True,
    )
    assert _cmd_by_suite(plan, "rust") == []
    workers = _cmd_by_suite(plan, "workers")
    assert "colab-workers/tests/test_blender_server.py" in workers[0].argv
    assert "colab-workers/tests" not in workers[0].argv


def test_packaging_change_runs_the_launcher_check_in_skills_tests():
    plan = tia.plan_impact(
        REPO_ROOT, files=["src-tauri/packaging/colab-blender.sh"], skip_e2e=True
    )
    assert plan.reason == "targeted"
    rust = _cmd_by_suite(plan, "rust")
    assert len(rust) == 1
    assert _argv_tail_after_dashdash(rust[0]) == {"skills::tests"}


def test_unmapped_colab_submodule_still_runs_full_rust_suite():
    plan = tia.plan_impact(
        REPO_ROOT, files=["src-tauri/src/colab/provisioning.rs"], skip_e2e=True
    )
    rust = _cmd_by_suite(plan, "rust")
    assert rust[0].argv == ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]


def test_blender_changes_in_shared_modules_select_blender_e2e():
    for module in ("colab.rs", "state.rs", "api.rs", "watchdog.rs"):
        plan = tia.plan_impact(REPO_ROOT, files=[f"src-tauri/src/{module}"], skip_e2e=True)
        assert "e2e/tests/test_tier1_blender_gateway.py" in plan.impacted_e2e_files, module


@pytest.mark.parametrize(
    "path",
    [
        "src-tauri/src/colab/provisioning.rs",  # reattach, token delivery
        "src-tauri/src/colab/tunnel.rs",
        "src-tauri/src/colab/worker.rs",
    ],
)
def test_colab_submodule_files_select_the_colab_e2e_tests(path: str):
    assert (REPO_ROOT / path).is_file(), "use a real file so the mapping is not tested in a vacuum"
    plan = tia.plan_impact(REPO_ROOT, files=[path], skip_e2e=True)
    assert "e2e/tests/test_tier1_blender_gateway.py" in plan.impacted_e2e_files
    assert "e2e/tests/test_tier1_f1_f3_drive_onboarding.py" in plan.impacted_e2e_files


def test_every_embedded_worker_script_runs_the_embed_tests():
    for script in ("qwen_vl_server.py", "flux_server.py", "tts_turkish_server.py", "cache_staging.py"):
        plan = tia.plan_impact(REPO_ROOT, files=[f"colab-workers/{script}"], skip_e2e=True)
        rust = _cmd_by_suite(plan, "rust")
        assert rust and "config::tests" in _argv_tail_after_dashdash(rust[0]), script


def test_worker_unit_tests_do_not_trigger_the_embed_tests():
    plan = tia.plan_impact(
        REPO_ROOT, files=["colab-workers/tests/test_blender_server.py"], skip_e2e=True
    )
    assert _cmd_by_suite(plan, "rust") == []
