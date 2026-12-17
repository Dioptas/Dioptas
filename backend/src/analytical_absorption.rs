//! Existing cBN/plate/slab formulas and detector-mounted curved window absorption.
use crate::{control::Control, geometry::Geometry};
use rayon::prelude::*;
use serde_json::Value;

type Kernel = Box<dyn Fn(f64, f64) -> f64 + Sync>;
fn kernel(kind: &str, p: &Value) -> Result<Kernel, String> {
    let n = |key: &str| p[key].as_f64().unwrap();
    if kind == "plate" || kind == "slab" {
        let thickness = n("thickness");
        let mu = n("absorption_coefficient");
        let tilt = n(&format!("{kind}_tilt")).to_radians();
        let rotation = n(&format!("{kind}_rotation")).to_radians();
        let (tilt_cos, tilt_sin) = (tilt.cos(), tilt.sin());
        let incident = mu / tilt_cos.abs().max(1e-10);
        let slab = kind == "slab";
        Ok(Box::new(move |tth, azi| {
            if thickness == 0.0 || mu == 0.0 {
                return 1.0;
            }
            let cosine = (tilt_cos * tth.cos() + tilt_sin * tth.sin() * (azi - rotation).cos())
                .abs()
                .max(1e-10);
            let outgoing = mu / cosine;
            if !slab {
                return (-outgoing * thickness).exp();
            }
            let difference = (outgoing - incident).abs() * thickness;
            let ratio = if difference == 0.0 {
                1.0
            } else {
                -(-difference).exp_m1() / difference
            };
            thickness * (-incident.min(outgoing) * thickness).exp() * ratio
        }))
    } else if kind == "cbn" {
        let diam = n("diamond_thickness");
        let ds = n("seat_thickness");
        let (radius1, radius2) = (n("small_cbn_seat_radius"), n("large_cbn_seat_radius"));
        let tilt = -n("tilt").to_radians();
        let rotation = n("tilt_rotation").to_radians() + std::f64::consts::FRAC_PI_2;
        let (tilt_cos, tilt_sin) = (tilt.cos(), tilt.sin());
        let (rotation_cos, rotation_sin) = (rotation.cos(), rotation.sin());
        let offset = n("center_offset");
        let angle = n("center_offset_angle").to_radians();
        let diamond_abs_length = n("diamond_abs_length");
        let cbn_abs_length = n("cbn_abs_length");
        let boundaries = ((radius1 / diam).atan(), (radius2 / (diam + ds)).atan());
        let alpha0 = std::f64::consts::FRAC_PI_2 - ((radius2 - radius1) / ds).atan();
        Ok(Box::new(move |tth, azi| {
            let (mut r1, mut r2) = (radius1, radius2);
            if offset != 0.0 {
                let beta = azi
                    - (offset * (std::f64::consts::PI - (azi + angle)).sin() / r1).asin()
                    + angle;
                r1 = (r1 * r1 + offset * offset - 2.0 * r1 * offset * beta.cos()).sqrt();
                r2 = (r2 * r2 + offset * offset - 2.0 * r2 * offset * beta.cos()).sqrt();
            }
            let dot = tilt_cos * tth.cos() + rotation_sin * tilt_sin * azi.cos() * tth.sin()
                - rotation_cos * tilt_sin * azi.sin() * tth.sin();
            let tt = dot.clamp(-1.0, 1.0).acos();
            let (ts1, ts2) = if offset == 0. {
                boundaries
            } else {
                ((r1 / diam).atan(), (r2 / (diam + ds)).atan())
            };
            let seat = if tt >= ts2 {
                ds / tt.cos()
            } else if tt > ts1 && tt < ts2 {
                let alpha = if offset == 0. {
                    alpha0
                } else {
                    std::f64::consts::FRAC_PI_2 - ((r2 - r1) / ds).atan()
                };
                let gamma = std::f64::consts::PI - (alpha + tt + std::f64::consts::FRAC_PI_2);
                (diam * tt.tan() - r1) * alpha.sin() / gamma.sin()
            } else {
                0.0
            };
            (-diam / tt.cos() / diamond_abs_length).exp() * (-seat / cbn_abs_length).exp()
        }))
    } else {
        Err("Unsupported analytical correction.".into())
    }
}

