use crate::control::Control;
use crate::{
    display::{self, Raster},
    geometry::Geometry,
    image::Image,
    protocol::{Reply, Request},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[path = "batch_background_commands.rs"]
mod batch_background_commands;
#[path = "batch_export.rs"]
mod batch_export;
#[path = "batch_workflow.rs"]
mod batch_workflow;
#[path = "cake_profile.rs"]
mod cake_profile;
#[path = "calibration.rs"]
mod calibration;
#[path = "checkpoint.rs"]
mod checkpoint;
#[path = "combination.rs"]
mod combination;
#[path = "file_workflow.rs"]
pub(crate) mod file_workflow;
#[path = "geometric_mask.rs"]
mod geometric_mask;
#[path = "glassure_bridge.rs"]
mod glassure_bridge;
#[path = "image_batch.rs"]
mod image_batch;
#[path = "image_change.rs"]
mod image_change;
#[path = "image_transform.rs"]
mod image_transform;
#[path = "integration_history.rs"]
mod integration_history;
#[path = "linked.rs"]
mod linked;
#[path = "map_workflow.rs"]
mod map_workflow;
#[path = "mask_io.rs"]
mod mask_io;
#[path = "phase_workflow.rs"]
mod phase_workflow;
#[path = "project.rs"]
mod project;
#[path = "single_crystal.rs"]
mod single_crystal;
use crate::mask_plugins::{Plugins, State as PluginState};
use calibration::{Calibration, History, Workflow};
#[cfg(feature = "dioptrin")]
use std::time::Instant;

type DetectorMaskSource = (
    PathBuf,
    Option<crate::image::FileIdentity>,
    String,
    Value,
    bool,
);
struct DetectorMaskCache {
    detector: Arc<dioptrin::detector::Detector>,
    shape: [usize; 2],
    source: Option<DetectorMaskSource>,
    probe_frame: Option<usize>,
    mask: Arc<Vec<u8>>,
}
#[cfg(feature = "dioptrin")]
type NativeGeometryCache = (Geometry, [usize; 2], dioptrin::geometry::Geometry);
#[path = "external_frame.rs"]
mod external_frame;
use external_frame::ExternalFrameCacheEntry;
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Settings {
    transformations: Vec<crate::transform::Transform>,
    original_pixels: Option<[f64; 2]>,
    #[serde(with = "crate::history_transfer::optional_arc")]
    original_detector: Option<Arc<dioptrin::detector::Detector>>,
    geometry: Geometry,
    calibrated: bool,
    calibration_name: Option<String>,
    calibration_path: Option<String>,
    unit: String,
    bins: usize,
    cake_bins: usize,
    use_mask: bool,
    transparent_mask: bool,
    polarization: f64,
    errors: bool,
    automatic_binning: bool,
    supersampling: usize,
    #[serde(default)]
    pyfai_splitting: bool,
    solid_angle: bool,
    azimuth: Option<[f64; 2]>,
    cake_azimuth: Option<[f64; 2]>,
    trim_zeros: bool,
    spread: bool,
    #[serde(default)]
    spottiness_relative: bool,
    csc: bool,
    #[serde(default)]
    auto_layout: bool,
    #[serde(default)]
    compute_backend: crate::gpu::ComputeBackend,
    #[serde(default)]
    gpu_precision: crate::gpu::GpuPrecision,
    roi: Option<[usize; 4]>,
    auto_save: bool,
    formats: Vec<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            transformations: vec![],
            original_pixels: None,
            original_detector: None,
            geometry: Geometry::default(),
            calibrated: false,
            calibration_name: None,
            calibration_path: None,
            unit: "2th_deg".into(),
            bins: 1000,
            cake_bins: 360,
            use_mask: true,
            transparent_mask: false,
            polarization: 0.99,
            errors: false,
            automatic_binning: true,
            supersampling: 1,
            pyfai_splitting: false,
            solid_angle: true,
            azimuth: None,
            cake_azimuth: None,
            trim_zeros: true,
            spread: false,
            spottiness_relative: false,
            csc: false,
            auto_layout: false,
            compute_backend: crate::gpu::ComputeBackend::Auto,
            gpu_precision: crate::gpu::GpuPrecision::F32Compensated,
            roi: None,
            auto_save: false,
            formats: vec![".xy".into()],
        }
    }
}

/// A session is constructed and used exclusively on the processing worker.
pub struct Session {
    scxrd: single_crystal::Crystal,
    scxrd_undo: Vec<single_crystal::Crystal>,
    scxrd_redo: Vec<single_crystal::Crystal>,
    root: PathBuf,
    transport: &'static str,
    worker_count: Option<usize>,
    worker_pool: Option<Arc<crate::worker_pool::SessionPools>>,
    settings: Settings,
    project: project::Project,
    combination: combination::State,
    #[cfg(feature = "dioptrin")]
    combination_plans: combination::PlanCache,
    image: Option<Image>,
    image_raster: Option<Raster>,
    processed_raster: Option<Raster>,
    processed_values: Option<Arc<Vec<f64>>>,
    scientific_generation: u64,
    force_standalone_integration: bool,
    processing: crate::processing::Processing,
    patterns: crate::pattern::Patterns,
    phases: crate::phases::Phases,
    batch: Option<crate::series::Series>,
    scan: Option<crate::scan::Scan>,
    image_batch_mode: String,
    actions: crate::custom_actions::Actions,
    files: file_workflow::Files,
    integration_history: integration_history::IntegrationHistory,
    inspection: Option<linked::Inspection>,
    #[cfg(feature = "dioptrin")]
    inspection_contour: std::cell::RefCell<Option<linked::ContourCache>>,
    #[cfg(feature = "dioptrin")]
    inspection_field: std::cell::RefCell<Option<linked::FieldCache>>,
    #[cfg(feature = "dioptrin")]
    phase_guide_field: std::cell::RefCell<Option<phase_workflow::GuideFieldCache>>,
    mask: Arc<Vec<u8>>,
    mask_filename: Option<String>,
    mask_mode: bool,
    effective_mask: Arc<Vec<u8>>,
    #[cfg(feature = "dioptrin")]
    native_geometry_cache: std::cell::RefCell<Vec<NativeGeometryCache>>,
    detector_mask: std::cell::RefCell<Vec<DetectorMaskCache>>,
    plugins: Plugins,
    image_generation: u64,
    mask_raster: Option<Raster>,
    undo: Vec<MaskSnapshot>,
    redo: Vec<MaskSnapshot>,
    revision: u64,
    elapsed_ms: Option<f64>,
    pattern: Option<Arc<Value>>,
    cake: Option<Raster>,
    cake_values: Option<Arc<Vec<f64>>>,
    calibration: Calibration,
    workflow: Workflow,
    calibration_history: History,
    control: Arc<Control>,
    #[cfg(feature = "dioptrin")]
    ring_cache: std::cell::RefCell<Option<calibration::RingCache>>,
    #[cfg(feature = "dioptrin")]
    massif_cache: std::cell::RefCell<Option<calibration::MassifCache>>,
    #[cfg(feature = "dioptrin")]
    pending_distortion: Option<calibration::PendingDistortion>,
    #[cfg(feature = "dioptrin")]
    sigma: Option<Vec<f64>>,
    #[cfg(feature = "dioptrin")]
    engine: crate::integration::Engine,
    #[cfg(feature = "dioptrin")]
    glassure_engine: std::sync::Mutex<crate::integration::Engine>,
    #[cfg(feature = "dioptrin")]
    prepared: Option<crate::integration::Prepared>,
    external_frame_cache: std::collections::VecDeque<ExternalFrameCacheEntry>,
    last_external_file_hash: Option<(u64, [u8; 32])>,
    pub(super) live_stream: crate::live_stream::LiveStreamManager,
}
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct MaskSnapshot {
    mode: bool,
    #[serde(with = "crate::history_transfer::arc")]
    user: Arc<Vec<u8>>,
    plugins: Vec<PluginState>,
}
struct LivePlaneContext<'a> {
    endpoint: &'a str,
    train: &'a crate::live_stream::BufferedTrain,
    source_key: &'a str,
    plane: &'a crate::live_stream::BufferedPlane,
    buffer_index: usize,
    buffer_count: usize,
}

impl Session {
    pub fn new(root: PathBuf) -> Self {
        Self::new_with_transport(root, "stdio")
    }
    pub fn new_with_transport(root: PathBuf, transport: &'static str) -> Self {
        Self {
            scxrd: Default::default(),
            scxrd_undo: Vec::new(),
            scxrd_redo: Vec::new(),
            root,
            transport,
            worker_count: crate::worker_pool::initial(),
            worker_pool: None,
            settings: Settings::default(),
            project: project::Project::default(),
            combination: Default::default(),
            #[cfg(feature = "dioptrin")]
            combination_plans: Default::default(),
            image: None,
            image_raster: None,
            processed_raster: None,
            processed_values: None,
            scientific_generation: 0,
            force_standalone_integration: false,
            processing: Default::default(),
            patterns: Default::default(),
            phases: Default::default(),
            batch: None,
            scan: None,
            image_batch_mode: "integrate".into(),
            actions: Default::default(),
            files: Default::default(),
            integration_history: Default::default(),
            inspection: None,
            #[cfg(feature = "dioptrin")]
            inspection_contour: Default::default(),
            #[cfg(feature = "dioptrin")]
            inspection_field: Default::default(),
            #[cfg(feature = "dioptrin")]
            phase_guide_field: Default::default(),
            mask: Arc::new(vec![]),
            mask_filename: None,
            mask_mode: true,
            effective_mask: Arc::new(vec![]),
            detector_mask: Default::default(),
            #[cfg(feature = "dioptrin")]
            native_geometry_cache: Default::default(),
            plugins: Plugins::default(),
            image_generation: 0,
            mask_raster: None,
            undo: vec![],
            redo: vec![],
            revision: 0,
            elapsed_ms: None,
            pattern: None,
            cake: None,
            cake_values: None,
            calibration: Calibration::default(),
            workflow: Workflow::default(),
            calibration_history: History::default(),
            control: Arc::new(Control::default()),
            #[cfg(feature = "dioptrin")]
            ring_cache: Default::default(),
            #[cfg(feature = "dioptrin")]
            massif_cache: Default::default(),
            #[cfg(feature = "dioptrin")]
            pending_distortion: None,
            #[cfg(feature = "dioptrin")]
            sigma: None,
            #[cfg(feature = "dioptrin")]
            engine: Default::default(),
            #[cfg(feature = "dioptrin")]
            glassure_engine: Default::default(),
            #[cfg(feature = "dioptrin")]
            prepared: None,
            external_frame_cache: std::collections::VecDeque::new(),
            last_external_file_hash: None,
            live_stream: Default::default(),
        }
    }
    fn parse_stream_mapping(
        &self,
        value: &Value,
    ) -> Result<std::collections::BTreeMap<usize, String>, String> {
        let mut mapping = std::collections::BTreeMap::new();
        if value.is_null() {
            return Ok(mapping);
        }
        let map = value
            .as_object()
            .ok_or("Configuration source mapping must be an object.")?;
        for (key, value) in map {
            let idx = key
                .parse::<usize>()
                .ok()
                .filter(|&i| i < self.project.configurations.len())
                .ok_or_else(|| format!("Invalid configuration index '{key}'."))?;
            let source = value
                .as_str()
                .ok_or("Mapped stream source must be a string.")?
                .trim();
            if !source.is_empty() {
                mapping.insert(idx, source.to_owned());
            }
        }
        Ok(mapping)
    }
    fn check_live_plane_shape_parts(
        image: Option<&Image>,
        calibrated: bool,
        transformations: &[crate::transform::Transform],
        geometry: &Geometry,
        cfg_label: &str,
        raw_shape: [usize; 2],
    ) -> Result<(), String> {
        if !calibrated {
            return Ok(());
        }
        if let Some(old) = image
            && old.source_shape != raw_shape
        {
            return Err(format!(
                "{cfg_label}: live stream dimensions changed ({}x{} -> {}x{}). Paused to protect calibration.",
                old.source_shape[0], old.source_shape[1], raw_shape[0], raw_shape[1]
            ));
        }
        let oriented = crate::transform::shape(raw_shape, transformations);
        geometry
            .validate_shape(oriented)
            .map_err(|e| format!("{cfg_label}: {e} Live stream paused to protect calibration."))?;
        Ok(())
    }

    fn check_stream_assignment(&self, idx: usize, shape: [usize; 2]) -> Result<(), String> {
        let labels = self.project.labels();
        if idx == self.project.selected {
            return self.check_live_plane_shape(&labels[idx], shape);
        }
        let other = &self.project.configurations[idx]
            .as_ref()
            .ok_or("Configuration unavailable.")?
            .state;
        Self::check_live_plane_shape_parts(
            other.image.as_ref(),
            other.settings.calibrated,
            &other.settings.transformations,
            &other.settings.geometry,
            &labels[idx],
            shape,
        )
    }

    fn check_live_plane_shape(&self, cfg_label: &str, raw_shape: [usize; 2]) -> Result<(), String> {
        Self::check_live_plane_shape_parts(
            self.image.as_ref(),
            self.settings.calibrated,
            &self.settings.transformations,
            &self.settings.geometry,
            cfg_label,
            raw_shape,
        )
    }

    fn apply_live_plane_to_current_config(
        &mut self,
        ctx: LivePlaneContext<'_>,
        sources: Vec<crate::hdf5_sources::Source>,
        defer: bool,
        lazy_raster: bool,
    ) -> Result<(), String> {
        let LivePlaneContext {
            endpoint,
            train,
            source_key,
            plane,
            buffer_index,
            buffer_count,
        } = ctx;
        let coordinates_changed = self
            .image
            .as_ref()
            .is_some_and(|old| old.source_shape != plane.shape);
        if !self.settings.calibrated && coordinates_changed {
            self.reset_image_coordinates(plane.shape);
        }
        let primary_ep = endpoint.split([',', ';']).next().unwrap_or(endpoint).trim();
        let host = primary_ep
            .strip_prefix("tcp://")
            .unwrap_or(primary_ep)
            .trim_end_matches('/');
        let source_id = train.source_train_id(source_key);
        let train_label = source_id
            .map(|tid| format!("train_{tid}"))
            .unwrap_or_else(|| format!("seq_{}", train.seq));
        let display_path = PathBuf::from(format!("zmq://{host}/{train_label}"));
        let active_cfg = self.project.selected;
        let pulse_mode = self.live_stream.pulse_mode();
        let dark = self.live_stream.config_dark_for(active_cfg).filter(|d| {
            d.enabled
                && d.shape == plane.shape
                && d.data.len() == plane.data.len()
                && crate::live_stream::live_dark_matches_source(source_key, d.source.as_deref())
        });
        let dark_scale =
            if matches!(pulse_mode, crate::live_stream::PulseReduction::Sum) && plane.pulses > 1 {
                plane.pulses as f32
            } else {
                1.0
            };
        let values = if let Some(ref dark) = dark {
            plane
                .data
                .iter()
                .zip(dark.data.iter())
                .map(|(&s, &d)| s - d * dark_scale)
                .collect()
        } else {
            (*plane.data).clone()
        };
        let dark_line = dark.as_ref().map_or_else(String::new, |d| {
            let label = if d.label.is_empty() {
                "run dark"
            } else {
                d.label.as_str()
            };
            if d.used_frames > 0 {
                format!(
                    "\nLive dark: {label} ({} {} frames)",
                    d.used_frames, d.basis
                )
            } else {
                format!("\nLive dark: {label}")
            }
        });
        let file_info = format!(
            "Live ZeroMQ stream\nEndpoint: {endpoint}\nSource: {source_key}\nTrain ID: {}\nShape: {} × {} px · {} (pulses: {}){dark_line}",
            source_id
                .map(|t| t.to_string())
                .unwrap_or_else(|| "n/a".into()),
            plane.shape[1],
            plane.shape[0],
            plane.dtype,
            plane.pulses
        );
        let mut candidate = Image::from_in_memory(
            display_path,
            plane.shape,
            values,
            plane.dtype.clone(),
            buffer_index,
            buffer_count,
            source_key,
            sources,
            file_info,
        )?;
        candidate.options["detector_dark"] = json!(dark.is_some());
        // Retain correction provenance even for a static .dio snapshot.
        candidate.options["live_source"] = json!(source_key);
        candidate.options["live_dark_scale"] = json!(dark_scale);
        candidate.options["live_dark_label"] = json!(dark.as_ref().map(|d| &d.label));
        candidate.options["live_train_id"] = json!(source_id);
        candidate.options["live_seq"] = json!(train.seq);
        candidate.options["live_arrival_ms"] = json!(train.source_arrivals.get(source_key));
        self.assign_image_detector(&candidate)?;
        self.publish_image_inner(candidate, lazy_raster)?;
        // Readiness depends on the new image's train ID, including on the
        // first unmatched frame after a successful combination.
        let combine_handles_active = !lazy_raster
            && self.combination_patterns_active()
            && (!self.control.cake_requested() || self.combination_cakes_active());
        self.calculate_products_inner(defer || combine_handles_active, true, lazy_raster)?;
        Ok(())
    }

