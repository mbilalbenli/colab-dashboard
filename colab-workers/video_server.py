#!/usr/bin/env python3
"""Colab video generation worker. The dashboard owns the public /openai prefix."""

from __future__ import annotations

import argparse
import asyncio
import base64
import gc
import hmac
import io
import json
import logging
import os
import secrets
import shutil
import subprocess
import tempfile
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from fastapi import FastAPI, Request
from fastapi.concurrency import run_in_threadpool
from fastapi.responses import JSONResponse
from PIL import Image, ImageOps
from starlette.requests import ClientDisconnect

SERVICE = "video"
MODEL_ID = "wan-2.2-ti2v-5b"
MODEL_REPO = "Wan-AI/Wan2.2-TI2V-5B-Diffusers"
WAN_SIZES = ("832x480", "480x832", "640x640")
I2V_MODEL = "wan-2.2-i2v-a14b"
T2V_MODEL = "wan-2.2-t2v-a14b"
MINIMAX = "minimax-h3"
FLASH = "hyperflow-h3-flash"
SANA_25 = "sana-video-2.5"
SANA_20 = "sana-video-2.0"
H3_SIZES = ("1344x768", "768x1344")
OUTPUT_FPS = (24, 30, 48, 60)


@dataclass(frozen=True)
class ModelSpec:
    repo: str
    fps: int
    steps: int
    guidance: float = 0.0
    guidance_2: float | None = None
    sizes: tuple[str, ...] = WAN_SIZES
    counts: tuple[int, ...] = (49, 81, 121)


