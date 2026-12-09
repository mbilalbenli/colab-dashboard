"""Disk-budgeted NVMe cache staging & atomic manifest-verified Google Drive sync.

Keeps local `<cache_root>/hub` Hugging Face layout intact so models run at full
local NVMe speed on Colab VMs, while reading/writing Google Drive asynchronously
via atomic `.part` -> `os.replace` swaps and a commit `manifest.json` written LAST.
"""

from __future__ import annotations

import atexit
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
import logging
import os
import shutil
import threading
import time
from typing import Callable, Dict, List, Optional, Tuple

logger = logging.getLogger("cache_staging")

_STOP_EVENT = threading.Event()
_ACTIVE_PART_FILES: set[str] = set()
_PART_LOCK = threading.Lock()
_ACTIVE_SYNC_THREADS: List[threading.Thread] = []


def enable_safe_hf_transfer() -> bool:
    """Enable `HF_HUB_ENABLE_HF_TRANSFER=1` ONLY when `hf_transfer` is importable."""
    try:
        available = importlib.util.find_spec("hf_transfer") is not None
    except Exception:
        available = False
    if available:
        os.environ["HF_HUB_ENABLE_HF_TRANSFER"] = "1"
        return True
    os.environ.pop("HF_HUB_ENABLE_HF_TRANSFER", None)
    return False


def repo_slug(repo_id: str) -> str:
    return "models--" + (repo_id or "").strip().replace("/", "--")


def should_use_nvme_staging(drive_cache_dir: Optional[str]) -> bool:
    if not drive_cache_dir:
        return False
    override = os.environ.get("COLAB_NVME_STAGING", "").strip()
    if override == "0":
        return False
    if override == "1":
        return True
    norm = os.path.normpath(drive_cache_dir.strip())
    return norm.startswith("/content/drive")


def resolve_effective_cache_dir(
    drive_cache_dir: Optional[str],
    min_free_gb: float = 20.0,
    local_root: str = "/tmp/local_cache",
) -> Tuple[Optional[str], Optional[str]]:
    """Return `(effective_cache_root, backing_drive_root)` respecting local NVMe space."""
    if not drive_cache_dir:
        return None, None
    cleaned = drive_cache_dir.strip()
    if not cleaned:
        return None, None
    if not should_use_nvme_staging(cleaned):
        return cleaned, None

    probe_path = local_root if os.path.exists(local_root) else os.path.dirname(local_root) or "/tmp"
    try:
        free_gb = shutil.disk_usage(probe_path).free / (1024.0 ** 3)
    except OSError:
        free_gb = 0.0

    if free_gb < min_free_gb:
        logger.warning(
            "Local NVMe free space %.1f GB < %.1f GB; using Drive cache directly at %s",
            free_gb,
            min_free_gb,
            cleaned,
        )
        return cleaned, None

    os.makedirs(os.path.join(local_root, "hub"), exist_ok=True)
    return local_root, cleaned


def _register_part(path: str) -> None:
    with _PART_LOCK:
        _ACTIVE_PART_FILES.add(path)


def _unregister_part(path: str) -> None:
    with _PART_LOCK:
        _ACTIVE_PART_FILES.discard(path)


def cleanup_part_files() -> None:
    _STOP_EVENT.set()
    with _PART_LOCK:
        paths = list(_ACTIVE_PART_FILES)
        _ACTIVE_PART_FILES.clear()
    for p in paths:
        try:
            if os.path.exists(p):
                os.remove(p)
        except OSError:
            pass


atexit.register(cleanup_part_files)


def _manifest_path(drive_cache_dir: str, repo_id: str) -> str:
    return os.path.join(drive_cache_dir, "manifests", f"{repo_slug(repo_id)}.manifest.json")


