//! Combine physical detector contributions through Dioptrin's shared-grid API.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FactorMatchMethod {
    #[default]
    MedianRatio,
    Huber,
    Integral,
    WeightedLsq,
}

impl FactorMatchMethod {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::MedianRatio => "median_ratio",
            Self::Huber => "huber",
            Self::Integral => "integral",
            Self::WeightedLsq => "weighted_lsq",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::MedianRatio => "Median ratio",
            Self::Huber => "Robust Huber",
            Self::Integral => "Integrated area",
            Self::WeightedLsq => "Weighted LSQ",
        }
    }

    pub(super) fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "median_ratio" => Ok(Self::MedianRatio),
            "huber" => Ok(Self::Huber),
            "integral" => Ok(Self::Integral),
            "weighted_lsq" => Ok(Self::WeightedLsq),
            other => Err(format!(
                "Unsupported factor matching method '{other}'. Expected median_ratio, huber, integral, or weighted_lsq."
            )),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct MatchSummary {
    pub method: FactorMatchMethod,
    pub reference_index: usize,
    pub factors: Vec<f64>,
    pub overlap_bins: usize,
    pub overlap_range: Option<[f64; 2]>,
    pub residual_pct: Option<f64>,
    pub unit: String,
}

impl MatchSummary {
    fn to_json(&self) -> Value {
        json!({
            "method": self.method.as_str(),
            "methodLabel": self.method.label(),
            "referenceIndex": self.reference_index,
            "factors": self.factors,
            "overlapBins": self.overlap_bins,
            "overlapRange": self.overlap_range,
            "residualPct": self.residual_pct,
            "unit": self.unit,
        })
    }
}

pub(super) const DEFAULT_OUTER_EDGE_TRIM: f64 = 0.05;

// Session-only consent covers these exact file frames and live channels.
// Weak references distinguish even a reload of the same path without retaining pixels.
#[derive(Clone, Default)]
struct FixedReference {
    files: Vec<(usize, std::sync::Weak<Vec<f64>>)>,
    sources: Vec<(usize, String)>,
}

impl PartialEq for FixedReference {
    fn eq(&self, other: &Self) -> bool {
        self.sources == other.sources
            && self.files.len() == other.files.len()
            && self
                .files
                .iter()
                .zip(&other.files)
                .all(|((i, a), (j, b))| i == j && a.ptr_eq(b))
    }
}

#[derive(Clone)]
pub(super) struct State {
    fixed_reference: Option<FixedReference>,
    pub patterns: bool,
    pub cakes: bool,
    pub outer_edge_trim: f64,
    pub auto_match: bool,
    pub match_method: FactorMatchMethod,
    pub match_reference: usize,
    pub groups: std::collections::BTreeMap<usize, Option<u8>>,
    pub active_indices: Vec<usize>,
    pub last_match: Option<MatchSummary>,
    pub last_match_error: Option<String>,
    pub pattern: Option<Arc<Value>>,
    pub cake: Option<Raster>,
    pub cake_values: Option<Arc<Vec<f64>>>,
    pub cake_source_unit: Option<String>,
    #[cfg(feature = "dioptrin")]
    pattern_inputs: Option<PatternInputs>,
    #[cfg(feature = "dioptrin")]
    matched_pattern_cache: Option<MatchedPatternCache>,
    #[cfg(feature = "dioptrin")]
    cake_inputs: Option<CakeInputs>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            fixed_reference: None,
            patterns: false,
            cakes: false,
            outer_edge_trim: DEFAULT_OUTER_EDGE_TRIM,
            auto_match: false,
            match_method: FactorMatchMethod::default(),
            match_reference: 0,
            groups: std::collections::BTreeMap::new(),
            active_indices: Vec::new(),
            last_match: None,
            last_match_error: None,
            pattern: None,
            cake: None,
            cake_values: None,
            cake_source_unit: None,
            #[cfg(feature = "dioptrin")]
            pattern_inputs: None,
            #[cfg(feature = "dioptrin")]
            matched_pattern_cache: None,
            #[cfg(feature = "dioptrin")]
            cake_inputs: None,
        }
    }
}

#[cfg(feature = "dioptrin")]
fn optional_arc_ptr_eq<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(feature = "dioptrin")]
#[derive(Clone)]
struct MatchedPatternCache {
    key: Key,
    radial: Vec<f64>,
    azimuthal: Vec<f64>,
    per_det: Vec<DetectorPatternRaw>,
    masks: Vec<Arc<Vec<u8>>>,
    source_images: Vec<Arc<Vec<f64>>>,
    processing_details: Vec<Value>,
    processing_planes: Vec<[Option<Arc<Vec<f64>>>; 4]>,
    detector_meta: Vec<(Option<String>, f64)>,
    active_indices: Vec<usize>,
}

#[cfg(feature = "dioptrin")]
#[derive(Clone)]
struct PatternInputs {
    key: Key,
    source_images: Vec<Arc<Vec<f64>>>,
    /// Populated for detectors where fluorescence normalization or propagated
    /// error arrays depend on processed values/processing masks beyond final mask.
    processed_identity: Vec<Option<Arc<Vec<f64>>>>,
    processing_details: Vec<Value>,
    processing_planes: Vec<[Option<Arc<Vec<f64>>>; 4]>,
    masks: Vec<Arc<Vec<u8>>>,
    detector_meta: Vec<(Option<String>, u64)>,
    errors: bool,
    trim_zeros: bool,
    outer_edge_trim: f64,
    wavelength: f64,
}
#[cfg(feature = "dioptrin")]
impl PatternInputs {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        key: &Key,
        source_images: &[Arc<Vec<f64>>],
        processed_identity: &[Option<Arc<Vec<f64>>>],
        processing_details: &[Value],
        processing_planes: &[[Option<Arc<Vec<f64>>>; 4]],
        masks: &[&[u8]],
        detector_meta: &[(Option<String>, u64)],
        errors: bool,
        trim_zeros: bool,
        outer_edge_trim: f64,
        wavelength: f64,
    ) -> bool {
        self.key == *key
            && self.errors == errors
            && self.trim_zeros == trim_zeros
            && self.outer_edge_trim.to_bits() == outer_edge_trim.to_bits()
            && (self.key.unit != "d_A" || self.wavelength.to_bits() == wavelength.to_bits())
            && self.detector_meta == detector_meta
            && self.processing_details == processing_details
            && self.source_images.len() == source_images.len()
            && self
                .source_images
                .iter()
                .zip(source_images)
                .all(|(a, b)| Arc::ptr_eq(a, b))
            && self.processed_identity.len() == processed_identity.len()
            && self
                .processed_identity
                .iter()
                .zip(processed_identity)
                .all(|(a, b)| optional_arc_ptr_eq(a, b))
            && self.processing_planes.len() == processing_planes.len()
            && self
                .processing_planes
                .iter()
                .zip(processing_planes)
                .all(|(pa, pb)| {
                    pa.iter()
                        .zip(pb.iter())
                        .all(|(a, b)| optional_arc_ptr_eq(a, b))
                })
            && self.masks.len() == masks.len()
            && self
                .masks
                .iter()
                .zip(masks)
                .all(|(a, b)| a.as_slice() == *b)
    }
}

/// Retain a combined cake's declared grid until a scientific input changes.
/// Pattern/display unit changes alone must not resample its intensities.
#[cfg(feature = "dioptrin")]
#[derive(Clone)]
struct CakeInputs {
    key: Key,
    images: Vec<Arc<Vec<f64>>>,
    masks: Vec<Arc<Vec<u8>>>,
}
#[cfg(feature = "dioptrin")]
impl CakeInputs {
    fn matches(&self, key: &Key, images: &[DetectorImage], masks: &[&[u8]]) -> bool {
        self.key.detectors == key.detectors
            && self.key.bins == key.bins
            && self.key.cake_bins == key.cake_bins
            && self.key.polarization == key.polarization
            && self.key.cake_azimuth == key.cake_azimuth
            && self.images.len() == images.len()
            && self
                .images
                .iter()
                .zip(images)
                .all(|(a, (b, _, _))| Arc::ptr_eq(a, b))
            && self.masks.len() == masks.len()
            && self
                .masks
                .iter()
                .zip(masks)
                .all(|(a, b)| a.as_slice() == *b)
    }
}

#[cfg(feature = "dioptrin")]
#[derive(Clone, PartialEq)]
pub(super) struct DetectorKey {
    geometry: Geometry,
    shape: [usize; 2],
    supersampling: usize,
    pyfai: bool,
}
#[cfg(feature = "dioptrin")]
#[derive(Clone, PartialEq)]
pub(super) struct Key {
    detectors: Vec<DetectorKey>,
    unit: String,
    bins: usize,
    cake_bins: usize,
    polarization: f64,
    radial: [f64; 2],
    union_azimuth: [f64; 2],
    pattern_azimuth: [f64; 2],
    cake_azimuth: [f64; 2],
}
#[cfg(feature = "dioptrin")]
struct NativeDetector {
    integrator: dioptrin::integration::Integrator,
    absolute: f64,
}

#[cfg(feature = "dioptrin")]
pub(super) type PerDetectorPatternResult = (Vec<f64>, Vec<f64>, Vec<DetectorPatternRaw>);
#[cfg(feature = "dioptrin")]
pub(super) type PatternContributions = Vec<Vec<Option<f64>>>;

#[cfg(feature = "dioptrin")]
#[derive(Clone)]
pub(super) struct DetectorPatternRaw {
    pub sum_signal: Vec<f64>,
    pub sum_norm: Vec<f64>,
    pub sum_variance: Option<Vec<f64>>,
    pub count: Vec<f64>,
}

#[cfg(feature = "dioptrin")]
const COMBINATION_PLAN_CACHE_MAX: usize = 8;

#[cfg(feature = "dioptrin")]
#[derive(Default)]
pub(super) struct PlanCache {
    entries: std::collections::VecDeque<Plans>,
}

#[cfg(feature = "dioptrin")]
impl PlanCache {
    pub(super) fn plan_array_bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|plan| {
                plan.native_masks.iter().map(Vec::capacity).sum::<usize>()
                    + plan
                        .compatible
                        .iter()
                        .flatten()
                        .map(|d| {
                            d.last_cake_mask.capacity()
                                + d.normalization.capacity() * size_of::<f64>()
                                + crate::integration::lut_bytes(&d.pattern)
                        })
                        .sum::<usize>()
            })
            .sum()
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(super) fn has_coverage(&self, unit_name: &str) -> bool {
        self.entries.iter().any(|p| p.key.unit == unit_name)
    }

    pub(super) fn find_coverage(
        &self,
        unit_name: &str,
        detectors: &[DetectorKey],
    ) -> Option<([f64; 2], [f64; 2])> {
        self.entries
            .iter()
            .rev()
            .find(|p| {
                p.key.unit == unit_name
                    && p.key.detectors.len() == detectors.len()
                    && p.key
                        .detectors
                        .iter()
                        .zip(detectors)
                        .all(|(a, b)| a.geometry == b.geometry && a.shape == b.shape)
            })
            .map(|p| (p.key.radial, p.key.union_azimuth))
    }

    pub(super) fn find_reusable_for_pattern(&self, key: &Key, masks: &[&[u8]]) -> Option<&Plans> {
        self.entries
            .iter()
            .rev()
            .find(|p| p.can_reuse_for_pattern(key, masks))
    }

    pub(super) fn get_or_build(&mut self, key: Key, masks: &[&[u8]]) -> Result<&mut Plans, String> {
        if let Some(pos) = self.entries.iter().position(|p| p.key == key) {
            let entry = self.entries.remove(pos).unwrap();
            self.entries.push_back(entry);
            return Ok(self.entries.back_mut().unwrap());
        }
        let built = Plans::build(key, masks)?;
        if self.entries.len() >= COMBINATION_PLAN_CACHE_MAX {
            self.entries.pop_front();
        }
        self.entries.push_back(built);
        Ok(self.entries.back_mut().unwrap())
    }
}

#[cfg(feature = "dioptrin")]
pub(super) struct Plans {
    pub(super) key: Key,
    native_pattern: Option<Vec<NativeDetector>>,
    cake: Option<dioptrin::multi::MultiIntegrator>,
    native_masks: Vec<Vec<u8>>,
    compatible: Option<Vec<CompatibleDetector>>,
}

#[cfg(feature = "dioptrin")]
struct CompatibleDetector {
    engine: dioptrin::integration::Integrator,
    last_cake_mask: Vec<u8>,
    pattern: dioptrin::lut::Lut1d,
    normalization: Vec<f64>,
    absolute: f64,
    pyfai: bool,
}

#[cfg(feature = "dioptrin")]
fn combine_per_detector_pattern(
    radial: Vec<f64>,
    azimuthal: Vec<f64>,
    mut per_det: Vec<DetectorPatternRaw>,
    size: usize,
    errors: bool,
    outer_edge_trim: f64,
) -> (dioptrin::multi::Multi2dResult, PatternContributions) {
    use dioptrin::lut::IntermediateResult2d;
    let mut total = IntermediateResult2d {
        sum_signal: vec![0.0; size],
        sum_norm: vec![0.0; size],
        sum_variance: errors.then(|| vec![0.0; size]),
        count: vec![0.0; size],
        n_radial: size,
        n_azimuthal: 1,
    };
    trim_detectors_in_overlap(&mut per_det, outer_edge_trim);
    let mut contributions: Vec<Vec<Option<f64>>> = Vec::with_capacity(per_det.len());
    for det in &per_det {
        let mut det_y = Vec::with_capacity(size);
        for bin in 0..size {
            let s = det.sum_signal[bin];
            let n = det.sum_norm[bin];
            det_y.push((n > 0.0).then_some(s / n));
            total.sum_signal[bin] += s;
            total.sum_norm[bin] += n;
            total.count[bin] += det.count[bin];
            if let (Some(tv), Some(v)) = (&mut total.sum_variance, &det.sum_variance) {
                tv[bin] += v[bin];
            }
        }
        contributions.push(det_y);
    }
    let intensity = total
        .sum_signal
        .iter()
        .zip(&total.sum_norm)
        .map(|(&s, &n)| if n == 0.0 { 0.0 } else { s / n })
        .collect();
    let sigma = total.sum_variance.as_ref().map(|v| {
        v.iter()
            .zip(&total.sum_norm)
            .map(|(&v, &n)| if n == 0.0 { 0.0 } else { v.max(0.0).sqrt() / n })
            .collect()
    });
    (
        dioptrin::multi::Multi2dResult {
            radial,
            azimuthal,
            intensity,
            errors: sigma,
            raw: total,
        },
        contributions,
    )
}

#[cfg(feature = "dioptrin")]
fn build_combined_pattern_value(
    mut p: dioptrin::multi::Multi2dResult,
    contributions: PatternContributions,
    active_indices: &[usize],
    detector_meta: &[(Option<String>, f64)],
    unit: &str,
    wavelength: f64,
    trim_zeros: bool,
) -> Value {
    let full_x: Vec<f64> = p
        .radial
        .iter()
        .map(|v| {
            if unit == "d_A" {
                crate::pattern::convert_coordinate(*v, "q_A^-1", "d_A", wavelength)
            } else {
                *v
            }
        })
        .collect();
    let (trim_start, trim_end) = if trim_zeros {
        if let Some(start) = p.intensity.iter().position(|v| *v != 0.0) {
            let end = p.intensity.iter().rposition(|v| *v != 0.0).unwrap() + 1;
            (start, end)
        } else {
            (0, full_x.len())
        }
    } else {
        (0, full_x.len())
    };
    let trimmed_x = &full_x[trim_start..trim_end];
    let palette = ["#38bdf8", "#f97316", "#a3e635", "#e879f9", "#facc15"];
    let combination_curves: Vec<Value> = contributions
        .into_iter()
        .enumerate()
        .filter_map(|(idx, det_y)| {
            let det_slice = &det_y[trim_start..trim_end];
            let first = det_slice.iter().position(Option::is_some)?;
            let last = det_slice.iter().rposition(Option::is_some)?;
            let cx: Vec<f64> = trimmed_x[first..=last].to_vec();
            let cy: Vec<Option<f64>> = det_slice[first..=last].to_vec();
            let config_idx = active_indices.get(idx).copied().unwrap_or(idx);
            let (img_name, factor) = detector_meta
                .get(idx)
                .map(|(n, f)| (n.as_deref(), *f))
                .unwrap_or((None, 1.0));
            let factor_suffix = if (factor - 1.0).abs() > 1e-9 {
                let abs = factor.abs();
                if (0.01..10_000.0).contains(&abs) {
                    format!(" (×{factor:.4})")
                } else {
                    format!(" (×{factor:.3e})")
                }
            } else {
                String::new()
            };
            let name = match img_name {
                Some(n) if !n.is_empty() => {
                    format!("Config {} · {n}{factor_suffix}", config_idx + 1)
                }
                _ => format!("Config {}{factor_suffix}", config_idx + 1),
            };
            Some(json!({
                "name": name,
                "color": palette[config_idx % palette.len()],
                "x": cx,
                "y": cy,
            }))
        })
        .collect();
    let mut x = full_x;
    if trim_zeros {
        crate::integration::trim_zero_edges(&mut x, &mut p.intensity, p.errors.as_mut(), None);
    }
    json!({
        "x": x,
        "y": p.intensity,
        "unit": unit,
        "sigma": p.errors,
        "combinationCurves": combination_curves,
    })
}

