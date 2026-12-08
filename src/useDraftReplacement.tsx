import { useCallback, useRef, useState } from "react";
import { ConfirmDraftReplacement } from "./ConfirmDraftReplacement";

/** One replacement policy for all commands that intentionally open new settings. */
export function useDraftReplacement({
  geometry,
  fit,
  integration,
  appliedWork = false,
}: {
  geometry: boolean;
  fit: boolean;
  integration: boolean;
  appliedWork?: boolean;
}) {
  const current = useRef({ geometry, fit, integration, appliedWork });
  current.current = { geometry, fit, integration, appliedWork };
  const [pending, setPending] = useState<{
    action: string;
    drafts: string[];
    unsavedWork: boolean;
    restarting: boolean;
    proceed: () => void;
  } | null>(null);
  const request = useCallback((command: string, proceed: () => void) => {
    if (
      ![
        "open_calibration",
        "open_project",
        "new_project",
        "restart_update",
      ].includes(command)
    )
      return false;
    const state = current.current;
    const drafts = [
      ...(state.geometry ? ["manual geometry"] : []),
      ...(state.fit ? ["fit starting values"] : []),
      ...(state.integration && command !== "open_calibration"
        ? ["integration options"]
        : []),
    ];
    const unsavedWork =
      state.appliedWork &&
      (command === "new_project" ||
        command === "open_project" ||
        command === "restart_update");
    if (!drafts.length && !unsavedWork) return false;
    setPending({
      action:
        command === "open_project"
          ? "Open project"
          : command === "new_project"
            ? "New project"
            : command === "restart_update"
              ? "Restart and update"
              : "Load calibration",
      drafts,
      unsavedWork,
      restarting: command === "restart_update",
      proceed,
    });
    return true;
  }, []);
  return {
    request,
    dialog: pending ? (
      <ConfirmDraftReplacement
        action={pending.action}
        drafts={pending.drafts}
        unsavedWork={pending.unsavedWork}
        restarting={pending.restarting}
        onCancel={() => setPending(null)}
        onContinue={() => {
          setPending(null);
          pending.proceed();
        }}
      />
    ) : null,
  };
}
