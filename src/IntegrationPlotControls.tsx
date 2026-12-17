import { DockWindowIcon } from "./WindowIcons";
import {
  GlassureActionIcon,
  PatternBackgroundIcon,
} from "./DiffractionActionIcons";
import { Button, Input, Popover, Portal } from "./ui";
import { scientificValue } from "./ScientificNumberInput";
import { geometrySourceLabel } from "./GeometryProvenance";
import { PatternFreshness } from "./PatternFreshness";
import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { decodeRaster } from "./rasterTransfer";
import {
  Check,
  ChevronDown,
  ExternalLink,
  FolderOpen,
  Image as ImageIcon,
  Layers,
  Save,
} from "lucide-react";
import type { Cake, State, Unit } from "./types";
import type { IntegrationRun } from "./integration";
import type { BackgroundSettings } from "./useLiveBackground";
import { hasActiveGlassureBackground } from "./glassureBridge";
import {
  canSendPatternToGlassure,
  type GlassureBridgeController,
} from "./useGlassureBridge";

export function PlotToggle({
  label,
  title,
  pressed,
  disabled,
  onClick,
  children,
}: {
  label: string;
  title: string;
  pressed: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <Button
      className="plot-tool-button"
      type="button"
      aria-label={label}
      title={title}
      aria-pressed={pressed}
      disabled={disabled}
      onClick={() => onClick()}
    >
      {children}
    </Button>
  );
}

export function IntegrationImageControls({
  value,
  onChange,
  state,
  ready,
  run,
  showPhases,
  onShowPhases,
  corrected,
  onCorrected,
  roi,
  onRoi,
  cakeShift,
  onCakeShift,
  fullCake,
  onSaveImage,
  profile,
  onProfile,
  onUndock,
  detached = false,
}: {
  value: string;
  onChange: (value: string) => void;
  state: State | null;
  ready: boolean;
  run: IntegrationRun;
  showPhases: boolean;
  onShowPhases: () => void;
  corrected: boolean;
  onCorrected: () => void;
  roi: boolean;
  onRoi: () => void;
  cakeShift: number;
  onCakeShift: (shift: number) => void;
  fullCake: boolean;
  onSaveImage: () => void;
  profile: boolean;
  onProfile: () => void;
  onUndock?: () => void;
  detached?: boolean;
}) {
  return (
    <div
      className="integration-image-tools"
      role="group"
      aria-label="Integration image controls"
    >
      <div className="image-toolbar-group image-toolbar-primary">
        <Button
          className="plot-tool-button icon-button"
          type="button"
          aria-label="Save image"
          title={
            value === "cake"
              ? "Save cake image or data"
              : "Save detector image or data"
          }
          disabled={
            !ready ||
            !state?.hasImage ||
            (value === "cake" && !state?.calibrated)
          }
          onClick={() => onSaveImage()}
        >
          <Save size={15} />
        </Button>
        <PlotToggle
          label="Image region of interest"
          title="Restrict integration to a detector region; drag inside to move it or drag an edge or corner to resize"
          pressed={roi}
          disabled={!ready || !state?.hasImage || value === "cake"}
          onClick={onRoi}
        >
          ROI
        </PlotToggle>
        <div
          className="integration-image-mode"
          role="group"
          aria-label="Integration display"
        >
          <Button
            className="plot-tool-button integration-display-switch"
            type="button"
            title={value === "image" ? "Show cake" : "Show image"}
            onClick={() => onChange(value === "image" ? "cake" : "image")}
          >
            {value === "image" ? "Cake" : "Image"}
          </Button>
        </div>
        {value === "cake" && (
          <PlotToggle
            label="Azimuthal profile"
            title="Show intensity versus azimuth at the linked radial position"
            pressed={profile}
            disabled={!ready || !state?.calibrated || !state?.hasImage}
            onClick={onProfile}
          >
            Profile
          </PlotToggle>
        )}
        <label
          className="integration-cake-shift"
          data-visible={value === "cake"}
          aria-hidden={value !== "cake"}
          title="Roll the full cake in azimuth without reintegrating"
        >
          <span className="plot-tool-divider" aria-hidden="true" />
          χ
          <Input
            aria-label="Cake azimuth shift"
            type="range"
            min={-180}
            max={180}
            value={cakeShift}
            disabled={value !== "cake" || !fullCake}
            onChange={(e) => onCakeShift(Number(e.target.value))}
          />
          <span>{cakeShift}°</span>
        </label>
      </div>
      <div className="image-toolbar-group image-toolbar-display">
        <label
          className="check-row"
          title="Use the detector mask for integration and show it on the image"
        >
          <Input
            aria-label="Apply detector mask"
            type="checkbox"
            checked={!!state?.useMask}
            disabled={!ready || !state?.hasImage}
            onChange={(event) =>
              void run("settings", { use_mask: event.target.checked })
            }
          />
          Mask
        </label>
        <label
          className="check-row"
          title="Show masked pixels through a transparent mask"
        >
          <Input
            aria-label="Integration transparent mask"
            type="checkbox"
            checked={!!state?.transparentMask}
            disabled={!ready || !state?.hasImage}
            onChange={(event) =>
              void run("settings", { transparent_mask: event.target.checked })
            }
          />
          Transparent
        </label>
        <span className="plot-tool-divider" aria-hidden="true" />
        {state?.integration.imageBackground.filename &&
          (state.integration.imageBackground.enabled ?? true) && (
            <PlotToggle
              label="Show corrected image"
              title="Display the background-subtracted and corrected detector image"
              pressed={corrected}
              disabled={!state?.hasImage || value === "cake"}
              onClick={onCorrected}
            >
              bkg
            </PlotToggle>
          )}
        <PlotToggle
          label="Show image phases"
          title="Show phase reference lines on the image or cake"
          pressed={showPhases}
          disabled={!state?.integration.phases.length}
          onClick={onShowPhases}
        >
          Phases
        </PlotToggle>

        {onUndock && (
          <Button
            className="plot-tool-button icon-button image-window-toggle"
            aria-label={
              detached ? "Dock detector image" : "Undock detector image"
            }
            title={
              detached
                ? "Return the image to the main window"
                : "Undock image and its controls"
            }
            onClick={() => onUndock()}
            disabled={!detached && !state?.hasImage}
          >
            {detached ? (
              <DockWindowIcon size={16} />
            ) : (
              <ExternalLink size={16} />
            )}
          </Button>
        )}
      </div>
    </div>
  );
}

