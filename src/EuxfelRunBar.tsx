import { useEffect, useState } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { Button, Input, Portal, Select } from "./ui";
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
  const [error, setError] = useState("");
  const [offsetDraft, setOffsetDraft] = useState("0");
  const [windowDraft, setWindowDraft] = useState("0");

  useEffect(() => {
    if (!isEuxfelEnabled()) return;
    return subscribeEuxfelState((next) => {
      setState(next);
      if (next) {
        setOffsetDraft(String(next.pulsePicker.offset));
        setWindowDraft(String(next.pulsePicker.window));
      } else {
        setError("");
      }
    });
  }, []);

  if (!isEuxfelEnabled() || !state) return null;

  const applyConfig = async (
    patch: Partial<{
      pulseMode: "step" | "mean" | "sum";
      pulsePicker: Partial<EuxfelRunState["pulsePicker"]>;
    }>,
  ) => {
    setBusy(true);
    setError("");
    try {
      const res = await runEuxfelAction("euxfel_configure", {
        pulseMode: patch.pulseMode ?? state.pulseMode,
        pulsePicker: {
          ...state.pulsePicker,
          ...(patch.pulsePicker ?? {}),
        },
      });
      if (!res.ok) setError(res.error ?? "Could not update EuXFEL settings.");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const commitOffset = () => {
    const parsed = Number(offsetDraft.trim());
    if (!Number.isInteger(parsed)) {
      setOffsetDraft(String(state.pulsePicker.offset));
      return;
    }
    if (parsed !== state.pulsePicker.offset) {
      void applyConfig({ pulsePicker: { offset: parsed } });
    }
  };

  const commitWindow = () => {
    const parsed = Number(windowDraft.trim());
    if (!Number.isInteger(parsed) || parsed < 0 || parsed > 50) {
      setWindowDraft(String(state.pulsePicker.window));
      return;
    }
    if (parsed !== state.pulsePicker.window) {
      void applyConfig({ pulsePicker: { window: parsed } });
    }
  };

  const stepRun = async (direction: -1 | 1) => {
    setBusy(true);
    setError("");
    try {
      const res = await runEuxfelAction("euxfel_step_run", { direction });
      if (!res.ok) setError(res.error ?? "Could not switch EuXFEL run.");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Portal>
      <div className="euxfel-run-bar" role="region" aria-label="EuXFEL run controls">
        <span className="euxfel-run-badge">{state.label}</span>

        <Button
          type="button"
          aria-label="Previous EuXFEL run"
          title="Previous EuXFEL run"
          disabled={busy || !state.hasPrevRun}
          onClick={() => void stepRun(-1)}
        >
          <ChevronLeft size={14} />
        </Button>
        <Button
          type="button"
          aria-label="Next EuXFEL run"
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
              type="text"
              inputMode="numeric"
              className="euxfel-run-num"
              disabled={busy}
              value={offsetDraft}
              onChange={(e) => setOffsetDraft(e.target.value)}
              onBlur={commitOffset}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  commitOffset();
                }
              }}
            />
          </span>
          <span className="euxfel-run-field">
            <label htmlFor="euxfel-pp-window">±</label>
            <Input
              id="euxfel-pp-window"
              type="text"
              inputMode="numeric"
              className="euxfel-run-num"
              disabled={busy}
              value={windowDraft}
              onChange={(e) => setWindowDraft(e.target.value)}
              onBlur={commitWindow}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  commitWindow();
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

      {error && (
        <span role="alert" className="euxfel-run-error">
          {error}
        </span>
      )}
      </div>
    </Portal>
  );
}