#[cfg(feature = "dioptrin")]
fn radial_unit(unit: &str) -> dioptrin::integration::RadialUnit {
    match unit {
        // Combine d-spacing on wavelength-independent Q so multi-wavelength detectors align.
        "q_A^-1" | "d_A" => dioptrin::integration::RadialUnit::QAngstrom,
        "q_nm^-1" => dioptrin::integration::RadialUnit::QNm,
        _ => dioptrin::integration::RadialUnit::TthDeg,
    }
}

#[cfg(feature = "dioptrin")]
pub(super) struct CombinationDetectorState {
    pub settings: Settings,
    pub image: Option<Image>,
    pub processing: crate::processing::Processing,
    pub sub_values: Arc<Vec<f64>>,
    pub variance: Arc<Vec<f64>>,
    pub mask: Arc<Vec<u8>>,
    pub proc_mask: Option<Arc<Vec<u8>>>,
    pub shape: [usize; 2],
    pub refreshed_mask: Option<(Arc<Vec<u8>>, crate::mask_plugins::Plugins)>,
    pub refreshed_sci_gen: Option<u64>,
}

#[cfg(feature = "dioptrin")]
pub(super) type DetectorImage = (Arc<Vec<f64>>, [usize; 2], Arc<Vec<f64>>);

#[cfg(feature = "dioptrin")]
fn build_native_integrators(key: &Key, masks: &[&[u8]]) -> Result<Vec<NativeDetector>, String> {
    use dioptrin::{
        integration::{IntegrationMethod, Integrator},
        mask::Mask,
    };
    let unit = radial_unit(&key.unit);
    let radial = key.radial;
    key.detectors
        .iter()
        .zip(masks)
        .map(
            |(
                DetectorKey {
                    geometry: g,
                    shape,
                    supersampling: ss,
                    ..
                },
                mask,
            )| {
                let native = g.native_geometry(*shape)?;
                let absolute = (native.poni.pixel1 / native.poni.distance)
                    * (native.poni.pixel2 / native.poni.distance);
                if !absolute.is_finite() || absolute <= 0.0 {
                    return Err("Detector solid-angle normalization factor is invalid.".into());
                }
                let mut integrator = Integrator::new(native)
                    .with_method(if *ss > 1 {
                        IntegrationMethod::Supersampled { n_ss: *ss }
                    } else {
                        IntegrationMethod::PixelSplit
                    })
                    .with_fast_math(true)
                    .with_radial_unit(unit)
                    .with_radial_range(radial[0], radial[1])
                    .with_polarization_factor(key.polarization);
                integrator.set_mask(Mask {
                    data: mask.to_vec(),
                    dim1: shape[0],
                    dim2: shape[1],
                });
                Ok(NativeDetector {
                    integrator,
                    absolute,
                })
            },
        )
        .collect()
}

#[cfg(feature = "dioptrin")]
fn build_native_multi(
    key: &Key,
    masks: &[&[u8]],
) -> Result<dioptrin::multi::MultiIntegrator, String> {
    let integrators = build_native_integrators(key, masks)?
        .into_iter()
        .map(|d| d.integrator)
        .collect();
    dioptrin::multi::MultiIntegrator::try_new(integrators)
}

#[cfg(feature = "dioptrin")]
fn positive_percentile(values: &[f64], p: f64) -> Option<f64> {
    let mut pos: Vec<f64> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if pos.is_empty() {
        return None;
    }
    pos.sort_by(|a, b| a.total_cmp(b));
    let idx = ((pos.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    Some(pos[idx.min(pos.len() - 1)])
}

/// Compute the inclusive `(inner_keep_bin, outer_keep_bin)` radial bin indices of a single
/// detector's core (non-edge) coverage for a given `trim_fraction`.
///
/// Steps inward from both the lowest and highest active (`count > 0`) bins by `trim_fraction`
/// of the detector's active bin count plus any sparse corner tail
/// (`< min(trim_fraction, 0.05) * p75`), so masked gaps or stray pixels cannot collapse
/// the detector's real signal.
#[cfg(feature = "dioptrin")]
fn detector_core_bounds(raw: &DetectorPatternRaw, trim_fraction: f64) -> Option<(usize, usize)> {
    if !(trim_fraction.is_finite() && trim_fraction > 0.0) {
        return None;
    }
    let trim_fraction = trim_fraction.min(0.5);
    let active_indices: Vec<usize> = raw
        .count
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| (c > 0.0).then_some(i))
        .collect();
    let active_count = active_indices.len();
    if active_count < 8 {
        return None;
    }
    let radial_cut = ((active_count as f64) * trim_fraction - 1e-12)
        .ceil()
        .max(0.0) as usize;
    let max_inner_pos = (active_count - 1) / 2;
    let min_outer_pos = active_count / 2;
    let mut inner_keep_pos = radial_cut.min(max_inner_pos);
    let mut outer_keep_pos = (active_count - 1)
        .saturating_sub(radial_cut)
        .max(min_outer_pos);

    if let Some(p75) = positive_percentile(&raw.count, 0.75) {
        let cov_thresh = trim_fraction.min(0.05) * p75;
        while inner_keep_pos < max_inner_pos
            && raw.count[active_indices[inner_keep_pos]] < cov_thresh
        {
            inner_keep_pos += 1;
        }
        while outer_keep_pos > min_outer_pos
            && raw.count[active_indices[outer_keep_pos]] < cov_thresh
        {
            outer_keep_pos -= 1;
        }
    }

    Some((
        active_indices[inner_keep_pos],
        active_indices[outer_keep_pos],
    ))
}

/// Trim inner and outer edge bins (and sparse corner tails) of each detector ONLY at radial bins
/// covered by at least one other detector's untrimmed core.
///
/// This removes noisy detector-edge artifacts inside overlap regions without cutting the
/// beginning or end of the full combined pattern and without introducing zero-coverage holes.
#[cfg(feature = "dioptrin")]
fn trim_detectors_in_overlap(detectors: &mut [DetectorPatternRaw], trim_fraction: f64) {
    if detectors.len() < 2 || !(trim_fraction.is_finite() && trim_fraction > 0.0) {
        return;
    }
    let n_bins = detectors.first().map_or(0, |d| d.count.len());
    if n_bins == 0 {
        return;
    }
    let bounds: Vec<Option<(usize, usize)>> = detectors
        .iter()
        .map(|d| detector_core_bounds(d, trim_fraction))
        .collect();

    let mut core_cover = vec![0usize; n_bins];
    for (det, bound) in detectors.iter().zip(&bounds) {
        for (b, &c) in det.count.iter().enumerate() {
            if c > 0.0 {
                let in_core = match *bound {
                    Some((lo, hi)) => b >= lo && b <= hi,
                    None => true,
                };
                if in_core {
                    core_cover[b] += 1;
                }
            }
        }
    }

    for (det, bound) in detectors.iter_mut().zip(&bounds) {
        let Some((lo, hi)) = *bound else {
            continue;
        };
        for b in 0..n_bins {
            if (b < lo || b > hi) && det.count[b] > 0.0 && core_cover[b] > 0 {
                det.sum_signal[b] = 0.0;
                det.sum_norm[b] = 0.0;
                det.count[b] = 0.0;
                if let Some(v) = &mut det.sum_variance {
                    v[b] = 0.0;
                }
            }
        }
    }
}

#[cfg(feature = "dioptrin")]
fn weighted_median(pairs: &[(f64, f64)]) -> Option<f64> {
    let mut items: Vec<(f64, f64)> = pairs
        .iter()
        .copied()
        .filter(|(v, w)| v.is_finite() && w.is_finite() && *w > 0.0)
        .collect();
    if items.is_empty() {
        return None;
    }
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total_w: f64 = items.iter().map(|(_, w)| *w).sum();
    if !(total_w.is_finite() && total_w > 0.0) {
        return None;
    }
    let half = 0.5 * total_w;
    let mut acc = 0.0;
    for (idx, &(v, w)) in items.iter().enumerate() {
        acc += w;
        if acc >= half {
            if (acc - half).abs() <= 1e-12 * total_w
                && let Some(&(next_v, _)) = items.get(idx + 1)
            {
                return Some(0.5 * (v + next_v));
            }
            return Some(v);
        }
    }
    items.last().map(|(v, _)| *v)
}

#[cfg(feature = "dioptrin")]
fn estimate_pair_ratio(samples: &[(f64, f64, f64)], method: FactorMatchMethod) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    match method {
        FactorMatchMethod::MedianRatio => {
            let log_pairs: Vec<(f64, f64)> = samples
                .iter()
                .filter(|&&(yi, yj, w)| yi > 0.0 && yj > 0.0 && w > 0.0)
                .map(|&(yi, yj, w)| ((yi / yj).ln(), w))
                .collect();
            let alpha = weighted_median(&log_pairs)?;
            let ratio = alpha.exp();
            (ratio.is_finite() && ratio > 0.0).then_some(ratio)
        }
        FactorMatchMethod::Huber => {
            let log_pairs: Vec<(f64, f64)> = samples
                .iter()
                .filter(|&&(yi, yj, w)| yi > 0.0 && yj > 0.0 && w > 0.0)
                .map(|&(yi, yj, w)| ((yi / yj).ln(), w))
                .collect();
            let mut alpha = weighted_median(&log_pairs)?;
            let abs_dev: Vec<(f64, f64)> = log_pairs
                .iter()
                .map(|&(l, w)| ((l - alpha).abs(), w))
                .collect();
            let mad = weighted_median(&abs_dev).unwrap_or(0.0);
            let sigma = 1.4826 * mad;
            if sigma > 1e-12 {
                let delta = 1.345 * sigma;
                for _ in 0..25 {
                    let mut num = 0.0;
                    let mut den = 0.0;
                    for &(l, w) in &log_pairs {
                        let r = (l - alpha).abs();
                        let psi = if r <= delta { 1.0 } else { delta / r };
                        let eff = w * psi;
                        num += eff * l;
                        den += eff;
                    }
                    if !(den.is_finite() && den > 0.0) {
                        break;
                    }
                    let next = num / den;
                    if (next - alpha).abs() <= 1e-10 {
                        alpha = next;
                        break;
                    }
                    alpha = next;
                }
            }
            let ratio = alpha.exp();
            (ratio.is_finite() && ratio > 0.0).then_some(ratio)
        }
        FactorMatchMethod::Integral => {
            let num: f64 = samples.iter().map(|&(yi, _, _)| yi).sum();
            let den: f64 = samples.iter().map(|&(_, yj, _)| yj).sum();
            if !(num.is_finite() && den.is_finite() && num > 0.0 && den > 0.0) {
                return None;
            }
            let ratio = num / den;
            (ratio.is_finite() && ratio > 0.0).then_some(ratio)
        }
        FactorMatchMethod::WeightedLsq => {
            // Symmetric geometric-mean weighted LSQ: sqrt((sum w y_i^2) / (sum w y_j^2))
            // when sum(w y_i y_j) > 0, avoiding OLS attenuation bias and detector-order asymmetry.
            let mut cross = 0.0;
            let mut sum_ii = 0.0;
            let mut sum_jj = 0.0;
            for &(yi, yj, w) in samples {
                if w > 0.0 && yi.is_finite() && yj.is_finite() {
                    cross += w * yi * yj;
                    sum_ii += w * yi * yi;
                    sum_jj += w * yj * yj;
                }
            }
            if !(cross.is_finite()
                && sum_ii.is_finite()
                && sum_jj.is_finite()
                && cross > 0.0
                && sum_ii > 0.0
                && sum_jj > 0.0)
            {
                return None;
            }
            let ratio = (sum_ii / sum_jj).sqrt();
            (ratio.is_finite() && ratio > 0.0).then_some(ratio)
        }
    }
}

