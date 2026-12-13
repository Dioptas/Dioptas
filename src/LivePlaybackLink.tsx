import { Link2, Unlink2 } from "lucide-react";
import { Button } from "./ui";
import type { LiveStreamState } from "./types";

export function LivePlaybackLink({
  live,
  disabled,
  onChange,
}: {
  live: LiveStreamState;
  disabled?: boolean;
  onChange: (enabled: boolean) => void;
}) {
  if (
    live.playbackLinked == null ||
    new Set(Object.values(live.configSources)).size < 2
  )
    return null;
  const linked = live.playbackLinked;
  const Icon = linked ? Link2 : Unlink2;
  return (
    <Button
      type="button"
      aria-label="Link detector playback"
      aria-pressed={linked}
      title={
        linked
          ? "Linked playback — unlink to inspect detectors independently"
          : "Independent playback — link to pause, play and step through matched shots together"
      }
      disabled={disabled}
      onClick={() => onChange(!linked)}
    >
      <Icon size={16} aria-hidden="true" />
    </Button>
  );
}
