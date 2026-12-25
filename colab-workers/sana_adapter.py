"""Pinned NVlabs SANA inference for Colab video workers."""
import hashlib
import json
import os
import signal
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

from PIL import Image


_SANA_REVISION = "9365d632f7aa199f15598378b86df3b2fffca91e"
_SANA_ARCHIVE_SHA256 = "403ccaec43ca8b04853a1e1d8d7d36720b02cf8c165487c6c7ff31e8abaad483"
_SANA_ARCHIVE_LIMIT = 32 * 1024**2
_SANA_DOWNLOAD_TIMEOUT = 28 * 60
_SANA_INFERENCE_TIMEOUT = 27 * 60
_SANA_MODELS = {
    "sana-video-2.0": (1280, 736, 81, 16, 4),
    "sana-video-2.5": (1344, 768, 120, 24, 8),
}
_SANA_20 = "sana-video-2.0"
_SANA_25 = "sana-video-2.5"
_SANA_REPO_25 = "Efficient-Large-Model/SANA-Video_2.5"
_SANA_REV_25 = "54733dd4edc7cdc535fecc533d7bd6a630a91f0d"
_SANA_CHECKPOINTS = {
    _SANA_20: (
        "Efficient-Large-Model/SANA-Video_2.0_5B_720p_4step",
        "54ff42899312497caabce145ad9d15e012721622",
        "checkpoints/SANA_Video_2.0_5B_720p_4step.pth",
    ),
    _SANA_25: (_SANA_REPO_25, _SANA_REV_25, "checkpoints/SANA_Video_2.5_fewstep.safetensors"),
}
_SANA_TEXT_COMMON = (
    "config.json",
    "tokenizer.json",
    "tokenizer_config.json",
    "model.safetensors.index.json",
    "model-00001-of-00002.safetensors",
    "model-00002-of-00002.safetensors",
)
_SANA_TEXT_FILES = {
    _SANA_20: (
        "Efficient-Large-Model/gemma-2-2b-it",
        "569d9809d0c8b6722d4d31b5a77a2ec7a400650a",
        "",
        (*_SANA_TEXT_COMMON, "special_tokens_map.json", "tokenizer.model"),
    ),
    _SANA_25: (_SANA_REPO_25, _SANA_REV_25, "text_encoder/", (*_SANA_TEXT_COMMON, "merges.txt", "vocab.json")),
}


def _sana_download_source(directory: Path) -> Path:
    prefix = f"Sana-{_SANA_REVISION}"
    archive = directory / "source.tar.gz"
    url = f"https://codeload.github.com/NVlabs/Sana/tar.gz/{_SANA_REVISION}"
    digest = hashlib.sha256()
    total = 0
    with urllib.request.urlopen(url, timeout=30) as response, archive.open("wb") as output:
        while chunk := response.read(1024**2):
            total += len(chunk)
            if total > _SANA_ARCHIVE_LIMIT:
                raise RuntimeError("NVlabs Sana source archive exceeds its size limit.")
            output.write(chunk)
            digest.update(chunk)
    if digest.hexdigest() != _SANA_ARCHIVE_SHA256:
        raise RuntimeError("NVlabs Sana source archive checksum mismatch.")
    with tarfile.open(archive, "r:gz") as source:
        members = (
            member for member in source
            if member.name.startswith(tuple(f"{prefix}/{name}/" for name in ("diffusion", "configs", "sana")))
            or member.name == f"{prefix}/tools/download.py"
        )
        source.extractall(directory, members=members, filter="data")
    archive.unlink()
    return directory / prefix


def _sana_prepare_files(directory: Path, model: str) -> None:
    from huggingface_hub import hf_hub_download, snapshot_download

    _sana_download_source(directory)
    repo, revision, filename = _SANA_CHECKPOINTS[model]
    checkpoint = hf_hub_download(repo, filename, revision=revision, etag_timeout=15)

    repo, revision, prefix, files = _SANA_TEXT_FILES[model]
    text = Path(snapshot_download(
        repo, revision=revision, allow_patterns=[prefix + name for name in files],
        max_workers=2, etag_timeout=15,
    )) / prefix
    vae = snapshot_download(
        "Efficient-Large-Model/LTX-2.3-Diffusers",
        revision="362acdf779d42e785fb26910c32254e9458e78c2",
        allow_patterns=["vae/config.json", "vae/diffusion_pytorch_model.safetensors"],
        max_workers=2, etag_timeout=15,
    )
    # The links reuse the Hugging Face cache and remain valid after publishing the directory.
    (directory / "checkpoint").symlink_to(Path(checkpoint).absolute())
    (directory / "text").symlink_to(text.absolute(), target_is_directory=True)
    (directory / "video-vae").symlink_to(Path(vae).absolute(), target_is_directory=True)
    (directory / "model.txt").write_text(model, encoding="ascii")