#[cfg(feature = "dioptrin")]
fn solve_linear_system(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for (row, rvals) in a.iter().enumerate().skip(col + 1) {
            let cand = rvals[col].abs();
            if cand > best {
                best = cand;
                pivot = row;
            }
        }
        if !(best.is_finite() && best > 1e-15) {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let diag = a[col][col];
        for row in (col + 1)..n {
            let factor = a[row][col] / diag;
            a[row][col] = 0.0;
            for k in (col + 1)..n {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let mut sum = b[row];
        for k in (row + 1)..n {
            sum -= a[row][k] * x[k];
        }
        x[row] = sum / a[row][row];
        if !x[row].is_finite() {
            return None;
        }
    }
    Some(x)
}

#[cfg(feature = "dioptrin")]
fn match_factors_from_detectors(
    radial: &[f64],
    raw_unscaled: &[DetectorPatternRaw],
    method: FactorMatchMethod,
    reference_index: usize,
    reference_factor: f64,
    outer_edge_trim: f64,
    unit: &str,
) -> Result<MatchSummary, String> {
    let m = raw_unscaled.len();
    if m < 2 {
        return Err("Need at least two detector configurations to match factors.".into());
    }
    if reference_index >= m {
        return Err(format!(
            "Reference configuration {} is out of range (1..={m}).",
            reference_index + 1
        ));
    }
    if !(reference_factor.is_finite() && reference_factor > 0.0) {
        return Err("Reference detector factor must be positive to match other detectors.".into());
    }

    let effective_trim = outer_edge_trim.clamp(0.0, 0.5);
    let mut trimmed: Vec<DetectorPatternRaw> = raw_unscaled.to_vec();
    trim_detectors_in_overlap(&mut trimmed, effective_trim);
    let p75_counts: Vec<f64> = trimmed
        .iter()
        .map(|d| positive_percentile(&d.count, 0.75).unwrap_or(0.0))
        .collect();

    struct PairEdge {
        i: usize,
        j: usize,
        log_ratio: f64,
        weight: f64,
        bins: Vec<(usize, f64, f64)>,
    }

    let n_bins = radial.len();
    let requires_positive = matches!(
        method,
        FactorMatchMethod::MedianRatio | FactorMatchMethod::Huber
    );
    let mut edges: Vec<PairEdge> = Vec::new();
    for i in 0..m {
        for j in (i + 1)..m {
            let collect_overlap = |strict: bool| -> Vec<(usize, f64, f64, f64)> {
                let mut out = Vec::new();
                let thresh_i = if strict { 0.05 * p75_counts[i] } else { 0.0 };
                let thresh_j = if strict { 0.05 * p75_counts[j] } else { 0.0 };
                for b in 0..n_bins {
                    let ci = trimmed[i].count[b];
                    let cj = trimmed[j].count[b];
                    let ni = trimmed[i].sum_norm[b];
                    let nj = trimmed[j].sum_norm[b];
                    if ci > 0.0
                        && cj > 0.0
                        && ni > 0.0
                        && nj > 0.0
                        && ci >= thresh_i
                        && cj >= thresh_j
                    {
                        let yi = trimmed[i].sum_signal[b] / ni;
                        let yj = trimmed[j].sum_signal[b] / nj;
                        if yi.is_finite()
                            && yj.is_finite()
                            && (!requires_positive || (yi > 0.0 && yj > 0.0))
                        {
                            let w = (ni * nj) / (ni + nj);
                            if w.is_finite() && w > 0.0 {
                                out.push((b, yi, yj, w));
                            }
                        }
                    }
                }
                out
            };

            let mut overlap = collect_overlap(true);
            if overlap.len() < 3 {
                overlap = collect_overlap(false);
            }
            if overlap.is_empty() {
                continue;
            }
            let samples: Vec<(f64, f64, f64)> =
                overlap.iter().map(|&(_, yi, yj, w)| (yi, yj, w)).collect();
            if let Some(ratio) = estimate_pair_ratio(&samples, method) {
                let weight: f64 = overlap.iter().map(|&(_, _, _, w)| w).sum();
                if weight.is_finite() && weight > 0.0 && ratio.ln().is_finite() {
                    edges.push(PairEdge {
                        i,
                        j,
                        log_ratio: ratio.ln(),
                        weight,
                        bins: overlap
                            .into_iter()
                            .map(|(b, yi, yj, _)| (b, yi, yj))
                            .collect(),
                    });
                }
            }
        }
    }

    // Check connectivity from reference_index
    let mut visited = vec![false; m];
    let mut queue = std::collections::VecDeque::new();
    visited[reference_index] = true;
    queue.push_back(reference_index);
    while let Some(u) = queue.pop_front() {
        for e in &edges {
            if e.i == u && !visited[e.j] {
                visited[e.j] = true;
                queue.push_back(e.j);
            } else if e.j == u && !visited[e.i] {
                visited[e.i] = true;
                queue.push_back(e.i);
            }
        }
    }
    if let Some((missing, _)) = visited.iter().enumerate().find(|(_, v)| !**v) {
        return Err(format!(
            "Configuration {} does not have enough positive radial overlap with Configuration {} for {}.",
            missing + 1,
            reference_index + 1,
            method.label()
        ));
    }

    // Solve weighted log-space least squares: min sum W_ij ((l_j - l_i) - log_ratio)^2
    // with l[reference_index] = reference_factor.ln()
    let mut log_factors = vec![0.0; m];
    log_factors[reference_index] = reference_factor.ln();

    if m == 2 {
        let e = &edges[0];
        if reference_index == e.i {
            log_factors[e.j] = log_factors[e.i] + e.log_ratio;
        } else {
            log_factors[e.i] = log_factors[e.j] - e.log_ratio;
        }
    } else {
        let mut idx_map = vec![usize::MAX; m];
        let mut free_count = 0usize;
        for (k, slot) in idx_map.iter_mut().enumerate() {
            if k != reference_index {
                *slot = free_count;
                free_count += 1;
            }
        }
        let mut a = vec![vec![0.0; free_count]; free_count];
        let mut rhs = vec![0.0; free_count];
        let l_ref = log_factors[reference_index];
        let max_w = edges.iter().map(|e| e.weight).fold(0.0_f64, f64::max);
        let inv_max_w = if max_w.is_finite() && max_w > 0.0 {
            1.0 / max_w
        } else {
            1.0
        };
        for e in &edges {
            let w = e.weight * inv_max_w;
            let d = e.log_ratio;
            match (idx_map[e.i], idx_map[e.j]) {
                (ui, uj) if ui != usize::MAX && uj != usize::MAX => {
                    a[ui][ui] += w;
                    a[uj][uj] += w;
                    a[ui][uj] -= w;
                    a[uj][ui] -= w;
                    rhs[ui] -= w * d;
                    rhs[uj] += w * d;
                }
                (usize::MAX, uj) if uj != usize::MAX => {
                    a[uj][uj] += w;
                    rhs[uj] += w * (l_ref + d);
                }
                (ui, usize::MAX) if ui != usize::MAX => {
                    a[ui][ui] += w;
                    rhs[ui] += w * (l_ref - d);
                }
                _ => {}
            }
        }
        let solved = solve_linear_system(a, rhs)
            .ok_or("Could not solve multi-detector factor matching system.")?;
        for k in 0..m {
            if k != reference_index {
                log_factors[k] = solved[idx_map[k]];
            }
        }
    }

    let mut factors = vec![0.0; m];
    for k in 0..m {
        let f = if k == reference_index {
            reference_factor
        } else {
            log_factors[k].exp()
        };
        if !(f.is_finite() && f > 1e-12 && f < 1e12) {
            return Err(format!(
                "Matched factor for Configuration {} ({f}) is outside valid range.",
                k + 1
            ));
        }
        factors[k] = f;
    }

    let mut seen_bins = std::collections::BTreeSet::new();
    let mut residuals: Vec<f64> = Vec::new();
    for e in &edges {
        let fi = factors[e.i];
        let fj = factors[e.j];
        for &(b, yi, yj) in &e.bins {
            seen_bins.insert(b);
            let si = fi * yi;
            let sj = fj * yj;
            let denom = 0.5 * (si.abs() + sj.abs());
            if denom > 0.0 {
                residuals.push((si - sj).abs() / denom);
            }
        }
    }
    let overlap_bins = seen_bins.len();
    let overlap_range = match (seen_bins.first().copied(), seen_bins.last().copied()) {
        (Some(lo), Some(hi)) => Some([radial[lo], radial[hi]]),
        _ => None,
    };
    let residual_pct = if residuals.is_empty() {
        None
    } else {
        residuals.sort_by(|a, b| a.total_cmp(b));
        let mid = residuals.len() / 2;
        let med = if residuals.len() % 2 == 1 {
            residuals[mid]
        } else {
            0.5 * (residuals[mid - 1] + residuals[mid])
        };
        Some(med * 100.0)
    };

    Ok(MatchSummary {
        method,
        reference_index,
        factors,
        overlap_bins,
        overlap_range,
        residual_pct,
        unit: unit.to_owned(),
    })
}

#[cfg(feature = "dioptrin")]
impl Plans {
    pub(super) fn build(key: Key, masks: &[&[u8]]) -> Result<Self, String> {
        crate::worker_pool::install(|| Self::build_in_pool(key, masks))
    }

    fn build_in_pool(key: Key, masks: &[&[u8]]) -> Result<Self, String> {
        use dioptrin::integration::{IntegrationMethod, Integrator};
        let unit = radial_unit(&key.unit);
        let radial = key.radial;
        if key.detectors.iter().any(|d| d.pyfai) {
            let compatible = key
                .detectors
                .iter()
                .map(
                    |DetectorKey {
                         geometry: parameters,
                         shape,
                         supersampling: ss,
                         pyfai,
                     }| {
                        let g = parameters.native_geometry(*shape)?;
                        let tth = g.calc_tth_all();
                        let azimuth = g.calc_azimuth_all();
                        let polarization = g.calc_polarization(key.polarization, &tth, &azimuth);
                        let normalization = g
                            .calc_solid_angle()
                            .into_iter()
                            .zip(polarization)
                            .map(|(s, p)| s * p)
                            .collect();
                        let angles = Some([
                            key.pattern_azimuth[0].to_degrees(),
                            key.pattern_azimuth[1].to_degrees(),
                        ]);
                        let pattern = if *pyfai {
                            crate::pyfai_splitting::build1d(
                                &g,
                                unit,
                                key.bins,
                                angles,
                                Some(radial),
                            )?
                        } else {
                            crate::sector::collapse(crate::sector::build_on_range(
                                &g,
                                unit,
                                key.bins,
                                1,
                                angles,
                                *ss,
                                Some(radial),
                            )?)
                        };
                        let absolute =
                            (g.poni.pixel1 / g.poni.distance) * (g.poni.pixel2 / g.poni.distance);
                        if !absolute.is_finite() || absolute <= 0.0 {
                            return Err(
                                "Detector solid-angle normalization factor is invalid.".into()
                            );
                        }
                        let engine = Integrator::new(g)
                            .with_method(if *ss > 1 {
                                IntegrationMethod::Supersampled { n_ss: *ss }
                            } else {
                                IntegrationMethod::PixelSplit
                            })
                            .with_radial_unit(unit)
                            .with_polarization_factor(key.polarization);
                        Ok(CompatibleDetector {
                            engine,
                            last_cake_mask: Vec::new(),
                            pattern,
                            normalization,
                            absolute,
                            pyfai: *pyfai,
                        })
                    },
                )
                .collect::<Result<Vec<_>, String>>()?;
            Ok(Self {
                native_pattern: None,
                cake: None,
                native_masks: Vec::new(),
                compatible: Some(compatible),
                key,
            })
        } else {
            let native_pattern = build_native_integrators(&key, masks)?;
            Ok(Self {
                native_pattern: Some(native_pattern),
                cake: None,
                native_masks: masks.iter().map(|m| m.to_vec()).collect(),
                compatible: None,
                key,
            })
        }
    }

    pub(super) fn can_reuse_for_pattern(&self, key: &Key, masks: &[&[u8]]) -> bool {
        self.key == *key
            && (self.compatible.is_some()
                || (self.native_masks.len() == masks.len()
                    && self
                        .native_masks
                        .iter()
                        .zip(masks)
                        .all(|(a, b)| a.as_slice() == *b)))
    }

    pub(super) fn ensure_masks(&mut self, masks: &[&[u8]]) -> Result<(), String> {
        crate::worker_pool::install(|| self.ensure_masks_in_pool(masks))
    }

    fn ensure_masks_in_pool(&mut self, masks: &[&[u8]]) -> Result<(), String> {
        if self.compatible.is_some() {
            return Ok(());
        }
        if self.native_masks.len() != masks.len()
            || self
                .native_masks
                .iter()
                .zip(masks)
                .any(|(a, b)| a.as_slice() != *b)
        {
            if self.native_masks.len() == masks.len()
                && let Some(detectors) = self.native_pattern.as_mut()
                && detectors.len() == masks.len()
            {
                use dioptrin::mask::Mask;
                for ((det, prev_mask), (det_key, new_mask)) in detectors
                    .iter_mut()
                    .zip(self.native_masks.iter_mut())
                    .zip(self.key.detectors.iter().zip(masks.iter()))
                {
                    if prev_mask.as_slice() != *new_mask {
                        det.integrator.set_mask(Mask {
                            data: new_mask.to_vec(),
                            dim1: det_key.shape[0],
                            dim2: det_key.shape[1],
                        });
                        *prev_mask = new_mask.to_vec();
                    }
                }
            } else {
                self.native_pattern = Some(build_native_integrators(&self.key, masks)?);
                self.native_masks = masks.iter().map(|m| m.to_vec()).collect();
            }
            self.cake = None;
        }
        Ok(())
    }

    pub(super) fn integrate_pattern_per_detector(
        &self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<PerDetectorPatternResult, String> {
        crate::worker_pool::install(|| {
            self.integrate_pattern_per_detector_in_pool(images, masks, errors)
        })
    }

    fn integrate_pattern_per_detector_in_pool(
        &self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<PerDetectorPatternResult, String> {
        use dioptrin::{
            integration::{IntegrationGrid2d, PixelSplitMode},
            lut::{integrate1d_raw, integrate1d_raw_with_variance},
        };
        let ref_absolute = if let Some(compatible) = self.compatible.as_ref() {
            compatible.first().map_or(1.0, |d| d.absolute)
        } else {
            self.native_pattern
                .as_ref()
                .and_then(|d| d.first())
                .map_or(1.0, |d| d.absolute)
        };
        let inv_ref_absolute = if ref_absolute.is_finite() && ref_absolute > 0.0 {
            1.0 / ref_absolute
        } else {
            1.0
        };
        let range = self.key.pattern_azimuth;
        if let Some(compatible) = self.compatible.as_ref() {
            let grid = IntegrationGrid2d::new(
                self.key.bins,
                1,
                (self.key.radial[0], self.key.radial[1]),
                (range[0], range[1]),
            )?;
            let mut per_det = Vec::with_capacity(compatible.len());
            for ((detector, (data, _, variance)), mask) in compatible.iter().zip(images).zip(masks)
            {
                let r = if errors {
                    integrate1d_raw_with_variance(
                        data,
                        variance,
                        &detector.pattern,
                        Some(*mask),
                        &detector.normalization,
                    )
                } else {
                    integrate1d_raw(
                        data,
                        &detector.pattern,
                        Some(*mask),
                        &detector.normalization,
                    )
                };
                let rel_absolute = detector.absolute * inv_ref_absolute;
                let sum_norm = r.sum_norm.into_iter().map(|n| n * rel_absolute).collect();
                per_det.push(DetectorPatternRaw {
                    sum_signal: r.sum_signal,
                    sum_norm,
                    sum_variance: r.sum_variance,
                    count: r.count,
                });
            }
            return Ok((grid.radial_centers(), grid.azimuthal_centers(), per_det));
        }

        let detectors = self.native_pattern.as_ref().expect("native pattern plan");
        if images.len() != detectors.len() {
            return Err(format!(
                "Expected {} images (one per detector), got {}",
                detectors.len(),
                images.len()
            ));
        }
        let grid = IntegrationGrid2d::new(
            self.key.bins,
            1,
            (self.key.radial[0], self.key.radial[1]),
            (range[0], range[1]),
        )?
        .with_pixel_split_mode(PixelSplitMode::Fractional);

        let mut per_det = Vec::with_capacity(detectors.len());
        for (det, (data, shape, variance)) in detectors.iter().zip(images) {
            let raw = if errors {
                det.integrator
                    .integrate2d_raw_on_grid_with_variances_from_slice(
                        data, variance, shape[0], shape[1], &grid,
                    )?
            } else {
                det.integrator
                    .integrate2d_raw_on_grid_from_slice(data, shape[0], shape[1], &grid, false)?
            };
            let rel_absolute = det.absolute * inv_ref_absolute;
            let sum_norm = raw.sum_norm.into_iter().map(|n| n * rel_absolute).collect();
            per_det.push(DetectorPatternRaw {
                sum_signal: raw.sum_signal,
                sum_norm,
                sum_variance: raw.sum_variance,
                count: raw.count,
            });
        }
        Ok((grid.radial_centers(), grid.azimuthal_centers(), per_det))
    }

    pub(super) fn integrate_pattern_with_contributions(
        &self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
        outer_edge_trim: f64,
    ) -> Result<(dioptrin::multi::Multi2dResult, PatternContributions), String> {
        let (radial, azimuthal, per_det) =
            self.integrate_pattern_per_detector(images, masks, errors)?;
        Ok(combine_per_detector_pattern(
            radial,
            azimuthal,
            per_det,
            self.key.bins,
            errors,
            outer_edge_trim,
        ))
    }

    pub(super) fn integrate_pattern(
        &self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
        outer_edge_trim: f64,
    ) -> Result<dioptrin::multi::Multi2dResult, String> {
        self.integrate_pattern_with_contributions(images, masks, errors, outer_edge_trim)
            .map(|(res, _)| res)
    }

    pub(super) fn integrate_cake(
        &mut self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<dioptrin::multi::Multi2dResult, String> {
        crate::worker_pool::install(|| self.integrate_cake_in_pool(images, masks, errors))
    }

    fn integrate_cake_in_pool(
        &mut self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<dioptrin::multi::Multi2dResult, String> {
        use dioptrin::multi::{Multi2dOptions, MultiNormalization};
        if self.compatible.is_some() {
            return self.compatible_cake_result(images, masks, errors);
        }
        if self.cake.is_none() {
            self.cake = Some(build_native_multi(&self.key, masks)?);
        }
        let ref_absolute = self
            .native_pattern
            .as_ref()
            .and_then(|d| d.first())
            .map_or(1.0, |d| d.absolute);
        let monitor = if ref_absolute.is_finite() && ref_absolute > 0.0 {
            1.0 / ref_absolute
        } else {
            1.0
        };
        let engine = self.cake.as_ref().expect("native cake plan");
        let range = self.key.cake_azimuth;
        let slices: Vec<_> = images
            .iter()
            .map(|(values, shape, _)| (values.as_slice(), shape[0], shape[1]))
            .collect();
        let options = Multi2dOptions {
            azimuthal_range: (range[0], range[1]),
            normalization: MultiNormalization::Absolute,
            errors,
            normalization_factors: Some(vec![monitor; slices.len()]),
        };
        if errors {
            let variances: Vec<_> = images.iter().map(|(_, _, v)| v.as_slice()).collect();
            engine.integrate2d_from_slices_with_variances(
                &slices,
                &variances,
                self.key.bins,
                self.key.cake_bins,
                &options,
            )
        } else {
            engine.integrate2d_from_slices(&slices, self.key.bins, self.key.cake_bins, &options)
        }
    }

    fn compatible_cake_result(
        &mut self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<dioptrin::multi::Multi2dResult, String> {
        use dioptrin::{
            integration::{IntegrationGrid2d, PixelSplitMode},
            lut::IntermediateResult2d,
            mask::Mask,
        };
        let count = self.key.cake_bins;
        let angles = self.key.cake_azimuth;
        let grid = IntegrationGrid2d::new(
            self.key.bins,
            count,
            (self.key.radial[0], self.key.radial[1]),
            (angles[0], angles[1]),
        )?;
        let size = self.key.bins * count;
        let mut total = IntermediateResult2d {
            sum_signal: vec![0.; size],
            sum_norm: vec![0.; size],
            sum_variance: errors.then(|| vec![0.; size]),
            count: vec![0.; size],
            n_radial: self.key.bins,
            n_azimuthal: count,
        };
        let ref_absolute = self
            .compatible
            .as_ref()
            .and_then(|c| c.first())
            .map_or(1.0, |d| d.absolute);
        let inv_ref_absolute = if ref_absolute.is_finite() && ref_absolute > 0.0 {
            1.0 / ref_absolute
        } else {
            1.0
        };
        for ((detector, (data, shape, variance)), mask) in self
            .compatible
            .as_mut()
            .unwrap()
            .iter_mut()
            .zip(images)
            .zip(masks)
        {
            if detector.last_cake_mask.as_slice() != *mask {
                detector.engine.set_mask(Mask {
                    data: mask.to_vec(),
                    dim1: shape[0],
                    dim2: shape[1],
                });
                detector.last_cake_mask = mask.to_vec();
            }
            let grid = grid.with_pixel_split_mode(if detector.pyfai {
                PixelSplitMode::PyfaiHistogram
            } else {
                PixelSplitMode::Fractional
            });
            let raw = if errors {
                detector
                    .engine
                    .integrate2d_raw_on_grid_with_variances_from_slice(
                        data, variance, shape[0], shape[1], &grid,
                    )?
            } else {
                detector
                    .engine
                    .integrate2d_raw_on_grid_from_slice(data, shape[0], shape[1], &grid, false)?
            };
            let rel_absolute = detector.absolute * inv_ref_absolute;
            for bin in 0..size {
                total.sum_signal[bin] += raw.sum_signal[bin];
                total.sum_norm[bin] += raw.sum_norm[bin] * rel_absolute;
                total.count[bin] += raw.count[bin];
                if let (Some(total), Some(v)) = (&mut total.sum_variance, &raw.sum_variance) {
                    total[bin] += v[bin];
                }
            }
        }
        let intensity = total
            .sum_signal
            .iter()
            .zip(&total.sum_norm)
            .map(|(s, n)| if *n == 0. { 0. } else { s / n })
            .collect();
        let sigma = total.sum_variance.as_ref().map(|v| {
            v.iter()
                .zip(&total.sum_norm)
                .map(|(v, n)| if *n == 0. { 0. } else { v.max(0.).sqrt() / n })
                .collect()
        });
        Ok(dioptrin::multi::Multi2dResult {
            radial: grid.radial_centers(),
            azimuthal: grid.azimuthal_centers(),
            intensity,
            errors: sigma,
            raw: total,
        })
    }
}

/// Use the same rule for saved and live exposures. Comparing the full
/// range prevents a chain of ±2 offsets from accepting a spread of four.
#[derive(Default)]
struct TrainRange {
    bounds: Option<(u64, u64)>,
    non_varex: Option<u64>,
}

impl TrainRange {
    fn include(&mut self, image: &Image, id: u64) -> bool {
        let (min, max) = self.bounds.get_or_insert((id, id));
        *min = (*min).min(id);
        *max = (*max).max(id);
        *max - *min <= crate::live_stream::VAREX_TRAIN_OFFSET
            && (crate::live_stream::is_varex(image.options["dataset"].as_str().unwrap_or_default())
                || *self.non_varex.get_or_insert(id) == id)
    }
}

fn euxfel_run_info_for_image(
    image: &Image,
) -> Option<crate::session::glassure_bridge::EuxfelRunInfo> {
    let path_info = crate::session::glassure_bridge::parse_euxfel_run_info(&image.path);
    let meta = &image.options["run_frame"];
    if let Some(run) = meta["run"].as_u64().filter(|&v| v > 0) {
        let proposal = meta["proposal"]
            .as_u64()
            .filter(|&v| v > 0)
            .or_else(|| path_info.as_ref().and_then(|p| p.proposal));
        let is_avg = meta["averageRun"]
            .as_bool()
            .unwrap_or_else(|| path_info.as_ref().is_some_and(|p| p.is_avg));
        return Some(crate::session::glassure_bridge::EuxfelRunInfo {
            proposal,
            run,
            is_avg,
        });
    }
    path_info
}

fn image_pattern_label(image: &Image) -> Option<String> {
    let stem = image
        .path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .trim()
        .to_owned();
    if stem.is_empty() {
        return None;
    }
    if image.frames > 1 {
        Some(format!("{stem}_{:05}", image.frame))
    } else {
        Some(stem)
    }
}

fn format_combined_overlay_name(
    images: &[&Image],
    selected_image: Option<&Image>,
    count: usize,
) -> String {
    if !images.is_empty() && images.len() == count {
        if let Some(infos) = images
            .iter()
            .map(|img| euxfel_run_info_for_image(img))
            .collect::<Option<Vec<_>>>()
        {
            let first = &infos[0];
            let same_run = infos
                .iter()
                .all(|info| info.run == first.run && info.proposal == first.proposal);
            let same_avg = infos.iter().all(|info| info.is_avg == first.is_avg);
            if same_run && same_avg {
                let run_label = format!("r{:04}", first.run);
                let frame_index = selected_image
                    .or_else(|| images.first().copied())
                    .filter(|img| img.frames > 1)
                    .map(|img| img.frame);
                return if first.is_avg {
                    format!("{run_label}_avg_combined")
                } else if let Some(fi) = frame_index {
                    format!("{run_label}_{fi:05}_combined")
                } else {
                    format!("{run_label}_combined")
                };
            }
            return format!("Combined ({count} detectors)");
        }

        if images.iter().all(|img| img.options["live_stream"] == true) {
            if let Some(tid) = selected_image
                .and_then(|i| i.options["live_train_id"].as_u64())
                .or_else(|| {
                    images
                        .iter()
                        .find_map(|i| i.options["live_train_id"].as_u64())
                })
            {
                return format!("train_{tid}_combined");
            }
            if let Some(seq) = selected_image
                .and_then(|i| i.options["live_seq"].as_u64())
                .or_else(|| images.iter().find_map(|i| i.options["live_seq"].as_u64()))
            {
                return format!("seq_{seq}_combined");
            }
        }

        if let Some(labels) = images
            .iter()
            .map(|img| image_pattern_label(img))
            .collect::<Option<Vec<_>>>()
        {
            if labels.iter().all(|l| l == &labels[0]) {
                return format!("{}_combined", labels[0]);
            }
            if labels.len() <= 3 {
                return labels.join(" + ");
            }
            return format!("{} + {} (+{} more)", labels[0], labels[1], labels.len() - 2);
        }
    }
    format!("Combined ({count} detectors)")
}

impl Session {
    // Check the actual frames, including a companion left on its previous
    // exposure when the requested train or detector was absent.
    fn saved_run_conflict(&self, indices: &[usize]) -> Option<&'static str> {
        let mut first: Option<&Image> = None;
        let mut trains = TrainRange::default();
        let mut live = false;
        for &idx in indices {
            let Some((image, _)) = self.detector_view(idx) else {
                continue;
            };
            live |= image.options["live_stream"] == true;
            let meta = &image.options["run_frame"];
            if !meta.is_object() {
                continue;
            }
            let base_image = *first.get_or_insert(image);
            let base = &base_image.options["run_frame"];
            if base["proposal"] != meta["proposal"]
                || base["run"] != meta["run"]
                || (meta["run"].is_null() && image.path != base_image.path)
            {
                return Some("Different saved runs");
            }
            if base["averageRun"] != meta["averageRun"] {
                return Some("Different averaging modes");
            }
            if meta["averageRun"] == true {
                if base["averageShots"] != meta["averageShots"]
                    || base["averageTrains"] != meta["averageTrains"]
                {
                    return Some("Different run averages");
                }
                continue;
            }
            let Some(id) = meta["trainId"].as_u64() else {
                return Some("Missing saved train ID");
            };
            if !trains.include(image, id) {
                return Some("Different saved trains (Varex tolerance ±2)");
            }
        }
        (live && first.is_some()).then_some("Choose Runs or Live for both detectors")
    }

    fn live_trains_aligned(&self, indices: &[usize]) -> bool {
        // A receiver buffering in the background does not constrain saved runs.
        if !indices.iter().any(|&i| self.config_displays_live(i)) {
            return true;
        }
        let mut trains = TrainRange::default();
        let mut unknown_seq = None;
        for &idx in indices {
            let Some((image, _)) = self.detector_view(idx) else {
                continue;
            };
            let live_source = image.options["dataset"]
                .as_str()
                .filter(|_| image.options["live_stream"] == true);
            if (live_source.is_none()
                && (image.options["live_stream"] == true || self.live_stream.owns_config(idx)))
                || !self.live_stream.source_matches_config(idx, live_source)
            {
                return false;
            }
            let Some(seq) = image.options["live_seq"].as_u64() else {
                continue;
            };
            let Some(id) = image.options["live_train_id"].as_u64() else {
                if trains.bounds.is_some()
                    || unknown_seq.replace(seq).is_some_and(|prev| prev != seq)
                {
                    return false;
                }
                continue;
            };
            if unknown_seq.is_some() || !trains.include(image, id) {
                return false;
            }
        }
        true
    }

    fn fixed_reference_candidate(&self, indices: &[usize]) -> Option<FixedReference> {
        if !indices.iter().any(|&i| self.config_displays_live(i))
            || indices.iter().all(|&i| self.config_displays_live(i))
        {
            return None;
        }
        let mut candidate = FixedReference::default();
        for &idx in indices {
            let (image, _) = self.detector_view(idx)?;
            if image.options["run_frame"].is_object() {
                return None;
            }
            if image.options["live_stream"] == true {
                candidate
                    .sources
                    .push((idx, image.options["dataset"].as_str()?.to_owned()));
            } else if self.live_stream.owns_config(idx) {
                return None;
            } else {
                candidate
                    .files
                    .push((idx, Arc::downgrade(&image.source_values)));
            }
        }
        Some(candidate)
    }

    pub(super) fn reset_fixed_reference(&mut self) {
        self.combination.fixed_reference = None;
    }

    pub(super) fn pending_auto_match(&self) -> bool {
        self.combination.auto_match
            && self.combination.last_match.is_none()
            && self.combination.last_match_error.is_none()
            && self.combination_ready()
    }

    pub(super) fn integration_dirty(&self) -> bool {
        if !(self.image.is_some() && self.settings.calibrated) {
            return false;
        }
        if self.pending_auto_match() {
            return true;
        }
        if self.combination_patterns_active() {
            self.combination.pattern.is_none()
        } else {
            !self.patterns.imported && self.patterns.raw.is_none()
        }
    }

    #[cfg(feature = "dioptrin")]
    pub(super) fn run_pending_auto_match(&mut self) -> Result<bool, String> {
        self.control.check()?;
        if !self.pending_auto_match() {
            return Ok(false);
        }
        let current_indices = self.active_combination_indices();
        let ref_idx = if current_indices.contains(&self.combination.match_reference) {
            self.combination.match_reference
        } else {
            current_indices.first().copied().unwrap_or(0)
        };
        let prev_selected_factor = self.processing.factor;
        match self.match_detector_factors(self.combination.match_method, ref_idx) {
            Ok(_) => {
                self.combination.last_match_error = None;
                Ok((self.processing.factor - prev_selected_factor).abs() > 0.0)
            }
            Err(err) => {
                if self.control.check().is_err() || err.starts_with("Operation cancelled") {
                    return Err(err);
                }
                self.combination.last_match_error = Some(err);
                Ok(false)
            }
        }
    }

    pub(super) fn combination_ready(&self) -> bool {
        let active_indices = self.active_combination_indices();
        if self.project.configurations.len() < 2 || active_indices.len() < 2 {
            return false;
        }
        self.saved_run_conflict(&active_indices).is_none()
            && self.live_trains_aligned(&active_indices)
            && self
                .fixed_reference_candidate(&active_indices)
                .as_ref()
                .is_none_or(|key| self.combination.fixed_reference.as_ref() == Some(key))
            && active_indices.iter().all(|&idx| {
                if idx == self.project.selected {
                    self.image.is_some() && self.settings.calibrated
                } else {
                    self.project.configurations[idx]
                        .as_ref()
                        .is_some_and(|c| c.state.image.is_some() && c.state.settings.calibrated)
                }
            })
    }

    pub(super) fn combination_patterns_active(&self) -> bool {
        self.combination.patterns && self.combination_ready()
    }

    pub(super) fn combination_cakes_active(&self) -> bool {
        self.combination.cakes && self.combination_ready()
    }

    pub(super) fn displayed_cake(&self) -> Option<&Raster> {
        if self.combination_cakes_active() {
            self.combination.cake.as_ref()
        } else {
            self.cake.as_ref()
        }
    }
    pub(super) fn displayed_cake_values(&self) -> Option<&Arc<Vec<f64>>> {
        if self.combination_cakes_active() {
            self.combination.cake_values.as_ref()
        } else {
            self.cake_values.as_ref()
        }
    }
    pub(super) fn combine_group_of(&self, index: usize) -> Option<u8> {
        self.combination
            .groups
            .get(&index)
            .copied()
            .unwrap_or(Some(1))
    }

    pub(super) fn active_combination_indices(&self) -> Vec<usize> {
        let Some(group) = self.combine_group_of(self.project.selected) else {
            return Vec::new();
        };
        (0..self.project.configurations.len())
            .filter(|&i| self.combine_group_of(i) == Some(group))
            .collect()
    }

    pub(super) fn on_combination_config_added(&mut self, index: usize, group: Option<u8>) {
        self.combination.groups.insert(index, group);
        self.combination.active_indices.clear();
    }

    pub(super) fn on_combination_config_removed(&mut self, removed: usize) {
        self.combination.groups = self
            .combination
            .groups
            .iter()
            .filter_map(|(&idx, &group)| {
                if idx == removed {
                    None
                } else if idx > removed {
                    Some((idx - 1, group))
                } else {
                    Some((idx, group))
                }
            })
            .collect();
        if removed < self.combination.match_reference {
            self.combination.match_reference -= 1;
        } else if removed == self.combination.match_reference {
            self.combination.match_reference = 0;
        }
        self.combination.active_indices.clear();
    }

    pub(super) fn combined_overlay_name(&self) -> String {
        let active_indices = self.active_combination_indices();
        let count = active_indices.len();
        let images: Vec<&Image> = active_indices
            .iter()
            .filter_map(|&idx| self.detector_view(idx).map(|(img, _)| img))
            .collect();
        let selected_image = active_indices
            .contains(&self.project.selected)
            .then_some(self.image.as_ref())
            .flatten();
        format_combined_overlay_name(&images, selected_image, count)
    }

    pub(super) fn combination_configurations(&self) -> Vec<checkpoint::Checkpoint> {
        self.active_combination_indices()
            .into_iter()
            .map(|index| {
                if index == self.project.selected {
                    self.checkpoint()
                } else {
                    self.project.configurations[index]
                        .as_ref()
                        .expect("owned inactive configuration")
                        .state
                        .clone()
                }
            })
            .collect()
    }

    pub(super) fn combination_state(&self) -> Value {
        let count = self.project.configurations.len();
        let active_group = self.combine_group_of(self.project.selected);
        let active_indices = self.active_combination_indices();
        let cfg_view = |idx: usize| -> (&Option<Image>, &Settings, &crate::processing::Processing) {
            if idx == self.project.selected {
                (&self.image, &self.settings, &self.processing)
            } else {
                let c = &self.project.configurations[idx]
                    .as_ref()
                    .expect("owned inactive configuration")
                    .state;
                (&c.image, &c.settings, &c.processing)
            }
        };
        let missing: Vec<_> = active_indices
            .iter()
            .filter(|&&idx| {
                let (img, s, _) = cfg_view(idx);
                img.is_none() || !s.calibrated
            })
            .map(|&idx| (idx + 1).to_string())
            .collect();
        let candidate = self.fixed_reference_candidate(&active_indices);
        let allowed = candidate.is_some() && self.combination.fixed_reference == candidate;
        let reason = if count < 2 {
            Some("Add another detector configuration to combine results.".to_string())
        } else if active_group.is_none() {
            Some(format!(
                "Configuration {} is excluded from Combine (Group: Off).",
                self.project.selected + 1
            ))
        } else if active_indices.len() < 2 {
            Some(format!(
                "Assign at least two configurations to Combine group {}.",
                active_group.unwrap()
            ))
        } else if !missing.is_empty() {
            Some(format!(
                "Load an image and calibration for configuration {}.",
                missing.join(", ")
            ))
        } else if active_indices.iter().any(|&i| self.config_displays_live(i))
            && active_indices
                .iter()
                .any(|&i| !self.config_displays_live(i) && self.live_stream.owns_config(i))
        {
            Some("Choose Runs or Live for both mapped detectors to combine them.".to_owned())
        } else if let Some(reason) = self.saved_run_conflict(&active_indices) {
            Some(reason.to_owned())
        } else if !self.live_trains_aligned(&active_indices) {
            Some("Waiting for matching live train IDs (Varex tolerance ±2).".to_owned())
        } else {
            None
        };
        let offer_reference = candidate.is_some() && reason.is_none();
        let reason = reason.or_else(|| {
            (offer_reference && !allowed).then(|| {
                "Live and file frames are independent. Allow a fixed reference to combine them."
                    .to_owned()
            })
        });
        let any_image_background = active_indices.iter().any(|&idx| {
            let (img, _, proc) = cfg_view(idx);
            img.as_ref().is_some_and(|im| proc.uses_background(im))
        });
        let effective_match_ref = if active_indices.contains(&self.combination.match_reference) {
            self.combination.match_reference
        } else {
            active_indices.first().copied().unwrap_or(0)
        };
        json!({"patterns":self.combination.patterns,"cakes":self.combination.cakes,
            "fixedReferenceAvailable":offer_reference || allowed,
            "fixedReference":allowed,
            "outerEdgeTrim":self.combination.outer_edge_trim,
            "autoMatch":self.combination.auto_match,
            "matchMethod":self.combination.match_method.as_str(),
            "matchReference":effective_match_ref,
            "activeGroup":active_group,
            "activeIndices":active_indices,
            "excluded":active_group.is_none(),
            "lastMatch":self.combination.last_match.as_ref().map(MatchSummary::to_json),
            "lastMatchError":self.combination.last_match_error,
            "ready":reason.is_none(),"reason":reason,"factor":self.processing.factor,
            "anyImageBackground":any_image_background,
            "configurations":(0..count).map(|i| {
                let (img, s, proc) = cfg_view(i);
                json!({
                    "index":i,"imageName":img.as_ref().and_then(|im|im.path.file_name()).map(|n|n.to_string_lossy()),
                    "calibrated":s.calibrated,"factor":proc.factor,
                    "liveTrainId":img.as_ref().and_then(|i|i.options["live_train_id"].as_u64()),
                    "liveArrivalMs":img.as_ref().and_then(|i|i.options["live_arrival_ms"].as_u64()),
                    "liveSource":img.as_ref().filter(|i|i.options["live_stream"]==true).and_then(|i|i.options["dataset"].as_str()),
                    "combineGroup":self.combine_group_of(i),
                    "inActiveGroup":active_indices.contains(&i)
                })
            }).collect::<Vec<_>>(),
            "backends":{"pattern":"Dioptrin · native Rust","cake":"Dioptrin · native Rust"}})
    }

    #[cfg(feature = "dioptrin")]
    fn match_detector_factors(
        &mut self,
        method: FactorMatchMethod,
        reference_index: usize,
    ) -> Result<String, String> {
        if !self.combination_ready() {
            return Err(self.combination_state()["reason"]
                .as_str()
                .unwrap_or("Detector setup is incomplete.")
                .into());
        }
        let active_indices = self.active_combination_indices();
        let local_ref = active_indices
            .iter()
            .position(|&idx| idx == reference_index)
            .ok_or_else(|| {
                format!(
                    "Reference configuration {} is not in the active combine group.",
                    reference_index + 1
                )
            })?;
        let all_have_wavelength = active_indices.iter().all(|&idx| {
            let w = if idx == self.project.selected {
                self.settings.geometry.wavelength
            } else {
                self.project.configurations[idx]
                    .as_ref()
                    .expect("owned inactive configuration")
                    .state
                    .settings
                    .geometry
                    .wavelength
            };
            w.is_finite() && w > 0.0
        });
        let unit_name = if all_have_wavelength {
            "q_A^-1"
        } else {
            "2th_deg"
        };
        let (key, states) = self.collect_combination_inputs(unit_name, false, false)?;
        let reference_factor = states[local_ref].processing.factor;
        if !(reference_factor.is_finite() && reference_factor > 0.0) {
            return Err(
                "Reference detector factor must be positive to match other detectors.".into(),
            );
        }
        let mut masks_owned: Vec<Arc<Vec<u8>>> = states.iter().map(|s| s.mask.clone()).collect();
        // Integrate scaled values directly and normalize 1D `sum_signal` by 1/f
        // so repeated matching avoids 2D pixel allocations and loops.
        // Fall back to `factor = 1.0` only when a detector's prior factor is ~0.
        let mut unscaled_images: Vec<DetectorImage> = Vec::with_capacity(states.len());
        let mut scale_inv: Vec<Option<f64>> = Vec::with_capacity(states.len());
        let empty_var = Arc::new(Vec::<f64>::new());
        for (idx, state) in states.iter().enumerate() {
            let f = state.processing.factor;
            if f == 1.0 {
                unscaled_images.push((state.sub_values.clone(), state.shape, empty_var.clone()));
                scale_inv.push(None);
            } else if f.is_finite() && f.abs() > 1e-12 {
                unscaled_images.push((state.sub_values.clone(), state.shape, empty_var.clone()));
                scale_inv.push(Some(1.0 / f));
            } else {
                let Some(cfg_idx) = active_indices.get(idx).copied() else {
                    return Err("Missing configuration index during factor matching.".into());
                };
                let cfg_cp = if cfg_idx == self.project.selected {
                    self.checkpoint()
                } else {
                    self.project.configurations[cfg_idx]
                        .as_ref()
                        .expect("owned inactive configuration")
                        .state
                        .clone()
                };
                let mut owner = Session::new(self.root.clone());
                owner.restore_checkpoint(cfg_cp);
                owner.control = self.control.clone();
                owner.processing.factor = 1.0;
                owner.processed_values = None;
                owner.prepare_processing()?;
                owner.refresh_masks(&self.control.clone())?;
                masks_owned[idx] = Arc::new(owner.integration_mask(state.shape));
                unscaled_images.push((owner.scientific_values(), state.shape, empty_var.clone()));
                scale_inv.push(None);
            }
        }
        let masks: Vec<&[u8]> = masks_owned.iter().map(|m| m.as_slice()).collect();

        let (radial, azimuthal, mut per_det, cached_plan_key) = {
            let plans = self.combination_plans.get_or_build(key, &masks)?;
            plans.ensure_masks(&masks)?;
            let (radial, azimuthal, per_det) =
                plans.integrate_pattern_per_detector(&unscaled_images, &masks, false)?;
            (radial, azimuthal, per_det, plans.key.clone())
        };
        for (det, inv_opt) in per_det.iter_mut().zip(scale_inv.iter()) {
            if let Some(inv) = inv_opt {
                for s in &mut det.sum_signal {
                    *s *= *inv;
                }
            }
        }

        let mut summary = match_factors_from_detectors(
            &radial,
            &per_det,
            method,
            local_ref,
            reference_factor,
            self.combination.outer_edge_trim,
            unit_name,
        )?;
        summary.reference_index = reference_index;
        self.control.check()?;

        let mut selected_changed = false;
        let mut changed_with_plugin = false;
        for (cfg_idx, &new_factor) in active_indices.iter().zip(summary.factors.iter()) {
            let idx = *cfg_idx;
            if idx == self.project.selected {
                if (self.processing.factor - new_factor).abs() > 0.0 {
                    if self.plugins.states.iter().any(|p| p.enabled) {
                        changed_with_plugin = true;
                    }
                    self.processing.factor = new_factor;
                    self.processing.clear_cache();
                    self.processed_values = None;
                    self.processed_raster = None;
                    selected_changed = true;
                }
            } else if let Some(slot) = self.project.configurations.get_mut(idx)
                && let Some(owned) = slot.as_mut()
                && (owned.state.processing.factor - new_factor).abs() > 0.0
            {
                if owned.state.plugins.states.iter().any(|p| p.enabled) {
                    changed_with_plugin = true;
                }
                // Factor is linear; update scalar lazily instead of rebuilding an empty
                // Engine and full 1D/2D LUTs on inactive configurations.
                let st = &mut std::rc::Rc::make_mut(owned).state;
                st.processing.factor = new_factor;
                st.processing.clear_cache();
                st.processed_values = None;
                st.processed_raster = None;
                st.pattern = None;
                st.patterns.raw = None;
                st.patterns.extracted = None;
                st.cake = None;
                st.cake_values = None;
                st.scientific_generation += 1;
            }
        }
        if selected_changed {
            if self.patterns.imported {
                self.prepare_processing()?;
                self.refresh_masks(&self.control.clone())?;
                self.cake = None;
                self.cake_values = None;
            } else if self.combination_patterns_active()
                && (!self.control.cake_requested() || self.combination_cakes_active())
            {
                self.prepare_processing()?;
                self.refresh_masks(&self.control.clone())?;
                self.pattern = None;
                self.patterns.raw = None;
                self.patterns.extracted = None;
                self.cake = None;
                self.cake_values = None;
            } else {
                self.calculate(false)?;
            }
        }
        self.combination.pattern_inputs = None;
        self.combination.cake_inputs = None;
        self.combination.matched_pattern_cache = if !self.settings.errors && !changed_with_plugin {
            for (det, &new_factor) in per_det.iter_mut().zip(summary.factors.iter()) {
                for s in &mut det.sum_signal {
                    *s *= new_factor;
                }
            }
            let source_images = states
                .iter()
                .map(|s| s.image.as_ref().unwrap().values.clone())
                .collect();
            let processing_details = states.iter().map(|s| s.processing.details()).collect();
            let processing_planes = states.iter().map(|s| s.processing.cache_planes()).collect();
            let detector_meta = states
                .iter()
                .zip(summary.factors.iter())
                .map(|(s, &f)| {
                    let image_name = s
                        .image
                        .as_ref()
                        .and_then(|im| im.path.file_stem())
                        .map(|n| n.to_string_lossy().into_owned());
                    (image_name, f)
                })
                .collect();
            Some(MatchedPatternCache {
                key: cached_plan_key,
                radial,
                azimuthal,
                per_det,
                masks: masks_owned,
                source_images,
                processing_details,
                processing_planes,
                detector_meta,
                active_indices: active_indices.clone(),
            })
        } else {
            None
        };

        let format_factor = |f: f64| -> String {
            let abs = f.abs();
            if (0.01..10_000.0).contains(&abs) {
                format!("{f:.4}")
            } else {
                format!("{f:.3e}")
            }
        };
        let factors_desc: Vec<String> = active_indices
            .iter()
            .zip(summary.factors.iter())
            .filter(|&(&idx, _)| idx != reference_index)
            .map(|(&idx, &f)| format!("Config {} = {}", idx + 1, format_factor(f)))
            .collect();
        let range_desc = summary.overlap_range.map_or_else(String::new, |[lo, hi]| {
            let unit_label = if summary.unit == "q_A^-1" {
                " Å⁻¹"
            } else if summary.unit == "q_nm^-1" {
                " nm⁻¹"
            } else if summary.unit == "2th_deg" {
                "°"
            } else {
                ""
            };
            format!(", {lo:.2}–{hi:.2}{unit_label}")
        });
        let residual_desc = summary
            .residual_pct
            .map_or_else(String::new, |r| format!(", {r:.1}% residual"));
        let notice = format!(
            "Matched factors ({}): {} ({} overlap bins{}{})",
            method.label(),
            factors_desc.join(", "),
            summary.overlap_bins,
            range_desc,
            residual_desc,
        );
        self.combination.last_match = Some(summary);
        self.combination.last_match_error = None;
        Ok(notice)
    }

    pub(super) fn combination_command(
        &mut self,
        action: &str,
        args: &Value,
    ) -> Result<Option<Reply>, String> {
        match action {
            "configuration_select" => self
                .dispatch(
                    "configuration",
                    &json!({"operation":"select","index":args["index"]}),
                )
                .map(Some),
            "combination_settings" => {
                check_keys(
                    args,
                    &[
                        "patterns",
                        "cakes",
                        "factor",
                        "outer_edge_trim",
                        "match_factors",
                        "match_method",
                        "match_reference",
                        "auto_match",
                        "combine_group",
                        "combine_group_index",
                        "fixed_reference",
                    ],
                )?;
                if let Some(value) = args.get("fixed_reference") {
                    if args.as_object().is_none_or(|args| args.len() != 1) {
                        return Err(
                            "Set fixed reference separately from other combination settings."
                                .into(),
                        );
                    }
                    let enable = boolean(value, "Fixed reference")?;
                    self.combination.fixed_reference = if enable {
                        let indices = self.active_combination_indices();
                        let candidate = self.fixed_reference_candidate(&indices);
                        Some(candidate.ok_or(
                            "Select a group with live data and an independent file first.",
                        )?)
                    } else {
                        None
                    };
                    self.revision += 1;
                    return Ok(Some(self.snapshot(true)));
                }
                let next_factor = match args.get("factor") {
                    Some(value) => Some(finite(value, "Detector factor", -1e12, 1e12)?),
                    None => None,
                };
                let next_outer_trim = match args.get("outer_edge_trim") {
                    Some(value) => Some(finite(value, "Outer edge trim", 0.0, 0.5)?),
                    None => None,
                };
                let next_match_method = match args.get("match_method") {
                    Some(value) => {
                        let raw = value
                            .as_str()
                            .ok_or("Factor matching method must be a string.")?;
                        Some(FactorMatchMethod::parse(raw)?)
                    }
                    None => None,
                };
                let next_patterns = match args.get("patterns") {
                    Some(value) => Some(boolean(value, "Combine patterns")?),
                    None => None,
                };
                let next_cakes = match args.get("cakes") {
                    Some(value) => Some(boolean(value, "Combine cakes")?),
                    None => None,
                };
                let next_auto_match = match args.get("auto_match") {
                    Some(value) => Some(boolean(value, "Continuous auto-match")?),
                    None => None,
                };
                let run_match = match args.get("match_factors") {
                    Some(value) => boolean(value, "Match detector factors")?,
                    None => false,
                };
                let next_ref_index = match args.get("match_reference") {
                    Some(v) => {
                        let idx = finite(v, "Reference configuration", 0.0, 1000.0)?;
                        if idx.fract() != 0.0 {
                            return Err("Reference configuration must be an integer index.".into());
                        }
                        Some(idx as usize)
                    }
                    None => None,
                };
                let next_combine_group: Option<Option<u8>> = match args.get("combine_group") {
                    Some(Value::Null) => Some(None),
                    Some(value) => {
                        let g = finite(value, "Combine group", 1.0, 4.0)?;
                        if g.fract() != 0.0 {
                            return Err("Combine group must be 1–4 or null (Off).".into());
                        }
                        Some(Some(g as u8))
                    }
                    None => None,
                };
                let config_count = self.project.configurations.len();
                let target_group_index = match args.get("combine_group_index") {
                    Some(v) => {
                        let idx = finite(v, "Configuration", 0.0, 1000.0)?;
                        if idx.fract() != 0.0 || (idx as usize) >= config_count {
                            return Err(format!(
                                "Configuration index must be 0..={}.",
                                config_count.saturating_sub(1)
                            ));
                        }
                        idx as usize
                    }
                    None => self.project.selected,
                };
                let changing_group = next_combine_group
                    .is_some_and(|group| self.combine_group_of(target_group_index) != group);
                let prev_group = self.combination.groups.get(&target_group_index).copied();
                if let Some(group) = next_combine_group
                    && changing_group
                {
                    self.combination.groups.insert(target_group_index, group);
                }
                let active_indices = self.active_combination_indices();
                let effective_ref = next_ref_index.unwrap_or_else(|| {
                    if active_indices.contains(&self.combination.match_reference) {
                        self.combination.match_reference
                    } else {
                        active_indices.first().copied().unwrap_or_else(|| {
                            self.combination
                                .match_reference
                                .min(config_count.saturating_sub(1))
                        })
                    }
                });
                let turning_auto_on = next_auto_match == Some(true) && !self.combination.auto_match;
                let restore_group = |groups: &mut std::collections::BTreeMap<usize, Option<u8>>| {
                    if changing_group {
                        if let Some(old) = prev_group {
                            groups.insert(target_group_index, old);
                        } else {
                            groups.remove(&target_group_index);
                        }
                    }
                };
                if (run_match || next_ref_index.is_some() || next_auto_match == Some(true))
                    && (effective_ref >= config_count
                        || (!active_indices.is_empty() && !active_indices.contains(&effective_ref)))
                {
                    restore_group(&mut self.combination.groups);
                    return Err(format!(
                        "Reference configuration {} is not in the active combine group.",
                        effective_ref + 1,
                    ));
                }
                let want_patterns = next_patterns.unwrap_or(self.combination.patterns);
                let want_cakes = next_cakes.unwrap_or(self.combination.cakes);
                let enabling_or_matching = next_patterns == Some(true)
                    || next_cakes == Some(true)
                    || run_match
                    || turning_auto_on;
                let ready = self.combination_state()["ready"] == true;
                if enabling_or_matching && !ready {
                    let reason = self.combination_state()["reason"]
                        .as_str()
                        .unwrap_or("Detector setup is incomplete.")
                        .to_owned();
                    restore_group(&mut self.combination.groups);
                    return Err(reason);
                }
                if changing_group {
                    self.reset_fixed_reference();
                    self.combination.pattern = None;
                    self.combination.cake = None;
                    self.combination.cake_values = None;
                    self.combination.cake_source_unit = None;
                    #[cfg(feature = "dioptrin")]
                    {
                        self.combination.pattern_inputs = None;
                        self.combination.matched_pattern_cache = None;
                        self.combination.cake_inputs = None;
                    }
                    self.combination.last_match = None;
                    self.combination.last_match_error = None;
                    self.combination.active_indices.clear();
                }

                #[cfg_attr(not(feature = "dioptrin"), allow(unused_mut))]
                let mut notice: Option<String> = None;
                let mut factor_changed = false;
                if let Some(new_factor) = next_factor
                    && (self.processing.factor - new_factor).abs() > 0.0
                {
                    self.processing.factor = new_factor;
                    self.processed_values = None;
                    factor_changed = true;
                }
                if factor_changed {
                    self.processed_values = None;
                    self.processed_raster = None;
                    if want_patterns && ready {
                        self.prepare_processing()?;
                        self.refresh_masks(&self.control.clone())?;
                        self.pattern = None;
                        self.patterns.raw = None;
                        self.patterns.extracted = None;
                        self.cake = None;
                        self.cake_values = None;
                    } else {
                        self.calculate(false)?;
                    }
                }

                let mut effective_auto_match =
                    next_auto_match.unwrap_or(self.combination.auto_match);
                // Manual factor edit on a non-reference detector switches back to manual control.
                if factor_changed
                    && !run_match
                    && next_auto_match != Some(true)
                    && self.project.selected != effective_ref
                {
                    effective_auto_match = false;
                }

                let prev_trim = self.combination.outer_edge_trim;
                let trim_changed = next_outer_trim.is_some_and(|t| (t - prev_trim).abs() > 0.0);
                if let Some(trim) = next_outer_trim {
                    self.combination.outer_edge_trim = trim;
                }
                let prev_method = self.combination.match_method;
                let effective_method = next_match_method.unwrap_or(prev_method);
                let method_changed = effective_method != prev_method;
                let prev_ref = self.combination.match_reference;
                let ref_changed = next_ref_index.is_some_and(|r| r != prev_ref);

                let should_match_now = run_match
                    || turning_auto_on
                    || (effective_auto_match
                        && ready
                        && (factor_changed || trim_changed || method_changed || ref_changed));

                if should_match_now {
                    #[cfg(feature = "dioptrin")]
                    {
                        match self.match_detector_factors(effective_method, effective_ref) {
                            Ok(msg) => notice = Some(msg),
                            Err(err) => {
                                self.combination.outer_edge_trim = prev_trim;
                                return Err(err);
                            }
                        }
                    }
                    #[cfg(not(feature = "dioptrin"))]
                    {
                        self.combination.outer_edge_trim = prev_trim;
                        let _ = (effective_method, effective_ref);
                        return Err(
                            "Detector factor matching requires the native Dioptrin engine.".into(),
                        );
                    }
                } else if factor_changed || trim_changed || ref_changed {
                    self.combination.last_match = None;
                }
                if !effective_auto_match {
                    self.combination.last_match_error = None;
                }
                self.combination.auto_match = effective_auto_match;
                self.combination.match_method = effective_method;
                self.combination.match_reference = effective_ref;
                self.combination.patterns = want_patterns;
                self.combination.cakes = want_cakes;
                self.revision += 1;
                let mut reply = self.snapshot(true);
                if let Some(msg) = notice {
                    reply.result["combinationNotice"] = json!(msg);
                }
                Ok(Some(reply))
            }
            "save_combined_pattern" => {
                check_keys(args, &["path", "suggested_name"])?;
                let displayed = self
                    .combination
                    .pattern
                    .as_ref()
                    .filter(|_| self.combination_patterns_active())
                    .ok_or("Enable combined patterns before saving.")?;
                let mut curve = crate::pattern::Curve::from_json(displayed)?;
                curve.sigma = displayed["sigma"]
                    .as_array()
                    .map(|a| Arc::new(a.iter().filter_map(Value::as_f64).collect()));
                file_workflow::export_curve(
                    path(args)?,
                    &curve,
                    &self.settings.unit,
                    self.settings.geometry.wavelength,
                )?;
                Ok(Some(Reply::metadata(
                    json!({"ok":true,"savedPath":args["path"]}),
                )))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn update_combination_reply(
        &mut self,
        reply: &mut Reply,
        action: &str,
        args: &Value,
    ) -> Result<(), String> {
        if !reply.result["state"].is_object() {
            return Ok(());
        }
        let active = self.combination.patterns || self.combination.cakes;
        let skip_combination_update = matches!(
            action,
            "state"
                | "display_products"
                | "pixel"
                | "image_levels"
                | "integration_phase_state"
                | "integration_phase_guides"
                | "map_display"
                | "map_poll"
                | "integration_autoprocess_poll"
                | "save_project"
                | "save_calibration"
                | "save_distortion"
        ) || (action == "mask_file" && args["save"] == true);
        let current_indices = self.active_combination_indices();
        if self.combination.fixed_reference.is_some()
            && self.combination.fixed_reference != self.fixed_reference_candidate(&current_indices)
        {
            self.reset_fixed_reference();
        }
        if !skip_combination_update && self.combination.active_indices != current_indices {
            self.combination.pattern = None;
            self.combination.cake = None;
            self.combination.cake_values = None;
            self.combination.cake_source_unit = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.pattern_inputs = None;
                self.combination.matched_pattern_cache = None;
                self.combination.cake_inputs = None;
            }
            self.combination.last_match = None;
            self.combination.last_match_error = None;
            self.combination.active_indices = current_indices.clone();
        }
        let deferred = args["defer_integration"] == true
            && (self.pattern.is_none() || matches!(action, "open_project" | "recovery_restore"));
        if !skip_combination_update {
            let preserves_match = matches!(
                action,
                "combination_settings"
                    | "configuration_select"
                    | "integration_overlay"
                    | "integration_phase"
                    | "integration_background"
                    | "integration_clear_background"
                    | "integration_settings"
            ) || (action == "configuration"
                && matches!(args["operation"].as_str(), None | Some("select" | "rename")));
            let ready_now = self.combination_ready();
            if !preserves_match || !ready_now {
                self.combination.last_match = None;
                self.combination.last_match_error = None;
            }
            if !deferred && self.pending_auto_match() {
                #[cfg(feature = "dioptrin")]
                {
                    if self.run_pending_auto_match()? {
                        if !self.combination.patterns && reply.result.get("pattern").is_some() {
                            reply.result["pattern"] = json!(self.pattern);
                        }
                        if reply.result.get("image").is_none()
                            && let Some(processed) = &self.processed_raster
                        {
                            reply.result["image"] = processed.metadata.clone();
                            reply.buffers.push(processed.buffer.clone());
                        }
                        if reply.result["state"]["integration"].is_object() {
                            for (key, value) in self.processing.details().as_object().unwrap() {
                                reply.result["state"]["integration"][key] = value.clone();
                            }
                        }
                    }
                }
            }
        }
        if skip_combination_update {
            // Non-mutating and save commands must neither wipe nor recompute combination.
        } else if !active {
            self.combination.pattern = None;
            self.combination.cake = None;
            self.combination.cake_values = None;
            self.combination.cake_source_unit = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.pattern_inputs = None;
                self.combination.matched_pattern_cache = None;
                self.combination.cake_inputs = None;
            }
        } else if deferred {
            self.combination.pattern = None;
            self.combination.cake = None;
            self.combination.cake_values = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.pattern_inputs = None;
                self.combination.matched_pattern_cache = None;
                self.combination.cake_inputs = None;
            }
        } else if self.combination_ready() {
            #[cfg(feature = "dioptrin")]
            {
                self.refresh_combination()?;
                if self.combination.patterns
                    && self.combination.pattern.is_some()
                    && self.extend_phase_reflections_for_range()
                {
                    self.rebuild_pattern()?;
                    let batch_lines = self
                        .phases
                        .lines("d_A", self.settings.geometry.wavelength * 1e10);
                    if reply.result.get("batchPhaseLines").is_some() {
                        reply.result["batchPhaseLines"] = batch_lines.clone();
                    }
                    if reply.result["batch"].is_object() {
                        reply.result["batch"]["phaseLines"] = batch_lines;
                    }
                }
            }
            #[cfg(not(feature = "dioptrin"))]
            return Err("Detector combination requires the native Dioptrin engine.".into());
        } else {
            self.combination.pattern = None;
            self.combination.cake = None;
            self.combination.cake_values = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.pattern_inputs = None;
                self.combination.matched_pattern_cache = None;
                self.combination.cake_inputs = None;
            }
        }
        #[cfg(feature = "dioptrin")]
        if !skip_combination_update
            && matches!(
                action,
                "combination_settings"
                    | "configuration"
                    | "configuration_select"
                    | "open_project"
                    | "recovery_restore"
            )
            && !self.combination_patterns_active()
            && self.patterns.raw.is_none()
            && self.image.is_some()
            && self.settings.calibrated
            && args["defer_integration"] != true
            && reply.result.get("pattern").is_some()
        {
            self.calculate_preserving_cake()?;
            if let Some(p) = &self.pattern {
                reply.result["pattern"] = json!(p);
            }
            if reply.result["state"].is_object() {
                reply.result["state"]["elapsedMs"] = json!(self.elapsed_ms);
                reply.result["state"]["integration"]["spottinessAvailable"] = json!(
                    !self.combination_patterns_active()
                        && self
                            .patterns
                            .raw
                            .as_ref()
                            .is_some_and(|c| c.spread.is_some())
                );
                for (key, value) in self.patterns.details().as_object().unwrap() {
                    reply.result["state"]["integration"][key] = value.clone();
                }
            }
        }
        #[cfg(feature = "dioptrin")]
        if !skip_combination_update
            && matches!(
                action,
                "combination_settings"
                    | "configuration"
                    | "configuration_select"
                    | "open_project"
                    | "recovery_restore"
            )
            && !self.combination_cakes_active()
            && self.control.cake_requested()
            && self.image.is_some()
            && self.settings.calibrated
            && args["defer_integration"] != true
            && reply.result.get("cake").is_some_and(Value::is_null)
        {
            if self.cake.is_none() {
                self.ensure_cake()?;
            }
            if let Some(raster) = &self.cake {
                reply.result["cake"] = raster.metadata.clone();
                reply.buffers.push(raster.buffer.clone());
            }
        }
        reply.result["state"]["combination"] = self.combination_state();
        if reply.result["state"].is_object() {
            reply.result["state"]["integrationDirty"] = json!(self.integration_dirty());
        }
        let live_inputs: Vec<_> = reply.result["state"]["combination"]["configurations"]
            .as_array().into_iter().flatten()
            .filter(|cfg| cfg["inActiveGroup"] == true && cfg["liveSource"].is_string())
            .map(|cfg|json!({"index":cfg["index"],"source":cfg["liveSource"],"trainId":cfg["liveTrainId"]}))
            .collect();
        if self.combination.patterns
            && let Some(combined) = self.combination.pattern.as_ref()
            && reply.result.get("pattern").is_some()
        {
            let mut p = combined.as_ref().clone();
            let unit = p["unit"].as_str().unwrap_or(&self.patterns.unit).to_owned();
            p["curves"] = json!(self.patterns.overlay_curves(&unit)?);
            p["phaseLines"] = self
                .phases
                .lines(&unit, self.settings.geometry.wavelength * 1e10);
            if !live_inputs.is_empty() {
                p["liveInputs"] = json!(live_inputs);
            }
            reply.result["pattern"] = json!(Some(p));
        }
        if self.combination.cakes
            && self.control.cake_requested()
            && self.combination.cake.is_some()
            && reply.result.get("cake").is_some()
        {
            reply.result["cake"] = self
                .combination
                .cake
                .as_ref()
                .map(|r| r.metadata.clone())
                .unwrap_or(Value::Null);
            if !live_inputs.is_empty() {
                reply.result["cake"]["liveInputs"] = json!(live_inputs);
            }
            if let Some(raster) = &self.combination.cake {
                reply.buffers.push(raster.buffer.clone());
            }
        }
        Ok(())
    }

    #[cfg(feature = "dioptrin")]
    pub(super) fn refresh_combination(&mut self) -> Result<(), String> {
        // A saved project may display Q over an angular cake (or vice versa).
        // Reconstruct that scientific grid first, including for lazy products,
        // then calculate the pattern in its independently selected unit.
        if self.combination.cakes
            && self.control.cake_requested()
            && self.combination.cake.is_none()
            && let Some(unit) = self.combination.cake_source_unit.clone()
            && unit != self.settings.unit
        {
            let selected = std::mem::replace(&mut self.settings.unit, unit);
            let restored = self.refresh_combination_products();
            self.settings.unit = selected;
            restored?;
        }
        self.refresh_combination_products()
    }

    #[cfg(feature = "dioptrin")]
    pub(super) fn collect_combination_inputs(
        &self,
        unit_name: &str,
        need_variance: bool,
        need_proc_mask: bool,
    ) -> Result<(Key, Vec<CombinationDetectorState>), String> {
        let unit = radial_unit(unit_name);
        let mut detectors = vec![];
        let mut states = vec![];
        let empty_variance = Arc::new(Vec::<f64>::new());
        for idx in self.active_combination_indices() {
            self.control.check()?;
            let is_active = idx == self.project.selected;
            let inactive = if is_active {
                None
            } else {
                Some(
                    &self.project.configurations[idx]
                        .as_ref()
                        .expect("owned inactive configuration")
                        .state,
                )
            };
            let (
                settings,
                image_opt,
                processing,
                user_mask,
                mask_mode,
                effective_mask,
                processed_values,
                plugins,
                image_generation,
                scientific_generation,
            ) = if let Some(c) = inactive {
                (
                    &c.settings,
                    &c.image,
                    &c.processing,
                    &c.mask,
                    c.mask_mode,
                    &c.effective_mask,
                    &c.processed_values,
                    &c.plugins,
                    c.image_generation,
                    c.scientific_generation,
                )
            } else {
                (
                    &self.settings,
                    &self.image,
                    &self.processing,
                    &self.mask,
                    self.mask_mode,
                    &self.effective_mask,
                    &self.processed_values,
                    &self.plugins,
                    self.image_generation,
                    self.scientific_generation,
                )
            };
            if !settings.solid_angle {
                return Err("Combined detector results require solid-angle correction.".into());
            }
            let image = image_opt
                .as_ref()
                .ok_or("Load all detector images first.")?;
            let proc_mask = if need_proc_mask || processing.fluorescence_enabled() {
                self.processing_mask_for(processing, settings, image, user_mask)?
            } else {
                None
            };
            let mut local_proc = None;
            let sub_values = if let Some(pv) = processed_values {
                pv.clone()
            } else if !processing.active() {
                image.values.clone()
            } else {
                let mut proc = processing.clone();
                let vals = proc.values(
                    image,
                    image_generation,
                    &settings.geometry,
                    settings.polarization,
                    proc_mask.as_ref(),
                    &self.control,
                )?;
                local_proc = Some(proc);
                vals
            };
            let eff_proc = local_proc.as_ref().unwrap_or(processing);
            let variance = if need_variance {
                eff_proc
                    .variance()
                    .or_else(|| image.input_variance())
                    .unwrap_or_else(|| Arc::new(image.values.iter().map(|v| v.max(0.0)).collect()))
            } else {
                empty_variance.clone()
            };
            let has_enabled_plugin = plugins.states.iter().any(|p| p.enabled);
            let n = image.shape[0] * image.shape[1];
            let mut refreshed_mask = None;
            let mut refreshed_sci_gen = None;
            let frozen_mask =
                if !has_enabled_plugin && settings.use_mask && effective_mask.len() == n {
                    if let Some([r0, r1, c0, c1]) = settings.roi {
                        let mut m = effective_mask.as_ref().clone();
                        for row in 0..image.shape[0] {
                            for col in 0..image.shape[1] {
                                if row < r0 || row >= r1 || col < c0 || col >= c1 {
                                    m[row * image.shape[1] + col] = 1;
                                }
                            }
                        }
                        Arc::new(m)
                    } else {
                        effective_mask.clone()
                    }
                } else if has_enabled_plugin
                    && processed_values.is_some()
                    && settings.use_mask
                    && effective_mask.len() == n
                {
                    let mut m = effective_mask.as_ref().clone();
                    if let Some([r0, r1, c0, c1]) = settings.roi {
                        for row in 0..image.shape[0] {
                            for col in 0..image.shape[1] {
                                if row < r0 || row >= r1 || col < c0 || col >= c1 {
                                    m[row * image.shape[1] + col] = 1;
                                }
                            }
                        }
                    }
                    Arc::new(m)
                } else {
                    let mut m = if settings.use_mask {
                        let mut local_plugins = plugins.clone();
                        let sci_gen = if processed_values.is_some() {
                            scientific_generation
                        } else {
                            scientific_generation + 1
                        };
                        let geometry = settings.calibrated.then_some(&settings.geometry);
                        let mut combined = local_plugins.refresh(
                            &sub_values,
                            image.shape,
                            sci_gen,
                            geometry,
                            user_mask,
                            &self.control,
                        )?;
                        if let Some(built) =
                            self.physical_mask_for_detector(settings, image.shape, Some(image))?
                        {
                            for (dst, &src) in combined.iter_mut().zip(built.iter()) {
                                *dst |= src;
                            }
                        }
                        if combined.len() == n {
                            let mask_arc = Arc::new(combined.clone());
                            refreshed_mask = Some((mask_arc, local_plugins));
                            refreshed_sci_gen = Some(sci_gen);
                            combined
                        } else {
                            let mut blank = vec![0; n];
                            if let Some(built) =
                                self.physical_mask_for_detector(settings, image.shape, Some(image))?
                            {
                                for (dst, &src) in blank.iter_mut().zip(built.iter()) {
                                    *dst |= src;
                                }
                            }
                            blank
                        }
                    } else {
                        let mut blank = vec![0; n];
                        if let Some(built) =
                            self.physical_mask_for_detector(settings, image.shape, Some(image))?
                        {
                            for (dst, &src) in blank.iter_mut().zip(built.iter()) {
                                *dst |= src;
                            }
                        }
                        blank
                    };
                    if let Some([r0, r1, c0, c1]) = settings.roi {
                        for row in 0..image.shape[0] {
                            for col in 0..image.shape[1] {
                                if row < r0 || row >= r1 || col < c0 || col >= c1 {
                                    m[row * image.shape[1] + col] = 1;
                                }
                            }
                        }
                    }
                    let _ = mask_mode;
                    Arc::new(m)
                };
            let shape = image.shape;
            detectors.push(DetectorKey {
                geometry: settings.geometry.clone(),
                shape,
                supersampling: settings.supersampling,
                pyfai: settings.pyfai_splitting,
            });
            states.push(CombinationDetectorState {
                settings: settings.clone(),
                image: image_opt.clone(),
                processing: local_proc.unwrap_or_else(|| processing.clone()),
                sub_values,
                variance,
                mask: frozen_mask,
                proc_mask,
                shape,
                refreshed_mask,
                refreshed_sci_gen,
            });
        }
        // Reuse cached radial/azimuth coverage when detector geometries, shapes, and unit match,
        // avoiding full-detector calc_tth_all/calc_azimuth_all scans on every frame or config switch.
        let (radial, union) =
            if let Some(cached) = self.combination_plans.find_coverage(unit_name, &detectors) {
                cached
            } else {
                let (mut rmin, mut rmax, mut amin, mut amax) = (
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                );
                for detector in &detectors {
                    self.control.check()?;
                    let g = self.native_geometry_for(&detector.geometry, detector.shape)?;
                    let (d_rmin, d_rmax, d_amin, d_amax) = crate::worker_pool::install(|| {
                        let (mut drmin, mut drmax, mut damin, mut damax) = (
                            f64::INFINITY,
                            f64::NEG_INFINITY,
                            f64::INFINITY,
                            f64::NEG_INFINITY,
                        );
                        for r in unit.convert_from_tth(&g.calc_tth_all(), g.poni.wavelength) {
                            drmin = drmin.min(r);
                            drmax = drmax.max(r);
                        }
                        for a in g.calc_azimuth_all() {
                            damin = damin.min(a);
                            damax = damax.max(a);
                        }
                        (drmin, drmax, damin, damax)
                    });
                    rmin = rmin.min(d_rmin);
                    rmax = rmax.max(d_rmax);
                    amin = amin.min(d_amin);
                    amax = amax.max(d_amax);
                }
                let radial = [rmin.max(0.), rmax * (1. + f32::EPSILON as f64)];
                if !radial.iter().all(|v| v.is_finite()) || radial[0] >= radial[1] {
                    return Err("Combined detector radial coverage is invalid.".into());
                }
                let union = [
                    amin,
                    (amax + amax.abs() * f32::EPSILON as f64).min(std::f64::consts::PI),
                ];
                (radial, union)
            };
        let group_auto_bins = states
            .iter()
            .map(|s| s.settings.geometry.automatic_bins(s.shape))
            .max()
            .unwrap_or_else(|| self.automatic_bins());
        let key = Key {
            detectors,
            unit: unit_name.to_owned(),
            bins: if self.settings.automatic_binning {
                group_auto_bins
            } else {
                self.settings.bins
            },
            cake_bins: self.settings.cake_bins,
            polarization: self.settings.polarization,
            radial,
            union_azimuth: union,
            pattern_azimuth: self
                .settings
                .azimuth
                .map_or(union, |r| crate::sector::angular(Some(r))),
            cake_azimuth: self
                .settings
                .cake_azimuth
                .map_or(union, |r| crate::sector::angular(Some(r))),
        };
        Ok((key, states))
    }

    #[cfg(feature = "dioptrin")]
    fn matched_pattern_cache_valid(&self, matched: &MatchedPatternCache) -> bool {
        if !self.combination.patterns || self.settings.errors {
            return false;
        }
        let unit_ok = matched.key.unit == self.settings.unit
            || (matched.key.unit == "q_A^-1" && self.settings.unit == "d_A");
        if !unit_ok || matched.key.polarization.to_bits() != self.settings.polarization.to_bits() {
            return false;
        }
        let active_indices = self.active_combination_indices();
        if matched.active_indices != active_indices
            || active_indices.len() != matched.key.detectors.len()
        {
            return false;
        }
        let desired_pattern_azimuth = self
            .settings
            .azimuth
            .map_or(matched.key.union_azimuth, |r| {
                crate::sector::angular(Some(r))
            });
        if matched.key.pattern_azimuth != desired_pattern_azimuth {
            return false;
        }
        let mut group_auto_bins = 0usize;
        for (slot_i, &cfg_idx) in active_indices.iter().enumerate() {
            let (settings, image_opt, processing) = if cfg_idx == self.project.selected {
                (&self.settings, &self.image, &self.processing)
            } else {
                let Some(owned) = self
                    .project
                    .configurations
                    .get(cfg_idx)
                    .and_then(Option::as_ref)
                else {
                    return false;
                };
                (
                    &owned.state.settings,
                    &owned.state.image,
                    &owned.state.processing,
                )
            };
            let Some(image) = image_opt.as_ref() else {
                return false;
            };
            if !settings.solid_angle {
                return false;
            }
            group_auto_bins = group_auto_bins.max(settings.geometry.automatic_bins(image.shape));
            let det_key = &matched.key.detectors[slot_i];
            if det_key.geometry != settings.geometry
                || det_key.shape != image.shape
                || det_key.supersampling != settings.supersampling
                || det_key.pyfai != settings.pyfai_splitting
            {
                return false;
            }
            if !Arc::ptr_eq(&matched.source_images[slot_i], &image.values) {
                return false;
            }
            let image_name = image
                .path
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned());
            if matched.detector_meta[slot_i].0 != image_name
                || matched.detector_meta[slot_i].1.to_bits() != processing.factor.to_bits()
            {
                return false;
            }
            if matched.processing_details[slot_i] != processing.details() {
                return false;
            }
            let cur_planes = processing.cache_planes();
            if !matched.processing_planes[slot_i]
                .iter()
                .zip(cur_planes.iter())
                .all(|(a, b)| optional_arc_ptr_eq(a, b))
            {
                return false;
            }
        }
        let desired_bins = if self.settings.automatic_binning {
            group_auto_bins
        } else {
            self.settings.bins
        };
        matched.key.bins == desired_bins
    }

    #[cfg(feature = "dioptrin")]
    fn refresh_combination_products(&mut self) -> Result<(), String> {
        let matched_cache = self
            .combination
            .matched_pattern_cache
            .take()
            .filter(|m| self.matched_pattern_cache_valid(m));
        let need_cake = self.combination.cakes && self.control.cake_requested();
        if !need_cake && let Some(matched) = matched_cache {
            self.control.check()?;
            let (p, contributions) = combine_per_detector_pattern(
                matched.radial,
                matched.azimuthal,
                matched.per_det,
                matched.key.bins,
                false,
                self.combination.outer_edge_trim,
            );
            let pattern_val = build_combined_pattern_value(
                p,
                contributions,
                &matched.active_indices,
                &matched.detector_meta,
                &self.settings.unit,
                self.settings.geometry.wavelength,
                self.settings.trim_zeros,
            );
            self.combination.pattern = Some(Arc::new(pattern_val));
            // Discard any stale combined cake from a previous frame when cake is suppressed.
            self.combination.cake = None;
            self.combination.cake_values = None;
            self.combination.cake_inputs = None;
            let mut cached_key = matched.key;
            cached_key.unit = self.settings.unit.clone();
            let detector_meta_key = matched
                .detector_meta
                .iter()
                .map(|(n, f)| (n.clone(), f.to_bits()))
                .collect();
            let processed_identity = vec![None; matched.source_images.len()];
            self.combination.pattern_inputs = Some(PatternInputs {
                key: cached_key,
                source_images: matched.source_images,
                processed_identity,
                processing_details: matched.processing_details,
                processing_planes: matched.processing_planes,
                masks: matched.masks,
                detector_meta: detector_meta_key,
                errors: false,
                trim_zeros: self.settings.trim_zeros,
                outer_edge_trim: self.combination.outer_edge_trim,
                wavelength: self.settings.geometry.wavelength,
            });
            return Ok(());
        }

        let (key, states) =
            self.collect_combination_inputs(&self.settings.unit, self.settings.errors, false)?;
        let active_indices = self.active_combination_indices();
        for (&idx, state) in active_indices.iter().zip(&states) {
            if idx == self.project.selected {
                let pv_changed = self
                    .processed_values
                    .as_ref()
                    .is_none_or(|pv| !Arc::ptr_eq(pv, &state.sub_values));
                if pv_changed {
                    self.processing = state.processing.clone();
                    self.processed_values = Some(state.sub_values.clone());
                    self.processed_raster = None;
                    self.scientific_generation += 1;
                }
                if let Some((mask_arc, plugins_updated)) = &state.refreshed_mask {
                    if self.effective_mask.as_slice() != mask_arc.as_slice() {
                        self.mask_raster = None;
                    }
                    self.effective_mask = mask_arc.clone();
                    self.plugins = plugins_updated.clone();
                    if let Some(sg) = state.refreshed_sci_gen {
                        self.scientific_generation = self.scientific_generation.max(sg);
                    }
                }
            } else if let Some(slot) = self.project.configurations.get_mut(idx)
                && let Some(owned) = slot.as_mut()
            {
                let pv_changed = owned
                    .state
                    .processed_values
                    .as_ref()
                    .is_none_or(|pv| !Arc::ptr_eq(pv, &state.sub_values));
                if pv_changed || state.refreshed_mask.is_some() {
                    let st = &mut std::rc::Rc::make_mut(owned).state;
                    if pv_changed {
                        st.processing = state.processing.clone();
                        st.processed_values = Some(state.sub_values.clone());
                        st.processed_raster = None;
                    }
                    if let Some((mask_arc, plugins_updated)) = &state.refreshed_mask {
                        st.effective_mask = mask_arc.clone();
                        st.plugins = plugins_updated.clone();
                        st.mask_raster = None;
                        if let Some(sg) = state.refreshed_sci_gen {
                            st.scientific_generation = st.scientific_generation.max(sg);
                        }
                    }
                }
            }
        }
        let masks_owned: Vec<Arc<Vec<u8>>> = states.iter().map(|s| s.mask.clone()).collect();
        let masks: Vec<&[u8]> = masks_owned.iter().map(|m| m.as_slice()).collect();
        let source_images: Vec<Arc<Vec<f64>>> = states
            .iter()
            .filter_map(|s| s.image.as_ref().map(|im| im.values.clone()))
            .collect();
        let processed_identity: Vec<Option<Arc<Vec<f64>>>> = states
            .iter()
            .map(|s| {
                if self.settings.errors || s.processing.fluorescence_enabled() {
                    Some(s.sub_values.clone())
                } else {
                    None
                }
            })
            .collect();
        let processing_details: Vec<Value> =
            states.iter().map(|s| s.processing.details()).collect();
        let processing_planes: Vec<[Option<Arc<Vec<f64>>>; 4]> =
            states.iter().map(|s| s.processing.cache_planes()).collect();
        let detector_meta: Vec<(Option<String>, f64)> = states
            .iter()
            .map(|s| {
                let image_name = s
                    .image
                    .as_ref()
                    .and_then(|im| im.path.file_stem())
                    .map(|n| n.to_string_lossy().into_owned());
                (image_name, s.processing.factor)
            })
            .collect();
        let detector_meta_key: Vec<(Option<String>, u64)> = detector_meta
            .iter()
            .map(|(name, factor)| (name.clone(), factor.to_bits()))
            .collect();
        let images: Vec<DetectorImage> = states
            .into_iter()
            .map(|state| (state.sub_values, state.shape, state.variance))
            .collect();
        let plans = self.combination_plans.get_or_build(key, &masks)?;
        plans.ensure_masks(&masks)?;
        if self.combination.patterns {
            let cached_pattern = self.combination.pattern.is_some()
                && self
                    .combination
                    .pattern_inputs
                    .as_ref()
                    .is_some_and(|inputs| {
                        inputs.matches(
                            &plans.key,
                            &source_images,
                            &processed_identity,
                            &processing_details,
                            &processing_planes,
                            &masks,
                            &detector_meta_key,
                            self.settings.errors,
                            self.settings.trim_zeros,
                            self.combination.outer_edge_trim,
                            self.settings.geometry.wavelength,
                        )
                    });
            if !cached_pattern {
                let (p, contributions) = if let Some(matched) = matched_cache
                    && matched.masks.len() == masks_owned.len()
                    && matched
                        .masks
                        .iter()
                        .zip(&masks_owned)
                        .all(|(a, b)| a.as_slice() == b.as_slice())
                {
                    combine_per_detector_pattern(
                        matched.radial,
                        matched.azimuthal,
                        matched.per_det,
                        matched.key.bins,
                        false,
                        self.combination.outer_edge_trim,
                    )
                } else {
                    plans.integrate_pattern_with_contributions(
                        &images,
                        &masks,
                        self.settings.errors,
                        self.combination.outer_edge_trim,
                    )?
                };
                let pattern_val = build_combined_pattern_value(
                    p,
                    contributions,
                    &active_indices,
                    &detector_meta,
                    &self.settings.unit,
                    self.settings.geometry.wavelength,
                    self.settings.trim_zeros,
                );
                self.combination.pattern = Some(Arc::new(pattern_val));
                self.combination.pattern_inputs = Some(PatternInputs {
                    key: plans.key.clone(),
                    source_images,
                    processed_identity,
                    processing_details,
                    processing_planes,
                    masks: masks_owned.clone(),
                    detector_meta: detector_meta_key,
                    errors: self.settings.errors,
                    trim_zeros: self.settings.trim_zeros,
                    outer_edge_trim: self.combination.outer_edge_trim,
                    wavelength: self.settings.geometry.wavelength,
                });
            }
        } else {
            self.combination.pattern = None;
            self.combination.pattern_inputs = None;
        }
        if need_cake {
            if self.combination.cake.is_some()
                && self
                    .combination
                    .cake_inputs
                    .as_ref()
                    .is_some_and(|inputs| inputs.matches(&plans.key, &images, &masks))
            {
                return Ok(());
            }
            let p = plans.integrate_cake(&images, &masks, self.settings.errors)?;
            let mut raster = Raster::image(&p.intensity, [plans.key.cake_bins, plans.key.bins]);
            raster.metadata["radialRange"] = json!([p.radial[0], p.radial[p.radial.len() - 1]]);
            raster.metadata["azimuthRange"] = json!([
                p.azimuthal[0].to_degrees(),
                p.azimuthal[p.azimuthal.len() - 1].to_degrees()
            ]);
            raster.metadata["unit"] = json!(if self.settings.unit == "d_A" {
                "q_A^-1"
            } else {
                &self.settings.unit
            });
            self.combination.cake_source_unit = raster.metadata["unit"].as_str().map(str::to_owned);
            self.combination.cake = Some(raster);
            self.combination.cake_values = Some(Arc::new(p.intensity));
            self.combination.cake_inputs = Some(CakeInputs {
                key: plans.key.clone(),
                images: images.iter().map(|(pixels, _, _)| pixels.clone()).collect(),
                masks: masks_owned,
            });
        } else {
            self.combination.cake = None;
            self.combination.cake_values = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.cake_inputs = None;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "dioptrin"))]
mod tests {
    use super::*;

    fn make_raw(intensities: &[f64], counts: &[f64]) -> DetectorPatternRaw {
        let sum_norm = counts.to_vec();
        let sum_signal = intensities
            .iter()
            .zip(counts)
            .map(|(&y, &c)| if c > 0.0 { y * c } else { 0.0 })
            .collect();
        DetectorPatternRaw {
            sum_signal,
            sum_norm,
            sum_variance: None,
            count: counts.to_vec(),
        }
    }

    #[test]
    fn trim_detectors_in_overlap_cuts_only_overlap_edges_and_preserves_full_pattern_ends() {
        let n = 150;
        // Det 0 covers 0..100 (low-Q), Det 1 covers 50..150 (high-Q), overlap is 50..100.
        let mut c0 = vec![0.0; n];
        let mut y0 = vec![0.0; n];
        for b in 0..100 {
            c0[b] = if b >= 90 { (100 - b) as f64 } else { 100.0 };
            y0[b] = if b >= 95 { 9999.0 } else { 10.0 };
        }
        let mut c1 = vec![0.0; n];
        let mut y1 = vec![0.0; n];
        for b in 50..150 {
            c1[b] = if b < 55 { (b - 49) as f64 } else { 100.0 };
            y1[b] = if b < 55 { 8888.0 } else { 10.0 };
        }

        // 0% trim leaves all bins untouched
        let mut zero_trimmed = vec![make_raw(&y0, &c0), make_raw(&y1, &c1)];
        trim_detectors_in_overlap(&mut zero_trimmed, 0.0);
        assert_eq!(zero_trimmed[0].count[99], 1.0);
        assert_eq!(zero_trimmed[1].count[50], 1.0);

        // 5% trim cuts Det 0's high-Q outer edge (95..100) and Det 1's low-Q inner edge (50..55)
        // inside the overlap, while preserving Det 0's start (0..5) and Det 1's end (145..150).
        let mut trimmed = vec![make_raw(&y0, &c0), make_raw(&y1, &c1)];
        trim_detectors_in_overlap(&mut trimmed, 0.05);
        // Full pattern beginning & end are untouched!
        assert_eq!(trimmed[0].count[0], 100.0);
        assert_eq!(trimmed[0].count[4], 100.0);
        assert_eq!(trimmed[1].count[145], 100.0);
        assert_eq!(trimmed[1].count[149], 100.0);
        // Overlap edges are trimmed cleanly!
        assert_eq!(trimmed[0].count[99], 0.0);
        assert_eq!(trimmed[0].count[96], 0.0);
        assert_eq!(trimmed[1].count[50], 0.0);
        assert_eq!(trimmed[1].count[54], 0.0);
        // Core overlap bins survive in both detectors!
        assert_eq!(trimmed[0].count[75], 100.0);
        assert_eq!(trimmed[1].count[75], 100.0);
        // Zero-coverage holes are never introduced across the full 0..150 span
        for b in 0..n {
            assert!(
                trimmed[0].count[b] > 0.0 || trimmed[1].count[b] > 0.0,
                "bin {b} should not become a hole"
            );
        }
    }

    #[test]
    fn match_factors_all_four_methods_recover_exact_scale_and_handle_edge_cases() {
        let n = 120;
        let radial: Vec<f64> = (0..n).map(|i| 1.0 + 0.1 * i as f64).collect();
        let mut c0 = vec![0.0; n];
        let mut c1 = vec![0.0; n];
        let mut y0 = vec![0.0; n];
        let mut y1 = vec![0.0; n];

        // Detector 0 covers 0..80, Detector 1 covers 40..120, true ratio y0 / y1 = 0.25
        for b in 0..80 {
            c0[b] = 200.0;
            y0[b] = 50.0 + 30.0 * (-(radial[b] - 6.0).powi(2) / 2.0).exp();
        }
        for b in 40..120 {
            c1[b] = 200.0;
            y1[b] = 4.0 * (50.0 + 30.0 * (-(radial[b] - 6.0).powi(2) / 2.0).exp());
        }

        let dets = [make_raw(&y0, &c0), make_raw(&y1, &c1)];
        for method in [
            FactorMatchMethod::MedianRatio,
            FactorMatchMethod::Huber,
            FactorMatchMethod::Integral,
            FactorMatchMethod::WeightedLsq,
        ] {
            let summary =
                match_factors_from_detectors(&radial, &dets, method, 0, 1.0, 0.05, "q_A^-1")
                    .unwrap();
            assert!((summary.factors[0] - 1.0).abs() < 1e-12);
            assert!(
                (summary.factors[1] - 0.25).abs() < 1e-6,
                "{method:?}: got {}",
                summary.factors[1]
            );
            assert!(summary.overlap_bins >= 30);
            assert!(summary.residual_pct.unwrap() < 1e-4);
        }

        // Inject a massive outlier spike on 2 bins in the overlap: MedianRatio and Huber must resist it.
        let mut y1_outlier = y1.clone();
        y1_outlier[55] *= 50.0;
        y1_outlier[56] *= 50.0;
        let dets_outlier = [make_raw(&y0, &c0), make_raw(&y1_outlier, &c1)];
        for method in [FactorMatchMethod::MedianRatio, FactorMatchMethod::Huber] {
            let summary = match_factors_from_detectors(
                &radial,
                &dets_outlier,
                method,
                0,
                1.0,
                0.05,
                "q_A^-1",
            )
            .unwrap();
            assert!(
                (summary.factors[1] - 0.25).abs() < 0.01,
                "outlier resilience failed for {method:?}: {}",
                summary.factors[1]
            );
        }

        // Shifted sharp Bragg peak inside the overlap: Integral conserves total peak flux.
        let mut y0_peak = vec![0.0; n];
        let mut y1_peak = vec![0.0; n];
        for (b, slot) in y0_peak.iter_mut().enumerate().take(80) {
            *slot = 10.0 + 500.0 * (-((b as f64 - 55.0) / 1.0).powi(2)).exp();
        }
        for (b, slot) in y1_peak.iter_mut().enumerate().take(120).skip(40) {
            // Same peak shifted by 2 bins and 5x brighter
            *slot = 5.0 * (10.0 + 500.0 * (-((b as f64 - 57.0) / 1.0).powi(2)).exp());
        }
        let dets_peak = [make_raw(&y0_peak, &c0), make_raw(&y1_peak, &c1)];
        let area_summary = match_factors_from_detectors(
            &radial,
            &dets_peak,
            FactorMatchMethod::Integral,
            0,
            1.0,
            0.05,
            "q_A^-1",
        )
        .unwrap();
        assert!(
            (area_summary.factors[1] - 0.2).abs() < 0.005,
            "integral should be shift-invariant, got {}",
            area_summary.factors[1]
        );
    }

    #[test]
    fn match_factors_solves_three_detector_chain_and_rejects_disjoint_detectors() {
        let n = 150;
        let radial: Vec<f64> = (0..n).map(|i| 1.0 + 0.1 * i as f64).collect();
        let mut c0 = vec![0.0; n];
        let mut c1 = vec![0.0; n];
        let mut c2 = vec![0.0; n];
        let mut y0 = vec![0.0; n];
        let mut y1 = vec![0.0; n];
        let mut y2 = vec![0.0; n];

        // Chain: 0 (0..60) <-> 1 (30..105) <-> 2 (75..150), with NO direct 0<->2 overlap.
        // True intensities: y0 = 100, y1 = 200 (factor 0.5), y2 = 500 (factor 0.2).
        for b in 0..60 {
            c0[b] = 100.0;
            y0[b] = 100.0;
        }
        for b in 30..105 {
            c1[b] = 100.0;
            y1[b] = 200.0;
        }
        for b in 75..150 {
            c2[b] = 100.0;
            y2[b] = 500.0;
        }
        let chain = [make_raw(&y0, &c0), make_raw(&y1, &c1), make_raw(&y2, &c2)];
        let res = match_factors_from_detectors(
            &radial,
            &chain,
            FactorMatchMethod::MedianRatio,
            0,
            2.0, // reference factor = 2.0 -> expected [2.0, 1.0, 0.4]
            0.05,
            "q_A^-1",
        )
        .unwrap();
        assert!((res.factors[0] - 2.0).abs() < 1e-12);
        assert!((res.factors[1] - 1.0).abs() < 1e-6);
        assert!((res.factors[2] - 0.4).abs() < 1e-6);

        // Disjoint detectors must fail clearly
        let disjoint = [make_raw(&y0, &c0), make_raw(&y2, &c2)];
        assert!(
            match_factors_from_detectors(
                &radial,
                &disjoint,
                FactorMatchMethod::MedianRatio,
                0,
                1.0,
                0.05,
                "q_A^-1"
            )
            .is_err()
        );
    }

    #[test]
    fn trim_detectors_in_overlap_handles_heavily_masked_detector_with_stray_inner_pixel() {
        let mut counts = vec![0.0; 120];
        let mut intensities = vec![0.0; 120];
        // One stray active pixel near the inner edge, huge masked gap, then 10 active outer bins.
        counts[5] = 1.0;
        intensities[5] = 10.0;
        for b in 90..100 {
            counts[b] = 100.0;
            intensities[b] = 25.0;
        }
        // Companion detector covers 50..120 so bins 90..100 lie inside its core.
        let mut c2 = vec![0.0; 120];
        let mut y2 = vec![0.0; 120];
        for b in 50..120 {
            c2[b] = 100.0;
            y2[b] = 25.0;
        }
        let mut trimmed = vec![make_raw(&intensities, &counts), make_raw(&y2, &c2)];
        trim_detectors_in_overlap(&mut trimmed, 0.05);
        // Active bin count of Det 0 is 11 -> round(11 * 0.05) = 1 outermost active bin trimmed (bin 99).
        assert_eq!(trimmed[0].count[99], 0.0);
        // Core active bins 90..=98 must survive rather than being wiped by the masked gap span.
        for (b, &cnt) in trimmed[0].count.iter().enumerate().take(99).skip(90) {
            assert_eq!(cnt, 100.0, "bin {b} should survive");
        }
        // Det 1's far outer end (115..120) is NOT covered by Det 0, so it must stay intact.
        for (b, &cnt) in trimmed[1].count.iter().enumerate().take(120).skip(115) {
            assert_eq!(cnt, 100.0, "outer end bin {b} must survive");
        }
    }

    #[test]
    fn weighted_lsq_is_symmetric_and_handles_reference_selection_and_zero_trim() {
        let n = 150;
        let radial: Vec<f64> = (0..n).map(|i| 1.0 + 0.1 * i as f64).collect();
        let mut c0 = vec![0.0; n];
        let mut c1 = vec![0.0; n];
        let mut c2 = vec![0.0; n];
        let mut y0 = vec![0.0; n];
        let mut y1 = vec![0.0; n];
        let mut y2 = vec![0.0; n];
        for b in 0..60 {
            c0[b] = 100.0;
            y0[b] = 100.0 + (b % 7) as f64 * 12.0;
        }
        for b in 30..105 {
            c1[b] = 100.0;
            // Add asymmetric noise so OLS would be biased while symmetric geometric-mean WLS stays reciprocal
            y1[b] = 2.0 * (100.0 + (b % 7) as f64 * 12.0) + if b % 2 == 0 { 15.0 } else { -12.0 };
        }
        for b in 75..150 {
            c2[b] = 100.0;
            y2[b] = 5.0 * (100.0 + (b % 7) as f64 * 12.0);
        }

        let forward = [make_raw(&y0, &c0), make_raw(&y1, &c1)];
        let reverse = [make_raw(&y1, &c1), make_raw(&y0, &c0)];
        let f_ab = match_factors_from_detectors(
            &radial,
            &forward,
            FactorMatchMethod::WeightedLsq,
            0,
            1.0,
            0.05,
            "q_A^-1",
        )
        .unwrap()
        .factors[1];
        let f_ba = match_factors_from_detectors(
            &radial,
            &reverse,
            FactorMatchMethod::WeightedLsq,
            0,
            1.0,
            0.05,
            "q_A^-1",
        )
        .unwrap()
        .factors[1];
        assert!(
            (f_ab * f_ba - 1.0).abs() < 1e-10,
            "WeightedLsq must be symmetric: f_ab={f_ab}, f_ba={f_ba}, prod={}",
            f_ab * f_ba
        );

        // 3-detector chain with reference_index = 2
        let chain = [make_raw(&y0, &c0), make_raw(&y1, &c1), make_raw(&y2, &c2)];
        let ref2 = match_factors_from_detectors(
            &radial,
            &chain,
            FactorMatchMethod::WeightedLsq,
            2,
            1.0,
            0.05,
            "q_A^-1",
        )
        .unwrap();
        assert!((ref2.factors[2] - 1.0).abs() < 1e-12);
        assert!(
            (ref2.factors[0] - 5.0).abs() < 0.2,
            "expected ~5.0, got {}",
            ref2.factors[0]
        );

        // Narrow 6-bin overlap right at detector 0's outer edge: outer_edge_trim = 0.0 must be respected.
        let mut nc0 = vec![0.0; 100];
        let mut nc1 = vec![0.0; 100];
        let mut ny0 = vec![0.0; 100];
        let mut ny1 = vec![0.0; 100];
        for b in 0..50 {
            nc0[b] = 100.0;
            ny0[b] = 80.0;
        }
        for b in 44..100 {
            nc1[b] = 100.0;
            ny1[b] = 160.0;
        }
        let narrow = [make_raw(&ny0, &nc0), make_raw(&ny1, &nc1)];
        let narrow_res = match_factors_from_detectors(
            &radial[..100],
            &narrow,
            FactorMatchMethod::MedianRatio,
            0,
            1.0,
            0.0,
            "q_A^-1",
        )
        .unwrap();
        assert!((narrow_res.factors[1] - 0.5).abs() < 1e-9);
        assert_eq!(narrow_res.overlap_bins, 6);
    }

    #[test]
    fn removing_configuration_decrements_match_reference_once() {
        let mut session = Session::new(std::env::temp_dir());
        for i in 1..=2 {
            session.invoke(&Request {
                id: i,
                action: "configuration".into(),
                payload: json!({ "operation": "add" }),
                cached_buffers: vec![],
            });
        }
        session.combination.match_reference = 2;
        let remove0 = session.invoke(&Request {
            id: 3,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(remove0.result["ok"], true);
        let removed = session.invoke(&Request {
            id: 4,
            action: "configuration".into(),
            payload: json!({ "operation": "remove" }),
            cached_buffers: vec![],
        });
        assert_eq!(removed.result["ok"], true);
        assert_eq!(session.combination.match_reference, 1);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn cancelled_auto_match_propagates_cancellation_and_rolls_back_factors() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::new(dir.path().to_path_buf());
        let load = |sess: &mut Session, val: f32, name: &str, tilt: f64| {
            let mut img = crate::image::Image::from_in_memory(
                dir.path().join(format!("{name}.tif")),
                [16, 16],
                vec![val; 256],
                "F32".into(),
                0,
                1,
                "raw",
                vec![],
                "det".into(),
            )
            .unwrap();
            img.options = json!({});
            sess.publish_image(img).unwrap();
            sess.settings.calibrated = true;
            sess.settings.geometry.dist = 0.2;
            sess.settings.geometry.wavelength = 1.0e-10;
            sess.settings.geometry.pixel1 = 1e-3;
            sess.settings.geometry.pixel2 = 1e-3;
            sess.settings.geometry.poni1 = 8e-3;
            sess.settings.geometry.poni2 = 8e-3;
            sess.settings.geometry.rot1 = tilt;
            sess.settings.unit = "q_A^-1".into();
            sess.settings.automatic_binning = false;
            sess.settings.bins = 32;
            sess.settings.cake_bins = 16;
            sess.settings.solid_angle = true;
            sess.calculate(false).unwrap();
        };
        load(&mut s, 100.0, "d0", 0.0);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 50.0, "d1", 0.015);
        s.combination.patterns = false;
        s.combination.cakes = false;
        s.combination.auto_match = true;
        s.combination.match_reference = 0;
        s.combination.last_match = None;
        s.combination.last_match_error = None;
        let orig_factor = s.processing.factor;

        s.control.cancel();
        let err = s
            .run_pending_auto_match()
            .expect_err("cancelled auto-match must propagate cancellation");
        assert!(err.starts_with("Operation cancelled"), "{err}");
        assert!(
            s.combination.last_match_error.is_none(),
            "cancellation must not be swallowed into last_match_error"
        );
        assert_eq!(s.processing.factor, orig_factor);
    }

    #[test]
    fn combined_overlay_name_uses_exposure_aware_labels() {
        let make_image = |path: &str, frame: usize, frames: usize, options: Value| {
            let mut img = Image::from_in_memory(
                PathBuf::from(path),
                [2, 2],
                vec![1.0; 4],
                "F32".into(),
                frame,
                frames,
                "raw",
                vec![],
                "det".into(),
            )
            .unwrap();
            img.options = options;
            img
        };

        // Shared EuXFEL run: avg, multi-frame shot, single-frame
        let raw_avg = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/raw/r0095_avg",
            0,
            1,
            json!({}),
        );
        let proc_avg = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/proc/r0095_avg",
            0,
            1,
            json!({}),
        );
        assert_eq!(
            format_combined_overlay_name(&[&raw_avg, &proc_avg], Some(&raw_avg), 2),
            "r0095_avg_combined"
        );

        let raw_shot = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/raw/r0095",
            3,
            10,
            json!({}),
        );
        let proc_shot = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/proc/r0095",
            3,
            10,
            json!({}),
        );
        assert_eq!(
            format_combined_overlay_name(&[&raw_shot, &proc_shot], Some(&raw_shot), 2),
            "r0095_00003_combined"
        );

        let raw_single = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/raw/r0095",
            0,
            1,
            json!({}),
        );
        let proc_single = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/proc/r0095",
            0,
            1,
            json!({}),
        );
        assert_eq!(
            format_combined_overlay_name(&[&raw_single, &proc_single], Some(&raw_single), 2),
            "r0095_combined"
        );

        // Conflicting proposals, conflicting runs, and mixed avg/individual exposures
        // must fall back to the generic detector-count label.
        let prop_a = make_image(
            "/gpfs/exfel/exp/HED/202603/p011658/raw/r0095",
            0,
            1,
            json!({}),
        );
        let prop_b = make_image(
            "/gpfs/exfel/exp/HED/202603/p007316/proc/r0095",
            0,
            1,
            json!({}),
        );
        assert_eq!(
            format_combined_overlay_name(&[&prop_a, &prop_b], Some(&prop_a), 2),
            "Combined (2 detectors)"
        );

        let run_96 = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/proc/r0096",
            0,
            1,
            json!({}),
        );
        assert_eq!(
            format_combined_overlay_name(&[&raw_single, &run_96], Some(&raw_single), 2),
            "Combined (2 detectors)"
        );

        let raw_avg = make_image(
            "/gpfs/exfel/exp/HED/202603/p010476/raw/r0095_avg",
            0,
            1,
            json!({}),
        );
        assert_eq!(
            format_combined_overlay_name(&[&raw_avg, &proc_single], Some(&raw_avg), 2),
            "Combined (2 detectors)"
        );

        // EuXFEL run_frame metadata even with generic paths
        let meta_a = make_image(
            "det_a.h5",
            2,
            5,
            json!({ "run_frame": { "proposal": 10476, "run": 42, "averageRun": false } }),
        );
        let meta_b = make_image(
            "det_b.h5",
            2,
            5,
            json!({ "run_frame": { "proposal": 10476, "run": 42, "averageRun": false } }),
        );
        assert_eq!(
            format_combined_overlay_name(&[&meta_a, &meta_b], Some(&meta_a), 2),
            "r0042_00002_combined"
        );

        // Live ZeroMQ stream: train ID (active config wins for VAREX ±2 offset) and seq fallback
        let live_jf = make_image(
            "zmq://host/train_1000",
            0,
            1,
            json!({ "live_stream": true, "live_train_id": 1000, "live_seq": 7 }),
        );
        let live_varex = make_image(
            "zmq://host/train_1002",
            0,
            1,
            json!({ "live_stream": true, "live_train_id": 1002, "live_seq": 7 }),
        );
        assert_eq!(
            format_combined_overlay_name(&[&live_jf, &live_varex], Some(&live_jf), 2),
            "train_1000_combined"
        );
        assert_eq!(
            format_combined_overlay_name(&[&live_jf, &live_varex], Some(&live_varex), 2),
            "train_1002_combined"
        );

        let live_seq_a = make_image(
            "zmq://host/seq_9",
            0,
            1,
            json!({ "live_stream": true, "live_seq": 9 }),
        );
        let live_seq_b = make_image(
            "zmq://host/seq_9",
            0,
            1,
            json!({ "live_stream": true, "live_seq": 9 }),
        );
        assert_eq!(
            format_combined_overlay_name(&[&live_seq_a, &live_seq_b], Some(&live_seq_a), 2),
            "seq_9_combined"
        );

        // Local files with identical stem (single and multi-frame)
        let same_a = make_image("/dir1/LaB6_001.tif", 0, 1, json!({}));
        let same_b = make_image("/dir2/LaB6_001.tif", 0, 1, json!({}));
        assert_eq!(
            format_combined_overlay_name(&[&same_a, &same_b], Some(&same_a), 2),
            "LaB6_001_combined"
        );

        let scan_a = make_image("/dir1/scan.h5", 5, 10, json!({}));
        let scan_b = make_image("/dir2/scan.h5", 5, 10, json!({}));
        assert_eq!(
            format_combined_overlay_name(&[&scan_a, &scan_b], Some(&scan_a), 2),
            "scan_00005_combined"
        );

        // Distinct local files: 2, 3, and 4 detectors
        let det_a = make_image("/data/det_a.tif", 0, 1, json!({}));
        let det_b = make_image("/data/det_b.tif", 0, 1, json!({}));
        let det_c = make_image("/data/det_c.tif", 0, 1, json!({}));
        let det_d = make_image("/data/det_d.tif", 0, 1, json!({}));
        assert_eq!(
            format_combined_overlay_name(&[&det_a, &det_b], Some(&det_a), 2),
            "det_a + det_b"
        );
        assert_eq!(
            format_combined_overlay_name(&[&det_a, &det_b, &det_c], Some(&det_a), 3),
            "det_a + det_b + det_c"
        );
        assert_eq!(
            format_combined_overlay_name(&[&det_a, &det_b, &det_c, &det_d], Some(&det_a), 4),
            "det_a + det_b (+2 more)"
        );

        // Missing image or empty path falls back to generic label
        let empty = make_image("", 0, 1, json!({}));
        assert_eq!(
            format_combined_overlay_name(&[&det_a], Some(&det_a), 2),
            "Combined (2 detectors)"
        );
        assert_eq!(
            format_combined_overlay_name(&[&det_a, &empty], Some(&det_a), 2),
            "Combined (2 detectors)"
        );
    }
}
