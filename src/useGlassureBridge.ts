import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  BatchGlassureProfilesResult,
  CommandRequestReader,
  GlassurePatternsResult,
} from "./commandContracts";
import {
  DEFAULT_GLASSURE_SETTINGS,
  GLASSURE_HOSTED_URL,
  GLASSURE_SETTINGS_KEY,
  GlassureBridgeClient,
  canSendPatternToGlassure,
  normalizeGlassureUrl,
  readGlassureSettings,
  resolveBootstrapGlassureUrl,
  type GlassureBatchSendResult,
  type GlassureBridgeEnvironment,
  type GlassureBridgeSnapshot,
  type GlassurePatternAction,
  type GlassureSettings,
} from "./glassureBridge";
import { forwardInvoke } from "./commandDispatch";
import type { Pattern, State } from "./types";
import { isWebHost, resolveWebUrl, webBootstrap } from "./webTransport";

export { canSendPatternToGlassure };

export interface GlassureBridgeController {
  available: boolean;
  transport: GlassureBridgeSnapshot["transport"];
  targetUrl: string | null;
  liveCount: number;
  crossOriginReady: boolean;
  discoveredUrl: string | null;
  settings: GlassureSettings;
  updateSettings: (patch: Partial<GlassureSettings>) => void;
  retryDiscovery: () => Promise<boolean>;
  sending: boolean;
  sendingBatch: boolean;
  autoSync: boolean;
  supportsAutoSync: boolean;
  supportsBatch: boolean;
  toggleAutoSync: () => void;
  sendSample: () => void;
  sendBackground: () => void;
  sendSampleAndBackground: () => void;
  sendBatch: (binCount?: number | null) => Promise<GlassureBatchSendResult>;
}

function createBrowserEnvironment(): GlassureBridgeEnvironment {
  const canProbeWeb = () => {
    if (isTauri() || typeof window === "undefined") return false;
    return isWebHost() || window.location.protocol.startsWith("http");
  };
  const siblingGlassurePrefix = () => {
    if (!canProbeWeb()) return null;
    const p = window.location.pathname;
    if (p === "/" || p === "/index.html" || p === "") return null;
    if (/\/proxy\/\d+(?:\/|$)/.test(p)) return "../../glassure/";
    return "../glassure/";
  };
  return {
    isTauri: () => isTauri(),
    locationHref: () =>
      typeof window !== "undefined"
        ? window.location.href
        : "http://127.0.0.1/",
    healthUrl: () => {
      const prefix = siblingGlassurePrefix();
      return prefix ? resolveWebUrl(`${prefix}api/health`).href : null;
    },
    glassureAutoUrl: () => {
      const prefix = siblingGlassurePrefix();
      return prefix ? resolveWebUrl(prefix).href : null;
    },
    bootstrapGlassureUrl: () => webBootstrap()?.glassureUrl ?? null,
    fetch: async (url: string) => {
      const controller =
        typeof AbortController !== "undefined" ? new AbortController() : null;
      const timer = controller
        ? setTimeout(() => controller.abort(), 10000)
        : null;
      try {
        return await fetch(
          url,
          controller ? { signal: controller.signal } : undefined,
        );
      } finally {
        if (timer) clearTimeout(timer);
      }
    },
    openWindow: (url: string, target: string) =>
      typeof window !== "undefined" ? window.open(url, target) : null,
    createBroadcastChannel: (name: string) =>
      typeof BroadcastChannel !== "undefined"
        ? new BroadcastChannel(name)
        : null,
    addWindowMessageListener: (listener: (event: MessageEvent) => void) => {
      if (typeof window === "undefined") return () => {};
      window.addEventListener("message", listener);
      return () => window.removeEventListener("message", listener);
    },
    storage: typeof localStorage !== "undefined" ? localStorage : null,
    randomUUID: () =>
      typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? crypto.randomUUID()
        : `dioptas-${Date.now()}-${Math.random().toString(16).slice(2)}`,
    sameOriginAckTimeoutMs: 3000,
    sameOriginReadyTimeoutMs: 15000,
    crossOriginReadyTimeoutMs: 60000,
    crossOriginAckTimeoutMs: 5000,
  };
}