def _sana_run(operation: str, model: str, root: Path, work: Path, prompt_data: bytes = b"") -> None:
    env = os.environ.copy()
    env.pop("VIDEO_WORKER_TOKEN", None)
    env.update({
        "DISABLE_XFORMERS": "1",
        "HF_ENDPOINT": "https://huggingface.co",
        "HF_HUB_DISABLE_TELEMETRY": "1",
        "HF_HUB_DOWNLOAD_TIMEOUT": "120",
        "TOKENIZERS_PARALLELISM": "false",
    })
    if operation == "generate":
        env.pop("HF_TOKEN", None)
        env.update({"HF_HUB_OFFLINE": "1", "TRANSFORMERS_OFFLINE": "1"})
    timeout = _SANA_DOWNLOAD_TIMEOUT if operation == "prepare" else _SANA_INFERENCE_TIMEOUT
    command = [
        sys.executable, "-I", "-B", str(Path(__file__).resolve()),
        operation, model, str(root),
    ]
    with tempfile.TemporaryFile(dir=work) as errors:
        with subprocess.Popen(
            command, cwd=work, env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
            stderr=errors, start_new_session=True,
        ) as process:
            try:
                process.communicate(prompt_data, timeout=timeout)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait()
                raise RuntimeError(f"Sana {operation} timed out after {timeout} seconds.") from None
            if process.returncode:
                errors.seek(max(0, errors.seek(0, os.SEEK_END) - 4096))
                detail = errors.read().decode("utf-8", errors="replace").strip()
                raise RuntimeError(f"Sana {operation} exited with code {process.returncode}. {detail}")


def _sana_ready(root: Path, model: str) -> bool:
    marker = root / "model.txt"
    return (
        marker.is_file()
        and marker.read_text(encoding="ascii") == model
        and (root / f"Sana-{_SANA_REVISION}" / "diffusion" / "__init__.py").is_file()
        and (root / f"Sana-{_SANA_REVISION}" / "tools" / "download.py").is_file()
        and (root / "checkpoint").is_file()
        and all((root / "text" / name).is_file() for name in _SANA_TEXT_FILES[model][3])
        and (root / "video-vae" / "vae" / "config.json").is_file()
        and (root / "video-vae" / "vae" / "diffusion_pytorch_model.safetensors").is_file()
    )


