//! Persistent, worker-owned integration plans. No Python fallback.
use crate::{
    control::Control,
    display::Raster,
    geometry::Geometry as Parameters,
    gpu::{
        self, ComputeBackend, GpuPrecision,
        plans::{Gpu1dPlan, Gpu2dPlan},
    },
    image::{CombinedSource, Image},
};
use dioptrin::{
    integration::{
        Dynamic1dPlan, Dynamic1dWorker, Fixed1dPlan, FixedCsr1dInputPlan, FixedCsr1dPlan,
        FixedGrid2dPlan, InputOrder, IntegrationGrid2d, IntegrationMethod, Integrator, MaskMode,
        RadialUnit, SparseLayout,
    },
    mask::Mask,
};
use dioptrin_io::{
    PixelBuffer, PixelType,
    hdf5::{
        Limits,
        raw::{ParallelBlockBuffer, PipelineOptions, PixelBlock, RawReader},
    },
};
use serde_json::{Value, json};
use std::sync::Arc;
#[path = "series_pipeline.rs"]
mod series_pipeline;

/// Remove only contiguous exact-zero edges, keeping every radial array aligned.
/// Keep an entirely zero pattern (for example, image minus itself) on its grid.
pub(super) fn trim_zero_edges(
    x: &mut Vec<f64>,
    y: &mut Vec<f64>,
    sigma: Option<&mut Vec<f64>>,
    spread: Option<&mut Vec<f64>>,
) {
    let Some(start) = y.iter().position(|v| *v != 0.0) else {
        return;
    };
    let end = y.iter().rposition(|v| *v != 0.0).unwrap() + 1;
    for values in [Some(x), Some(y), sigma, spread].into_iter().flatten() {
        values.truncate(end);
        values.drain(..start);
    }
}

pub struct Products {
    pub pattern: Value,
    pub cake: Raster,
    pub cake_values: Vec<f64>,
    pub sigma: Option<Vec<f64>>,
}
#[derive(Clone, PartialEq)]
pub struct Options {
    pub bins: usize,
    pub automatic_bins: bool,
    pub cake_bins: usize,
    pub unit: String,
    pub polarization: f64,
    pub errors: bool,
    pub supersampling: usize,
    pub pyfai: bool,
    pub solid_angle: bool,
    pub azimuth: Option<[f64; 2]>,
    pub cake_azimuth: Option<[f64; 2]>,
    pub trim: bool,
    pub spread: bool,
    pub dynamic_mask: bool,
    pub csc: bool,
    pub auto_layout: bool,
    pub compute_backend: ComputeBackend,
    pub gpu_precision: GpuPrecision,
}
#[derive(Clone, PartialEq)]
struct Key {
    shape: [usize; 2],
    geometry: Parameters,
    bins: usize,
    angular_bins: usize,
    unit: String,
    polarization: f64,
    supersampling: usize,
    pyfai: bool,
    mask: Vec<u8>,
    dynamic: bool,
    csc: bool,
    auto_layout: bool,
    solid: bool,
    azimuth: Option<[f64; 2]>,
}
struct Plan {
    key: Key,
    engine: Integrator,
    fixed: Option<Arc<Fixed1dPlan>>,
    gpu_1d: Option<(GpuPrecision, Option<Arc<Gpu1dPlan>>)>,
    gpu_1d_flip: Option<(GpuPrecision, Option<Arc<Gpu1dPlan>>)>,
    gpu_2d: Option<(GpuPrecision, Option<Arc<Gpu2dPlan>>)>,
    general_1d: Option<Arc<dioptrin::lut::Lut1d>>,
    dynamic_series: Option<Arc<Dynamic1dPlan>>,
    compatibility_1d: Option<Arc<FixedCsr1dPlan>>,
    custom_snapshot_rejected: bool,
    #[cfg(test)]
    compatibility_build_attempts: usize,
    compatibility_input: Option<Arc<FixedCsr1dInputPlan>>,
    compatibility_cake: Option<CompatibilityCake>,
    general_2d: Option<crate::sector::Grid>,
    normalization: Option<Arc<Vec<f64>>>,
    radial: Option<[f64; 2]>,
    cake_azimuth: Option<[f64; 2]>,
}
struct CompatibilityCake {
    grid: IntegrationGrid2d,
    fixed: Option<FixedGrid2dPlan>,
    radial: [f64; 2],
    azimuth: [f64; 2],
}
struct RawSource {
    source: CombinedSource,
    reader: RawReader,
    buffer: ParallelBlockBuffer,
}
/// Selected master frames held by one source dataset, in master order.
struct RawSegment {
    /// The dataset, with `frame` cleared like the cached reader's source.
    source: CombinedSource,
    /// Dataset frame numbers for the raw reader.
    local: Vec<usize>,
    /// Master frame `master_start` is dataset frame `local_start`.
    master_start: usize,
    local_start: usize,
}
impl RawSegment {
    fn master(&self, local: usize) -> usize {
        local - self.local_start + self.master_start
    }
}
/// Split ascending master frames at source-file boundaries. A multi-file
/// master changes datasets between segments; a direct file has one segment.
fn raw_segments(image: &Image, frames: &[usize]) -> Result<Vec<RawSegment>, String> {
    let mut segments = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let first = frames[i];
        let mut source = image
            .combined_source(first)?
            .ok_or("A series source changed after plan preparation.")?;
        let range = source.master_frames.clone();
        let local_start = source.frame - (first - range.start);
        let count = frames[i..].iter().take_while(|f| range.contains(f)).count();
        source.frame = 0;
        segments.push(RawSegment {
            local: frames[i..i + count]
                .iter()
                .map(|f| f - range.start + local_start)
                .collect(),
            source,
            master_start: range.start,
            local_start,
        });
        i += count;
    }
    Ok(segments)
}
#[derive(Clone)]
pub struct Prepared {
    key: Arc<Key>,
    x: Vec<f64>,
    y: Vec<f64>,
    sigma: Option<Vec<f64>>,
}
pub struct CombinedSeriesPlan {
    key: Arc<Key>,
    fixed: Arc<Fixed1dPlan>,
    gpu: Option<Arc<Gpu1dPlan>>,
    source: CombinedSource,
    options: Options,
}
pub struct ProcessedSeriesPlan {
    key: Arc<Key>,
    integration: SeriesIntegrationPlan,
    source: CombinedSource,
    options: Options,
}
enum SeriesIntegrationPlan {
    Dynamic(Arc<Dynamic1dPlan>),
    FixedCompatibility(Arc<FixedCsr1dInputPlan>),
}
enum SeriesFrameIntegrator<'a> {
    Dynamic {
        integrator: Dynamic1dWorker<'a>,
        pool: rayon::ThreadPool,
    },
    FixedCompatibility(&'a FixedCsr1dInputPlan),
}

pub struct SeriesFrameContext {
    pub processing: Option<crate::processing::SeriesProcessing>,
    pub plugins: crate::mask_plugins::Plugins,
    pub user_mask: Arc<Vec<u8>>,
    pub base_mask: Arc<Vec<u8>>,
}

struct ProcessedFrameWorker<'a> {
    integrator: SeriesFrameIntegrator<'a>,
    values: Vec<f64>,
    variance: Vec<f64>,
    plugins: crate::mask_plugins::Plugins,
}
const MAX_CACHED_PLANS: usize = 4;
const MIN_CACHED_PLANS: usize = 2;
const MAX_CACHED_PIXELS: usize = 24_000_000;

fn plan_pixels(plan: &Plan) -> usize {
    plan.key.shape[0].saturating_mul(plan.key.shape[1])
}

fn get_or_build_plan<'a>(
    plans: &'a mut Vec<Plan>,
    builds: &mut u64,
    k: Key,
) -> Result<&'a mut Plan, String> {
    if let Some(pos) = plans.iter().rposition(|p| p.key == k) {
        if pos + 1 < plans.len() {
            let plan = plans.remove(pos);
            plans.push(plan);
        }
        return Ok(plans.last_mut().expect("non-empty plan cache"));
    }
    let plan = Plan::new(k)?;
    *builds += 1;
    plans.push(plan);
    let mut total_pixels: usize = plans
        .iter()
        .fold(0usize, |acc, p| acc.saturating_add(plan_pixels(p)));
    while plans.len() > MAX_CACHED_PLANS
        || (plans.len() > MIN_CACHED_PLANS && total_pixels > MAX_CACHED_PIXELS)
    {
        let evicted = plans.remove(0);
        total_pixels = total_pixels.saturating_sub(plan_pixels(&evicted));
    }
    Ok(plans.last_mut().expect("non-empty plan cache"))
}

