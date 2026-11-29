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
    proceed: () => void;
  } | null>(null);
  const request = useCallback((command: string, proceed: () => void) => {
    if (
      ![
        "open_calibration",
        "open_project",
        "new_project",
        "example",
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
      ...(state.appliedWork && command === "new_project"
        ? ["unsaved workspace changes"]
        : []),
    ];
    if (!drafts.length) return false;
    setPending({
      action:
        command === "open_project"
          ? "Open project"
          : command === "new_project"
            ? "New project"
            : command === "example"
              ? "Load example"
              : "Load calibration",
      drafts,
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
        onCancel={() => setPending(null)}
        onContinue={() => {
          setPending(null);
          pending.proceed();
        }}
      />
    ) : null,
  };
}
