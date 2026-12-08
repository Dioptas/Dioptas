import { Button } from "./ui";
import { FolderOpen } from "lucide-react";

export function LoadCalibrationButton({
  ready,
  onLoad,
  label,
  variant = "secondary",
}: {
  ready: boolean;
  onLoad: () => void;
  label: string;
  variant?: "primary" | "secondary";
}) {
  return (
    <Button
      variant={variant}
      aria-label={label}
      disabled={!ready}
      onClick={onLoad}
    >
      <FolderOpen size={15} /> Load calibration…
    </Button>
  );
}
