import {
  processingProgressText,
  type ProcessingProgress,
} from "./processingProgress.ts";

export type PlotLoadingVariant = "empty" | "bar";

export interface PlotLoadingIndicator {
  kind: "project" | "image" | "integrating" | "cake";
  variant: PlotLoadingVariant;
  label: string;
  detail?: string;
  immediate?: boolean;
}

export interface PlotLoadingState {
  workspace: PlotLoadingIndicator | null;
  detector: PlotLoadingIndicator | null;
  cake: PlotLoadingIndicator | null;
  pattern: PlotLoadingIndicator | null;
  patternUpdating: boolean;
}

export interface PlotLoadingInputs {
  activeCommand: string | null;
  busy: string;
  progress?: ProcessingProgress;
  startupProject?: string | null;
  integrationDirty: boolean;
  integrationPaused?: boolean;
  hasImage: boolean;
  calibrated: boolean;
  hasError: boolean;
  mode: string;
  requestedCake: boolean;
  hasCake: boolean;
  transfer?: { active: boolean; received: number; total: number } | null;
}

const PATTERN_UPDATING_COMMANDS = new Set([
  "integrate",
  "calibrate",
  "open_calibration",
  "open_image",
  "select_image_source",
  "step_image",
  "next_image",
  "euxfel_load",
  "euxfel_open_run",
  "euxfel_step_run",
  "euxfel_configure",
  "euxfel_open_latest",
  "integration_settings",
  "integration_roi",
  "integration_image_background",
  "integration_flat_field",
  "integration_transfer",
  "integration_correction",
  "integration_mask_plugin",
  "integration_transform",
  "integration_factor",
  "integration_pattern_background",
  "configuration",
  "configuration_select",
  "select_configuration",
  "configuration_navigation",
  "combination_settings",
  "combination_match_factors",
  "undo_calibration",
  "redo_calibration",
  "apply_geometry",
]);

const DETECTOR_IMAGE_COMMANDS = new Set([
  "open_image",
  "select_image_source",
  "step_image",
  "next_image",
  "euxfel_load",
  "euxfel_open_run",
  "euxfel_step_run",
  "euxfel_configure",
  "euxfel_open_latest",
  "integration_image_background",
  "integration_flat_field",
  "integration_transfer",
  "integration_correction",
  "integration_transform",
  "configuration",
  "configuration_select",
  "select_configuration",
  "configuration_navigation",
]);

const CALIBRATION_OR_CONFIG_COMMANDS = new Set([
  "calibrate",
  "open_calibration",
  "configuration",
  "configuration_select",
  "select_configuration",
  "configuration_navigation",
]);

function stripEllipsis(text: string): string {
  return text.replace(/\s*(?:\u2026|\.{3})/g, "").trim();
}

function progressDetail(
  progress: ProcessingProgress | undefined,
  label: string,
): string | undefined {
  if (!progress?.running) return undefined;
  const text = stripEllipsis(processingProgressText(progress, label));
  return !text || text === label ? undefined : text;
}

function isProjectLoading({
  activeCommand,
  busy,
  startupProject,
}: Pick<
  PlotLoadingInputs,
  "activeCommand" | "busy" | "startupProject"
>): boolean {
  if (activeCommand === "open_project") return true;
  if (
    Boolean(startupProject) &&
    Boolean(busy) &&
    (!activeCommand || activeCommand === "state")
  ) {
    return true;
  }
  return (
    busy.startsWith("Restoring") ||
    busy.startsWith("Opening project") ||
    busy.startsWith("Opening requested project")
  );
}

