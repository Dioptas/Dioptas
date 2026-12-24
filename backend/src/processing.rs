//! Native image background, flat field and absorption pipeline.
use crate::{geometry::Geometry, image::Image};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
const PROCESSING_PARALLEL_MIN: usize = 1_000_000;
const PROCESSING_CHUNK_SIZE: usize = 65_536;

fn scale_and_check_finite(values: &mut [f64], variance: &mut [f64], factor: f64) -> bool {
    let f2 = factor * factor;
    let check_chunk = |vc: &mut [f64], vrc: &mut [f64]| -> bool {
        let mut nf = false;
        if factor != 1.0 {
            for (v, var) in vc.iter_mut().zip(vrc) {
                *v *= factor;
                *var *= f2;
                nf |= !v.is_finite() || !var.is_finite();
            }
        } else {
            for (v, var) in vc.iter().zip(vrc.iter()) {
                nf |= !v.is_finite() || !var.is_finite();
            }
        }
        nf
    };
    if values.len() >= PROCESSING_PARALLEL_MIN {
        crate::worker_pool::install(|| {
            values
                .par_chunks_mut(PROCESSING_CHUNK_SIZE)
                .zip(variance.par_chunks_mut(PROCESSING_CHUNK_SIZE))
                .map(|(vc, vrc)| check_chunk(vc, vrc))
                .reduce(|| false, |a, b| a || b)
        })
    } else {
        check_chunk(values, variance)
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Plane {
    path: String,
    shape: [usize; 2],
    #[serde(with = "crate::history_transfer::arc")]
    values: Arc<Vec<f64>>,
}
pub(crate) fn read_tiff_orientation(path: &Path) -> Option<Vec<crate::transform::Transform>> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = tiff::decoder::Decoder::new(file).ok()?;
    let desc = decoder
        .get_tag_ascii_string(tiff::tags::Tag::ImageDescription)
        .ok()?;
    crate::transform::parse_orientation_description(&desc)
}
impl Plane {
    fn open(
        path: &Path,
        source_shape: [usize; 2],
        primary_orientation: &[crate::transform::Transform],
        transformations: &[crate::transform::Transform],
        control: &crate::control::Control,
    ) -> Result<Self, String> {
        let image = Image::open(path, &json!({}))?;
        let values = if let Some(saved_ops) = read_tiff_orientation(&image.path) {
            let mut mapping = crate::transform::inverse(&saved_ops);
            mapping.extend_from_slice(primary_orientation);
            if crate::transform::shape(image.shape, &mapping) != source_shape {
                return Err(
                    "Correction/background image must have the same detector shape.".into(),
                );
            }
            crate::transform::apply(&image.values, image.shape, &mapping, control)?
        } else if !primary_orientation.is_empty()
            && crate::transform::shape(image.shape, primary_orientation) == source_shape
        {
            crate::transform::apply(&image.values, image.shape, primary_orientation, control)?
        } else if image.shape == source_shape {
            image.values
        } else if !transformations.is_empty()
            && image.shape == crate::transform::shape(source_shape, transformations)
        {
            let inv = crate::transform::inverse(transformations);
            crate::transform::apply(&image.values, image.shape, &inv, control)?
        } else {
            return Err("Correction/background image must have the same detector shape.".into());
        };
        Ok(Self {
            path: image.path.to_string_lossy().into_owned(),
            shape: source_shape,
            values,
        })
    }
}
#[derive(Clone)]
pub(crate) struct Cached {
    generation: u64,
    factor: f64,
    polarization_bits: u64,
    mask: Option<Arc<Vec<u8>>>,
    geometry: Option<Geometry>,
    values: Arc<Vec<f64>>,
    pub(crate) variance: Arc<Vec<f64>>,
}
/// Copied run references store one pulse. File backgrounds retain the
/// ordinary user-controlled scale and have no detector binding.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunDark {
    pub source: String,
    pub proposal: Option<u64>,
    pub run: Option<u64>,
    pub frames: Option<u64>,
    pub basis: Option<String>,
    pub pulse_mode: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(from = "ProcessingWire")]
pub(crate) struct Processing {
    background: Option<Plane>,
    background_enabled: bool,
    pub run_dark: Option<RunDark>,
    pub scale: f64,
    pub offset: f64,
    pub factor: f64,
    flat: Option<Plane>,
    flat_enabled: bool,
    transfer_original: Option<Plane>,
    transfer_response: Option<Plane>,
    transfer_enabled: bool,
    pub background_poisson: bool,
    #[serde(deserialize_with = "deserialize_corrections")]
    corrections: Value,
    #[serde(skip)]
    cache: Option<Cached>,
    #[serde(skip)]
    maps: crate::correction_maps::Maps,
    #[cfg(feature = "dioptrin")]
    #[serde(skip)]
    detector_maps: crate::detector_absorption::Maps,
    #[cfg(feature = "dioptrin")]
    #[serde(skip)]
    fluorescence_maps: crate::fluorescence::Maps,
}

#[derive(serde::Deserialize)]
struct ProcessingWire {
    background: Option<Plane>,
    #[serde(default)]
    background_enabled: Option<bool>,
    run_dark: Option<RunDark>,
    scale: f64,
    offset: f64,
    factor: f64,
    flat: Option<Plane>,
    flat_enabled: bool,
    transfer_original: Option<Plane>,
    transfer_response: Option<Plane>,
    transfer_enabled: bool,
    background_poisson: bool,
    #[serde(deserialize_with = "deserialize_corrections")]
    corrections: Value,
}

impl From<ProcessingWire> for Processing {
    fn from(raw: ProcessingWire) -> Self {
        let background_enabled =
            raw.background_enabled.unwrap_or(raw.background.is_some()) && raw.background.is_some();
        Self {
            background: raw.background,
            run_dark: raw.run_dark,
            background_enabled,
            scale: raw.scale,
            offset: raw.offset,
            factor: raw.factor,
            flat: raw.flat,
            flat_enabled: raw.flat_enabled,
            transfer_original: raw.transfer_original,
            transfer_response: raw.transfer_response,
            transfer_enabled: raw.transfer_enabled,
            background_poisson: raw.background_poisson,
            corrections: raw.corrections,
            cache: None,
            maps: crate::correction_maps::Maps::default(),
            #[cfg(feature = "dioptrin")]
            detector_maps: crate::detector_absorption::Maps::default(),
            #[cfg(feature = "dioptrin")]
            fluorescence_maps: crate::fluorescence::Maps::default(),
        }
    }
}

// Development handoffs restore Processing directly instead of going through
// project import. Migrate their older schema too, including saved Undo states.
fn deserialize_corrections<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Value, D::Error> {
    let mut corrections = <Value as serde::Deserialize>::deserialize(deserializer)?;
    let defaults = serde_json::from_str::<Value>(include_str!("correction_defaults.json")).ok();
    if let (Some(map), Some(Value::Object(defaults))) =
        (corrections.as_object_mut(), defaults.as_ref())
    {
        for (kind, default_entry) in defaults {
            if map.get(kind).is_none_or(Value::is_null) {
                map.insert(kind.clone(), default_entry.clone());
            }
        }
    }
    for section in ["parameters", "fields"] {
        if let Some(values) = corrections["oiadac"][section].as_object_mut() {
            values.remove("tilt");
            values.remove("rotation");
        }
    }
    let legacy_window = corrections["window"]["parameters"]
        .as_object()
        .is_some_and(|values| {
            !values.contains_key("detector_distance")
                || values.contains_key("distance")
                || values.contains_key("window_tilt")
                || values.contains_key("window_rotation")
        })
        || corrections["window"]["fields"]
            .as_object()
            .is_some_and(|values| {
                !values.contains_key("detector_distance")
                    || values.contains_key("distance")
                    || values.contains_key("window_tilt")
                    || values.contains_key("window_rotation")
            });
    if legacy_window {
        if let Some(values) = corrections["window"]["parameters"].as_object_mut() {
            values.remove("distance");
            values.remove("window_tilt");
            values.remove("window_rotation");
            if !values.contains_key("detector_distance") {
                let bulge = values.get("bulge").and_then(Value::as_f64).unwrap_or(0.0);
                let min_offset = if bulge < 0.0 {
                    (-bulge).min(100000.0)
                } else {
                    0.0
                };
                values.insert("detector_distance".into(), json!(min_offset));
            }
        }
        if let Some(default_fields) = defaults
            .as_ref()
            .and_then(|d| d.get("window"))
            .and_then(|w| w.get("fields"))
        {
            corrections["window"]["fields"] = default_fields.clone();
        }
    }
    Ok(corrections)
}
impl PartialEq for Processing {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: &Option<Plane>, b: &Option<Plane>| match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.path == b.path && a.shape == b.shape && Arc::ptr_eq(&a.values, &b.values)
            }
            _ => false,
        };
        self.scale == other.scale
            && self.offset == other.offset
            && self.factor == other.factor
            && self.run_dark == other.run_dark
            && self.background_enabled == other.background_enabled
            && self.flat_enabled == other.flat_enabled
            && self.transfer_enabled == other.transfer_enabled
            && self.background_poisson == other.background_poisson
            && same(&self.transfer_original, &other.transfer_original)
            && same(&self.transfer_response, &other.transfer_response)
            && self.corrections == other.corrections
            && same(&self.background, &other.background)
            && same(&self.flat, &other.flat)
    }
}
impl Default for Processing {
    fn default() -> Self {
        Self {
            background: None,
            run_dark: None,
            background_enabled: false,
            scale: 1.0,
            offset: 0.0,
            factor: 1.0,
            flat: None,
            flat_enabled: false,
            transfer_original: None,
            transfer_response: None,
            transfer_enabled: false,
            background_poisson: true,
            corrections: serde_json::from_str(include_str!("correction_defaults.json")).unwrap(),
            cache: None,
            maps: crate::correction_maps::Maps::default(),
            #[cfg(feature = "dioptrin")]
            detector_maps: crate::detector_absorption::Maps::default(),
            #[cfg(feature = "dioptrin")]
            fluorescence_maps: crate::fluorescence::Maps::default(),
        }
    }
}
impl Processing {
    pub fn fluorescence_enabled(&self) -> bool {
        self.corrections["fluorescence"]["enabled"] == true
    }

    /// Qt Plot shows get_data(): the divisor, including response/original for
    /// transfer. Extract the actual native operation, never process an image of
    /// ones (which would mix backgrounds, gains and other corrections).
    #[cfg(feature = "dioptrin")]
    pub(crate) fn preview_map(
        &self,
        kind: &str,
        image: &Image,
        geometry: &Geometry,
        polarization: f64,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        if kind == "flat" {
            let flat = self.flat.as_ref().ok_or("Load a flat field first.")?;
            return self.flat_map(flat, image, control);
        }
        if kind == "transfer" {
            let key = self.transfer_key(image)?;
            let gains = self.transfer_map(image, control)?;
            return self.transfer_preview_map(key, gains, control);
        }
        if kind == "fluorescence" {
            let mut selected = self.clone();
            for (key, entry) in selected.corrections.as_object_mut().unwrap() {
                let keep = matches!(
                    key.as_str(),
                    "fluorescence" | "window" | "plate" | "cbn" | "oiadac"
                ) && entry["enabled"] == true;
                entry["enabled"] = json!(keep);
            }
            selected.resolve_materials(geometry)?;
            if selected.corrections["fluorescence"]["enabled"] != true {
                return Err("This correction has no available map. Enable it first.".into());
            }
            return selected.fluorescence_fraction_map(image, geometry, polarization, control);
        }
        let mut selected = self.clone();
        for (key, entry) in selected.corrections.as_object_mut().unwrap() {
            entry["enabled"] = json!(key == kind && entry["enabled"] == true);
        }
        selected.resolve_materials(geometry)?;
        let entry = &selected.corrections[kind];
        if entry["enabled"] != true {
            return Err("This correction has no available map. Enable it first.".into());
        }
        selected.analytical_map(kind, entry, image, geometry, control)
    }

    #[cfg(feature = "dioptrin")]
    pub(crate) fn preview_raster(
        &self,
        kind: &str,
        image: &Image,
        values: Arc<Vec<f64>>,
        mode: &str,
        percentile: f64,
        control: &crate::control::Control,
    ) -> Result<crate::display::Raster, String> {
        self.maps
            .preview(kind, values, image.shape, mode, percentile, control)
    }

