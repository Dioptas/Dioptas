//! Source samples remain typed and in stored row order. The numerical/display
//! view flips rows exactly once to the established Dioptas bottom-left convention.
//! Later rotations/flips permute that view without rewriting source samples.
use dioptrin_io::{
    PixelBuffer,
    wrapped::{FrameBuffer, Input, Reader},
};
use rayon::prelude::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(test)]
mod orientation_conversion_tests {
    use super::*;
    fn verify(pixels: PixelBuffer, shape: [usize; 2]) {
        let original = scalar_values(&pixels).unwrap();
        let expected: Vec<_> = original
            .chunks_exact(shape[1])
            .rev()
            .flatten()
            .map(|v| v.to_bits())
            .collect();
        let actual: Vec<_> = oriented_values(&pixels, shape)
            .unwrap()
            .iter()
            .map(|v| v.to_bits())
            .collect();
        assert_eq!(actual, expected);
    }
    #[test]
    fn direct_orientation_preserves_scalar_precision_and_special_values() {
        for pixels in [
            PixelBuffer::U8((0..9).collect()),
            PixelBuffer::I8((-4..5).collect()),
            PixelBuffer::U16(vec![0, 1, 2, 3, 4, 5, 6, 7, u16::MAX]),
            PixelBuffer::U32(vec![0, 1, 2, 3, 4, 5, 6, i32::MAX as u32, u32::MAX]),
            PixelBuffer::I16(vec![i16::MIN, -7, -1, 0, 1, 2, 3, 4, i16::MAX]),
            PixelBuffer::I32(vec![i32::MIN, -7, -1, 0, 1, 2, 3, 4, i32::MAX]),
            PixelBuffer::U64(vec![0, 1, 2, 3, 4, 5, 6, 7, 1 << 53]),
            PixelBuffer::I64(vec![-(1 << 53), -7, -1, 0, 1, 2, 3, 4, 1 << 53]),
            PixelBuffer::F64(vec![
                -0.,
                0.,
                1.,
                f64::NAN,
                f64::from_bits(0x7ff123456789abcd),
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::MAX,
                -1.25,
            ]),
            PixelBuffer::F32(vec![
                -0.,
                0.,
                1.,
                f32::NAN,
                f32::MAX,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -1.25,
                3.5,
            ]),
            PixelBuffer::F16(vec![
                0, 0x8000, 0x3c00, 0x7c00, 0xfc00, 0x7e01, 1, 0x7bff, 0xbc00,
            ]),
            PixelBuffer::Bool(vec![0, 1, 0, 1, 255, 0, 1, 0, 1]),
        ] {
            verify(pixels, [3, 3]);
        }
        for pixels in [
            PixelBuffer::U64(vec![(1 << 53) + 1]),
            PixelBuffer::I64(vec![-(1 << 53) - 1]),
        ] {
            assert_eq!(
                oriented_values(&pixels, [1, 1]).unwrap_err(),
                scalar_values(&pixels).unwrap_err()
            );
        }
    }
    #[test]
    fn parallel_orientation_handles_odd_heights_and_partial_row_ranges() {
        let shape = [1025, 1027];
        verify(
            PixelBuffer::U32(
                (0..shape[0] * shape[1])
                    .map(|i| (i as u32).wrapping_mul(997))
                    .collect(),
            ),
            shape,
        );
    }

    #[test]
    fn from_npy_bytes_matches_image_open_for_f32_and_u16() {
        let dir = tempfile::tempdir().unwrap();
        let write_npy = |path: &Path, descr: &str, h: usize, w: usize, payload: &[u8]| {
            let dict =
                format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': ({h}, {w}), }}");
            let pad = (16 - ((10 + dict.len() + 1) % 16)) % 16;
            let header_len = dict.len() + pad + 1;
            let mut out = Vec::with_capacity(10 + header_len + payload.len());
            out.extend_from_slice(b"\x93NUMPY\x01\x00");
            out.extend_from_slice(&(header_len as u16).to_le_bytes());
            out.extend_from_slice(dict.as_bytes());
            out.resize(out.len() + pad, b' ');
            out.push(b'\n');
            out.extend_from_slice(payload);
            std::fs::write(path, &out).unwrap();
            out
        };
        let f32_vals: Vec<f32> = vec![1.5, -2.25, 3.0, 4.75, 5.5, 6.0];
        let f32_bytes: Vec<u8> = f32_vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let p_f32 = dir.path().join("t.npy");
        let raw_f32 = write_npy(&p_f32, "<f4", 2, 3, &f32_bytes);
        let ref_f32 = Image::open(&p_f32, &serde_json::json!({})).unwrap();
        let got_f32 = Image::from_npy_bytes(&raw_f32, p_f32.clone())
            .unwrap()
            .unwrap();
        assert_eq!(got_f32.source_shape, ref_f32.source_shape);
        assert_eq!(
            got_f32
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            ref_f32
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );

        let u16_vals: Vec<u16> = vec![0, 1, 200, 65535, 12, 34];
        let u16_bytes: Vec<u8> = u16_vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let p_u16 = dir.path().join("u.npy");
        let raw_u16 = write_npy(&p_u16, "<u2", 2, 3, &u16_bytes);
        let ref_u16 = Image::open(&p_u16, &serde_json::json!({})).unwrap();
        let got_u16 = Image::from_npy_bytes(&raw_u16, p_u16.clone())
            .unwrap()
            .unwrap();
        assert_eq!(got_u16.source_shape, ref_u16.source_shape);
        assert_eq!(
            got_u16
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            ref_u16
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );

        // Unsupported bytes fall back cleanly (return None).
        assert!(Image::from_npy_bytes(b"NOT_NPY", p_u16).is_none());
    }
}

#[derive(Clone)]
pub struct Image {
    reader: Option<Arc<Mutex<Reader>>>,
    buffer: Arc<FrameBuffer>,
    combined_pixels: Option<Arc<PixelBuffer>>,
    pub path: PathBuf,
    pub frame: usize,
    pub frames: usize,
    pub shape: [usize; 2],
    pub source_shape: [usize; 2],
    pub source_values: Arc<Vec<f64>>,
    pub(crate) source_orientation: Vec<crate::transform::Transform>,
    pub(crate) transformations: Vec<crate::transform::Transform>,
    pub values: Arc<Vec<f64>>,
    pub source_dtype: String,
    pub(crate) derived: bool,
    pub(crate) source_variance: Option<Arc<Vec<f64>>>,
    pub ordinary_decodes: u64,
    pub combined: bool,
    pub parallel_pixels: bool,
    pub file_info: Arc<String>,
    pub options: Value,
    pub sources: Vec<crate::hdf5_sources::Source>,
    pub source_discovery_error: Option<String>,
    pub automatic_source: bool,
    file_identity: Option<FileIdentity>,
}
impl Image {
    /// The run reader or live receiver owns dark subtraction for these pixels.
    /// Keep this on the image so switching sources cannot leak correction state.
    pub(crate) fn manages_dark(&self) -> bool {
        self.options
            .get("detector_dark")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub(crate) fn background_source_label(&self) -> String {
        let raw = self.path.to_string_lossy();
        if raw.is_empty() {
            return "Current image".into();
        }
        if self.derived && self.source_variance.is_some() {
            let summary = self
                .file_info
                .lines()
                .next()
                .and_then(|line| line.split(';').next())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(summary) = summary {
                return format!("{raw} · {summary}");
            }
        }
        if self.frames > 1 && !raw.starts_with("zmq://") {
            format!("{raw} · frame {}", self.frame + 1)
        } else {
            raw.into_owned()
        }
    }

    pub(crate) fn orient(
        &mut self,
        ops: &[crate::transform::Transform],
        control: &crate::control::Control,
    ) -> Result<(), String> {
        self.values =
            crate::transform::apply(&self.source_values, self.source_shape, ops, control)?;
        self.shape = crate::transform::shape(self.source_shape, ops);
        self.transformations = ops.to_vec();
        Ok(())
    }
    pub(crate) fn input_variance(&self) -> Option<Arc<Vec<f64>>> {
        self.source_variance.as_ref().map(|v| {
            crate::transform::apply(
                v,
                self.source_shape,
                &self.transformations,
                &crate::control::Control::default(),
            )
            .expect("validated image transformations")
        })
    }
    pub fn set_derived(
        &mut self,
        values: Vec<f64>,
        variance: Vec<f64>,
        description: &str,
    ) -> Result<(), String> {
        if values.len() != self.shape[0] * self.shape[1] || values.iter().any(|v| !v.is_finite()) {
            return Err("Invalid combined detector samples.".into());
        }
        let values_len = values.len();
        let stored = values
            .chunks_exact(self.shape[1])
            .rev()
            .flatten()
            .copied()
            .collect();
        self.publish_combined(0, self.shape, PixelBuffer::F64(stored))?;
        if variance.len() != values_len || variance.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err("Invalid derived image variances.".into());
        }
        self.source_variance = Some(Arc::new(variance));
        self.derived = true;
        self.combined = false;
        self.frames = 1;
        self.file_info = Arc::new(format!("{description}\n{}", self.file_info));
        Ok(())
    }
    pub fn open(path: &Path, options: &Value) -> Result<Self, String> {
        let mut image = Self::prepare(path, options)?;
        image.read(image.frame)?;
        Ok(image)
    }

