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
import ipaddress
import os
import re
import secrets
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time
import urllib.parse
from collections.abc import Mapping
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
        probe_dirs = (
            REPO_ROOT,
            repo_target,
            repo_target / "release",
            repo_target / "release" / "build",
        )
        if any(p.exists() and (p.stat().st_mode & 0o200) == 0 for p in probe_dirs):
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
    ]
    existing = [c for c in candidates if c.is_file()]
    if not existing:
        return None
    existing.sort(key=lambda p: p.stat().st_mtime, reverse=True)
    return existing[0]


def _pick_free_port(
    host: str, preferred: int, *, exclude: set[int] | None = None
) -> int:
    blocked = exclude or set()
    if preferred > 0 and preferred not in blocked:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            try:
                s.bind((host, preferred))
                return preferred
            except OSError:
                pass
    for _ in range(32):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind((host, 0))
            port = int(s.getsockname()[1])
            if port not in blocked:
                return port
    raise RuntimeError("Could not allocate a free TCP port.")


def _resolve_glassure_command(
    explicit_dir: str | None,
    python_exe: str | None,
) -> tuple[list[str], dict[str, str], str] | None:
    """Locate Glassure server command (shared checkout preferred over user PATH)."""
    candidates: list[Path] = []
    if explicit_dir:
        candidates.append(Path(explicit_dir).expanduser().resolve())
    else:
        sibling = REPO_ROOT.parent / "glassure-next"
        if sibling.is_dir():
            candidates.append(sibling)

    for root in candidates:
        jupyter_dir = root / "jupyter"
        server_py = jupyter_dir / "glassure_jupyter" / "server.py"
        dist_dir = root / "dist-jupyter"
        if server_py.is_file() and (dist_dir / "index.html").is_file():
            py = python_exe or sys.executable
            extra_env = {
                "PYTHONPATH": (
                    f"{jupyter_dir}{os.pathsep}{os.environ['PYTHONPATH']}"
                    if os.environ.get("PYTHONPATH")
                    else str(jupyter_dir)
                )
            }
            cmd = [py, "-m", "glassure_jupyter.server", "--dist", str(dist_dir)]
            return cmd, extra_env, str(root)

    if not explicit_dir:
        glassure_bin = shutil.which("glassure-web")
        if glassure_bin:
            return [glassure_bin], {}, glassure_bin

    return None


def _wait_for_tcp_ready(
    host: str,
    port: int,
    proc: subprocess.Popen[bytes],
    *,
    timeout: float = 15.0,
) -> bool:
    connect_host = "127.0.0.1" if host in ("0.0.0.0", "") else host
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            return False
        try:
            with socket.create_connection((connect_host, port), timeout=0.4):
                return True
        except OSError:
            time.sleep(0.1)
    return False


