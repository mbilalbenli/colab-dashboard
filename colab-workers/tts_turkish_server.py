#!/usr/bin/env python3
"""OpenAI-compatible FastAPI multi-model Turkish TTS worker on Google Colab.

Supported verified Turkish TTS engines (dynamically switchable per request):
  1. chatterbox-multilingual-tr  (ResembleAI/chatterbox — native Turkish 'tr' + voice cloning)
  2. coqui-xtts-v2-tr            (coqui/XTTS-v2 — native Turkish 'tr' + voice cloning)
  3. f5-tts-turkish              (marduk-ra/F5-TTS-Turkish — fine-tuned Turkish + voice cloning)
  4. mms-tts-tur                 (facebook/mms-tts-tur — Meta VITS Turkish via transformers)
  5. piper-tr-dfki               (rhasspy/piper-voices — tr_TR-dfki-medium ONNX neural voice)

Endpoints:
  - GET  /health
  - GET  /v1/models
  - GET  /v1/voices
  - POST /v1/audio/speech  (returns WAV or MP3 bytes, optional reference_audio_b64 for cloning)
"""

from __future__ import annotations

import argparse
import base64
import gc
import importlib.util
import io
import json
import logging
import math
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import wave
from typing import Any, Callable, Dict, List, Optional, Tuple


def _parse_early_cache_dir(argv: Optional[List[str]] = None) -> str:
    args_list = sys.argv[1:] if argv is None else argv
    for idx, item in enumerate(args_list):
        if item == "--cache-dir" and idx + 1 < len(args_list):
            return args_list[idx + 1]
        if item.startswith("--cache-dir="):
            return item.split("=", 1)[1]
    return os.environ.get("HF_HOME", "")


def configure_cache_dirs(cache_dir: str) -> Optional[str]:
    cleaned = (cache_dir or "").strip()
    if not cleaned:
        return None
    hub_cache = os.path.join(cleaned, "hub")
    torch_cache = os.path.join(cleaned, "torch")
    xdg_cache = os.path.join(cleaned, "xdg")
    os.makedirs(cleaned, exist_ok=True)
    os.makedirs(hub_cache, exist_ok=True)
    os.makedirs(torch_cache, exist_ok=True)
    os.makedirs(xdg_cache, exist_ok=True)
    os.environ["HF_HOME"] = cleaned
    os.environ["HF_HUB_CACHE"] = hub_cache
    os.environ["HUGGINGFACE_HUB_CACHE"] = hub_cache
    os.environ["TRANSFORMERS_CACHE"] = hub_cache
    os.environ["TORCH_HOME"] = torch_cache
    os.environ["XDG_CACHE_HOME"] = xdg_cache
    tts_home = os.path.join(cleaned, "tts")
    os.environ["TTS_HOME"] = tts_home
    os.makedirs(tts_home, exist_ok=True)
    try:
        import cache_staging

        cache_staging.enable_safe_hf_transfer()
    except ImportError:
        pass
    return hub_cache


_EARLY_CACHE_DIR = _parse_early_cache_dir()
if _EARLY_CACHE_DIR:
    configure_cache_dirs(_EARLY_CACHE_DIR)

import numpy as np
import torch
import uvicorn
from fastapi import FastAPI
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import JSONResponse, Response
from pydantic import BaseModel, Field

try:
    from tqdm.auto import tqdm as _BaseTqdm
except ImportError:
    _BaseTqdm = None  # type: ignore[assignment,misc]

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [tts_turkish_server] %(levelname)s %(message)s",
)
logger = logging.getLogger("tts_turkish_server")


def emit_progress(
    stage: str,
    percent: Optional[float] = None,
    detail: Optional[str] = None,
) -> None:
    payload: Dict[str, Any] = {"stage": stage}
    if percent is not None:
        payload["percent"] = round(max(0.0, min(100.0, float(percent))), 1)
    if detail:
        payload["detail"] = detail
    print(f"[COLAB_PROGRESS] {json.dumps(payload, ensure_ascii=False)}", file=sys.stdout, flush=True)


def _make_colab_tqdm(
    progress_cb: Optional[Callable[[float, str], None]] = None,
) -> Any:
    if _BaseTqdm is None:
        return None

    class _ColabDownloadTqdm(_BaseTqdm):  # type: ignore[misc,valid-type]
        def __init__(self, *args: Any, **kwargs: Any) -> None:
            super().__init__(*args, **kwargs)
            self._last_emit_pct: float = -10.0
            self._last_emit_ts: float = 0.0

        def update(self, n: float = 1) -> Optional[bool]:
            res = super().update(n)
            total = getattr(self, "total", None)
            if total and total > 0:
                pct = (float(self.n) / float(total)) * 100.0
                now = time.monotonic()
                if pct >= 100.0 or (pct - self._last_emit_pct >= 2.0 and now - self._last_emit_ts >= 0.4):
                    self._last_emit_pct = pct
                    self._last_emit_ts = now
                    desc = str(getattr(self, "desc", "") or "tts model").strip()
                    if progress_cb is not None:
                        progress_cb(pct, desc)
                    else:
                        emit_progress("downloading_model", pct, desc)
            return res

    return _ColabDownloadTqdm


