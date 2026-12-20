import {
  appliedDark,
  darkLabel,
  BothLive,
  BufferedShot,
  ReceiptAge,
  PairedDetector,
  UnpairedShot,
} from "./LiveShotStatus";
import { LivePlaybackLink } from "./LivePlaybackLink";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Camera,
  ChevronLeft,
  ChevronRight,
  FolderOpen,
  Lock,
  RefreshCw,
  SkipForward,
  SlidersHorizontal,
  Unlock,
} from "lucide-react";
import { Button, Input, Popover, Portal, Select } from "./ui";
import {
  getLiveViewContext,
  isEuxfelEnabled,
  openEuxfelRunBrowser,
  reportEuxfelError,
  resolveWebUrl,
  runEuxfelAction,
  subscribeEuxfelState,
  subscribeLiveViewContext,
  type EuxfelRunState,
  type EuxfelSiblingRun,
  type LiveViewContext,
} from "./webTransport";
import {
  liveDetectorLabel,
  receiptAge,
  unpairedTrains,
  liveStreamStatusLabel,
  streamForConfiguration,
} from "./liveStreamState";
import "./euxfelRunBar.css";

function formatStorageMb(mb: number): string {
  if (!Number.isFinite(mb) || mb <= 0) return "0 MB";
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
  return `${Math.round(mb)} MB`;
}

function compactKaraboChannel(channel: string): string {
  const cleaned = channel.replace(/\.value$/i, "");
  if (cleaned.length <= 32) return cleaned;
  const parts = cleaned.split("/");
  if (parts.length >= 2) {
    const head = parts[0];
    const tail = parts[parts.length - 1];
    const joined = `${head}/…/${tail}`;
    if (joined.length <= 33) return joined;
    if (tail.includes(":")) {
      const [dev, prop] = tail.split(":");
      const shortProp = prop.split(".").slice(-2).join(".");
      const devProp = `${dev} · ${shortProp}`;
      if (devProp.length <= 34) return devProp;
    }
  }
  return `${cleaned.slice(0, 15)}…${cleaned.slice(-16)}`;
}

function compactDetectorBarLabel(label: string): string {
  return label
    .replace(/\s+\(JNGFR\d+\)/i, "")
    .replace(/^Jungfrau (?=JF\d|JNGFR\d)/i, "");
}

/**
 * Compact EuXFEL Run bar with secondary PPU / Dark / Data controls tucked into
 * a Settings popover. Only rendered in JupyterLab/web mode when a run is open.
 */
