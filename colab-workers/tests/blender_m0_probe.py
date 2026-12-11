"""WP-M0 live probe for the Blender worker (plan §5.1). NOT a pytest module; it runs on a Colab VM.

Run only with the owner's approval (it spends compute units). Session name must NOT start with
`colabdash-` so the dashboard's kill-all sweep never touches it:

  trap 'colab stop -s cbm0-probe' EXIT
  colab new -s cbm0-probe --gpu L4
  colab upload -s cbm0-probe colab-workers/blender_server.py /content/blender_server.py
  colab exec -s cbm0-probe --timeout 1800 < colab-workers/tests/blender_m0_probe.py > m0_probe.out 2>&1
  colab stop -s cbm0-probe; colab sessions   # cbm0-probe must be gone

The script contains no secrets and reuses the worker's own code (download pins, GPU preferences,
daemon) from /content/blender_server.py. Every section prints a `=== <name> ===` header.
Checks: 1 (os/apt/ldd/download), 2 (OPTIX/CUDA devices, cold/warm render), 2b (socket daemon
round trip through the real worker on port 8010), 3 (EEVEE/EGL, measured only), 4 (disk), 7 (download
speed). 1b/5/6/8 need `colab upload`/the app and are run separately (see plan §5.1).
"""

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

WORKER = "/content/blender_server.py"
VERSION = os.environ.get("M0_BLENDER_VERSION", "5.2.5")
PORT = 8010


def section(name):
    print("\n=== %s ===" % name, flush=True)


def run(cmd, timeout=120, **kw):
    t0 = time.monotonic()
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, **kw)
        out = (proc.stdout + proc.stderr).strip()
        print("$ %s\n-> rc=%s in %.1fs\n%s" % (" ".join(cmd)[:200], proc.returncode, time.monotonic() - t0, out[-4000:]), flush=True)
        return proc
    except subprocess.TimeoutExpired:
        print("$ %s\n-> TIMEOUT after %ss" % (" ".join(cmd)[:200], timeout), flush=True)
        return None


def load_worker():
    spec = importlib.util.spec_from_file_location("blender_server_m0", WORKER)
    mod = importlib.util.module_from_spec(spec)
    sys.modules["blender_server_m0"] = mod
    spec.loader.exec_module(mod)
    return mod