    /// Decode a C-contiguous 2D canonical little-endian / 1-byte `.npy` buffer
    /// directly in memory (avoiding a second disk read and full HDF5/reader setup).
    /// Returns `None` for non-`.npy` or unsupported/non-canonical headers so the
    /// caller falls back to `Image::prepare`.
    pub fn from_npy_bytes(bytes: &[u8], display_path: PathBuf) -> Option<Result<Self, String>> {
        const MAX_NPY_HEADER_LEN: usize = 64 * 1024;
        if bytes.len() < 10 || &bytes[..6] != b"\x93NUMPY" {
            return None;
        }
        let (header_start, header_len) = match (bytes[6], bytes[7]) {
            (1, 0) => (10usize, u16::from_le_bytes([bytes[8], bytes[9]]) as usize),
            (2, 0) | (3, 0) => {
                if bytes.len() < 12 {
                    return None;
                }
                (
                    12usize,
                    u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize,
                )
            }
            _ => return None,
        };
        if header_len == 0 || header_len > MAX_NPY_HEADER_LEN {
            return None;
        }
        let data_start = header_start.checked_add(header_len)?;
        if data_start > bytes.len() {
            return None;
        }
        let header = std::str::from_utf8(&bytes[header_start..data_start]).ok()?;
        let (descr, shape) = parse_canonical_npy_header(header)?;
        let count = shape[0].checked_mul(shape[1])?;
        if shape[0] == 0 || shape[1] == 0 || count > 64 * 1024 * 1024 {
            return None;
        }
        let raw = &bytes[data_start..];
        let (pixels, values, source_dtype) = match descr {
            "<f4" => {
                let (p, v) = decode_and_orient::<f32, 4>(
                    raw,
                    shape,
                    |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    |x| x as f64,
                )?;
                (PixelBuffer::F32(p), v, "F32".to_owned())
            }
            "<f8" => {
                let (p, v) = decode_and_orient::<f64, 8>(
                    raw,
                    shape,
                    |b| f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                    |x| x,
                )?;
                (PixelBuffer::F64(p), v, "F64".to_owned())
            }
            "<u2" => {
                let (p, v) = decode_and_orient::<u16, 2>(
                    raw,
                    shape,
                    |b| u16::from_le_bytes([b[0], b[1]]),
                    |x| x as f64,
                )?;
                (PixelBuffer::U16(p), v, "U16".to_owned())
            }
            "<i2" => {
                let (p, v) = decode_and_orient::<i16, 2>(
                    raw,
                    shape,
                    |b| i16::from_le_bytes([b[0], b[1]]),
                    |x| x as f64,
                )?;
                (PixelBuffer::I16(p), v, "I16".to_owned())
            }
            "<u4" => {
                let (p, v) = decode_and_orient::<u32, 4>(
                    raw,
                    shape,
                    |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    |x| x as f64,
                )?;
                (PixelBuffer::U32(p), v, "U32".to_owned())
            }
            "<i4" => {
                let (p, v) = decode_and_orient::<i32, 4>(
                    raw,
                    shape,
                    |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    |x| x as f64,
                )?;
                (PixelBuffer::I32(p), v, "I32".to_owned())
            }
            "|u1" => {
                let (p, v) = decode_and_orient::<u8, 1>(raw, shape, |b| b[0], |x| x as f64)?;
                (PixelBuffer::U8(p), v, "U8".to_owned())
            }
            "|i1" => {
                let (p, v) = decode_and_orient::<i8, 1>(raw, shape, |b| b[0] as i8, |x| x as f64)?;
                (PixelBuffer::I8(p), v, "I8".to_owned())
            }
            _ => return None,
        };
        let values = Arc::new(values);
        Some(Ok(Self {
            reader: None,
            buffer: Arc::new(FrameBuffer::default()),
            combined_pixels: Some(Arc::new(pixels)),
            path: display_path,
            frame: 0,
            frames: 1,
            shape,
            source_shape: shape,
            source_values: values.clone(),
            source_orientation: vec![],
            transformations: vec![],
            values,
            source_dtype,
            derived: false,
            source_variance: None,
            ordinary_decodes: 1,
            combined: false,
            parallel_pixels: false,
            file_info: Arc::new(String::new()),
            options: serde_json::json!({}),
            sources: Vec::new(),
            source_discovery_error: None,
            automatic_source: false,
            file_identity: None,
        }))
    }