#[derive(Default)]
pub struct Engine {
    pattern: Vec<Plan>,
    cake: Vec<Plan>,
    raw: Option<RawSource>,
    pattern_builds: u64,
    cake_builds: u64,
    cake_integrations: u64,
    combined_decodes: u64,
    parallel_pixel_decodes: u64,
    last_pixel_decode_ms: f64,
    prepared_hits: u64,
    resident_calls: u64,
    typed_image_integrations: u64,
    pattern_only_decodes: u64,
    frame_parallel_integrations: u64,
    series_worker_starts: u64,
    series_pipeline_runs: u64,
    series_pending_peak: usize,
    processed_frame_integrations: u64,
    dynamic_series_builds: u64,
    gpu_integrations: u64,
}
fn unit(value: &str) -> RadialUnit {
    match value {
        "q_A^-1" => RadialUnit::QAngstrom,
        "q_nm^-1" => RadialUnit::QNm,
        _ => RadialUnit::TthDeg,
    }
}
fn key(shape: [usize; 2], p: &Parameters, m: &[u8], o: &Options, cake: bool) -> Key {
    Key {
        shape,
        geometry: p.clone(),
        bins: o.bins,
        angular_bins: if cake { o.cake_bins } else { 0 },
        unit: if cake || o.unit == "d_A" {
            "2th_deg".into()
        } else {
            o.unit.clone()
        },
        polarization: o.polarization,
        supersampling: o.supersampling,
        pyfai: o.pyfai,
        mask: if o.dynamic_mask { vec![] } else { m.to_vec() },
        dynamic: o.dynamic_mask,
        csc: o.csc,
        auto_layout: o.auto_layout,
        solid: o.solid_angle,
        azimuth: if cake { o.cake_azimuth } else { o.azimuth },
    }
}
impl Plan {
    fn new(key: Key) -> Result<Self, String> {
        crate::worker_pool::install(|| Self::new_in_pool(key))
    }
    fn new_in_pool(key: Key) -> Result<Self, String> {
        let [h, w] = key.shape;
        let mut engine = Integrator::new(key.geometry.native_geometry([h, w])?)
            .with_method(if key.pyfai {
                IntegrationMethod::PyfaiFull
            } else if key.supersampling > 1 {
                IntegrationMethod::Supersampled {
                    n_ss: key.supersampling,
                }
            } else {
                IntegrationMethod::PixelSplit
            })
            .with_fast_math(true)
            .with_sparse_layout(if key.csc {
                SparseLayout::Csc
            } else {
                SparseLayout::Csr
            })
            .with_mask_mode(if key.dynamic {
                MaskMode::Dynamic
            } else {
                MaskMode::Fixed
            })
            .with_radial_unit(unit(&key.unit))
            .with_polarization_factor(key.polarization);
        engine.set_mask(Mask {
            data: if key.dynamic {
                vec![0; h * w]
            } else {
                key.mask.clone()
            },
            dim1: h,
            dim2: w,
        });
        Ok(Self {
            key,
            engine,
            fixed: None,
            gpu_1d: None,
            gpu_1d_flip: None,
            gpu_2d: None,
            general_1d: None,
            dynamic_series: None,
            compatibility_1d: None,
            custom_snapshot_rejected: false,
            #[cfg(test)]
            compatibility_build_attempts: 0,
            compatibility_input: None,
            compatibility_cake: None,
            general_2d: None,
            normalization: None,
            radial: None,
            cake_azimuth: None,
        })
    }
    fn fixed(&mut self) -> Result<Arc<Fixed1dPlan>, String> {
        if self.fixed.is_none() {
            let shape = (self.key.shape[0], self.key.shape[1]);
            let fixed = if self.key.csc {
                self.engine.prepare_fixed1d(shape, self.key.bins)?
            } else {
                // Keep the resident CSR plan and the fused CSC snapshot under
                // the same immutable scientific key. Entering Batch must not
                // evict/rebuild the resident plan for every frame.
                let mut stream_key = self.key.clone();
                stream_key.csc = true;
                stream_key.auto_layout = false;
                Self::new(stream_key)?
                    .engine
                    .prepare_fixed1d(shape, self.key.bins)?
            };
            self.fixed = Some(Arc::new(if self.key.auto_layout {
                fixed.with_auto_layout()
            } else {
                fixed.with_csc_layout()
            }));
        }
        Ok(self.fixed.as_ref().unwrap().clone())
    }
    fn gpu_1d(&mut self, precision: GpuPrecision) -> Option<Arc<Gpu1dPlan>> {
        if !matches!(self.gpu_1d, Some((p, _)) if p == precision) {
            let shape = (self.key.shape[0], self.key.shape[1]);
            let built = Gpu1dPlan::prepare(
                &self.engine,
                shape,
                self.key.bins,
                InputOrder::Detector,
                precision,
            )
            .ok()
            .map(Arc::new);
            self.gpu_1d = Some((precision, built));
        }
        self.gpu_1d.as_ref().and_then(|(_, p)| p.clone())
    }
    fn mark_gpu_1d_failed(&mut self, precision: GpuPrecision) {
        self.gpu_1d = Some((precision, None));
    }
    fn gpu_1d_flip(&mut self, precision: GpuPrecision) -> Option<Arc<Gpu1dPlan>> {
        if !matches!(self.gpu_1d_flip, Some((p, _)) if p == precision) {
            let shape = (self.key.shape[0], self.key.shape[1]);
            let built = Gpu1dPlan::prepare(
                &self.engine,
                shape,
                self.key.bins,
                InputOrder::FlipVertical,
                precision,
            )
            .ok()
            .map(Arc::new);
            self.gpu_1d_flip = Some((precision, built));
        }
        self.gpu_1d_flip.as_ref().and_then(|(_, p)| p.clone())
    }
    fn cake_azimuth_edges(&mut self) -> [f64; 2] {
        *self.cake_azimuth.get_or_insert_with(|| {
            crate::sector::resolve_azimuth(self.engine.geometry(), self.key.azimuth)
        })
    }
    fn gpu_2d(&mut self, precision: GpuPrecision) -> Option<Arc<Gpu2dPlan>> {
        if !matches!(self.gpu_2d, Some((p, _)) if p == precision) {
            let shape = (self.key.shape[0], self.key.shape[1]);
            let [a0, a1] = self.cake_azimuth_edges();
            let range = Some((a0, a1));
            let built = Gpu2dPlan::prepare(
                &self.engine,
                shape,
                self.key.bins,
                self.key.angular_bins,
                range,
                InputOrder::Detector,
                precision,
            )
            .ok()
            .map(Arc::new);
            self.gpu_2d = Some((precision, built));
        }
        self.gpu_2d.as_ref().and_then(|(_, p)| p.clone())
    }
    fn mark_gpu_2d_failed(&mut self, precision: GpuPrecision) {
        self.gpu_2d = Some((precision, None));
    }
    fn default_cake_radial(&mut self, o: &Options, wavelength: f64) -> [f64; 2] {
        if self.radial.is_none() {
            let g = self.engine.geometry();
            if o.supersampling > 1 {
                let radial = RadialUnit::TthDeg.convert_from_tth(&g.calc_tth_all(), wavelength);
                let lut = dioptrin::lut::build_lut1d_ss_csr(
                    g,
                    &radial,
                    o.bins,
                    o.supersampling,
                    RadialUnit::TthDeg,
                );
                let bins = lut.bins();
                self.radial = Some([bins[0], *bins.last().unwrap()]);
            } else {
                let (rows, cols) = g.corner_grid();
                let (tth, _) = g.calc_tth_and_azimuth(&rows, &cols);
                let radial = RadialUnit::TthDeg.convert_from_tth(&tth, wavelength);
                let low = radial.iter().copied().fold(f64::INFINITY, f64::min);
                let high =
                    radial.iter().copied().fold(f64::NEG_INFINITY, f64::max) + 10.0 * f64::EPSILON;
                let half = (high - low) / (2.0 * o.bins as f64);
                self.radial = Some([low + half, high - half]);
            }
        }
        self.radial.unwrap()
    }
    fn prepare_normalization(&mut self) {
        if self.normalization.is_some() {
            return;
        }
        let g = self.engine.geometry();
        let tth = g.calc_tth_all();
        let azi = g.calc_azimuth_all();
        let pol = g.calc_polarization(self.key.polarization, &tth, &azi);
        let mut norm = if self.key.solid {
            g.calc_solid_angle()
        } else {
            vec![1.0; g.size()]
        };
        for (n, p) in norm.iter_mut().zip(pol) {
            *n *= p;
        }
        self.normalization = Some(Arc::new(norm));
    }
    fn prepare_general(&mut self, o: &Options) -> Result<(), String> {
        self.prepare_normalization();
        if self.general_1d.is_none() {
            let g = self.engine.geometry();
            let u = unit(&self.key.unit);
            self.general_1d = Some(Arc::new(if o.pyfai {
                crate::pyfai_splitting::build1d(g, u, o.bins, o.azimuth, None)?
            } else if o.azimuth.is_some() {
                crate::sector::collapse(crate::sector::build(
                    g,
                    u,
                    o.bins,
                    1,
                    o.azimuth,
                    o.supersampling,
                )?)
            } else {
                let radial = u.convert_from_tth(&g.calc_tth_all(), g.poni.wavelength);
                if o.supersampling > 1 {
                    dioptrin::lut::build_lut1d_ss_csr(g, &radial, o.bins, o.supersampling, u)
                } else {
                    dioptrin::lut::build_lut1d_ps_csr(g, &radial, o.bins, u)
                }
            }));
        }
        Ok(())
    }
    fn fixed_compatibility(
        &mut self,
        o: &Options,
        mask: &[u8],
    ) -> Result<Arc<FixedCsr1dPlan>, String> {
        self.prepare_general(o)?;
        if self.compatibility_1d.is_none() {
            #[cfg(test)]
            {
                self.compatibility_build_attempts += 1;
            }
            self.compatibility_1d = Some(Arc::new(FixedCsr1dPlan::new(
                self.general_1d.as_ref().unwrap().as_ref().clone(),
                self.normalization.as_ref().unwrap().as_ref().clone(),
                Some(mask.to_vec()),
            )?));
        }
        Ok(self.compatibility_1d.as_ref().unwrap().clone())
    }
    fn fixed_compatibility_input(
        &mut self,
        o: &Options,
        mask: &[u8],
    ) -> Result<Arc<FixedCsr1dInputPlan>, String> {
        if self.compatibility_input.is_none() {
            self.compatibility_input = Some(Arc::new(FixedCsr1dInputPlan::new(
                self.fixed_compatibility(o, mask)?,
                (self.key.shape[0], self.key.shape[1]),
                InputOrder::FlipVertical,
            )?));
        }
        Ok(self.compatibility_input.as_ref().unwrap().clone())
    }
    fn general_pattern(
        &mut self,
        data: &[f64],
        supplied_variance: Option<&[f64]>,
        mask: &[u8],
        o: &Options,
    ) -> Result<dioptrin::lut::AzimuthalIntegrationResult, String> {
        self.prepare_general(o)?;
        // Reuse the strict CSR snapshot for any fixed-mask custom grid. It owns
        // the existing weights/order and caches the same normalization sums.
        // Supplied variances, spread and changing masks retain their kernels.
        if !o.dynamic_mask
            && !o.spread
            && supplied_variance.is_none()
            && !self.custom_snapshot_rejected
        {
            match self.fixed_compatibility(o, mask) {
                Ok(plan) => {
                    let result = plan.integrate_frame(data, o.errors)?;
                    return Ok(dioptrin::lut::AzimuthalIntegrationResult {
                        radial: result.radial,
                        intensity: result.intensity,
                        errors: result.errors,
                        azimuthal_std: vec![],
                    });
                }
                Err(error) if o.pyfai => return Err(error),
                // The strict constructor has stronger normalization/grid
                // preconditions than the old custom-grid kernels. Keep their
                // previous results when a snapshot cannot represent the input.
                Err(_) => self.custom_snapshot_rejected = true,
            }
        }
        let lut = self.general_1d.as_ref().unwrap();
        let norm = self.normalization.as_ref().unwrap();
        let variance = (o.errors && supplied_variance.is_none())
            .then(|| data.iter().map(|&v| v.max(0.0)).collect::<Vec<_>>());
        let variance = supplied_variance.or(variance.as_deref());
        if o.spread {
            Ok(dioptrin::lut::integrate1d_with_azimuthal_std(
                data,
                lut,
                Some(mask),
                norm,
                variance,
            ))
        } else {
            let (x, y, e) = if let Some(v) = variance {
                let (x, y, e) =
                    dioptrin::lut::integrate1d_with_errors(data, v, lut, Some(mask), norm);
                (x, y, Some(e))
            } else {
                let (x, y) = dioptrin::lut::integrate1d(data, lut, Some(mask), norm);
                (x, y, None)
            };
            Ok(dioptrin::lut::AzimuthalIntegrationResult {
                radial: x,
                intensity: y,
                errors: e,
                azimuthal_std: vec![],
            })
        }
    }
}
pub(crate) fn lut_bytes(lut: &dioptrin::lut::Lut1d) -> usize {
    (lut.row_ptr.capacity() + lut.col_idx.capacity()) * size_of::<usize>()
        + lut
            .values
            .as_ref()
            .map_or(0, |v| v.capacity() * size_of::<f64>())
}