    fn flat_map(
        &self,
        flat: &Plane,
        image: &Image,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        if flat.shape != image.source_shape {
            return Err("Flat-field dimensions differ from the source image.".into());
        }
        let key = crate::correction_maps::Key::References(
            flat.values.clone(),
            None,
            flat.shape,
            image.transformations.clone(),
        );
        self.maps.get("flat", key, control, || {
            crate::transform::apply(&flat.values, flat.shape, &image.transformations, control)
        })
    }
    fn transfer_key(&self, image: &Image) -> Result<crate::correction_maps::Key, String> {
        let original = self
            .transfer_original
            .as_ref()
            .ok_or("Load both transfer references first.")?;
        let response = self
            .transfer_response
            .as_ref()
            .ok_or("Load both transfer references first.")?;
        if original.shape != image.source_shape || response.shape != image.source_shape {
            return Err("Transfer-reference dimensions differ from the source image.".into());
        }
        Ok(crate::correction_maps::Key::References(
            original.values.clone(),
            Some(response.values.clone()),
            original.shape,
            image.transformations.clone(),
        ))
    }
    fn transfer_map(
        &self,
        image: &Image,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        let key = self.transfer_key(image)?;
        let gains = self.maps.get("transfer", key.clone(), control, || {
            let original = self.transfer_original.as_ref().unwrap();
            let response = self.transfer_response.as_ref().unwrap();
            let gains = Arc::new(
                original
                    .values
                    .iter()
                    .zip(response.values.iter())
                    .map(|(o, r)| o / r)
                    .collect(),
            );
            crate::transform::apply(&gains, original.shape, &image.transformations, control)
        })?;
        self.transfer_preview_map(key, gains.clone(), control)?;
        Ok(gains)
    }
    fn transfer_preview_map(
        &self,
        key: crate::correction_maps::Key,
        gains: Arc<Vec<f64>>,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        self.maps.get("transfer-preview", key, control, || {
            Ok(Arc::new(gains.iter().map(|gain| 1. / gain).collect()))
        })
    }
    pub(crate) fn cancel_preview_preparation(&self) {
        self.maps.cancel_preparation();
    }
    #[cfg(feature = "dioptrin")]
    pub(crate) fn prepared_previews(
        &self,
        image: &Image,
        geometry: &Geometry,
        polarization: f64,
    ) -> (Vec<crate::display::Raster>, bool) {
        use crate::correction_maps::Key;
        let mut specs = vec![];
        if let Some(flat) = &self.flat
            && flat.shape == image.source_shape
        {
            specs.push((
                "flat".into(),
                Key::References(
                    flat.values.clone(),
                    None,
                    flat.shape,
                    image.transformations.clone(),
                ),
            ));
        }
        if let Ok(key) = self.transfer_key(image) {
            specs.push(("transfer".into(), key));
        }
        for (kind, entry) in self.corrections.as_object().unwrap() {
            if entry["enabled"] != true {
                continue;
            }
            let parameters = if kind == "fluorescence" {
                self.fluorescence_map_key(polarization)
            } else {
                let mut p = entry["parameters"].clone();
                if kind == "cylinder" && entry["container"]["enabled"] != true {
                    p["container_absorption_coefficient"] = json!(0.);
                }
                p
            };
            specs.push((
                kind.clone(),
                Key::Analytical(parameters, Box::new(geometry.clone()), image.shape),
            ));
        }
        self.maps.ensure_previews_queued(&specs);
        self.maps.prepared(&specs)
    }
    #[cfg(feature = "dioptrin")]
    pub(crate) fn prepare_reference_preview(
        &self,
        kind: &str,
        image: &Image,
        geometry: &Geometry,
        polarization: f64,
        control: &crate::control::Control,
    ) -> Result<(), String> {
        let ready = match kind {
            "flat" => self.flat.is_some(),
            "transfer" => self.transfer_original.is_some() && self.transfer_response.is_some(),
            _ => false,
        };
        if ready {
            self.preview_map(kind, image, geometry, polarization, control)?;
        }
        Ok(())
    }
    #[cfg(feature = "dioptrin")]
    fn fluorescence_map_key(&self, polarization: f64) -> Value {
        let downstream = |k: &str| {
            let e = &self.corrections[k];
            if e["enabled"] == true {
                json!({
                    "parameters": e["parameters"],
                    "material": e.get("material").cloned().unwrap_or(Value::Null),
                })
            } else {
                Value::Null
            }
        };
        json!({
            "parameters": self.corrections["fluorescence"]["parameters"],
            "material": self.corrections["fluorescence"]["material"],
            "polarization_bits": polarization.to_bits(),
            "window": downstream("window"),
            "plate": downstream("plate"),
            "cbn": downstream("cbn"),
            "oiadac": downstream("oiadac"),
        })
    }
    #[cfg(feature = "dioptrin")]
    fn fluorescence_template(
        &self,
        image: &Image,
        geometry: &Geometry,
        polarization: f64,
        control: &crate::control::Control,
    ) -> Result<Arc<crate::fluorescence::Template>, String> {
        let key_value = self.fluorescence_map_key(polarization);
        let (tth, azi) = self.maps.angles(geometry, image.shape, control)?;
        let template = self.fluorescence_maps.get(
            &key_value,
            &self.corrections,
            geometry,
            image.shape,
            polarization,
            &tth,
            &azi,
            control,
        )?;
        let map_key = crate::correction_maps::Key::Analytical(
            key_value,
            Box::new(geometry.clone()),
            image.shape,
        );
        let fraction = template.fraction.clone();
        self.maps
            .get("fluorescence", map_key, control, || Ok(fraction))?;
        Ok(template)
    }
    #[cfg(feature = "dioptrin")]
    fn fluorescence_fraction_map(
        &self,
        image: &Image,
        geometry: &Geometry,
        polarization: f64,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        let template = self.fluorescence_template(image, geometry, polarization, control)?;
        let map_key = crate::correction_maps::Key::Analytical(
            self.fluorescence_map_key(polarization),
            Box::new(geometry.clone()),
            image.shape,
        );
        self.maps.get("fluorescence", map_key, control, || {
            Ok(template.fraction.clone())
        })
    }
    #[cfg(feature = "dioptrin")]
    fn analytical_map(
        &self,
        kind: &str,
        entry: &Value,
        image: &Image,
        geometry: &Geometry,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        let mut parameters = entry["parameters"].clone();
        if kind == "cylinder" && entry["container"]["enabled"] != true {
            parameters["container_absorption_coefficient"] = json!(0.);
        }
        let key = crate::correction_maps::Key::Analytical(
            parameters.clone(),
            Box::new(geometry.clone()),
            image.shape,
        );
        self.maps.get(kind, key, control, || {
            if kind == "oiadac" {
                return self.detector_maps.get(
                    geometry,
                    image.shape,
                    parameters["detector_thickness"].as_f64().unwrap(),
                    parameters["absorption_length"].as_f64().unwrap(),
                    control,
                );
            }
            if kind == "window" {
                return Ok(Arc::new(crate::analytical_absorption::build_window(
                    &parameters,
                    geometry,
                    image.shape,
                    control,
                )?));
            }

            let (tth, azi) = self.maps.angles(geometry, image.shape, control)?;
            let values = if ["cylinder", "sphere"].contains(&kind) {
                crate::sample_absorption::build(kind, &parameters, &tth, &azi, control)?
            } else {
                crate::analytical_absorption::build(kind, &parameters, &tth, &azi, control)?
            };
            Ok(Arc::new(values))
        })
    }