    /// Construct an `Image` directly from an in-memory row-major `f32` detector plane
    /// (top-to-bottom stored order, flipped once to Dioptas's bottom-left convention)
    /// without touching disk or writing temporary `.npy` files.
    #[allow(clippy::too_many_arguments)]
    pub fn from_in_memory(
        display_path: PathBuf,
        shape: [usize; 2],
        pixels_f32: Vec<f32>,
        source_dtype: String,
        frame: usize,
        frames: usize,
        selected_source: &str,
        sources: Vec<crate::hdf5_sources::Source>,
        file_info: String,
    ) -> Result<Self, String> {
        let count = shape[0]
            .checked_mul(shape[1])
            .ok_or("Detector plane dimensions overflowed.")?;
        if shape[0] == 0 || shape[1] == 0 || count > 64 * 1024 * 1024 {
            return Err(
                "Detector plane exceeds the native session's 64-million-pixel bound.".into(),
            );
        }
        if pixels_f32.len() != count {
            return Err(format!(
                "Live detector plane has {} samples, expected {} ({}x{}).",
                pixels_f32.len(),
                count,
                shape[0],
                shape[1]
            ));
        }
        let pixels = PixelBuffer::F32(pixels_f32);
        let values = Arc::new(oriented_values(&pixels, shape)?);
        let frames = frames.max(1);
        Ok(Self {
            reader: None,
            buffer: Arc::new(FrameBuffer::default()),
            combined_pixels: Some(Arc::new(pixels)),
            path: display_path,
            frame: frame.min(frames - 1),
            frames,
            shape,
            source_shape: shape,
            source_values: values.clone(),
            source_orientation: vec![],
            transformations: vec![],
            values,
            source_dtype,
            derived: false,
            source_variance: None,
            ordinary_decodes: 1,
            combined: false,
            parallel_pixels: false,
            file_info: Arc::new(file_info),
            options: serde_json::json!({
                "dataset": selected_source,
                "external": true,
                "live_stream": true,
            }),
            sources,
            source_discovery_error: None,
            automatic_source: false,
            file_identity: None,
        })
    }
    /// Fast path for stepping or selecting another frame within an already-open
    /// multi-frame container (e.g. Eiger/HDF5) without re-running HDF5 link discovery.
    pub fn reuse_same_file(&self, path: &Path, args: &Value) -> Option<Result<Self, String>> {
        if self.reader.is_none() || self.derived || self.frames <= 1 {
            return None;
        }
        if self.options.get("external") == Some(&serde_json::json!(true)) {
            return None;
        }
        if args.get("reset_image_state") == Some(&serde_json::json!(true))
            || args.get("reset_calibration") == Some(&serde_json::json!(true))
            || args.get("source_frame").is_some()
        {
            return None;
        }
        let canonical = crate::path_compat::canonicalize_path(path).ok()?;
        if canonical != self.path {
            return None;
        }
        // Validate follow_external_links strictly (matching Image::prepare).
        let follow = match args.get("follow_external_links") {
            None => true,
            Some(v) => match v.as_bool() {
                Some(b) => b,
                None => return Some(Err("follow_external_links must be a boolean.".into())),
            },
        };
        let current_follow = self
            .options
            .get("follow_external_links")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if follow != current_follow {
            return None;
        }
        // Require exact equality for all reader-affecting options (including omission)
        // so switching back to automatic source or dropping bindings always re-prepares.
        // Generic HDF5 files opened without an explicit dataset store the auto-selected
        // first discovered source in `self.options["dataset"]` with `!self.automatic_source`;
        // treat an omitted `dataset` argument as matching that default source.
        let dataset_matches = match (args.get("dataset"), self.options.get("dataset")) {
            (None, Some(current)) if !self.automatic_source => self
                .sources
                .first()
                .is_some_and(|first| current.as_str() == Some(first.dataset.as_str())),
            (requested, current) => requested == current,
        };
        if !dataset_matches {
            return None;
        }
        for key in ["hdf5_bindings", "hdf5_printf", "cbf_dialect"] {
            if args.get(key) != self.options.get(key) {
                return None;
            }
        }
        // Verify root file identity on disk; if modified/replaced, reopen cleanly.
        let stored_identity = self.file_identity.as_ref()?;
        match FileIdentity::read(&canonical) {
            Ok(current) if &current == stored_identity => {}
            _ => return None,
        }
        // Verify HDF5 snapshot / external companion identities. If anything
        // changed on disk, fall back to Image::prepare so snapshot errors and
        // binding-request recovery dialogs follow the exact full-open path.
        if args.get("hdf5_snapshot").is_some()
            && crate::hdf5_loading::check_snapshot(&canonical, args).is_err()
        {
            return None;
        }
        if self.check_sources().is_err() {
            return None;
        }
        let frame = match args.get("frame") {
            None => 0,
            Some(v) => match v.as_u64().and_then(|n| usize::try_from(n).ok()) {
                Some(n) => n,
                None => return Some(Err("frame must be a nonnegative integer.".into())),
            },
        };
        // Fall back to Image::prepare for out-of-range frames so growing files can re-read count.
        if frame >= self.frames {
            return None;
        }
        // Verify frame dimensions match; multi-shape containers must go through Image::prepare
        // so image_change / reset_image_coordinates run.
        let shape = metadata_shape(self.reader.as_ref()?.lock().unwrap().metadata(frame));
        if shape != [0, 0] && shape != self.source_shape {
            return None;
        }
        let mut next_options = self.options.clone();
        next_options["frame"] = serde_json::json!(frame);
        Some(Ok(Self {
            reader: self.reader.clone(),
            buffer: Arc::new(FrameBuffer::default()),
            combined_pixels: None,
            path: self.path.clone(),
            frame,
            frames: self.frames,
            shape: self.source_shape,
            source_shape: self.source_shape,
            source_values: Arc::new(vec![]),
            source_orientation: self.source_orientation.clone(),
            transformations: vec![],
            values: Arc::new(vec![]),
            source_dtype: self.source_dtype.clone(),
            derived: false,
            source_variance: None,
            ordinary_decodes: 0,
            combined: false,
            parallel_pixels: false,
            file_info: self.file_info.clone(),
            options: next_options,
            sources: self.sources.clone(),
            source_discovery_error: self.source_discovery_error.clone(),
            automatic_source: self.automatic_source,
            file_identity: self.file_identity.clone(),
        }))
    }
    /// Discover authoritative metadata and freeze sources without decoding pixels.
    pub fn prepare(path: &Path, options: &Value) -> Result<Self, String> {
        let path = crate::path_compat::canonicalize_path(path).map_err(|e| e.to_string())?;
        crate::hdf5_loading::check_snapshot(&path, options)?;
        let mut settings = options.clone();
        settings["path"] = serde_json::json!(path);
        let options = &settings;
        let input = Input::open(&path, Default::default()).map_err(|e| e.to_string())?;
        let follow = match options.get("follow_external_links") {
            None => true,
            Some(v) => v
                .as_bool()
                .ok_or("follow_external_links must be a boolean.")?,
        };
        let hdf5_options = dioptrin_io::hdf5::typed::Options {
            external_links: if follow {
                dioptrin_io::hdf5::typed::ExternalLinks::FollowSnapshot
            } else {
                Default::default()
            },
            ..Default::default()
        };
        let physical_path = input.source_path().map_err(|e| e.to_string())?;
        let owned_transport: Vec<_> = input
            .transport_paths()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|p| *p != path)
            .flat_map(|p| {
                [
                    p.to_path_buf(),
                    crate::path_compat::canonicalize_path(p).unwrap_or_else(|_| p.into()),
                ]
            })
            .collect();
        let origin = input
            .provenance()
            .map_err(|e| e.to_string())?
            .origin_directory;
        let mut source_discovery_error = None;
        let mut sources = vec![];
        // Discovery failure must not break an otherwise supported automatic or
        // explicitly selected image. Report it alongside the selected source.
        let codec = if options.get("dataset").is_some() {
            // An explicit selection must work even with conflicting convention
            // metadata; it never falls back to a convention or another dataset.
            dioptrin_io::hdf5::discovery::discover_snapshot(
                physical_path,
                hdf5_options,
                origin.as_deref(),
            )
            .unwrap_or(dioptrin_io::discovery::Codec::Hdf5)
        } else if options.get("cbf_dialect").is_some() {
            dioptrin_io::discovery::Codec::Cbf
        } else if follow {
            match input.discover() {
                Ok(detection) => detection.require_unique().map_err(|e| e.to_string())?,
                Err(_) => dioptrin_io::hdf5::discovery::discover_snapshot(
                    physical_path,
                    hdf5_options,
                    origin.as_deref(),
                )
                .map_err(|e| e.to_string())?,
            }
        } else {
            input
                .discover()
                .map_err(|e| e.to_string())?
                .require_unique()
                .map_err(|e| e.to_string())?
        };
        let is_hdf5 = matches!(
            codec,
            dioptrin_io::discovery::Codec::Hdf5
                | dioptrin_io::discovery::Codec::Eiger
                | dioptrin_io::discovery::Codec::Lima
                | dioptrin_io::discovery::Codec::Lambda
        );
        if is_hdf5 {
            match crate::hdf5_sources::discover(physical_path, hdf5_options, options) {
                Ok(found) => sources = found,
                Err(error) => source_discovery_error = Some(error),
            }
        }
        let mut options = options.clone();
        // A newly decoded file cannot inherit a previous frame's dark state.
        if let Some(fields) = options.as_object_mut() {
            for key in [
                "detector_dark",
                "run_frame",
                "live_source",
                "live_dark_scale",
                "live_dark_label",
            ] {
                fields.remove(key);
            }
        }
        if codec == dioptrin_io::discovery::Codec::Hdf5 && options.get("dataset").is_none() {
            let first = sources.first().ok_or_else(|| {
                source_discovery_error.clone().unwrap_or_else(|| {
                    "No supported scalar image datasets in this HDF5 file.".into()
                })
            })?;
            options["dataset"] = serde_json::json!(first.dataset);
        }
        let automatic_source = matches!(
            codec,
            dioptrin_io::discovery::Codec::Eiger
                | dioptrin_io::discovery::Codec::Lima
                | dioptrin_io::discovery::Codec::Lambda
        );
        let reader = if is_hdf5 {
            use dioptrin_io::{discovery::Codec, hdf5::typed::Selection};
            let selection = if let Some(dataset) = options.get("dataset") {
                Selection::Dataset(dataset.as_str().ok_or("dataset must be a string.")?)
            } else {
                match codec {
                    Codec::Eiger => Selection::Eiger,
                    Codec::Lima => Selection::Lima,
                    Codec::Lambda => Selection::Lambda,
                    _ => return Err("Choose an HDF5 image dataset.".into()),
                }
            };
            crate::hdf5_loading::open(input, selection, hdf5_options, &options)?
        } else if let Some(dialect) = options.get("cbf_dialect") {
            let mode = match dialect.as_str() {
                Some("legacy32") => dioptrin_io::cbf::ByteOffsetMode::Legacy32,
                Some("extended64") => dioptrin_io::cbf::ByteOffsetMode::Extended64,
                _ => return Err("Choose legacy32 or extended64 CBF dialect.".into()),
            };
            input
                .read(
                    dioptrin_io::wrapped::Format::Cbf(mode),
                    Default::default(),
                    Default::default(),
                )
                .map_err(|e| e.to_string())?
        } else {
            input
                .read_discovered(Default::default(), Default::default())
                .map_err(|e| e.to_string())?
        };
        if is_hdf5 {
            options["follow_external_links"] = serde_json::json!(follow);
            let mut files = vec![];
            for b in reader.source_bindings().map_err(|e| e.to_string())? {
                for p in [b.requested, b.resolved] {
                    if !owned_transport.contains(&p) && !files.iter().any(|(path, _)| *path == p) {
                        files.push((p.clone(), FileIdentity::read(&p)?));
                    }
                }
            }
            options["hdf5_snapshot"] = crate::hdf5_loading::snapshot(&path, files);
        }
        let frames = reader.frames();
        if let Some(dataset) = options.get("dataset").and_then(Value::as_str)
            && !sources.iter().any(|s| s.dataset == dataset)
            && let Some(dioptrin_io::wrapped::Metadata::Hdf5(m)) = reader.metadata(0)
        {
            sources.push(crate::hdf5_sources::Source {
                dataset: dataset.into(),
                needs_bindings: false,
                frames: Some(frames),
                shape: Some(m.shape),
            });
        }
        let frame = match options.get("frame") {
            None => 0,
            Some(v) => usize::try_from(v.as_u64().ok_or("frame must be a nonnegative integer.")?)
                .map_err(|e| e.to_string())?,
        };
        let shape = metadata_shape(reader.metadata(frame));
        if frame >= frames {
            return Err("Frame is outside the detector series.".into());
        }
        if shape != [0, 0]
            && (shape.contains(&0)
                || shape[0]
                    .checked_mul(shape[1])
                    .is_none_or(|n| n > 64 * 1024 * 1024))
        {
            return Err(
                "Detector plane exceeds the native session's 64-million-pixel bound.".into(),
            );
        }
        let file_identity = FileIdentity::read(&path).ok();
        let source_orientation =
            crate::processing::read_tiff_orientation(&path).unwrap_or_default();
        let image = Self {
            reader: Some(Arc::new(Mutex::new(reader))),
            buffer: Arc::new(FrameBuffer::default()),
            combined_pixels: None,
            path,
            frame,
            frames,
            shape,
            source_shape: shape,
            source_values: Arc::new(vec![]),
            source_orientation,
            transformations: vec![],
            values: Arc::new(vec![]),
            source_dtype: String::new(),
            derived: false,
            source_variance: None,
            ordinary_decodes: 0,
            combined: false,
            parallel_pixels: false,
            file_info: Arc::new(String::new()),
            sources,
            source_discovery_error,
            automatic_source,
            file_identity,
            options: Value::Object(
                [
                    "dataset",
                    "follow_external_links",
                    "cbf_dialect",
                    "hdf5_bindings",
                    "hdf5_printf",
                    "hdf5_snapshot",
                ]
                .into_iter()
                .filter_map(|k| options.get(k).map(|v| (k.into(), v.clone())))
                .collect(),
            ),
        };
        Ok(image)
    }
    pub(crate) fn binding_request(path: &Path, options: &Value) -> Result<Option<Value>, String> {
        use dioptrin_io::{
            discovery::Codec,
            hdf5::typed::{self, Selection},
        };
        let path = crate::path_compat::canonicalize_path(path).map_err(|e| e.to_string())?;
        crate::hdf5_loading::check_snapshot(&path, options)?;
        let mut settings = options.clone();
        settings["path"] = serde_json::json!(path);
        let options = &settings;
        let input = Input::open(&path, Default::default()).map_err(|e| e.to_string())?;
        let physical = input.source_path().map_err(|e| e.to_string())?;
        let policy = typed::Options {
            external_links: if options["follow_external_links"].as_bool() == Some(false) {
                typed::ExternalLinks::Reject
            } else {
                typed::ExternalLinks::FollowSnapshot
            },
            ..Default::default()
        };
        if let Some(dataset) = options["dataset"].as_str() {
            return crate::hdf5_loading::request(
                physical,
                Selection::Dataset(dataset),
                policy,
                options,
            );
        }
        let origin = input
            .provenance()
            .map_err(|e| e.to_string())?
            .origin_directory;
        let codec = match input
            .discover()
            .map_err(|e| e.to_string())
            .and_then(|d| d.require_unique().map_err(|e| e.to_string()))
        {
            Ok(c) => c,
            Err(_) => {
                dioptrin_io::hdf5::discovery::discover_snapshot(physical, policy, origin.as_deref())
                    .map_err(|e| e.to_string())?
            }
        };
        let selection = match codec {
            Codec::Eiger => Selection::Eiger,
            Codec::Lima => Selection::Lima,
            Codec::Lambda => Selection::Lambda,
            Codec::Hdf5 => {
                for dataset in
                    dioptrin_io::hdf5::catalog::image_paths(physical, policy, origin.as_deref())
                        .map_err(|e| e.to_string())?
                {
                    if let Some(request) = crate::hdf5_loading::request(
                        physical,
                        Selection::Dataset(&dataset),
                        policy,
                        options,
                    )? {
                        let mut request = request;
                        request["options"]["dataset"] = serde_json::json!(dataset);
                        return Ok(Some(request));
                    }
                }
                return Ok(None);
            }
            _ => return Ok(None),
        };
        crate::hdf5_loading::request(physical, selection, policy, options)
    }
    pub fn from_cached(
        path: PathBuf,
        frame: usize,
        frames: usize,
        shape: [usize; 2],
        values: Vec<f64>,
        options: Value,
    ) -> Result<Self, String> {
        if shape.contains(&0)
            || shape[0]
                .checked_mul(shape[1])
                .is_none_or(|n| n > 64 * 1024 * 1024 || n != values.len())
            || frames == 0
            || frame >= frames
        {
            return Err("Invalid project detector cache dimensions or samples.".into());
        }
        let stored = values
            .chunks_exact(shape[1])
            .rev()
            .flatten()
            .copied()
            .collect();
        let source_values = Arc::new(values);
        let source_orientation =
            crate::processing::read_tiff_orientation(&path).unwrap_or_default();
        Ok(Self {
            reader: None,
            buffer: Arc::new(FrameBuffer::default()),
            combined_pixels: Some(Arc::new(PixelBuffer::F64(stored))),
            path,
            frame,
            frames,
            shape,
            source_shape: shape,
            source_values: source_values.clone(),
            source_orientation,
            transformations: vec![],
            values: source_values,
            source_dtype: "F64".into(),
            derived: true,
            source_variance: None,
            ordinary_decodes: 0,
            combined: false,
            parallel_pixels: false,
            file_info: Arc::new(
                "Restored project pixels; original source is not reread until navigation.".into(),
            ),
            sources: vec![],
            source_discovery_error: None,
            automatic_source: false,
            file_identity: None,
            options,
        })
    }
    pub fn frame_source_shape(&self, index: usize) -> Result<[usize; 2], String> {
        if let Some(reader) = &self.reader {
            let shape = metadata_shape(reader.lock().unwrap().metadata(index));
            return Ok(if shape == [0, 0] {
                self.source_shape
            } else {
                shape
            });
        }
        let mut options = self.options.clone();
        options["frame"] = serde_json::json!(index);
        Ok(Self::prepare(&self.path, &options)?.source_shape)
    }
    pub fn read(&mut self, index: usize) -> Result<(), String> {
        if self.reader.is_none() {
            let mut options = self.options.clone();
            options["frame"] = serde_json::json!(index);
            let mut candidate = Self::open(&self.path, &options)?;
            candidate.orient(&self.transformations, &crate::control::Control::default())?;
            *self = candidate;
            return Ok(());
        }
        // A failed read must leave the preceding published frame intact.
        let mut candidate = FrameBuffer::default();
        self.reader
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .read_frame_into(index, &mut candidate)
            .map_err(|e| e.to_string())?;
        let shape = candidate
            .shape()
            .ok_or("Only scalar 2D detector planes are supported.")?;
        if shape.contains(&0)
            || shape[0]
                .checked_mul(shape[1])
                .is_none_or(|n| n > 64 * 1024 * 1024)
        {
            return Err(
                "Detector plane exceeds the native session's 64-million-pixel bound.".into(),
            );
        }
        let pixels = candidate
            .pixels()
            .ok_or("The reader returned no original samples.")?;
        if pixels.len() != shape[0] * shape[1] || candidate.sample_shape() != Some(shape.to_vec()) {
            return Err("Color, component and complex arrays require an explicit scientific interpretation.".into());
        }
        let values = oriented_values(pixels, shape)?;
        self.source_dtype = format!("{:?}", pixels.pixel_type());
        self.derived = false;
        self.source_variance = None;
        self.ordinary_decodes += 1;
        self.combined = false;
        self.parallel_pixels = false;
        self.buffer = Arc::new(candidate);
        self.combined_pixels = None;
        self.source_values = Arc::new(values);
        self.source_shape = shape;
        let ops = self.transformations.clone();
        self.orient(&ops, &crate::control::Control::default())?;
        self.frame = index;
        self.file_info = Arc::new(self.metadata_text());
        Ok(())
    }
    pub fn original_pixels(&self) -> &PixelBuffer {
        self.combined_pixels
            .as_deref()
            .unwrap_or_else(|| self.buffer.pixels().expect("published frame has samples"))
    }
    pub fn check_sources(&self) -> Result<(), String> {
        if self.reader.is_none() {
            return Ok(());
        }
        self.reader
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .check_sources()
            .map_err(|e| e.to_string())
    }
    pub fn source_fingerprint(&self) -> Result<Vec<(PathBuf, FileIdentity)>, String> {
        if self.reader.is_none() {
            return Err("Open the original detector source before bulk processing.".into());
        }
        self.check_sources()?;
        if let Some(files) = crate::hdf5_loading::fingerprint(&self.path, &self.options)? {
            return Ok(files);
        }
        let bindings = self
            .reader
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .source_bindings()
            .map_err(|e| e.to_string())?;
        let mut paths = std::collections::BTreeSet::from([self.path.clone()]);
        for b in bindings {
            paths.insert(b.requested);
            paths.insert(b.resolved);
        }
        paths
            .into_iter()
            .map(|p| FileIdentity::read(&p).map(|identity| (p, identity)))
            .collect()
    }
    pub fn single_dataset_series(&self) -> bool {
        let Some(reader) = &self.reader else {
            return false;
        };
        let reader = reader.lock().unwrap();
        matches!(reader.metadata(0), Some(dioptrin_io::wrapped::Metadata::Hdf5(m))
            if m.first_frame == 0 && m.source_shape.first() == Some(&self.frames))
    }
    pub fn combined_source(&self, index: usize) -> Result<Option<CombinedSource>, String> {
        self.check_sources()?;
        if !self.transformations.is_empty() {
            return Ok(None);
        }
        let Some(source_reader) = &self.reader else {
            return Ok(None);
        };
        let reader = source_reader.lock().unwrap();
        let Some(dioptrin_io::wrapped::Metadata::Hdf5(m)) = reader.metadata(index) else {
            return Ok(None);
        };
        // Same narrow admission as Qt; RawReader repeats layout and codec checks.
        // A Bliss-style master whose virtual dataset is a stack of whole-frame
        // blocks, one per source file, is read from the file holding `index`.
        // dioptrin-io reports std-canonical paths (\\?\C:\... on Windows), while
        // Image paths are dunce-canonical (C:\...); compare them in one form.
        let (path, dataset, frame, master_frames) = match (&m.virtual_dataset, &m.external_raw) {
            (None, None) if dunce::simplified(&m.source_file) == self.path => {
                if !raw_layout(&m.filters, m.little_endian, m.pixel_type) {
                    return Ok(None);
                }
                let end = m
                    .first_frame
                    .saturating_add(m.source_shape.first().copied().unwrap_or(0))
                    .min(self.frames);
                (
                    self.path.clone(),
                    m.dataset.clone(),
                    index - m.first_frame,
                    m.first_frame..end,
                )
            }
            (Some(vds), None) => {
                let Some(mapping) =
                    whole_frame_mapping(vds, self.frames, m.shape, m.pixel_type, index)
                else {
                    return Ok(None);
                };
                let start = mapping.virtual_origin[0];
                (
                    dunce::simplified(&mapping.source_file).to_path_buf(),
                    mapping.resolved_dataset.clone(),
                    index - start + mapping.source_origin[0],
                    start..start + mapping.mapped_shape[0],
                )
            }
            _ => return Ok(None),
        };
        if m.source_shape.len() != 3 {
            return Ok(None);
        }
        Ok(Some(CombinedSource {
            identity: FileIdentity::read(&path)?,
            path,
            dataset,
            shape: m.shape,
            frame,
            master_frames,
            bindings: reader.source_bindings().map_err(|e| e.to_string())?,
        }))
    }
    pub fn publish_combined(
        &mut self,
        index: usize,
        shape: [usize; 2],
        pixels: PixelBuffer,
    ) -> Result<(), String> {
        let mut trace = crate::frame_trace::FrameTrace::new("source-publish", index as u64);
        self.check_sources()?;
        if shape.contains(&0)
            || shape[0]
                .checked_mul(shape[1])
                .is_none_or(|n| n > 64 * 1024 * 1024)
            || pixels.len() != shape[0] * shape[1]
        {
            return Err("Invalid combined detector dimensions.".into());
        }
        trace.mark("validate source");
        let values = oriented_values(&pixels, shape)?;
        trace.mark("typed to oriented f64");
        self.source_dtype = format!("{:?}", pixels.pixel_type());
        self.derived = false;
        self.source_variance = None;
        self.combined_pixels = Some(Arc::new(pixels));
        self.buffer = Arc::new(FrameBuffer::default());
        self.combined = true;
        self.parallel_pixels = false;
        self.source_values = Arc::new(values);
        self.source_shape = shape;
        let ops = self.transformations.clone();
        self.orient(&ops, &crate::control::Control::default())?;
        self.frame = index;
        self.file_info = Arc::new(self.metadata_text());
        trace.mark("publish metadata");
        Ok(())
    }
    /// Stored acquisition identity/pitch, without altering the original metadata.
    pub fn detector_hints(&self) -> (String, Option<[f64; 2]>) {
        use dioptrin_io::wrapped::Metadata as M;
        let mut description = String::new();
        let mut pixels = None;
        if let Some(reader) = &self.reader {
            let reader = reader.lock().unwrap();
            let header = match reader.metadata(self.frame) {
                Some(M::Cbf(m)) => m.pilatus.as_ref(),
                Some(M::DetectorTiff(m)) => match m.header {
                    dioptrin_io::detector_tiff::Header::Pilatus(h) => Some(h),
                    _ => None,
                },
                _ => None,
            };
            if let Some(h) = header {
                description = h.fields.get("Detector").cloned().unwrap_or_default();
                if let Some(value) = h.fields.get("Pixel_size") {
                    let numbers: Vec<f64> = value
                        .split(|c: char| c.is_whitespace() || c == 'x' || c == ',')
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    if numbers.len() == 2 && !value.contains("um") && !value.contains("µm") {
                        pixels = Some([numbers[1], numbers[0]]);
                    }
                }
            }
            if let Some(h) = reader.hdf5_reader() {
                for (k, v) in h.fields() {
                    if ["detector", "description", "model"].contains(&k.as_str()) {
                        description.push(' ');
                        description.push_str(v);
                    }
                }
            }
        }
        // Supplement HDF5 acquisition metadata from standard NeXus scalar fields.
        if matches!(
            self.path.extension().and_then(|e| e.to_str()),
            Some("h5" | "hdf5" | "nxs")
        ) && let Ok(file) = hdf5::File::open(&self.path)
        {
            for base in [
                "/entry/instrument/detector",
                "/entry/instrument/detector/detectorSpecific",
                "/entry_0000/instrument/eiger/detector_information",
            ] {
                for key in ["description", "detector_model", "model"] {
                    if let Some(dataset) = metadata_dataset(&file, &format!("{base}/{key}"))
                        && dataset.size() == 1
                    {
                        if let Ok(s) = dataset.read_scalar::<hdf5::types::VarLenUnicode>() {
                            description.push(' ');
                            description.push_str(s.as_str());
                        } else if let Ok(s) = dataset.read_scalar::<hdf5::types::VarLenAscii>() {
                            description.push(' ');
                            description.push_str(s.as_str());
                        }
                    }
                }
            }
            let number = |key: &str| {
                metadata_dataset(&file, &format!("/entry/instrument/detector/{key}"))
                    .filter(|d| d.size() == 1)?
                    .read_scalar::<f64>()
                    .ok()
            };
            if let (Some(y), Some(x)) = (number("y_pixel_size"), number("x_pixel_size")) {
                pixels = Some([y, x]);
            }
            if pixels.is_none() {
                let base = "/entry_0000/instrument/eiger/detector_information/pixel_size";
                if let (Some(y), Some(x)) = (
                    metadata_dataset(&file, &format!("{base}/ysize")),
                    metadata_dataset(&file, &format!("{base}/xsize")),
                ) && let (Ok(y), Ok(x)) = (y.read_scalar::<f64>(), x.read_scalar::<f64>())
                {
                    pixels = Some([y, x]);
                }
            }
        }
        // Acquisition headers include generation/readout labels that are not
        // separate physical geometries in the pyFAI catalogue. Normalize only
        // explicit tokens; e.g. Pilatus 300k must keep its model number.
        let mut identity = description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_uppercase();
        for (label, physical) in [
            ("PILATUS3 X ", "PILATUS "),
            ("PILATUS3 S ", "PILATUS "),
            ("PILATUS3 ", "PILATUS "),
            ("PILATUS2 X ", "PILATUS "),
            ("PILATUS2 ", "PILATUS "),
            ("EIGER2 XE ", "EIGER2 "),
            ("EIGER2 X ", "EIGER2 "),
            ("EIGER X ", "EIGER "),
        ] {
            identity = identity.replace(label, physical);
        }
        (identity, pixels)
    }
    fn metadata_text(&self) -> String {
        use dioptrin_io::wrapped::Metadata as M;
        let Some(source_reader) = &self.reader else {
            return self.file_info.as_ref().clone();
        };
        let reader = source_reader.lock().unwrap();
        let mut text = format!(
            "Source: {}\nFrame: {} / {}\nShape: {} × {}\nStored dtype: {}\n\n",
            self.path.display(),
            self.frame + 1,
            self.frames,
            self.shape[0],
            self.shape[1],
            self.source_dtype
        );
        let fields = match reader.metadata(self.frame) {
            Some(M::Hdf5(m)) => format!(
                "{m:#?}\nAttributes:\n{:#?}",
                reader.hdf5_reader().unwrap().fields()
            ),
            Some(M::DetectorTiff(m)) => format!("{:#?}\nAcquisition:\n{:#?}", m.image, m.header),
            Some(M::Native(m)) => format!("{m:#?}"),
            Some(M::Edf(m)) => format!("{m:#?}"),
            Some(M::Cbf(m)) => format!("{m:#?}"),
            Some(M::Tiff(m)) => format!("{m:#?}"),
            Some(M::Mar345(m)) => format!("{m:#?}"),
            Some(M::Esperanto(m)) => format!("{m:#?}"),
            Some(M::Fit2d(m)) => format!("{m:#?}"),
            Some(M::Kcd(m)) => format!("{m:#?}"),
            Some(M::Mpa(m)) => format!("{m:#?}"),
            Some(M::Ge(m)) => format!("{m:#?}"),
            Some(M::Pixi(m)) => format!("{m:#?}"),
            Some(M::Spe(m)) => format!("{m:#?}"),
            Some(M::Mrc(m)) => format!("{m:#?}"),
            Some(M::Dm3(m)) => format!("{m:#?}"),
            Some(M::Bruker(m)) => format!("{m:#?}"),
            Some(M::Oxford(m)) => format!("{m:#?}"),
            Some(M::Raxis(m)) => format!("{m:#?}"),
            Some(M::Xsd(m)) => format!("{m:#?}"),
            _ => String::new(),
        };
        text.push_str(&fields);
        if text.len() > 256 * 1024 {
            let mut end = 256 * 1024;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("\n[Display metadata truncated; source metadata retained in reader]");
        }
        text
    }
}