_ColabDownloadTqdm = _make_colab_tqdm()


def _error_json(status_code: int, message: str, err_type: str) -> JSONResponse:
    return JSONResponse(
        status_code=status_code,
        content={"error": {"message": message, "type": err_type}},
    )


def _ensure_ready_response(mgr: Any) -> Optional[JSONResponse]:
    if getattr(mgr, "lazy_mode", False):
        return None
    with mgr._progress_lock:
        loaded = mgr.loaded
        error = mgr.error
    if error is not None:
        return _error_json(500, error, "server_error")
    if not loaded:
        return _error_json(503, "Model still loading...", "service_unavailable")
    return None


def collect_system_resources() -> Dict[str, Any]:
    gpu_name: Optional[str] = None
    vram_used_mb: Optional[float] = None
    vram_total_mb: Optional[float] = None

    try:
        cuda_mod = getattr(torch, "cuda", None)
        is_avail_fn = getattr(cuda_mod, "is_available", None)
        if cuda_mod is not None and callable(is_avail_fn) and is_avail_fn():
            get_name_fn = getattr(cuda_mod, "get_device_name", None)
            if callable(get_name_fn):
                try:
                    raw_name = get_name_fn(0)
                    if isinstance(raw_name, str) and raw_name.strip():
                        gpu_name = raw_name.strip()
                except Exception:
                    pass

            get_props_fn = getattr(cuda_mod, "get_device_properties", None)
            props = None
            if callable(get_props_fn):
                try:
                    props = get_props_fn(0)
                except Exception:
                    props = None

            if gpu_name is None and props is not None:
                prop_name = getattr(props, "name", None)
                if isinstance(prop_name, str) and prop_name.strip():
                    gpu_name = prop_name.strip()

            mem_info_fn = getattr(cuda_mod, "mem_get_info", None)
            if callable(mem_info_fn):
                try:
                    free_b, total_b = mem_info_fn(0)
                    if total_b and float(total_b) > 0:
                        vram_total_mb = round(float(total_b) / 1048576.0, 1)
                        vram_used_mb = round(max(0.0, float(total_b) - float(free_b)) / 1048576.0, 1)
                except Exception:
                    pass

            if (vram_total_mb is None or vram_used_mb is None) and props is not None:
                total_mem = getattr(props, "total_memory", None)
                if total_mem and float(total_mem) > 0:
                    if vram_total_mb is None:
                        vram_total_mb = round(float(total_mem) / 1048576.0, 1)
                    alloc_fn = getattr(cuda_mod, "memory_allocated", None)
                    res_fn = getattr(cuda_mod, "memory_reserved", None)
                    if callable(alloc_fn) or callable(res_fn):
                        try:
                            alloc_b = float(alloc_fn(0)) if callable(alloc_fn) else 0.0
                        except Exception:
                            alloc_b = 0.0
                        try:
                            res_b = float(res_fn(0)) if callable(res_fn) else 0.0
                        except Exception:
                            res_b = 0.0
                        if vram_used_mb is None:
                            vram_used_mb = round(max(0.0, alloc_b, res_b) / 1048576.0, 1)
    except Exception:
        pass

    if gpu_name is None or vram_total_mb is None or vram_used_mb is None:
        try:
            proc = subprocess.run(
                [
                    "nvidia-smi",
                    "--query-gpu=name,memory.used,memory.total",
                    "--format=csv,noheader,nounits",
                ],
                capture_output=True,
                text=True,
                timeout=2.0,
                check=False,
            )
            if proc.returncode == 0 and proc.stdout:
                for line in proc.stdout.splitlines():
                    cleaned = line.strip()
                    if not cleaned:
                        continue
                    parts = [p.strip() for p in cleaned.split(",")]
                    if len(parts) >= 3:
                        raw_gpu, raw_used, raw_total = parts[0], parts[1], parts[2]
                        if gpu_name is None and raw_gpu and "n/a" not in raw_gpu.lower():
                            gpu_name = raw_gpu
                        if vram_used_mb is None and raw_used and "n/a" not in raw_used.lower():
                            try:
                                val = float(raw_used)
                                if math.isfinite(val) and val >= 0.0:
                                    vram_used_mb = round(val, 1)
                            except ValueError:
                                pass
                        if vram_total_mb is None and raw_total and "n/a" not in raw_total.lower():
                            try:
                                val = float(raw_total)
                                if math.isfinite(val) and val > 0.0:
                                    vram_total_mb = round(val, 1)
                            except ValueError:
                                pass
                    break
        except Exception:
            pass

    ram_used_mb: Optional[float] = None
    ram_total_mb: Optional[float] = None
    try:
        import psutil  # type: ignore[import-not-found]

        vm = psutil.virtual_memory()
        if vm.total and vm.total > 0:
            ram_total_mb = round(float(vm.total) / 1048576.0, 1)
            ram_used_mb = round(max(0.0, float(vm.total) - float(vm.available)) / 1048576.0, 1)
    except Exception:
        pass

    if ram_total_mb is None or ram_used_mb is None:
        try:
            meminfo: Dict[str, float] = {}
            with open("/proc/meminfo", "r", encoding="utf-8") as fh:
                for line in fh:
                    if ":" not in line:
                        continue
                    key, val_part = line.split(":", 1)
                    tokens = val_part.strip().split()
                    if not tokens:
                        continue
                    try:
                        meminfo[key.strip()] = float(tokens[0])
                    except ValueError:
                        continue
            total_kb = meminfo.get("MemTotal")
            if total_kb is not None and total_kb > 0:
                if ram_total_mb is None:
                    ram_total_mb = round(total_kb / 1024.0, 1)
                avail_kb = meminfo.get("MemAvailable")
                if avail_kb is None and "MemFree" in meminfo:
                    avail_kb = (
                        meminfo["MemFree"]
                        + meminfo.get("Buffers", 0.0)
                        + meminfo.get("Cached", 0.0)
                    )
                if avail_kb is not None and ram_used_mb is None:
                    ram_used_mb = round(max(0.0, total_kb - avail_kb) / 1024.0, 1)
        except Exception:
            pass

    if ram_total_mb is None and hasattr(os, "sysconf"):
        try:
            page_size = os.sysconf("SC_PAGE_SIZE")
            phys_pages = os.sysconf("SC_PHYS_PAGES")
            if page_size > 0 and phys_pages > 0:
                total_b = float(page_size) * float(phys_pages)
                ram_total_mb = round(total_b / 1048576.0, 1)
                if ram_used_mb is None:
                    try:
                        avail_pages = os.sysconf("SC_AVPHYS_PAGES")
                        if avail_pages >= 0:
                            avail_b = float(page_size) * float(avail_pages)
                            ram_used_mb = round(max(0.0, total_b - avail_b) / 1048576.0, 1)
                    except (ValueError, OSError):
                        pass
        except (ValueError, OSError):
            pass

    disk_used_gb: Optional[float] = None
    disk_total_gb: Optional[float] = None
    try:
        disk_target = "/content" if os.path.exists("/content") else "/"
        usage = shutil.disk_usage(disk_target)
        if usage.total > 0:
            disk_total_gb = round(float(usage.total) / (1024.0 ** 3), 2)
            disk_used_gb = round(float(usage.used) / (1024.0 ** 3), 2)
    except OSError:
        pass

    raw_cpu = os.cpu_count()
    cpu_cores: Optional[int] = int(raw_cpu) if isinstance(raw_cpu, int) and raw_cpu >= 1 else None

    return {
        "gpu_name": gpu_name,
        "gpu_model": gpu_name,
        "vram_used_mb": vram_used_mb,
        "vram_total_mb": vram_total_mb,
        "vram_used_gb": round(vram_used_mb / 1024.0, 2) if vram_used_mb is not None else None,
        "vram_total_gb": round(vram_total_mb / 1024.0, 2) if vram_total_mb is not None else None,
        "ram_used_mb": ram_used_mb,
        "ram_total_mb": ram_total_mb,
        "ram_used_gb": round(ram_used_mb / 1024.0, 2) if ram_used_mb is not None else None,
        "ram_total_gb": round(ram_total_mb / 1024.0, 2) if ram_total_mb is not None else None,
        "disk_used_gb": disk_used_gb,
        "disk_total_gb": disk_total_gb,
        "cpu_cores": cpu_cores,
    }