    /// Freeze deterministic maps once while preserving every divide/multiply
    /// in the established pixel arithmetic. Regrouping gains can change a mask
    /// comparison for a pixel exactly on its threshold.
    #[cfg(feature = "dioptrin")]
    pub(crate) fn series_snapshot(
        &self,
        image: &Image,
        geometry: &Geometry,
        polarization: f64,
        mask: Option<&[u8]>,
        control: &crate::control::Control,
    ) -> Result<SeriesProcessing, String> {
        let mut processing = self.clone();
        processing.resolve_materials(geometry)?;
        let orient = |p: &Plane| {
            crate::transform::apply(&p.values, p.shape, &image.transformations, control)
        };
        let background = if processing.uses_background(image) {
            processing.background.as_ref().map(orient).transpose()?
        } else {
            None
        };
        let mut operations = vec![];
        if processing.flat_enabled
            && let Some(flat) = processing
                .flat
                .as_ref()
                .filter(|p| p.shape == image.source_shape)
        {
            operations.push(SeriesOperation::Divide(
                processing.flat_map(flat, image, control)?,
            ));
        }
        if processing.transfer_enabled
            && let (Some(original), Some(response)) =
                (&processing.transfer_original, &processing.transfer_response)
            && original.shape == image.source_shape
            && response.shape == image.source_shape
        {
            operations.push(SeriesOperation::Multiply(
                processing.transfer_map(image, control)?,
            ));
        }
        if processing.corrections["fluorescence"]["enabled"] == true {
            let template =
                processing.fluorescence_template(image, geometry, polarization, control)?;
            if let Some((weights, active)) =
                crate::fluorescence::normalized_subtraction(&template, mask)
            {
                operations.push(SeriesOperation::SubtractNormalized { weights, active });
            }
        }
        for (kind, entry) in processing.corrections.as_object().unwrap() {
            if entry["enabled"] == true && kind != "fluorescence" {
                operations.push(SeriesOperation::Divide(
                    processing.analytical_map(kind, entry, image, geometry, control)?,
                ));
            }
        }
        Ok(SeriesProcessing {
            operations,
            background,
            scale: self.background_scale(image),
            offset: self.offset,
            factor: self.factor,
            background_poisson: self.background_poisson,
        })
    }
    pub fn estimated_bytes(&self) -> usize {
        let map_bytes = self.maps.bytes();
        #[cfg(feature = "dioptrin")]
        let map_bytes = map_bytes + self.detector_maps.bytes() + self.fluorescence_maps.bytes();
        map_bytes
            + self
                .cache
                .as_ref()
                .map_or(0, |c| (c.values.len() + c.variance.len()) * 8)
            + self.background.as_ref().map_or(0, |p| p.values.len() * 8)
            + self.flat.as_ref().map_or(0, |p| p.values.len() * 8)
            + self
                .transfer_original
                .as_ref()
                .map_or(0, |p| p.values.len() * 8)
            + self
                .transfer_response
                .as_ref()
                .map_or(0, |p| p.values.len() * 8)
    }
    #[cfg(feature = "dioptrin")]
    pub fn diagnostics(&self) -> Value {
        self.maps.diagnostics()
    }
    pub fn active(&self) -> bool {
        self.active_for_background(true)
    }
    fn active_for_background(&self, allow_background: bool) -> bool {
        self.factor != 1.0
            || (allow_background && self.background_enabled && self.background.is_some())
            || self.flat_enabled
            || self.transfer_enabled
            || self
                .corrections
                .as_object()
                .unwrap()
                .values()
                .any(|v| v["enabled"] == true)
    }
    pub fn project_background(&self) -> Option<(&str, [usize; 2], &[f64], bool)> {
        self.background.as_ref().map(|p| {
            (
                p.path.as_str(),
                p.shape,
                p.values.as_slice(),
                self.background_enabled,
            )
        })
    }
    pub fn uses_background(&self, image: &Image) -> bool {
        !image.manages_dark()
            && self.has_background(image.source_shape)
            && self.background_matches(image)
    }
    pub fn background_matches(&self, image: &Image) -> bool {
        let Some(reference) = &self.run_dark else {
            return true;
        };
        if let Some(source) = image.options["live_source"].as_str() {
            return !source.is_empty()
                && crate::live_stream::live_dark_matches_source(source, Some(&reference.source));
        }
        image.options["external"] == true
            && image.options["dataset"].as_str() == Some(reference.source.as_str())
    }
    pub fn background_scale(&self, image: &Image) -> f64 {
        if self.run_dark.is_none() {
            return self.scale;
        }
        let pulses = image
            .options
            .get("live_dark_scale")
            .or_else(|| image.options.get("run_frame")?.get("darkScale"))
            .and_then(Value::as_f64)
            .filter(|n| *n >= 1.0 && n.is_finite())
            .unwrap_or(1.0);
        self.scale * pulses
    }
    pub fn has_background(&self, shape: [usize; 2]) -> bool {
        self.background_enabled && self.background.as_ref().is_some_and(|p| p.shape == shape)
    }
    pub fn project_flat(&self) -> Option<(&str, [usize; 2], &[f64], bool)> {
        self.flat.as_ref().map(|p| {
            (
                p.path.as_str(),
                p.shape,
                p.values.as_slice(),
                self.flat_enabled,
            )
        })
    }
    #[cfg(feature = "dioptrin")]
    pub fn variance(&self) -> Option<Arc<Vec<f64>>> {
        self.cache.as_ref().map(|c| c.variance.clone())
    }
    pub(crate) fn clone_cache(&self) -> Option<Cached> {
        self.cache.clone()
    }
    pub(crate) fn restore_cache(&mut self, cached: Option<Cached>, generation: u64) {
        self.cache = cached.map(|mut c| {
            c.generation = generation;
            c
        });
    }
    pub fn project_transfer(&self, source: &str) -> Option<(&str, [usize; 2], &[f64])> {
        let plane = if source == "original" {
            &self.transfer_original
        } else {
            &self.transfer_response
        };
        plane
            .as_ref()
            .map(|p| (p.path.as_str(), p.shape, p.values.as_slice()))
    }
    pub fn restore_transfer(
        &mut self,
        source: &str,
        path: String,
        shape: [usize; 2],
        values: Vec<f64>,
    ) -> Result<(), String> {
        if values.len() != shape[0] * shape[1] || values.iter().any(|v| !v.is_finite() || *v <= 0.0)
        {
            return Err("Transfer references must contain finite, positive counts.".into());
        }
        let plane = Some(Plane {
            path,
            shape,
            values: Arc::new(values),
        });
        match source {
            "original" => self.transfer_original = plane,
            "response" => self.transfer_response = plane,
            _ => return Err("Unknown transfer reference.".into()),
        }
        self.cache = None;
        Ok(())
    }
    pub fn transfer(
        &mut self,
        args: &Value,
        shape: [usize; 2],
        primary_orientation: &[crate::transform::Transform],
        transformations: &[crate::transform::Transform],
        control: &crate::control::Control,
    ) -> Result<(), String> {
        if let Some(source) = args.get("source") {
            let source = source
                .as_str()
                .filter(|v| ["original", "response"].contains(v))
                .ok_or("Choose original or response transfer reference.")?;
            if let Some(reset) = args.get("reset") {
                if !reset.is_boolean() {
                    return Err("Reset must be a boolean.".into());
                }
                if reset == true {
                    self.maps.clear("transfer");
                    self.maps.clear("transfer-preview");
                    if source == "original" {
                        self.transfer_original = None;
                    } else {
                        self.transfer_response = None;
                    }
                    self.transfer_enabled = false;
                }
            }
            if let Some(path) = args.get("path") {
                let plane = Plane::open(
                    Path::new(path.as_str().ok_or("Transfer path must be a string.")?),
                    shape,
                    primary_orientation,
                    transformations,
                    control,
                )?;
                self.restore_transfer(source, plane.path, shape, plane.values.as_ref().clone())?;
            }
        } else if args.get("path").is_some() || args.get("reset").is_some() {
            return Err("Choose original or response transfer reference.".into());
        }
        if let Some(enabled) = args.get("enabled") {
            let enabled = enabled
                .as_bool()
                .ok_or("Transfer enabled must be a boolean.")?;
            if enabled && (self.transfer_original.is_none() || self.transfer_response.is_none()) {
                return Err("Choose both transfer reference images first.".into());
            }
            self.transfer_enabled = enabled;
        }
        self.cache = None;
        Ok(())
    }
    pub fn restore_background(
        &mut self,
        path: String,
        shape: [usize; 2],
        values: Vec<f64>,
        enabled: bool,
    ) {
        self.run_dark = None;
        self.background = Some(Plane {
            path,
            shape,
            values: Arc::new(values),
        });
        self.background_enabled = enabled;
        self.cache = None;
    }
    pub fn restore_flat(
        &mut self,
        path: String,
        shape: [usize; 2],
        values: Vec<f64>,
        enabled: bool,
    ) -> Result<(), String> {
        if values.len() != shape[0] * shape[1] || values.iter().any(|v| !v.is_finite() || *v <= 0.0)
        {
            return Err("Invalid project flat-field response.".into());
        }
        self.flat = Some(Plane {
            path,
            shape,
            values: Arc::new(values),
        });
        self.flat_enabled = enabled;
        self.cache = None;
        Ok(())
    }
    pub fn details(&self) -> Value {
        json!({"imageBackground":{"filename":self.background.as_ref().map(|p|&p.path),"enabled":self.background_enabled,"scale":self.scale,"offset":self.offset,"poisson":self.background_poisson},"flatField":{"filename":self.flat.as_ref().map(|p|&p.path),"enabled":self.flat_enabled},"transfer":{"original":self.transfer_original.as_ref().map(|p|&p.path),"response":self.transfer_response.as_ref().map(|p|&p.path),"enabled":self.transfer_enabled},"corrections":self.corrections})
    }
    #[cfg(feature = "dioptrin")]
    pub(crate) fn clear_cache(&mut self) {
        self.cache = None;
    }
    pub(crate) fn cache_planes(&self) -> [Option<Arc<Vec<f64>>>; 4] {
        [
            self.background.as_ref().map(|p| p.values.clone()),
            self.flat.as_ref().map(|p| p.values.clone()),
            self.transfer_original.as_ref().map(|p| p.values.clone()),
            self.transfer_response.as_ref().map(|p| p.values.clone()),
        ]
    }
    pub fn background(
        &mut self,
        args: &Value,
        shape: [usize; 2],
        primary_orientation: &[crate::transform::Transform],
        transformations: &[crate::transform::Transform],
        control: &crate::control::Control,
    ) -> Result<(), String> {
        self.background_with_current(
            args,
            None,
            shape,
            primary_orientation,
            transformations,
            control,
        )
    }
    pub(crate) fn background_with_current(
        &mut self,
        args: &Value,
        current: Option<(String, [usize; 2], Arc<Vec<f64>>)>,
        shape: [usize; 2],
        primary_orientation: &[crate::transform::Transform],
        transformations: &[crate::transform::Transform],
        control: &crate::control::Control,
    ) -> Result<(), String> {
        let reset = args
            .get("reset")
            .map(|v| v.as_bool().ok_or("Reset must be a boolean."))
            .transpose()?
            .unwrap_or(false);
        let use_current = args
            .get("use_current")
            .map(|v| v.as_bool().ok_or("Use current image must be a boolean."))
            .transpose()?
            .unwrap_or(false);
        let enabled = args
            .get("enabled")
            .map(|v| v.as_bool().ok_or("Background enabled must be a boolean."))
            .transpose()?;
        let poisson = args
            .get("poisson")
            .map(|v| {
                v.as_bool()
                    .ok_or("Background counting noise must be a boolean.")
            })
            .transpose()?;
        let scale = args
            .get("scale")
            .map(|v| {
                v.as_f64()
                    .filter(|v| v.is_finite() && v.abs() <= 1e12)
                    .ok_or("Background scale/offset must be finite and within ±1e12.")
            })
            .transpose()?;
        let offset = args
            .get("offset")
            .map(|v| {
                v.as_f64()
                    .filter(|v| v.is_finite() && v.abs() <= 1e12)
                    .ok_or("Background scale/offset must be finite and within ±1e12.")
            })
            .transpose()?;
        let path = args.get("path").and_then(Value::as_str);
        if use_current && (reset || path.is_some()) {
            return Err("Cannot combine use_current with path or reset.".into());
        }
        if reset {
            self.run_dark = None;
            self.background = None;
            self.background_enabled = false;
        } else if use_current {
            let (label, current_shape, values) =
                current.ok_or("Load an image before setting it as background.")?;
            self.background = Some(Plane {
                path: label,
                shape: current_shape,
                values,
            });
            self.run_dark = None;
            self.background_enabled = enabled.unwrap_or(true);
        } else if let Some(path) = path {
            self.background = Some(Plane::open(
                Path::new(path),
                shape,
                primary_orientation,
                transformations,
                control,
            )?);
            self.run_dark = None;
            self.background_enabled = enabled.unwrap_or(true);
        } else if let Some(flag) = enabled {
            if flag && self.background.is_none() {
                return Err("Choose a background image first.".into());
            }
            self.background_enabled = flag;
        }
        if let Some(v) = poisson {
            self.background_poisson = v;
        }
        if let Some(v) = scale {
            self.scale = v;
        }
        if let Some(v) = offset {
            self.offset = v;
        }
        self.cache = None;
        Ok(())
    }
    pub fn flat_field(
        &mut self,
        args: &Value,
        shape: [usize; 2],
        primary_orientation: &[crate::transform::Transform],
        transformations: &[crate::transform::Transform],
        control: &crate::control::Control,
    ) -> Result<(), String> {
        let enabled = args
            .get("enabled")
            .map(|v| v.as_bool().ok_or("Flat field enabled must be a boolean."))
            .transpose()?
            .unwrap_or(true);
        let reset = args
            .get("reset")
            .map(|v| v.as_bool().ok_or("Reset must be a boolean."))
            .transpose()?
            .unwrap_or(false);
        if reset {
            self.maps.clear("flat");
            self.flat = None;
            self.flat_enabled = false;
        } else if !enabled {
            self.flat_enabled = false;
        } else {
            if let Some(path) = args.get("path").and_then(Value::as_str) {
                let mut plane = Plane::open(
                    Path::new(path),
                    shape,
                    primary_orientation,
                    transformations,
                    control,
                )?;
                let mean = plane.values.iter().sum::<f64>() / plane.values.len() as f64;
                let response: Vec<_> = plane
                    .values
                    .iter()
                    .map(|&v| {
                        let x = if mean != 0.0 { v / mean } else { v };
                        if x == 0.0 { 1.0 } else { x }
                    })
                    .collect();
                if response.iter().any(|v| !v.is_finite() || *v <= 0.0) {
                    return Err("Flat field must contain finite, positive response factors.".into());
                }
                plane.values = Arc::new(response);
                self.flat = Some(plane);
            }
            if self.flat.is_none() {
                return Err("Choose a flat-field image.".into());
            }
            self.flat_enabled = true;
        }
        self.cache = None;
        Ok(())
    }
    pub fn correction(&mut self, args: &Value, calibrated: bool) -> Result<(), String> {
        let kind = args["kind"]
            .as_str()
            .filter(|v| {
                [
                    "cbn",
                    "oiadac",
                    "plate",
                    "window",
                    "slab",
                    "cylinder",
                    "sphere",
                    "fluorescence",
                ]
                .contains(v)
            })
            .ok_or("Unsupported correction.")?;
        let enabled = args["enabled"]
            .as_bool()
            .ok_or("Correction enabled must be a boolean.")?;
        if enabled && !calibrated {
            return Err("Load an image and calibration first.".into());
        }
        let mut entry = self.corrections[kind].clone();
        if let Some(values) = args.get("parameters") {
            for (key, value) in values
                .as_object()
                .ok_or("Correction parameters must be an object.")?
            {
                // Legacy Qt/native projects supplied independent detector angles.
                // Calibrated physical geometry now owns these; discard on import.
                if kind == "oiadac" && ["tilt", "rotation"].contains(&key.as_str()) {
                    continue;
                }
                // Earlier window projects supplied independent window angles and
                // sample-to-window distance. Calibrated detector geometry now
                // positions and orients the window; discard legacy overrides.
                if kind == "window"
                    && ["window_tilt", "window_rotation", "distance"].contains(&key.as_str())
                {
                    continue;
                }
                let field = &entry["fields"][key];
                if field.is_null() {
                    return Err("Unknown correction parameter.".into());
                }
                let v = value
                    .as_f64()
                    .filter(|v| {
                        v.is_finite()
                            && *v >= field["min"].as_f64().unwrap()
                            && *v <= field["max"].as_f64().unwrap()
                    })
                    .ok_or_else(|| format!("Invalid correction parameter {key}."))?;
                entry["parameters"][key] = json!(v);
            }
        }
        if let Some(patch) = args.get("material") {
            if ![
                "plate",
                "window",
                "slab",
                "cylinder",
                "sphere",
                "fluorescence",
            ]
            .contains(&kind)
            {
                return Err(
                    "Material lookup is available for plate, window, slab, cylinder, sphere and fluorescence."
                        .into(),
                );
            }
            let patch = patch
                .as_object()
                .ok_or("Material settings must be an object.")?;
            for (key, value) in patch {
                if !["mode", "formula", "density"].contains(&key.as_str()) {
                    return Err("Unknown material setting.".into());
                }
                entry["material"][key] = value.clone();
            }
            validate_material(&entry["material"])?;
        }
        if let Some(patch) = args.get("container") {
            if kind != "cylinder" {
                return Err("A container wall is available for cylinder absorption.".into());
            }
            for (key, value) in patch
                .as_object()
                .ok_or("Container settings must be an object.")?
            {
                match key.as_str() {
                    "enabled" => {
                        if !value.is_boolean() {
                            return Err("Container enabled must be a boolean.".into());
                        }
                        entry["container"][key] = value.clone();
                    }
                    "material" => {
                        for (key, value) in value
                            .as_object()
                            .ok_or("Container material settings must be an object.")?
                        {
                            if !["mode", "formula", "density"].contains(&key.as_str()) {
                                return Err("Unknown container material setting.".into());
                            }
                            entry["container"]["material"][key] = value.clone();
                        }
                        validate_material(&entry["container"]["material"])?;
                    }
                    _ => return Err("Unknown container setting.".into()),
                }
            }
        }
        if kind == "cbn"
            && entry["parameters"]["small_cbn_seat_radius"].as_f64()
                > entry["parameters"]["large_cbn_seat_radius"].as_f64()
        {
            return Err("Small seat radius must not exceed large seat radius.".into());
        }
        if kind == "window" {
            let bulge = entry["parameters"]["bulge"].as_f64().unwrap();
            let width = entry["parameters"]["aperture_width"].as_f64().unwrap();
            let height = entry["parameters"]["aperture_height"].as_f64().unwrap();
            let corner_r = entry["parameters"]["corner_radius"].as_f64().unwrap();
            let detector_distance = entry["parameters"]["detector_distance"].as_f64().unwrap();
            let min_half = 0.5 * width.min(height);
            if corner_r > min_half {
                return Err(
                    "Corner radius must not exceed half of the smaller aperture dimension (reduce corner radius first).".into(),
                );
            }
            let area = width * height - (4.0 - std::f64::consts::PI) * corner_r * corner_r;
            let eq_radius = (area / std::f64::consts::PI).sqrt();
            if bulge.abs() > eq_radius {
                return Err(
                    "Center bulge magnitude must not exceed the equivalent aperture radius (reduce bulge first).".into(),
                );
            }
            if detector_distance + bulge < 0.0 {
                return Err(
                    "Negative center bulge bows toward the detector and cannot exceed the window-to-detector distance (increase window-to-detector distance first).".into(),
                );
            }
        }
        #[cfg(not(feature = "dioptrin"))]
        if enabled {
            return Err(
                "Absorption corrections require the optional Dioptrin geometry engine.".into(),
            );
        }
        entry["enabled"] = json!(enabled);
        self.corrections[kind] = entry;
        self.cache = None;
        Ok(())
    }
    fn resolve_materials(&mut self, geometry: &Geometry) -> Result<(), String> {
        for kind in [
            "plate",
            "window",
            "slab",
            "cylinder",
            "sphere",
            "fluorescence",
        ] {
            let entry = &mut self.corrections[kind];
            if entry["enabled"] == true && entry["material"]["mode"] == "formula" {
                let mu = material_mu(&entry["material"], geometry.wavelength)?;
                entry["parameters"]["absorption_coefficient"] = json!(mu);
            }
        }
        let cylinder = &mut self.corrections["cylinder"];
        if cylinder["enabled"] == true
            && cylinder["container"]["enabled"] == true
            && cylinder["parameters"]["wall_thickness"]
                .as_f64()
                .is_some_and(|v| v > 0.)
            && cylinder["container"]["material"]["mode"] == "formula"
        {
            cylinder["parameters"]["container_absorption_coefficient"] = json!(material_mu(
                &cylinder["container"]["material"],
                geometry.wavelength
            )?);
        }
        Ok(())
    }
    pub fn values(
        &mut self,
        image: &Image,
        generation: u64,
        geometry: &Geometry,
        polarization: f64,
        mask: Option<&Arc<Vec<u8>>>,
        control: &crate::control::Control,
    ) -> Result<Arc<Vec<f64>>, String> {
        #[cfg(not(feature = "dioptrin"))]
        let _ = (polarization, mask);
        if self
            .background
            .as_ref()
            .is_some_and(|p| p.shape != image.source_shape)
        {
            self.run_dark = None;
            self.background = None;
            self.background_enabled = false;
            self.cache = None;
        }
        if self
            .flat
            .as_ref()
            .is_some_and(|p| p.shape != image.source_shape)
        {
            self.flat = None;
            self.flat_enabled = false;
            self.cache = None;
        }
        if self
            .transfer_original
            .as_ref()
            .is_some_and(|p| p.shape != image.source_shape)
            || self
                .transfer_response
                .as_ref()
                .is_some_and(|p| p.shape != image.source_shape)
        {
            self.transfer_original = None;
            self.transfer_response = None;
            self.transfer_enabled = false;
            self.cache = None;
        }
        if !self.active_for_background(self.uses_background(image)) {
            self.cache = None;
            return Ok(image.values.clone());
        }
        control.check()?;
        self.resolve_materials(geometry)?;
        let geometry_active = self
            .corrections
            .as_object()
            .unwrap()
            .values()
            .any(|v| v["enabled"] == true);
        let fluorescence_on = self.fluorescence_enabled();
        let pol_bits = if fluorescence_on {
            polarization.to_bits()
        } else {
            0
        };
        let cached_mask = if fluorescence_on { mask.cloned() } else { None };
        let g = geometry_active.then(|| geometry.clone());
        if let Some(c) = &self.cache
            && c.generation == generation
            && c.geometry == g
            && c.factor == self.factor
            && c.polarization_bits == pol_bits
            && c.mask.as_deref() == cached_mask.as_deref()
        {
            return Ok(c.values.clone());
        }
        let n = image.values.len();
        let offset = self.offset;
        let bg_poisson = self.background_poisson;
        let factor = self.factor;
        let fused_final = !geometry_active;

        // Scope temporary correction planes so transformed background, input variance,
        // flat and transfer maps are dropped before geometry corrections allocate (L5).
        let (mut values, mut variance) = {
            let src = image.values.as_ref();
            let input_var = image.input_variance();
            let bg_plane: Option<(Arc<Vec<f64>>, f64)> = if self.uses_background(image)
                && let Some(background) = &self.background
            {
                let transformed = crate::transform::apply(
                    &background.values,
                    background.shape,
                    &image.transformations,
                    control,
                )?;
                Some((transformed, self.background_scale(image)))
            } else {
                None
            };
            let flat_plane = if self.flat_enabled {
                Some(self.flat_map(self.flat.as_ref().unwrap(), image, control)?)
            } else {
                None
            };
            let transfer_plane = if self.transfer_enabled {
                Some(self.transfer_map(image, control)?)
            } else {
                None
            };

            let bg_slice = bg_plane.as_ref().map(|(v, _)| v.as_slice());
            let bg_scale = bg_plane.as_ref().map_or(0.0, |(_, s)| *s);
            let flat_slice = flat_plane.as_deref().map(Vec::as_slice);
            let transfer_slice = transfer_plane.as_deref().map(Vec::as_slice);
            let input_var_slice = input_var.as_deref().map(Vec::as_slice);

            // Validate all active correction/variance plane lengths upfront so chunk
            // indexing cannot panic on malformed restored ProcessingWire state (M6).
            if input_var_slice.is_some_and(|s| s.len() != n)
                || bg_slice.is_some_and(|s| s.len() != n)
                || flat_slice.is_some_and(|s| s.len() != n)
                || transfer_slice.is_some_and(|s| s.len() != n)
            {
                return Err(
                    "Processing correction plane length does not match detector image.".into(),
                );
            }

            use std::mem::MaybeUninit;
            let mut values: Vec<f64> = Vec::with_capacity(n);
            let mut variance: Vec<f64> = Vec::with_capacity(n);
            let s2 = bg_scale * bg_scale;
            let f2 = factor * factor;
            let process_chunk = |start: usize,
                                 src_c: &[f64],
                                 val_c: &mut [MaybeUninit<f64>],
                                 var_c: &mut [MaybeUninit<f64>]|
             -> bool {
                let len = src_c.len();
                let mut nonfinite = false;
                for i in 0..len {
                    let s = src_c[i];
                    let mut v = s;
                    let mut vr = if let Some(iv) = input_var_slice {
                        iv[start + i]
                    } else {
                        s.max(0.0)
                    };
                    if let Some(bg) = bg_slice {
                        let b = bg[start + i];
                        v -= bg_scale * b + offset;
                        if bg_poisson {
                            vr += s2 * b.max(0.0);
                        }
                    }
                    if let Some(fl) = flat_slice {
                        let f = fl[start + i];
                        v /= f;
                        vr /= f * f;
                    }
                    if let Some(tr) = transfer_slice {
                        let g = tr[start + i];
                        v *= g;
                        vr *= g * g;
                    }
                    if fused_final {
                        if factor != 1.0 {
                            v *= factor;
                            vr *= f2;
                        }
                        nonfinite |= !v.is_finite() || !vr.is_finite();
                    }
                    val_c[i].write(v);
                    var_c[i].write(vr);
                }
                nonfinite
            };

            let nonfinite_fused = {
                let val_spare = &mut values.spare_capacity_mut()[..n];
                let var_spare = &mut variance.spare_capacity_mut()[..n];
                if n >= PROCESSING_PARALLEL_MIN {
                    crate::worker_pool::install(|| {
                        val_spare
                            .par_chunks_mut(PROCESSING_CHUNK_SIZE)
                            .zip(var_spare.par_chunks_mut(PROCESSING_CHUNK_SIZE))
                            .zip(src.par_chunks(PROCESSING_CHUNK_SIZE))
                            .enumerate()
                            .map(|(idx, ((val_c, var_c), src_c))| {
                                process_chunk(idx * PROCESSING_CHUNK_SIZE, src_c, val_c, var_c)
                            })
                            .reduce(|| false, |a, b| a || b)
                    })
                } else {
                    process_chunk(0, src, val_spare, var_spare)
                }
            };
            // SAFETY: every chunk covered by `par_chunks_mut` / `process_chunk`
            // writes every index `0..len` across the entire slice `0..n`.
            unsafe {
                values.set_len(n);
                variance.set_len(n);
            }
            if nonfinite_fused {
                return Err("Processing produced nonfinite intensities or variances; check correction parameters.".into());
            }
            (values, variance)
        };
        #[cfg(feature = "dioptrin")]
        if geometry_active {
            if fluorescence_on {
                let template =
                    self.fluorescence_template(image, geometry, polarization, control)?;
                if let Some((weights, active)) = crate::fluorescence::normalized_subtraction(
                    &template,
                    cached_mask.as_deref().map(Vec::as_slice),
                ) {
                    let mut active_sum = 0.0_f64;
                    for (&v, &flag) in values.iter().zip(active.iter()) {
                        if flag != 0 {
                            active_sum += v;
                        }
                    }
                    for (v, &w) in values.iter_mut().zip(weights.iter()) {
                        *v -= active_sum * w;
                    }
                }
            }
            for (kind, entry) in self.corrections.as_object().unwrap() {
                if entry["enabled"] != true || kind == "fluorescence" {
                    continue;
                }
                let factors = self.analytical_map(kind, entry, image, geometry, control)?;
                if n >= PROCESSING_PARALLEL_MIN {
                    crate::worker_pool::install(|| {
                        values
                            .par_chunks_mut(PROCESSING_CHUNK_SIZE)
                            .zip(variance.par_chunks_mut(PROCESSING_CHUNK_SIZE))
                            .zip(factors.par_chunks(PROCESSING_CHUNK_SIZE))
                            .for_each(|((vc, vrc), fc)| {
                                for ((v, var), &f) in vc.iter_mut().zip(vrc).zip(fc) {
                                    *v /= f;
                                    *var /= f * f;
                                }
                            });
                    });
                } else {
                    for ((v, var), factor) in
                        values.iter_mut().zip(&mut variance).zip(factors.iter())
                    {
                        *v /= factor;
                        *var /= factor * factor;
                    }
                }
            }
        }
        if !fused_final && scale_and_check_finite(&mut values, &mut variance, factor) {
            return Err("Processing produced nonfinite intensities or variances; check correction parameters.".into());
        }
        let values = Arc::new(values);
        self.cache = Some(Cached {
            generation,
            factor: self.factor,
            polarization_bits: pol_bits,
            mask: cached_mask,
            geometry: g,
            values: values.clone(),
            variance: Arc::new(variance),
        });
        Ok(values)
    }
}