impl Engine {
    // Only storage exposed by the engine can be counted. GPU allocations
    // and Dioptrin's private native plans are deliberately excluded.
    pub(crate) fn plan_array_bytes(&self) -> usize {
        self.pattern
            .iter()
            .chain(&self.cake)
            .map(|p| {
                p.key.mask.capacity()
                    + p.normalization
                        .as_ref()
                        .map_or(0, |v| v.capacity() * size_of::<f64>())
                    + p.general_1d.as_deref().map_or(0, lut_bytes)
            })
            .sum()
    }

    /// One interactive frame loader for file opens, frame arrows, Batch and Map
    /// selections. Keep admission, parallel pixels and the ordinary reader in
    /// the same order so new input optimizations reach every view.
    pub(crate) fn load_frame(
        &mut self,
        image: &mut Image,
        index: usize,
        integration: Option<(&Parameters, &[u8], &Options)>,
        control: &Control,
    ) -> Result<Option<Prepared>, String> {
        let prepared = if let Some((geometry, mask, options)) = integration {
            self.load_combined(image, index, geometry, mask, options, control)?
        } else {
            None
        };
        if prepared.is_none() && !self.load_pixels(image, index, control)? {
            image.read(index)?;
        }
        Ok(prepared)
    }

    pub fn diagnostics(&self) -> Value {
        json!({"patternPlanBuilds":self.pattern_builds,"cakePlanBuilds":self.cake_builds,"cakeIntegrations":self.cake_integrations,"combinedDecodes":self.combined_decodes,"preparedHits":self.prepared_hits,"residentIntegrations":self.resident_calls,"typedImageIntegrations":self.typed_image_integrations,"patternOnlyDecodes":self.pattern_only_decodes,"parallelPixelDecodes":self.parallel_pixel_decodes,"lastPixelDecodeMs":self.last_pixel_decode_ms,
            "frameParallelIntegrations":self.frame_parallel_integrations,"seriesWorkerStarts":self.series_worker_starts,"seriesPipelineRuns":self.series_pipeline_runs,"seriesPendingPeak":self.series_pending_peak,
            "processedFrameIntegrations":self.processed_frame_integrations,"dynamicSeriesPlanBuilds":self.dynamic_series_builds,"gpuIntegrations":self.gpu_integrations})
    }
    fn pattern_plan(&mut self, k: Key) -> Result<&mut Plan, String> {
        get_or_build_plan(&mut self.pattern, &mut self.pattern_builds, k)
    }
    /// Interactive compatibility integration reads the original integer image,
    /// scheduling independent bins in parallel without changing any row's math.
    /// The caller admits only uncorrected scientific pixels. Transformed,
    /// derived, dynamic-mask and spread inputs retain resident integration.
    pub fn prepare_compatibility_image(
        &mut self,
        image: &Image,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        control: &Control,
    ) -> Result<Option<Prepared>, String> {
        crate::worker_pool::install(|| {
            self.prepare_compatibility_image_in_pool(image, p, mask, options, control)
        })
    }
    fn prepare_compatibility_image_in_pool(
        &mut self,
        image: &Image,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        control: &Control,
    ) -> Result<Option<Prepared>, String> {
        if !options.pyfai
            || options.dynamic_mask
            || options.spread
            || image.derived
            || !image.transformations.is_empty()
            || !matches!(
                image.original_pixels(),
                PixelBuffer::U16(_) | PixelBuffer::U32(_)
            )
        {
            return Ok(None);
        }
        control.check()?;
        let mut trace =
            crate::frame_trace::FrameTrace::new("pyfai-typed-image", image.frame as u64);
        let k = key(image.shape, p, mask, options, false);
        let plan = self
            .pattern_plan(k.clone())?
            .fixed_compatibility_input(options, mask)?;
        trace.mark("prepare plan");
        let result = match image.original_pixels() {
            PixelBuffer::U16(v) => plan.integrate_u16_parallel(v, options.errors),
            PixelBuffer::U32(v) => plan.integrate_u32_parallel(v, options.errors),
            _ => unreachable!(),
        }?;
        trace.mark("strict typed CSR");
        image.check_sources()?;
        control.check()?;
        self.typed_image_integrations += 1;
        Ok(Some(Prepared {
            key: Arc::new(k),
            x: result.radial,
            y: result.intensity,
            sigma: result.errors,
        }))
    }
    /// Admission is metadata-only. Unsupported layouts decode through ordinary
    /// native input once; admitted-source failures never become silent fallbacks.
    pub fn load_combined(
        &mut self,
        image: &mut Image,
        index: usize,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        c: &Control,
    ) -> Result<Option<Prepared>, String> {
        let Some(plan) = self.prepare_combined_series(image, index, p, mask, options, c)? else {
            return Ok(None);
        };
        self.decode_combined(image, index, &plan, c, true).map(Some)
    }