ENGINE_PIP_PACKAGES: Dict[str, Tuple[str, Optional[str]]] = {
    "chatterbox": ("chatterbox", "chatterbox-tts"),
    "xtts_v2": ("TTS", "coqui-tts"),
    "f5_tts_tr": ("f5_tts", "f5-tts"),
    "piper_tr": ("piper", "piper-tts"),
    "mms_tur": ("transformers", None),
}


def _ensure_engine_package(engine: str) -> None:
    spec_info = ENGINE_PIP_PACKAGES.get(engine)
    if spec_info is None:
        return
    mod_name, pkg_name = spec_info
    if pkg_name is None:
        return
    if importlib.util.find_spec(mod_name) is not None:
        return
    logger.info("Installing missing TTS engine dependency '%s' for '%s'", pkg_name, engine)
    emit_progress("installing_deps", None, f"Installing {pkg_name}...")
    proc = subprocess.run(
        [sys.executable, "-m", "pip", "install", "-q", pkg_name],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        err_text = (proc.stderr or proc.stdout or "").strip()
        raise RuntimeError(
            f"Failed to install TTS package '{pkg_name}' for engine '{engine}': {err_text}"
        )


ENGINE_ALIASES: Dict[str, str] = {
    "chatterbox-multilingual-tr": "chatterbox",
    "resembleai/chatterbox": "chatterbox",
    "chatterbox": "chatterbox",
    "coqui-xtts-v2-tr": "xtts_v2",
    "coqui/xtts-v2": "xtts_v2",
    "xtts_v2": "xtts_v2",
    "xtts-v2": "xtts_v2",
    "f5-tts-turkish": "f5_tts_tr",
    "marduk-ra/f5-tts-turkish": "f5_tts_tr",
    "f5_tts_tr": "f5_tts_tr",
    "mms-tts-tur": "mms_tur",
    "facebook/mms-tts-tur": "mms_tur",
    "mms_tur": "mms_tur",
    "piper-tr-dfki": "piper_tr",
    "rhasspy/piper-voices": "piper_tr",
    "piper_tr": "piper_tr",
    "tr_tr-dfki-medium": "piper_tr",
}

CATALOG_MODELS: List[Dict[str, Any]] = [
    {
        "id": "chatterbox-multilingual-tr",
        "name": "Chatterbox Multilingual (Turkish + Voice Clone)",
        "hf_repo": "ResembleAI/chatterbox",
        "engine": "chatterbox",
        "supports_voice_clone": True,
        "voices": ["default"],
    },
    {
        "id": "coqui-xtts-v2-tr",
        "name": "Coqui XTTS-v2 (Turkish + Voice Clone)",
        "hf_repo": "coqui/XTTS-v2",
        "engine": "xtts_v2",
        "supports_voice_clone": True,
        "voices": [
            "Claribel Dervla",
            "Daisy Studious",
            "Gracie Wise",
            "Tammie Ema",
            "Alison Dietlinde",
            "Andrew Chipper",
            "Badr Odhiambo",
            "Damien Black",
        ],
    },
    {
        "id": "f5-tts-turkish",
        "name": "F5-TTS Turkish (Fine-Tuned + Voice Clone)",
        "hf_repo": "marduk-ra/F5-TTS-Turkish",
        "engine": "f5_tts_tr",
        "supports_voice_clone": True,
        "voices": ["default"],
    },
    {
        "id": "mms-tts-tur",
        "name": "Meta MMS-TTS Turkish (Fast VITS)",
        "hf_repo": "facebook/mms-tts-tur",
        "engine": "mms_tur",
        "supports_voice_clone": False,
        "voices": ["mms-tur"],
    },
    {
        "id": "piper-tr-dfki",
        "name": "Piper Turkish (DFKI Medium ONNX)",
        "hf_repo": "rhasspy/piper-voices",
        "engine": "piper_tr",
        "supports_voice_clone": False,
        "voices": ["tr_TR-dfki-medium"],
    },
]


class SpeechRequest(BaseModel):
    model: Optional[str] = None
    input: str = Field(..., min_length=1)
    voice: Optional[str] = "default"
    response_format: str = Field(default="wav")
    speed: float = Field(default=1.0, ge=0.5, le=2.0)
    reference_audio_b64: Optional[str] = None
    reference_text: Optional[str] = None


def resolve_engine(model_name: Optional[str], default_model: str) -> str:
    raw = (model_name or default_model).strip().lower()
    if raw in ENGINE_ALIASES:
        return ENGINE_ALIASES[raw]
    if "chatterbox" in raw:
        return "chatterbox"
    if "xtts" in raw:
        return "xtts_v2"
    if "f5" in raw:
        return "f5_tts_tr"
    if "mms" in raw:
        return "mms_tur"
    if "piper" in raw or "dfki" in raw:
        return "piper_tr"
    raise ValueError(
        f"Unknown Turkish TTS model '{model_name}'. Supported: "
        "chatterbox-multilingual-tr, coqui-xtts-v2-tr, f5-tts-turkish, mms-tts-tur, piper-tr-dfki"
    )


def float32_to_wav_bytes(audio: np.ndarray, sample_rate: int) -> bytes:
    arr = np.asarray(audio, dtype=np.float32).squeeze()
    arr = np.clip(arr, -1.0, 1.0)
    pcm16 = (arr * 32767.0).astype(np.int16)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm16.tobytes())
    return buf.getvalue()


