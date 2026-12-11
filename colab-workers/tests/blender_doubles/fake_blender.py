"""Stand-in for the `blender` binary in colab-workers/blender_server.py tests.

Two call shapes, matching what the worker launches:
  * daemon:  blender -b --factory-startup ... --python <daemon.py> -- <daemon args>
             -> puts the `bpy` double on sys.path and runs the REAL embedded daemon source.
  * batch:   blender -b [flags] <file.blend> --python-expr EXPR -o <dir>/frame_#### -F PNG -f <a..b,c>
             -> runs the REAL batch EXPR template against the double, then "renders" each frame
                with 4.5- or 5.x-style log lines, honouring use_overwrite=False (resume).

Like Blender in background mode, the first SIGINT only sets the break flag; the second one exits
with code 2 (creator_signals.cc). Knobs: see bpy/__init__.py (FAKE_BLENDER_CONTROL) and
FAKE_BLENDER_VERSION.
"""

import os
import signal
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import bpy  # noqa: E402  (the double)

_SIGINTS = {"n": 0}


def _on_sigint(signum, frame):
    _SIGINTS["n"] += 1
    if _SIGINTS["n"] > 1:
        os.write(1, b"\nBlender killed\n")
        os._exit(2)
    os.write(1, b"\nSent an internal break event. Press ^C again to kill Blender\n")
    bpy._BREAK["flag"] = True


def _expand(spec):
    frames = []
    for item in spec.split(","):
        if ".." in item:
            a, b = item.split("..")
            frames.extend(range(int(a), int(b) + 1))
        else:
            frames.append(int(item))
    return frames


def run_daemon(argv):
    script = argv[argv.index("--python") + 1]
    sys.argv = [sys.argv[0]] + argv
    with open(script) as fh:
        code = compile(fh.read(), script, "exec")
    exec(code, {"__name__": "__main__", "__file__": script})


def run_batch(argv):
    ctl = bpy.control()
    flags = set()
    blend = None
    expr = None
    out = None
    spec = None
    i = 0
    takes_value = {"--gpu-backend", "--log", "--python-exit-code", "-F", "-o", "-f", "--python-expr"}
    while i < len(argv):
        a = argv[i]
        if a == "--python-expr":
            expr = argv[i + 1]
        elif a == "-o":
            out = argv[i + 1]
        elif a == "-f":
            spec = argv[i + 1]
        if a in takes_value:
            i += 2
            continue
        if a.startswith("-"):
            flags.add(a)
        elif blend is None:
            blend = a
        i += 1
    bpy.AUTOEXEC["enabled"] = "--enable-autoexec" in flags
    version = bpy.VERSION
    os.write(1, ("Blender %d.%d.%d LTS (hash fake)\n" % version).encode())
    try:
        bpy.ops.wm.open_mainfile(filepath=blend, load_ui=False, use_scripts=True)
    except RuntimeError as exc:
        os.write(1, ("%s\n" % exc).encode())
        os.write(1, b"Blender quit\n")
        sys.exit(1)
    if expr:
        exec(compile(expr, "<python-expr>", "exec"), {"__name__": "__main__"})
    mode = ctl.get("mode", "")
    if mode == "exit0_no_frames":
        os.write(1, b"Blender quit\n")
        sys.exit(0)
    if mode == "hang":
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        while True:
            time.sleep(0.1)
    if mode == "huge_output":
        os.write(1, (("x" * 299) + "\n").encode() * 1000)
    sc = bpy.context.scene
    r = sc.render
    frame_secs = float(ctl.get("frame_secs", 0.0))
    for n, frame in enumerate(_expand(spec or "1")):
        path = out.replace("####", "%04d" % frame) + ".png"
        if os.path.exists(path) and not r.use_overwrite:
            os.write(1, ("skipping existing frame \"%s\"\n" % path).encode())
            continue
        if bpy._BREAK["flag"]:
            break
        sc.frame_current = frame
        bpy._call_handlers("render_pre", sc)
        for s in (1, sc.cycles.samples):
            if version >= (5, 0, 0):
                line = "00:00.310  render           | Fra: %d | Remaining: 00:00.00 | Mem: 1M | Sample %d/%d\n" % (frame, s, sc.cycles.samples)
            else:
                line = "Fra:%d Mem:8.42M (Peak 9.12M) | Time:00:00.00 | Sample %d/%d\n" % (frame, s, sc.cycles.samples)
            os.write(1, line.encode())
        if frame_secs:
            deadline = time.time() + frame_secs
            while time.time() < deadline and not bpy._BREAK["flag"]:
                time.sleep(0.01)
            if bpy._BREAK["flag"]:
                break
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as fh:
            fh.write(bpy.png_bytes())
        bpy._call_handlers("render_write", sc)
        prefix = "00:00.320  render           | " if version >= (5, 0, 0) else ""
        os.write(1, ("%sSaved: '%s'\n" % (prefix, path)).encode())
        bpy._call_handlers("render_post", sc)
        if mode == "crash" and n == 0:
            os._exit(1)
    os.write(1, b"\nBlender quit\n")
    sys.exit(0)


def main():
    signal.signal(signal.SIGINT, _on_sigint)
    argv = sys.argv[1:]
    if "--python" in argv and "-f" not in argv:
        run_daemon(argv)
        # Real Blender quits after the --python script returns.
        sys.exit(0)
    run_batch(argv)


if __name__ == "__main__":
    main()