/// Bitshuffle/LZ4 chunks of native-endian 16- or 32-bit counts: the only
/// layout the parallel raw reader decodes.
fn raw_layout(
    filters: &[dioptrin_io::hdf5::Filter],
    little_endian: bool,
    pixel_type: dioptrin_io::PixelType,
) -> bool {
    little_endian == cfg!(target_endian = "little")
        && filters.len() == 1
        && filters[0].id == 32008
        && filters[0].parameters.get(4) == Some(&2)
        && matches!(
            pixel_type,
            dioptrin_io::PixelType::U16 | dioptrin_io::PixelType::U32
        )
}

/// The VDS mapping that carries master frame `index` when the master is a
/// plain stack of whole-frame blocks: each mapping copies a contiguous run of
/// full detector frames from one concrete source dataset, and together they
/// cover every master frame once, without gaps, overlaps, fill, nesting or a
/// change of pixel layout. Anything else stays on the general virtual reader.
fn whole_frame_mapping(
    vds: &dioptrin_io::hdf5::typed::VdsMetadata,
    frames: usize,
    shape: [usize; 2],
    pixel_type: dioptrin_io::PixelType,
    index: usize,
) -> Option<&dioptrin_io::hdf5::typed::VdsMapping> {
    use dioptrin_io::hdf5::typed::SelectionLayout;
    let unmapped = vds.unmapped_pixels_per_frame.unwrap_or(0) != 0
        || vds.unmapped_pixels_by_frame.iter().any(|&n| n != 0);
    if frames == 0
        || index >= frames
        || unmapped
        || !vds.nested_nodes.is_empty()
        || !vds.effective_fill_regions.is_empty()
        || vds.frozen_shape != [frames, shape[0], shape[1]]
        || vds.mappings.is_empty()
    {
        return None;
    }
    let mut blocks: Vec<_> = vds.mappings.iter().collect();
    blocks.sort_by_key(|m| m.virtual_origin[0]);
    let mut next = 0;
    for m in &blocks {
        let n = m.mapped_shape[0];
        let block = [n, shape[0], shape[1]];
        let whole = n > 0
            && m.nested_node.is_none()
            && m.selection_layout == SelectionLayout::ContiguousRectangle
            && m.virtual_origin == [next, 0, 0]
            && m.source_origin[1..] == [0, 0]
            && m.mapped_shape == block
            && m.virtual_bounding_shape == block
            && m.source_bounding_shape == block
            && m.selected_elements == block.iter().map(|&n| n as u64).product::<u64>()
            && m.source_shape.len() == 3
            && m.source_shape[1..] == block[1..]
            && m.source_origin[0]
                .checked_add(n)
                .is_some_and(|end| end <= m.source_shape[0])
            && m.source_pixel_type == pixel_type
            && raw_layout(&m.filters, m.source_little_endian, m.source_pixel_type);
        if !whole {
            return None;
        }
        next += n;
    }
    if next != frames {
        return None;
    }
    blocks
        .into_iter()
        .find(|m| (m.virtual_origin[0]..m.virtual_origin[0] + m.mapped_shape[0]).contains(&index))
}

