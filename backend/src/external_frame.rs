//! External frame loading and per-configuration integration cache.
use super::*;
const EXTERNAL_FRAME_CACHE_MAX: usize = 8;
const EXTERNAL_FRAME_CACHE_MAX_BYTES: usize = 512 * 1024 * 1024;
const MAX_INMEM_EXTERNAL_BYTES: u64 = 256 * 1024 * 1024;
pub(super) struct ExternalFrameCacheEntry {
    config_id: u64,
    file_hash: [u8; 32],
    settings: Settings,
    mask: Arc<Vec<u8>>,
    plugins_details: Value,
    processing_details: Value,
    processing_factor_bits: u64,
    processing_planes: [Option<Arc<Vec<f64>>>; 4],
    processing_cache: Option<crate::processing::Cached>,
    image: Image,
    image_raster: Option<Raster>,
    processed_values: Option<Arc<Vec<f64>>>,
    processed_raster: Option<Raster>,
    effective_mask: Arc<Vec<u8>>,
    mask_raster: Option<Raster>,
    pub(super) raw_curve: Option<Arc<crate::pattern::Curve>>,
    pub(super) cake: Option<Raster>,
    cake_values: Option<Arc<Vec<f64>>>,
    #[cfg(feature = "dioptrin")]
    sigma: Option<Vec<f64>>,
    elapsed_ms: Option<f64>,
}
impl ExternalFrameCacheEntry {
    fn approx_bytes(&self) -> usize {
        self.image.values.len() * std::mem::size_of::<f64>()
            + self
                .image_raster
                .as_ref()
                .map_or(0, |r| r.buffer.bytes.len())
            + self
                .processed_values
                .as_ref()
                .map_or(0, |v| v.len() * std::mem::size_of::<f64>())
            + self
                .processing_cache
                .as_ref()
                .map_or(0, |c| c.variance.len() * std::mem::size_of::<f64>())
            + self
                .processed_raster
                .as_ref()
                .map_or(0, |r| r.buffer.bytes.len())
            + self.cake.as_ref().map_or(0, |r| r.buffer.bytes.len())
            + self
                .cake_values
                .as_ref()
                .map_or(0, |v| v.len() * std::mem::size_of::<f64>())
    }
}
pub(super) enum ExternalFileBytes {
    Owned(Vec<u8>),
    #[cfg(target_os = "linux")]
    Mapped {
        ptr: *mut libc::c_void,
        len: usize,
    },
}
impl std::ops::Deref for ExternalFileBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Owned(vec) => vec.as_slice(),
            #[cfg(target_os = "linux")]
            Self::Mapped { ptr, len } => {
                // SAFETY: `Mapped` is only constructed from a successful read-only
                // `mmap` of length `len > 0` that stays valid until `Drop::drop`.
                unsafe { std::slice::from_raw_parts((*ptr).cast::<u8>(), *len) }
            }
        }
    }
}
impl Drop for ExternalFileBytes {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Self::Mapped { ptr, len } = *self {
            // SAFETY: `ptr` and `len` originate from a matching `libc::mmap` call
            // and are unmapped exactly once when `ExternalFileBytes` is dropped.
            unsafe {
                let _ = libc::munmap(ptr, len);
            }
        }
    }
}
pub(super) fn load_external_file_bytes(
    path: &Path,
    is_npy_ext: bool,
    max_bytes: u64,
) -> Option<ExternalFileBytes> {
    #[cfg(target_os = "linux")]
    if is_npy_ext
        && path
            .to_str()
            .is_some_and(|s| s.starts_with("/dev/shm/dioptas-euxfel-"))
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        if let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            && let Ok(meta) = file.metadata()
            && meta.is_file()
        {
            let len = meta.len();
            // Require strictly read-only, owner-owned, write-once tmpfs files
            // (worker publishes /dev/shm frames via O_CREAT|O_EXCL + fchmod(0o400)
            // and never recycles or mutates inodes).
            // SAFETY: `geteuid` takes no pointers and always succeeds.
            let owner_ok = meta.uid() == unsafe { libc::geteuid() };
            let readonly_ok = (meta.mode() & 0o222) == 0;
            if len > 0 && len <= max_bytes && owner_ok && readonly_ok {
                let fd = file.as_raw_fd();
                let mut stfs: libc::statfs = unsafe { std::mem::zeroed() };
                // SAFETY: `fd` is owned and open for the duration of `fstatfs`, and
                // `stfs` is a valid zero-initialized `libc::statfs` output struct.
                let is_tmpfs = unsafe { libc::fstatfs(fd, &mut stfs) == 0 }
                    && stfs.f_type as libc::c_long == libc::TMPFS_MAGIC as libc::c_long;
                if is_tmpfs {
                    // SAFETY: `fd` is a non-symlink regular file on tmpfs, owned by the
                    // current user, read-only (mode & 0o222 == 0), write-once (never
                    // mutated or recycled by the worker), with length `0 < len <= max_bytes`.
                    // `MAP_PRIVATE | PROT_READ` is unmapped exactly once in `Drop::drop`.
                    let ptr = unsafe {
                        libc::mmap(
                            std::ptr::null_mut(),
                            len as usize,
                            libc::PROT_READ,
                            libc::MAP_PRIVATE,
                            fd,
                            0,
                        )
                    };
                    if ptr != libc::MAP_FAILED {
                        return Some(ExternalFileBytes::Mapped {
                            ptr,
                            len: len as usize,
                        });
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = is_npy_ext;
    let file_len = std::fs::metadata(path).ok().map(|m| m.len());
    if file_len.is_some_and(|len| len <= max_bytes) {
        std::fs::read(path).ok().map(ExternalFileBytes::Owned)
    } else {
        None
    }
}
pub(super) fn hash_bytes_blake3(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    if bytes.len() >= 1_000_000 {
        crate::worker_pool::install(|| {
            hasher.update_rayon(bytes);
        });
    } else {
        hasher.update(bytes);
    }
    *hasher.finalize().as_bytes()
}
pub(super) fn hash_file_blake3(path: &Path) -> Option<[u8; 32]> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(*hasher.finalize().as_bytes())
}
fn optional_arc_ptr_eq<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

impl Session {
    #[cfg(feature = "dioptrin")]
    pub(super) fn retained_array_bytes(&self) -> Value {
        // Count shared allocations once across the active image, companion
        // configurations and cached frames. History and series have separate budgets.
        let mut pixels = std::collections::HashSet::new();
        let mut buffers = std::collections::HashSet::new();
        let mut detector = 0;
        let mut raster = 0;
        let mut count = |image: Option<&Image>,
                         processed: Option<&Arc<Vec<f64>>>,
                         rasters: [Option<&Raster>; 4]| {
            for v in image
                .into_iter()
                .flat_map(|i| [&i.source_values, &i.values])
                .chain(processed)
            {
                if pixels.insert(Arc::as_ptr(v)) {
                    detector += v.capacity() * size_of::<f64>();
                }
            }
            for r in rasters.into_iter().flatten() {
                if buffers.insert(Arc::as_ptr(&r.buffer.bytes)) {
                    raster += r.buffer.bytes.capacity();
                }
            }
        };
        count(
            self.image.as_ref(),
            self.processed_values.as_ref(),
            [
                self.image_raster.as_ref(),
                self.processed_raster.as_ref(),
                self.mask_raster.as_ref(),
                self.cake.as_ref(),
            ],
        );
        for cfg in self.project.configurations.iter().flatten() {
            let c = &cfg.state;
            count(
                c.image.as_ref(),
                c.processed_values.as_ref(),
                [
                    c.image_raster.as_ref(),
                    c.processed_raster.as_ref(),
                    c.mask_raster.as_ref(),
                    c.cake.as_ref(),
                ],
            );
        }
        for e in &self.external_frame_cache {
            count(
                Some(&e.image),
                e.processed_values.as_ref(),
                [
                    e.image_raster.as_ref(),
                    e.processed_raster.as_ref(),
                    e.mask_raster.as_ref(),
                    e.cake.as_ref(),
                ],
            );
        }
        count(
            None,
            None,
            [self.combination.cake.as_ref(), None, None, None],
        );
        for e in &self.external_frame_cache {
            if let Some(c) = &e.processing_cache
                && pixels.insert(Arc::as_ptr(&c.variance))
            {
                detector += c.variance.capacity() * size_of::<f64>();
            }
        }
        json!({"detector":detector,"raster":raster,"planArrays":self.engine.plan_array_bytes()+self.combination_plans.plan_array_bytes()})
    }

    pub(super) fn store_external_frame_cache(&mut self, fh: [u8; 32]) {
        if let Some(img) = self.image.clone() {
            let new_entry = ExternalFrameCacheEntry {
                config_id: self.project.active_id,
                file_hash: fh,
                settings: self.settings.clone(),
                mask: self.mask.clone(),
                plugins_details: self.plugins.details(),
                processing_details: self.processing.details(),
                processing_factor_bits: self.processing.factor.to_bits(),
                processing_planes: self.processing.cache_planes(),
                processing_cache: self.processing.clone_cache(),
                image: img,
                image_raster: self.image_raster.clone(),
                processed_values: self.processed_values.clone(),
                processed_raster: self.processed_raster.clone(),
                effective_mask: self.effective_mask.clone(),
                mask_raster: self.mask_raster.clone(),
                raw_curve: self.patterns.raw.clone(),
                cake: self.cake.clone(),
                cake_values: self.cake_values.clone(),
                #[cfg(feature = "dioptrin")]
                sigma: self.sigma.clone(),
                elapsed_ms: self.elapsed_ms,
            };
            self.push_external_frame_cache_entry(new_entry);
        }
    }
    fn push_external_frame_cache_entry(&mut self, entry: ExternalFrameCacheEntry) {
        self.external_frame_cache.push_back(entry);
        while self.external_frame_cache.len() > EXTERNAL_FRAME_CACHE_MAX
            || (self.external_frame_cache.len() > 2
                && self
                    .external_frame_cache
                    .iter()
                    .map(ExternalFrameCacheEntry::approx_bytes)
                    .sum::<usize>()
                    > EXTERNAL_FRAME_CACHE_MAX_BYTES)
        {
            self.external_frame_cache.pop_front();
        }
    }
    pub(super) fn open_external_frame(
        &mut self,
        args: &Value,
        defer: bool,
    ) -> Result<Reply, String> {
        check_keys(
            args,
            &[
                "data_path",
                "display_path",
                "frame",
                "frames",
                "sources",
                "selected_source",
                "file_info",
                "auto_dark",
                "run_frame",
                "dark_reference",
                "defer_integration",
                "configuration_index",
                "silent",
                "skip_raw_image",
            ],
        )?;
        let data_path = args["data_path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("open_external_frame requires data_path.")?;
        let display_path = args["display_path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(data_path);
        let frame = args["frame"].as_u64().unwrap_or(0) as usize;
        let frames = args["frames"].as_u64().unwrap_or(1).max(1) as usize;
        let selected_source = args["selected_source"].as_str().unwrap_or("");
        let auto_dark = args
            .get("auto_dark")
            .map(|v| boolean(v, "Auto dark"))
            .transpose()?
            .unwrap_or(false);
        let silent = args
            .get("silent")
            .map(|v| boolean(v, "Silent"))
            .transpose()?
            .unwrap_or(false);
        let skip_raw_image = args
            .get("skip_raw_image")
            .map(|v| boolean(v, "Skip raw image"))
            .transpose()?
            .unwrap_or(false);
        let target_config = args
            .get("configuration_index")
            .map(|v| {
                integer(
                    v,
                    "Configuration",
                    0,
                    self.project.configurations.len().saturating_sub(1),
                )
            })
            .transpose()?;
        if let Some(label) = args.get("dark_reference") {
            let label = label
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Missing dark reference label.")?;
            let image = self
                .image
                .as_ref()
                .ok_or("Select an Auto dark run first.")?;
            if selected_source.is_empty()
                || target_config != Some(self.project.selected)
                || !image.manages_dark()
                || image.options["external"] != true
                || image.options["dataset"] != selected_source
                || image.path != Path::new(display_path)
                || image.frame != frame
            {
                return Err("The displayed run frame changed. Select the frame again.".into());
            }
            let dark = Image::open(Path::new(data_path), &json!({}))?;
            if dark.source_shape != image.source_shape {
                return Err("Auto dark dimensions differ from the detector.".into());
            }
            self.processing.restore_background(
                label.into(),
                dark.source_shape,
                Arc::unwrap_or_clone(dark.source_values),
                true,
            );
            let meta = &image.options["run_frame"];
            self.processing.run_dark = Some(crate::processing::RunDark {
                source: selected_source.to_owned(),
                proposal: meta["proposal"].as_u64(),
                run: meta["run"].as_u64(),
                frames: meta["darkFrames"].as_u64(),
                basis: meta["darkBasis"].as_str().map(str::to_owned),
                pulse_mode: meta["pulseMode"].as_str().map(str::to_owned),
            });
            self.processing.scale = 1.;
            self.processing.offset = 0.;
            // Use this refreshed reference on raw Live frames, even if an
            // older Live dark was previously selected for this detector.
            if self
                .live_stream
                .config_dark_for(self.project.selected)
                .is_some()
            {
                self.live_stream
                    .set_config_dark_enabled(self.project.selected, false)?;
            }
            self.revision += 1;
            return Ok(self.snapshot(false));
        }
        let sources: Vec<crate::hdf5_sources::Source> = args
            .get("sources")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("Invalid external sources: {e}"))?
            .unwrap_or_default();
        let options = json!({
            "dataset": selected_source, "external": true,
            "detector_dark": auto_dark, "run_frame": args["run_frame"],
        });
        let original_selected = self.project.selected;
        let switched = target_config.is_some_and(|idx| idx != original_selected);
        if let Some(idx) = target_config
            && idx != original_selected
        {
            self.select_configuration_for_replace(idx)?;
        }
        let load_res = (|| -> Result<(), String> {
            self.control.check()?;
            let can_lookup_cache = !self.settings.auto_save && !self.settings.geometry.auto_assign;
            let path_ref = Path::new(data_path);
            let is_npy_ext = path_ref
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("npy"));
            let file_bytes = if can_lookup_cache || is_npy_ext {
                load_external_file_bytes(path_ref, is_npy_ext, MAX_INMEM_EXTERNAL_BYTES)
            } else {
                None
            };
            let file_hash = if can_lookup_cache {
                match file_bytes.as_deref() {
                    Some(bytes) => Some(hash_bytes_blake3(bytes)),
                    None => hash_file_blake3(path_ref),
                }
            } else {
                None
            };
            if let Some(fh) = file_hash {
                let plugins_details = self.plugins.details();
                let processing_details = self.processing.details();
                let processing_factor_bits = self.processing.factor.to_bits();
                let processing_planes = self.processing.cache_planes();
                if let Some(pos) = self.external_frame_cache.iter().position(|e| {
                    e.config_id == self.project.active_id
                        && e.file_hash == fh
                        && e.image.options == options
                        && e.settings == self.settings
                        && Arc::ptr_eq(&e.mask, &self.mask)
                        && e.plugins_details == plugins_details
                        && e.processing_details == processing_details
                        && e.processing_factor_bits == processing_factor_bits
                        && e.processing_planes
                            .iter()
                            .zip(processing_planes.iter())
                            .all(|(a, b)| optional_arc_ptr_eq(a, b))
                        && self
                            .image
                            .as_ref()
                            .is_some_and(|old| old.source_shape == e.image.source_shape)
                }) {
                    let mut entry = self.external_frame_cache.remove(pos).unwrap();
                    self.last_external_file_hash = None;
                    let mut image = entry.image.clone();
                    image.path = PathBuf::from(display_path);
                    image.frame = frame.min(frames - 1);
                    image.frames = frames;
                    image.sources = sources;
                    image.automatic_source = false;
                    image.source_discovery_error = None;
                    image.options = options;
                    if let Some(info) = args["file_info"].as_str() {
                        image.file_info = Arc::new(info.to_owned());
                    }
                    if self.live_stream.owns_config(self.project.selected) {
                        self.live_stream.hold_config(self.project.selected, false);
                    }
                    if !self.files.auto_process {
                        self.files.image_directory = image
                            .path
                            .parent()
                            .unwrap_or(Path::new("."))
                            .to_string_lossy()
                            .into_owned();
                    }
                    self.integration_history = Default::default();
                    #[cfg(feature = "dioptrin")]
                    {
                        self.prepared = None;
                    }
                    self.image_generation += 1;
                    self.scientific_generation += 1;
                    self.processing
                        .restore_cache(entry.processing_cache.clone(), self.image_generation);
                    self.retain_inspection(image.shape);
                    self.calibration.picks.clear();
                    self.calibration.rms = None;
                    self.calibration_history = History::default();
                    self.processed_values = entry.processed_values.clone();
                    self.processed_raster = entry.processed_raster.clone();
                    self.image_raster = entry.image_raster.clone();
                    self.effective_mask = entry.effective_mask.clone();
                    self.mask_raster = entry.mask_raster.clone();
                    self.cake = entry.cake.clone();
                    self.cake_values = entry.cake_values.clone();
                    #[cfg(feature = "dioptrin")]
                    {
                        self.sigma = entry.sigma.clone();
                    }
                    self.elapsed_ms = entry.elapsed_ms;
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
                    self.image = Some(image);
                    if !silent {
                        self.ensure_visible_rasters(skip_raw_image);
                        if entry.processed_raster.is_none() && self.processed_raster.is_some() {
                            entry.processed_raster = self.processed_raster.clone();
                        }
                        if entry.image_raster.is_none() && self.image_raster.is_some() {
                            entry.image_raster = self.image_raster.clone();
                        }
                    }
                    if let Some(raw_curve) = entry.raw_curve.as_ref() {
                        self.patterns.ingest(
                            raw_curve.as_ref().clone(),
                            &self.settings.unit,
                            &pattern_name,
                            None,
                            false,
                        );
                        self.extend_phase_reflections_for_range();
                        self.rebuild_pattern()?;
                    } else {
                        self.patterns
                            .set_identity(&self.settings.unit, &pattern_name, None, false);
                        self.pattern = None;
                    }
                    // Evaluate product requirements against the newly installed image state
                    // so readiness transitions never return missing standalone products.
                    let need_cake_now = !silent
                        && self.control.cake_requested()
                        && !self.combination_cakes_active();
                    let need_standalone_now = !defer
                        && (!self.combination_patterns_active()
                            || self.settings.auto_save
                            || self.files.auto_process
                            || self.patterns.background.enabled);
                    if self.settings.calibrated
                        && ((need_standalone_now && self.patterns.raw.is_none())
                            || (need_cake_now && self.cake.is_none()))
                    {
                        if need_standalone_now && self.patterns.raw.is_none() {
                            self.calculate_products_inner(defer, !silent, silent)?;
                            entry.raw_curve = self.patterns.raw.clone();
                            #[cfg(feature = "dioptrin")]
                            {
                                entry.sigma = self.sigma.clone();
                            }
                            entry.elapsed_ms = self.elapsed_ms;
                        }
                        if need_cake_now && self.cake.is_none() {
                            self.ensure_cake()?;
                        }
                        entry.cake = self.cake.clone();
                        entry.cake_values = self.cake_values.clone();
                    }
                    self.push_external_frame_cache_entry(entry);
                    return Ok(());
                }
            }
            let mut candidate = {
                let parsed = file_bytes
                    .as_deref()
                    .and_then(|b| Image::from_npy_bytes(b, PathBuf::from(display_path)));
                drop(file_bytes);
                match parsed {
                    Some(res) => res?,
                    None => {
                        let mut c = Image::prepare(Path::new(data_path), &json!({}))?;
                        c.read(0)?;
                        c
                    }
                }
            };
            let coordinates_changed = self
                .image
                .as_ref()
                .is_some_and(|old| old.source_shape != candidate.source_shape);
            if coordinates_changed {
                self.reset_image_coordinates(candidate.source_shape);
            }
            self.assign_image_detector(&candidate)?;
            let oriented_shape =
                crate::transform::shape(candidate.source_shape, &self.settings.transformations);
            self.settings.geometry.sync_shape(oriented_shape)?;
            candidate.path = PathBuf::from(display_path);
            candidate.frame = frame.min(frames - 1);
            candidate.frames = frames;
            candidate.sources = sources;
            candidate.automatic_source = false;
            candidate.source_discovery_error = None;
            candidate.options = options;
            if let Some(info) = args["file_info"].as_str() {
                candidate.file_info = Arc::new(info.to_owned());
            }
            let lazy_raw = silent || (skip_raw_image && self.processing.active());
            self.publish_image_inner(candidate, lazy_raw)?;
            self.calculate_products_inner(defer, !silent, silent)?;
            if let Some(fh) = file_hash {
                if !defer {
                    self.store_external_frame_cache(fh);
                    self.last_external_file_hash = None;
                } else {
                    self.last_external_file_hash = Some((self.image_generation, fh));
                }
            } else {
                self.last_external_file_hash = None;
            }
            Ok(())
        })();
        if switched {
            let restore =
                self.select_configuration_with_options(original_selected, !silent, skip_raw_image);
            if load_res.is_ok() {
                restore?;
            }
        }
        load_res?;
        self.revision += 1;
        if silent {
            self.combination.last_match = None;
            self.combination.last_match_error = None;
            return Ok(Reply::metadata(json!({ "ok": true, "silent": true })));
        }
        Ok(self.snapshot_with_options(true, true, true, skip_raw_image))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_external_file_bytes_handles_shm_mmap_and_owned_fallback() {
        let payload = b"dioptas-external-frame-bytes-check-0123456789";
        let dir = tempfile::tempdir().unwrap();
        let disk_path = dir.path().join("frame_1.npy");
        std::fs::write(&disk_path, payload).unwrap();
        let loaded_disk = load_external_file_bytes(&disk_path, true, 1024).unwrap();
        assert!(matches!(loaded_disk, ExternalFileBytes::Owned(_)));
        assert_eq!(&*loaded_disk, payload);

        #[cfg(target_os = "linux")]
        if Path::new("/dev/shm").is_dir() {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::PermissionsExt;
            let shm_dir = tempfile::Builder::new()
                .prefix("dioptas-euxfel-test-")
                .tempdir_in("/dev/shm");
            if let Ok(shm_dir) = shm_dir {
                let rw_path = shm_dir.path().join("frame_rw.npy");
                std::fs::write(&rw_path, payload).unwrap();
                std::fs::set_permissions(&rw_path, std::fs::Permissions::from_mode(0o600)).unwrap();
                let loaded_rw = load_external_file_bytes(&rw_path, true, 1024).unwrap();
                assert!(matches!(loaded_rw, ExternalFileBytes::Owned(_)));
                assert_eq!(&*loaded_rw, payload);

                let ro_path = shm_dir.path().join("frame_ro.npy");
                std::fs::write(&ro_path, payload).unwrap();
                std::fs::set_permissions(&ro_path, std::fs::Permissions::from_mode(0o400)).unwrap();
                let f = std::fs::File::open(&ro_path).unwrap();
                let mut stfs: libc::statfs = unsafe { std::mem::zeroed() };
                let is_tmpfs = unsafe { libc::fstatfs(f.as_raw_fd(), &mut stfs) == 0 }
                    && stfs.f_type as libc::c_long == libc::TMPFS_MAGIC as libc::c_long;
                drop(f);
                let loaded_ro = load_external_file_bytes(&ro_path, true, 1024).unwrap();
                if is_tmpfs {
                    assert!(matches!(loaded_ro, ExternalFileBytes::Mapped { .. }));
                } else {
                    assert!(matches!(loaded_ro, ExternalFileBytes::Owned(_)));
                }
                assert_eq!(&*loaded_ro, payload);
                assert!(load_external_file_bytes(&ro_path, true, 8).is_none());
            }
        }
    }
}
