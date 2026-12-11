"""Contract tests for colab-workers/blender_server.py that hold for the stub and the real worker."""
import importlib.util
from pathlib import Path

WORKER = Path(__file__).resolve().parents[1] / "blender_server.py"


def _load():
    spec = importlib.util.spec_from_file_location("blender_server_contract", WORKER)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_cli_accepts_every_flag_the_dashboard_launch_passes():
    mod = _load()
    args = mod.parse_args(
        [
            "--host",
            "127.0.0.1",
            "--port",
            "8000",
            "--model",
            "blender/5.2.5",
            "--cache-dir",
            "/content/drive/MyDrive/cache/hf",
            "--token-file",
            "/run/colab-blender/token",
            "--token-upload",
            "/run/colab-blender/token.upload",
        ]
    )
    assert args.port == 8000
    assert args.model == "blender/5.2.5"
    assert args.token_file == "/run/colab-blender/token"
    assert args.token_upload == "/run/colab-blender/token.upload"

