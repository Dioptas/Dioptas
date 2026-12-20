/**
 * WebSocket transport and server file-chooser coordination for `dioptas-web`
 * (standalone browser or JupyterLab via `jupyter-server-proxy`).
 */

import { sameLiveStreamState } from "./responseSnapshot.ts";

export class ServerConnectionError extends Error {
  readonly reason: "unreachable" | "disconnected";
  constructor(reason: "unreachable" | "disconnected", message: string) {
    super(message);
    this.name = "ServerConnectionError";
    this.reason = reason;
  }
}

export async function readWebFetchError(
  res: Response,
  fallback?: string,
): Promise<Error> {
  if (res.status === 502 || res.status === 503 || res.status === 504) {
    return new ServerConnectionError(
      "unreachable",
      `Cannot reach the background Dioptas server (HTTP ${res.status}). Check that the server is still running.`,
    );
  }
  const contentType = res.headers?.get("content-type")?.toLowerCase() ?? "";
  const text = (await res.text()).trim();
  if (
    text &&
    !contentType.includes("text/html") &&
    !/^<!doctype html|^<html/i.test(text)
  ) {
    return new Error(text);
  }
  return new Error(fallback ?? `HTTP ${res.status}`);
}

export function formatWebFetchError(err: unknown): string {
  if (err instanceof ServerConnectionError) return err.message;
  if (
    err instanceof TypeError &&
    /fetch|network|load failed/i.test(err.message)
  ) {
    return "Cannot reach the background Dioptas server. Check that the server is still running.";
  }
  return err instanceof Error ? err.message : String(err);
}

export interface DioptasWebBootstrap {
  version?: string;
  startDir?: string;
  rootDir?: string | null;
  euxfel?: boolean;
  glassureUrl?: string | null;
  initialProject?: string | null;
}

export interface EuxfelPulsePickerConfig {
  enabled: boolean;
  channel: string;
  offset: number;
  window: number;
  check?: boolean;
}

export interface EuxfelShotCheckInfo {
  tid: number;
  verified: boolean;
  inferred?: boolean;
  shift: number;
  snr: number | null;
  spanFrames?: number;
}

export interface EuxfelAutoDarkConfig {
  enabled: boolean;
  frames: number;
  usedFrames?: number;
  basis?: string;
}

export interface EuxfelSourceInfo {
  dataset: string;
  label: string;
  detector: "varex" | "jungfrau" | "xrd" | "other" | string;
  category: "xrd" | "other" | string;
  frames: number;
  shape: [number, number];
  pulsesPerEntry?: number;
  dtype?: string;
  calibrated?: boolean;
}

export interface EuxfelSiblingRun {
  run: number;
  name: string;
  hasVarex?: boolean;
  hasJungfrau?: boolean;
}

export interface EuxfelCacheStats {
  cachedRuns: number;
  maxRuns: number;
  memoryMb: number;
  maxMemoryMb: number;
  diskMb?: number;
  maxDiskMb?: number;
  diskKind?: "disk" | "shm" | null;
  hit?: boolean;
  seq?: number;
}

export interface EuxfelRunState {
  proposal: number | null;
  run: number | null;
  data: string;
  openedByPath?: boolean;
  label: string;
  trainId: number | null;
  pulseIndex: number | null;
  pulsesInTrain: number;
  shotIndex: number | null;
  totalShots: number;
  prevShotFrame?: number | null;
  nextShotFrame?: number | null;
  frame: number;
  frames: number;
  averageRun?: boolean;
  averageFrames?: number | null;
  averageTrains?: number | null;
  averageShots?: number | null;
  pulseMode: "step" | "mean" | "sum";
  pulsePicker: EuxfelPulsePickerConfig;
  pulsePickerChannels: string[];
  pulsePickerNoShots?: boolean;
  shotCheck?: EuxfelShotCheckInfo | null;
  autoDark?: EuxfelAutoDarkConfig;
  selectedSource?: string;
  detectorLock?: boolean;
  lockedLabel?: string;
  sources?: EuxfelSourceInfo[];
  siblingRuns?: EuxfelSiblingRun[];
  hasPrevRun: boolean;
  hasNextRun: boolean;
  companionWarnings?: string[];
  cache?: EuxfelCacheStats;
}

export interface EuxfelOpenRequest {
  proposal?: number;
  run?: number;
  data?: string;
  path?: string;
  source?: string;
  detector?: "varex" | "jungfrau";
  pulsePicker?: Partial<EuxfelPulsePickerConfig>;
  autoDark?: Partial<{ enabled: boolean; frames: number }>;
  averageRun?: boolean;
}

export type WebChooserResult =
  string[] | { euxfelRun: EuxfelOpenRequest } | null;

export interface WebFileFilter {
  label: string;
  extensions: string[];
}

export interface WebChooserRequest {
  action: string;
  kind: "openFile" | "openFiles" | "saveFile" | "pickFolder";
  title: string;
  targetField: string;
  directReturn: boolean;
  allowEuxfel: boolean;
  initialTab?: "files" | "euxfel";
  directory?: string | null;
  defaultName?: string | null;
  filters: WebFileFilter[];
  stripFields: string[];
}

declare global {
  interface Window {
    __DIOPTAS_WEB__?: DioptasWebBootstrap;
  }
}

export function webBootstrap(): DioptasWebBootstrap | undefined {
  return typeof window !== "undefined" ? window.__DIOPTAS_WEB__ : undefined;
}

export function isWebHost(): boolean {
  return Boolean(webBootstrap());
}

export function isEuxfelEnabled(): boolean {
  return Boolean(webBootstrap()?.euxfel);
}

export interface RememberedEuxfelRun {
  frame?: number;
  pulseMode?: EuxfelRunState["pulseMode"] | null;
  pulsePicker?: EuxfelRunState["pulsePicker"] | null;
  averageRun?: boolean | null;
  detectorLock?: boolean | null;
  proposal: number | null;
  run: number | null;
  data: string;
  label: string;
  selectedSource: string | null;
  autoDark?: {
    enabled: boolean;
    frames: number;
  } | null;
}

export interface LiveViewContext {
  manualBackground: boolean;
  backgroundRun?: number | null;
  configIndex: number;
  configContext: number;
  projectKey: string;
  isLiveImage: boolean;
  liveStream: import("./types").LiveStreamState | null;
  rememberedRuns: Record<string, RememberedEuxfelRun>;
}

type LiveViewListener = (ctx: LiveViewContext) => void;
const liveViewListeners = new Set<LiveViewListener>();
let currentLiveViewContext: LiveViewContext = {
  manualBackground: false,
  configIndex: 0,
  configContext: 0,
  projectKey: "",
  isLiveImage: false,
  liveStream: null,
  rememberedRuns: {},
};

export function getLiveViewContext(): LiveViewContext {
  return currentLiveViewContext;
}

export function subscribeLiveViewContext(
  listener: LiveViewListener,
): () => void {
  liveViewListeners.add(listener);
  listener(currentLiveViewContext);
  return () => {
    liveViewListeners.delete(listener);
  };
}

function publishLiveViewContext(next: LiveViewContext) {
  if (
    next.manualBackground === currentLiveViewContext.manualBackground &&
    next.backgroundRun === currentLiveViewContext.backgroundRun &&
    next.configIndex === currentLiveViewContext.configIndex &&
    next.configContext === currentLiveViewContext.configContext &&
    next.projectKey === currentLiveViewContext.projectKey &&
    next.isLiveImage === currentLiveViewContext.isLiveImage &&
    sameLiveStreamState(
      next.liveStream ?? undefined,
      currentLiveViewContext.liveStream ?? undefined,
    ) &&
    JSON.stringify(next.rememberedRuns) ===
      JSON.stringify(currentLiveViewContext.rememberedRuns)
  ) {
    return;
  }
  currentLiveViewContext = next;
  for (const listener of liveViewListeners) {
    try {
      listener(next);
    } catch {
      /* ignore listener errors */
    }
  }
}

type EuxfelListener = (state: EuxfelRunState | null) => void;
const euxfelListeners = new Set<EuxfelListener>();
let currentEuxfelState: EuxfelRunState | null = null;

export function getEuxfelState(): EuxfelRunState | null {
  return currentEuxfelState;
}

export function subscribeEuxfelState(listener: EuxfelListener): () => void {
  euxfelListeners.add(listener);
  listener(currentEuxfelState);
  return () => {
    euxfelListeners.delete(listener);
  };
}

