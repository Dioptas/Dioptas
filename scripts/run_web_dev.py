#!/usr/bin/env python3
"""Run Dioptas web/Jupyter server directly from a source checkout (no pip install).

Reuses built `dist/`, `dioptas-web`, `dioptas-processor`, and `euxfel_worker.py`
directly from this repository (building missing pieces when `--build` is passed
or binaries are absent). When running inside a JupyterHub session (e.g. EuXFEL
Maxwell), configures `--allowed-host` and prints the ready-to-open
`jupyter-server-proxy` URL (`/user/<user>/proxy/<port>/?token=...`).
"""

from __future__ import annotations

import argparse
import hashlib
import os
import secrets
import shutil
import socket
import stat
import subprocess
import sys
import urllib.parse
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
JUPYTER_DIR = REPO_ROOT / "jupyter"


def _find_euxfel_python() -> str:
    sys.path.insert(0, str(JUPYTER_DIR))
    try:
        from dioptas_jupyter import _find_euxfel_python as detect

        return detect()
    finally:
        if str(JUPYTER_DIR) in sys.path:
            sys.path.remove(str(JUPYTER_DIR))


def _ensure_private_dir(path: Path) -> Path:
    """Create/validate a user-owned, mode-0700 non-symlink directory."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.is_symlink():
        raise RuntimeError(f"Refusing to use symlinked target directory: {path}")
    path.mkdir(mode=0o700, exist_ok=True)
    st = os.lstat(path)
    if not stat.S_ISDIR(st.st_mode):
        raise RuntimeError(f"Target path is not a directory: {path}")
    if hasattr(os, "getuid") and st.st_uid != os.getuid():
        raise RuntimeError(f"Target directory is not owned by current user: {path}")
    if (st.st_mode & 0o077) != 0:
        os.chmod(path, 0o700)
    return path


def _default_target_dir() -> Path:
    explicit = os.environ.get("CARGO_TARGET_DIR")
    if explicit:
        return Path(explicit)
    # On GPFS with NFSv4 ACLs, POSIX mode bits on repo directories can lack u+w
    # which causes rustc to refuse writing into `<repo>/target`. Fall back to a
    # private user cache directory tied to this specific checkout.
    repo_target = REPO_ROOT / "target"
    try:
        st = REPO_ROOT.stat()
        if (st.st_mode & 0o200) == 0:
            cache_base = Path(
                os.environ.get("XDG_CACHE_HOME") or (Path.home() / ".cache")
            )
            checkout_hash = hashlib.sha256(
                str(REPO_ROOT.resolve()).encode("utf-8")
            ).hexdigest()[:12]
            return _ensure_private_dir(cache_base / "dioptas-target" / checkout_hash)
    except OSError:
        pass
    return repo_target


def _newest_source_mtime(root: Path) -> float:
    newest = 0.0
    if not root.exists():
        return newest
    for p in root.rglob("*"):
        if p.is_file():
            try:
                mt = p.stat().st_mtime
                if mt > newest:
                    newest = mt
            except OSError:
                pass
    return newest


def _is_stale(binary: Path | None, *source_roots: Path) -> bool:
    if binary is None or not binary.is_file():
        return True
    try:
        bin_mtime = binary.stat().st_mtime
    except OSError:
        return True
    return any(_newest_source_mtime(r) > bin_mtime for r in source_roots)


def _publish_binary(built: Path, dest: Path) -> Path:
    """Atomically install a built binary into `dest` (mode 0755) for shared use."""
    if built.resolve() == dest.resolve():
        try:
            os.chmod(dest, 0o755)
        except OSError:
            pass
        return dest
    try:
        dest.parent.mkdir(parents=True, exist_ok=True)
        tmp = dest.with_name(f".{dest.name}.{os.getpid()}.tmp")
        shutil.copy2(built, tmp)
        os.chmod(tmp, 0o755)
        os.replace(tmp, dest)
        return dest
    except OSError as exc:
        print(f"Warning: could not publish {dest}: {exc}", file=sys.stderr, flush=True)
        return built


def _ensure_world_readable(root: Path) -> None:
    """Best-effort chmod so shared GPFS/NFS builds stay readable by beamtime users."""
    for p in (root, *root.rglob("*")):
        try:
            mode = p.stat().st_mode
            want = (mode | 0o555) if p.is_dir() else (mode | 0o444)
            if want != mode:
                os.chmod(p, want)
        except OSError:
            pass


def _find_binary(name: str, profile: str, target_dir: Path) -> Path | None:
    exe = f"{name}.exe" if os.name == "nt" else name
    candidates = [
        target_dir / profile / exe,
        REPO_ROOT / "target" / profile / exe,
        REPO_ROOT / "target" / "release" / exe,
        REPO_ROOT / "target" / "debug" / exe,
    ]
    existing = [c for c in candidates if c.is_file()]
    if not existing:
        return None
    existing.sort(key=lambda p: p.stat().st_mtime, reverse=True)
    return existing[0]


def _pick_free_port(host: str, preferred: int) -> int:
    if preferred > 0:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            try:
                s.bind((host, preferred))
                return preferred
            except OSError:
                pass
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind((host, 0))
        return int(s.getsockname()[1])


def _jupyter_public_origin() -> str:
    for env_key in ("JUPYTERHUB_PUBLIC_URL", "JUPYTERHUB_PUBLIC_HUB_URL", "JUPYTERHUB_HOST"):
        raw = os.environ.get(env_key, "").strip()
        if not raw:
            continue
        parsed = urllib.parse.urlparse(raw if "://" in raw else f"https://{raw}")
        if parsed.scheme and parsed.netloc:
            return f"{parsed.scheme}://{parsed.netloc}"
    return "https://max-jhub.desy.de"


def _jupyter_allowed_hosts() -> list[str]:
    hosts: list[str] = []
    for env_key in ("JUPYTERHUB_HOST", "JUPYTER_SERVER_URL", "JUPYTERHUB_PUBLIC_URL"):
        raw = os.environ.get(env_key, "").strip()
        if not raw:
            continue
        parsed = urllib.parse.urlparse(raw if "://" in raw else f"https://{raw}")
        if parsed.hostname and parsed.hostname not in hosts:
            hosts.append(parsed.hostname)
    # Common EuXFEL Maxwell JupyterHub public hostnames
    if os.environ.get("JUPYTERHUB_SERVICE_PREFIX"):
        for h in ("max-jhub.desy.de", "max-jhub002.desy.de", socket.getfqdn()):
            if h and h not in hosts:
                hosts.append(h)
    return hosts


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run Dioptas web server directly from source without pip installing."
    )
    parser.add_argument("--host", default="127.0.0.1", help="Bind host (default: 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8765, help="Bind port (default: 8765, 0 = ephemeral)")
    parser.add_argument("--profile", choices=("release", "debug"), default="release", help="Cargo profile")
    parser.add_argument("--build", action="store_true", help="Rebuild frontend, dioptas-web, and dioptas-processor")
    parser.add_argument("--build-only", action="store_true", help="Rebuild and publish shared binaries/dist, then exit")
    parser.add_argument("--no-build", action="store_true", help="Use prebuilt dist/ and binaries without running npm/cargo")
    parser.add_argument("--build-frontend", action="store_true", help="Rebuild frontend (npm run build) before starting")
    parser.add_argument("--build-server", action="store_true", help="Rebuild dioptas-web before starting")
    parser.add_argument("--build-processor", action="store_true", help="Rebuild dioptas-processor before starting")
    parser.add_argument("--start-dir", default=os.getcwd(), help="Initial server directory (default: cwd)")
    parser.add_argument("--allowed-host", action="append", default=[], help="Extra allowed Host/Origin hostname")
    args = parser.parse_args(argv)

    build_all = args.build or args.build_only
    target_dir = REPO_ROOT / "target" if args.no_build else _default_target_dir()
    env = os.environ.copy()
    if not args.no_build:
        env["CARGO_TARGET_DIR"] = str(target_dir)

    dist_dir = REPO_ROOT / "dist"
    need_frontend = (
        build_all
        or args.build_frontend
        or (not args.no_build and _is_stale(dist_dir / "index.html", REPO_ROOT / "src"))
    )
    if args.no_build and not (dist_dir / "index.html").is_file():
        print(
            f"Error: prebuilt frontend missing at {dist_dir / 'index.html'}. Run with --build-only first.",
            file=sys.stderr,
        )
        return 1
    if need_frontend:
        print("==> npm run build", flush=True)
        subprocess.run([shutil.which("npm") or "npm", "run", "build"], cwd=REPO_ROOT, env=env, check=True)
        _ensure_world_readable(dist_dir)

    exe_suffix = ".exe" if os.name == "nt" else ""
    shared_dir = REPO_ROOT / "target" / args.profile

    web_bin = _find_binary("dioptas-web", args.profile, target_dir)
    if args.no_build and web_bin is None:
        print(
            "Error: prebuilt dioptas-web binary not found. Run with --build-only first.",
            file=sys.stderr,
        )
        return 1
    need_server = (
        build_all
        or args.build_server
        or web_bin is None
        or (
            not args.no_build
            and _is_stale(web_bin, REPO_ROOT / "web-server" / "src", REPO_ROOT / "contract" / "src")
        )
    )
    if need_server:
        cargo_cmd = [shutil.which("cargo") or "cargo", "build", "--locked", "-p", "dioptas-web"]
        if args.profile == "release":
            cargo_cmd.append("--release")
        print(f"==> {' '.join(cargo_cmd)} (CARGO_TARGET_DIR={target_dir})", flush=True)
        subprocess.run(cargo_cmd, cwd=REPO_ROOT, env=env, check=True)
        built_web = target_dir / args.profile / f"dioptas-web{exe_suffix}"
        web_bin = _publish_binary(built_web, shared_dir / f"dioptas-web{exe_suffix}")

    proc_bin = _find_binary("dioptas-processor", args.profile, target_dir)
    if args.no_build and proc_bin is None:
        print(
            "Error: prebuilt dioptas-processor binary not found. Run with --build-only first.",
            file=sys.stderr,
        )
        return 1
    need_proc = (
        build_all
        or args.build_processor
        or proc_bin is None
        or (
            not args.no_build
            and _is_stale(proc_bin, REPO_ROOT / "backend" / "src", REPO_ROOT / "contract" / "src")
        )
    )
    if need_proc:
        cargo_cmd = [
            shutil.which("cargo") or "cargo",
            "build",
            "--locked",
            "-p",
            "dioptas-backend",
            "--bin",
            "dioptas-processor",
        ]
        if args.profile == "release":
            cargo_cmd.append("--release")
        print(f"==> {' '.join(cargo_cmd)} (CARGO_TARGET_DIR={target_dir})", flush=True)
        subprocess.run(cargo_cmd, cwd=REPO_ROOT, env=env, check=True)
        built_proc = target_dir / args.profile / f"dioptas-processor{exe_suffix}"
        proc_bin = _publish_binary(built_proc, shared_dir / f"dioptas-processor{exe_suffix}")

    if args.build_only:
        print(f"Published shared build:\n  frontend:  {dist_dir / 'index.html'}\n  server:    {web_bin}\n  processor: {proc_bin}", flush=True)
        return 0

    port = _pick_free_port(args.host, args.port)
    token = os.environ.get("DIOPTAS_WEB_TOKEN") or secrets.token_hex(24)
    # Pass bearer token via environment (not --token argv) so multi-user ps/proc cannot read it.
    env["DIOPTAS_WEB_TOKEN"] = token
    allowed_hosts = list(dict.fromkeys([*_jupyter_allowed_hosts(), *args.allowed_host]))

    cmd = [
        str(web_bin),
        "--host",
        args.host,
        "--port",
        str(port),
        "--dist",
        str(dist_dir),
        "--processor",
        str(proc_bin),
        "--start-dir",
        str(Path(args.start_dir).resolve()),
    ]
    resources = REPO_ROOT / "resources"
    if resources.is_dir():
        cmd.extend(["--resource-dir", str(resources)])
    for h in allowed_hosts:
        cmd.extend(["--allowed-host", h])

    worker_script = JUPYTER_DIR / "dioptas_jupyter" / "euxfel_worker.py"
    if worker_script.is_file():
        cmd.extend(
            [
                "--euxfel-python",
                _find_euxfel_python(),
                "--euxfel-worker",
                str(worker_script),
            ]
        )

    print("\nDioptas Web (no-install dev server)", flush=True)
    print(f"  Local URL:      http://{args.host}:{port}/?token={token}", flush=True)
    prefix = os.environ.get("JUPYTERHUB_SERVICE_PREFIX", "").rstrip("/")
    if prefix:
        origin = _jupyter_public_origin().rstrip("/")
        print(
            f"  JupyterHub URL: {origin}{prefix}/proxy/{port}/?token={token}",
            flush=True,
        )
    print("  Press Ctrl+C to stop.\n", flush=True)

    return subprocess.call(cmd, cwd=REPO_ROOT, env=env)


if __name__ == "__main__":
    raise SystemExit(main())