export function EuxfelRunBar() {
  const [state, setState] = useState<EuxfelRunState | null>(null);
  const [liveCtx, setLiveCtx] = useState<LiveViewContext>(() =>
    getLiveViewContext(),
  );
  const lastEuxfelByConfigRef = useRef<Map<number, EuxfelRunState>>(new Map());
  const lastProjectKeyRef = useRef<string>(liveCtx.projectKey);
  const autoDarkAttemptedRef = useRef<Set<number>>(new Set());
  const darkLoadsInFlightRef = useRef<Set<number>>(new Set());
  const [darkLoadingConfigs, setDarkLoadingConfigs] = useState<Set<number>>(
    () => new Set(),
  );
  const prevStreamConnectedRef = useRef<boolean>(false);
  const lastStreamSourceByCfgRef = useRef<Map<number, string>>(new Map());
  const [busy, setBusy] = useState(false);
  const [busyLabel, setBusyLabel] = useState("Loading…");
  const [offsetDraft, setOffsetDraft] = useState("0");
  const [windowDraft, setWindowDraft] = useState("0");
  const [darkFramesDraft, setDarkFramesDraft] = useState("5");
  const [frameDraft, setFrameDraft] = useState("1");
  const [autoLatest, setAutoLatest] = useState(false);
  const [pendingRun, setPendingRun] = useState<number | null>(null);
  const [pendingTargetRun, setPendingTargetRun] = useState<number | null>(null);
  const [pendingTargetFrame, setPendingTargetFrame] = useState<number | null>(
    null,
  );
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [popoverPos, setPopoverPos] = useState<{
    top: number;
    left: number;
  } | null>(null);
  const [runSelectWidth, setRunSelectWidth] = useState<number | null>(null);
  const [detectorSelectWidth, setDetectorSelectWidth] = useState<number | null>(
    null,
  );
  const [hydratedSiblings, setHydratedSiblings] = useState<{
    proposal: number;
    data: string;
    runs: EuxfelSiblingRun[];
  } | null>(null);
  const barRef = useRef<HTMLDivElement | null>(null);
  const runMeasureRef = useRef<HTMLSpanElement | null>(null);
  const detectorMeasureRef = useRef<HTMLSpanElement | null>(null);
  const settingsBtnRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const pollInFlight = useRef<ReturnType<typeof runEuxfelAction> | null>(null);
  const busyRef = useRef(false);
  const inFlightCountRef = useRef(0);
  const navSeqRef = useRef(0);
  const pendingTargetRunRef = useRef<number | null>(null);
  const pendingTargetFrameRef = useRef<number | null>(null);
  const latestFrameRef = useRef(0);
  const lastRunStateKeyRef = useRef<string | null>(null);
  const lastNonAvgNavRef = useRef<{
    runKey: string;
    shotIndex: number | null;
    totalShots: number;
    frame: number;
    frames: number;
  }>({
    runKey: "",
    shotIndex: null,
    totalShots: 0,
    frame: 0,
    frames: 1,
  });
  const skipFrameBlurRef = useRef(false);
  const selectOnMouseUpRef = useRef(false);
  const hasState = state !== null;

  const isCompanionWindow = useMemo(() => {
    if (typeof window === "undefined") return false;
    const params = new URLSearchParams(window.location.search);
    return (
      params.has("detector_window") ||
      params.has("batch_window") ||
      params.has("map_window")
    );
  }, []);

  useEffect(() => {
    if (!isEuxfelEnabled() || isCompanionWindow) return;
    const unsubEuxfel = subscribeEuxfelState((next) => {
      setState(next);
      if (next) {
        const runIdentity = `${next.proposal ?? ""}|${next.run ?? ""}|${next.selectedSource ?? ""}|${next.pulsePicker.enabled}`;
        if (!next.averageRun) {
          lastNonAvgNavRef.current = {
            runKey: runIdentity,
            shotIndex: next.shotIndex,
            totalShots: next.totalShots,
            frame: next.frame,
            frames: next.frames,
          };
        } else if (lastNonAvgNavRef.current.runKey !== runIdentity) {
          const avgShots = next.averageShots ?? next.totalShots;
          const avgFrames = next.averageFrames ?? next.frames;
          lastNonAvgNavRef.current = {
            runKey: runIdentity,
            shotIndex:
              next.pulsePicker.enabled &&
              !next.pulsePickerNoShots &&
              avgShots > 0
                ? 1
                : null,
            totalShots: avgShots,
            frame: 0,
            frames: Math.max(1, avgFrames),
          };
        }
        const nextKey = [
          next.proposal,
          next.run,
          next.data,
          next.selectedSource,
          next.frame,
          Boolean(next.averageRun),
          next.pulsePicker.enabled,
          next.pulseMode,
          next.pulsePicker.offset,
          next.pulsePicker.window,
          next.autoDark?.frames ?? 5,
        ].join("|");
        if (nextKey !== lastRunStateKeyRef.current) {
          lastRunStateKeyRef.current = nextKey;
          const displayFrame = next.averageRun
            ? lastNonAvgNavRef.current.frame
            : next.frame;
          latestFrameRef.current = displayFrame;
          setOffsetDraft(String(next.pulsePicker.offset));
          setWindowDraft(String(next.pulsePicker.window));
          setDarkFramesDraft(String(next.autoDark?.frames ?? 5));
          if (pendingTargetFrameRef.current === null) {
            setFrameDraft(String(displayFrame + 1));
          }
          setPendingRun(null);
        }
      } else {
        lastRunStateKeyRef.current = null;
        lastNonAvgNavRef.current.runKey = "";
        reportEuxfelError(null);
        setPendingRun(null);
        pendingTargetRunRef.current = null;
        setPendingTargetRun(null);
        pendingTargetFrameRef.current = null;
        setPendingTargetFrame(null);
        setAutoLatest(false);
        setSettingsOpen(false);
      }
    });
    const unsubLive = subscribeLiveViewContext(setLiveCtx);
    return () => {
      unsubEuxfel();
      unsubLive();
    };
  }, [isCompanionWindow]);

  useEffect(() => {
    const projectChanged =
      liveCtx.projectKey !== lastProjectKeyRef.current &&
      (lastProjectKeyRef.current !== "" || liveCtx.projectKey !== "");
    const serverClearedAll =
      state === null && Object.keys(liveCtx.rememberedRuns).length === 0;
    if (projectChanged || (serverClearedAll && !liveCtx.isLiveImage)) {
      lastEuxfelByConfigRef.current.clear();
      autoDarkAttemptedRef.current.clear();
      lastStreamSourceByCfgRef.current.clear();
    }
    lastProjectKeyRef.current = liveCtx.projectKey;
    if (state !== null) {
      lastEuxfelByConfigRef.current.set(liveCtx.configContext, state);
    }
  }, [
    state,
    liveCtx.configContext,
    liveCtx.projectKey,
    liveCtx.rememberedRuns,
    liveCtx.isLiveImage,
  ]);

  useEffect(() => {
    if (!settingsOpen) return;
    const positionPopover = () => {
      const btn = settingsBtnRef.current;
      if (!btn) return;
      const rect = btn.getBoundingClientRect();
      const popEl = popoverRef.current;
      const width = popEl?.offsetWidth || 404;
      const height = popEl?.offsetHeight || 290;
      const maxLeft = Math.max(8, window.innerWidth - width - 8);
      const idealTop = rect.bottom + 6;
      const clampedTop =
        idealTop + height <= window.innerHeight - 8
          ? idealTop
          : rect.top - 6 - height >= 8
            ? rect.top - 6 - height
            : Math.max(8, window.innerHeight - height - 8);
      setPopoverPos({
        top: clampedTop,
        left: Math.min(Math.max(8, rect.left - width + rect.width), maxLeft),
      });
    };
    positionPopover();
    const raf = window.requestAnimationFrame(() => {
      positionPopover();
      const firstFocusable = popoverRef.current?.querySelector<HTMLElement>(
        "select, input, button, [tabindex]:not([tabindex='-1'])",
      );
      firstFocusable?.focus();
    });
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (
        popoverRef.current?.contains(target) ||
        settingsBtnRef.current?.contains(target)
      ) {
        return;
      }
      setSettingsOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setSettingsOpen(false);
        settingsBtnRef.current?.focus();
      }
    };
    const barEl = barRef.current;
    window.addEventListener("resize", positionPopover);
    window.addEventListener("scroll", positionPopover, true);
    barEl?.addEventListener("scroll", positionPopover);
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", positionPopover);
      window.removeEventListener("scroll", positionPopover, true);
      barEl?.removeEventListener("scroll", positionPopover);
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [settingsOpen]);

  useEffect(() => {
    if (!isEuxfelEnabled() || !autoLatest || !hasState) {
      setPendingRun(null);
      return;
    }
    let cancelled = false;
    const poll = async () => {
      if (cancelled || pollInFlight.current || busyRef.current) return;
      pollInFlight.current = runEuxfelAction("euxfel_poll_latest", {});
      try {
        const res = await pollInFlight.current;
        if (cancelled) return;
        if (!res.ok && res.error) {
          reportEuxfelError(res.error);
        } else {
          reportEuxfelError(res.pendingError ?? null);
          setPendingRun(res.pendingRun ?? null);
        }
      } catch {
        // Transient poll errors retry on the next tick.
      } finally {
        pollInFlight.current = null;
      }
    };
    void poll();
    const timer = window.setInterval(() => {
      void poll();
    }, 4000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [autoLatest, hasState]);

  useEffect(() => {
    if (
      !isEuxfelEnabled() ||
      isCompanionWindow ||
      !state ||
      state.proposal == null ||
      (state.siblingRuns?.length ?? 0) > 0
    ) {
      return;
    }
    const dataType = state.data || "all";
    if (
      hydratedSiblings &&
      hydratedSiblings.proposal === state.proposal &&
      hydratedSiblings.data === dataType &&
      hydratedSiblings.runs.length > 0
    ) {
      return;
    }
    const prop = state.proposal;
    const controller = new AbortController();
    const url = resolveWebUrl("api/euxfel/runs");
    url.searchParams.set("proposal", String(prop));
    url.searchParams.set("data", dataType);
    fetch(url.toString(), { signal: controller.signal })
      .then((res) => (res.ok ? res.json() : null))
      .then((json: { runs?: { run: number; name: string }[] } | null) => {
        if (controller.signal.aborted || !json?.runs?.length) return;
        setHydratedSiblings({
          proposal: prop,
          data: dataType,
          runs: json.runs.map((r) => ({ run: r.run, name: r.name })),
        });
      })
      .catch(() => {});
    return () => controller.abort();
  }, [
    isCompanionWindow,
    state?.proposal,
    state?.data,
    state?.siblingRuns?.length,
    hydratedSiblings,
  ]);

  const reversedRuns = useMemo(() => {
    const base =
      (state?.siblingRuns?.length ?? 0) > 0
        ? state!.siblingRuns!
        : hydratedSiblings &&
            state?.proposal === hydratedSiblings.proposal &&
            (state?.data || "all") === hydratedSiblings.data
          ? hydratedSiblings.runs
          : [];
    const list = [...base];
    if (state?.run != null && !list.some((entry) => entry.run === state.run)) {
      list.push({
        run: state.run,
        name: `r${String(state.run).padStart(4, "0")}`,
      });
      list.sort((a, b) => a.run - b.run);
    }
    return list.reverse();
  }, [
    state?.siblingRuns,
    state?.proposal,
    state?.data,
    state?.run,
    hydratedSiblings,
  ]);
  const xrdSources = useMemo(
    () => (state?.sources ?? []).filter((s) => s.category === "xrd"),
    [state?.sources],
  );
  const otherSources = useMemo(
    () => (state?.sources ?? []).filter((s) => s.category !== "xrd"),
    [state?.sources],
  );

  const displayedRun = pendingTargetRun ?? state?.run ?? null;

  const activeRunLabel = useMemo(() => {
    if (!state) return "";
    const found = reversedRuns.find((r) => r.run === displayedRun);
    if (found?.name) return found.name;
    if (displayedRun != null)
      return `r${String(displayedRun).padStart(4, "0")}`;
    return state.label ?? "";
  }, [reversedRuns, displayedRun, state?.label]);

  const activeDetectorFullLabel = useMemo(() => {
    if (!state) return "";
    const found = (state.sources ?? []).find(
      (s) => s.dataset === state.selectedSource,
    );
    if (!found) return "Detector";
    return `${found.label}${found.category === "xrd" && found.calibrated ? " · proc" : ""}`;
  }, [state?.sources, state?.selectedSource]);

  const activeDetectorLabel = useMemo(
    () => compactDetectorBarLabel(activeDetectorFullLabel),
    [activeDetectorFullLabel],
  );

  useLayoutEffect(() => {
    const barEl = barRef.current;
    if (!barEl) return;
    const measure = () => {
      const barW = barEl.clientWidth || window.innerWidth;
      const maxDetW = barW >= 1260 ? 280 : barW >= 1100 ? 232 : 196;
      if (runMeasureRef.current) {
        const w = Math.ceil(
          runMeasureRef.current.getBoundingClientRect().width,
        );
        if (w > 0) setRunSelectWidth(Math.min(140, Math.max(82, w + 38)));
      }
      if (detectorMeasureRef.current) {
        const w = Math.ceil(
          detectorMeasureRef.current.getBoundingClientRect().width,
        );
        if (w > 0)
          setDetectorSelectWidth(Math.min(maxDetW, Math.max(96, w + 38)));
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(barEl);
    const appEl = document.querySelector(".app");
    const mo =
      typeof MutationObserver !== "undefined" && appEl
        ? new MutationObserver(measure)
        : null;
    mo?.observe(appEl!, {
      attributes: true,
      attributeFilter: ["data-text-size"],
    });
    return () => {
      ro.disconnect();
      mo?.disconnect();
    };
  }, [hasState, activeRunLabel, activeDetectorLabel]);

  const live = liveCtx.liveStream;
  const binding = streamForConfiguration(live, liveCtx.configIndex);
  const configOwnsStream = Boolean(binding);
  const ownRememberedFromRef =
    lastEuxfelByConfigRef.current.get(liveCtx.configContext) ?? null;
  const ownRememberedFromServer =
    liveCtx.rememberedRuns[String(liveCtx.configIndex)] ?? null;
  const rememberedRun = ownRememberedFromServer ?? ownRememberedFromRef;
  const showLiveSwitcherBar =
    state === null && liveCtx.isLiveImage && configOwnsStream;
  const activeDark = live?.configDarks?.[String(liveCtx.configIndex)] ?? null;
  const isConfigDarkLoading = darkLoadingConfigs.has(liveCtx.configContext);
  const activeStreamSource = binding?.source;

  const darkProposal = rememberedRun?.proposal ?? undefined;
  const darkRun =
    darkProposal != null ? (rememberedRun?.run ?? undefined) : undefined;
  const darkRunLabel =
    darkRun != null ? "r" + String(darkRun).padStart(4, "0") : null;
  const darkFrames = rememberedRun?.autoDark?.frames ?? 5;
  const darkRequest = useMemo(
    () => ({
      operation: "load_latest",
      enabled: true,
      configuration_index: liveCtx.configIndex,
      proposal: darkProposal,
      data: "all",
      source: activeStreamSource,
      frames: darkFrames,
      ...(darkRun != null ? { run: darkRun, latest: false } : { latest: true }),
    }),
    [
      liveCtx.configIndex,
      darkProposal,
      darkRun,
      activeStreamSource,
      darkFrames,
    ],
  );
  const [failedDarks, setFailedDarks] = useState<
    Record<number, { key: string; latest: boolean; message?: string }>
  >({});
  const darkKey = JSON.stringify([
    liveCtx.projectKey,
    live?.endpoint,
    darkRequest,
  ]);
  const failure = failedDarks[liveCtx.configContext];
  const failedDark = failure?.key === darkKey ? failure : undefined;
  const recordDarkResult = (
    failed: boolean,
    latest = false,
    message?: string,
  ) => {
    setFailedDarks((previous) => {
      const next = { ...previous };
      if (failed)
        next[liveCtx.configContext] = { key: darkKey, latest, message };
      else delete next[liveCtx.configContext];
      return next;
    });
  };
  const differentRun =
    darkRun != null &&
    activeDark?.run != null &&
    (activeDark.run !== darkRun || activeDark.proposal !== darkProposal);

  useEffect(() => {
    const connected = Boolean(live?.connected);
    const active = Boolean(live?.active);
    if ((prevStreamConnectedRef.current && !connected) || !active) {
      autoDarkAttemptedRef.current.clear();
    }
    prevStreamConnectedRef.current = connected;
  }, [live?.connected, live?.active]);

  useEffect(() => {
    const key = JSON.stringify([live?.connected, darkRequest]);
    const prev = lastStreamSourceByCfgRef.current.get(liveCtx.configContext);
    if (prev !== undefined && prev !== key) {
      autoDarkAttemptedRef.current.delete(liveCtx.configContext);
    }
    lastStreamSourceByCfgRef.current.set(liveCtx.configContext, key);
  }, [live?.connected, darkRequest, liveCtx.configContext]);

  useEffect(() => {
    const cfgCtx = liveCtx.configContext;
    if (
      !isEuxfelEnabled() ||
      isCompanionWindow ||
      !showLiveSwitcherBar ||
      darkProposal == null ||
      !live?.connected ||
      (activeStreamSource && live.sourceViews?.[activeStreamSource]?.evicted) ||
      isConfigDarkLoading ||
      darkLoadsInFlightRef.current.has(cfgCtx) ||
      autoDarkAttemptedRef.current.has(cfgCtx)
    ) {
      return;
    }
    const upperSrc = (activeStreamSource ?? "").toUpperCase();
    const isExplicitVarex = upperSrc.includes("VAREX");
    const isExplicitJungfrau =
      upperSrc.includes("JNGFR") ||
      upperSrc.includes("JUNGFRAU") ||
      /(?:^|[^A-Z0-9])JF\d/.test(upperSrc);
    const shouldAutoLoad = isExplicitJungfrau
      ? false
      : isExplicitVarex || Boolean(rememberedRun?.autoDark?.enabled);
    if (!shouldAutoLoad) return;
    autoDarkAttemptedRef.current.add(cfgCtx);
    // Keep an explicit off choice or a user-captured buffer dark. A run
    // dark follows Runs only when the remembered proposal or run changes.
    // A selected manual reference is the fallback for raw Live frames.
    if (
      liveCtx.manualBackground ||
      (activeDark && (!activeDark.enabled || !differentRun))
    )
      return;
    darkLoadsInFlightRef.current.add(cfgCtx);
    setDarkLoadingConfigs(new Set(darkLoadsInFlightRef.current));
    const reportFailure = (message?: string) =>
      recordDarkResult(true, darkRun == null, message);
    void runEuxfelAction("euxfel_live_dark", { ...darkRequest, silent: true })
      .then((result) => {
        if (!result.ok) reportFailure(result.error);
        else recordDarkResult(false);
      })
      .catch((error) => reportFailure(String(error)))
      .finally(() => {
        darkLoadsInFlightRef.current.delete(cfgCtx);
        setDarkLoadingConfigs(new Set(darkLoadsInFlightRef.current));
      });
  }, [
    isCompanionWindow,
    showLiveSwitcherBar,
    live,
    activeDark,
    differentRun,
    liveCtx.manualBackground,
    darkRequest,
    darkProposal,
    darkRun,
    isConfigDarkLoading,
    liveCtx.projectKey,
    liveCtx.configContext,
    liveCtx.configIndex,
    rememberedRun,
    activeStreamSource,
  ]);

  if (
    !isEuxfelEnabled() ||
    isCompanionWindow ||
    (!state && !showLiveSwitcherBar)
  )
    return null;

  const beginNavAction = (label: string): number => {
    const seq = ++navSeqRef.current;
    inFlightCountRef.current += 1;
    busyRef.current = true;
    setBusyLabel(label);
    setBusy(true);
    reportEuxfelError(null);
    return seq;
  };

  const endNavAction = (seq: number) => {
    inFlightCountRef.current = Math.max(0, inFlightCountRef.current - 1);
    if (inFlightCountRef.current === 0) {
      busyRef.current = false;
      setBusy(false);
      setBusyLabel("Loading…");
    }
    if (seq === navSeqRef.current) {
      pendingTargetRunRef.current = null;
      setPendingTargetRun(null);
      pendingTargetFrameRef.current = null;
      setPendingTargetFrame(null);
    }
  };

  const view = activeStreamSource
    ? live?.sourceViews?.[activeStreamSource]
    : undefined;
  const waiting =
    state &&
    configOwnsStream &&
    live?.connected &&
    !live.paused &&
    (live.playbackView?.count ?? view?.count ?? live.bufferCount) === 0;
  const unpaired =
    live && liveCtx.isLiveImage ? unpairedTrains(live) : undefined;
  const liveDotClass = !live?.connected
    ? ""
    : live?.status === "error" || Boolean(live?.error)
      ? "is-error"
      : unpaired || (live.paused && liveCtx.isLiveImage)
        ? "is-paused"
        : live?.status === "live"
          ? "is-live"
          : live?.status === "connecting" || live?.status === "reconnecting"
            ? "is-connecting"
            : "";
  const liveLabel = liveStreamStatusLabel(
    live ? { ...live, paused: false } : undefined,
  );

  const liveTitle = () => {
    const status = live?.connected ? liveLabel : "Offline";
    const source = activeStreamSource ?? live?.endpoint ?? "Stream";
    if (!view?.count) return [source, status, "No buffered frames"].join(" · ");
    const latest =
      view.latestTrainId != null
        ? "Latest train " + view.latestTrainId
        : "Latest frame";
    const age = view.latestReceivedMs
      ? "received " + receiptAge(view.latestReceivedMs) + " ago"
      : "";
    return [source, status, latest, age].filter(Boolean).join(" · ");
  };

  const switchToLive = async (both = false) => {
    if (busyRef.current || !live) return;
    const seq = beginNavAction("Switching to live…");
    try {
      setAutoLatest(false);
      setSettingsOpen(false);
      // An Auto request can still commit a saved image after its timer stops.
      // Let that request settle before asking the processor to follow live.
      if (pollInFlight.current) {
        await pollInFlight.current.catch(() => undefined);
        const current = getLiveViewContext();
        if (
          current.configContext !== liveCtx.configContext ||
          current.projectKey !== liveCtx.projectKey ||
          seq !== navSeqRef.current
        )
          return;
      }
      const res = await runEuxfelAction("live_stream_control", {
        operation: "resume",
        ...(both ? {} : { configuration_index: liveCtx.configIndex }),
      });
      if (seq === navSeqRef.current) {
        if (!res.ok) {
          reportEuxfelError(
            res.error ?? "Could not switch to live ZMQ stream.",
          );
        }
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const switchToRuns = async () => {
    if (busyRef.current) return;
    if (
      !rememberedRun ||
      rememberedRun.proposal == null ||
      rememberedRun.run == null
    ) {
      const seq = beginNavAction("Loading…");
      try {
        const res = await openEuxfelRunBrowser();
        if (seq === navSeqRef.current && !res.ok && res.error) {
          reportEuxfelError(res.error);
        }
      } catch (err) {
        if (seq === navSeqRef.current) {
          reportEuxfelError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        endNavAction(seq);
      }
      return;
    }
    const seq = beginNavAction("Loading run…");
    try {
      const upperSrc = (activeStreamSource ?? "").toUpperCase();
      const inferredDetector = upperSrc.includes("VAREX")
        ? "varex"
        : upperSrc.includes("JNGFR") ||
            upperSrc.includes("JUNGFRAU") ||
            /(?:^|[^A-Z0-9])JF\d/.test(upperSrc)
          ? "jungfrau"
          : undefined;
      const payload = {
        proposal: rememberedRun.proposal,
        run: rememberedRun.run,
        data: rememberedRun.data,
        frame: rememberedRun.frame ?? 0,
        averageRun: rememberedRun.averageRun ?? false,
        pulseMode: rememberedRun.pulseMode ?? undefined,
        pulsePicker: rememberedRun.pulsePicker ?? undefined,
        detectorLock: rememberedRun.detectorLock ?? undefined,
        autoDark: rememberedRun.autoDark ?? undefined,
        ...(rememberedRun?.selectedSource
          ? { source: rememberedRun.selectedSource }
          : inferredDetector
            ? {
                detector: inferredDetector,
                ...(activeStreamSource
                  ? { sourceHint: activeStreamSource }
                  : {}),
              }
            : activeStreamSource
              ? { sourceHint: activeStreamSource }
              : {}),
      };
      const res = await runEuxfelAction("euxfel_open_run", payload);
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not switch back to EuXFEL run.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const toggleLivePause = async (link?: boolean) => {
    if (busyRef.current || !live) return;
    const seq = beginNavAction(
      link != null
        ? "Updating playback…"
        : live.paused
          ? "Resuming…"
          : "Pausing…",
    );
    try {
      const res = await runEuxfelAction("live_stream_control", {
        configuration_index: liveCtx.configIndex,
        ...(link == null
          ? { operation: live.paused ? "resume" : "pause" }
          : { operation: "set_playback_linked", enabled: link }),
      });
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(
          res.error ?? "Could not update live stream playback.",
        );
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const stepLiveBuffer = async (direction: -1 | 1) => {
    if (busyRef.current || !live) return;
    const seq = beginNavAction("Stepping frame…");
    try {
      const res = await runEuxfelAction("live_stream_control", {
        operation: "step_frame",
        direction,
        configuration_index: liveCtx.configIndex,
      });
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not step live stream frame.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const toggleOrLoadLiveDark = async (choice: "toggle" | "run" | "latest") => {
    const cfgCtx = liveCtx.configContext;
    if (busyRef.current || !live || darkLoadsInFlightRef.current.has(cfgCtx))
      return;
    const isToggle =
      choice === "toggle" &&
      activeDark !== null &&
      (activeDark.enabled || !differentRun);
    if (!isToggle && darkProposal == null) {
      setSettingsOpen(true);
      return;
    }
    const latest = choice === "latest" || darkRun == null;
    const origin = latest ? "latest run" : darkRunLabel;
    darkLoadsInFlightRef.current.add(cfgCtx);
    setDarkLoadingConfigs(new Set(darkLoadsInFlightRef.current));
    const seq = beginNavAction(
      isToggle
        ? activeDark?.enabled
          ? "Disabling dark…"
          : "Enabling dark…"
        : "Loading dark from " + origin + "…",
    );
    try {
      const payload = isToggle
        ? {
            operation: "toggle",
            enabled: !activeDark.enabled,
            configuration_index: liveCtx.configIndex,
          }
        : latest
          ? { ...darkRequest, latest: true, run: undefined }
          : darkRequest;
      const res = await runEuxfelAction(
        "euxfel_live_dark",
        isToggle ? payload : { ...payload, silent: true },
      );
      if (!isToggle || res.ok) recordDarkResult(!res.ok, latest, res.error);
      if (isToggle && seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not update live dark.");
      }
    } catch (err) {
      if (!isToggle) recordDarkResult(true, latest, String(err));
      else if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      darkLoadsInFlightRef.current.delete(cfgCtx);
      setDarkLoadingConfigs(new Set(darkLoadsInFlightRef.current));
      endNavAction(seq);
    }
  };

  const captureLiveDarkFromBuffer = async () => {
    const cfgCtx = liveCtx.configContext;
    if (
      busyRef.current ||
      !live ||
      live.bufferCount === 0 ||
      darkLoadsInFlightRef.current.has(cfgCtx)
    ) {
      return;
    }
    darkLoadsInFlightRef.current.add(cfgCtx);
    setDarkLoadingConfigs(new Set(darkLoadsInFlightRef.current));
    const seq = beginNavAction("Capturing dark…");
    try {
      const res = await runEuxfelAction("live_stream_control", {
        operation: "capture_live_dark",
        configuration_index: liveCtx.configIndex,
        frames: Math.max(1, Math.min(50, rememberedRun?.autoDark?.frames ?? 5)),
      });
      if (res.ok) recordDarkResult(false);
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(
          res.error ?? "Could not capture live dark from buffered trains.",
        );
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      darkLoadsInFlightRef.current.delete(cfgCtx);
      setDarkLoadingConfigs(new Set(darkLoadsInFlightRef.current));
      endNavAction(seq);
    }
  };

  const renderModeSwitcher = (activeMode: "runs" | "live") => {
    const runTitle = rememberedRun
      ? rememberedRun.proposal != null && rememberedRun.run != null
        ? `Switch back to EuXFEL p${String(rememberedRun.proposal).padStart(6, "0")} r${String(rememberedRun.run).padStart(4, "0")} (incoming frames continue buffering)`
        : `Switch back to EuXFEL run ${rememberedRun.label} (incoming frames continue buffering)`
      : activeMode === "live"
        ? "Browse EuXFEL runs"
        : "Showing EuXFEL runs";
    return (
      <div
        className="euxfel-seg-group euxfel-switch"
        role="group"
        aria-label="Source mode"
      >
        <Button
          type="button"
          className="euxfel-mode-btn"
          aria-pressed={activeMode === "runs"}
          title={
            waiting
              ? "Stop waiting and keep this run"
              : activeMode === "runs"
                ? "Viewing EuXFEL runs"
                : runTitle
          }
          disabled={busy}
          onClick={() => {
            if (waiting) void toggleLivePause();
            else if (activeMode !== "runs") {
              setSettingsOpen(false);
              void switchToRuns();
            }
          }}
        >
          Runs
        </Button>
        <Button
          type="button"
          className="euxfel-mode-btn"
          aria-label="Live"
          aria-pressed={activeMode === "live"}
          title={liveTitle()}
          onMouseEnter={(event) => {
            event.currentTarget.title = liveTitle();
          }}
          onFocus={(event) => {
            event.currentTarget.title = liveTitle();
          }}
          disabled={
            busy ||
            !live ||
            Boolean(waiting) ||
            (!live.connected && !view?.count)
          }
          onClick={() => {
            if (activeMode !== "live") void switchToLive();
          }}
        >
          <span
            className={`euxfel-status-dot ${liveDotClass}`}
            aria-hidden="true"
          />
          Live
          {!!view?.unseen && (
            <span
              className="euxfel-unseen"
              title={`${view.unseen} new buffered frames for ${activeStreamSource}`}
            >
              {view.unseen > 99 ? "99+" : view.unseen}
            </span>
          )}
        </Button>
      </div>
    );
  };

  if (!state && showLiveSwitcherBar && live) {
    const playback = live.playbackView ?? view;
    const count = playback?.count ?? live.bufferCount;
    const index = playback?.index ?? live.bufferIndex;
    const missing = live.playbackView?.waitingFor ?? [];
    const train = view ? view.trainId : live.trainId;
    const received = view ? view.receivedMs : live.receivedMs;
    const correction = appliedDark(
      live,
      liveCtx.configIndex,
      liveCtx.manualBackground,
    );
    const darkDisabled = busy || isConfigDarkLoading || Boolean(view?.evicted);
    return (
      <Portal>
        <div
          ref={barRef}
          className="euxfel-run-bar has-stream"
          role="region"
          aria-label="EuXFEL run controls"
        >
          {renderModeSwitcher("live")}
          <span className="euxfel-source" title={activeStreamSource}>
            {activeStreamSource
              ? compactKaraboChannel(
                  compactDetectorBarLabel(
                    liveDetectorLabel(activeStreamSource),
                  ),
                )
              : "Detector"}
          </span>
          <div className="euxfel-middle">
            {live.connected && (
              <Button
                className="euxfel-toggle-pill"
                disabled={busy}
                title={
                  live.paused
                    ? "Show the latest buffered train and follow new arrivals"
                    : "Freeze the display while incoming frames continue buffering"
                }
                onClick={() => void toggleLivePause()}
              >
                {live.paused ? "Play" : "Pause"}
              </Button>
            )}
            <LivePlaybackLink
              live={live}
              disabled={busy}
              onChange={(enabled) => void toggleLivePause(enabled)}
            />
            <div
              className="euxfel-shot-stepper euxfel-live-stepper"
              role="group"
              aria-label="Live buffer frame navigation"
            >
              <Button
                className="euxfel-run-icon-btn"
                aria-label="Previous buffered frame"
                disabled={busy || index <= 1}
                onClick={() => void stepLiveBuffer(-1)}
              >
                <ChevronLeft size={14} />
              </Button>
              <span className="euxfel-live-stepper-count">
                {index || "–"}/{count}
              </span>
              <Button
                className="euxfel-run-icon-btn"
                aria-label="Next buffered frame"
                disabled={busy || !index || index >= count}
                onClick={() => void stepLiveBuffer(1)}
              >
                <ChevronRight size={14} />
              </Button>
            </div>
            <Button
              disabled={busy || !count || index === count}
              title={
                live.connected
                  ? "Jump to latest and follow incoming shots"
                  : "Show latest buffered shot"
              }
              onClick={() => void switchToLive()}
            >
              Latest
            </Button>
            <BothLive
              live={live}
              disabled={busy}
              onResume={() => void switchToLive(true)}
            />
          </div>
          <div className="euxfel-live-summary">
            {!live.connected ? (
              <strong>Offline · buffered</strong>
            ) : live.status !== "live" ? (
              <strong>{liveLabel}</strong>
            ) : live.error ? (
              <strong title={live.error}>Stream error</strong>
            ) : unpaired ? null : missing.length && !live.paused ? (
              <strong title={missing.join(", ")}>
                {index ? "Next shot · waiting for " : "Waiting for "}
                {missing
                  .map(liveDetectorLabel)
                  .map(compactKaraboChannel)
                  .join(", ")}
              </strong>
            ) : !live.paused ? (
              <strong>Following</strong>
            ) : null}
            {live.connected && live.paused && <strong>Paused</strong>}
            {view?.evicted && <strong>Outside buffer</strong>}
            <UnpairedShot ids={unpaired} />
            {!unpaired && (
              <span>
                {train != null
                  ? `Train ${train}`
                  : received
                    ? "Buffered frame"
                    : "Waiting for first shot"}
              </span>
            )}
            {!!received && <ReceiptAge receivedMs={received} />}
            <span
              className={
                correction === "Dark off" &&
                /VAREX/i.test(activeStreamSource ?? "")
                  ? "euxfel-dark-warning"
                  : undefined
              }
            >
              {correction}
            </span>
            <PairedDetector live={live} index={liveCtx.configIndex} />
            {isConfigDarkLoading ? (
              <span role="status">Loading dark…</span>
            ) : failedDark ? (
              <>
                <strong
                  className="euxfel-dark-warning"
                  title={failedDark.message}
                  role="alert"
                >
                  Dark load failed ·{" "}
                  {failedDark.latest
                    ? "latest run"
                    : (darkRunLabel ?? "latest run")}
                </strong>
                <Button
                  disabled={darkDisabled}
                  onClick={() =>
                    void toggleOrLoadLiveDark(
                      failedDark.latest ? "latest" : "run",
                    )
                  }
                >
                  Retry
                </Button>
                {activeDark?.enabled && (
                  <Button
                    disabled={darkDisabled}
                    onClick={() => void toggleOrLoadLiveDark("toggle")}
                  >
                    Disable dark
                  </Button>
                )}
              </>
            ) : differentRun && activeDark?.enabled ? (
              <strong className="euxfel-dark-warning">
                Run differs · {darkRunLabel}
              </strong>
            ) : null}
            {busy && <span role="status">{busyLabel}</span>}
          </div>
          <div className="euxfel-cluster euxfel-actions">
            <Button
              className="euxfel-toggle-pill"
              aria-pressed={Boolean(activeDark?.enabled)}
              disabled={darkDisabled}
              title={
                activeDark
                  ? `Live dark from ${activeDark.label} (${activeDark.usedFrames} ${activeDark.basis} frames)`
                  : darkProposal == null
                    ? "Open Live settings to capture a dark"
                    : "Load live dark from " + (darkRunLabel ?? "latest run")
              }
              onClick={() => void toggleOrLoadLiveDark("toggle")}
            >
              <span className="euxfel-status-dot" aria-hidden="true" />
              Dark
            </Button>
            <Button
              ref={settingsBtnRef}
              className="euxfel-run-icon-btn euxfel-settings-btn"
              aria-label="Live settings"
              aria-expanded={settingsOpen}
              onClick={() => setSettingsOpen((prev) => !prev)}
            >
              <SlidersHorizontal size={14} />
            </Button>
          </div>
        </div>
        {settingsOpen && popoverPos && (
          <Popover
            ref={popoverRef}
            className="euxfel-settings-popover euxfel-live-settings"
            role="dialog"
            aria-label="Live settings"
            style={popoverPos}
          >
            <strong>
              {liveLabel} · {activeStreamSource}
            </strong>
            <div>{live.endpoints?.join(", ") || live.endpoint}</div>
            <div>
              Buffer {live.bufferCount}/{live.maxFrames} ·{" "}
              {formatStorageMb(live.bufferMb)} /{" "}
              {formatStorageMb(live.maxMemoryMb)} · {live.droppedCount} dropped
            </div>
            {live.error && <div role="alert">{live.error}</div>}
            {activeDark && (
              <div>
                {activeDark.enabled ? "Subtracting" : "Off ·"}{" "}
                {activeDark.label} · {activeDark.usedFrames} {activeDark.basis}{" "}
                frames
              </div>
            )}
            {darkProposal == null && (
              <span>Open a run in Runs to use a run dark.</span>
            )}
            <div className="euxfel-cluster">
              <Button
                disabled={darkDisabled || !darkRunLabel}
                title={
                  darkRunLabel
                    ? "Use the run selected in Runs for this detector"
                    : "Select a run in Runs first"
                }
                onClick={() => void toggleOrLoadLiveDark("run")}
              >
                <RefreshCw size={13} />
                {darkRunLabel
                  ? "Use " + darkRunLabel + " dark"
                  : "Use selected run"}
              </Button>
              <Button
                disabled={darkDisabled || darkProposal == null}
                onClick={() => void toggleOrLoadLiveDark("latest")}
              >
                Use latest run
              </Button>
            </div>
            <div className="euxfel-cluster euxfel-buffer-capture">
              <Button
                disabled={darkDisabled || !count}
                onClick={() => void captureLiveDarkFromBuffer()}
              >
                <Camera size={13} />
                Capture from buffer
              </Button>
              <span>
                Average up to {darkFrames} frames ending with the displayed
                frame. Use beam-off frames only.
              </span>
            </div>
          </Popover>
        )}
      </Portal>
    );
  }

  if (!state) return null;

  const detectorLocked = state.detectorLock !== false;
  const lockedName =
    state.lockedLabel ||
    (state.sources ?? []).find((s) => s.dataset === state.selectedSource)
      ?.label ||
    "detector";

  const averageRun = Boolean(state.averageRun);
  const darkUnavailable = Boolean(
    state.autoDark?.enabled && !state.autoDark.usedFrames,
  );
  const averageFrames = state.averageFrames ?? state.frames;
  const averageTrains = state.averageTrains ?? averageFrames;
  const averageShots = state.averageShots ?? state.totalShots;
  const shotsFiltered =
    state.pulsePicker.enabled && !state.pulsePickerNoShots && averageShots > 0;
  const sumMultipulse =
    state.pulseMode === "sum" &&
    averageTrains > 0 &&
    averageFrames > averageTrains;

  const applyConfig = async (
    patch: Partial<{
      pulseMode: "step" | "mean" | "sum";
      pulsePicker: Partial<EuxfelRunState["pulsePicker"]>;
      autoDark: Partial<{ enabled: boolean; frames: number }>;
      detectorLock: boolean;
      averageRun: boolean;
    }>,
  ) => {
    if (busyRef.current) return;
    const willAverage =
      patch.averageRun === true ||
      (averageRun &&
        patch.averageRun !== false &&
        (patch.pulsePicker !== undefined || patch.pulseMode !== undefined));
    const seq = beginNavAction(willAverage ? "Averaging…" : "Loading…");
    try {
      const payload: Record<string, unknown> = {};
      if (patch.pulseMode !== undefined) payload.pulseMode = patch.pulseMode;
      if (patch.pulsePicker !== undefined)
        payload.pulsePicker = patch.pulsePicker;
      if (patch.autoDark !== undefined) payload.autoDark = patch.autoDark;
      if (patch.detectorLock !== undefined)
        payload.detectorLock = patch.detectorLock;
      if (patch.averageRun !== undefined) payload.averageRun = patch.averageRun;
      if (patch.averageRun) payload.autoDark = { enabled: false };
      else if (patch.autoDark?.enabled) payload.averageRun = false;
      const res = await runEuxfelAction("euxfel_configure", payload);
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not update EuXFEL settings.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const handleClearCache = async () => {
    if (busyRef.current) return;
    const seq = beginNavAction("Clearing…");
    try {
      const res = await runEuxfelAction("euxfel_clear_cache", {});
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not clear EuXFEL cache.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const commitDarkFrames = () => {
    const currentFrames = state.autoDark?.frames ?? 5;
    const parsed = Number(darkFramesDraft.trim());
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > 100) {
      setDarkFramesDraft(String(currentFrames));
      return;
    }
    if (parsed !== currentFrames) {
      void applyConfig({ autoDark: { frames: parsed } });
    }
  };

  const commitOffset = () => {
    const parsed = Number(offsetDraft.trim());
    if (!Number.isInteger(parsed)) {
      setOffsetDraft(String(state.pulsePicker.offset));
      return;
    }
    if (parsed !== state.pulsePicker.offset) {
      void applyConfig({ pulsePicker: { offset: parsed } });
    }
  };

  const commitWindow = () => {
    const parsed = Number(windowDraft.trim());
    if (!Number.isInteger(parsed) || parsed < 0 || parsed > 50) {
      setWindowDraft(String(state.pulsePicker.window));
      return;
    }
    if (parsed !== state.pulsePicker.window) {
      void applyConfig({ pulsePicker: { window: parsed } });
    }
  };

  const jumpToRun = async (
    runNumber: number,
    dataType?: string,
    strictSource?: boolean,
  ) => {
    const currentRun = pendingTargetRunRef.current ?? state.run;
    if (currentRun !== null && runNumber < currentRun) setAutoLatest(false);
    pendingTargetRunRef.current = runNumber;
    setPendingTargetRun(runNumber);
    pendingTargetFrameRef.current = null;
    setPendingTargetFrame(null);
    const seq = beginNavAction(averageRun ? "Averaging…" : "Loading…");
    try {
      const payload: Record<string, unknown> = {
        proposal: state.proposal ?? undefined,
        run: runNumber,
        data: dataType ?? state.data,
        source: state.selectedSource || undefined,
        ...(strictSource !== undefined ? { strictSource } : {}),
        ...(state.pulsePicker.enabled &&
        !state.pulsePickerNoShots &&
        state.shotIndex != null
          ? { shotIndex: state.shotIndex }
          : {}),
      };
      const res = await runEuxfelAction("euxfel_open_run", payload);
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not switch EuXFEL run.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const stepRun = async (direction: -1 | 1) => {
    const currentRun = pendingTargetRunRef.current ?? state.run;
    if (currentRun !== null && reversedRuns.length > 0) {
      const curIdx = reversedRuns.findIndex((r) => r.run === currentRun);
      const neighbor =
        direction < 0
          ? curIdx >= 0 && curIdx + 1 < reversedRuns.length
            ? reversedRuns[curIdx + 1]
            : null
          : curIdx > 0
            ? reversedRuns[curIdx - 1]
            : null;
      if (neighbor) {
        await jumpToRun(neighbor.run);
        return;
      }
    }
    if (direction < 0) setAutoLatest(false);
    const seq = beginNavAction(averageRun ? "Averaging…" : "Loading…");
    try {
      const res = await runEuxfelAction("euxfel_step_run", { direction });
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not switch EuXFEL run.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const switchDetector = async (dataset: string) => {
    const seq = beginNavAction(averageRun ? "Averaging…" : "Loading…");
    try {
      const res = await runEuxfelAction("select_image_source", { dataset });
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not switch detector.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const jumpToFrame = async (targetFrame: number) => {
    const maxFrames = Math.max(1, state.frames);
    const clamped = Math.max(0, Math.min(maxFrames - 1, targetFrame));
    pendingTargetFrameRef.current = clamped;
    setPendingTargetFrame(clamped);
    setFrameDraft(String(clamped + 1));
    const seq = beginNavAction("Loading…");
    try {
      const res = await runEuxfelAction("open_image", { frame: clamped });
      if (seq === navSeqRef.current) {
        if (!res.ok) {
          reportEuxfelError(res.error ?? "Could not switch frame.");
          setFrameDraft(String(latestFrameRef.current + 1));
        } else if (res.unchanged) {
          setFrameDraft(String(latestFrameRef.current + 1));
        }
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
        setFrameDraft(String(latestFrameRef.current + 1));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const commitFrameJump = (allowSameFrame = false) => {
    const maxFrames = Math.max(1, state.frames);
    const trimmed = frameDraft.trim();
    if (!trimmed || !/^\d+$/.test(trimmed)) {
      setFrameDraft(String((pendingTargetFrameRef.current ?? state.frame) + 1));
      return;
    }
    const parsed = Number(trimmed);
    const clamped = Math.max(1, Math.min(maxFrames, parsed));
    setFrameDraft(String(clamped));
    const currentFrame = pendingTargetFrameRef.current ?? state.frame;
    if (clamped - 1 !== currentFrame || (allowSameFrame && averageRun)) {
      void jumpToFrame(clamped - 1);
    }
  };

  const navSnapshot = lastNonAvgNavRef.current;
  const effTotalFrames = Math.max(
    1,
    averageRun ? averageFrames || navSnapshot.frames : state.frames,
  );
  const effTotalShots = averageRun
    ? averageShots || navSnapshot.totalShots
    : state.totalShots;
  const effShotIndex = averageRun
    ? shotsFiltered
      ? (navSnapshot.shotIndex ?? 1)
      : null
    : state.shotIndex;
  const effFrame = averageRun ? navSnapshot.frame : state.frame;
  const displayedFrame = pendingTargetFrame ?? effFrame;
  const displayedRunIdx =
    displayedRun !== null
      ? reversedRuns.findIndex((r) => r.run === displayedRun)
      : -1;
  const canStepPrevRun =
    (displayedRunIdx >= 0 && displayedRunIdx + 1 < reversedRuns.length) ||
    (pendingTargetRun === null && state.hasPrevRun);
  const canStepNextRun =
    displayedRunIdx > 0 || (pendingTargetRun === null && state.hasNextRun);
  const showShotStepper =
    (averageRun
      ? shotsFiltered
      : state.pulsePicker.enabled && !state.pulsePickerNoShots) &&
    effShotIndex !== null &&
    effTotalShots >= 1;
  const frameInputWidth = `calc(${Math.max(1.2, String(effTotalFrames).length + 0.35)}ch + 7px)`;

  const renderFrameJumpInput = (ariaLabel: string) => (
    <Input
      type="text"
      inputMode="numeric"
      aria-label={ariaLabel}
      className="euxfel-frame-input"
      style={{ width: frameInputWidth }}
      disabled={averageRun}
      value={frameDraft}
      onChange={(e) => setFrameDraft(e.target.value)}
      onFocus={(e) => {
        selectOnMouseUpRef.current = true;
        e.currentTarget.select();
      }}
      onMouseUp={(e) => {
        if (selectOnMouseUpRef.current) {
          e.preventDefault();
          selectOnMouseUpRef.current = false;
        }
      }}
      onBlur={() => {
        selectOnMouseUpRef.current = false;
        if (skipFrameBlurRef.current) {
          skipFrameBlurRef.current = false;
          return;
        }
        commitFrameJump(false);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          skipFrameBlurRef.current = true;
          e.currentTarget.blur();
          skipFrameBlurRef.current = false;
          commitFrameJump(true);
        } else if (e.key === "Escape") {
          e.preventDefault();
          skipFrameBlurRef.current = true;
          setFrameDraft(String(effFrame + 1));
          e.currentTarget.blur();
          skipFrameBlurRef.current = false;
        }
      }}
    />
  );

  const browseRuns = async () => {
    const seq = beginNavAction("Loading…");
    try {
      const res = await openEuxfelRunBrowser();
      if (seq === navSeqRef.current && !res.ok && res.error) {
        reportEuxfelError(res.error);
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const openLatestRun = async () => {
    pendingTargetRunRef.current = null;
    setPendingTargetRun(null);
    pendingTargetFrameRef.current = null;
    setPendingTargetFrame(null);
    const seq = beginNavAction(averageRun ? "Averaging…" : "Loading…");
    try {
      const res = await runEuxfelAction("euxfel_open_latest", {});
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not load latest EuXFEL run.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const refreshCurrentRun = async () => {
    pendingTargetRunRef.current = null;
    setPendingTargetRun(null);
    pendingTargetFrameRef.current = null;
    setPendingTargetFrame(null);
    const seq = beginNavAction("Refreshing…");
    try {
      const payload: Record<string, unknown> = {
        forceRefresh: true,
        source: state.selectedSource || undefined,
        frame: state.frame,
        ...(state.pulsePicker.enabled &&
        !state.pulsePickerNoShots &&
        state.shotIndex != null
          ? { shotIndex: state.shotIndex }
          : {}),
      };
      if (state.proposal != null && state.run != null) {
        payload.proposal = state.proposal;
        payload.run = state.run;
        payload.data = state.data;
      }
      const res = await runEuxfelAction("euxfel_open_run", payload);
      if (seq === navSeqRef.current && !res.ok) {
        reportEuxfelError(res.error ?? "Could not refresh EuXFEL run.");
      }
    } catch (err) {
      if (seq === navSeqRef.current) {
        reportEuxfelError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      endNavAction(seq);
    }
  };

  const proposalLabel =
    state.proposal != null
      ? `p${String(state.proposal).padStart(6, "0")}`
      : state.label;
  const companionWarnings = state.companionWarnings ?? [];
  const shotCheckTone =
    state.pulsePicker.enabled && state.pulsePickerNoShots
      ? "warning"
      : state.pulsePicker.enabled && state.shotCheck
        ? state.shotCheck.verified
          ? "verified"
          : state.shotCheck.inferred
            ? "inferred"
            : "warning"
        : null;

  const runTelemetry = (
    <div className="euxfel-telemetry">
      <span className="euxfel-run-meta euxfel-telemetry-readout">
        {averageRun ? (
          shotsFiltered ? (
            sumMultipulse ? (
              averageTrains === averageShots ? (
                `Avg ${averageShots} ${averageShots === 1 ? "shot" : "shots"} (sum)`
              ) : (
                `Avg ${averageTrains} ${averageTrains === 1 ? "train" : "trains"} (${averageShots} ${averageShots === 1 ? "shot" : "shots"}, sum)`
              )
            ) : averageFrames === averageShots ? (
              `Avg ${averageShots} ${averageShots === 1 ? "shot" : "shots"}`
            ) : (
              `Avg ${averageFrames} ${averageFrames === 1 ? "frame" : "frames"} (${averageShots} ${averageShots === 1 ? "shot" : "shots"})`
            )
          ) : sumMultipulse ? (
            `Avg ${averageTrains} ${averageTrains === 1 ? "train" : "trains"} (sum)`
          ) : (
            `Avg ${averageFrames} ${averageFrames === 1 ? "frame" : "frames"}`
          )
        ) : (
          <>
            {state.trainId != null ? (
              <>
                <span className="euxfel-telemetry-key">
                  {configOwnsStream ? "Saved train" : "Train"}
                </span>{" "}
                <span className="euxfel-telemetry-val">{state.trainId}</span>
              </>
            ) : null}
            {state.pulsesInTrain > 1 && state.pulseIndex !== null
              ? `${state.trainId != null ? " · " : ""}Pulse ${state.pulseIndex}/${state.pulsesInTrain}`
              : ""}
          </>
        )}
      </span>

      {!showShotStepper &&
        !averageRun &&
        state.shotIndex !== null &&
        state.totalShots >= 1 && (
          <span
            className="euxfel-shot-check-badge is-inferred"
            title={`Current train corresponds to PPU Shot ${state.shotIndex} of ${state.totalShots}`}
          >
            Shot {state.shotIndex}/{state.totalShots}
          </span>
        )}

      {state.pulsePicker.enabled && state.pulsePickerNoShots ? (
        <span
          className="euxfel-shot-check-badge is-warning"
          title={
            averageRun
              ? "No XFEL PPU shot transitions in this run (likely a dark/pedestal run); averaging all frames"
              : effTotalFrames > 1
                ? "No XFEL PPU shot transitions in this run (likely a dark/pedestal run); browsing all frames"
                : "No XFEL PPU shot transitions in this run (likely a dark/pedestal run)"
          }
        >
          {averageRun
            ? "No XFEL PPU shot · averaging all frames"
            : effTotalFrames > 1
              ? "No XFEL PPU shot · browsing all frames"
              : "No XFEL PPU shot"}
        </span>
      ) : !averageRun &&
        state.pulsePicker.enabled &&
        state.shotCheck &&
        shotCheckTone ? (
        <span
          className={`euxfel-shot-check-badge is-${shotCheckTone}`}
          title={
            state.shotCheck.verified
              ? `Shot verified against pre-shot dark (${state.shotCheck.snr ?? 0}× noise, train shift ${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}${state.shotCheck.spanFrames && state.shotCheck.spanFrames > 1 ? `, ${state.shotCheck.spanFrames} exposed frames` : ""})`
              : state.shotCheck.inferred
                ? `Timing inferred from earlier verified shot in this run (train shift ${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}${state.shotCheck.spanFrames && state.shotCheck.spanFrames > 1 ? `, ${state.shotCheck.spanFrames} exposed frames` : ""})`
                : `No detector signal above dark noise at this PPU transition${state.shotCheck.snr != null ? ` (${state.shotCheck.snr}× noise)` : ""}`
          }
        >
          {state.shotCheck.verified
            ? `✓ dt${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}`
            : state.shotCheck.inferred
              ? `~dt${state.shotCheck.shift >= 0 ? "+" : ""}${state.shotCheck.shift}`
              : "⚠ dark"}
        </span>
      ) : null}

      {companionWarnings.length > 0 && (
        <span
          className="euxfel-shot-check-badge is-warning"
          title={companionWarnings.join("\n")}
        >
          <AlertTriangle size={11} aria-hidden="true" />
          Sync
        </span>
      )}

      {busy && (
        <span
          className="euxfel-status-chip is-busy"
          role="status"
          aria-live="polite"
        >
          {busyLabel}
        </span>
      )}

      {pendingRun !== null && !busy && (
        <span className="euxfel-status-chip is-pending">
          Waiting for r{String(pendingRun).padStart(4, "0")}…
        </span>
      )}
    </div>
  );

  return (
    <Portal>
      <div
        ref={barRef}
        className={
          configOwnsStream ? "euxfel-run-bar has-stream" : "euxfel-run-bar"
        }
        role="region"
        aria-label="EuXFEL run controls"
      >
        <span
          ref={runMeasureRef}
          className="euxfel-select-measure"
          aria-hidden="true"
        >
          {activeRunLabel}
        </span>
        <span
          ref={detectorMeasureRef}
          className="euxfel-select-measure"
          aria-hidden="true"
        >
          {activeDetectorLabel}
        </span>

        {configOwnsStream && renderModeSwitcher("runs")}
        {configOwnsStream && live && (
          <div className="euxfel-live-summary">
            {runTelemetry}
            <strong>
              {live.connected
                ? live.status === "live"
                  ? "Buffering"
                  : liveLabel
                : "Offline"}
            </strong>
            <BufferedShot view={view} />
            {state.autoDark?.enabled ? (
              <span
                className={darkUnavailable ? "euxfel-dark-warning" : undefined}
              >
                {darkUnavailable ? "Dark unavailable" : "Dark · Auto"}
              </span>
            ) : (
              liveCtx.manualBackground && (
                <span>
                  {liveCtx.backgroundRun != null
                    ? darkLabel(
                        "r" + String(liveCtx.backgroundRun).padStart(4, "0"),
                      )
                    : "Manual bkg"}
                </span>
              )
            )}
            <BothLive
              live={live}
              disabled={busy}
              onResume={() => void switchToLive(true)}
            />
          </div>
        )}
        {(state.sources?.length ?? 0) > 0 && (
          <>
            <div
              className="euxfel-seg-group euxfel-detector-group"
              role="group"
              aria-label="Active detector"
            >
              <Select
                aria-label="EuXFEL detector"
                className="euxfel-run-detector"
                style={
                  detectorSelectWidth
                    ? { width: `${detectorSelectWidth}px` }
                    : undefined
                }
                title={activeDetectorFullLabel}
                disabled={(state.sources?.length ?? 0) <= 1}
                value={state.selectedSource ?? ""}
                onChange={(e) => {
                  if (
                    e.target.value &&
                    e.target.value !== state.selectedSource
                  ) {
                    void switchDetector(e.target.value);
                  }
                }}
              >
                {xrdSources.length > 0 && (
                  <optgroup label="XRD Detectors">
                    {xrdSources.map((s) => (
                      <option key={s.dataset} value={s.dataset} title={s.label}>
                        {compactDetectorBarLabel(s.label)}
                        {s.calibrated ? " · proc" : ""}
                      </option>
                    ))}
                  </optgroup>
                )}
                {otherSources.length > 0 && (
                  <optgroup label="Other cameras">
                    {otherSources.map((s) => (
                      <option key={s.dataset} value={s.dataset} title={s.label}>
                        {compactDetectorBarLabel(s.label)}
                      </option>
                    ))}
                  </optgroup>
                )}
              </Select>
              <Button
                type="button"
                className="euxfel-run-icon-btn euxfel-lock-btn"
                aria-label={
                  detectorLocked
                    ? `Detector locked to ${lockedName}`
                    : "Detector unlocked (auto-switch allowed)"
                }
                aria-pressed={detectorLocked}
                title={
                  detectorLocked
                    ? `Locked to ${lockedName}: runs without this detector will not auto-switch`
                    : "Unlocked: runs without this detector may auto-switch"
                }
                disabled={busy}
                onClick={() =>
                  void applyConfig({ detectorLock: !detectorLocked })
                }
              >
                {detectorLocked ? <Lock size={13} /> : <Unlock size={13} />}
              </Button>
            </div>
          </>
        )}

        {waiting && (
          <div className="euxfel-cluster">
            <span className="euxfel-wait" role="status">
              Waiting for first shot
            </span>
            <Button
              type="button"
              disabled={busy}
              onClick={() => void toggleLivePause()}
              title="Keep this run on screen and continue buffering"
            >
              Cancel
            </Button>
          </div>
        )}
        <div className="euxfel-middle">
          <div className="euxfel-cluster">
            <Button
              type="button"
              className="euxfel-run-browse"
              aria-label={`Browse EuXFEL proposals, runs, and detectors (${proposalLabel})`}
              title={`Browse EuXFEL proposals, runs, and detectors (${proposalLabel})`}
              onClick={() => void browseRuns()}
            >
              <FolderOpen size={14} />
              <span className="euxfel-run-badge">{proposalLabel}</span>
            </Button>

            <div
              className="euxfel-seg-group"
              role="group"
              aria-label="Run transport"
            >
              <Button
                type="button"
                className="euxfel-run-icon-btn"
                aria-label="Previous EuXFEL run"
                title="Previous EuXFEL run"
                disabled={!canStepPrevRun}
                onClick={() => void stepRun(-1)}
              >
                <ChevronLeft size={14} />
              </Button>
              {displayedRun !== null && state.proposal !== null ? (
                <Select
                  aria-label="Select EuXFEL run"
                  className="euxfel-run-select"
                  style={
                    runSelectWidth
                      ? { width: `${runSelectWidth}px` }
                      : undefined
                  }
                  value={String(displayedRun)}
                  onChange={(e) => {
                    const nextRun = Number(e.target.value);
                    if (Number.isInteger(nextRun) && nextRun !== displayedRun) {
                      void jumpToRun(nextRun);
                    }
                  }}
                >
                  {reversedRuns.map((r) => (
                    <option key={r.run} value={String(r.run)}>
                      {r.name}
                    </option>
                  ))}
                </Select>
              ) : (
                <span className="euxfel-run-current-label">
                  {activeRunLabel}
                </span>
              )}
              <Button
                type="button"
                className="euxfel-run-icon-btn"
                aria-label="Next EuXFEL run"
                title="Next EuXFEL run"
                disabled={!canStepNextRun}
                onClick={() => void stepRun(1)}
              >
                <ChevronRight size={14} />
              </Button>
              <Button
                type="button"
                className="euxfel-run-icon-btn"
                aria-label="Jump to latest EuXFEL run"
                title="Jump to latest EuXFEL run"
                onClick={() => void openLatestRun()}
              >
                <SkipForward size={13} />
              </Button>
              <Button
                type="button"
                className="euxfel-run-icon-btn euxfel-seg-end"
                aria-label="Refresh current EuXFEL run"
                title="Reload current run from GPFS, bypassing cached metadata, shots, and frames"
                disabled={busy}
                onClick={() => void refreshCurrentRun()}
              >
                <RefreshCw size={13} />
              </Button>
            </div>

            <Button
              type="button"
              className={`euxfel-toggle-pill euxfel-auto-pill${pendingRun !== null ? " is-pending" : ""}`}
              aria-pressed={autoLatest}
              title={
                pendingRun !== null
                  ? `Auto-follow active — waiting for r${String(pendingRun).padStart(4, "0")}`
                  : "Automatically load new runs as they appear in this proposal"
              }
              disabled={busy}
              onClick={() => setAutoLatest((prev) => !prev)}
            >
              <span className="euxfel-status-dot" aria-hidden="true" />
              Auto
            </Button>
          </div>

          <span className="euxfel-run-divider" aria-hidden="true" />

          <div className="euxfel-cluster">
            <Button
              type="button"
              className="euxfel-toggle-pill"
              aria-pressed={state.pulsePicker.enabled}
              disabled={busy || state.pulsePickerChannels.length === 0}
              title={
                state.pulsePicker.enabled
                  ? "Filtering frames to pulse-picker (PPU) shot exposures — click to show all trains"
                  : "Showing all trains — click to filter frames to pulse-picker (PPU) shot exposures"
              }
              onClick={() =>
                void applyConfig({
                  pulsePicker: { enabled: !state.pulsePicker.enabled },
                })
              }
            >
              <span className="euxfel-status-dot" aria-hidden="true" />
              Shots
            </Button>

            {showShotStepper ? (
              effTotalShots === 1 ? (
                <span
                  className="euxfel-shot-check-badge is-inferred"
                  title={
                    averageRun ? "Averaging 1 shot" : "Shot 1 of 1 in this run"
                  }
                >
                  Shot 1 / 1
                </span>
              ) : (
                <span
                  className={`euxfel-shot-stepper${averageRun ? " euxfel-shot-stepper-inactive" : ""}`}
                  role="group"
                  aria-label="Shot navigation"
                >
                  <Button
                    type="button"
                    className="euxfel-run-icon-btn"
                    aria-label="Previous shot"
                    title="Previous shot"
                    disabled={averageRun || state.prevShotFrame == null}
                    onClick={() =>
                      state.prevShotFrame != null &&
                      void jumpToFrame(state.prevShotFrame)
                    }
                  >
                    <ChevronLeft size={14} />
                  </Button>
                  {effTotalFrames === effTotalShots &&
                  effShotIndex === effFrame + 1 ? (
                    <span
                      className="euxfel-frame-jump"
                      title={
                        averageRun
                          ? `Averaging ${effTotalShots} ${effTotalShots === 1 ? "shot" : "shots"}`
                          : `Shot ${effShotIndex} of ${effTotalShots} — enter number to jump`
                      }
                    >
                      <span className="euxfel-frame-prefix">Shot</span>
                      {renderFrameJumpInput("Jump to shot number")}
                      <span className="euxfel-frame-total">
                        /{effTotalShots}
                      </span>
                    </span>
                  ) : (
                    <>
                      <span
                        className="euxfel-shot-stepper-label"
                        title={`Shot ${effShotIndex} of ${effTotalShots} (frame ${effFrame + 1}/${effTotalFrames})`}
                      >
                        Shot {effShotIndex}/{effTotalShots}
                      </span>
                      {effTotalFrames > 1 && (
                        <span
                          className="euxfel-frame-jump euxfel-frame-jump-secondary"
                          title={`Frame ${effFrame + 1} of ${effTotalFrames} — enter number to jump`}
                        >
                          <span className="euxfel-frame-prefix">Frm</span>
                          {renderFrameJumpInput("Jump to frame number")}
                          <span className="euxfel-frame-total">
                            /{effTotalFrames}
                          </span>
                        </span>
                      )}
                    </>
                  )}
                  <Button
                    type="button"
                    className="euxfel-run-icon-btn"
                    aria-label="Next shot"
                    title="Next shot"
                    disabled={averageRun || state.nextShotFrame == null}
                    onClick={() =>
                      state.nextShotFrame != null &&
                      void jumpToFrame(state.nextShotFrame)
                    }
                  >
                    <ChevronRight size={14} />
                  </Button>
                </span>
              )
            ) : effTotalFrames > 1 ? (
              <span
                className={`euxfel-shot-stepper${averageRun ? " euxfel-shot-stepper-inactive" : ""}`}
                role="group"
                aria-label="Frame navigation"
              >
                <Button
                  type="button"
                  className="euxfel-run-icon-btn"
                  aria-label="Previous frame"
                  title="Previous frame"
                  disabled={averageRun || displayedFrame <= 0}
                  onClick={() => void jumpToFrame(displayedFrame - 1)}
                >
                  <ChevronLeft size={14} />
                </Button>
                <span
                  className="euxfel-frame-jump"
                  title={
                    averageRun
                      ? `Averaging ${effTotalFrames} frames`
                      : `Image ${displayedFrame + 1} of ${effTotalFrames} — enter number to jump`
                  }
                >
                  <span className="euxfel-frame-prefix">Frm</span>
                  {renderFrameJumpInput("Jump to image number")}
                  <span className="euxfel-frame-total">/{effTotalFrames}</span>
                </span>
                <Button
                  type="button"
                  className="euxfel-run-icon-btn"
                  aria-label="Next frame"
                  title="Next frame"
                  disabled={averageRun || displayedFrame + 1 >= effTotalFrames}
                  onClick={() => void jumpToFrame(displayedFrame + 1)}
                >
                  <ChevronRight size={14} />
                </Button>
              </span>
            ) : null}
          </div>

          <div className="euxfel-cluster">
            <Button
              type="button"
              className="euxfel-toggle-pill"
              aria-pressed={averageRun}
              disabled={busy}
              title={
                averageRun
                  ? `Showing average of ${averageFrames} ${shotsFiltered ? "shot " : ""}${averageFrames === 1 ? "frame" : "frames"} in this run (click to return to single frame)`
                  : `Average all ${shotsFiltered ? "shot " : ""}frames in this run. Turns off Auto dark.`
              }
              onClick={() =>
                void applyConfig({
                  averageRun: !averageRun,
                })
              }
            >
              <span className="euxfel-status-dot" aria-hidden="true" />
              Average
            </Button>
          </div>
        </div>
        {!configOwnsStream && runTelemetry}
        <div className="euxfel-cluster euxfel-actions">
          <Button
            type="button"
            className="euxfel-toggle-pill"
            aria-pressed={Boolean(state.autoDark?.enabled)}
            aria-label="Dark"
            aria-description={
              darkUnavailable ? "No usable dark frames" : undefined
            }
            data-warning={darkUnavailable}
            disabled={busy}
            title={
              state.autoDark?.enabled && state.autoDark.usedFrames
                ? `Subtracting average of ${state.autoDark.usedFrames} ${state.autoDark.basis || "pre-shot"} frames`
                : state.autoDark?.enabled
                  ? "No usable dark frames. Manual image background is inactive."
                  : averageRun
                    ? "Return to the selected frame and subtract the pre-shot dark"
                    : "Subtract average of pre-shot dark frames"
            }
            onClick={() =>
              void applyConfig({
                autoDark: { enabled: !state.autoDark?.enabled },
              })
            }
          >
            {darkUnavailable ? (
              <AlertTriangle size={13} aria-hidden="true" />
            ) : (
              <span className="euxfel-status-dot" aria-hidden="true" />
            )}
            Dark
          </Button>

          <Button
            ref={settingsBtnRef}
            type="button"
            className="euxfel-run-icon-btn euxfel-settings-btn"
            aria-label="EuXFEL run settings"
            aria-expanded={settingsOpen}
            title="EuXFEL settings (data source, PPU channel/offset/window, dark frames)"
            onClick={() => setSettingsOpen((prev) => !prev)}
          >
            <SlidersHorizontal size={14} />
          </Button>
        </div>
      </div>

      {settingsOpen && popoverPos && (
        <Popover
          ref={popoverRef}
          className="euxfel-settings-popover"
          role="dialog"
          aria-label="EuXFEL settings"
          style={{ top: `${popoverPos.top}px`, left: `${popoverPos.left}px` }}
        >
          {state.proposal !== null && state.run !== null && (
            <div className="euxfel-settings-row">
              <label htmlFor="euxfel-set-data">Data</label>
              <Select
                id="euxfel-set-data"
                className="euxfel-settings-select"
                disabled={busy}
                value={state.data}
                onChange={(e) => {
                  const nextData = e.target.value;
                  if (nextData !== state.data && state.run !== null) {
                    void jumpToRun(state.run, nextData, false);
                  }
                }}
              >
                <option value="all">all (proc + raw)</option>
                <option value="proc">proc only</option>
                <option value="raw">raw only</option>
              </Select>
            </div>
          )}

          {state.pulsePickerChannels.length > 0 && (
            <>
              <div className="euxfel-settings-divider" />
              <div className="euxfel-settings-heading">Pulse Picker (PPU)</div>
              <div className="euxfel-settings-row">
                <label htmlFor="euxfel-pp-channel">Channel</label>
                <Select
                  id="euxfel-pp-channel"
                  className="euxfel-settings-select euxfel-settings-channel"
                  title={state.pulsePicker.channel}
                  disabled={busy}
                  value={state.pulsePicker.channel}
                  onChange={(e) =>
                    void applyConfig({
                      pulsePicker: { channel: e.target.value, enabled: true },
                    })
                  }
                >
                  {state.pulsePickerChannels.map((ch) => (
                    <option key={ch} value={ch} title={ch}>
                      {compactKaraboChannel(ch)}
                    </option>
                  ))}
                </Select>
              </div>
              <div className="euxfel-settings-row">
                <label
                  htmlFor="euxfel-pp-offset"
                  title="Constant train offset between PPU trigger and detector readout, plus ± neighbor train window"
                >
                  Offset / ± <span className="euxfel-label-unit">(trains)</span>
                </label>
                <div className="euxfel-settings-inline">
                  <Input
                    id="euxfel-pp-offset"
                    type="text"
                    inputMode="numeric"
                    aria-label="Pulse picker train offset"
                    title="Constant train shift added to PPU shot train IDs (e.g. +1 if detector lags trigger by 1 train)"
                    className="euxfel-run-num"
                    disabled={busy}
                    value={offsetDraft}
                    onChange={(e) => setOffsetDraft(e.target.value)}
                    onBlur={commitOffset}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        commitOffset();
                      }
                    }}
                  />
                  <span className="euxfel-run-meta">±</span>
                  <Input
                    id="euxfel-pp-window"
                    type="text"
                    inputMode="numeric"
                    aria-label="Pulse picker train window"
                    title="Include ±N neighboring trains around each PPU shot transition"
                    className="euxfel-run-num"
                    disabled={busy}
                    value={windowDraft}
                    onChange={(e) => setWindowDraft(e.target.value)}
                    onBlur={commitWindow}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        commitWindow();
                      }
                    }}
                  />
                </div>
              </div>
              <div className="euxfel-settings-row">
                <label id="euxfel-shot-check-label">Shot check</label>
                <Button
                  type="button"
                  className="euxfel-popover-toggle"
                  aria-labelledby="euxfel-shot-check-label"
                  aria-pressed={state.pulsePicker.check !== false}
                  disabled={busy}
                  title="Verify detector signal vs pre-shot dark, snap +1/+2 lag, skip closing edges, and include open-shutter frames"
                  onClick={() =>
                    void applyConfig({
                      pulsePicker: { check: state.pulsePicker.check === false },
                    })
                  }
                >
                  <span className="euxfel-status-dot" aria-hidden="true" />
                  {state.pulsePicker.check !== false ? "On" : "Off"}
                </Button>
              </div>
            </>
          )}

          <div className="euxfel-settings-divider" />
          <div className="euxfel-settings-heading">Auto Dark</div>
          <div className="euxfel-settings-row">
            <label htmlFor="euxfel-dark-frames">Avg frames</label>
            <div className="euxfel-settings-inline">
              {state.autoDark?.usedFrames ? (
                <span
                  className="euxfel-run-meta"
                  title={`Currently subtracting average of ${state.autoDark.usedFrames} ${state.autoDark.basis === "pre-shot" ? "pre-shot" : "leading"} frames`}
                >
                  ({state.autoDark.usedFrames}{" "}
                  {state.autoDark.basis === "pre-shot" ? "pre-shot" : "first"})
                </span>
              ) : null}
              <Input
                id="euxfel-dark-frames"
                type="text"
                inputMode="numeric"
                className="euxfel-run-num"
                aria-label="Number of pre-shot dark frames to average"
                disabled={busy}
                value={darkFramesDraft}
                onChange={(e) => setDarkFramesDraft(e.target.value)}
                onBlur={commitDarkFrames}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    commitDarkFrames();
                  }
                }}
              />
            </div>
          </div>

          {state.pulsesInTrain > 1 && (
            <>
              <div className="euxfel-settings-divider" />
              <div className="euxfel-settings-row">
                <label htmlFor="euxfel-pulse-mode">Pulses</label>
                <Select
                  id="euxfel-pulse-mode"
                  className="euxfel-settings-select"
                  disabled={busy}
                  value={state.pulseMode}
                  onChange={(e) =>
                    void applyConfig({
                      pulseMode: e.target.value as "step" | "mean" | "sum",
                    })
                  }
                >
                  <option value="step">Step pulses</option>
                  <option value="mean">Train mean</option>
                  <option value="sum">Train sum</option>
                </Select>
              </div>
            </>
          )}

          {state.cache && (
            <>
              <div className="euxfel-settings-divider" />
              <div className="euxfel-settings-heading">Run Cache</div>
              <div className="euxfel-settings-row">
                <span
                  className="euxfel-run-meta euxfel-cache-stats"
                  title={
                    `In-memory LRU: ${state.cache.cachedRuns}/${state.cache.maxRuns} runs, ` +
                    `${state.cache.memoryMb}/${state.cache.maxMemoryMb} MB RAM` +
                    ((state.cache.maxDiskMb ?? 0) > 0 && state.cache.diskKind
                      ? `, ${state.cache.diskMb ?? 0}/${state.cache.maxDiskMb} MB ` +
                        (state.cache.diskKind === "shm" ? "/dev/shm" : "disk")
                      : ", disk cache off")
                  }
                >
                  {state.cache.cachedRuns}/{state.cache.maxRuns} runs ·{" "}
                  {formatStorageMb(state.cache.memoryMb)}
                  {(state.cache.diskMb ?? 0) > 0 && state.cache.diskKind
                    ? ` (+${formatStorageMb(state.cache.diskMb ?? 0)} ${state.cache.diskKind === "shm" ? "shm" : "disk"})`
                    : ""}
                </span>
                <Button
                  type="button"
                  className="euxfel-cache-clear-btn"
                  aria-label="Clear EuXFEL run cache"
                  disabled={busy}
                  title="Clear personal memory and disk caches. Shared proposal entries remain available."
                  onClick={() => void handleClearCache()}
                >
                  {busy && busyLabel === "Clearing…" ? "Clearing…" : "Clear"}
                </Button>
              </div>
            </>
          )}
        </Popover>
      )}
    </Portal>
  );
}
