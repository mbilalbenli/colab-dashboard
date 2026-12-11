"""The Blender worker against REAL Blender builds on CPU (Cycles).

Skipped unless BLENDER_REAL_BIN (one binary) or BLENDER_REAL_BINS (comma-separated) points at
extracted official builds, e.g. 5.2.5 and 4.5.17 from download.blender.org (sha256-pinned in
blender_server.BLENDER_RELEASES). Example:

  BLENDER_REAL_BINS=/path/blender-5.2.5/blender,/path/blender-4.5.17/blender \
    e2e/.venv/bin/python -B -m pytest -p no:cacheprovider colab-workers/tests/test_blender_real_cpu.py

The daemon source runs unmodified inside each build's own Python (3.13 for 5.2, 3.11 for 4.5).
"""

import hashlib
import io
import json
import os
import signal
import struct
import subprocess
import time
import zipfile
from pathlib import Path

import pytest

import blender_harness as bh

httpx = pytest.importorskip("httpx")
pytest.importorskip("fastapi")

pytestmark = pytest.mark.timeout(900)

MOD = bh.load_worker()


def _real_bins():
    raw = os.environ.get("BLENDER_REAL_BINS") or os.environ.get("BLENDER_REAL_BIN") or ""
    return [b for b in (p.strip() for p in raw.split(",")) if b]


BINS = _real_bins()
if not BINS:
    pytest.skip("set BLENDER_REAL_BIN or BLENDER_REAL_BINS to run against real Blender", allow_module_level=True)


def _version(binary):
    out = subprocess.run([binary, "--version"], capture_output=True, text=True, timeout=120).stdout
    return tuple(int(x) for x in out.split()[1].split("."))


@pytest.fixture(params=BINS, ids=lambda b: Path(b).parent.name)
def real_bin(request):
    return request.param


@pytest.fixture
def env(tmp_path):
    e = bh.Env(tmp_path)
    yield e
    e.cleanup()


@pytest.fixture
def make_worker(env, real_bin):
    started = []

    def _make(**kw):
        kw.setdefault("sigint_grace_secs", 8.0)
        w = bh.InProcessWorker(env, real_bin, **kw)
        started.append(w)
        return w.start(timeout=180)

    yield _make
    for w in started:
        w.stop()


def _png_size(data):
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    return struct.unpack(">II", data[16:24])


def _get(w, art):
    with w.client() as c:
        r = c.get(f"/v1/blender/files/{art['path']}", params={"root": art["root"]})
    assert r.status_code == 200
    assert hashlib.sha256(r.content).hexdigest() == art["sha256"]
    return r.content


SUZANNE = "import bpy\nbpy.ops.mesh.primitive_monkey_add(location=(0, 0, 1))\nRESULT = sorted(o.name for o in bpy.data.objects)"


def test_exec_preview_render_and_all_exports(make_worker, real_bin):
    w = make_worker()
    h = w.health()
    assert h["cycles_device"] == "CPU" and h["blender_version"] == ".".join(map(str, _version(real_bin)))
    j = w.run("exec", {"code": SUZANNE})
    assert j["status"] == "succeeded" and "Suzanne" in j["result"]["value"]
    j = w.run("preview", {"res": [64, 48], "samples": 4})
    assert j["status"] == "succeeded", j
    png = _get(w, j["artifact"])
    assert _png_size(png) == (64, 48) and png.endswith(MOD.PNG_IEND)
    j = w.run("render", {"res": [32, 32], "samples": 2, "frame": 2})
    assert j["status"] == "succeeded", j
    assert _png_size(_get(w, j["artifact"])) == (32, 32)
    magic = {
        "glb": lambda d: d[:4] == b"glTF",
        "fbx": lambda d: d.startswith(b"Kaydara FBX Binary"),
        "stl": lambda d: len(d) > 84,
        "blend": lambda d: d[:7] == b"BLENDER" or d[:4] == b"\x28\xb5\x2f\xfd",
    }
    for fmt, check in magic.items():
        j = w.run("export", {"format": fmt})
        assert j["status"] == "succeeded", j
        assert check(_get(w, j["artifact"])), fmt
    j = w.run("export", {"format": "obj"})
    zf = zipfile.ZipFile(io.BytesIO(_get(w, j["artifact"])))
    assert sorted(zf.namelist()) == ["model.mtl", "model.obj"]
    assert b"Suzanne" in zf.read("model.obj")
    j = w.run("export", {"format": "glb", "selected": True})
    assert j["status"] == "succeeded"
    # Preview/render restore the scene's own settings.
    scene = w.run("scene")["result"]
    assert scene["camera"] == "Camera" and scene["render"]["resolution"] == [1920, 1080]