#[derive(Clone, PartialEq)]
pub struct CombinedSource {
    pub path: PathBuf,
    pub dataset: String,
    pub shape: [usize; 2],
    /// Frame within `dataset`.
    pub frame: usize,
    /// Master frames carried by `dataset`; master frame `master_frames.start`
    /// is dataset frame `frame - (index - master_frames.start)`.
    pub master_frames: std::ops::Range<usize>,
    pub bindings: Vec<dioptrin_io::SourceBinding>,
    pub identity: FileIdentity,
}
impl CombinedSource {
    /// Both read one dataset of one unchanged file through the same master
    /// bindings: one raw reader serves both, whatever master frames each
    /// block carries.
    pub fn same_dataset(&self, other: &Self) -> bool {
        self.path == other.path
            && self.dataset == other.dataset
            && self.identity == other.identity
            && self.shape == other.shape
            && self.bindings == other.bindings
    }
    /// The same file on disk, rewritten since `planned` was read.
    pub fn changed_from(&self, planned: &Self) -> bool {
        self.path == planned.path && self.identity != planned.identity
    }
}
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileIdentity {
    length: u64,
    modified: std::time::SystemTime,
    #[serde(with = "exact_ids")]
    object: (u64, u64),
}
/// Windows file indexes carry a sequence number in their high bits and often
/// exceed 2^53, so identities that travel through the UI (HDF5 snapshots) are
/// written as decimal strings that JavaScript cannot round. Numbers written by
/// earlier versions still read.
mod exact_ids {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u64),
        Text(String),
    }
    impl Id {
        fn value<E: serde::de::Error>(self) -> Result<u64, E> {
            match self {
                Id::Number(n) => Ok(n),
                Id::Text(s) => s.parse().map_err(E::custom),
            }
        }
    }
    pub fn serialize<S: Serializer>(ids: &(u64, u64), serializer: S) -> Result<S::Ok, S::Error> {
        (ids.0.to_string(), ids.1.to_string()).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(u64, u64), D::Error> {
        let (a, b) = <(Id, Id)>::deserialize(deserializer)?;
        Ok((a.value()?, b.value()?))
    }
}
impl FileIdentity {
    #[cfg(unix)]
    pub(crate) fn inode(&self) -> u64 {
        self.object.1
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        #[cfg(not(windows))]
        let m = std::fs::metadata(path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let handle = std::fs::File::open(path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let m = handle.metadata().map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let object = {
            use std::os::unix::fs::MetadataExt;
            (m.dev(), m.ino())
        };
        #[cfg(windows)]
        let object = {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
            };
            let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
            // SAFETY: the owned file keeps its handle valid, and the output
            // pointer provides enough aligned storage for the Windows struct.
            if unsafe {
                GetFileInformationByHandle(handle.as_raw_handle(), information.as_mut_ptr())
            } == 0
            {
                let err = std::io::Error::last_os_error();
                if crate::path_compat::is_windows_unsupported_query_error(&err) {
                    (0, 0)
                } else {
                    return Err(err.to_string());
                }
            } else {
                // SAFETY: the successful call initialized the complete struct.
                let information = unsafe { information.assume_init() };
                (
                    u64::from(information.dwVolumeSerialNumber),
                    (u64::from(information.nFileIndexHigh) << 32)
                        | u64::from(information.nFileIndexLow),
                )
            }
        };
        #[cfg(not(any(unix, windows)))]
        let object = (0, 0);
        Ok(Self {
            length: m.len(),
            modified: m.modified().map_err(|e| e.to_string())?,
            object,
        })
    }
}

#[cfg(test)]
mod file_identity_tests {
    use super::*;

