import { forwardInvoke } from "./commandDispatch.ts";
import type { CheckedInvocation } from "./commandContracts";
import { normalizeCompatibilityResult } from "./rasterTransfer.ts";
import type { Response } from "./types";
import type { Invoke, CommandInvocation } from "./commandContracts";

export type OperationFailure = {
  title: string;
  details: string;
  message?: string;
  guidance?: string;
  kind?: "server-connection" | "processor-stopped";
  report?: string;
};
export const failureEvent = "dioptas-operation-failure";
const recent: { time: string; action: string; args: string; status: string }[] =
  [];
let context = "No workspace state available.";
let backend = "Not connected";
let sequence = 0;
const quiet = new Set([
  "progress",
  "pixel",
  "scxrd_pixel",
  "state",
  "image_levels",
  "map_levels",
  "batch_levels",
  "map_display",
  "map_snapshot",
  "batch_snapshot",
  "integration_phase_state",
  "integration_correction_preload",
  "integration_phase_guides",
  "validation_position",
  "integration_autoprocess_poll",
  "live_stream_poll",
  "euxfel_poll_latest",
  "integration_glassure_patterns",
  "batch_glassure_profiles",
  "map_poll",
]);

function bounded(value: unknown, depth = 0): unknown {
  if (typeof value === "string")
    return value.length > 1000 ? value.slice(0, 1000) + "…" : value;
  if (ArrayBuffer.isView(value) || value instanceof ArrayBuffer)
    return "[binary data omitted]";
  if (depth > 3) return "[…]";
  if (Array.isArray(value))
    return [
      ...value.slice(0, 8).map((v) => bounded(v, depth + 1)),
      ...(value.length > 8 ? [`… ${value.length - 8} more`] : []),
    ];
  if (value && typeof value === "object")
    return Object.fromEntries(
      Object.entries(value)
        .slice(0, 30)
        .map(([k, v]) => [k, bounded(v, depth + 1)]),
    );
  return value;
}
export function recordAction(action: string, args: unknown = {}) {
  const entry = {
    time: new Date().toISOString(),
    action,
    args: JSON.stringify(bounded(args)).slice(0, 3000),
    status: "started",
  };
  recent.push(entry);
  if (recent.length > 200) recent.shift();
  return entry;
}
function describe(error: unknown): string {
  return error instanceof Error
    ? `${error.name}: ${error.message}\n${error.stack ?? ""}`
    : String(error);
}
export function createErrorReport(
  action: string,
  error: unknown,
  extra?: unknown,
): string {
  return [
    "Dioptas desktop error report",
    `Build: ${import.meta.env?.VITE_DIOPTAS_BUILD ?? "development"}`,
    `Time: ${new Date().toISOString()}`,
    `Backend: ${backend}`,
    `Window: ${typeof location === "undefined" ? "test" : location.search || "main"}`,
    `Platform: ${typeof navigator === "undefined" ? "test" : navigator.userAgent}`,
    `Operation: ${action}`,
    "",
    "Error / available diagnostic stack:",
    describe(error).slice(0, 32000),
    ...(extra
      ? ["", "Backend context:", JSON.stringify(extra).slice(0, 40000)]
      : []),
    "",
    "Workspace at failure:",
    context,
    "",
    "Recent steps (oldest first):",
    ...recent
      .slice(-50)
      .map((e) => `${e.time} ${e.action} ${e.args} [${e.status}]`),
    "",
    "This report is local. Copy it into your bug report; it is not sent automatically.",
  ].join("\n");
}
export function fileOperationFailure(
  command: string,
  details: string,
  args: object = {},
): OperationFailure | null {
  const titles: Record<string, string> = {
    open_calibration: "Couldn’t load calibration",
    detector_file: "Couldn’t load detector",
    distortion_file: "Couldn’t load distortion correction",
    open_image: "Couldn’t load image",
    select_image_source: "Couldn’t load image source",
    open_project: "Couldn’t load project",
    load_peaks: "Couldn’t load peaks",
    open_calibrant: "Couldn’t load calibrant",
    mask_file:
      "save" in args && args.save ? "Couldn’t save mask" : "Couldn’t load mask",
  };
  return titles[command] ? { title: titles[command], details } : null;
}
const SERVER_UNREACHABLE_PATTERN =
  /cannot (?:connect to|reach) the (?:background )?dioptas(?: web)? server|web transport is not connected/i;
const SERVER_DISCONNECTED_PATTERN =
  /^(?:lost connection to|connection to) the (?:background )?dioptas(?: web)? server|websocket connection interrupted/i;
const PROCESSOR_STOPPED_PATTERN =
  /processor disconnected|local processing disconnected|processor connection is closed|processor closed before replying|dioptas server failed to start the processor/i;

