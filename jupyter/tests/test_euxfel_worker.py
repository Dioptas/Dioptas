import sys
import types
import unittest
from pathlib import Path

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

    @property
    def train_ids(self):
        return self._train_ids

    def train_id_coordinates(self):
        return np.asarray(self._train_ids, dtype=np.int64)

    def ndarray(self):
        return self._data

    def data_counts(self, labelled=True):
        if len(self.entry_shape) == 3:
            per_train = self.entry_shape[0]
        else:
            per_train = 1
        return {tid: per_train for tid in self._train_ids}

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


if __name__ == "__main__":
    unittest.main()