    #[test]
    fn identities_round_trip_through_javascript_numbers_exactly() {
        // A real Windows file index above 2^53 that JavaScript rounded to ...010.
        let identity = FileIdentity {
            length: 6144,
            modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            object: (685_779_879, 21_110_623_253_838_007),
        };
        let json = serde_json::to_value(&identity).unwrap();
        assert_eq!(
            json["object"],
            serde_json::json!(["685779879", "21110623253838007"])
        );
        // The UI parses and re-serializes the snapshot with JavaScript numbers.
        let through_ui: Value = serde_json::from_str(&json.to_string()).unwrap();
        assert_eq!(
            serde_json::from_value::<FileIdentity>(through_ui).unwrap(),
            identity
        );
        // Snapshots and projects written by earlier versions used numbers.
        let mut legacy = json.clone();
        legacy["object"] = serde_json::json!([685_779_879u64, 21_110_623_253_838_007u64]);
        assert_eq!(
            serde_json::from_value::<FileIdentity>(legacy).unwrap(),
            identity
        );
        let mut invalid = json;
        invalid["object"] = serde_json::json!(["685779879", "not a number"]);
        assert!(serde_json::from_value::<FileIdentity>(invalid).is_err());
    }

    #[test]
    fn replacing_a_file_with_matching_size_and_mtime_changes_its_identity() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.bin");
        let replacement = directory.path().join("replacement.bin");
        std::fs::write(&source, [1, 2, 3, 4]).unwrap();
        std::fs::write(&replacement, [5, 6, 7, 8]).unwrap();
        let original = FileIdentity::read(&source).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(original.modified))
            .unwrap();
        std::fs::rename(&source, directory.path().join("old.bin")).unwrap();
        std::fs::rename(&replacement, &source).unwrap();
        let changed = FileIdentity::read(&source).unwrap();
        assert_eq!(original.length, changed.length);
        assert_eq!(original.modified, changed.modified);
        assert_ne!(original.object, changed.object);
        assert_ne!(original, changed);
    }
}

/// Identification is optional: do not follow metadata aliases/external files
/// outside the authoritative image reader's frozen source graph.
fn metadata_dataset(file: &hdf5::File, path: &str) -> Option<hdf5::Dataset> {
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    let mut group = file.group("/").ok()?;
    for (index, part) in parts.iter().enumerate() {
        let kind = group
            .find_link(Default::default(), Default::default(), |name, info| {
                Ok((name == *part).then_some(info.link_type))
            })
            .ok()??;
        if kind != hdf5::LinkType::Hard {
            return None;
        }
        if index + 1 == parts.len() {
            return group.dataset(part).ok();
        }
        group = group.group(part).ok()?;
    }
    None
}

