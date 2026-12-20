import os
import sys
import tempfile
import types
import unittest
from pathlib import Path
from typing import Any

import numpy as np

JUPYTER_DIR = Path(__file__).resolve().parents[1]
if str(JUPYTER_DIR) not in sys.path:
    sys.path.insert(0, str(JUPYTER_DIR))

from dioptas_jupyter import euxfel_worker as ew


class _FakeKeyData:
    def __init__(self, train_ids, data, entry_shape):
        self._train_ids = list(train_ids)
        self._data = np.asarray(data)
        self.entry_shape = entry_shape
        self.shape = self._data.shape
        self.dtype = self._data.dtype

    @property
    def train_ids(self):
        return self._train_ids

    def train_id_coordinates(self):
        return np.asarray(self._train_ids, dtype=np.int64)

    def ndarray(self):
        return self._data

    def data_counts(self, labelled=True):
        # Match real EXtra-data: 1 entry per train even when entry_shape is (pulses, y, x).
        return {tid: 1 for tid in self._train_ids}

    def select_trains(self, selector):
        wanted = set(selector)
        idx = [i for i, t in enumerate(self._train_ids) if t in wanted]
        return _FakeKeyData(
            [self._train_ids[i] for i in idx],
            self._data[idx],
            self.entry_shape,
        )


class _FakeRun:
    def __init__(self, instrument, control):
        self._instrument = instrument
        self._control = control
        self.instrument_sources = set(instrument.keys())
        self.control_sources = set(control.keys())

    def keys_for_source(self, src):
        if src in self._instrument:
            return list(self._instrument[src].keys())
        return list(self._control[src].keys())

    def __getitem__(self, item):
        src, key = item
        if src in self._instrument and key in self._instrument[src]:
            return self._instrument[src][key]
        return self._control[src][key]


class TestEuxfelWorker(unittest.TestCase):
    def setUp(self) -> None:
        self._orig_disk_cache_env = os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE")
        # Isolate unit tests from the user's real ~/.cache/dioptas/euxfel-cache;
        # dedicated cache tests attach an explicit temporary `_RollingDiskCache`.
        os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "0"

    def tearDown(self) -> None:
        if self._orig_disk_cache_env is None:
            os.environ.pop("DIOPTAS_EUXFEL_DISK_CACHE", None)
        else:
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = self._orig_disk_cache_env

    def test_pulse_picker_transition_detection(self):
        tids = list(range(100, 111))
        vals = [1, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3]
        # Transitions at index 4 (tid 104, shot 1) and index 7 (tid 107, shot 2).
        self.assertEqual(
            ew.detect_pulse_picker_transitions(tids, vals, offset=0, window=0),
            [(104, 1), (107, 2)],
        )
        # Offset +1 shifts to detector readout train 105 and 108.
        self.assertEqual(
            ew.detect_pulse_picker_transitions(tids, vals, offset=1, window=0),
            [(105, 1), (108, 2)],
        )
        # Window ±1 includes neighbors around each transition.
        self.assertEqual(
            ew.detect_pulse_picker_transitions(tids, vals, offset=0, window=1),
            [(103, 1), (104, 1), (105, 1), (106, 2), (107, 2), (108, 2)],
        )

    def test_multi_source_multi_pulse_and_pulse_picker_session(self):
        tids = [1000, 1001, 1002, 1003, 1004, 1005]
        varex = np.arange(6 * 16 * 16, dtype=np.float32).reshape(6, 16, 16)
        # Multi-pulse Jungfrau: 6 trains × 2 pulses × 16 × 16
        jf = np.zeros((6, 2, 16, 16), dtype=np.float32)
        for t in range(6):
            jf[t, 0] = t * 10 + 1
            jf[t, 1] = t * 10 + 3
        pp_vals = [1, 1, 2, 2, 3, 3]  # shots at tids 1002 (idx 2) and 1004 (idx 4)

        fake_run = _FakeRun(
            instrument={
                "HED_XTD6_VAREX/DET/1:daqOutput": {
                    "image.data": _FakeKeyData(tids, varex, (16, 16))
                },
                "HED_IA1_JF500K1/DET/JNGFR01:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf, (2, 16, 16))
                },
            },
            control={
                "HED_OPT_PP/MOTOR/PICKER": {
                    "actualPosition.value": _FakeKeyData(tids, pp_vals, ())
                }
            },
        )

        # Inject minimal fake extra_data module for this test.
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="proc": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        orig_ed = ew.extra_data
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            res = session.handle({"op": "open_run", "proposal": 3045, "run": 42, "data": "proc"})
            self.assertTrue(res["ok"])
            self.assertEqual(len(res["sources"]), 2)
            self.assertEqual(res["selectedSource"], "HED_XTD6_VAREX/DET/1:daqOutput::image.data")
            self.assertEqual(res["frames"], 6)
            self.assertEqual(res["euxfel"]["trainId"], 1000)
            self.assertEqual(
                res["euxfel"]["pulsePicker"]["channel"],
                "HED_OPT_PP/MOTOR/PICKER::actualPosition.value",
            )
            loaded = np.load(res["dataPath"])
            self.assertEqual(loaded.shape, (16, 16))

            # Switch to multi-pulse Jungfrau: 6 trains × 2 pulses = 12 frames.
            res_jf = session.handle(
                {
                    "op": "get_frame",
                    "source": "HED_IA1_JF500K1/DET/JNGFR01:daqOutput::data.adc",
                    "frame": 3,
                }
            )
            self.assertTrue(res_jf["ok"])
            self.assertEqual(res_jf["frames"], 12)
            self.assertEqual(res_jf["euxfel"]["trainId"], 1001)
            self.assertEqual(res_jf["euxfel"]["pulseIndex"], 1)
            self.assertAlmostEqual(float(np.load(res_jf["dataPath"])[0, 0]), 13.0)

            # Enable HED pulse-picker filter + train mean -> only 2 shot trains (1002, 1004).
            res_pp = session.handle(
                {
                    "op": "configure",
                    "pulseMode": "mean",
                    "pulsePicker": {"enabled": True, "offset": 0, "window": 0},
                }
            )
            self.assertTrue(res_pp["ok"])
            self.assertEqual(res_pp["frames"], 2)
            self.assertEqual(res_pp["euxfel"]["trainId"], 1002)
            self.assertEqual(res_pp["euxfel"]["shotIndex"], 1)
            self.assertEqual(res_pp["euxfel"]["totalShots"], 2)
            # Mean of pulses (21.0 and 23.0) == 22.0
            self.assertAlmostEqual(float(np.load(res_pp["dataPath"])[0, 0]), 22.0)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_euxfel_environment_gate_and_run_dir_ready(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            orig_root = ew._EUXFEL_EXP_ROOT
            orig_env = os.environ.get("DIOPTAS_EUXFEL_ENABLE")
            try:
                ew._EUXFEL_EXP_ROOT = root / "missing_gpfs"
                os.environ.pop("DIOPTAS_EUXFEL_ENABLE", None)
                self.assertFalse(ew._is_euxfel_environment())

                os.environ["DIOPTAS_EUXFEL_ENABLE"] = "1"
                self.assertTrue(ew._is_euxfel_environment())

                os.environ.pop("DIOPTAS_EUXFEL_ENABLE", None)
                ew._EUXFEL_EXP_ROOT.mkdir()
                self.assertTrue(ew._is_euxfel_environment())
            finally:
                ew._EUXFEL_EXP_ROOT = orig_root
                if orig_env is None:
                    os.environ.pop("DIOPTAS_EUXFEL_ENABLE", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_ENABLE"] = orig_env

            run_dir = root / "r0005"
            run_dir.mkdir()
            self.assertFalse(ew._run_dir_ready(run_dir, settle_seconds=0))
            empty_h5 = run_dir / "RAW-R0005-DET01-S00000.h5"
            empty_h5.write_bytes(b"")
            self.assertFalse(ew._run_dir_ready(run_dir, settle_seconds=0))
            empty_h5.write_bytes(b"HDF5-data")
            self.assertTrue(ew._run_dir_ready(run_dir, settle_seconds=0))
            # Just-written file should not satisfy a long settle window.
            self.assertFalse(ew._run_dir_ready(run_dir, settle_seconds=60.0))

    def test_open_latest_poll_unchanged_pending_and_ready(self) -> None:
        orig_ed = ew.extra_data
        with tempfile.TemporaryDirectory() as tmp:
            proc_dir = Path(tmp) / "proc"
            r1 = proc_dir / "r0001"
            r1.mkdir(parents=True)
            (r1 / "CORR-R0001-DET01-S00000.h5").write_bytes(b"data1")

            tids = [1000, 1001]
            varex = np.ones((2, 16, 16), dtype=np.float32)
            fake_run = _FakeRun(
                instrument={
                    "HED_XTD6_VAREX/DET/1:daqOutput": {
                        "image.data": _FakeKeyData(tids, varex, (16, 16))
                    }
                },
                control={},
            )
            fake_ed = types.SimpleNamespace(
                __version__="1.0.0-test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                RunDirectory=lambda path: fake_run,
                open_run=lambda proposal, run, data="proc": fake_run,
            )
            ew.extra_data = fake_ed
            session = ew.EuxfelSession()
            try:
                res = session.handle({"op": "open_run", "path": str(r1)})
                self.assertTrue(res["ok"])
                self.assertEqual(session.run_number, 1)

                # Poll with no newer run -> unchanged.
                p1 = session.handle({"op": "open_latest", "onlyIfNewer": True})
                self.assertTrue(p1["ok"])
                self.assertTrue(p1.get("unchanged"))
                self.assertEqual(p1.get("latestRun"), 1)

                # Create r0002 with no .h5 yet -> pending, stays on r0001.
                r2 = proc_dir / "r0002"
                r2.mkdir()
                p2 = session.handle(
                    {"op": "open_latest", "onlyIfNewer": True, "settleSeconds": 0}
                )
                self.assertTrue(p2["ok"])
                self.assertTrue(p2.get("unchanged"))
                self.assertEqual(p2.get("pendingRun"), 2)
                self.assertEqual(session.run_number, 1)

                # Write .h5 file -> ready, switches to r0002.
                (r2 / "CORR-R0002-DET01-S00000.h5").write_bytes(b"data2")
                p3 = session.handle(
                    {"op": "open_latest", "onlyIfNewer": True, "settleSeconds": 0}
                )
                self.assertTrue(p3["ok"])
                self.assertFalse(p3.get("unchanged", False))
                self.assertEqual(session.run_number, 2)

                # Explicit jump-to-latest while already on r0002 -> unchanged.
                p_same = session.handle({"op": "open_latest", "onlyIfNewer": False})
                self.assertTrue(p_same["ok"])
                self.assertTrue(p_same.get("unchanged"))

                # Step back to r0001: auto-poll respects watermark (2) and does not yank back.
                step_back = session.handle({"op": "step_run", "direction": -1})
                self.assertTrue(step_back["ok"])
                self.assertEqual(session.run_number, 1)
                p_stay = session.handle(
                    {"op": "open_latest", "onlyIfNewer": True, "settleSeconds": 0}
                )
                self.assertTrue(p_stay["ok"])
                self.assertTrue(p_stay.get("unchanged"))
                self.assertEqual(session.run_number, 1)

                # Explicit jump-to-latest DOES jump forward from r0001 to r0002.
                p_jump = session.handle({"op": "open_latest", "onlyIfNewer": False})
                self.assertTrue(p_jump["ok"])
                self.assertFalse(p_jump.get("unchanged", False))
                self.assertEqual(session.run_number, 2)

                # Failing r0003 rolls back cleanly to r0002 and backs off after 3 tries.
                r3 = proc_dir / "r0003"
                r3.mkdir()
                (r3 / "CORR-R0003-DET01-S00000.h5").write_bytes(b"bad")
                calls = {"r3": 0}

                def flaky_open(path: str):
                    if "r0003" in path:
                        calls["r3"] += 1
                        raise RuntimeError("corrupt h5")
                    return fake_run

                fake_ed.RunDirectory = flaky_open
                for _ in range(5):
                    p_fail = session.handle(
                        {"op": "open_latest", "onlyIfNewer": True, "settleSeconds": 0}
                    )
                    self.assertTrue(p_fail["ok"])
                    self.assertTrue(p_fail.get("unchanged"))
                    self.assertEqual(p_fail.get("pendingRun"), 3)
                    self.assertIn("corrupt h5", p_fail.get("pendingError", ""))
                    self.assertEqual(session.run_number, 2)
                self.assertEqual(calls["r3"], 3)
            finally:
                session.cleanup()
                ew.extra_data = orig_ed

    def test_detector_classification_filters_gain_mask_and_zero_frames(self) -> None:
        tids = [1000, 1001, 1002]
        varex = np.ones((3, 32, 32), dtype=np.uint16)
        visar = np.ones((3, 32, 32), dtype=np.uint16)
        jf_active = np.ones((3, 1, 32, 64), dtype=np.float32)
        jf_gain = np.ones((3, 1, 32, 64), dtype=np.uint8)
        jf_mask = np.zeros((3, 1, 32, 64), dtype=np.uint32)
        jf_empty = np.zeros((0, 1, 32, 64), dtype=np.uint16)

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VISAR/CAM/ARM_1_INTERF:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, visar, (32, 32)),
                },
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, varex, (32, 32)),
                },
                "HED_IA1_JF500K1/DET/JNGFR01:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf_active, (1, 32, 64)),
                    "data.gain": _FakeKeyData(tids, jf_gain, (1, 32, 64)),
                    "data.mask": _FakeKeyData(tids, jf_mask, (1, 32, 64)),
                },
                "HED_IA1_JF500K2/DET/JNGFR02:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf_empty, (1, 32, 64)),
                },
            },
            control={},
        )
        # Attach dtype to fake keydata so calibrated detection is exercised.
        fake_run["HED_IA1_JF500K1/DET/JNGFR01:daqOutput", "data.adc"].dtype = np.float32
        fake_run["HED_EXP_VAREX/CAM/1:daqOutput", "data.image.pixels"].dtype = np.uint16

        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            insp = session.handle(
                {"op": "inspect_run", "proposal": 11658, "run": 51, "data": "all"}
            )
            self.assertTrue(insp["ok"])
            datasets = [s["dataset"] for s in insp["sources"]]
            # Varex and active JF500K1 come before VISAR; gain, mask, and 0-frame JF500K2 excluded.
            self.assertEqual(len(datasets), 3)
            self.assertEqual(insp["sources"][0]["detector"], "varex")
            self.assertEqual(insp["sources"][0]["label"], "Varex 1")
            self.assertEqual(insp["sources"][1]["detector"], "jungfrau")
            self.assertEqual(insp["sources"][1]["label"], "Jungfrau JF500K1 (JNGFR01)")
            self.assertTrue(insp["sources"][1]["calibrated"])
            self.assertEqual(insp["sources"][2]["category"], "other")
            self.assertFalse(any("gain" in d or "mask" in d for d in datasets))

            # Empty JF500K2 is reported in emptySources rather than active sources.
            self.assertEqual(len(insp["emptySources"]), 1)
            self.assertEqual(
                insp["emptySources"][0]["label"], "Jungfrau JF500K2 (JNGFR02)"
            )
            self.assertEqual(insp["emptySources"][0]["frames"], 0)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_list_proposal_runs_all_merges_raw_and_proc_detector_tags(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0001").mkdir(parents=True)
            (prop_dir / "raw" / "r0001" / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"v")
            (prop_dir / "raw" / "r0002").mkdir(parents=True)
            (prop_dir / "raw" / "r0002" / "RAW-R0002-VAREX01-S00000.h5").write_bytes(b"v")
            (prop_dir / "raw" / "r0002" / "RAW-R0002-JNGFR01-S00000.h5").write_bytes(b"j1")
            (prop_dir / "raw" / "r0002" / "RAW-R0002-JNGFR02-S00000.h5").write_bytes(b"j2")
            (prop_dir / "proc" / "r0002").mkdir(parents=True)
            (prop_dir / "proc" / "r0002" / "CORR-R0002-JNGFR01-S00000.h5").write_bytes(b"c1")

            runs_all = ew._list_proposal_runs(prop_dir, "all")
            self.assertEqual([r["run"] for r in runs_all], [1, 2])
            self.assertTrue(runs_all[0]["hasRaw"])
            self.assertFalse(runs_all[0]["hasProc"])
            self.assertTrue(runs_all[0]["hasVarex"])
            self.assertFalse(runs_all[0]["hasJungfrau"])

            self.assertTrue(runs_all[1]["hasRaw"])
            self.assertTrue(runs_all[1]["hasProc"])
            self.assertTrue(runs_all[1]["hasVarex"])
            self.assertTrue(runs_all[1]["hasJungfrau"])
            self.assertTrue(runs_all[1]["jungfrauCalibrated"])
            self.assertEqual(runs_all[1]["jungfrauCount"], 2)
            self.assertEqual(runs_all[1]["detectors"], ["Varex", "Jungfrau ×2 (proc)"])

            runs_proc = ew._list_proposal_runs(prop_dir, "proc")
            self.assertEqual([r["run"] for r in runs_proc], [2])

    def test_auto_dark_averages_preshot_frames_and_preserves_current_frame(self) -> None:
        # 12 trains: trains 0..7 are dark (pedestal 26000), trains 8..11 have shot signal (+500).
        tids = list(range(2000, 2012))
        frames = np.full((12, 16, 16), 26000, dtype=np.uint16)
        frames[8:] = 26500
        # PPU rotor transitions at idx 8 (tid 2008).
        ppu_vals = [150.0] * 8 + [180.0] * 4

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames, (16, 16)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )

        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            res = session.handle(
                {"op": "open_run", "proposal": 7316, "run": 500, "data": "all"}
            )
            self.assertTrue(res["ok"])
            self.assertEqual(
                res["euxfel"]["pulsePicker"]["channel"],
                "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
            )

            # Jump to shot frame idx=8 (tid 2008) before enabling auto dark.
            shot = session.handle({"op": "get_frame", "frame": 8})
            self.assertEqual(shot["euxfel"]["trainId"], 2008)
            self.assertAlmostEqual(float(np.load(shot["dataPath"])[0, 0]), 26500.0)

            # Enable auto dark (avg 5 pre-shot frames) -> stays on frame 8 and subtracts 26000!
            sub = session.handle(
                {"op": "configure", "autoDark": {"enabled": True, "frames": 5}}
            )
            self.assertTrue(sub["ok"])
            self.assertEqual(sub["frame"], 8)
            self.assertEqual(sub["euxfel"]["trainId"], 2008)
            self.assertTrue(sub["euxfel"]["autoDark"]["enabled"])
            self.assertEqual(sub["euxfel"]["autoDark"]["usedFrames"], 5)
            self.assertEqual(sub["euxfel"]["autoDark"]["basis"], "pre-shot")
            arr = np.load(sub["dataPath"])
            self.assertEqual(arr.dtype, np.float32)
            self.assertAlmostEqual(float(arr[0, 0]), 500.0, places=3)

            copy = {"op": "configure", "copyAutoDark": True, "proposal": 7316,
                    "run": 500, "source": sub["selectedSource"], "frame": 8}
            copied = session.handle(copy)
            self.assertTrue(copied["ok"], copied)
            self.assertIn("r0500", copied["darkReference"]["label"])
            self.assertAlmostEqual(float(np.load(copied["darkReference"]["path"])[0, 0]), 26000.)
            self.assertFalse(session.handle({**copy, "run": 501})["ok"])
            self.assertEqual(session.current_frame, 8)

            # Checking dark frame idx=0 gives 0.0 (not uint16 underflow!).
            dark_check = session.handle({"op": "get_frame", "frame": 0})
            self.assertAlmostEqual(float(np.load(dark_check["dataPath"])[0, 0]), 0.0, places=3)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_shot_check_snaps_lagged_shot_and_skips_closing_edge(self) -> None:
        # Trains 0..5 dark, PPU opens at idx=6 (tid 3006) but detector sees beam at idx=7..9,
        # then PPU closes at idx=10 (tid 3010) and trains 10..12 are dark again.
        rng = np.random.default_rng(42)
        tids = list(range(3000, 3013))
        frames = 26000.0 + rng.normal(0, 10.0, size=(13, 32, 32))
        frames[7:10] += 500.0  # signal lagged +1 from PPU open at idx 6, ends before close at idx 10
        ppu_vals = [150.0] * 6 + [180.0] * 4 + [210.0] * 3

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames.astype(np.float32), (32, 32)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            res = session.handle(
                {"op": "open_run", "proposal": 7316, "run": 505, "data": "all"}
            )
            self.assertTrue(res["ok"])
            res_pp = session.handle(
                {"op": "configure", "pulsePicker": {"enabled": True, "check": True}}
            )
            self.assertTrue(res_pp["ok"])
            # Closing edge at tid 3010 skipped; opening shot snapped +1 from 3006 -> 3007!
            self.assertEqual(res_pp["frames"], 1)
            self.assertEqual(res_pp["euxfel"]["trainId"], 3007)
            self.assertTrue(res_pp["euxfel"]["shotCheck"]["verified"])
            self.assertEqual(res_pp["euxfel"]["shotCheck"]["shift"], 1)
            self.assertGreater(res_pp["euxfel"]["shotCheck"]["snr"], 5.0)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_open_run_honors_requested_detector_preference(self) -> None:
        tids = [4000, 4001]
        varex = np.ones((2, 32, 32), dtype=np.uint16)
        jf = np.ones((2, 1, 32, 64), dtype=np.float32) * 5.0
        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, varex, (32, 32)),
                },
                "HED_IA1_JF500K3/DET/JNGFR03:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf, (1, 32, 64)),
                },
                "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf, (1, 32, 64)),
                },
            },
            control={},
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            # Requesting detector="jungfrau" opens Jungfrau even though Varex ranks first.
            r_jf = session.handle(
                {"op": "open_run", "proposal": 7316, "run": 500, "data": "all", "detector": "jungfrau"}
            )
            self.assertTrue(r_jf["ok"])
            self.assertIn("JNGFR03", r_jf["selectedSource"])
            # Duplicate CORR/DET labels are disambiguated.
            labels = [s["label"] for s in r_jf["euxfel"]["sources"]]
            self.assertEqual(len(labels), len(set(labels)))

            # Requesting detector="varex" switches back to Varex even if Jungfrau was previously selected.
            r_vx = session.handle(
                {"op": "open_run", "proposal": 7316, "run": 500, "data": "all", "detector": "varex"}
            )
            self.assertTrue(r_vx["ok"])
            self.assertIn("VAREX", r_vx["selectedSource"])
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_shot_check_expands_open_shutter_detects_weak_dac_and_bragg_spots(self) -> None:
        rng = np.random.default_rng(7)
        # 20 trains: 0..4 dark, PPU opens at idx=5, stays open 5..14 (10 trains) with weak +12 signal,
        # closes at idx=15, trains 15..19 dark.
        tids = list(range(5000, 5020))
        frames = 26000.0 + rng.normal(0, 50.0, size=(20, 64, 64))
        frames[6:15] += 12.0  # lagged +1, weak diffuse DAC scattering (+12 on std=50 noise!)
        ppu_vals = [150.0] * 5 + [180.0] * 10 + [210.0] * 5

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames.astype(np.float32), (64, 64)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            insp = session.handle({"op": "inspect_run", "proposal": 7316, "run": 520, "data": "all"})
            self.assertTrue(insp["ok"])
            self.assertEqual(insp["ppEdges"], 2)
            self.assertTrue(insp["hasShots"])
            self.assertEqual(insp["firstShotFrame"], 5)

            res = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 520,
                    "data": "all",
                    "pulsePicker": {"enabled": True, "check": True},
                }
            )
            self.assertTrue(res["ok"])
            # Opening snapped +1 (5006) and expanded through 5014 (9 exposed frames, skipping darks).
            self.assertEqual(res["frames"], 9)
            self.assertEqual(res["euxfel"]["trainId"], 5006)
            self.assertTrue(res["euxfel"]["shotCheck"]["verified"])
            self.assertEqual(res["euxfel"]["shotCheck"]["shift"], 1)
            self.assertEqual(res["euxfel"]["shotCheck"]["spanFrames"], 9)
            self.assertFalse(res["euxfel"]["pulsePickerNoShots"])
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_dark_run_with_shots_only_falls_back_cleanly(self) -> None:
        tids = list(range(6000, 6008))
        frames = np.full((8, 16, 16), 26000, dtype=np.uint16)
        ppu_vals = [90.0] * 8  # No PPU transitions (dark run)

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames, (16, 16)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            res = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 528,
                    "data": "all",
                    "pulsePicker": {"enabled": True, "check": True},
                }
            )
            self.assertTrue(res["ok"])
            self.assertEqual(res["frames"], 8)
            self.assertTrue(res["euxfel"]["pulsePickerNoShots"])
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_shot_check_bounds_hdf5_reads_on_many_edge_runs(self) -> None:
        # 200 trains with 20 open/close cycles (40 PPU edges), 1-train lag (+1), 5-train open spans.
        rng = np.random.default_rng(123)
        n_trains = 220
        tids = list(range(7000, 7000 + n_trains))
        frames = 26000.0 + rng.normal(0, 10.0, size=(n_trains, 32, 32))
        ppu_vals = [0.0] * n_trains
        angle = 0.0
        for s in range(20):
            open_i = 10 + s * 10
            close_i = open_i + 5
            angle += 30.0
            for j in range(open_i, close_i):
                ppu_vals[j] = angle
            angle += 30.0
            for j in range(close_i, n_trains if s == 19 else min(n_trains, open_i + 10)):
                ppu_vals[j] = angle
            # Signal lagged +1 during open window.
            frames[open_i + 1 : close_i] += 200.0

        read_counts: list[int] = []

        class _CountingKeyData(_FakeKeyData):
            def select_trains(self, selector):
                read_counts.append(len(selector))
                return super().select_trains(selector)

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _CountingKeyData(tids, frames.astype(np.float32), (32, 32)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            res = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 314,
                    "data": "all",
                    "pulsePicker": {"enabled": True, "check": True},
                }
            )
            self.assertTrue(res["ok"])
            # All 20 open intervals kept, 20 closing edges skipped; each has 4 frames (open+1..close-1).
            self.assertEqual(res["euxfel"]["totalShots"], 20)
            self.assertEqual(res["frames"], 80)
            self.assertEqual(res["euxfel"]["trainId"], 7011)  # open_i=10, snapped +1 -> 11
            self.assertIsNone(res["euxfel"]["prevShotFrame"])
            self.assertEqual(res["euxfel"]["nextShotFrame"], 4)
            # Bounded probe: shot check read <= 18 frames (NOT 40*5=200!) and frame 0 came from cache!
            self.assertEqual(len(read_counts), 1)
            self.assertLessEqual(read_counts[0], 18)

            # Stepping to shot 2 via nextShotFrame lands on shot 2 with prevShotFrame=0, nextShotFrame=8.
            shot2 = session.handle({"op": "get_frame", "frame": 4})
            self.assertTrue(shot2["ok"])
            self.assertEqual(shot2["euxfel"]["shotIndex"], 2)
            self.assertEqual(shot2["euxfel"]["prevShotFrame"], 0)
            self.assertEqual(shot2["euxfel"]["nextShotFrame"], 8)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_detector_lock_prevents_auto_switch_and_preserves_current_run(self) -> None:
        tids = [8000, 8001]
        varex = np.ones((2, 16, 16), dtype=np.uint16) * 100
        jf = np.ones((2, 1, 16, 32), dtype=np.float32) * 5.0

        run_with_varex = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, varex, (16, 16)),
                },
                "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf, (1, 16, 32)),
                },
            },
            control={},
        )
        run_without_varex = _FakeRun(
            instrument={
                "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf, (1, 16, 32)),
                },
            },
            control={},
        )

        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": (
                run_with_varex if run == 10 else run_without_varex
            ),
            RunDirectory=lambda path: run_with_varex,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            r10 = session.handle(
                {"op": "open_run", "proposal": 7316, "run": 10, "data": "all", "detector": "varex"}
            )
            self.assertTrue(r10["ok"])
            self.assertTrue(r10["euxfel"]["detectorLock"])
            self.assertEqual(r10["euxfel"]["lockedLabel"], "Varex 1")
            self.assertIn("VAREX", r10["selectedSource"])

            # Opening run 11 (which has no Varex) must NOT auto-switch to Jungfrau,
            # and must keep run 10 intact!
            r11 = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 11,
                    "data": "all",
                    "source": r10["selectedSource"],
                }
            )
            self.assertFalse(r11["ok"])
            self.assertIn("Varex 1", r11["error"])
            self.assertEqual(session.run_number, 10)
            self.assertIn("VAREX", session.selected_source)

            # Unlocking detector allows auto-switching to Jungfrau on run 11.
            unlocked = session.handle({"op": "configure", "detectorLock": False})
            self.assertTrue(unlocked["ok"])
            self.assertFalse(unlocked["euxfel"]["detectorLock"])

            r11_unlocked = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 11,
                    "data": "all",
                    "source": r10["selectedSource"],
                }
            )
            self.assertTrue(r11_unlocked["ok"])
            self.assertEqual(session.run_number, 11)
            self.assertIn("JNGFR03", r11_unlocked["selectedSource"])
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_root_jail_blocks_paths_and_proposals_outside_root(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            allowed = base / "allowed"
            outside = base / "outside" / "raw" / "r0001"
            allowed.mkdir(parents=True)
            outside.mkdir(parents=True)

            orig_ed = ew.extra_data
            fake_ed = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=lambda proposal, run, data="all": None,
                RunDirectory=lambda path: None,
            )
            ew.extra_data = fake_ed
            session = ew.EuxfelSession()
            try:
                insp = session.handle(
                    {"op": "inspect_run", "path": str(outside), "root": str(allowed)}
                )
                self.assertFalse(insp["ok"])
                self.assertTrue(insp.get("forbidden"))

                opn = session.handle(
                    {"op": "open_run", "path": str(outside), "root": str(allowed)}
                )
                self.assertFalse(opn["ok"])
                self.assertTrue(opn.get("forbidden"))

                runs = session.handle(
                    {"op": "list_runs", "proposal": 999999, "data": "all", "root": str(allowed)}
                )
                self.assertFalse(runs["ok"])
                self.assertTrue(runs.get("forbidden"))
            finally:
                session.cleanup()
                ew.extra_data = orig_ed

    def test_saved_train_matching_is_bounded_even_for_matching_shot_numbers(self):
        session = ew.EuxfelSession()
        session.frame_entries = [(100, None, 1, 1), (200, None, 1, 2)]
        session.selected_source = "JF1"
        for target in ("VAREX", "JF2"):
            for delta in (-42, -3, -2, 0, 2, 3, 42):
                matched = session._find_frame_for_train(100 + delta, 2, 1, target_source=target)
                expected = 0 if delta == 0 or (target == "VAREX" and abs(delta) <= 2) else None
                self.assertEqual(matched, expected)
        session.selected_source = "VAREX"
        self.assertEqual(session._find_frame_for_train(198, 1, 0, target_source="JF"), 1)

    def test_auto_dark_scales_for_train_sum_and_never_subtracts_shot_frames(self) -> None:
        # 6 trains × 2 pulses: trains 0..3 dark (100/pulse), trains 4..5 shot (110/pulse -> sum=220).
        tids = list(range(9000, 9006))
        jf = np.full((6, 2, 16, 16), 100.0, dtype=np.float32)
        jf[4:] = 110.0
        ppu_vals = [10.0, 10.0, 10.0, 10.0, 20.0, 20.0]

        fake_run = _FakeRun(
            instrument={
                "HED_IA1_JF500K1/DET/JNGFR01:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf, (2, 16, 16)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            r = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 600,
                    "data": "all",
                    "pulseMode": "sum",
                    "autoDark": {"enabled": True, "frames": 4},
                    "frame": 4,
                }
            )
            self.assertTrue(r["ok"])
            self.assertEqual(r["euxfel"]["autoDark"]["usedFrames"], 4)
            # Sum of 2 pulses (220) - 2 * dark (200) == 20.0!
            self.assertAlmostEqual(float(np.load(r["dataPath"])[0, 0]), 20.0, places=3)

            self.assertEqual(r["euxfel"]["darkScale"], 2)
            copied = session.handle({
                "op": "configure", "copyAutoDark": True, "proposal": 7316,
                "run": 600, "frame": 4, "source": r["selectedSource"],
            })
            self.assertTrue(copied["ok"])
            np.testing.assert_array_equal(np.load(copied["darkReference"]["path"]), 100.)
            mean = session.handle({"op": "configure", "pulseMode": "mean"})
            self.assertEqual(mean["euxfel"]["darkScale"], 1)

            # Also verify cached single-pulse plane is an owned copy (not a view into train block).
            step_r = session.handle({"op": "configure", "pulseMode": "step"})
            self.assertTrue(step_r["ok"])
            for cached_arr, _ in session._frame_cache.values():
                self.assertIsNone(cached_arr.base)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

        # Case 2: first shot occurs BEFORE detector's first train (cut == 0) -> no dark subtraction.
        ppu_tids = [8998, 8999, 9000, 9001]
        ppu_early = [10.0, 20.0, 20.0, 20.0]  # transition at 8999 <= source_tids[0]=9000
        det_tids = [9000, 9001]
        det_frames = np.full((2, 16, 16), 500.0, dtype=np.float32)
        run_no_preshot = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(det_tids, det_frames, (16, 16)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(ppu_tids, ppu_early, ()),
                }
            },
        )
        fake_ed.open_run = lambda proposal, run, data="all": run_no_preshot
        ew.extra_data = fake_ed
        session2 = ew.EuxfelSession()
        try:
            r2 = session2.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 601,
                    "data": "all",
                    "autoDark": {"enabled": True, "frames": 5},
                }
            )
            self.assertTrue(r2["ok"])
            self.assertEqual(r2["euxfel"]["autoDark"]["usedFrames"], 0)
            self.assertAlmostEqual(float(np.load(r2["dataPath"])[0, 0]), 500.0, places=3)
        finally:
            session2.cleanup()
            ew.extra_data = orig_ed

    def test_unprobed_shots_marked_inferred_and_gapped_shot_navigation(self) -> None:
        # 120 trains, 10 open/close cycles (20 edges); probed edges 0..1 verified, later inferred.
        rng = np.random.default_rng(99)
        n_trains = 120
        tids = list(range(10000, 10000 + n_trains))
        frames = 26000.0 + rng.normal(0, 10.0, size=(n_trains, 32, 32))
        ppu_vals = [0.0] * n_trains
        angle = 0.0
        for s in range(10):
            open_i = 10 + s * 10
            close_i = open_i + 5
            angle += 30.0
            for j in range(open_i, close_i):
                ppu_vals[j] = angle
            angle += 30.0
            for j in range(close_i, n_trains if s == 9 else min(n_trains, open_i + 10)):
                ppu_vals[j] = angle
            frames[open_i + 1 : close_i] += 200.0

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames.astype(np.float32), (32, 32)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            r = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 602,
                    "data": "all",
                    "pulsePicker": {"enabled": True, "check": True},
                }
            )
            self.assertTrue(r["ok"])
            # Shot 1 (probed edge 0) is verified with measured SNR.
            self.assertTrue(r["euxfel"]["shotCheck"]["verified"])
            self.assertFalse(r["euxfel"]["shotCheck"]["inferred"])
            self.assertIsNotNone(r["euxfel"]["shotCheck"]["snr"])

            # Shot 2 (edge 2, unprobed) must be inferred=True, verified=False, snr=None!
            s2 = session.handle({"op": "get_frame", "frame": r["euxfel"]["nextShotFrame"]})
            self.assertTrue(s2["ok"])
            self.assertFalse(s2["euxfel"]["shotCheck"]["verified"])
            self.assertTrue(s2["euxfel"]["shotCheck"]["inferred"])
            self.assertIsNone(s2["euxfel"]["shotCheck"]["snr"])

            # Gapped shot numbers (e.g. shot 1 then shot 3) still navigate smoothly.
            session.frame_entries = [
                (tids[11], 0, 1, 1),
                (tids[12], 0, 1, 1),
                (tids[31], 0, 1, 3),
                (tids[32], 0, 1, 3),
            ]
            session.total_shots = 3
            g1 = session._read_frame(0)
            self.assertEqual(g1["euxfel"]["nextShotFrame"], 2)
            self.assertIsNone(g1["euxfel"]["prevShotFrame"])
            g3 = session._read_frame(2)
            self.assertEqual(g3["euxfel"]["prevShotFrame"], 0)
            self.assertIsNone(g3["euxfel"]["nextShotFrame"])
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_non_numeric_pp_transitions_and_atomic_open_rollback_and_proc_only(self) -> None:
        # String/non-numeric PPU values do not raise.
        self.assertEqual(
            ew.detect_pulse_picker_transitions([1, 2, 3, 4], ["CLOSED", "CLOSED", "OPEN", "OPEN"]),
            [(3, 1)],
        )

        # Processed-only run under data="all" retries "proc" cleanly on FileNotFoundError.
        calls: list[str] = []
        tids = [11000, 11001]
        arr = np.ones((2, 16, 16), dtype=np.float32)

        class _ClosableFile:
            def __init__(self) -> None:
                self.closed = False

            def close(self) -> None:
                self.closed = True

        f1 = _ClosableFile()
        good_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, arr, (16, 16)),
                }
            },
            control={},
        )
        good_run.files = [f1]

        class _BoomKeyData(_FakeKeyData):
            def select_trains(self, selector):
                raise RuntimeError("corrupt frame read")

        f2 = _ClosableFile()
        bad_read_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _BoomKeyData(tids, arr, (16, 16)),
                }
            },
            control={},
        )
        bad_read_run.files = [f2]

        def fake_open_run(proposal, run, data="all"):
            calls.append(f"{run}:{data}")
            if run == 20:
                if data == "all":
                    raise FileNotFoundError("no raw dir")
                return good_run
            return bad_read_run

        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=fake_open_run,
            RunDirectory=lambda path: good_run,
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            r20 = session.handle({"op": "open_run", "proposal": 7316, "run": 20, "data": "all"})
            self.assertTrue(r20["ok"])
            self.assertIn("20:all", calls)
            self.assertIn("20:proc", calls)
            self.assertEqual(session.latest_seen_run, 20)

            # Opening run 21 whose _read_frame fails must roll back completely:
            # old_run stays open (f1.closed == False), new run closed (f2.closed == True),
            # run_number and latest_seen_run remain 20!
            with self.assertRaises(RuntimeError):
                session.handle({"op": "open_run", "proposal": 7316, "run": 21, "data": "all"})
            self.assertFalse(f1.closed)
            self.assertTrue(f2.closed)
            self.assertEqual(session.run_number, 20)
            self.assertEqual(session.latest_seen_run, 20)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed
            self.assertTrue(f1.closed)

    def test_multi_configuration_per_config_detector_sync_across_runs_and_shots(self) -> None:
        # Run 500: Varex (16x16, raw uint16 pedestal 1000 + shot) + Jungfrau (16x32, proc float32).
        tids_500 = list(range(12000, 12008))
        varex_500 = np.full((8, 16, 16), 1000, dtype=np.uint16)
        varex_500[4] = 1200
        varex_500[6] = 1400
        jf_500 = np.zeros((8, 1, 16, 32), dtype=np.float32)
        for i in range(8):
            jf_500[i] = float(500 + i)
        pp_500 = [10.0, 10.0, 10.0, 10.0, 20.0, 20.0, 30.0, 30.0]

        # Run 520: Both Varex and Jungfrau with distinct values + 2 shots (idx 4, idx 6).
        tids_520 = list(range(13000, 13008))
        varex_520 = np.full((8, 16, 16), 2000, dtype=np.uint16)
        varex_520[4] = 2500
        varex_520[6] = 2900
        jf_520 = np.zeros((8, 1, 16, 32), dtype=np.float32)
        for i in range(8):
            jf_520[i] = float(520 + i)
        pp_520 = [10.0, 10.0, 10.0, 10.0, 20.0, 20.0, 30.0, 30.0]

        # Run 525: ONLY Varex (no Jungfrau!).
        tids_525 = list(range(14000, 14004))
        varex_525 = np.full((4, 16, 16), 3000, dtype=np.uint16)
        pp_525 = [10.0, 10.0, 20.0, 20.0]

        def _make_run(tids, vx, jf, pp):
            instr = {
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, vx, (16, 16)),
                }
            }
            instr["HED_EXP_VAREX/CAM/1:daqOutput"]["data.image.pixels"].dtype = np.uint16
            if jf is not None:
                instr["HED_IA1_JF500K3/CORR/JNGFR03:daqOutput"] = {
                    "data.adc": _FakeKeyData(tids, jf, (1, 16, 32)),
                }
                instr["HED_IA1_JF500K3/CORR/JNGFR03:daqOutput"]["data.adc"].dtype = np.float32
            return _FakeRun(
                instrument=instr,
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "rotor.targetPosition.value": _FakeKeyData(tids, pp, ()),
                    }
                },
            )

        runs = {
            500: _make_run(tids_500, varex_500, jf_500, pp_500),
            520: _make_run(tids_520, varex_520, jf_520, pp_520),
            525: _make_run(tids_525, varex_525, None, pp_525),
        }
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": runs[run],
            RunDirectory=lambda path: runs[500],
        )
        ew.extra_data = fake_ed
        session = ew.EuxfelSession()
        try:
            # 1. Config 0 opens run 500 on Varex 1 with Shots + Auto Dark ON.
            r0 = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 500,
                    "data": "all",
                    "detector": "varex",
                    "pulsePicker": {"enabled": True, "check": False},
                    "autoDark": {"enabled": True, "frames": 2},
                }
            )
            self.assertTrue(r0["ok"])
            self.assertIn("VAREX", r0["selectedSource"])
            self.assertTrue(r0["euxfel"]["autoDark"]["enabled"])
            self.assertEqual(r0["euxfel"]["trainId"], 12004)
            self.assertAlmostEqual(float(np.load(r0["dataPath"])[0, 0]), 200.0, places=2)

            # 2. Add Config 1 and switch Config 1 to calibrated Jungfrau (proc).
            session.handle({"op": "sync_config", "action": "add", "fromIndex": 0, "newIndex": 1})
            r1 = session.handle(
                {
                    "op": "get_frame",
                    "source": "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc",
                    "frame": 0,
                }
            )
            self.assertTrue(r1["ok"])
            self.assertIn("JNGFR03", r1["selectedSource"])
            # Auto dark automatically disabled when switching from raw Varex to calibrated proc Jungfrau.
            self.assertFalse(r1["euxfel"]["autoDark"]["enabled"])
            self.assertEqual(np.load(r1["dataPath"]).shape, (16, 32))
            self.assertAlmostEqual(float(np.load(r1["dataPath"])[0, 0]), 504.0, places=2)

            # 3. Switch back to Config 0 (Varex) and open Run 520:
            # BOTH Config 0 (Varex) AND Config 1 (Jungfrau) update to Run 520 with their own detectors!
            session.handle({"op": "sync_config", "action": "select", "index": 0})
            r520 = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 520,
                    "data": "all",
                    "source": r0["selectedSource"],
                }
            )
            self.assertTrue(r520["ok"])
            self.assertIn("VAREX", r520["selectedSource"])
            self.assertEqual(r520["euxfel"]["trainId"], 13004)
            self.assertAlmostEqual(float(np.load(r520["dataPath"])[0, 0]), 500.0, places=2)
            # Companion frame for Config 1 must be Jungfrau at the EXACT SAME trainId (13004)!
            companions = r520.get("companionFrames", [])
            self.assertEqual(len(companions), 1)
            c1 = companions[0]
            self.assertEqual(c1["configIndex"], 1)
            self.assertIn("JNGFR03", c1["selectedSource"])
            self.assertEqual(c1["euxfel"]["trainId"], 13004)
            # Both .npy files must coexist on disk!
            self.assertTrue(Path(r520["dataPath"]).is_file())
            self.assertTrue(Path(c1["dataPath"]).is_file())
            self.assertEqual(np.load(c1["dataPath"]).shape, (16, 32))
            self.assertAlmostEqual(float(np.load(c1["dataPath"])[0, 0]), 524.0, places=2)

            # 4. Stepping to Shot 2 (frame 1 -> trainId 13006) on Config 0 also syncs Config 1 to trainId 13006!
            shot2 = session.handle({"op": "get_frame", "frame": 1})
            self.assertTrue(shot2["ok"])
            self.assertEqual(shot2["euxfel"]["trainId"], 13006)
            self.assertAlmostEqual(float(np.load(shot2["dataPath"])[0, 0]), 900.0, places=2)
            c1_shot2 = shot2["companionFrames"][0]
            self.assertEqual(c1_shot2["configIndex"], 1)
            self.assertEqual(c1_shot2["euxfel"]["trainId"], 13006)
            self.assertAlmostEqual(float(np.load(c1_shot2["dataPath"])[0, 0]), 526.0, places=2)

            # 5. Opening Run 525 (Varex only, no Jungfrau): Config 0 updates cleanly,
            # Config 1 stays locked to Jungfrau (no auto-switch) and reports a warning!
            r525 = session.handle(
                {
                    "op": "open_run",
                    "proposal": 7316,
                    "run": 525,
                    "data": "all",
                    "source": r0["selectedSource"],
                }
            )
            self.assertTrue(r525["ok"])
            self.assertEqual(r525["euxfel"]["run"], 525)
            self.assertEqual(r525.get("companionFrames", []), [])
            self.assertEqual(len(r525.get("companionWarnings", [])), 1)
            self.assertIn("Config 2", r525["companionWarnings"][0])
            self.assertEqual(session.config_states[1]["run_number"], 520)
            self.assertIn("JNGFR03", session.config_states[1]["selected_source"])

            # 5b. Switching to Config 1 (kept on Run 520) and immediately away to Config 0
            # must NOT corrupt Config 1's saved run_number (520 -> 525), and stepping/configuring
            # on Config 1 reopens Run 520 cleanly without TypeError.
            session.handle({"op": "sync_config", "action": "select", "index": 1})
            self.assertEqual(session.frame_entries, [])
            session.handle({"op": "sync_config", "action": "select", "index": 0})
            self.assertEqual(session.config_states[1]["run_number"], 520)
            session.handle({"op": "sync_config", "action": "select", "index": 1})
            step_kept = session.handle({"op": "step_run", "direction": -1})
            self.assertIsInstance(step_kept, dict)
            # Reopen Run 520 on Config 1 via get_frame:
            r1_reopen = session.handle({"op": "get_frame", "frame": 1, "activeConfig": 1})
            self.assertTrue(r1_reopen["ok"])
            self.assertEqual(r1_reopen["euxfel"]["run"], 520)
            self.assertEqual(r1_reopen["euxfel"]["trainId"], 13006)
            self.assertIn("JNGFR03", r1_reopen["selectedSource"])

            # 5c. Switching to a cleared/local config and back must NOT leak detector state into it.
            session.handle({"op": "sync_config", "action": "clear_config", "index": 0})
            session.handle({"op": "sync_config", "action": "select", "index": 0})
            self.assertEqual(session.selected_source, "")
            session.handle({"op": "sync_config", "action": "select", "index": 1})
            self.assertNotIn(0, session.config_states)
            self.assertIn("JNGFR03", session.selected_source)

            # 6. Removing Config 0 shifts Config 1 down to index 0.
            session.handle({"op": "sync_config", "action": "remove", "removedIndex": 0, "newIndex": 0})
            self.assertEqual(session.active_config, 0)
            self.assertIn("JNGFR03", session.selected_source)
            self.assertEqual(list(session.config_states.keys()), [0])

            # 7. Opening a run with activeConfig=1 on a fresh session registers under Config 1, not 0.
            fresh = ew.EuxfelSession()
            try:
                rf = fresh.handle(
                    {
                        "op": "open_run",
                        "proposal": 7316,
                        "run": 500,
                        "data": "all",
                        "detector": "varex",
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(rf["ok"])
                self.assertEqual(fresh.active_config, 1)
                self.assertEqual(list(fresh.config_states.keys()), [1])
            finally:
                fresh.cleanup()
        finally:
            session.cleanup()
            ew.extra_data = orig_ed

    def test_average_run_chunks_shots_autodark_multipulse_and_navigation(self):
        # 12 trains (> _AVG_CHUNK_TRAINS = 8) to exercise chunked accumulation.
        tids_r1 = [2000 + i for i in range(12)]
        varex_r1 = np.zeros((12, 16, 16), dtype=np.float32)
        for i in range(12):
            varex_r1[i] = 100.0 + i * 10.0  # mean over all 12 = 155.0
        # Shots at idx 6 (val 160) and idx 9 (val 190) -> shot mean = 175.0
        # Pre-shot dark frames: idx 0..3 (mean of 100, 110, 120, 130 = 115.0)
        pp_r1 = [1, 1, 1, 1, 1, 1, 2, 2, 2, 3, 3, 3]

        # Multi-pulse 4D Jungfrau with one permanent NaN pixel (0, 0) and one transient NaN (0, 1).
        jf_r1 = np.zeros((12, 2, 16, 16), dtype=np.float32)
        for i in range(12):
            jf_r1[i, 0] = 20.0 + i * 2.0
            jf_r1[i, 1] = 24.0 + i * 2.0
        jf_r1[:, :, 0, 0] = np.nan
        jf_r1[0, 0, 0, 1] = np.nan  # transient NaN in 1 of 24 planes

        # Second run to test persistence across step_run.
        tids_r2 = [3000 + i for i in range(4)]
        varex_r2 = np.zeros((4, 16, 16), dtype=np.float32)
        for i in range(4):
            varex_r2[i] = 500.0 + i * 20.0  # mean = 530.0
        pp_r2 = [1, 1, 1, 1]

        run1 = _FakeRun(
            instrument={
                "HED_XTD6_VAREX/DET/1:daqOutput": {
                    "image.data": _FakeKeyData(tids_r1, varex_r1, (16, 16))
                },
                "HED_IA1_JF500K1/DET/JNGFR01:daqOutput": {
                    "data.adc": _FakeKeyData(tids_r1, jf_r1, (2, 16, 16))
                },
            },
            control={
                "HED_OPT_PP/MOTOR/PICKER": {
                    "actualPosition.value": _FakeKeyData(tids_r1, pp_r1, ())
                }
            },
        )
        run2 = _FakeRun(
            instrument={
                "HED_XTD6_VAREX/DET/1:daqOutput": {
                    "image.data": _FakeKeyData(tids_r2, varex_r2, (16, 16))
                },
            },
            control={
                "HED_OPT_PP/MOTOR/PICKER": {
                    "actualPosition.value": _FakeKeyData(tids_r2, pp_r2, ())
                }
            },
        )

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p009999"
            (prop_dir / "raw" / "r0001").mkdir(parents=True)
            (prop_dir / "raw" / "r0002").mkdir(parents=True)
            (prop_dir / "raw" / "r0001" / "RAW-R0001-VAREX1-S00000.h5").write_bytes(b"x")
            (prop_dir / "raw" / "r0002" / "RAW-R0002-VAREX1-S00000.h5").write_bytes(b"x")

            fake_ed = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=lambda proposal, run, data="all": run1 if int(run) == 1 else run2,
                RunDirectory=lambda path: run1 if "r0001" in str(path) else run2,
            )
            orig_ed = ew.extra_data
            orig_find = ew._find_proposal_dir
            ew.extra_data = fake_ed
            ew._find_proposal_dir = lambda prop: prop_dir
            session = ew.EuxfelSession()
            try:
                # 1. Open run 1 on Varex (frame 3) -> single frame value = 130.0.
                r0 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 1,
                        "data": "raw",
                        "detector": "varex",
                        "frame": 3,
                    }
                )
                self.assertTrue(r0["ok"])
                self.assertFalse(r0["euxfel"]["averageRun"])
                self.assertIsNone(r0["euxfel"]["averageFrames"])
                self.assertAlmostEqual(float(np.load(r0["dataPath"])[0, 0]), 130.0, places=3)

                # 2. Enable Average -> averages all 12 frames (mean = 155.0) and preserves frame=3.
                avg_all = session.handle({"op": "configure", "averageRun": True})
                self.assertTrue(avg_all["ok"])
                self.assertTrue(avg_all["euxfel"]["averageRun"])
                self.assertEqual(avg_all["euxfel"]["averageFrames"], 12)
                self.assertEqual(avg_all["euxfel"]["averageTrains"], 12)
                self.assertEqual(avg_all["frame"], 3)
                self.assertIn("Average (12 frames)", avg_all["fileInfo"])
                self.assertAlmostEqual(float(np.load(avg_all["dataPath"])[0, 0]), 155.0, places=3)

                # 3. Enable Auto Dark (4 pre-shot frames: 100, 110, 120, 130 -> mean 115.0).
                avg_dark = session.handle(
                    {"op": "configure", "autoDark": {"enabled": True, "frames": 4}}
                )
                self.assertTrue(avg_dark["ok"])
                self.assertFalse(avg_dark["euxfel"]["averageRun"])
                self.assertEqual(avg_dark["frame"], 3)
                self.assertTrue(avg_dark["euxfel"]["autoDark"]["enabled"])
                self.assertAlmostEqual(
                    float(np.load(avg_dark["dataPath"])[0, 0]), 130.0 - 115.0, places=3
                )

                # 4. Enable Shots (check=False so exact transitions idx 6 & 9 are selected).
                # Averaging switches Auto dark off but preserves its frame count.
                avg_shots = session.handle(
                    {
                        "op": "configure",
                        "averageRun": True,
                        "pulsePicker": {"enabled": True, "check": False},
                    }
                )
                self.assertTrue(avg_shots["ok"])
                self.assertTrue(avg_shots["euxfel"]["averageRun"])
                self.assertFalse(avg_shots["euxfel"]["autoDark"]["enabled"])
                self.assertEqual(avg_shots["euxfel"]["autoDark"]["frames"], 4)
                self.assertEqual(avg_shots["euxfel"]["autoDark"]["usedFrames"], 0)
                self.assertNotIn("Dark", avg_shots["fileInfo"])
                self.assertEqual(avg_shots["euxfel"]["averageFrames"], 2)
                self.assertIn("Average (2 shots)", avg_shots["fileInfo"])
                self.assertAlmostEqual(
                    float(np.load(avg_shots["dataPath"])[0, 0]), 175.0, places=3
                )

                # Disable Shots & Auto Dark before testing detector switch and multi-pulse.
                session.handle(
                    {
                        "op": "configure",
                        "pulsePicker": {"enabled": False},
                        "autoDark": {"enabled": False},
                    }
                )

                # 5. Switch detector to multi-pulse Jungfrau -> stays in averageRun=True!
                jf_ds = next(
                    s["dataset"] for s in r0["euxfel"]["sources"] if "JNGFR01" in s["dataset"]
                )
                avg_jf = session.handle({"op": "get_frame", "source": jf_ds, "frame": 0})
                self.assertTrue(avg_jf["ok"])
                self.assertTrue(avg_jf["euxfel"]["averageRun"])
                self.assertEqual(avg_jf["euxfel"]["averageFrames"], 24)
                self.assertEqual(avg_jf["euxfel"]["averageTrains"], 12)
                jf_arr = np.load(avg_jf["dataPath"])
                # Normal pixel mean across 12 trains × 2 pulses: mean(20..42, 24..46) = 33.0
                self.assertAlmostEqual(float(jf_arr[2, 2]), 33.0, places=3)
                # Permanent NaN pixel stays NaN.
                self.assertTrue(np.isnan(jf_arr[0, 0]))
                # Transient NaN (missing value 20.0 out of 24 planes): (24*33 - 20) / 23 = 772 / 23
                self.assertAlmostEqual(float(jf_arr[0, 1]), 772.0 / 23.0, places=3)

                # 6. pulseMode="sum" averages train-sums (mean = 66.0) without enabling Auto dark.
                avg_jf_sum = session.handle(
                    {
                        "op": "configure",
                        "pulseMode": "sum",
                        "autoDark": {"frames": 2},
                    }
                )
                self.assertTrue(avg_jf_sum["ok"])
                self.assertTrue(avg_jf_sum["euxfel"]["averageRun"])
                self.assertFalse(avg_jf_sum["euxfel"]["autoDark"]["enabled"])
                self.assertAlmostEqual(
                    float(np.load(avg_jf_sum["dataPath"])[2, 2]), 66.0, places=3
                )

                # 7. Switch back to Varex, turn off Auto Dark, then step_run to r0002 -> preserves averageRun=True!
                varex_ds = r0["selectedSource"]
                session.handle({"op": "configure", "autoDark": {"enabled": False}, "pulseMode": "step"})
                session.handle({"op": "get_frame", "source": varex_ds, "frame": 0})
                r2_avg = session.handle({"op": "step_run", "direction": 1})
                self.assertTrue(r2_avg["ok"])
                self.assertEqual(r2_avg["euxfel"]["run"], 2)
                self.assertTrue(r2_avg["euxfel"]["averageRun"])
                self.assertEqual(r2_avg["euxfel"]["averageFrames"], 4)
                self.assertAlmostEqual(float(np.load(r2_avg["dataPath"])[0, 0]), 530.0, places=3)

                # 8. Stepping/jumping a frame via get_frame exits averageRun mode.
                single_f2 = session.handle(
                    {"op": "get_frame", "source": varex_ds, "frame": 2}
                )
                self.assertTrue(single_f2["ok"])
                self.assertFalse(single_f2["euxfel"]["averageRun"])
                self.assertIsNone(single_f2["euxfel"]["averageFrames"])
                self.assertAlmostEqual(float(np.load(single_f2["dataPath"])[0, 0]), 540.0, places=3)

                # 9. Toggling Average on and off returns to the preserved frame (frame 2 -> 540.0).
                r2_on = session.handle({"op": "configure", "averageRun": True})
                self.assertTrue(r2_on["ok"])
                self.assertTrue(r2_on["euxfel"]["averageRun"])
                self.assertTrue(r2_on["displayPath"].endswith("r0002_avg"))
                self.assertAlmostEqual(float(np.load(r2_on["dataPath"])[0, 0]), 530.0, places=3)
                r2_off = session.handle({"op": "configure", "averageRun": False})
                self.assertTrue(r2_off["ok"])
                self.assertFalse(r2_off["euxfel"]["averageRun"])
                self.assertFalse(r2_off["displayPath"].endswith("_avg"))
                self.assertEqual(r2_off["frame"], 2)
                self.assertAlmostEqual(float(np.load(r2_off["dataPath"])[0, 0]), 540.0, places=3)
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_average_run_edge_cases_weighting_display_path_rollback_and_companions(self):
        # 1. Variable pulses per train (3D): train 100 has [2, 2], train 101 has [8].
        #    step -> (2+2+8)/3 = 4.0; mean -> (2+8)/2 = 5.0; sum -> (4+8)/2 = 6.0.
        var_tids = [100, 100, 101]
        var_arr = np.zeros((3, 16, 16), dtype=np.float32)
        var_arr[0] = 2.0
        var_arr[1] = 2.0
        var_arr[2] = 8.0

        # 2. 4D array with two entries on tid 200 and one entry on tid 201 (2 pulses/entry).
        #    train 200 has 4 unit planes (sum=4), train 201 has 2 unit planes (sum=2) -> mean sum = 3.0.
        dup4d_tids = [200, 200, 201]
        dup4d_arr = np.ones((3, 2, 16, 16), dtype=np.float32)

        # 3. Later-chunk NaN promotion (12 trains, NaN only in train 10 -> chunk >= 1).
        #    Also test PPU with 2 transitions where shot 2's train has no detector data.
        tids_nan = [300 + i for i in range(12)]
        nan_arr = np.full((12, 16, 16), 10.0, dtype=np.float32)
        nan_arr[10, 0, 0] = np.nan
        # Detector only has trains 300..311; PPU has an extra train 312 with shot 2.
        pp_tids = [300 + i for i in range(13)]
        pp_vals = [1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 3]

        # Track ndarray reads to verify _average_cache hits.
        read_count = {"n": 0}

        class _CountingKD(_FakeKeyData):
            def select_trains(self, selector):
                sub = super().select_trains(selector)
                return _CountingKD(sub._train_ids, sub._data, sub.entry_shape)

            def ndarray(self):
                read_count["n"] += 1
                return super().ndarray()

            def data_counts(self, labelled=True):
                counts: dict[int, int] = {}
                for t in self._train_ids:
                    counts[t] = counts.get(t, 0) + 1
                return counts

        run1 = _FakeRun(
            instrument={
                "HED_IA1_JF500K1/DET/JNGFR01:daqOutput": {
                    "data.adc": _CountingKD(var_tids, var_arr, (16, 16))
                },
                "HED_IA1_JF500K2/DET/JNGFR02:daqOutput": {
                    "data.adc": _CountingKD(dup4d_tids, dup4d_arr, (2, 16, 16))
                },
                "HED_XTD6_VAREX/DET/1:daqOutput": {
                    "image.data": _CountingKD(tids_nan, nan_arr, (16, 16))
                },
            },
            control={
                "HED_OPT_PP/MOTOR/PICKER": {
                    "actualPosition.value": _FakeKeyData(pp_tids, pp_vals, ())
                }
            },
        )

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p009998"
            (prop_dir / "raw" / "r0001").mkdir(parents=True)
            (prop_dir / "raw" / "r0001" / "RAW-R0001-VAREX1-S00000.h5").write_bytes(b"x")

            fake_ed = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=lambda proposal, run, data="all": run1,
                RunDirectory=lambda path: run1,
            )
            orig_ed = ew.extra_data
            orig_find = ew._find_proposal_dir
            ew.extra_data = fake_ed
            ew._find_proposal_dir = lambda prop: prop_dir
            session = ew.EuxfelSession()
            try:
                # A. Variable-pulse 3D train weighting: step=4.0, mean=5.0, sum=6.0.
                jf1_ds = "HED_IA1_JF500K1/DET/JNGFR01:daqOutput::data.adc"
                r = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9998,
                        "run": 1,
                        "data": "raw",
                        "source": jf1_ds,
                        "averageRun": True,
                        "pulseMode": "step",
                    }
                )
                self.assertTrue(r["ok"])
                self.assertAlmostEqual(float(np.load(r["dataPath"])[0, 0]), 4.0, places=3)

                r_mean = session.handle({"op": "configure", "pulseMode": "mean"})
                self.assertTrue(r_mean["ok"])
                self.assertAlmostEqual(float(np.load(r_mean["dataPath"])[0, 0]), 5.0, places=3)

                r_sum = session.handle({"op": "configure", "pulseMode": "sum"})
                self.assertTrue(r_sum["ok"])
                self.assertAlmostEqual(float(np.load(r_sum["dataPath"])[0, 0]), 6.0, places=3)
                self.assertIn("sum", r_sum["fileInfo"])

                # B. 4D duplicate train IDs in sum mode -> 2 distinct trains, mean sum = 3.0.
                jf2_ds = "HED_IA1_JF500K2/DET/JNGFR02:daqOutput::data.adc"
                r_4d = session.handle({"op": "get_frame", "source": jf2_ds, "frame": 0})
                self.assertTrue(r_4d["ok"])
                self.assertTrue(r_4d["euxfel"]["averageRun"])
                self.assertEqual(r_4d["euxfel"]["averageTrains"], 2)
                self.assertEqual(r_4d["euxfel"]["averageFrames"], 6)
                self.assertAlmostEqual(float(np.load(r_4d["dataPath"])[0, 0]), 3.0, places=3)

                # C. Later-chunk NaN promotion + cache hit when toggling autoDark.
                varex_ds = "HED_XTD6_VAREX/DET/1:daqOutput::image.data"
                session.handle({"op": "configure", "pulseMode": "step"})
                read_count["n"] = 0
                r_nan = session.handle({"op": "get_frame", "source": varex_ds, "frame": 0})
                self.assertTrue(r_nan["ok"])
                self.assertAlmostEqual(float(np.load(r_nan["dataPath"])[0, 0]), 10.0, places=3)
                self.assertAlmostEqual(float(np.load(r_nan["dataPath"])[1, 1]), 10.0, places=3)
                reads_after_avg = read_count["n"]
                self.assertGreater(reads_after_avg, 0)
                # Re-reading average (with autoDark toggled off -> cached hit) must not re-read chunks.
                r_cached = session.handle({"op": "configure", "averageRun": True})
                self.assertTrue(r_cached["ok"])
                self.assertEqual(read_count["n"], reads_after_avg)

                # D. Shot reporting uses only shots that contributed detector frames (1 of 2).
                r_shots = session.handle(
                    {"op": "configure", "pulsePicker": {"enabled": True, "check": False}}
                )
                self.assertTrue(r_shots["ok"])
                self.assertEqual(r_shots["euxfel"]["averageShots"], 1)
                self.assertIn("Average (1 shot)", r_shots["fileInfo"])

                # E. Failed get_frame must roll back average_run=True and current_frame.
                session.handle({"op": "configure", "pulsePicker": {"enabled": False}})
                self.assertTrue(session.average_run)
                orig_read = session._read_frame
                try:
                    def _boom(_idx):
                        raise RuntimeError("transient GPFS read error")

                    session._read_frame = _boom
                    with self.assertRaises(RuntimeError):
                        session.handle({"op": "get_frame", "source": varex_ds, "frame": 3})
                    self.assertTrue(session.average_run)
                    self.assertEqual(session.current_frame, 0)
                finally:
                    session._read_frame = orig_read

                # F. The Jungfrau has only trains 100 and 101. Do not silently
                # pair either with Varex 301, even though the shapes match.
                session.handle({"op": "sync_config", "action": "duplicate"})
                session.handle({"op": "get_frame", "source": jf1_ds, "frame": 0})
                self.assertTrue(session.average_run)
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                self.assertTrue(session.average_run)
                stepped = session.handle({"op": "get_frame", "source": varex_ds, "frame": 1})
                self.assertTrue(stepped["ok"])
                self.assertFalse(stepped["euxfel"]["averageRun"])
                self.assertFalse(stepped.get("companionFrames"))
                self.assertIn("no match for train 301", stepped["companionWarnings"][0])

                # A matching companion still leaves average mode on navigation.
                session.handle({"op": "sync_config", "action": "select", "index": 1})
                session.handle({"op": "get_frame", "source": varex_ds, "frame": 0})
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                stepped = session.handle({"op": "get_frame", "source": varex_ds, "frame": 1})
                companions = stepped.get("companionFrames") or []
                self.assertEqual(len(companions), 1)
                self.assertFalse(companions[0]["euxfel"]["averageRun"])
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_multi_config_missing_source_partial_sync_cross_data_type_and_warnings(self) -> None:
        tids_500 = [1000, 1001, 1002]
        tids_525 = [2000, 2001, 2002]
        tids_526 = [3000, 3001]
        tids_530 = [4000, 4001, 4002]

        varex_ds = "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"
        jf_ds = "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc"

        def _make_raw(tids, val):
            arr = np.full((len(tids), 16, 16), val, dtype=np.uint16)
            kd = _FakeKeyData(tids, arr, (16, 16))
            kd.dtype = np.uint16
            return _FakeRun(
                instrument={"HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": kd}},
                control={},
            )

        def _make_proc(tids, val):
            arr = np.full((len(tids), 1, 16, 32), val, dtype=np.float32)
            kd = _FakeKeyData(tids, arr, (1, 16, 32))
            kd.dtype = np.float32
            return _FakeRun(
                instrument={"HED_IA1_JF500K3/CORR/JNGFR03:daqOutput": {"data.adc": kd}},
                control={},
            )

        def _make_all(tids, v_val, j_val):
            instr = {}
            if v_val is not None:
                arr = np.full((len(tids), 16, 16), v_val, dtype=np.uint16)
                kd = _FakeKeyData(tids, arr, (16, 16))
                kd.dtype = np.uint16
                instr["HED_EXP_VAREX/CAM/1:daqOutput"] = {"data.image.pixels": kd}
            if j_val is not None:
                arr = np.full((len(tids), 1, 16, 32), j_val, dtype=np.float32)
                kd = _FakeKeyData(tids, arr, (1, 16, 32))
                kd.dtype = np.float32
                instr["HED_IA1_JF500K3/CORR/JNGFR03:daqOutput"] = {"data.adc": kd}
            return _FakeRun(instrument=instr, control={})

        def _make_other_only(tids):
            arr = np.full((len(tids), 16, 16), 7, dtype=np.uint16)
            kd = _FakeKeyData(tids, arr, (16, 16))
            kd.dtype = np.uint16
            return _FakeRun(
                instrument={"HED_EXP_OTHER/CAM/9:daqOutput": {"data.image.pixels": kd}},
                control={},
            )

        runs_by_mode = {
            (500, "raw"): _make_raw(tids_500, 100),
            (500, "proc"): _make_proc(tids_500, 10.0),
            (500, "all"): _make_all(tids_500, 100, 10.0),
            # Run 525: raw Varex ONLY (no proc Jungfrau!)
            (525, "raw"): _make_raw(tids_525, 250),
            (525, "all"): _make_all(tids_525, 250, None),
            # Run 526: unrelated detector only (neither Varex nor Jungfrau!)
            (526, "raw"): _make_other_only(tids_526),
            (526, "all"): _make_other_only(tids_526),
            # Run 530: BOTH Varex and Jungfrau back!
            (530, "raw"): _make_raw(tids_530, 300),
            (530, "proc"): _make_proc(tids_530, 30.0),
            (530, "all"): _make_all(tids_530, 300, 30.0),
        }

        def _fake_open_run(proposal, run, data="all"):
            key = (run, data)
            if key not in runs_by_mode:
                raise FileNotFoundError(f"No {data} directory for r{run:04d}")
            return runs_by_mode[key]

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p009999"
            for r in (500, 525, 526, 530):
                (prop_dir / "raw" / f"r{r:04d}").mkdir(parents=True, exist_ok=True)
                (prop_dir / "raw" / f"r{r:04d}" / f"RAW-R{r:04d}-VAREX1-S00000.h5").write_bytes(b"x")
            for r in (500, 530):
                (prop_dir / "proc" / f"r{r:04d}").mkdir(parents=True, exist_ok=True)
                (prop_dir / "proc" / f"r{r:04d}" / f"CORR-R{r:04d}-JNGFR03-S00000.h5").write_bytes(b"x")

            orig_ed = ew.extra_data
            orig_find = ew._find_proposal_dir
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=_fake_open_run,
                RunDirectory=lambda path: runs_by_mode[(500, "all")],
            )
            ew._find_proposal_dir = lambda _p: prop_dir
            session = ew.EuxfelSession()
            try:
                # 1. Config 0 opens Run 500 in data="raw" (Varex), Config 1 opens Run 500 in data="proc" (Jungfrau).
                r0 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 500,
                        "data": "raw",
                        "source": varex_ds,
                        "activeConfig": 0,
                    }
                )
                self.assertTrue(r0["ok"])
                session.handle({"op": "sync_config", "action": "add", "fromIndex": 0, "newIndex": 1})
                r1 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 500,
                        "data": "proc",
                        "source": jf_ds,
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(r1["ok"])

                # 1b. Same-run frame stepping on Config 1 (proc) syncs Config 0 (raw) cleanly
                #     with no false warnings, and switching back to Config 0 reopens raw cleanly.
                step_same_run = session.handle({"op": "get_frame", "frame": 1, "activeConfig": 1})
                self.assertTrue(step_same_run["ok"])
                self.assertEqual(len(step_same_run.get("companionFrames", [])), 1)
                self.assertEqual(step_same_run["companionFrames"][0]["configIndex"], 0)
                self.assertEqual(step_same_run.get("companionWarnings", []), [])
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                c0_step = session.handle({"op": "get_frame", "frame": 2, "activeConfig": 0})
                self.assertTrue(c0_step["ok"])
                self.assertEqual(c0_step["selectedSource"], varex_ds)

                # 1c. Opening raw-only Run 525 from Config 1 (data="proc") falls back to sync
                #     Config 0 (Varex) while preserving Config 0's data_type="raw" and existing run_dir.
                session.handle({"op": "sync_config", "action": "select", "index": 1})
                r525_from_proc = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 525,
                        "data": "proc",
                        "source": jf_ds,
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(r525_from_proc["ok"])
                self.assertTrue(r525_from_proc.get("keepActiveImage"))
                self.assertEqual(len(r525_from_proc.get("companionFrames", [])), 1)
                self.assertEqual(session.config_states[0]["data_type"], "raw")
                self.assertTrue(Path(session.config_states[0]["run_dir"]).is_dir())
                self.assertIn(525, [r["run"] for r in session.sibling_runs])

                # 2. From Config 0 (data="raw"), opening Run 530 lazily opens proc to sync Config 1 (Jungfrau)!
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                r530_from_raw = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 530,
                        "data": "raw",
                        "source": varex_ds,
                    }
                )
                self.assertTrue(r530_from_raw["ok"])
                self.assertEqual(len(r530_from_raw.get("companionFrames", [])), 1)
                c1_530 = r530_from_raw["companionFrames"][0]
                self.assertEqual(c1_530["configIndex"], 1)
                self.assertEqual(c1_530["selectedSource"], jf_ds)
                self.assertAlmostEqual(float(np.load(c1_530["dataPath"])[0, 0]), 30.0, places=2)

                # 3. Switch to Config 1 (Jungfrau on Run 500/all) and step to Run 525 (Varex only, NO Jungfrau):
                #    Config 1 keeps its image cleanly (keepActiveImage=True), Config 0 (Varex) syncs to Run 525,
                #    and a clear warning is reported.
                r500_all = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 500,
                        "data": "all",
                        "source": jf_ds,
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(r500_all["ok"])
                step_525 = session.handle({"op": "step_run", "direction": 1, "activeConfig": 1})
                self.assertTrue(step_525["ok"])
                self.assertTrue(step_525.get("keepActiveImage"))
                self.assertEqual(len(step_525.get("companionFrames", [])), 1)
                self.assertEqual(step_525["companionFrames"][0]["configIndex"], 0)
                self.assertEqual(step_525["companionFrames"][0]["euxfel"]["run"], 525)
                self.assertAlmostEqual(
                    float(np.load(step_525["companionFrames"][0]["dataPath"])[0, 0]), 250.0, places=2
                )
                self.assertTrue(step_525.get("companionWarnings"))
                self.assertIn("kept r0500", step_525["companionWarnings"][0])
                # Config 1 saved run stays truthfully at 500 while Config 0 moved to 525.
                self.assertEqual(session.config_states[1]["run_number"], 500)
                self.assertEqual(session.config_states[0]["run_number"], 525)

                # 4. Stepping +1 again from Config 1 advances from browse cursor 525 -> 526 (neither detector present!):
                #    must fail cleanly without corrupting Config 0 (525) or Config 1 (500).
                step_526 = session.handle({"op": "step_run", "direction": 1, "activeConfig": 1})
                self.assertFalse(step_526["ok"])
                self.assertIn("r0526", step_526["error"])
                self.assertEqual(session.config_states[0]["run_number"], 525)
                self.assertEqual(session.config_states[1]["run_number"], 500)

                # 5. Jumping to Run 530 from Config 1 restores BOTH Config 1 (Jungfrau) and Config 0 (Varex)
                #    and clears the browse cursor.
                r530 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 530,
                        "data": "all",
                        "source": jf_ds,
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(r530["ok"])
                self.assertFalse(r530.get("keepActiveImage", False))
                self.assertEqual(r530["euxfel"]["run"], 530)
                self.assertEqual(len(r530.get("companionFrames", [])), 1)
                self.assertEqual(r530["companionFrames"][0]["euxfel"]["run"], 530)
                self.assertNotIn(1, session._browse_run_cursor)

                # 6. Same-run frame stepping surfaces companion read failures via companionWarnings
                #    instead of silently swallowing them.
                orig_read = session._read_frame
                call_n = {"count": 0}

                def _fail_second_read(idx):
                    call_n["count"] += 1
                    if call_n["count"] == 2:
                        raise RuntimeError("corrupt companion train")
                    return orig_read(idx)

                session._read_frame = _fail_second_read
                try:
                    step_frame = session.handle({"op": "get_frame", "frame": 1, "activeConfig": 1})
                finally:
                    session._read_frame = orig_read
                self.assertTrue(step_frame["ok"])
                self.assertEqual(step_frame.get("companionFrames", []), [])
                self.assertTrue(step_frame.get("companionWarnings"))
                self.assertIn("corrupt companion train", step_frame["companionWarnings"][0])
                self.assertIn("corrupt companion train", step_frame["euxfel"]["companionWarnings"][0])

                # 7. Opening a run whose proc directory is missing in single-config proc mode returns
                #    a clean friendly error instead of raising FileNotFoundError.
                solo = ew.EuxfelSession()
                try:
                    missing_proc = solo.handle(
                        {"op": "open_run", "proposal": 9999, "run": 525, "data": "proc"}
                    )
                    self.assertFalse(missing_proc["ok"])
                    self.assertIn("No processed (proc) data found", missing_proc["error"])
                finally:
                    solo.cleanup()
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_companion_alt_run_cache_reuse_and_lifecycle(self) -> None:
        tids_1 = [1000, 1001, 1002]
        tids_2 = [2000, 2001]
        varex_ds = "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"
        jf_ds = "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc"

        class _ClosableFile:
            def __init__(self) -> None:
                self.closed = False

            def close(self) -> None:
                self.closed = True

        def _make_raw(tids, val, with_varex=True):
            instr = {}
            if with_varex:
                arr = np.full((len(tids), 16, 16), val, dtype=np.uint16)
                kd = _FakeKeyData(tids, arr, (16, 16))
                kd.dtype = np.uint16
                instr["HED_EXP_VAREX/CAM/1:daqOutput"] = {"data.image.pixels": kd}
            else:
                arr = np.full((len(tids), 16, 16), val, dtype=np.uint16)
                kd = _FakeKeyData(tids, arr, (16, 16))
                kd.dtype = np.uint16
                instr["HED_EXP_OTHER/CAM/9:daqOutput"] = {"data.image.pixels": kd}
            run = _FakeRun(instrument=instr, control={})
            run._test_file = _ClosableFile()
            run.files = [run._test_file]
            return run

        def _make_proc(tids, val, with_jf=True):
            instr = {}
            if with_jf:
                arr = np.full((len(tids), 1, 16, 32), val, dtype=np.float32)
                kd = _FakeKeyData(tids, arr, (1, 16, 32))
                kd.dtype = np.float32
                instr["HED_IA1_JF500K3/CORR/JNGFR03:daqOutput"] = {"data.adc": kd}
            run = _FakeRun(instrument=instr, control={})
            run._test_file = _ClosableFile()
            run.files = [run._test_file]
            return run

        open_calls: list[tuple[int, str]] = []
        opened_runs: list[_FakeRun] = []
        fail_run2_proc_jf = {"empty": True}

        def _fake_open_run(proposal, run, data="all"):
            open_calls.append((int(run), str(data)))
            if int(run) == 100 and str(data) == "raw":
                obj = _make_raw(tids_1, 100, with_varex=True)
            elif int(run) == 100 and str(data) == "proc":
                obj = _make_proc(tids_1, 10.0, with_jf=True)
            elif int(run) == 101 and str(data) == "raw":
                obj = _make_raw(tids_2, 50, with_varex=False)
            elif int(run) == 101 and str(data) == "proc":
                obj = _make_proc(tids_2, 20.0, with_jf=not fail_run2_proc_jf["empty"])
            else:
                raise FileNotFoundError(f"missing {(run, data)}")
            opened_runs.append(obj)
            return obj

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p009999"
            for r in (100, 101):
                (prop_dir / "raw" / f"r{r:04d}").mkdir(parents=True, exist_ok=True)
                (prop_dir / "raw" / f"r{r:04d}" / f"RAW-R{r:04d}-VAREX1-S00000.h5").write_bytes(b"x")
                (prop_dir / "proc" / f"r{r:04d}").mkdir(parents=True, exist_ok=True)
                (prop_dir / "proc" / f"r{r:04d}" / f"CORR-R{r:04d}-JNGFR03-S00000.h5").write_bytes(b"x")

            orig_ed = ew.extra_data
            orig_find = ew._find_proposal_dir
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=_fake_open_run,
            )
            ew._find_proposal_dir = lambda _p: prop_dir
            session = ew.EuxfelSession()
            try:
                # Config 0 = raw Varex, Config 1 = proc Jungfrau on run 100.
                r0 = session.handle(
                    {"op": "open_run", "proposal": 9999, "run": 100, "data": "raw", "source": varex_ds}
                )
                self.assertTrue(r0["ok"])
                session.handle({"op": "sync_config", "action": "duplicate"})
                r1 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 100,
                        "data": "proc",
                        "source": jf_ds,
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(r1["ok"])
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                r_back = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 100,
                        "data": "raw",
                        "source": varex_ds,
                        "activeConfig": 0,
                    }
                )
                self.assertTrue(r_back["ok"])
                self.assertEqual(len(r_back.get("companionFrames", [])), 1)
                self.assertIn(("prop", 9999, 100, "proc"), session._run_cache)
                cached_r100_proc = session._run_cache[("prop", 9999, 100, "proc")].run_obj

                # Stepping frames on config 0 must reuse the cached proc alt run (zero extra open_run calls).
                calls_before_steps = len(open_calls)
                for frame_idx in (1, 2, 0):
                    step = session.handle({"op": "get_frame", "frame": frame_idx, "activeConfig": 0})
                    self.assertTrue(step["ok"])
                    self.assertEqual(len(step.get("companionFrames", [])), 1)
                self.assertEqual(len(open_calls), calls_before_steps)
                self.assertFalse(cached_r100_proc._test_file.closed)

                # Failed _try_companion_only_open on run 101 must close newly opened alt run,
                # must NOT cache it, and must keep run 100's cached alt run alive.
                fail_r101 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 101,
                        "data": "raw",
                        "source": varex_ds,
                        "strictSource": True,
                        "activeConfig": 0,
                    }
                )
                self.assertFalse(fail_r101["ok"])
                self.assertNotIn(("prop", 9999, 101, "proc"), session._run_cache)
                self.assertIn(("prop", 9999, 100, "proc"), session._run_cache)
                self.assertFalse(cached_r100_proc._test_file.closed)
                # The failed run 101 proc run handle should have been closed on rollback.
                failed_r101_proc = opened_runs[-1]
                self.assertTrue(failed_r101_proc._test_file.closed)

                # Once run 101 proc becomes available, retrying opens fresh from disk and caches
                # run 101 proc alongside run 100 proc in the unified LRU run cache.
                fail_run2_proc_jf["empty"] = False
                ok_r101 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 9999,
                        "run": 101,
                        "data": "raw",
                        "source": varex_ds,
                        "strictSource": True,
                        "activeConfig": 0,
                    }
                )
                self.assertTrue(ok_r101["ok"])
                self.assertTrue(ok_r101.get("keepActiveImage"))
                self.assertIn(("prop", 9999, 101, "proc"), session._run_cache)
                self.assertIn(("prop", 9999, 100, "proc"), session._run_cache)
                cached_r101_proc = session._run_cache[("prop", 9999, 101, "proc")].run_obj
                self.assertFalse(cached_r101_proc._test_file.closed)
                self.assertFalse(cached_r100_proc._test_file.closed)

                # clear_cache must close non-active cached runs while keeping active self.run_obj open.
                cleared = session.handle({"op": "clear_cache"})
                self.assertTrue(cleared["ok"])
                self.assertTrue(cached_r101_proc._test_file.closed)
                self.assertTrue(cached_r100_proc._test_file.closed)
                self.assertFalse(session.run_obj._test_file.closed)
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_restore_session_hydrates_multi_config_without_rendering_and_enables_stepping(self) -> None:
        tids = [1000, 1001, 1002]
        varex_ds = "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"
        jf_ds = "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc"

        read_pixels = {"vx": 0, "jf": 0}

        class _CountingKeyData(_FakeKeyData):
            def __init__(self, tids, arr, shape, counter_key):
                super().__init__(tids, arr, shape)
                self._counter_key = counter_key

            def select_trains(self, sel):
                read_pixels[self._counter_key] += 1
                return super().select_trains(sel)

            def ndarray(self):
                read_pixels[self._counter_key] += 1
                return super().ndarray()

        def _make_raw():
            arr = np.full((len(tids), 16, 16), 42, dtype=np.uint16)
            kd = _CountingKeyData(tids, arr, (16, 16), "vx")
            kd.dtype = np.uint16
            return _FakeRun(
                instrument={"HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": kd}},
                control={},
            )

        def _make_proc():
            arr = np.full((len(tids), 1, 16, 32), 7.5, dtype=np.float32)
            kd = _CountingKeyData(tids, arr, (1, 16, 32), "jf")
            kd.dtype = np.float32
            return _FakeRun(
                instrument={"HED_IA1_JF500K3/CORR/JNGFR03:daqOutput": {"data.adc": kd}},
                control={},
            )

        def _fake_open_run(proposal, run, data="all"):
            if int(run) == 95 and str(data) == "raw":
                return _make_raw()
            if int(run) == 95 and str(data) == "proc":
                return _make_proc()
            raise FileNotFoundError(f"missing {(run, data)}")

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0095").mkdir(parents=True, exist_ok=True)
            (prop_dir / "raw" / "r0095" / "RAW-R0095-VAREX1-S00000.h5").write_bytes(b"x")
            (prop_dir / "proc" / "r0095").mkdir(parents=True, exist_ok=True)
            (prop_dir / "proc" / "r0095" / "CORR-R0095-JNGFR03-S00000.h5").write_bytes(b"x")

            orig_ed = ew.extra_data
            orig_find = ew._find_proposal_dir
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=_fake_open_run,
            )
            ew._find_proposal_dir = lambda _p: prop_dir
            session = ew.EuxfelSession()
            try:
                restored = session.handle(
                    {
                        "op": "restore_session",
                        "activeConfig": 0,
                        "openActiveRun": True,
                        "configs": {
                            "0": {
                                "proposal": 11658,
                                "run": 95,
                                "data": "raw",
                                "displayPath": str(prop_dir / "raw" / "r0095_avg"),
                                "selectedSource": varex_ds,
                                "frame": 1,
                                "detectorLock": True,
                                "lockedLabel": "Varex",
                                "averageRun": True,
                                "autoDark": {"enabled": True, "frames": 6},
                            },
                            "1": {
                                "proposal": 11658,
                                "run": 95,
                                "data": "proc",
                                "displayPath": str(prop_dir / "proc" / "r0095"),
                                "selectedSource": jf_ds,
                                "frame": 1,
                                "detectorLock": True,
                                "lockedLabel": "Jungfrau",
                                "lockedCalibrated": True,
                                "averageRun": False,
                            },
                        },
                    }
                )
                self.assertTrue(restored["ok"])
                self.assertTrue(restored["activeRunRestored"])
                self.assertEqual(restored["restoredConfigs"], 2)
                # Restoring an averageRun session must NOT read/average detector pixels up front.
                self.assertEqual(read_pixels["vx"], 0)
                self.assertEqual(read_pixels["jf"], 0)
                self.assertEqual(session.current_frame, 1)
                self.assertTrue(session.average_run)
                self.assertEqual(session.auto_dark, {"enabled": False, "frames": 6})
                self.assertIn(1, session.config_states)

                # First frame step immediately works and syncs companion Config 1 (proc Jungfrau).
                step = session.handle({"op": "get_frame", "frame": 2, "activeConfig": 0})
                self.assertTrue(step["ok"])
                self.assertEqual(step["frame"], 2)
                self.assertEqual(step["euxfel"]["run"], 95)
                self.assertFalse(step["euxfel"]["averageRun"])
                companions = step.get("companionFrames") or []
                self.assertEqual(len(companions), 1)
                self.assertEqual(companions[0]["configIndex"], 1)
                self.assertEqual(companions[0]["euxfel"]["run"], 95)

                # Missing run on restore still succeeds gracefully while preserving config_states.
                missing = session.handle(
                    {
                        "op": "restore_session",
                        "activeConfig": 0,
                        "openActiveRun": True,
                        "configs": {
                            "0": {
                                "proposal": 11658,
                                "run": 999,
                                "data": "bogus_mode",
                                "selectedSource": varex_ds,
                                "pulsePicker": {"enabled": False, "offset": 999999, "window": 999999},
                                "autoDark": {"enabled": False, "frames": 999999},
                            }
                        },
                    }
                )
                self.assertTrue(missing["ok"])
                self.assertFalse(missing["activeRunRestored"])
                self.assertEqual(missing["restoredConfigs"], 1)
                self.assertIsNone(session.latest_seen_run)
                self.assertEqual(session.config_states[0]["data_type"], "all")
                self.assertLessEqual(session.config_states[0]["pp_config"]["offset"], ew._MAX_PP_OFFSET)
                self.assertLessEqual(session.config_states[0]["auto_dark"]["frames"], ew._MAX_DARK_FRAMES)

                # When openActiveRun=False (e.g. a replacement open_run fails), get_frame/configure
                # still reopen the saved config cleanly instead of failing with "No EuXFEL run is open."
                deferred = session.handle(
                    {
                        "op": "restore_session",
                        "activeConfig": 0,
                        "openActiveRun": False,
                        "configs": {
                            "0": {
                                "proposal": 11658,
                                "run": 95,
                                "data": "raw",
                                "selectedSource": varex_ds,
                                "frame": 1,
                            }
                        },
                    }
                )
                self.assertTrue(deferred["ok"])
                self.assertFalse(deferred["activeRunRestored"])
                reopened_step = session.handle({"op": "get_frame", "frame": 2, "activeConfig": 0})
                self.assertTrue(reopened_step["ok"])
                self.assertEqual(reopened_step["frame"], 2)

                # Direct-path run (openedByPath=True) reopens via RunDirectory instead of facility lookup.
                direct_dir = Path(tmp) / "copied" / "p011658" / "raw" / "r0095"
                direct_dir.mkdir(parents=True, exist_ok=True)
                (direct_dir / "RAW-R0095-VAREX1-S00000.h5").write_bytes(b"x")
                run_dir_calls: list[str] = []
                ew.extra_data = types.SimpleNamespace(
                    __version__="test",
                    by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                    open_run=_fake_open_run,
                    RunDirectory=lambda p: (run_dir_calls.append(p), _make_raw())[1],
                )
                direct_open = session.handle({"op": "open_run", "path": str(direct_dir), "_skipRender": True})
                self.assertTrue(direct_open["ok"])
                # External op="open_run" must strip _skipRender and return a full rendered frame.
                self.assertIn("dataPath", direct_open)
                self.assertTrue(direct_open["euxfel"]["openedByPath"])
                run_dir_calls.clear()
                direct_restore = session.handle(
                    {
                        "op": "restore_session",
                        "activeConfig": 0,
                        "openActiveRun": True,
                        "configs": {
                            "0": {
                                "proposal": 11658,
                                "run": 95,
                                "data": "raw",
                                "openedByPath": True,
                                "displayPath": str(direct_dir),
                                "selectedSource": varex_ds,
                                "frame": 0,
                            }
                        },
                    }
                )
                self.assertTrue(direct_restore["ok"])
                self.assertTrue(direct_restore["activeRunRestored"])
                self.assertEqual(run_dir_calls, [str(direct_dir)])
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_ppu_rotor_open_close_collapse_proc_raw_controls_and_median_dark(self) -> None:
        # 1. Consecutive +30 deg open+close PPU steps (including 360 deg wraparound)
        # collapse into 1 closed shot, while 5 Hz bursts stay distinct, open-shutter
        # runs (gap >= 2) are untouched, and non-angle counters are never collapsed.
        tids = list(range(5000, 5012))
        single_wrap = [305.0] * 4 + [335.0] + [5.0] * 7
        pairs, closed = ew._detect_pulse_picker_transitions_detail(
            tids, single_wrap, channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value"
        )
        self.assertEqual(pairs, [(5004, 1)])
        self.assertEqual(closed, {5004})

        burst_5hz = [245.0, 245.0, 275.0, 305.0, 335.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0]
        self.assertEqual(
            ew.detect_pulse_picker_transitions(
                tids, burst_5hz, channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value"
            ),
            [(5002, 1), (5004, 2)],
        )

        # Open-shutter on rotor.targetPosition (gap = 4) stays uncollapsed & unclosed.
        open_target = [5.0] * 3 + [35.0] * 4 + [65.0] * 5
        open_pairs, open_closed = ew._detect_pulse_picker_transitions_detail(
            tids, open_target, channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value"
        )
        self.assertEqual(open_pairs, [(5003, 1), (5007, 2)])
        self.assertEqual(open_closed, set())

        # rotor.actualPosition: ~60 deg full slew marks closed; ~30 deg open-shutter
        # slew does NOT mark closed; <0.5 deg encoder jitter is ignored.
        slew_full = [244.75, 244.76, 245.0, 264.0, 303.5, 307.0, 307.0, 307.0, 307.0, 307.0, 307.0, 307.0]
        full_pairs, full_closed = ew._detect_pulse_picker_transitions_detail(
            tids, slew_full, channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.actualPosition.value"
        )
        self.assertEqual(full_pairs, [(5003, 1)])
        self.assertEqual(full_closed, {5003})

        slew_jitter_only = [244.75] * 6 + [244.76] * 6
        self.assertEqual(
            ew.detect_pulse_picker_transitions(
                tids, slew_jitter_only, channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.actualPosition.value"
            ),
            [],
        )

        slew_open_only = [5.0, 5.0, 15.0, 35.0, 35.0, 35.0, 35.0, 35.0, 48.0, 65.0, 65.0, 65.0]
        open_act_pairs, open_act_closed = ew._detect_pulse_picker_transitions_detail(
            tids, slew_open_only, channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.actualPosition.value"
        )
        self.assertEqual(open_act_pairs, [(5002, 1), (5008, 2)])
        self.assertEqual(open_act_closed, set())

        # Non-angle counter channel stepping by +30 on adjacent trains must NOT collapse.
        counter_vals = [1000.0, 1000.0, 1030.0, 1060.0, 1060.0, 1060.0, 1060.0, 1060.0, 1060.0, 1060.0, 1060.0, 1060.0]
        self.assertEqual(
            ew.detect_pulse_picker_transitions(
                tids, counter_vals, channel="APP_DIPOLE/MDL/DIPOLE_PPU_TOD::trainTrigger.counter.value"
            ),
            [(5002, 1), (5003, 2)],
        )

        # 2. Opening data="proc" with 0 control sources unions sibling raw PPU controls,
        # rejects explicit post-shot afterglow (s_mid >= hit_ratio) via closed_tids,
        # preserves proc trainCount in inspect_run when raw has extra trains, and uses
        # pixelwise median dark subtraction to reject a +1358 spike without emitting
        # RuntimeWarning on all-NaN dead pixels.
        n_proc = 20
        proc_tids = list(range(6000, 6000 + n_proc))
        raw_tids = list(range(5999, 6000 + n_proc + 2))  # 1 extra leading & 2 trailing trains
        rng = np.random.default_rng(7)
        jf_corr = rng.normal(0.6, 0.3, size=(n_proc, 1, 16, 16)).astype(np.float32)
        jf_corr[:, 0, 0, 0] = np.nan  # permanently dead all-NaN pixel
        jf_corr[7, 0, 3, 4] = 1358.0  # single-frame cosmic ray in pre-shot dark
        jf_corr[10, 0] += 8.0  # real shot on train 6010
        # Explicit post-shot afterglow (+0.6 std shift -> s_mid > 1.5) that would falsely
        # expand to the end of the run if closed_tids did not gate open-shutter expansion!
        jf_corr[11:, 0] += rng.normal(0.0, 0.8, size=(n_proc - 11, 16, 16)).astype(np.float32)
        ppu_vals = [5.0] * 11 + [35.0] + [65.0] * (len(raw_tids) - 12)  # transition at 6010/6011

        class _ClosableFA:
            def __init__(self, name: str) -> None:
                self.name = name
                self.closed = False

            def close(self) -> None:
                self.closed = True

        class _UnionableRun(_FakeRun):
            def __init__(self, instrument, control, files, train_ids=None):
                super().__init__(instrument=instrument, control=control)
                if train_ids is not None:
                    self.train_ids = list(train_ids)
                self.files = list(files)

            def select(self, sel):
                wanted = {s for s, _ in sel}
                ctrl = {k: v for k, v in self._control.items() if k in wanted}
                kept = [f for f in self.files if f.name == "raw-ppu"]
                return _UnionableRun({}, ctrl, kept, train_ids=self.train_ids)

            def union(self, other):
                inst = {**self._instrument, **other._instrument}
                ctrl = {**self._control, **other._control}
                merged_tids = sorted(set(self.train_ids) | set(other.train_ids))
                return _UnionableRun(inst, ctrl, self.files + other.files, train_ids=merged_tids)

        f_proc = _ClosableFA("proc-jf")
        f_raw_ppu = _ClosableFA("raw-ppu")
        f_raw_det = _ClosableFA("raw-varex")

        def _make_proc():
            return _UnionableRun(
                instrument={
                    "HED_IA1_JF500K2/CORR/JNGFR02:daqOutput": {
                        "data.adc": _FakeKeyData(proc_tids, jf_corr, (1, 16, 16)),
                    }
                },
                control={},
                files=[f_proc],
                train_ids=proc_tids,
            )

        def _make_raw():
            return _UnionableRun(
                instrument={},
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "rotor.targetPosition.value": _FakeKeyData(raw_tids, ppu_vals, ()),
                    }
                },
                files=[f_raw_ppu, f_raw_det],
                train_ids=raw_tids,
            )

        orig_ed = ew.extra_data
        orig_find = ew._find_proposal_dir
        ew._find_proposal_dir = lambda _p: None
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": _make_proc() if data == "proc" else _make_raw(),
            RunDirectory=lambda path: _make_proc(),
        )
        session = ew.EuxfelSession()
        try:
            # inspect_run(data="proc") keeps proc's trainCount (20, not raw's 23) and aligned firstShotFrame.
            insp = session.handle({"op": "inspect_run", "proposal": 11658, "run": 307, "data": "proc"})
            self.assertTrue(insp["ok"])
            self.assertEqual(insp["trainCount"], n_proc)
            self.assertEqual(insp["ppEdges"], 1)
            self.assertEqual(insp["firstShotFrame"], 10)
            # Reset closed flags for open_run check.
            f_proc.closed = f_raw_ppu.closed = f_raw_det.closed = False

            import warnings as _warnings
            with _warnings.catch_warnings(record=True) as caught:
                _warnings.simplefilter("always", RuntimeWarning)
                res = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 307,
                        "data": "proc",
                        "detector": "jungfrau",
                        "pulsePicker": {"enabled": True, "check": True},
                        "autoDark": {"enabled": True, "frames": 5},
                    }
                )
            self.assertEqual([w for w in caught if issubclass(w.category, RuntimeWarning)], [])
            self.assertTrue(res["ok"])
            self.assertTrue(f_raw_det.closed)
            self.assertFalse(f_proc.closed)
            self.assertFalse(f_raw_ppu.closed)
            self.assertEqual(res["euxfel"]["totalShots"], 1)
            self.assertEqual(res["frames"], 1)
            self.assertEqual(res["euxfel"]["trainId"], 6010)
            self.assertEqual(res["euxfel"]["autoDark"]["basis"], "pre-shot")
            img = np.load(res["dataPath"])
            self.assertTrue(np.isnan(img[0, 0]))
            self.assertGreater(float(img[3, 4]), 5.0)
            self.assertAlmostEqual(float(np.nanmedian(img)), 8.0, delta=0.5)

            session.cleanup()
            self.assertTrue(f_proc.closed)
            self.assertTrue(f_raw_ppu.closed)
        finally:
            session.cleanup()
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find

    def test_dark_spill_nan_safe_multipulse_and_root_jail_and_inferred_closed_shots(self) -> None:
        # 1. Spill path past _DARK_MEDIAN_MAX_BYTES handles single-frame NaNs inside the
        # selected pre-shot dark window (indices 1..5) without poisoning pixel (2, 2).
        n_trains = 10
        tids = list(range(7000, 7000 + n_trains))
        jf4 = np.full((n_trains, 2, 16, 16), 10.0, dtype=np.float32)
        jf4[2, 0, 2, 2] = np.nan  # inside dark window [1..5]: acc_count normalizes by 9, not 10
        jf4[:, :, 0, 0] = np.nan  # all-NaN dead pixel stays NaN
        jf4[8:, :] = 25.0
        ppu = [5.0] * 8 + [35.0, 65.0]
        fake_run = _FakeRun(
            instrument={
                "HED_IA1_JF500K2/CORR/JNGFR02:daqOutput": {
                    "data.adc": _FakeKeyData(tids, jf4, (2, 16, 16)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu, ()),
                }
            },
        )
        orig_ed = ew.extra_data
        orig_budget = ew._DARK_MEDIAN_MAX_BYTES
        ew._DARK_MEDIAN_MAX_BYTES = 128  # force spill to streaming chunked mean
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": fake_run,
            RunDirectory=lambda path: fake_run,
        )
        session = ew.EuxfelSession()
        try:
            res = session.handle(
                {
                    "op": "open_run",
                    "proposal": 11658,
                    "run": 310,
                    "data": "all",
                    "pulsePicker": {"enabled": True, "check": True},
                    "autoDark": {"enabled": True, "frames": 5},
                }
            )
            self.assertTrue(res["ok"])
            img = np.load(res["dataPath"])
            self.assertAlmostEqual(float(img[2, 2]), 15.0, places=3)
            self.assertTrue(np.isnan(img[0, 0]))
        finally:
            session.cleanup()
            ew.extra_data = orig_ed
            ew._DARK_MEDIAN_MAX_BYTES = orig_budget

        # 2. Mixed run (open-shutter edge 0 + close edge 1 -> skip_closing_parity={1},
        # followed by closed single-train shots at even k=2 AND odd k=3 beyond
        # _MAX_SHOT_CHECK_PROBED_EDGES): both closed shots must be kept with spanFrames=1!
        n_mix = 28
        mix_tids = list(range(8000, 8000 + n_mix))
        rng = np.random.default_rng(11)
        mix_arr = rng.normal(100.0, 2.0, size=(n_mix, 16, 16)).astype(np.float32)
        mix_arr[4:10] += 40.0  # open shutter from idx 4..9 (edge 0=open at 4, edge 1=close at 10)
        mix_arr[14] += 40.0    # closed single-train shot at idx 14 (k=2)
        mix_arr[20] += 40.0    # closed single-train shot at idx 20 (k=3, odd parity!)
        mix_ppu = (
            [5.0] * 4
            + [35.0] * 6
            + [65.0] * 4
            + [95.0]
            + [125.0] * 5
            + [155.0]
            + [185.0] * (n_mix - 21)
        )
        mix_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(mix_tids, mix_arr, (16, 16)),
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(mix_tids, mix_ppu, ()),
                }
            },
        )
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            open_run=lambda proposal, run, data="all": mix_run,
            RunDirectory=lambda path: mix_run,
        )
        session2 = ew.EuxfelSession()
        try:
            res2 = session2.handle(
                {
                    "op": "open_run",
                    "proposal": 11658,
                    "run": 311,
                    "data": "all",
                    "pulsePicker": {"enabled": True, "check": True},
                }
            )
            self.assertTrue(res2["ok"])
            # Shot 1 spans 6 frames (8004..8009), Shot 2 (8014) and Shot 3 (8020) are 1 frame each -> 8 frames!
            self.assertEqual(res2["euxfel"]["totalShots"], 3)
            self.assertEqual(res2["frames"], 8)
            self.assertEqual(session2.shot_checks_by_tid[8014]["spanFrames"], 1)
            self.assertEqual(session2.shot_checks_by_tid[8020]["spanFrames"], 1)
        finally:
            session2.cleanup()
            ew.extra_data = orig_ed

        # 3. _attach_sibling_raw_pp_controls enforces --root jail (blocks symlinks outside root
        # and refuses to call open_run when root is set and prop_dir is None).
        with tempfile.TemporaryDirectory() as tmp:
            jail = Path(tmp) / "allowed"
            outside = Path(tmp) / "outside_raw"
            proc_r = jail / "p011658" / "proc" / "r0307"
            raw_link = jail / "p011658" / "raw" / "r0307"
            proc_r.mkdir(parents=True)
            outside.mkdir(parents=True)
            (jail / "p011658" / "raw").mkdir(parents=True, exist_ok=True)
            os.symlink(outside, raw_link)

            called_open: list[str] = []
            proc_only = _FakeRun(instrument={}, control={})
            proc_only.union = lambda other: (_ for _ in ()).throw(AssertionError("should not union"))
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=lambda **kw: called_open.append(str(kw)),
                RunDirectory=lambda p: called_open.append(p),
            )
            try:
                out1 = ew._attach_sibling_raw_pp_controls(proc_only, proc_path=proc_r, root=str(jail))
                out2 = ew._attach_sibling_raw_pp_controls(proc_only, prop_int=11658, run_int=307, prop_dir=None, root=str(jail))
                self.assertIs(out1, proc_only)
                self.assertIs(out2, proc_only)
                self.assertEqual(called_open, [])
            finally:
                ew.extra_data = orig_ed

    def test_run_lru_cache_reuses_runs_invalidates_on_change_and_persists_to_shm_cache(self) -> None:
        orig_ed = ew.extra_data
        orig_find = ew._find_proposal_dir
        varex_ds = "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"
        open_calls: list[tuple[int, str]] = []
        ndarray_reads: dict[int, int] = {}
        opened_objs: dict[int, list[object]] = {}

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            disk_cache_dir = Path(tmp) / "shm_cache"
            for rnum in (10, 11, 12):
                rdir = prop_dir / "raw" / f"r{rnum:04d}"
                rdir.mkdir(parents=True)
                (rdir / f"RAW-R{rnum:04d}-VAREX-S00000.h5").write_bytes(b"h5data" * 10)

            class _TrackedFile:
                def __init__(self) -> None:
                    self.closed = False

                def close(self) -> None:
                    self.closed = True

            class _CountingKeyData(_FakeKeyData):
                def __init__(self, rnum: int, tids: list[int], arr: np.ndarray) -> None:
                    super().__init__(tids, arr, (16, 16))
                    self._rnum = rnum

                def ndarray(self) -> np.ndarray:
                    ndarray_reads[self._rnum] = ndarray_reads.get(self._rnum, 0) + 1
                    return super().ndarray()

            def _make_run(rnum: int):
                tids = [rnum * 100 + i for i in range(6)]
                arr = np.full((6, 16, 16), float(rnum * 10), dtype=np.float32)
                kd = _CountingKeyData(rnum, tids, arr)
                run_obj = _FakeRun(
                    instrument={"HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": kd}},
                    control={},
                )
                tf = _TrackedFile()
                run_obj.files = [tf]
                run_obj._test_file = tf
                opened_objs.setdefault(rnum, []).append(run_obj)
                return run_obj

            def _fake_open_run(proposal=None, run=None, data="all"):
                open_calls.append((int(run), str(data)))
                return _make_run(int(run))

            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=_fake_open_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            ew._find_proposal_dir = lambda p: prop_dir
            session = ew.EuxfelSession()
            session._run_cache_max = 2
            session._disk_cache = ew._ShmDiskCache(
                cache_dir=disk_cache_dir, max_bytes=32 * 1024 * 1024
            )
            try:
                # 1) Cold open old settings that request both Auto dark and Average.
                r10 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 10,
                        "data": "raw",
                        "autoDark": {"enabled": True, "frames": 2},
                        "averageRun": True,
                    }
                )
                self.assertTrue(r10["ok"])
                self.assertTrue(r10["euxfel"]["averageRun"])
                self.assertFalse(r10["euxfel"]["autoDark"]["enabled"])
                self.assertFalse(r10["euxfel"]["cache"]["hit"])
                r11 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 11,
                        "data": "raw",
                        "autoDark": {"enabled": True, "frames": 2},
                        "averageRun": True,
                    }
                )
                self.assertTrue(r11["ok"])
                self.assertEqual(len(open_calls), 2)
                reads_before = dict(ndarray_reads)

                # 2) Bouncing back to run 10 and forward to run 11 must be 100% cache hits
                # with ZERO extra open_run calls and ZERO extra HDF5 ndarray() reads.
                r10_again = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 10, "data": "raw"}
                )
                self.assertTrue(r10_again["ok"])
                self.assertTrue(r10_again["euxfel"]["cache"]["hit"])
                r11_again = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 11, "data": "raw"}
                )
                self.assertTrue(r11_again["ok"])
                self.assertTrue(r11_again["euxfel"]["cache"]["hit"])
                self.assertEqual(len(open_calls), 2)
                self.assertEqual(ndarray_reads, reads_before)

                # 3) Opening run 12 exceeds _run_cache_max=2 and evicts LRU (run 10), closing its handle.
                r12 = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 12, "data": "raw"}
                )
                self.assertTrue(r12["ok"])
                self.assertEqual(len(session._run_cache), 2)
                self.assertNotIn(("prop", 11658, 10, "raw"), session._run_cache)
                self.assertTrue(opened_objs[10][0]._test_file.closed)

                # 4) Updating an .h5 file on disk invalidates cached run 11 cleanly.
                h5_11 = prop_dir / "raw" / "r0011" / "RAW-R0011-VAREX-S00000.h5"
                h5_11.write_bytes(b"updated_h5_data" * 20)
                r11_refreshed = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 11, "data": "raw"}
                )
                self.assertTrue(r11_refreshed["ok"])
                self.assertFalse(r11_refreshed["euxfel"]["cache"]["hit"])
                self.assertTrue(opened_objs[11][0]._test_file.closed)

                # 5) Brand-new session (restart) hits the rolling disk cache for run 10's
                # metadata, frame index and average with ZERO extra_data.open_run() calls
                # and ZERO HDF5 ndarray() reads!
                for dc in session._all_disk_caches():
                    dc.flush()
                session2 = ew.EuxfelSession()
                session2._disk_cache = ew._RollingDiskCache(
                    cache_dir=disk_cache_dir, max_bytes=32 * 1024 * 1024
                )
                try:
                    reads_r10_before = ndarray_reads.get(10, 0)
                    opens_before = len(open_calls)
                    r10_restart = session2.handle(
                        {
                            "op": "open_run",
                            "proposal": 11658,
                            "run": 10,
                            "data": "raw",
                            "autoDark": {"enabled": True, "frames": 2},
                            "averageRun": True,
                        }
                    )
                    self.assertTrue(r10_restart["ok"])
                    self.assertTrue(r10_restart["euxfel"]["cache"]["hit"])
                    self.assertEqual(
                        len(open_calls),
                        opens_before,
                        "expected lazy rolling-cache hit to skip extra_data.open_run()",
                    )
                    self.assertEqual(
                        ndarray_reads.get(10, 0),
                        reads_r10_before,
                        "expected average arrays to be served from disk cache across restart",
                    )

                    # Stepping to an uncached single frame transparently materializes the
                    # lazy DataCollection exactly once and serves real data.
                    r10_frame = session2.handle(
                        {"op": "configure", "averageRun": False}
                    )
                    self.assertTrue(r10_frame["ok"])
                    self.assertEqual(len(open_calls), opens_before + 1)

                    # Clearing the cache removes both .npz and .json files on disk.
                    cleared = session2.handle({"op": "clear_cache"})
                    self.assertTrue(cleared["ok"])
                    self.assertEqual(cleared["cache"]["diskMb"], 0.0)
                    self.assertNotIn("diskDir", cleared["cache"])
                    remaining = [
                        p.name
                        for p in disk_cache_dir.iterdir()
                        if p.name.endswith((".npz", ".json"))
                    ]
                    self.assertEqual(remaining, [])
                finally:
                    session2.cleanup()
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_rolling_cache_hardening_proc_arrival_tmp_preservation_and_pins(self) -> None:
        # 1) Disabled disk cache accurately reports maxDiskMb=0, diskKind=None, no diskDir.
        sess_disabled = ew.EuxfelSession()
        try:
            stats = sess_disabled._cache_stats()
            self.assertEqual(stats["maxDiskMb"], 0)
            self.assertIsNone(stats["diskKind"])
            self.assertNotIn("diskDir", stats)
        finally:
            sess_disabled.cleanup()

        # 2) Rolling disk cache preserves active .tmp_* files during clear(), cleans stale .tmp_*,
        # and evicts .npz array blobs before .json metadata under pressure.
        with tempfile.TemporaryDirectory() as tmp:
            cache_dir = Path(tmp) / "rolling"
            dc = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=4096)
            dc.put_json("run_meta", ["k1"], {"v": 1, "active_sources": []})
            dc.put_array("frame", ["k1"], np.ones((16, 16), dtype=np.float32), {"summed_pulses": 1})
            dc.put_array("frame", ["k2"], np.ones((16, 16), dtype=np.float32), {"summed_pulses": 1})
            dc.put_array("frame", ["k3"], np.ones((16, 16), dtype=np.float32), {"summed_pulses": 1})
            dc.flush()
            dc._prune(cache_dir)
            # Metadata JSON must survive while older .npz blobs are evicted first.
            self.assertIsNotNone(dc.get_json("run_meta", ["k1"]))

            active_tmp = cache_dir / ".tmp_99999_12345_abcdef.npz"
            stale_tmp = cache_dir / ".tmp_99999_12345_000000.npz"
            active_tmp.write_bytes(b"in-flight")
            stale_tmp.write_bytes(b"crashed")
            old_ts = ew.time.time() - 600.0
            os.utime(stale_tmp, (old_ts, old_ts))
            dc.clear()
            self.assertTrue(active_tmp.exists(), "clear() must not delete concurrent active .tmp_ files")
            self.assertFalse(stale_tmp.exists(), "clear() should remove stale .tmp_ files")

        # 3) Newly arriving proc/ dir invalidates a settled raw-only data="all" entry immediately,
        # and transient pins protect active base_run_obj even when _run_cache_max == 1.
        orig_ed = ew.extra_data
        orig_find = ew._find_proposal_dir
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            raw_r20 = prop_dir / "raw" / "r0020"
            raw_r20.mkdir(parents=True)
            h5_raw = raw_r20 / "RAW-R0020-VAREX-S00000.h5"
            h5_raw.write_bytes(b"raw" * 16)
            old_ts = ew.time.time() - 600.0
            os.utime(h5_raw, (old_ts, old_ts))
            os.utime(raw_r20, (old_ts, old_ts))

            opened_runs: list[str] = []
            closed_flags: list[bool] = []

            class _CloseTrack:
                def __init__(self, idx: int) -> None:
                    self._idx = idx

                def close(self) -> None:
                    closed_flags[self._idx] = True

            def _fake_open_run(proposal=None, run=None, data="all"):
                idx = len(closed_flags)
                closed_flags.append(False)
                opened_runs.append(f"{run}:{data}")
                tids = [2000, 2001]
                inst = {
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(
                            tids, np.ones((2, 16, 16), dtype=np.float32), (16, 16)
                        )
                    }
                }
                if (prop_dir / "proc" / f"r{int(run):04d}").is_dir() and data != "raw":
                    inst["HED_IA1_JF500K3/DET/JNGFR03:daqOutput"] = {
                        "data.adc": _FakeKeyData(
                            tids, np.full((2, 1, 16, 16), 5.0, dtype=np.float32), (1, 16, 16)
                        )
                    }
                ro = _FakeRun(instrument=inst, control={})
                ro.files = [_CloseTrack(idx)]
                return ro

            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=_fake_open_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            ew._find_proposal_dir = lambda p: prop_dir
            session = ew.EuxfelSession()
            session._run_cache_max = 1
            try:
                r_raw_only = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 20, "data": "all"}
                )
                self.assertTrue(r_raw_only["ok"])
                self.assertEqual(len(r_raw_only["euxfel"]["sources"]), 1)

                # Now proc/r0020 arrives while the raw-only entry is still settled-fresh (< 30s).
                proc_r20 = prop_dir / "proc" / "r0020"
                proc_r20.mkdir(parents=True)
                (proc_r20 / "CORR-R0020-JNGFR03-S00000.h5").write_bytes(b"proc" * 16)

                r_with_proc = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 20, "data": "all"}
                )
                self.assertTrue(r_with_proc["ok"])
                self.assertFalse(r_with_proc["euxfel"]["cache"]["hit"])
                self.assertEqual(len(r_with_proc["euxfel"]["sources"]), 2)

                # Even with _run_cache_max=1, transient pin keeps base_run_obj open while
                # a companion alt-run opens during _sync_companion_configs.
                base_idx = len(closed_flags) - 1
                self.assertFalse(closed_flags[base_idx])
                session.handle({"op": "sync_config", "action": "add", "activeConfig": 1, "fromConfig": 0})
                r_cfg1 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 20,
                        "data": "raw",
                        "detector": "varex",
                    }
                )
                self.assertTrue(r_cfg1["ok"])
                session.handle({"op": "sync_config", "action": "select", "activeConfig": 0})
                r_step = session.handle({"op": "get_frame", "frame": 1})
                self.assertTrue(r_step["ok"])
                # Active run handle must NOT have been closed during companion sync!
                self.assertFalse(session.run_obj.files[0]._idx >= 0 and closed_flags[session.run_obj.files[0]._idx])
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_prefetch_frame_and_prefetch_run_warm_cache_without_mutating_state(self):
        varex_src = "HED_EXP_VAREX/CAM/1:daqOutput"
        varex_key = "data.image.pixels"
        varex_ds = f"{varex_src}::{varex_key}"
        jf_src = "HED_IA1_JF500K2/CORR/JNGFR03:daqOutput"
        jf_key = "data.adc"
        jf_ds = f"{jf_src}::{jf_key}"

        open_calls = []

        def _make_run(run_num, base_val):
            tids = [run_num * 100 + i for i in range(4)]
            v_arr = np.stack([np.full((32, 32), base_val + i, dtype=np.float32) for i in range(4)])
            j_arr = np.stack([np.full((24, 24), base_val * 2 + i, dtype=np.float32) for i in range(4)])
            return _FakeRun(
                {
                    varex_src: {varex_key: _FakeKeyData(tids, v_arr, (32, 32))},
                    jf_src: {jf_key: _FakeKeyData(tids, j_arr, (24, 24))},
                },
                {},
            )

        runs = {
            100: _make_run(100, 10.0),
            101: _make_run(101, 20.0),
            102: _make_run(102, 30.0),
        }

        def _fake_open_run(proposal, run, data="all"):
            open_calls.append((proposal, run, data))
            return runs[run]

        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            old_t = ew.time.time() - 600.0
            for r in (100, 101, 102):
                for sub, fname in (
                    ("raw", f"RAW-R{r:04d}-VAREX1-S00000.h5"),
                    ("proc", f"CORR-R{r:04d}-JNGFR03-S00000.h5"),
                ):
                    d = prop_dir / sub / f"r{r:04d}"
                    d.mkdir(parents=True, exist_ok=True)
                    f = d / fname
                    f.write_bytes(b"h5data")
                    os.utime(f, (old_t, old_t))
                    os.utime(d, (old_t, old_t))

            orig_ed = ew.extra_data
            orig_find = ew._find_proposal_dir
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=_fake_open_run,
                RunDirectory=lambda path: runs[100],
            )
            ew._find_proposal_dir = lambda _p: prop_dir
            session = ew.EuxfelSession()
            session._disk_cache = ew._RollingDiskCache(cache_dir=Path(tmp) / "disk-cache")
            try:
                r0 = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 100, "data": "all", "source": varex_ds, "activeConfig": 0}
                )
                self.assertTrue(r0["ok"])
                session.handle({"op": "sync_config", "action": "add", "fromIndex": 0, "newIndex": 1})
                r1 = session.handle(
                    {"op": "open_run", "proposal": 11658, "run": 100, "data": "all", "source": jf_ds, "activeConfig": 1}
                )
                self.assertTrue(r1["ok"])
                self.assertEqual(session.run_number, 100)
                self.assertEqual(session.current_frame, 0)
                npy_before = set(Path(session.tmp_dir).glob("*.npy")) if session.tmp_dir else set()

                # Prefetch next 2 trains on Run 100: must warm frame_cache for both configs
                # without mutating current_frame or writing temp .npy files.
                pf1 = session.handle({"op": "prefetch_frame", "frame": 1, "activeConfig": 1})
                pf2 = session.handle({"op": "prefetch_frame", "frame": 2, "activeConfig": 1})
                self.assertTrue(pf1["ok"] and pf1["prefetched"])
                self.assertTrue(pf2["ok"] and pf2["prefetched"])
                self.assertEqual(session.current_frame, 0)
                self.assertEqual(session.run_number, 100)
                self.assertIn((jf_ds, 10001, 0, "step"), session._frame_cache)
                self.assertIn((jf_ds, 10002, 0, "step"), session._frame_cache)
                self.assertIn((varex_ds, 10001, 0, "step"), session._frame_cache)
                self.assertIn((varex_ds, 10002, 0, "step"), session._frame_cache)
                npy_after_frames = set(Path(session.tmp_dir).glob("*.npy")) if session.tmp_dir else set()
                self.assertEqual(npy_before, npy_after_frames)

                # Prefetch next 2 runs (101, 102): must populate _run_cache without mutating
                # active run_number/current_frame/selected_source or writing .npy files.
                pr1 = session.handle({"op": "prefetch_run", "proposal": 11658, "run": 101, "data": "all", "activeConfig": 1})
                pr2 = session.handle({"op": "prefetch_run", "proposal": 11658, "run": 102, "data": "all", "activeConfig": 1})
                self.assertTrue(pr1["ok"] and pr1["prefetched"])
                self.assertTrue(pr2["ok"] and pr2["prefetched"])
                self.assertEqual(session.run_number, 100)
                self.assertEqual(session.current_frame, 0)
                self.assertEqual(session.selected_source, jf_ds)
                self.assertIn(("prop", 11658, 101, "all"), session._run_cache)
                self.assertIn(("prop", 11658, 102, "all"), session._run_cache)
                npy_after_runs = set(Path(session.tmp_dir).glob("*.npy")) if session.tmp_dir else set()
                self.assertEqual(npy_before, npy_after_runs)

                # Now stepping to Run 101 must be a 100% RAM cache hit with zero extra open_run calls!
                opens_before_step = len(open_calls)
                step_101 = session.handle({"op": "step_run", "direction": 1, "activeConfig": 1})
                self.assertTrue(step_101["ok"])
                self.assertTrue(step_101["euxfel"]["cache"]["hit"])
                self.assertEqual(len(open_calls), opens_before_step)

                # Standalone prefetch_run (dedicated background worker) warms the shared disk
                # cache without requiring an already-open run_obj and frees its RAM cache afterwards.
                bg_session = ew.EuxfelSession()
                bg_session._disk_cache = ew._RollingDiskCache(cache_dir=Path(tmp) / "disk-cache")
                try:
                    bg_res = bg_session.handle(
                        {
                            "op": "prefetch_run",
                            "standalone": True,
                            "proposal": 11658,
                            "run": 102,
                            "data": "all",
                            "source": jf_ds,
                            "activeConfig": 1,
                            "companions": [
                                {"configIndex": 0, "source": varex_ds, "data": "all"}
                            ],
                        }
                    )
                    self.assertTrue(bg_res["ok"] and bg_res["prefetched"])
                    self.assertEqual(len(bg_session._run_cache), 0)
                finally:
                    bg_session.cleanup()
            finally:
                session.cleanup()
                ew.extra_data = orig_ed
                ew._find_proposal_dir = orig_find

    def test_shared_shot_cache_isolates_shots_from_personal_browsing_and_survives_clear(self) -> None:
        import stat

        with tempfile.TemporaryDirectory() as tmp:
            personal_dir = Path(tmp) / "personal"
            shared_dir = Path(tmp) / "shared"
            user1 = ew.EuxfelSession()
            user1._disk_cache = ew._RollingDiskCache(
                cache_dir=personal_dir, max_bytes=32 * 1024 * 1024
            )
            user1._shared_cache = ew._RollingDiskCache(
                cache_dir=shared_dir, max_bytes=32 * 1024 * 1024, shared=True
            )
            user2 = ew.EuxfelSession()
            user2._disk_cache = ew._RollingDiskCache(
                cache_dir=Path(tmp) / "personal2", max_bytes=32 * 1024 * 1024
            )
            user2._shared_cache = ew._RollingDiskCache(
                cache_dir=shared_dir, max_bytes=32 * 1024 * 1024, shared=True
            )
            try:
                shot_arr = np.full((16, 16), 42.0, dtype=np.float32)
                browse_arr = np.full((16, 16), 7.0, dtype=np.float32)

                # Shareable shot + metadata write ONLY to shared_dir (0 bytes in personal_dir).
                user1._disk_put_json("run_meta", ["r1000"], {"v": 1, "active_sources": []}, shareable=True)
                user1._disk_put_array("frame", ["r1000", "shot1"], shot_arr, {"summed_pulses": 1}, shareable=True)
                # Non-shot frame browsing writes ONLY to personal_dir (never pollutes shared_dir).
                user1._disk_put_array("frame", ["r1000", "train5"], browse_arr, {"summed_pulses": 1}, shareable=False)
                user1._shared_cache.flush()
                user1._disk_cache.flush()

                shared_files = list(shared_dir.glob("*.npz")) + list(shared_dir.glob("*.json"))
                personal_files = list(personal_dir.glob("*.npz")) + list(personal_dir.glob("*.json"))
                self.assertEqual(len(shared_files), 2)
                self.assertEqual(len(personal_files), 1)

                # Shared entries are group-readable/writable (0o664).
                for f in shared_files:
                    mode = stat.S_IMODE(os.stat(f).st_mode)
                    self.assertTrue(mode & 0o040, f"expected group-readable mode on {f}, got {oct(mode)}")

                # User 2 with an empty personal cache gets instant hits on shared shot & metadata,
                # and does NOT see User 1's personal non-shot browsing frame.
                self.assertIsNotNone(user2._disk_get_json("run_meta", ["r1000"], shareable=True))
                hit = user2._disk_get_array("frame", ["r1000", "shot1"], shareable=True)
                self.assertIsNotNone(hit)
                self.assertEqual(float(hit[0][0, 0]), 42.0)
                self.assertIsNone(user2._disk_get_array("frame", ["r1000", "train5"], shareable=False))

                # User 1 clicking Clear Cache wipes personal_dir but leaves shared_dir intact!
                user1.handle({"op": "clear_cache"})
                self.assertEqual(list(personal_dir.glob("*.npz")), [])
                self.assertEqual(len(list(shared_dir.glob("*.npz"))), 1)
                self.assertIsNotNone(user2._disk_get_array("frame", ["r1000", "shot1"], shareable=True))
            finally:
                user1.cleanup()
                user2.cleanup()

    def test_shared_cache_auto_resolves_per_proposal_usr_shared_directory(self) -> None:
        orig_find = ew._find_proposal_dir
        orig_env = os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE")
        with tempfile.TemporaryDirectory() as tmp:
            prop_a = Path(tmp) / "p011658"
            prop_b = Path(tmp) / "p012345"
            (prop_a / "raw" / "r0100").mkdir(parents=True)
            (prop_a / "usr" / "Shared").mkdir(parents=True)
            (prop_b / "raw" / "r0200").mkdir(parents=True)
            (prop_b / "usr" / "Shared").mkdir(parents=True)

            ew._find_proposal_dir = lambda p: prop_a if int(p) == 11658 else prop_b
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "1"
            session = ew.EuxfelSession()
            session._disk_cache = ew._RollingDiskCache(
                cache_dir=Path(tmp) / "personal", max_bytes=32 * 1024 * 1024
            )
            session._shared_cache = None
            try:
                # Proposal A resolves to p011658/usr/Shared/dioptas-cache
                session._disk_put_json(
                    "run_meta",
                    ["propA", 100],
                    {"v": 1, "active_sources": []},
                    shareable=True,
                    run_dirs=[prop_a / "raw" / "r0100"],
                )
                for dc in session._all_disk_caches():
                    dc.flush()
                self.assertTrue((prop_a / "usr" / "Shared" / "dioptas-cache").is_dir())
                self.assertEqual(
                    len(list((prop_a / "usr" / "Shared" / "dioptas-cache").glob("*.json"))),
                    1,
                )
                self.assertFalse((prop_b / "usr" / "Shared" / "dioptas-cache").exists())

                # Switching to Proposal B resolves to p012345/usr/Shared/dioptas-cache
                session._disk_put_json(
                    "run_meta",
                    ["propB", 200],
                    {"v": 1, "active_sources": []},
                    shareable=True,
                    run_dirs=[prop_b / "raw" / "r0200"],
                )
                for dc in session._all_disk_caches():
                    dc.flush()
                self.assertTrue((prop_b / "usr" / "Shared" / "dioptas-cache").is_dir())
                self.assertEqual(
                    len(list((prop_b / "usr" / "Shared" / "dioptas-cache").glob("*.json"))),
                    1,
                )
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                if orig_env is None:
                    os.environ.pop("DIOPTAS_EUXFEL_DISK_CACHE", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = orig_env

    def test_get_latest_dark_matches_varex_and_preserves_session_state(self) -> None:
        sources = [
            {
                "dataset": "__lazy_proc__::varex",
                "source": "HED_EXP_VAREX1/DET/1:daqOutput",
                "detector": "varex",
                "label": "Varex 1",
                "lazyProc": True,
            },
            {
                "dataset": "HED_DET_JF500K1/DET/0:daqOutput::data.image.gain",
                "source": "HED_DET_JF500K1/DET/0:daqOutput",
                "detector": "jungfrau",
                "label": "Jungfrau JF500K1",
            },
            {
                "dataset": "HED_EXP_VAREX1/DET/1:daqOutput::data.image.pixels",
                "source": "HED_EXP_VAREX1/DET/1:daqOutput",
                "detector": "varex",
                "label": "Varex 1",
            },
        ]
        matched = ew.EuxfelSession._match_dark_source(
            sources, "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"
        )
        self.assertIsNotNone(matched)
        assert matched is not None
        self.assertEqual(matched["dataset"], "HED_EXP_VAREX1/DET/1:daqOutput::data.image.pixels")
        self.assertFalse(matched.get("lazyProc"))

        orig_find = ew._find_proposal_dir
        orig_list = ew._list_proposal_runs
        orig_ready = ew._run_dir_ready
        orig_extra = ew.extra_data
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0105").mkdir(parents=True)
            ew.extra_data = object()
            ew._find_proposal_dir = lambda p: prop_dir if int(p) == 11658 else None
            ew._list_proposal_runs = lambda *_a, **_kw: [
                {"run": 104, "path": str(prop_dir / "raw" / "r0104"), "archived": False},
                {"run": 105, "path": str(prop_dir / "raw" / "r0105"), "archived": False},
            ]
            ew._run_dir_ready = lambda *_a, **_kw: True

            session = ew.EuxfelSession()
            session.proposal = 11658
            session.run_number = 100
            session.selected_source = "EXISTING/JF::data"
            session.auto_dark = {"enabled": False, "frames": 5}
            session._browse_run_cursor[0] = (11658, "all")
            opened_runs: list[int] = []

            def fake_open_run(req: dict[str, object]) -> dict[str, object]:
                opened_runs.append(int(req["run"]))  # type: ignore[arg-type]
                session.sources = list(sources)
                session.run_number = int(req["run"])  # type: ignore[arg-type]
                return {"ok": True}

            dark_img = ew.np.full((4, 4), 17.5, dtype=ew.np.float32)
            session.open_run = fake_open_run  # type: ignore[method-assign]
            session._get_dark_frame = lambda _src: (dark_img, 8, "pre-shot")  # type: ignore[method-assign]
            try:
                res = session.handle(
                    {
                        "op": "get_latest_dark",
                        "activeConfig": 1,
                        "proposal": 11658,
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frames": 10,
                    }
                )
                self.assertEqual(res["ok"], True)
                self.assertEqual(opened_runs, [105])
                self.assertEqual(res["run"], 105)
                self.assertEqual(res["label"], "r0105")
                self.assertEqual(res["usedFrames"], 8)
                self.assertEqual(res["basis"], "pre-shot")
                loaded = ew.np.load(res["dataPath"])
                self.assertEqual(loaded.shape, (4, 4))
                self.assertAlmostEqual(float(loaded[0, 0]), 17.5)
                # Active worker state must remain untouched
                self.assertEqual(session.run_number, 100)
                self.assertEqual(session.selected_source, "EXISTING/JF::data")
                self.assertEqual(session.auto_dark, {"enabled": False, "frames": 5})
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew._list_proposal_runs = orig_list
                ew._run_dir_ready = orig_ready
                ew.extra_data = orig_extra

    def test_open_run_explicit_source_overrides_stale_detector_pref(self) -> None:
        orig_find = ew._find_proposal_dir
        orig_extra = ew.extra_data
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            for sub, count in (("raw", 1), ("proc", 10)):
                rdir = prop_dir / sub / "r0050"
                rdir.mkdir(parents=True)
                for idx in range(count):
                    (rdir / f"{sub.upper()}-R0050-DET-S{idx:05d}.h5").write_bytes(b"h5")

            tids = [5000, 5001, 5002]
            varex_kd = _FakeKeyData(
                tids, ew.np.full((3, 16, 16), 11.0, dtype=ew.np.float32), (16, 16)
            )
            jf_kd = _FakeKeyData(
                tids, ew.np.full((3, 16, 24), 22.0, dtype=ew.np.float32), (16, 24)
            )
            open_calls: list[str] = []

            def fake_open_run(proposal=None, run=None, data="all"):
                open_calls.append(str(data))
                if data == "raw":
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": varex_kd},
                        },
                        control={},
                    )
                return _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": varex_kd},
                        "HED_IA1_JF500K2/DET/JNGFR02:daqOutput": {"data.adc": jf_kd},
                    },
                    control={},
                )

            ew._find_proposal_dir = lambda p: prop_dir if int(p) == 11658 else None
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=fake_open_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            session = ew.EuxfelSession()
            try:
                res = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 50,
                        "data": "all",
                        "source": "HED_IA1_JF500K2/DET/JNGFR02:daqOutput::data.adc",
                        "detector": "varex",
                    }
                )
                self.assertTrue(res["ok"])
                self.assertEqual(
                    res["euxfel"]["selectedSource"],
                    "HED_IA1_JF500K2/DET/JNGFR02:daqOutput::data.adc",
                )
                # Explicit Jungfrau source must also avoid prefer_raw_fast skipping proc/
                self.assertEqual(open_calls, ["all"])
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew.extra_data = orig_extra

    def test_match_dark_source_never_mixes_varex_units_and_exact_run_fails_cleanly(self) -> None:
        varex1_only = [
            {
                "dataset": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                "source": "HED_EXP_VAREX/CAM/1:daqOutput",
                "detector": "varex",
                "label": "Varex 1",
            }
        ]
        self.assertIsNone(
            ew.EuxfelSession._match_dark_source(
                varex1_only, "HED_EXP_VAREX/CAM/2:output::image.pixels"
            )
        )

        orig_find = ew._find_proposal_dir
        orig_list = ew._list_proposal_runs
        orig_ready = ew._run_dir_ready
        orig_extra = ew.extra_data
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0104").mkdir(parents=True)
            (prop_dir / "raw" / "r0105").mkdir(parents=True)
            ew.extra_data = types.SimpleNamespace(__version__="test")
            ew._find_proposal_dir = lambda p: prop_dir if int(p) == 11658 else None
            ew._list_proposal_runs = lambda _pd, _dt, **_kw: [
                {"run": 104, "path": str(prop_dir / "raw" / "r0104"), "archived": False},
                {"run": 105, "path": str(prop_dir / "raw" / "r0105"), "archived": False},
            ]
            ew._run_dir_ready = lambda *_a, **_kw: True

            session = ew.EuxfelSession()
            session.proposal = 11658
            opened: list[int] = []

            def fake_open(req: dict[str, object]) -> dict[str, object]:
                r = int(req["run"])  # type: ignore[arg-type]
                opened.append(r)
                if r == 105:
                    session.sources = list(varex1_only)
                else:
                    session.sources = [
                        {
                            "dataset": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                            "source": "HED_EXP_VAREX/CAM/2:daqOutput",
                            "detector": "varex",
                            "label": "Varex 2",
                        }
                    ]
                session.run_number = r
                return {"ok": True}

            session.open_run = fake_open  # type: ignore[method-assign]
            session._get_dark_frame = lambda _src: (  # type: ignore[method-assign]
                ew.np.full((4, 4), 19.0, dtype=ew.np.float32),
                6,
                "pre-shot",
            )
            try:
                res = session.handle(
                    {
                        "op": "get_latest_dark",
                        "proposal": 11658,
                        "source": "HED_EXP_VAREX/CAM/2:output::image.pixels",
                    }
                )
                self.assertTrue(res["ok"])
                self.assertEqual(res["run"], 104)
                self.assertEqual(
                    res["source"], "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels"
                )
                self.assertIn(105, opened)
                self.assertIn(104, opened)

                # latest=False with exact run must NOT fall through to r0104
                exact_fail = session.handle(
                    {
                        "op": "get_latest_dark",
                        "proposal": 11658,
                        "run": 105,
                        "latest": False,
                        "source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                    }
                )
                self.assertFalse(exact_fail["ok"])
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew._list_proposal_runs = orig_list
                ew._run_dir_ready = orig_ready
                ew.extra_data = orig_extra

    def test_open_run_uses_source_hint_to_select_varex_unit(self) -> None:
        orig_find = ew._find_proposal_dir
        orig_extra = ew.extra_data
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0060").mkdir(parents=True)
            tids = [6000, 6001]
            v1 = _FakeKeyData(
                tids, ew.np.full((2, 16, 16), 1.0, dtype=ew.np.float32), (16, 16)
            )
            v2 = _FakeKeyData(
                tids, ew.np.full((2, 16, 16), 2.0, dtype=ew.np.float32), (16, 16)
            )
            fake_run = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": v1},
                    "HED_EXP_VAREX/CAM/2:daqOutput": {"data.image.pixels": v2},
                },
                control={},
            )
            ew._find_proposal_dir = lambda p: prop_dir if int(p) == 11658 else None
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=lambda proposal=None, run=None, data="all": fake_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            session = ew.EuxfelSession()
            try:
                res = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 60,
                        "data": "all",
                        "detector": "varex",
                        "sourceHint": "HED_EXP_VAREX/CAM/2:output::image.pixels",
                    }
                )
                self.assertTrue(res["ok"])
                self.assertEqual(
                    res["euxfel"]["selectedSource"],
                    "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                )
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew.extra_data = orig_extra

    def test_suspended_companion_skipped_for_proc_and_sync(self) -> None:
        orig_find = ew._find_proposal_dir
        orig_extra = ew.extra_data
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0070").mkdir(parents=True)
            tids = [7000, 7001]
            v1 = _FakeKeyData(
                tids, ew.np.full((2, 16, 16), 3.0, dtype=ew.np.float32), (16, 16)
            )
            fake_run = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": v1},
                    "HED_IA1_JF1/DET/JNGFR01:daqOutput": {"data.adc": v1},
                },
                control={},
            )
            ew._find_proposal_dir = lambda p: prop_dir if int(p) == 11658 else None
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=lambda proposal=None, run=None, data="all": fake_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            session = ew.EuxfelSession()
            try:
                r0 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 70,
                        "data": "all",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "activeConfig": 0,
                    }
                )
                self.assertTrue(r0["ok"])
                session.handle(
                    {"op": "sync_config", "action": "add", "fromIndex": 0, "newIndex": 1}
                )
                r1 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 70,
                        "data": "all",
                        "source": "HED_IA1_JF1/DET/JNGFR01:daqOutput::data.adc",
                        "activeConfig": 1,
                    }
                )
                self.assertTrue(r1["ok"])
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                session._suspended_configs = {1}
                self.assertFalse(session._any_companion_needs_proc())
                step = session.handle(
                    {
                        "op": "get_frame",
                        "frame": 1,
                        "activeConfig": 0,
                        "suspendedConfigs": [1],
                    }
                )
                self.assertTrue(step["ok"])
                self.assertEqual(step.get("companionFrames", []), [])
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew.extra_data = orig_extra

    def test_verify_shot_centers_persists_disk_cache_for_lazy_reopen(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            prop_dir = tmp_path / "p011658"
            raw_dir = prop_dir / "raw" / "r0700"
            raw_dir.mkdir(parents=True)
            (raw_dir / "RAW-R0700-VAREX01-S00000.h5").write_bytes(b"h5data")
            cache_dir = tmp_path / "cache"

            n_trains = 16
            tids = list(range(8000, 8000 + n_trains))
            rng = np.random.default_rng(42)
            frames = rng.normal(100.0, 2.0, size=(n_trains, 32, 32)).astype(np.uint16)
            frames[10] = (frames[10].astype(np.float32) + 80.0).astype(np.uint16)
            ppu_vals = [5.0] * 10 + [35.0] + [65.0] * (n_trains - 11)

            fake_run = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids, frames, (32, 32)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ()),
                    }
                },
            )
            open_calls = [0]

            def _open_run(proposal=None, run=None, data="all"):
                open_calls[0] += 1
                return fake_run

            orig_find = ew._find_proposal_dir
            orig_extra = ew.extra_data
            orig_env_enabled = os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE")
            orig_env_cache = os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE_DIR")
            orig_env_shared = os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE")
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "1"
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE_DIR"] = str(cache_dir)
            os.environ["DIOPTAS_EUXFEL_SHARED_CACHE"] = "0"
            ew._find_proposal_dir = lambda p: prop_dir if int(p) == 11658 else None
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=_open_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            s1 = ew.EuxfelSession()
            s2 = ew.EuxfelSession()
            try:
                req = {
                    "op": "open_run",
                    "proposal": 11658,
                    "run": 700,
                    "data": "raw",
                    "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    "pulsePicker": {
                        "enabled": True,
                        "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
                        "offset": 0,
                        "window": 0,
                        "check": True,
                    },
                }
                r1 = s1.handle(req)
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["trainId"], 8010)
                self.assertEqual(open_calls[0], 1)
                for dc in s1._all_disk_caches():
                    dc.flush()

                r2 = s2.handle(req)
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["trainId"], 8010)
                # Second fresh session must serve from Tier-2 disk cache without materializing extra_data.open_run.
                self.assertEqual(open_calls[0], 1)
                self.assertIsInstance(s2.run_obj, ew._LazyRunCollection)
                self.assertFalse(s2.run_obj.is_materialized())
                np.testing.assert_array_equal(np.load(r1["dataPath"]), np.load(r2["dataPath"]))
            finally:
                s1.cleanup()
                s2.cleanup()
                ew._find_proposal_dir = orig_find
                ew.extra_data = orig_extra
                if orig_env_enabled is None:
                    os.environ.pop("DIOPTAS_EUXFEL_DISK_CACHE", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = orig_env_enabled
                if orig_env_cache is None:
                    os.environ.pop("DIOPTAS_EUXFEL_DISK_CACHE_DIR", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_DISK_CACHE_DIR"] = orig_env_cache
                if orig_env_shared is None:
                    os.environ.pop("DIOPTAS_EUXFEL_SHARED_CACHE", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_SHARED_CACHE"] = orig_env_shared

    def test_trimmed_mean_dark_rejects_spikes_uint16_and_float_nan(self) -> None:
        import warnings as _warnings

        tids = list(range(9000, 9006))
        u16_stack = np.full((6, 16, 16), 100, dtype=np.uint16)
        u16_stack[2, 4, 5] = 50000  # positive spike
        u16_stack[3, 8, 9] = 1  # negative spike

        f32_stack = np.full((6, 16, 16), 10.0, dtype=np.float32)
        f32_stack[:, 0, 0] = np.nan  # permanently dead all-NaN pixel
        f32_stack[1, 1, 1] = np.nan  # single-frame NaN leaving 5 valid
        f32_stack[2, 1, 1] = 2000.0  # spike on pixel with 1 NaN
        f32_stack[0:3, 2, 2] = np.nan  # 3 valid frames
        f32_stack[4, 2, 2] = 999.0  # spike on pixel with 3 valid frames
        f32_stack[0:4, 3, 3] = np.nan  # 2 valid frames
        f32_stack[0:5, 4, 4] = np.nan  # 1 valid frame

        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        session = ew.EuxfelSession()
        try:
            session.auto_dark = {"enabled": True, "frames": 6}
            session.run_obj = _FakeRun(
                instrument={
                    "U16": {"data": _FakeKeyData(tids, u16_stack, (16, 16))},
                    "F32": {"data": _FakeKeyData(tids, f32_stack, (16, 16))},
                },
                control={},
            )
            session.selected_source = "U16::data"
            d_u16, used_u16, _ = session._get_dark_frame({"source": "U16", "key": "data"})
            self.assertEqual(used_u16, 6)
            self.assertAlmostEqual(float(d_u16[4, 5]), 100.0, delta=0.5)
            self.assertAlmostEqual(float(d_u16[8, 9]), 100.0, delta=0.5)

            session.selected_source = "F32::data"
            with _warnings.catch_warnings(record=True) as caught:
                _warnings.simplefilter("always", RuntimeWarning)
                d_f32, used_f32, _ = session._get_dark_frame({"source": "F32", "key": "data"})
            self.assertEqual([w for w in caught if issubclass(w.category, RuntimeWarning)], [])
            self.assertEqual(used_f32, 6)
            self.assertTrue(np.isnan(d_f32[0, 0]))
            self.assertAlmostEqual(float(d_f32[1, 1]), 10.0, delta=1e-4)
            self.assertAlmostEqual(float(d_f32[2, 2]), 10.0, delta=1e-4)
            self.assertAlmostEqual(float(d_f32[3, 3]), 10.0, delta=1e-4)
            self.assertAlmostEqual(float(d_f32[4, 4]), 10.0, delta=1e-4)
        finally:
            session.cleanup()
            ew.extra_data = orig_extra

    def test_fast_union_runs_caches_metadata_and_restores(self) -> None:
        class _CountingFA:
            def __init__(self, tag: str) -> None:
                self.tag = tag
                self.calls = 0

            def metadata(self) -> dict[str, object]:
                self.calls += 1
                return {"runNumber": 700, "tag": self.tag}

        class _MockDC:
            def __init__(self, files: list[_CountingFA]) -> None:
                self.files = files

            def union(self, other: "_MockDC") -> "_MockDC":
                # Simulate extra_data checking metadata many times across both collections.
                for _ in range(5):
                    for fa in self.files + other.files:
                        _ = fa.metadata()
                return _MockDC(self.files + other.files)

        fa1 = _CountingFA("a")
        fa2 = _CountingFA("b")
        merged = ew._fast_union_runs(_MockDC([fa1]), _MockDC([fa2]))
        self.assertEqual(len(merged.files), 2)
        self.assertEqual(fa1.calls, 1)
        self.assertEqual(fa2.calls, 1)
        self.assertNotIn("metadata", fa1.__dict__)
        self.assertNotIn("metadata", fa2.__dict__)
        # Subsequent direct call invokes the restored class method.
        _ = fa1.metadata()
        self.assertEqual(fa1.calls, 2)

    def test_xrd_only_discovery_skips_non_xrd_and_upgrades_lazy_other(self) -> None:
        tids = [100, 101, 102]
        varex_arr = np.full((3, 32, 32), 10, dtype=np.uint16)
        visar_arr = np.full((3, 32, 32), 20, dtype=np.uint16)
        ppu_vals = [5.0, 5.0, 5.0]
        probed_sources: list[str] = []

        class _TrackingRun(_FakeRun):
            def keys_for_source(self, source: str) -> list[str]:
                probed_sources.append(source)
                return super().keys_for_source(source)

        run = _TrackingRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, varex_arr, (32, 32))
                },
                "HED_EXP_VISAR/CAM/ARM_1_INTERF:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, visar_arr, (32, 32))
                },
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, ppu_vals, ())
                },
                "OTHER_PPU/MDL/UNUSED": {
                    "status.value": _FakeKeyData(tids, ppu_vals, ())
                },
            },
        )
        active, _, pp_pri, pp_oth = ew._discover_sources_from_run(
            run,
            data_type="all",
            include_pp=True,
            xrd_only=True,
            locked_pp_channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
        )
        self.assertEqual(probed_sources, ["HED_EXP_VAREX/CAM/1:daqOutput"])
        self.assertEqual(
            pp_pri,
            ["HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value"],
        )
        self.assertEqual(pp_oth, [])
        lazy_visar = next(s for s in active if "VISAR" in s["source"])
        self.assertTrue(lazy_visar.get("lazyOther"))
        self.assertTrue(lazy_visar["dataset"].startswith("__lazy_other__::"))

        # Selecting the lazyOther camera via get_frame expands it cleanly.
        session = ew.EuxfelSession()
        orig_find = ew._find_proposal_dir
        orig_extra = ew.extra_data
        ew._find_proposal_dir = lambda p: None
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            open_run=lambda proposal=None, run=None, data="all": run_obj_ref,
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        run_obj_ref = run
        try:
            res = session.handle(
                {
                    "op": "open_run",
                    "proposal": 11658,
                    "run": 700,
                    "data": "all",
                    "detector": "varex",
                    "detectorLock": True,
                    "pulsePicker": {
                        "enabled": False,
                        "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
                    },
                }
            )
            self.assertTrue(res["ok"])
            self.assertEqual(session.selected_source, "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels")
            lazy_ds = next(s["dataset"] for s in session.sources if "VISAR" in s["source"])
            self.assertTrue(lazy_ds.startswith("__lazy_other__::"))
            sw = session.handle({"op": "get_frame", "source": lazy_ds, "frame": 0})
            self.assertTrue(sw["ok"])
            self.assertEqual(
                sw["selectedSource"],
                "HED_EXP_VISAR/CAM/ARM_1_INTERF:daqOutput::data.image.pixels",
            )
            self.assertEqual(int(np.load(sw["dataPath"])[0, 0]), 20)
        finally:
            session.cleanup()
            ew._find_proposal_dir = orig_find
            ew.extra_data = orig_extra

    def test_locked_instrument_discovery_skips_unused_xrd_and_falls_back(self) -> None:
        tids = [100, 101, 102]
        varex1_arr = np.full((3, 32, 32), 11, dtype=np.uint16)
        varex2_arr = np.full((3, 32, 32), 22, dtype=np.uint16)
        jf_arr = np.full((3, 32, 32), 33.0, dtype=np.float32)
        probed: list[str] = []

        class _TrackingRun(_FakeRun):
            def keys_for_source(self, source: str) -> list[str]:
                probed.append(source)
                return super().keys_for_source(source)

        v1 = "HED_EXP_VAREX/CAM/1:daqOutput"
        v2 = "HED_EXP_VAREX/CAM/2:daqOutput"
        jf = "HED_DET_JF500K/CORR/JNGFR01:output"
        run = _TrackingRun(
            instrument={
                v1: {"data.image.pixels": _FakeKeyData(tids, varex1_arr, (32, 32))},
                v2: {"data.image.pixels": _FakeKeyData(tids, varex2_arr, (32, 32))},
                jf: {"image.data": _FakeKeyData(tids, jf_arr, (32, 32))},
            },
            control={},
        )

        # (a) Single locked Varex probes ONLY v1; v2 and jf become __lazy_other__::.
        active, _, _, _, sc, _ = ew._discover_sources_from_run(
            run,
            data_type="all",
            include_pp=False,
            xrd_only=True,
            locked_instrument_sources={v1},
            return_completeness=True,
        )
        self.assertEqual(probed, [v1])
        self.assertFalse(sc)
        v2_entry = next(s for s in active if s["source"] == v2)
        jf_entry = next(s for s in active if s["source"] == jf)
        self.assertTrue(v2_entry.get("lazyOther"))
        self.assertTrue(jf_entry.get("lazyOther"))

        # (b) 2-detector locked setup (2x Varex) probes both locked sources; jf stays lazy.
        probed.clear()
        active2, _, _, _, sc2, _ = ew._discover_sources_from_run(
            run,
            data_type="all",
            include_pp=False,
            xrd_only=True,
            locked_instrument_sources={v1, v2},
            return_completeness=True,
        )
        self.assertEqual(sorted(probed), sorted([v1, v2]))
        self.assertFalse(sc2)
        self.assertFalse(next(s for s in active2 if s["source"] == v2).get("lazyOther"))
        self.assertTrue(next(s for s in active2 if s["source"] == jf).get("lazyOther"))

        # (c) Empty locked detector falls back to full XRD scan with no duplicate empty entries.
        empty_arr = np.empty((0, 32, 32), dtype=np.uint16)
        run_empty = _TrackingRun(
            instrument={
                v1: {"data.image.pixels": _FakeKeyData([], empty_arr, (32, 32))},
                v2: {"data.image.pixels": _FakeKeyData(tids, varex2_arr, (32, 32))},
            },
            control={},
        )
        probed.clear()
        act_fb, emp_fb, _, _, sc_fb, _ = ew._discover_sources_from_run(
            run_empty,
            data_type="all",
            include_pp=False,
            xrd_only=True,
            locked_instrument_sources={v1},
            return_completeness=True,
        )
        self.assertEqual(probed, [v1, v2])
        self.assertTrue(sc_fb)
        self.assertEqual([s["source"] for s in act_fb], [v2])
        self.assertEqual([s["source"] for s in emp_fb], [v1])

        # (d) Cached incomplete entry rejects unrelated explicit detector request.
        session = ew.EuxfelSession()
        try:
            entry = ew._RunCacheEntry(
                key=("p11658", 1, "all"),
                run_obj=run,
                run_dirs=[],
                snapshot=None,
                active_sources=active,
                empty_sources=[],
                pp_priority=[],
                pp_other=[],
                sources_complete=False,
                pp_complete=True,
            )
            ok_v, _ = session._cached_entry_satisfies_request(
                entry,
                force_full_discover=False,
                requested_source=f"{v1}::data.image.pixels",
                requested_detector="",
                detector_lock=True,
                companion_sources=[],
                pp_enabled=False,
                requested_pp_channel="",
                companion_pp_channels=[],
            )
            ok_jf, _ = session._cached_entry_satisfies_request(
                entry,
                force_full_discover=False,
                requested_source=f"{v1}::data.image.pixels",
                requested_detector="jungfrau",
                detector_lock=True,
                companion_sources=[],
                pp_enabled=False,
                requested_pp_channel="",
                companion_pp_channels=[],
            )
            self.assertTrue(ok_v)
            self.assertFalse(ok_jf)
        finally:
            session.cleanup()

    def test_wave8_codex_h1_h2_m1_m4_m5_l5(self) -> None:
        tids = [100, 101, 102, 103]
        v1 = "HED_EXP_VAREX/CAM/1:daqOutput"
        v2 = "HED_EXP_VAREX/CAM/2:daqOutput"
        jf1 = "HED_DET_JF500K/CORR/JNGFR01:output"
        jf2 = "HED_DET_JF500K/CORR/JNGFR02:output"
        v1_arr = np.full((4, 16, 16), 100, dtype=np.uint16)
        v2_arr = np.full((4, 16, 16), 200, dtype=np.uint16)
        jf1_arr = np.full((4, 16, 16), 12.0, dtype=np.float32)
        jf2_arr = np.full((4, 16, 16), 24.0, dtype=np.float32)
        pp_vals = [5.0, 5.0, 5.0, 35.0]
        run = _FakeRun(
            instrument={
                v1: {"data.image.pixels": _FakeKeyData(tids, v1_arr, (16, 16))},
                v2: {"data.image.pixels": _FakeKeyData(tids, v2_arr, (16, 16))},
                jf1: {"image.data": _FakeKeyData(tids, jf1_arr, (16, 16))},
                jf2: {"image.data": _FakeKeyData(tids, jf2_arr, (16, 16))},
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, pp_vals, ())
                }
            },
        )
        orig_find = ew._find_proposal_dir
        orig_extra = ew.extra_data
        ew._find_proposal_dir = lambda p: None
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            open_run=lambda proposal=None, run_num=None, data="all", **kw: run,
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        session = ew.EuxfelSession()
        try:
            # H1: Open raw Varex 1 with Auto Dark ON, then switch to lazy calibrated Jungfrau 01.
            r_v1 = session.handle(
                {
                    "op": "open_run",
                    "proposal": 11658,
                    "run": 900,
                    "data": "all",
                    "source": f"{v1}::data.image.pixels",
                    "detectorLock": True,
                    "pulsePicker": {"enabled": True, "check": False},
                    "autoDark": {"enabled": True, "frames": 3},
                }
            )
            self.assertTrue(r_v1["ok"])
            self.assertTrue(r_v1["euxfel"]["autoDark"]["enabled"])
            lazy_jf1 = next(s["dataset"] for s in session.sources if s["source"] == jf1)
            self.assertTrue(lazy_jf1.startswith("__lazy_other__::"))

            r_jf1 = session.handle({"op": "get_frame", "source": lazy_jf1, "frame": 0})
            self.assertTrue(r_jf1["ok"])
            self.assertEqual(r_jf1["selectedSource"], f"{jf1}::image.data")
            self.assertFalse(r_jf1["euxfel"]["autoDark"]["enabled"])
            self.assertEqual(r_jf1["euxfel"]["autoDark"]["usedFrames"], 0)
            self.assertAlmostEqual(float(np.load(r_jf1["dataPath"])[0, 0]), 12.0, places=3)

            # H2: With Varex 1 loaded on a fresh incomplete run, sourceHint selects Varex 2.
            session2 = ew.EuxfelSession()
            try:
                r_init = session2.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 901,
                        "data": "all",
                        "source": f"{v1}::data.image.pixels",
                        "detectorLock": True,
                    }
                )
                self.assertTrue(r_init["ok"])
                r_hint = session2.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 901,
                        "data": "all",
                        "detector": "varex",
                        "sourceHint": f"{v2}::data.image.pixels",
                        "detectorLock": True,
                    }
                )
                self.assertTrue(r_hint["ok"])
                self.assertEqual(r_hint["selectedSource"], f"{v2}::data.image.pixels")

                # M1: Active Varex 2 + companion Varex 1 still discovers requested detector="jungfrau".
                session2.handle({"op": "sync_config", "action": "add", "fromIndex": 0, "newIndex": 1})
                session2.config_states[0]["selected_source"] = f"{v1}::data.image.pixels"
                r_req_jf = session2.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 902,
                        "data": "all",
                        "detector": "jungfrau",
                        "detectorLock": True,
                    }
                )
                self.assertTrue(r_req_jf["ok"])
                self.assertIn("JNGFR", r_req_jf["selectedSource"])

                # M5: Selecting an old remembered __lazy_other__:: identifier after expansion works.
                r_lazy_after = session2.handle(
                    {"op": "get_frame", "source": f"__lazy_other__::{jf2}", "frame": 0}
                )
                self.assertTrue(r_lazy_after["ok"])
                self.assertEqual(r_lazy_after["selectedSource"], f"{jf2}::image.data")

                # L5: Incomplete cache rejects explicit detector="xrd" when only varex is real.
                entry = ew._RunCacheEntry(
                    key=("p11658", 903, "all"),
                    run_obj=run,
                    run_dirs=[],
                    snapshot=None,
                    active_sources=[
                        {
                            "dataset": f"{v1}::data.image.pixels",
                            "source": v1,
                            "key": "data.image.pixels",
                            "detector": "varex",
                            "category": "xrd",
                            "calibrated": False,
                        }
                    ],
                    empty_sources=[],
                    pp_priority=[],
                    pp_other=[],
                    sources_complete=False,
                    pp_complete=True,
                )
                ok_xrd, _ = session2._cached_entry_satisfies_request(
                    entry,
                    force_full_discover=False,
                    requested_source="",
                    requested_detector="xrd",
                    detector_lock=True,
                    companion_sources=[],
                    pp_enabled=False,
                    requested_pp_channel="",
                    companion_pp_channels=[],
                )
                self.assertFalse(ok_xrd)
                ok_empty, _ = session2._cached_entry_satisfies_request(
                    entry,
                    force_full_discover=False,
                    requested_source="",
                    requested_detector="",
                    detector_lock=True,
                    companion_sources=[],
                    pp_enabled=False,
                    requested_pp_channel="",
                    companion_pp_channels=[],
                )
                self.assertFalse(ok_empty)
            finally:
                session2.cleanup()
        finally:
            session.cleanup()
            ew._find_proposal_dir = orig_find
            ew.extra_data = orig_extra

    def test_wave8_codex_m2_m3_raw_fast_other_proc_unlock_and_companion_mode(self) -> None:
        tids = [100, 101]
        v1 = "HED_EXP_VAREX/CAM/1:daqOutput"
        v2 = "HED_EXP_VAREX/CAM/2:daqOutput"
        eiger = "HED_DET_EIGER/CORR/EIGER:output"
        v1_arr = np.full((2, 16, 16), 10, dtype=np.uint16)
        v2_arr = np.full((2, 16, 16), 20, dtype=np.uint16)
        eiger_arr = np.full((2, 16, 16), 30.0, dtype=np.float32)

        raw_run = _FakeRun(
            instrument={
                v1: {"data.image.pixels": _FakeKeyData(tids, v1_arr, (16, 16))},
                v2: {"data.image.pixels": _FakeKeyData(tids, v2_arr, (16, 16))},
            },
            control={},
        )
        all_run = _FakeRun(
            instrument={
                v1: {"data.image.pixels": _FakeKeyData(tids, v1_arr, (16, 16))},
                v2: {"data.image.pixels": _FakeKeyData(tids, v2_arr, (16, 16))},
                eiger: {"image.data": _FakeKeyData(tids, eiger_arr, (16, 16))},
            },
            control={},
        )
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            raw_dir = prop_dir / "raw" / "r0910"
            proc_dir = prop_dir / "proc" / "r0910"
            raw_dir.mkdir(parents=True)
            proc_dir.mkdir(parents=True)
            (raw_dir / "RAW-R0910-VAREX1-S00000.h5").write_bytes(b"")
            (raw_dir / "RAW-R0910-VAREX2-S00000.h5").write_bytes(b"")
            (proc_dir / "CORR-R0910-EIGER-S00000.h5").write_bytes(b"")

            orig_find = ew._find_proposal_dir
            orig_extra = ew.extra_data
            ew._find_proposal_dir = lambda p: prop_dir
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                open_run=lambda proposal=None, run=None, data="all", **kw: raw_run if data == "raw" else all_run,
                RunDirectory=lambda path: raw_run if "/raw/" in str(path) else all_run,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            session = ew.EuxfelSession()
            try:
                # M2: Single processed Eiger file stays visible as __lazy_proc__::EIGER on raw-fast.
                r0 = session.handle(
                    {
                        "op": "open_run",
                        "proposal": 11658,
                        "run": 910,
                        "data": "all",
                        "source": f"{v1}::data.image.pixels",
                        "detectorLock": True,
                    }
                )
                self.assertTrue(r0["ok"])
                self.assertEqual(session._loaded_data_type, "raw")
                self.assertTrue(
                    any(s["dataset"] == "__lazy_proc__::EIGER" for s in session.sources)
                )

                # M3: Adding a second Varex companion (both data="all") and stepping on raw-fast
                # preserves companion saved data_type == "all".
                session.handle({"op": "sync_config", "action": "add", "fromIndex": 0, "newIndex": 1})
                r_v2 = session.handle(
                    {"op": "get_frame", "source": f"{v2}::data.image.pixels", "frame": 0}
                )
                self.assertTrue(r_v2["ok"])
                session.handle({"op": "sync_config", "action": "select", "index": 0})
                r_sync = session.handle({"op": "get_frame", "frame": 1})
                self.assertTrue(r_sync["ok"])
                self.assertEqual(session.config_states[1]["data_type"], "all")

                # M2: Unlocking detectorLock reopens data="all" so Eiger becomes a real source.
                r_unlock = session.handle({"op": "configure", "detectorLock": False})
                self.assertTrue(r_unlock["ok"])
                self.assertEqual(session._loaded_data_type, "all")
                self.assertTrue(
                    any(s["source"] == eiger and not s.get("lazyProc") for s in session.sources)
                )
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew.extra_data = orig_extra

    def test_first_shot_tid_cached_and_shared_dark_probe_and_mt_trim(self) -> None:
        n_trains = 20
        tids = list(range(10000, 10000 + n_trains))
        rng = np.random.default_rng(123)
        frames = rng.normal(100.0, 2.0, size=(n_trains, 32, 32)).astype(np.uint16)
        frames[5, 3, 4] = 40000  # spike inside pre-shot dark window
        frames[14] = (frames[14].astype(np.float32) + 120.0).astype(np.uint16)  # shot
        ppu_vals = [5.0] * 14 + [35.0] + [65.0] * (n_trains - 15)

        det_reads = [0]
        ppu_reads = [0]

        class _CountingKeyData(_FakeKeyData):
            def __init__(self, *args, counter: list[int], **kwargs) -> None:
                super().__init__(*args, **kwargs)
                self._counter = counter

            def ndarray(self) -> np.ndarray:
                self._counter[0] += 1
                return super().ndarray()

            def select_trains(self, selector):
                self._counter[0] += 1
                return super().select_trains(selector)

        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _CountingKeyData(
                        tids, frames, (32, 32), counter=det_reads
                    )
                }
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _CountingKeyData(
                        tids, ppu_vals, (), counter=ppu_reads
                    )
                }
            },
        )
        orig_find = ew._find_proposal_dir
        orig_extra = ew.extra_data
        ew._find_proposal_dir = lambda p: None
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            open_run=lambda proposal=None, run=None, data="all": fake_run,
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        session = ew.EuxfelSession()
        try:
            res = session.handle(
                {
                    "op": "open_run",
                    "proposal": 11658,
                    "run": 700,
                    "data": "all",
                    "detector": "varex",
                    "pulsePicker": {
                        "enabled": True,
                        "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
                        "offset": 0,
                        "window": 0,
                        "check": True,
                    },
                    "autoDark": {"enabled": True, "frames": 8},
                }
            )
            self.assertTrue(res["ok"])
            self.assertEqual(res["euxfel"]["trainId"], 10014)
            self.assertEqual(res["euxfel"]["autoDark"]["usedFrames"], 8)
            # Only 1 PPU ndarray() read (cached for _first_shot_train_id) and 1 detector
            # select_trains() read (shared dark + probe)!
            self.assertEqual(ppu_reads[0], 1)
            self.assertEqual(det_reads[0], 1)
        finally:
            session.cleanup()
            ew._find_proposal_dir = orig_find
            ew.extra_data = orig_extra

        # Also verify multi-threaded trimmed mean matches single-threaded bit-for-bit.
        big_stack = rng.integers(0, 4000, size=(6, 1024, 1024), dtype=np.uint16)  # 6.3M elems >= 4M
        big_stack[2, 10, 20] = 60000
        big_stack[4, 30, 40] = 0
        ref_s = big_stack.sum(axis=0, dtype=np.float32)
        ref = ((ref_s - big_stack.max(axis=0) - big_stack.min(axis=0)) / np.float32(4.0)).astype(
            np.float32, copy=False
        )
        orig_extra2 = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        s_mt = ew.EuxfelSession()
        try:
            s_mt.auto_dark = {"enabled": True, "frames": 6}
            s_mt.run_obj = _FakeRun(
                instrument={
                    "BIG": {
                        "data": _FakeKeyData(list(range(6)), big_stack, (1024, 1024))
                    }
                },
                control={},
            )
            s_mt.selected_source = "BIG::data"
            got, used, _ = s_mt._get_dark_frame({"source": "BIG", "key": "data"})
            self.assertEqual(used, 6)
            np.testing.assert_array_equal(got, ref)
        finally:
            s_mt.cleanup()
            ew.extra_data = orig_extra2

    def test_wave3_shared_dark_dup_tids_fallback_and_memory_hygiene(self) -> None:
        # H1: duplicate train IDs in returned sub_tids must NOT populate _probed_dark_planes.
        # M3: owned dark copy must not retain parent probe array base; cleared on cache hit/error.
        # M4: combined probe+dark failure falls back to probe-only read.
        rng = np.random.default_rng(7)
        tids = list(range(100, 114))
        frames = rng.integers(100, 120, size=(14, 16, 16), dtype=np.uint16)
        frames[10:] = 2000  # shot at tid 110

        class _DupTidKD(_FakeKeyData):
            def select_trains(self, selector):
                ids = list(selector)
                sub = super().select_trains(ids)
                orig_coords = sub.train_id_coordinates
                # Force a duplicate train ID in the returned coordinates for combined read.
                sub.train_id_coordinates = lambda: (
                    [ids[0]] + list(orig_coords())[:-1] if len(ids) > 6 else orig_coords()
                )
                return sub

        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        session = ew.EuxfelSession()
        try:
            session.auto_dark = {"enabled": True, "frames": 6}
            session.selected_source = "DET::data"
            session.sources = [
                {
                    "dataset": "DET::data",
                    "source": "DET",
                    "key": "data",
                    "shape": [16, 16],
                    "dtype": "uint16",
                    "pulsesPerEntry": 1,
                }
            ]
            kd = _DupTidKD(tids, frames, (16, 16))
            tc = {t: 1 for t in tids}
            session._verify_shot_centers(kd, tids, tc, [(110, 1)], "PP::v", 0)
            self.assertEqual(len(session._probed_dark_planes), 0)

            # Valid unique combined read stores an owned contiguous copy (no parent base).
            kd_ok = _FakeKeyData(tids, frames, (16, 16))
            session._shot_check_cache.clear()
            session._verify_shot_centers(kd_ok, tids, tc, [(110, 1)], "PP::v", 0)
            self.assertEqual(len(session._probed_dark_planes), 1)
            stored_dark = next(iter(session._probed_dark_planes.values()))
            self.assertIsNone(stored_dark.base)

            # Dark cache hit clears _probed_dark_planes.
            session.run_obj = _FakeRun(instrument={"DET": {"data": kd_ok}}, control={})
            session._dark_cache[("DET::data", 6, "", 0, "trimmed_mean_v2")] = (
                np.zeros((16, 16), dtype=np.float32),
                6,
                "first",
            )
            session._get_dark_frame({"source": "DET", "key": "data"})
            self.assertEqual(len(session._probed_dark_planes), 0)

            # Combined probe+dark failure falls back to probe-only read.
            calls = []

            class _FlakyCombinedKD(_FakeKeyData):
                def select_trains(self, selector):
                    ids = list(selector)
                    calls.append(len(ids))
                    if len(ids) > 8:
                        raise RuntimeError("corrupt dark slice")
                    return super().select_trains(ids)

            session._shot_check_cache.clear()
            session._dark_cache.clear()
            res = session._verify_shot_centers(
                _FlakyCombinedKD(tids, frames, (16, 16)),
                tids,
                tc,
                [(110, 1)],
                "PP::v",
                0,
            )
            self.assertTrue(any(r["verified"] for r in res))
            self.assertGreaterEqual(len(calls), 2)
        finally:
            session.cleanup()
            ew.extra_data = orig_extra

    def test_wave3_first_shot_tid_unexpanded_and_frame_idx_v2(self) -> None:
        # H2: check=False + window > 0 must cache unexpanded first_shot_tid and frame_idx v=2.
        tids = list(range(500, 512))
        frames = np.full((12, 8, 8), 100, dtype=np.uint16)
        pp_vals = [0.0] * 6 + [100.0] * 6  # transition at tid 506
        orig_extra = ew.extra_data
        orig_env = (
            os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE"),
            os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "1"
            os.environ["DIOPTAS_EUXFEL_SHARED_CACHE"] = "0"
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            session = ew.EuxfelSession()
            session._disk_cache = ew._RollingDiskCache(Path(tmp) / "cache", max_bytes=10_000_000)
            try:
                fake_run = _FakeRun(
                    instrument={"D": {"img": _FakeKeyData(tids, frames, (8, 8))}},
                    control={"PP": {"v": _FakeKeyData(tids, np.array(pp_vals), ())}},
                )
                session.run_obj = fake_run
                session.run_dir = Path(tmp) / "r0001"
                session.sources = [
                    {
                        "dataset": "D::img",
                        "source": "D",
                        "key": "img",
                        "shape": [8, 8],
                        "dtype": "uint16",
                        "pulsesPerEntry": 1,
                    }
                ]
                session.selected_source = "D::img"
                session.pp_channels = ["PP::v"]
                session.pp_config = {
                    "enabled": True,
                    "channel": "PP::v",
                    "offset": 0,
                    "window": 2,
                    "check": False,
                }
                session._rebuild_frame_index()
                # Window=2 expands shot tids to [504..508], but first_shot_tid must stay 506!
                self.assertEqual(session._first_shot_tid_cache[("PP::v", 0)], 506)
                self.assertEqual(session.frame_entries[0][0], 504)
                # Also verify legacy v=1 disk cache entries are ignored and rebuilt.
                session._frame_index_cache.clear()
                session._first_shot_tid_cache.clear()
                scope = session._disk_cache_scope()
                disk_key = [scope, "D::img", "step", True, "PP::v", 0, 2, False]
                session._disk_put_json(
                    "frame_idx",
                    disk_key,
                    {"v": 1, "entries": [[504, None, 1, 1]], "first_shot_tid": 504},
                    shareable=True,
                )
                session._rebuild_frame_index()
                self.assertEqual(session._first_shot_tid_cache[("PP::v", 0)], 506)
            finally:
                session.cleanup()
                ew.extra_data = orig_extra
                for k, v in zip(("DIOPTAS_EUXFEL_DISK_CACHE", "DIOPTAS_EUXFEL_SHARED_CACHE"), orig_env):
                    if v is None:
                        os.environ.pop(k, None)
                    else:
                        os.environ[k] = v

    def test_wave3_trimmed_mean_unified_streaming_inf_and_exact_n(self) -> None:
        # H3: n=3 rejects BOTH single positive and negative outliers (exact median).
        # H4+L1: serial, threaded, and multi-chunk streaming match bit-for-bit for n=5,7,9.
        # L2: float dark containing +/-inf and NaN excludes both cleanly.
        orig_extra = ew.extra_data
        orig_chunk = ew._DARK_CHUNK_TRAINS
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            # n=3 positive and negative spike rejection
            s3 = np.array([[[10.0]], [[11.0]], [[999.0]]], dtype=np.float32)
            s3n = np.array([[[-999.0]], [[10.0]], [[11.0]]], dtype=np.float32)
            for stack, expected in ((s3, 11.0), (s3n, 10.0)):
                sess = ew.EuxfelSession()
                sess.auto_dark = {"enabled": True, "frames": 3}
                sess.selected_source = "D::v"
                sess.run_obj = _FakeRun(
                    instrument={"D": {"v": _FakeKeyData([0, 1, 2], stack, (1, 1))}},
                    control={},
                )
                got, used, _ = sess._get_dark_frame({"source": "D", "key": "v"})
                self.assertEqual(used, 3)
                self.assertEqual(float(got[0, 0]), expected)
                sess.cleanup()

            # L2: +/-inf and NaN excluded without producing NaN via inf - inf
            sinf = np.array(
                [[[np.inf]], [[-np.inf]], [[np.nan]], [[10.0]], [[12.0]], [[14.0]], [[100.0]]],
                dtype=np.float32,
            )
            sess_i = ew.EuxfelSession()
            sess_i.auto_dark = {"enabled": True, "frames": 7}
            sess_i.selected_source = "D::v"
            sess_i.run_obj = _FakeRun(
                instrument={"D": {"v": _FakeKeyData(list(range(7)), sinf, (1, 1))}},
                control={},
            )
            got_i, used_i, _ = sess_i._get_dark_frame({"source": "D", "key": "v"})
            self.assertEqual(used_i, 7)
            # Finite values are [10, 12, 14, 100]; drop min=10 and max=100 -> mean(12, 14) = 13.0
            self.assertAlmostEqual(float(got_i[0, 0]), 13.0, places=5)
            sess_i.cleanup()

            # H4+L1: serial vs multi-chunk streaming bit-for-bit equality for n=5, 7, 9
            rng = np.random.default_rng(123)
            for n in (5, 7, 9):
                arr = rng.integers(50, 500, size=(n, 16, 16), dtype=np.uint16)
                arr[0, 0, 0] = 60000
                arr[n - 1, 1, 1] = 0
                ref = (
                    (
                        arr.sum(axis=0, dtype=np.float64)
                        - arr.max(axis=0).astype(np.float64)
                        - arr.min(axis=0).astype(np.float64)
                    )
                    / float(n - 2)
                ).astype(np.float32)
                for chunk_sz in (n, 2):
                    ew._DARK_CHUNK_TRAINS = chunk_sz
                    sess_c = ew.EuxfelSession()
                    sess_c.auto_dark = {"enabled": True, "frames": n}
                    sess_c.selected_source = "D::v"
                    sess_c.run_obj = _FakeRun(
                        instrument={"D": {"v": _FakeKeyData(list(range(n)), arr, (16, 16))}},
                        control={},
                    )
                    got_c, used_c, _ = sess_c._get_dark_frame({"source": "D", "key": "v"})
                    self.assertEqual(used_c, n)
                    np.testing.assert_array_equal(got_c, ref)
                    sess_c.cleanup()
        finally:
            ew._DARK_CHUNK_TRAINS = orig_chunk
            ew.extra_data = orig_extra

    def test_wave3_incomplete_cache_upgrades_sources_and_pp(self) -> None:
        # H5 & H6: incomplete cached entry (sources_complete=False, pp_complete=False)
        # upgrades when detectorLock=False or another PP channel is requested.
        tids = list(range(10, 14))
        frames = np.full((4, 16, 16), 50, dtype=np.uint16)
        pp_vals = np.array([0.0, 0.0, 100.0, 100.0])
        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames, (16, 16))
                },
                "HED_EXP_CAM/CAM/DIAG:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames, (16, 16))
                },
            },
            control={
                "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                    "rotor.targetPosition.value": _FakeKeyData(tids, pp_vals, ()),
                    "shutter.open.value": _FakeKeyData(tids, pp_vals, ()),
                }
            },
        )
        orig_extra = ew.extra_data
        orig_find = ew._find_proposal_dir
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0001").mkdir(parents=True)
            (prop_dir / "raw" / "r0001" / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"v")
            ew._find_proposal_dir = lambda p, root=None: prop_dir
            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                open_run=lambda proposal, run, data="all": fake_run,
            )
            session = ew.EuxfelSession()
            try:
                r1 = session.open_run(
                    {
                        "proposal": 11658,
                        "run": 1,
                        "data": "raw",
                        "detector": "varex",
                        "detectorLock": True,
                        "pulsePicker": {
                            "enabled": True,
                            "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
                        },
                    }
                )
                self.assertTrue(r1["ok"])
                entry = session._active_run_entry
                self.assertFalse(entry.sources_complete)
                self.assertFalse(entry.pp_complete)

                # H6: requesting the other PP channel expands pp_complete instead of disabling PP.
                r2 = session.open_run(
                    {
                        "proposal": 11658,
                        "run": 1,
                        "data": "raw",
                        "detector": "varex",
                        "detectorLock": True,
                        "pulsePicker": {
                            "enabled": True,
                            "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::shutter.open.value",
                        },
                    }
                )
                self.assertTrue(r2["ok"])
                self.assertTrue(r2["euxfel"]["pulsePicker"]["enabled"])
                self.assertTrue(session._active_run_entry.pp_complete)

                # H5: detectorLock=False expands sources_complete.
                r3 = session.open_run(
                    {
                        "proposal": 11658,
                        "run": 1,
                        "data": "raw",
                        "detectorLock": False,
                    }
                )
                self.assertTrue(r3["ok"])
                self.assertTrue(session._active_run_entry.sources_complete)
                self.assertFalse(
                    any(s["dataset"].startswith("__lazy_other__::") for s in r3["euxfel"]["sources"])
                )
            finally:
                session.cleanup()
                ew._find_proposal_dir = orig_find
                ew.extra_data = orig_extra

    def test_wave3_lazy_other_path_open_and_atomic_failure(self) -> None:
        # H7 & M8: __lazy_other__:: works on path-opened runs (proposal=None)
        # and leaves worker state intact if target fails to resolve.
        tids = [1, 2]
        frames = np.full((2, 16, 16), 25, dtype=np.uint16)
        fake_run = _FakeRun(
            instrument={
                "HED_EXP_VAREX/CAM/1:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames, (16, 16))
                },
                "HED_EXP_CAM/CAM/DIAG:daqOutput": {
                    "data.image.pixels": _FakeKeyData(tids, frames, (16, 16))
                },
            },
            control={},
        )
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        session = ew.EuxfelSession()
        try:
            session.run_obj = fake_run
            session.proposal = None
            session.run_number = None
            session._loaded_data_type = "raw"
            session.data_type = "all"
            lazy_proc_entry = {
                "dataset": "__lazy_proc__::JNGFR01",
                "source": "JNGFR01",
                "key": "",
                "label": "Jungfrau (proc)",
                "detector": "jungfrau",
                "category": "xrd",
                "shape": [0, 0],
                "pulsesPerEntry": 1,
                "frames": 1,
                "dtype": "float32",
                "calibrated": True,
                "lazyProc": True,
            }
            session.sources = [
                {
                    "dataset": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    "source": "HED_EXP_VAREX/CAM/1:daqOutput",
                    "key": "data.image.pixels",
                    "label": "Varex",
                    "detector": "varex",
                    "category": "xrd",
                    "shape": [8, 8],
                    "pulsesPerEntry": 1,
                    "frames": 2,
                    "dtype": "uint16",
                    "calibrated": False,
                },
                {
                    "dataset": "__lazy_other__::HED_EXP_CAM/CAM/MISSING:daqOutput",
                    "source": "HED_EXP_CAM/CAM/MISSING:daqOutput",
                    "key": "",
                    "label": "Missing",
                    "detector": "other",
                    "category": "other",
                    "shape": [0, 0],
                    "pulsesPerEntry": 1,
                    "frames": 1,
                    "dtype": "",
                    "calibrated": False,
                    "lazyOther": True,
                },
                {
                    "dataset": "__lazy_other__::HED_EXP_CAM/CAM/DIAG:daqOutput",
                    "source": "HED_EXP_CAM/CAM/DIAG:daqOutput",
                    "key": "",
                    "label": "Diag",
                    "detector": "other",
                    "category": "other",
                    "shape": [0, 0],
                    "pulsesPerEntry": 1,
                    "frames": 1,
                    "dtype": "",
                    "calibrated": False,
                    "lazyOther": True,
                },
                lazy_proc_entry,
            ]
            session.selected_source = "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"

            # M8: failed resolution leaves sources and selected_source untouched.
            fail = session.handle(
                {
                    "op": "get_frame",
                    "source": "__lazy_other__::HED_EXP_CAM/CAM/MISSING:daqOutput",
                    "frame": 0,
                }
            )
            self.assertFalse(fail["ok"])
            self.assertEqual(
                session.selected_source,
                "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
            )
            self.assertTrue(any(s.get("lazyOther") for s in session.sources))

            # H7: valid resolution succeeds on path-open run AND preserves __lazy_proc__::.
            ok = session.handle(
                {
                    "op": "get_frame",
                    "source": "__lazy_other__::HED_EXP_CAM/CAM/DIAG:daqOutput",
                    "frame": 0,
                }
            )
            self.assertTrue(ok["ok"])
            self.assertEqual(
                session.selected_source,
                "HED_EXP_CAM/CAM/DIAG:daqOutput::data.image.pixels",
            )
            self.assertTrue(
                any(s["dataset"] == "__lazy_proc__::JNGFR01" for s in session.sources)
            )
        finally:
            session.cleanup()
            ew.extra_data = orig_extra

    def test_wave3_open_run_dirs_fast_archived_and_oserror_fallback(self) -> None:
        # M5: archived or unreadable dir causes _open_run_dirs_fast to return None.
        orig_extra = ew.extra_data
        orig_arch = ew._is_archived_path
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            raw_dir = prop_dir / "raw" / "r0001"
            proc_dir = prop_dir / "proc" / "r0001"
            raw_dir.mkdir(parents=True)
            proc_dir.mkdir(parents=True)
            (raw_dir / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"v")
            (proc_dir / "CORR-R0001-JNGFR01-S00000.h5").write_bytes(b"c")
            ew.extra_data = types.SimpleNamespace(
                __version__="1.15.0",
                RunDirectory=lambda p: (_ for _ in ()).throw(AssertionError("should fallback")),
            )
            try:
                ew._is_archived_path = lambda p: p == raw_dir
                self.assertIsNone(ew._open_run_dirs_fast(prop_dir, 1, "all"))
                self.assertIsNone(ew._open_run_dirs_fast(prop_dir, 1, "raw"))
            finally:
                ew._is_archived_path = orig_arch
                ew.extra_data = orig_extra

    def test_wave3_probe_seeded_multipulse_dtype_and_fast_sibling_flags(self) -> None:
        # M9: _reduce_frame_array produces float32 for multi-pulse mean/sum.
        mp = np.full((3, 4, 4), 10, dtype=np.uint16)
        f_mean, s_mean = ew.EuxfelSession._reduce_frame_array(mp, None, "mean")
        self.assertEqual(f_mean.dtype, np.float32)
        self.assertEqual(s_mean, 1)
        f_sum, s_sum = ew.EuxfelSession._reduce_frame_array(mp, None, "sum")
        self.assertEqual(f_sum.dtype, np.float32)
        self.assertEqual(s_sum, 3)
        f_step, s_step = ew.EuxfelSession._reduce_frame_array(mp, 0, "step")
        self.assertEqual(f_step.dtype, np.uint16)
        self.assertEqual(s_step, 1)

        # L3: unscanned siblingRuns omit hasVarex / hasJungfrau instead of emitting False.
        with tempfile.TemporaryDirectory() as tmp:
            prop_dir = Path(tmp) / "p011658"
            (prop_dir / "raw" / "r0001").mkdir(parents=True)
            (prop_dir / "raw" / "r0001" / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"v")
            runs_fast = ew._list_proposal_runs(
                prop_dir, "all", scan_budget_s=0.0, min_guaranteed=0
            )
            self.assertEqual(len(runs_fast), 1)
            self.assertNotIn("hasVarex", runs_fast[0])
            self.assertNotIn("hasJungfrau", runs_fast[0])

    def test_wave4_async_disk_cache_race_free_and_fused_dark_parity(self) -> None:
        # 1) Async _RollingDiskCache: immediate get waits for pending write; clear flushes first.
        with tempfile.TemporaryDirectory() as tmp:
            cache = ew._RollingDiskCache(Path(tmp) / "c", max_bytes=10_000_000)
            arr = np.arange(64, dtype=np.float32).reshape(8, 8)
            self.assertTrue(cache.put_array("frame", ["k1"], arr, {"used": 1}))
            self.assertTrue(cache.put_json("run_meta", ["m1"], {"v": 1, "ok": True}))
            got_arr, got_meta = cache.get_array("frame", ["k1"])
            np.testing.assert_array_equal(got_arr, arr)
            self.assertEqual(got_meta["used"], 1)
            self.assertEqual(cache.get_json("run_meta", ["m1"])["ok"], True)
            cache.put_json("run_meta", ["m2"], {"v": 1})
            cache.clear()
            self.assertIsNone(cache.get_json("run_meta", ["m2"]))
            cache.shutdown_writer(wait=True)

        # 2) Fused single-chunk row-strip trimmed mean matches multi-chunk streaming bit-for-bit.
        rng = np.random.default_rng(999)
        orig_extra = ew.extra_data
        orig_chunk = ew._DARK_CHUNK_TRAINS
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            for n in (5, 6, 7):
                big = rng.integers(100, 8000, size=(n, 1024, 1024), dtype=np.uint16)
                big[0, 50, 50] = 65000
                big[n - 1, 80, 90] = 0
                ew._DARK_CHUNK_TRAINS = 16
                s_fused = ew.EuxfelSession()
                s_fused.auto_dark = {"enabled": True, "frames": n}
                s_fused.selected_source = "BIG::px"
                s_fused.run_obj = _FakeRun(
                    instrument={"BIG": {"px": _FakeKeyData(list(range(n)), big, (1024, 1024))}},
                    control={},
                )
                got_fused, used_f, _ = s_fused._get_dark_frame({"source": "BIG", "key": "px"})
                s_fused.cleanup()

                ew._DARK_CHUNK_TRAINS = 2
                s_stream = ew.EuxfelSession()
                s_stream.auto_dark = {"enabled": True, "frames": n}
                s_stream.selected_source = "BIG::px"
                s_stream.run_obj = _FakeRun(
                    instrument={"BIG": {"px": _FakeKeyData(list(range(n)), big, (1024, 1024))}},
                    control={},
                )
                got_stream, used_s, _ = s_stream._get_dark_frame({"source": "BIG", "key": "px"})
                s_stream.cleanup()

                self.assertEqual(used_f, n)
                self.assertEqual(used_s, n)
                np.testing.assert_array_equal(got_fused, got_stream)
        finally:
            ew._DARK_CHUNK_TRAINS = orig_chunk
            ew.extra_data = orig_extra

    def test_wave4_review_async_cache_concurrency_and_dark_regressions(self) -> None:
        import threading
        import time
        import weakref

        # H1: coalescing + byte cap + weakref release.
        with tempfile.TemporaryDirectory() as tmp:
            dc = ew._RollingDiskCache(Path(tmp) / "h1", max_bytes=100_000_000)
            block = threading.Event()
            started = threading.Event()
            writes: list[int] = []
            orig_sync = dc._put_json_sync

            def _slow_json(base, target, raw, expected_gen):
                writes.append(len(raw))
                if len(writes) == 1:
                    started.set()
                    block.wait(timeout=5.0)
                return orig_sync(base, target, raw, expected_gen)

            dc._put_json_sync = _slow_json
            try:
                self.assertTrue(dc.put_json("m", ["first"], {"v": 1}))
                self.assertTrue(started.wait(timeout=2.0))
                # Repeated same-key writes coalesce to 1 queued job while writer is blocked.
                for i in range(50):
                    self.assertTrue(dc.put_json("m", ["dup"], {"v": i}))
                self.assertEqual(len(dc._queued), 1)
                block.set()
                self.assertTrue(dc.flush(timeout=5.0))
                self.assertEqual(len(writes), 2)
                self.assertEqual(dc.get_json("m", ["dup"])["v"], 49)
            finally:
                block.set()
                dc._put_json_sync = orig_sync
                dc.shutdown_writer(wait=True)

            # Byte bound rejects excess queued distinct arrays.
            dc2 = ew._RollingDiskCache(Path(tmp) / "h1b", max_bytes=1024 * 1024 * 1024)
            blk2 = threading.Event()
            st2 = threading.Event()
            orig_arr_sync = dc2._put_array_sync

            def _slow_arr(base, target, arr, meta_bytes, expected_gen):
                st2.set()
                blk2.wait(timeout=5.0)
                return orig_arr_sync(base, target, arr, meta_bytes, expected_gen)

            dc2._put_array_sync = _slow_arr
            try:
                big = np.ones((2048, 2048), dtype=np.float32)  # 16 MiB
                big.setflags(write=False)
                self.assertTrue(dc2.put_array("f", ["a0"], big, {}))
                self.assertTrue(st2.wait(timeout=2.0))
                accepted = 1
                for i in range(1, 15):
                    a = np.full((2048, 2048), float(i), dtype=np.float32)
                    a.setflags(write=False)
                    if dc2.put_array("f", [f"a{i}"], a, {}):
                        accepted += 1
                self.assertLessEqual(dc2.pending_bytes(), ew._DISK_CACHE_MAX_PENDING_BYTES)
                self.assertLess(accepted, 15)
                blk2.set()
                self.assertTrue(dc2.flush(timeout=5.0))
                self.assertEqual(dc2.pending_bytes(), 0)
            finally:
                blk2.set()
                dc2._put_array_sync = orig_arr_sync
                dc2.shutdown_writer(wait=True)

        # H2: clear() generation barrier prevents delayed write from resurrecting cleared entry.
        with tempfile.TemporaryDirectory() as tmp:
            dc = ew._RollingDiskCache(Path(tmp) / "h2", max_bytes=10_000_000)
            in_write = threading.Event()
            release = threading.Event()
            orig_replace = ew.os.replace

            def _delayed_replace(src, dst):
                if Path(dst).parent == dc.dir:
                    in_write.set()
                    release.wait(timeout=5.0)
                return orig_replace(src, dst)

            ew.os.replace = _delayed_replace
            try:
                self.assertTrue(dc.put_json("m", ["k"], {"v": 99}))
                self.assertTrue(in_write.wait(timeout=2.0))
                dc.clear(timeout=0.05)
                release.set()
                self.assertTrue(dc.flush(timeout=2.0))
                self.assertIsNone(dc.get_json("m", ["k"]))
            finally:
                release.set()
                ew.os.replace = orig_replace
                dc.shutdown_writer(wait=True)

        # M1: failed shared-cache write automatically falls back to personal cache.
        with tempfile.TemporaryDirectory() as tmp:
            s = ew.EuxfelSession()
            s._disk_cache = ew._RollingDiskCache(Path(tmp) / "personal", max_bytes=10_000_000)
            shared = ew._RollingDiskCache(Path(tmp) / "shared", max_bytes=10_000_000, shared=True)
            s._shared_cache = shared
            shared._put_json_sync = lambda *a, **kw: False
            shared._put_array_sync = lambda *a, **kw: False
            try:
                done = []
                s._disk_put_json("run_meta", ["fb"], {"ok": True}, shareable=True, on_complete=done.append)
                shared.flush(timeout=2.0)
                s._disk_cache.flush(timeout=2.0)
                self.assertEqual(done, [True])
                self.assertEqual(s._disk_get_json("run_meta", ["fb"], shareable=True)["ok"], True)

                arr = np.full((8, 8), 5.0, dtype=np.float32)
                s._disk_put_array("frame", ["fba"], arr, {"u": 1}, shareable=True)
                shared.flush(timeout=2.0)
                s._disk_cache.flush(timeout=2.0)
                got_a, got_m = s._disk_get_array("frame", ["fba"], shareable=True)
                np.testing.assert_array_equal(got_a, arr)
                self.assertEqual(got_m["u"], 1)
            finally:
                s.cleanup()

        # M2 + M3: cleanup deletes tmp_dir FIRST and shuts down _shared_caches_by_dir within bound.
        with tempfile.TemporaryDirectory() as tmp:
            s = ew.EuxfelSession()
            s._disk_cache = ew._RollingDiskCache(Path(tmp) / "p", max_bytes=10_000_000)
            prop_cache = ew._RollingDiskCache(Path(tmp) / "prop_shared", max_bytes=10_000_000, shared=True)
            s._shared_caches_by_dir["prop"] = prop_cache
            s.tmp_dir = Path(tmp) / "priv_tmp"
            s.tmp_dir.mkdir()
            (s.tmp_dir / "frame_1.npy").write_bytes(b"x")
            blk_p = threading.Event()
            st_p = threading.Event()
            orig_pc = prop_cache._put_json_sync
            prop_cache._put_json_sync = lambda *a: (st_p.set(), blk_p.wait(timeout=5.0), False)[2]
            try:
                prop_cache.put_json("m", ["slow"], {"v": 1})
                self.assertTrue(st_p.wait(timeout=2.0))
                t0 = time.monotonic()
                s.cleanup(cache_timeout=0.05)
                dt = time.monotonic() - t0
                self.assertLess(dt, 0.5)
                self.assertFalse((Path(tmp) / "priv_tmp").exists())
                self.assertEqual(len(s._shared_caches_by_dir), 0)
            finally:
                blk_p.set()
                prop_cache._put_json_sync = orig_pc

        # M4: mutating a writable array after put_array() must not alter persisted data.
        with tempfile.TemporaryDirectory() as tmp:
            dc = ew._RollingDiskCache(Path(tmp) / "m4", max_bytes=10_000_000)
            blk = threading.Event()
            st = threading.Event()
            orig_as = dc._put_array_sync
            dc._put_array_sync = lambda *a: (st.set(), blk.wait(timeout=5.0), orig_as(*a))[2]
            try:
                dc.put_json("m", ["hold"], {"v": 0})
                self.assertTrue(dc.flush(timeout=2.0))
                # Enqueue blocker using a dummy first write on a separate key.
                dc._put_json_sync = lambda *a: (st.set(), blk.wait(timeout=5.0), True)[2]
                dc.put_json("m", ["blocker"], {"v": 0})
                self.assertTrue(st.wait(timeout=2.0))
                mut = np.ones((8, 8), dtype=np.float32)
                dc.put_array("frame", ["snap"], mut, {})
                mut[:] = 42.0
                blk.set()
                dc._put_array_sync = orig_as
                self.assertTrue(dc.flush(timeout=5.0))
                got_snap, _ = dc.get_array("frame", ["snap"])
                np.testing.assert_array_equal(got_snap, np.ones((8, 8), dtype=np.float32))
            finally:
                blk.set()
                dc._put_array_sync = orig_as
                dc.shutdown_writer(wait=True)

        # L1: ordered sync=True write is NOT overwritten by older queued async write.
        with tempfile.TemporaryDirectory() as tmp:
            dc = ew._RollingDiskCache(Path(tmp) / "l1", max_bytes=10_000_000)
            blk = threading.Event()
            st = threading.Event()
            orig_js = dc._put_json_sync
            count = [0]

            def _ordered_js(base, target, raw, expected_gen):
                count[0] += 1
                if count[0] == 1:
                    st.set()
                    blk.wait(timeout=5.0)
                return orig_js(base, target, raw, expected_gen)

            dc._put_json_sync = _ordered_js
            try:
                dc.put_json("m", ["ord"], {"v": "old"})
                self.assertTrue(st.wait(timeout=2.0))
                res_box = []
                th = threading.Thread(
                    target=lambda: res_box.append(dc.put_json("m", ["ord"], {"v": "new"}, sync=True))
                )
                th.start()
                time.sleep(0.05)
                blk.set()
                th.join(timeout=5.0)
                self.assertEqual(res_box, [True])
                self.assertEqual(dc.get_json("m", ["ord"])["v"], "new")
            finally:
                blk.set()
                dc._put_json_sync = orig_js
                dc.shutdown_writer(wait=True)

        # Pre-existing High: multi-chunk large dark (20 x 1000 x 1000 uint16 >= 4M/chunk)
        # must NOT raise UnboundLocalError on acc_valid!
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            big20 = np.full((20, 1000, 1000), 100, dtype=np.uint16)
            big20[0, 0, 0] = 5000
            big20[19, 0, 0] = 10
            sess20 = ew.EuxfelSession()
            sess20.auto_dark = {"enabled": True, "frames": 20}
            sess20.selected_source = "BIG20::px"
            sess20.run_obj = _FakeRun(
                instrument={"BIG20": {"px": _FakeKeyData(list(range(20)), big20, (1000, 1000))}},
                control={},
            )
            got20, used20, _ = sess20._get_dark_frame({"source": "BIG20", "key": "px"})
            self.assertEqual(used20, 20)
            self.assertAlmostEqual(float(got20[0, 0]), 100.0, places=5)
            self.assertAlmostEqual(float(got20[1, 1]), 100.0, places=5)
            sess20.cleanup()

            # L3: nonfinite float stack scans np.isfinite over exact stack elements once (never 2x).
            f_elems = [0]
            orig_isfinite = np.isfinite

            def _counting_isfinite(x, *a, **kw):
                f_elems[0] += int(np.asarray(x).size)
                return orig_isfinite(x, *a, **kw)

            nf_arr = np.full((5, 1024, 1024), 50.0, dtype=np.float32)
            nf_arr[0, 10, 10] = np.nan
            orig_nd = os.environ.get("DIOPTAS_EUXFEL_NATIVE_DARK")
            os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "0"
            np.isfinite = _counting_isfinite
            try:
                sess_nf = ew.EuxfelSession()
                sess_nf.auto_dark = {"enabled": True, "frames": 5}
                sess_nf.selected_source = "NF::px"
                sess_nf.run_obj = _FakeRun(
                    instrument={"NF": {"px": _FakeKeyData(list(range(5)), nf_arr, (1024, 1024))}},
                    control={},
                )
                got_nf, used_nf, _ = sess_nf._get_dark_frame({"source": "NF", "key": "px"})
                self.assertEqual(used_nf, 5)
                self.assertAlmostEqual(float(got_nf[10, 10]), 50.0, places=5)
                self.assertEqual(f_elems[0], nf_arr.size)
                sess_nf.cleanup()
            finally:
                np.isfinite = orig_isfinite
                if orig_nd is None:
                    os.environ.pop("DIOPTAS_EUXFEL_NATIVE_DARK", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = orig_nd
        finally:
            ew.extra_data = orig_extra

    def test_wave5_fused_dark_matches_independent_sorted_reference(self) -> None:
        rng = np.random.default_rng(2026)
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            tids = list(range(100, 110))
            frames = rng.integers(200, 400, size=(10, 1024, 1024), dtype=np.uint16)
            frames[8:] = 3000
            # Inject an outlier spike to ensure trimming matches an independent sort.
            frames[2, 17, 33] = 50000
            frames[4, 17, 33] = 1
            calls = [0]

            class _CountingKD(_FakeKeyData):
                def select_trains(self, selector):
                    calls[0] += 1
                    return super().select_trains(selector)

            s = ew.EuxfelSession()
            try:
                s.auto_dark = {"enabled": True, "frames": 6}
                s.selected_source = "VAREX::px"
                s.sources = [
                    {
                        "dataset": "VAREX::px",
                        "source": "VAREX",
                        "key": "px",
                        "shape": [1024, 1024],
                        "dtype": "uint16",
                        "pulsesPerEntry": 1,
                    }
                ]
                kd = _CountingKD(tids, frames, (1024, 1024))
                tc = {t: 1 for t in tids}
                s._verify_shot_centers(kd, tids, tc, [(108, 1)], "PP::v", 0)
                self.assertEqual(calls[0], 1)
                self.assertEqual(len(s._probed_dark_planes), 1)
                pre = next(iter(s._probed_dark_planes.values()))
                self.assertEqual(pre.ndim, 2)
                self.assertEqual(pre.dtype, np.float32)
                self.assertIsNone(pre.base)
                self.assertFalse(pre.flags.writeable)

                # Independent sorted float64 trimmed-mean reference (drop 1 min and 1 max).
                dark_sorted = np.sort(frames[:6].astype(np.float64), axis=0)
                ref = np.mean(dark_sorted[1:-1], axis=0).astype(np.float32)
                np.testing.assert_array_equal(pre, ref)

                s._first_shot_train_id = lambda: 108
                s.run_obj = _FakeRun(instrument={"VAREX": {"px": kd}}, control={})
                got_pre, used_pre, basis_pre = s._get_dark_frame({"source": "VAREX", "key": "px"})
                self.assertEqual(calls[0], 1)
                self.assertEqual(used_pre, 6)
                self.assertEqual(basis_pre, "pre-shot")
                self.assertEqual(len(s._probed_dark_planes), 0)
                np.testing.assert_array_equal(got_pre, ref)
            finally:
                s.cleanup()
        finally:
            ew.extra_data = orig_extra

    def test_wave5_h1_n2_canonical_npy_short_writes_and_fallbacks(self) -> None:
        from unittest.mock import patch

        sw = ew.EuxfelSession()
        try:
            # All 8 canonical dtypes + float16 promotion + non-contiguous + big-endian fallback.
            for dt in (
                np.float32,
                np.float64,
                np.uint16,
                np.int16,
                np.uint32,
                np.int32,
                np.uint8,
                np.int8,
                np.float16,
            ):
                arr_dt = np.arange(24, dtype=dt).reshape(4, 6)
                p = sw._write_frame_npy(arr_dt)
                loaded = np.load(p)
                expected = arr_dt.astype(np.float32) if dt == np.float16 else arr_dt
                self.assertEqual(loaded.dtype, expected.dtype)
                np.testing.assert_array_equal(loaded, expected)

            arr_nc = np.arange(24, dtype=np.float32).reshape(6, 4).T
            self.assertFalse(arr_nc.flags.c_contiguous)
            np.testing.assert_array_equal(np.load(sw._write_frame_npy(arr_nc)), arr_nc)

            arr_be = np.arange(24, dtype=">f4").reshape(4, 6)
            loaded_be = np.load(sw._write_frame_npy(arr_be))
            self.assertEqual(loaded_be.dtype, np.dtype(">f4"))
            np.testing.assert_array_equal(loaded_be, arr_be)
        finally:
            sw.cleanup()

        # Partial header and partial payload writes must complete cleanly.
        arr = np.arange(12, dtype=np.float32).reshape(3, 4)
        with tempfile.TemporaryDirectory() as tmp:
            out_ok = Path(tmp) / "short_ok.npy"
            raw_chunks = []
            real_open = open

            class _ShortWriter:
                def __init__(self, path):
                    self.real = real_open(path, "wb", buffering=0)
                    self.calls = 0

                def __enter__(self):
                    return self

                def __exit__(self, *a):
                    self.real.close()

                def write(self, data):
                    self.calls += 1
                    mv = memoryview(data).cast("B")
                    n = min(len(mv), 7 if self.calls % 2 else 11)
                    raw_chunks.append(n)
                    return self.real.write(mv[:n])

            with patch("builtins.open", side_effect=lambda p, *a, **k: _ShortWriter(p)):
                ew._write_canonical_npy(out_ok, arr)
            self.assertGreater(len(raw_chunks), 3)
            np.testing.assert_array_equal(np.load(out_ok), arr)

            # Zero-byte progress must raise and unlink the incomplete file.
            out_zero = Path(tmp) / "zero_prog.npy"

            class _ZeroWriter:
                def __enter__(self):
                    return self

                def __exit__(self, *a):
                    pass

                def write(self, data):
                    return 0

            with patch("builtins.open", side_effect=lambda p, *a, **k: (Path(p).touch(), _ZeroWriter())[1]):
                with self.assertRaises(OSError):
                    ew._write_canonical_npy(out_zero, arr)
            self.assertFalse(out_zero.exists())

            # ENOSPC mid-write must raise and unlink the incomplete file.
            out_full = Path(tmp) / "enospc.npy"

            class _FullWriter:
                def __init__(self, path):
                    self.path = path
                    self.n = 0

                def __enter__(self):
                    return self

                def __exit__(self, *a):
                    pass

                def write(self, data):
                    self.n += 1
                    if self.n == 1:
                        Path(self.path).write_bytes(bytes(memoryview(data)[:16]))
                        return 16
                    raise OSError(errno.ENOSPC, "No space left on device")

            import errno

            with patch("builtins.open", side_effect=lambda p, *a, **k: _FullWriter(p)):
                with self.assertRaises(OSError):
                    ew._write_canonical_npy(out_full, arr)
            self.assertFalse(out_full.exists())

    def test_wave5_h2_m2_open_run_dirs_sequential_cleanup_and_systemexit(self) -> None:
        import time
        import unittest.mock

        orig_extra = ew.extra_data
        orig_arch = ew._is_archived_path
        try:
            with tempfile.TemporaryDirectory() as tmp:
                prop_dir = Path(tmp) / "p011658"
                raw_dir = prop_dir / "raw" / "r0001"
                proc_dir = prop_dir / "proc" / "r0001"
                raw_dir.mkdir(parents=True)
                proc_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"v")
                (proc_dir / "CORR-R0001-JNGFR01-S00000.h5").write_bytes(b"c")
                ew._is_archived_path = lambda p: False

                def _mk_dc(tag, closed):
                    f = types.SimpleNamespace(tag=tag, close=lambda: closed.append(tag))
                    return types.SimpleNamespace(files=[f], all_sources={tag})

                # 1) Sequential (non-overlapping) open order & successful merge.
                active = [0]
                max_active = [0]
                closed = []

                def _seq_rd(path):
                    active[0] += 1
                    max_active[0] = max(max_active[0], active[0])
                    try:
                        time.sleep(0.01)
                        tag = "proc" if "/proc/" in str(path) else "raw"
                        return _mk_dc(tag, closed)
                    finally:
                        active[0] -= 1

                ew.extra_data = types.SimpleNamespace(__version__="1.24.0", RunDirectory=_seq_rd)
                with unittest.mock.patch.object(
                    ew, "_fast_union_runs", side_effect=lambda p, r: types.SimpleNamespace(files=p.files + r.files, all_sources=p.all_sources | r.all_sources)
                ):
                    merged = ew._open_run_dirs_fast(prop_dir, 1, "all")
                self.assertIsNotNone(merged)
                self.assertEqual(max_active[0], 1)

                # 2) Proc failure closes raw.
                closed = []

                def _fail_proc(path):
                    if "/proc/" in str(path):
                        raise RuntimeError("proc corrupt")
                    return _mk_dc("raw", closed)

                ew.extra_data = types.SimpleNamespace(__version__="1.24.0", RunDirectory=_fail_proc)
                self.assertIsNone(ew._open_run_dirs_fast(prop_dir, 1, "all"))
                self.assertEqual(closed, ["raw"])

                # 3) Raw failure returns None cleanly.
                def _fail_raw(path):
                    if "/raw/" in str(path):
                        raise RuntimeError("raw corrupt")
                    return _mk_dc("proc", closed)

                ew.extra_data = types.SimpleNamespace(__version__="1.24.0", RunDirectory=_fail_raw)
                self.assertIsNone(ew._open_run_dirs_fast(prop_dir, 1, "all"))

                # 4) SystemExit during proc open closes raw and propagates.
                closed = []

                def _exit_proc(path):
                    if "/proc/" in str(path):
                        raise SystemExit(0)
                    return _mk_dc("raw", closed)

                ew.extra_data = types.SimpleNamespace(__version__="1.24.0", RunDirectory=_exit_proc)
                with self.assertRaises(SystemExit):
                    ew._open_run_dirs_fast(prop_dir, 1, "all")
                self.assertEqual(closed, ["raw"])
        finally:
            ew.extra_data = orig_extra
            ew._is_archived_path = orig_arch

    def test_wave5_m1_combined_read_budget_entry_counts_and_unknown_shape(self) -> None:
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            tids = list(range(100, 110))
            frames = np.zeros((10, 8, 8), dtype=np.uint16)
            seen_counts = []

            class _RecKD(_FakeKeyData):
                def select_trains(self, selector):
                    seen_counts.append(len(selector))
                    return super().select_trains(selector)

            def _run_case(shape, train_counts):
                seen_counts.clear()
                s = ew.EuxfelSession()
                try:
                    s.auto_dark = {"enabled": True, "frames": 6}
                    s.selected_source = "BIG::px"
                    s.sources = [
                        {
                            "dataset": "BIG::px",
                            "source": "BIG",
                            "key": "px",
                            "shape": shape,
                            "dtype": "uint16",
                            "pulsesPerEntry": 1,
                        }
                    ]
                    kd = _RecKD(tids, frames, (8, 8))
                    s._verify_shot_centers(kd, tids, train_counts, [(108, 1)], "PP::v", 0)
                    return list(seen_counts), len(s._probed_dark_planes)
                finally:
                    s.cleanup()

            # 1) Unknown shape rejected -> probe-only read, no probed dark captured.
            _, n_dark = _run_case([0, 0], {t: 1 for t in tids})
            self.assertEqual(n_dark, 0)

            # 2) Guard train with huge multi-entry count pushes estimate past 384 MiB -> rejected.
            tc_huge = {t: 1 for t in tids}
            tc_huge[107] = 30
            _, n_dark_huge = _run_case([2880, 2880], tc_huge)
            self.assertEqual(n_dark_huge, 0)

            # 3) Non-fusible dtype (> 128 MiB non-fusible cap, < 384 MiB fusible cap) -> rejected.
            tc_nf = {t: 1 for t in tids}
            tc_nf[107] = 10  # 19 total entries * 1024*1024 * 8 bytes (complex64) = 152 MiB > 128 MiB
            seen_counts.clear()
            s_nf = ew.EuxfelSession()
            try:
                s_nf.auto_dark = {"enabled": True, "frames": 6}
                s_nf.selected_source = "BIG::px"
                s_nf.sources = [
                    {
                        "dataset": "BIG::px",
                        "source": "BIG",
                        "key": "px",
                        "shape": [1024, 1024],
                        "dtype": "complex64",
                        "pulsesPerEntry": 1,
                    }
                ]
                kd_nf = _RecKD(tids, frames, (8, 8))
                s_nf._verify_shot_centers(kd_nf, tids, tc_nf, [(108, 1)], "PP::v", 0)
                self.assertEqual(len(s_nf._probed_dark_planes), 0)
            finally:
                s_nf.cleanup()
        finally:
            ew.extra_data = orig_extra

    def test_wave5_m3_warm_dark_cache_skips_combined_dark_read(self) -> None:
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            tids = list(range(100, 110))
            frames = np.full((10, 64, 64), 100, dtype=np.uint16)
            read_tids = []

            class _RecKD(_FakeKeyData):
                def select_trains(self, selector):
                    read_tids.append(list(selector))
                    return super().select_trains(selector)

            # 1) Memory dark cache hit skips combined dark read.
            s = ew.EuxfelSession()
            try:
                s.auto_dark = {"enabled": True, "frames": 6}
                s.pp_config = {"enabled": True, "channel": "PP::v", "offset": 0, "window": 0, "check": True}
                s.selected_source = "DET::px"
                s.sources = [
                    {
                        "dataset": "DET::px",
                        "source": "DET",
                        "key": "px",
                        "shape": [64, 64],
                        "dtype": "uint16",
                        "pulsesPerEntry": 1,
                    }
                ]
                ck, _, _ = s._lookup_cached_dark()
                s._dark_cache[ck] = (np.zeros((64, 64), dtype=np.float32), 6, "pre-shot")
                kd = _RecKD(tids, frames, (64, 64))
                s._verify_shot_centers(kd, tids, {t: 1 for t in tids}, [(108, 1)], "PP::v", 0)
                self.assertEqual(len(s._probed_dark_planes), 0)
                # Non-ref dark tids (100..103) must not have been requested in the probe-only read.
                self.assertTrue(read_tids)
                self.assertFalse(any(t in read_tids[0] for t in range(100, 104)))
                self.assertLessEqual(len(read_tids[0]), 5)
            finally:
                s.cleanup()

            # 2) Disk dark cache hit also skips combined dark read.
            read_tids.clear()
            with tempfile.TemporaryDirectory() as tmp:
                sd = ew.EuxfelSession()
                sd._disk_cache = ew._RollingDiskCache(Path(tmp) / "dc", max_bytes=32_000_000)
                try:
                    sd.proposal = 11658
                    sd.run_number = 1
                    sd.data_type = "all"
                    sd._active_run_entry = types.SimpleNamespace(
                        key=(11658, 1, "all"),
                        run_dirs=[Path(tmp)],
                        snapshot=(1, 1, 1),
                        run_obj=None,
                        memory_bytes=lambda: 0,
                    )
                    sd.auto_dark = {"enabled": True, "frames": 6}
                    sd.pp_config = {"enabled": True, "channel": "PP::v", "offset": 0, "window": 0, "check": True}
                    sd.selected_source = "DET::px"
                    sd.sources = [
                        {
                            "dataset": "DET::px",
                            "source": "DET",
                            "key": "px",
                            "shape": [64, 64],
                            "dtype": "uint16",
                            "pulsesPerEntry": 1,
                        }
                    ]
                    _, dk, _ = sd._lookup_cached_dark()
                    self.assertIsNotNone(dk)
                    sd._disk_cache.put_array(
                        "dark",
                        dk,
                        np.full((64, 64), 5.0, dtype=np.float32),
                        {"used": 6, "basis": "pre-shot"},
                        sync=True,
                    )
                    kd = _RecKD(tids, frames, (64, 64))
                    sd._verify_shot_centers(kd, tids, {t: 1 for t in tids}, [(108, 1)], "PP::v", 0)
                    self.assertEqual(len(sd._probed_dark_planes), 0)
                    self.assertFalse(any(t in read_tids[0] for t in range(100, 104)))
                    self.assertLessEqual(len(read_tids[0]), 5)
                finally:
                    sd.cleanup()
        finally:
            ew.extra_data = orig_extra

    def test_wave5_l1_nonfinite_combined_dark_single_isfinite_scan(self) -> None:
        orig_extra = ew.extra_data
        orig_isfinite = np.isfinite
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            tids = list(range(100, 110))
            frames = np.full((10, 1024, 1024), 40.0, dtype=np.float32)
            frames[0, 5, 5] = np.nan
            frames[1, 5, 5] = 10.0
            frames[2, 5, 5] = 20.0
            frames[3, 5, 5] = 30.0
            frames[4, 5, 5] = 50.0
            frames[5, 5, 5] = 100.0
            frames[6:, 0, 0] = np.inf
            f_elems = [0]

            def _count_isfinite(x, *a, **kw):
                f_elems[0] += int(np.asarray(x).size)
                return orig_isfinite(x, *a, **kw)

            orig_nd = os.environ.get("DIOPTAS_EUXFEL_NATIVE_DARK")
            os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "0"
            np.isfinite = _count_isfinite
            try:
                s = ew.EuxfelSession()
                try:
                    s.auto_dark = {"enabled": True, "frames": 6}
                    s.selected_source = "NF::px"
                    s.sources = [
                        {
                            "dataset": "NF::px",
                            "source": "NF",
                            "key": "px",
                            "shape": [1024, 1024],
                            "dtype": "float32",
                            "pulsesPerEntry": 1,
                        }
                    ]
                    kd = _FakeKeyData(tids, frames, (1024, 1024))
                    s._verify_shot_centers(kd, tids, {t: 1 for t in tids}, [(108, 1)], "PP::v", 0)
                    s._first_shot_train_id = lambda: 108
                    s.run_obj = _FakeRun(instrument={"NF": {"px": kd}}, control={})
                    got, used, _ = s._get_dark_frame({"source": "NF", "key": "px"})
                    self.assertEqual(used, 6)
                    self.assertEqual(f_elems[0], 6 * 1024 * 1024)
                    # Valid at (5,5) are [10,20,30,50,100] -> trimmed mean (20+30+50)/3.
                    self.assertAlmostEqual(float(got[5, 5]), 100.0 / 3.0, places=4)
                finally:
                    s.cleanup()
            finally:
                np.isfinite = orig_isfinite
                if orig_nd is None:
                    os.environ.pop("DIOPTAS_EUXFEL_NATIVE_DARK", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = orig_nd
        finally:
            ew.extra_data = orig_extra

    def test_wave5_l2_l3_read_frame_parallel_subtraction_thresholds_and_dtypes(self) -> None:
        rng = np.random.default_rng(77)
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            cases = [
                ((1000, 1999), np.uint16, 1, "mean"),  # 1,999,000 (< 2M scalar path)
                ((1000, 2000), np.uint16, 1, "mean"),  # 2,000,000 (== 2M parallel path)
                ((1001, 2000), np.int32, 1, "mean"),   # uneven strip boundaries
                ((1001, 2000), np.float32, 2, "sum"),  # summed pulses (dark_scale > 1)
                ((1001, 2000), np.float64, 1, "mean"), # float64 input
            ]
            for shape, dt, n_pulses, pmode in cases:
                s = ew.EuxfelSession()
                try:
                    if dt == np.float64:
                        raw = rng.uniform(0, 500, size=(1, *shape)).astype(dt)
                    elif dt == np.float32:
                        raw = rng.uniform(0, 500, size=(1, n_pulses, *shape)).astype(dt)
                        raw[0, 0, 3, 7] = np.nan
                    elif dt == np.int32:
                        raw = rng.integers(-100, 50000, size=(1, *shape), dtype=dt)
                    else:
                        raw = rng.integers(0, 50000, size=(1, *shape), dtype=dt)
                    dark = rng.uniform(1, 50, size=shape).astype(np.float32)
                    dark.setflags(write=False)

                    s.selected_source = "D::px"
                    s.auto_dark = {"enabled": True, "frames": 10}
                    s.pulse_mode = pmode
                    s.sources = [
                        {
                            "dataset": "D::px",
                            "source": "D",
                            "key": "px",
                            "shape": list(shape),
                            "dtype": str(np.dtype(dt)),
                            "pulsesPerEntry": n_pulses,
                            "frames": n_pulses,
                            "trains": 1,
                            "label": "D",
                        }
                    ]
                    s.train_ids = [100]
                    s.frame_entries = [
                        (100, None if n_pulses > 1 else 0, n_pulses, None)
                    ]
                    kd = _FakeKeyData([100], raw, shape)
                    s.run_obj = _FakeRun(instrument={"D": {"px": kd}}, control={})
                    ck, _, _ = s._lookup_cached_dark()
                    s._dark_cache[ck] = (dark, 10, "pre-shot")

                    res = s._read_frame(0)
                    self.assertTrue(res["ok"], res)
                    got = np.load(res["dataPath"])
                    if n_pulses > 1:
                        frame_ref = raw[0].sum(axis=0, dtype=np.float32)
                        expected = frame_ref - (dark * float(n_pulses))
                    else:
                        expected = raw[0].astype(np.float32, copy=False) - dark
                    np.testing.assert_allclose(got, expected, rtol=1e-6, atol=1e-5, equal_nan=True)
                finally:
                    s.cleanup()
        finally:
            ew.extra_data = orig_extra

    def test_wave6_multi_detector_write_once_readonly_and_immutability(self) -> None:
        import mmap as _mmap
        import stat as _stat

        shm = Path("/dev/shm")
        if not (shm.is_dir() and os.access(shm, os.W_OK)):
            self.skipTest("/dev/shm is not writable on this host")
        rng = np.random.default_rng(314)
        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            s = ew.EuxfelSession()
            try:
                # Two large Varex-class detectors (>= 2M pixels) + one small 3-pulse companion.
                s.config_states = {0: {}, 1: {}, 2: {}}
                shape_big = (1440, 1440)
                shape_small = (128, 128)
                raw_a = rng.integers(100, 10000, size=(1, *shape_big), dtype=np.uint16)
                raw_b = rng.integers(100, 10000, size=(1, *shape_big), dtype=np.uint16)
                raw_s = rng.uniform(10, 50, size=(1, 3, *shape_small)).astype(np.float32)
                dark_a = rng.uniform(5, 25, size=shape_big).astype(np.float32)
                dark_b = rng.uniform(5, 25, size=shape_big).astype(np.float32)
                dark_s = rng.uniform(1, 5, size=shape_small).astype(np.float32)
                for d_arr in (dark_a, dark_b, dark_s):
                    d_arr.setflags(write=False)

                s.auto_dark = {"enabled": True, "frames": 10}
                s.train_ids = [100]
                s.frame_entries = [(100, 0, 1, None)]
                s.sources = [
                    {"dataset": "V1::px", "source": "V1", "key": "px", "shape": list(shape_big), "dtype": "uint16", "pulsesPerEntry": 1, "frames": 1, "trains": 1, "label": "V1"},
                    {"dataset": "V2::px", "source": "V2", "key": "px", "shape": list(shape_big), "dtype": "uint16", "pulsesPerEntry": 1, "frames": 1, "trains": 1, "label": "V2"},
                    {"dataset": "SM::px", "source": "SM", "key": "px", "shape": list(shape_small), "dtype": "float32", "pulsesPerEntry": 3, "frames": 3, "trains": 1, "label": "SM"},
                ]
                s.run_obj = _FakeRun(
                    instrument={
                        "V1": {"px": _FakeKeyData([100], raw_a, shape_big)},
                        "V2": {"px": _FakeKeyData([100], raw_b, shape_big)},
                        "SM": {"px": _FakeKeyData([100], raw_s, shape_small)},
                    },
                    control={},
                )
                s.selected_source = "V1::px"
                ck1, _, _ = s._lookup_cached_dark()
                s._dark_cache[ck1] = (dark_a, 10, "pre-shot")
                res1 = s._read_frame(0)
                self.assertTrue(res1["ok"])
                p1 = Path(res1["dataPath"])

                s.selected_source = "V2::px"
                ck2, _, _ = s._lookup_cached_dark()
                s._dark_cache[ck2] = (dark_b, 10, "pre-shot")
                res2 = s._read_frame(0)
                self.assertTrue(res2["ok"])
                p2 = Path(res2["dataPath"])

                s.selected_source = "SM::px"
                cks, _, _ = s._lookup_cached_dark()
                s._dark_cache[cks] = (dark_s, 10, "pre-shot")
                res_s = s._read_frame(0)
                self.assertTrue(res_s["ok"])
                ps = Path(res_s["dataPath"])

                # Published /dev/shm files are strictly read-only (no write bits).
                for p in (p1, p2, ps):
                    self.assertTrue(p.exists())
                    self.assertEqual(_stat.S_IMODE(os.lstat(p).st_mode) & 0o222, 0)

                np.testing.assert_array_equal(np.load(p1), raw_a[0].astype(np.float32) - dark_a)
                np.testing.assert_array_equal(np.load(p2), raw_b[0].astype(np.float32) - dark_b)
                np.testing.assert_array_equal(np.load(ps), raw_s[0, 0] - dark_s)

                # H2: Hold a read-only mapping on frame 1 across > max_keep writes;
                # because inode recycling is disabled, frame 1's mapped bytes stay unchanged.
                with open(p1, "rb") as fh1:
                    mm1 = _mmap.mmap(fh1.fileno(), 0, access=_mmap.ACCESS_READ)
                try:
                    snap_before = bytes(mm1[:4096])
                    s.selected_source = "V2::px"
                    max_keep = max(ew._MAX_TEMP_FILES, len(s.config_states) * 2 + 4)
                    for _ in range(max_keep + 2):
                        s._read_frame(0)
                    self.assertFalse(p1.exists())
                    self.assertEqual(bytes(mm1[:4096]), snap_before)
                finally:
                    mm1.close()

                tmp_dir = s.tmp_dir
                s.cleanup()
                self.assertEqual(s._temp_files_bytes, 0)
                self.assertEqual(len(s._temp_file_sizes), 0)
                self.assertIsNotNone(tmp_dir)
                self.assertFalse(tmp_dir.exists())
            finally:
                s.cleanup()
        finally:
            ew.extra_data = orig_extra

    def test_wave6_codex_h1_m1_m3_m4_fallocate_cleanup_and_systemexit(self) -> None:
        import errno
        import mmap as _mmap
        import threading
        from unittest.mock import patch

        shm = Path("/dev/shm")
        if not (shm.is_dir() and os.access(shm, os.W_OK)):
            self.skipTest("/dev/shm is not writable on this host")

        arr = np.arange(2_000_000, dtype=np.float32).reshape(1000, 2000)

        # H1: posix_fallocate ENOSPC falls back to disk fallback dir; EOPNOTSUPP falls back cleanly.
        s = ew.EuxfelSession()
        try:
            with patch.object(
                ew.os, "posix_fallocate", side_effect=OSError(errno.ENOSPC, "no space")
            ):
                p_enospc = Path(s._write_frame_npy(arr))
            self.assertIsNotNone(s._fallback_tmp_dir)
            self.assertEqual(p_enospc.parent, s._fallback_tmp_dir)
            self.assertEqual(list(s.tmp_dir.glob("*.npy")), [])
            np.testing.assert_array_equal(np.load(p_enospc), arr)

            with patch.object(
                ew.os,
                "posix_fallocate",
                side_effect=OSError(errno.EOPNOTSUPP, "unsupported"),
            ):
                p_eop = Path(s._write_frame_npy(arr))
            np.testing.assert_array_equal(np.load(p_eop), arr)

            # M3: Low statvfs headroom triggers fallback dir and byte-bounded eviction runs.
            low_sv = types.SimpleNamespace(f_bavail=1, f_frsize=4096)
            with patch.object(ew.os, "statvfs", return_value=low_sv):
                p_low = Path(s._write_frame_npy(arr))
            self.assertEqual(p_low.parent, s._fallback_tmp_dir)

            # M4: SystemExit in statvfs, posix_fallocate, and mmap must propagate (never swallowed).
            with patch.object(ew.os, "statvfs", side_effect=SystemExit(0)):
                with self.assertRaises(SystemExit):
                    s._write_shm_mmap_npy((1000, 2000), "<f4", lambda d: None)
            with patch.object(ew.os, "posix_fallocate", side_effect=SystemExit(0)):
                with self.assertRaises(SystemExit):
                    s._write_shm_mmap_npy((1000, 2000), "<f4", lambda d: None)
            with patch.object(_mmap, "mmap", side_effect=SystemExit(0)):
                with self.assertRaises(SystemExit):
                    s._write_shm_mmap_npy((1000, 2000), "<f4", lambda d: None)

            # M1: Exception in one strip while another is blocked drains all strips,
            # propagates the original exception (NOT BufferError), and leaves no orphan file.
            before_files = set(s.tmp_dir.glob("*.npy"))
            started = threading.Event()
            finished = threading.Event()

            def _failing_writer(dst: np.ndarray) -> None:
                def _strip(r0: int, r1: int) -> None:
                    if r0 == 0:
                        started.wait(timeout=2.0)
                        _ = dst[r0:r1, :]
                        raise RuntimeError("injected strip boom")
                    started.set()
                    import time as _time

                    _time.sleep(0.05)
                    dst[r0:r1, :] = 1.0
                    finished.set()

                ew._run_parallel_strips(int(dst.shape[0]), _strip)

            with self.assertRaisesRegex(RuntimeError, "injected strip boom"):
                s._write_shm_mmap_npy((1000, 2000), "<f4", _failing_writer)
            self.assertTrue(finished.is_set())
            self.assertEqual(set(s.tmp_dir.glob("*.npy")), before_files)
            # Subsequent write succeeds cleanly.
            p_after = Path(s._write_frame_npy(arr))
            np.testing.assert_array_equal(np.load(p_after), arr)
        finally:
            fb = s._fallback_tmp_dir
            s.cleanup()
            if fb is not None:
                self.assertFalse(fb.exists())

    def test_wave6_codex_m2_m5_l1_l2_l3(self) -> None:
        import tracemalloc
        import unittest.mock

        orig_extra = ew.extra_data
        ew.extra_data = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
        )
        try:
            # M2: Nonfinite 10x1024x1024 float32 fused dark keeps intermediate peak bounded.
            stack = np.full((10, 1024, 1024), 25.0, dtype=np.float32)
            stack[0, 10, 10] = np.nan
            tracemalloc.start()
            try:
                fused, mask = ew._compute_fused_trimmed_dark(stack)
                _, peak = tracemalloc.get_traced_memory()
            finally:
                tracemalloc.stop()
            self.assertIsNotNone(fused)
            self.assertIsNone(mask)
            self.assertAlmostEqual(float(fused[10, 10]), 25.0, places=5)
            # Must stay well below the old ~240-400 MiB full-stack np.where blowup.
            self.assertLess(peak, 140 * 1024 * 1024)

            # M2 (missing dtype) + L1 (multi-entry guard train) reject combined dark read.
            tids = list(range(100, 110))
            kd_small = _FakeKeyData(tids, np.zeros((10, 8, 8), dtype=np.uint16), (8, 8))
            for src_dtype, tc in [
                ("", {t: 1 for t in tids}),
                ("uint16", {**{t: 1 for t in tids}, 107: 2}),
            ]:
                sm = ew.EuxfelSession()
                try:
                    sm.auto_dark = {"enabled": True, "frames": 6}
                    sm.selected_source = "D::px"
                    sm.sources = [
                        {
                            "dataset": "D::px",
                            "source": "D",
                            "key": "px",
                            "shape": [1024, 1024],
                            "dtype": src_dtype,
                            "pulsesPerEntry": 1,
                        }
                    ]
                    sm._verify_shot_centers(kd_small, tids, tc, [(108, 1)], "PP::v", 0)
                    self.assertEqual(len(sm._probed_dark_planes), 0)
                finally:
                    sm.cleanup()

            # L2: Cold dark miss performs only 1 disk probe across verify + get_dark_frame,
            # and n_dark > 16 skips lookup during _verify_shot_centers.
            with tempfile.TemporaryDirectory() as tmp:
                sl = ew.EuxfelSession()
                sl._disk_cache = ew._RollingDiskCache(Path(tmp) / "dc", max_bytes=32_000_000)
                sl._active_run_entry = types.SimpleNamespace(
                    key=(11658, 1, "all"),
                    run_dirs=[Path(tmp)],
                    snapshot=(1, 1, 1),
                    run_obj=None,
                    memory_bytes=lambda: 0,
                )
                try:
                    sl.auto_dark = {"enabled": True, "frames": 6}
                    sl.selected_source = "D::px"
                    sl.sources = [
                        {
                            "dataset": "D::px",
                            "source": "D",
                            "key": "px",
                            "shape": [16, 16],
                            "dtype": "uint16",
                            "pulsesPerEntry": 1,
                        }
                    ]
                    kd16 = _FakeKeyData(tids, np.zeros((10, 16, 16), dtype=np.uint16), (16, 16))
                    sl.run_obj = _FakeRun(instrument={"D": {"px": kd16}}, control={})
                    sl._first_shot_train_id = lambda: 108
                    probes = [0]
                    orig_get = sl._disk_get_array

                    def _spy_get(kind, *a, **kw):
                        if kind == "dark":
                            probes[0] += 1
                        return orig_get(kind, *a, **kw)

                    sl._disk_get_array = _spy_get
                    sl._verify_shot_centers(kd16, tids, {t: 1 for t in tids}, [(108, 1)], "PP::v", 0)
                    sl._get_dark_frame({"source": "D", "key": "px"})
                    self.assertEqual(probes[0], 1)

                    probes[0] = 0
                    sl._shot_check_cache.clear()
                    sl.auto_dark = {"enabled": True, "frames": 20}
                    sl._verify_shot_centers(kd16, tids, {t: 1 for t in tids}, [(108, 1)], "PP::v", 0)
                    self.assertEqual(probes[0], 0)
                finally:
                    sl.cleanup()

            # M5: complex64 >= 2M pixels preserves float32 subtraction parity.
            sc = ew.EuxfelSession()
            try:
                shape_c = (1000, 2000)
                raw_c = (np.arange(2_000_000, dtype=np.float32) + 10.0j).reshape(1, *shape_c).astype(np.complex64)
                dark_c = np.full(shape_c, 3.0, dtype=np.float32)
                dark_c.setflags(write=False)
                sc.selected_source = "C::px"
                sc.auto_dark = {"enabled": True, "frames": 10}
                sc.train_ids = [100]
                sc.frame_entries = [(100, 0, 1, None)]
                sc.sources = [
                    {"dataset": "C::px", "source": "C", "key": "px", "shape": list(shape_c), "dtype": "complex64", "pulsesPerEntry": 1, "frames": 1, "trains": 1, "label": "C"}
                ]
                sc.run_obj = _FakeRun(instrument={"C": {"px": _FakeKeyData([100], raw_c, shape_c)}}, control={})
                ckc, _, _ = sc._lookup_cached_dark()
                sc._dark_cache[ckc] = (dark_c, 10, "pre-shot")
                res_c = sc._read_frame(0)
                self.assertTrue(res_c["ok"])
                got_c = np.load(res_c["dataPath"])
                expected_c = raw_c[0].astype(np.float32, copy=False) - dark_c
                np.testing.assert_allclose(got_c, expected_c, rtol=1e-6, atol=1e-5)

                # L3: Prefetch (no_write_npy=True) warms caches without running subtraction or creating temp files.
                before_tmp = sc.tmp_dir
                with unittest.mock.patch.object(ew.np, "subtract", side_effect=AssertionError("must not subtract during prefetch")):
                    res_pf = sc._read_frame(0, no_write_npy=True)
                self.assertTrue(res_pf["ok"])
                self.assertEqual(res_pf["dataPath"], "")
                self.assertEqual(sc.tmp_dir, before_tmp)
            finally:
                sc.cleanup()
        finally:
            ew.extra_data = orig_extra


    def test_wave7_native_dark_kernel_parity_and_bitwise_u32(self) -> None:
        kernels = ew._load_native_dark_kernels()
        self.assertIsNotNone(kernels, "expected libdioptas_euxfel_kernels to load")
        rng = np.random.default_rng(777)
        for dt in (np.uint16, np.int16, np.uint32, np.int32, np.float32, np.float64):
            if np.issubdtype(dt, np.floating):
                stack = rng.uniform(-50, 500, size=(6, 1000, 1000)).astype(dt)
                stack[0, 3, 7] = np.nan
                stack[1, 3, 8] = np.inf
                stack[:, 4, 9] = np.nan
            elif dt in (np.uint16, np.uint32):
                stack = rng.integers(0, 60000, size=(6, 1000, 1000), dtype=dt)
                stack[2, 5, 5] = 65000
            else:
                stack = rng.integers(-1000, 10000, size=(6, 1000, 1000), dtype=dt)
                stack[2, 5, 5] = 30000
            orig_nd = os.environ.get("DIOPTAS_EUXFEL_NATIVE_DARK")
            os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "force"
            try:
                got_nat, _ = ew._compute_fused_trimmed_dark(stack)
                os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "0"
                got_np, _ = ew._compute_fused_trimmed_dark(stack)
            finally:
                if orig_nd is None:
                    os.environ.pop("DIOPTAS_EUXFEL_NATIVE_DARK", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = orig_nd
            self.assertIsNotNone(got_nat)
            self.assertFalse(got_nat.flags.writeable)
            if np.issubdtype(dt, np.integer):
                np.testing.assert_array_equal(got_nat.view(np.uint32), got_np.view(np.uint32))
            else:
                np.testing.assert_allclose(got_nat, got_np, rtol=1e-6, atol=1e-4, equal_nan=True)

        # Bitwise parity for 77 x 29_020_097 uint32 (reproducing Codex M8).
        big_u32 = np.full((77, 235, 225), 29_020_097, dtype=np.uint32)
        orig_nd = os.environ.get("DIOPTAS_EUXFEL_NATIVE_DARK")
        os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "force"
        try:
            got_nat, _ = ew._compute_fused_trimmed_dark(big_u32)
            os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "0"
            got_np, _ = ew._compute_fused_trimmed_dark(big_u32)
        finally:
            if orig_nd is None:
                os.environ.pop("DIOPTAS_EUXFEL_NATIVE_DARK", None)
            else:
                os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = orig_nd
        np.testing.assert_array_equal(got_nat.view(np.uint32), got_np.view(np.uint32))

        # Extreme float outlier median (reproducing Codex M8).
        for dt in (np.float32, np.float64):
            stack3 = np.broadcast_to(
                np.array([1.0, 2.0, 1e25], dtype=dt)[:, None, None], (3, 1200, 1200)
            ).copy()
            os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "force"
            try:
                got_nat, _ = ew._compute_fused_trimmed_dark(stack3)
                os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = "0"
                got_np, _ = ew._compute_fused_trimmed_dark(stack3)
            finally:
                if orig_nd is None:
                    os.environ.pop("DIOPTAS_EUXFEL_NATIVE_DARK", None)
                else:
                    os.environ["DIOPTAS_EUXFEL_NATIVE_DARK"] = orig_nd
            self.assertEqual(float(got_nat[0, 0]), 2.0)
            self.assertEqual(float(got_np[0, 0]), 2.0)

    def test_wave7_native_dark_rejects_unaligned_and_keeps_refs_on_submit_error(self) -> None:
        import gc
        import weakref

        # Unaligned C-contiguous array must safely fall back to NumPy (Codex H4).
        unaligned = np.ndarray(
            (4, 1000, 1000),
            dtype=np.uint16,
            buffer=bytearray(8_000_001),
            offset=1,
        )
        self.assertTrue(unaligned.flags.c_contiguous)
        self.assertFalse(unaligned.flags.aligned)
        unaligned[:] = 42
        got, _ = ew._compute_fused_trimmed_dark(unaligned)
        self.assertIsNotNone(got)
        self.assertEqual(float(got[0, 0]), 42.0)

        # Partial executor failure must keep strong refs to arrays on queued strips (Codex H3).
        captured_fns: list[Any] = []

        class _FailingExecutor:
            def __init__(self) -> None:
                self.calls = 0

            def submit(self, fn: Any, *args: Any) -> Any:
                self.calls += 1
                if self.calls == 2:
                    raise RuntimeError("simulated submit failure")
                captured_fns.append((fn, args))
                fut = ew.Future()
                fut.set_result(None)
                return fut

        stack = np.full((4, 1000, 1000), 5, dtype=np.uint16)
        wref = weakref.ref(stack)
        orig_get_ex = ew._get_dark_executor
        ew._get_dark_executor = lambda: _FailingExecutor()
        try:
            with self.assertRaises(RuntimeError):
                ew._compute_fused_trimmed_dark(stack)
        finally:
            ew._get_dark_executor = orig_get_ex
        del stack
        gc.collect()
        self.assertIsNotNone(wref(), "queued native strip must retain strong ref to src array")
        captured_fns.clear()
        gc.collect()

    def test_wave7_companion_worker_protocol_smoke(self) -> None:
        cw = ew._CompanionWorker()
        try:
            self.assertTrue(cw.is_alive())
            fut = cw.start_request({"op": "clear_cache"})
            res = fut.result(timeout=10.0)
            self.assertTrue(res.get("ok"), res)
        finally:
            cw.close()
        self.assertFalse(cw.is_alive())

    def test_wave7_parallel_companion_alignment_and_lifecycle(self) -> None:
        # In-process mock companion worker implementing open_run + sync_match_frame
        # using real EuxfelSession._find_frame_for_train semantics (H1, H2, M2, M4, M5, H5, N3).
        class _FakeCompanion:
            def __init__(self, entries_by_src: dict[str, list[tuple[int, int, int, int]]]) -> None:
                self.entries_by_src = entries_by_src
                self.closed = False
                self.requests: list[dict[str, Any]] = []
                self._active_src = ""
                self._entries: list[tuple[int, int, int, int]] = []

            def is_alive(self) -> bool:
                return not self.closed

            def is_busy(self) -> bool:
                return False

            def poll(self) -> int | None:
                return 0 if self.closed else None

            def initiate_close(self) -> None:
                self.closed = True

            def terminate_if_running(self) -> None:
                self.closed = True

            def finalize_close(self) -> None:
                self.closed = True

            def close(self, timeout: float = 0.2) -> None:
                self.closed = True

            def start_request(self, req: dict[str, Any]) -> Any:
                self.requests.append(req)
                fut = ew.Future()
                op = req.get("op")
                if op == "open_run":
                    src = req["source"]
                    self._active_src = src
                    self._active_data = str(req.get("data") or "raw")
                    self._entries = list(self.entries_by_src[src])
                    tid, pulse, _, shot = self._entries[0]
                    fut.set_result(
                        {
                            "ok": True,
                            "frame": 0,
                            "frames": len(self._entries),
                            "selectedSource": src,
                            "dataPath": f"/fake/{src}/f0.npy",
                            "euxfel": {
                                "trainId": tid,
                                "pulseIndex": pulse,
                                "shotIndex": shot,
                                "selectedSource": src,
                                "lockedLabel": src,
                            },
                            "companionState": {
                                "selectedSource": src,
                                "lockedLabel": src,
                                "lockedCalibrated": "CORR" in src,
                                "runDir": f"/fake/{req.get('data', 'raw')}/r0001",
                                "data": req.get("data", "raw"),
                                "pulseMode": req.get("pulseMode", "step"),
                                "pulsePicker": dict(req.get("pulsePicker") or {}),
                                "autoDark": dict(req.get("autoDark") or {"enabled": False, "frames": 10}),
                                "frameCount": len(self._entries),
                                "proposal": req.get("proposal"),
                                "runNumber": req.get("run"),
                            },
                        }
                    )
                    return fut
                if op == "sync_match_frame":
                    tmp = ew.EuxfelSession()
                    tmp.selected_source = self._active_src
                    tmp.frame_entries = list(self._entries)
                    tmp.locked_label = self._active_src
                    idx = tmp._find_frame_for_train(
                        int(req.get("targetTid") or 0),
                        req.get("targetShot"),
                        int(req.get("fallbackFrame") or 0),
                        target_pulse=req.get("targetPulse"),
                        target_source=str(req.get("targetSource") or ""),
                    )
                    if idx is None:
                        fut.set_result({"ok": True, "noMatch": True, "lockedLabel": self._active_src})
                    elif req.get("preflightFrame") is not None and idx == int(req["preflightFrame"]):
                        fut.set_result({"ok": True, "reusePreflight": True, "frame": idx})
                    else:
                        tid, pulse, _, shot = self._entries[idx]
                        fut.set_result(
                            {
                                "ok": True,
                                "frame": idx,
                                "frames": len(self._entries),
                                "selectedSource": self._active_src,
                                "dataPath": f"/fake/{self._active_src}/f{idx}.npy",
                                "euxfel": {
                                    "trainId": tid,
                                    "pulseIndex": pulse,
                                    "shotIndex": shot,
                                    "selectedSource": self._active_src,
                                    "lockedLabel": self._active_src,
                                },
                                "companionState": {
                                    "selectedSource": self._active_src,
                                    "lockedLabel": self._active_src,
                                    "lockedCalibrated": "CORR" in self._active_src,
                                    "runDir": f"/fake/{self._active_data}/r0001",
                                    "data": self._active_data,
                                    "pulseMode": "step",
                                    "pulsePicker": {},
                                    "autoDark": {"enabled": False, "frames": 10},
                                    "frameCount": len(self._entries),
                                    "proposal": 11658,
                                    "runNumber": 1,
                                },
                            }
                        )
                    return fut
                fut.set_result({"ok": False})
                return fut

        entries = {
            "VAREX2/DET/IMAGE:image": [(100, 0, 1, 0), (101, 0, 1, 1), (102, 0, 1, 2), (103, 0, 1, 3)],
            "JF/CORR/IMAGE:image": [(200, 0, 1, 1)],
            "MP/CORR/IMAGE:image": [(100, 0, 2, 1), (100, 1, 2, 1)],
            "VAREX_FLAKY/DET/IMAGE:image": [(100, 0, 1, 0)],
        }
        sess = ew.EuxfelSession()
        created: list[_FakeCompanion] = []

        def _factory(_env: dict[str, str]) -> _FakeCompanion:
            w = _FakeCompanion(entries)
            created.append(w)
            return w

        sess._companion_worker_factory = _factory
        sess.run_obj = object()
        sess.proposal = 11658
        sess.run_number = 1
        sess.data_type = "raw"
        sess.selected_source = "VAREX1/DET/IMAGE:image"
        sess.config_states = {
            0: {"selected_source": "VAREX1/DET/IMAGE:image", "data_type": "raw"},
            1: {"selected_source": "VAREX2/DET/IMAGE:image", "data_type": "raw"},
            2: {"selected_source": "JF/CORR/IMAGE:image", "data_type": "proc"},
        }
        try:
            # H1: Staggered 2xVarex must pick train 102 (exact match), NOT 100.
            # Jungfrau train 200 with matching shot=1 must NOT match train 102.
            pf: dict[int, Any] = {}
            for idx in (1, 2):
                cw = sess._get_companion_worker(idx)
                src = sess.config_states[idx]["selected_source"]
                pf[idx] = (cw.start_request({"op": "open_run", "source": src, "data": sess.config_states[idx]["data_type"], "proposal": 11658, "run": 1}), dict(sess.config_states[idx]))
            comps, warns = sess._sync_companion_configs(
                102, 1, 0, require_same_run=False, target_pulse=0, preflight_futures=pf
            )
            self.assertEqual(len(comps), 1)
            self.assertEqual(comps[0]["configIndex"], 1)
            self.assertEqual(comps[0]["euxfel"]["trainId"], 102)
            self.assertTrue(any("JF/CORR/IMAGE:image" in w for w in warns), warns)
            # L5: proc companion runDir must not be overwritten with raw primary runDir.
            self.assertEqual(sess.config_states[1]["data_type"], "raw")

            # Flaky Varex ±2: target train 102 with only train 100 available MUST reuse preflight frame 0.
            sess.config_states[3] = {"selected_source": "VAREX_FLAKY/DET/IMAGE:image", "data_type": "raw"}
            cw3 = sess._get_companion_worker(3)
            pf3 = {
                3: (
                    cw3.start_request({"op": "open_run", "source": "VAREX_FLAKY/DET/IMAGE:image", "data": "raw", "proposal": 11658, "run": 1}),
                    dict(sess.config_states[3]),
                )
            }
            comps_f, _ = sess._sync_companion_configs(
                102, 0, 0, require_same_run=False, target_pulse=0, preflight_futures=pf3
            )
            flaky = [c for c in comps_f if c["configIndex"] == 3]
            self.assertEqual(len(flaky), 1)
            self.assertEqual(flaky[0]["euxfel"]["trainId"], 100)
            self.assertEqual(flaky[0]["frame"], 0)

            # H2: Multi-pulse companion target pulse=1 MUST select frame 1, NOT frame 0.
            sess.config_states[2] = {"selected_source": "MP/CORR/IMAGE:image", "data_type": "proc"}
            cw2 = sess._get_companion_worker(2)
            pf2 = {
                2: (
                    cw2.start_request({"op": "open_run", "source": "MP/CORR/IMAGE:image", "data": "proc", "proposal": 11658, "run": 1}),
                    dict(sess.config_states[2]),
                )
            }
            comps_mp, _ = sess._sync_companion_configs(
                100, 1, 0, require_same_run=False, target_pulse=1, preflight_futures=pf2
            )
            mp = [c for c in comps_mp if c["configIndex"] == 2]
            self.assertEqual(len(mp), 1)
            self.assertEqual(mp[0]["frame"], 1)
            self.assertEqual(mp[0]["euxfel"]["pulseIndex"], 1)

            # M4: remove index 1 retires worker 1 and shifts worker 2 -> 1, 3 -> 2.
            w1, w2, w3 = sess._companion_workers[1], sess._companion_workers[2], sess._companion_workers[3]
            sess._handle_sync_config({"action": "remove", "removedIndex": 1, "newIndex": 0})
            self.assertTrue(w1.closed)
            self.assertIs(sess._companion_workers[1], w2)
            self.assertIs(sess._companion_workers[2], w3)

            # M2: clear_cache closes all remaining companions.
            sess.clear_cache()
            self.assertTrue(w2.closed)
            self.assertTrue(w3.closed)
            self.assertEqual(sess._companion_workers, {})
        finally:
            sess.cleanup()

    def test_wave7_companion_startup_failure_timeout_and_cleanup_order(self) -> None:
        import time

        # M5: companion factory raising OSError must not abort primary open.
        sess = ew.EuxfelSession()
        orig_extra = ew.extra_data
        try:
            with tempfile.TemporaryDirectory() as td:
                root = Path(td)
                run_dir = root / "raw" / "r0001"
                run_dir.mkdir(parents=True)
                arr = np.full((1, 32, 32), 7, dtype=np.uint16)
                tids = [100]
                run_obj = _FakeRun(
                    {"HED_EXP_VAREX/CAM/1:daqOutput": {"data.image.pixels": _FakeKeyData(tids, arr, (32, 32))}},
                    {},
                )
                ew.extra_data = types.SimpleNamespace(
                    __version__="test",
                    by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
                    RunDirectory=lambda _p: run_obj,
                    open_run=lambda proposal, run, data="all": run_obj,
                )
                sess._companion_worker_factory = lambda _env: (_ for _ in ()).throw(
                    OSError("EMFILE: too many open files")
                )
                sess.config_states = {
                    0: {"selected_source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels", "data_type": "raw"},
                    1: {"selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels", "data_type": "raw"},
                }
                orig_find = ew._find_proposal_dir
                ew._find_proposal_dir = lambda _p: root
                try:
                    reply = sess.open_run({"proposal": 11658, "run": 1, "data": "raw"})
                    self.assertTrue(reply.get("ok"), reply)
                    self.assertEqual(sess._companion_workers, {})
                finally:
                    ew._find_proposal_dir = orig_find

            # M1: timed-out companion future retires worker from _companion_workers.
            class _TimeoutCompanion:
                def __init__(self) -> None:
                    self.closed = False

                def is_alive(self) -> bool:
                    return not self.closed

                def is_busy(self) -> bool:
                    return False

                def poll(self) -> int | None:
                    return 0 if self.closed else None

                def initiate_close(self) -> None:
                    self.closed = True

                def terminate_if_running(self) -> None:
                    self.closed = True

                def finalize_close(self) -> None:
                    self.closed = True

                def close(self, timeout: float = 0.2) -> None:
                    self.closed = True

                def start_request(self, _req: dict[str, Any]) -> Any:
                    class _TimeoutFut:
                        def result(self, timeout: float | None = None) -> dict[str, Any]:
                            raise TimeoutError("simulated companion timeout")

                    return _TimeoutFut()

            tw = _TimeoutCompanion()
            sess._companion_workers[1] = tw
            sess._sync_companion_configs(
                100,
                0,
                0,
                require_same_run=False,
                preflight_futures={1: (tw.start_request({}), {"selected_source": "VAREX2/DET/IMAGE:image"})},
            )
            self.assertTrue(tw.closed)
            self.assertNotIn(1, sess._companion_workers)
        finally:
            ew.extra_data = orig_extra
            sess.cleanup()

        # H5: cleanup() deletes parent tmp_dir BEFORE waiting on a blocked companion
        # and finishes within a bounded deadline (< 0.8 s).
        sess2 = ew.EuxfelSession()
        tmp_path = Path(tempfile.mkdtemp(prefix="dioptas-h5-test-"))
        (tmp_path / "frame.npy").write_bytes(b"data")
        sess2.tmp_dir = tmp_path
        observed_tmp_exists: list[bool] = []

        class _BlockedCompanion:
            def __init__(self) -> None:
                self._alive = True

            def poll(self) -> int | None:
                return None if self._alive else 0

            def initiate_close(self) -> None:
                observed_tmp_exists.append(tmp_path.exists())

            def terminate_if_running(self) -> None:
                pass

            def finalize_close(self) -> None:
                self._alive = False

        sess2._companion_workers[1] = _BlockedCompanion()
        t0 = time.monotonic()
        sess2.cleanup()
        elapsed = time.monotonic() - t0
        self.assertEqual(observed_tmp_exists, [False], "parent tmp_dir must be deleted before waiting on companions")
        self.assertFalse(tmp_path.exists())
        self.assertLess(elapsed, 0.8, f"cleanup took {elapsed:.3f}s")

    def test_ppu_sequence_start_damnit_ranking_and_stale_rotor_start(self) -> None:
        # 1. Channel ranking prefers HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value
        # ahead of APP_DIPOLE/MDL/DIPOLE_PPU_TOD, MASTER_TIMER_PPU, and rotor.targetPosition.
        chans = [
            "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
            "APP_DIPOLE/MDL/DIPOLE_PPU_TOD::trainTrigger.sequenceStart.value",
            "HED_PLAYGROUND/MDL/MASTER_TIMER_PPU::trainTrigger.sequenceStart.value",
            "HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.actualPosition.value",
        ]
        chans.sort(key=ew._pp_channel_rank)
        self.assertEqual(
            chans,
            [
                "HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                "HED_PLAYGROUND/MDL/MASTER_TIMER_PPU::trainTrigger.sequenceStart.value",
                "APP_DIPOLE/MDL/DIPOLE_PPU_TOD::trainTrigger.sequenceStart.value",
                "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
                "HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.actualPosition.value",
            ],
        )

        # 2. DAMNIT sequenceStart matching: stale previous-run value, armed 50 trains early,
        # multi-shot run (like p010476 r24), multi-train burst (numberOfTrains > 1),
        # repetitive mode fallback, and dark run with only past sequenceStart.
        tids = np.arange(1000, 1100, dtype=np.int64)
        seq_single = np.where(tids < 1010, 950, 1060)
        pairs, closed = ew._detect_pulse_picker_transitions_detail(
            tids,
            seq_single,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=np.ones_like(tids),
        )
        self.assertEqual(pairs, [(1060, 1)])
        self.assertEqual(closed, {1060})

        seq_multi = np.where(tids < 1010, 950, np.where(tids < 1050, 1025, 1080))
        pairs_m, closed_m = ew._detect_pulse_picker_transitions_detail(
            tids,
            seq_multi,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=1,
        )
        self.assertEqual(pairs_m, [(1025, 1), (1080, 2)])
        self.assertEqual(closed_m, {1025, 1080})

        pairs_burst, closed_burst = ew._detect_pulse_picker_transitions_detail(
            tids,
            seq_single,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=3,
        )
        self.assertEqual(pairs_burst, [(1060, 1), (1061, 1), (1062, 1)])
        self.assertEqual(closed_burst, {1060, 1061, 1062})

        rep_tids = np.arange(1, 21, dtype=np.int64)
        rep_seq = np.full(20, 0, dtype=np.int64)
        pairs_rep, _ = ew._detect_pulse_picker_transitions_detail(
            rep_tids,
            rep_seq,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            rep_mode_data=(
                np.ones(20, dtype=np.int64),
                np.full(20, 10, dtype=np.int64),
                np.full(20, 1, dtype=np.int64),
            ),
        )
        self.assertEqual(pairs_rep, [(1, 1), (11, 2)])

        dark_seq = np.full(100, 900, dtype=np.int64)
        pairs_dark, closed_dark = ew._detect_pulse_picker_transitions_detail(
            tids,
            dark_seq,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=1,
        )
        self.assertEqual(pairs_dark, [])
        self.assertEqual(closed_dark, set())

        # Distinct consecutive sequenceStart shots (T, T+1) and train-ID gaps
        # between adjacent indices must split into separate shot numbers.
        consec_tids = np.array([100, 101, 102, 103, 104, 105], dtype=np.int64)
        consec_seq = np.array([101, 101, 102, 104, 104, 104], dtype=np.int64)
        pairs_consec, closed_consec = ew._detect_pulse_picker_transitions_detail(
            consec_tids,
            consec_seq,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=1,
        )
        self.assertEqual(pairs_consec, [(101, 1), (102, 2), (104, 3)])
        self.assertEqual(closed_consec, {101, 102, 104})

        gap_tids = np.array([200, 201, 205, 206], dtype=np.int64)
        gap_seq = np.array([201, 201, 201, 201], dtype=np.int64)
        pairs_gap, closed_gap = ew._detect_pulse_picker_transitions_detail(
            gap_tids,
            gap_seq,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=10,
        )
        self.assertEqual(pairs_gap, [(201, 1), (205, 2), (206, 2)])
        self.assertEqual(closed_gap, {201, 205, 206})

        # 3. Stale run-start rotor.targetPosition.value (e.g. 185 -> 35 -> 65 and
        # 185 -> 95 -> 125 ... 155 -> 185) collapses cleanly into single shots.
        rt_tids = list(range(2000, 2020))
        r17_like = [185.0] * 5 + [35.0] + [65.0] * 14
        p17, c17 = ew._detect_pulse_picker_transitions_detail(
            rt_tids,
            r17_like,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
        )
        self.assertEqual(p17, [(2005, 1)])
        self.assertEqual(c17, {2005})

        r24_like = [185.0] * 4 + [95.0] + [125.0] * 5 + [155.0] + [185.0] * 9
        p24, c24 = ew._detect_pulse_picker_transitions_detail(
            rt_tids,
            r24_like,
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
        )
        self.assertEqual(p24, [(2004, 1), (2010, 2)])
        self.assertEqual(c24, {2004, 2010})

    def test_open_run_force_refresh_bypasses_ram_and_disk_caches(self) -> None:
        orig_ed = ew.extra_data
        orig_env = (
            os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE"),
            os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE"),
        )
        open_calls = 0
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp) / "p010476" / "raw" / "r0024"
            run_dir.mkdir(parents=True)
            (run_dir / "RAW-R0024-VAREX01-S00000.h5").write_bytes(b"stub")
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "1"
            os.environ["DIOPTAS_EUXFEL_SHARED_CACHE"] = "0"

            tids = list(range(100, 110))
            frames_v1 = np.full((10, 16, 16), 10.0, dtype=np.float32)
            frames_v2 = np.full((10, 16, 16), 99.0, dtype=np.float32)
            seq_vals = np.where(np.array(tids) < 102, 50, 105)
            nt_vals = np.ones(10, dtype=np.int64)
            state = {"frames": frames_v1}

            def _fake_run_dir(_path: str):
                nonlocal open_calls
                open_calls += 1
                return _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(tids, state["frames"], (16, 16))
                        }
                    },
                    control={
                        "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                            "trainTrigger.sequenceStart.value": _FakeKeyData(tids, seq_vals, ()),
                            "trainTrigger.numberOfTrains.value": _FakeKeyData(tids, nt_vals, ()),
                        }
                    },
                )

            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                RunDirectory=_fake_run_dir,
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            sess = ew.EuxfelSession()
            sess._disk_cache = ew._RollingDiskCache(Path(tmp) / "cache", max_bytes=10_000_000)
            try:
                r1 = sess.open_run({
                    "path": str(run_dir),
                    "pulsePicker": {"enabled": True, "check": False},
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(open_calls, 1)
                self.assertEqual(
                    r1["euxfel"]["pulsePicker"]["channel"],
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                )
                self.assertEqual(r1["euxfel"]["trainId"], 105)
                self.assertEqual(float(np.load(r1["dataPath"]).mean()), 10.0)

                # Mutate underlying data without changing file snapshot.
                state["frames"] = frames_v2
                r_cached = sess.open_run({"path": str(run_dir)})
                self.assertTrue(r_cached["euxfel"]["cache"]["hit"])
                self.assertEqual(open_calls, 1)
                self.assertEqual(float(np.load(r_cached["dataPath"]).mean()), 10.0)

                # Failed forceRefresh (forbidden root or open error) must preserve active cached state.
                r_forbidden = sess.open_run({
                    "path": str(run_dir),
                    "root": str(Path(tmp) / "other_root"),
                    "forceRefresh": True,
                })
                self.assertFalse(r_forbidden["ok"])
                self.assertEqual(sess.run_number, 24)
                self.assertEqual(sess.frame_entries, [(105, 0, 1, 1)])
                self.assertEqual(open_calls, 1)

                def _failing_run_dir(_path: str):
                    nonlocal open_calls
                    open_calls += 1
                    raise RuntimeError("transient GPFS error")

                ew.extra_data.RunDirectory = _failing_run_dir
                r_fail = sess.open_run({"forceRefresh": True})
                self.assertFalse(r_fail["ok"])
                self.assertEqual(open_calls, 2)
                self.assertEqual(sess.frame_entries, [(105, 0, 1, 1)])
                self.assertIsNotNone(sess._active_run_entry)
                self.assertEqual(len(sess._run_cache), 1)
                ew.extra_data.RunDirectory = _fake_run_dir

                # forceRefresh=True must bypass RAM & disk caches and load v2!
                r_fresh = sess.open_run({"forceRefresh": True})
                self.assertTrue(r_fresh["ok"])
                self.assertFalse(r_fresh["euxfel"]["cache"]["hit"])
                self.assertEqual(open_calls, 3)
                self.assertEqual(r_fresh["euxfel"]["trainId"], 105)
                self.assertEqual(float(np.load(r_fresh["dataPath"]).mean()), 99.0)
                self.assertFalse(sess._bypass_disk_read)
            finally:
                sess.cleanup()
                ew.extra_data = orig_ed
                for k, v in zip(("DIOPTAS_EUXFEL_DISK_CACHE", "DIOPTAS_EUXFEL_SHARED_CACHE"), orig_env):
                    if v is None:
                        os.environ.pop(k, None)
                    else:
                        os.environ[k] = v

    def test_step_and_open_run_preserves_shot_index_and_clamps(self) -> None:
        orig_ed = ew.extra_data
        orig_env = (
            os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE"),
            os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            raw_root = Path(tmp) / "exp" / "raw"
            for r in (1, 2, 3, 4):
                d = raw_root / f"r{r:04d}"
                d.mkdir(parents=True)
                (d / f"RAW-R{r:04d}-VAREX01-S00000.h5").write_bytes(b"stub")
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "0"
            os.environ["DIOPTAS_EUXFEL_SHARED_CACHE"] = "0"

            def _make_run(shot_offsets: list[int], base_tid: int, n_trains: int = 30):
                tids = list(range(base_tid, base_tid + n_trains))
                frames = np.full((n_trains, 16, 16), 5.0, dtype=np.float32)
                seq = np.full(n_trains, base_tid - 100, dtype=np.int64)
                for idx_s, off in enumerate(shot_offsets):
                    arm = max(0, off - 2)
                    end = shot_offsets[idx_s + 1] - 2 if idx_s + 1 < len(shot_offsets) else n_trains
                    seq[arm:max(arm + 1, end)] = base_tid + off
                nt = np.ones(n_trains, dtype=np.int64)
                return _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(tids, frames, (16, 16))
                        }
                    },
                    control={
                        "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                            "trainTrigger.sequenceStart.value": _FakeKeyData(tids, seq, ()),
                            "trainTrigger.numberOfTrains.value": _FakeKeyData(tids, nt, ()),
                        }
                    },
                )

            runs_by_name = {
                "r0001": _make_run([5, 15], 1000),        # 2 shots: 1005, 1015
                "r0002": _make_run([4, 12, 22], 2000),    # 3 shots: 2004, 2012, 2022
                "r0003": _make_run([10], 3000),           # 1 shot: 3010
                "r0004": _make_run([], 4000),             # 0 shots (dark)
            }

            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                RunDirectory=lambda p: runs_by_name[Path(p).name],
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            sess = ew.EuxfelSession()
            try:
                # Open r0001 with window=1 (3 frames per shot), jump to Shot 2 (frame 3 = tid 1014).
                r1 = sess.open_run({
                    "path": str(raw_root / "r0001"),
                    "pulsePicker": {"enabled": True, "window": 1, "check": False},
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["totalShots"], 2)
                self.assertEqual(len(sess.frame_entries), 6)
                j2 = sess.handle({"op": "get_frame", "frame": 4})  # inside Shot 2
                self.assertEqual(j2["euxfel"]["shotIndex"], 2)

                # step_run forward to r0002 (3 shots) preserves Shot 2 (first frame of Shot 2 = 2011).
                s2 = sess.handle({"op": "step_run", "direction": 1})
                self.assertTrue(s2["ok"])
                self.assertEqual(s2["euxfel"]["run"], 2)
                self.assertEqual(s2["euxfel"]["shotIndex"], 2)
                self.assertEqual(s2["euxfel"]["totalShots"], 3)
                self.assertEqual(s2["euxfel"]["trainId"], 2011)

                # step_run forward to r0003 (1 shot) clamps Shot 2 -> Shot 1 (first frame = 3009).
                s3 = sess.handle({"op": "step_run", "direction": 1})
                self.assertTrue(s3["ok"])
                self.assertEqual(s3["euxfel"]["run"], 3)
                self.assertEqual(s3["euxfel"]["shotIndex"], 1)
                self.assertEqual(s3["euxfel"]["totalShots"], 1)
                self.assertEqual(s3["euxfel"]["trainId"], 3009)

                # Explicit open_run with shotIndex=3 on 1-shot run clamps cleanly to Shot 1.
                o3 = sess.open_run({"path": str(raw_root / "r0003"), "shotIndex": 3})
                self.assertTrue(o3["ok"])
                self.assertEqual(o3["euxfel"]["shotIndex"], 1)
                self.assertEqual(o3["euxfel"]["trainId"], 3009)

                # step_run forward to dark run r0004 falls back cleanly to frame 0.
                s4 = sess.handle({"op": "step_run", "direction": 1})
                self.assertTrue(s4["ok"])
                self.assertEqual(s4["euxfel"]["run"], 4)
                self.assertTrue(s4["euxfel"]["pulsePickerNoShots"])
                self.assertEqual(s4["frame"], 0)

                # open_latest preserves shotIndex when jumping from r0001 Shot 2 -> r0002 (Shot 2).
                sess.open_run({"path": str(raw_root / "r0001"), "shotIndex": 2})
                # Temporarily hide r0003/r0004 via sibling list to test open_latest to r0002.
                orig_list = ew._list_runs_in_dir
                try:
                    ew._list_runs_in_dir = lambda p: [
                        {"run": 1, "name": "r0001", "path": str(raw_root / "r0001")},
                        {"run": 2, "name": "r0002", "path": str(raw_root / "r0002")},
                    ]
                    ol = sess.handle({"op": "open_latest", "onlyIfNewer": False})
                    self.assertTrue(ol["ok"])
                    self.assertEqual(ol["euxfel"]["run"], 2)
                    self.assertEqual(ol["euxfel"]["shotIndex"], 2)
                    self.assertEqual(ol["euxfel"]["trainId"], 2011)
                finally:
                    ew._list_runs_in_dir = orig_list
            finally:
                sess.cleanup()
                ew.extra_data = orig_ed
                for k, v in zip(("DIOPTAS_EUXFEL_DISK_CACHE", "DIOPTAS_EUXFEL_SHARED_CACHE"), orig_env):
                    if v is None:
                        os.environ.pop(k, None)
                    else:
                        os.environ[k] = v

    def test_codex_review_regressions_burst_single_train_dark_and_refresh(self) -> None:
        # 1. Single-train sequenceStart run (n == 1) must still match.
        p1, c1 = ew._detect_pulse_picker_transitions_detail(
            [105],
            [105],
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
            number_of_trains=1,
        )
        self.assertEqual(p1, [(105, 1)])
        self.assertEqual(c1, {105})
        # Edge-based channel still requires >= 2 trains.
        p_edge, c_edge = ew._detect_pulse_picker_transitions_detail(
            [105],
            [185.0],
            channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
        )
        self.assertEqual(p_edge, [])
        self.assertEqual(c_edge, set())

        orig_ed = ew.extra_data
        orig_env = (
            os.environ.get("DIOPTAS_EUXFEL_DISK_CACHE"),
            os.environ.get("DIOPTAS_EUXFEL_SHARED_CACHE"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            os.environ["DIOPTAS_EUXFEL_DISK_CACHE"] = "1"
            os.environ["DIOPTAS_EUXFEL_SHARED_CACHE"] = "0"
            run_dir = Path(tmp) / "exp" / "raw" / "r0010"
            run_dir.mkdir(parents=True)
            (run_dir / "RAW-R0010-VAREX01-S00000.h5").write_bytes(b"stub")

            tids = list(range(500, 520))
            frames_v1 = np.full((20, 16, 16), 10.0, dtype=np.float32)
            # Strong signal on 3-train burst (510, 511, 512)
            frames_v1[10:13] = 500.0
            frames_v2 = np.full((20, 16, 16), 20.0, dtype=np.float32)
            frames_v2[10:13] = 777.0
            seq = np.full(20, 400, dtype=np.int64)
            seq[8:] = 510
            nt = np.full(20, 3, dtype=np.int64)
            state = {"v1": frames_v1, "v2": frames_v1}

            def _make_run():
                return _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(tids, state["v1"], (16, 16))
                        },
                        "HED_EXP_VAREX/CAM/2:daqOutput": {
                            "data.image.pixels": _FakeKeyData(tids, state["v2"], (16, 16))
                        },
                    },
                    control={
                        "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                            "trainTrigger.sequenceStart.value": _FakeKeyData(tids, seq, ()),
                            "trainTrigger.numberOfTrains.value": _FakeKeyData(tids, nt, ()),
                        }
                    },
                )

            ew.extra_data = types.SimpleNamespace(
                __version__="test",
                RunDirectory=lambda _p: _make_run(),
                by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            )
            sess = ew.EuxfelSession()
            sess._disk_cache = ew._RollingDiskCache(Path(tmp) / "cache", max_bytes=10_000_000)
            try:
                # 2. Multi-train burst grouping preserved with check=True (1 shot, 3 frames)
                r_chk = sess.open_run({
                    "path": str(run_dir),
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r_chk["ok"])
                self.assertEqual(r_chk["euxfel"]["totalShots"], 1)
                self.assertEqual(len(sess.frame_entries), 3)
                self.assertEqual(
                    [(e[0], e[3]) for e in sess.frame_entries],
                    [(510, 1), (511, 1), (512, 1)],
                )
                r_nochk = sess.open_run({
                    "path": str(run_dir),
                    "pulsePicker": {"enabled": True, "window": 0, "check": False},
                })
                self.assertEqual(r_nochk["euxfel"]["totalShots"], 1)
                self.assertEqual(len(sess.frame_entries), 3)

                # Warm disk cache for frames 0 and 1 (tids 500 -> 510, 511)
                f0_old = sess.handle({"op": "get_frame", "frame": 0})
                f1_old = sess.handle({"op": "get_frame", "frame": 1})
                self.assertEqual(float(np.load(f0_old["dataPath"]).mean()), 500.0)
                self.assertEqual(float(np.load(f1_old["dataPath"]).mean()), 500.0)

                # 3. Legacy trimmed_mean_v1 dark cache entry must be ignored.
                scope = sess._disk_cache_scope()
                sess._disk_put_array(
                    "dark",
                    [scope, sess.selected_source, 5, sess.pp_config["channel"], 0, "trimmed_mean_v1"],
                    np.full((16, 16), 9999.0, dtype=np.float32),
                    {"used": 5, "basis": "first"},
                    shareable=True,
                )
                sess._dark_cache.clear()
                sess.auto_dark = {"enabled": True, "frames": 5}
                _, _, legacy_hit = sess._lookup_cached_dark()
                self.assertIsNone(legacy_hit)
                sess.auto_dark = {"enabled": False, "frames": 5}

                # 4. Configure a companion detector + stale companion worker, mutate underlying
                # data without changing file snapshot, then forceRefresh on frame 0 and step to frame 1.
                sess.config_states[1] = {
                    "selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                    "detector_lock": True,
                    "locked_label": "Varex 2",
                    "locked_calibrated": False,
                    "auto_dark": {"enabled": False, "frames": 5},
                    "pulse_mode": "step",
                    "average_run": False,
                    "pp_config": dict(sess.pp_config),
                    "current_frame": 0,
                    "proposal": None,
                    "run_number": 10,
                    "data_type": "raw",
                    "run_dir": str(run_dir),
                }

                stale_closed = {"v": False}

                class _StaleCompanion:
                    def is_alive(self) -> bool:
                        return not stale_closed["v"]

                    def is_busy(self) -> bool:
                        return False

                    def start_request(self, _req):
                        raise AssertionError("forceRefresh must not start stale companion preflight")

                    def initiate_close(self) -> None:
                        stale_closed["v"] = True

                    def terminate_if_running(self) -> None:
                        stale_closed["v"] = True

                    def finalize_close(self) -> None:
                        stale_closed["v"] = True

                sess._companion_workers[1] = _StaleCompanion()
                state["v1"] = frames_v2
                state["v2"] = frames_v2

                r_ref = sess.open_run({
                    "path": str(run_dir),
                    "frame": 0,
                    "forceRefresh": True,
                    "_syncCompanions": True,
                })
                self.assertTrue(r_ref["ok"])
                self.assertTrue(stale_closed["v"])
                self.assertEqual(float(np.load(r_ref["dataPath"]).mean()), 777.0)
                comps = r_ref.get("companionFrames") or []
                self.assertEqual(len(comps), 1)
                self.assertTrue(Path(comps[0]["dataPath"]).is_file())
                self.assertEqual(float(np.load(comps[0]["dataPath"]).mean()), 777.0)

                # Subsequent frame navigation on the force-refreshed run MUST bypass stale disk cache!
                f1_new = sess.handle({"op": "get_frame", "frame": 1})
                self.assertEqual(float(np.load(f1_new["dataPath"]).mean()), 777.0)
            finally:
                sess.cleanup()
                ew.extra_data = orig_ed
                for k, v in zip(("DIOPTAS_EUXFEL_DISK_CACHE", "DIOPTAS_EUXFEL_SHARED_CACHE"), orig_env):
                    if v is None:
                        os.environ.pop(k, None)
                    else:
                        os.environ[k] = v

    def test_shot_check_detects_weak_diffuse_second_shot_and_preserves_closed_shots(self) -> None:
        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
        )
        ew.extra_data = fake_ed
        try:
            # 1. Weak diffuse second shot (+3.2 ADU, no Bragg peaks) on top of +1.5 ADU dark drift
            # must be verified with shift=0 (drifted dark frame at +1 must not falsely trigger).
            rng = np.random.default_rng(123)
            n = 32
            tids = list(range(8000, 8000 + n))
            frames = 20000.0 + rng.normal(0.0, 9.5, size=(n, 256, 256)).astype(np.float32)
            # Slow dark pedestal drift starting before Shot 2
            frames[20:] += 1.5
            # Shot 1 at idx=10 (tid 8010): sharp Bragg spots + weak +3.2 ADU mean
            frames[10] += 3.2
            for r in range(5):
                for c in range(5):
                    frames[10, 40 + r * 30, 40 + c * 30] += 260.0
            # Shot 2 at idx=25 (tid 8025): purely diffuse +3.2 ADU (no Bragg spots)
            frames[25] += 3.2

            seq = np.full(n, 7900, dtype=np.int64)
            seq[2:18] = 8010
            seq[18:] = 8025
            fake_run = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids, frames, (256, 256)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(tids, seq, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(tids, np.ones(n, dtype=np.int64), ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run
            sess = ew.EuxfelSession()
            try:
                res = sess.open_run({
                    "proposal": 10476,
                    "run": 44,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "check": True},
                })
                self.assertTrue(res["ok"])
                self.assertEqual(res["frames"], 2)
                self.assertEqual([e[0] for e in sess.frame_entries], [8010, 8025])
                self.assertTrue(sess.shot_checks_by_tid[8010]["verified"])
                self.assertEqual(sess.shot_checks_by_tid[8010]["shift"], 0)
                self.assertTrue(sess.shot_checks_by_tid[8025]["verified"])
                self.assertEqual(sess.shot_checks_by_tid[8025]["shift"], 0)
            finally:
                sess.cleanup()

            # 2. Explicit discrete PPU shot triggers (closed_tids) preserve a below-threshold
            # second shot and apply the learned +1 lag shift from Shot 1.
            frames2 = 20000.0 + rng.normal(0.0, 9.5, size=(n, 64, 64)).astype(np.float32)
            frames2[11] += 50.0  # strong Shot 1 lagged +1 from tid 8010
            frames2[26] += 0.1   # below-threshold Shot 2 at tid 8025+1
            fake_run2 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids, frames2, (64, 64)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(tids, seq, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(tids, np.ones(n, dtype=np.int64), ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run2
            sess2 = ew.EuxfelSession()
            try:
                res2 = sess2.open_run({
                    "proposal": 10476,
                    "run": 45,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "check": True},
                })
                self.assertTrue(res2["ok"])
                self.assertEqual(res2["frames"], 2)
                self.assertEqual([e[0] for e in sess2.frame_entries], [8011, 8026])
                self.assertTrue(sess2.shot_checks_by_tid[8011]["verified"])
                self.assertEqual(sess2.shot_checks_by_tid[8011]["shift"], 1)
                self.assertFalse(sess2.shot_checks_by_tid[8026]["verified"])
                self.assertEqual(sess2.shot_checks_by_tid[8026]["shift"], 1)
            finally:
                sess2.cleanup()
        finally:
            ew.extra_data = orig_ed

    def test_codex_burst_and_refresh_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            # 1. Burst starting before first_valid_tid keeps its overlapping frames (511, 512).
            det_tids = list(range(511, 518))
            det_frames = np.full((len(det_tids), 16, 16), 100.0, dtype=np.float32)
            det_frames[0:2] += 30.0  # 511, 512 exposed
            pp_tids = list(range(508, 518))
            seq_vals = np.full(len(pp_tids), 510, dtype=np.int64)
            nt_vals = np.full(len(pp_tids), 3, dtype=np.int64)
            fake_run_1 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids, det_frames, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids, seq_vals, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids, nt_vals, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_1
            sess = ew.EuxfelSession()
            try:
                r1 = sess.open_run({
                    "proposal": 10476,
                    "run": 101,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["totalShots"], 1)
                self.assertEqual([e[0] for e in sess.frame_entries], [511, 512])
            finally:
                sess.cleanup()

            # 2. Brighter interior train inside a burst (20, 100, 20) does NOT shift the burst to 511-513.
            rng = np.random.default_rng(7)
            tids_2 = list(range(505, 518))
            frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(tids_2), 32, 32)).astype(np.float32)
            # Burst 510..512 at indices 5..7
            frames_2[5] += 20.0
            frames_2[6] += 100.0
            frames_2[7] += 20.0
            seq_2 = np.full(len(tids_2), 510, dtype=np.int64)
            nt_2 = np.full(len(tids_2), 3, dtype=np.int64)
            fake_run_2 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids_2, frames_2, (32, 32)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(tids_2, nt_2, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_2
            sess2 = ew.EuxfelSession()
            try:
                r2 = sess2.open_run({
                    "proposal": 10476,
                    "run": 102,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 1)
                self.assertEqual([e[0] for e in sess2.frame_entries], [510, 511, 512])
                self.assertEqual(sess2.shot_checks_by_tid[510]["shift"], 0)
            finally:
                sess2.cleanup()

            # 3. Two consecutive explicit sequenceStart bursts (20 then 3 above dark) both survive.
            tids_3 = list(range(505, 520))
            frames_3 = 100.0 + rng.normal(0.0, 2.0, size=(len(tids_3), 32, 32)).astype(np.float32)
            frames_3[5:8] += 20.0   # 510..512
            frames_3[8:11] += 3.0   # 513..515
            seq_3 = np.where(np.array(tids_3) < 513, 510, 513).astype(np.int64)
            nt_3 = np.full(len(tids_3), 3, dtype=np.int64)
            fake_run_3 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids_3, frames_3, (32, 32)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(tids_3, seq_3, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(tids_3, nt_3, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_3
            sess3 = ew.EuxfelSession()
            try:
                r3 = sess3.open_run({
                    "proposal": 10476,
                    "run": 103,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r3["ok"])
                self.assertEqual(r3["euxfel"]["totalShots"], 2)
                self.assertEqual(
                    [e[0] for e in sess3.frame_entries],
                    [510, 511, 512, 513, 514, 515],
                )
            finally:
                sess3.cleanup()

            # 4. Early fallback on probe read failure retains burst span (510..512).
            class _FailingKD(_FakeKeyData):
                def select_trains(self, _sel):
                    raise RuntimeError("simulated read failure")

            sess4 = ew.EuxfelSession()
            try:
                tids_4 = list(range(505, 516))
                kd_fail = _FailingKD(tids_4, np.zeros((len(tids_4), 8, 8), dtype=np.float32), (8, 8))
                fb = sess4._verify_shot_centers(
                    kd_fail,
                    tids_4,
                    {t: 1 for t in tids_4},
                    [(510, 1)],
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                    0,
                    closed_tids={510},
                    burst_end_by_start={510: 512},
                )
                self.assertEqual(len(fb), 1)
                self.assertEqual(fb[0]["tid"], 510)
                self.assertEqual(fb[0]["endTid"], 512)
                self.assertEqual(fb[0]["spanFrames"], 3)
                self.assertFalse(fb[0]["verified"])
            finally:
                sess4.cleanup()

            # 5. Config-aware path-based forceRefresh reloads the active config's saved dir.
            with tempfile.TemporaryDirectory() as tmp:
                dir_a = Path(tmp) / "run_a"
                dir_b = Path(tmp) / "run_b"
                dir_a.mkdir()
                dir_b.mkdir()
                (dir_a / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"a")
                (dir_b / "RAW-R0002-VAREX01-S00000.h5").write_bytes(b"b")
                opened_paths: list[str] = []

                def _fake_rd(p: str):
                    opened_paths.append(str(p))
                    val = 111.0 if "run_a" in str(p) else 222.0
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100, 101], np.full((2, 16, 16), val, dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.RunDirectory = _fake_rd
                sess5 = ew.EuxfelSession()
                try:
                    ra = sess5.open_run({"path": str(dir_a)})
                    self.assertTrue(ra["ok"])
                    sess5._handle_sync_config({"action": "add", "fromIndex": 0, "newIndex": 1})
                    sess5._handle_sync_config({"action": "select", "index": 1})
                    rb = sess5.open_run({"path": str(dir_b), "_syncCompanions": False})
                    self.assertTrue(rb["ok"])
                    # Switch back to config 0 (whose loaded run may still be dir_b).
                    sess5._handle_sync_config({"action": "select", "index": 0})
                    opened_paths.clear()
                    rref = sess5.open_run({"forceRefresh": True})
                    self.assertTrue(rref["ok"])
                    self.assertEqual(opened_paths, [str(dir_a)])
                    self.assertEqual(float(np.load(rref["dataPath"]).mean()), 111.0)
                finally:
                    sess5.cleanup()

            # 6. Companion preflight runs on proposal-based open (forceRefresh=False)
            # and is skipped on forceRefresh=True while closing stale companion workers.
            with tempfile.TemporaryDirectory() as tmp:
                prop_dir = Path(tmp) / "p010476"
                run_dir = prop_dir / "raw" / "r0010"
                run_dir.mkdir(parents=True)
                (run_dir / "RAW-R0010-VAREX01-S00000.h5").write_bytes(b"v")
                ew._find_proposal_dir = lambda _p: prop_dir
                preflight_calls = 0
                closed_workers = 0

                class _CountingCompanion:
                    def __init__(self) -> None:
                        self.closed = False

                    def is_alive(self) -> bool:
                        return not self.closed

                    def is_busy(self) -> bool:
                        return False

                    def start_request(self, _req):
                        nonlocal preflight_calls
                        preflight_calls += 1
                        fut = ew.Future()
                        fut.set_result({"ok": False, "error": "stub"})
                        return fut

                    def initiate_close(self) -> None:
                        nonlocal closed_workers
                        if not self.closed:
                            self.closed = True
                            closed_workers += 1

                    def terminate_if_running(self) -> None:
                        self.initiate_close()

                    def finalize_close(self) -> None:
                        self.initiate_close()

                def _fake_open_comp(proposal: int, run: int, data: str = "all"):
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [200, 201], np.full((2, 16, 16), 50.0, dtype=np.float32), (16, 16)
                                )
                            },
                            "HED_EXP_VAREX/CAM/2:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [200, 201], np.full((2, 16, 16), 60.0, dtype=np.float32), (16, 16)
                                )
                            },
                        },
                        control={},
                    )

                fake_ed.open_run = _fake_open_comp
                sess6 = ew.EuxfelSession()
                sess6._companion_worker_factory = lambda _idx: _CountingCompanion()
                try:
                    sess6.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "Varex 2",
                        "locked_calibrated": False,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": dict(sess6.pp_config),
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 10,
                        "data_type": "raw",
                        "run_dir": str(run_dir),
                    }
                    r_norm = sess6.open_run({
                        "proposal": 10476,
                        "run": 10,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "_syncCompanions": True,
                    })
                    self.assertTrue(r_norm["ok"])
                    self.assertGreaterEqual(preflight_calls, 1)
                    calls_after_norm = preflight_calls
                    r_force = sess6.open_run({
                        "proposal": 10476,
                        "run": 10,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "forceRefresh": True,
                        "_syncCompanions": True,
                    })
                    self.assertTrue(r_force["ok"])
                    self.assertEqual(preflight_calls, calls_after_norm)
                    self.assertGreaterEqual(closed_workers, 1)
                finally:
                    sess6.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_followup_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(19)

            # 1. Shifted burst 510..512 with +1 lag across detector gap 512 -> 540
            # must NOT include train 540.
            tids_1 = [505, 506, 507, 508, 509, 510, 511, 512, 540, 541]
            frames_1 = 100.0 + rng.normal(0.0, 2.0, size=(len(tids_1), 16, 16)).astype(np.float32)
            # Signal lagged +1: 511, 512, 540 (540 is unrelated post-gap frame)
            frames_1[6] += 40.0  # 511
            frames_1[7] += 40.0  # 512
            frames_1[8] += 40.0  # 540
            pp_tids_1 = list(range(505, 516))
            seq_1 = np.full(len(pp_tids_1), 510, dtype=np.int64)
            nt_1 = np.full(len(pp_tids_1), 3, dtype=np.int64)
            fake_run_1 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids_1, frames_1, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_1
            sess1 = ew.EuxfelSession()
            try:
                r1 = sess1.open_run({
                    "proposal": 10476,
                    "run": 201,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r1["ok"])
                self.assertEqual([e[0] for e in sess1.frame_entries], [511, 512])
            finally:
                sess1.cleanup()

            # 2. Missing trigger train at 520 with detector gap through 539 (next train 540)
            # must NOT retain train 540 as shot 2.
            tids_2 = list(range(505, 513)) + [540, 541]
            frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(tids_2), 16, 16)).astype(np.float32)
            frames_2[5] += 50.0  # verified shot at 510
            pp_tids_2 = list(range(505, 525))
            seq_2 = np.where(np.array(pp_tids_2) < 515, 510, 520).astype(np.int64)
            nt_2 = np.ones(len(pp_tids_2), dtype=np.int64)
            fake_run_2 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids_2, frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_2, nt_2, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_2
            sess2 = ew.EuxfelSession()
            try:
                r2 = sess2.open_run({
                    "proposal": 10476,
                    "run": 202,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 1)
                self.assertEqual([e[0] for e in sess2.frame_entries], [510])
            finally:
                sess2.cleanup()

            # 3. Adjacent 2-train bursts 510-511 (dark) and 512-513 (bright) must NOT
            # allow burst 1's +2 probe to consume burst 2 and make shot 2 unreachable.
            tids_3 = list(range(505, 518))
            frames_3 = 100.0 + rng.normal(0.0, 2.0, size=(len(tids_3), 16, 16)).astype(np.float32)
            frames_3[7] += 40.0  # 512
            frames_3[8] += 40.0  # 513
            seq_3 = np.where(np.array(tids_3) < 512, 510, 512).astype(np.int64)
            nt_3 = np.full(len(tids_3), 2, dtype=np.int64)
            fake_run_3 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(tids_3, frames_3, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(tids_3, seq_3, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(tids_3, nt_3, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_3
            sess3 = ew.EuxfelSession()
            try:
                r3 = sess3.open_run({
                    "proposal": 10476,
                    "run": 203,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r3["ok"])
                self.assertEqual(r3["euxfel"]["totalShots"], 2)
                self.assertEqual(
                    [(e[0], e[3]) for e in sess3.frame_entries],
                    [(510, 1), (511, 1), (512, 2), (513, 2)],
                )
            finally:
                sess3.cleanup()

            # 4 & 5. Path-opened raw run with proc companion cached under proposal key:
            # forceRefresh invalidates alternate cache entries (returning 20.0, bypass_disk_read=True)
            # AND preserves opened_by_path across companion sync so refreshing the companion uses RunDirectory.
            with tempfile.TemporaryDirectory() as tmp:
                prop_dir = Path(tmp) / "p010476"
                raw_dir = prop_dir / "raw" / "r0001"
                proc_dir = prop_dir / "proc" / "r0001"
                raw_dir.mkdir(parents=True)
                proc_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"r")
                (proc_dir / "CORR-R0001-VAREX02-S00000.h5").write_bytes(b"p")
                ew._find_proposal_dir = lambda _p: prop_dir
                val_box = {"v": 10.0}
                calls: list[tuple[str, Any]] = []

                def _fake_rd(p: str):
                    calls.append(("path", str(p)))
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100], np.full((1, 16, 16), val_box["v"], dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                def _fake_open_prop(proposal: int, run: int, data: str = "all"):
                    calls.append(("prop", (proposal, run, data)))
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/2:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100], np.full((1, 16, 16), val_box["v"], dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.RunDirectory = _fake_rd
                fake_ed.open_run = _fake_open_prop
                sess4 = ew.EuxfelSession()
                try:
                    sess4.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "Varex 2",
                        "locked_calibrated": True,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": dict(sess4.pp_config),
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 1,
                        "data_type": "proc",
                    }
                    r_init = sess4.open_run({
                        "path": str(raw_dir),
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    })
                    self.assertTrue(r_init["ok"])
                    self.assertEqual(float(np.load(r_init["dataPath"]).mean()), 10.0)
                    self.assertEqual(float(np.load(r_init["companionFrames"][0]["dataPath"]).mean()), 10.0)

                    val_box["v"] = 20.0
                    r_ref = sess4.open_run({
                        "path": str(raw_dir),
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "forceRefresh": True,
                    })
                    self.assertTrue(r_ref["ok"])
                    self.assertEqual(float(np.load(r_ref["dataPath"]).mean()), 20.0)
                    self.assertEqual(float(np.load(r_ref["companionFrames"][0]["dataPath"]).mean()), 20.0)
                    for k_cache, entry in sess4._run_cache.items():
                        if k_cache[0] == "prop" and k_cache[1:3] == (10476, 1):
                            self.assertTrue(entry.bypass_disk_read)
                    # Now test opened_by_path preservation when both configs share raw_dir
                    sess4.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "Varex 1",
                        "locked_calibrated": False,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": dict(sess4.pp_config),
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 1,
                        "data_type": "raw",
                        "run_dir": str(raw_dir),
                    }
                    sess4.open_run({
                        "path": str(raw_dir),
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    })
                    self.assertTrue(sess4.config_states[1].get("opened_by_path"))
                    sess4._handle_sync_config({"action": "select", "index": 1})
                    calls.clear()
                    r_comp_ref = sess4.open_run({"forceRefresh": True})
                    self.assertTrue(r_comp_ref["ok"])
                    self.assertEqual(calls, [("path", str(raw_dir))])
                finally:
                    sess4.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round3_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(29)

            def _run_case(det_tids, starts, burst_len, bright_tids):
                frames = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids), 16, 16)).astype(np.float32)
                for i, t in enumerate(det_tids):
                    if t in bright_tids:
                        frames[i] += 50.0
                pp_tids = list(range(min(det_tids[0], min(starts)) - 2, max(det_tids[-1], max(starts) + burst_len) + 2))
                seq = np.full(len(pp_tids), starts[0] - 100, dtype=np.int64)
                for s_tid in starts:
                    seq = np.where(np.array(pp_tids) >= s_tid - 1, s_tid, seq)
                nt = np.full(len(pp_tids), burst_len, dtype=np.int64)
                fake_run = _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(det_tids, frames, (16, 16)),
                        }
                    },
                    control={
                        "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                            "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids, seq, ()),
                            "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids, nt, ()),
                        }
                    },
                )
                fake_ed.open_run = lambda proposal, run, data="all": fake_run
                s = ew.EuxfelSession()
                try:
                    r = s.open_run({
                        "proposal": 10476,
                        "run": 300,
                        "data": "raw",
                        "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    })
                    self.assertTrue(r["ok"])
                    return r, list(s.frame_entries), dict(s.shot_checks_by_tid)
                finally:
                    s.cleanup()

            # 1. Shifted burst must not extend across the next explicit trigger.
            r1, entries1, _ = _run_case(
                list(range(505, 514)),
                [510, 512],
                2,
                {511, 512},
            )
            self.assertEqual(r1["euxfel"]["totalShots"], 2)
            self.assertEqual([(e[0], e[3]) for e in entries1], [(511, 1), (512, 2), (513, 2)])

            # 2. Unprobed burst that only overlaps detector trains after applying +1 lag is retained.
            r2, entries2, checks2 = _run_case(
                list(range(505, 518)) + list(range(520, 525)),
                [510, 514, 518],
                2,
                {511, 512, 515, 516, 520},
            )
            self.assertEqual(r2["euxfel"]["totalShots"], 3)
            self.assertEqual(
                [(e[0], e[3]) for e in entries2],
                [(511, 1), (512, 1), (515, 2), (516, 2), (520, 3)],
            )
            self.assertEqual(checks2[520]["shift"], 1)

            # 3. Missing train 511 inside burst lag uses train-ID difference (+2), not index (+1).
            r3, entries3, checks3 = _run_case(
                list(range(505, 511)) + list(range(512, 518)),
                [510],
                3,
                {512, 513, 514},
            )
            self.assertEqual(r3["euxfel"]["totalShots"], 1)
            self.assertEqual([(e[0], e[3]) for e in entries3], [(512, 1), (513, 1), (514, 1)])
            self.assertEqual(checks3[512]["shift"], 2)

            # 4. Companion-only open from a proposal-based session opening a directory
            # preserves opened_by_path=True on the synced companion.
            with tempfile.TemporaryDirectory() as tmp:
                prop_dir = Path(tmp) / "p010476"
                dir_run = prop_dir / "raw" / "r0002"
                dir_run.mkdir(parents=True)
                (dir_run / "RAW-R0002-VAREX02-S00000.h5").write_bytes(b"v2")
                prop_r1 = prop_dir / "raw" / "r0001"
                prop_r1.mkdir(parents=True)
                (prop_r1 / "RAW-R0001-VAREX01-S00000.h5").write_bytes(b"v1")
                ew._find_proposal_dir = lambda _p: prop_dir
                open_calls: list[tuple[str, Any]] = []

                def _fake_prop_open(proposal: int, run: int, data: str = "all"):
                    open_calls.append(("prop", (proposal, run, data)))
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100], np.full((1, 16, 16), 10.0, dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                def _fake_dir_open(p: str):
                    open_calls.append(("path", str(p)))
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/2:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100], np.full((1, 16, 16), 25.0, dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.open_run = _fake_prop_open
                fake_ed.RunDirectory = _fake_dir_open
                s4 = ew.EuxfelSession()
                try:
                    # Start with a proposal-based active session locked to VAREX1.
                    rp = s4.open_run({
                        "proposal": 10476,
                        "run": 1,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    })
                    self.assertTrue(rp["ok"])
                    # Companion config 1 locked to VAREX2.
                    s4.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "Varex 2",
                        "locked_calibrated": False,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": dict(s4.pp_config),
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 1,
                        "data_type": "raw",
                        "run_dir": str(prop_r1),
                        "opened_by_path": False,
                    }
                    # Open directory lacking VAREX1 but containing VAREX2 -> companion-only open.
                    r_dir = s4.open_run({"path": str(dir_run)})
                    self.assertTrue(r_dir["ok"])
                    self.assertTrue(r_dir.get("keepActiveImage"))
                    self.assertTrue(r_dir["companionFrames"][0]["euxfel"]["openedByPath"])
                    self.assertTrue(s4.config_states[1]["opened_by_path"])
                    # Switching to config 1 and refreshing must use RunDirectory(dir_run).
                    s4._handle_sync_config({"action": "select", "index": 1})
                    open_calls.clear()
                    r_ref = s4.open_run({"forceRefresh": True})
                    self.assertTrue(r_ref["ok"])
                    self.assertEqual(open_calls[0], ("path", str(dir_run)))
                finally:
                    s4.cleanup()

            # 5. Binary-search inference stays fast (non-quadratic) on 5,000+ closed triggers.
            import time as _t
            n_big = 10_000
            tids_big = list(range(1000, 1000 + n_big))
            raw_big = [(t, i + 1) for i, t in enumerate(range(1010, 1000 + n_big, 2))]
            closed_big = {t for t, _ in raw_big}
            probe_data = np.full((n_big, 8, 8), 10.0, dtype=np.float32)
            probe_data[10] = 60.0
            probe_data[12] = 60.0
            kd_big = _FakeKeyData(tids_big, probe_data, (8, 8))
            s5 = ew.EuxfelSession()
            try:
                t0_wall = _t.monotonic()
                res_big = s5._verify_shot_centers(
                    kd_big,
                    tids_big,
                    {t: 1 for t in tids_big},
                    raw_big,
                    "PP::seq",
                    0,
                    closed_tids=closed_big,
                )
                elapsed = _t.monotonic() - t0_wall
                self.assertEqual(len(res_big), len(raw_big))
                self.assertLess(elapsed, 0.5)
            finally:
                s5.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round4_regressions(self) -> None:
        import time as _t

        orig_ed = ew.extra_data
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(37)

            # 1. Offset +1 burst 510..512 across PPU train gap 512 -> 540 must NOT include 513..539.
            det_tids_1 = list(range(508, 543))
            det_frames_1 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_1), 16, 16)).astype(np.float32)
            for t in (511, 512, 540):
                det_frames_1[det_tids_1.index(t)] += 40.0
            pp_tids_1 = [508, 509, 510, 511, 512, 540, 541]
            seq_1 = np.full(len(pp_tids_1), 510, dtype=np.int64)
            nt_1 = np.full(len(pp_tids_1), 3, dtype=np.int64)
            fake_run_1 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_1, det_frames_1, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_1
            s1 = ew.EuxfelSession()
            try:
                r1 = s1.open_run({
                    "proposal": 10476,
                    "run": 401,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "offset": 1, "window": 0, "check": True},
                })
                self.assertTrue(r1["ok"])
                entry_tids_1 = [e[0] for e in s1.frame_entries]
                self.assertEqual(entry_tids_1, [511, 512, 540])
                self.assertEqual(r1["euxfel"]["totalShots"], 1)
                self.assertEqual([e[3] for e in s1.frame_entries], [1, 1, 1])
            finally:
                s1.cleanup()

            # 2. Consecutive single-train triggers 510, 511 with detector starting at bright 511:
            # trigger 510 must not claim 511 as shot 1 with unreachable shot 2.
            det_tids_2 = list(range(511, 516))
            det_frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_2), 16, 16)).astype(np.float32)
            det_frames_2[0] += 50.0  # bright 511
            pp_tids_2 = list(range(508, 516))
            seq_2 = np.where(np.array(pp_tids_2) < 511, 510, 511).astype(np.int64)
            nt_2 = np.ones(len(pp_tids_2), dtype=np.int64)
            fake_run_2 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_2, det_frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_2, nt_2, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_2
            s2 = ew.EuxfelSession()
            try:
                r2 = s2.open_run({
                    "proposal": 10476,
                    "run": 402,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 1)
                self.assertEqual([e[0] for e in s2.frame_entries], [511])
            finally:
                s2.cleanup()

            # 3. Ambiguous unobserved burst start (518-519 missing, 520 bright) must NOT
            # vote shift=0 against verified +1 lag on burst 510-511.
            det_tids_3 = list(range(505, 518)) + list(range(520, 536))
            det_frames_3 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_3), 16, 16)).astype(np.float32)
            for t in (511, 512, 520, 531, 532):
                det_frames_3[det_tids_3.index(t)] += 50.0
            pp_tids_3 = list(range(505, 536))
            seq_3 = np.where(
                np.array(pp_tids_3) < 517,
                510,
                np.where(np.array(pp_tids_3) < 529, 518, 530),
            ).astype(np.int64)
            nt_3 = np.full(len(pp_tids_3), 2, dtype=np.int64)
            fake_run_3 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_3, det_frames_3, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_3, seq_3, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_3, nt_3, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_3
            s3 = ew.EuxfelSession()
            try:
                r3 = s3.open_run({
                    "proposal": 10476,
                    "run": 403,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r3["ok"])
                self.assertEqual(r3["euxfel"]["totalShots"], 3)
                self.assertEqual(
                    [(e[0], e[3]) for e in s3.frame_entries],
                    [(511, 1), (512, 1), (520, 2), (531, 3), (532, 3)],
                )
            finally:
                s3.cleanup()

            # 4. Burst 510..512 with all-dark detector data starting at 513 must report
            # pulsePickerNoShots=True instead of retaining lag-only train 513.
            det_tids_4 = list(range(513, 520))
            det_frames_4 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_4), 16, 16)).astype(np.float32)
            pp_tids_4 = list(range(508, 520))
            seq_4 = np.full(len(pp_tids_4), 510, dtype=np.int64)
            nt_4 = np.full(len(pp_tids_4), 3, dtype=np.int64)
            fake_run_4 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_4, det_frames_4, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_4, seq_4, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_4, nt_4, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_4
            s4 = ew.EuxfelSession()
            try:
                r4 = s4.open_run({
                    "proposal": 10476,
                    "run": 404,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r4["ok"])
                self.assertTrue(r4["euxfel"]["pulsePickerNoShots"])
            finally:
                s4.cleanup()

            # 5. Probe-read-failure fallback on 5,000 two-train bursts over 10,000 detector
            # trains completes quickly (O(N log N)) and preserves burst spans.
            class _FailingKD(_FakeKeyData):
                def select_trains(self, _sel):
                    raise RuntimeError("simulated read failure")

            n_big = 10_000
            tids_big = list(range(1000, 1000 + n_big))
            raw_big = [(t, i + 1) for i, t in enumerate(range(1000, 1000 + n_big, 2))]
            burst_end_big = {t: t + 1 for t, _ in raw_big}
            kd_fail = _FailingKD(tids_big, np.zeros((n_big, 8, 8), dtype=np.float32), (8, 8))
            s5 = ew.EuxfelSession()
            try:
                t0_wall = _t.monotonic()
                fb = s5._verify_shot_centers(
                    kd_fail,
                    tids_big,
                    {t: 1 for t in tids_big},
                    raw_big,
                    "PP::seq",
                    0,
                    closed_tids={t for t, _ in raw_big},
                    burst_end_by_start=burst_end_big,
                )
                elapsed = _t.monotonic() - t0_wall
                self.assertEqual(len(fb), len(raw_big))
                self.assertEqual(fb[0]["endTid"], fb[0]["tid"] + 1)
                self.assertEqual(fb[0]["spanFrames"], 2)
                self.assertLess(elapsed, 0.25)
            finally:
                s5.cleanup()

            # 6. Ambiguous burst start with missing trigger train 520 still applies
            # learned +1 lag from burst 510-511 so exposed tail 522 is preserved.
            det_tids_6 = list(range(505, 520)) + list(range(521, 526))
            det_frames_6 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_6), 16, 16)).astype(np.float32)
            for t in (511, 512, 521, 522):
                det_frames_6[det_tids_6.index(t)] += 50.0
            pp_tids_6 = list(range(505, 526))
            seq_6 = np.where(np.array(pp_tids_6) < 519, 510, 520).astype(np.int64)
            nt_6 = np.full(len(pp_tids_6), 2, dtype=np.int64)
            fake_run_6 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_6, det_frames_6, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_6, seq_6, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_6, nt_6, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_6
            s6 = ew.EuxfelSession()
            try:
                r6 = s6.open_run({
                    "proposal": 10476,
                    "run": 406,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r6["ok"])
                self.assertEqual(r6["euxfel"]["totalShots"], 2)
                self.assertEqual(
                    [(e[0], e[3]) for e in s6.frame_entries],
                    [(511, 1), (512, 1), (521, 2), (522, 2)],
                )
            finally:
                s6.cleanup()

            # 7. Missing singleton trigger 520 in an all-dark run with detector trains
            # 500-503 and 540-543 must report pulsePickerNoShots=True (not claim 540).
            det_tids_7 = [500, 501, 502, 503, 540, 541, 542, 543]
            det_frames_7 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_7), 16, 16)).astype(np.float32)
            pp_tids_7 = [518, 519, 520, 521]
            seq_7 = np.full(len(pp_tids_7), 520, dtype=np.int64)
            nt_7 = np.ones(len(pp_tids_7), dtype=np.int64)
            fake_run_7 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_7, det_frames_7, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_7, seq_7, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_7, nt_7, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_7
            s7 = ew.EuxfelSession()
            try:
                r7 = s7.open_run({
                    "proposal": 10476,
                    "run": 407,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r7["ok"])
                self.assertTrue(r7["euxfel"]["pulsePickerNoShots"])
            finally:
                s7.cleanup()
        finally:
            ew.extra_data = orig_ed

    def test_codex_round5_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(2026)

            # 1. Ambiguous 2-train burst with missing first train + verified +2 lag
            # must bound BOTH ends of the shifted interval ([517, 518], excluding dark 516).
            det_tids_1 = [505, 506, 507, 508, 509, 510, 511, 512, 513, 514, 516, 517, 518, 519]
            det_frames_1 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_1), 16, 16)).astype(np.float32)
            for t in (512, 513, 517, 518):
                det_frames_1[det_tids_1.index(t)] += 50.0
            pp_tids_1 = list(range(505, 520))
            seq_1 = np.where(np.array(pp_tids_1) < 514, 510, 515).astype(np.int64)
            nt_1 = np.full(len(pp_tids_1), 2, dtype=np.int64)
            fake_run_1 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_1, det_frames_1, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_1
            s1 = ew.EuxfelSession()
            try:
                r1 = s1.open_run({
                    "proposal": 10476,
                    "run": 501,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["totalShots"], 2)
                self.assertEqual(
                    [(e[0], e[3]) for e in s1.frame_entries],
                    [(512, 1), (513, 1), (517, 2), (518, 2)],
                )
            finally:
                s1.cleanup()

            # Ambiguous burst whose shifted interval has zero overlap must be dropped.
            det_tids_1b = [505, 506, 507, 508, 509, 510, 511, 512, 513, 514, 516]
            det_frames_1b = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_1b), 16, 16)).astype(np.float32)
            for t in (512, 513, 516):
                det_frames_1b[det_tids_1b.index(t)] += 50.0
            fake_run_1b = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_1b, det_frames_1b, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_1b
            s1b = ew.EuxfelSession()
            try:
                r1b = s1b.open_run({
                    "proposal": 10476,
                    "run": 502,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r1b["ok"])
                self.assertEqual(r1b["euxfel"]["totalShots"], 1)
                self.assertEqual(
                    [(e[0], e[3]) for e in s1b.frame_entries],
                    [(512, 1), (513, 1)],
                )
            finally:
                s1b.cleanup()

            # 2. Overlapping window=1 preserves explicit shot centers for both
            # sequenceStart triggers, non-sequenceStart triggers, and checked rebuild.
            seq_tids = np.array([508, 509, 510, 511, 512, 513], dtype=np.int64)
            seq_vals = np.array([510, 510, 510, 511, 511, 511], dtype=np.int64)
            seq_nt = np.ones(len(seq_tids), dtype=np.int64)
            pairs_seq = ew.detect_pulse_picker_transitions(
                seq_tids,
                seq_vals,
                offset=0,
                window=1,
                channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                number_of_trains=seq_nt,
            )
            self.assertEqual(pairs_seq, [(509, 1), (510, 1), (511, 2), (512, 2)])

            gen_vals = np.array([0, 0, 1, 2, 2, 2], dtype=np.int64)
            pairs_gen = ew.detect_pulse_picker_transitions(
                seq_tids,
                gen_vals,
                offset=0,
                window=1,
                channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
            )
            self.assertEqual(pairs_gen, [(509, 1), (510, 1), (511, 2), (512, 2)])

            det_frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(seq_tids), 16, 16)).astype(np.float32)
            det_frames_2[2] += 50.0  # 510
            det_frames_2[3] += 50.0  # 511
            fake_run_2 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(seq_tids.tolist(), det_frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(seq_tids.tolist(), seq_vals, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(seq_tids.tolist(), seq_nt, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_2
            s2 = ew.EuxfelSession()
            try:
                r2 = s2.open_run({
                    "proposal": 10476,
                    "run": 503,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 1, "check": True},
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(
                    [(e[0], e[3]) for e in s2.frame_entries],
                    [(509, 1), (510, 1), (511, 2), (512, 2)],
                )
            finally:
                s2.cleanup()

            # 3. Unchecked open_run clamps requested shotIndex to available detector entries.
            det_tids_3 = [509, 510, 514, 515]  # trigger 520 missing on detector
            det_frames_3 = np.full((len(det_tids_3), 16, 16), 10.0, dtype=np.float32)
            pp_tids_3 = list(range(508, 523))
            seq_3 = np.array(
                [510 if t < 513 else (515 if t < 518 else 520) for t in pp_tids_3],
                dtype=np.int64,
            )
            nt_3 = np.ones(len(pp_tids_3), dtype=np.int64)
            fake_run_3 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_3, det_frames_3, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_3, seq_3, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_3, nt_3, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_3
            s3 = ew.EuxfelSession()
            try:
                r3 = s3.open_run({
                    "proposal": 10476,
                    "run": 504,
                    "data": "raw",
                    "shotIndex": 3,
                    "pulsePicker": {"enabled": True, "window": 0, "check": False},
                })
                self.assertTrue(r3["ok"])
                self.assertEqual(r3["euxfel"]["shotIndex"], 2)
                self.assertEqual(r3["euxfel"]["trainId"], 515)
                # Missing middle shot falls back to preceding available shot.
                s3.frame_entries = [(510, None, 1, 1), (520, None, 1, 3)]
                s3.total_shots = 3
                self.assertEqual(s3._frame_index_for_shot(2), 0)
            finally:
                s3.cleanup()

            # 4 & 5. forceRefresh invalidates alternate data-type disk cache and
            # applies refresh bypass + atomic rollback on companion-only opens.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0505"
                proc_dir = prop_dir / "proc" / "r0505"
                raw_dir.mkdir(parents=True)
                proc_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0505.h5").write_bytes(b"r")
                (proc_dir / "CORR-R0505.h5").write_bytes(b"p")
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                proc_state = {"val": 11.0}
                raw_state = {"val": 21.0}
                include_primary_in_raw = {"yes": True}

                def _fake_open_refresh(proposal, run, data="all"):
                    inst: dict[str, Any] = {}
                    if data in ("raw", "all") and include_primary_in_raw["yes"]:
                        inst["HED_EXP_VAREX/CAM/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(
                                [600],
                                np.full((1, 16, 16), raw_state["val"], dtype=np.float32),
                                (16, 16),
                            )
                        }
                    if data in ("proc", "all"):
                        inst["HED_EXP_JF1M/DET/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(
                                [600],
                                np.full((1, 16, 16), proc_state["val"], dtype=np.float32),
                                (16, 16),
                            )
                        }
                    return _FakeRun(instrument=inst, control={})

                fake_ed.open_run = _fake_open_refresh
                s4 = ew.EuxfelSession()
                s4._disk_cache = ew._RollingDiskCache(
                    cache_dir=Path(tmpdir) / "disk-cache-4", max_bytes=10_000_000
                )
                try:
                    # Warm both raw and proc into RAM and disk caches.
                    r_raw0 = s4.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_raw0["ok"])
                    r_proc0 = s4.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "proc",
                        "source": "HED_EXP_JF1M/DET/1:daqOutput::data.image.pixels",
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_proc0["ok"])
                    # Wait for async disk cache writes to settle and confirm stale entry exists.
                    s4._disk_cache.flush(timeout=5.0)
                    proc_dirs_4 = s4._run_dirs_for_cache(prop_dir, 505, "proc")
                    proc_key_4 = s4._make_run_cache_key(10476, 505, "proc")
                    self.assertIsNotNone(
                        s4._disk_cache.get_json(
                            "run_meta",
                            [
                                list(proc_key_4),
                                s4._canonical_run_dirs(proc_dirs_4),
                                list(ew._combined_run_snapshot(proc_dirs_4)),
                            ],
                        )
                    )
                    # Change backing values without altering filesystem snapshot.
                    raw_state["val"] = 99.0
                    proc_state["val"] = 77.0
                    # Force-refresh raw; must invalidate proc disk cache as well.
                    r_ref = s4.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_ref["ok"])
                    # Switch to proc WITHOUT forceRefresh; must see fresh 77.0, not stale disk 11.0.
                    r_proc1 = s4.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "proc",
                        "source": "HED_EXP_JF1M/DET/1:daqOutput::data.image.pixels",
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_proc1["ok"])
                    arr_proc1 = np.load(r_proc1["dataPath"])
                    self.assertAlmostEqual(float(np.mean(arr_proc1)), 77.0, places=3)
                finally:
                    s4.cleanup()

                # 5. Companion-only open with forceRefresh=True bypasses stale cache on
                # companion, commits invalidation on success, and rolls back cleanly on failure.
                raw_state["val"] = 30.0
                proc_state["val"] = 40.0
                include_primary_in_raw["yes"] = True
                s5 = ew.EuxfelSession()
                s5._disk_cache = ew._RollingDiskCache(
                    cache_dir=Path(tmpdir) / "disk-cache-5", max_bytes=10_000_000
                )
                try:
                    # Seed primary (cfg 0) on raw and companion (cfg 1) on proc.
                    r_seed0 = s5.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_seed0["ok"])
                    s5.config_states[1] = {
                        "selected_source": "HED_EXP_JF1M/DET/1:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "JF1M",
                        "locked_calibrated": False,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": dict(s5.pp_config),
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 505,
                        "data_type": "proc",
                        "run_dir": str(proc_dir),
                    }
                    # Warm proc into RAM and disk caches.
                    proc_key = s5._make_run_cache_key(10476, 505, "proc")
                    proc_alt = _fake_open_refresh(10476, 505, "proc")
                    proc_act, proc_emp, proc_ppp, proc_ppo = ew._discover_sources_from_run(
                        proc_alt, data_type="proc", include_pp=True
                    )
                    s5._store_cached_run(
                        ew._RunCacheEntry(
                            key=proc_key,
                            run_obj=proc_alt,
                            run_dirs=s5._run_dirs_for_cache(prop_dir, 505, "proc"),
                            snapshot=ew._combined_run_snapshot(
                                s5._run_dirs_for_cache(prop_dir, 505, "proc")
                            ),
                            active_sources=proc_act,
                            empty_sources=proc_emp,
                            pp_priority=proc_ppp,
                            pp_other=proc_ppo,
                        )
                    )
                    s5._disk_cache.flush(timeout=5.0)
                    proc_dirs_5 = s5._run_dirs_for_cache(prop_dir, 505, "proc")
                    self.assertIsNotNone(
                        s5._disk_cache.get_json(
                            "run_meta",
                            [
                                list(proc_key),
                                s5._canonical_run_dirs(proc_dirs_5),
                                list(ew._combined_run_snapshot(proc_dirs_5)),
                            ],
                        )
                    )

                    # Primary disappears in raw; companion changes to 88.0 without snapshot change.
                    include_primary_in_raw["yes"] = False
                    proc_state["val"] = 88.0

                    # First test rollback: force _sync_companion_configs to return empty companions.
                    orig_sync = s5._sync_companion_configs
                    s5._refreshed_run_keys.clear()
                    before_cache_keys = set(s5._run_cache.keys())
                    s5._sync_companion_configs = lambda *a, **kw: ([], [])
                    r_fail = s5.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "all",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "forceRefresh": True,
                        "_syncCompanions": True,
                    })
                    self.assertFalse(r_fail["ok"])
                    self.assertEqual(set(s5._run_cache.keys()), before_cache_keys)
                    self.assertEqual(s5._refreshed_run_keys, set())

                    # Now succeed via companion-only open; companion must read fresh 88.0.
                    s5._sync_companion_configs = orig_sync
                    r_comp = s5.open_run({
                        "proposal": 10476,
                        "run": 505,
                        "data": "all",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "forceRefresh": True,
                        "_syncCompanions": True,
                    })
                    self.assertTrue(r_comp["ok"])
                    self.assertTrue(r_comp.get("keepActiveImage"))
                    comp_frames = r_comp.get("companionFrames") or []
                    self.assertEqual(len(comp_frames), 1)
                    arr_comp = np.load(comp_frames[0]["dataPath"])
                    self.assertAlmostEqual(float(np.mean(arr_comp)), 88.0, places=3)
                    self.assertIn(proc_key, s5._refreshed_run_keys)
                finally:
                    s5.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round6_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(2027)

            # 1. EXtra-data file_access_registry bypass during forceRefresh (proposal + path + rollback).
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0601"
                raw_dir.mkdir(parents=True)
                raw_file = raw_dir / "RAW-R0601.h5"
                raw_file.write_bytes(b"r")
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                reg: dict[str, Any] = {}
                fake_ed.file_access = types.SimpleNamespace(file_access_registry=reg)
                backing_val = {"val": 10.0, "fail": False}

                def _make_reg_run(path_str: str) -> _FakeRun:
                    if backing_val["fail"]:
                        raise RuntimeError("boom")
                    abs_f = os.path.abspath(path_str)
                    cached_obj = reg.get(abs_f)
                    if cached_obj is not None:
                        return cached_obj
                    run_obj = _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100],
                                    np.full((1, 16, 16), backing_val["val"], dtype=np.float32),
                                    (16, 16),
                                )
                            }
                        },
                        control={},
                    )
                    reg[abs_f] = run_obj
                    return run_obj

                fake_ed.open_run = lambda proposal, run, data="all": _make_reg_run(str(raw_file))
                fake_ed.RunDirectory = lambda path: _make_reg_run(str(raw_file))
                s_reg = ew.EuxfelSession()
                try:
                    r0 = s_reg.open_run({
                        "proposal": 10476,
                        "run": 601,
                        "data": "raw",
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r0["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(r0["dataPath"]))), 10.0, places=3)
                    old_reg_obj = reg[os.path.abspath(raw_file)]

                    # Failing forceRefresh must restore the original file_access_registry entry.
                    backing_val["val"] = 25.0
                    backing_val["fail"] = True
                    r_err = s_reg.open_run({
                        "proposal": 10476,
                        "run": 601,
                        "data": "raw",
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertFalse(r_err["ok"])
                    self.assertIs(reg.get(os.path.abspath(raw_file)), old_reg_obj)

                    # Proposal forceRefresh bypasses file_access_registry and reads fresh 25.0.
                    backing_val["fail"] = False
                    r1 = s_reg.open_run({
                        "proposal": 10476,
                        "run": 601,
                        "data": "raw",
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r1["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(r1["dataPath"]))), 25.0, places=3)

                    # Path forceRefresh also bypasses file_access_registry and reads fresh 42.0.
                    backing_val["val"] = 42.0
                    r2 = s_reg.open_run({
                        "path": str(raw_dir),
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r2["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(r2["dataPath"]))), 42.0, places=3)
                finally:
                    s_reg.cleanup()
                delattr(fake_ed, "file_access")

            # 2. Missing singleton trigger trains preserve observed lag (+1) across all 4 shots.
            det_tids_2 = [505, 506, 507, 508, 509, 511, 512, 519, 521, 522, 529, 531, 532, 539, 541, 542]
            det_frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_2), 16, 16)).astype(np.float32)
            for t in (511, 521, 531, 541):
                det_frames_2[det_tids_2.index(t)] += 50.0
            pp_tids_2 = list(range(505, 546))
            seq_2 = np.array(
                [
                    510 if t < 515 else (520 if t < 525 else (530 if t < 535 else 540))
                    for t in pp_tids_2
                ],
                dtype=np.int64,
            )
            nt_2 = np.ones(len(pp_tids_2), dtype=np.int64)
            fake_run_2 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_2, det_frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_2, nt_2, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_2
            s2 = ew.EuxfelSession()
            try:
                r2 = s2.open_run({
                    "proposal": 10476,
                    "run": 602,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 4)
                self.assertEqual([e[0] for e in s2.frame_entries], [511, 521, 531, 541])
                for tid in (511, 521, 531, 541):
                    self.assertEqual(s2.shot_checks_by_tid[tid]["shift"], 1)
            finally:
                s2.cleanup()

            # 3. Revalidate ambiguous burst moved by learned_shift (+2):
            # burst 2 nominal 515..516 (missing 515, bright 516, dark 517..518) -> moved to
            # 517..518 must NOT keep verified=True or 516's high SNR.
            det_tids_3 = [505, 506, 507, 508, 509, 510, 511, 512, 513, 514, 516, 517, 518, 519]
            det_frames_3 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_3), 16, 16)).astype(np.float32)
            for t in (512, 513, 516):
                det_frames_3[det_tids_3.index(t)] += 50.0
            pp_tids_3 = list(range(505, 520))
            seq_3 = np.where(np.array(pp_tids_3) < 514, 510, 515).astype(np.int64)
            nt_3 = np.full(len(pp_tids_3), 2, dtype=np.int64)
            fake_run_3 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_3, det_frames_3, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_3, seq_3, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_3, nt_3, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_3
            s3 = ew.EuxfelSession()
            try:
                r3 = s3.open_run({
                    "proposal": 10476,
                    "run": 603,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r3["ok"])
                self.assertEqual(
                    [(e[0], e[3]) for e in s3.frame_entries],
                    [(512, 1), (513, 1), (517, 2), (518, 2)],
                )
                chk_517 = s3.shot_checks_by_tid[517]
                self.assertFalse(chk_517["verified"])
                self.assertTrue(chk_517["inferred"])
                self.assertLess(chk_517["snr"], 1.5)
            finally:
                s3.cleanup()

            # 4. Overlapping window=2 stays chronologically contiguous in unchecked
            # (sequenceStart and non-sequenceStart) and checked paths.
            w_tids = np.array([508, 509, 510, 511, 512, 513], dtype=np.int64)
            w_seq = np.array([510, 510, 510, 511, 511, 511], dtype=np.int64)
            w_nt = np.ones(len(w_tids), dtype=np.int64)
            self.assertEqual(
                ew.detect_pulse_picker_transitions(
                    w_tids,
                    w_seq,
                    offset=0,
                    window=2,
                    channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                    number_of_trains=w_nt,
                ),
                [(508, 1), (509, 1), (510, 1), (511, 2), (512, 2), (513, 2)],
            )
            w_gen = np.array([0, 0, 1, 2, 2, 2], dtype=np.int64)
            self.assertEqual(
                ew.detect_pulse_picker_transitions(
                    w_tids,
                    w_gen,
                    offset=0,
                    window=2,
                    channel="HED_XTD6_PPU/MDL/PPU_TRIGGER::rotor.targetPosition.value",
                ),
                [(508, 1), (509, 1), (510, 1), (511, 2), (512, 2), (513, 2)],
            )
            det_frames_4 = 100.0 + rng.normal(0.0, 2.0, size=(len(w_tids), 16, 16)).astype(np.float32)
            det_frames_4[2] += 50.0  # 510
            det_frames_4[3] += 50.0  # 511
            fake_run_4 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(w_tids.tolist(), det_frames_4, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(w_tids.tolist(), w_seq, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(w_tids.tolist(), w_nt, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_4
            s4 = ew.EuxfelSession()
            try:
                r4 = s4.open_run({
                    "proposal": 10476,
                    "run": 604,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 2, "check": True},
                })
                self.assertTrue(r4["ok"])
                self.assertEqual(
                    [(e[0], e[3]) for e in s4.frame_entries],
                    [(508, 1), (509, 1), (510, 1), (511, 2), (512, 2), (513, 2)],
                )
            finally:
                s4.cleanup()

            # 5. Companion-only run change preserves requested shotIndex.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                for rnum in (605, 606):
                    rd = prop_dir / "raw" / f"r{rnum:04d}"
                    rd.mkdir(parents=True)
                    (rd / f"RAW-R{rnum:04d}.h5").write_bytes(b"r")
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                pp_tids_5 = list(range(700, 720))
                seq_5 = np.where(np.array(pp_tids_5) < 710, 705, 715).astype(np.int64)
                nt_5 = np.ones(len(pp_tids_5), dtype=np.int64)

                def _fake_open_comp_shot(proposal, run, data="all"):
                    inst: dict[str, Any] = {}
                    if run == 605:
                        inst["HED_EXP_VAREX/CAM/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(
                                pp_tids_5,
                                np.full((len(pp_tids_5), 16, 16), 10.0, dtype=np.float32),
                                (16, 16),
                            )
                        }
                    comp_frames = np.full((len(pp_tids_5), 16, 16), 20.0, dtype=np.float32)
                    comp_frames[pp_tids_5.index(715)] = 95.0
                    inst["HED_EXP_VAREX/CAM/2:daqOutput"] = {
                        "data.image.pixels": _FakeKeyData(pp_tids_5, comp_frames, (16, 16))
                    }
                    return _FakeRun(
                        instrument=inst,
                        control={
                            "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                                "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_5, seq_5, ()),
                                "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_5, nt_5, ()),
                            }
                        },
                    )

                fake_ed.open_run = _fake_open_comp_shot
                s5 = ew.EuxfelSession()
                try:
                    r_init = s5.open_run({
                        "proposal": 10476,
                        "run": 605,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "pulsePicker": {"enabled": True, "window": 0, "check": False},
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_init["ok"])
                    s5.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "Varex 2",
                        "locked_calibrated": False,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": {
                            "enabled": True,
                            "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                            "offset": 0,
                            "window": 0,
                            "check": False,
                        },
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 605,
                        "data_type": "raw",
                        "run_dir": str(prop_dir / "raw" / "r0605"),
                    }
                    r_next = s5.open_run({
                        "proposal": 10476,
                        "run": 606,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "shotIndex": 2,
                        "_syncCompanions": True,
                    })
                    self.assertTrue(r_next["ok"])
                    self.assertTrue(r_next.get("keepActiveImage"))
                    comp_frames_out = r_next.get("companionFrames") or []
                    self.assertEqual(len(comp_frames_out), 1)
                    self.assertEqual(comp_frames_out[0]["euxfel"]["shotIndex"], 2)
                    self.assertEqual(comp_frames_out[0]["euxfel"]["trainId"], 715)
                    self.assertAlmostEqual(
                        float(np.mean(np.load(comp_frames_out[0]["dataPath"]))),
                        95.0,
                        places=3,
                    )
                finally:
                    s5.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round7_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(2028)

            # 1. Ambiguous burst bounds enforced even when learned_shift == 0:
            # bursts 510-511 (verified lag 0) and 520-521, gap ending at bright 523 ->
            # shot 2 must be dropped (not accept 523 with shift=0).
            det_tids_1 = [505, 506, 507, 508, 509, 510, 511, 512, 513, 523, 524]
            det_frames_1 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_1), 16, 16)).astype(np.float32)
            for t in (510, 511, 523):
                det_frames_1[det_tids_1.index(t)] += 50.0
            pp_tids_1 = list(range(505, 525))
            seq_1 = np.where(np.array(pp_tids_1) < 518, 510, 520).astype(np.int64)
            nt_1 = np.full(len(pp_tids_1), 2, dtype=np.int64)
            fake_run_1 = _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_1, det_frames_1, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            fake_ed.open_run = lambda proposal, run, data="all": fake_run_1
            s1 = ew.EuxfelSession()
            try:
                r1 = s1.open_run({
                    "proposal": 10476,
                    "run": 701,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["totalShots"], 1)
                self.assertEqual(
                    [(e[0], e[3]) for e in s1.frame_entries],
                    [(510, 1), (511, 1)],
                )
            finally:
                s1.cleanup()

            # 2. Virtual overview files in <proposal>/usr/.extra_data/ are evicted
            # (and restored on exception), and RunDirectory refresh passes _use_voview=False.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0701"
                ov_dir = prop_dir / "usr" / ".extra_data"
                raw_dir.mkdir(parents=True)
                ov_dir.mkdir(parents=True)
                ov_file = ov_dir / "RAW-R0701-OVERVIEW.h5"
                ov_file.write_bytes(b"ov")
                ov_abs = os.path.abspath(ov_file)

                reg: dict[str, Any] = {ov_abs: "OLD_OVERVIEW_HANDLE"}
                fake_ed.file_access = types.SimpleNamespace(file_access_registry=reg)
                with self.assertRaises(RuntimeError):
                    with ew._bypass_extra_data_file_registry([raw_dir], enabled=True):
                        self.assertNotIn(ov_abs, reg)
                        raise RuntimeError("abort")
                self.assertEqual(reg.get(ov_abs), "OLD_OVERVIEW_HANDLE")

                with ew._bypass_extra_data_file_registry([raw_dir], enabled=True):
                    self.assertNotIn(ov_abs, reg)
                self.assertNotIn(ov_abs, reg)
                delattr(fake_ed, "file_access")

                seen_kwargs: list[dict[str, Any]] = []
                def _fake_rd(p: str, **kw: Any) -> _FakeRun:
                    seen_kwargs.append(dict(kw))
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100],
                                    np.full((1, 16, 16), 12.0, dtype=np.float32),
                                    (16, 16),
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.RunDirectory = _fake_rd
                ew._open_run_directory(str(raw_dir), use_voview=False)
                self.assertEqual(seen_kwargs, [{"_use_voview": False}])

            # 3. Shot cursor preserved across companion-only run change:
            # run 1 shot 2 -> run 2 (companion-only, picks shot 2) -> run 3 (primary returns, shot 2).
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                for rnum in (710, 711, 712):
                    rd = prop_dir / "raw" / f"r{rnum:04d}"
                    rd.mkdir(parents=True)
                    (rd / f"RAW-R{rnum:04d}.h5").write_bytes(b"r")
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                pp_tids_3 = list(range(800, 820))
                seq_3 = np.where(np.array(pp_tids_3) < 810, 805, 815).astype(np.int64)
                nt_3 = np.ones(len(pp_tids_3), dtype=np.int64)

                def _fake_open_step(proposal, run, data="all"):
                    inst: dict[str, Any] = {}
                    if run in (710, 712):
                        prim = np.full((len(pp_tids_3), 16, 16), 10.0, dtype=np.float32)
                        prim[pp_tids_3.index(815)] = 70.0
                        inst["HED_EXP_VAREX/CAM/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(pp_tids_3, prim, (16, 16))
                        }
                    comp = np.full((len(pp_tids_3), 16, 16), 20.0, dtype=np.float32)
                    comp[pp_tids_3.index(815)] = 90.0
                    inst["HED_EXP_VAREX/CAM/2:daqOutput"] = {
                        "data.image.pixels": _FakeKeyData(pp_tids_3, comp, (16, 16))
                    }
                    return _FakeRun(
                        instrument=inst,
                        control={
                            "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                                "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_3, seq_3, ()),
                                "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_3, nt_3, ()),
                            }
                        },
                    )

                fake_ed.open_run = _fake_open_step
                s3 = ew.EuxfelSession()
                try:
                    r_1 = s3.open_run({
                        "proposal": 10476,
                        "run": 710,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "shotIndex": 2,
                        "pulsePicker": {"enabled": True, "window": 0, "check": False},
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_1["ok"])
                    self.assertEqual(r_1["euxfel"]["shotIndex"], 2)
                    s3.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
                        "detector_lock": True,
                        "locked_label": "Varex 2",
                        "locked_calibrated": False,
                        "auto_dark": {"enabled": False, "frames": 5},
                        "pulse_mode": "step",
                        "average_run": False,
                        "pp_config": {
                            "enabled": True,
                            "channel": "HED_XTD6_PPU/MDL/PPU_TRIGGER::trainTrigger.sequenceStart.value",
                            "offset": 0,
                            "window": 0,
                            "check": False,
                        },
                        "current_frame": 0,
                        "proposal": 10476,
                        "run_number": 710,
                        "data_type": "raw",
                        "run_dir": str(prop_dir / "raw" / "r0710"),
                    }
                    r_2 = s3.handle({"op": "step_run", "direction": 1})
                    self.assertTrue(r_2["ok"])
                    self.assertTrue(r_2.get("keepActiveImage"))
                    self.assertEqual(r_2["companionFrames"][0]["euxfel"]["shotIndex"], 2)
                    r_3 = s3.handle({"op": "step_run", "direction": 1})
                    self.assertTrue(r_3["ok"])
                    self.assertEqual(r_3["euxfel"]["run"], 712)
                    self.assertEqual(r_3["euxfel"]["shotIndex"], 2)
                    self.assertEqual(r_3["euxfel"]["trainId"], 815)
                finally:
                    s3.cleanup()

            # 4. Custom run path (parent neither raw nor proc) retains data_type='proc'
            # across refresh when request omits path and data.
            with tempfile.TemporaryDirectory() as tmpdir:
                custom_dir = Path(tmpdir) / "custom_folder" / "my_run"
                custom_dir.mkdir(parents=True)
                (custom_dir / "DATA-R0001.h5").write_bytes(b"p")
                fake_ed.RunDirectory = lambda path, **kw: _FakeRun(
                    instrument={
                        "HED_EXP_JF1M/DET/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(
                                [300],
                                np.full((1, 16, 16), 33.0, dtype=np.float32),
                                (16, 16),
                            )
                        }
                    },
                    control={},
                )
                s4 = ew.EuxfelSession()
                try:
                    r_init = s4.open_run({
                        "path": str(custom_dir),
                        "data": "proc",
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_init["ok"])
                    self.assertEqual(s4.data_type, "proc")
                    r_ref = s4.open_run({"forceRefresh": True, "_syncCompanions": False})
                    self.assertTrue(r_ref["ok"])
                    self.assertEqual(s4.data_type, "proc")
                    self.assertTrue(s4.opened_by_path)
                finally:
                    s4.cleanup()

            # 5. Failed forceRefresh must NOT leak frame_idx or frame writes to disk cache.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0720"
                raw_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0720.h5").write_bytes(b"r")
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                pp_tids_5 = [900, 901, 902, 903, 904]
                seq_5 = np.full(len(pp_tids_5), 902, dtype=np.int64)
                nt_5 = np.ones(len(pp_tids_5), dtype=np.int64)
                frames_5 = 100.0 + rng.normal(0.0, 2.0, size=(len(pp_tids_5), 16, 16)).astype(np.float32)
                frames_5[2] += 50.0
                fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(pp_tids_5, frames_5, (16, 16))
                        }
                    },
                    control={
                        "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                            "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_5, seq_5, ()),
                            "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_5, nt_5, ()),
                        }
                    },
                )
                s5 = ew.EuxfelSession()
                s5._disk_cache = ew._RollingDiskCache(
                    cache_dir=Path(tmpdir) / "disk-cache-7", max_bytes=10_000_000
                )
                try:
                    def _boom_read_frame(*a: Any, **kw: Any) -> dict[str, Any]:
                        raise RuntimeError("read failed")

                    s5._read_frame = _boom_read_frame
                    with self.assertRaises(RuntimeError):
                        s5.open_run({
                            "proposal": 10476,
                            "run": 720,
                            "data": "raw",
                            "forceRefresh": True,
                            "pulsePicker": {"enabled": True, "window": 0, "check": True},
                            "_syncCompanions": False,
                        })
                    s5._disk_cache.flush(timeout=5.0)
                    cache_files = [
                        p.name
                        for p in (Path(tmpdir) / "disk-cache-7").rglob("*")
                        if p.is_file()
                        and p.suffix in (".json", ".npy", ".npz")
                        and not p.name.startswith("sibling_runs")
                    ]
                    self.assertEqual(cache_files, [])
                finally:
                    s5.cleanup()

            # 6. _build_unverified_fallback filters missing singleton triggers.
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(
                            [520],
                            np.full((1, 16, 16), 25.0, dtype=np.float32),
                            (16, 16),
                        )
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(
                            [510, 520], np.array([510, 520], dtype=np.int64), ()
                        ),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(
                            [510, 520], np.array([1, 1], dtype=np.int64), ()
                        ),
                    }
                },
            )
            s6 = ew.EuxfelSession()
            try:
                r6 = s6.open_run({
                    "proposal": 10476,
                    "run": 721,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r6["ok"])
                self.assertEqual(r6["euxfel"]["totalShots"], 1)
                self.assertEqual([(e[0], e[3]) for e in s6.frame_entries], [(520, 1)])
            finally:
                s6.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round8_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            # 1. Exclude known shot/burst trains from verification dark references:
            # [100, 101, 102], burst 100..101, intensities [50, 50, 0] -> preserve unverified
            # burst [100, 101] instead of reporting dark 102 as a verified +2 shot.
            det_tids_1 = [100, 101, 102]
            det_frames_1 = np.stack([
                np.full((16, 16), 50.0, dtype=np.float32),
                np.full((16, 16), 50.0, dtype=np.float32),
                np.zeros((16, 16), dtype=np.float32),
            ])
            pp_tids_1 = [100, 101, 102]
            seq_1 = np.array([100, 100, 100], dtype=np.int64)
            nt_1 = np.array([2, 2, 2], dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_1, det_frames_1, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            s1 = ew.EuxfelSession()
            try:
                r1 = s1.open_run({
                    "proposal": 10476,
                    "run": 801,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["totalShots"], 1)
                self.assertEqual(
                    [(e[0], e[3]) for e in s1.frame_entries],
                    [(100, 1), (101, 1)],
                )
                self.assertFalse(s1.shot_checks_by_tid[100]["verified"])
            finally:
                s1.cleanup()

            # 2. Consecutive sequenceStart triggers 105, 110, 115, 116 with +1 lag
            # must preserve all 4 exposed trains [106, 111, 116, 117].
            rng = np.random.default_rng(2029)
            det_tids_2 = list(range(100, 120))
            det_frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_2), 16, 16)).astype(np.float32)
            for t in (106, 111, 116, 117):
                det_frames_2[det_tids_2.index(t)] += 50.0
            pp_tids_2 = list(range(100, 120))
            seq_2 = np.array(
                [
                    105 if t < 109 else (110 if t < 114 else (115 if t < 116 else 116))
                    for t in pp_tids_2
                ],
                dtype=np.int64,
            )
            nt_2 = np.ones(len(pp_tids_2), dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_2, det_frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_2, nt_2, ()),
                    }
                },
            )
            s2 = ew.EuxfelSession()
            try:
                r2 = s2.open_run({
                    "proposal": 10476,
                    "run": 802,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 4)
                self.assertEqual(
                    [e[0] for e in s2.frame_entries],
                    [106, 111, 116, 117],
                )
            finally:
                s2.cleanup()

            # 3. Non-closed inference applies learned lag in train-ID space:
            # transitions at 105, 115, 125; missing 106, 116, 126; bright 107, 117, 127.
            det_tids_3 = [
                100, 101, 102, 103, 104, 105, 107, 108,
                114, 115, 117, 118,
                124, 125, 127, 128,
            ]
            det_frames_3 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_3), 16, 16)).astype(np.float32)
            for t in (107, 117, 127):
                det_frames_3[det_tids_3.index(t)] += 50.0
            pp_tids_3 = list(range(100, 129))
            pp_vals_3 = np.array(
                [0 if t < 105 else (1 if t < 115 else (2 if t < 125 else 3)) for t in pp_tids_3],
                dtype=np.int64,
            )
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_3, det_frames_3, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "rotor.actualPosition.value": _FakeKeyData(pp_tids_3, pp_vals_3, ()),
                    }
                },
            )
            s3 = ew.EuxfelSession()
            try:
                r3 = s3.open_run({
                    "proposal": 10476,
                    "run": 803,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r3["ok"])
                self.assertEqual(r3["euxfel"]["totalShots"], 3)
                self.assertEqual([e[0] for e in s3.frame_entries], [107, 117, 127])
            finally:
                s3.cleanup()

            # 4. Uncached DataCollection.from_paths(_files_map=None) on forced RunDirectory
            # open and _use_voview=False on prefer_raw_fast refresh.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0804"
                proc_dir = prop_dir / "proc" / "r0804"
                raw_dir.mkdir(parents=True)
                proc_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0804.h5").write_bytes(b"r")
                (proc_dir / "CORR-R0804.h5").write_bytes(b"p")
                (raw_dir / "karabo_data_map.json").write_text("[]", encoding="utf-8")
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                from_paths_calls: list[dict[str, Any]] = []
                class _FakeDC:
                    @staticmethod
                    def from_paths(files, _files_map=None, is_single_run=False):
                        from_paths_calls.append(
                            {"files": list(files), "_files_map": _files_map, "is_single_run": is_single_run}
                        )
                        return _FakeRun(
                            instrument={
                                "HED_EXP_VAREX/CAM/1:daqOutput": {
                                    "data.image.pixels": _FakeKeyData(
                                        [100], np.full((1, 16, 16), 15.0, dtype=np.float32), (16, 16)
                                    )
                                }
                            },
                            control={},
                        )

                fake_ed.DataCollection = _FakeDC
                ew._open_run_directory(str(raw_dir), use_voview=False)
                self.assertEqual(len(from_paths_calls), 1)
                self.assertIsNone(from_paths_calls[0]["_files_map"])
                self.assertTrue(from_paths_calls[0]["is_single_run"])
                delattr(fake_ed, "DataCollection")

                open_run_kwargs: list[dict[str, Any]] = []
                def _fake_open_voview(proposal, run, data="all", **kw):
                    open_run_kwargs.append({"data": data, **kw})
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [100], np.full((1, 16, 16), 22.0, dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.open_run = _fake_open_voview
                s4 = ew.EuxfelSession()
                try:
                    r4 = s4.open_run({
                        "proposal": 10476,
                        "run": 804,
                        "data": "all",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r4["ok"])
                    self.assertTrue(open_run_kwargs)
                    self.assertTrue(all(kw.get("_use_voview") is False for kw in open_run_kwargs))
                finally:
                    s4.cleanup()

            # 5. Persisted refresh_gen invalidates stale disk cache across worker restart.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0805"
                proc_dir = prop_dir / "proc" / "r0805"
                raw_dir.mkdir(parents=True)
                proc_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0805.h5").write_bytes(b"r")
                (proc_dir / "CORR-R0805.h5").write_bytes(b"p")
                cache_dir = Path(tmpdir) / "shared-disk-cache"
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                state = {"raw0": 10.0, "raw1": 11.0, "proc0": 20.0}
                def _fake_open_gen(proposal, run, data="all", **kw):
                    inst: dict[str, Any] = {}
                    if data in ("raw", "all"):
                        inst["HED_EXP_VAREX/CAM/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(
                                [200, 201],
                                np.stack([
                                    np.full((16, 16), state["raw0"], dtype=np.float32),
                                    np.full((16, 16), state["raw1"], dtype=np.float32),
                                ]),
                                (16, 16),
                            )
                        }
                    if data in ("proc", "all"):
                        inst["HED_EXP_JF1M/DET/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(
                                [200],
                                np.full((1, 16, 16), state["proc0"], dtype=np.float32),
                                (16, 16),
                            )
                        }
                    return _FakeRun(instrument=inst, control={})

                fake_ed.open_run = _fake_open_gen
                s_old = ew.EuxfelSession()
                s_old._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    # Warm raw frame 0, raw frame 1, and proc frame 0 into disk cache.
                    r0 = s_old.open_run({
                        "proposal": 10476,
                        "run": 805,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r0["ok"])
                    r1 = s_old.handle({"op": "get_frame", "frame": 1})
                    self.assertTrue(r1["ok"])
                    rp = s_old.open_run({
                        "proposal": 10476,
                        "run": 805,
                        "data": "proc",
                        "source": "HED_EXP_JF1M/DET/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(rp["ok"])
                    s_old._disk_cache.flush(timeout=5.0)

                    # Change backing values without changing filesystem snapshot, then forceRefresh raw frame 0.
                    state["raw0"] = 50.0
                    state["raw1"] = 51.0
                    state["proc0"] = 60.0
                    r_ref = s_old.open_run({
                        "proposal": 10476,
                        "run": 805,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r_ref["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(r_ref["dataPath"]))), 50.0, places=3)
                    s_old._disk_cache.flush(timeout=5.0)
                finally:
                    s_old.cleanup()

                # Brand-new session (simulating restart) must NOT read stale raw1=11.0 or proc0=20.0.
                s_new = ew.EuxfelSession()
                s_new._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    rn_raw1 = s_new.open_run({
                        "proposal": 10476,
                        "run": 805,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 1,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(rn_raw1["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(rn_raw1["dataPath"]))), 51.0, places=3)

                    rn_proc0 = s_new.open_run({
                        "proposal": 10476,
                        "run": 805,
                        "data": "proc",
                        "source": "HED_EXP_JF1M/DET/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(rn_proc0["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(rn_proc0["dataPath"]))), 60.0, places=3)
                finally:
                    s_new.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round9_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(2030)

            # 1. Shifted burst 110-111 cannot consume next verified shot 112 (bright 111 and 112).
            det_tids_1 = [105, 106, 107, 108, 109, 110, 111, 112, 113]
            det_frames_1 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_1), 16, 16)).astype(np.float32)
            for t in (111, 112):
                det_frames_1[det_tids_1.index(t)] += 50.0
            pp_tids_1 = list(range(105, 114))
            seq_1 = np.array([110 if t < 112 else 112 for t in pp_tids_1], dtype=np.int64)
            nt_1 = np.array([2 if t < 112 else 1 for t in pp_tids_1], dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_1, det_frames_1, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_1, seq_1, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_1, nt_1, ()),
                    }
                },
            )
            s1 = ew.EuxfelSession()
            try:
                r1 = s1.open_run({
                    "proposal": 10476,
                    "run": 901,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r1["ok"])
                self.assertEqual(r1["euxfel"]["totalShots"], 2)
                self.assertEqual(
                    [(e[0], e[3]) for e in s1.frame_entries],
                    [(111, 1), (112, 2)],
                )
            finally:
                s1.cleanup()

            # 2. Adjacent initial triggers 105, 106, 115, 125 with consistent +1 lag:
            # isolated probes establish +1 lag and all 4 exposed trains [106, 107, 116, 126] are returned.
            det_tids_2 = list(range(100, 129))
            det_frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_2), 16, 16)).astype(np.float32)
            for t in (106, 107, 116, 126):
                det_frames_2[det_tids_2.index(t)] += 50.0
            pp_tids_2 = list(range(100, 129))
            seq_2 = np.array(
                [
                    105 if t < 106 else (106 if t < 114 else (115 if t < 124 else 125))
                    for t in pp_tids_2
                ],
                dtype=np.int64,
            )
            nt_2 = np.ones(len(pp_tids_2), dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_2, det_frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_2, nt_2, ()),
                    }
                },
            )
            s2 = ew.EuxfelSession()
            try:
                r2 = s2.open_run({
                    "proposal": 10476,
                    "run": 902,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 4)
                self.assertEqual(
                    [e[0] for e in s2.frame_entries],
                    [106, 107, 116, 126],
                )
            finally:
                s2.cleanup()

            # 3. Unverified all-dark bursts stay bounded to trigger interval:
            # 5 all-dark 2-train bursts 105, 110, 115, 120, 125; detector missing 125 ->
            # shot 5 must contain [126] only (never unrelated 124).
            det_tids_3 = [t for t in range(100, 128) if t != 125]
            det_frames_3 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_3), 16, 16)).astype(np.float32)
            pp_tids_3 = list(range(100, 128))
            seq_3 = np.array(
                [
                    105 if t < 109 else (
                        110 if t < 114 else (
                            115 if t < 119 else (120 if t < 124 else 125)
                        )
                    )
                    for t in pp_tids_3
                ],
                dtype=np.int64,
            )
            nt_3 = np.full(len(pp_tids_3), 2, dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all": _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_3, det_frames_3, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_3, seq_3, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_3, nt_3, ()),
                    }
                },
            )
            s3 = ew.EuxfelSession()
            try:
                r3 = s3.open_run({
                    "proposal": 10476,
                    "run": 903,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r3["ok"])
                shot5_tids = [e[0] for e in s3.frame_entries if e[3] == 5]
                self.assertEqual(shot5_tids, [126])
            finally:
                s3.cleanup()

            # 4 & 5. Stale RAM entry in Worker A cannot write under Worker B's newer
            # refresh generation and is evicted on next lookup; restarted Worker C
            # propagates persisted refresh_gen to lazy EXtra-data loader (_use_voview=False).
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r0904"
                raw_dir.mkdir(parents=True)
                (raw_dir / "RAW-R0904.h5").write_bytes(b"r")
                cache_dir = Path(tmpdir) / "shared-cache-9"
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                state = {"f0": 10.0, "f1": 11.0}
                open_calls: list[dict[str, Any]] = []

                def _fake_open_9(proposal, run, data="all", **kw):
                    open_calls.append({"data": data, **kw})
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [300, 301],
                                    np.stack([
                                        np.full((16, 16), state["f0"], dtype=np.float32),
                                        np.full((16, 16), state["f1"], dtype=np.float32),
                                    ]),
                                    (16, 16),
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.open_run = _fake_open_9
                sa = ew.EuxfelSession()
                sb = ew.EuxfelSession()
                sa._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                sb._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    ra0 = sa.open_run({
                        "proposal": 10476,
                        "run": 904,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(ra0["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(ra0["dataPath"]))), 10.0, places=3)
                    sa._disk_cache.flush(timeout=5.0)

                    # Worker B updates backing data and force-refreshes frame 0.
                    state["f0"] = 80.0
                    state["f1"] = 81.0
                    rb_ref = sb.open_run({
                        "proposal": 10476,
                        "run": 904,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "forceRefresh": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(rb_ref["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(rb_ref["dataPath"]))), 80.0, places=3)
                    sb._disk_cache.flush(timeout=5.0)

                    # Worker A reads uncached frame 1 on its OLD active entry:
                    # scope MUST stay bound to old generation (not pollute Worker B's new gen).
                    old_scope = sa._disk_cache_scope()
                    new_gen = sb._effective_refresh_gens([raw_dir])
                    self.assertTrue(new_gen)
                    self.assertNotIn(new_gen, old_scope)

                    # Worker A's next open_run must evict stale RAM entry and see refreshed 80.0.
                    ra_next = sa.open_run({
                        "proposal": 10476,
                        "run": 904,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(ra_next["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(ra_next["dataPath"]))), 80.0, places=3)
                finally:
                    sa.cleanup()
                    sb.cleanup()

                # Restarted Worker C loads refreshed run_meta lazily and must pass
                # _use_voview=False when materializing uncached frame 1.
                open_calls.clear()
                sc = ew.EuxfelSession()
                sc._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    rc = sc.open_run({
                        "proposal": 10476,
                        "run": 904,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 1,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(rc["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(rc["dataPath"]))), 81.0, places=3)
                    self.assertTrue(open_calls)
                    self.assertTrue(all(kw.get("_use_voview") is False for kw in open_calls))
                finally:
                    sc.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop

    def test_codex_round10_regressions(self) -> None:
        orig_ed = ew.extra_data
        orig_find_prop = ew._find_proposal_dir
        fake_ed = types.SimpleNamespace(
            __version__="test",
            by_id=type("_ById", (), {"__getitem__": staticmethod(lambda ids: ids)})(),
            RunDirectory=lambda path: None,
            open_run=lambda proposal, run, data="all": None,
        )
        ew.extra_data = fake_ed
        try:
            rng = np.random.default_rng(2031)

            # 1. _bypass_extra_data_file_registry closes stale HDF5 handles before
            # entering the body, closes matching extra_run_objs handles, and restores
            # popped registry entries on exception.
            with tempfile.TemporaryDirectory() as tmpdir:
                raw_dir = Path(tmpdir) / "p010476" / "raw" / "r1001"
                other_dir = Path(tmpdir) / "p010476" / "raw" / "r1002"
                raw_dir.mkdir(parents=True)
                other_dir.mkdir(parents=True)
                match_file = raw_dir / "RAW-R1001.h5"
                other_file = other_dir / "RAW-R1002.h5"
                extra_match_file = raw_dir / "RAW-R1001-EXTRA.h5"
                match_file.write_bytes(b"m")
                other_file.write_bytes(b"o")
                extra_match_file.write_bytes(b"e")

                events: list[str] = []

                class _FakeH5:
                    def __init__(self, label: str) -> None:
                        self.label = label
                        self.closed = False

                    def close(self) -> None:
                        self.closed = True
                        events.append(f"h5_close:{self.label}")

                class _FakeFA:
                    def __init__(self, fname: Path, label: str) -> None:
                        self.filename = str(fname)
                        self.label = label
                        self._file = _FakeH5(label)
                        self.close_calls = 0

                    def close(self) -> None:
                        self.close_calls += 1
                        self._file = None
                        events.append(f"fa_close:{self.label}")

                fa_match = _FakeFA(match_file, "match")
                fa_other = _FakeFA(other_file, "other")
                fa_extra = _FakeFA(extra_match_file, "extra")
                fa_extra_other = _FakeFA(other_file, "extra_other")
                registry = {
                    str(match_file): fa_match,
                    str(other_file): fa_other,
                }
                fake_ed.file_access = types.SimpleNamespace(file_access_registry=registry)
                extra_run = types.SimpleNamespace(files=[fa_extra, fa_extra_other])

                with self.assertRaises(RuntimeError):
                    with ew._bypass_extra_data_file_registry(
                        [raw_dir], enabled=True, extra_run_objs=[extra_run]
                    ):
                        self.assertNotIn(str(match_file), registry)
                        self.assertIn(str(other_file), registry)
                        self.assertEqual(
                            events,
                            [
                                "h5_close:match",
                                "fa_close:match",
                                "h5_close:extra",
                                "fa_close:extra",
                            ],
                        )
                        self.assertIsNone(fa_match._file)
                        self.assertIsNone(fa_extra._file)
                        self.assertIsNotNone(fa_other._file)
                        self.assertIsNotNone(fa_extra_other._file)
                        raise RuntimeError("boom")

                # Rollback restores popped entry into registry.
                self.assertIs(registry.get(str(match_file)), fa_match)
                delattr(fake_ed, "file_access")

            # 2. Densely spaced triggers (105, 107, 109, 111) with consistent +1 lag
            # preserve observed lag from overlapping probes and return [106, 108, 110, 112].
            det_tids_2 = list(range(100, 116))
            det_frames_2 = 100.0 + rng.normal(0.0, 2.0, size=(len(det_tids_2), 16, 16)).astype(np.float32)
            for t in (106, 108, 110, 112):
                det_frames_2[det_tids_2.index(t)] += 50.0
            pp_tids_2 = list(range(100, 116))
            seq_2 = np.array(
                [105 if t < 107 else (107 if t < 109 else (109 if t < 111 else 111)) for t in pp_tids_2],
                dtype=np.int64,
            )
            nt_2 = np.ones(len(pp_tids_2), dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all", **kw: _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_2, det_frames_2, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(pp_tids_2, seq_2, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(pp_tids_2, nt_2, ()),
                    }
                },
            )
            s2 = ew.EuxfelSession()
            try:
                r2 = s2.open_run({
                    "proposal": 10476,
                    "run": 1002,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r2["ok"])
                self.assertEqual(r2["euxfel"]["totalShots"], 4)
                self.assertEqual(
                    [e[0] for e in s2.frame_entries],
                    [106, 108, 110, 112],
                )
            finally:
                s2.cleanup()

            # 3. Cold open_run captures refresh_gens BEFORE opening EXtra-data so a
            # concurrent refresh written mid-open does not stamp stale data with the new gen.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r1003"
                raw_dir.mkdir(parents=True)
                (raw_dir / "RAW-R1003.h5").write_bytes(b"r")
                cache_dir = Path(tmpdir) / "shared-cache-10"
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                state = {"f0": 10.0}
                injected = {"done": False}
                sa = ew.EuxfelSession()
                sb = ew.EuxfelSession()
                sa._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                sb._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)

                def _fake_open_race(proposal, run, data="all", **kw):
                    val = state["f0"]
                    if not injected["done"]:
                        injected["done"] = True
                        state["f0"] = 99.0
                        sb._commit_force_refresh(
                            None,
                            proposal=10476,
                            run_number=1003,
                            run_dir=raw_dir,
                            proposal_dir=prop_dir,
                        )
                        sb._disk_cache.flush(timeout=5.0)
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [400],
                                    np.full((1, 16, 16), val, dtype=np.float32),
                                    (16, 16),
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.open_run = _fake_open_race
                try:
                    ra1 = sa.open_run({
                        "proposal": 10476,
                        "run": 1003,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(ra1["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(ra1["dataPath"]))), 10.0, places=3)
                    # Stale entry must remain stamped with pre-open empty generation.
                    self.assertEqual(sa._active_run_entry.refresh_gens, ())
                    self.assertTrue(sb._effective_refresh_gens([raw_dir]))

                    # Next open_run must see generation mismatch, evict stale entry, and read 99.0.
                    ra2 = sa.open_run({
                        "proposal": 10476,
                        "run": 1003,
                        "data": "raw",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(ra2["ok"])
                    self.assertAlmostEqual(float(np.mean(np.load(ra2["dataPath"]))), 99.0, places=3)
                finally:
                    sa.cleanup()
                    sb.cleanup()

            # 4. Unprobed non-closed (rotor.targetPosition) transition never picks a
            # pre-trigger train (124); prefers forward [125, 127] or drops if absent.
            def _make_rotor_case(missing_tids: set[int]) -> list[int]:
                all_tids = [t for t in range(100, 132) if t not in missing_tids]
                frames = 100.0 + rng.normal(0.0, 2.0, size=(len(all_tids), 16, 16)).astype(np.float32)
                for t in (105, 115):
                    if t in all_tids:
                        frames[all_tids.index(t)] += 50.0
                pp_tids = list(range(100, 132))
                pp_vals = np.array(
                    [
                        5.0 if t < 105 else (35.0 if t < 115 else (65.0 if t < 125 else 95.0))
                        for t in pp_tids
                    ],
                    dtype=np.float32,
                )
                fake_ed.open_run = lambda proposal, run, data="all", **kw: _FakeRun(
                    instrument={
                        "HED_EXP_VAREX/CAM/1:daqOutput": {
                            "data.image.pixels": _FakeKeyData(all_tids, frames, (16, 16)),
                        }
                    },
                    control={
                        "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                            "rotor.targetPosition.value": _FakeKeyData(pp_tids, pp_vals, ()),
                        }
                    },
                )
                sess = ew.EuxfelSession()
                try:
                    res = sess.open_run({
                        "proposal": 10476,
                        "run": 1004,
                        "data": "raw",
                        "pulsePicker": {"enabled": True, "window": 0, "check": True},
                        "_syncCompanions": False,
                    })
                    self.assertTrue(res["ok"])
                    return [e[0] for e in sess.frame_entries]
                finally:
                    sess.cleanup()

            self.assertEqual(_make_rotor_case({125}), [105, 115, 126])
            self.assertEqual(_make_rotor_case({125, 126, 127}), [105, 115])

            # 5. Short 4-train run [100, 101, 102, 103] with trigger at 100 and only 102
            # bright has len(dark_safe) < 2 and must fall back to unverified (never using
            # lagged train 102 as a dark reference).
            det_tids_5 = [100, 101, 102, 103]
            det_frames_5 = np.full((4, 16, 16), 100.0, dtype=np.float32)
            det_frames_5[2] = 160.0  # tid 102 is lagged exposure
            seq_5 = np.array([100, 100, 100, 100], dtype=np.int64)
            nt_5 = np.ones(4, dtype=np.int64)
            fake_ed.open_run = lambda proposal, run, data="all", **kw: _FakeRun(
                instrument={
                    "HED_EXP_VAREX/CAM/1:daqOutput": {
                        "data.image.pixels": _FakeKeyData(det_tids_5, det_frames_5, (16, 16)),
                    }
                },
                control={
                    "HED_XTD6_PPU/MDL/PPU_TRIGGER": {
                        "trainTrigger.sequenceStart.value": _FakeKeyData(det_tids_5, seq_5, ()),
                        "trainTrigger.numberOfTrains.value": _FakeKeyData(det_tids_5, nt_5, ()),
                    }
                },
            )
            s5 = ew.EuxfelSession()
            try:
                r5 = s5.open_run({
                    "proposal": 10476,
                    "run": 1005,
                    "data": "raw",
                    "pulsePicker": {"enabled": True, "window": 0, "check": True},
                    "_syncCompanions": False,
                })
                self.assertTrue(r5["ok"])
                self.assertEqual([e[0] for e in s5.frame_entries], [100])
                shot_check = s5.shot_checks_by_tid.get(100)
                self.assertIsNotNone(shot_check)
                self.assertFalse(shot_check["verified"])
                self.assertIsNone(shot_check["snr"])
                self.assertFalse(r5["euxfel"]["shotCheck"]["verified"])
            finally:
                s5.cleanup()

            # 6. Raw-fast-to-all fallback and empty-source fallback honor persisted refresh_gen
            # by passing _use_voview=False.
            with tempfile.TemporaryDirectory() as tmpdir:
                prop_dir = Path(tmpdir) / "p010476"
                raw_dir = prop_dir / "raw" / "r1006"
                proc_dir = prop_dir / "proc" / "r1006"
                raw_dir.mkdir(parents=True)
                proc_dir.mkdir(parents=True)
                (raw_dir / "RAW-R1006.h5").write_bytes(b"r")
                (proc_dir / "CORR-R1006.h5").write_bytes(b"p")
                cache_dir = Path(tmpdir) / "shared-cache-10b"
                ew._find_proposal_dir = lambda prop, root=None: prop_dir

                # Persist a refresh_gen for raw_dir and proc_dir using a seed session.
                seed = ew.EuxfelSession()
                seed._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    seed._commit_force_refresh(
                        None,
                        proposal=10476,
                        run_number=1006,
                        run_dir=raw_dir,
                        proposal_dir=prop_dir,
                    )
                    seed._disk_cache.flush(timeout=5.0)
                finally:
                    seed.cleanup()

                calls_6a: list[dict[str, Any]] = []

                def _fake_open_6a(proposal, run, data="all", **kw):
                    calls_6a.append({"data": data, **kw})
                    inst: dict[str, Any] = {
                        "HED_EXP_VAREX/CAM/2:daqOutput": {
                            "data.image.pixels": _FakeKeyData(
                                [500], np.full((1, 16, 16), 20.0, dtype=np.float32), (16, 16)
                            )
                        }
                    }
                    if data == "all":
                        inst["HED_EXP_VAREX/CAM/1:daqOutput"] = {
                            "data.image.pixels": _FakeKeyData(
                                [500], np.full((1, 16, 16), 30.0, dtype=np.float32), (16, 16)
                            )
                        }
                    return _FakeRun(instrument=inst, control={})

                fake_ed.open_run = _fake_open_6a
                s6a = ew.EuxfelSession()
                s6a._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    r6a = s6a.open_run({
                        "proposal": 10476,
                        "run": 1006,
                        "data": "all",
                        "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "detectorLock": True,
                        "_syncCompanions": False,
                    })
                    self.assertTrue(r6a["ok"])
                    all_calls_6a = [c for c in calls_6a if c["data"] == "all"]
                    self.assertTrue(all_calls_6a)
                    self.assertTrue(all(c.get("_use_voview") is False for c in all_calls_6a))
                finally:
                    s6a.cleanup()

                calls_6b: list[dict[str, Any]] = []

                def _fake_open_6b(proposal, run, data="all", **kw):
                    calls_6b.append({"data": data, **kw})
                    if data == "proc":
                        return _FakeRun(instrument={}, control={})
                    return _FakeRun(
                        instrument={
                            "HED_EXP_VAREX/CAM/1:daqOutput": {
                                "data.image.pixels": _FakeKeyData(
                                    [500], np.full((1, 16, 16), 40.0, dtype=np.float32), (16, 16)
                                )
                            }
                        },
                        control={},
                    )

                fake_ed.open_run = _fake_open_6b
                s6b = ew.EuxfelSession()
                s6b._disk_cache = ew._RollingDiskCache(cache_dir=cache_dir, max_bytes=10_000_000)
                try:
                    s6b.active_config = 0
                    s6b.config_states[1] = {
                        "selected_source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    }
                    r6b = s6b.open_run({
                        "proposal": 10476,
                        "run": 1006,
                        "data": "proc",
                        "detectorLock": False,
                        "_syncCompanions": True,
                    })
                    self.assertTrue(r6b["ok"])
                    all_calls_6b = [c for c in calls_6b if c["data"] == "all"]
                    self.assertTrue(all_calls_6b)
                    self.assertTrue(all(c.get("_use_voview") is False for c in all_calls_6b))
                finally:
                    s6b.cleanup()
        finally:
            ew.extra_data = orig_ed
            ew._find_proposal_dir = orig_find_prop


if __name__ == "__main__":
    unittest.main()
