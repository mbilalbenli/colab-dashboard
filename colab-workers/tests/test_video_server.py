"""Offline worker contract tests. No Hugging Face weights, torch or CUDA required."""

import asyncio
import base64
import io
import json
import sys
import subprocess
import threading
from types import SimpleNamespace
from unittest.mock import Mock

import httpx
import pytest
from fastapi.testclient import TestClient
from PIL import Image, ImageDraw

import video_server as worker


def encoded_image(fmt="PNG", size=(40, 20)):
    with io.BytesIO() as stream:
        Image.new("RGB", size, "red").save(stream, format=fmt)
        return base64.b64encode(stream.getvalue()).decode("ascii")


@pytest.fixture
def runtime(monkeypatch):
    runtime = worker.VideoRuntime()
    runtime.loaded = True
    runtime.text_pipe = Mock(return_value=SimpleNamespace(frames=[["text"]]))
    runtime.image_pipe = Mock(return_value=SimpleNamespace(frames=[["image"]]))
    runtime.active_pipe = runtime.text_pipe
    runtime.generator = Mock()
    monkeypatch.setattr(worker, "encode_mp4", Mock(return_value="AAAAGGZ0eXA="))
    return runtime


def test_text_generation_and_models(runtime):
    with TestClient(worker.create_app(runtime)) as client:
        assert [entry["id"] for entry in client.get("/v1/models").json()["data"]] == list(worker.MODELS)
        response = client.post("/v1/videos/generations", json={"prompt": " Clouds drift ", "seed": 0})
    assert response.status_code == 200
    assert response.json() == {
        "data": [{"b64_json": "AAAAGGZ0eXA="}], "seed": 0,
        "frames": 49, "fps": 24, "width": 832, "height": 480,
        "source_frames": 49, "source_fps": 24, "model": worker.MODEL_ID,
    }
    kwargs = runtime.text_pipe.call_args.kwargs
    assert kwargs["prompt"] == "Clouds drift"
    assert kwargs["num_frames"] == 49
    assert "image" not in kwargs
    runtime.generator.assert_called_once_with(device="cpu")
    runtime.generator.return_value.manual_seed.assert_called_once_with(0)
    worker.encode_mp4.assert_called_once_with(["text"], (832, 480), 49, 24, 24)


@pytest.mark.parametrize("fmt,mime", [("PNG", "png"), ("JPEG", "jpeg"), ("WEBP", "webp")])
def test_image_generation_switch_and_letterbox(runtime, fmt, mime):
    with TestClient(worker.create_app(runtime)) as client:
        response = client.post("/v1/videos/generations", json={
            "prompt": "Clouds drift", "image": f"data:image/{mime};base64,{encoded_image(fmt)}",
            "size": "480x832", "frames": 121, "model": worker.MODEL_ID,
        })
        assert response.status_code == 200
        assert 0 <= response.json()["seed"] <= worker.MAX_SEED
        assert (response.json()["width"], response.json()["height"], response.json()["frames"]) == (480, 832, 121)
        kwargs = runtime.image_pipe.call_args.kwargs
        assert kwargs["num_frames"] == 121
        image = kwargs["image"]
        assert image.mode == "RGB"
        assert image.size == (480, 832)
        assert image.getbbox() == (0, 296, 480, 536)
        runtime.text_pipe.remove_all_hooks.assert_called_once()
        runtime.image_pipe.enable_model_cpu_offload.assert_called_once()
        assert client.post("/v1/videos/generations", json={"prompt": "Clouds drift"}).status_code == 200
        runtime.image_pipe.remove_all_hooks.assert_called_once()
        runtime.text_pipe.enable_model_cpu_offload.assert_called_once()


