"""Tests for scripts/release-checksums.sh (update checksum/signature sidecars).

The sidecar format must stay in sync with `parse_checksum_file` and
`verify_ed25519` in src-tauri/src/updater.rs.
"""

from __future__ import annotations

import hashlib
import os
import shutil
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "release-checksums.sh"
HAS_OPENSSL = shutil.which("openssl") is not None


def run(*args: str, cwd: Path, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    # Never inherit a real signing key from the developer's environment.
    full_env = {k: v for k, v in os.environ.items() if k != "COLAB_DASHBOARD_UPDATE_SIGNING_KEY"}
    full_env.update(env or {})
    return subprocess.run(
        ["bash", str(SCRIPT), *args], cwd=cwd, env=full_env, capture_output=True, text=True
    )


def test_writes_sha256sum_sidecar_with_github_asset_name(tmp_path: Path) -> None:
    bundle = tmp_path / "bundle" / "appimage"
    bundle.mkdir(parents=True)
    asset = bundle / "Colab Dashboard_0.3.0_amd64.AppImage"
    asset.write_bytes(b"payload")
    (bundle / "notes.txt").write_text("ignored")

    res = run(str(tmp_path / "bundle"), cwd=tmp_path)
    assert res.returncode == 0, res.stderr

    sidecar = Path(f"{asset}.sha256")
    digest = hashlib.sha256(b"payload").hexdigest()
    # GitHub stores "Colab Dashboard_..." as "Colab.Dashboard_...".
    assert sidecar.read_text() == f"{digest}  Colab.Dashboard_0.3.0_amd64.AppImage\n"
    assert not Path(f"{sidecar}.sig").exists()
    assert not (bundle / "notes.txt.sha256").exists()


def test_fails_without_assets(tmp_path: Path) -> None:
    assert run(str(tmp_path), cwd=tmp_path).returncode != 0
    assert run(str(tmp_path / "missing"), cwd=tmp_path).returncode != 0


@pytest.mark.skipif(not HAS_OPENSSL, reason="openssl not installed")
def test_keygen_and_signature_verify_with_openssl(tmp_path: Path) -> None:
    key = tmp_path / "key.pem"
    res = run("--keygen", str(key), cwd=tmp_path)
    assert res.returncode == 0, res.stderr
    assert (key.stat().st_mode & 0o777) == 0o600
    pub_b64 = res.stdout.strip()
    assert len(pub_b64) == 44  # base64 of 32 raw bytes
    assert run("--pubkey", str(key), cwd=tmp_path).stdout.strip() == pub_b64
    # Never overwrite an existing key.
    assert run("--keygen", str(key), cwd=tmp_path).returncode != 0

    asset = tmp_path / "app_0.3.0_amd64.deb"
    asset.write_bytes(b"deb")
    res = run(str(asset), cwd=tmp_path, env={"COLAB_DASHBOARD_UPDATE_SIGNING_KEY": str(key)})
    assert res.returncode == 0, res.stderr
    sidecar = Path(f"{asset}.sha256")
    sig = Path(f"{sidecar}.sig")
    assert len(sig.read_bytes()) == 64

    pub = tmp_path / "pub.pem"
    subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-out", str(pub)], check=True)
    ok = subprocess.run(
        ["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", str(pub),
         "-in", str(sidecar), "-sigfile", str(sig)],
        capture_output=True,
    )
    assert ok.returncode == 0
    sidecar.write_text(sidecar.read_text().replace("deb", "exe"))
    bad = subprocess.run(
        ["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", str(pub),
         "-in", str(sidecar), "-sigfile", str(sig)],
        capture_output=True,
    )
    assert bad.returncode != 0


def test_skips_bundler_tools_directory(tmp_path: Path) -> None:
    # `tauri build` downloads linuxdeploy AppImages into bundle/appimage/tools/. They are build
    # tools, not release assets: a sidecar for them would be uploaded to the GitHub Release.
    bundle = tmp_path / "bundle" / "appimage"
    tools = bundle / "tools"
    tools.mkdir(parents=True)
    asset = bundle / "Colab Dashboard_0.3.0_amd64.AppImage"
    asset.write_bytes(b"payload")
    tool = tools / "linuxdeploy-x86_64.AppImage"
    tool.write_bytes(b"tool")

    res = run(str(tmp_path / "bundle"), cwd=tmp_path)
    assert res.returncode == 0, res.stderr

    assert Path(f"{asset}.sha256").is_file()
    assert not Path(f"{tool}.sha256").exists()
    assert "linuxdeploy" not in res.stdout
