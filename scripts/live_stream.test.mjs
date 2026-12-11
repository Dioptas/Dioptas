import assert from "node:assert/strict";
import { test } from "node:test";
import {
  CommandCoordinator,
  commandPolicy,
} from "../src/commandCoordinator.ts";
import {
  initialResponseSnapshot,
  reduceResponseSnapshot,
} from "../src/responseSnapshot.ts";

const gate = () => {
  let release;
  const promise = new Promise((resolve) => {
    release = resolve;
  });
  return { promise, release };
};

test("reduceResponseSnapshot applies lightweight liveStream poll metadata without resetting image or pattern", () => {
  const image = {
    data: new ArrayBuffer(16),
    width: 2,
    height: 2,
    limits: [0, 10],
  };
  const pattern = { x: [1, 2], y: [3, 4], unit: "2th_deg" };
  const initialLive = {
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
  };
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

  const updatedLive = {
    ...initialLive,
    paused: true,
    bufferCount: 3,
    rateHz: 5.5,
  };
  const next = reduceResponseSnapshot(previous, {
    ok: true,
    unchanged: true,
    liveStream: updatedLive,
  });

  assert.equal(next.image, image);
  assert.equal(next.pattern, pattern);
  assert.equal(next.state.revision, 1);
  assert.deepEqual(next.state.liveStream, updatedLive);
});

test("CommandCoordinator keeps live_stream_poll quiet, skips while pending, and queues frame steps", async () => {
  const queue = new CommandCoordinator();
  const pollPolicy = commandPolicy({
    action: "live_stream_poll",
    args: {},
    message: "",
    mode: "integration",
  });
  assert.equal(pollPolicy.quiet, true);

  const stepPolicy = commandPolicy({
    action: "live_stream_control",
    args: { operation: "step_frame", direction: -1 },
    message: "Stepping…",
    mode: "integration",
  });
  assert.equal(stepPolicy.quiet, true);
  assert.equal(stepPolicy.mayQueue, true);

  const pollGate = gate();
  const pollPromise = queue.execute(pollPolicy, async () => {
    await pollGate.promise;
    return { status: "applied", value: null };
  });

  const stepCalls = [];
  const stepPromise = queue.execute(stepPolicy, async () => {
    stepCalls.push("step");
    return { status: "applied", value: null };
  });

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
