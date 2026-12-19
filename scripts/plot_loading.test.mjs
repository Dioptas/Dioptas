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
  assert.deepEqual(result, {
    workspace: null,
    detector: null,
    cake: null,
    pattern: null,
    patternUpdating: false,
  });
});

test("opening a project shows the unified workspace bar when data is visible and empty spinner when blank", () => {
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
  assert.equal(result.workspace?.kind, "project");
  assert.equal(result.workspace?.variant, "bar");
  assert.equal(result.workspace?.immediate, true);
  assert.equal(result.workspace?.label, "Opening project");
  assert.equal(
    result.workspace?.detail,
    "Restoring project configurations 2 / 4",
  );
  assert.equal(result.detector, null);
  assert.equal(result.cake?.variant, "empty");
  assert.equal(result.pattern, null);
  assert.equal(result.patternUpdating, true);
});

test("startup project preloading triggers the immediate empty-plot spinner with no top bar", () => {
  const result = resolvePlotLoading({
    ...idleBase,
    activeCommand: "state",
    busy: "Loading startup.dio…",
    startupProject: "/data/startup.dio",
    hasImage: false,
    calibrated: false,
  });
  assert.equal(result.workspace, null);
  assert.equal(result.detector?.kind, "project");
  assert.equal(result.pattern?.kind, "project");
  assert.equal(result.detector?.variant, "empty");
  assert.equal(result.detector?.label, "Loading startup.dio");
});

test("active integrate command shows delayed workspace bar (and empty spinner on blank cake)", () => {
  const withoutCake = resolvePlotLoading({
    ...idleBase,
    activeCommand: "integrate",
    busy: "Integrating image and cake…",
  });
  assert.equal(withoutCake.detector, null);
  assert.equal(withoutCake.cake, null);
  assert.equal(withoutCake.pattern, null);
  assert.equal(withoutCake.workspace?.kind, "integrating");
  assert.equal(withoutCake.workspace?.variant, "bar");
  assert.equal(withoutCake.workspace?.immediate, false);
  assert.equal(withoutCake.workspace?.label, "Integrating image and cake");
  assert.equal(withoutCake.patternUpdating, true);

  const withCake = resolvePlotLoading({
    ...idleBase,
    activeCommand: "integrate",
    busy: "Integrating image and cake…",
    requestedCake: true,
  });
  assert.equal(withCake.cake?.kind, "cake");
  assert.equal(withCake.cake?.variant, "empty");
  assert.equal(withCake.workspace?.kind, "integrating");
});

test("integrationDirty with calibrated image shows workspace integrating bar even before busy starts", () => {
  const pending = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
  });
  assert.equal(pending.detector, null);
  assert.equal(pending.pattern, null);
  assert.equal(pending.workspace?.kind, "integrating");
  assert.equal(pending.workspace?.variant, "bar");
  assert.equal(pending.workspace?.label, "Integrating");
  assert.equal(pending.patternUpdating, true);
});

test("integrationDirty in mask mode or error state yields to Pattern out of date instead of spinning", () => {
  const inMask = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
    mode: "mask",
  });
  assert.equal(inMask.workspace, null);
  assert.equal(inMask.pattern, null);

  const errored = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
    hasError: true,
  });
  assert.equal(errored.workspace, null);
  assert.equal(errored.pattern, null);

  const paused = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
    integrationPaused: true,
  });
  assert.equal(paused.workspace, null);
  assert.equal(paused.pattern, null);
  assert.equal(paused.patternUpdating, false);
});

test("opening an image shows the single workspace bar when visible and empty spinner when blank", () => {
  const res = resolvePlotLoading({
    ...idleBase,
    activeCommand: "open_image",
    busy: "Opening detector image…",
  });
  assert.equal(res.workspace?.kind, "image");
  assert.equal(res.workspace?.variant, "bar");
  assert.equal(res.workspace?.label, "Opening detector image");
  assert.equal(res.detector, null);
  assert.equal(res.pattern, null);
  assert.equal(res.patternUpdating, false);

  const blank = resolvePlotLoading({
    ...idleBase,
    hasImage: false,
    calibrated: false,
    activeCommand: "open_image",
    busy: "Opening detector image…",
  });
  assert.equal(blank.workspace, null);
  assert.equal(blank.detector?.variant, "empty");
  assert.equal(blank.detector?.immediate, true);
});

test("switching configurations and EuXFEL run/frame loads use the single workspace bar with clean labels without ellipsis", () => {
  const cfg = resolvePlotLoading({
    ...idleBase,
    activeCommand: "configuration",
    busy: "Switching configuration",
    requestedCake: true,
    hasCake: true,
  });
  assert.equal(cfg.workspace?.kind, "image");
  assert.equal(cfg.workspace?.variant, "bar");
  assert.equal(cfg.workspace?.label, "Switching configuration");
  assert.equal(cfg.detector, null);
  assert.equal(cfg.cake, null);
  assert.equal(cfg.pattern, null);
  assert.equal(cfg.patternUpdating, false);

  const euxfel = resolvePlotLoading({
    ...idleBase,
    activeCommand: "euxfel_load",
    busy: "Loading EuXFEL run",
    progress: { running: true, current: 1, total: 2, label: "Processing…" },
    requestedCake: true,
    hasCake: true,
  });
  assert.equal(euxfel.workspace?.kind, "image");
  assert.equal(euxfel.workspace?.variant, "bar");
  assert.equal(euxfel.workspace?.label, "Loading EuXFEL run");
  assert.equal(euxfel.workspace?.detail, "Processing 1 / 2");
  assert.equal(euxfel.detector, null);
  assert.equal(euxfel.cake, null);
  assert.equal(euxfel.pattern, null);
  assert.equal(euxfel.patternUpdating, false);

  const transferring = resolvePlotLoading({
    ...idleBase,
    activeCommand: "euxfel_load",
    busy: "Loading EuXFEL run",
    transfer: { active: true, received: 3, total: 8 },
    requestedCake: true,
    hasCake: true,
  });
  assert.equal(transferring.workspace?.label, "Transferring image");
  assert.equal(transferring.workspace?.detail, "3 / 8 chunks");
  assert.equal(transferring.workspace?.immediate, true);
  assert.equal(transferring.detector, null);
  assert.equal(transferring.pattern, null);
  assert.equal(transferring.patternUpdating, false);
});
