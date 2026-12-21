import type {
  PhaseEditorData,
  PhaseImport,
  PhaseMaterial,
} from "./integrationPhase";
import type { MapData } from "./mapDomain";
export type Unit = "2th_deg" | "q_A^-1" | "d_A";
export type PlotUnit = Unit | "azimuth_deg";
export interface CakeProfile {
  x: number[];
  y: (number | null)[];
  unit: "azimuth_deg";
  radial: number;
  radialUnit: string;
  twoTheta: number;
  bins: number;
  shiftBins: number;
  clipped: boolean;
  radialWindow?: [number, number] | null;
}
export type Tool = "pan" | "mask" | "erase" | "pick";
export type Palette = string;
export interface AutoLevels {
  mode: "percentile" | "minmax" | "mean3std";
  percentile: number;
  filter_gaps: boolean;
}
export interface ImageDisplayPreferences {
  orientation: "vertical" | "horizontal";
  auto: AutoLevels;
}
export interface Raster {
  width: number;
  height: number;
  fullWidth: number;
  fullHeight: number;
  step: number;
  dtype: "u8" | "f32le";
  limits: [number, number];
  // Frontend annotation: these limits already use this source's Auto settings.
  autoLevels?: AutoLevels;
  data: string | ArrayBuffer | Uint8Array<ArrayBuffer>;
  bufferId?: string;
  histogram?: {
    edges: number[];
    counts: number[];
    finitePixels: number;
    center?: number;
    scale?: number;
  };
}
export interface Cake extends Raster {
  // Scientific source grid: first/last bin centers in `unit`. Display-axis
  // conversions belong to cakeRadialAxis and never replace this metadata.
  radialRange: [number, number];
  azimuthRange: [number, number];
  unit: Unit;
}
export interface Spottiness {
  x: number[];
  mean: (number | null)[];
  std: (number | null)[];
  relative: (number | null)[];
}
export interface Pattern {
  /** Original integrated observables, before any pattern-background operations. */
  spottiness?: Spottiness | null;
  sigma?: (number | null)[] | null;
  azimuthalStd?: (number | null)[] | null;
  x: number[];
  y: (number | null)[];
  unit: Unit;
  backgroundCurves?: {
    name: string;
    color: string;
    x: number[];
    y: (number | null)[];
  }[];
  combinationCurves?: {
    name: string;
    color: string;
    x: number[];
    y: (number | null)[];
  }[];
  curves?: {
    name: string;
    color: string;
    x: number[];
    y: (number | null)[];
    selected?: boolean;
    foreground?: boolean;
    dashed?: boolean;
  }[];
  phaseLines?: {
    phaseIndex?: number;
    x: number;
    intensity: number;
    name: string;
    color: string;
    hkl: number[];
  }[];
}
export interface ConfigurationSummary {
  index: number;
  label: string;
  active: boolean;
  hasImage: boolean;
  imageName: string | null;
  shape: [number, number] | null;
  calibrated: boolean;
  distMm: number | null;
  calibrant: string;
}

export interface DetectedModules {
  detected: boolean;
  moduleHeight?: number;
  moduleWidth?: number;
  gapHeight?: number;
  gapWidth?: number;
  moduleRows?: number;
  moduleCols?: number;
  notice: string;
}

export interface DistortionPreview {
  model: "smooth_spline" | "radial_optical" | "bow_z" | "per_module";
  modelLabel: string;
  shape: [number, number];
  initialRmsPx: number;
  rmsBeforePx: number;
  rmsAfterPx: number;
  cvRmsPx: number;
  significant: boolean;
  rmsBeforeDegrees: number;
  rmsAfterDegrees: number;
  maxDisplacementPx: number;
  maxDzUm: number;
  nPointsUsed: number;
  nPassesCompleted: number;
  canSaveSpline: boolean;
  exposures: Array<{
    index: number;
    label: string;
    nRings: number;
    nPoints: number;
    distBeforeMm: number;
    distAfterMm: number;
  }>;
  /** [u, v, dx_px, dy_px, dz_um] in normalized detector coordinates (0..1). */
  grid: Array<[number, number, number, number, number]>;
}