export function resolvePlotLoading(
  inputs: PlotLoadingInputs,
): PlotLoadingState {
  const {
    activeCommand,
    busy,
    progress,
    integrationDirty,
    hasImage,
    calibrated,
    hasError,
    mode,
    requestedCake,
    hasCake,
    transfer,
  } = inputs;

  if (isProjectLoading(inputs)) {
    const label = stripEllipsis(busy || "Opening project");
    const detail = progressDetail(progress, label);
    const emptyIndicator: PlotLoadingIndicator = {
      kind: "project",
      variant: "empty",
      label,
      detail,
      immediate: true,
    };
    return {
      workspace: hasImage
        ? {
            kind: "project",
            variant: "bar",
            label,
            detail,
            immediate: true,
          }
        : null,
      detector: hasImage ? null : emptyIndicator,
      cake: hasCake ? null : emptyIndicator,
      pattern: hasImage && calibrated ? null : emptyIndicator,
      patternUpdating: true,
    };
  }

  const commandBusy = Boolean(busy);
  const transferring = Boolean(transfer?.active);
  const transferDetail =
    transferring && transfer && transfer.total > 1
      ? `${transfer.received} / ${transfer.total} chunks`
      : undefined;
  const fallbackProgressLabel =
    progress?.running && progress.label ? progress.label : undefined;

  let workspace: PlotLoadingIndicator | null = null;
  let detector: PlotLoadingIndicator | null = null;
  const detectorPending =
    commandBusy &&
    activeCommand !== null &&
    DETECTOR_IMAGE_COMMANDS.has(activeCommand);
  if (detectorPending) {
    // Keep `busy` as the primary label so backend progress sub-phases appear as detail
    // rather than flickering between stages. Once binary chunks are arriving over WebSocket,
    // show "Transferring image" clearly.
    const label = stripEllipsis(
      transferring
        ? "Transferring image"
        : busy || fallbackProgressLabel || "Loading image",
    );
    const detail = transferring ? transferDetail : progressDetail(progress, label);
    const immediate = transferring || Boolean(progress?.running);
    if (hasImage) {
      workspace = {
        kind: "image",
        variant: "bar",
        label,
        detail,
        immediate,
      };
    } else {
      detector = {
        kind: "image",
        variant: "empty",
        label,
        detail,
        immediate: true,
      };
    }
  }

  let cake: PlotLoadingIndicator | null = null;
  if (
    commandBusy &&
    ((activeCommand === "display_products" && requestedCake && !hasCake) ||
      (activeCommand === "integrate" && requestedCake) ||
      (activeCommand !== null &&
        DETECTOR_IMAGE_COMMANDS.has(activeCommand) &&
        requestedCake &&
        calibrated))
  ) {
    const label = stripEllipsis(
      transferring
        ? "Transferring image"
        : busy || fallbackProgressLabel || "Preparing cake",
    );
    const detail = transferring ? transferDetail : progressDetail(progress, label);
    if (!hasCake) {
      cake = {
        kind: "cake",
        variant: "empty",
        label,
        detail,
        immediate: true,
      };
    } else if (!workspace) {
      workspace = {
        kind: "cake",
        variant: "bar",
        label,
        detail,
        immediate: transferring || Boolean(progress?.running),
      };
    }
  }

  const patternCommandPending =
    commandBusy &&
    activeCommand !== null &&
    PATTERN_UPDATING_COMMANDS.has(activeCommand) &&
    (calibrated || CALIBRATION_OR_CONFIG_COMMANDS.has(activeCommand));

  const integrationPending =
    integrationDirty &&
    !inputs.integrationPaused &&
    hasImage &&
    calibrated &&
    !hasError &&
    mode !== "mask";

  let pattern: PlotLoadingIndicator | null = null;
  let patternUpdating = false;
  if (patternCommandPending || integrationPending) {
    const hasVisiblePattern = hasImage && calibrated;
    const label = stripEllipsis(
      transferring
        ? "Transferring image"
        : busy || fallbackProgressLabel || "Integrating",
    );
    const detail = transferring ? transferDetail : progressDetail(progress, label);
    if (!hasVisiblePattern) {
      pattern = {
        kind: "integrating",
        variant: "empty",
        label,
        detail,
        immediate: true,
      };
      patternUpdating = !detectorPending;
    } else if (!detectorPending) {
      patternUpdating = true;
      if (!workspace) {
        workspace = {
          kind: "integrating",
          variant: "bar",
          label,
          detail,
          immediate: transferring || Boolean(progress?.running),
        };
      }
    }
  }

  return { workspace, detector, cake, pattern, patternUpdating };
}
