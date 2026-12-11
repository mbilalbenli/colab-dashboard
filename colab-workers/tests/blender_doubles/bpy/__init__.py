"""Minimal `bpy` double for colab-workers/blender_server.py tests.

Only what the embedded daemon, the batch `--python-expr` template and the tests touch. Behaviour
mirrors what was measured on real Blender 5.2.5 / 4.5.17:
  * one SIGINT sets the break flag (render returns {'CANCELLED'}), a second one exits with code 2;
  * `wm.quit_blender` is deferred in background mode (returns FINISHED, the process keeps running);
  * `Saved: '<path>'` is printed at C level (fd 1) after a still render;
  * `ImageFormatSettings.media_type` only exists from 5.0 on; the EEVEE id differs per version.

Dynamic knobs come from the JSON file named by FAKE_BLENDER_CONTROL (read on every call):
  mode: "" | "crash" | "hang" | "huge_output" | "exit0_no_frames" | "abort_on_load"
  render_secs: total wall time of one fake render (default 0.05)
  gpu: "" | "CUDA" | "OPTIX"
"""

import json
import os
import struct
import sys
import time
import zlib

VERSION = tuple(int(x) for x in os.environ.get("FAKE_BLENDER_VERSION", "5.2.5").split("."))
_BREAK = {"flag": False}


def control():
    path = os.environ.get("FAKE_BLENDER_CONTROL")
    if not path:
        return {}
    try:
        with open(path) as fh:
            return json.load(fh)
    except (OSError, ValueError):
        return {}


def _c_print(text):
    os.write(1, (text + "\n").encode("utf-8"))


def png_bytes(w=4, h=4):
    raw = b"".join(b"\x00" + b"\x80\x40\x20" * w for _ in range(h))

    def chunk(kind, data):
        c = struct.pack(">I", len(data)) + kind + data
        return c + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


# ------------------------------------------------------------------ data model
class _ID(object):
    def __init__(self, name):
        self.name = name
        self.users = 0


class CameraData(_ID):
    def __init__(self, name):
        _ID.__init__(self, name)
        self.angle = 0.6911
        self.clip_end = 100.0


class LightData(_ID):
    def __init__(self, name, type="POINT"):
        _ID.__init__(self, name)
        self.type = type


class MeshData(_ID):
    pass


class Object(_ID):
    def __init__(self, name, data=None, type=None):
        _ID.__init__(self, name)
        self.data = data
        if data is not None:
            data.users += 1
        if type is None:
            type = "CAMERA" if isinstance(data, CameraData) else "LIGHT" if isinstance(data, LightData) else "MESH" if data is not None else "EMPTY"
        self.type = type
        self.location = [0.0, 0.0, 0.0]
        self.rotation_euler = [0.0, 0.0, 0.0]
        self.dimensions = [2.0, 2.0, 2.0] if type == "MESH" else [0.0, 0.0, 0.0]
        self.hide_render = False
        self.material_slots = []
        self.select = False

    @property
    def matrix_world(self):
        x, y, z = self.location
        return [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z], [0.0, 0.0, 0.0, 1.0]]

    @property
    def bound_box(self):
        if self.type != "MESH":
            return [(0.0, 0.0, 0.0)] * 8
        return [(sx, sy, sz) for sx in (-1.0, 1.0) for sy in (-1.0, 1.0) for sz in (-1.0, 1.0)]

    def to_json(self):
        return {"name": self.name, "type": self.type, "location": list(self.location)}


class _Collection(object):
    def __init__(self, items, factory=None):
        self._items = items
        self._factory = factory

    def __iter__(self):
        return iter(list(self._items))

    def __len__(self):
        return len(self._items)

    def __getitem__(self, key):
        if isinstance(key, int):
            return self._items[key]
        for it in self._items:
            if it.name == key:
                return it
        raise KeyError(key)

    def __contains__(self, key):
        return any(it.name == key or it is key for it in self._items)

    def get(self, key, default=None):
        try:
            return self[key]
        except KeyError:
            return default

    def new(self, name, *args, **kwargs):
        obj = self._factory(_unique(name, self._items), *args, **kwargs)
        self._items.append(obj)
        _mark_dirty()
        return obj

    def remove(self, obj, do_unlink=True):
        if obj in self._items:
            self._items.remove(obj)
            data = getattr(obj, "data", None)
            if data is not None:
                data.users = max(0, data.users - 1)
        if obj in STATE["scene_objects"]:
            STATE["scene_objects"].remove(obj)
        _mark_dirty()


