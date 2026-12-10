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

test("opening a project shows an immediate scrim indicator on detector, cake, and pattern", () => {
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
  for (const key of ["detector", "cake", "pattern"]) {
    const ind = result[key];
    assert.ok(ind);
    assert.equal(ind.kind, "project");
    assert.equal(ind.variant, "scrim");
    assert.equal(ind.immediate, true);
    assert.equal(ind.label, "Opening project…");
    assert.equal(ind.detail, "Restoring project configurations 2 / 4");
  }
});

test("startup project preloading triggers the immediate project scrim", () => {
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
  assert.equal(result.detector?.variant, "scrim");
});

test("active integrate command shows delayed pill on pattern (and cake when requested)", () => {
  const withoutCake = resolvePlotLoading({
    ...idleBase,
    activeCommand: "integrate",
    busy: "Integrating image and cake…",
  });
  assert.equal(withoutCake.detector, null);
  assert.equal(withoutCake.cake, null);
  assert.equal(withoutCake.pattern?.kind, "integrating");
  assert.equal(withoutCake.pattern?.variant, "scrim");
  assert.equal(withoutCake.pattern?.immediate, false);

  const withCake = resolvePlotLoading({
    ...idleBase,
    activeCommand: "integrate",
    busy: "Integrating image and cake…",
    requestedCake: true,
  });
  assert.equal(withCake.cake?.kind, "cake");
  assert.equal(withCake.pattern?.kind, "integrating");
});

test("integrationDirty with calibrated image shows pattern integrating indicator even before busy starts", () => {
  const pending = resolvePlotLoading({
    ...idleBase,
    integrationDirty: true,
  });
  assert.equal(pending.detector, null);
  assert.equal(pending.pattern?.kind, "integrating");
  assert.equal(pending.pattern?.label, "Integrating…");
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

test("opening an image shows loading pills on detector and pattern when calibrated", () => {
  const res = resolvePlotLoading({
    ...idleBase,
    activeCommand: "open_image",
    busy: "Opening detector image…",
  });
  assert.equal(res.detector?.kind, "image");
  assert.equal(res.pattern?.kind, "integrating");
});

test("switching configurations and EuXFEL run/frame loads show inactive scrims with stable labels", () => {
  const cfg = resolvePlotLoading({
    ...idleBase,
    activeCommand: "configuration",
    busy: "Updating configurations…",
    requestedCake: true,
  });
  assert.equal(cfg.detector?.kind, "image");
  assert.equal(cfg.detector?.variant, "scrim");
  assert.equal(cfg.cake?.kind, "cake");
  assert.equal(cfg.pattern?.kind, "integrating");

  const euxfel = resolvePlotLoading({
    ...idleBase,
    activeCommand: "euxfel_load",
    busy: "Loading EuXFEL run…",
    progress: { running: true, current: 1, total: 2, label: "Processing…" },
    requestedCake: true,
  });
  assert.equal(euxfel.detector?.kind, "image");
  assert.equal(euxfel.detector?.variant, "scrim");
  assert.equal(euxfel.detector?.label, "Loading EuXFEL run…");
  assert.equal(euxfel.detector?.detail, "Processing… 1 / 2");
  assert.equal(euxfel.cake?.kind, "cake");
  assert.equal(euxfel.pattern?.kind, "integrating");

  const transferring = resolvePlotLoading({
    ...idleBase,
    activeCommand: "euxfel_load",
    busy: "Loading EuXFEL run…",
    transfer: { active: true, received: 3, total: 8 },
    requestedCake: true,
  });
  assert.equal(transferring.detector?.label, "Transferring image…");
  assert.equal(transferring.detector?.detail, "3 / 8 chunks");
  assert.equal(transferring.detector?.immediate, true);
  assert.equal(transferring.pattern?.label, "Transferring image…");
});
