//! Combine physical detector contributions through Dioptrin's shared-grid API.
use super::*;

#[derive(Clone, Default)]
pub(super) struct State {
    pub patterns: bool,
    pub cakes: bool,
    pub pattern: Option<Arc<Value>>,
    pub cake: Option<Raster>,
    pub cake_values: Option<Arc<Vec<f64>>>,
    pub cake_source_unit: Option<String>,
    #[cfg(feature = "dioptrin")]
    pattern_inputs: Option<PatternInputs>,
    #[cfg(feature = "dioptrin")]
    cake_inputs: Option<CakeInputs>,
}

#[cfg(feature = "dioptrin")]
#[derive(Clone)]
struct PatternInputs {
    key: Key,
    images: Vec<Arc<Vec<f64>>>,
    masks: Vec<Vec<u8>>,
    errors: bool,
    trim_zeros: bool,
    wavelength: f64,
}
#[cfg(feature = "dioptrin")]
impl PatternInputs {
    fn matches(
        &self,
        key: &Key,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
        trim_zeros: bool,
        wavelength: f64,
    ) -> bool {
        self.key == *key
            && self.errors == errors
            && self.trim_zeros == trim_zeros
            && self.wavelength.to_bits() == wavelength.to_bits()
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

/// Retain a combined cake's declared grid until a scientific input changes.
/// Pattern/display unit changes alone must not resample its intensities.
#[cfg(feature = "dioptrin")]
#[derive(Clone)]
struct CakeInputs {
    key: Key,
    images: Vec<Arc<Vec<f64>>>,
    masks: Vec<Vec<u8>>,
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
pub(super) struct Plans {
    pub(super) key: Key,
    pattern: Option<dioptrin::multi::MultiIntegrator>,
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
    pub checkpoint: checkpoint::Checkpoint,
    pub sub_values: Arc<Vec<f64>>,
    pub variance: Arc<Vec<f64>>,
    pub mask: Vec<u8>,
    pub shape: [usize; 2],
}

#[cfg(feature = "dioptrin")]
pub(super) type DetectorImage = (Arc<Vec<f64>>, [usize; 2], Arc<Vec<f64>>);

#[cfg(feature = "dioptrin")]
fn build_native_multi(
    key: &Key,
    masks: &[&[u8]],
) -> Result<dioptrin::multi::MultiIntegrator, String> {
    use dioptrin::{
        integration::{IntegrationMethod, Integrator},
        mask::Mask,
        multi::MultiIntegrator,
    };
    let unit = radial_unit(&key.unit);
    let radial = key.radial;
    let integrators = key
        .detectors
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
                let mut integrator = Integrator::new(g.native_geometry(*shape)?)
                    .with_method(if *ss > 1 {
                        IntegrationMethod::Supersampled { n_ss: *ss }
                    } else {
                        IntegrationMethod::PixelSplit
                    })
                    .with_radial_unit(unit)
                    .with_radial_range(radial[0], radial[1])
                    .with_polarization_factor(key.polarization);
                integrator.set_mask(Mask {
                    data: mask.to_vec(),
                    dim1: shape[0],
                    dim2: shape[1],
                });
                Ok(integrator)
            },
        )
        .collect::<Result<Vec<_>, String>>()?;
    MultiIntegrator::try_new(integrators)
}

#[cfg(feature = "dioptrin")]
impl Plans {
    pub(super) fn build(key: Key, masks: &[&[u8]]) -> Result<Self, String> {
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
                pattern: None,
                cake: None,
                native_masks: Vec::new(),
                compatible: Some(compatible),
                key,
            })
        } else {
            let pattern = build_native_multi(&key, masks)?;
            Ok(Self {
                pattern: Some(pattern),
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
            self.pattern = Some(build_native_multi(&self.key, masks)?);
            self.cake = None;
            self.native_masks = masks.iter().map(|m| m.to_vec()).collect();
        }
        Ok(())
    }

    pub(super) fn integrate_pattern(
        &self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<dioptrin::multi::Multi2dResult, String> {
        use dioptrin::multi::{Multi2dOptions, MultiNormalization};
        if self.compatible.is_some() {
            return self.compatible_pattern_result(images, masks, errors);
        }
        let engine = self.pattern.as_ref().expect("native pattern plan");
        let range = self.key.pattern_azimuth;
        let slices: Vec<_> = images
            .iter()
            .map(|(values, shape, _)| (values.as_slice(), shape[0], shape[1]))
            .collect();
        let options = Multi2dOptions {
            azimuthal_range: (range[0], range[1]),
            normalization: MultiNormalization::Absolute,
            errors,
            normalization_factors: None,
        };
        if errors {
            let variances: Vec<_> = images.iter().map(|(_, _, v)| v.as_slice()).collect();
            engine.integrate2d_from_slices_with_variances(
                &slices,
                &variances,
                self.key.bins,
                1,
                &options,
            )
        } else {
            engine.integrate2d_from_slices(&slices, self.key.bins, 1, &options)
        }
    }

    pub(super) fn integrate_cake(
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
            normalization_factors: None,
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

    fn compatible_pattern_result(
        &self,
        images: &[DetectorImage],
        masks: &[&[u8]],
        errors: bool,
    ) -> Result<dioptrin::multi::Multi2dResult, String> {
        use dioptrin::{
            integration::IntegrationGrid2d,
            lut::{IntermediateResult2d, integrate1d_raw, integrate1d_raw_with_variance},
        };
        let angles = self.key.pattern_azimuth;
        let grid = IntegrationGrid2d::new(
            self.key.bins,
            1,
            (self.key.radial[0], self.key.radial[1]),
            (angles[0], angles[1]),
        )?;
        let size = self.key.bins;
        let mut total = IntermediateResult2d {
            sum_signal: vec![0.; size],
            sum_norm: vec![0.; size],
            sum_variance: errors.then(|| vec![0.; size]),
            count: vec![0.; size],
            n_radial: self.key.bins,
            n_azimuthal: 1,
        };
        for ((detector, (data, _, variance)), mask) in self
            .compatible
            .as_ref()
            .unwrap()
            .iter()
            .zip(images)
            .zip(masks)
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
            for bin in 0..size {
                total.sum_signal[bin] += r.sum_signal[bin];
                total.sum_norm[bin] += r.sum_norm[bin] * detector.absolute;
                total.count[bin] += r.count[bin];
                if let (Some(total), Some(v)) = (&mut total.sum_variance, &r.sum_variance) {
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
            for bin in 0..size {
                total.sum_signal[bin] += raw.sum_signal[bin];
                total.sum_norm[bin] += raw.sum_norm[bin] * detector.absolute;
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

impl Session {
    pub(super) fn displayed_cake(&self) -> Option<&Raster> {
        if self.combination.cakes {
            self.combination.cake.as_ref()
        } else {
            self.cake.as_ref()
        }
    }
    pub(super) fn displayed_cake_values(&self) -> Option<&Arc<Vec<f64>>> {
        if self.combination.cakes {
            self.combination.cake_values.as_ref()
        } else {
            self.cake_values.as_ref()
        }
    }
    pub(super) fn combination_configurations(&self) -> Vec<checkpoint::Checkpoint> {
        self.project
            .configurations
            .iter()
            .enumerate()
            .map(|(index, c)| {
                if index == self.project.selected {
                    self.checkpoint()
                } else {
                    c.as_ref()
                        .expect("owned inactive configuration")
                        .state
                        .clone()
                }
            })
            .collect()
    }

    pub(super) fn combination_state(&self) -> Value {
        let configurations = self.combination_configurations();
        let missing: Vec<_> = configurations
            .iter()
            .enumerate()
            .filter(|(_, c)| c.image.is_none() || !c.settings.calibrated)
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        let reason = if configurations.len() < 2 {
            Some("Add another detector configuration to combine results.".to_string())
        } else if !missing.is_empty() {
            Some(format!(
                "Load an image and calibration for configuration {}.",
                missing.join(", ")
            ))
        } else {
            None
        };
        let any_image_background = configurations.iter().any(|c| {
            c.image
                .as_ref()
                .is_some_and(|im| c.processing.has_background(im.source_shape))
        });
        json!({"patterns":self.combination.patterns,"cakes":self.combination.cakes,
            "ready":reason.is_none(),"reason":reason,"factor":self.processing.factor,
            "anyImageBackground":any_image_background,
            "configurations":configurations.iter().enumerate().map(|(i,c)| json!({
                "index":i,"imageName":c.image.as_ref().and_then(|im|im.path.file_name()).map(|n|n.to_string_lossy()),
                "calibrated":c.settings.calibrated,"factor":c.processing.factor})).collect::<Vec<_>>(),
            "backends":{"pattern":"Dioptrin · native Rust","cake":"Dioptrin · native Rust"}})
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
                check_keys(args, &["patterns", "cakes", "factor"])?;
                if let Some(value) = args.get("factor") {
                    self.processing.factor = finite(value, "Detector factor", -1e12, 1e12)?;
                    self.processed_values = None;
                    self.calculate(false)?;
                }
                if let Some(value) = args.get("patterns") {
                    self.combination.patterns = boolean(value, "Combine patterns")?;
                }
                if let Some(value) = args.get("cakes") {
                    self.combination.cakes = boolean(value, "Combine cakes")?;
                }
                if (self.combination.patterns || self.combination.cakes)
                    && self.combination_state()["ready"] != true
                {
                    return Err(self.combination_state()["reason"]
                        .as_str()
                        .unwrap_or("Detector setup is incomplete.")
                        .into());
                }
                self.revision += 1;
                Ok(Some(self.snapshot(true)))
            }
            "save_combined_pattern" => {
                check_keys(args, &["path", "suggested_name"])?;
                let displayed = self
                    .combination
                    .pattern
                    .as_ref()
                    .filter(|_| self.combination.patterns)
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
        if skip_combination_update {
            // Non-mutating and save commands must neither wipe nor recompute combination.
        } else if active && args["defer_integration"] == true && self.pattern.is_none() {
            self.combination.pattern = None;
            self.combination.cake = None;
            self.combination.cake_values = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.pattern_inputs = None;
                self.combination.cake_inputs = None;
            }
        } else if active && self.combination_state()["ready"] == true {
            #[cfg(feature = "dioptrin")]
            self.refresh_combination()?;
            #[cfg(not(feature = "dioptrin"))]
            return Err("Detector combination requires the native Dioptrin engine.".into());
        } else if active && self.combination_state()["ready"] != true {
            self.combination.pattern = None;
            self.combination.cake = None;
            self.combination.cake_values = None;
            #[cfg(feature = "dioptrin")]
            {
                self.combination.pattern_inputs = None;
                self.combination.cake_inputs = None;
            }
        }
        reply.result["state"]["combination"] = self.combination_state();
        if self.combination.patterns && reply.result.get("pattern").is_some() {
            let pattern = self.combination.pattern.as_ref().map(|combined| {
                let mut p = combined.as_ref().clone();
                if let Some(current) = self.pattern.as_ref() {
                    for key in ["curves", "phaseLines"] {
                        p[key] = current[key].clone();
                    }
                }
                p
            });
            reply.result["pattern"] = json!(pattern);
        }
        if self.combination.cakes
            && self.control.cake_requested()
            && reply.result.get("cake").is_some()
        {
            reply.result["cake"] = self
                .combination
                .cake
                .as_ref()
                .map(|r| r.metadata.clone())
                .unwrap_or(Value::Null);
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
    ) -> Result<(Key, Vec<CombinationDetectorState>), String> {
        let unit = radial_unit(unit_name);
        let mut detectors = vec![];
        let mut states = vec![];
        let empty_variance = Arc::new(Vec::<f64>::new());
        for configuration in self.combination_configurations() {
            self.control.check()?;
            let mut owner = Session::new(self.root.clone());
            owner.restore_checkpoint(configuration);
            owner.control = self.control.clone();
            if !owner.settings.solid_angle {
                return Err("Combined detector results require solid-angle correction.".into());
            }
            owner.prepare_processing()?;
            owner.refresh_masks(&self.control.clone())?;
            let image = owner
                .image
                .as_ref()
                .ok_or("Load all detector images first.")?;
            let variance = if need_variance {
                owner
                    .processing
                    .variance()
                    .or_else(|| image.input_variance())
                    .unwrap_or_else(|| Arc::new(image.values.iter().map(|v| v.max(0.0)).collect()))
            } else {
                empty_variance.clone()
            };
            let frozen_mask = owner.integration_mask(image.shape);
            let sub_values = owner.scientific_values();
            let shape = image.shape;
            let checkpoint = owner.checkpoint();
            detectors.push(DetectorKey {
                geometry: checkpoint.settings.geometry.clone(),
                shape,
                supersampling: checkpoint.settings.supersampling,
                pyfai: checkpoint.settings.pyfai_splitting,
            });
            states.push(CombinationDetectorState {
                checkpoint,
                sub_values,
                variance,
                mask: frozen_mask,
                shape,
            });
        }
        // Reuse cached radial/azimuth coverage when detector geometries, shapes, and unit match,
        // avoiding full-detector calc_tth_all/calc_azimuth_all scans on every frame or config switch.
        let (radial, union) = if let Some(cached) = self.combination_plans.as_ref().filter(|p| {
            p.key.unit == unit_name
                && p.key.detectors.len() == detectors.len()
                && p.key
                    .detectors
                    .iter()
                    .zip(&detectors)
                    .all(|(a, b)| a.geometry == b.geometry && a.shape == b.shape)
        }) {
            (cached.key.radial, cached.key.union_azimuth)
        } else {
            let (mut rmin, mut rmax, mut amin, mut amax) = (
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            );
            for detector in &detectors {
                self.control.check()?;
                let g = detector.geometry.native_geometry(detector.shape)?;
                for r in unit.convert_from_tth(&g.calc_tth_all(), g.poni.wavelength) {
                    rmin = rmin.min(r);
                    rmax = rmax.max(r);
                }
                for a in g.calc_azimuth_all() {
                    amin = amin.min(a);
                    amax = amax.max(a);
                }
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
        let key = Key {
            detectors,
            unit: unit_name.to_owned(),
            bins: if self.settings.automatic_binning {
                self.automatic_bins()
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
    fn refresh_combination_products(&mut self) -> Result<(), String> {
        let (key, states) =
            self.collect_combination_inputs(&self.settings.unit, self.settings.errors)?;
        let masks_owned: Vec<Vec<u8>> = states.iter().map(|s| s.mask.clone()).collect();
        let masks: Vec<&[u8]> = masks_owned.iter().map(Vec::as_slice).collect();
        let images: Vec<DetectorImage> = states
            .into_iter()
            .map(|state| (state.sub_values, state.shape, state.variance))
            .collect();
        if self.combination_plans.as_ref().is_none_or(|p| p.key != key) {
            self.combination_plans = Some(Plans::build(key, &masks)?);
        }
        let plans = self.combination_plans.as_mut().unwrap();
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
                            &images,
                            &masks,
                            self.settings.errors,
                            self.settings.trim_zeros,
                            self.settings.geometry.wavelength,
                        )
                    });
            if !cached_pattern {
                let mut p = plans.integrate_pattern(&images, &masks, self.settings.errors)?;
                let mut x: Vec<_> = p
                    .radial
                    .iter()
                    .map(|v| {
                        if self.settings.unit == "d_A" {
                            crate::pattern::convert_coordinate(
                                *v,
                                "q_A^-1",
                                "d_A",
                                self.settings.geometry.wavelength,
                            )
                        } else {
                            *v
                        }
                    })
                    .collect();
                if self.settings.trim_zeros {
                    crate::integration::trim_zero_edges(
                        &mut x,
                        &mut p.intensity,
                        p.errors.as_mut(),
                        None,
                    );
                }
                self.combination.pattern = Some(Arc::new(
                    json!({"x":x,"y":p.intensity,"unit":self.settings.unit,"sigma":p.errors}),
                ));
                self.combination.pattern_inputs = Some(PatternInputs {
                    key: plans.key.clone(),
                    images: images.iter().map(|(pixels, _, _)| pixels.clone()).collect(),
                    masks: masks_owned.clone(),
                    errors: self.settings.errors,
                    trim_zeros: self.settings.trim_zeros,
                    wavelength: self.settings.geometry.wavelength,
                });
            }
        } else {
            self.combination.pattern = None;
            self.combination.pattern_inputs = None;
        }
        if self.combination.cakes && self.control.cake_requested() {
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
