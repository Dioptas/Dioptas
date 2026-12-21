//! Native 2D isotropic sample X-ray fluorescence model and subtraction weights.
//!
//! Models multi-shell, multi-line X-ray fluorescence from XrayDB (Elam photoabsorption,
//! edge jump-ratio cascade, fluorescence yields, line branching ratios, and
//! Waasmaier–Kirfel + polarized Klein–Nishina reference scattering), transported in 2D
//! through the tilted sample slab (transmission and reflection), any active downstream
//! cBN seat, plate, or curved detector window, and active detector sensor stopping power
//! at each emission energy `E_l` vs incident energy `E_0`.

use crate::{control::Control, geometry::Geometry};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const HC_EV_M: f64 = 6.626_070_15e-34 * 299_792_458.0 / 1.602_176_634e-19;
const ELECTRON_REST_EV: f64 = 510_998.950_00;
/// `N_A * r_e^2` in `cm^2 / mol / sr`.
const NA_RE2_CM2_PER_MOL: f64 = 6.022_140_76e23 * 2.817_940_326_2e-13 * 2.817_940_326_2e-13;
/// Power-law attenuation scaling `(E_0 / E_l)^MANUAL_ATTENUATION_EXP` for manual-mode
/// low-Z windows/plates/cBN and sensor absorption lengths when no explicit formula is active.
const MANUAL_ATTENUATION_EXP: f64 = 2.85;
/// Minimum fluorescence photon energy (eV) propagated out of the sample environment.
const MIN_PROPAGATED_LINE_EV: f64 = 500.0;

pub(crate) struct Template {
    /// Scaled expected fluorescence counts template `scale * T_fluor[p]`.
    pub fluor_scaled: Arc<Vec<f64>>,
    /// Total expected counts template `T_scat[p] + scale * T_fluor[p]`.
    pub total: Arc<Vec<f64>>,
    /// Estimated pixelwise fluorescence signal fraction `fluor_scaled[p] / max(total[p], 1e-30)`.
    pub fraction: Arc<Vec<f64>>,
}

#[derive(Clone)]
struct Cached {
    key: Value,
    geometry: Geometry,
    shape: [usize; 2],
    template: Arc<Template>,
}

#[derive(Clone, Default)]
pub(crate) struct Maps(Arc<Mutex<Option<Cached>>>);

