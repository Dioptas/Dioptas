import type { BatchData } from "./batchDomain";
import type { MapData } from "./mapDomain";
import type {
  Cake,
  Pattern,
  Raster,
  Response,
  RingOverlay,
  State,
} from "./types";

/** State owned by processor snapshots. UI drafts, display preferences and plot
 * viewports have independent owners and are deliberately outside this model. */
export interface ResponseSnapshot {
  state: State | null;
  image: Raster | null;
  rawImage: Raster | null;
  mask: Raster | null;
  cake: Cake | null;
  pattern: Pattern | null;
  batch: BatchData | null;
  map: MapData | null;
  scxrd: import("./singleCrystalDomain").CrystalData | null;
  rings: RingOverlay[];
  linked: Response["linked"];
  batchWarning: string | null;
  mapWarning: string | null;
  showOriginalPattern: boolean;
  originalPatternColor: string;
}
export function initialResponseSnapshot(): ResponseSnapshot {
  return {
    state: null,
    image: null,
    rawImage: null,
    mask: null,
    cake: null,
    pattern: null,
    batch: null,
    map: null,
    scxrd: null,
    rings: [],
    linked: undefined,
    batchWarning: null,
    mapWarning: null,
    showOriginalPattern: true,
    originalPatternColor: "#ffffff",
  };
}

export function sameLiveStreamState(
  a: State["liveStream"],
  b: State["liveStream"],
) {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.active === b.active &&
    a.connected === b.connected &&
    a.status === b.status &&
    a.paused === b.paused &&
    a.awaitingSources === b.awaitingSources &&
    a.checkingPreset === b.checkingPreset &&
    JSON.stringify(a.presetSources) === JSON.stringify(b.presetSources) &&
    JSON.stringify(a.sourceShapes) === JSON.stringify(b.sourceShapes) &&
    a.playbackLinked === b.playbackLinked &&
    JSON.stringify(a.playbackView) === JSON.stringify(b.playbackView) &&
    a.endpoint === b.endpoint &&
    JSON.stringify(a.endpoints ?? []) === JSON.stringify(b.endpoints ?? []) &&
    a.protocol === b.protocol &&
    a.socketType === b.socketType &&
    a.topic === b.topic &&
    a.pulseMode === b.pulseMode &&
    a.maxFrames === b.maxFrames &&
    a.maxMemoryMb === b.maxMemoryMb &&
    a.bufferCount === b.bufferCount &&
    a.bufferIndex === b.bufferIndex &&
    a.bufferMb === b.bufferMb &&
    a.seq === b.seq &&
    a.trainId === b.trainId &&
    a.receivedMs === b.receivedMs &&
    a.rateHz === b.rateHz &&
    a.receivedCount === b.receivedCount &&
    JSON.stringify(a.sourceViews) === JSON.stringify(b.sourceViews) &&
    a.droppedCount === b.droppedCount &&
    a.selectedSource === b.selectedSource &&
    a.primaryConfig === b.primaryConfig &&
    a.error === b.error &&
    a.sources.length === b.sources.length &&
    a.sources.every((s, idx) => s === b.sources[idx]) &&
    JSON.stringify(a.missingConfigs) === JSON.stringify(b.missingConfigs) &&
    JSON.stringify(a.configSources) === JSON.stringify(b.configSources) &&
    JSON.stringify(a.appliedDarks) === JSON.stringify(b.appliedDarks) &&
    JSON.stringify(a.configDarks ?? {}) === JSON.stringify(b.configDarks ?? {})
  );
}

export function responseState(
  previous: State | null,
  result: Response,
): State | null {
  const next = result.state;
  if (!next) {
    if (previous && result.liveStream) {
      if (sameLiveStreamState(previous.liveStream, result.liveStream))
        return previous;
      return { ...previous, liveStream: result.liveStream };
    }
    return previous;
  }
  if (!previous || !result.patternOnly) return next;
  // A pattern-only reply carries current undo state but must not replace
  // detector inputs/drafts or reconstruct the existing plot geometry.
  return {
    ...next,
    calibration: {
      ...previous.calibration,
      canUndo: next.calibration.canUndo,
      canRedo: next.calibration.canRedo,
    },
    geometry: previous.geometry,
    integration: { ...next.integration, roi: previous.integration.roi },
  };
}
export function sameRasterSource(
  a: Raster | null | undefined,
  b: Raster | null | undefined,
) {
  return (
    a?.data === b?.data && a?.width === b?.width && a?.height === b?.height
  );
}

/** Pure response transition. Presence checks are intentional: omitted products
 * retain their owners, explicit null clears nullable products, and source buffers
 * are never copied, converted or rebound by the UI's response application. */
export function reduceResponseSnapshot(
  previous: ResponseSnapshot,
  result: Response,
): ResponseSnapshot {
  if (!result.ok)
    throw new Error(result.error || "The operation could not be completed.");
  const next = { ...previous, state: responseState(previous.state, result) };
  if ("batch" in result) next.batch = result.batch ?? null;
  if (result.batchPhaseLines !== undefined && next.batch)
    next.batch = { ...next.batch, phaseLines: result.batchPhaseLines };
  if (result.batchSelection !== undefined && next.batch)
    next.batch = {
      ...next.batch,
      selected: result.batchSelection,
      pattern: result.pattern ?? next.batch.pattern,
      position: result.batchPosition ?? next.batch.position,
    };
  if ("batchWarning" in result) next.batchWarning = result.batchWarning ?? null;
  if (Object.prototype.hasOwnProperty.call(result, "scxrd"))
    next.scxrd = result.scxrd ?? null;
  if ("map" in result) next.map = result.map ?? null;
  if ("mapWarning" in result) next.mapWarning = result.mapWarning ?? null;
  if (result.state) {
    if (typeof result.state.integration.originalPatternVisible === "boolean")
      next.showOriginalPattern =
        result.state.integration.originalPatternVisible;
    if (result.state.integration.originalPatternColor)
      next.originalPatternColor = result.state.integration.originalPatternColor;
  }
  if (result.clearImage) {
    next.image = null;
    next.rawImage = null;
    next.mask = null;
  }
  if (result.rawImage) next.rawImage = result.rawImage;
  else if (result.image && result.image.bufferId !== previous.image?.bufferId)
    next.rawImage = null;
  if (result.image) next.image = result.image;
  if ("linked" in result) next.linked = result.linked;
  if (result.mask)
    next.mask = sameRasterSource(next.mask, result.mask)
      ? next.mask
      : result.mask;
  if (result.rings) next.rings = result.rings;
  if ("pattern" in result) next.pattern = result.pattern ?? null;
  if ("cake" in result) next.cake = result.cake ?? null;
  return (Object.keys(next) as (keyof ResponseSnapshot)[]).every(
    (key) => next[key] === previous[key],
  )
    ? previous
    : next;
}

/** Image/configuration/source identity for retaining a physical selected point.
 * Neither revision-only updates nor display-only unit changes invalidate it. */
export function clickContext(state: State | null) {
  return JSON.stringify([
    state?.imagePath,
    state?.selectedImageSource,
    state?.configurationContext ?? state?.configurationIndex,
    state?.projectName,
    state?.integration.frame,
    state?.integration.patternName,
    state?.calibration.transformations,
    state?.geometry,
    state?.shape,
  ]);
}
