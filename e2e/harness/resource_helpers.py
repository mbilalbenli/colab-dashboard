"""Shared F13/F14 opaque-box helpers: VM resource extractor, mock service state, & mock /health server."""

from __future__ import annotations

import json
import re
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List, Optional, Union


def _to_float(val: Any) -> Optional[float]:
    if val is None or isinstance(val, bool):
        return None
    try:
        num = float(val)
    except (TypeError, ValueError):
        return None
    return num


def _pick_mb(containers: List[Dict[str, Any]], mb_keys: tuple[str, ...], gb_keys: tuple[str, ...], byte_keys: tuple[str, ...] = ()) -> Optional[float]:
    for c in containers:
        for k in mb_keys:
            v = _to_float(c.get(k))
            if v is not None:
                return v
        for k in gb_keys:
            v = _to_float(c.get(k))
            if v is not None:
                return v * 1024.0
        for k in byte_keys:
            v = _to_float(c.get(k))
            if v is not None:
                return v / (1024.0 ** 2)
    return None


def _pick_gb(containers: List[Dict[str, Any]], gb_keys: tuple[str, ...], mb_keys: tuple[str, ...], byte_keys: tuple[str, ...] = ()) -> Optional[float]:
    for c in containers:
        for k in gb_keys:
            v = _to_float(c.get(k))
            if v is not None:
                return v
        for k in mb_keys:
            v = _to_float(c.get(k))
            if v is not None:
                return v / 1024.0
        for k in byte_keys:
            v = _to_float(c.get(k))
            if v is not None:
                return v / (1024.0 ** 3)
    return None


def extract_vm_resources(entry: Optional[Dict[str, Any]]) -> Dict[str, Any]:
    """Normalize VM system resources from worker /health or ServiceRuntimeState dicts.

    Supports top-level fields as well as nested containers (`resources`,
    `system_resources`, `vm_resources`, `hardware`, `telemetry`) and MB/GB unit variants.
    """
    if not isinstance(entry, dict):
        return {}

    containers: List[Dict[str, Any]] = []
    for key in ("resources", "system_resources", "vm_resources", "hardware", "telemetry"):
        sub = entry.get(key)
        if isinstance(sub, dict):
            containers.append(sub)
            for sub_nested in ("gpu", "vram", "ram", "memory", "disk", "storage", "cpu"):
                if isinstance(sub.get(sub_nested), dict):
                    containers.append(sub[sub_nested])
    containers.append(entry)

    gpu_model: Optional[str] = None
    for c in containers:
        for k in ("gpu_model", "gpu_name", "gpu", "device_name", "gpu_type"):
            val = c.get(k)
            if isinstance(val, str) and val.strip():
                gpu_model = val.strip()
                break
        if gpu_model is not None:
            break

    vram_used_mb = _pick_mb(
        containers,
        ("vram_used_mb", "vram_used_mib", "gpu_memory_used_mb"),
        ("vram_used_gb",),
        ("vram_used_bytes",),
    )
    vram_total_mb = _pick_mb(
        containers,
        ("vram_total_mb", "vram_total_mib", "gpu_memory_total_mb"),
        ("vram_total_gb", "vram_gb"),
        ("vram_total_bytes",),
    )
    ram_used_mb = _pick_mb(
        containers,
        ("ram_used_mb", "system_ram_used_mb", "memory_used_mb", "mem_used_mb"),
        ("ram_used_gb", "system_ram_used_gb", "memory_used_gb"),
        ("ram_used_bytes",),
    )
    ram_total_mb = _pick_mb(
        containers,
        ("ram_total_mb", "system_ram_total_mb", "memory_total_mb", "mem_total_mb"),
        ("ram_total_gb", "system_ram_total_gb", "memory_total_gb"),
        ("ram_total_bytes",),
    )
    disk_used_gb = _pick_gb(
        containers,
        ("disk_used_gb", "storage_used_gb"),
        ("disk_used_mb", "storage_used_mb"),
        ("disk_used_bytes",),
    )
    disk_total_gb = _pick_gb(
        containers,
        ("disk_total_gb", "storage_total_gb"),
        ("disk_total_mb", "storage_total_mb"),
        ("disk_total_bytes",),
    )

    cpu_cores: Optional[int] = None
    for c in containers:
        for k in ("cpu_cores", "cpu_count", "cores", "cpus", "num_cpus"):
            val = _to_float(c.get(k))
            if val is not None and val >= 0:
                cpu_cores = int(val)
                break
        if cpu_cores is not None:
            break

    return {
        "gpu_model": gpu_model,
        "vram_used_mb": vram_used_mb,
        "vram_total_mb": vram_total_mb,
        "ram_used_mb": ram_used_mb,
        "ram_total_mb": ram_total_mb,
        "disk_used_gb": disk_used_gb,
        "disk_total_gb": disk_total_gb,
        "cpu_cores": cpu_cores,
    }


