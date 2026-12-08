#!/usr/bin/env python3
"""Rebuild the prebuilt JupyterLab 4 federated extension (`dioptas_jupyter/labextension/`).

End users and CI do NOT need to run this script — the compiled ~12 KB bundle is
checked into `dioptas_jupyter/labextension/` and shipped via `pyproject.toml`.
Run this script only when updating `dioptas.svg` or the JupyterLab menu/launcher plugin.
"""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

JUPYTER_DIR = Path(__file__).resolve().parent
PKG_DIR = JUPYTER_DIR / "dioptas_jupyter"
SVG_PATH = PKG_DIR / "dioptas.svg"
OUT_DIR = PKG_DIR / "labextension"
PYPROJECT_PATH = JUPYTER_DIR / "pyproject.toml"

EXTENSION_NAME = "dioptas-jupyter-labextension"
EXTENSION_VERSION = "0.14.0"


def build_plugin_source(svg_text: str) -> str:
    compact_svg = " ".join(svg_text.split())
    if "%" in compact_svg:
        raise SystemExit(
            "dioptas.svg must not contain '%' characters: JupyterLab's LabIcon svgstrShim "
            "calls decodeURIComponent() whenever '%' is present and throws URIError."
        )
    escaped_svg = json.dumps(compact_svg)
    return f"""import {{ ICommandPalette }} from "@jupyterlab/apputils";
import {{ PageConfig, URLExt }} from "@jupyterlab/coreutils";
import {{ ILauncher }} from "@jupyterlab/launcher";
import {{ IMainMenu }} from "@jupyterlab/mainmenu";
import {{ LabIcon }} from "@jupyterlab/ui-components";

const ICON_SVG = {escaped_svg};
const appIcon = new LabIcon({{
  name: "dioptas:app-icon",
  svgstr: ICON_SVG
}});

const COMMAND_ID = "dioptas:open";

const plugin = {{
  id: "{EXTENSION_NAME}:plugin",
  autoStart: true,
  optional: [ILauncher, IMainMenu, ICommandPalette],
  activate: (app, launcher, mainMenu, palette) => {{
    const baseUrl = PageConfig.getBaseUrl();
    const targetUrl = new URL(URLExt.join(baseUrl, "dioptas/"), window.location.origin).href;

    app.commands.addCommand(COMMAND_ID, {{
      label: (args) => (args && args.isMenu ? "Open Dioptas [↗]" : "Dioptas [↗]"),
      caption: "Open Dioptas powder X-ray diffraction workspace",
      icon: appIcon,
      execute: () => {{
        window.open(targetUrl, "_blank");
      }}
    }});

    if (launcher) {{
      launcher.add({{
        command: COMMAND_ID,
        category: "Other",
        rank: 10
      }});
    }}

    if (mainMenu && mainMenu.fileMenu && mainMenu.fileMenu.newMenu) {{
      mainMenu.fileMenu.newMenu.addGroup(
        [{{ command: COMMAND_ID, args: {{ isMenu: true }} }}],
        40
      );
    }}

    if (palette) {{
      palette.addItem({{
        command: COMMAND_ID,
        args: {{ isMenu: true }},
        category: "X-ray Analysis"
      }});
    }}
  }}
}};

export default plugin;
"""


def update_pyproject_static_files(pyproject_path: Path, static_dir: Path) -> None:
    files = sorted(
        f'    "dioptas_jupyter/labextension/static/{p.name}",'
        for p in static_dir.iterdir()
        if p.is_file()
    )
    block = (
        f'"share/jupyter/labextensions/{EXTENSION_NAME}/static" = [\n'
        + "\n".join(files)
        + "\n]"
    )
    content = pyproject_path.read_text(encoding="utf-8")
    pattern = re.compile(
        rf'"share/jupyter/labextensions/{re.escape(EXTENSION_NAME)}/static"\s*=\s*\[[^\]]*\]',
        re.MULTILINE,
    )
    updated, count = pattern.subn(block, content, count=1)
    if count != 1:
        raise SystemExit(f"Could not locate static data-files table in {pyproject_path}")
    pyproject_path.write_text(updated, encoding="utf-8")


def main() -> int:
    svg_text = SVG_PATH.read_text(encoding="utf-8")
    plugin_js = build_plugin_source(svg_text)

    with tempfile.TemporaryDirectory(prefix="dioptas-labext-") as tmp:
        tmp_dir = Path(tmp)
        src_dir = tmp_dir / "ext"
        built_dir = tmp_dir / "built"
        (src_dir / "lib").mkdir(parents=True)
        (src_dir / ".yarnrc.yml").write_text("nodeLinker: node-modules\n", encoding="utf-8")
        (src_dir / "lib" / "index.js").write_text(plugin_js, encoding="utf-8")
        pkg_json = {
            "name": EXTENSION_NAME,
            "version": EXTENSION_VERSION,
            "description": "JupyterLab Launcher and Menu integration for Dioptas",
            "license": "MIT",
            "main": "lib/index.js",
            "jupyterlab": {
                "extension": True,
                "outputDir": "../built",
            },
            "dependencies": {
                "@jupyterlab/application": "^4.0.0",
                "@jupyterlab/apputils": "^4.0.0",
                "@jupyterlab/coreutils": "^6.0.0",
                "@jupyterlab/launcher": "^4.0.0",
                "@jupyterlab/mainmenu": "^4.0.0",
                "@jupyterlab/ui-components": "^4.0.0",
            },
            "devDependencies": {
                "@jupyterlab/builder": "^4.0.0",
            },
        }
        (src_dir / "package.json").write_text(
            json.dumps(pkg_json, indent=2) + "\n", encoding="utf-8"
        )
        subprocess.run(["yarn", "install"], cwd=src_dir, check=True)
        subprocess.run(
            [sys.executable, "-m", "jupyter", "labextension", "build", "."],
            cwd=src_dir,
            check=True,
        )
        if OUT_DIR.exists():
            shutil.rmtree(OUT_DIR)
        shutil.copytree(built_dir, OUT_DIR)
        build_log = OUT_DIR / "build_log.json"
        if build_log.exists():
            build_log.unlink()

    update_pyproject_static_files(PYPROJECT_PATH, OUT_DIR / "static")
    print(f"Rebuilt {OUT_DIR} and updated {PYPROJECT_PATH}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