@pytest.mark.parametrize("invalid", [
    {"prompt": "  "}, {"prompt": "a" * 2001}, {"prompt": 5},
    {"prompt": "\ud800"}, {"size": "640X640"}, {"size": []}, {"frames": 80},
    {"frames": 49.0}, {"seed": True}, {"seed": -1}, {"seed": 2**31},
    {"fps": 16}, {"fps": 25}, {"fps": True}, {"fps": 24.0}, {"fps": None},
    {"model": []}, {"model": worker.I2V_MODEL}, {"model": worker.T2V_MODEL, "image": "AAAA"},
    {"seed": "1"}, {"model": "other"}, {"image": 1}, {"image": "?"}, {"image": "AAAA"},
])
def test_invalid_parameters(runtime, invalid):
    with TestClient(worker.create_app(runtime)) as client:
        response = client.post("/v1/videos/generations", content=json.dumps({"prompt": "Clouds drift"} | invalid))
    assert response.status_code == 400
    assert response.json()["error"]["type"] == "invalid_request_error"
    runtime.text_pipe.assert_not_called()
    assert not runtime.job_lock.locked()


def test_image_limits(monkeypatch):
    image = encoded_image()
    with pytest.raises(worker.InvalidRequest, match="format does not match"):
        worker.decode_image("data:image/jpeg;base64," + image, (640, 640))
    monkeypatch.setattr(worker, "MAX_IMAGE_PIXELS", 30)
    with pytest.raises(worker.InvalidRequest, match="dimensions"):
        worker.decode_image(image, (640, 640))
    monkeypatch.setattr(worker, "MAX_IMAGE_BYTES", 3)
    with pytest.raises(worker.InvalidRequest, match="8 MiB"):
        worker.decode_image(image, (640, 640))


def test_body_cap_for_fixed_and_streamed_requests(runtime, monkeypatch):
    monkeypatch.setattr(worker, "MAX_BODY", 40)
    with TestClient(worker.create_app(runtime)) as client:
        url = "/v1/videos/generations"
        assert client.post(url, content=b"x" * 41).status_code == 413
        assert client.post(url, content=iter([b"x" * 25, b"x" * 25])).status_code == 413
        assert client.post(url, content=b"[0]").status_code == 400
        assert client.post(url, json={"prompt": "Clouds drift"}).status_code == 200


def test_auth_and_startup_status():
    runtime = worker.VideoRuntime()
    with TestClient(worker.create_app(runtime, "internal")) as client:
        headers = {"Authorization": "Bearer internal"}
        url = "/v1/videos/generations"
        assert client.get("/health").json()["status"] == "loading"
        assert client.get("/v1/models").status_code == 401
        assert client.get("/v1/models", headers=headers).status_code == 200
        assert client.post(url, json={"prompt": "Clouds drift"}).status_code == 401
        assert client.post(url, json={"prompt": "Clouds drift"}, headers=headers).status_code == 503


def test_health_conflict_and_client_cancellation(runtime):
    started = threading.Event()
    finish = threading.Event()

    def blocked(**kwargs):
        kwargs["callback_on_step_end"](None, 4, None, {})
        started.set()
        assert finish.wait(5)
        return SimpleNamespace(frames=[["text"]])

    runtime.text_pipe.side_effect = blocked

    async def scenario():
        transport = httpx.ASGITransport(app=worker.create_app(runtime))
        async with httpx.AsyncClient(transport=transport, base_url="http://worker") as client:
            url = "/v1/videos/generations"
            request = asyncio.create_task(client.post(url, json={"prompt": "Clouds drift"}))
            try:
                assert await asyncio.to_thread(started.wait, 3)
                health = (await client.get("/health")).json()
                assert health["busy"] and health["stage"] == "generating" and health["percent"] > 0
                request.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await request
                assert (await client.post(url, json={"prompt": "Clouds drift"})).status_code == 409
            finally:
                finish.set()
            async with asyncio.timeout(3):
                while (await client.get("/health")).json()["busy"]:
                    await asyncio.sleep(0.01)
            assert (await client.get("/health")).json()["stage"] == "ready"
            assert (await client.post(url, json={"prompt": "Clouds drift"})).status_code == 200

    asyncio.run(scenario())


def test_inference_failure_releases_busy_slot(runtime):
    runtime.text_pipe.side_effect = RuntimeError("private details")
    with TestClient(worker.create_app(runtime)) as client:
        response = client.post("/v1/videos/generations", json={"prompt": "Clouds drift"})
        assert response.status_code == 500
        assert "private details" not in response.text
        assert not client.get("/health").json()["busy"]
        runtime.text_pipe.maybe_free_model_hooks.assert_called_once()
        runtime.text_pipe.side_effect = None
        assert client.post("/v1/videos/generations", json={"prompt": "Clouds drift"}).status_code == 200


