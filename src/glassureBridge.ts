import type {
  BatchGlassureFrame,
  BatchGlassureProfilesResult,
  GlassurePatternsResult,
} from "./commandContracts.ts";
import { decodeF64Slice } from "./rasterTransfer.ts";
import type { State, Unit } from "./types.ts";

export const GLASSURE_BRIDGE_CHANNEL = "dioptas-glassure-bridge";
export const GLASSURE_BRIDGE_VERSION = 1 as const;
export const GLASSURE_HOSTED_URL = "https://glassure.vercel.app/bridge";
export const DESKTOP_MAX_URL_LENGTH = 2048;
export const GLASSURE_WINDOW_NAME = "glassure-app";
export const GLASSURE_SETTINGS_KEY = "dioptas:glassure-bridge:settings";
export const BATCH_GLASSURE_CHUNK_SIZE = 128;
export const MAX_BATCH_TOTAL_FRAMES = 4096;
export const CROSS_ORIGIN_PING_INTERVAL_MS = 400;

export const DESKTOP_URL_LIMIT_NOTICE =
  "Pattern exceeds single-URL browser limit; save as .xy/.chi or connect via Dioptas Web / JupyterLab for full-resolution streaming.";

export type BridgeRole = "sample" | "background";
export type BridgeMode = "upsert" | "live" | "append";

export interface BridgePatternPayload {
  /**
   * Stable identity for upsert:
   * - Subtracted manual sample: `dioptas:sample:${sourcePath ?? patternName}#${frameIndex ?? 0}`
   * - Unsubtracted manual sample: `dioptas:raw-sample:${sourcePath ?? patternName}#${frameIndex ?? 0}`
   * - Manual background send: `dioptas:bkg:${backgroundName ?? sourcePath ?? patternName}`
   * - Live auto-sync: `"dioptas-live"` (with `"dioptas-live-bkg"` when paired)
   * - Batch frame: `dioptas:batch:${batchScope}:${sourcePath ?? name}#${index}`
   */
  id: string;
  name: string;
  q: Float64Array | number[];
  intensity: Float64Array | number[];
  role: BridgeRole;
  sourcePath?: string | null;
  metadata?: {
    wavelengthAngstrom?: number | null;
    frameIndex?: number | null;
    backgroundScale?: number | null;
    subtractedInDioptas?: boolean;
  };
}

export type DioptasToGlassureMessage =
  | {
      channel: "dioptas-glassure-bridge";
      version: 1;
      type: "dioptas:ping";
      requestId: string;
    }
  | {
      channel: "dioptas-glassure-bridge";
      version: 1;
      type: "dioptas:load-pattern";
      requestId: string;
      mode: BridgeMode;
      pattern: BridgePatternPayload;
      background?: BridgePatternPayload;
      clearBackground?: boolean;
    }
  | {
      channel: "dioptas-glassure-bridge";
      version: 1;
      type: "dioptas:load-batch";
      requestId: string;
      mode: "upsert" | "append";
      batchId: string;
      chunkIndex: number;
      totalChunks: number;
      patterns: BridgePatternPayload[];
    };

export type GlassureToDioptasMessage =
  | {
      channel: "dioptas-glassure-bridge";
      version: 1;
      type: "glassure:ready";
      instanceId: string;
      mode: "jupyter" | "web";
    }
  | {
      channel: "dioptas-glassure-bridge";
      version: 1;
      type: "glassure:closing";
      instanceId: string;
    }
  | {
      channel: "dioptas-glassure-bridge";
      version: 1;
      type: "glassure:ack";
      requestId: string;
      ok: boolean;
      error?: string;
    };

export interface CompactHashImportPayload {
  v: 1;
  m: "upsert" | "append";
  p: {
    id: string;
    name: string;
    q: number[];
    y: number[];
    role: BridgeRole;
    wl?: number | null;
  };
  b?: {
    id: string;
    name: string;
    q: number[];
    y: number[];
    wl?: number | null;
  };
}

export type GlassureIntegrationMode = "auto" | "web" | "custom" | "disabled";

export interface GlassureSettings {
  mode: GlassureIntegrationMode;
  customUrl: string;
  includeBackgroundInSync: boolean;
}

export const DEFAULT_GLASSURE_SETTINGS: GlassureSettings = {
  mode: "auto",
  customUrl: "",
  includeBackgroundInSync: false,
};

export type GlassureTransportKind = "same-origin" | "cross-origin";

export interface ResolvedGlassureTarget {
  available: boolean;
  transport: GlassureTransportKind | null;
  targetUrl: string | null;
  targetOrigin: string | null;
}

export interface BroadcastChannelLike {
  onmessage: ((event: MessageEvent) => void) | null;
  postMessage(message: unknown): void;
  close(): void;
}

export interface WindowProxyLike {
  readonly closed: boolean;
  postMessage(message: unknown, targetOrigin: string): void;
}

export interface GlassureBridgeEnvironment {
  isTauri: () => boolean;
  locationHref: () => string;
  healthUrl: () => string | null;
  glassureAutoUrl: () => string | null;
  bootstrapGlassureUrl?: () => string | null;
  fetch: (url: string) => Promise<{
    ok: boolean;
    json: () => Promise<unknown>;
  }>;
  openWindow: (url: string, target: string) => WindowProxyLike | null;
  createBroadcastChannel: (name: string) => BroadcastChannelLike | null;
  addWindowMessageListener: (
    listener: (event: MessageEvent) => void,
  ) => () => void;
  storage: Pick<Storage, "getItem" | "setItem"> | null;
  randomUUID: () => string;
  sameOriginAckTimeoutMs: number;
  sameOriginReadyTimeoutMs: number;
  crossOriginReadyTimeoutMs: number;
  crossOriginAckTimeoutMs: number;
  crossOriginPingIntervalMs?: number;
}

export interface GlassureBridgeSnapshot {
  available: boolean;
  transport: GlassureTransportKind | null;
  targetUrl: string | null;
  liveCount: number;
  crossOriginReady: boolean;
  discoveredUrl: string | null;
  settings: GlassureSettings;
}

export type GlassurePatternAction =
  "sample" | "background" | "sample-and-background" | "live";

export interface GlassureSendResult {
  ok: boolean;
  notice?: string;
  error?: string;
  urlLimitExceeded?: boolean;
  /** Auto-sync noticed live Glassure target disconnected. */
  disconnected?: boolean;
}

