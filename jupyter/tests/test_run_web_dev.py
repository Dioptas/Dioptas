from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

_SCRIPT_PATH = Path(__file__).resolve().parents[2] / "scripts" / "run_web_dev.py"
_SPEC = importlib.util.spec_from_file_location("run_web_dev", _SCRIPT_PATH)
assert _SPEC is not None and _SPEC.loader is not None
run_web_dev = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(run_web_dev)


class RunWebDevHubDetectionTests(unittest.TestCase):
    def test_maxwell_detects_max_jhub_even_in_hed_directory(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://max-jhub002.desy.de:8080/hub/api",
            "JUPYTERHUB_ACTIVITY_URL": "http://max-jhub002.desy.de:8080/hub/api/users/alice/activity",
            "JUPYTER_SERVER_URL": "http://max-exfl313.desy.de:56563/user/alice/",
            "SLURM_CLUSTER_NAME": "maxwell",
            "SLURM_SUBMIT_HOST": "max-jhub002.desy.de",
            "HOSTNAME": "max-exfl313.desy.de",
        }
        origin = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="max-exfl313.desy.de",
            start_dir="/gpfs/exfel/u/usr/HED/202601/p011658/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin, "https://max-jhub.desy.de")

        allowed = run_web_dev._jupyter_allowed_hosts(
            public_origin=origin,
            env=env,
            fqdn="max-exfl313.desy.de",
            resolv_domain="desy.de",
        )
        self.assertIn("max-jhub.desy.de", allowed)
        self.assertIn("max-jhub002.desy.de", allowed)
        self.assertIn("max-exfl313.desy.de", allowed)
        self.assertIn("sa2-onc-hed.desy.de", allowed)

    def test_online_cluster_from_api_url_on_compute_node(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://sa2-onc-hed.desy.de:8081/hub/api",
            "JUPYTER_SERVER_URL": "http://exflonc51.desy.de:44321/user/alice/",
            "HOSTNAME": "exflonc51.desy.de",
        }
        origin = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="exflonc51.desy.de",
            start_dir="/home/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin, "https://sa2-onc-hed.desy.de")

        allowed = run_web_dev._jupyter_allowed_hosts(
            public_origin=origin,
            env=env,
            fqdn="exflonc51.desy.de",
            resolv_domain="desy.de",
        )
        self.assertIn("sa2-onc-hed.desy.de", allowed)
        self.assertIn("exflonc51.desy.de", allowed)

    def test_online_cluster_numbered_short_api_host(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://sa2-onc-hed01:8080/hub/api",
            "HOSTNAME": "exflonc12",
        }
        origin = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="exflonc12",
            start_dir="/home/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin, "https://sa2-onc-hed.desy.de")

    def test_online_cluster_loopback_api_uses_short_hostname_expanded(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://127.0.0.1:8081/hub/api",
            "HOSTNAME": "sa2-onc-hed",
        }
        origin = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="sa2-onc-hed",
            start_dir="/home/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin, "https://sa2-onc-hed.desy.de")

        allowed = run_web_dev._jupyter_allowed_hosts(
            public_origin=origin,
            env=env,
            fqdn="sa2-onc-hed",
            resolv_domain="desy.de",
        )
        self.assertIn("sa2-onc-hed.desy.de", allowed)
        self.assertIn("sa2-onc-hed", allowed)

    def test_online_cluster_generic_onc_node_infers_instrument_from_path_or_slurm(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://127.0.0.1:8081/hub/api",
            "HOSTNAME": "exflonc51.desy.de",
        }
        origin_from_dir = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="exflonc51.desy.de",
            start_dir="/gpfs/exfel/u/usr/HED/202601/p011658/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin_from_dir, "https://sa2-onc-hed.desy.de")

        origin_from_fallback = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="exflonc51.desy.de",
            start_dir="/home/alice",
            fallback_dir=Path("/gpfs/exfel/u/usr/MID/202601/p011658/Dioptas"),
            resolv_domain="desy.de",
        )
        self.assertEqual(origin_from_fallback, "https://sa2-onc-mid.desy.de")

        env_slurm = {**env, "SLURM_JOB_PARTITION": "onc-spb"}
        origin_from_slurm = run_web_dev._jupyter_public_origin(
            env=env_slurm,
            fqdn="exflonc51.desy.de",
            start_dir="/home/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin_from_slurm, "https://sa1-onc-spb.desy.de")

        origin_no_hint = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="exflonc51.desy.de",
            start_dir="/home/alice",
            resolv_domain="desy.de",
        )
        self.assertEqual(origin_no_hint, "https://exflonc51.desy.de")

    def test_etc_hosts_resolves_ip_api_url(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            hosts_file = Path(tmp) / "hosts"
            hosts_file.write_text(
                "127.0.0.1 localhost\n10.253.1.10 sa2-onc-hed.desy.de sa2-onc-hed\n",
                encoding="utf-8",
            )
            env = {
                "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
                "JUPYTERHUB_API_URL": "http://10.253.1.10:8081/hub/api",
                "HOSTNAME": "exflonc51.desy.de",
            }
            origin = run_web_dev._jupyter_public_origin(
                env=env,
                fqdn="exflonc51.desy.de",
                start_dir="/home/alice",
                resolv_domain="desy.de",
                hosts_file=hosts_file,
            )
            self.assertEqual(origin, "https://sa2-onc-hed.desy.de")

    def test_explicit_hub_url_and_generic_hub_behavior(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://max-jhub002.desy.de:8080/hub/api",
        }
        origin = run_web_dev._jupyter_public_origin(
            "https://custom-hub.example.org:8443/prefix",
            env=env,
            fqdn="node01.example.org",
            resolv_domain="example.org",
        )
        self.assertEqual(origin, "https://custom-hub.example.org:8443")
        allowed = run_web_dev._jupyter_allowed_hosts(
            public_origin=origin,
            env=env,
            fqdn="node01.example.org",
            resolv_domain="example.org",
        )
        self.assertIn("custom-hub.example.org", allowed)

        # Generic internal service name "hub" is ignored in favor of real node FQDN.
        k8s_env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://hub:8081/hub/api",
        }
        k8s_origin = run_web_dev._jupyter_public_origin(
            env=k8s_env,
            fqdn="jupyter.esrf.fr",
            resolv_domain="esrf.fr",
        )
        self.assertEqual(k8s_origin, "https://jupyter.esrf.fr")

    def test_local_session_without_jupyterhub_does_not_add_desy_hubs(self) -> None:
        allowed = run_web_dev._jupyter_allowed_hosts(
            public_origin=None,
            env={"HOSTNAME": "workstation.example.org", "SLURM_SUBMIT_HOST": "login.example.org"},
            fqdn="localhost.localdomain",
            resolv_domain="desy.de",
        )
        self.assertEqual(allowed, [])

    def test_non_desy_hub_does_not_add_desy_hosts_or_internal_short_hub(self) -> None:
        env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://hub:8081/hub/api",
        }
        origin = run_web_dev._jupyter_public_origin(
            env=env,
            fqdn="jupyter.esrf.fr",
            resolv_domain="esrf.fr",
        )
        self.assertEqual(origin, "https://jupyter.esrf.fr")
        allowed = run_web_dev._jupyter_allowed_hosts(
            public_origin=origin,
            env=env,
            fqdn="jupyter.esrf.fr",
            resolv_domain="esrf.fr",
        )
        self.assertIn("jupyter.esrf.fr", allowed)
        self.assertNotIn("hub", allowed)
        self.assertNotIn("hub.esrf.fr", allowed)
        self.assertNotIn("max-jhub.desy.de", allowed)
        self.assertNotIn("sa2-onc-hed.desy.de", allowed)

    def test_literal_ip_ipv6_userinfo_and_maxwell_submit_host(self) -> None:
        self.assertEqual(
            run_web_dev._parse_origin("https://user:secret@hub.example.org:8443/path"),
            "https://hub.example.org:8443",
        )
        self.assertIsNone(run_web_dev._parse_origin("javascript://evil.example/"))

        ip_origin = run_web_dev._parse_origin("http://10.253.1.10:8000")
        self.assertEqual(ip_origin, "http://10.253.1.10:8000")
        self.assertIn(
            "10.253.1.10",
            run_web_dev._jupyter_allowed_hosts(public_origin=ip_origin, env={}),
        )

        v6_origin = run_web_dev._parse_origin("https://[2001:db8::1]:8443")
        self.assertEqual(v6_origin, "https://[2001:db8::1]:8443")
        self.assertIn(
            "[2001:db8::1]",
            run_web_dev._jupyter_allowed_hosts(public_origin=v6_origin, env={}),
        )

        # Maxwell loopback API with non-jhub Maxwell login submit host still maps to max-jhub.
        max_env = {
            "JUPYTERHUB_SERVICE_PREFIX": "/user/alice/",
            "JUPYTERHUB_API_URL": "http://127.0.0.1:8081/hub/api",
            "SLURM_CLUSTER_NAME": "maxwell",
            "SLURM_SUBMIT_HOST": "max-display001.desy.de",
            "HOSTNAME": "max-exfl313.desy.de",
        }
        self.assertEqual(
            run_web_dev._jupyter_public_origin(
                env=max_env, fqdn="max-exfl313.desy.de", resolv_domain="desy.de"
            ),
            "https://max-jhub.desy.de",
        )


if __name__ == "__main__":
    unittest.main()