def _unique(name, items):
    names = {i.name for i in items}
    if name not in names:
        return name
    n = 1
    while "%s.%03d" % (name, n) in names:
        n += 1
    return "%s.%03d" % (name, n)


class ImageSettings(object):
    def __init__(self):
        self.file_format = "PNG"
        self.color_mode = "RGBA"
        if VERSION >= (5, 0, 0):
            self.media_type = "IMAGE"


class RenderSettings(object):
    def __init__(self):
        self.engine = "BLENDER_EEVEE" if VERSION >= (5, 0, 0) else "BLENDER_EEVEE_NEXT"
        self.resolution_x = 1920
        self.resolution_y = 1080
        self.resolution_percentage = 100
        self.filepath = "/tmp/"
        self.image_settings = ImageSettings()
        self.use_overwrite = True
        self.use_placeholder = False
        self.use_file_extension = True


class CyclesSettings(object):
    def __init__(self):
        self.samples = 128
        self.device = "CPU"
        self.use_adaptive_sampling = True


class _SceneCollection(object):
    def __init__(self):
        self.objects = self

    def link(self, ob):
        if ob not in STATE["scene_objects"]:
            STATE["scene_objects"].append(ob)
        _mark_dirty()


class Scene(_ID):
    def __init__(self):
        _ID.__init__(self, "Scene")
        self.render = RenderSettings()
        self.cycles = CyclesSettings()
        self.camera = None
        self.frame_start = 1
        self.frame_end = 250
        self.frame_current = 1
        self.collection = _SceneCollection()

    @property
    def objects(self):
        return _Collection(STATE["scene_objects"])

    def frame_set(self, n):
        self.frame_current = int(n)


STATE = {}


def _mark_dirty():
    if VERSION < (5, 0, 0):
        STATE["is_dirty"] = True


def _factory(empty=False):
    STATE.clear()
    STATE.update(objects=[], cameras=[], lights=[], meshes=[], scene_objects=[], filepath="", is_dirty=False, texts=[])
    scene = Scene()
    STATE["scene"] = scene
    if not empty:
        mesh = MeshData("Cube")
        STATE["meshes"].append(mesh)
        cube = Object("Cube", mesh)
        light_d = LightData("Light")
        STATE["lights"].append(light_d)
        light = Object("Light", light_d)
        light.location = [4.0, 1.0, 6.0]
        cam_d = CameraData("Camera")
        STATE["cameras"].append(cam_d)
        cam = Object("Camera", cam_d)
        cam.location = [7.0, -7.0, 5.0]
        for ob in (cube, light, cam):
            STATE["objects"].append(ob)
            STATE["scene_objects"].append(ob)
        scene.camera = cam
    STATE["is_dirty"] = False


_factory()


def _serialize():
    sc = STATE["scene"]
    return {
        "fake_blend": 1,
        "objects": [o.to_json() for o in STATE["scene_objects"]],
        "camera": sc.camera.name if sc.camera is not None else None,
        "frame_start": sc.frame_start,
        "frame_end": sc.frame_end,
        "samples": sc.cycles.samples,
        "res": [sc.render.resolution_x, sc.render.resolution_y],
        "engine": sc.render.engine,
        "autoexec_marker": STATE.get("autoexec_marker"),
    }


def _load(doc):
    _factory(empty=True)
    sc = STATE["scene"]
    for od in doc.get("objects", []):
        t = od.get("type", "MESH")
        if t == "CAMERA":
            data = CameraData(od["name"])
            STATE["cameras"].append(data)
        elif t == "LIGHT":
            data = LightData(od["name"])
            STATE["lights"].append(data)
        elif t == "MESH":
            data = MeshData(od["name"])
            STATE["meshes"].append(data)
        else:
            data = None
        ob = Object(od["name"], data, type=t)
        ob.location = list(od.get("location", [0, 0, 0]))
        STATE["objects"].append(ob)
        STATE["scene_objects"].append(ob)
        if od["name"] == doc.get("camera"):
            sc.camera = ob
    sc.frame_start = doc.get("frame_start", 1)
    sc.frame_end = doc.get("frame_end", 250)
    sc.cycles.samples = doc.get("samples", 128)
    sc.render.resolution_x, sc.render.resolution_y = doc.get("res", [1920, 1080])
    sc.render.engine = doc.get("engine", sc.render.engine)
    STATE["autoexec_marker"] = doc.get("autoexec_marker")