export interface GlassureBatchSendResult {
  ok: boolean;
  sentFrames?: number;
  notice?: string;
  error?: string;
}

function defaultUUID(): string {
  if (
    typeof crypto !== "undefined" &&
    typeof crypto.randomUUID === "function"
  ) {
    return crypto.randomUUID();
  }
  return `dioptas-${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

const RFC3986_SAFE_URI_RE = /^[A-Za-z0-9\-._~:/?#[\]@!&()*+,;=%]+$/;

function hasValidPercentEscapes(uri: string): boolean {
  for (let i = 0; i < uri.length; i++) {
    if (uri.charCodeAt(i) === 0x25) {
      const hex = uri.slice(i + 1, i + 3);
      if (!/^[0-9A-Fa-f]{2}$/.test(hex)) {
        return false;
      }
      i += 2;
    }
  }
  return true;
}

function validPublicDnsHost(hostname: string): boolean {
  if (!hostname || hostname.includes("[") || hostname.includes("]")) {
    return false;
  }
  // Reject IPv4 and pure integer/hex host encodings such as 2130706433.
  if (/^\d+(?:\.\d+)*$/.test(hostname) || /^0x[\da-f]+$/i.test(hostname)) {
    return false;
  }
  const labels = hostname.split(".");
  if (labels.length < 2) return false;
  for (const label of labels) {
    if (
      !label ||
      label.length > 63 ||
      !/^[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?$/.test(label)
    ) {
      return false;
    }
  }
  const tld = labels[labels.length - 1]!.toLowerCase();
  if (tld.length < 2 || !/[a-z]/.test(tld)) return false;
  return !["local", "localhost", "internal", "arpa"].includes(tld);
}

/**
 * Strictly validate target URLs per RFC 3986 and origin policy:
 * - Rejects whitespace, control chars, quotes, brackets/braces, `$`, invalid `%` escapes
 * - Rejects credentials (`@`), leading-zero / zero / out-of-range ports
 * - Allows only public DNS `https://` hosts or loopback `http://localhost` / `http://127.0.0.1`
 */
export function normalizeGlassureUrl(raw: string): URL | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > DESKTOP_MAX_URL_LENGTH) return null;
  if (!RFC3986_SAFE_URI_RE.test(trimmed)) return null;
  if (!hasValidPercentEscapes(trimmed)) return null;

  const schemeEnd = trimmed.indexOf("://");
  if (schemeEnd < 0) return null;
  const scheme = trimmed.slice(0, schemeEnd).toLowerCase();
  if (scheme !== "https" && scheme !== "http") return null;

  const rest = trimmed.slice(schemeEnd + 3);
  const authorityEnd = rest.search(/[/?#]/);
  const authority = authorityEnd < 0 ? rest : rest.slice(0, authorityEnd);
  if (!authority || authority.includes("@")) return null;

  const colonIdx = authority.indexOf(":");
  if (colonIdx >= 0) {
    if (authority.indexOf(":", colonIdx + 1) >= 0) return null;
    const rawPort = authority.slice(colonIdx + 1);
    if (!/^[1-9]\d{0,4}$/.test(rawPort)) return null;
    const portNum = Number(rawPort);
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      return null;
    }
  }

  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (url.username || url.password) return null;
  if (url.protocol === "https:") {
    return validPublicDnsHost(url.hostname) ? url : null;
  }
  if (url.protocol === "http:") {
    const host = url.hostname.toLowerCase();
    return host === "localhost" || host === "127.0.0.1" ? url : null;
  }
  return null;
}

/**
 * Resolve a host-injected `glassureUrl` (from `window.__DIOPTAS_WEB__.glassureUrl`)
 * against the browser's current URL. When Dioptas itself is served through a
 * JupyterHub `.../proxy/<port>/` path and the configured Glassure URL points at
 * a loopback port (`http://127.0.0.1:<port>/...`), automatically rewrite it to
 * the sibling same-origin `.../proxy/<port>/...` path so both JupyterHub and
 * direct-localhost access work from the same paired launcher.
 */
export function resolveBootstrapGlassureUrl(
  rawUrl: string | null | undefined,
  locationHref: string,
): URL | null {
  const trimmed = (rawUrl ?? "").trim();
  if (!trimmed) return null;

  let loc: URL;
  try {
    loc = new URL(locationHref);
  } catch {
    return normalizeGlassureUrl(trimmed);
  }

  let resolved: URL;
  try {
    const base = new URL(loc.href);
    if (!base.pathname.endsWith("/") && !base.pathname.endsWith(".html")) {
      base.pathname += "/";
    }
    resolved = new URL(trimmed, base);
  } catch {
    return null;
  }

  const proxyMatch = loc.pathname.match(/^(.*\/proxy\/)\d+(?:\/|$)/);
  const hostLower = resolved.hostname.toLowerCase();
  if (
    proxyMatch &&
    (hostLower === "127.0.0.1" || hostLower === "localhost") &&
    resolved.port
  ) {
    const subPath = resolved.pathname.replace(/^\/+/, "");
    const rewritten = new URL(
      `${proxyMatch[1]}${resolved.port}/${subPath}${resolved.search}${resolved.hash}`,
      loc.origin,
    );
    return normalizeGlassureUrl(rewritten.href);
  }

  return normalizeGlassureUrl(resolved.href);
}

export function withBridgeQueryParam(targetUrl: string): string {
  const url = new URL(targetUrl);
  url.searchParams.set("bridge", "1");
  return url.href;
}

export function toBase64Url(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  const encoded = btoa(binary);
  return encoded.replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/u, "");
}

export async function gzipJson(jsonText: string): Promise<Uint8Array> {
  if (typeof CompressionStream === "undefined") {
    throw new Error(
      "Compressed single-URL export requires CompressionStream('gzip') support in this browser.",
    );
  }
  const raw = new TextEncoder().encode(jsonText);
  const stream = new Blob([raw])
    .stream()
    .pipeThrough(new CompressionStream("gzip"));
  const compressed = new Uint8Array(await new Response(stream).arrayBuffer());
  return compressed;
}