    pub fn combined_series_pattern(
        &mut self,
        image: &mut Image,
        index: usize,
        plan: &CombinedSeriesPlan,
        c: &Control,
    ) -> Result<Value, String> {
        let prepared = self.decode_combined(image, index, plan, c, false)?;
        self.prepared_hits += 1;
        self.pattern_only_decodes += 1;
        Self::finish_pattern(
            prepared.x,
            prepared.y,
            prepared.sigma,
            None,
            &plan.key.geometry,
            &plan.options,
        )
        .map(|(pattern, _)| pattern)
    }

    pub fn prepare_processed_series(
        &mut self,
        image: &Image,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        corrected: bool,
    ) -> Result<Option<ProcessedSeriesPlan>, String> {
        crate::worker_pool::install(|| {
            self.prepare_processed_series_in_pool(image, p, mask, options, corrected)
        })
    }
    #[allow(clippy::too_many_arguments)]
    fn prepare_processed_series_in_pool(
        &mut self,
        image: &Image,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        corrected: bool,
    ) -> Result<Option<ProcessedSeriesPlan>, String> {
        let Some(mut source) = image.combined_source(0)? else {
            return Ok(None);
        };
        if source.shape.contains(&0)
            || source.shape[0]
                .checked_mul(source.shape[1])
                .is_none_or(|n| n > 64 * 1024 * 1024)
        {
            return Err("Series detector plane exceeds the native pixel bound.".into());
        }
        source.frame = 0;
        if !self.ensure_raw(&source) {
            image.check_sources()?;
            return Ok(None);
        }
        let k = key(image.shape, p, mask, options, false);
        let plan = self.pattern_plan(k.clone())?;
        let fixed_compatibility =
            options.pyfai && !corrected && !options.dynamic_mask && !options.spread;
        let built = !fixed_compatibility && plan.dynamic_series.is_none();
        if built {
            let shape = (image.shape[0], image.shape[1]);
            let dynamic = if !options.pyfai && options.solid_angle && options.azimuth.is_none() {
                // The native dynamic type owns geometry-only CSC weights.
                // Resident layout preferences do not change frame-worker layout.
                let mut dynamic_key = k.clone();
                dynamic_key.dynamic = true;
                dynamic_key.csc = true;
                dynamic_key.auto_layout = false;
                Plan::new(dynamic_key)?
                    .engine
                    .prepare_dynamic1d(shape, options.bins)?
            } else {
                // Preserve the existing custom sector/compatibility grid, but
                // still execute it through the same native dynamic-plan type.
                plan.prepare_general(options)?;
                Dynamic1dPlan::new(
                    shape,
                    plan.general_1d.as_ref().unwrap().as_ref().clone(),
                    plan.normalization.as_ref().unwrap().clone(),
                )?
            };
            plan.dynamic_series = Some(Arc::new(dynamic));
        }
        let result = ProcessedSeriesPlan {
            key: Arc::new(k),
            integration: if fixed_compatibility {
                SeriesIntegrationPlan::FixedCompatibility(
                    plan.fixed_compatibility_input(options, mask)?,
                )
            } else {
                SeriesIntegrationPlan::Dynamic(plan.dynamic_series.as_ref().unwrap().clone())
            },
            source,
            options: options.clone(),
        };
        self.dynamic_series_builds += u64::from(built);
        Ok(Some(result))
    }

    pub fn parallel_processed_series(
        &mut self,
        image: &Image,
        frames: &[usize],
        plan: &ProcessedSeriesPlan,
        context: &SeriesFrameContext,
        control: &Control,
        mut consume: impl FnMut(usize, Value) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.raw.is_none() {
            return Err("Missing prepared series reader.".into());
        }
        let pixels = image.shape[0] * image.shape[1];
        let supplied_variance =
            plan.options.errors && matches!(plan.integration, SeriesIntegrationPlan::Dynamic(_));
        let extra = pixels
            .saturating_mul(if supplied_variance { 16 } else { 8 })
            .saturating_add(context.plugins.series_scratch_bytes(image.shape));
        let create = || {
            Ok(ProcessedFrameWorker {
                integrator: match &plan.integration {
                    SeriesIntegrationPlan::Dynamic(p) => SeriesFrameIntegrator::Dynamic {
                        integrator: p.worker(plan.options.errors),
                        pool: rayon::ThreadPoolBuilder::new()
                            .num_threads(1)
                            .build()
                            .map_err(|e| e.to_string())?,
                    },
                    SeriesIntegrationPlan::FixedCompatibility(p) => {
                        SeriesFrameIntegrator::FixedCompatibility(p)
                    }
                },
                values: Vec::new(),
                variance: Vec::new(),
                plugins: context.plugins.clone(),
            })
        };
        // `frame` is the master frame: dynamic-mask plugins see Map numbering.
        let process = |worker: &mut ProcessedFrameWorker,
                       samples: &PixelBuffer,
                       frame: usize,
                       child: &Control| {
            let (radial, intensity, errors, spread) = match &mut worker.integrator {
                SeriesFrameIntegrator::FixedCompatibility(integrator) => {
                    child.check()?;
                    let result = match samples {
                        PixelBuffer::U16(v) => integrator.integrate_u16(v, plan.options.errors),
                        PixelBuffer::U32(v) => integrator.integrate_u32(v, plan.options.errors),
                        _ => return Err("Unexpected series sample type.".into()),
                    }?;
                    (result.radial, result.intensity, result.errors, None)
                }
                SeriesFrameIntegrator::Dynamic { integrator, pool } => {
                    worker.values.clear();
                    let width = image.shape[1];
                    match samples {
                        PixelBuffer::U16(v) => worker.values.extend(
                            v.chunks_exact(width)
                                .rev()
                                .flat_map(|r| r.iter().map(|&v| f64::from(v))),
                        ),
                        PixelBuffer::U32(v) => worker.values.extend(
                            v.chunks_exact(width)
                                .rev()
                                .flat_map(|r| r.iter().map(|&v| f64::from(v))),
                        ),
                        _ => return Err("Unexpected series sample type.".into()),
                    }
                    if let Some(processing) = &context.processing {
                        processing.apply(
                            &mut worker.values,
                            plan.options.errors.then_some(&mut worker.variance),
                            child,
                        )?;
                    } else if supplied_variance {
                        worker.variance.clear();
                        worker
                            .variance
                            .extend(worker.values.iter().map(|v| v.max(0.)));
                    }
                    let mask = if plan.options.dynamic_mask {
                        let mut mask = worker.plugins.refresh(
                            &worker.values,
                            image.shape,
                            frame as u64,
                            Some(&plan.key.geometry),
                            &context.user_mask,
                            child,
                        )?;
                        for (value, base) in mask.iter_mut().zip(context.base_mask.iter()) {
                            *value |= base;
                        }
                        std::borrow::Cow::Owned(mask)
                    } else {
                        std::borrow::Cow::Borrowed(context.base_mask.as_slice())
                    };
                    child.check()?;

                    let result = pool.install(|| {
                        integrator.integrate(
                            &worker.values,
                            Some(&mask),
                            plan.options.errors.then_some(worker.variance.as_slice()),
                            plan.options.spread,
                        )
                    })?;
                    (
                        result.radial,
                        result.intensity,
                        result.errors,
                        result.azimuthal_std,
                    )
                }
            };
            Self::finish_pattern(
                radial,
                intensity,
                errors,
                spread,
                &plan.key.geometry,
                &plan.options,
            )
            .map(|r| r.0)
        };
        for segment in raw_segments(image, frames)? {
            self.open_segment(image, &plan.source, &segment)?;
            let raw = self.raw.as_ref().unwrap();
            let stats = series_pipeline::execute(
                &raw.reader,
                &segment.local,
                control,
                extra,
                create,
                |worker, samples, frame, child| {
                    process(worker, samples, segment.master(frame), child)
                },
                |frame, pattern| consume(segment.master(frame), pattern),
            )?;
            image.check_sources()?;
            control.check()?;
            self.frame_parallel_integrations += stats.frames as u64;
            self.processed_frame_integrations += stats.frames as u64;
            self.series_worker_starts += stats.workers as u64;
            self.series_pipeline_runs += 1;
            self.series_pending_peak = self.series_pending_peak.max(stats.pending_peak);
        }
        Ok(())
    }