// Cast each source row directly into its final bottom-up position. Large planes
// use disjoint row ranges, avoiding the old separate full-plane swapping pass.
fn oriented_values(pixels: &PixelBuffer, shape: [usize; 2]) -> Result<Vec<f64>, String> {
    fn convert<T: Copy + Sync>(
        data: &[T],
        [h, w]: [usize; 2],
        cast: impl Fn(T) -> f64 + Sync,
    ) -> Vec<f64> {
        let mut out = vec![0.; data.len()];
        let write = |source: &[T], target: &mut [f64]| {
            for (row, target) in source.chunks_exact(w).rev().zip(target.chunks_exact_mut(w)) {
                for (&value, target) in row.iter().zip(target) {
                    *target = cast(value);
                }
            }
        };
        if data.len() >= 1_000_000 {
            let workers = crate::worker_pool::threads();
            let rows = h.div_ceil(workers);
            crate::worker_pool::install(|| {
                out.par_chunks_mut(rows * w)
                    .enumerate()
                    .for_each(|(part, target)| {
                        let end = h - part * rows;
                        let begin = end - target.len() / w;
                        write(&data[begin * w..end * w], target);
                    });
            });
        } else {
            write(data, &mut out);
        }
        out
    }
    macro_rules! cast {
        ($values:expr) => {
            convert($values, shape, |v| v as f64)
        };
    }
    Ok(match pixels {
        PixelBuffer::U8(v) => cast!(v),
        PixelBuffer::U16(v) => cast!(v),
        PixelBuffer::U32(v) => cast!(v),
        PixelBuffer::I8(v) => cast!(v),
        PixelBuffer::I16(v) => cast!(v),
        PixelBuffer::I32(v) => cast!(v),
        PixelBuffer::F32(v) => cast!(v),
        PixelBuffer::F64(v) => cast!(v),
        PixelBuffer::Bool(v) => convert(v, shape, |v| f64::from(v != 0)),
        PixelBuffer::F16(v) => convert(v, shape, |v| half::f16::from_bits(v).to_f64()),
        PixelBuffer::U64(v) => {
            if v.iter().any(|&v| v > 1_u64 << 53) {
                return Err(
                    "Integer counts above 2^53 require an exact-integer numerical engine.".into(),
                );
            }
            cast!(v)
        }
        PixelBuffer::I64(v) => {
            if v.iter().any(|&v| v.unsigned_abs() > 1_u64 << 53) {
                return Err(
                    "Integer counts outside ±2^53 require an exact-integer numerical engine."
                        .into(),
                );
            }
            cast!(v)
        }
        _ => {
            return Err(
                "Complex detector samples require an explicit scientific interpretation.".into(),
            );
        }
    })
}
pub fn scalar_values(pixels: &PixelBuffer) -> Result<Vec<f64>, String> {
    macro_rules! convert {
        ($v:expr) => {
            $v.iter().map(|&v| v as f64).collect()
        };
    }
    Ok(match pixels {
        PixelBuffer::U8(v) => convert!(v),
        PixelBuffer::U16(v) => convert!(v),
        PixelBuffer::U32(v) => convert!(v),
        PixelBuffer::I8(v) => convert!(v),
        PixelBuffer::I16(v) => convert!(v),
        PixelBuffer::I32(v) => convert!(v),
        PixelBuffer::F32(v) => convert!(v),
        PixelBuffer::F64(v) => v.clone(),
        PixelBuffer::Bool(v) => v.iter().map(|&v| f64::from(v != 0)).collect(),
        PixelBuffer::F16(v) => v
            .iter()
            .map(|&v| half::f16::from_bits(v).to_f64())
            .collect(),
        PixelBuffer::U64(v) => {
            if v.iter().any(|&v| v > 1_u64 << 53) {
                return Err(
                    "Integer counts above 2^53 require an exact-integer numerical engine.".into(),
                );
            }
            convert!(v)
        }
        PixelBuffer::I64(v) => {
            if v.iter().any(|&v| v.unsigned_abs() > 1_u64 << 53) {
                return Err(
                    "Integer counts outside ±2^53 require an exact-integer numerical engine."
                        .into(),
                );
            }
            convert!(v)
        }
        _ => {
            return Err(
                "Complex detector samples require an explicit scientific interpretation.".into(),
            );
        }
    })
}

fn metadata_shape(metadata: Option<dioptrin_io::wrapped::Metadata<'_>>) -> [usize; 2] {
    use dioptrin_io::wrapped::Metadata as M;
    match metadata {
        Some(M::Hdf5(m)) => m.shape,
        Some(M::Native(m)) => m.shape,
        Some(M::Edf(m)) => m.shape,
        Some(M::Cbf(m)) => m.shape,
        Some(M::Tiff(m)) => m.shape,
        Some(M::DetectorTiff(m)) => m.image.shape,
        Some(M::Mar345(m)) => m.shape,
        Some(M::Esperanto(m)) => m.shape,
        Some(M::Fit2d(m)) => m.shape,
        Some(M::Kcd(m)) => m.shape,
        Some(M::Mpa(m)) => m.shape,
        Some(M::Ge(m)) => m.shape,
        Some(M::Pixi(m)) => m.shape,
        Some(M::Spe(m)) => m.shape,
        Some(M::Mrc(m)) => m.shape,
        Some(M::Dm3(m)) => m.images[m.selected_image].shape,
        Some(M::Bruker(m)) => m.shape,
        Some(M::Oxford(m)) => m.shape,
        Some(M::Raxis(m)) => m.shape,
        Some(M::Xsd(m)) => m.shape,
        _ => [0, 0],
    }
}

/// Decode little-endian / 1-byte raw `.npy` rows directly into both the forward
/// `Vec<T>` pixel buffer and the vertically flipped `Vec<f64>` working plane in
/// a single L1-hot row pass (parallelized across row bands for >= 1M pixels).
fn decode_and_orient<T: Copy + Send + Sync, const N: usize>(
    raw: &[u8],
    [h, w]: [usize; 2],
    parse: impl Fn(&[u8]) -> T + Sync,
    to_f64: impl Fn(T) -> f64 + Sync,
) -> Option<(Vec<T>, Vec<f64>)> {
    use std::mem::MaybeUninit;
    let count = h.checked_mul(w)?;
    if raw.len() != count.checked_mul(N)? {
        return None;
    }
    let mut pixels: Vec<T> = Vec::with_capacity(count);
    let mut values: Vec<f64> = Vec::with_capacity(count);
    let row_bytes = w * N;
    let write_band =
        |src_band: &[u8], pix_band: &mut [MaybeUninit<T>], val_band: &mut [MaybeUninit<f64>]| {
            for ((src_row, pix_row), val_row) in src_band
                .chunks_exact(row_bytes)
                .zip(pix_band.chunks_exact_mut(w))
                .zip(val_band.chunks_exact_mut(w).rev())
            {
                for ((b, p), v) in src_row
                    .as_chunks::<N>()
                    .0
                    .iter()
                    .zip(pix_row.iter_mut())
                    .zip(val_row.iter_mut())
                {
                    let elem = parse(b.as_slice());
                    p.write(elem);
                    v.write(to_f64(elem));
                }
            }
        };
    {
        let pix_spare = &mut pixels.spare_capacity_mut()[..count];
        let val_spare = &mut values.spare_capacity_mut()[..count];
        if count >= 1_000_000 {
            let workers = crate::worker_pool::threads();
            let rows_per_band = h.div_ceil(workers);
            let band_elems = rows_per_band * w;
            let band_bytes = rows_per_band * row_bytes;
            crate::worker_pool::install(|| {
                raw.par_chunks(band_bytes)
                    .zip(pix_spare.par_chunks_mut(band_elems))
                    .zip(val_spare.par_rchunks_mut(band_elems))
                    .for_each(|((src_band, pix_band), val_band)| {
                        write_band(src_band, pix_band, val_band);
                    });
            });
        } else {
            write_band(raw, pix_spare, val_spare);
        }
    }
    // SAFETY: `raw.len() == h * w * N` and every chunk covers an exact number of
    // complete rows; `write_band` writes every element in both `pixels` and `values`.
    unsafe {
        pixels.set_len(count);
        values.set_len(count);
    }
    Some((pixels, values))
}

