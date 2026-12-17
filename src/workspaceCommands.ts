import type {
  CommandInvocation,
  CheckedInvocation,
  CheckedRunInvocation,
  CommandName,
  Run,
  RunInvocation,
  Invoke,
} from "./commandContracts";
import type { Response } from "./types";
import { forwardInvoke, forwardRun } from "./commandDispatch.ts";

export type ScheduledRunInvocation<C extends CommandName = CommandName> = {
  [K in C]: [
    ...RunInvocation<K>,
    shouldRun?: () => boolean,
    queueIfBusy?: boolean,
    replaceDrafts?: boolean,
  ];
}[C];
export type ScheduledRun = <const A extends ScheduledRunInvocation>(
  ...call: CheckedRunInvocation<A>
) => Promise<void>;
export function forwardScheduledRun<A extends ScheduledRunInvocation>(
  run: ScheduledRun,
  call: CheckedRunInvocation<A>,
): Promise<void> {
  return run.apply(undefined, call);
}
export interface SchedulingOptions {
  shouldRun?: () => boolean;
  queueIfBusy?: boolean;
  replaceDrafts?: boolean;
}

/** Audited tuple boundary: removing scheduling/callback fields preserves the
 * correlated command/payload pair already checked by RunInvocation. */
export function commandInvocation(
  call: ScheduledRunInvocation | RunInvocation,
): CommandInvocation {
  return [call[0], call[1]] as CommandInvocation;
}
export function scheduledInvocation(
  call: ScheduledRunInvocation | RunInvocation,
  options: SchedulingOptions,
): ScheduledRunInvocation {
  return [
    call[0],
    call[1],
    call[2],
    call[3],
    options.shouldRun ?? call[4],
    options.queueIfBusy ?? call[5],
    options.replaceDrafts ?? call[6],
  ] as ScheduledRunInvocation;
}
/** Keep generic callback correlation at this single boundary. This transaction
 * can only publish a prepared response from the invocation paired with call. */
export function notifyScheduledSuccess(
  call: ScheduledRunInvocation,
  result: Response,
) {
  const notify = call[3] as ((result: Response) => void) | undefined;
  notify?.(result);
}
export function withScheduling(
  run: ScheduledRun,
  options: SchedulingOptions,
): Run {
  return <const A extends RunInvocation>(...call: CheckedRunInvocation<A>) =>
    forwardScheduledRun(run, scheduledInvocation(call, options));
}
const DEFERRABLE_MASK_COMMANDS = new Set<CommandName>([
  "mask_edit",
  "mask_stroke",
  "mask_plugin",
  "clear_mask",
  "undo_mask",
  "redo_mask",
  "mask_file",
  "image_transform",
  "open_image",
  "next_image",
  "select_image_source",
  "integration_navigation",
  "live_stream_poll",
  "live_stream_control",
  "open_calibration",
  "manual_geometry",
  "reset_calibration",
  "detector_file",
  "distortion_file",
  "settings",
  "integration_settings",
  "integration_roi",
  "integration_image_background",
  "integration_transfer",
  "integration_flat_field",
  "integration_correction",
  "undo_calibration",
  "redo_calibration",
  "calibrate",
  "auto_calibrate",
  "estimate_rot3",
  "apply_distortion",
]);
function canDeferCommandInMaskMode(invocation: CommandInvocation): boolean {
  const [command, payload] = invocation;
  if (!DEFERRABLE_MASK_COMMANDS.has(command)) return false;
  if (command === "mask_file" && Boolean((payload as { save?: boolean }).save))
    return false;
  return true;
}
export function submitWorkspaceCommand(
  invoke: Invoke,
  call: ScheduledRunInvocation,
  mode: string,
  canDefer: boolean,
): Promise<Response> {
  const invocation = commandInvocation(call);
  if (invocation[0] === "open_image" && mode === "calibration")
    return invoke("open_image", { ...invocation[1], detect_calibrant: true });
  if (invocation[0] === "map_select")
    return invoke("map_select", {
      ...invocation[1],
      integration_view: mode === "integration",
    });
  if (mode === "mask" && canDefer && canDeferCommandInMaskMode(invocation)) {
    const deferred = [
      invocation[0],
      { ...invocation[1], defer_integration: true },
    ] as CommandInvocation;
    return forwardInvoke(invoke, deferred);
  }
  return forwardInvoke(invoke, invocation);
}
export function retryStoredMap(
  invoke: Invoke,
  call: ScheduledRunInvocation,
  mode: string,
): Promise<Response> {
  const invocation = commandInvocation(call);
  if (invocation[0] !== "map_select")
    throw new Error("Stored-map retry requires map_select.");
  return invoke("map_select", {
    ...invocation[1],
    integration_view: mode === "integration",
    reintegrate: false,
  });
}
export function withCommandMessage(
  run: ScheduledRun,
  message: string,
  options: SchedulingOptions = {},
) {
  return <const A extends CommandInvocation>(...call: CheckedInvocation<A>) => {
    const scheduled = [
      call[0],
      call[1],
      message,
      undefined,
      options.shouldRun,
      options.queueIfBusy,
      options.replaceDrafts,
    ] as ScheduledRunInvocation;
    return forwardScheduledRun(run, scheduled);
  };
}
export function withCommandSuccess(
  run: ScheduledRun,
  completed: (command: CommandName) => void,
): Run {
  return <const A extends RunInvocation>(...call: CheckedRunInvocation<A>) => {
    const scheduled = [
      call[0],
      call[1],
      call[2],
      (result: Response) => {
        notifyScheduledSuccess(call, result);
        completed(call[0]);
      },
    ] as ScheduledRunInvocation;
    return forwardScheduledRun(run, scheduled);
  };
}
/** A queue may coalesce callers before invoking a command once. Capture its
 * correlated result without delivering any one caller's callback prematurely. */
export async function captureCommandResponse(
  run: Run,
  call: RunInvocation,
): Promise<Response | undefined> {
  let response: Response | undefined;
  const captured = [
    call[0],
    call[1],
    call[2],
    (result: Response) => {
      response = result;
    },
  ] as RunInvocation;
  await forwardRun(run, captured);
  return response;
}
