//! Full-resolution display copies; statistics always use scientific f64 values.
use crate::protocol::Buffer;
use rayon::prelude::*;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone)]
pub struct Raster {
    pub metadata: Value,
    pub buffer: Buffer,
    statistics: Option<Arc<ImageStatistics>>,
    #[cfg(any(feature = "dioptrin", test))]
    correction_distribution: Option<Arc<Distribution>>,
    masked_pixels: Option<usize>,
}
impl Raster {
    pub fn image(values: &[f64], shape: [usize; 2]) -> Self {
        Self::with_levels(values, shape, "percentile", 2.5, true)
    }
    pub(crate) fn correction(
        values: &[f64],
        shape: [usize; 2],
        mode: &str,
        percentile: f64,
    ) -> Self {
        let mut trace =
            crate::frame_trace::FrameTrace::new("correction-raster", values.len() as u64);
        let buffer = Buffer::new(display_bytes(values));
        trace.mark("display conversion and fingerprint");
        let distribution = Arc::new(distribution(values));
        trace.mark("full pixel histogram");
        let limits = if mode == "mean3std" {
            levels(values, shape, mode, percentile, false)
        } else {
            distribution.levels(values, mode, percentile)
        };
        trace.mark("exact source-precision levels");
        let mut metadata = base(shape, "f32le", &buffer);
        metadata["limits"] = json!(limits);
        metadata["autoLevels"] = json!({"mode":mode,"percentile":percentile,"filter_gaps":false});
        metadata["histogram"] = distribution.metadata();
        Self {
            metadata,
            buffer,
            statistics: None,
            #[cfg(any(feature = "dioptrin", test))]
            correction_distribution: Some(distribution),
            masked_pixels: None,
        }
    }
    #[cfg(any(feature = "dioptrin", test))]
    pub(crate) fn relevel_correction(
        mut self,
        values: &[f64],
        shape: [usize; 2],
        mode: &str,
        percentile: f64,
    ) -> Self {
        self.metadata["limits"] = json!(if mode == "mean3std" {
            levels(values, shape, mode, percentile, false)
        } else {
            self.correction_distribution
                .as_ref()
                .unwrap()
                .levels(values, mode, percentile)
        });
        self.metadata["autoLevels"] =
            json!({"mode":mode,"percentile":percentile,"filter_gaps":false});
        self
    }
    fn with_levels(
        values: &[f64],
        shape: [usize; 2],
        mode: &str,
        percentile: f64,
        filter_gaps: bool,
    ) -> Self {
        let mut trace = crate::frame_trace::FrameTrace::new("raster", values.len() as u64);
        let bytes = display_bytes(values);
        trace.mark("f32 conversion");
        let buffer = Buffer::new(bytes);
        trace.mark("buffer fingerprint and shared storage");
        let statistics = (values.len() >= 4096)
            .then(|| ImageStatistics::new(values, shape))
            .flatten()
            .map(Arc::new);
        trace.mark("shared count distribution");
        let mut metadata = base(shape, "f32le", &buffer);
        let full_dist = statistics
            .is_none()
            .then(|| distribution_filtered(values, None));
        metadata["limits"] = json!(
            statistics
                .as_ref()
                .and_then(|s| s.levels(mode, percentile, filter_gaps))
                .or_else(|| {
                    if mode == "mean3std" {
                        levels(values, shape, mode, percentile, filter_gaps)
                    } else {
                        let gap = filter_gaps.then(|| gap_value(values, shape)).flatten();
                        if gap.is_none() {
                            full_dist
                                .as_ref()
                                .and_then(|d| d.levels_filtered(values, None, mode, percentile))
                        } else if values.len() >= 4096 {
                            distribution_filtered(values, gap)
                                .levels_filtered(values, gap, mode, percentile)
                        } else {
                            levels(values, shape, mode, percentile, filter_gaps)
                        }
                    }
                })
                .unwrap_or([0.0, 1.0])
        );
        trace.mark("exact auto levels");
        metadata["autoLevels"] =
            json!({"mode":mode,"percentile":percentile,"filter_gaps":filter_gaps});
        metadata["histogram"] = statistics.as_ref().map_or_else(
            || {
                full_dist
                    .map(|d| d.metadata())
                    .unwrap_or_else(|| histogram(values))
            },
            |s| s.histogram(),
        );
        trace.mark("full pixel histogram");
        Self {
            metadata,
            buffer,
            statistics,
            #[cfg(any(feature = "dioptrin", test))]
            correction_distribution: None,
            masked_pixels: None,
        }
    }
    pub fn shared_mask(values: Arc<Vec<u8>>, shape: [usize; 2]) -> Self {
        let masked_pixels = Some(values.iter().filter(|&&v| v != 0).count());
        let buffer = Buffer::shared(values);
        Self {
            metadata: base(shape, "u8", &buffer),
            buffer,
            statistics: None,
            #[cfg(any(feature = "dioptrin", test))]
            correction_distribution: None,
            masked_pixels,
        }
    }
    pub fn cached_mask_count(&self, values: &Arc<Vec<u8>>) -> Option<usize> {
        Arc::ptr_eq(&self.buffer.bytes, values)
            .then_some(self.masked_pixels)
            .flatten()
    }
    pub fn cached_levels(&self, mode: &str, clipping: f64, filter_gaps: bool) -> Option<[f64; 2]> {
        self.statistics
            .as_ref()?
            .levels(mode, clipping, filter_gaps)
    }
}