function publishEuxfelState(next: EuxfelRunState | null) {
  let effective = next;
  if (
    effective &&
    currentEuxfelState?.cache &&
    effective.cache &&
    typeof effective.cache.seq === "number" &&
    typeof currentEuxfelState.cache.seq === "number" &&
    effective.cache.seq < currentEuxfelState.cache.seq
  ) {
    effective = { ...effective, cache: currentEuxfelState.cache };
  }
  if (
    effective &&
    effective.proposal != null &&
    currentEuxfelState?.proposal === effective.proposal &&
    (currentEuxfelState.data || "all") === (effective.data || "all") &&
    (!effective.siblingRuns || effective.siblingRuns.length === 0) &&
    (currentEuxfelState.siblingRuns?.length ?? 0) > 0
  ) {
    let preserved = currentEuxfelState.siblingRuns!;
    const activeRun = effective.run;
    if (activeRun != null && !preserved.some((r) => r.run === activeRun)) {
      preserved = [
        ...preserved,
        {
          run: activeRun,
          name: `r${String(activeRun).padStart(4, "0")}`,
        },
      ].sort((a, b) => a.run - b.run);
    }
    effective = { ...effective, siblingRuns: preserved };
  }
  currentEuxfelState = effective;
  for (const listener of euxfelListeners) listener(effective);
}

export type EuxfelActionName =
  | "euxfel_open_run"
  | "euxfel_configure"
  | "euxfel_step_run"
  | "euxfel_open_latest"
  | "euxfel_poll_latest"
  | "euxfel_clear_cache"
  | "select_image_source"
  | "open_image"
  | "live_stream_control"
  | "euxfel_live_dark";

export interface EuxfelActionResult {
  ok: boolean;
  unchanged?: boolean;
  pendingRun?: number;
  pendingError?: string;
  error?: string;
}

type EuxfelExecutor = (
  action: EuxfelActionName,
  payload: Record<string, unknown>,
) => Promise<EuxfelActionResult>;

let skipRawImageProvider: () => boolean = () => false;

export function setSkipRawImageProvider(
  provider: (() => boolean) | null,
): void {
  skipRawImageProvider = provider ?? (() => false);
}

export type TransferStatus = {
  active: boolean;
  received: number;
  total: number;
};

const transferListeners = new Set<(status: TransferStatus | null) => void>();
let currentTransferStatus: TransferStatus | null = null;

function emitTransferStatus(status: TransferStatus | null) {
  currentTransferStatus = status;
  for (const listener of transferListeners) {
    try {
      listener(status);
    } catch {
      /* ignore listener errors */
    }
  }
}

export function subscribeTransferStatus(
  listener: (status: TransferStatus | null) => void,
): () => void {
  transferListeners.add(listener);
  listener(currentTransferStatus);
  return () => {
    transferListeners.delete(listener);
  };
}

let activeWebTransport: WebSocketTransport | null = null;
let euxfelWorkspaceRefresh: (() => Promise<void>) | null = null;
let euxfelCommandExecutor: EuxfelExecutor | null = null;
let euxfelLocalFileOpener: ((path: string) => Promise<void>) | null = null;
let euxfelErrorReporter: ((message: string | null) => void) | null = null;

export function setActiveWebTransport(transport: WebSocketTransport | null) {
  activeWebTransport = transport;
}

export function registerEuxfelRefresh(refresh: (() => Promise<void>) | null) {
  euxfelWorkspaceRefresh = refresh;
}

export function registerEuxfelExecutor(executor: EuxfelExecutor | null) {
  euxfelCommandExecutor = executor;
}

export function registerEuxfelLocalFileOpener(
  opener: ((path: string) => Promise<void>) | null,
) {
  euxfelLocalFileOpener = opener;
}

export function registerEuxfelErrorReporter(
  reporter: ((message: string | null) => void) | null,
) {
  euxfelErrorReporter = reporter;
}

export function reportEuxfelError(message: string | null) {
  euxfelErrorReporter?.(message);
}

export async function runEuxfelAction(
  action: EuxfelActionName,
  payload: Record<string, unknown>,
): Promise<EuxfelActionResult> {
  // Fast path: execute directly through App's RasterTransfer bridge so the
  // single progressive reply updates workspace state with cachedBuffers and
  // zero duplicate `state` round-trip.
  if (euxfelCommandExecutor) {
    return euxfelCommandExecutor(action, payload);
  }
  if (!activeWebTransport) {
    return { ok: false, error: "Web transport is not connected." };
  }
  const packet = await activeWebTransport.invoke(action, payload, [], {});
  const result = inspectHeaderResult(packet);
  if (result && result.ok === false) {
    return {
      ok: false,
      error:
        typeof result.error === "string"
          ? result.error
          : "EuXFEL command failed.",
    };
  }
  if (result && result.unchanged === true) {
    return {
      ok: true,
      unchanged: true,
      pendingRun:
        typeof result.pendingRun === "number" ? result.pendingRun : undefined,
      pendingError:
        typeof result.pendingError === "string"
          ? result.pendingError
          : undefined,
    };
  }
  if (euxfelWorkspaceRefresh) {
    await euxfelWorkspaceRefresh();
  }
  return { ok: true };
}

export async function openEuxfelRunBrowser(): Promise<{
  ok: boolean;
  cancelled?: boolean;
  error?: string;
}> {
  if (!isEuxfelEnabled() || !chooserHandler) {
    return { ok: false, error: "EuXFEL run browser is not available." };
  }
  const selection = await chooserHandler({
    action: "open_image",
    kind: "openFile",
    title: "Open EuXFEL Run (EXtra-data)",
    targetField: "path",
    directReturn: false,
    allowEuxfel: true,
    initialTab: "euxfel",
    filters: [],
    stripFields: [],
  });
  if (!selection) return { ok: true, cancelled: true };
  if (!Array.isArray(selection) && "euxfelRun" in selection) {
    return runEuxfelAction("euxfel_open_run", { ...selection.euxfelRun });
  }
  if (Array.isArray(selection) && selection.length > 0) {
    if (euxfelLocalFileOpener) {
      await euxfelLocalFileOpener(selection[0]);
      return { ok: true };
    }
    return runEuxfelAction("open_image", { path: selection[0] });
  }
  return { ok: true, cancelled: true };
}

