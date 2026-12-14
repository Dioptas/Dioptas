import assert from "node:assert/strict";
import { test } from "node:test";
import {
  CommandCoordinator,
  commandPolicy,
} from "../src/commandCoordinator.ts";
import { handleCommandResponse } from "../src/commandResponse.ts";
import {
  liveDetectorLabel,
  unpairedTrains,
  isLiveStreamPath,
  liveStreamStatusLabel,
  validateLiveStreamEndpoint,
  parseLiveStreamEndpoints,
  validateLiveStreamEndpoints,
} from "../src/liveStreamState.ts";
import {
  initialResponseSnapshot,
  reduceResponseSnapshot,
} from "../src/responseSnapshot.ts";
import { submitWorkspaceCommand } from "../src/workspaceCommands.ts";

test("live detector labels retain the detector number and model across modes", () => {
  assert.equal(
    liveDetectorLabel("HED_EXP_VAREX/CAM/1:daqOutput::image.data"),
    "Varex 1",
  );
  assert.equal(
    liveDetectorLabel("HED_IA1_JF500K1/DET/JNGFR01:daqOutput::data.adc"),
    "Jungfrau JF500K1",
  );
  assert.equal(
    liveDetectorLabel("HED_IA1_JF4M/DET/JNGFR01:daqOutput"),
    "Jungfrau JF4M",
  );
  assert.equal(
    liveDetectorLabel("HED/DET/JNGFR02:daqOutput"),
    "Jungfrau JNGFR02",
  );
  assert.equal(liveDetectorLabel("other/DET/2:raw"), "other/DET/2:raw");
});

const gate = () => {
  let release;
  const promise = new Promise((resolve) => {
    release = resolve;
  });
  return { promise, release };
};

const sampleLiveState = (overrides = {}) => ({
  active: true,
  connected: true,
  status: "live",
  paused: false,
  endpoint: "tcp://localhost:4545",
  protocol: "karabo_bridge",
  socketType: "REQ",
  topic: "",
  pulseMode: "first",
  maxFrames: 50,
  maxMemoryMb: 512,
  bufferCount: 1,
  bufferIndex: 1,
  bufferMb: 0.1,
  seq: 1,
  trainId: 1001,
  receivedMs: 1,
  rateHz: 1.0,
  receivedCount: 1,
  droppedCount: 0,
  sources: ["DET/CAL::image"],
  selectedSource: "DET/CAL::image",
  configSources: {},
  error: null,
  ...overrides,
});

test("reduceResponseSnapshot deduplicates unchanged liveStream polls and preserves rasters when updated", () => {
  const image = {
    data: new ArrayBuffer(16),
    width: 2,
    height: 2,
    limits: [0, 10],
  };
  const pattern = { x: [1, 2], y: [3, 4], unit: "2th_deg" };
  const initialLive = sampleLiveState();
  const previous = {
    ...initialResponseSnapshot(),
    state: {
      revision: 1,
      hasImage: true,
      liveStream: initialLive,
      calibration: { canUndo: false, canRedo: false, transformations: [] },
      geometry: { wavelength: 4e-11 },
      integration: { frame: 1, frames: 1, roi: [0, 2, 0, 2] },
    },
    image,
    pattern,
  };

  const identical = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: { ...initialLive, sources: [...initialLive.sources] },
  });
  assert.equal(
    identical,
    previous,
    "unchanged poll with identical liveStream metadata avoids re-renders",
  );

  const updatedLive = sampleLiveState({
    paused: true,
    bufferCount: 3,
    rateHz: 5.5,
  });
  const next = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: updatedLive,
  });

  assert.equal(next.image, image);
  assert.equal(next.pattern, pattern);
  assert.equal(next.state.revision, 1);
  assert.deepEqual(next.state.liveStream, updatedLive);

  const darkChanged = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: sampleLiveState({
      configDarks: {
        0: {
          enabled: true,
          label: "r0042",
          run: 42,
          proposal: 11658,
          usedFrames: 5,
          basis: "dark",
          source: "DET/CAL::image",
          shape: [2, 2],
        },
      },
    }),
  });
  assert.notEqual(darkChanged, previous);
  const copied = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: { ...initialLive, appliedDarks: { 0: "off", 1: "r0508" } },
  });
  assert.equal(copied.state.liveStream.appliedDarks[1], "r0508");

  const endpointChanged = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: sampleLiveState({
      endpoints: ["tcp://localhost:4545", "tcp://localhost:4546"],
    }),
  });
  assert.notEqual(endpointChanged, previous);

  const primaryChanged = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: sampleLiveState({
      primaryConfig: 1,
    }),
  });
  assert.notEqual(primaryChanged, previous);
});