export function serverConnectionFailure(
  error: unknown,
  details = error instanceof Error ? error.message : String(error),
): OperationFailure | null {
  const reason =
    error instanceof Error &&
    error.name === "ServerConnectionError" &&
    "reason" in error
      ? (error as { reason?: unknown }).reason
      : undefined;
  if (reason === "unreachable") {
    return {
      title: "Background Dioptas server unavailable",
      message:
        "Could not reach the background Dioptas server. It may have stopped, restarted, or timed out.",
      guidance:
        "Check that the background server is running (or restart it), then reload the page or retry your action.",
      details,
      kind: "server-connection",
    };
  }
  if (reason === "disconnected" || SERVER_DISCONNECTED_PATTERN.test(details)) {
    return {
      title: "Connection to Dioptas server lost",
      message:
        "The connection to the background Dioptas server was interrupted. The server may have stopped, restarted, or timed out.",
      guidance:
        "Check that the background server is still running (or restart it), then reload the page or retry your action.",
      details,
      kind: "server-connection",
    };
  }
  if (SERVER_UNREACHABLE_PATTERN.test(details)) {
    return {
      title: "Background Dioptas server unavailable",
      message:
        "Could not reach the background Dioptas server. It may have stopped, restarted, or timed out.",
      guidance:
        "Check that the background server is running (or restart it), then reload the page or retry your action.",
      details,
      kind: "server-connection",
    };
  }
  return null;
}

export function processorStoppedFailure(
  details: string,
): OperationFailure | null {
  if (!PROCESSOR_STOPPED_PATTERN.test(details)) return null;
  return {
    title: "Background processor stopped",
    message: "The background Dioptas processor disconnected unexpectedly.",
    guidance:
      "Reload the page or restart the application to start a fresh processor. You can copy the diagnostic report below if this keeps happening.",
    details,
    kind: "processor-stopped",
  };
}

export function reportFailure(
  action: string,
  error: unknown,
  args: object = {},
  extra?: unknown,
) {
  if (
    (action === "Unhandled asynchronous operation" ||
      action === "Interface error") &&
    error &&
    typeof error === "object" &&
    handledInvocationErrors.has(error)
  ) {
    return;
  }
  const details = error instanceof Error ? error.message : String(error);
  const connection = serverConnectionFailure(error, details);
  if (connection) {
    if (pendingFailure?.kind === "server-connection") return;
    if (quiet.has(action) && serverConnectionNotified) return;
    serverConnectionNotified = true;
    pendingFailure = { ...connection, id: ++sequence };
    window.dispatchEvent(
      new CustomEvent(failureEvent, { detail: pendingFailure }),
    );
    return;
  }
  if (pendingFailure && quiet.has(action)) return;
  const stopped = processorStoppedFailure(details);
  // The Live bar shows the run-dark error and Retry beside the displayed shot.
  if (
    !stopped &&
    action === "euxfel_live_dark" &&
    "operation" in args &&
    args.operation === "load_latest"
  )
    return;
  const short = details.includes("Open the matching detector image first.");
  const failure: OperationFailure = {
    ...(stopped ??
      fileOperationFailure(action, details, args) ?? {
        title: "An error occurred",
        details,
      }),
    ...(!short && { report: createErrorReport(action, error, extra) }),
  };
  pendingFailure = { ...failure, id: ++sequence };
  window.dispatchEvent(
    new CustomEvent(failureEvent, { detail: pendingFailure }),
  );
}
export function withErrorReporting(invoke: Invoke): Invoke {
  return async <A extends CommandInvocation>(...call: CheckedInvocation<A>) => {
    const [action, args = {}] = call;
    const entry =
      !quiet.has(action) &&
      !(
        action === "custom_command" &&
        "operation" in args &&
        args.operation === "list"
      )
        ? recordAction(action, args)
        : undefined;
    let response: import("./commandContracts").CommandResult<A[0]>;
    try {
      response = await forwardInvoke<A>(invoke, call);
    } catch (error) {
      if (entry) entry.status = "failed";
      reportFailure(action, error, args);
      if (error && typeof error === "object") {
        handledInvocationErrors.add(error);
      }
      throw error;
    }
    if (
      response.ok ||
      !serverConnectionFailure(response.error, response.error ?? "")
    ) {
      serverConnectionNotified = false;
    }
    response = normalizeCompatibilityResult<A[0]>(action, response, args);
    if (entry)
      entry.status = response.cancelled
        ? "cancelled"
        : response.ok
          ? "completed"
          : "failed";
    const activity = (response as Response & { activity?: unknown }).activity;
    if (entry && activity)
      entry.args = JSON.stringify(
        bounded({ ...args, selectedFiles: activity }),
      ).slice(0, 3000);
    if (!response.ok) {
      if (!entry) recordAction(action, args).status = "failed";
      reportFailure(
        action,
        response.error ?? "The operation failed.",
        args,
        (response as Response & { errorContext?: unknown }).errorContext,
      );
    }
    const snapshot: Response = response;
    if (snapshot.state) {
      const s = snapshot.state;
      backend = `${s.calibration.engineLabel} (${s.calibration.engine})`;
      context = JSON.stringify({
        image: s.imagePath,
        shape: s.shape,
        project: s.projectName,
        calibration: s.calibrationName,
        detector: s.calibration.detector,
        transformations: s.calibration.transformations,
        configuration: s.configurationIndex,
        configurations: s.configurationLabels,
        unit: s.unit,
        bins: s.bins,
        useMask: s.useMask,
        geometry: s.geometry,
      });
    }
    return response;
  };
}

let pendingFailure: (OperationFailure & { id: number }) | null = null;
let serverConnectionNotified = false;
const handledInvocationErrors = new WeakSet<object>();
export function currentFailure() {
  return pendingFailure;
}
export function dismissFailure() {
  pendingFailure = null;
}
export function resetServerConnectionNotice() {
  serverConnectionNotified = false;
}