function getInitialGlassureSnapshot(): GlassureBridgeSnapshot {
  if (isTauri()) {
    return {
      available: false,
      transport: null,
      targetUrl: null,
      liveCount: 0,
      crossOriginReady: false,
      discoveredUrl: null,
      settings: { ...DEFAULT_GLASSURE_SETTINGS },
    };
  }
  const storage = typeof localStorage !== "undefined" ? localStorage : null;
  const settings = readGlassureSettings(storage);
  if (settings.mode === "web" || settings.mode === "custom") {
    const raw =
      settings.mode === "web" ? GLASSURE_HOSTED_URL : settings.customUrl;
    const parsed = normalizeGlassureUrl(raw);
    if (parsed) {
      const currentOrigin =
        typeof window !== "undefined" && window.location.origin !== "null"
          ? window.location.origin
          : null;
      return {
        available: true,
        transport:
          currentOrigin !== null && parsed.origin === currentOrigin
            ? "same-origin"
            : "cross-origin",
        targetUrl: parsed.href,
        liveCount: 0,
        crossOriginReady: false,
        discoveredUrl: null,
        settings,
      };
    }
  }
  if (settings.mode === "auto" && typeof window !== "undefined") {
    const parsed = resolveBootstrapGlassureUrl(
      webBootstrap()?.glassureUrl,
      window.location.href,
    );
    if (parsed) {
      const currentOrigin =
        window.location.origin !== "null" ? window.location.origin : null;
      return {
        available: true,
        transport:
          currentOrigin !== null && parsed.origin === currentOrigin
            ? "same-origin"
            : "cross-origin",
        targetUrl: parsed.href,
        liveCount: 0,
        crossOriginReady: false,
        discoveredUrl: null,
        settings,
      };
    }
  }
  return {
    available: false,
    transport: null,
    targetUrl: null,
    liveCount: 0,
    crossOriginReady: false,
    discoveredUrl: null,
    settings,
  };
}

function hashPatternCurve(pattern: Pattern | null | undefined): string {
  if (!pattern) return "none";
  const xs = pattern.x;
  const ys = pattern.y;
  const n = ys.length;
  let hash = 2166136261;
  for (let i = 0; i < n; i++) {
    const x = xs[i];
    const y = ys[i];
    const sx = x == null || !Number.isFinite(x) ? 0 : Math.trunc(x * 1e6) | 0;
    const sy = y == null || !Number.isFinite(y) ? 0 : Math.trunc(y * 1e6) | 0;
    hash = Math.imul(hash ^ sx, 16777619);
    hash = Math.imul(hash ^ sy, 16777619);
  }
  const xFirst = xs.length ? xs[0] : 0;
  const xLast = xs.length ? xs[xs.length - 1] : 0;
  return `${pattern.unit}:${xs.length}:${n}:${xFirst}:${xLast}:${hash >>> 0}`;
}

function computePatternSyncSignature(
  state: State,
  pattern: Pattern | null | undefined,
  includeBgInSync: boolean,
): string {
  const integ = state.integration;
  const activeBgOverlays = integ.overlays
    .filter((o) => o.background)
    .map((o) => [o.uid, o.scale, o.offset]);
  const combo = state.combination
    ? {
        patterns: state.combination.patterns,
        ready: state.combination.ready,
        factor: state.combination.factor,
        configs: state.combination.configurations.map((c) => [
          c.index,
          c.imageName,
          c.calibrated,
          c.factor,
        ]),
      }
    : null;
  return JSON.stringify({
    p: hashPatternCurve(pattern),
    cal: state.calibrated,
    img: state.hasImage,
    path: state.imagePath,
    unit: state.unit,
    bins: state.bins,
    mask: state.useMask,
    masked: state.maskedPixels,
    ctx: state.configurationContext ?? state.configurationIndex,
    geom: state.geometry,
    combo,
    frame: integ.frame,
    pName: integ.patternName,
    pPath: integ.patternPath,
    roi: integ.roi,
    autoBins: integ.automaticBinning,
    actualBins: integ.actualBins,
    ss: integ.supersampling,
    method: integ.method,
    backend: integ.computeBackend,
    prec: integ.gpuPrecision,
    az: integ.azimuthRange,
    sa: integ.solidAngle,
    pol: integ.polarization,
    trim: integ.trimZeros,
    imgBg: integ.imageBackground,
    patBg: integ.patternBackground,
    ovlBg: activeBgOverlays,
    ff: integ.flatField,
    tr: integ.transfer,
    corr: integ.corrections,
    incBg: includeBgInSync,
  });
}

