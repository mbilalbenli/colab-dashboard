import json
import os
import shutil
import sys
from pathlib import Path

import cache_staging


def test_enable_safe_hf_transfer_respects_spec(monkeypatch):
    monkeypatch.setattr(cache_staging.importlib.util, "find_spec", lambda name: None)
    assert cache_staging.enable_safe_hf_transfer() is False
    assert "HF_HUB_ENABLE_HF_TRANSFER" not in os.environ

    monkeypatch.setattr(cache_staging.importlib.util, "find_spec", lambda name: object())
    assert cache_staging.enable_safe_hf_transfer() is True
    assert os.environ.get("HF_HUB_ENABLE_HF_TRANSFER") == "1"
    os.environ.pop("HF_HUB_ENABLE_HF_TRANSFER", None)


def test_resolve_effective_cache_dir_checks_disk_budget(tmp_path, monkeypatch):
    drive_dir = "/content/drive/MyDrive/colab-dashboard-cache"
    local_dir = str(tmp_path / "local_cache")

    class _EnoughDisk:
        free = 40 * (1024 ** 3)

    monkeypatch.setattr(cache_staging.shutil, "disk_usage", lambda _: _EnoughDisk())
    eff, backing = cache_staging.resolve_effective_cache_dir(
        drive_dir, min_free_gb=20.0, local_root=local_dir
    )
    assert eff == local_dir
    assert backing == drive_dir
    assert (Path(local_dir) / "hub").is_dir()

    class _TightDisk:
        free = 5 * (1024 ** 3)

    monkeypatch.setattr(cache_staging.shutil, "disk_usage", lambda _: _TightDisk())
    eff2, backing2 = cache_staging.resolve_effective_cache_dir(
        drive_dir, min_free_gb=20.0, local_root=local_dir
    )
    assert eff2 == drive_dir
    assert backing2 is None


def test_atomic_manifest_sync_and_stage_roundtrip(tmp_path):
    local_root = tmp_path / "local"
    drive_root = tmp_path / "drive"
    repo_id = "org/fast-model"
    slug = cache_staging.repo_slug(repo_id)

    src_weights = local_root / "hub" / slug / "snapshots" / "rev1" / "model.safetensors"
    src_weights.parent.mkdir(parents=True, exist_ok=True)
    src_weights.write_bytes(b"hello-weights-123456")

    ok = cache_staging.sync_repo_to_drive(
        repo_id, str(local_root), str(drive_root), min_drive_free_gb=0.0
    )
    assert ok is True

    manifest = drive_root / "manifests" / f"{slug}.manifest.json"
    assert manifest.is_file()
    data = json.loads(manifest.read_text(encoding="utf-8"))
    assert data["repo_id"] == repo_id
    assert len(data["files"]) == 1

    # Remove local cache and verify stage_from_drive_if_valid restores it cleanly
    shutil.rmtree(local_root)
    assert cache_staging.stage_from_drive_if_valid(repo_id, str(local_root), str(drive_root)) is True
    assert src_weights.read_bytes() == b"hello-weights-123456"

    # Corrupt Drive file size -> manifest check rejects stale/corrupt cache
    drive_weights = drive_root / "hub" / slug / "snapshots" / "rev1" / "model.safetensors"
    drive_weights.write_bytes(b"short")
    shutil.rmtree(local_root)
    assert cache_staging.stage_from_drive_if_valid(repo_id, str(local_root), str(drive_root)) is False


def test_cleanup_part_files_removes_registered_partials(tmp_path):
    part = tmp_path / "weights.safetensors.part"
    part.write_bytes(b"incomplete")
    cache_staging._register_part(str(part))
    cache_staging.cleanup_part_files()
    assert not part.exists()
    cache_staging._STOP_EVENT.clear()
