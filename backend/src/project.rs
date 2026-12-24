//! Format-2 .dio compatibility and per-configuration scientific ownership.
//! Unknown state/objects stay in an owned archive; saves publish a sibling file.
use super::*;
use checkpoint::Checkpoint;
#[path = "project/compact.rs"]
mod compact;
#[path = "project_config.rs"]
mod config;
#[cfg(debug_assertions)]
#[path = "project/development.rs"]
mod development;
#[path = "project_io.rs"]
mod io;
#[path = "project/navigation.rs"]
mod navigation;
#[cfg(test)]
#[path = "project/persistence_tests.rs"]
mod persistence_tests;
#[path = "project_phases.rs"]
mod phase;
#[path = "project/recovery.rs"]
mod recovery;
#[path = "project/recovery_history.rs"]
mod recovery_history;
#[path = "project_series.rs"]
mod series;
#[path = "project/series_arrays.rs"]
mod series_arrays;
use io::*;
use std::rc::Rc;
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
fn next_id() -> u64 {
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
#[derive(Clone)]
pub(super) struct Configuration {
    id: u64,
    pub(super) state: Checkpoint,
    document: Arc<Value>,
    source_index: Option<usize>,
    pub(super) label: String,
}
#[derive(Clone)]
pub(super) struct Project {
    pub path: Option<PathBuf>,
    pub configurations: Vec<Option<Rc<Configuration>>>,
    pub selected: usize,
    document: Arc<Value>,
    active_document: Arc<Value>,
    active_source: Option<usize>,
    active_label: String,
    pub active_id: u64,
    archive: Option<Arc<Archive>>,
    #[cfg(debug_assertions)]
    omit_development_session: bool,
}
impl Default for Project {
    fn default() -> Self {
        Self {
            path: None,
            configurations: vec![None],
            selected: 0,
            document: Arc::new(json!({})),
            active_document: Arc::new(json!({})),
            active_source: None,
            active_label: "Configuration 1".into(),
            active_id: next_id(),
            archive: None,
            #[cfg(debug_assertions)]
            omit_development_session: false,
        }
    }
}
impl Project {
    pub fn labels(&self) -> Vec<String> {
        self.configurations
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if i == self.selected {
                    self.active_label.clone()
                } else {
                    c.as_ref().unwrap().label.clone()
                }
            })
            .collect()
    }
}
impl Session {
    pub(super) fn configuration_summaries(&self) -> Value {
        let labels = self.project.labels();
        let items: Vec<Value> = (0..self.project.configurations.len())
            .map(|i| {
                if i == self.project.selected {
                    json!({
                        "index": i,
                        "label": labels[i],
                        "active": true,
                        "hasImage": self.image.is_some(),
                        "imageName": self.image.as_ref().and_then(|img| img.path.file_name()).map(|n| n.to_string_lossy().into_owned()),
                        "shape": self.image.as_ref().map(|img| img.shape),
                        "calibrated": self.settings.calibrated,
                        "distMm": self.settings.calibrated.then_some(self.settings.geometry.dist * 1000.0),
                        "calibrant": self.calibration.reference.name,
                    })
                } else {
                    let cfg = self.project.configurations[i].as_ref().unwrap();
                    let st = &cfg.state;
                    json!({
                        "index": i,
                        "label": labels[i],
                        "active": false,
                        "hasImage": st.image.is_some(),
                        "imageName": st.image.as_ref().and_then(|img| img.path.file_name()).map(|n| n.to_string_lossy().into_owned()),
                        "shape": st.image.as_ref().map(|img| img.shape),
                        "calibrated": st.settings.calibrated,
                        "distMm": st.settings.calibrated.then_some(st.settings.geometry.dist * 1000.0),
                        "calibrant": st.calibration.reference.name,
                    })
                }
            })
            .collect();
        json!(items)
    }
    pub(super) fn forget_other_shared_history(&mut self) {
        for c in self.project.configurations.iter_mut().flatten() {
            Rc::make_mut(c)
                .state
                .integration_history
                .forget_shared_edits();
        }
    }
    fn capture_configuration(&self) -> Configuration {
        Configuration {
            id: self.project.active_id,
            state: self.checkpoint(),
            document: self.project.active_document.clone(),
            source_index: self.project.active_source,
            label: self.project.active_label.clone(),
        }
    }
    pub(super) fn select_configuration(&mut self, index: usize) -> Result<(), String> {
        self.select_configuration_with_options(index, true, false)
    }
    pub(super) fn select_configuration_for_replace(&mut self, index: usize) -> Result<(), String> {
        self.select_configuration_with_options(index, false, false)
    }
    pub(super) fn select_configuration_with_options(
        &mut self,
        index: usize,
        materialize: bool,
        skip_raw_image: bool,
    ) -> Result<(), String> {
        if index >= self.project.configurations.len() {
            return Err("Choose an existing configuration.".into());
        }
        if index == self.project.selected {
            return Ok(());
        }
        let current = self.capture_configuration();
        let target = self.project.configurations[index]
            .as_ref()
            .ok_or("Configuration is unavailable.")?
            .clone();
        self.project.configurations[self.project.selected] = Some(Rc::new(current));
        let phases = self.phases.clone();
        let global_patterns = self.patterns.clone();
        let revision = self.revision;
        let shared_overlays_changed = target.state.patterns.overlays != global_patterns.overlays;
        self.restore_checkpoint(target.state.clone());
        self.phases = phases;
        self.patterns.restore_global(&global_patterns);
        self.project.selected = index;
        self.project.active_id = target.id;
        self.project.active_document = target.document.clone();
        self.project.active_source = target.source_index;
        self.project.active_label = target.label.clone();
        self.project.configurations[index] = None;
        self.revision = revision;
        // Materialize rasters/integration deferred by background live updates or auto-match.
        if materialize {
            let refreshed_processing = if self.image.is_some()
                && (self.processed_values.is_none()
                    || (self.processing.active() && self.processed_raster.is_none()))
            {
                self.prepare_processing_inner(true)?;
                true
            } else {
                false
            };
            self.ensure_visible_rasters(skip_raw_image);
            if self.image.is_some()
                && (refreshed_processing || (self.settings.use_mask && self.mask_raster.is_none()))
            {
                self.refresh_masks(&self.control.clone())?;
            }
            if self.image.is_some()
                && self.settings.calibrated
                && self.patterns.raw.is_none()
                && !self.combination_patterns_active()
            {
                self.calculate(false)?;
            }
            #[cfg(feature = "dioptrin")]
            if self.image.is_some()
                && self.settings.calibrated
                && self.control.cake_requested()
                && self.cake.is_none()
                && !self.combination_cakes_active()
            {
                self.ensure_cake()?;
            }
        }
        // Inspection belongs to the restored configuration, including its
        // geometry and image generation; keep valid clicks when switching.
        if let Some(image) = &self.image {
            self.retain_inspection(image.shape);
        } else {
            self.inspection = None;
        }
        self.extend_phase_reflections_for_range();
        self.rebuild_pattern()?;
        if shared_overlays_changed && let Some(scan) = &mut self.scan {
            let refit =
                crate::batch_pattern_background::changed(&target.state.patterns, &self.patterns);
            if refit {
                scan.background_pending = true;
            }
            if refit || scan.expressions.iter().any(|(_, e)| e.contains("ovl")) {
                scan.rebuild(false, &self.patterns)?;
            }
        }
        Ok(())
    }
    fn configuration_reply(&mut self) -> Reply {
        self.configuration_reply_with_options(false)
    }
    fn configuration_reply_with_options(&mut self, skip_raw_image: bool) -> Reply {
        self.revision += 1;
        let mut reply = self.snapshot_with_options(true, true, true, skip_raw_image);
        reply.result["clearImage"] = json!(self.image.is_none());
        reply
    }
    pub(super) fn project_command(
        &mut self,
        action: &str,
        args: &Value,
    ) -> Result<Option<Reply>, String> {
        match action {
            "recovery_status" => {
                check_keys(args, &[])?;
                Ok(Some(Reply::metadata(
                    json!({"ok":true,"revision":self.revision}),
                )))
            }
            "recovery_checkpoint" => self.save_recovery_checkpoint(args).map(Some),
            "recovery_restore" => self.restore_recovery_checkpoint(args).map(Some),
            #[cfg(debug_assertions)]
            "development_checkpoint" => self.save_development_checkpoint(args).map(Some),
            #[cfg(debug_assertions)]
            "development_restore" => self.restore_development_checkpoint(args).map(Some),
            "configuration_navigation" => self.navigate_configurations(args).map(Some),
            "save_project" => {
                check_keys(args, &["path", "defer_integration", "euxfel"])?;
                let euxfel = match args.get("euxfel") {
                    None => None,
                    Some(Value::Null) => Some(&Value::Null),
                    Some(v) if v.is_object() => {
                        if v.to_string().len() > 256 * 1024 {
                            return Err("EuXFEL project metadata exceeds size limit.".into());
                        }
                        Some(v)
                    }
                    Some(_) => {
                        return Err("EuXFEL project metadata must be a JSON object or null.".into());
                    }
                };
                let mut file = path(args)?.to_path_buf();
                if !file
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("dio"))
                {
                    file = PathBuf::from(format!("{}.dio", file.display()));
                }
                self.save_native_project_with_options(&file, None, euxfel)?;
                self.project.path = Some(file.clone());
                self.revision += 1;
                let mut reply = self.snapshot(false);
                reply.result["savedPath"] = json!(file);
                Ok(Some(reply))
            }
            "new_project" => {
                check_keys(args, &["defer_integration"])?;
                self.live_stream = Default::default();
                let mut fresh = Session::new(self.root.clone());
                fresh.revision = self.revision;
                std::mem::swap(&mut self.project, &mut fresh.project);
                self.combination = fresh.combination.clone();
                self.restore_checkpoint(fresh.checkpoint());
                self.scxrd = Default::default();
                self.scxrd_undo.clear();
                self.scxrd_redo.clear();
                self.detector_mask.borrow_mut().clear();
                #[cfg(feature = "dioptrin")]
                {
                    self.combination_plans.clear();
                    *self.ring_cache.borrow_mut() = None;
                    *self.massif_cache.borrow_mut() = None;
                    self.native_geometry_cache.borrow_mut().clear();
                    *self.inspection_contour.borrow_mut() = None;
                    *self.inspection_field.borrow_mut() = None;
                    *self.phase_guide_field.borrow_mut() = None;
                    self.pending_distortion = None;
                }
                let mut reply = self.configuration_reply();
                reply.result["scxrd"] = Value::Null;
                Ok(Some(reply))
            }
            "open_project" => {
                check_keys(
                    args,
                    &[
                        "path",
                        "defer_integration",
                        "include_euxfel",
                        "skip_raw_image",
                    ],
                )?;
                let include_euxfel = match args.get("include_euxfel") {
                    None => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err("include_euxfel must be a boolean.".into()),
                };
                let defer_integration = args
                    .get("defer_integration")
                    .map(|v| boolean(v, "Defer integration"))
                    .transpose()?
                    .unwrap_or(false);
                let skip_raw_image = args
                    .get("skip_raw_image")
                    .map(|v| boolean(v, "Skip raw image"))
                    .transpose()?
                    .unwrap_or(false);
                let project_euxfel = self.open_native_project_with_options(
                    path(args)?,
                    defer_integration,
                    skip_raw_image,
                )?;
                let legacy = self.project.document["configurations"]
                    .as_array()
                    .is_some_and(|docs| {
                        docs.iter().any(|doc| {
                            doc["native_desktop"]["sample_absorption"].is_null()
                                && ["cylinder", "sphere"]
                                    .iter()
                                    .any(|kind| doc["img"]["corrections"].get(kind).is_some())
                        })
                    });
                let mut reply = self.configuration_reply_with_options(skip_raw_image);
                if include_euxfel && let Some(euxfel) = project_euxfel {
                    reply.result["projectEuxfel"] = euxfel;
                }
                let legacy_detector = self.project.document["configurations"]
                    .as_array()
                    .is_some_and(|docs| {
                        docs.iter().any(|doc| {
                            doc["native_desktop"]["detector_absorption"]["model"]
                                != "calibrated-pixel-incidence-v1"
                                && doc["img"]["corrections"].get("oiadac").is_some()
                        })
                    });
                let legacy_window = self.project.document["configurations"]
                    .as_array()
                    .is_some_and(|docs| {
                        docs.iter().any(|doc| {
                            doc["native_desktop"]["window_absorption"]["model"]
                                != "detector-mounted-v1"
                                && doc["img"]["corrections"].get("window").is_some()
                        })
                    });
                let notice = match (legacy, legacy_detector, legacy_window) {
                    (false, false, false) => None,
                    (true, false, false) => {
                        Some("Recalculated legacy sample absorption using corrected geometry")
                    }
                    (false, true, false) => Some(
                        "Recalculated detector absorption using calibrated geometry; legacy detector tilt/rotation overrides were discarded",
                    ),
                    (false, false, true) => Some(
                        "Recalculated window absorption from the calibrated detector position and orientation; legacy window tilt/rotation overrides were discarded",
                    ),
                    (true, true, false) => Some(
                        "Recalculated legacy sample and detector absorption using calibrated geometry",
                    ),
                    (true, false, true) => Some(
                        "Recalculated legacy sample and window absorption using calibrated geometry",
                    ),
                    (false, true, true) => Some(
                        "Recalculated detector and window absorption using calibrated geometry; legacy tilt/rotation overrides were discarded",
                    ),
                    (true, true, true) => Some(
                        "Recalculated legacy sample, detector and window absorption using calibrated geometry",
                    ),
                };
                if let Some(notice) = notice {
                    reply.result["correctionNotice"] = json!(notice);
                }
                Ok(Some(reply))
            }
            "configuration" => {
                check_keys(args, &["operation", "index", "name"])?;
                match args["operation"].as_str().unwrap_or("select") {
                    "select" => {
                        let index = integer(
                            &args["index"],
                            "Configuration",
                            0,
                            self.project.configurations.len() - 1,
                        )?;
                        self.select_configuration(index)?;
                    }
                    "add" | "duplicate" => {
                        if self.project.configurations.len() >= 64 {
                            return Err(
                                "A native project supports at most 64 configurations.".into()
                            );
                        }
                        let current = self.capture_configuration();
                        let mut target = if args["operation"] == "duplicate" {
                            current.clone()
                        } else {
                            let mut fresh = Session::new(self.root.clone());
                            fresh.settings.geometry = self.settings.geometry.clone();
                            fresh.settings.calibrated = self.settings.calibrated;
                            fresh.settings.calibration_name =
                                self.settings.calibration_name.clone();
                            fresh.settings.calibration_path =
                                self.settings.calibration_path.clone();
                            fresh.calibration.start = self.calibration.start;
                            fresh.calibration.reference = self.calibration.reference.clone();
                            fresh.calibration.custom = self.calibration.custom.clone();
                            fresh.calibration.reference_wavelength =
                                self.calibration.reference_wavelength;
                            fresh.settings.trim_zeros = true;
                            fresh.settings.use_mask = false;
                            fresh.patterns.background.iterations =
                                defaults()["pattern"]["auto_bkg_iterations"]
                                    .as_u64()
                                    .unwrap() as usize;
                            fresh.calibration.confirmed = self.calibration.confirmed;
                            fresh.calibration.source = self.calibration.source.clone();
                            fresh.files.image_directory = self.files.image_directory.clone();
                            fresh.files.output_directory = self.files.output_directory.clone();
                            if let Some(image) = &self.image {
                                fresh.publish_image(Image::from_cached(
                                    PathBuf::new(),
                                    0,
                                    1,
                                    image.shape,
                                    self.scientific_values().as_ref().clone(),
                                    json!({}),
                                )?)?;
                                fresh.control = self.control.clone();
                                fresh.calculate(false)?;
                            }
                            fresh.files.image_directory = self.files.image_directory.clone();
                            fresh.files.output_directory = self.files.output_directory.clone();
                            fresh.capture_configuration()
                        };
                        if args["operation"] == "add" {
                            target.source_index = None;
                            target.document = Arc::new(json!({}));
                        }
                        let prev_group = self.combine_group_of(self.project.selected);
                        target.label =
                            format!("Configuration {}", self.project.configurations.len() + 1);
                        target.id = next_id();
                        let new_idx = self.project.configurations.len();
                        self.project.configurations.push(Some(Rc::new(target)));
                        let assigned_group = if args["operation"] == "duplicate" {
                            prev_group
                        } else {
                            Some(1)
                        };
                        self.on_combination_config_added(new_idx, assigned_group);
                        self.combination.last_match = None;
                        self.select_configuration(new_idx)?;
                    }
                    "remove" => {
                        if self.project.configurations.len() > 1 {
                            let index = self.project.selected;
                            let target = if index + 1 == self.project.configurations.len() {
                                index - 1
                            } else {
                                index + 1
                            };
                            self.select_configuration(target)?;
                            self.project.configurations.remove(index);
                            if self.project.selected > index {
                                self.project.selected -= 1;
                            }
                            self.live_stream.on_configuration_removed(index);
                            self.on_combination_config_removed(index);
                            #[cfg(feature = "dioptrin")]
                            {
                                self.pending_distortion = None;
                            }
                            self.combination.last_match = None;
                            self.combination.last_match_error = None;
                            self.combination.match_reference = self
                                .combination
                                .match_reference
                                .min(self.project.configurations.len().saturating_sub(1));
                            if self.project.configurations.len() < 2 {
                                self.combination = Default::default();
                                #[cfg(feature = "dioptrin")]
                                {
                                    self.combination_plans.clear();
                                }
                            }
                        }
                    }
                    "rename" => {
                        let name = args["name"]
                            .as_str()
                            .filter(|s| {
                                !s.trim().is_empty()
                                    && s.len() <= 250
                                    && !s.chars().any(char::is_control)
                            })
                            .ok_or("Use a printable configuration name, at most 250 characters.")?;
                        self.project.active_label = name.trim().into();
                    }
                    _ => return Err("Choose select, add, duplicate, remove or rename.".into()),
                }
                Ok(Some(self.configuration_reply()))
            }
            _ => Ok(None),
        }
    }
    #[cfg(any(test, debug_assertions))]
    fn open_native_project(&mut self, path: &Path) -> Result<(), String> {
        self.open_native_project_with_options(path, false, false)
            .map(|_| ())
    }
    fn open_native_project_with_options(
        &mut self,
        path: &Path,
        defer_integration: bool,
        skip_raw_image: bool,
    ) -> Result<Option<Value>, String> {
        let path = crate::path_compat::canonicalize_path(path).map_err(|e| e.to_string())?;
        let source_identity = crate::image::FileIdentity::read(&path)?;
        let mut archive = snapshot_file(&path, &self.control)?;
        let file = archive.file.clone();
        let version = file
            .attr("format_version")
            .ok()
            .and_then(|a| a.read_scalar::<u32>().ok())
            .unwrap_or(0);
        if version != 2 {
            return Err(if version < 2 {
                "This project predates format 2. Open it with the Dioptas version that wrote it and re-export the needed data.".into()
            } else {
                format!("Project format {version} is newer than the supported format 2.")
            });
        }
        let document = read_json_dataset(&file, "state")?;
        let docs = document["configurations"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 64)
            .ok_or("A project needs 1–64 configurations.")?;
        let selected = integer(
            document.get("selected_configuration").unwrap_or(&json!(0)),
            "Selected configuration",
            0,
            docs.len() - 1,
        )?;
        validate_sample_budget(&file, &document)?;
        let mut candidate = Session::new(self.root.clone());
        candidate.control = self.control.clone();
        phase::load(&mut candidate, &document)?;
        config::load_overlays(&mut candidate, &file, &document)?;
        let phases = candidate.phases.clone();
        let global_patterns = candidate.patterns.clone();
        let desktop = read_json_attr(&file, "react_desktop")?.unwrap_or(json!({}));
        let project_euxfel = desktop
            .get("euxfel")
            .filter(|v| v.is_object() && v.to_string().len() <= 256 * 1024)
            .cloned();
        #[cfg(feature = "dioptrin")]
        let (selected_comb_patterns, selected_comb_cakes) = {
            let mut groups = vec![Some(1_u8); docs.len()];
            if let Some(arr) = desktop["combination"]["groups"].as_array() {
                for (idx, val) in arr.iter().take(docs.len()).enumerate() {
                    match val {
                        Value::Null => groups[idx] = None,
                        v => {
                            if let Some(g) = v.as_u64().filter(|&g| (1..=4).contains(&g)) {
                                groups[idx] = Some(g as u8);
                            }
                        }
                    }
                }
            }
            let selected_group = groups[selected];
            let ready_in_group = docs
                .iter()
                .enumerate()
                .filter(|(idx, doc)| {
                    groups[*idx] == selected_group
                        && doc["calibration"]["is_calibrated"] == true
                        && (!doc["image_data"].is_null()
                            || !doc["img"]["filename"].as_str().unwrap_or("").is_empty())
                })
                .count();
            let group_members = groups.iter().filter(|&&g| g == selected_group).count();
            let selected_in_ready_group =
                selected_group.is_some() && group_members >= 2 && ready_in_group == group_members;
            (
                desktop["combination"]["patterns"]
                    .as_bool()
                    .unwrap_or(false)
                    && selected_in_ready_group,
                desktop["combination"]["cakes"].as_bool().unwrap_or(false)
                    && selected_in_ready_group,
            )
        };
        #[cfg(not(feature = "dioptrin"))]
        let _ = defer_integration;
        let mut configurations = Vec::new();
        for (i, doc) in docs.iter().enumerate() {
            self.control.check()?;
            self.control.publish(json!({"running":true,"current":i,"total":docs.len(),"label":"Restoring project configurations"}));
            let mut owner = Session::new(self.root.clone());
            owner.control = self.control.clone();
            owner.phases = phases.clone();
            owner.patterns.restore_global(&global_patterns);
            config::load(
                &mut owner,
                &file,
                doc,
                &desktop,
                config::LoadContext {
                    index: i,
                    selected,
                    #[cfg(feature = "dioptrin")]
                    combination_patterns: selected_comb_patterns,
                    #[cfg(feature = "dioptrin")]
                    combination_cakes: selected_comb_cakes,
                    #[cfg(feature = "dioptrin")]
                    defer_integration,
                    skip_raw_image,
                },
                &mut archive.series_origins,
            )?;
            let mut c = owner.capture_configuration();
            c.document = Arc::new(doc.clone());
            c.source_index = Some(i);
            c.label = doc["native_desktop"]["label"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if c.label.is_empty() {
                c.label = format!("Configuration {}", i + 1);
            }
            #[cfg(feature = "dioptrin")]
            if i == selected {
                std::mem::swap(&mut candidate.engine, &mut owner.engine);
                std::mem::swap(&mut candidate.ring_cache, &mut owner.ring_cache);
            }
            configurations.push(Some(Rc::new(c)));
        }
        let active = configurations[selected].take().unwrap();
        candidate.restore_checkpoint(active.state.clone());
        candidate.phases = phases;
        candidate.patterns.restore_global(&global_patterns);
        candidate.project = Project {
            path: Some(path.clone()),
            configurations,
            selected,
            document: Arc::new(document.clone()),
            active_document: active.document.clone(),
            active_source: Some(selected),
            active_label: active.label.clone(),
            active_id: active.id,
            archive: Some(Arc::new(archive)),
            #[cfg(debug_assertions)]
            omit_development_session: false,
        };
        candidate.combination.patterns = desktop["combination"]["patterns"]
            .as_bool()
            .unwrap_or(false);
        if let Some(arr) = desktop["combination"]["groups"].as_array() {
            for (idx, val) in arr.iter().take(docs.len()).enumerate() {
                let grp = match val {
                    Value::Null => Some(None),
                    v => v
                        .as_u64()
                        .filter(|&g| (1..=4).contains(&g))
                        .map(|g| Some(g as u8)),
                };
                if let Some(grp) = grp {
                    candidate.combination.groups.insert(idx, grp);
                }
            }
        }
        if candidate.extend_phase_reflections_for_range() {
            candidate.rebuild_pattern()?;
        }
        candidate.combination.cakes = desktop["combination"]["cakes"].as_bool().unwrap_or(false);
        candidate.combination.outer_edge_trim = desktop["combination"]["outer_edge_trim"]
            .as_f64()
            .filter(|v| v.is_finite() && (0.0..=0.5).contains(v))
            .unwrap_or(combination::DEFAULT_OUTER_EDGE_TRIM);
        candidate.combination.auto_match = desktop["combination"]["auto_match"]
            .as_bool()
            .unwrap_or(false);
        candidate.combination.match_method = desktop["combination"]["match_method"]
            .as_str()
            .and_then(|s| combination::FactorMatchMethod::parse(s).ok())
            .unwrap_or_default();
        candidate.combination.match_reference = desktop["combination"]["match_reference"]
            .as_u64()
            .map(|i| (i as usize).min(docs.len().saturating_sub(1)))
            .unwrap_or(0);
        candidate.combination.cake_source_unit = desktop["combination"]["cake_source_unit"]
            .as_str()
            .filter(|unit| ["2th_deg", "q_A^-1"].contains(unit))
            .map(str::to_owned);
        candidate.combination.active_indices = candidate.active_combination_indices();
        candidate.revision = self.revision;
        self.control.check()?;
        if source_identity != crate::image::FileIdentity::read(&path)? {
            return Err("Project changed while its snapshot was being restored.".into());
        }
        // No automatic saves, incoming-file watchers, or prior live ZMQ streams remain armed.
        self.live_stream = crate::live_stream::LiveStreamManager::from_project(
            &desktop["live_stream_preset"],
            docs.len(),
        );
        std::mem::swap(&mut self.project, &mut candidate.project);
        std::mem::swap(&mut self.combination, &mut candidate.combination);
        self.restore_checkpoint(candidate.checkpoint());
        #[cfg(feature = "dioptrin")]
        {
            self.pending_distortion = None;
            std::mem::swap(&mut self.engine, &mut candidate.engine);
            self.combination_plans.clear();
        }
        Ok(project_euxfel)
    }
    #[cfg(any(test, debug_assertions))]
    fn save_native_project(&self, path: &Path) -> Result<(), String> {
        self.save_native_project_with_options(path, None, None)
    }
    fn save_native_project_with_recovery(
        &self,
        path: &Path,
        recovery: Option<&Value>,
    ) -> Result<(), String> {
        self.save_native_project_with_options(path, recovery, None)
    }
    fn save_native_project_with_options(
        &self,
        path: &Path,
        recovery: Option<&Value>,
        euxfel: Option<&Value>,
    ) -> Result<(), String> {
        let temp = crate::output::StagedOutput::new(path)?;
        let working = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
        if let Some(source) = &self.project.archive {
            copy_handle(source.snapshot.as_file(), working.path(), &self.control)?;
        }
        let file = if self.project.archive.is_some() {
            hdf5::File::open_rw(working.path())
        } else {
            hdf5::File::create(working.path())
        }
        .native()?;
        #[cfg(debug_assertions)]
        if self.project.omit_development_session {
            replace(&file, "development_session")?;
        }
        let compact = compact::can_compact(&file, &self.control)?;
        if !compact {
            compact::retain_opaque_objects(&file, &self.control)?;
        }
        let mut arrays = series_arrays::Writer::new(
            &file,
            self.project.archive.as_ref().map(|a| &a.series_origins),
            &self.control,
        )?;
        write_scalar_attr(&file, "format_version", 2_u32)?;
        write_text_attr(&file, "__version__", env!("CARGO_PKG_VERSION"))?;
        let payloads = ensure_group(&file, "payloads")?;
        let cache = ensure_group(&file, "cache")?;
        let mut document = self.project.document.as_ref().clone();
        if !document.is_object() {
            document = json!({});
        }
        let mut configs = self.project.configurations.clone();
        configs[self.project.selected] = Some(Rc::new(self.capture_configuration()));
        // Reindex complete configuration groups so unknown extensions follow the
        // configuration through deletion/reordering instead of another index.
        let previous = "__native_previous_configurations";
        if file.link_exists(previous) {
            return Err("Reserved project staging group already exists.".into());
        }
        // Keep the container's own attributes, aliases and unknown children.
        // Stage only the numeric groups owned by the previous document.
        let groups = ensure_group(&file, "configurations")?;
        let staged = file.create_group(previous).native()?;
        for i in 0..self.project.document["configurations"]
            .as_array()
            .map_or(0, Vec::len)
        {
            let name = i.to_string();
            if groups.link_exists(&name) {
                file.relink(
                    &format!("configurations/{name}"),
                    &format!("{previous}/{name}"),
                )
                .native()?;
            }
        }
        let mut used = std::collections::BTreeSet::new();
        let mut config_documents = vec![];
        for (i, c) in configs.iter().enumerate() {
            self.control.check()?;
            self.control.publish(json!({"running":true,"current":i,"total":configs.len(),"label":"Saving project configurations"}));
            let mut c = c.as_ref().unwrap().as_ref().clone();
            c.state.patterns.restore_global(&self.patterns);
            let name = i.to_string();
            if groups.link_exists(&name) {
                return Err("A configuration would overwrite an unknown project extension.".into());
            }
            let old = c.source_index.map(|i| format!("{previous}/{i}"));
            if let Some(old) = old.filter(|p| file.link_exists(p)) {
                if used.insert(old.clone()) {
                    groups.link_hard(&format!("/{old}"), &name).native()?;
                } else if compact {
                    file.group(&old)
                        .native()?
                        .copy_to(&groups, &name)
                        .native()?;
                } else {
                    return Err("Cannot duplicate a configuration with opaque HDF5 references without rewriting its extension addresses.".into());
                }
            }
            let group = ensure_group(&groups, &name)?;
            config_documents.push(config::save(&c, &group, &payloads, &cache, &mut arrays)?);
        }
        drop(staged);
        file.unlink(previous).native()?;
        document["configurations"] = json!(config_documents);
        document["selected_configuration"] = json!(self.project.selected);
        config::save_overlays(self, &payloads, &mut document)?;
        phase::save(self, &mut document)?;
        validate_sample_budget(&file, &document)?;
        write_json_dataset(&file, "state", &document)?;
        // Recovery metadata belongs to the automatic checkpoint only. A user
        // project saved after recovery must never retain its private identity.
        replace(&file, "native_recovery")?;
        if let Some(recovery) = recovery {
            write_json_dataset(&file, "native_recovery", recovery)?;
        }
        let mut metadata = read_json_attr(&file, "react_desktop")?.unwrap_or(json!({}));
        merge(&mut metadata, &config::desktop_metadata(self));
        if let Some(obj) = metadata.as_object_mut() {
            if let Some(preset) = self.live_stream.project_preset() {
                obj.insert("live_stream_preset".into(), preset);
            } else {
                obj.remove("live_stream_preset");
            }
            match euxfel {
                Some(v) if v.is_object() => {
                    obj.insert("euxfel".into(), v.clone());
                }
                Some(Value::Null) => {
                    obj.remove("euxfel");
                }
                None => {
                    // When saving without an active EuXFEL host (e.g. Desktop Tauri or
                    // non-EuXFEL web server), reconcile any inherited `euxfel` metadata
                    // against the current configurations so deleted/reordered configs or
                    // replaced local images never retain stale EuXFEL bindings.
                    if let Some(existing) = obj.get("euxfel").cloned() {
                        match reconcile_inherited_euxfel(
                            &existing,
                            &configs,
                            &config_documents,
                            self.project.selected,
                        ) {
                            Some(reconciled) => {
                                obj.insert("euxfel".into(), reconciled);
                            }
                            None => {
                                obj.remove("euxfel");
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        write_text_attr(&file, "react_desktop", &metadata.to_string())?;
        series::save_active_extensions(self, &file)?;
        arrays.finish(&file)?;
        if compact {
            compact::prune_pools(&file, &document, &self.control)?;
        }
        file.flush().native()?;
        // Release HDF5 objects before copying/publishing files on Windows.
        drop(payloads);
        drop(cache);
        drop(groups);
        if compact {
            compact::write_fresh(&file, temp.path(), &self.control)?;
            file.close().native()?;
        } else {
            file.close().native()?;
            copy_file(working.path(), temp.path(), &self.control)?;
        }
        finish_project(temp, path, &self.control, MAX_PROJECT_BYTES)
    }
}

fn reconcile_inherited_euxfel(
    existing: &Value,
    configs: &[Option<Rc<Configuration>>],
    config_documents: &[Value],
    selected_config: usize,
) -> Option<Value> {
    const MAX_EUXFEL_BYTES: usize = 256 * 1024;
    let old_configs = existing.get("configs").and_then(Value::as_object)?;
    let mut new_configs = serde_json::Map::new();
    for (new_idx, (cfg_opt, doc)) in configs.iter().zip(config_documents.iter()).enumerate() {
        let Some(cfg) = cfg_opt.as_ref() else {
            continue;
        };
        let Some(old_idx) = cfg.source_index else {
            continue;
        };
        let Some(entry) = old_configs.get(&old_idx.to_string()) else {
            continue;
        };
        let expected_display = entry
            .pointer("/active/displayPath")
            .and_then(Value::as_str)
            .unwrap_or("");
        let saved_filename = doc
            .pointer("/img/filename")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !expected_display.is_empty() && expected_display == saved_filename {
            new_configs.insert(new_idx.to_string(), entry.clone());
        }
    }
    if new_configs.is_empty() {
        return None;
    }
    let mut out = existing.as_object()?.clone();
    out.insert("selectedConfig".into(), json!(selected_config));
    out.insert("configCount".into(), json!(config_documents.len()));
    out.insert("configs".into(), Value::Object(new_configs));
    let mut val = Value::Object(out);
    if val.to_string().len() <= MAX_EUXFEL_BYTES {
        return Some(val);
    }
    // If duplicating configurations pushed inherited metadata over 256 KiB,
    // compact optional UI lists before giving up (mirroring `recovery_snapshot`).
    if let Some(cfgs) = val.get_mut("configs").and_then(Value::as_object_mut) {
        for entry in cfgs.values_mut() {
            if let Some(meta) = entry.get_mut("meta").and_then(Value::as_object_mut) {
                meta.insert("siblingRuns".into(), json!([]));
            }
        }
    }
    if val.to_string().len() <= MAX_EUXFEL_BYTES {
        return Some(val);
    }
    if let Some(cfgs) = val.get_mut("configs").and_then(Value::as_object_mut) {
        for entry in cfgs.values_mut() {
            if let Some(meta) = entry.get_mut("meta").and_then(Value::as_object_mut) {
                meta.insert("pulsePickerChannels".into(), json!([]));
                meta.insert("sources".into(), json!([]));
            }
        }
    }
    if val.to_string().len() <= MAX_EUXFEL_BYTES {
        Some(val)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_save_closes_hdf5_handles_before_publishing_and_overwriting() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("Portable project ü.dio");
        let mut session = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        session.settings.bins = 128;
        session.settings.automatic_binning = false;
        session.save_native_project(&path).unwrap();
        session.open_native_project(&path).unwrap();
        session.settings.bins = 256;
        session.save_native_project(&path).unwrap();
        session.open_native_project(&path).unwrap();
        assert_eq!(session.settings.bins, 256);
        // A saved/opened project owns a snapshot, leaving the destination free
        // for rename and replacement even on Windows.
        std::fs::rename(&path, temporary.path().join("renamed.dio")).unwrap();
    }

    #[test]
    fn new_project_clears_scxrd_and_returns_null_scxrd_in_reply() {
        let mut session = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let reply = session
            .project_command("new_project", &json!({}))
            .unwrap()
            .expect("new_project should return a reply");
        assert_eq!(reply.result.get("scxrd"), Some(&Value::Null));
        assert!(session.scxrd_undo.is_empty());
        assert!(session.scxrd_redo.is_empty());
    }

    #[test]
    fn save_and_open_project_accept_defer_integration_flag_and_preserve_combination() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("mask_mode_save.dio");
        let mut session = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        session.settings.bins = 320;
        session.settings.automatic_binning = false;
        // Non-boolean defer_integration must be rejected centrally by invoke.
        let bad = session.invoke(&Request {
            id: 1,
            action: "save_project".into(),
            payload: json!({"path": path, "defer_integration": "yes"}),
            cached_buffers: vec![],
        });
        assert_eq!(bad.result["ok"], json!(false));

        // Seed an active combined pattern and ensure save_project with defer_integration: true
        // neither fails nor wipes the live combined pattern.
        session.combination.patterns = true;
        session.combination.pattern = Some(Arc::new(json!({"x": [1.0], "y": [2.0]})));
        let saved = session.invoke(&Request {
            id: 2,
            action: "save_project".into(),
            payload: json!({"path": path, "defer_integration": true}),
            cached_buffers: vec![],
        });
        assert_eq!(saved.result["ok"], json!(true));
        assert!(
            session.combination.pattern.is_some(),
            "save_project must not wipe live combined pattern"
        );

        session.settings.bins = 128;
        let opened = session.invoke(&Request {
            id: 3,
            action: "open_project".into(),
            payload: json!({"path": path, "defer_integration": true}),
            cached_buffers: vec![],
        });
        assert_eq!(opened.result["ok"], json!(true));
        assert_eq!(session.settings.bins, 320);
    }

    #[test]
    fn save_and_open_project_roundtrip_and_clear_euxfel_metadata() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("shared_euxfel.dio");
        let mut session = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let euxfel_snap = json!({
            "version": 1,
            "selectedConfig": 0,
            "configCount": 2,
            "configs": {
                "0": {
                    "active": {
                        "displayPath": "/gpfs/exfel/exp/HED/202601/p011658/raw/r0309",
                        "selectedSource": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                        "frame": 0,
                        "frames": 1
                    },
                    "meta": {
                        "proposal": 11658,
                        "run": 309,
                        "data": "raw",
                        "hasNextRun": false
                    }
                }
            }
        });

        // Reject invalid non-object euxfel payload.
        let invalid = session.invoke(&Request {
            id: 1,
            action: "save_project".into(),
            payload: json!({"path": path, "euxfel": "bad"}),
            cached_buffers: vec![],
        });
        assert_eq!(invalid.result["ok"], json!(false));

        // Save with EuXFEL metadata and verify open_project returns `projectEuxfel`.
        let saved = session.invoke(&Request {
            id: 2,
            action: "save_project".into(),
            payload: json!({"path": path, "euxfel": euxfel_snap}),
            cached_buffers: vec![],
        });
        assert_eq!(saved.result["ok"], json!(true));

        let mut other_user = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        // Default open_project (e.g. Desktop Tauri) omits internal projectEuxfel.
        let opened_desktop = other_user.invoke(&Request {
            id: 3,
            action: "open_project".into(),
            payload: json!({"path": path}),
            cached_buffers: vec![],
        });
        assert_eq!(opened_desktop.result["ok"], json!(true));
        assert!(opened_desktop.result.get("projectEuxfel").is_none());

        // Web host opt-in (`include_euxfel: true`) receives `projectEuxfel`.
        let opened = other_user.invoke(&Request {
            id: 4,
            action: "open_project".into(),
            payload: json!({"path": path, "include_euxfel": true}),
            cached_buffers: vec![],
        });
        assert_eq!(opened.result["ok"], json!(true));
        assert_eq!(opened.result["projectEuxfel"], euxfel_snap);

        // Re-saving without `euxfel` when image filename no longer matches drops stale metadata.
        let resaved_path = temporary.path().join("resaved_desktop.dio");
        let resaved = other_user.invoke(&Request {
            id: 5,
            action: "save_project".into(),
            payload: json!({"path": resaved_path}),
            cached_buffers: vec![],
        });
        assert_eq!(resaved.result["ok"], json!(true));
        let mut check_resaved = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let opened_resaved = check_resaved.invoke(&Request {
            id: 6,
            action: "open_project".into(),
            payload: json!({"path": resaved_path, "include_euxfel": true}),
            cached_buffers: vec![],
        });
        assert_eq!(opened_resaved.result["ok"], json!(true));
        assert!(opened_resaved.result.get("projectEuxfel").is_none());

        // Payloads > 64 KiB (up to 256 KiB) round-trip cleanly through HDF5 VarLenUnicode;
        // payloads > 256 KiB are rejected.
        let large_snap = json!({
            "version": 1,
            "pad": "x".repeat(120 * 1024),
        });
        let large_path = temporary.path().join("large_euxfel.dio");
        let saved_large = session.invoke(&Request {
            id: 7,
            action: "save_project".into(),
            payload: json!({"path": large_path, "euxfel": large_snap}),
            cached_buffers: vec![],
        });
        assert_eq!(saved_large.result["ok"], json!(true));
        let opened_large = check_resaved.invoke(&Request {
            id: 8,
            action: "open_project".into(),
            payload: json!({"path": large_path, "include_euxfel": true}),
            cached_buffers: vec![],
        });
        assert_eq!(opened_large.result["ok"], json!(true));
        assert_eq!(opened_large.result["projectEuxfel"], large_snap);

        let too_large = session.invoke(&Request {
            id: 9,
            action: "save_project".into(),
            payload: json!({"path": large_path, "euxfel": {"pad": "x".repeat(260 * 1024)}}),
            cached_buffers: vec![],
        });
        assert_eq!(too_large.result["ok"], json!(false));

        // Re-saving with `euxfel: null` explicitly removes EuXFEL metadata.
        let cleared = check_resaved.invoke(&Request {
            id: 10,
            action: "save_project".into(),
            payload: json!({"path": large_path, "euxfel": Value::Null}),
            cached_buffers: vec![],
        });
        assert_eq!(cleared.result["ok"], json!(true));

        let mut reopened = Session::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let opened2 = reopened.invoke(&Request {
            id: 11,
            action: "open_project".into(),
            payload: json!({"path": large_path, "include_euxfel": true}),
            cached_buffers: vec![],
        });
        assert_eq!(opened2.result["ok"], json!(true));
        assert!(opened2.result.get("projectEuxfel").is_none());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn open_project_skips_redundant_cake_rings_and_inactive_work_and_materializes_on_switch() {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("combined_fast_open.dio");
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
        };
        load(&mut s, 100.0, "c0", 0.0);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 50.0, "c1", 0.015);
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let r_comb = s.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({
                "patterns": true,
                "cakes": false,
                "auto_match": true,
                "match_method": "integral",
                "match_reference": 0,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_comb.result["ok"], true, "{}", r_comb.result);
        let r_save = s.invoke(&Request {
            id: 4,
            action: "save_project".into(),
            payload: json!({ "path": dio }),
            cached_buffers: vec![],
        });
        assert_eq!(r_save.result["ok"], true, "{}", r_save.result);

        let mut reopened = Session::new(dir.path().to_path_buf());
        let r_open = reopened.invoke(&Request {
            id: 5,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_open.result["ok"], true, "{}", r_open.result);
        assert!(reopened.cake.is_none());
        assert!(reopened.combination.cake.is_none());
        assert!(reopened.combination.pattern.is_some());
        let c1 = &reopened.project.configurations[1].as_ref().unwrap().state;
        assert!(c1.image_raster.is_none());
        assert!(c1.processed_raster.is_none());
        assert!(c1.cake.is_none());

        let r_sel = reopened.invoke(&Request {
            id: 6,
            action: "configuration".into(),
            payload: json!({
                "operation": "select",
                "index": 1,
                "requested_products": { "cake": true, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_sel.result["ok"], true, "{}", r_sel.result);
        assert!(reopened.image_raster.is_some());
        assert!(reopened.cake.is_some());

        let r_off = reopened.invoke(&Request {
            id: 7,
            action: "combination_settings".into(),
            payload: json!({ "patterns": false }),
            cached_buffers: vec![],
        });
        assert_eq!(r_off.result["ok"], true, "{}", r_off.result);
        assert!(reopened.patterns.raw.is_some());
        assert!(!r_off.result["pattern"]["x"].as_array().unwrap().is_empty());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave10_open_project_clears_non_authoritative_qt_curve_on_inactive_config() {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("qt_stale_inactive.dio");
        let mut s = Session::new(dir.path().to_path_buf());
        let load = |sess: &mut Session, val: f32, name: &str| {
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
            sess.settings.unit = "q_A^-1".into();
            sess.settings.automatic_binning = false;
            sess.settings.bins = 32;
            sess.calculate(false).unwrap();
        };
        load(&mut s, 100.0, "qt0");
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 200.0, "qt1");
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(
            s.invoke(&Request {
                id: 3,
                action: "save_project".into(),
                payload: json!({ "path": dio }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );

        // Downgrade Config 1's native_desktop.version to simulate a Qt project with stale stored curve.
        {
            let f = hdf5::File::open_rw(&dio).unwrap();
            let mut doc = read_json_dataset(&f, "state").unwrap();
            doc["configurations"][1]["native_desktop"]["version"] = Value::Null;
            write_json_dataset(&f, "state", &doc).unwrap();
        }

        let mut reopened = Session::new(dir.path().to_path_buf());
        let r_open = reopened.invoke(&Request {
            id: 4,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_open.result["ok"], true, "{}", r_open.result);
        let c1 = &reopened.project.configurations[1].as_ref().unwrap().state;
        assert!(
            c1.patterns.raw.is_none(),
            "non-authoritative Qt stored curve on inactive config must be cleared"
        );
        // Switching to Config 1 must recalculate fresh data.
        let r_sel = reopened.invoke(&Request {
            id: 5,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 1 }),
            cached_buffers: vec![],
        });
        assert_eq!(r_sel.result["ok"], true, "{}", r_sel.result);
        assert!(reopened.patterns.raw.is_some());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn wave10_open_project_3config_with_uncalibrated_member_materializes_standalone_products() {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("three_cfg_uncal.dio");
        let mut s = Session::new(dir.path().to_path_buf());
        let load = |sess: &mut Session, val: f32, name: &str, calibrated: bool| {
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
            sess.settings.calibrated = calibrated;
            if calibrated {
                sess.settings.geometry.dist = 0.2;
                sess.settings.geometry.wavelength = 1.0e-10;
                sess.settings.geometry.pixel1 = 1e-3;
                sess.settings.geometry.pixel2 = 1e-3;
                sess.settings.geometry.poni1 = 8e-3;
                sess.settings.geometry.poni2 = 8e-3;
                sess.settings.unit = "q_A^-1".into();
                sess.settings.automatic_binning = false;
                sess.settings.bins = 32;
                sess.settings.cake_bins = 16;
                sess.calculate(false).unwrap();
            }
        };
        load(&mut s, 100.0, "u0", true);
        s.invoke(&Request {
            id: 1,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 80.0, "u1", true);
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "add" }),
            cached_buffers: vec![],
        });
        load(&mut s, 40.0, "u2", true);
        s.invoke(&Request {
            id: 3,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let r_comb = s.invoke(&Request {
            id: 4,
            action: "combination_settings".into(),
            payload: json!({ "patterns": true, "cakes": true }),
            cached_buffers: vec![],
        });
        assert_eq!(r_comb.result["ok"], true, "{}", r_comb.result);
        assert_eq!(
            s.invoke(&Request {
                id: 5,
                action: "save_project".into(),
                payload: json!({ "path": dio }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );
        // Mark Config 2 uncalibrated in the saved archive and make Config 0 non-authoritative
        // so open_project must fall back to standalone calculation after assembly.
        {
            let f = hdf5::File::open_rw(&dio).unwrap();
            let mut doc = read_json_dataset(&f, "state").unwrap();
            doc["configurations"][2]["calibration"]["is_calibrated"] = json!(false);
            doc["configurations"][0]["native_desktop"]["version"] = Value::Null;
            write_json_dataset(&f, "state", &doc).unwrap();
        }

        let mut reopened = Session::new(dir.path().to_path_buf());
        let r_open = reopened.invoke(&Request {
            id: 6,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "requested_products": { "cake": true, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_open.result["ok"], true, "{}", r_open.result);
        assert!(reopened.combination.pattern.is_none());
        assert!(
            reopened.patterns.raw.is_some(),
            "active config must materialize standalone pattern when group has uncalibrated member"
        );
        assert!(
            reopened.cake.is_some(),
            "active config must materialize standalone cake when requested and group is not ready"
        );
        assert!(r_open.result["cake"].is_object());
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn open_project_defer_integration_shows_loaded_pattern_immediately_and_warms_combination_on_integrate()
     {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("defer_combined.dio");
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
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        let r_comb = s.invoke(&Request {
            id: 3,
            action: "combination_settings".into(),
            payload: json!({
                "patterns": true,
                "cakes": false,
                "auto_match": true,
                "match_method": "integral",
                "match_reference": 0,
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_comb.result["ok"], true, "{}", r_comb.result);
        assert_eq!(
            s.invoke(&Request {
                id: 4,
                action: "save_project".into(),
                payload: json!({ "path": dio }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );

        let mut sync_sess = Session::new(dir.path().to_path_buf());
        let r_sync = sync_sess.invoke(&Request {
            id: 5,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_sync.result["ok"], true, "{}", r_sync.result);
        let ref_pat = sync_sess
            .combination
            .pattern
            .clone()
            .expect("sync combined pattern");

        let mut fast_sess = Session::new(dir.path().to_path_buf());
        let r_fast = fast_sess.invoke(&Request {
            id: 6,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "defer_integration": true,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_fast.result["ok"], true, "{}", r_fast.result);
        assert!(
            !r_fast.result["pattern"]["x"].as_array().unwrap().is_empty(),
            "saved pattern must be returned immediately on deferred open_project"
        );
        assert!(
            fast_sess.combination.pattern.is_none(),
            "deferred open_project must not compute combination synchronously"
        );
        assert_eq!(r_fast.result["state"]["integrationDirty"], true);
        let open_revision = r_fast.result["state"]["revision"].as_u64().unwrap();

        let r_warm = fast_sess.invoke(&Request {
            id: 7,
            action: "integrate".into(),
            payload: json!({
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_warm.result["ok"], true, "{}", r_warm.result);
        assert_eq!(r_warm.result["state"]["integrationDirty"], false);
        assert_eq!(
            r_warm.result["state"]["revision"].as_u64().unwrap(),
            open_revision,
            "automatic integrate warmup must not bump revision / dirty a clean project"
        );
        assert!(
            r_warm.result.get("image").is_none() && r_warm.result.get("rawImage").is_none(),
            "integrate warmup must not re-send full image buffers"
        );
        assert!(
            fast_sess.patterns.raw.is_some(),
            "integrate warmup must preserve authoritative stored pattern when warming combination"
        );
        let warmed_pat = fast_sess
            .combination
            .pattern
            .clone()
            .expect("warmed combined pattern");
        let rx = ref_pat["x"].as_array().unwrap();
        let wx = warmed_pat["x"].as_array().unwrap();
        let ry = ref_pat["y"].as_array().unwrap();
        let wy = warmed_pat["y"].as_array().unwrap();
        assert_eq!(rx.len(), wx.len());
        assert_eq!(ry.len(), wy.len());
        for (a, b) in rx.iter().zip(wx.iter()) {
            assert!((a.as_f64().unwrap() - b.as_f64().unwrap()).abs() < 1e-10);
        }
        for (a, b) in ry.iter().zip(wy.iter()) {
            assert!((a.as_f64().unwrap() - b.as_f64().unwrap()).abs() < 1e-10);
        }
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn open_project_defer_integration_preserves_imported_pattern_on_integrate() {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("defer_imported.dio");
        let imported_xy = dir.path().join("imported_ref.xy");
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
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(
            s.invoke(&Request {
                id: 3,
                action: "combination_settings".into(),
                payload: json!({
                    "patterns": true,
                    "cakes": false,
                    "auto_match": true,
                    "match_method": "integral",
                    "match_reference": 0,
                }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );
        let imported_curve = crate::pattern::Curve {
            x: std::sync::Arc::new(vec![0.1, 0.2, 0.3]),
            y: std::sync::Arc::new(vec![11.0, 22.0, 33.0]),
            sigma: None,
            spread: None,
        };
        let imported_path = imported_xy.to_string_lossy().into_owned();
        s.patterns.ingest(
            imported_curve,
            "q_A^-1",
            "imported_ref",
            Some(imported_path.clone()),
            true,
        );
        assert_eq!(
            s.invoke(&Request {
                id: 4,
                action: "save_project".into(),
                payload: json!({ "path": dio }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );

        let mut fast_sess = Session::new(dir.path().to_path_buf());
        let r_fast = fast_sess.invoke(&Request {
            id: 5,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "defer_integration": true,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_fast.result["ok"], true, "{}", r_fast.result);
        assert!(fast_sess.patterns.imported);
        assert_eq!(
            fast_sess.patterns.path.as_deref(),
            Some(imported_path.as_str())
        );
        assert_eq!(r_fast.result["state"]["integrationDirty"], true);

        let r_warm = fast_sess.invoke(&Request {
            id: 6,
            action: "integrate".into(),
            payload: json!({
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_warm.result["ok"], true, "{}", r_warm.result);
        assert!(
            fast_sess.patterns.imported,
            "integrate warmup must preserve imported pattern flag"
        );
        assert_eq!(
            fast_sess.patterns.path.as_deref(),
            Some(imported_path.as_str()),
            "integrate warmup must preserve imported pattern path"
        );
        let raw = fast_sess
            .patterns
            .raw
            .as_ref()
            .expect("imported curve preserved");
        assert_eq!(raw.x.as_ref(), &vec![0.1, 0.2, 0.3]);
        assert_eq!(raw.y.as_ref(), &vec![11.0, 22.0, 33.0]);
        assert!(
            fast_sess.combination.pattern.is_some(),
            "combination pattern should still be warmed"
        );
        assert_eq!(r_warm.result["state"]["integrationDirty"], false);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn open_project_defer_integration_auto_match_only_and_early_display_products() {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("defer_cakes_match.dio");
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
        s.invoke(&Request {
            id: 2,
            action: "configuration".into(),
            payload: json!({ "operation": "select", "index": 0 }),
            cached_buffers: vec![],
        });
        assert_eq!(
            s.invoke(&Request {
                id: 3,
                action: "combination_settings".into(),
                payload: json!({
                    "patterns": false,
                    "cakes": true,
                    "auto_match": true,
                    "match_method": "integral",
                    "match_reference": 0,
                }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );
        assert_eq!(
            s.invoke(&Request {
                id: 4,
                action: "save_project".into(),
                payload: json!({ "path": dio }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );

        let mut fast_sess = Session::new(dir.path().to_path_buf());
        let r_fast = fast_sess.invoke(&Request {
            id: 5,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "defer_integration": true,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_fast.result["ok"], true, "{}", r_fast.result);
        assert!(
            fast_sess.patterns.raw.is_some(),
            "saved standalone pattern must be restored"
        );
        assert!(
            fast_sess.combination.last_match.is_none(),
            "deferred open_project must defer auto_match"
        );
        assert_eq!(
            r_fast.result["state"]["integrationDirty"], true,
            "pending auto_match must keep integrationDirty true even with patterns=false"
        );

        let r_cake = fast_sess.invoke(&Request {
            id: 6,
            action: "display_products".into(),
            payload: json!({ "cake": true, "rings": false }),
            cached_buffers: vec![],
        });
        assert_eq!(r_cake.result["ok"], true, "{}", r_cake.result);
        assert!(
            fast_sess.combination.last_match.is_some(),
            "display_products cake request must run pending auto_match before building combined cake"
        );
        assert!(r_cake.result["cake"].is_object());
        assert_eq!(r_cake.result["state"]["integrationDirty"], false);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn open_project_skip_raw_image_and_lazy_correction_previews() {
        let dir = tempfile::tempdir().unwrap();
        let dio = dir.path().join("skip_raw_lazy_corr.dio");
        let mut s = Session::new(dir.path().to_path_buf());
        let mut img = crate::image::Image::from_in_memory(
            dir.path().join("d0.tif"),
            [16, 16],
            vec![100.0; 256],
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
        s.settings.geometry.poni1 = 8e-3;
        s.settings.geometry.poni2 = 8e-3;
        s.settings.unit = "q_A^-1".into();
        s.settings.automatic_binning = false;
        s.settings.bins = 32;
        assert_eq!(
            s.invoke(&Request {
                id: 1,
                action: "integration_correction".into(),
                payload: json!({ "kind": "oiadac", "enabled": true }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );
        assert_eq!(
            s.invoke(&Request {
                id: 2,
                action: "save_project".into(),
                payload: json!({ "path": dio }),
                cached_buffers: vec![],
            })
            .result["ok"],
            true
        );

        let mut fast = Session::new(dir.path().to_path_buf());
        let r_open = fast.invoke(&Request {
            id: 3,
            action: "open_project".into(),
            payload: json!({
                "path": dio,
                "defer_integration": true,
                "skip_raw_image": true,
                "requested_products": { "cake": false, "rings": false },
            }),
            cached_buffers: vec![],
        });
        assert_eq!(r_open.result["ok"], true, "{}", r_open.result);
        assert!(r_open.result["image"].is_object());
        assert!(
            r_open.result["rawImage"].is_null(),
            "skip_raw_image must omit rawImage when processed image is distinct"
        );
        assert!(
            fast.image_raster.is_none(),
            "skip_raw_image must skip eager image_raster construction"
        );

        // Calling state without skip_raw_image materializes rawImage on demand.
        let r_state = fast.invoke(&Request {
            id: 4,
            action: "state".into(),
            payload: json!({ "requested_products": { "cake": false, "rings": false } }),
            cached_buffers: vec![],
        });
        assert_eq!(r_state.result["ok"], true, "{}", r_state.result);
        assert!(r_state.result["rawImage"].is_object());
        assert!(fast.image_raster.is_some());

        // Calling integration_correction_preload triggers lazy preview generation.
        let start = std::time::Instant::now();
        let mut ready = false;
        while start.elapsed() < std::time::Duration::from_secs(5) {
            let r_pre = fast.invoke(&Request {
                id: 5,
                action: "integration_correction_preload".into(),
                payload: json!({}),
                cached_buffers: vec![],
            });
            assert_eq!(r_pre.result["ok"], true, "{}", r_pre.result);
            if r_pre.result["correctionPreviewPending"] != true {
                ready = r_pre.result["preparedCorrections"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            ready,
            "lazy preload must prepare enabled correction preview"
        );
    }
}