def test_lazy_cli_respects_a14b_without_explicit_request_model():
    for value in (worker.I2V_MODEL, worker.MODELS[worker.I2V_MODEL].repo):
        runtime = worker.VideoRuntime(value, lazy=True)
        assert runtime.health()["model"] == worker.I2V_MODEL
        with pytest.raises(worker.InvalidRequest, match="Image is required"):
            runtime.generate({"prompt": "clouds"})


def test_cache_cli(monkeypatch, tmp_path):
    for key in ("HF_HOME", "HF_HUB_CACHE", "HUGGINGFACE_HUB_CACHE", "TRANSFORMERS_CACHE", "TORCH_HOME", "XDG_CACHE_HOME"):
        monkeypatch.delenv(key, raising=False)
    args = worker.parse_args(["--model", worker.MODEL_ID, "--cache-dir", str(tmp_path), "--lazy"])
    assert args.model == worker.MODEL_ID and args.lazy
    assert worker.configure_cache_dirs(args.cache_dir) == str(tmp_path / "hub")
    assert (tmp_path / "hub").is_dir()
    assert (tmp_path / "torch").is_dir()


@pytest.fixture
def loaders(monkeypatch, tmp_path):
    vae_loader = Mock()
    text_loader = Mock()
    image_loader = Mock()
    text = text_loader.from_pretrained.return_value

    class Scheduler:
        config = {}

        @classmethod
        def from_config(cls, config):
            return cls()

    text.scheduler = Scheduler()
    cuda = Mock()
    cuda.is_available.return_value = True
    cuda.is_bf16_supported.return_value = True
    cuda.get_device_properties.return_value = SimpleNamespace(name="Mock GPU", total_memory=2**34)
    torch = SimpleNamespace(cuda=cuda, bfloat16="bf16", float32="fp32", Generator=Mock())
    monkeypatch.setitem(sys.modules, "torch", torch)
    monkeypatch.setitem(sys.modules, "diffusers", SimpleNamespace(
        WanPipeline=text_loader, WanImageToVideoPipeline=image_loader, AutoencoderKLWan=vae_loader,
    ))
    download = Mock(return_value=str(tmp_path))
    monkeypatch.setitem(sys.modules, "huggingface_hub", SimpleNamespace(snapshot_download=download))
    monkeypatch.setenv("HF_TOKEN", "mock-hf-token")
    return SimpleNamespace(
        vae=vae_loader, text=text_loader, image=image_loader, download=download,
        cuda=cuda, path=str(tmp_path),
    )


def test_loader_uses_shared_wan_components(loaders):
    runtime = worker.VideoRuntime()
    runtime.load()
    text = loaders.text.from_pretrained.return_value
    assert runtime.health()["status"] == "ok"
    assert runtime.health()["resources"]["gpu_name"] == "Mock GPU"
    assert loaders.download.call_args.kwargs["repo_id"] == worker.MODEL_REPO
    assert loaders.download.call_args.kwargs["token"] == "mock-hf-token"
    vae = loaders.vae.from_pretrained.return_value
    vae.enable_tiling.assert_called_once()
    loaders.text.from_pretrained.assert_called_once_with(loaders.path, vae=vae, torch_dtype="bf16")
    image_kwargs = loaders.image.call_args.kwargs
    assert image_kwargs["transformer"] is text.transformer
    assert image_kwargs["text_encoder"] is text.text_encoder
    assert image_kwargs["vae"] is vae
    assert image_kwargs["expand_timesteps"] is True
    assert image_kwargs["scheduler"] is not text.scheduler
    text.enable_model_cpu_offload.assert_called_once()


