//! Full-precision Glassure bridge extraction on an ascending q (A^-1) radial grid.
use super::*;
#[cfg(feature = "dioptrin")]
use crate::pattern::convert_coordinate;
use crate::pattern::{Curve, Patterns, convert_axis};
use crate::protocol::Buffer;
#[cfg(feature = "dioptrin")]
use std::borrow::Cow;

const MAX_BATCH_GLASSURE_BYTES: usize = 64 * 1024 * 1024;
const CALIBRATION_REQUIRED_ERROR: &str =
    "Calibration with wavelength is required before sending patterns to Glassure.";

struct GlassureCurveData {
    q: Vec<f64>,
    intensity: Vec<f64>,
}

impl GlassureCurveData {
    fn validate(&self) -> Result<(), String> {
        validate_q_axis(&self.q)?;
        validate_intensities(&self.intensity, self.q.len())
    }

    fn to_json(&self) -> Value {
        json!({
            "q": self.q,
            "intensity": self.intensity,
        })
    }
}

struct GlassurePatternReply {
    sample: GlassureCurveData,
    unsubtracted: GlassureCurveData,
    background: Option<GlassureCurveData>,
    background_kind: &'static str,
    background_name: Option<String>,
    background_scale: Option<f64>,
    has_multiple_backgrounds: bool,
    name: String,
    source_path: Option<String>,
    frame_index: Option<usize>,
    wavelength_angstrom: Option<f64>,
}

impl GlassurePatternReply {
    fn into_reply(self) -> Result<Reply, String> {
        self.sample.validate()?;
        self.unsubtracted.validate()?;
        if let Some(bg) = &self.background {
            bg.validate()?;
        }
        Ok(Reply::metadata(json!({
            "ok": true,
            "sample": self.sample.to_json(),
            "unsubtractedSample": self.unsubtracted.to_json(),
            "background": self.background.map(|b| b.to_json()),
            "backgroundKind": self.background_kind,
            "backgroundName": self.background_name,
            "backgroundScale": self.background_scale,
            "hasMultipleBackgrounds": self.has_multiple_backgrounds,
            "name": self.name,
            "sourcePath": self.source_path,
            "frameIndex": self.frame_index,
            "wavelengthAngstrom": self.wavelength_angstrom,
        })))
    }
}

#[cfg(feature = "dioptrin")]
fn display_file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(feature = "dioptrin")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct EuxfelRunInfo {
    proposal: Option<u64>,
    run: u64,
    is_avg: bool,
}

#[cfg(feature = "dioptrin")]
fn parse_euxfel_run_info(path: &Path) -> Option<EuxfelRunInfo> {
    let raw = path.to_string_lossy();
    if raw.starts_with("/gpfs/exfel/") {
        let parts: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
        let last = *parts.last()?;
        let (run_part, is_avg) = match last.strip_suffix("_avg") {
            Some(stripped) => (stripped, true),
            None => (last, false),
        };
        let run_digits = run_part.strip_prefix('r')?;
        if run_digits.is_empty() || !run_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let run = run_digits.parse::<u64>().ok().filter(|&v| v > 0)?;
        let proposal = parts.iter().find_map(|seg| {
            let digits = seg.strip_prefix('p')?;
            if (4..=6).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
                digits.parse::<u64>().ok().filter(|&v| v > 0)
            } else {
                None
            }
        });
        return Some(EuxfelRunInfo {
            proposal,
            run,
            is_avg,
        });
    }

    // Fallback for EuXFEL display labels when run_dir was unavailable
    // (e.g. "p011658 / r0095 (raw)", "p011658 / r0095 (proc)_avg", "p011658 r0095").
    // Reject filesystem paths so local paths like "/data/p1234/r0095/img.tif" never match.
    if raw.starts_with('/') || raw.contains('\\') {
        return None;
    }
    let is_avg = raw.ends_with("_avg");
    let trimmed = raw.strip_suffix("_avg").unwrap_or(&raw);
    let mut tokens = trimmed
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|t| !t.is_empty());
    let first_token = tokens.next()?;
    let prop_digits = first_token.strip_prefix('p')?;
    if !(4..=6).contains(&prop_digits.len()) || !prop_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let proposal = prop_digits.parse::<u64>().ok().filter(|&v| v > 0)?;
    let run_token = tokens.next()?;
    let run_digits = run_token.strip_prefix('r')?;
    if run_digits.is_empty() || !run_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let run = run_digits.parse::<u64>().ok().filter(|&v| v > 0)?;
    Some(EuxfelRunInfo {
        proposal: Some(proposal),
        run,
        is_avg,
    })
}

#[cfg(feature = "dioptrin")]
fn combined_glassure_name(paths: &[&Path], frame_index: Option<usize>) -> String {
    if !paths.is_empty() {
        let infos: Option<Vec<EuxfelRunInfo>> =
            paths.iter().map(|p| parse_euxfel_run_info(p)).collect();
        if let Some(infos) = infos {
            let first = &infos[0];
            let same_run = infos
                .iter()
                .all(|info| info.run == first.run && info.proposal == first.proposal);
            if same_run {
                let run_label = format!("r{:04}", first.run);
                let all_avg = infos.iter().all(|info| info.is_avg);
                return if all_avg {
                    format!("{run_label}_avg_combined")
                } else if let Some(fi) = frame_index {
                    format!("{run_label}_{fi:05}_combined")
                } else {
                    format!("{run_label}_combined")
                };
            }
        }
    }
    format!("Combined ({} detectors)", paths.len())
}

#[cfg(feature = "dioptrin")]
fn validate_wavelength(wavelength: f64, calibrated: bool, error: &str) -> Result<f64, String> {
    if !calibrated || !wavelength.is_finite() || wavelength <= 0.0 {
        return Err(error.into());
    }
    Ok(wavelength)
}

fn resolve_wavelength_angstrom(wavelength_m: Option<f64>, max_q: f64) -> Option<f64> {
    let lambda_m = wavelength_m.filter(|w| w.is_finite() && *w > 0.0)?;
    let lambda_a = lambda_m * 1e10;
    let max_possible_q = 2.0 * std::f64::consts::TAU / lambda_a;
    (max_q.is_finite() && max_q <= max_possible_q * (1.0 + 1e-6)).then_some(lambda_a)
}

fn validate_q_axis(q: &[f64]) -> Result<(), String> {
    if q.is_empty() {
        return Err("Pattern has no radial samples.".into());
    }
    if q.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return Err("Radial q axis contains non-finite or negative coordinates.".into());
    }
    if q.windows(2).any(|w| w[0] >= w[1]) {
        return Err("Radial q axis must be strictly ascending without duplicate bins.".into());
    }
    Ok(())
}

fn validate_intensities(values: &[f64], expected_len: usize) -> Result<(), String> {
    if values.len() != expected_len {
        return Err("Pattern intensity array length mismatches its q axis.".into());
    }
    if values.iter().any(|&v| !v.is_finite()) {
        return Err("Pattern intensity array contains non-finite values.".into());
    }
    Ok(())
}

fn extract_curve_xy(value: &Value) -> Result<GlassureCurveData, String> {
    let parse = |key: &str| {
        value[key]
            .as_array()
            .ok_or("Missing integrated pattern array.")?
            .iter()
            .map(|entry| {
                entry
                    .as_f64()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| "Integrated pattern contains non-finite values.".into())
            })
            .collect::<Result<Vec<_>, String>>()
    };
    let q = parse("x")?;
    let intensity = parse("y")?;
    if q.len() != intensity.len() || q.is_empty() {
        return Err("Integrated Glassure pattern is empty or mismatched.".into());
    }
    Ok(GlassureCurveData { q, intensity })
}