    /// Share the frozen plan/reader; only the caller collects ordered curves.
    /// Worker threads own scratch, never the mutable session or display state.
    pub fn parallel_series_patterns(
        &mut self,
        image: &Image,
        frames: &[usize],
        plan: &CombinedSeriesPlan,
        control: &Control,
        mut consume: impl FnMut(usize, Value) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.raw.is_none() {
            return Err("Missing prepared series reader.".into());
        }
        for segment in raw_segments(image, frames)? {
            self.open_segment(image, &plan.source, &segment)?;
            let raw = self.raw.as_ref().unwrap();
            let mut deliver = |frame: usize, result: dioptrin::integration::Fixed1dResult| {
                let (pattern, _) = Self::finish_pattern(
                    result.radial,
                    result.intensity,
                    result.errors,
                    None,
                    &plan.key.geometry,
                    &plan.options,
                )?;
                consume(segment.master(frame), pattern)
            };
            let (stats, gpu_frames) = if let Some(gpu) = &plan.gpu {
                match series_pipeline::run_gpu(
                    &raw.reader,
                    gpu,
                    plan.options.errors,
                    &segment.local,
                    control,
                    &mut deliver,
                ) {
                    Ok(stats) => {
                        let count = stats.frames;
                        (stats, count)
                    }
                    Err(series_pipeline::GpuRunError::Fatal(err)) => return Err(err),
                    Err(series_pipeline::GpuRunError::Gpu { consumed }) => {
                        // Only continue on CPU for frames not yet delivered to the consumer.
                        let remaining = &segment.local[consumed..];
                        let cpu_stats = series_pipeline::run(
                            &raw.reader,
                            &plan.fixed,
                            plan.options.errors,
                            remaining,
                            control,
                            &mut deliver,
                        )?;
                        let combined = series_pipeline::Stats {
                            workers: cpu_stats.workers,
                            frames: consumed + cpu_stats.frames,
                            pending_peak: cpu_stats.pending_peak,
                        };
                        (combined, consumed)
                    }
                }
            } else {
                (
                    series_pipeline::run(
                        &raw.reader,
                        &plan.fixed,
                        plan.options.errors,
                        &segment.local,
                        control,
                        &mut deliver,
                    )?,
                    0,
                )
            };
            image.check_sources()?;
            control.check()?;
            self.gpu_integrations += gpu_frames as u64;
            self.frame_parallel_integrations += stats.frames as u64;
            self.combined_decodes += stats.frames as u64;
            self.pattern_only_decodes += stats.frames as u64;
            self.prepared_hits += stats.frames as u64;
            self.series_worker_starts += stats.workers as u64;
            self.series_pipeline_runs += 1;
            self.series_pending_peak = self.series_pending_peak.max(stats.pending_peak);
        }
        Ok(())
    }

    /// Keep the cached raw reader when it already reads `source` (frame 0);
    /// otherwise replace it. A multi-file master moves it between its files.
    /// Returns false when the dataset cannot be opened as raw chunks.
    fn ensure_raw(&mut self, source: &CombinedSource) -> bool {
        if self
            .raw
            .as_ref()
            .is_some_and(|raw| raw.source.same_dataset(source))
        {
            return true;
        }
        let Ok(reader) = RawReader::open_snapshot(&source.path, &source.dataset, Limits::default())
        else {
            return false;
        };
        self.raw = Some(RawSource {
            source: source.clone(),
            reader,
            buffer: ParallelBlockBuffer::default(),
        });
        true
    }
    /// The series plan was frozen for `planned`; a segment may move to another
    /// file of the same master, but never to a changed copy of the planned file.
    fn open_segment(
        &mut self,
        image: &Image,
        planned: &CombinedSource,
        segment: &RawSegment,
    ) -> Result<(), String> {
        if segment.source.shape != planned.shape || segment.source.changed_from(planned) {
            return Err("A series source changed after plan preparation.".into());
        }
        if !self.ensure_raw(&segment.source) {
            image.check_sources()?;
            return Err(format!(
                "Could not open {} as a raw series source.",
                segment.source.path.display()
            ));
        }
        Ok(())
    }

    /// Parallel input is independent of calibration and integration. Stored Map
    /// patterns, corrections and uncalibrated image browsing use this too.
    pub fn load_pixels(
        &mut self,
        image: &mut Image,
        index: usize,
        c: &Control,
    ) -> Result<bool, String> {
        let started = std::time::Instant::now();
        let Some(mut source) = image.combined_source(index)? else {
            return Ok(false);
        };
        let frame = source.frame;
        source.frame = 0;
        if !self.ensure_raw(&source) {
            image.check_sources()?;
            return Ok(false);
        }
        let raw = self.raw.as_mut().unwrap();
        let kind = raw.reader.pixel_type();
        let allocate = |n| match kind {
            PixelType::U16 => PixelBuffer::U16(Vec::with_capacity(n)),
            PixelType::U32 => PixelBuffer::U32(Vec::with_capacity(n)),
            _ => unreachable!(),
        };
        let workers = crate::worker_pool::threads();
        let parts = raw
            .reader
            .fold_frame_blocks(
                frame,
                &mut raw.buffer,
                PipelineOptions {
                    workers,
                    memory_bytes: 256 * 1024 * 1024,
                },
                |_, range| {
                    c.check().map_err(dioptrin_io::hdf5::Error::from)?;
                    Ok(allocate(range.len()))
                },
                |out, _, block| {
                    c.check().map_err(dioptrin_io::hdf5::Error::from)?;
                    match (out, block) {
                        (PixelBuffer::U16(out), PixelBlock::U16(v)) => out.extend_from_slice(v),
                        (PixelBuffer::U32(out), PixelBlock::U32(v)) => out.extend_from_slice(v),
                        _ => unreachable!(),
                    }
                    Ok(())
                },
            )
            .map_err(|e| e.to_string())?;
        let mut pixels = allocate(source.shape[0] * source.shape[1]);
        for part in parts {
            match (&mut pixels, part) {
                (PixelBuffer::U16(out), PixelBuffer::U16(v)) => out.extend(v),
                (PixelBuffer::U32(out), PixelBuffer::U32(v)) => out.extend(v),
                _ => unreachable!(),
            }
        }
        image.check_sources()?;
        c.check()?;
        image.publish_combined(index, source.shape, pixels)?;
        image.parallel_pixels = true;
        self.parallel_pixel_decodes += 1;
        self.last_pixel_decode_ms = started.elapsed().as_secs_f64() * 1000.;
        Ok(true)
    }

