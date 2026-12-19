import type {
  CommandInvocation,
  CheckedInvocation,
  CheckedRunInvocation,
  CommandRequestReader,
} from "./commandContracts";
import {
  submitWorkspaceCommand,
  forwardScheduledRun,
  retryStoredMap,
  notifyScheduledSuccess,
  scheduledInvocation,
  withScheduling,
  withCommandMessage,
  withCommandSuccess,
} from "./workspaceCommands";
import type { ScheduledRun, ScheduledRunInvocation } from "./workspaceCommands";
import { forwardInvoke } from "./commandDispatch";
import { handleCommandResponse } from "./commandResponse";
import { prepareDetectorImage } from "./prepareDetectorImage";
import { useResponseSnapshot } from "./useResponseSnapshot";
import { clickContext } from "./responseSnapshot";
import { applyWorkspaceResponse } from "./workspaceResponse";
import { CommandCoordinator, commandPolicy } from "./commandCoordinator";
import { Hdf5SourceDialog } from "./Hdf5SourceDialog";
import { TabList } from "./TabList";
import type { Hdf5SourceRequest } from "./types";
import { useCakeProfileNavigation } from "./useCakeProfileNavigation";
import { useCakeRadialAxis } from "./useCakeRadialAxis";
import { cakeSourcePixel } from "./cakeRadialAxis";

import { CakeProfilePanel } from "./CakeProfilePanel";
import { useCorrectionPreview } from "./useCorrectionPreview";
import { CorrectionPreviewDetector } from "./CorrectionPreviewDetector";
import {
  DetectorSurface,
  DetectorWindowTools,
  DetectorWindowProvider,
  useDetectorWindow,
} from "./DetectorWindow";
import { IntegrationLeftPane } from "./IntegrationLeftPane";
import { ImageSourceControl } from "./ImageSourceControl";
import { processingProgressText } from "./processingProgress";
import { useBackendReload } from "./useBackendReload";
import { useSessionRecovery } from "./SessionRecovery";
import {
  requestedDisplayProducts,
  withRequestedProducts,
} from "./displayProducts";
import { navigationTimingEnabled, navigationTrace } from "./navigationTiming";
import { usePlotZoomPreference } from "./usePlotZoomPreference";
import {
  CalibrationResetDialog,
  type CalibrationResetRequest,
} from "./CalibrationResetDialog";
import { Button, Select, Input } from "./ui";
import { useDraftReplacement } from "./useDraftReplacement";
import { useCalibrationFitDraft } from "./useCalibrationFitDraft";
import { IntegrationModeIcon } from "./ModeIcons";
import { SingleCrystalHistory } from "./SingleCrystalHistory";
import { SingleCrystalWorkspace } from "./SingleCrystalWorkspace";
import {
  refreshBackendSnapshots,
  lostCrystalScanMessage,
} from "./backendReloadSnapshot";
import {
  beginBackendUpdate,
  isCurrentBackendUpdate,
  publishBackendGuidance,
} from "./backendUpdateStatus";
import { WorkspaceModeButtons } from "./WorkspaceModeButtons";
import { HistoryControls } from "./HistoryControls";
import { useGeometryDraft } from "./geometryDraft";
import { useWorkflowNotice } from "./useWorkflowNotice";
import { scientificValue } from "./ScientificNumberInput";
import { AppFooter } from "./AppFooter";
import { useWorkspaceShortcuts } from "./useWorkspaceShortcuts";
import {
  isScientificHistoryCommand,
  scientificHistoryAction,
} from "./historyLabels";
import {
  useIntegrationSettingsDraft,
  useIntegrationSettingsAutoApply,
} from "./IntegrationSettings";
import { GeometryProvenance } from "./GeometryProvenance";
import { BackendStatusMessage } from "./BackendStatusMessage";
import { LayoutDivider } from "./LayoutDivider";
import {
  layoutKeys,
  readLayoutFlag,
  readLayoutNumber,
  saveLayoutValue,
} from "./layoutPreferences";
import { useNativePhaseEditorSync } from "./phaseEditorWindow";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import {
  RotateCcw,
  ArrowUpRight,
  FileImage,
  FilePlus2,
  FolderOpen,
  Layers,
  Save,
  SaveAll,
  Settings,
} from "lucide-react";
import { isMacPlatform, shortcutKeyLabel } from "./shortcutKeys";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { connect, updateWindowTitle } from "./bridge";
import {
  isEuxfelEnabled,
  registerEuxfelErrorReporter,
  registerEuxfelExecutor,
  registerEuxfelLocalFileOpener,
  registerEuxfelRefresh,
  setSkipRawImageProvider,
  subscribeTransferStatus,
  type TransferStatus,
  webBootstrap,
} from "./webTransport";
import { recordAction } from "./errorReporting";
import { SettingsWorkspace } from "./SettingsWorkspace";
import { AppUpdateNotice } from "./AppUpdateNotice";
import { useAppUpdate } from "./useAppUpdate";
import { useProcessingWorkerPreference } from "./ProcessingWorkerSettings";
import { useCustomCommands } from "./customCommands";
import { CustomCommandButtons } from "./CustomCommandButtons";
import { useGlassureBridge } from "./useGlassureBridge";
import "./sharedFooter.css";
import {
  usePlotReadout,
  type PatternHover,
  type PlotReading,
} from "./plotReadout";
import {
  patternReading,
  detectorReading,
  cakeReading,
  cakeCoordinates,
  coordinateValue,
  type SourcedReading,
} from "./PlotStatus";
import type { PatternPosition } from "./linkedPosition";
import { radialFields, radialValues } from "./radialReadout";
import { detectorPlotSetup, patternPlotSetup } from "./diffractionPlotSetup";
import {
  createPlotViews,
  detectorViewport,
  patternViewport,
  plotViewContext,
} from "./plotViewport";
import { shapeHelp } from "./maskDomain";
import type {
  Cake,
  Invoke,
  Palette,
  Pattern,
  Raster,
  Response,
  State,
  Tool,
} from "./types";
import { number } from "./types";
import { BatchDock } from "./BatchDock";
import { useBatchWindow } from "./batchWindow";
import { MapView } from "./MapView";
import { useMapWindow } from "./mapWindow";
import { MaskView } from "./MaskView";
import { MaskPanel } from "./MaskPanel";
import { useMaskTools } from "./maskDomain";
import { RasterView, type RasterExport } from "./RasterView";
import { PatternFigureDialog } from "./PatternFigureDialog";
import type { PatternFigureSource } from "./patternFigure";
import type { PlotFigureExport } from "./plotFigureExport";
import { SpottinessPattern } from "./SpottinessPattern";
import { ORIGINAL_PATTERN_UID } from "./integration";
import { MAP_UPDATE_INTERVAL_MS } from "./updateRateLimit";
import { useLiveBackground, DEFAULT_BACKGROUND } from "./useLiveBackground";
import { BACKGROUND_RANGE_COLOR } from "./drawRangeSelection";
import { CalibrantPicker } from "./CalibrantPicker";
import { CalibrationControls } from "./CalibrationControls";
import { CalibrationPanel } from "./CalibrationPanel";
import { CalibrationWorkflowTabs } from "./CalibrationWorkflowTabs";
import { CalibrationRingControls } from "./CalibrationRingControls";
import { ImageIntensity } from "./ImageIntensity";
import { useRasterLevels } from "./useRasterLevels";
import {
  readImageAutoLevels,
  useImageDisplayPreferences,
} from "./useImageDisplayPreferences";
import { colorMaps } from "./colorMaps";
import { useConfigurationImageDisplays } from "./useConfigurationImageDisplays";
import { IntegrationView } from "./IntegrationView";
import {
  IntegrationImageControls,
  IntegrationPatternActions,
  IntegrationPatternTools,
  useShiftedCake,
} from "./IntegrationPlotControls";
import { ConfigurationControls } from "./ConfigurationControls";
import { IntegrationWorkspace } from "./IntegrationWorkspace";
import {
  CalibrationExtras,
  GeometryEditor,
  ManualGeometryDialog,
} from "./CalibrationExtras";
import { DistortionDialog } from "./DistortionDialog";
import type { RingOverlay } from "./types";
import type { ZoomMode } from "./usePlotNavigation";
import { EmptyPlot } from "./EmptyPlot";
import { LoadCalibrationButton } from "./LoadCalibrationButton";
import { resolvePlotLoading } from "./plotLoading";
import { PlotLoadingOverlay } from "./PlotLoadingOverlay";

const VALIDATION_PATTERN_DEFAULT = 40;
const VALIDATION_PATTERN_MIN = 20;
const VALIDATION_PATTERN_MAX = 70;
const VALIDATION_DIVIDER_HEIGHT = 8;
const VALIDATION_TOP_MIN_PX = 180;
const VALIDATION_PATTERN_MIN_PX = 160;

function integrationDirtyKeyOf(s: State | null): string {
  if (!s) return "";
  return JSON.stringify([
    s.revision,
    s.configurationIndex,
    s.imagePath,
    s.calibrationName,
    Boolean(s.combination?.patterns),
    Boolean(s.combination?.cakes),
    Boolean(s.combination?.autoMatch),
  ]);
}