/// I = (S - b B - o) g; V = (max(S,0) + b² max(B,0)) g².
/// Only original counting noise is stochastic; correction maps are fixed.
#[cfg(feature = "dioptrin")]
#[derive(Clone)]
pub(crate) struct SeriesProcessing {
    operations: Vec<SeriesOperation>,
    background: Option<Arc<Vec<f64>>>,
    scale: f64,
    offset: f64,
    background_poisson: bool,
    factor: f64,
}
#[cfg(feature = "dioptrin")]
#[derive(Clone)]
enum SeriesOperation {
    Divide(Arc<Vec<f64>>),
    Multiply(Arc<Vec<f64>>),
    SubtractNormalized {
        weights: Arc<Vec<f64>>,
        active: Arc<Vec<u8>>,
    },
}
#[cfg(feature = "dioptrin")]
impl SeriesProcessing {
    pub(crate) fn without_background(&self) -> Self {
        Self {
            operations: self.operations.clone(),
            background: None,
            scale: self.scale,
            offset: self.offset,
            background_poisson: self.background_poisson,
            factor: self.factor,
        }
    }
    pub(crate) fn background_plane(&self) -> Option<&Arc<Vec<f64>>> {
        self.background.as_ref()
    }
    pub fn apply(
        &self,
        values: &mut [f64],
        variance: Option<&mut Vec<f64>>,
        control: &crate::control::Control,
    ) -> Result<(), String> {
        let mut variance = variance;
        if let Some(v) = variance.as_mut() {
            v.resize(values.len(), 0.);
        }
        let subtract_idx = self
            .operations
            .iter()
            .position(|op| matches!(op, SeriesOperation::SubtractNormalized { .. }));
        if let Some(split) = subtract_idx {
            let SeriesOperation::SubtractNormalized { weights, active } = &self.operations[split]
            else {
                unreachable!();
            };
            let pre_ops = &self.operations[..split];
            let post_ops = &self.operations[split + 1..];
            let mut local_var = if variance.is_none() {
                Vec::new()
            } else {
                vec![0.0; values.len()]
            };
            let mut active_sum = 0.0_f64;
            for (i, value) in values.iter_mut().enumerate() {
                if i % 65536 == 0 {
                    control.check()?;
                }
                let mut var = value.max(0.);
                if let Some(background) = &self.background {
                    *value -= self.scale * background[i] + self.offset;
                    if self.background_poisson {
                        var += self.scale * self.scale * background[i].max(0.);
                    }
                }
                for operation in pre_ops {
                    match operation {
                        SeriesOperation::Divide(factors) => {
                            *value /= factors[i];
                            var /= factors[i] * factors[i];
                        }
                        SeriesOperation::Multiply(factors) => {
                            *value *= factors[i];
                            var *= factors[i] * factors[i];
                        }
                        SeriesOperation::SubtractNormalized { .. } => {}
                    }
                }
                if active[i] != 0 {
                    active_sum += *value;
                }
                if !local_var.is_empty() {
                    local_var[i] = var;
                }
            }
            for (i, value) in values.iter_mut().enumerate() {
                if i % 65536 == 0 {
                    control.check()?;
                }
                let mut var = if !local_var.is_empty() {
                    local_var[i]
                } else {
                    0.0
                };
                *value -= active_sum * weights[i];
                for operation in post_ops {
                    match operation {
                        SeriesOperation::Divide(factors) => {
                            *value /= factors[i];
                            var /= factors[i] * factors[i];
                        }
                        SeriesOperation::Multiply(factors) => {
                            *value *= factors[i];
                            var *= factors[i] * factors[i];
                        }
                        SeriesOperation::SubtractNormalized {
                            weights: w2,
                            active: _,
                        } => {
                            *value -= active_sum * w2[i];
                        }
                    }
                }
                if self.factor != 1. {
                    *value *= self.factor;
                    var *= self.factor * self.factor;
                }
                if !value.is_finite() || !var.is_finite() {
                    return Err("Processing produced nonfinite intensities or variances; check correction parameters.".into());
                }
                if let Some(v) = variance.as_mut() {
                    v[i] = var;
                }
            }
            return Ok(());
        }
        for (i, value) in values.iter_mut().enumerate() {
            if i % 65536 == 0 {
                control.check()?;
            }
            let mut var = value.max(0.);
            if let Some(background) = &self.background {
                *value -= self.scale * background[i] + self.offset;
                if self.background_poisson {
                    var += self.scale * self.scale * background[i].max(0.);
                }
            }
            for operation in &self.operations {
                match operation {
                    SeriesOperation::Divide(factors) => {
                        *value /= factors[i];
                        var /= factors[i] * factors[i];
                    }
                    SeriesOperation::Multiply(factors) => {
                        *value *= factors[i];
                        var *= factors[i] * factors[i];
                    }
                    SeriesOperation::SubtractNormalized { .. } => {}
                }
            }
            if self.factor != 1. {
                *value *= self.factor;
                var *= self.factor * self.factor;
            }
            if !value.is_finite() || !var.is_finite() {
                return Err("Processing produced nonfinite intensities or variances; check correction parameters.".into());
            }
            if let Some(v) = variance.as_mut() {
                v[i] = var;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "dioptrin"))]
mod series_tests {
    use super::*;