def test_render_without_camera_uses_a_temporary_one(make_worker):
    w = make_worker()
    w.run("reset", {"empty": True})
    w.run("exec", {"code": SUZANNE})
    j = w.run("preview", {"res": [32, 32], "samples": 2})
    assert j["status"] == "succeeded", j
    assert w.run("exec", {"code": "import bpy\nRESULT=sorted(o.name for o in bpy.data.objects)"})["result"]["value"] == ["Suzanne"]


def test_scene_eevee_id_and_handlers(make_worker, real_bin):
    w = make_worker()
    scene = w.run("scene")["result"]
    expected = "BLENDER_EEVEE" if _version(real_bin) >= (5, 0, 0) else "BLENDER_EEVEE_NEXT"
    assert scene["eevee_engine"] == expected
    code = "import bpy\nh=bpy.app.handlers\nRESULT={n: [f.__name__ for f in getattr(h, n)] for n in ('render_stats','render_write')}"
    v = w.run("exec", {"code": code})["result"]["value"]
    assert "_on_stats" in v["render_stats"] and "_on_write" in v["render_write"]


def test_copy_save_does_not_touch_the_dirty_flag_or_filepath(make_worker, env):
    w = make_worker()
    target = env.workspace / "copy-probe.blend"
    code = (
        "import bpy\nbpy.ops.mesh.primitive_cube_add()\nbefore = bpy.data.is_dirty\n"
        f"bpy.ops.wm.save_as_mainfile(filepath={str(target)!r}, copy=True)\n"
        "RESULT = [before, bpy.data.is_dirty, bpy.data.filepath]"
    )
    before, after, filepath = w.run("exec", {"code": code})["result"]["value"]
    assert before == after and filepath == "" and target.is_file()


def test_user_code_cannot_quit_blender(make_worker):
    w = make_worker()
    pid = w.daemon_pid()
    assert w.run("exec", {"code": "import bpy\nRESULT=list(bpy.ops.wm.quit_blender())"})["status"] == "succeeded"
    j = w.run("exec", {"code": "import sys\nsys.exit(0)"})
    assert j["status"] == "failed" and "SystemExit" in j["error"]["message"]
    assert w.run("exec", {"code": "RESULT=5"})["result"]["value"] == 5 and w.daemon_pid() == pid


def test_save_open_and_boot_restore_round_trip(make_worker, env, real_bin):
    w = make_worker()
    w.run("exec", {"code": SUZANNE})
    assert w.run("save", {"target": "keep/scene"})["status"] == "succeeded"
    assert (env.workspace / "keep" / "scene.blend").is_file()
    w.run("reset", {})
    assert "Suzanne" not in w.run("exec", {"code": "import bpy\nRESULT=[o.name for o in bpy.data.objects]"})["result"]["value"]
    assert w.run("open", {"source": "keep/scene"})["status"] == "succeeded"
    assert "Suzanne" in w.run("exec", {"code": "import bpy\nRESULT=[o.name for o in bpy.data.objects]"})["result"]["value"]
    deps = json.loads((env.workspace / ".autosave.deps.json").read_text())
    assert deps["blend_paths"] == []
    w.stop()
    # A new worker on the same VM disk loads the autosave (boot restore).
    w2 = bh.InProcessWorker(env, real_bin, sigint_grace_secs=8.0).start(timeout=180)
    try:
        h = w2.health()
        assert h["restored_from"].startswith("autosave@") and h["dirty_scene"] is True
        assert "Suzanne" in w2.run("exec", {"code": "import bpy\nRESULT=[o.name for o in bpy.data.objects]"})["result"]["value"]
    finally:
        w2.stop()


def test_exec_timeout_restores_the_last_autosave(make_worker):
    w = make_worker()
    w.run("exec", {"code": SUZANNE})
    pid = w.daemon_pid()
    j = w.run("exec", {"code": "import bpy\nbpy.ops.mesh.primitive_cube_add()\nwhile True:\n    pass"}, timeout_secs=2)
    assert j["status"] == "timed_out" and j["scene_restored_from"].startswith("autosave@")
    assert w.daemon_pid() != pid
    names = w.run("exec", {"code": "import bpy\nRESULT=sorted(o.name for o in bpy.data.objects)"})["result"]["value"]
    assert "Suzanne" in names and "Cube.001" not in names


