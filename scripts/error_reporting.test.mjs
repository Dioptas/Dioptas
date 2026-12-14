import assert from "node:assert/strict";
import { test } from "node:test";
import {
  createErrorReport,
  recordAction,
  reportFailure,
  withErrorReporting,
  currentFailure,
  dismissFailure,
  resetServerConnectionNotice,
} from "../src/errorReporting.ts";

test("reports retain the error message when WebKit's stack omits it and bound activity data", () => {
  const error = new Error("Important failure message");
  error.stack = "@\nevaluate@";
  for (let i = 0; i < 230; i++)
    recordAction(`step-${i}`, {
      data: new Uint8Array(1000000),
      values: Array(1000).fill(12),
    }).status = "completed";
  const report = createErrorReport("Failed operation", error);
  assert.match(report, /Important failure message/);
  assert.match(report, /evaluate@/);
  assert.match(report, /step-229/);
  assert.doesNotMatch(report, /step-179 /);
  assert.match(report, /binary data omitted/);
  assert.ok(report.length < 30000);
});
test("responses and transport rejection produce local reports; mismatch and cancellation stay concise", async () => {
  globalThis.window = new EventTarget();
  const normal = withErrorReporting(async () => ({
    ok: true,
    activity: { path: "/selected/image.tif" },
  }));
  await normal("open_image", {});
  const fail = withErrorReporting(async () => ({
    ok: false,
    error: "Native numerical error",
    errorContext: { nativeBacktrace: "native details" },
  }));
  await fail("integrate", {});
  assert.match(currentFailure().report, /selected\/image.tif/);
  assert.match(currentFailure().report, /Native numerical error/);
  assert.match(currentFailure().report, /native details/);
  dismissFailure();
  const reject = withErrorReporting(async () => {
    throw new Error("Processor disconnected");
  });
  await assert.rejects(reject("integrate", {}), /Processor disconnected/);
  assert.match(currentFailure().report, /Processor disconnected/);
  dismissFailure();
  const mismatch = withErrorReporting(async () => ({
    ok: false,
    error: "Open the matching detector image first.",
  }));
  await mismatch("open_calibration", {});
  assert.equal(currentFailure().report, undefined);
  dismissFailure();
  await withErrorReporting(async () => ({ ok: true, cancelled: true }))(
    "open_image",
    {},
  );
  assert.equal(currentFailure(), null);
});

test("missed peak picks are normal outcomes; other picking failures remain errors", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  const message =
    "No peak found here. Click on a bright ring, or try single-peak mode.";
  for (const reply of [
    { ok: true, noPeakFound: true },
    { ok: false, error: message },
  ]) {
    const result = await withErrorReporting(async () => reply)("pick_peak");
    assert.equal(result.ok, true);
    assert.equal(result.noPeakFound, true);
    assert.equal(currentFailure(), null);
  }
  await withErrorReporting(async () => ({
    ok: false,
    error: "Processor disconnected",
  }))("pick_peak");
  assert.match(currentFailure().details, /Processor disconnected/);
  dismissFailure();
  await withErrorReporting(async () => ({ ok: false, error: message }))(
    "calibrate",
  );
  assert.equal(currentFailure().details, message);
  dismissFailure();
});

test("legacy peak-miss normalization replaces the response without mutating or retaining error fields", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  const original = {
    ok: false,
    error:
      "No peak found here. Click on a bright ring, or try single-peak mode.",
    errorContext: { stale: true },
    state: { stale: true },
  };
  const copy = structuredClone(original);
  const result = await withErrorReporting(async () => original)("pick_peak");
  assert.notEqual(result, original);
  assert.deepEqual(result, { ok: true, noPeakFound: true });
  assert.deepEqual(original, copy);
  assert.equal(currentFailure(), null);
});

test("SC hover misses from older workers clear the readout without hiding other failures", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  const original = {
    ok: false,
    error: "Pixel outside SCXRD detector.",
    errorContext: { stale: true },
    state: { stale: true },
  };
  const copy = structuredClone(original);
  const result = await withErrorReporting(async () => original)("scxrd_pixel", {
    x: 2038,
    y: 647,
  });
  assert.notEqual(result, original);
  assert.deepEqual(result, { ok: true, scxrdPixel: null });
  assert.deepEqual(original, copy);
  assert.equal(currentFailure(), null);
  await withErrorReporting(async () => ({
    ok: false,
    error: "Invalid pixel x.",
  }))("scxrd_pixel", { x: -1, y: 0 });
  assert.equal(currentFailure().details, "Invalid pixel x.");
  dismissFailure();
  await withErrorReporting(async () => ({ ok: false, error: original.error }))(
    "scxrd_frame",
    { frame: 0 },
  );
  assert.equal(currentFailure().details, original.error);
  dismissFailure();
});

