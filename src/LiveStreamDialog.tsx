import { Plus, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { CommandAction } from "./commandContracts";
import {
  parseLiveStreamEndpoints,
  validateLiveStreamEndpoints,
} from "./liveStreamState";
import type { State } from "./types";
import { Button, Dialog, DialogHeader, Input, Portal, Select } from "./ui";
import "./liveStream.css";

const RECENT_ENDPOINTS_KEY = "dioptas.liveStream.recentEndpoints";
const MAX_RECENT_ENDPOINTS = 8;

function loadRecentEndpoints(): string[] {
  try {
    const raw = window.localStorage.getItem(RECENT_ENDPOINTS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
      .slice(0, MAX_RECENT_ENDPOINTS);
  } catch {
    return [];
  }
}

function saveRecentEndpoint(endpoint: string): string[] {
  const clean = endpoint.trim();
  if (!clean) return loadRecentEndpoints();
  const next = [
    clean,
    ...loadRecentEndpoints().filter((item) => item !== clean),
  ].slice(0, MAX_RECENT_ENDPOINTS);
  try {
    window.localStorage.setItem(RECENT_ENDPOINTS_KEY, JSON.stringify(next));
  } catch {
    /* Ignore storage errors in restricted environments. */
  }
  return next;
}

export function LiveStreamDialog({
  open,
  onClose,
  state,
  send,
}: {
  open: boolean;
  onClose: () => void;
  state: State;
  send: CommandAction;
}) {
  const headingId = useId();
  const live = state.liveStream;
  const [recentEndpoints, setRecentEndpoints] = useState<string[]>(() =>
    loadRecentEndpoints(),
  );
  const [protocol, setProtocol] = useState("karabo_bridge");
  const [endpoint, setEndpoint] = useState("tcp://localhost:4545");
  const [extraEndpoints, setExtraEndpoints] = useState<string[]>([]);
  const [socketType, setSocketType] = useState("REQ");
  const [topic, setTopic] = useState("");
  const [pulseMode, setPulseMode] = useState("first");
  const [maxFrames, setMaxFrames] = useState("50");
  const [maxMemoryMb, setMaxMemoryMb] = useState("512");
  const [selectedSource, setSelectedSource] = useState("");
  const [configSources, setConfigSources] = useState<Record<string, string>>(
    {},
  );
  const [validationError, setValidationError] = useState<string | null>(null);
  const liveRef = useRef(live);
  liveRef.current = live;

  useEffect(() => {
    if (!open) return;
    const current = liveRef.current;
    setValidationError(null);
    const recents = loadRecentEndpoints();
    setRecentEndpoints(recents);
    setProtocol(current?.protocol || "karabo_bridge");
    const parsedEps = current?.endpoints?.length
      ? current.endpoints
      : parseLiveStreamEndpoints(current?.endpoint || recents[0] || "");
    setEndpoint(parsedEps[0] || "tcp://localhost:4545");
    setExtraEndpoints(parsedEps.slice(1, 8));
    setSocketType(
      current?.protocol === "metro" ? "SUB" : current?.socketType || "REQ",
    );
    setTopic(current?.topic || "");
    setPulseMode(current?.pulseMode || "first");
    setMaxFrames(String(current?.maxFrames || 50));
    setMaxMemoryMb(String(current?.maxMemoryMb || 512));
    setSelectedSource(current?.selectedSource || "");
    setConfigSources(
      current?.configSources ? { ...current.configSources } : {},
    );
  }, [open]);

  const configSourcesKey = JSON.stringify(live?.configSources ?? {});

  useEffect(() => {
    if (!open) return;
    setSelectedSource(liveRef.current?.selectedSource || "");
  }, [open, live?.selectedSource]);

  useEffect(() => {
    if (!open) return;
    const next = liveRef.current?.configSources;
    setConfigSources(next ? { ...next } : {});
  }, [open, configSourcesKey]);

  const configurations =
    state.configurationSummaries ??
    (state.configurationLabels ?? []).map((label, index) => ({ index, label }));
  const sources = live?.sources ?? [];
  const errorText = validationError || live?.error || null;

  const submitConnect = () => {
    const combinedEndpoints = parseLiveStreamEndpoints(
      [endpoint, ...extraEndpoints].join("\n"),
    );
    const endpointError = validateLiveStreamEndpoints(combinedEndpoints);
    if (endpointError) {
      setValidationError(endpointError);
      return;
    }
    const parsedFrames = Math.round(Number(maxFrames));
    if (
      !Number.isFinite(parsedFrames) ||
      parsedFrames < 1 ||
      parsedFrames > 500
    ) {
      setValidationError("Max trains must be between 1 and 500.");
      return;
    }
    const parsedMem = Math.round(Number(maxMemoryMb));
    if (!Number.isFinite(parsedMem) || parsedMem < 32 || parsedMem > 4096) {
      setValidationError("Memory cap must be between 32 and 4096 MB.");
      return;
    }
    const cleanEndpoint = combinedEndpoints.join(", ");
    const prevEndpoints = live?.endpoints?.length
      ? live.endpoints
      : parseLiveStreamEndpoints(live?.endpoint || "");
    const sameEndpoint =
      combinedEndpoints.length === prevEndpoints.length &&
      combinedEndpoints.every((ep, idx) => ep === prevEndpoints[idx]);
    const isActiveOrBuffered = Boolean(
      live?.connected || (live?.bufferCount ?? 0) > 0,
    );
    const activeSelected = isActiveOrBuffered
      ? (live?.selectedSource ?? "")
      : selectedSource;
    const activeConfigMap = isActiveOrBuffered
      ? (live?.configSources ?? {})
      : configSources;
    setRecentEndpoints(saveRecentEndpoint(cleanEndpoint));
    const filteredConfigs: Record<string, string> = {};
    if (sameEndpoint || !live?.endpoint) {
      for (const [key, val] of Object.entries(activeConfigMap)) {
        if (val) filteredConfigs[key] = val;
      }
    }
    const effectiveSocketType = protocol === "metro" ? "SUB" : socketType;
    setValidationError(null);
    send("live_stream_connect", {
      endpoint: cleanEndpoint,
      protocol,
      socket_type: effectiveSocketType,
      topic: effectiveSocketType === "SUB" ? topic : "",
      pulse_mode: pulseMode,
      max_frames: parsedFrames,
      max_memory_mb: parsedMem,
      ...((sameEndpoint || !live?.endpoint) && activeSelected
        ? { selected_source: activeSelected }
        : {}),
      ...(Object.keys(filteredConfigs).length
        ? { config_sources: filteredConfigs }
        : {}),
    });
    onClose();
  };

  return (
    <Portal>
      <Dialog
        open={open}
        onDismiss={onClose}
        className="live-stream-dialog"
        aria-labelledby={headingId}
      >
        <DialogHeader
          headingId={headingId}
          title="Live ZeroMQ Stream"
          onClose={onClose}
        />
        <form
          className="live-stream-form"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            submitConnect();
          }}
        >
          <label className="live-stream-field">
            <span>Protocol</span>
            <Select
              aria-label="Stream protocol"
              value={protocol}
              onChange={(event) => {
                const next = event.target.value;
                setProtocol(next);
                setValidationError(null);
              }}
            >
              <option value="karabo_bridge">Karabo Bridge (ZMQ)</option>
              <option value="metro">Metro (metropc ZMQ)</option>
            </Select>
          </label>

          <div className="live-stream-field">
            <span>{extraEndpoints.length > 0 ? "Endpoints" : "Endpoint"}</span>
            <div className="live-stream-endpoint-row">
              <Input
                aria-label="ZeroMQ endpoint"
                value={endpoint}
                onChange={(event) => {
                  setEndpoint(event.target.value);
                  setValidationError(null);
                }}
                placeholder="tcp://host:4545"
                spellCheck={false}
                autoFocus
              />
              {recentEndpoints.length > 0 && (
                <Select
                  aria-label="Recent stream endpoints"
                  value=""
                  onChange={(event) => {
                    if (event.target.value) {
                      const chosen = parseLiveStreamEndpoints(
                        event.target.value,
                      );
                      setEndpoint(chosen[0] || event.target.value);
                      setExtraEndpoints(chosen.slice(1, 8));
                      setValidationError(null);
                    }
                  }}
                  title="Pick a recent ZeroMQ endpoint"
                >
                  <option value="">Recent…</option>
                  {recentEndpoints.map((item) => (
                    <option key={item} value={item}>
                      {item}
                    </option>
                  ))}
                </Select>
              )}
            </div>
            {extraEndpoints.map((extra, idx) => (
              <div key={idx} className="live-stream-endpoint-row">
                <Input
                  aria-label={`Additional ZeroMQ endpoint ${idx + 2}`}
                  value={extra}
                  onChange={(event) => {
                    const nextVal = event.target.value;
                    setExtraEndpoints((prev) =>
                      prev.map((item, i) => (i === idx ? nextVal : item)),
                    );
                    setValidationError(null);
                  }}
                  placeholder={`tcp://host:${4546 + idx}`}
                  spellCheck={false}
                />
                <Button
                  type="button"
                  aria-label={`Remove endpoint ${idx + 2}`}
                  title="Remove endpoint"
                  onClick={() => {
                    setExtraEndpoints((prev) =>
                      prev.filter((_, i) => i !== idx),
                    );
                    setValidationError(null);
                  }}
                >
                  <X size={14} aria-hidden="true" />
                </Button>
              </div>
            ))}
            {1 + extraEndpoints.length < 8 && (
              <div>
                <Button
                  type="button"
                  className="live-stream-add-endpoint"
                  onClick={() => {
                    setExtraEndpoints((prev) => [...prev, ""]);
                    setValidationError(null);
                  }}
                >
                  <Plus size={13} aria-hidden="true" />
                  Add endpoint
                </Button>
              </div>
            )}
          </div>

          <div className="live-stream-grid-2">
            <label className="live-stream-field">
              <span>Socket type</span>
              <Select
                aria-label="ZeroMQ socket type"
                value={protocol === "metro" ? "SUB" : socketType}
                disabled={protocol === "metro"}
                onChange={(event) => setSocketType(event.target.value)}
              >
                <option value="REQ">REQ (Karabo Bridge default)</option>
                <option value="SUB">
                  {protocol === "metro"
                    ? "SUB (Metro XPUB/SUB)"
                    : "SUB (PUB/SUB)"}
                </option>
                <option value="PULL">PULL (PUSH/PULL)</option>
              </Select>
            </label>

            <label className="live-stream-field">
              <span>Multi-pulse reduction</span>
              <Select
                aria-label="Pulse reduction"
                value={pulseMode}
                onChange={(event) => setPulseMode(event.target.value)}
              >
                <option value="first">First pulse</option>
                <option value="mean">Mean over pulses</option>
                <option value="sum">Sum over pulses</option>
              </Select>
            </label>
          </div>

          {(socketType === "SUB" || protocol === "metro") && (
            <label className="live-stream-field">
              <span>
                {protocol === "metro"
                  ? "View prefix filter (optional)"
                  : "Subscription topic prefix"}
              </span>
              <Input
                aria-label="Subscription topic prefix"
                value={topic}
                onChange={(event) => setTopic(event.target.value)}
                placeholder={
                  protocol === "metro"
                    ? "e.g. VAREX/shot/ (blank = all 2D image views)"
                    : "Leave empty for all topics"
                }
                spellCheck={false}
              />
            </label>
          )}

          <div className="live-stream-grid-2">
            <label className="live-stream-field">
              <span>Ring buffer max trains</span>
              <Input
                aria-label="Ring buffer max trains"
                type="number"
                min={1}
                max={500}
                value={maxFrames}
                onChange={(event) => {
                  setMaxFrames(event.target.value);
                  setValidationError(null);
                }}
              />
            </label>

            <label className="live-stream-field">
              <span>Ring buffer memory cap (MB)</span>
              <Input
                aria-label="Ring buffer memory cap MB"
                type="number"
                min={32}
                max={4096}
                value={maxMemoryMb}
                onChange={(event) => {
                  setMaxMemoryMb(event.target.value);
                  setValidationError(null);
                }}
              />
            </label>
          </div>

          {sources.length > 0 &&
            (() => {
              const isActiveOrBuffered = Boolean(
                live?.connected || (live?.bufferCount ?? 0) > 0,
              );
              const displayedSelectedSource = isActiveOrBuffered
                ? (live?.selectedSource ?? "")
                : selectedSource;
              return (
                <label className="live-stream-field">
                  <span>Active stream source</span>
                  <Select
                    aria-label="Active stream source"
                    value={displayedSelectedSource}
                    onChange={(event) => {
                      const next = event.target.value;
                      setSelectedSource(next);
                      if (isActiveOrBuffered) {
                        send("live_stream_control", {
                          operation: "select_source",
                          source: next || null,
                        });
                      }
                    }}
                  >
                    <option value="">Auto (first available)</option>
                    {sources.map((src) => (
                      <option key={src} value={src}>
                        {src}
                      </option>
                    ))}
                  </Select>
                </label>
              );
            })()}

          {configurations.length > 1 &&
            sources.length > 0 &&
            (() => {
              const isActiveOrBuffered = Boolean(
                live?.connected || (live?.bufferCount ?? 0) > 0,
              );
              const effectiveConfigSources = isActiveOrBuffered
                ? (live?.configSources ?? {})
                : configSources;
              const hasExplicitMapping = Object.values(
                effectiveConfigSources,
              ).some(Boolean);
              const primaryCfg =
                live && "primaryConfig" in live
                  ? live.primaryConfig
                  : state.configurationIndex;
              return (
                <div className="live-stream-config-map">
                  <span className="live-stream-config-map-title">
                    Configuration source mapping
                  </span>
                  {state.combination?.configurations.map((camera) => {
                    const source =
                      effectiveConfigSources[String(camera.index)] ??
                      (!hasExplicitMapping && camera.index === primaryCfg
                        ? live?.selectedSource
                        : null);
                    if (!source || !isActiveOrBuffered) return null;
                    const delta =
                      camera.liveArrivalMs && live?.receivedMs
                        ? camera.liveArrivalMs - live.receivedMs
                        : null;
                    const status =
                      camera.liveSource !== source ||
                      live?.missingConfigs?.includes(camera.index)
                        ? "Waiting for source"
                        : camera.liveTrainId == null
                          ? "No train ID"
                          : `Train ${camera.liveTrainId}${delta == null ? "" : ` · ${delta > 0 ? "+" : ""}${delta} ms`}`;
                    return (
                      <span
                        key={camera.index}
                        className="live-stream-note"
                        title={source}
                      >
                        {state.configurationLabels?.[camera.index] ??
                          `Configuration ${camera.index + 1}`}{" "}
                        · {status}
                      </span>
                    );
                  })}
                  {configurations.map((cfg) => (
                    <label key={cfg.index} className="live-stream-config-row">
                      <span
                        className="live-stream-config-label"
                        title={cfg.label}
                      >
                        {cfg.label}
                      </span>
                      <Select
                        aria-label={`Stream source for ${cfg.label}`}
                        value={effectiveConfigSources[String(cfg.index)] ?? ""}
                        onChange={(event) => {
                          const value = event.target.value;
                          const pinPrimary =
                            !hasExplicitMapping &&
                            Boolean(value) &&
                            primaryCfg != null &&
                            cfg.index !== primaryCfg;
                          const primaryFallback =
                            live?.selectedSource || sources[0] || "";
                          setConfigSources((prev) => ({
                            ...prev,
                            ...(pinPrimary && primaryFallback
                              ? { [String(primaryCfg)]: primaryFallback }
                              : {}),
                            [String(cfg.index)]: value,
                          }));
                          if (isActiveOrBuffered) {
                            if (pinPrimary && primaryFallback) {
                              send("live_stream_control", {
                                operation: "set_config_source",
                                configuration_index: primaryCfg,
                                source: primaryFallback,
                              });
                            }
                            send("live_stream_control", {
                              operation: "set_config_source",
                              configuration_index: cfg.index,
                              source: value || null,
                            });
                          }
                        }}
                      >
                        <option value="">
                          {!hasExplicitMapping && cfg.index === primaryCfg
                            ? "Active stream source"
                            : "None (keep file / EuXFEL)"}
                        </option>
                        {sources.map((src) => (
                          <option key={src} value={src}>
                            {src}
                          </option>
                        ))}
                      </Select>
                    </label>
                  ))}
                  <p className="live-stream-note">
                    Mapped configurations receive live ZMQ updates; unmapped
                    configurations keep their file or EuXFEL run.
                  </p>
                </div>
              );
            })()}

          {live?.connected && configurations.length > 1 && (
            <p className="live-stream-note">
              Arrival times are relative to the displayed buffer train. Varex
              accepts offsets up to ±2 train IDs. Other detectors require an
              exact match.
            </p>
          )}
          {protocol === "metro" && (
            <p className="live-stream-note">
              Metro subscribes to <code>index</code> over XPUB/SUB, discovers 2D
              image views automatically, and coalesces multi-detector views
              sharing a <code>train_id</code>.
            </p>
          )}

          {errorText && (
            <span className="ui-field-error" role="alert">
              {errorText}
            </span>
          )}

          <div className="live-stream-dialog-actions">
            {live?.connected ? (
              <>
                <Button
                  type="button"
                  onClick={() => {
                    send("live_stream_disconnect", { clear_buffer: false });
                    onClose();
                  }}
                >
                  Disconnect (keep buffer)
                </Button>
                <Button
                  type="button"
                  onClick={() => {
                    send("live_stream_disconnect", { clear_buffer: true });
                    onClose();
                  }}
                >
                  Disconnect & Clear
                </Button>
              </>
            ) : (
              <Button type="button" onClick={onClose}>
                Cancel
              </Button>
            )}
            <Button type="submit" variant="primary">
              {live?.connected ? "Reconnect" : "Connect"}
            </Button>
          </div>
        </form>
      </Dialog>
    </Portal>
  );
}
