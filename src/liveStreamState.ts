import type { LiveStreamState } from "./types";

// Use the detector identity shared by Runs and Live, keeping the channel in the tooltip.
export function liveDetectorLabel(source: string): string {
  const name = source.split(":")[0];
  if (/VAREX/i.test(name)) {
    const id = name.match(/\/(?:CAM|DET)\/([^/]+)/i)?.[1];
    return id ? "Varex " + id : "Varex";
  }
  const model =
    name.match(/(?:^|[^A-Z0-9])(JF\d[A-Z0-9]*)/i)?.[1] ??
    name.match(/(JNGFR\d+)/i)?.[1];
  if (model) return "Jungfrau " + model.toUpperCase();
  if (/JNGFR|JUNGFRAU|(?:^|[^A-Z0-9])JF(?:\d|$)/i.test(name)) return "Jungfrau";
  return source;
}

export function isLiveStreamPath(path: string): boolean {
  return path.startsWith("zmq://");
}

// A retained live image describes the displayed pixels. Only the receiver's
// current routing determines whether this detector can follow the stream.
export function streamForConfiguration(
  live: LiveStreamState | null | undefined,
  index: number,
) {
  if (!live || live.awaitingSources || !(live.active || live.bufferCount > 0))
    return undefined;
  const mapping = live.configSources ?? {};
  if (Object.keys(mapping).length)
    return mapping[index] ? { source: mapping[index] } : undefined;
  if (live.primaryConfig !== index) return undefined;
  return { source: live.selectedSource ?? live.sources?.[0] };
}

export function liveStreamStatusLabel(
  live: LiveStreamState | undefined,
): string {
  if (!live) return "Disconnected";
  if (live.paused) return "Paused";
  switch (live.status) {
    case "live":
      return "Live";
    case "reconnecting":
      return "Reconnecting";
    case "connecting":
      return "Connecting";
    case "buffered":
      return "Buffered";
    default:
      return "Disconnected";
  }
}

export function validateLiveStreamEndpoint(endpoint: string): string | null {
  const trimmed = endpoint.trim();
  if (!trimmed.startsWith("tcp://"))
    return "Endpoint must start with tcp:// (for example tcp://host:4545).";
  const rest = trimmed.slice("tcp://".length);
  if (!rest || rest.includes("/"))
    return "Invalid TCP endpoint; expected tcp://host:port.";
  let host = "";
  let portStr = "";
  if (rest.startsWith("[")) {
    const split = rest.indexOf("]:");
    if (split <= 1)
      return "Invalid IPv6 TCP endpoint; expected tcp://[host]:port.";
    host = rest.slice(1, split).trim();
    portStr = rest.slice(split + 2);
  } else {
    const colon = rest.lastIndexOf(":");
    if (colon <= 0)
      return "TCP endpoint must include a port (for example tcp://host:4545).";
    host = rest.slice(0, colon).trim();
    portStr = rest.slice(colon + 1);
  }
  if (!host || /\s/.test(host))
    return "TCP endpoint host cannot be empty or contain spaces.";
  if (!/^\d+$/.test(portStr))
    return "TCP port must be an integer between 1 and 65535.";
  const port = Number(portStr);
  if (!Number.isInteger(port) || port < 1 || port > 65535)
    return "TCP port must be an integer between 1 and 65535.";
  return null;
}

export function parseLiveStreamEndpoints(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(/[,;\n\r]+/)) {
    const trimmed = part.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

export function validateLiveStreamEndpoints(
  endpoints: string[],
): string | null {
  if (endpoints.length === 0) {
    return "Enter at least one ZeroMQ endpoint (for example tcp://host:4545).";
  }
  if (endpoints.length > 8) {
    return "At most 8 concurrent ZeroMQ endpoints are supported.";
  }
  for (const ep of endpoints) {
    const err = validateLiveStreamEndpoint(ep);
    if (err) return err;
  }
  return null;
}

// The processor decides whether the displayed frames form a linked shot.
// A late detector must not invalidate an older complete pair still on screen.
export function unpairedTrains(live: LiveStreamState) {
  const playback = live.playbackView;
  if (!playback || playback.index || !playback.waitingFor.length) return;
  const keys = Object.values(live.configSources);
  if (keys.length !== 2 || keys[0] === keys[1]) return;
  const [a, b] = keys.map((key) => live.sourceViews?.[key]);
  if (
    a?.trainId == null ||
    b?.trainId == null ||
    a.evicted ||
    b.evicted ||
    a.trainId === b.trainId
  )
    return;
  return [a.trainId, b.trainId];
}

export function receiptAge(receivedMs: number) {
  const seconds = Math.max(0, Math.floor((Date.now() - receivedMs) / 1000));
  return seconds < 60
    ? seconds + "s"
    : seconds < 3600
      ? Math.floor(seconds / 60) + "m"
      : Math.floor(seconds / 3600) + "h";
}