export function useGlassureBridge({
  state,
  pattern,
  ready,
  hasPattern,
  request,
  onNotice,
  onError,
}: {
  state: State | null;
  pattern?: Pattern | null;
  ready: boolean;
  hasPattern: boolean;
  request: CommandRequestReader;
  onNotice: (message: string | null) => void;
  onError: (error: string | null) => void;
}): GlassureBridgeController {
  const desktop = isTauri();
  const [snapshot, setSnapshot] = useState<GlassureBridgeSnapshot>(() =>
    getInitialGlassureSnapshot(),
  );
  const [sending, setSending] = useState(false);
  const [sendingBatch, setSendingBatch] = useState(false);
  const [autoSyncState, setAutoSyncState] = useState(false);

  const clientRef = useRef<GlassureBridgeClient | null>(null);
  const mountedRef = useRef(false);
  const autoSyncRef = useRef(false);
  const sendingRef = useRef(false);
  const sendingBatchRef = useRef(false);
  const liveInFlightRef = useRef(false);
  const liveErrorVisibleRef = useRef(false);
  const debounceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const desiredSignatureRef = useRef<string | null>(null);
  const lastSyncedSignatureRef = useRef<string | null>(null);
  const syncEpochRef = useRef(0);

  const latest = useRef({
    state,
    pattern,
    ready,
    hasPattern,
    request,
    onNotice,
    onError,
  });
  latest.current = {
    state,
    pattern,
    ready,
    hasPattern,
    request,
    onNotice,
    onError,
  };

  const setAutoSync = useCallback((next: boolean) => {
    autoSyncRef.current = next;
    if (mountedRef.current) {
      setAutoSyncState(next);
    }
  }, []);

  useEffect(() => {
    if (desktop) {
      return;
    }
    mountedRef.current = true;
    const client = new GlassureBridgeClient(createBrowserEnvironment());
    clientRef.current = client;
    setSnapshot(client.getSnapshot());

    const unsubSnapshot = client.subscribe((nextSnap) => {
      if (mountedRef.current) {
        setSnapshot(nextSnap);
      }
    });
    const unsubDisconnect = client.onDisconnect(() => {
      if (!mountedRef.current) return;
      if (autoSyncRef.current) {
        if (debounceTimerRef.current) {
          clearTimeout(debounceTimerRef.current);
          debounceTimerRef.current = null;
        }
        syncEpochRef.current += 1;
        setAutoSync(false);
        latest.current.onNotice("Glassure tab closed; auto-sync paused.");
      }
    });
    const onStorage = (event: StorageEvent) => {
      if (!event.key || event.key === GLASSURE_SETTINGS_KEY) {
        client.syncExternalStorage();
      }
    };
    window.addEventListener("storage", onStorage);
    return () => {
      mountedRef.current = false;
      syncEpochRef.current += 1;
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      unsubSnapshot();
      unsubDisconnect();
      window.removeEventListener("storage", onStorage);
      client.dispose();
      clientRef.current = null;
    };
  }, [desktop, setAutoSync]);

  const available = !desktop && snapshot.available;
  const supportsAutoSync = available;
  const supportsBatch = available;

  useEffect(() => {
    if (!supportsAutoSync && autoSyncRef.current) {
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      syncEpochRef.current += 1;
      setAutoSync(false);
    }
  }, [supportsAutoSync, setAutoSync]);

  const fetchPatterns = useCallback(
    async (includeBackground: boolean): Promise<GlassurePatternsResult> => {
      const r = await forwardInvoke(latest.current.request, [
        "integration_glassure_patterns",
        { include_background: includeBackground },
      ]);
      if (!r) {
        throw new Error("Dioptas processor is busy.");
      }
      if ("cancelled" in r && r.cancelled) {
        throw new Error("Pattern read was cancelled.");
      }
      if (!r.ok) {
        throw new Error(
          ("error" in r && r.error) || "Failed to read pattern for Glassure.",
        );
      }
      return r as GlassurePatternsResult;
    },
    [],
  );

  const fetchBatchChunk = useCallback(
    async (
      startIndex: number,
      count: number,
    ): Promise<BatchGlassureProfilesResult> => {
      const r = await forwardInvoke(latest.current.request, [
        "batch_glassure_profiles",
        { start_index: startIndex, count },
      ]);
      if (!r) {
        throw new Error("Dioptas processor is busy.");
      }
      if ("cancelled" in r && r.cancelled) {
        throw new Error("Batch read was cancelled.");
      }
      if (!r.ok) {
        throw new Error(
          ("error" in r && r.error) || "Failed to read batch profiles.",
        );
      }
      return r as BatchGlassureProfilesResult;
    },
    [],
  );

  const triggerPatternSend = useCallback(
    (action: Exclude<GlassurePatternAction, "live">) => {
      const client = clientRef.current;
      if (!client || sendingRef.current) return;
      sendingRef.current = true;
      latest.current.onError(null);
      setSending(true);
      void client
        .sendPattern({
          fetchPatterns,
          action,
        })
        .then((res) => {
          if (!mountedRef.current) return;
          if (res.ok) {
            if (res.notice) latest.current.onNotice(res.notice);
          } else if (res.urlLimitExceeded && res.notice) {
            latest.current.onNotice(res.notice);
          } else if (res.error) {
            latest.current.onError(res.error);
          }
        })
        .catch((err) => {
          if (!mountedRef.current) return;
          latest.current.onError(
            err instanceof Error ? err.message : String(err),
          );
        })
        .finally(() => {
          sendingRef.current = false;
          if (mountedRef.current) {
            setSending(false);
          }
        });
    },
    [fetchPatterns],
  );

  const sendSample = useCallback(
    () => triggerPatternSend("sample"),
    [triggerPatternSend],
  );
  const sendBackground = useCallback(
    () => triggerPatternSend("background"),
    [triggerPatternSend],
  );
  const sendSampleAndBackground = useCallback(
    () => triggerPatternSend("sample-and-background"),
    [triggerPatternSend],
  );

  const sendBatch = useCallback(
    async (binCount?: number | null): Promise<GlassureBatchSendResult> => {
      const client = clientRef.current;
      if (!client) {
        return { ok: false, error: "Glassure integration is not available." };
      }
      if (sendingBatchRef.current) {
        return {
          ok: false,
          error: "Batch transfer to Glassure is already in progress.",
        };
      }
      sendingBatchRef.current = true;
      latest.current.onError(null);
      setSendingBatch(true);
      try {
        const res = await client.sendBatch({
          fetchChunk: fetchBatchChunk,
          binCount,
          onProgress: (sent, total) => {
            if (mountedRef.current) {
              latest.current.onNotice(
                `Sending batch to Glassure (${sent}/${total})…`,
              );
            }
          },
        });
        if (mountedRef.current) {
          if (res.ok) {
            if (res.notice) latest.current.onNotice(res.notice);
          } else if (res.notice) {
            latest.current.onNotice(res.notice);
          } else if (res.error) {
            latest.current.onError(res.error);
          }
        }
        return res;
      } catch (err) {
        const error = err instanceof Error ? err.message : String(err);
        if (mountedRef.current) {
          latest.current.onError(error);
        }
        return { ok: false, error };
      } finally {
        sendingBatchRef.current = false;
        if (mountedRef.current) {
          setSendingBatch(false);
        }
      }
    },
    [fetchBatchChunk],
  );

  const syncEligible = canSendPatternToGlassure(
    state,
    hasPattern,
    pattern?.unit,
  );
  const syncSignature =
    autoSyncState && supportsAutoSync && ready && syncEligible && state
      ? computePatternSyncSignature(
          state,
          pattern,
          snapshot.settings.includeBackgroundInSync,
        )
      : null;

  const runLiveSync = useCallback(async () => {
    const client = clientRef.current;
    const signature = desiredSignatureRef.current;
    const epoch = syncEpochRef.current;
    if (
      !client ||
      !autoSyncRef.current ||
      !signature ||
      liveInFlightRef.current ||
      signature === lastSyncedSignatureRef.current
    ) {
      return;
    }
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    liveInFlightRef.current = true;
    try {
      const res = await client.sendPattern({
        fetchPatterns,
        action: "live",
      });
      if (
        !mountedRef.current ||
        !autoSyncRef.current ||
        epoch !== syncEpochRef.current
      ) {
        return;
      }
      if (res.disconnected) {
        setAutoSync(false);
        if (res.notice) latest.current.onNotice(res.notice);
        return;
      }
      const superseded = desiredSignatureRef.current !== signature;
      if (!res.ok) {
        const msg = res.error ?? "";
        const transient = /cancelled|busy/i.test(msg);
        if (!(superseded && transient) && msg) {
          liveErrorVisibleRef.current = true;
          latest.current.onError(msg);
        }
        return;
      }
      lastSyncedSignatureRef.current = signature;
      if (liveErrorVisibleRef.current) {
        liveErrorVisibleRef.current = false;
        latest.current.onError(null);
      }
    } catch (err) {
      if (
        mountedRef.current &&
        autoSyncRef.current &&
        epoch === syncEpochRef.current
      ) {
        const msg = err instanceof Error ? err.message : String(err);
        if (desiredSignatureRef.current === signature) {
          liveErrorVisibleRef.current = true;
          latest.current.onError(msg);
        }
      }
    } finally {
      liveInFlightRef.current = false;
      if (
        mountedRef.current &&
        autoSyncRef.current &&
        epoch === syncEpochRef.current &&
        desiredSignatureRef.current &&
        desiredSignatureRef.current !== signature &&
        desiredSignatureRef.current !== lastSyncedSignatureRef.current
      ) {
        if (debounceTimerRef.current) {
          clearTimeout(debounceTimerRef.current);
          debounceTimerRef.current = null;
        }
        void runLiveSync();
      }
    }
  }, [fetchPatterns, setAutoSync]);

  const toggleAutoSync = useCallback(() => {
    const client = clientRef.current;
    if (!client) return;
    if (autoSyncRef.current) {
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      desiredSignatureRef.current = null;
      syncEpochRef.current += 1;
      setAutoSync(false);
      latest.current.onNotice("Glassure auto-sync off.");
      return;
    }
    const openRes = client.prepareLiveTabOnUserClick();
    if (!openRes.ok) {
      if (openRes.error) latest.current.onError(openRes.error);
      return;
    }
    lastSyncedSignatureRef.current = null;
    desiredSignatureRef.current = null;
    liveErrorVisibleRef.current = false;
    latest.current.onError(null);
    latest.current.onNotice("Glassure auto-sync enabled.");
    setAutoSync(true);
  }, [setAutoSync]);

  useEffect(() => {
    desiredSignatureRef.current = syncSignature;
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    if (!syncSignature || syncSignature === lastSyncedSignatureRef.current) {
      return;
    }
    debounceTimerRef.current = setTimeout(() => {
      debounceTimerRef.current = null;
      void runLiveSync();
    }, 200);
    return () => {
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
    };
  }, [syncSignature, runLiveSync]);

  const updateSettings = useCallback((patch: Partial<GlassureSettings>) => {
    clientRef.current?.updateSettings(patch);
  }, []);
  const retryDiscovery = useCallback(
    async () => (await clientRef.current?.probeJupyterHealth()) ?? false,
    [],
  );

  return {
    available,
    transport: snapshot.transport,
    targetUrl: snapshot.targetUrl,
    liveCount: snapshot.liveCount,
    crossOriginReady: snapshot.crossOriginReady,
    discoveredUrl: snapshot.discoveredUrl,
    settings: snapshot.settings,
    updateSettings,
    retryDiscovery,
    sending,
    sendingBatch,
    autoSync: autoSyncState,
    supportsAutoSync,
    supportsBatch,
    toggleAutoSync,
    sendSample,
    sendBackground,
    sendSampleAndBackground,
    sendBatch,
  };
}