@pytest.mark.parametrize("model,fps,reference,expected", [
    (worker.I2V_MODEL, None, True, 49),
    (worker.I2V_MODEL, 24, True, 74),
    (worker.T2V_MODEL, None, False, 49),
    (worker.T2V_MODEL, 16, False, 49),
    (worker.T2V_MODEL, 60, False, 184),
    (worker.MODEL_ID, 30, False, 61),
    (worker.MODEL_ID, 48, True, 98),
])
def test_selected_model_request(loaders, monkeypatch, model, fps, reference, expected):
    runtime = worker.VideoRuntime(lazy=True)
    spec = worker.MODELS[model]
    payload = {"prompt": "Clouds drift across a valley", "model": model, "seed": 0}
    if fps is not None:
        payload["fps"] = fps
    if reference:
        payload["image"] = encoded_image()
    pipe = (
        loaders.image.from_pretrained.return_value if model == worker.I2V_MODEL
        else loaders.image.return_value if reference
        else loaders.text.from_pretrained.return_value
    )
    pipe.return_value = SimpleNamespace(frames=[["source"]])
    encode = Mock(return_value="AAAAGGZ0eXA=")
    monkeypatch.setattr(worker, "encode_mp4", encode)
    with TestClient(worker.create_app(runtime)) as client:
        response = client.post("/v1/videos/generations", json=payload)
        health = client.get("/health").json()
    assert response.status_code == 200
    assert response.json() == {
        "data": [{"b64_json": "AAAAGGZ0eXA="}], "seed": 0,
        "frames": expected, "fps": fps or spec.fps, "width": 832, "height": 480,
        "source_frames": 49, "source_fps": spec.fps, "model": model,
    }
    assert health["model"] == model and health["model_repo"] == spec.repo
    loaders.download.assert_called_once()
    assert loaders.download.call_args.kwargs["repo_id"] == spec.repo
    if model == worker.I2V_MODEL:
        loaders.text.from_pretrained.assert_not_called()
        loaders.image.assert_not_called()
    else:
        loaders.text.from_pretrained.assert_called_once()
        loaders.image.from_pretrained.assert_not_called()
    pipe.enable_model_cpu_offload.assert_called_once()
    kwargs = pipe.call_args.kwargs
    assert ("image" in kwargs) is reference
    assert kwargs["num_frames"] == 49
    assert kwargs["num_inference_steps"] == spec.steps
    assert kwargs["guidance_scale"] == spec.guidance
    assert kwargs.get("guidance_scale_2") == spec.guidance_2
    encode.assert_called_once_with(["source"], (832, 480), 49, spec.fps, fps or spec.fps)


def test_model_switch_evicts_before_download_and_recovers(loaders):
    runtime = worker.VideoRuntime()
    runtime.load()
    text = loaders.text.from_pretrained.return_value

    def download(**kwargs):
        text.remove_all_hooks.assert_called_once()
        loaders.cuda.empty_cache.assert_called_once()
        assert runtime.active_pipe is runtime.text_pipe is runtime.image_pipe is None
        raise RuntimeError("download failed")

    loaders.download.side_effect = download
    runtime.load(worker.I2V_MODEL)
    assert runtime.health()["status"] == "error"
    assert runtime.active_pipe is None
    loaders.download.side_effect = None
    runtime.load(worker.I2V_MODEL)
    runtime.load(worker.I2V_MODEL)
    assert loaders.download.call_count == 3
    assert runtime.health()["status"] == "ok"
    assert runtime.text_pipe is None
    assert runtime.active_pipe is loaders.image.from_pretrained.return_value


@pytest.mark.parametrize("source_fps,fps,count,expected", [
    (16, 60, 121, 454), (16, 16, 3, 3), (24, 24, 3, 3), (16, 24, 49, 74),
    (24, 30, 49, 61), (24, 48, 49, 98), (24, 60, 49, 123),
])
def test_real_cpu_mp4(tmp_path, source_fps, fps, count, expected):
    from imageio_ffmpeg import get_ffmpeg_exe

    size = (96, 64)
    frames = []
    for i in range(count):
        frame = Image.new("RGB", size)
        x = 8 + i
        ImageDraw.Draw(frame).rectangle((x, 12, x + 23, 35), fill="white")
        frames.append(frame)
    raw = base64.b64decode(worker.encode_mp4(frames, size, count, source_fps, fps), validate=True)
    assert raw[4:8] == b"ftyp"
    target = tmp_path / "out.mp4"
    target.write_bytes(raw)
    result = subprocess.run(
        [
            get_ffmpeg_exe(), "-hide_banner", "-i", str(target),
            "-progress", "pipe:1", "-f", "null", "-",
        ],
        capture_output=True, text=True, check=True, timeout=15,
    )
    video = next(line for line in result.stderr.splitlines() if "Video: h264" in line)
    assert all(value in video for value in ("yuv420p", "96x64", f"{fps} fps"))
    progress = dict(line.split("=", 1) for line in result.stdout.splitlines())
    assert int(progress["frame"]) == expected
    assert abs(int(progress["out_time_us"]) / 1_000_000 - expected / fps) < 0.001
    assert abs(expected / fps - count / source_fps) <= 0.5 / fps + 1e-9