def main():
    section("1 os / gpu / driver")
    run(["cat", "/etc/os-release"])
    run(["nvidia-smi", "--query-gpu=name,driver_version,memory.total,compute_cap", "--format=csv"])
    run(["python3", "--version"])

    mod = load_worker()
    url, size, sha = mod.BLENDER_RELEASES[VERSION]
    work = tempfile.mkdtemp(prefix="cbm0-", dir="/content")
    archive = os.path.join(work, "blender.tar.xz")

    section("7 download speed + 1 size/sha256")
    t0 = time.monotonic()
    mod.download_release(url, size, archive)
    dl = time.monotonic() - t0
    print("download_secs=%.1f MBps=%.1f" % (dl, size / 1e6 / max(dl, 1e-6)), flush=True)
    t0 = time.monotonic()
    mod.verify_release_file(archive, size, sha)
    print("verify_secs=%.1f sha256=OK" % (time.monotonic() - t0), flush=True)
    t0 = time.monotonic()
    binary = mod.extract_release(archive, os.path.join(work, "blender"))
    print("extract_secs=%.1f" % (time.monotonic() - t0), flush=True)
    os.unlink(archive)

    section("1 ldd / ldconfig / apt map")
    missing = mod.missing_shared_libs(binary)
    pkgs, unknown = mod.apt_packages_for(missing)
    print(json.dumps({"missing": missing, "apt": pkgs, "unmapped": unknown}), flush=True)
    run(["sh", "-c", "ldconfig -p | grep -E 'libEGL.so.1|libGL.so.1' ; ls /usr/share/glvnd/egl_vendor.d/ 2>&1"])
    if pkgs:
        t0 = time.monotonic()
        mod.apt_install(pkgs)
        print("apt_secs=%.1f still_missing=%s" % (time.monotonic() - t0, mod.missing_shared_libs(binary)), flush=True)

    section("2 cycles devices + cold/warm 64x64 16spp")
    for kind in ("OPTIX", "CUDA"):
        expr = mod.GPU_PREFS_SOURCE + (
            "\nimport bpy, time, json\n"
            "p = bpy.context.preferences.addons['cycles'].preferences\n"
            "p.refresh_devices()\n"
            "print('DEVICES', json.dumps([(d.type, d.name) for d in p.devices]))\n"
            "got = apply_gpu_prefs()\n"
            "try:\n    p.compute_device_type = %r\n    for d in p.devices: d.use = (d.type == %r)\nexcept TypeError as e:\n    print('NO_%s', e)\n"
            "sc = bpy.context.scene; sc.render.engine='CYCLES'; sc.cycles.device='GPU'; sc.cycles.samples=16\n"
            "sc.render.resolution_x=64; sc.render.resolution_y=64; sc.render.filepath='/content/cbm0_%s.png'\n"
            "for label in ('cold', 'warm'):\n"
            "    t0=time.time(); r=bpy.ops.render.render(write_still=True); print('RENDER', label, r, round(time.time()-t0, 2))\n"
            "print('APPLY_GPU_PREFS', got)\n"
        ) % (kind, kind, kind, kind.lower())
        run([binary, "-b", "--factory-startup", "--gpu-backend", "opengl", "--python-expr", expr], timeout=1200,
            env=dict(os.environ, XDG_CACHE_HOME="/content/.cache"))

    section("3 eevee / egl (measure only, separate process)")
    expr = (
        "import bpy, gpu\n"
        "sc=bpy.context.scene; ids=[e.identifier for e in bpy.types.RenderSettings.bl_rna.properties['engine'].enum_items]\n"
        "sc.render.engine = 'BLENDER_EEVEE' if 'BLENDER_EEVEE' in ids else 'BLENDER_EEVEE_NEXT'\n"
        "sc.render.resolution_x=16; sc.render.resolution_y=16; sc.render.filepath='/content/cbm0_eevee.png'\n"
        "bpy.ops.render.render(write_still=True)\n"
        "print('RENDERER', gpu.platform.renderer_get())\n"
    )
    proc = run([binary, "-b", "--factory-startup", "--python-expr", expr], timeout=120)
    print("eevee_exit=%s" % (proc.returncode if proc else "timeout"), flush=True)

    section("4 disk")
    run(["df", "-h", "/content", "/tmp", "/run"])
    run(["findmnt", "/content"])

    section("2b socket daemon round trip through the real worker")
    run_dir = tempfile.mkdtemp(prefix="cbm0run-", dir="/run")
    os.chmod(run_dir, 0o700)
    token = "bwt-" + os.urandom(32).hex()
    fd = os.open(os.path.join(run_dir, "token"), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    os.write(fd, token.encode())
    os.close(fd)
    content = tempfile.mkdtemp(prefix="cbm0content-", dir="/content")
    env = dict(os.environ, COLAB_BLENDER_TEST_MODE="1", BLENDER_BIN=binary, BLENDER_CONTENT_ROOT=content, BLENDER_RUN_DIR=run_dir)
    log = open(os.path.join(work, "worker.log"), "w")
    t0 = time.monotonic()
    worker = subprocess.Popen([sys.executable, WORKER, "--port", str(PORT)], env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)

    def call(method, path, body=None, timeout=120):
        req = urllib.request.Request("http://127.0.0.1:%d%s" % (PORT, path), method=method,
                                     data=json.dumps(body).encode() if body is not None else None,
                                     headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read())

    try:
        health = {}
        while time.monotonic() - t0 < 900:
            try:
                health = call("GET", "/health")
                if health.get("loaded") or health.get("error"):
                    break
            except OSError:
                pass
            time.sleep(1)
        print("ready_secs=%.1f health=%s" % (time.monotonic() - t0, json.dumps({k: health.get(k) for k in ("stage", "error", "cycles_device", "warmup_secs", "blender_version")})), flush=True)
        suzanne = "import bpy\nbpy.ops.mesh.primitive_monkey_add()\nRESULT=len(bpy.data.objects)"
        for label in ("exec", "exec-warm"):
            t1 = time.monotonic()
            job = call("POST", "/v1/blender/jobs", {"type": "exec", "params": {"code": suzanne}, "wait_secs": 55})
            print(label, job["status"], job.get("result"), "secs=%.2f" % (time.monotonic() - t1), flush=True)
        for label in ("render-cold", "render-warm"):
            t1 = time.monotonic()
            job = call("POST", "/v1/blender/jobs", {"type": "preview", "params": {"res": [256, 256], "samples": 16}, "wait_secs": 55})
            print(label, job["status"], job.get("artifact"), job.get("error"), "secs=%.2f" % (time.monotonic() - t1), flush=True)
    finally:
        worker.terminate()
        try:
            worker.wait(30)
        except subprocess.TimeoutExpired:
            worker.kill()
        log.close()
        print(open(os.path.join(work, "worker.log")).read()[-3000:], flush=True)
        shutil.rmtree(work, ignore_errors=True)
        shutil.rmtree(content, ignore_errors=True)
        shutil.rmtree(run_dir, ignore_errors=True)
    print("\n=== done ===", flush=True)


if __name__ == "__main__":
    main()