fn sort_curve_ascending(mut curve: Curve) -> Curve {
    if curve.x.len() <= 1 || !curve.x.windows(2).any(|w| w[0] > w[1]) {
        return curve;
    }
    if curve.x[0] > *curve.x.last().unwrap() && curve.x.windows(2).all(|w| w[0] >= w[1]) {
        curve.x = Arc::new(curve.x.iter().rev().copied().collect());
        curve.y = Arc::new(curve.y.iter().rev().copied().collect());
        curve.sigma = curve
            .sigma
            .map(|v| Arc::new(v.iter().rev().copied().collect()));
        curve.spread = curve
            .spread
            .map(|v| Arc::new(v.iter().rev().copied().collect()));
        return curve;
    }
    let mut order: Vec<usize> = (0..curve.x.len()).collect();
    order.sort_by(|&a, &b| curve.x[a].total_cmp(&curve.x[b]));
    curve.x = Arc::new(order.iter().map(|&i| curve.x[i]).collect());
    curve.y = Arc::new(order.iter().map(|&i| curve.y[i]).collect());
    curve.sigma = curve
        .sigma
        .map(|v| Arc::new(order.iter().map(|&i| v[i]).collect()));
    curve.spread = curve
        .spread
        .map(|v| Arc::new(order.iter().map(|&i| v[i]).collect()));
    curve
}

fn validate_source_domain(
    x: &[f64],
    from_unit: &str,
    wavelength: Option<f64>,
) -> Result<(), String> {
    if x.is_empty() {
        return Err("Pattern has no radial samples.".into());
    }
    match from_unit {
        "q_A^-1" | "q_nm^-1" => {
            if x.iter().any(|&v| !v.is_finite() || v < 0.0) {
                return Err("Pattern coordinates must be finite and non-negative.".into());
            }
        }
        "d_A" => {
            if x.iter().any(|&v| !v.is_finite() || v <= 0.0) {
                return Err("d-spacing coordinates must be finite and strictly positive.".into());
            }
        }
        "2th_deg" => {
            if wavelength.is_none_or(|w| !w.is_finite() || w <= 0.0) {
                return Err(CALIBRATION_REQUIRED_ERROR.into());
            }
            if x.iter().any(|&v| !v.is_finite() || v < 0.0 || v > 180.0) {
                return Err(
                    "2theta coordinates must be finite and within [0, 180] degrees.".into(),
                );
            }
        }
        _ => return Err(format!("Unsupported pattern unit: {from_unit}")),
    }
    Ok(())
}

fn convert_axis_to_q_checked(
    x: &Arc<Vec<f64>>,
    from_unit: &str,
    wavelength: Option<f64>,
) -> Result<Arc<Vec<f64>>, String> {
    validate_source_domain(x, from_unit, wavelength)?;
    let q = convert_axis(x, from_unit, "q_A^-1", wavelength)?;
    if q.is_empty() || q.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return Err("Converted radial q axis contains non-finite or negative values.".into());
    }
    Ok(q)
}

fn convert_curve_to_q(
    curve: &Curve,
    from_unit: &str,
    wavelength: Option<f64>,
) -> Result<Curve, String> {
    validate_intensities(&curve.y, curve.x.len())?;
    let q = convert_axis_to_q_checked(&curve.x, from_unit, wavelength)?;
    let converted = sort_curve_ascending(Curve {
        x: q,
        y: curve.y.clone(),
        sigma: curve.sigma.clone(),
        spread: curve.spread.clone(),
    });
    validate_q_axis(&converted.x)?;
    Ok(converted)
}

#[cfg(feature = "dioptrin")]
type ExactQMap = std::collections::HashMap<u64, f64>;

#[cfg(feature = "dioptrin")]
fn convert_q_curve_to_unit(
    curve_q: &Curve,
    to_unit: &str,
    wavelength: f64,
) -> Result<(Curve, Option<ExactQMap>), String> {
    validate_q_axis(&curve_q.x)?;
    validate_intensities(&curve_q.y, curve_q.x.len())?;
    if to_unit == "q_A^-1" {
        return Ok((curve_q.clone(), None));
    }
    let lambda_a = wavelength * 1e10;
    let tau = std::f64::consts::TAU;
    let mut out_x = Vec::with_capacity(curve_q.x.len());
    let mut out_y = Vec::with_capacity(curve_q.y.len());
    let mut exact_map = ExactQMap::with_capacity(curve_q.x.len());
    for (&qx, &y) in curve_q.x.iter().zip(curve_q.y.iter()) {
        let converted = match to_unit {
            "d_A" => {
                if qx <= 0.0 {
                    continue;
                }
                convert_coordinate(qx, "q_A^-1", "d_A", wavelength)
            }
            "2th_deg" => {
                let sin_half = qx * lambda_a / (2.0 * tau);
                if sin_half < 0.0 || sin_half > 1.0 + 1e-9 {
                    continue;
                }
                2.0 * sin_half.clamp(0.0, 1.0).asin().to_degrees()
            }
            "q_nm^-1" => convert_coordinate(qx, "q_A^-1", "q_nm^-1", wavelength),
            _ => return Err(format!("Unsupported pattern unit: {to_unit}")),
        };
        if !converted.is_finite() {
            continue;
        }
        if to_unit == "d_A" && converted <= 0.0 {
            continue;
        }
        if to_unit == "2th_deg" && !(0.0..=180.0).contains(&converted) {
            continue;
        }
        exact_map.insert(converted.to_bits(), qx);
        out_x.push(converted);
        out_y.push(y);
    }
    if out_x.is_empty() {
        return Err(
            "Integrated pattern has no samples within the active radial unit domain.".into(),
        );
    }
    let map = (exact_map.len() == out_x.len()).then_some(exact_map);
    Ok((
        Curve {
            x: Arc::new(out_x),
            y: Arc::new(out_y),
            sigma: None,
            spread: None,
        },
        map,
    ))
}

fn restore_exact_q_or_convert(
    curve: &Curve,
    from_unit: &str,
    wavelength: Option<f64>,
    exact_q_map: Option<&std::collections::HashMap<u64, f64>>,
) -> Result<GlassureCurveData, String> {
    validate_intensities(&curve.y, curve.x.len())?;
    let converted = if let Some(map) = exact_q_map
        && curve.x.iter().all(|x| map.contains_key(&x.to_bits()))
    {
        let restored_x: Vec<f64> = curve.x.iter().map(|x| map[&x.to_bits()]).collect();
        sort_curve_ascending(Curve {
            x: Arc::new(restored_x),
            y: curve.y.clone(),
            sigma: None,
            spread: None,
        })
    } else {
        convert_curve_to_q(curve, from_unit, wavelength)?
    };
    let data = GlassureCurveData {
        q: converted.x.as_ref().clone(),
        intensity: converted.y.as_ref().clone(),
    };
    data.validate()?;
    Ok(data)
}

#[cfg(feature = "dioptrin")]
fn shared_nonzero_range(slices: &[Option<&[f64]>]) -> (usize, usize) {
    let Some(len) = slices.iter().flatten().map(|s| s.len()).next() else {
        return (0, 0);
    };
    let mut start: Option<usize> = None;
    let mut end = 0usize;
    for slice in slices.iter().flatten() {
        if let Some(s) = slice.iter().position(|&v| v != 0.0) {
            let e = slice.iter().rposition(|&v| v != 0.0).unwrap() + 1;
            start = Some(start.map_or(s, |prev| prev.min(s)));
            end = end.max(e);
        }
    }
    match start {
        Some(s) => (s, end),
        None => (0, len),
    }
}

#[cfg(feature = "dioptrin")]
fn trim_slice(values: Vec<f64>, start: usize, end: usize) -> Vec<f64> {
    if start == 0 && end == values.len() {
        values
    } else {
        values[start..end].to_vec()
    }
}