def test_render_cancel_on_real_cycles(make_worker):
    w = make_worker(sigint_grace_secs=60.0)
    # No adaptive sampling / time limit: the render really takes long on CPU.
    w.run("exec", {"code": "import bpy\nsc=bpy.context.scene\nsc.cycles.use_adaptive_sampling=False\nsc.cycles.time_limit=0"})
    pid = w.daemon_pid()
    job = w.submit("preview", {"res": [800, 800], "samples": 4096}).json()
    with w.client() as c:
        assert bh.wait_until(lambda: c.get(f"/v1/blender/jobs/{job['job_id']}").json()["status"] == "running", 10)
        time.sleep(1.5)
        assert c.delete(f"/v1/blender/jobs/{job['job_id']}").status_code == 202
        done = c.get(f"/v1/blender/jobs/{job['job_id']}", params={"wait_secs": 55}).json()
        if done["status"] not in ("cancelled",):
            done = c.get(f"/v1/blender/jobs/{job['job_id']}", params={"wait_secs": 55}).json()
    assert done["status"] == "cancelled"
    assert bh.wait_until(lambda: w.daemon_pid() not in (None, pid) and w.health()["daemon_state"] == "ready", 30)
    assert w.run("exec", {"code": "RESULT=6"})["result"]["value"] == 6


def _make_blend_with_autorun(w, env, marker):
    code = (
        "import bpy\n"
        "t = bpy.data.texts.new('auto.py')\n"
        "t.write('open(%r, \"w\").write(\"ran\")\\n' % ARGS['marker'])\n"
        "t.use_module = True\n"
        "sc = bpy.context.scene\n"
        "sc.render.engine = 'CYCLES'\nsc.cycles.samples = 2\nsc.render.resolution_x = 32\nsc.render.resolution_y = 24\n"
    )
    j = w.run("exec", {"code": code, "args": {"marker": str(marker)}})
    assert j["status"] == "succeeded", j["error"]
    assert w.run("save", {"target": "drive:proj/shot"})["status"] == "succeeded"


def test_daemon_open_never_runs_embedded_scripts(make_worker, env, tmp_path):
    w = make_worker()
    marker = tmp_path / "autorun-marker"
    _make_blend_with_autorun(w, env, marker)
    j = w.run("open", {"source": "drive:proj/shot.blend"})
    assert j["status"] == "succeeded", j["error"]
    assert not marker.exists()
    assert w.run("exec", {"code": "import bpy\nRESULT='auto.py' in bpy.data.texts"})["result"]["value"] is True


def test_corrupt_autosave_is_quarantined_on_real_blender(env, real_bin):
    env.workspace.mkdir(parents=True, exist_ok=True)
    (env.workspace / ".autosave.blend").write_bytes(b"BLENDER-v405" + os.urandom(4096))
    w = bh.InProcessWorker(env, real_bin).start(timeout=180)
    try:
        h = w.health()
        assert h["error"] is None and h["restored_from"] is None and h["loaded"] is True
        assert any(Path(w.settings.quarantine_dir).iterdir())
        names = w.run("exec", {"code": "import bpy\nRESULT=sorted(o.name for o in bpy.data.objects)"})["result"]["value"]
        assert names == ["Camera", "Cube", "Light"]
    finally:
        w.stop()


