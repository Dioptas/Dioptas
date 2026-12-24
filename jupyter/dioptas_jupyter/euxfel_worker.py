#!/usr/bin/env python3
"""Optional EXtra-data stdio worker for Dioptas Web / JupyterLab on EuXFEL.

Reads JSON-line requests on stdin and replies with JSON lines on stdout.
Supports proposal discovery, fast run listing with detector summaries,
EXtra-data run inspection, single-module 2D primary-detector frame extraction
(Jungfrau, Varex, and other cameras, single- or multi-pulse), and HED
pulse-picker transition filtering with configurable train offset and window.
"""

from __future__ import annotations

import atexit
import bisect
import contextlib
from collections import OrderedDict
from concurrent.futures import Future, ThreadPoolExecutor, wait as _futures_wait
import ctypes
import errno
import hashlib
import json
import mmap
import os
import re
import secrets
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
import warnings
import zipfile
from pathlib import Path
from typing import Any, Callable

import numpy as np

_EUXFEL_EXP_ROOT = Path("/gpfs/exfel/exp")


def _is_euxfel_environment() -> bool:
    """Only expose EuXFEL EXtra-data UI when running on EuXFEL Maxwell (GPFS
    mounted at /gpfs/exfel/exp) or explicitly enabled via DIOPTAS_EUXFEL_ENABLE=1."""
    if os.environ.get("DIOPTAS_EUXFEL_ENABLE") == "1":
        return True
    return _EUXFEL_EXP_ROOT.is_dir()


if _is_euxfel_environment():
    try:
        import extra_data
    except ImportError:
        extra_data = None  # type: ignore[assignment]
else:
    extra_data = None  # type: ignore[assignment]

_PP_RE = re.compile(
    r"(?:^|[_/\-:.])(pp|ppl|ppu|pulse_?picker|picker|shot)(?:$|[_/\-:.0-9])",
    re.IGNORECASE,
)
_PP_IGNORED_KEY_PREFIXES = (
    "alarmcondition",
    "availablescenes",
    "classid",
    "classversion",
    "connected",
    "deviceid",
    "hostname",
    "interfaces",
    "isreadonly",
    "karaboversion",
    "lastcommand",
    "lockedby",
    "acquisitiontime",
    "visibility",
)
_PP_PREFERRED_KEYS = (
    "traintrigger.sequencestart.value",
    "rotor.targetposition.value",
    "sequencestart.value",
    "rotor.actualposition.value",
    "actualposition.value",
    "actualpulseevent.value",
)
_RUN_RE = re.compile(r"^r(\d+)$", re.IGNORECASE)
_PROPOSAL_PATH_RE = re.compile(r"(?:^|/)p(\d{4,6})(?:/|$)")
_EXP_CYCLE_RE = re.compile(r"/exp/([^/]+)/([^/]+)/p(\d{4,6})(?:/|$)")
_JF_SRC_RE = re.compile(r"(?:^|[_/\-])(JF\w*|JNGFR\d*|JUNGFRAU\w*)(?:$|[_/\-:])", re.IGNORECASE)
_VAREX_NUM_RE = re.compile(r"/(?:CAM|DET)/([^/:]+)", re.IGNORECASE)
_IMAGE_KEY_HINTS = ("image.data", "data.image.pixels", "data.adc", "image.pixels", "data")
_NON_IMAGE_KEY_PARTS = frozenset(
    {
        "gain",
        "mask",
        "gainmap",
        "pixel_mask",
        "offset",
        "noise",
        "cellid",
        "status",
        "timestamp",
        "trainid",
        "train_id",
        "bunchid",
        "framenumber",
        "memorycell",
        "binning",
        "bitsperpixel",
        "dims",
        "encoding",
        "flipx",
        "flipy",
        "roioffsets",
        "rotation",
        "length",
        "index",
    }
)
_XRD_OTHER_KEYWORDS = ("EPIX", "AGIPD", "LPD", "DSSC", "EIGER", "PILATUS", "PERKIN")
_NON_DETECTOR_INSTR_RE = re.compile(
    r"(?::channel_\d+\.output$|/(?:ADC|XGM|TIMING|DOOCS|MDL|PROC|CTRL|DIGITIZER|MCP|MOTOR)/)",
    re.IGNORECASE,
)
_ALLOWED_DATA_TYPES = ("all", "proc", "raw")
_MAX_PP_WINDOW = 50
_MAX_PP_OFFSET = 1000
_MAX_DARK_FRAMES = 100
_DARK_CHUNK_TRAINS = 16
_DARK_BUFFER_MAX_BYTES = 256 * 1024 * 1024
_DARK_MEDIAN_MAX_BYTES = _DARK_BUFFER_MAX_BYTES  # Backwards-compatible alias for tests.
_COMBINED_PROBE_DARK_MAX_BYTES = 384 * 1024 * 1024
_COMBINED_PROBE_DARK_NONFUSIBLE_MAX_BYTES = 128 * 1024 * 1024
_PARALLEL_SUB_MIN_PIXELS = 2_000_000
_SHM_MMAP_MIN_PIXELS = _PARALLEL_SUB_MIN_PIXELS
def _safe_env_int(name: str, default: int, lo: int, hi: int) -> int:
    raw = os.environ.get(name)
    if raw is None:
        return default
    try:
        return max(lo, min(hi, int(raw)))
    except ValueError:
        return default


_MAX_TEMP_FILES_BYTES = _safe_env_int(
    "DIOPTAS_EUXFEL_TEMP_MAX_BYTES",
    512 * 1024 * 1024,
    16 * 1024 * 1024,
    4 * 1024 * 1024 * 1024,
)
_DARK_WORKERS_MAX = _safe_env_int("DIOPTAS_EUXFEL_DARK_WORKERS", 8, 1, 32)
_SHM_MMAP_MIN_HEADROOM_BYTES = 256 * 1024 * 1024
_DIRECT_NPY_CANONICAL_DTYPES = frozenset(
    ("<f4", "<f8", "<u2", "<i2", "<u4", "<i4", "|u1", "|i1")
)


def _run_parallel_strips(h: int, strip_fn: Callable[[int, int], None]) -> None:
    """Run `strip_fn(r0, r1)` across row strips, draining all futures before returning or raising."""
    n_workers = min(_DARK_WORKERS_MAX, os.cpu_count() or 4, h)
    if n_workers <= 1:
        strip_fn(0, h)
        return
    step = (h + n_workers - 1) // n_workers
    ex = _get_dark_executor()
    futs: list[Future[None]] = []
    try:
        for r0 in range(0, h, step):
            futs.append(ex.submit(strip_fn, r0, min(h, r0 + step)))
        for f in futs:
            f.result()
    finally:
        if futs:
            _futures_wait(futs)


def _run_mapped_write(
    mm: mmap.mmap,
    offset: int,
    dt: np.dtype,
    shape: tuple[int, int],
    writer_fn: Callable[[np.ndarray], None],
) -> None:
    dst = np.frombuffer(mm, dtype=dt, offset=offset).reshape(shape)
    writer_fn(dst)


def _build_canonical_npy_header(shape: tuple[int, int], dtype_str: str) -> bytes | None:
    """Build a 64-byte-aligned NPY v1.0 header for canonical 2D C-contiguous arrays."""
    if dtype_str not in _DIRECT_NPY_CANONICAL_DTYPES or len(shape) != 2:
        return None
    dict_bytes = (
        f"{{'descr': '{dtype_str}', 'fortran_order': False, 'shape': ({int(shape[0])}, {int(shape[1])}), }}"
    ).encode("ascii")
    pad = (64 - ((10 + len(dict_bytes) + 1) % 64)) % 64
    hdr_len = len(dict_bytes) + pad + 1
    return (
        b"\x93NUMPY\x01\x00"
        + hdr_len.to_bytes(2, "little")
        + dict_bytes
        + (b" " * pad)
        + b"\n"
    )


def _write_all(fh: Any, data: bytes | bytearray | memoryview | np.ndarray) -> None:
    """Write all bytes in `data` to `fh`, handling short writes safely."""
    mv = memoryview(data).cast("B")
    total = len(mv)
    offset = 0
    while offset < total:
        written = fh.write(mv[offset:])
        if written is None or written <= 0:
            raise OSError("Short write: 0 bytes written")
        offset += written


def _write_canonical_npy(
    out_path: Path, arr: np.ndarray, *, make_readonly: bool = False
) -> None:
    """Write a contiguous 2D array to `out_path`, cleaning up on any failure."""
    header = _build_canonical_npy_header(
        (int(arr.shape[0]), int(arr.shape[1])), arr.dtype.str
    )
    if header is not None:
        try:
            with open(out_path, "wb", buffering=0) as fh:
                _write_all(fh, header)
                _write_all(fh, arr)
                if make_readonly and hasattr(os, "fchmod"):
                    try:
                        os.fchmod(fh.fileno(), 0o400)
                    except OSError:
                        pass
        except BaseException:
            try:
                out_path.unlink(missing_ok=True)
            except OSError:
                pass
            raise
    else:
        try:
            np.save(out_path, arr)
            if make_readonly and hasattr(os, "chmod"):
                try:
                    os.chmod(out_path, 0o400)
                except OSError:
                    pass
        except BaseException:
            try:
                out_path.unlink(missing_ok=True)
            except OSError:
                pass
            raise


_NATIVE_DARK_KERNELS_LOCK = threading.Lock()
_NATIVE_DARK_KERNELS_LOADED = False
_NATIVE_DARK_KERNELS: dict[str, Any] | None = None
_NATIVE_DARK_ABI_VERSION = 1


def _load_native_dark_kernels() -> dict[str, Any] | None:
    """Lazily and atomically load `libdioptas_euxfel_kernels` with ABI verification."""
    global _NATIVE_DARK_KERNELS_LOADED, _NATIVE_DARK_KERNELS
    if os.environ.get("DIOPTAS_EUXFEL_NATIVE_DARK") == "0":
        return None
    if _NATIVE_DARK_KERNELS_LOADED:
        return _NATIVE_DARK_KERNELS
    with _NATIVE_DARK_KERNELS_LOCK:
        if _NATIVE_DARK_KERNELS_LOADED:
            return _NATIVE_DARK_KERNELS
        if sys.byteorder != "little":
            _NATIVE_DARK_KERNELS = None
            _NATIVE_DARK_KERNELS_LOADED = True
            return None
        lib_name = (
            "dioptas_euxfel_kernels.dll"
            if sys.platform == "win32"
            else "libdioptas_euxfel_kernels.dylib"
            if sys.platform == "darwin"
            else "libdioptas_euxfel_kernels.so"
        )
        here = Path(__file__).resolve()
        candidates: list[Path] = []
        env_path = os.environ.get("DIOPTAS_EUXFEL_KERNELS_LIB")
        if env_path:
            candidates.append(Path(env_path))
        candidates.append(here.parent / "_bin" / lib_name)
        # Repository layout: jupyter/dioptas_jupyter/euxfel_worker.py -> target/release/
        if len(here.parents) >= 3:
            candidates.append(here.parents[2] / "target" / "release" / lib_name)
            candidates.append(here.parents[2] / "target" / "debug" / lib_name)
        argtypes = [
            ctypes.c_void_p,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_void_p,
        ]
        dtype_to_sym = {
            "<u2": "dioptas_trimmed_dark_u16",
            "<i2": "dioptas_trimmed_dark_i16",
            "<u4": "dioptas_trimmed_dark_u32",
            "<i4": "dioptas_trimmed_dark_i32",
            "<f4": "dioptas_trimmed_dark_f32",
            "<f8": "dioptas_trimmed_dark_f64",
        }
        resolved: dict[str, Any] | None = None
        for cand in candidates:
            if not cand.is_file():
                continue
            try:
                lib = ctypes.CDLL(str(cand))
                abi_fn = getattr(lib, "dioptas_euxfel_kernels_abi_version")
                abi_fn.argtypes = []
                abi_fn.restype = ctypes.c_uint32
                if int(abi_fn()) != _NATIVE_DARK_ABI_VERSION:
                    continue
                table: dict[str, Any] = {}
                for dt_str, sym in dtype_to_sym.items():
                    fn = getattr(lib, sym)
                    fn.argtypes = argtypes
                    fn.restype = ctypes.c_int
                    table[dt_str] = fn
                # Keep CDLL handle referenced inside table so library stays loaded.
                table["__lib__"] = lib
                resolved = table
                break
            except (OSError, AttributeError):
                continue
        _NATIVE_DARK_KERNELS = resolved
        _NATIVE_DARK_KERNELS_LOADED = True
        return resolved


def _close_companions_parallel(
    workers: list[Any], *, total_budget: float = 0.35
) -> None:
    """Close multiple companion workers together under a single shared deadline."""
    if not workers:
        return
    start = time.monotonic()
    eof_deadline = start + min(0.20, total_budget * 0.6)
    term_deadline = start + total_budget
    for cw in workers:
        try:
            if hasattr(cw, "initiate_close"):
                cw.initiate_close()
            else:
                cw.close(timeout=0.05)
        except Exception:
            pass
    remaining = [cw for cw in workers if hasattr(cw, "poll") and cw.poll() is None]
    while remaining and time.monotonic() < eof_deadline:
        time.sleep(0.01)
        remaining = [cw for cw in remaining if cw.poll() is None]
    if remaining:
        for cw in remaining:
            try:
                cw.terminate_if_running()
            except Exception:
                pass
        while remaining and time.monotonic() < term_deadline:
            time.sleep(0.01)
            remaining = [cw for cw in remaining if cw.poll() is None]
    for cw in workers:
        try:
            if hasattr(cw, "finalize_close"):
                cw.finalize_close()
        except Exception:
            pass


class _CompanionWorker:
    """Persistent child `euxfel_worker.py` process for parallel multi-detector loading."""

    def __init__(self, extra_env: dict[str, str] | None = None) -> None:
        env = os.environ.copy()
        env["DIOPTAS_EUXFEL_IS_COMPANION_WORKER"] = "1"
        env["DIOPTAS_EUXFEL_PARALLEL_COMPANIONS"] = "0"
        env["DIOPTAS_EUXFEL_ENABLE"] = "1"
        # Session-wide resource budgeting: keep parent + up to 3 companions bounded.
        env.setdefault("DIOPTAS_EUXFEL_DARK_WORKERS", "2")
        env.setdefault("DIOPTAS_EUXFEL_RUN_CACHE_MAX", "4")
        env.setdefault("DIOPTAS_EUXFEL_TEMP_MAX_BYTES", str(128 * 1024 * 1024))
        env.setdefault("DIOPTAS_EUXFEL_FRAME_CACHE_MAX", "4")
        if extra_env:
            env.update(extra_env)
        self._proc = subprocess.Popen(
            [sys.executable, str(Path(__file__).resolve())],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            bufsize=1,
            env=env,
        )
        self._lock = threading.Lock()
        self._seq = 0
        self._inflight: Future[dict[str, Any]] | None = None
        self._executor = ThreadPoolExecutor(
            max_workers=1, thread_name_prefix="dioptas-companion"
        )
        self._closed = False
        self._finalized = False

    def is_alive(self) -> bool:
        return not self._closed and self._proc.poll() is None

    def is_busy(self) -> bool:
        fut = self._inflight
        return fut is not None and not fut.done()

    def poll(self) -> int | None:
        return self._proc.poll()

    def _call_sync(self, req: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            if self._closed or self._proc.poll() is not None:
                return {"ok": False, "error": "Companion worker is closed."}
            assert self._proc.stdin is not None and self._proc.stdout is not None
            self._seq += 1
            cid = self._seq
            wire = dict(req)
            wire["_cid"] = cid
            try:
                self._proc.stdin.write(json.dumps(wire) + "\n")
                self._proc.stdin.flush()
                line = self._proc.stdout.readline()
                if not line:
                    return {"ok": False, "error": "Companion worker exited unexpectedly."}
                data = json.loads(line)
                if not isinstance(data, dict):
                    return {"ok": False, "error": "Invalid companion reply."}
                reply_cid = data.pop("_cid", None)
                if reply_cid != cid:
                    return {
                        "ok": False,
                        "error": f"Companion correlation mismatch: expected {cid}, got {reply_cid}",
                        "_protocolError": True,
                    }
                return data
            except OSError as exc:
                return {"ok": False, "error": str(exc)}
            except Exception as exc:
                return {"ok": False, "error": str(exc)}

    def start_request(self, req: dict[str, Any]) -> Future[dict[str, Any]]:
        if self._closed or self.is_busy():
            failed: Future[dict[str, Any]] = Future()
            failed.set_result({"ok": False, "error": "Companion worker is busy or closed."})
            return failed
        fut = self._executor.submit(self._call_sync, req)
        self._inflight = fut
        return fut

    def initiate_close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            if self._proc.stdin is not None:
                self._proc.stdin.close()
        except OSError:
            pass

    def terminate_if_running(self) -> None:
        if self._proc.poll() is None:
            try:
                self._proc.terminate()
            except OSError:
                pass

    def finalize_close(self) -> None:
        if self._finalized:
            return
        self._finalized = True
        if self._proc.poll() is None:
            try:
                self._proc.kill()
            except OSError:
                pass
            try:
                self._proc.wait(timeout=0.1)
            except Exception:
                pass
        else:
            try:
                self._proc.wait(timeout=0.05)
            except Exception:
                pass
        try:
            if self._proc.stdout is not None:
                self._proc.stdout.close()
        except OSError:
            pass
        self._executor.shutdown(wait=False, cancel_futures=True)

    def close(self, timeout: float = 0.25) -> None:
        _close_companions_parallel([self], total_budget=max(0.05, timeout))


def _compute_fused_trimmed_dark(
    chunk_arr: np.ndarray,
) -> tuple[np.ndarray | None, np.ndarray | None]:
    """Fused single-pass row-strip trimmed mean directly to read-only float32.
    Uses the native Rust SIMD kernel when available for aligned C-contiguous
    real stacks (GIL released) and falls back to row-strip NumPy otherwise.
    Returns `(dark2d_or_none, None)`."""
    if (
        chunk_arr.ndim != 3
        or chunk_arr.size < 4_000_000
        or chunk_arr.dtype.type not in _FUSED_DARK_ALLOWED_DTYPES
    ):
        return None, None
    is_float = bool(np.issubdtype(chunk_arr.dtype, np.floating))
    n_frames = int(chunk_arr.shape[0])
    h, w = int(chunk_arr.shape[1]), int(chunk_arr.shape[2])
    if n_frames <= 0 or h <= 0 or w <= 0:
        return None, None
    out_f32 = np.empty((h, w), dtype=np.float32)

    force_native = os.environ.get("DIOPTAS_EUXFEL_NATIVE_DARK") == "force"
    allow_native = (
        chunk_arr.flags.c_contiguous
        and chunk_arr.flags.aligned
        and out_f32.flags.c_contiguous
        and out_f32.flags.aligned
        and (not is_float or force_native)
    )
    kernels = _load_native_dark_kernels() if allow_native else None
    kernel_fn = kernels.get(chunk_arr.dtype.str) if kernels is not None else None
    if kernel_fn is not None:
        status = [0]

        def _native_strip(
            r0: int,
            r1: int,
            _src: np.ndarray = chunk_arr,
            _dst: np.ndarray = out_f32,
        ) -> None:
            rc = int(
                kernel_fn(
                    _src.ctypes.data,
                    n_frames,
                    h,
                    w,
                    r0,
                    r1,
                    _dst.ctypes.data,
                )
            )
            if rc != 0:
                status[0] = rc

        _run_parallel_strips(h, _native_strip)
        if status[0] == 0:
            out_f32.setflags(write=False)
            return out_f32, None

    def _fused_strip(r0: int, r1: int) -> None:
        sub_s = chunk_arr[:, r0:r1, :]
        if is_float:
            sub_mask = np.isfinite(sub_s)
            if not bool(sub_mask.all()):
                c_valid = np.count_nonzero(sub_mask, axis=0).astype(
                    np.uint32, copy=False
                )
                c_sum = np.sum(
                    np.where(sub_mask, sub_s, 0.0), axis=0, dtype=np.float64
                )
                c_min = np.min(np.where(sub_mask, sub_s, np.inf), axis=0).astype(
                    np.float64, copy=False
                )
                c_max = np.max(np.where(sub_mask, sub_s, -np.inf), axis=0).astype(
                    np.float64, copy=False
                )
                with np.errstate(divide="ignore", invalid="ignore"):
                    out_s = np.full(c_sum.shape, np.nan, dtype=np.float64)
                    m3 = c_valid >= 3
                    if np.any(m3):
                        out_s[m3] = (c_sum[m3] - c_max[m3] - c_min[m3]) / (
                            c_valid[m3] - 2
                        )
                    m12 = (c_valid == 1) | (c_valid == 2)
                    if np.any(m12):
                        out_s[m12] = c_sum[m12] / c_valid[m12]
                out_f32[r0:r1, :] = out_s
                return
            if n_frames == 3:
                # Exact median avoids catastrophic cancellation on huge outliers.
                out_f32[r0:r1, :] = np.median(sub_s, axis=0)
                return
        sc = sub_s.sum(axis=0, dtype=np.float64)
        if n_frames >= 3:
            sc -= sub_s.max(axis=0).astype(np.float64, copy=False)
            sc -= sub_s.min(axis=0).astype(np.float64, copy=False)
            sc /= float(n_frames - 2)
        else:
            sc /= float(n_frames)
        out_f32[r0:r1, :] = sc

    _run_parallel_strips(h, _fused_strip)
    out_f32.setflags(write=False)
    return out_f32, None
_DARK_CACHE_MAX = 4
_AVG_CHUNK_TRAINS = 8
_AVG_CHUNK_MAX_BYTES = 128 * 1024 * 1024
_AVERAGE_CACHE_MAX = 4
_MAX_SHOT_CHECK_PROBED_EDGES = 2
_FRAME_CACHE_MAX = _safe_env_int("DIOPTAS_EUXFEL_FRAME_CACHE_MAX", 16, 1, 64)
_MAX_TEMP_FILES = 16
_SIBLING_RUNS_TTL_SEC = 15.0
_INSPECT_CACHE_TTL_SEC = 5.0
_PREFER_RAW_FAST_PROC_H5_THRESHOLD = 0
_RUN_SETTLED_AGE_SEC = 120.0
_RUN_SETTLED_RECHECK_SEC = 30.0
_DISK_CACHE_MIN_FREE_BYTES = 1024 * 1024 * 1024
_DISK_CACHE_UTIME_INTERVAL_SEC = 60.0
_DISK_CACHE_SIZE_TTL_SEC = 15.0
_DISK_CACHE_PRUNE_INTERVAL_SEC = 60.0
_DISK_CACHE_STALE_TMP_SEC = 300.0
_DISK_CACHE_MAX_JSON_BYTES = 8 * 1024 * 1024
_DISK_CACHE_MAX_PENDING_JOBS = 16
_DISK_CACHE_MAX_PENDING_BYTES = 128 * 1024 * 1024
_FUSED_DARK_ALLOWED_DTYPES = (
    np.uint8,
    np.int8,
    np.uint16,
    np.int16,
    np.uint32,
    np.int32,
    np.uint64,
    np.int64,
    np.float32,
    np.float64,
)
_DISK_CACHE_CORRUPT_ERRORS = (
    json.JSONDecodeError,
    UnicodeDecodeError,
    zipfile.BadZipFile,
    ValueError,
    KeyError,
    EOFError,
)


def _dir_mtime(path: Path) -> float:
    try:
        return round(os.stat(path).st_mtime, 6)
    except OSError:
        return 0.0


def _dir_mtimes(dirs: list[Path]) -> tuple[float, ...]:
    return tuple(_dir_mtime(d) for d in dirs)


def _env_int(name: str, default: int, lo: int, hi: int) -> int:
    raw = os.environ.get(name)
    if raw is None or not raw.strip():
        return default
    try:
        return max(lo, min(hi, int(raw.strip())))
    except ValueError:
        return default


def _default_run_cache_max() -> int:
    configured = _env_int("DIOPTAS_EUXFEL_RUN_CACHE_MAX", 16, 1, 64)
    try:
        import resource

        soft, _ = resource.getrlimit(resource.RLIMIT_NOFILE)
        if soft > 0 and soft < 2048:
            # Stay well below low soft FD limits (~25-50 files per run).
            configured = min(configured, max(2, soft // 128))
    except Exception:
        pass
    return configured


_RUN_CACHE_MAX = _default_run_cache_max()
_CACHE_MAX_BYTES = _env_int("DIOPTAS_EUXFEL_CACHE_MB", 1024, 64, 16384) * 1024 * 1024
_DISK_CACHE_MAX_BYTES = (
    _env_int("DIOPTAS_EUXFEL_DISK_CACHE_MB", 4096, 0, 65536) * 1024 * 1024
)
_SHARED_DISK_CACHE_MAX_BYTES = (
    _env_int("DIOPTAS_EUXFEL_SHARED_CACHE_MB", 16384, 0, 131072) * 1024 * 1024
)


class _LazyRunCollection:
    """Deferred EXtra-data DataCollection backed by a loader closure.

    Allows a rolling-cache metadata hit to serve cached frames, darks, and
    averages without calling `extra_data.open_run()` until uncached HDF5 data
    is actually requested.
    """

    __slots__ = ("_loader", "_real", "_closed")

    def __init__(self, loader: Callable[[], Any]) -> None:
        self._loader = loader
        self._real: Any = None
        self._closed: bool = False

    def is_materialized(self) -> bool:
        return self._real is not None

    def materialize(self) -> Any:
        if self._real is None:
            if self._closed:
                raise RuntimeError("Cached EuXFEL run handle is closed.")
            self._real = self._loader()
        return self._real

    def __getitem__(self, key: Any) -> Any:
        return self.materialize()[key]

    def __getattr__(self, name: str) -> Any:
        if name.startswith("__") and name.endswith("__"):
            raise AttributeError(name)
        return getattr(self.materialize(), name)

    def close(self) -> None:
        self._closed = True
        if self._real is not None:
            real = self._real
            self._real = None
            _close_run_obj(real)


_DARK_EXECUTOR: ThreadPoolExecutor | None = None


def _get_dark_executor() -> ThreadPoolExecutor:
    global _DARK_EXECUTOR
    if _DARK_EXECUTOR is None:
        _DARK_EXECUTOR = ThreadPoolExecutor(
            max_workers=min(_DARK_WORKERS_MAX, os.cpu_count() or 4),
            thread_name_prefix="dioptas-dark",
        )
        atexit.register(_shutdown_dark_executor)
    return _DARK_EXECUTOR


def _shutdown_dark_executor() -> None:
    global _DARK_EXECUTOR
    ex = _DARK_EXECUTOR
    _DARK_EXECUTOR = None
    if ex is not None:
        ex.shutdown(wait=False)


class _RunCacheEntry:
    """Cached EXtra-data run collection plus all derived metadata and array caches."""

    __slots__ = (
        "key",
        "run_obj",
        "run_dirs",
        "dir_mtimes",
        "snapshot",
        "snapshot_checked_at",
        "active_sources",
        "empty_sources",
        "pp_priority",
        "pp_other",
        "persisted_meta",
        "sources_complete",
        "pp_complete",
        "bypass_disk_read",
        "refresh_gens",
        "frame_index_cache",
        "dark_cache",
        "average_cache",
        "shot_check_cache",
        "frame_cache",
        "first_shot_tid_cache",
        "probed_dark_planes",
    )

    def __init__(
        self,
        key: tuple[Any, ...],
        run_obj: Any,
        run_dirs: list[Path],
        snapshot: tuple[int, int, float] | None,
        active_sources: list[dict[str, Any]],
        empty_sources: list[dict[str, Any]],
        pp_priority: list[str],
        pp_other: list[str],
        *,
        persisted_meta: bool = False,
        sources_complete: bool = True,
        pp_complete: bool = True,
        refresh_gens: tuple[str, ...] | list[str] | None = None,
    ) -> None:
        self.key = key
        self.run_obj = run_obj
        self.run_dirs = list(run_dirs)
        self.dir_mtimes = _dir_mtimes(self.run_dirs)
        self.snapshot = snapshot
        self.snapshot_checked_at = time.monotonic()
        self.active_sources = list(active_sources)
        self.empty_sources = list(empty_sources)
        self.pp_priority = list(pp_priority)
        self.pp_other = list(pp_other)
        self.persisted_meta = persisted_meta
        self.sources_complete = bool(sources_complete)
        self.pp_complete = bool(pp_complete)
        self.bypass_disk_read: bool = False
        self.refresh_gens: tuple[str, ...] = tuple(refresh_gens or ())
        self.frame_index_cache: dict[
            tuple[Any, ...],
            tuple[
                list[tuple[int, int | None, int, int | None]],
                int,
                bool,
                dict[int, dict[str, Any]],
            ],
        ] = {}
        self.dark_cache: OrderedDict[tuple[Any, ...], tuple[np.ndarray, int, str]] = (
            OrderedDict()
        )
        self.average_cache: OrderedDict[
            tuple[Any, ...], tuple[np.ndarray, int, int, float, frozenset[int]]
        ] = OrderedDict()
        self.shot_check_cache: dict[tuple[Any, ...], list[dict[str, Any]]] = {}
        self.frame_cache: OrderedDict[tuple[Any, ...], tuple[np.ndarray, int]] = (
            OrderedDict()
        )
        self.first_shot_tid_cache: dict[tuple[str, int], int | None] = {}
        self.probed_dark_planes: OrderedDict[tuple[str, tuple[int, ...]], np.ndarray] = (
            OrderedDict()
        )

    def memory_bytes(self) -> int:
        total = 0
        for arr, _ in self.frame_cache.values():
            total += int(arr.nbytes)
        for arr, _, _ in self.dark_cache.values():
            total += int(arr.nbytes)
        for arr, _, _, _, _ in self.average_cache.values():
            total += int(arr.nbytes)
        for arr in self.probed_dark_planes.values():
            total += int(arr.nbytes)
        return total

    def clear_arrays(self) -> None:
        self.frame_index_cache.clear()
        self.dark_cache.clear()
        self.average_cache.clear()
        self.shot_check_cache.clear()
        self.frame_cache.clear()
        self.first_shot_tid_cache.clear()
        self.probed_dark_planes.clear()


class _RollingDiskCache:
    """Owner-only, GPFS-safe rolling LRU cache for run metadata and computed arrays.

    Defaults to persistent cross-node storage under `$XDG_CACHE_HOME/dioptas/euxfel-cache`
    (or `~/.cache/dioptas/euxfel-cache`), falling back to `/dev/shm/dioptas-euxfel-cache-<uid>`
    when home cache is unavailable or low on space. Uses per-entry atomic temp-file
    `os.replace()` rather than SQLite WAL so concurrent workers across multiple Maxwell
    nodes can safely share the cache on GPFS without lock corruption.

    Entries are keyed by a SHA-256 hash that includes the run's GPFS directory
    snapshot `(h5_count, total_bytes, newest_mtime)` so updated or newly
    calibrated runs automatically miss and overwrite stale data.
    """

    def __init__(
        self,
        cache_dir: Path | None = None,
        max_bytes: int | None = None,
        *,
        shared: bool = False,
    ) -> None:
        self.shared = bool(shared)
        default_max = (
            _SHARED_DISK_CACHE_MAX_BYTES if self.shared else _DISK_CACHE_MAX_BYTES
        )
        self.max_bytes = (
            default_max if max_bytes is None else max(0, int(max_bytes))
        )
        self.dir: Path | None = None
        self.kind: str | None = None
        self._cached_total_bytes: int = 0
        self._total_bytes_checked_at: float = 0.0
        self._last_prune_at: float = 0.0
        self._accounting_gen: int = 0
        self._io_lock = threading.Lock()
        self._io_cond = threading.Condition(self._io_lock)
        self._worker: threading.Thread | None = None
        self._queued: OrderedDict[tuple[str, str], dict[str, Any]] = OrderedDict()
        self._in_flight: dict[str, Any] | None = None
        self._queued_bytes: int = 0
        self._clear_gen: int = 0
        self._clearing: bool = False
        self._closed: bool = False
        if self.max_bytes <= 0:
            self.max_bytes = 0
            return
        if cache_dir is not None:
            self.dir = cache_dir
            self.kind = self._classify_kind(cache_dir)
            return
        if os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE") == "0":
            self.max_bytes = 0
            return
        if self.shared:
            explicit_shared = os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE_DIR", "").strip()
            if explicit_shared:
                p = Path(explicit_shared)
                self.dir = p
                self.kind = self._classify_kind(p)
            else:
                self.max_bytes = 0
            return
        explicit = os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE_DIR")
        if explicit:
            p = Path(explicit)
            self.dir = p
            self.kind = self._classify_kind(p)
            return

        # 1) Prefer persistent user cache (~/.cache on Maxwell max-home, shared across nodes).
        xdg_cache = os.environ.get("XDG_CACHE_HOME")
        home_base = Path(xdg_cache) if xdg_cache else (Path.home() / ".cache")
        if self._is_usable_base(home_base):
            self.dir = home_base / "dioptas" / "euxfel-cache"
            self.kind = "disk"
            return

        # 2) Fallback to node-local RAM tmpfs (/dev/shm).
        shm = Path("/dev/shm")
        if self._is_usable_base(shm):
            uid = os.getuid() if hasattr(os, "getuid") else 0
            self.dir = shm / f"dioptas-euxfel-cache-{uid}"
            self.kind = "shm"
            return

        # No usable storage location found; mark disk cache disabled cleanly.
        self.max_bytes = 0

    @staticmethod
    def _classify_kind(path: Path) -> str:
        try:
            s = str(path)
            if s == "/dev/shm" or s.startswith("/dev/shm/"):
                return "shm"
        except Exception:
            pass
        return "disk"

    @staticmethod
    def _is_usable_base(base: Path) -> bool:
        try:
            probe = base
            while not probe.exists():
                parent = probe.parent
                if parent == probe:
                    return False
                probe = parent
            if not probe.is_dir() or not os.access(probe, os.W_OK):
                return False
            usage = shutil.disk_usage(probe)
            return usage.free >= _DISK_CACHE_MIN_FREE_BYTES
        except OSError:
            return False

    def _ensure_dir(self) -> Path | None:
        if self.dir is None or self.max_bytes <= 0:
            return None
        try:
            if self.shared:
                try:
                    self.dir.mkdir(mode=0o2775, parents=True, exist_ok=True)
                except OSError:
                    if not self.dir.exists():
                        return None
                st = os.lstat(self.dir)
                if not stat.S_ISDIR(st.st_mode) or stat.S_ISLNK(st.st_mode):
                    return None
                if not os.access(self.dir, os.R_OK | os.X_OK):
                    return None
                if hasattr(os, "getuid") and st.st_uid == os.getuid():
                    try:
                        os.chmod(self.dir, 0o2775)
                    except OSError:
                        pass
                return self.dir
            self.dir.mkdir(mode=0o700, parents=True, exist_ok=True)
            st = os.lstat(self.dir)
            if not stat.S_ISDIR(st.st_mode) or stat.S_ISLNK(st.st_mode):
                return None
            if hasattr(os, "getuid") and st.st_uid != os.getuid():
                return None
            if stat.S_IMODE(st.st_mode) & 0o077:
                try:
                    os.chmod(self.dir, 0o700)
                except OSError:
                    return None
            return self.dir
        except OSError:
            return None

    @staticmethod
    def _entry_digest(key_parts: Any) -> str:
        raw = json.dumps(key_parts, sort_keys=True, separators=(",", ":")).encode(
            "utf-8"
        )
        return hashlib.sha256(raw).hexdigest()[:32]

    def pending_bytes(self) -> int:
        with self._io_lock:
            return self._queued_bytes

    def _ensure_worker_locked(self) -> None:
        if self._worker is None or not self._worker.is_alive():
            self._worker = threading.Thread(
                target=self._writer_loop,
                name="dioptas-disk-cache",
                daemon=True,
            )
            self._worker.start()

    def _writer_loop(self) -> None:
        while True:
            with self._io_cond:
                while not self._queued and not self._closed:
                    self._io_cond.wait()
                if not self._queued and self._closed:
                    return
                key, item = self._queued.popitem(last=False)
                item["key"] = key
                self._in_flight = item
            ok = False
            try:
                if item["gen"] == self._clear_gen:
                    ok = bool(item["fn"](item["gen"]))
            except Exception:
                ok = False
            # Run completion callbacks BEFORE waking flush/sync waiters so any
            # personal-cache fallback is already enqueued when callers resume.
            for cb in item["callbacks"]:
                try:
                    cb(ok)
                except Exception:
                    pass
            with self._io_cond:
                item["result"][0] = ok
                self._queued_bytes = max(0, self._queued_bytes - item["nbytes"])
                self._in_flight = None
                for ev in item["events"]:
                    ev.set()
                self._io_cond.notify_all()

    def _enqueue_write(
        self,
        pending_key: tuple[str, str],
        fn: Callable[[int], bool],
        *,
        nbytes: int = 0,
        sync: bool = False,
        on_complete: Callable[[bool], None] | None = None,
    ) -> bool:
        ev = threading.Event() if sync else None
        result_box = [False]
        with self._io_cond:
            if sync:
                # Wait for any active clear barrier before ordering a sync write.
                while self._clearing and not self._closed:
                    self._io_cond.wait(timeout=1.0)
            if self._closed or self._clearing:
                return False
            existing = self._queued.get(pending_key)
            if existing is not None:
                # Coalesce repeated writes for the same queued key in place.
                new_total = self._queued_bytes - existing["nbytes"] + nbytes
                if not sync and new_total > _DISK_CACHE_MAX_PENDING_BYTES and self._queued_bytes > 0:
                    return False
                self._queued_bytes = max(0, new_total)
                existing["fn"] = fn
                existing["nbytes"] = nbytes
                existing["gen"] = self._clear_gen
                if ev is not None:
                    existing["events"].append(ev)
                    result_box = existing["result"]
                if on_complete is not None:
                    existing["callbacks"].append(on_complete)
            else:
                if not sync:
                    if len(self._queued) >= _DISK_CACHE_MAX_PENDING_JOBS:
                        return False
                    if (
                        self._queued_bytes + nbytes > _DISK_CACHE_MAX_PENDING_BYTES
                        and self._queued_bytes > 0
                    ):
                        return False
                callbacks = [on_complete] if on_complete is not None else []
                events = [ev] if ev is not None else []
                self._queued[pending_key] = {
                    "fn": fn,
                    "nbytes": nbytes,
                    "gen": self._clear_gen,
                    "events": events,
                    "callbacks": callbacks,
                    "result": result_box,
                }
                self._queued_bytes += max(0, nbytes)
            self._ensure_worker_locked()
            self._io_cond.notify_all()
        if ev is not None:
            if not ev.wait(timeout=30.0):
                return False
            return bool(result_box[0])
        return True

    def flush(
        self,
        key: tuple[str, str] | None = None,
        timeout: float = 10.0,
    ) -> bool:
        deadline = time.monotonic() + max(0.0, timeout)
        with self._io_cond:
            while True:
                if key is None:
                    busy = bool(self._queued) or (self._in_flight is not None)
                else:
                    busy = (key in self._queued) or (
                        self._in_flight is not None and self._in_flight.get("key") == key
                    )
                if not busy:
                    return True
                rem = deadline - time.monotonic()
                if rem <= 0.0:
                    return False
                self._io_cond.wait(timeout=rem)

    def shutdown_writer(self, *, wait: bool = True, timeout: float = 0.25) -> None:
        if wait:
            self.flush(timeout=timeout)
        with self._io_cond:
            self._closed = True
            dropped = list(self._queued.values())
            self._queued.clear()
            self._queued_bytes = self._in_flight["nbytes"] if self._in_flight is not None else 0
            worker = self._worker
            self._io_cond.notify_all()
        for item in dropped:
            for cb in item["callbacks"]:
                try:
                    cb(False)
                except Exception:
                    pass
            for ev in item["events"]:
                ev.set()
        if worker is not None and wait and timeout > 0.0:
            worker.join(timeout=timeout)

    @staticmethod
    def _touch_if_stale(path: Path, mtime: float) -> None:
        if (time.time() - mtime) >= _DISK_CACHE_UTIME_INTERVAL_SEC:
            try:
                os.utime(path, None)
            except OSError:
                pass

    @staticmethod
    def _open_readonly_nofollow(path: Path, max_size: int) -> tuple[int, os.stat_result] | None:
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        fd = os.open(path, flags)
        try:
            st = os.fstat(fd)
            if not stat.S_ISREG(st.st_mode) or st.st_size <= 0 or st.st_size > max_size:
                os.close(fd)
                return None
            return fd, st
        except Exception:
            try:
                os.close(fd)
            except OSError:
                pass
            raise

    def _create_private_tmp(self, base: Path, ext: str) -> tuple[Path, int]:
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
        mode = 0o664 if self.shared else 0o600
        for _ in range(4):
            tmp = base / f".tmp_{os.getpid()}_{time.monotonic_ns()}_{secrets.token_hex(6)}{ext}"
            try:
                fd = os.open(tmp, flags, mode)
                if self.shared:
                    try:
                        os.fchmod(fd, 0o664)
                    except OSError:
                        pass
                return tmp, fd
            except FileExistsError:
                continue
        raise OSError("Could not create unique cache temp file")

    def _maybe_prune(
        self, base: Path, written_bytes: int, keep_path: Path, expected_gen: int
    ) -> None:
        now_mono = time.monotonic()
        with self._io_lock:
            if self._clear_gen != expected_gen:
                return
            if self._total_bytes_checked_at > 0.0:
                self._cached_total_bytes += max(0, int(written_bytes))
            should_prune = (
                self._total_bytes_checked_at <= 0.0
                or self._cached_total_bytes > self.max_bytes
                or (now_mono - self._last_prune_at) >= _DISK_CACHE_PRUNE_INTERVAL_SEC
            )
        if should_prune:
            self._prune(base, keep_path=keep_path, expected_gen=expected_gen)

    def get_json(self, kind: str, key_parts: Any) -> dict[str, Any] | None:
        base = self._ensure_dir()
        if base is None:
            return None
        digest = self._entry_digest(key_parts)
        if not self.flush(key=(kind, digest)):
            return None
        path = base / f"{kind}_{digest}.json"
        try:
            opened = self._open_readonly_nofollow(path, _DISK_CACHE_MAX_JSON_BYTES)
            if opened is None:
                return None
            fd, st = opened
            with os.fdopen(fd, "rb") as fh:
                data = json.loads(fh.read().decode("utf-8"))
            if not isinstance(data, dict):
                return None
            self._touch_if_stale(path, st.st_mtime)
            return data
        except OSError:
            return None
        except _DISK_CACHE_CORRUPT_ERRORS:
            try:
                path.unlink(missing_ok=True)
            except OSError:
                pass
            return None

    def _put_json_sync(
        self, base: Path, target: Path, raw: bytes, expected_gen: int
    ) -> bool:
        tmp: Path | None = None
        try:
            with self._io_lock:
                if self._clear_gen != expected_gen:
                    return False
            tmp, fd = self._create_private_tmp(base, ".json")
            with os.fdopen(fd, "wb") as fh:
                fh.write(raw)
            with self._io_lock:
                if self._clear_gen != expected_gen:
                    stale = True
                else:
                    os.replace(tmp, target)
                    tmp = None
                    self._accounting_gen += 1
                    stale = False
            if stale:
                if tmp is not None:
                    tmp.unlink(missing_ok=True)
                    tmp = None
                return False
            self._maybe_prune(base, len(raw), target, expected_gen)
            return True
        except Exception:
            if tmp is not None:
                try:
                    tmp.unlink(missing_ok=True)
                except OSError:
                    pass
            return False

    def put_json(
        self,
        kind: str,
        key_parts: Any,
        payload: dict[str, Any],
        *,
        sync: bool = False,
        on_complete: Callable[[bool], None] | None = None,
    ) -> bool:
        base = self._ensure_dir()
        if base is None:
            return False
        try:
            raw = json.dumps(payload, separators=(",", ":")).encode("utf-8")
        except Exception:
            return False
        if not raw or len(raw) > _DISK_CACHE_MAX_JSON_BYTES or len(raw) > self.max_bytes:
            return False
        digest = self._entry_digest(key_parts)
        target = base / f"{kind}_{digest}.json"
        return self._enqueue_write(
            (kind, digest),
            lambda gen: self._put_json_sync(base, target, raw, gen),
            nbytes=len(raw),
            sync=sync,
            on_complete=on_complete,
        )

    def get_array(
        self, kind: str, key_parts: Any
    ) -> tuple[np.ndarray, dict[str, Any]] | None:
        base = self._ensure_dir()
        if base is None:
            return None
        digest = self._entry_digest(key_parts)
        if not self.flush(key=(kind, digest)):
            return None
        path = base / f"{kind}_{digest}.npz"
        max_file_bytes = min(self.max_bytes, 256 * 1024 * 1024 + _DISK_CACHE_MAX_JSON_BYTES)
        try:
            opened = self._open_readonly_nofollow(path, max_file_bytes)
            if opened is None:
                return None
            fd, st = opened
            with os.fdopen(fd, "rb") as fh:
                with np.load(fh, allow_pickle=False) as npz:
                    arr = npz["arr"]
                    meta_bytes = bytes(npz["meta"].tobytes())
            meta = json.loads(meta_bytes.decode("utf-8"))
            if not isinstance(meta, dict):
                return None
            self._touch_if_stale(path, st.st_mtime)
            return arr, meta
        except OSError:
            return None
        except _DISK_CACHE_CORRUPT_ERRORS:
            try:
                path.unlink(missing_ok=True)
            except OSError:
                pass
            return None

    def _put_array_sync(
        self,
        base: Path,
        target: Path,
        arr: np.ndarray,
        meta_bytes: bytes,
        expected_gen: int,
    ) -> bool:
        tmp: Path | None = None
        try:
            with self._io_lock:
                if self._clear_gen != expected_gen:
                    return False
            meta_arr = np.frombuffer(meta_bytes, dtype=np.uint8)
            tmp, fd = self._create_private_tmp(base, ".npz")
            with os.fdopen(fd, "wb") as fh:
                np.savez(fh, arr=arr, meta=meta_arr)
                written = fh.tell()
            with self._io_lock:
                if self._clear_gen != expected_gen:
                    stale = True
                else:
                    os.replace(tmp, target)
                    tmp = None
                    self._accounting_gen += 1
                    stale = False
            if stale:
                if tmp is not None:
                    tmp.unlink(missing_ok=True)
                    tmp = None
                return False
            self._maybe_prune(base, written, target, expected_gen)
            return True
        except Exception:
            if tmp is not None:
                try:
                    tmp.unlink(missing_ok=True)
                except OSError:
                    pass
            return False

    def put_array(
        self,
        kind: str,
        key_parts: Any,
        arr: np.ndarray,
        meta: dict[str, Any],
        *,
        sync: bool = False,
        on_complete: Callable[[bool], None] | None = None,
    ) -> bool:
        base = self._ensure_dir()
        if base is None:
            return False
        max_single = min(self.max_bytes // 4, 256 * 1024 * 1024)
        if arr.nbytes <= 0 or arr.nbytes > max_single:
            return False
        try:
            meta_bytes = json.dumps(meta, separators=(",", ":")).encode("utf-8")
        except Exception:
            return False
        # Zero-copy only when caller passed an already-immutable contiguous array;
        # otherwise take an owned read-only snapshot so later mutations cannot corrupt persistence.
        if arr.flags.c_contiguous and not arr.flags.writeable:
            arr_snap = arr
        else:
            arr_snap = np.array(arr, copy=True, order="C")
            arr_snap.setflags(write=False)
        digest = self._entry_digest(key_parts)
        target = base / f"{kind}_{digest}.npz"
        return self._enqueue_write(
            (kind, digest),
            lambda gen: self._put_array_sync(base, target, arr_snap, meta_bytes, gen),
            nbytes=int(arr_snap.nbytes),
            sync=sync,
            on_complete=on_complete,
        )

    def _prune(
        self,
        base: Path,
        *,
        keep_path: Path | None = None,
        expected_gen: int | None = None,
    ) -> None:
        with self._io_lock:
            if expected_gen is not None and self._clear_gen != expected_gen:
                return
            scan_gen = self._accounting_gen
        try:
            npz_files: list[tuple[float, int, Path]] = []
            json_files: list[tuple[float, int, Path]] = []
            total = 0
            now = time.time()
            keep_name = keep_path.name if keep_path is not None else None
            with os.scandir(base) as it:
                for entry in it:
                    name = entry.name
                    try:
                        st = entry.stat(follow_symlinks=False)
                        if not stat.S_ISREG(st.st_mode):
                            continue
                    except OSError:
                        continue
                    if name.startswith(".tmp_"):
                        if (now - st.st_mtime) > _DISK_CACHE_STALE_TMP_SEC:
                            try:
                                Path(entry.path).unlink(missing_ok=True)
                            except OSError:
                                pass
                        continue
                    if name.startswith("."):
                        continue
                    if name.endswith(".npz"):
                        total += st.st_size
                        if name != keep_name:
                            npz_files.append((st.st_mtime, st.st_size, Path(entry.path)))
                    elif name.endswith(".json"):
                        total += st.st_size
                        if name != keep_name:
                            json_files.append((st.st_mtime, st.st_size, Path(entry.path)))
            if total > self.max_bytes:
                # Evict oldest large array blobs first; keep tiny metadata JSONs longer.
                npz_files.sort(key=lambda item: item[0])
                json_files.sort(key=lambda item: item[0])
                for group in (npz_files, json_files):
                    for _, size, fpath in group:
                        if total <= self.max_bytes:
                            break
                        with self._io_lock:
                            if expected_gen is not None and self._clear_gen != expected_gen:
                                return
                        try:
                            fpath.unlink(missing_ok=True)
                            total -= size
                        except OSError:
                            continue
            now_mono = time.monotonic()
            with self._io_lock:
                if (expected_gen is None or self._clear_gen == expected_gen) and self._accounting_gen == scan_gen:
                    self._cached_total_bytes = max(0, total)
                    self._total_bytes_checked_at = now_mono
                    self._last_prune_at = now_mono
        except OSError:
            pass

    def total_bytes(self) -> int:
        base = self._ensure_dir()
        if base is None:
            return 0
        now_mono = time.monotonic()
        with self._io_lock:
            if (
                self._total_bytes_checked_at > 0.0
                and (now_mono - self._total_bytes_checked_at) < _DISK_CACHE_SIZE_TTL_SEC
            ):
                return self._cached_total_bytes
            scan_gen = self._accounting_gen
        total = 0
        try:
            with os.scandir(base) as it:
                for entry in it:
                    name = entry.name
                    if name.startswith(".") or not (
                        name.endswith(".npz") or name.endswith(".json")
                    ):
                        continue
                    try:
                        st = entry.stat(follow_symlinks=False)
                        if stat.S_ISREG(st.st_mode):
                            total += st.st_size
                    except OSError:
                        continue
        except OSError:
            return 0
        with self._io_lock:
            if self._accounting_gen == scan_gen:
                self._cached_total_bytes = total
                self._total_bytes_checked_at = now_mono
                return total
            return self._cached_total_bytes

    def clear(self, *, timeout: float = 10.0) -> None:
        deadline = time.monotonic() + max(0.0, timeout)
        with self._io_cond:
            self._clearing = True
            self._clear_gen += 1
            dropped = list(self._queued.values())
            self._queued.clear()
            self._queued_bytes = self._in_flight["nbytes"] if self._in_flight is not None else 0
            self._accounting_gen += 1
            self._io_cond.notify_all()
        for item in dropped:
            for cb in item["callbacks"]:
                try:
                    cb(False)
                except Exception:
                    pass
            for ev in item["events"]:
                ev.set()
        with self._io_cond:
            while self._in_flight is not None:
                rem = deadline - time.monotonic()
                if rem <= 0.0:
                    break
                self._io_cond.wait(timeout=rem)
        try:
            base = self._ensure_dir()
            if base is not None:
                now = time.time()
                try:
                    with os.scandir(base) as it:
                        for entry in it:
                            name = entry.name
                            if name.startswith(".tmp_"):
                                try:
                                    st = entry.stat(follow_symlinks=False)
                                    if (now - st.st_mtime) > _DISK_CACHE_STALE_TMP_SEC:
                                        Path(entry.path).unlink(missing_ok=True)
                                except OSError:
                                    pass
                                continue
                            if name.startswith("."):
                                continue
                            if name.endswith(".npz") or name.endswith(".json"):
                                try:
                                    Path(entry.path).unlink(missing_ok=True)
                                except OSError:
                                    pass
                except OSError:
                    pass
        finally:
            now_mono = time.monotonic()
            with self._io_cond:
                self._cached_total_bytes = 0
                self._total_bytes_checked_at = now_mono
                self._last_prune_at = now_mono
                self._accounting_gen += 1
                self._clearing = False
                self._io_cond.notify_all()


_ShmDiskCache = _RollingDiskCache


def _close_file_access_handle(fa: Any) -> None:
    h5f = getattr(fa, "_file", None)
    if h5f is not None and hasattr(h5f, "close"):
        try:
            h5f.close()
        except Exception:
            pass
    if hasattr(fa, "close"):
        try:
            fa.close()
        except Exception:
            pass


def _close_run_obj(obj: Any) -> None:
    if obj is None:
        return
    if isinstance(obj, _LazyRunCollection):
        obj.close()
        return
    for fa in getattr(obj, "files", ()):
        _close_file_access_handle(fa)


def _validate_within_root(path: Path | str, root: str | None) -> bool:
    """Enforce optional --root filesystem jail using canonical realpaths."""
    if not root:
        return True
    try:
        real_root = os.path.realpath(root)
        real_path = os.path.realpath(path)
        return os.path.commonpath([real_root, real_path]) == real_root
    except (OSError, ValueError):
        return False


def _forbidden_reply() -> dict[str, Any]:
    return {
        "ok": False,
        "forbidden": True,
        "error": "Path is outside the allowed root directory.",
    }


def _count_h5_files_fast(run_dir: Path) -> int:
    """Count `.h5` filenames in a live directory without per-file `stat()`."""
    if not run_dir.is_dir() or _is_archived_path(run_dir):
        return 0
    count = 0
    try:
        with os.scandir(run_dir) as it:
            for entry in it:
                if entry.name.endswith(".h5"):
                    count += 1
    except OSError:
        return 0
    return count


def _validate_run_subdirs_within_root(
    prop_dir: Path | None, run_int: int, data_type: str, root: str | None
) -> bool:
    """Validate candidate `raw`/`proc` run directories against optional `--root` jail."""
    if not root:
        return True
    if prop_dir is None or not _validate_within_root(prop_dir, root):
        return False
    subs = (
        ("raw",)
        if data_type == "raw"
        else ("proc",)
        if data_type == "proc"
        else ("proc", "raw")
    )
    for sub_name in subs:
        cand = prop_dir / sub_name / f"r{run_int:04d}"
        if os.path.lexists(cand) and not _validate_within_root(cand, root):
            return False
    return True


def _peek_open_h5_handle(fa: Any) -> Any:
    """Inspect an EXtra-data `FileAccess` without invoking its lazy `.file` property."""
    d = getattr(fa, "__dict__", None)
    if not isinstance(d, dict):
        return None
    return d.get("_file") or d.get("file")


def _close_unretained_files(objs: list[Any], retained_obj: Any) -> None:
    """Close file handles from temporary collections that are not retained in `retained_obj`."""
    retained_files = list(getattr(retained_obj, "files", ()))
    keep_ids = {id(fa) for fa in retained_files}
    keep_raw_h5: set[int] = set()
    for fa in retained_files:
        raw_h5 = _peek_open_h5_handle(fa)
        if raw_h5 is not None:
            keep_raw_h5.add(id(raw_h5))
    closed_ids: set[int] = set()
    for obj in objs:
        for fa in getattr(obj, "files", ()):
            fa_id = id(fa)
            if fa_id in keep_ids or fa_id in closed_ids:
                continue
            raw_h5 = _peek_open_h5_handle(fa)
            if raw_h5 is not None and id(raw_h5) in keep_raw_h5:
                continue
            closed_ids.add(fa_id)
            try:
                fa.close()
            except Exception:
                pass


def _fast_union_runs(primary: Any, secondary: Any) -> Any:
    """Union two EXtra-data DataCollections while caching `FileAccess.metadata()`
    so `same_run()` does not re-read HDF5 METADATA datasets hundreds of times."""
    patched: list[Any] = []
    seen_ids: set[int] = set()
    try:
        for dc in (primary, secondary):
            for fa in getattr(dc, "files", ()):
                fid = id(fa)
                if fid in seen_ids:
                    continue
                seen_ids.add(fid)
                if "metadata" in getattr(fa, "__dict__", {}):
                    continue
                meta_fn = getattr(type(fa), "metadata", None)
                if not callable(meta_fn):
                    continue
                try:
                    cached_meta = fa.metadata()
                except Exception:
                    continue
                try:
                    fa.metadata = lambda _m=cached_meta: _m
                    patched.append(fa)
                except (AttributeError, TypeError):
                    continue
        return primary.union(secondary)
    finally:
        for fa in patched:
            try:
                delattr(fa, "metadata")
            except Exception:
                pass


def _call_extra_data_open_run(
    prop_int: int, run_int: int, data_type: str, *, use_voview: bool = True
) -> Any:
    """Call `extra_data.open_run(..., aliases=None)` when supported (skips YAML alias I/O),
    and pass `_use_voview=False` when requested for forced refreshes."""
    if not use_voview:
        for kwargs in (
            {"aliases": None, "_use_voview": False},
            {"_use_voview": False},
            {"aliases": None},
            {},
        ):
            try:
                return extra_data.open_run(
                    proposal=prop_int, run=run_int, data=data_type, **kwargs
                )
            except TypeError:
                continue
    try:
        return extra_data.open_run(
            proposal=prop_int, run=run_int, data=data_type, aliases=None
        )
    except TypeError:
        return extra_data.open_run(proposal=prop_int, run=run_int, data=data_type)


def _probe_run_dir_h5(run_dir: Path) -> bool | None:
    """Return True if live dir has `.h5` files, False if absent/empty live dir,
    or None if archived or unreadable (caller should fall back to `open_run`)."""
    try:
        exists = run_dir.exists()
    except OSError:
        return None
    if not exists:
        return False
    if _is_archived_path(run_dir):
        return None
    try:
        if not run_dir.is_dir():
            return False
        with os.scandir(run_dir) as it:
            for entry in it:
                if entry.name.endswith(".h5"):
                    return True
        return False
    except OSError:
        return None


def _dir_has_h5_fast(run_dir: Path) -> bool:
    """Return True if `run_dir` is a live directory containing at least one `.h5` file."""
    return _count_h5_files_fast(run_dir) > 0


def _open_run_directory(path: str, *, use_voview: bool = True) -> Any:
    if not use_voview:
        dc_cls = getattr(extra_data, "DataCollection", None)
        from_paths = getattr(dc_cls, "from_paths", None) if dc_cls is not None else None
        if callable(from_paths) and os.path.isdir(path):
            try:
                h5_files = [
                    os.path.join(path, f)
                    for f in sorted(os.listdir(path))
                    if f.endswith(".h5") and f.lower() != "overview.h5"
                ]
            except OSError:
                h5_files = []
            if h5_files:
                lc_any = getattr(getattr(extra_data, "locality", None), "lc_any", None)
                if callable(lc_any):
                    try:
                        h5_files = list(lc_any(h5_files))
                    except Exception:
                        pass
            if h5_files:
                try:
                    return from_paths(h5_files, _files_map=None, is_single_run=True)
                except TypeError:
                    pass
        try:
            return extra_data.RunDirectory(path, _use_voview=False)
        except TypeError:
            pass
    return extra_data.RunDirectory(path)


def _open_run_dirs_fast(
    prop_dir: Path, run_int: int, data_type: str, *, use_voview: bool = True
) -> Any | None:
    """Open `raw`/`proc`/`all` directly via `RunDirectory` and `_fast_union_runs`,
    skipping `find_proposal()`, alias YAML loading, and repeated HDF5 METADATA reads."""
    if getattr(extra_data, "__version__", "") == "test":
        return None
    run_directory_cls = getattr(extra_data, "RunDirectory", None)
    if not callable(run_directory_cls):
        return None
    rname = f"r{run_int:04d}"
    raw_dir = prop_dir / "raw" / rname
    proc_dir = prop_dir / "proc" / rname
    if data_type == "raw":
        if _probe_run_dir_h5(raw_dir) is not True:
            return None
        return _open_run_directory(str(raw_dir), use_voview=use_voview)
    if data_type == "proc":
        if _probe_run_dir_h5(proc_dir) is not True:
            return None
        return _open_run_directory(str(proc_dir), use_voview=use_voview)
    if data_type != "all":
        return None
    raw_ok = _probe_run_dir_h5(raw_dir)
    proc_ok = _probe_run_dir_h5(proc_dir)
    if raw_ok is None or proc_ok is None:
        return None
    if proc_ok and not raw_ok:
        return _open_run_directory(str(proc_dir), use_voview=use_voview)
    if raw_ok and not proc_ok:
        return _open_run_directory(str(raw_dir), use_voview=use_voview)
    if not (raw_ok and proc_ok):
        return None
    raw_dc: Any = None
    raw_extra: Any = None
    proc_dc: Any = None
    merged: Any = None
    try:
        # Open sequentially: EXtra-data 1.24's global OpenFilesLimiter uses an
        # unsynchronized OrderedDict that can race under concurrent RunDirectory calls.
        raw_dc = _open_run_directory(str(raw_dir), use_voview=use_voview)
        proc_dc = _open_run_directory(str(proc_dir), use_voview=use_voview)
        overlap = raw_dc.all_sources & proc_dc.all_sources
        if overlap:
            raw_extra = raw_dc.deselect([(src, "*") for src in overlap])
        else:
            raw_extra = raw_dc
        if getattr(raw_extra, "files", ()):
            merged = _fast_union_runs(proc_dc, raw_extra)
            merged.is_single_run = True
        else:
            merged = proc_dc
        _close_unretained_files([raw_dc, raw_extra, proc_dc], merged)
        return merged
    except Exception:
        temp_objs = [o for o in (raw_dc, raw_extra, proc_dc, merged) if o is not None]
        if temp_objs:
            _close_unretained_files(temp_objs, None)
        return None
    except BaseException:
        temp_objs = [o for o in (raw_dc, raw_extra, proc_dc, merged) if o is not None]
        if temp_objs:
            _close_unretained_files(temp_objs, None)
        raise


def _attach_sibling_raw_pp_controls(
    run_obj: Any,
    prop_int: int | None = None,
    run_int: int | None = None,
    prop_dir: Path | None = None,
    proc_path: Path | None = None,
    root: str | None = None,
    *,
    use_voview: bool = True,
) -> Any:
    """When a `proc` run has no PPU control sources, union in only the PPU/control
    sources from the sibling `raw` run so shot mode and pre-shot dark work
    identically to `data='all'` without loading raw detector data."""
    existing_ctrl = getattr(run_obj, "control_sources", ())
    if existing_ctrl and any(_is_pulse_picker_candidate(s) for s in existing_ctrl):
        return run_obj
    if extra_data is None or not hasattr(run_obj, "union"):
        return run_obj

    raw_run: Any = None
    raw_ctrl: Any = None
    try:
        if proc_path is not None:
            resolved_proc = Path(os.path.abspath(proc_path))
            if resolved_proc.parent.name != "proc":
                real_proc = Path(os.path.realpath(proc_path))
                if real_proc.parent.name == "proc":
                    resolved_proc = real_proc
            if resolved_proc.parent.name != "proc":
                return run_obj
            raw_dir = resolved_proc.parent.parent / "raw" / resolved_proc.name
            if (
                not raw_dir.is_dir()
                or _is_archived_path(raw_dir)
                or not _validate_within_root(raw_dir, root)
            ):
                return run_obj
            raw_run = _open_run_directory(str(raw_dir), use_voview=use_voview)
        elif prop_int is not None and run_int is not None:
            if prop_dir is not None:
                raw_dir = prop_dir / "raw" / f"r{run_int:04d}"
                if (
                    not raw_dir.is_dir()
                    or _is_archived_path(raw_dir)
                    or not _validate_within_root(raw_dir, root)
                ):
                    return run_obj
                raw_run = _open_run_directory(str(raw_dir), use_voview=use_voview)
            else:
                if root:
                    return run_obj
                raw_run = _call_extra_data_open_run(
                    prop_int, run_int, "raw", use_voview=use_voview
                )
        else:
            return run_obj

        raw_ctrl_srcs = sorted(getattr(raw_run, "control_sources", ()))
        if not raw_ctrl_srcs or not hasattr(raw_run, "select"):
            _close_run_obj(raw_run)
            return run_obj
        pp_srcs = [s for s in raw_ctrl_srcs if _is_pulse_picker_candidate(s)]
        chosen_srcs = pp_srcs if pp_srcs else raw_ctrl_srcs[:25]
        raw_ctrl = raw_run.select([(s, "*") for s in chosen_srcs])
        merged = _fast_union_runs(run_obj, raw_ctrl)
        _close_unretained_files([raw_run, raw_ctrl], merged)
        return merged
    except Exception:
        temp_objs = [o for o in (raw_run, raw_ctrl) if o is not None]
        if temp_objs:
            _close_unretained_files(temp_objs, run_obj)
        return run_obj


@contextlib.contextmanager
def _bypass_extra_data_file_registry(
    run_dirs: list[Path] | None = None,
    *,
    enabled: bool = True,
    extra_run_objs: Any = None,
):
    """Temporarily evict matching entries from EXtra-data's global file_access_registry
    so forced refreshes obtain genuinely fresh HDF5 handles/metadata even while
    an older DataCollection remains open for rollback."""
    if not enabled:
        yield
        return
    fa_mod = getattr(extra_data, "file_access", None)
    if fa_mod is None:
        try:
            import extra_data.file_access as fa_mod
        except Exception:
            yield
            return
    registry = getattr(fa_mod, "file_access_registry", None)
    if registry is None:
        yield
        return
    prefixes: list[str] = []
    exact_files: set[str] = set()
    voview_mod = getattr(extra_data, "voview", None)
    if voview_mod is None:
        try:
            import extra_data.voview as voview_mod
        except Exception:
            voview_mod = None
    for d in run_dirs or ():
        for cand in (os.path.abspath(d), os.path.realpath(d)):
            pref = cand if cand.endswith(os.sep) else cand + os.sep
            if pref not in prefixes:
                prefixes.append(pref)
        if voview_mod is not None and hasattr(voview_mod, "voview_paths_for_run"):
            try:
                for p in voview_mod.voview_paths_for_run(str(d)):
                    exact_files.add(os.path.abspath(p))
                    try:
                        exact_files.add(os.path.realpath(p))
                    except OSError:
                        pass
            except Exception:
                pass
        if d.parent.name in ("raw", "proc"):
            ov_fallback = (
                d.parent.parent
                / "usr"
                / ".extra_data"
                / f"{d.parent.name.upper()}-{d.name.upper()}-OVERVIEW.h5"
            )
            exact_files.add(os.path.abspath(ov_fallback))
            try:
                exact_files.add(os.path.realpath(ov_fallback))
            except OSError:
                pass

    def _matches_target(fname_str: str) -> bool:
        if not (prefixes or exact_files):
            return True
        f_abs = os.path.abspath(fname_str)
        try:
            f_real = os.path.realpath(fname_str)
        except OSError:
            f_real = fname_str
        in_exact = f_abs in exact_files or f_real in exact_files
        in_prefix = any(
            fname_str.startswith(pref) or f_real.startswith(pref) for pref in prefixes
        )
        return in_exact or in_prefix

    saved: dict[str, Any] = {}
    for fname in list(registry.keys()):
        if not _matches_target(str(fname)):
            continue
        try:
            fa_entry = registry.pop(fname)
        except KeyError:
            continue
        saved[fname] = fa_entry
        _close_file_access_handle(fa_entry)

    for obj in extra_run_objs or ():
        if obj is None:
            continue
        raw_obj = obj._real if isinstance(obj, _LazyRunCollection) else obj
        if raw_obj is None:
            continue
        for fa in getattr(raw_obj, "files", ()):
            fa_name = str(getattr(fa, "filename", ""))
            if _matches_target(fa_name):
                _close_file_access_handle(fa)

    try:
        yield
    except Exception:
        for fname, val in saved.items():
            registry.setdefault(fname, val)
        raise


def _open_extra_data_run(
    prop_int: int,
    run_int: int,
    data_type: str,
    prop_dir: Path | None,
    root: str | None = None,
    attach_proc_controls: bool = True,
    bypass_file_registry: bool = False,
    extra_run_objs: Any = None,
) -> Any:
    """Open an EXtra-data run, handling processed-only or raw-only runs when data='all'."""
    if root and not _validate_run_subdirs_within_root(prop_dir, run_int, data_type, root):
        raise PermissionError("Path is outside the allowed root directory.")
    refresh_dirs = (
        [prop_dir / side / f"r{run_int:04d}" for side in ("raw", "proc")]
        if prop_dir is not None
        else None
    )
    use_voview = not bypass_file_registry
    with _bypass_extra_data_file_registry(
        refresh_dirs,
        enabled=bypass_file_registry,
        extra_run_objs=extra_run_objs,
    ):
        if prop_dir is not None:
            try:
                fast_dc = _open_run_dirs_fast(
                    prop_dir, run_int, data_type, use_voview=use_voview
                )
            except Exception:
                fast_dc = None
            if fast_dc is not None:
                if data_type == "proc" and attach_proc_controls:
                    fast_dc = _attach_sibling_raw_pp_controls(
                        fast_dc,
                        prop_int=prop_int,
                        run_int=run_int,
                        prop_dir=prop_dir,
                        root=root,
                        use_voview=use_voview,
                    )
                return fast_dc
        if data_type != "all":
            run_obj = _call_extra_data_open_run(
                prop_int, run_int, data_type, use_voview=use_voview
            )
            if data_type == "proc" and attach_proc_controls:
                run_obj = _attach_sibling_raw_pp_controls(
                    run_obj,
                    prop_int=prop_int,
                    run_int=run_int,
                    prop_dir=prop_dir,
                    root=root,
                    use_voview=use_voview,
                )
            return run_obj
        if prop_dir is not None:
            rname = f"r{run_int:04d}"
            raw_exists = (prop_dir / "raw" / rname).is_dir()
            proc_exists = (prop_dir / "proc" / rname).is_dir()
            if proc_exists and not raw_exists:
                return _call_extra_data_open_run(
                    prop_int, run_int, "proc", use_voview=use_voview
                )
            if raw_exists and not proc_exists:
                return _call_extra_data_open_run(
                    prop_int, run_int, "raw", use_voview=use_voview
                )
        try:
            return _call_extra_data_open_run(
                prop_int, run_int, "all", use_voview=use_voview
            )
        except FileNotFoundError as first_err:
            for fallback in ("proc", "raw"):
                if root and not _validate_run_subdirs_within_root(prop_dir, run_int, fallback, root):
                    continue
                try:
                    return _call_extra_data_open_run(
                        prop_int, run_int, fallback, use_voview=use_voview
                    )
                except FileNotFoundError:
                    continue
            raise first_err


def _run_dir_snapshot(run_dir: Path) -> tuple[int, int, float] | None:
    """Return `(h5_count, total_bytes, newest_mtime)` for non-empty `.h5` files
    in `run_dir`, or None if no non-empty `.h5` files exist yet."""
    if not run_dir.is_dir():
        return None
    count = 0
    total_bytes = 0
    newest_mtime: float | None = None
    try:
        with os.scandir(run_dir) as it:
            for entry in it:
                if not entry.name.endswith(".h5"):
                    continue
                try:
                    st = entry.stat()
                except OSError:
                    continue
                if st.st_size <= 0:
                    continue
                count += 1
                total_bytes += st.st_size
                if newest_mtime is None or st.st_mtime > newest_mtime:
                    newest_mtime = st.st_mtime
    except OSError:
        return None
    if count == 0 or newest_mtime is None:
        return None
    return (count, total_bytes, newest_mtime)


def _run_dir_ready(run_dir: Path, settle_seconds: float = 2.0) -> bool:
    """Return True once `run_dir` contains at least one non-empty HDF5 file whose
    mtime has settled for `settle_seconds`, avoiding half-written DAQ runs."""
    snap = _run_dir_snapshot(run_dir)
    if snap is None:
        return False
    _, _, newest_mtime = snap
    if settle_seconds > 0 and (time.time() - newest_mtime) < settle_seconds:
        return False
    return True


def _combined_run_snapshot(run_dirs: list[Path]) -> tuple[int, int, float] | None:
    count = 0
    total_bytes = 0
    newest_mtime: float | None = None
    for d in run_dirs:
        snap = _run_dir_snapshot(d)
        if snap is None:
            continue
        c, b, mt = snap
        count += c
        total_bytes += b
        if newest_mtime is None or mt > newest_mtime:
            newest_mtime = mt
    if count == 0 or newest_mtime is None:
        return None
    return (count, total_bytes, newest_mtime)


def _clamp_settle(value: Any, default: float = 2.0) -> float:
    try:
        v = float(value)
    except (TypeError, ValueError):
        return default
    if not np.isfinite(v):
        return default
    return max(0.0, min(v, 60.0))


def _validate_data_type(value: Any, default: str = "all") -> str:
    data = str(value or default).strip().lower()
    if data not in _ALLOWED_DATA_TYPES:
        raise ValueError(
            f"Invalid EuXFEL data type '{data}'. Expected 'all', 'proc', or 'raw'."
        )
    return data


def _clamp_int(value: Any, lo: int, hi: int, default: int = 0) -> int:
    try:
        v = int(value)
    except (TypeError, ValueError):
        return default
    return max(lo, min(v, hi))


def _extract_proposal_from_path(path_str: str | None) -> int | None:
    if not path_str:
        return None
    m = _PROPOSAL_PATH_RE.search(path_str.replace("\\", "/"))
    if not m:
        return None
    try:
        num = int(m.group(1))
        return num if num > 0 else None
    except ValueError:
        return None


def _is_non_image_key(key: str) -> bool:
    low = key.lower()
    tail = low.rsplit(".", 1)[-1]
    if tail in _NON_IMAGE_KEY_PARTS:
        return True
    if any(
        token in low
        for token in (".gain", ".mask", ".timestamp", ".trainid", ".bunchid")
    ):
        return True
    return False


def _classify_detector_source(src: str, key: str) -> tuple[str, str, str]:
    """Return `(detector_kind, category, friendly_label)` for an instrument source."""
    upper = src.upper()
    if "VAREX" in upper:
        m = _VAREX_NUM_RE.search(src)
        unit = m.group(1) if m else ""
        label = f"Varex {unit}".strip() if unit else "Varex"
        return ("varex", "xrd", label)

    if "JNGFR" in upper or "JUNGFRAU" in upper or _JF_SRC_RE.search(src):
        parts = src.split("/")
        # Prefer JF500K1 / JF4M style token if present, plus module id if useful.
        jf_part = ""
        det_part = ""
        for part in parts:
            p_clean = part.split(":")[0]
            if re.search(r"JF\d", p_clean, re.IGNORECASE):
                m = re.search(r"(JF[0-9A-Za-z]+)", p_clean, re.IGNORECASE)
                if m:
                    jf_part = m.group(1).upper()
            if re.search(r"JNGFR\d*", p_clean, re.IGNORECASE):
                det_part = p_clean.upper()
        if jf_part and det_part and det_part != jf_part:
            label = f"Jungfrau {jf_part} ({det_part})"
        elif jf_part:
            label = f"Jungfrau {jf_part}"
        elif det_part:
            label = f"Jungfrau {det_part}"
        else:
            label = f"Jungfrau {parts[-1].split(':')[0]}"
        return ("jungfrau", "xrd", label)

    for kw in _XRD_OTHER_KEYWORDS:
        if kw in upper:
            short = src.split(":")[0]
            pieces = [p for p in short.split("/") if p]
            tail = "/".join(pieces[-2:]) if len(pieces) >= 2 else short
            return ("xrd", "xrd", tail)

    # Other 2D cameras (VISAR, SOP, laser diagnostics, IPM screens, etc.)
    short = src.split(":")[0]
    pieces = [p for p in short.split("/") if p]
    if len(pieces) >= 3:
        area = pieces[0].replace("HED_EXP_", "").replace("HED_", "")
        cam = pieces[-1]
        label = f"{area} {cam}".strip()
    else:
        label = short
    return ("other", "other", label)


def _angular_step_deg(v_prev: float, v_cur: float) -> float:
    """Signed shortest angular difference in degrees within [-180, 180)."""
    return ((v_cur - v_prev + 180.0) % 360.0) - 180.0


def _collapse_ppu_rotor_close_edges(
    tids: np.ndarray,
    vals: np.ndarray,
    transition_indices: list[int],
    prev_values: dict[int, float],
    channel: str = "",
) -> tuple[list[int], set[int]]:
    """Collapse single-shot PPU rotor open+close pairs into one shot center.

    On HED XTD6 PPU, a single-train shot commands `rotor.targetPosition` in two
    consecutive +30 deg steps on adjacent trains (`T`: closed->open, `T+1`:
    open->closed, wrapping mod 360 deg), while `rotor.actualPosition` slews
    across 3-9 consecutive trains. Returns `(kept_indices, closed_indices)` where
    `closed_indices` marks shots known to have closed immediately.
    """
    if not transition_indices:
        return [], set()

    ch_low = channel.lower()
    if "rotor.actualposition" in ch_low:
        # Ignore minor encoder jitter (<0.5 deg) and group contiguous 1-train
        # mechanical slew clusters. Only mark a cluster as `closed` when net
        # angular travel matches a full closed->open->closed (~60 deg) cycle,
        # never on a ~30 deg open-shutter opening move.
        meaningful: list[int] = []
        for idx in transition_indices:
            if idx in prev_values and abs(_angular_step_deg(prev_values[idx], float(vals[idx]))) < 0.5:
                continue
            meaningful.append(idx)
        if not meaningful:
            return [], set()
        collapsed: list[int] = []
        closed: set[int] = set()
        cluster_start = meaningful[0]
        cluster_prev = meaningful[0]
        cluster_travel = (
            _angular_step_deg(prev_values[cluster_start], float(vals[cluster_start]))
            if cluster_start in prev_values
            else 0.0
        )

        def _finish_cluster(start_i: int, travel_deg: float) -> None:
            collapsed.append(start_i)
            if 45.0 <= abs(travel_deg) <= 75.0:
                closed.add(start_i)

        for idx in meaningful[1:]:
            step_deg = _angular_step_deg(float(vals[cluster_prev]), float(vals[idx]))
            if int(tids[idx] - tids[cluster_prev]) <= 1:
                cluster_travel += step_deg
                cluster_prev = idx
            else:
                _finish_cluster(cluster_start, cluster_travel)
                cluster_start = idx
                cluster_prev = idx
                cluster_travel = (
                    _angular_step_deg(prev_values[idx], float(vals[idx]))
                    if idx in prev_values
                    else 0.0
                )
        _finish_cluster(cluster_start, cluster_travel)
        return collapsed, closed

    if len(transition_indices) < 2:
        return transition_indices, set()

    is_angle_channel = (
        "rotor" in ch_low or "position" in ch_low or ch_low == ""
    )
    if not is_angle_channel:
        return transition_indices, set()

    collapsed = []
    closed = set()
    k = 0
    total = len(transition_indices)
    while k < total:
        i1 = transition_indices[k]
        collapsed.append(i1)
        if k + 1 < total:
            i2 = transition_indices[k + 1]
            if int(tids[i2] - tids[i1]) == 1 and i1 in prev_values:
                v0 = prev_values[i1]
                v1 = float(vals[i1])
                v2 = float(vals[i2])
                plausible_deg = (
                    "rotor" in ch_low
                    or "position" in ch_low
                    or (
                        -360.0 <= v0 <= 720.0
                        and -360.0 <= v1 <= 720.0
                        and -360.0 <= v2 <= 720.0
                    )
                )
                if plausible_deg:
                    d1 = _angular_step_deg(v0, v1)
                    d2 = _angular_step_deg(v1, v2)
                    normal_pair = (
                        20.0 <= abs(d1) <= 45.0
                        and 20.0 <= abs(d2) <= 45.0
                        and d1 * d2 > 0.0
                    )
                    stale_start_pair = (
                        k == 0
                        and "rotor.targetposition" in ch_low
                        and abs(d1) >= 20.0
                        and 20.0 <= abs(d2) <= 45.0
                        and (
                            k + 2 >= total
                            or int(tids[transition_indices[k + 2]] - tids[i2]) > 1
                        )
                    )
                    if normal_pair or stale_start_pair:
                        # Consume the paired closing step on T+1 as part of the same shot.
                        closed.add(i1)
                        k += 2
                        continue
        k += 1
    return collapsed, closed


def _is_sequence_start_channel(channel: str) -> bool:
    key_low = channel.split("::", 1)[-1].lower() if "::" in channel else channel.lower()
    return (
        key_low in ("sequencestart", "sequencestart.value")
        or key_low.endswith(".sequencestart")
        or key_low.endswith(".sequencestart.value")
    )


def _align_scalar_series_to_tids(
    src_tids: np.ndarray,
    src_vals: np.ndarray,
    target_tids: np.ndarray,
    default: int,
) -> np.ndarray:
    n = len(target_tids)
    out = np.full(n, default, dtype=np.int64)
    st = np.asarray(src_tids, dtype=np.int64)
    sv = np.asarray(src_vals)
    m = min(len(st), len(sv))
    if m == 0 or n == 0:
        return out
    st = st[:m]
    sv = sv[:m]
    if m == n and st[0] == target_tids[0] and st[-1] == target_tids[-1] and np.array_equal(st, target_tids):
        try:
            return sv.astype(np.int64)
        except (TypeError, ValueError):
            pass
    lookup = {int(st[i]): sv[i] for i in range(m)}
    for i in range(n):
        v = lookup.get(int(target_tids[i]))
        if v is not None:
            try:
                out[i] = int(v)
            except (TypeError, ValueError):
                pass
    return out


def _read_pp_sequence_aux(
    run: Any,
    pp_src: str,
    pp_key: str,
    pp_tids: np.ndarray,
) -> tuple[np.ndarray | None, tuple[np.ndarray, np.ndarray, np.ndarray] | None]:
    """Read sibling `numberOfTrains` and repetitive-mode arrays for a DAMNIT-style
    `sequenceStart` PPU trigger channel, aligned to `pp_tids`."""
    if run is None or not _is_sequence_start_channel(pp_key):
        return None, None
    tids = np.asarray(pp_tids, dtype=np.int64)
    n_trains: np.ndarray | None = None
    prefix = "trainTrigger." if "traintrigger." in pp_key.lower() else ""
    for cand in (f"{prefix}numberOfTrains.value", f"{prefix}numberOfTrains"):
        try:
            kd = run[pp_src, cand]
            raw = kd.ndarray()
            nt_tids = kd.train_id_coordinates()
            n_trains = np.maximum(
                0,
                _align_scalar_series_to_tids(nt_tids, raw, tids, default=1),
            )
            break
        except Exception:
            continue

    rep_mode_data: tuple[np.ndarray, np.ndarray, np.ndarray] | None = None
    rep_specs = (
        ("trainTrigger.isRep.value", "trainTrigger.isRep"),
        ("trainTrigger.lengthOfPeriod.value", "trainTrigger.lengthOfPeriod"),
        ("trainTrigger.trainsPerPeriod.value", "trainTrigger.trainsPerPeriod"),
    )
    rep_arrays: list[np.ndarray] = []
    for cands in rep_specs:
        found_arr: np.ndarray | None = None
        for cand in cands:
            try:
                kd = run[pp_src, cand]
                raw = kd.ndarray()
                rt_tids = kd.train_id_coordinates()
                found_arr = _align_scalar_series_to_tids(rt_tids, raw, tids, default=0)
                break
            except Exception:
                continue
        if found_arr is None:
            rep_arrays = []
            break
        rep_arrays.append(found_arr)
    if len(rep_arrays) == 3:
        rep_mode_data = (rep_arrays[0], rep_arrays[1], rep_arrays[2])
    return n_trains, rep_mode_data


def _detect_pulse_picker_transitions_detail(
    train_ids: list[int] | np.ndarray,
    values: list[Any] | np.ndarray,
    offset: int = 0,
    window: int = 0,
    channel: str = "",
    *,
    number_of_trains: Any = None,
    rep_mode_data: tuple[np.ndarray, np.ndarray, np.ndarray] | None = None,
) -> tuple[list[tuple[int, int]], set[int]]:
    """Internal transition detector that also returns `closed_tids` for paired
    single-train open+close PPU steps.

    For DAMNIT-style `*sequenceStart` channels, evaluates the stored target
    trainId range `(trainId >= start) & (trainId < start + numberOfTrains)`
    (with optional repetitive-mode fallback) rather than detecting arming edges.
    """
    tids = np.asarray(train_ids, dtype=np.int64)
    raw_vals = np.asarray(values)
    if tids.ndim != 1 or raw_vals.ndim != 1:
        return [], set()
    n = min(len(tids), len(raw_vals))
    if n < 1:
        return [], set()

    tids = tids[:n]
    raw_vals = raw_vals[:n]
    window = _clamp_int(window, 0, _MAX_PP_WINDOW, 0)
    offset = _clamp_int(offset, -_MAX_PP_OFFSET, _MAX_PP_OFFSET, 0)

    if _is_sequence_start_channel(channel):
        try:
            vals = raw_vals.astype(np.float64)
        except (TypeError, ValueError):
            vals = None
        if vals is not None:
            if number_of_trains is None:
                n_trains = np.ones(n, dtype=np.int64)
            else:
                nt_arr = np.asarray(number_of_trains)
                if nt_arr.ndim == 0:
                    try:
                        n_trains = np.full(n, max(0, int(nt_arr)), dtype=np.int64)
                    except (TypeError, ValueError):
                        n_trains = np.ones(n, dtype=np.int64)
                elif nt_arr.ndim == 1 and len(nt_arr) >= n:
                    try:
                        n_trains = np.maximum(0, nt_arr[:n].astype(np.int64))
                    except (TypeError, ValueError):
                        n_trains = np.ones(n, dtype=np.int64)
                else:
                    n_trains = np.ones(n, dtype=np.int64)

            finite = np.isfinite(vals) & (vals > 0)
            mask = finite & (tids >= vals) & (tids < vals + n_trains)
            if not np.any(mask) and rep_mode_data is not None:
                is_rep_raw, div_raw, rem_raw = rep_mode_data
                is_rep = np.asarray(is_rep_raw, dtype=np.int64)[:n]
                divisor = np.asarray(div_raw, dtype=np.int64)[:n]
                remainder = np.asarray(rem_raw, dtype=np.int64)[:n]
                if len(is_rep) == n and len(divisor) == n and len(remainder) == n:
                    safe_div = np.where(divisor > 0, divisor, 1)
                    mask = (
                        (is_rep != 0)
                        & (divisor > 0)
                        & (((tids - 1) % safe_div) < remainder)
                    )

            selected: dict[int, int] = {}
            closed_tids: set[int] = set()
            shot_spans: list[tuple[int, int, int]] = []
            hit_indices = np.flatnonzero(mask)
            if len(hit_indices) > 0:
                shot_num = 1
                prev_idx: int | None = None
                for raw_idx in hit_indices:
                    idx = int(raw_idx)
                    if prev_idx is not None and (
                        idx > prev_idx + 1
                        or int(tids[idx] - tids[prev_idx]) > 1
                        or vals[idx] != vals[prev_idx]
                    ):
                        shot_num += 1
                    prev_idx = idx
                    center = idx + offset
                    if shot_spans and shot_spans[-1][2] == shot_num:
                        shot_spans[-1] = (shot_spans[-1][0], center, shot_num)
                    else:
                        shot_spans.append((center, center, shot_num))
                    if 0 <= center < n:
                        center_tid = int(tids[center])
                        closed_tids.add(center_tid)
                        selected.setdefault(center_tid, shot_num)
                if window > 0:
                    for m, (s_start, s_end, s_num) in enumerate(shot_spans):
                        prev_end = shot_spans[m - 1][1] if m > 0 else None
                        next_start = (
                            shot_spans[m + 1][0] if m + 1 < len(shot_spans) else None
                        )
                        lo = max(
                            0,
                            s_start - window,
                            ((prev_end + s_start) // 2 + 1)
                            if prev_end is not None
                            else 0,
                        )
                        hi = min(
                            n - 1,
                            s_end + window,
                            ((s_end + next_start) // 2)
                            if next_start is not None
                            else n - 1,
                        )
                        for j in range(lo, hi + 1):
                            tid = int(tids[j])
                            if tid not in selected:
                                selected[tid] = s_num
            return sorted(selected.items(), key=lambda pair: pair[0]), closed_tids

    if n < 2:
        return [], set()

    transition_indices: list[int] = []
    closed_indices: set[int] = set()
    try:
        vals = raw_vals.astype(np.float64)
        prev_val: float | None = None
        prev_values: dict[int, float] = {}
        for i in range(n):
            v = float(vals[i])
            if not np.isfinite(v):
                continue
            if prev_val is not None and v != prev_val:
                transition_indices.append(i)
                prev_values[i] = prev_val
            prev_val = v
        transition_indices, closed_indices = _collapse_ppu_rotor_close_edges(
            tids, vals, transition_indices, prev_values, channel=channel
        )
    except (TypeError, ValueError):
        prev_obj: Any = None
        for i in range(n):
            v_obj = raw_vals[i]
            if v_obj is None:
                continue
            if prev_obj is not None and v_obj != prev_obj:
                transition_indices.append(i)
            prev_obj = v_obj

    selected: dict[int, int] = {}
    closed_tids: set[int] = set()
    shot_spans: list[tuple[int, int, int]] = []
    for shot_num, idx in enumerate(transition_indices, start=1):
        center = idx + offset
        shot_spans.append((center, center, shot_num))
        if 0 <= center < n:
            center_tid = int(tids[center])
            if idx in closed_indices:
                closed_tids.add(center_tid)
            selected.setdefault(center_tid, shot_num)
    if window > 0:
        for m, (s_start, s_end, s_num) in enumerate(shot_spans):
            prev_end = shot_spans[m - 1][1] if m > 0 else None
            next_start = shot_spans[m + 1][0] if m + 1 < len(shot_spans) else None
            lo = max(
                0,
                s_start - window,
                ((prev_end + s_start) // 2 + 1) if prev_end is not None else 0,
            )
            hi = min(
                n - 1,
                s_end + window,
                ((s_end + next_start) // 2) if next_start is not None else n - 1,
            )
            for j in range(lo, hi + 1):
                tid = int(tids[j])
                if tid not in selected:
                    selected[tid] = s_num

    return sorted(selected.items(), key=lambda pair: pair[0]), closed_tids


def detect_pulse_picker_transitions(
    train_ids: list[int] | np.ndarray,
    values: list[Any] | np.ndarray,
    offset: int = 0,
    window: int = 0,
    channel: str = "",
    *,
    number_of_trains: Any = None,
    rep_mode_data: tuple[np.ndarray, np.ndarray, np.ndarray] | None = None,
) -> list[tuple[int, int]]:
    """Detect trains where a pulse-picker index changes (e.g. 1 1 1 2 2 2 3 3),
    or trains matching a DAMNIT-style `*sequenceStart` target range.

    Returns a sorted, deduplicated list of `(train_id, shot_number)` pairs
    (1-based shot number) shifted by `offset` and expanded by `±window` trains.
    """
    pairs, _ = _detect_pulse_picker_transitions_detail(
        train_ids,
        values,
        offset=offset,
        window=window,
        channel=channel,
        number_of_trains=number_of_trains,
        rep_mode_data=rep_mode_data,
    )
    return pairs


def _is_pulse_picker_candidate(name: str) -> bool:
    return bool(_PP_RE.search(name))


def _is_pp_ignored_key(key: str) -> bool:
    low = key.lower()
    if low.endswith(".timestamp"):
        return True
    head = low.split(".", 1)[0]
    return head in _PP_IGNORED_KEY_PREFIXES


def _pp_channel_rank(chan: str) -> tuple[int, int, str]:
    if "::" in chan:
        src_part, key_part = chan.split("::", 1)
    else:
        src_part, key_part = "", chan
    src_low = src_part.lower()
    key_low = key_part.lower()
    key_rank = len(_PP_PREFERRED_KEYS)
    for idx, pref in enumerate(_PP_PREFERRED_KEYS):
        if key_low == pref or key_low.endswith(pref):
            key_rank = idx
            break
    if "ppu_trigger" in src_low:
        src_rank = 0
    elif "xtd" in src_low and "ppu" in src_low:
        src_rank = 1
    elif "master_timer_ppu" in src_low:
        src_rank = 2
    elif "dipole" not in src_low:
        src_rank = 3
    else:
        src_rank = 4
    return (key_rank, src_rank, chan)


def _create_private_temp_dir() -> Path:
    shm = Path("/dev/shm")
    parent = str(shm) if shm.is_dir() and os.access(shm, os.W_OK) else None
    # mkdtemp creates an unpredictable directory with mode 0700 (owner-only).
    return Path(tempfile.mkdtemp(prefix="dioptas-euxfel-", dir=parent))


def _find_proposal_dir(proposal: int) -> Path | None:
    prop_str = f"p{int(proposal):06d}"
    if extra_data is not None:
        try:
            from extra_data.read_machinery import find_proposal

            found = find_proposal(prop_str)
            if found:
                return Path(found)
        except Exception:
            pass
    gpfs = _EUXFEL_EXP_ROOT
    if gpfs.is_dir():
        for match in gpfs.glob(f"*/*/{prop_str}"):
            if match.is_dir():
                return match
    return None


def _is_archived_path(path: Path) -> bool:
    """Return True when `path` resolves to EuXFEL's dCache/PNFS tape archive."""
    try:
        real = os.path.realpath(path)
    except OSError:
        return False
    return "/pnfs/" in real


def _discover_proposals(
    start_dir: str | None = None, root: str | None = None
) -> dict[str, Any]:
    """Discover accessible EuXFEL proposals from start_dir, cwd, and ~/beamtimes."""
    proposals_by_num: dict[int, dict[str, Any]] = {}
    default_proposal: int | None = None

    def _record(num: int, path: Path | None) -> None:
        if num <= 0:
            return
        try:
            resolved = path
            if resolved is None:
                resolved = _find_proposal_dir(num)
            else:
                resolved = Path(os.path.realpath(resolved))
                if (
                    not os.path.lexists(resolved / "raw")
                    and not os.path.lexists(resolved / "proc")
                ):
                    found = _find_proposal_dir(num)
                    if found is not None:
                        resolved = found
            if resolved is None or not resolved.is_dir():
                return
            if not _validate_within_root(resolved, root):
                return
            if not os.access(resolved, os.R_OK | os.X_OK):
                return
            instrument = ""
            cycle = ""
            m = _EXP_CYCLE_RE.search(str(resolved).replace("\\", "/"))
            if m:
                instrument = m.group(1)
                cycle = m.group(2)
            raw_archived = _is_archived_path(resolved / "raw")
            proc_archived = _is_archived_path(resolved / "proc")
            if num not in proposals_by_num:
                proposals_by_num[num] = {
                    "proposal": num,
                    "name": f"p{num:06d}",
                    "instrument": instrument,
                    "cycle": cycle,
                    "path": str(resolved),
                    "archived": raw_archived and proc_archived,
                    "rawArchived": raw_archived,
                }
        except OSError:
            return

    for candidate_path in (start_dir, os.getcwd()):
        if not candidate_path:
            continue
        for variant in (candidate_path, os.path.realpath(candidate_path)):
            num = _extract_proposal_from_path(variant)
            if num is not None:
                _record(num, None)
                if default_proposal is None and num in proposals_by_num:
                    default_proposal = num

    beamtimes_dir = Path.home() / "beamtimes"
    if beamtimes_dir.is_dir():
        try:
            with os.scandir(beamtimes_dir) as it:
                entries = list(it)
        except OSError:
            entries = []
        for entry in entries:
            m = re.match(r"^p(\d{4,6})$", entry.name, re.IGNORECASE)
            if not m:
                continue
            try:
                p = Path(os.path.realpath(entry.path))
                if "/pnfs/" in str(p):
                    continue
                if p.is_dir():
                    _record(int(m.group(1)), p)
            except OSError:
                continue

    # Also scan recent cycles of the detected instrument (e.g. HED) on GPFS so
    # proposals not symlinked in ~/beamtimes are still discovered quickly.
    detected_instruments = {
        item["instrument"]
        for item in proposals_by_num.values()
        if item.get("instrument")
    }
    for inst in sorted(detected_instruments):
        inst_dir = _EUXFEL_EXP_ROOT / inst
        if not inst_dir.is_dir():
            continue
        try:
            cycles = sorted(
                (Path(e.path) for e in os.scandir(inst_dir) if e.is_dir()),
                key=lambda c: c.name,
                reverse=True,
            )[:4]
        except OSError:
            continue
        for cycle_dir in cycles:
            try:
                with os.scandir(cycle_dir) as it:
                    for entry in it:
                        m = re.match(r"^p(\d{4,6})$", entry.name, re.IGNORECASE)
                        if not m:
                            continue
                        num = int(m.group(1))
                        if num in proposals_by_num:
                            continue
                        if os.access(entry.path, os.R_OK | os.X_OK):
                            _record(num, Path(entry.path))
            except OSError:
                continue

    items = sorted(
        proposals_by_num.values(),
        key=lambda item: (
            0 if item["proposal"] == default_proposal else 1,
            1 if item.get("rawArchived") else 0,
            -item["proposal"],
        ),
    )
    if default_proposal is None and items:
        default_proposal = items[0]["proposal"]

    return {
        "ok": True,
        "defaultProposal": default_proposal,
        "proposals": items,
    }


_RUN_DIR_SCAN_CACHE: OrderedDict[str, tuple[int, dict[str, Any]]] = OrderedDict()
_RUN_DIR_SCAN_CACHE_MAX = 8192
_RUN_DIR_SCAN_SETTLE_S = 2.0


def _scan_run_dir_filenames(
    run_dir: Path, known_mtime_ns: int | None = None
) -> dict[str, Any]:
    """Fast filename-only scan of a live GPFS run directory (zero per-file stat()), cached by mtime_ns."""
    dir_key = str(run_dir)
    mtime_ns = known_mtime_ns
    dir_mtime: float | None = None
    if mtime_ns is None:
        try:
            st = run_dir.stat()
            mtime_ns = st.st_mtime_ns
            dir_mtime = st.st_mtime
        except OSError:
            pass
    else:
        dir_mtime = mtime_ns / 1_000_000_000.0

    if mtime_ns is not None:
        cached = _RUN_DIR_SCAN_CACHE.get(dir_key)
        if cached is not None and cached[0] == mtime_ns:
            _RUN_DIR_SCAN_CACHE.move_to_end(dir_key)
            return cached[1]

    h5_count = 0
    varex_units: set[str] = set()
    jf_units: set[str] = set()
    other_proc_units: set[str] = set()
    has_unparsed_h5 = False
    scan_ok = False
    try:
        with os.scandir(run_dir) as it:
            for entry in it:
                name = entry.name
                if not name.endswith(".h5"):
                    continue
                h5_count += 1
                parts = name.split("-")
                if len(parts) >= 3 and parts[2]:
                    agg = parts[2].upper()
                    if "VAREX" in agg:
                        varex_units.add(agg)
                    elif ("JNGFR" in agg and "CTRL" not in agg) or (
                        agg.startswith("JF") and "CTRL" not in agg
                    ):
                        jf_units.add(agg)
                    elif "CTRL" not in agg:
                        other_proc_units.add(agg)
                else:
                    has_unparsed_h5 = True
        scan_ok = True
    except OSError:
        pass
    result = {
        "h5Count": h5_count,
        "newestMtime": dir_mtime,
        "varexUnits": frozenset(varex_units),
        "jfUnits": frozenset(jf_units),
        "otherProcUnits": frozenset(other_proc_units),
        "hasUnparsedH5": has_unparsed_h5,
    }
    settled = dir_mtime is not None and (time.time() - dir_mtime) >= _RUN_DIR_SCAN_SETTLE_S
    if scan_ok and mtime_ns is not None and h5_count > 0 and settled:
        if dir_key in _RUN_DIR_SCAN_CACHE:
            _RUN_DIR_SCAN_CACHE.move_to_end(dir_key)
        elif len(_RUN_DIR_SCAN_CACHE) >= _RUN_DIR_SCAN_CACHE_MAX:
            _RUN_DIR_SCAN_CACHE.popitem(last=False)
        _RUN_DIR_SCAN_CACHE[dir_key] = (mtime_ns, result)
    return result


def _list_runs_in_dir(data_dir: Path) -> list[dict[str, Any]]:
    runs: list[dict[str, Any]] = []
    if not data_dir.is_dir():
        return runs
    archived = _is_archived_path(data_dir)
    entries: list[tuple[int, str, Path]] = []
    try:
        with os.scandir(data_dir) as it:
            for entry in it:
                m = _RUN_RE.match(entry.name)
                if not m:
                    continue
                if not archived and not entry.is_dir():
                    continue
                entries.append((int(m.group(1)), entry.name, Path(entry.path)))
    except OSError:
        return runs
    entries.sort(key=lambda item: item[0])
    scan_threshold = max(0, len(entries) - 150)
    is_proc = data_dir.name == "proc"
    for idx, (num, name, run_path) in enumerate(entries):
        if archived or idx < scan_threshold:
            runs.append(
                {
                    "run": num,
                    "name": name,
                    "path": str(run_path),
                    "hasProc": is_proc,
                    "hasRaw": not is_proc,
                    "archived": archived,
                    "modifiedMs": None,
                    "hasVarex": False,
                    "hasJungfrau": False,
                    "jungfrauCount": 0,
                    "jungfrauCalibrated": False,
                    "detectors": [],
                }
            )
            continue
        meta = _scan_run_dir_filenames(run_path)
        detectors: list[str] = []
        if meta["varexUnits"]:
            detectors.append("Varex")
        if meta["jfUnits"]:
            n_jf = len(meta["jfUnits"])
            detectors.append(f"Jungfrau ×{n_jf}" if n_jf > 1 else "Jungfrau")
        runs.append(
            {
                "run": num,
                "name": name,
                "path": str(run_path),
                "hasProc": is_proc and meta["h5Count"] > 0,
                "hasRaw": (not is_proc) and meta["h5Count"] > 0,
                "archived": False,
                "modifiedMs": (
                    int(meta["newestMtime"] * 1000)
                    if meta["newestMtime"] is not None
                    else None
                ),
                "hasVarex": bool(meta["varexUnits"]),
                "hasJungfrau": bool(meta["jfUnits"]),
                "jungfrauCount": len(meta["jfUnits"]),
                "jungfrauCalibrated": is_proc and bool(meta["jfUnits"]),
                "detectors": detectors,
            }
        )
    return runs


def _list_proposal_runs(
    prop_dir: Path,
    data_type: str = "all",
    scan_budget_s: float = 1.5,
    min_guaranteed: int = 200,
) -> list[dict[str, Any]]:
    """List runs in a proposal across raw and/or proc with fast detector tags.

    Avoids per-file `stat()` syscalls and never descends into archived `/pnfs/`
    dCache subdirectories so both live GPFS and archived proposals return in ms.
    """
    raw_dir = prop_dir / "raw"
    proc_dir = prop_dir / "proc"

    raw_archived = _is_archived_path(raw_dir)
    proc_archived = _is_archived_path(proc_dir)

    raw_paths: dict[int, Path] = {}
    proc_paths: dict[int, Path] = {}

    if raw_dir.is_dir():
        try:
            with os.scandir(raw_dir) as it:
                for entry in it:
                    m = _RUN_RE.match(entry.name)
                    if not m:
                        continue
                    if not raw_archived and not entry.is_dir():
                        continue
                    num = int(m.group(1))
                    raw_paths[num] = Path(entry.path)
        except OSError:
            pass

    if proc_dir.is_dir():
        try:
            with os.scandir(proc_dir) as it:
                for entry in it:
                    m = _RUN_RE.match(entry.name)
                    if not m:
                        continue
                    if not proc_archived and not entry.is_dir():
                        continue
                    num = int(m.group(1))
                    proc_paths[num] = Path(entry.path)
        except OSError:
            pass

    if data_type == "proc":
        run_nums = sorted(proc_paths.keys())
    elif data_type == "raw":
        run_nums = sorted(raw_paths.keys())
    else:
        run_nums = sorted(set(raw_paths.keys()) | set(proc_paths.keys()))

    scan_deadline = time.monotonic() + max(0.0, scan_budget_s)
    min_guaranteed_cutoff = (
        run_nums[-min_guaranteed] if min_guaranteed > 0 and len(run_nums) > min_guaranteed else -1
    )
    scanned_raw: dict[int, dict[str, Any]] = {}
    scanned_proc: dict[int, dict[str, Any]] = {}
    for num in reversed(run_nums):
        within_budget = (
            (min_guaranteed > 0 and num >= min_guaranteed_cutoff)
            or (scan_budget_s > 0 and time.monotonic() < scan_deadline)
        )
        if not within_budget:
            continue
        r_p = raw_paths.get(num)
        if r_p is not None and not raw_archived:
            scanned_raw[num] = _scan_run_dir_filenames(r_p)
        p_p = proc_paths.get(num)
        if p_p is not None and not proc_archived:
            scanned_proc[num] = _scan_run_dir_filenames(p_p)

    runs: list[dict[str, Any]] = []
    for num in run_nums:
        r_path = raw_paths.get(num)
        p_path = proc_paths.get(num)
        r_meta = scanned_raw.get(num)
        p_meta = scanned_proc.get(num)
        r_scanned = r_meta is not None
        p_scanned = p_meta is not None

        has_raw = bool(
            r_path is not None
            and (raw_archived or not r_scanned or (r_meta and r_meta["h5Count"] > 0))
        )
        has_proc = bool(
            p_path is not None
            and (proc_archived or not p_scanned or (p_meta and p_meta["h5Count"] > 0))
        )

        mtimes = [
            m["newestMtime"]
            for m in (r_meta, p_meta)
            if m is not None and m["newestMtime"] is not None
        ]
        newest_mtime = max(mtimes) if mtimes else None

        varex_units: set[str] = set()
        jf_units: set[str] = set()
        if data_type != "proc" and r_meta:
            varex_units |= r_meta["varexUnits"]
            jf_units |= r_meta["jfUnits"]
        if data_type != "raw" and p_meta:
            varex_units |= p_meta["varexUnits"]
            jf_units |= p_meta["jfUnits"]
        jf_calibrated = bool(p_meta and p_meta["jfUnits"])

        detectors: list[str] = []
        if varex_units:
            detectors.append("Varex")
        if jf_units:
            n_jf = len(jf_units)
            base = f"Jungfrau ×{n_jf}" if n_jf > 1 else "Jungfrau"
            if jf_calibrated:
                base += " (proc)"
            detectors.append(base)

        if data_type == "proc" and p_path is not None:
            preferred_path = str(p_path)
        elif data_type == "raw" and r_path is not None:
            preferred_path = str(r_path)
        elif p_path is not None and has_proc and not proc_archived:
            preferred_path = str(p_path)
        elif r_path is not None:
            preferred_path = str(r_path)
        elif p_path is not None:
            preferred_path = str(p_path)
        else:
            continue

        raw_used = (data_type != "proc") and (r_path is not None)
        proc_used = (data_type != "raw") and (p_path is not None)
        run_archived = bool(
            (raw_used and raw_archived) or (proc_used and proc_archived)
        )

        run_entry: dict[str, Any] = {
            "run": num,
            "name": f"r{num:04d}",
            "path": preferred_path,
            "hasProc": has_proc,
            "hasRaw": has_raw,
            "archived": run_archived,
            "modifiedMs": int(newest_mtime * 1000) if newest_mtime is not None else None,
            "jungfrauCount": len(jf_units),
            "jungfrauCalibrated": jf_calibrated,
            "detectors": detectors,
        }
        raw_det_ok = data_type == "proc" or r_path is None or r_scanned
        proc_det_ok = data_type == "raw" or p_path is None or p_scanned
        if (raw_det_ok and proc_det_ok) or varex_units or jf_units:
            run_entry["hasVarex"] = bool(varex_units)
            run_entry["hasJungfrau"] = bool(jf_units)
        runs.append(run_entry)
    return runs


def _fast_data_counts(kd: Any, source_tids: list[int]) -> dict[int, int]:
    """Return `{train_id: count}` for non-empty trains without slow pandas Series overhead."""
    counts = getattr(kd, "data_counts", None)
    if not callable(counts):
        return {}
    # EXtra-data `data_counts(labelled=False)` returns a raw numpy array (~0.7 ms)
    # whereas `labelled=True` builds a pandas Series (~285 ms on GPFS/dCache).
    try:
        raw_counts = counts(labelled=False)
        if not isinstance(raw_counts, dict):
            arr = np.asarray(raw_counts)
            if arr.ndim == 1 and len(arr) == len(source_tids):
                nz = np.flatnonzero(arr > 0)
                return {int(source_tids[i]): int(arr[i]) for i in nz}
    except TypeError:
        pass
    except Exception:
        pass
    try:
        s_counts = counts(labelled=True)
        return {int(tid): int(cnt) for tid, cnt in s_counts.items() if int(cnt) > 0}
    except Exception:
        return {}


def _find_fast_pp_summary(
    run: Any,
    allowed_tids: list[int] | None = None,
) -> dict[str, Any]:
    """Fast (<5 ms) PPU transition summary for run inspection (no image reads)."""
    control_srcs = sorted(getattr(run, "control_sources", ()))
    pp_srcs = [s for s in control_srcs if _is_pulse_picker_candidate(s)]
    candidates: list[tuple[str, str, str]] = []
    for src in pp_srcs:
        try:
            keys = sorted(run.keys_for_source(src))
        except Exception:
            continue
        for key in keys:
            if _is_pp_ignored_key(key):
                continue
            chan = f"{src}::{key}"
            low = key.lower()
            if any(low == pref or low.endswith(pref) for pref in _PP_PREFERRED_KEYS):
                candidates.append((chan, src, key))
    if not candidates:
        return {"ppEdges": 0, "hasShots": None, "firstShotFrame": None, "ppChannel": None}
    candidates.sort(key=lambda item: _pp_channel_rank(item[0]))
    chan, src, key = candidates[0]
    try:
        kd = run[src, key]
        pp_tids = kd.train_id_coordinates()
        pp_vals = kd.ndarray()
        n_trains, rep_mode_data = _read_pp_sequence_aux(run, src, key, pp_tids)
        transitions = detect_pulse_picker_transitions(
            pp_tids,
            pp_vals,
            offset=0,
            window=0,
            channel=chan,
            number_of_trains=n_trains,
            rep_mode_data=rep_mode_data,
        )
        if allowed_tids is not None:
            if not allowed_tids:
                transitions = []
            else:
                lo_tid = int(min(allowed_tids))
                hi_tid = int(max(allowed_tids))
                transitions = [pair for pair in transitions if lo_tid <= pair[0] <= hi_tid]
        first_idx: int | None = None
        if transitions:
            first_tid = transitions[0][0]
            ref_tids = (
                np.asarray(allowed_tids, dtype=np.int64)
                if allowed_tids is not None
                else np.asarray(pp_tids, dtype=np.int64)
            )
            matches = np.flatnonzero(ref_tids >= first_tid)
            if len(matches) > 0:
                first_idx = int(matches[0])
        return {
            "ppEdges": len(transitions),
            "hasShots": len(transitions) > 0,
            "firstShotFrame": first_idx,
            "ppChannel": chan,
        }
    except Exception:
        return {"ppEdges": 0, "hasShots": None, "firstShotFrame": None, "ppChannel": chan}


def _discover_pp_channels(
    run: Any,
    *,
    all_instr: list[str] | None = None,
    locked_pp_channels: set[str] | list[str] | tuple[str, ...] | None = None,
    allow_locked_shortcut: bool = True,
) -> tuple[list[str], list[str], bool]:
    """Discover pulse-picker scalar control channels.

    When `allow_locked_shortcut` is True and every channel in `locked_pp_channels`
    is present and scalar in `run`, skips scanning all control keys and returns
    `pp_complete=False`.
    """
    pp_priority: list[str] = []
    pp_other: list[str] = []
    control_srcs = sorted(getattr(run, "control_sources", ()))
    if all_instr is None:
        all_instr = sorted(getattr(run, "instrument_sources", ()))
    wanted_pp = [
        ch
        for ch in dict.fromkeys(str(c or "") for c in (locked_pp_channels or ()))
        if ch and "::" in ch
    ]
    pp_locked_ok = False
    if allow_locked_shortcut and wanted_pp:
        all_found = True
        found_chans: list[str] = []
        for ch in wanted_pp:
            l_src, l_key = ch.split("::", 1)
            if l_src not in control_srcs and l_src not in all_instr:
                all_found = False
                break
            try:
                l_kd = run[l_src, l_key]
                l_es = getattr(l_kd, "entry_shape", None)
                if l_es is not None and len(l_es) == 0:
                    found_chans.append(ch)
                else:
                    all_found = False
                    break
            except Exception:
                all_found = False
                break
        if all_found and found_chans:
            pp_priority.extend(found_chans)
            pp_locked_ok = True
    pp_complete = not pp_locked_ok
    if not pp_locked_ok:
        pp_control_srcs = [s for s in control_srcs if _is_pulse_picker_candidate(s)]
        # Avoid calling keys_for_source() across hundreds of unrelated motors/gauges
        # on GPFS; only sample non-matching control sources if no PP source matched.
        probe_srcs = pp_control_srcs if pp_control_srcs else control_srcs[:25]
        for src in probe_srcs:
            try:
                keys = sorted(run.keys_for_source(src))
            except Exception:
                continue
            src_matches_pp = _is_pulse_picker_candidate(src)
            for key in keys:
                if _is_pp_ignored_key(key):
                    continue
                chan = f"{src}::{key}"
                key_matches_pp = src_matches_pp or _is_pulse_picker_candidate(key)
                if not key_matches_pp and len(pp_other) >= 40:
                    continue
                try:
                    kd = run[src, key]
                    entry_shape = getattr(kd, "entry_shape", None)
                except Exception:
                    continue
                if entry_shape is not None and len(entry_shape) == 0:
                    if key_matches_pp:
                        pp_priority.append(chan)
                    elif len(pp_other) < 40:
                        pp_other.append(chan)
    pp_priority.sort(key=_pp_channel_rank)
    return pp_priority, pp_other, pp_complete


def _discover_sources_from_run(
    run: Any,
    *,
    data_type: str = "all",
    include_pp: bool = True,
    xrd_only: bool = False,
    extra_instrument_sources: set[str] | frozenset[str] | None = None,
    locked_instrument_sources: set[str] | frozenset[str] | None = None,
    locked_pp_channel: str = "",
    locked_pp_channels: set[str] | list[str] | tuple[str, ...] | None = None,
    allow_pp_shortcut: bool = True,
    return_completeness: bool = False,
) -> Any:
    """Fast EXtra-data source & pulse-picker discovery.

    When `xrd_only=True`, only XRD instrument sources (plus any
    `extra_instrument_sources`) are probed via HDF5; other cameras are emitted as
    zero-I/O `__lazy_other__::` placeholders so the dropdown remains complete and
    upgrades transparently if selected. When `locked_instrument_sources` is also
    provided and intersects the run's instrument sources, only those locked
    sources (plus `extra_instrument_sources`) are probed initially, falling back
    to all XRD sources (and then all sources) if none are active. When
    `allow_pp_shortcut=True` and every requested locked PP channel exists in the
    run and is scalar, scanning all PPU control keys is skipped (`pp_complete=False`).

    Returns `(active_sources, empty_xrd_sources, pp_priority, pp_other)`, or a
    6-tuple appending `(sources_complete, pp_complete)` when `return_completeness=True`.
    """
    active_sources: list[dict[str, Any]] = []
    empty_xrd_sources: list[dict[str, Any]] = []
    pp_priority: list[str] = []
    pp_other: list[str] = []
    extra_instr = set(extra_instrument_sources or ())
    locked_instr = set(locked_instrument_sources or ())
    probed_sources: set[str] = set()

    all_instr = sorted(getattr(run, "instrument_sources", ()))
    primary_instr: list[str] = []
    deferred_instr: list[str] = []
    for src in all_instr:
        if _NON_DETECTOR_INSTR_RE.search(src) and not (
            include_pp and _is_pulse_picker_candidate(src)
        ):
            deferred_instr.append(src)
        else:
            primary_instr.append(src)

    def _scan_instrument_list(
        src_list: list[str],
        *,
        only_xrd: bool = False,
        allowed_sources: set[str] | None = None,
    ) -> None:
        lazy_placeholders: list[dict[str, Any]] = []
        for src in src_list:
            if src in probed_sources:
                continue
            detector_kind, category, friendly_label = _classify_detector_source(src, "")
            if only_xrd:
                if allowed_sources is not None:
                    skip_src = src not in allowed_sources
                else:
                    skip_src = category != "xrd" and src not in extra_instr
                if skip_src:
                    lazy_placeholders.append(
                        {
                            "dataset": f"__lazy_other__::{src}",
                            "source": src,
                            "key": "",
                            "label": friendly_label,
                            "detector": detector_kind,
                            "category": category,
                            "shape": [0, 0],
                            "pulsesPerEntry": 1,
                            "frames": 1,
                            "dtype": "",
                            "calibrated": False,
                            "lazyOther": True,
                        }
                    )
                    continue
            probed_sources.add(src)
            try:
                keys = sorted(run.keys_for_source(src))
            except Exception:
                continue
            for key in keys:
                chan = f"{src}::{key}"
                is_non_image = _is_non_image_key(key)
                if is_non_image:
                    if include_pp and _is_pulse_picker_candidate(chan):
                        try:
                            kd = run[src, key]
                            entry_shape = getattr(kd, "entry_shape", None)
                            if entry_shape is not None and len(entry_shape) == 0:
                                pp_priority.append(chan)
                        except Exception:
                            pass
                    continue

                try:
                    kd = run[src, key]
                    entry_shape = getattr(kd, "entry_shape", None)
                except Exception:
                    continue

                # Avoid reading `.shape` / `.train_ids` on 0D/1D diagnostic channels.
                if entry_shape is not None and len(entry_shape) < 2:
                    if include_pp and len(entry_shape) == 0:
                        if _is_pulse_picker_candidate(chan):
                            pp_priority.append(chan)
                        elif len(pp_other) < 40:
                            pp_other.append(chan)
                    continue

                try:
                    shape = getattr(kd, "shape", None)
                    n_trains = len(getattr(kd, "train_ids", ()))
                except Exception:
                    continue

                img_shape: tuple[int, int] | None = None
                pulses_per_entry = 1
                n_entries = n_trains
                if entry_shape is not None and len(entry_shape) == 2:
                    if entry_shape[0] >= 16 and entry_shape[1] >= 16:
                        img_shape = (int(entry_shape[0]), int(entry_shape[1]))
                        pulses_per_entry = 1
                        if shape is not None and len(shape) >= 1:
                            n_entries = int(shape[0])
                elif entry_shape is not None and len(entry_shape) == 3:
                    if entry_shape[1] >= 16 and entry_shape[2] >= 16:
                        img_shape = (int(entry_shape[1]), int(entry_shape[2]))
                        pulses_per_entry = max(1, int(entry_shape[0]))
                        if shape is not None and len(shape) >= 1:
                            n_entries = int(shape[0])
                elif shape is not None and len(shape) == 3:
                    if shape[1] >= 16 and shape[2] >= 16:
                        img_shape = (int(shape[1]), int(shape[2]))
                        pulses_per_entry = 1
                        n_entries = int(shape[0])
                elif shape is not None and len(shape) == 4:
                    if shape[2] >= 16 and shape[3] >= 16:
                        img_shape = (int(shape[2]), int(shape[3]))
                        pulses_per_entry = max(1, int(shape[1]))
                        n_entries = int(shape[0])

                if img_shape is not None:
                    dtype_obj = getattr(kd, "dtype", None)
                    dtype_str = str(dtype_obj) if dtype_obj is not None else ""
                    calibrated = (
                        data_type == "proc"
                        or key == "image.data"
                        or ("float" in dtype_str.lower())
                    )
                    frames = max(0, n_entries) * pulses_per_entry
                    info = {
                        "dataset": chan,
                        "source": src,
                        "key": key,
                        "label": friendly_label,
                        "detector": detector_kind,
                        "category": category,
                        "shape": [img_shape[0], img_shape[1]],
                        "pulsesPerEntry": pulses_per_entry,
                        "frames": frames,
                        "dtype": dtype_str,
                        "calibrated": calibrated,
                    }
                    if frames > 0:
                        active_sources.append(info)
                    elif category == "xrd":
                        empty_xrd_sources.append(info)
        if only_xrd and active_sources:
            active_sources.extend(lazy_placeholders)

    allowed_locked_instr = (locked_instr | extra_instr) if locked_instr else None
    use_locked_fast = bool(
        xrd_only
        and allowed_locked_instr
        and (allowed_locked_instr & set(primary_instr))
    )
    if use_locked_fast:
        _scan_instrument_list(
            primary_instr,
            only_xrd=True,
            allowed_sources=allowed_locked_instr,
        )
        if not any(s.get("category") == "xrd" for s in active_sources):
            # Locked source(s) missing/empty (or only non-XRD companion active):
            # fall back to all XRD sources first.
            _scan_instrument_list(primary_instr, only_xrd=True)
    else:
        _scan_instrument_list(primary_instr, only_xrd=xrd_only)
    if xrd_only and not active_sources:
        # No active XRD sources found: fall back to scanning all primary sources.
        _scan_instrument_list(primary_instr, only_xrd=False)
    if not active_sources and not empty_xrd_sources and deferred_instr:
        # Fallback if a custom 2D camera matched the non-detector regex.
        _scan_instrument_list(deferred_instr, only_xrd=False)

    pp_complete = True
    if include_pp:
        wanted_pp_list: list[str] = list(locked_pp_channels or ())
        if locked_pp_channel:
            wanted_pp_list.append(locked_pp_channel)
        pp_priority_extra, pp_other, pp_complete = _discover_pp_channels(
            run,
            all_instr=all_instr,
            locked_pp_channels=wanted_pp_list,
            allow_locked_shortcut=allow_pp_shortcut,
        )
        for ch in pp_priority_extra:
            if ch not in pp_priority:
                pp_priority.append(ch)
        pp_priority.sort(key=_pp_channel_rank)

    sources_complete = not (
        xrd_only and any(s.get("lazyOther") for s in active_sources)
    )

    def _source_rank(s: dict[str, Any]) -> tuple[int, int, str]:
        # Prioritize Jungfrau and Varex (both XRD) above other XRD and diagnostic cameras.
        det = s.get("detector", "other")
        if det in ("varex", "jungfrau"):
            det_rank = 0
        elif det == "xrd":
            det_rank = 1
        else:
            det_rank = 2
        key = s["key"]
        key_rank = len(_IMAGE_KEY_HINTS)
        for idx, hint in enumerate(_IMAGE_KEY_HINTS):
            if key == hint or key.endswith(hint):
                key_rank = idx
                break
        return (det_rank, key_rank, s["dataset"])

    active_sources.sort(key=_source_rank)
    empty_xrd_sources.sort(key=_source_rank)

    # Disambiguate identical friendly labels (e.g. .../CORR/JNGFR03 vs .../DET/JNGFR03).
    for group in (active_sources, empty_xrd_sources):
        counts: dict[str, int] = {}
        for item in group:
            lbl = item["label"]
            counts[lbl] = counts.get(lbl, 0) + 1
        for item in group:
            lbl = item["label"]
            if counts.get(lbl, 0) > 1:
                parts = item["source"].split("/")
                if len(parts) >= 2 and parts[1]:
                    item["label"] = f"{lbl} [{parts[1]}]"

    if return_completeness:
        return active_sources, empty_xrd_sources, pp_priority, pp_other, sources_complete, pp_complete
    return active_sources, empty_xrd_sources, pp_priority, pp_other


class EuxfelSession:
    def __init__(self) -> None:
        self.tmp_dir: Path | None = None
        self._fallback_tmp_dir: Path | None = None
        self.frame_counter = 0
        self.last_temp_file: Path | None = None
        self._temp_files: list[Path] = []
        self._temp_file_sizes: dict[Path, int] = {}
        self._temp_files_bytes: int = 0
        self._dark_miss_token: tuple[Any, Any] | None = None
        self._companion_workers: dict[int, Any] = {}
        self._companion_worker_factory: Callable[[dict[str, str]], Any] | None = None
        self._cleanup_in_progress: bool = False
        self.active_config: int = 0
        self.config_states: dict[int, dict[str, Any]] = {}
        self._suspended_configs: set[int] = set()

        self.run_obj: Any = None
        self.run_dir: Path | None = None
        self.proposal_dir: Path | None = None
        self.proposal: int | None = None
        self.run_number: int | None = None
        self.opened_by_path: bool = False
        self.latest_seen_run: int | None = None
        self._latest_scope: tuple[int | None, str, str | None] | None = None
        self._pending_snapshots: dict[int, tuple[int, int]] = {}
        self._failed_runs: dict[int, tuple[tuple[int, int], int, str]] = {}
        self.data_type: str = "all"
        self._loaded_data_type: str = "all"
        self._root: str | None = None
        self.display_label: str = ""

        self.sources: list[dict[str, Any]] = []
        self.empty_sources: list[dict[str, Any]] = []
        self.selected_source: str = ""
        self.detector_lock: bool = True
        self.locked_label: str = ""
        self.locked_calibrated: bool = False

        self.pp_channels: list[str] = []
        self.pp_config: dict[str, Any] = {
            "enabled": False,
            "channel": "",
            "offset": 0,
            "window": 0,
            "check": True,
        }
        self.auto_dark: dict[str, Any] = {
            "enabled": False,
            "frames": 10,
        }
        self._dark_cache: OrderedDict[tuple[Any, ...], tuple[np.ndarray, int, str]] = (
            OrderedDict()
        )
        self._average_cache: OrderedDict[
            tuple[Any, ...], tuple[np.ndarray, int, int, float, frozenset[int]]
        ] = OrderedDict()
        self._shot_check_cache: dict[tuple[Any, ...], list[dict[str, Any]]] = {}
        self._frame_cache: OrderedDict[tuple[Any, ...], tuple[np.ndarray, int]] = (
            OrderedDict()
        )
        self._frame_index_cache: dict[
            tuple[Any, ...],
            tuple[
                list[tuple[int, int | None, int, int | None]],
                int,
                bool,
                dict[int, dict[str, Any]],
            ],
        ] = {}
        self._first_shot_tid_cache: dict[tuple[str, int], int | None] = {}
        self._probed_dark_planes: OrderedDict[tuple[str, tuple[int, ...]], np.ndarray] = (
            OrderedDict()
        )
        self._run_cache: OrderedDict[tuple[Any, ...], _RunCacheEntry] = OrderedDict()
        self._active_run_entry: _RunCacheEntry | None = None
        self._run_cache_max: int = _RUN_CACHE_MAX
        self._cache_max_bytes: int = _CACHE_MAX_BYTES
        self._disk_cache: _RollingDiskCache = _RollingDiskCache()
        shared_disk = _RollingDiskCache(shared=True)
        self._shared_cache: _RollingDiskCache | None = (
            shared_disk
            if shared_disk.dir is not None and shared_disk.max_bytes > 0
            else None
        )
        self._shared_caches_by_dir: dict[str, _RollingDiskCache] = {}
        self._prop_dir_cache: dict[int, Path | None] = {}
        self._last_cache_hit: bool = False
        self._bypass_disk_read: bool = False
        self._staged_disk_writes: list[tuple[str, tuple[Any, ...], dict[str, Any]]] | None = None
        self._refreshed_run_keys: set[tuple[Any, ...]] = set()
        self._refresh_gens: dict[str, tuple[int, str]] = {}
        self._pending_refresh_gen: tuple[int, str] | None = None
        self._transient_pins: dict[int, int] = {}
        self._sibling_runs_cache: tuple[tuple[str, str], tuple[float, ...], float, list[dict[str, Any]], bool] | None = None
        self.shot_checks_by_tid: dict[int, dict[str, Any]] = {}
        self.pp_no_shots: bool = False
        self.pulse_mode: str = "step"  # "step" | "mean" | "sum"
        self.average_run: bool = False

        # (train_id, pulse_idx_or_None, pulses_in_train, shot_num_or_None)
        self.frame_entries: list[tuple[int, int | None, int, int | None]] = []
        self.total_shots: int = 0
        self.current_frame: int = 0
        self.sibling_runs: list[dict[str, Any]] = []
        self._browse_run_cursor: dict[int, tuple[int | None, str, int]] = {}
        self._browse_shot_cursor: dict[int, int] = {}
        self._inspect_cache: tuple[tuple[Any, ...], float, dict[str, Any]] | None = None

    def _snapshot_state(self) -> dict[str, Any]:
        return {
            "run_obj": self.run_obj,
            "run_dir": self.run_dir,
            "proposal_dir": self.proposal_dir,
            "proposal": self.proposal,
            "run_number": self.run_number,
            "opened_by_path": self.opened_by_path,
            "latest_seen_run": self.latest_seen_run,
            "data_type": self.data_type,
            "_loaded_data_type": self._loaded_data_type,
            "display_label": self.display_label,
            "sources": [dict(s) for s in self.sources],
            "empty_sources": [dict(s) for s in self.empty_sources],
            "selected_source": self.selected_source,
            "detector_lock": self.detector_lock,
            "locked_label": self.locked_label,
            "locked_calibrated": self.locked_calibrated,
            "pp_channels": list(self.pp_channels),
            "pp_config": dict(self.pp_config),
            "auto_dark": dict(self.auto_dark),
            "pulse_mode": self.pulse_mode,
            "average_run": self.average_run,
            "frame_entries": list(self.frame_entries),
            "total_shots": self.total_shots,
            "pp_no_shots": self.pp_no_shots,
            "shot_checks_by_tid": dict(self.shot_checks_by_tid),
            "current_frame": self.current_frame,
            "sibling_runs": [dict(r) for r in self.sibling_runs],
            "_active_run_entry": self._active_run_entry,
            "_dark_cache": self._dark_cache,
            "_average_cache": self._average_cache,
            "_shot_check_cache": self._shot_check_cache,
            "_frame_cache": self._frame_cache,
            "_frame_index_cache": self._frame_index_cache,
            "_first_shot_tid_cache": self._first_shot_tid_cache,
            "_probed_dark_planes": self._probed_dark_planes,
            "_last_cache_hit": self._last_cache_hit,
            "active_config": self.active_config,
            "_browse_run_cursor": dict(self._browse_run_cursor),
            "_browse_shot_cursor": dict(self._browse_shot_cursor),
            "config_states": {
                k: {
                    **v,
                    "auto_dark": dict(v.get("auto_dark", {})),
                    "pp_config": dict(v.get("pp_config", {})),
                }
                for k, v in self.config_states.items()
            },
        }

    def _restore_state(self, snap: dict[str, Any]) -> None:
        self.run_obj = snap["run_obj"]
        self.run_dir = snap["run_dir"]
        self.proposal_dir = snap["proposal_dir"]
        self.proposal = snap["proposal"]
        self.run_number = snap["run_number"]
        self.opened_by_path = bool(snap.get("opened_by_path", False))
        self.latest_seen_run = snap["latest_seen_run"]
        self.data_type = snap["data_type"]
        self._loaded_data_type = snap["_loaded_data_type"]
        self.display_label = snap["display_label"]
        self.sources = snap["sources"]
        self.empty_sources = snap["empty_sources"]
        self.selected_source = snap["selected_source"]
        self.detector_lock = snap["detector_lock"]
        self.locked_label = snap["locked_label"]
        self.locked_calibrated = snap["locked_calibrated"]
        self.pp_channels = snap["pp_channels"]
        self.pp_config = snap["pp_config"]
        self.auto_dark = snap["auto_dark"]
        self.pulse_mode = snap["pulse_mode"]
        self.average_run = snap["average_run"]
        self.frame_entries = snap["frame_entries"]
        self.total_shots = snap["total_shots"]
        self.pp_no_shots = snap["pp_no_shots"]
        self.shot_checks_by_tid = snap["shot_checks_by_tid"]
        self.current_frame = snap["current_frame"]
        self.sibling_runs = snap["sibling_runs"]
        self._active_run_entry = snap.get("_active_run_entry")
        self._dark_cache = snap["_dark_cache"]
        self._average_cache = snap["_average_cache"]
        self._shot_check_cache = snap["_shot_check_cache"]
        self._frame_cache = snap["_frame_cache"]
        self._frame_index_cache = snap.get("_frame_index_cache", {})
        self._first_shot_tid_cache = snap.get("_first_shot_tid_cache", {})
        self._probed_dark_planes = snap.get("_probed_dark_planes", OrderedDict())
        self._last_cache_hit = bool(snap.get("_last_cache_hit", False))
        self.active_config = snap["active_config"]
        self._browse_run_cursor = dict(snap.get("_browse_run_cursor", {}))
        self._browse_shot_cursor = dict(snap.get("_browse_shot_cursor", {}))
        self.config_states = snap["config_states"]

    def _save_active_config(self, *, force_run: bool = False) -> None:
        if not self.run_obj or not self.selected_source:
            return
        existing = self.config_states.get(self.active_config)
        if not force_run and existing is not None and not self._config_matches_loaded_run(existing):
            # Active config is currently showing a kept-previous-image run that does
            # not match `self.run_obj`; preserve its saved run identity instead of
            # overwriting it with the other configuration's loaded run.
            updated = dict(existing)
            updated.update(
                {
                    "selected_source": self.selected_source,
                    "detector_lock": self.detector_lock,
                    "locked_label": self.locked_label,
                    "locked_calibrated": self.locked_calibrated,
                    "auto_dark": dict(self.auto_dark),
                    "pulse_mode": self.pulse_mode,
                    "average_run": self.average_run,
                    "pp_config": dict(self.pp_config),
                    "current_frame": self.current_frame,
                }
            )
            self.config_states[self.active_config] = updated
            return
        self.config_states[self.active_config] = {
            "selected_source": self.selected_source,
            "detector_lock": self.detector_lock,
            "locked_label": self.locked_label,
            "locked_calibrated": self.locked_calibrated,
            "auto_dark": dict(self.auto_dark),
            "pulse_mode": self.pulse_mode,
            "average_run": self.average_run,
            "pp_config": dict(self.pp_config),
            "current_frame": self.current_frame,
            "proposal": self.proposal,
            "run_number": self.run_number,
            "data_type": self.data_type,
            "run_dir": str(self.run_dir) if self.run_dir else None,
            "opened_by_path": self.opened_by_path,
        }

    def _apply_saved_config_fields(self, cfg: dict[str, Any]) -> None:
        self.selected_source = str(cfg.get("selected_source") or "")
        self.detector_lock = bool(cfg.get("detector_lock", True))
        self.locked_label = str(cfg.get("locked_label") or self.selected_source)
        self.locked_calibrated = bool(cfg.get("locked_calibrated", False))
        self.auto_dark = dict(cfg.get("auto_dark") or {"enabled": False, "frames": 10})
        self.pulse_mode = str(cfg.get("pulse_mode") or "step")
        self._apply_run_modes({"averageRun": cfg.get("average_run", False)})
        self.pp_config = dict(
            cfg.get("pp_config")
            or {"enabled": False, "channel": "", "offset": 0, "window": 0, "check": True}
        )
        self.current_frame = int(cfg.get("current_frame", 0))
        self.opened_by_path = bool(cfg.get("opened_by_path", False))

    def _any_companion_needs_proc(self) -> bool:
        for idx, cfg in self.config_states.items():
            if idx == self.active_config or idx in self._suspended_configs:
                continue
            if cfg.get("locked_calibrated"):
                return True
            src = str(cfg.get("selected_source") or "").upper()
            if "CORR" in src or "JNGFR" in src or "__LAZY_PROC__" in src:
                return True
        return False

    def _has_other_euxfel_configs(self) -> bool:
        return any(
            idx != self.active_config
            and idx not in self._suspended_configs
            and bool(cfg.get("selected_source"))
            for idx, cfg in self.config_states.items()
        )

    @staticmethod
    def _format_kept_run(run_num: Any) -> str:
        try:
            if run_num is not None:
                return f"kept r{int(run_num):04d}"
        except (TypeError, ValueError):
            pass
        return "kept previous image"

    def _alt_data_type_for_companion(
        self, cfg: dict[str, Any], loaded_data_type: str
    ) -> str | None:
        if loaded_data_type == "all":
            return None
        cfg_dtype = str(cfg.get("data_type") or "all")
        cfg_src = str(cfg.get("selected_source") or "").upper()
        needs_proc = bool(
            cfg.get("locked_calibrated")
            or "CORR" in cfg_src
            or "JNGFR" in cfg_src
            or "__LAZY_PROC__" in cfg_src
            or cfg_dtype == "proc"
        )
        if loaded_data_type == "raw" and (needs_proc or cfg_dtype in ("proc", "all")):
            return "proc"
        if loaded_data_type == "proc" and (not needs_proc or cfg_dtype in ("raw", "all")):
            return "raw"
        return None

    def _config_matches_loaded_run(self, cfg: dict[str, Any]) -> bool:
        if self.run_obj is None:
            return False
        if self.proposal is not None:
            same_run = (
                cfg.get("proposal") == self.proposal
                and cfg.get("run_number") == self.run_number
            )
        else:
            same_run = self.run_dir is not None and cfg.get("run_dir") == str(self.run_dir)
        if not same_run:
            return False
        cfg_dtype = str(cfg.get("data_type") or "")
        raw_fast_view = (
            self.detector_lock
            and self._loaded_data_type == "raw"
            and self.data_type == "all"
            and cfg_dtype == "all"
        )
        if (
            self._loaded_data_type != "all"
            and cfg_dtype
            and cfg_dtype != self._loaded_data_type
            and not raw_fast_view
        ):
            return False
        cfg_src = str(cfg.get("selected_source") or "")
        if cfg_src and not any(s["dataset"] == cfg_src for s in self.sources):
            return False
        if cfg_src and any(
            s["dataset"] == cfg_src and (s.get("lazyProc") or s.get("lazyOther"))
            for s in self.sources
        ):
            return False
        return True

    def _clear_active_detector_fields(self) -> None:
        self.selected_source = ""
        self.locked_label = ""
        self.locked_calibrated = False
        self.average_run = False
        self.frame_entries = []
        self.total_shots = 0

    def _find_frame_for_train(
        self,
        target_tid: int,
        target_shot: int | None,
        fallback_frame: int,
        target_pulse: int | None = None,
        *,
        target_source: str,
    ) -> int | None:
        # A missing primary detector has no train to match. For averages the
        # index is only a navigation cursor, not the identity of the pixels.
        if self.average_run:
            return min(fallback_frame, len(self.frame_entries) - 1)
        if not target_tid:
            if (
                target_shot is not None
                and self.pp_config.get("enabled")
                and not self.pp_no_shots
                and self.total_shots > 0
            ):
                return self._frame_index_for_shot(target_shot)
            return min(fallback_frame, len(self.frame_entries) - 1)
        tolerance = 2 if "VAREX" in (target_source + self.selected_source).upper() else 0
        # Shot numbers can restart or shift when a detector misses a train.
        # Only use them to disambiguate candidates within the allowed range.
        candidates = (
            (abs(tid - target_tid), pulse != target_pulse, shot != target_shot, i)
            for i, (tid, pulse, _, shot) in enumerate(self.frame_entries)
            if abs(tid - target_tid) <= tolerance
        )
        best = min(candidates, default=None)
        return best[-1] if best is not None else None

    @staticmethod
    def _make_run_cache_key(
        proposal: int | None,
        run_number: int | None,
        loaded_data_type: str,
        run_path: Path | None = None,
    ) -> tuple[Any, ...] | None:
        if proposal is not None and run_number is not None and run_path is None:
            return ("prop", int(proposal), int(run_number), str(loaded_data_type))
        if run_path is not None:
            try:
                resolved = os.path.realpath(run_path)
            except OSError:
                resolved = str(run_path)
            return ("path", resolved, str(loaded_data_type))
        return None

    @staticmethod
    def _run_dirs_for_cache(
        prop_dir: Path | None,
        run_int: int | None,
        loaded_data_type: str,
        run_path: Path | None = None,
    ) -> list[Path]:
        dirs: list[Path] = []
        if run_path is not None:
            dirs.append(run_path)
            seen_real: set[str] = set()
            try:
                seen_real.add(os.path.realpath(run_path))
            except OSError:
                pass
            for cand_proc in (Path(os.path.abspath(run_path)), Path(os.path.realpath(run_path))):
                try:
                    if cand_proc.parent.name == "proc":
                        sib_raw = cand_proc.parent.parent / "raw" / cand_proc.name
                        if sib_raw.is_dir():
                            real_sib = os.path.realpath(sib_raw)
                            if real_sib not in seen_real:
                                seen_real.add(real_sib)
                                dirs.append(sib_raw)
                except OSError:
                    pass
            return dirs
        if prop_dir is not None and run_int is not None:
            rname = f"r{int(run_int):04d}"
            subs = ("raw",) if loaded_data_type == "raw" else ("proc", "raw")
            for sub in subs:
                cand = prop_dir / sub / rname
                if cand.is_dir():
                    dirs.append(cand)
        return dirs

    def _is_run_cached(self, run_obj: Any) -> bool:
        if run_obj is None:
            return False
        return any(entry.run_obj is run_obj for entry in self._run_cache.values())

    def _close_if_uncached(self, run_obj: Any) -> None:
        if run_obj is not None and not self._is_run_cached(run_obj):
            _close_run_obj(run_obj)

    def _bind_run_entry(self, entry: _RunCacheEntry | None) -> None:
        self._active_run_entry = entry
        self._dark_miss_token = None
        if entry is not None:
            if entry.key in self._refreshed_run_keys:
                entry.bypass_disk_read = True
            self._dark_cache = entry.dark_cache
            self._average_cache = entry.average_cache
            self._shot_check_cache = entry.shot_check_cache
            self._frame_cache = entry.frame_cache
            self._frame_index_cache = entry.frame_index_cache
            self._first_shot_tid_cache = entry.first_shot_tid_cache
            self._probed_dark_planes = entry.probed_dark_planes
        else:
            self._dark_cache = OrderedDict()
            self._average_cache = OrderedDict()
            self._shot_check_cache = {}
            self._frame_cache = OrderedDict()
            self._frame_index_cache = {}
            self._first_shot_tid_cache = {}
            self._probed_dark_planes = OrderedDict()

    def _pin_run_obj(self, obj: Any) -> None:
        if obj is not None:
            oid = id(obj)
            self._transient_pins[oid] = self._transient_pins.get(oid, 0) + 1

    def _unpin_run_obj(self, obj: Any) -> None:
        if obj is not None:
            oid = id(obj)
            cnt = self._transient_pins.get(oid, 0)
            if cnt <= 1:
                self._transient_pins.pop(oid, None)
            else:
                self._transient_pins[oid] = cnt - 1

    def _pinned_run_obj_ids(self, extra: set[int] | None = None) -> set[int]:
        pinned = set(extra or ())
        pinned.update(self._transient_pins.keys())
        if self.run_obj is not None:
            pinned.add(id(self.run_obj))
        if self._active_run_entry is not None and self._active_run_entry.run_obj is not None:
            pinned.add(id(self._active_run_entry.run_obj))
        return pinned

    def _live_run_objs(self) -> list[Any]:
        seen: set[int] = set()
        out: list[Any] = []
        candidates: list[Any] = [self.run_obj]
        candidates.extend(c.get("run_obj") for c in self.config_states.values())
        candidates.extend(e.run_obj for e in self._run_cache.values())
        for obj in candidates:
            if obj is not None and id(obj) not in seen:
                seen.add(id(obj))
                out.append(obj)
        return out

    @staticmethod
    def _make_prop_loader(
        prop_int: int,
        run_int: int,
        data_type: str,
        prop_dir: Path | None,
        root: str | None,
        *,
        fast_raw: bool = False,
        bypass_file_registry: bool = False,
        extra_run_objs_getter: Callable[[], list[Any]] | None = None,
    ) -> Callable[[], Any]:
        eff_dtype = "raw" if fast_raw else data_type

        def _load() -> Any:
            return _open_extra_data_run(
                prop_int,
                run_int,
                eff_dtype,
                prop_dir,
                root=root,
                bypass_file_registry=bypass_file_registry,
                extra_run_objs=(
                    extra_run_objs_getter() if extra_run_objs_getter is not None else None
                ),
            )

        return _load

    @staticmethod
    def _make_path_loader(
        run_path: Path,
        data_type: str,
        root: str | None,
        *,
        bypass_file_registry: bool = False,
        run_dirs: list[Path] | None = None,
        extra_run_objs_getter: Callable[[], list[Any]] | None = None,
    ) -> Callable[[], Any]:
        def _load() -> Any:
            with _bypass_extra_data_file_registry(
                run_dirs if run_dirs is not None else [run_path],
                enabled=bypass_file_registry,
                extra_run_objs=(
                    extra_run_objs_getter() if extra_run_objs_getter is not None else None
                ),
            ):
                obj = _open_run_directory(
                    str(run_path), use_voview=not bypass_file_registry
                )
                abs_parent = Path(os.path.abspath(run_path)).parent.name
                real_parent = Path(os.path.realpath(run_path)).parent.name
                if data_type == "proc" or abs_parent == "proc" or real_parent == "proc":
                    obj = _attach_sibling_raw_pp_controls(
                        obj,
                        proc_path=run_path,
                        root=root,
                        use_voview=not bypass_file_registry,
                    )
                return obj

        return _load

    @staticmethod
    def _canonical_run_dirs(run_dirs: list[Path]) -> list[str]:
        out: list[str] = []
        for d in run_dirs:
            try:
                out.append(os.path.realpath(d))
            except OSError:
                out.append(str(d))
        return out

    def _lookup_cached_run(
        self,
        key: tuple[Any, ...] | None,
        run_dirs: list[Path],
        *,
        pin_run_objs: set[int] | None = None,
        lazy_loader: Callable[[], Any] | None = None,
    ) -> _RunCacheEntry | None:
        if key is None:
            return None
        entry = self._run_cache.get(key)
        cur_gens = tuple(self._effective_refresh_gens(run_dirs)) if run_dirs else ()
        if entry is not None:
            now_mono = time.monotonic()
            check_dirs = run_dirs if run_dirs else entry.run_dirs
            if check_dirs is not run_dirs:
                cur_gens = tuple(self._effective_refresh_gens(check_dirs))
            dirs_match = self._canonical_run_dirs(check_dirs) == self._canonical_run_dirs(
                entry.run_dirs
            )
            cur_dir_mtimes = _dir_mtimes(check_dirs) if check_dirs else ()
            is_settled_fresh = (
                dirs_match
                and cur_gens == entry.refresh_gens
                and cur_dir_mtimes == entry.dir_mtimes
                and entry.snapshot is not None
                and (time.time() - entry.snapshot[2]) > _RUN_SETTLED_AGE_SEC
                and (now_mono - entry.snapshot_checked_at) < _RUN_SETTLED_RECHECK_SEC
            )
            if not is_settled_fresh:
                cur_snap = _combined_run_snapshot(check_dirs) if check_dirs else None
                if (
                    not dirs_match
                    or cur_snap != entry.snapshot
                    or cur_gens != entry.refresh_gens
                ):
                    self._run_cache.pop(key, None)
                    pinned = self._pinned_run_obj_ids(pin_run_objs)
                    if id(entry.run_obj) not in pinned:
                        _close_run_obj(entry.run_obj)
                    entry = None
                else:
                    entry.dir_mtimes = cur_dir_mtimes
                    entry.snapshot_checked_at = now_mono
            if entry is not None:
                self._run_cache.move_to_end(key)
                return entry

        # Tier 2: check persistent rolling disk cache for run metadata so refreshes,
        # restarts, and cross-node sessions can serve cached runs without calling
        # `extra_data.open_run()` until an uncached HDF5 frame is actually requested.
        if lazy_loader is not None and run_dirs and key not in self._refreshed_run_keys:
            cur_snap = _combined_run_snapshot(run_dirs)
            if cur_snap is not None:
                disk_meta = self._disk_get_json(
                    "run_meta",
                    self._run_meta_disk_key(key, run_dirs, cur_snap, gens=cur_gens),
                    shareable=True,
                    run_dirs=run_dirs,
                    check_active_refresh=False,
                )
                if (
                    isinstance(disk_meta, dict)
                    and disk_meta.get("v") == 2
                    and isinstance(disk_meta.get("active_sources"), list)
                ):
                    return _RunCacheEntry(
                        key=key,
                        run_obj=_LazyRunCollection(lazy_loader),
                        run_dirs=run_dirs,
                        snapshot=cur_snap,
                        active_sources=disk_meta["active_sources"],
                        empty_sources=disk_meta.get("empty_sources") or [],
                        pp_priority=disk_meta.get("pp_priority") or [],
                        pp_other=disk_meta.get("pp_other") or [],
                        persisted_meta=True,
                        sources_complete=bool(disk_meta.get("sources_complete", True)),
                        pp_complete=bool(
                            disk_meta.get(
                                "pp_complete",
                                disk_meta.get("sources_complete", True),
                            )
                        ),
                        refresh_gens=cur_gens,
                    )
        return None

    def _store_cached_run(
        self,
        entry: _RunCacheEntry,
        *,
        pin_run_objs: set[int] | None = None,
    ) -> _RunCacheEntry:
        if entry.key in self._refreshed_run_keys:
            entry.bypass_disk_read = True
        prev = self._run_cache.pop(entry.key, None)
        pinned = self._pinned_run_obj_ids(pin_run_objs)
        if (
            prev is not None
            and prev.run_obj is not entry.run_obj
            and id(prev.run_obj) not in pinned
        ):
            _close_run_obj(prev.run_obj)
        self._run_cache[entry.key] = entry
        self._run_cache.move_to_end(entry.key)
        if entry.snapshot is not None and not entry.persisted_meta:
            def _mark_persisted(ok: bool, _entry: _RunCacheEntry = entry) -> None:
                if ok:
                    _entry.persisted_meta = True

            self._disk_put_json(
                "run_meta",
                self._run_meta_disk_key(
                    entry.key,
                    entry.run_dirs,
                    entry.snapshot,
                    gens=entry.refresh_gens,
                ),
                {
                    "v": 2,
                    "active_sources": entry.active_sources,
                    "empty_sources": entry.empty_sources,
                    "pp_priority": entry.pp_priority,
                    "pp_other": entry.pp_other,
                    "sources_complete": entry.sources_complete,
                    "pp_complete": entry.pp_complete,
                },
                shareable=True,
                run_dirs=entry.run_dirs,
                on_complete=_mark_persisted,
            )
        pinned.add(id(entry.run_obj))
        self._enforce_cache_budgets(pin_run_objs=pinned)
        return entry

    def _effective_refresh_gens(self, run_dirs: list[Path]) -> list[str]:
        gens: list[str] = []
        shared = self._resolve_shared_cache(run_dirs=run_dirs) if run_dirs else None
        for canon in self._canonical_run_dirs(run_dirs):
            best = self._refresh_gens.get(canon)
            if self._pending_refresh_gen is not None and (
                best is None or self._pending_refresh_gen[0] > best[0]
            ):
                best = self._pending_refresh_gen
            else:
                for cache_obj in (self._disk_cache, shared):
                    if cache_obj is None:
                        continue
                    try:
                        rec = cache_obj.get_json("refresh_gen", ["dir", canon])
                    except Exception:
                        rec = None
                    if (
                        isinstance(rec, dict)
                        and isinstance(rec.get("ts_ns"), int)
                        and isinstance(rec.get("gen"), str)
                        and rec["gen"]
                    ):
                        cand = (int(rec["ts_ns"]), str(rec["gen"]))
                        if best is None or cand[0] > best[0]:
                            best = cand
                if best is not None and self._pending_refresh_gen is None:
                    self._refresh_gens[canon] = best
            gens.append(best[1] if best is not None else "")
        return gens if any(gens) else []

    def _run_meta_disk_key(
        self,
        key: tuple[Any, ...],
        run_dirs: list[Path],
        snapshot: tuple[Any, ...],
        *,
        gens: tuple[str, ...] | list[str] | None = None,
    ) -> list[Any]:
        base: list[Any] = [list(key), self._canonical_run_dirs(run_dirs), list(snapshot)]
        eff_gens = (
            list(gens)
            if gens is not None
            else self._effective_refresh_gens(run_dirs)
        )
        if any(eff_gens):
            base.append(eff_gens)
        return base

    def _commit_force_refresh(
        self,
        run_entry: _RunCacheEntry | None,
        *,
        proposal: int | None,
        run_number: int | None,
        run_dir: Path | None,
        proposal_dir: Path | None = None,
        keep_entries: list[_RunCacheEntry] | None = None,
        refresh_gen: tuple[int, str] | None = None,
    ) -> None:
        self._close_all_companions(total_budget=0.35)
        all_entries: list[_RunCacheEntry] = (
            ([run_entry] if run_entry is not None else []) + list(keep_entries or ())
        )
        for e in all_entries:
            e.bypass_disk_read = True
        keep_keys = {e.key for e in all_entries}
        keep_obj_ids = {id(e.run_obj) for e in all_entries}

        sibling_keys: set[tuple[Any, ...]] = set(keep_keys)
        if proposal is not None and run_number is not None:
            for dt_cand in ("all", "raw", "proc"):
                k_cand = self._make_run_cache_key(int(proposal), int(run_number), dt_cand)
                if k_cand is not None:
                    sibling_keys.add(k_cand)
        if run_dir is not None:
            for dt_cand in ("all", "raw", "proc"):
                k_cand = self._make_run_cache_key(None, None, dt_cand, run_path=run_dir)
                if k_cand is not None:
                    sibling_keys.add(k_cand)
        if proposal_dir is not None and run_number is not None:
            for side in ("raw", "proc"):
                side_dir = proposal_dir / side / f"r{int(run_number):04d}"
                for dt_cand in ("all", "raw", "proc"):
                    k_cand = self._make_run_cache_key(None, None, dt_cand, run_path=side_dir)
                    if k_cand is not None:
                        sibling_keys.add(k_cand)

        affected_dirs: dict[str, Path] = {}
        dir_candidates: list[Path] = []
        if run_dir is not None:
            dir_candidates.append(run_dir)
        for e in all_entries:
            dir_candidates.extend(e.run_dirs)
        if proposal_dir is not None and run_number is not None:
            for side in ("raw", "proc"):
                dir_candidates.append(proposal_dir / side / f"r{int(run_number):04d}")
        for d in dir_candidates:
            try:
                canon = os.path.realpath(d)
            except OSError:
                canon = str(d)
            affected_dirs.setdefault(canon, d)

        gen_pair = refresh_gen or (time.time_ns(), secrets.token_hex(8))
        for canon, dir_path in affected_dirs.items():
            prev_g = self._refresh_gens.get(canon)
            eff_g = prev_g if (prev_g is not None and prev_g[0] > gen_pair[0]) else gen_pair
            self._refresh_gens[canon] = eff_g
            self._disk_put_json(
                "refresh_gen",
                ["dir", canon],
                {"ts_ns": int(eff_g[0]), "gen": str(eff_g[1])},
                shareable=True,
                run_dirs=[dir_path],
            )

        self._refreshed_run_keys.update(sibling_keys)
        pinned_refresh = self._pinned_run_obj_ids(keep_obj_ids)
        for k_ev in sibling_keys - keep_keys:
            ev_entry = self._run_cache.pop(k_ev, None)
            if ev_entry is not None and id(ev_entry.run_obj) not in pinned_refresh:
                _close_run_obj(ev_entry.run_obj)
        for e in all_entries:
            e_gens = [
                str(self._refresh_gens[c][1]) if c in self._refresh_gens else ""
                for c in self._canonical_run_dirs(e.run_dirs)
            ]
            e.refresh_gens = tuple(e_gens) if any(e_gens) else ()
            e.persisted_meta = False
            self._store_cached_run(e, pin_run_objs=keep_obj_ids)

    def _all_disk_caches(self) -> list[_RollingDiskCache]:
        seen: set[int] = set()
        out: list[_RollingDiskCache] = []
        for c in (
            self._disk_cache,
            self._shared_cache,
            *self._shared_caches_by_dir.values(),
        ):
            if c is not None and id(c) not in seen:
                seen.add(id(c))
                out.append(c)
        return out

    def _total_cache_memory_bytes(self) -> int:
        seen: set[int] = set()
        total = 0
        for entry in self._run_cache.values():
            seen.add(id(entry))
            total += entry.memory_bytes()
        if self._active_run_entry is not None and id(self._active_run_entry) not in seen:
            total += self._active_run_entry.memory_bytes()
        for dc in self._all_disk_caches():
            total += dc.pending_bytes()
        return total

    def _enforce_cache_budgets(
        self, *, pin_run_objs: set[int] | None = None
    ) -> None:
        pinned = self._pinned_run_obj_ids(pin_run_objs)

        # 1) Evict least-recently-used run objects beyond `_run_cache_max`.
        while len(self._run_cache) > self._run_cache_max:
            evict_key = next(
                (
                    k
                    for k, e in self._run_cache.items()
                    if id(e.run_obj) not in pinned
                ),
                None,
            )
            if evict_key is None:
                break
            evicted = self._run_cache.pop(evict_key)
            _close_run_obj(evicted.run_obj)

        # 2) Evict oldest cached numpy arrays when total RAM exceeds `_cache_max_bytes`.
        # Prefer evicting raw frames from non-active runs before darks/averages (which
        # are much slower to recompute from GPFS).
        total = self._total_cache_memory_bytes()
        if total <= self._cache_max_bytes:
            return
        non_active = [
            e for e in self._run_cache.values() if id(e.run_obj) not in pinned
        ]
        active_list = [
            e for e in self._run_cache.values() if id(e.run_obj) in pinned
        ]
        if (
            self._active_run_entry is not None
            and self._active_run_entry not in active_list
        ):
            active_list.append(self._active_run_entry)

        for entries, attr in (
            (non_active, "probed_dark_planes"),
            (non_active, "frame_cache"),
            (non_active, "dark_cache"),
            (non_active, "average_cache"),
            (active_list, "probed_dark_planes"),
            (active_list, "frame_cache"),
            (active_list, "dark_cache"),
            (active_list, "average_cache"),
        ):
            for entry in entries:
                cache_dict = getattr(entry, attr)
                while cache_dict and total > self._cache_max_bytes:
                    if (
                        attr != "probed_dark_planes"
                        and entry is self._active_run_entry
                        and len(cache_dict) <= 1
                    ):
                        break
                    _, val = cache_dict.popitem(last=False)
                    arr = val if attr == "probed_dark_planes" else val[0]
                    total -= int(arr.nbytes)
                if total <= self._cache_max_bytes:
                    return

    def _resolve_shared_cache(
        self, run_dirs: list[Path] | None = None
    ) -> _RollingDiskCache | None:
        if self._shared_cache is not None:
            return self._shared_cache
        if (
            os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE") == "0"
            or os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE") == "0"
            or _SHARED_DISK_CACHE_MAX_BYTES <= 0
        ):
            return None
        candidates: list[Path] = []
        dirs_to_check = run_dirs
        if dirs_to_check is None and self._active_run_entry is not None:
            dirs_to_check = self._active_run_entry.run_dirs
        if dirs_to_check:
            for rd in dirs_to_check:
                # Standard EuXFEL layout: <prop_dir>/{raw,proc}/rXXXX
                if rd.parent.name in ("raw", "proc") and rd.parent.parent != rd.parent:
                    p = rd.parent.parent
                    if p not in candidates:
                        candidates.append(p)
        if not candidates and self.proposal is not None:
            prop_int = int(self.proposal)
            if prop_int not in self._prop_dir_cache:
                self._prop_dir_cache[prop_int] = _find_proposal_dir(prop_int)
            found = self._prop_dir_cache[prop_int]
            if found is not None:
                candidates.append(found)
        for prop_dir in candidates:
            shared_parent = prop_dir / "usr" / "Shared"
            try:
                if not shared_parent.is_dir() or _is_archived_path(shared_parent):
                    continue
                if self._root and not _validate_within_root(shared_parent, self._root):
                    continue
                if not os.access(shared_parent, os.R_OK | os.X_OK):
                    continue
                cache_path = shared_parent / "dioptas-cache"
                cache_key = str(cache_path)
                cached = self._shared_caches_by_dir.get(cache_key)
                if cached is None:
                    cached = _RollingDiskCache(cache_dir=cache_path, shared=True)
                    self._shared_caches_by_dir[cache_key] = cached
                if cached.dir is not None and cached.max_bytes > 0:
                    return cached
            except OSError:
                continue
        return None

    def _disk_get_json(
        self,
        kind: str,
        key_parts: Any,
        *,
        shareable: bool = False,
        run_dirs: list[Path] | None = None,
        check_active_refresh: bool = True,
    ) -> dict[str, Any] | None:
        if self._bypass_disk_read or (
            check_active_refresh
            and self._active_run_entry is not None
            and getattr(self._active_run_entry, "bypass_disk_read", False)
        ):
            return None
        hit = self._disk_cache.get_json(kind, key_parts)
        if hit is not None:
            return hit
        if shareable:
            shared = self._resolve_shared_cache(run_dirs=run_dirs)
            if shared is not None:
                s_hit = shared.get_json(kind, key_parts)
                if s_hit is not None:
                    return s_hit
                # A failed shared write enqueues its personal fallback before
                # waking shared.get_json(), so re-check personal cache once.
                return self._disk_cache.get_json(kind, key_parts)
        return None

    def _flush_staged_disk_writes(
        self, staged: list[tuple[str, tuple[Any, ...], dict[str, Any]]]
    ) -> None:
        for op_kind, args, kwargs in staged:
            if op_kind == "json":
                self._disk_put_json(*args, **kwargs)
            elif op_kind == "array":
                self._disk_put_array(*args, **kwargs)

    def _effective_staged_run_dirs(
        self, run_dirs: list[Path] | None
    ) -> list[Path] | None:
        if run_dirs is not None:
            return list(run_dirs)
        if self._active_run_entry is not None and self._active_run_entry.run_dirs:
            return list(self._active_run_entry.run_dirs)
        if self.run_dir is not None:
            return [self.run_dir]
        return None

    def _disk_put_json(
        self,
        kind: str,
        key_parts: Any,
        payload: dict[str, Any],
        *,
        shareable: bool = False,
        run_dirs: list[Path] | None = None,
        on_complete: Callable[[bool], None] | None = None,
    ) -> None:
        if self._staged_disk_writes is not None:
            self._staged_disk_writes.append(
                (
                    "json",
                    (kind, key_parts, payload),
                    {
                        "shareable": shareable,
                        "run_dirs": self._effective_staged_run_dirs(run_dirs),
                        "on_complete": on_complete,
                    },
                )
            )
            return
        if shareable:
            shared = self._resolve_shared_cache(run_dirs=run_dirs)
            if shared is not None:
                def _on_shared_done(ok: bool) -> None:
                    if ok:
                        if on_complete is not None:
                            on_complete(True)
                    else:
                        fb_ok = self._disk_cache.put_json(
                            kind, key_parts, payload, on_complete=on_complete
                        )
                        if not fb_ok and on_complete is not None:
                            on_complete(False)

                if shared.put_json(kind, key_parts, payload, on_complete=_on_shared_done):
                    return
        fb_ok = self._disk_cache.put_json(kind, key_parts, payload, on_complete=on_complete)
        if not fb_ok and on_complete is not None:
            on_complete(False)

    def _disk_get_array(
        self,
        kind: str,
        key_parts: Any,
        *,
        shareable: bool = False,
        run_dirs: list[Path] | None = None,
        check_active_refresh: bool = True,
    ) -> tuple[np.ndarray, dict[str, Any]] | None:
        if self._bypass_disk_read or (
            check_active_refresh
            and self._active_run_entry is not None
            and getattr(self._active_run_entry, "bypass_disk_read", False)
        ):
            return None
        hit = self._disk_cache.get_array(kind, key_parts)
        if hit is not None:
            return hit
        if shareable:
            shared = self._resolve_shared_cache(run_dirs=run_dirs)
            if shared is not None:
                s_hit = shared.get_array(kind, key_parts)
                if s_hit is not None:
                    return s_hit
                return self._disk_cache.get_array(kind, key_parts)
        return None

    def _disk_put_array(
        self,
        kind: str,
        key_parts: Any,
        arr: np.ndarray,
        meta: dict[str, Any],
        *,
        shareable: bool = False,
        run_dirs: list[Path] | None = None,
        on_complete: Callable[[bool], None] | None = None,
    ) -> None:
        if self._staged_disk_writes is not None:
            self._staged_disk_writes.append(
                (
                    "array",
                    (kind, key_parts, arr, meta),
                    {
                        "shareable": shareable,
                        "run_dirs": self._effective_staged_run_dirs(run_dirs),
                        "on_complete": on_complete,
                    },
                )
            )
            return
        if shareable:
            shared = self._resolve_shared_cache(run_dirs=run_dirs)
            if shared is not None:
                def _on_shared_done(ok: bool) -> None:
                    if ok:
                        if on_complete is not None:
                            on_complete(True)
                    else:
                        fb_ok = self._disk_cache.put_array(
                            kind, key_parts, arr, meta, on_complete=on_complete
                        )
                        if not fb_ok and on_complete is not None:
                            on_complete(False)

                if shared.put_array(kind, key_parts, arr, meta, on_complete=_on_shared_done):
                    return
        fb_ok = self._disk_cache.put_array(kind, key_parts, arr, meta, on_complete=on_complete)
        if not fb_ok and on_complete is not None:
            on_complete(False)

    def _disk_cache_scope(self) -> list[Any] | None:
        entry = self._active_run_entry
        if entry is None or entry.snapshot is None:
            return None
        if self._pending_refresh_gen is not None:
            gens: tuple[str, ...] = tuple(
                self._pending_refresh_gen[1] for _ in entry.run_dirs
            )
        else:
            gens = tuple(getattr(entry, "refresh_gens", ()))
        return self._run_meta_disk_key(entry.key, entry.run_dirs, entry.snapshot, gens=gens)

    def _cache_stats(self, *, hit: bool | None = None) -> dict[str, Any]:
        mem_mb = round(self._total_cache_memory_bytes() / (1024 * 1024), 1)
        disk_enabled = self._disk_cache.dir is not None and self._disk_cache.max_bytes > 0
        disk_mb = (
            round(self._disk_cache.total_bytes() / (1024 * 1024), 1)
            if disk_enabled
            else 0.0
        )
        return {
            "cachedRuns": len(self._run_cache),
            "maxRuns": self._run_cache_max,
            "memoryMb": mem_mb,
            "maxMemoryMb": round(self._cache_max_bytes / (1024 * 1024)),
            "diskMb": disk_mb,
            "maxDiskMb": (
                round(self._disk_cache.max_bytes / (1024 * 1024))
                if disk_enabled
                else 0
            ),
            "diskKind": self._disk_cache.kind if disk_enabled else None,
            "hit": self._last_cache_hit if hit is None else bool(hit),
        }

    def _close_all_companions(self, *, total_budget: float = 0.35) -> None:
        workers = list(self._companion_workers.values())
        self._companion_workers.clear()
        _close_companions_parallel(workers, total_budget=total_budget)

    def _retire_companion_worker(self, cfg_idx: int) -> None:
        cw = self._companion_workers.pop(cfg_idx, None)
        if cw is not None:
            _close_companions_parallel([cw], total_budget=0.25)

    def _build_companion_state_meta(self) -> dict[str, Any]:
        return {
            "selectedSource": self.selected_source,
            "lockedLabel": self.locked_label,
            "lockedCalibrated": bool(self.locked_calibrated),
            "runDir": str(self.run_dir) if self.run_dir else None,
            "data": self.data_type,
            "pulseMode": self.pulse_mode,
            "pulsePicker": dict(self.pp_config),
            "autoDark": dict(self.auto_dark),
            "frameCount": len(self.frame_entries),
            "proposal": self.proposal,
            "runNumber": self.run_number,
        }

    def _apply_companion_state_from_reply(
        self, cfg_idx: int, reply: dict[str, Any], fallback_cfg: dict[str, Any]
    ) -> None:
        meta = reply.get("euxfel") or {}
        cstate = reply.get("companionState") or {}
        src = str(
            cstate.get("selectedSource")
            or reply.get("selectedSource")
            or meta.get("selectedSource")
            or fallback_cfg.get("selected_source")
            or ""
        )
        self._browse_run_cursor.pop(cfg_idx, None)
        self._browse_shot_cursor.pop(cfg_idx, None)
        self.config_states[cfg_idx] = {
            "selected_source": src,
            "detector_lock": bool(fallback_cfg.get("detector_lock", True)),
            "locked_label": str(
                cstate.get("lockedLabel")
                or meta.get("lockedLabel")
                or fallback_cfg.get("locked_label")
                or src
            ),
            "locked_calibrated": bool(
                cstate["lockedCalibrated"]
                if "lockedCalibrated" in cstate
                else fallback_cfg.get("locked_calibrated", False)
            ),
            "auto_dark": dict(
                cstate.get("autoDark")
                or fallback_cfg.get("auto_dark")
                or {"enabled": False, "frames": 10}
            ),
            "pulse_mode": str(
                cstate.get("pulseMode")
                or meta.get("pulseMode")
                or fallback_cfg.get("pulse_mode")
                or "step"
            ),
            "average_run": False,
            "pp_config": dict(
                cstate.get("pulsePicker")
                or meta.get("pulsePicker")
                or fallback_cfg.get("pp_config")
                or {}
            ),
            "current_frame": int(reply.get("frame") or 0),
            "proposal": cstate.get("proposal") if "proposal" in cstate else self.proposal,
            "run_number": cstate.get("runNumber") if "runNumber" in cstate else self.run_number,
            "data_type": str(
                cstate.get("data")
                or meta.get("data")
                or fallback_cfg.get("data_type")
                or self.data_type
            ),
            "run_dir": cstate.get("runDir") or fallback_cfg.get("run_dir"),
            "opened_by_path": bool(
                meta.get(
                    "openedByPath",
                    fallback_cfg.get("opened_by_path", self.opened_by_path),
                )
            ),
        }

    def clear_cache(self) -> dict[str, Any]:
        # Close companion workers BEFORE clearing the shared disk cache so no
        # companion RAM cache or background disk writer survives clear_cache().
        self._close_all_companions(total_budget=0.35)
        pinned = self._pinned_run_obj_ids()
        for key in list(self._run_cache.keys()):
            entry = self._run_cache.get(key)
            if entry is None:
                continue
            if id(entry.run_obj) in pinned:
                entry.clear_arrays()
                entry.persisted_meta = False
                entry.snapshot_checked_at = 0.0
                continue
            self._run_cache.pop(key, None)
            _close_run_obj(entry.run_obj)
        if self._active_run_entry is not None:
            self._active_run_entry.clear_arrays()
            self._active_run_entry.persisted_meta = False
            self._active_run_entry.snapshot_checked_at = 0.0
        else:
            self._dark_cache.clear()
            self._average_cache.clear()
            self._shot_check_cache.clear()
            self._frame_cache.clear()
            self._frame_index_cache.clear()
            self._first_shot_tid_cache.clear()
            self._probed_dark_planes.clear()
        self._disk_cache.clear()
        self._sibling_runs_cache = None
        self._inspect_cache = None
        _RUN_DIR_SCAN_CACHE.clear()
        self._last_cache_hit = False
        return {"ok": True, "cache": self._cache_stats(hit=False)}

    def _get_companion_worker(self, cfg_idx: int) -> Any | None:
        factory = self._companion_worker_factory
        if factory is None and (
            os.environ.get("DIOPTAS_EUXFEL_IS_COMPANION_WORKER") == "1"
            or os.environ.get("DIOPTAS_EUXFEL_PARALLEL_COMPANIONS") == "0"
            or getattr(extra_data, "__version__", "") == "test"
        ):
            return None
        existing = self._companion_workers.get(cfg_idx)
        if existing is not None and existing.is_alive():
            if hasattr(existing, "is_busy") and existing.is_busy():
                return None
            return existing
        if existing is not None:
            self._retire_companion_worker(cfg_idx)
        if len(self._companion_workers) >= 3:
            # Evict an idle worker belonging to the now-active config if present.
            if self.active_config in self._companion_workers:
                self._retire_companion_worker(self.active_config)
            else:
                return None
        extra_env: dict[str, str] = {}
        if self._disk_cache.dir is not None:
            extra_env["DIOPTAS_EUXFEL_DISK_CACHE_DIR"] = str(self._disk_cache.dir)
        worker = factory(extra_env) if factory is not None else _CompanionWorker(extra_env=extra_env)
        self._companion_workers[cfg_idx] = worker
        return worker

    def _sync_companion_configs(
        self,
        target_tid: int,
        target_shot: int | None,
        fallback_frame: int,
        *,
        require_same_run: bool,
        target_pulse: int | None = None,
        no_write_npy: bool = False,
        preflight_futures: dict[int, tuple[Future[dict[str, Any]], dict[str, Any]]] | None = None,
        defer_alt_entries: list[_RunCacheEntry] | None = None,
    ) -> tuple[list[dict[str, Any]], list[str]]:
        self._save_active_config()
        other_indices = [
            idx
            for idx in sorted(self.config_states.keys())
            if idx != self.active_config and idx not in self._suspended_configs
        ]
        if not other_indices or not self.run_obj:
            return [], []

        saved_active = {
            "run_obj": self.run_obj,
            "_active_run_entry": self._active_run_entry,
            "data_type": self.data_type,
            "_loaded_data_type": self._loaded_data_type,
            "opened_by_path": self.opened_by_path,
            "sources": self.sources,
            "empty_sources": self.empty_sources,
            "pp_channels": self.pp_channels,
            "selected_source": self.selected_source,
            "detector_lock": self.detector_lock,
            "locked_label": self.locked_label,
            "locked_calibrated": self.locked_calibrated,
            "auto_dark": dict(self.auto_dark),
            "pulse_mode": self.pulse_mode,
            "average_run": self.average_run,
            "pp_config": dict(self.pp_config),
            "frame_entries": list(self.frame_entries),
            "total_shots": self.total_shots,
            "pp_no_shots": self.pp_no_shots,
            "shot_checks_by_tid": dict(self.shot_checks_by_tid),
            "current_frame": self.current_frame,
            "_dark_cache": self._dark_cache,
            "_average_cache": self._average_cache,
            "_shot_check_cache": self._shot_check_cache,
            "_frame_cache": self._frame_cache,
            "_frame_index_cache": self._frame_index_cache,
            "_first_shot_tid_cache": self._first_shot_tid_cache,
            "_probed_dark_planes": self._probed_dark_planes,
        }
        base_run_obj = self.run_obj
        base_entry = self._active_run_entry
        base_data_type = self.data_type
        base_loaded_data_type = self._loaded_data_type
        base_sources = self.sources
        base_empty_sources = self.empty_sources
        base_pp_channels = self.pp_channels
        real_active = [
            s for s in base_sources if not s.get("lazyProc") and not s.get("lazyOther")
        ]
        companions: list[dict[str, Any]] = []
        warnings: list[str] = []
        cur_run_dir = str(self.run_dir) if self.run_dir else None
        # Lazily opened alternate data_type runs (e.g. proc when active config is raw-only),
        # backed by the unified LRU `_run_cache` so companion runs & their dark/avg/frame
        # caches persist across both frame stepping and run switches.
        alt_missing: set[str] = set()
        fresh_alt_by_dtype: dict[str, _RunCacheEntry] = {}
        pinned_objs: set[int] = {id(base_run_obj)}
        self._pin_run_obj(base_run_obj)

        def _get_alt_run(
            alt_dtype: str,
            *,
            required_source: str = "",
            pp_channel: str = "",
        ) -> _RunCacheEntry | None:
            if alt_dtype in alt_missing:
                return None
            if alt_dtype in fresh_alt_by_dtype:
                return fresh_alt_by_dtype[alt_dtype]
            if self.proposal is None or self.run_number is None:
                alt_missing.add(alt_dtype)
                return None
            prop_int = int(self.proposal)
            run_int = int(self.run_number)
            key = self._make_run_cache_key(prop_int, run_int, alt_dtype)
            run_dirs = self._run_dirs_for_cache(self.proposal_dir, run_int, alt_dtype)
            pre_open_gens = tuple(self._effective_refresh_gens(run_dirs))
            alt_has_refresh = bool(pre_open_gens)
            cached = (
                None
                if self._bypass_disk_read
                else self._lookup_cached_run(
                    key,
                    run_dirs,
                    pin_run_objs=pinned_objs,
                    lazy_loader=self._make_prop_loader(
                        prop_int,
                        run_int,
                        alt_dtype,
                        self.proposal_dir,
                        self._root,
                        bypass_file_registry=alt_has_refresh,
                        extra_run_objs_getter=self._live_run_objs,
                    ),
                )
            )
            if cached is not None:
                s_ok, p_ok = self._cached_entry_satisfies_request(
                    cached,
                    force_full_discover=False,
                    requested_source=required_source,
                    detector_lock=True,
                    companion_sources=[],
                    pp_enabled=bool(pp_channel),
                    requested_pp_channel=pp_channel,
                    companion_pp_channels=[],
                )
                if not s_ok or not p_ok:
                    u_act, u_emp, u_pp_p, u_pp_o, u_sc, u_pc = _discover_sources_from_run(
                        cached.run_obj,
                        data_type=alt_dtype,
                        include_pp=True,
                        xrd_only=False,
                        return_completeness=True,
                    )
                    cached.active_sources = [s for s in u_act if not s.get("lazyProc")]
                    cached.empty_sources = list(u_emp)
                    cached.pp_priority = list(u_pp_p)
                    cached.pp_other = list(u_pp_o)
                    cached.sources_complete = bool(u_sc)
                    cached.pp_complete = bool(u_pc)
                    cached.persisted_meta = False
                if key is not None and key not in self._run_cache:
                    self._store_cached_run(cached, pin_run_objs=pinned_objs)
                pinned_objs.add(id(cached.run_obj))
                return cached
            try:
                alt_obj = _open_extra_data_run(
                    prop_int,
                    run_int,
                    alt_dtype,
                    self.proposal_dir,
                    root=self._root,
                    bypass_file_registry=bool(
                        self._bypass_disk_read
                        or alt_has_refresh
                        or (key is not None and key in self._refreshed_run_keys)
                    ),
                    extra_run_objs=self._live_run_objs(),
                )
            except Exception:
                alt_missing.add(alt_dtype)
                return None
            try:
                alt_active, alt_empty, alt_pp_pri, alt_pp_oth = _discover_sources_from_run(
                    alt_obj, data_type=alt_dtype, include_pp=True
                )
                snap = _combined_run_snapshot(run_dirs) if run_dirs else None
                entry = _RunCacheEntry(
                    key=key if key is not None else ("alt", prop_int, run_int, alt_dtype),
                    run_obj=alt_obj,
                    run_dirs=run_dirs,
                    snapshot=snap,
                    active_sources=alt_active,
                    empty_sources=alt_empty,
                    pp_priority=alt_pp_pri,
                    pp_other=alt_pp_oth,
                    refresh_gens=pre_open_gens,
                )
                entry.bypass_disk_read = bool(
                    self._bypass_disk_read
                    or (key is not None and key in self._refreshed_run_keys)
                )
                fresh_alt_by_dtype[alt_dtype] = entry
                if defer_alt_entries is not None:
                    defer_alt_entries.append(entry)
                else:
                    self._store_cached_run(entry, pin_run_objs=pinned_objs)
                pinned_objs.add(id(alt_obj))
                return entry
            except Exception:
                _close_run_obj(alt_obj)
                alt_missing.add(alt_dtype)
                return None

        shared_deadline = time.monotonic() + 15.0
        try:
            for cfg_idx in other_indices:
                cfg = self.config_states.get(cfg_idx)
                if not cfg:
                    continue
                cfg_src = str(cfg.get("selected_source") or "")
                if not cfg_src:
                    continue
                if preflight_futures and cfg_idx in preflight_futures:
                    fut, pf_cfg = preflight_futures.pop(cfg_idx)
                    rem = max(0.05, shared_deadline - time.monotonic())
                    try:
                        pf_reply = fut.result(timeout=rem)
                    except Exception:
                        # Retire timed-out/failed companion so requests cannot pile up.
                        self._retire_companion_worker(cfg_idx)
                        pf_reply = {"ok": False}
                    if pf_reply.get("_protocolError"):
                        self._retire_companion_worker(cfg_idx)
                        pf_reply = {"ok": False}
                    if pf_reply.get("ok") and not no_write_npy:
                        pf_meta = pf_reply.get("euxfel") or {}
                        pf_cstate = pf_reply.get("companionState") or {}
                        pf_tid = int(pf_meta.get("trainId") or 0)
                        pf_pulse = pf_meta.get("pulseIndex")
                        pf_shot = pf_meta.get("shotIndex")
                        pf_frame = int(pf_reply.get("frame") or 0)
                        pf_total = int(pf_cstate.get("frameCount") or pf_reply.get("frames") or 0)
                        pf_src = str(
                            pf_cstate.get("selectedSource")
                            or pf_reply.get("selectedSource")
                            or pf_meta.get("selectedSource")
                            or ""
                        )
                        if pf_src == cfg_src:
                            # Fast 0-RTT accept only when train, pulse, and shot match
                            # exactly. Any offset (including flaky ±2 Varex trains or
                            # multi-pulse offsets) is verified by running the exact
                            # `_find_frame_for_train` matcher on the already-open worker.
                            exact_tid_match = (
                                target_tid > 0
                                and pf_tid == target_tid
                                and (
                                    target_pulse is None
                                    or pf_pulse is None
                                    or pf_pulse == target_pulse
                                )
                                and (
                                    target_shot is None
                                    or pf_shot is None
                                    or pf_shot == target_shot
                                )
                            )
                            exact_fallback_match = target_tid == 0 and pf_frame == min(
                                fallback_frame, max(0, pf_total - 1) if pf_total > 0 else fallback_frame
                            )
                            if exact_tid_match or exact_fallback_match:
                                pf_reply["configIndex"] = cfg_idx
                                companions.append(pf_reply)
                                self._apply_companion_state_from_reply(cfg_idx, pf_reply, pf_cfg)
                                continue
                            cw = self._companion_workers.get(cfg_idx)
                            if cw is not None and cw.is_alive():
                                rem2 = max(0.05, shared_deadline - time.monotonic())
                                match_req = {
                                    "op": "sync_match_frame",
                                    "targetTid": int(target_tid),
                                    "targetShot": target_shot,
                                    "fallbackFrame": int(fallback_frame),
                                    "targetPulse": target_pulse,
                                    "targetSource": str(saved_active["selected_source"] or ""),
                                    "preflightFrame": pf_frame,
                                }
                                try:
                                    m_fut = cw.start_request(match_req)
                                    m_reply = m_fut.result(timeout=rem2)
                                except Exception:
                                    self._retire_companion_worker(cfg_idx)
                                    m_reply = {"ok": False}
                                if m_reply.get("_protocolError"):
                                    self._retire_companion_worker(cfg_idx)
                                    m_reply = {"ok": False}
                                if m_reply.get("ok"):
                                    if m_reply.get("noMatch"):
                                        lbl = str(
                                            m_reply.get("lockedLabel")
                                            or pf_cstate.get("lockedLabel")
                                            or cfg_src
                                        )
                                        warnings.append(
                                            f"Config {cfg_idx + 1} ({lbl}): no match for train {target_tid}"
                                        )
                                        continue
                                    if m_reply.get("reusePreflight"):
                                        pf_reply["configIndex"] = cfg_idx
                                        companions.append(pf_reply)
                                        self._apply_companion_state_from_reply(cfg_idx, pf_reply, pf_cfg)
                                        continue
                                    m_reply["configIndex"] = cfg_idx
                                    companions.append(m_reply)
                                    self._apply_companion_state_from_reply(cfg_idx, m_reply, pf_cfg)
                                    continue
                if require_same_run:
                    same_prop_run = (
                        self.proposal is not None
                        and cfg.get("proposal") == self.proposal
                        and cfg.get("run_number") == self.run_number
                    )
                    same_dir = (
                        self.proposal is None
                        and cur_run_dir is not None
                        and cfg.get("run_dir") == cur_run_dir
                    )
                    if not (same_prop_run or same_dir):
                        continue

                use_run_obj = base_run_obj
                use_entry = base_entry
                use_sources = base_sources
                use_empty_sources = base_empty_sources
                use_pp_channels = base_pp_channels
                use_loaded_dtype = base_loaded_data_type
                use_cfg_dtype = base_data_type
                using_alt_run = False

                src_meta = next((s for s in real_active if s["dataset"] == cfg_src), None)
                if src_meta is None:
                    alt_dtype = self._alt_data_type_for_companion(cfg, base_loaded_data_type)
                    if alt_dtype:
                        cfg_pp = cfg.get("pp_config")
                        cfg_pp_ch = (
                            str(cfg_pp.get("channel") or "")
                            if isinstance(cfg_pp, dict) and cfg_pp.get("enabled")
                            else ""
                        )
                        alt_entry = _get_alt_run(
                            alt_dtype,
                            required_source=cfg_src,
                            pp_channel=cfg_pp_ch,
                        )
                        if alt_entry is not None:
                            alt_active = list(alt_entry.active_sources)
                            alt_empty = list(alt_entry.empty_sources)
                            alt_pp = alt_entry.pp_priority + alt_entry.pp_other[:120]
                            alt_real = [
                                s
                                for s in alt_active
                                if not s.get("lazyProc") and not s.get("lazyOther")
                            ]
                            alt_match = next(
                                (s for s in alt_real if s["dataset"] == cfg_src), None
                            )
                            if alt_match is not None:
                                src_meta = alt_match
                                use_run_obj = alt_entry.run_obj
                                use_entry = alt_entry
                                use_sources = alt_active
                                use_empty_sources = alt_empty
                                use_pp_channels = alt_pp
                                use_loaded_dtype = alt_dtype
                                use_cfg_dtype = alt_dtype
                                using_alt_run = True
                            elif any(s["dataset"] == cfg_src for s in alt_empty):
                                use_empty_sources = alt_empty

                if src_meta is None:
                    if not cfg.get("detector_lock", True) and real_active:
                        src_meta = real_active[0]
                    else:
                        lbl = str(cfg.get("locked_label") or cfg_src)
                        kept = self._format_kept_run(cfg.get("run_number"))
                        if any(s["dataset"] == cfg_src for s in use_empty_sources):
                            warnings.append(
                                f"Config {cfg_idx + 1} ({lbl}): 0 frames in {self.display_label} ({kept})"
                            )
                        else:
                            warnings.append(
                                f"Config {cfg_idx + 1} ({lbl}): not in {self.display_label} ({kept})"
                            )
                        continue

                if not using_alt_run:
                    saved_dtype = str(cfg.get("data_type") or "")
                    is_cal = bool(src_meta.get("calibrated", False))
                    if base_loaded_data_type == "all" or (
                        base_loaded_data_type == "raw" and base_data_type == "all"
                    ):
                        if saved_dtype == "all":
                            use_cfg_dtype = "all"
                        elif saved_dtype == "raw" and not is_cal:
                            use_cfg_dtype = "raw"
                        elif saved_dtype == "proc" and is_cal:
                            use_cfg_dtype = "proc"
                        else:
                            use_cfg_dtype = "all"
                    else:
                        use_cfg_dtype = base_loaded_data_type

                try:
                    self.run_obj = use_run_obj
                    self.sources = use_sources
                    self.empty_sources = use_empty_sources
                    self.pp_channels = use_pp_channels
                    self._loaded_data_type = use_loaded_dtype
                    self.data_type = use_cfg_dtype
                    if using_alt_run and use_entry is not None:
                        self._bind_run_entry(use_entry)
                    else:
                        self._active_run_entry = saved_active["_active_run_entry"]
                        self._dark_cache = saved_active["_dark_cache"]
                        self._average_cache = saved_active["_average_cache"]
                        self._shot_check_cache = saved_active["_shot_check_cache"]
                        self._frame_cache = saved_active["_frame_cache"]
                        self._frame_index_cache = saved_active["_frame_index_cache"]
                        self._first_shot_tid_cache = saved_active["_first_shot_tid_cache"]
                        self._probed_dark_planes = saved_active["_probed_dark_planes"]

                    self._apply_saved_config_fields(cfg)
                    comp_opened_by_path = bool(
                        saved_active["opened_by_path"] and not using_alt_run
                    )
                    self.opened_by_path = comp_opened_by_path
                    if require_same_run:
                        # Stepping to a specific frame/shot on the active config also exits
                        # run-average mode on synced same-run companions so Combine Patterns/Cakes
                        # never mixes a single train with a full-run average.
                        self.average_run = False
                    self.selected_source = src_meta["dataset"]
                    self.locked_label = str(src_meta.get("label") or self.selected_source)
                    self.locked_calibrated = bool(src_meta.get("calibrated", False))
                    ch = str(self.pp_config.get("channel") or "")
                    if ch and ch not in self.pp_channels:
                        self._ensure_pp_channels_for([ch])
                    if ch and ch not in self.pp_channels:
                        self.pp_config["enabled"] = False
                        self.pp_config["channel"] = (
                            self.pp_channels[0] if self.pp_channels else ""
                        )
                    elif not ch and self.pp_channels:
                        self.pp_config["channel"] = self.pp_channels[0]
                    self._rebuild_frame_index()
                    if not self.frame_entries:
                        kept = self._format_kept_run(cfg.get("run_number"))
                        warnings.append(
                            f"Config {cfg_idx + 1} ({self.locked_label}): 0 frames in {self.display_label} ({kept})"
                        )
                        continue
                    matched_idx = self._find_frame_for_train(
                        target_tid,
                        target_shot,
                        fallback_frame,
                        target_pulse=target_pulse,
                        target_source=saved_active["selected_source"],
                    )
                    if matched_idx is None:
                        warnings.append(
                            f"Config {cfg_idx + 1} ({self.locked_label}): no match for train {target_tid}"
                        )
                        continue
                    comp_reply = (
                        self._read_frame(matched_idx, no_write_npy=True)
                        if no_write_npy
                        else self._read_frame(matched_idx)
                    )
                    comp_reply["configIndex"] = cfg_idx
                    companions.append(comp_reply)
                    self._browse_run_cursor.pop(cfg_idx, None)
                    self._browse_shot_cursor.pop(cfg_idx, None)
                    comp_run_dir = cur_run_dir
                    if (
                        not comp_opened_by_path
                        and self.proposal_dir is not None
                        and self.run_number is not None
                    ):
                        sub_pref = ("raw", "proc") if use_cfg_dtype == "raw" else ("proc", "raw")
                        for sub in sub_pref:
                            cand_dir = self.proposal_dir / sub / f"r{int(self.run_number):04d}"
                            if cand_dir.is_dir():
                                comp_run_dir = str(cand_dir)
                                break
                    self.config_states[cfg_idx] = {
                        "selected_source": self.selected_source,
                        "detector_lock": self.detector_lock,
                        "locked_label": self.locked_label,
                        "locked_calibrated": self.locked_calibrated,
                        "auto_dark": dict(self.auto_dark),
                        "pulse_mode": self.pulse_mode,
                        "average_run": self.average_run,
                        "pp_config": dict(self.pp_config),
                        "current_frame": self.current_frame,
                        "proposal": self.proposal,
                        "run_number": self.run_number,
                        "data_type": use_cfg_dtype,
                        "run_dir": comp_run_dir,
                        "opened_by_path": comp_opened_by_path,
                    }
                except Exception as exc:
                    lbl = str(cfg.get("locked_label") or cfg_src)
                    warnings.append(f"Config {cfg_idx + 1} ({lbl}): {exc}")
        finally:
            self._unpin_run_obj(base_run_obj)
            self.run_obj = saved_active["run_obj"]
            self.data_type = saved_active["data_type"]
            self._loaded_data_type = saved_active["_loaded_data_type"]
            self.opened_by_path = saved_active["opened_by_path"]
            self.sources = saved_active["sources"]
            self.empty_sources = saved_active["empty_sources"]
            self.pp_channels = saved_active["pp_channels"]
            self.selected_source = saved_active["selected_source"]
            self.detector_lock = saved_active["detector_lock"]
            self.locked_label = saved_active["locked_label"]
            self.locked_calibrated = saved_active["locked_calibrated"]
            self.auto_dark = saved_active["auto_dark"]
            self.pulse_mode = saved_active["pulse_mode"]
            self.average_run = saved_active["average_run"]
            self.pp_config = saved_active["pp_config"]
            self.frame_entries = saved_active["frame_entries"]
            self.total_shots = saved_active["total_shots"]
            self.pp_no_shots = saved_active["pp_no_shots"]
            self.shot_checks_by_tid = saved_active["shot_checks_by_tid"]
            self.current_frame = saved_active["current_frame"]
            self._active_run_entry = saved_active["_active_run_entry"]
            self._dark_cache = saved_active["_dark_cache"]
            self._average_cache = saved_active["_average_cache"]
            self._shot_check_cache = saved_active["_shot_check_cache"]
            self._frame_cache = saved_active["_frame_cache"]
            self._frame_index_cache = saved_active["_frame_index_cache"]
            self._first_shot_tid_cache = saved_active["_first_shot_tid_cache"]
            self._probed_dark_planes = saved_active["_probed_dark_planes"]

        return companions, warnings

    def _handle_sync_config(self, req: dict[str, Any]) -> dict[str, Any]:
        action = str(req.get("action") or "")
        if action == "select":
            new_idx = int(req.get("index", 0))
            self._save_active_config()
            self.active_config = new_idx
            cfg = self.config_states.get(new_idx)
            if cfg is not None:
                self._apply_saved_config_fields(cfg)
                if self._config_matches_loaded_run(cfg):
                    try:
                        self._rebuild_frame_index()
                        if self.frame_entries:
                            self.current_frame = max(
                                0, min(self.current_frame, len(self.frame_entries) - 1)
                            )
                    except Exception:
                        pass
                else:
                    self.frame_entries = []
                    self.total_shots = 0
            else:
                self._clear_active_detector_fields()
            return {"ok": True, "activeConfig": self.active_config}
        if action in ("add", "duplicate"):
            from_idx = int(req.get("fromIndex", self.active_config))
            new_idx = int(req.get("newIndex", from_idx + 1))
            self._save_active_config()
            src_cfg = self.config_states.get(from_idx)
            if src_cfg is not None:
                cloned = {
                    **src_cfg,
                    "auto_dark": dict(src_cfg.get("auto_dark", {})),
                    "pp_config": dict(src_cfg.get("pp_config", {})),
                }
                self.config_states[new_idx] = cloned
                self._apply_saved_config_fields(cloned)
            else:
                self._clear_active_detector_fields()
            self.active_config = new_idx
            return {"ok": True, "activeConfig": self.active_config}
        if action == "remove":
            rem_idx = int(req.get("removedIndex", self.active_config))
            new_idx = int(req.get("newIndex", 0))
            self._save_active_config()
            self._retire_companion_worker(rem_idx)
            self._companion_workers = {
                (k - 1 if k > rem_idx else k): v
                for k, v in self._companion_workers.items()
            }
            self.config_states.pop(rem_idx, None)
            shifted: dict[int, dict[str, Any]] = {}
            for k, v in self.config_states.items():
                shifted[k - 1 if k > rem_idx else k] = v
            self.config_states = shifted
            self._browse_run_cursor.pop(rem_idx, None)
            self._browse_run_cursor = {
                (k - 1 if k > rem_idx else k): v
                for k, v in self._browse_run_cursor.items()
            }
            self._browse_shot_cursor.pop(rem_idx, None)
            self._browse_shot_cursor = {
                (k - 1 if k > rem_idx else k): v
                for k, v in self._browse_shot_cursor.items()
            }
            self.active_config = new_idx
            cfg = self.config_states.get(new_idx)
            if cfg is not None:
                self._apply_saved_config_fields(cfg)
                if self._config_matches_loaded_run(cfg):
                    try:
                        self._rebuild_frame_index()
                        if self.frame_entries:
                            self.current_frame = max(
                                0, min(self.current_frame, len(self.frame_entries) - 1)
                            )
                    except Exception:
                        pass
                else:
                    self.frame_entries = []
                    self.total_shots = 0
            else:
                self._clear_active_detector_fields()
            return {"ok": True, "activeConfig": self.active_config}
        if action == "clear_config":
            idx = int(req.get("index", self.active_config))
            self._retire_companion_worker(idx)
            self.config_states.pop(idx, None)
            self._browse_run_cursor.pop(idx, None)
            self._browse_shot_cursor.pop(idx, None)
            if idx == self.active_config:
                self._clear_active_detector_fields()
            return {"ok": True, "activeConfig": self.active_config}
        if action == "clear_all":
            self._close_all_companions(total_budget=0.35)
            self.config_states.clear()
            self._suspended_configs.clear()
            self._browse_run_cursor.clear()
            self._browse_shot_cursor.clear()
            self.active_config = int(req.get("activeConfig", 0))
            self._clear_active_detector_fields()
            return {"ok": True, "activeConfig": self.active_config}
        return {"ok": False, "error": f"Unknown sync_config action: {action}"}

    def cleanup(self, *, cache_timeout: float = 0.25) -> None:
        if self._cleanup_in_progress:
            return
        self._cleanup_in_progress = True
        # 1) Release parent run handles and delete private /dev/shm temp files FIRST so
        #    slow companions or GPFS cache writes can never cause the host kill deadline to leak them.
        closed_ids: set[int] = set()
        for entry in list(self._run_cache.values()):
            if id(entry.run_obj) not in closed_ids:
                closed_ids.add(id(entry.run_obj))
                _close_run_obj(entry.run_obj)
        if self._active_run_entry is not None and id(self._active_run_entry.run_obj) not in closed_ids:
            closed_ids.add(id(self._active_run_entry.run_obj))
            _close_run_obj(self._active_run_entry.run_obj)
        self._run_cache.clear()
        self._transient_pins.clear()
        self._bind_run_entry(None)
        if self.run_obj is not None:
            if id(self.run_obj) not in closed_ids:
                _close_run_obj(self.run_obj)
            self.run_obj = None
        if self.tmp_dir and self.tmp_dir.exists():
            shutil.rmtree(self.tmp_dir, ignore_errors=True)
        self.tmp_dir = None
        if self._fallback_tmp_dir and self._fallback_tmp_dir.exists():
            shutil.rmtree(self._fallback_tmp_dir, ignore_errors=True)
        self._fallback_tmp_dir = None
        self.last_temp_file = None
        self._temp_files.clear()
        self._temp_file_sizes.clear()
        self._temp_files_bytes = 0
        self._dark_miss_token = None
        # 2) Close all companion workers in parallel under one shared deadline compatible with host shutdown.
        self._close_all_companions(total_budget=0.35)
        # 3) Shut down all disk cache writers (including proposal-specific shared caches)
        #    with a bounded wait compatible with host graceful shutdown.
        caches = self._all_disk_caches()
        self._shared_caches_by_dir.clear()
        for dc in caches:
            dc.shutdown_writer(wait=True, timeout=cache_timeout)

    def _is_shm_tmp_dir(self) -> bool:
        if self.tmp_dir is None or not hasattr(os, "statvfs"):
            return False
        try:
            return os.path.realpath(self.tmp_dir).startswith("/dev/shm/")
        except OSError:
            return False

    def _get_fallback_tmp_dir(self) -> Path:
        if self._fallback_tmp_dir is None:
            self._fallback_tmp_dir = Path(tempfile.mkdtemp(prefix="dioptas-euxfel-disk-"))
        return self._fallback_tmp_dir

    def _evict_temp_files(
        self, *, reserve_bytes: int = 0, protect: Path | None = None
    ) -> None:
        max_keep = max(_MAX_TEMP_FILES, len(self.config_states) * 2 + 4)
        min_keep = max(4, len(self.config_states) * 2)
        idx = 0
        while idx < len(self._temp_files):
            over_count = len(self._temp_files) > max_keep
            over_bytes = (
                len(self._temp_files) > min_keep
                and self._temp_files_bytes + reserve_bytes > _MAX_TEMP_FILES_BYTES
            )
            if not (over_count or over_bytes):
                break
            old = self._temp_files[idx]
            if old == protect:
                idx += 1
                continue
            self._temp_files.pop(idx)
            old_size = self._temp_file_sizes.pop(old, 0)
            self._temp_files_bytes = max(0, self._temp_files_bytes - old_size)
            try:
                old.unlink()
            except OSError:
                pass

    def _register_temp_file(
        self, out_path: Path, size_bytes: int | None = None
    ) -> None:
        if size_bytes is None:
            try:
                size_bytes = int(os.lstat(out_path).st_size)
            except OSError:
                size_bytes = 0
        size_bytes = max(0, int(size_bytes))
        self._temp_files.append(out_path)
        self._temp_file_sizes[out_path] = size_bytes
        self._temp_files_bytes += size_bytes
        self.last_temp_file = out_path
        self._evict_temp_files(protect=out_path)

    def _write_shm_mmap_npy(
        self,
        shape: tuple[int, int],
        dtype_str: str,
        writer_fn: Callable[[np.ndarray], None],
    ) -> tuple[str | None, bool]:
        """Write a strictly write-once 0o400 `.npy` file on `/dev/shm` using
        `posix_fallocate` (preventing synchronous SIGBUS) and `mmap`.
        Returns `(path_or_none, shm_pressure_fallback)`."""
        if not self._is_shm_tmp_dir() or not hasattr(os, "posix_fallocate"):
            return None, False
        h, w = int(shape[0]), int(shape[1])
        if h <= 0 or w <= 0 or h * w < _SHM_MMAP_MIN_PIXELS:
            return None, False
        header = _build_canonical_npy_header((h, w), dtype_str)
        if header is None:
            return None, False
        dt = np.dtype(dtype_str)
        total_len = len(header) + h * w * int(dt.itemsize)
        self._evict_temp_files(reserve_bytes=total_len)
        assert self.tmp_dir is not None
        out_path = self.tmp_dir / f"frame_{self.frame_counter + 1}.npy"
        fd: int | None = None
        mm: mmap.mmap | None = None
        created = False
        try:
            sv = os.statvfs(self.tmp_dir)
            if sv.f_bavail * sv.f_frsize < total_len + _SHM_MMAP_MIN_HEADROOM_BYTES:
                return None, True
            fd = os.open(out_path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
            created = True
            os.posix_fallocate(fd, 0, total_len)
            mm = mmap.mmap(fd, total_len)
        except OSError as exc:
            if mm is not None:
                try:
                    mm.close()
                except BufferError:
                    pass
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    pass
            if created:
                try:
                    out_path.unlink(missing_ok=True)
                except OSError:
                    pass
            return None, exc.errno == errno.ENOSPC
        except BaseException:
            if mm is not None:
                try:
                    mm.close()
                except BufferError:
                    pass
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    pass
            if created:
                try:
                    out_path.unlink(missing_ok=True)
                except OSError:
                    pass
            raise

        try:
            mm[: len(header)] = header
            _run_mapped_write(mm, len(header), dt, (h, w), writer_fn)
            mm.close()
            mm = None
            if hasattr(os, "fchmod"):
                os.fchmod(fd, 0o400)
            os.close(fd)
            fd = None
        except BaseException:
            if mm is not None:
                try:
                    mm.close()
                except BufferError:
                    pass
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    pass
            try:
                out_path.unlink(missing_ok=True)
            except OSError:
                pass
            raise

        self.frame_counter += 1
        self._register_temp_file(out_path, total_len)
        return str(out_path), False

    def _write_frame_npy(
        self, arr: np.ndarray, *, prefer_fallback: bool = False
    ) -> str:
        arr = np.ascontiguousarray(arr)
        if arr.ndim != 2:
            raise ValueError(f"Expected 2D frame array, got shape {arr.shape}")
        if arr.dtype == np.float16:
            arr = arr.astype(np.float32)
        if self.tmp_dir is None:
            self.tmp_dir = _create_private_temp_dir()
        h, w = int(arr.shape[0]), int(arr.shape[1])
        shm_pressure = prefer_fallback
        if (
            not shm_pressure
            and arr.size >= _SHM_MMAP_MIN_PIXELS
            and arr.dtype.str in _DIRECT_NPY_CANONICAL_DTYPES
        ):
            def _copy_writer(dst: np.ndarray) -> None:
                def _copy_strip(r0: int, r1: int) -> None:
                    np.copyto(dst[r0:r1, :], arr[r0:r1, :])

                _run_parallel_strips(h, _copy_strip)

            mapped_path, shm_pressure = self._write_shm_mmap_npy(
                (h, w), arr.dtype.str, _copy_writer
            )
            if mapped_path is not None:
                return mapped_path

        self._evict_temp_files(reserve_bytes=int(arr.nbytes) + 256)
        self.frame_counter += 1
        target_dir = self._get_fallback_tmp_dir() if shm_pressure else self.tmp_dir
        is_shm_target = (not shm_pressure) and self._is_shm_tmp_dir()
        out_path = target_dir / f"frame_{self.frame_counter}.npy"
        try:
            _write_canonical_npy(out_path, arr, make_readonly=is_shm_target)
        except OSError as exc:
            if is_shm_target and exc.errno == errno.ENOSPC:
                fallback_dir = self._get_fallback_tmp_dir()
                out_path = fallback_dir / f"frame_{self.frame_counter}.npy"
                _write_canonical_npy(out_path, arr, make_readonly=False)
            else:
                raise
        self._register_temp_file(out_path)
        return str(out_path)

    def _ensure_pp_channels_for(self, wanted_channels: list[str] | set[str]) -> bool:
        """If the active run entry used locked PPU discovery (`pp_complete=False`)
        and any requested channel is missing, expand PPU discovery before disabling."""
        entry = self._active_run_entry
        if entry is None or entry.pp_complete or self.run_obj is None:
            return False
        missing = [
            ch
            for ch in wanted_channels
            if ch and "::" in ch and ch not in self.pp_channels
        ]
        if not missing:
            return False
        pp_priority, pp_other, pp_complete = _discover_pp_channels(
            self.run_obj,
            allow_locked_shortcut=False,
        )
        merged_priority = list(pp_priority)
        for ch in entry.pp_priority:
            if ch not in merged_priority:
                merged_priority.append(ch)
        merged_priority.sort(key=_pp_channel_rank)
        self.pp_channels = merged_priority + pp_other[:120]
        entry.pp_priority = list(merged_priority)
        entry.pp_other = list(pp_other)
        entry.pp_complete = bool(pp_complete)
        entry.persisted_meta = False
        self._store_cached_run(entry)
        return True

    def _disable_auto_dark_if_calibrated(self, prev_calibrated: bool) -> None:
        if (
            self.locked_calibrated
            and not prev_calibrated
            and self.auto_dark.get("enabled")
        ):
            self.auto_dark["enabled"] = False

    def _cached_entry_satisfies_request(
        self,
        entry: _RunCacheEntry,
        *,
        force_full_discover: bool,
        requested_source: str,
        requested_detector: str = "",
        source_hint: str = "",
        target_unit: str = "",
        detector_lock: bool,
        companion_sources: set[str] | list[str],
        pp_enabled: bool,
        requested_pp_channel: str,
        companion_pp_channels: set[str] | list[str],
    ) -> tuple[bool, bool]:
        """Return `(sources_ok, pp_ok)` indicating whether `entry` satisfies the
        current request without expanding incomplete source or PP discovery."""
        if entry.sources_complete:
            sources_ok = True
        elif force_full_discover or not detector_lock:
            sources_ok = False
        else:
            real_entries = [
                s
                for s in entry.active_sources
                if not s.get("lazyProc") and not s.get("lazyOther")
            ]
            real_datasets = {s["dataset"] for s in real_entries}
            has_real_xrd = any(s.get("category") == "xrd" for s in real_entries)
            needed_companions = [
                s for s in companion_sources if s and not s.startswith("__lazy_")
            ]
            companions_ok = all(s in real_datasets for s in needed_companions)
            req_det_norm = str(requested_detector or "").strip().lower()
            target_unit_norm = str(target_unit or "").strip().upper()
            hint_norm = str(source_hint or "").strip()
            if requested_source and requested_source.startswith("__lazy_"):
                sources_ok = False
            elif target_unit_norm:
                candidates = (
                    [s for s in real_entries if s.get("detector") == req_det_norm]
                    if req_det_norm
                    else real_entries
                )
                sources_ok = companions_ok and any(
                    target_unit_norm in s["source"].upper() and s.get("calibrated")
                    for s in candidates
                )
            elif hint_norm and not requested_source:
                candidates = (
                    [s for s in real_entries if s.get("detector") == req_det_norm]
                    if req_det_norm
                    else real_entries
                )
                sources_ok = (
                    companions_ok
                    and self._match_dark_source(candidates, hint_norm) is not None
                )
            elif req_det_norm:
                sources_ok = companions_ok and any(
                    s.get("detector") == req_det_norm for s in real_entries
                )
            elif not requested_source:
                # Reopen without an explicit primary source/detector must not rely
                # on a partial cache that might omit the preferred default unit.
                sources_ok = False
            else:
                needed_srcs = {
                    s
                    for s in [requested_source, *needed_companions]
                    if s and not s.startswith("__lazy_")
                }
                sources_ok = has_real_xrd and all(s in real_datasets for s in needed_srcs)

        if entry.pp_complete:
            pp_ok = True
        elif force_full_discover:
            pp_ok = False
        else:
            known_pp = set(entry.pp_priority) | set(entry.pp_other[:120])
            needed_pp = [
                ch
                for ch in [
                    requested_pp_channel if (pp_enabled or requested_pp_channel) else "",
                    *companion_pp_channels,
                ]
                if ch and "::" in ch
            ]
            pp_ok = all(ch in known_pp for ch in needed_pp)
        return sources_ok, pp_ok

    def _discover_sources_and_channels(self, run: Any) -> None:
        active, empty_xrd, pp_priority, pp_other = _discover_sources_from_run(
            run, data_type=self.data_type, include_pp=True
        )
        self.sources = active
        self.empty_sources = empty_xrd
        self.pp_channels = pp_priority + pp_other[:120]

        current_channel = str(self.pp_config.get("channel") or "")
        if current_channel and current_channel not in self.pp_channels:
            # Saved channel does not exist in this run: never silently report Shots-only.
            self.pp_config["enabled"] = False
            self.pp_config["channel"] = pp_priority[0] if pp_priority else ""
        elif not current_channel and pp_priority:
            self.pp_config["channel"] = pp_priority[0]

    def _rebuild_frame_index(self) -> None:
        if not self.run_obj or not self.selected_source:
            self.frame_entries = []
            self.total_shots = 0
            return

        src_meta = next(
            (s for s in self.sources if s["dataset"] == self.selected_source), None
        )
        if src_meta is None:
            self.frame_entries = []
            self.total_shots = 0
            return

        pp_enabled = bool(self.pp_config.get("enabled") and self.pp_config.get("channel"))
        pp_ch = str(self.pp_config.get("channel") or "") if pp_enabled else ""
        if pp_enabled and "::" in pp_ch and pp_ch not in self.pp_channels:
            self._ensure_pp_channels_for([pp_ch])
        if pp_enabled and ("::" not in pp_ch or pp_ch not in self.pp_channels):
            self.pp_config["enabled"] = False
            pp_enabled = False
            pp_ch = ""
        pp_offset = (
            _clamp_int(self.pp_config.get("offset", 0), -_MAX_PP_OFFSET, _MAX_PP_OFFSET, 0)
            if pp_enabled
            else 0
        )
        pp_window = (
            _clamp_int(self.pp_config.get("window", 0), 0, _MAX_PP_WINDOW, 0)
            if pp_enabled
            else 0
        )
        pp_check = bool(self.pp_config.get("check", True)) if pp_enabled else False
        idx_cache_key = (
            self.selected_source,
            pp_enabled,
            pp_ch,
            pp_offset,
            pp_window,
            pp_check,
            self.pulse_mode,
        )
        cached_idx = self._frame_index_cache.get(idx_cache_key)
        if cached_idx is not None:
            entries_c, total_shots_c, pp_no_shots_c, checks_c = cached_idx
            self.frame_entries = list(entries_c)
            self.total_shots = total_shots_c
            self.pp_no_shots = pp_no_shots_c
            self.shot_checks_by_tid = dict(checks_c)
            return

        disk_scope = self._disk_cache_scope()
        disk_idx_key = (
            [disk_scope, list(idx_cache_key)] if disk_scope is not None else None
        )
        if disk_idx_key is not None:
            disk_idx = self._disk_get_json("frame_idx", disk_idx_key, shareable=True)
            if (
                isinstance(disk_idx, dict)
                and disk_idx.get("v") == 4
                and isinstance(disk_idx.get("entries"), list)
            ):
                try:
                    entries_d: list[tuple[int, int | None, int, int | None]] = [
                        (
                            int(e[0]),
                            None if e[1] is None else int(e[1]),
                            int(e[2]),
                            None if e[3] is None else int(e[3]),
                        )
                        for e in disk_idx["entries"]
                    ]
                    total_shots_d = int(disk_idx.get("total_shots", 0))
                    pp_no_shots_d = bool(disk_idx.get("pp_no_shots", False))
                    raw_checks = disk_idx.get("shot_checks") or {}
                    checks_d = {
                        int(k): v
                        for k, v in raw_checks.items()
                        if isinstance(v, dict)
                    }
                    self.frame_entries = entries_d
                    self.total_shots = total_shots_d
                    self.pp_no_shots = pp_no_shots_d
                    self.shot_checks_by_tid = checks_d
                    if pp_enabled and pp_ch and "first_shot_tid" in disk_idx:
                        fst = disk_idx["first_shot_tid"]
                        self._first_shot_tid_cache[(pp_ch, pp_offset)] = (
                            None if fst is None else int(fst)
                        )
                    if len(self._frame_index_cache) >= 32:
                        oldest_idx = next(iter(self._frame_index_cache))
                        del self._frame_index_cache[oldest_idx]
                    self._frame_index_cache[idx_cache_key] = (
                        list(entries_d),
                        total_shots_d,
                        pp_no_shots_d,
                        dict(checks_d),
                    )
                    return
                except Exception:
                    pass

        kd = self.run_obj[src_meta["source"], src_meta["key"]]
        source_tids = [int(t) for t in kd.train_ids]
        pulses_per_entry = int(src_meta.get("pulsesPerEntry", 1))

        raw_counts = _fast_data_counts(kd, source_tids)
        train_counts: dict[int, int] = {
            tid: c * pulses_per_entry for tid, c in raw_counts.items()
        }
        if not train_counts:
            shape = getattr(kd, "shape", None)
            if shape is not None and len(shape) >= 1 and int(shape[0]) == 0:
                train_counts = {}
            else:
                for tid in source_tids:
                    train_counts[tid] = pulses_per_entry

        shot_map: dict[int, int] | None = None
        self.shot_checks_by_tid = {}
        self.pp_no_shots = False
        self.total_shots = 0
        if self.pp_config.get("enabled") and self.pp_config.get("channel"):
            ch = str(self.pp_config["channel"])
            if "::" not in ch or ch not in self.pp_channels:
                self.pp_config["enabled"] = False
            else:
                pp_src, pp_key = ch.split("::", 1)
                pp_kd = self.run_obj[pp_src, pp_key]
                pp_tids = pp_kd.train_id_coordinates()
                pp_vals = pp_kd.ndarray()
                n_trains_aux, rep_mode_aux = _read_pp_sequence_aux(
                    self.run_obj, pp_src, pp_key, pp_tids
                )
                offset = _clamp_int(
                    self.pp_config.get("offset", 0),
                    -_MAX_PP_OFFSET,
                    _MAX_PP_OFFSET,
                    0,
                )
                window = _clamp_int(
                    self.pp_config.get("window", 0), 0, _MAX_PP_WINDOW, 0
                )
                if self.pp_config.get("check", True):
                    raw_centers, closed_tids = _detect_pulse_picker_transitions_detail(
                        pp_tids,
                        pp_vals,
                        offset=offset,
                        window=0,
                        channel=ch,
                        number_of_trains=n_trains_aux,
                        rep_mode_data=rep_mode_aux,
                    )
                    self._first_shot_tid_cache[(ch, offset)] = (
                        int(raw_centers[0][0]) if raw_centers else None
                    )
                    shot_groups: list[tuple[int, int, int]] = []
                    for r_tid, r_shot in raw_centers:
                        t_int = int(r_tid)
                        if (
                            shot_groups
                            and shot_groups[-1][2] == r_shot
                            and t_int == shot_groups[-1][1] + 1
                        ):
                            first_t, _, s_num = shot_groups[-1]
                            shot_groups[-1] = (first_t, t_int, s_num)
                        else:
                            shot_groups.append((t_int, t_int, int(r_shot)))
                    group_centers = [
                        (first_t, s_num) for first_t, _, s_num in shot_groups
                    ]
                    group_starts = [first_t for first_t, _, _ in shot_groups]
                    group_ends = [last_t for _, last_t, _ in shot_groups]
                    group_raw_shots = [s_num for _, _, s_num in shot_groups]
                    burst_end_by_start = {
                        first_t: last_t
                        for first_t, last_t, _ in shot_groups
                        if last_t > first_t
                    }
                    verified_shots = self._verify_shot_centers(
                        kd,
                        source_tids,
                        train_counts,
                        group_centers,
                        ch,
                        offset,
                        closed_tids=closed_tids,
                        burst_end_by_start=burst_end_by_start or None,
                    )
                    shot_map = {}
                    shot_remap: dict[int, int] = {}
                    tid_to_idx = {t: i for i, t in enumerate(source_tids)}
                    verified_spans: list[tuple[int, int, int, dict[str, Any]]] = []
                    for fallback_shot_num, info in enumerate(verified_shots, start=1):
                        center_tid = info["tid"]
                        end_tid = info.get("endTid")
                        nom_tid = int(center_tid) - int(info.get("shift", 0))
                        gi = bisect.bisect_right(group_starts, nom_tid) - 1
                        if gi >= 0 and nom_tid <= group_ends[gi]:
                            raw_shot_key = group_raw_shots[gi]
                        else:
                            raw_shot_key = -fallback_shot_num
                        shot_num = shot_remap.setdefault(
                            raw_shot_key, len(shot_remap) + 1
                        )
                        cidx = tid_to_idx.get(center_tid)
                        if cidx is None:
                            shot_map[center_tid] = shot_num
                            self.shot_checks_by_tid[center_tid] = info
                            continue
                        end_idx = (
                            tid_to_idx.get(int(end_tid), cidx)
                            if end_tid is not None
                            else cidx
                        )
                        if end_idx < cidx:
                            end_idx = cidx
                        for j in range(cidx, end_idx + 1):
                            t = source_tids[j]
                            if t not in shot_map:
                                shot_map[t] = shot_num
                                self.shot_checks_by_tid[t] = info
                        verified_spans.append((cidx, end_idx, shot_num, info))
                    if window > 0:
                        verified_spans.sort(key=lambda item: (item[0], item[1]))
                        for m, (cidx, end_idx, shot_num, info) in enumerate(
                            verified_spans
                        ):
                            prev_end = verified_spans[m - 1][1] if m > 0 else None
                            next_start = (
                                verified_spans[m + 1][0]
                                if m + 1 < len(verified_spans)
                                else None
                            )
                            lo = max(
                                0,
                                cidx - window,
                                ((prev_end + cidx) // 2 + 1)
                                if prev_end is not None
                                else 0,
                            )
                            hi = min(
                                len(source_tids) - 1,
                                end_idx + window,
                                ((end_idx + next_start) // 2)
                                if next_start is not None
                                else len(source_tids) - 1,
                            )
                            for j in range(lo, hi + 1):
                                t = source_tids[j]
                                if t not in shot_map:
                                    shot_map[t] = shot_num
                                    self.shot_checks_by_tid[t] = info
                    self.total_shots = len(shot_remap)
                else:
                    unexpanded = (
                        detect_pulse_picker_transitions(
                            pp_tids,
                            pp_vals,
                            offset=offset,
                            window=0,
                            channel=ch,
                            number_of_trains=n_trains_aux,
                            rep_mode_data=rep_mode_aux,
                        )
                        if window > 0
                        else None
                    )
                    transitions = detect_pulse_picker_transitions(
                        pp_tids,
                        pp_vals,
                        offset=offset,
                        window=window,
                        channel=ch,
                        number_of_trains=n_trains_aux,
                        rep_mode_data=rep_mode_aux,
                    )
                    base_transitions = unexpanded if unexpanded is not None else transitions
                    self._first_shot_tid_cache[(ch, offset)] = (
                        int(base_transitions[0][0]) if base_transitions else None
                    )
                    shot_map = dict(transitions)
                    self.total_shots = max((s for _, s in transitions), default=0)

        def _collect_entries(
            active_shot_map: dict[int, int] | None,
        ) -> list[tuple[int, int | None, int, int | None]]:
            out: list[tuple[int, int | None, int, int | None]] = []
            for tid in source_tids:
                n_pulses = train_counts.get(tid, 0)
                if n_pulses <= 0:
                    continue
                shot_num: int | None = None
                if active_shot_map is not None:
                    if tid not in active_shot_map:
                        continue
                    shot_num = active_shot_map[tid]
                if self.pulse_mode == "step" and n_pulses > 1:
                    for p in range(n_pulses):
                        out.append((tid, p, n_pulses, shot_num))
                else:
                    out.append(
                        (
                            tid,
                            0 if self.pulse_mode == "step" else None,
                            n_pulses,
                            shot_num,
                        )
                    )
            return out

        entries = _collect_entries(shot_map)
        if not entries and shot_map is not None:
            # Dark / static run with 0 PPU transitions: fall back cleanly to all
            # frames and flag `pulsePickerNoShots` instead of failing to open.
            self.pp_no_shots = True
            self.total_shots = 0
            entries = _collect_entries(None)

        self.frame_entries = entries
        if len(self._frame_index_cache) >= 32:
            oldest_idx = next(iter(self._frame_index_cache))
            del self._frame_index_cache[oldest_idx]
        self._frame_index_cache[idx_cache_key] = (
            list(entries),
            self.total_shots,
            self.pp_no_shots,
            dict(self.shot_checks_by_tid),
        )
        if disk_idx_key is not None:
            payload_idx: dict[str, Any] = {
                "v": 4,
                "entries": [list(e) for e in entries],
                "total_shots": self.total_shots,
                "pp_no_shots": self.pp_no_shots,
                "shot_checks": {
                    str(k): v for k, v in self.shot_checks_by_tid.items()
                },
            }
            if pp_enabled and pp_ch and (pp_ch, pp_offset) in self._first_shot_tid_cache:
                payload_idx["first_shot_tid"] = self._first_shot_tid_cache[
                    (pp_ch, pp_offset)
                ]
            self._disk_put_json(
                "frame_idx",
                disk_idx_key,
                payload_idx,
                shareable=True,
            )

    def _subsample_2d(self, arr: np.ndarray) -> np.ndarray | None:
        if arr.ndim == 2:
            frame = arr
        elif arr.ndim == 3:
            if arr.shape[0] == 0:
                return None
            frame = arr[0]
        elif arr.ndim == 4:
            if arr.shape[0] == 0 or arr.shape[1] == 0:
                return None
            frame = arr[0, 0]
        else:
            return None
        # Keep up to ~720x720 (4x4 stride on 2880x2880 Varex) so sharp Bragg
        # spots are not stepped over while staying ~1 ms per frame in NumPy.
        step_y = max(1, frame.shape[0] // 720)
        step_x = max(1, frame.shape[1] // 720)
        return frame[::step_y, ::step_x].astype(np.float32)

    def _verify_shot_centers(
        self,
        kd: Any,
        source_tids: list[int],
        train_counts: dict[int, int],
        raw_centers: list[tuple[int, int]],
        pp_channel: str,
        pp_offset: int,
        closed_tids: set[int] | None = None,
        burst_end_by_start: dict[int, int] | None = None,
    ) -> list[dict[str, Any]]:
        """Check actual detector signal around each PPU transition.

        Uses a 3-way metric against pre-shot dark noise (whole-frame std excess,
        whole-frame mean shift for weak DAC/powder, and 20th-brightest pixel
        for sharp single-crystal Bragg spots). Snaps +1/+2 when detector readout
        lags the PPU command, skips shutter-closing edges, and expands verified
        continuous open-shutter intervals (>=4 trains) so all exposed frames are
        included while dark pre-roll and post-roll are skipped.
        """
        if not raw_centers:
            return []
        cache_key = (self.selected_source, pp_channel, pp_offset)
        cached = self._shot_check_cache.get(cache_key)
        if cached is not None:
            return cached

        valid_tids = [t for t in source_tids if train_counts.get(t, 0) > 0]

        def _build_unverified_fallback(snr_val: float | None) -> list[dict[str, Any]]:
            fb_result: list[dict[str, Any]] = []
            for tid, _ in raw_centers:
                burst_end = (
                    int(burst_end_by_start[tid])
                    if (burst_end_by_start and tid in burst_end_by_start)
                    else None
                )
                eff_tid = int(tid)
                end_tid_fb: int | None = None
                span_fb = 1
                if valid_tids and burst_end is not None:
                    lo_i = bisect.bisect_left(valid_tids, tid)
                    hi_i = bisect.bisect_right(valid_tids, burst_end)
                    if lo_i >= hi_i:
                        continue
                    eff_tid = int(valid_tids[lo_i])
                    if hi_i - lo_i > 1:
                        end_tid_fb = int(valid_tids[hi_i - 1])
                        span_fb = hi_i - lo_i
                elif valid_tids:
                    lo_i = bisect.bisect_left(valid_tids, tid)
                    if lo_i >= len(valid_tids) or valid_tids[lo_i] != tid:
                        continue
                elif not valid_tids and burst_end is not None and burst_end > tid:
                    end_tid_fb = burst_end
                    span_fb = int(burst_end - tid + 1)
                fb_entry: dict[str, Any] = {
                    "tid": eff_tid,
                    "verified": False,
                    "inferred": False,
                    "shift": 0,
                    "snr": snr_val,
                    "spanFrames": int(span_fb),
                }
                if end_tid_fb is not None:
                    fb_entry["endTid"] = end_tid_fb
                fb_result.append(fb_entry)
            return fb_result

        if len(valid_tids) < 2:
            return _build_unverified_fallback(0.0)
        tid_to_idx = {t: i for i, t in enumerate(valid_tids)}

        # Collect candidate train IDs for at most _MAX_SHOT_CHECK_PROBED_EDGES edges
        # (never read hundreds of full 2880x2880 frames on 50-100+ shot runs like r0314!).
        # When more edges exist, the detector lag shift, open/close parity, and
        # open-shutter behavior learned from the probed edges are applied to the rest.
        # Intersect bursts with available detector trains before filtering centers so
        # bursts that start before `first_valid_tid` or only overlap after up to +2
        # trains of detector lag keep their frames.
        max_lag_trains = 2
        center_indices: list[tuple[int, int]] = []
        first_valid_tid = valid_tids[0]
        last_valid_tid = valid_tids[-1]
        for tid, _ in raw_centers:
            burst_end = (
                int(burst_end_by_start[tid])
                if (burst_end_by_start and tid in burst_end_by_start)
                else None
            )
            if burst_end is not None:
                hi_allow = burst_end + max_lag_trains
                if hi_allow < first_valid_tid or tid > last_valid_tid:
                    continue
                eff_tid = max(tid, first_valid_tid)
                idx = bisect.bisect_left(valid_tids, eff_tid)
                if idx >= len(valid_tids) or valid_tids[idx] > hi_allow:
                    continue
            else:
                if tid + max_lag_trains < first_valid_tid or tid > last_valid_tid:
                    continue
                idx = bisect.bisect_left(valid_tids, tid)
                if idx >= len(valid_tids):
                    idx = len(valid_tids) - 1
            center_indices.append((tid, idx))
        if not center_indices:
            return []

        # Build merged trigger intervals so dark references never sample known shot/burst trains.
        raw_intervals = sorted(
            (
                int(t),
                int(burst_end_by_start[t])
                if (burst_end_by_start and t in burst_end_by_start)
                else int(t),
            )
            for t, _ in raw_centers
        )
        merged_intervals: list[tuple[int, int]] = []
        for s_t, e_t in raw_intervals:
            if merged_intervals and s_t <= merged_intervals[-1][1] + 1:
                ps, pe = merged_intervals[-1]
                merged_intervals[-1] = (ps, max(pe, e_t))
            else:
                merged_intervals.append((s_t, e_t))
        trig_starts = [iv[0] for iv in merged_intervals]
        trig_ends = [iv[1] for iv in merged_intervals]

        def _in_trigger(tid_val: int, margin: int = 0) -> bool:
            bi = bisect.bisect_right(trig_starts, tid_val) - 1
            return bi >= 0 and tid_val <= trig_ends[bi] + margin

        # Pick 2 pre-shot dark reference frames outside known trigger intervals.
        first_idx = center_indices[0][1]
        if (
            first_idx >= 4
            and not _in_trigger(valid_tids[first_idx - 4], max_lag_trains)
            and not _in_trigger(valid_tids[first_idx - 3], max_lag_trains)
        ):
            ref_tids = [valid_tids[first_idx - 4], valid_tids[first_idx - 3]]
        elif (
            first_idx >= 2
            and not _in_trigger(valid_tids[0], max_lag_trains)
            and not _in_trigger(valid_tids[1], max_lag_trains)
        ):
            ref_tids = [valid_tids[0], valid_tids[1]]
        else:
            dark_safe = [t for t in valid_tids if not _in_trigger(t, max_lag_trains)]
            if len(dark_safe) >= 2:
                ref_tids = [dark_safe[-2], dark_safe[-1]]
            else:
                return _build_unverified_fallback(None)

        n_edges = len(center_indices)
        probe_deltas = (-1, 0, 1, 2)
        interval_mid_by_edge: dict[int, tuple[int, int]] = {}
        frames_by_tid: dict[int, np.ndarray] = {}
        full_by_tid: dict[int, np.ndarray] = {}

        def _tids_for_edges(edge_indices: list[int], extra_tids: list[int] | None = None) -> list[int]:
            want: set[int] = set(extra_tids or ())
            for k in edge_indices:
                orig_tid, cidx = center_indices[k]
                for delta in probe_deltas:
                    j = cidx + delta
                    if 0 <= j < len(valid_tids):
                        want.add(valid_tids[j])
                if closed_tids and orig_tid in closed_tids:
                    continue
                next_edge_idx = (
                    center_indices[k + 1][1] if k + 1 < n_edges else len(valid_tids)
                )
                if next_edge_idx - cidx >= 4:
                    mid_idx = (cidx + next_edge_idx) // 2
                    if 0 <= mid_idx < len(valid_tids):
                        want.add(valid_tids[mid_idx])
                        interval_mid_by_edge[k] = (mid_idx, next_edge_idx)
            return sorted(t for t in want if t not in frames_by_tid)

        def _load_tids(
            sorted_needed: list[int],
            *,
            capture_dark_tids: list[int] | None = None,
            subsample_only_tids: set[int] | None = None,
        ) -> bool:
            if not sorted_needed:
                return True
            try:
                sub = kd.select_trains(extra_data.by_id[sorted_needed])
                arr = np.asarray(sub.ndarray())
                sub_tids = (
                    [int(t) for t in sub.train_id_coordinates()]
                    if hasattr(sub, "train_id_coordinates")
                    else sorted_needed
                )
                tid_counts: dict[int, int] = {}
                for i, tid in enumerate(sub_tids):
                    if i >= arr.shape[0]:
                        break
                    tid_counts[tid] = tid_counts.get(tid, 0) + 1
                    if subsample_only_tids is not None and tid not in subsample_only_tids:
                        continue
                    f = self._subsample_2d(arr[i])
                    if f is not None:
                        frames_by_tid[tid] = f
                        if tid_counts[tid] == 1 and arr[i].ndim in (2, 3, 4):
                            full_by_tid[tid] = arr[i]
                        else:
                            full_by_tid.pop(tid, None)
                if (
                    capture_dark_tids
                    and (arr.ndim == 3 or (arr.ndim == 4 and arr.shape[1] == 1))
                    and arr.shape[0] == len(sub_tids)
                    and len(sub_tids) == len(set(sub_tids))
                    and len(sub_tids) >= len(capture_dark_tids)
                ):
                    idx_map = {t: i for i, t in enumerate(sub_tids)}
                    idxs = [idx_map.get(t) for t in capture_dark_tids]
                    if all(i is not None for i in idxs):
                        i0 = idxs[0]
                        if idxs == list(range(i0, i0 + len(capture_dark_tids))):
                            dark_slice = arr[i0 : i0 + len(capture_dark_tids)]
                        else:
                            dark_slice = arr[idxs]
                        if dark_slice.ndim == 4:
                            dark_slice = dark_slice.reshape(
                                -1, dark_slice.shape[2], dark_slice.shape[3]
                            )
                        # For large stacks (e.g. 10x Varex 2880x2880, finite or nonfinite),
                        # fuse the trimmed mean row-strip by row-strip directly into a
                        # compact read-only float32 2D plane (single np.isfinite pass,
                        # bounded intermediate RAM).
                        fused_dark, _ = _compute_fused_trimmed_dark(dark_slice)
                        if fused_dark is not None:
                            owned_dark = fused_dark
                        else:
                            owned_dark = np.array(dark_slice, copy=True, order="C")
                        d_key = (self.selected_source, tuple(capture_dark_tids))
                        max_probed = max(2, min(8, len(self.config_states) + 1))
                        while len(self._probed_dark_planes) >= max_probed:
                            self._probed_dark_planes.popitem(last=False)
                        self._probed_dark_planes[d_key] = owned_dark
                return True
            except Exception:
                return False

        initial_edges = list(range(min(n_edges, _MAX_SHOT_CHECK_PROBED_EDGES)))
        probed_edge_set: set[int] = set(initial_edges)
        probe_only_tids = _tids_for_edges(initial_edges, list(ref_tids))
        dark_tids_to_share: list[int] = []
        extra_init_tids = list(ref_tids)
        src_meta_probe = next(
            (s for s in self.sources if s["dataset"] == self.selected_source), None
        )
        single_pulse_2d = int((src_meta_probe or {}).get("pulsesPerEntry", 1)) == 1
        if (
            self.auto_dark.get("enabled")
            and not self.average_run
            and first_idx >= 4
            and single_pulse_2d
        ):
            n_dark_req = _clamp_int(self.auto_dark.get("frames", 10), 1, _MAX_DARK_FRAMES, 10)
            if n_dark_req <= 16:
                ck_probe, dk_probe, cached_dark = self._lookup_cached_dark()
                if cached_dark is None:
                    self._dark_miss_token = (ck_probe, dk_probe)
                    dark_end = first_idx - 2
                    dark_start = max(0, dark_end - n_dark_req)
                    cand_dark = valid_tids[dark_start:dark_end]
                    if cand_dark and all(train_counts.get(t, 0) == 1 for t in cand_dark):
                        contig_hi = min(len(valid_tids), first_idx + 3)
                        cand_extra = list(ref_tids) + valid_tids[dark_start:contig_hi]
                        cand_combined = _tids_for_edges(initial_edges, cand_extra)
                        p_shape = (src_meta_probe or {}).get("shape") or [0, 0]
                        raw_dtype = (src_meta_probe or {}).get("dtype")
                        if (
                            raw_dtype
                            and len(p_shape) == 2
                            and int(p_shape[0]) > 0
                            and int(p_shape[1]) > 0
                            and all(train_counts.get(t, 0) == 1 for t in cand_combined)
                        ):
                            try:
                                p_dtype_obj = np.dtype(str(raw_dtype))
                            except Exception:
                                p_dtype_obj = None
                            if p_dtype_obj is not None:
                                plane_pixels = int(p_shape[0]) * int(p_shape[1])
                                total_entries = len(cand_combined)
                                est_bytes = (
                                    total_entries * plane_pixels * int(p_dtype_obj.itemsize)
                                )
                                is_fusible = (
                                    len(cand_dark) * plane_pixels >= 4_000_000
                                    and p_dtype_obj.type in _FUSED_DARK_ALLOWED_DTYPES
                                )
                                scratch_bytes = min(plane_pixels * 8, 32 * 1024 * 1024)
                                if (
                                    is_fusible
                                    and est_bytes + plane_pixels * 4 + scratch_bytes
                                    <= _COMBINED_PROBE_DARK_MAX_BYTES
                                ) or (
                                    not is_fusible
                                    and est_bytes <= _COMBINED_PROBE_DARK_NONFUSIBLE_MAX_BYTES
                                ):
                                    dark_tids_to_share = cand_dark
                                    extra_init_tids = cand_extra

        init_ok = False
        if dark_tids_to_share:
            init_ok = _load_tids(
                _tids_for_edges(initial_edges, extra_init_tids),
                capture_dark_tids=dark_tids_to_share,
                subsample_only_tids=set(probe_only_tids),
            )
            if not init_ok:
                # Combined probe+dark read failed (e.g. corrupt/OOM dark slice):
                # fall back to probe-only read instead of failing shot verification.
                dark_tids_to_share = []
                frames_by_tid.clear()
                full_by_tid.clear()
                init_ok = _load_tids(probe_only_tids)
        else:
            init_ok = _load_tids(probe_only_tids)

        if not init_ok:
            return _build_unverified_fallback(0.0)

        ref0 = frames_by_tid.get(ref_tids[0])
        ref1 = frames_by_tid.get(ref_tids[1])
        if ref0 is None:
            return _build_unverified_fallback(0.0)
        dark_diff = (ref1 - ref0) if ref1 is not None else np.zeros_like(ref0)
        noise_std = float(np.std(dark_diff))
        dark_mean_abs = abs(float(np.mean(dark_diff)))
        dark_p999 = float(np.percentile(np.abs(dark_diff), 99.9)) if dark_diff.size >= 16 else 0.0
        eps = max(noise_std, 1e-3)
        stat_mean_floor = noise_std / max(float(np.sqrt(ref0.size)), 1.0) * 5.0
        global_mean_floor = max(dark_mean_abs * 3.0, stat_mean_floor, 2.5)
        local_mean_floor = max(dark_mean_abs * 3.0, stat_mean_floor, 0.5)
        peak_floor = max(dark_p999 * 1.5, noise_std * 5.0, 50.0)

        def _score_at(idx: int, local_drift: float | None = None) -> tuple[int | None, float]:
            if idx < 0 or idx >= len(valid_tids):
                return (None, 0.0)
            t = valid_tids[idx]
            f = frames_by_tid.get(t)
            if f is None:
                return (t, 0.0)
            diff = f - ref0
            diff_std = float(np.std(diff))
            raw_mean = float(np.mean(diff))
            if noise_std < 1e-3:
                mean_delta = (
                    max(0.0, raw_mean - local_drift)
                    if local_drift is not None
                    else abs(raw_mean)
                )
                metric = max(diff_std, mean_delta)
                return (t, metric / eps if metric > 1.0 else 0.0)
            snr_std = max(0.0, (diff_std / eps - 1.0) / 0.10)
            snr_mean = (
                max(0.0, raw_mean - local_drift) / local_mean_floor
                if local_drift is not None
                else abs(raw_mean) / global_mean_floor
            )
            flat = diff.ravel()
            if flat.size >= 256:
                kth = max(0, flat.size - 20)
                p_spot = float(np.partition(flat, kth)[kth])
                snr_spot = max(0.0, p_spot / peak_floor)
            else:
                snr_spot = 0.0
            return (t, max(snr_std, snr_mean, snr_spot))

        hit_ratio = 1.5
        verified_pairs: list[tuple[int, dict[str, Any]]] = []
        fallback_pairs: list[tuple[int, dict[str, Any]]] = []
        probed_hit_parities: set[int] = set()
        probed_close_parities: set[int] = set()
        probed_shifts: list[int] = []
        overlap_probed_shifts: list[int] = []
        ambiguous_burst_entries: list[
            tuple[int, int, int, int | None, float | None, dict[str, Any]]
        ] = []
        probed_open_shutter = False

        def _apply_burst_span(
            orig_tid: int,
            cidx: int,
            chosen_idx: int,
            chosen_shift: int,
            entry: dict[str, Any],
            next_orig_tid: int | None = None,
        ) -> None:
            if not burst_end_by_start or orig_tid not in burst_end_by_start:
                return
            if "endTid" in entry:
                return
            if (
                next_orig_tid is not None
                and valid_tids[chosen_idx] >= int(next_orig_tid) + int(chosen_shift)
            ):
                return
            shifted_end_tid = int(burst_end_by_start[orig_tid]) + int(chosen_shift)
            next_cap = (
                int(next_orig_tid) + int(chosen_shift)
                if next_orig_tid is not None
                else None
            )
            if next_cap is not None and shifted_end_tid >= next_cap:
                shifted_end_tid = next_cap - 1
            end_idx = chosen_idx
            for j in range(chosen_idx, len(valid_tids)):
                if valid_tids[j] <= shifted_end_tid:
                    end_idx = j
                else:
                    break
            if end_idx > chosen_idx:
                entry["endTid"] = int(valid_tids[end_idx])
                entry["spanFrames"] = int(end_idx - chosen_idx + 1)

        def _edge_lag_overlaps(k: int) -> tuple[bool, bool]:
            cur_t = int(center_indices[k][0])
            cur_e = (
                int(burst_end_by_start[cur_t])
                if (burst_end_by_start and cur_t in burst_end_by_start)
                else cur_t
            )
            prev_ov = False
            if k > 0:
                prev_t = int(center_indices[k - 1][0])
                prev_e = (
                    int(burst_end_by_start[prev_t])
                    if (burst_end_by_start and prev_t in burst_end_by_start)
                    else prev_t
                )
                prev_ov = (cur_t - prev_e) <= max_lag_trains
            next_ov = False
            if k + 1 < n_edges:
                nxt_t = int(center_indices[k + 1][0])
                next_ov = (nxt_t - cur_e) <= max_lag_trains
            return prev_ov, next_ov

        def _evaluate_edges(edge_list: list[int]) -> None:
            nonlocal probed_open_shutter
            for k in edge_list:
                orig_tid, cidx = center_indices[k]
                _, s_prev = _score_at(cidx - 1)
                t0, s0_raw = _score_at(cidx)
                t1, s1_raw = _score_at(cidx + 1)

                # Skip shutter-closing transitions (bright right before, dark at/after).
                # Exempt explicitly closed triggers/bursts (e.g. sequenceStart) so a weaker
                # discrete shot following a brighter one is never dropped.
                is_closed_edge = bool(closed_tids and orig_tid in closed_tids)
                if (
                    not is_closed_edge
                    and s_prev >= hit_ratio
                    and s0_raw < s_prev * 0.35
                    and s1_raw < s_prev * 0.35
                ):
                    probed_close_parities.add(k & 1)
                    continue

                f_prev = (
                    frames_by_tid.get(valid_tids[cidx - 1])
                    if s_prev < hit_ratio and 0 <= cidx - 1 < len(valid_tids)
                    else None
                )
                if f_prev is not None:
                    local_drift: float | None = float(np.mean(f_prev - ref0))
                    t0, s0 = _score_at(cidx, local_drift)
                    t1, s1 = _score_at(cidx + 1, local_drift)
                    t2, s2 = _score_at(cidx + 2, local_drift)
                else:
                    local_drift = None
                    s0 = s0_raw
                    s1 = s1_raw
                    t2, s2 = _score_at(cidx + 2)

                chosen_tid = t0 if t0 is not None else orig_tid
                chosen_idx = cidx
                chosen_shift = 0
                chosen_snr = s0
                is_hit = False

                is_burst = bool(burst_end_by_start and orig_tid in burst_end_by_start)
                next_orig_tid = center_indices[k + 1][0] if (k + 1 < n_edges) else None
                t0_shift = (t0 - orig_tid) if t0 is not None else 0
                t1_shift = (t1 - orig_tid) if t1 is not None else None
                t2_shift = (t2 - orig_tid) if t2 is not None else None
                burst_end_cur = (
                    int(burst_end_by_start[orig_tid])
                    if (is_burst and burst_end_by_start is not None)
                    else orig_tid
                )
                can_use_t0 = (
                    t0 is not None
                    and orig_tid <= t0 <= burst_end_cur + max_lag_trains
                    and (next_orig_tid is None or t0 < next_orig_tid)
                )
                can_use_t1 = (
                    t1 is not None
                    and t1_shift is not None
                    and 0 <= t1_shift <= max_lag_trains
                    and (next_orig_tid is None or t1 < next_orig_tid)
                )
                can_use_t2 = (
                    t2 is not None
                    and t2_shift is not None
                    and 0 <= t2_shift <= max_lag_trains
                    and (next_orig_tid is None or t2 < next_orig_tid)
                )
                s0_cand = s0 if can_use_t0 else 0.0
                s1_cand = s1 if can_use_t1 else 0.0
                s2_cand = s2 if can_use_t2 else 0.0
                # When t0 is already a hit on a burst (e.g. detector started partway through
                # a burst), we did not observe a dark frame at orig_tid, so do not infer lag
                # from t0. Single-train triggers still record their observed train-ID lag.
                is_ambiguous_burst_start = bool(
                    is_burst and t0 is not None and t0 != orig_tid
                )
                eff_t0_shift = 0 if is_ambiguous_burst_start else int(t0_shift)
                eff_t1_shift = int(t1_shift) if t1_shift is not None else 1
                eff_t2_shift = int(t2_shift) if t2_shift is not None else 2
                chosen_shift = eff_t0_shift
                chosen_snr = s0_cand
                if s0_cand >= hit_ratio and s1_cand >= hit_ratio:
                    if not is_burst and can_use_t1 and s1_cand > s0_cand * 2.0:
                        chosen_tid, chosen_idx, chosen_shift, chosen_snr = t1, cidx + 1, eff_t1_shift, s1_cand
                    is_hit = True
                elif s0_cand >= hit_ratio:
                    is_hit = True
                elif can_use_t1 and s1_cand >= hit_ratio:
                    chosen_tid, chosen_idx, chosen_shift, chosen_snr = t1, cidx + 1, eff_t1_shift, s1_cand
                    is_hit = True
                elif can_use_t2 and s2_cand >= hit_ratio:
                    chosen_tid, chosen_idx, chosen_shift, chosen_snr = t2, cidx + 2, eff_t2_shift, s2_cand
                    is_hit = True
                else:
                    chosen_snr = max(s0_cand, s1_cand, s2_cand)

                # If shutter stayed open across a multi-train interval (>=4 trains),
                # include all exposed frames up to the closing edge.
                end_tid: int | None = None
                span_frames = 1
                if is_hit and k in interval_mid_by_edge:
                    mid_idx, next_edge_idx = interval_mid_by_edge[k]
                    _, s_mid = _score_at(mid_idx, local_drift)
                    end_idx = next_edge_idx - 1
                    if (
                        s_mid >= max(hit_ratio, min(chosen_snr * 0.10, hit_ratio * 4.0))
                        and end_idx > chosen_idx
                        and (end_idx - chosen_idx + 1) >= 4
                    ):
                        end_tid = int(valid_tids[end_idx])
                        span_frames = end_idx - chosen_idx + 1
                        probed_open_shutter = True

                prev_overlap, next_overlap = _edge_lag_overlaps(k)
                prev_end_tid: int | None = None
                if k > 0:
                    pt = int(center_indices[k - 1][0])
                    prev_end_tid = (
                        int(burst_end_by_start[pt])
                        if (burst_end_by_start and pt in burst_end_by_start)
                        else pt
                    )
                shift_observed = (
                    not (chosen_idx == cidx and is_ambiguous_burst_start)
                    and not prev_overlap
                    and not next_overlap
                )
                if is_hit:
                    probed_hit_parities.add(k & 1)
                    if shift_observed:
                        probed_shifts.append(chosen_shift)
                    elif (
                        not (chosen_idx == cidx and is_ambiguous_burst_start)
                        and (
                            prev_end_tid is None
                            or int(chosen_tid) > prev_end_tid + max_lag_trains
                        )
                    ):
                        overlap_probed_shifts.append(chosen_shift)

                entry: dict[str, Any] = {
                    "tid": int(chosen_tid),
                    "verified": is_hit,
                    "inferred": False,
                    "shift": int(chosen_shift),
                    "snr": round(float(chosen_snr), 2),
                    "spanFrames": int(span_frames),
                }
                if end_tid is not None:
                    entry["endTid"] = end_tid
                _apply_burst_span(
                    orig_tid,
                    cidx,
                    chosen_idx,
                    chosen_shift,
                    entry,
                    next_orig_tid=next_orig_tid,
                )
                if is_hit and not shift_observed and (is_burst or prev_overlap or next_overlap):
                    ambiguous_burst_entries.append(
                        (orig_tid, cidx, chosen_idx, next_orig_tid, local_drift, entry)
                    )
                if is_hit:
                    verified_pairs.append((k, entry))
                else:
                    fallback_pairs.append((k, entry))

        _evaluate_edges(initial_edges)

        # If initial probed edges were all lag-overlapping/ambiguous, probe up to two
        # lag-isolated edges before propagating detector shift.
        if not probed_shifts and n_edges > len(probed_edge_set):
            iso_edges = [
                k
                for k in range(n_edges)
                if k not in probed_edge_set and not any(_edge_lag_overlaps(k))
            ][:2]
            if iso_edges and _load_tids(_tids_for_edges(iso_edges)):
                probed_edge_set.update(iso_edges)
                _evaluate_edges(iso_edges)

        # If the first two edges missed beam (e.g. warmup/empty leading PPU edges),
        # probe two middle edges before falling back.
        if not verified_pairs and n_edges > len(probed_edge_set):
            mid = n_edges // 2
            extra_edges = [
                k for k in (mid, mid + 1) if 0 <= k < n_edges and k not in probed_edge_set
            ]
            if extra_edges and _load_tids(_tids_for_edges(extra_edges)):
                probed_edge_set.update(extra_edges)
                _evaluate_edges(extra_edges)

        # Propagate the learned shift, open/close parity, and open-shutter behavior
        # to remaining unprobed edges in large multi-shot runs (0 extra HDF5 reads).
        # Unprobed edges are explicitly marked inferred=True, verified=False, snr=None.
        effective_shifts = probed_shifts or overlap_probed_shifts
        learned_shift = (
            max(set(effective_shifts), key=effective_shifts.count)
            if effective_shifts
            else 0
        )
        if n_edges > len(probed_edge_set):
            skip_closing_parity = (
                probed_close_parities - probed_hit_parities
                if probed_hit_parities
                else set()
            )
            has_verified_hits = bool(verified_pairs)
            for k in range(n_edges):
                if k in probed_edge_set:
                    continue
                orig_tid, cidx = center_indices[k]
                next_orig_tid = center_indices[k + 1][0] if (k + 1 < n_edges) else None
                is_closed_shot = bool(closed_tids and orig_tid in closed_tids)
                if has_verified_hits and not is_closed_shot and (k & 1) in skip_closing_parity:
                    continue
                eff_shift = int(learned_shift if has_verified_hits else 0)
                if is_closed_shot:
                    lo_tid = int(orig_tid) + eff_shift
                    hi_tid = (
                        int(burst_end_by_start[orig_tid])
                        if (burst_end_by_start and orig_tid in burst_end_by_start)
                        else int(orig_tid)
                    ) + eff_shift
                    if next_orig_tid is not None and hi_tid >= int(next_orig_tid) + eff_shift:
                        hi_tid = int(next_orig_tid) + eff_shift - 1
                    bidx = bisect.bisect_left(valid_tids, lo_tid)
                    if bidx >= len(valid_tids) or valid_tids[bidx] > hi_tid:
                        continue
                    chosen_idx = bidx
                else:
                    target_tid = int(orig_tid) + eff_shift
                    if has_verified_hits and probed_open_shutter:
                        hi_tid = (
                            int(next_orig_tid) - 1
                            if next_orig_tid is not None
                            else int(valid_tids[-1])
                        )
                    else:
                        hi_tid = int(orig_tid) + max(eff_shift, max_lag_trains)
                        if next_orig_tid is not None and hi_tid >= int(next_orig_tid) + eff_shift:
                            hi_tid = int(next_orig_tid) + eff_shift - 1
                    bidx = bisect.bisect_left(valid_tids, target_tid)
                    if bidx >= len(valid_tids) or valid_tids[bidx] > hi_tid:
                        continue
                    chosen_idx = bidx
                chosen_tid = int(valid_tids[chosen_idx])
                end_tid = None
                span_frames = 1
                if has_verified_hits and probed_open_shutter and not is_closed_shot:
                    next_edge_idx = (
                        center_indices[k + 1][1] if k + 1 < n_edges else len(valid_tids)
                    )
                    end_idx = next_edge_idx - 1
                    if end_idx > chosen_idx and (end_idx - chosen_idx + 1) >= 4:
                        end_tid = int(valid_tids[end_idx])
                        span_frames = end_idx - chosen_idx + 1
                entry = {
                    "tid": chosen_tid,
                    "verified": False,
                    "inferred": has_verified_hits,
                    "shift": eff_shift,
                    "snr": None,
                    "spanFrames": int(span_frames),
                }
                if end_tid is not None:
                    entry["endTid"] = end_tid
                _apply_burst_span(
                    orig_tid,
                    cidx,
                    chosen_idx,
                    eff_shift,
                    entry,
                    next_orig_tid=next_orig_tid,
                )
                if has_verified_hits:
                    verified_pairs.append((k, entry))
                else:
                    fallback_pairs.append((k, entry))

        if verified_pairs and fallback_pairs and closed_tids:
            for k, fb_entry in fallback_pairs:
                orig_tid, cidx = center_indices[k]
                next_orig_tid = center_indices[k + 1][0] if (k + 1 < n_edges) else None
                if orig_tid not in closed_tids:
                    continue
                lo_tid = int(orig_tid) + int(learned_shift)
                hi_tid = (
                    int(burst_end_by_start[orig_tid])
                    if (burst_end_by_start and orig_tid in burst_end_by_start)
                    else int(orig_tid)
                ) + int(learned_shift)
                if next_orig_tid is not None and hi_tid >= int(next_orig_tid) + int(learned_shift):
                    hi_tid = int(next_orig_tid) + int(learned_shift) - 1
                bidx = bisect.bisect_left(valid_tids, lo_tid)
                if bidx >= len(valid_tids) or valid_tids[bidx] > hi_tid:
                    continue
                fb_entry = dict(fb_entry)
                fb_entry["tid"] = int(valid_tids[bidx])
                fb_entry["shift"] = int(learned_shift)
                fb_entry.pop("endTid", None)
                fb_entry["spanFrames"] = 1
                _apply_burst_span(
                    orig_tid,
                    cidx,
                    bidx,
                    int(learned_shift),
                    fb_entry,
                    next_orig_tid=next_orig_tid,
                )
                verified_pairs.append((k, fb_entry))

        if probed_shifts and ambiguous_burst_entries:
            dropped_amb_ids: set[int] = set()
            for (
                orig_tid,
                cidx,
                _chosen_idx,
                next_orig_tid,
                amb_local_drift,
                amb_entry,
            ) in ambiguous_burst_entries:
                lo_tid = int(orig_tid) + int(learned_shift)
                hi_tid = (
                    int(burst_end_by_start[orig_tid])
                    if (burst_end_by_start and orig_tid in burst_end_by_start)
                    else int(orig_tid)
                ) + int(learned_shift)
                if next_orig_tid is not None and hi_tid >= int(next_orig_tid) + int(learned_shift):
                    hi_tid = int(next_orig_tid) + int(learned_shift) - 1
                bidx = bisect.bisect_left(valid_tids, lo_tid)
                if bidx >= len(valid_tids) or valid_tids[bidx] > hi_tid:
                    dropped_amb_ids.add(id(amb_entry))
                    continue
                old_tid = int(amb_entry["tid"])
                new_tid = int(valid_tids[bidx])
                amb_entry["tid"] = new_tid
                amb_entry["shift"] = int(learned_shift)
                amb_entry.pop("endTid", None)
                amb_entry["spanFrames"] = 1
                _apply_burst_span(
                    orig_tid,
                    cidx,
                    bidx,
                    int(learned_shift),
                    amb_entry,
                    next_orig_tid=next_orig_tid,
                )
                if new_tid != old_tid:
                    if new_tid not in frames_by_tid:
                        _load_tids([new_tid])
                    if new_tid in frames_by_tid:
                        _, s_new = _score_at(bidx, amb_local_drift)
                        if s_new >= hit_ratio:
                            amb_entry["verified"] = True
                            amb_entry["inferred"] = False
                            amb_entry["snr"] = round(float(s_new), 2)
                        else:
                            amb_entry["verified"] = False
                            amb_entry["inferred"] = True
                            amb_entry["snr"] = round(float(s_new), 2)
                    else:
                        amb_entry["verified"] = False
                        amb_entry["inferred"] = True
                        amb_entry["snr"] = None
            if dropped_amb_ids:
                verified_pairs = [
                    (k, e) for k, e in verified_pairs if id(e) not in dropped_amb_ids
                ]

        if verified_pairs:
            verified_pairs.sort(key=lambda item: item[0])
            result = [item[1] for item in verified_pairs]
        elif fallback_pairs:
            # No detector lag was verified; keep only unverified entries that overlap
            # the unshifted trigger/burst window so lag-only overlaps on dark runs drop cleanly.
            filtered_fb: list[tuple[int, dict[str, Any]]] = []
            for k, fb_entry in fallback_pairs:
                orig_tid, _ = center_indices[k]
                if burst_end_by_start and orig_tid in burst_end_by_start:
                    b_end = int(burst_end_by_start[orig_tid])
                    bidx = bisect.bisect_left(valid_tids, orig_tid)
                    if bidx >= len(valid_tids) or valid_tids[bidx] > b_end:
                        continue
                elif orig_tid not in tid_to_idx:
                    continue
                filtered_fb.append((k, fb_entry))
            if filtered_fb:
                filtered_fb.sort(key=lambda item: item[0])
                result = [item[1] for item in filtered_fb]
            else:
                result = []
        else:
            result = _build_unverified_fallback(None)
        # Ensure no shifted burst endTid overlaps or consumes the next shot's chosen start.
        for idx_r in range(len(result) - 1):
            cur_e = result[idx_r]
            nxt_tid = int(result[idx_r + 1]["tid"])
            cur_end = cur_e.get("endTid")
            if cur_end is not None and int(cur_end) >= nxt_tid:
                cur_tid = int(cur_e["tid"])
                start_i = bisect.bisect_left(valid_tids, cur_tid)
                stop_i = bisect.bisect_left(valid_tids, nxt_tid)
                if stop_i <= start_i + 1:
                    cur_e.pop("endTid", None)
                    cur_e["spanFrames"] = 1
                else:
                    cur_e["endTid"] = int(valid_tids[stop_i - 1])
                    cur_e["spanFrames"] = int(stop_i - start_i)
        # Seed `_frame_cache` (and Tier-2 disk cache) with an owned copy of the first shot frame if we read it at full res.
        if result:
            first_tid = int(result[0]["tid"])
            cached_full = full_by_tid.get(first_tid)
            if cached_full is not None:
                pulse_key = 0 if self.pulse_mode == "step" else None
                try:
                    seeded_frame, summed_pulses = self._reduce_frame_array(
                        cached_full, pulse_key, self.pulse_mode
                    )
                except ValueError:
                    seeded_frame, summed_pulses = None, 0
                if seeded_frame is not None:
                    fkey = (self.selected_source, first_tid, pulse_key, self.pulse_mode)
                    if len(self._frame_cache) >= _FRAME_CACHE_MAX:
                        oldest = next(iter(self._frame_cache))
                        del self._frame_cache[oldest]
                    owned_full = (
                        seeded_frame.copy()
                        if seeded_frame.base is not None
                        else seeded_frame
                    )
                    if owned_full.flags.c_contiguous:
                        owned_full.setflags(write=False)
                    self._frame_cache[fkey] = (owned_full, summed_pulses)
                    disk_scope = self._disk_cache_scope()
                    if disk_scope is not None:
                        self._disk_put_array(
                            "frame",
                            [disk_scope, self.selected_source, first_tid, pulse_key, self.pulse_mode],
                            owned_full,
                            {"summed_pulses": summed_pulses},
                            shareable=True,
                        )
        self._shot_check_cache[cache_key] = result
        return result

    def _apply_run_modes(self, req: dict[str, Any]) -> None:
        # A newly selected mode wins. Older projects can request both at
        # once, in which case retain the run average without subtraction.
        patch = req.get("autoDark")
        if not isinstance(patch, dict):
            patch = {}
        if "averageRun" in req:
            self.average_run = bool(req["averageRun"])
        elif patch.get("enabled"):
            self.average_run = False
        if self.average_run:
            self.auto_dark["enabled"] = False
        elif "enabled" in patch:
            self.auto_dark["enabled"] = bool(patch["enabled"])
        if "frames" in patch:
            self.auto_dark["frames"] = _clamp_int(
                patch["frames"], 1, _MAX_DARK_FRAMES, 10
            )

    def _first_shot_train_id(self) -> int | None:
        ch = str(self.pp_config.get("channel") or "")
        if not ch or "::" not in ch or ch not in self.pp_channels or not self.run_obj:
            return None
        offset = _clamp_int(
            self.pp_config.get("offset", 0),
            -_MAX_PP_OFFSET,
            _MAX_PP_OFFSET,
            0,
        )
        cache_key = (ch, offset)
        if cache_key in self._first_shot_tid_cache:
            return self._first_shot_tid_cache[cache_key]
        try:
            pp_src, pp_key = ch.split("::", 1)
            pp_kd = self.run_obj[pp_src, pp_key]
            pp_tids = pp_kd.train_id_coordinates()
            pp_vals = pp_kd.ndarray()
            n_trains_aux, rep_mode_aux = _read_pp_sequence_aux(
                self.run_obj, pp_src, pp_key, pp_tids
            )
            transitions = detect_pulse_picker_transitions(
                pp_tids,
                pp_vals,
                offset=offset,
                window=0,
                channel=ch,
                number_of_trains=n_trains_aux,
                rep_mode_data=rep_mode_aux,
            )
            result = int(transitions[0][0]) if transitions else None
            self._first_shot_tid_cache[cache_key] = result
            return result
        except Exception:
            return None

    def _clear_probed_dark_for_source(self, source: str) -> None:
        for k in [k for k in self._probed_dark_planes if k[0] == source]:
            self._probed_dark_planes.pop(k, None)

    @staticmethod
    def _reduce_frame_array(
        arr: np.ndarray, pulse_idx: int | None, pulse_mode: str
    ) -> tuple[np.ndarray, int]:
        """Reduce a single train array to `(frame2d, summed_pulses)` with exact
        dtype semantics shared between `_read_frame` and probe-seeding."""
        if arr.ndim == 2:
            return arr, 1
        if arr.ndim == 3:
            if arr.shape[0] == 0:
                raise ValueError("Train contains 0 frames.")
            if pulse_idx is None:
                if pulse_mode == "sum":
                    return np.sum(arr, axis=0, dtype=np.float32), int(arr.shape[0])
                return np.mean(arr, axis=0, dtype=np.float32), 1
            p = min(max(0, pulse_idx), arr.shape[0] - 1)
            return arr[p], 1
        if arr.ndim == 4:
            if arr.shape[0] == 0 or arr.shape[1] == 0:
                raise ValueError("Train contains 0 frames.")
            block = arr.reshape(-1, arr.shape[-2], arr.shape[-1])
            if pulse_idx is None:
                if pulse_mode == "sum":
                    return np.sum(block, axis=0, dtype=np.float32), int(block.shape[0])
                return np.mean(block, axis=0, dtype=np.float32), 1
            p = min(max(0, pulse_idx), block.shape[0] - 1)
            return block[p], 1
        raise ValueError(f"Unsupported detector array shape {arr.shape}")

    def _lookup_cached_dark(
        self,
        *,
        skip_disk_if_token: bool = False,
    ) -> tuple[
        tuple[str, int, str, int, str],
        list[Any] | None,
        tuple[np.ndarray, int, str] | None,
    ]:
        n_dark = _clamp_int(self.auto_dark.get("frames", 10), 1, _MAX_DARK_FRAMES, 10)
        pp_ch = str(self.pp_config.get("channel") or "")
        pp_off = _clamp_int(
            self.pp_config.get("offset", 0), -_MAX_PP_OFFSET, _MAX_PP_OFFSET, 0
        )
        estimator_tag = "trimmed_mean_v2"
        cache_key = (self.selected_source, n_dark, pp_ch, pp_off, estimator_tag)
        cached = self._dark_cache.get(cache_key)
        if cached is not None:
            if isinstance(self._dark_cache, OrderedDict):
                self._dark_cache.move_to_end(cache_key)
            return cache_key, None, cached

        disk_scope = self._disk_cache_scope()
        disk_key = (
            [disk_scope, self.selected_source, n_dark, pp_ch, pp_off, estimator_tag]
            if disk_scope is not None
            else None
        )
        if skip_disk_if_token and self._dark_miss_token == (cache_key, disk_key):
            self._dark_miss_token = None
            return cache_key, disk_key, None
        if disk_key is not None:
            disk_hit = self._disk_get_array("dark", disk_key, shareable=True)
            if disk_hit is not None:
                try:
                    arr_d, meta_d = disk_hit
                    if arr_d.ndim == 2:
                        result = (
                            arr_d,
                            int(meta_d.get("used", 0)),
                            str(meta_d.get("basis", "first")),
                        )
                        if len(self._dark_cache) >= _DARK_CACHE_MAX:
                            oldest = next(iter(self._dark_cache))
                            del self._dark_cache[oldest]
                        self._dark_cache[cache_key] = result
                        self._dark_miss_token = None
                        self._enforce_cache_budgets()
                        return cache_key, disk_key, result
                except Exception:
                    pass
        return cache_key, disk_key, None

    def _get_dark_frame(
        self, src_meta: dict[str, Any]
    ) -> tuple[np.ndarray, int, str] | None:
        if not self.run_obj:
            return None
        cache_key, disk_key, cached = self._lookup_cached_dark(skip_disk_if_token=True)
        if cached is not None:
            self._clear_probed_dark_for_source(self.selected_source)
            return cached
        n_dark = cache_key[1]
        estimator_tag = cache_key[4]

        try:
            kd = self.run_obj[src_meta["source"], src_meta["key"]]
            source_tids = [int(t) for t in kd.train_ids]
            raw_counts = _fast_data_counts(kd, source_tids)
            if raw_counts:
                source_tids = [tid for tid in source_tids if tid in raw_counts]
            if not source_tids:
                return None

            first_shot_tid = self._first_shot_train_id()
            basis = "first"
            selected_tids: list[int] = []
            if first_shot_tid is not None:
                cut = next(
                    (i for i, tid in enumerate(source_tids) if tid >= first_shot_tid),
                    len(source_tids),
                )
                if cut == 0:
                    # No pre-shot dark trains exist; never subtract a known shot frame.
                    return None
                basis = "pre-shot"
                # Leave a 2-train guard right before the shot when enough pre-shot trains exist.
                end = cut - 2 if cut > 2 else cut
                start = max(0, end - n_dark)
                selected_tids = source_tids[start:end]
            else:
                basis = "first"
                selected_tids = source_tids[: min(n_dark, len(source_tids))]

            if not selected_tids:
                return None

            # Unified streaming outlier-rejecting trimmed-mean dark estimator:
            # for valid >= 3, computes (sum - max - min) / (valid - 2), which is the
            # exact median for valid == 3 and symmetric 1-min/1-max trimmed mean for
            # valid >= 4. Streaming (acc_sum, acc_min, acc_max, acc_valid) guarantees
            # identical results regardless of chunk size, preloading, or buffer cap.
            acc_sum: np.ndarray | None = None
            acc_min: np.ndarray | None = None
            acc_max: np.ndarray | None = None
            acc_valid: np.ndarray | None = None
            used = 0
            expected_shape: tuple[int, int] | None = None

            def _merge_chunk_stats(
                c_sum: np.ndarray,
                c_min: np.ndarray,
                c_max: np.ndarray,
                c_valid: np.ndarray | int,
                *,
                take_ownership: bool = False,
            ) -> None:
                nonlocal acc_sum, acc_min, acc_max, acc_valid
                if acc_sum is None:
                    if take_ownership:
                        acc_sum = c_sum
                        acc_min = c_min
                        acc_max = c_max
                    else:
                        acc_sum = np.array(c_sum, dtype=np.float64, copy=True)
                        acc_min = np.array(c_min, dtype=np.float64, copy=True)
                        acc_max = np.array(c_max, dtype=np.float64, copy=True)
                    if isinstance(c_valid, np.ndarray):
                        acc_valid = (
                            c_valid
                            if take_ownership
                            else np.array(c_valid, dtype=np.uint32, copy=True)
                        )
                    else:
                        acc_valid = None
                else:
                    acc_sum += c_sum
                    np.minimum(acc_min, c_min, out=acc_min)
                    np.maximum(acc_max, c_max, out=acc_max)
                    if isinstance(c_valid, np.ndarray):
                        if acc_valid is None:
                            acc_valid = np.full(acc_sum.shape, used, dtype=np.uint32)
                        acc_valid += c_valid
                    elif acc_valid is not None:
                        acc_valid += int(c_valid)

            def _accumulate_trimmed_chunk(
                chunk_arr: np.ndarray,
                *,
                finite_mask: np.ndarray | None = None,
            ) -> None:
                nonlocal used, acc_valid
                chunk_n = int(chunk_arr.shape[0])
                is_float = bool(np.issubdtype(chunk_arr.dtype, np.floating))
                if finite_mask is not None:
                    has_nonfinite = True
                else:
                    has_nonfinite = is_float and not bool(np.isfinite(chunk_arr).all())
                    finite_mask = np.isfinite(chunk_arr) if has_nonfinite else None
                if has_nonfinite and finite_mask is not None:
                    c_valid = np.count_nonzero(finite_mask, axis=0).astype(
                        np.uint32, copy=False
                    )
                    c_sum = np.sum(
                        np.where(finite_mask, chunk_arr, 0.0), axis=0, dtype=np.float64
                    )
                    c_min = np.min(
                        np.where(finite_mask, chunk_arr, np.inf), axis=0
                    ).astype(np.float64, copy=False)
                    c_max = np.max(
                        np.where(finite_mask, chunk_arr, -np.inf), axis=0
                    ).astype(np.float64, copy=False)
                    _merge_chunk_stats(c_sum, c_min, c_max, c_valid)
                elif chunk_arr.size >= 4_000_000:
                    h, w = int(chunk_arr.shape[1]), int(chunk_arr.shape[2])
                    n_workers = min(8, os.cpu_count() or 4, h)
                    step = (h + n_workers - 1) // n_workers
                    if acc_sum is None:
                        c_sum_out = np.empty((h, w), dtype=np.float64)
                        c_min_out = np.empty((h, w), dtype=np.float64)
                        c_max_out = np.empty((h, w), dtype=np.float64)

                        def _init_strip(r0: int) -> None:
                            r1 = min(h, r0 + step)
                            sub_s = chunk_arr[:, r0:r1, :]
                            c_sum_out[r0:r1, :] = sub_s.sum(axis=0, dtype=np.float64)
                            c_min_out[r0:r1, :] = sub_s.min(axis=0)
                            c_max_out[r0:r1, :] = sub_s.max(axis=0)

                        list(_get_dark_executor().map(_init_strip, range(0, h, step)))
                        _merge_chunk_stats(
                            c_sum_out, c_min_out, c_max_out, chunk_n, take_ownership=True
                        )
                    else:
                        def _merge_strip(r0: int) -> None:
                            r1 = min(h, r0 + step)
                            sub_s = chunk_arr[:, r0:r1, :]
                            acc_sum[r0:r1, :] += sub_s.sum(axis=0, dtype=np.float64)
                            np.minimum(
                                acc_min[r0:r1, :],
                                sub_s.min(axis=0),
                                out=acc_min[r0:r1, :],
                            )
                            np.maximum(
                                acc_max[r0:r1, :],
                                sub_s.max(axis=0),
                                out=acc_max[r0:r1, :],
                            )

                        list(_get_dark_executor().map(_merge_strip, range(0, h, step)))
                        if acc_valid is not None:
                            acc_valid += chunk_n
                else:
                    c_sum = np.sum(chunk_arr, axis=0, dtype=np.float64)
                    c_min = np.min(chunk_arr, axis=0).astype(np.float64, copy=False)
                    c_max = np.max(chunk_arr, axis=0).astype(np.float64, copy=False)
                    _merge_chunk_stats(c_sum, c_min, c_max, chunk_n)
                used += chunk_n

            fused_dark: np.ndarray | None = None
            preloaded = self._probed_dark_planes.pop(
                (self.selected_source, tuple(selected_tids)), None
            )
            if preloaded is not None and preloaded.ndim == 2:
                expected_shape = (int(preloaded.shape[0]), int(preloaded.shape[1]))
                fused_dark = preloaded
                used = len(selected_tids)
                del preloaded
            elif (
                preloaded is not None
                and preloaded.ndim == 3
                and int(preloaded.shape[0]) == len(selected_tids)
            ):
                expected_shape = (int(preloaded.shape[1]), int(preloaded.shape[2]))
                fused_dark, pre_mask = _compute_fused_trimmed_dark(preloaded)
                if fused_dark is not None:
                    used = int(preloaded.shape[0])
                else:
                    _accumulate_trimmed_chunk(preloaded, finite_mask=pre_mask)
                del preloaded
            else:
                single_shot = len(selected_tids) <= _DARK_CHUNK_TRAINS
                for start_i in range(0, len(selected_tids), _DARK_CHUNK_TRAINS):
                    chunk_tids = selected_tids[start_i : start_i + _DARK_CHUNK_TRAINS]
                    sub = kd.select_trains(extra_data.by_id[chunk_tids])
                    arr = np.asarray(sub.ndarray())
                    if arr.size == 0:
                        continue
                    if arr.ndim == 2:
                        chunk_planes = arr[np.newaxis, :, :]
                    elif arr.ndim == 3:
                        chunk_planes = arr
                    elif arr.ndim == 4:
                        chunk_planes = arr.reshape(-1, arr.shape[2], arr.shape[3])
                    else:
                        return None
                    if chunk_planes.shape[0] == 0:
                        continue
                    plane_shape = (int(chunk_planes.shape[1]), int(chunk_planes.shape[2]))
                    if expected_shape is None:
                        expected_shape = plane_shape
                    elif expected_shape != plane_shape:
                        return None
                    c_mask: np.ndarray | None = None
                    if single_shot and used == 0:
                        fused_dark, c_mask = _compute_fused_trimmed_dark(chunk_planes)
                        if fused_dark is not None:
                            used = int(chunk_planes.shape[0])
                            continue
                    _accumulate_trimmed_chunk(chunk_planes, finite_mask=c_mask)

            if fused_dark is not None:
                dark2d = fused_dark
            else:
                if used <= 0 or acc_sum is None or acc_min is None or acc_max is None:
                    return None

                if acc_valid is None:
                    if used >= 3:
                        dark2d = ((acc_sum - acc_max - acc_min) / float(used - 2)).astype(
                            np.float32
                        )
                    else:
                        dark2d = (acc_sum / float(used)).astype(np.float32)
                else:
                    with np.errstate(divide="ignore", invalid="ignore"):
                        out = np.full(acc_sum.shape, np.nan, dtype=np.float64)
                        m3 = acc_valid >= 3
                        if np.any(m3):
                            out[m3] = (acc_sum[m3] - acc_max[m3] - acc_min[m3]) / (
                                acc_valid[m3] - 2
                            )
                        m12 = (acc_valid == 1) | (acc_valid == 2)
                        if np.any(m12):
                            out[m12] = acc_sum[m12] / acc_valid[m12]
                    dark2d = out.astype(np.float32)
        finally:
            self._clear_probed_dark_for_source(self.selected_source)

        if dark2d.flags.c_contiguous:
            dark2d.setflags(write=False)
        result = (dark2d, used, basis)
        if len(self._dark_cache) >= _DARK_CACHE_MAX:
            oldest = next(iter(self._dark_cache))
            del self._dark_cache[oldest]
        self._dark_cache[cache_key] = result
        self._dark_miss_token = None
        if disk_key is not None:
            self._disk_put_array(
                "dark",
                disk_key,
                dark2d,
                {"used": used, "basis": basis, "estimator": estimator_tag},
                shareable=True,
            )
        self._enforce_cache_budgets()
        return result

    @staticmethod
    def _group_chunk_by_train(
        chunk_tids: list[int], sub: Any, arr: np.ndarray
    ) -> list[tuple[int, np.ndarray]]:
        """Return ordered `(train_id, planes_3d)` groups from an EXtra-data chunk."""
        if arr.size == 0:
            return []
        if arr.ndim == 2:
            tid = int(chunk_tids[0]) if chunk_tids else 0
            return [(tid, arr[np.newaxis, ...])]
        if arr.ndim == 3:
            n_entries = int(arr.shape[0])
            if n_entries == 0:
                return []
            coords: list[int] | None = None
            if hasattr(sub, "train_id_coordinates"):
                try:
                    raw_coords = [int(t) for t in sub.train_id_coordinates()]
                    if len(raw_coords) == n_entries:
                        coords = raw_coords
                except Exception:
                    coords = None
            if coords is None:
                if len(chunk_tids) == n_entries:
                    coords = [int(t) for t in chunk_tids]
                else:
                    tid = int(chunk_tids[0]) if chunk_tids else 0
                    return [(tid, arr)]
            groups: dict[int, list[int]] = {}
            for i, tid in enumerate(coords):
                groups.setdefault(tid, []).append(i)
            out: list[tuple[int, np.ndarray]] = []
            for tid, idxs in groups.items():
                if len(idxs) == 1:
                    i0 = idxs[0]
                    out.append((tid, arr[i0 : i0 + 1]))
                elif idxs[-1] - idxs[0] + 1 == len(idxs):
                    out.append((tid, arr[idxs[0] : idxs[-1] + 1]))
                else:
                    out.append((tid, arr[idxs]))
            return out
        if arr.ndim == 4:
            if arr.shape[0] == 0 or arr.shape[1] == 0:
                return []
            n_entries = int(arr.shape[0])
            coords = None
            if hasattr(sub, "train_id_coordinates"):
                try:
                    raw_coords = [int(t) for t in sub.train_id_coordinates()]
                    if len(raw_coords) == n_entries:
                        coords = raw_coords
                except Exception:
                    coords = None
            if coords is None:
                if len(chunk_tids) == n_entries:
                    coords = [int(t) for t in chunk_tids]
                else:
                    coords = list(range(n_entries))
            groups = {}
            for i, tid in enumerate(coords):
                groups.setdefault(tid, []).append(i)
            h, w = int(arr.shape[-2]), int(arr.shape[-1])
            out = []
            for tid, idxs in groups.items():
                if len(idxs) == 1:
                    out.append((tid, arr[idxs[0]]))
                elif idxs[-1] - idxs[0] + 1 == len(idxs):
                    out.append((tid, arr[idxs[0] : idxs[-1] + 1].reshape(-1, h, w)))
                else:
                    out.append((tid, arr[idxs].reshape(-1, h, w)))
            return out
        raise ValueError(f"Unsupported detector array shape {arr.shape}")

    @staticmethod
    def _accumulate_2d(
        acc: np.ndarray | None,
        valid_counts: np.ndarray | None,
        used_items: int,
        plane2d: np.ndarray,
        is_float: bool,
    ) -> tuple[np.ndarray, np.ndarray | None]:
        """Accumulate one 2D image into `(acc, valid_counts)` without allocating 3D copies."""
        if acc is not None and acc.shape != plane2d.shape:
            raise ValueError(
                f"Inconsistent frame shapes in run: {acc.shape} vs {plane2d.shape}"
            )
        if not is_float:
            if acc is None:
                acc = np.array(plane2d, dtype=np.float64, copy=True)
            else:
                acc += plane2d
                if valid_counts is not None:
                    valid_counts += 1
            return acc, valid_counts
        finite = np.isfinite(plane2d)
        if finite.all():
            if acc is None:
                acc = np.array(plane2d, dtype=np.float64, copy=True)
            else:
                acc += plane2d
                if valid_counts is not None:
                    valid_counts += 1
            return acc, valid_counts
        if acc is None:
            acc = np.zeros(plane2d.shape, dtype=np.float64)
            valid_counts = np.zeros(plane2d.shape, dtype=np.int64)
        elif valid_counts is None:
            valid_counts = np.full(acc.shape, used_items, dtype=np.int64)
        acc[finite] += plane2d[finite]
        valid_counts[finite] += 1
        return acc, valid_counts

    @staticmethod
    def _reduce_train_planes(
        planes: np.ndarray, mode: str, is_float: bool
    ) -> np.ndarray:
        """Reduce all pulses in one train to a 2D float64 image (`mean` or `sum`)."""
        n_planes = int(planes.shape[0])
        if n_planes == 1:
            return planes[0].astype(np.float64, copy=False)
        t_sum = np.sum(planes, axis=0, dtype=np.float64)
        if not is_float or np.isfinite(t_sum).all():
            return t_sum if mode == "sum" else (t_sum / float(n_planes))
        t_acc = np.zeros(t_sum.shape, dtype=np.float64)
        t_cnt = np.zeros(t_sum.shape, dtype=np.int64)
        for p in range(n_planes):
            plane = planes[p]
            finite = np.isfinite(plane)
            if finite.all():
                t_acc += plane
                t_cnt += 1
            else:
                t_acc[finite] += plane[finite]
                t_cnt[finite] += 1
        out = np.full(t_sum.shape, np.nan, dtype=np.float64)
        mask = t_cnt > 0
        if mode == "sum":
            # Scale partial-NaN train pixels to the train's pulse count so transient NaNs
            # do not bias the train sum downward.
            out[mask] = (t_acc[mask] / t_cnt[mask]) * float(n_planes)
        else:
            out[mask] = t_acc[mask] / t_cnt[mask]
        return out

    def _compute_average_frame(
        self, src_meta: dict[str, Any]
    ) -> tuple[np.ndarray, int, int, float, frozenset[int]]:
        """Compute (and cache) the mean 2D image across all active frames in the run."""
        if not self.run_obj or not self.frame_entries:
            raise ValueError(
                "No frames available to average for the selected source."
            )
        selected_tids = list(dict.fromkeys(entry[0] for entry in self.frame_entries))
        cache_key = (self.selected_source, self.pulse_mode, tuple(selected_tids))
        cached = self._average_cache.get(cache_key)
        if cached is not None:
            if isinstance(self._average_cache, OrderedDict):
                self._average_cache.move_to_end(cache_key)
            return cached

        disk_scope = self._disk_cache_scope()
        disk_key = (
            [disk_scope, self.selected_source, self.pulse_mode, selected_tids]
            if disk_scope is not None
            else None
        )
        if disk_key is not None:
            disk_hit = self._disk_get_array("avg", disk_key, shareable=True)
            if disk_hit is not None:
                try:
                    arr_a, meta_a = disk_hit
                    if arr_a.ndim == 2:
                        result = (
                            arr_a,
                            int(meta_a.get("used_planes", 0)),
                            int(meta_a.get("used_trains", 0)),
                            float(meta_a.get("dark_scale", 1.0)),
                            frozenset(int(t) for t in meta_a.get("contributing_tids", ())),
                        )
                        if len(self._average_cache) >= _AVERAGE_CACHE_MAX:
                            oldest = next(iter(self._average_cache))
                            del self._average_cache[oldest]
                        self._average_cache[cache_key] = result
                        self._enforce_cache_budgets()
                        return result
                except Exception:
                    pass

        # Bound chunk reads by memory budget so high-pulse-count 4D trains (e.g.
        # 128 pulses/train float32) never exhaust JupyterHub memory.
        shape = src_meta.get("shape") or [0, 0]
        h_est = int(shape[0]) if len(shape) >= 2 else 0
        w_est = int(shape[1]) if len(shape) >= 2 else 0
        pulses_hint = max(1, int(src_meta.get("pulsesPerEntry") or 1))
        try:
            itemsize = int(np.dtype(src_meta.get("dtype") or "float32").itemsize)
        except Exception:
            itemsize = 4
        est_train_bytes = h_est * w_est * pulses_hint * itemsize
        if est_train_bytes > 0:
            chunk_trains = max(
                1, min(_AVG_CHUNK_TRAINS, _AVG_CHUNK_MAX_BYTES // est_train_bytes)
            )
        else:
            chunk_trains = _AVG_CHUNK_TRAINS

        kd = self.run_obj[src_meta["source"], src_meta["key"]]
        acc: np.ndarray | None = None
        valid_counts: np.ndarray | None = None
        used_planes = 0
        used_trains = 0
        used_items = 0
        contributing_tids: set[int] = set()
        per_train_mode = self.pulse_mode in ("mean", "sum")

        for start_i in range(0, len(selected_tids), chunk_trains):
            chunk_tids = selected_tids[start_i : start_i + chunk_trains]
            sub = kd.select_trains(extra_data.by_id[chunk_tids])
            arr = np.asarray(sub.ndarray())
            train_groups = self._group_chunk_by_train(chunk_tids, sub, arr)
            if not train_groups:
                continue

            is_float = np.issubdtype(arr.dtype, np.floating)
            all_single_plane = all(int(tp.shape[0]) == 1 for _, tp in train_groups)

            # Fast chunk path for 1-plane-per-train data (e.g. Varex) or pulse_mode="step"
            # when we haven't seen NaNs yet (or integer data, which cannot have NaNs).
            if (not per_train_mode or all_single_plane) and (
                not is_float or valid_counts is None
            ):
                if arr.ndim == 2:
                    flat_planes = arr[np.newaxis, ...]
                elif arr.ndim == 3:
                    flat_planes = arr
                else:
                    flat_planes = arr.reshape(-1, arr.shape[-2], arr.shape[-1])
                n_chunk_planes = int(flat_planes.shape[0])
                chunk_sum = np.sum(flat_planes, axis=0, dtype=np.float64)
                if not is_float or np.isfinite(chunk_sum).all():
                    if acc is None:
                        acc = np.array(chunk_sum, dtype=np.float64, copy=True)
                    else:
                        if acc.shape != chunk_sum.shape:
                            raise ValueError(
                                f"Inconsistent frame shapes in run: {acc.shape} vs {chunk_sum.shape}"
                            )
                        acc += chunk_sum
                        if valid_counts is not None:
                            valid_counts += n_chunk_planes
                    used_planes += n_chunk_planes
                    used_trains += len(train_groups)
                    used_items += n_chunk_planes
                    for tid, _ in train_groups:
                        contributing_tids.add(tid)
                    continue

            # Memory-safe 2D plane/train accumulation (no 3D NaN copies; exact per-train
            # weighting for `mean` and `sum` when pulse counts vary across trains).
            for tid, t_planes in train_groups:
                n_t_planes = int(t_planes.shape[0])
                if n_t_planes == 0:
                    continue
                if per_train_mode:
                    train_img = self._reduce_train_planes(
                        t_planes, self.pulse_mode, is_float
                    )
                    acc, valid_counts = self._accumulate_2d(
                        acc, valid_counts, used_items, train_img, True
                    )
                    used_items += 1
                else:
                    for p in range(n_t_planes):
                        acc, valid_counts = self._accumulate_2d(
                            acc, valid_counts, used_items, t_planes[p], is_float
                        )
                        used_items += 1
                used_planes += n_t_planes
                used_trains += 1
                contributing_tids.add(tid)

        if acc is None or used_items <= 0 or used_planes <= 0:
            raise ValueError("No valid frames available to average.")

        if valid_counts is not None:
            avg = np.full(acc.shape, np.nan, dtype=np.float64)
            mask = valid_counts > 0
            avg[mask] = acc[mask] / valid_counts[mask]
            avg2d = avg.astype(np.float32)
        else:
            avg2d = (acc / float(used_items)).astype(np.float32)

        if self.pulse_mode == "sum" and used_trains > 0 and used_planes > used_trains:
            dark_scale = float(used_planes) / float(used_trains)
        else:
            dark_scale = 1.0

        if avg2d.flags.c_contiguous:
            avg2d.setflags(write=False)
        result = (
            avg2d,
            used_planes,
            used_trains,
            dark_scale,
            frozenset(contributing_tids),
        )
        if len(self._average_cache) >= _AVERAGE_CACHE_MAX:
            oldest = next(iter(self._average_cache))
            del self._average_cache[oldest]
        self._average_cache[cache_key] = result
        if disk_key is not None:
            self._disk_put_array(
                "avg",
                disk_key,
                avg2d,
                {
                    "used_planes": used_planes,
                    "used_trains": used_trains,
                    "dark_scale": dark_scale,
                    "contributing_tids": sorted(contributing_tids),
                },
                shareable=True,
            )
        self._enforce_cache_budgets()
        return result

    def _read_frame(
        self, frame_index: int, *, no_write_npy: bool = False, copy_dark: bool = False
    ) -> dict[str, Any]:
        if not self.frame_entries:
            raise ValueError(
                "No frames available for the selected source (check Pulse Picker filter)."
            )
        idx = max(0, min(int(frame_index), len(self.frame_entries) - 1))
        self.current_frame = idx
        tid, pulse_idx, pulses_in_train, shot_num = self.frame_entries[idx]

        src_meta = next(
            s for s in self.sources if s["dataset"] == self.selected_source
        )
        avg_frames = 0
        avg_trains = 0
        avg_shots = 0
        if self.average_run:
            (
                frame2d,
                avg_frames,
                avg_trains,
                dark_scale,
                contributing_tids,
            ) = self._compute_average_frame(src_meta)
            avg_shots = len(
                {
                    entry[3]
                    for entry in self.frame_entries
                    if entry[3] is not None and entry[0] in contributing_tids
                }
            )
        else:
            frame_key = (self.selected_source, tid, pulse_idx, self.pulse_mode)
            cached_entry = self._frame_cache.get(frame_key)
            if cached_entry is not None:
                if isinstance(self._frame_cache, OrderedDict):
                    self._frame_cache.move_to_end(frame_key)
                frame2d, summed_pulses = cached_entry
            else:
                disk_scope = self._disk_cache_scope()
                disk_frame_key = (
                    [disk_scope, self.selected_source, tid, pulse_idx, self.pulse_mode]
                    if disk_scope is not None
                    else None
                )
                is_shot_frame = shot_num is not None
                disk_hit = (
                    self._disk_get_array(
                        "frame", disk_frame_key, shareable=is_shot_frame
                    )
                    if disk_frame_key is not None
                    else None
                )
                disk_loaded: tuple[np.ndarray, int] | None = None
                if disk_hit is not None:
                    try:
                        owned_frame, meta_f = disk_hit
                        if owned_frame.ndim == 2:
                            disk_loaded = (owned_frame, int(meta_f.get("summed_pulses", 1)))
                    except Exception:
                        disk_loaded = None
                if disk_loaded is not None:
                    owned_frame, summed_pulses = disk_loaded
                    if len(self._frame_cache) >= _FRAME_CACHE_MAX:
                        oldest = next(iter(self._frame_cache))
                        del self._frame_cache[oldest]
                    self._frame_cache[frame_key] = (owned_frame, summed_pulses)
                    self._enforce_cache_budgets()
                    frame2d = owned_frame
                else:
                    kd = self.run_obj[src_meta["source"], src_meta["key"]]
                    sub = kd.select_trains(extra_data.by_id[[tid]])
                    arr = np.asarray(sub.ndarray())
                    frame2d, summed_pulses = self._reduce_frame_array(
                        arr, pulse_idx, self.pulse_mode
                    )

                    # Cache up to _FRAME_CACHE_MAX owned 2D planes (never retain views
                    # into multi-pulse train blocks) so toggling Auto Dark or stepping
                    # back doesn't re-read 16+ MB from GPFS/dCache.
                    owned_frame = frame2d.copy() if frame2d.base is not None else frame2d
                    if owned_frame.flags.c_contiguous:
                        owned_frame.setflags(write=False)
                    if len(self._frame_cache) >= _FRAME_CACHE_MAX:
                        oldest = next(iter(self._frame_cache))
                        del self._frame_cache[oldest]
                    self._frame_cache[frame_key] = (owned_frame, summed_pulses)
                    if disk_frame_key is not None:
                        self._disk_put_array(
                            "frame",
                            disk_frame_key,
                            owned_frame,
                            {"summed_pulses": summed_pulses},
                            shareable=is_shot_frame,
                        )
                    self._enforce_cache_budgets()
                    frame2d = owned_frame
            dark_scale = float(summed_pulses)

        dark_used = 0
        dark_basis = ""
        reference = None
        data_path: str | None = None
        shm_pressure = False
        if not self.average_run and self.auto_dark.get("enabled"):
            dark_info = self._get_dark_frame(src_meta)
            if dark_info is not None:
                dark2d, used, basis = dark_info
                if dark2d.shape == frame2d.shape:
                    dark_used, dark_basis = used, basis
                    reference = dark2d
                    if not copy_dark and not no_write_npy:
                        if frame2d.ndim == 2 and frame2d.size >= _PARALLEL_SUB_MIN_PIXELS:
                            h, w = int(frame2d.shape[0]), int(frame2d.shape[1])
                            scale_f32 = (
                                np.float32(dark_scale) if dark_scale > 1 else None
                            )
                            direct_sub = bool(
                                np.issubdtype(frame2d.dtype, np.integer)
                                or np.issubdtype(frame2d.dtype, np.floating)
                            )

                            def _sub_into(out_buf: np.ndarray) -> None:
                                def _sub_strip(r0: int, r1: int) -> None:
                                    f_strip = (
                                        frame2d[r0:r1, :]
                                        if direct_sub
                                        else frame2d[r0:r1, :].astype(
                                            np.float32, copy=False
                                        )
                                    )
                                    d_strip = dark2d[r0:r1, :]
                                    o_strip = out_buf[r0:r1, :]
                                    if scale_f32 is not None:
                                        np.multiply(
                                            d_strip,
                                            scale_f32,
                                            out=o_strip,
                                            dtype=np.float32,
                                        )
                                        np.subtract(
                                            f_strip,
                                            o_strip,
                                            out=o_strip,
                                            dtype=np.float32,
                                        )
                                    else:
                                        np.subtract(
                                            f_strip,
                                            d_strip,
                                            out=o_strip,
                                            dtype=np.float32,
                                        )

                                _run_parallel_strips(h, _sub_strip)

                            if self.tmp_dir is None:
                                self.tmp_dir = _create_private_temp_dir()
                            mapped_path, shm_pressure = self._write_shm_mmap_npy(
                                (h, w), "<f4", _sub_into
                            )
                            if mapped_path is not None:
                                data_path = mapped_path
                            else:
                                out_sub = np.empty((h, w), dtype=np.float32)
                                _sub_into(out_sub)
                                frame2d = out_sub
                        else:
                            scaled = dark2d * dark_scale if dark_scale > 1 else dark2d
                            frame2d = frame2d.astype(np.float32, copy=False) - scaled

        if copy_dark:
            if reference is None or not dark_used:
                return {"ok": False, "error": "No usable Auto dark for this frame."}
            label = self.display_label
            if self.proposal is not None and self.run_number is not None:
                label = f"p{self.proposal:06d} r{self.run_number:04d}"
            return {
                "ok": True,
                "darkReference": {
                    "path": self._write_frame_npy(reference),
                    "label": f"{label} · {self.locked_label or self.selected_source} · {dark_used} {dark_basis}",
                },
            }

        if data_path is None:
            data_path = (
                ""
                if no_write_npy
                else self._write_frame_npy(frame2d, prefer_fallback=shm_pressure)
            )
        run_idx = next(
            (i for i, r in enumerate(self.sibling_runs) if r["run"] == self.run_number),
            -1,
        )
        if self.average_run:
            file_info_parts = [
                self.display_label,
                src_meta.get("label") or self.selected_source,
            ]
            sum_multipulse = (
                self.pulse_mode == "sum"
                and avg_trains > 0
                and avg_frames > avg_trains
            )
            if (
                self.pp_config.get("enabled")
                and not self.pp_no_shots
                and avg_shots > 0
            ):
                shot_word = "shot" if avg_shots == 1 else "shots"
                if sum_multipulse:
                    train_word = "train" if avg_trains == 1 else "trains"
                    if avg_trains == avg_shots:
                        file_info_parts.append(
                            f"Average ({avg_shots} {shot_word}, sum)"
                        )
                    else:
                        file_info_parts.append(
                            f"Average ({avg_trains} {train_word}, {avg_shots} {shot_word}, sum)"
                        )
                elif avg_frames == avg_shots:
                    file_info_parts.append(f"Average ({avg_shots} {shot_word})")
                else:
                    frame_word = "frame" if avg_frames == 1 else "frames"
                    file_info_parts.append(
                        f"Average ({avg_frames} {frame_word}, {avg_shots} {shot_word})"
                    )
            else:
                if sum_multipulse:
                    train_word = "train" if avg_trains == 1 else "trains"
                    file_info_parts.append(
                        f"Average ({avg_trains} {train_word}, sum)"
                    )
                else:
                    frame_word = "frame" if avg_frames == 1 else "frames"
                    file_info_parts.append(f"Average ({avg_frames} {frame_word})")
        else:
            file_info_parts = [
                self.display_label,
                src_meta.get("label") or self.selected_source,
                f"Train {tid}",
            ]
            if pulses_in_train > 1:
                if pulse_idx is not None:
                    file_info_parts.append(f"Pulse {pulse_idx}/{pulses_in_train}")
                else:
                    file_info_parts.append(
                        f"{self.pulse_mode}({pulses_in_train} pulses)"
                    )
            if shot_num is not None:
                file_info_parts.append(f"Shot {shot_num}/{self.total_shots}")
            if self.auto_dark.get("enabled") and dark_used > 0:
                file_info_parts.append(f"Dark −{dark_used} ({dark_basis})")

        prev_shot_frame: int | None = None
        next_shot_frame: int | None = None
        if shot_num is not None and self.total_shots > 1:
            prev_best_shot: int | None = None
            next_best_shot: int | None = None
            for i, entry in enumerate(self.frame_entries):
                es = entry[3]
                if es is None:
                    continue
                if es < shot_num:
                    if prev_best_shot is None or es > prev_best_shot:
                        prev_best_shot = es
                        prev_shot_frame = i
                elif es > shot_num:
                    if next_best_shot is None or es < next_best_shot:
                        next_best_shot = es
                        next_shot_frame = i

        if self.average_run:
            display_path = (
                str(self.run_dir.with_name(f"{self.run_dir.name}_avg"))
                if self.run_dir
                else f"{self.display_label}_avg"
            )
        else:
            display_path = str(self.run_dir) if self.run_dir else self.display_label

        return {
            "ok": True,
            "dataPath": data_path,
            "displayPath": display_path,
            "fileInfo": " · ".join(file_info_parts),
            "frame": idx,
            "frames": len(self.frame_entries),
            "selectedSource": self.selected_source,
            "sources": [
                {
                    "dataset": s["dataset"],
                    "frames": s["frames"],
                    "shape": s["shape"],
                }
                for s in self.sources
            ],
            "euxfel": {
                "proposal": self.proposal,
                "run": self.run_number,
                "data": self.data_type,
                "openedByPath": self.opened_by_path,
                "label": self.display_label,
                "trainId": tid,
                "pulseIndex": pulse_idx,
                "pulsesInTrain": pulses_in_train,
                "shotIndex": shot_num,
                "totalShots": self.total_shots,
                "prevShotFrame": prev_shot_frame,
                "nextShotFrame": next_shot_frame,
                "frame": idx,
                "frames": len(self.frame_entries),
                "averageRun": self.average_run,
                "darkScale": dark_scale,
                "averageFrames": avg_frames if self.average_run else None,
                "averageTrains": avg_trains if self.average_run else None,
                "averageShots": (
                    avg_shots
                    if (
                        self.average_run
                        and self.pp_config.get("enabled")
                        and not self.pp_no_shots
                        and avg_shots > 0
                    )
                    else None
                ),
                "pulseMode": self.pulse_mode,
                "pulsePicker": dict(self.pp_config),
                "pulsePickerChannels": self.pp_channels,
                "pulsePickerNoShots": self.pp_no_shots,
                "shotCheck": self.shot_checks_by_tid.get(tid),
                "autoDark": {
                    "enabled": bool(self.auto_dark.get("enabled", False)),
                    "frames": int(self.auto_dark.get("frames", 10)),
                    "usedFrames": dark_used,
                    "basis": dark_basis,
                },
                "selectedSource": self.selected_source,
                "detectorLock": self.detector_lock,
                "lockedLabel": self.locked_label,
                "sources": [
                    {
                        "dataset": s["dataset"],
                        "label": s.get("label") or s["dataset"],
                        "detector": s.get("detector") or "other",
                        "category": s.get("category") or "other",
                        "frames": s["frames"],
                        "shape": s["shape"],
                        "calibrated": bool(s.get("calibrated", False)),
                    }
                    for s in self.sources
                ],
                "siblingRuns": [
                    {
                        "run": r["run"],
                        "name": r["name"],
                        **({"hasVarex": bool(r["hasVarex"])} if r.get("hasVarex") is not None else {}),
                        **({"hasJungfrau": bool(r["hasJungfrau"])} if r.get("hasJungfrau") is not None else {}),
                    }
                    for r in self.sibling_runs
                ],
                "hasPrevRun": run_idx > 0,
                "hasNextRun": run_idx >= 0 and run_idx + 1 < len(self.sibling_runs),
                "cache": self._cache_stats(),
            },
        }

    def _apply_pp_patch(self, patch: dict[str, Any]) -> None:
        if "enabled" in patch:
            self.pp_config["enabled"] = bool(patch["enabled"])
        if "channel" in patch and isinstance(patch["channel"], str):
            self.pp_config["channel"] = patch["channel"]
        if "offset" in patch:
            self.pp_config["offset"] = _clamp_int(
                patch["offset"], -_MAX_PP_OFFSET, _MAX_PP_OFFSET, 0
            )
        if "window" in patch:
            self.pp_config["window"] = _clamp_int(
                patch["window"], 0, _MAX_PP_WINDOW, 0
            )
        if "check" in patch:
            self.pp_config["check"] = bool(patch["check"])

    def _run_dirs_for_run(self, run_num: int, fallback_path: Path | None) -> list[Path]:
        if self.proposal_dir is not None:
            rname = f"r{run_num:04d}"
            if self.data_type == "proc":
                return [self.proposal_dir / "proc" / rname]
            if self.data_type == "raw":
                return [self.proposal_dir / "raw" / rname]
            return [
                d
                for d in (
                    self.proposal_dir / "proc" / rname,
                    self.proposal_dir / "raw" / rname,
                )
                if d.is_dir()
            ]
        return [fallback_path] if fallback_path is not None else []

    def inspect_run(self, req: dict[str, Any]) -> dict[str, Any]:
        if extra_data is None:
            return {
                "ok": False,
                "error": "EXtra-data is not installed in this Python environment.",
            }
        path = req.get("path")
        proposal = req.get("proposal")
        run_num = req.get("run")
        root = req.get("root")
        if root:
            self._root = str(root)
        data_type = _validate_data_type(req.get("data"), default="all")

        # Validate --root jail BEFORE consulting cache or opening any files.
        prop_dir: Path | None = None
        if proposal is not None and run_num is not None:
            prop_int = int(proposal)
            run_int = int(run_num)
            prop_dir = _find_proposal_dir(prop_int)
            if root:
                if prop_dir is None or not _validate_within_root(prop_dir, root):
                    return _forbidden_reply()
                for sub_name in (("raw",) if data_type == "raw" else ("proc",) if data_type == "proc" else ("proc", "raw")):
                    cand = prop_dir / sub_name / f"r{run_int:04d}"
                    if os.path.lexists(cand) and not _validate_within_root(cand, root):
                        return _forbidden_reply()
        elif path:
            if not _validate_within_root(Path(path), root):
                return _forbidden_reply()
        else:
            return {
                "ok": False,
                "error": "Provide proposal+run or a run directory path to inspect.",
            }

        cache_key = (proposal, run_num, data_type, path, root)
        now = time.monotonic()
        if (
            self._inspect_cache is not None
            and self._inspect_cache[0] == cache_key
            and (now - self._inspect_cache[1]) < _INSPECT_CACHE_TTL_SEC
        ):
            return self._inspect_cache[2]

        base_tids_for_inspect: list[int] | None = None
        if proposal is not None and run_num is not None:
            prop_int = int(proposal)
            run_int = int(run_num)
            run_obj = _open_extra_data_run(
                prop_int,
                run_int,
                data_type,
                prop_dir,
                root=root,
                attach_proc_controls=False,
            )
            if data_type == "proc":
                base_tids_for_inspect = [int(t) for t in getattr(run_obj, "train_ids", ())]
                run_obj = _attach_sibling_raw_pp_controls(
                    run_obj,
                    prop_int=prop_int,
                    run_int=run_int,
                    prop_dir=prop_dir,
                    root=root,
                )
            label = f"p{prop_int:06d} / r{run_int:04d} ({data_type})"
            resolved_path = None
            if prop_dir:
                sub = "raw" if data_type == "raw" else "proc"
                cand = prop_dir / sub / f"r{run_int:04d}"
                if not cand.is_dir() and data_type == "all":
                    cand = prop_dir / "raw" / f"r{run_int:04d}"
                resolved_path = str(cand)
        else:
            run_path = Path(path)
            run_obj = extra_data.RunDirectory(str(run_path))
            abs_parent = Path(os.path.abspath(run_path)).parent.name
            real_parent = Path(os.path.realpath(run_path)).parent.name
            if abs_parent == "proc" or real_parent == "proc":
                base_tids_for_inspect = [int(t) for t in getattr(run_obj, "train_ids", ())]
                run_obj = _attach_sibling_raw_pp_controls(
                    run_obj, proc_path=run_path, root=root
                )
            m = _RUN_RE.match(run_path.name)
            run_int = int(m.group(1)) if m else None
            prop_int = (
                int(proposal)
                if proposal is not None
                else _extract_proposal_from_path(str(run_path))
            )
            label = f"{run_path.parent.parent.name}/{run_path.name}"
            resolved_path = str(run_path)

        try:
            active, empty_xrd, _, _ = _discover_sources_from_run(
                run_obj, data_type=data_type, include_pp=False
            )
            pp_summary = _find_fast_pp_summary(
                run_obj, allowed_tids=base_tids_for_inspect
            )
            train_count = (
                len(base_tids_for_inspect)
                if base_tids_for_inspect is not None
                else len(getattr(run_obj, "train_ids", ()))
            )
            creation_date = None
            if hasattr(run_obj, "run_metadata"):
                try:
                    meta = run_obj.run_metadata()
                    if isinstance(meta, dict) and meta.get("creationDate"):
                        creation_date = str(meta["creationDate"])
                except Exception:
                    pass
        finally:
            _close_run_obj(run_obj)

        reply = {
            "ok": True,
            "proposal": prop_int,
            "run": run_int,
            "data": data_type,
            "label": label,
            "path": resolved_path,
            "trainCount": train_count,
            "creationDate": creation_date,
            "ppEdges": pp_summary["ppEdges"],
            "hasShots": pp_summary["hasShots"],
            "firstShotFrame": pp_summary["firstShotFrame"],
            "sources": active,
            "emptySources": empty_xrd,
        }
        self._inspect_cache = (cache_key, time.monotonic(), reply)
        return reply

    def _store_sibling_runs_cache(
        self,
        prop_dir: Path,
        data_type: str,
        runs: list[dict[str, Any]],
        *,
        scan_detectors: bool = True,
    ) -> None:
        key = (str(prop_dir), data_type)
        subs = ("raw", "proc") if data_type == "all" else (data_type,)
        parent_mtimes = tuple(_dir_mtime(prop_dir / sub) for sub in subs)
        if (
            not scan_detectors
            and self._sibling_runs_cache is not None
            and self._sibling_runs_cache[0] == key
            and self._sibling_runs_cache[1] == parent_mtimes
            and self._sibling_runs_cache[4]
        ):
            # Keep the richer detector-scanned RAM cache entry if it still matches.
            pass
        else:
            self._sibling_runs_cache = (
                key,
                parent_mtimes,
                time.monotonic(),
                runs,
                bool(scan_detectors),
            )
        if any(m > 0.0 for m in parent_mtimes):
            try:
                real_prop = os.path.realpath(prop_dir)
            except OSError:
                real_prop = str(prop_dir)
            last_mtimes: list[float] = []
            if runs:
                last_name = str(runs[-1].get("name") or "")
                if last_name:
                    last_mtimes = [
                        _dir_mtime(prop_dir / sub / last_name) for sub in subs
                    ]
            cache_kind = "sibling_runs" if scan_detectors else "sibling_runs_fast"
            self._disk_cache.put_json(
                cache_kind,
                [real_prop, data_type, list(parent_mtimes)],
                {"v": 1, "runs": runs, "last_mtimes": last_mtimes},
            )

    def _get_cached_proposal_runs(
        self,
        prop_dir: Path,
        data_type: str,
        force_refresh: bool = False,
        *,
        scan_detectors: bool = True,
    ) -> list[dict[str, Any]]:
        key = (str(prop_dir), data_type)
        subs = ("raw", "proc") if data_type == "all" else (data_type,)
        parent_mtimes = tuple(_dir_mtime(prop_dir / sub) for sub in subs)
        now = time.monotonic()
        if (
            not force_refresh
            and self._sibling_runs_cache is not None
            and self._sibling_runs_cache[0] == key
            and self._sibling_runs_cache[1] == parent_mtimes
            and (now - self._sibling_runs_cache[2]) < _SIBLING_RUNS_TTL_SEC
            and (self._sibling_runs_cache[4] or not scan_detectors)
        ):
            return self._sibling_runs_cache[3]
        try:
            real_prop = os.path.realpath(prop_dir)
        except OSError:
            real_prop = str(prop_dir)
        disk_key = [real_prop, data_type, list(parent_mtimes)]
        if not force_refresh and any(m > 0.0 for m in parent_mtimes):
            candidates = (
                (("sibling_runs", True),)
                if scan_detectors
                else (("sibling_runs", True), ("sibling_runs_fast", False))
            )
            for cache_kind, has_det in candidates:
                cached = self._disk_cache.get_json(cache_kind, disk_key)
                if (
                    isinstance(cached, dict)
                    and cached.get("v") == 1
                    and isinstance(cached.get("runs"), list)
                ):
                    runs_c = cached["runs"]
                    # Verify the newest run's own mtime so newly arriving HDF5 files inside
                    # the latest run directory immediately refresh its detector tags.
                    last_mtimes_ok = True
                    if runs_c:
                        last_name = str(runs_c[-1].get("name") or "")
                        cur_last = (
                            [_dir_mtime(prop_dir / sub / last_name) for sub in subs]
                            if last_name
                            else []
                        )
                        last_mtimes_ok = cur_last == cached.get("last_mtimes")
                    if last_mtimes_ok:
                        self._sibling_runs_cache = (
                            key,
                            parent_mtimes,
                            now,
                            runs_c,
                            has_det,
                        )
                        return runs_c
        if scan_detectors:
            runs = _list_proposal_runs(prop_dir, data_type)
        else:
            runs = _list_proposal_runs(
                prop_dir, data_type, scan_budget_s=0.0, min_guaranteed=0
            )
        self._store_sibling_runs_cache(
            prop_dir, data_type, runs, scan_detectors=scan_detectors
        )
        return runs

    def _current_shot_index(self) -> int | None:
        if not self.pp_config.get("enabled") or self.pp_no_shots:
            return None
        if 0 <= self.current_frame < len(self.frame_entries):
            shot_num = self.frame_entries[self.current_frame][3]
            return int(shot_num) if shot_num is not None and int(shot_num) >= 1 else None
        if not self.frame_entries:
            cursor_shot = self._browse_shot_cursor.get(self.active_config)
            if cursor_shot is not None and int(cursor_shot) >= 1:
                return int(cursor_shot)
        return None

    def _frame_index_for_shot(self, desired_shot: int) -> int:
        if (
            not self.pp_config.get("enabled")
            or self.pp_no_shots
            or self.total_shots <= 0
            or not self.frame_entries
        ):
            return 0
        first_frame_by_shot: dict[int, int] = {}
        for i, entry in enumerate(self.frame_entries):
            if entry[3] is not None:
                s_num = int(entry[3])
                if s_num >= 1 and s_num not in first_frame_by_shot:
                    first_frame_by_shot[s_num] = i
        if not first_frame_by_shot:
            return 0
        available_shots = sorted(first_frame_by_shot)
        target = max(available_shots[0], min(int(desired_shot), available_shots[-1]))
        if target in first_frame_by_shot:
            return first_frame_by_shot[target]
        pos = bisect.bisect_right(available_shots, target) - 1
        return first_frame_by_shot[available_shots[max(0, pos)]]

    def open_run(self, req: dict[str, Any]) -> dict[str, Any]:
        if extra_data is None:
            return {
                "ok": False,
                "error": "EXtra-data is not installed in this Python environment.",
            }
        raw_shot: int | None = None
        if req.get("shotIndex") is not None:
            try:
                parsed_shot = int(req["shotIndex"])
                if parsed_shot >= 1:
                    raw_shot = parsed_shot
            except (TypeError, ValueError):
                raw_shot = None
        path = req.get("path")
        proposal = req.get("proposal")
        run_num = req.get("run")
        root = req.get("root")
        if root:
            self._root = str(root)
        force_refresh = bool(req.get("forceRefresh", False))
        if force_refresh and not path and proposal is None:
            active_cfg = self.config_states.get(self.active_config) or {}
            if active_cfg.get("opened_by_path") and active_cfg.get("run_dir"):
                path = str(active_cfg["run_dir"])
                if req.get("data") is None:
                    req = {**req, "data": active_cfg.get("data_type") or self.data_type}
            elif (
                active_cfg.get("proposal") is not None
                and active_cfg.get("run_number") is not None
            ):
                proposal = active_cfg["proposal"]
                run_num = active_cfg["run_number"]
                if req.get("data") is None:
                    req = {**req, "data": active_cfg.get("data_type") or self.data_type}
            elif active_cfg.get("run_dir"):
                path = str(active_cfg["run_dir"])
                if req.get("data") is None:
                    req = {**req, "data": active_cfg.get("data_type") or self.data_type}
            elif self.opened_by_path and self.run_dir is not None:
                path = str(self.run_dir)
                if req.get("data") is None:
                    req = {**req, "data": self.data_type}
            elif self.proposal is not None and self.run_number is not None:
                proposal = self.proposal
                run_num = self.run_number
                if req.get("data") is None:
                    req = {**req, "data": self.data_type}
            if req.get("source") is None and self.selected_source:
                req = {**req, "source": self.selected_source}
            if req.get("frame") is None:
                req = {**req, "frame": self.current_frame}
        data_type = _validate_data_type(req.get("data"), default="all")
        disable_raw_fast = bool(req.get("_disableRawFast", False))

        # When both proposal and run are explicitly provided, prefer extra_data.open_run
        # so data="all" cleanly merges proc + raw (calibrated Jungfrau + raw Varex + PP).
        proc_run_dir: Path | None = None
        pre_open_gen_map: dict[str, str] = {}
        if proposal is not None and (run_num is not None or not path):
            prop_int = int(proposal)
            prop_dir = _find_proposal_dir(prop_int)
            if root and (prop_dir is None or not _validate_within_root(prop_dir, root)):
                return _forbidden_reply()
            if force_refresh:
                _RUN_DIR_SCAN_CACHE.clear()
                self._sibling_runs_cache = None
                self._inspect_cache = None
            if run_num is None:
                if not prop_dir:
                    return {
                        "ok": False,
                        "error": f"Cannot locate proposal p{prop_int:06d} on GPFS.",
                    }
                runs = _list_proposal_runs(prop_dir, data_type)
                self._store_sibling_runs_cache(prop_dir, data_type, runs)
                if not runs:
                    return {
                        "ok": False,
                        "error": f"No {data_type} runs found in proposal p{prop_int:06d}.",
                    }
                ready_target = next(
                    (
                        r
                        for r in reversed(runs)
                        if r.get("archived")
                        or _is_archived_path(Path(r["path"]))
                        or _run_dir_ready(Path(r["path"]), settle_seconds=2.0)
                    ),
                    runs[-1],
                )
                run_int = int(ready_target["run"])
            else:
                run_int = int(run_num)
            if root and prop_dir is not None:
                for sub_name in (("raw",) if data_type == "raw" else ("proc",) if data_type == "proc" else ("proc", "raw")):
                    cand = prop_dir / sub_name / f"r{run_int:04d}"
                    if os.path.lexists(cand) and not _validate_within_root(cand, root):
                        return _forbidden_reply()
            requested_source_early = req.get("source")
            requested_detector_early = str(req.get("detector") or "").strip().lower()
            effective_lock_early = (
                bool(req["detectorLock"])
                if "detectorLock" in req
                else self.detector_lock
            )
            if prop_dir is not None:
                cand_proc = prop_dir / "proc" / f"r{run_int:04d}"
                if cand_proc.is_dir():
                    proc_run_dir = cand_proc
            # Fast-path: when locked onto a raw-only detector (e.g. Varex) under
            # data="all" AND proc/rXXXX has > _PREFER_RAW_FAST_PROC_H5_THRESHOLD
            # (currently > 0) recognized .h5 files, open only "raw" first. All
            # processed detectors remain selectable via lazy upgrade placeholders,
            # and unlocking detector_lock forces a full data="all" reopen.
            proc_scan_early = (
                _scan_run_dir_filenames(proc_run_dir)
                if proc_run_dir is not None
                else None
            )
            prefer_raw_fast = (
                not disable_raw_fast
                and (
                    not req.get("_syncCompanions", True)
                    or not self._any_companion_needs_proc()
                )
                and data_type == "all"
                and effective_lock_early
                and proc_scan_early is not None
                and proc_scan_early["h5Count"] > _PREFER_RAW_FAST_PROC_H5_THRESHOLD
                and not proc_scan_early["hasUnparsedH5"]
                and (
                    (not requested_source_early and requested_detector_early == "varex")
                    or (
                        not requested_detector_early
                        and (
                            (requested_source_early and "VAREX" in str(requested_source_early).upper())
                            or (
                                not requested_source_early
                                and self.selected_source
                                and not self.locked_calibrated
                                and "CORR" not in self.selected_source.upper()
                            )
                        )
                    )
                )
            )
            opened_fast_raw = False
            fallback_opened = False
            cached_entry: _RunCacheEntry | None = None
            cache_hit = False
            cache_run_dirs: list[Path] = []
            new_display_label = f"p{prop_int:06d} / r{run_int:04d} ({data_type})"

            # Check LRU run cache before touching GPFS / EXtra-data.
            # If data="all" is already open in Tier-1 RAM cache, prefer it even when
            # prefer_raw_fast would otherwise open a raw-only view (0 ms hit, full coverage).
            if not force_refresh and prefer_raw_fast and data_type == "all":
                all_dirs = self._run_dirs_for_cache(prop_dir, run_int, "all")
                all_key = self._make_run_cache_key(prop_int, run_int, "all")
                if all_key in self._run_cache:
                    cached_entry = self._lookup_cached_run(all_key, all_dirs)
                    if cached_entry is not None:
                        cache_hit = True
                        cache_run_dirs = all_dirs
            if not force_refresh and cached_entry is None:
                cand_dtype = "raw" if prefer_raw_fast else data_type
                cand_dirs = self._run_dirs_for_cache(prop_dir, run_int, cand_dtype)
                cand_key = self._make_run_cache_key(prop_int, run_int, cand_dtype)
                cached_entry = self._lookup_cached_run(
                    cand_key,
                    cand_dirs,
                    lazy_loader=self._make_prop_loader(
                        prop_int,
                        run_int,
                        data_type,
                        prop_dir,
                        root,
                        fast_raw=bool(prefer_raw_fast),
                        bypass_file_registry=bool(self._effective_refresh_gens(cand_dirs)),
                        extra_run_objs_getter=self._live_run_objs,
                    ),
                )
                if cached_entry is not None:
                    cache_hit = True
                    cache_run_dirs = cand_dirs
                    opened_fast_raw = bool(prefer_raw_fast)

            if cached_entry is not None:
                run_obj = cached_entry.run_obj
            else:
                all_prop_dirs = self._run_dirs_for_cache(prop_dir, run_int, "all")
                pre_open_all_gens = tuple(self._effective_refresh_gens(all_prop_dirs))
                pre_open_gen_map = (
                    dict(zip(self._canonical_run_dirs(all_prop_dirs), pre_open_all_gens))
                    if pre_open_all_gens
                    else {}
                )
                bypass_ed_registry = bool(
                    force_refresh
                    or bool(pre_open_all_gens)
                    or any(
                        self._make_run_cache_key(prop_int, run_int, dt_c)
                        in self._refreshed_run_keys
                        for dt_c in ("all", "raw", "proc")
                    )
                )
                try:
                    if prefer_raw_fast:
                        try:
                            if bypass_ed_registry:
                                run_obj = _open_extra_data_run(
                                    prop_int,
                                    run_int,
                                    "raw",
                                    prop_dir,
                                    root=root,
                                    attach_proc_controls=False,
                                    bypass_file_registry=True,
                                    extra_run_objs=self._live_run_objs(),
                                )
                            else:
                                run_obj = extra_data.open_run(
                                    proposal=prop_int, run=run_int, data="raw"
                                )
                            opened_fast_raw = True
                        except Exception:
                            run_obj = _open_extra_data_run(
                                prop_int,
                                run_int,
                                data_type,
                                prop_dir,
                                root=root,
                                bypass_file_registry=bypass_ed_registry,
                                extra_run_objs=self._live_run_objs(),
                            )
                    else:
                        run_obj = _open_extra_data_run(
                            prop_int,
                            run_int,
                            data_type,
                            prop_dir,
                            root=root,
                            bypass_file_registry=bypass_ed_registry,
                            extra_run_objs=self._live_run_objs(),
                        )
                except Exception as open_exc:
                    # If a single-side data mode (e.g. proc) doesn't exist yet for this run
                    # while companion configurations exist (e.g. raw Varex), fall back to
                    # opening data="all" so companions can still sync cleanly.
                    if (
                        data_type != "all"
                        and req.get("_syncCompanions", True)
                        and self._has_other_euxfel_configs()
                        and not requested_detector_early
                    ):
                        try:
                            fb_dirs = self._run_dirs_for_cache(prop_dir, run_int, "all")
                            fb_key = self._make_run_cache_key(prop_int, run_int, "all")
                            fb_cached = (
                                None
                                if force_refresh
                                else self._lookup_cached_run(
                                    fb_key,
                                    fb_dirs,
                                    lazy_loader=self._make_prop_loader(
                                        prop_int,
                                        run_int,
                                        "all",
                                        prop_dir,
                                        root,
                                        bypass_file_registry=bool(
                                            self._effective_refresh_gens(fb_dirs)
                                        ),
                                        extra_run_objs_getter=self._live_run_objs,
                                    ),
                                )
                            )
                            if fb_cached is not None:
                                cached_entry = fb_cached
                                run_obj = fb_cached.run_obj
                                cache_hit = True
                                cache_run_dirs = fb_dirs
                            else:
                                run_obj = _open_extra_data_run(
                                    prop_int,
                                    run_int,
                                    "all",
                                    prop_dir,
                                    root=root,
                                    bypass_file_registry=bypass_ed_registry,
                                    extra_run_objs=self._live_run_objs(),
                                )
                            fallback_opened = True
                        except Exception:
                            fallback_opened = False
                    if not fallback_opened:
                        if (
                            data_type == "proc"
                            and prop_dir is not None
                            and (prop_dir / "raw" / f"r{run_int:04d}").is_dir()
                        ):
                            return {
                                "ok": False,
                                "error": (
                                    f"No processed (proc) data found for p{prop_int:06d} / r{run_int:04d}. "
                                    "Try switching Data to 'all' or 'raw'."
                                ),
                            }
                        return {
                            "ok": False,
                            "error": f"Could not open {new_display_label}: {open_exc}",
                        }
            new_proposal: int | None = prop_int
            new_proposal_dir: Path | None = prop_dir
            new_run_number: int | None = run_int
            new_opened_by_path = False
            new_data_type = data_type
            eff_dir_dtype = "all" if fallback_opened else data_type
            if prop_dir:
                sub = "raw" if eff_dir_dtype == "raw" else "proc"
                cand = prop_dir / sub / f"r{run_int:04d}"
                if not cand.is_dir() and eff_dir_dtype == "all":
                    cand = prop_dir / "raw" / f"r{run_int:04d}"
                new_run_dir: Path | None = cand
                new_sibling_runs = self._get_cached_proposal_runs(
                    prop_dir, eff_dir_dtype, force_refresh=force_refresh, scan_detectors=False
                )
                if not force_refresh and not any(r.get("run") == run_int for r in new_sibling_runs):
                    new_sibling_runs = self._get_cached_proposal_runs(
                        prop_dir, eff_dir_dtype, force_refresh=True, scan_detectors=False
                    )
            else:
                new_run_dir = None
                new_sibling_runs = []
        elif path:
            opened_fast_raw = False
            fallback_opened = False
            cached_entry = None
            cache_hit = False
            run_path = Path(path)
            if not _validate_within_root(run_path, root):
                return _forbidden_reply()
            if force_refresh:
                _RUN_DIR_SCAN_CACHE.clear()
                self._sibling_runs_cache = None
                self._inspect_cache = None
            new_data_type = (
                run_path.parent.name
                if run_path.parent.name in ("proc", "raw")
                else data_type
            )
            new_display_label = (
                f"{run_path.parent.parent.name}/{run_path.name} ({new_data_type})"
            )
            cache_run_dirs = self._run_dirs_for_cache(
                None, None, new_data_type, run_path=run_path
            )
            path_key = self._make_run_cache_key(
                None, None, new_data_type, run_path=run_path
            )
            pre_open_path_gens = tuple(self._effective_refresh_gens(cache_run_dirs))
            pre_open_gen_map = (
                dict(zip(self._canonical_run_dirs(cache_run_dirs), pre_open_path_gens))
                if pre_open_path_gens
                else {}
            )
            path_has_refresh = bool(pre_open_path_gens)
            cached_entry = (
                None
                if force_refresh
                else self._lookup_cached_run(
                    path_key,
                    cache_run_dirs,
                    lazy_loader=self._make_path_loader(
                        run_path,
                        new_data_type,
                        root,
                        bypass_file_registry=path_has_refresh,
                        run_dirs=cache_run_dirs,
                        extra_run_objs_getter=self._live_run_objs,
                    ),
                )
            )
            if cached_entry is not None:
                run_obj = cached_entry.run_obj
                cache_hit = True
            else:
                bypass_path_registry = bool(
                    force_refresh
                    or path_has_refresh
                    or (path_key is not None and path_key in self._refreshed_run_keys)
                )
                try:
                    with _bypass_extra_data_file_registry(
                        cache_run_dirs,
                        enabled=bypass_path_registry,
                        extra_run_objs=self._live_run_objs(),
                    ):
                        run_obj = _open_run_directory(
                            str(run_path), use_voview=not bypass_path_registry
                        )
                        abs_parent = Path(os.path.abspath(run_path)).parent.name
                        real_parent = Path(os.path.realpath(run_path)).parent.name
                        if new_data_type == "proc" or abs_parent == "proc" or real_parent == "proc":
                            run_obj = _attach_sibling_raw_pp_controls(
                                run_obj,
                                proc_path=run_path,
                                root=root,
                                use_voview=not bypass_path_registry,
                            )
                except Exception as open_exc:
                    return {
                        "ok": False,
                        "error": f"Could not open {new_display_label}: {open_exc}",
                    }
            new_run_dir = run_path
            m = _RUN_RE.match(run_path.name)
            new_run_number = int(m.group(1)) if m else None
            inferred_prop = (
                int(proposal)
                if proposal is not None
                else _extract_proposal_from_path(str(run_path))
            )
            new_proposal = inferred_prop
            new_opened_by_path = True
            new_proposal_dir = (
                run_path.parent.parent
                if run_path.parent.name in ("proc", "raw")
                else None
            )
            new_sibling_runs = _list_runs_in_dir(run_path.parent)
        else:
            return {
                "ok": False,
                "error": "Provide either a proposal (with optional run) or a run directory path.",
            }

        # Discover sources on the candidate run BEFORE mutating active session state
        # so a missing locked detector never corrupts or clears the currently open run.
        loaded_data_type = (
            "raw"
            if opened_fast_raw
            else ("all" if fallback_opened else new_data_type)
        )
        run_entry: _RunCacheEntry | None = cached_entry
        force_full_discover = force_refresh or bool(req.get("_forceFullDiscover", False))
        req_src_disc = str(req.get("source") or self.selected_source or "")
        req_det_disc = str(req.get("detector") or "").strip().lower()
        eff_lock_disc = (
            bool(req["detectorLock"]) if "detectorLock" in req else self.detector_lock
        )
        req_src_cat = (
            _classify_detector_source(req_src_disc.split("::", 1)[0], "")[1]
            if req_src_disc and not req_src_disc.startswith("__lazy_")
            else ""
        )
        want_xrd_fast = (
            not force_full_discover
            and eff_lock_disc
            and (
                req_det_disc in ("varex", "jungfrau", "xrd")
                or (not req_det_disc and req_src_cat == "xrd")
            )
        )
        companion_sources_disc: list[str] = []
        companion_pp_disc: list[str] = []
        extra_instr_disc: set[str] = set()
        locked_instr_disc: set[str] = set()
        for c_idx, c_state in self.config_states.items():
            if c_idx == self.active_config or c_idx in self._suspended_configs:
                continue
            c_src = str(c_state.get("selected_source") or "")
            if c_src:
                companion_sources_disc.append(c_src)
            if c_src and "::" in c_src and not c_src.startswith("__lazy_"):
                c_instr = c_src.split("::", 1)[0]
                if want_xrd_fast:
                    locked_instr_disc.add(c_instr)
                if _classify_detector_source(c_instr, "")[1] != "xrd":
                    extra_instr_disc.add(c_instr)
            c_pp = c_state.get("pp_config")
            if isinstance(c_pp, dict):
                c_pp_ch = str(c_pp.get("channel") or "")
                if c_pp_ch and "::" in c_pp_ch:
                    companion_pp_disc.append(c_pp_ch)
        req_src_hint_disc = str(req.get("sourceHint") or "").strip()
        req_target_unit_disc = str(req.get("_targetUnit") or "").strip().upper()
        primary_locked_ok = False
        if req_src_disc and "::" in req_src_disc and not req_src_disc.startswith("__lazy_"):
            r_instr = req_src_disc.split("::", 1)[0]
            r_det_kind, r_cat, _ = _classify_detector_source(r_instr, "")
            if r_cat != "xrd":
                extra_instr_disc.add(r_instr)
            explicit_src = bool(req.get("source"))
            if want_xrd_fast and (
                explicit_src
                or (
                    not req_src_hint_disc
                    and not req_target_unit_disc
                    and (not req_det_disc or r_det_kind == req_det_disc)
                )
            ):
                locked_instr_disc.add(r_instr)
                primary_locked_ok = True
        if want_xrd_fast and not primary_locked_ok:
            # Explicit detector/hint/targetUnit without a matching concrete primary
            # source (or no concrete primary source at all): never restrict discovery
            # to unrelated companion instruments alone.
            locked_instr_disc.clear()
        pp_req_early = req.get("pulsePicker") if isinstance(req.get("pulsePicker"), dict) else {}
        pp_enabled_disc = (
            bool(pp_req_early["enabled"])
            if "enabled" in pp_req_early
            else bool(self.pp_config.get("enabled"))
        )
        req_pp_ch_disc = str(pp_req_early.get("channel") or "")
        eff_pp_ch_disc = req_pp_ch_disc or str(self.pp_config.get("channel") or "")
        locked_pp_list_disc: list[str] = []
        if not force_full_discover:
            if (pp_enabled_disc or req_pp_ch_disc) and eff_pp_ch_disc:
                locked_pp_list_disc.append(eff_pp_ch_disc)
            locked_pp_list_disc.extend(companion_pp_disc)
        allow_pp_shortcut_disc = (not force_full_discover) and bool(locked_pp_list_disc)
        sources_complete = True
        pp_complete = True

        preflight_futures: dict[int, tuple[Future[dict[str, Any]], dict[str, Any]]] = {}
        if (
            not force_refresh
            and req.get("_syncCompanions", True)
            and not req.get("_noWriteNpy", False)
            and not req.get("_skipRender", False)
            and not req.get("averageRun", self.average_run)
            and new_proposal is not None
            and new_run_number is not None
            and not new_opened_by_path
        ):
            for c_idx, c_state in self.config_states.items():
                if c_idx == self.active_config or c_idx in self._suspended_configs:
                    continue
                c_src = str(c_state.get("selected_source") or "")
                if (
                    not c_src
                    or c_src.startswith("__lazy_")
                    or c_state.get("average_run")
                ):
                    continue
                c_dtype = str(c_state.get("data_type") or new_data_type or "all")
                c_key = self._make_run_cache_key(
                    int(new_proposal), int(new_run_number), c_dtype
                )
                if c_key is not None and c_key in self._refreshed_run_keys:
                    continue
                try:
                    cw = self._get_companion_worker(c_idx)
                    if cw is None:
                        continue
                    c_req: dict[str, Any] = {
                        "op": "open_run",
                        "proposal": int(new_proposal),
                        "run": int(new_run_number),
                        "data": c_dtype,
                        "source": c_src,
                        "detectorLock": bool(c_state.get("detector_lock", True)),
                        "autoDark": dict(
                            c_state.get("auto_dark") or {"enabled": False, "frames": 10}
                        ),
                        "pulsePicker": dict(c_state.get("pp_config") or {}),
                        "pulseMode": str(c_state.get("pulse_mode") or "step"),
                        "averageRun": False,
                        "_syncCompanions": False,
                        "_returnCompanionState": True,
                        **({"shotIndex": int(raw_shot)} if raw_shot is not None else {}),
                    }
                    if root is not None:
                        c_req["root"] = str(root)
                    preflight_futures[c_idx] = (cw.start_request(c_req), dict(c_state))
                except Exception:
                    # Companion startup failure must never abort primary open.
                    self._retire_companion_worker(c_idx)
                    continue

        def _reuse_or_upgrade_cached(
            c_entry: _RunCacheEntry,
            c_dtype: str,
        ) -> tuple[list[dict[str, Any]], list[dict[str, Any]], list[str], list[str], bool, bool]:
            s_ok, p_ok = self._cached_entry_satisfies_request(
                c_entry,
                force_full_discover=force_full_discover,
                requested_source=str(
                    req.get("source")
                    if req.get("source")
                    else (
                        ""
                        if (req_det_disc or req_src_hint_disc or req_target_unit_disc)
                        else (self.selected_source or "")
                    )
                ),
                requested_detector=req_det_disc if not req.get("source") else "",
                source_hint=req_src_hint_disc if not req.get("source") else "",
                target_unit=req_target_unit_disc if not req.get("source") else "",
                detector_lock=eff_lock_disc,
                companion_sources=companion_sources_disc,
                pp_enabled=pp_enabled_disc,
                requested_pp_channel=eff_pp_ch_disc,
                companion_pp_channels=companion_pp_disc,
            )
            if s_ok and p_ok:
                return (
                    list(c_entry.active_sources),
                    list(c_entry.empty_sources),
                    list(c_entry.pp_priority),
                    list(c_entry.pp_other),
                    c_entry.sources_complete,
                    c_entry.pp_complete,
                )
            if not s_ok:
                u_act, u_emp, u_pp_p, u_pp_o, u_sc, u_pc = _discover_sources_from_run(
                    c_entry.run_obj,
                    data_type=c_dtype,
                    include_pp=True,
                    xrd_only=False,
                    extra_instrument_sources=extra_instr_disc,
                    locked_pp_channels=locked_pp_list_disc,
                    allow_pp_shortcut=(allow_pp_shortcut_disc and p_ok),
                    return_completeness=True,
                )
                c_entry.active_sources = [s for s in u_act if not s.get("lazyProc")]
                c_entry.empty_sources = list(u_emp)
                c_entry.pp_priority = list(u_pp_p)
                c_entry.pp_other = list(u_pp_o)
                c_entry.sources_complete = bool(u_sc)
                c_entry.pp_complete = bool(u_pc)
                c_entry.persisted_meta = False
                return u_act, u_emp, u_pp_p, u_pp_o, bool(u_sc), bool(u_pc)
            # Only PP channels need expansion.
            u_pp_p, u_pp_o, u_pc = _discover_pp_channels(
                c_entry.run_obj,
                allow_locked_shortcut=False,
            )
            merged_pri = list(u_pp_p)
            for ch in c_entry.pp_priority:
                if ch not in merged_pri:
                    merged_pri.append(ch)
            merged_pri.sort(key=_pp_channel_rank)
            c_entry.pp_priority = list(merged_pri)
            c_entry.pp_other = list(u_pp_o)
            c_entry.pp_complete = bool(u_pc)
            c_entry.persisted_meta = False
            return (
                list(c_entry.active_sources),
                list(c_entry.empty_sources),
                merged_pri,
                list(u_pp_o),
                c_entry.sources_complete,
                bool(u_pc),
            )

        try:
            if cached_entry is not None:
                (
                    active,
                    empty_xrd,
                    pp_priority,
                    pp_other,
                    sources_complete,
                    pp_complete,
                ) = _reuse_or_upgrade_cached(cached_entry, loaded_data_type)
            else:
                (
                    active,
                    empty_xrd,
                    pp_priority,
                    pp_other,
                    sources_complete,
                    pp_complete,
                ) = _discover_sources_from_run(
                    run_obj,
                    data_type=loaded_data_type,
                    include_pp=True,
                    xrd_only=want_xrd_fast,
                    extra_instrument_sources=extra_instr_disc,
                    locked_instrument_sources=locked_instr_disc or None,
                    locked_pp_channels=locked_pp_list_disc,
                    allow_pp_shortcut=allow_pp_shortcut_disc,
                    return_completeness=True,
                )
            # If the raw-only fast-path didn't contain the target source/detector,
            # transparently fall back to opening the full data="all" collection.
            if opened_fast_raw and new_proposal is not None and new_run_number is not None:
                want_src = req.get("source") or self.selected_source
                want_det = str(req.get("detector") or "").strip().lower()
                found_in_raw = bool(
                    (want_src and any(s["dataset"] == want_src for s in active))
                    or (want_det and any(s.get("detector") == want_det for s in active))
                )
                if not found_in_raw:
                    self._close_if_uncached(run_obj)
                    all_dirs = self._run_dirs_for_cache(
                        new_proposal_dir, new_run_number, new_data_type
                    )
                    all_key = self._make_run_cache_key(
                        new_proposal, new_run_number, new_data_type
                    )
                    all_cached = (
                        None
                        if force_refresh
                        else self._lookup_cached_run(
                            all_key,
                            all_dirs,
                            lazy_loader=self._make_prop_loader(
                                new_proposal,
                                new_run_number,
                                new_data_type,
                                new_proposal_dir,
                                root,
                                bypass_file_registry=bool(
                                    self._effective_refresh_gens(all_dirs)
                                ),
                                extra_run_objs_getter=self._live_run_objs,
                            ),
                        )
                    )
                    if all_cached is not None:
                        run_entry = all_cached
                        cached_entry = all_cached
                        run_obj = all_cached.run_obj
                        cache_hit = True
                        opened_fast_raw = False
                        loaded_data_type = new_data_type
                        (
                            active,
                            empty_xrd,
                            pp_priority,
                            pp_other,
                            sources_complete,
                            pp_complete,
                        ) = _reuse_or_upgrade_cached(all_cached, new_data_type)
                    else:
                        all_pre_gens = tuple(self._effective_refresh_gens(all_dirs))
                        if all_pre_gens:
                            pre_open_gen_map.update(
                                zip(self._canonical_run_dirs(all_dirs), all_pre_gens)
                            )
                        run_obj = _open_extra_data_run(
                            new_proposal,
                            new_run_number,
                            new_data_type,
                            new_proposal_dir,
                            root=root,
                            bypass_file_registry=bool(
                                force_refresh
                                or bool(all_pre_gens)
                                or (
                                    new_proposal is not None
                                    and new_run_number is not None
                                    and any(
                                        self._make_run_cache_key(
                                            int(new_proposal), int(new_run_number), dt_c
                                        )
                                        in self._refreshed_run_keys
                                        for dt_c in ("all", "raw", "proc")
                                    )
                                )
                            ),
                            extra_run_objs=self._live_run_objs(),
                        )
                        run_entry = None
                        cached_entry = None
                        cache_hit = False
                        opened_fast_raw = False
                        loaded_data_type = new_data_type
                        (
                            active,
                            empty_xrd,
                            pp_priority,
                            pp_other,
                            sources_complete,
                            pp_complete,
                        ) = _discover_sources_from_run(
                            run_obj,
                            data_type=new_data_type,
                            include_pp=True,
                            xrd_only=want_xrd_fast,
                            extra_instrument_sources=extra_instr_disc,
                            locked_instrument_sources=locked_instr_disc or None,
                            locked_pp_channels=locked_pp_list_disc,
                            allow_pp_shortcut=allow_pp_shortcut_disc,
                            return_completeness=True,
                        )
                elif proc_run_dir is not None:
                    # Keep processed detectors visible in the dropdown as lazy entries
                    # so switching to calibrated Jungfrau upgrades transparently.
                    proc_meta = _scan_run_dir_filenames(proc_run_dir)
                    for unit in sorted(proc_meta["otherProcUnits"]):
                        u_det, u_cat, u_lbl = _classify_detector_source(unit, "")
                        active.append(
                            {
                                "dataset": f"__lazy_proc__::{unit}",
                                "source": unit,
                                "key": "",
                                "label": f"{u_lbl or unit} (proc)",
                                "detector": u_det,
                                "category": u_cat,
                                "shape": [0, 0],
                                "pulsesPerEntry": 1,
                                "frames": 1,
                                "dtype": "float32",
                                "calibrated": True,
                                "lazyProc": True,
                            }
                        )
                    for unit in sorted(proc_meta["jfUnits"]):
                        active.append(
                            {
                                "dataset": f"__lazy_proc__::{unit}",
                                "source": unit,
                                "key": "",
                                "label": f"Jungfrau {unit} (proc)",
                                "detector": "jungfrau",
                                "category": "xrd",
                                "shape": [0, 0],
                                "pulsesPerEntry": 1,
                                "frames": 1,
                                "dtype": "float32",
                                "calibrated": True,
                                "lazyProc": True,
                            }
                        )
        except Exception:
            self._close_if_uncached(run_obj)
            raise

        if (
            not active
            and not fallback_opened
            and new_data_type != "all"
            and new_proposal is not None
            and new_run_number is not None
            and req.get("_syncCompanions", True)
            and self._has_other_euxfel_configs()
            and not str(req.get("detector") or "").strip()
        ):
            alt_dirs = self._run_dirs_for_cache(new_proposal_dir, new_run_number, "all")
            alt_key = self._make_run_cache_key(new_proposal, new_run_number, "all")
            alt_cached = (
                None
                if force_refresh
                else self._lookup_cached_run(
                    alt_key,
                    alt_dirs,
                    lazy_loader=self._make_prop_loader(
                        new_proposal,
                        new_run_number,
                        "all",
                        new_proposal_dir,
                        root,
                        bypass_file_registry=bool(
                            self._effective_refresh_gens(alt_dirs)
                        ),
                        extra_run_objs_getter=self._live_run_objs,
                    ),
                )
            )
            if alt_cached is not None:
                self._close_if_uncached(run_obj)
                run_entry = alt_cached
                cached_entry = alt_cached
                run_obj = alt_cached.run_obj
                cache_hit = True
                fallback_opened = True
                loaded_data_type = "all"
                (
                    active,
                    empty_xrd,
                    pp_priority,
                    pp_other,
                    sources_complete,
                    pp_complete,
                ) = _reuse_or_upgrade_cached(alt_cached, "all")
                if new_proposal_dir is not None:
                    cand = new_proposal_dir / "proc" / f"r{new_run_number:04d}"
                    if not cand.is_dir():
                        cand = new_proposal_dir / "raw" / f"r{new_run_number:04d}"
                    new_run_dir = cand
                    new_sibling_runs = self._get_cached_proposal_runs(
                        new_proposal_dir, "all", scan_detectors=False
                    )
            else:
                alt_pre_gens = tuple(self._effective_refresh_gens(alt_dirs))
                try:
                    alt_all_run = _open_extra_data_run(
                        new_proposal,
                        new_run_number,
                        "all",
                        new_proposal_dir,
                        root=root,
                        bypass_file_registry=bool(
                            force_refresh
                            or bool(alt_pre_gens)
                            or (
                                new_proposal is not None
                                and new_run_number is not None
                                and any(
                                    self._make_run_cache_key(
                                        int(new_proposal), int(new_run_number), dt_c
                                    )
                                    in self._refreshed_run_keys
                                    for dt_c in ("all", "raw", "proc")
                                )
                            )
                        ),
                        extra_run_objs=self._live_run_objs(),
                    )
                except Exception:
                    alt_all_run = None
                if alt_all_run is not None:
                    try:
                        alt_active, alt_empty, alt_pp_pri, alt_pp_oth = (
                            _discover_sources_from_run(
                                alt_all_run, data_type="all", include_pp=True
                            )
                        )
                        if alt_active:
                            if alt_pre_gens:
                                pre_open_gen_map.update(
                                    zip(self._canonical_run_dirs(alt_dirs), alt_pre_gens)
                                )
                            self._close_if_uncached(run_obj)
                            run_obj = alt_all_run
                            run_entry = None
                            cached_entry = None
                            cache_hit = False
                            fallback_opened = True
                            loaded_data_type = "all"
                            active, empty_xrd, pp_priority, pp_other = (
                                alt_active,
                                alt_empty,
                                alt_pp_pri,
                                alt_pp_oth,
                            )
                            if new_proposal_dir is not None:
                                cand = new_proposal_dir / "proc" / f"r{new_run_number:04d}"
                                if not cand.is_dir():
                                    cand = new_proposal_dir / "raw" / f"r{new_run_number:04d}"
                                new_run_dir = cand
                                new_sibling_runs = self._get_cached_proposal_runs(
                                    new_proposal_dir, "all", scan_detectors=False
                                )
                        else:
                            _close_run_obj(alt_all_run)
                    except Exception:
                        _close_run_obj(alt_all_run)

        if not active:
            self._close_if_uncached(run_obj)
            extra_hint = ""
            if new_data_type == "proc":
                extra_hint = " Try switching data mode to 'all' or 'raw' (e.g. Varex lives in raw)."
            return {
                "ok": False,
                "error": f"No 2D detector frames found in {new_display_label}.{extra_hint}",
            }

        # Build candidate cache entry (inserted into `_run_cache` only after commit succeeds
        # so failed/rolled-back opens are always closed and never pollute the cache).
        if run_entry is None:
            entry_key = self._make_run_cache_key(
                None if new_opened_by_path else new_proposal,
                None if new_opened_by_path else new_run_number,
                loaded_data_type,
                run_path=new_run_dir if new_opened_by_path else None,
            )
            if entry_key is not None:
                entry_dirs = self._run_dirs_for_cache(
                    None if new_opened_by_path else new_proposal_dir,
                    None if new_opened_by_path else new_run_number,
                    loaded_data_type,
                    run_path=new_run_dir if new_opened_by_path else None,
                )
                pure_active = [s for s in active if not s.get("lazyProc")]
                entry_gens_list = [
                    pre_open_gen_map.get(c, "")
                    for c in self._canonical_run_dirs(entry_dirs)
                ]
                run_entry = _RunCacheEntry(
                    key=entry_key,
                    run_obj=run_obj,
                    run_dirs=entry_dirs,
                    snapshot=(
                        _combined_run_snapshot(entry_dirs) if entry_dirs else None
                    ),
                    active_sources=pure_active,
                    empty_sources=empty_xrd,
                    pp_priority=pp_priority,
                    pp_other=pp_other,
                    sources_complete=sources_complete,
                    pp_complete=pp_complete,
                    refresh_gens=(
                        tuple(entry_gens_list) if any(entry_gens_list) else ()
                    ),
                )

        requested_source = req.get("source")
        requested_detector = str(req.get("detector") or "").strip().lower()
        effective_lock = (
            bool(req["detectorLock"])
            if "detectorLock" in req
            else self.detector_lock
        )
        strict_source = bool(req.get("strictSource", effective_lock))
        real_active = [
            s for s in active if not s.get("lazyProc") and not s.get("lazyOther")
        ]

        def _evict_new_cache_entries(
            prev_entries: dict[tuple[Any, ...], int],
        ) -> None:
            for k in list(self._run_cache.keys()):
                cur = self._run_cache.get(k)
                if cur is None or prev_entries.get(k) == id(cur):
                    continue
                evicted = self._run_cache.pop(k, None)
                if evicted is not None and id(evicted.run_obj) not in self._pinned_run_obj_ids():
                    _close_run_obj(evicted.run_obj)

        def _try_companion_only_open(
            missing_src: str, missing_label: str
        ) -> dict[str, Any] | None:
            if not req.get("_syncCompanions", True) or not self._has_other_euxfel_configs():
                return None
            snap_comp = self._snapshot_state()
            old_run_comp = self.run_obj
            prev_cache_entries = {k: id(e) for k, e in self._run_cache.items()}
            saved_active_cfg = snap_comp["config_states"].get(self.active_config)
            deferred_alt_entries: list[_RunCacheEntry] = []
            self._pin_run_obj(old_run_comp)

            def _cleanup_deferred_alt() -> None:
                if not deferred_alt_entries:
                    return
                pinned_now = self._pinned_run_obj_ids()
                for e in deferred_alt_entries:
                    if id(e.run_obj) not in pinned_now:
                        _close_run_obj(e.run_obj)
                deferred_alt_entries.clear()

            try:
                try:
                    self.proposal = new_proposal
                    self.proposal_dir = new_proposal_dir
                    self.run_number = new_run_number
                    self.opened_by_path = new_opened_by_path
                    self.data_type = new_data_type
                    self._loaded_data_type = loaded_data_type
                    self.run_dir = new_run_dir
                    self.sibling_runs = new_sibling_runs
                    self.display_label = new_display_label
                    self.run_obj = run_obj
                    self.sources = active
                    self.empty_sources = empty_xrd
                    self.pp_channels = pp_priority + pp_other[:120]
                    self._bind_run_entry(run_entry)
                    self._last_cache_hit = cache_hit
                    prev_bypass_comp = self._bypass_disk_read
                    prev_staged_comp = self._staged_disk_writes
                    prev_pending_gen_comp = self._pending_refresh_gen
                    pending_gen_comp: tuple[int, str] | None = (
                        (time.time_ns(), secrets.token_hex(8))
                        if force_refresh
                        else None
                    )
                    staged_comp_writes: list[tuple[str, tuple[Any, ...], dict[str, Any]]] | None = (
                        [] if force_refresh else None
                    )
                    if force_refresh:
                        self._bypass_disk_read = True
                        self._staged_disk_writes = staged_comp_writes
                        self._pending_refresh_gen = pending_gen_comp
                    try:
                        companions, comp_warnings = self._sync_companion_configs(
                            0,
                            raw_shot,
                            int(req.get("frame", 0)),
                            require_same_run=False,
                            no_write_npy=bool(req.get("_noWriteNpy", False)),
                            defer_alt_entries=(
                                deferred_alt_entries if force_refresh else None
                            ),
                        )
                    finally:
                        self._bypass_disk_read = prev_bypass_comp
                        self._staged_disk_writes = prev_staged_comp
                        self._pending_refresh_gen = prev_pending_gen_comp
                except Exception:
                    self._restore_state(snap_comp)
                    _evict_new_cache_entries(prev_cache_entries)
                    _cleanup_deferred_alt()
                    return None

                if not companions:
                    self._restore_state(snap_comp)
                    _evict_new_cache_entries(prev_cache_entries)
                    _cleanup_deferred_alt()
                    return None

                if force_refresh:
                    self._commit_force_refresh(
                        run_entry,
                        proposal=new_proposal,
                        run_number=new_run_number,
                        run_dir=new_run_dir,
                        proposal_dir=new_proposal_dir,
                        keep_entries=deferred_alt_entries,
                        refresh_gen=pending_gen_comp,
                    )
                    if staged_comp_writes:
                        self._flush_staged_disk_writes(staged_comp_writes)
                elif run_entry is not None:
                    self._store_cached_run(run_entry)
            finally:
                self._unpin_run_obj(old_run_comp)

            # Preserve the active configuration's truthful run/source metadata while
            # recording the browsed run cursor so +/- stepping keeps moving forward.
            if saved_active_cfg is not None:
                self.config_states[self.active_config] = {
                    **saved_active_cfg,
                    "auto_dark": dict(saved_active_cfg.get("auto_dark", {})),
                    "pp_config": dict(saved_active_cfg.get("pp_config", {})),
                }
            else:
                self.config_states.pop(self.active_config, None)
            kept_shot: int | None = None
            if raw_shot is not None:
                kept_shot = int(raw_shot)
            else:
                snap_entries = snap_comp.get("frame_entries") or []
                snap_frame = int(snap_comp.get("current_frame", 0))
                if (
                    snap_comp.get("pp_config", {}).get("enabled")
                    and not snap_comp.get("pp_no_shots")
                    and 0 <= snap_frame < len(snap_entries)
                    and snap_entries[snap_frame][3] is not None
                ):
                    kept_shot = int(snap_entries[snap_frame][3])
                else:
                    kept_shot = self._browse_shot_cursor.get(self.active_config)
            if kept_shot is not None and kept_shot >= 1:
                self._browse_shot_cursor[self.active_config] = int(kept_shot)
            else:
                self._browse_shot_cursor.pop(self.active_config, None)
            self.frame_entries = []
            self.total_shots = 0
            if new_run_number is not None:
                self._browse_run_cursor[self.active_config] = (
                    new_proposal,
                    new_data_type,
                    new_run_number,
                )

            scope_comp = (
                self.proposal,
                self.data_type,
                str(self.run_dir.parent) if self.run_dir is not None else None,
            )
            if scope_comp != self._latest_scope:
                self._latest_scope = scope_comp
                self.latest_seen_run = self.run_number
                self._pending_snapshots.clear()
                self._failed_runs.clear()
            elif self.run_number is not None:
                if self.latest_seen_run is None or self.run_number > self.latest_seen_run:
                    self.latest_seen_run = self.run_number
                self._failed_runs.pop(self.run_number, None)
                self._pending_snapshots.pop(self.run_number, None)
            if old_run_comp is not None and old_run_comp is not run_obj:
                self._close_if_uncached(old_run_comp)

            kept_run = self._format_kept_run(
                saved_active_cfg.get("run_number")
                if isinstance(saved_active_cfg, dict)
                else snap_comp.get("run_number")
            )
            is_empty = any(s["dataset"] == missing_src for s in empty_xrd)
            active_warn = (
                f"Config {self.active_config + 1} ({missing_label}): "
                f"{'0 frames in' if is_empty else 'not in'} {new_display_label} ({kept_run})"
            )
            all_warnings = [active_warn, *comp_warnings]
            return {
                "ok": True,
                "keepActiveImage": True,
                "companionFrames": companions,
                "companionWarnings": all_warnings,
                "euxfel": {
                    "companionWarnings": all_warnings,
                    "cache": self._cache_stats(),
                },
            }

        if fallback_opened:
            # We only fell back to data="all" because the requested single-side mode
            # (e.g. proc) was missing or empty; never silently hijack the active config
            # onto a wrong-side detector—sync companions only or return a clear error.
            missing_src = str(requested_source or self.selected_source or "")
            missing_label = self.locked_label or missing_src or new_data_type
            partial = _try_companion_only_open(missing_src, missing_label)
            if partial is not None:
                return partial
            self._close_if_uncached(run_obj)
            if (
                new_data_type == "proc"
                and new_proposal is not None
                and new_run_number is not None
                and new_proposal_dir is not None
                and (new_proposal_dir / "raw" / f"r{new_run_number:04d}").is_dir()
            ):
                return {
                    "ok": False,
                    "error": (
                        f"No processed (proc) data found for p{new_proposal:06d} / r{new_run_number:04d}. "
                        "Try switching Data to 'all' or 'raw'."
                    ),
                }
            return {
                "ok": False,
                "error": f"No 2D detector frames found in {new_display_label}.",
            }

        chosen_source: str | None = None
        if requested_source and any(
            s["dataset"] == requested_source for s in real_active
        ):
            chosen_source = str(requested_source)
        elif requested_detector:
            target_unit_hint = str(req.get("_targetUnit") or "").strip().upper()
            source_hint = str(req.get("sourceHint") or "").strip()
            match = None
            same_detector = [
                s for s in real_active if s.get("detector") == requested_detector
            ]
            if source_hint and same_detector:
                match = self._match_dark_source(same_detector, source_hint)
            if match is None and target_unit_hint:
                match = next(
                    (
                        s
                        for s in same_detector
                        if target_unit_hint in s["source"].upper()
                        and s.get("calibrated")
                    ),
                    None,
                )
            if match is None and same_detector:
                match = same_detector[0]
            if match is None:
                self._close_if_uncached(run_obj)
                avail = ", ".join(s["label"] for s in active[:4])
                return {
                    "ok": False,
                    "error": (
                        f"No active {requested_detector.capitalize()} frames found in "
                        f"{new_display_label} (available: {avail})."
                    ),
                }
            chosen_source = match["dataset"]
        elif requested_source and strict_source:
            missing_label = self.locked_label or str(requested_source)
            partial = _try_companion_only_open(str(requested_source), missing_label)
            if partial is not None:
                return partial
            self._close_if_uncached(run_obj)
            avail = ", ".join(s["label"] for s in active[:4])
            return {
                "ok": False,
                "error": (
                    f"{new_display_label} has no {missing_label} frames "
                    f"(detector locked; available: {avail})."
                ),
            }
        elif self.selected_source and any(
            s["dataset"] == self.selected_source for s in real_active
        ):
            chosen_source = self.selected_source
        elif self.selected_source and effective_lock:
            missing_label = self.locked_label or self.selected_source
            partial = _try_companion_only_open(self.selected_source, missing_label)
            if partial is not None:
                return partial
            self._close_if_uncached(run_obj)
            avail = ", ".join(s["label"] for s in active[:4])
            return {
                "ok": False,
                "error": (
                    f"{new_display_label} has no {missing_label} frames "
                    f"(detector locked; available: {avail})."
                ),
            }
        else:
            chosen_source = real_active[0]["dataset"] if real_active else active[0]["dataset"]

        # Snapshot active session BEFORE mutating so any failure in _rebuild_frame_index
        # or _read_frame rolls back cleanly with old_run still open and intact.
        snap = self._snapshot_state()
        old_run = self.run_obj
        self._pin_run_obj(old_run)
        try:
            self.proposal = new_proposal
            self.proposal_dir = new_proposal_dir
            self.run_number = new_run_number
            self.opened_by_path = new_opened_by_path
            self.data_type = new_data_type
            self._loaded_data_type = loaded_data_type
            self.run_dir = new_run_dir
            self.sibling_runs = new_sibling_runs
            self.display_label = new_display_label
            self.run_obj = run_obj
            self.detector_lock = effective_lock
            self._bind_run_entry(run_entry)
            self._last_cache_hit = cache_hit
            if isinstance(req.get("pulsePicker"), dict):
                self._apply_pp_patch(req["pulsePicker"])
            self._apply_run_modes(req)
            if req.get("pulseMode") in ("step", "mean", "sum"):
                self.pulse_mode = req["pulseMode"]

            self.sources = active
            self.empty_sources = empty_xrd
            self.pp_channels = pp_priority + pp_other[:120]
            current_channel = str(self.pp_config.get("channel") or "")
            if current_channel and current_channel not in self.pp_channels:
                self._ensure_pp_channels_for([current_channel])
            if current_channel and current_channel not in self.pp_channels:
                self.pp_config["enabled"] = False
                self.pp_config["channel"] = pp_priority[0] if pp_priority else ""
            elif not current_channel and pp_priority:
                self.pp_config["channel"] = pp_priority[0]

            self.selected_source = chosen_source
            chosen_meta = next((s for s in self.sources if s["dataset"] == chosen_source), None)
            self.locked_label = (
                str(chosen_meta["label"]) if chosen_meta and chosen_meta.get("label") else chosen_source
            )
            self.locked_calibrated = bool(chosen_meta.get("calibrated", False)) if chosen_meta else False
            if req.get("_autoDisableAutoDarkOnCalibrated"):
                self._disable_auto_dark_if_calibrated(False)

            prev_bypass = self._bypass_disk_read
            prev_staged = self._staged_disk_writes
            prev_pending_gen = self._pending_refresh_gen
            pending_gen: tuple[int, str] | None = (
                (time.time_ns(), secrets.token_hex(8)) if force_refresh else None
            )
            staged_writes: list[tuple[str, tuple[Any, ...], dict[str, Any]]] | None = (
                [] if force_refresh else None
            )
            if force_refresh:
                self._bypass_disk_read = True
                self._staged_disk_writes = staged_writes
                self._pending_refresh_gen = pending_gen
            try:
                self._rebuild_frame_index()
                if (
                    raw_shot is not None
                    and self.pp_config.get("enabled")
                    and not self.pp_no_shots
                    and self.total_shots > 0
                ):
                    target_frame = self._frame_index_for_shot(raw_shot)
                else:
                    target_frame = int(req.get("frame") or 0)
                if req.get("_skipRender"):
                    if self.frame_entries:
                        self.current_frame = max(
                            0, min(target_frame, len(self.frame_entries) - 1)
                        )
                    else:
                        self.current_frame = 0
                    reply = {
                        "ok": True,
                        "frame": self.current_frame,
                        "frames": len(self.frame_entries),
                    }
                else:
                    reply = (
                        self._read_frame(target_frame, no_write_npy=True)
                        if req.get("_noWriteNpy")
                        else self._read_frame(target_frame)
                    )
            finally:
                self._bypass_disk_read = prev_bypass
                self._staged_disk_writes = prev_staged
                self._pending_refresh_gen = prev_pending_gen
        except Exception:
            for pf_idx in list(preflight_futures.keys()):
                self._retire_companion_worker(pf_idx)
            preflight_futures.clear()
            self._unpin_run_obj(old_run)
            if run_obj is not old_run:
                self._close_if_uncached(run_obj)
            self._restore_state(snap)
            raise
        self._unpin_run_obj(old_run)

        # Commit succeeded: store in LRU cache, evict stale sibling data-type entries
        # on forceRefresh, advance latest_seen_run, and keep previous run cached.
        if force_refresh:
            self._commit_force_refresh(
                run_entry,
                proposal=self.proposal,
                run_number=self.run_number,
                run_dir=self.run_dir,
                proposal_dir=self.proposal_dir,
                refresh_gen=pending_gen,
            )
            if staged_writes:
                self._flush_staged_disk_writes(staged_writes)
        elif run_entry is not None:
            self._store_cached_run(run_entry)
        if isinstance(reply.get("euxfel"), dict):
            reply["euxfel"]["cache"] = self._cache_stats()
        scope = (
            self.proposal,
            self.data_type,
            str(self.run_dir.parent) if self.run_dir is not None else None,
        )
        if scope != self._latest_scope:
            self._latest_scope = scope
            self.latest_seen_run = self.run_number
            self._pending_snapshots.clear()
            self._failed_runs.clear()
        elif self.run_number is not None:
            if self.latest_seen_run is None or self.run_number > self.latest_seen_run:
                self.latest_seen_run = self.run_number
            self._failed_runs.pop(self.run_number, None)
            self._pending_snapshots.pop(self.run_number, None)
        if old_run is not None and old_run is not run_obj:
            self._close_if_uncached(old_run)
        self._browse_run_cursor.pop(self.active_config, None)
        self._browse_shot_cursor.pop(self.active_config, None)
        self._save_active_config(force_run=True)

        if req.get("_syncCompanions", True):
            ex_meta = reply.get("euxfel") or {}
            prev_bypass_comp = self._bypass_disk_read
            if force_refresh:
                self._bypass_disk_read = True
            try:
                companions, warnings = self._sync_companion_configs(
                    int(ex_meta.get("trainId", 0)),
                    ex_meta.get("shotIndex"),
                    int(reply.get("frame", 0)),
                    require_same_run=False,
                    target_pulse=ex_meta.get("pulseIndex"),
                    no_write_npy=bool(req.get("_noWriteNpy", False)),
                    preflight_futures=preflight_futures or None,
                )
            finally:
                self._bypass_disk_read = prev_bypass_comp
            if companions:
                reply["companionFrames"] = companions
            if warnings:
                reply["companionWarnings"] = warnings
                if isinstance(reply.get("euxfel"), dict):
                    reply["euxfel"]["companionWarnings"] = warnings
        if preflight_futures:
            for pf_idx in list(preflight_futures.keys()):
                self._retire_companion_worker(pf_idx)
            preflight_futures.clear()
        if req.get("_returnCompanionState"):
            reply["companionState"] = self._build_companion_state_meta()
        if isinstance(reply.get("euxfel"), dict):
            reply["euxfel"]["cache"] = self._cache_stats()
        return reply

    def _reopen_saved_config_run(
        self,
        cfg: dict[str, Any],
        *,
        root: Any,
        frame: int | None = None,
        detector_lock: bool | None = None,
        source: str | None = None,
    ) -> dict[str, Any] | None:
        target_frame = int(cfg.get("current_frame", 0)) if frame is None else int(frame)
        target_source = self.selected_source if source is None else source
        if cfg.get("opened_by_path") and cfg.get("run_dir"):
            open_req: dict[str, Any] = {
                "path": cfg["run_dir"],
                "root": root,
                "source": target_source,
                "frame": target_frame,
                "pulsePicker": dict(self.pp_config),
                "autoDark": dict(self.auto_dark),
                "pulseMode": self.pulse_mode,
                "averageRun": self.average_run,
                "_syncCompanions": False,
            }
        elif cfg.get("proposal") is not None and cfg.get("run_number") is not None:
            open_req = {
                "proposal": cfg["proposal"],
                "run": cfg["run_number"],
                "data": cfg.get("data_type") or self.data_type,
                "root": root,
                "source": target_source,
                "frame": target_frame,
                "pulsePicker": dict(self.pp_config),
                "autoDark": dict(self.auto_dark),
                "pulseMode": self.pulse_mode,
                "averageRun": self.average_run,
                "_syncCompanions": False,
            }
        elif cfg.get("run_dir"):
            open_req = {
                "path": cfg["run_dir"],
                "root": root,
                "source": target_source,
                "frame": target_frame,
                "pulsePicker": dict(self.pp_config),
                "autoDark": dict(self.auto_dark),
                "pulseMode": self.pulse_mode,
                "averageRun": self.average_run,
                "_syncCompanions": False,
            }
        else:
            return None
        if detector_lock is not None:
            open_req["detectorLock"] = detector_lock
        if (
            source is not None
            and source != self.selected_source
            and not self.locked_calibrated
            and self.auto_dark.get("enabled")
        ):
            open_req["_autoDisableAutoDarkOnCalibrated"] = True
        return self.open_run(open_req)

    def _handle_restore_session(self, req: dict[str, Any]) -> dict[str, Any]:
        closed_ids: set[int] = set()
        for entry in list(self._run_cache.values()):
            if id(entry.run_obj) not in closed_ids:
                closed_ids.add(id(entry.run_obj))
                _close_run_obj(entry.run_obj)
        if self._active_run_entry is not None and id(self._active_run_entry.run_obj) not in closed_ids:
            closed_ids.add(id(self._active_run_entry.run_obj))
            _close_run_obj(self._active_run_entry.run_obj)
        self._run_cache.clear()
        self._transient_pins.clear()
        if self.run_obj is not None:
            if id(self.run_obj) not in closed_ids:
                _close_run_obj(self.run_obj)
            self.run_obj = None
        self._close_all_companions(total_budget=0.35)
        self.config_states.clear()
        self._browse_run_cursor.clear()
        self._browse_shot_cursor.clear()
        self._bind_run_entry(None)
        self._last_cache_hit = False
        self._pending_snapshots.clear()
        self._failed_runs.clear()
        self._latest_scope = None
        self.latest_seen_run = None
        self._loaded_data_type = "all"
        self.sources = []
        self.empty_sources = []
        self.pp_channels = []
        self.pp_no_shots = False
        self.shot_checks_by_tid = {}
        self.frame_entries = []
        self.total_shots = 0
        self.current_frame = 0
        self.sibling_runs = []
        self.proposal = None
        self.run_number = None
        self.opened_by_path = False
        self.run_dir = None
        self.proposal_dir = None
        self.display_label = ""

        raw_configs = req.get("configs")
        if isinstance(raw_configs, dict):
            for idx_key, raw in raw_configs.items():
                if not isinstance(raw, dict):
                    continue
                try:
                    idx = int(idx_key)
                except (TypeError, ValueError):
                    continue
                if idx < 0 or idx >= 1024:
                    continue
                src = str(raw.get("selectedSource") or raw.get("selected_source") or "")
                try:
                    dtype = _validate_data_type(
                        raw.get("data") or raw.get("data_type"), default="all"
                    )
                except ValueError:
                    dtype = "all"
                prop_raw = raw.get("proposal")
                run_raw = raw.get("run") if "run" in raw else raw.get("run_number")
                try:
                    prop_val = int(prop_raw) if prop_raw is not None else None
                except (TypeError, ValueError):
                    prop_val = None
                try:
                    run_val = int(run_raw) if run_raw is not None else None
                except (TypeError, ValueError):
                    run_val = None
                run_dir_raw = raw.get("runDir") or raw.get("displayPath") or raw.get("run_dir")
                run_dir_str = str(run_dir_raw) if run_dir_raw else None
                if run_dir_str and run_dir_str.endswith("_avg"):
                    run_dir_str = run_dir_str[:-4]
                opened_by_path = bool(
                    raw.get("openedByPath", raw.get("opened_by_path", False))
                )
                pp_raw = raw.get("pulsePicker") or raw.get("pp_config")
                pp_cfg = {
                    "enabled": False,
                    "channel": "",
                    "offset": 0,
                    "window": 0,
                    "check": True,
                }
                if isinstance(pp_raw, dict):
                    if "enabled" in pp_raw:
                        pp_cfg["enabled"] = bool(pp_raw["enabled"])
                    if pp_raw.get("channel"):
                        pp_cfg["channel"] = str(pp_raw["channel"])
                    if pp_raw.get("offset") is not None:
                        pp_cfg["offset"] = _clamp_int(
                            pp_raw["offset"], -_MAX_PP_OFFSET, _MAX_PP_OFFSET, 0
                        )
                    if pp_raw.get("window") is not None:
                        pp_cfg["window"] = _clamp_int(
                            pp_raw["window"], 0, _MAX_PP_WINDOW, 0
                        )
                    if "check" in pp_raw:
                        pp_cfg["check"] = bool(pp_raw["check"])
                ad_raw = raw.get("autoDark") or raw.get("auto_dark")
                ad_cfg = {"enabled": False, "frames": 10}
                if isinstance(ad_raw, dict):
                    if "enabled" in ad_raw:
                        ad_cfg["enabled"] = bool(ad_raw["enabled"])
                    if ad_raw.get("frames") is not None:
                        ad_cfg["frames"] = _clamp_int(
                            ad_raw["frames"], 1, _MAX_DARK_FRAMES, 10
                        )
                pulse_mode = str(raw.get("pulseMode") or raw.get("pulse_mode") or "step")
                if pulse_mode not in ("step", "mean", "sum"):
                    pulse_mode = "step"
                try:
                    frame_val = max(0, int(raw.get("frame", raw.get("current_frame", 0)) or 0))
                except (TypeError, ValueError):
                    frame_val = 0
                locked_cal = raw.get("lockedCalibrated")
                if locked_cal is None:
                    src_u = src.upper()
                    locked_cal = bool(
                        "CORR" in src_u
                        or "JNGFR" in src_u
                        or "__LAZY_PROC__" in src_u
                        or dtype == "proc"
                    )
                average_run = bool(raw.get("averageRun", raw.get("average_run", False)))
                if average_run:
                    ad_cfg["enabled"] = False
                self.config_states[idx] = {
                    "selected_source": src,
                    "detector_lock": bool(raw.get("detectorLock", raw.get("detector_lock", True))),
                    "locked_label": str(raw.get("lockedLabel") or raw.get("locked_label") or src),
                    "locked_calibrated": bool(locked_cal),
                    "auto_dark": ad_cfg,
                    "pulse_mode": pulse_mode,
                    "average_run": average_run,
                    "pp_config": pp_cfg,
                    "current_frame": frame_val,
                    "proposal": prop_val,
                    "run_number": run_val,
                    "data_type": dtype,
                    "run_dir": run_dir_str,
                    "opened_by_path": opened_by_path,
                }

        self.active_config = int(req.get("activeConfig", 0))
        active_cfg = self.config_states.get(self.active_config)
        if active_cfg is None:
            self._clear_active_detector_fields()
            return {"ok": True, "restoredConfigs": len(self.config_states), "activeRunRestored": False}

        self._apply_saved_config_fields(active_cfg)
        self.proposal = active_cfg.get("proposal")
        self.run_number = active_cfg.get("run_number")
        self.data_type = str(active_cfg.get("data_type") or "all")

        if not req.get("openActiveRun", True):
            return {"ok": True, "restoredConfigs": len(self.config_states), "activeRunRestored": False}

        open_req: dict[str, Any] = {
            "data": self.data_type,
            "root": req.get("root"),
            "source": self.selected_source or None,
            "frame": self.current_frame,
            "pulsePicker": dict(self.pp_config),
            "pulseMode": self.pulse_mode,
            "autoDark": dict(self.auto_dark),
            "averageRun": self.average_run,
            "detectorLock": self.detector_lock,
            "_syncCompanions": False,
            "_skipRender": True,
        }
        if active_cfg.get("opened_by_path") and active_cfg.get("run_dir"):
            open_req["path"] = active_cfg["run_dir"]
        elif self.proposal is not None and self.run_number is not None:
            open_req["proposal"] = self.proposal
            open_req["run"] = self.run_number
        elif active_cfg.get("run_dir"):
            open_req["path"] = active_cfg["run_dir"]
        else:
            return {"ok": True, "restoredConfigs": len(self.config_states), "activeRunRestored": False}

        try:
            res = self.open_run(open_req)
            if (
                not res.get("ok")
                and "proposal" in open_req
                and open_req.get("data") != "all"
            ):
                retry_req = dict(open_req)
                retry_req["data"] = "all"
                retry_res = self.open_run(retry_req)
                if retry_res.get("ok"):
                    res = retry_res
            if not res.get("ok"):
                return {
                    "ok": True,
                    "restoredConfigs": len(self.config_states),
                    "activeRunRestored": False,
                    "warning": res.get("error"),
                }
        except Exception as exc:
            return {
                "ok": True,
                "restoredConfigs": len(self.config_states),
                "activeRunRestored": False,
                "warning": str(exc),
            }
        return {"ok": True, "restoredConfigs": len(self.config_states), "activeRunRestored": True}

    def handle(self, req: dict[str, Any]) -> dict[str, Any]:
        op = req.get("op")
        root = req.get("root")
        if root:
            self._root = str(root)
        if "suspendedConfigs" in req and isinstance(req.get("suspendedConfigs"), list):
            self._suspended_configs = {
                int(i)
                for i in req["suspendedConfigs"]
                if isinstance(i, int) and not isinstance(i, bool)
            }
        if (
            op not in ("sync_config", "restore_session", "get_latest_dark")
            and "activeConfig" in req
            and req["activeConfig"] is not None
        ):
            req_cfg = int(req["activeConfig"])
            if req_cfg != self.active_config:
                self._handle_sync_config({"action": "select", "index": req_cfg})
        if op == "restore_session":
            return self._handle_restore_session(req)
        if op == "clear_cache":
            return self.clear_cache()
        if op == "sync_match_frame":
            if not self.run_obj or not self.frame_entries:
                return {
                    "ok": True,
                    "noMatch": True,
                    "lockedLabel": self.locked_label,
                    "companionState": self._build_companion_state_meta(),
                }
            target_tid = int(req.get("targetTid") or 0)
            target_shot = req.get("targetShot")
            fallback_frame = int(req.get("fallbackFrame") or 0)
            target_pulse = req.get("targetPulse")
            target_source = str(req.get("targetSource") or "")
            preflight_frame = req.get("preflightFrame")
            matched_idx = self._find_frame_for_train(
                target_tid,
                target_shot,
                fallback_frame,
                target_pulse=target_pulse,
                target_source=target_source,
            )
            if matched_idx is None:
                return {
                    "ok": True,
                    "noMatch": True,
                    "lockedLabel": self.locked_label,
                    "companionState": self._build_companion_state_meta(),
                }
            if preflight_frame is not None and matched_idx == int(preflight_frame):
                return {
                    "ok": True,
                    "reusePreflight": True,
                    "frame": matched_idx,
                    "companionState": self._build_companion_state_meta(),
                }
            matched_reply = self._read_frame(matched_idx)
            matched_reply["companionState"] = self._build_companion_state_meta()
            return matched_reply
        if op == "probe":
            return {
                "ok": True,
                "available": extra_data is not None and _is_euxfel_environment(),
                "extraDataVersion": getattr(extra_data, "__version__", None),
            }
        if op == "list_proposals":
            return _discover_proposals(req.get("startDir"), root=root)
        if op == "list_runs":
            proposal = req.get("proposal")
            data_type = _validate_data_type(req.get("data"), default="all")
            if proposal is None:
                return {"ok": False, "error": "Proposal number is required."}
            prop_dir = _find_proposal_dir(int(proposal))
            if root and (prop_dir is None or not _validate_within_root(prop_dir, root)):
                return _forbidden_reply()
            if not prop_dir:
                return {
                    "ok": False,
                    "error": f"Cannot locate proposal p{int(proposal):06d} on GPFS.",
                }
            runs = _list_proposal_runs(prop_dir, data_type)
            self._store_sibling_runs_cache(prop_dir, data_type, runs)
            return {
                "ok": True,
                "proposal": int(proposal),
                "data": data_type,
                "proposalDir": str(prop_dir),
                "runs": runs,
            }
        if op == "inspect_run":
            return self.inspect_run(req)
        if op == "open_run":
            req = {k: v for k, v in req.items() if not str(k).startswith("_")}
            return self.open_run(req)
        if op == "sync_config":
            return self._handle_sync_config(req)
        if op == "get_frame":
            cfg = self.config_states.get(self.active_config)
            if not self.run_obj and cfg is None:
                return {"ok": False, "error": "No EuXFEL run is open."}
            source = req.get("source")
            switching_source = bool(source and source != self.selected_source)
            prev_average_run = self.average_run
            prev_frame = self.current_frame
            if not switching_source:
                self.average_run = False
            try:
                if cfg is not None and not self._config_matches_loaded_run(cfg):
                    is_lazy_placeholder = bool(
                        isinstance(source, str)
                        and (
                            source.startswith("__lazy_proc__::")
                            or source.startswith("__lazy_other__::")
                        )
                    )
                    reopened = self._reopen_saved_config_run(
                        cfg,
                        root=root,
                        frame=int(req.get("frame", self.current_frame)),
                        source=(
                            source
                            if (switching_source and not is_lazy_placeholder)
                            else None
                        ),
                    )
                    if reopened is not None and not reopened.get("ok"):
                        self.average_run = prev_average_run
                        self.current_frame = prev_frame
                        return reopened
                    if reopened is not None and not switching_source:
                        ex_meta = reopened.get("euxfel") or {}
                        companions, warnings = self._sync_companion_configs(
                            int(ex_meta.get("trainId", 0)),
                            ex_meta.get("shotIndex"),
                            int(reopened.get("frame", 0)),
                            require_same_run=True,
                            target_pulse=ex_meta.get("pulseIndex"),
                        )
                        if companions:
                            reopened["companionFrames"] = companions
                        if warnings:
                            reopened["companionWarnings"] = warnings
                            if isinstance(reopened.get("euxfel"), dict):
                                reopened["euxfel"]["companionWarnings"] = warnings
                        return reopened
                    if (
                        reopened is not None
                        and switching_source
                        and self.selected_source == source
                    ):
                        return reopened
                if not self.run_obj:
                    self.average_run = prev_average_run
                    self.current_frame = prev_frame
                    return {"ok": False, "error": "No EuXFEL run is open."}
                if switching_source:
                    src_meta = next(
                        (s for s in self.sources if s["dataset"] == source), None
                    )
                    # If another configuration already expanded a `__lazy_other__::`
                    # placeholder in the shared source list, resolve it by instrument.
                    if (
                        src_meta is None
                        and isinstance(source, str)
                        and source.startswith("__lazy_other__::")
                    ):
                        target_instr_old = source.split("::", 1)[1]
                        expanded_meta = next(
                            (
                                s
                                for s in self.sources
                                if s.get("source") == target_instr_old
                                and not s.get("lazyOther")
                                and not s.get("lazyProc")
                            ),
                            None,
                        )
                        if expanded_meta is not None:
                            src_meta = expanded_meta
                            source = expanded_meta["dataset"]
                    # Transparently upgrade from raw-only fast-path or lazyOther XRD-only discovery
                    # when user selects a calibrated proc detector or non-XRD camera.
                    is_lazy_other = bool(src_meta is not None and src_meta.get("lazyOther"))
                    is_lazy_proc = bool(src_meta is not None and src_meta.get("lazyProc"))
                    needs_full_discover = (
                        src_meta is None
                        and self._active_run_entry is not None
                        and not self._active_run_entry.sources_complete
                    )
                    expand_in_place = bool(
                        (is_lazy_other or (needs_full_discover and self.proposal is None))
                        and self.run_obj is not None
                    )
                    if expand_in_place:
                        # Atomically expand lazyOther placeholders in-place (works for
                        # both proposal and path-opened runs; preserves lazyProc entries).
                        target_instr = (
                            str(src_meta.get("source") or "")
                            if src_meta is not None
                            else str(source).split("::", 1)[0]
                        )
                        (
                            full_active,
                            full_empty,
                            full_pp_pri,
                            full_pp_oth,
                            full_sc,
                            full_pc,
                        ) = _discover_sources_from_run(
                            self.run_obj,
                            data_type=self._loaded_data_type,
                            include_pp=True,
                            xrd_only=False,
                            return_completeness=True,
                        )
                        resolved = (
                            next(
                                (s for s in full_active if s["dataset"] == source),
                                None,
                            )
                            if src_meta is None
                            else next(
                                (s for s in full_active if s["source"] == target_instr),
                                None,
                            )
                        )
                        if resolved is None:
                            return {
                                "ok": False,
                                "error": (
                                    f"No 2D frames found for {target_instr}."
                                    if src_meta is not None
                                    else f"Unknown source: {source}"
                                ),
                            }
                        merged_active = list(full_active)
                        if self._loaded_data_type == "raw" and self.data_type == "all":
                            existing_ds = {s["dataset"] for s in merged_active}
                            for s in self.sources:
                                if s.get("lazyProc") and s["dataset"] not in existing_ds:
                                    merged_active.append(s)
                        snap_lazy = self._snapshot_state()
                        prev_entry = self._active_run_entry
                        prev_entry_fields = (
                            (
                                list(prev_entry.active_sources),
                                list(prev_entry.empty_sources),
                                list(prev_entry.pp_priority),
                                list(prev_entry.pp_other),
                                prev_entry.sources_complete,
                                prev_entry.pp_complete,
                                prev_entry.persisted_meta,
                            )
                            if prev_entry is not None
                            else None
                        )
                        try:
                            prev_calibrated = self.locked_calibrated
                            self.sources = merged_active
                            self.empty_sources = full_empty
                            self.pp_channels = full_pp_pri + full_pp_oth[:120]
                            self.selected_source = resolved["dataset"]
                            self.locked_label = str(
                                resolved.get("label") or resolved["dataset"]
                            )
                            self.locked_calibrated = bool(
                                resolved.get("calibrated", False)
                            )
                            self._disable_auto_dark_if_calibrated(prev_calibrated)
                            self._rebuild_frame_index()
                            reply = self._read_frame(int(req.get("frame", 0)))
                            if prev_entry is not None:
                                prev_entry.active_sources = [
                                    s for s in merged_active if not s.get("lazyProc")
                                ]
                                prev_entry.empty_sources = list(full_empty)
                                prev_entry.pp_priority = list(full_pp_pri)
                                prev_entry.pp_other = list(full_pp_oth)
                                prev_entry.sources_complete = bool(full_sc)
                                prev_entry.pp_complete = bool(full_pc)
                                prev_entry.persisted_meta = False
                                self._store_cached_run(prev_entry)
                            self._browse_run_cursor.pop(self.active_config, None)
                            self._browse_shot_cursor.pop(self.active_config, None)
                            self._save_active_config()
                            return reply
                        except Exception:
                            self._restore_state(snap_lazy)
                            if prev_entry is not None and prev_entry_fields is not None:
                                (
                                    prev_entry.active_sources,
                                    prev_entry.empty_sources,
                                    prev_entry.pp_priority,
                                    prev_entry.pp_other,
                                    prev_entry.sources_complete,
                                    prev_entry.pp_complete,
                                    prev_entry.persisted_meta,
                                ) = prev_entry_fields
                            raise
                    if (
                        is_lazy_proc
                        or needs_full_discover
                        or (src_meta is None and self._loaded_data_type != self.data_type)
                    ) and self.proposal is not None and self.run_number is not None:
                        prev_calibrated = self.locked_calibrated
                        next_auto_dark = dict(self.auto_dark)
                        if (
                            src_meta is not None
                            and src_meta.get("calibrated")
                            and not prev_calibrated
                            and next_auto_dark.get("enabled")
                        ):
                            next_auto_dark["enabled"] = False
                        upgrade_req: dict[str, Any] = {
                            "proposal": self.proposal,
                            "run": self.run_number,
                            "data": self.data_type,
                            "root": root,
                            "frame": int(req.get("frame", 0)),
                            "pulsePicker": dict(self.pp_config),
                            "autoDark": next_auto_dark,
                            "pulseMode": self.pulse_mode,
                            "averageRun": self.average_run,
                            "strictSource": False,
                            "_disableRawFast": True,
                            "_forceFullDiscover": bool(needs_full_discover or is_lazy_proc),
                            "_autoDisableAutoDarkOnCalibrated": bool(
                                src_meta is None
                                and not prev_calibrated
                                and next_auto_dark.get("enabled")
                            ),
                            "_syncCompanions": False,
                        }
                        if src_meta is not None and src_meta.get("lazyProc"):
                            lazy_det = str(src_meta.get("detector") or "").strip().lower()
                            if lazy_det in ("varex", "jungfrau", "xrd"):
                                upgrade_req["detector"] = lazy_det
                            target_unit = str(src_meta.get("source") or "").upper()
                            if target_unit:
                                upgrade_req["_targetUnit"] = target_unit
                        else:
                            upgrade_req["source"] = source
                            target_unit = ""
                        reply = self.open_run(upgrade_req)
                        if reply.get("ok") and target_unit:
                            # Prefer the specific calibrated unit if multiple modules exist.
                            exact = next(
                                (
                                    s["dataset"]
                                    for s in self.sources
                                    if target_unit in s["source"].upper()
                                    and s.get("calibrated")
                                ),
                                None,
                            )
                            if exact and exact != self.selected_source:
                                return self.handle(
                                    {
                                        "op": "get_frame",
                                        "source": exact,
                                        "frame": int(req.get("frame", 0)),
                                        "root": root,
                                    }
                                )
                        return reply
                    if src_meta is None:
                        return {"ok": False, "error": f"Unknown source: {source}"}
                    snap = self._snapshot_state()
                    try:
                        prev_calibrated = self.locked_calibrated
                        self.selected_source = source
                        self.locked_label = str(src_meta.get("label") or source)
                        self.locked_calibrated = bool(
                            src_meta.get("calibrated", False)
                        )
                        self._disable_auto_dark_if_calibrated(prev_calibrated)
                        self._rebuild_frame_index()
                        reply = self._read_frame(
                            int(req.get("frame", self.current_frame))
                        )
                        self._save_active_config()
                        return reply
                    except Exception:
                        self._restore_state(snap)
                        raise
                if not any(s["dataset"] == self.selected_source for s in self.sources):
                    self.average_run = prev_average_run
                    self.current_frame = prev_frame
                    return {
                        "ok": False,
                        "error": f"{self.locked_label or self.selected_source} is not present in {self.display_label}.",
                    }
                reply = self._read_frame(int(req.get("frame", self.current_frame)))
                self._browse_run_cursor.pop(self.active_config, None)
                self._browse_shot_cursor.pop(self.active_config, None)
                self._save_active_config()
                ex_meta = reply.get("euxfel") or {}
                companions, warnings = self._sync_companion_configs(
                    int(ex_meta.get("trainId", 0)),
                    ex_meta.get("shotIndex"),
                    int(reply.get("frame", 0)),
                    require_same_run=True,
                    target_pulse=ex_meta.get("pulseIndex"),
                )
                if companions:
                    reply["companionFrames"] = companions
                if warnings:
                    reply["companionWarnings"] = warnings
                    if isinstance(reply.get("euxfel"), dict):
                        reply["euxfel"]["companionWarnings"] = warnings
                if isinstance(reply.get("euxfel"), dict):
                    reply["euxfel"]["cache"] = self._cache_stats()
                return reply
            except Exception:
                if not switching_source:
                    self.average_run = prev_average_run
                    self.current_frame = prev_frame
                raise
        if op == "configure":
            cfg = self.config_states.get(self.active_config)
            if not self.run_obj and cfg is None:
                return {"ok": False, "error": "No EuXFEL run is open."}
            snap = self._snapshot_state()
            try:
                if req.get("copyAutoDark"):
                    if cfg is not None and not self._config_matches_loaded_run(cfg):
                        opened = self._reopen_saved_config_run(cfg, root=root)
                        if not opened or not opened.get("ok"):
                            self._restore_state(snap)
                            return opened or {"ok": False, "error": "Run unavailable."}
                    if (not self.auto_dark.get("enabled") or self.average_run
                            or self.selected_source != req.get("source")
                            or self.run_number != req.get("run")
                            or self.proposal != req.get("proposal")
                            or self.current_frame != req.get("frame")):
                        return {"ok": False, "error": "Run or Auto dark changed. Select the frame again."}
                    return self._read_frame(self.current_frame, copy_dark=True)
                index_changed = False
                if "detectorLock" in req:
                    self.detector_lock = bool(req["detectorLock"])
                if isinstance(req.get("pulsePicker"), dict):
                    prev_pp = dict(self.pp_config)
                    self._apply_pp_patch(req["pulsePicker"])
                    if self.pp_config != prev_pp:
                        index_changed = True
                if req.get("pulseMode") in ("step", "mean", "sum"):
                    if req["pulseMode"] != self.pulse_mode:
                        self.pulse_mode = req["pulseMode"]
                        index_changed = True
                self._apply_run_modes(req)
                if cfg is not None and not self._config_matches_loaded_run(cfg):
                    reopened = self._reopen_saved_config_run(
                        cfg,
                        root=root,
                        frame=0 if index_changed else self.current_frame,
                        detector_lock=self.detector_lock,
                    )
                    if reopened is not None:
                        if not reopened.get("ok"):
                            self._restore_state(snap)
                        return reopened
                if not self.run_obj:
                    self._restore_state(snap)
                    return {"ok": False, "error": "No EuXFEL run is open."}
                if not any(s["dataset"] == self.selected_source for s in self.sources):
                    self._restore_state(snap)
                    return {
                        "ok": False,
                        "error": f"{self.locked_label or self.selected_source} is not present in {self.display_label}.",
                    }
                if index_changed:
                    self._rebuild_frame_index()
                    reply = self._read_frame(0)
                else:
                    reply = self._read_frame(self.current_frame)
                self._save_active_config()
                return reply
            except Exception:
                self._restore_state(snap)
                raise
        if op == "step_run":
            cfg = self.config_states.get(self.active_config)
            cursor = self._browse_run_cursor.get(self.active_config)
            cfg_prop = cfg.get("proposal") if cfg is not None else self.proposal
            cfg_dtype = str((cfg.get("data_type") if cfg is not None else "") or self.data_type)
            use_browse_cursor = (
                cursor is not None
                and cursor[0] == cfg_prop
                and self.proposal == cursor[0]
                and self.run_obj is not None
                and bool(self.sibling_runs)
                and any(r["run"] == cursor[2] for r in self.sibling_runs)
            )
            if not use_browse_cursor and cfg is not None and not self._config_matches_loaded_run(cfg):
                reopened = self._reopen_saved_config_run(cfg, root=root)
                if reopened is not None and not reopened.get("ok"):
                    return reopened
            base_run = cursor[2] if use_browse_cursor and cursor is not None else self.run_number
            step_data_type = (
                cursor[1] if use_browse_cursor and cursor is not None else cfg_dtype
            )
            if not self.run_obj or not self.sibling_runs or base_run is None:
                return {"ok": False, "error": "No adjacent runs available."}
            direction = 1 if int(req.get("direction", 1)) >= 0 else -1
            idx = next(
                (i for i, r in enumerate(self.sibling_runs) if r["run"] == base_run),
                -1,
            )
            nxt = idx + direction
            if nxt < 0 or nxt >= len(self.sibling_runs):
                return {"ok": False, "error": "Reached the end of available runs."}
            target = self.sibling_runs[nxt]
            cur_shot = self._current_shot_index()
            return self.open_run(
                {
                    "proposal": self.proposal,
                    "run": target["run"],
                    "data": step_data_type,
                    "path": target["path"] if self.proposal is None else None,
                    "root": root,
                    "source": self.selected_source,
                    "pulsePicker": self.pp_config,
                    "pulseMode": self.pulse_mode,
                    "averageRun": self.average_run,
                    "frame": 0,
                    **({"shotIndex": cur_shot} if cur_shot is not None else {}),
                }
            )
        if op == "open_latest":
            return self._open_latest_run(req)
        if op == "prefetch_frame":
            return self._handle_prefetch_frame(req)
        if op == "prefetch_run":
            return self._handle_prefetch_run(req)
        if op == "get_latest_dark":
            return self._handle_get_latest_dark(req)
        return {"ok": False, "error": f"Unknown op: {op}"}

    def _handle_prefetch_frame(self, req: dict[str, Any]) -> dict[str, Any]:
        """Warm the RAM + disk frame cache for one upcoming train (active + synced companions)
        without mutating current_frame or writing any temp `.npy` files."""
        if self.average_run or not self.run_obj or not self.frame_entries:
            return {"ok": True, "prefetched": False}
        cfg = self.config_states.get(self.active_config)
        if cfg is not None and not self._config_matches_loaded_run(cfg):
            return {"ok": True, "prefetched": False}
        if not any(s["dataset"] == self.selected_source for s in self.sources):
            return {"ok": True, "prefetched": False}
        target_frame = int(req.get("frame", -1))
        if target_frame < 0 or target_frame >= len(self.frame_entries):
            return {"ok": True, "prefetched": False}
        prev_frame = self.current_frame
        saved_cfg_states = {
            k: {
                **v,
                "auto_dark": dict(v.get("auto_dark", {})),
                "pp_config": dict(v.get("pp_config", {})),
            }
            for k, v in self.config_states.items()
        }
        try:
            reply = self._read_frame(target_frame, no_write_npy=True)
            ex_meta = reply.get("euxfel") or {}
            self._sync_companion_configs(
                int(ex_meta.get("trainId", 0)),
                ex_meta.get("shotIndex"),
                int(reply.get("frame", target_frame)),
                require_same_run=True,
                target_pulse=ex_meta.get("pulseIndex"),
                no_write_npy=True,
            )
        except Exception:
            return {"ok": True, "prefetched": False}
        finally:
            self.current_frame = prev_frame
            self.config_states = saved_cfg_states
        return {
            "ok": True,
            "prefetched": True,
            "frame": target_frame,
            "cache": self._cache_stats(),
        }

    def _handle_prefetch_run(self, req: dict[str, Any]) -> dict[str, Any]:
        """Warm the Tier-1 RAM + Tier-2 disk cache for one upcoming settled run using
        the current session settings (active + companion configs) without mutating
        any active session state or writing temp `.npy` files."""
        standalone = bool(req.get("standalone", False))
        if extra_data is None or (not standalone and not self.run_obj):
            return {"ok": True, "prefetched": False}
        run_num = req.get("run")
        proposal = req.get("proposal", self.proposal)
        path = req.get("path")
        root = req.get("root") or self._root
        data_type = _validate_data_type(req.get("data") or self.data_type, default="all")
        if run_num is None and not path:
            return {"ok": True, "prefetched": False}
        if proposal is not None and run_num is not None:
            run_int = int(run_num)
            prop_dir = (
                self.proposal_dir
                if self.proposal == int(proposal) and self.proposal_dir is not None
                else _find_proposal_dir(int(proposal))
            )
            if prop_dir is None or (root and not _validate_within_root(prop_dir, root)):
                return {"ok": True, "prefetched": False}
            cand_dirs = self._run_dirs_for_cache(prop_dir, run_int, data_type)
            if not cand_dirs or not all(_run_dir_ready(d, settle_seconds=2.0) for d in cand_dirs):
                return {"ok": True, "prefetched": False}
        elif path:
            p = Path(path)
            if (root and not _validate_within_root(p, root)) or not _run_dir_ready(
                p, settle_seconds=2.0
            ):
                return {"ok": True, "prefetched": False}

        snap = self._snapshot_state()
        saved_browse_cursor = dict(self._browse_run_cursor)
        saved_shot_cursor = dict(self._browse_shot_cursor)
        saved_latest_seen = self.latest_seen_run
        saved_latest_scope = self._latest_scope
        saved_pending = dict(self._pending_snapshots)
        saved_failed = dict(self._failed_runs)
        saved_last_hit = self._last_cache_hit
        old_run = self.run_obj
        self._pin_run_obj(old_run)
        prefetched = False
        try:
            if standalone:
                self.config_states = {}
                if isinstance(req.get("companions"), list):
                    for comp in req["companions"]:
                        if not isinstance(comp, dict) or "configIndex" not in comp:
                            continue
                        cidx = int(comp["configIndex"])
                        if cidx == self.active_config:
                            continue
                        self.config_states[cidx] = {
                            "selected_source": str(comp.get("source") or ""),
                            "detector_lock": bool(comp.get("detectorLock", True)),
                            "locked_label": str(comp.get("lockedLabel") or ""),
                            "locked_calibrated": bool(comp.get("lockedCalibrated", False)),
                            "auto_dark": (
                                dict(comp["autoDark"])
                                if isinstance(comp.get("autoDark"), dict)
                                else {"enabled": False, "frames": 10}
                            ),
                            "pulse_mode": str(comp.get("pulseMode") or "step"),
                            "average_run": bool(comp.get("averageRun", False)),
                            "pp_config": (
                                dict(comp["pulsePicker"])
                                if isinstance(comp.get("pulsePicker"), dict)
                                else {"enabled": False, "channel": "", "offset": 0, "window": 0, "check": True}
                            ),
                            "current_frame": 0,
                            "proposal": int(proposal) if proposal is not None else None,
                            "run_number": int(run_num) if run_num is not None else None,
                            "data_type": _validate_data_type(comp.get("data"), default=data_type),
                            "run_dir": None,
                        }
            open_req: dict[str, Any] = {
                "proposal": proposal,
                "run": int(run_num) if run_num is not None else None,
                "data": data_type,
                "path": path if proposal is None else None,
                "root": root,
                "source": req.get("source") if standalone else self.selected_source,
                "detectorLock": (
                    bool(req.get("detectorLock", True)) if standalone else self.detector_lock
                ),
                "pulsePicker": (
                    dict(req["pulsePicker"])
                    if standalone and isinstance(req.get("pulsePicker"), dict)
                    else dict(self.pp_config)
                ),
                "autoDark": (
                    dict(req["autoDark"])
                    if standalone and isinstance(req.get("autoDark"), dict)
                    else dict(self.auto_dark)
                ),
                "pulseMode": (
                    req.get("pulseMode")
                    if standalone and req.get("pulseMode") in ("step", "mean", "sum")
                    else self.pulse_mode
                ),
                "averageRun": (
                    bool(req.get("averageRun", False)) if standalone else self.average_run
                ),
                "frame": 0,
                "_syncCompanions": True,
                "_noWriteNpy": True,
            }
            reply = self.open_run(open_req)
            prefetched = bool(reply.get("ok"))
        except Exception:
            prefetched = False
        finally:
            if self.run_obj is not None and self.run_obj is not old_run:
                self._close_if_uncached(self.run_obj)
            self._restore_state(snap)
            self._browse_run_cursor = saved_browse_cursor
            self._browse_shot_cursor = saved_shot_cursor
            self.latest_seen_run = saved_latest_seen
            self._latest_scope = saved_latest_scope
            self._pending_snapshots = saved_pending
            self._failed_runs = saved_failed
            self._last_cache_hit = saved_last_hit
            self._unpin_run_obj(old_run)
            if standalone:
                # Ensure all background disk-cache writes are published before reporting
                # prefetched=True to the host / foreground worker process (M5).
                for dc in self._all_disk_caches():
                    dc.flush()
                # Close any cached handles in the dedicated prefetch worker so it
                # doesn't hold extra GPFS file descriptors or RAM between runs.
                for entry in list(self._run_cache.values()):
                    _close_run_obj(entry.run_obj)
                self._run_cache.clear()
        return {
            "ok": True,
            "prefetched": prefetched,
            "run": int(run_num) if run_num is not None else None,
            "cache": self._cache_stats(),
        }

    def _open_latest_run(self, req: dict[str, Any]) -> dict[str, Any]:
        cfg = self.config_states.get(self.active_config)
        cursor = self._browse_run_cursor.get(self.active_config)
        cfg_prop = cfg.get("proposal") if cfg is not None else self.proposal
        cursor_matches = (
            cursor is not None
            and cursor[0] == cfg_prop
            and self.proposal == cursor[0]
        )
        if (
            not cursor_matches
            and cfg is not None
            and not self._config_matches_loaded_run(cfg)
        ):
            reopened = self._reopen_saved_config_run(cfg, root=req.get("root"))
            if reopened is not None and not reopened.get("ok"):
                return reopened
        if not self.run_obj:
            return {"ok": False, "error": "No EuXFEL run is open."}

        latest_data_type = (
            cursor[1]
            if cursor_matches and cursor is not None
            else str((cfg.get("data_type") if cfg is not None else "") or self.data_type)
        )
        runs: list[dict[str, Any]] = []
        if self.proposal is not None:
            prop_dir = self.proposal_dir or _find_proposal_dir(self.proposal)
            if prop_dir is not None:
                self.proposal_dir = prop_dir
                runs = _list_proposal_runs(
                    prop_dir, latest_data_type, scan_budget_s=0.0, min_guaranteed=1
                )
                self._store_sibling_runs_cache(prop_dir, latest_data_type, runs)

        if not runs:
            parent_dir: Path | None = None
            if self.run_dir is not None and self.run_dir.parent.is_dir():
                parent_dir = self.run_dir.parent
            if parent_dir is None or not parent_dir.is_dir():
                return {
                    "ok": False,
                    "error": "Cannot locate run directory for latest run.",
                }
            runs = _list_runs_in_dir(parent_dir)

        if not runs:
            return {"ok": False, "error": "No runs found in proposal directory."}
        self.sibling_runs = runs
        target = runs[-1]
        target_run = int(target["run"])
        only_if_newer = bool(req.get("onlyIfNewer", False))

        if only_if_newer:
            # Compare against the highest run seen (not just current run_number)
            # so stepping back via any route doesn't immediately yank the user forward.
            watermark = max(self.latest_seen_run or 0, self.run_number or 0)
            if target_run <= watermark:
                return {"ok": True, "unchanged": True, "latestRun": watermark}
        elif (
            not cursor_matches
            and self.run_number is not None
            and target_run <= self.run_number
        ):
            return {"ok": True, "unchanged": True, "latestRun": self.run_number}

        target_path = Path(target["path"])
        target_dirs = self._run_dirs_for_run(target_run, target_path)
        sig: tuple[int, int] | None = None
        if only_if_newer:
            live_dirs = [d for d in target_dirs if not _is_archived_path(d)]
            if not target.get("archived") and live_dirs:
                settle = _clamp_settle(req.get("settleSeconds", 2.0))
                snap = _combined_run_snapshot(live_dirs)
                if snap is None:
                    return {"ok": True, "unchanged": True, "pendingRun": target_run}
                count, total_bytes, newest_mtime = snap
                sig = (count, total_bytes)
                if settle > 0:
                    prev_sig = self._pending_snapshots.get(target_run)
                    self._pending_snapshots[target_run] = sig
                    # Require both mtime settle and stable (file_count, total_bytes)
                    # across two consecutive polls so bursty GPFS writes finish.
                    if (time.time() - newest_mtime) < settle or prev_sig != sig:
                        return {"ok": True, "unchanged": True, "pendingRun": target_run}
                # Back off permanently failing runs until their files change on disk.
                failed = self._failed_runs.get(target_run)
                if failed is not None and failed[0] == sig and failed[1] >= 3:
                    return {
                        "ok": True,
                        "unchanged": True,
                        "pendingRun": target_run,
                        "pendingError": failed[2],
                    }

        # Snapshot active session state so a failed or half-written run restores
        # cleanly without corrupting the currently displayed run.
        snap_state = self._snapshot_state()
        cur_shot = self._current_shot_index()
        try:
            reply = self.open_run(
                {
                    "proposal": self.proposal,
                    "run": target_run,
                    "data": self.data_type,
                    "path": target["path"] if self.proposal is None else None,
                    "root": req.get("root"),
                    "source": self.selected_source,
                    "pulsePicker": self.pp_config,
                    "pulseMode": self.pulse_mode,
                    "averageRun": self.average_run,
                    "frame": 0,
                    **({"shotIndex": cur_shot} if cur_shot is not None else {}),
                }
            )
        except Exception as exc:
            reply = {"ok": False, "error": str(exc)}

        if not reply.get("ok"):
            self._restore_state(snap_state)
            if only_if_newer:
                err_msg = str(reply.get("error") or "Run not readable yet.")
                if sig is not None:
                    prev_fail = self._failed_runs.get(target_run)
                    attempts = (
                        (prev_fail[1] + 1)
                        if (prev_fail and prev_fail[0] == sig)
                        else 1
                    )
                    self._failed_runs[target_run] = (sig, attempts, err_msg)
                return {
                    "ok": True,
                    "unchanged": True,
                    "pendingRun": target_run,
                    "pendingError": err_msg,
                }
        return reply

    @staticmethod
    def _match_dark_source(
        sources: list[dict[str, Any]], hint_source: str
    ) -> dict[str, Any] | None:
        real_sources = [s for s in sources if not s.get("lazyProc")]
        if not real_sources:
            return None
        det_kind = lambda s: s.get("detector") or s.get("kind")
        hint = str(hint_source or "").strip()
        if not hint:
            return next((s for s in real_sources if det_kind(s) == "varex"), real_sources[0])
        hint_dev = hint.split("::", 1)[0]
        for s in real_sources:
            if s.get("dataset") == hint or s.get("source") == hint_dev:
                return s
        hint_kind, _, hint_label = _classify_detector_source(hint_dev, "")
        if hint_kind != "other":
            for s in real_sources:
                if det_kind(s) == hint_kind and s.get("label") == hint_label:
                    return s
            stop_tokens = {"HED", "EXP", "CAM", "DET", "DAQOUTPUT", "DATA", "IMAGE", "PIXELS", "ADC"}
            hint_tokens = {
                tok
                for tok in re.findall(r"[A-Z0-9]+", hint_dev.upper())
                if tok not in stop_tokens
            }
            unit_tokens = {tok for tok in hint_tokens if any(ch.isdigit() for ch in tok)}
            has_unit_hint = bool(unit_tokens) or any(ch.isdigit() for ch in hint_label)
            same_kind = [s for s in real_sources if det_kind(s) == hint_kind]
            if same_kind:
                if unit_tokens:
                    exact_unit = [
                        s
                        for s in same_kind
                        if unit_tokens
                        <= {
                            tok
                            for tok in re.findall(
                                r"[A-Z0-9]+",
                                str(s.get("source") or s.get("dataset") or "").upper(),
                            )
                            if tok not in stop_tokens
                        }
                    ]
                    if exact_unit:
                        return exact_unit[0]
                if has_unit_hint:
                    return None
                if hint_tokens:
                    same_kind.sort(
                        key=lambda s: len(
                            hint_tokens
                            & {
                                tok
                                for tok in re.findall(
                                    r"[A-Z0-9]+",
                                    str(s.get("source") or s.get("dataset") or "").upper(),
                                )
                                if tok not in stop_tokens
                            }
                        ),
                        reverse=True,
                    )
                return same_kind[0]
        return None

    def _handle_get_latest_dark(self, req: dict[str, Any]) -> dict[str, Any]:
        if extra_data is None:
            return {
                "ok": False,
                "error": "EXtra-data is not installed in this Python environment.",
            }
        try:
            active_cfg = int(req.get("activeConfig", self.active_config))
        except (TypeError, ValueError):
            active_cfg = self.active_config
        cfg = self.config_states.get(active_cfg)

        prop_val = req.get("proposal")
        if prop_val is None and cfg is not None:
            prop_val = cfg.get("proposal")
        if prop_val is None:
            prop_val = self.proposal
        if prop_val is None:
            for c in self.config_states.values():
                if isinstance(c, dict) and c.get("proposal") is not None:
                    prop_val = c.get("proposal")
                    break
        if prop_val is None:
            return {
                "ok": False,
                "error": "Open an EuXFEL run first so Dioptas knows which proposal to read the latest dark from.",
            }
        prop_int = int(prop_val)
        root = req.get("root") or self._root
        prop_dir = (
            self.proposal_dir
            if self.proposal == prop_int and self.proposal_dir is not None
            else _find_proposal_dir(prop_int)
        )
        if prop_dir is None or (root and not _validate_within_root(prop_dir, root)):
            return _forbidden_reply() if root else {
                "ok": False,
                "error": f"Cannot locate proposal p{prop_int:06d} on GPFS.",
            }

        req_data = _validate_data_type(req.get("data"), default="all")
        data_type = "all" if req_data == "proc" else req_data
        runs = _list_proposal_runs(
            prop_dir, data_type, scan_budget_s=0.0, min_guaranteed=1
        )
        if not runs:
            return {
                "ok": False,
                "error": f"No EuXFEL runs found in proposal p{prop_int:06d}.",
            }

        hint_source = str(
            req.get("source")
            or (cfg.get("selected_source") if isinstance(cfg, dict) else "")
            or ""
        ).strip()
        cfg_frames = (
            cfg.get("auto_dark", {}).get("frames", 10)
            if isinstance(cfg, dict) and isinstance(cfg.get("auto_dark"), dict)
            else self.auto_dark.get("frames", 10)
        )
        n_dark = _clamp_int(req.get("frames", cfg_frames), 1, _MAX_DARK_FRAMES, 10)

        candidates: list[dict[str, Any]] = []
        exact_only = req.get("run") is not None and req.get("latest") is False
        if exact_only:
            req_run_int = int(req["run"])
            exact = next((r for r in runs if int(r["run"]) == req_run_int), None)
            if exact is None:
                return {
                    "ok": False,
                    "error": f"Run r{req_run_int:04d} was not found in proposal p{prop_int:06d}.",
                }
            candidates.append(exact)
        else:
            for r in reversed(runs):
                if r in candidates:
                    continue
                r_int = int(r["run"])
                r_path = Path(r["path"])
                is_ready = (
                    bool(r.get("archived"))
                    or _is_archived_path(r_path)
                    or (self.proposal == prop_int and self.run_number == r_int)
                    or all(
                        _run_dir_ready(d, settle_seconds=2.0)
                        for d in (
                            self._run_dirs_for_cache(prop_dir, r_int, data_type)
                            or [r_path]
                        )
                    )
                )
                if is_ready or len(runs) == 1:
                    candidates.append(r)
                if len(candidates) >= 10:
                    break
            if not candidates:
                candidates = list(reversed(runs[-3:]))

        snap = self._snapshot_state()
        saved_browse_cursor = dict(self._browse_run_cursor)
        saved_shot_cursor = dict(self._browse_shot_cursor)
        saved_latest_seen = self.latest_seen_run
        saved_latest_scope = self._latest_scope
        saved_pending = dict(self._pending_snapshots)
        saved_failed = dict(self._failed_runs)
        saved_last_hit = self._last_cache_hit
        cfg_pp = (
            dict(cfg["pp_config"])
            if isinstance(cfg, dict) and isinstance(cfg.get("pp_config"), dict)
            else dict(self.pp_config)
        )
        old_run = self.run_obj
        self._pin_run_obj(old_run)
        try:
            for cand in candidates:
                cand_run = int(cand["run"])
                prefer_fast_raw = bool(
                    hint_source and "VAREX" in hint_source.upper() and data_type == "all"
                )
                first_data = "raw" if prefer_fast_raw else data_type
                reply = self.open_run(
                    {
                        "proposal": prop_int,
                        "run": cand_run,
                        "data": first_data,
                        "root": root,
                        "source": hint_source or None,
                        "detectorLock": False,
                        "pulsePicker": dict(cfg_pp),
                        "autoDark": {"enabled": False, "frames": n_dark},
                        "pulseMode": "step",
                        "averageRun": False,
                        "frame": 0,
                        "_syncCompanions": False,
                        "_noWriteNpy": True,
                    }
                )
                src_meta = (
                    self._match_dark_source(self.sources, hint_source)
                    if reply.get("ok")
                    else None
                )
                if (not reply.get("ok") or src_meta is None) and first_data != data_type:
                    reply = self.open_run(
                        {
                            "proposal": prop_int,
                            "run": cand_run,
                            "data": data_type,
                            "root": root,
                            "source": hint_source or None,
                            "detectorLock": False,
                            "pulsePicker": dict(cfg_pp),
                            "autoDark": {"enabled": False, "frames": n_dark},
                            "pulseMode": "step",
                            "averageRun": False,
                            "frame": 0,
                            "_syncCompanions": False,
                            "_noWriteNpy": True,
                            "_disableRawFast": True,
                        }
                    )
                    src_meta = (
                        self._match_dark_source(self.sources, hint_source)
                        if reply.get("ok")
                        else None
                    )
                if not reply.get("ok") or src_meta is None:
                    continue
                self.selected_source = src_meta["dataset"]
                self.auto_dark = {"enabled": True, "frames": n_dark}
                dark_res = self._get_dark_frame(src_meta)
                if dark_res is None:
                    continue
                dark2d, used, basis = dark_res
                data_path = self._write_frame_npy(dark2d)
                return {
                    "ok": True,
                    "dataPath": data_path,
                    "proposal": prop_int,
                    "run": cand_run,
                    "data": data_type,
                    "source": src_meta["dataset"],
                    "label": f"r{cand_run:04d}",
                    "shape": [int(dark2d.shape[0]), int(dark2d.shape[1])],
                    "usedFrames": int(used),
                    "basis": str(basis),
                }
        finally:
            if self.run_obj is not None and self.run_obj is not old_run:
                self._close_if_uncached(self.run_obj)
            self._restore_state(snap)
            self._browse_run_cursor = saved_browse_cursor
            self._browse_shot_cursor = saved_shot_cursor
            self.latest_seen_run = saved_latest_seen
            self._latest_scope = saved_latest_scope
            self._pending_snapshots = saved_pending
            self._failed_runs = saved_failed
            self._last_cache_hit = saved_last_hit
            self._unpin_run_obj(old_run)

        target_desc = hint_source or "requested detector"
        return {
            "ok": False,
            "error": f"No pre-shot dark frames found for {target_desc} in recent runs of p{prop_int:06d}.",
        }


def main() -> None:
    session = EuxfelSession()
    if hasattr(signal, "SIGTERM"):
        def _handle_sigterm(_sig: int, _frame: Any) -> None:
            if session._cleanup_in_progress:
                return
            sys.exit(0)
        signal.signal(signal.SIGTERM, _handle_sigterm)
    try:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            cid = None
            try:
                req = json.loads(line)
                cid = req.get("_cid")
                reply = session.handle(req)
                if cid is not None and isinstance(reply, dict):
                    reply["_cid"] = cid
            except Exception as exc:
                reply = {"ok": False, "error": str(exc)}
                if cid is not None:
                    reply["_cid"] = cid
            sys.stdout.write(json.dumps(reply) + "\n")
            sys.stdout.flush()
    finally:
        if hasattr(signal, "SIGTERM"):
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
        session.cleanup()


if __name__ == "__main__":
    main()
