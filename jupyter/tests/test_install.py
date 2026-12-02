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
        )
        self.assertEqual(
            plan.build_cmds,
            [
                ["npm", "run", "build"],
                ["npm", "run", "backend:prepare", "--", "--debug"],
                ["cargo", "build", "--locked", "-p", "dioptas-web"],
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
        )
        self.assertEqual(
            plan.build_cmds,
            [
                ["npm", "ci"],
                ["npm", "run", "build"],
                ["npm", "run", "backend:prepare", "--", "--release"],
                ["cargo", "build", "--locked", "--release", "-p", "dioptas-web"],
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

    def test_dry_run_prints_commands_without_running_subprocess(self) -> None:
        buf = io.StringIO()
        with mock.patch("subprocess.run") as run_mock:
            with contextlib.redirect_stdout(buf):
                rc = jupyter_install.main(["--dry-run"])
        self.assertEqual(rc, 0)
        run_mock.assert_not_called()
        out = buf.getvalue()
        self.assertIn("[dry-run] npm run build", out)
        self.assertIn("[dry-run] npm run backend:prepare -- --release", out)
        self.assertIn("[dry-run] cargo build --locked --release -p dioptas-web", out)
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

    def test_launcher_entry_uses_notebook_category_for_icon_rendering(self) -> None:
        import dioptas_jupyter

        cfg = dioptas_jupyter.setup_dioptas()
        self.assertTrue(cfg["launcher_entry"]["enabled"])
        self.assertEqual(cfg["launcher_entry"]["category"], "Notebook")
        icon_path = Path(cfg["launcher_entry"]["icon_path"])
        self.assertTrue(icon_path.is_file())
        svg_text = icon_path.read_text(encoding="utf-8")
        self.assertIn("<svg", svg_text)


if __name__ == "__main__":
    unittest.main()