test("CommandCoordinator keeps live_stream_poll quiet, skips while pending, and queues frame/source edits", async () => {
  const queue = new CommandCoordinator();
  const pollPolicy = commandPolicy({
    action: "live_stream_poll",
    args: {},
    message: "",
    mode: "integration",
  });
  assert.equal(pollPolicy.quiet, true);

  const inspectPolicy = commandPolicy({
    action: "validation_position",
    args: { source: "pattern", x: 12.5 },
    message: "",
    mode: "integration",
  });
  assert.equal(inspectPolicy.quiet, true);
  assert.equal(inspectPolicy.mayQueue, true);

  for (const op of [
    { operation: "pause" },
    { operation: "resume" },
    { operation: "clear_buffer" },
    { operation: "select_frame", frame: 2 },
    { operation: "step_frame", direction: -1 },
    { operation: "select_source", source: "DET/2" },
    { operation: "set_config_source", configuration_index: 1, source: "DET/2" },
    { operation: "set_live_dark", configuration_index: 0, enabled: false },
    { operation: "capture_live_dark", configuration_index: 0, frames: 5 },
  ]) {
    const p = commandPolicy({
      action: "live_stream_control",
      args: op,
      message: "",
      mode: "integration",
    });
    assert.equal(p.quiet, true, `${op.operation} should be quiet`);
    assert.equal(p.mayQueue, true, `${op.operation} should be queueable`);
  }

  const pollGate = gate();
  const pollPromise = queue.execute(pollPolicy, async () => {
    await pollGate.promise;
    return { status: "applied", value: null };
  });

  const stepCalls = [];
  const stepPromise = queue.execute(
    commandPolicy({
      action: "live_stream_control",
      args: { operation: "step_frame", direction: -1 },
      message: "Stepping…",
      mode: "integration",
    }),
    async () => {
      stepCalls.push("step");
      return { status: "applied", value: null };
    },
  );

  assert.deepEqual(
    await queue.execute(pollPolicy, async () => {
      assert.fail(
        "Overlapping live_stream_poll should be skipped while pending",
      );
    }),
    { status: "skipped", reason: "busy" },
  );

  pollGate.release();
  await Promise.all([pollPromise, stepPromise]);
  assert.deepEqual(stepCalls, ["step"]);
});

test("handleCommandResponse preserves pan/zoom for same-size live updates (even in raw mode) and resets on first image or source switch", async () => {
  const auto = { mode: "percentile", percentile: 3, filter_gaps: true };
  const raster = (w, h) => ({
    data: new ArrayBuffer(w * h * 4),
    width: w,
    height: h,
    limits: [0, 10],
  });
  const runCase = async ({ command, args, prevRaw, prevProc, replyImage }) => {
    const resets = [];
    const retains = [];
    await handleCommandResponse(
      {
        command,
        args,
        invoke: async () => ({ ok: true }),
        submit: async () => ({
          ok: true,
          image: replyImage,
          state: {
            hasImage: true,
            shape: [replyImage.height, replyImage.width],
          },
        }),
        retryStoredMap: async () => {
          throw Error("Unexpected retry");
        },
        selectedPosition: undefined,
        pendingDrafts: () => false,
        detector: {
          autoActive: () => false,
          raw: () => true,
          previous: (isRaw) => (isRaw ? prevRaw : prevProc),
          autoLevels: () => auto,
        },
      },
      {
        defer: () => {},
        apply: (_res, resetImageView, retainClick) => {
          resets.push(resetImageView);
          retains.push(retainClick);
        },
        trace: () => {},
        drafts: { integration: () => {}, geometry: () => {}, fit: () => {} },
        workflow: {
          notice: () => {},
          error: () => {},
          clearPicks: () => {},
          calibrationStep: () => {},
        },
      },
    );
    return { reset: resets[0], retain: retains[0] };
  };

  assert.deepEqual(
    await runCase({
      command: "live_stream_poll",
      args: {},
      prevRaw: null,
      prevProc: null,
      replyImage: raster(8, 8),
    }),
    { reset: true, retain: false },
  );
  assert.deepEqual(
    await runCase({
      command: "live_stream_poll",
      args: {},
      prevRaw: null,
      prevProc: raster(8, 8),
      replyImage: raster(8, 8),
    }),
    { reset: false, retain: true },
  );
  assert.deepEqual(
    await runCase({
      command: "live_stream_control",
      args: { operation: "step_frame", direction: -1 },
      prevRaw: raster(8, 8),
      prevProc: raster(8, 8),
      replyImage: raster(8, 8),
    }),
    { reset: false, retain: true },
  );
  assert.deepEqual(
    await runCase({
      command: "live_stream_poll",
      args: {},
      prevRaw: null,
      prevProc: raster(8, 8),
      replyImage: raster(16, 16),
    }),
    { reset: true, retain: false },
  );
  assert.deepEqual(
    await runCase({
      command: "live_stream_control",
      args: { operation: "select_source", source: "DET/B" },
      prevRaw: raster(8, 8),
      prevProc: raster(8, 8),
      replyImage: raster(8, 8),
    }),
    { reset: true, retain: false },
  );
});