def _collect_repo_files(hub_dir: str, slug: str) -> List[Tuple[str, str, int]]:
    """Collect `(rel_path, resolved_src_path, size_bytes)` under `<hub_dir>/<slug>`."""
    repo_dir = os.path.join(hub_dir, slug)
    if not os.path.isdir(repo_dir):
        return []
    items: List[Tuple[str, str, int]] = []
    for root, _, files in os.walk(repo_dir, followlinks=True):
        for name in files:
            if name.endswith(".part") or name.endswith(".lock"):
                continue
            full = os.path.join(root, name)
            try:
                real = os.path.realpath(full)
                if not os.path.isfile(real):
                    continue
                size = os.path.getsize(real)
            except OSError:
                continue
            rel = os.path.relpath(full, repo_dir)
            items.append((rel, real, size))
    return items


def _atomic_copy_file(src: str, dst: str) -> None:
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    part = f"{dst}.part"
    _register_part(part)
    try:
        shutil.copy2(src, part)
        os.replace(part, dst)
    finally:
        _unregister_part(part)
        if os.path.exists(part):
            try:
                os.remove(part)
            except OSError:
                pass


def stage_from_drive_if_valid(
    repo_id: str,
    local_cache_dir: Optional[str],
    drive_cache_dir: Optional[str],
    max_workers: int = 6,
) -> bool:
    """Copy a manifest-verified repo cache from Drive to local NVMe. Returns True on hit."""
    if not local_cache_dir or not drive_cache_dir:
        return False
    m_path = _manifest_path(drive_cache_dir, repo_id)
    if not os.path.isfile(m_path):
        return False
    try:
        with open(m_path, "r", encoding="utf-8") as f:
            manifest = json.load(f)
    except Exception as exc:
        logger.warning("Failed reading cache manifest %s: %s", m_path, exc)
        return False

    files = manifest.get("files")
    if not isinstance(files, list) or not files:
        return False

    slug = repo_slug(repo_id)
    drive_repo = os.path.join(drive_cache_dir, "hub", slug)
    local_repo = os.path.join(local_cache_dir, "hub", slug)

    copy_jobs: List[Tuple[str, str]] = []
    for entry in files:
        rel = entry.get("rel")
        expected_size = entry.get("size")
        if not isinstance(rel, str) or not isinstance(expected_size, int):
            return False
        src = os.path.join(drive_repo, rel)
        try:
            if not os.path.isfile(src) or os.path.getsize(src) != expected_size:
                logger.info("Drive manifest mismatch for %s (%s); skipping pre-stage", repo_id, rel)
                return False
        except OSError:
            return False
        dst = os.path.join(local_repo, rel)
        if os.path.isfile(dst):
            try:
                if os.path.getsize(dst) == expected_size:
                    continue
            except OSError:
                pass
        copy_jobs.append((src, dst))

    if not copy_jobs:
        return True

    logger.info("Staging %d cached files for %s from Drive -> local NVMe...", len(copy_jobs), repo_id)
    try:
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            futures = [pool.submit(_atomic_copy_file, src, dst) for src, dst in copy_jobs]
            for fut in futures:
                fut.result()
        return True
    except Exception as exc:
        logger.warning("Failed staging %s from Drive: %s", repo_id, exc)
        return False