fn display_bytes(values: &[f64]) -> Vec<u8> {
    use std::mem::MaybeUninit;
    let total = values
        .len()
        .checked_mul(4)
        .expect("display byte length overflow");
    let mut bytes: Vec<u8> = Vec::with_capacity(total);
    let convert = |source: &[f64], target: &mut [MaybeUninit<u8>]| {
        for (value, out) in source.iter().zip(target.chunks_exact_mut(4)) {
            let le = (*value as f32).to_le_bytes();
            for (slot, b) in out.iter_mut().zip(le) {
                slot.write(b);
            }
        }
    };
    {
        let spare = &mut bytes.spare_capacity_mut()[..total];
        if values.len() >= 1_000_000 {
            let workers = crate::worker_pool::threads();
            let chunk = values.len().div_ceil(workers);
            crate::worker_pool::install(|| {
                values
                    .par_chunks(chunk)
                    .zip(spare.par_chunks_mut(chunk * 4))
                    .for_each(|(source, target)| convert(source, target))
            });
        } else {
            convert(values, spare);
        }
    }
    // SAFETY: `total == values.len() * 4` and every 4-byte chunk is fully written
    // in `convert` before returning.
    unsafe {
        bytes.set_len(total);
    }
    bytes
}

/// Lossless counts shared by the display histogram and exact order statistics.
/// Common detector counts use a bounded dense table; rare high/negative counts
/// use a bounded sparse table. Fractional or high-cardinality data fall back to
/// the general source-precision implementation rather than being approximated.
struct ImageStatistics {
    counts: Vec<(f64, u64)>,
    gap: Option<f64>,
}
struct CountTable {
    dense: Vec<u64>,
    sparse: HashMap<u64, u64>,
}
impl CountTable {
    fn new(values: &[f64]) -> Option<Self> {
        let mut result = Self {
            dense: vec![0; 65_537],
            sparse: HashMap::new(),
        };
        // Detector overflow/gap sentinels recur between ordinary dense counts.
        // Accumulate the current sparse value without hashing every occurrence.
        let mut pending_sparse: Option<(u64, u64)> = None;
        for &value in values {
            if !value.is_finite() {
                continue;
            }
            // Preserve signed-zero behavior through the general implementation.
            if value.trunc() != value || value.to_bits() == (-0.0f64).to_bits() {
                return None;
            }
            if (-1.0..=65_535.0).contains(&value) {
                result.dense[(value + 1.) as usize] += 1;
            } else {
                let bits = value.to_bits();
                if let Some((key, count)) = pending_sparse.as_mut() {
                    if *key == bits {
                        *count += 1;
                        continue;
                    }
                    *result.sparse.entry(*key).or_default() += *count;
                }
                // Include the pending key in the same retained-cache bound.
                if result.sparse.len() == 4096 && !result.sparse.contains_key(&bits) {
                    return None;
                }
                pending_sparse = Some((bits, 1));
            }
        }
        if let Some((bits, count)) = pending_sparse {
            *result.sparse.entry(bits).or_default() += count;
        }
        Some(result)
    }
}
impl ImageStatistics {
    fn new(values: &[f64], shape: [usize; 2]) -> Option<Self> {
        let workers = if values.len() >= 1_000_000 {
            crate::worker_pool::threads()
        } else {
            1
        };
        let mut table = if workers == 1 {
            CountTable::new(values)?
        } else {
            crate::worker_pool::install(|| {
                let tables: Option<Vec<_>> = values
                    .par_chunks(values.len().div_ceil(workers))
                    .map(CountTable::new)
                    .collect();
                let mut tables = tables?.into_iter();
                let mut result = tables.next()?;
                for table in tables {
                    for (a, b) in result.dense.iter_mut().zip(table.dense) {
                        *a += b;
                    }
                    for (key, count) in table.sparse {
                        *result.sparse.entry(key).or_default() += count;
                    }
                }
                Some(result)
            })?
        };
        // Keep the retained cache bounded even if different workers saw disjoint
        // sparse values. Dense and sparse domains never overlap.
        if table.sparse.len() > 4096 {
            return None;
        }
        let mut counts: Vec<_> = table
            .dense
            .into_iter()
            .enumerate()
            .filter(|(_, n)| *n != 0)
            .map(|(index, n)| (index as f64 - 1., n))
            .chain(
                table
                    .sparse
                    .drain()
                    .map(|(bits, n)| (f64::from_bits(bits), n)),
            )
            .collect();
        counts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        Some(Self {
            counts,
            gap: gap_value(values, shape),
        })
    }
    fn levels(&self, mode: &str, clipping: f64, filter_gaps: bool) -> Option<[f64; 2]> {
        if mode == "mean3std" {
            return None;
        }
        let gap = filter_gaps.then_some(self.gap).flatten();
        let selected = || self.counts.iter().filter(|(v, _)| Some(*v) != gap);
        let low = selected().next()?.0;
        let high = selected().next_back()?.0;
        let (low, high) = if mode == "minmax" {
            (low, high)
        } else {
            let count: u64 = selected().map(|(_, n)| n).sum();
            let quantile = |p: f64| {
                let rank = (count - 1) as f64 * p / 100.;
                let index = rank.floor() as u64;
                let fraction = rank - index as f64;
                let mut cumulative = 0;
                let mut first = None;
                for &(value, n) in selected() {
                    cumulative += n;
                    if cumulative > index && first.is_none() {
                        first = Some(value);
                    }
                    if cumulative > index + 1 {
                        return first.unwrap() * (1. - fraction) + value * fraction;
                    }
                }
                first.unwrap_or(high)
            };
            (quantile(clipping), quantile(100. - clipping))
        };
        Some(padded_levels(low, high))
    }
    fn histogram(&self) -> Value {
        let count = self.counts.iter().map(|(_, n)| n).sum::<u64>();
        let (low, high) = histogram_range(
            self.counts.first().map_or(f64::INFINITY, |v| v.0),
            self.counts.last().map_or(f64::NEG_INFINITY, |v| v.0),
            count,
        );
        let mut counts = vec![0u64; 256];
        for &(value, n) in &self.counts {
            let index = (((value.asinh() - low) / (high - low) * 256.) as usize).min(255);
            counts[index] += n;
        }
        histogram_metadata(low, high, counts, count)
    }
}
fn base([height, width]: [usize; 2], dtype: &str, buffer: &Buffer) -> Value {
    json!({"width": width, "height": height, "fullWidth": width, "fullHeight": height,
        "step": 1, "dtype": dtype, "limits": [0, 1], "bufferId": buffer.id})
}
fn percentile(values: &mut [f64], p: f64) -> f64 {
    let rank = (values.len() - 1) as f64 * p / 100.0;
    let i = rank.floor() as usize;
    let fraction = rank - i as f64;
    let (_, value, right) = values.select_nth_unstable_by(i, f64::total_cmp);
    let next = right
        .iter()
        .min_by(|a, b| a.total_cmp(b))
        .copied()
        .unwrap_or(*value);
    *value * (1.0 - fraction) + next * fraction
}
// Exact order statistics for bounded integer counts. Every pixel contributes;
// floating/corrected or wide-range data retain the general selection algorithm.
fn integer_percentiles(
    values: impl Iterator<Item = f64>,
    count: usize,
    low: f64,
    high: f64,
    clipping: f64,
) -> Option<(f64, f64)> {
    let span = high - low;
    if low.fract() != 0. || high.fract() != 0. {
        return None;
    }
    let bins = span.min(65_536.) as usize + 1;
    if bins > count.saturating_mul(4) {
        return None;
    }
    let mut counts = vec![0usize; bins];
    let mut overflow = 0;
    for v in values {
        if v.fract() != 0. {
            return None;
        }
        let offset = v - low;
        if offset < bins as f64 {
            counts[offset as usize] += 1;
        } else {
            overflow += 1;
        }
    }
    let quantile = |p: f64| {
        let rank = (count - 1) as f64 * p / 100.;
        let index = rank.floor() as usize;
        let fraction = rank - index as f64;
        let mut cumulative = 0;
        let mut first = None;
        for (offset, &n) in counts.iter().enumerate() {
            cumulative += n;
            if cumulative > index && first.is_none() {
                first = Some(low + offset as f64);
            }
            if cumulative > index + 1 {
                return Some(first.unwrap() * (1. - fraction) + (low + offset as f64) * fraction);
            }
        }
        if overflow == 0 {
            Some(first.unwrap_or(high))
        } else {
            None
        }
    };
    Some((quantile(clipping)?, quantile(100. - clipping)?))
}
fn compensated_sum(values: impl Iterator<Item = f64>) -> f64 {
    let (mut sum, mut correction) = (0., 0.);
    for value in values {
        let adjusted = value - correction;
        let next = sum + adjusted;
        correction = (next - sum) - adjusted;
        sum = next;
    }
    sum
}
/// Same gap rule as the existing desktop: repeated constant columns, then rows.
fn gap_value(values: &[f64], [height, width]: [usize; 2]) -> Option<f64> {
    for transpose in [false, true] {
        let (rows, cols) = if transpose {
            (width, height)
        } else {
            (height, width)
        };
        let at = |r, c| {
            values[if transpose {
                c * width + r
            } else {
                r * width + c
            }]
        };
        let mut candidates: Vec<f64> = (0..cols)
            .filter(|&c| (0..rows).all(|r| at(r, c) == at(0, c)))
            .map(|c| at(0, c))
            .collect();
        candidates.sort_by(f64::total_cmp);
        let mut best = None;
        let mut best_count = 1;
        let mut i = 0;
        while i < candidates.len() {
            let mut end = i + 1;
            while end < candidates.len() && candidates[end] == candidates[i] {
                end += 1;
            }
            if end - i > best_count && end - i < cols {
                best = Some(candidates[i]);
                best_count = end - i;
            }
            i = end;
        }
        if best.is_some() {
            return best;
        }
    }
    None
}
pub fn levels(
    values: &[f64],
    shape: [usize; 2],
    mode: &str,
    clipping: f64,
    filter_gaps: bool,
) -> Option<[f64; 2]> {
    let gap = filter_gaps.then(|| gap_value(values, shape)).flatten();
    let selected = || {
        values
            .iter()
            .copied()
            .filter(move |v| v.is_finite() && Some(*v) != gap)
    };
    let (mut count, mut min, mut max) = (0usize, f64::INFINITY, f64::NEG_INFINITY);
    for value in selected() {
        count += 1;
        if value.total_cmp(&min).is_lt() {
            min = value;
        }
        if value.total_cmp(&max).is_gt() {
            max = value;
        }
    }
    if count == 0 {
        return None;
    }
    let (low, high) = match mode {
        "minmax" => (min, max),
        "mean3std" => {
            let mut finite: Vec<_> = selected().collect();
            finite.sort_by(f64::total_cmp);
            // Shifted population variance avoids cancellation at large offsets.
            let offset = min;
            let mean_shift =
                compensated_sum(finite.iter().map(|v| v - offset)) / finite.len() as f64;
            let mean = offset + mean_shift;
            let std = (compensated_sum(finite.iter().map(|v| (v - offset - mean_shift).powi(2)))
                / finite.len() as f64)
                .sqrt();
            (min.max(mean - 3.0 * std), max.min(mean + 3.0 * std))
        }
        _ => integer_percentiles(selected(), count, min, max, clipping).unwrap_or_else(|| {
            if count >= 4096 {
                let dist = distribution_filtered(values, gap);
                if let Some(pair) = dist.levels_filtered_unpadded(values, gap, mode, clipping) {
                    return pair;
                }
            }
            let mut finite: Vec<_> = selected().collect();
            (
                percentile(&mut finite, clipping),
                percentile(&mut finite, 100.0 - clipping),
            )
        }),
    };
    Some(padded_levels(low, high))
}
fn padded_levels(low: f64, high: f64) -> [f64; 2] {
    [
        low,
        if high <= low {
            low + 1.0_f64.max(low.abs() * 1e-6)
        } else {
            high
        },
    ]
}
fn histogram(values: &[f64]) -> Value {
    distribution(values).metadata()
}
struct Distribution {
    low: f64,
    high: f64,
    min: f64,
    max: f64,
    counts: Vec<u64>,
    count: u64,
}
impl Distribution {
    fn metadata(&self) -> Value {
        histogram_metadata(self.low, self.high, self.counts.clone(), self.count)
    }
    fn levels(&self, values: &[f64], mode: &str, clipping: f64) -> Option<[f64; 2]> {
        self.levels_filtered(values, None, mode, clipping)
    }
    fn levels_filtered(
        &self,
        values: &[f64],
        gap: Option<f64>,
        mode: &str,
        clipping: f64,
    ) -> Option<[f64; 2]> {
        self.levels_filtered_unpadded(values, gap, mode, clipping)
            .map(|(low, high)| padded_levels(low, high))
    }
    fn levels_filtered_unpadded(
        &self,
        values: &[f64],
        gap: Option<f64>,
        mode: &str,
        clipping: f64,
    ) -> Option<(f64, f64)> {
        if self.count == 0 {
            return None;
        }
        if mode == "minmax" || self.min == self.max {
            return Some((self.min, self.max));
        }
        let bracket = |p: f64| {
            let rank = (self.count - 1) as f64 * p / 100.;
            let index = rank.floor() as u64;
            let next = (index + 1).min(self.count - 1);
            let mut cumulative = 0;
            let mut first = None;
            let mut last = 0;
            let mut below = 0;
            for (i, &n) in self.counts.iter().enumerate() {
                if first.is_none() && cumulative + n > index {
                    first = Some(i);
                    below = cumulative;
                }
                cumulative += n;
                if cumulative > next {
                    last = i;
                    break;
                }
            }
            let first = first.unwrap();
            // Use neighboring edges only as a conservative fast filter. Exact
            // membership uses the original histogram expression, so boundary
            // rounding cannot change the selected source samples or ranks.
            let low = if first == 0 {
                f64::NEG_INFINITY
            } else {
                (self.low + (first - 1) as f64 / 256. * (self.high - self.low)).sinh()
            };
            let high = if last == 255 {
                f64::INFINITY
            } else {
                (self.low + (last + 2) as f64 / 256. * (self.high - self.low)).sinh()
            };
            (rank, index, first, last, below, low, high)
        };
        let lo_b = bracket(clipping);
        let hi_b = bracket(100. - clipping);
        let span = self.high - self.low;
        let finish = |candidates: &mut [f64], rank: f64, index: u64, below: u64| {
            let local = (index - below) as usize;
            let (_, value, right) = candidates.select_nth_unstable_by(local, f64::total_cmp);
            let next = right
                .iter()
                .min_by(|a, b| a.total_cmp(b))
                .copied()
                .unwrap_or(*value);
            let fraction = rank - index as f64;
            *value * (1. - fraction) + next * fraction
        };
        if lo_b.3 >= hi_b.2 {
            // Overlapping histogram brackets: collect one shared candidate vector
            // instead of duplicating nearly the whole image twice on constant arrays.
            let min_bucket = lo_b.2.min(hi_b.2);
            let max_bucket = lo_b.3.max(hi_b.3);
            let min_bound = lo_b.5.min(hi_b.5);
            let max_bound = lo_b.6.max(hi_b.6);
            let collect_union = |chunk: &[f64]| -> Vec<f64> {
                let mut out = Vec::new();
                for &v in chunk {
                    if !v.is_finite() || gap == Some(v) || v < min_bound || v > max_bound {
                        continue;
                    }
                    let bucket = (((v.asinh() - self.low) / span * 256.) as usize).min(255);
                    if bucket >= min_bucket && bucket <= max_bucket {
                        out.push(v);
                    }
                }
                out
            };
            let mut union_cand = if values.len() >= 1_000_000 {
                let workers = crate::worker_pool::threads();
                let chunk_size = values.len().div_ceil(workers);
                crate::worker_pool::install(|| {
                    let parts: Vec<_> = values.par_chunks(chunk_size).map(collect_union).collect();
                    let mut all = Vec::with_capacity(parts.iter().map(Vec::len).sum());
                    for p in parts {
                        all.extend(p);
                    }
                    all
                })
            } else {
                collect_union(values)
            };
            let union_below = lo_b.4.min(hi_b.4);
            let lo_val = finish(&mut union_cand, lo_b.0, lo_b.1, union_below);
            let hi_val = finish(&mut union_cand, hi_b.0, hi_b.1, union_below);
            return Some((lo_val, hi_val));
        }
        let collect_pair = |chunk: &[f64]| -> (Vec<f64>, Vec<f64>) {
            let mut c_lo = Vec::new();
            let mut c_hi = Vec::new();
            for &v in chunk {
                if !v.is_finite() || gap == Some(v) {
                    continue;
                }
                let in_lo = v >= lo_b.5 && v <= lo_b.6;
                let in_hi = v >= hi_b.5 && v <= hi_b.6;
                if !(in_lo || in_hi) {
                    continue;
                }
                let bucket = (((v.asinh() - self.low) / span * 256.) as usize).min(255);
                if in_lo && bucket >= lo_b.2 && bucket <= lo_b.3 {
                    c_lo.push(v);
                }
                if in_hi && bucket >= hi_b.2 && bucket <= hi_b.3 {
                    c_hi.push(v);
                }
            }
            (c_lo, c_hi)
        };
        let (mut cand_lo, mut cand_hi) = if values.len() >= 1_000_000 {
            let workers = crate::worker_pool::threads();
            let chunk_size = values.len().div_ceil(workers);
            crate::worker_pool::install(|| {
                let parts: Vec<_> = values.par_chunks(chunk_size).map(collect_pair).collect();
                let mut all_lo = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
                let mut all_hi = Vec::with_capacity(parts.iter().map(|p| p.1.len()).sum());
                for (p_lo, p_hi) in parts {
                    all_lo.extend(p_lo);
                    all_hi.extend(p_hi);
                }
                (all_lo, all_hi)
            })
        } else {
            collect_pair(values)
        };
        Some((
            finish(&mut cand_lo, lo_b.0, lo_b.1, lo_b.4),
            finish(&mut cand_hi, hi_b.0, hi_b.1, hi_b.4),
        ))
    }
}
fn distribution(values: &[f64]) -> Distribution {
    distribution_filtered(values, None)
}
fn distribution_filtered(values: &[f64], gap: Option<f64>) -> Distribution {
    let scan_bounds = |chunk: &[f64]| -> (f64, f64, u64) {
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        let mut count = 0u64;
        for value in chunk
            .iter()
            .copied()
            .filter(|v| v.is_finite() && gap != Some(*v))
        {
            low = low.min(value);
            high = high.max(value);
            count += 1;
        }
        (low, high, count)
    };
    let (low, high, count) = if values.len() >= 1_000_000 {
        let workers = crate::worker_pool::threads();
        let chunk_size = values.len().div_ceil(workers);
        crate::worker_pool::install(|| {
            values.par_chunks(chunk_size).map(scan_bounds).reduce(
                || (f64::INFINITY, f64::NEG_INFINITY, 0u64),
                |(l1, h1, c1), (l2, h2, c2)| (l1.min(l2), h1.max(h2), c1 + c2),
            )
        })
    } else {
        scan_bounds(values)
    };
    let (min, max) = (low, high);
    let (low, high) = histogram_range(low, high, count);
    let buckets = |values: &[f64]| {
        let mut counts = vec![0_u64; 256];
        for value in values
            .iter()
            .copied()
            .filter(|v| v.is_finite() && gap != Some(*v))
        {
            let index = (((value.asinh() - low) / (high - low) * 256.0) as usize).min(255);
            counts[index] += 1;
        }
        counts
    };
    let counts = if values.len() >= 1_000_000 {
        let workers = crate::worker_pool::threads();
        crate::worker_pool::install(|| {
            let tables: Vec<_> = values
                .par_chunks(values.len().div_ceil(workers))
                .map(buckets)
                .collect();
            let mut result = vec![0_u64; 256];
            for table in tables {
                for (a, b) in result.iter_mut().zip(table) {
                    *a += b;
                }
            }
            result
        })
    } else {
        buckets(values)
    };
    Distribution {
        low,
        high,
        min,
        max,
        counts,
        count,
    }
}
fn histogram_range(low: f64, high: f64, count: u64) -> (f64, f64) {
    // asinh is monotone: transform the two extrema, not all pixels twice.
    let (mut low, mut high) = (low.asinh(), high.asinh());
    if count == 0 {
        (0., 1.)
    } else {
        let padding = low.abs().max(high.abs()).max(1.) * 1e-6;
        if high - low < padding {
            low -= padding;
            high += padding;
        }
        (low, high)
    }
}
fn histogram_metadata(low: f64, high: f64, counts: Vec<u64>, count: u64) -> Value {
    let edges: Vec<_> = (0..=256)
        .map(|i| (low + (high - low) * i as f64 / 256.0).sinh())
        .collect();
    json!({"edges": edges, "counts": counts, "finitePixels": count})
}