def make_running_service_state(
    service_id: str,
    gpu_name: str = "NVIDIA A100-SXM4-80GB",
    vram_used_mb: float = 22528.0,
    vram_total_mb: float = 81920.0,
    ram_used_mb: float = 16384.0,
    ram_total_mb: float = 85504.0,
    disk_used_gb: float = 42.5,
    disk_total_gb: float = 235.7,
    cpu_cores: int = 12,
    local_port: int = 18001,
    active_model_id: Optional[str] = None,
) -> Dict[str, Any]:
    """Build a running ServiceRuntimeState dictionary populated with F13 live VM resources."""
    return {
        "service": service_id,
        "status": "running",
        "session_name": f"colabdash-{service_id}",
        "active_model_id": active_model_id or service_id,
        "local_port": local_port,
        "started_at": "2026-11-29T08:00:00Z",
        "last_activity_at": "2026-11-29T08:05:00Z",
        "error_message": None,
        "tunnel_connected": True,
        "progress": {
            "stage": "ready",
            "stage_index": 8,
            "stage_total": 8,
            "percent": 100.0,
            "detail": "ready",
            "last_log_line": "ready",
            "updated_at": "2026-11-29T08:00:30Z",
        },
        "resources": {
            "gpu_name": gpu_name,
            "gpu_model": gpu_name,
            "vram_used_mb": vram_used_mb,
            "vram_total_mb": vram_total_mb,
            "vram_used_gb": round(vram_used_mb / 1024.0, 2),
            "vram_total_gb": round(vram_total_mb / 1024.0, 2),
            "ram_used_mb": ram_used_mb,
            "ram_total_mb": ram_total_mb,
            "ram_used_gb": round(ram_used_mb / 1024.0, 2),
            "ram_total_gb": round(ram_total_mb / 1024.0, 2),
            "disk_used_gb": disk_used_gb,
            "disk_total_gb": disk_total_gb,
            "cpu_cores": cpu_cores,
        },
    }


def _pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


