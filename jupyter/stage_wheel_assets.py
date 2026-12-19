#!/usr/bin/env python3
"""Stage compiled binaries and frontend assets into `dioptas_jupyter/` for wheel builds."""

from __future__ import annotations

import argparse
import os
import shutil
import sys
from pathlib import Path

JUPYTER_DIR = Path(__file__).resolve().parent
REPO_ROOT = JUPYTER_DIR.parent
PKG_DIR = JUPYTER_DIR / "dioptas_jupyter"


def exe(name: str) -> str:
    return f"{name}.exe" if os.name == "nt" else name


def copy_tree(src: Path, dst: Path) -> None:
    if dst.exists():
        shutil.rmtree(dst)
    shutil.copytree(src, dst)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--profile",
        choices=("release", "debug"),
        default="release",
        help="Cargo target profile to stage binaries from (default: release)",
    )
    parser.add_argument(
        "--clean",
        action="store_true",
        help="Remove staged _bin/_dist/_resources directories and exit",
    )
    args = parser.parse_args()

    for sub in ("_bin", "_dist", "_resources"):
        target = PKG_DIR / sub
        if target.exists():
            shutil.rmtree(target)
    if args.clean:
        print("Cleaned staged wheel assets.")
        return

    target_dir = REPO_ROOT / "target" / args.profile
    web_bin = target_dir / exe("dioptas-web")
    proc_bin = target_dir / exe("dioptas-processor")
    dist_dir = REPO_ROOT / "dist"

    for required in (web_bin, proc_bin, dist_dir / "index.html"):
        if not required.is_file():
            raise SystemExit(f"Missing required artifact: {required}")

    bin_dst = PKG_DIR / "_bin"
    bin_dst.mkdir(parents=True, exist_ok=True)
    shutil.copy2(web_bin, bin_dst / web_bin.name)
    shutil.copy2(proc_bin, bin_dst / proc_bin.name)
    kern_name = (
        "dioptas_euxfel_kernels.dll"
        if sys.platform == "win32"
        else "libdioptas_euxfel_kernels.dylib"
        if sys.platform == "darwin"
        else "libdioptas_euxfel_kernels.so"
    )
    kern_lib = target_dir / kern_name
    if kern_lib.is_file():
        shutil.copy2(kern_lib, bin_dst / kern_lib.name)
    copy_tree(dist_dir, PKG_DIR / "_dist")

    for resources_src in (
        REPO_ROOT / "src-tauri" / "resources" / "dioptas",
        REPO_ROOT / "src-tauri" / "resources",
    ):
        if (resources_src / "RESOURCE_MANIFEST.json").is_file():
            copy_tree(resources_src, PKG_DIR / "_resources")
            break

    print(f"Staged {args.profile} binaries and dist/ into {PKG_DIR}")


if __name__ == "__main__":
    main()