export interface LiveStreamDarkInfo {
  enabled: boolean;
  label: string;
  shape: [number, number];
  run: number | null;
  proposal: number | null;
  usedFrames: number;
  basis: string;
  source: string | null;
}

export interface LiveStreamState {
  active: boolean;
  connected: boolean;
  status:
    | "disconnected"
    | "connecting"
    | "live"
    | "reconnecting"
    | "buffered"
    | string;
  paused: boolean;
  awaitingSources?: boolean;
  checkingPreset?: boolean;
  presetSources?: Record<string, string> | null;
  sourceShapes?: Record<string, [number, number]> | null;
  playbackLinked?: boolean;
  playbackView?: { index: number; count: number; waitingFor: string[] };
  endpoint: string;
  endpoints?: string[];
  protocol: "karabo_bridge" | "metro" | string;
  socketType: "REQ" | "SUB" | "PULL" | string;
  topic: string;
  pulseMode: "first" | "mean" | "sum" | string;
  maxFrames: number;
  maxMemoryMb: number;
  bufferCount: number;
  bufferIndex: number;
  bufferMb: number;
  seq: number;
  trainId: number | null;
  receivedMs: number;
  rateHz: number;
  sourceViews?: Record<
    string,
    {
      index: number;
      count: number;
      unseen: number;
      evicted: boolean;
      trainId: number | null;
      receivedMs: number | null;
      latestTrainId: number | null;
      latestReceivedMs: number | null;
    }
  >;
  receivedCount: number;
  droppedCount: number;
  sources: string[];
  selectedSource: string | null;
  configSources: Record<string, string>;
  missingConfigs?: number[];
  configDarks?: Record<string, LiveStreamDarkInfo>;
  appliedDarks?: Record<string, string>;
  primaryConfig?: number | null;
  error: string | null;
}