class MockHealthServer:
    """Controlled local HTTP /health double for feeding boundary telemetry into DashboardProcess."""

    def __init__(self, payload: Dict[str, Any]) -> None:
        self.payload = dict(payload)
        self.port = _pick_free_port()
        self._lock = threading.Lock()
        self._server: Optional[ThreadingHTTPServer] = None
        self._thread: Optional[threading.Thread] = None

    def set_payload(self, payload: Dict[str, Any]) -> None:
        with self._lock:
            self.payload = dict(payload)

    def start(self) -> "MockHealthServer":
        parent = self

        class _Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                if self.path.startswith("/health"):
                    with parent._lock:
                        body = json.dumps(parent.payload).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                else:
                    body = b'{"error":{"message":"not mocked"}}'
                    self.send_response(404)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)

            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

        self._server = ThreadingHTTPServer(("127.0.0.1", self.port), _Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    def stop(self) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None
        if self._thread is not None:
            self._thread.join(timeout=2.0)
            self._thread = None

    def __enter__(self) -> "MockHealthServer":
        return self.start()

    def __exit__(self, *args: Any) -> None:
        self.stop()


SERVICE_LABEL_PATTERNS: Dict[str, re.Pattern[str]] = {
    "qwen_vl": re.compile(r"qwen|chat|vision|sohbet|görüş|gorus|colabdash-qwen_vl", re.I),
    "flux": re.compile(r"flux|image|görsel|gorsel|colabdash-flux", re.I),
    "tts_tr": re.compile(r"tts|türkçe|turkce|ses|colabdash-tts_tr", re.I),
    "blender": re.compile(r"blender|3d|colabdash-blender", re.I),
}

RESOURCE_CARD_PATTERNS: Dict[str, re.Pattern[str]] = {
    "qwen_vl": re.compile(r"Qwen", re.I),
    "flux": re.compile(r"FLUX", re.I),
    "tts_tr": re.compile(r"TTS|Türkçe", re.I),
    "blender": re.compile(r"Blender", re.I),
}


def find_service_card(page: Any, service_id: str) -> Any:
    """Locate a ServiceCard in `[data-tour='services-grid']` by semantic title."""
    grid = page.locator("[data-tour='services-grid']")
    explicit = grid.locator(f"[data-testid='service-card-{service_id}']")
    if explicit.count() >= 1:
        return explicit.first
    pat = RESOURCE_CARD_PATTERNS[service_id]
    return grid.locator("div.card").filter(has_text=pat).first


def find_topbar_shutdown_trigger(page: Any) -> Any:
    """Locate the F14 selectable VM shutdown control in TopBar (never legacy topbar-kill-all)."""
    explicit = page.locator(
        "header.topbar [data-testid='topbar-vm-shutdown'], "
        "header.topbar [data-testid='topbar-shutdown-trigger'], "
        "header.topbar [data-tour='topbar-vm-shutdown'], "
        "header.topbar [data-tour='topbar-shutdown']"
    )
    if explicit.count() >= 1:
        return explicit.first
    return page.locator("header.topbar .topbar-actions button").filter(
        has_text=re.compile(r"stop.*vm|vm.*stop|shutdown|kapat|durdur", re.I)
    ).first


def find_topbar_shutdown_menu(page: Any) -> Any:
    """Locate the open F14 shutdown dropdown menu inside TopBar."""
    return page.locator(
        "[data-testid='topbar-shutdown-menu'], "
        "header.topbar [role='menu'], "
        "header.topbar [role='listbox'], "
        "header.topbar .vm-shutdown-menu, "
        "header.topbar .shutdown-menu, "
        "header.topbar .dropdown-menu"
    ).first


def get_confirmation_dialog(page: Any) -> Any:
    """Locate visible confirmation modal dialog."""
    return page.locator("div[role='dialog'], div.modal-card").first


def open_shutdown_confirmation(page: Any, target: Union[str, List[str]]) -> Any:
    """Open the F14 TopBar shutdown control, select `'ALL'` or specific `service_ids`, and return the confirmation dialog."""
    trigger = find_topbar_shutdown_trigger(page)
    trigger.click()
    time.sleep(0.15)
    menu = find_topbar_shutdown_menu(page)
    menu.wait_for(timeout=2000)

    if target == "ALL":
        all_opt = menu.locator("button, label, [role='menuitem'], [role='option']").filter(
            has_text=re.compile(r"all\s*vms?|tüm\s*vm|tum\s*vm|stop\s*all|tümünü\s*durdur|tümünü\s*kapat", re.I)
        )
        assert all_opt.count() >= 1, f"Expected 'All VMs' option in shutdown menu: {menu.inner_text()}"
        all_opt.first.click()
        time.sleep(0.15)
        dlg = get_confirmation_dialog(page)
        if dlg.count() == 0 or not dlg.is_visible():
            apply_btn = menu.locator("button").filter(
                has_text=re.compile(r"stop|shutdown|kapat|durdur|devam|continue|apply", re.I)
            )
            if apply_btn.count() >= 1:
                apply_btn.last.click()
                time.sleep(0.15)
    else:
        for sid in target:
            pat = SERVICE_LABEL_PATTERNS[sid]
            item = menu.locator(
                f"[data-testid='shutdown-option-{sid}'], button, label, [role='menuitemcheckbox'], [role='menuitem'], [role='option']"
            ).filter(has_text=pat)
            assert item.count() >= 1, f"Expected option for {sid} in shutdown menu: {menu.inner_text()}"
            item.first.click()
            time.sleep(0.1)
        dlg = get_confirmation_dialog(page)
        if dlg.count() == 0 or not dlg.is_visible():
            apply_btn = menu.locator("button").filter(
                has_text=re.compile(r"stop\s*selected|stop\s*\d|shutdown|durdur|kapat", re.I)
            )
            if apply_btn.count() >= 1:
                apply_btn.last.click()
                time.sleep(0.15)

    dlg = get_confirmation_dialog(page)
    dlg.wait_for(timeout=2500)
    return dlg


def confirm_shutdown_dialog(dialog: Any) -> None:
    """Click the destructive confirm action inside the confirmation popup."""
    confirm_btn = dialog.locator("button.btn-danger, button[data-testid='confirm-shutdown']").or_(
        dialog.locator("button").filter(has_text=re.compile(r"confirm|stop|shutdown|kapat|durdur|onayla", re.I))
    )
    assert confirm_btn.count() >= 1, f"Expected confirm button in dialog: {dialog.inner_text()}"
    confirm_btn.first.click()
    time.sleep(0.2)


def cancel_shutdown_dialog(dialog: Any) -> None:
    """Click the Cancel action inside the confirmation popup."""
    cancel_btn = dialog.locator("button[data-testid='cancel-shutdown']").or_(
        dialog.locator("button").filter(has_text=re.compile(r"cancel|[iİ]ptal|vazgeç|vazgec|dismiss", re.I))
    )
    assert cancel_btn.count() >= 1, f"Expected cancel button in dialog: {dialog.inner_text()}"
    cancel_btn.first.click()
    time.sleep(0.15)

