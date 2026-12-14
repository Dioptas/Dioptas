import { useEffect, useState } from "react";
import { Button } from "./ui";
import type { LiveStreamState } from "./types";
import { receiptAge } from "./liveStreamState";

export function ReceiptAge({ receivedMs }: { receivedMs: number }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => tick((n) => n + 1), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <span title={`Received ${new Date(receivedMs).toLocaleString()}`}>
      Received {receiptAge(receivedMs)} ago
    </span>
  );
}

export function BufferedShot({
  view,
}: {
  view: NonNullable<LiveStreamState["sourceViews"]>[string] | undefined;
}) {
  if (!view?.count) return <span>No buffered frames</span>;
  return (
    <>
      <span>
        {view.latestTrainId != null
          ? "Latest train " + view.latestTrainId
          : "Latest frame"}
      </span>
      {!!view.latestReceivedMs && (
        <ReceiptAge receivedMs={view.latestReceivedMs} />
      )}
    </>
  );
}

export function UnpairedShot({ ids }: { ids?: number[] }) {
  if (!ids) return null;
  return (
    <strong className="live-unpaired" role="status">
      Unpaired · Δ{Math.abs(ids[0] - ids[1])} · {ids.join(" / ")}
    </strong>
  );
}

export function darkLabel(label: string) {
  if (label === "off") return "Dark off";
  if (label === "Manual") return "Manual bkg";
  return "Dark · " + (label.startsWith("live (") ? "Live" : label);
}

export function appliedDark(
  live: LiveStreamState,
  index: number,
  manual = false,
) {
  const dark = live.configDarks?.[index];
  return darkLabel(
    live.appliedDarks?.[index] ??
      (manual ? "Manual" : dark?.enabled ? dark.label : "off"),
  );
}

export function PairedDetector({
  live,
  index,
}: {
  live: LiveStreamState;
  index: number;
}) {
  if (!live.playbackView?.index || Object.keys(live.configSources).length !== 2)
    return null;
  const other = Object.entries(live.configSources).find(
    ([key]) => Number(key) !== index,
  );
  if (!other) return null;
  const [key, source] = other;
  const train = live.sourceViews?.[source]?.trainId;
  if (train == null || live.sourceViews?.[source]?.evicted) return null;
  const varex = /VAREX/i.test(source);
  const name = varex
    ? "Varex"
    : /JNGFR|JUNGFRAU|(?:^|[^A-Z])JF/i.test(source)
      ? "Jungfrau"
      : "Detector " + (Number(key) + 1);
  const correction = appliedDark(live, Number(key));
  return (
    <span title={source}>
      Paired · {name} {train}
      {varex || correction !== "Dark off" ? " · " + correction : ""}
    </span>
  );
}

export function BothLive({
  live,
  disabled,
  onResume,
}: {
  live: LiveStreamState;
  disabled?: boolean;
  onResume: () => void;
}) {
  const sources = Object.values(live.configSources);
  if (
    !live.connected ||
    !live.playbackLinked ||
    live.playbackView ||
    sources.length !== 2 ||
    sources[0] === sources[1]
  )
    return null;
  const ready = sources.every((key) => live.sourceViews?.[key]?.count);
  return (
    <Button
      type="button"
      disabled={disabled || !ready}
      title={
        ready
          ? "Switch both mapped detectors to linked live playback"
          : "Waiting for buffered data from both detectors"
      }
      onClick={onResume}
    >
      Both live
    </Button>
  );
}
