"""Jupyter Server Proxy entry point for Dioptas.

Registers a "Dioptas" tile in JupyterLab's '+' Launcher that opens Dioptas
in its own full browser tab backed by the native Rust `dioptas-web` server
and `dioptas-processor`.
"""

from __future__ import annotations

import importlib.util
import os
import secrets
import shutil
import site
import sys
from pathlib import Path

_PKG_DIR = Path(__file__).resolve().parent
_LABEXTENSION_NAME = "dioptas-jupyter-labextension"


def _has_prebuilt_labextension() -> bool:
    """Return True when the prebuilt JupyterLab Launcher/Menu extension is installed."""
    if os.environ.get("DIOPTAS_SERVER_PROXY_LAUNCHER") == "1":
        return False
    try:
        from jupyter_core.paths import jupyter_path  # type: ignore[import-not-found]

        for labext_dir in jupyter_path("labextensions"):
            if (Path(labext_dir) / _LABEXTENSION_NAME / "package.json").is_file():
                return True
        return False
    except Exception:
        pass

    roots = [Path(sys.prefix)]
    if getattr(site, "ENABLE_USER_SITE", False):
        try:
            user_base = site.getuserbase()
        except Exception:
            user_base = getattr(site, "USER_BASE", None)
        if user_base:
            roots.append(Path(user_base))
    for entry in os.environ.get("JUPYTER_PATH", "").split(os.pathsep):
        if entry:
            roots.append(Path(entry))
    for root in roots:
        for candidate in (
            root / "share" / "jupyter" / "labextensions" / _LABEXTENSION_NAME / "package.json",
            root / "labextensions" / _LABEXTENSION_NAME / "package.json",
        ):
            if candidate.is_file():
                return True
    return False


def _escape_proxy_template(arg: str) -> str:
    """Escape `{` and `}` because `jupyter-server-proxy` runs `.format(...)` on returned args."""
    return arg.replace("{", "{{").replace("}", "}}")


def _find_euxfel_python() -> str:
    explicit = os.environ.get("DIOPTAS_EUXFEL_PYTHON")
    if explicit:
        return explicit
    if importlib.util.find_spec("extra_data") is not None:
        return sys.executable
    # Prefer EuXFEL Maxwell's official `xfel-current` Jupyter kernel Python
    # (euxfel-environment-management pixi env with extra_data).
    xfel_kernel = Path(
        "/gpfs/exfel/sw/software/local/share/jupyter/kernels/xfel-current/kernel.json"
    )
    if xfel_kernel.is_file():
        try:
            import json

            spec = json.loads(xfel_kernel.read_text(encoding="utf-8"))
            argv = spec.get("argv")
            if isinstance(argv, list) and argv and Path(argv[0]).is_file():
                return str(argv[0])
        except Exception:
            pass
    eem_root = Path("/gpfs/exfel/sw/software/euxfel-environment-management/environments")
    if eem_root.is_dir():
        for candidate in sorted(
            eem_root.glob("*/.pixi/envs/default/bin/python3"), reverse=True
        ):
            if candidate.is_file() and (candidate.parent.parent / "lib").is_dir():
                if any(
                    (candidate.parent.parent / "lib").glob(
                        "python*/site-packages/extra_data"
                    )
                ):
                    return str(candidate)
    # Legacy fallback for older Maxwell installations using xfel_anaconda3.
    xfel_root = Path("/gpfs/exfel/sw/software/xfel_anaconda3")
    if xfel_root.is_dir():
        for candidate in sorted(xfel_root.glob("*/bin/python"), reverse=True):
            if candidate.is_file() and (
                candidate.parent.parent / "lib"
            ).is_dir():
                if any(
                    (candidate.parent.parent / "lib").glob(
                        "python*/site-packages/extra_data"
                    )
                ):
                    return str(candidate)
    return sys.executable


def _exe(name: str) -> str:
    return f"{name}.exe" if os.name == "nt" else name


def _find_dioptas_web() -> str:
    explicit = os.environ.get("DIOPTAS_WEB_BIN")
    if explicit:
        return explicit

    exe_name = _exe("dioptas-web")
    bundled = _PKG_DIR / "_bin" / exe_name
    if bundled.is_file():
        return str(bundled)

    on_path = shutil.which(exe_name)
    if on_path:
        return on_path

    # Editable checkout fallback: <repo>/jupyter/dioptas_jupyter/__init__.py -> <repo>/target/
    repo_root = _PKG_DIR.parents[1]
    for profile in ("release", "debug"):
        candidate = repo_root / "target" / profile / exe_name
        if candidate.is_file():
            return str(candidate)

    return exe_name


def _bundled_or_env(env_var: str, rel: str, must_be_file: bool = False) -> str | None:
    explicit = os.environ.get(env_var)
    if explicit:
        return explicit
    candidate = _PKG_DIR / rel
    if (candidate.is_file() if must_be_file else candidate.is_dir()):
        return str(candidate)
    return None


def setup_dioptas() -> dict:
    icon_path = _PKG_DIR / "dioptas.svg"
    use_unix_socket = os.name == "posix" and os.environ.get("DIOPTAS_WEB_TCP") != "1"

    def _command(port: int | None = None, unix_socket: str | None = None) -> list[str]:
        cmd = [_find_dioptas_web()]
        if unix_socket:
            cmd.extend(["--unix-socket", unix_socket])
        else:
            cmd.extend(["--host", "127.0.0.1", "--port", str(port or 8080)])
        dist = _bundled_or_env("DIOPTAS_WEB_DIST", "_dist")
        if dist:
            cmd.extend(["--dist", dist])
        force_subprocess = os.environ.get("DIOPTAS_WEB_SUBPROCESS_PROCESSOR", "").lower() in (
            "1",
            "true",
        )
        explicit_processor = os.environ.get("DIOPTAS_NATIVE_PROCESSOR")
        if explicit_processor:
            cmd.extend(["--processor", explicit_processor])
        elif force_subprocess:
            processor = _bundled_or_env(
                "DIOPTAS_NATIVE_PROCESSOR", f"_bin/{_exe('dioptas-processor')}", must_be_file=True
            )
            if processor:
                cmd.extend(["--processor", processor])
            else:
                cmd.append("--subprocess-processor")
        resources = _bundled_or_env("DIOPTAS_RESOURCE_DIR", "_resources")
        if resources:
            cmd.extend(["--resource-dir", resources])
        root = os.environ.get("DIOPTAS_WEB_ROOT")
        if root:
            cmd.extend(["--root", root])
        worker_script = _PKG_DIR / "euxfel_worker.py"
        if worker_script.is_file():
            cmd.extend(
                [
                    "--euxfel-python",
                    _find_euxfel_python(),
                    "--euxfel-worker",
                    str(worker_script),
                ]
            )
        return [_escape_proxy_template(part) for part in cmd]

    cfg: dict = {
        "command": _command,
        "timeout": 20,
        "new_browser_tab": True,
        "launcher_entry": {
            "enabled": not _has_prebuilt_labextension(),
            "title": "Dioptas",
            "category": "Other",
            "icon_path": str(icon_path),
        },
    }
    if use_unix_socket:
        cfg["unix_socket"] = True
    else:
        token = os.environ.get("DIOPTAS_WEB_TOKEN") or secrets.token_urlsafe(32)
        cfg["environment"] = {"DIOPTAS_WEB_TOKEN": token}
        cfg["request_headers_override"] = {"X-Dioptas-Token": token}
    return cfg