fn raw_overlay_q(
    patterns: &Patterns,
    wavelength: Option<f64>,
) -> Result<Option<(String, f64, GlassureCurveData)>, String> {
    if let Some(uid) = patterns.background_uid.as_ref()
        && let Some(overlay) = patterns.overlays.iter().find(|o| &o.uid == uid)
    {
        validate_intensities(&overlay.data.y, overlay.data.x.len())?;
        let q = if let Some(source) = &overlay.batch_source {
            Arc::new(source.coordinates(&overlay.data.x, "q_A^-1")?)
        } else {
            convert_axis_to_q_checked(&overlay.data.x, &patterns.unit, wavelength)?
        };
        if q.iter().any(|&v| !v.is_finite() || v < 0.0) {
            return Err("Overlay background contains non-finite or negative q coordinates.".into());
        }
        let raw = sort_curve_ascending(Curve {
            x: q,
            y: overlay.data.y.clone(),
            sigma: None,
            spread: None,
        });
        let data = GlassureCurveData {
            q: raw.x.as_ref().clone(),
            intensity: raw.y.as_ref().clone(),
        };
        data.validate()?;
        return Ok(Some((overlay.name.clone(), overlay.scale, data)));
    }
    if let Some(anon) = &patterns.anonymous_background {
        let raw = convert_curve_to_q(anon, &patterns.unit, wavelength)?;
        let data = GlassureCurveData {
            q: raw.x.as_ref().clone(),
            intensity: raw.y.as_ref().clone(),
        };
        data.validate()?;
        return Ok(Some(("Background".into(), 1.0, data)));
    }
    Ok(None)
}

struct BackgroundEvaluation {
    sample: GlassureCurveData,
    background: Option<GlassureCurveData>,
    background_kind: &'static str,
    background_name: Option<String>,
    background_scale: Option<f64>,
    has_multiple_backgrounds: bool,
}

fn clone_patterns_for_background_eval(patterns: &Patterns) -> Patterns {
    let mut native = patterns.clone();
    // Only the designated background overlay participates in subtraction and
    // exported background extraction; legend overlays stay out of evaluation.
    native
        .overlays
        .retain(|overlay| Some(&overlay.uid) == native.background_uid.as_ref());
    for overlay in &mut native.overlays {
        overlay.visible = false;
    }
    native
}

fn evaluate_native_patterns(
    patterns: &Patterns,
    native_override: Option<(Curve, Option<std::collections::HashMap<u64, f64>>)>,
    fallback_q: GlassureCurveData,
    wavelength: Option<f64>,
    control: &Control,
    include_background: bool,
    image_2d_background: Option<(String, f64, Option<GlassureCurveData>)>,
) -> Result<BackgroundEvaluation, String> {
    let overlay_info = raw_overlay_q(patterns, wavelength)?;
    let has_overlay = overlay_info.is_some();
    let has_pattern_fit = patterns.background.enabled;
    let has_2d = image_2d_background.is_some();
    let has_multiple_backgrounds =
        usize::from(has_2d) + usize::from(has_overlay) + usize::from(has_pattern_fit) > 1;

    let (sample, extracted_q) = if has_overlay || has_pattern_fit {
        let mut native = clone_patterns_for_background_eval(patterns);
        let exact_q_map = if let Some((raw_native, map)) = native_override {
            let matches_existing = native
                .raw
                .as_ref()
                .is_some_and(|existing| existing.x == raw_native.x && existing.y == raw_native.y);
            if !matches_existing {
                native.ingest(
                    raw_native,
                    &patterns.unit,
                    &patterns.name,
                    patterns.path.clone(),
                    false,
                );
            }
            map
        } else {
            None
        };
        let built = native
            .build(control)?
            .ok_or("Could not build active Glassure sample pattern.")?;
        let built_xy = extract_curve_xy(&built)?;
        let built_curve = Curve {
            x: Arc::new(built_xy.q),
            y: Arc::new(built_xy.intensity),
            sigma: None,
            spread: None,
        };
        let sample = restore_exact_q_or_convert(
            &built_curve,
            &native.unit,
            wavelength,
            exact_q_map.as_ref(),
        )?;

        let extracted_q = if has_pattern_fit && include_background {
            let fit = native
                .extracted
                .as_ref()
                .ok_or("Could not extract fitted 1D pattern background.")?;
            Some(restore_exact_q_or_convert(
                fit,
                &native.unit,
                wavelength,
                exact_q_map.as_ref(),
            )?)
        } else {
            None
        };
        (sample, extracted_q)
    } else {
        fallback_q.validate()?;
        (fallback_q, None)
    };

    if let Some((bg_name, bg_scale, bg_curve)) = image_2d_background {
        return Ok(BackgroundEvaluation {
            sample,
            background: if include_background { bg_curve } else { None },
            background_kind: "image2d",
            background_name: Some(bg_name),
            background_scale: Some(bg_scale),
            has_multiple_backgrounds,
        });
    }
    if let Some((bg_name, bg_scale, bg_curve)) = overlay_info {
        return Ok(BackgroundEvaluation {
            sample,
            background: include_background.then_some(bg_curve),
            background_kind: "overlay1d",
            background_name: Some(bg_name),
            background_scale: Some(bg_scale),
            has_multiple_backgrounds,
        });
    }
    if has_pattern_fit {
        return Ok(BackgroundEvaluation {
            sample,
            background: if include_background {
                extracted_q
            } else {
                None
            },
            background_kind: "pattern1d",
            background_name: Some("Pattern background".into()),
            background_scale: Some(1.0),
            has_multiple_backgrounds,
        });
    }
    Ok(BackgroundEvaluation {
        sample,
        background: None,
        background_kind: "none",
        background_name: None,
        background_scale: None,
        has_multiple_backgrounds,
    })
}

#[cfg(feature = "dioptrin")]
fn apply_roi_mask(mask: &mut [u8], shape: [usize; 2], roi: Option<[usize; 4]>) {
    if let Some([r0, r1, c0, c1]) = roi {
        for row in 0..shape[0] {
            for col in 0..shape[1] {
                if row < r0 || row >= r1 || col < c0 || col >= c1 {
                    mask[row * shape[1] + col] = 1;
                }
            }
        }
    }
}

impl Session {
    pub(super) fn integration_glassure_patterns(&self, args: &Value) -> Result<Reply, String> {
        check_keys(args, &["include_background"])?;
        let include_background = args
            .get("include_background")
            .map(|v| boolean(v, "Include background"))
            .transpose()?
            .unwrap_or(true);

        if self.combination.patterns {
            #[cfg(not(feature = "dioptrin"))]
            return Err("Detector combination requires the native Dioptrin engine.".into());
            #[cfg(feature = "dioptrin")]
            return self.glassure_combined_patterns(include_background);
        }

        if self.patterns.imported || self.image.is_none() {
            return self.glassure_imported_patterns(include_background);
        }

        #[cfg(not(feature = "dioptrin"))]
        return Err("Pattern integration requires the native Dioptrin engine.".into());

        #[cfg(feature = "dioptrin")]
        self.glassure_single_image_patterns(include_background)
    }

    fn glassure_imported_patterns(&self, include_background: bool) -> Result<Reply, String> {
        let Some(raw) = self.patterns.raw.as_ref() else {
            return Err(if !self.settings.calibrated {
                CALIBRATION_REQUIRED_ERROR
            } else {
                "Open an image or load a pattern first."
            }
            .into());
        };
        let candidate_wavelength = self
            .settings
            .calibrated
            .then_some(self.settings.geometry.wavelength)
            .filter(|w| w.is_finite() && *w > 0.0);
        if self.patterns.unit == "2th_deg" && candidate_wavelength.is_none() {
            return Err(CALIBRATION_REQUIRED_ERROR.into());
        }

        let raw_q = convert_curve_to_q(raw, &self.patterns.unit, candidate_wavelength)?;
        let unsubtracted = GlassureCurveData {
            q: raw_q.x.as_ref().clone(),
            intensity: raw_q.y.as_ref().clone(),
        };
        unsubtracted.validate()?;

        let eval = evaluate_native_patterns(
            &self.patterns,
            None,
            GlassureCurveData {
                q: raw_q.x.as_ref().clone(),
                intensity: raw_q.y.as_ref().clone(),
            },
            candidate_wavelength,
            &self.control,
            include_background,
            None,
        )?;

        let name = if self.patterns.name.trim().is_empty() {
            "Pattern".into()
        } else {
            self.patterns.name.clone()
        };
        let max_q = unsubtracted
            .q
            .last()
            .copied()
            .into_iter()
            .chain(eval.sample.q.last().copied())
            .fold(0.0_f64, f64::max);

        GlassurePatternReply {
            sample: eval.sample,
            unsubtracted,
            background: eval.background,
            background_kind: eval.background_kind,
            background_name: eval.background_name,
            background_scale: eval.background_scale,
            has_multiple_backgrounds: eval.has_multiple_backgrounds,
            name,
            source_path: self.patterns.path.clone(),
            frame_index: None,
            wavelength_angstrom: resolve_wavelength_angstrom(candidate_wavelength, max_q),
        }
        .into_reply()
    }

