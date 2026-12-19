"""Unit tests for `jupyter/install.py` CLI parsing and command planning."""

from __future__ import annotations

import contextlib
import io
import sys
import unittest
from pathlib import Path
from unittest import mock

JUPYTER_DIR = Path(__file__).resolve().parent.parent
if str(JUPYTER_DIR) not in sys.path:
    sys.path.insert(0, str(JUPYTER_DIR))

import install as jupyter_install  # noqa: E402


class TestInstallCli(unittest.TestCase):
    def test_defaults_to_release_install(self) -> None:
        args = jupyter_install.parse_args([])
        self.assertEqual(args.profile, "release")
        self.assertFalse(args.editable)
        self.assertFalse(args.wheel)
        self.assertFalse(args.user)
        self.assertFalse(args.force_reinstall)
        self.assertFalse(args.no_build_isolation)
        self.assertFalse(args.skip_build)
        self.assertFalse(args.dry_run)

    def test_editable_defaults_to_debug_and_skips_staging(self) -> None:
        args = jupyter_install.parse_args(["--editable"])
        self.assertEqual(args.profile, "debug")
        plan = jupyter_install.build_plan(
            args,
            python_executable="/usr/bin/python3",
            repo_root=Path("/repo"),
            has_node_modules=True,
            npm_executable="/usr/local/bin/npm",
            cargo_executable="/usr/local/bin/cargo",
        )
        self.assertEqual(
            plan.build_cmds,
            [
                ["/usr/local/bin/npm", "run", "build"],
                ["/usr/local/bin/npm", "run", "backend:prepare", "--", "--debug"],
                [
                    "/usr/local/bin/cargo",
                    "build",
                    "--locked",
                    "-p",
                    "dioptas-web",
                    "-p",
                    "dioptas-euxfel-kernels",
                ],
            ],
        )
        self.assertEqual(plan.stage_cmds, [])
        self.assertEqual(plan.cleanup_cmds, [])
        self.assertEqual(
            plan.package_cmds,
            [["/usr/bin/python3", "-m", "pip", "install", "-e", "/repo/jupyter"]],
        )

    def test_default_release_plan_includes_npm_ci_when_node_modules_missing(self) -> None:
        args = jupyter_install.parse_args(["--user", "--force-reinstall"])
        plan = jupyter_install.build_plan(
            args,
            python_executable="/env/bin/python",
            repo_root=Path("/repo"),
            has_node_modules=False,
            npm_executable="/opt/node/bin/npm",
            cargo_executable="/opt/rust/bin/cargo",
        )
        self.assertEqual(
            plan.build_cmds,
            [
                ["/opt/node/bin/npm", "ci"],
                ["/opt/node/bin/npm", "run", "build"],
                ["/opt/node/bin/npm", "run", "backend:prepare", "--", "--release"],
                [
                    "/opt/rust/bin/cargo",
                    "build",
                    "--locked",
                    "--release",
                    "-p",
                    "dioptas-web",
                    "-p",
                    "dioptas-euxfel-kernels",
                ],
            ],
        )
        self.assertEqual(
            plan.stage_cmds,
            [
                [
                    "/env/bin/python",
                    "/repo/jupyter/stage_wheel_assets.py",
                    "--profile",
                    "release",
                ]
            ],
        )
        self.assertEqual(
            plan.package_cmds,
            [
                [
                    "/env/bin/python",
                    "-m",
                    "pip",
                    "install",
                    "--user",
                    "--force-reinstall",
                    "/repo/jupyter",
                ]
            ],
        )
        self.assertEqual(
            plan.cleanup_cmds,
            [["/env/bin/python", "/repo/jupyter/stage_wheel_assets.py", "--clean"]],
        )

    def test_wheel_mode_and_skip_build(self) -> None:
        args = jupyter_install.parse_args(["--wheel", "--skip-build", "--debug"])
        self.assertEqual(args.profile, "debug")
        plan = jupyter_install.build_plan(
            args,
            python_executable="/env/bin/python",
            repo_root=Path("/repo"),
            has_node_modules=False,
        )
        self.assertEqual(plan.build_cmds, [])
        self.assertEqual(
            plan.stage_cmds,
            [
                [
                    "/env/bin/python",
                    "/repo/jupyter/stage_wheel_assets.py",
                    "--profile",
                    "debug",
                ]
            ],
        )
        self.assertEqual(
            plan.package_cmds,
            [["/env/bin/python", "-m", "build", "--wheel", "/repo/jupyter"]],
        )
        self.assertEqual(
            plan.cleanup_cmds,
            [["/env/bin/python", "/repo/jupyter/stage_wheel_assets.py", "--clean"]],
        )

    def test_mutually_exclusive_flags_raise_system_exit(self) -> None:
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                jupyter_install.parse_args(["--editable", "--wheel"])
            with self.assertRaises(SystemExit):
                jupyter_install.parse_args(["--release", "--debug"])
            with self.assertRaises(SystemExit):
                jupyter_install.parse_args(["--wheel", "--user"])

    def test_resolves_npm_and_cargo_via_shutil_which_for_windows_npm_cmd(self) -> None:
        args = jupyter_install.parse_args([])
        fake_which = {
            "npm": r"C:\Program Files\nodejs\npm.cmd",
            "cargo": r"C:\Users\dev\.cargo\bin\cargo.exe",
        }
        with mock.patch("shutil.which", side_effect=lambda name: fake_which.get(name)):
            plan = jupyter_install.build_plan(
                args,
                python_executable=r"C:\Python312\python.exe",
                repo_root=Path("/repo"),
                has_node_modules=False,
            )
        self.assertEqual(plan.build_cmds[0], [r"C:\Program Files\nodejs\npm.cmd", "ci"])
        self.assertEqual(
            plan.build_cmds[1], [r"C:\Program Files\nodejs\npm.cmd", "run", "build"]
        )
        self.assertEqual(
            plan.build_cmds[2],
            [r"C:\Program Files\nodejs\npm.cmd", "run", "backend:prepare", "--", "--release"],
        )
        self.assertEqual(
            plan.build_cmds[3],
            [
                r"C:\Users\dev\.cargo\bin\cargo.exe",
                "build",
                "--locked",
                "--release",
                "-p",
                "dioptas-web",
                "-p",
                "dioptas-euxfel-kernels",
            ],
        )

    def test_no_build_isolation_flag_passed_to_pip_and_wheel_build(self) -> None:
        pip_args = jupyter_install.parse_args(["--skip-build", "--no-build-isolation"])
        pip_plan = jupyter_install.build_plan(
            pip_args,
            python_executable="/env/bin/python",
            repo_root=Path("/repo"),
            has_node_modules=True,
        )
        self.assertEqual(
            pip_plan.package_cmds,
            [
                [
                    "/env/bin/python",
                    "-m",
                    "pip",
                    "install",
                    "--no-build-isolation",
                    "/repo/jupyter",
                ]
            ],
        )

        wheel_args = jupyter_install.parse_args(
            ["--wheel", "--skip-build", "--no-build-isolation"]
        )
        wheel_plan = jupyter_install.build_plan(
            wheel_args,
            python_executable="/env/bin/python",
            repo_root=Path("/repo"),
            has_node_modules=True,
        )
        self.assertEqual(
            wheel_plan.package_cmds,
            [
                [
                    "/env/bin/python",
                    "-m",
                    "build",
                    "--wheel",
                    "--no-isolation",
                    "/repo/jupyter",
                ]
            ],
        )

    def test_dry_run_prints_commands_without_running_subprocess(self) -> None:
        buf = io.StringIO()
        fake_which = {"npm": "/usr/local/bin/npm", "cargo": "/usr/local/bin/cargo"}
        with (
            mock.patch("shutil.which", side_effect=lambda name: fake_which.get(name)),
            mock.patch("subprocess.run") as run_mock,
        ):
            with contextlib.redirect_stdout(buf):
                rc = jupyter_install.main(["--dry-run"])
        self.assertEqual(rc, 0)
        run_mock.assert_not_called()
        out = buf.getvalue()
        self.assertIn("[dry-run] /usr/local/bin/npm run build", out)
        self.assertIn("[dry-run] /usr/local/bin/npm run backend:prepare -- --release", out)
        self.assertIn(
            "[dry-run] /usr/local/bin/cargo build --locked --release -p dioptas-web", out
        )
        self.assertIn("stage_wheel_assets.py --profile release", out)
        self.assertIn("-m pip install", out)
        self.assertIn("stage_wheel_assets.py --clean", out)

    def test_cleanup_runs_even_if_pip_install_fails(self) -> None:
        args = jupyter_install.parse_args(["--skip-build"])
        plan = jupyter_install.build_plan(
            args,
            python_executable="/env/bin/python",
            repo_root=Path("/repo"),
            has_node_modules=True,
        )
        seen: list[list[str]] = []

        def fake_run(cmd: list[str], *, cwd: Path, check: bool) -> None:
            seen.append(cmd)
            if "-m" in cmd and "pip" in cmd:
                raise RuntimeError("simulated pip failure")

        with mock.patch("subprocess.run", side_effect=fake_run):
            with contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(RuntimeError):
                    jupyter_install.execute_plan(plan, dry_run=False, repo_root=Path("/repo"))

        self.assertEqual(len(seen), 3)
        self.assertIn("--profile", seen[0])
        self.assertIn("pip", seen[1])
        self.assertIn("--clean", seen[2])

    def test_editable_labextension_install_and_icon_packaging(self) -> None:
        import os
        import tempfile
        import dioptas_jupyter

        svg_text = (JUPYTER_DIR / "dioptas_jupyter" / "dioptas.svg").read_text(encoding="utf-8")
        self.assertNotIn("%", svg_text, "LabIcon svgstrShim rejects '%' characters in SVG")

        pyproject_text = (JUPYTER_DIR / "pyproject.toml").read_text(encoding="utf-8")
        static_dir = JUPYTER_DIR / "dioptas_jupyter" / "labextension" / "static"
        self.assertTrue((static_dir.parent / "package.json").is_file())
        for asset in static_dir.iterdir():
            if asset.is_file():
                self.assertIn(
                    f"dioptas_jupyter/labextension/static/{asset.name}",
                    pyproject_text,
                )

        with tempfile.TemporaryDirectory() as tmp:
            prefix = Path(tmp)
            jupyter_install._install_editable_labextension(user=False, prefix=prefix)
            installed_pkg = (
                prefix
                / "share"
                / "jupyter"
                / "labextensions"
                / "dioptas-jupyter-labextension"
                / "package.json"
            )
            self.assertTrue(installed_pkg.is_file())

            env_with_ext = dict(os.environ)
            env_with_ext["JUPYTER_PATH"] = str(prefix / "share" / "jupyter")
            env_with_ext.pop("DIOPTAS_SERVER_PROXY_LAUNCHER", None)
            with mock.patch.dict(os.environ, env_with_ext, clear=True):
                self.assertTrue(dioptas_jupyter._has_prebuilt_labextension())
                self.assertFalse(dioptas_jupyter.setup_dioptas()["launcher_entry"]["enabled"])

            with mock.patch.dict(
                os.environ,
                {"DIOPTAS_SERVER_PROXY_LAUNCHER": "1"},
                clear=False,
            ):
                self.assertFalse(dioptas_jupyter._has_prebuilt_labextension())
                self.assertTrue(dioptas_jupyter.setup_dioptas()["launcher_entry"]["enabled"])


if __name__ == "__main__":
    unittest.main()
