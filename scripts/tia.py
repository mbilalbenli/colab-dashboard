#!/usr/bin/env python3
"""Test Impact Analysis (TIA) runner for colab-dashboard.

Maps changed files (via git diff/untracked files or explicit --files) to the
minimal impacted test targets across Rust (cargo test), Frontend (tsc, Vitest,
tour SHA), Colab Python workers (pytest), scripts, and E2E suites. Falls back
to the full test suite on shared infrastructure edits, --all, or when the
workspace has no .git repository.
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime
import hashlib
import json
import os
import posixpath
import shlex
import subprocess
import sys
import time
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Set, Tuple

RECEIPT_SCHEMA_VERSION = 1
RECEIPTS_DIR_NAME = ".tia-receipts"
CI_ENV_VARS = ("CI", "GITHUB_ACTIONS", "GITLAB_CI", "BUILDKITE", "JENKINS_URL")
SNAPSHOT_SKIP_DIRS: Set[str] = {
    ".git",
    ".tia-receipts",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    "node_modules",
    "target",
    "dist",
    "build",
    ".mypy_cache",
    ".ruff_cache",
}
SNAPSHOT_EXTENSIONS: Set[str] = {
    ".rs",
    ".toml",
    ".lock",
    ".ts",
    ".tsx",
    ".js",
    ".mjs",
    ".cjs",
    ".json",
    ".css",
    ".html",
    ".py",
    ".sh",
    ".ps1",
    ".bat",
    ".ini",
    ".yml",
    ".yaml",
}


FULL_SUITE_EXACT_FILES: Set[str] = {
    ".gitignore",
    "colab-workers/tests/conftest.py",
    "e2e/conftest.py",
    "e2e/pyproject.toml",
    "e2e/pytest.ini",
    "scripts/test-tia.sh",
    "scripts/tia.py",
    "src-tauri/Cargo.lock",
    "src-tauri/Cargo.toml",
    "src-tauri/build.rs",
    "src-tauri/src/lib.rs",
    "src-tauri/src/main.rs",
    "src-tauri/tauri.conf.json",
    "ui/bun.lock",
    "ui/package.json",
    "ui/src/test/setup.ts",
    "ui/tsconfig.json",
    "ui/vite.config.ts",
    "ui/vitest.config.ts",
}

FULL_SUITE_PREFIXES: tuple[str, ...] = (
    "e2e/harness/",
    "e2e/shims/",
)

# Direct + transitive Rust test module filters per src-tauri/src/<module>.rs.
RUST_MODULE_TESTS: Dict[str, List[str]] = {
    "accounts.rs": [
        "accounts::tests",
        "colab::tests",
        "commands::tests",
        "diagnostics::tests",
        "state::tests",
        "watchdog::tests",
    ],
    "anthropic.rs": ["anthropic::tests", "api::tests"],
    "api.rs": ["api::tests"],
    "chats.rs": ["chats::tests", "state::tests", "commands::tests"],
    "colab.rs": [
        "accounts::tests",
        "api::tests",
        "colab::tests",
        "commands::tests",
        "diagnostics::tests",
        "mcp::tests",
        "watchdog::tests",
    ],
    "commands.rs": ["commands::tests"],
    "config.rs": [
        "accounts::tests",
        "api::tests",
        "colab::tests",
        "commands::tests",
        "config::tests",
        "diagnostics::tests",
        "mcp::tests",
        "state::tests",
        "watchdog::tests",
    ],
    "diagnostics.rs": ["diagnostics::tests", "commands::tests"],
    "mcp.rs": ["mcp::tests", "api::tests"],
    "notifications.rs": ["notifications::tests"],
    "state.rs": [
        "accounts::tests",
        "api::tests",
        "colab::tests",
        "commands::tests",
        "diagnostics::tests",
        "mcp::tests",
        "state::tests",
        "watchdog::tests",
    ],
    "watchdog.rs": ["watchdog::tests"],
    # Blender GPU pipeline. blender_gateway_tests.rs is `#[path]`-included by blender_gateway.rs.
    "blender_gateway.rs": ["blender_gateway::tests", "api::tests", "colab::tests"],
    "blender_gateway_tests.rs": ["blender_gateway::tests", "api::tests", "colab::tests"],
    "blender_cli.rs": ["blender_cli::tests"],
    "skills.rs": ["skills::tests"],
}

# Rust integration-test targets (`src-tauri/tests/<name>.rs`) that go with a module. They are
# separate cargo targets, so a `-- <filter>` on the lib run never reaches them.
RUST_INTEGRATION_TARGETS: Dict[str, List[str]] = {
    "blender_cli.rs": ["blender_cli_bin"],
}

# `src-tauri/tests/<file>.rs` / `src-tauri/tests/<dir>/**` -> integration target to run.
RUST_INTEGRATION_TEST_FILES: Dict[str, str] = {
    "blender_cli_bin.rs": "blender_cli_bin",
}

# Skill sources are Markdown but are embedded in the binary (`skills.rs` `include_str!`), so they
# are NOT doc-only: they run the skills tests. Checked before `_is_doc_only_file`.
SKILL_PREFIX = "skills/"
SKILL_TESTS = ["skills::tests"]

# Files that only ship in packages. `skills::tests` checks the deb's `colab-blender` launcher
# (content, exec bit and its `tauri.conf.json` mapping), so they run those tests.
PACKAGING_PREFIXES: tuple[str, ...] = ("src-tauri/packaging/",)

RUST_FULL_SUITE_MODULE_THRESHOLD = 5

WORKER_TEST_MAP: Dict[str, List[str]] = {
    "colab-workers/qwen_vl_server.py": [
        "colab-workers/tests/test_qwen_vl_server.py",
        "colab-workers/tests/test_drive_cache_wiring.py",
    ],
    "colab-workers/flux_server.py": [
        "colab-workers/tests/test_flux_server.py",
        "colab-workers/tests/test_drive_cache_wiring.py",
    ],
    "colab-workers/tts_turkish_server.py": [
        "colab-workers/tests/test_tts_turkish_server.py",
        "colab-workers/tests/test_drive_cache_wiring.py",
    ],
    "colab-workers/models_catalog.json": [
        "colab-workers/tests/test_qwen_vl_server.py",
    ],
    "colab-workers/blender_server.py": [
        "colab-workers/tests/test_blender_server.py",
        "colab-workers/tests/test_blender_real_cpu.py",
    ],
}

# Everything the Blender worker tests build on (fake blender, harness, M0 probe).
BLENDER_WORKER_TEST_SUPPORT_PREFIXES: tuple[str, ...] = (
    "colab-workers/tests/blender_doubles/",
    "colab-workers/tests/blender_harness.py",
    "colab-workers/tests/blender_m0_probe.py",
)
BLENDER_WORKER_TESTS = [
    "colab-workers/tests/test_blender_server.py",
    "colab-workers/tests/test_blender_real_cpu.py",
]
WORKER_REQUIREMENTS_TESTS = ["colab-workers/tests/test_requirements.py"]

E2E_CATALOG_TOUR_TESTS = [
    "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py",
    "e2e/tests/test_tier2_f8_f11_catalog_tour_hygiene.py",
]

E2E_DRIVE_AUTOWAKE_TESTS = [
    "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
    "e2e/tests/test_tier2_f1_f3_drive_onboarding.py",
    "e2e/tests/test_tier1_f4_f5_autowake_chat.py",
    "e2e/tests/test_tier2_f4_f5_autowake_chat.py",
]

E2E_ROUTERS_AUTH_TESTS = [
    "e2e/tests/test_tier1_f6_f7_routers_auth.py",
    "e2e/tests/test_tier2_f6_f7_routers_auth.py",
]

E2E_RESOURCES_SHUTDOWN_TESTS = [
    "e2e/tests/test_tier1_f13_f14_resources_shutdown.py",
    "e2e/tests/test_tier2_f13_f14_resources_shutdown.py",
]

E2E_FEATURES_BOUNDARIES_TESTS = [
    "e2e/tests/test_tier1_features.py",
    "e2e/tests/test_tier2_boundaries.py",
]

E2E_BLENDER_TESTS = [
    "e2e/tests/test_tier1_blender_gateway.py",
    "e2e/tests/test_tier2_blender_cli.py",
]

RUST_E2E_MAP: Dict[str, List[str]] = {
    "accounts.rs": E2E_FEATURES_BOUNDARIES_TESTS,
    "anthropic.rs": E2E_ROUTERS_AUTH_TESTS,
    "api.rs": E2E_ROUTERS_AUTH_TESTS + E2E_BLENDER_TESTS,
    "chats.rs": E2E_FEATURES_BOUNDARIES_TESTS,
    "colab.rs": E2E_DRIVE_AUTOWAKE_TESTS + E2E_RESOURCES_SHUTDOWN_TESTS + E2E_BLENDER_TESTS,
    "commands.rs": E2E_DRIVE_AUTOWAKE_TESTS,
    "config.rs": E2E_DRIVE_AUTOWAKE_TESTS + E2E_BLENDER_TESTS,
    "diagnostics.rs": E2E_FEATURES_BOUNDARIES_TESTS,
    "gateway.rs": E2E_ROUTERS_AUTH_TESTS,
    "mcp.rs": E2E_FEATURES_BOUNDARIES_TESTS,
    "process.rs": E2E_RESOURCES_SHUTDOWN_TESTS,
    "state.rs": E2E_DRIVE_AUTOWAKE_TESTS + E2E_BLENDER_TESTS,
    "watchdog.rs": E2E_RESOURCES_SHUTDOWN_TESTS + E2E_BLENDER_TESTS,
    "blender_gateway.rs": E2E_BLENDER_TESTS,
    "blender_gateway_tests.rs": E2E_BLENDER_TESTS,
    "blender_cli.rs": E2E_BLENDER_TESTS,
}

# Modules extracted from App.tsx; they select the same e2e tests as App.tsx.
UI_APP_SHELL_PREFIXES = ("ui/src/app/",)
UI_APP_SHELL_FILES = ("ui/src/store/valueStore.ts",)

UI_E2E_MAP: Dict[str, List[str]] = {
    "ui/src/App.tsx": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py",
        "e2e/tests/test_tier1_features.py",
    ],
    "ui/src/api/tauri.ts": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py",
        "e2e/tests/test_tier1_features.py",
    ],
    "ui/src/types/api.ts": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py",
        "e2e/tests/test_tier1_features.py",
    ],
    "ui/src/i18n/translations.ts": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier1_f8_f11_catalog_tour_hygiene.py",
        "e2e/tests/test_tier1_features.py",
    ],
    "ui/src/components/TopBar.tsx": E2E_RESOURCES_SHUTDOWN_TESTS,
    "ui/src/components/ServiceCard.tsx": E2E_RESOURCES_SHUTDOWN_TESTS,
    "ui/src/components/OnboardingSetupCard.tsx": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier2_f1_f3_drive_onboarding.py",
    ],
    "ui/src/components/DriveAuthBanner.tsx": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier2_f1_f3_drive_onboarding.py",
    ],
    "ui/src/components/WakeStatusCard.tsx": [
        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
        "e2e/tests/test_tier2_f1_f3_drive_onboarding.py",
    ],
    "ui/src/components/SnippetsDrawer.tsx": E2E_ROUTERS_AUTH_TESTS,
    "ui/src/components/ChatPlayground.tsx": E2E_FEATURES_BOUNDARIES_TESTS
    + [
        "e2e/tests/test_tier1_f4_f5_autowake_chat.py",
        "e2e/tests/test_tier2_f4_f5_autowake_chat.py",
    ],
    "ui/src/store/chatManager.ts": [
        "e2e/tests/test_tier1_f4_f5_autowake_chat.py",
        "e2e/tests/test_tier2_f4_f5_autowake_chat.py",
    ],
    "ui/src/components/LogsPage.tsx": E2E_FEATURES_BOUNDARIES_TESTS,
    "ui/src/components/McpPage.tsx": E2E_FEATURES_BOUNDARIES_TESTS,
    "ui/src/components/SettingsPage.tsx": E2E_FEATURES_BOUNDARIES_TESTS,
    "ui/scripts/compute-tour-sha.mjs": E2E_CATALOG_TOUR_TESTS,
}


@dataclasses.dataclass(frozen=True)
class PlannedCommand:
    suite: str
    label: str
    argv: List[str]
    cwd: str = "."
    env: Dict[str, str] = dataclasses.field(default_factory=dict)
    watched_files: List[str] = dataclasses.field(default_factory=list)
    receipt_key: str = ""
    input_hash: str = ""
    receipt_hit: bool = False

    def to_dict(self) -> Dict[str, object]:
        return {
            "suite": self.suite,
            "label": self.label,
            "argv": list(self.argv),
            "command": shlex.join(self.argv),
            "cwd": self.cwd,
            "env": dict(self.env),
            "watched_files": list(self.watched_files),
            "receipt_key": self.receipt_key,
            "input_hash": self.input_hash,
            "receipt_hit": self.receipt_hit,
        }


@dataclasses.dataclass
class ImpactPlan:
    repo_root: str
    git_available: bool
    mode: str
    reason: str
    changed_files: List[str]
    full_suite: bool
    skip_e2e: bool
    impacted_e2e_files: List[str]
    commands: List[PlannedCommand]
    suites: Dict[str, object]
    scope: str = "local"
    receipt_file: str = ""

    def to_dict(self) -> Dict[str, object]:
        return {
            "repo_root": self.repo_root,
            "git_available": self.git_available,
            "scope": self.scope,
            "receipt_file": self.receipt_file,
            "mode": self.mode,
            "reason": self.reason,
            "changed_files": list(self.changed_files),
            "full_suite": self.full_suite,
            "skip_e2e": self.skip_e2e,
            "impacted_e2e_files": list(self.impacted_e2e_files),
            "commands": [cmd.to_dict() for cmd in self.commands],
            "suites": dict(self.suites),
        }


def resolve_scope(requested_scope: str = "auto", environ: Optional[Dict[str, str]] = None) -> str:
    """Resolve tracking scope: 'local' for dev workstation, 'remote' for CI/PR diffs."""
    norm = (requested_scope or "auto").strip().lower()
    if norm in ("local", "remote"):
        return norm
    env_map = os.environ if environ is None else environ
    for key in CI_ENV_VARS:
        val = (env_map.get(key) or "").strip().lower()
        if val and val not in ("0", "false", "no", "off"):
            return "remote"
    return "local"


def default_receipt_path(repo_root: Path, scope: str) -> Path:
    return repo_root / RECEIPTS_DIR_NAME / f"{scope}.json"


def _sha256_file(path: Path) -> str:
    if not path.is_file():
        return "MISSING"
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def compute_receipt_key(suite: str, cwd: str, argv: Sequence[str]) -> str:
    raw = f"{suite}|{cwd}|{shlex.join(argv)}".encode("utf-8")
    return f"{suite}:{hashlib.sha256(raw).hexdigest()[:16]}"


def compute_command_input_hash(
    repo_root: Path,
    receipt_key: str,
    watched_files: Sequence[str],
) -> str:
    """Compute a deterministic SHA-256 over a command's identity and watched file contents."""
    h = hashlib.sha256()
    h.update(f"v{RECEIPT_SCHEMA_VERSION}|{receipt_key}\n".encode("utf-8"))
    for rel in sorted(set(watched_files)):
        digest = _sha256_file(repo_root / rel)
        h.update(f"{rel}={digest}\n".encode("utf-8"))
    return h.hexdigest()