    #[cfg(feature = "dioptrin")]
    fn glassure_image_metadata(&self, image: &Image) -> (String, Option<String>, Option<usize>) {
        let stem = image.path.file_stem().unwrap_or_default().to_string_lossy();
        let name = if image.frames > 1 {
            format!("{stem}_{:05}", image.frame)
        } else if stem.is_empty() {
            "Sample".into()
        } else {
            stem.into_owned()
        };
        let source_path =
            (!image.path.as_os_str().is_empty()).then(|| image.path.to_string_lossy().into_owned());
        let frame_index = (image.frames > 1).then_some(image.frame);
        (name, source_path, frame_index)
    }

    #[cfg(feature = "dioptrin")]
    fn glassure_integration_mask(
        &self,
        image: &Image,
        scientific_values: &[f64],
    ) -> Result<Vec<u8>, String> {
        let n = image.shape[0] * image.shape[1];
        if !self.settings.use_mask {
            return Ok(self.integration_mask(image.shape));
        }
        if self.processed_values.is_some() && self.effective_mask.len() == n {
            return Ok(self.integration_mask(image.shape));
        }
        let mut plugins = self.plugins.clone();
        let generation = if self.processed_values.is_some() {
            self.scientific_generation
        } else {
            // Recompute plugins without reusing a stale generation cache after deferred edits.
            self.scientific_generation.wrapping_add(1)
        };
        let mut mask = plugins.refresh(
            scientific_values,
            image.shape,
            generation,
            self.settings.calibrated.then_some(&self.settings.geometry),
            &self.mask,
            &self.control,
        )?;
        if let Some(built) = self.physical_mask_for(image.shape, Some(image))? {
            for (v, b) in mask.iter_mut().zip(built.iter()) {
                *v |= *b;
            }
        }
        apply_roi_mask(&mut mask, image.shape, self.settings.roi);
        Ok(mask)
    }

    #[cfg(feature = "dioptrin")]
    fn glassure_single_image_patterns(&self, include_background: bool) -> Result<Reply, String> {
        self.control.check()?;
        let wavelength = validate_wavelength(
            self.settings.geometry.wavelength,
            self.settings.calibrated,
            CALIBRATION_REQUIRED_ERROR,
        )?;
        let image = self.image.as_ref().ok_or("Open an image first.")?.clone();
        let mut geometry = self.settings.geometry.clone();
        geometry.sync_shape(image.shape)?;

        let mut options = self.integration_options();
        options.unit = "q_A^-1".into();
        options.errors = false;
        options.spread = false;
        options.trim = false;
        options.gpu_precision = crate::gpu::GpuPrecision::F64;

        let mut engine = self
            .glassure_engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let has_2d_bg = self.processing.has_background(image.source_shape);
        let bg_2d_name = self
            .processing
            .project_background()
            .filter(|(_, shape, _, enabled)| *enabled && *shape == image.source_shape)
            .map(|(p, _, _, _)| display_file_name(p));

        if !has_2d_bg {
            let pixels: Cow<'_, [f64]> = if !self.processing.active() {
                Cow::Borrowed(image.values.as_slice())
            } else {
                let proc_mask = self.processing_mask(&image)?;
                let snapshot = self.processing.series_snapshot(
                    &image,
                    &geometry,
                    self.settings.polarization,
                    proc_mask.as_deref().map(Vec::as_slice),
                    &self.control,
                )?;
                let mut processed = image.values.as_ref().clone();
                snapshot.apply(&mut processed, None, &self.control)?;
                Cow::Owned(processed)
            };
            let mask = self.glassure_integration_mask(&image, &pixels)?;
            let (pattern_json, _) = engine.integrate_pattern_with_variance(
                &pixels,
                None,
                image.shape,
                &geometry,
                &mask,
                &options,
                None,
            )?;
            drop(engine);
            let raw_curve = extract_curve_xy(&pattern_json)?;
            let (start, end) = if self.settings.trim_zeros {
                shared_nonzero_range(&[Some(raw_curve.intensity.as_slice())])
            } else {
                (0, raw_curve.q.len())
            };
            let q = trim_slice(raw_curve.q, start, end);
            let intensity = trim_slice(raw_curve.intensity, start, end);
            let unsubtracted = GlassureCurveData {
                q: q.clone(),
                intensity: intensity.clone(),
            };
            unsubtracted.validate()?;
            let sub_2d_raw_q = Curve {
                x: Arc::new(q),
                y: Arc::new(intensity),
                sigma: None,
                spread: None,
            };
            return self.finish_single_image_reply(
                &image,
                sub_2d_raw_q,
                unsubtracted,
                wavelength,
                include_background,
                None,
            );
        }

        let proc_mask = self.processing_mask(&image)?;
        let snapshot = self.processing.series_snapshot(
            &image,
            &geometry,
            self.settings.polarization,
            proc_mask.as_deref().map(Vec::as_slice),
            &self.control,
        )?;
        let without_bg = snapshot.without_background();

        let mut unsub_pixels = image.values.as_ref().clone();
        without_bg.apply(&mut unsub_pixels, None, &self.control)?;

        let mut sub_2d_pixels = image.values.as_ref().clone();
        snapshot.apply(&mut sub_2d_pixels, None, &self.control)?;

        let bg_scale = self.processing.scale;
        let bg_offset = self.processing.offset;
        let preapply_bg = bg_offset != 0.0;
        let bkg_pixels = if include_background {
            let mut plane = snapshot.background_plane().unwrap().as_ref().clone();
            if preapply_bg {
                for v in &mut plane {
                    *v = bg_scale * *v + bg_offset;
                }
            }
            without_bg.apply(&mut plane, None, &self.control)?;
            Some(plane)
        } else {
            None
        };

        let mask = self.glassure_integration_mask(&image, &sub_2d_pixels)?;
        let (unsub_json, _) = engine.integrate_pattern_with_variance(
            &unsub_pixels,
            None,
            image.shape,
            &geometry,
            &mask,
            &options,
            None,
        )?;
        let (sub_json, _) = engine.integrate_pattern_with_variance(
            &sub_2d_pixels,
            None,
            image.shape,
            &geometry,
            &mask,
            &options,
            None,
        )?;
        let bkg_json = if let Some(bkg_vals) = &bkg_pixels {
            Some(
                engine
                    .integrate_pattern_with_variance(
                        bkg_vals,
                        None,
                        image.shape,
                        &geometry,
                        &mask,
                        &options,
                        None,
                    )?
                    .0,
            )
        } else {
            None
        };
        drop(engine);

        let unsub_curve = extract_curve_xy(&unsub_json)?;
        let sub_curve = extract_curve_xy(&sub_json)?;
        let bkg_curve = bkg_json.as_ref().map(extract_curve_xy).transpose()?;
        if unsub_curve.q != sub_curve.q
            || bkg_curve.as_ref().is_some_and(|bkg| bkg.q != unsub_curve.q)
        {
            return Err("Integrated Glassure radial grids diverged.".into());
        }

        // Keep trimmed q bounds invariant to include_background by considering only unsub/sub.
        let (start, end) = if self.settings.trim_zeros {
            shared_nonzero_range(&[
                Some(unsub_curve.intensity.as_slice()),
                Some(sub_curve.intensity.as_slice()),
            ])
        } else {
            (0, unsub_curve.q.len())
        };