export function buildCompactHashPayload(
  mode: "upsert" | "append",
  pattern: BridgePatternPayload,
  background?: BridgePatternPayload,
): CompactHashImportPayload {
  return {
    v: 1,
    m: mode,
    p: {
      id: pattern.id,
      name: pattern.name,
      q: Array.from(pattern.q),
      y: Array.from(pattern.intensity),
      role: pattern.role,
      ...(pattern.metadata?.wavelengthAngstrom != null
        ? { wl: pattern.metadata.wavelengthAngstrom }
        : {}),
    },
    ...(background
      ? {
          b: {
            id: background.id,
            name: background.name,
            q: Array.from(background.q),
            y: Array.from(background.intensity),
            ...(background.metadata?.wavelengthAngstrom != null
              ? { wl: background.metadata.wavelengthAngstrom }
              : {}),
          },
        }
      : {}),
  };
}

export async function encodeCompactHashImportUrl(
  baseUrl: string,
  payload: CompactHashImportPayload,
): Promise<string> {
  const normalized = normalizeGlassureUrl(baseUrl);
  if (!normalized) {
    throw new Error("Invalid Glassure URL.");
  }
  const compressed = await gzipJson(JSON.stringify(payload));
  const encoded = toBase64Url(compressed);
  normalized.hash = `import=${encoded}`;
  const href = normalized.href;
  if (href.length > DESKTOP_MAX_URL_LENGTH) {
    throw new DesktopUrlLimitError(DESKTOP_URL_LIMIT_NOTICE);
  }
  return href;
}

export class DesktopUrlLimitError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "DesktopUrlLimitError";
  }
}

export function buildSamplePatternPayload(
  result: GlassurePatternsResult,
  options: { role: BridgeRole; live?: boolean; unsubtracted?: boolean },
): BridgePatternPayload {
  const curve = options.unsubtracted
    ? result.unsubtractedSample
    : result.sample;
  const key = result.sourcePath ?? result.name;
  const frame = result.frameIndex ?? 0;
  const id = options.live
    ? "dioptas-live"
    : options.role === "background"
      ? `dioptas:bkg:${key}#${frame}`
      : options.unsubtracted
        ? `dioptas:raw-sample:${key}#${frame}`
        : `dioptas:sample:${key}#${frame}`;
  const subtractedInDioptas = options.unsubtracted
    ? false
    : result.backgroundKind !== "none";
  return {
    id,
    name: result.name,
    q: Float64Array.from(curve.q),
    intensity: Float64Array.from(curve.intensity),
    role: options.role,
    sourcePath: result.sourcePath ?? null,
    metadata: {
      wavelengthAngstrom: result.wavelengthAngstrom ?? null,
      frameIndex: result.frameIndex ?? null,
      backgroundScale: result.backgroundScale ?? null,
      subtractedInDioptas,
    },
  };
}

export function buildPairedBackgroundPayload(
  result: GlassurePatternsResult,
  live = false,
): BridgePatternPayload | undefined {
  if (!result.background) return undefined;
  const bgKey = result.backgroundName ?? result.sourcePath ?? result.name;
  return {
    id: live ? "dioptas-live-bkg" : `dioptas:bkg:${bgKey}`,
    name: result.backgroundName ?? `${result.name} (background)`,
    q: Float64Array.from(result.background.q),
    intensity: Float64Array.from(result.background.intensity),
    role: "background",
    sourcePath: null,
    metadata: {
      wavelengthAngstrom: result.wavelengthAngstrom ?? null,
      frameIndex: null,
      backgroundScale: result.backgroundScale ?? null,
      subtractedInDioptas: false,
    },
  };
}

export function buildBatchFramePayload(
  chunkQ: Float64Array,
  frame: BatchGlassureFrame,
  chunk: BatchGlassureProfilesResult,
): BridgePatternPayload {
  const batchScope = chunk.exportName?.trim() || "active";
  return {
    id: `dioptas:batch:${batchScope}:${frame.sourcePath ?? frame.name}#${frame.index}`,
    name: frame.name,
    q: chunkQ,
    intensity: decodeF64Slice(frame.intensity),
    role: "sample",
    sourcePath: frame.sourcePath ?? null,
    metadata: {
      wavelengthAngstrom: chunk.wavelengthAngstrom ?? null,
      frameIndex: frame.frameIndex ?? null,
      backgroundScale: null,
      subtractedInDioptas: chunk.batchBackgroundApplied,
    },
  };
}

export function adaptiveBatchChunkSize(binCount?: number | null): number {
  if (!binCount || !Number.isFinite(binCount) || binCount <= 0) {
    return BATCH_GLASSURE_CHUNK_SIZE;
  }
  const bytesPerFrame = Math.max(8, Math.trunc(binCount) * 8);
  return Math.max(
    1,
    Math.min(
      BATCH_GLASSURE_CHUNK_SIZE,
      Math.floor((32 * 1024 * 1024) / bytesPerFrame),
    ),
  );
}

export function canSendPatternToGlassure(
  state: State | null,
  hasPattern: boolean,
  patternUnit?: Unit | null,
): boolean {
  if (!state) return false;
  if (state.combination?.patterns) {
    return Boolean(state.combination.ready);
  }
  const hasAnyCurve = hasPattern || Boolean(state.integration.patternName);
  if (!hasAnyCurve) return false;
  if (state.calibrated) return true;
  return (
    (Boolean(state.integration.patternPath) || !state.hasImage) &&
    (patternUnit ?? state.unit) !== "2th_deg"
  );
}

export function hasActiveGlassureBackground(state: State | null): boolean {
  if (!state) return false;
  const imageBackgroundEnabled =
    Boolean(state.integration.imageBackground.filename) &&
    (state.integration.imageBackground.enabled ?? true);
  if (state.combination?.patterns) {
    return state.combination.anyImageBackground !== undefined
      ? Boolean(state.combination.anyImageBackground)
      : imageBackgroundEnabled;
  }
  const isImportedPattern = Boolean(state.integration.patternPath);
  const has2dBackground = !isImportedPattern && imageBackgroundEnabled;
  const has1dBackground =
    Boolean(state.integration.patternBackground.enabled) ||
    Boolean(state.integration.patternBackground.overlay) ||
    Boolean(state.integration.overlays.some((overlay) => overlay.background));
  return has2dBackground || has1dBackground;
}

