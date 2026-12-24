export type HistogramScale = {
  center: number;
  scale: number;
};

export type HistogramBin = {
  top: number;
  bottom: number;
  count: number;
};

export function histogramScaleFor(histogram?: {
  center?: number;
  scale?: number;
}): HistogramScale {
  const center = histogram?.center;
  const scale = histogram?.scale;
  if (
    typeof center === "number" &&
    typeof scale === "number" &&
    Number.isFinite(center) &&
    Number.isFinite(scale) &&
    scale > 0
  ) {
    return { center, scale };
  }
  return { center: 0, scale: 1 };
}

export function toHistogramAxis(
  value: number,
  transform: HistogramScale,
): number {
  return Math.asinh((value - transform.center) / transform.scale);
}

export function fromHistogramAxis(
  axis: number,
  transform: HistogramScale,
): number {
  return transform.center + transform.scale * Math.sinh(axis);
}

export function resampleHistogramBins(
  edges: readonly number[],
  counts: readonly number[],
  transform: HistogramScale,
  viewMin: number,
  viewMax: number,
  plotLength: number,
  padding = 10,
): { bins: HistogramBin[]; peak: number } {
  const total = Math.min(counts.length, Math.max(0, edges.length - 1));
  const span = Math.max(1e-9, viewMax - viewMin);
  if (total === 0 || plotLength <= 0) {
    return { bins: [], peak: 1 };
  }
  let first = -1;
  let last = -1;
  for (let i = 0; i < total; i++) {
    const a0 = toHistogramAxis(edges[i], transform);
    const a1 = toHistogramAxis(edges[i + 1], transform);
    if (a1 >= viewMin && a0 <= viewMax) {
      if (first === -1) first = i;
      last = i;
    }
  }
  if (first === -1) {
    return { bins: [], peak: 1 };
  }
  const visibleCount = last - first + 1;
  const targetBins = Math.max(
    24,
    Math.min(visibleCount, Math.round(plotLength / 3)),
  );
  const group = Math.max(1, Math.round(visibleCount / targetBins));
  const bins: HistogramBin[] = [];
  let maxLog = 0;
  for (let start = first; start <= last; start += group) {
    const end = Math.min(last + 1, start + group);
    let count = 0;
    for (let i = start; i < end; i++) count += counts[i];
    const lo = Math.max(
      viewMin,
      Math.min(viewMax, toHistogramAxis(edges[start], transform)),
    );
    const hi = Math.max(
      viewMin,
      Math.min(viewMax, toHistogramAxis(edges[end], transform)),
    );
    const top = padding + (1 - (hi - viewMin) / span) * plotLength;
    const bottom = padding + (1 - (lo - viewMin) / span) * plotLength;
    bins.push({ top, bottom, count });
    const l = Math.log1p(count);
    if (l > maxLog) maxLog = l;
  }
  return { bins, peak: Math.max(1, maxLog) };
}

const fmt = (n: number) => Number(n.toFixed(2));

export function buildHistogramPaths(
  bins: readonly HistogramBin[],
  peak: number,
  baseX = 42,
  maxWidth = 50,
): { fillPath: string; strokePath: string } {
  const safePeak = Math.max(1, peak);
  const fillParts: string[] = [];
  const strokeParts: string[] = [];
  let i = 0;
  while (i < bins.length) {
    if (bins[i].count <= 0) {
      i++;
      continue;
    }
    const start = i;
    while (i < bins.length && bins[i].count > 0) i++;
    const run = bins.slice(start, i);
    const first = run[0];
    const last = run[run.length - 1];
    const steps: string[] = [];
    for (let j = 0; j < run.length; j++) {
      const bin = run[j];
      const w = (Math.log1p(bin.count) / safePeak) * maxWidth;
      const x = fmt(baseX + w);
      const yBottom = fmt(bin.bottom);
      const yTop = fmt(bin.top);
      steps.push(`L${x} ${yBottom}L${x} ${yTop}`);
    }
    const head = `M${fmt(baseX)} ${fmt(first.bottom)}${steps.join("")}L${fmt(baseX)} ${fmt(last.top)}`;
    fillParts.push(`${head}Z`);
    strokeParts.push(head);
  }
  return { fillPath: fillParts.join(""), strokePath: strokeParts.join("") };
}