/** Resolve a relative API/WS path cleanly under any JupyterHub subpath. */
export function resolveWebUrl(relativePath: string): URL {
  const base = new URL(window.location.href);
  // Ensure directory-style base when served at `/user/alice/dioptas` without trailing slash.
  if (!base.pathname.endsWith("/") && !base.pathname.endsWith(".html")) {
    base.pathname += "/";
  }
  return new URL(relativePath.replace(/^\//, ""), base);
}

function supportsDeflateRaw(): boolean {
  if (typeof DecompressionStream === "undefined") return false;
  try {
    new DecompressionStream("deflate-raw");
    return true;
  } catch {
    return false;
  }
}

export function resolveWebSocketUrl(): string {
  const url = resolveWebUrl("ws");
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  if (supportsDeflateRaw()) {
    url.searchParams.set("compress", "deflate-raw");
  }
  url.searchParams.set("bf16", "1");
  const pageParams = new URLSearchParams(window.location.search);
  // Progressive pattern-first streaming (1-frame block-mean preview -> async
  // background full 1x1 bf16) is enabled by default so the 1D integrated pattern
  // arrives immediately without waiting on multi-chunk 2D image transfers.
  // Opt out explicitly with `?progressive=0`.
  if (pageParams.get("progressive") !== "0") {
    url.searchParams.set("progressive", "1");
  }
  const session = pageParams.get("session");
  if (session) {
    url.searchParams.set("session", session);
  }
  return url.toString();
}

const PROGRESSIVE_ENABLE_MBPS = 15;
const PROGRESSIVE_DISABLE_MBPS = 25;
const MIN_BANDWIDTH_SAMPLE_BYTES = 256 * 1024;
let estimatedBandwidthMbps: number | null = null;
let autoProgressiveEnabled = true;

function readProgressiveUrlOverride(): boolean | null {
  try {
    const search =
      typeof window !== "undefined" && window.location
        ? window.location.search
        : "";
    const param = new URLSearchParams(search).get("progressive");
    if (param === "1") return true;
    if (param === "0") return false;
  } catch {
    // Ignore malformed URLs in non-browser contexts.
  }
  return null;
}

export function recordChunkedThroughput(
  bytes: number,
  elapsedMs: number,
): void {
  if (!Number.isFinite(bytes) || bytes < MIN_BANDWIDTH_SAMPLE_BYTES) return;
  const safeMs = Number.isFinite(elapsedMs) ? Math.max(elapsedMs, 1) : 1;
  const sampleMbps = Math.min(bytes / (1024 * 1024) / (safeMs / 1000), 60);
  estimatedBandwidthMbps =
    estimatedBandwidthMbps === null
      ? sampleMbps
      : estimatedBandwidthMbps * 0.5 + sampleMbps * 0.5;
  if (
    !autoProgressiveEnabled &&
    estimatedBandwidthMbps < PROGRESSIVE_ENABLE_MBPS
  ) {
    autoProgressiveEnabled = true;
  } else if (
    autoProgressiveEnabled &&
    estimatedBandwidthMbps >= PROGRESSIVE_DISABLE_MBPS
  ) {
    autoProgressiveEnabled = false;
  }
}

export function shouldRequestProgressive(): boolean {
  const override = readProgressiveUrlOverride();
  if (override !== null) return override;
  return autoProgressiveEnabled;
}

export function resetAdaptiveProgressiveState(): void {
  estimatedBandwidthMbps = null;
  autoProgressiveEnabled = true;
}

interface ProgressiveRasterEntry {
  bytes: Uint8Array<ArrayBuffer>;
  width: number;
  height: number;
  version: number;
  complete: boolean;
  claimed: boolean;
}

const isLittleEndian = new Uint8Array(new Uint32Array([1]).buffer)[0] === 1;
const PROGRESSIVE_MAX_ENTRIES = 8;
const PROGRESSIVE_MAX_BYTES = 128 * 1024 * 1024;
const progressiveBuffers = new Map<string, ProgressiveRasterEntry>();
const progressiveVersions = new Map<string, number>();
const incompleteProgressiveIds = new Set<string>();
const progressiveListeners = new Map<string, Set<(version: number) => void>>();
const progressiveCompleteListeners = new Set<
  (id: string, bytes: Uint8Array<ArrayBuffer>) => void
>();
let progressiveTotalBytes = 0;

export function claimProgressiveRasterBytes(
  id: string,
): { bytes: Uint8Array<ArrayBuffer>; complete: boolean } | undefined {
  const entry = progressiveBuffers.get(id);
  if (!entry) return undefined;
  entry.claimed = true;
  const complete = entry.complete;
  if (complete) {
    deleteProgressiveBuffer(id);
  }
  return { bytes: entry.bytes, complete };
}

export function subscribeProgressiveComplete(
  onComplete: (id: string, bytes: Uint8Array<ArrayBuffer>) => void,
): () => void {
  progressiveCompleteListeners.add(onComplete);
  return () => {
    progressiveCompleteListeners.delete(onComplete);
  };
}

export function isProgressiveIncomplete(id: string | undefined): boolean {
  return typeof id === "string" && incompleteProgressiveIds.has(id);
}

export function getProgressiveRasterVersion(id: string | undefined): number {
  return typeof id === "string" ? (progressiveVersions.get(id) ?? 0) : 0;
}

export function subscribeProgressiveRaster(
  bufferId: string | undefined,
  onUpdate: (version: number) => void,
): () => void {
  if (!bufferId) return () => {};
  let set = progressiveListeners.get(bufferId);
  if (!set) {
    set = new Set();
    progressiveListeners.set(bufferId, set);
  }
  set.add(onUpdate);
  return () => {
    set?.delete(onUpdate);
    if (set && set.size === 0) progressiveListeners.delete(bufferId);
  };
}

function notifyProgressiveRaster(bufferId: string, version: number) {
  const set = progressiveListeners.get(bufferId);
  if (!set) return;
  for (const cb of set) cb(version);
}

function deleteProgressiveBuffer(id: string) {
  const existing = progressiveBuffers.get(id);
  if (existing) {
    progressiveTotalBytes -= existing.bytes.byteLength;
    progressiveBuffers.delete(id);
  }
  incompleteProgressiveIds.delete(id);
}

function clearProgressiveBuffers() {
  progressiveBuffers.clear();
  incompleteProgressiveIds.clear();
  progressiveTotalBytes = 0;
}

function recordProgressiveVersion(id: string, version: number) {
  progressiveVersions.delete(id);
  progressiveVersions.set(id, version);
  while (progressiveVersions.size > 64) {
    const oldest = progressiveVersions.keys().next().value;
    if (oldest === undefined) break;
    progressiveVersions.delete(oldest);
  }
}

function registerProgressiveBuffer(
  id: string,
  bytes: Uint8Array<ArrayBuffer>,
  width: number,
  height: number,
) {
  deleteProgressiveBuffer(id);
  const version = (progressiveVersions.get(id) ?? 0) + 1;
  progressiveBuffers.set(id, {
    bytes,
    width,
    height,
    version,
    complete: false,
    claimed: false,
  });
  progressiveTotalBytes += bytes.byteLength;
  incompleteProgressiveIds.add(id);
  recordProgressiveVersion(id, version);
  while (
    progressiveBuffers.size > PROGRESSIVE_MAX_ENTRIES ||
    (progressiveTotalBytes > PROGRESSIVE_MAX_BYTES &&
      progressiveBuffers.size > 1)
  ) {
    const oldest = progressiveBuffers.keys().next().value;
    if (oldest === undefined) break;
    deleteProgressiveBuffer(oldest);
  }
}

async function applyProgressivePass(
  body: ArrayBuffer,
  deflateRaw: boolean,
  waitForPass1?: () => Promise<void>,
): Promise<void> {
  let sourceBody = body;
  if (deflateRaw || sourceBody.byteLength >= WORKER_DECODE_MIN_BYTES) {
    const workerRes = await decodeProgressiveInWorker(sourceBody, deflateRaw);
    if (workerRes) {
      if ("fallbackBody" in workerRes) {
        sourceBody = workerRes.fallbackBody;
      } else {
        if (workerRes.noop) return;
        const { bufferId, width, height, expanded } = workerRes;
        let entry = progressiveBuffers.get(bufferId);
        if (
          (!entry || entry.width !== width || entry.height !== height) &&
          waitForPass1
        ) {
          await waitForPass1();
          entry = progressiveBuffers.get(bufferId);
        }
        if (!entry || entry.width !== width || entry.height !== height) return;
        if (expanded.byteLength < width * height * 4) return;
        entry.bytes.set(new Uint8Array(expanded, 0, width * height * 4));
        entry.complete = true;
        entry.version += 1;
        recordProgressiveVersion(bufferId, entry.version);
        incompleteProgressiveIds.delete(bufferId);
        const completedBytes = entry.bytes;
        if (entry.claimed) {
          deleteProgressiveBuffer(bufferId);
        }
        for (const cb of progressiveCompleteListeners) {
          cb(bufferId, completedBytes);
        }
        notifyProgressiveRaster(bufferId, entry.version);
        return;
      }
    }
  }

  const decoded = deflateRaw
    ? await new Response(
        new Blob([sourceBody])
          .stream()
          .pipeThrough(new DecompressionStream("deflate-raw")),
      ).arrayBuffer()
    : sourceBody;
  if (decoded.byteLength < 11) return;
  const view = new DataView(decoded);
  const pass = view.getUint8(0);
  const width = view.getUint32(1, true);
  const height = view.getUint32(5, true);
  const idLen = view.getUint16(9, true);
  const dataOffset = 11 + idLen;
  if (dataOffset > decoded.byteLength) return;
  const bufferId = decoder.decode(new Uint8Array(decoded, 11, idLen));
  let entry = progressiveBuffers.get(bufferId);
  if (
    (!entry || entry.width !== width || entry.height !== height) &&
    waitForPass1
  ) {
    await waitForPass1();
    entry = progressiveBuffers.get(bufferId);
  }
  if (!entry || entry.width !== width || entry.height !== height) return;

  const srcLen = decoded.byteLength - dataOffset;
  const srcView = new DataView(decoded, dataOffset, srcLen);
  const fastU32 = isLittleEndian && (entry.bytes.byteOffset & 3) === 0;
  const dstU32 = fastU32
    ? new Uint32Array(
        entry.bytes.buffer,
        entry.bytes.byteOffset,
        width * height,
      )
    : null;
  const dstView = fastU32
    ? null
    : new DataView(
        entry.bytes.buffer,
        entry.bytes.byteOffset,
        entry.bytes.byteLength,
      );

  if (pass !== 2) {
    return;
  }
  const pixelCount = width * height;
  if (srcLen < pixelCount * 2) return;
  if (dstU32) {
    for (let i = 0; i < pixelCount; i++) {
      dstU32[i] = srcView.getUint16(i * 2, true) << 16;
    }
  } else if (dstView) {
    for (let i = 0; i < pixelCount; i++) {
      dstView.setUint32(i * 4, srcView.getUint16(i * 2, true) << 16, true);
    }
  }
  entry.complete = true;
  entry.version += 1;
  recordProgressiveVersion(bufferId, entry.version);
  incompleteProgressiveIds.delete(bufferId);
  const completedBytes = entry.bytes;
  if (entry.claimed) {
    deleteProgressiveBuffer(bufferId);
  }
  for (const cb of progressiveCompleteListeners) {
    cb(bufferId, completedBytes);
  }
  notifyProgressiveRaster(bufferId, entry.version);
}

/**
 * Bilinearly upscale a 2x2 block-mean bf16 preview (`ceil(width/2) x ceil(height/2)`)
 * into a full-resolution `width x height` little-endian `f32` buffer.
 * Preserves masked/NaN gaps by falling back to the nearest preview cell when any
 * of the 4 bilinear neighbors is non-finite.
 */
export function upscaleBlockMeanPreview(
  srcView: DataView,
  width: number,
  height: number,
  dst: ArrayBuffer,
  blockSize = 2,
): void {
  const pw = Math.ceil(width / blockSize);
  const ph = Math.ceil(height / blockSize);
  const halfOffset = (blockSize - 1) * 0.5;
  const invBlock = 1 / blockSize;
  const previewCount = pw * ph;
  const previewF32 = new Float32Array(previewCount);
  if (isLittleEndian) {
    const previewU32 = new Uint32Array(previewF32.buffer);
    const maxPixels = Math.min(previewCount, srcView.byteLength >>> 1);
    for (let i = 0; i < maxPixels; i++) {
      previewU32[i] = srcView.getUint16(i * 2, true) << 16;
    }
  } else {
    const scratch = new ArrayBuffer(4);
    const scratchView = new DataView(scratch);
    const maxPixels = Math.min(previewCount, srcView.byteLength >>> 1);
    for (let i = 0; i < maxPixels; i++) {
      scratchView.setUint32(0, srcView.getUint16(i * 2, true) << 16, true);
      previewF32[i] = scratchView.getFloat32(0, true);
    }
  }

  const x0Arr = new Int32Array(width);
  const x1Arr = new Int32Array(width);
  const wxArr = new Float32Array(width);
  const maxX = pw - 1;
  for (let c = 0; c < width; c++) {
    const sx = Math.max(0, Math.min(maxX, (c - halfOffset) * invBlock));
    const x0 = Math.floor(sx);
    x0Arr[c] = x0;
    x1Arr[c] = x0 < maxX ? x0 + 1 : maxX;
    wxArr[c] = sx - x0;
  }

  const dstF32 = isLittleEndian
    ? new Float32Array(dst, 0, width * height)
    : null;
  const dstView = isLittleEndian ? null : new DataView(dst);
  const maxY = ph - 1;
  for (let r = 0; r < height; r++) {
    const sy = Math.max(0, Math.min(maxY, (r - halfOffset) * invBlock));
    const y0 = Math.floor(sy);
    const y1 = y0 < maxY ? y0 + 1 : maxY;
    const wy = sy - y0;
    const invWy = 1 - wy;
    const pRow0 = y0 * pw;
    const pRow1 = y1 * pw;
    const nearestPRow = Math.min(maxY, Math.floor(r / blockSize)) * pw;
    const dstRow = r * width;
    for (let c = 0; c < width; c++) {
      const x0 = x0Arr[c];
      const x1 = x1Arr[c];
      const v00 = previewF32[pRow0 + x0];
      const v01 = previewF32[pRow0 + x1];
      const v10 = previewF32[pRow1 + x0];
      const v11 = previewF32[pRow1 + x1];
      let val: number;
      if (Number.isFinite(v00 + v01 + v10 + v11)) {
        const wx = wxArr[c];
        const invWx = 1 - wx;
        val = (v00 * invWx + v01 * wx) * invWy + (v10 * invWx + v11 * wx) * wy;
      } else {
        val = previewF32[nearestPRow + Math.min(maxX, Math.floor(c / blockSize))];
      }
      if (dstF32) {
        dstF32[dstRow + c] = val;
      } else if (dstView) {
        dstView.setFloat32((dstRow + c) * 4, val, true);
      }
    }
  }
}

function expandBf16Packet(packet: ArrayBuffer): ArrayBuffer {
  if (packet.byteLength < 4) return packet;
  const view = new DataView(packet);
  const headerLen = view.getUint32(0, true);
  if (4 + headerLen > packet.byteLength) return packet;
  let header: {
    buffers?: {
      id?: string;
      length?: number;
      wireEncoding?: string;
      width?: number;
      height?: number;
    }[];
    [key: string]: unknown;
  };
  try {
    header = JSON.parse(decoder.decode(new Uint8Array(packet, 4, headerLen)));
  } catch {
    return packet;
  }
  const buffers = header.buffers;
  if (
    !Array.isArray(buffers) ||
    !buffers.some(
      (b) =>
        b.wireEncoding === "bf16" ||
        b.wireEncoding === "bf16-p2m" ||
        b.wireEncoding === "bf16-p4m",
    )
  ) {
    return packet;
  }

  let totalExpandedBytes = 0;
  for (const b of buffers) {
    const len = Number(b.length ?? 0);
    if (b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m") {
      totalExpandedBytes += Number(b.width ?? 0) * Number(b.height ?? 0) * 4;
    } else if (b.wireEncoding === "bf16") {
      totalExpandedBytes += len * 2;
    } else {
      totalExpandedBytes += len;
    }
  }

  const newBuffers = buffers.map((b) => {
    if (b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m") {
      const { wireEncoding: _dropped, width: _w, height: _h, ...rest } = b;
      return {
        ...rest,
        length: Number(b.width ?? 0) * Number(b.height ?? 0) * 4,
      };
    }
    if (b.wireEncoding === "bf16") {
      const { wireEncoding: _dropped, ...rest } = b;
      return { ...rest, length: Number(b.length ?? 0) * 2 };
    }
    return b;
  });
  const rawHeaderBytes = encoder.encode(
    JSON.stringify({ ...header, buffers: newBuffers }),
  );
  // Pad header with trailing JSON whitespace so payload starts on a 4-byte boundary.
  const pad = (4 - (rawHeaderBytes.byteLength & 3)) & 3;
  const paddedHeaderLen = rawHeaderBytes.byteLength + pad;
  const out = new ArrayBuffer(4 + paddedHeaderLen + totalExpandedBytes);
  const outBytes = new Uint8Array(out);
  new DataView(out).setUint32(0, paddedHeaderLen, true);
  outBytes.set(rawHeaderBytes, 4);
  for (let i = 0; i < pad; i++) {
    outBytes[4 + rawHeaderBytes.byteLength + i] = 0x20;
  }

  let srcOffset = 4 + headerLen;
  let dstOffset = 4 + paddedHeaderLen;
  for (const b of buffers) {
    const len = Number(b.length ?? 0);
    if (len < 0 || srcOffset + len > packet.byteLength) {
      return packet;
    }
    if (b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m") {
      const blockSize = b.wireEncoding === "bf16-p4m" ? 4 : 2;
      const width = Number(b.width ?? 0);
      const height = Number(b.height ?? 0);
      const fullBytes = width * height * 4;
      // If a progressive buffer for this exact bufferId is already live (e.g.
      // a secondary reply arrived while Pass 2 was refining), keep its more
      // complete pixels instead of reverting to the Pass 1 preview.
      const existing =
        typeof b.id === "string" ? progressiveBuffers.get(b.id) : undefined;
      if (
        existing &&
        existing.width === width &&
        existing.height === height &&
        existing.bytes.byteLength === fullBytes
      ) {
        outBytes.set(existing.bytes, dstOffset);
        srcOffset += len;
        dstOffset += fullBytes;
        continue;
      }
      const srcView = new DataView(packet, srcOffset, len);
      // Allocate a standalone 4-byte-aligned ArrayBuffer so RasterTransfer
      // never slices/detaches it, never hits odd-mask alignment copies, and
      // never pins the surrounding packet.
      const standalone = new ArrayBuffer(fullBytes);
      const standaloneBytes = new Uint8Array(standalone);
      if (width > 0 && height > 0) {
        upscaleBlockMeanPreview(srcView, width, height, standalone, blockSize);
      }
      outBytes.set(standaloneBytes, dstOffset);
      if (typeof b.id === "string" && width > 0 && height > 0) {
        registerProgressiveBuffer(b.id, standaloneBytes, width, height);
      }
      srcOffset += len;
      dstOffset += fullBytes;
    } else if (b.wireEncoding === "bf16") {
      const count = len >>> 1;
      if (isLittleEndian && (srcOffset & 1) === 0 && (dstOffset & 3) === 0) {
        const srcU16 = new Uint16Array(packet, srcOffset, count);
        const dstU32 = new Uint32Array(out, dstOffset, count);
        for (let i = 0; i < count; i++) {
          dstU32[i] = srcU16[i] << 16;
        }
      } else {
        const srcView = new DataView(packet, srcOffset, len);
        const dstView = new DataView(out, dstOffset, len * 2);
        for (let i = 0; i < count; i++) {
          dstView.setUint32(i * 4, srcView.getUint16(i * 2, true) << 16, true);
        }
      }
      srcOffset += len;
      dstOffset += len * 2;
    } else {
      outBytes.set(new Uint8Array(packet, srcOffset, len), dstOffset);
      srcOffset += len;
      dstOffset += len;
    }
  }
  return out;
}

const WORKER_DECODE_MIN_BYTES = 32 * 1024;

interface WorkerProgressiveRegistration {
  id: string;
  width: number;
  height: number;
  dstOffset: number;
  buffer: ArrayBuffer;
}

type WorkerProgressiveResult =
  | { noop: true }
  | {
      noop: false;
      bufferId: string;
      width: number;
      height: number;
      expanded: ArrayBuffer;
    };

type DecodeWorkerMessage =
  | { id: 0; kind: "ready" }
  | {
      id: number;
      ok: true;
      kind: "wire";
      packet: ArrayBuffer;
      progressiveRegistrations: WorkerProgressiveRegistration[];
    }
  | ({ id: number; ok: true; kind: "progressive" } & WorkerProgressiveResult)
  | {
      id: number;
      ok: false;
      kind?: "error";
      fallback?: boolean;
      body?: ArrayBuffer;
      error?: string;
    };

const DECODE_WORKER_SOURCE = `
"use strict";
const encoder = new TextEncoder();
const decoder = new TextDecoder();
const isLittleEndian = new Uint16Array(new Uint8Array([1, 0]).buffer)[0] === 1;

function upscaleBlockMeanPreview(srcView, width, height, dst, blockSize = 2) {
  const pw = Math.ceil(width / blockSize);
  const ph = Math.ceil(height / blockSize);
  const halfOffset = (blockSize - 1) * 0.5;
  const invBlock = 1 / blockSize;
  const previewCount = pw * ph;
  const previewF32 = new Float32Array(previewCount);
  if (isLittleEndian) {
    const previewU32 = new Uint32Array(previewF32.buffer);
    const maxPixels = Math.min(previewCount, srcView.byteLength >>> 1);
    for (let i = 0; i < maxPixels; i++) {
      previewU32[i] = srcView.getUint16(i * 2, true) << 16;
    }
  } else {
    const scratch = new ArrayBuffer(4);
    const scratchView = new DataView(scratch);
    const maxPixels = Math.min(previewCount, srcView.byteLength >>> 1);
    for (let i = 0; i < maxPixels; i++) {
      scratchView.setUint32(0, srcView.getUint16(i * 2, true) << 16, true);
      previewF32[i] = scratchView.getFloat32(0, true);
    }
  }
  const x0Arr = new Int32Array(width);
  const x1Arr = new Int32Array(width);
  const wxArr = new Float32Array(width);
  const maxX = pw - 1;
  for (let c = 0; c < width; c++) {
    const sx = Math.max(0, Math.min(maxX, (c - halfOffset) * invBlock));
    const x0 = Math.floor(sx);
    x0Arr[c] = x0;
    x1Arr[c] = x0 < maxX ? x0 + 1 : maxX;
    wxArr[c] = sx - x0;
  }
  const dstF32 = isLittleEndian ? new Float32Array(dst, 0, width * height) : null;
  const dstView = isLittleEndian ? null : new DataView(dst);
  const maxY = ph - 1;
  for (let r = 0; r < height; r++) {
    const sy = Math.max(0, Math.min(maxY, (r - halfOffset) * invBlock));
    const y0 = Math.floor(sy);
    const y1 = y0 < maxY ? y0 + 1 : maxY;
    const wy = sy - y0;
    const invWy = 1 - wy;
    const pRow0 = y0 * pw;
    const pRow1 = y1 * pw;
    const nearestPRow = Math.min(maxY, Math.floor(r / blockSize)) * pw;
    const dstRow = r * width;
    for (let c = 0; c < width; c++) {
      const x0 = x0Arr[c];
      const x1 = x1Arr[c];
      const v00 = previewF32[pRow0 + x0];
      const v01 = previewF32[pRow0 + x1];
      const v10 = previewF32[pRow1 + x0];
      const v11 = previewF32[pRow1 + x1];
      let val;
      if (Number.isFinite(v00 + v01 + v10 + v11)) {
        const wx = wxArr[c];
        const invWx = 1 - wx;
        val = (v00 * invWx + v01 * wx) * invWy + (v10 * invWx + v11 * wx) * wy;
      } else {
        val = previewF32[nearestPRow + Math.min(maxX, Math.floor(c / blockSize))];
      }
      if (dstF32) dstF32[dstRow + c] = val;
      else dstView.setFloat32((dstRow + c) * 4, val, true);
    }
  }
}

function expandWirePacket(packet) {
  if (packet.byteLength < 4) return { packet, progressiveRegistrations: [] };
  const view = new DataView(packet);
  const headerLen = view.getUint32(0, true);
  if (4 + headerLen > packet.byteLength) return { packet, progressiveRegistrations: [] };
  let header;
  try {
    header = JSON.parse(decoder.decode(new Uint8Array(packet, 4, headerLen)));
  } catch {
    return { packet, progressiveRegistrations: [] };
  }
  const buffers = header.buffers;
  if (!Array.isArray(buffers) || !buffers.some((b) => b.wireEncoding === "bf16" || b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m")) {
    return { packet, progressiveRegistrations: [] };
  }
  let totalExpandedBytes = 0;
  for (const b of buffers) {
    const len = Number(b.length ?? 0);
    if (b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m") totalExpandedBytes += Number(b.width ?? 0) * Number(b.height ?? 0) * 4;
    else if (b.wireEncoding === "bf16") totalExpandedBytes += len * 2;
    else totalExpandedBytes += len;
  }
  const newBuffers = buffers.map((b) => {
    if (b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m") {
      const { wireEncoding: _d, width: _w, height: _h, ...rest } = b;
      return { ...rest, length: Number(b.width ?? 0) * Number(b.height ?? 0) * 4 };
    }
    if (b.wireEncoding === "bf16") {
      const { wireEncoding: _d, ...rest } = b;
      return { ...rest, length: Number(b.length ?? 0) * 2 };
    }
    return b;
  });
  const rawHeaderBytes = encoder.encode(JSON.stringify({ ...header, buffers: newBuffers }));
  const pad = (4 - (rawHeaderBytes.byteLength & 3)) & 3;
  const paddedHeaderLen = rawHeaderBytes.byteLength + pad;
  const out = new ArrayBuffer(4 + paddedHeaderLen + totalExpandedBytes);
  const outBytes = new Uint8Array(out);
  new DataView(out).setUint32(0, paddedHeaderLen, true);
  outBytes.set(rawHeaderBytes, 4);
  for (let i = 0; i < pad; i++) outBytes[4 + rawHeaderBytes.byteLength + i] = 0x20;
  let srcOffset = 4 + headerLen;
  let dstOffset = 4 + paddedHeaderLen;
  const progressiveRegistrations = [];
  for (const b of buffers) {
    const len = Number(b.length ?? 0);
    if (len < 0 || srcOffset + len > packet.byteLength) {
      return { packet, progressiveRegistrations: [] };
    }
    if (b.wireEncoding === "bf16-p2m" || b.wireEncoding === "bf16-p4m") {
      const blockSize = b.wireEncoding === "bf16-p4m" ? 4 : 2;
      const width = Number(b.width ?? 0);
      const height = Number(b.height ?? 0);
      const fullBytes = width * height * 4;
      const srcView = new DataView(packet, srcOffset, len);
      const standalone = new ArrayBuffer(fullBytes);
      const standaloneBytes = new Uint8Array(standalone);
      if (width > 0 && height > 0) upscaleBlockMeanPreview(srcView, width, height, standalone, blockSize);
      outBytes.set(standaloneBytes, dstOffset);
      if (typeof b.id === "string" && width > 0 && height > 0) {
        progressiveRegistrations.push({ id: b.id, width, height, dstOffset, buffer: standalone });
      }
      srcOffset += len;
      dstOffset += fullBytes;
    } else if (b.wireEncoding === "bf16") {
      const count = len >>> 1;
      if (isLittleEndian && (srcOffset & 1) === 0 && (dstOffset & 3) === 0) {
        const srcU16 = new Uint16Array(packet, srcOffset, count);
        const dstU32 = new Uint32Array(out, dstOffset, count);
        for (let i = 0; i < count; i++) dstU32[i] = srcU16[i] << 16;
      } else {
        const srcView = new DataView(packet, srcOffset, len);
        const dstView = new DataView(out, dstOffset, len * 2);
        for (let i = 0; i < count; i++) dstView.setUint32(i * 4, srcView.getUint16(i * 2, true) << 16, true);
      }
      srcOffset += len;
      dstOffset += len * 2;
    } else {
      outBytes.set(new Uint8Array(packet, srcOffset, len), dstOffset);
      srcOffset += len;
      dstOffset += len;
    }
  }
  return { packet: out, progressiveRegistrations };
}

self.onmessage = async (event) => {
  const { id, kind, body, deflateRaw } = event.data;
  try {
    if (deflateRaw && typeof DecompressionStream === "undefined") {
      self.postMessage({ id, ok: false, fallback: true, body }, [body]);
      return;
    }
    const decoded = deflateRaw
      ? await new Response(new Blob([body]).stream().pipeThrough(new DecompressionStream("deflate-raw"))).arrayBuffer()
      : body;
    if (kind === "wire") {
      const res = expandWirePacket(decoded);
      const transfers = [res.packet, ...res.progressiveRegistrations.map((r) => r.buffer)];
      self.postMessage({ id, ok: true, kind: "wire", ...res }, transfers);
      return;
    }
    if (decoded.byteLength < 11) {
      self.postMessage({ id, ok: true, kind: "progressive", noop: true });
      return;
    }
    const view = new DataView(decoded);
    const pass = view.getUint8(0);
    const width = view.getUint32(1, true);
    const height = view.getUint32(5, true);
    const idLen = view.getUint16(9, true);
    const dataOffset = 11 + idLen;
    if (pass !== 2 || dataOffset > decoded.byteLength) {
      self.postMessage({ id, ok: true, kind: "progressive", noop: true });
      return;
    }
    const pixelCount = width * height;
    const srcLen = decoded.byteLength - dataOffset;
    if (srcLen < pixelCount * 2) {
      self.postMessage({ id, ok: true, kind: "progressive", noop: true });
      return;
    }
    const bufferId = decoder.decode(new Uint8Array(decoded, 11, idLen));
    const expanded = new ArrayBuffer(pixelCount * 4);
    const srcView = new DataView(decoded, dataOffset, srcLen);
    if (isLittleEndian) {
      const dstU32 = new Uint32Array(expanded);
      for (let i = 0; i < pixelCount; i++) dstU32[i] = srcView.getUint16(i * 2, true) << 16;
    } else {
      const dstView = new DataView(expanded);
      for (let i = 0; i < pixelCount; i++) dstView.setUint32(i * 4, srcView.getUint16(i * 2, true) << 16, true);
    }
    self.postMessage({ id, ok: true, kind: "progressive", noop: false, bufferId, width, height, expanded }, [expanded]);
  } catch (err) {
    self.postMessage({ id, ok: false, error: err instanceof Error ? err.message : String(err) });
  }
};
self.postMessage({ id: 0, kind: "ready" });
`;

interface PendingWorkerJob {
  resolve: (msg: DecodeWorkerMessage) => void;
  reject: (err: Error) => void;
}

let decodeWorker: Worker | null = null;
let decodeWorkerReady = false;
let decodeWorkerDisabled = false;
let decodeWorkerBlobUrl: string | null = null;
let decodeWorkerJobId = 1;
const decodeWorkerPending = new Map<number, PendingWorkerJob>();

function disableDecodeWorker(rejectPending?: Error) {
  decodeWorkerDisabled = true;
  decodeWorkerReady = false;
  if (decodeWorkerBlobUrl) {
    try {
      URL.revokeObjectURL(decodeWorkerBlobUrl);
    } catch {
      /* ignore */
    }
    decodeWorkerBlobUrl = null;
  }
  const worker = decodeWorker;
  decodeWorker = null;
  if (rejectPending) {
    for (const job of decodeWorkerPending.values()) {
      job.reject(rejectPending);
    }
    decodeWorkerPending.clear();
  }
  try {
    worker?.terminate();
  } catch {
    /* ignore */
  }
}

export function resetDecodeWorkerForTests() {
  disableDecodeWorker(new Error("Decode worker reset."));
  decodeWorkerDisabled = false;
  decodeWorkerJobId = 1;
}

function getDecodeWorker(): Worker | null {
  if (decodeWorkerDisabled) return null;
  if (decodeWorker) return decodeWorkerReady ? decodeWorker : null;
  if (
    typeof window === "undefined" ||
    typeof Worker === "undefined" ||
    typeof Blob === "undefined" ||
    typeof URL?.createObjectURL !== "function"
  ) {
    return null;
  }
  try {
    const blob = new Blob([DECODE_WORKER_SOURCE], {
      type: "application/javascript",
    });
    const url = URL.createObjectURL(blob);
    const worker = new Worker(url);
    decodeWorkerBlobUrl = url;
    decodeWorkerReady = false;
    worker.onmessage = (event: MessageEvent<DecodeWorkerMessage>) => {
      const msg = event.data;
      if (msg.kind === "ready") {
        decodeWorkerReady = true;
        if (decodeWorkerBlobUrl) {
          try {
            URL.revokeObjectURL(decodeWorkerBlobUrl);
          } catch {
            /* ignore */
          }
          decodeWorkerBlobUrl = null;
        }
        return;
      }
      const job = decodeWorkerPending.get(msg.id);
      if (!job) return;
      decodeWorkerPending.delete(msg.id);
      job.resolve(msg);
    };
    const handleWorkerFailure = () => {
      disableDecodeWorker(new Error("Background decode worker failed."));
    };
    worker.onerror = handleWorkerFailure;
    worker.onmessageerror = handleWorkerFailure;
    decodeWorker = worker;
    // Let the worker finish booting asynchronously before routing transferable buffers.
    return null;
  } catch {
    disableDecodeWorker();
    return null;
  }
}

function runWorkerDecodeJob(
  kind: "wire" | "progressive",
  body: ArrayBuffer,
  deflateRaw: boolean,
): Promise<DecodeWorkerMessage> | null {
  const worker = getDecodeWorker();
  if (!worker) return null;
  const id = decodeWorkerJobId++;
  let resolveJob!: (msg: DecodeWorkerMessage) => void;
  let rejectJob!: (err: Error) => void;
  const promise = new Promise<DecodeWorkerMessage>((resolve, reject) => {
    resolveJob = resolve;
    rejectJob = reject;
  });
  decodeWorkerPending.set(id, { resolve: resolveJob, reject: rejectJob });
  try {
    worker.postMessage({ id, kind, body, deflateRaw }, [body]);
  } catch {
    decodeWorkerPending.delete(id);
    disableDecodeWorker();
    return null;
  }
  return promise;
}

async function decodeWireInWorker(
  body: ArrayBuffer,
  deflateRaw: boolean,
): Promise<ArrayBuffer | null> {
  const pending = runWorkerDecodeJob("wire", body, deflateRaw);
  if (!pending) return null;
  const msg = await pending;
  if (msg.kind === "ready") {
    throw new Error("Unexpected decode worker ready message.");
  }
  if (!msg.ok) {
    if (msg.fallback && msg.body) {
      disableDecodeWorker();
      return decodeWireBodyDirect(msg.body, deflateRaw);
    }
    throw new Error(msg.error || "Failed to decode binary packet.");
  }
  if (msg.kind !== "wire") {
    throw new Error("Unexpected decode worker response kind.");
  }
  for (const reg of msg.progressiveRegistrations) {
    const existing = progressiveBuffers.get(reg.id);
    if (
      existing &&
      existing.width === reg.width &&
      existing.height === reg.height &&
      existing.bytes.byteLength === reg.buffer.byteLength
    ) {
      new Uint8Array(msg.packet, reg.dstOffset, reg.buffer.byteLength).set(
        existing.bytes,
      );
    } else {
      registerProgressiveBuffer(
        reg.id,
        new Uint8Array(reg.buffer),
        reg.width,
        reg.height,
      );
    }
  }
  return msg.packet;
}

type WorkerProgressiveOutcome =
  WorkerProgressiveResult | { fallbackBody: ArrayBuffer };

async function decodeProgressiveInWorker(
  body: ArrayBuffer,
  deflateRaw: boolean,
): Promise<WorkerProgressiveOutcome | null> {
  const pending = runWorkerDecodeJob("progressive", body, deflateRaw);
  if (!pending) return null;
  const msg = await pending;
  if (msg.kind === "ready") {
    throw new Error("Unexpected decode worker ready message.");
  }
  if (!msg.ok) {
    if (msg.fallback && msg.body) {
      disableDecodeWorker();
      return { fallbackBody: msg.body };
    }
    throw new Error(msg.error || "Failed to decode progressive packet.");
  }
  if (msg.kind !== "progressive") {
    throw new Error("Unexpected progressive worker response kind.");
  }
  return msg;
}

async function decodeWireBodyDirect(
  body: ArrayBuffer,
  deflateRaw: boolean,
): Promise<ArrayBuffer> {
  const decoded = deflateRaw
    ? await new Response(
        new Blob([body])
          .stream()
          .pipeThrough(new DecompressionStream("deflate-raw")),
      ).arrayBuffer()
    : body;
  return expandBf16Packet(decoded);
}

async function decodeWireBody(
  body: ArrayBuffer,
  deflateRaw: boolean,
): Promise<ArrayBuffer> {
  if (deflateRaw || body.byteLength >= WORKER_DECODE_MIN_BYTES) {
    const packet = await decodeWireInWorker(body, deflateRaw);
    if (packet) return packet;
  }
  return decodeWireBodyDirect(body, deflateRaw);
}

type ChooserHandler = (request: WebChooserRequest) => Promise<WebChooserResult>;

let chooserHandler: ChooserHandler | null = null;

export function registerServerFileChooser(handler: ChooserHandler | null) {
  chooserHandler = handler;
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export function encodeMetadataPacket(result: unknown): ArrayBuffer {
  const header = encoder.encode(JSON.stringify({ result, buffers: [] }));
  const packet = new Uint8Array(4 + header.byteLength);
  new DataView(packet.buffer).setUint32(0, header.byteLength, true);
  packet.set(header, 4);
  return packet.buffer;
}

function inspectHeaderResult(
  packet: ArrayBuffer,
): Record<string, unknown> | null {
  if (packet.byteLength < 4) return null;
  const view = new DataView(packet);
  const headerLen = view.getUint32(0, true);
  if (4 + headerLen > packet.byteLength) return null;
  try {
    const header = JSON.parse(
      decoder.decode(new Uint8Array(packet, 4, headerLen)),
    ) as { result?: Record<string, unknown> };
    return header.result ?? null;
  } catch {
    return null;
  }
}

interface PendingCall {
  ws: WebSocket;
  action: string;
  resolve: (packet: ArrayBuffer) => void;
  reject: (error: Error) => void;
}

interface ChunkAssembly {
  total: number;
  deflateRaw: boolean;
  progressive: boolean;
  quietTransfer: boolean;
  parts: (Uint8Array | undefined)[];
  received: number;
  totalBytes: number;
  firstChunkAt: number;
  firstChunkBytes: number;
}

const RECONNECT_SAFE_ACTIONS = new Set([
  "progress",
  "pixel",
  "scxrd_pixel",
  "state",
  "image_levels",
  "map_levels",
  "batch_levels",
  "map_display",
  "map_snapshot",
  "batch_snapshot",
  "integration_phase_state",
  "integration_phase_guides",
  "validation_position",
  "integration_autoprocess_poll",
  "live_stream_poll",
  "euxfel_poll_latest",
  "integration_glassure_patterns",
  "batch_glassure_profiles",
  "map_poll",
]);

export class WebSocketTransport {
  private socket: WebSocket | null = null;
  private connecting: Promise<WebSocket> | null = null;
  private nextId = 1;
  private pending = new Map<number, PendingCall>();
  private chunks = new Map<number, ChunkAssembly>();
  private activeTransferId: number | null = null;
  private decodeChain: Promise<void> = Promise.resolve();
  private progressiveDecodeChain: Promise<void> = Promise.resolve();

  private clearOrPromoteTransferStatus(completedId: number) {
    if (this.activeTransferId !== completedId) return;
    let nextId: number | null = null;
    let nextEntry: ChunkAssembly | null = null;
    for (const [otherId, other] of this.chunks) {
      if (!other.progressive && !other.quietTransfer && other.total > 1) {
        nextId = otherId;
        nextEntry = other;
      }
    }
    if (nextId !== null && nextEntry) {
      this.activeTransferId = nextId;
      emitTransferStatus({
        active: true,
        received: nextEntry.received,
        total: nextEntry.total,
      });
    } else {
      this.activeTransferId = null;
      if (currentTransferStatus) emitTransferStatus(null);
    }
  }

  private purgeProgressiveChunks(exceptId?: number) {
    for (const [otherId, other] of this.chunks) {
      if (other.progressive && otherId !== exceptId) {
        this.chunks.delete(otherId);
      }
    }
  }

  private enqueueProgressivePass(body: ArrayBuffer, deflateRaw: boolean) {
    // Capture the RPC chain tail so Pass 2 only waits for preceding Pass 1
    // buffer registration if needed, never blocking RPC replies on Pass 2.
    const pass1Tail = this.decodeChain;
    this.progressiveDecodeChain = this.progressiveDecodeChain
      .then(() => applyProgressivePass(body, deflateRaw, () => pass1Tail))
      .catch(() => {});
  }

  private deliverMessage(id: number, body: ArrayBuffer, deflateRaw: boolean) {
    if (id === 0) {
      this.activeTransferId = null;
      if (currentTransferStatus) emitTransferStatus(null);
      this.decodeChain = this.decodeChain
        .then(async () => {
          let msg = "Dioptas server failed to start the processor.";
          try {
            const buf = await decodeWireBody(body, deflateRaw);
            const res = inspectHeaderResult(buf);
            if (typeof res?.error === "string") msg = res.error;
          } catch (err) {
            if (err instanceof Error && err.message) msg = err.message;
          }
          const err = new Error(msg);
          for (const waiter of this.pending.values()) waiter.reject(err);
          this.pending.clear();
          this.chunks.clear();
          this.activeTransferId = null;
          if (currentTransferStatus) emitTransferStatus(null);
        })
        .catch(() => {});
      return;
    }
    const waiter = this.pending.get(id);
    if (!waiter) {
      this.clearOrPromoteTransferStatus(id);
      return;
    }
    this.pending.delete(id);
    this.decodeChain = this.decodeChain
      .then(async () => {
        try {
          const buf = await decodeWireBody(body, deflateRaw);
          this.clearOrPromoteTransferStatus(id);
          waiter.resolve(buf);
        } catch (err) {
          this.clearOrPromoteTransferStatus(id);
          waiter.reject(err instanceof Error ? err : new Error(String(err)));
        }
      })
      .catch(() => {});
  }

  private connect(): Promise<WebSocket> {
    if (this.socket && this.socket.readyState === WebSocket.OPEN) {
      return Promise.resolve(this.socket);
    }
    if (this.connecting) return this.connecting;

    this.connecting = new Promise<WebSocket>((resolve, reject) => {
      let settled = false;
      const ws = new WebSocket(resolveWebSocketUrl());
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        settled = true;
        this.socket = ws;
        this.connecting = null;
        resolve(ws);
      };
      ws.onerror = () => {
        if (!settled) {
          settled = true;
          this.connecting = null;
          reject(
            new ServerConnectionError(
              "unreachable",
              "Cannot reach the background Dioptas server.",
            ),
          );
        }
      };
      ws.onclose = () => {
        if (!settled) {
          settled = true;
          this.connecting = null;
          reject(
            new ServerConnectionError(
              "unreachable",
              "Cannot connect to the background Dioptas server (connection closed before opening).",
            ),
          );
        }
        const error = new ServerConnectionError(
          "disconnected",
          "Lost connection to the background Dioptas server.",
        );
        for (const [id, waiter] of this.pending) {
          if (waiter.ws === ws) {
            this.pending.delete(id);
            waiter.reject(error);
          }
        }
        if (this.socket === ws) {
          this.socket = null;
          this.chunks.clear();
          this.activeTransferId = null;
          if (currentTransferStatus) emitTransferStatus(null);
          clearProgressiveBuffers();
        }
      };
      ws.onmessage = (event) => {
        if (this.socket !== ws) return;
        if (!(event.data instanceof ArrayBuffer) || event.data.byteLength < 9) {
          return;
        }
        const view = new DataView(event.data);
        const low = view.getUint32(0, true);
        const high = view.getUint32(4, true);
        const id = low + high * 0x1_0000_0000;
        const flags = view.getUint8(8);

        if (flags === 0 || flags === 1) {
          this.deliverMessage(id, event.data.slice(9), flags === 1);
          return;
        }

        if (flags === 4 || flags === 5) {
          this.purgeProgressiveChunks();
          this.enqueueProgressivePass(event.data.slice(9), flags === 5);
          return;
        }

        if (
          (flags === 2 || flags === 3 || flags === 6 || flags === 7) &&
          event.data.byteLength >= 17
        ) {
          const isProgressiveChunk = flags === 6 || flags === 7;
          const chunkIndex = view.getUint32(9, true);
          const totalChunks = view.getUint32(13, true);
          if (totalChunks === 0 || chunkIndex >= totalChunks) return;
          const slice = new Uint8Array(event.data, 17);
          let entry = this.chunks.get(id);
          if (!entry || entry.total !== totalChunks) {
            if (isProgressiveChunk) {
              this.purgeProgressiveChunks(id);
            }
            entry = {
              total: totalChunks,
              deflateRaw: flags === 3 || flags === 7,
              progressive: isProgressiveChunk,
              quietTransfer:
                this.pending.get(id)?.action === "live_stream_poll",
              parts: new Array<Uint8Array | undefined>(totalChunks),
              received: 0,
              totalBytes: 0,
              firstChunkAt: performance.now(),
              firstChunkBytes: slice.byteLength,
            };
            this.chunks.set(id, entry);
          }
          if (!entry.parts[chunkIndex]) {
            entry.parts[chunkIndex] = slice;
            entry.received += 1;
            entry.totalBytes += slice.byteLength;
            if (!entry.progressive && !entry.quietTransfer && entry.total > 1) {
              this.activeTransferId = id;
              emitTransferStatus({
                active: true,
                received: entry.received,
                total: entry.total,
              });
            }
          }
          if (entry.received === entry.total) {
            this.chunks.delete(id);
            if (entry.total >= 2) {
              recordChunkedThroughput(
                entry.totalBytes - entry.firstChunkBytes,
                performance.now() - entry.firstChunkAt,
              );
            }
            const merged = new Uint8Array(entry.totalBytes);
            let offset = 0;
            for (const part of entry.parts) {
              if (!part) return;
              merged.set(part, offset);
              offset += part.byteLength;
            }
            if (entry.progressive) {
              this.enqueueProgressivePass(merged.buffer, entry.deflateRaw);
            } else {
              this.deliverMessage(id, merged.buffer, entry.deflateRaw);
            }
          }
        }
      };
    });
    return this.connecting;
  }

  private async sendOverSocket(
    ws: WebSocket,
    action: string,
    payload: object,
    cachedBuffers: string[],
    cachedProducts: Record<string, string>,
  ): Promise<ArrayBuffer> {
    const id = this.nextId++;
    const serialized = JSON.stringify({
      id,
      action,
      payload,
      cachedBuffers,
      cachedProducts,
      progressive: shouldRequestProgressive(),
      ...(skipRawImageProvider() ? { skipRawImage: true } : {}),
    });
    return new Promise<ArrayBuffer>((resolve, reject) => {
      this.pending.set(id, { ws, action, resolve, reject });
      try {
        ws.send(serialized);
      } catch (error) {
        this.pending.delete(id);
        reject(
          error instanceof ServerConnectionError
            ? error
            : new ServerConnectionError(
                "disconnected",
                "Connection to the background Dioptas server is closed.",
              ),
        );
      }
    });
  }

  private async sendOnce(
    action: string,
    payload: object,
    cachedBuffers: string[],
    cachedProducts: Record<string, string>,
  ): Promise<ArrayBuffer> {
    const reusedOpenSocket =
      this.socket !== null && this.socket.readyState === WebSocket.OPEN;
    const ws = await this.connect();
    try {
      return await this.sendOverSocket(
        ws,
        action,
        payload,
        cachedBuffers,
        cachedProducts,
      );
    } catch (error) {
      // Behind reverse proxies (e.g. JupyterHub), an idle WebSocket can be
      // closed before the browser notices. For read-only actions, retry once
      // on a fresh socket so transient proxy drops recover silently while a
      // truly stopped server immediately reports "unreachable".
      if (
        reusedOpenSocket &&
        RECONNECT_SAFE_ACTIONS.has(action) &&
        error instanceof ServerConnectionError &&
        error.reason === "disconnected"
      ) {
        if (this.socket === ws) {
          this.socket = null;
        }
        const freshWs = await this.connect();
        return this.sendOverSocket(
          freshWs,
          action,
          payload,
          cachedBuffers,
          cachedProducts,
        );
      }
      throw error;
    }
  }

  async invoke(
    action: string,
    payload: object,
    cachedBuffers: string[],
    cachedProducts: Record<string, string>,
  ): Promise<ArrayBuffer> {
    let currentAction = action;
    let currentPayload: Record<string, unknown> = {
      ...(payload as Record<string, unknown>),
    };

    for (let step = 0; step < 4; step++) {
      const packet = await this.sendOnce(
        currentAction,
        currentPayload,
        cachedBuffers,
        cachedProducts,
      );
      const result = inspectHeaderResult(packet);
      if (result) {
        const nextRemembered =
          result.euxfelRemembered && typeof result.euxfelRemembered === "object"
            ? (result.euxfelRemembered as Record<string, RememberedEuxfelRun>)
            : currentLiveViewContext.rememberedRuns;
        const nextState = result.state as Record<string, unknown> | undefined;
        if (nextState && typeof nextState === "object") {
          const background = (
            nextState.integration as
              import("./integration").IntegrationState | undefined
          )?.imageBackground;
          publishLiveViewContext({
            backgroundRun: background?.runDark?.run,
            manualBackground: Boolean(
              background?.filename && background.enabled,
            ),
            configIndex: Number(nextState.configurationIndex ?? 0),
            configContext: Number(nextState.configurationContext ?? 0),
            projectKey: String(
              nextState.projectPath ?? nextState.projectName ?? "",
            ),
            isLiveImage:
              typeof nextState.isLiveImage === "boolean"
                ? nextState.isLiveImage
                : typeof nextState.imagePath === "string" &&
                  nextState.imagePath.startsWith("zmq://"),
            liveStream:
              (nextState.liveStream as
                import("./types").LiveStreamState | undefined) ??
              currentLiveViewContext.liveStream,
            rememberedRuns: nextRemembered,
          });
        } else if (result.liveStream && typeof result.liveStream === "object") {
          publishLiveViewContext({
            ...currentLiveViewContext,
            liveStream: result.liveStream as import("./types").LiveStreamState,
            rememberedRuns: nextRemembered,
          });
        } else if ("euxfelRemembered" in result) {
          publishLiveViewContext({
            ...currentLiveViewContext,
            rememberedRuns: nextRemembered,
          });
        }
      }
      if (result && "euxfel" in result) {
        publishEuxfelState((result.euxfel as EuxfelRunState | null) ?? null);
      }
      const chooser =
        (result?.__dioptas_web_chooser as WebChooserRequest | undefined) ??
        null;
      if (!chooser) return packet;

      if (!chooserHandler) {
        return encodeMetadataPacket({
          ok: false,
          error: "Server file browser is not mounted.",
        });
      }

      const selection = await chooserHandler(chooser);
      if (!selection) {
        return encodeMetadataPacket({ ok: true, cancelled: true });
      }
      if (!Array.isArray(selection) && "euxfelRun" in selection) {
        currentAction = "euxfel_open_run";
        currentPayload = { ...selection.euxfelRun };
        continue;
      }
      if (selection.length === 0) {
        return encodeMetadataPacket({ ok: true, cancelled: true });
      }
      if (chooser.directReturn) {
        return encodeMetadataPacket({ ok: true, chosenPath: selection[0] });
      }

      currentPayload = { ...currentPayload };
      if (chooser.kind === "openFiles") {
        currentPayload[chooser.targetField] = selection;
      } else {
        currentPayload[chooser.targetField] = selection[0];
      }
      for (const field of chooser.stripFields) {
        delete currentPayload[field];
      }
    }

    return encodeMetadataPacket({
      ok: false,
      error: "Too many file-chooser steps for a single command.",
    });
  }
}