MODELS = {
    MINIMAX: ModelSpec("MiniMaxAI/MiniMax-H3", 24, 50, sizes=H3_SIZES, counts=(124,)),
    FLASH: ModelSpec("VideoRebirthAI/hyperflow-h3-flash", 24, 6, sizes=H3_SIZES, counts=(124,)),
    SANA_25: ModelSpec("Efficient-Large-Model/SANA-Video_2.5", 24, 8, sizes=("1344x768",), counts=(120,)),
    SANA_20: ModelSpec("Efficient-Large-Model/SANA-Video_2.0_5B_720p_4step", 16, 4, sizes=("1280x736",), counts=(81,)),
    MODEL_ID: ModelSpec(MODEL_REPO, 24, 50, 5.0),
    I2V_MODEL: ModelSpec("Wan-AI/Wan2.2-I2V-A14B-Diffusers", 16, 40, 3.5),
    T2V_MODEL: ModelSpec("Wan-AI/Wan2.2-T2V-A14B-Diffusers", 16, 40, 4.0, 3.0),
}
MAX_SEED = 2**31 - 1
MAX_IMAGE_BYTES = 8 * 1024 * 1024
MAX_IMAGE_PIXELS = 16_777_216
MAX_IMAGE_EDGE = 8192
MAX_BASE64 = 4 * ((MAX_IMAGE_BYTES + 2) // 3)
MAX_BODY = MAX_BASE64 + 32 * 1024
MAX_MP4 = 32 * 1024 * 1024
ENCODE_TIMEOUT = 120
IMAGE_TYPES = {"image/png": "PNG", "image/jpeg": "JPEG", "image/webp": "WEBP"}
logger = logging.getLogger("video_server")


class InvalidRequest(ValueError):
    pass


class BodyTooLarge(InvalidRequest):
    pass


def error_response(status: int, message: str, kind: str) -> JSONResponse:
    return JSONResponse({"error": {"message": message, "type": kind}}, status_code=status)


def configure_cache_dirs(cache_dir: str) -> str | None:
    if not cache_dir.strip():
        return None
    root = Path(cache_dir.strip()).expanduser().absolute()
    paths = {
        "HF_HOME": root,
        "HF_HUB_CACHE": root / "hub",
        "HUGGINGFACE_HUB_CACHE": root / "hub",
        "TRANSFORMERS_CACHE": root / "hub",
        "TORCH_HOME": root / "torch",
        "XDG_CACHE_HOME": root / "xdg",
    }
    for key, path in paths.items():
        path.mkdir(parents=True, exist_ok=True)
        os.environ[key] = str(path)
    return str(paths["HF_HUB_CACHE"])


def decode_image(value: str, size: tuple[int, int]) -> Image.Image:
    if len(value) > MAX_BASE64 + 32:
        raise InvalidRequest("Image exceeds the 8 MiB limit.")
    encoded = value
    expected_format = None
    if value.startswith("data:"):
        header, _, encoded = value[5:].partition(",")
        mime, _, encoding = header.lower().partition(";")
        expected_format = IMAGE_TYPES.get(mime)
        if expected_format is None or encoding != "base64":
            raise InvalidRequest("Expected a PNG, JPEG or WebP base64 data URI.")
    if not encoded or len(encoded) > MAX_BASE64:
        raise InvalidRequest("Image is empty or exceeds the 8 MiB limit.")
    try:
        raw = base64.b64decode(encoded, validate=True)
    except ValueError:
        raise InvalidRequest("Image is not valid base64.") from None
    if len(raw) > MAX_IMAGE_BYTES:
        raise InvalidRequest("Image exceeds the 8 MiB limit.")

    try:
        with Image.open(io.BytesIO(raw), formats=list(IMAGE_TYPES.values())) as source:
            if expected_format is not None and source.format != expected_format:
                raise InvalidRequest("Image format does not match its data URI.")
            if max(source.size) > MAX_IMAGE_EDGE or source.width * source.height > MAX_IMAGE_PIXELS:
                raise InvalidRequest("Image dimensions exceed the decoded image limit.")
            if getattr(source, "is_animated", False):
                raise InvalidRequest("Expected a single still image.")
            source.verify()
        with Image.open(io.BytesIO(raw), formats=list(IMAGE_TYPES.values())) as source:
            rgba = ImageOps.exif_transpose(source).convert("RGBA")
            scale = min(size[0] / rgba.width, size[1] / rgba.height)
            fitted_size = (max(1, round(rgba.width * scale)), max(1, round(rgba.height * scale)))
            fitted = rgba.resize(fitted_size, Image.Resampling.LANCZOS)
            canvas = Image.new("RGB", size)
            offset = ((size[0] - fitted.width) // 2, (size[1] - fitted.height) // 2)
            canvas.paste(fitted, offset, fitted)
            return canvas
    except InvalidRequest:
        raise
    except (OSError, SyntaxError, ValueError, OverflowError, Image.DecompressionBombError):
        raise InvalidRequest("Image could not be decoded as PNG, JPEG or WebP.") from None


async def read_payload(request: Request) -> dict:
    length = request.headers.get("content-length")
    if length is not None:
        if not length.isascii() or not length.isdecimal():
            raise InvalidRequest("Invalid Content-Length.")
        if len(length) > 12 or int(length) > MAX_BODY:
            raise BodyTooLarge("Request body is too large.")
    body = bytearray()
    try:
        async with asyncio.timeout(30):
            async for chunk in request.stream():
                if len(body) + len(chunk) > MAX_BODY:
                    raise BodyTooLarge("Request body is too large.")
                body.extend(chunk)
        payload = json.loads(body)
    except (ValueError, RecursionError, ClientDisconnect) as exc:
        if isinstance(exc, InvalidRequest):
            raise
        raise InvalidRequest("Expected a JSON object.") from None
    if not isinstance(payload, dict):
        raise InvalidRequest("Expected a JSON object.")
    return payload


def output_frame_count(count: int, source_fps: int, fps: int) -> int:
    return (2 * count * fps + source_fps) // (2 * source_fps)


def encode_mp4(
    frames: list[Image.Image], size: tuple[int, int], count: int, source_fps: int, fps: int,
) -> str:
    from imageio_ffmpeg import get_ffmpeg_exe

    if len(frames) != count:
        raise RuntimeError("Video model returned an unexpected frame count.")
    width, height = size
    target_count = output_frame_count(count, source_fps, fps)
    filters = []
    if fps != source_fps:
        # Give minterpolate its lookahead at EOF, then cap the output to the source duration.
        filters = ["-vf", f"tpad=stop_mode=clone:stop=3,minterpolate=fps={fps}:mi_mode=mci"]
    with tempfile.TemporaryDirectory(prefix="colab-video-") as directory:
        output = Path(directory) / "video.mp4"
        # Seekable input keeps encoder timeout effective even if FFmpeg stops reading.
        with tempfile.TemporaryFile(dir=directory) as raw:
            for frame in frames:
                if frame.size != size or frame.mode != "RGB":
                    raise RuntimeError("Video model returned a frame with unexpected dimensions or mode.")
                raw.write(frame.tobytes())
            raw.seek(0)
            result = subprocess.run(
                [
                    get_ffmpeg_exe(), "-nostdin", "-hide_banner", "-loglevel", "error",
                    "-xerror", "-f", "rawvideo", "-pixel_format", "rgb24",
                    "-video_size", f"{width}x{height}", "-framerate", str(source_fps), "-i", "pipe:0",
                    *filters, "-frames:v", str(target_count), "-fps_mode", "passthrough",
                    "-fs", str(MAX_MP4), "-progress", "pipe:1", "-nostats",
                    "-an", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-preset", "fast",
                    "-crf", "19", "-maxrate", "16M", "-bufsize", "32M",
                    "-movflags", "+faststart", str(output),
                ],
                stdin=raw,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=True,
                timeout=ENCODE_TIMEOUT,
            )
        if not 0 < output.stat().st_size <= MAX_MP4:
            raise RuntimeError("Encoded MP4 size is outside the allowed range.")
        encoded_counts = [
            int(line.partition(b"=")[2])
            for line in result.stdout.splitlines()
            if line.startswith(b"frame=")
        ]
        if not encoded_counts or encoded_counts[-1] != target_count:
            raise RuntimeError("FFmpeg encoded an unexpected frame count.")
        return base64.b64encode(output.read_bytes()).decode("ascii")


class VideoRuntime:
    def __init__(self, model_repo: str = MODEL_REPO, cache_dir: str = "", lazy: bool = False):
        selected = next((key for key, spec in MODELS.items() if model_repo in (key, spec.repo)), None)
        self.model_repo = MODEL_REPO if selected else model_repo
        self.model = selected or MODEL_ID
        self.cache_dir = cache_dir
        self.lazy = lazy
        self.pinned_model = None
        self.job_lock = threading.Lock()
        self.load_lock = threading.Lock()
        self.state_lock = threading.Lock()
        self.stage, self.percent, self.detail = "starting", 0, "Starting video worker"
        self.error = None
        self.h3_pipe = None
        self.flash_workflow = None
        self.sana_root = None
        self.loaded = False
        self.resources = {}
        self.active_pipe = self.text_pipe = self.image_pipe = None

    def progress(self, stage: str, percent: int, detail: str, *, emit: bool = True) -> None:
        with self.state_lock:
            self.stage, self.percent, self.detail = stage, percent, detail
        if emit:
            print("[COLAB_PROGRESS] " + json.dumps(
                {"stage": stage, "percent": percent, "detail": detail}
            ), flush=True)

    def health(self) -> dict:
        with self.state_lock:
            return {
                "status": "error" if self.error else ("ok" if self.loaded else "loading"),
                "service": SERVICE, "model": self.model, "model_repo": self.repo_for(self.model),
                "loaded": self.loaded, "stage": self.stage, "percent": self.percent,
                "detail": self.detail, "error": self.error, "busy": self.job_lock.locked(),
                "resources": self.resources,
            }

    def repo_for(self, model: str) -> str:
        return self.model_repo if model == MODEL_ID else MODELS[model].repo

    def load(self, model: str | None = None, *, with_image: bool = False) -> None:
        with self.load_lock:
            model = model or self.model
            workflow = ("fl2va" if with_image else "t2va") if model == FLASH else None
            if self.loaded and self.model == model:
                if model != FLASH or self.flash_workflow == workflow:
                    return
                # A workflow switch is part of the current job. Keep the worker
                # reachable so concurrent callers receive 409, even during reload.
                self.flash_workflow = None
                self._unload_pipelines()
                self._load_flash(workflow)
                return
            with self.state_lock:
                self.loaded, self.error, self.model = False, None, model
                self.stage, self.percent, self.detail = "loading_model", 0, "Selecting video model"
            try:
                self._unload_pipelines()
                self.flash_workflow = workflow
                self._load_pipelines(model)
            except Exception:
                logger.exception("Video model load failed")
                with self.state_lock:
                    self.error = "Video model failed to load. See worker logs."
                    self.stage, self.detail = "error", self.error
                return
            with self.state_lock:
                self.loaded = True
            self.progress("ready", 100, "Video worker ready")

    def _unload_pipelines(self) -> None:
        self.sana_root = None
        if self.active_pipe is None and self.h3_pipe is None:
            return
        import torch

        try:
            if self.active_pipe is not None:
                self.active_pipe.remove_all_hooks()
        finally:
            self.h3_pipe = None
            self.active_pipe = self.text_pipe = self.image_pipe = None
            gc.collect()
            torch.cuda.empty_cache()

    def _load_flash(self, workflow: str) -> None:
        from hyperflow_h3_flash import load_pipeline

        self.progress("loading_model", 0, f"Loading HyperFlow H3 Flash ({workflow})", emit=not self.loaded)
        self.h3_pipe = load_pipeline(workflow, attention_backend="sdpa")
        self.flash_workflow = workflow

    def _load_pipelines(self, model: str) -> None:
        hub_cache = configure_cache_dirs(self.cache_dir)
        import torch

        if not torch.cuda.is_available():
            raise RuntimeError("Video generation requires CUDA.")
        device = torch.cuda.get_device_properties(0)
        disk = shutil.disk_usage("/content" if Path("/content").exists() else "/")
        with self.state_lock:
            self.resources = {
                "gpu_name": device.name,
                "vram_total_mb": round(device.total_memory / 1024**2, 1),
                "disk_total_gb": round(disk.total / 1024**3, 2),
                "disk_used_gb": round(disk.used / 1024**3, 2),
                "cpu_cores": os.cpu_count(),
            }
        self.generator = torch.Generator
        if model in (SANA_20, SANA_25):
            from sana_adapter import prepare_sana

            self.progress("downloading_model", 0, "Preparing SANA inference")
            self.sana_root = prepare_sana(model)
            return
        if model == MINIMAX:
            from diffusers import ComponentsManager, ModularPipeline

            self.progress("loading_model", 0, "Loading MiniMax H3 with CPU offload")
            manager = ComponentsManager()
            pipe = ModularPipeline.from_pretrained(MODELS[model].repo, components_manager=manager)
            # Both text and first-frame workflows use the same transformer.
            # Loading all workflows would pull a second 61 GB reference transformer.
            pipe.load_components(workflow="t2va", dtype=torch.bfloat16)
            manager.enable_auto_cpu_offload(device="cuda", memory_reserve_margin="12GB")
            self.h3_pipe = pipe
            return
        if model == FLASH:
            self._load_flash(self.flash_workflow)
            return

        from diffusers import AutoencoderKLWan, WanImageToVideoPipeline, WanPipeline
        from huggingface_hub import snapshot_download

        dtype = torch.bfloat16 if torch.cuda.is_bf16_supported(including_emulation=False) else torch.float16
        self.progress("downloading_model", 0, "Resolving Wan model files")
        source = self.repo_for(model)
        if not Path(source).is_dir():
            source = snapshot_download(
                repo_id=source, cache_dir=hub_cache, token=os.environ.get("HF_TOKEN") or None,
                allow_patterns=["*.json", "*.safetensors", "tokenizer/*"],
            )

        self.progress("loading_model", 0, "Loading Wan video model")
        vae = AutoencoderKLWan.from_pretrained(source, subfolder="vae", torch_dtype=torch.float32)
        vae.enable_tiling()
        pipeline_class = WanImageToVideoPipeline if model == I2V_MODEL else WanPipeline
        pipe = pipeline_class.from_pretrained(source, vae=vae, torch_dtype=dtype)
        image_pipe = pipe if model == I2V_MODEL else None
        if model == MODEL_ID:
            # The 5B checkpoint conditions on a VAE latent rather than CLIP image embeddings.
            image_pipe = WanImageToVideoPipeline(
                tokenizer=pipe.tokenizer,
                text_encoder=pipe.text_encoder,
                transformer=pipe.transformer,
                vae=vae,
                scheduler=type(pipe.scheduler).from_config(pipe.scheduler.config),
                expand_timesteps=True,
            )
        pipe.enable_model_cpu_offload()
        self.text_pipe = pipe if model != I2V_MODEL else None
        self.image_pipe = image_pipe
        self.active_pipe = pipe

    def generate(self, payload: dict) -> dict | JSONResponse:
        prompt = payload.get("prompt")
        if not isinstance(prompt, str) or not 1 <= len(prompt.strip()) <= 2000:
            raise InvalidRequest("Prompt must contain 1 to 2000 characters after trimming.")
        prompt = prompt.strip()
        try:
            prompt.encode("utf-8")
        except UnicodeEncodeError:
            raise InvalidRequest("Prompt must be valid Unicode.") from None
        model = payload.get("model")
        if model is None:
            model = self.model
        if not isinstance(model, str) or model not in MODELS:
            raise InvalidRequest(f"Unsupported model. Expected one of: {', '.join(MODELS)}.")
        if self.pinned_model and model != self.pinned_model:
            raise InvalidRequest("Stop the current worker before switching video models.")
        spec = MODELS[model]
        fps = payload.get("fps", spec.fps)
        if type(fps) is not int or (fps != spec.fps and fps not in OUTPUT_FPS):
            allowed = ", ".join(map(str, sorted({spec.fps, *OUTPUT_FPS})))
            raise InvalidRequest(f"FPS for {model} must be one of: {allowed}.")
        size_key = payload.get("size", spec.sizes[0])
        if not isinstance(size_key, str) or size_key not in spec.sizes:
            raise InvalidRequest(f"Size for {model} must be one of: {', '.join(spec.sizes)}.")
        width, height = map(int, size_key.split("x"))
        size = (width, height)
        count = payload.get("frames", spec.counts[0])
        if type(count) is not int or count not in spec.counts:
            raise InvalidRequest(f"Frames for {model} must be one of: {spec.counts}.")
        seed = payload.get("seed")
        if seed is None:
            seed = secrets.randbelow(MAX_SEED + 1)
        elif type(seed) is not int or not 0 <= seed <= MAX_SEED:
            raise InvalidRequest(f"Seed must be an integer from 0 to {MAX_SEED}.")
        image = payload.get("image")
        if image is not None and not isinstance(image, str):
            raise InvalidRequest("Image must be a base64 string.")
        if model == I2V_MODEL and image is None:
            raise InvalidRequest(f"Image is required for {model}.")
        if model in (T2V_MODEL, SANA_20, SANA_25) and image is not None:
            raise InvalidRequest(f"Image is unsupported for {model}.")
        conditioning = decode_image(image, size) if image is not None else None

        if not self.lazy and not self.loaded and not self.error:
            return error_response(503, "Model still loading.", "service_unavailable")
        self.load(model, with_image=conditioning is not None)
        if self.error:
            return error_response(500, self.error, "server_error")

        self.progress("generating", 0, "Generating video", emit=False)
        if model in (SANA_20, SANA_25):
            from sana_adapter import generate_sana

            video = generate_sana(self.sana_root, model, prompt, seed)
        elif model in (MINIMAX, FLASH):
            keyframe = {"image": conditioning} if conditioning is not None else {}
            video = self.h3_pipe(
                prompt=prompt, width=width, height=height, num_frames=count,
                num_inference_steps=spec.steps, output_type="pil", output="videos",
                generator=self.generator(device="cpu").manual_seed(seed), **keyframe,
            )[0]
        else:
            video = self._generate_wan(spec, prompt, conditioning, width, height, count, seed)

        self.progress("encoding", 95, "Encoding MP4", emit=False)
        return {
            "data": [{"b64_json": encode_mp4(video, size, count, spec.fps, fps)}],
            "seed": seed, "frames": output_frame_count(count, spec.fps, fps), "fps": fps,
            "source_frames": count, "source_fps": spec.fps, "model": model,
            "width": width, "height": height,
        }

    def _generate_wan(self, spec, prompt, conditioning, width, height, count, seed):
        pipe = self.image_pipe if conditioning is not None else self.text_pipe
        if pipe is not self.active_pipe:
            # Accelerate hooks attach to the shared modules. Only one pipeline owns them.
            self.active_pipe.remove_all_hooks()
            pipe.enable_model_cpu_offload()
            self.active_pipe = pipe

        def step_finished(_pipe, step, _timestep, kwargs):
            self.progress("generating", (step + 1) * 95 // spec.steps, "Denoising video", emit=False)
            return kwargs

        model_kwargs = {}
        if conditioning is not None:
            model_kwargs["image"] = conditioning
        if spec.guidance_2 is not None:
            model_kwargs["guidance_scale_2"] = spec.guidance_2

        try:
            return pipe(
                prompt=prompt, width=width, height=height, num_frames=count,
                num_inference_steps=spec.steps, guidance_scale=spec.guidance, output_type="pil",
                generator=self.generator(device="cpu").manual_seed(seed),
                callback_on_step_end=step_finished, callback_on_step_end_tensor_inputs=[],
                **model_kwargs,
            ).frames[0]
        except Exception:
            pipe.maybe_free_model_hooks()
            raise


def create_app(runtime: VideoRuntime, worker_token: str = "") -> FastAPI:
    app = FastAPI()

    def authorized(request: Request) -> bool:
        if not worker_token:
            return True
        scheme, _, token = request.headers.get("authorization", "").partition(" ")
        return scheme.lower() == "bearer" and hmac.compare_digest(
            token.encode("utf-8"), worker_token.encode("utf-8")
        )

    def unauthorized() -> JSONResponse:
        return error_response(401, "Invalid worker token.", "authentication_error")

    @app.get("/health")
    async def health():
        return runtime.health()

    @app.get("/v1/models")
    async def models(request: Request):
        if not authorized(request):
            return unauthorized()
        return {"object": "list", "data": [{
            "id": model, "object": "model", "created": created, "owned_by": "colab-dashboard",
        } for model in MODELS]}

    created = int(time.time())
    jobs: set[asyncio.Task] = set()

    def process_job(payload: dict) -> JSONResponse:
        result = runtime.generate(payload)
        return result if isinstance(result, JSONResponse) else JSONResponse(result)

    async def run_job(payload: dict):
        try:
            return await run_in_threadpool(process_job, payload)
        except InvalidRequest as exc:
            return error_response(400, str(exc), "invalid_request_error")
        except Exception:
            logger.exception("Video generation failed")
            return error_response(500, "Video generation failed.", "server_error")
        finally:
            if runtime.loaded:
                runtime.progress("ready", 100, "Video worker ready", emit=False)
            runtime.job_lock.release()

    @app.post("/v1/videos/generations")
    async def generate(request: Request):
        if not authorized(request):
            return unauthorized()
        if not runtime.job_lock.acquire(blocking=False):
            return error_response(409, "Video worker is busy.", "conflict_error")
        try:
            payload = await read_payload(request)
        except BodyTooLarge as exc:
            runtime.job_lock.release()
            return error_response(413, str(exc), "invalid_request_error")
        except InvalidRequest as exc:
            runtime.job_lock.release()
            return error_response(400, str(exc), "invalid_request_error")
        except TimeoutError:
            runtime.job_lock.release()
            return error_response(408, "Request body timed out.", "invalid_request_error")
        except BaseException:
            runtime.job_lock.release()
            raise
        # A cancelled client request must not release the GPU slot while inference runs.
        task = asyncio.create_task(run_job(payload))
        jobs.add(task)
        task.add_done_callback(jobs.discard)
        return await asyncio.shield(task)

    return app


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Colab video generation worker")
    parser.add_argument("--model", default=os.environ.get("MODEL_REPO", MODEL_REPO))
    parser.add_argument("--cache-dir", default=os.environ.get("HF_HOME", ""))
    parser.add_argument("--host", default=os.environ.get("HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("PORT", "8000")))
    parser.add_argument("--lazy", action="store_true")
    return parser.parse_args(argv)


def main() -> None:
    import uvicorn

    logging.basicConfig(level=logging.INFO, format="%(asctime)s [video_server] %(levelname)s %(message)s")
    args = parse_args()
    runtime = VideoRuntime(args.model, args.cache_dir, args.lazy)
    # The VM installs only the dependencies for the selected checkpoint.
    runtime.pinned_model = runtime.model
    if not args.lazy:
        threading.Thread(target=runtime.load, args=(runtime.model,), daemon=True).start()
    uvicorn.run(
        create_app(runtime, os.environ.get("VIDEO_WORKER_TOKEN", "")),
        host=args.host, port=args.port, workers=1,
    )


if __name__ == "__main__":
    main()