export function zoomHistogramRange(
  currentMin: number,
  currentMax: number,
  fullMin: number,
  fullMax: number,
  anchor: number,
  deltaY: number,
): [number, number] | null {
  const fullSpan = fullMax - fullMin;
  const curSpan = currentMax - currentMin;
  if (
    !Number.isFinite(fullSpan) ||
    fullSpan <= 0 ||
    !Number.isFinite(curSpan) ||
    curSpan <= 0
  ) {
    return null;
  }
  if (!Number.isFinite(deltaY) || deltaY === 0) {
    return curSpan < fullSpan * 0.98 ? [currentMin, currentMax] : null;
  }
  const factor = Math.exp(Math.max(-2, Math.min(2, deltaY * 0.002)));
  const minSpan = fullSpan / 200;
  const nextSpan = Math.max(minSpan, Math.min(fullSpan, curSpan * factor));
  if (nextSpan >= fullSpan * 0.98) {
    return null;
  }
  const fraction = Math.max(0, Math.min(1, (anchor - currentMin) / curSpan));
  let nextMin = anchor - fraction * nextSpan;
  let nextMax = nextMin + nextSpan;
  if (nextMin < fullMin) {
    nextMin = fullMin;
    nextMax = fullMin + nextSpan;
  } else if (nextMax > fullMax) {
    nextMax = fullMax;
    nextMin = fullMax - nextSpan;
  }
  return [nextMin, nextMax];
}

export function formatIntensityLimit(value: number, span?: number): string {
  if (!Number.isFinite(value)) return "—";
  if (value === 0) return "0";
  const abs = Math.abs(value);
  const hasSpan = typeof span === "number" && Number.isFinite(span) && span > 0;
  if (abs >= 1e6 || abs < 1e-3) {
    const needed = hasSpan ? Math.ceil(Math.log10(abs / span)) + 1 : 3;
    const sig = Math.min(6, Math.max(3, needed));
    const [mantissa, exp] = value.toExponential(sig - 1).split("e");
    const trimmed = mantissa.replace(/(\.\d*?[1-9])0+$|\.0+$/, "$1");
    return `${trimmed === "-0" ? "0" : trimmed}e${exp}`;
  }
  if (Number.isInteger(value)) return String(value);
  const baseDecimals = abs >= 1000 ? 0 : abs >= 100 ? 1 : abs >= 1 ? 2 : 4;
  const extraDecimals = hasSpan
    ? Math.max(0, Math.ceil(-Math.log10(span)) + 1)
    : 0;
  const decimals = Math.min(5, Math.max(baseDecimals, extraDecimals));
  const trimmed = value
    .toFixed(decimals)
    .replace(/(\.\d*?[1-9])0+$|\.0+$/, "$1");
  return trimmed === "-0" ? "0" : trimmed;
}

export function positionLimitLabels(
  lowPos: number,
  highPos: number,
  lowSize: number,
  highSize: number,
  length: number,
  options?: { margin?: number; offset?: number; minGap?: number },
): [number, number] {
  const margin = options?.margin ?? 2;
  const offset = options?.offset ?? 6;
  const minGap = options?.minGap ?? 4;
  if (length <= 2 * margin) {
    return [margin, margin];
  }
  const clampStart = (pos: number, size: number) =>
    Math.max(margin, Math.min(Math.max(margin, length - margin - size), pos));

  const lowOutside = lowPos - offset - lowSize;
  const highOutside = highPos + offset;
  const lowInside = lowPos + offset;
  const highInside = highPos - offset - highSize;

  let lowStart = clampStart(
    lowOutside >= margin ? lowOutside : lowInside,
    lowSize,
  );
  let highStart = clampStart(
    highOutside + highSize <= length - margin ? highOutside : highInside,
    highSize,
  );

  if (lowStart + lowSize + minGap > highStart) {
    if (lowOutside < margin) {
      highStart = lowStart + lowSize + minGap;
      if (highStart + highSize > length - margin) {
        highStart = clampStart(length - margin - highSize, highSize);
        lowStart = Math.max(margin, highStart - minGap - lowSize);
      }
    } else if (highOutside + highSize > length - margin) {
      lowStart = highStart - minGap - lowSize;
      if (lowStart < margin) {
        lowStart = margin;
        highStart = Math.min(
          Math.max(margin, length - margin - highSize),
          lowStart + lowSize + minGap,
        );
      }
    } else {
      const mid = (lowStart + lowSize + highStart) / 2;
      const total = lowSize + minGap + highSize;
      const blockStart = Math.max(
        margin,
        Math.min(Math.max(margin, length - margin - total), mid - total / 2),
      );
      lowStart = blockStart;
      highStart = blockStart + lowSize + minGap;
    }
  }

  return [lowStart, highStart];
}