def wav_bytes_to_mp3(wav_bytes: bytes) -> bytes:
    proc = subprocess.run(
        ["ffmpeg", "-y", "-f", "wav", "-i", "pipe:0", "-f", "mp3", "-b:a", "192k", "pipe:1"],
        input=wav_bytes,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"ffmpeg MP3 conversion failed: {proc.stderr.decode(errors='ignore')}")
    return proc.stdout


def decode_reference_audio(b64_data: str) -> str:
    raw = b64_data.split(",", 1)[-1] if b64_data.startswith("data:") else b64_data
    audio_bytes = base64.b64decode(raw)
    tmp = tempfile.NamedTemporaryFile(suffix=".wav", delete=False)
    tmp.write(audio_bytes)
    tmp.flush()
    tmp.close()
    return tmp.name


class TurkishTTSManager:
    def __init__(
        self,
        default_model: str,
        lazy_mode: bool = False,
        cache_dir: Optional[str] = None,
    ) -> None:
        self.default_model = default_model
        self.lazy_mode = lazy_mode
        self.cache_dir = (cache_dir or "").strip() or None
        self.active_engine: Optional[str] = None
        self.engine_obj: Any = None
        self.device: str = "cuda" if torch.cuda.is_available() else "cpu"
        self.loaded: bool = False
        self.stage: str = "starting"
        self.percent: float = 0.0
        self.detail: str = f"Starting {default_model}"
        self.error: Optional[str] = None
        self._lock = threading.Lock()
        self._progress_lock = threading.Lock()

    def _set_progress(
        self,
        stage: str,
        percent: Optional[float] = None,
        detail: Optional[str] = None,
        error: Optional[str] = None,
        emit_log: bool = True,
    ) -> None:
        with self._progress_lock:
            self.stage = stage
            if percent is not None:
                self.percent = round(max(0.0, min(100.0, float(percent))), 1)
            if detail is not None:
                self.detail = detail
            if error is not None:
                self.error = error
            elif stage == "ready":
                self.error = None
        if emit_log:
            log_stage = "downloading_model" if stage == "downloading" else stage
            emit_progress(log_stage, percent, detail)

    def get_health(self) -> Dict[str, Any]:
        with self._progress_lock:
            loaded = self.loaded
            error = self.error
            stage = self.stage
            percent = self.percent
            detail = self.detail
        status = "ok" if loaded else ("error" if error is not None else "loading")
        return {
            "status": status,
            "service": "tts_tr",
            "model": self.default_model,
            "loaded": loaded,
            "stage": stage,
            "percent": percent,
            "detail": detail,
            "error": error,
            "device": self.device,
            "default_model": self.default_model,
            "active_engine": self.active_engine,
            "available_engines": [m["id"] for m in CATALOG_MODELS],
            "resources": collect_system_resources(),
        }

    def preload_default(self) -> None:
        engine = resolve_engine(self.default_model, self.default_model)
        with self._lock:
            self._load_engine_unlocked(engine)

    def _safe_load(self) -> None:
        try:
            self.preload_default()
        except Exception as exc:
            logger.exception("Background TTS preload failed")
            with self._progress_lock:
                self.loaded = False
                self.error = str(exc)
            self._set_progress("error", None, str(exc), error=str(exc), emit_log=False)

    def start_background_load(self) -> threading.Thread:
        thread = threading.Thread(target=self._safe_load, daemon=True)
        thread.start()
        return thread

    def _unload_current(self) -> None:
        if self.engine_obj is not None:
            logger.info("Unloading TTS engine: %s", self.active_engine)
            self.engine_obj = None
            self.active_engine = None
            with self._progress_lock:
                self.loaded = False
            gc.collect()
            if torch.cuda.is_available():
                torch.cuda.empty_cache()

    def _resolve_hub_cache_dir(self) -> Optional[str]:
        raw = (
            self.cache_dir
            or os.environ.get("COLAB_DRIVE_CACHE_ROOT")
            or os.environ.get("HF_HOME")
            or ""
        ).strip()
        if raw:
            try:
                import cache_staging

                eff, backing = cache_staging.resolve_effective_cache_dir(raw, min_free_gb=8.0)
                if backing:
                    self._backing_drive_dir = backing
                    self.cache_dir = eff
                    return configure_cache_dirs(eff or raw)
            except ImportError:
                pass
            if self.cache_dir:
                return configure_cache_dirs(self.cache_dir)
        env_hub = (
            os.environ.get("HF_HUB_CACHE")
            or os.environ.get("HUGGINGFACE_HUB_CACHE")
            or ""
        ).strip()
        if env_hub:
            os.makedirs(env_hub, exist_ok=True)
            return env_hub
        env_home = (os.environ.get("HF_HOME") or "").strip()
        if env_home:
            return configure_cache_dirs(env_home)
        return None

    def _load_engine_unlocked(self, engine: str) -> Any:
        if self.active_engine == engine and self.engine_obj is not None:
            return self.engine_obj

        self._unload_current()
        with self._progress_lock:
            self.error = None
        hub_cache = self._resolve_hub_cache_dir()
        logger.info("Loading Turkish TTS engine '%s' on %s (cache_dir=%s)", engine, self.device, hub_cache)

        try:
            self._set_progress("loading_model", 5.0, f"Checking dependencies for {engine}")
            _ensure_engine_package(engine)
            self._set_progress("downloading", 0.0, engine)

            backing_drive = getattr(self, "_backing_drive_dir", None)
            eff_root = self.cache_dir or os.environ.get("HF_HOME")
            engine_repos = {
                "chatterbox": ["ResembleAI/chatterbox"],
                "f5_tts_tr": ["marduk-ra/F5-TTS-Turkish", "charactr/vocos-mel-24khz"],
                "mms_tur": ["facebook/mms-tts-tur"],
                "piper_tr": ["rhasspy/piper-voices"],
            }.get(engine, [])
            if backing_drive and eff_root:
                try:
                    import cache_staging

                    for r in engine_repos:
                        cache_staging.stage_from_drive_if_valid(r, eff_root, backing_drive)
                except ImportError:
                    pass

            tqdm_cls = _make_colab_tqdm(
                lambda pct, desc: self._set_progress("downloading", pct, desc)
            )

            if engine == "chatterbox":
                from huggingface_hub import snapshot_download

                dl_kwargs: Dict[str, Any] = {"repo_id": "ResembleAI/chatterbox"}
                if hub_cache is not None:
                    dl_kwargs["cache_dir"] = hub_cache
                if tqdm_cls is not None:
                    dl_kwargs["tqdm_class"] = tqdm_cls
                snapshot_download(**dl_kwargs)
                self._set_progress("downloading", 100.0, "ResembleAI/chatterbox")
                self._set_progress("loading_model", 25.0, "ResembleAI/chatterbox")

                from chatterbox.mtl_tts import ChatterboxMultilingualTTS

                try:
                    self.engine_obj = ChatterboxMultilingualTTS.from_pretrained(device=self.device)
                except Exception as cb_exc:
                    err_lower = str(cb_exc).lower()
                    if any(
                        n in err_lower
                        for n in ("safetensor", "truncated", "unexpected eof", "deserializing")
                    ):
                        dl_kwargs["force_download"] = True
                        snapshot_download(**dl_kwargs)
                        self.engine_obj = ChatterboxMultilingualTTS.from_pretrained(device=self.device)
                    else:
                        raise

            elif engine == "xtts_v2":
                os.environ.setdefault("COQUI_TOS_AGREED", "1")
                self._set_progress("downloading", 50.0, "coqui/XTTS-v2")
                self._set_progress("loading_model", 25.0, "coqui/XTTS-v2")

                from TTS.api import TTS

                self.engine_obj = TTS("tts_models/multilingual/multi-dataset/xtts_v2").to(self.device)
                self._set_progress("downloading", 100.0, "coqui/XTTS-v2")

            elif engine == "f5_tts_tr":
                from f5_tts.api import F5TTS
                from huggingface_hub import hf_hub_download

                hub_dl_kwargs: Dict[str, Any] = {}
                if hub_cache is not None:
                    hub_dl_kwargs["cache_dir"] = hub_cache
                self._set_progress("downloading", 15.0, "f5_tts_turkish_1000000.safetensors")
                ckpt_path = hf_hub_download(
                    repo_id="marduk-ra/F5-TTS-Turkish",
                    filename="f5_tts_turkish_1000000.safetensors",
                    **hub_dl_kwargs,
                )
                self._set_progress("downloading", 85.0, "vocab.txt")
                vocab_path = hf_hub_download(
                    repo_id="marduk-ra/F5-TTS-Turkish",
                    filename="vocab.txt",
                    **hub_dl_kwargs,
                )
                self._set_progress("downloading", 100.0, "marduk-ra/F5-TTS-Turkish")
                self._set_progress("loading_model", 30.0, "marduk-ra/F5-TTS-Turkish")
                try:
                    self.engine_obj = F5TTS(
                        ckpt_file=ckpt_path,
                        vocab_file=vocab_path,
                        device=self.device,
                    )
                except Exception as f5_exc:
                    err_lower = str(f5_exc).lower()
                    if any(
                        n in err_lower
                        for n in ("safetensor", "truncated", "unexpected eof", "deserializing")
                    ):
                        ckpt_path = hf_hub_download(
                            repo_id="marduk-ra/F5-TTS-Turkish",
                            filename="f5_tts_turkish_1000000.safetensors",
                            force_download=True,
                            **hub_dl_kwargs,
                        )
                        self.engine_obj = F5TTS(
                            ckpt_file=ckpt_path,
                            vocab_file=vocab_path,
                            device=self.device,
                        )
                    else:
                        raise

            elif engine == "mms_tur":
                from huggingface_hub import snapshot_download
                from transformers import AutoTokenizer, VitsModel

                dl_kwargs = {"repo_id": "facebook/mms-tts-tur"}
                if hub_cache is not None:
                    dl_kwargs["cache_dir"] = hub_cache
                if tqdm_cls is not None:
                    dl_kwargs["tqdm_class"] = tqdm_cls
                local_dir = snapshot_download(**dl_kwargs)
                self._set_progress("downloading", 100.0, "facebook/mms-tts-tur")
                self._set_progress("loading_model", 35.0, "facebook/mms-tts-tur")

                pt_kwargs: Dict[str, Any] = {}
                if hub_cache is not None:
                    pt_kwargs["cache_dir"] = hub_cache
                tokenizer = AutoTokenizer.from_pretrained(local_dir, **pt_kwargs)
                model = VitsModel.from_pretrained(local_dir, **pt_kwargs).to(self.device)
                model.eval()
                self.engine_obj = (model, tokenizer)

            elif engine == "piper_tr":
                from huggingface_hub import hf_hub_download
                from piper import PiperVoice

                hub_dl_kwargs = {}
                if hub_cache is not None:
                    hub_dl_kwargs["cache_dir"] = hub_cache
                self._set_progress("downloading", 25.0, "tr_TR-dfki-medium.onnx")
                onnx_path = hf_hub_download(
                    repo_id="rhasspy/piper-voices",
                    filename="tr/tr_TR/dfki/medium/tr_TR-dfki-medium.onnx",
                    **hub_dl_kwargs,
                )
                self._set_progress("downloading", 85.0, "tr_TR-dfki-medium.onnx.json")
                hf_hub_download(
                    repo_id="rhasspy/piper-voices",
                    filename="tr/tr_TR/dfki/medium/tr_TR-dfki-medium.onnx.json",
                    **hub_dl_kwargs,
                )
                self._set_progress("downloading", 100.0, "tr_TR-dfki-medium")
                self._set_progress("loading_model", 40.0, "tr_TR-dfki-medium")
                self.engine_obj = PiperVoice.load(onnx_path)

            else:
                raise ValueError(f"Unsupported engine: {engine}")

            self.active_engine = engine
            with self._progress_lock:
                self.loaded = True
            if backing_drive and eff_root:
                try:
                    import cache_staging

                    for r in engine_repos:
                        cache_staging.sync_to_drive_async(r, eff_root, backing_drive)
                except ImportError:
                    pass
            self._set_progress("loading_model", 100.0, engine)
            self._set_progress("ready", 100.0, engine)
            logger.info("Engine '%s' loaded successfully", engine)
            return self.engine_obj
        except Exception as exc:
            with self._progress_lock:
                self.loaded = False
            self._set_progress("error", None, str(exc), error=str(exc))
            raise

    def synthesize(self, req: SpeechRequest) -> Tuple[bytes, str]:
        engine = resolve_engine(req.model, self.default_model)
        ref_path: Optional[str] = None
        if req.reference_audio_b64:
            ref_path = decode_reference_audio(req.reference_audio_b64)

        try:
            with self._lock:
                obj = self._load_engine_unlocked(engine)

                if engine == "chatterbox":
                    gen_kwargs: Dict[str, Any] = {"language_id": "tr"}
                    if ref_path:
                        gen_kwargs["audio_prompt_path"] = ref_path
                    wav_tensor = obj.generate(req.input, **gen_kwargs)
                    wav_bytes = float32_to_wav_bytes(wav_tensor.detach().cpu().numpy(), int(obj.sr))

                elif engine == "xtts_v2":
                    if ref_path:
                        wav = obj.tts(text=req.input, speaker_wav=ref_path, language="tr")
                    else:
                        speaker = (
                            req.voice
                            if req.voice and req.voice not in ("default", "default_tr", "alloy", "")
                            else "Claribel Dervla"
                        )
                        wav = obj.tts(text=req.input, speaker=speaker, language="tr")
                    wav_bytes = float32_to_wav_bytes(np.asarray(wav, dtype=np.float32), 24000)

                elif engine == "f5_tts_tr":
                    if not ref_path:
                        raise ValueError(
                            "F5-TTS Turkish requires 'reference_audio_b64' (3-10s Turkish reference clip) for voice cloning."
                        )
                    wav, sr, _ = obj.infer(
                        ref_file=ref_path,
                        ref_text=req.reference_text or "",
                        gen_text=req.input,
                        speed=req.speed,
                    )
                    wav_bytes = float32_to_wav_bytes(np.asarray(wav, dtype=np.float32), int(sr))

                elif engine == "mms_tur":
                    model, tokenizer = obj
                    inputs = tokenizer(req.input, return_tensors="pt").to(self.device)
                    with torch.inference_mode():
                        waveform = model(**inputs).waveform[0].detach().cpu().numpy()
                    wav_bytes = float32_to_wav_bytes(waveform, int(model.config.sampling_rate))

                elif engine == "piper_tr":
                    buf = io.BytesIO()
                    with wave.open(buf, "wb") as wf:
                        if hasattr(obj, "synthesize_wav"):
                            obj.synthesize_wav(req.input, wf)
                        else:
                            obj.synthesize(req.input, wf)
                    wav_bytes = buf.getvalue()

                else:
                    raise ValueError(f"Unsupported engine: {engine}")
        except Exception:
            if torch.cuda.is_available():
                torch.cuda.empty_cache()
            raise
        finally:
            if ref_path and os.path.exists(ref_path):
                try:
                    os.unlink(ref_path)
                except OSError:
                    pass

        fmt = req.response_format.lower()
        if fmt == "mp3":
            return wav_bytes_to_mp3(wav_bytes), "audio/mpeg"
        return wav_bytes, "audio/wav"