pub(crate) fn build(
    kind: &str,
    p: &Value,
    tth: &[f64],
    azi: &[f64],
    control: &Control,
) -> Result<Vec<f64>, String> {
    let kernel = kernel(kind, p)?;
    let mut values = vec![0.; tth.len()];
    crate::worker_pool::install(|| {
        values
            .par_chunks_mut(16384)
            .enumerate()
            .try_for_each(|(chunk, out)| {
                control.check()?;
                let start = chunk * 16384;
                for (j, value) in out.iter_mut().enumerate() {
                    *value = kernel(tth[start + j], azi[start + j]);
                    if !value.is_finite() || *value <= 0. {
                        return Err(
                            "Correction is not finite and positive across this detector."
                                .to_string(),
                        );
                    }
                }
                Ok(())
            })
    })?;
    Ok(values)
}

/// Physical front-most normal offset and active-area midpoint `[z, y, x]` in metres
/// in the calibrated detector frame.
fn detector_window_anchor(
    native: &dioptrin::geometry::Geometry,
    geometry: &Geometry,
    shape: [usize; 2],
) -> [f64; 3] {
    let [rows, cols] = shape;
    let Some(detector) = native.detector() else {
        return [
            0.0,
            0.5 * rows as f64 * geometry.pixel1,
            0.5 * cols as f64 * geometry.pixel2,
        ];
    };
    let [z_min, y_min, y_max, x_min, x_max] = if detector.is_flat() {
        let mut bounds = [
            0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut visit = |row: usize, col: usize| {
            for [_, y, x] in detector.corners(shape, row, col) {
                bounds[1] = bounds[1].min(y);
                bounds[2] = bounds[2].max(y);
                bounds[3] = bounds[3].min(x);
                bounds[4] = bounds[4].max(x);
            }
        };
        for col in 0..cols {
            visit(0, col);
            if rows > 1 {
                visit(rows - 1, col);
            }
        }
        for row in 1..rows.saturating_sub(1) {
            visit(row, 0);
            if cols > 1 {
                visit(row, cols - 1);
            }
        }
        bounds
    } else {
        crate::worker_pool::install(|| {
            (0..rows)
                .into_par_iter()
                .map(|row| {
                    let mut b = [
                        f64::INFINITY,
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                    ];
                    for col in 0..cols {
                        for [z, y, x] in detector.corners(shape, row, col) {
                            b[0] = b[0].min(z);
                            b[1] = b[1].min(y);
                            b[2] = b[2].max(y);
                            b[3] = b[3].min(x);
                            b[4] = b[4].max(x);
                        }
                    }
                    b
                })
                .reduce(
                    || {
                        [
                            f64::INFINITY,
                            f64::INFINITY,
                            f64::NEG_INFINITY,
                            f64::INFINITY,
                            f64::NEG_INFINITY,
                        ]
                    },
                    |a, b| {
                        [
                            a[0].min(b[0]),
                            a[1].min(b[1]),
                            a[2].max(b[2]),
                            a[3].min(b[3]),
                            a[4].max(b[4]),
                        ]
                    },
                )
        })
    };
    [z_min, 0.5 * (y_min + y_max), 0.5 * (x_min + x_max)]
}

/// Front-most calibrated sample-to-detector plane distance in millimetres,
/// accounting for non-flat detector `z` offsets when available.
pub(crate) fn detector_front_distance_mm(geometry: &Geometry, shape: [usize; 2]) -> f64 {
    let z_det = if shape[0] == 0 || shape[1] == 0 {
        0.0
    } else {
        geometry
            .native_geometry(shape)
            .ok()
            .map(|native| detector_window_anchor(&native, geometry, shape)[0])
            .unwrap_or(0.0)
    };
    (geometry.dist + z_det) * 1000.0
}

/// Effective geometric path length `thickness / cos(alpha)` in millimetres
/// through a detector-mounted flat or spherical-cap vacuum window.
pub(crate) fn build_window_path_mm(
    p: &Value,
    geometry: &Geometry,
    shape: [usize; 2],
    control: &Control,
) -> Result<Vec<f64>, String> {
    control.check()?;
    let n = |key: &str| {
        p[key]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("Invalid window parameter {key}."))
    };
    let thickness = n("thickness")?;
    let detector_distance = n("detector_distance")?;
    let width = n("aperture_width")?;
    let height = n("aperture_height")?;
    let corner_r = n("corner_radius")?;
    let bulge = n("bulge")?;

    if detector_distance < 0.0 {
        return Err("Window-to-detector distance must be non-negative.".into());
    }
    let half_w = 0.5 * width;
    let half_h = 0.5 * height;
    if corner_r < 0.0 || corner_r > half_w.min(half_h) {
        return Err(
            "Corner radius must not exceed half of the smaller aperture dimension (reduce corner radius first)."
                .into(),
        );
    }
    let area = 4.0 * half_w * half_h - (4.0 - std::f64::consts::PI) * corner_r * corner_r;
    let radius = (area / std::f64::consts::PI).sqrt();
    if bulge.abs() > radius {
        return Err(
            "Center bulge magnitude must not exceed the equivalent aperture radius (reduce bulge first)."
                .into(),
        );
    }
    if detector_distance + bulge < 0.0 {
        return Err(
            "Negative center bulge bows toward the detector and cannot exceed the window-to-detector distance (increase window-to-detector distance first)."
                .into(),
        );
    }

    let native = geometry.native_geometry(shape)?;
    if shape[0] == 0 || shape[1] == 0 {
        return Ok(vec![]);
    }
    let [z_det, y_det, x_det] = detector_window_anchor(&native, geometry, shape);
    let det_z_mm = (geometry.dist + z_det) * 1000.0;
    let w_rim = det_z_mm - detector_distance;
    if !w_rim.is_finite() || w_rim <= 0.0 {
        return Err(
            "Window-to-detector distance must be smaller than the calibrated detector distance."
                .into(),
        );
    }
    let apex_w = w_rim - bulge;
    if !apex_w.is_finite() || apex_w <= 0.0 {
        return Err(
            "Window apex must lie in front of the sample (reduce window-to-detector distance or center bulge)."
                .into(),
        );
    }

    if thickness == 0.0 {
        return Ok(vec![0.0; shape[0] * shape[1]]);
    }

    let u0 = (x_det - geometry.poni2) * 1000.0;
    let v0 = (y_det - geometry.poni1) * 1000.0;
    let curved = bulge.abs() > 1e-12;
    let signed_kappa = if curved {
        2.0 * bulge / (radius * radius + bulge * bulge)
    } else {
        0.0
    };
    let kappa_sq = signed_kappa * signed_kappa;
    let inner_w = half_w - corner_r;
    let inner_h = half_h - corner_r;

    let mut paths = vec![0.0; shape[0] * shape[1]];
    crate::worker_pool::install(|| {
        paths
            .par_chunks_mut(shape[1])
            .enumerate()
            .try_for_each(|(row, out)| {
                control.check()?;
                for (col, path_mm) in out.iter_mut().enumerate() {
                    let [dz, y, x] = native.detector_position(row as f64 + 0.5, col as f64 + 0.5);
                    let pu = (x - geometry.poni2) * 1000.0;
                    let pv = (y - geometry.poni1) * 1000.0;
                    let pw = (geometry.dist + dz) * 1000.0;
                    let len = (pu * pu + pv * pv + pw * pw).sqrt();
                    if !len.is_finite() || len <= 0.0 {
                        return Err(
                            "Correction is not finite and positive across this detector."
                                .to_string(),
                        );
                    }
                    let inv_len = 1.0 / len;
                    let ku = pu * inv_len;
                    let kv = pv * inv_len;
                    let kw = pw * inv_len;
                    let flat_cos = kw.abs().max(1e-10);
                    let cosine = if !curved || kw <= 0.0 {
                        flat_cos
                    } else {
                        let m = u0 * ku + v0 * kv + apex_w * kw;
                        let du = u0 - m * ku;
                        let dv = v0 - m * kv;
                        let dw = apex_w - m * kw;
                        let perp_sq = du * du + dv * dv + dw * dw;
                        let cos_alpha_sq = kw * kw - 2.0 * signed_kappa * dw - kappa_sq * perp_sq;
                        if cos_alpha_sq <= 0.0 {
                            flat_cos
                        } else {
                            let cos_alpha = cos_alpha_sq.sqrt();
                            let t_hit = m + (2.0 * dw + signed_kappa * perp_sq) / (kw + cos_alpha);
                            if t_hit > 0.0 && 1.0 + signed_kappa * (apex_w - t_hit * kw) >= -1e-12 {
                                let u = t_hit * ku - u0;
                                let v = t_hit * kv - v0;
                                let qx = (u.abs() - inner_w).max(0.0);
                                let qy = (v.abs() - inner_h).max(0.0);
                                if u.abs() <= half_w + 1e-12
                                    && v.abs() <= half_h + 1e-12
                                    && qx.hypot(qy) <= corner_r + 1e-12
                                {
                                    cos_alpha.max(1e-10)
                                } else {
                                    flat_cos
                                }
                            } else {
                                flat_cos
                            }
                        }
                    };
                    *path_mm = thickness / cosine;
                    if !path_mm.is_finite() || *path_mm < 0.0 {
                        return Err(
                            "Correction is not finite and positive across this detector."
                                .to_string(),
                        );
                    }
                }
                Ok(())
            })
    })?;
    Ok(paths)
}

