import assert from "node:assert/strict";
import { test } from "node:test";
import {
  buildHistogramPaths,
  formatIntensityLimit,
  fromHistogramAxis,
  histogramScaleFor,
  positionLimitLabels,
  resampleHistogramBins,
  toHistogramAxis,
  zoomHistogramRange,
} from "../src/intensityHistogram.ts";

test("histogramScaleFor uses valid center/scale and falls back safely", () => {
  assert.deepEqual(histogramScaleFor(undefined), { center: 0, scale: 1 });
  assert.deepEqual(histogramScaleFor({ center: 100, scale: 0 }), {
    center: 0,
    scale: 1,
  });
  assert.deepEqual(histogramScaleFor({ center: NaN, scale: 5 }), {
    center: 0,
    scale: 1,
  });
  assert.deepEqual(histogramScaleFor({ center: 150, scale: 42 }), {
    center: 150,
    scale: 42,
  });
});

test("toHistogramAxis and fromHistogramAxis round-trip signed and offset values", () => {
  const transform = { center: -120, scale: 65 };
  for (const value of [-2000, -120, -10, 0, 12.5, 500, 1e6]) {
    const axis = toHistogramAxis(value, transform);
    const back = fromHistogramAxis(axis, transform);
    assert.ok(
      Math.abs(back - value) <= Math.max(1e-9, Math.abs(value) * 1e-12),
      `round-trip failed for ${value}: got ${back}`,
    );
  }
});

test("resampleHistogramBins preserves total counts when grouping and rescales on zoom", () => {
  const transform = { center: 0, scale: 100 };
  const edges = Array.from({ length: 257 }, (_, i) => i - 128);
  const counts = Array.from({ length: 256 }, (_, i) =>
    i >= 10 && i < 20 ? 500 : i >= 220 ? 5 : 1,
  );
  const fullMin = toHistogramAxis(edges[0], transform);
  const fullMax = toHistogramAxis(edges[256], transform);
  const full = resampleHistogramBins(
    edges,
    counts,
    transform,
    fullMin,
    fullMax,
    180,
    10,
  );
  assert.ok(full.bins.length < 256 && full.bins.length >= 24);
  const expectedSum = counts.reduce((a, b) => a + b, 0);
  assert.equal(
    full.bins.reduce((a, b) => a + b.count, 0),
    expectedSum,
  );
  // Zoom into the faint upper tail [90, 128]
  const zoomMin = toHistogramAxis(90, transform);
  const zoomMax = toHistogramAxis(128, transform);
  const zoomed = resampleHistogramBins(
    edges,
    counts,
    transform,
    zoomMin,
    zoomMax,
    180,
    10,
  );
  assert.ok(zoomed.bins.length > 0);
  assert.ok(
    zoomed.peak < full.peak,
    `expected zoomed tail peak ${zoomed.peak} < full peak ${full.peak}`,
  );
});

test("resampleHistogramBins keeps small fixtures 1:1", () => {
  const transform = { center: 0, scale: 1 };
  const edges = [0, 50, 100];
  const counts = [2, 2];
  const result = resampleHistogramBins(
    edges,
    counts,
    transform,
    toHistogramAxis(0, transform),
    toHistogramAxis(100, transform),
    200,
    10,
  );
  assert.equal(result.bins.length, 2);
  assert.deepEqual(
    result.bins.map((b) => b.count),
    [2, 2],
  );
});

test("buildHistogramPaths splits disconnected non-zero runs cleanly", () => {
  assert.deepEqual(buildHistogramPaths([], 1), {
    fillPath: "",
    strokePath: "",
  });
  const { fillPath, strokePath } = buildHistogramPaths(
    [
      { bottom: 100, top: 80, count: 10 },
      { bottom: 80, top: 60, count: 0 },
      { bottom: 60, top: 40, count: 20 },
    ],
    Math.log1p(20),
    42,
    50,
  );
  assert.equal((fillPath.match(/M/g) ?? []).length, 2);
  assert.equal((fillPath.match(/Z/g) ?? []).length, 2);
  assert.equal((strokePath.match(/M/g) ?? []).length, 2);
  assert.equal((strokePath.match(/Z/g) ?? []).length, 0);
});