test("submitWorkspaceCommand defers live stream integration in Mask mode only", async () => {
  const seen = [];
  const invoke = async (command, payload) => {
    seen.push({ command, payload });
    return { ok: true };
  };
  await submitWorkspaceCommand(
    invoke,
    ["live_stream_poll", {}, ""],
    "mask",
    true,
  );
  await submitWorkspaceCommand(
    invoke,
    ["live_stream_control", { operation: "step_frame", direction: -1 }, ""],
    "mask",
    true,
  );
  await submitWorkspaceCommand(
    invoke,
    ["live_stream_poll", {}, ""],
    "integration",
    true,
  );
  assert.equal(seen[0].payload.defer_integration, true);
  assert.equal(seen[1].payload.defer_integration, true);
  assert.equal(seen[2].payload.defer_integration, undefined);
});

test("liveStreamState helpers validate endpoints cleanly and map status labels", () => {
  assert.equal(validateLiveStreamEndpoint("tcp://localhost:4545"), null);
  assert.equal(validateLiveStreamEndpoint("tcp://[::1]:5555"), null);
  assert.ok(validateLiveStreamEndpoint("http://localhost:4545"));
  assert.ok(validateLiveStreamEndpoint("tcp://localhost:4545/extra"));
  assert.ok(validateLiveStreamEndpoint("tcp://   :4545"));
  assert.ok(validateLiveStreamEndpoint("tcp://host: 4545"));
  assert.ok(validateLiveStreamEndpoint("tcp://host:0"));
  assert.ok(validateLiveStreamEndpoint("tcp://host:70000"));

  assert.deepEqual(
    parseLiveStreamEndpoints(
      "tcp://host:4545, tcp://host:4546;\ntcp://host:4545",
    ),
    ["tcp://host:4545", "tcp://host:4546"],
  );
  assert.equal(
    validateLiveStreamEndpoints(["tcp://host:4545", "tcp://host:4546"]),
    null,
  );
  assert.ok(validateLiveStreamEndpoints([]));
  assert.ok(validateLiveStreamEndpoints(["tcp://host:4545", "http://bad:1"]));

  assert.equal(isLiveStreamPath("zmq://127.0.0.1:4545/train_12"), true);
  assert.equal(isLiveStreamPath("/data/run_12.tif"), false);

  assert.equal(liveStreamStatusLabel(undefined), "Disconnected");
  assert.equal(
    liveStreamStatusLabel(sampleLiveState({ status: "live" })),
    "Live",
  );
  assert.equal(
    liveStreamStatusLabel(sampleLiveState({ status: "live", paused: true })),
    "Paused",
  );
  assert.equal(
    liveStreamStatusLabel(sampleLiveState({ status: "reconnecting" })),
    "Reconnecting",
  );
  assert.equal(
    liveStreamStatusLabel(sampleLiveState({ status: "connecting" })),
    "Connecting",
  );
  assert.equal(
    liveStreamStatusLabel(sampleLiveState({ status: "buffered" })),
    "Buffered",
  );
  assert.equal(
    liveStreamStatusLabel(sampleLiveState({ status: "disconnected" })),
    "Disconnected",
  );
});

test("Only flag displayed unpaired detectors, preserving a held pair when a newer detector is late", () => {
  const live = sampleLiveState({
    configSources: { 0: "JF", 1: "VAREX" },
    sourceViews: { JF: { trainId: 100 }, VAREX: { trainId: 103 } },
    playbackView: { index: 0, count: 0, waitingFor: ["JF"] },
  });
  assert.deepEqual(unpairedTrains(live), [100, 103]);
  live.sourceViews.VAREX.trainId = 102;
  live.playbackView.index = 1;
  live.playbackView.count = 1;
  assert.equal(unpairedTrains(live), undefined);
  live.playbackView.index = 0;
  live.sourceViews.JF.evicted = true;
  assert.equal(unpairedTrains(live), undefined);
  delete live.playbackView;
  assert.equal(unpairedTrains(live), undefined);
});
