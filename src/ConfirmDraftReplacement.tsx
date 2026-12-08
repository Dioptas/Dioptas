import { Button } from "./ui";
import { Dialog, DialogHeader } from "./Dialog";

export function ConfirmDraftReplacement({
  action,
  drafts,
  unsavedWork = false,
  restarting = false,
  onCancel,
  onContinue,
}: {
  action: string;
  drafts: string[];
  unsavedWork?: boolean;
  restarting?: boolean;
  onCancel: () => void;
  onContinue: () => void;
}) {
  const hasDrafts = drafts.length > 0;
  const title =
    unsavedWork && hasDrafts
      ? restarting
        ? "Restart with unsaved changes?"
        : "Replace unsaved changes?"
      : unsavedWork
        ? restarting
          ? "Restart with unsaved changes?"
          : "Replace unsaved workspace changes?"
        : restarting
          ? "Restart with unapplied edits?"
          : "Replace unapplied edits?";
  const closeLabel = unsavedWork
    ? hasDrafts
      ? "Keep current changes"
      : "Keep current workspace"
    : "Keep unapplied edits";
  const body =
    unsavedWork && hasDrafts
      ? restarting
        ? `Restarting to install the update discards unsaved workspace changes and unapplied ${drafts.join(", ")} in this session. Cancel to keep your work, or continue to restart now.`
        : `Continuing replaces unsaved workspace changes and unapplied ${drafts.join(", ")} in this session. Cancel to keep your work, or continue to proceed.`
      : unsavedWork
        ? restarting
          ? "Restarting to install the update closes this session with unsaved workspace changes. Save your project first, or continue to restart now."
          : "Continuing replaces the unsaved workspace changes in this session. Cancel to keep your current work, or continue to proceed."
        : restarting
          ? `Restarting to install the update discards the unapplied ${drafts.join(", ")} in this session. Cancel to keep these edits, or continue to restart now.`
          : `Loading new settings replaces the unapplied ${drafts.join(", ")} in this session. Cancel to keep these edits, or continue to choose the new source.`;
  return (
    <Dialog
      className="ui-confirm-dialog"
      aria-label={title}
      onDismiss={onCancel}
    >
      <DialogHeader
        title={title}
        closeLabel={closeLabel}
        onClose={onCancel}
      />
      <p>{body}</p>
      <div className="ui-dialog-actions">
        <Button className="secondary" autoFocus onClick={onCancel}>
          Cancel
        </Button>
        <Button className="primary" onClick={onContinue}>
          {action}
        </Button>
      </div>
    </Dialog>
  );
}