manager: Optional[TurkishTTSManager] = None

app = FastAPI(title="Colab Dashboard — Turkish Multi-Model TTS Worker", version="1.0.0")
app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_methods=["*"],
    allow_headers=["*"],
)


@app.middleware("http")
async def _correlated_request_log(request, call_next):
    """Logs one line per non-health request tagged with the gateway's x-request-id."""
    req_id = request.headers.get("x-request-id", "")[:64] or "-"
    started = time.monotonic()
    try:
        response = await call_next(request)
    except Exception:
        logger.exception(
            "request failed req_id=%s %s %s", req_id, request.method, request.url.path
        )
        raise
    if request.url.path != "/health":
        ms = int((time.monotonic() - started) * 1000)
        level = logging.WARNING if response.status_code >= 400 else logging.INFO
        logger.log(
            level,
            "request req_id=%s %s %s status=%d ms=%d",
            req_id,
            request.method,
            request.url.path,
            response.status_code,
            ms,
        )
    if req_id != "-":
        response.headers["x-request-id"] = req_id
    return response


@app.get("/health")
def health() -> Dict[str, Any]:
    assert manager is not None
    return manager.get_health()


@app.get("/v1/models")
def list_models() -> Dict[str, Any]:
    now = int(time.time())
    return {
        "object": "list",
        "data": [
            {
                "id": m["id"],
                "hf_repo": m["hf_repo"],
                "object": "model",
                "created": now,
                "owned_by": "colab-dashboard",
                "supports_voice_clone": m["supports_voice_clone"],
            }
            for m in CATALOG_MODELS
        ],
    }