def sync_repo_to_drive(
    repo_id: str,
    local_cache_dir: str,
    drive_cache_dir: str,
    min_drive_free_gb: float = 2.0,
) -> bool:
    """Synchronously copy repo files to Drive atomically, writing `manifest.json` LAST."""
    slug = repo_slug(repo_id)
    local_hub = os.path.join(local_cache_dir, "hub")
    items = _collect_repo_files(local_hub, slug)
    if not items:
        return False

    try:
        os.makedirs(drive_cache_dir, exist_ok=True)
        free_bytes = shutil.disk_usage(drive_cache_dir).free
        needed_bytes = sum(sz for _, _, sz in items)
        if free_bytes < int(min_drive_free_gb * (1024 ** 3)):
            logger.warning(
                "Drive free space %.2f GB below minimum %.2f GB; skipping write-back for %s",
                free_bytes / (1024.0 ** 3),
                min_drive_free_gb,
                repo_id,
            )
            return False
        # Account only for missing/updated bytes
        drive_repo = os.path.join(drive_cache_dir, "hub", slug)
        missing_bytes = 0
        for rel, _, sz in items:
            dst = os.path.join(drive_repo, rel)
            if not (os.path.isfile(dst) and os.path.getsize(dst) == sz):
                missing_bytes += sz
        if missing_bytes > 0 and free_bytes < missing_bytes + int(0.5 * (1024 ** 3)):
            logger.warning(
                "Insufficient Drive quota for %s (need %.2f GB, free %.2f GB); skipping write-back",
                repo_id,
                needed_bytes / (1024.0 ** 3),
                free_bytes / (1024.0 ** 3),
            )
            return False
    except OSError as exc:
        logger.warning("Drive quota probe failed for %s: %s", repo_id, exc)
        return False

    drive_repo = os.path.join(drive_cache_dir, "hub", slug)
    manifest_entries: List[Dict[str, object]] = []
    for rel, real_src, sz in items:
        if _STOP_EVENT.is_set():
            return False
        dst = os.path.join(drive_repo, rel)
        already_ok = False
        try:
            already_ok = os.path.isfile(dst) and os.path.getsize(dst) == sz
        except OSError:
            already_ok = False
        if not already_ok:
            _atomic_copy_file(real_src, dst)
        manifest_entries.append({"rel": rel, "size": sz})

    if _STOP_EVENT.is_set():
        return False

    m_path = _manifest_path(drive_cache_dir, repo_id)
    os.makedirs(os.path.dirname(m_path), exist_ok=True)
    m_part = f"{m_path}.part"
    _register_part(m_part)
    try:
        with open(m_part, "w", encoding="utf-8") as f:
            json.dump(
                {
                    "repo_id": repo_id,
                    "updated_at": time.time(),
                    "files": manifest_entries,
                },
                f,
            )
        os.replace(m_part, m_path)
    finally:
        _unregister_part(m_part)
        if os.path.exists(m_part):
            try:
                os.remove(m_part)
            except OSError:
                pass
    logger.info("Drive cache manifest committed for %s (%d files)", repo_id, len(manifest_entries))
    return True


def sync_to_drive_async(
    repo_id: str,
    local_cache_dir: Optional[str],
    drive_cache_dir: Optional[str],
    min_drive_free_gb: float = 2.0,
) -> Optional[threading.Thread]:
    if not local_cache_dir or not drive_cache_dir:
        return None
    if os.path.normpath(local_cache_dir) == os.path.normpath(drive_cache_dir):
        return None

    def _runner() -> None:
        try:
            sync_repo_to_drive(
                repo_id,
                local_cache_dir,
                drive_cache_dir,
                min_drive_free_gb=min_drive_free_gb,
            )
        except Exception as exc:
            logger.warning("Background Drive sync failed for %s: %s", repo_id, exc)

    t = threading.Thread(target=_runner, name=f"drive-sync-{repo_slug(repo_id)[:24]}", daemon=True)
    t.start()
    _ACTIVE_SYNC_THREADS.append(t)
    return t


def start_dir_progress_watcher(
    target_dir: str,
    expected_bytes: Optional[int],
    callback: Callable[[float, str], None],
    label: str = "",
) -> threading.Event:
    """Emit periodic byte progress for `target_dir` so `hf_transfer` never freezes UI at 0%."""
    done = threading.Event()

    def _watch() -> None:
        last_bytes = -1
        while not done.wait(1.0):
            total = 0
            try:
                for root, _, files in os.walk(target_dir):
                    for fn in files:
                        try:
                            total += os.path.getsize(os.path.join(root, fn))
                        except OSError:
                            pass
            except OSError:
                pass
            if total != last_bytes and total > 0:
                last_bytes = total
                mb = total / (1024.0 * 1024.0)
                if expected_bytes and expected_bytes > 0:
                    pct = min(99.0, (total / float(expected_bytes)) * 100.0)
                else:
                    pct = min(95.0, max(1.0, (mb / 1024.0) * 10.0))
                callback(pct, f"{label} ({mb:.0f} MB)" if label else f"{mb:.0f} MB")

    t = threading.Thread(target=_watch, daemon=True)
    t.start()
    return done