def test_batch_ranges_progress_resume_and_autoexec(make_worker, env, tmp_path):
    w = make_worker()
    marker = tmp_path / "autorun-marker"
    _make_blend_with_autorun(w, env, marker)
    j = w.run("batch", {"blend": "drive:proj/shot.blend", "out": "drive:proj/frames", "frames": "1-3,5"})
    assert j["status"] == "succeeded", j["stdout"][-2000:]
    out = env.drive / "proj" / "frames"
    assert sorted(p.name for p in out.iterdir()) == ["frame_0001.png", "frame_0002.png", "frame_0003.png", "frame_0005.png"]
    assert j["stdout"].count('"event": "frame_written"') == 4 and j["stdout"].count("Saved:") == 4
    assert _png_size((out / "frame_0001.png").read_bytes()) == (32, 24)
    assert not marker.exists()  # --disable-autoexec by default (D4)
    # Resume: a frame cut short (no IEND) is deleted and re-rendered, good frames are skipped.
    keep = (out / "frame_0001.png").stat().st_mtime_ns
    data = (out / "frame_0002.png").read_bytes()
    (out / "frame_0002.png").write_bytes(data[: len(data) // 2])
    (out / "frame_0003.png").write_bytes(b"")
    j = w.run("batch", {"blend": "drive:proj/shot.blend", "out": "drive:proj/frames", "frames": "1-3,5", "samples": 1})
    assert j["status"] == "succeeded"
    assert (out / "frame_0001.png").stat().st_mtime_ns == keep
    assert MOD.png_is_complete(str(out / "frame_0002.png")) and MOD.png_is_complete(str(out / "frame_0003.png"))
    assert j["stdout"].count('"event": "frame_written"') == 2
    # Opt-in: embedded scripts run with trust_blend_scripts.
    j = w.run("batch", {"blend": "drive:proj/shot.blend", "out": "drive:proj/frames2", "frames": "1", "trust_blend_scripts": True})
    assert j["status"] == "succeeded" and marker.read_text() == "ran"


def test_sigkill_mid_frame_leaves_no_valid_looking_partial(real_bin, tmp_path):
    """V16 measurement: does Blender write frames in place or via rename? Either way the IEND
    check must classify whatever is left as invalid. The observation is printed for the report."""
    out = tmp_path / "frames"
    blend_dir = tmp_path / "b"
    blend_dir.mkdir()
    blend = blend_dir / "big.blend"
    mk = (
        "import bpy\nsc=bpy.context.scene\nsc.render.engine='CYCLES'\nsc.cycles.device='CPU'\nsc.cycles.samples=1\n"
        "sc.render.resolution_x=6000\nsc.render.resolution_y=6000\nsc.render.image_settings.compression=100\n"
        f"bpy.ops.wm.save_as_mainfile(filepath={str(blend)!r})\n"
    )
    subprocess.run([real_bin, "-b", "--factory-startup", "--python-expr", mk], capture_output=True, timeout=300, check=True)
    proc = subprocess.Popen(
        [real_bin, "-b", "--factory-startup", str(blend), "-o", str(out / "frame_####"), "-F", "PNG", "-f", "1"],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
    )
    seen = []
    deadline = time.monotonic() + 600
    try:
        while time.monotonic() < deadline and proc.poll() is None:
            if out.is_dir():
                names = sorted(os.listdir(out))
                if names:
                    seen = names
                    os.killpg(proc.pid, signal.SIGKILL)
                    break
            time.sleep(0.002)
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()
    leftovers = {n: (out / n).stat().st_size for n in (sorted(os.listdir(out)) if out.is_dir() else [])}
    valid = {n: MOD.png_is_complete(str(out / n)) for n in leftovers}
    print("V16", Path(real_bin).parent.name, json.dumps({"seen_first": seen, "leftovers": leftovers, "iend_valid": valid}))
    # A frame that was cut short must never pass the resume/success check.
    for name, size in leftovers.items():
        if name.startswith("frame_") and valid[name]:
            assert size > 1000


@pytest.mark.skipif(not os.environ.get("BLENDER_REAL_TARBALL_DIR"), reason="set BLENDER_REAL_TARBALL_DIR to the official .tar.xz files")
@pytest.mark.parametrize("version", ["5.2.5", "4.5.17"])
def test_full_boot_from_the_pinned_tarball_with_warmup(env, version, monkeypatch):
    """Boot exactly like the VM (size -> sha256 -> extract -> ldd -> daemon -> warm-up), except
    that the 'download' copies the official tarball from disk instead of the network."""
    import shutil

    local = Path(os.environ["BLENDER_REAL_TARBALL_DIR"]) / f"blender-{version}-linux-x64.tar.xz"
    if not local.is_file():
        pytest.skip(f"{local} missing")
    url, size, _sha = MOD.BLENDER_RELEASES[version]
    copied = []

    def fake_download(u, expected_size, dest, progress=None, opener=None):
        assert u == url and expected_size == size
        shutil.copyfile(local, dest)
        copied.append(dest)
        if progress:
            progress(size, size)

    monkeypatch.setattr(MOD, "download_release", fake_download)
    w = bh.InProcessWorker(env, "", model=f"blender/{version}", skip_warmup=False, sigint_grace_secs=8.0)
    try:
        w.start(timeout=600)
        h = w.health()
        assert h["blender_version"] == version and h["stage"] == "ready" and h["warmup_secs"] is not None
        install = Path(w.settings.content_root) / f"blender-{version}"
        assert (install / ".cbp-verified").read_text() == MOD.BLENDER_RELEASES[version][2]
        assert not Path(copied[0]).exists()  # the archive is removed after extraction
        assert not (Path(w.settings.content_root) / f"blender-{version}.tmp").exists()
        assert w.run("exec", {"code": "import bpy\nRESULT=bpy.app.version_string"})["result"]["value"].startswith(version)
        # The first jobs on a freshly extracted tree: preview + every export format.
        assert w.run("exec", {"code": SUZANNE})["status"] == "succeeded"
        j = w.run("preview", {"res": [32, 32], "samples": 2})
        assert j["status"] == "succeeded", j
        for fmt in ("glb", "obj", "fbx", "stl", "blend"):
            j = w.run("export", {"format": fmt})
            assert j["status"] == "succeeded", (fmt, j["error"], j["stderr"][-2000:])
    finally:
        w.stop()
        shutil.rmtree(Path(w.settings.content_root) / f"blender-{version}", ignore_errors=True)