test("zoomHistogramRange anchors zoom, clamps bounds, and resets when zoomed out", () => {
  const fullMin = -5;
  const fullMax = 5;
  const anchor = 2;
  const zoomed = zoomHistogramRange(
    fullMin,
    fullMax,
    fullMin,
    fullMax,
    anchor,
    -200,
  );
  assert.ok(zoomed !== null);
  const [zMin, zMax] = zoomed;
  assert.ok(zMax - zMin < fullMax - fullMin);
  assert.ok(zMin >= fullMin && zMax <= fullMax);
  // Anchor fraction (2 - (-5))/10 = 0.7 should be preserved
  const fractionBefore = (anchor - fullMin) / (fullMax - fullMin);
  const fractionAfter = (anchor - zMin) / (zMax - zMin);
  assert.ok(Math.abs(fractionAfter - fractionBefore) < 1e-9);
  // Zooming far out resets to null
  assert.equal(
    zoomHistogramRange(zMin, zMax, fullMin, fullMax, anchor, 1000),
    null,
  );
  // Clamping at edge keeps full zoomed span
  const edgeZoom = zoomHistogramRange(-5, 0, fullMin, fullMax, -4.9, 100);
  assert.ok(edgeZoom !== null);
  assert.equal(edgeZoom[0], fullMin);
});

test("formatIntensityLimit produces compact unambiguous readouts", () => {
  assert.equal(formatIntensityLimit(NaN), "—");
  assert.equal(formatIntensityLimit(Infinity), "—");
  assert.equal(formatIntensityLimit(-0, 10), "0");
  assert.equal(formatIntensityLimit(0, 10), "0");
  assert.equal(formatIntensityLimit(25, 100), "25");
  assert.equal(formatIntensityLimit(-125, 500), "-125");
  assert.equal(formatIntensityLimit(12.3456, 10), "12.35");
  assert.equal(formatIntensityLimit(12.3456, 0.01), "12.346");
  assert.equal(formatIntensityLimit(1234.4, 0.5), "1234.4");
  assert.equal(formatIntensityLimit(1_250_000, 1_000_000), "1.25e+6");
  assert.equal(formatIntensityLimit(1_000_000, 500_000), "1e+6");
  assert.equal(formatIntensityLimit(0.00045, 0.0001), "4.5e-4");
  assert.equal(formatIntensityLimit(1_234_567, 100), "1.23457e+6");
});

test("positionLimitLabels hugs outside of handles, flips at edges, and separates overlaps", () => {
  // Plenty of space outside both handles
  assert.deepEqual(positionLimitLabels(100, 200, 30, 40, 300), [64, 206]);
  // Low handle near start edge flips inside; high handle stays outside
  assert.deepEqual(positionLimitLabels(10, 200, 30, 40, 300), [16, 206]);
  // High handle near end edge flips inside; low handle stays outside
  assert.deepEqual(positionLimitLabels(100, 290, 30, 40, 300), [64, 244]);
  // Both handles at outer edges flip inside without clipping
  assert.deepEqual(positionLimitLabels(10, 290, 30, 40, 300), [16, 244]);
  // Close handles in the middle keep outside placement with >= minGap
  const [lowClose, highClose] = positionLimitLabels(140, 145, 30, 40, 300);
  assert.ok(lowClose + 30 + 4 <= highClose);
  assert.ok(lowClose >= 2 && highClose + 40 <= 298);
  // Both handles near the start edge push high label right to prevent overlap
  const [lowEdge, highEdge] = positionLimitLabels(10, 20, 30, 40, 120);
  assert.ok(lowEdge >= 2);
  assert.ok(lowEdge + 30 + 4 <= highEdge);
  assert.ok(highEdge + 40 <= 118);
  // Tiny container guard
  assert.deepEqual(positionLimitLabels(0, 2, 30, 40, 3), [2, 2]);
});