    pub(super) fn apply_live_train(
        &mut self,
        train: &crate::live_stream::BufferedTrain,
        buffer_index: usize,
        buffer_count: usize,
        defer: bool,
        only_config: Option<usize>,
    ) -> Result<(bool, Vec<usize>), String> {
        let (endpoint, _, _) = self.live_stream.metadata_snapshot();
        if train.planes.is_empty() {
            return Ok((false, Vec::new()));
        }
        let original_selected = self.project.selected;
        let targets: Vec<(usize, String)> = self
            .live_stream
            .target_configs(train)
            .into_iter()
            .filter(|(cfg_idx, _)| {
                *cfg_idx < self.project.configurations.len()
                    && only_config.is_none_or(|only| *cfg_idx == only)
            })
            .collect();
        if targets.is_empty() {
            return Ok((false, Vec::new()));
        }

        // Pre-validate all target configurations without full select_configuration transitions.
        let labels = self.project.labels();
        for (cfg_idx, src_key) in &targets {
            let plane = &train.planes[src_key];
            if *cfg_idx == original_selected {
                let active_label = labels
                    .get(original_selected)
                    .map(String::as_str)
                    .unwrap_or("Configuration");
                if let Err(msg) = self.check_live_plane_shape(active_label, plane.shape) {
                    self.live_stream.pause_with_error(msg);
                    return Ok((false, Vec::new()));
                }
            } else {
                let comp = self.project.configurations[*cfg_idx]
                    .as_ref()
                    .ok_or("Configuration is unavailable.")?;
                let label = labels
                    .get(*cfg_idx)
                    .map(String::as_str)
                    .unwrap_or("Companion configuration");
                if let Err(msg) = Self::check_live_plane_shape_parts(
                    comp.state.image.as_ref(),
                    comp.state.settings.calibrated,
                    &comp.state.settings.transformations,
                    &comp.state.settings.geometry,
                    label,
                    plane.shape,
                ) {
                    self.live_stream.pause_with_error(msg);
                    return Ok((false, Vec::new()));
                }
            }
        }

        let sources: Vec<crate::hdf5_sources::Source> = train
            .planes
            .iter()
            .map(|(key, plane)| crate::hdf5_sources::Source {
                dataset: key.clone(),
                frames: Some(buffer_count),
                shape: Some(plane.shape),
                needs_bindings: false,
            })
            .collect();

        let mut updated_configs = Vec::with_capacity(targets.len());
        let mut active_source: Option<&str> = None;
        for (cfg_idx, src_key) in &targets {
            updated_configs.push(*cfg_idx);
            if *cfg_idx == original_selected {
                active_source = Some(src_key.as_str());
                continue;
            }
            let plane = &train.planes[src_key];
            let saved_active = self.checkpoint();
            let comp_state = self.project.configurations[*cfg_idx]
                .as_ref()
                .ok_or("Configuration is unavailable.")?
                .state
                .clone();
            self.restore_checkpoint(comp_state);
            self.project.selected = *cfg_idx;
            let companion_res = self.apply_live_plane_to_current_config(
                LivePlaneContext {
                    endpoint: &endpoint,
                    train,
                    source_key: src_key,
                    plane,
                    buffer_index,
                    buffer_count,
                },
                sources.clone(),
                true,
                true,
            );
            let updated_comp = self.checkpoint();
            self.restore_checkpoint(saved_active);
            self.project.selected = original_selected;
            companion_res?;
            if let Some(Some(owned)) = self.project.configurations.get_mut(*cfg_idx) {
                std::rc::Rc::make_mut(owned).state = updated_comp;
            }
        }

        let mut active_updated = false;
        if let Some(active_key) = active_source {
            let active_plane = &train.planes[active_key];
            self.apply_live_plane_to_current_config(
                LivePlaneContext {
                    endpoint: &endpoint,
                    train,
                    source_key: active_key,
                    plane: active_plane,
                    buffer_index,
                    buffer_count,
                },
                sources,
                defer,
                false,
            )?;
            active_updated = true;
        }
        if only_config.is_none() {
            self.live_stream.mark_applied(train);
        }
        Ok((active_updated, updated_configs))
    }
    pub fn invoke(&mut self, request: &Request) -> Reply {
        self.invoke_controlled(request, Arc::new(Control::default()))
    }
    pub fn invoke_controlled(&mut self, request: &Request, control: Arc<Control>) -> Reply {
        let pool = match &self.worker_pool {
            Some(pool) => pool.clone(),
            None => match crate::worker_pool::session_pools(self.worker_count) {
                Ok(pool) => {
                    self.worker_pool = Some(pool.clone());
                    pool
                }
                Err(error) => return Reply::error(error),
            },
        };
        crate::worker_pool::enter_session(pool, || self.invoke_in_pool(request, control))
    }
    fn invoke_in_pool(&mut self, request: &Request, control: Arc<Control>) -> Reply {
        self.control = control;
        if let Err(error) = request.validate() {
            return Reply::error(error);
        }
        let mut payload = std::borrow::Cow::Borrowed(&request.payload);
        if let Some(products) = request.payload.get("requested_products") {
            if !products.is_object()
                || !products["cake"].is_boolean()
                || products.as_object().unwrap().iter().any(|(key, value)| {
                    !["cake", "rings"].contains(&key.as_str()) || !value.is_boolean()
                })
            {
                return Reply::error(
                    "Requested products must contain a cake boolean and optional rings boolean.",
                );
            }
            self.control
                .request_cake(products["cake"].as_bool().unwrap());
            self.control
                .request_calibration_rings(products["rings"].as_bool().unwrap_or(true));
            payload
                .to_mut()
                .as_object_mut()
                .unwrap()
                .remove("requested_products");
        } else {
            self.control.request_cake(true);
            self.control.request_calibration_rings(true);
        }
        if let Some(defer_value) = request.payload.get("defer_integration")
            && !defer_value.is_boolean()
        {
            return Reply::error("Defer integration must be true or false.");
        }
        let read_only = matches!(
            request.action.as_str(),
            "state"
                | "pixel"
                | "image_levels"
                | "integration_correction_preview"
                | "integration_correction_preload"
                | "__host__"
                | "integration_diagnostics"
                | "integration_phase_guides"
                | "integration_glassure_patterns"
                | "batch_glassure_profiles"
        );
        let polled_train = if request.action == "live_stream_poll"
            && check_keys(&payload, &["defer_integration", "skip_raw_image"]).is_ok()
        {
            self.live_stream.try_preset(
                self.project.selected,
                self.project.configurations.len(),
                |idx, shape| self.check_stream_assignment(idx, shape),
            );
            self.live_stream.poll_playback(false)
        } else {
            None
        };
        let skip_outer_checkpoint =
            read_only || (request.action == "live_stream_poll" && polled_train.is_none());
        let project_checkpoint = (!skip_outer_checkpoint).then(|| self.project.clone());
        let combination_checkpoint = (!skip_outer_checkpoint).then(|| self.combination.clone());
        let shared_before = (!skip_outer_checkpoint).then(|| {
            (
                self.phases.clone(),
                self.patterns.overlays.clone(),
                self.patterns.separation,
            )
        });
        #[cfg(debug_assertions)]
        let debug_read_only_shared = read_only.then(|| {
            (
                self.phases.clone(),
                self.patterns.overlays.clone(),
                self.patterns.separation,
            )
        });
        let checkpoint = (!skip_outer_checkpoint).then(|| self.checkpoint());
        let integration_before =
            integration_history::is_edit(&request.action).then(|| self.integration_snapshot());
        if matches!(
            request.action.as_str(),
            "undo_calibration" | "redo_calibration"
        ) {
            self.integration_history.break_group();
        }
        let before = (matches!(
            request.action.as_str(),
            "manual_geometry" | "open_calibration"
        ) && request.payload["clear_image"] != true)
            .then(|| self.calibration_snapshot());
        let calibration_head = self.calibration_history.undo.last().cloned();
        // Configuration/project restore owns its saved Batch display choice.
        // Only explicit pattern-background edits and their undo/redo follow live.
        let background_before = matches!(
            request.action.as_str(),
            "integration_background"
                | "integration_clear_background"
                | "integration_overlay"
                | "integration_settings"
                | "settings"
                | "batch_unit"
                | "undo_calibration"
                | "redo_calibration"
        )
        .then(|| self.patterns.clone());
        let dispatched = self
            .dispatch_with_poll(&request.action, &payload, polled_train)
            .and_then(|mut reply| {
                if let Some(before) = &background_before
                    && self.synchronize_batch_background(before)?
                {
                    self.attach_batch(&mut reply);
                }
                if let Some(before) = &background_before
                    && crate::batch_pattern_background::changed(before, &self.patterns)
                    && let Some(scan) = &mut self.scan
                {
                    let changed = crate::pattern::convert_axis(
                        &scan.series.x,
                        &scan.series.unit,
                        &self.patterns.unit,
                        scan.series.wavelength,
                    )
                    .map_or(true, |axis| {
                        crate::batch_pattern_background::changed_on_axis(
                            before,
                            &self.patterns,
                            &axis,
                        )
                    });
                    if changed {
                        let was_pending = scan.background_pending;
                        scan.background_pending = true;
                        if reply.result["map"].is_object() {
                            reply.result["map"]["backgroundPending"] = json!(true);
                        } else if !was_pending {
                            self.attach_map(&mut reply);
                        }
                    }
                }
                self.update_combination_reply(&mut reply, &request.action, &payload)?;
                Ok(reply)
            });
        match dispatched {
            Ok(mut reply) => {
                #[cfg(debug_assertions)]
                if let Some(before) = debug_read_only_shared {
                    debug_assert!(
                        self.phases == before.0
                            && self.patterns.overlays == before.1
                            && self.patterns.separation == before.2,
                        "read-only action `{}` mutated shared phase or overlay state",
                        request.action
                    );
                }
                if let Some(shared_before) = shared_before
                    && !matches!(
                        request.action.as_str(),
                        "development_restore" | "recovery_restore"
                    )
                    && (!self.phases.same_user_state(&shared_before.0)
                        || self.patterns.overlays != shared_before.1
                        || self.patterns.separation != shared_before.2)
                {
                    self.forget_other_shared_history();
                }
                if let Some(before) = before {
                    let after = self.calibration_snapshot();
                    self.calibration_history
                        .record(&request.action, before, after, self.revision);
                    if reply.result["state"].is_object() {
                        for (key, value) in self.calibration_payload().as_object().unwrap() {
                            reply.result["state"]["calibration"][key] = value.clone();
                        }
                    }
                }
                if let Some(before) = integration_before {
                    let after = self.integration_snapshot();
                    let cal_seq = self.calibration_history.undo.last().map_or(0, |e| e.3);
                    let changed = self.integration_history.record(
                        before,
                        after,
                        &request.action,
                        &request.payload,
                        self.revision,
                        cal_seq,
                    );
                    if changed {
                        self.calibration_history.redo.clear();
                    }
                } else if !matches!(
                    request.action.as_str(),
                    "undo_calibration"
                        | "redo_calibration"
                        | "development_restore"
                        | "recovery_restore"
                        | "configuration"
                ) && self.calibration_history.undo.last().is_some_and(|entry| {
                    calibration_head
                        .as_ref()
                        .is_none_or(|previous| !Arc::ptr_eq(entry, previous))
                }) {
                    self.integration_history.clear_redo();
                }
                if reply.result["state"].is_object() {
                    reply.result["state"]["calibration"]["canUndo"] = json!(
                        !self.calibration_history.undo.is_empty()
                            || self.integration_history.can_undo()
                    );
                    reply.result["state"]["calibration"]["canRedo"] = json!(
                        !self.calibration_history.redo.is_empty()
                            || self.integration_history.can_redo()
                    );
                }
                if let Some(path) = request.payload.get("path").filter(|p| p.is_string()) {
                    reply.result["activity"] = json!({"path":path});
                } else if let Some(paths) = request.payload["paths"].as_array() {
                    reply.result["activity"] = json!({"paths":paths.iter().take(8).collect::<Vec<_>>(),"count":paths.len()});
                }
                reply
            }
            Err(error) => {
                // Disposable work from a rejected edit must not be announced
                // by a later, unrelated successful response.
                self.processing.cancel_preview_preparation();
                if let Some(project) = project_checkpoint {
                    self.project = project;
                }
                if let Some(combination) = combination_checkpoint {
                    self.combination = combination;
                }
                if let Some(checkpoint) = checkpoint {
                    self.restore_checkpoint(checkpoint);
                }
                if error.starts_with("Operation cancelled")
                    && (background_before.is_some()
                        || request.action.starts_with("batch_")
                        || request.action.starts_with("map_")
                        || request.action == "open_project"
                        || request.action == "save_project"
                        || request.action == "configuration"
                        || request.action == "combination_settings"
                        || request.action == "mask_edit"
                        || request.action == "image_transform"
                        || request.action == "integration_batch"
                        || request.action == "integration_glassure_patterns"
                        || (request.action == "open_image"
                            && request.payload["paths"]
                                .as_array()
                                .is_some_and(|p| p.len() > 1)))
                {
                    Reply::metadata(json!({"ok":true,"cancelled":true}))
                } else {
                    let mut reply = Reply::error(error);
                    reply.result["errorContext"] = json!({
                        "action": request.action,
                        "path": request.payload.get("path"),
                        "dataset": request.payload.get("dataset"),
                        "frame": request.payload.get("frame")
                    });
                    reply
                }
            }
        }
    }
    fn dispatch(&mut self, action: &str, args: &Value) -> Result<Reply, String> {
        self.dispatch_with_poll(action, args, None)
    }
    fn dispatch_with_poll(
        &mut self,
        action: &str,
        args: &Value,
        polled_train: Option<(crate::live_stream::BufferedTrain, usize, usize)>,
    ) -> Result<Reply, String> {
        if action.starts_with("scxrd_") {
            return self.scxrd_command(action, args);
        }
        if action == "integration_correction_preload" {
            check_keys(args, &["revision", "configuration"])?;
            if args["revision"]
                .as_u64()
                .is_some_and(|r| r != self.revision)
                || args["configuration"]
                    .as_u64()
                    .is_some_and(|c| c != self.project.active_id)
            {
                return Ok(Reply::metadata(
                    json!({"ok":true,"correctionPreviewPending":false,"discarded":true}),
                ));
            }
            #[cfg(feature = "dioptrin")]
            {
                let (rasters, pending) = self
                    .image
                    .as_ref()
                    .map(|image| {
                        self.processing.prepared_previews(
                            image,
                            &self.settings.geometry,
                            self.settings.polarization,
                        )
                    })
                    .unwrap_or_default();
                return Ok(Reply {
                    result: json!({"ok":true,"preparedCorrections":rasters.iter().map(|r|&r.metadata).collect::<Vec<_>>(),"correctionPreviewPending":pending,"revision":self.revision,"configuration":self.project.active_id}),
                    buffers: rasters.into_iter().map(|r| r.buffer).collect(),
                });
            }
            #[cfg(not(feature = "dioptrin"))]
            return Ok(Reply::metadata(
                json!({"ok":true,"correctionPreviewPending":false}),
            ));
        }
        if action == "integration_correction_preview" {
            check_keys(
                args,
                &[
                    "kind",
                    "mode",
                    "percentile",
                    "filter_gaps",
                    "revision",
                    "configuration",
                ],
            )?;
            if args["revision"]
                .as_u64()
                .is_some_and(|r| r != self.revision)
                || args["configuration"]
                    .as_u64()
                    .is_some_and(|c| c != self.project.active_id)
            {
                return Err(
                    "The image or correction changed. Plot the current correction again.".into(),
                );
            }
            #[cfg(feature = "dioptrin")]
            return crate::correction_preview::preview(
                &self.processing,
                self.image.as_ref().ok_or("Open an image first.")?,
                &self.settings.geometry,
                self.settings.polarization,
                &self.control,
                args,
            );
            #[cfg(not(feature = "dioptrin"))]
            return Err("Correction previews require the native Dioptrin engine.".into());
        }
        if let Some(reply) = self.combination_command(action, args)? {
            return Ok(reply);
        }
        if let Some(reply) = self.project_command(action, args)? {
            return Ok(reply);
        }
        if action == "mask_file" {
            return self.mask_file(args);
        }
        if action == "custom_command" {
            return Ok(Reply::metadata(
                self.actions.invoke(args, self.custom_action_context())?,
            ));
        }
        if action == "open_image" && args.get("paths").is_some() {
            let paths = batch_workflow::source_paths(args)?;
            if paths.len() > 1 {
                if self.live_stream.is_following()
                    && self.live_stream.owns_config(self.project.selected)
                {
                    self.live_stream.hold_config(self.project.selected, false);
                }
                return self.image_batch(paths, args);
            }
            let mut single = args.clone();
            for key in ["paths", "multiple", "batch_mode", "output_directory"] {
                single.as_object_mut().unwrap().remove(key);
            }
            single["path"] = json!(paths[0]);
            return self.dispatch("open_image", &single);
        }
        if let Some(reply) = self.integration_history_command(action)? {
            return Ok(reply);
        }
        if let Some(reply) = self.file_command(action, args)? {
            return Ok(reply);
        }
        if let Some(reply) = self.phase_command(action, args)? {
            return Ok(reply);
        }
        if let Some(reply) = self.batch_command(action, args)? {
            return Ok(reply);
        }
        if let Some(reply) = self.map_command(action, args)? {
            return Ok(reply);
        }
        if calibration::is_command(action) {
            let defer = args
                .get("defer_integration")
                .map(|v| boolean(v, "Defer integration"))
                .transpose()?
                .unwrap_or(false);
            return self.calibration_command(action, args, defer);
        }
        let defer = args
            .get("defer_integration")
            .map(|v| boolean(v, "Defer integration"))
            .transpose()?
            .unwrap_or(false);
        match action {
            "__host__" => {
                return Ok(Reply::metadata(
                    json!({"ok": true, "protocol": 2, "transport": self.transport, "runtime": "rust", "pid": std::process::id(), "qtApplication": false,
                "engine": if cfg!(feature="dioptrin") { Some("dioptrin") } else { None },
                "capabilities": ["requested-products", "image-input", "hdf5-image-sources", "frame-navigation", "binary-rasters", "display-statistics", "mask-brush", "mask-history", "mask-plugins", "calibration-peaks", "calibration-history", "uniform-poni", "manual-pyfai-geometry", "xy-export", "project-format-2", "configuration-management", "image-transformations", "geometric-masks", "mask-lacosmic","detector-definitions","detector-orientations","distortion-splines","fit2d-geometry"]}),
                ));
            }
            "processing_workers" => {
                check_keys(args, &["workers"])?;
                let requested = if args["workers"].is_null() {
                    None
                } else {
                    Some(args["workers"].as_u64().filter(|&n| n > 0 && n <= crate::worker_pool::available() as u64)
                        .ok_or("Choose Automatic or a worker count within the available CPU capacity.")? as usize)
                };
                let pool = crate::worker_pool::session_pools(requested)?;
                self.worker_count = requested;
                self.worker_pool = Some(pool);
                return Ok(self.snapshot(false));
            }
            "state" => {
                let skip_raw = args
                    .get("skip_raw_image")
                    .map(|v| boolean(v, "Skip raw image"))
                    .transpose()?
                    .unwrap_or(false);
                return Ok(self.snapshot_with_options(true, true, true, skip_raw));
            }
            "cake_profile" | "save_cake_profile" => {
                return self.cake_profile(args, action == "save_cake_profile");
            }
            "display_products" => {
                check_keys(args, &["cake", "rings"])?;
                let cake = boolean(&args["cake"], "Request cake")?;
                self.control.request_cake(cake);
                if let Some(rings) = args.get("rings") {
                    self.control
                        .request_calibration_rings(boolean(rings, "Request calibration rings")?);
                }
                if cake {
                    self.ensure_cake()?;
                }
                return Ok(self.snapshot(false));
            }
            "select_image_source" => {
                check_keys(args, &["dataset", "defer_integration"])?;
                let dataset = args["dataset"].as_str().ok_or("Choose an image source.")?;
                let image = self.image.as_ref().ok_or("Open an image first.")?;
                if image.options.get("live_stream") == Some(&json!(true)) {
                    return self.apply_selected_live_source(Some(dataset.to_owned()), defer, true);
                }
                if !(dataset.is_empty() && image.automatic_source)
                    && !image.sources.iter().any(|s| s.dataset == dataset)
                {
                    return Err("This image source is not available in the current file.".into());
                }
                let frame = image.frame;
                let mut options = image.options.clone();
                options["path"] = json!(image.path);
                options.as_object_mut().unwrap().remove("dataset");
                if !dataset.is_empty() {
                    options["dataset"] = json!(dataset);
                }
                self.control.check()?;
                let candidate = match Image::prepare(&image.path, &options) {
                    Ok(candidate) => candidate,
                    Err(_) => {
                        options["source_frame"] = json!(frame);
                        return self.dispatch("open_image", &options);
                    }
                };
                // Qt retains the frame position, clamping to a shorter series.
                options["frame"] = json!(frame.min(candidate.frames - 1));
                options["defer_integration"] = json!(defer);
                return self.dispatch("open_image", &options);
            }
            "open_image" => {
                if self.live_stream.is_following()
                    && self.live_stream.owns_config(self.project.selected)
                {
                    self.live_stream.hold_config(self.project.selected, false);
                }
                if let Some(reply) = self.open_image_model(args, defer)? {
                    return Ok(reply);
                }
            }
            "open_external_frame" => return self.open_external_frame(args, defer),
            "reset_calibration" => {
                check_keys(args, &["defer_integration"])?;
                self.reset_detector_state()?;
                self.calculate(defer)?;
                self.revision += 1;
                let mut reply = self.snapshot(true);
                reply.result["calibrationReset"] = json!(true);
                return Ok(reply);
            }
            "next_image" => {
                check_keys(
                    args,
                    &["direction", "step", "files_only", "defer_integration"],
                )?;
                let files_only = args
                    .get("files_only")
                    .map(|v| boolean(v, "Files only"))
                    .transpose()?
                    .unwrap_or(false);
                let direction = args
                    .get("direction")
                    .map(|v| v.as_i64().ok_or("direction must be an integer."))
                    .transpose()?
                    .unwrap_or(1);
                let step = args
                    .get("step")
                    .map(|v| {
                        v.as_u64()
                            .filter(|v| *v > 0 && *v <= 100_000)
                            .ok_or("step must be a positive integer.")
                    })
                    .transpose()?
                    .unwrap_or(1);
                let image = self.image.as_ref().ok_or("Open an image first.")?;
                if image.options.get("live_stream") == Some(&json!(true)) {
                    if files_only {
                        return Ok(Reply::metadata(json!({"ok":true,"imageUnavailable":true})));
                    }
                    return self.dispatch(
                        "live_stream_control",
                        &json!({
                            "operation": "step_frame",
                            "direction": if direction < 0 { -1 } else { 1 },
                            "step": step,
                            "defer_integration": defer,
                        }),
                    );
                }
                let index = (image.frame as i64)
                    .checked_add(
                        direction
                            .checked_mul(step as i64)
                            .ok_or("Frame step exceeds range.")?,
                    )
                    .ok_or("Frame step exceeds range.")?;
                if files_only || index < 0 || index >= image.frames as i64 {
                    let Some(target) = file_workflow::neighbor(
                        &image.path,
                        &self.files.image_mode,
                        direction.signum() * step as i64,
                    )?
                    else {
                        // At the current end of acquisition, leave all session state
                        // intact. A later click must still look for newly arrived files.
                        return Ok(Reply::metadata(json!({"ok":true,"imageUnavailable":true})));
                    };
                    let mut options = image.options.clone();
                    options["path"] = json!(target);
                    if files_only {
                        // Qt's file iterator opens the first frame of the new file.
                        // Never carry a frame index into a shorter destination stack.
                        options["frame"] = json!(0);
                    }
                    options["defer_integration"] = json!(defer);
                    return self.dispatch("open_image", &options);
                }
                if image.frame_source_shape(index as usize)? != image.source_shape {
                    let mut options = image.options.clone();
                    options["path"] = json!(image.path);
                    options["frame"] = json!(index);
                    options["defer_integration"] = json!(defer);
                    return self.dispatch("open_image", &options);
                }
                #[cfg(feature = "dioptrin")]
                let options = self.integration_options();
                #[cfg(feature = "dioptrin")]
                let load_mask = if self.settings.calibrated
                    && !defer
                    && !self.processing.active()
                    && !options.pyfai
                {
                    image
                        .combined_source(index as usize)?
                        .map(|source| self.integration_mask(source.shape))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let image = self.image.as_mut().unwrap();
                let previous_shape = image.shape;
                #[cfg(feature = "dioptrin")]
                {
                    self.prepared = self.engine.load_frame(
                        image,
                        index as usize,
                        (self.settings.calibrated && !defer && !self.processing.active())
                            .then_some((&self.settings.geometry, load_mask.as_slice(), &options)),
                        &self.control,
                    )?;
                }
                #[cfg(not(feature = "dioptrin"))]
                image.read(index as usize)?;
                self.image_generation += 1;
                // A new intensity frame does not change the physical click.
                let shape = image.shape;
                if image.shape != previous_shape {
                    self.mask = Arc::new(vec![0; image.values.len()]);
                    self.undo.clear();
                    self.redo.clear();
                    self.mask_raster = None;
                }
                self.image_raster = Some(Raster::image(&image.values, image.shape));
                self.retain_inspection(shape);
                self.calibration.picks.clear();
                self.calibration.rms = None;
                self.calibration_history = History::default();
                self.calculate(defer)?;
            }
            "open_calibration" => {
                check_keys(args, &["path", "defer_integration", "clear_image"])?;
                let file = path(args)?;
                let (mut candidate, comments) = Geometry::load_with_comments(file)?;
                let clear = args
                    .get("clear_image")
                    .map(|v| boolean(v, "Clear image"))
                    .transpose()?
                    .unwrap_or(false);
                // The geometry describes the image view it was fitted in. A
                // recorded view replaces the current one; files without the
                // note, or with one we do not know, keep the current view
                // (none when the image is cleared, as before).
                let current = if clear {
                    vec![]
                } else {
                    self.settings.transformations.clone()
                };
                let mut orientation_notice = None;
                let view = match comments.orientation.as_deref() {
                    Some(name) => match crate::transform::orientation_ops(name) {
                        Some(ops) => {
                            if crate::transform::orientation_name(&current)
                                != crate::transform::orientation_name(&ops)
                            {
                                orientation_notice = Some(format!(
                                    "image orientation {} from file",
                                    name.trim().to_lowercase()
                                ));
                            }
                            ops
                        }
                        None => {
                            orientation_notice = Some(format!(
                                "recorded image orientation {name} is unknown; kept the current view"
                            ));
                            current
                        }
                    },
                    None => current,
                };
                let reorient = crate::transform::orientation_name(&view)
                    != crate::transform::orientation_name(&self.settings.transformations);
                if let Some(image) = &self.image {
                    let shape = crate::transform::shape(image.source_shape, &view);
                    if candidate.validate_shape(shape).is_err() && !clear {
                        return Ok(Reply::deferred(
                            crate::protocol::wire_contract::DecisionKind::CalibrationChange,
                            json!({"path":file,"imageShape":shape,
                                "calibrationShape":candidate.detector.as_ref().and_then(|d|d.max_shape)}),
                        ));
                    }
                    if !clear {
                        candidate.sync_shape(shape)?;
                    }
                }
                if clear {
                    self.reset_detector_state()?;
                    self.image = None;
                    self.image_raster = None;
                    self.mask = Arc::new(Vec::new());
                    self.effective_mask = self.mask.clone();
                }
                if reorient || clear {
                    if self.image.is_some() {
                        self.reorient_view(&view)?;
                        // Keep valid ROI slices, as the rotate and flip buttons do.
                        if let Some([r0, r1, c0, c1]) = self.settings.roi {
                            let [h, w] = self.image.as_ref().unwrap().shape;
                            self.settings.roi = (r0 < r1.min(h) && c0 < c1.min(w)).then_some([
                                r0,
                                r1.min(h),
                                c0,
                                c1.min(w),
                            ]);
                        }
                        // Ring picks were made in the previous view's pixels.
                        self.calibration.picks.clear();
                    } else {
                        self.settings.transformations = view;
                    }
                }
                self.settings.geometry = candidate;
                // A recorded calibrant takes precedence over the filename,
                // including when its spacings are unavailable in this session.
                let mut calibrant_notice = None;
                let (reference, source) = match comments.calibrant {
                    Some(name) => match self.calibration.choose(&name) {
                        Ok(reference) => (Some(reference), "file"),
                        Err(_) => {
                            calibrant_notice = Some(format!(
                                "recorded calibrant {name} is not available; kept {}",
                                self.calibration.reference.name
                            ));
                            (None, "file")
                        }
                    },
                    None => (self.calibration.reference_from_filename(file), "filename"),
                };
                if let Some(reference) = reference {
                    if reference.name != self.calibration.reference.name {
                        calibrant_notice =
                            Some(format!("calibrant {} from {source}", reference.name));
                        // Ring numbers belong to the previous reference. Undo
                        // restores both that reference and its picks.
                        self.calibration.picks.clear();
                    }
                    self.calibration.reference = reference;
                    self.calibration.reference_chosen = true;
                }
                self.settings.original_pixels = None;
                self.settings.calibration_path = Some(file.to_string_lossy().into_owned());
                self.settings.calibrated = true;
                self.settings.calibration_name = Some(
                    file.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
                self.rebase_detector_reset()?;
                self.loaded_geometry("loaded");
                self.calculate(defer)?;
                self.revision += 1;
                let mut reply = self.snapshot(true);
                if clear {
                    reply.result["clearImage"] = json!(true);
                    reply.result["imageStateReset"] = json!(true);
                }
                if let Some(notice) = calibrant_notice {
                    reply.result["calibrantNotice"] = json!(notice);
                }
                if let Some(notice) = orientation_notice {
                    reply.result["orientationNotice"] = json!(notice);
                }
                return Ok(reply);
            }
            "manual_geometry" => {
                check_keys(args, &["convention", "values", "defer_integration"])?;
                let (mut geometry, polarization) = match args["convention"].as_str() {
                    Some("pyfai") => Geometry::manual(&args["values"])?,
                    Some("fit2d") => Geometry::manual_fit2d(&args["values"])?,
                    _ => return Err("Choose pyFAI or Fit2D geometry convention.".into()),
                };
                geometry.detector = self.settings.geometry.detector.clone();
                geometry.frame_pixels = self.settings.geometry.frame_pixels;
                geometry.detector_file = self.settings.geometry.detector_file.clone();
                geometry.distortion_file = self.settings.geometry.distortion_file.clone();
                geometry.set_pixels(
                    [geometry.pixel1, geometry.pixel2],
                    self.image.as_ref().map(|i| i.shape),
                )?;
                if let Some(image) = &self.image {
                    geometry.validate_shape(image.shape)?;
                }
                self.settings.geometry = geometry;
                self.settings.original_pixels = None;
                self.settings.polarization = polarization;
                self.settings.calibrated = true;
                self.settings.calibration_name = Some("manual".into());
                self.settings.calibration_path = None;
                self.rebase_detector_reset()?;
                self.loaded_geometry("manual");
                self.calculate(defer)?;
            }
            "save_calibration" => {
                check_keys(args, &["path"])?;
                if !self.settings.calibrated {
                    return Err("Load or enter a calibration first.".into());
                }
                if self.calibration.dirty {
                    return Err(
                        "Fit the current ring selections before saving the calibration.".into(),
                    );
                }
                let file = path(args)?;
                let file = if file.extension().is_none() {
                    file.with_extension("poni")
                } else {
                    file.to_path_buf()
                };
                let notes = crate::geometry::PoniNotes {
                    calibrant: self
                        .calibration
                        .reference_chosen
                        .then(|| self.calibration.reference.recorded_name()),
                    orientation: Some(crate::transform::orientation_name(
                        &self.settings.transformations,
                    )),
                };
                // Plain pixel sizes describe the bottom-up Dioptas view. Saved
                // with the open image's size as a pyFAI v2.1 detector, the file
                // carries the row flip as pyFAI orientation and reads correctly
                // in pyFAI on the raw image. Without an image the size is
                // unknown and the legacy uniform-pixel format remains.
                let mut geometry = self.settings.geometry.clone();
                if geometry.detector.is_none()
                    && let Some(image) = &self.image
                {
                    let mut detector =
                        dioptrin::detector::Detector::custom(geometry.pixel1, geometry.pixel2);
                    detector.max_shape = Some(image.shape);
                    geometry.detector = Some(Arc::new(detector));
                }
                geometry.save_to(&file, notes)?;
                self.calibration.saved = true;
                self.settings.calibration_path = Some(file.to_string_lossy().into_owned());
                self.settings.calibration_name = Some(
                    file.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
                let mut reply = self.snapshot(false);
                reply.result["savedPath"] = json!(file);
                return Ok(reply);
            }
            "settings" | "integration_settings" => {
                self.apply_integration_settings(args, true)?;
            }
            "integrate" => {
                if self.image.is_none() || !self.settings.calibrated {
                    return Err("Open an image and load or enter its calibration first.".into());
                }
                if !cfg!(feature = "dioptrin") {
                    return Err("This native processor has no numerical engine. Build with --features dioptrin; Python will not be started.".into());
                }
                let pending_match = self.pending_auto_match();
                let preserve_existing_pattern = (self.patterns.imported
                    && (self.combination_patterns_active() || pending_match))
                    || (self.combination_patterns_active()
                        && self.patterns.raw.is_some()
                        && self.combination.pattern.is_none()
                        && !self.settings.auto_save
                        && !self.files.auto_process)
                    || (!self.combination_patterns_active()
                        && self.patterns.raw.is_some()
                        && pending_match
                        && !self.settings.auto_save
                        && !self.files.auto_process);
                if preserve_existing_pattern {
                    self.control.check()?;
                    if let Some(image) = &self.image {
                        self.settings.geometry.sync_shape(image.shape)?;
                    }
                    self.prepare_processing()?;
                    self.refresh_masks(&self.control.clone())?;
                    #[cfg(feature = "dioptrin")]
                    if self.control.cake_requested()
                        && self.cake.is_none()
                        && !self.combination_cakes_active()
                    {
                        self.ensure_cake()?;
                    }
                } else {
                    self.calculate(false)?;
                }
                if let Some((img_gen, fh)) = self.last_external_file_hash.take()
                    && img_gen == self.image_generation
                    && !self.settings.auto_save
                    && !self.settings.geometry.auto_assign
                {
                    self.store_external_frame_cache(fh);
                }
                return Ok(self.snapshot(false));
            }
            "integration_roi" => {
                check_keys(args, &["limits", "defer_integration"])?;
                self.require_image()?;
                self.settings.roi = if args["limits"].is_null() {
                    None
                } else {
                    let a = args["limits"]
                        .as_array()
                        .filter(|a| a.len() == 4)
                        .ok_or("ROI needs row minimum/maximum and column minimum/maximum.")?;
                    let shape = self.image.as_ref().unwrap().shape;
                    let mut r = [0; 4];
                    for i in 0..4 {
                        r[i] = integer(&a[i], "ROI bound", 0, shape[if i < 2 { 0 } else { 1 }])?;
                    }
                    if r[0] >= r[1] || r[2] >= r[3] {
                        return Err("ROI minimum must be below maximum.".into());
                    }
                    Some(r)
                };
                self.calculate(defer)?;
            }
            "integration_image_background"
            | "integration_flat_field"
            | "integration_transfer"
            | "integration_correction" => {
                self.require_image()?;
                let (shape, primary_orientation) = {
                    let img = self.image.as_ref().unwrap();
                    (img.source_shape, img.source_orientation.as_slice())
                };
                match action {
                    "integration_image_background" => {
                        check_keys(
                            args,
                            &[
                                "path",
                                "enabled",
                                "use_current",
                                "reset",
                                "scale",
                                "offset",
                                "poisson",
                                "defer_integration",
                            ],
                        )?;
                        let use_current = args
                            .get("use_current")
                            .map(|v| v.as_bool().ok_or("Use current image must be a boolean."))
                            .transpose()?
                            .unwrap_or(false);
                        if self.image.as_ref().is_some_and(Image::manages_dark)
                            && (args.get("path").is_some()
                                || use_current
                                || args["enabled"] == true)
                        {
                            return Err("Turn off detector dark before loading or enabling an image background.".into());
                        }
                        if args["enabled"] == true
                            && args.get("path").is_none()
                            && !use_current
                            && self
                                .image
                                .as_ref()
                                .is_some_and(|im| !self.processing.background_matches(im))
                        {
                            return Err("The stored dark belongs to a different detector.".into());
                        }
                        let current_plane = if use_current {
                            self.image.as_ref().map(|im| {
                                (
                                    im.background_source_label(),
                                    im.source_shape,
                                    Arc::clone(&im.source_values),
                                )
                            })
                        } else {
                            None
                        };
                        self.processing.background_with_current(
                            args,
                            current_plane,
                            shape,
                            primary_orientation,
                            &self.settings.transformations,
                            &self.control,
                        )?;
                    }
                    "integration_transfer" => {
                        check_keys(
                            args,
                            &["source", "path", "enabled", "reset", "defer_integration"],
                        )?;
                        self.processing.transfer(
                            args,
                            shape,
                            primary_orientation,
                            &self.settings.transformations,
                            &self.control,
                        )?;
                    }
                    "integration_flat_field" => {
                        check_keys(args, &["path", "enabled", "reset", "defer_integration"])?;
                        self.processing.flat_field(
                            args,
                            shape,
                            primary_orientation,
                            &self.settings.transformations,
                            &self.control,
                        )?;
                    }
                    _ => {
                        check_keys(
                            args,
                            &[
                                "kind",
                                "enabled",
                                "parameters",
                                "material",
                                "container",
                                "defer_integration",
                            ],
                        )?;
                        self.processing.correction(args, self.settings.calibrated)?;
                    }
                }
                self.calculate(defer)?;
                #[cfg(feature = "dioptrin")]
                if ["integration_flat_field", "integration_transfer"].contains(&action) {
                    self.processing.prepare_reference_preview(
                        if action == "integration_flat_field" {
                            "flat"
                        } else {
                            "transfer"
                        },
                        self.image.as_ref().unwrap(),
                        &self.settings.geometry,
                        self.settings.polarization,
                        &self.control,
                    )?;
                }
            }
            "integration_background" => {
                check_keys(
                    args,
                    &["enabled", "smoothing", "iterations", "order", "range"],
                )?;
                #[cfg(feature = "dioptrin")]
                if args.get("enabled").and_then(Value::as_bool) == Some(true)
                    && self.patterns.raw.is_none()
                    && self.combination_patterns_active()
                    && self.image.is_some()
                    && self.settings.calibrated
                {
                    let prev_force = self.force_standalone_integration;
                    self.force_standalone_integration = true;
                    let calc_res = self.calculate_preserving_cake();
                    self.force_standalone_integration = prev_force;
                    calc_res?;
                }
                self.patterns.configure_background(args)?;
                self.rebuild_pattern()?;
                self.revision += 1;
                return Ok(self.pattern_reply(true));
            }
            "validation_position" => return self.validation_position(args),
            "integration_clear_background" => {
                self.patterns.clear_background();
                self.rebuild_pattern()?;
                self.revision += 1;
                return Ok(self.pattern_reply(true));
            }
            "integration_overlay" => {
                if self.combination_patterns_active()
                    && args["operation"].as_str() == Some("capture_background")
                {
                    return Err(
                        "Turn off Combine patterns to capture a 1D pattern background, or use image background per configuration."
                            .into(),
                    );
                }
                let is_capture = args["operation"].as_str() == Some("capture");
                let combine_active = self.combination_patterns_active();
                if is_capture && combine_active && self.combination.pattern.is_none() {
                    #[cfg(feature = "dioptrin")]
                    self.refresh_combination()?;
                }
                let (displayed, capture_name) = if combine_active {
                    let count = self.combination_configurations().len();
                    (
                        self.combination.pattern.as_deref(),
                        Some(format!("Combined ({count} detectors)")),
                    )
                } else {
                    (self.pattern.as_deref(), None)
                };
                self.patterns
                    .edit_overlay_with_name(args, displayed, capture_name.as_deref())?;
                self.rebuild_pattern()?;
                self.revision += 1;
                return Ok(self.pattern_reply(false));
            }
            "integration_open_pattern" => {
                check_keys(args, &["path", "direction", "step", "directory"])?;
                let mut file = if let Some(direction) = args.get("direction") {
                    let direction = direction
                        .as_i64()
                        .filter(|d| *d == 1 || *d == -1)
                        .ok_or("Pattern direction must be -1 or 1.")?;
                    let step = args
                        .get("step")
                        .map(|v| integer(v, "Pattern file step", 1, 100000))
                        .transpose()?
                        .unwrap_or(1);
                    if !self.patterns.imported {
                        return Err("Load a pattern file before browsing files.".into());
                    }
                    file_workflow::neighbor(
                        Path::new(
                            self.patterns
                                .path
                                .as_ref()
                                .ok_or("Load a pattern file first.")?,
                        ),
                        &self.patterns.file_mode,
                        direction * step as i64,
                    )?
                    .ok_or(if self.patterns.file_mode == "time" {
                        "No further file in time order."
                    } else {
                        "No further numbered file."
                    })?
                } else {
                    path(args)?.to_path_buf()
                };
                if !file.is_absolute()
                    && let Some(dir) = args.get("directory").and_then(Value::as_str)
                {
                    file = Path::new(dir).join(file);
                }
                let curve = crate::pattern::Curve::read(&file)?;
                let name = file
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.patterns.ingest(
                    curve,
                    &self.settings.unit,
                    &name,
                    Some(file.to_string_lossy().into_owned()),
                    true,
                );
                self.extend_phase_reflections_for_range();
                self.rebuild_pattern()?;
            }
            "integration_pattern_navigation" => {
                check_keys(args, &["mode"])?;
                self.patterns.file_mode = args["mode"]
                    .as_str()
                    .filter(|s| ["number", "time"].contains(s))
                    .ok_or("Choose number or time file order.")?
                    .into();
            }
            "image_levels" => {
                check_keys(args, &["source", "mode", "percentile", "filter_gaps"])?;
                let mode = args
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("percentile");
                if !["percentile", "minmax", "mean3std"].contains(&mode) {
                    return Err("Unknown Auto levels mode.".into());
                }
                let percentile = args
                    .get("percentile")
                    .map(|v| finite(v, "Percentile", 0.0, 49.999999))
                    .transpose()?
                    .unwrap_or(2.5);
                let filter = args
                    .get("filter_gaps")
                    .map(|v| boolean(v, "Filter gaps"))
                    .transpose()?
                    .unwrap_or(true);
                let source = args
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("detector");
                let (data, shape, display) = match source {
                    "detector" | "raw_detector" => {
                        let Some(image) = self.image.as_ref() else {
                            return Ok(Reply::metadata(
                                json!({"ok":true,"display":"detector","levels":null}),
                            ));
                        };
                        (
                            if source == "raw_detector" {
                                image.values.as_slice()
                            } else {
                                self.processed_values
                                    .as_ref()
                                    .unwrap_or(&image.values)
                                    .as_slice()
                            },
                            image.shape,
                            "detector",
                        )
                    }
                    "cake" => {
                        let Some(data) = self.displayed_cake_values() else {
                            return Ok(Reply::metadata(
                                json!({"ok":true,"display":"cake","levels":null}),
                            ));
                        };
                        (
                            data.as_slice(),
                            [
                                self.settings.cake_bins,
                                if self.settings.automatic_binning {
                                    self.automatic_bins()
                                } else {
                                    self.settings.bins
                                },
                            ],
                            "cake",
                        )
                    }
                    _ => return Err("Choose detector, raw_detector or cake display.".into()),
                };
                let raster = match source {
                    "raw_detector" => self.image_raster.as_ref(),
                    "detector" => self
                        .processed_raster
                        .as_ref()
                        .or(self.image_raster.as_ref()),
                    "cake" => self.displayed_cake(),
                    _ => None,
                };
                let levels = raster
                    .and_then(|raster| raster.cached_levels(mode, percentile, filter))
                    .or_else(|| {
                        if source == "cake" {
                            display::cake_levels(data, shape, mode, percentile, filter).or_else(
                                || data.iter().any(|v| v.is_finite()).then_some([0.0, 1.0]),
                            )
                        } else {
                            display::levels(data, shape, mode, percentile, filter)
                        }
                    });
                return Ok(Reply::metadata(
                    json!({"ok": true, "display": display, "levels": levels}),
                ));
            }
            "pixel" => {
                let x = args["x"]
                    .as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or("x must be finite and non-negative.")?;
                let y = args["y"]
                    .as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or("y must be finite and non-negative.")?;
                let Some(image) = self.image.as_ref() else {
                    return Ok(Reply::metadata(json!({"ok":true,"pixel":null})));
                };
                let xf = x.floor();
                let yf = y.floor();
                if xf >= image.shape[1] as f64 || yf >= image.shape[0] as f64 {
                    return Ok(Reply::metadata(json!({"ok":true,"pixel":null})));
                }
                let x = xf as usize;
                let y = yf as usize;
                let pixel = if args["source"] == "geometry" {
                    json!({"x":x,"y":y,"value":null})
                } else {
                    let data = if args["source"] == "raw_detector" {
                        image.values.clone()
                    } else {
                        self.scientific_values()
                    };
                    json!({"x":x,"y":y,"value":data[y*image.shape[1]+x]})
                };
                #[cfg(feature = "dioptrin")]
                let pixel = {
                    let mut pixel = pixel;
                    if self.settings.calibrated {
                        let geometry = self.native_geometry(image.shape)?;
                        let row_next = if y + 1 < image.shape[0] {
                            y + 1
                        } else {
                            y.saturating_sub(1)
                        };
                        let col_next = if x + 1 < image.shape[1] {
                            x + 1
                        } else {
                            x.saturating_sub(1)
                        };
                        let rows = [y as f64 + 0.5, y as f64 + 0.5, row_next as f64 + 0.5];
                        let cols = [x as f64 + 0.5, col_next as f64 + 0.5, x as f64 + 0.5];
                        // This native API consumes physical pixel-grid positions;
                        // unlike pyFAI.tth it does not add a half-pixel internally.
                        let (angles, _) = geometry.calc_tth_and_azimuth(&rows, &cols);
                        pixel["twoTheta"] = json!(angles[0].to_degrees());
                        pixel["twoThetaResolution"] = json!(
                            (angles[1] - angles[0])
                                .abs()
                                .max((angles[2] - angles[0]).abs())
                                .to_degrees()
                        );
                    }
                    pixel
                };
                return Ok(Reply::metadata(json!({"ok":true,"pixel":pixel})));
            }
            "image_transform" => {
                return self.image_transform(args, defer);
            }
            "mask_edit" => {
                return self.geometric_mask(args, defer);
            }
            "mask_stroke" => {
                check_keys(args, &["points", "radius", "erase", "defer_integration"])?;
                let image = self
                    .image
                    .as_ref()
                    .ok_or("Open an image before editing its mask.")?;
                let radius = finite(&args["radius"], "Brush radius", 1.0, 300.0)?;
                let erase = args
                    .get("erase")
                    .map(|v| boolean(v, "Erase"))
                    .transpose()?
                    .unwrap_or(false);
                let points = args["points"]
                    .as_array()
                    .filter(|p| !p.is_empty() && p.len() <= 10000)
                    .ok_or("A stroke requires 1–10000 points.")?;
                let mut parsed = Vec::new();
                for point in points {
                    let point = point
                        .as_array()
                        .filter(|p| p.len() == 2)
                        .ok_or("A brush point needs x and y.")?;
                    let x = finite(&point[0], "x", -1e7, 1e7)?;
                    let y = finite(&point[1], "y", -1e7, 1e7)?;
                    parsed.push((x, y));
                }
                let mut mask = self.mask.as_ref().clone();
                for (x, y) in parsed {
                    let r0 = ((y - radius).max(0.0) as usize).min(image.shape[0]);
                    let r1 = ((y + radius + 1.0).ceil().max(0.0) as usize).min(image.shape[0]);
                    let c0 = ((x - radius).max(0.0) as usize).min(image.shape[1]);
                    let c1 = ((x + radius + 1.0).ceil().max(0.0) as usize).min(image.shape[1]);
                    for row in r0..r1 {
                        for col in c0..c1 {
                            if (col as f64 - x).powi(2) + (row as f64 - y).powi(2)
                                <= radius * radius
                            {
                                mask[row * image.shape[1] + col] = u8::from(!erase);
                            }
                        }
                    }
                }
                self.replace_mask_mode(mask, !erase);
                self.settings.use_mask = true;
                self.calculate(defer)?;
            }
            "clear_mask" => {
                self.require_image()?;
                self.replace_mask(vec![0; self.mask.len()]);
                self.calculate(defer)?;
            }
            "undo_mask" | "redo_mask" => {
                self.require_image()?;
                let current = self.mask_snapshot();
                let (source, destination) = if action == "undo_mask" {
                    (&mut self.undo, &mut self.redo)
                } else {
                    (&mut self.redo, &mut self.undo)
                };
                let previous = source.pop().ok_or("No mask edit to undo/redo.")?;
                destination.push(current);
                self.mask = previous.user;
                self.mask_mode = previous.mode;
                self.plugins.states = previous.plugins;
                self.calculate(defer)?;
            }
            "mask_plugin" => {
                return self.mask_plugin(args, defer);
            }
            "integration_phase_guides" => {
                return self.phase_guides(args);
            }
            "integration_glassure_patterns" => {
                return self.integration_glassure_patterns(args);
            }
            #[cfg(feature = "dioptrin")]
            "integration_diagnostics" => {
                let mut diagnostics = self.engine.diagnostics();
                diagnostics["retainedArrayBytes"] = self.retained_array_bytes();
                diagnostics
                    .as_object_mut()
                    .unwrap()
                    .extend(self.processing.diagnostics().as_object().unwrap().clone());
                return Ok(Reply::metadata(
                    json!({"ok":true,"integrationDiagnostics":diagnostics}),
                ));
            }
            "custom_command" if args["operation"] == "list" => {
                return Ok(Reply::metadata(
                    json!({"ok": true, "customCommands": [], "customCommandRuns": {}}),
                ));
            }
            "live_stream_connect" => {
                check_keys(
                    args,
                    &[
                        "endpoint",
                        "protocol",
                        "socket_type",
                        "topic",
                        "pulse_mode",
                        "max_frames",
                        "max_memory_mb",
                        "selected_source",
                        "discover_only",
                        "config_sources",
                        "defer_integration",
                    ],
                )?;
                let endpoint = args["endpoint"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Enter a ZeroMQ endpoint (for example tcp://host:4545).")?
                    .to_owned();
                let protocol = crate::live_stream::StreamProtocol::parse(
                    args["protocol"].as_str().unwrap_or("karabo_bridge"),
                )?;
                let socket_type = crate::live_stream::SocketKind::parse(
                    args["socket_type"].as_str().unwrap_or("REQ"),
                )?;
                let topic = args["topic"].as_str().unwrap_or("").to_owned();
                let pulse_mode = crate::live_stream::PulseReduction::parse(
                    args["pulse_mode"].as_str().unwrap_or("first"),
                )?;
                let max_frames = args
                    .get("max_frames")
                    .map(|v| integer(v, "Ring buffer max trains", 1, 500))
                    .transpose()?
                    .unwrap_or(50);
                let max_memory_mb = args
                    .get("max_memory_mb")
                    .map(|v| integer(v, "Ring buffer memory cap (MB)", 32, 4096))
                    .transpose()?
                    .unwrap_or(512);
                let selected_source = args
                    .get("selected_source")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let config_sources = self.parse_stream_mapping(&args["config_sources"])?;
                let discover = args["discover_only"] == true;
                if discover && (!config_sources.is_empty() || selected_source.is_some()) {
                    return Err("Source discovery requires an unassigned stream.".into());
                }
                self.live_stream
                    .connect(crate::live_stream::LiveStreamConnectOptions {
                        endpoint,
                        protocol,
                        socket_type,
                        topic,
                        pulse_mode,
                        max_frames,
                        max_memory_mb,
                        selected_source,
                        config_sources,
                        primary_config: (!discover).then_some(self.project.selected),
                    })?;
                self.reset_fixed_reference();
                self.revision += 1;
                return Ok(self.snapshot(false));
            }
            "live_stream_disconnect" => {
                check_keys(args, &["clear_buffer", "defer_integration"])?;
                let clear = args["clear_buffer"].as_bool().unwrap_or(false);
                self.live_stream.disconnect(clear);
                self.reset_fixed_reference();
                self.revision += 1;
                return Ok(self.snapshot(false));
            }
            "live_stream_control" => {
                check_keys(
                    args,
                    &[
                        "operation",
                        "source",
                        "config_sources",
                        "frame",
                        "direction",
                        "step",
                        "frames",
                        "configuration_index",
                        "data_path",
                        "enabled",
                        "label",
                        "run",
                        "proposal",
                        "used_frames",
                        "basis",
                        "defer_integration",
                    ],
                )?;
                let op = args["operation"]
                    .as_str()
                    .ok_or("live_stream_control requires operation.")?;
                use crate::live_stream::Playback;
                match op {
                    "reconnect_preset" | "buffer_preset" => {
                        self.live_stream.reconnect_preset(op == "buffer_preset")?;
                        self.reset_fixed_reference();
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "review_sources" => {
                        self.live_stream.review_sources();
                        self.reset_fixed_reference();
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "forget_preset" => {
                        if self.live_stream.snapshot_json()["active"] == true {
                            return Err("Disconnect before removing the preset.".into());
                        }
                        self.live_stream = Default::default();
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "assign_sources" | "buffer_sources" => {
                        let mut mapping = self.parse_stream_mapping(&args["config_sources"])?;
                        let single = mapping.is_empty();
                        if single && let Some(src) = args["source"].as_str() {
                            mapping.insert(self.project.selected, src.to_owned());
                        }
                        self.live_stream.assign_sources(
                            self.project.selected,
                            mapping,
                            single,
                            op == "buffer_sources",
                            |idx, shape| self.check_stream_assignment(idx, shape),
                        )?;
                        self.reset_fixed_reference();
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "set_playback_linked" => {
                        let enabled = boolean(&args["enabled"], "Linked playback")?;
                        let cfg = self.project.selected;
                        let live: Vec<_> = (0..self.project.configurations.len())
                            .filter(|&i| self.config_displays_live(i))
                            .collect();
                        let rollback = self.live_stream.save_view_state();
                        let paused = self.live_stream.set_linked(enabled, cfg, &live);
                        if enabled && live.contains(&cfg) {
                            let action = if paused {
                                Playback::Current
                            } else {
                                Playback::Latest
                            };
                            if let Some((train, idx, count)) =
                                self.live_stream.playback_frame(cfg, action)
                            {
                                match self.apply_live_train(&train, idx, count, defer, None) {
                                    Ok((active, updated)) => {
                                        return Ok(self.live_train_reply(active, &updated));
                                    }
                                    Err(err) => {
                                        self.live_stream.restore_view_state(rollback, true);
                                        return Err(err);
                                    }
                                }
                            } else if paused {
                                self.live_stream.restore_view_state(rollback, true);
                                return Err("No buffered match for this shot. Choose another shot or Play before linking.".into());
                            }
                        }
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "pause" => {
                        if let Some(cfg) = args.get("configuration_index") {
                            let cfg = integer(
                                cfg,
                                "Configuration",
                                0,
                                self.project.configurations.len().saturating_sub(1),
                            )?;
                            self.live_stream
                                .pause_display(cfg, self.config_displays_live(cfg));
                        } else {
                            self.live_stream.pause();
                        }
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "resume" => {
                        let config = args
                            .get("configuration_index")
                            .map(|cfg| {
                                integer(
                                    cfg,
                                    "Configuration",
                                    0,
                                    self.project.configurations.len().saturating_sub(1),
                                )
                            })
                            .transpose()?;
                        let rollback = self.live_stream.save_view_state();
                        self.live_stream.resume_config(config);
                        let latest = if let Some(cfg) = config {
                            if self.live_stream.multiple_sources() {
                                self.live_stream.playback_frame(cfg, Playback::Latest)
                            } else {
                                self.live_stream.source_frame(cfg, None)
                            }
                        } else {
                            self.live_stream.poll_playback(true)
                        };
                        if let Some((train, idx, count)) = latest {
                            let saved_project = self.project.clone();
                            let saved_checkpoint = self.checkpoint();
                            match self.apply_live_train(&train, idx, count, defer, None) {
                                Ok((active_updated, updated)) => {
                                    return Ok(self.live_train_reply(active_updated, &updated));
                                }
                                Err(err) => {
                                    self.project = saved_project;
                                    self.restore_checkpoint(saved_checkpoint);
                                    self.live_stream.restore_view_state(rollback, true);
                                    return Err(err);
                                }
                            }
                        }
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "clear_buffer" => {
                        self.live_stream.clear_buffer();
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "select_source" => {
                        let source = match args.get("source") {
                            None | Some(Value::Null) => None,
                            Some(Value::String(s)) => Some(s.clone()),
                            Some(_) => {
                                return Err("select_source source must be a string or null.".into());
                            }
                        };
                        return self.apply_selected_live_source(source, defer, false);
                    }
                    "select_frame" => {
                        let frame = integer(&args["frame"], "Frame", 1, 100_000)?;
                        let rollback = self.live_stream.save_view_state();
                        let (train, idx, count) = if self.live_stream.multiple_sources() {
                            self.live_stream
                                .playback_frame(self.project.selected, Playback::Select(frame))
                                .ok_or("No matching shot in the buffer.")?
                        } else {
                            let (mut train, idx, count) =
                                self.live_stream.select_buffer_frame(frame)?;
                            train.manual_config = Some(self.project.selected);
                            (train, idx, count)
                        };
                        let saved_project = self.project.clone();
                        let saved_checkpoint = self.checkpoint();
                        match self.apply_live_train(&train, idx, count, defer, None) {
                            Ok((active_updated, updated)) if !updated.is_empty() => {
                                return Ok(self.live_train_reply(active_updated, &updated));
                            }
                            Ok(_) => {
                                self.live_stream.restore_view_state(rollback, false);
                                self.revision += 1;
                                return Ok(self.snapshot(false));
                            }
                            Err(err) => {
                                self.project = saved_project;
                                self.restore_checkpoint(saved_checkpoint);
                                self.live_stream.restore_view_state(rollback, true);
                                return Err(err);
                            }
                        }
                    }
                    "step_frame" => {
                        let direction = args["direction"]
                            .as_i64()
                            .filter(|&d| d == -1 || d == 1)
                            .ok_or("step_frame direction must be -1 or 1.")?;
                        let step = args
                            .get("step")
                            .map(|v| integer(v, "Frame step", 1, 100_000))
                            .transpose()?
                            .unwrap_or(1);
                        let rollback = self.live_stream.save_view_state();
                        let (train, idx, count) = if self.live_stream.multiple_sources() {
                            let cfg = args
                                .get("configuration_index")
                                .map(|v| {
                                    integer(
                                        v,
                                        "Configuration",
                                        0,
                                        self.project.configurations.len().saturating_sub(1),
                                    )
                                })
                                .transpose()?
                                .unwrap_or(self.project.selected);
                            self.live_stream.playback_frame(cfg,Playback::Step(direction * step as i64))
                                .ok_or("No buffered match for the displayed shot. Choose Latest to continue.")?
                        } else if let Some(cfg) = args.get("configuration_index") {
                            let cfg = integer(
                                cfg,
                                "Configuration",
                                0,
                                self.project.configurations.len().saturating_sub(1),
                            )?;
                            self.live_stream.source_frame(cfg, Some(direction * step as i64))
                                .ok_or("The displayed frame is no longer buffered. Choose Latest to continue.")?
                        } else {
                            let (mut train, idx, count) =
                                self.live_stream.step_buffer_frame(direction, step)?;
                            train.manual_config = Some(self.project.selected);
                            (train, idx, count)
                        };
                        let saved_project = self.project.clone();
                        let saved_checkpoint = self.checkpoint();
                        match self.apply_live_train(&train, idx, count, defer, None) {
                            Ok((active_updated, updated)) if !updated.is_empty() => {
                                return Ok(self.live_train_reply(active_updated, &updated));
                            }
                            Ok(_) => {
                                self.live_stream.restore_view_state(rollback, false);
                                self.revision += 1;
                                return Ok(self.snapshot(false));
                            }
                            Err(err) => {
                                self.project = saved_project;
                                self.restore_checkpoint(saved_checkpoint);
                                self.live_stream.restore_view_state(rollback, true);
                                return Err(err);
                            }
                        }
                    }
                    "set_config_source" => {
                        let cfg_idx = integer(
                            &args["configuration_index"],
                            "Configuration",
                            0,
                            self.project.configurations.len().saturating_sub(1),
                        )?;
                        let source = args
                            .get("source")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let removing = source.is_none();
                        let prev_cfg_source = self
                            .live_stream
                            .metadata_snapshot()
                            .2
                            .get(&cfg_idx)
                            .cloned();
                        let source_changed = source.as_deref() != prev_cfg_source.as_deref();
                        let prev_dark = if source_changed {
                            let existing = self.live_stream.config_dark_for(cfg_idx);
                            self.live_stream.set_config_dark(cfg_idx, None);
                            existing
                        } else {
                            None
                        };
                        let source_clone = source.clone();
                        let prev_primary = self.live_stream.save_view_state().primary_config;
                        self.live_stream.set_config_source(cfg_idx, source);
                        if !removing
                            && let Some((mut train, idx, count)) =
                                self.live_stream.current_train_for_reapply()
                        {
                            // Binding a paused camera is explicit navigation. A saved
                            // run, however, must stay visible until Live is requested.
                            if self.config_displays_live(cfg_idx) {
                                train.manual_config = Some(cfg_idx);
                            } else if self.live_stream.is_held(cfg_idx) {
                                self.revision += 1;
                                return Ok(self.snapshot(false));
                            }
                            let source_in_train = source_clone
                                .as_deref()
                                .is_some_and(|s| train.planes.contains_key(s));
                            let saved_project = self.project.clone();
                            let saved_checkpoint = self.checkpoint();
                            match self.apply_live_train(&train, idx, count, defer, None) {
                                Ok((active_updated, updated)) if !updated.is_empty() => {
                                    return Ok(self.live_train_reply(active_updated, &updated));
                                }
                                Ok(_) => {
                                    if source_in_train {
                                        self.live_stream
                                            .set_config_source(cfg_idx, prev_cfg_source);
                                        self.live_stream.set_primary_config(prev_primary);
                                        if source_changed {
                                            self.live_stream.set_config_dark(cfg_idx, prev_dark);
                                        }
                                    }
                                    self.revision += 1;
                                    return Ok(self.snapshot(false));
                                }
                                Err(err) => {
                                    self.project = saved_project;
                                    self.restore_checkpoint(saved_checkpoint);
                                    self.live_stream.set_config_source(cfg_idx, prev_cfg_source);
                                    self.live_stream.set_primary_config(prev_primary);
                                    if source_changed {
                                        self.live_stream.set_config_dark(cfg_idx, prev_dark);
                                    }
                                    return Err(err);
                                }
                            }
                        }
                        self.revision += 1;
                        return Ok(self.snapshot(false));
                    }
                    "set_live_dark" => {
                        let cfg_idx = args
                            .get("configuration_index")
                            .map(|v| {
                                integer(
                                    v,
                                    "Configuration",
                                    0,
                                    self.project.configurations.len().saturating_sub(1),
                                )
                            })
                            .transpose()?
                            .unwrap_or(self.project.selected);
                        let prev_dark = self.live_stream.config_dark_for(cfg_idx);
                        if let Some(data_path) = args
                            .get("data_path")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            let mut dark_img = Image::prepare(Path::new(data_path), &json!({}))?;
                            dark_img.read(0)?;
                            self.check_live_dark_shape(cfg_idx, dark_img.source_shape)?;
                            let enabled =
                                args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                            let label = args
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or("Dark")
                                .to_owned();
                            let run = args.get("run").and_then(Value::as_u64);
                            let proposal = args.get("proposal").and_then(Value::as_u64);
                            let used_frames =
                                args.get("used_frames").and_then(Value::as_u64).unwrap_or(0)
                                    as usize;
                            let basis = args
                                .get("basis")
                                .and_then(Value::as_str)
                                .unwrap_or("pre-shot")
                                .to_owned();
                            let source = args
                                .get("source")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            // `dark_img.read(0)` vertically flips rows into Dioptas display order,
                            // whereas `BufferedPlane.data` is in raw top-to-bottom order; unflip here
                            // so `plane - dark` aligns row-for-row before `Image::from_in_memory`.
                            let [_h, w] = dark_img.source_shape;
                            let raw_dark: Vec<f32> = if w > 0 {
                                dark_img
                                    .values
                                    .chunks_exact(w)
                                    .rev()
                                    .flatten()
                                    .map(|&v| v as f32)
                                    .collect()
                            } else {
                                dark_img.values.iter().map(|&v| v as f32).collect()
                            };
                            self.live_stream.set_config_dark(
                                cfg_idx,
                                Some(crate::live_stream::LiveDarkPlane {
                                    enabled,
                                    shape: dark_img.source_shape,
                                    data: Arc::new(raw_dark),
                                    label,
                                    run,
                                    proposal,
                                    used_frames,
                                    basis,
                                    source,
                                }),
                            );
                        } else if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
                            self.live_stream.set_config_dark_enabled(cfg_idx, enabled)?;
                        } else {
                            self.live_stream.set_config_dark(cfg_idx, None);
                        }
                        return self.finish_live_dark_update(cfg_idx, prev_dark, defer);
                    }
                    "capture_live_dark" => {
                        let cfg_idx = args
                            .get("configuration_index")
                            .map(|v| {
                                integer(
                                    v,
                                    "Configuration",
                                    0,
                                    self.project.configurations.len().saturating_sub(1),
                                )
                            })
                            .transpose()?
                            .unwrap_or(self.project.selected);
                        let frames = args
                            .get("frames")
                            .map(|v| integer(v, "Dark frames", 1, 50))
                            .transpose()?
                            .unwrap_or(10);
                        let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        let mut dark = self.live_stream.capture_dark_for_config(cfg_idx, frames)?;
                        dark.enabled = enabled;
                        self.check_live_dark_shape(cfg_idx, dark.shape)?;
                        let prev_dark = self.live_stream.config_dark_for(cfg_idx);
                        self.live_stream.set_config_dark(cfg_idx, Some(dark));
                        return self.finish_live_dark_update(cfg_idx, prev_dark, defer);
                    }
                    other => {
                        return Err(format!(
                            "Unsupported live_stream_control operation '{other}'."
                        ));
                    }
                }
            }
            "live_stream_poll" => {
                check_keys(args, &["defer_integration", "skip_raw_image"])?;
                let skip_raw_image = args["skip_raw_image"] == true;
                if let Some((train, idx, count)) = polled_train {
                    let saved_project = self.project.clone();
                    let saved_checkpoint = self.checkpoint();
                    let was_ready = self.combination_ready();
                    match self.apply_live_train(&train, idx, count, defer, None) {
                        Ok((true, updated)) => {
                            return Ok(self.live_train_reply_with_options(
                                true,
                                &updated,
                                skip_raw_image,
                            ));
                        }
                        Ok((false, updated)) if !updated.is_empty() => {
                            let active_indices = self.active_combination_indices();
                            let combine_affected = (self.combination.patterns
                                || self.combination.cakes)
                                && (was_ready || self.combination_ready())
                                && updated.iter().any(|cfg| active_indices.contains(cfg));
                            // Refresh the Combine controls on the first live frame of a
                            // calibrated companion. Keep subsequent background polls cheap.
                            let sources_changed = self.settings.calibrated
                                && updated.iter().any(|&cfg| {
                                    active_indices.contains(&cfg)
                                        && saved_project.configurations[cfg].as_ref().is_some_and(
                                            |c| {
                                                c.state.settings.calibrated
                                                    && c.state.image.as_ref().is_none_or(|im| {
                                                        im.options["live_stream"] != true
                                                    })
                                            },
                                        )
                                });
                            if combine_affected || sources_changed {
                                return Ok(self.live_train_reply_with_options(
                                    false,
                                    &updated,
                                    skip_raw_image,
                                ));
                            }
                            self.revision += 1;
                            return Ok(Reply::metadata(json!({
                                "ok": true,
                                "unchanged": true,
                                "liveStream": self.live_status(),
                                "liveStreamUpdatedConfigs": updated,
                            })));
                        }
                        Ok((false, _)) => {}
                        Err(err) => {
                            self.project = saved_project;
                            self.restore_checkpoint(saved_checkpoint);
                            self.live_stream.pause_with_error(err);
                        }
                    }
                }
                return Ok(Reply::metadata(json!({
                    "ok": true,
                    "unchanged": true,
                    "liveStream": self.live_status(),
                })));
            }
            _ => {
                return Err(format!(
                    "Command {action} is not migrated to the Rust backend yet. No Python fallback was used."
                ));
            }
        }
        self.revision += 1;
        Ok(self.snapshot(true))
    }

    fn live_train_reply(&mut self, active_updated: bool, updated_configs: &[usize]) -> Reply {
        self.live_train_reply_with_options(active_updated, updated_configs, false)
    }

    fn live_train_reply_with_options(
        &mut self,
        active_updated: bool,
        updated_configs: &[usize],
        skip_raw_image: bool,
    ) -> Reply {
        self.revision += 1;
        let mut reply = self.snapshot_with_options(active_updated, true, true, skip_raw_image);
        if !updated_configs.is_empty() {
            reply.result["liveStreamUpdatedConfigs"] = json!(updated_configs);
        }
        reply
    }

    fn check_live_dark_shape(&self, cfg_idx: usize, dark_shape: [usize; 2]) -> Result<(), String> {
        let cur_img = if cfg_idx == self.project.selected {
            self.image.as_ref()
        } else {
            self.project
                .configurations
                .get(cfg_idx)
                .and_then(|c| c.as_ref())
                .and_then(|c| c.state.image.as_ref())
        };
        if let Some(cur) = cur_img
            && cur.options.get("live_stream") == Some(&json!(true))
            && cur.source_shape != dark_shape
        {
            return Err(format!(
                "Live dark dimensions ({}×{}) do not match live stream detector ({}×{}).",
                dark_shape[0], dark_shape[1], cur.source_shape[0], cur.source_shape[1]
            ));
        }
        Ok(())
    }

    // During a companion update the original configuration is temporarily
    // held in a checkpoint outside the project slots.
    pub(super) fn detector_view(
        &self,
        idx: usize,
    ) -> Option<(&Image, &crate::processing::Processing)> {
        if idx == self.project.selected {
            Some((self.image.as_ref()?, &self.processing))
        } else {
            let state = &self.project.configurations.get(idx)?.as_ref()?.state;
            Some((state.image.as_ref()?, &state.processing))
        }
    }

    fn live_status(&self) -> Value {
        let mut status = self.live_stream.snapshot_for_config(self.project.selected);
        if status["active"] != true {
            return status;
        }
        // Report the correction on the displayed pixels, even if a different
        // reference is armed for the next arrival or this detector is paused.
        let mut applied = json!({});
        for idx in 0..self.project.configurations.len() {
            let Some((image, processing)) = self.detector_view(idx) else {
                continue;
            };
            if image.options["live_stream"] != true {
                continue;
            }
            let label = if image.manages_dark() {
                image.options["live_dark_label"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Live")
                    .to_owned()
            } else if processing.uses_background(image) {
                processing
                    .run_dark
                    .as_ref()
                    .and_then(|d| d.run)
                    .map_or_else(|| "Manual".to_owned(), |run| format!("r{run:04}"))
            } else {
                "off".to_owned()
            };
            applied[idx.to_string()] = json!(label);
        }
        status["appliedDarks"] = applied;
        status
    }

    fn config_displays_live(&self, cfg_idx: usize) -> bool {
        self.detector_view(cfg_idx)
            .is_some_and(|(image, _)| image.options["live_stream"] == true)
    }

    fn finish_live_dark_update(
        &mut self,
        cfg_idx: usize,
        prev_dark: Option<crate::live_stream::LiveDarkPlane>,
        defer: bool,
    ) -> Result<Reply, String> {
        if self.live_stream.owns_config(cfg_idx)
            && self.config_displays_live(cfg_idx)
            && let Some((mut train, idx, count)) = self.live_stream.train_for_dark_update(cfg_idx)
        {
            train.manual_config = Some(cfg_idx);
            let saved_project = self.project.clone();
            let saved_checkpoint = self.checkpoint();
            match self.apply_live_train(&train, idx, count, defer, Some(cfg_idx)) {
                Ok((active_updated, updated)) => {
                    return Ok(self.live_train_reply(active_updated, &updated));
                }
                Err(err) => {
                    self.project = saved_project;
                    self.restore_checkpoint(saved_checkpoint);
                    self.live_stream.set_config_dark(cfg_idx, prev_dark);
                    return Err(err);
                }
            }
        }
        self.revision += 1;
        Ok(self.snapshot(false))
    }

    fn apply_selected_live_source(
        &mut self,
        source: Option<String>,
        defer: bool,
        error_if_empty: bool,
    ) -> Result<Reply, String> {
        let active_cfg = self.project.selected;
        let owns_active = self.live_stream.owns_config(active_cfg);
        let (_, prev_selected_source, prev_config_sources) = self.live_stream.metadata_snapshot();
        let has_other_mapped = prev_config_sources.keys().any(|&idx| idx != active_cfg);
        let prev_cfg_source = prev_config_sources.get(&active_cfg).cloned();
        let prev_effective_source = prev_cfg_source
            .as_deref()
            .or(prev_selected_source.as_deref())
            .map(str::to_owned);
        let rollback = self.live_stream.save_view_state();
        if !has_other_mapped && prev_cfg_source.is_some() {
            self.live_stream.set_config_source(active_cfg, None);
            self.live_stream.set_primary_config(Some(active_cfg));
        }
        let selected_train = self.live_stream.select_source(source);
        let resolved_source = self.live_stream.metadata_snapshot().1;
        let update_mapped_active = has_other_mapped && (owns_active || error_if_empty);
        let restore_single_mapped = !has_other_mapped && prev_cfg_source.is_some();
        if update_mapped_active {
            if let Some(resolved) = resolved_source.clone() {
                self.live_stream
                    .set_config_source(active_cfg, Some(resolved));
            }
        } else if !has_other_mapped && error_if_empty && !owns_active {
            self.live_stream.set_primary_config(Some(active_cfg));
        }
        let dark_target_cfg = if update_mapped_active {
            resolved_source.as_ref().map(|_| active_cfg)
        } else if !has_other_mapped {
            if owns_active || error_if_empty {
                Some(active_cfg)
            } else {
                rollback.primary_config
            }
        } else {
            None
        };
        let prev_dark_target_src = if update_mapped_active {
            prev_cfg_source.as_deref()
        } else {
            prev_effective_source.as_deref()
        };
        let source_changed =
            dark_target_cfg.is_some() && resolved_source.as_deref() != prev_dark_target_src;
        let prev_dark = if source_changed && let Some(cfg) = dark_target_cfg {
            let existing = self.live_stream.config_dark_for(cfg);
            self.live_stream.set_config_dark(cfg, None);
            existing
        } else {
            None
        };
        if let Some((mut train, idx, count)) = selected_train {
            train.manual_config = Some(active_cfg);
            let saved_project = self.project.clone();
            let saved_checkpoint = self.checkpoint();
            match self.apply_live_train(&train, idx, count, defer, None) {
                Ok((active_updated, updated)) if !updated.is_empty() => {
                    Ok(self.live_train_reply(active_updated, &updated))
                }
                Ok(_) => {
                    if update_mapped_active || restore_single_mapped {
                        self.live_stream
                            .set_config_source(active_cfg, prev_cfg_source);
                    }
                    if source_changed && let Some(cfg) = dark_target_cfg {
                        self.live_stream.set_config_dark(cfg, prev_dark);
                    }
                    self.live_stream.restore_view_state(rollback, false);
                    self.revision += 1;
                    Ok(self.snapshot(false))
                }
                Err(err) => {
                    self.project = saved_project;
                    self.restore_checkpoint(saved_checkpoint);
                    if update_mapped_active || restore_single_mapped {
                        self.live_stream
                            .set_config_source(active_cfg, prev_cfg_source);
                    }
                    if source_changed && let Some(cfg) = dark_target_cfg {
                        self.live_stream.set_config_dark(cfg, prev_dark);
                    }
                    self.live_stream.restore_view_state(rollback, true);
                    Err(err)
                }
            }
        } else if error_if_empty {
            if update_mapped_active || restore_single_mapped {
                self.live_stream
                    .set_config_source(active_cfg, prev_cfg_source);
            }
            if source_changed && let Some(cfg) = dark_target_cfg {
                self.live_stream.set_config_dark(cfg, prev_dark);
            }
            self.live_stream.restore_view_state(rollback, true);
            Err("Live stream buffer is empty.".into())
        } else {
            self.revision += 1;
            Ok(self.snapshot(false))
        }
    }
    fn require_image(&self) -> Result<(), String> {
        if self.image.is_some() {
            Ok(())
        } else {
            Err("Open an image first.".into())
        }
    }
    pub(super) fn open_image_model(
        &mut self,
        args: &Value,
        defer: bool,
    ) -> Result<Option<Reply>, String> {
        check_keys(
            args,
            &[
                "path",
                "frame",
                "dataset",
                "follow_external_links",
                "hdf5_bindings",
                "hdf5_printf",
                "hdf5_snapshot",
                "source_frame",
                "cbf_dialect",
                "defer_integration",
                "directory",
                "pattern_only",
                "multiple",
                "batch_mode",
                "output_directory",
                "reset_calibration",
                "keep_calibration",
                "reset_image_state",
                "detect_calibrant",
            ],
        )?;
        let detect_calibrant = args
            .get("detect_calibrant")
            .map(|v| boolean(v, "Detect calibrant"))
            .transpose()?
            .unwrap_or(false);
        let file = path(args)?;
        let file = if !file.is_absolute() {
            args["directory"]
                .as_str()
                .map_or_else(|| file.to_path_buf(), |d| Path::new(d).join(file))
        } else {
            file.to_path_buf()
        };
        let mut trace =
            crate::frame_trace::FrameTrace::new("open-image", args["frame"].as_u64().unwrap_or(0));
        let mut image = if let Some(reused) = self
            .image
            .as_ref()
            .and_then(|current| current.reuse_same_file(&file, args))
        {
            reused?
        } else {
            match Image::prepare(&file, args) {
                Ok(image) => image,
                Err(error) => {
                    self.control.check()?;
                    if let Ok(Some(request)) = Image::binding_request(&file, args) {
                        return Ok(Some(Reply::deferred(
                            crate::protocol::wire_contract::DecisionKind::Hdf5Source,
                            request,
                        )));
                    }
                    return Err(error);
                }
            }
        };
        if let Some(frame) = args.get("source_frame") {
            let frame = frame
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("Invalid retained source frame.")?;
            image.frame = frame.min(image.frames - 1);
        }
        trace.mark("metadata");
        if let Some(reply) = self.image_change(&image, args)? {
            return Ok(Some(reply));
        }
        let first_image = self.image.is_none();
        let path_changed = self.image.as_ref().is_none_or(|old| old.path != image.path);
        let coordinates_changed = self
            .image
            .as_ref()
            .is_some_and(|old| old.source_shape != image.source_shape);
        let reset_calibration = args["reset_calibration"] == true;
        if reset_calibration {
            self.reset_detector_state()?;
        }
        if coordinates_changed && !reset_calibration {
            self.reset_image_coordinates(image.source_shape);
        }
        self.assign_image_detector(&image)?;

        image.orient(&self.settings.transformations, &self.control)?;
        self.settings.geometry.sync_shape(image.shape)?;
        #[cfg(feature = "dioptrin")]
        let prepared = {
            let options = self.integration_options();
            let load_mask = if self.settings.calibrated
                && !coordinates_changed
                && !defer
                && !self.processing.active()
                && !options.pyfai
            {
                image
                    .combined_source(image.frame)?
                    .map(|source| self.integration_mask(source.shape))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let frame = image.frame;
            self.engine.load_frame(
                &mut image,
                frame,
                (self.settings.calibrated
                    && !coordinates_changed
                    && !defer
                    && !self.processing.active())
                .then_some((&self.settings.geometry, load_mask.as_slice(), &options)),
                &self.control,
            )?
        };
        #[cfg(not(feature = "dioptrin"))]
        image.read(image.frame)?;
        trace.mark("decode and warm-plan handoff");
        self.publish_image(image)?;
        let auto_mask_notice = if first_image || coordinates_changed || reset_calibration {
            self.auto_mask_detector_gaps()?
        } else {
            None
        };
        let mut calibrant_notice = None;
        if detect_calibrant
            && path_changed
            && !self.settings.calibrated
            && let Some(reference) = self.calibration.reference_from_filename(&file)
        {
            if reference.name != self.calibration.reference.name {
                let before_cal = self.calibration_snapshot();
                calibrant_notice = Some(format!("Calibrant {} from filename", reference.name));
                self.calibration.picks.clear();
                self.calibration.reference = reference;
                self.calibration.reference_chosen = true;
                self.calibration.reference_wavelength = self.calibration.start[6];
                let after_cal = self.calibration_snapshot();
                self.calibration_history.record(
                    "open_image",
                    before_cal,
                    after_cal,
                    self.revision + 1,
                );
            } else {
                self.calibration.reference = reference;
                self.calibration.reference_chosen = true;
                self.calibration.reference_wavelength = self.calibration.start[6];
            }
        }
        trace.mark("display preparation");
        #[cfg(feature = "dioptrin")]
        {
            self.prepared = prepared;
        }
        self.calculate_products(
            defer,
            !args
                .get("pattern_only")
                .map_or(Ok(false), |v| boolean(v, "Pattern only"))?,
        )?;
        trace.mark("processing masks and integration");
        if reset_calibration
            || coordinates_changed
            || calibrant_notice.is_some()
            || auto_mask_notice.is_some()
        {
            self.revision += 1;
            let mut reply = self.snapshot(true);
            if reset_calibration {
                reply.result["calibrationReset"] = json!(true);
            } else if coordinates_changed {
                reply.result["imageStateReset"] = json!(true);
            }
            if let Some(notice) = calibrant_notice {
                reply.result["calibrantNotice"] = json!(notice);
                if !reset_calibration && !coordinates_changed {
                    reply.result["nextRing"] = json!(1);
                }
            }
            if let Some(notice) = auto_mask_notice {
                reply.result["autoMaskNotice"] = json!(notice);
            }
            return Ok(Some(reply));
        }
        Ok(None)
    }
    fn auto_mask_detector_gaps(&mut self) -> Result<Option<String>, String> {
        let Some(image) = self.image.as_ref() else {
            return Ok(None);
        };
        if self.mask_filename.is_some() || self.mask.iter().any(|&v| v != 0) {
            return Ok(None);
        }
        if self
            .physical_mask_for(image.shape, Some(image))?
            .is_some_and(|m| m.iter().any(|&v| v != 0))
        {
            return Ok(None);
        }
        let Some(layout) = calibration::detect_detector_modules_in_image(
            &image.values,
            image.shape,
            Some(&image.source_dtype),
            false,
        ) else {
            return Ok(None);
        };
        let gap_mask = calibration::gap_mask_for_layout(layout, image.shape);
        self.replace_mask(gap_mask);
        self.settings.use_mask = true;
        Ok(Some(format!(
            "Auto-masked {}×{} detector gaps ({}×{} px)",
            layout.module_rows, layout.module_cols, layout.gap_height, layout.gap_width,
        )))
    }
    fn assign_image_detector(&mut self, image: &Image) -> Result<(), String> {
        if self.settings.geometry.auto_assign
            && !self.settings.calibrated
            && self.settings.transformations.is_empty()
        {
            let (description, pixels) = image.detector_hints();
            let found = dioptrin::detector::identify(image.source_shape, pixels, &description);
            let g = &mut self.settings.geometry;
            if let Some(d) = found.selected {
                d.binning(image.source_shape)?;
                [g.pixel1, g.pixel2] = d.effective_pixels(image.source_shape);
                g.detector = Some(Arc::new(d));
            }
            g.auto_assign = false;
            g.assignment = Some(found.reason);
            g.candidates = found.candidates;
        }
        Ok(())
    }
    fn publish_image(&mut self, image: Image) -> Result<(), String> {
        self.publish_image_inner(image, false)
    }

    fn publish_image_inner(&mut self, mut image: Image, lazy_raster: bool) -> Result<(), String> {
        image.orient(&self.settings.transformations, &self.control)?;
        self.integration_history = Default::default();
        // Opening a reference image or live ZMQ stream must not redirect an
        // active acquisition watcher or local input folder.
        let is_live = image.options.get("live_stream") == Some(&json!(true));
        if !is_live && self.live_stream.owns_config(self.project.selected) {
            self.live_stream.hold_config(self.project.selected, false);
        }
        if !self.files.auto_process && !is_live {
            self.files.image_directory = image
                .path
                .parent()
                .unwrap_or(Path::new("."))
                .to_string_lossy()
                .into_owned();
        }
        #[cfg(feature = "dioptrin")]
        {
            self.prepared = None;
        }
        self.image_generation += 1;
        self.retain_inspection(image.shape);
        self.processed_values = None;
        self.processed_raster = None;
        self.calibration.picks.clear();
        self.calibration.rms = None;
        self.calibration_history = History::default();
        self.image_raster = if lazy_raster {
            None
        } else {
            Some(Raster::image(&image.values, image.shape))
        };
        if self
            .image
            .as_ref()
            .is_none_or(|old| old.shape != image.shape)
        {
            self.settings.roi = None;
            self.mask = Arc::new(vec![0; image.values.len()]);
            self.mask_filename = None;
            self.undo.clear();
            self.redo.clear();
        }
        // calculate_products refreshes the effective mask before publishing the
        // reply. Retain a same-shape mask for comparison instead of hashing an
        // intermediate user-only mask that would immediately be replaced.
        if self
            .image
            .as_ref()
            .is_none_or(|old| old.shape != image.shape)
        {
            self.mask_raster = None;
        }
        self.image = Some(image);
        self.pattern = None;
        self.cake = None;
        self.cake_values = None;
        self.elapsed_ms = None;
        Ok(())
    }
    fn replace_mask(&mut self, mask: Vec<u8>) {
        self.replace_mask_mode(mask, self.mask_mode);
    }
    fn replace_mask_mode(&mut self, mask: Vec<u8>, mode: bool) {
        // Bound history payloads to 128 MiB, including redo. No unbounded list
        // of full-resolution masks is retained.
        let before = self.mask_snapshot();
        self.mask = Arc::new(mask);
        self.mask_mode = mode;
        self.record_mask(before);
    }
    fn mask_snapshot(&self) -> MaskSnapshot {
        MaskSnapshot {
            mode: self.mask_mode,
            user: self.mask.clone(),
            plugins: self.plugins.states.clone(),
        }
    }
    fn record_mask(&mut self, before: MaskSnapshot) {
        if before == self.mask_snapshot() {
            return;
        }
        self.undo.push(before);
        self.redo.clear();
        while self.undo.len() > 1
            && (self.undo.len() > 128
                || self.undo.iter().map(|s| s.user.len() + 4096).sum::<usize>() > 128 * 1024 * 1024)
        {
            self.undo.remove(0);
        }
    }
    #[cfg(feature = "dioptrin")]
    pub(super) fn native_geometry_for(
        &self,
        geometry: &Geometry,
        shape: [usize; 2],
    ) -> Result<dioptrin::geometry::Geometry, String> {
        let mut cache = self.native_geometry_cache.borrow_mut();
        if let Some(pos) = cache
            .iter()
            .position(|(parameters, size, _)| parameters == geometry && *size == shape)
        {
            let g = cache[pos].2.clone();
            if pos + 1 != cache.len() {
                let entry = cache.remove(pos);
                cache.push(entry);
            }
            return Ok(g);
        }
        let g = geometry.native_geometry(shape)?;
        if cache.len() >= 8 {
            cache.remove(0);
        }
        cache.push((geometry.clone(), shape, g.clone()));
        Ok(g)
    }
    #[cfg(feature = "dioptrin")]
    fn native_geometry(&self, shape: [usize; 2]) -> Result<dioptrin::geometry::Geometry, String> {
        self.native_geometry_for(&self.settings.geometry, shape)
    }
    fn physical_mask(&self, shape: [usize; 2]) -> Result<Option<Arc<Vec<u8>>>, String> {
        self.physical_mask_for(shape, self.image.as_ref())
    }
    fn physical_mask_for(
        &self,
        shape: [usize; 2],
        image: Option<&Image>,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        self.physical_mask_for_detector(&self.settings, shape, image)
    }
    fn physical_mask_for_detector(
        &self,
        settings: &Settings,
        shape: [usize; 2],
        image: Option<&Image>,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        let Some(d) = &settings.geometry.detector else {
            return Ok(None);
        };
        let mut cache = self.detector_mask.borrow_mut();
        let source = image
            .filter(|i| i.shape == shape && d.name.starts_with("Eiger"))
            .map(|i| {
                (
                    i.path.clone(),
                    crate::image::FileIdentity::read(&i.path).ok(),
                    i.source_dtype.clone(),
                    i.options.clone(),
                    i.derived,
                )
            });
        if let Some(pos) = cache.iter().position(|entry| {
            entry.shape == shape
                && Arc::ptr_eq(d, &entry.detector)
                && entry.source == source
                && entry
                    .probe_frame
                    .is_none_or(|frame| image.is_some_and(|i| i.frame == frame))
        }) {
            let mask = cache[pos].mask.clone();
            if pos + 1 != cache.len() {
                let entry = cache.remove(pos);
                cache.push(entry);
            }
            return Ok(Some(mask));
        }
        let mut values = d.builtin_mask(shape)?;
        let established = if source.is_some()
            && let Some(image) = image
        {
            crate::detector_mask::extend_gaps(
                &mut values,
                &image.values,
                shape,
                &image.source_dtype,
            )
        } else {
            true
        };
        let values = Arc::new(values);
        if cache.len() >= 8 {
            cache.remove(0);
        }
        cache.push(DetectorMaskCache {
            detector: d.clone(),
            shape,
            source,
            probe_frame: if established {
                None
            } else {
                image.map(|i| i.frame)
            },
            mask: values.clone(),
        });
        Ok(Some(values))
    }
    fn refresh_masks(&mut self, control: &Control) -> Result<(), String> {
        if let Some(image) = &self.image {
            // Publish caches, display and effective mask together only after
            // all enabled plugins have completed successfully.
            let mut plugins = self.plugins.clone();
            self.settings.geometry.validate_shape(image.shape)?;
            let mut combined = plugins.refresh(
                &self.scientific_values(),
                image.shape,
                self.scientific_generation,
                self.settings.calibrated.then_some(&self.settings.geometry),
                &self.mask,
                control,
            )?;
            if let Some(built) = self.physical_mask(image.shape)? {
                for (v, b) in combined.iter_mut().zip(built.iter()) {
                    *v |= *b;
                }
            }
            self.plugins = plugins;
            let combined = Arc::new(combined);
            if self.mask_raster.as_ref().is_none_or(|raster| {
                raster.metadata["width"].as_u64() != Some(image.shape[1] as u64)
                    || raster.metadata["height"].as_u64() != Some(image.shape[0] as u64)
                    || raster.buffer.bytes.as_slice() != combined.as_slice()
            }) {
                self.mask_raster = Some(Raster::shared_mask(combined.clone(), image.shape));
            }
            // Equal masks share the same immutable owner as the display/count
            // cache; temporary bulk-workflow masks still use the count fallback.
            self.effective_mask = self.mask_raster.as_ref().unwrap().buffer.bytes.clone();
        }
        Ok(())
    }
    fn mask_plugin(&mut self, args: &Value, defer: bool) -> Result<Reply, String> {
        self.require_image()?;
        check_keys(
            args,
            &[
                "name",
                "enabled",
                "settings",
                "imprint",
                "defer_integration",
            ],
        )?;
        let name = args["name"].as_str().ok_or("Choose a mask plugin.")?;
        let imprint = args
            .get("imprint")
            .map(|v| boolean(v, "Imprint"))
            .transpose()?
            .unwrap_or(false);
        let mut plugins = self.plugins.clone();
        let index = plugins.edit(name, args.get("enabled"), args.get("settings"))?;
        let image = self.image.as_ref().unwrap();
        let mut user = self.mask.as_ref().clone();
        let control = self.control.clone();
        plugins.refresh(
            &self.scientific_values(),
            image.shape,
            self.scientific_generation,
            self.settings.calibrated.then_some(&self.settings.geometry),
            &user,
            &control,
        )?;
        if imprint {
            if !plugins.states[index].enabled {
                return Err("Enable the plugin before imprinting its mask.".into());
            }
            for (out, &v) in user.iter_mut().zip(plugins.mask(index).unwrap()) {
                *out |= v;
            }
            plugins.states[index].enabled = false;
        }
        control.check()?;
        let before = self.mask_snapshot();
        let old_plugins = std::mem::replace(&mut self.plugins, plugins);
        self.mask = Arc::new(user);
        let old_use = self.settings.use_mask;
        self.settings.use_mask = true;
        let previous = (
            self.pattern.take(),
            self.cake.take(),
            self.cake_values.take(),
            self.elapsed_ms,
            self.mask_raster.clone(),
            self.effective_mask.clone(),
        );
        #[cfg(feature = "dioptrin")]
        let previous_sigma = self.sigma.take();
        let outcome = self.calculate(defer).and_then(|_| control.check());
        control.finish();
        if let Err(error) = outcome {
            self.mask = before.user;
            self.plugins = old_plugins;
            self.settings.use_mask = old_use;
            (
                self.pattern,
                self.cake,
                self.cake_values,
                self.elapsed_ms,
                self.mask_raster,
                self.effective_mask,
            ) = previous;
            #[cfg(feature = "dioptrin")]
            {
                self.sigma = previous_sigma;
            }
            return Err(error);
        }
        self.record_mask(before);
        self.revision += 1;
        Ok(self.snapshot(false))
    }
    fn calculate(&mut self, defer: bool) -> Result<(), String> {
        self.calculate_products_inner(defer, true, false)
    }
    fn apply_integration_settings(
        &mut self,
        args: &Value,
        run_calculate: bool,
    ) -> Result<(), String> {
        let defer = args
            .get("defer_integration")
            .map(|v| boolean(v, "Defer integration"))
            .transpose()?
            .unwrap_or(false);
        let mut candidate = self.settings.clone();
        let object = args
            .as_object()
            .ok_or("Integration settings must be an object.")?;
        for (key, value) in object {
            match key.as_str() {
                "unit" => {
                    candidate.unit = match value.as_str() {
                        Some(v @ ("2th_deg" | "q_A^-1" | "d_A")) => v.into(),
                        _ => return Err("Unsupported integration unit.".into()),
                    }
                }
                "bins" => {
                    candidate.automatic_binning = value.is_null();
                    if !value.is_null() {
                        candidate.bins = integer(value, "Radial bins", 1, 100000)?;
                    }
                }
                "cake_bins" => candidate.cake_bins = integer(value, "Cake bins", 1, 10000)?,
                "use_mask" => candidate.use_mask = boolean(value, key)?,
                "transparent_mask" => candidate.transparent_mask = boolean(value, key)?,
                "polarization" => {
                    candidate.polarization = finite(value, "Polarization", -1.0, 1.0)?
                }
                "poisson_errors" => candidate.errors = boolean(value, key)?,
                "solid_angle" => candidate.solid_angle = boolean(value, key)?,
                "supersampling" => candidate.supersampling = integer(value, key, 1, 20)?,
                "method" => { /* Applied after the sampling factor, independently of JSON key order. */
                }
                "trim_zeros" => candidate.trim_zeros = boolean(value, key)?,
                "auto_save" => candidate.auto_save = boolean(value, key)?,
                "azimuthal_std" => candidate.spread = boolean(value, key)?,
                "spottiness_relative" => candidate.spottiness_relative = boolean(value, key)?,
                "sparse_layout" => {
                    candidate.csc = match value.as_str() {
                        Some("csc" | "auto") => true,
                        Some("csr") => false,
                        _ => {
                            return Err("Choose automatic, CSC or CSR sparse layout.".into());
                        }
                    };
                    candidate.auto_layout = value.as_str() == Some("auto");
                }
                "compute_backend" => {
                    let raw = value
                        .as_str()
                        .ok_or("Choose automatic, CPU or GPU compute backend.")?;
                    candidate.compute_backend = crate::gpu::ComputeBackend::parse(raw)?;
                }
                "gpu_precision" => {
                    let raw = value
                        .as_str()
                        .ok_or("Choose f32, f32_compensated or f64 GPU precision.")?;
                    candidate.gpu_precision = crate::gpu::GpuPrecision::parse(raw)?;
                }
                "azimuth_range" => candidate.azimuth = optional_azimuth(value)?,
                "cake_azimuth_range" => candidate.cake_azimuth = optional_azimuth(value)?,
                "formats" => {
                    let entries = value
                        .as_array()
                        .filter(|a| !a.is_empty())
                        .ok_or("Choose at least one pattern format.")?;
                    candidate.formats = entries
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .filter(|s| [".xy", ".xye", ".chi", ".dat", ".fxye"].contains(s))
                                .map(str::to_string)
                                .ok_or("Choose a supported pattern format.")
                        })
                        .collect::<Result<_, _>>()?;
                }
                "defer_integration" => {
                    boolean(value, key)?;
                }
                _ => {
                    return Err(format!(
                        "Option {key} is not supported by the native backend yet; the previous settings were retained."
                    ));
                }
            }
        }
        if let Some(method) = args.get("method") {
            match method.as_str() {
                Some("polygon") => {
                    candidate.pyfai_splitting = false;
                    candidate.supersampling = 1;
                }
                Some("subpixel") => {
                    candidate.pyfai_splitting = false;
                    candidate.supersampling = candidate.supersampling.max(2);
                }
                Some("pyfai_full" | "pyfai") => {
                    candidate.pyfai_splitting = true;
                    candidate.supersampling = 1;
                }
                _ => {
                    return Err("Choose polygon, pyFAI-compatible or subpixel integration.".into());
                }
            }
        } else if args.get("supersampling").is_some() {
            candidate.pyfai_splitting = false;
        }
        if candidate
            .bins
            .checked_mul(candidate.cake_bins)
            .is_none_or(|n| n > 4_000_000)
        {
            return Err("Cake output exceeds four million bins.".into());
        }
        if !candidate.errors
            && candidate
                .formats
                .iter()
                .any(|v| v == ".xye" || v == ".fxye")
        {
            return Err("Enable Calculate Poisson errors for XYE/FXYE output.".into());
        }
        if candidate.unit != self.settings.unit {
            self.patterns
                .convert_unit(&candidate.unit, candidate.geometry.wavelength)?;
        }
        let display_only = object.len() == 1 && object.contains_key("spottiness_relative");
        // Unit buttons change the 1D grid but only relabel an existing cake.
        let unit_only = object
            .keys()
            .all(|k| k == "unit" || (k == "defer_integration" && !defer));
        self.settings = candidate;
        if run_calculate {
            if display_only {
                // Changing the diagnostic statistic uses the same native samples.
            } else if unit_only && !defer {
                self.calculate_preserving_cake()?;
            } else {
                self.calculate(defer)?;
            }
        }
        Ok(())
    }
    pub(super) fn calculate_preserving_cake(&mut self) -> Result<(), String> {
        let retained = (self.cake.take(), self.cake_values.take());
        self.calculate_products(false, false)?;
        (self.cake, self.cake_values) = retained;
        let combine_cakes_ready = self.combination_cakes_active();
        if self.control.cake_requested()
            && self.cake.is_none()
            && self.image.is_some()
            && self.settings.calibrated
            && !combine_cakes_ready
        {
            self.ensure_cake()?;
        }
        Ok(())
    }
    pub(super) fn ensure_cake(&mut self) -> Result<(), String> {
        self.control.request_cake(true);
        self.require_image()?;
        if !self.settings.calibrated {
            return Err("Load a calibration before requesting a cake.".into());
        }
        #[cfg(feature = "dioptrin")]
        {
            self.run_pending_auto_match()?;
            if self.combination_cakes_active() {
                if self.combination.cake.is_none() {
                    self.refresh_combination()?;
                    if self.combination.patterns
                        && self.combination.pattern.is_some()
                        && self.extend_phase_reflections_for_range()
                    {
                        self.rebuild_pattern()?;
                    }
                }
                return Ok(());
            }
            if self.cake.is_none() {
                self.control.check()?;
                self.prepare_processing()?;
                self.refresh_masks(&self.control.clone())?;
                let shape = self.image.as_ref().unwrap().shape;
                let (cake, values) = self.engine.integrate_cake(
                    &self.scientific_values(),
                    shape,
                    &self.settings.geometry,
                    &self.integration_mask(shape),
                    &self.integration_options(),
                )?;
                self.control.check()?;
                self.cake = Some(cake);
                self.cake_values = Some(Arc::new(values));
            }
            Ok(())
        }
        #[cfg(not(feature = "dioptrin"))]
        Err("Cake calculation requires the native Dioptrin engine.".into())
    }
    fn calculate_products(&mut self, defer: bool, include_cake: bool) -> Result<(), String> {
        self.calculate_products_inner(defer, include_cake, false)
    }
    fn calculate_products_inner(
        &mut self,
        defer: bool,
        include_cake: bool,
        lazy_raster: bool,
    ) -> Result<(), String> {
        #[cfg(feature = "dioptrin")]
        let include_cake =
            include_cake && self.control.cake_requested() && !self.combination_cakes_active();
        #[cfg(not(feature = "dioptrin"))]
        let _ = include_cake;
        self.control.check()?;
        if let Some(image) = &self.image {
            self.settings.geometry.sync_shape(image.shape)?;
        }
        self.prepare_processing_inner(lazy_raster)?;
        self.refresh_masks(&self.control.clone())?;
        if self.image.is_none() && self.patterns.imported && !defer {
            self.extend_phase_reflections_for_range();
            return self.rebuild_pattern();
        }
        self.pattern = None;
        self.cake = None;
        self.cake_values = None;
        self.elapsed_ms = None;
        #[cfg(feature = "dioptrin")]
        {
            self.sigma = None;
        }
        #[cfg(feature = "dioptrin")]
        let skip_for_combination = self.combination_patterns_active()
            && !include_cake
            && !self.settings.auto_save
            && !self.files.auto_process
            && !self.patterns.background.enabled
            && !self.force_standalone_integration;
        #[cfg(not(feature = "dioptrin"))]
        let skip_for_combination = false;
        if defer || skip_for_combination {
            #[cfg(feature = "dioptrin")]
            {
                self.prepared = None;
            }
            if let Some(image) = &self.image {
                let pattern_name = if image.frames > 1 {
                    format!(
                        "{}_{:05}",
                        image.path.file_stem().unwrap_or_default().to_string_lossy(),
                        image.frame
                    )
                } else {
                    image
                        .path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                };
                self.patterns
                    .set_identity(&self.settings.unit, &pattern_name, None, false);
            } else {
                self.patterns.raw = None;
                self.patterns.extracted = None;
            }
            return Ok(());
        }
        #[cfg(feature = "dioptrin")]
        {
            self.sigma = None;
            if let Some(image) = &self.image
                && self.settings.calibrated
            {
                let start = Instant::now();
                let mask = self.integration_mask(image.shape);
                if self.prepared.is_none() && !self.processing.active() {
                    self.prepared = self.engine.prepare_compatibility_image(
                        image,
                        &self.settings.geometry,
                        &mask,
                        &self.integration_options(),
                        &self.control,
                    )?;
                }
                let (pattern, sigma, cake, cake_values) = if include_cake {
                    let products = self.engine.integrate_with_variance(
                        &self.scientific_values(),
                        self.scientific_variance().as_deref().map(|v| v.as_slice()),
                        image.shape,
                        &self.settings.geometry,
                        &mask,
                        &self.integration_options(),
                        self.prepared.take(),
                    )?;
                    (
                        products.pattern,
                        products.sigma,
                        Some(products.cake),
                        Some(Arc::new(products.cake_values)),
                    )
                } else {
                    let (pattern, sigma) = self.engine.integrate_pattern_with_variance(
                        &self.scientific_values(),
                        self.scientific_variance().as_deref().map(|v| v.as_slice()),
                        image.shape,
                        &self.settings.geometry,
                        &mask,
                        &self.integration_options(),
                        self.prepared.take(),
                    )?;
                    (pattern, sigma, None, None)
                };
                self.control.check()?;
                let mut raw = crate::pattern::Curve::from_json(&pattern)?;
                raw.sigma = sigma.as_ref().map(|s| Arc::new(s.clone()));
                self.patterns.ingest(
                    raw,
                    &self.settings.unit,
                    &if image.frames > 1 {
                        format!(
                            "{}_{:05}",
                            image.path.file_stem().unwrap_or_default().to_string_lossy(),
                            image.frame
                        )
                    } else {
                        image
                            .path
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    },
                    None,
                    false,
                );
                self.extend_phase_reflections_for_range();
                self.rebuild_pattern()?;
                self.cake = cake;
                self.cake_values = cake_values;
                self.sigma = sigma;
                self.elapsed_ms = Some(start.elapsed().as_secs_f64() * 1000.0);
                self.auto_save()?;
            }
        }
        Ok(())
    }
    fn rebuild_pattern(&mut self) -> Result<(), String> {
        let mut pattern = self.patterns.build(&self.control)?;
        if let Some(p) = &mut pattern {
            p["phaseLines"] = self.phases.lines(
                &self.patterns.unit,
                self.settings.geometry.wavelength * 1e10,
            );
        }
        self.pattern = pattern.map(Arc::new);
        Ok(())
    }
    #[cfg(feature = "dioptrin")]
    fn integration_options(&self) -> crate::integration::Options {
        crate::integration::Options {
            automatic_bins: self.settings.automatic_binning,
            bins: if self.settings.automatic_binning {
                self.automatic_bins()
            } else {
                self.settings.bins
            },
            cake_bins: self.settings.cake_bins,
            unit: self.settings.unit.clone(),
            polarization: self.settings.polarization,
            errors: self.settings.errors,
            supersampling: self.settings.supersampling,
            pyfai: self.settings.pyfai_splitting,
            solid_angle: self.settings.solid_angle,
            azimuth: self.settings.azimuth,
            cake_azimuth: self.settings.cake_azimuth,
            trim: self.settings.trim_zeros,
            spread: self.settings.spread,
            dynamic_mask: self.settings.use_mask && self.plugins.states.iter().any(|p| p.enabled),
            csc: self.settings.csc,
            auto_layout: self.settings.auto_layout,
            compute_backend: self.settings.compute_backend,
            gpu_precision: self.settings.gpu_precision,
        }
    }
    #[cfg(feature = "dioptrin")]
    fn integration_mask(&self, shape: [usize; 2]) -> Vec<u8> {
        let mut m = if self.settings.use_mask && self.effective_mask.len() == shape[0] * shape[1] {
            self.effective_mask.as_ref().clone()
        } else {
            vec![0; shape[0] * shape[1]]
        };
        if !(self.settings.use_mask && self.effective_mask.len() == shape[0] * shape[1])
            && let Ok(Some(built)) = self.physical_mask(shape)
        {
            for (v, b) in m.iter_mut().zip(built.iter()) {
                *v |= *b;
            }
        }
        if let Some([r0, r1, c0, c1]) = self.settings.roi {
            for row in 0..shape[0] {
                for col in 0..shape[1] {
                    if row < r0 || row >= r1 || col < c0 || col >= c1 {
                        m[row * shape[1] + col] = 1;
                    }
                }
            }
        }
        m
    }
    fn scientific_values(&self) -> Arc<Vec<f64>> {
        self.processed_values
            .as_ref()
            .cloned()
            .or_else(|| self.image.as_ref().map(|i| i.values.clone()))
            .unwrap_or_else(|| Arc::new(vec![]))
    }
    #[cfg(feature = "dioptrin")]
    fn scientific_variance(&self) -> Option<Arc<Vec<f64>>> {
        self.settings
            .errors
            .then(|| {
                self.processing
                    .variance()
                    .or_else(|| self.image.as_ref().and_then(|i| i.input_variance()))
            })
            .flatten()
    }
    pub(super) fn processing_mask(&self, image: &Image) -> Result<Option<Arc<Vec<u8>>>, String> {
        self.processing_mask_for(&self.processing, &self.settings, image, &self.mask)
    }
    fn processing_mask_for(
        &self,
        processing: &crate::processing::Processing,
        settings: &Settings,
        image: &Image,
        user_mask: &Arc<Vec<u8>>,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        if !processing.fluorescence_enabled() {
            return Ok(None);
        }
        let n = image.shape[0] * image.shape[1];
        let mut m = if settings.use_mask && user_mask.len() == n {
            user_mask.as_ref().clone()
        } else {
            vec![0; n]
        };
        if let Some(built) = self.physical_mask_for_detector(settings, image.shape, Some(image))? {
            for (v, b) in m.iter_mut().zip(built.iter()) {
                *v |= *b;
            }
        }
        if let Some([r0, r1, c0, c1]) = settings.roi {
            for row in 0..image.shape[0] {
                for col in 0..image.shape[1] {
                    if row < r0 || row >= r1 || col < c0 || col >= c1 {
                        m[row * image.shape[1] + col] = 1;
                    }
                }
            }
        }
        Ok(Some(Arc::new(m)))
    }
    fn prepare_processing(&mut self) -> Result<(), String> {
        self.prepare_processing_inner(false)
    }
    fn prepare_processing_inner(&mut self, lazy_raster: bool) -> Result<(), String> {
        if let Some(image) = &self.image {
            let mask = self.processing_mask(image)?;
            let values = self.processing.values(
                image,
                self.image_generation,
                &self.settings.geometry,
                self.settings.polarization,
                mask.as_ref(),
                &self.control,
            )?;
            let values_changed = self
                .processed_values
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, &values));
            let need_raster =
                !lazy_raster && self.processed_raster.is_none() && self.processing.active();
            if values_changed || need_raster {
                if values_changed {
                    self.scientific_generation += 1;
                }
                self.processed_raster = if lazy_raster {
                    None
                } else if Arc::ptr_eq(&values, &image.values) {
                    if self.image_raster.is_none() {
                        self.image_raster = Some(Raster::image(&image.values, image.shape));
                    }
                    self.image_raster.clone()
                } else {
                    Some(Raster::image(&values, image.shape))
                };
                self.processed_values = Some(values);
            }
        }
        Ok(())
    }
    fn automatic_bins(&self) -> usize {
        let Some(image) = &self.image else {
            return self.settings.bins;
        };
        self.settings.geometry.automatic_bins(image.shape)
    }
    /// Values a custom action can pass to its program. Snapshots carry them
    /// so the frontend never refetches the action list to follow the image.
    fn custom_action_context(&self) -> Value {
        let image = self.image.as_ref();
        json!({
            "image_path": image.map(|i| &i.path),
            "image_name": image.and_then(|i| i.path.file_name()).map(|n| n.to_string_lossy()),
            "image_directory": image.and_then(|i| i.path.parent()),
            "frame_index": image.map(|i| i.frame),
            "frame_number": image.map(|i| i.frame + 1),
            "dataset": image.and_then(|i| i.options.get("dataset")),
            "calibration_path": self.settings.calibration_path,
            "project_path": self.project.path,
            "wavelength_angstrom": self
                .settings
                .calibrated
                .then_some(self.settings.geometry.wavelength * 1e10),
        })
    }
    pub(super) fn ensure_visible_rasters(&mut self, skip_raw_image: bool) {
        let Some(image) = &self.image else {
            return;
        };
        let has_distinct_processed = self
            .processed_values
            .as_ref()
            .is_some_and(|pv| !Arc::ptr_eq(pv, &image.values));
        if has_distinct_processed {
            if self.processed_raster.is_none() {
                let pv = self.processed_values.as_ref().unwrap();
                self.processed_raster = Some(Raster::image(pv, image.shape));
            }
            if !skip_raw_image && self.image_raster.is_none() {
                self.image_raster = Some(Raster::image(&image.values, image.shape));
            }
        } else {
            if self.image_raster.is_none() {
                self.image_raster = Some(Raster::image(&image.values, image.shape));
            }
            if self.processed_values.is_some() && self.processed_raster.is_none() {
                self.processed_raster = self.image_raster.clone();
            }
        }
    }
    fn snapshot(&mut self, include_image: bool) -> Reply {
        self.snapshot_products(include_image, true)
    }
    fn pattern_reply(&mut self, include_linked: bool) -> Reply {
        let mut reply = self.snapshot_with_series(false, false, false);
        reply.buffers.clear();
        for key in ["image", "rawImage", "mask", "cake", "rings", "batch", "map"] {
            reply.result.as_object_mut().unwrap().remove(key);
        }
        if !include_linked {
            reply.result.as_object_mut().unwrap().remove("linked");
        }
        reply.result["patternOnly"] = json!(true);
        reply
    }
    fn snapshot_products(&mut self, include_image: bool, include_rings: bool) -> Reply {
        self.snapshot_with_options(include_image, include_rings, true, false)
    }
    fn snapshot_with_series(
        &mut self,
        include_image: bool,
        include_rings: bool,
        include_series: bool,
    ) -> Reply {
        self.snapshot_with_options(include_image, include_rings, include_series, false)
    }
    fn snapshot_with_options(
        &mut self,
        include_image: bool,
        include_rings: bool,
        include_series: bool,
        skip_raw_image: bool,
    ) -> Reply {
        if include_image {
            self.ensure_visible_rasters(skip_raw_image);
        }
        let mut trace = crate::frame_trace::FrameTrace::new(
            "snapshot",
            self.image.as_ref().map_or(0, |i| i.frame as u64),
        );
        let s = &self.settings;
        let g = &s.geometry;
        let shape = self.image.as_ref().map(|i| i.shape);
        let engine = if cfg!(feature = "dioptrin") {
            "dioptrin"
        } else {
            "none"
        };
        let engine_label = if cfg!(feature = "dioptrin") {
            "Dioptrin · native Rust"
        } else {
            "Native Rust · no integration engine"
        };
        let name = self
            .image
            .as_ref()
            .and_then(|i| i.path.file_name())
            .map(|s| s.to_string_lossy().into_owned());
        let image_path = self
            .image
            .as_ref()
            .map(|i| i.path.to_string_lossy().into_owned());
        let mut parameters = json!({});
        for (key, value) in [
            ("dist", g.dist * 1000.0),
            ("poni1", g.poni1 * 1000.0),
            ("poni2", g.poni2 * 1000.0),
            ("rot1", g.rot1),
            ("rot2", g.rot2),
            ("rot3", g.rot3),
            ("wavelength", g.wavelength * 1e10),
        ] {
            parameters[key] = json!({"value": value, "refine": key != "wavelength"});
        }
        let image_directory = self
            .image
            .as_ref()
            .and_then(|i| i.path.parent())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut result = json!({"ok": true, "backend": {"runtime": "rust", "experimental": true}, "state": {
            "supportsBackgroundCorrectionPreviews": cfg!(feature="dioptrin"),
            "supportsRequestedProducts": true,
            "supportsBinaryPhaseGuides": true,
            "revision": self.revision, "hasImage": self.image.is_some(), "imageName": name, "imagePath": image_path, "shape": shape,
            "imageSources":self.image.as_ref().map(|i|&i.sources),
            "selectedImageSource":self.image.as_ref().and_then(|i|i.options.get("dataset")),
            "automaticImageSource":self.image.as_ref().is_some_and(|i|i.automatic_source),
            "imageSourceError":self.image.as_ref().and_then(|i|i.source_discovery_error.as_ref()),
            "calibrationName": s.calibration_name, "calibrated": s.calibrated, "projectName": self.project.path.as_ref().and_then(|p|p.file_name()).map(|p|p.to_string_lossy()), "projectPath": self.project.path.as_ref().map(|p|p.to_string_lossy()), "customCommandContext": self.custom_action_context(), "unit": s.unit,
            "bins": if s.automatic_binning {Value::Null}else{json!(s.bins)}, "useMask": s.use_mask, "transparentMask": s.transparent_mask,
            "maskedPixels": self.mask_raster.as_ref().and_then(|r|r.cached_mask_count(&self.effective_mask)).unwrap_or_else(||self.effective_mask.iter().filter(|&&v| v != 0).count()), "canUndoMask": !self.undo.is_empty(), "canRedoMask": !self.redo.is_empty(),
            "maskDetails": {"mode": self.mask_mode, "filename": null, "plugins": self.plugins.details()}, "exampleAvailable": false,
            "elapsedMs": self.elapsed_ms, "integrationDirty": self.integration_dirty(), "configurationCount": self.project.configurations.len(), "configurationIndex": self.project.selected,
            "configurationLabels": self.project.labels(),"configurationSummaries": self.configuration_summaries(),"configurationContext":self.project.active_id,
            "geometry": {"dist":g.dist,"poni1":g.poni1,"poni2":g.poni2,"rot1":g.rot1,"rot2":g.rot2,"rot3":g.rot3,"wavelength":g.wavelength},
            "integration": {
                "roi":s.roi, "automaticBinning": s.automatic_binning, "actualBins": if s.automatic_binning {self.automatic_bins()}else{s.bins}, "supersampling":s.supersampling, "method":if s.pyfai_splitting {"pyfai_full"} else if s.supersampling > 1 {"subpixel"} else {"polygon"}, "azimuthRange":s.azimuth, "cakeAzimuthRange":s.cake_azimuth,
                "sparseLayout":if s.auto_layout {"auto"}else if s.csc {"csc"}else{"csr"},
                "cakeBins": s.cake_bins, "solidAngle":s.solid_angle, "polarization":s.polarization, "poissonErrors":s.errors, "trimZeros":s.trim_zeros, "azimuthalStd":s.spread, "spottinessRelative":s.spottiness_relative,
                "spottinessAvailable":!self.combination_patterns_active() && self.patterns.raw.as_ref().is_some_and(|c| c.spread.is_some()),
                "autoSave":s.auto_save, "formats":s.formats, "outputDirectory":"", "imageBackground":{"filename":null,"enabled":false,"scale":1,"offset":0},
                "patternBackground":{"enabled":false,"smoothing":1,"iterations":1,"order":1,"range":null,"overlay":false},
                "flatField":{"filename":null,"enabled":false}, "corrections":serde_json::from_str::<Value>(include_str!("correction_defaults.json")).expect("checked correction schema"), "overlayDirectory":"", "waterfallSeparation":100, "overlays":[], "sameConditions":true,
                "phaseColdPressure":false, "phases":[], "batchFrames":0, "patternName":name.clone().unwrap_or_default(), "patternPath":"", "patternFileIteration":"number",
                "originalPatternColor":"#ffffff", "originalPatternVisible":true, "fileInfo":"", "fileIteration":"number", "imageDirectory":image_directory,
                "autoProcess":false,"autoProcessError":"", "frame":self.image.as_ref().map(|i|i.frame+1).unwrap_or(0), "frames":self.image.as_ref().map(|i|i.frames).unwrap_or(0)
            },
            "calibration": {
                "setupConfirmed":s.calibrated, "detectorIsCustom":g.detector.as_ref().is_none_or(|d|d.name=="Detector"), "referenceLines":[],
                "workflow":{"autoIncrement":true,"searchSize":10,"automaticRefinement":false,"algorithm":"Massif","deltaTth":0.5,"meanFactor":3,"intensityLimit":55000,"numberOfRings":15},
                "parameters":parameters,"freeParameterCount":6,"polarization":s.polarization,"fitWavelength":false,"detectorFile":g.detector_file,"distortionFile":g.distortion_file.as_deref().or_else(||g.detector.as_ref().filter(|d|d.has_spline()).map(|_|"Embedded detector spline")),"transformations":s.transformations,
                "pyfai":g.manual_values(s.polarization),"fit2d":g.fit2d_values(s.polarization),"steps":["available","unavailable","unavailable","available"],"geometrySource":if s.calibrated {"loaded"} else {"none"},
                "canUndo":false,"canRedo":false,"engine":engine,"engineLabel":engine_label,"engines":[{"id":engine,"label":engine_label,"available":true}],
                "calibrant":"LaB6","calibrants":["LaB6"],"detectors":std::iter::once("Custom").chain(dioptrin::detector::catalog().iter().map(|d|d.name.as_str())).collect::<Vec<_>>(),"detector":g.detector.as_ref().map(|d|if d.name=="Detector" {"Custom"}else{d.name.as_str()}).unwrap_or("Custom"),"pixelX":g.pixel2*1e6,"pixelY":g.pixel1*1e6,"detectorOrientation":g.detector.as_ref().map(|d|d.orientation).unwrap_or(3),"detectorAssignment":g.assignment,"detectorCandidates":g.candidates,
                "distance":g.dist*1000.0,"wavelength":g.wavelength*1e10,"fitTilts":true,"fitDirty":false,"rmsDegrees":null,"saved":false,"picks":[],"rings":[]
            }
        }, "pattern":self.pattern, "cake":null, "rings":[], "linked":null, "batch":null, "map":null});
        trace.mark("base state");
        let mut buffers = Vec::new();
        {
            let gpu = crate::gpu::device_info();
            let integration = &mut result["state"]["integration"];
            integration["computeBackend"] = json!(s.compute_backend.as_str());
            integration["gpuPrecision"] = json!(s.gpu_precision.as_str());
            integration["gpuAvailable"] = json!(gpu.available);
            integration["gpuBackend"] = json!(gpu.backend);
            integration["gpuDevice"] = json!(gpu.device_name);
            integration["gpuSupportsF64"] = json!(gpu.supports_f64);
        }
        result["state"]["processingWorkers"] = crate::worker_pool::metadata(self.worker_count);
        for (key, value) in self.patterns.details().as_object().unwrap() {
            result["state"]["integration"][key] = value.clone();
        }
        result["state"]["integration"]["imageDirectory"] = json!(self.files.image_directory);
        result["state"]["integration"]["outputDirectory"] = json!(self.files.output_directory);
        result["state"]["integration"]["fileIteration"] = json!(self.files.image_mode);
        result["state"]["integration"]["autoProcess"] = json!(self.files.auto_process);
        result["state"]["integration"]["autoProcessError"] = json!(self.files.auto_error);
        result["state"]["liveStream"] = self.live_status();
        result["state"]["isLiveImage"] = json!(self.config_displays_live(self.project.selected));
        result["state"]["integration"]["fileInfo"] = json!(
            self.image
                .as_ref()
                .map(|i| i.file_info.as_str())
                .unwrap_or("")
        );
        result["linked"] = self.linked_snapshot();
        result["state"]["integration"]["phases"] = self.phases.details();
        result["state"]["integration"]["batchFrames"] =
            json!(self.batch.as_ref().map_or(0, |b| b.count()));
        result["state"]["imageBatchMode"] = json!(self.image_batch_mode);
        result["state"]["integration"]["imageBatchMode"] = json!(self.image_batch_mode);
        result["state"]["maskDetails"]["filename"] = json!(self.mask_filename);
        result["state"]["integration"]["sameConditions"] = json!(self.phases.same_conditions);
        result["state"]["integration"]["phaseColdPressure"] = json!(self.phases.cold_pressure);
        result["state"]["integration"]["phaseDacThermalPressureFactor"] =
            json!(self.phases.dac_fraction);
        for (key, value) in self.processing.details().as_object().unwrap() {
            result["state"]["integration"][key] = value.clone();
        }
        for (key, value) in self.calibration_payload().as_object().unwrap() {
            result["state"]["calibration"][key] = value.clone();
        }
        if let Some(image) = &self.image {
            let background = &mut result["state"]["integration"]["imageBackground"];
            if image.manages_dark() {
                background["enabled"] = json!(false);
                background["detectorDark"] = json!(true);
            }
            if let Some(reference) = &self.processing.run_dark {
                background["runDark"] = json!(reference);
                if !self.processing.background_matches(image) {
                    background["enabled"] = json!(false);
                    background["sourceMismatch"] = json!(true);
                }
            }
        }
        trace.mark("processing and calibration metadata");
        #[cfg(feature = "dioptrin")]
        if self.settings.calibrated && include_rings && self.control.calibration_rings_requested() {
            result["rings"] = self.calibration_rings();
        }
        #[cfg(not(feature = "dioptrin"))]
        let _ = include_rings;
        trace.mark("ring display metadata");
        if let Some(image) = &self.image {
            result["nativeSource"] = json!({"dtype":image.source_dtype,"storedOrientationPreserved":true,"scientificRowOrder":"bottom-up","frame":image.frame,"frames":image.frames,"ordinaryDecodes":image.ordinary_decodes,"loadPath":if image.parallel_pixels{"parallel-hdf5"}else if image.combined{"combined-hdf5"}else{"native-reader"}});
        }
        if include_image {
            if let Some(processed) = &self.processed_raster {
                if let Some(raster) = &self.image_raster
                    && (!skip_raw_image || processed.buffer.id == raster.buffer.id)
                {
                    result["rawImage"] = raster.metadata.clone();
                    buffers.push(raster.buffer.clone());
                }
                result["image"] = processed.metadata.clone();
                buffers.push(processed.buffer.clone());
            } else if let Some(raster) = &self.image_raster {
                result["rawImage"] = raster.metadata.clone();
                buffers.push(raster.buffer.clone());
                result["image"] = raster.metadata.clone();
                buffers.push(raster.buffer.clone());
            }
        }
        if let Some(raster) = &self.mask_raster {
            result["mask"] = raster.metadata.clone();
            buffers.push(raster.buffer.clone());
        }
        if let Some(raster) = self.cake.as_ref().filter(|_| self.control.cake_requested()) {
            result["cake"] = raster.metadata.clone();
            buffers.push(raster.buffer.clone());
        }
        let mut reply = Reply { result, buffers };
        if include_series {
            self.attach_batch(&mut reply);
            self.attach_map(&mut reply);
        }
        trace.mark("display buffers and series metadata");
        reply
    }
}

fn path(args: &Value) -> Result<&Path, String> {
    args["path"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .ok_or("Choose a file in the desktop application.".into())
}
fn check_keys(args: &Value, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = args
        .as_object()
        .ok_or("Command arguments must be an object.")?
        .keys()
        .find(|key| !allowed.contains(&key.as_str()))
    {
        return Err(format!(
            "Argument {key} is not supported by the native backend yet."
        ));
    }
    Ok(())
}
fn boolean(value: &Value, label: &str) -> Result<bool, String> {
    value.as_bool().ok_or(format!("{label} must be a boolean."))
}
fn optional_azimuth(value: &Value) -> Result<Option<[f64; 2]>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let a = value
        .as_array()
        .filter(|a| a.len() == 2)
        .ok_or("Azimuth range needs two angles or full range.")?;
    let range = [
        finite(&a[0], "Azimuth (°)", -180.0, 180.0)?,
        finite(&a[1], "Azimuth (°)", -180.0, 180.0)?,
    ];
    if range[0] == range[1] {
        return Err("Azimuth endpoints must differ.".into());
    }
    Ok(Some(range))
}
fn finite(value: &Value, label: &str, low: f64, high: f64) -> Result<f64, String> {
    value
        .as_f64()
        .filter(|v| v.is_finite() && *v >= low && *v <= high)
        .ok_or(format!(
            "{label} must be finite and between {low} and {high}."
        ))
}
fn integer(value: &Value, label: &str, low: usize, high: usize) -> Result<usize, String> {
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n >= low && *n <= high)
        .ok_or(format!(
            "{label} must be an integer between {low} and {high}."
        ))
}
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut temp = crate::output::StagedOutput::new(path)?;
    temp.write_all(bytes).map_err(|e| e.to_string())?;
    temp.commit(path)
}

#[cfg(test)]
mod detector_mask_cache_tests {
    use super::*;
    #[test]
    fn source_gap_mask_is_reused_across_frames_and_invalidated_for_new_sources() {
        let mut session = Session::new(PathBuf::new());
        session
            .settings
            .geometry
            .select_detector("Eiger2 CdTe 500k")
            .unwrap();
        let [h, w] = [256, 514];
        let mut data = vec![120.; h * w];
        for r in 0..h {
            for c in 254..260 {
                data[r * w + c] = 0.;
            }
        }
        session.image = Some(
            Image::from_cached(
                PathBuf::from("unavailable-source.h5"),
                0,
                3,
                [h, w],
                data,
                json!({}),
            )
            .unwrap(),
        );
        let first = session.physical_mask([h, w]).unwrap().unwrap();
        session.image.as_mut().unwrap().frame = 1;
        let second = session.physical_mask([h, w]).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        session.image.as_mut().unwrap().path = PathBuf::from("another-source.h5");
        let changed = session.physical_mask([h, w]).unwrap().unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(first.as_ref(), changed.as_ref());
        let bright = session.image.as_ref().unwrap().values.clone();
        let image = session.image.as_mut().unwrap();
        image.path = PathBuf::from("initially-dark.h5");
        image.frame = 0;
        image.values = Arc::new(vec![0.; h * w]);
        let dark = session.physical_mask([h, w]).unwrap().unwrap();
        let image = session.image.as_mut().unwrap();
        image.frame = 1;
        image.values = bright;
        let learned = session.physical_mask([h, w]).unwrap().unwrap();
        assert!(
            learned.iter().filter(|&&v| v != 0).count() > dark.iter().filter(|&&v| v != 0).count()
        );
        session.image.as_mut().unwrap().frame = 2;
        assert!(Arc::ptr_eq(
            &learned,
            &session.physical_mask([h, w]).unwrap().unwrap()
        ));
    }
}

#[cfg(test)]
mod external_frame_cache_tests {
    use super::*;

    fn write_npy_f32(path: &Path, rows: usize, cols: usize, value: f32) {
        let header =
            format!("{{'descr': '<f4', 'fortran_order': False, 'shape': ({rows}, {cols}), }}");
        let preamble = 10usize;
        let pad_len = (16 - ((preamble + header.len() + 1) % 16)) % 16;
        let header_bytes = format!("{header}{}\n", " ".repeat(pad_len));
        let mut out = Vec::new();
        out.extend_from_slice(b"\x93NUMPY\x01\x00");
        out.extend_from_slice(&(header_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(header_bytes.as_bytes());
        for _ in 0..(rows * cols) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn detector_dark_overrides_manual_background_per_frame_and_cache_entry() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("frame.npy");
        let bg = dir.path().join("bg.npy");
        write_npy_f32(&data, 16, 16, 42.);
        write_npy_f32(&bg, 16, 16, 5.);
        let mut s = Session::new(dir.path().to_path_buf());
        s.settings.geometry.auto_assign = false;
        let call = |s: &mut Session, action: &str, payload: Value| {
            let r = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(r.result["ok"], true, "{action}: {}", r.result);
            r.result
        };
        let open = |auto_dark: bool| {
            json!({"data_path":data,"auto_dark":auto_dark,"selected_source":"VAREX",
            "run_frame":{"proposal":7316,"run":123,"trainId":100,"darkFrames":4,"darkBasis":"pre-shot","darkScale":1,"pulseMode":"mean"}})
        };
        call(&mut s, "open_external_frame", open(false));
        call(&mut s, "integration_image_background", json!({"path":bg}));
        for auto_dark in [true, false, true, false] {
            let frame = call(&mut s, "open_external_frame", open(auto_dark));
            let background = &frame["state"]["integration"]["imageBackground"];
            assert_eq!(background["enabled"], !auto_dark);
            assert_eq!(
                s.processed_values.as_ref().unwrap()[0],
                if auto_dark { 42. } else { 37. }
            );
        }
        let push = |s: &Session| {
            s.live_stream.push_test_train(
                Some(100),
                std::collections::BTreeMap::from([(
                    "VAREX".into(),
                    crate::live_stream::BufferedPlane {
                        shape: [16, 16],
                        dtype: "F32".into(),
                        data: Arc::new(vec![100.; 256]),
                        pulses: 1,
                    },
                )]),
            )
        };
        push(&s);
        call(&mut s, "live_stream_poll", json!({}));
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 95.);
        call(
            &mut s,
            "live_stream_control",
            json!({"operation":"set_live_dark","data_path":bg,"enabled":true}),
        );
        assert_eq!(s.image.as_ref().unwrap().values[0], 95.);
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 95.);
        call(&mut s, "open_external_frame", open(true));
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 42.);
        call(
            &mut s,
            "live_stream_control",
            json!({"operation":"resume","configuration_index":0}),
        );
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 95.);
        let rejected = s.invoke(&Request {
            id: 1,
            action: "integration_image_background".into(),
            payload: json!({"path":bg}),
            cached_buffers: vec![],
        });
        assert_eq!(rejected.result["ok"], false);
        let rejected_current = s.invoke(&Request {
            id: 2,
            action: "integration_image_background".into(),
            payload: json!({"use_current": true}),
            cached_buffers: vec![],
        });
        assert_eq!(rejected_current.result["ok"], false);
        assert!(
            rejected_current.result["error"]
                .as_str()
                .unwrap()
                .contains("Turn off detector dark")
        );
        let path = dir.path().join("corrected.dio");
        call(&mut s, "save_project", json!({"path":path}));
        let restored = call(&mut s, "open_project", json!({"path":path}));
        assert_eq!(
            restored["state"]["integration"]["imageBackground"]["enabled"],
            false
        );
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 95.);
        call(&mut s, "open_external_frame", open(false));
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 37.);
        let reference = json!({"dark_reference":"r0123 · 4 pre-shot","data_path":bg,"display_path":data,"configuration_index":0,"selected_source":"VAREX"});
        let failed = s.invoke(&Request {
            id: 1,
            action: "open_external_frame".into(),
            payload: reference.clone(),
            cached_buffers: vec![],
        });
        assert_eq!(failed.result["ok"], false);
        call(&mut s, "open_external_frame", open(true));
        write_npy_f32(&bg, 16, 16, 8.);
        let copied = call(&mut s, "open_external_frame", reference);
        let b = &copied["state"]["integration"]["imageBackground"];
        assert_eq!(b["filename"], "r0123 · 4 pre-shot");
        assert_eq!(b["enabled"], false);
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 42.);
        std::fs::remove_file(bg).unwrap();
        call(&mut s, "open_external_frame", open(false));
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 34.);
        let mut sum = open(false);
        sum["run_frame"]["darkScale"] = json!(2);
        sum["run_frame"]["pulseMode"] = json!("sum");
        call(&mut s, "open_external_frame", sum.clone());
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 26.);
        let path = dir.path().join("per-pulse.dio");
        call(&mut s, "save_project", json!({"path":path}));
        let restored = call(&mut s, "open_project", json!({"path":path}));
        let saved = &restored["state"]["integration"]["imageBackground"]["runDark"];
        assert_eq!(saved["source"], "VAREX");
        assert_eq!(saved["run"], 123);
        assert_eq!(saved["frames"], 4);
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 26.);
        // Same pixels and dimensions, different detector. No cached subtraction.
        sum["selected_source"] = json!("VAREX2");
        let other = call(&mut s, "open_external_frame", sum);
        let b = &other["state"]["integration"]["imageBackground"];
        assert_eq!(b["sourceMismatch"], true);
        assert_eq!(b["enabled"], false);
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 42.);
        call(&mut s, "open_external_frame", open(false));
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 34.);
        push(&s);
        let live = call(&mut s, "live_stream_poll", json!({}));
        assert_eq!(live["state"]["liveStream"]["appliedDarks"]["0"], "r0123");
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 92.);
    }

    #[test]
    fn saved_run_holds_pixels_and_revision_until_resume_even_for_one_shot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.npy");
        write_npy_f32(&path, 16, 16, 42.);
        let mut s = Session::new(dir.path().to_path_buf());
        let call = |s: &mut Session, action: &str, payload: Value| {
            let r = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(r.result["ok"], true, "{action}: {}", r.result);
            r.result
        };
        let push = |s: &Session, tid: u64| {
            s.live_stream.push_test_train(
                Some(tid),
                std::collections::BTreeMap::from([(
                    "VAREX".into(),
                    crate::live_stream::BufferedPlane {
                        shape: [16, 16],
                        dtype: "F32".into(),
                        data: Arc::new(vec![tid as f32; 256]),
                        pulses: 1,
                    },
                )]),
            )
        };
        push(&s, 100);
        call(&mut s, "live_stream_poll", json!({}));
        for tid in [101, 102] {
            let run = call(
                &mut s,
                "open_external_frame",
                json!({"data_path":path,"display_path":"p011658 / r1130","frame":7,"frames":10,"sources":[],"selected_source":"disk"}),
            );
            assert_eq!(run["state"]["liveStream"]["paused"], true);
            let before = (s.revision, s.image_generation, s.scientific_generation);
            push(&s, tid);
            for _ in 0..3 {
                let poll = call(&mut s, "live_stream_poll", json!({}));
                assert_eq!(poll["unchanged"], true);
                assert_eq!(poll["liveStream"]["sourceViews"]["VAREX"]["unseen"], 1);
                assert_eq!(
                    (s.revision, s.image_generation, s.scientific_generation),
                    before
                );
                assert_eq!(s.image.as_ref().unwrap().frame, 7);
                assert_eq!(s.image.as_ref().unwrap().options["dataset"], "disk");
            }
            let resumed = call(
                &mut s,
                "live_stream_control",
                json!({"operation":"resume","configuration_index":0}),
            );
            assert_eq!(
                resumed["state"]["liveStream"]["sourceViews"]["VAREX"]["unseen"],
                0
            );
            assert_eq!(s.image.as_ref().unwrap().options["live_train_id"], tid);
        }
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn deferred_cache_follows_configuration_and_matches_fresh_integration() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.npy");
        let b = dir.path().join("b.npy");
        write_npy_f32(&a, 16, 16, 42.);
        write_npy_f32(&b, 16, 16, 99.);
        let mut s = Session::new(dir.path().to_path_buf());
        let call = |s: &mut Session, action: &str, payload: Value| {
            let r = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(r.result["ok"], true, "{action}: {}", r.result);
            r.result
        };
        let open = |path: &Path, defer: bool| json!({"data_path":path,"display_path":path,"selected_source":"cam","frames":1,"frame":0,"sources":[],"defer_integration":defer});
        s.settings.geometry.auto_assign = false;
        s.settings.calibrated = true;
        call(&mut s, "configuration", json!({"operation":"duplicate"}));
        call(&mut s, "open_external_frame", open(&b, false));
        let b_gen = s.image_generation;
        call(
            &mut s,
            "configuration",
            json!({"operation":"select","index":0}),
        );
        call(&mut s, "open_external_frame", open(&a, true));
        assert_eq!(s.image_generation, b_gen);
        let pending = s.last_external_file_hash.unwrap();
        call(
            &mut s,
            "configuration",
            json!({"operation":"select","index":1}),
        );
        assert!(s.last_external_file_hash.is_none());
        call(&mut s, "integrate", json!({}));
        call(
            &mut s,
            "configuration",
            json!({"operation":"select","index":0}),
        );
        assert_eq!(s.last_external_file_hash, Some(pending));
        let fresh = call(&mut s, "integrate", json!({}));
        assert!(fresh["pattern"]["y"].is_array());
        let n = s.external_frame_cache.len();
        let cached = call(&mut s, "open_external_frame", open(&a, false));
        assert_eq!(s.external_frame_cache.len(), n);
        assert_eq!(cached["pattern"]["y"], fresh["pattern"]["y"]);
        assert_eq!(cached["cake"]["bufferId"], fresh["cake"]["bufferId"]);
        assert_eq!(s.image.as_ref().unwrap().values[0], 42.);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn linked_live_playback_matches_steps_waits_and_unlinks() {
        let mut s = Session::new(std::env::temp_dir());
        let call = |s: &mut Session, action: &str, payload: Value| {
            let reply = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(reply.result["ok"], true, "{action}: {}", reply.result);
            reply.result
        };
        call(&mut s, "configuration", json!({"operation":"duplicate"}));
        s.live_stream.set_config_source(0, Some("JF".into()));
        s.live_stream.set_config_source(1, Some("VAREX".into()));
        let push = |s: &Session, id: u64, key: &str| {
            s.live_stream.push_test_train(
                Some(id),
                [(
                    key.into(),
                    crate::live_stream::BufferedPlane {
                        shape: [16, 16],
                        dtype: "F32".into(),
                        data: Arc::new(vec![id as f32; 256]),
                        pulses: 1,
                    },
                )]
                .into(),
            )
        };
        let check = |s: &Session, jf: u64, v: u64, paused: bool| {
            for (i, id) in [jf, v].into_iter().enumerate() {
                let image = if i == s.project.selected {
                    s.image.as_ref()
                } else {
                    s.project.configurations[i]
                        .as_ref()
                        .unwrap()
                        .state
                        .image
                        .as_ref()
                }
                .unwrap();
                assert_eq!(image.options["live_train_id"], id);
                assert_eq!(s.live_stream.snapshot_for_config(i)["paused"], paused);
            }
        };
        let control = |s: &mut Session, args| call(s, "live_stream_control", args);
        push(&s, 100, "JF");
        push(&s, 102, "VAREX");
        let first = call(&mut s, "live_stream_poll", json!({}));
        assert_eq!(first["state"]["liveStream"]["playbackLinked"], true);
        let dir = tempfile::tempdir().unwrap();
        let dark = dir.path().join("manual.npy");
        write_npy_f32(&dark, 16, 16, 5.);
        call(&mut s, "integration_image_background", json!({"path":dark}));
        assert_eq!(s.processed_values.as_ref().unwrap()[0], 97.);
        check(&s, 100, 102, false);
        control(&mut s, json!({"operation":"pause","configuration_index":1}));
        push(&s, 110, "JF");
        push(&s, 113, "VAREX");
        push(&s, 120, "JF");
        push(&s, 118, "VAREX");
        call(&mut s, "live_stream_poll", json!({}));
        let switched = call(&mut s, "configuration_select", json!({"index":0}));
        assert_eq!(switched["state"]["liveStream"]["playbackView"]["count"], 2);
        assert_eq!(
            switched["state"]["liveStream"]["appliedDarks"],
            json!({"0":"off","1":"Manual"})
        );
        check(&s, 100, 102, true);
        control(
            &mut s,
            json!({"operation":"step_frame","configuration_index":0,"direction":1}),
        );
        check(&s, 120, 118, true);
        call(&mut s, "configuration_select", json!({"index":1}));
        control(&mut s, json!({"operation":"step_frame","direction":-1}));
        check(&s, 100, 102, true);
        push(&s, 130, "JF");
        let resumed = control(
            &mut s,
            json!({"operation":"resume","configuration_index":1}),
        );
        check(&s, 120, 118, false);
        assert_eq!(
            resumed["state"]["liveStream"]["playbackView"]["waitingFor"],
            json!(["VAREX"])
        );
        call(&mut s, "live_stream_poll", json!({}));
        check(&s, 120, 118, false);
        push(&s, 130, "VAREX");
        call(&mut s, "live_stream_poll", json!({}));
        check(&s, 130, 130, false);
        control(
            &mut s,
            json!({"operation":"set_playback_linked","enabled":false}),
        );
        control(&mut s, json!({"operation":"pause","configuration_index":1}));
        push(&s, 140, "JF");
        push(&s, 142, "VAREX");
        call(&mut s, "live_stream_poll", json!({}));
        assert_eq!(s.live_stream.snapshot_for_config(0)["paused"], false);
        assert_eq!(s.live_stream.snapshot_for_config(1)["paused"], true);
        assert_eq!(
            s.live_stream.snapshot_json()["sourceViews"]["JF"]["trainId"],
            140
        );
        control(&mut s, json!({"operation":"select_frame","frame":1}));
        assert_eq!(
            s.live_stream.snapshot_json()["sourceViews"]["JF"]["trainId"],
            140
        );
        control(
            &mut s,
            json!({"operation":"set_playback_linked","enabled":true}),
        );
        check(&s, 100, 102, true);
        control(
            &mut s,
            json!({"operation":"resume","configuration_index":1}),
        );
        check(&s, 140, 142, false);
    }

    #[test]
    fn live_combination_waits_for_matching_detector_ids_and_recovers() {
        let mut s = Session::new(std::env::temp_dir());
        s.settings.calibrated = true;
        s.settings.geometry.auto_assign = false;
        let call = |s: &mut Session, action: &str, payload: Value| {
            let r = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(r.result["ok"], true, "{action}: {}", r.result);
            r.result
        };
        call(&mut s, "configuration", json!({"operation":"duplicate"}));
        s.live_stream.set_config_source(0, Some("JF".into()));
        s.live_stream
            .set_config_source(1, Some("VAREX/shot/varex1".into()));
        let push = |s: &mut Session, id: u64, src: &str| {
            s.live_stream.push_test_train(
                Some(id),
                [(
                    src.into(),
                    crate::live_stream::BufferedPlane {
                        shape: [16, 16],
                        dtype: "F32".into(),
                        data: Arc::new(vec![2.; 256]),
                        pulses: 1,
                    },
                )]
                .into(),
            );
            call(s, "live_stream_poll", json!({}))
        };
        push(&mut s, 100, "JF");
        push(&mut s, 102, "VAREX/shot/varex1");
        assert!(s.combination_ready());
        assert_eq!(s.image.as_ref().unwrap().options["live_train_id"], 102);
        assert_eq!(
            s.project.configurations[0]
                .as_ref()
                .unwrap()
                .state
                .image
                .as_ref()
                .unwrap()
                .options["live_train_id"],
            100
        );
        // Both builds track train alignment. Only Dioptrin produces the
        // combined pattern and cake, including their input metadata.
        if cfg!(feature = "dioptrin") {
            call(
                &mut s,
                "combination_settings",
                json!({"patterns":true,"cakes":true}),
            );
            assert!(s.combination.pattern.is_some());
        }
        // Independent displays may advance separately; combination must still wait.
        call(
            &mut s,
            "live_stream_control",
            json!({"operation":"set_playback_linked","enabled":false}),
        );
        let waiting = push(&mut s, 105, "JF");
        assert!(!s.combination_ready());
        if cfg!(feature = "dioptrin") {
            assert_eq!(waiting["state"]["combination"]["ready"], false);
        }
        assert!(s.combination.pattern.is_none() && s.combination.cake.is_none());
        let recovered = push(&mut s, 104, "VAREX/shot/varex1");
        assert!(s.combination_ready());
        if cfg!(feature = "dioptrin") {
            assert!(s.combination.pattern.is_some());
            assert_eq!(recovered["pattern"]["liveInputs"][0]["trainId"], 105);
            assert_eq!(recovered["cake"]["liveInputs"][1]["trainId"], 104);
        }
        s.live_stream
            .set_config_source(1, Some("VAREX/shot/varex2".into()));
        assert!(!s.combination_ready());
        // The current buffer position is now an unassigned camera. Once JF
        // arrives again, only the newly mapped Varex should still be missing.
        assert_eq!(
            s.live_stream.snapshot_json()["missingConfigs"],
            json!([0, 1])
        );
        push(&mut s, 106, "JF");
        assert_eq!(s.live_stream.snapshot_json()["missingConfigs"], json!([1]));
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn saved_run_combination_checks_frame_identity_before_auto_match() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("saved.npy");
        write_npy_f32(&data, 16, 16, 42.);
        let mut s = Session::new(dir.path().to_path_buf());
        s.settings.geometry.auto_assign = false;
        s.settings.calibrated = true;
        let mut call = |action: &str, payload: Value| {
            let r = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(r.result["ok"], true, "{action}: {}", r.result);
            r.result["state"]["combination"].clone()
        };
        let open = |src: &str, run: u64, train: u64, average: bool| {
            json!({
                "data_path":data, "selected_source":src,
                "run_frame":{"proposal":7316,"run":run,"trainId":train,"averageRun":average}
            })
        };
        call("open_external_frame", open("JF", 500, 2008, false));
        call("configuration", json!({"operation":"duplicate"}));
        call("open_external_frame", open("VAREX", 500, 2006, false));
        call(
            "combination_settings",
            json!({"patterns":true,"cakes":true}),
        );
        for (src, run, train, avg, reason) in [
            ("VAREX", 500, 2050, false, "Different saved trains"),
            ("VAREX", 500, 2005, false, "Different saved trains"),
            ("JF2", 500, 2009, false, "Different saved trains"),
            ("VAREX", 500, 2008, true, "Different averaging modes"),
            ("VAREX", 501, 2008, false, "Different saved runs"),
        ] {
            let state = call("open_external_frame", open(src, run, train, avg));
            assert_eq!(state["ready"], false);
            assert!(state["reason"].as_str().unwrap().contains(reason));
            assert_eq!(state["patterns"], true);
            assert_eq!(state["cakes"], true);
        }
        let ready = call("open_external_frame", open("VAREX", 500, 2010, false));
        assert_eq!(ready["ready"], true);
        assert!(s.combination_patterns_active() && s.combination_cakes_active());
    }

    #[test]
    fn saved_runs_combine_while_mapped_live_sources_keep_buffering() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::new(dir.path().into());
        s.settings.calibrated = true;
        s.settings.geometry.auto_assign = false;
        let call = |s: &mut Session, action: &str, payload: Value| {
            let reply = s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            });
            assert_eq!(reply.result["ok"], true, "{action}: {}", reply.result);
            reply.result
        };
        call(&mut s, "configuration", json!({"operation":"duplicate"}));
        for (i, key) in ["JF", "VAREX"].iter().enumerate() {
            s.live_stream.set_config_source(i, Some(key.to_string()));
        }
        let push = |s: &Session, id: u64| {
            s.live_stream.push_test_train(
                Some(id),
                ["JF", "VAREX"]
                    .iter()
                    .map(|&key| {
                        (
                            key.into(),
                            crate::live_stream::BufferedPlane {
                                shape: [16, 16],
                                dtype: "F32".into(),
                                data: Arc::new(vec![2.; 256]),
                                pulses: 1,
                            },
                        )
                    })
                    .collect(),
            );
        };
        push(&s, 100);
        call(&mut s, "live_stream_poll", json!({}));
        assert!(s.combination_ready());
        #[cfg(feature = "dioptrin")]
        call(&mut s, "combination_settings", json!({"patterns":true}));
        for i in [1, 0] {
            call(&mut s, "configuration_select", json!({"index":i}));
            let path = dir.path().join(format!("saved-{i}.npy"));
            write_npy_f32(&path, 16, 16, 10.);
            let run = call(
                &mut s,
                "open_external_frame",
                json!({"data_path":path,"display_path":"p011658 / r0508","frame":0,"frames":1,"sources":[],"selected_source":"run","file_info":"saved"}),
            );
            assert_eq!(run["state"]["combination"]["ready"], i == 0);
            if i == 1 {
                assert!(
                    run["state"]["combination"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("Runs or Live")
                );
            }
        }
        assert_eq!(s.combination_patterns_active(), cfg!(feature = "dioptrin"));
        push(&s, 110);
        assert_eq!(
            call(&mut s, "live_stream_poll", json!({}))["unchanged"],
            true
        );
        assert!(s.combination_ready());
        assert_eq!(s.combination_patterns_active(), cfg!(feature = "dioptrin"));
        for i in [0, 1] {
            call(
                &mut s,
                "live_stream_control",
                json!({"operation":"resume","configuration_index":i}),
            );
            assert_eq!(s.combination_ready(), i == 1);
        }
        assert_eq!(
            s.live_stream.snapshot_json()["sourceViews"]["JF"]["trainId"],
            110
        );
    }

    #[test]
    fn silent_companion_open_and_external_frame_cache_hit() {
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("r1130.npy");
        let f2 = dir.path().join("r1129.npy");
        write_npy_f32(&f1, 16, 16, 42.0);
        write_npy_f32(&f2, 16, 16, 99.0);

        let mut session = Session::new(dir.path().to_path_buf());
        session.settings.geometry.auto_assign = false;
        let r1 = session.invoke(&Request {
            id: 1,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": f1,
                "display_path": "p011658 / r1130",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "varex",
                "file_info": "r1130",
                "defer_integration": false,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r1.result["ok"], true);
        assert_eq!(session.external_frame_cache.len(), 1);
        let r1_buf_id = r1.result["image"]["bufferId"].as_str().unwrap().to_owned();

        // Add Configuration 2 and update Configuration 1 silently via configuration_index.
        let add_reply = session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        assert_eq!(add_reply.result["ok"], true);
        assert_eq!(session.project.selected, 1);

        let silent_reply = session.invoke(&Request {
            id: 3,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": f2,
                "display_path": "p011658 / r1129",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "varex",
                "file_info": "r1129",
                "defer_integration": false,
                "configuration_index": 0,
                "silent": true,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(silent_reply.result["ok"], true);
        assert_eq!(silent_reply.result["silent"], true);
        assert!(silent_reply.buffers.is_empty());
        assert_eq!(session.project.selected, 1);
        assert_eq!(session.external_frame_cache.len(), 2);

        // Switch back to Config 0 and revisit r1130 -> must hit external_frame_cache
        // and produce the exact same bufferId.
        let sel_reply = session.invoke(&Request {
            id: 4,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel_reply.result["ok"], true);
        let r1_again = session.invoke(&Request {
            id: 5,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": f1,
                "display_path": "p011658 / r1130",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "varex",
                "file_info": "r1130",
                "defer_integration": false,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r1_again.result["ok"], true);
        assert_eq!(
            r1_again.result["image"]["bufferId"].as_str(),
            Some(r1_buf_id.as_str())
        );
        assert_eq!(session.external_frame_cache.len(), 2);
    }

    #[test]
    fn live_stream_poll_navigation_source_switch_and_dimension_guard() {
        let mut session = Session::new(std::env::temp_dir());
        let make_train = |v1: f32, v2: f32, shape1: [usize; 2]| {
            let mut m = std::collections::BTreeMap::new();
            m.insert(
                "CAM/1::pixels".to_owned(),
                crate::live_stream::BufferedPlane {
                    shape: shape1,
                    dtype: "F32".into(),
                    data: Arc::new(vec![v1; shape1[0] * shape1[1]]),
                    pulses: 1,
                },
            );
            m.insert(
                "CAM/2::adc".to_owned(),
                crate::live_stream::BufferedPlane {
                    shape: [6, 6],
                    dtype: "F32".into(),
                    data: Arc::new(vec![v2; 36]),
                    pulses: 1,
                },
            );
            m
        };

        session
            .live_stream
            .push_test_train(Some(5001), make_train(10.0, 20.0, [4, 4]));
        session
            .live_stream
            .push_test_train(Some(5002), make_train(30.0, 40.0, [4, 4]));

        // Poll applies the latest train (5002) and exposes all sources + buffer frame metadata.
        let p1 = session.invoke(&Request {
            id: 1,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(p1.result["ok"], true);
        assert!(p1.result.get("unchanged").is_none());
        assert_eq!(p1.result["state"]["liveStream"]["trainId"], 5002);
        assert_eq!(p1.result["state"]["liveStream"]["bufferCount"], 2);
        assert_eq!(p1.result["state"]["liveStream"]["bufferIndex"], 2);
        assert_eq!(p1.result["state"]["integration"]["frame"], 2);
        assert_eq!(p1.result["state"]["integration"]["frames"], 2);

        // Second poll with no new train returns fast `unchanged: true`.
        let p2 = session.invoke(&Request {
            id: 2,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(p2.result["unchanged"], true);

        // Existing IntegrationFrameNavigator (`integration_navigation`) steps backward in buffer and auto-pauses.
        let back = session.invoke(&Request {
            id: 3,
            action: "integration_navigation".into(),
            payload: json!({ "direction": -1, "step": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(back.result["ok"], true);
        assert_eq!(back.result["state"]["liveStream"]["paused"], true);
        assert_eq!(back.result["state"]["liveStream"]["trainId"], 5001);
        assert_eq!(back.result["state"]["integration"]["frame"], 1);

        // Existing IntegrationImageSourceControl (`select_image_source`) switches detector inside buffered train.
        let sw = session.invoke(&Request {
            id: 4,
            action: "select_image_source".into(),
            payload: json!({ "dataset": "CAM/2::adc" }),
            cached_buffers: vec![],
        });
        assert_eq!(sw.result["ok"], true);
        assert_eq!(sw.result["state"]["selectedImageSource"], "CAM/2::adc");
        assert_eq!(sw.result["state"]["shape"], json!([6, 6]));

        // Dimension mismatch while calibrated auto-pauses cleanly rather than corrupting calibration.
        session.settings.calibrated = true;
        session
            .live_stream
            .select_source(Some("CAM/1::pixels".to_owned()));
        session.live_stream.resume();
        session
            .live_stream
            .push_test_train(Some(5003), make_train(50.0, 60.0, [8, 8]));
        let mismatch = session.invoke(&Request {
            id: 5,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(mismatch.result["ok"], true);
        assert_eq!(mismatch.result["unchanged"], true);
        assert_eq!(mismatch.result["liveStream"]["paused"], true);
        assert!(
            mismatch.result["liveStream"]["error"]
                .as_str()
                .unwrap_or("")
                .contains("dimensions changed")
        );

        // Multi-configuration companion dimension mismatch also rejects the whole train atomically
        // instead of applying the new train to only the active configuration.
        session
            .dispatch("configuration", &json!({ "operation": "add" }))
            .unwrap();
        assert_eq!(session.project.selected, 1);
        session
            .live_stream
            .set_config_source(0, Some("CAM/1::pixels".to_owned()));
        session
            .live_stream
            .set_config_source(1, Some("CAM/2::adc".to_owned()));
        session
            .live_stream
            .select_source(Some("CAM/2::adc".to_owned()));
        session.select_configuration(0).unwrap();
        session.settings.calibrated = true;
        session.select_configuration(1).unwrap();
        session.settings.calibrated = true;
        session.live_stream.resume();
        let before_comp_tid = session.live_stream.snapshot_json()["trainId"].clone();
        session
            .live_stream
            .push_test_train(Some(5004), make_train(70.0, 80.0, [8, 8]));
        let comp_mismatch = session.invoke(&Request {
            id: 6,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(comp_mismatch.result["unchanged"], true);
        assert_eq!(comp_mismatch.result["liveStream"]["paused"], true);
        assert_eq!(session.project.selected, 1);
        assert_eq!(
            comp_mismatch.result["liveStream"]["trainId"],
            before_comp_tid
        );
    }

    #[test]
    fn live_stream_project_roundtrip_strips_transient_metadata_and_disconnects_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let dio_path = dir.path().join("live_snapshot.dio");
        let mut session = Session::new(std::env::temp_dir());
        let mut planes = std::collections::BTreeMap::new();
        planes.insert(
            "DET/CAM::pixels".to_owned(),
            crate::live_stream::BufferedPlane {
                shape: [4, 4],
                dtype: "F32".into(),
                data: Arc::new(vec![12.0; 16]),
                pulses: 1,
            },
        );
        session
            .live_stream
            .push_test_train(Some(8001), planes.clone());
        session.live_stream.push_test_train(Some(8002), planes);
        let poll = session.invoke(&Request {
            id: 1,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(poll.result["state"]["integration"]["frames"], 2);

        let save = session.invoke(&Request {
            id: 2,
            action: "save_project".into(),
            payload: json!({ "path": dio_path }),
            cached_buffers: vec![],
        });
        assert_eq!(
            save.result["ok"], true,
            "save_project failed: {:?}",
            save.result
        );

        // Open saved project: must disconnect live stream and open as a clean 1-frame cached image.
        let open = session.invoke(&Request {
            id: 3,
            action: "open_project".into(),
            payload: json!({ "path": dio_path }),
            cached_buffers: vec![],
        });
        assert_eq!(
            open.result["ok"], true,
            "open_project failed: {:?}",
            open.result
        );
        assert_eq!(open.result["state"]["liveStream"]["connected"], false);
        assert_eq!(open.result["state"]["isLiveImage"], false);
        assert_eq!(open.result["state"]["liveStream"]["bufferCount"], 0);
        assert_eq!(open.result["state"]["integration"]["frames"], 1);
        assert_eq!(
            open.result["state"]["imageSources"]
                .as_array()
                .map_or(0, Vec::len),
            0
        );
        assert!(
            session
                .image
                .as_ref()
                .unwrap()
                .options
                .get("live_stream")
                .is_none()
        );
    }

    #[test]
    fn live_stream_navigation_bounds_autosave_next_image_and_source_rollback() {
        let mut session = Session::new(std::env::temp_dir());
        let make_train = |v1: f32, v2: f32| {
            let mut m = std::collections::BTreeMap::new();
            m.insert(
                "CAM/1::pixels".to_owned(),
                crate::live_stream::BufferedPlane {
                    shape: [4, 4],
                    dtype: "F32".into(),
                    data: Arc::new(vec![v1; 16]),
                    pulses: 1,
                },
            );
            m.insert(
                "CAM/2::adc".to_owned(),
                crate::live_stream::BufferedPlane {
                    shape: [6, 6],
                    dtype: "F32".into(),
                    data: Arc::new(vec![v2; 36]),
                    pulses: 1,
                },
            );
            m
        };

        // Invalid live_stream_connect inputs rejected cleanly
        let bad_frames = session.invoke(&Request {
            id: 1,
            action: "live_stream_connect".into(),
            payload: json!({ "endpoint": "tcp://127.0.0.1:4545", "max_frames": -5 }),
            cached_buffers: vec![],
        });
        assert_eq!(bad_frames.result["ok"], false);

        // Enable auto_save with empty output_directory — live poll must not crash on `zmq://`
        session.settings.auto_save = true;
        session.files.output_directory.clear();
        session
            .live_stream
            .push_test_train(Some(9001), make_train(1.0, 2.0));
        session
            .live_stream
            .push_test_train(Some(9002), make_train(3.0, 4.0));
        let p1 = session.invoke(&Request {
            id: 2,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(p1.result["ok"], true);

        // `next_image` files_only on zmq:// image returns `imageUnavailable: true` cleanly
        let next_file = session.invoke(&Request {
            id: 3,
            action: "next_image".into(),
            payload: json!({ "direction": 1, "step": 1, "files_only": true }),
            cached_buffers: vec![],
        });
        assert_eq!(next_file.result["ok"], true);
        assert_eq!(next_file.result["imageUnavailable"], true);

        // Pause on frame 1/2, push train 3 while paused, then select frame 3 via integration_navigation!
        let step_back = session.invoke(&Request {
            id: 4,
            action: "live_stream_control".into(),
            payload: json!({ "operation": "select_frame", "frame": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(step_back.result["ok"], true);
        assert_eq!(step_back.result["state"]["integration"]["frames"], 2);
        session
            .live_stream
            .push_test_train(Some(9003), make_train(5.0, 6.0));
        // Combined frame+direction must fail
        let bad_nav = session.invoke(&Request {
            id: 5,
            action: "integration_navigation".into(),
            payload: json!({ "frame": 3, "direction": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(bad_nav.result["ok"], false);
        // Selecting frame 3 (> stale image.frames 2) succeeds against live buffer_count=3
        let nav3 = session.invoke(&Request {
            id: 6,
            action: "integration_navigation".into(),
            payload: json!({ "frame": 3 }),
            cached_buffers: vec![],
        });
        assert_eq!(nav3.result["ok"], true);
        assert_eq!(nav3.result["state"]["liveStream"]["trainId"], 9003);

        // Calibrated incompatible source switch via select_source pauses and rolls back selectedSource!
        session.settings.calibrated = true;
        let bad_src = session.invoke(&Request {
            id: 7,
            action: "live_stream_control".into(),
            payload: json!({ "operation": "select_source", "source": "CAM/2::adc" }),
            cached_buffers: vec![],
        });
        assert_eq!(bad_src.result["ok"], true);
        assert_eq!(bad_src.result["state"]["liveStream"]["paused"], true);
        assert_eq!(
            bad_src.result["state"]["liveStream"]["selectedSource"],
            "CAM/1::pixels"
        );
        assert_eq!(bad_src.result["state"]["shape"], json!([4, 4]));

        // Uncalibrated set_config_source on active config immediately re-applies current train with new source
        session.settings.calibrated = false;
        let cfg_map = session.invoke(&Request {
            id: 8,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_config_source",
                "configuration_index": 0,
                "source": "CAM/2::adc"
            }),
            cached_buffers: vec![],
        });
        assert_eq!(cfg_map.result["ok"], true);
        assert_eq!(cfg_map.result["state"]["selectedImageSource"], "CAM/2::adc");
        assert_eq!(cfg_map.result["state"]["shape"], json!([6, 6]));

        // Explicit select_source overrides and clears the active configuration's mapping
        let override_src = session.invoke(&Request {
            id: 9,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "select_source",
                "source": "CAM/1::pixels"
            }),
            cached_buffers: vec![],
        });
        assert_eq!(override_src.result["ok"], true);
        assert_eq!(
            override_src.result["state"]["selectedImageSource"],
            "CAM/1::pixels"
        );
        assert_eq!(override_src.result["state"]["shape"], json!([4, 4]));
        assert_eq!(
            override_src.result["state"]["liveStream"]["selectedSource"],
            "CAM/1::pixels"
        );
        assert!(
            override_src.result["state"]["liveStream"]["configSources"]
                .get("0")
                .is_none()
        );

        // Calibrated set_config_source mismatch pauses and rolls back configSources
        session.settings.calibrated = true;
        let bad_cfg = session.invoke(&Request {
            id: 10,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_config_source",
                "configuration_index": 0,
                "source": "CAM/2::adc"
            }),
            cached_buffers: vec![],
        });
        assert_eq!(bad_cfg.result["ok"], true);
        assert_eq!(bad_cfg.result["state"]["liveStream"]["paused"], true);
        assert!(
            bad_cfg.result["state"]["liveStream"]["configSources"]
                .get("0")
                .is_none()
        );
        assert_eq!(
            bad_cfg.result["state"]["selectedImageSource"],
            "CAM/1::pixels"
        );
        assert_eq!(bad_cfg.result["state"]["shape"], json!([4, 4]));
    }

    #[test]
    fn live_stream_per_config_ownership_and_non_live_autopause() {
        let mut session = Session::new(std::env::temp_dir());
        let img0 = crate::image::Image::from_in_memory(
            PathBuf::from("/tmp/ref0.tif"),
            [4, 4],
            vec![10.0; 16],
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            "ref".into(),
        )
        .unwrap();
        let mut img0 = img0;
        img0.options = json!({});
        session.publish_image(img0).unwrap();
        session.calculate(false).unwrap();

        let add = session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        assert_eq!(add.result["ok"], true);
        let sel0 = session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel0.result["ok"], true);

        // Bind only config 1 to CAM/1::pixels while viewing config 0
        let conn = session.invoke(&Request {
            id: 3,
            action: "live_stream_connect".into(),
            payload: json!({
                "endpoint": "tcp://127.0.0.1:9",
                "config_sources": { "1": "CAM/1::pixels" }
            }),
            cached_buffers: vec![],
        });
        assert_eq!(conn.result["ok"], true);
        assert!(conn.result["state"]["liveStream"]["primaryConfig"].is_null());

        let mut planes = std::collections::BTreeMap::new();
        planes.insert(
            "CAM/1::pixels".to_owned(),
            crate::live_stream::BufferedPlane {
                shape: [4, 4],
                dtype: "F32".into(),
                data: Arc::new(vec![7.0; 16]),
                pulses: 1,
            },
        );
        session.live_stream.push_test_train(Some(8101), planes);

        // Polling while on config 0 updates only config 1 and leaves config 0's ref image untouched
        let poll = session.invoke(&Request {
            id: 4,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(poll.result["ok"], true);
        assert_eq!(poll.result["unchanged"], true);
        assert_eq!(poll.result["liveStreamUpdatedConfigs"], json!([1]));
        assert_eq!(
            session.image.as_ref().unwrap().path,
            PathBuf::from("/tmp/ref0.tif")
        );

        // Switching to config 1 shows its updated live stream frame, and opening a non-live image auto-pauses
        let sel1 = session.invoke(&Request {
            id: 5,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel1.result["ok"], true);
        assert!(
            sel1.result["state"]["imagePath"]
                .as_str()
                .unwrap()
                .starts_with("zmq://")
        );

        let mut offline1 = crate::image::Image::from_in_memory(
            PathBuf::from("/tmp/offline1.tif"),
            [4, 4],
            vec![3.0; 16],
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            "offline".into(),
        )
        .unwrap();
        offline1.options = json!({});
        session.publish_image(offline1).unwrap();
        let snap = session
            .live_stream
            .snapshot_for_config(session.project.selected);
        assert_eq!(snap["paused"], true);
        assert_eq!(snap["bufferCount"], 1);
        let _ = session.live_stream.disconnect(true);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn combine_groups_support_off_excluded_and_multiple_groups() {
        let mut session = Session::new(std::env::temp_dir());
        let set_cfg = |s: &mut Session, val: f32| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from(format!("/tmp/det_{val}.tif")),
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
            s.publish_image(img).unwrap();
            s.settings.calibrated = true;
            s.calculate(false).unwrap();
        };

        // Config 0 & 1 calibrated in Group 1; Config 2 uncalibrated in Group: Off (null)
        set_cfg(&mut session, 10.0);
        session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        set_cfg(&mut session, 20.0);
        session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        // Leave Config 2 uncalibrated & put it in Group: Off
        session.settings.calibrated = false;
        let off = session.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({ "combine_group": null }),
            cached_buffers: vec![],
        });
        assert_eq!(off.result["ok"], true);
        assert_eq!(off.result["state"]["combination"]["excluded"], true);
        assert_eq!(off.result["state"]["combination"]["ready"], false);

        // Switching to Config 0 (Group 1) shows Combine is ready even though Config 2 is uncalibrated
        session.invoke(&Request {
            id: 4,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let enable = session.invoke(&Request {
            id: 5,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true }),
            cached_buffers: vec![],
        });
        assert_eq!(enable.result["ok"], true);
        assert_eq!(enable.result["state"]["combination"]["ready"], true);
        assert_eq!(
            enable.result["state"]["combination"]["activeIndices"],
            json!([0, 1])
        );
        assert!(enable.result["pattern"].is_object());

        // Switching to uncalibrated Off Config 2 keeps patterns=true while Config 2 stays standalone
        let sel2 = session.invoke(&Request {
            id: 6,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 2 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel2.result["state"]["combination"]["patterns"], true);
        assert_eq!(sel2.result["state"]["combination"]["excluded"], true);
        assert_eq!(sel2.result["state"]["combination"]["ready"], false);

        // Calibrate Config 2, add Config 3, assign both to Group 2 -> separate combined pattern
        set_cfg(&mut session, 100.0);
        session.invoke(&Request {
            id: 7,
            action: "combination_settings".into(),
            payload: json!({ "combine_group": 2 }),
            cached_buffers: vec![],
        });
        session.invoke(&Request {
            id: 8,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        set_cfg(&mut session, 200.0);
        let grp2 = session.invoke(&Request {
            id: 9,
            action: "combination_settings".into(),
            payload: json!({ "combine_group": 2 }),
            cached_buffers: vec![],
        });
        assert_eq!(grp2.result["ok"], true);
        assert_eq!(grp2.result["state"]["combination"]["activeGroup"], 2);
        assert_eq!(
            grp2.result["state"]["combination"]["activeIndices"],
            json!([2, 3])
        );
        let y2: f64 = grp2.result["pattern"]["y"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .fold(0.0, f64::max);

        let sel0 = session.invoke(&Request {
            id: 10,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel0.result["state"]["combination"]["activeGroup"], 1);
        assert_eq!(
            sel0.result["state"]["combination"]["activeIndices"],
            json!([0, 1])
        );
        let y1: f64 = sel0.result["pattern"]["y"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .fold(0.0, f64::max);
        assert!(
            y1 > 5.0 && y2 > y1 * 5.0,
            "Group 2 ({y2}) must differ from Group 1 ({y1})"
        );

        // Removing Config 1 shifts Config 2 & 3 -> 1 & 2 while keeping Group 2 membership intact
        let sel1 = session.invoke(&Request {
            id: 11,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel1.result["ok"], true);
        let rm = session.invoke(&Request {
            id: 12,
            action: "configuration".into(),
            payload: json!({ "operation": "remove" }),
            cached_buffers: vec![],
        });
        assert_eq!(rm.result["ok"], true);
        assert_eq!(
            rm.result["state"]["combination"]["activeIndices"],
            json!([1, 2])
        );
    }

    #[test]
    fn open_image_on_non_live_config_does_not_pause_other_config_stream() {
        let mut session = Session::new(std::env::temp_dir());
        let mut img0 = crate::image::Image::from_in_memory(
            PathBuf::from("/tmp/cfg0.tif"),
            [4, 4],
            vec![1.0; 16],
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            "ref".into(),
        )
        .unwrap();
        img0.options = json!({});
        session.publish_image(img0).unwrap();

        let add = session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        assert_eq!(add.result["ok"], true);
        let sel0 = session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel0.result["ok"], true);

        let conn = session.invoke(&Request {
            id: 3,
            action: "live_stream_connect".into(),
            payload: json!({
                "endpoint": "tcp://127.0.0.1:9",
                "config_sources": { "1": "CAM/1::pixels" }
            }),
            cached_buffers: vec![],
        });
        assert_eq!(conn.result["ok"], true);
        assert_eq!(conn.result["state"]["liveStream"]["paused"], false);

        // Dispatch open_image while on Config 0 (even to a missing path) must not pause Config 1's stream
        let _ = session.invoke(&Request {
            id: 4,
            action: "open_image".into(),
            payload: json!({ "path": "/tmp/nonexistent_cfg0_frame.tif" }),
            cached_buffers: vec![],
        });
        assert_eq!(
            session
                .live_stream
                .snapshot_for_config(session.project.selected)["paused"],
            false
        );

        // Opening another offline image via publish_image on Config 0 also leaves Config 1 streaming
        let mut offline0 = crate::image::Image::from_in_memory(
            PathBuf::from("/tmp/cfg0_next.tif"),
            [4, 4],
            vec![2.0; 16],
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            "ref".into(),
        )
        .unwrap();
        offline0.options = json!({});
        session.publish_image(offline0).unwrap();
        assert_eq!(
            session
                .live_stream
                .snapshot_for_config(session.project.selected)["paused"],
            false
        );

        // Switching to owned Config 1 and loading a non-live image DOES pause the stream
        session.invoke(&Request {
            id: 5,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        let _ = session.invoke(&Request {
            id: 6,
            action: "open_image".into(),
            payload: json!({ "path": "/tmp/nonexistent_cfg1_frame.tif" }),
            cached_buffers: vec![],
        });
        assert_eq!(
            session
                .live_stream
                .snapshot_for_config(session.project.selected)["paused"],
            true
        );
        let _ = session.live_stream.disconnect(true);
    }

    #[test]
    fn live_stream_multi_config_select_source_preserves_mapping_and_set_config_source_null_unbinds()
    {
        let mut session = Session::new(std::env::temp_dir());
        session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });

        let conn = session.invoke(&Request {
            id: 3,
            action: "live_stream_connect".into(),
            payload: json!({
                "endpoint": "tcp://127.0.0.1:9",
                "config_sources": {
                    "0": "DET/A::data",
                    "1": "DET/B::data",
                }
            }),
            cached_buffers: vec![],
        });
        assert_eq!(conn.result["ok"], true);

        let mut planes = std::collections::BTreeMap::new();
        for (key, val) in [
            ("DET/A::data", 1.0_f32),
            ("DET/B::data", 2.0_f32),
            ("DET/C::data", 3.0_f32),
        ] {
            planes.insert(
                key.to_owned(),
                crate::live_stream::BufferedPlane {
                    shape: [4, 4],
                    dtype: "F32".into(),
                    data: Arc::new(vec![val; 16]),
                    pulses: 1,
                },
            );
        }
        session.live_stream.push_test_train(Some(9201), planes);

        let poll = session.invoke(&Request {
            id: 4,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(poll.result["ok"], true);
        assert_eq!(poll.result["state"]["selectedImageSource"], "DET/A::data");

        // Changing source via select_source while on Config 0 keeps both Config 0 and Config 1 mapped
        let sel_src = session.invoke(&Request {
            id: 5,
            action: "live_stream_control".into(),
            payload: json!({ "operation": "select_source", "source": "DET/C::data" }),
            cached_buffers: vec![],
        });
        assert_eq!(sel_src.result["ok"], true);
        assert_eq!(
            sel_src.result["state"]["selectedImageSource"],
            "DET/C::data"
        );
        assert_eq!(
            sel_src.result["state"]["liveStream"]["configSources"],
            json!({ "0": "DET/C::data", "1": "DET/B::data" })
        );

        // Unbinding Config 1 via set_config_source(None) succeeds without rolling back
        let unbind1 = session.invoke(&Request {
            id: 6,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_config_source",
                "configuration_index": 1,
                "source": null
            }),
            cached_buffers: vec![],
        });
        assert_eq!(unbind1.result["ok"], true);
        assert_eq!(
            unbind1.result["state"]["liveStream"]["configSources"],
            json!({ "0": "DET/C::data" })
        );

        // Unbinding the final Config 0 also commits cleanly and clears primary_config so new trains don't overwrite it
        let unbind0 = session.invoke(&Request {
            id: 7,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_config_source",
                "configuration_index": 0,
                "source": null
            }),
            cached_buffers: vec![],
        });
        assert_eq!(unbind0.result["ok"], true);
        assert_eq!(
            unbind0.result["state"]["liveStream"]["configSources"],
            json!({})
        );
        assert!(!session.live_stream.owns_config(0));

        // Binding a config to a source absent from the current train must not silently roll back
        let bind_missing = session.invoke(&Request {
            id: 8,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_config_source",
                "configuration_index": 1,
                "source": "DET/FUTURE::data"
            }),
            cached_buffers: vec![],
        });
        assert_eq!(bind_missing.result["ok"], true);
        assert_eq!(
            bind_missing.result["state"]["liveStream"]["configSources"],
            json!({ "1": "DET/FUTURE::data" })
        );
        let _ = session.live_stream.disconnect(true);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn off_group_uses_standalone_cake_and_background_live_update_refreshes_combine() {
        let mut session = Session::new(std::env::temp_dir());
        let load_det = |s: &mut Session, val: f32, name: &str| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from(format!("/tmp/{name}.tif")),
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
            s.publish_image(img).unwrap();
            s.settings.calibrated = true;
            s.control.request_cake(true);
            s.calculate(false).unwrap();
        };

        // Config 0 & Config 1 in Group 1; Config 2 in Group Off with its own standalone cake
        load_det(&mut session, 10.0, "c0");
        session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load_det(&mut session, 20.0, "c1");
        session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load_det(&mut session, 50.0, "c2");
        session.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({ "combine_group": null }),
            cached_buffers: vec![],
        });

        // Enable Combine patterns & cakes on Group 1 first
        session.invoke(&Request {
            id: 4,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let combo = session.invoke(&Request {
            id: 5,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true, "cakes": true }),
            cached_buffers: vec![],
        });
        assert_eq!(combo.result["ok"], true);
        assert!(session.combination_patterns_active());

        // Switching to standalone Config 2 (Group Off) must report combination_patterns_active == false
        // and displayed_cake() must return Config 2's standalone cake rather than None
        session.invoke(&Request {
            id: 6,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 2 }),
            cached_buffers: vec![],
        });
        assert!(!session.combination_patterns_active());
        assert!(session.cake.is_some());
        assert!(session.displayed_cake().is_some());
        assert!(session.displayed_cake_values().is_some());

        // Select Config 0 (Group 1) and connect Config 1 to a live stream while Config 0 stays static
        session.invoke(&Request {
            id: 7,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let before_max: f64 = session
            .combination
            .pattern
            .as_deref()
            .and_then(|v| {
                v["y"]
                    .as_array()
                    .map(|arr| arr.iter().filter_map(Value::as_f64).fold(0.0, f64::max))
            })
            .unwrap_or(0.0);

        session.invoke(&Request {
            id: 8,
            action: "live_stream_connect".into(),
            payload: json!({
                "endpoint": "tcp://127.0.0.1:9",
                "config_sources": { "1": "DET/1::data" }
            }),
            cached_buffers: vec![],
        });
        let mut planes = std::collections::BTreeMap::new();
        planes.insert(
            "DET/1::data".to_owned(),
            crate::live_stream::BufferedPlane {
                shape: [16, 16],
                dtype: "F32".into(),
                data: Arc::new(vec![200.0; 256]),
                pulses: 1,
            },
        );
        session
            .live_stream
            .push_test_train(Some(9301), planes.clone());

        // A live exposure must suspend the previous file/file combination.
        let first = session.invoke(&Request {
            id: 9,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        let state = &first.result["state"]["combination"];
        assert_eq!(state["fixedReferenceAvailable"], true);
        assert_eq!(state["ready"], false);
        assert!(session.combination.pattern.is_none() && session.combination.cake.is_none());
        let change = |s: &mut Session, payload| {
            s.invoke(&Request {
                id: 10,
                action: "combination_settings".into(),
                payload,
                cached_buffers: vec![],
            })
        };
        assert_eq!(
            change(&mut session, json!({"auto_match":true})).result["ok"],
            false
        );
        let allowed = change(&mut session, json!({"fixed_reference":true}));
        assert_eq!(
            allowed.result["state"]["combination"]["fixedReference"],
            true
        );
        assert!(session.combination_patterns_active() && session.combination_cakes_active());
        session.live_stream.push_test_train(Some(9302), planes);

        // A new train from the same source keeps the explicit reference.
        let poll = session.invoke(&Request {
            id: 9,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(poll.result["ok"], true);
        assert_eq!(poll.result["liveStreamUpdatedConfigs"], json!([1]));
        assert!(poll.result["pattern"].is_object());
        let after_max = poll.result["pattern"]["y"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_f64)
            .fold(0.0, f64::max);
        assert!(
            after_max > before_max * 2.0,
            "Combined pattern max should reflect Config 1 live update (before={before_max}, after={after_max})"
        );
        assert_eq!(
            change(&mut session, json!({"fixed_reference":false})).result["ok"],
            true
        );
        assert!(!session.combination_ready());
        assert_eq!(
            change(&mut session, json!({"fixed_reference":true})).result["ok"],
            true
        );
        load_det(&mut session, 40.0, "c0");
        assert!(
            !session.combination_ready(),
            "reloading the same path requires consent"
        );
        session.image.as_mut().unwrap().options["run_frame"] = json!({"run": 509, "trainId":9302});
        assert_eq!(
            change(&mut session, json!({"fixed_reference":true})).result["ok"],
            false
        );
        assert!(!session.combination_ready());
        let _ = session.live_stream.disconnect(true);
    }

    #[test]
    fn live_dark_subtracts_only_live_frames_and_leaves_offline_images_untouched() {
        let mut session = Session::new(std::env::temp_dir());
        let dark_path =
            std::env::temp_dir().join(format!("dioptas_live_dark_test_{}.npy", std::process::id()));
        {
            // Non-symmetric row gradient: raw row r has value (r + 1) * 2.5
            let header = "{'descr': '<f4', 'fortran_order': False, 'shape': (4, 4), }";
            let mut npy = Vec::new();
            npy.extend_from_slice(b"\x93NUMPY\x01\x00");
            let pad = (16 - ((10 + header.len() + 1) % 16)) % 16;
            let header_len = header.len() + pad + 1;
            npy.extend_from_slice(&(header_len as u16).to_le_bytes());
            npy.extend_from_slice(header.as_bytes());
            npy.extend(std::iter::repeat_n(b' ', pad));
            npy.push(b'\n');
            for r in 0..4 {
                let v = ((r + 1) as f32) * 2.5;
                for _c in 0..4 {
                    npy.extend_from_slice(&v.to_le_bytes());
                }
            }
            std::fs::write(&dark_path, npy).unwrap();
        }

        // Add Config 1 with an offline image so set_live_dark on Config 0 does not touch Config 1
        session.invoke(&Request {
            id: 100,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        let mut offline_cfg1 = crate::image::Image::from_in_memory(
            PathBuf::from("/tmp/cfg1_offline.tif"),
            [4, 4],
            vec![99.0; 16],
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            "offline1".into(),
        )
        .unwrap();
        offline_cfg1.options = json!({});
        session.publish_image(offline_cfg1).unwrap();
        session.invoke(&Request {
            id: 101,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });

        let conn = session.invoke(&Request {
            id: 1,
            action: "live_stream_connect".into(),
            payload: json!({
                "endpoint": "tcp://127.0.0.1:9",
                "config_sources": {
                    "0": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                    "1": "HED_IA1_JF500K2/DET/JNGFR02:daqOutput::data.adc"
                }
            }),
            cached_buffers: vec![],
        });
        assert_eq!(conn.result["ok"], true);

        // Non-symmetric live plane: raw row r has value (r + 1) * 10.0
        let mut raw_live = Vec::with_capacity(16);
        for r in 0..4 {
            let v = ((r + 1) as f32) * 10.0;
            raw_live.extend(std::iter::repeat_n(v, 4));
        }
        let mut planes = std::collections::BTreeMap::new();
        planes.insert(
            "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".to_owned(),
            crate::live_stream::BufferedPlane {
                shape: [4, 4],
                dtype: "F32".into(),
                data: Arc::new(raw_live),
                pulses: 1,
            },
        );
        session.live_stream.push_test_train(Some(9401), planes);
        let poll = session.invoke(&Request {
            id: 2,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(poll.result["ok"], true);
        // Image::from_in_memory flips rows: values[0] is raw row 3 (40.0), values[12] is raw row 0 (10.0)
        assert_eq!(session.image.as_ref().unwrap().values[0], 40.0);
        assert_eq!(session.image.as_ref().unwrap().values[12], 10.0);

        let set_dark = session.invoke(&Request {
            id: 3,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_live_dark",
                "configuration_index": 0,
                "data_path": dark_path,
                "enabled": true,
                "label": "r0123",
                "run": 123,
                "proposal": 11658,
                "used_frames": 10,
                "basis": "pre-shot",
                "source": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"
            }),
            cached_buffers: vec![],
        });
        assert_eq!(set_dark.result["ok"], true);
        assert_eq!(
            set_dark.result["state"]["liveStream"]["configDarks"]["0"]["enabled"],
            true
        );
        assert_eq!(
            set_dark.result["state"]["liveStream"]["configDarks"]["0"]["label"],
            "r0123"
        );
        // Raw row 3 (40.0 - 10.0 = 30.0) lands at values[0]; raw row 0 (10.0 - 2.5 = 7.5) lands at values[12]
        assert_eq!(session.image.as_ref().unwrap().values[0], 30.0);
        assert_eq!(session.image.as_ref().unwrap().values[12], 7.5);
        // Companion Config 1 offline image remains untouched
        session.invoke(&Request {
            id: 102,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(
            session.image.as_ref().unwrap().path,
            PathBuf::from("/tmp/cfg1_offline.tif")
        );
        assert_eq!(session.image.as_ref().unwrap().values[0], 99.0);
        session.invoke(&Request {
            id: 103,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });

        let off_dark = session.invoke(&Request {
            id: 4,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_live_dark",
                "configuration_index": 0,
                "enabled": false
            }),
            cached_buffers: vec![],
        });
        assert_eq!(off_dark.result["ok"], true);
        assert_eq!(
            off_dark.result["state"]["liveStream"]["configDarks"]["0"]["enabled"],
            false
        );
        assert_eq!(session.image.as_ref().unwrap().values[0], 40.0);
        assert_eq!(session.image.as_ref().unwrap().values[12], 10.0);

        // Re-enable live dark, then verify non-live image does NOT get live dark subtracted
        session.invoke(&Request {
            id: 5,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "set_live_dark",
                "configuration_index": 0,
                "enabled": true
            }),
            cached_buffers: vec![],
        });
        let mut offline = crate::image::Image::from_in_memory(
            PathBuf::from("/tmp/offline_run_frame.tif"),
            [4, 4],
            vec![10.0; 16],
            "F32".into(),
            0,
            1,
            "raw",
            vec![],
            "run".into(),
        )
        .unwrap();
        offline.options = json!({});
        session.publish_image(offline).unwrap();
        assert_eq!(session.image.as_ref().unwrap().values[0], 10.0);

        // Resume after offline image auto-pause, then verify wrong detector-unit dark
        // (CAM/2 dark against CAM/1 stream) is NOT subtracted
        session.live_stream.resume();
        session.live_stream.set_config_dark(
            0,
            Some(crate::live_stream::LiveDarkPlane {
                data: Arc::new(vec![5.0; 16]),
                shape: [4, 4],
                enabled: true,
                label: "r0999".into(),
                run: Some(999),
                proposal: Some(11658),
                used_frames: 5,
                basis: "pre-shot".into(),
                source: Some("HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels".into()),
            }),
        );
        let mut planes2 = std::collections::BTreeMap::new();
        planes2.insert(
            "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".to_owned(),
            crate::live_stream::BufferedPlane {
                shape: [4, 4],
                dtype: "F32".into(),
                data: Arc::new(vec![25.0; 16]),
                pulses: 1,
            },
        );
        session.live_stream.push_test_train(Some(9402), planes2);
        let poll2 = session.invoke(&Request {
            id: 6,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(poll2.result["ok"], true);
        assert_eq!(session.image.as_ref().unwrap().values[0], 25.0);

        // Capture dark directly from buffered live trains and subtract mean
        let _ = session.invoke(&Request {
            id: 7,
            action: "live_stream_control".into(),
            payload: json!({ "operation": "set_live_dark", "configuration_index": 0 }),
            cached_buffers: vec![],
        });
        let mut planes3 = std::collections::BTreeMap::new();
        planes3.insert(
            "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".to_owned(),
            crate::live_stream::BufferedPlane {
                shape: [4, 4],
                dtype: "F32".into(),
                data: Arc::new(vec![15.0; 16]),
                pulses: 1,
            },
        );
        session.live_stream.push_test_train(Some(9403), planes3);
        let _ = session.invoke(&Request {
            id: 8,
            action: "live_stream_poll".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        // Buffer has train 9402 (25.0) and train 9403 (15.0) for CAM/1 -> mean = 20.0 -> 15 - 20 = -5.0
        let cap = session.invoke(&Request {
            id: 9,
            action: "live_stream_control".into(),
            payload: json!({
                "operation": "capture_live_dark",
                "configuration_index": 0,
                "frames": 2
            }),
            cached_buffers: vec![],
        });
        assert_eq!(cap.result["ok"], true);
        assert_eq!(
            cap.result["state"]["liveStream"]["configDarks"]["0"]["basis"],
            "live-buffer"
        );
        assert_eq!(
            cap.result["state"]["liveStream"]["configDarks"]["0"]["usedFrames"],
            2
        );
        assert_eq!(session.image.as_ref().unwrap().values[0], -5.0);

        let _ = std::fs::remove_file(&dark_path);
        let _ = session.live_stream.disconnect(true);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn auto_match_caches_q_plan_lazily_updates_companion_and_preserves_heterogeneous_combine_cache()
    {
        let mut session = Session::new(std::env::temp_dir());
        let load_det = |s: &mut Session, val: f32, name: &str, tilt: f64, bins: usize| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from(format!("/tmp/{name}.tif")),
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
            s.publish_image(img).unwrap();
            s.settings.calibrated = true;
            s.settings.geometry.dist = 0.2;
            s.settings.geometry.wavelength = 1.0e-10;
            s.settings.geometry.pixel1 = 1e-3;
            s.settings.geometry.pixel2 = 1e-3;
            s.settings.geometry.poni1 = 8.0 * 1e-3;
            s.settings.geometry.poni2 = 8.0 * 1e-3;
            s.settings.geometry.rot1 = tilt;
            s.settings.unit = "2th_deg".into();
            s.settings.automatic_binning = true;
            s.settings.bins = bins;
        };

        // Config 0 & Config 1 with different tilts (overlapping 2theta, distinct geometry) in 2th_deg
        load_det(&mut session, 100.0, "auto0", 0.0, 20);
        session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load_det(&mut session, 50.0, "auto1", 0.015, 24);
        session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });

        // Capture a visible overlay on Config 0 before enabling combine patterns.
        session.invoke(&Request {
            id: 20,
            action: "integrate".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        let ovl = session.invoke(&Request {
            id: 21,
            action: "integration_overlay".into(),
            payload: json!({ "operation": "capture" }),
            cached_buffers: vec![],
        });
        assert_eq!(ovl.result["ok"], true);

        // Enable combine patterns + auto_match (method: integral) -> triggers q_A^-1 matching & plan caching
        let combined = session.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({
                "patterns": true,
                "auto_match": true,
                "match_method": "integral",
                "match_reference": 0
            }),
            cached_buffers: vec![],
        });
        assert_eq!(combined.result["ok"], true, "{}", combined.result);
        assert_eq!(combined.result["state"]["integrationDirty"], false);
        assert_eq!(
            combined.result["pattern"]["curves"]
                .as_array()
                .map_or(0, |c| c.len()),
            1,
            "visible overlays must be retained in combine-pattern fast paths"
        );
        assert!(
            session.combination_plans.has_coverage("q_A^-1"),
            "auto_match should persist q_A^-1 coverage/plan in combination_plans"
        );
        // Inactive Config 1 had factor updated lazily without building processed_raster eagerly
        let comp_state = &session.project.configurations[1].as_ref().unwrap().state;
        assert!(comp_state.processing.factor > 1.5);
        assert!(comp_state.processed_raster.is_none());

        // Switching to Config 1 preserves the combined pattern (cache hit) and materializes raster lazily
        let combined_ptr_before = Arc::as_ptr(session.combination.pattern.as_ref().unwrap());
        let sel1 = session.invoke(&Request {
            id: 4,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel1.result["ok"], true);
        assert_eq!(sel1.result["state"]["integrationDirty"], false);
        assert_eq!(
            sel1.result["pattern"]["curves"]
                .as_array()
                .map_or(0, |c| c.len()),
            1
        );
        assert!(session.processed_raster.is_some());
        assert_eq!(
            Arc::as_ptr(session.combination.pattern.as_ref().unwrap()),
            combined_ptr_before,
            "switching configs in same combine group should reuse cached combined pattern"
        );

        // Turning off Combine patterns with an overlay loaded must integrate the single-detector
        // pattern instead of leaving an empty x=[] pattern.
        let single = session.invoke(&Request {
            id: 5,
            action: "combination_settings".into(),
            payload: json!({ "patterns": false }),
            cached_buffers: vec![],
        });
        assert_eq!(single.result["ok"], true);
        assert_eq!(single.result["state"]["integrationDirty"], false);
        assert!(
            !single.result["pattern"]["x"].as_array().unwrap().is_empty(),
            "disabling Combine patterns with overlays loaded must populate standalone pattern x/y"
        );
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn live_train_defers_companion_rasters_until_selected() {
        let mut session = Session::new(std::env::temp_dir());
        let setup = |s: &mut Session| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from("/tmp/live_init.tif"),
                [8, 8],
                vec![5.0; 64],
                "F32".into(),
                0,
                1,
                "raw",
                vec![],
                "det".into(),
            )
            .unwrap();
            img.options = json!({});
            s.publish_image(img).unwrap();
            s.settings.calibrated = true;
            s.settings.geometry.dist = 0.2;
            s.settings.geometry.wavelength = 1.0e-10;
            s.settings.geometry.pixel1 = 1e-4;
            s.settings.geometry.pixel2 = 1e-4;
            s.settings.geometry.poni1 = 4e-4;
            s.settings.geometry.poni2 = 4e-4;
        };
        setup(&mut session);
        session.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        setup(&mut session);
        session.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        session.invoke(&Request {
            id: 3,
            action: "live_stream_connect".into(),
            payload: json!({
                "endpoint": "tcp://127.0.0.1:9",
                "config_sources": { "0": "CAM/0::px", "1": "CAM/1::px" }
            }),
            cached_buffers: vec![],
        });
        let mut planes = std::collections::BTreeMap::new();
        let mk = |v: f32| crate::live_stream::BufferedPlane {
            shape: [8, 8],
            dtype: "F32".into(),
            data: Arc::new(vec![v; 64]),
            pulses: 1,
        };
        planes.insert("CAM/0::px".into(), mk(12.0));
        planes.insert("CAM/1::px".into(), mk(34.0));
        session.live_stream.push_test_train(Some(9901), planes);
        let poll = session.invoke(&Request {
            id: 4,
            action: "live_stream_poll".into(),
            payload: json!({ "skip_raw_image": false }),
            cached_buffers: vec![],
        });
        assert_eq!(poll.result["ok"], true);
        // Active config has raster; inactive companion skipped Raster::image build until selected
        assert!(session.image_raster.is_some());
        let comp = &session.project.configurations[1].as_ref().unwrap().state;
        assert_eq!(comp.image.as_ref().unwrap().values[0], 34.0);
        assert!(comp.image_raster.is_none());

        let sel1 = session.invoke(&Request {
            id: 5,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(sel1.result["ok"], true);
        assert!(session.image_raster.is_some());
        let _ = session.live_stream.disconnect(true);
    }

    #[test]
    fn open_external_frame_skip_raw_image_defers_raw_raster_when_processing_active() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.npy");
        write_npy_f32(&path, 8, 8, 10.0);
        let mut s = Session::new(dir.path().into());
        s.settings.calibrated = true;
        s.settings.geometry.auto_assign = false;
        // Enable scale/offset processing so processed_values != image.values.
        s.processing.factor = 2.0;
        s.processing.scale = 1.0;
        s.processing.offset = 5.0;
        s.processing
            .restore_background("bg".into(), [8, 8], vec![1.0; 64], true);
        assert!(s.processing.active());

        let reply = s.invoke(&Request {
            id: 1,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": path,
                "display_path": "p011658 / r0700",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "VAREX",
                "file_info": "test",
                "defer_integration": true,
                "skip_raw_image": true,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(reply.result["ok"], true, "{}", reply.result);
        assert!(reply.result.get("image").is_some());
        assert!(reply.result.get("rawImage").is_none());
        assert!(s.image_raster.is_none());
        assert!(s.processed_raster.is_some());

        // Requesting full state materializes image_raster lazily.
        let st = s.invoke(&Request {
            id: 2,
            action: "state".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(st.result["ok"], true);
        assert!(s.image_raster.is_some());
        assert!(st.result.get("rawImage").is_some());
    }

    #[test]
    fn wave3_silent_active_load_state_returns_both_processed_and_raw_rasters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame_s.npy");
        write_npy_f32(&path, 8, 8, 20.0);
        let mut s = Session::new(dir.path().into());
        s.settings.calibrated = true;
        s.settings.geometry.auto_assign = false;
        s.processing.factor = 2.0;
        s.processing
            .restore_background("bg".into(), [8, 8], vec![2.0; 64], true);

        let reply = s.invoke(&Request {
            id: 1,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": path,
                "display_path": "p011658 / r0701",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "VAREX",
                "file_info": "test",
                "defer_integration": true,
                "silent": true,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(reply.result["ok"], true, "{}", reply.result);
        assert!(s.image_raster.is_none());
        assert!(s.processed_raster.is_none());

        let st = s.invoke(&Request {
            id: 2,
            action: "state".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(st.result["ok"], true);
        let img_id = st.result["image"]["bufferId"].as_str().unwrap();
        let raw_id = st.result["rawImage"]["bufferId"].as_str().unwrap();
        assert_ne!(img_id, raw_id);
        assert!(s.image_raster.is_some());
        assert!(s.processed_raster.is_some());
    }

    #[test]
    fn wave3_skip_raw_then_disable_processing_materializes_visible_rasters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame_d.npy");
        write_npy_f32(&path, 8, 8, 15.0);
        let mut s = Session::new(dir.path().into());
        s.settings.calibrated = true;
        s.settings.geometry.auto_assign = false;
        s.processing
            .restore_background("bg".into(), [8, 8], vec![3.0; 64], true);

        let reply = s.invoke(&Request {
            id: 1,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": path,
                "display_path": "p011658 / r0702",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "VAREX",
                "file_info": "test",
                "defer_integration": true,
                "skip_raw_image": true,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(reply.result["ok"], true);
        assert!(s.image_raster.is_none());
        assert!(s.processed_raster.is_some());

        let toggled = s.invoke(&Request {
            id: 2,
            action: "integration_image_background".into(),
            payload: json!({ "enabled": false }),
            cached_buffers: vec![],
        });
        assert_eq!(toggled.result["ok"], true, "{}", toggled.result);
        assert!(toggled.result.get("image").is_some());
        assert!(toggled.result.get("rawImage").is_some());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave3_external_frame_cache_hit_restores_processing_variance() {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.npy");
        let path_b = dir.path().join("b.npy");
        write_npy_f32(&path_a, 8, 8, 10.0);
        write_npy_f32(&path_b, 8, 8, 250.0);

        let mut s = Session::new(dir.path().into());
        s.settings.calibrated = true;
        s.settings.geometry.auto_assign = false;
        s.processing
            .restore_background("bg".into(), [8, 8], vec![2.0; 64], true);

        let open = |s: &mut Session, id: u64, path: &Path| {
            let r = s.invoke(&Request {
                id,
                action: "open_external_frame".into(),
                payload: json!({
                    "data_path": path,
                    "display_path": path.to_string_lossy(),
                    "frame": 0,
                    "frames": 1,
                    "sources": [],
                    "selected_source": "VAREX",
                    "file_info": "test",
                    "defer_integration": false,
                }),
                cached_buffers: vec![],
            });
            assert_eq!(r.result["ok"], true, "{}", r.result);
        };

        open(&mut s, 1, &path_a);
        let var_a = s
            .processing
            .variance()
            .expect("frame A should populate processing variance");
        open(&mut s, 2, &path_b);
        let var_b = s
            .processing
            .variance()
            .expect("frame B should populate processing variance");
        assert_ne!(var_a[0], var_b[0]);

        // Cache hit back to A must restore A's exact variance (not leave B's).
        open(&mut s, 3, &path_a);
        let var_a_hit = s
            .processing
            .variance()
            .expect("cache hit for frame A must restore processing variance");
        assert_eq!(var_a_hit.as_slice(), var_a.as_slice());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave9_combined_auto_match_parity_silent_no_cake_and_cache_safety() {
        let dir = tempfile::tempdir().unwrap();
        let make_setup = |unit: &str| {
            let mut s = Session::new(dir.path().into());
            let setup_cfg = |sess: &mut Session, val: f32, name: &str, tilt: f64| {
                let path = dir.path().join(format!("{name}.npy"));
                write_npy_f32(&path, 16, 16, val);
                sess.settings.calibrated = true;
                sess.settings.geometry.auto_assign = false;
                sess.settings.geometry.dist = 0.2;
                sess.settings.geometry.wavelength = 1.0e-10;
                sess.settings.geometry.pixel1 = 1e-3;
                sess.settings.geometry.pixel2 = 1e-3;
                sess.settings.geometry.poni1 = 8.0 * 1e-3;
                sess.settings.geometry.poni2 = 8.0 * 1e-3;
                sess.settings.geometry.rot1 = tilt;
                sess.settings.unit = unit.into();
                sess.settings.automatic_binning = false;
                sess.settings.bins = 32;
                sess.settings.solid_angle = true;
                path
            };
            let p0 = setup_cfg(&mut s, 100.0, "w9_d0", 0.0);
            let r0 = s.invoke(&Request {
                id: 1,
                action: "open_external_frame".into(),
                payload: json!({
                    "data_path": p0,
                    "display_path": "p011658 / w9_d0",
                    "frame": 0,
                    "frames": 1,
                    "sources": [],
                    "selected_source": "VAREX",
                    "file_info": "test",
                    "defer_integration": false,
                }),
                cached_buffers: vec![],
            });
            assert_eq!(r0.result["ok"], true, "{}", r0.result);
            s.invoke(&Request {
                id: 2,
                action: "configuration".into(),
                payload: json!({ "operation": "add" }),
                cached_buffers: vec![],
            });
            let p1 = setup_cfg(&mut s, 50.0, "w9_d1", 0.015);
            let r1 = s.invoke(&Request {
                id: 3,
                action: "open_external_frame".into(),
                payload: json!({
                    "data_path": p1,
                    "display_path": "p011658 / w9_d1",
                    "frame": 0,
                    "frames": 1,
                    "sources": [],
                    "selected_source": "JF",
                    "file_info": "test",
                    "defer_integration": false,
                }),
                cached_buffers: vec![],
            });
            assert_eq!(r1.result["ok"], true, "{}", r1.result);
            s.invoke(&Request {
                id: 4,
                action: "configuration".into(),
                payload: json!({ "operation": "select", "index": 0 }),
                cached_buffers: vec![],
            });
            s
        };

        // 1. Parity test across both q_A^-1 and d_A (auto_match fast path vs manual same factors).
        for unit in ["q_A^-1", "d_A"] {
            let mut s_auto = make_setup(unit);
            let r_auto = s_auto.invoke(&Request {
                id: 10,
                action: "combination_settings".into(),
                payload: json!({
                    "patterns": true,
                    "auto_match": true,
                    "match_method": "integral",
                    "match_reference": 0,
                }),
                cached_buffers: vec![],
            });
            assert_eq!(r_auto.result["ok"], true, "{}", r_auto.result);
            let factors = r_auto.result["state"]["combination"]["lastMatch"]["factors"]
                .as_array()
                .unwrap()
                .clone();
            let f1 = factors[1].as_f64().unwrap();
            assert!(
                (f1 - 2.0).abs() < 1e-2,
                "unit={unit} unexpected factor {f1}"
            );

            let mut s_ref = make_setup(unit);
            if let Some(c) = s_ref.project.configurations[1].as_mut() {
                let st = &mut std::rc::Rc::make_mut(c).state;
                st.processing.factor = f1;
                st.processing.clear_cache();
                st.processed_values = None;
                st.processed_raster = None;
                st.scientific_generation += 1;
            }
            let r_ref = s_ref.invoke(&Request {
                id: 11,
                action: "combination_settings".into(),
                payload: json!({
                    "patterns": true,
                    "auto_match": false,
                }),
                cached_buffers: vec![],
            });
            assert_eq!(r_ref.result["ok"], true, "{}", r_ref.result);

            let xa = r_auto.result["pattern"]["x"].as_array().unwrap();
            let xr = r_ref.result["pattern"]["x"].as_array().unwrap();
            let ya = r_auto.result["pattern"]["y"].as_array().unwrap();
            let yr = r_ref.result["pattern"]["y"].as_array().unwrap();
            assert_eq!(xa.len(), xr.len(), "unit={unit} x length mismatch");
            assert_eq!(ya.len(), yr.len(), "unit={unit} y length mismatch");
            for (i, (a, b)) in xa.iter().zip(xr.iter()).enumerate() {
                let (va, vb) = (a.as_f64().unwrap(), b.as_f64().unwrap());
                assert!(
                    (va - vb).abs() <= 1e-10 * vb.abs().max(1.0),
                    "unit={unit} x[{i}]"
                );
            }
            for (i, (a, b)) in ya.iter().zip(yr.iter()).enumerate() {
                let (va, vb) = (a.as_f64().unwrap(), b.as_f64().unwrap());
                assert!(
                    (va - vb).abs() <= 1e-10 * vb.abs().max(1.0),
                    "unit={unit} y[{i}]"
                );
            }

            // 2. Silent companion no-cake, pattern identity update, & lazy standalone pattern.
            if unit == "q_A^-1" {
                let p0b = dir.path().join("w9_d0_b.npy");
                let p1b = dir.path().join("w9_d1_b.npy");
                write_npy_f32(&p0b, 16, 16, 120.0);
                write_npy_f32(&p1b, 16, 16, 40.0);
                let rc = s_auto.invoke(&Request {
                    id: 12,
                    action: "open_external_frame".into(),
                    payload: json!({
                        "data_path": p1b,
                        "display_path": "p011658 / w9_d1_b",
                        "frame": 0,
                        "frames": 1,
                        "sources": [],
                        "selected_source": "JF",
                        "file_info": "test",
                        "configuration_index": 1,
                        "silent": true,
                        "defer_integration": false,
                    }),
                    cached_buffers: vec![],
                });
                assert_eq!(rc.result["ok"], true, "{}", rc.result);
                let c1 = &s_auto.project.configurations[1].as_ref().unwrap().state;
                assert!(c1.cake.is_none(), "silent companion must not build cake");
                assert!(
                    c1.patterns.raw.is_none(),
                    "silent companion must skip standalone pattern when combining"
                );
                let ra = s_auto.invoke(&Request {
                    id: 13,
                    action: "open_external_frame".into(),
                    payload: json!({
                        "data_path": p0b,
                        "display_path": "p011658 / w9_d0_b",
                        "frame": 0,
                        "frames": 1,
                        "sources": [],
                        "selected_source": "VAREX",
                        "file_info": "test",
                        "defer_integration": false,
                        "skip_raw_image": true,
                        "requested_products": { "cake": false },
                    }),
                    cached_buffers: vec![],
                });
                assert_eq!(ra.result["ok"], true, "{}", ra.result);
                assert_eq!(ra.result["state"]["integrationDirty"], false);
                assert_eq!(s_auto.patterns.name, " w9_d0_b");
                assert!(
                    s_auto.patterns.raw.is_none(),
                    "active detector must skip standalone pattern when combining"
                );
                assert!(
                    ra.result["pattern"]["x"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty())
                );
                assert!(
                    s_auto
                        .external_frame_cache
                        .iter()
                        .any(|e| e.raw_curve.is_none() && e.cake.is_none()),
                    "external_frame_cache must hold the incomplete p0b entry"
                );

                // 3. Stale combined cake must be cleared by the pattern-only fast path.
                let r_cake_on = s_auto.invoke(&Request {
                    id: 14,
                    action: "combination_settings".into(),
                    payload: json!({ "cakes": true }),
                    cached_buffers: vec![],
                });
                assert_eq!(r_cake_on.result["ok"], true);
                assert!(s_auto.combination.cake.is_some());
                let p0c = dir.path().join("w9_d0_c.npy");
                write_npy_f32(&p0c, 16, 16, 200.0);
                let r_nocake = s_auto.invoke(&Request {
                    id: 15,
                    action: "open_external_frame".into(),
                    payload: json!({
                        "data_path": p0c,
                        "display_path": "p011658 / w9_d0_c",
                        "frame": 0,
                        "frames": 1,
                        "sources": [],
                        "selected_source": "VAREX",
                        "file_info": "test",
                        "defer_integration": false,
                        "skip_raw_image": true,
                        "requested_products": { "cake": false },
                    }),
                    cached_buffers: vec![],
                });
                assert_eq!(r_nocake.result["ok"], true);
                assert!(
                    s_auto.combination.cake.is_none(),
                    "pattern-only fast path must clear stale combined cake from previous frame"
                );

                // 4. External frame cache safety: disabling combine and revisiting p0b
                // with cake: false must hit the cache and still populate a standalone pattern.
                let roff = s_auto.invoke(&Request {
                    id: 16,
                    action: "combination_settings".into(),
                    payload: json!({ "patterns": false, "cakes": false }),
                    cached_buffers: vec![],
                });
                assert_eq!(roff.result["ok"], true);
                assert!(!roff.result["pattern"]["x"].as_array().unwrap().is_empty());

                let revisit = s_auto.invoke(&Request {
                    id: 17,
                    action: "open_external_frame".into(),
                    payload: json!({
                        "data_path": p0b,
                        "display_path": "p011658 / w9_d0_b",
                        "frame": 0,
                        "frames": 1,
                        "sources": [],
                        "selected_source": "VAREX",
                        "file_info": "test",
                        "defer_integration": false,
                        "requested_products": { "cake": false },
                    }),
                    cached_buffers: vec![],
                });
                assert_eq!(revisit.result["ok"], true);
                assert!(
                    s_auto.patterns.raw.is_some(),
                    "revisiting incomplete cache entry with combine off must compute standalone pattern"
                );
                assert!(
                    !revisit.result["pattern"]["x"]
                        .as_array()
                        .unwrap()
                        .is_empty()
                );

                // 5. Enabling automatic pattern background after skipped combine integration succeeds.
                let r_comb_again = s_auto.invoke(&Request {
                    id: 18,
                    action: "combination_settings".into(),
                    payload: json!({ "patterns": true }),
                    cached_buffers: vec![],
                });
                assert_eq!(r_comb_again.result["ok"], true);
                let r_skip_again = s_auto.invoke(&Request {
                    id: 19,
                    action: "open_external_frame".into(),
                    payload: json!({
                        "data_path": p0c,
                        "display_path": "p011658 / w9_d0_c",
                        "frame": 0,
                        "frames": 1,
                        "sources": [],
                        "selected_source": "VAREX",
                        "file_info": "test",
                        "defer_integration": false,
                        "requested_products": { "cake": false },
                    }),
                    cached_buffers: vec![],
                });
                assert_eq!(r_skip_again.result["ok"], true);
                assert!(s_auto.patterns.raw.is_none());
                let r_bg = s_auto.invoke(&Request {
                    id: 20,
                    action: "integration_background".into(),
                    payload: json!({ "enabled": true }),
                    cached_buffers: vec![],
                });
                assert_eq!(r_bg.result["ok"], true, "{}", r_bg.result);
                assert!(s_auto.patterns.raw.is_some());
            }
        }
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave9_auto_match_bypasses_matched_cache_when_mask_plugin_enabled() {
        let mut s = Session::new(std::env::temp_dir());
        let load = |sess: &mut Session, vals: Vec<f32>, name: &str, tilt: f64| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from(format!("/tmp/{name}.tif")),
                [16, 16],
                vals,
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
            sess.settings.use_mask = true;
            sess.settings.geometry.dist = 0.2;
            sess.settings.geometry.wavelength = 1.0e-10;
            sess.settings.geometry.pixel1 = 1e-3;
            sess.settings.geometry.pixel2 = 1e-3;
            sess.settings.geometry.poni1 = 8.0 * 1e-3;
            sess.settings.geometry.poni2 = 8.0 * 1e-3;
            sess.settings.geometry.rot1 = tilt;
            sess.settings.unit = "q_A^-1".into();
            sess.settings.automatic_binning = false;
            sess.settings.bins = 32;
            sess.settings.solid_angle = true;
        };
        load(&mut s, vec![100.0; 256], "mp0", 0.0);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        let mut v1 = vec![50.0; 256];
        v1[128] = 80.0; // below 120 unscaled, above 120 once multiplied by ~2.0 factor
        load(&mut s, v1, "mp1", 0.015);
        s.plugins.states[0].enabled = true;
        s.plugins.states[0].settings["above_enabled"] = json!(true);
        s.plugins.states[0].settings["above_value"] = json!(120.0);
        s.invoke(&Request {
            id: 3,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let r = s.invoke(&Request {
            id: 4,
            action: "combination_settings".into(),
            payload: json!({
                "patterns": true,
                "auto_match": true,
                "match_method": "integral",
                "match_reference": 0,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r.result["ok"], true, "{}", r.result);
        let c1 = &s.project.configurations[1].as_ref().unwrap().state;
        assert!(
            (c1.processing.factor - 2.0).abs() < 1e-1,
            "unexpected factor {}",
            c1.processing.factor
        );
        // Image::from_in_memory flips rows vertically, so locate the hot pixel dynamically.
        let hot_idx = c1
            .image
            .as_ref()
            .unwrap()
            .values
            .iter()
            .position(|&v| v > 60.0)
            .expect("hot pixel");
        assert!(
            c1.processed_values.as_ref().unwrap()[hot_idx] > 120.0,
            "hot pixel must exceed threshold after factor scaling"
        );
        // The hot pixel must be the only masked pixel after scaling (80 * ~2 > 120).
        assert_eq!(
            c1.effective_mask[hot_idx], 1,
            "threshold plugin must re-evaluate after factor scaling and mask hot pixel"
        );
        assert_eq!(
            c1.effective_mask.iter().filter(|&&b| b != 0).count(),
            1,
            "only the hot pixel should be masked"
        );
        let comb_auto = s.combination.pattern.clone().expect("combined pattern");
        // Verify the combined pattern reflects the post-scale mask rather than a stale cache.
        let r_off = s.invoke(&Request {
            id: 5,
            action: "combination_settings".into(),
            payload: json!({ "patterns": false }),
            cached_buffers: vec![],
        });
        assert_eq!(r_off.result["ok"], true, "{}", r_off.result);
        let r_fresh = s.invoke(&Request {
            id: 6,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true, "auto_match": false }),
            cached_buffers: vec![],
        });
        assert_eq!(r_fresh.result["ok"], true, "{}", r_fresh.result);
        let comb_fresh = s
            .combination
            .pattern
            .clone()
            .expect("fresh combined pattern");
        let xa = comb_auto["x"].as_array().expect("auto x");
        let xf = comb_fresh["x"].as_array().expect("fresh x");
        let ya = comb_auto["y"].as_array().expect("auto y");
        let yf = comb_fresh["y"].as_array().expect("fresh y");
        assert_eq!(xa.len(), xf.len(), "x length mismatch");
        assert_eq!(ya.len(), yf.len(), "y length mismatch");
        for (i, (a, b)) in xa.iter().zip(xf.iter()).enumerate() {
            let (va, vb) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert!(
                (va - vb).abs() <= 1e-10 * vb.abs().max(1.0),
                "x[{i}] mismatch: {va} vs {vb}"
            );
        }
        let max_diff = ya
            .iter()
            .zip(yf.iter())
            .map(|(a, b)| (a.as_f64().unwrap() - b.as_f64().unwrap()).abs())
            .fold(0.0_f64, f64::max);
        assert!(
            max_diff < 1e-10,
            "auto-matched combined pattern drifted from fresh recomputation: max_diff={max_diff}"
        );
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave10_disable_combination_returns_pattern_cake_and_spottiness() {
        let mut s = Session::new(std::env::temp_dir());
        let load = |sess: &mut Session, val: f32, name: &str, tilt: f64| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from(format!("/tmp/{name}.tif")),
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
            sess.settings.spread = true;
        };
        load(&mut s, 100.0, "w10_dc0", 0.0);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 60.0, "w10_dc1", 0.015);
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let r_on = s.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({
                "patterns": true,
                "cakes": true,
                "requested_products": { "cake": true, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_on.result["ok"], true, "{}", r_on.result);
        // Trigger a fresh frame load with skip_for_combination active so raw is None.
        let dir = tempfile::tempdir().unwrap();
        let p0 = dir.path().join("w10_dc0_next.npy");
        write_npy_f32(&p0, 16, 16, 120.0);
        let r_load = s.invoke(&Request {
            id: 4,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": p0,
                "display_path": "p011658 / w10_dc0_next",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "VAREX",
                "file_info": "test",
                "defer_integration": false,
                "requested_products": { "cake": true, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_load.result["ok"], true, "{}", r_load.result);
        assert!(s.patterns.raw.is_none());

        let r_off = s.invoke(&Request {
            id: 5,
            action: "combination_settings".into(),
            payload: json!({
                "patterns": false,
                "cakes": false,
                "requested_products": { "cake": true, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_off.result["ok"], true, "{}", r_off.result);
        assert!(!r_off.result["pattern"]["x"].as_array().unwrap().is_empty());
        assert!(
            r_off.result["cake"].is_object(),
            "cake metadata must be attached in disabling reply"
        );
        assert_eq!(
            r_off.result["state"]["integration"]["spottinessAvailable"], true,
            "spottinessAvailable must reflect materialized standalone curve"
        );
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave10_enable_background_ignores_invalid_previous_disabled_range() {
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
        };
        load(&mut s, 100.0, "w10_bg0", 0.0);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 60.0, "w10_bg1", 0.015);
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        // Seed a disabled background draft with an out-of-range interval.
        s.patterns.background.enabled = false;
        s.patterns.background.range = Some([999.0, 1000.0]);
        let r_on = s.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true }),
            cached_buffers: vec![],
        });
        assert_eq!(r_on.result["ok"], true, "{}", r_on.result);
        let p0 = dir.path().join("w10_bg0_next.npy");
        write_npy_f32(&p0, 16, 16, 110.0);
        let r_load = s.invoke(&Request {
            id: 4,
            action: "open_external_frame".into(),
            payload: json!({
                "data_path": p0,
                "display_path": "p011658 / w10_bg0_next",
                "frame": 0,
                "frames": 1,
                "sources": [],
                "selected_source": "VAREX",
                "file_info": "test",
                "defer_integration": false,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_load.result["ok"], true, "{}", r_load.result);
        assert!(s.patterns.raw.is_none());

        let r_bg = s.invoke(&Request {
            id: 5,
            action: "integration_background".into(),
            payload: json!({
                "enabled": true,
                "range": null,
                "order": 2,
                "iterations": 2,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_bg.result["ok"], true, "{}", r_bg.result);
        assert!(s.patterns.raw.is_some());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave10_combination_refresh_preserves_mask_raster_with_roi() {
        let mut s = Session::new(std::env::temp_dir());
        let load = |sess: &mut Session, val: f32, name: &str, tilt: f64| {
            let mut img = crate::image::Image::from_in_memory(
                PathBuf::from(format!("/tmp/{name}.tif")),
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
            sess.settings.use_mask = true;
            sess.settings.roi = Some([2, 14, 2, 14]);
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
        };
        load(&mut s, 100.0, "w10_roi0", 0.0);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 60.0, "w10_roi1", 0.015);
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let r_on = s.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true }),
            cached_buffers: vec![],
        });
        assert_eq!(r_on.result["ok"], true, "{}", r_on.result);
        assert!(
            s.mask_raster.is_some(),
            "combination refresh must keep mask_raster when ROI is set without plugins"
        );
        let r_state = s.invoke(&Request {
            id: 4,
            action: "state".into(),
            payload: json!({}),
            cached_buffers: vec![],
        });
        assert_eq!(r_state.result["ok"], true);
        assert!(r_state.result["mask"].is_object());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave10_map_cross_unit_reintegration_under_combination_uses_selected_frame() {
        let dir = tempfile::tempdir().unwrap();
        let write_h5 = |name: &str, val: f32| {
            let path = dir.path().join(name);
            let f = hdf5::File::create(&path).unwrap();
            let data = vec![val; 256];
            f.new_dataset::<f32>()
                .shape((16, 16))
                .create("data")
                .unwrap()
                .write_raw(&data)
                .unwrap();
            path
        };
        let p1 = write_h5("map_001.h5", 100.0);
        let p2 = write_h5("map_002.h5", 250.0);

        let mut s = Session::new(dir.path().to_path_buf());
        let r_open = s.invoke(&Request {
            id: 1,
            action: "open_image".into(),
            payload: json!({ "path": p1, "dataset": "data" }),
            cached_buffers: vec![],
        });
        assert_eq!(r_open.result["ok"], true, "{}", r_open.result);
        s.settings.calibrated = true;
        s.settings.geometry.dist = 0.2;
        s.settings.geometry.wavelength = 1.0e-10;
        s.settings.geometry.pixel1 = 1e-3;
        s.settings.geometry.pixel2 = 1e-3;
        s.settings.geometry.poni1 = 8e-3;
        s.settings.geometry.poni2 = 8e-3;
        s.settings.unit = "q_A^-1".into();
        s.settings.automatic_binning = false;
        s.settings.bins = 32;
        s.calculate(false).unwrap();
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        let r_o2 = s.invoke(&Request {
            id: 3,
            action: "open_image".into(),
            payload: json!({ "path": p1, "dataset": "data" }),
            cached_buffers: vec![],
        });
        assert_eq!(r_o2.result["ok"], true, "{}", r_o2.result);
        s.settings.calibrated = true;
        s.settings.geometry.dist = 0.2;
        s.settings.geometry.wavelength = 1.0e-10;
        s.settings.geometry.pixel1 = 1e-3;
        s.settings.geometry.pixel2 = 1e-3;
        s.settings.geometry.poni1 = 8e-3;
        s.settings.geometry.poni2 = 8e-3;
        s.settings.geometry.rot1 = 0.015;
        s.settings.unit = "q_A^-1".into();
        s.settings.automatic_binning = false;
        s.settings.bins = 32;
        s.invoke(&Request {
            id: 4,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });

        let series = crate::series::Series::new(
            vec![1.0, 2.0],
            vec![100.0, 100.0, 250.0, 250.0],
            "q_A^-1".into(),
            Some(1.0e-10),
            vec![
                crate::series::Entry {
                    path: p1.to_string_lossy().into_owned(),
                    frame: 0,
                },
                crate::series::Entry {
                    path: p2.to_string_lossy().into_owned(),
                    frame: 0,
                },
            ],
            vec!["map_001".into(), "map_002".into()],
            2,
        )
        .unwrap();
        s.batch = Some(series.clone());
        s.scan = Some(crate::scan::Scan::new(series, &s.patterns, &s.control).unwrap());

        s.settings.unit = "2th_deg".into();
        s.patterns.unit = "2th_deg".into();
        s.patterns.background.enabled = true;
        s.patterns.background.range = None;

        let r_comb = s.invoke(&Request {
            id: 5,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true }),
            cached_buffers: vec![],
        });
        assert_eq!(r_comb.result["ok"], true, "{}", r_comb.result);

        let r_map = s.invoke(&Request {
            id: 6,
            action: "map_select".into(),
            payload: json!({ "index": 1, "reintegrate": true }),
            cached_buffers: vec![],
        });
        assert_eq!(r_map.result["ok"], true, "{}", r_map.result);
        assert_eq!(s.patterns.name, "map_002");
        let raw = s.patterns.raw.as_ref().expect("standalone raw curve");
        assert!(
            raw.y.iter().all(|&v| v > 200.0),
            "expected frame 2 (~250), got stale frame: {:?}",
            &raw.y[..raw.y.len().min(5)]
        );
    }
}
