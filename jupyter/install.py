#!/usr/bin/env python3
"""One-command builder and installer for Dioptas in JupyterLab / JupyterHub.

Builds the React frontend, native Rust `dioptas-processor`, and `dioptas-web`
server, stages self-contained wheel assets, installs `dioptas-jupyter` into the
active Python environment (or builds a wheel), and always cleans staged copies
from the git checkout afterward.
"""

from __future__ import annotations

import argparse
import importlib.util
import shlex
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

JUPYTER_DIR = Path(__file__).resolve().parent
REPO_ROOT = JUPYTER_DIR.parent
STAGE_SCRIPT = JUPYTER_DIR / "stage_wheel_assets.py"


@dataclass(frozen=True)
class InstallPlan:
    profile: str
    build_cmds: list[list[str]]
    stage_cmds: list[list[str]]
    package_cmds: list[list[str]]
    cleanup_cmds: list[list[str]]

    def all_commands(self) -> list[list[str]]:
        return self.build_cmds + self.stage_cmds + self.package_cmds + self.cleanup_cmds


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="install.py",
        description="Build and install Dioptas for JupyterLab / JupyterHub into the active Python environment.",
    )
    parser.add_argument(
        "-e",
        "--editable",
        action="store_true",
        help="Install in editable development mode (defaults to --debug and skips staging copies).",
    )
    parser.add_argument(
        "--wheel",
        action="store_true",
        help="Build a portable wheel in jupyter/dist/ instead of installing into the active environment.",
    )
    profile_group = parser.add_mutually_exclusive_group()
    profile_group.add_argument(
        "--release",
        action="store_true",
        help="Build Rust binaries with the release profile (default for normal and --wheel installs).",
    )
    profile_group.add_argument(
        "--debug",
        action="store_true",
        help="Build Rust binaries with the debug profile (default for --editable).",
    )
    parser.add_argument(
        "--user",
        action="store_true",
        help="Pass --user to `pip install` (useful on shared JupyterHub servers).",
    )
    parser.add_argument(
        "--force-reinstall",
        action="store_true",
        help="Pass --force-reinstall to `pip install`.",
    )
    parser.add_argument(
        "--no-build-isolation",
        action="store_true",
        help=(
            "Pass --no-build-isolation to `pip install` or --no-isolation to "
            "`python -m build` (for offline / air-gapped environments)."
        ),
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="Skip npm and cargo build steps and reuse existing artifacts.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print the planned commands without executing them.",
    )

    args = parser.parse_args(argv)
    if args.editable and args.wheel:
        parser.error("--editable and --wheel cannot be used together.")
    if args.wheel and (args.user or args.force_reinstall):
        parser.error("--user and --force-reinstall cannot be used with --wheel.")

    if args.release:
        args.profile = "release"
    elif args.debug:
        args.profile = "debug"
    elif args.editable:
        args.profile = "debug"
    else:
        args.profile = "release"
    return args


def check_prerequisites(args: argparse.Namespace) -> None:
    missing: list[str] = []
    if not args.skip_build:
        if shutil.which("npm") is None:
            missing.append("npm (Node.js)")
        if shutil.which("cargo") is None:
            missing.append("cargo (Rust toolchain)")
    if args.wheel:
        if importlib.util.find_spec("build") is None:
            missing.append(
                f"Python `build` package (`{sys.executable} -m pip install build`)"
            )
    else:
        if importlib.util.find_spec("pip") is None:
            missing.append(f"pip in `{sys.executable}`")

    if missing:
        joined = ", ".join(missing)
        raise SystemExit(f"Missing required build/install tool(s): {joined}")


def _resolve_tool(name: str) -> str:
    return shutil.which(name) or name