    pub fn prepare_combined_series(
        &mut self,
        image: &mut Image,
        index: usize,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        c: &Control,
    ) -> Result<Option<CombinedSeriesPlan>, String> {
        crate::worker_pool::install(|| {
            self.prepare_combined_series_in_pool(image, index, p, mask, options, c)
        })
    }
    #[allow(clippy::too_many_arguments)]
    fn prepare_combined_series_in_pool(
        &mut self,
        image: &mut Image,
        index: usize,
        p: &Parameters,
        mask: &[u8],
        options: &Options,
        c: &Control,
    ) -> Result<Option<CombinedSeriesPlan>, String> {
        if std::env::var("DIOPTAS_COMBINED_HDF5").as_deref() == Ok("0") {
            return Ok(None);
        }
        let mut o = options.clone();
        if o.pyfai || o.dynamic_mask || !o.solid_angle || o.azimuth.is_some() || o.spread {
            return Ok(None);
        }
        let Some(mut source) = image.combined_source(index)? else {
            return Ok(None);
        };
        if source.shape.contains(&0)
            || source.shape[0]
                .checked_mul(source.shape[1])
                .is_none_or(|n| n > 64 * 1024 * 1024)
        {
            return Err(
                "Detector plane exceeds the native session's 64-million-pixel bound.".into(),
            );
        }
        if o.automatic_bins {
            o.bins = p.automatic_bins(source.shape);
        }
        if !mask.is_empty() && mask.len() != source.shape[0] * source.shape[1] {
            return Ok(None);
        }
        c.check()?;
        source.frame = 0;
        if !self.ensure_raw(&source) {
            image.check_sources()?;
            return Ok(None);
        }
        let m = if mask.is_empty() {
            vec![0; source.shape[0] * source.shape[1]]
        } else {
            mask.to_vec()
        };
        let k = key(source.shape, p, &m, &o, false);
        let pixels = source.shape[0] * source.shape[1];
        let plan_entry = self.pattern_plan(k.clone())?;
        let fixed = plan_entry.fixed()?;
        let gpu = if gpu::should_use_gpu(o.compute_backend, pixels) {
            plan_entry.gpu_1d_flip(o.gpu_precision)
        } else {
            None
        };
        Ok(Some(CombinedSeriesPlan {
            key: Arc::new(k),
            fixed,
            gpu,
            source,
            options: o,
        }))
    }