fn parse_canonical_npy_header(header: &str) -> Option<(&str, [usize; 2])> {
    fn parse_quoted(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        let quote = s.as_bytes().first().copied()?;
        if quote != b'\'' && quote != b'"' {
            return None;
        }
        let inner = &s[1..];
        let end = inner.find(quote as char)?;
        Some((&inner[..end], &inner[end + 1..]))
    }
    let mut rest = header.trim();
    rest = rest.strip_prefix('{')?.strip_suffix('}')?.trim();
    let mut descr: Option<&str> = None;
    let mut fortran_ok = false;
    let mut seen_fortran = false;
    let mut shape: Option<[usize; 2]> = None;

    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let (key, after_key) = parse_quoted(rest)?;
        rest = after_key.trim_start().strip_prefix(':')?.trim_start();
        match key {
            "descr" => {
                if descr.is_some() {
                    return None;
                }
                let (val, after_val) = parse_quoted(rest)?;
                descr = Some(val);
                rest = after_val;
            }
            "fortran_order" => {
                if seen_fortran {
                    return None;
                }
                seen_fortran = true;
                let after_val = rest.strip_prefix("False")?;
                // Ensure token boundary (no trailing ident chars like `Falsehood`).
                if after_val
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    return None;
                }
                fortran_ok = true;
                rest = after_val;
            }
            "shape" => {
                if shape.is_some() {
                    return None;
                }
                let after_open = rest.strip_prefix('(')?;
                let close = after_open.find(')')?;
                let tuple_body = after_open[..close].trim();
                let mut parts = tuple_body.split(',');
                let r_str = parts.next()?.trim();
                let c_str = parts.next()?.trim();
                if parts.next().is_some() {
                    return None;
                }
                if r_str.is_empty()
                    || c_str.is_empty()
                    || !r_str.bytes().all(|b| b.is_ascii_digit())
                    || !c_str.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let rows = r_str.parse::<usize>().ok()?;
                let cols = c_str.parse::<usize>().ok()?;
                if rows == 0 || cols == 0 {
                    return None;
                }
                shape = Some([rows, cols]);
                rest = &after_open[close + 1..];
            }
            _ => return None,
        }
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        rest = rest.strip_prefix(',')?;
    }

    if !fortran_ok {
        return None;
    }
    Some((descr?, shape?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reuse_same_file_matches_generic_hdf5_when_default_dataset_is_omitted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generic_stack.h5");
        {
            let file = hdf5::File::create(&path).unwrap();
            let data: Vec<f32> = (0..2)
                .flat_map(|f| {
                    (0..4).flat_map(move |r| (0..4).map(move |c| (f * 100 + r * 10 + c) as f32))
                })
                .collect();
            file.new_dataset::<f32>()
                .shape((2, 4, 4))
                .create("a_primary")
                .unwrap()
                .write_raw(&data)
                .unwrap();
            let alt: Vec<f32> = (0..2)
                .flat_map(|f| {
                    (0..4)
                        .flat_map(move |r| (0..4).map(move |c| (500 + f * 100 + r * 10 + c) as f32))
                })
                .collect();
            file.new_dataset::<f32>()
                .shape((2, 4, 4))
                .create("b_secondary")
                .unwrap()
                .write_raw(&alt)
                .unwrap();
        }
        let first = Image::open(&path, &json!({})).unwrap();
        assert!(!first.automatic_source);
        assert_eq!(first.frames, 2);
        assert_eq!(first.options["dataset"], json!("/a_primary"));

        // Omitting `dataset` on frame step reuses the already-open reader for the first source.
        let mut reused = first
            .reuse_same_file(&path, &json!({"frame": 1}))
            .expect("generic HDF5 default source should reuse reader")
            .unwrap();
        reused.read(reused.frame).unwrap();
        assert_eq!(reused.frame, 1);
        // Frame 1 is flipped vertically on read (row 3 -> 1*100 + 3*10 + 0 = 130).
        assert_eq!(reused.values[0], 130.0);

        // Explicitly opening the second dataset must NOT reuse when `dataset` is omitted.
        let second = Image::open(&path, &json!({"dataset": "/b_secondary"})).unwrap();
        assert!(
            second
                .reuse_same_file(&path, &json!({"frame": 1}))
                .is_none()
        );
        assert!(
            second
                .reuse_same_file(&path, &json!({"dataset": "/b_secondary", "frame": 1}))
                .is_some()
        );
    }

    fn build_npy_bytes(version: (u8, u8), header: &str, payload: &[u8]) -> Vec<u8> {
        let mut h = header.to_owned();
        let prefix = if version.0 == 1 { 10 } else { 12 };
        let pad = (64 - ((prefix + h.len() + 1) % 64)) % 64;
        h.extend(std::iter::repeat_n(' ', pad));
        h.push('\n');
        let mut out = Vec::with_capacity(prefix + h.len() + payload.len());
        out.extend_from_slice(b"\x93NUMPY");
        out.push(version.0);
        out.push(version.1);
        if version.0 == 1 {
            out.extend_from_slice(&(h.len() as u16).to_le_bytes());
        } else {
            out.extend_from_slice(&(h.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(h.as_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn from_npy_bytes_validates_versions_and_rejects_malformed_or_noncanonical_headers() {
        let payload_f32: Vec<u8> = [1.0f32, 2.0, 3.0, 4.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let canon = "{'descr': '<f4', 'fortran_order': False, 'shape': (2, 2), }";
        for ver in [(1, 0), (2, 0), (3, 0)] {
            let bytes = build_npy_bytes(ver, canon, &payload_f32);
            let img = Image::from_npy_bytes(&bytes, PathBuf::from("test.npy"))
                .expect("canonical header should parse")
                .expect("valid payload should decode");
            assert_eq!(img.shape, [2, 2]);
            assert_eq!(img.source_dtype, "F32");
            // Row-flipped on read: bottom row [3, 4] becomes first row.
            assert_eq!(img.values[0], 3.0);
            assert_eq!(img.values[3], 2.0);
        }

        // Canonical |i1 works.
        let payload_i8 = [0xFEu8, 0x01, 0x02, 0x7F];
        let b_i8 = build_npy_bytes(
            (1, 0),
            "{'descr': '|i1', 'fortran_order': False, 'shape': (2, 2)}",
            &payload_i8,
        );
        let img_i8 = Image::from_npy_bytes(&b_i8, PathBuf::from("i8.npy"))
            .unwrap()
            .unwrap();
        assert_eq!(img_i8.source_dtype, "I8");
        assert_eq!(img_i8.values[2], -2.0);

        // Non-canonical / malformed / unsupported headers must return None (fallback).
        for bad in [
            "{'descr': 'f4', 'fortran_order': False, 'shape': (2, 2)}",
            "{'descr': '>f4', 'fortran_order': False, 'shape': (2, 2)}",
            "{'descr': '<f4', 'fortran_order': True, 'shape': (2, 2)}",
            "{'descr': '<f4', 'fortran_order': Falsehood, 'shape': (2, 2)}",
            "{'descr': '<f4', 'descr': '<f4', 'fortran_order': False, 'shape': (2, 2)}",
            "{'descr': '<f4', 'fortran_order': False, 'shape': (2, 2), 'extra': 1}",
            "{'descr': '<f4', 'fortran_order': False, 'shape': (2,,2)}",
            "{'descr': '<f4', 'fortran_order': False, 'shape': (4,)}",
            "{'descr': '<f4', 'fortran_order': False, 'shape': (0, 2)}",
            "{'descr': '<f4', 'fortran_order': False}",
            "not a dict",
        ] {
            let bytes = build_npy_bytes((1, 0), bad, &payload_f32);
            assert!(
                Image::from_npy_bytes(&bytes, PathBuf::from("bad.npy")).is_none(),
                "expected fallback for header: {bad}"
            );
        }

        // Truncated payload must return None.
        let truncated = build_npy_bytes((1, 0), canon, &payload_f32[..12]);
        assert!(Image::from_npy_bytes(&truncated, PathBuf::from("trunc.npy")).is_none());

        // Oversized header_len (> 64 KiB) must return None.
        let mut huge_hdr = Vec::from(&b"\x93NUMPY\x02\x00"[..]);
        huge_hdr.extend_from_slice(&(70_000u32).to_le_bytes());
        huge_hdr.resize(70_012, b' ');
        assert!(Image::from_npy_bytes(&huge_hdr, PathBuf::from("huge.npy")).is_none());
    }

    #[test]
    fn wave4_parallel_from_npy_bytes_matches_image_open_odd_shape() {
        let dir = tempfile::tempdir().unwrap();
        let [h, w] = [1025usize, 1027usize]; // 1,052,675 pixels >= 1M parallel threshold
        let count = h * w;
        let payload_f32: Vec<u8> = (0..count)
            .flat_map(|i| (((i % 4096) as f32) * 0.25 - 10.0).to_le_bytes())
            .collect();
        let header_f32 =
            format!("{{'descr': '<f4', 'fortran_order': False, 'shape': ({h}, {w}), }}");
        let bytes_f32 = build_npy_bytes((1, 0), &header_f32, &payload_f32);
        let p_f32 = dir.path().join("big_f32.npy");
        std::fs::write(&p_f32, &bytes_f32).unwrap();
        let ref_img = Image::open(&p_f32, &json!({})).unwrap();
        let got_img = Image::from_npy_bytes(&bytes_f32, p_f32).unwrap().unwrap();
        assert_eq!(got_img.shape, [h, w]);
        assert_eq!(got_img.values.len(), ref_img.values.len());
        for idx in 0..count {
            assert_eq!(
                got_img.values[idx].to_bits(),
                ref_img.values[idx].to_bits(),
                "value mismatch at {idx}"
            );
        }
        match (got_img.original_pixels(), ref_img.original_pixels()) {
            (PixelBuffer::F32(g), PixelBuffer::F32(r)) => assert_eq!(g, r),
            _ => panic!("expected F32 pixel buffer"),
        }

        // Also check <u2 odd shape across the entire plane.
        let payload_u16: Vec<u8> = (0..count)
            .flat_map(|i| ((i % 65535) as u16).to_le_bytes())
            .collect();
        let header_u16 =
            format!("{{'descr': '<u2', 'fortran_order': False, 'shape': ({h}, {w}), }}");
        let bytes_u16 = build_npy_bytes((1, 0), &header_u16, &payload_u16);
        let p_u16 = dir.path().join("big_u16.npy");
        std::fs::write(&p_u16, &bytes_u16).unwrap();
        let ref_u16 = Image::open(&p_u16, &json!({})).unwrap();
        let got_u16 = Image::from_npy_bytes(&bytes_u16, p_u16).unwrap().unwrap();
        assert_eq!(
            got_u16
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            ref_u16
                .values
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
        match (got_u16.original_pixels(), ref_u16.original_pixels()) {
            (PixelBuffer::U16(g), PixelBuffer::U16(r)) => assert_eq!(g, r),
            _ => panic!("expected U16 pixel buffer"),
        }

        // Verify all 8 canonical dtypes on a single-row [1, 16] image plus signed -0.0.
        let s_shape = [1usize, 16usize];
        let s_hdr =
            |d: &str| format!("{{'descr': '{d}', 'fortran_order': False, 'shape': (1, 16)}}");
        let f32_signed_zero: Vec<u8> = (0..16)
            .flat_map(|i| (if i == 0 { -0.0f32 } else { i as f32 }).to_le_bytes())
            .collect();
        let f64_bytes: Vec<u8> = (0..16)
            .flat_map(|i| (if i == 0 { -0.0f64 } else { i as f64 * 0.5 }).to_le_bytes())
            .collect();
        for (descr, payload) in [
            ("<f4", f32_signed_zero),
            ("<f8", f64_bytes),
            ("<u2", (0u16..16).flat_map(u16::to_le_bytes).collect()),
            ("<i2", (-8i16..8).flat_map(i16::to_le_bytes).collect()),
            ("<u4", (0u32..16).flat_map(u32::to_le_bytes).collect()),
            ("<i4", (-8i32..8).flat_map(i32::to_le_bytes).collect()),
            ("|u1", (0u8..16).collect()),
            ("|i1", (-8i8..8).map(|v| v as u8).collect()),
        ] {
            let b = build_npy_bytes((1, 0), &s_hdr(descr), &payload);
            let p = dir
                .path()
                .join(format!("single_{}.npy", descr.replace(['<', '|'], "")));
            std::fs::write(&p, &b).unwrap();
            let r = Image::open(&p, &json!({})).unwrap();
            let g = Image::from_npy_bytes(&b, p).unwrap().unwrap();
            assert_eq!(g.shape, s_shape);
            assert_eq!(
                g.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                r.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "dtype mismatch for {descr}"
            );
        }
    }
}