    #[test]
    fn prepared_operations_preserve_pixel_bits_and_variances_for_all_corrections() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("raw.h5");
        let shape = [24, 32];
        let n = shape[0] * shape[1];
        let file = hdf5::File::create(&path).unwrap();
        file.new_dataset::<u32>()
            .shape(shape)
            .create("counts")
            .unwrap()
            .write_raw(&(0..n).map(|i| (i % 97) as u32).collect::<Vec<_>>())
            .unwrap();
        drop(file);
        let image = Image::open(&path, &json!({"dataset":"/counts"})).unwrap();
        let (geometry, _) = Geometry::manual(&json!({"dist":0.15,"poni1":0.0012,"poni2":0.0016,
            "rot1":0.01,"rot2":-0.02,"rot3":0.,"pixel1":0.0001,"pixel2":0.0001,"wavelength":0.5e-10,"polarization_factor":0.965})).unwrap();
        let control = crate::control::Control::default();
        let sample_mask = Arc::new((0..n).map(|i| u8::from(i % 7 == 0)).collect::<Vec<u8>>());
        for kind in [
            "none",
            "cbn",
            "oiadac",
            "plate",
            "window",
            "slab",
            "cylinder",
            "sphere",
            "fluorescence",
        ] {
            let mut processing = Processing::default();
            processing.restore_background(
                "background".into(),
                shape,
                (0..n).map(|i| 80. + (i % 19) as f64).collect(),
                true,
            );
            processing.scale = 1.3;
            processing.offset = -2.4;
            processing
                .restore_flat(
                    "flat".into(),
                    shape,
                    (0..n).map(|i| 0.8 + (i % 13) as f64 / 30.).collect(),
                    true,
                )
                .unwrap();
            processing
                .restore_transfer("original", "original".into(), shape, vec![1.7; n])
                .unwrap();
            processing
                .restore_transfer("response", "response".into(), shape, vec![0.9; n])
                .unwrap();
            processing.transfer_enabled = true;
            if kind != "none" {
                processing
                    .correction(&json!({"kind":kind,"enabled":true}), true)
                    .unwrap();
            }
            for noise in [false, true] {
                for factor in [-0.7, 0., 1.3] {
                    processing.background_poisson = noise;
                    processing.factor = factor;
                    processing.cache = None;
                    let prepared = processing
                        .series_snapshot(
                            &image,
                            &geometry,
                            0.965,
                            Some(sample_mask.as_slice()),
                            &control,
                        )
                        .unwrap();
                    if kind != "none" {
                        let map = processing
                            .preview_map(kind, &image, &geometry, 0.965, &control)
                            .unwrap();
                        let again = processing
                            .preview_map(kind, &image, &geometry, 0.965, &control)
                            .unwrap();
                        assert!(Arc::ptr_eq(&map, &again), "{kind} Plot rebuilt its map");
                        if kind == "fluorescence" {
                            assert!(
                                prepared.operations.iter().any(|op| matches!(
                                    op,
                                    SeriesOperation::SubtractNormalized { .. }
                                )),
                                "Missing fluorescence normalized subtraction"
                            );
                        } else {
                            let Some(SeriesOperation::Divide(snapshot)) =
                                prepared.operations.last()
                            else {
                                panic!("Missing analytical divisor");
                            };
                            assert!(
                                Arc::ptr_eq(&map, snapshot),
                                "{kind} snapshot and Plot use different maps"
                            );
                        }
                        let first = processing
                            .preview_raster(kind, &image, map.clone(), "percentile", 2.5, &control)
                            .unwrap();
                        let second = processing
                            .preview_raster(kind, &image, map, "percentile", 2.5, &control)
                            .unwrap();
                        assert!(
                            Arc::ptr_eq(&first.buffer.bytes, &second.buffer.bytes),
                            "{kind} Plot rebuilt display bytes"
                        );
                    }
                    let expected = processing
                        .values(&image, 1, &geometry, 0.965, Some(&sample_mask), &control)
                        .unwrap();
                    let expected_var = processing.variance().unwrap();
                    let mut actual = image.values.as_ref().clone();
                    let mut variance = vec![];
                    prepared
                        .apply(&mut actual, Some(&mut variance), &control)
                        .unwrap();
                    for (actual, reference) in actual
                        .iter()
                        .zip(expected.iter())
                        .chain(variance.iter().zip(expected_var.iter()))
                    {
                        assert_eq!(
                            actual.to_bits(),
                            reference.to_bits(),
                            "{kind}: {actual} != {reference}"
                        );
                    }
                }
            }
        }
    }
}
fn validate_material(material: &Value) -> Result<(), String> {
    if !material["mode"]
        .as_str()
        .is_some_and(|v| ["manual", "formula"].contains(&v))
    {
        return Err("Choose manual attenuation or formula and density.".into());
    }
    if !material["formula"]
        .as_str()
        .is_some_and(|v| !v.trim().is_empty() && v.len() <= 256)
    {
        return Err("Enter a material formula or name (up to 256 characters).".into());
    }
    if !material["density"]
        .as_f64()
        .is_some_and(|v| v.is_finite() && (0.0..=100_000.).contains(&v))
    {
        return Err("Density must be finite and between 0 and 100000 g/cm³; zero uses the material database.".into());
    }
    Ok(())
}
pub(crate) fn xray_db() -> Result<&'static xraydb::XrayDb, String> {
    static DB: std::sync::OnceLock<Result<xraydb::XrayDb, String>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        xraydb::XrayDb::load_uncompressed(include_bytes!("../data/attenuation.bin"))
            .map_err(|e| format!("Could not load embedded X-ray reference data: {e}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}
fn material_mu(material: &Value, wavelength: f64) -> Result<f64, String> {
    validate_material(material)?;
    let energy = (6.626_070_15e-34 * 299_792_458. / 1.602_176_634e-19) / wavelength;
    let (low, high) = xraydb::XrayDb::elam_energy_range();
    if !energy.is_finite() || !(low..=high).contains(&energy) {
        return Err(format!(
            "Material attenuation requires photon energy from {low} to {high} eV; check the calibration wavelength."
        ));
    }
    let db = xray_db()?;
    let density = material["density"].as_f64().unwrap();
    let mu = db
        .material_mu_named_at(
            material["formula"].as_str().unwrap().trim(),
            energy,
            xraydb::CrossSectionKind::Total,
            (density > 0.).then_some(density),
        )
        .map_err(|e| format!("Material attenuation: {e}"))?
        / 10.;
    if !mu.is_finite() || !(0.0..=1e6).contains(&mu) {
        return Err("Calculated material attenuation is outside the supported range.".into());
    }
    Ok(mu)
}
#[cfg(all(test, feature = "dioptrin"))]
fn absorption(kind: &str, p: &Value, tth: f64, azi: f64) -> f64 {
    let n = |key: &str| p[key].as_f64().unwrap();
    if kind == "plate" || kind == "slab" {
        let thickness = n("thickness");
        let mu = n("absorption_coefficient");
        if thickness == 0.0 || mu == 0.0 {
            return 1.0;
        }
        let tilt = n(&format!("{kind}_tilt")).to_radians();
        let rotation = n(&format!("{kind}_rotation")).to_radians();
        let cosine = (tilt.cos() * tth.cos() + tilt.sin() * tth.sin() * (azi - rotation).cos())
            .abs()
            .max(1e-10);
        let outgoing = mu / cosine;
        if kind == "plate" {
            return (-outgoing * thickness).exp();
        }
        let incident = mu / tilt.cos().abs().max(1e-10);
        let difference = (outgoing - incident).abs() * thickness;
        let ratio = if difference == 0.0 {
            1.0
        } else {
            -(-difference).exp_m1() / difference
        };
        thickness * (-incident.min(outgoing) * thickness).exp() * ratio
    } else {
        let diam = n("diamond_thickness");
        let ds = n("seat_thickness");
        let mut r1 = n("small_cbn_seat_radius");
        let mut r2 = n("large_cbn_seat_radius");
        let tilt = -n("tilt").to_radians();
        let rotation = n("tilt_rotation").to_radians() + std::f64::consts::FRAC_PI_2;
        let offset = n("center_offset");
        let angle = n("center_offset_angle").to_radians();
        if offset != 0.0 {
            let beta =
                azi - (offset * (std::f64::consts::PI - (azi + angle)).sin() / r1).asin() + angle;
            r1 = (r1 * r1 + offset * offset - 2.0 * r1 * offset * beta.cos()).sqrt();
            r2 = (r2 * r2 + offset * offset - 2.0 * r2 * offset * beta.cos()).sqrt();
        }
        let dot = tilt.cos() * tth.cos() + rotation.sin() * tilt.sin() * azi.cos() * tth.sin()
            - rotation.cos() * tilt.sin() * azi.sin() * tth.sin();
        let tt = dot.clamp(-1.0, 1.0).acos();
        let ts1 = (r1 / diam).atan();
        let ts2 = (r2 / (diam + ds)).atan();
        let seat = if tt >= ts2 {
            ds / tt.cos()
        } else if tt > ts1 && tt < ts2 {
            let alpha = std::f64::consts::FRAC_PI_2 - ((r2 - r1) / ds).atan();
            let gamma = std::f64::consts::PI - (alpha + tt + std::f64::consts::FRAC_PI_2);
            (diam * tt.tan() - r1) * alpha.sin() / gamma.sin()
        } else {
            0.0
        };
        (-diam / tt.cos() / n("diamond_abs_length")).exp() * (-seat / n("cbn_abs_length")).exp()
    }
}

#[cfg(all(test, feature = "dioptrin"))]
mod tests {
    use super::*;
    #[test]
    fn optimized_analytical_maps_preserve_the_scalar_reference_bits() {
        let defaults = Processing::default();
        let mut cases: Vec<_> = ["cbn", "plate", "slab"]
            .into_iter()
            .map(|kind| (kind, defaults.corrections[kind]["parameters"].clone()))
            .collect();
        for kind in ["cbn", "plate", "slab"] {
            let mut p = defaults.corrections[kind]["parameters"].clone();
            if kind == "cbn" {
                p["tilt"] = json!(7.);
                p["tilt_rotation"] = json!(31.);
                p["center_offset"] = json!(0.02);
                p["center_offset_angle"] = json!(45.);
            } else {
                p[format!("{kind}_tilt")] = json!(12.);
                p[format!("{kind}_rotation")] = json!(27.);
            }
            cases.push((kind, p));
        }
        let tth: Vec<_> = (0..4096).map(|i| i as f64 / 4096. * 1.1).collect();
        let azi: Vec<_> = (0..4096)
            .map(|i| (i % 67) as f64 / 67. * std::f64::consts::TAU - std::f64::consts::PI)
            .collect();
        for (kind, p) in cases {
            let map = crate::analytical_absorption::build(
                kind,
                &p,
                &tth,
                &azi,
                &crate::control::Control::default(),
            )
            .unwrap();
            for (i, &v) in map.iter().enumerate() {
                assert_eq!(
                    v.to_bits(),
                    absorption(kind, &p, tth[i], azi[i]).to_bits(),
                    "{kind} pixel {i}"
                );
            }
        }
    }
    #[test]
    fn development_handoffs_discard_legacy_detector_angle_fields() {
        let mut saved = serde_json::to_value(Processing::default()).unwrap();
        for section in ["parameters", "fields"] {
            saved["corrections"]["oiadac"][section]["tilt"] = json!(23.);
            saved["corrections"]["oiadac"][section]["rotation"] = json!(71.);
        }
        let restored: Processing = serde_json::from_value(saved).unwrap();
        for section in ["parameters", "fields"] {
            assert_eq!(
                restored.corrections["oiadac"][section]
                    .as_object()
                    .unwrap()
                    .len(),
                2
            );
        }
    }
    #[test]
    fn slab_equal_path_limit_is_stable_and_zero_absorption_matches_reference() {
        let mut p =
            json!({"thickness":0.2,"absorption_coefficient":3.,"slab_tilt":0.,"slab_rotation":0.});
        let expected = 0.2 * (-0.6f64).exp();
        for angle in [0., 1e-10, 1e-8] {
            assert!((absorption("slab", &p, angle, 0.5) - expected).abs() < 1e-15);
        }
        p["absorption_coefficient"] = json!(0.);
        assert_eq!(absorption("slab", &p, 0.5, 0.3), 1.);
        p["absorption_coefficient"] = json!(3.);
        p["thickness"] = json!(0.);
        assert_eq!(absorption("slab", &p, 0.5, 0.3), 1.);
    }
    #[test]
    fn curved_window_follows_calibrated_detector_position_orientation_and_spherical_cap() {
        let control = crate::control::Control::default();
        let shape = [21, 25];
        let geometry = Geometry {
            dist: 0.25,
            poni1: 0.06,
            poni2: 0.17,
            rot1: 0.23,
            rot2: -0.17,
            rot3: 0.41,
            pixel1: 0.01,
            pixel2: 0.01,
            ..Default::default()
        };
        let native = geometry.native_geometry(shape).unwrap();
        let tth = native.calc_tth_all();
        let azi = native.calc_azimuth_all();

        // 1. Flat detector-mounted window (bulge = 0) must match a flat plate parallel to the
        //    calibrated detector plane across arbitrary rot1, rot2, rot3 and off-center PONI.
        let (sr1, cr1) = geometry.rot1.sin_cos();
        let (sr2, cr2) = geometry.rot2.sin_cos();
        let (sr3, cr3) = geometry.rot3.sin_cos();
        let nx = -(cr1 * cr3 * sr2 + sr1 * sr3);
        let ny = cr3 * sr1 - cr1 * sr2 * sr3;
        let nz = cr1 * cr2;
        let det_tilt_deg = nx.hypot(ny).atan2(nz).to_degrees();
        let det_rot_deg = nx.atan2(ny).to_degrees();
        let flat_win = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 15.0, "aperture_width": 430.0, "aperture_height": 430.0,
            "corner_radius": 50.0, "bulge": 0.0
        });
        let plate = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "plate_tilt": det_tilt_deg, "plate_rotation": det_rot_deg
        });
        let w_flat =
            crate::analytical_absorption::build_window(&flat_win, &geometry, shape, &control)
                .unwrap();
        let w_plate =
            crate::analytical_absorption::build("plate", &plate, &tth, &azi, &control).unwrap();
        for (a, b) in w_flat.iter().zip(&w_plate) {
            assert!((a - b).abs() < 1e-13, "flat window {a} != plate {b}");
        }

        // 2. Independent 3D sample-frame ray-tracer check for tilted, off-center, rotated detector
        //    with nonzero window-to-detector distance and both positive and negative bulges.
        let rotate_to_sample = |[p1, p2, p3]: [f64; 3]| -> [f64; 3] {
            [
                p1 * cr2 * cr3 + p2 * (cr3 * sr1 * sr2 - cr1 * sr3)
                    - p3 * (cr1 * cr3 * sr2 + sr1 * sr3),
                p1 * cr2 * sr3 + p2 * (cr1 * cr3 + sr1 * sr2 * sr3)
                    - p3 * (-(cr3 * sr1) + cr1 * sr2 * sr3),
                p1 * sr2 - p2 * cr2 * sr1 + p3 * cr1 * cr2,
            ]
        };
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let norm = |a: [f64; 3]| dot(a, a).sqrt();
        let det_cy = 0.5 * shape[0] as f64 * geometry.pixel1;
        let det_cx = 0.5 * shape[1] as f64 * geometry.pixel2;
        for (det_offset, bulge, corner_r) in [
            (25.0_f64, 14.0_f64, 40.0_f64),
            (30.0_f64, -18.0_f64, 60.0_f64),
            (10.0_f64, 1e-7_f64, 50.0_f64),
        ] {
            let params = json!({
                "thickness": 0.5, "absorption_coefficient": 1.28,
                "detector_distance": det_offset,
                "aperture_width": 220.0, "aperture_height": 180.0,
                "corner_radius": corner_r, "bulge": bulge
            });
            let actual =
                crate::analytical_absorption::build_window(&params, &geometry, shape, &control)
                    .unwrap();
            let half_w = 110.0;
            let half_h = 90.0;
            let area = 4.0 * half_w * half_h - (4.0 - std::f64::consts::PI) * corner_r * corner_r;
            let eq_r = (area / std::f64::consts::PI).sqrt();
            let rc = (eq_r * eq_r + bulge * bulge) / (2.0 * bulge.abs());
            let w_rim = geometry.dist * 1000.0 - det_offset;
            let wc = w_rim + (eq_r * eq_r - bulge * bulge) / (2.0 * bulge);
            let sign = bulge.signum();
            let c_det = [
                (det_cy - geometry.poni1) * 1000.0,
                (det_cx - geometry.poni2) * 1000.0,
                wc,
            ];
            let c_sample = rotate_to_sample(c_det);
            let e_v = rotate_to_sample([1.0, 0.0, 0.0]);
            let e_u = rotate_to_sample([0.0, 1.0, 0.0]);
            let e_w = rotate_to_sample([0.0, 0.0, 1.0]);
            let w0_sample = rotate_to_sample([
                (det_cy - geometry.poni1) * 1000.0,
                (det_cx - geometry.poni2) * 1000.0,
                w_rim,
            ]);
            for row in 0..shape[0] {
                for col in 0..shape[1] {
                    let p_det = [
                        ((row as f64 + 0.5) * geometry.pixel1 - geometry.poni1) * 1000.0,
                        ((col as f64 + 0.5) * geometry.pixel2 - geometry.poni2) * 1000.0,
                        geometry.dist * 1000.0,
                    ];
                    let p_s = rotate_to_sample(p_det);
                    let len = norm(p_s);
                    let k = [p_s[0] / len, p_s[1] / len, p_s[2] / len];
                    let flat_cos = dot(k, e_w).abs().max(1e-10);
                    let expected_cos = if bulge.abs() < 1e-5 {
                        // Tiny-bulge check: verify smooth convergence to flat without cancellation.
                        flat_cos
                    } else {
                        let b_term = dot(c_sample, k);
                        let disc = b_term * b_term - (dot(c_sample, c_sample) - rc * rc);
                        if disc > 0.0 {
                            let t_hit = b_term - sign * disc.sqrt();
                            let hit = [k[0] * t_hit, k[1] * t_hit, k[2] * t_hit];
                            let rel_c = [
                                hit[0] - c_sample[0],
                                hit[1] - c_sample[1],
                                hit[2] - c_sample[2],
                            ];
                            let rel_w = [
                                hit[0] - w0_sample[0],
                                hit[1] - w0_sample[1],
                                hit[2] - w0_sample[2],
                            ];
                            let u = dot(rel_w, e_u);
                            let v = dot(rel_w, e_v);
                            let qx = (u.abs() - (half_w - corner_r)).max(0.0);
                            let qy = (v.abs() - (half_h - corner_r)).max(0.0);
                            if t_hit > 0.0
                                && sign
                                    * dot(
                                        [
                                            c_sample[0] - hit[0],
                                            c_sample[1] - hit[1],
                                            c_sample[2] - hit[2],
                                        ],
                                        e_w,
                                    )
                                    >= -1e-9
                                && u.abs() <= half_w
                                && v.abs() <= half_h
                                && qx.hypot(qy) <= corner_r + 1e-12
                            {
                                (dot(k, rel_c) / rc).abs().max(1e-10)
                            } else {
                                flat_cos
                            }
                        } else {
                            flat_cos
                        }
                    };
                    let expected = (-1.28 * 0.5 / expected_cos).max(-30.0).exp();
                    let got = actual[row * shape[1] + col];
                    let tol = if bulge.abs() < 1e-5 { 1e-8 } else { 1e-11 };
                    assert!(
                        (got - expected).abs() < tol,
                        "bulge={bulge} ({row},{col}): got {got}, expected {expected}"
                    );
                }
            }
        }

        // 3. Positive bulge increases oblique path; negative bulge decreases it; rounded square has
        //    larger equivalent radius than inscribed circle.
        let centered_shape = [1, 11];
        let centered_geom = Geometry {
            dist: 0.27,
            poni1: 0.01,
            poni2: 0.11,
            pixel1: 0.02,
            pixel2: 0.02,
            ..Default::default()
        };
        let pos_win = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 20.0, "aperture_width": 430.0, "aperture_height": 430.0,
            "corner_radius": 215.0, "bulge": 12.0
        });
        let neg_win = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 20.0, "aperture_width": 430.0, "aperture_height": 430.0,
            "corner_radius": 215.0, "bulge": -12.0
        });
        let rounded_rect = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 20.0, "aperture_width": 430.0, "aperture_height": 430.0,
            "corner_radius": 50.0, "bulge": 12.0
        });
        let flat_centered = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 20.0, "aperture_width": 430.0, "aperture_height": 430.0,
            "corner_radius": 215.0, "bulge": 0.0
        });
        let m_pos = crate::analytical_absorption::build_window(
            &pos_win,
            &centered_geom,
            centered_shape,
            &control,
        )
        .unwrap();
        let m_rounded = crate::analytical_absorption::build_window(
            &rounded_rect,
            &centered_geom,
            centered_shape,
            &control,
        )
        .unwrap();
        let m_flat = crate::analytical_absorption::build_window(
            &flat_centered,
            &centered_geom,
            centered_shape,
            &control,
        )
        .unwrap();
        let m_neg = crate::analytical_absorption::build_window(
            &neg_win,
            &centered_geom,
            centered_shape,
            &control,
        )
        .unwrap();
        // Center pixel (col = 5) is at the exact detector center and PONI -> normal incidence.
        assert!((m_pos[5] - (-1.28 * 0.5_f64).exp()).abs() < 1e-15);
        // Edge pixel (col = 10) sees oblique incidence ordered pos < rounded < flat < neg.
        assert!(m_pos[10] < m_rounded[10] && m_rounded[10] < m_flat[10] && m_flat[10] < m_neg[10]);

        // 4. Concentric negative bulge (sample at sphere center: w_rim = Rc - |w0|, centered PONI)
        //    gives normal incidence everywhere inside the circular aperture.
        let r = 200.0_f64;
        let w0 = -50.0_f64;
        let rc = (r * r + w0 * w0) / (2.0 * w0.abs());
        let w_rim = rc - w0.abs();
        let det_offset = 60.0_f64;
        let concentric_geom = Geometry {
            dist: (w_rim + det_offset) / 1000.0,
            poni1: 0.05,
            poni2: 0.05,
            pixel1: 0.02,
            pixel2: 0.02,
            rot1: 0.3,
            rot2: -0.2,
            rot3: 0.5,
            ..Default::default()
        };
        let concentric = json!({
            "thickness": 0.5, "absorption_coefficient": 1.0,
            "detector_distance": det_offset,
            "aperture_width": 2.0 * r, "aperture_height": 2.0 * r,
            "corner_radius": r, "bulge": w0
        });
        let expected_normal = (-0.5_f64).exp();
        let vals = crate::analytical_absorption::build_window(
            &concentric,
            &concentric_geom,
            [5, 5],
            &control,
        )
        .unwrap();
        for v in vals {
            assert!((v - expected_normal).abs() < 1e-12);
        }

        // 5. Rigid calibration rotation around the sample leaves the detector-frame map unchanged,
        //    while transforming a physical detector moves each pixel's transmission with it.
        let mut rotated_geom = geometry.clone();
        rotated_geom.rot1 += 0.15;
        rotated_geom.rot2 -= 0.09;
        rotated_geom.rot3 += 0.33;
        let curved_win = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 15.0, "aperture_width": 260.0, "aperture_height": 180.0,
            "corner_radius": 30.0, "bulge": 12.0
        });
        let before_rot =
            crate::analytical_absorption::build_window(&curved_win, &geometry, shape, &control)
                .unwrap();
        let after_rot =
            crate::analytical_absorption::build_window(&curved_win, &rotated_geom, shape, &control)
                .unwrap();
        assert_eq!(before_rot, after_rot);

        {
            use dioptrin::detector::{Detector, DetectorTransform, PixelMap};
            let base_shape = [6, 8];
            let mut corners = Vec::with_capacity(base_shape[0] * base_shape[1]);
            for row in 0..base_shape[0] {
                for col in 0..base_shape[1] {
                    corners.push([[0., 0.], [1., 0.], [1., 1.], [0., 1.]].map(|[dy, dx]| {
                        // Add a slight non-flat z step and module gap to exercise anchor bounds.
                        let y = (row as f64 + dy + if row >= 3 { 0.5 } else { 0.0 }) * 0.01;
                        let x = (col as f64 + dx) * 0.01;
                        let z = if col >= 4 { -0.015 } else { 0.0 };
                        [z, y, x]
                    }));
                }
            }
            let mut det = Detector::custom(0.01, 0.01);
            det.max_shape = Some(base_shape);
            det.map = PixelMap::Corners {
                shape: base_shape,
                values: Arc::new(corners),
            };
            let base_geom = Geometry {
                dist: 0.2,
                poni1: 0.02,
                poni2: 0.05,
                detector: Some(Arc::new(det.clone())),
                ..Default::default()
            };
            assert!(
                (crate::analytical_absorption::detector_front_distance_mm(&base_geom, base_shape)
                    - 185.0)
                    .abs()
                    < 1e-12
            );
            let base_map = crate::analytical_absorption::build_window(
                &curved_win,
                &base_geom,
                base_shape,
                &control,
            )
            .unwrap();
            let transformed_det = det.transformed(DetectorTransform::Left).unwrap();
            let t_shape = transformed_det.max_shape.unwrap();
            let t_geom = Geometry {
                detector: Some(Arc::new(transformed_det)),
                ..base_geom.clone()
            };
            let t_map =
                crate::analytical_absorption::build_window(&curved_win, &t_geom, t_shape, &control)
                    .unwrap();
            let expected_t = crate::transform::apply(
                &Arc::new(base_map),
                base_shape,
                &[crate::transform::Transform::LeftArray],
                &control,
            )
            .unwrap();
            for (a, b) in t_map.iter().zip(expected_t.iter()) {
                assert!((a - b).abs() < 1e-14);
            }
        }

        // 6. Parameter validation rejects impossible apertures, caps, and windows behind the
        //    detector or behind the sample without mutating state.
        let mut proc = Processing::default();
        let before = proc.corrections["window"].clone();
        assert!(proc
            .correction(
                &json!({"kind":"window","enabled":true,"parameters":{"aperture_width":200.0,"aperture_height":200.0,"corner_radius":120.0}}),
                true
            )
            .is_err());
        assert_eq!(proc.corrections["window"], before);
        let mut proc = Processing::default();
        assert!(proc
            .correction(
                &json!({"kind":"window","enabled":true,"parameters":{"aperture_width":200.0,"aperture_height":200.0,"corner_radius":100.0,"bulge":120.0}}),
                true
            )
            .is_err());
        // Negative bulge bowing behind the detector plane is rejected.
        let mut proc = Processing::default();
        assert!(proc
            .correction(
                &json!({"kind":"window","enabled":true,"parameters":{"detector_distance":5.0,"bulge":-10.0}}),
                true
            )
            .is_err());
        // Window rim or apex behind the sample is rejected against calibrated detector distance.
        assert!(
            crate::analytical_absorption::build_window(
                &json!({
                    "thickness": 0.5, "absorption_coefficient": 1.28,
                    "detector_distance": 260.0, "aperture_width": 400.0, "aperture_height": 400.0,
                    "corner_radius": 50.0, "bulge": 0.0
                }),
                &geometry,
                shape,
                &control,
            )
            .is_err()
        );
        assert!(
            crate::analytical_absorption::build_window(
                &json!({
                    "thickness": 0.5, "absorption_coefficient": 1.28,
                    "detector_distance": 240.0, "aperture_width": 400.0, "aperture_height": 400.0,
                    "corner_radius": 50.0, "bulge": 15.0
                }),
                &geometry,
                shape,
                &control,
            )
            .is_err()
        );

        // 7. Deserializing legacy Processing without "window" or with legacy window angle/distance
        //    fields migrates cleanly.
        let mut legacy = serde_json::to_value(Processing::default()).unwrap();
        legacy["corrections"]
            .as_object_mut()
            .unwrap()
            .remove("window");
        let mut restored: Processing = serde_json::from_value(legacy).unwrap();
        assert!(restored.corrections["window"].is_object());
        assert!(
            restored
                .correction(&json!({"kind": "window", "enabled": true}), true)
                .is_ok()
        );

        let mut legacy_fields = serde_json::to_value(Processing::default()).unwrap();
        for section in ["parameters", "fields"] {
            let map = legacy_fields["corrections"]["window"][section]
                .as_object_mut()
                .unwrap();
            map.remove("detector_distance");
            map.insert("distance".into(), json!(250.0));
            map.insert("window_tilt".into(), json!(12.0));
            map.insert("window_rotation".into(), json!(33.0));
        }
        legacy_fields["corrections"]["window"]["parameters"]["bulge"] = json!(-15.0);
        let restored: Processing = serde_json::from_value(legacy_fields).unwrap();
        let params = restored.corrections["window"]["parameters"]
            .as_object()
            .unwrap();
        assert_eq!(params.len(), 7);
        assert!(params.get("distance").is_none());
        assert!(params.get("window_tilt").is_none());
        assert!(params.get("window_rotation").is_none());
        assert_eq!(params["detector_distance"], json!(15.0));

        // 8. Grazing incidence inside a strongly curved window remains finite and strictly positive.
        let grazing_geom = Geometry {
            dist: 0.25,
            poni1: 0.005,
            poni2: 0.005,
            pixel1: 0.01,
            pixel2: 0.01,
            ..Default::default()
        };
        let grazing_win = json!({
            "thickness": 0.5, "absorption_coefficient": 1.28,
            "detector_distance": 0.0, "aperture_width": 430.0, "aperture_height": 430.0,
            "corner_radius": 0.0, "bulge": 240.0
        });
        let radius = (430.0_f64 * 430.0 / std::f64::consts::PI).sqrt();
        let rc = (radius * radius + 240.0 * 240.0) / 480.0;
        let dc = 250.0 + (radius * radius - 240.0 * 240.0) / 480.0;
        let tangent_r_m = ((rc / dc).asin() - 1e-7).tan() * 0.25;
        let tangent_geom = Geometry {
            dist: 0.25,
            poni1: 0.005,
            poni2: 0.005 - tangent_r_m,
            pixel1: 0.01,
            pixel2: 0.01,
            ..grazing_geom
        };
        let t_grazing = crate::analytical_absorption::build_window(
            &grazing_win,
            &tangent_geom,
            [1, 1],
            &control,
        )
        .unwrap()[0];
        assert!(t_grazing.is_finite() && t_grazing > 0.0 && (t_grazing * t_grazing) > 0.0);
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    fn test_image(dir: &Path, name: &str, fill: f64) -> (std::path::PathBuf, Image) {
        let path = dir.join(name);
        let shape = [6, 8];
        let n = shape[0] * shape[1];
        let file = hdf5::File::create(&path).unwrap();
        file.new_dataset::<f64>()
            .shape(shape)
            .create("counts")
            .unwrap()
            .write_raw(&vec![fill; n])
            .unwrap();
        drop(file);
        let image = Image::open(&path, &json!({"dataset": "/counts"})).unwrap();
        (path, image)
    }

    #[test]
    fn image_background_toggle_preserves_plane_and_migrates_legacy_state() {
        let dir = tempfile::tempdir().unwrap();
        let (_raw_path, image) = test_image(dir.path(), "raw.h5", 100.0);
        let (bg_path, _) = test_image(dir.path(), "bg.h5", 10.0);
        let shape = image.source_shape;
        let control = crate::control::Control::default();
        let geometry = Geometry::default();

        let mut proc = Processing::default();
        assert!(!proc.active());
        assert!(!proc.has_background(shape));
        assert_eq!(proc.details()["imageBackground"]["enabled"], json!(false));

        // Cannot enable before loading a background image.
        assert!(
            proc.background(&json!({"enabled": true}), shape, &[], &[], &control)
                .is_err()
        );
        assert!(!proc.active());

        // Loading a background enables it by default.
        proc.background(&json!({"path": bg_path}), shape, &[], &[], &control)
            .unwrap();
        assert!(proc.active());
        assert!(proc.has_background(shape));
        assert_eq!(proc.details()["imageBackground"]["enabled"], json!(true));
        let sub = proc
            .values(&image, 1, &geometry, 0.99, None, &control)
            .unwrap();
        assert!(sub.iter().all(|&v| (v - 90.0).abs() < 1e-12));

        // Disabling preserves filename/scale/offset/poisson and skips subtraction.
        proc.background(&json!({"enabled": false}), shape, &[], &[], &control)
            .unwrap();
        assert!(!proc.active());
        assert!(!proc.has_background(shape));
        assert!(proc.project_background().is_some());
        assert_eq!(proc.details()["imageBackground"]["enabled"], json!(false));
        assert!(proc.details()["imageBackground"]["filename"].is_string());
        let unsub = proc
            .values(&image, 1, &geometry, 0.99, None, &control)
            .unwrap();
        assert!(Arc::ptr_eq(&unsub, &image.values));

        // Editing scale, offset, and poisson while disabled keeps background disabled.
        proc.background(
            &json!({"scale": 2.0, "offset": 5.0, "poisson": false}),
            shape,
            &[],
            &[],
            &control,
        )
        .unwrap();
        assert!(!proc.active());
        assert_eq!(proc.details()["imageBackground"]["enabled"], json!(false));
        assert_eq!(proc.details()["imageBackground"]["scale"], json!(2.0));
        assert_eq!(proc.details()["imageBackground"]["offset"], json!(5.0));
        assert_eq!(proc.details()["imageBackground"]["poisson"], json!(false));

        // Re-enabling applies the edited scale and offset.
        proc.background(&json!({"enabled": true}), shape, &[], &[], &control)
            .unwrap();
        assert!(proc.active());
        assert!(proc.has_background(shape));
        let updated = proc
            .values(&image, 1, &geometry, 0.99, None, &control)
            .unwrap();
        assert!(updated.iter().all(|&v| (v - 75.0).abs() < 1e-12));

        #[cfg(feature = "dioptrin")]
        {
            let snap_on = proc
                .series_snapshot(&image, &geometry, 0.99, None, &control)
                .unwrap();
            assert!(snap_on.background_plane().is_some());
            proc.background(&json!({"enabled": false}), shape, &[], &[], &control)
                .unwrap();
            let snap_off = proc
                .series_snapshot(&image, &geometry, 0.99, None, &control)
                .unwrap();
            assert!(snap_off.background_plane().is_none());
            let mut buf = image.values.as_ref().clone();
            snap_off.apply(&mut buf, None, &control).unwrap();
            assert!(buf.iter().all(|&v| (v - 100.0).abs() < 1e-12));
        }

        // Reset clears both plane and enabled flag.
        proc.background(&json!({"reset": true}), shape, &[], &[], &control)
            .unwrap();
        assert!(!proc.active());
        assert!(proc.project_background().is_none());
        assert_eq!(proc.details()["imageBackground"]["enabled"], json!(false));

        // Legacy Processing deserialization without background_enabled.
        let mut without_bg = serde_json::to_value(Processing::default()).unwrap();
        without_bg
            .as_object_mut()
            .unwrap()
            .remove("background_enabled");
        let restored_empty: Processing = serde_json::from_value(without_bg).unwrap();
        assert!(!restored_empty.active());
        assert_eq!(
            restored_empty.details()["imageBackground"]["enabled"],
            json!(false)
        );

        let mut with_bg_proc = Processing::default();
        with_bg_proc.restore_background("bg.h5".into(), shape, vec![10.0; 48], true);
        let mut with_bg = serde_json::to_value(&with_bg_proc).unwrap();
        with_bg
            .as_object_mut()
            .unwrap()
            .remove("background_enabled");
        let restored_active: Processing = serde_json::from_value(with_bg).unwrap();
        assert!(restored_active.active());
        assert!(restored_active.has_background(shape));
        assert_eq!(
            restored_active.details()["imageBackground"]["enabled"],
            json!(true)
        );
    }

    #[test]
    fn wave4_parallel_processing_values_matches_reference_and_rejects_nonfinite() {
        let shape = [1024, 1024]; // 1,048,576 pixels >= 1M parallel threshold
        let n = shape[0] * shape[1];
        let raw_f32: Vec<f32> = (0..n).map(|i| ((i % 2048) as f32) + 50.0).collect();
        let bg: Vec<f64> = (0..n).map(|i| ((i % 13) as f64) + 1.0).collect();
        let flat: Vec<f64> = (0..n).map(|i| 0.8 + ((i % 5) as f64) * 0.1).collect();
        let img = Image::from_in_memory(
            std::path::PathBuf::from("big.npy"),
            shape,
            raw_f32,
            "F32".into(),
            0,
            1,
            "VAREX",
            vec![],
            String::new(),
        )
        .unwrap();
        let mut proc = Processing::default();
        proc.restore_background("bg".into(), shape, bg.clone(), true);
        proc.restore_flat("flat".into(), shape, flat.clone(), true)
            .unwrap();
        proc.background_poisson = true;
        proc.scale = 1.5;
        proc.offset = 2.0;
        proc.factor = 3.0;
        let geom = Geometry::default();
        let ctrl = crate::control::Control::default();
        let got = proc
            .values(&img, 1, &geom, 0.99, None, &ctrl)
            .expect("valid processing");
        #[cfg(feature = "dioptrin")]
        let var = proc.variance().unwrap();
        for &idx in &[0usize, 17, 1023, 65_535, 65_536, n / 2, n - 1] {
            let s = img.values[idx];
            let exp_v = ((s - (1.5 * bg[idx] + 2.0)) / flat[idx]) * 3.0;
            let exp_var =
                ((s.max(0.0) + 1.5 * 1.5 * bg[idx].max(0.0)) / (flat[idx] * flat[idx])) * 9.0;
            assert_eq!(got[idx].to_bits(), exp_v.to_bits(), "val mismatch at {idx}");
            #[cfg(feature = "dioptrin")]
            assert_eq!(
                var[idx].to_bits(),
                exp_var.to_bits(),
                "var mismatch at {idx}"
            );
            let _ = exp_var;
        }
        // Inject NaN into the final column of the first stored row so it lands at
        // values[n - 1] (the final processing chunk) after vertical orientation flip.
        let mut bad_f32 = vec![10.0f32; n];
        bad_f32[shape[1] - 1] = f32::NAN;
        let bad_img = Image::from_in_memory(
            std::path::PathBuf::from("bad.npy"),
            shape,
            bad_f32,
            "F32".into(),
            0,
            1,
            "VAREX",
            vec![],
            String::new(),
        )
        .unwrap();
        assert!(bad_img.values[n - 1].is_nan());
        assert!(proc.values(&bad_img, 2, &geom, 0.99, None, &ctrl).is_err());

        // M6: malformed restored background plane with matching shape metadata must return Err, not panic.
        let mut bad_bg_proc = Processing::default();
        bad_bg_proc.restore_background("bg".into(), shape, vec![1.0; n - 1], true);
        let bad_wire = serde_json::to_value(&bad_bg_proc).unwrap();
        let bad_restored: Processing = serde_json::from_value(bad_wire).unwrap();
        let mut bad_restored_mut = bad_restored;
        assert!(
            bad_restored_mut
                .values(&img, 3, &geom, 0.99, None, &ctrl)
                .is_err()
        );

        // Also check background_poisson = false and explicit input_variance.
        proc.background_poisson = false;
        let mut derived_img = img.clone();
        derived_img
            .set_derived(vec![100.0; n], vec![7.0; n], "derived")
            .unwrap();
        let got_d = proc
            .values(&derived_img, 4, &geom, 0.99, None, &ctrl)
            .unwrap();
        #[cfg(feature = "dioptrin")]
        {
            let var_d = proc.variance().unwrap();
            let exp_var_d = (7.0 / (flat[0] * flat[0])) * 9.0;
            assert_eq!(var_d[0].to_bits(), exp_var_d.to_bits());
        }
        assert!(got_d[0].is_finite());
    }

    #[test]
    fn image_background_use_current_validates_and_preserves_settings() {
        let shape = [6, 8];
        let control = crate::control::Control::default();
        let geometry = Geometry::default();
        let raw_values = Arc::new((0..48).map(|i| 50.0 + i as f64).collect::<Vec<_>>());
        let image = Image::from_in_memory(
            std::path::PathBuf::from("current.tif"),
            shape,
            raw_values.iter().map(|&v| v as f32).collect(),
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            String::new(),
        )
        .unwrap();

        let mut proc = Processing {
            scale: 1.5,
            offset: 2.0,
            ..Default::default()
        };

        // Reject invalid use_current type and conflicting options.
        assert_eq!(
            proc.background_with_current(
                &json!({"use_current": "yes"}),
                None,
                shape,
                &[],
                &[],
                &control,
            )
            .unwrap_err(),
            "Use current image must be a boolean."
        );
        assert_eq!(
            proc.background_with_current(
                &json!({"use_current": true, "reset": true}),
                Some(("current.tif".into(), shape, image.source_values.clone())),
                shape,
                &[],
                &[],
                &control,
            )
            .unwrap_err(),
            "Cannot combine use_current with path or reset."
        );
        assert_eq!(
            proc.background_with_current(
                &json!({"use_current": true, "path": "other.tif"}),
                Some(("current.tif".into(), shape, image.source_values.clone())),
                shape,
                &[],
                &[],
                &control,
            )
            .unwrap_err(),
            "Cannot combine use_current with path or reset."
        );
        assert_eq!(
            proc.background_with_current(
                &json!({"use_current": true}),
                None,
                shape,
                &[],
                &[],
                &control,
            )
            .unwrap_err(),
            "Load an image before setting it as background."
        );

        // Capturing current image enables background and preserves existing scale/offset.
        proc.background_with_current(
            &json!({"use_current": true}),
            Some((
                image.background_source_label(),
                image.source_shape,
                image.source_values.clone(),
            )),
            shape,
            &[],
            &[],
            &control,
        )
        .unwrap();
        assert!(proc.active());
        assert!(proc.has_background(shape));
        let details = proc.details();
        assert_eq!(details["imageBackground"]["filename"], json!("current.tif"));
        assert_eq!(details["imageBackground"]["enabled"], json!(true));
        assert_eq!(details["imageBackground"]["scale"], json!(1.5));
        assert_eq!(details["imageBackground"]["offset"], json!(2.0));
        let subtracted = proc
            .values(&image, 1, &geometry, 0.99, None, &control)
            .unwrap();
        for (&got, &src) in subtracted.iter().zip(image.values.iter()) {
            assert!((got - (src - (1.5 * src + 2.0))).abs() < 1e-12);
        }

        // Storing current image with enabled: false keeps the plane disabled.
        let mut disabled_proc = Processing::default();
        disabled_proc
            .background_with_current(
                &json!({"use_current": true, "enabled": false}),
                Some(("disabled.tif".into(), shape, image.source_values.clone())),
                shape,
                &[],
                &[],
                &control,
            )
            .unwrap();
        assert!(!disabled_proc.active());
        assert!(disabled_proc.project_background().is_some());
        assert_eq!(
            disabled_proc.details()["imageBackground"]["filename"],
            json!("disabled.tif")
        );
        assert_eq!(
            disabled_proc.details()["imageBackground"]["enabled"],
            json!(false)
        );

        // Label formatting covers empty path, live stream, multi-frame, and derived images.
        let mut empty = image.clone();
        empty.path = std::path::PathBuf::new();
        assert_eq!(empty.background_source_label(), "Current image");

        let mut live = image.clone();
        live.path = std::path::PathBuf::from("zmq://127.0.0.1:9999/train_42");
        live.frames = 10;
        live.frame = 3;
        assert_eq!(
            live.background_source_label(),
            "zmq://127.0.0.1:9999/train_42"
        );

        let mut multiframe = image.clone();
        multiframe.path = std::path::PathBuf::from("/data/scan.spe");
        multiframe.frames = 5;
        multiframe.frame = 1;
        assert_eq!(
            multiframe.background_source_label(),
            "/data/scan.spe · frame 2"
        );

        let mut derived = image.clone();
        derived
            .set_derived(
                vec![10.0; 48],
                vec![1.0; 48],
                "Derived average of 3 input files; source files are unchanged.",
            )
            .unwrap();
        assert_eq!(
            derived.background_source_label(),
            "current.tif · Derived average of 3 input files"
        );
    }
}