def _terminate_process(proc: subprocess.Popen[bytes] | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    try:
        proc.terminate()
    except OSError:
        return
    try:
        proc.wait(timeout=5.0)
    except subprocess.TimeoutExpired:
        try:
            proc.kill()
            proc.wait(timeout=2.0)
        except OSError:
            pass


_LOOPBACK_OR_WILDCARD_HOSTS = frozenset(
    {"127.0.0.1", "localhost", "localhost.localdomain", "::1", "0.0.0.0", ""}
)
_GENERIC_INTERNAL_SHORT_HOSTS = frozenset({"hub", "jupyterhub", "proxy"})

_EUXFEL_ONC_SASE_BY_INSTRUMENT: dict[str, str] = {
    "spb": "sa1",
    "fxe": "sa1",
    "mid": "sa2",
    "hed": "sa2",
    "sqs": "sa3",
    "scs": "sa3",
    "sxp": "sa3",
}

_KNOWN_DESY_HUB_HOSTS: tuple[str, ...] = (
    "max-jhub.desy.de",
    "max-jhub002.desy.de",
    *(
        f"{sase}-onc-{inst}.desy.de"
        for inst, sase in _EUXFEL_ONC_SASE_BY_INSTRUMENT.items()
    ),
)

_MAX_JHUB_RE = re.compile(r"^max-jhub\d*(?:\.desy\.de)?$")
_SA_ONC_HOST_RE = re.compile(
    r"^(sa[123])-onc-(spb|fxe|mid|hed|sqs|scs|sxp)(?:[-_]?(?:\d+|jhub\d*))?(?:\.desy\.de)?$"
)
_ONC_INST_HOST_RE = re.compile(
    r"^(?:exfl[-_]?)?onc[-_](spb|fxe|mid|hed|sqs|scs|sxp)(?:[-_]?(?:\d+|jhub\d*))?(?:\.desy\.de)?$"
)
_INST_ONC_HOST_RE = re.compile(
    r"^(?:exfl[-_]?)?(spb|fxe|mid|hed|sqs|scs|sxp)[-_]onc(?:[-_]?(?:\d+|jhub\d*))?(?:\.desy\.de)?$"
)
_GENERIC_ONC_TOKEN_RE = re.compile(r"(?:^|[-_.])(?:exfl)?onc(?:[-_.\d]|$)")
_INSTRUMENT_TOKEN_RE = re.compile(
    r"(?:^|[^a-z0-9])(spb|fxe|mid|hed|sqs|scs|sxp)(?:[^a-z0-9]|$)"
)
_MAX_COMPUTE_RE = re.compile(r"^max-[a-z0-9-]+(?:\.desy\.de)?$")


def _is_ip_address(host: str) -> bool:
    try:
        ipaddress.ip_address(host.strip("[]"))
        return True
    except ValueError:
        return False


def _format_host_for_header(host: str) -> str:
    bare = host.strip().strip("[]").rstrip(".").lower()
    if not bare:
        return ""
    try:
        ip = ipaddress.ip_address(bare)
        return f"[{ip}]" if ip.version == 6 else str(ip)
    except ValueError:
        return bare


def _parse_origin(raw: str) -> str | None:
    text = raw.strip()
    if not text:
        return None
    try:
        parsed = urllib.parse.urlparse(text if "://" in text else f"https://{text}")
        port = parsed.port
    except ValueError:
        return None
    if parsed.scheme.lower() not in ("http", "https") or not parsed.hostname:
        return None
    host = _format_host_for_header(parsed.hostname)
    if not host:
        return None
    netloc = f"{host}:{port}" if port is not None else host
    return f"{parsed.scheme.lower()}://{netloc}"


def _extract_hostname(raw: str) -> str | None:
    text = raw.strip()
    if not text:
        return None
    try:
        parsed = urllib.parse.urlparse(text if "://" in text else f"https://{text}")
    except ValueError:
        return None
    if not parsed.hostname:
        return None
    host = _format_host_for_header(parsed.hostname)
    return host or None


def _resolv_search_domain(resolv_conf: Path = Path("/etc/resolv.conf")) -> str:
    domain = ""
    try:
        for line in resolv_conf.read_text(encoding="utf-8", errors="ignore").splitlines():
            stripped = re.split(r"[#;]", line, maxsplit=1)[0].strip()
            if not stripped:
                continue
            parts = stripped.split()
            if len(parts) >= 2 and parts[0] in ("domain", "search"):
                domain = parts[1].strip().strip(".").lower()
    except OSError:
        pass
    return domain


def _expand_short_host(host: str, domain: str) -> str:
    if (
        not host
        or host in _LOOPBACK_OR_WILDCARD_HOSTS
        or _is_ip_address(host)
        or "." in host
    ):
        return host
    return f"{host}.{domain}" if domain else host


def _lookup_etc_hosts_names(ip: str, hosts_file: Path = Path("/etc/hosts")) -> list[str]:
    names: list[str] = []
    try:
        target_ip = ipaddress.ip_address(ip.strip("[]"))
    except ValueError:
        return names
    try:
        for line in hosts_file.read_text(encoding="utf-8", errors="ignore").splitlines():
            stripped = line.split("#", 1)[0].strip()
            if not stripped:
                continue
            parts = stripped.split()
            if len(parts) < 2:
                continue
            try:
                entry_ip = ipaddress.ip_address(parts[0])
            except ValueError:
                continue
            if entry_ip == target_ip:
                for candidate in parts[1:]:
                    norm = candidate.strip().rstrip(".").lower()
                    if norm and norm not in _LOOPBACK_OR_WILDCARD_HOSTS and norm not in names:
                        names.append(norm)
    except OSError:
        pass
    return names


def _normalize_desy_public_host(host: str) -> str | None:
    h = host.strip().rstrip(".").lower()
    if not h:
        return None
    if _MAX_JHUB_RE.match(h):
        return "max-jhub.desy.de"
    match = _SA_ONC_HOST_RE.match(h)
    if match:
        return f"{match.group(1)}-onc-{match.group(2)}.desy.de"
    match = _ONC_INST_HOST_RE.match(h) or _INST_ONC_HOST_RE.match(h)
    if match:
        inst = match.group(1)
        sase = _EUXFEL_ONC_SASE_BY_INSTRUMENT[inst]
        return f"{sase}-onc-{inst}.desy.de"
    return None


def _infer_onc_instrument(
    env: Mapping[str, str],
    start_dir: str | None,
    fallback_dir: Path | None = None,
) -> str | None:
    for env_key in (
        "SLURM_JOB_PARTITION",
        "SLURM_CLUSTER_NAME",
        "SLURM_JOB_RESERVATION",
        "SLURM_JOB_ACCOUNT",
    ):
        raw = env.get(env_key, "").strip().lower()
        if not raw:
            continue
        match = _INSTRUMENT_TOKEN_RE.search(raw)
        if match:
            return match.group(1)
    for path_hint in (start_dir, str(fallback_dir) if fallback_dir else None):
        if not path_hint:
            continue
        for part in Path(path_hint).parts:
            low = part.lower()
            if low in _EUXFEL_ONC_SASE_BY_INSTRUMENT:
                return low
    return None


def _host_candidates_from_value(
    raw: str,
    domain: str,
    hosts_file: Path,
) -> list[str]:
    host = _extract_hostname(raw)
    if not host or host in _LOOPBACK_OR_WILDCARD_HOSTS or host in _GENERIC_INTERNAL_SHORT_HOSTS:
        return []
    if _is_ip_address(host):
        return [_expand_short_host(name, domain) for name in _lookup_etc_hosts_names(host, hosts_file)]
    expanded = _expand_short_host(host, domain)
    return [expanded] if expanded == host else [expanded, host]


def _jupyter_public_origin(
    explicit_hub_url: str | None = None,
    *,
    env: Mapping[str, str] | None = None,
    fqdn: str | None = None,
    start_dir: str | None = None,
    fallback_dir: Path | None = None,
    resolv_domain: str | None = None,
    hosts_file: Path = Path("/etc/hosts"),
) -> str:
    env_map = os.environ if env is None else env
    if explicit_hub_url:
        origin = _parse_origin(explicit_hub_url)
        if origin:
            return origin
    for env_key in (
        "DIOPTAS_HUB_URL",
        "JUPYTERHUB_PUBLIC_URL",
        "JUPYTERHUB_PUBLIC_HUB_URL",
        "JUPYTERHUB_HOST",
    ):
        origin = _parse_origin(env_map.get(env_key, ""))
        if origin:
            return origin

    domain = _resolv_search_domain() if resolv_domain is None else resolv_domain

    # Prefer hub-side endpoints (e.g. JUPYTERHUB_API_URL / SLURM_SUBMIT_HOST),
    # which identify the JupyterHub frontend even when jobs run on compute nodes.
    hub_hosts: list[str] = []
    for env_key in ("JUPYTERHUB_API_URL", "JUPYTERHUB_ACTIVITY_URL", "SLURM_SUBMIT_HOST"):
        for candidate in _host_candidates_from_value(env_map.get(env_key, ""), domain, hosts_file):
            if candidate not in hub_hosts:
                hub_hosts.append(candidate)

    for host in hub_hosts:
        normalized = _normalize_desy_public_host(host)
        if normalized:
            return f"https://{normalized}"
    is_maxwell_cluster = env_map.get("SLURM_CLUSTER_NAME", "").strip().lower() == "maxwell"
    for host in hub_hosts:
        if _GENERIC_ONC_TOKEN_RE.search(host):
            inst = _infer_onc_instrument(env_map, start_dir, fallback_dir)
            if inst:
                sase = _EUXFEL_ONC_SASE_BY_INSTRUMENT[inst]
                return f"https://{sase}-onc-{inst}.desy.de"
        if is_maxwell_cluster and _MAX_COMPUTE_RE.match(host):
            return "https://max-jhub.desy.de"
        if "." in host:
            return f"https://{host}"

    # Next inspect the server/node hostname (covers single-host / local-spawner
    # JupyterHub deployments where JUPYTERHUB_API_URL uses 127.0.0.1).
    node_fqdn = socket.getfqdn() if fqdn is None else fqdn
    node_hosts: list[str] = []
    for raw in (
        env_map.get("JUPYTER_SERVER_URL", ""),
        env_map.get("HOSTNAME", ""),
        node_fqdn,
    ):
        for candidate in _host_candidates_from_value(raw, domain, hosts_file):
            if candidate not in node_hosts:
                node_hosts.append(candidate)

    for host in node_hosts:
        normalized = _normalize_desy_public_host(host)
        if normalized:
            return f"https://{normalized}"
    for host in node_hosts:
        if _GENERIC_ONC_TOKEN_RE.search(host):
            inst = _infer_onc_instrument(env_map, start_dir, fallback_dir)
            if inst:
                sase = _EUXFEL_ONC_SASE_BY_INSTRUMENT[inst]
                return f"https://{sase}-onc-{inst}.desy.de"
            if "." in host:
                return f"https://{host}"
    if env_map.get("SLURM_CLUSTER_NAME", "").strip().lower() == "maxwell" or any(
        _MAX_COMPUTE_RE.match(host) for host in node_hosts
    ):
        return "https://max-jhub.desy.de"
    for host in node_hosts:
        if "." in host:
            return f"https://{host}"
    return "https://max-jhub.desy.de"


def _jupyter_allowed_hosts(
    public_origin: str | None = None,
    *,
    env: Mapping[str, str] | None = None,
    fqdn: str | None = None,
    resolv_domain: str | None = None,
    hosts_file: Path = Path("/etc/hosts"),
) -> list[str]:
    env_map = os.environ if env is None else env
    domain = _resolv_search_domain() if resolv_domain is None else resolv_domain
    hosts: list[str] = []

    def _add(raw: str | None, *, keep_literal_ip: bool = False) -> None:
        if not raw:
            return
        host = _extract_hostname(raw)
        if (
            not host
            or host in _LOOPBACK_OR_WILDCARD_HOSTS
            or host in _GENERIC_INTERNAL_SHORT_HOSTS
        ):
            return
        if _is_ip_address(host):
            if keep_literal_ip and host not in hosts:
                hosts.append(host)
            candidates = _lookup_etc_hosts_names(host, hosts_file)
        else:
            candidates = [host]
        for item in candidates:
            if item in _GENERIC_INTERNAL_SHORT_HOSTS:
                continue
            expanded = _expand_short_host(item, domain)
            for h in (item, expanded, _normalize_desy_public_host(expanded)):
                if (
                    h
                    and h not in _LOOPBACK_OR_WILDCARD_HOSTS
                    and h not in _GENERIC_INTERNAL_SHORT_HOSTS
                    and h not in hosts
                ):
                    hosts.append(h)

    _add(public_origin, keep_literal_ip=True)
    for env_key in (
        "DIOPTAS_HUB_URL",
        "JUPYTERHUB_PUBLIC_URL",
        "JUPYTERHUB_PUBLIC_HUB_URL",
        "JUPYTERHUB_HOST",
    ):
        _add(env_map.get(env_key, ""), keep_literal_ip=True)

    # Hub-side and compute-node hostnames only apply inside a JupyterHub session.
    if env_map.get("JUPYTERHUB_SERVICE_PREFIX"):
        for env_key in (
            "JUPYTERHUB_API_URL",
            "JUPYTERHUB_ACTIVITY_URL",
            "JUPYTER_SERVER_URL",
            "SLURM_SUBMIT_HOST",
            "HOSTNAME",
        ):
            _add(env_map.get(env_key, ""))
        node_fqdn = socket.getfqdn() if fqdn is None else fqdn
        _add(node_fqdn)
        is_desy_env = (
            domain == "desy.de"
            or env_map.get("SLURM_CLUSTER_NAME", "").strip().lower() == "maxwell"
            or any(h == "desy.de" or h.endswith(".desy.de") for h in hosts)
        )
        if is_desy_env:
            for h in _KNOWN_DESY_HUB_HOSTS:
                if h not in hosts:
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
    parser.add_argument(
        "--project",
        default=None,
        help="Optional .dio project file to preload automatically on fresh sessions",
    )
    parser.add_argument("--allowed-host", action="append", default=[], help="Extra allowed Host/Origin hostname")
    parser.add_argument(
        "--hub-url",
        default=None,
        help="Public JupyterHub origin URL (e.g. https://sa2-onc-hed.desy.de; auto-detected when omitted)",
    )
    parser.add_argument(
        "--with-glassure",
        action="store_true",
        help="Also launch a paired Glassure web server and pre-link it to Dioptas",
    )
    parser.add_argument(
        "--glassure-port",
        type=int,
        default=8766,
        help="Bind port for paired Glassure server (default: 8766, 0 = ephemeral)",
    )
    parser.add_argument(
        "--glassure-dir",
        default=None,
        help="Path to glassure-next checkout (auto-detects ../glassure-next or glassure-web on PATH)",
    )
    parser.add_argument(
        "--glassure-python",
        default=None,
        help="Python interpreter for running glassure_jupyter.server (default: current python)",
    )
    args = parser.parse_args(argv)

    resolved_project: str | None = None
    if not args.build_only and args.project is not None:
        raw_project = args.project.strip()
        if not raw_project:
            print("Error: --project requires a non-empty file path.", file=sys.stderr)
            return 1
        try:
            proj_path = Path(raw_project).expanduser().resolve()
        except OSError as exc:
            print(f"Error: cannot resolve --project {raw_project!r}: {exc}", file=sys.stderr)
            return 1
        if not proj_path.exists():
            print(f"Error: --project file not found: {proj_path}", file=sys.stderr)
            return 1
        if not proj_path.is_file():
            print(f"Error: --project is not a regular file: {proj_path}", file=sys.stderr)
            return 1
        resolved_project = str(proj_path)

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
            and _is_stale(
                web_bin,
                REPO_ROOT / "web-server" / "src",
                REPO_ROOT / "backend" / "src",
                REPO_ROOT / "contract" / "src",
            )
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

    kern_name = (
        "dioptas_euxfel_kernels.dll"
        if sys.platform == "win32"
        else "libdioptas_euxfel_kernels.dylib"
        if sys.platform == "darwin"
        else "libdioptas_euxfel_kernels.so"
    )
    kern_published = shared_dir / kern_name
    kern_built = target_dir / args.profile / kern_name
    kern_ref = kern_published if kern_published.is_file() else (kern_built if kern_built.is_file() else None)
    need_kern = (
        not args.no_build
        and (
            build_all
            or args.build_processor
            or kern_ref is None
            or _is_stale(kern_ref, REPO_ROOT / "euxfel-kernels" / "src")
        )
    )
    if need_kern:
        kern_cmd = [
            shutil.which("cargo") or "cargo",
            "build",
            "--locked",
            "-p",
            "dioptas-euxfel-kernels",
        ]
        if args.profile == "release":
            kern_cmd.append("--release")
        print(f"==> {' '.join(kern_cmd)} (CARGO_TARGET_DIR={target_dir})", flush=True)
        subprocess.run(kern_cmd, cwd=REPO_ROOT, env=env, check=True)
        if kern_built.is_file():
            _publish_binary(kern_built, kern_published)

    if args.build_only:
        print(f"Published shared build:\n  frontend:  {dist_dir / 'index.html'}\n  server:    {web_bin}\n  processor: {proc_bin}", flush=True)
        return 0

    if args.hub_url and _parse_origin(args.hub_url) is None:
        print(
            f"Error: invalid --hub-url value: {args.hub_url!r} (expected http(s)://host[:port]).",
            file=sys.stderr,
        )
        return 1
    port = _pick_free_port(args.host, args.port)
    token = os.environ.get("DIOPTAS_WEB_TOKEN") or secrets.token_hex(24)
    resolved_start_dir = str(Path(args.start_dir).resolve())
    prefix = os.environ.get("JUPYTERHUB_SERVICE_PREFIX", "").rstrip("/")
    origin = (
        _jupyter_public_origin(
            args.hub_url,
            start_dir=resolved_start_dir,
            fallback_dir=REPO_ROOT,
        ).rstrip("/")
        if (prefix or args.hub_url)
        else ""
    )
    extra_allowed = [
        h for raw in args.allowed_host if (h := _extract_hostname(raw)) is not None
    ]
    allowed_hosts = list(
        dict.fromkeys(
            [
                *_jupyter_allowed_hosts(public_origin=origin or None),
                *extra_allowed,
            ]
        )
    )

    glassure_proc: subprocess.Popen[bytes] | None = None
    glassure_port: int | None = None
    glassure_token: str | None = None
    if args.with_glassure:
        resolved_glassure = _resolve_glassure_command(
            args.glassure_dir, args.glassure_python
        )
        if resolved_glassure is None:
            print(
                "Error: --with-glassure requested, but neither ../glassure-next "
                "(with dist-jupyter/ and jupyter/) nor `glassure-web` on PATH was found.",
                file=sys.stderr,
            )
            return 1
        g_base_cmd, g_extra_env, g_source = resolved_glassure
        glassure_port = _pick_free_port(
            args.host, args.glassure_port, exclude={port}
        )
        glassure_token = (
            os.environ.get("GLASSURE_WEB_TOKEN") or secrets.token_hex(24)
        )
        g_env = env.copy()
        g_env.update(g_extra_env)
        g_env["GLASSURE_WEB_TOKEN"] = glassure_token
        g_cmd = [
            *g_base_cmd,
            "--host",
            args.host,
            "--port",
            str(glassure_port),
            "--start-dir",
            resolved_start_dir,
        ]
        for h in allowed_hosts:
            g_cmd.extend(["--allowed-host", h])
        print(f"==> Starting paired Glassure ({g_source}) on {args.host}:{glassure_port}", flush=True)
        glassure_proc = subprocess.Popen(g_cmd, cwd=REPO_ROOT, env=g_env)
        if not _wait_for_tcp_ready(args.host, glassure_port, glassure_proc):
            _terminate_process(glassure_proc)
            print(
                f"Error: Glassure server failed to start on {args.host}:{glassure_port}.",
                file=sys.stderr,
            )
            return 1

    # Pass bearer tokens and paired URL via environment (not argv) so multi-user ps/proc cannot read them.
    dioptas_env = env.copy()
    dioptas_env["DIOPTAS_WEB_TOKEN"] = token
    if glassure_port is not None and glassure_token is not None:
        is_loopback = args.host in ("127.0.0.1", "localhost", "::1", "0.0.0.0", "")
        if prefix or is_loopback:
            connect_host = "127.0.0.1" if (prefix or args.host in ("0.0.0.0", "")) else args.host
            dioptas_env["DIOPTAS_GLASSURE_URL"] = (
                f"http://{connect_host}:{glassure_port}/?token={glassure_token}"
            )
        else:
            print(
                f"Warning: --host {args.host} is not loopback; browser Glassure auto-link requires "
                "localhost/127.0.0.1, HTTPS, or JupyterHub proxy.",
                file=sys.stderr,
                flush=True,
            )

    dioptas_proc: subprocess.Popen[bytes] | None = None
    stop_requested = False

    def _handle_stop(_signum: int, _frame: object) -> None:
        nonlocal stop_requested
        stop_requested = True
        _terminate_process(dioptas_proc)
        _terminate_process(glassure_proc)

    prev_sigint = signal.signal(signal.SIGINT, _handle_stop)
    prev_sigterm = signal.signal(signal.SIGTERM, _handle_stop)
    try:
        cmd = [
            str(web_bin),
            "--host",
            args.host,
            "--port",
            str(port),
            "--dist",
            str(dist_dir),
            "--start-dir",
            resolved_start_dir,
        ]
        force_subproc = os.environ.get("DIOPTAS_WEB_SUBPROCESS_PROCESSOR", "").lower() in (
            "1",
            "true",
        ) or bool(os.environ.get("DIOPTAS_NATIVE_PROCESSOR"))
        if force_subproc:
            cmd.extend(["--processor", str(proc_bin)])
        else:
            cmd.append("--in-process-processor")
        resources = REPO_ROOT / "resources"
        if resources.is_dir():
            cmd.extend(["--resource-dir", str(resources)])
        if resolved_project is not None:
            cmd.extend(["--project", resolved_project])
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

        if glassure_proc is not None and glassure_port is not None and glassure_token is not None:
            print("\nAnalysis Suite: Dioptas + Glassure (pre-linked)", flush=True)
            print(f"  Dioptas  Local:      http://{args.host}:{port}/?token={token}", flush=True)
            print(f"  Glassure Local:      http://{args.host}:{glassure_port}/?token={glassure_token}", flush=True)
            if prefix:
                print(
                    f"  Dioptas  JupyterHub: {origin}{prefix}/proxy/{port}/?token={token}",
                    flush=True,
                )
                print(
                    f"  Glassure JupyterHub: {origin}{prefix}/proxy/{glassure_port}/?token={glassure_token}",
                    flush=True,
                )
            if resolved_project is not None:
                print(f"  Preloaded Project:   {resolved_project}", flush=True)
            print(
                "  Tip: Open Dioptas and click 'Send to Glassure' (auto-opens Glassure), or open both tabs in any order.",
                flush=True,
            )
        else:
            print("\nDioptas Web (no-install dev server)", flush=True)
            print(f"  Local URL:      http://{args.host}:{port}/?token={token}", flush=True)
            if prefix:
                print(
                    f"  JupyterHub URL: {origin}{prefix}/proxy/{port}/?token={token}",
                    flush=True,
                )
            if resolved_project is not None:
                print(f"  Preloaded:      {resolved_project}", flush=True)
        print("  Press Ctrl+C to stop.\n", flush=True)

        dioptas_proc = subprocess.Popen(cmd, cwd=REPO_ROOT, env=dioptas_env)
        while True:
            d_rc = dioptas_proc.poll()
            if d_rc is not None:
                return 0 if stop_requested else d_rc
            if glassure_proc is not None:
                g_rc = glassure_proc.poll()
                if g_rc is not None and not stop_requested:
                    print(
                        f"Glassure server exited unexpectedly (code {g_rc}); stopping Dioptas.",
                        file=sys.stderr,
                        flush=True,
                    )
                    return g_rc or 1
            time.sleep(0.2)
    except KeyboardInterrupt:
        return 0
    finally:
        signal.signal(signal.SIGINT, prev_sigint)
        signal.signal(signal.SIGTERM, prev_sigterm)
        _terminate_process(dioptas_proc)
        _terminate_process(glassure_proc)


if __name__ == "__main__":
    raise SystemExit(main())