/// Absorption transmission of a flat or spherical-cap vacuum window mounted
/// directly in front of the calibrated detector.
///
/// The window inherits the detector's calibrated 3D position and orientation
/// (`dist`, `poni1`, `poni2`, `rot1`, `rot2`, `rot3` and physical pixel map):
/// it is parallel to the detector plane, centered on the detector active area,
/// aligned with the detector width/height axes, and offset by
/// `detector_distance` in front of the detector along the detector normal.
/// Working in the detector frame (origin at the sample) makes the calibrated
/// rotations (`rot1`, `rot2`, `rot3`) cancel out identically for both rays and
/// the window surface.
pub(crate) fn build_window(
    p: &Value,
    geometry: &Geometry,
    shape: [usize; 2],
    control: &Control,
) -> Result<Vec<f64>, String> {
    let mu = p["absorption_coefficient"]
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| "Invalid window parameter absorption_coefficient.".to_string())?;
    let paths = build_window_path_mm(p, geometry, shape, control)?;
    if mu == 0.0 || paths.iter().all(|&d| d == 0.0) {
        return Ok(vec![1.0; shape[0] * shape[1]]);
    }
    let mut values = paths;
    crate::worker_pool::install(|| {
        values
            .par_chunks_mut(16384)
            .try_for_each(|out| -> Result<(), String> {
                control.check()?;
                for value in out {
                    let outgoing_thickness = mu * *value;
                    *value = (-outgoing_thickness).max(-30.0).exp();
                    if !value.is_finite() || *value <= 0.0 {
                        return Err(
                            "Correction is not finite and positive across this detector."
                                .to_string(),
                        );
                    }
                }
                Ok(())
            })
    })?;
    Ok(values)
}