        let q = trim_slice(unsub_curve.q, start, end);
        let unsubtracted = GlassureCurveData {
            q: q.clone(),
            intensity: trim_slice(unsub_curve.intensity, start, end),
        };
        unsubtracted.validate()?;
        let sub_2d_raw_q = Curve {
            x: Arc::new(q.clone()),
            y: Arc::new(trim_slice(sub_curve.intensity, start, end)),
            sigma: None,
            spread: None,
        };
        let bkg_trimmed = bkg_curve.map(|b| GlassureCurveData {
            q,
            intensity: trim_slice(b.intensity, start, end),
        });
        let image_2d_info = Some((
            bg_2d_name.unwrap_or_else(|| "Background".into()),
            if preapply_bg {
                1.0
            } else {
                self.processing.scale
            },
            bkg_trimmed,
        ));
        self.finish_single_image_reply(
            &image,
            sub_2d_raw_q,
            unsubtracted,
            wavelength,
            include_background,
            image_2d_info,
        )
    }

    #[cfg(feature = "dioptrin")]
    fn finish_single_image_reply(
        &self,
        image: &Image,
        sub_2d_raw_q: Curve,
        unsubtracted: GlassureCurveData,
        wavelength: f64,
        include_background: bool,
        image_2d_info: Option<(String, f64, Option<GlassureCurveData>)>,
    ) -> Result<Reply, String> {
        let needs_1d = self.patterns.background.enabled
            || self.patterns.background_uid.is_some()
            || self.patterns.anonymous_background.is_some();
        let native_override = if needs_1d {
            Some(convert_q_curve_to_unit(
                &sub_2d_raw_q,
                &self.patterns.unit,
                wavelength,
            )?)
        } else {
            None
        };
        let fallback_q = GlassureCurveData {
            q: sub_2d_raw_q.x.as_ref().clone(),
            intensity: sub_2d_raw_q.y.as_ref().clone(),
        };
        let eval = evaluate_native_patterns(
            &self.patterns,
            native_override,
            fallback_q,
            Some(wavelength),
            &self.control,
            include_background,
            image_2d_info,
        )?;
        let (name, source_path, frame_index) = self.glassure_image_metadata(image);
        let max_q = unsubtracted
            .q
            .last()
            .copied()
            .into_iter()
            .chain(eval.sample.q.last().copied())
            .fold(0.0_f64, f64::max);

        GlassurePatternReply {
            sample: eval.sample,
            unsubtracted,
            background: eval.background,
            background_kind: eval.background_kind,
            background_name: eval.background_name,
            background_scale: eval.background_scale,
            has_multiple_backgrounds: eval.has_multiple_backgrounds,
            name,
            source_path,
            frame_index,
            wavelength_angstrom: resolve_wavelength_angstrom(Some(wavelength), max_q),
        }
        .into_reply()
    }

    #[cfg(feature = "dioptrin")]
    fn glassure_combined_patterns(&self, include_background: bool) -> Result<Reply, String> {
        self.control.check()?;
        let combination_state = self.combination_state();
        if combination_state["ready"] != true {
            return Err(combination_state["reason"]
                .as_str()
                .unwrap_or("Detector setup is incomplete.")
                .into());
        }

        let (key, states) = self.collect_combination_inputs("q_A^-1", false)?;
        let masks: Vec<&[u8]> = states.iter().map(|s| s.mask.as_slice()).collect();
        let mut wavelengths = Vec::with_capacity(states.len());
        for state in &states {
            let w = validate_wavelength(
                state.checkpoint.settings.geometry.wavelength,
                state.checkpoint.settings.calibrated,
                CALIBRATION_REQUIRED_ERROR,
            )?;
            wavelengths.push(w);
        }
        let reused_plan = self
            .combination_plans
            .as_ref()
            .filter(|p| p.can_reuse_for_pattern(&key, &masks));
        let owned_plan = if reused_plan.is_none() {
            Some(combination::Plans::build(key, &masks)?)
        } else {
            None
        };
        let plans = reused_plan.or(owned_plan.as_ref()).unwrap();

        let empty_var = Arc::new(Vec::<f64>::new());
        let mut sub_images = Vec::with_capacity(states.len());
        let mut unsub_images = Vec::with_capacity(states.len());
        let mut raw_det_bkg = Vec::with_capacity(states.len());
        let mut bkg_entries: Vec<(String, f64, f64)> = Vec::new();

        for state in &states {
            self.control.check()?;
            let image = state
                .checkpoint
                .image
                .as_ref()
                .ok_or("Load all detector images first.")?;
            sub_images.push((state.sub_values.clone(), state.shape, empty_var.clone()));

            if state
                .checkpoint
                .processing
                .has_background(image.source_shape)
            {
                let snapshot = state.checkpoint.processing.series_snapshot(
                    image,
                    &state.checkpoint.settings.geometry,
                    state.checkpoint.settings.polarization,
                    state.proc_mask.as_deref().map(Vec::as_slice),
                    &self.control,
                )?;
                let without_bg = snapshot.without_background();

                let mut unsub = image.values.as_ref().clone();
                without_bg.apply(&mut unsub, None, &self.control)?;
                unsub_images.push((Arc::new(unsub), state.shape, empty_var.clone()));

                let bg_name = state
                    .checkpoint
                    .processing
                    .project_background()
                    .map(|(p, _, _, _)| display_file_name(p))
                    .unwrap_or_else(|| "Background".into());
                let bg_scale = state.checkpoint.processing.scale;
                let bg_offset = state.checkpoint.processing.offset;
                bkg_entries.push((bg_name, bg_scale, bg_offset));

                if include_background {
                    let plane = snapshot.background_plane().unwrap().as_ref().clone();
                    raw_det_bkg.push(Some((plane, bg_scale, bg_offset, without_bg)));
                } else {
                    raw_det_bkg.push(None);
                }
            } else {
                unsub_images.push((state.sub_values.clone(), state.shape, empty_var.clone()));
                raw_det_bkg.push(None);
            }
        }

        let uniform_scale_no_offset = bkg_entries.first().and_then(|&(_, s0, _)| {
            bkg_entries
                .iter()
                .all(|&(_, s, o)| s == s0 && o == 0.0)
                .then_some(s0)
        });
        let per_det_bkg: Vec<Option<Arc<Vec<f64>>>> = raw_det_bkg
            .into_iter()
            .map(|entry| -> Result<Option<Arc<Vec<f64>>>, String> {
                let Some((mut plane, bg_scale, bg_offset, without_bg)) = entry else {
                    return Ok(None);
                };
                if uniform_scale_no_offset.is_none() {
                    for v in &mut plane {
                        *v = bg_scale * *v + bg_offset;
                    }
                }
                without_bg.apply(&mut plane, None, &self.control)?;
                Ok(Some(Arc::new(plane)))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let outer_trim = self.combination.outer_edge_trim;
        let sub_res = plans.integrate_pattern(&sub_images, &masks, false, outer_trim)?;
        let (unsub_intensity, bkg_intensity) = if bkg_entries.is_empty() {
            (sub_res.intensity.clone(), None)
        } else {
            let unsub_res = plans.integrate_pattern(&unsub_images, &masks, false, outer_trim)?;
            if unsub_res.radial != sub_res.radial {
                return Err("Combined Glassure radial grids diverged.".into());
            }
            let bkg_res = if include_background {
                let bkg_images: Vec<combination::DetectorImage> = states
                    .iter()
                    .zip(per_det_bkg)
                    .map(|(state, maybe_plane)| {
                        let plane = maybe_plane
                            .unwrap_or_else(|| Arc::new(vec![0.0; state.sub_values.len()]));
                        (plane, state.shape, empty_var.clone())
                    })
                    .collect();
                let res = plans.integrate_pattern(&bkg_images, &masks, false, outer_trim)?;
                if res.radial != sub_res.radial {
                    return Err("Combined Glassure background radial grids diverged.".into());
                }
                Some(res.intensity)
            } else {
                None
            };
            (unsub_res.intensity, bkg_res)
        };

        let (start, end) = if self.settings.trim_zeros {
            shared_nonzero_range(&[
                Some(unsub_intensity.as_slice()),
                Some(sub_res.intensity.as_slice()),
            ])
        } else {
            (0, sub_res.radial.len())
        };
        let q = trim_slice(sub_res.radial, start, end);
        let sample = GlassureCurveData {
            q: q.clone(),
            intensity: trim_slice(sub_res.intensity, start, end),
        };
        let unsubtracted = GlassureCurveData {
            q: q.clone(),
            intensity: trim_slice(unsub_intensity, start, end),
        };
        let background = bkg_intensity.map(|b| GlassureCurveData {
            q: q.clone(),
            intensity: trim_slice(b, start, end),
        });

        let (background_kind, background_name, background_scale, has_multiple_backgrounds) =
            if bkg_entries.is_empty() {
                ("none", None, None, false)
            } else if bkg_entries.len() == 1 {
                (
                    "image2d",
                    Some(bkg_entries[0].0.clone()),
                    Some(uniform_scale_no_offset.unwrap_or(1.0)),
                    false,
                )
            } else {
                let names: Vec<String> = bkg_entries.into_iter().map(|(n, _, _)| n).collect();
                (
                    "image2d",
                    Some(names.join(" + ")),
                    Some(uniform_scale_no_offset.unwrap_or(1.0)),
                    true,
                )
            };

        let common_wavelength = wavelengths
            .first()
            .copied()
            .filter(|&w0| wavelengths.iter().all(|&w| (w - w0).abs() <= 1e-18));
        let max_q = unsubtracted.q.last().copied().unwrap_or(0.0);
        let image = self.image.as_ref().ok_or("Open an image first.")?;
        let (_, _, frame_index) = self.glassure_image_metadata(image);
        let detector_paths: Vec<&Path> = states
            .iter()
            .filter_map(|s| s.checkpoint.image.as_ref())
            .map(|img| img.path.as_path())
            .collect();
        let name = if detector_paths.len() == states.len() {
            combined_glassure_name(&detector_paths, frame_index)
        } else {
            format!("Combined ({} detectors)", states.len())
        };
        let source_path = Some(format!(
            "combined:{}",
            detector_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("|")
        ));

        GlassurePatternReply {
            sample,
            unsubtracted,
            background,
            background_kind,
            background_name,
            background_scale,
            has_multiple_backgrounds,
            name,
            source_path,
            frame_index,
            wavelength_angstrom: resolve_wavelength_angstrom(common_wavelength, max_q),
        }
        .into_reply()
    }

    pub(super) fn batch_glassure_profiles(&self, args: &Value) -> Result<Reply, String> {
        check_keys(
            args,
            &[
                "start_index",
                "startIndex",
                "count",
                "indices",
                "apply_batch_background",
            ],
        )?;
        if args.get("start_index").is_some() && args.get("startIndex").is_some() {
            return Err("Provide either start_index or startIndex, not both.".into());
        }
        let Some(series) = self.batch.as_ref() else {
            return Err("Load a Batch series first.".into());
        };
        let apply_batch_background = args
            .get("apply_batch_background")
            .map(|v| boolean(v, "Apply batch background"))
            .transpose()?
            .unwrap_or(true);

        if let Some(w) = series.wavelength
            && (!w.is_finite() || w <= 0.0)
        {
            return Err("Batch series has an invalid recorded wavelength.".into());
        }
        if series.unit == "2th_deg" && series.wavelength.is_none() {
            return Err(
                "This stored batch has no recorded wavelength for angular conversion.".into(),
            );
        }

        let (x_slice, data_slice, batch_background_applied): (&[f64], &[f64], bool) =
            if apply_batch_background {
                let [bin_start, bin_end] = series.background_bins();
                (
                    &series.x[bin_start..bin_end],
                    series.background_data(),
                    series.batch_background.subtract,
                )
            } else {
                (series.x.as_slice(), series.data.as_slice(), false)
            };

        let total_frames = series.count();
        let n_bins = x_slice.len();
        if total_frames == 0 || n_bins == 0 {
            return Err("Load a non-empty Batch series first.".into());
        }

        let start_arg = args.get("start_index").or_else(|| args.get("startIndex"));
        let count_arg = args.get("count");
        let indices_arg = args.get("indices");
        if indices_arg.is_some() && (start_arg.is_some() || count_arg.is_some()) {
            return Err("Pass either start_index/count or indices, not both.".into());
        }

        let (selected, response_start_index, has_more): (Vec<usize>, Option<usize>, bool) =
            if let Some(raw_indices) = indices_arg {
                let array = raw_indices
                    .as_array()
                    .filter(|a| !a.is_empty() && a.len() <= 100_000)
                    .ok_or("indices must be a non-empty array of 1-100000 frame indices.")?;
                let mut indices = Vec::with_capacity(array.len());
                for item in array {
                    let idx = integer(item, "Batch frame index", 0, total_frames - 1)?;
                    indices.push(idx);
                }
                (indices, None, false)
            } else {
                let start = start_arg
                    .map(|v| integer(v, "start_index", 0, total_frames - 1))
                    .transpose()?
                    .unwrap_or(0);
                let remaining = total_frames - start;
                let count = count_arg
                    .map(|v| integer(v, "count", 1, 1_000_000))
                    .transpose()?
                    .unwrap_or(remaining)
                    .min(remaining);
                let end = start + count;
                ((start..end).collect(), Some(start), end < total_frames)
            };

        let sample_count = selected
            .len()
            .checked_mul(n_bins)
            .ok_or("Requested Glassure batch slice exceeds supported sample count.")?;
        let byte_count = sample_count
            .checked_mul(std::mem::size_of::<f64>())
            .filter(|&bytes| bytes <= MAX_BATCH_GLASSURE_BYTES)
            .ok_or("Requested Glassure batch chunk exceeds 64 MiB; pass start_index and count to fetch smaller chunks.")?;

        let source_x = Arc::new(x_slice.to_vec());
        let converted_q = convert_axis_to_q_checked(&source_x, &series.unit, series.wavelength)?;
        let reverse_order = converted_q.len() > 1 && converted_q[0] > *converted_q.last().unwrap();
        let q: Vec<f64> = if reverse_order {
            converted_q.iter().rev().copied().collect()
        } else {
            converted_q.as_ref().clone()
        };
        validate_q_axis(&q)?;

        let mut path_is_multiframe = std::collections::HashMap::<&str, bool>::new();
        for (i, path_str) in series.paths.iter().enumerate() {
            if !path_str.is_empty() {
                let multiframe = series.file_counts.get(i).is_some_and(|&c| c > 1);
                path_is_multiframe
                    .entry(path_str.as_str())
                    .and_modify(|existing| *existing |= multiframe)
                    .or_insert(multiframe);
            }
        }
        let mut entry_counts = std::collections::HashMap::<&str, usize>::new();
        for entry in series.entries.iter() {
            if !entry.path.is_empty() {
                *entry_counts.entry(entry.path.as_str()).or_insert(0) += 1;
            }
        }

        let mut bytes = Vec::with_capacity(byte_count);
        let mut frames = Vec::with_capacity(selected.len());
        for (chunk_pos, &row) in selected.iter().enumerate() {
            self.control.check()?;
            let slice = &data_slice[row * n_bins..(row + 1) * n_bins];
            validate_intensities(slice, n_bins)?;
            if reverse_order {
                for &val in slice.iter().rev() {
                    bytes.extend_from_slice(&val.to_le_bytes());
                }
            } else {
                for &val in slice {
                    bytes.extend_from_slice(&val.to_le_bytes());
                }
            }

            let entry = &series.entries[row];
            let is_multiframe = entry.frame > 0
                || path_is_multiframe
                    .get(entry.path.as_str())
                    .copied()
                    .unwrap_or(false)
                || entry_counts.get(entry.path.as_str()).copied().unwrap_or(0) > 1;
            let name = if entry.path.is_empty() {
                format!("Stored pattern · {}", entry.frame + 1)
            } else {
                let stem = Path::new(&entry.path)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy();
                if is_multiframe {
                    format!("{stem}_{:05}", entry.frame)
                } else if stem.is_empty() {
                    "Pattern".into()
                } else {
                    stem.into_owned()
                }
            };
            let source_path = (!entry.path.is_empty()).then(|| entry.path.clone());
            let frame_index = (is_multiframe && source_path.is_some()).then_some(entry.frame);

            frames.push(json!({
                "index": row,
                "name": name,
                "sourcePath": source_path,
                "frameIndex": frame_index,
                "offset": chunk_pos * n_bins,
                "length": n_bins,
            }));
        }

        let buffer = Buffer::new(bytes);
        let buffer_id = buffer.id.clone();
        for frame in &mut frames {
            let offset = frame["offset"].take();
            let length = frame["length"].take();
            frame["intensity"] = json!({
                "bufferId": buffer_id,
                "dtype": "f64le",
                "count": sample_count,
                "offset": offset,
                "length": length,
            });
        }

        let max_q = q.last().copied().unwrap_or(0.0);
        Ok(Reply {
            result: json!({
                "ok": true,
                "q": q,
                "frames": frames,
                "startIndex": response_start_index,
                "totalFrames": total_frames,
                "hasMore": has_more,
                "wavelengthAngstrom": resolve_wavelength_angstrom(series.wavelength, max_q),
                "batchBackgroundApplied": batch_background_applied,
                "normalized": series.normalized,
                "exportName": series.export_name,
            }),
            buffers: vec![buffer],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::series::{Entry, Series};

    fn invoke_session(session: &mut Session, action: &str, payload: Value) -> Reply {
        session.invoke(&Request {
            id: 1,
            action: action.into(),
            payload,
            cached_buffers: vec![],
        })
    }

    fn decode_packed_f64(reply: &Reply, intensity: &Value) -> Vec<f64> {
        let buffer_id = intensity["bufferId"].as_str().unwrap();
        let buffer = reply
            .buffers
            .iter()
            .find(|b| b.id == buffer_id)
            .expect("missing binary f64 buffer");
        let count = intensity["count"].as_u64().unwrap() as usize;
        let offset = intensity["offset"].as_u64().unwrap() as usize;
        let length = intensity["length"].as_u64().unwrap() as usize;
        assert_eq!(intensity["dtype"], "f64le");
        assert_eq!(buffer.bytes.len(), count * 8);
        assert!(offset + length <= count);
        (offset..offset + length)
            .map(|i| {
                let b = &buffer.bytes[i * 8..(i + 1) * 8];
                f64::from_le_bytes(b.try_into().unwrap())
            })
            .collect()
    }

    #[test]
    fn glassure_queries_validate_state_and_preserve_1d_d_spacing_conversions() {
        let mut session = Session::new(PathBuf::new());
        let uncal = invoke_session(&mut session, "integration_glassure_patterns", json!({}));
        assert_eq!(uncal.result["ok"], false);
        assert_eq!(uncal.result["error"], CALIBRATION_REQUIRED_ERROR);

        // Missing batch reports "Load a Batch series first." rather than calibration error.
        let batch_missing = invoke_session(&mut session, "batch_glassure_profiles", json!({}));
        assert_eq!(batch_missing.result["ok"], false);
        assert_eq!(batch_missing.result["error"], "Load a Batch series first.");

        let temp = tempfile::tempdir().unwrap();
        let poni = temp.path().join("test.poni");
        std::fs::write(
            &poni,
            "PixelSize1: 0.0001\nPixelSize2: 0.0001\nDistance: 0.2\nPoni1: 0.01\nPoni2: 0.01\nRot1: 0\nRot2: 0\nRot3: 0\nWavelength: 3.1e-11\n",
        )
        .unwrap();
        let cal = invoke_session(&mut session, "open_calibration", json!({"path": poni}));
        assert_eq!(cal.result["ok"], true);

        let dir = temp.path();
        let pattern_path = dir.join("sample_d.xy");
        std::fs::write(&pattern_path, "1.0 100.0\n2.0 80.0\n4.0 60.0\n").unwrap();
        let bg_path = dir.join("bg_d.xy");
        std::fs::write(&bg_path, "1.0 10.0\n2.0 20.0\n4.0 30.0\n").unwrap();

        assert_eq!(
            invoke_session(&mut session, "integration_settings", json!({"unit": "d_A"})).result["ok"],
            true
        );
        assert_eq!(
            invoke_session(
                &mut session,
                "integration_open_pattern",
                json!({"path": pattern_path})
            )
            .result["ok"],
            true
        );
        assert_eq!(
            invoke_session(
                &mut session,
                "integration_overlay",
                json!({"operation": "load", "path": bg_path})
            )
            .result["ok"],
            true
        );
        let state = invoke_session(&mut session, "state", json!({}));
        let bg_uid = state.result["state"]["integration"]["overlays"][0]["uid"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            invoke_session(
                &mut session,
                "integration_overlay",
                json!({"operation": "background", "uid": bg_uid})
            )
            .result["ok"],
            true
        );
        assert_eq!(
            invoke_session(
                &mut session,
                "integration_overlay",
                json!({"operation": "update", "uid": bg_uid, "scale": 2.0, "offset": 5.0})
            )
            .result["ok"],
            true
        );

        let revision_before = session.revision;
        let reply = invoke_session(&mut session, "integration_glassure_patterns", json!({}));
        assert_eq!(reply.result["ok"], true, "{}", reply.result);
        assert_eq!(session.revision, revision_before);
        assert_eq!(session.patterns.unit, "d_A");
        assert_eq!(reply.result["backgroundKind"], "overlay1d");
        assert_eq!(reply.result["backgroundName"], "bg_d");
        assert_eq!(reply.result["backgroundScale"], 2.0);
        assert_eq!(reply.result["hasMultipleBackgrounds"], false);
        assert!((reply.result["wavelengthAngstrom"].as_f64().unwrap() - 0.31).abs() < 1e-12);

        let tau = std::f64::consts::TAU;
        let expected_q = vec![tau / 4.0, tau / 2.0, tau / 1.0];
        let unsub_q: Vec<f64> = reply.result["unsubtractedSample"]["q"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let unsub_y: Vec<f64> = reply.result["unsubtractedSample"]["intensity"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let sub_y: Vec<f64> = reply.result["sample"]["intensity"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let bg_q: Vec<f64> = reply.result["background"]["q"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let bg_y: Vec<f64> = reply.result["background"]["intensity"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(unsub_q, expected_q);
        assert_eq!(bg_q, expected_q);
        assert_eq!(unsub_y, vec![60.0, 80.0, 100.0]);
        assert_eq!(bg_y, vec![30.0, 20.0, 10.0]);
        assert_eq!(sub_y, vec![-5.0, 35.0, 75.0]);

        // High-Q imported pattern (Q_max > 4pi/lambda) omits mismatched calibration wavelength.
        let high_q_path = dir.join("synchrotron_high_q.xy");
        std::fs::write(&high_q_path, "1.0 10.0\n20.0 5.0\n50.0 2.0\n").unwrap();
        let cu_poni = temp.path().join("cu.poni");
        std::fs::write(
            &cu_poni,
            "PixelSize1: 0.0001\nPixelSize2: 0.0001\nDistance: 0.2\nPoni1: 0.01\nPoni2: 0.01\nRot1: 0\nRot2: 0\nRot3: 0\nWavelength: 1.5406e-10\n",
        )
        .unwrap();
        assert_eq!(
            invoke_session(&mut session, "open_calibration", json!({"path": cu_poni})).result["ok"],
            true
        );
        assert_eq!(
            invoke_session(
                &mut session,
                "integration_settings",
                json!({"unit": "q_A^-1"})
            )
            .result["ok"],
            true
        );
        assert_eq!(
            invoke_session(
                &mut session,
                "integration_open_pattern",
                json!({"path": high_q_path})
            )
            .result["ok"],
            true
        );
        let high_q_reply = invoke_session(&mut session, "integration_glassure_patterns", json!({}));
        assert_eq!(high_q_reply.result["ok"], true, "{}", high_q_reply.result);
        assert!(high_q_reply.result["wavelengthAngstrom"].is_null());
    }

    #[test]
    fn batch_glassure_profiles_validates_wavelength_backgrounds_nan_and_chunks_f64le() {
        let mut session = Session::new(PathBuf::new());
        // Stored q_A^-1 series without recorded wavelength exports cleanly with null wavelengthAngstrom.
        session.batch = Some(
            Series::new(
                vec![1.0, 2.0, 4.0],
                vec![10.125, 20.25, 30.5, 40.75, 50.125, 60.25],
                "q_A^-1".into(),
                None,
                vec![
                    Entry {
                        path: "/data/scan.h5".into(),
                        frame: 0,
                    },
                    Entry {
                        path: "/data/scan.h5".into(),
                        frame: 1,
                    },
                ],
                vec!["/data/scan.h5".into()],
                2,
            )
            .unwrap(),
        );
        let no_wl = invoke_session(&mut session, "batch_glassure_profiles", json!({}));
        assert_eq!(no_wl.result["ok"], true, "{}", no_wl.result);
        assert!(no_wl.result["wavelengthAngstrom"].is_null());
        assert_eq!(no_wl.result["batchBackgroundApplied"], false);
        assert_eq!(no_wl.result["normalized"], false);

        // Stored 2th_deg series without wavelength fails even if session is calibrated.
        session.settings.calibrated = true;
        session.settings.geometry.wavelength = 0.4e-10;
        session.batch = Some(
            Series::new(
                vec![5.0, 10.0, 15.0],
                vec![1.0, 2.0, 3.0],
                "2th_deg".into(),
                None,
                vec![Entry {
                    path: String::new(),
                    frame: 0,
                }],
                vec![],
                1,
            )
            .unwrap(),
        );
        let tth_missing = invoke_session(&mut session, "batch_glassure_profiles", json!({}));
        assert_eq!(tth_missing.result["ok"], false);
        assert_eq!(
            tth_missing.result["error"],
            "This stored batch has no recorded wavelength for angular conversion."
        );

        // Non-finite intensity in HDF5/stored batch must be rejected rather than packed into f64le.
        session.batch = Some(
            Series::new(
                vec![1.0, 2.0, 4.0],
                vec![10.0, f64::NAN, 30.0],
                "q_A^-1".into(),
                None,
                vec![Entry {
                    path: String::new(),
                    frame: 0,
                }],
                vec![],
                1,
            )
            .unwrap(),
        );
        let nan_err = invoke_session(&mut session, "batch_glassure_profiles", json!({}));
        assert_eq!(nan_err.result["ok"], false);
        assert!(
            nan_err.result["error"]
                .as_str()
                .unwrap()
                .contains("non-finite")
        );

        // Calibrated d_A series converts to ascending q_A^-1 with reversed intensity order,
        // and respects batch_background subtraction/cut + normalized flags.
        let mut s = Series::new(
            vec![1.0, 2.0, 4.0],
            vec![
                1.1111111111111112,
                2.2222222222222223,
                3.3333333333333335,
                4.444444444444445,
                5.555555555555555,
                6.666666666666667,
                7.777777777777778,
                8.888888888888888,
                9.999999999999998,
            ],
            "d_A".into(),
            Some(0.4e-10),
            vec![
                Entry {
                    path: "/data/scan.h5".into(),
                    frame: 0,
                },
                Entry {
                    path: "/data/scan.h5".into(),
                    frame: 1,
                },
                Entry {
                    path: "/data/scan.h5".into(),
                    frame: 2,
                },
            ],
            vec!["/data/scan.h5".into()],
            3,
        )
        .unwrap();
        s.raw_background = Some(Arc::new(vec![0.5; 9]));
        s.background = Some(Arc::new(vec![0.5; 9]));
        s.configure_batch_background(&json!({"subtract": true}))
            .unwrap();
        session.batch = Some(s);

        let chunk = invoke_session(
            &mut session,
            "batch_glassure_profiles",
            json!({"start_index": 1, "count": 1}),
        );
        assert_eq!(chunk.result["ok"], true, "{}", chunk.result);
        assert_eq!(chunk.result["startIndex"], 1);
        assert_eq!(chunk.result["totalFrames"], 3);
        assert_eq!(chunk.result["hasMore"], true);
        assert_eq!(chunk.result["batchBackgroundApplied"], true);
        assert_eq!(chunk.result["normalized"], false);
        assert!((chunk.result["wavelengthAngstrom"].as_f64().unwrap() - 0.4).abs() < 1e-12);
        let tau = std::f64::consts::TAU;
        let q: Vec<f64> = chunk.result["q"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(q, vec![tau / 4.0, tau / 2.0, tau]);
        let frame = &chunk.result["frames"][0];
        assert_eq!(frame["name"], "scan_00001");
        assert_eq!(
            decode_packed_f64(&chunk, &frame["intensity"]),
            vec![
                6.666666666666667 - 0.5,
                5.555555555555555 - 0.5,
                4.444444444444445 - 0.5
            ]
        );

        let unsub_chunk = invoke_session(
            &mut session,
            "batch_glassure_profiles",
            json!({"start_index": 1, "count": 1, "apply_batch_background": false}),
        );
        assert_eq!(unsub_chunk.result["ok"], true);
        assert_eq!(unsub_chunk.result["batchBackgroundApplied"], false);
        assert_eq!(
            decode_packed_f64(&unsub_chunk, &unsub_chunk.result["frames"][0]["intensity"]),
            vec![6.666666666666667, 5.555555555555555, 4.444444444444445]
        );

        let both = invoke_session(
            &mut session,
            "batch_glassure_profiles",
            json!({"start_index": 0, "startIndex": 1}),
        );
        assert_eq!(both.result["ok"], false);
        let mixed = invoke_session(
            &mut session,
            "batch_glassure_profiles",
            json!({"indices": [0, 2], "count": 1}),
        );
        assert_eq!(mixed.result["ok"], false);
    }

    #[cfg(feature = "dioptrin")]
    #[test]
    fn combined_glassure_name_uses_shared_euxfel_run_number() {
        let raw_r95 = Path::new("/gpfs/exfel/exp/HED/202601/p011658/raw/r0095");
        let proc_r95 = Path::new("/gpfs/exfel/exp/HED/202601/p011658/proc/r0095");
        assert_eq!(
            combined_glassure_name(&[raw_r95, proc_r95], None),
            "r0095_combined"
        );
        assert_eq!(
            combined_glassure_name(&[raw_r95, proc_r95], Some(3)),
            "r0095_00003_combined"
        );

        let raw_avg = Path::new("/gpfs/exfel/exp/HED/202601/p011658/raw/r0095_avg");
        let proc_avg = Path::new("/gpfs/exfel/exp/HED/202601/p011658/proc/r0095_avg");
        assert_eq!(
            combined_glassure_name(&[raw_avg, proc_avg], None),
            "r0095_avg_combined"
        );

        // Display label fallback
        let lbl_a = Path::new("p011658 / r0123 (raw)");
        let lbl_b = Path::new("p011658 / r0123 (proc)");
        assert_eq!(
            combined_glassure_name(&[lbl_a, lbl_b], None),
            "r0123_combined"
        );

        // Different runs fall back to generic combined label
        let raw_r96 = Path::new("/gpfs/exfel/exp/HED/202601/p011658/raw/r0096");
        assert_eq!(
            combined_glassure_name(&[raw_r95, raw_r96], None),
            "Combined (2 detectors)"
        );

        // Different proposals fall back to generic combined label
        let other_prop = Path::new("/gpfs/exfel/exp/HED/202601/p007316/raw/r0095");
        assert_eq!(
            combined_glassure_name(&[raw_r95, other_prop], None),
            "Combined (2 detectors)"
        );

        // Non-EuXFEL paths (even containing p####/r#### segments) fall back to generic combined label
        let local_a = Path::new("/tmp/img_a.npy");
        let local_b = Path::new("/tmp/img_b.npy");
        assert_eq!(
            combined_glassure_name(&[local_a, local_b], None),
            "Combined (2 detectors)"
        );
        let local_pr_a = Path::new("/data/p1234/r0095/det_a.tif");
        let local_pr_b = Path::new("/data/p1234/r0095/det_b.tif");
        assert_eq!(
            combined_glassure_name(&[local_pr_a, local_pr_b], None),
            "Combined (2 detectors)"
        );

        // One path with proposal and one without must not merge
        let no_prop = Path::new("/gpfs/exfel/scratch/r0095");
        assert_eq!(
            combined_glassure_name(&[raw_r95, no_prop], None),
            "Combined (2 detectors)"
        );
    }
}