    fn decode_combined(
        &mut self,
        image: &mut Image,
        index: usize,
        context: &CombinedSeriesPlan,
        c: &Control,
        retain_pixels: bool,
    ) -> Result<Prepared, String> {
        let mut source = image
            .combined_source(index)?
            .ok_or("Admitted combined source disappeared.")?;
        let frame = source.frame;
        source.frame = 0;
        // The fixed plan depends on geometry and shape only, so a frame in
        // another file of the same master just moves the raw reader there.
        if source.shape != context.source.shape || source.changed_from(&context.source) {
            return Err("A combined source changed after plan preparation.".into());
        }
        if !self.ensure_raw(&source) {
            image.check_sources()?;
            return Err(format!(
                "Could not open {} as a raw series source.",
                source.path.display()
            ));
        }
        let o = &context.options;
        let plan = &context.fixed;
        let raw = self.raw.as_mut().unwrap();
        let kind = raw.reader.pixel_type();
        let workers = crate::worker_pool::threads();
        let states = raw
            .reader
            .fold_frame_blocks(
                frame,
                &mut raw.buffer,
                PipelineOptions {
                    workers,
                    memory_bytes: 256 * 1024 * 1024,
                },
                |_, range| {
                    c.check().map_err(dioptrin_io::hdf5::Error::from)?;
                    let mut worker = plan.worker(o.errors, InputOrder::FlipVertical);
                    worker
                        .begin_range(range.clone())
                        .map_err(dioptrin_io::hdf5::Error::from)?;
                    let pixels = retain_pixels.then(|| match kind {
                        PixelType::U16 => PixelBuffer::U16(Vec::with_capacity(range.len())),
                        PixelType::U32 => PixelBuffer::U32(Vec::with_capacity(range.len())),
                        _ => unreachable!(),
                    });
                    Ok((worker, pixels))
                },
                |(worker, pixels), offset, block| {
                    c.check().map_err(dioptrin_io::hdf5::Error::from)?;
                    match (pixels, block) {
                        (Some(PixelBuffer::U16(out)), PixelBlock::U16(v)) => {
                            out.extend_from_slice(v);
                            worker.push_u16_block(offset, v)
                        }
                        (Some(PixelBuffer::U32(out)), PixelBlock::U32(v)) => {
                            out.extend_from_slice(v);
                            worker.push_u32_block(offset, v)
                        }
                        (None, PixelBlock::U16(v)) => worker.push_u16_block(offset, v),
                        (None, PixelBlock::U32(v)) => worker.push_u32_block(offset, v),
                        _ => unreachable!(),
                    }
                    .map_err(Into::into)
                },
            )
            .map_err(|e| e.to_string())?;
        let mut pixels = retain_pixels.then(|| match kind {
            PixelType::U16 => {
                PixelBuffer::U16(Vec::with_capacity(source.shape[0] * source.shape[1]))
            }
            PixelType::U32 => {
                PixelBuffer::U32(Vec::with_capacity(source.shape[0] * source.shape[1]))
            }
            _ => unreachable!(),
        });
        let mut partials = Vec::with_capacity(states.len());
        for (worker, part) in states {
            match (&mut pixels, part) {
                (Some(PixelBuffer::U16(out)), Some(PixelBuffer::U16(v))) => out.extend(v),
                (Some(PixelBuffer::U32(out)), Some(PixelBuffer::U32(v))) => out.extend(v),
                (None, None) => {}
                _ => unreachable!(),
            };
            partials.push(worker);
        }
        let result = plan.finish_ranges(&mut partials)?;
        image.check_sources()?;
        c.check()?;
        if let Some(pixels) = pixels {
            image.publish_combined(index, source.shape, pixels)?;
        }
        self.combined_decodes += 1;
        Ok(Prepared {
            key: context.key.clone(),
            x: result.radial,
            y: result.intensity,
            sigma: result.errors,
        })
    }
    #[allow(clippy::too_many_arguments)]
    pub fn integrate_pattern_with_variance(
        &mut self,
        data: &[f64],
        variance: Option<&[f64]>,
        shape: [usize; 2],
        p: &Parameters,
        mask: &[u8],
        o: &Options,
        prepared: Option<Prepared>,
    ) -> Result<(Value, Option<Vec<f64>>), String> {
        crate::worker_pool::install(|| {
            self.integrate_pattern_with_variance_in_pool(
                data, variance, shape, p, mask, o, prepared,
            )
        })
    }
    #[allow(clippy::too_many_arguments)]
    fn integrate_pattern_with_variance_in_pool(
        &mut self,
        data: &[f64],
        variance: Option<&[f64]>,
        shape: [usize; 2],
        p: &Parameters,
        mask: &[u8],
        o: &Options,
        prepared: Option<Prepared>,
    ) -> Result<(Value, Option<Vec<f64>>), String> {
        let k = key(shape, p, mask, o, false);
        let prepared = prepared
            .filter(|_| variance.is_none())
            .filter(|r| *r.key == k && (!o.errors || r.sigma.is_some()) && !o.spread);
        let (x, y, sigma, spread) = if let Some(r) = prepared {
            self.prepared_hits += 1;
            (r.x, r.y, r.sigma, None)
        } else {
            self.resident_calls += 1;
            let plan = self.pattern_plan(k)?;
            if o.dynamic_mask && plan.engine.mask().is_none_or(|m| m.data != mask) {
                plan.engine.set_mask(Mask {
                    data: mask.to_vec(),
                    dim1: shape[0],
                    dim2: shape[1],
                });
            }
            if o.pyfai || !o.solid_angle || o.azimuth.is_some() || (o.errors && variance.is_some())
            {
                let r = plan.general_pattern(data, variance, mask, o)?;
                (
                    r.radial,
                    r.intensity,
                    r.errors,
                    o.spread.then_some(r.azimuthal_std),
                )
            } else if o.spread {
                let r = plan.engine.integrate1d_with_azimuthal_std_from_slice(
                    data, shape[0], shape[1], o.bins, o.errors,
                );
                (r.radial, r.intensity, r.errors, Some(r.azimuthal_std))
            } else {
                let gpu_result = if !o.dynamic_mask
                    && gpu::should_use_gpu(o.compute_backend, shape[0] * shape[1])
                {
                    if let Some(gpu) = plan.gpu_1d(o.gpu_precision) {
                        match gpu.integrate_f64(data, o.errors) {
                            Ok(r) => Some(r),
                            Err(_) => {
                                plan.mark_gpu_1d_failed(o.gpu_precision);
                                None
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(r) = gpu_result {
                    self.gpu_integrations += 1;
                    (r.radial, r.intensity, r.errors, None)
                } else if !o.dynamic_mask && o.csc {
                    let r = plan.fixed()?.integrate_frame(data, o.errors)?;
                    (r.radial, r.intensity, r.errors, None)
                } else if o.errors {
                    let (x, y, e) = plan
                        .engine
                        .integrate1d_with_errors_from_slice(data, shape[0], shape[1], o.bins);
                    (x, y, Some(e), None)
                } else {
                    let (x, y) = plan
                        .engine
                        .integrate1d_from_slice(data, shape[0], shape[1], o.bins);
                    (x, y, None, None)
                }
            }
        };
        Self::finish_pattern(x, y, sigma, spread, p, o)
    }

    fn finish_pattern(
        mut x: Vec<f64>,
        mut y: Vec<f64>,
        mut sigma: Option<Vec<f64>>,
        mut spread: Option<Vec<f64>>,
        p: &Parameters,
        o: &Options,
    ) -> Result<(Value, Option<Vec<f64>>), String> {
        if o.unit == "d_A" {
            for v in &mut x {
                *v = p.wavelength * 1e10 / (2.0 * (v.to_radians() / 2.0).sin());
            }
        }
        if o.trim {
            trim_zero_edges(&mut x, &mut y, sigma.as_mut(), spread.as_mut());
        }
        Ok((
            json!({"x":x,"y":y,"unit":o.unit,"azimuthalStd":spread,"sigma":sigma}),
            sigma,
        ))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn integrate_with_variance(
        &mut self,
        data: &[f64],
        variance: Option<&[f64]>,
        shape: [usize; 2],
        p: &Parameters,
        mask: &[u8],
        o: &Options,
        prepared: Option<Prepared>,
    ) -> Result<Products, String> {
        let (pattern, sigma) =
            self.integrate_pattern_with_variance(data, variance, shape, p, mask, o, prepared)?;
        let (cake, cake_values) = self.integrate_cake(data, shape, p, mask, o)?;
        Ok(Products {
            pattern,
            cake,
            cake_values,
            sigma,
        })
    }
    /// Both full integration and lazy display/export use this same cake kernel.
    pub fn integrate_cake(
        &mut self,
        data: &[f64],
        shape: [usize; 2],
        p: &Parameters,
        mask: &[u8],
        o: &Options,
    ) -> Result<(Raster, Vec<f64>), String> {
        crate::worker_pool::install(|| self.integrate_cake_in_pool(data, shape, p, mask, o))
    }
    #[allow(clippy::too_many_arguments)]
    fn integrate_cake_in_pool(
        &mut self,
        data: &[f64],
        shape: [usize; 2],
        p: &Parameters,
        mask: &[u8],
        o: &Options,
    ) -> Result<(Raster, Vec<f64>), String> {
        self.cake_integrations += 1;
        let ck = key(shape, p, mask, o, true);
        let plan = get_or_build_plan(&mut self.cake, &mut self.cake_builds, ck)?;
        if o.dynamic_mask && plan.engine.mask().is_none_or(|m| m.data != mask) {
            plan.engine.set_mask(Mask {
                data: mask.to_vec(),
                dim1: shape[0],
                dim2: shape[1],
            });
        }
        let (pixels, radial_range, azimuth_range) = if o.pyfai {
            if plan.compatibility_cake.is_none() {
                let grid = crate::pyfai_splitting::grid2d(
                    plan.engine.geometry(),
                    RadialUnit::TthDeg,
                    o.bins,
                    o.cake_bins,
                    o.cake_azimuth,
                    None,
                )?;
                let radial = grid.radial_centers();
                let angles = grid.azimuthal_centers();
                let fixed = if !o.dynamic_mask && o.solid_angle {
                    Some(
                        plan.engine
                            .prepare_fixed2d_on_grid((shape[0], shape[1]), &grid)?,
                    )
                } else {
                    None
                };
                plan.compatibility_cake = Some(CompatibilityCake {
                    grid,
                    fixed,
                    radial: [radial[0], *radial.last().unwrap()],
                    azimuth: [angles[0].to_degrees(), angles.last().unwrap().to_degrees()],
                });
            }
            if !o.solid_angle {
                plan.prepare_normalization();
            }
            let compatibility = plan.compatibility_cake.as_ref().unwrap();
            let pixels = if let Some(fixed) = &compatibility.fixed {
                fixed.integrate_frame(data, false)?.0
            } else {
                let mut raw = plan.engine.integrate2d_raw_on_grid_from_slice(
                    data,
                    shape[0],
                    shape[1],
                    &compatibility.grid,
                    false,
                )?;
                if !o.solid_angle {
                    raw.sum_norm = plan
                        .engine
                        .integrate2d_raw_on_grid_from_slice(
                            plan.normalization.as_ref().unwrap(),
                            shape[0],
                            shape[1],
                            &compatibility.grid,
                            false,
                        )?
                        .sum_signal;
                }
                raw.sum_signal
                    .iter()
                    .zip(raw.sum_norm)
                    .map(|(s, n)| if n == 0.0 { 0.0 } else { s / n })
                    .collect()
            };
            (pixels, compatibility.radial, compatibility.azimuth)
        } else if !o.solid_angle || o.cake_azimuth.is_some() {
            plan.prepare_normalization();
            if plan.general_2d.is_none() {
                plan.general_2d = Some(crate::sector::build(
                    plan.engine.geometry(),
                    RadialUnit::TthDeg,
                    o.bins,
                    o.cake_bins,
                    o.cake_azimuth,
                    o.supersampling,
                )?);
            }
            let grid = plan.general_2d.as_ref().unwrap();
            (
                dioptrin::lut::integrate2d(
                    data,
                    &grid.lut,
                    Some(mask),
                    plan.normalization.as_ref().unwrap(),
                ),
                grid.radial,
                grid.azimuth,
            )
        } else {
            let gpu_cake =
                if !o.dynamic_mask && gpu::should_use_gpu(o.compute_backend, shape[0] * shape[1]) {
                    if let Some(gpu) = plan.gpu_2d(o.gpu_precision) {
                        match gpu.integrate_f64(data) {
                            Ok(pixels) => {
                                Some((pixels, gpu.radial_bounds(), gpu.azimuthal_bounds_deg()))
                            }
                            Err(_) => {
                                plan.mark_gpu_2d_failed(o.gpu_precision);
                                None
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
            if let Some((pixels, gpu_rad, gpu_az)) = gpu_cake {
                self.gpu_integrations += 1;
                let radial = gpu_rad.unwrap_or_else(|| plan.default_cake_radial(o, p.wavelength));
                let azimuth = gpu_az.unwrap_or_else(|| {
                    let [a0, a1] = plan.cake_azimuth_edges();
                    let step = (a1 - a0) / o.cake_bins as f64;
                    [
                        (a0 + 0.5 * step).to_degrees(),
                        (a1 - 0.5 * step).to_degrees(),
                    ]
                });
                (pixels, radial, azimuth)
            } else {
                let [a0, a1] = plan.cake_azimuth_edges();
                let result = plan.engine.integrate2d_on_azimuthal_range_from_slice(
                    data,
                    shape[0],
                    shape[1],
                    o.bins,
                    o.cake_bins,
                    (a0, a1),
                    false,
                )?;
                let radial = [result.radial[0], *result.radial.last().unwrap()];
                let azimuth = [
                    result.azimuthal[0].to_degrees(),
                    result.azimuthal.last().unwrap().to_degrees(),
                ];
                (result.intensity, radial, azimuth)
            }
        };
        let mut cake = Raster::cake(&pixels, [o.cake_bins, o.bins]);
        cake.metadata["radialRange"] = json!(radial_range);
        cake.metadata["azimuthRange"] = json!(azimuth_range);
        cake.metadata["unit"] = json!("2th_deg");
        Ok((cake, pixels))
    }
}

#[cfg(test)]
mod zero_trimming_tests {
    use super::trim_zero_edges;

    #[test]
    fn edges_keep_internal_zeros_negative_counts_and_aligned_diagnostics() {
        let mut x = vec![9., 8., 7., 6., 5., 4., 3., 2.];
        let mut y = vec![0., -0., -2., 0., 2., 1e-100, 0., 0.];
        let mut sigma = vec![10., 11., 12., 13., 14., 15., 16., 17.];
        let mut spread = vec![20., 21., 22., 23., 24., 25., 26., 27.];
        trim_zero_edges(&mut x, &mut y, Some(&mut sigma), Some(&mut spread));
        assert_eq!(x, [7., 6., 5., 4.]);
        assert_eq!(y, [-2., 0., 2., 1e-100]);
        assert_eq!(sigma, [12., 13., 14., 15.]);
        assert_eq!(spread, [22., 23., 24., 25.]);
    }

    #[test]
    fn empty_all_zero_and_single_point_patterns_keep_valid_grids() {
        for values in [vec![], vec![0., 0., 0.], vec![3.], vec![0., 3., 0.]] {
            let mut x: Vec<_> = (0..values.len()).map(|i| i as f64).collect();
            let mut y = values.clone();
            let mut sigma = vec![1.; y.len()];
            trim_zero_edges(&mut x, &mut y, Some(&mut sigma), None);
            if values == [0., 3., 0.] {
                assert_eq!(x, [1.]);
                assert_eq!(y, [3.]);
                assert_eq!(sigma, [1.]);
            } else {
                assert_eq!(y, values);
                assert_eq!(x.len(), values.len());
                assert_eq!(sigma.len(), values.len());
            }
        }
    }
}

#[cfg(test)]
mod plan_cache_tests {
    use super::*;

    fn test_options(bins: usize) -> Options {
        Options {
            bins,
            automatic_bins: false,
            cake_bins: 12,
            unit: "2th_deg".into(),
            polarization: 0.99,
            errors: false,
            supersampling: 1,
            pyfai: false,
            solid_angle: true,
            azimuth: None,
            cake_azimuth: None,
            trim: false,
            spread: false,
            dynamic_mask: false,
            csc: false,
            auto_layout: false,
            compute_backend: ComputeBackend::Cpu,
            gpu_precision: GpuPrecision::F32Compensated,
        }
    }

    fn test_params(shape: [usize; 2], dist: f64) -> Parameters {
        Parameters {
            pixel1: 1e-4,
            pixel2: 1e-4,
            poni1: shape[0] as f64 * 5e-5,
            poni2: shape[1] as f64 * 5e-5,
            dist,
            ..Parameters::default()
        }
    }

    #[test]
    fn alternating_configurations_reuse_cached_pattern_and_cake_plans() {
        let mut engine = Engine::default();
        let shape_a = [24, 24];
        let shape_b = [16, 32];
        let data_a = vec![10.0; shape_a[0] * shape_a[1]];
        let data_b = vec![20.0; shape_b[0] * shape_b[1]];
        let mask_a = vec![0u8; data_a.len()];
        let mask_b = vec![0u8; data_b.len()];
        let params_a = test_params(shape_a, 0.05);
        let params_b = test_params(shape_b, 0.08);
        let opts = test_options(20);

        for _ in 0..3 {
            engine
                .integrate_with_variance(&data_a, None, shape_a, &params_a, &mask_a, &opts, None)
                .unwrap();
            engine
                .integrate_with_variance(&data_b, None, shape_b, &params_b, &mask_b, &opts, None)
                .unwrap();
        }

        assert_eq!(engine.pattern_builds, 2);
        assert_eq!(engine.cake_builds, 2);
        assert_eq!(engine.pattern.len(), 2);
        assert_eq!(engine.cake.len(), 2);
    }

    #[test]
    fn plan_cache_evicts_least_recently_used_beyond_limit() {
        let mut engine = Engine::default();
        let shape = [16, 16];
        let data = vec![5.0; shape[0] * shape[1]];
        let mask = vec![0u8; data.len()];
        let params = test_params(shape, 0.05);

        // Fill cache with MAX_CACHED_PLANS distinct bin counts (10..10+MAX_CACHED_PLANS).
        for i in 0..MAX_CACHED_PLANS {
            let opts = test_options(10 + i);
            engine
                .integrate_pattern_with_variance(&data, None, shape, &params, &mask, &opts, None)
                .unwrap();
        }
        assert_eq!(engine.pattern_builds as usize, MAX_CACHED_PLANS);

        // Touch the oldest entry (bins=10) so bins=11 becomes the LRU entry.
        engine
            .integrate_pattern_with_variance(
                &data,
                None,
                shape,
                &params,
                &mask,
                &test_options(10),
                None,
            )
            .unwrap();
        assert_eq!(engine.pattern_builds as usize, MAX_CACHED_PLANS);

        // Insert one more distinct plan: evicts bins=11, keeps bins=10.
        engine
            .integrate_pattern_with_variance(
                &data,
                None,
                shape,
                &params,
                &mask,
                &test_options(10 + MAX_CACHED_PLANS),
                None,
            )
            .unwrap();
        assert_eq!(engine.pattern_builds as usize, MAX_CACHED_PLANS + 1);
        assert_eq!(engine.pattern.len(), MAX_CACHED_PLANS);

        // bins=10 is still cached (no rebuild), while bins=11 must rebuild.
        engine
            .integrate_pattern_with_variance(
                &data,
                None,
                shape,
                &params,
                &mask,
                &test_options(10),
                None,
            )
            .unwrap();
        assert_eq!(engine.pattern_builds as usize, MAX_CACHED_PLANS + 1);

        engine
            .integrate_pattern_with_variance(
                &data,
                None,
                shape,
                &params,
                &mask,
                &test_options(11),
                None,
            )
            .unwrap();
        assert_eq!(engine.pattern_builds as usize, MAX_CACHED_PLANS + 2);
    }

    #[test]
    fn cake_plan_cache_evicts_lru_and_failed_build_preserves_cache() {
        let mut engine = Engine::default();
        let shape = [16, 16];
        let data = vec![5.0; shape[0] * shape[1]];
        let mask = vec![0u8; data.len()];
        let params = test_params(shape, 0.05);

        for i in 0..MAX_CACHED_PLANS {
            let opts = test_options(10 + i);
            engine
                .integrate_cake(&data, shape, &params, &mask, &opts)
                .unwrap();
        }
        assert_eq!(engine.cake_builds as usize, MAX_CACHED_PLANS);

        // Touch bins=10 so bins=11 becomes LRU, then insert one more plan.
        engine
            .integrate_cake(&data, shape, &params, &mask, &test_options(10))
            .unwrap();
        engine
            .integrate_cake(
                &data,
                shape,
                &params,
                &mask,
                &test_options(10 + MAX_CACHED_PLANS),
            )
            .unwrap();
        assert_eq!(engine.cake_builds as usize, MAX_CACHED_PLANS + 1);
        assert_eq!(engine.cake.len(), MAX_CACHED_PLANS);

        // Failed Plan::new (detector shape mismatch) must not evict cached plans or bump build count.
        let mut bad_params = params.clone();
        bad_params.detector = Some(Arc::new(dioptrin::detector::named("Pilatus 1M").unwrap()));
        let err = engine.integrate_cake(&data, shape, &bad_params, &mask, &test_options(99));
        assert!(err.is_err());
        assert_eq!(engine.cake_builds as usize, MAX_CACHED_PLANS + 1);
        assert_eq!(engine.cake.len(), MAX_CACHED_PLANS);

        // bins=10 is still cached, bins=11 must rebuild.
        engine
            .integrate_cake(&data, shape, &params, &mask, &test_options(10))
            .unwrap();
        assert_eq!(engine.cake_builds as usize, MAX_CACHED_PLANS + 1);
        engine
            .integrate_cake(&data, shape, &params, &mask, &test_options(11))
            .unwrap();
        assert_eq!(engine.cake_builds as usize, MAX_CACHED_PLANS + 2);
    }
}

#[cfg(test)]
#[path = "integration_prepared_tests.rs"]
mod prepared_plan_tests;