export default function App() {
  const responseSnapshot = useResponseSnapshot();
  const {
    state,
    setState,
    image,
    rawImage,
    mask,
    cake,
    pattern,
    batch,
    map,
    scxrd,
    rings,
    linked,
    batchWarning,
    mapWarning,
    showOriginalPattern,
    setShowOriginalPattern,
    originalPatternColor,
    setOriginalPatternColor,
  } = responseSnapshot;
  const beforePreviewCommand = useRef<(command: string) => void>(() => {});
  const [plotViews] = useState(createPlotViews);
  const [mapPlotViews] = useState(() => ({
    ...createPlotViews(),
    pattern: plotViews.pattern,
  }));
  const [mapResetKey, setMapResetKey] = useState(0);
  const cakeWindowViewport =
    useRef<import("./plotViewport").ViewportMemory["current"]>(null);
  const detectorExport = useRef<RasterExport>(null);
  const cakeExport = useRef<RasterExport>(null);
  const patternExport = useRef<PlotFigureExport>(null);
  const [figureEditor, setFigureEditor] = useState<{
    source: PatternFigureSource;
  } | null>(null);
  const [overlayReveal, setOverlayReveal] = useState(0);
  const [integrationDisplay, setIntegrationDisplay] = useState("image");
  const [showCakeProfile, setShowCakeProfile] = useState(false);
  const [cakeProfileBins, setCakeProfileBins] = useState(1);
  const [integrationControlsCollapsed, setIntegrationControlsCollapsed] =
    useState(false);
  const [sqrtPattern, setSqrtPattern] = useState(false);
  const [patternAntialias, setPatternAntialias] = useState(true);
  const [patternAutoRange, setPatternAutoRange] = useState(true);
  const [selectedOverlayUid, setSelectedOverlayUid] = useState<string | null>(
    null,
  );
  const [inspectBackground, setInspectBackground] = useState(false);
  const [showCombinationContributions, setShowCombinationContributions] =
    useState(false);
  const [cakeShift, setCakeShift] = useState(0);
  const [correctedImage, setCorrectedImage] = useState(true);
  const correctedImageRef = useRef(true);
  correctedImageRef.current = correctedImage;
  const [showImagePhases, setShowImagePhases] = useState(false);
  const [phaseGuides, setPhaseGuides] = useState<RingOverlay[]>([]);
  const phaseGuideRevision = useRef<number | null>(null);
  const phaseGuideKey = useRef<string | null>(null);
  const [calibrationStep, setCalibrationStep] = useState(0);
  const [wavelengthHint, setWavelengthHint] = useState<NonNullable<
    import("./types").Response["wavelengthHint"]
  > | null>(null);
  const [distortionOpen, setDistortionOpen] = useState(false);
  const [distortionPreview, setDistortionPreview] = useState<
    import("./types").DistortionPreview | null
  >(null);
  const [autoMaskUndoAvailable, setAutoMaskUndoAvailable] = useState(false);
  const [manualSection, setManualSection] = useState<"peaks" | "parameters">(
    "peaks",
  );
  useEffect(() => {
    if (calibrationStep === 1 && state && !state.calibrated) {
      setCalibrationStep(0);
    }
  }, [calibrationStep, state?.calibrated]);
  const [validationConvention, setValidationConvention] = useState<
    "pyfai" | "fit2d"
  >(() => {
    try {
      return localStorage.getItem("dioptas-validation-convention") === "fit2d"
        ? "fit2d"
        : "pyfai";
    } catch {
      return "pyfai";
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem(
        "dioptas-validation-convention",
        validationConvention,
      );
    } catch {
      /* Keep the session preference when local storage is unavailable. */
    }
  }, [validationConvention]);
  const [manualGeometryOpen, setManualGeometryOpen] = useState(false);
  const [selectedPicks, setSelectedPicks] = useState<number[]>([]);
  const [advancedDirty, setAdvancedDirty] = useState(false);
  const [largeText, setLargeText] = useState(() => {
    try {
      return localStorage.getItem("dioptas-large-text") === "true";
    } catch {
      return false;
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem("dioptas-large-text", String(largeText));
    } catch {
      /* Preferences are optional when local storage is unavailable. */
    }
  }, [largeText]);
  const [showConfigurationControls, setShowConfigurationControls] = useState(
    () => readLayoutFlag(layoutKeys.configurationControls),
  );
  useEffect(() => {
    saveLayoutValue(
      layoutKeys.configurationControls,
      showConfigurationControls,
    );
  }, [showConfigurationControls]);
  const [showLiveStreamControls, setShowLiveStreamControls] = useState(() => {
    try {
      return localStorage.getItem("dioptas-live-stream-controls") === "true";
    } catch {
      return false;
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem(
        "dioptas-live-stream-controls",
        String(showLiveStreamControls),
      );
    } catch {
      /* Preferences are optional when local storage is unavailable. */
    }
  }, [showLiveStreamControls]);
  const [showRings, setShowRings] = useState(true),
    [showNumbers, setShowNumbers] = useState(true);
  const currentLinked = useRef<Response["linked"]>(undefined);
  const retainedClickContext = useRef<string | undefined>(undefined);
  const [clickedReading, setClickedReading] = useState<SourcedReading | null>(
    null,
  );
  // The single-crystal click has its own detector and geometry: not linked.
  const [scxrdClick, setScxrdClick] = useState<PlotReading | null>(null);
  const [localImageClick, setLocalImageClick] = useState<{
    x: number;
    y: number;
  } | null>(null);
  const [localPatternClick, setLocalPatternClick] = useState<PatternPosition>();
  const [patternResolution, setPatternResolution] = useState(0.01);
  const [cakePixelResolution, setCakePixelResolution] = useState({
    x: 1,
    y: 1,
  });
  const [progress, setProgress] = useState<Response["progress"]>();
  const progressGeneration = useRef(0);
  const [quietBackgroundProcessing, setQuietBackgroundProcessing] =
    useState(false);
  const [patternZoom, setPatternZoom] = usePlotZoomPreference("pattern");
  const [cakeZoom, setCakeZoom] = usePlotZoomPreference("cake");
  const [setupDirty, setSetupDirty] = useState(false);
  const [setupValid, setSetupValid] = useState(true);
  const [scxrdDraftDirty, setScxrdDraftDirty] = useState(false);
  const [mode, setMode] = useState<
    "calibration" | "integration" | "mask" | "map" | "scxrd"
  >(() =>
    webBootstrap()?.initialProject || readLayoutFlag(layoutKeys.batchOpen)
      ? "integration"
      : "calibration",
  );
  const validationGridRef = useRef<HTMLDivElement>(null);
  const [preferredValidationPattern, setPreferredValidationPattern] = useState(
    () =>
      readLayoutNumber(
        layoutKeys.validationPatternShare,
        VALIDATION_PATTERN_DEFAULT,
        VALIDATION_PATTERN_MIN,
        VALIDATION_PATTERN_MAX,
      ),
  );
  const [validationGridHeight, setValidationGridHeight] = useState(800);
  const validationSplitActive =
    mode === "calibration" && calibrationStep === 1 && !!pattern;
  useLayoutEffect(() => {
    const node = validationGridRef.current;
    if (!validationSplitActive || !node) return;
    const measure = () =>
      setValidationGridHeight((old) =>
        old === node.clientHeight ? old : node.clientHeight,
      );
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [validationSplitActive]);
  const validationTrackHeight = Math.max(
    1,
    validationGridHeight - VALIDATION_DIVIDER_HEIGHT,
  );
  const rawValidationMin = Math.max(
    VALIDATION_PATTERN_MIN,
    (VALIDATION_PATTERN_MIN_PX / validationTrackHeight) * 100,
  );
  const rawValidationMax = Math.min(
    VALIDATION_PATTERN_MAX,
    ((validationTrackHeight - VALIDATION_TOP_MIN_PX) / validationTrackHeight) *
      100,
  );
  const validationPatternMin =
    rawValidationMin <= rawValidationMax
      ? rawValidationMin
      : VALIDATION_PATTERN_DEFAULT;
  const validationPatternMax =
    rawValidationMin <= rawValidationMax
      ? rawValidationMax
      : VALIDATION_PATTERN_DEFAULT;
  const validationPatternShare = Math.max(
    validationPatternMin,
    Math.min(validationPatternMax, preferredValidationPattern),
  );
  useEffect(() => {
    recordAction("Switch mode", { mode }).status = "completed";
  }, [mode]);
  const activeMode = useRef(mode);
  useEffect(() => {
    activeMode.current = mode;
  }, [mode]);
  const maskTools = useMaskTools();
  const {
    reading: plotReading,
    report: reportPlot,
    clear: clearPlot,
  } = usePlotReadout();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const appUpdate = useAppUpdate();
  const [imageFileStep, setImageFileStep] = useState(1);
  const [settingsSection, setSettingsSection] = useState(0);
  const [customActionsOpen, setCustomActionsOpen] = useState(false);
  const closeSettings = useCallback(() => {
    if (document.activeElement instanceof HTMLElement)
      document.activeElement.blur();
    setSettingsOpen(false);
    document.querySelector<HTMLButtonElement>(".navigation-settings")?.focus();
  }, []);
  const toggleSettings = useCallback(() => {
    clearPlot();
    if (settingsOpen) closeSettings();
    else {
      if (document.activeElement instanceof HTMLElement)
        document.activeElement.blur();
      setSettingsOpen(true);
    }
  }, [settingsOpen, closeSettings, clearPlot]);
  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if (
        !(event.ctrlKey || event.metaKey) ||
        event.altKey ||
        event.shiftKey ||
        (event.key !== "," && event.code !== "Comma") ||
        event.defaultPrevented ||
        (event.target instanceof Element &&
          event.target.closest('dialog, [role="dialog"]'))
      )
        return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) toggleSettings();
    };
    // This app shortcut also works from fields and focused plots.
    window.addEventListener("keydown", keyboard, true);
    return () => window.removeEventListener("keydown", keyboard, true);
  }, [toggleSettings]);
  const [maskSelection, setMaskSelection] = useState<{
    text: string;
    cancel: () => void;
  } | null>(null);
  const [mapPatternZoom, setMapPatternZoom] =
    usePlotZoomPreference("map-pattern");
  const [batchDockVisible, setBatchDockVisible] = useState(
    () =>
      readLayoutFlag(layoutKeys.batchOpen) &&
      readLayoutFlag(layoutKeys.batchDocked),
  );
  const [batchOpenRequest, setBatchOpenRequest] = useState(0);
  const requestMap: CommandRequestReader = async <
    const A extends CommandInvocation,
  >(
    ...call: CheckedInvocation<A>
  ) => {
    const [command] = call;
    // Batch snapshots/levels are read-only and the worker serializes them.
    // A quiet image-level update must not drop the companion's refresh.
    if (
      !bridge.current ||
      (commands.busy &&
        command !== "batch_snapshot" &&
        command !== "batch_levels")
    )
      return;
    try {
      const result = await forwardInvoke(bridge.current, call);
      if (!result.ok) setError(result.error ?? "Map command failed.");
      return result;
    } catch (error) {
      setError(String(error));
    }
  };

  const [pickingEnabled, setPickingEnabled] = useState(true);
  const [ring, setRing] = useState(1),
    [automatic, setAutomatic] = useState(true);
  const bridge = useRef<Invoke | null>(null);
  const [commands] = useState(() => new CommandCoordinator());
  const currentState = useRef<State | null>(null);
  const euxfelCommitEpoch = useRef(0);
  const userSelectedMode = useRef(false);
  const [cancelledIntegrationKey, setCancelledIntegrationKey] = useState<
    string | null
  >(null);
  const { cake: requestedCake, rings: requestedRings } =
    requestedDisplayProducts({
      mode,
      display: integrationDisplay,
      profile: showCakeProfile && integrationDisplay === "cake",
      calibrationStep,
      concealed: settingsOpen,
      combinedCake: !!state?.combination?.cakes,
      showRings,
    });
  const requestedProductsRef = useRef({
    cake: requestedCake,
    rings: requestedRings,
  });
  requestedProductsRef.current = { cake: requestedCake, rings: requestedRings };
  const supportsRequestedProducts = useRef(Boolean(webBootstrap()));
  const requestingCake = useRef(false);
  const requestedRingContext = useRef<string | null>(null);
  const integrationDraft = useIntegrationSettingsDraft(state);
  const resetIntegrationDraft = integrationDraft.sync;
  const fitEditor = useCalibrationFitDraft(state?.calibration);
  const fitDraft = fitEditor.draft;
  const resetFitDraft = fitEditor.sync;
  const geometryDraft = useGeometryDraft(state?.calibration);
  const resetGeometryDraft = geometryDraft.sync;
  const geometryDirty = geometryDraft.dirty;
  const activeGeometryDirty = geometryDraft.changed(validationConvention);
  const activeGeometryValid = geometryDraft.valid(validationConvention);
  const [cleanRevision, setCleanRevision] = useState<number | null>(null);
  const [cleanScxrdRevision, setCleanScxrdRevision] = useState(0);
  useEffect(() => {
    if (state !== null && cleanRevision === null) {
      setCleanRevision(state.revision);
    }
  }, [state, cleanRevision]);
  const projectDirty =
    (state !== null &&
      cleanRevision !== null &&
      state.revision !== cleanRevision) ||
    (scxrd !== null && scxrd.revision !== cleanScxrdRevision);
  const draftReplacement = useDraftReplacement({
    geometry: geometryDirty,
    fit: fitEditor.dirty,
    integration: integrationDraft.dirty,
    appliedWork: projectDirty,
  });
  const guardedAppUpdate = useMemo(
    () => ({
      ...appUpdate,
      apply: () => {
        if (draftReplacement.request("restart_update", appUpdate.apply)) return;
        appUpdate.apply();
      },
    }),
    [appUpdate, draftReplacement.request],
  );
  const pendingOptionDrafts = useRef(false);
  pendingOptionDrafts.current =
    geometryDirty || fitEditor.dirty || integrationDraft.dirty;
  useEffect(() => {
    void updateWindowTitle(state?.imageName).catch((error) =>
      console.warn("Could not update the native window title:", error),
    );
  }, [state?.imageName]);
  const displayedCake = useShiftedCake(
    cake,
    mode === "integration" ? cakeShift : 0,
  );

  const cakeRadialAxis = useCakeRadialAxis(
    displayedCake ?? cake,
    state?.unit,
    state?.geometry.wavelength,
  );
  const [busy, setBusy] = useState("Connecting to Dioptas…"),
    [activeCommand, setActiveCommand] = useState<string | null>(null),
    [transferStatus, setTransferStatus] = useState<TransferStatus | null>(null),
    [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useWorkflowNotice();
  const canSwitchToPick = !!state?.hasImage && !setupDirty && !geometryDirty;
  const canPick = calibrationStep === 2 && canSwitchToPick;
  const tool: Tool =
    mode === "calibration" && pickingEnabled && canPick ? "pick" : "pan";
  // Calibration validation shows the image, cake and pattern together; clicks
  // there mark the same linked green position as in Integration.
  const linkedClicks =
    mode === "integration" || (mode === "calibration" && calibrationStep === 1);
  // Picking is only active in Manual; Validate clicks always inspect.
  const detectorInspects = linkedClicks;
  const [logImage, setLogImage] = useState(false),
    [logPattern, setLogPattern] = useState(false);
  const [palette, setPalette] = useState<Palette>("grey");
  const [limits, setLimits] = useState<[number, number]>([0, 100]);
  const [maskAutoActive, setMaskAutoActive] = useState(true);
  const [maskLimits, setMaskLimits] = useRasterLevels(image, maskAutoActive);
  const imageSource = useRef<Raster | null>(null);
  const rawImageSource = useRef<Raster | null>(null);
  const cakeSource = useRef<Cake | null>(null);
  const [cakeLimits, setCakeLimits] = useState<[number, number]>([0, 100]);
  const [cakeLog, setCakeLog] = useState(false);
  const [cakePalette, setCakePalette] = useState<Palette>("grey");
  const [detectorPreferences, setDetectorPreferences] =
    useImageDisplayPreferences("detector", "vertical");
  const [cakePreferences, setCakePreferences] = useImageDisplayPreferences(
    "cake",
    "horizontal",
  );
  const [multiDetectorPreferences, setMultiDetectorPreferences] =
    useImageDisplayPreferences("multi-detector", "horizontal");
  const {
    detectorAutoActive,
    cakeAutoActive,
    configurationDisplays,
    configurationCakeDisplays,
    beginConfigurationDisplay,
  } = useConfigurationImageDisplays({
    limits,
    logImage,
    palette,
    detectorPreferences,
    multiDetectorPreferences,
    cakeLimits,
    cakeLog,
    cakePalette,
    cakePreferences,
    setLimits,
    setLogImage,
    setPalette,
    setDetectorPreferences,
    setMultiDetectorPreferences,
    setCakeLimits,
    setCakeLog,
    setCakePalette,
    setCakePreferences,
  });
  const multipleImages = mode === "integration" || calibrationStep === 1;
  const detectorDisplay = useRef({ name: "detector", filterGaps: true });
  detectorDisplay.current = {
    name:
      mode === "map"
        ? "map-detector"
        : mode === "mask"
          ? "mask-detector"
          : multipleImages
            ? "multi-detector"
            : "detector",
    filterGaps: true,
  };
  useEffect(() => {
    if (!colorMaps[palette]) setPalette("grey");
    if (!colorMaps[cakePalette]) setCakePalette("grey");
  }, [palette, cakePalette]);
  const [resetKey, setResetKey] = useState(0);
  const [calibrationResetRequest, setCalibrationResetRequest] =
    useState<CalibrationResetRequest>();
  const calibrationResetOpener = useRef<HTMLElement | null>(null);
  const [hdf5SourceRequest, setHdf5SourceRequest] =
    useState<Hdf5SourceRequest>();
  const [pixel, setPixel] = useState<NonNullable<Response["pixel"]> | null>(
    null,
  );
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | null>(null),
    hoverSequence = useRef(0);
  const hoverLatest = useRef<{ x: number; y: number } | null>(null);
  const hoverLastSent = useRef(0);
  const hoverRequest = useRef(false);
  const sampleHoverRef = useRef<(() => void) | null>(null);
  const canDeferIntegration = useRef(false);
  const apply = useCallback(
    (result: Response, resetImageView = true, retainClick = false) =>
      applyWorkspaceResponse(
        result,
        {
          snapshot: responseSnapshot,
          configuration: { begin: beginConfigurationDisplay },
          session: {
            current: currentState,
            supportsProducts: supportsRequestedProducts,
            canDefer: canDeferIntegration,
            retainedClick: retainedClickContext,
            phaseGuideRevision,
            resetCalibrationDrafts: (next) => {
              resetFitDraft(next.calibration);
              resetGeometryDraft(next.calibration);
            },
            clearCalibrationSelection: () => {
              setSelectedPicks([]);
              setPhaseGuides([]);
            },
          },
          detector: {
            source: imageSource,
            rawSource: rawImageSource,
            autoActive: detectorAutoActive,
            useRaw: () =>
              activeMode.current === "integration" &&
              !correctedImageRef.current,
            levels: setLimits,
            resetView: () => setResetKey((k) => k + 1),
            invalidateHover: (clearTimer, keepReadout = false) => {
              ++hoverSequence.current;
              if (!keepReadout) {
                hoverLatest.current = null;
              }
              if (clearTimer) {
                if (hoverTimer.current) clearTimeout(hoverTimer.current);
                hoverTimer.current = null;
              }
              if (!keepReadout) {
                setPixel(null);
              } else if (hoverLatest.current) {
                sampleHoverRef.current?.();
              }
            },
          },
          cake: {
            source: cakeSource,
            autoActive: cakeAutoActive,
            levels: setCakeLimits,
          },
          inspection: {
            linked: currentLinked,
            batchPosition: (next) => {
              setLocalPatternClick(next.batchPosition!);
              setLocalImageClick(null);
              const fields = radialFields(
                next.batchPosition!.x,
                next.batchPosition!.unit,
                next.batchWavelength ?? undefined,
              );
              setClickedReading({
                source: "batch",
                fields,
                text: fields.map((f) => `${f.label} ${f.value}`).join(" · "),
              });
            },
          },
          products: {
            guides: setPhaseGuides,
            ring: setRing,
            requestedRings: requestedProductsRef,
            requestedRingContext,
          },
          workflow: {
            revealOverlays: () => setOverlayReveal((n) => n + 1),
            openBatch: () => {
              setMode("integration");
              setBatchOpenRequest((v) => v + 1);
            },
            notice: setNotice,
          },
        },
        resetImageView,
        retainClick,
      ),
    [],
  );
  const run = useCallback<ScheduledRun>(
    async <const A extends ScheduledRunInvocation>(
      ...call: CheckedRunInvocation<A>
    ): Promise<void> => {
      const [
        command,
        payload,
        suppliedMessage,
        ,
        shouldRun,
        queueIfBusy = false,
        replaceDrafts = false,
      ] = call;
      const args = { ...payload };
      const message = suppliedMessage ?? "Processing…";
      if (
        !replaceDrafts &&
        draftReplacement.request(command, () => {
          void forwardScheduledRun(
            run,
            scheduledInvocation(call, { replaceDrafts: true }),
          );
        })
      )
        return;
      const historyLabel = scientificHistoryAction(
        currentState.current,
        activeMode.current,
        command.startsWith("redo"),
      );
      const batchAction =
        command.startsWith("batch_") &&
        !["batch_levels", "batch_snapshot", "batch_glassure_profiles"].includes(
          command,
        );
      const commandMode = batchAction ? "integration" : activeMode.current;
      const policy = commandPolicy({
        action: command,
        args,
        message,
        mode: commandMode,
        queueIfBusy,
        overlayHistory:
          isScientificHistoryCommand(command) &&
          historyLabel === "integration_overlay",
      });
      if (!bridge.current || !commands.accepts(policy)) return;
      beforePreviewCommand.current(command);
      if (batchAction) {
        setMode("integration");
        setSettingsOpen(false);
      }
      await commands.execute<Response>(
        policy,
        async () => {
          const invoke = bridge.current!;
          const quiet = policy.quiet;
          // Disabling the source selector while opening can blur it before the
          // size-confirmation response arrives (especially in WebKit).
          if (
            command === "select_image_source" &&
            document.activeElement instanceof HTMLElement
          )
            calibrationResetOpener.current = document.activeElement;
          const quietBackgroundJob = policy.backgroundJob;
          if (quietBackgroundJob) {
            ++progressGeneration.current;
            setProgress(undefined);
            setQuietBackgroundProcessing(true);
          }
          if (!quiet) {
            ++progressGeneration.current;
            setProgress(undefined);
            setActiveCommand(command);
            setBusy(message);
            // The automatic display refresh after a load must not wipe the
            // notice of the command that triggered it (e.g. Loaded calibration).
            if (command !== "display_products" && command !== "integrate")
              setNotice(null);
          }
          if (
            command !== "integration_autoprocess_poll" &&
            command !== "live_stream_poll"
          )
            setError(null);
          if (command === "workflow_settings")
            setState((s) =>
              s
                ? {
                    ...s,
                    calibration: {
                      ...s.calibration,
                      workflow: { ...s.calibration.workflow, ...args },
                    },
                  }
                : s,
            );
          navigationTrace("command-start", { action: command });
          const startEuxfelEpoch = euxfelCommitEpoch.current;
          let superseded = false;
          try {
            const outcome = await handleCommandResponse(
              {
                command,
                args,
                historyLabel,
                invoke,
                selectedPosition: currentLinked.current,
                pendingDrafts: () => pendingOptionDrafts.current,
                submit: () =>
                  submitWorkspaceCommand(
                    invoke,
                    call,
                    commandMode,
                    canDeferIntegration.current,
                  ),
                retryStoredMap: () => retryStoredMap(invoke, call, commandMode),
                detector: {
                  autoActive: () => detectorAutoActive.current,
                  raw: () =>
                    commandMode === "integration" && !correctedImageRef.current,
                  previous: (raw) =>
                    raw ? rawImageSource.current : imageSource.current,
                  autoLevels: () => {
                    const display = detectorDisplay.current;
                    return readImageAutoLevels(
                      display.name,
                      display.filterGaps,
                    );
                  },
                },
              },
              {
                apply,
                shouldApply: (result) => {
                  if (command === "integrate" || command === "display_products") {
                    const staleEpoch =
                      euxfelCommitEpoch.current !== startEuxfelEpoch;
                    const curRev = currentState.current?.revision;
                    const nextRev = result.state?.revision;
                    const staleRev =
                      typeof nextRev === "number" &&
                      typeof curRev === "number" &&
                      nextRev < curRev;
                    if (staleEpoch || staleRev) {
                      superseded = true;
                      return false;
                    }
                  }
                  return true;
                },
                trace: (event, result) =>
                  navigationTrace(event, {
                    action: command,
                    bufferId: result.image?.bufferId,
                  }),
                defer: (decision) => {
                  if (
                    document.activeElement instanceof HTMLElement &&
                    document.activeElement !== document.body
                  )
                    calibrationResetOpener.current = document.activeElement;
                  if (decision.kind === "hdf5")
                    setHdf5SourceRequest(decision.request);
                  else setCalibrationResetRequest(decision.request);
                },
                drafts: {
                  integration: resetIntegrationDraft,
                  geometry: resetGeometryDraft,
                  fit: resetFitDraft,
                },
                workflow: {
                  notice: setNotice,
                  error: setError,
                  clearPicks: () =>
                    setSelectedPicks((previous) =>
                      previous.length ? [] : previous,
                    ),
                  calibrationStep: setCalibrationStep,
                },
                success: (result) => {
                  if (
                    command === "estimate_distortion" &&
                    result.distortionPreview
                  ) {
                    setDistortionPreview(result.distortionPreview);
                  } else if (
                    [
                      "open_image",
                      "open_external_frame",
                      "new_project",
                      "open_project",
                      "reset_calibration",
                      "configuration",
                      "image_transform",
                      "open_calibration",
                      "detector_file",
                      "calibration_setup",
                    ].includes(command)
                  ) {
                    setDistortionPreview(null);
                  }
                  if (result.autoMaskNotice) {
                    setAutoMaskUndoAvailable(true);
                  } else if (
                    [
                      "open_image",
                      "open_external_frame",
                      "next_image",
                      "select_image_source",
                      "new_project",
                      "open_project",
                      "reset_calibration",
                      "configuration",
                      "undo_mask",
                      "redo_mask",
                      "clear_mask",
                      "mask_edit",
                      "mask_stroke",
                      "mask_file",
                    ].includes(command)
                  ) {
                    setAutoMaskUndoAvailable(false);
                  }
                  if (command === "auto_calibrate" && result.wavelengthHint) {
                    setWavelengthHint(result.wavelengthHint);
                  } else if (
                    [
                      "auto_calibrate",
                      "calibrate",
                      "manual_geometry",
                      "open_calibration",
                      "reset_calibration",
                      "calibration_setup",
                      "configuration",
                      "open_image",
                      "open_external_frame",
                      "new_project",
                      "open_project",
                    ].includes(command)
                  ) {
                    setWavelengthHint(null);
                  }
                  if (
                    !result.cancelled &&
                    ["save_project", "open_project", "new_project"].includes(
                      command,
                    )
                  ) {
                    setCleanRevision(
                      result.state?.revision ??
                        currentState.current?.revision ??
                        null,
                    );
                    if (command === "new_project") {
                      setCleanScxrdRevision(0);
                      setShowCombinationContributions(false);
                    } else if (command === "open_project") {
                      setShowCombinationContributions(false);
                      if (
                        Object.prototype.hasOwnProperty.call(result, "scxrd")
                      ) {
                        setCleanScxrdRevision(result.scxrd?.revision ?? 0);
                      }
                    }
                  } else if (
                    !result.cancelled &&
                    command === "scxrd_file" &&
                    ((args as { operation?: string })?.operation === "save" ||
                      (args as { operation?: string })?.operation === "open")
                  ) {
                    setCleanScxrdRevision(result.scxrd?.revision ?? 0);
                  }
                  notifyScheduledSuccess(call, result);
                },
              },
            );
            if (command === "integrate") {
              if (outcome.status === "cancelled" && !superseded) {
                setCancelledIntegrationKey(
                  integrationDirtyKeyOf(currentState.current),
                );
              } else if (outcome.status === "applied") {
                setCancelledIntegrationKey(null);
              }
            }
            return outcome;
          } finally {
            if (quietBackgroundJob) {
              ++progressGeneration.current;
              setProgress(undefined);
              setQuietBackgroundProcessing(false);
            }
            if (!quiet) {
              ++progressGeneration.current;
              setProgress(undefined);
              setActiveCommand(null);
              setBusy("");
            }
          }
        },
        shouldRun,
      );
    },
    [
      apply,
      commands,
      resetIntegrationDraft,
      resetGeometryDraft,
      resetFitDraft,
      draftReplacement.request,
    ],
  );
  const correctionPreview = useCorrectionPreview(
    state,
    mode === "integration" && !settingsOpen,
    run,
    bridge,
  );
  beforePreviewCommand.current = correctionPreview.beforeCommand;
  useProcessingWorkerPreference(state, !busy, run);
  const changeConfigurationControls = useCallback(
    (show: boolean) => {
      if (
        !currentState.current ||
        busy ||
        commands.busy ||
        integrationDraft.dirty
      )
        return;
      const combination = currentState.current.combination;
      if (!show && (combination?.patterns || combination?.cakes)) {
        void run(
          "combination_settings",
          { patterns: false, cakes: false },
          "Disabling configurations…",
          () => {
            setShowCombinationContributions(false);
            setShowConfigurationControls(false);
          },
        );
      } else {
        if (!show) setShowCombinationContributions(false);
        setShowConfigurationControls(show);
      }
    },
    [busy, integrationDraft.dirty, run],
  );
  useEffect(() => {
    if (!isEuxfelEnabled()) return;
    registerEuxfelRefresh(() => run("state", {}, "Updating EuXFEL run…"));
    registerEuxfelLocalFileOpener((path) =>
      run("open_image", { path }, "Opening image…"),
    );
    registerEuxfelErrorReporter((message) => setError(message));
    let euxfelBusyCount = 0;
    let euxfelActionSeq = 0;
    const euxfelBusyLabel = (
      action: string,
      payload?: Record<string, unknown>,
    ): string => {
      switch (action) {
        case "euxfel_open_run":
        case "euxfel_step_run":
        case "euxfel_open_latest":
          return "Loading EuXFEL run";
        case "euxfel_configure":
          return "Updating EuXFEL view";
        case "select_image_source":
          return "Switching detector";
        case "live_stream_control":
          return "Updating live stream";
        case "euxfel_live_dark":
          if (payload?.operation === "toggle") return "Updating live dark";
          if (payload?.operation === "clear") return "Clearing live dark";
          return payload?.latest === false
            ? "Loading EuXFEL run dark"
            : "Loading latest run dark";
        default:
          return "Loading EuXFEL frame";
      }
    };
    registerEuxfelExecutor(async (action, payload) => {
      const isSilentDark =
        action === "euxfel_live_dark" && payload.silent === true;
      const isQuietLiveControl =
        action === "live_stream_control" &&
        (payload.operation === "pause" ||
          payload.operation === "resume" ||
          payload.operation === "set_playback_linked");
      const invoke = bridge.current;
      if (!invoke) {
        const msg = "Web transport is not connected.";
        if (action !== "euxfel_poll_latest" && !isSilentDark) setError(msg);
        return { ok: false, error: msg };
      }
      const trackLoading =
        action !== "euxfel_poll_latest" && !isSilentDark && !isQuietLiveControl;
      const cleanPayload = isSilentDark
        ? Object.fromEntries(
            Object.entries(payload).filter(([k]) => k !== "silent"),
          )
        : payload;
      const deferrableEuxfel =
        action === "euxfel_open_run" ||
        action === "euxfel_step_run" ||
        action === "euxfel_configure" ||
        action === "euxfel_open_latest" ||
        action === "select_image_source";
      const effectivePayload =
        deferrableEuxfel &&
        activeMode.current === "mask" &&
        cleanPayload.defer_integration === undefined
          ? { ...cleanPayload, defer_integration: true }
          : cleanPayload;
      const mySeq =
        trackLoading || isQuietLiveControl
          ? ++euxfelActionSeq
          : euxfelActionSeq;
      if (trackLoading) {
        setError(null);
        euxfelBusyCount += 1;
        setActiveCommand("euxfel_load");
        setBusy(euxfelBusyLabel(action, cleanPayload));
      }
      try {
        let raw: Record<string, unknown> | undefined;
        try {
          raw = (await (
            invoke as unknown as (
              act: string,
              args: Record<string, unknown>,
            ) => Promise<Record<string, unknown>>
          )(action, effectivePayload)) as Record<string, unknown> | undefined;
        } catch (err) {
          if (!isSilentDark && mySeq !== euxfelActionSeq) {
            return { ok: true, unchanged: true };
          }
          const msg = err instanceof Error ? err.message : String(err);
          if (trackLoading) setError(msg);
          return { ok: false, error: msg };
        }
        if (!isSilentDark && mySeq !== euxfelActionSeq) {
          return { ok: true, unchanged: true };
        }
        if (!raw || raw.ok === false) {
          const msg =
            typeof raw?.error === "string"
              ? raw.error
              : "EuXFEL command failed.";
          if (trackLoading) setError(msg);
          return { ok: false, error: msg };
        }
        if (raw.unchanged === true) {
          return {
            ok: true,
            unchanged: true,
            pendingRun:
              typeof raw.pendingRun === "number" ? raw.pendingRun : undefined,
            pendingError:
              typeof raw.pendingError === "string"
                ? raw.pendingError
                : undefined,
          };
        }
        if (raw.cancelled === true) {
          return { ok: true, unchanged: true };
        }
        const nextRev = (raw.state as { revision?: number } | undefined)
          ?.revision;
        const curRev = currentState.current?.revision;
        if (
          typeof nextRev === "number" &&
          typeof curRev === "number" &&
          nextRev < curRev
        ) {
          return { ok: true, unchanged: true };
        }
        let prepared = raw as unknown as Response;
        const useRaw =
          activeMode.current === "integration" && !correctedImageRef.current;
        const prevRaster = useRaw
          ? rawImageSource.current
          : imageSource.current;
        if (detectorAutoActive.current) {
          try {
            const display = detectorDisplay.current;
            prepared = await prepareDetectorImage(
              invoke,
              prepared,
              prevRaster,
              readImageAutoLevels(display.name, display.filterGaps),
              useRaw,
            );
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err);
            if (trackLoading) setError(msg);
            return { ok: false, error: msg };
          }
        }
        // Re-check sequence, revision, and configuration after awaiting
        // prepareDetectorImage so a superseded load or concurrent configuration
        // switch is never overwritten by a stale EuXFEL reply.
        if (!isSilentDark && mySeq !== euxfelActionSeq) {
          return { ok: true, unchanged: true };
        }
        const latestCurRev = currentState.current?.revision;
        const nextCfg = prepared.state?.configurationIndex;
        const latestCfg = currentState.current?.configurationIndex;
        if (
          (typeof nextRev === "number" &&
            typeof latestCurRev === "number" &&
            nextRev < latestCurRev) ||
          (typeof nextCfg === "number" &&
            typeof latestCfg === "number" &&
            nextCfg !== latestCfg)
        ) {
          return { ok: true, unchanged: true };
        }
        const nextRaster = useRaw ? prepared.rawImage : prepared.image;
        const sizeChanged = Boolean(
          prevRaster &&
          nextRaster &&
          (prevRaster.width !== nextRaster.width ||
            prevRaster.height !== nextRaster.height),
        );
        const isFileOpen =
          action === "open_image" &&
          typeof payload.path === "string" &&
          payload.path.length > 0;
        if (
          isFileOpen ||
          action === "euxfel_open_run" ||
          action === "euxfel_step_run" ||
          action === "euxfel_open_latest" ||
          action === "select_image_source"
        ) {
          setSelectedPicks((previous) => (previous.length ? [] : previous));
        }
        const companionWarnings = (
          raw.euxfel as { companionWarnings?: unknown } | undefined
        )?.companionWarnings;
        if (Array.isArray(companionWarnings) && companionWarnings.length > 0) {
          setNotice(
            companionWarnings
              .filter((w): w is string => typeof w === "string" && w.length > 0)
              .join(" · "),
          );
        }
        const retainClick =
          action === "live_stream_control" &&
          cleanPayload.operation !== "select_source" &&
          !isFileOpen &&
          !sizeChanged;
        euxfelCommitEpoch.current += 1;
        apply(prepared, isFileOpen || sizeChanged, retainClick);
        return { ok: true };
      } finally {
        if (trackLoading) {
          euxfelBusyCount = Math.max(0, euxfelBusyCount - 1);
          if (euxfelBusyCount === 0) {
            setActiveCommand((cur) => (cur === "euxfel_load" ? null : cur));
            setBusy((cur) =>
              cur.startsWith("Loading EuXFEL") ||
              cur === "Updating EuXFEL view" ||
              cur === "Switching detector" ||
              cur === "Updating live stream" ||
              cur === "Loading latest run dark" ||
              cur === "Updating live dark" ||
              cur === "Clearing live dark"
                ? ""
                : cur,
            );
          }
        }
      }
    });
    return () => {
      registerEuxfelExecutor(null);
      registerEuxfelLocalFileOpener(null);
      registerEuxfelErrorReporter(null);
      registerEuxfelRefresh(null);
    };
  }, [run, apply]);
  useEffect(() => {
    setSkipRawImageProvider(
      () => activeMode.current === "integration" && correctedImageRef.current,
    );
    const unsubTransfer = subscribeTransferStatus(setTransferStatus);
    return () => {
      setSkipRawImageProvider(null);
      unsubTransfer();
    };
  }, []);
  useEffect(() => {
    if (state?.combination?.patterns || state?.combination?.cakes)
      setShowConfigurationControls(true);
  }, [state?.combination?.patterns, state?.combination?.cakes]);
  useEffect(() => {
    if (!navigationTimingEnabled) return;
    const probe = {
      run: withCommandMessage(run, "Preparing navigation benchmark…", {
        queueIfBusy: false,
        replaceDrafts: true,
      }),
      state: () => currentState.current,
      image: () => imageSource.current,
      series: () => ({ batch: batch ?? null, map: map ?? null }),
    };
    window.__dioptasNavigationProbe = probe;
    return () => {
      if (window.__dioptasNavigationProbe === probe)
        delete window.__dioptasNavigationProbe;
    };
  }, [run, batch, map]);
  useLayoutEffect(() => {
    navigationTrace("react-commit", {
      revision: state?.revision,
      bufferId: image?.bufferId,
    });
  }, [state?.revision, image?.bufferId]);
  useBackendReload((message, restored, failed) => {
    setNotice(message);
    const update = beginBackendUpdate(message, restored, failed);
    if ((restored || failed) && bridge.current)
      void refreshBackendSnapshots(
        bridge.current,
        (result) => {
          if (isCurrentBackendUpdate(update)) apply(result, false, true);
        },
        !!scxrd?.frames,
        restored,
      )
        .then((missingScan) => {
          if (missingScan && isCurrentBackendUpdate(update))
            publishBackendGuidance({
              kind: "lost-scan",
              message: lostCrystalScanMessage,
            });
        })
        .catch((error) => {
          if (isCurrentBackendUpdate(update)) setError(String(error));
        });
  });
  useNativePhaseEditorSync(run, state?.revision);
  useEffect(() => {
    if (mode !== "integration" || !state?.integration.autoProcess) return;
    const timer = setInterval(() => {
      if (!settingsOpen) void run("integration_autoprocess_poll", {}, "");
    }, 1000);
    return () => clearInterval(timer);
  }, [mode, state?.integration.autoProcess, settingsOpen, run]);
  const liveConnected = Boolean(state?.liveStream?.connected);
  const livePaused = Boolean(state?.liveStream?.paused);
  useEffect(() => {
    if (mode !== "integration" || !liveConnected) return;
    const intervalMs = livePaused ? 500 : 200;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const tick = async () => {
      const started = performance.now();
      if (!settingsOpen) {
        await run("live_stream_poll", {}, "");
      }
      if (cancelled) return;
      const elapsed = performance.now() - started;
      const delay = Math.max(50, intervalMs - elapsed);
      timer = setTimeout(() => {
        void tick();
      }, delay);
    };
    timer = setTimeout(() => {
      void tick();
    }, intervalMs);
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [mode, liveConnected, livePaused, settingsOpen, run]);
  const integrationDirtyKey = integrationDirtyKeyOf(state);
  const autoIntegrateCancelled = Boolean(
    cancelledIntegrationKey && cancelledIntegrationKey === integrationDirtyKey,
  );
  const combinationNeedsWarmup = Boolean(
    state?.combination?.ready &&
      (state.combination.patterns || state.combination.autoMatch),
  );
  const autoIntegratePaused =
    settingsOpen ||
    autoIntegrateCancelled ||
    (mode === "map" && Boolean(map) && !combinationNeedsWarmup);
  useEffect(() => {
    if (
      cancelledIntegrationKey &&
      (!state?.integrationDirty ||
        cancelledIntegrationKey !== integrationDirtyKey)
    ) {
      setCancelledIntegrationKey(null);
    }
  }, [cancelledIntegrationKey, state?.integrationDirty, integrationDirtyKey]);
  useEffect(() => {
    if (
      state?.integrationDirty &&
      state.hasImage &&
      state.calibrated &&
      !busy &&
      !error &&
      !autoIntegratePaused &&
      mode !== "mask"
    )
      void run(
        "integrate",
        {},
        state.combination?.patterns && state.combination?.ready
          ? "Updating combined pattern…"
          : "Integrating image and cake…",
      );
  }, [
    state?.integrationDirty,
    state?.hasImage,
    state?.calibrated,
    state?.combination?.patterns,
    state?.combination?.ready,
    busy,
    error,
    autoIntegratePaused,
    mode,
    run,
  ]);
  useEffect(() => {
    const ringContext = JSON.stringify([
      clickContext(state),
      state?.calibration.calibrant,
    ]);
    const missingRings =
      requestedRings &&
      !rings.length &&
      requestedRingContext.current !== ringContext;
    if (
      supportsRequestedProducts.current &&
      ((requestedCake && !cake) || missingRings) &&
      state?.hasImage &&
      state.calibrated &&
      !state.integrationDirty &&
      !busy &&
      !error &&
      !requestingCake.current
    ) {
      requestingCake.current = true;
      if (requestedRings) requestedRingContext.current = ringContext;
      void run(
        "display_products",
        { cake: requestedCake, rings: requestedRings },
        requestedCake ? "Preparing cake…" : "Preparing calibration rings…",
      ).finally(() => {
        requestingCake.current = false;
      });
    }
  }, [
    requestedCake,
    requestedRings,
    rings.length,
    state,
    cake,
    state?.hasImage,
    state?.calibrated,
    state?.integrationDirty,
    busy,
    error,
    run,
  ]);
  const recovery = useSessionRecovery({
    ui: {
      // Single-crystal recipes have separate persistence from powder projects.
      mode: mode === "scxrd" ? "calibration" : mode,
      calibrationStep,
      validationConvention,
      integrationDisplay,
      showConfigurationControls,
      showRings,
      showNumbers,
      pickingEnabled,
      ring,
      logImage,
      palette,
      limits,
      detectorAuto: detectorAutoActive.current,
      cakeLog,
      cakePalette,
      cakeLimits,
      cakeAuto: cakeAutoActive.current,
      detectorPreferences,
      multiDetectorPreferences,
      cakePreferences,
      sqrtPattern,
      correctedImage,
      cakeShift,
    },
    refresh: async () => {
      let displayed = false;
      await run(
        "state",
        {},
        "Restoring workspace…",
        (result: Response) => {
          if (!result.state) return;
          resetIntegrationDraft(result.state);
          resetGeometryDraft(result.state.calibration);
          resetFitDraft(result.state.calibration);
          displayed = true;
        },
        undefined,
        true,
        true,
      );
      if (!displayed)
        throw new Error("The restored workspace could not be displayed.");
    },
    openStartup: async (action, path) => {
      if (action === "open_project")
        await run(
          "open_project",
          { path, defer_integration: true },
          "Opening requested project…",
        );
      else if (action === "open_calibration")
        await run(
          "open_calibration",
          { path },
          "Opening requested calibration…",
        );
      else if (action === "open_image")
        await run("open_image", { path }, "Opening requested image…");
    },
    restoreUi: (ui) => {
      if (ui.mode !== undefined) setMode(ui.mode);
      if (ui.calibrationStep !== undefined)
        setCalibrationStep(
          ui.calibrationStep === 3 ? 1 : Math.min(2, ui.calibrationStep),
        );
      if (ui.validationConvention !== undefined)
        setValidationConvention(ui.validationConvention);
      if (ui.integrationDisplay !== undefined)
        setIntegrationDisplay(ui.integrationDisplay);
      if (ui.showConfigurationControls !== undefined)
        setShowConfigurationControls(ui.showConfigurationControls);
      if (ui.showRings !== undefined) setShowRings(ui.showRings);
      if (ui.showNumbers !== undefined) setShowNumbers(ui.showNumbers);
      if (ui.pickingEnabled !== undefined) setPickingEnabled(ui.pickingEnabled);
      if (ui.ring !== undefined) setRing(ui.ring);
      if (ui.logImage !== undefined) setLogImage(ui.logImage);
      if (ui.palette !== undefined) setPalette(ui.palette);
      if (ui.limits !== undefined) setLimits(ui.limits);
      if (ui.detectorAuto !== undefined)
        detectorAutoActive.current = ui.detectorAuto;
      if (ui.cakeLog !== undefined) setCakeLog(ui.cakeLog);
      if (ui.cakePalette !== undefined) setCakePalette(ui.cakePalette);
      if (ui.cakeLimits !== undefined) setCakeLimits(ui.cakeLimits);
      if (ui.cakeAuto !== undefined) cakeAutoActive.current = ui.cakeAuto;
      if (ui.detectorPreferences !== undefined)
        setDetectorPreferences(ui.detectorPreferences);
      if (ui.multiDetectorPreferences !== undefined)
        setMultiDetectorPreferences(ui.multiDetectorPreferences);
      if (ui.cakePreferences !== undefined)
        setCakePreferences(ui.cakePreferences);
      if (ui.sqrtPattern !== undefined) setSqrtPattern(ui.sqrtPattern);
      if (ui.correctedImage !== undefined) setCorrectedImage(ui.correctedImage);
      if (ui.cakeShift !== undefined) setCakeShift(ui.cakeShift);
    },
  });
  useEffect(() => {
    let mounted = true;
    connect()
      .then(async (invoke) => {
        if (!mounted) return;
        const displayInvoke = withRequestedProducts(
          invoke,
          () => requestedProductsRef.current,
        );
        bridge.current = <const A extends CommandInvocation>(
          ...call: CheckedInvocation<A>
        ) =>
          supportsRequestedProducts.current
            ? forwardInvoke(displayInvoke, call)
            : forwardInvoke(invoke, call);
        const startupProject = webBootstrap()?.initialProject;
        await run(
          "state",
          {},
          startupProject ? `Loading ${startupProject}…` : "Opening workspace…",
          startupProject
            ? (result: Response) => {
                if (!result.state) return;
                resetIntegrationDraft(result.state);
                resetGeometryDraft(result.state.calibration);
                resetFitDraft(result.state.calibration);
                setCleanRevision(result.state.revision);
                if (!userSelectedMode.current) {
                  setMode(
                    result.state.calibrated ? "integration" : "calibration",
                  );
                }
                if ((result.state.configurationCount ?? 1) > 1) {
                  setShowConfigurationControls(true);
                }
              }
            : undefined,
        );
        if (mounted) await recovery.start();
      })
      .catch((e) => {
        if (mounted) {
          setError(String(e.message));
          setActiveCommand(null);
          setBusy("");
        }
      });
    return () => {
      mounted = false;
      ++hoverSequence.current;
      hoverLatest.current = null;
      if (hoverTimer.current) clearTimeout(hoverTimer.current);
    };
  }, [
    run,
    recovery.start,
    resetIntegrationDraft,
    resetGeometryDraft,
    resetFitDraft,
  ]);
  useEffect(() => {
    if (!busy && !quietBackgroundProcessing) {
      setProgress(undefined);
      return;
    }
    let active = true;
    let polling = false;
    const timer = setInterval(() => {
      if (polling) return;
      polling = true;
      // Consecutive quiet edits can share a render; capture the active job
      // for each poll so a completed edit cannot suppress its successor.
      const generation = progressGeneration.current;
      void bridge
        .current?.("progress")
        .then((r) => {
          if (active && generation === progressGeneration.current && r.ok)
            setProgress(r.progress);
        })
        .catch(() => {})
        .finally(() => {
          polling = false;
        });
    }, 150);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [busy, quietBackgroundProcessing]);
  useWorkspaceShortcuts({
    run,
    currentState,
    hasSeries: Boolean(map || batch),
    canPick: canSwitchToPick,
    mode,
    setMode,
    onPickShortcut: () => {
      setMode("calibration");
      setCalibrationStep(2);
      setManualSection("peaks");
      setPickingEnabled(true);
    },
    setPickingEnabled,
    selectedPicks,
    setSelectedPicks,
    maskTools,
    plotViews,
    mapPlotViews,
    setResetKey,
    setMapResetKey,
    settingsOpen,
    changeConfigurationControls,
    showConfigurationControls,
    scxrdDraftDirty,
    setNotice,
    imageFileStep,
  });
  const checkUpdatesNow = appUpdate.checkNow;
  const menuContext = useRef({
    ready: !!state && !busy,
    hasSeries: !!map || !!batch,
    scxrdFrames: !!scxrd?.frames,
    flipud: maskTools.flipud,
  });
  menuContext.current = {
    ready: !!state && !busy,
    hasSeries: !!map || !!batch,
    scxrdFrames: !!scxrd?.frames,
    flipud: maskTools.flipud,
  };
  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const unlisten = listen<string>("dioptas-menu-action", (event) => {
      if (!active) return;
      if (document.querySelector('dialog[open], [role="dialog"]')) return;
      const action = event.payload;
      if (action === "settings") {
        toggleSettings();
        return;
      }
      if (action === "shortcuts") {
        setSettingsSection(3);
        setSettingsOpen(true);
        return;
      }
      if (action === "check-updates") {
        setSettingsSection(0);
        setSettingsOpen(true);
        checkUpdatesNow();
        return;
      }
      const ctx = menuContext.current;
      if (!ctx.ready) return;
      setSettingsOpen(false);
      const s = currentState.current;
      const curMode = activeMode.current;
      if (action === "new-project") {
        if (
          curMode !== "scxrd" &&
          (s?.configurationLabels ||
            s?.hasImage ||
            s?.projectPath ||
            ctx.hasSeries)
        ) {
          void run("new_project", {}, "Starting new workspace…");
        }
      } else if (action === "open-image") {
        if (curMode === "scxrd") {
          void run(
            "scxrd_file",
            { operation: "open" },
            "Opening single-crystal recipe…",
          );
        } else {
          void run(
            "open_image",
            curMode === "integration"
              ? {
                  multiple: true,
                  batch_mode: s?.integration.imageBatchMode ?? "integrate",
                }
              : {},
            "Opening image…",
          );
        }
      } else if (action === "open-project") {
        if (curMode === "scxrd") {
          void run(
            "scxrd_file",
            { operation: "open" },
            "Opening single-crystal recipe…",
          );
        } else {
          void run(
            "open_project",
            { defer_integration: true },
            "Opening project…",
          );
        }
      } else if (action === "save") {
        if (curMode === "scxrd") {
          if (ctx.scxrdFrames)
            void run(
              "scxrd_file",
              { operation: "save" },
              "Saving single-crystal recipe…",
            );
        } else if (curMode === "mask") {
          if (s?.hasImage)
            void run(
              "mask_file",
              { save: true, flipud: ctx.flipud },
              "Saving…",
            );
        } else if (s?.projectPath) {
          void run("save_project", { path: s.projectPath }, "Saving project…");
        } else if (s?.configurationLabels || s?.hasImage || ctx.hasSeries) {
          void run("save_project", {}, "Saving project…");
        }
      } else if (action === "save-as") {
        if (
          curMode !== "scxrd" &&
          (s?.configurationLabels ||
            s?.hasImage ||
            s?.projectPath ||
            ctx.hasSeries)
        ) {
          const projectPath = s?.projectPath ?? null;
          const sep = projectPath
            ? Math.max(
                projectPath.lastIndexOf("/"),
                projectPath.lastIndexOf("\\"),
              )
            : -1;
          const directory =
            projectPath && sep > 0 ? projectPath.slice(0, sep) : undefined;
          const suggested_name = s?.projectName ?? undefined;
          void run(
            "save_project",
            {
              ...(suggested_name ? { suggested_name } : {}),
              ...(directory ? { directory } : {}),
            },
            "Saving project…",
          );
        }
      }
    });
    return () => {
      active = false;
      void unlisten.then((stop) => stop());
    };
  }, [checkUpdatesNow, run, toggleSettings]);
  const onPatternHover = useCallback(
    (point: PatternHover | null) => {
      reportPlot(
        "pattern",
        point
          ? {
              ...patternReading(point, state?.geometry.wavelength),
              hint:
                point.hint ??
                "Left drag zooms · right drag pans · right double-click restores the fitted view.",
            }
          : null,
      );
    },
    [reportPlot, state?.geometry.wavelength],
  );
  const sampleHover = useCallback(function scheduleHover() {
    if (hoverTimer.current || hoverRequest.current || !hoverLatest.current)
      return;
    hoverTimer.current = setTimeout(
      async () => {
        hoverTimer.current = null;
        const latest = hoverLatest.current;
        if (!latest) return;
        hoverLastSent.current = performance.now();
        if (commands.busy || !bridge.current) {
          scheduleHover();
          return;
        }
        const sample = { x: Math.floor(latest.x), y: Math.floor(latest.y) };
        hoverRequest.current = true;
        const epoch = hoverSequence.current;
        try {
          const result = await bridge.current("pixel", {
            ...sample,
            raw:
              activeMode.current === "integration" &&
              !correctedImageRef.current,
          });
          // Publish coordinates and intensity together; pending reads must not
          // replace a valid reading with a temporary missing-value marker.
          if (epoch === hoverSequence.current && result.ok)
            setPixel(result.pixel ?? null);
        } catch {
          /* Closing a window can reject its pending readout. */
        } finally {
          hoverRequest.current = false;
          const pending = hoverLatest.current;
          // Coalesce movement during the request, including the last position
          // when the mouse stops before the outstanding response arrives.
          if (
            pending &&
            (epoch !== hoverSequence.current ||
              Math.floor(pending.x) !== sample.x ||
              Math.floor(pending.y) !== sample.y)
          )
            scheduleHover();
        }
      },
      Math.max(0, 100 - (performance.now() - hoverLastSent.current)),
    );
  }, []);
  sampleHoverRef.current = sampleHover;
  const onHover = useCallback(
    (point: { x: number; y: number } | null) => {
      hoverLatest.current = point;
      if (!point) {
        ++hoverSequence.current;
        if (hoverTimer.current) clearTimeout(hoverTimer.current);
        hoverTimer.current = null;
        setPixel(null);
        return;
      }
      sampleHover();
    },
    [sampleHover],
  );
  useEffect(() => {
    reportPlot(
      "detector",
      pixel
        ? {
            ...detectorReading(
              pixel,
              image ? image.fullHeight - 1 - pixel.y : pixel.y,
              state?.geometry.wavelength,
            ),
            hint:
              mode === "mask"
                ? shapeHelp[maskTools.shape]
                : "Left drag zooms · right drag pans · right double-click restores the fitted view.",
          }
        : null,
    );
  }, [
    pixel,
    image?.fullHeight,
    mode,
    maskTools.shape,
    reportPlot,
    state?.geometry.wavelength,
  ]);
  useEffect(() => {
    onHover(null);
    clearPlot();
  }, [mode, settingsOpen, onHover, clearPlot]);
  useLayoutEffect(() => {
    onHover(null);
    clearPlot();
  }, [correctionPreview.map?.kind, onHover, clearPlot]);
  const positionContext = clickContext(state);
  useEffect(() => {
    if (retainedClickContext.current === positionContext) return;
    setClickedReading(null);
    setLocalImageClick(null);
    setLocalPatternClick(undefined);
  }, [positionContext]);
  useEffect(() => setLocalPatternClick(undefined), [state?.unit]);
  const shownLinked = linkedClicks ? linked : undefined;

  const cakeClick = useMemo(() => {
    const view = displayedCake ?? cake;
    if (!view || linked?.azimuth == null) return null;
    const [low, high] = view.azimuthRange;
    const period =
      ((high - low) * view.fullHeight) / Math.max(1, view.fullHeight - 1);
    const azi =
      period >= 359
        ? low + ((((linked.azimuth - low) % 360) + 360) % 360)
        : linked.azimuth;
    if (azi < low || azi > high) return null;
    const source = radialValues(
      linked.twoTheta,
      "2th_deg",
      state?.geometry.wavelength,
    )[view.unit];
    if (source == null || !Number.isFinite(source)) return null;
    return {
      x: cakeSourcePixel(view, source),
      y: ((azi - low) / (high - low)) * view.fullHeight,
    };
  }, [linked, displayedCake, cake, state?.geometry.wavelength]);
  const clickPositionReading =
    clickedReading && linked && state
      ? {
          text: clickedReading.text,
          fields: [
            ...radialFields(
              linked.radial,
              state.unit,
              state.geometry.wavelength,
              patternResolution,
            ),
            ...(linked.azimuth == null
              ? []
              : [
                  {
                    label: "χ",
                    title: "Azimuth χ (°)",
                    kind: "coordinate" as const,
                    value: coordinateValue(
                      linked.azimuth,
                      linkedClicks && cake
                        ? (cakePixelResolution.y / cake.fullHeight) *
                            (cake.azimuthRange[1] - cake.azimuthRange[0])
                        : 0.1,
                    ),
                  },
                ]),
          ],
        }
      : clickedReading
        ? {
            ...clickedReading,
            fields: clickedReading.fields?.filter((f) => !!f.unit) ?? [
              {
                label: "x",
                value: String(clickedReading.x),
                kind: "pixel" as const,
              },
              {
                label: "y",
                value: String(clickedReading.row),
                kind: "pixel" as const,
              },
            ],
          }
        : null;

  const requestGlassure = useCallback<CommandRequestReader>(
    <const A extends CommandInvocation>(...call: CheckedInvocation<A>) => {
      if (!bridge.current) return Promise.resolve(undefined);
      return forwardInvoke(bridge.current, call);
    },
    [],
  );

  const ready = !!state && !busy;
  const plotLoading = resolvePlotLoading({
    activeCommand,
    busy,
    progress,
    startupProject: webBootstrap()?.initialProject,
    integrationDirty: !!state?.integrationDirty,
    integrationPaused: autoIntegratePaused,
    hasImage: !!state?.hasImage,
    calibrated: !!state?.calibrated,
    hasError: Boolean(error),
    mode,
    requestedCake,
    hasCake: Boolean(cake),
    transfer: transferStatus,
  });
  const glassure = useGlassureBridge({
    state,
    pattern,
    ready,
    hasPattern: Boolean(pattern),
    request: requestGlassure,
    onNotice: setNotice,
    onError: setError,
  });
  useIntegrationSettingsAutoApply(
    integrationDraft,
    ready,
    withScheduling(run, { queueIfBusy: true }),
  );
  const customInvoke = useCallback<Invoke>(
    <const A extends CommandInvocation>(...call: CheckedInvocation<A>) => {
      if (!bridge.current)
        return Promise.reject(new Error("The desktop bridge is unavailable."));
      return forwardInvoke(bridge.current, call);
    },
    [],
  );
  const customCommands = useCustomCommands(customInvoke, state);
  const customHistoryActive = settingsOpen && customActionsOpen;
  const refreshCustomCommands = customCommands.request;
  useEffect(() => {
    // Pick up edits made to the settings file outside this window.
    if (customHistoryActive) void refreshCustomCommands();
  }, [customHistoryActive, refreshCustomCommands]);
  useLayoutEffect(() => {
    if (!customHistoryActive) return;
    const keyboard = (event: KeyboardEvent) => {
      const target =
        event.target instanceof Element ? event.target : document.body;
      if (
        event.defaultPrevented ||
        target.closest(
          'input, textarea, select, [contenteditable="true"], [role="dialog"], dialog',
        )
      )
        return;
      if (!(event.metaKey || event.ctrlKey)) return;
      const key = event.key.toLowerCase();
      if (key !== "z" && key !== "y") return;
      event.preventDefault();
      if (key === "y" || event.shiftKey) {
        if (customCommands.canRedo) void customCommands.redo();
      } else if (customCommands.canUndo) void customCommands.undo();
    };
    window.addEventListener("keydown", keyboard);
    return () => window.removeEventListener("keydown", keyboard);
  }, [
    customHistoryActive,
    customCommands.canUndo,
    customCommands.canRedo,
    customCommands.undo,
    customCommands.redo,
  ]);
  const mapWindowRevision = useRef({ value: map, revision: 0 });
  if (mapWindowRevision.current.value !== map) {
    mapWindowRevision.current = {
      value: map,
      revision: mapWindowRevision.current.revision + 1,
    };
  }
  const mapWindow = useMapWindow({
    run: withScheduling(run, { queueIfBusy: true }),
    // Like native child reads, browser popup reads use the processing worker's
    // serialization rather than being dropped during a quiet main-window edit.
    request: async <const A extends CommandInvocation>(
      ...call: CheckedInvocation<A>
    ) => (bridge.current ? forwardInvoke(bridge.current, call) : undefined),
    cancel: async () => {
      await bridge.current?.("cancel_refinement");
    },
    status: {
      clicked: clickPositionReading,
      ready,
      calibrated: !!state?.calibrated,
      largeText,
      error,
      revision: state?.revision,
      mapRevision: mapWindowRevision.current.revision,
      progress: progress
        ? {
            running: progress.running,
            current: progress.current,
            total: progress.total,
            label: progress.label,
            fps: progress.fps,
            elapsedSeconds: progress.elapsedSeconds,
          }
        : undefined,
    },
    onOpen: () => {
      setSettingsOpen(false);
      setMode("integration");
    },
    onDock: () => {
      setSettingsOpen(false);
      setMode("map");
    },
    onError: setError,
  });
  const mapRefreshAttempted = useRef(false);
  const lastMapRefresh = useRef(-Infinity);
  useEffect(() => {
    if (mode !== "map" || !map?.backgroundPending) {
      mapRefreshAttempted.current = false;
      return;
    }
    if (ready && !error && !mapRefreshAttempted.current) {
      const timer = setTimeout(
        () => {
          mapRefreshAttempted.current = true;
          lastMapRefresh.current = performance.now();
          void run("map_refresh", {}, "Updating map background…");
        },
        Math.max(
          0,
          Math.ceil(
            MAP_UPDATE_INTERVAL_MS -
              (performance.now() - lastMapRefresh.current),
          ),
        ),
      );
      return () => clearTimeout(timer);
    }
  }, [mode, map?.backgroundPending, ready, error, run]);
  const detectorWindow = useDetectorWindow(
    {
      largeText,
      reading:
        mode !== "map" &&
        plotReading &&
        ["detector", "cake", "profile"].includes(plotReading.source)
          ? plotReading
          : null,
      // The detached detector shares the inspection bookmark even when the
      // main window switches to Map after docking its companion.
      clicked: correctionPreview.map ? null : clickPositionReading,
      message: progress?.running
        ? processingProgressText(progress)
        : busy || "",
      error,
    },
    JSON.stringify([
      mode,
      state?.configurationContext ?? state?.configurationIndex,
      state?.revision,
      state?.selectedImageSource,
      state?.shape,
      state?.calibration.transformations,
    ]),
    setError,
    JSON.stringify([
      mode,
      state?.configurationContext ?? state?.configurationIndex,
    ]),
  );
  const mainPlotReading =
    mode !== "map" &&
    mode !== "scxrd" &&
    detectorWindow.detached &&
    plotReading &&
    ["detector", "cake", "profile"].includes(plotReading.source)
      ? null
      : plotReading;
  const inspectDetector = (point: {
    x: number;
    y: number;
    value: number | null;
  }) => {
    if (!ready || (!detectorInspects && mode !== "map") || !image) return;
    setLocalImageClick(point);
    setClickedReading({
      source: "detector",
      text: "Image click",
      x: Math.floor(point.x),
      row: image.fullHeight - 1 - Math.floor(point.y),
      value: point.value,
    });
    if (state?.calibrated && state.hasImage)
      void run(
        "validation_position",
        { source: "image", x: point.x, y: point.y },
        "",
        undefined,
        undefined,
        true,
      );
  };
  const inspectPattern = (point: PatternHover) => {
    if (!ready || (!linkedClicks && mode !== "map")) return;
    setLocalPatternClick({ x: point.x, unit: point.unit });
    setLocalImageClick(null);
    if (point.xResolution != null) setPatternResolution(point.xResolution);
    setClickedReading({
      source: "pattern",
      ...patternReading(point, state?.geometry.wavelength),
    });
    if (state?.calibrated && state.hasImage) {
      const x = radialValues(point.x, point.unit, state.geometry.wavelength)[
        state.unit
      ];
      if (x != null && Number.isFinite(x))
        void run(
          "validation_position",
          { source: "pattern", x },
          "",
          undefined,
          undefined,
          true,
        );
    }
  };
  const backgroundContext = (s: State | null) =>
    JSON.stringify([
      s?.unit,
      s?.configurationIndex,
      s?.imagePath,
      s?.selectedImageSource,
      s?.integration.patternName,
      s?.projectName,
    ]);
  const backgroundKey = backgroundContext(state);
  const liveBackground = useLiveBackground(
    backgroundKey,
    state?.integration.patternBackground ?? DEFAULT_BACKGROUND,
    (settings, isCurrent) => {
      return run(
        "integration_background",
        {
          enabled: settings.enabled,
          smoothing: settings.smoothing,
          iterations: settings.iterations,
          order: settings.order,
          range: settings.range,
        },
        "",
        undefined,
        () =>
          isCurrent() &&
          backgroundContext(currentState.current) === backgroundKey,
      );
    },
  );
  const inspectedBackground =
    mode === "integration" &&
    inspectBackground &&
    liveBackground.settings.enabled
      ? liveBackground.settings
      : undefined;
  const inspectedOriginal = inspectedBackground
    ? pattern?.backgroundCurves?.[0]
    : undefined;
  const originalPatternVisible = showOriginalPattern;
  // Curve payloads follow the visible OverlayModel order.
  const selectedOverlayIndex =
    state?.integration.overlays
      .filter((overlay) => overlay.visible)
      .findIndex((overlay) => overlay.uid === selectedOverlayUid) ?? -1;
  const displayedPattern = useMemo(
    () =>
      pattern && inspectedOriginal
        ? { ...pattern, x: inspectedOriginal.x, y: inspectedOriginal.y }
        : pattern,
    [pattern, inspectedOriginal],
  );
  const showContributions =
    mode === "integration" &&
    showCombinationContributions &&
    !!state?.combination?.patterns;
  const displayedCurves = useMemo(
    () =>
      mode === "integration"
        ? [
            ...(pattern?.curves ?? []).map((curve, index) => ({
              ...curve,
              selected: index === selectedOverlayIndex,
            })),
            ...(inspectedBackground
              ? (pattern?.backgroundCurves ?? []).slice(
                  inspectedOriginal ? 1 : 0,
                )
              : []),
            ...(showContributions
              ? (pattern?.combinationCurves ?? []).map((curve) => ({
                  ...curve,
                  foreground: true,
                  dashed: true,
                }))
              : []),
          ]
        : undefined,
    [
      mode,
      pattern?.curves,
      pattern?.backgroundCurves,
      pattern?.combinationCurves,
      selectedOverlayIndex,
      !!inspectedBackground,
      !!inspectedOriginal,
      showContributions,
    ],
  );
  const patternPlot = displayedPattern
    ? patternPlotSetup({
        pattern: displayedPattern,
        viewport: patternViewport(
          plotViews.pattern,
          plotViewContext(state),
          displayedPattern.unit,
          logPattern
            ? "log"
            : mode === "integration" && sqrtPattern
              ? "sqrt"
              : "linear",
          state?.geometry.wavelength,
        ),
        patternColor: mode === "integration" ? originalPatternColor : "#ffffff",
        showPattern: mode !== "integration" || originalPatternVisible,
        patternName: state?.integration.patternName,
        curves: displayedCurves,
        referenceLines:
          mode === "integration" ? pattern?.phaseLines : undefined,
        legendCurves: [
          ...(pattern?.curves ?? []),
          ...(showContributions ? (pattern?.combinationCurves ?? []) : []),
        ],
        showLegend: mode === "integration",
        linked: shownLinked,
        localPatternClick: linkedClicks ? localPatternClick : undefined,
        wavelength: state?.geometry.wavelength,
        onInspect: linkedClicks && ready ? inspectPattern : undefined,
      })
    : null;
  // The subtracted pattern can be cropped to the fitted range. Keep the slice
  // bounded by the original measurement so its edges can expand again.
  const backgroundX = pattern?.backgroundCurves?.[0]?.x ?? pattern?.x ?? [];
  const backgroundBounds = useMemo(
    () =>
      backgroundX.reduce<[number, number]>(
        ([min, max], x) =>
          Number.isFinite(x)
            ? [Math.min(min, x), Math.max(max, x)]
            : [min, max],
        [Infinity, -Infinity],
      ),
    [backgroundX],
  );
  const backgroundRange = inspectedBackground
    ? (liveBackground.settings.range ?? backgroundBounds)
    : undefined;
  const nextPhaseGuideKey = state
    ? JSON.stringify([
        state.configurationContext ?? state.configurationIndex,
        state.calibrated,
        state.hasImage,
        state.shape,
        state.geometry,
        state.unit,
        state.calibration?.detector,
        state.calibration?.pixelX,
        state.calibration?.pixelY,
        state.calibration?.detectorFile,
        state.calibration?.distortionFile,
        state.calibration?.detectorOrientation,
        state.calibration?.transformations,
        state.integration.phaseColdPressure,
        state.integration.phaseDacThermalPressureFactor,
        state.integration.phases,
        state.combination?.patterns,
        pattern?.phaseLines?.map((l) => [
          l.phaseIndex ?? -1,
          l.x,
          l.name,
          l.color,
          l.hkl,
        ]),
      ])
    : null;
  useEffect(() => {
    if (!showImagePhases) {
      phaseGuideRevision.current = null;
      phaseGuideKey.current = null;
      return;
    }
    if (
      mode === "integration" &&
      ready &&
      state &&
      phaseGuideKey.current !== nextPhaseGuideKey
    ) {
      const targetKey = nextPhaseGuideKey;
      phaseGuideKey.current = targetKey;
      phaseGuideRevision.current = state.revision;
      void run(
        "integration_phase_guides",
        state.supportsBinaryPhaseGuides ? { binary: true } : {},
        "",
        undefined,
        () => phaseGuideKey.current === targetKey,
      );
    }
  }, [mode, showImagePhases, nextPhaseGuideKey, ready, run]);
  const canIntegrate = !!state?.hasImage && !!state?.calibrated;
  const calibrationPreview =
    mode === "calibration" && busy ? progress?.calibration : undefined;
  const displayedRing = calibrationPreview?.activeRing ?? ring;
  const displayedCalibration =
    state?.calibration && calibrationPreview
      ? { ...state.calibration, picks: calibrationPreview.picks }
      : state?.calibration;
  const detectorPeaks = useMemo(
    () =>
      mode === "calibration"
        ? (displayedCalibration?.picks.flatMap((p, index) =>
            p.points.map(([y, x]) => ({
              x,
              y,
              ring: p.ring,
              selected: !calibrationPreview && selectedPicks.includes(index),
            })),
          ) ?? [])
        : [],
    [mode, displayedCalibration, calibrationPreview, selectedPicks],
  );
  const detectorRings = useMemo(
    () =>
      mode === "calibration"
        ? [
            ...(showRings ? (calibrationPreview?.rings ?? rings) : []),
            ...(shownLinked?.contours ?? []),
          ]
        : [
            ...(showImagePhases ? phaseGuides : []),
            ...(linked?.contours ?? []),
          ],
    [
      mode,
      showRings,
      calibrationPreview,
      rings,
      showImagePhases,
      phaseGuides,
      linked,
      shownLinked,
    ],
  );
  const cakeCalibrantLines = useMemo(
    () =>
      mode === "integration"
        ? showImagePhases
          ? phaseGuides
              .filter(
                (g, i, all) =>
                  all.findIndex(
                    (v) =>
                      v.phaseIndex === g.phaseIndex &&
                      v.reflectionIndex === g.reflectionIndex &&
                      v.twoTheta === g.twoTheta &&
                      v.color === g.color,
                  ) === i,
              )
              .map((g) => ({
                ring: 0,
                twoTheta: g.twoTheta!,
                color: g.color,
                lineWidth: g.lineWidth,
                opacity: g.opacity,
              }))
          : []
        : showRings
          ? state?.calibration.rings
          : undefined,
    [mode, showImagePhases, phaseGuides, showRings, state?.calibration],
  );
  const displayedRms =
    calibrationPreview?.rmsDegrees ?? state?.calibration.rmsDegrees;
  const fitPoints =
    state?.calibration.picks.reduce(
      (sum, group) => sum + group.points.length,
      0,
    ) ?? 0;
  const freeFitParameters = Object.values(
    fitDraft?.parameters ?? state?.calibration.parameters ?? {},
  ).filter((p) => p.refine).length;
  const validFitDraft =
    !fitDraft ||
    (Object.values(fitDraft.parameters).every((p) =>
      Number.isFinite(p.value),
    ) &&
      fitDraft.parameters.dist?.value > 0 &&
      fitDraft.parameters.wavelength?.value > 0 &&
      Number.isFinite(fitDraft.polarization) &&
      Math.abs(fitDraft.polarization) <= 1);
  const autoCalibrateReady =
    ready &&
    !!state?.hasImage &&
    !setupDirty &&
    !advancedDirty &&
    !geometryDirty &&
    validFitDraft;
  const autoCalibrateBlocker = !state?.hasImage
    ? "Open a calibrant image first."
    : geometryDirty
      ? "Apply geometry changes on Validate before auto-calibrating."
      : setupDirty
        ? "Finish entering valid detector pixel sizes on Calibrate."
        : advancedDirty
          ? "Finish entering valid refinement options."
          : !validFitDraft
            ? "Enter valid fit parameters."
            : "";
  const fitReady =
    ready &&
    (!!fitDraft || !!state?.calibration.setupConfirmed) &&
    !setupDirty &&
    !advancedDirty &&
    !geometryDirty &&
    validFitDraft &&
    fitPoints > 0 &&
    fitPoints >= freeFitParameters;
  const canSaveCalibration =
    ready &&
    !!state?.calibrated &&
    !state.calibration.fitDirty &&
    !setupDirty &&
    !geometryDirty;
  const fitBlocker = geometryDirty
    ? "Apply geometry changes on Validate before fitting."
    : setupDirty
      ? "Finish entering valid detector pixel sizes on Calibrate."
      : advancedDirty
        ? "Finish entering valid refinement options."
        : !validFitDraft
          ? "Enter valid fit parameters."
          : fitPoints < Math.max(1, freeFitParameters)
            ? `Select at least ${Math.max(1, freeFitParameters)} peaks for the current free parameters.`
            : "Processing…";
  const transferStatusMessage = transferStatus?.active
    ? transferStatus.total > 1
      ? `Transferring image (${transferStatus.received} / ${transferStatus.total} chunks)`
      : "Transferring image"
    : "";
  const powderStatusMessage =
    error ||
    transferStatusMessage ||
    (progress?.running
      ? processingProgressText(
          progress,
          mode === "integration" ? "Processing" : "Refining ring",
        )
      : busy ||
        notice ||
        maskSelection?.text ||
        (mode === "integration"
          ? batchWarning
          : mode === "map"
            ? mapWarning
            : null) ||
        ((geometryDirty || fitEditor.dirty) && mode !== "calibration"
          ? "Unapplied calibration edits; the current geometry is still in use."
          : null) ||
        plotReading?.hint ||
        (mode === "calibration" && calibrationStep === 2 && !fitReady
          ? fitBlocker
          : null) ||
        (mode === "calibration" && calibrationStep === 1 && geometryDirty
          ? "Apply geometry changes before refining or saving."
          : null) ||
        (mode === "calibration"
          ? !state?.hasImage
            ? "Open a calibrant image to begin."
            : [
                "Check calibrant, pixel sizes, and wavelength, then click Auto-calibrate.",
                state.calibration.fitDirty
                  ? "Ring selections changed. Calibrate or refine the geometry before saving."
                  : state.calibration.rmsDegrees != null
                    ? "Inspect fitted ring alignment and RMS, then save .poni."
                    : "Inspect ring overlays. This geometry has no fitted peak residual.",
                pickingEnabled
                  ? `Pick ring ${ring}. ${state.calibration.workflow.autoIncrement ? "Ring number increases after each pick." : "Ring number stays fixed."}`
                  : "Picking is off. Move over the plots to inspect coordinates and intensity.",
              ][calibrationStep]
          : mode === "map"
            ? map
              ? map.backgroundPending
                ? "Map background update pending."
                : "Select a map cell to inspect its detector image and pattern."
              : state?.calibrated
                ? "Build a map from detector images or a folder."
                : "Load a calibration to build a map."
            : mode === "mask"
              ? `${shapeHelp[maskTools.shape]} · ${number(state?.maskedPixels ?? 0, 0)} masked`
              : canIntegrate
                ? "Ready"
                : state?.hasImage
                  ? "Load a calibration to integrate this image."
                  : "Open a detector image to begin."));
  const statusMessage =
    mode === "scxrd"
      ? error ||
        (progress?.running
          ? processingProgressText(progress, "Single-crystal processing")
          : busy) ||
        (scxrdDraftDirty
          ? "Apply or reset the single-crystal settings draft first."
          : "") ||
        notice ||
        scxrd?.error ||
        (scxrd?.notice ? `Last action: ${scxrd.notice}` : "") ||
        (!scxrd?.frames ? "Open a rotation series." : "")
      : powderStatusMessage;
  const batchWindow = useBatchWindow({
    batch,
    run,
    request: requestGlassure,
    sendBatchToGlassure: glassure.sendBatch,
    status: {
      clicked: clickPositionReading,
      position: linked
        ? { x: linked.twoTheta, unit: "2th_deg" }
        : localPatternClick,
      ready,
      calibrated: !!state?.calibrated,
      largeText,
      error,
      revision: state?.revision,
      glassure: {
        available: glassure.available,
        supportsBatch: glassure.supportsBatch,
      },
      progress: progress
        ? {
            running: progress.running,
            current: progress.current,
            total: progress.total,
            label: progress.label,
            fps: progress.fps,
            elapsedSeconds: progress.elapsedSeconds,
          }
        : undefined,
    },
    onOpen: () => {
      setMode("integration");
      setBatchDockVisible(false);
      saveLayoutValue(layoutKeys.batchDocked, false);
      saveLayoutValue(layoutKeys.batchOpen, true);
    },
    onDock: () => {
      setMode("integration");
      setBatchDockVisible(true);
      saveLayoutValue(layoutKeys.batchDocked, true);
      saveLayoutValue(layoutKeys.batchOpen, true);
    },
    onClose: () => saveLayoutValue(layoutKeys.batchOpen, false),
    onError: setError,
    cancel: () => bridge.current?.("cancel_refinement"),
  });
  const openBatch = () => {
    clearPlot();
    setSettingsOpen(false);
    setMode("integration");
    const docked = readLayoutFlag(layoutKeys.batchDocked);
    saveLayoutValue(layoutKeys.batchOpen, true);
    if (docked) setBatchDockVisible(true);
    else batchWindow.open();
  };
  const activateBatch = () => {
    if (batchWindow.detached) {
      batchWindow.open();
    } else if (batchDockVisible) {
      clearPlot();
      setBatchDockVisible(false);
      saveLayoutValue(layoutKeys.batchOpen, false);
    } else {
      openBatch();
    }
  };
  const restoredBatchLayout = useRef(false);
  useEffect(() => {
    if (!ready || restoredBatchLayout.current) return;
    restoredBatchLayout.current = true;
    if (readLayoutFlag(layoutKeys.batchOpen)) openBatch();
  }, [ready]);
  const handledBatchOpen = useRef(0);
  useEffect(() => {
    if (handledBatchOpen.current === batchOpenRequest) return;
    handledBatchOpen.current = batchOpenRequest;
    openBatch();
  }, [batchOpenRequest]);
  const configurationControlsVisible =
    showConfigurationControls && !!state?.configurationLabels && !settingsOpen;
  const runImageControl = useMemo(
    () => withScheduling(run, { queueIfBusy: true }),
    [run],
  );
  const imageControls = (
    <IntegrationImageControls
      onUndock={detectorWindow.open}
      profile={showCakeProfile && integrationDisplay === "cake"}
      onProfile={() => {
        const enabled = showCakeProfile && integrationDisplay === "cake";
        if (!enabled) {
          setIntegrationDisplay("cake");
          correctionPreview.close();
        }
        setShowCakeProfile(!enabled);
      }}
      onSaveImage={async () => {
        const source = integrationDisplay === "cake" ? "cake" : "image";
        const exporter = (source === "cake" ? cakeExport : detectorExport)
          .current;
        if (!exporter && !detectorWindow.detached) return;
        let png: string;
        try {
          png = detectorWindow.detached
            ? await detectorWindow.png()
            : exporter!.png();
        } catch (error) {
          setError(String(error));
          return;
        }
        void runImageControl(
          "integration_save_image",
          {
            source,
            png_data: png,
            suggested_name: `${state?.imageName?.replace(/\.[^.]+$/, "") ?? "image"}${source === "cake" ? "_cake" : ""}.png`,
          },
          "Saving image…",
        );
      }}
      cakeShift={cakeShift}
      onCakeShift={setCakeShift}
      fullCake={
        !!cake &&
        (Math.abs(cake.azimuthRange[1] - cake.azimuthRange[0]) * cake.height) /
          Math.max(1, cake.height - 1) >=
          359
      }
      value={integrationDisplay}
      onChange={(value) => {
        correctionPreview.close();
        setIntegrationDisplay(value);
      }}
      state={state}
      ready={ready && !correctionPreview.map}
      run={runImageControl}
      showPhases={showImagePhases}
      onShowPhases={() => setShowImagePhases((v) => !v)}
      corrected={correctedImage}
      onCorrected={() => {
        const nextCorrected = !correctedImage;
        correctedImageRef.current = nextCorrected;
        setCorrectedImage(nextCorrected);
        if (detectorAutoActive.current)
          setLimits((nextCorrected ? image : rawImage)?.limits ?? limits);
        onHover(null);
        if (!nextCorrected && !rawImageSource.current && state?.hasImage) {
          void run("state", {}, "Loading raw image…");
        }
      }}
      roi={!!state?.integration.roi}
      onRoi={() => {
        const [h, w] = state?.shape ?? [1, 1];
        void runImageControl("integration_roi", {
          limits: state?.integration.roi
            ? null
            : [
                Math.floor(h * 0.1),
                Math.ceil(h * 0.9),
                Math.floor(w * 0.1),
                Math.ceil(w * 0.9),
              ],
        });
      }}
    />
  );
  const cakeNavigation = useCakeProfileNavigation(
    cakeWindowViewport,
    JSON.stringify([
      state?.configurationContext,
      cake?.fullWidth,
      cake?.fullHeight,
      cake?.unit,
      !!state?.combination?.cakes,
    ]),
    cake,
  );
  const profileVisible =
    showCakeProfile && integrationDisplay === "cake" && !correctionPreview.map;
  const imageProfile = (
    <CakeProfilePanel
      state={state}
      cake={
        cake
          ? { ...cake, azimuthRange: (displayedCake ?? cake).azimuthRange }
          : null
      }
      cakeView={cakeNavigation.cakeView}
      onAzimuthRange={cakeNavigation.onAzimuthRange}
      linked={linked}
      shift={cakeShift}
      bins={cakeProfileBins}
      onBins={setCakeProfileBins}
      ready={ready && !settingsOpen && profileVisible}
      run={runImageControl}
      reportPlot={reportPlot}
      onInspect={(azimuth) => {
        if (!linked) return;
        setLocalImageClick(null);
        setClickedReading({
          source: "profile",
          text: `Azimuth ${azimuth}°`,
        });
        void runImageControl("validation_position", {
          source: "cake",
          unit: "2th_deg",
          x: linked.twoTheta,
          azimuth,
        });
      }}
    />
  );
  const workspace = (
    <div
      className="app"
      data-text-size={largeText ? "large" : "normal"}
      onClickCapture={(event) => {
        if (calibrationResetRequest || !(event.target instanceof Element))
          return;
        const control = event.target.closest<HTMLElement>(
          "button, input, select",
        );
        if (control) calibrationResetOpener.current = control;
      }}
    >
      <div className="app-body">
        <nav className="mode-navigation" aria-label="Workspace modes">
          <WorkspaceModeButtons
            mode={settingsOpen ? null : mode}
            onSelect={(next) => {
              userSelectedMode.current = true;
              setSettingsOpen(false);
              setMode(next);
            }}
          />
          <div className="navigation-utilities">
            {mode !== "map" && detectorWindow.detached && (
              <Button
                className="workspace-nav"
                aria-label="Show detector window"
                title="Show detector window"
                onClick={detectorWindow.open}
              >
                <ArrowUpRight size={20} />
              </Button>
            )}
            <CustomCommandButtons
              controller={customCommands}
              ready={ready}
              onError={setError}
            />
            {mode === "scxrd" ? (
              <SingleCrystalHistory
                data={scxrd}
                ready={ready && !scxrdDraftDirty}
                run={run}
              />
            ) : (
              <HistoryControls
                state={state}
                mode={mode}
                ready={ready}
                customActive={customHistoryActive}
                custom={customCommands}
                run={run}
              />
            )}
            <div className="navigation-group" role="group" aria-label="Project">
              {state?.projectName && (
                <div className="navigation-project" title={state.projectName}>
                  {state.projectName}
                </div>
              )}
              <div className="navigation-project-grid">
                {mode !== "scxrd" && (
                  <Button
                    className="workspace-nav project-action"
                    aria-label="New project"
                    title="New project (clear workspace)"
                    disabled={
                      !ready ||
                      (!state?.configurationLabels &&
                        !state?.hasImage &&
                        !state?.projectPath &&
                        !map &&
                        !batch)
                    }
                    onClick={() =>
                      run("new_project", {}, "Starting new workspace…")
                    }
                  >
                    <FilePlus2 size={18} />
                  </Button>
                )}
                <Button
                  className="workspace-nav project-action"
                  aria-label={
                    mode === "scxrd"
                      ? "Open single-crystal recipe"
                      : "Open project"
                  }
                  title={
                    mode === "scxrd"
                      ? `Open single-crystal recipe · ${shortcutKeyLabel("Mod+O", isMacPlatform())}`
                      : "Open project"
                  }
                  disabled={!ready}
                  onClick={() =>
                    mode === "scxrd"
                      ? run(
                          "scxrd_file",
                          { operation: "open" },
                          "Opening single-crystal recipe…",
                        )
                      : run(
                          "open_project",
                          { defer_integration: true },
                          "Opening project…",
                        )
                  }
                >
                  <FolderOpen size={18} />
                </Button>
                <Button
                  className="workspace-nav project-action"
                  aria-label={
                    mode === "scxrd"
                      ? "Save single-crystal recipe"
                      : "Save project"
                  }
                  disabled={
                    !ready ||
                    (mode === "scxrd"
                      ? !scxrd?.frames
                      : !state?.configurationLabels &&
                        !state?.hasImage &&
                        !map &&
                        !batch)
                  }
                  onClick={() => {
                    if (mode === "scxrd") {
                      void run(
                        "scxrd_file",
                        { operation: "save" },
                        "Saving single-crystal recipe…",
                      );
                    } else if (state?.projectPath) {
                      void run(
                        "save_project",
                        { path: state.projectPath },
                        "Saving project…",
                      );
                    } else {
                      void run("save_project", {}, "Saving project…");
                    }
                  }}
                  aria-description={
                    geometryDirty || fitEditor.dirty || integrationDraft.dirty
                      ? "Projects save applied options. Unapplied option drafts remain in this session."
                      : undefined
                  }
                  title={
                    mode === "scxrd"
                      ? `Save single-crystal recipe · ${shortcutKeyLabel("Mod+S", isMacPlatform())}`
                      : `${state?.projectName ? `Save ${state.projectName}` : "Save project"}${mode === "mask" ? "" : ` · ${shortcutKeyLabel("Mod+S", isMacPlatform())}`}${geometryDirty || fitEditor.dirty || integrationDraft.dirty ? " · Saves applied options; unapplied drafts stay in this session" : ""}`
                  }
                >
                  <Save size={18} />
                </Button>
                {mode !== "scxrd" && state?.projectPath && (
                  <Button
                    className="workspace-nav project-action"
                    aria-label="Save project as"
                    disabled={!ready}
                    onClick={() => {
                      const projectPath = state.projectPath!;
                      const sep = Math.max(
                        projectPath.lastIndexOf("/"),
                        projectPath.lastIndexOf("\\"),
                      );
                      const directory =
                        sep > 0 ? projectPath.slice(0, sep) : undefined;
                      void run(
                        "save_project",
                        {
                          ...(state.projectName
                            ? { suggested_name: state.projectName }
                            : {}),
                          ...(directory ? { directory } : {}),
                        },
                        "Saving project…",
                      );
                    }}
                    title={`Save project as… · ${shortcutKeyLabel("Shift+Mod+S", isMacPlatform())}`}
                  >
                    <SaveAll size={18} />
                  </Button>
                )}
              </div>
            </div>
            <AppUpdateNotice controller={guardedAppUpdate} ready={ready} />
            <Button
              className={`workspace-nav navigation-settings ${settingsOpen ? "workspace-active" : ""}`}
              onClick={toggleSettings}
              aria-label="Settings"
              aria-controls="settings-workspace"
              aria-expanded={settingsOpen}
              title={`Settings · ${shortcutKeyLabel("Mod+,", isMacPlatform())}`}
              aria-keyshortcuts="Control+, Meta+,"
            >
              <Settings size={20} />
            </Button>
          </div>
        </nav>

        <div
          className={`workspace-stage ${configurationControlsVisible && mode !== "scxrd" ? "has-configurations" : ""}`}
        >
          <PlotLoadingOverlay indicator={plotLoading.workspace} />
          {configurationControlsVisible && mode !== "scxrd" && state && (
            <div className="configuration-toolbar">
              <ConfigurationControls
                state={state}
                ready={
                  ready &&
                  !setupDirty &&
                  !geometryDirty &&
                  !fitEditor.dirty &&
                  !integrationDraft.dirty
                }
                run={run}
                showContributions={showCombinationContributions}
                onToggleContributions={
                  mode === "integration"
                    ? () => setShowCombinationContributions((v) => !v)
                    : undefined
                }
              />
            </div>
          )}
          <IntegrationWorkspace
            concealed={settingsOpen}
            active={mode === "integration"}
            controlsCollapsed={integrationControlsCollapsed}
            detectorDetached={detectorWindow.detached}
            display={
              correctionPreview.map
                ? "image"
                : integrationDisplay === "cake"
                  ? "cake"
                  : "image"
            }
          >
            <main
              className={`${mode}-mode`}
              data-integration-display={
                correctionPreview.map ? "image" : integrationDisplay
              }
            >
              <SingleCrystalWorkspace
                active={mode === "scxrd" && !settingsOpen}
                data={scxrd}
                run={run}
                ready={ready}
                busy={!!busy}
                progress={progress}
                calibrated={!!state?.calibrated}
                invoke={bridge.current}
                reportPlot={reportPlot}
                reportClick={setScxrdClick}
                onDraftDirty={setScxrdDraftDirty}
              />
              {mode === "scxrd" ? null : mode === "map" ? (
                <MapView
                  resetKey={mapResetKey}
                  map={map}
                  progressPreview={progress?.mapPreview}
                  plotViews={mapPlotViews}
                  mapWindow={mapWindow}
                  linked={linked}
                  localImageClick={localImageClick}
                  localPatternClick={localPatternClick}
                  onDetectorInspect={inspectDetector}
                  onPatternInspect={inspectPattern}
                  image={image}
                  mask={mask}
                  pattern={pattern}
                  state={state}
                  ready={ready}
                  run={withScheduling(run, { queueIfBusy: true })}
                  request={requestMap}
                  error={error}
                  reportPlot={reportPlot}
                  onDetectorHover={onHover}
                  onPatternHover={onPatternHover}
                  patternZoom={mapPatternZoom}
                  onPatternZoom={setMapPatternZoom}
                />
              ) : mode === "mask" ? (
                <MaskView
                  contrast={{
                    limits: maskLimits,
                    setLimits: setMaskLimits,
                    autoActive: maskAutoActive,
                    setAutoActive: setMaskAutoActive,
                  }}
                  plotViews={plotViews}
                  active={!settingsOpen}
                  image={image}
                  mask={mask}
                  state={state}
                  ready={ready}
                  busy={!!busy}
                  run={run}
                  request={requestMap}
                  tools={maskTools}
                  resetKey={resetKey}
                  loadingIndicator={plotLoading.detector}
                  onHover={onHover}
                  onSelectionStatus={setMaskSelection}
                />
              ) : (
                <>
                  {mode === "calibration" && (
                    <div className="workspace-toolbar">
                      {displayedRms != null && (
                        <span className="fit-summary">
                          RMS {scientificValue(displayedRms, 4)}° · {fitPoints}{" "}
                          points ·{" "}
                          {
                            new Set(state?.calibration.picks.map((p) => p.ring))
                              .size
                          }{" "}
                          rings
                        </span>
                      )}
                      <div className="image-overlay-controls">
                        <label>
                          <Input
                            aria-label="Show calibrant lines"
                            type="checkbox"
                            checked={showRings}
                            onChange={(e) => setShowRings(e.target.checked)}
                          />
                          Calibrant lines
                        </label>
                        <label>
                          <Input
                            aria-label="Show ring numbers"
                            type="checkbox"
                            checked={showNumbers}
                            disabled={!showRings}
                            onChange={(e) => setShowNumbers(e.target.checked)}
                          />
                          Numbers
                        </label>
                      </div>
                    </div>
                  )}
                  {state &&
                    !state.configurationLabels &&
                    state.configurationCount > 1 && (
                      <div className="info-banner">
                        Project contains {state.configurationCount}{" "}
                        configurations. Currently displaying configuration{" "}
                        {state.configurationIndex + 1}; all configurations are
                        retained when saving.
                      </div>
                    )}
                  <div
                    ref={validationGridRef}
                    className={`views-grid ${mode === "calibration" ? (calibrationStep === 1 ? "validation-views" : "image-only") : ""}`}
                    style={
                      mode === "calibration" && calibrationStep === 1
                        ? ({
                            "--validation-top-share": `${100 - validationPatternShare}fr`,
                            "--validation-pattern-share": `${validationPatternShare}fr`,
                          } as CSSProperties)
                        : undefined
                    }
                  >
                    <IntegrationLeftPane
                      active={mode === "integration"}
                      batch={
                        mode === "integration" && batchDockVisible ? (
                          <BatchDock
                            activeImagePath={state?.imagePath}
                            position={
                              linked
                                ? { x: linked.twoTheta, unit: "2th_deg" }
                                : localPatternClick
                            }
                            batch={batch}
                            calibrated={!!state?.calibrated}
                            ready={ready}
                            run={run}
                            request={requestMap}
                            reportPlot={reportPlot}
                            onDetach={() => batchWindow.open()}
                            linkedDisplay={{
                              unit: state?.unit ?? batch?.unit ?? "2th_deg",
                              log: logPattern,
                              sqrt: sqrtPattern,
                              onScale: (scale) => {
                                setLogPattern(scale === "log");
                                setSqrtPattern(scale === "sqrt");
                              },
                            }}
                            onHide={() => {
                              setBatchDockVisible(false);
                              saveLayoutValue(layoutKeys.batchOpen, false);
                            }}
                            glassure={glassure}
                          />
                        ) : null
                      }
                    >
                      <section className="panel detector-panel">
                        <PlotLoadingOverlay indicator={plotLoading.detector} />
                        {correctionPreview.map && (
                          <CorrectionPreviewDetector
                            key={correctionPreview.map.kind}
                            map={correctionPreview.map}
                            wavelength={state?.geometry.wavelength}
                            sampleGeometry={correctionPreview.sampleGeometry}
                            ready={ready}
                            onBack={correctionPreview.close}
                            onAuto={correctionPreview.auto}
                            reportPlot={reportPlot}
                          />
                        )}
                        {image ? (
                          <DetectorSurface
                            active={
                              mode !== "integration" ||
                              integrationDisplay === "image"
                            }
                            showUndock={mode !== "integration"}
                          >
                            <RasterView
                              exportRef={detectorExport}
                              layoutKey={`${mode}:${calibrationStep}:${integrationDisplay}:${batchDockVisible ? 1 : 0}:${showCakeProfile ? 1 : 0}:${profileVisible ? 1 : 0}:${multipleImages ? 1 : 0}:${settingsOpen ? 1 : 0}:${validationPatternShare}:${correctionPreview.map ? 1 : 0}`}
                              raster={
                                mode === "integration" &&
                                !correctedImage &&
                                rawImage
                                  ? rawImage
                                  : image
                              }
                              {...detectorPlotSetup({
                                state,
                                viewports: plotViews,
                                mask,
                                showMask: !!state?.useMask,
                                linked: shownLinked,
                                localImageClick: linkedClicks
                                  ? localImageClick
                                  : null,
                                onInspect: detectorInspects
                                  ? inspectDetector
                                  : undefined,
                              })}
                              limits={limits}
                              log={logImage}
                              palette={palette}
                              tool={tool}
                              busy={!!busy}
                              resetKey={resetKey}
                              onHover={onHover}
                              peaks={detectorPeaks}
                              rings={detectorRings}
                              roi={
                                mode === "integration"
                                  ? state?.integration.roi
                                  : undefined
                              }
                              onRoiChange={
                                mode === "integration"
                                  ? (limits) =>
                                      run(
                                        "integration_roi",
                                        { limits },
                                        "Updating integration region…",
                                      )
                                  : undefined
                              }
                              showNumbers={
                                mode === "calibration" && showNumbers
                              }
                              currentPeakRing={
                                mode === "calibration"
                                  ? displayedRing
                                  : undefined
                              }
                              activeRing={
                                mode === "calibration"
                                  ? (calibrationPreview?.activeRing ??
                                    (calibrationStep === 2 && pickingEnabled
                                      ? ring
                                      : undefined))
                                  : undefined
                              }
                              onPick={(point) => {
                                if (
                                  mode === "calibration" &&
                                  pickingEnabled &&
                                  canPick
                                )
                                  void run(
                                    "pick_peak",
                                    { ...point, ring, automatic },
                                    "Finding peaks…",
                                  );
                              }}
                            />
                            <ImageIntensity
                              key={`detector-${state?.configurationContext ?? state?.configurationIndex}`}
                              initialAutoActive={detectorAutoActive.current}
                              onAutoActiveChange={(active) => {
                                detectorAutoActive.current = active;
                              }}
                              initialLevelsReady={configurationDisplays.current.has(
                                state?.configurationContext ??
                                  state?.configurationIndex ??
                                  0,
                              )}
                              preferences={
                                multipleImages
                                  ? multiDetectorPreferences
                                  : detectorPreferences
                              }
                              onPreferences={
                                multipleImages
                                  ? setMultiDetectorPreferences
                                  : setDetectorPreferences
                              }
                              raster={
                                mode === "integration" &&
                                !correctedImage &&
                                rawImage
                                  ? rawImage
                                  : image
                              }
                              ready={ready}
                              onAuto={(settings) => {
                                detectorAutoActive.current = true;
                                return run(
                                  "image_levels",
                                  {
                                    ...settings,
                                    source:
                                      mode === "integration" && !correctedImage
                                        ? "raw_detector"
                                        : "detector",
                                  },
                                  "Updating intensity range…",
                                );
                              }}
                              limits={limits}
                              onLimits={(value) => {
                                detectorAutoActive.current = false;
                                setLimits(value);
                              }}
                              log={logImage}
                              onLog={(value) => {
                                detectorAutoActive.current = false;
                                setLogImage(value);
                              }}
                              palette={palette}
                              onPalette={setPalette}
                            />
                          </DetectorSurface>
                        ) : plotLoading.detector ? null : (
                          <EmptyPlot
                            icon={<FileImage size={26} strokeWidth={1.5} />}
                            title={
                              mode === "integration"
                                ? "Open a detector image"
                                : "Open a calibrant image"
                            }
                            description={
                              mode === "integration"
                                ? batchWarning ||
                                  "Open a detector image to inspect and integrate."
                                : "Open a detector image of a known calibrant to determine the geometry."
                            }
                            actions={
                              <Button
                                variant="primary"
                                disabled={!ready}
                                onClick={() =>
                                  run(
                                    "open_image",
                                    {},
                                    "Opening detector image…",
                                  )
                                }
                              >
                                <FolderOpen size={15} />
                                Open detector image
                              </Button>
                            }
                          />
                        )}
                      </section>
                      {(mode === "integration" || calibrationStep === 1) && (
                        <section className="panel cake-panel">
                          <PlotLoadingOverlay indicator={plotLoading.cake} />
                          {cake ? (
                            <DetectorSurface
                              enabled={mode === "integration"}
                              active={integrationDisplay === "cake"}
                              showUndock={false}
                              interactionKey="cake"
                              cakeWavelength={state?.geometry.wavelength}
                              profile={
                                mode === "integration" && profileVisible
                                  ? imageProfile
                                  : null
                              }
                            >
                              <RasterView
                                exportRef={cakeExport}
                                layoutKey={`${mode}:${calibrationStep}:${integrationDisplay}:${batchDockVisible ? 1 : 0}:${showCakeProfile ? 1 : 0}:${profileVisible ? 1 : 0}:${multipleImages ? 1 : 0}:${settingsOpen ? 1 : 0}:${validationPatternShare}`}
                                viewport={cakeNavigation.viewport}
                                raster={displayedCake ?? cake}
                                radialAxis={cakeRadialAxis}
                                onResolution={setCakePixelResolution}
                                busy={!!busy}
                                onHover={(point) =>
                                  reportPlot(
                                    "cake",
                                    point && cake
                                      ? {
                                          ...cakeReading(
                                            displayedCake ?? cake,
                                            point,
                                            state?.geometry.wavelength,
                                          ),
                                          hint: "Left drag zooms · right drag pans · right double-click restores the fitted view.",
                                        }
                                      : null,
                                  )
                                }
                                linkedPosition={
                                  shownLinked
                                    ? (radialValues(
                                        shownLinked.twoTheta,
                                        "2th_deg",
                                        state?.geometry.wavelength,
                                      )[cake.unit] ?? undefined)
                                    : undefined
                                }
                                clickedPoint={linkedClicks ? cakeClick : null}
                                activeRing={
                                  mode === "calibration"
                                    ? (calibrationPreview?.activeRing ??
                                      undefined)
                                    : undefined
                                }
                                calibrantLines={cakeCalibrantLines?.map(
                                  (line) => ({
                                    ...line,
                                    twoTheta:
                                      radialValues(
                                        line.twoTheta,
                                        "2th_deg",
                                        state?.geometry.wavelength,
                                      )[cake.unit] ?? NaN,
                                  }),
                                )}
                                showNumbers={
                                  mode === "calibration" && showNumbers
                                }
                                onInspect={(point) => {
                                  if (!linkedClicks) return;
                                  setLocalImageClick(null);
                                  setClickedReading({
                                    source: "cake",
                                    ...cakeReading(
                                      displayedCake ?? cake,
                                      point,
                                      state?.geometry.wavelength,
                                    ),
                                  });
                                  const coords = cakeCoordinates(
                                    displayedCake ?? cake,
                                    point,
                                  );
                                  void run(
                                    "validation_position",
                                    {
                                      source: "cake",
                                      unit: cake.unit,
                                      ...coords,
                                    },
                                    "",
                                    undefined,
                                    undefined,
                                    true,
                                  );
                                }}
                                zoomMode={cakeZoom}
                                onZoomMode={setCakeZoom}
                                cake
                                showCakeAzimuthAxis={
                                  !(mode === "integration" && profileVisible)
                                }
                                limits={cakeLimits}
                                log={cakeLog}
                                palette={cakePalette}
                                resetKey={resetKey}
                              />
                              <ImageIntensity
                                key={`cake-${state?.combination?.cakes ? "combined" : `${state?.configurationContext ?? state?.configurationIndex}:false`}`}
                                initialAutoActive={cakeAutoActive.current}
                                onAutoActiveChange={(active) => {
                                  cakeAutoActive.current = active;
                                }}
                                initialLevelsReady={configurationCakeDisplays.current.has(
                                  state?.combination?.cakes
                                    ? "combined"
                                    : `${state?.configurationContext ?? state?.configurationIndex}:false`,
                                )}
                                preferences={cakePreferences}
                                onPreferences={setCakePreferences}
                                display="cake"
                                raster={cake}
                                ready={ready}
                                onAuto={(settings) => {
                                  cakeAutoActive.current = true;
                                  return run(
                                    "image_levels",
                                    { ...settings, source: "cake" },
                                    "Updating cake intensity…",
                                  );
                                }}
                                limits={cakeLimits}
                                onLimits={(value) => {
                                  cakeAutoActive.current = false;
                                  setCakeLimits(value);
                                }}
                                log={cakeLog}
                                onLog={(value) => {
                                  cakeAutoActive.current = false;
                                  setCakeLog(value);
                                }}
                                palette={cakePalette}
                                onPalette={setCakePalette}
                              />
                            </DetectorSurface>
                          ) : plotLoading.cake ? null : (
                            <EmptyPlot
                              variant="secondary"
                              icon={<Layers size={24} strokeWidth={1.5} />}
                              title="Azimuthal cake"
                              description={
                                state?.hasImage && !state?.calibrated
                                  ? "Load a calibration to calculate the azimuthal cake."
                                  : "Open an image and load a calibration to calculate the azimuthal cake."
                              }
                              actions={
                                state?.hasImage && !state?.calibrated ? (
                                  <LoadCalibrationButton
                                    ready={ready}
                                    label="Load calibration to calculate the azimuthal cake"
                                    onLoad={() =>
                                      void run(
                                        "open_calibration",
                                        {},
                                        "Loading calibration…",
                                      )
                                    }
                                  />
                                ) : undefined
                              }
                            />
                          )}
                        </section>
                      )}
                      {mode === "integration" && (
                        <DetectorWindowTools
                          controls={imageControls}
                          profile={profileVisible ? imageProfile : null}
                        />
                      )}
                    </IntegrationLeftPane>
                    {validationSplitActive && (
                      <LayoutDivider
                        className="integration-divider integration-divider-horizontal validation-divider"
                        label="Validation images and pattern divider"
                        orientation="horizontal"
                        value={validationPatternShare}
                        min={validationPatternMin}
                        max={validationPatternMax}
                        defaultValue={VALIDATION_PATTERN_DEFAULT}
                        reverse
                        onChange={(next) => {
                          setPreferredValidationPattern(next);
                          saveLayoutValue(
                            layoutKeys.validationPatternShare,
                            next,
                          );
                        }}
                        pointerValue={(event) => {
                          const box =
                            validationGridRef.current?.getBoundingClientRect();
                          if (!box || box.height <= VALIDATION_DIVIDER_HEIGHT)
                            return null;
                          return (
                            ((box.bottom -
                              event.clientY -
                              VALIDATION_DIVIDER_HEIGHT / 2) /
                              (box.height - VALIDATION_DIVIDER_HEIGHT)) *
                            100
                          );
                        }}
                      />
                    )}
                    {((pattern && calibrationStep === 1) ||
                      mode === "integration") && (
                      <section className="panel pattern-panel">
                        <PlotLoadingOverlay indicator={plotLoading.pattern} />
                        {mode === "integration" && (
                          <>
                            <IntegrationPatternActions
                              state={state}
                              patternUnit={pattern?.unit}
                              ready={ready}
                              integrating={plotLoading.patternUpdating}
                              run={run}
                              glassure={glassure}
                              onSaveFigure={() => {
                                try {
                                  const source =
                                    patternExport.current?.source?.();
                                  if (source) setFigureEditor({ source });
                                } catch (error) {
                                  setError(
                                    error instanceof Error
                                      ? error.message
                                      : String(error),
                                  );
                                }
                              }}
                            />
                            <IntegrationPatternTools
                              state={state}
                              ready={ready}
                              run={run}
                              background={liveBackground.settings}
                              onBackgroundChange={liveBackground.change}
                              log={logPattern}
                              sqrt={sqrtPattern}
                              onScale={(scale) => {
                                setLogPattern(scale === "log");
                                setSqrtPattern(scale === "sqrt");
                              }}
                              inspect={inspectBackground}
                              onInspect={() => setInspectBackground((v) => !v)}
                              antialias={patternAntialias}
                              onAntialias={() => setPatternAntialias((v) => !v)}
                              autoRange={patternAutoRange}
                              onAutoRange={() => setPatternAutoRange((v) => !v)}
                            />
                          </>
                        )}
                        {pattern ? (
                          <SpottinessPattern
                            enabled={
                              mode === "integration" &&
                              !!state?.integration.azimuthalStd
                            }
                            relative={!!state?.integration.spottinessRelative}
                            {...patternPlot!.props}
                            exportRef={patternExport}
                            emphasizePattern={
                              mode === "integration" &&
                              selectedOverlayUid === ORIGINAL_PATTERN_UID
                            }
                            compact={mode === "integration"}
                            log={logPattern}
                            sqrt={mode === "integration" && sqrtPattern}
                            antialias={
                              mode !== "integration" || patternAntialias
                            }
                            autoRange={
                              mode === "integration" && patternAutoRange
                            }
                            onAutoRange={
                              mode === "integration"
                                ? setPatternAutoRange
                                : undefined
                            }
                            zoomMode={patternZoom}
                            onZoomMode={setPatternZoom}
                            onHover={onPatternHover}
                            onResolution={setPatternResolution}
                            activeRing={
                              mode === "calibration"
                                ? (calibrationPreview?.activeRing ?? undefined)
                                : undefined
                            }
                            calibrantLines={
                              mode === "calibration" && showRings
                                ? state?.calibration.referenceLines
                                : undefined
                            }
                            showNumbers={showNumbers}
                            regions={
                              backgroundRange &&
                              backgroundBounds[0] < backgroundBounds[1]
                                ? [
                                    {
                                      name: "Background range",
                                      appearance: "range",
                                      min: backgroundRange[0],
                                      max: backgroundRange[1],
                                      color: BACKGROUND_RANGE_COLOR,
                                      active: true,
                                      movable: false,
                                      bounds: [
                                        Math.min(
                                          backgroundBounds[0],
                                          backgroundRange[0],
                                        ),
                                        Math.max(
                                          backgroundBounds[1],
                                          backgroundRange[1],
                                        ),
                                      ],
                                      minWidth:
                                        ((backgroundBounds[1] -
                                          backgroundBounds[0]) /
                                          Math.max(1, backgroundX.length - 1)) *
                                        2,
                                    },
                                  ]
                                : undefined
                            }
                            editRegions={!!inspectedBackground && ready}
                            hoverHint={
                              inspectedBackground
                                ? "Drag an edge to update the background · drag inside to zoom · right drag pans"
                                : undefined
                            }
                            onRegionDragStart={liveBackground.begin}
                            regionsUpdating={liveBackground.updating}
                            onRegionInput={(_, min, max) =>
                              liveBackground.change({ range: [min, max] })
                            }
                            onRegionCancel={liveBackground.cancel}
                            onRegionChange={(_, min, max) =>
                              liveBackground.change({ range: [min, max] })
                            }
                            onPick={patternPlot!.inspect}
                          />
                        ) : plotLoading.pattern ? null : (
                          <EmptyPlot
                            variant="secondary"
                            className="empty-pattern"
                            icon={<IntegrationModeIcon size={24} />}
                            title="Diffraction pattern"
                            description={
                              state?.hasImage && !state?.calibrated
                                ? "Load a calibration to integrate this image."
                                : "Open an image and load a calibration to integrate a diffraction pattern."
                            }
                            actions={
                              state?.hasImage && !state?.calibrated ? (
                                <LoadCalibrationButton
                                  ready={ready}
                                  label="Load calibration to integrate the image"
                                  onLoad={() =>
                                    void run(
                                      "open_calibration",
                                      {},
                                      "Loading calibration…",
                                    )
                                  }
                                />
                              ) : undefined
                            }
                          />
                        )}
                      </section>
                    )}
                  </div>
                </>
              )}
            </main>
            {mode !== "map" && mode !== "scxrd" && (
              <aside
                className={`sidebar ${mode === "calibration" ? "calibration-task-panel" : ""}`}
                data-calibration-section={
                  mode === "calibration" ? calibrationStep : undefined
                }
                data-no-wheel-step={mode === "calibration" ? "" : undefined}
              >
                <div className="options-label">
                  {mode === "mask" ? "MASK OPTIONS" : "EXPERIMENT OPTIONS"}
                </div>
                {mode === "calibration" && (
                  <CalibrationWorkflowTabs
                    active={calibrationStep}
                    disabled={[
                      false,
                      !setupValid || !state?.calibrated,
                      !setupValid || !state?.hasImage,
                    ]}
                    onChange={setCalibrationStep}
                  />
                )}
                {mode === "calibration" && calibrationStep === 2 && (
                  <CalibrationRingControls
                    calibration={displayedCalibration}
                    ring={displayedRing}
                    onRingChange={(value) => {
                      setRing(value);
                      setSelectedPicks(
                        state?.calibration.picks.flatMap((pick, index) =>
                          pick.ring === value ? [index] : [],
                        ) ?? [],
                      );
                    }}
                    picking={pickingEnabled}
                    onPickingChange={setPickingEnabled}
                    onAutoAdvanceChange={(autoIncrement) =>
                      run("workflow_settings", { autoIncrement })
                    }
                    ready={ready}
                    canPick={canPick}
                  />
                )}
                {mode === "calibration" && calibrationStep === 2 && (
                  <TabList
                    className="calibration-manual-tabs"
                    label="Manual calibration sections"
                    value={manualSection}
                    onChange={setManualSection}
                    options={[
                      {
                        value: "peaks" as const,
                        label: "Peaks",
                        id: "calibration-manual-peaks",
                        panelId: "calibration-task-content",
                      },
                      {
                        value: "parameters" as const,
                        label: "Parameters",
                        id: "calibration-manual-parameters",
                        panelId: "calibration-task-content",
                      },
                    ]}
                  />
                )}
                <div
                  className="sidebar-scroll"
                  id={
                    mode === "calibration"
                      ? "calibration-task-content"
                      : undefined
                  }
                  role={mode === "calibration" ? "tabpanel" : undefined}
                  aria-labelledby={
                    mode === "calibration"
                      ? `calibration-section-${calibrationStep}`
                      : undefined
                  }
                >
                  {mode === "mask" ? (
                    <MaskPanel
                      state={state}
                      ready={ready}
                      run={run}
                      tools={maskTools}
                    />
                  ) : (
                    <>
                      {mode === "calibration" && calibrationStep === 0 ? (
                        <>
                          <section className="sidebar-section setup-image-source">
                            <div className="setup-image-row">
                              <Button
                                variant="secondary"
                                className="setup-open-image"
                                disabled={!ready}
                                onClick={() =>
                                  run(
                                    "open_image",
                                    {},
                                    "Opening detector image…",
                                  )
                                }
                                title={
                                  state?.imagePath ?? "Open a detector image"
                                }
                              >
                                <FolderOpen size={14} />
                                Open image
                              </Button>
                              {state?.hasImage && (
                                <div className="setup-image-navigation">
                                  <Button
                                    variant="secondary"
                                    title="Previous image"
                                    aria-label="Previous image"
                                    disabled={!ready}
                                    onClick={() =>
                                      run(
                                        "next_image",
                                        { direction: -1, files_only: true },
                                        "Opening previous image…",
                                      )
                                    }
                                  >
                                    ←
                                  </Button>
                                  <Button
                                    variant="secondary"
                                    title="Next image"
                                    aria-label="Next image"
                                    disabled={!ready}
                                    onClick={() =>
                                      run(
                                        "next_image",
                                        { direction: 1, files_only: true },
                                        "Opening next image…",
                                      )
                                    }
                                  >
                                    →
                                  </Button>
                                </div>
                              )}
                            </div>
                            <ImageSourceControl
                              state={state}
                              disabled={!ready}
                              onChange={(dataset) =>
                                void run(
                                  "select_image_source",
                                  { dataset },
                                  "Opening image source…",
                                )
                              }
                            />
                            {state?.imageName && (
                              <div
                                className="setup-image-filename"
                                title={state.imagePath ?? state.imageName}
                              >
                                {state.imageName}
                              </div>
                            )}
                          </section>
                        </>
                      ) : null}
                      {mode === "calibration" && calibrationStep === 0 && (
                        <>
                          {state?.calibration.distortionFile && (
                            <div
                              className="calibration-distortion-banner"
                              role="status"
                              title={state.calibration.distortionFile}
                            >
                              <span className="calibration-distortion-banner-text">
                                Distortion:{" "}
                                <strong>
                                  {state.calibration.distortionFile
                                    .split(/[\\/]/)
                                    .at(-1)}
                                </strong>
                              </span>
                              <div className="calibration-distortion-banner-actions">
                                {state?.calibrated && (
                                  <Button
                                    type="button"
                                    variant="quiet"
                                    disabled={!ready}
                                    onClick={() => setDistortionOpen(true)}
                                  >
                                    Edit…
                                  </Button>
                                )}
                                <Button
                                  type="button"
                                  className="icon-button"
                                  aria-label="Clear active distortion"
                                  title="Clear active distortion"
                                  disabled={!ready}
                                  onClick={() => {
                                    setDistortionPreview(null);
                                    void run("distortion_file", {
                                      reset: true,
                                    });
                                  }}
                                >
                                  ×
                                </Button>
                              </div>
                            </div>
                          )}
                          <CalibrationControls
                            onDirtyChange={setSetupDirty}
                            onValidityChange={setSetupValid}
                            additionalOptions={
                              <CalibrationExtras
                                state={state}
                                step={0}
                                ready={ready}
                                run={run}
                                onDirtyChange={() => {}}
                                fitEditor={fitEditor}
                                imageToolsOnly
                              />
                            }
                            maskControls={
                              <CalibrationExtras
                                state={state}
                                step={0}
                                ready={ready}
                                run={run}
                                onDirtyChange={() => {}}
                                hideImageTools
                              />
                            }
                            calibration={state?.calibration}
                            ready={ready}
                            hasImage={!!state?.hasImage}
                            run={run}
                          />
                        </>
                      )}
                      {mode === "calibration" && (
                        <>
                          {calibrationStep === 1 && (
                            <>
                              <GeometryProvenance state={state} detail />
                              {state?.calibration.distortionFile && (
                                <div
                                  className="calibration-distortion-banner"
                                  role="status"
                                  title={state.calibration.distortionFile}
                                >
                                  <span className="calibration-distortion-banner-text">
                                    Distortion:{" "}
                                    <strong>
                                      {state.calibration.distortionFile
                                        .split(/[\\/]/)
                                        .at(-1)}
                                    </strong>
                                  </span>
                                  <div className="calibration-distortion-banner-actions">
                                    <Button
                                      type="button"
                                      variant="quiet"
                                      disabled={!ready}
                                      onClick={() => setDistortionOpen(true)}
                                    >
                                      Edit…
                                    </Button>
                                    <Button
                                      type="button"
                                      className="icon-button"
                                      aria-label="Clear active distortion"
                                      title="Clear active distortion"
                                      disabled={!ready}
                                      onClick={() => {
                                        setDistortionPreview(null);
                                        void run("distortion_file", {
                                          reset: true,
                                        });
                                      }}
                                    >
                                      ×
                                    </Button>
                                  </div>
                                </div>
                              )}
                              {wavelengthHint && (
                                <section
                                  className="calibration-wavelength-hint"
                                  role="status"
                                  aria-label="Wavelength mismatch suggestion"
                                >
                                  <div className="calibration-wavelength-hint-header">
                                    <span>
                                      {wavelengthHint.suggestedWavelength !==
                                      undefined
                                        ? "Wavelength mismatch suspected"
                                        : `High residual (RMS ${wavelengthHint.currentRmsDegrees.toFixed(3)}°)`}
                                    </span>
                                    <Button
                                      type="button"
                                      className="icon-button"
                                      aria-label="Dismiss wavelength suggestion"
                                      onClick={() => setWavelengthHint(null)}
                                    >
                                      ×
                                    </Button>
                                  </div>
                                  {wavelengthHint.suggestedWavelength !==
                                  undefined ? (
                                    <>
                                      <p>
                                        Rings fit better at{" "}
                                        <strong>
                                          {wavelengthHint.suggestedWavelength.toFixed(
                                            4,
                                          )}{" "}
                                          Å
                                        </strong>{" "}
                                        (
                                        {wavelengthHint.suggestedEnergy?.toFixed(
                                          2,
                                        )}{" "}
                                        keV) — RMS{" "}
                                        {wavelengthHint.suggestedRmsDegrees?.toFixed(
                                          3,
                                        )}
                                        ° vs{" "}
                                        {wavelengthHint.currentRmsDegrees.toFixed(
                                          3,
                                        )}
                                        °.
                                      </p>
                                      <div className="calibration-wavelength-hint-actions">
                                        <Button
                                          type="button"
                                          variant="primary"
                                          disabled={!ready}
                                          onClick={() => {
                                            const wl = Number(
                                              wavelengthHint.suggestedWavelength!.toPrecision(
                                                6,
                                              ),
                                            );
                                            void run(
                                              "auto_calibrate",
                                              {
                                                ...(fitDraft ?? {}),
                                                parameters: {
                                                  ...(fitDraft?.parameters ??
                                                    {}),
                                                  wavelength: {
                                                    value: wl,
                                                    refine: false,
                                                  },
                                                },
                                              },
                                              `Auto-calibrating at ${wl} Å…`,
                                            );
                                          }}
                                        >
                                          Refit at{" "}
                                          {wavelengthHint.suggestedWavelength.toFixed(
                                            4,
                                          )}{" "}
                                          Å
                                        </Button>
                                        <Button
                                          type="button"
                                          variant="secondary"
                                          disabled={!ready}
                                          onClick={() => {
                                            const wl = Number(
                                              wavelengthHint.suggestedWavelength!.toPrecision(
                                                6,
                                              ),
                                            );
                                            void run(
                                              "calibrate",
                                              {
                                                ...(fitDraft ?? {}),
                                                restart: false,
                                                from_image: true,
                                                parameters: {
                                                  ...(fitDraft?.parameters ??
                                                    {}),
                                                  wavelength: {
                                                    value: wl,
                                                    refine: true,
                                                  },
                                                },
                                              },
                                              "Refining geometry and wavelength…",
                                            );
                                          }}
                                        >
                                          Fit wavelength
                                        </Button>
                                      </div>
                                    </>
                                  ) : (
                                    <>
                                      <p>
                                        Rings do not match cleanly at{" "}
                                        <strong>
                                          {wavelengthHint.currentWavelength.toFixed(
                                            4,
                                          )}{" "}
                                          Å
                                        </strong>
                                        . Check wavelength, calibrant, pixel
                                        size, or starting distance.
                                      </p>
                                      <div className="calibration-wavelength-hint-actions">
                                        <Button
                                          type="button"
                                          variant="primary"
                                          disabled={!ready}
                                          onClick={() => setCalibrationStep(0)}
                                        >
                                          Adjust setup
                                        </Button>
                                        <Button
                                          type="button"
                                          variant="secondary"
                                          disabled={!ready}
                                          onClick={() =>
                                            void run(
                                              "calibrate",
                                              {
                                                ...(fitDraft ?? {}),
                                                restart: false,
                                                from_image: true,
                                                parameters: {
                                                  ...(fitDraft?.parameters ??
                                                    {}),
                                                  wavelength: {
                                                    value:
                                                      wavelengthHint.currentWavelength,
                                                    refine: true,
                                                  },
                                                },
                                              },
                                              "Refining geometry and wavelength…",
                                            )
                                          }
                                        >
                                          Fit wavelength
                                        </Button>
                                      </div>
                                    </>
                                  )}
                                </section>
                              )}
                              <section className="calibration-validation-reference">
                                <label htmlFor="validation-calibrant">
                                  Calibrant
                                </label>
                                <CalibrantPicker
                                  calibration={state?.calibration}
                                  ready={ready}
                                  run={run}
                                  purpose="validation"
                                  id="validation-calibrant"
                                />
                              </section>
                            </>
                          )}
                          <div hidden={calibrationStep !== 1}>
                            <GeometryEditor
                              editor={geometryDraft}
                              ready={ready}
                              run={run}
                              embedded
                              formId="validation-geometry-form"
                              convention={validationConvention}
                              onConventionChange={setValidationConvention}
                            />
                            {state?.hasImage && state?.calibrated && (
                              <div className="calibration-rot3-action">
                                <Button
                                  type="button"
                                  variant="secondary"
                                  disabled={!ready}
                                  title="Estimate spatial detector distortion (single or multi-configuration) and export a .spline or NeXus .h5 file."
                                  onClick={() => setDistortionOpen(true)}
                                >
                                  Distortion correction…
                                </Button>
                                <Button
                                  type="button"
                                  variant="secondary"
                                  disabled={!ready}
                                  title="Estimate in-plane detector rotation (Rotation 3) from azimuthal polarization modulation."
                                  onClick={() =>
                                    void run(
                                      "estimate_rot3",
                                      {
                                        polarization:
                                          state.calibration.polarization,
                                      },
                                      "Estimating Rotation 3 from polarization…",
                                    )
                                  }
                                >
                                  Fit Rotation 3 (polarization)
                                </Button>
                              </div>
                            )}
                          </div>
                          {calibrationStep === 2 &&
                            manualSection === "peaks" && (
                              <CalibrationPanel
                                selected={selectedPicks}
                                onSelected={setSelectedPicks}
                                onRingChange={setRing}
                                state={state}
                                ready={ready}
                                ring={ring}
                                picking={pickingEnabled}
                                automatic={automatic}
                                setAutomatic={setAutomatic}
                                run={run}
                              />
                            )}
                          <CalibrationExtras
                            state={state}
                            step={
                              calibrationStep === 2 &&
                              manualSection === "parameters"
                                ? 2
                                : calibrationStep === 1
                                  ? 1
                                  : -1
                            }
                            ready={ready}
                            run={run}
                            onDirtyChange={setAdvancedDirty}
                            fitEditor={fitEditor}
                          />
                          {calibrationStep === 2 && (
                            <div className="calibration-manual-refinement">
                              <label className="check-row">
                                <Input
                                  aria-label="Automatic refinement"
                                  type="checkbox"
                                  disabled={!ready}
                                  checked={
                                    state?.calibration.workflow
                                      ?.automaticRefinement ?? true
                                  }
                                  onChange={(e) =>
                                    run("workflow_settings", {
                                      automaticRefinement: e.target.checked,
                                    })
                                  }
                                />
                                Automatic refinement
                              </label>
                            </div>
                          )}
                        </>
                      )}
                      {mode === "integration" && (
                        <IntegrationView
                          correctionPreviewKind={
                            correctionPreview.map?.kind ?? null
                          }
                          onCorrectionPreview={correctionPreview.toggle}
                          controlsCollapsed={integrationControlsCollapsed}
                          onControlsCollapsedChange={
                            setIntegrationControlsCollapsed
                          }
                          showLiveStreamControls={showLiveStreamControls}
                          overlayReveal={overlayReveal}
                          fileStep={imageFileStep}
                          setFileStep={setImageFileStep}
                          onOpenBatch={activateBatch}
                          batchOpen={batchDockVisible || batchWindow.detached}
                          batchDocked={batchDockVisible}
                          state={state}
                          ready={ready}
                          run={run}
                          runProcessing={withScheduling(run, {
                            shouldRun: () => {
                              const current = currentState.current;
                              return (
                                current?.projectName === state?.projectName &&
                                current?.configurationIndex ===
                                  state?.configurationIndex &&
                                current?.imagePath === state?.imagePath &&
                                current?.selectedImageSource ===
                                  state?.selectedImageSource
                              );
                            },
                          })}
                          backgroundSettings={liveBackground.settings}
                          onBackgroundChange={liveBackground.change}
                          backgroundUpdating={liveBackground.updating}
                          inspectBackground={inspectBackground}
                          onInspectBackgroundChange={setInspectBackground}
                          backgroundDefaultRange={
                            pattern?.x.length
                              ? [
                                  Math.min(pattern.x[0], pattern.x.at(-1)!),
                                  Math.max(pattern.x[0], pattern.x.at(-1)!),
                                ]
                              : [0, 50]
                          }
                          onOverlaySelectionChange={setSelectedOverlayUid}
                          showOriginalPattern={originalPatternVisible}
                          onShowOriginalPatternChange={(visible) => {
                            setShowOriginalPattern(visible);
                            void run("integration_overlay", {
                              operation: "original_visibility",
                              visible,
                            });
                          }}
                          originalPatternColor={originalPatternColor}
                          onOriginalPatternColorChange={(color) => {
                            setOriginalPatternColor(color);
                            void run("integration_overlay", {
                              operation: "original_color",
                              color,
                            });
                          }}
                        />
                      )}
                    </>
                  )}
                </div>
                {mode === "calibration" && (
                  <div className="calibration-task-footer">
                    {(calibrationStep === 2 || !!state?.hasImage) && (
                      <div className="calibration-main-action">
                        {calibrationStep === 1 && geometryDirty && (
                          <Button
                            type="submit"
                            form="validation-geometry-form"
                            className="primary calibration-apply-geometry"
                            disabled={
                              !ready ||
                              !activeGeometryDirty ||
                              !activeGeometryValid
                            }
                            title={
                              activeGeometryDirty
                                ? "Apply the visible convention"
                                : "Return to the convention with unapplied edits to apply it"
                            }
                          >
                            Apply geometry
                          </Button>
                        )}
                        {calibrationStep === 2 ? (
                          <>
                            <Button
                              variant="primary"
                              className="fit-button"
                              title={`Start a fresh geometry from the current peaks and start values.${!fitReady ? ` ${fitBlocker}` : ""}`}
                              disabled={!fitReady}
                              onClick={() =>
                                run(
                                  "calibrate",
                                  { ...fitDraft, restart: true },
                                  "Calibrating detector geometry…",
                                )
                              }
                            >
                              Calibrate
                            </Button>
                            <Button
                              variant="secondary"
                              title={`Adjust the existing geometry using the current peaks.${!state?.calibrated ? " Calibrate or load a geometry first." : !fitReady ? ` ${fitBlocker}` : ""}`}
                              disabled={!fitReady || !state?.calibrated}
                              onClick={() =>
                                run(
                                  "calibrate",
                                  fitDraft ?? {},
                                  "Refining detector geometry…",
                                )
                              }
                            >
                              Refine
                            </Button>
                          </>
                        ) : (
                          <>
                            <Button
                              variant={
                                calibrationStep === 1 && state?.calibrated
                                  ? "secondary"
                                  : "primary"
                              }
                              className="auto-calibrate-button"
                              title={`Automatically calibrate from the image using the calibrant, wavelength, pixel sizes, and starting distance (no manual peak picking required).${!autoCalibrateReady && autoCalibrateBlocker ? ` ${autoCalibrateBlocker}` : ""}`}
                              disabled={!autoCalibrateReady}
                              onClick={() =>
                                run(
                                  "auto_calibrate",
                                  fitDraft ?? {},
                                  "Auto-calibrating detector geometry…",
                                )
                              }
                            >
                              Auto-calibrate
                            </Button>
                            {state?.calibrated && (
                              <Button
                                variant="secondary"
                                className="calibration-refine-image"
                                title={`Refine the current geometry directly against the image using Dioptrin.${!autoCalibrateReady && autoCalibrateBlocker ? ` ${autoCalibrateBlocker}` : ""}`}
                                disabled={!autoCalibrateReady}
                                onClick={() =>
                                  run(
                                    "calibrate",
                                    {
                                      ...(fitDraft ?? {}),
                                      restart: false,
                                      from_image: true,
                                    },
                                    "Refining detector geometry…",
                                  )
                                }
                              >
                                Refine
                              </Button>
                            )}
                          </>
                        )}
                      </div>
                    )}
                    <div className="calibration-general-actions">
                      <Button
                        variant="secondary"
                        className="calibration-save"
                        aria-label="Save .poni calibration"
                        disabled={!canSaveCalibration}
                        title={
                          !ready
                            ? "Wait for processing to finish."
                            : !state?.calibrated
                              ? "Calibrate or load a geometry before saving."
                              : geometryDirty
                                ? "Apply or reset the geometry draft before saving."
                                : setupDirty
                                  ? "Finish detector settings before saving."
                                  : state?.calibration.fitDirty
                                    ? "Ring selections changed; calibrate or refine before saving."
                                    : "Save the current applied geometry. Unapplied fit starting values remain in this session."
                        }
                        onClick={() =>
                          run(
                            "save_calibration",
                            {},
                            "Saving PONI calibration…",
                          )
                        }
                      >
                        <Save size={15} />
                        Save .poni
                      </Button>
                      <div className="calibration-secondary-actions">
                        <Button
                          variant="quiet"
                          aria-label="Reset calibration"
                          title="Reset calibration and detector setup; keep the image"
                          disabled={
                            !ready || (!state?.hasImage && !state?.calibrated)
                          }
                          onClick={(event) => {
                            calibrationResetOpener.current =
                              event.currentTarget;
                            setCalibrationResetRequest("reset");
                          }}
                        >
                          <RotateCcw size={14} />
                        </Button>
                        <Button
                          variant="quiet"
                          disabled={!ready}
                          onClick={() =>
                            run(
                              "open_calibration",
                              {},
                              "Loading PONI calibration…",
                            )
                          }
                        >
                          <FolderOpen size={14} />
                          Load .poni
                        </Button>
                        <Button
                          variant="quiet"
                          disabled={!ready}
                          onClick={() => setManualGeometryOpen(true)}
                        >
                          Enter manually
                        </Button>
                      </div>
                    </div>
                  </div>
                )}
              </aside>
            )}
          </IntegrationWorkspace>
          {draftReplacement.dialog}
          {hdf5SourceRequest && (
            <Hdf5SourceDialog
              key={JSON.stringify(hdf5SourceRequest)}
              request={hdf5SourceRequest}
              onCancel={() => {
                setHdf5SourceRequest(undefined);
                const opener = calibrationResetOpener.current;
                requestAnimationFrame(() => opener?.focus());
              }}
              chooseFile={async (directory) => {
                const result = await bridge.current?.("choose_hdf5_companion", {
                  directory,
                });
                return result?.chosenPath;
              }}
              onOpen={(options) => {
                setHdf5SourceRequest(undefined);
                void run("open_image", options, "Opening HDF5 source…");
              }}
            />
          )}
          {calibrationResetRequest && (
            <CalibrationResetDialog
              request={calibrationResetRequest}
              onCancel={() => {
                setCalibrationResetRequest(undefined);
                const opener = calibrationResetOpener.current;
                requestAnimationFrame(() => opener?.focus());
              }}
              onConfirm={(keepCalibration = false) => {
                const request = calibrationResetRequest;
                setCalibrationResetRequest(undefined);
                if (request === "reset")
                  void run("reset_calibration", {}, "Resetting calibration…");
                else if ("calibrationShape" in request)
                  void run(
                    "open_calibration",
                    { path: request.path, clear_image: true },
                    "Loading calibration for a different detector…",
                  );
                else
                  void run(
                    "open_image",
                    {
                      ...request.options,
                      path: request.path,
                      frame: request.frame,
                      ...(request.calibrated === false
                        ? { reset_image_state: true }
                        : keepCalibration
                          ? { keep_calibration: true }
                          : { reset_calibration: true }),
                    },
                    request.calibrated === false
                      ? "Opening image and resetting its coordinates…"
                      : keepCalibration
                        ? "Opening image with current calibration…"
                        : "Opening image and resetting calibration…",
                  );
              }}
            />
          )}
          {manualGeometryOpen && (
            <ManualGeometryDialog
              editor={geometryDraft}
              convention={validationConvention}
              onConventionChange={setValidationConvention}
              ready={ready}
              onClose={() => setManualGeometryOpen(false)}
              run={withCommandSuccess(run, (command) => {
                if (command === "manual_geometry") setManualGeometryOpen(false);
              })}
            />
          )}
          <DistortionDialog
            open={distortionOpen}
            onClose={() => setDistortionOpen(false)}
            state={state}
            ready={ready}
            run={run}
            preview={distortionPreview}
            onClearPreview={() => setDistortionPreview(null)}
          />
          {(settingsOpen || customCommands.editorDirty) && (
            <SettingsWorkspace
              open={settingsOpen}
              section={settingsSection}
              onSectionChange={setSettingsSection}
              integrationDraft={integrationDraft}
              onCustomActionsActiveChange={setCustomActionsOpen}
              appUpdate={guardedAppUpdate}
              customCommands={customCommands}
              glassure={glassure}
              state={state}
              ready={ready}
              run={run}
              largeText={largeText}
              onLargeText={setLargeText}
              patternZoom={patternZoom}
              onPatternZoom={setPatternZoom}
              showConfigurationControls={showConfigurationControls}
              onShowConfigurationControls={changeConfigurationControls}
              showLiveStreamControls={showLiveStreamControls}
              onShowLiveStreamControls={setShowLiveStreamControls}
              onClose={closeSettings}
              returnLabel={
                {
                  calibration: "Calibration",
                  mask: "Mask",
                  integration: "Integration",
                  map: "Map",
                  scxrd: "Single Crystal",
                }[mode]
              }
            />
          )}
        </div>
        {figureEditor && (
          <PatternFigureDialog
            source={figureEditor.source}
            initialPath={null}
            run={run}
            onClose={() => setFigureEditor(null)}
          />
        )}
        <AppFooter
          mode={mode}
          settingsOpen={settingsOpen}
          correctionPreviewActive={Boolean(correctionPreview.map)}
          linkedClicks={linkedClicks}
          mainPlotReading={mainPlotReading}
          clickedReading={clickedReading}
          clickPositionReading={clickPositionReading}
          scxrdClick={scxrdClick}
          scxrdFilename={scxrd?.filename}
          scxrdFrames={scxrd?.frames ?? 0}
          imageName={state?.imageName}
          busy={Boolean(busy)}
          progressRunning={Boolean(progress?.running)}
          error={error}
          statusMessage={statusMessage}
          mapBackgroundPending={Boolean(map?.backgroundPending)}
          ready={ready}
          onRefreshMap={() =>
            void run("map_refresh", {}, "Updating map background…")
          }
          onDismissError={() => setError(null)}
          onCancelMaskSelection={maskSelection?.cancel}
          canUndoAutoMask={autoMaskUndoAvailable && Boolean(state?.canUndoMask)}
          onUndoAutoMask={() => {
            setAutoMaskUndoAvailable(false);
            void run("undo_mask", {});
          }}
          onCancelProcessing={() => {
            void bridge.current?.("cancel_refinement");
          }}
        />
      </div>
    </div>
  );
  return (
    <DetectorWindowProvider value={detectorWindow}>
      {workspace}
      {recovery.dialog}
    </DetectorWindowProvider>
  );
}