# ------------------------------------------------------------------ app
class _Handlers(object):
    def __init__(self):
        for name in ("render_stats", "render_post", "render_write", "render_init", "render_cancel", "render_complete", "render_pre", "load_post"):
            setattr(self, name, [])

    @staticmethod
    def persistent(fn):
        return fn


class app(object):
    version = VERSION
    version_string = "%d.%d.%d %s" % (VERSION + ("LTS",))
    handlers = _Handlers()
    background = True


# ------------------------------------------------------------------ ops
FINISHED = {"FINISHED"}


def _write_atomic(path, data):
    tmp = path + "@"
    with open(tmp, "wb") as fh:
        fh.write(data)
    os.replace(tmp, path)


class _wm(object):
    @staticmethod
    def save_as_mainfile(filepath="", copy=False, compress=False, **kw):
        _write_atomic(filepath, json.dumps(_serialize()).encode("utf-8"))
        if not copy:
            STATE["filepath"] = filepath
            STATE["is_dirty"] = False
        print('Info: Saved copy as "%s"' % os.path.basename(filepath) if copy else 'Info: Saved "%s"' % os.path.basename(filepath))
        return FINISHED

    @staticmethod
    def open_mainfile(filepath="", load_ui=True, use_scripts=True, **kw):
        if control().get("mode") == "abort_on_load":
            os.abort()
        try:
            with open(filepath, "rb") as fh:
                doc = json.loads(fh.read().decode("utf-8"))
            if doc.get("fake_blend") != 1:
                raise ValueError("not a fake blend")
        except (OSError, ValueError, UnicodeDecodeError):
            raise RuntimeError("Error: Cannot read file \"%s\": File format is not supported" % filepath)
        _load(doc)
        STATE["filepath"] = filepath
        STATE["is_dirty"] = False
        marker = doc.get("autoexec_marker")
        if marker and use_scripts and AUTOEXEC["enabled"]:
            with open(marker, "w") as fh:
                fh.write("ran")
        return FINISHED

    @staticmethod
    def read_factory_settings(use_empty=False, **kw):
        _factory(empty=use_empty)
        return FINISHED

    @staticmethod
    def quit_blender():
        return FINISHED

    @staticmethod
    def obj_export(filepath="", export_selected_objects=False, **kw):
        base = os.path.splitext(filepath)[0]
        with open(filepath, "w") as fh:
            fh.write("mtllib %s.mtl\n" % os.path.basename(base))
            for ob in STATE["scene_objects"]:
                if ob.type == "MESH":
                    fh.write("o %s\nv 0 0 0\n" % ob.name)
        with open(base + ".mtl", "w") as fh:
            fh.write("newmtl Material\n")
        return FINISHED

    @staticmethod
    def stl_export(filepath="", export_selected_objects=False, **kw):
        with open(filepath, "wb") as fh:
            fh.write(b"\x00" * 80 + struct.pack("<I", 0))
        return FINISHED


AUTOEXEC = {"enabled": False}


class _export_scene(object):
    @staticmethod
    def gltf(filepath="", export_format="GLB", use_selection=False, **kw):
        if export_format != "GLB":
            raise TypeError("enum \"%s\" not found in ('GLB', 'GLTF_SEPARATE')" % export_format)
        with open(filepath, "wb") as fh:
            fh.write(b"glTF" + struct.pack("<II", 2, 12))
        return FINISHED

    @staticmethod
    def fbx(filepath="", use_selection=False, **kw):
        with open(filepath, "wb") as fh:
            fh.write(b"Kaydara FBX Binary  \x00")
        return FINISHED


def _call_handlers(name, *args):
    for fn in list(getattr(app.handlers, name)):
        fn(*args)


