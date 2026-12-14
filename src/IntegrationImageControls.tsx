import {
  appliedDark,
  BothLive,
  BufferedShot,
  UnpairedShot,
  PairedDetector,
  ReceiptAge,
} from "./LiveShotStatus";
import { LivePlaybackLink } from "./LivePlaybackLink";
import { forwardAction } from "./commandDispatch";
import type { CommandInvocation, CheckedInvocation } from "./commandContracts";
import { Input, Button, Select } from "./ui";
import { IntegrationImageSourceControl } from "./IntegrationImageSourceControl";
import { MiddleElidedInput, MiddleElidedText } from "./MiddleElidedInput";
import { useEffect, useId, useRef, useState } from "react";
import type { State } from "./types";
import type { IntegrationState } from "./integration";
import { IntegrationFileNavigator } from "./IntegrationFileNavigator";
import { IntegrationFrameNavigator } from "./IntegrationFrameNavigator";
import { LiveStreamDialog } from "./LiveStreamDialog";
import {
  liveDetectorLabel,
  unpairedTrains,
  isLiveStreamPath,
  liveStreamStatusLabel,
  streamForConfiguration,
} from "./liveStreamState";
import "./integrationFileControls.css";

/** File → source → frame, with the processor's committed folder as the authority. */
export function IntegrationImageControls({
  onOpenBatch,
  batchOpen,
  batchDocked,
  state,
  source,
  fileStep,
  setFileStep,
  frameStep,
  setFrameStep,
  action,
  showLiveStreamControls = false,
}: {
  onOpenBatch: () => void;
  batchOpen: boolean;
  batchDocked: boolean;
  state: State;
  source: IntegrationState;
  fileStep: number;
  setFileStep: (value: number) => void;
  frameStep: number;
  setFrameStep: (value: number) => void;
  action: import("./commandContracts").CommandAction;
  showLiveStreamControls?: boolean;
}) {
  const path = state.imagePath ?? "";
  const parent = path.slice(
    0,
    Math.max(0, path.lastIndexOf("/"), path.lastIndexOf("\\")),
  );
  const directory = source.imageDirectory || parent;
  const filename = state.imageName ?? "";
  const [fileDraft, setFileDraft] = useState(filename);
  const [infoOpen, setInfoOpen] = useState(false);
  const [streamOpen, setStreamOpen] = useState(false);
  const [frameError, setFrameError] = useState<string | null>(null);
  const [sourceNotice, setSourceNotice] = useState<string | null>(null);
  const isLiveImage = state.isLiveImage ?? isLiveStreamPath(path);
  const live = state.liveStream;
  const unpaired = live && isLiveImage ? unpairedTrains(live) : undefined;
  const liveActive = Boolean(live?.active || (live?.bufferCount ?? 0) > 0);
  const hasPreset = !liveActive && live?.presetSources != null;
  const waitingForPreset = live?.awaitingSources && live.checkingPreset;
  const missingSources = waitingForPreset
    ? Object.entries(live.presetSources ?? {}).filter(
        ([, key]) => !live.sourceShapes?.[key],
      )
    : [];
  const openStream = () => {
    if (waitingForPreset)
      send("live_stream_control", { operation: "review_sources" });
    setStreamOpen(true);
  };
  const binding = streamForConfiguration(live, state.configurationIndex);
  const configOwnsStream = Boolean(binding);
  const routedSources = Object.values(live?.configSources ?? {});
  const otherStream =
    live &&
    !configOwnsStream &&
    !live.awaitingSources &&
    (routedSources.length > 0 || live.primaryConfig != null);
  const camera = state.combination?.configurations.find(
    (c) => c.index === state.configurationIndex,
  );
  const selectedCamera = binding?.source;
  const displayed = selectedCamera
    ? live?.sourceViews?.[selectedCamera]
    : undefined;
  const waitingForCamera =
    configOwnsStream &&
    selectedCamera &&
    (camera?.liveSource !== selectedCamera ||
      live?.missingConfigs?.includes(state.configurationIndex));
  const playback =
    live?.playbackView ??
    (live?.playbackLinked != null && Object.keys(live.configSources).length > 1
      ? displayed
      : undefined);
  const liveBufferCount = configOwnsStream
    ? (playback?.count ?? live?.bufferCount ?? 0)
    : 0;
  const liveBufferIndex = playback?.index ?? live?.bufferIndex ?? 0;
  const effectiveFrame = isLiveImage ? liveBufferIndex : source.frame;
  const effectiveFrames = isLiveImage ? liveBufferCount : source.frames;
  const background =
    !isLiveImage && configOwnsStream && (!live?.connected || live.paused);
  const liveStatusLabel =
    background && live?.status === "live"
      ? "Buffering"
      : liveStreamStatusLabel(
          background && live ? { ...live, paused: false } : live,
        );
  const id = useId();
  const statusId = `${id}-status`;
  const previous = useRef({
    path,
    source: state.selectedImageSource,
    frame: source.frame,
    configuration: state.configurationContext ?? state.configurationIndex,
  });
  useEffect(() => setFileDraft(filename), [filename, path]);
  useEffect(() => {
    const before = previous.current;
    const configuration =
      state.configurationContext ?? state.configurationIndex;
    if (
      before.path === path &&
      before.configuration === configuration &&
      before.source !== state.selectedImageSource &&
      before.frame > source.frames
    ) {
      setSourceNotice(
        `Frame ${before.frame} → ${source.frame} · source has ${source.frames} ${source.frames === 1 ? "image" : "frames"}`,
      );
    } else if (before.path !== path || before.configuration !== configuration)
      setSourceNotice(null);
    previous.current = {
      path,
      source: state.selectedImageSource,
      frame: source.frame,
      configuration,
    };
  }, [
    path,
    state.selectedImageSource,
    state.configurationContext,
    state.configurationIndex,
    source.frame,
    source.frames,
  ]);
  const send: import("./commandContracts").CommandAction = <
    A extends CommandInvocation,
  >(
    ...call: CheckedInvocation<A>
  ) => {
    setSourceNotice(null);
    forwardAction<A>(action, call);
  };
  const loadFilename = () => {
    if (fileDraft.trim())
      send("open_image", { path: fileDraft.trim(), directory });
  };
  const showDirectory =
    !isLiveImage && (source.autoProcess || !path || directory !== parent);
  const location = showDirectory ? directory : path;
  const locationLabel = isLiveImage
    ? "Stream:"
    : source.autoProcess
      ? "Watching:"
      : showDirectory
        ? "Folder:"
        : null;
  const shape = state.shape;
  const message = frameError || source.autoProcessError || sourceNotice;
  return (
    <div className="integration-file-controls integration-files-aligned integration-image-files-aligned">
      <IntegrationFileNavigator
        kind="image"
        step={fileStep}
        onStepChange={setFileStep}
        canNavigate={state.hasImage && !isLiveImage}
        order={source.fileIteration}
        onOrderChange={(mode) => send("integration_navigation", { mode })}
        onLoad={() => {
          if (fileDraft.trim() && fileDraft !== filename) loadFilename();
          else
            send("open_image", {
              directory,
              multiple: true,
              batch_mode: source.imageBatchMode ?? "integrate",
            });
        }}
        onNavigate={(direction) =>
          send("next_image", { direction, step: fileStep, files_only: true })
        }
        filenameControl={
          <MiddleElidedInput
            className="integration-file-path"
            aria-label="Image filename"
            value={fileDraft}
            onChange={(event) => setFileDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                loadFilename();
              }
              if (event.key === "Escape") {
                event.preventDefault();
                setFileDraft(filename);
              }
            }}
            title={fileDraft === filename ? path || filename : fileDraft}
            aria-description="Enter a filename, then press Enter or Load image"
            placeholder="Image filename"
            spellCheck={false}
          />
        }
        folderControl={
          <div className="integration-file-row-actions">
            <Button
              aria-label="Choose image folder"
              title={`Image folder: ${directory || "Choose a folder"}`}
              onClick={() => send("integration_image_directory")}
            >
              Folder…
            </Button>
            {(showLiveStreamControls || liveActive || hasPreset) && (
              <Button
                type="button"
                aria-label="Live ZeroMQ stream…"
                aria-pressed={Boolean(live?.connected || streamOpen)}
                title={
                  live?.connected
                    ? `Live stream (${liveStatusLabel}): ${live.endpoint}`
                    : "Connect to a live ZeroMQ detector stream"
                }
                onClick={openStream}
              >
                {live?.connected && (
                  <span
                    className={`live-stream-dot live-stream-dot-${unpaired || (live.paused && !background) ? "paused" : live.status}`}
                    aria-hidden="true"
                  />
                )}
                Stream…
              </Button>
            )}
          </div>
        }
      />
      {(!isLiveImage || liveBufferCount > 0) && (
        <IntegrationImageSourceControl
          state={state}
          onChange={(dataset) =>
            isLiveImage
              ? send("live_stream_control", {
                  operation: "select_source",
                  source: dataset || null,
                })
              : send("select_image_source", { dataset })
          }
        />
      )}
      {state.hasImage && effectiveFrames > 1 && (
        <IntegrationFrameNavigator
          frame={effectiveFrame}
          frames={effectiveFrames}
          step={frameStep}
          onStepChange={setFrameStep}
          onSelect={(frame) =>
            isLiveImage
              ? send("live_stream_control", {
                  operation: "select_frame",
                  frame,
                })
              : send("integration_navigation", { frame })
          }
          onNavigate={(direction) =>
            isLiveImage
              ? send("live_stream_control", {
                  operation: "step_frame",
                  direction,
                  step: frameStep,
                })
              : send("integration_navigation", { direction, step: frameStep })
          }
          onValidationChange={setFrameError}
          validationId={statusId}
        />
      )}
      <div
        className="integration-image-status"
        aria-label="Image location"
        id={statusId}
      >
        <div
          className="integration-image-location-line"
          aria-label={source.autoProcess ? "Watched folder" : "Image path"}
        >
          {locationLabel && <span>{locationLabel}</span>}
          {location ? (
            <MiddleElidedText value={location} />
          ) : (
            <span>Load an image or choose a folder</span>
          )}
        </div>
        {shape && (
          <span className="integration-image-dimensions">
            {shape[1]} × {shape[0]} px
            {effectiveFrames === 1 ? " · Single image" : ""}
          </span>
        )}
        {message && (
          <span
            className={
              frameError || source.autoProcessError
                ? "ui-field-error"
                : "integration-source-notice"
            }
            role={frameError || source.autoProcessError ? "alert" : "status"}
          >
            {message}
          </span>
        )}
      </div>
      {hasPreset && live && (
        <div
          className="live-stream-strip"
          role="group"
          aria-label="Saved stream"
        >
          <div className="live-stream-strip-top">
            <span className="live-stream-badge">Saved stream · Offline</span>
            <div className="live-stream-reconnect">
              {Object.keys(live.presetSources ?? {}).length > 0 && (
                <Button
                  type="button"
                  title="Receive shots in the background and keep the current images"
                  onClick={() =>
                    send("live_stream_control", { operation: "buffer_preset" })
                  }
                >
                  Buffer only
                </Button>
              )}
              <Button
                type="button"
                title="Check saved detector sources and follow incoming shots"
                onClick={() =>
                  send("live_stream_control", { operation: "reconnect_preset" })
                }
              >
                Reconnect
              </Button>
            </div>
          </div>
          <span className="live-stream-address">{live.endpoint}</span>
        </div>
      )}
      {liveActive && live && otherStream && (
        <div
          className="live-stream-strip"
          aria-label="Live ZeroMQ stream status"
        >
          <span
            className="live-stream-badge"
            title={
              routedSources.join(", ") || live.selectedSource || live.endpoint
            }
          >
            <span
              className={"live-stream-dot live-stream-dot-" + live.status}
              aria-hidden="true"
            />
            {routedSources.length
              ? routedSources.map(liveDetectorLabel).join(", ")
              : liveDetectorLabel(
                  live.selectedSource ?? live.sources?.[0] ?? "Stream",
                )}
            {" · "}
            {liveStreamStatusLabel(live)} in background
          </span>
          {live.error && (
            <span className="ui-field-error" role="alert">
              {live.error}
            </span>
          )}
        </div>
      )}
      {liveActive && live && !otherStream && (
        <div
          className="live-stream-strip"
          aria-label="Live ZeroMQ stream status"
        >
          <div className="live-stream-strip-top">
            <span className="live-stream-badge">
              <span
                className={`live-stream-dot live-stream-dot-${live.paused && !background ? "paused" : live.status}`}
                aria-hidden="true"
              />
              {waitingForPreset
                ? "Checking saved sources"
                : live.awaitingSources
                  ? "Discovering"
                  : liveStatusLabel}
            </span>
            <span className="live-stream-metrics">
              {!live.awaitingSources && !unpaired && (
                <span>
                  {!configOwnsStream
                    ? "No source assigned"
                    : background
                      ? "Saved image"
                      : isLiveImage &&
                          displayed?.evicted &&
                          displayed.trainId != null
                        ? "Train " + displayed.trainId + " · outside buffer"
                        : waitingForCamera
                          ? "Waiting for source"
                          : camera?.liveTrainId != null
                            ? `Train ${camera.liveTrainId}`
                            : live.trainId !== null
                              ? `Train ${live.trainId}`
                              : live.seq > 0
                                ? `Seq #${live.seq}`
                                : "Waiting…"}
                </span>
              )}
              {background && <BufferedShot view={displayed} />}
              {isLiveImage && !!displayed?.receivedMs && (
                <ReceiptAge receivedMs={displayed.receivedMs} />
              )}
              {isLiveImage &&
                selectedCamera &&
                (/VAREX/i.test(selectedCamera) ||
                  live.appliedDarks?.[state.configurationIndex] !== "off") && (
                  <span>
                    {appliedDark(
                      live,
                      state.configurationIndex,
                      Boolean(
                        source.imageBackground.enabled &&
                        source.imageBackground.filename,
                      ),
                    )}
                  </span>
                )}
              {isLiveImage && configOwnsStream && (
                <PairedDetector live={live} index={state.configurationIndex} />
              )}
              <UnpairedShot ids={unpaired} />
              {!unpaired &&
                !live.paused &&
                Boolean(live.playbackView?.waitingFor.length) && (
                  <span title={live.playbackView?.waitingFor.join(", ")}>
                    {live.playbackView?.index
                      ? "Waiting for next pair"
                      : "Waiting for matching shot"}
                  </span>
                )}
              {live.connected && !live.paused && live.rateHz >= 0.05 && (
                <span>{live.rateHz.toFixed(1)} Hz</span>
              )}
              <span>
                Buffer {live.bufferCount}/{live.maxFrames} ·{" "}
                {live.bufferMb.toFixed(1)} MB
              </span>
            </span>
          </div>
          <div className="live-stream-strip-actions">
            <span className="live-stream-strip-endpoint" title={live.endpoint}>
              {(live.endpoints?.length ?? 0) > 1
                ? `${live.endpoints![0]} +${live.endpoints!.length - 1}`
                : live.endpoint}
            </span>
            {isLiveImage &&
              configOwnsStream &&
              (() => {
                const activeDark =
                  live.configDarks?.[String(state.configurationIndex)] ?? null;
                return activeDark ? (
                  <Button
                    type="button"
                    disabled={Boolean(displayed?.evicted)}
                    aria-pressed={activeDark.enabled}
                    title={
                      activeDark.enabled
                        ? `Live dark enabled (${activeDark.label}) — click to disable`
                        : `Enable loaded live dark (${activeDark.label})`
                    }
                    onClick={() =>
                      send("live_stream_control", {
                        operation: "set_live_dark",
                        configuration_index: state.configurationIndex,
                        enabled: !activeDark.enabled,
                      })
                    }
                  >
                    Live dark
                  </Button>
                ) : null;
              })()}
            {isLiveImage && configOwnsStream && (
              <Button
                type="button"
                disabled={live.bufferCount === 0 || displayed?.evicted}
                title="Average up to 10 frames ending with the displayed frame and subtract from live images. Use beam-off frames only."
                onClick={() =>
                  send("live_stream_control", {
                    operation: "capture_live_dark",
                    configuration_index: state.configurationIndex,
                    frames: 10,
                  })
                }
              >
                Capture dark
              </Button>
            )}
            {live.connected && !configOwnsStream && (
              <Button type="button" onClick={openStream}>
                Choose sources
              </Button>
            )}
            {configOwnsStream && (
              <BothLive
                live={live}
                onResume={() =>
                  send("live_stream_control", { operation: "resume" })
                }
              />
            )}
            {configOwnsStream &&
              (live.connected || (background && !!displayed?.count)) && (
                <Button
                  type="button"
                  title={
                    !live.connected
                      ? "Show the latest buffered frame without reconnecting"
                      : live.paused
                        ? "Show the latest buffered train and follow new arrivals"
                        : "Freeze this image while new trains continue buffering"
                  }
                  onClick={() =>
                    send("live_stream_control", {
                      operation: background || live.paused ? "resume" : "pause",
                      configuration_index: state.configurationIndex,
                    })
                  }
                >
                  {!live.connected
                    ? "View buffered"
                    : background
                      ? "Live"
                      : live.paused
                        ? "Play"
                        : "Pause"}
                </Button>
              )}
            {configOwnsStream && isLiveImage && (
              <LivePlaybackLink
                live={live}
                onChange={(enabled) =>
                  send("live_stream_control", {
                    operation: "set_playback_linked",
                    enabled,
                    configuration_index: state.configurationIndex,
                  })
                }
              />
            )}
            {!live.awaitingSources && (
              <Button
                type="button"
                disabled={live.bufferCount === 0}
                title="Clear buffered live frames"
                onClick={() =>
                  send("live_stream_control", { operation: "clear_buffer" })
                }
              >
                Clear
              </Button>
            )}
            {live.connected ? (
              <Button
                type="button"
                title="Disconnect socket (keep buffered frames)"
                onClick={() =>
                  send("live_stream_disconnect", { clear_buffer: false })
                }
              >
                Stop
              </Button>
            ) : (
              <Button
                type="button"
                title="Discard buffered live frames and close strip"
                onClick={() =>
                  send("live_stream_disconnect", { clear_buffer: true })
                }
              >
                Close
              </Button>
            )}
          </div>
          {missingSources.length > 0 && (
            <span
              role="status"
              title={missingSources.map(([, key]) => key).join("\n")}
              className="live-stream-note live-stream-address"
            >
              Waiting for{" "}
              {missingSources
                .map(
                  ([i]) =>
                    state.configurationLabels?.[Number(i)] ||
                    "Configuration " + (Number(i) + 1),
                )
                .join(", ")}
            </span>
          )}
          {live.error && (
            <span className="ui-field-error" role="alert">
              {live.error}
            </span>
          )}
        </div>
      )}
      <div className="integration-file-options integration-image-options">
        <div className="integration-file-actions">
          <Button
            type="button"
            aria-expanded={infoOpen}
            aria-controls={`${id}-info`}
            onClick={() => setInfoOpen((open) => !open)}
          >
            File Info
          </Button>
          <Button
            type="button"
            aria-label="Batch view…"
            aria-pressed={batchOpen}
            title={
              batchDocked
                ? "Hide docked Batch view"
                : batchOpen
                  ? "Show open Batch window"
                  : "Open Batch view"
            }
            onClick={onOpenBatch}
          >
            Batch…
          </Button>
        </div>
        <label className="integration-image-batch-modes">
          <span>Batch mode</span>
          <Select
            aria-label="Batch mode"
            value={source.imageBatchMode ?? "integrate"}
            onChange={(event) =>
              send("image_batch_mode", {
                mode: event.target
                  .value as import("./commandPayloads").ImageBatchMode,
              })
            }
            title="Action when loading multiple images"
          >
            {(["integrate", "add", "average", "save"] as const).map((mode) => (
              <option key={mode} value={mode}>
                {mode[0].toUpperCase() + mode.slice(1)}
              </option>
            ))}
          </Select>
        </label>
        <label className="check-row integration-autoprocess">
          <Input
            type="checkbox"
            checked={source.autoProcess}
            onChange={(event) =>
              send("integration_autoprocess", { enabled: event.target.checked })
            }
          />
          Autoprocess
        </label>
      </div>
      <div
        className="integration-image-info"
        hidden={!infoOpen}
        id={`${id}-info`}
      >
        <dl>
          <dt>Loaded image</dt>
          <dd>{path || "No file loaded"}</dd>
          {state.selectedImageSource && (
            <>
              <dt>Image source</dt>
              <dd>{state.selectedImageSource}</dd>
            </>
          )}
          <dt>{source.autoProcess ? "Watched folder" : "Input folder"}</dt>
          <dd>{directory || "No folder selected"}</dd>
        </dl>
        <pre>{source.fileInfo}</pre>
      </div>
      <LiveStreamDialog
        open={streamOpen}
        onClose={() => setStreamOpen(false)}
        state={state}
        send={send}
      />
    </div>
  );
}