export function readGlassureSettings(
  storage: Pick<Storage, "getItem"> | null,
): GlassureSettings {
  if (!storage) return { ...DEFAULT_GLASSURE_SETTINGS };
  try {
    const raw = storage.getItem(GLASSURE_SETTINGS_KEY);
    if (!raw) return { ...DEFAULT_GLASSURE_SETTINGS };
    const parsed = JSON.parse(raw) as Partial<GlassureSettings>;
    const mode: GlassureIntegrationMode =
      parsed.mode === "auto" ||
      parsed.mode === "web" ||
      parsed.mode === "custom" ||
      parsed.mode === "disabled"
        ? parsed.mode
        : "auto";
    return {
      mode,
      customUrl: typeof parsed.customUrl === "string" ? parsed.customUrl : "",
      includeBackgroundInSync: Boolean(parsed.includeBackgroundInSync),
    };
  } catch {
    return { ...DEFAULT_GLASSURE_SETTINGS };
  }
}

export function writeGlassureSettings(
  storage: Pick<Storage, "setItem"> | null,
  settings: GlassureSettings,
) {
  if (!storage) return;
  try {
    storage.setItem(GLASSURE_SETTINGS_KEY, JSON.stringify(settings));
  } catch {
    /* Storage quota / private mode should not break settings UI. */
  }
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function isGlassureInboundMessage(
  value: unknown,
): value is GlassureToDioptasMessage {
  if (!value || typeof value !== "object") return false;
  const msg = value as Record<string, unknown>;
  if (
    msg.channel !== GLASSURE_BRIDGE_CHANNEL ||
    msg.version !== GLASSURE_BRIDGE_VERSION ||
    typeof msg.type !== "string"
  ) {
    return false;
  }
  if (msg.type === "glassure:ready") {
    return (
      isNonEmptyString(msg.instanceId) &&
      (msg.mode === "jupyter" || msg.mode === "web")
    );
  }
  if (msg.type === "glassure:closing") {
    return isNonEmptyString(msg.instanceId);
  }
  if (msg.type === "glassure:ack") {
    return (
      isNonEmptyString(msg.requestId) &&
      typeof msg.ok === "boolean" &&
      (msg.error === undefined || typeof msg.error === "string")
    );
  }
  return false;
}

function locationOriginOf(href: string): string | null {
  try {
    const url = new URL(href);
    return url.origin === "null" ? null : url.origin;
  } catch {
    return null;
  }
}

type ReadyWaiter = {
  resolve: () => void;
  reject: (err: Error) => void;
  cleanup: () => void;
  expectedOrigin: string | null;
  epoch: number;
};

type AckWaiter = {
  resolve: (
    msg: Extract<GlassureToDioptasMessage, { type: "glassure:ack" }>,
  ) => void;
  reject: (err: Error) => void;
  cleanup: () => void;
  expectedOrigin: string | null;
  epoch: number;
};

export class GlassureBridgeClient {
  private env: GlassureBridgeEnvironment;
  private settings: GlassureSettings;
  private discoveredUrl: string | null = null;
  private liveTabs = new Set<string>();
  private channel: BroadcastChannelLike | null = null;
  private removeWindowListener: (() => void) | null = null;
  private crossOriginWindow: WindowProxyLike | null = null;
  private crossOriginReady = false;
  private crossOriginOrigin: string | null = null;
  private readyWaiters = new Set<ReadyWaiter>();
  private ackWaiters = new Map<string, AckWaiter>();
  private listeners = new Set<(snapshot: GlassureBridgeSnapshot) => void>();
  private closeListeners = new Set<() => void>();
  private probing: Promise<boolean> | null = null;
  private awaitingLiveConnect = false;
  private sessionEpoch = 0;
  private disposed = false;

  constructor(env: GlassureBridgeEnvironment) {
    this.env = env;
    this.settings = readGlassureSettings(env.storage);
    if (!this.env.isTauri()) {
      this.setupTransport();
      if (this.settings.mode === "auto" && !this.resolveBootstrapTarget()) {
        void this.probeJupyterHealth();
      }
    }
  }

  private resolveBootstrapTarget(): URL | null {
    const raw = this.env.bootstrapGlassureUrl?.();
    if (!raw) return null;
    return resolveBootstrapGlassureUrl(raw, this.env.locationHref());
  }

  getSnapshot(): GlassureBridgeSnapshot {
    const resolved = this.resolveTarget();
    return {
      available: resolved.available,
      transport: resolved.transport,
      targetUrl: resolved.targetUrl,
      liveCount: this.liveTabs.size,
      crossOriginReady:
        resolved.transport === "cross-origin" &&
        this.crossOriginReady &&
        Boolean(this.crossOriginWindow && !this.crossOriginWindow.closed),
      discoveredUrl: this.discoveredUrl,
      settings: this.settings,
    };
  }

  subscribe(listener: (snapshot: GlassureBridgeSnapshot) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  onDisconnect(listener: () => void): () => void {
    this.closeListeners.add(listener);
    return () => {
      this.closeListeners.delete(listener);
    };
  }

  private emit() {
    if (this.disposed) return;
    const snapshot = this.getSnapshot();
    for (const listener of this.listeners) {
      listener(snapshot);
    }
  }

  private emitDisconnected() {
    if (this.disposed) return;
    for (const listener of this.closeListeners) {
      listener();
    }
  }

  resolveTarget(): ResolvedGlassureTarget {
    if (this.env.isTauri() || this.settings.mode === "disabled") {
      return {
        available: false,
        transport: null,
        targetUrl: null,
        targetOrigin: null,
      };
    }
    const currentOrigin = locationOriginOf(this.env.locationHref());
    if (this.settings.mode === "web" || this.settings.mode === "custom") {
      const raw =
        this.settings.mode === "web"
          ? GLASSURE_HOSTED_URL
          : this.settings.customUrl;
      const parsed = normalizeGlassureUrl(raw);
      if (!parsed) {
        return {
          available: false,
          transport: null,
          targetUrl: null,
          targetOrigin: null,
        };
      }
      const transport: GlassureTransportKind =
        currentOrigin !== null && parsed.origin === currentOrigin
          ? "same-origin"
          : "cross-origin";
      return {
        available: true,
        transport,
        targetUrl: parsed.href,
        targetOrigin: parsed.origin,
      };
    }

    // Auto (JupyterLab / paired launcher / same-origin live tab) mode:
    const bootstrapUrl = this.resolveBootstrapTarget();
    const bootstrapSameOrigin =
      bootstrapUrl !== null &&
      currentOrigin !== null &&
      bootstrapUrl.origin === currentOrigin;
    if (this.discoveredUrl !== null || this.liveTabs.size > 0) {
      return {
        available: true,
        transport: "same-origin",
        targetUrl:
          this.discoveredUrl ?? (bootstrapSameOrigin ? bootstrapUrl.href : null),
        targetOrigin: currentOrigin,
      };
    }
    if (bootstrapUrl !== null) {
      return {
        available: true,
        transport: bootstrapSameOrigin ? "same-origin" : "cross-origin",
        targetUrl: bootstrapUrl.href,
        targetOrigin: bootstrapUrl.origin,
      };
    }
    return {
      available: false,
      transport: null,
      targetUrl: null,
      targetOrigin: null,
    };
  }

  private setupTransport() {
    this.teardownTransport();
    if (this.env.isTauri() || this.settings.mode === "disabled") {
      return;
    }
    const resolved = this.resolveTarget();
    const needsSameOriginChannel =
      this.settings.mode === "auto" || resolved.transport === "same-origin";

    if (needsSameOriginChannel) {
      this.channel = this.env.createBroadcastChannel(GLASSURE_BRIDGE_CHANNEL);
      if (this.channel) {
        this.channel.onmessage = (event) =>
          this.handleBroadcastMessage(event.data);
        try {
          const ping: DioptasToGlassureMessage = {
            channel: GLASSURE_BRIDGE_CHANNEL,
            version: GLASSURE_BRIDGE_VERSION,
            type: "dioptas:ping",
            requestId: this.env.randomUUID(),
          };
          this.channel.postMessage(ping);
        } catch {
          /* BroadcastChannel optional in restricted origins. */
        }
      }
    }

    if (resolved.transport === "cross-origin") {
      this.removeWindowListener = this.env.addWindowMessageListener((event) =>
        this.handleWindowMessage(event),
      );
    }
  }

  private teardownTransport() {
    if (this.channel) {
      this.channel.onmessage = null;
      try {
        this.channel.close();
      } catch {
        /* Ignore close errors on teardown. */
      }
      this.channel = null;
    }
    if (this.removeWindowListener) {
      this.removeWindowListener();
      this.removeWindowListener = null;
    }
  }

  private rejectAllWaiters(reason: string) {
    for (const waiter of [...this.readyWaiters]) {
      waiter.cleanup();
      waiter.reject(new Error(reason));
    }
    this.readyWaiters.clear();
    for (const waiter of [...this.ackWaiters.values()]) {
      waiter.cleanup();
      waiter.reject(new Error(reason));
    }
    this.ackWaiters.clear();
  }

  private resetCrossOriginState() {
    this.crossOriginWindow = null;
    this.crossOriginReady = false;
    this.crossOriginOrigin = null;
    this.awaitingLiveConnect = false;
  }

  dispose() {
    this.disposed = true;
    this.sessionEpoch += 1;
    this.teardownTransport();
    this.resetCrossOriginState();
    this.liveTabs.clear();
    this.rejectAllWaiters("Glassure bridge disposed.");
    this.listeners.clear();
    this.closeListeners.clear();
  }

  updateSettings(patch: Partial<GlassureSettings>) {
    if (this.disposed) return;
    const prevMode = this.settings.mode;
    const prevCustom = this.settings.customUrl;
    this.settings = { ...this.settings, ...patch };
    writeGlassureSettings(this.env.storage, this.settings);
    if (
      !this.env.isTauri() &&
      (prevMode !== this.settings.mode ||
        prevCustom !== this.settings.customUrl)
    ) {
      this.sessionEpoch += 1;
      this.resetCrossOriginState();
      this.rejectAllWaiters("Glassure target settings changed.");
      if (this.settings.mode === "disabled") {
        this.liveTabs.clear();
        this.teardownTransport();
      } else {
        this.setupTransport();
        if (this.settings.mode === "auto" && !this.resolveBootstrapTarget()) {
          void this.probeJupyterHealth();
        }
      }
    }
    this.emit();
  }

  syncExternalStorage() {
    if (this.disposed) return;
    const next = readGlassureSettings(this.env.storage);
    if (
      next.mode !== this.settings.mode ||
      next.customUrl !== this.settings.customUrl ||
      next.includeBackgroundInSync !== this.settings.includeBackgroundInSync
    ) {
      this.updateSettings(next);
    }
  }

  async probeJupyterHealth(): Promise<boolean> {
    if (this.env.isTauri() || this.settings.mode === "disabled") {
      this.discoveredUrl = null;
      this.emit();
      return false;
    }
    if (this.probing) return this.probing;
    const healthUrl = this.env.healthUrl();
    const autoUrl = this.env.glassureAutoUrl();
    if (!healthUrl || !autoUrl) {
      this.discoveredUrl = null;
      this.emit();
      return false;
    }
    this.probing = (async () => {
      try {
        const res = await this.env.fetch(healthUrl);
        if (!res.ok) {
          this.discoveredUrl = null;
          return false;
        }
        const body = (await res.json()) as Record<string, unknown> | null;
        if (body && body.ok === true && body.app === "glassure") {
          this.discoveredUrl = autoUrl;
          return true;
        }
        this.discoveredUrl = null;
        return false;
      } catch {
        this.discoveredUrl = null;
        return false;
      } finally {
        this.probing = null;
        if (!this.disposed) this.emit();
      }
    })();
    return this.probing;
  }

  /**
   * Synchronously check / open Glassure target during a direct click handler so
   * popup blockers never fire after awaiting readiness or backend RPCs.
   */
  prepareLiveTabOnUserClick(): { ok: boolean; error?: string } {
    const resolved = this.resolveTarget();
    if (!resolved.available || !resolved.transport) {
      return { ok: false, error: "Glassure integration is not available." };
    }
    if (resolved.transport === "same-origin") {
      if (this.liveTabs.size > 0) {
        this.awaitingLiveConnect = false;
        return { ok: true };
      }
      if (!resolved.targetUrl) {
        return { ok: false, error: "No Glassure URL available to open." };
      }
      const win = this.env.openWindow(resolved.targetUrl, GLASSURE_WINDOW_NAME);
      if (!win) {
        return {
          ok: false,
          error:
            "Browser blocked opening the Glassure tab. Allow popups for this site and try again.",
        };
      }
      this.awaitingLiveConnect = true;
      return { ok: true };
    }
    if (resolved.transport === "cross-origin") {
      if (
        this.crossOriginWindow &&
        !this.crossOriginWindow.closed &&
        this.crossOriginOrigin === resolved.targetOrigin
      ) {
        this.awaitingLiveConnect = !this.crossOriginReady;
        return { ok: true };
      }
      this.crossOriginReady = false;
      this.crossOriginOrigin = resolved.targetOrigin;
      const win = this.env.openWindow(
        withBridgeQueryParam(resolved.targetUrl!),
        GLASSURE_WINDOW_NAME,
      );
      if (!win) {
        this.crossOriginWindow = null;
        this.crossOriginOrigin = null;
        return {
          ok: false,
          error:
            "Browser blocked opening Glassure. Allow popups for this site and try again.",
        };
      }
      this.crossOriginWindow = win;
      this.awaitingLiveConnect = true;
      return { ok: true };
    }
    return { ok: true };
  }

  isLiveConnected(): boolean {
    const resolved = this.resolveTarget();
    if (!resolved.available) return false;
    if (resolved.transport === "same-origin") return this.liveTabs.size > 0;
    if (resolved.transport === "cross-origin") {
      return Boolean(
        this.crossOriginWindow &&
        !this.crossOriginWindow.closed &&
        this.crossOriginReady,
      );
    }
    return false;
  }

  private handleBroadcastMessage(data: unknown) {
    if (!isGlassureInboundMessage(data)) return;
    if (data.type === "glassure:ready") {
      this.awaitingLiveConnect = false;
      this.liveTabs.add(data.instanceId);
      for (const waiter of [...this.readyWaiters]) {
        if (waiter.expectedOrigin === null) {
          waiter.cleanup();
          waiter.resolve();
        }
      }
      this.emit();
    } else if (data.type === "glassure:closing") {
      const removed = this.liveTabs.delete(data.instanceId);
      if (removed) {
        if (this.liveTabs.size === 0) {
          this.awaitingLiveConnect = false;
          this.emitDisconnected();
        }
        this.emit();
      }
    } else if (data.type === "glassure:ack") {
      const waiter = this.ackWaiters.get(data.requestId);
      if (waiter && waiter.expectedOrigin === null) {
        waiter.cleanup();
        waiter.resolve(data);
      }
    }
  }

  private handleWindowMessage(event: MessageEvent) {
    if (!this.crossOriginOrigin || event.origin !== this.crossOriginOrigin) {
      return;
    }
    if (!this.crossOriginWindow || event.source !== this.crossOriginWindow) {
      return;
    }
    if (!isGlassureInboundMessage(event.data)) return;
    const msg = event.data;
    if (msg.type === "glassure:ready") {
      this.crossOriginReady = true;
      this.awaitingLiveConnect = false;
      for (const waiter of [...this.readyWaiters]) {
        if (waiter.expectedOrigin === event.origin) {
          waiter.cleanup();
          waiter.resolve();
        }
      }
      this.emit();
    } else if (msg.type === "glassure:closing") {
      this.resetCrossOriginState();
      this.emit();
      this.emitDisconnected();
    } else if (msg.type === "glassure:ack") {
      const waiter = this.ackWaiters.get(msg.requestId);
      if (waiter && waiter.expectedOrigin === event.origin) {
        waiter.cleanup();
        waiter.resolve(msg);
      }
    }
  }

  private waitForReady(
    transport: "same-origin" | "cross-origin",
    expectedOrigin: string | null,
    timeoutMs: number,
    epoch: number,
  ): Promise<void> {
    if (epoch !== this.sessionEpoch || this.disposed) {
      return Promise.reject(new Error("Glassure session invalidated."));
    }
    if (transport === "same-origin" && this.liveTabs.size > 0) {
      return Promise.resolve();
    }
    if (
      transport === "cross-origin" &&
      this.crossOriginReady &&
      this.crossOriginOrigin === expectedOrigin &&
      this.crossOriginWindow &&
      !this.crossOriginWindow.closed
    ) {
      return Promise.resolve();
    }
    return new Promise((resolve, reject) => {
      const originFilter = transport === "same-origin" ? null : expectedOrigin;
      let timer: ReturnType<typeof setTimeout> | null = null;
      let pingInterval: ReturnType<typeof setInterval> | null = null;

      const waiter: ReadyWaiter = {
        expectedOrigin: originFilter,
        epoch,
        resolve,
        reject,
        cleanup: () => {
          if (timer) {
            clearTimeout(timer);
            timer = null;
          }
          if (pingInterval) {
            clearInterval(pingInterval);
            pingInterval = null;
          }
          this.readyWaiters.delete(waiter);
        },
      };

      const sendCrossOriginPing = () => {
        if (this.disposed || epoch !== this.sessionEpoch) {
          waiter.cleanup();
          reject(new Error("Glassure session invalidated."));
          return;
        }
        if (
          !this.crossOriginWindow ||
          this.crossOriginWindow.closed ||
          !expectedOrigin
        ) {
          waiter.cleanup();
          this.resetCrossOriginState();
          this.emit();
          this.emitDisconnected();
          reject(
            new Error("Glassure window was closed before becoming ready."),
          );
          return;
        }
        try {
          const ping: DioptasToGlassureMessage = {
            channel: GLASSURE_BRIDGE_CHANNEL,
            version: GLASSURE_BRIDGE_VERSION,
            type: "dioptas:ping",
            requestId: this.env.randomUUID(),
          };
          this.crossOriginWindow.postMessage(ping, expectedOrigin);
        } catch {
          /* Ignore postMessage failures while child is navigating. */
        }
      };

      timer = setTimeout(() => {
        waiter.cleanup();
        this.awaitingLiveConnect = false;
        if (transport === "cross-origin") {
          this.resetCrossOriginState();
          this.emit();
          this.emitDisconnected();
        }
        reject(
          new Error(
            transport === "cross-origin"
              ? "Timed out waiting for Glassure window to authorize origin and become ready."
              : "Timed out waiting for the new Glassure tab to finish loading.",
          ),
        );
      }, timeoutMs);

      this.readyWaiters.add(waiter);
      if (transport === "cross-origin") {
        sendCrossOriginPing();
        const intervalMs =
          this.env.crossOriginPingIntervalMs ?? CROSS_ORIGIN_PING_INTERVAL_MS;
        pingInterval = setInterval(sendCrossOriginPing, intervalMs);
      }
    });
  }

  private async postAndAwaitAck(
    transport: "same-origin" | "cross-origin",
    targetOrigin: string | null,
    message: Extract<
      DioptasToGlassureMessage,
      { type: "dioptas:load-pattern" | "dioptas:load-batch" }
    >,
    epoch: number,
  ): Promise<void> {
    if (epoch !== this.sessionEpoch || this.disposed) {
      throw new Error("Glassure session invalidated.");
    }
    const expectedOrigin = transport === "same-origin" ? null : targetOrigin;
    const timeoutMs =
      transport === "same-origin"
        ? this.env.sameOriginAckTimeoutMs
        : this.env.crossOriginAckTimeoutMs;
    const ackPromise = new Promise<
      Extract<GlassureToDioptasMessage, { type: "glassure:ack" }>
    >((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | null = null;
      const waiter: AckWaiter = {
        expectedOrigin,
        epoch,
        resolve,
        reject,
        cleanup: () => {
          if (timer) {
            clearTimeout(timer);
            timer = null;
          }
          this.ackWaiters.delete(message.requestId);
        },
      };
      timer = setTimeout(() => {
        waiter.cleanup();
        this.awaitingLiveConnect = false;
        if (transport === "same-origin") {
          this.liveTabs.clear();
          try {
            this.channel?.postMessage({
              channel: GLASSURE_BRIDGE_CHANNEL,
              version: GLASSURE_BRIDGE_VERSION,
              type: "dioptas:ping",
              requestId: this.env.randomUUID(),
            } satisfies DioptasToGlassureMessage);
          } catch {
            /* Ignore ping errors after ack timeout. */
          }
          this.emit();
        } else {
          if (!this.crossOriginWindow || this.crossOriginWindow.closed) {
            this.resetCrossOriginState();
          } else {
            this.crossOriginReady = false;
            this.awaitingLiveConnect = false;
          }
          this.emit();
          this.emitDisconnected();
        }
        reject(
          new Error(
            "Glassure tab did not acknowledge the transfer (it may have been closed). Click Send again to reconnect.",
          ),
        );
      }, timeoutMs);
      this.ackWaiters.set(message.requestId, waiter);
    });

    try {
      if (transport === "same-origin") {
        if (!this.channel) {
          throw new Error("BroadcastChannel is unavailable in this browser.");
        }
        this.channel.postMessage(message);
      } else {
        if (
          !this.crossOriginWindow ||
          this.crossOriginWindow.closed ||
          !targetOrigin
        ) {
          this.ackWaiters.get(message.requestId)?.cleanup();
          this.resetCrossOriginState();
          this.emit();
          this.emitDisconnected();
          throw new Error("Glassure window was closed before receiving data.");
        }
        this.crossOriginWindow.postMessage(message, targetOrigin);
      }
    } catch (err) {
      this.ackWaiters.get(message.requestId)?.cleanup();
      throw err;
    }

    const ack = await ackPromise;
    if (!ack.ok) {
      throw new Error(ack.error || "Glassure rejected the transferred data.");
    }
  }

  /**
   * Sends a sample, background, sample+background, or live pattern to Glassure.
   * For user-triggered sends, opens the target tab SYNCHRONOUSLY before awaiting
   * readiness so popup blockers never trigger, and awaits readiness before
   * fetching so newly booted Glassure tabs always receive the freshest pattern.
   */
  async sendPattern({
    fetchPatterns,
    action,
  }: {
    fetchPatterns: (
      includeBackground: boolean,
    ) => Promise<GlassurePatternsResult>;
    action: GlassurePatternAction;
  }): Promise<GlassureSendResult> {
    if (this.env.isTauri()) {
      return {
        ok: false,
        error:
          "Glassure integration is only available in Dioptas Web and JupyterLab.",
      };
    }
    const resolved = this.resolveTarget();
    if (!resolved.available || !resolved.transport) {
      return { ok: false, error: "Glassure integration is not available." };
    }
    const epoch = this.sessionEpoch;
    const transport = resolved.transport;
    const isLive = action === "live";
    const includeBg =
      action === "sample-and-background" ||
      (isLive && this.settings.includeBackgroundInSync);

    if (!isLive) {
      const openRes = this.prepareLiveTabOnUserClick();
      if (!openRes.ok) {
        return { ok: false, error: openRes.error };
      }
    } else if (
      transport === "cross-origin" &&
      (!this.crossOriginWindow || this.crossOriginWindow.closed)
    ) {
      this.resetCrossOriginState();
      this.emit();
      this.emitDisconnected();
      return {
        ok: false,
        disconnected: true,
        notice: "Glassure window closed; auto-sync paused.",
      };
    } else if (
      transport === "same-origin" &&
      this.liveTabs.size === 0 &&
      !this.awaitingLiveConnect
    ) {
      return {
        ok: false,
        disconnected: true,
        notice: "Glassure tab closed; auto-sync paused.",
      };
    }

    const readyTimeout =
      transport === "same-origin"
        ? this.env.sameOriginReadyTimeoutMs
        : this.env.crossOriginReadyTimeoutMs;

    try {
      await this.waitForReady(
        transport,
        resolved.targetOrigin,
        readyTimeout,
        epoch,
      );
      if (epoch !== this.sessionEpoch || this.disposed) {
        return { ok: false, disconnected: isLive };
      }
      const result = await fetchPatterns(includeBg);
      if (epoch !== this.sessionEpoch || this.disposed) {
        return { ok: false, disconnected: isLive };
      }
      const { pattern, background, clearBackground, mode, notice } =
        assemblePatternMessage(
          result,
          action,
          this.settings.includeBackgroundInSync,
        );
      const message: DioptasToGlassureMessage = {
        channel: GLASSURE_BRIDGE_CHANNEL,
        version: GLASSURE_BRIDGE_VERSION,
        type: "dioptas:load-pattern",
        requestId: this.env.randomUUID(),
        mode,
        pattern,
        ...(background ? { background } : {}),
        ...(clearBackground ? { clearBackground: true } : {}),
      };
      await this.postAndAwaitAck(
        transport,
        resolved.targetOrigin,
        message,
        epoch,
      );
      return { ok: true, notice };
    } catch (err) {
      if (isLive && (epoch !== this.sessionEpoch || !this.isLiveConnected())) {
        return {
          ok: false,
          disconnected: true,
          notice: "Glassure connection lost; auto-sync paused.",
        };
      }
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  async sendBatch({
    fetchChunk,
    onProgress,
    binCount,
  }: {
    fetchChunk: (
      startIndex: number,
      count: number,
    ) => Promise<BatchGlassureProfilesResult>;
    onProgress?: (sentFrames: number, totalFrames: number) => void;
    binCount?: number | null;
  }): Promise<GlassureBatchSendResult> {
    if (this.env.isTauri()) {
      return {
        ok: false,
        error:
          "Glassure integration is only available in Dioptas Web and JupyterLab.",
      };
    }
    const resolved = this.resolveTarget();
    if (!resolved.available || !resolved.transport) {
      return { ok: false, error: "Glassure integration is not available." };
    }
    const epoch = this.sessionEpoch;
    const transport = resolved.transport;
    const openRes = this.prepareLiveTabOnUserClick();
    if (!openRes.ok) {
      return { ok: false, error: openRes.error };
    }

    const readyTimeout =
      transport === "same-origin"
        ? this.env.sameOriginReadyTimeoutMs
        : this.env.crossOriginReadyTimeoutMs;

    try {
      await this.waitForReady(
        transport,
        resolved.targetOrigin,
        readyTimeout,
        epoch,
      );
      if (epoch !== this.sessionEpoch || this.disposed) {
        return {
          ok: false,
          error: "Glassure session changed during transfer.",
        };
      }

      const initialChunkSize = adaptiveBatchChunkSize(binCount);
      let firstChunk: BatchGlassureProfilesResult;
      try {
        firstChunk = await fetchChunk(0, initialChunkSize);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (binCount == null && initialChunkSize > 1 && /64 MiB/i.test(msg)) {
          firstChunk = await fetchChunk(0, 1);
        } else {
          throw err;
        }
      }
      if (epoch !== this.sessionEpoch || this.disposed) {
        return {
          ok: false,
          error: "Glassure session changed during transfer.",
        };
      }

      const batchId = this.env.randomUUID();
      const totalFrames = firstChunk.totalFrames;
      if (totalFrames === 0 || firstChunk.frames.length === 0) {
        return {
          ok: false,
          error: "No batch profiles available to send to Glassure.",
        };
      }
      if (totalFrames > MAX_BATCH_TOTAL_FRAMES) {
        return {
          ok: false,
          error: `Batch contains ${totalFrames} frames, which exceeds Glassure's ${MAX_BATCH_TOTAL_FRAMES}-profile streaming limit.`,
        };
      }

      const expectedBinCount = firstChunk.q.length;
      const chunkSize = adaptiveBatchChunkSize(expectedBinCount);
      let advertisedTotalChunks = Math.max(
        1,
        Math.ceil(totalFrames / chunkSize),
      );

      let chunk: BatchGlassureProfilesResult = firstChunk;
      let chunkIndex = 0;
      let sentFrames = 0;
      let nextOffset = 0;

      while (true) {
        if (epoch !== this.sessionEpoch || this.disposed) {
          return {
            ok: false,
            error: "Glassure session changed during transfer.",
          };
        }
        if (
          chunk.totalFrames !== totalFrames ||
          chunk.q.length !== expectedBinCount
        ) {
          return {
            ok: false,
            error:
              "Batch series changed while sending to Glassure; please resend.",
          };
        }
        const qF64 = Float64Array.from(chunk.q);
        const patterns = chunk.frames.map((frame) =>
          buildBatchFramePayload(qF64, frame, chunk),
        );
        const messageTotalChunks = chunk.hasMore
          ? (advertisedTotalChunks = Math.max(
              advertisedTotalChunks,
              chunkIndex + 2,
            ))
          : chunkIndex + 1;
        const message: DioptasToGlassureMessage = {
          channel: GLASSURE_BRIDGE_CHANNEL,
          version: GLASSURE_BRIDGE_VERSION,
          type: "dioptas:load-batch",
          requestId: this.env.randomUUID(),
          mode: "upsert",
          batchId,
          chunkIndex,
          totalChunks: messageTotalChunks,
          patterns,
        };
        await this.postAndAwaitAck(
          transport,
          resolved.targetOrigin,
          message,
          epoch,
        );
        sentFrames += patterns.length;
        nextOffset += chunk.frames.length;
        onProgress?.(sentFrames, totalFrames);
        if (
          !chunk.hasMore ||
          nextOffset >= totalFrames ||
          chunk.frames.length === 0
        ) {
          break;
        }
        chunkIndex += 1;
        chunk = await fetchChunk(nextOffset, chunkSize);
      }
      return {
        ok: true,
        sentFrames,
        notice: `Sent ${sentFrames} batch ${sentFrames === 1 ? "profile" : "profiles"} to Glassure.`,
      };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }
}

function assemblePatternMessage(
  result: GlassurePatternsResult,
  action: GlassurePatternAction,
  includeBgInLive: boolean,
): {
  mode: BridgeMode;
  pattern: BridgePatternPayload;
  background?: BridgePatternPayload;
  clearBackground?: boolean;
  notice: string;
} {
  if (action === "background") {
    return {
      mode: "upsert",
      pattern: buildSamplePatternPayload(result, { role: "background" }),
      notice: `Sent ${result.name} as Glassure background.`,
    };
  }
  if (action === "sample-and-background") {
    const pairedBg = buildPairedBackgroundPayload(result, false);
    if (!pairedBg) {
      return {
        mode: "upsert",
        pattern: buildSamplePatternPayload(result, { role: "sample" }),
        notice: `Sent ${result.name} to Glassure (no active background found).`,
      };
    }
    const multiNote = result.hasMultipleBackgrounds
      ? "; multiple Dioptas backgrounds active (sent primary background)"
      : "";
    return {
      mode: "upsert",
      pattern: buildSamplePatternPayload(result, {
        role: "sample",
        unsubtracted: true,
      }),
      background: pairedBg,
      notice: `Sent ${result.name} + ${pairedBg.name} (unsubtracted) to Glassure${multiNote}.`,
    };
  }
  if (action === "live") {
    const pairedBg = includeBgInLive
      ? buildPairedBackgroundPayload(result, true)
      : undefined;
    const useUnsubtracted = Boolean(pairedBg);
    return {
      mode: "live",
      pattern: buildSamplePatternPayload(result, {
        role: "sample",
        live: true,
        unsubtracted: useUnsubtracted,
      }),
      background: pairedBg,
      clearBackground: !pairedBg,
      notice: `Synced ${result.name} live to Glassure.`,
    };
  }
  return {
    mode: "upsert",
    pattern: buildSamplePatternPayload(result, { role: "sample" }),
    notice: `Sent ${result.name} to Glassure.`,
  };
}