def _resolve_catalog_entry(model_name: Optional[str]) -> Dict[str, Any]:
    raw = (model_name or (manager.default_model if manager else "chatterbox-multilingual-tr")).strip()
    lower = raw.lower()
    for entry in CATALOG_MODELS:
        if entry["id"].lower() == lower or entry["hf_repo"].lower() == lower:
            return entry
    try:
        eng = resolve_engine(raw, raw)
        for entry in CATALOG_MODELS:
            if entry["engine"] == eng:
                return entry
    except ValueError:
        pass
    return CATALOG_MODELS[0]


@app.get("/v1/voices")
def list_voices(model: Optional[str] = None) -> Dict[str, Any]:
    target = _resolve_catalog_entry(model)
    return {
        "model_id": target["id"],
        "default_voice": target["voices"][0],
        "voices": [
            {
                "model_id": m["id"],
                "name": m["name"],
                "default_voice": m["voices"][0],
                "voices": m["voices"],
                "supports_voice_clone": m["supports_voice_clone"],
            }
            for m in CATALOG_MODELS
        ],
    }


@app.post("/v1/audio/speech")
def create_speech(req: SpeechRequest) -> Response:
    assert manager is not None
    not_ready = _ensure_ready_response(manager)
    if not_ready is not None:
        return not_ready
    try:
        audio_bytes, content_type = manager.synthesize(req)
        return Response(content=audio_bytes, media_type=content_type)
    except ValueError as exc:
        return _error_json(400, str(exc), "invalid_request_error")
    except Exception as exc:
        logger.exception("Turkish TTS synthesis error")
        return _error_json(500, str(exc), "server_error")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="OpenAI-compatible Turkish TTS Colab worker")
    parser.add_argument(
        "--model",
        default=os.environ.get("MODEL_REPO", "chatterbox-multilingual-tr"),
    )
    parser.add_argument("--cache-dir", default=os.environ.get("HF_HOME", ""))
    parser.add_argument("--host", default=os.environ.get("HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("PORT", "8003")))
    parser.add_argument("--preload", action="store_true", help="Preload default engine at startup (default)")
    parser.add_argument("--lazy", action="store_true", help="Defer model load until first request")
    return parser.parse_args()


def main() -> None:
    global manager
    args = parse_args()
    if args.cache_dir:
        configure_cache_dirs(args.cache_dir)

    manager = TurkishTTSManager(
        default_model=args.model,
        lazy_mode=args.lazy,
        cache_dir=args.cache_dir or None,
    )
    if not args.lazy:
        manager.start_background_load()

    uvicorn.run(app, host=args.host, port=args.port, log_level="info")


if __name__ == "__main__":
    main()