def prepare_sana(model: str) -> Path:
    if model not in _SANA_MODELS:
        raise ValueError("Unsupported Sana model.")
    import fcntl
    import shutil

    # Only weights belong on shared Drive. Keep executable source and links local.
    cache = Path.home() / ".cache" / "colab-video-sana" / _SANA_REVISION
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    root = cache / model
    with tempfile.TemporaryDirectory(prefix="prepare-", dir=cache) as temporary:
        work = Path(temporary)
        staged = work / "prepared"
        # A failed or concurrent preparation never exposes a partial installation.
        if not _sana_ready(root, model):
            staged.mkdir()
            _sana_run("prepare", model, staged, work)
            if not _sana_ready(staged, model):
                raise RuntimeError("Sana preparation did not install the expected artifacts.")
            with (cache / f"{model}.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                if not _sana_ready(root, model):
                    if root.exists():
                        shutil.rmtree(root)
                    staged.rename(root)
    return root


def generate_sana(root: Path, model: str, prompt: str, seed: int) -> list[Image.Image]:
    if model not in _SANA_MODELS:
        raise ValueError("Unsupported Sana model.")
    if not isinstance(prompt, str) or len(prompt) > 16_384 or not prompt.strip():
        raise ValueError("Sana requires a non-empty text prompt of at most 16,384 characters.")
    if type(seed) is not int or not 0 <= seed <= 2**31 - 1:
        raise ValueError("Sana seed must be an integer between 0 and 2³¹−1.")
    root = Path(root).resolve()
    if not _sana_ready(root, model):
        raise RuntimeError("The requested Sana model is not prepared.")

    width, height, count, _, _ = _SANA_MODELS[model]
    frame_bytes = width * height * 3
    with tempfile.TemporaryDirectory(prefix="sana-generate-") as temporary:
        work = Path(temporary)
        data = json.dumps({"prompt": prompt, "seed": seed}).encode("ascii")
        _sana_run("generate", model, root, work, data)
        output = work / "frames.rgb"
        if not output.is_file() or output.stat().st_size != count * frame_bytes:
            raise RuntimeError("Sana returned an unexpected RGB frame count or size.")
        with output.open("rb") as frames:
            return [Image.frombytes("RGB", (width, height), frames.read(frame_bytes)) for _ in range(count)]


def _sana_video20(root: Path, source: Path, prompt: str, seed: int, device, dtype):
    import torch
    import pyrallis
    from accelerate import init_empty_weights
    from transformers import AutoModelForCausalLM, AutoTokenizer

    from diffusion import FastVideoDMD4Step
    from diffusion.model.builder import build_model
    from diffusion.utils.config import SanaVideoConfig, model_video_init_config

    width, height, count, _, steps = _SANA_MODELS[_SANA_20]
    config = pyrallis.parse(SanaVideoConfig, str(source / "configs/sana_video2/SanaVideo2_5B_720p.yaml"), args=[])
    config.work_dir = ""
    torch.manual_seed(seed)
    text_path = root / "text"
    tokenizer = AutoTokenizer.from_pretrained(text_path, local_files_only=True, trust_remote_code=False)
    tokenizer.padding_side = "right"
    encoder = AutoModelForCausalLM.from_pretrained(
        text_path, torch_dtype=dtype, local_files_only=True, trust_remote_code=False, use_safetensors=True,
    ).get_decoder().to(device).eval()
    text_config = config.text_encoder
    instruction = "\n".join(text_config.chi_prompt)
    length = len(tokenizer.encode(instruction)) + text_config.model_max_length - 2
    tokens = tokenizer(
        [instruction + prompt.strip() + " motion score: 20."],
        max_length=length, padding="max_length", truncation=True, return_tensors="pt",
    ).to(device)
    indices = [0, *range(1 - text_config.model_max_length, 0)]
    text = encoder(tokens.input_ids, tokens.attention_mask, use_cache=False)[0][:, None, indices]
    mask = tokens.attention_mask[:, indices]
    del encoder
    torch.cuda.empty_cache()

    # The released config selects 480 here for model initialization and 736x1280 for sampling.
    config.model.image_size = 480
    with init_empty_weights():
        model = build_model(
            config.model.model, use_fp32_attention=config.model.fp32_attention,
            **model_video_init_config(config, latent_size=480 // 32),
        )
    checkpoint = torch.load(root / "checkpoint", map_location="cpu", weights_only=True, mmap=True)
    state = checkpoint.get("generator", checkpoint)
    state = state.get("state_dict_ema", state)
    if "state_dict" in state:
        state = dict(state["state_dict"])
    else:
        state = {key.removeprefix("model."): value for key, value in state.items()}
    state.pop("pos_embed", None)
    missing, unexpected = model.load_state_dict(state, strict=False, assign=True)
    if set(missing) - {"pos_embed", "y_embedder.y_embedding"} or unexpected:
        raise RuntimeError(f"Sana 2.0 checkpoint mismatch. Missing: {missing[:8]}, unexpected: {unexpected[:8]}.")
    del checkpoint, state
    model.to(device, dtype).eval()

    generator = torch.Generator(device=device).manual_seed(seed)
    noise = torch.randn(
        (1, 128, (count - 1) // 8 + 1, height // 32, width // 32),
        device=device, dtype=dtype, generator=generator,
    )
    sampler = FastVideoDMD4Step(
        model, text, cfg_scale=1.0, generator_sigma_profile="sana_shift6_dpm",
        model_kwargs={"data_info": {"img_hw": torch.tensor([[height, width]], device=device, dtype=torch.float32)},
                      "mask": mask},
    )
    with torch.autocast("cuda", dtype=dtype):
        latent = sampler.sample(noise, steps=steps, generator=generator)
    return config.vae, latent


def _sana_video25(root: Path, source: Path, prompt: str, seed: int, device, dtype):
    import torch
    import pyrallis
    from accelerate import init_empty_weights
    from safetensors.torch import load_file

    from diffusion.model.nets.sana_video25 import SanaVideo25, enable_fewstep
    from diffusion.model.qwen.qwen3_vl_text import Qwen3VLTextEncoder
    from diffusion.scheduler.sana_video25_sampler import FewStepSamplerConfig, initial_noise, sample_av_fewstep
    from diffusion.utils.av_prompt import format_av_prompt
    from diffusion.utils.config import SanaVideo25Config

    width, height, count, fps, steps = _SANA_MODELS[_SANA_25]
    config = pyrallis.parse(SanaVideo25Config, str(source / "configs/sana_video25/SanaVideo25_768p.yaml"), args=[])
    encoder = Qwen3VLTextEncoder(str(root / "text"), max_length=config.model.text_max_length, device=device)
    text, mask = encoder(format_av_prompt(prompt))
    del encoder
    torch.cuda.empty_cache()

    with init_empty_weights():
        model = SanaVideo25()
    enable_fewstep(model)
    model.load_state_dict(load_file(str(root / "checkpoint"), device="cpu"), strict=True, assign=True)
    model.to(device, dtype).eval()

    video, audio = initial_noise(
        (1, 128, count // 8 + 1, height // 32, width // 32), (1, count * 40 // fps, 64), seed, device,
    )
    with torch.autocast("cuda", dtype=dtype):
        video, _ = sample_av_fewstep(model, video, audio, text, mask, fps, FewStepSamplerConfig(steps=steps), seed)
    return config.vae, video


def _sana_child(operation: str, model: str, directory: str) -> None:
    root = Path(directory)
    if operation == "prepare":
        _sana_prepare_files(root, model)
        return

    source = root / f"Sana-{_SANA_REVISION}"
    sys.path.insert(0, str(source))
    import torch

    from diffusion.model.builder import get_vae, vae_decode

    device = torch.device("cuda")
    if not torch.cuda.is_available() or torch.cuda.get_device_capability(device)[0] < 8:
        raise RuntimeError("Sana requires an Ampere or newer CUDA GPU with native bfloat16.")
    dtype = torch.bfloat16
    payload = json.load(sys.stdin)
    infer = _sana_video20 if model == _SANA_20 else _sana_video25
    width, height, count, _, _ = _SANA_MODELS[model]
    with torch.inference_mode():
        config, latent = infer(root, source, payload["prompt"], payload["seed"], device, dtype)
        torch.cuda.empty_cache()
        config.vae_pretrained = str(root / "video-vae")
        config.use_causal_encode = False
        vae = get_vae(config.vae_type, config.vae_pretrained, device, dtype, config=config)
        latent = latent.to(dtype)
        try:
            decoded = vae_decode(config.vae_type, vae, latent)
        except torch.cuda.OutOfMemoryError:
            decoded = None
        if decoded is None:
            torch.cuda.empty_cache()
            vae.enable_tiling()
            vae.use_framewise_decoding = True
            decoded = vae_decode(config.vae_type, vae, latent)
        expected = count + (model == _SANA_25)
        if decoded.shape != (1, 3, expected, height, width):
            raise RuntimeError(f"Sana decoded unexpected frame shape {tuple(decoded.shape)}.")
        # 2.5 returns one closing frame beyond its five-second interval.
        with Path("frames.rgb").open("wb") as output:
            for frame in decoded[0, :, :count].unbind(1):
                output.write(frame.float().add(1).mul(127.5).clamp(0, 255).byte()
                             .permute(1, 2, 0).contiguous().cpu().numpy().tobytes())


if __name__ == "__main__":
    if len(sys.argv) != 4 or sys.argv[1] not in ("prepare", "generate") or sys.argv[2] not in _SANA_MODELS:
        raise SystemExit("Expected prepare|generate, model id and working directory.")
    _sana_child(*sys.argv[1:])
