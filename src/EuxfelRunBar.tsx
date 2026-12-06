import { useEffect, useMemo, useRef, useState } from "react";
import {
  ChevronLeft,
  ChevronRight,
  FolderOpen,
  Lock,
  SkipForward,
  SlidersHorizontal,
  Unlock,
} from "lucide-react";
import { Button, Input, Popover, Portal, Select } from "./ui";
import {
  isEuxfelEnabled,
  openEuxfelRunBrowser,
  reportEuxfelError,
  runEuxfelAction,
  subscribeEuxfelState,
  type EuxfelRunState,
} from "./webTransport";
import "./euxfelRunBar.css";

/**
 * Compact EuXFEL Run bar with secondary PPU / Dark / Data controls tucked into
 * a Settings popover. Only rendered in JupyterLab/web mode when a run is open.
 */
export function EuxfelRunBar() {
  const [state, setState] = useState<EuxfelRunState | null>(null);
  const [busy, setBusy] = useState(false);
  const [busyLabel, setBusyLabel] = useState("Loading…");
  const [offsetDraft, setOffsetDraft] = useState("0");
  const [windowDraft, setWindowDraft] = useState("0");
  const [darkFramesDraft, setDarkFramesDraft] = useState("5");
  const [frameDraft, setFrameDraft] = useState("1");
  const [autoLatest, setAutoLatest] = useState(false);
  const [pendingRun, setPendingRun] = useState<number | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [popoverPos, setPopoverPos] = useState<{ top: number; left: number } | null>(
    null,
  );
  const barRef = useRef<HTMLDivElement | null>(null);
  const settingsBtnRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const pollInFlight = useRef(false);
  const busyRef = useRef(false);
  const latestFrameRef = useRef(0);
  const lastRunStateKeyRef = useRef<string | null>(null);
  const skipFrameBlurRef = useRef(false);
  const selectOnMouseUpRef = useRef(false);
  const hasState = state !== null;

  useEffect(() => {
    if (!isEuxfelEnabled()) return;
    return subscribeEuxfelState((next) => {
      setState(next);
      if (next) {
        const nextKey = [
          next.proposal,
          next.run,
          next.data,
          next.selectedSource,
          next.frame,
          next.pulsePicker.offset,
          next.pulsePicker.window,
          next.autoDark?.frames ?? 5,
        ].join("|");
        if (nextKey !== lastRunStateKeyRef.current) {
          lastRunStateKeyRef.current = nextKey;
          latestFrameRef.current = next.frame;
          setOffsetDraft(String(next.pulsePicker.offset));
          setWindowDraft(String(next.pulsePicker.window));
          setDarkFramesDraft(String(next.autoDark?.frames ?? 5));
          setFrameDraft(String(next.frame + 1));
          setPendingRun(null);
        }
      } else {
        lastRunStateKeyRef.current = null;
        reportEuxfelError(null);
        setPendingRun(null);
        setAutoLatest(false);
        setSettingsOpen(false);
      }
    });
  }, []);

  useEffect(() => {
    if (!settingsOpen) return;
    const positionPopover = () => {
      const btn = settingsBtnRef.current;
      if (!btn) return;
      const rect = btn.getBoundingClientRect();
      const width = 320;
      const maxLeft = Math.max(8, window.innerWidth - width - 8);
      setPopoverPos({
        top: rect.bottom + 6,
        left: Math.min(Math.max(8, rect.left - width + rect.width), maxLeft),
      });
    };
    positionPopover();
    const raf = window.requestAnimationFrame(() => {
      const firstFocusable = popoverRef.current?.querySelector<HTMLElement>(
        "select, input, button, [tabindex]:not([tabindex='-1'])",
      );
      firstFocusable?.focus();
    });
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (
        popoverRef.current?.contains(target) ||
        settingsBtnRef.current?.contains(target)
      ) {
        return;
      }
      setSettingsOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setSettingsOpen(false);
        settingsBtnRef.current?.focus();
      }
    };
    const barEl = barRef.current;
    window.addEventListener("resize", positionPopover);
    window.addEventListener("scroll", positionPopover, true);
    barEl?.addEventListener("scroll", positionPopover);
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", positionPopover);
      window.removeEventListener("scroll", positionPopover, true);
      barEl?.removeEventListener("scroll", positionPopover);
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [settingsOpen]);

  useEffect(() => {
    if (!isEuxfelEnabled() || !autoLatest || !hasState) {
      setPendingRun(null);
      return;
    }
    let cancelled = false;
    const poll = async () => {
      if (cancelled || pollInFlight.current || busyRef.current) return;
      pollInFlight.current = true;
      try {
        const res = await runEuxfelAction("euxfel_poll_latest", {});
        if (cancelled) return;
        if (!res.ok && res.error) {
          reportEuxfelError(res.error);
        } else {
          reportEuxfelError(res.pendingError ?? null);
          setPendingRun(res.pendingRun ?? null);
        }
      } catch {
        // Transient poll errors retry on the next tick.
      } finally {
        pollInFlight.current = false;
      }
    };
    void poll();
    const timer = window.setInterval(() => {
      void poll();
    }, 4000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [autoLatest, hasState]);

  const reversedRuns = useMemo(
    () => [...(state?.siblingRuns ?? [])].reverse(),
    [state?.siblingRuns],
  );
  const xrdSources = useMemo(
    () => (state?.sources ?? []).filter((s) => s.category === "xrd"),
    [state?.sources],
  );
  const otherSources = useMemo(
    () => (state?.sources ?? []).filter((s) => s.category !== "xrd"),
    [state?.sources],
  );

  if (!isEuxfelEnabled() || !state) return null;

  const detectorLocked = state.detectorLock !== false;
  const lockedName =
    state.lockedLabel ||
    (state.sources ?? []).find((s) => s.dataset === state.selectedSource)?.label ||
    "detector";

  const averageRun = Boolean(state.averageRun);
  const averageFrames = state.averageFrames ?? state.frames;
  const averageTrains = state.averageTrains ?? averageFrames;
  const averageShots = state.averageShots ?? state.totalShots;
  const shotsFiltered =
    state.pulsePicker.enabled && !state.pulsePickerNoShots && averageShots > 0;
  const sumMultipulse =
    state.pulseMode === "sum" &&
    averageTrains > 0 &&
    averageFrames > averageTrains;

  const applyConfig = async (
    patch: Partial<{
      pulseMode: "step" | "mean" | "sum";
      pulsePicker: Partial<EuxfelRunState["pulsePicker"]>;
      autoDark: Partial<{ enabled: boolean; frames: number }>;
      detectorLock: boolean;
      averageRun: boolean;
    }>,
  ) => {
    if (busyRef.current) return;
    busyRef.current = true;
    const willAverage =
      patch.averageRun === true ||
      (averageRun &&
        patch.averageRun !== false &&
        (patch.pulsePicker !== undefined || patch.pulseMode !== undefined));
    setBusyLabel(willAverage ? "Averaging…" : "Loading…");
    setBusy(true);
    reportEuxfelError(null);
    try {
      const payload: Record<string, unknown> = {};
      if (patch.pulseMode !== undefined) payload.pulseMode = patch.pulseMode;
      if (patch.pulsePicker !== undefined) payload.pulsePicker = patch.pulsePicker;
      if (patch.autoDark !== undefined) payload.autoDark = patch.autoDark;
      if (patch.detectorLock !== undefined) payload.detectorLock = patch.detectorLock;
      if (patch.averageRun !== undefined) payload.averageRun = patch.averageRun;
      const res = await runEuxfelAction("euxfel_configure", payload);
      if (!res.ok) reportEuxfelError(res.error ?? "Could not update EuXFEL settings.");
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
  };

  const handleClearCache = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusyLabel("Clearing…");
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await runEuxfelAction("euxfel_clear_cache", {});
      if (!res.ok) reportEuxfelError(res.error ?? "Could not clear EuXFEL cache.");
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
  };

  const commitDarkFrames = () => {
    const currentFrames = state.autoDark?.frames ?? 5;
    const parsed = Number(darkFramesDraft.trim());
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > 100) {
      setDarkFramesDraft(String(currentFrames));
      return;
    }
    if (parsed !== currentFrames) {
      void applyConfig({ autoDark: { frames: parsed } });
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
    if (busyRef.current) return;
    busyRef.current = true;
    if (direction < 0) setAutoLatest(false);
    setBusyLabel(averageRun ? "Averaging…" : "Loading…");
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await runEuxfelAction("euxfel_step_run", { direction });
      if (!res.ok) reportEuxfelError(res.error ?? "Could not switch EuXFEL run.");
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
  };

  const jumpToRun = async (
    runNumber: number,
    dataType?: string,
    strictSource?: boolean,
  ) => {
    if (busyRef.current) return;
    busyRef.current = true;
    if (state.run !== null && runNumber < state.run) setAutoLatest(false);
    setBusyLabel(averageRun ? "Averaging…" : "Loading…");
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await runEuxfelAction("euxfel_open_run", {
        proposal: state.proposal ?? undefined,
        run: runNumber,
        data: dataType ?? state.data,
        source: state.selectedSource || undefined,
        ...(strictSource !== undefined ? { strictSource } : {}),
      });
      if (!res.ok) reportEuxfelError(res.error ?? "Could not switch EuXFEL run.");
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
  };

  const switchDetector = async (dataset: string) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusyLabel(averageRun ? "Averaging…" : "Loading…");
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await runEuxfelAction("select_image_source", { dataset });
      if (!res.ok) reportEuxfelError(res.error ?? "Could not switch detector.");
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
  };

  const jumpToFrame = async (targetFrame: number) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await runEuxfelAction("open_image", { frame: targetFrame });
      if (!res.ok) {
        reportEuxfelError(res.error ?? "Could not switch frame.");
        setFrameDraft(String(latestFrameRef.current + 1));
      } else if (res.unchanged) {
        setFrameDraft(String(latestFrameRef.current + 1));
      }
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
      setFrameDraft(String(latestFrameRef.current + 1));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const commitFrameJump = (allowSameFrame = false) => {
    if (busy || busyRef.current) return;
    const maxFrames = Math.max(1, state.frames);
    const trimmed = frameDraft.trim();
    if (!trimmed || !/^\d+$/.test(trimmed)) {
      setFrameDraft(String(state.frame + 1));
      return;
    }
    const parsed = Number(trimmed);
    const clamped = Math.max(1, Math.min(maxFrames, parsed));
    setFrameDraft(String(clamped));
    if (clamped - 1 !== state.frame || (allowSameFrame && averageRun)) {
      void jumpToFrame(clamped - 1);
    }
  };

  const frameInputWidth = `${Math.max(4, String(Math.max(1, state.frames)).length) + 2}ch`;

  const renderFrameJumpInput = (ariaLabel: string) => (
    <Input
      type="text"
      inputMode="numeric"
      aria-label={ariaLabel}
      className="euxfel-frame-input"
      style={{ width: frameInputWidth }}
      disabled={busy}
      value={frameDraft}
      onChange={(e) => setFrameDraft(e.target.value)}
      onFocus={(e) => {
        selectOnMouseUpRef.current = true;
        e.currentTarget.select();
      }}
      onMouseUp={(e) => {
        if (selectOnMouseUpRef.current) {
          e.preventDefault();
          selectOnMouseUpRef.current = false;
        }
      }}
      onBlur={() => {
        selectOnMouseUpRef.current = false;
        if (skipFrameBlurRef.current) {
          skipFrameBlurRef.current = false;
          return;
        }
        commitFrameJump(false);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          skipFrameBlurRef.current = true;
          e.currentTarget.blur();
          skipFrameBlurRef.current = false;
          commitFrameJump(true);
        } else if (e.key === "Escape") {
          e.preventDefault();
          skipFrameBlurRef.current = true;
          setFrameDraft(String(state.frame + 1));
          e.currentTarget.blur();
          skipFrameBlurRef.current = false;
        }
      }}
    />
  );

  const browseRuns = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await openEuxfelRunBrowser();
      if (!res.ok && res.error) reportEuxfelError(res.error);
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const openLatestRun = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusyLabel(averageRun ? "Averaging…" : "Loading…");
    setBusy(true);
    reportEuxfelError(null);
    try {
      const res = await runEuxfelAction("euxfel_open_latest", {});
      if (!res.ok) reportEuxfelError(res.error ?? "Could not load latest EuXFEL run.");
    } catch (err) {
      reportEuxfelError(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
  };

  const proposalLabel =
    state.proposal != null ? `p${String(state.proposal).padStart(6, "0")}` : state.label;

  return (
    <Portal>
      <div
        ref={barRef}
        className="euxfel-run-bar"
        role="region"
        aria-label="EuXFEL run controls"
      >
        <Button
          type="button"
          className="euxfel-run-browse"
          disabled={busy}
          title="Browse EuXFEL proposals, runs, and detectors"
          onClick={() => void browseRuns()}
        >
          <FolderOpen size={15} />
          <span className="euxfel-run-badge">{proposalLabel}</span>
        </Button>

        {reversedRuns.length > 0 && state.run !== null && state.proposal !== null ? (
          <Select
            aria-label="Select EuXFEL run"
            className="euxfel-run-select"
            disabled={busy}
            value={String(state.run)}
            onChange={(e) => {
              const nextRun = Number(e.target.value);
              if (Number.isInteger(nextRun) && nextRun !== state.run) {
                void jumpToRun(nextRun);
              }
            }}
          >
            {reversedRuns.map((r) => (
              <option key={r.run} value={String(r.run)}>
                {r.name}
              </option>
            ))}
          </Select>
        ) : (
          <span className="euxfel-run-badge">{state.label}</span>
        )}

        <Button
          type="button"
          className="euxfel-run-icon-btn"
          aria-label="Previous EuXFEL run"
          title="Previous EuXFEL run"
          disabled={busy || !state.hasPrevRun}
          onClick={() => void stepRun(-1)}
        >
          <ChevronLeft size={16} />
        </Button>
        <Button
          type="button"
          className="euxfel-run-icon-btn"
          aria-label="Next EuXFEL run"
          title="Next EuXFEL run"
          disabled={busy || !state.hasNextRun}
          onClick={() => void stepRun(1)}
        >
          <ChevronRight size={16} />
        </Button>
        <Button
          type="button"
          className="euxfel-run-icon-btn"
          aria-label="Jump to latest EuXFEL run"
          title="Jump to latest EuXFEL run"
          disabled={busy}
          onClick={() => void openLatestRun()}
        >
          <SkipForward size={15} />
        </Button>
        <Button
          type="button"
          variant={autoLatest ? "primary" : undefined}
          aria-pressed={autoLatest}
          title="Automatically load new runs as they appear in this proposal"
          disabled={busy}
          onClick={() => setAutoLatest((prev) => !prev)}
        >
          {autoLatest ? "Auto: On" : "Auto"}
        </Button>

        {(state.sources?.length ?? 0) > 0 && (
          <>
            <span className="euxfel-run-divider" />
            <Select
              aria-label="EuXFEL detector"
              className="euxfel-run-detector"
              disabled={busy || (state.sources?.length ?? 0) <= 1}
              value={state.selectedSource ?? ""}
              onChange={(e) => {
                if (e.target.value && e.target.value !== state.selectedSource) {
                  void switchDetector(e.target.value);
                }
              }}
            >
              {xrdSources.length > 0 && (
                <optgroup label="XRD Detectors">
                  {xrdSources.map((s) => (
                    <option key={s.dataset} value={s.dataset}>
                      {s.label}
                      {s.calibrated ? " · proc" : ""}
                    </option>
                  ))}
                </optgroup>
              )}
              {otherSources.length > 0 && (
                <optgroup label="Other cameras">
                  {otherSources.map((s) => (
                    <option key={s.dataset} value={s.dataset}>
                      {s.label}
                    </option>
                  ))}
                </optgroup>
              )}
            </Select>
            <Button
              type="button"
              className="euxfel-run-icon-btn"
              variant={detectorLocked ? "primary" : undefined}
              aria-label={
                detectorLocked
                  ? `Detector locked to ${lockedName}`
                  : "Detector unlocked (auto-switch allowed)"
              }
              aria-pressed={detectorLocked}
              title={
                detectorLocked
                  ? `Locked to ${lockedName}: runs without this detector will not auto-switch`
                  : "Unlocked: runs without this detector may auto-switch"
              }
              disabled={busy}
              onClick={() => void applyConfig({ detectorLock: !detectorLocked })}
            >
              {detectorLocked ? <Lock size={15} /> : <Unlock size={15} />}
            </Button>
          </>
        )}

        <span className="euxfel-run-divider" />

        <Button
          type="button"
          variant={state.pulsePicker.enabled ? "primary" : undefined}
          aria-pressed={state.pulsePicker.enabled}
          disabled={busy || state.pulsePickerChannels.length === 0}
          title="Filter frames to pulse-picker (PPU) shot exposures"
          onClick={() =>
            void applyConfig({
              pulsePicker: { enabled: !state.pulsePicker.enabled },
            })
          }
        >
          {state.pulsePicker.enabled ? "Shots" : "All trains"}
        </Button>

        {state.shotIndex !== null && state.totalShots > 1 ? (
          <span
            className={`euxfel-shot-stepper${averageRun ? " euxfel-shot-stepper-inactive" : ""}`}
            role="group"
            aria-label="Shot navigation"
          >
            <Button
              type="button"
              className="euxfel-run-icon-btn"
              aria-label="Previous shot"
              title="Previous shot"
              disabled={busy || state.prevShotFrame == null}
              onClick={() =>
                state.prevShotFrame != null && void jumpToFrame(state.prevShotFrame)
              }
            >
              <ChevronLeft size={16} />
            </Button>
            {state.frames === state.totalShots && state.shotIndex === state.frame + 1 ? (
              <span
                className="euxfel-frame-jump"
                title={`Shot ${state.shotIndex} of ${state.totalShots} — enter number to jump`}
              >
                <span className="euxfel-frame-prefix">Shot</span>
                {renderFrameJumpInput("Jump to shot number")}
                <span className="euxfel-frame-total">/{state.totalShots}</span>
              </span>
            ) : (
              <>
                <span
                  className="euxfel-shot-stepper-label"
                  title={`Shot ${state.shotIndex} of ${state.totalShots} (frame ${state.frame + 1}/${state.frames})`}
                >
                  Shot {state.shotIndex}/{state.totalShots}
                </span>
                {state.frames > 1 && (
                  <span
                    className="euxfel-frame-jump"
                    title={`Frame ${state.frame + 1} of ${state.frames} — enter number to jump`}
                  >
                    {renderFrameJumpInput("Jump to frame number")}
                    <span className="euxfel-frame-total">/{state.frames}</span>
                  </span>
                )}
              </>
            )}
            <Button
              type="button"
              className="euxfel-run-icon-btn"
              aria-label="Next shot"
              title="Next shot"
              disabled={busy || state.nextShotFrame == null}
              onClick={() =>
                state.nextShotFrame != null && void jumpToFrame(state.nextShotFrame)
              }
            >
              <ChevronRight size={16} />
            </Button>
          </span>
        ) : state.frames > 1 ? (
          <span
            className={`euxfel-shot-stepper${averageRun ? " euxfel-shot-stepper-inactive" : ""}`}
            role="group"
            aria-label="Frame navigation"
          >
            <Button
              type="button"
              className="euxfel-run-icon-btn"
              aria-label="Previous frame"
              title="Previous frame"
              disabled={busy || state.frame <= 0}
              onClick={() => void jumpToFrame(state.frame - 1)}
            >
              <ChevronLeft size={16} />
            </Button>
            <span
              className="euxfel-frame-jump"
              title={`Image ${state.frame + 1} of ${state.frames} — enter number to jump`}
            >
              {renderFrameJumpInput("Jump to image number")}
              <span className="euxfel-frame-total">/{state.frames}</span>
            </span>
            <Button
              type="button"
              className="euxfel-run-icon-btn"
              aria-label="Next frame"
              title="Next frame"
              disabled={busy || state.frame + 1 >= state.frames}
              onClick={() => void jumpToFrame(state.frame + 1)}
            >
              <ChevronRight size={16} />
            </Button>
          </span>
        ) : null}

        <Button
          type="button"
          variant={averageRun ? "primary" : undefined}
          aria-pressed={averageRun}
          disabled={busy}
          title={
            averageRun
              ? `Showing average of ${averageFrames} ${shotsFiltered ? "shot " : ""}${averageFrames === 1 ? "frame" : "frames"} in this run (click to return to single frame)`
              : shotsFiltered
                ? "Average all shot frames in this run"
                : "Average all frames in this run"
          }
          onClick={() =>
            void applyConfig({
              averageRun: !averageRun,
            })
          }
        >
          {averageRun ? "Average: On" : "Average"}
        </Button>

        <Button
          type="button"
          variant={state.autoDark?.enabled ? "primary" : undefined}
          aria-pressed={Boolean(state.autoDark?.enabled)}
          disabled={busy}
          title={
            state.autoDark?.enabled && state.autoDark.usedFrames
              ? `Subtracting average of ${state.autoDark.usedFrames} ${state.autoDark.basis || "pre-shot"} frames`
              : "Subtract average of pre-shot dark frames"
          }
          onClick={() =>
            void applyConfig({
              autoDark: { enabled: !state.autoDark?.enabled },
            })
          }
        >
          {state.autoDark?.enabled ? "Dark: On" : "Dark"}
        </Button>

        <Button
          ref={settingsBtnRef}
          type="button"
          className="euxfel-run-icon-btn"
          variant={settingsOpen ? "primary" : undefined}
          aria-label="EuXFEL run settings"
          aria-expanded={settingsOpen}
          title="EuXFEL settings (data source, PPU channel/offset/window, dark frames)"
          onClick={() => setSettingsOpen((prev) => !prev)}
        >
          <SlidersHorizontal size={15} />
        </Button>

        <span className="euxfel-run-meta">
          {averageRun ? (
            <>
              {shotsFiltered
                ? sumMultipulse
                  ? averageTrains === averageShots
                    ? `Avg ${averageShots} ${averageShots === 1 ? "shot" : "shots"} (sum)`
                    : `Avg ${averageTrains} ${averageTrains === 1 ? "train" : "trains"} (${averageShots} ${averageShots === 1 ? "shot" : "shots"}, sum)`
                  : averageFrames === averageShots
                    ? `Avg ${averageShots} ${averageShots === 1 ? "shot" : "shots"}`
                    : `Avg ${averageFrames} ${averageFrames === 1 ? "frame" : "frames"} (${averageShots} ${averageShots === 1 ? "shot" : "shots"})`
                : sumMultipulse
                  ? `Avg ${averageTrains} ${averageTrains === 1 ? "train" : "trains"} (sum)`
                  : `Avg ${averageFrames} ${averageFrames === 1 ? "frame" : "frames"}`}
              {state.pulsePicker.enabled && state.pulsePickerNoShots ? (
                <span
                  className="euxfel-shot-check-badge"
                  title="No PPU shot transitions in this run (likely a dark/pedestal run); averaging all frames"
                >
                  {" · No PPU shots"}
                </span>
              ) : null}
            </>
          ) : (
            <>
              {state.trainId != null ? `Train ${state.trainId}` : null}
              {state.pulsesInTrain > 1 && state.pulseIndex !== null
                ? `${state.trainId != null ? " · " : ""}Pulse ${state.pulseIndex}/${state.pulsesInTrain}`
                : ""}
              {state.pulsePicker.enabled && state.pulsePickerNoShots ? (
                <span
                  className="euxfel-shot-check-badge"
                  title="No PPU shot transitions in this run (likely a dark/pedestal run); showing all frames"
                >
                  {" · No PPU shots"}
                </span>
              ) : state.pulsePicker.enabled && state.shotCheck ? (
                <span
                  className="euxfel-shot-check-badge"
                  title={
                    state.shotCheck.verified
                      ? `Shot verified against pre-shot dark (${state.shotCheck.snr ?? 0}× noise, train shift ${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}${state.shotCheck.spanFrames && state.shotCheck.spanFrames > 1 ? `, ${state.shotCheck.spanFrames} exposed frames` : ""})`
                      : state.shotCheck.inferred
                        ? `Timing inferred from earlier verified shot in this run (train shift ${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}${state.shotCheck.spanFrames && state.shotCheck.spanFrames > 1 ? `, ${state.shotCheck.spanFrames} exposed frames` : ""})`
                        : `No detector signal above dark noise at this PPU transition${state.shotCheck.snr != null ? ` (${state.shotCheck.snr}× noise)` : ""}`
                  }
                >
                  {state.shotCheck.verified
                    ? ` · ✓ dt${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}`
                    : state.shotCheck.inferred
                      ? ` · ~dt${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}`
                      : " · ⚠ dark"}
                </span>
              ) : null}
            </>
          )}
        </span>

        {busy && (
          <span className="euxfel-run-meta" role="status" aria-live="polite">
            {busyLabel}
          </span>
        )}

        {pendingRun !== null && !busy && (
          <span className="euxfel-run-meta">
            Waiting for r{String(pendingRun).padStart(4, "0")}…
          </span>
        )}
      </div>

      {settingsOpen && popoverPos && (
        <Popover
          ref={popoverRef}
          className="euxfel-settings-popover"
          role="dialog"
          aria-label="EuXFEL settings"
          style={{ top: `${popoverPos.top}px`, left: `${popoverPos.left}px` }}
        >
          {state.proposal !== null && state.run !== null && (
            <div className="euxfel-settings-row">
              <label htmlFor="euxfel-set-data">Data</label>
              <Select
                id="euxfel-set-data"
                disabled={busy}
                value={state.data}
                onChange={(e) => {
                  const nextData = e.target.value;
                  if (nextData !== state.data && state.run !== null) {
                    void jumpToRun(state.run, nextData, false);
                  }
                }}
              >
                <option value="all">all (proc + raw)</option>
                <option value="proc">proc only</option>
                <option value="raw">raw only</option>
              </Select>
            </div>
          )}

          <div className="euxfel-settings-row">
            <label id="euxfel-det-lock-label">Detector lock</label>
            <Button
              type="button"
              variant={detectorLocked ? "primary" : undefined}
              aria-labelledby="euxfel-det-lock-label"
              aria-pressed={detectorLocked}
              disabled={busy}
              onClick={() => void applyConfig({ detectorLock: !detectorLocked })}
            >
              {detectorLocked ? `Locked (${lockedName})` : "Unlocked"}
            </Button>
          </div>

          {state.pulsePickerChannels.length > 0 && (
            <>
              <div className="euxfel-settings-divider" />
              <div className="euxfel-settings-heading">Pulse Picker (PPU)</div>
              <div className="euxfel-settings-row">
                <label htmlFor="euxfel-pp-channel">Channel</label>
                <Select
                  id="euxfel-pp-channel"
                  className="euxfel-settings-channel"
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
              </div>
              <div className="euxfel-settings-row">
                <label htmlFor="euxfel-pp-offset">Offset / ±</label>
                <div className="euxfel-settings-inline">
                  <Input
                    id="euxfel-pp-offset"
                    type="text"
                    inputMode="numeric"
                    aria-label="Pulse picker train offset"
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
                  <span className="euxfel-run-meta">±</span>
                  <Input
                    id="euxfel-pp-window"
                    type="text"
                    inputMode="numeric"
                    aria-label="Pulse picker train window"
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
                </div>
              </div>
              <div className="euxfel-settings-row">
                <label id="euxfel-shot-check-label">Shot check</label>
                <Button
                  type="button"
                  variant={state.pulsePicker.check !== false ? "primary" : undefined}
                  aria-labelledby="euxfel-shot-check-label"
                  aria-pressed={state.pulsePicker.check !== false}
                  disabled={busy}
                  title="Verify detector signal vs pre-shot dark, snap +1/+2 lag, skip closing edges, and include open-shutter frames"
                  onClick={() =>
                    void applyConfig({
                      pulsePicker: { check: state.pulsePicker.check === false },
                    })
                  }
                >
                  {state.pulsePicker.check !== false ? "On" : "Off"}
                </Button>
              </div>
            </>
          )}

          <div className="euxfel-settings-divider" />
          <div className="euxfel-settings-heading">Auto Dark</div>
          <div className="euxfel-settings-row">
            <label htmlFor="euxfel-dark-frames">Avg frames</label>
            <div className="euxfel-settings-inline">
              <Input
                id="euxfel-dark-frames"
                type="text"
                inputMode="numeric"
                className="euxfel-run-num"
                aria-label="Number of pre-shot dark frames to average"
                disabled={busy}
                value={darkFramesDraft}
                onChange={(e) => setDarkFramesDraft(e.target.value)}
                onBlur={commitDarkFrames}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    commitDarkFrames();
                  }
                }}
              />
              {state.autoDark?.usedFrames ? (
                <span className="euxfel-run-meta">
                  ({state.autoDark.basis === "pre-shot" ? "pre-shot" : "first"})
                </span>
              ) : null}
            </div>
          </div>

          {state.pulsesInTrain > 1 && (
            <>
              <div className="euxfel-settings-divider" />
              <div className="euxfel-settings-row">
                <label htmlFor="euxfel-pulse-mode">Pulses</label>
                <Select
                  id="euxfel-pulse-mode"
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
              </div>
            </>
          )}

          {state.cache && (
            <>
              <div className="euxfel-settings-divider" />
              <div className="euxfel-settings-heading">Run Cache</div>
              <div className="euxfel-settings-row">
                <span
                  className="euxfel-run-meta euxfel-cache-stats"
                  title={
                    `In-memory LRU: ${state.cache.cachedRuns}/${state.cache.maxRuns} runs, ` +
                    `${state.cache.memoryMb}/${state.cache.maxMemoryMb} MB RAM` +
                    ((state.cache.maxDiskMb ?? 0) > 0 && state.cache.diskKind
                      ? `, ${state.cache.diskMb ?? 0}/${state.cache.maxDiskMb} MB ` +
                        (state.cache.diskKind === "shm" ? "/dev/shm" : "disk")
                      : ", disk cache off")
                  }
                >
                  {state.cache.cachedRuns}/{state.cache.maxRuns} runs ·{" "}
                  {state.cache.memoryMb} MB
                  {(state.cache.diskMb ?? 0) > 0 && state.cache.diskKind
                    ? ` (+${state.cache.diskMb} MB ${state.cache.diskKind === "shm" ? "shm" : "disk"})`
                    : ""}
                </span>
                <Button
                  type="button"
                  variant="quiet"
                  className="euxfel-cache-clear-btn"
                  aria-label="Clear EuXFEL run cache"
                  disabled={busy}
                  title="Release cached runs, metadata, darks, averages, and rolling disk cache entries"
                  onClick={() => void handleClearCache()}
                >
                  {busy && busyLabel === "Clearing…" ? "Clearing…" : "Clear"}
                </Button>
              </div>
            </>
          )}
        </Popover>
      )}
    </Portal>
  );
}