#[cfg(test)]
mod statistics_tests {
    use super::*;
    #[test]
    fn correction_percentiles_match_full_selection_at_source_precision() {
        let sets = [
            (0..17013)
                .map(|i| 1. + ((i * 15427) % 25013) as f64 / 17.)
                .collect::<Vec<_>>(),
            (0..14017)
                .map(|i| 1. + ((i * 97) % 4093) as f64 * 1e-12)
                .collect(),
            (0..24017).map(|i| ((i * 71) % 101) as f64).collect(),
            (0..12503)
                .map(|i| if i % 19 == 0 { 1e100 } else { 1e-100 })
                .collect(),
            vec![1.; 10001],
            vec![1., 2., 3., f64::NAN, f64::INFINITY],
        ];
        for values in sets {
            let d = distribution(&values);
            for percentile in [0., 0.001, 2.5, 12., 25., 49.999] {
                assert_eq!(
                    d.levels(&values, "percentile", percentile),
                    levels(&values, [1, values.len()], "percentile", percentile, false),
                    "{percentile}"
                );
            }
            assert_eq!(
                d.levels(&values, "minmax", 2.5),
                levels(&values, [1, values.len()], "minmax", 2.5, false)
            );
        }
    }
    #[test]
    fn parallel_display_conversion_preserves_scalar_bytes_including_nonfinite_samples() {
        let mut values: Vec<_> = (0..1_000_013)
            .map(|i| (i as f64 - 500_000.) / 7. + 1e-12)
            .collect();
        let special = [
            0.,
            -0.,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::from_bits(0x7ff123456789abcd),
            f64::MIN_POSITIVE,
            f64::MAX,
            i32::MAX as f64,
            16_777_217.,
        ];
        for (index, value) in special.into_iter().enumerate() {
            values[index * 100_000] = value;
        }
        let expected: Vec<_> = values
            .iter()
            .flat_map(|&v| (v as f32).to_le_bytes())
            .collect();
        assert_eq!(display_bytes(&values), expected);
    }
    #[test]
    fn shared_integer_counts_preserve_full_histogram_and_filtered_exact_levels() {
        let shape = [96, 128];
        for marker in [0., -1., i32::MAX as f64, u32::MAX as f64] {
            let mut values: Vec<_> = (0..shape[0] * shape[1])
                .map(|i| ((i * 997) % 1000) as f64 - 40.)
                .collect();
            for row in 0..shape[0] {
                values[row * shape[1] + 40..row * shape[1] + 44].fill(marker);
            }
            values[9] = 6_383_154.;
            values[10] = f64::NAN;
            values[11] = f64::INFINITY;
            let statistics = ImageStatistics::new(&values, shape).unwrap();
            assert_eq!(statistics.histogram(), histogram(&values));
            for filter in [false, true] {
                assert_eq!(
                    statistics.levels("minmax", 2.5, filter),
                    levels(&values, shape, "minmax", 2.5, filter)
                );
                for percentile in [0., 0.4, 2.5, 25., 49.999999] {
                    assert_eq!(
                        statistics.levels("percentile", percentile, filter),
                        levels(&values, shape, "percentile", percentile, filter)
                    );
                }
            }
        }
        for values in [vec![120.; 4096], vec![f64::NAN; 4096]] {
            let statistics = ImageStatistics::new(&values, [64, 64]).unwrap();
            assert_eq!(statistics.histogram(), histogram(&values));
            assert_eq!(
                statistics.levels("percentile", 2.5, true),
                levels(&values, [64, 64], "percentile", 2.5, true)
            );
        }
    }
    #[test]
    fn parallel_counts_preserve_every_sample_and_fallback_is_bounded() {
        let mut values: Vec<_> = (0..1_048_576).map(|i| ((i * 997) % 1024) as f64).collect();
        values[40] = u32::MAX as f64;
        let statistics = ImageStatistics::new(&values, [1024, 1024]).unwrap();
        assert_eq!(statistics.histogram(), histogram(&values));
        assert_eq!(
            statistics.levels("percentile", 2.5, true),
            levels(&values, [1024, 1024], "percentile", 2.5, true)
        );
        values[41] = 0.5;
        assert!(ImageStatistics::new(&values, [1024, 1024]).is_none());
        assert!(ImageStatistics::new(&[-0., 0.], [1, 2]).is_none());
        let wide: Vec<_> = (0..4097).map(|i| i as f64 + 65_536.).collect();
        assert!(ImageStatistics::new(&wide, [1, 4097]).is_none());
    }
    #[test]
    fn repeated_sparse_sentinels_keep_exact_statistics_and_cardinality_limits() {
        let shape = [128, 128];
        let values: Vec<_> = (0..shape[0] * shape[1])
            .map(|i| match i % 11 {
                0 | 2 | 4 => u32::MAX as f64,
                1 | 5 => -100_000.,
                3 => 1e12,
                6 => f64::NAN,
                _ => (i % 257) as f64,
            })
            .collect();
        let stats = ImageStatistics::new(&values, shape).unwrap();
        assert_eq!(stats.histogram(), histogram(&values));
        for filter in [false, true] {
            for percentile in [0., 2.5, 25., 49.999] {
                assert_eq!(
                    stats.levels("percentile", percentile, filter),
                    levels(&values, shape, "percentile", percentile, filter)
                );
            }
        }
        // Revisit previous sparse keys at the limit, then introduce one more.
        let mut limit: Vec<_> = (0..4096).map(|i| 65_536. + i as f64).collect();
        limit.extend_from_within(..);
        assert_eq!(CountTable::new(&limit).unwrap().sparse.len(), 4096);
        limit.push(1e12);
        assert!(CountTable::new(&limit).is_none());
    }
    #[test]
    fn dense_order_statistics_match_known_interpolated_quantiles_and_reject_float_data() {
        // NumPy's linear percentiles of sorted [0,0,1,1,3,5,8,10].
        let values = [8., 0., 1., 5., 10., 0., 1., 3.];
        assert_eq!(
            integer_percentiles(values.into_iter(), values.len(), 0., 10., 25.),
            Some((0.75, 5.75))
        );
        let outliers: Vec<_> = std::iter::repeat_n(0., 10_000)
            .chain(std::iter::repeat_n(1., 10_000))
            .chain([6_000_000.])
            .collect();
        assert_eq!(
            integer_percentiles(
                outliers.iter().copied(),
                outliers.len(),
                0.,
                6_000_000.,
                25.
            ),
            Some((0., 1.))
        );
        let dominated: Vec<_> = std::iter::repeat_n(0., 10_000)
            .chain(std::iter::repeat_n(6_000_000., 10_001))
            .collect();
        assert_eq!(
            integer_percentiles(
                dominated.iter().copied(),
                dominated.len(),
                0.,
                6_000_000.,
                25.
            ),
            None
        );
        let negative: Vec<_> = values.iter().map(|v| v - 7.).collect();
        assert_eq!(
            integer_percentiles(negative.iter().copied(), negative.len(), -7., 3., 25.),
            Some((-6.25, -1.25))
        );
        assert_eq!(
            integer_percentiles([0., 0.5, 1.].into_iter(), 3, 0., 1., 25.),
            None
        );
        assert_eq!(
            integer_percentiles([0., 2_000_000.].into_iter(), 2, 0., 2_000_000., 25.),
            None
        );
    }
    #[test]
    fn mean_limits_use_population_variance_without_large_offset_cancellation() {
        let mut values = vec![0.; 1000];
        values[0] = -100.;
        values[1] = 100.;
        let result = levels(&values, [100, 10], "mean3std", 2.5, false).unwrap();
        assert!((result[0] + 3. * 20f64.sqrt()).abs() < 1e-12);
        assert!((result[1] - 3. * 20f64.sqrt()).abs() < 1e-12);
    }
    #[test]
    fn filtered_distribution_quantiles_match_direct_sort_with_fractional_floats_and_gaps() {
        let mut values = vec![0.0_f64; 100 * 100];
        for (i, v) in values.iter_mut().enumerate() {
            *v = if i % 50 == 17 {
                -999.0 // simulated constant gap column/value
            } else {
                ((i % 251) as f64) * 0.37 + ((i / 251) as f64) * 1.13
            };
        }
        // Make one full column -999.0 so gap_value detects it
        for r in 0..100 {
            values[r * 100 + 5] = -999.0;
        }
        let gap = gap_value(&values, [100, 100]);
        let mut expected_samples: Vec<f64> = values
            .iter()
            .copied()
            .filter(|v| v.is_finite() && gap != Some(*v))
            .collect();
        let expected = padded_levels(
            percentile(&mut expected_samples, 2.5),
            percentile(&mut expected_samples, 97.5),
        );
        let fast = levels(&values, [100, 100], "percentile", 2.5, true).unwrap();
        assert!((fast[0] - expected[0]).abs() < 1e-12);
        assert!((fast[1] - expected[1]).abs() < 1e-12);
        let raster = Raster::image(&values, [100, 100]);
        let raster_limits = raster.metadata["limits"].as_array().unwrap();
        assert!((raster_limits[0].as_f64().unwrap() - expected[0]).abs() < 1e-12);
        assert!((raster_limits[1].as_f64().unwrap() - expected[1]).abs() < 1e-12);
    }

    #[test]
    fn overlapping_histogram_brackets_match_direct_sort_quantiles() {
        // Nearly constant float image forces lo_b and hi_b into overlapping buckets.
        let mut values: Vec<f64> = (0..5000).map(|i| 100.0 + (i % 7) as f64 * 1e-6).collect();
        values[0] = 50.0;
        values[4999] = 150.0;
        let mut sorted = values.clone();
        let expected = padded_levels(percentile(&mut sorted, 2.5), percentile(&mut sorted, 97.5));
        let fast = levels(&values, [50, 100], "percentile", 2.5, true).unwrap();
        assert!((fast[0] - expected[0]).abs() < 1e-12);
        assert!((fast[1] - expected[1]).abs() < 1e-12);
    }
}
