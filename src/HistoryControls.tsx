import { Button } from "./ui";
import { Undo2, Redo2 } from "lucide-react";
import { isMacPlatform, shortcutKeyLabel } from "./shortcutKeys";
import {
  canTraverseScientificHistory,
  historyActionLabel,
  scientificHistoryCommand,
  scientificHistoryAction,
} from "./historyLabels";
import type { State } from "./types";
import type { CustomCommandController } from "./customCommands";

/** One history action contract for the shared scientific and custom-action contexts. */
export function HistoryControls({
  state,
  mode,
  ready,
  customActive,
  custom,
  run,
}: {
  state: State | null;
  mode: string;
  ready: boolean;
  customActive: boolean;
  custom: CustomCommandController;
  run: import("./commandContracts").CommandAction<
    "undo_mask" | "redo_mask" | "undo_calibration" | "redo_calibration"
  >;
}) {
  return (
    <div
      className="navigation-group navigation-history"
      role="group"
      aria-label="Edit history"
    >
      {[false, true].map((redo) => {
        const name = redo ? "Redo" : "Undo";
        const label = customActive
          ? redo
            ? custom.redoLabel
            : custom.undoLabel
          : historyActionLabel(scientificHistoryAction(state, mode, redo));
        const available = customActive
          ? redo
            ? custom.canRedo
            : custom.canUndo
          : canTraverseScientificHistory(state, redo, mode);
        const mac = isMacPlatform();
        const shortcut = shortcutKeyLabel(redo ? "Shift+Mod+Z" : "Mod+Z", mac);
        const Icon = redo ? Redo2 : Undo2;
        return (
          <Button
            key={name}
            className="workspace-nav"
            aria-label={name}
            aria-description={label ?? undefined}
            title={
              customActive
                ? (custom.historyHint ??
                  `${name}: ${label ?? "custom action"} · ${shortcut}`)
                : `${name} ${label} · ${shortcut}`
            }
            disabled={!ready || !available}
            onClick={() => {
              if (customActive) void (redo ? custom.redo() : custom.undo());
              else
                void run(
                  scientificHistoryCommand(
                    scientificHistoryAction(state, mode, redo),
                    redo,
                  ),
                );
            }}
          >
            <Icon size={18} />
          </Button>
        );
      })}
    </div>
  );
}
