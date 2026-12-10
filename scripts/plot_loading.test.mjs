import assert from "node:assert/strict";
import test from "node:test";
import { resolvePlotLoading } from "../src/plotLoading.ts";

const idleBase = {
  activeCommand: null,
  busy: "",
  progress: undefined,
  startupProject: null,
  integrationDirty: false,
  hasImage: true,
  calibrated: true,
  hasError: false,
  mode: "integration",
  requestedCake: false,
  hasCake: false,
};

test("idle state shows no plot loading indicators", () => {
  const result = resolvePlotLoading(idleBase);
  assert.deepEqual(result, { detector: null, cake: null, pattern: null });
});

test("opening a project shows an immediate bar indicator when data is visible and empty spinner when blank", () => {
  const result = resolvePlotLoading({
    ...idleBase,
    activeCommand: "open_project",
    busy: "Opening project…",
    progress: {
      running: true,
      current: 2,
      total: 4,
      label: "Restoring project configurations",
    },
  });
  assert.equal(result.detector?.kind, "project");
  assert.equal(result.detector?.variant, "bar");
  assert.equal(result.detector?.immediate, true);
  assert.equal(result.detector?.label, "Opening project");
  assert.equal(
    result.detector?.detail,
    "Restoring project configurations 2 / 4",
  );
  assert.equal(result.cake?.variant, "empty");
  assert.equal(result.pattern?.variant, "bar");
});

test("startup project preloading triggers the immediate empty-plot spinner", () => {
  const result = resolvePlotLoading({
    ...idleBase,
    activeCommand: "state",
    busy: "Loading startup.dio…",
    startupProject: "/data/startup.dio",
    hasImage: false,
    calibrated: false,
  });
  assert.equal(result.detector?.kind, "project");
  assert.equal(result.pattern?.kind, "project");
  assert.equal(result.detector?.variant, "empty");
  assert.equal(result.detector?.label, "Loading startup.dio");
});

test("active integrate command shows delayed bar on visible pattern (and empty spinner on blank cake)", () => {
  const withoutCake = resolvePlotLoading({
    ...idleBase,
    activeCommand: "integrate",
    busy: "Integrating image and cake…",
  });
  assert.equal(withoutCake.detector, null);
  assert.equal(withoutCake.cake, null);
  assert.equal(withoutCake.pattern?.kind, "integrating");
  assert.equal(withoutCake.pattern?.variant, "bar");
  assert.equal(withoutCake.pattern?.immediate, false);
  assert.equal(withoutCake.pattern?.label, "Integrating image and cake");

  const withCake = resolvePlotLoading({
    ...idleBase,
    activeCommand: "integrate",
    busy: "Integrating image and cake…",
    requestedCake: true,
  });
  assert.equal(withCake.cake?.kind, "cake");
  assert.equal(withCake.cake?.variant, "empty");
  assert.equal(withCake.pattern?.kind, "integrating");
});

test("integrationDirty with calibrated image shows pattern integrating bar even before busy starts", () => {
  const pending = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
  });
  assert.equal(pending.detector, null);
  assert.equal(pending.pattern?.kind, "integrating");
  assert.equal(pending.pattern?.variant, "bar");
  assert.equal(pending.pattern?.label, "Integrating");
});

test("integrationDirty in mask mode or error state yields to Pattern out of date instead of spinning", () => {
  const inMask = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
    mode: "mask",
  });
  assert.equal(inMask.pattern, null);

  const errored = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
    hasError: true,
  });
  assert.equal(errored.pattern, null);
});

test("opening an image shows top bar on visible plots and empty spinner when blank", () => {
  const res = resolvePlotLoading({
    ...idleBase,
    activeCommand: "open_image",
    busy: "Opening detector image…",
  });
  assert.equal(res.detector?.kind, "image");
  assert.equal(res.detector?.variant, "bar");
  assert.equal(res.detector?.label, "Opening detector image");
  assert.equal(res.pattern?.kind, "integrating");
  assert.equal(res.pattern?.variant, "bar");

  const blank = resolvePlotLoading({
    ...idleBase,
    hasImage: false,
    calibrated: false,
    activeCommand: "open_image",
    busy: "Opening detector image…",
  });
  assert.equal(blank.detector?.variant, "empty");
  assert.equal(blank.detector?.immediate, true);
});

test("switching configurations and EuXFEL run/frame loads use unobtrusive bars with clean labels without ellipsis", () => {
  const cfg = resolvePlotLoading({
    ...idleBase,
    activeCommand: "configuration",
    busy: "Switching configuration",
    requestedCake: true,
    hasCake: true,
  });
  assert.equal(cfg.detector?.kind, "image");
  assert.equal(cfg.detector?.variant, "bar");
  assert.equal(cfg.detector?.label, "Switching configuration");
  assert.equal(cfg.cake?.kind, "cake");
  assert.equal(cfg.cake?.variant, "bar");
  assert.equal(cfg.pattern?.kind, "integrating");
  assert.equal(cfg.pattern?.variant, "bar");

  const euxfel = resolvePlotLoading({
    ...idleBase,
    activeCommand: "euxfel_load",
    busy: "Loading EuXFEL run",
    progress: { running: true, current: 1, total: 2, label: "Processing…" },
    requestedCake: true,
    hasCake: true,
  });
  assert.equal(euxfel.detector?.kind, "image");
  assert.equal(euxfel.detector?.variant, "bar");
  assert.equal(euxfel.detector?.label, "Loading EuXFEL run");
  assert.equal(euxfel.detector?.detail, "Processing 1 / 2");
  assert.equal(euxfel.cake?.kind, "cake");
  assert.equal(euxfel.pattern?.kind, "integrating");

  const transferring = resolvePlotLoading({
    ...idleBase,
    activeCommand: "euxfel_load",
    busy: "Loading EuXFEL run",
    transfer: { active: true, received: 3, total: 8 },
    requestedCake: true,
    hasCake: true,
  });
  assert.equal(transferring.detector?.label, "Transferring image");
  assert.equal(transferring.detector?.detail, "3 / 8 chunks");
  assert.equal(transferring.detector?.immediate, true);
  assert.equal(transferring.pattern?.label, "Transferring image");
});