impl Maps {
    pub fn bytes(&self) -> usize {
        self.0.lock().unwrap().as_ref().map_or(0, |c| {
            (c.template.fluor_scaled.len() + c.template.total.len() + c.template.fraction.len()) * 8
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get(
        &self,
        key: &Value,
        corrections: &Value,
        geometry: &Geometry,
        shape: [usize; 2],
        polarization: f64,
        tth: &[f64],
        azi: &[f64],
        control: &Control,
    ) -> Result<Arc<Template>, String> {
        control.check()?;
        if let Some(c) = self.0.lock().unwrap().as_ref()
            && c.key == *key
            && c.geometry == *geometry
            && c.shape == shape
        {
            return Ok(c.template.clone());
        }
        let built = Arc::new(build_template(
            corrections,
            geometry,
            shape,
            polarization,
            tth,
            azi,
            control,
        )?);
        control.check()?;
        *self.0.lock().unwrap() = Some(Cached {
            key: key.clone(),
            geometry: geometry.clone(),
            shape,
            template: built.clone(),
        });
        Ok(built)
    }
}

pub(crate) fn provenance() -> Value {
    json!({"model": "isotropic-xraydb-2d-v1"})
}

pub(crate) type SubtractionWeights = (Arc<Vec<f64>>, Arc<Vec<u8>>);

/// Precompute `(weights, active)` for linear, mask-safe, flux-normalized 2D subtraction:
/// `I_corr[p] = I[p] - (sum_{q: active[q] != 0} I[q]) * weights[p]`.
pub(crate) fn normalized_subtraction(
    template: &Template,
    mask: Option<&[u8]>,
) -> Option<SubtractionWeights> {
    let n = template.total.len();
    if n == 0 || template.fluor_scaled.iter().all(|&v| v == 0.0) {
        return None;
    }
    let mut active = vec![0u8; n];
    let mut denom = 0.0_f64;
    for (i, (&tot, act)) in template.total.iter().zip(&mut active).enumerate() {
        let unmasked = mask.is_none_or(|m| m.get(i).copied().unwrap_or(0) == 0);
        if unmasked && tot.is_finite() && tot > 0.0 {
            *act = 1;
            denom += tot;
        }
    }
    if !denom.is_finite() || denom <= 0.0 {
        return None;
    }
    let inv_denom = 1.0 / denom;
    let weights: Vec<f64> = template
        .fluor_scaled
        .iter()
        .map(|&f| f * inv_denom)
        .collect();
    Some((Arc::new(weights), Arc::new(active)))
}

struct ElementScatter {
    symbol: &'static str,
    atomic_fraction: f64,
    z: f64,
}

struct EmissionLine {
    /// Energy-weighted differential fluorescence yield per unit scatter cross-section unit.
    yield_weighted: f64,
    /// Sample linear attenuation coefficient at `E_l` (`mm^-1`).
    mu_sample_mm: f64,
    /// Downstream detector window linear attenuation coefficient at `E_l` (`mm^-1`), if active.
    mu_window_mm: f64,
    /// Downstream plate linear attenuation coefficient at `E_l` (`mm^-1`), if active.
    mu_plate_mm: f64,
    /// Optical-depth multiplier `(E_0 / E_l)^exp` for active cBN seat attenuation.
    cbn_depth_factor: f64,
    /// Sensor normal optical depth `d_det / lambda_det(E_l)` at `E_l`, if `oiadac` is active.
    sensor_depth: Option<f64>,
}

enum ScatterModel {
    Formula {
        inv_mean_molar_mass: f64,
        elements: Vec<ElementScatter>,
    },
    Manual,
}

fn resolve_formula_and_density<'a>(
    db: &xraydb::XrayDb,
    material: &'a Value,
) -> Result<(&'a str, f64), String> {
    let raw_name = material["formula"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Enter a material formula or name.".to_string())?;
    let user_density = material["density"].as_f64().unwrap_or(0.0);
    let explicit_density = (user_density > 0.0).then_some(user_density);
    if let Some(found) = db.find_material(raw_name) {
        return Ok((found.formula, explicit_density.unwrap_or(found.density)));
    }
    if let Some(d) = explicit_density {
        return Ok((raw_name, d));
    }
    if let Ok(sym) = db.symbol(raw_name)
        && let Ok(elem_density) = db.density(sym)
        && elem_density.is_finite()
        && elem_density > 0.0
    {
        return Ok((sym, elem_density));
    }
    Err(format!(
        "Material attenuation: unknown material '{raw_name}': not in the materials table, so an explicit density > 0 g/cm³ is required"
    ))
}

fn downstream_mu_at_energy(
    db: &xraydb::XrayDb,
    entry: &Value,
    e0_ev: f64,
    e_line_ev: f64,
) -> Result<f64, String> {
    if entry["enabled"] != true {
        return Ok(0.0);
    }
    if entry["material"]["mode"] == "formula" {
        let (formula, density) = resolve_formula_and_density(db, &entry["material"])?;
        let mu_cm = db
            .material_mu_at(formula, density, e_line_ev, xraydb::CrossSectionKind::Total)
            .map_err(|e| format!("Material attenuation: {e}"))?;
        Ok((mu_cm / 10.0).max(0.0))
    } else {
        let mu_e0 = entry["parameters"]["absorption_coefficient"]
            .as_f64()
            .unwrap_or(0.0)
            .max(0.0);
        Ok(mu_e0 * (e0_ev / e_line_ev).powf(MANUAL_ATTENUATION_EXP))
    }
}

/// Dimensionless slab depth-escape integral `1/d * int_0^d exp(-path_in - path_out) dz_n` in `(0, 1]`.
/// Smoothly handles optically thin `d == 0` (`1.0`), equal paths, transmission (`cos_out >= 0`),
/// and reflection/backscatter (`cos_out < 0`).
#[inline]
fn slab_escape_factor(
    thickness_mm: f64,
    mu_in_mm: f64,
    mu_out_mm: f64,
    cos_in: f64,
    cos_out_signed: f64,
) -> f64 {
    if thickness_mm <= 0.0 || (mu_in_mm <= 0.0 && mu_out_mm <= 0.0) {
        return 1.0;
    }
    let u_in = (mu_in_mm * thickness_mm) / cos_in.max(1e-6);
    if cos_out_signed >= 0.0 {
        let u_out = (mu_out_mm * thickness_mm) / cos_out_signed.max(1e-6);
        let u_min = u_in.min(u_out);
        let diff = (u_out - u_in).abs();
        let ratio = if diff <= 1e-12 {
            1.0 - 0.5 * diff
        } else {
            -(-diff).exp_m1() / diff
        };
        (-u_min).max(-80.0).exp() * ratio
    } else {
        let u_out = (mu_out_mm * thickness_mm) / (-cos_out_signed).max(1e-6);
        let u_sum = u_in + u_out;
        if u_sum <= 1e-12 {
            1.0 - 0.5 * u_sum
        } else {
            -(-u_sum).exp_m1() / u_sum
        }
    }
}

fn build_template(
    corrections: &Value,
    geometry: &Geometry,
    shape: [usize; 2],
    polarization: f64,
    tth: &[f64],
    azi: &[f64],
    control: &Control,
) -> Result<Template, String> {
    control.check()?;
    let n_pixels = shape[0] * shape[1];
    if n_pixels == 0 {
        return Ok(Template {
            fluor_scaled: Arc::new(vec![]),
            total: Arc::new(vec![]),
            fraction: Arc::new(vec![]),
        });
    }
    if tth.len() != n_pixels || azi.len() != n_pixels {
        return Err("Angular coordinate buffers do not match detector shape.".into());
    }

    let entry = &corrections["fluorescence"];
    let p = &entry["parameters"];
    let param = |key: &str| {
        p[key]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("Invalid fluorescence parameter {key}."))
    };
    let scale = param("scale")?;
    let thickness = param("thickness")?;
    let slab_tilt = param("slab_tilt")?.to_radians();
    let slab_rotation = param("slab_rotation")?.to_radians();
    let gamma = param("energy_sensitivity")?;

    if !geometry.wavelength.is_finite() || geometry.wavelength <= 0.0 {
        return Err(
            "Calibration wavelength must be positive and finite for fluorescence correction."
                .into(),
        );
    }
    let e0_ev = HC_EV_M / geometry.wavelength;
    let (elam_low, elam_high) = xraydb::XrayDb::elam_energy_range();
    if !e0_ev.is_finite() || !(elam_low..=elam_high).contains(&e0_ev) {
        return Err(format!(
            "Fluorescence correction requires photon energy from {elam_low} to {elam_high} eV; check the calibration wavelength."
        ));
    }

    let db = crate::processing::xray_db()?;

    let window_entry = &corrections["window"];
    let window_active = window_entry["enabled"] == true;
    let mu_window_e0 = if window_active {
        window_entry["parameters"]["absorption_coefficient"]
            .as_f64()
            .unwrap_or(0.0)
            .max(0.0)
    } else {
        0.0
    };
    let window_paths = if window_active {
        Some(crate::analytical_absorption::build_window_path_mm(
            &window_entry["parameters"],
            geometry,
            shape,
            control,
        )?)
    } else {
        None
    };

    let plate_entry = &corrections["plate"];
    let plate_active = plate_entry["enabled"] == true;
    let mu_plate_e0 = if plate_active {
        plate_entry["parameters"]["absorption_coefficient"]
            .as_f64()
            .unwrap_or(0.0)
            .max(0.0)
    } else {
        0.0
    };
    let (plate_thickness, plate_tilt_cos, plate_tilt_sin, plate_rot) = if plate_active {
        let pp = &plate_entry["parameters"];
        let pt = pp["plate_tilt"].as_f64().unwrap_or(0.0).to_radians();
        (
            pp["thickness"].as_f64().unwrap_or(0.0).max(0.0),
            pt.cos(),
            pt.sin(),
            pp["plate_rotation"].as_f64().unwrap_or(0.0).to_radians(),
        )
    } else {
        (0.0, 1.0, 0.0, 0.0)
    };

    let cbn_entry = &corrections["cbn"];
    let cbn_transmission_e0 = if cbn_entry["enabled"] == true {
        Some(crate::analytical_absorption::build(
            "cbn",
            &cbn_entry["parameters"],
            tth,
            azi,
            control,
        )?)
    } else {
        None
    };

    let oiadac_entry = &corrections["oiadac"];
    let sensor_depth_e0 = if oiadac_entry["enabled"] == true {
        let det_d = oiadac_entry["parameters"]["detector_thickness"]
            .as_f64()
            .unwrap_or(0.0);
        let abs_l = oiadac_entry["parameters"]["absorption_length"]
            .as_f64()
            .unwrap_or(1.0);
        let depth = det_d / abs_l;
        if !depth.is_finite() || depth <= 0.0 {
            return Err("Detector thickness and absorption length must be positive.".into());
        }
        Some(depth)
    } else {
        None
    };

    let (scatter_model, mu_sample_e0, lines) = if entry["material"]["mode"] == "formula" {
        let (formula, sample_density) = resolve_formula_and_density(db, &entry["material"])?;
        let fractions = db
            .mass_fractions(formula)
            .map_err(|e| format!("Fluorescence material: {e}"))?;
        let mu_s_e0 = db
            .material_mu_at(
                formula,
                sample_density,
                e0_ev,
                xraydb::CrossSectionKind::Total,
            )
            .map_err(|e| format!("Fluorescence material: {e}"))?
            / 10.0;

        let mut raw_moles = Vec::with_capacity(fractions.len());
        let mut total_moles = 0.0_f64;
        for (sym_str, weight_frac) in &fractions {
            if *weight_frac <= 0.0 {
                continue;
            }
            let sym = db
                .symbol(sym_str)
                .map_err(|e| format!("Fluorescence material: {e}"))?;
            let molar_mass = db
                .molar_mass(sym)
                .map_err(|e| format!("Fluorescence material: {e}"))?;
            let z = f64::from(
                db.atomic_number(sym)
                    .map_err(|e| format!("Fluorescence material: {e}"))?,
            );
            let moles = weight_frac / molar_mass;
            total_moles += moles;
            raw_moles.push((sym, *weight_frac, moles, molar_mass, z));
        }
        if !total_moles.is_finite() || total_moles <= 0.0 {
            return Err("Fluorescence material has invalid molar composition.".into());
        }

        let mut mean_molar_mass = 0.0_f64;
        let mut elements = Vec::with_capacity(raw_moles.len());
        let mut emission_lines = Vec::new();

        for (sym, weight_frac, moles, molar_mass, z) in raw_moles {
            let atomic_fraction = moles / total_moles;
            mean_molar_mass += atomic_fraction * molar_mass;
            elements.push(ElementScatter {
                symbol: sym,
                atomic_fraction,
                z,
            });

            let tau_photo_e0 = db
                .mu_elam_at(sym, e0_ev, xraydb::CrossSectionKind::Photo)
                .map_err(|e| format!("Fluorescence cross-section ({sym}): {e}"))?;
            let mut edges: Vec<(String, xraydb::XrayEdge)> = db
                .xray_edges(sym)
                .map_err(|e| format!("Fluorescence edges ({sym}): {e}"))?
                .into_iter()
                .filter(|(_, edge)| {
                    edge.energy.is_finite()
                        && edge.energy > 0.0
                        && edge.energy <= e0_ev
                        && edge.jump_ratio.is_finite()
                        && edge.jump_ratio > 1.0
                })
                .collect();
            // Deterministic descending edge-energy cascade across K -> L1..L3 -> M1..M5 -> ...
            edges.sort_by(|a, b| {
                b.1.energy
                    .total_cmp(&a.1.energy)
                    .then_with(|| a.0.cmp(&b.0))
            });

            let mut remaining = 1.0_f64;
            for (level, edge) in edges {
                let shell_fraction = remaining * (edge.jump_ratio - 1.0) / edge.jump_ratio;
                remaining /= edge.jump_ratio;
                if edge.fluorescence_yield <= 0.0 || shell_fraction <= 0.0 {
                    continue;
                }
                let mut level_lines: Vec<(String, xraydb::XrayLine)> = db
                    .xray_lines(sym, Some(&level), Some(e0_ev))
                    .map_err(|e| format!("Fluorescence lines ({sym} {level}): {e}"))?
                    .into_iter()
                    .filter(|(_, l)| l.intensity.is_finite() && l.intensity > 0.0)
                    .collect();
                if level_lines.is_empty() {
                    continue;
                }
                level_lines.sort_by(|a, b| {
                    a.1.energy
                        .total_cmp(&b.1.energy)
                        .then_with(|| a.0.cmp(&b.0))
                });
                let total_intensity: f64 = level_lines.iter().map(|(_, l)| l.intensity).sum();
                if !total_intensity.is_finite() || total_intensity <= 0.0 {
                    continue;
                }
                for (_, line) in level_lines {
                    if !line.energy.is_finite()
                        || line.energy < MIN_PROPAGATED_LINE_EV
                        || line.energy > e0_ev
                    {
                        continue;
                    }
                    let branch = line.intensity / total_intensity;
                    let dsigma_fl = (weight_frac
                        * tau_photo_e0
                        * shell_fraction
                        * edge.fluorescence_yield
                        * branch)
                        / (4.0 * std::f64::consts::PI);
                    let energy_weight = (line.energy / e0_ev).powf(gamma);
                    let yield_weighted = dsigma_fl * energy_weight;
                    if !yield_weighted.is_finite() || yield_weighted <= 0.0 {
                        continue;
                    }
                    let mu_sample_mm = db
                        .material_mu_at(
                            formula,
                            sample_density,
                            line.energy,
                            xraydb::CrossSectionKind::Total,
                        )
                        .map_err(|e| format!("Fluorescence sample attenuation: {e}"))?
                        / 10.0;
                    let mu_window_mm =
                        downstream_mu_at_energy(db, window_entry, e0_ev, line.energy)?;
                    let mu_plate_mm = downstream_mu_at_energy(db, plate_entry, e0_ev, line.energy)?;
                    let ratio_pow = (e0_ev / line.energy).powf(MANUAL_ATTENUATION_EXP);
                    let sensor_depth = sensor_depth_e0.map(|d0| d0 * ratio_pow);
                    emission_lines.push(EmissionLine {
                        yield_weighted,
                        mu_sample_mm: mu_sample_mm.max(0.0),
                        mu_window_mm,
                        mu_plate_mm,
                        cbn_depth_factor: ratio_pow,
                        sensor_depth,
                    });
                }
            }
        }

        (
            ScatterModel::Formula {
                inv_mean_molar_mass: 1.0 / mean_molar_mass,
                elements,
            },
            mu_s_e0.max(0.0),
            emission_lines,
        )
    } else {
        let mu_s_e0 = param("absorption_coefficient")?.max(0.0);
        let mu_s_line = param("emission_absorption_coefficient")?.max(0.0);
        let e_line_ev = param("emission_energy")? * 1000.0;
        let ratio = param("fluorescence_ratio")?.max(0.0);
        let mut emission_lines = Vec::new();
        if ratio > 0.0 && e_line_ev >= MIN_PROPAGATED_LINE_EV && e_line_ev <= e0_ev {
            let energy_weight = (e_line_ev / e0_ev).powf(gamma);
            let mu_window_mm = downstream_mu_at_energy(db, window_entry, e0_ev, e_line_ev)?;
            let mu_plate_mm = downstream_mu_at_energy(db, plate_entry, e0_ev, e_line_ev)?;
            let ratio_pow = (e0_ev / e_line_ev).powf(MANUAL_ATTENUATION_EXP);
            let sensor_depth = sensor_depth_e0.map(|d0| d0 * ratio_pow);
            emission_lines.push(EmissionLine {
                yield_weighted: ratio * energy_weight,
                mu_sample_mm: mu_s_line,
                mu_window_mm,
                mu_plate_mm,
                cbn_depth_factor: ratio_pow,
                sensor_depth,
            });
        }
        (ScatterModel::Manual, mu_s_e0, emission_lines)
    };

    let native = geometry.native_geometry(shape)?;
    let pol_factors = native.calc_polarization(polarization.clamp(-1.0, 1.0), tth, azi);
    let mapped_detector = native
        .detector()
        .filter(|d| !matches!(d.map, dioptrin::detector::PixelMap::Uniform));
    let uniform_pixel_area = geometry.pixel1 * geometry.pixel2;
    let lambda_angstrom = geometry.wavelength * 1e10;
    let alpha_kn = e0_ev / ELECTRON_REST_EV;
    let (slab_tilt_cos, slab_tilt_sin) = (slab_tilt.cos(), slab_tilt.sin());
    let slab_cos_in = slab_tilt_cos.abs().max(1e-6);

    let mut fluor_scaled = vec![0.0; n_pixels];
    let mut total = vec![0.0; n_pixels];
    let mut fraction = vec![0.0; n_pixels];

    let cols = shape[1];
    crate::worker_pool::install(|| {
        fluor_scaled
            .par_chunks_mut(cols)
            .zip(total.par_chunks_mut(cols))
            .zip(fraction.par_chunks_mut(cols))
            .enumerate()
            .try_for_each(
                |(row, ((fl_row, tot_row), frac_row))| -> Result<(), String> {
                    control.check()?;
                    let row_offset = row * cols;
                    for col in 0..cols {
                        let idx = row_offset + col;
                        let tth_p = tth[idx];
                        let azi_p = azi[idx];
                        let p_pol = pol_factors[idx].max(0.0);

                        let [z, y, x] =
                            native.detector_position(row as f64 + 0.5, col as f64 + 0.5);
                        let ray = [geometry.dist + z, y - geometry.poni1, x - geometry.poni2];
                        let dist_sq = ray[0] * ray[0] + ray[1] * ray[1] + ray[2] * ray[2];
                        let distance = dist_sq.sqrt();
                        if !distance.is_finite() || distance <= 0.0 {
                            return Err(
                            "Fluorescence correction requires positive sample-to-pixel distances."
                                .into(),
                        );
                        }
                        let (pixel_area, cos_det) = if let Some(detector) = mapped_detector {
                            let corners = detector.corners(shape, row, col);
                            let a: [f64; 3] =
                                std::array::from_fn(|k| corners[2][k] - corners[0][k]);
                            let b: [f64; 3] =
                                std::array::from_fn(|k| corners[3][k] - corners[1][k]);
                            let n = [
                                a[1] * b[2] - a[2] * b[1],
                                a[2] * b[0] - a[0] * b[2],
                                a[0] * b[1] - a[1] * b[0],
                            ];
                            let n_norm = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                            if !n_norm.is_finite() || n_norm <= 0.0 {
                                (
                                    uniform_pixel_area,
                                    (ray[0].abs() / distance).clamp(1e-10, 1.0),
                                )
                            } else {
                                let dot = (n[0] * ray[0] + n[1] * ray[1] + n[2] * ray[2]).abs();
                                (0.5 * n_norm, (dot / (n_norm * distance)).clamp(1e-10, 1.0))
                            }
                        } else {
                            (
                                uniform_pixel_area,
                                (ray[0].abs() / distance).clamp(1e-10, 1.0),
                            )
                        };
                        let solid_angle = pixel_area * cos_det / dist_sq;

                        let (sin_tth, cos_tth) = tth_p.sin_cos();
                        let p_kn = 1.0 / (1.0 + alpha_kn * (1.0 - cos_tth));
                        let kn_depol = 0.5 * (p_kn - 1.0) * (p_kn - 1.0) / p_kn;
                        let kn_factor = p_kn.powf(2.0 + gamma) * (p_pol + kn_depol);

                        let dsigma_scat = match &scatter_model {
                            ScatterModel::Formula {
                                inv_mean_molar_mass,
                                elements,
                            } => {
                                let s_q = ((0.5 * tth_p).sin() / lambda_angstrom).clamp(0.0, 6.0);
                                let mut sum_eu = 0.0_f64;
                                for el in elements {
                                    let f0 = db
                                        .f0_at(el.symbol, s_q)
                                        .unwrap_or_else(|_| el.z / (1.0 + 0.25 * s_q * s_q))
                                        .clamp(0.0, el.z);
                                    let f0_sq = f0 * f0;
                                    let s_inc = (el.z - f0_sq / el.z.max(1.0)).max(0.0);
                                    sum_eu +=
                                        el.atomic_fraction * (p_pol * f0_sq + s_inc * kn_factor);
                                }
                                NA_RE2_CM2_PER_MOL * inv_mean_molar_mass * sum_eu
                            }
                            ScatterModel::Manual => kn_factor,
                        };

                        let cos_out_slab = slab_tilt_cos * cos_tth
                            + slab_tilt_sin * sin_tth * (azi_p - slab_rotation).cos();
                        let win_path_mm = window_paths.as_ref().map_or(0.0, |w| w[idx]);
                        let plate_path_mm = if plate_active && plate_thickness > 0.0 {
                            let cos_plate = (plate_tilt_cos * cos_tth
                                + plate_tilt_sin * sin_tth * (azi_p - plate_rot).cos())
                            .abs()
                            .max(1e-10);
                            plate_thickness / cos_plate
                        } else {
                            0.0
                        };
                        let ln_cbn_e0 = cbn_transmission_e0
                            .as_ref()
                            .map_or(0.0, |c| c[idx].max(1e-30).ln().min(0.0));

                        let slab_e0 = slab_escape_factor(
                            thickness,
                            mu_sample_e0,
                            mu_sample_e0,
                            slab_cos_in,
                            cos_out_slab,
                        );
                        let win_e0 = if win_path_mm > 0.0 && mu_window_e0 > 0.0 {
                            (-mu_window_e0 * win_path_mm).max(-60.0).exp()
                        } else {
                            1.0
                        };
                        let plate_e0 = if plate_path_mm > 0.0 && mu_plate_e0 > 0.0 {
                            (-mu_plate_e0 * plate_path_mm).max(-60.0).exp()
                        } else {
                            1.0
                        };
                        let cbn_e0 = if ln_cbn_e0 < 0.0 {
                            ln_cbn_e0.max(-60.0).exp()
                        } else {
                            1.0
                        };
                        let det_e0 = sensor_depth_e0.map_or(1.0, |d0| -(-d0 / cos_det).exp_m1());
                        let t_scat = solid_angle
                            * dsigma_scat
                            * slab_e0
                            * win_e0
                            * plate_e0
                            * cbn_e0
                            * det_e0;

                        let mut t_fluor_unscaled = 0.0_f64;
                        if scale > 0.0 && !lines.is_empty() {
                            for line in &lines {
                                let slab_fl = slab_escape_factor(
                                    thickness,
                                    mu_sample_e0,
                                    line.mu_sample_mm,
                                    slab_cos_in,
                                    cos_out_slab,
                                );
                                let win_fl = if win_path_mm > 0.0 && line.mu_window_mm > 0.0 {
                                    (-line.mu_window_mm * win_path_mm).max(-60.0).exp()
                                } else {
                                    1.0
                                };
                                let plate_fl = if plate_path_mm > 0.0 && line.mu_plate_mm > 0.0 {
                                    (-line.mu_plate_mm * plate_path_mm).max(-60.0).exp()
                                } else {
                                    1.0
                                };
                                let cbn_fl = if ln_cbn_e0 < 0.0 {
                                    (ln_cbn_e0 * line.cbn_depth_factor).max(-60.0).exp()
                                } else {
                                    1.0
                                };
                                let det_fl = line
                                    .sensor_depth
                                    .map_or(1.0, |dl| -(-dl / cos_det).exp_m1());
                                t_fluor_unscaled += solid_angle
                                    * line.yield_weighted
                                    * slab_fl
                                    * win_fl
                                    * plate_fl
                                    * cbn_fl
                                    * det_fl;
                            }
                        }

                        let fl_scaled = (scale * t_fluor_unscaled).max(0.0);
                        let tot = t_scat.max(0.0) + fl_scaled;
                        let frac = if tot > 1e-30 {
                            (fl_scaled / tot).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        if !fl_scaled.is_finite() || !tot.is_finite() || !frac.is_finite() {
                            return Err(
                                "Fluorescence correction produced non-finite pixel weights.".into(),
                            );
                        }
                        fl_row[col] = fl_scaled;
                        tot_row[col] = tot;
                        frac_row[col] = frac;
                    }
                    Ok(())
                },
            )
    })?;

    Ok(Template {
        fluor_scaled: Arc::new(fluor_scaled),
        total: Arc::new(total),
        fraction: Arc::new(fraction),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{image::Image, processing::Processing, protocol::Request, session::Session};
    use std::path::PathBuf;

    fn sample_geometry(energy_kev: f64) -> Geometry {
        Geometry {
            dist: 0.16,
            poni1: 0.015,
            poni2: 0.020,
            rot1: 0.05,
            rot2: -0.04,
            rot3: 1.57,
            pixel1: 0.002,
            pixel2: 0.002,
            wavelength: HC_EV_M / (energy_kev * 1000.0),
            ..Default::default()
        }
    }

    #[test]
    fn xraydb_fluorescence_captures_window_filtering_thin_sensor_boost_and_edge_thresholds() {
        let control = Control::default();
        let shape = [16, 20];
        let geom_23kev = sample_geometry(23.3);
        let native = geom_23kev.native_geometry(shape).unwrap();
        let tth = native.calc_tth_all();
        let azi = native.calc_azimuth_all();

        let defaults: Value =
            serde_json::from_str(include_str!("correction_defaults.json")).unwrap();

        // 1. Fe78Si9B13 at 23.3 keV: 0.57 mm Al window blocks 6.4 keV Fe K-fluorescence to ~0,
        //    whereas without an Al window on a 320 µm Si sensor (Jungfrau), Fe fluorescence dominates.
        let mut fe_al = defaults.clone();
        fe_al["fluorescence"]["enabled"] = json!(true);
        fe_al["fluorescence"]["material"] =
            json!({"mode": "formula", "formula": "Fe78Si9B13", "density": 7.18});
        fe_al["fluorescence"]["parameters"]["thickness"] = json!(0.03);
        fe_al["window"]["enabled"] = json!(true);
        fe_al["window"]["material"] = json!({"mode": "formula", "formula": "Al", "density": 2.7});
        fe_al["window"]["parameters"]["thickness"] = json!(0.57);
        fe_al["window"]["parameters"]["bulge"] = json!(0.0);
        fe_al["window"]["parameters"]["absorption_coefficient"] = json!(0.64);
        let tpl_fe_al =
            build_template(&fe_al, &geom_23kev, shape, 0.99, &tth, &azi, &control).unwrap();
        let max_fe_al = tpl_fe_al.fraction.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            max_fe_al < 1e-4,
            "0.57 mm Al must block 6.4 keV Fe fluorescence, got max fraction {max_fe_al}"
        );

        let mut fe_si = fe_al.clone();
        fe_si["window"]["enabled"] = json!(false);
        fe_si["oiadac"]["enabled"] = json!(true);
        fe_si["oiadac"]["parameters"] =
            json!({"detector_thickness": 320.0, "absorption_length": 1690.0});
        let tpl_fe_si =
            build_template(&fe_si, &geom_23kev, shape, 0.99, &tth, &azi, &control).unwrap();
        let max_fe_si = tpl_fe_si.fraction.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            max_fe_si > 0.50,
            "Unfiltered Fe on thin 320 µm Si must have strong fluorescence fraction, got {max_fe_si}"
        );

        // 2. Ge at 23.3 keV through 0.57 mm Al window + 550 µm CsI (Varex): partial transmission
        //    yields a realistic percent-level high-angle fluorescence fraction (~2% to 25%).
        let mut ge_varex = fe_al.clone();
        ge_varex["fluorescence"]["material"] =
            json!({"mode": "formula", "formula": "Ge", "density": 5.323});
        ge_varex["fluorescence"]["parameters"]["thickness"] = json!(0.05);
        ge_varex["oiadac"]["enabled"] = json!(true);
        ge_varex["oiadac"]["parameters"] =
            json!({"detector_thickness": 550.0, "absorption_length": 136.0});
        let tpl_ge =
            build_template(&ge_varex, &geom_23kev, shape, 0.99, &tth, &azi, &control).unwrap();
        let max_ge = tpl_ge.fraction.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            (0.01..0.40).contains(&max_ge),
            "Ge through 0.57 mm Al on CsI expected percent-level fluorescence fraction, got {max_ge}"
        );

        // 3. Bi (Z=83, K-edge 90.5 keV > 23.3 keV) excites L1/L2/L3 fluorescence at 23.3 keV.
        let mut bi_cfg = defaults.clone();
        bi_cfg["fluorescence"]["enabled"] = json!(true);
        bi_cfg["fluorescence"]["material"] =
            json!({"mode": "formula", "formula": "Bi", "density": 9.78});
        let tpl_bi =
            build_template(&bi_cfg, &geom_23kev, shape, 0.99, &tth, &azi, &control).unwrap();
        assert!(
            tpl_bi.fraction.iter().any(|&f| f > 0.10),
            "Bi L-shell fluorescence must be excited at 23.3 keV"
        );

        // 4. Diamond ("C", K-edge 284 eV < 500 eV cutoff) produces zero propagated fluorescence.
        let mut carbon_cfg = defaults;
        carbon_cfg["fluorescence"]["enabled"] = json!(true);
        carbon_cfg["fluorescence"]["material"] =
            json!({"mode": "formula", "formula": "C", "density": 3.51});
        let tpl_c =
            build_template(&carbon_cfg, &geom_23kev, shape, 0.99, &tth, &azi, &control).unwrap();
        assert!(tpl_c.fluor_scaled.iter().all(|&v| v == 0.0));
        assert!(normalized_subtraction(&tpl_c, None).is_none());
    }

    #[test]
    fn masked_2d_subtraction_recovers_scatter_exactly_and_preserves_linearity() {
        let directory = tempfile::tempdir().unwrap();
        let shape = [18, 24];
        let n = shape[0] * shape[1];
        let geom = sample_geometry(23.3);
        let control = Control::default();

        let mut proc = Processing::default();
        proc.correction(
            &json!({
                "kind": "window",
                "enabled": true,
                "parameters": {"thickness": 0.4, "bulge": 8.0},
                "material": {"mode": "formula", "formula": "Al", "density": 2.7}
            }),
            true,
        )
        .unwrap();
        proc.correction(
            &json!({
                "kind": "slab",
                "enabled": true,
                "parameters": {"thickness": 0.05, "slab_tilt": 12.0, "slab_rotation": 2.8},
                "material": {"mode": "formula", "formula": "Ge", "density": 5.323}
            }),
            true,
        )
        .unwrap();
        proc.correction(
            &json!({
                "kind": "fluorescence",
                "enabled": true,
                "parameters": {"scale": 1.0, "thickness": 0.05, "slab_tilt": 12.0, "slab_rotation": 2.8},
                "material": {"mode": "formula", "formula": "Ge", "density": 5.323}
            }),
            true,
        )
        .unwrap();

        // Build synthetic detector image = I0 * (T_scat + T_fluor) with 50% shadowed/masked pixels
        // containing zero/corrupted counts in the masked half.
        let mask = Arc::new((0..n).map(|i| u8::from(i < n / 2)).collect::<Vec<u8>>());
        let native = geom.native_geometry(shape).unwrap();
        let tth = native.calc_tth_all();
        let azi = native.calc_azimuth_all();
        let mut resolved = proc.details()["corrections"].clone();
        for kind in ["window", "slab", "fluorescence"] {
            let mat = resolved[kind]["material"].clone();
            let (f, d) =
                resolve_formula_and_density(crate::processing::xray_db().unwrap(), &mat).unwrap();
            let mu = crate::processing::xray_db()
                .unwrap()
                .material_mu_at(
                    f,
                    d,
                    HC_EV_M / geom.wavelength,
                    xraydb::CrossSectionKind::Total,
                )
                .unwrap()
                / 10.0;
            resolved[kind]["parameters"]["absorption_coefficient"] = json!(mu);
        }
        let tpl = build_template(&resolved, &geom, shape, 0.98, &tth, &azi, &control).unwrap();
        let i0 = 4200.0;
        let raw_sample: Vec<f64> = (0..n)
            .map(|i| {
                if mask[i] != 0 {
                    // Corrupted shadow count in masked region must never bias unmasked pixels!
                    -999.0
                } else {
                    i0 * tpl.total[i]
                }
            })
            .collect();
        let raw_bkg: Vec<f64> = (0..n).map(|i| 15.0 + (i % 17) as f64).collect();
        let bg_scale = 0.85;
        let composite: Vec<f64> = raw_sample
            .iter()
            .zip(&raw_bkg)
            .map(|(&s, &b)| s + bg_scale * b)
            .collect();

        let write_h5 = |name: &str, vals: &[f64]| {
            let p = directory.path().join(name);
            let h5_rows: Vec<f64> = vals
                .chunks_exact(shape[1])
                .rev()
                .flatten()
                .copied()
                .collect();
            let f = hdf5::File::create(&p).unwrap();
            f.new_dataset::<f64>()
                .shape(shape)
                .create("data")
                .unwrap()
                .write_raw(&h5_rows)
                .unwrap();
            p
        };
        let sample_path = write_h5("sample.h5", &composite);
        let img = Image::open(&sample_path, &json!({"dataset": "/data"})).unwrap();

        // Reference without fluorescence (pure scatter image I0 * T_scat divided by window & slab)
        let pure_scat_vals: Vec<f64> = (0..n)
            .map(|i| i0 * (tpl.total[i] - tpl.fluor_scaled[i]))
            .collect();
        let pure_path = write_h5("pure.h5", &pure_scat_vals);
        let pure_img = Image::open(&pure_path, &json!({"dataset": "/data"})).unwrap();
        let mut proc_no_fl = proc.clone();
        proc_no_fl
            .correction(&json!({"kind": "fluorescence", "enabled": false}), true)
            .unwrap();
        let expected_pure = proc_no_fl
            .values(&pure_img, 1, &geom, 0.98, Some(&mask), &control)
            .unwrap();

        proc.restore_background("bkg".into(), shape, raw_bkg.clone(), true);
        proc.scale = bg_scale;
        proc.offset = 0.0;
        let corrected = proc
            .values(&img, 2, &geom, 0.98, Some(&mask), &control)
            .unwrap();

        for i in (n / 2)..n {
            let rel_err =
                (corrected[i] - expected_pure[i]).abs() / expected_pure[i].abs().max(1e-12);
            assert!(
                rel_err < 1e-12,
                "pixel {i}: got {}, expected {} (rel_err={rel_err})",
                corrected[i],
                expected_pure[i]
            );
        }

        // Verify strict linearity of SeriesProcessing::without_background for Glassure:
        // L(composite) - bg_scale * L(raw_bkg) == snapshot.apply(composite)
        let snapshot = proc
            .series_snapshot(&img, &geom, 0.98, Some(mask.as_slice()), &control)
            .unwrap();
        let without_bg = snapshot.without_background();
        let mut sub_direct = composite.clone();
        snapshot.apply(&mut sub_direct, None, &control).unwrap();
        let mut l_comp = composite;
        without_bg.apply(&mut l_comp, None, &control).unwrap();
        let mut l_bkg = raw_bkg;
        without_bg.apply(&mut l_bkg, None, &control).unwrap();
        for i in 0..n {
            let diff = (sub_direct[i] - (l_comp[i] - bg_scale * l_bkg[i])).abs();
            assert!(
                diff <= 1e-10 * sub_direct[i].abs().max(1.0),
                "linearity violated at pixel {i}: diff={diff}"
            );
        }
    }

    #[test]
    fn project_roundtrip_preserves_enabled_fluorescence_and_preview_convention() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("frame.h5");
        let shape = [16, 16];
        let f = hdf5::File::create(&img_path).unwrap();
        f.new_dataset::<u16>()
            .shape(shape)
            .create("data")
            .unwrap()
            .write_raw(&(0..256).map(|i| 100 + i as u16).collect::<Vec<_>>())
            .unwrap();
        drop(f);
        let poni_path = dir.path().join("cal.poni");
        std::fs::write(
            &poni_path,
            "poni_version: 2\nPixelSize1: 0.001\nPixelSize2: 0.001\nDistance: 0.15\nPoni1: 0.008\nPoni2: 0.008\nRot1: 0.0\nRot2: 0.0\nRot3: 0.0\nWavelength: 5.3205e-11\n",
        )
        .unwrap();

        let mut session = Session::new(PathBuf::new());
        let call = |s: &mut Session, action: &str, payload: Value| {
            s.invoke(&Request {
                id: 1,
                action: action.into(),
                payload,
                cached_buffers: vec![],
            })
        };
        assert_eq!(
            call(
                &mut session,
                "open_image",
                json!({"path": img_path, "dataset": "/data"})
            )
            .result["ok"],
            true
        );
        assert_eq!(
            call(&mut session, "open_calibration", json!({"path": poni_path})).result["ok"],
            true
        );
        let applied = call(
            &mut session,
            "integration_correction",
            json!({
                "kind": "fluorescence",
                "enabled": true,
                "parameters": {"scale": 0.9, "thickness": 0.06, "slab_tilt": 5.0, "slab_rotation": 2.8},
                "material": {"mode": "formula", "formula": "Ge", "density": 5.323}
            }),
        );
        assert_eq!(applied.result["ok"], true, "{}", applied.result);
        let pattern_before = applied.result["pattern"]["y"].clone();

        let preview = call(
            &mut session,
            "integration_correction_preview",
            json!({"kind": "fluorescence"}),
        );
        assert_eq!(preview.result["ok"], true, "{}", preview.result);
        assert_eq!(
            preview.result["correctionPreview"]["convention"],
            "subtrahend"
        );
        assert_eq!(preview.result["correctionPreview"]["units"], "fraction");

        let dio_path = dir.path().join("fluor_test.dio");
        assert_eq!(
            call(&mut session, "save_project", json!({"path": dio_path})).result["ok"],
            true
        );

        let mut reopened = Session::new(PathBuf::new());
        let loaded = call(&mut reopened, "open_project", json!({"path": dio_path}));
        assert_eq!(loaded.result["ok"], true, "{}", loaded.result);
        let fl_state = &loaded.result["state"]["integration"]["corrections"]["fluorescence"];
        assert_eq!(fl_state["enabled"], true);
        assert_eq!(fl_state["parameters"]["scale"], 0.9);
        assert_eq!(fl_state["material"]["formula"], "Ge");
        assert_eq!(loaded.result["pattern"]["y"], pattern_before);
    }
}
