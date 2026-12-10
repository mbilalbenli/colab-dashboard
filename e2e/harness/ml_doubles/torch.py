"""Minimal torch double for running colab-workers/*.py without GPU/CUDA."""

from __future__ import annotations

import os
from contextlib import ContextDecorator, contextmanager
from typing import Any, Iterator, Optional

import numpy as np


bfloat16 = "bfloat16"
float16 = "float16"
float32 = "float32"


def _gpu_name() -> str:
    return os.environ.get("E2E_ML_GPU_NAME", "NVIDIA L4") or "NVIDIA L4"


def _vram_total_bytes() -> int:
    vram_gb = float(os.environ.get("E2E_ML_VRAM_GB", "15.0") or "15.0")
    return max(0, int(vram_gb * (1024**3)))


def _vram_used_bytes() -> int:
    used_gb = float(os.environ.get("E2E_ML_VRAM_USED_GB", "4.5") or "4.5")
    return max(0, int(used_gb * (1024**3)))


class _DeviceProps:
    def __init__(self, vram_gb: float, name: str) -> None:
        self.total_memory = max(0, int(vram_gb * (1024**3)))
        self.name = name


class _CudaNamespace:
    @staticmethod
    def is_available() -> bool:
        return os.environ.get("E2E_ML_CUDA_AVAILABLE", "1") != "0"

    @staticmethod
    def is_bf16_supported() -> bool:
        return True

    @staticmethod
    def get_device_properties(idx: int = 0) -> _DeviceProps:  # noqa: ARG004
        vram_gb = float(os.environ.get("E2E_ML_VRAM_GB", "15.0") or "15.0")
        return _DeviceProps(vram_gb, _gpu_name())

    @staticmethod
    def get_device_name(idx: int = 0) -> str:  # noqa: ARG004
        if not _CudaNamespace.is_available():
            raise RuntimeError("CUDA unavailable")
        return _gpu_name()

    @staticmethod
    def mem_get_info(idx: int = 0) -> tuple[int, int]:  # noqa: ARG004
        if not _CudaNamespace.is_available():
            raise RuntimeError("CUDA unavailable")
        total = _vram_total_bytes()
        used = _vram_used_bytes()
        return (max(0, total - used), total)

    @staticmethod
    def memory_allocated(idx: int = 0) -> int:  # noqa: ARG004
        if not _CudaNamespace.is_available():
            return 0
        return _vram_used_bytes()

    @staticmethod
    def memory_reserved(idx: int = 0) -> int:  # noqa: ARG004
        if not _CudaNamespace.is_available():
            return 0
        return _vram_used_bytes()

    @staticmethod
    def empty_cache() -> None:
        return


cuda = _CudaNamespace()


class FakeTensor:
    def __init__(self, arr: Any) -> None:
        self._arr = np.asarray(arr)

    @property
    def shape(self) -> tuple[int, ...]:
        return self._arr.shape

    def to(self, device: Any) -> "FakeTensor":  # noqa: ARG002
        return self

    def detach(self) -> "FakeTensor":
        return self

    def cpu(self) -> "FakeTensor":
        return self

    def numpy(self) -> np.ndarray:
        return self._arr

    def __getitem__(self, item: Any) -> "FakeTensor":
        return FakeTensor(self._arr[item])

    def __len__(self) -> int:
        return len(self._arr)


class Generator:
    def __init__(self, device: str = "cpu") -> None:
        self.device = device
        self.seed: Optional[int] = None

    def manual_seed(self, seed: int) -> "Generator":
        self.seed = seed
        return self


@contextmanager
def inference_mode() -> Iterator[None]:
    yield


class no_grad(ContextDecorator):
    """Stand-in for torch.no_grad: usable as `with no_grad():` and as `@no_grad()`."""

    def __enter__(self) -> "no_grad":
        return self

    def __exit__(self, *exc: Any) -> bool:
        return False
