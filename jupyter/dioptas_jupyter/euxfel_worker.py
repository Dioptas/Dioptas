#!/usr/bin/env python3
"""Optional EXtra-data stdio worker for Dioptas Web / JupyterLab on EuXFEL.

Reads JSON-line requests on stdin and replies with JSON lines on stdout.
Extracts single-module 2D primary-detector frames (single-pulse or multi-pulse,
multi-train) and supports HED pulse-picker transition filtering with
configurable train offset and neighbor window.
"""

from __future__ import annotations

import json
import os
import re
import sys
import tempfile
from pathlib import Path
from typing import Any

import numpy as np

try:
    import extra_data
except ImportError:
    extra_data = None  # type: ignore[assignment]

_PP_KEYWORDS = ("pp", "pulse_picker", "pulsepicker", "picker", "ppl", "shot")
_RUN_RE = re.compile(r"^r(\d+)$", re.IGNORECASE)
_IMAGE_KEY_HINTS = ("image.data", "data.image.pixels", "data.adc", "image.pixels", "data")


def detect_pulse_picker_transitions(
    train_ids: list[int] | np.ndarray,
    values: list[float] | np.ndarray,
    offset: int = 0,
    window: int = 0,
) -> list[tuple[int, int]]:
    """Detect trains where a pulse-picker index changes (e.g. 1 1 1 2 2 2 3 3).

    Returns a sorted, deduplicated list of `(train_id, shot_number)` pairs
    (1-based shot number) shifted by `offset` and expanded by `±window` trains.
    """
    tids = np.asarray(train_ids, dtype=np.int64)
    vals = np.asarray(values, dtype=np.float64)
    n = min(len(tids), len(vals))
    if n < 2:
        return []

    tids = tids[:n]
    vals = vals[:n]
    window = max(0, int(window))
    offset = int(offset)

    # Track last valid non-NaN value to find genuine step transitions.
    transition_indices: list[int] = []
    prev_val: float | None = None
    for i in range(n):
        v = vals[i]
        if np.isnan(v):
            continue
        if prev_val is not None and v != prev_val:
            transition_indices.append(i)
        prev_val = v

    selected: dict[int, int] = {}
    for shot_num, idx in enumerate(transition_indices, start=1):
        center = idx + offset
        for delta in range(-window, window + 1):
            j = center + delta
            if 0 <= j < n:
                tid = int(tids[j])
                if tid not in selected:
                    selected[tid] = shot_num

    return sorted(selected.items(), key=lambda pair: pair[0])


def _is_pulse_picker_candidate(name: str) -> bool:
    low = name.lower()
    return any(tok in low for tok in _PP_KEYWORDS)


def _temp_dir() -> Path:
    shm = Path("/dev/shm")
    if shm.is_dir() and os.access(shm, os.W_OK):
        base = shm / f"dioptas-euxfel-{os.getpid()}"
    else:
        base = Path(tempfile.gettempdir()) / f"dioptas-euxfel-{os.getpid()}"
    base.mkdir(parents=True, exist_ok=True)
    return base


def _find_proposal_dir(proposal: int) -> Path | None:
    prop_str = f"p{int(proposal):06d}"
    if extra_data is not None:
        try:
            from extra_data.read_machinery import find_proposal

            found = find_proposal(prop_str)
            if found:
                return Path(found)
        except Exception:
            pass
    gpfs = Path("/gpfs/exfel/exp")
    if gpfs.is_dir():
        for match in gpfs.glob(f"*/*/{prop_str}"):
            if match.is_dir():
                return match
    return None


def _list_runs_in_dir(data_dir: Path) -> list[dict[str, Any]]:
    runs: list[dict[str, Any]] = []
    if not data_dir.is_dir():
        return runs
    for child in data_dir.iterdir():
        if not child.is_dir():
            continue
        m = _RUN_RE.match(child.name)
        if m:
            runs.append(
                {
                    "run": int(m.group(1)),
                    "name": child.name,
                    "path": str(child),
                }
            )
    runs.sort(key=lambda r: r["run"])
    return runs