def build_plan(
    args: argparse.Namespace,
    *,
    python_executable: str = sys.executable,
    repo_root: Path = REPO_ROOT,
    has_node_modules: bool | None = None,
    npm_executable: str | None = None,
    cargo_executable: str | None = None,
) -> InstallPlan:
    jupyter_dir = repo_root / "jupyter"
    stage_script = jupyter_dir / "stage_wheel_assets.py"
    if has_node_modules is None:
        has_node_modules = (repo_root / "node_modules").is_dir()

    build_cmds: list[list[str]] = []
    if not args.skip_build:
        npm_bin = npm_executable or _resolve_tool("npm")
        cargo_bin = cargo_executable or _resolve_tool("cargo")
        if not has_node_modules:
            build_cmds.append([npm_bin, "ci"])
        build_cmds.append([npm_bin, "run", "build"])
        build_cmds.append([npm_bin, "run", "backend:prepare", "--", f"--{args.profile}"])
        cargo_cmd = [cargo_bin, "build", "--locked"]
        if args.profile == "release":
            cargo_cmd.append("--release")
        cargo_cmd.extend(["-p", "dioptas-web", "-p", "dioptas-euxfel-kernels"])
        build_cmds.append(cargo_cmd)

    stage_cmds: list[list[str]] = []
    cleanup_cmds: list[list[str]] = []
    if not args.editable:
        stage_cmds.append(
            [python_executable, str(stage_script), "--profile", args.profile]
        )
        cleanup_cmds.append([python_executable, str(stage_script), "--clean"])

    package_cmds: list[list[str]] = []
    if args.wheel:
        wheel_cmd = [python_executable, "-m", "build", "--wheel"]
        if args.no_build_isolation:
            wheel_cmd.append("--no-isolation")
        wheel_cmd.append(str(jupyter_dir))
        package_cmds.append(wheel_cmd)
    else:
        pip_cmd = [python_executable, "-m", "pip", "install"]
        if args.no_build_isolation:
            pip_cmd.append("--no-build-isolation")
        if args.user:
            pip_cmd.append("--user")
        if args.force_reinstall:
            pip_cmd.append("--force-reinstall")
        if args.editable:
            pip_cmd.append("-e")
        pip_cmd.append(str(jupyter_dir))
        package_cmds.append(pip_cmd)

    return InstallPlan(
        profile=args.profile,
        build_cmds=build_cmds,
        stage_cmds=stage_cmds,
        package_cmds=package_cmds,
        cleanup_cmds=cleanup_cmds,
    )


def _format_cmd(cmd: list[str]) -> str:
    return shlex.join(cmd)


def _run(cmd: list[str], *, cwd: Path) -> None:
    print(f"==> {_format_cmd(cmd)}", flush=True)
    subprocess.run(cmd, cwd=cwd, check=True)


def execute_plan(plan: InstallPlan, *, dry_run: bool, repo_root: Path = REPO_ROOT) -> None:
    if dry_run:
        for cmd in plan.all_commands():
            print(f"[dry-run] {_format_cmd(cmd)}")
        return

    for cmd in plan.build_cmds:
        _run(cmd, cwd=repo_root)

    if plan.stage_cmds:
        try:
            for cmd in plan.stage_cmds:
                _run(cmd, cwd=repo_root)
            for cmd in plan.package_cmds:
                _run(cmd, cwd=repo_root)
        finally:
            for cmd in plan.cleanup_cmds:
                _run(cmd, cwd=repo_root)
    else:
        for cmd in plan.package_cmds:
            _run(cmd, cwd=repo_root)


def _install_editable_labextension(
    *,
    user: bool,
    jupyter_dir: Path = JUPYTER_DIR,
    prefix: Path | None = None,
) -> None:
    """Install the prebuilt JupyterLab extension into share/jupyter/labextensions for editable mode."""
    import site

    src = jupyter_dir / "dioptas_jupyter" / "labextension"
    if not (src / "package.json").is_file():
        return
    if prefix is not None:
        base = prefix
    elif user:
        base = Path(site.getuserbase())
    else:
        base = Path(sys.prefix)
    dst_parent = base / "share" / "jupyter" / "labextensions"
    dst_parent.mkdir(parents=True, exist_ok=True)
    dst = dst_parent / "dioptas-jupyter-labextension"
    if dst.is_symlink() or dst.is_file():
        dst.unlink()
    elif dst.is_dir():
        shutil.rmtree(dst)
    shutil.copytree(src, dst)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    plan = build_plan(args)
    if not args.dry_run:
        check_prerequisites(args)
    execute_plan(plan, dry_run=args.dry_run)
    if args.dry_run and args.editable:
        print(
            "[dry-run] copy dioptas_jupyter/labextension -> share/jupyter/labextensions/dioptas-jupyter-labextension"
        )
    if not args.dry_run:
        if args.editable:
            _install_editable_labextension(user=args.user)
        if args.wheel:
            print(f"Built wheel in {JUPYTER_DIR / 'dist'}")
        else:
            print(
                "Installed dioptas-jupyter. Restart your JupyterLab/JupyterHub server "
                "if it is already running, then launch Dioptas from the '+' Launcher."
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