def load_receipt_store(receipt_path: Path, scope: str) -> Dict[str, object]:
    if not receipt_path.is_file():
        return {
            "schema_version": RECEIPT_SCHEMA_VERSION,
            "scope": scope,
            "receipts": {},
            "workspace_snapshot": {},
        }
    try:
        data = json.loads(receipt_path.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            raise ValueError("receipt root must be object")
        receipts = data.get("receipts")
        snapshot = data.get("workspace_snapshot")
        return {
            "schema_version": int(data.get("schema_version", RECEIPT_SCHEMA_VERSION)),
            "scope": str(data.get("scope", scope)),
            "receipts": receipts if isinstance(receipts, dict) else {},
            "workspace_snapshot": snapshot if isinstance(snapshot, dict) else {},
        }
    except (OSError, ValueError, TypeError):
        return {
            "schema_version": RECEIPT_SCHEMA_VERSION,
            "scope": scope,
            "receipts": {},
            "workspace_snapshot": {},
        }


def save_receipt_store(receipt_path: Path, store: Dict[str, object]) -> None:
    receipt_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = receipt_path.with_suffix(f".tmp.{os.getpid()}")
    tmp_path.write_text(json.dumps(store, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    os.replace(tmp_path, receipt_path)


def collect_workspace_snapshot(repo_root: Path) -> Dict[str, str]:
    """Build a lightweight SHA-256 snapshot of tracked source files (used when .git is absent)."""
    snapshot: Dict[str, str] = {}
    resolved_root = repo_root.resolve()
    for dirpath, dirnames, filenames in os.walk(resolved_root):
        dirnames[:] = sorted(d for d in dirnames if d not in SNAPSHOT_SKIP_DIRS)
        for fname in sorted(filenames):
            fpath = Path(dirpath) / fname
            if fpath.suffix.lower() not in SNAPSHOT_EXTENSIONS and fname not in (".gitignore",):
                continue
            try:
                rel = fpath.relative_to(resolved_root).as_posix()
            except ValueError:
                continue
            snapshot[rel] = _sha256_file(fpath)
    return snapshot


def diff_workspace_snapshot(
    previous: Dict[str, str],
    current: Dict[str, str],
) -> List[str]:
    changed: Set[str] = set()
    for path, digest in current.items():
        if previous.get(path) != digest:
            changed.add(path)
    for path in previous:
        if path not in current:
            changed.add(path)
    return sorted(changed)


def _git_head_sha(repo_root: Path) -> Optional[str]:
    if not is_git_repository(repo_root):
        return None
    proc = subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode == 0:
        return proc.stdout.strip() or None
    return None


def _git_ref_exists(repo_root: Path, ref: str) -> bool:
    proc = subprocess.run(
        ["git", "rev-parse", "--verify", "--quiet", ref],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    return proc.returncode == 0


def detect_remote_base_ref(
    repo_root: Path,
    environ: Optional[Dict[str, str]] = None,
) -> Optional[str]:
    """Resolve the remote comparison ref for CI / remote scope."""
    env_map = os.environ if environ is None else environ
    gh_base = (env_map.get("GITHUB_BASE_REF") or "").strip()
    if gh_base:
        for candidate in (f"origin/{gh_base}", gh_base):
            if _git_ref_exists(repo_root, candidate):
                return f"{candidate}...HEAD"
    gh_before = (env_map.get("GITHUB_EVENT_BEFORE") or "").strip()
    if gh_before and set(gh_before) != {"0"} and _git_ref_exists(repo_root, gh_before):
        return f"{gh_before}..HEAD"
    for candidate in ("origin/main", "origin/master", "@{u}"):
        if _git_ref_exists(repo_root, candidate):
            return f"{candidate}...HEAD"
    if _git_ref_exists(repo_root, "HEAD~1"):
        return "HEAD~1..HEAD"
    return None


def is_git_repository(repo_root: Path) -> bool:
    """Return True only when repo_root itself is a git work tree."""
    if not (repo_root / ".git").exists():
        return False
    try:
        proc = subprocess.run(
            ["git", "rev-parse", "--is-inside-work-tree"],
            cwd=repo_root,
            capture_output=True,
            text=True,
            check=False,
        )
        return proc.returncode == 0 and proc.stdout.strip().lower() == "true"
    except OSError:
        return False


def normalize_paths(paths: Iterable[str], repo_root: Path) -> List[str]:
    """Normalize explicit or git-reported paths relative to repo_root."""
    resolved_root = repo_root.resolve()
    normalized: Set[str] = set()
    for raw in paths:
        cleaned = raw.strip().replace("\\", "/")
        if not cleaned:
            continue
        candidate = Path(cleaned)
        if candidate.is_absolute():
            try:
                rel = candidate.resolve().relative_to(resolved_root).as_posix()
            except ValueError:
                rel = posixpath.normpath(candidate.as_posix())
        else:
            rel = posixpath.normpath(cleaned)
            while rel.startswith("./"):
                rel = rel[2:]
        if rel and rel != ".":
            normalized.add(rel)
    return sorted(normalized)


def _run_git_lines(repo_root: Path, args: Sequence[str]) -> List[str]:
    proc = subprocess.run(
        ["git", *args],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        stderr = proc.stderr.strip() or proc.stdout.strip()
        raise RuntimeError(f"git {' '.join(args)} failed (exit {proc.returncode}): {stderr}")
    return [line.strip() for line in proc.stdout.splitlines() if line.strip()]


def detect_git_changed_files(
    repo_root: Path,
    base_ref: Optional[str],
    *,
    scope: str = "local",
    environ: Optional[Dict[str, str]] = None,
) -> List[str]:
    """Collect changed files according to scope ('local' working tree vs 'remote' CI diff)."""
    collected: List[str] = []
    if scope == "remote":
        effective_base = base_ref or detect_remote_base_ref(repo_root, environ=environ)
        if effective_base:
            collected.extend(_run_git_lines(repo_root, ["diff", "--name-only", effective_base]))
        else:
            head_check = subprocess.run(
                ["git", "rev-parse", "--verify", "HEAD"],
                cwd=repo_root,
                capture_output=True,
                text=True,
                check=False,
            )
            if head_check.returncode == 0:
                collected.extend(_run_git_lines(repo_root, ["diff", "--name-only", "HEAD"]))
        # Remote scope intentionally ignores untracked local scratch files.
        return normalize_paths(collected, repo_root)

    if base_ref:
        collected.extend(_run_git_lines(repo_root, ["diff", "--name-only", base_ref]))
    else:
        head_check = subprocess.run(
            ["git", "rev-parse", "--verify", "HEAD"],
            cwd=repo_root,
            capture_output=True,
            text=True,
            check=False,
        )
        if head_check.returncode == 0:
            collected.extend(_run_git_lines(repo_root, ["diff", "--name-only", "HEAD"]))
        else:
            collected.extend(_run_git_lines(repo_root, ["diff", "--name-only"]))
            collected.extend(_run_git_lines(repo_root, ["diff", "--name-only", "--cached"]))
    collected.extend(_run_git_lines(repo_root, ["ls-files", "--others", "--exclude-standard"]))
    return normalize_paths(collected, repo_root)


def resolve_python_executable(repo_root: Path) -> str:
    """Prefer workspace e2e/.venv Python if present, else current interpreter."""
    unix_venv = repo_root / "e2e" / ".venv" / "bin" / "python"
    if unix_venv.is_file():
        return "e2e/.venv/bin/python"
    win_venv = repo_root / "e2e" / ".venv" / "Scripts" / "python.exe"
    if win_venv.is_file():
        return "e2e/.venv/Scripts/python.exe"
    return sys.executable


def _is_skill_file(path: str) -> bool:
    return path.startswith(SKILL_PREFIX)


def _is_doc_only_file(path: str) -> bool:
    if path.startswith("e2e/") or _is_skill_file(path):
        return False
    lower = path.lower()
    if lower.endswith(".md"):
        return True
    if lower in ("license", "license.txt", "license.md"):
        return True
    if lower.startswith("docs/"):
        return True
    return False


def _is_escaping_path(path: str) -> bool:
    return path == ".." or path.startswith("../") or path.startswith("/")


def _is_shared_infra(path: str) -> bool:
    if path in FULL_SUITE_EXACT_FILES:
        return True
    return any(path.startswith(prefix) for prefix in FULL_SUITE_PREFIXES)


def _pytest_command(
    suite: str,
    label: str,
    python_exe: str,
    targets: Sequence[str],
    extra_args: Sequence[str] = (),
) -> PlannedCommand:
    argv = [python_exe, "-B", "-m", "pytest", "-p", "no:cacheprovider", *extra_args, *targets]
    return PlannedCommand(
        suite=suite,
        label=label,
        argv=argv,
        cwd=".",
        env={"PYTHONDONTWRITEBYTECODE": "1"},
    )


def _build_full_suite_plan(
    repo_root: Path,
    git_available: bool,
    mode: str,
    reason: str,
    changed_files: List[str],
    skip_e2e: bool,
) -> ImpactPlan:
    python_exe = resolve_python_executable(repo_root)
    commands: List[PlannedCommand] = [
        PlannedCommand(
            suite="rust",
            label="Full Rust backend unit test suite",
            argv=["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"],
            cwd=".",
        ),
        _pytest_command(
            suite="workers",
            label="Full Colab worker unit test suite",
            python_exe=python_exe,
            targets=["colab-workers/tests"],
        ),
    ]
    if (repo_root / "scripts" / "tests" / "test_tia.py").is_file() or any(
        f.startswith("scripts/tests/") for f in changed_files
    ):
        commands.append(
            _pytest_command(
                suite="scripts",
                label="TIA runner unit tests",
                python_exe=python_exe,
                targets=["scripts/tests/test_tia.py"],
            )
        )
    commands.extend(
        [
            PlannedCommand(
                suite="ui",
                label="Frontend TypeScript typecheck",
                argv=["bunx", "tsc", "--noEmit"],
                cwd="ui",
            ),
            PlannedCommand(
                suite="ui",
                label="Spotlight tutorial SHA verification",
                argv=["bun", "run", "tour:sha", "--check"],
                cwd="ui",
            ),
            PlannedCommand(
                suite="ui",
                label="Full frontend Vitest suite",
                argv=["bun", "run", "test"],
                cwd="ui",
            ),
        ]
    )

    impacted_e2e = ["e2e/tests"]
    if not skip_e2e:
        commands.append(
            _pytest_command(
                suite="e2e",
                label="Full E2E test suite",
                python_exe=python_exe,
                targets=impacted_e2e,
                extra_args=["-c", "e2e/pytest.ini"],
            )
        )

    suites: Dict[str, object] = {
        "rust": {"full": True, "filters": []},
        "workers": {"full": True, "files": ["colab-workers/tests"]},
        "scripts": {"files": ["scripts/tests/test_tia.py"]},
        "ui": {"full": True, "typecheck": True, "tour_sha": True, "related": []},
        "e2e": {
            "full": True,
            "skipped": skip_e2e,
            "files": impacted_e2e,
        },
    }
    return ImpactPlan(
        repo_root=str(repo_root),
        git_available=git_available,
        mode=mode,
        reason=reason,
        changed_files=changed_files,
        full_suite=True,
        skip_e2e=skip_e2e,
        impacted_e2e_files=impacted_e2e,
        commands=commands,
        suites=suites,
    )


def _watched_files_for_command(
    repo_root: Path,
    cmd: PlannedCommand,
    changed_files: Sequence[str],
) -> List[str]:
    """Collect the exact repo-relative files whose contents govern this test command's receipt."""
    watched: Set[str] = set()

    if cmd.suite == "rust":
        for f in changed_files:
            if f.startswith("src-tauri/") or f == "colab-workers/models_catalog.json":
                watched.add(f)
        if (repo_root / "src-tauri" / "Cargo.toml").is_file():
            watched.add("src-tauri/Cargo.toml")
        # Include all Rust files referenced by `-- <mod>::tests` filters, or all src-tauri/src/*.rs on full rust run
        if "--" in cmd.argv:
            idx = cmd.argv.index("--")
            for flt in cmd.argv[idx + 1 :]:
                mod_name = flt.split("::", 1)[0].strip()
                candidate = f"src-tauri/src/{mod_name}.rs"
                if (repo_root / candidate).is_file():
                    watched.add(candidate)
        else:
            src_dir = repo_root / "src-tauri" / "src"
            if src_dir.is_dir():
                for rs_file in sorted(src_dir.glob("*.rs")):
                    watched.add(rs_file.relative_to(repo_root).as_posix())

    elif cmd.suite == "ui":
        for f in changed_files:
            if f.startswith("ui/"):
                watched.add(f)
        for manifest in ("ui/package.json", "ui/tsconfig.json"):
            if (repo_root / manifest).is_file():
                watched.add(manifest)
        for token in cmd.argv:
            if token.startswith("src/"):
                rel = f"ui/{token}"
                if (repo_root / rel).is_file():
                    watched.add(rel)
                # Also watch sibling test file if present
                p = Path(rel)
                for ext in (".test.ts", ".test.tsx"):
                    sib = p.with_suffix(ext).as_posix()
                    if (repo_root / sib).is_file():
                        watched.add(sib)
        if "tour:sha" in cmd.argv:
            tour_dir = repo_root / "ui" / "src" / "tour"
            if tour_dir.is_dir():
                for tf in sorted(tour_dir.rglob("*")):
                    if tf.is_file():
                        watched.add(tf.relative_to(repo_root).as_posix())
            if (repo_root / "ui" / "scripts" / "compute-tour-sha.mjs").is_file():
                watched.add("ui/scripts/compute-tour-sha.mjs")

    elif cmd.suite == "workers":
        for f in changed_files:
            if f.startswith("colab-workers/"):
                watched.add(f)
        for token in cmd.argv:
            if token.startswith("colab-workers/"):
                target = repo_root / token
                if target.is_file():
                    watched.add(token)
                elif target.is_dir():
                    for pyf in sorted(target.rglob("*.py")):
                        watched.add(pyf.relative_to(repo_root).as_posix())

    elif cmd.suite == "scripts":
        for f in changed_files:
            if f.startswith("scripts/"):
                watched.add(f)
        for fixed in ("scripts/tia.py", "scripts/test-tia.sh", "scripts/tests/test_tia.py"):
            if (repo_root / fixed).is_file():
                watched.add(fixed)

    elif cmd.suite == "e2e":
        for f in changed_files:
            watched.add(f)
        for token in cmd.argv:
            if token.startswith("e2e/"):
                target = repo_root / token
                if target.is_file():
                    watched.add(token)
                elif target.is_dir():
                    for pyf in sorted(target.rglob("*.py")):
                        watched.add(pyf.relative_to(repo_root).as_posix())

    if not watched:
        watched.update(changed_files)
    return sorted(watched)


def attach_receipts(
    repo_root: Path,
    plan: ImpactPlan,
    receipt_path: Path,
    scope: str,
    *,
    use_receipts: bool = True,
) -> ImpactPlan:
    """Annotate each planned command with its deterministic input hash and receipt hit status."""
    store = load_receipt_store(receipt_path, scope)
    stored_receipts = store.get("receipts", {})
    if not isinstance(stored_receipts, dict):
        stored_receipts = {}

    enriched: List[PlannedCommand] = []
    for cmd in plan.commands:
        key = compute_receipt_key(cmd.suite, cmd.cwd, cmd.argv)
        watched = _watched_files_for_command(repo_root, cmd, plan.changed_files)
        input_hash = compute_command_input_hash(repo_root, key, watched)
        prev = stored_receipts.get(key)
        hit = (
            use_receipts
            and isinstance(prev, dict)
            and prev.get("status") == "passed"
            and prev.get("input_hash") == input_hash
            and prev.get("scope") == scope
        )
        enriched.append(
            dataclasses.replace(
                cmd,
                watched_files=watched,
                receipt_key=key,
                input_hash=input_hash,
                receipt_hit=bool(hit),
            )
        )

    plan.commands = enriched
    plan.scope = scope
    try:
        plan.receipt_file = receipt_path.resolve().relative_to(repo_root.resolve()).as_posix()
    except ValueError:
        plan.receipt_file = str(receipt_path)
    return plan


def plan_impact(
    repo_root: Path,
    *,
    files: Optional[Sequence[str]] = None,
    base_ref: Optional[str] = None,
    force_all: bool = False,
    skip_e2e: bool = False,
    scope: str = "auto",
    receipt_file: Optional[Path] = None,
    use_receipts: bool = True,
    no_full_suite: bool = False,
    environ: Optional[Dict[str, str]] = None,
) -> ImpactPlan:
    """Compute the Test Impact Analysis plan for the given repository."""
    repo_root = repo_root.resolve()
    resolved_scope = resolve_scope(scope, environ=environ)
    receipt_path = (
        receipt_file.resolve()
        if receipt_file is not None
        else default_receipt_path(repo_root, resolved_scope)
    )
    git_available = is_git_repository(repo_root)

    def _finalize(plan: ImpactPlan) -> ImpactPlan:
        return attach_receipts(
            repo_root,
            plan,
            receipt_path,
            resolved_scope,
            use_receipts=use_receipts,
        )

    if force_all:
        changed = normalize_paths(files, repo_root) if files else []
        return _finalize(
            _build_full_suite_plan(
                repo_root=repo_root,
                git_available=git_available,
                mode="all",
                reason="forced_all",
                changed_files=changed,
                skip_e2e=skip_e2e,
            )
        )

    if files is not None:
        mode = "files"
        changed_files = normalize_paths(files, repo_root)
    else:
        if git_available:
            mode = f"git_{resolved_scope}"
            changed_files = detect_git_changed_files(
                repo_root,
                base_ref,
                scope=resolved_scope,
                environ=environ,
            )
        else:
            store = load_receipt_store(receipt_path, resolved_scope)
            prev_snapshot = store.get("workspace_snapshot")
            if isinstance(prev_snapshot, dict) and prev_snapshot:
                mode = f"{resolved_scope}_snapshot"
                current_snapshot = collect_workspace_snapshot(repo_root)
                changed_files = diff_workspace_snapshot(prev_snapshot, current_snapshot)
            else:
                return _finalize(
                    _build_full_suite_plan(
                        repo_root=repo_root,
                        git_available=False,
                        mode="fallback",
                        reason="not_a_git_repository",
                        changed_files=[],
                        skip_e2e=skip_e2e,
                    )
                )

    if not changed_files:
        return _finalize(
            ImpactPlan(
                repo_root=str(repo_root),
                git_available=git_available,
                mode=mode,
                reason="no_changes",
                changed_files=[],
                full_suite=False,
                skip_e2e=skip_e2e,
                impacted_e2e_files=[],
                commands=[],
                suites={},
            )
        )

    if all(_is_doc_only_file(path) for path in changed_files):
        return _finalize(
            ImpactPlan(
                repo_root=str(repo_root),
                git_available=git_available,
                mode=mode,
                reason="docs_only",
                changed_files=changed_files,
                full_suite=False,
                skip_e2e=skip_e2e,
                impacted_e2e_files=[],
                commands=[],
                suites={},
            )
        )

    if not no_full_suite and any(
        _is_escaping_path(path) or _is_shared_infra(path) for path in changed_files
    ):
        return _finalize(
            _build_full_suite_plan(
                repo_root=repo_root,
                git_available=git_available,
                mode=mode,
                reason="shared_infrastructure",
                changed_files=changed_files,
                skip_e2e=skip_e2e,
            )
        )

    rust_filters: Set[str] = set()
    rust_integration: Set[str] = set()
    rust_full = False
    ui_typecheck = False
    ui_tour_sha = False
    ui_related_files: Set[str] = set()
    worker_tests: Set[str] = set()
    script_tests: Set[str] = set()
    e2e_files: Set[str] = set()

    for path in changed_files:
        if _is_doc_only_file(path):
            continue

        if path.startswith("src-tauri/src/") and path.endswith(".rs"):
            mod_file = path.split("/")[-1]
            filters = RUST_MODULE_TESTS.get(mod_file)
            if filters is None:
                rust_full = True
            else:
                rust_filters.update(filters)
            # `src-tauri/src/colab/tunnel.rs` selects the e2e tests of `colab.rs`: the extracted
            # sub-module directories (colab/, accounts/) are part of that module.
            rel_parts = path[len("src-tauri/src/") :].split("/")
            e2e_key = f"{rel_parts[0]}.rs" if len(rel_parts) > 1 else mod_file
            e2e_files.update(RUST_E2E_MAP.get(e2e_key, []))
            rust_integration.update(RUST_INTEGRATION_TARGETS.get(mod_file, []))

        elif path.startswith("src-tauri/tests/"):
            rel = path[len("src-tauri/tests/") :]
            if rel in RUST_INTEGRATION_TEST_FILES:
                rust_integration.add(RUST_INTEGRATION_TEST_FILES[rel])
            elif rel.startswith("blender_cli_support/"):
                # The scripted mock gateway is `#[path]`-included by blender_cli.rs and the bin test.
                rust_filters.add("blender_cli::tests")
                rust_integration.add("blender_cli_bin")
            else:
                rust_full = True

        elif path.startswith(PACKAGING_PREFIXES):
            rust_filters.update(SKILL_TESTS)

        elif _is_skill_file(path):
            rust_filters.update(SKILL_TESTS)

        elif path.startswith("ui/"):
            if path.startswith("ui/src/"):
                ui_typecheck = True
                ui_related_files.add(path[len("ui/") :])
            if path.startswith("ui/src/tour/") or path == "ui/scripts/compute-tour-sha.mjs":
                ui_tour_sha = True
                e2e_files.update(E2E_CATALOG_TOUR_TESTS)
            is_ui_unit_test = (
                path.endswith(".test.ts")
                or path.endswith(".test.tsx")
                or path.endswith(".spec.ts")
                or path.endswith(".spec.tsx")
            )
            if not is_ui_unit_test:
                if path in UI_E2E_MAP:
                    e2e_files.update(UI_E2E_MAP[path])
                elif path.startswith(UI_APP_SHELL_PREFIXES) or path in UI_APP_SHELL_FILES:
                    # Code split out of App.tsx runs the same user flows.
                    e2e_files.update(UI_E2E_MAP["ui/src/App.tsx"])
                elif path.startswith("ui/src/components/"):
                    e2e_files.update(E2E_FEATURES_BOUNDARIES_TESTS)

        elif path.startswith("colab-workers/"):
            if path.startswith(BLENDER_WORKER_TEST_SUPPORT_PREFIXES):
                worker_tests.update(BLENDER_WORKER_TESTS)
            elif path.startswith("colab-workers/requirements/") and path.endswith(".txt"):
                worker_tests.update(WORKER_REQUIREMENTS_TESTS)
                rust_filters.add("colab::tests")
            elif path in WORKER_TEST_MAP:
                worker_tests.update(WORKER_TEST_MAP[path])
            elif path.startswith("colab-workers/tests/test_") and path.endswith(".py"):
                worker_tests.add(path)
            elif path.endswith(".py"):
                worker_tests.add("colab-workers/tests")

            if (
                path.endswith(".py")
                and "/" not in path[len("colab-workers/") :]
            ):
                # Every top-level worker script is embedded into the binary (D12).
                rust_filters.add("config::tests")
            if path == "colab-workers/blender_server.py":
                # Driven end to end by the app (token upload, reattach probe, rescue).
                e2e_files.update(E2E_BLENDER_TESTS)
            elif path == "colab-workers/models_catalog.json":
                rust_filters.add("config::tests")
                e2e_files.update(E2E_CATALOG_TOUR_TESTS)
            elif path == "colab-workers/qwen_vl_server.py":
                e2e_files.update(
                    [
                        "e2e/tests/test_tier1_f4_f5_autowake_chat.py",
                        "e2e/tests/test_tier2_f4_f5_autowake_chat.py",
                        *E2E_ROUTERS_AUTH_TESTS,
                    ]
                )
            elif path in (
                "colab-workers/flux_server.py",
                "colab-workers/tts_turkish_server.py",
            ):
                e2e_files.update(
                    [
                        *E2E_FEATURES_BOUNDARIES_TESTS,
                        "e2e/tests/test_tier1_f1_f3_drive_onboarding.py",
                    ]
                )

        elif path.startswith("scripts/"):
            if path == "scripts/tests/test_tia.py":
                script_tests.add(path)
            elif any(
                path.startswith(prefix)
                for prefix in ("scripts/setup", "scripts/build-")
            ):
                e2e_files.update(E2E_FEATURES_BOUNDARIES_TESTS)

        elif path.startswith("e2e/tests/"):
            if path == "e2e/tests/__init__.py":
                e2e_files.add("e2e/tests")
            elif path.endswith(".py"):
                e2e_files.add(path)

    python_exe = resolve_python_executable(repo_root)
    commands: List[PlannedCommand] = []
    suites: Dict[str, object] = {}

    if rust_full or (
        not no_full_suite and len(rust_filters) >= RUST_FULL_SUITE_MODULE_THRESHOLD
    ):
        commands.append(
            PlannedCommand(
                suite="rust",
                label="Rust backend suite (broad module impact)",
                argv=["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"],
                cwd=".",
            )
        )
        suites["rust"] = {"full": True, "filters": sorted(rust_filters)}
    elif rust_filters:
        sorted_filters = sorted(rust_filters)
        commands.append(
            PlannedCommand(
                suite="rust",
                label=f"Targeted Rust tests ({', '.join(sorted_filters)})",
                argv=[
                    "cargo",
                    "test",
                    "--manifest-path",
                    "src-tauri/Cargo.toml",
                    "--",
                    *sorted_filters,
                ],
                cwd=".",
            )
        )
        suites["rust"] = {"full": False, "filters": sorted_filters}

    if rust_integration and not (suites.get("rust") or {}).get("full"):
        sorted_targets = sorted(rust_integration)
        for target in sorted_targets:
            commands.append(
                PlannedCommand(
                    suite="rust",
                    label=f"Rust integration test target ({target})",
                    argv=[
                        "cargo",
                        "test",
                        "--manifest-path",
                        "src-tauri/Cargo.toml",
                        "--test",
                        target,
                    ],
                    cwd=".",
                )
            )
        rust_suite = suites.setdefault("rust", {"full": False, "filters": []})
        rust_suite["integration"] = sorted_targets

    if worker_tests:
        sorted_worker_tests = sorted(worker_tests)
        if "colab-workers/tests" in sorted_worker_tests:
            sorted_worker_tests = ["colab-workers/tests"]
        commands.append(
            _pytest_command(
                suite="workers",
                label="Targeted Colab worker pytest",
                python_exe=python_exe,
                targets=sorted_worker_tests,
            )
        )
        suites["workers"] = {
            "full": sorted_worker_tests == ["colab-workers/tests"],
            "files": sorted_worker_tests,
        }

    if script_tests:
        sorted_script_tests = sorted(script_tests)
        commands.append(
            _pytest_command(
                suite="scripts",
                label="Scripts pytest",
                python_exe=python_exe,
                targets=sorted_script_tests,
            )
        )
        suites["scripts"] = {"files": sorted_script_tests}

    if ui_typecheck or ui_tour_sha or ui_related_files:
        sorted_ui = sorted(ui_related_files)
        if ui_typecheck:
            commands.append(
                PlannedCommand(
                    suite="ui",
                    label="Frontend TypeScript typecheck",
                    argv=["bunx", "tsc", "--noEmit"],
                    cwd="ui",
                )
            )
        if ui_tour_sha:
            commands.append(
                PlannedCommand(
                    suite="ui",
                    label="Spotlight tutorial SHA verification",
                    argv=["bun", "run", "tour:sha", "--check"],
                    cwd="ui",
                )
            )
        if sorted_ui:
            commands.append(
                PlannedCommand(
                    suite="ui",
                    label=f"Targeted Vitest ({len(sorted_ui)} changed UI file(s))",
                    argv=["bunx", "vitest", "related", *sorted_ui, "--run"],
                    cwd="ui",
                )
            )
        suites["ui"] = {
            "full": False,
            "typecheck": ui_typecheck,
            "tour_sha": ui_tour_sha,
            "related": sorted_ui,
        }

    sorted_e2e = sorted(e2e_files)
    if "e2e/tests" in sorted_e2e:
        sorted_e2e = ["e2e/tests"]
    if sorted_e2e:
        if not skip_e2e:
            commands.append(
                _pytest_command(
                    suite="e2e",
                    label=f"Targeted E2E pytest ({len(sorted_e2e)} target(s))",
                    python_exe=python_exe,
                    targets=sorted_e2e,
                    extra_args=["-c", "e2e/pytest.ini"],
                )
            )
        suites["e2e"] = {
            "full": sorted_e2e == ["e2e/tests"],
            "skipped": skip_e2e,
            "files": sorted_e2e,
        }

    return _finalize(
        ImpactPlan(
            repo_root=str(repo_root),
            git_available=git_available,
            mode=mode,
            reason="targeted",
            changed_files=changed_files,
            full_suite=False,
            skip_e2e=skip_e2e,
            impacted_e2e_files=sorted_e2e,
            commands=commands,
            suites=suites,
        )
    )


def execute_plan(
    plan: ImpactPlan,
    repo_root: Path,
    json_output: bool = False,
    *,
    receipt_file: Optional[Path] = None,
    use_receipts: bool = True,
    update_snapshot: bool = True,
) -> int:
    """Execute each planned test command sequentially, skipping valid receipts and updating receipts on pass/fail."""
    receipt_path = (
        receipt_file.resolve()
        if receipt_file is not None
        else default_receipt_path(repo_root, plan.scope)
    )
    stream = sys.stderr if json_output else sys.stdout

    if not plan.commands:
        if not json_output:
            print(f"[tia] Nothing to run ({plan.reason}, scope={plan.scope}).")
        return 0

    store = load_receipt_store(receipt_path, plan.scope)
    receipts = store.get("receipts")
    if not isinstance(receipts, dict):
        receipts = {}
        store["receipts"] = receipts

    executed_count = 0
    skipped_count = 0
    git_head = _git_head_sha(repo_root)

    for cmd in plan.commands:
        if use_receipts and cmd.receipt_hit:
            skipped_count += 1
            print(
                f"[tia] [RECEIPT HIT / SKIP] ({cmd.suite}) {cmd.label} "
                f"[hash={cmd.input_hash[:12]} scope={plan.scope}]",
                file=stream,
                flush=True,
            )
            continue

        workdir = (repo_root / cmd.cwd).resolve()
        env = os.environ.copy()
        env.update(cmd.env)
        rendered = shlex.join(cmd.argv)
        prefix = f"[{cmd.cwd}] " if cmd.cwd != "." else ""
        print(f"[tia] ({cmd.suite}) {prefix}{rendered}", file=stream, flush=True)
        started = time.monotonic()
        proc = subprocess.run(
            cmd.argv,
            cwd=workdir,
            env=env,
            stdout=sys.stderr if json_output else None,
            check=False,
        )
        duration_ms = int((time.monotonic() - started) * 1000)
        now_iso = datetime.datetime.now(datetime.timezone.utc).isoformat()
        executed_count += 1

        if proc.returncode != 0:
            # Invalidate any prior passing receipt for this command so it re-runs next time.
            if cmd.receipt_key:
                receipts[cmd.receipt_key] = {
                    "receipt_key": cmd.receipt_key,
                    "suite": cmd.suite,
                    "label": cmd.label,
                    "scope": plan.scope,
                    "status": "failed",
                    "exit_code": proc.returncode,
                    "input_hash": cmd.input_hash,
                    "watched_files": list(cmd.watched_files),
                    "command": rendered,
                    "cwd": cmd.cwd,
                    "duration_ms": duration_ms,
                    "updated_at": now_iso,
                    "git_head": git_head,
                }
                save_receipt_store(receipt_path, store)
            print(
                f"[tia] FAILED ({cmd.suite}, exit {proc.returncode}): {rendered}",
                file=sys.stderr,
            )
            return proc.returncode

        if cmd.receipt_key:
            receipts[cmd.receipt_key] = {
                "receipt_key": cmd.receipt_key,
                "suite": cmd.suite,
                "label": cmd.label,
                "scope": plan.scope,
                "status": "passed",
                "exit_code": 0,
                "input_hash": cmd.input_hash,
                "watched_files": list(cmd.watched_files),
                "command": rendered,
                "cwd": cmd.cwd,
                "duration_ms": duration_ms,
                "passed_at": now_iso,
                "updated_at": now_iso,
                "git_head": git_head,
            }
            save_receipt_store(receipt_path, store)

    # Refresh workspace snapshot when running in non-git mode so subsequent runs only track deltas.
    if update_snapshot and not plan.git_available:
        store["workspace_snapshot"] = collect_workspace_snapshot(repo_root)
        store["snapshot_updated_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        save_receipt_store(receipt_path, store)

    print(
        f"[tia] Done (scope={plan.scope}): executed={executed_count}, "
        f"skipped_by_receipt={skipped_count}, receipt={plan.receipt_file or receipt_path}",
        file=stream,
        flush=True,
    )
    return 0


def print_human_plan(plan: ImpactPlan) -> None:
    print(
        f"[tia] scope={plan.scope} mode={plan.mode} reason={plan.reason} "
        f"full_suite={plan.full_suite} receipt={plan.receipt_file}"
    )
    if plan.changed_files:
        print(f"[tia] changed_files ({len(plan.changed_files)}):")
        for path in plan.changed_files:
            print(f"  - {path}")
    if plan.skip_e2e and plan.impacted_e2e_files:
        print(
            "[tia] skipped E2E targets (--skip-e2e): "
            + ", ".join(plan.impacted_e2e_files)
        )
    if not plan.commands:
        print("[tia] selected_commands: 0")
        return
    print(f"[tia] selected_commands ({len(plan.commands)}):")
    for idx, cmd in enumerate(plan.commands, start=1):
        prefix = f"(cwd={cmd.cwd}) " if cmd.cwd != "." else ""
        tag = " [RECEIPT HIT -> SKIP]" if cmd.receipt_hit else ""
        print(f"  {idx}. [{cmd.suite}] {prefix}{shlex.join(cmd.argv)}{tag}")


def print_receipts_status(repo_root: Path, receipt_path: Path, scope: str, json_output: bool) -> int:
    store = load_receipt_store(receipt_path, scope)
    raw_receipts = store.get("receipts")
    receipts = raw_receipts if isinstance(raw_receipts, dict) else {}
    entries: List[Dict[str, object]] = []
    for key, rec in sorted(receipts.items()):
        if not isinstance(rec, dict):
            continue
        watched = rec.get("watched_files")
        watched_list = [str(x) for x in watched] if isinstance(watched, list) else []
        current_hash = compute_command_input_hash(repo_root, key, watched_list)
        valid = rec.get("status") == "passed" and rec.get("input_hash") == current_hash
        entries.append(
            {
                "receipt_key": key,
                "suite": rec.get("suite"),
                "label": rec.get("label"),
                "status": rec.get("status"),
                "valid": valid,
                "input_hash": rec.get("input_hash"),
                "current_hash": current_hash,
                "passed_at": rec.get("passed_at"),
                "duration_ms": rec.get("duration_ms"),
                "watched_files_count": len(watched_list),
            }
        )
    if json_output:
        print(
            json.dumps(
                {
                    "scope": scope,
                    "receipt_file": str(receipt_path),
                    "has_workspace_snapshot": bool(store.get("workspace_snapshot")),
                    "receipts": entries,
                },
                indent=2,
            )
        )
        return 0
    print(f"[tia] receipts (scope={scope}, file={receipt_path}): {len(entries)}")
    for e in entries:
        state = "VALID" if e["valid"] else "STALE"
        print(
            f"  - [{state}] {e['receipt_key']} ({e['suite']}) {e['label']} "
            f"status={e['status']} files={e['watched_files_count']} passed_at={e['passed_at']}"
        )
    return 0


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Test Impact Analysis (TIA) runner with local/remote scoping and SHA-256 test receipts.",
    )
    parser.add_argument(
        "--scope",
        choices=("auto", "local", "remote"),
        default="auto",
        help="Change tracking & receipt scope: local (dev), remote (CI/PR), or auto (default).",
    )
    parser.add_argument(
        "--base",
        metavar="REF",
        help="Git ref to diff against (overrides default local/remote git diff base).",
    )
    parser.add_argument(
        "--files",
        nargs="+",
        metavar="PATH",
        help="Explicit changed file paths relative to repo root (works without .git).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print impacted test commands and receipt hit status without executing them.",
    )
    parser.add_argument(
        "--all",
        action="store_true",
        help="Force running the full test suite.",
    )
    parser.add_argument(
        "--no-full-suite",
        action="store_true",
        help="Keep test selection strictly targeted; do not escalate broad/infra edits to full suite.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Output TIA plan / receipt report as JSON.",
    )
    parser.add_argument(
        "--skip-e2e",
        action="store_true",
        help="Skip E2E pytest commands for fast inner-loop runs.",
    )
    parser.add_argument(
        "--receipt-file",
        type=Path,
        default=None,
        help="Custom receipt JSON path (defaults to .tia-receipts/<scope>.json).",
    )
    parser.add_argument(
        "--no-receipt",
        "--force-rerun",
        dest="no_receipt",
        action="store_true",
        help="Ignore cached passing receipts for this run (still writes fresh receipts on pass).",
    )
    parser.add_argument(
        "--init-baseline",
        action="store_true",
        help="Snapshot current workspace file hashes into the scope receipt file without running tests.",
    )
    parser.add_argument(
        "--show-receipts",
        action="store_true",
        help="Display stored receipts for the active scope and whether each is VALID or STALE.",
    )
    parser.add_argument(
        "--clean-receipts",
        action="store_true",
        help="Delete the receipt file for the active scope.",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root directory (defaults to parent of scripts/).",
    )
    return parser.parse_args(argv)


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    repo_root = args.repo_root.resolve()
    resolved_scope = resolve_scope(args.scope)
    receipt_path = (
        args.receipt_file.resolve()
        if args.receipt_file is not None
        else default_receipt_path(repo_root, resolved_scope)
    )

    if args.clean_receipts:
        if receipt_path.is_file():
            receipt_path.unlink()
            if not args.json:
                print(f"[tia] Cleared receipts for scope={resolved_scope}: {receipt_path}")
        elif not args.json:
            print(f"[tia] No receipt file to clear for scope={resolved_scope}: {receipt_path}")
        if args.json:
            print(json.dumps({"scope": resolved_scope, "cleaned": True, "receipt_file": str(receipt_path)}))
        return 0

    if args.show_receipts:
        return print_receipts_status(repo_root, receipt_path, resolved_scope, args.json)

    if args.init_baseline:
        store = load_receipt_store(receipt_path, resolved_scope)
        snapshot = collect_workspace_snapshot(repo_root)
        store["workspace_snapshot"] = snapshot
        store["snapshot_updated_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        save_receipt_store(receipt_path, store)
        if args.json:
            print(
                json.dumps(
                    {
                        "scope": resolved_scope,
                        "receipt_file": str(receipt_path),
                        "tracked_files": len(snapshot),
                    },
                    indent=2,
                )
            )
        else:
            print(
                f"[tia] Baseline snapshot saved (scope={resolved_scope}, "
                f"tracked_files={len(snapshot)}, file={receipt_path})"
            )
        return 0

    no_full = args.no_full_suite or (os.environ.get("TIA_NO_FULL_SUITE", "").strip() in ("1", "true", "yes"))
    try:
        plan = plan_impact(
            repo_root,
            files=args.files,
            base_ref=args.base,
            force_all=args.all,
            skip_e2e=args.skip_e2e,
            scope=resolved_scope,
            receipt_file=receipt_path,
            use_receipts=not args.no_receipt,
            no_full_suite=no_full,
        )
    except RuntimeError as exc:
        if args.json:
            print(json.dumps({"error": str(exc)}, indent=2))
        else:
            print(f"[tia] error: {exc}", file=sys.stderr)
        return 2

    if args.json:
        print(json.dumps(plan.to_dict(), indent=2))
    else:
        print_human_plan(plan)

    if args.dry_run:
        return 0
    return execute_plan(
        plan,
        repo_root,
        json_output=args.json,
        receipt_file=receipt_path,
        use_receipts=not args.no_receipt,
    )


if __name__ == "__main__":
    raise SystemExit(main())