def test_real_interpolation_moves_pixels_between_source_positions(tmp_path):
    from imageio_ffmpeg import get_ffmpeg_exe

    size = (96, 64)
    frames = []
    for x in range(8, 48, 4):
        frame = Image.new("RGB", size)
        draw = ImageDraw.Draw(frame)
        draw.rectangle((x, 12, x + 23, 35), fill="white")
        draw.rectangle((x + 9, 19, x + 16, 25), fill="black")
        frames.append(frame)
    target = tmp_path / "motion.mp4"
    target.write_bytes(base64.b64decode(worker.encode_mp4(frames, size, len(frames), 24, 48)))
    result = subprocess.run(
        [get_ffmpeg_exe(), "-loglevel", "error", "-i", str(target), "-f", "rawvideo", "-pix_fmt", "gray", "-"],
        capture_output=True, check=True, timeout=15,
    )
    width, height = size
    stride = width * height
    edges = []
    for start in range(0, len(result.stdout), stride):
        row = result.stdout[start + 15 * width : start + 16 * width]
        edges.append(next(x for x, value in enumerate(row) if value > 200))
    # At the midpoint the edge moves two pixels and stays bright. Duplication or
    # a crossfade would leave the bright edge at one of the source positions.
    assert edges[8:11] == [24, 26, 28]
    assert edges[-2:] == [44, 44]


def test_real_encoder_byte_limit(monkeypatch):
    monkeypatch.setattr(worker, "MAX_MP4", 100)
    frame = Image.new("RGB", (96, 64), "red")
    with pytest.raises(RuntimeError, match="MP4 size"):
        worker.encode_mp4([frame] * 3, frame.size, 3, 24, 24)


def test_encoder_timeout(monkeypatch):
    frame = Image.new("RGB", (96, 64), "red")
    monkeypatch.setattr(worker, "ENCODE_TIMEOUT", 0)
    with pytest.raises(subprocess.TimeoutExpired):
        worker.encode_mp4([frame] * 3, frame.size, 3, 24, 24)


@pytest.mark.parametrize("model", [worker.MINIMAX, worker.FLASH, worker.SANA_20, worker.SANA_25])
def test_fixed_video_profiles_reject_incompatible_inputs_before_load(model):
    instance = worker.VideoRuntime(worker.MODELS[model].repo, lazy=True)
    instance.load = Mock()
    invalid = [{"size": "832x480"}, {"frames": 49}, {"frames": 121}]
    if model != worker.SANA_20:
        invalid.append({"fps": 16})
    if model in (worker.SANA_20, worker.SANA_25):
        invalid.append({"image": encoded_image()})
    for fields in invalid:
        with pytest.raises(worker.InvalidRequest):
            instance.generate({"prompt": "lake", **fields})
    instance.load.assert_not_called()