test("detector hover misses from older workers clear the readout without hiding invalid-input failures", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  for (const error of [
    "x must be finite and between 0 and 512.",
    "y must be finite and between 0 and 1024.",
    "Pixel is outside the detector.",
    "Open an image first.",
  ]) {
    const original = {
      ok: false,
      error,
      errorContext: { stale: true },
    };
    const copy = structuredClone(original);
    const result = await withErrorReporting(async () => original)("pixel", {
      x: 1664,
      y: 1386,
    });
    assert.notEqual(result, original);
    assert.deepEqual(result, { ok: true, pixel: null });
    assert.deepEqual(original, copy);
    assert.equal(currentFailure(), null);
  }
  await withErrorReporting(async () => ({
    ok: false,
    error: "x must be finite and between 0 and 512.",
  }))("pixel", { x: -1, y: 0 });
  assert.equal(
    currentFailure().details,
    "x must be finite and between 0 and 512.",
  );
  dismissFailure();
  await withErrorReporting(async () => ({
    ok: false,
    error: "x must be finite and non-negative.",
  }))("pixel", { x: -1, y: 0 });
  assert.equal(currentFailure().details, "x must be finite and non-negative.");
  dismissFailure();
  await withErrorReporting(async () => ({
    ok: false,
    error: "x must be finite and between 0 and 512.",
  }))("validation_position", { x: 1664, y: 1386 });
  assert.equal(
    currentFailure().details,
    "x must be finite and between 0 and 512.",
  );
  dismissFailure();
});

test("background server outages show clear guidance without bug-report dumps and suppress repeat hover/poll spam", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  resetServerConnectionNotice();

  const unreachable = Object.assign(
    new Error("Cannot reach the background Dioptas server."),
    { name: "ServerConnectionError", reason: "unreachable" },
  );
  const disconnected = Object.assign(
    new Error("Lost connection to the background Dioptas server."),
    { name: "ServerConnectionError", reason: "disconnected" },
  );

  // Even file operations show the server-unavailable message instead of "Couldn't load image".
  const failingOpen = withErrorReporting(async () => {
    throw unreachable;
  });
  await assert.rejects(failingOpen("open_image", {}), /Cannot reach/);
  const first = currentFailure();
  assert.equal(first.title, "Background Dioptas server unavailable");
  assert.equal(first.kind, "server-connection");
  assert.match(first.message, /background Dioptas server/i);
  assert.match(first.guidance, /reload the page/i);
  assert.equal(first.report, undefined);

  // Concurrent disconnect errors while the dialog is already open do not remount it.
  await assert.rejects(
    withErrorReporting(async () => {
      throw disconnected;
    })("save_project", {}),
    /Lost connection/,
  );
  assert.equal(currentFailure().id, first.id);

  // After dismissing the dialog, quiet hover/poll calls do not spam the modal again,
  // even if the rethrown error reaches window.unhandledrejection.
  dismissFailure();
  const quietErr = Object.assign(
    new Error("Cannot reach the background Dioptas server."),
    { name: "ServerConnectionError", reason: "unreachable" },
  );
  await assert.rejects(
    withErrorReporting(async () => {
      throw quietErr;
    })("pixel", { x: 10, y: 20 }),
    /Cannot reach/,
  );
  assert.equal(currentFailure(), null);
  reportFailure("Unhandled asynchronous operation", quietErr);
  assert.equal(currentFailure(), null);
  await assert.rejects(
    withErrorReporting(async () => {
      throw unreachable;
    })("euxfel_poll_latest", {}),
    /Cannot reach/,
  );
  assert.equal(currentFailure(), null);

  // Explicit user actions still report the outage cleanly.
  await assert.rejects(
    withErrorReporting(async () => {
      throw disconnected;
    })("save_project", {}),
    /Lost connection/,
  );
  assert.equal(currentFailure().title, "Connection to Dioptas server lost");
  assert.equal(currentFailure().kind, "server-connection");
  assert.equal(currentFailure().report, undefined);
  dismissFailure();

  // Once any server call succeeds, future outages notify again even from quiet calls.
  await withErrorReporting(async () => ({ ok: true }))("pixel", { x: 1, y: 2 });
  await assert.rejects(
    withErrorReporting(async () => {
      throw unreachable;
    })("pixel", { x: 1, y: 2 }),
    /Cannot reach/,
  );
  assert.equal(currentFailure().title, "Background Dioptas server unavailable");
  dismissFailure();
  resetServerConnectionNotice();
});

test("unexpected processor crashes show a clear title while preserving the diagnostic report", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  await withErrorReporting(async () => ({
    ok: false,
    error: "Processor connection is closed",
  }))("open_image", {});
  const failure = currentFailure();
  assert.equal(failure.title, "Background processor stopped");
  assert.equal(failure.kind, "processor-stopped");
  assert.match(failure.report, /Processor connection is closed/);
  dismissFailure();
});

test("live run-dark failures reach inline Retry while transport and toggle errors still open dialogs", async () => {
  globalThis.window = new EventTarget();
  dismissFailure();
  resetServerConnectionNotice();
  const fail = (error, operation = "load_latest") =>
    withErrorReporting(async () => ({ ok: false, error }))("euxfel_live_dark", {
      operation,
    });
  const reply = await fail("No pre-shot frames");
  assert.equal(reply.error, "No pre-shot frames");
  assert.equal(currentFailure(), null);
  await fail("Processor connection is closed");
  assert.equal(currentFailure().kind, "processor-stopped");
  dismissFailure();
  await fail("WebSocket connection interrupted");
  assert.equal(currentFailure().kind, "server-connection");
  dismissFailure();
  await fail("Invalid configuration", "toggle");
  assert.equal(currentFailure().details, "Invalid configuration");
  dismissFailure();
  resetServerConnectionNotice();
});