class EuxfelSession:
    def __init__(self) -> None:
        self.tmp_dir = _temp_dir()
        self.frame_counter = 0
        self.last_temp_file: Path | None = None

        self.run_obj: Any = None
        self.run_dir: Path | None = None
        self.proposal: int | None = None
        self.run_number: int | None = None
        self.data_type: str = "proc"
        self.display_label: str = ""

        # Discovered 2D image sources: list of dicts {dataset, source, key, shape, total_frames, ...}
        self.sources: list[dict[str, Any]] = []
        self.selected_source: str = ""

        # Scalar channels for pulse picker: list of "source::key"
        self.pp_channels: list[str] = []
        self.pp_config: dict[str, Any] = {
            "enabled": False,
            "channel": "",
            "offset": 0,
            "window": 0,
        }
        self.pulse_mode: str = "step"  # "step" | "mean" | "sum"

        # Active frame index entries for selected_source:
        # list of (train_id, pulse_idx_or_None, pulses_in_train, shot_num_or_None)
        self.frame_entries: list[tuple[int, int | None, int, int | None]] = []
        self.total_shots: int = 0
        self.current_frame: int = 0
        self.sibling_runs: list[dict[str, Any]] = []

    def cleanup(self) -> None:
        if self.last_temp_file and self.last_temp_file.exists():
            try:
                self.last_temp_file.unlink()
            except OSError:
                pass
        try:
            self.tmp_dir.rmdir()
        except OSError:
            pass

    def _write_frame_npy(self, arr: np.ndarray) -> str:
        arr = np.ascontiguousarray(arr)
        if arr.ndim != 2:
            raise ValueError(f"Expected 2D frame array, got shape {arr.shape}")
        if arr.dtype == np.float16:
            arr = arr.astype(np.float32)
        self.frame_counter += 1
        out_path = self.tmp_dir / f"frame_{self.frame_counter}.npy"
        np.save(out_path, arr)
        if self.last_temp_file and self.last_temp_file != out_path:
            try:
                self.last_temp_file.unlink()
            except OSError:
                pass
        self.last_temp_file = out_path
        return str(out_path)

    def _discover_sources_and_channels(self, run: Any) -> None:
        sources: list[dict[str, Any]] = []
        pp_priority: list[str] = []
        pp_other: list[str] = []

        for src in sorted(getattr(run, "instrument_sources", ())):
            try:
                keys = sorted(run.keys_for_source(src))
            except Exception:
                continue
            for key in keys:
                try:
                    kd = run[src, key]
                    entry_shape = getattr(kd, "entry_shape", None)
                    shape = getattr(kd, "shape", None)
                    n_trains = len(getattr(kd, "train_ids", ()))
                except Exception:
                    continue
                if n_trains == 0:
                    continue

                # Determine whether this key holds 2D images (1 per train or multi-pulse per train).
                img_shape: tuple[int, int] | None = None
                multi_pulse = False
                if entry_shape is not None and len(entry_shape) == 2:
                    if entry_shape[0] >= 16 and entry_shape[1] >= 16:
                        img_shape = (int(entry_shape[0]), int(entry_shape[1]))
                        multi_pulse = False
                elif entry_shape is not None and len(entry_shape) == 3:
                    if entry_shape[1] >= 16 and entry_shape[2] >= 16:
                        img_shape = (int(entry_shape[1]), int(entry_shape[2]))
                        multi_pulse = True
                elif shape is not None and len(shape) == 3:
                    if shape[1] >= 16 and shape[2] >= 16:
                        img_shape = (int(shape[1]), int(shape[2]))
                        multi_pulse = False
                elif shape is not None and len(shape) == 4:
                    if shape[2] >= 16 and shape[3] >= 16:
                        img_shape = (int(shape[2]), int(shape[3]))
                        multi_pulse = True

                if img_shape is not None:
                    dataset = f"{src}::{key}"
                    sources.append(
                        {
                            "dataset": dataset,
                            "source": src,
                            "key": key,
                            "shape": [img_shape[0], img_shape[1]],
                            "multiPulse": multi_pulse,
                            "frames": n_trains,
                        }
                    )
                elif entry_shape is not None and len(entry_shape) == 0:
                    chan = f"{src}::{key}"
                    if _is_pulse_picker_candidate(chan):
                        pp_priority.append(chan)
                    else:
                        pp_other.append(chan)

        for src in sorted(getattr(run, "control_sources", ())):
            try:
                keys = sorted(run.keys_for_source(src))
            except Exception:
                continue
            for key in keys:
                if key.endswith(".timestamp"):
                    continue
                try:
                    kd = run[src, key]
                    entry_shape = getattr(kd, "entry_shape", None)
                except Exception:
                    continue
                if entry_shape is not None and len(entry_shape) == 0:
                    chan = f"{src}::{key}"
                    if _is_pulse_picker_candidate(chan):
                        pp_priority.append(chan)
                    else:
                        pp_other.append(chan)

        # Prefer well-known image keys first when picking a default source.
        def _source_rank(s: dict[str, Any]) -> tuple[int, str]:
            key = s["key"]
            for idx, hint in enumerate(_IMAGE_KEY_HINTS):
                if key == hint or key.endswith(hint):
                    return (idx, s["dataset"])
            return (len(_IMAGE_KEY_HINTS), s["dataset"])

        sources.sort(key=_source_rank)
        self.sources = sources
        self.pp_channels = pp_priority + pp_other[:120]

        if not self.pp_config.get("channel") and pp_priority:
            self.pp_config["channel"] = pp_priority[0]

    def _rebuild_frame_index(self) -> None:
        if not self.run_obj or not self.selected_source:
            self.frame_entries = []
            self.total_shots = 0
            return

        src_meta = next(
            (s for s in self.sources if s["dataset"] == self.selected_source), None
        )
        if src_meta is None:
            self.frame_entries = []
            self.total_shots = 0
            return

        kd = self.run_obj[src_meta["source"], src_meta["key"]]
        source_tids = [int(t) for t in kd.train_ids]
        counts = getattr(kd, "data_counts", None)
        train_counts: dict[int, int] = {}
        if callable(counts):
            try:
                s_counts = counts(labelled=True)
                for tid, cnt in s_counts.items():
                    if int(cnt) > 0:
                        train_counts[int(tid)] = int(cnt)
            except Exception:
                pass
        if not train_counts:
            for tid in source_tids:
                train_counts[tid] = 1

        # Optional pulse-picker shot filtering
        shot_map: dict[int, int] | None = None
        self.total_shots = 0
        if self.pp_config.get("enabled") and self.pp_config.get("channel"):
            ch = str(self.pp_config["channel"])
            if "::" in ch:
                pp_src, pp_key = ch.split("::", 1)
                try:
                    pp_kd = self.run_obj[pp_src, pp_key]
                    pp_tids, pp_vals = pp_kd.train_id_coordinates(), pp_kd.ndarray()
                    transitions = detect_pulse_picker_transitions(
                        pp_tids,
                        pp_vals,
                        offset=int(self.pp_config.get("offset", 0)),
                        window=int(self.pp_config.get("window", 0)),
                    )
                    shot_map = dict(transitions)
                    self.total_shots = max((s for _, s in transitions), default=0)
                except Exception:
                    shot_map = None

        entries: list[tuple[int, int | None, int, int | None]] = []
        for tid in source_tids:
            n_pulses = train_counts.get(tid, 0)
            if n_pulses <= 0:
                continue
            shot_num: int | None = None
            if shot_map is not None:
                if tid not in shot_map:
                    continue
                shot_num = shot_map[tid]
            if self.pulse_mode == "step" and n_pulses > 1:
                for p in range(n_pulses):
                    entries.append((tid, p, n_pulses, shot_num))
            else:
                entries.append(
                    (tid, 0 if self.pulse_mode == "step" else None, n_pulses, shot_num)
                )

        self.frame_entries = entries
        src_meta["frames"] = max(len(entries), 1)

    def _read_frame(self, frame_index: int) -> dict[str, Any]:
        if not self.frame_entries:
            raise ValueError(
                "No frames available for the selected source (check Pulse Picker filter)."
            )
        idx = max(0, min(int(frame_index), len(self.frame_entries) - 1))
        self.current_frame = idx
        tid, pulse_idx, pulses_in_train, shot_num = self.frame_entries[idx]

        src_meta = next(
            s for s in self.sources if s["dataset"] == self.selected_source
        )
        kd = self.run_obj[src_meta["source"], src_meta["key"]]
        # Read only this single train from EXtra-data.
        sub = kd.select_trains(extra_data.by_id[[tid]])
        arr = np.asarray(sub.ndarray())

        # Reduce / slice to 2D (y, x)
        if arr.ndim == 2:
            frame2d = arr
        elif arr.ndim == 3:
            if pulse_idx is None:
                if self.pulse_mode == "sum":
                    frame2d = np.sum(arr, axis=0, dtype=np.float64).astype(np.float32)
                else:
                    frame2d = np.mean(arr, axis=0, dtype=np.float64).astype(np.float32)
            else:
                p = min(pulse_idx, arr.shape[0] - 1)
                frame2d = arr[p]
        elif arr.ndim == 4:
            # (1 train, pulses, y, x)
            block = arr[0]
            if pulse_idx is None:
                if self.pulse_mode == "sum":
                    frame2d = np.sum(block, axis=0, dtype=np.float64).astype(np.float32)
                else:
                    frame2d = np.mean(block, axis=0, dtype=np.float64).astype(np.float32)
            else:
                p = min(pulse_idx, block.shape[0] - 1)
                frame2d = block[p]
        else:
            raise ValueError(f"Unsupported detector array shape {arr.shape}")

        data_path = self._write_frame_npy(frame2d)
        run_idx = next(
            (i for i, r in enumerate(self.sibling_runs) if r["run"] == self.run_number),
            -1,
        )
        file_info_parts = [self.display_label, f"Train {tid}"]
        if pulses_in_train > 1:
            if pulse_idx is not None:
                file_info_parts.append(f"Pulse {pulse_idx}/{pulses_in_train}")
            else:
                file_info_parts.append(f"{self.pulse_mode}({pulses_in_train} pulses)")
        if shot_num is not None:
            file_info_parts.append(f"Shot {shot_num}/{self.total_shots}")

        return {
            "ok": True,
            "dataPath": data_path,
            "displayPath": str(self.run_dir) if self.run_dir else self.display_label,
            "fileInfo": " · ".join(file_info_parts),
            "frame": idx,
            "frames": len(self.frame_entries),
            "selectedSource": self.selected_source,
            "sources": [
                {
                    "dataset": s["dataset"],
                    "frames": s["frames"],
                    "shape": s["shape"],
                }
                for s in self.sources
            ],
            "euxfel": {
                "proposal": self.proposal,
                "run": self.run_number,
                "data": self.data_type,
                "label": self.display_label,
                "trainId": tid,
                "pulseIndex": pulse_idx,
                "pulsesInTrain": pulses_in_train,
                "shotIndex": shot_num,
                "totalShots": self.total_shots,
                "frame": idx,
                "frames": len(self.frame_entries),
                "pulseMode": self.pulse_mode,
                "pulsePicker": dict(self.pp_config),
                "pulsePickerChannels": self.pp_channels,
                "hasPrevRun": run_idx > 0,
                "hasNextRun": run_idx >= 0 and run_idx + 1 < len(self.sibling_runs),
            },
        }

    def open_run(self, req: dict[str, Any]) -> dict[str, Any]:
        if extra_data is None:
            return {
                "ok": False,
                "error": "EXtra-data is not installed in this Python environment.",
            }
        path = req.get("path")
        proposal = req.get("proposal")
        run_num = req.get("run")
        data_type = str(req.get("data") or "proc")

        if path:
            run_path = Path(path)
            run_obj = extra_data.RunDirectory(str(run_path))
            self.run_dir = run_path
            m = _RUN_RE.match(run_path.name)
            self.run_number = int(m.group(1)) if m else None
            self.data_type = run_path.parent.name if run_path.parent.name in ("raw", "proc") else data_type
            self.proposal = int(proposal) if proposal is not None else None
            self.sibling_runs = _list_runs_in_dir(run_path.parent)
            self.display_label = f"{run_path.parent.parent.name}/{run_path.name} ({self.data_type})"
        elif proposal is not None and run_num is not None:
            prop_int = int(proposal)
            run_int = int(run_num)
            run_obj = extra_data.open_run(proposal=prop_int, run=run_int, data=data_type)
            self.proposal = prop_int
            self.run_number = run_int
            self.data_type = data_type
            prop_dir = _find_proposal_dir(prop_int)
            if prop_dir:
                self.run_dir = prop_dir / data_type / f"r{run_int:04d}"
                self.sibling_runs = _list_runs_in_dir(prop_dir / data_type)
            else:
                self.run_dir = None
                self.sibling_runs = []
            self.display_label = f"p{prop_int:06d} / r{run_int:04d} ({data_type})"
        else:
            return {"ok": False, "error": "Provide either (proposal, run) or a run directory path."}

        self.run_obj = run_obj
        if isinstance(req.get("pulsePicker"), dict):
            self.pp_config.update(req["pulsePicker"])
        if req.get("pulseMode") in ("step", "mean", "sum"):
            self.pulse_mode = req["pulseMode"]

        self._discover_sources_and_channels(run_obj)
        if not self.sources:
            return {"ok": False, "error": f"No 2D detector image sources found in {self.display_label}."}

        requested_source = req.get("source")
        if requested_source and any(s["dataset"] == requested_source for s in self.sources):
            self.selected_source = requested_source
        elif self.selected_source and any(s["dataset"] == self.selected_source for s in self.sources):
            pass
        else:
            self.selected_source = self.sources[0]["dataset"]

        self._rebuild_frame_index()
        return self._read_frame(int(req.get("frame", 0)))

    def handle(self, req: dict[str, Any]) -> dict[str, Any]:
        op = req.get("op")
        if op == "probe":
            return {
                "ok": True,
                "available": extra_data is not None,
                "extraDataVersion": getattr(extra_data, "__version__", None),
            }
        if op == "list_runs":
            proposal = req.get("proposal")
            data_type = str(req.get("data") or "proc")
            if proposal is None:
                return {"ok": False, "error": "Proposal number is required."}
            prop_dir = _find_proposal_dir(int(proposal))
            if not prop_dir:
                return {
                    "ok": False,
                    "error": f"Cannot locate proposal p{int(proposal):06d} on GPFS.",
                }
            runs = _list_runs_in_dir(prop_dir / data_type)
            return {
                "ok": True,
                "proposal": int(proposal),
                "data": data_type,
                "proposalDir": str(prop_dir),
                "runs": runs,
            }
        if op == "open_run":
            return self.open_run(req)
        if op == "get_frame":
            if not self.run_obj:
                return {"ok": False, "error": "No EuXFEL run is open."}
            source = req.get("source")
            if source and source != self.selected_source:
                if not any(s["dataset"] == source for s in self.sources):
                    return {"ok": False, "error": f"Unknown source: {source}"}
                self.selected_source = source
                self._rebuild_frame_index()
            return self._read_frame(int(req.get("frame", self.current_frame)))
        if op == "configure":
            if not self.run_obj:
                return {"ok": False, "error": "No EuXFEL run is open."}
            if isinstance(req.get("pulsePicker"), dict):
                self.pp_config.update(req["pulsePicker"])
            if req.get("pulseMode") in ("step", "mean", "sum"):
                self.pulse_mode = req["pulseMode"]
            self._rebuild_frame_index()
            return self._read_frame(0)
        if op == "step_run":
            if not self.run_obj or not self.sibling_runs or self.run_number is None:
                return {"ok": False, "error": "No adjacent runs available."}
            direction = 1 if int(req.get("direction", 1)) >= 0 else -1
            idx = next(
                (i for i, r in enumerate(self.sibling_runs) if r["run"] == self.run_number),
                -1,
            )
            nxt = idx + direction
            if nxt < 0 or nxt >= len(self.sibling_runs):
                return {"ok": False, "error": "Reached the end of available runs."}
            target = self.sibling_runs[nxt]
            return self.open_run(
                {
                    "proposal": self.proposal,
                    "run": target["run"],
                    "data": self.data_type,
                    "path": target["path"] if self.proposal is None else None,
                    "source": self.selected_source,
                    "pulsePicker": self.pp_config,
                    "pulseMode": self.pulse_mode,
                    "frame": 0,
                }
            )
        return {"ok": False, "error": f"Unknown op: {op}"}


def main() -> None:
    session = EuxfelSession()
    try:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                req = json.loads(line)
                reply = session.handle(req)
            except Exception as exc:
                reply = {"ok": False, "error": str(exc)}
            sys.stdout.write(json.dumps(reply) + "\n")
            sys.stdout.flush()
    finally:
        session.cleanup()


if __name__ == "__main__":
    main()