export function IntegrationPatternActions({
  state,
  patternUnit,
  ready,
  integrating = false,
  run,
  onSaveFigure,
  glassure,
}: {
  state: State | null;
  patternUnit?: Unit | null;
  ready: boolean;
  integrating?: boolean;
  run: IntegrationRun;
  onSaveFigure: () => void;
  glassure?: GlassureBridgeController;
}) {
  const hasPattern = !!state?.integration.patternName;
  const hasPlottableCurve =
    hasPattern ||
    !!state?.integration.overlays.some((overlay) => overlay.visible);
  const canSendGlassure = canSendPatternToGlassure(
    state,
    hasPattern,
    patternUnit,
  );
  const hasActiveBackground = hasActiveGlassureBackground(state);

  const [glassureMenuOpen, setGlassureMenuOpen] = useState(false);
  const glassureMenuId = useId();
  const glassureTriggerRef = useRef<HTMLButtonElement>(null);
  const glassureMenuRef = useRef<HTMLDivElement>(null);
  const [menuPosition, setMenuPosition] = useState<{
    left: number;
    top: number;
  }>({
    left: 8,
    top: 8,
  });

  const closeGlassureMenu = () => {
    setGlassureMenuOpen(false);
  };

  useLayoutEffect(() => {
    if (!glassureMenuOpen) return;
    const anchor = glassureTriggerRef.current;
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const width = glassureMenuRef.current?.offsetWidth || 280;
    const height = glassureMenuRef.current?.offsetHeight || 200;
    const left = Math.max(
      8,
      Math.min(rect.right - width, window.innerWidth - width - 8),
    );
    const top = Math.max(
      8,
      rect.bottom + 4 + height <= window.innerHeight - 8
        ? rect.bottom + 4
        : rect.top - height - 4,
    );
    setMenuPosition({ left, top });
  }, [glassureMenuOpen]);

  useEffect(() => {
    if ((!ready || !glassure?.available) && glassureMenuOpen) {
      setGlassureMenuOpen(false);
    }
  }, [ready, glassure?.available, glassureMenuOpen]);

  useEffect(() => {
    if (!glassureMenuOpen) return;
    const first = glassureMenuRef.current?.querySelector<HTMLButtonElement>(
      "button:not(:disabled)",
    );
    first?.focus();
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (
        target &&
        !glassureMenuRef.current?.contains(target) &&
        !glassureTriggerRef.current?.contains(target)
      ) {
        setGlassureMenuOpen(false);
      }
    };
    const onFocusOut = () => {
      requestAnimationFrame(() => {
        const active = document.activeElement;
        if (
          !active ||
          (!glassureMenuRef.current?.contains(active) &&
            !glassureTriggerRef.current?.contains(active))
        ) {
          setGlassureMenuOpen(false);
        }
      });
    };
    const onResize = () => {
      setGlassureMenuOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setGlassureMenuOpen(false);
        glassureTriggerRef.current?.focus();
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("focusin", onFocusOut);
    window.addEventListener("resize", onResize);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("focusin", onFocusOut);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [glassureMenuOpen]);

  const source = state?.calibrated
    ? geometrySourceLabel(state.calibration.geometrySource)
    : "No calibration";
  const calibrationName = state?.calibrated
    ? state.calibrationName && state.calibrationName !== "current"
      ? state.calibrationName.split(/[\\/]/).at(-1)
      : source
    : "Load calibration…";
  const canUseCurrentPattern = Boolean(state) && !integrating;
  return (
    <div
      className="integration-pattern-actions plot-toolbar"
      role="group"
      aria-label="Pattern actions"
    >
      <Button
        aria-label="Save pattern"
        title="Save pattern data"
        disabled={!canUseCurrentPattern || !hasPattern}
        onClick={() =>
          void run("integration_save_pattern", { subtract_background: true })
        }
      >
        <Save size={15} />
      </Button>
      <Button
        aria-label="Export pattern figure"
        title="Edit and export pattern figure"
        disabled={!canUseCurrentPattern || !hasPlottableCurve}
        onClick={onSaveFigure}
      >
        <ImageIcon size={15} />
      </Button>
      <Button
        aria-label="As Overlay"
        title="Capture displayed pattern as an overlay"
        disabled={!canUseCurrentPattern || !hasPattern}
        onClick={() =>
          void run("integration_overlay", { operation: "capture" })
        }
      >
        <Layers size={15} aria-hidden="true" />
        <span className="plot-toolbar-label">As Overlay</span>
      </Button>
      <Button
        aria-label="As Bkg"
        title="Capture displayed pattern as background"
        disabled={!canUseCurrentPattern || !hasPattern}
        onClick={() =>
          void run("integration_overlay", { operation: "capture_background" })
        }
      >
        <PatternBackgroundIcon size={15} aria-hidden="true" />
      </Button>
      {glassure?.available && (
        <div
          className="glassure-actions-group"
          role="group"
          aria-label="Glassure export"
        >
          <Button
            type="button"
            className={`plot-tool-button glassure-send-button ${glassure.autoSync ? "glassure-live-active" : ""}`}
            aria-label="Send to Glassure"
            title={
              canSendGlassure
                ? glassure.autoSync
                  ? "Send active sample pattern to Glassure (Auto-sync active)"
                  : "Send active sample pattern to Glassure"
                : "Integrate a calibrated image or load a pattern to send to Glassure"
            }
            disabled={
              !canUseCurrentPattern || !canSendGlassure || glassure.sending
            }
            onClick={() => {
              closeGlassureMenu();
              glassure.sendSample();
            }}
          >
            <GlassureActionIcon size={15} aria-hidden="true" />
            <span className="plot-toolbar-label">
              {glassure.autoSync ? "Glassure · Live" : "Glassure"}
            </span>
          </Button>
          <Button
            ref={glassureTriggerRef}
            type="button"
            className={`plot-tool-button glassure-menu-trigger ${glassure.autoSync ? "glassure-live-active" : ""}`}
            aria-label="Glassure options"
            title="Glassure export and auto-sync options"
            aria-haspopup="dialog"
            aria-expanded={glassureMenuOpen}
            aria-controls={glassureMenuOpen ? glassureMenuId : undefined}
            disabled={
              !canUseCurrentPattern ||
              (!canSendGlassure && !glassure.supportsAutoSync)
            }
            onClick={() => setGlassureMenuOpen((open) => !open)}
          >
            <ChevronDown size={13} aria-hidden="true" />
          </Button>
        </div>
      )}
      {glassureMenuOpen && glassure?.available && (
        <Portal>
          <Popover
            id={glassureMenuId}
            ref={glassureMenuRef}
            role="dialog"
            aria-label="Glassure actions"
            className="glassure-bridge-menu"
            style={menuPosition}
            onKeyDown={(event) => {
              const buttons = [
                ...event.currentTarget.querySelectorAll<HTMLButtonElement>(
                  "button:not(:disabled)",
                ),
              ];
              const index = buttons.indexOf(event.target as HTMLButtonElement);
              if (index < 0) return;
              const next =
                event.key === "ArrowDown"
                  ? (index + 1) % buttons.length
                  : event.key === "ArrowUp"
                    ? (index + buttons.length - 1) % buttons.length
                    : event.key === "Home"
                      ? 0
                      : event.key === "End"
                        ? buttons.length - 1
                        : null;
              if (next !== null) {
                event.preventDefault();
                buttons[next]?.focus();
              }
            }}
          >
            <Button
              type="button"
              disabled={
                !canUseCurrentPattern || !canSendGlassure || glassure.sending
              }
              onClick={() => {
                closeGlassureMenu();
                glassureTriggerRef.current?.focus();
                glassure.sendSample();
              }}
            >
              Send to Glassure (Sample)
            </Button>
            <Button
              type="button"
              disabled={
                !canUseCurrentPattern || !canSendGlassure || glassure.sending
              }
              onClick={() => {
                closeGlassureMenu();
                glassureTriggerRef.current?.focus();
                glassure.sendBackground();
              }}
            >
              Send as Background
            </Button>
            <Button
              type="button"
              disabled={
                !canUseCurrentPattern ||
                !canSendGlassure ||
                !hasActiveBackground ||
                glassure.sending
              }
              onClick={() => {
                closeGlassureMenu();
                glassureTriggerRef.current?.focus();
                glassure.sendSampleAndBackground();
              }}
            >
              Send Sample + Background (Unsubtracted)
            </Button>
            {glassure.supportsAutoSync && (
              <>
                <Button
                  type="button"
                  aria-pressed={glassure.autoSync}
                  disabled={!ready}
                  onClick={() => {
                    glassure.toggleAutoSync();
                  }}
                >
                  <span>Auto-sync to Glassure</span>
                  {glassure.autoSync && <Check size={14} aria-hidden="true" />}
                </Button>
                <Button
                  type="button"
                  aria-pressed={glassure.settings.includeBackgroundInSync}
                  onClick={() => {
                    glassure.updateSettings({
                      includeBackgroundInSync:
                        !glassure.settings.includeBackgroundInSync,
                    });
                  }}
                >
                  <span>Include background in Auto-sync</span>
                  {glassure.settings.includeBackgroundInSync && (
                    <Check size={14} aria-hidden="true" />
                  )}
                </Button>
              </>
            )}
          </Popover>
        </Portal>
      )}
      <PatternFreshness
        state={state}
        ready={ready}
        integrating={integrating}
        onRetry={() => void run("integrate")}
      />
      <Button
        className="integration-calibration-button"
        aria-label={
          state?.calibrated
            ? `Load calibration… (${calibrationName})`
            : "Load calibration…"
        }
        disabled={!ready}
        title={`Load a PONI calibration\n${source}${state?.calibrated ? ` · ${state.calibrationName ?? "current"}\nλ ${scientificValue(state.geometry.wavelength * 1e10)} Å` : ""}`}
        onClick={() => void run("open_calibration")}
      >
        <FolderOpen size={15} aria-hidden="true" />
        <span className="integration-calibration-name">{calibrationName}</span>
      </Button>
    </div>
  );
}

export function IntegrationPatternTools({
  state,
  ready,
  run,
  log,
  sqrt,
  onScale,
  inspect,
  onInspect,
  antialias,
  onAntialias,
  autoRange,
  onAutoRange,
  background,
  onBackgroundChange,
}: {
  state: State | null;
  ready: boolean;
  run: IntegrationRun;
  log: boolean;
  sqrt: boolean;
  onScale: (scale: "linear" | "log" | "sqrt") => void;
  inspect: boolean;
  onInspect: () => void;
  antialias: boolean;
  onAntialias: () => void;
  autoRange: boolean;
  onAutoRange: () => void;
  background: BackgroundSettings;
  onBackgroundChange: (patch: Partial<BackgroundSettings>) => void;
}) {
  const bkg = background;
  return (
    <div
      className="integration-pattern-tools"
      role="group"
      aria-label="Pattern display controls"
    >
      <div
        className="plot-tool-group"
        role="group"
        aria-label="Pattern radial unit"
      >
        {(
          [
            ["2th_deg", "2θ", "Two theta (degrees)"],
            ["q_A^-1", "Q", "Scattering vector (Å⁻¹)"],
            ["d_A", "d", "d spacing (Å)"],
          ] as [Unit, string, string][]
        ).map(([unit, label, title]) => (
          <PlotToggle
            key={unit}
            label={`Pattern unit ${label}`}
            title={title}
            pressed={state?.unit === unit}
            disabled={!ready}
            onClick={() => void run("integration_settings", { unit })}
          >
            {label}
          </PlotToggle>
        ))}
      </div>
      <div
        className="plot-tool-group"
        role="group"
        aria-label="Pattern intensity scale"
      >
        <PlotToggle
          label="Logarithmic pattern intensity"
          title="Logarithmic intensity scale"
          pressed={log}
          onClick={() => onScale(log ? "linear" : "log")}
        >
          Log
        </PlotToggle>
        <PlotToggle
          label="Square root pattern intensity"
          title="Square-root intensity scale"
          pressed={sqrt}
          onClick={() => onScale(sqrt ? "linear" : "sqrt")}
        >
          √
        </PlotToggle>
      </div>
      <div className="plot-tool-group">
        <PlotToggle
          label="Subtract pattern background"
          title="Subtract the fitted automatic pattern background"
          pressed={!!bkg?.enabled}
          disabled={!ready || !state?.integration.patternName}
          onClick={() => onBackgroundChange({ enabled: !bkg.enabled })}
        >
          bg
        </PlotToggle>
        <PlotToggle
          label="Inspect pattern background"
          title="Show the original pattern and fitted background; drag either range edge to refit live"
          pressed={inspect && !!bkg?.enabled}
          disabled={!bkg?.enabled}
          onClick={onInspect}
        >
          I
        </PlotToggle>
      </div>
      <div className="plot-tool-group">
        <PlotToggle
          label="Antialias pattern"
          title="Antialiased line drawing"
          pressed={antialias}
          onClick={onAntialias}
        >
          AA
        </PlotToggle>
      </div>
      <PlotToggle
        label="Pattern auto range"
        title="Automatically rescale axes when the pattern changes"
        pressed={autoRange}
        onClick={onAutoRange}
      >
        A
      </PlotToggle>
    </div>
  );
}

/** Display-only azimuth roll; never resample detector or scientific arrays. */
export function useShiftedCake(
  cake: Cake | null,
  degrees: number,
): Cake | null {
  return useMemo(() => {
    if (!cake || !degrees) return cake;
    const period =
      ((cake.azimuthRange[1] - cake.azimuthRange[0]) * cake.height) /
      Math.max(1, cake.height - 1);
    if (period < 359) return cake;
    const input = decodeRaster(cake);
    const shift = Math.round((degrees / period) * cake.height);
    const output = new Float32Array(input.length);
    for (let row = 0; row < cake.height; row++) {
      const source = (row - shift + cake.height) % cake.height;
      output.set(
        input.subarray(source * cake.width, (source + 1) * cake.width),
        row * cake.width,
      );
    }
    const offset = (shift / cake.height) * period;
    return {
      ...cake,
      data: output.buffer,
      bufferId: undefined,
      azimuthRange: [
        cake.azimuthRange[0] - offset,
        cake.azimuthRange[1] - offset,
      ],
    };
  }, [cake, degrees]);
}