class _render(object):
    @staticmethod
    def render(write_still=False, animation=False, **kw):
        ctl = control()
        sc = STATE["scene"]
        samples = max(1, int(sc.cycles.samples))
        total = float(ctl.get("render_secs", 0.05))
        steps = min(samples, 50)
        _call_handlers("render_init", sc)
        i = 0
        while True:
            if ctl.get("mode") == "hang":
                time.sleep(0.05)
                continue
            if _BREAK["flag"]:
                _BREAK["flag"] = False
                _call_handlers("render_cancel", sc)
                return {"CANCELLED"}
            if i >= steps:
                break
            i += 1
            cur = int(round(samples * i / steps))
            text = "Fra:%d | Sample %d/%d" % (sc.frame_current, cur, samples) if VERSION < (5, 0, 0) else "Remaining: 00:00.00 | Mem: 1M | Sample %d/%d" % (cur, samples)
            _call_handlers("render_stats", text)
            time.sleep(total / steps)
        _call_handlers("render_post", sc)
        if write_still:
            path = sc.render.filepath
            _write_atomic(path, png_bytes())
            _call_handlers("render_write", sc)
            _c_print("Saved: '%s'" % path)
        _call_handlers("render_complete", sc)
        return FINISHED


class _mesh(object):
    @staticmethod
    def primitive_cube_add(size=2.0, location=(0.0, 0.0, 0.0), **kw):
        mesh = MeshData(_unique("Cube", STATE["meshes"]))
        STATE["meshes"].append(mesh)
        ob = Object(_unique("Cube", STATE["objects"]), mesh)
        ob.location = list(location)
        STATE["objects"].append(ob)
        STATE["scene_objects"].append(ob)
        _mark_dirty()
        return FINISHED

    @staticmethod
    def primitive_monkey_add(size=2.0, location=(0.0, 0.0, 0.0), **kw):
        mesh = MeshData(_unique("Suzanne", STATE["meshes"]))
        STATE["meshes"].append(mesh)
        ob = Object(_unique("Suzanne", STATE["objects"]), mesh)
        ob.location = list(location)
        STATE["objects"].append(ob)
        STATE["scene_objects"].append(ob)
        _mark_dirty()
        return FINISHED


class ops(object):
    wm = _wm
    export_scene = _export_scene
    render = _render
    mesh = _mesh


# ------------------------------------------------------------------ data / context / prefs / types
class _Data(object):
    @property
    def objects(self):
        return _Collection(STATE["objects"], lambda name, data=None: Object(name, data))

    @property
    def cameras(self):
        return _Collection(STATE["cameras"], CameraData)

    @property
    def lights(self):
        return _Collection(STATE["lights"], LightData)

    @property
    def meshes(self):
        return _Collection(STATE["meshes"], MeshData)

    @property
    def scenes(self):
        return _Collection([STATE["scene"]])

    @property
    def materials(self):
        return _Collection([])

    @property
    def texts(self):
        return _Collection(STATE["texts"], _ID)

    @property
    def filepath(self):
        return STATE["filepath"]

    @property
    def is_dirty(self):
        return STATE["is_dirty"]


data = _Data()


class _Device(object):
    def __init__(self, type, name):
        self.type = type
        self.name = name
        self.use = False


class _CyclesPrefs(object):
    def __init__(self):
        self._type = "NONE"
        self.devices = []

    def refresh_devices(self):
        gpu = control().get("gpu", "")
        self.devices = [_Device("CPU", "Fake CPU")]
        if gpu:
            self.devices.insert(0, _Device(gpu, "Fake %s GPU" % gpu))

    @property
    def compute_device_type(self):
        return self._type

    @compute_device_type.setter
    def compute_device_type(self, value):
        gpu = control().get("gpu", "")
        allowed = {"NONE"} | ({gpu, "CUDA"} if gpu == "OPTIX" else {gpu} if gpu else set())
        if value not in allowed:
            raise TypeError("bpy_struct: item.attr = val: enum \"%s\" not found in ('NONE',)" % value)
        self._type = value


class _Addon(object):
    def __init__(self, prefs):
        self.preferences = prefs
        self.module = "cycles"


class _Prefs(object):
    def __init__(self):
        self.addons = {"cycles": _Addon(_CyclesPrefs())}


class _Context(object):
    preferences = _Prefs()

    @property
    def scene(self):
        return STATE["scene"]


context = _Context()


class _EnumItem(object):
    def __init__(self, identifier):
        self.identifier = identifier


class _Prop(object):
    def __init__(self, ids):
        self.enum_items = [_EnumItem(i) for i in ids]


class _RNA(object):
    properties = {"engine": _Prop(["BLENDER_EEVEE" if VERSION >= (5, 0, 0) else "BLENDER_EEVEE_NEXT", "BLENDER_WORKBENCH", "CYCLES"])}


class types(object):
    class RenderSettings(object):
        bl_rna = _RNA()


class utils(object):
    @staticmethod
    def blend_paths(absolute=False, packed=False, local=False):
        return []