export interface State {
  isLiveImage?: boolean;
  processingWorkers?: {
    requested: number | null;
    effective: number;
    available: number;
    automatic: number;
  };
  supportsRequestedProducts?: boolean;
  supportsBackgroundCorrectionPreviews?: boolean;
  supportsBinaryPhaseGuides?: boolean;
  revision: number;
  hasImage: boolean;
  imageName: string | null;
  imagePath: string | null;
  imageSources?:
    | {
        dataset: string;
        frames: number | null;
        shape: [number, number] | null;
        needs_bindings?: boolean;
      }[]
    | null;
  selectedImageSource?: string | null;
  automaticImageSource?: boolean;
  imageSourceError?: string | null;
  shape: [number, number] | null;
  calibrationName: string | null;
  calibrated: boolean;
  projectName: string | null;
  projectPath?: string | null;
  customCommandContext: import("./customCommands").CommandContext;
  unit: Unit;
  bins: number | null;
  useMask: boolean;
  transparentMask: boolean;
  maskedPixels: number;
  canUndoMask: boolean;
  canRedoMask: boolean;
  undoLabel?: string;
  redoLabel?: string;
  maskDetails: import("./maskDomain").MaskDetails;
  exampleAvailable: boolean;
  elapsedMs: number | null;
  integrationDirty: boolean;
  configurationCount: number;
  configurationIndex: number;
  configurationLabels?: string[];
  configurationSummaries?: ConfigurationSummary[];
  configurationContext?: number;
  combination?: {
    patterns: boolean;
    cakes: boolean;
    fixedReferenceAvailable?: boolean;
    fixedReference?: boolean;
    outerEdgeTrim?: number;
    autoMatch?: boolean;
    matchMethod?: "median_ratio" | "huber" | "integral" | "weighted_lsq";
    matchReference?: number;
    activeGroup?: number | null;
    activeIndices?: number[];
    excluded?: boolean;
    lastMatch?: {
      method: "median_ratio" | "huber" | "integral" | "weighted_lsq";
      methodLabel: string;
      referenceIndex: number;
      factors: number[];
      overlapBins: number;
      overlapRange: [number, number] | null;
      residualPct: number | null;
      unit: string;
    } | null;
    lastMatchError?: string | null;
    ready: boolean;
    reason: string | null;
    factor: number;
    anyImageBackground?: boolean;
    configurations: {
      index: number;
      imageName: string;
      calibrated: boolean;
      factor: number;
      liveTrainId?: number | null;
      liveArrivalMs?: number | null;
      liveSource?: string | null;
      combineGroup?: number | null;
      inActiveGroup?: boolean;
    }[];
    backends: Record<string, string>;
  };
  geometry: {
    dist: number;
    poni1: number;
    poni2: number;
    wavelength: number;
    rot1: number;
    rot2: number;
    rot3: number;
  };
  integration: import("./integration").IntegrationState;
  calibration: Calibration;
  liveStream?: LiveStreamState;
}
export interface Calibration {
  setupConfirmed: boolean;
  detectorIsCustom: boolean;
  detectorOrientation?: number;
  detectorAssignment?: string | null;
  detectorCandidates?: string[];
  referenceLines: { ring: number; x: number; intensity?: number }[];
  workflow: {
    autoIncrement: boolean;
    searchSize: number;
    automaticRefinement: boolean;
    algorithm: string;
    deltaTth: number;
    meanFactor: number;
    intensityLimit: number;
    numberOfRings: number;
  };
  parameters: Record<string, { value: number; refine: boolean }>;
  freeParameterCount: number;
  polarization: number;
  fitWavelength: boolean;
  detectorFile: string | null;
  distortionFile: string | null;
  transformations: string[];
  pyfai: Record<string, number>;
  fit2d: Record<string, number>;
  steps: string[];
  geometrySource: string;
  canUndo: boolean;
  canRedo: boolean;
  engine: string;
  engineLabel: string;
  engines: { id: string; label: string; available: boolean }[];
  calibrant: string;
  calibrants: string[];
  detectors: string[];
  detector: string;
  pixelX: number;
  pixelY: number;
  distance: number;
  wavelength: number;
  fitTilts: boolean;
  fitDirty: boolean;
  rmsDegrees: number | null;
  saved: boolean;
  picks: { ring: number; points: number[][] }[];
  rings: {
    ring: number;
    twoTheta: number;
    intensity?: number;
    lineWidth?: number;
    opacity?: number;
  }[];
}
export interface RingOverlay {
  ring: number;
  color?: string;
  lineWidth?: number;
  opacity?: number;
  phaseIndex?: number;
  reflectionIndex?: number;
  twoTheta?: number;
  points: number[][] | PackedPoints;
}
export interface PackedPoints {
  bufferId: string;
  dtype: "xy-f64le";
  count: number;
  offset: number;
  length: number;
  data: Raster["data"];
}
export interface PackedF64 {
  bufferId: string;
  dtype: "f64le";
  count: number;
  offset: number;
  length: number;
  data: Raster["data"];
}
export interface Hdf5SourceRequest {
  path: string;
  options: import("./commandPayloads").ImageOpenPayload;
  requirements: Array<{
    kind: "vds" | "raw" | "printf";
    owner: string;
    stored_filename: string;
    expected_file?: string;
    dataset?: string;
    mapping_index?: number;
    declared_dataset?: string;
  }>;
}
export interface Response {
  scxrd?: import("./singleCrystalDomain").CrystalData;
  hdf5SourceRequest?: Hdf5SourceRequest;
  chosenPath?: string;
  imageUnavailable?: boolean;
  configurationNavigation?: { advanced: number[]; skipped: number[] };
  configurationReset?: boolean;
  calibrationChange?: {
    path: string;
    imageShape: [number, number];
    calibrationShape: [number, number] | null;
  };
  imageStateReset?: boolean;
  imageChange?: {
    calibrated?: boolean;
    canKeepCalibration?: boolean;
    options?: import("./commandPayloads").ImageOpenPayload;
    path: string;
    frame: number;
    previousShape: [number, number];
    newShape: [number, number];
  };
  calibrationReset?: boolean;
  /** Set when a loaded PONI file changed, or could not apply, its recorded calibrant. */
  calibrantNotice?: string;
  /** Set when opening an unrecognized tiled detector image auto-masked strict-sentinel inter-module gaps. */
  autoMaskNotice?: string;
  autoCalibrateFailed?: boolean;
  autoCalibrateNotice?: string;
  rot3Notice?: string;
  distortionNotice?: string;
  combinationNotice?: string;
  distortionPreview?: DistortionPreview;
  detectedModules?: DetectedModules;
  wavelengthHint?: {
    currentWavelength: number;
    suggestedWavelength?: number;
    suggestedEnergy?: number;
    currentRmsDegrees: number;
    suggestedRmsDegrees?: number;
  };
  /** Set when a loaded PONI file changed, or could not apply, its recorded image orientation. */
  orientationNotice?: string;
  savedPaths?: string[];
  clearImage?: boolean;
  customCommands?: import("./customCommands").CustomCommand[];
  customCommandRuns?: Record<
    string,
    import("./customCommands").CustomCommandRun
  >;
  phaseRevision?: number;
  batch?: import("./batchDomain").BatchData | null;
  /** Phase references in d spacings (Å), independent of the batch display unit. */
  batchPhaseLines?: Pattern["phaseLines"];
  batchSelection?: number;
  batchPosition?: import("./linkedPosition").PatternPosition;
  batchWavelength?: number | null;
  batchOpened?: boolean;
  batchWaterfallCreated?: boolean;
  batchLevels?: [number, number] | null;
  batchWarning?: string | null;
  phaseEditor?: PhaseEditorData;
  phaseImport?: PhaseImport;
  phaseCatalog?: PhaseMaterial[];
  map?: MapData | null;
  mapPending?: number;
  mapLevels?: [number, number] | null;
  mapWarning?: string | null;
  mapPreview?: Raster;
  mapContours?: number[][][];
  ok: boolean;
  error?: string;
  cancelled?: boolean;
  unchanged?: boolean;
  patternOnly?: boolean;
  phaseOnly?: boolean;
  state?: State;
  liveStream?: LiveStreamState;
  image?: Raster;
  correctionPreview?: import("./correctionPreview").CorrectionPreview;
  /** Prepared during correction calculation and preloaded into the byte cache. */
  preparedCorrections?: Raster[];
  correctionPreviewPending?: boolean;
  rawImage?: Raster;
  phaseGuides?: RingOverlay[];
  mask?: Raster;
  cake?: Cake | null;
  cakeProfile?: CakeProfile;
  pattern?: Pattern | null;
  savedPath?: string;
  correctionNotice?: string;
  pixel?: {
    x: number;
    y: number;
    value: number | null;
    twoTheta?: number;
    twoThetaResolution?: number;
  } | null;
  nextRing?: number;
  noPeakFound?: boolean;
  levels?: [number, number] | null;
  display?: "detector" | "cake";
  progress?: {
    running: boolean;
    current: number;
    total: number;
    label?: string;
    fps?: number;
    elapsedSeconds?: number;
    /** Frame a running single-crystal spot search has just finished. */
    scxrdPreview?: {
      raster: Raster;
      frame: number;
      spots: number;
      peaks: { x: number; y: number; flags: number }[];
    };
    mapPreview?: {
      raster: Raster;
      completed: number;
      total: number;
      active: string;
      unit: Unit;
      pattern: Pattern;
    };
    calibration?: {
      activeRing: number | null;
      picks: Calibration["picks"];
      rings: RingOverlay[];
      rmsDegrees: number | null;
    };
  };
  linked?: {
    twoTheta: number;
    radial: number;
    contours: RingOverlay[];
    azimuth?: number | null;
    imagePoint?: { x: number; y: number } | null;
  } | null;
  rings?: RingOverlay[];
}
export type { Invoke } from "./commandContracts";
import type { Invoke } from "./commandContracts";
declare global {
  interface Window {
    pywebview?: { api: { invoke: Invoke } };
  }
}
export const unitLabel = (unit: PlotUnit) =>
  ({
    "2th_deg": "2θ (°)",
    "q_A^-1": "Q (Å⁻¹)",
    d_A: "d (Å)",
    azimuth_deg: "Azimuth (°)",
  })[unit];
export const number = (value: number, digits = 2) =>
  value.toLocaleString("en-US", { maximumFractionDigits: digits });