@pytest.mark.parametrize("model", [worker.MINIMAX, worker.FLASH])
def test_modular_h3_workflows_reuse_only_compatible_components(loaders, monkeypatch, model):
    pipe = Mock(return_value=[["frames"]])
    manager = Mock()
    modular = Mock()
    modular.from_pretrained.return_value = pipe
    monkeypatch.setattr(sys.modules["diffusers"], "ComponentsManager", Mock(return_value=manager), raising=False)
    monkeypatch.setattr(sys.modules["diffusers"], "ModularPipeline", modular, raising=False)
    flash = Mock(return_value=pipe)
    monkeypatch.setitem(sys.modules, "hyperflow_h3_flash", SimpleNamespace(load_pipeline=flash))
    encode = Mock(return_value="AAAAGGZ0eXA=")
    monkeypatch.setattr(worker, "encode_mp4", encode)
    instance = worker.VideoRuntime(worker.MODELS[model].repo, lazy=True)
    for portrait in (False, True, True, False):
        fields = {"image": encoded_image(), "size": "768x1344"} if portrait else {}
        result = instance.generate({"prompt": "lake", "seed": 7, "fps": 60, **fields})
        size = (768, 1344) if portrait else (1344, 768)
        assert result["model"] == model
        assert result["frames"] == 310
        encode.assert_called_with(["frames"], size, 124, 24, 60)
        kwargs = pipe.call_args.kwargs
        assert kwargs["output"] == "videos" and kwargs["output_type"] == "pil"
        assert ("image" in kwargs) == portrait
        assert kwargs["num_inference_steps"] == (6 if model == worker.FLASH else 50)
    if model == worker.FLASH:
        modular.from_pretrained.assert_not_called()
        assert [c.args[0] for c in flash.call_args_list] == ["t2va", "fl2va", "t2va"]
    else:
        flash.assert_not_called()
        pipe.load_components.assert_called_once_with(workflow="t2va", dtype="bf16")
        manager.enable_auto_cpu_offload.assert_called_once()
    loaders.download.assert_not_called()


@pytest.mark.parametrize("model,size,frames,fps", [
    (worker.SANA_20, (1280, 736), 81, 16),
    (worker.SANA_25, (1344, 768), 120, 24),
])
def test_sana_default_profile(loaders, monkeypatch, model, size, frames, fps):
    adapter = Mock()
    adapter.generate_sana.return_value = ["frames"]
    monkeypatch.setitem(sys.modules, "sana_adapter", adapter)
    monkeypatch.setattr(worker, "encode_mp4", Mock(return_value="AAAAGGZ0eXA="))
    instance = worker.VideoRuntime(worker.MODELS[model].repo, lazy=True)
    result = instance.generate({"prompt": "sea", "seed": 9})
    assert (result["width"], result["height"]) == size
    assert result["frames"] == frames and result["fps"] == fps
    adapter.prepare_sana.assert_called_once_with(model)
    adapter.generate_sana.assert_called_once_with(adapter.prepare_sana.return_value, model, "sea", 9)
    worker.encode_mp4.assert_called_once_with(["frames"], size, frames, fps, fps)


def test_provisioned_worker_refuses_model_switch_before_loading():
    instance = worker.VideoRuntime(worker.FLASH, lazy=True)
    instance.pinned_model = instance.model
    instance.load = Mock()
    with pytest.raises(worker.InvalidRequest, match="Stop the current worker"):
        instance.generate({"prompt": "sea", "model": worker.MINIMAX})
    instance.load.assert_not_called()


def test_flash_switch_stays_reachable_and_recovers_after_failed_reload(loaders, monkeypatch):
    instance = worker.VideoRuntime(worker.FLASH)
    pipe = Mock(return_value=[["frame"]])
    entered, finish = threading.Event(), threading.Event()

    def load(workflow, **kwargs):
        if workflow == "fl2va":
            entered.set()
            assert finish.wait(5)
            raise RuntimeError("private failure")
        return pipe

    monkeypatch.setitem(sys.modules, "hyperflow_h3_flash", SimpleNamespace(load_pipeline=load))
    monkeypatch.setattr(worker, "encode_mp4", Mock(return_value="AAAAGGZ0eXA="))
    instance.load()
    with TestClient(worker.create_app(instance)) as client:
        url = "/v1/videos/generations"
        responses = []
        job = threading.Thread(target=lambda: responses.append(client.post(
            url, json={"prompt": "waves", "image": encoded_image()},
        )))
        job.start()
        try:
            assert entered.wait(3)
            health = client.get("/health").json()
            assert health["busy"] and health["loaded"] and health["status"] == "ok"
            assert client.post(url, json={"prompt": "lake"}).status_code == 409
        finally:
            finish.set()
            job.join(timeout=5)
        assert responses[0].status_code == 500
        assert client.get("/health").json()["error"] is None
        assert client.post(url, json={"prompt": "lake"}).status_code == 200
