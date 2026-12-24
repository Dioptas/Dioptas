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
        Self::with_levels_options(values, shape, "percentile", 2.5, true, false)
    }
    pub fn cake(values: &[f64], shape: [usize; 2]) -> Self {
        Self::with_levels_options(values, shape, "percentile", 2.5, true, true)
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
        metadata["histogram"] = distribution.display_histogram(values);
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
    fn with_levels_options(
        values: &[f64],
        shape: [usize; 2],
        mode: &str,
        percentile: f64,
        filter_gaps: bool,
        ignore_zeros: bool,
    ) -> Self {
        let mut trace = crate::frame_trace::FrameTrace::new("raster", values.len() as u64);
        let bytes = display_bytes(values);
        trace.mark("f32 conversion");
        let buffer = Buffer::new(bytes);
        trace.mark("buffer fingerprint and shared storage");
        let statistics = (values.len() >= 4096)
            .then(|| ImageStatistics::with_options(values, shape, ignore_zeros))
            .flatten()
            .map(Arc::new);
        trace.mark("shared count distribution");
        let mut metadata = base(shape, "f32le", &buffer);
        let gap = (statistics.is_none() && filter_gaps && mode != "mean3std")
            .then(|| gap_value_with_options(values, shape, ignore_zeros))
            .flatten();
        let (full_dist, filtered_dist) = if statistics.is_none() {
            if let Some(g) = gap
                && values.len() >= 4096
            {
                let (full, filtered) = distribution_pair_with_options(values, g, ignore_zeros);
                (Some(full), Some(filtered))
            } else {
                (
                    Some(distribution_filtered_with_options(
                        values,
                        None,
                        ignore_zeros,
                    )),
                    None,
                )
            }
        } else {
            (None, None)
        };
        metadata["limits"] = json!(
            statistics
                .as_ref()
                .and_then(|s| s.levels(mode, percentile, filter_gaps))
                .or_else(|| {
                    if mode == "mean3std" {
                        levels_with_options(
                            values,
                            shape,
                            mode,
                            percentile,
                            filter_gaps,
                            ignore_zeros,
                        )
                    } else if gap.is_none() {
                        full_dist.as_ref().and_then(|d| {
                            d.levels_filtered_with_options(
                                values,
                                None,
                                mode,
                                percentile,
                                ignore_zeros,
                            )
                        })
                    } else if let Some(filtered) = filtered_dist.as_ref() {
                        filtered.levels_filtered_with_options(
                            values,
                            gap,
                            mode,
                            percentile,
                            ignore_zeros,
                        )
                    } else {
                        levels_with_options(
                            values,
                            shape,
                            mode,
                            percentile,
                            filter_gaps,
                            ignore_zeros,
                        )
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
                    .map(|d| d.display_histogram_with_options(values, ignore_zeros))
                    .unwrap_or_else(|| histogram_with_options(values, ignore_zeros))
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
        for (value, out) in source.iter().zip(target.as_chunks_mut::<4>().0.iter_mut()) {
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
    #[cfg(test)]
    fn new(values: &[f64]) -> Option<Self> {
        Self::with_options(values, false)
    }
    fn with_options(values: &[f64], ignore_zeros: bool) -> Option<Self> {
        let mut result = Self {
            dense: vec![0; 65_537],
            sparse: HashMap::new(),
        };
        // Detector overflow/gap sentinels recur between ordinary dense counts.
        // Accumulate the current sparse value without hashing every occurrence.
        let mut pending_sparse: Option<(u64, u64)> = None;
        for &value in values {
            if !value.is_finite() || (ignore_zeros && value == 0.0) {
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
    #[cfg(test)]
    fn new(values: &[f64], shape: [usize; 2]) -> Option<Self> {
        Self::with_options(values, shape, false)
    }
    fn with_options(values: &[f64], shape: [usize; 2], ignore_zeros: bool) -> Option<Self> {
        // Fast fractional/signed-zero pre-check before allocating 8x524 KiB
        // integer count tables and spawning Rayon workers (saves ~5 ms on
        // dark-subtracted float frames). Full validation remains in CountTable::with_options.
        let mut probed = 0usize;
        for &v in values.iter() {
            if !v.is_finite() || (ignore_zeros && v == 0.0) {
                continue;
            }
            if v.trunc() != v || v.to_bits() == (-0.0f64).to_bits() {
                return None;
            }
            probed += 1;
            if probed >= 64 {
                break;
            }
        }
        if values.len() > 64 {
            let step = values.len() / 64;
            let mut idx = step;
            let mut strided = 0usize;
            while idx < values.len() && strided < 64 {
                let v = values[idx];
                if v.is_finite() && !(ignore_zeros && v == 0.0) {
                    if v.trunc() != v || v.to_bits() == (-0.0f64).to_bits() {
                        return None;
                    }
                    strided += 1;
                }
                idx += step;
            }
        }
        let workers = if values.len() >= 1_000_000 {
            crate::worker_pool::threads()
        } else {
            1
        };
        let mut table = if workers == 1 {
            CountTable::with_options(values, ignore_zeros)?
        } else {
            crate::worker_pool::install(|| {
                let tables: Option<Vec<_>> = values
                    .par_chunks(values.len().div_ceil(workers))
                    .map(|chunk| CountTable::with_options(chunk, ignore_zeros))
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
            gap: gap_value_with_options(values, shape, ignore_zeros),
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
    fn quantile_all(&self, p: f64, count: u64) -> f64 {
        if self.counts.len() == 1 {
            return self.counts[0].0;
        }
        let rank = (count - 1) as f64 * p / 100.;
        let index = rank.floor() as u64;
        let fraction = rank - index as f64;
        let mut cumulative = 0;
        let mut first = None;
        for &(value, n) in &self.counts {
            cumulative += n;
            if cumulative > index && first.is_none() {
                first = Some(value);
            }
            if cumulative > index + 1 {
                let lo = first.unwrap();
                return if lo == value {
                    lo
                } else {
                    lo * (1. - fraction) + value * fraction
                };
            }
        }
        first.unwrap_or_else(|| self.counts.last().unwrap().0)
    }
    fn histogram(&self) -> Value {
        let count = self.counts.iter().map(|(_, n)| n).sum::<u64>();
        if count == 0 {
            return histogram_metadata(0., 1., 0., 1., vec![0u64; 256], 0);
        }
        let data_min = self.counts.first().unwrap().0;
        let data_max = self.counts.last().unwrap().0;
        let (q_low, q_high) = (
            self.quantile_all(10.0, count),
            self.quantile_all(90.0, count),
        );
        let (p_low, p_high) = if q_high > q_low {
            (q_low, q_high)
        } else {
            (
                self.quantile_all(2.5, count),
                self.quantile_all(97.5, count),
            )
        };
        let (center, scale) = histogram_transform(data_min, data_max, q_low, q_high, p_low, p_high);
        let (low, high) = histogram_range_scaled(data_min, data_max, count, center, scale);
        let span = high - low;
        let mut counts = vec![0u64; 256];
        for &(value, n) in &self.counts {
            let index = (((to_axis(value, center, scale) - low) / span * 256.) as usize).min(255);
            counts[index] += n;
        }
        histogram_metadata(low, high, center, scale, counts, count)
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
/// Scans in row-major order to avoid strided column cache misses on large frames.
#[cfg(test)]
fn gap_value(values: &[f64], shape: [usize; 2]) -> Option<f64> {
    gap_value_with_options(values, shape, false)
}
fn gap_value_with_options(
    values: &[f64],
    [height, width]: [usize; 2],
    ignore_zeros: bool,
) -> Option<f64> {
    if height == 0 || width == 0 {
        return None;
    }
    let skip = |v: f64| v.is_nan() || (ignore_zeros && v == 0.0);
    let pick_mode = |mut candidates: Vec<f64>, limit: usize| -> Option<f64> {
        candidates.sort_by(f64::total_cmp);
        let mut best = None;
        let mut best_count = 1;
        let mut i = 0;
        while i < candidates.len() {
            let mut end = i + 1;
            while end < candidates.len() && candidates[end] == candidates[i] {
                end += 1;
            }
            if end - i > best_count && end - i < limit {
                best = Some(candidates[i]);
                best_count = end - i;
            }
            i = end;
        }
        best
    };
    let row0 = &values[..width];
    let mut active: Vec<usize> = (0..width).filter(|&c| !skip(row0[c])).collect();
    for r in 1..height {
        if active.len() <= 1 {
            break;
        }
        let row = &values[r * width..(r + 1) * width];
        active.retain(|&c| row[c] == row0[c]);
    }
    if active.len() > 1 {
        let col_candidates: Vec<f64> = active.into_iter().map(|c| row0[c]).collect();
        if let Some(found) = pick_mode(col_candidates, width) {
            return Some(found);
        }
    }
    let mut row_candidates = Vec::new();
    for r in 0..height {
        let row = &values[r * width..(r + 1) * width];
        let first = row[0];
        if !skip(first) && row.iter().all(|&v| v == first) {
            row_candidates.push(first);
        }
    }
    pick_mode(row_candidates, height)
}
pub fn levels(
    values: &[f64],
    shape: [usize; 2],
    mode: &str,
    clipping: f64,
    filter_gaps: bool,
) -> Option<[f64; 2]> {
    levels_with_options(values, shape, mode, clipping, filter_gaps, false)
}
pub fn cake_levels(
    values: &[f64],
    shape: [usize; 2],
    mode: &str,
    clipping: f64,
    filter_gaps: bool,
) -> Option<[f64; 2]> {
    levels_with_options(values, shape, mode, clipping, filter_gaps, true)
}
fn levels_with_options(
    values: &[f64],
    shape: [usize; 2],
    mode: &str,
    clipping: f64,
    filter_gaps: bool,
    ignore_zeros: bool,
) -> Option<[f64; 2]> {
    let gap = filter_gaps
        .then(|| gap_value_with_options(values, shape, ignore_zeros))
        .flatten();
    let selected = || {
        values
            .iter()
            .copied()
            .filter(move |v| v.is_finite() && !(ignore_zeros && *v == 0.0) && Some(*v) != gap)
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
                let dist = distribution_filtered_with_options(values, gap, ignore_zeros);
                if let Some(pair) = dist.levels_filtered_unpadded_with_options(
                    values,
                    gap,
                    mode,
                    clipping,
                    ignore_zeros,
                ) {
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
#[cfg(test)]
fn histogram(values: &[f64]) -> Value {
    histogram_with_options(values, false)
}
fn histogram_with_options(values: &[f64], ignore_zeros: bool) -> Value {
    distribution_filtered_with_options(values, None, ignore_zeros)
        .display_histogram_with_options(values, ignore_zeros)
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
    fn display_histogram(&self, values: &[f64]) -> Value {
        self.display_histogram_with_options(values, false)
    }
    fn display_histogram_with_options(&self, values: &[f64], ignore_zeros: bool) -> Value {
        if self.count == 0 {
            return histogram_metadata(0., 1., 0., 1., vec![0u64; 256], 0);
        }
        let (q_low, q_high) = self
            .levels_filtered_unpadded_with_options(values, None, "percentile", 10.0, ignore_zeros)
            .unwrap();
        let (p_low, p_high) = if q_high > q_low {
            (q_low, q_high)
        } else {
            self.levels_filtered_unpadded_with_options(
                values,
                None,
                "percentile",
                2.5,
                ignore_zeros,
            )
            .unwrap()
        };
        let (center, scale) = histogram_transform(self.min, self.max, q_low, q_high, p_low, p_high);
        let (low, high) = histogram_range_scaled(self.min, self.max, self.count, center, scale);
        let span = high - low;
        let buckets = |chunk: &[f64]| -> Vec<u64> {
            let mut counts = vec![0u64; 256];
            for &value in chunk {
                if !value.is_finite() || (ignore_zeros && value == 0.0) {
                    continue;
                }
                let index =
                    (((to_axis(value, center, scale) - low) / span * 256.) as usize).min(255);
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
                let mut result = vec![0u64; 256];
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
        histogram_metadata(low, high, center, scale, counts, self.count)
    }
    fn levels(&self, values: &[f64], mode: &str, clipping: f64) -> Option<[f64; 2]> {
        self.levels_filtered_with_options(values, None, mode, clipping, false)
    }
    #[cfg(test)]
    fn levels_filtered(
        &self,
        values: &[f64],
        gap: Option<f64>,
        mode: &str,
        clipping: f64,
    ) -> Option<[f64; 2]> {
        self.levels_filtered_with_options(values, gap, mode, clipping, false)
    }
    fn levels_filtered_with_options(
        &self,
        values: &[f64],
        gap: Option<f64>,
        mode: &str,
        clipping: f64,
        ignore_zeros: bool,
    ) -> Option<[f64; 2]> {
        self.levels_filtered_unpadded_with_options(values, gap, mode, clipping, ignore_zeros)
            .map(|(low, high)| padded_levels(low, high))
    }
    fn levels_filtered_unpadded_with_options(
        &self,
        values: &[f64],
        gap: Option<f64>,
        mode: &str,
        clipping: f64,
        ignore_zeros: bool,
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
            if *value == next {
                *value
            } else {
                *value * (1. - fraction) + next * fraction
            }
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
                    if !v.is_finite()
                        || (ignore_zeros && v == 0.0)
                        || gap == Some(v)
                        || v < min_bound
                        || v > max_bound
                    {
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
                if !v.is_finite() || (ignore_zeros && v == 0.0) || gap == Some(v) {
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
    distribution_filtered_with_options(values, None, false)
}
#[cfg(test)]
fn distribution_pair(values: &[f64], gap: f64) -> (Distribution, Distribution) {
    distribution_pair_with_options(values, gap, false)
}
/// Build full and gap-filtered distributions in one bounds pass and one bucket pass
/// so `value.asinh()` is evaluated only once per finite pixel.
fn distribution_pair_with_options(
    values: &[f64],
    gap: f64,
    ignore_zeros: bool,
) -> (Distribution, Distribution) {
    let scan_bounds = |chunk: &[f64]| -> (f64, f64, u64, f64, f64, u64) {
        let mut f_low = f64::INFINITY;
        let mut f_high = f64::NEG_INFINITY;
        let mut f_count = 0u64;
        let mut g_low = f64::INFINITY;
        let mut g_high = f64::NEG_INFINITY;
        let mut g_count = 0u64;
        for &value in chunk {
            if !value.is_finite() || (ignore_zeros && value == 0.0) {
                continue;
            }
            f_low = f_low.min(value);
            f_high = f_high.max(value);
            f_count += 1;
            if value != gap {
                g_low = g_low.min(value);
                g_high = g_high.max(value);
                g_count += 1;
            }
        }
        (f_low, f_high, f_count, g_low, g_high, g_count)
    };
    let (f_low, f_high, f_count, g_low, g_high, g_count) = if values.len() >= 1_000_000 {
        let workers = crate::worker_pool::threads();
        let chunk_size = values.len().div_ceil(workers);
        crate::worker_pool::install(|| {
            values.par_chunks(chunk_size).map(scan_bounds).reduce(
                || {
                    (
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                        0,
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                        0,
                    )
                },
                |(fl1, fh1, fc1, gl1, gh1, gc1), (fl2, fh2, fc2, gl2, gh2, gc2)| {
                    (
                        fl1.min(fl2),
                        fh1.max(fh2),
                        fc1 + fc2,
                        gl1.min(gl2),
                        gh1.max(gh2),
                        gc1 + gc2,
                    )
                },
            )
        })
    } else {
        scan_bounds(values)
    };
    let (f_min, f_max) = (f_low, f_high);
    let (g_min, g_max) = (g_low, g_high);
    let (f_lo_r, f_hi_r) = histogram_range(f_low, f_high, f_count);
    let (g_lo_r, g_hi_r) = histogram_range(g_low, g_high, g_count);
    let f_span = f_hi_r - f_lo_r;
    let g_span = g_hi_r - g_lo_r;
    let buckets = |chunk: &[f64]| -> (Vec<u64>, Vec<u64>) {
        let mut fc = vec![0_u64; 256];
        let mut gc = vec![0_u64; 256];
        for &value in chunk {
            if !value.is_finite() || (ignore_zeros && value == 0.0) {
                continue;
            }
            let a = value.asinh();
            let fi = (((a - f_lo_r) / f_span * 256.0) as usize).min(255);
            fc[fi] += 1;
            if value != gap {
                let gi = (((a - g_lo_r) / g_span * 256.0) as usize).min(255);
                gc[gi] += 1;
            }
        }
        (fc, gc)
    };
    let (f_counts, g_counts) = if values.len() >= 1_000_000 {
        let workers = crate::worker_pool::threads();
        crate::worker_pool::install(|| {
            let tables: Vec<_> = values
                .par_chunks(values.len().div_ceil(workers))
                .map(buckets)
                .collect();
            let mut fc = vec![0_u64; 256];
            let mut gc = vec![0_u64; 256];
            for (ft, gt) in tables {
                for (a, b) in fc.iter_mut().zip(ft) {
                    *a += b;
                }
                for (a, b) in gc.iter_mut().zip(gt) {
                    *a += b;
                }
            }
            (fc, gc)
        })
    } else {
        buckets(values)
    };
    (
        Distribution {
            low: f_lo_r,
            high: f_hi_r,
            min: f_min,
            max: f_max,
            counts: f_counts,
            count: f_count,
        },
        Distribution {
            low: g_lo_r,
            high: g_hi_r,
            min: g_min,
            max: g_max,
            counts: g_counts,
            count: g_count,
        },
    )
}
#[cfg(test)]
fn distribution_filtered(values: &[f64], gap: Option<f64>) -> Distribution {
    distribution_filtered_with_options(values, gap, false)
}
fn distribution_filtered_with_options(
    values: &[f64],
    gap: Option<f64>,
    ignore_zeros: bool,
) -> Distribution {
    let scan_bounds = |chunk: &[f64]| -> (f64, f64, u64) {
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        let mut count = 0u64;
        for value in chunk
            .iter()
            .copied()
            .filter(|v| v.is_finite() && !(ignore_zeros && *v == 0.0) && gap != Some(*v))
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
            .filter(|v| v.is_finite() && !(ignore_zeros && *v == 0.0) && gap != Some(*v))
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
#[inline]
fn to_axis(value: f64, center: f64, scale: f64) -> f64 {
    ((value - center) / scale).asinh()
}
#[inline]
fn from_axis(axis: f64, center: f64, scale: f64) -> f64 {
    center + scale * axis.sinh()
}
fn histogram_transform(
    data_min: f64,
    data_max: f64,
    q_low: f64,
    q_high: f64,
    p_low: f64,
    p_high: f64,
) -> (f64, f64) {
    let (center, scale) = if q_high > q_low {
        (0.5 * (q_low + q_high), 0.5 * (q_high - q_low))
    } else if p_high > p_low {
        (0.5 * (p_low + p_high), 0.5 * (p_high - p_low))
    } else if data_max > data_min {
        (
            p_low,
            ((data_max - data_min) * 0.01)
                .max(p_low.abs() * 1e-6)
                .max(f64::MIN_POSITIVE),
        )
    } else {
        (data_min, 1.0)
    };
    if !center.is_finite() || !scale.is_finite() || scale <= 0.0 {
        (0.0, 1.0)
    } else {
        (center, scale)
    }
}
fn histogram_range_scaled(low: f64, high: f64, count: u64, center: f64, scale: f64) -> (f64, f64) {
    if count == 0 {
        (0., 1.)
    } else {
        let mut low = to_axis(low, center, scale);
        let mut high = to_axis(high, center, scale);
        let padding = low.abs().max(high.abs()).max(1.) * 1e-6;
        if high - low < padding {
            low -= padding;
            high += padding;
        }
        (low, high)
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
fn histogram_metadata(
    low: f64,
    high: f64,
    center: f64,
    scale: f64,
    counts: Vec<u64>,
    count: u64,
) -> Value {
    let edges: Vec<_> = (0..=256)
        .map(|i| from_axis(low + (high - low) * i as f64 / 256.0, center, scale))
        .collect();
    json!({"edges": edges, "counts": counts, "finitePixels": count, "center": center, "scale": scale})
}

/// Convert IEEE-754 f32 bits to BFloat16 (round-to-nearest-even) with canonical quiet NaN.
#[inline]
pub fn f32_bits_to_bf16(bits: u32) -> u16 {
    if (bits & 0x7f80_0000) == 0x7f80_0000 && (bits & 0x007f_ffff) != 0 {
        0x7fc0 // canonical quiet NaN
    } else {
        let round = bits.wrapping_add(0x7fff + ((bits >> 16) & 1));
        (round >> 16) as u16
    }
}

/// Parallelized `f32le` -> `bf16` wire conversion matching `f32_bits_to_bf16` bit-for-bit.
pub fn encode_bf16_full_parallel(src_f32le: &[u8]) -> Vec<u8> {
    use std::mem::MaybeUninit;
    let count = src_f32le.len() / 4;
    let out_len = count * 2;
    let mut out: Vec<u8> = Vec::with_capacity(out_len);
    let convert_chunk = |src: &[u8], dst: &mut [MaybeUninit<u8>]| {
        for (in_b, out_b) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<2>().0.iter_mut())
        {
            let bits = u32::from_le_bytes(*in_b);
            let le = f32_bits_to_bf16(bits).to_le_bytes();
            out_b[0].write(le[0]);
            out_b[1].write(le[1]);
        }
    };
    {
        let spare = &mut out.spare_capacity_mut()[..out_len];
        let src_exact = &src_f32le[..count * 4];
        if src_exact.len() >= 256 * 1024 {
            let workers = crate::worker_pool::threads();
            let chunk_elems = count.div_ceil(workers);
            crate::worker_pool::install(|| {
                src_exact
                    .par_chunks(chunk_elems * 4)
                    .zip(spare.par_chunks_mut(chunk_elems * 2))
                    .for_each(|(s, d)| convert_chunk(s, d));
            });
        } else {
            convert_chunk(src_exact, spare);
        }
    }
    // SAFETY: `spare` is bounded to `out_len == count * 2` and every 2-byte chunk
    // is fully initialized by `convert_chunk`.
    unsafe {
        out.set_len(out_len);
    }
    out
}

/// Parallelized `block x block` finite block-mean `f32le` -> `bf16` preview encoder.
pub fn encode_bf16_block_mean_parallel(
    src_f32le: &[u8],
    w: usize,
    h: usize,
    block: usize,
) -> Vec<u8> {
    use std::mem::MaybeUninit;
    if w == 0 || h == 0 || block == 0 {
        return Vec::new();
    }
    let Some(expected) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    if src_f32le.len() < expected {
        return Vec::new();
    }
    let pw = w.div_ceil(block);
    let ph = h.div_ceil(block);
    let Some(out_len) = pw.checked_mul(ph).and_then(|n| n.checked_mul(2)) else {
        return Vec::new();
    };
    let row_bytes = w * 4;
    let src = &src_f32le[..expected];
    let mut out: Vec<u8> = Vec::with_capacity(out_len);
    let encode_row = |pr: usize, dst_row: &mut [MaybeUninit<u8>]| {
        let r = pr * block;
        let r_end = (r + block).min(h);
        for pc in 0..pw {
            let c = pc * block;
            let c_end = (c + block).min(w);
            let mut sum = 0.0f32;
            let mut finite_count = 0usize;
            let mut first_bits = 0u32;
            let mut have_first = false;
            for rr in r..r_end {
                let row = &src[rr * row_bytes..(rr + 1) * row_bytes];
                for cc in c..c_end {
                    let off = cc * 4;
                    let bits =
                        u32::from_le_bytes([row[off], row[off + 1], row[off + 2], row[off + 3]]);
                    if !have_first {
                        first_bits = bits;
                        have_first = true;
                    }
                    let val = f32::from_bits(bits);
                    if val.is_finite() {
                        sum += val;
                        finite_count += 1;
                    }
                }
            }
            let out_bits = if finite_count > 0 {
                (sum / (finite_count as f32)).to_bits()
            } else {
                first_bits
            };
            let le = f32_bits_to_bf16(out_bits).to_le_bytes();
            let o = pc * 2;
            dst_row[o].write(le[0]);
            dst_row[o + 1].write(le[1]);
        }
    };
    {
        let spare = &mut out.spare_capacity_mut()[..out_len];
        if w.saturating_mul(h) >= 256 * 1024 {
            crate::worker_pool::install(|| {
                spare
                    .par_chunks_mut(pw * 2)
                    .enumerate()
                    .for_each(|(pr, dst_row)| encode_row(pr, dst_row));
            });
        } else {
            for (pr, dst_row) in spare.chunks_exact_mut(pw * 2).enumerate() {
                encode_row(pr, dst_row);
            }
        }
    }
    // SAFETY: `spare` is bounded to `out_len == pw * ph * 2` and `encode_row`
    // writes every pixel `0..pw` of every preview row `0..ph`.
    unsafe {
        out.set_len(out_len);
    }
    out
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

    #[test]
    fn parallel_bf16_full_and_block_mean_match_scalar_reference() {
        // Independent BF16 rounding oracle checks (halfway ties-to-even, -0.0, subnormals, Inf, NaN).
        assert_eq!(f32_bits_to_bf16(0x3f80_8000), 0x3f80); // 1.0 + tie -> even (0x3f80)
        assert_eq!(f32_bits_to_bf16(0x3f81_8000), 0x3f82); // odd + tie -> even (0x3f82)
        assert_eq!(f32_bits_to_bf16(0x8000_0000), 0x8000); // -0.0 preserved
        assert_eq!(f32_bits_to_bf16(0x0000_0001), 0x0000); // tiny subnormal -> +0.0
        assert_eq!(f32_bits_to_bf16(0x7f80_0000), 0x7f80); // +Inf
        assert_eq!(f32_bits_to_bf16(0xff80_0000), 0xff80); // -Inf
        assert_eq!(f32_bits_to_bf16(0x7f80_0001), 0x7fc0); // signaling NaN -> canonical qNaN
        assert_eq!(f32_bits_to_bf16(0xffff_ffff), 0x7fc0); // negative payload NaN -> canonical qNaN

        // Test both serial (19x13) and parallel (513x513 >= 262,144 pixels) odd-sized rasters.
        for (w, h) in [(19usize, 13usize), (513usize, 513usize)] {
            let mut vals = Vec::with_capacity(w * h);
            for i in 0..(w * h) {
                vals.push((i as f32) * 0.37 - 42.5);
            }
            vals[0] = f32::NAN;
            vals[1] = f32::INFINITY;
            vals[2] = f32::NEG_INFINITY;
            // All-NaN 2x2 block at (0, 2..4) and (1, 2..4)
            for r in 0..2 {
                for c in 2..4 {
                    vals[r * w + c] = f32::NAN;
                }
            }
            // Subnormal + negative zero + halfway ties
            vals[5] = f32::from_bits(1);
            vals[6] = -0.0_f32;
            vals[7] = f32::from_bits(0x3f80_8000);
            vals[8] = f32::from_bits(0x3f81_8000);
            let mut raw = Vec::with_capacity(vals.len() * 4);
            for v in &vals {
                raw.extend_from_slice(&v.to_le_bytes());
            }

            // Full 1x1 bf16 parity
            let full = encode_bf16_full_parallel(&raw);
            assert_eq!(full.len(), vals.len() * 2);
            for (i, v) in vals.iter().enumerate() {
                let got = u16::from_le_bytes([full[i * 2], full[i * 2 + 1]]);
                let exp = f32_bits_to_bf16(v.to_bits());
                assert_eq!(got, exp, "full mismatch for {w}x{h} at {i}");
            }

            // 2x2 and 4x4 block-mean parity (including odd edge blocks)
            for block in [2usize, 4usize] {
                let bm = encode_bf16_block_mean_parallel(&raw, w, h, block);
                let pw = w.div_ceil(block);
                let ph = h.div_ceil(block);
                assert_eq!(bm.len(), pw * ph * 2);
                let mut expected = Vec::with_capacity(pw * ph * 2);
                for r in (0..h).step_by(block) {
                    let r_end = (r + block).min(h);
                    for c in (0..w).step_by(block) {
                        let c_end = (c + block).min(w);
                        let mut sum = 0.0f32;
                        let mut count = 0usize;
                        let mut first_bits = 0u32;
                        let mut have_first = false;
                        for rr in r..r_end {
                            for cc in c..c_end {
                                let bits = vals[rr * w + cc].to_bits();
                                if !have_first {
                                    first_bits = bits;
                                    have_first = true;
                                }
                                let fv = f32::from_bits(bits);
                                if fv.is_finite() {
                                    sum += fv;
                                    count += 1;
                                }
                            }
                        }
                        let out_bits = if count > 0 {
                            (sum / (count as f32)).to_bits()
                        } else {
                            first_bits
                        };
                        expected.extend_from_slice(&f32_bits_to_bf16(out_bits).to_le_bytes());
                    }
                }
                assert_eq!(bm, expected, "{w}x{h} block={block} mismatch");
            }
        }
    }

    #[test]
    fn image_statistics_precheck_rejects_fractional_and_negative_zero() {
        let frac = vec![10.5_f64; 10_000];
        assert!(ImageStatistics::new(&frac, [100, 100]).is_none());
        let mut late_frac = vec![10.0_f64; 10_000];
        late_frac[9999] = 10.25;
        assert!(ImageStatistics::new(&late_frac, [100, 100]).is_none());
        let mut neg_zero = vec![1.0_f64; 10_000];
        neg_zero[512] = -0.0;
        assert!(ImageStatistics::new(&neg_zero, [100, 100]).is_none());
    }

    #[test]
    fn row_major_gap_value_and_distribution_pair_match_reference() {
        // Constant columns beat nothing.
        let mut col_gap = vec![0.0_f64; 8 * 6];
        for r in 0..8 {
            for c in 0..6 {
                col_gap[r * 6 + c] = if c == 1 || c == 4 {
                    -1.0
                } else {
                    (r * 10 + c) as f64 + 0.25
                };
            }
        }
        assert_eq!(gap_value(&col_gap, [8, 6]), Some(-1.0));

        // Constant rows when no repeated constant column exists.
        let mut row_gap = vec![0.0_f64; 6 * 8];
        for r in 0..6 {
            for c in 0..8 {
                row_gap[r * 8 + c] = if r == 2 || r == 5 {
                    -5.0
                } else {
                    (r * 10 + c) as f64 + 0.5
                };
            }
        }
        assert_eq!(gap_value(&row_gap, [6, 8]), Some(-5.0));

        // All-constant frame has no gap (mode count equals cols/rows).
        assert_eq!(gap_value(&[3.0; 16], [4, 4]), None);

        // No repeated constant rows or columns.
        let ramp: Vec<f64> = (0..16).map(|i| i as f64 + 0.1).collect();
        assert_eq!(gap_value(&ramp, [4, 4]), None);

        // Fused distribution_pair matches two independent distribution_filtered passes bit-for-bit.
        let mut values = Vec::with_capacity(64 * 80);
        for r in 0..64 {
            for c in 0..80 {
                let v = if c == 10 || c == 40 {
                    -1.0
                } else {
                    ((r * 80 + c) as f64) * 0.37 + 0.1
                };
                values.push(v);
            }
        }
        let (full, filt) = distribution_pair(&values, -1.0);
        let ref_full = distribution_filtered(&values, None);
        let ref_filt = distribution_filtered(&values, Some(-1.0));
        assert_eq!(full.low.to_bits(), ref_full.low.to_bits());
        assert_eq!(full.high.to_bits(), ref_full.high.to_bits());
        assert_eq!(full.min.to_bits(), ref_full.min.to_bits());
        assert_eq!(full.max.to_bits(), ref_full.max.to_bits());
        assert_eq!(full.counts, ref_full.counts);
        assert_eq!(full.count, ref_full.count);
        assert_eq!(filt.low.to_bits(), ref_filt.low.to_bits());
        assert_eq!(filt.high.to_bits(), ref_filt.high.to_bits());
        assert_eq!(filt.min.to_bits(), ref_filt.min.to_bits());
        assert_eq!(filt.max.to_bits(), ref_filt.max.to_bits());
        assert_eq!(filt.counts, ref_filt.counts);
        assert_eq!(filt.count, ref_filt.count);
        let got_lim = filt
            .levels_filtered(&values, Some(-1.0), "percentile", 2.5)
            .unwrap();
        let ref_lim = ref_filt
            .levels_filtered(&values, Some(-1.0), "percentile", 2.5)
            .unwrap();
        assert_eq!(got_lim[0].to_bits(), ref_lim[0].to_bits());
        assert_eq!(got_lim[1].to_bits(), ref_lim[1].to_bits());

        // Exercise NaNs and mixed signed zeros at the 4096-element boundary.
        let mut edge = vec![0.0_f64; 4096];
        for (i, v) in edge.iter_mut().enumerate() {
            *v = match i % 7 {
                0 => -0.0,
                1 => f64::NAN,
                2 => -1.0,
                _ => (i as f64) * 0.125,
            };
        }
        let (ef, eg) = distribution_pair(&edge, -1.0);
        let erf = distribution_filtered(&edge, None);
        let erg = distribution_filtered(&edge, Some(-1.0));
        assert_eq!(ef.low.to_bits(), erf.low.to_bits());
        assert_eq!(ef.high.to_bits(), erf.high.to_bits());
        assert_eq!(ef.counts, erf.counts);
        assert_eq!(eg.low.to_bits(), erg.low.to_bits());
        assert_eq!(eg.high.to_bits(), erg.high.to_bits());
        assert_eq!(eg.counts, erg.counts);
    }

    #[test]
    fn adaptive_histogram_is_unimodal_across_zero_for_signed_background_subtracted_data() {
        // Deterministic pseudo-Gaussian around 0 (sigma = 50) plus wide signed tails.
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut next_uniform = || -> f64 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let n = 40_000;
        let mut values = Vec::with_capacity(n + 200);
        for _ in 0..n {
            // Irwin-Hall approximation of N(0, 1) scaled to sigma = 50.
            let sum: f64 = (0..12).map(|_| next_uniform()).sum();
            values.push((sum - 6.0) * 50.0);
        }
        for i in 0..100 {
            values.push(-2000.0 + i as f64 * 10.0);
            values.push(1000.0 + i as f64 * 40.0);
        }
        let h = histogram(&values);
        let center = h["center"].as_f64().unwrap();
        let scale = h["scale"].as_f64().unwrap();
        let finite = h["finitePixels"].as_u64().unwrap();
        assert_eq!(finite, values.len() as u64);
        assert!(center.abs() < 5.0, "expected center near 0, got {center}");
        assert!(scale >= 50.0, "expected scale >= 50, got {scale}");
        let edges: Vec<f64> = h["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let counts: Vec<u64> = h["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(counts.iter().sum::<u64>(), finite);
        assert!(edges.windows(2).all(|w| w[1] > w[0]));
        let peak = *counts.iter().max().unwrap();
        let zero_bin = edges
            .windows(2)
            .position(|w| w[0] <= 0.0 && 0.0 <= w[1])
            .unwrap();
        assert!(
            counts[zero_bin] as f64 >= peak as f64 * 0.8,
            "expected no middle dip around zero: zero_bin={} count={} peak={}",
            zero_bin,
            counts[zero_bin],
            peak
        );
    }

    #[test]
    fn adaptive_histogram_focuses_core_range_despite_gap_sentinels_and_outliers() {
        // Pilatus-like: -2 gaps + core 50..250.
        let mut pilatus: Vec<f64> = (0..10_000)
            .map(|i| {
                if i % 20 == 0 {
                    -2.0
                } else {
                    50.0 + (i % 200) as f64
                }
            })
            .collect();
        pilatus[5] = 50_000.0;
        let ps = ImageStatistics::new(&pilatus, [100, 100]).unwrap();
        let ph = ps.histogram();
        assert_eq!(ph, histogram(&pilatus));
        let pc = ph["center"].as_f64().unwrap();
        let psc = ph["scale"].as_f64().unwrap();
        assert!((100.0..=200.0).contains(&pc), "pilatus center={pc}");
        assert!((50.0..=150.0).contains(&psc), "pilatus scale={psc}");

        // Eiger-like: 8% u32::MAX gaps + core 10..410.
        let eiger: Vec<f64> = (0..10_000)
            .map(|i| {
                if i % 100 < 8 {
                    u32::MAX as f64
                } else {
                    10.0 + (i % 400) as f64
                }
            })
            .collect();
        let es = ImageStatistics::new(&eiger, [100, 100]).unwrap();
        let eh = es.histogram();
        assert_eq!(eh, histogram(&eiger));
        let ec = eh["center"].as_f64().unwrap();
        let esc = eh["scale"].as_f64().unwrap();
        assert!((150.0..=300.0).contains(&ec), "eiger center={ec}");
        assert!((120.0..=250.0).contains(&esc), "eiger scale={esc}");

        // Cake-like: 30% zeros + signal 500..1000.
        let cake: Vec<f64> = (0..10_000)
            .map(|i| {
                if i % 10 < 3 {
                    0.0
                } else {
                    500.0 + (i % 500) as f64
                }
            })
            .collect();
        let cs = ImageStatistics::new(&cake, [100, 100]).unwrap();
        let ch = cs.histogram();
        assert_eq!(ch, histogram(&cake));
        let cc = ch["center"].as_f64().unwrap();
        let csc = ch["scale"].as_f64().unwrap();
        assert!((350.0..=600.0).contains(&cc), "cake center={cc}");
        assert!((350.0..=550.0).contains(&csc), "cake scale={csc}");
    }

    #[test]
    fn cake_auto_levels_and_histogram_ignore_zero_background() {
        let int_cake: Vec<f64> = (0..10_000)
            .map(|i| {
                if i % 5 < 3 {
                    0.0
                } else {
                    500.0 + (i % 501) as f64
                }
            })
            .collect();
        let float_cake: Vec<f64> = (0..10_000)
            .map(|i| {
                if i % 5 < 3 {
                    if i % 2 == 0 { 0.0 } else { -0.0 }
                } else {
                    500.25 + (i % 500) as f64
                }
            })
            .collect();
        for (name, data) in [("integer", &int_cake), ("float", &float_cake)] {
            let raster = Raster::cake(data, [100, 100]);
            let limits = raster.metadata["limits"].as_array().unwrap();
            let lo = limits[0].as_f64().unwrap();
            let hi = limits[1].as_f64().unwrap();
            assert!(
                lo >= 500.0 && hi > lo,
                "{name} cake initial limits included zero: [{lo}, {hi}]"
            );
            let hist_total: u64 = raster.metadata["histogram"]["counts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .sum();
            assert_eq!(hist_total, 4_000, "{name} histogram count");
            for mode in ["percentile", "minmax", "mean3std"] {
                for filter_gaps in [false, true] {
                    let cached = raster.cached_levels(mode, 2.5, filter_gaps);
                    let direct = cake_levels(data, [100, 100], mode, 2.5, filter_gaps).unwrap();
                    if let Some(c) = cached {
                        assert!(
                            c[0] >= 500.0 && c[1] > c[0],
                            "{name} cached {mode}/{filter_gaps}: {c:?}"
                        );
                    }
                    assert!(
                        direct[0] >= 500.0 && direct[1] > direct[0],
                        "{name} direct {mode}/{filter_gaps}: {direct:?}"
                    );
                }
            }
        }
        let all_zero = vec![0.0; 100 * 100];
        let zero_raster = Raster::cake(&all_zero, [100, 100]);
        assert_eq!(zero_raster.metadata["limits"], json!([0.0, 1.0]));
        assert_eq!(
            zero_raster.metadata["histogram"]["counts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .sum::<u64>(),
            0
        );
        assert_eq!(
            cake_levels(&all_zero, [100, 100], "percentile", 2.5, true),
            None
        );
    }
}
