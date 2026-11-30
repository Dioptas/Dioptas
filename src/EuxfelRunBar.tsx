import { useEffect, useState } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { Button, Input, Select } from "./ui";
import {
  isEuxfelEnabled,
  runEuxfelAction,
  subscribeEuxfelState,
  type EuxfelRunState,
} from "./webTransport";
import "./euxfelRunBar.css";

/**
 * Compact floating EuXFEL Run & HED Pulse-Picker bar.
 * Only ever rendered in JupyterLab/web mode when an EXtra-data run is open.
 */
export function EuxfelRunBar() {
  const [state, setState] = useState<EuxfelRunState | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!isEuxfelEnabled()) return;
    return subscribeEuxfelState(setState);
  }, []);

  if (!isEuxfelEnabled() || !state) return null;

  const applyConfig = async (
    patch: Partial<{
      pulseMode: "step" | "mean" | "sum";
      pulsePicker: Partial<EuxfelRunState["pulsePicker"]>;
    }>,
  ) => {
    setBusy(true);
    try {
      await runEuxfelAction("euxfel_configure", {
        pulseMode: patch.pulseMode ?? state.pulseMode,
        pulsePicker: {
          ...state.pulsePicker,
          ...(patch.pulsePicker ?? {}),
        },
      });
    } finally {
      setBusy(false);
    }
  };

  const stepRun = async (direction: -1 | 1) => {
    setBusy(true);
    try {
      await runEuxfelAction("euxfel_step_run", { direction });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="euxfel-run-bar" role="region" aria-label="EuXFEL run controls">
      <span className="euxfel-run-badge">{state.label}</span>

      <Button
        type="button"
        title="Previous EuXFEL run"
        disabled={busy || !state.hasPrevRun}
        onClick={() => void stepRun(-1)}
      >
        <ChevronLeft size={14} />
      </Button>
      <Button
        type="button"
        title="Next EuXFEL run"
        disabled={busy || !state.hasNextRun}
        onClick={() => void stepRun(1)}
      >
        <ChevronRight size={14} />
      </Button>

      <span className="euxfel-run-meta">
        Train {state.trainId}
        {state.pulsesInTrain > 1 && state.pulseIndex !== null
          ? ` · Pulse ${state.pulseIndex}/${state.pulsesInTrain}`
          : ""}
        {state.shotIndex !== null
          ? ` · Shot ${state.shotIndex}/${state.totalShots}`
          : ""}
      </span>

      <span className="euxfel-run-divider" />

      <Button
        type="button"
        variant={state.pulsePicker.enabled ? "primary" : undefined}
        disabled={busy || state.pulsePickerChannels.length === 0}
        title="Filter frames to pulse-picker index transitions"
        onClick={() =>
          void applyConfig({
            pulsePicker: { enabled: !state.pulsePicker.enabled },
          })
        }
      >
        {state.pulsePicker.enabled ? "Shots only" : "All trains"}
      </Button>

      {state.pulsePickerChannels.length > 0 && (
        <Select
          aria-label="Pulse picker channel"
          className="euxfel-run-channel"
          disabled={busy}
          value={state.pulsePicker.channel}
          onChange={(e) =>
            void applyConfig({
              pulsePicker: { channel: e.target.value, enabled: true },
            })
          }
        >
          {state.pulsePickerChannels.map((ch) => (
            <option key={ch} value={ch}>
              {ch}
            </option>
          ))}
        </Select>
      )}

      {state.pulsePicker.enabled && (
        <>
          <span className="euxfel-run-field">
            <label htmlFor="euxfel-pp-offset">Offset</label>
            <Input
              id="euxfel-pp-offset"
              type="number"
              className="euxfel-run-num"
              disabled={busy}
              value={String(state.pulsePicker.offset)}
              onChange={(e) => {
                const v = Number(e.target.value);
                if (Number.isInteger(v)) {
                  void applyConfig({ pulsePicker: { offset: v } });
                }
              }}
            />
          </span>
          <span className="euxfel-run-field">
            <label htmlFor="euxfel-pp-window">±</label>
            <Input
              id="euxfel-pp-window"
              type="number"
              min={0}
              max={10}
              className="euxfel-run-num"
              disabled={busy}
              value={String(state.pulsePicker.window)}
              onChange={(e) => {
                const v = Number(e.target.value);
                if (Number.isInteger(v) && v >= 0) {
                  void applyConfig({ pulsePicker: { window: v } });
                }
              }}
            />
          </span>
        </>
      )}

      {state.pulsesInTrain > 1 && (
        <Select
          aria-label="Multi-pulse mode"
          disabled={busy}
          value={state.pulseMode}
          onChange={(e) =>
            void applyConfig({
              pulseMode: e.target.value as "step" | "mean" | "sum",
            })
          }
        >
          <option value="step">Step pulses</option>
          <option value="mean">Train mean</option>
          <option value="sum">Train sum</option>
        </Select>
      )}
    </div>
  );
}
