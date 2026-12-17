import { Button } from "./ui";
import type { State } from "./types";

/** A blocked calculation must not leave an old curve looking current. */
export function PatternFreshness({
  state,
  ready,
  integrating = false,
  onRetry,
}: {
  state: State | null;
  ready: boolean;
  integrating?: boolean;
  onRetry: () => void;
}) {
  if (
    integrating ||
    !state?.integrationDirty ||
    !state.hasImage ||
    !state.calibrated
  )
    return null;
  return (
    <span className="pattern-pending" role="status">
      Pattern out of date
      <Button
        type="button"
        className="quiet"
        disabled={!ready}
        aria-label="Recalculate current pattern"
        title="Recalculate using the current image, geometry, mask and integration settings"
        onClick={onRetry}
      >
        Recalculate
      </Button>
    </span>
  );
}
