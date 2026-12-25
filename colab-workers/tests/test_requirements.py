"""Requirement files under colab-workers/requirements must parse and match worker.rs."""
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REQ_DIR = ROOT / "colab-workers" / "requirements"
WORKER_RS = ROOT / "src-tauri" / "src" / "colab" / "worker.rs"
LINE = re.compile(
    r"^[A-Za-z0-9][A-Za-z0-9._-]*(\[[A-Za-z0-9,_-]+\])?"
    r"((==|>=|<=|~=|!=|<|>)[A-Za-z0-9.*+!]+(,(==|>=|<=|~=|!=|<|>)[A-Za-z0-9.*+!]+)*)?$"
)
# The official HyperFlow package is Git-only. Require its exact repository
# and a full immutable revision, never a floating branch or other URL.
FLASH_REQUIREMENT = re.compile(
    r"hyperflow-h3-flash @ git\+https://github\.com/Video-Rebirth/hyperflow-h3-flash\.git@[0-9a-f]{40}"
)
FORBIDDEN = {"torch", "torchvision", "torchaudio"}


def _reqs(path):
    return [
        l.strip()
        for l in path.read_text().splitlines()
        if l.strip() and not l.lstrip().startswith("#")
    ]


def test_every_requirement_file_is_wired_into_worker_rs():
    src = WORKER_RS.read_text()
    files = sorted(REQ_DIR.glob("*.txt"))
    assert files
    for f in files:
        assert f"colab-workers/requirements/{f.name}" in src, f.name
    for name in re.findall(r"colab-workers/requirements/([\w.]+)\"", src):
        assert (REQ_DIR / name).is_file(), name


def test_requirement_lines_parse_and_avoid_torch():
    for f in REQ_DIR.glob("*.txt"):
        for line in _reqs(f):
            if f.name == "video_flash.txt":
                assert FLASH_REQUIREMENT.fullmatch(line), line
                continue
            assert LINE.match(line), f"{f.name}: bad requirement {line!r}"
            name = re.split(r"[\[=<>!~]", line)[0].lower()
            assert name not in FORBIDDEN, f"{f.name}: {name} must stay Colab's"


def test_engine_packages_are_exactly_pinned():
    for f in REQ_DIR.glob("tts_*.txt"):
        if f.name == "tts_base.txt":
            continue
        for line in _reqs(f):
            assert "==" in line, f"{f.name}: {line} must be pinned"
    for name in ("qwen_vl.txt", "flux.txt"):
        text = (REQ_DIR / name).read_text()
        for pkg in ("torchao", "bitsandbytes"):
            assert re.search(rf"^{pkg}==", text, re.M), f"{name}: {pkg} unpinned"
