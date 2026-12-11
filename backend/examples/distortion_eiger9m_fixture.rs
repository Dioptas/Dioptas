//! Deterministic synthetic Dectris Eiger2 CdTe 9M exposures with per-module
//! panel shifts, in-plane rotations, and out-of-plane offsets for manual
//! documentation and distortion-correction demos.
//!
//! NOT REAL EXPERIMENTAL DATA: every frame is simulated from a known `PerModule`
//! offset field, Poisson shot noise, and Gaussian readout noise across four
//! laterally shifted beam-center positions at a single 180 mm distance.
use std::{
    env,
    fs::{self, File},
    path::PathBuf,
    sync::Arc,
};

use dioptrin::{
    calibration::{Calibrant, DistortionField, ModuleOffset},
    detector,
    geometry::Geometry,
    poni::Poni,
    simulation::{PeakProfile, RingIntensity, SimulationOptions, simulate_diffraction},
};
use serde_json::json;
use tiff::encoder::TiffEncoder;

const DIM1: usize = 3262;
const DIM2: usize = 3108;
const PIXEL_M: f64 = 75e-6;
const MODULE_H: usize = 512;
const MODULE_W: usize = 1028;
const GAP_H: usize = 38;
const GAP_W: usize = 12;
const N_MOD_ROWS: usize = 6;
const N_MOD_COLS: usize = 3;
const WAVELENGTH_M: f64 = 0.4133e-10; // ~30 keV

/// Deterministic per-panel offsets:
/// (row_index, col_index, dd1_px, dd2_px, rot_deg, dz_mm).
/// Values are approximately zero-mean so rigid-plane calibration stays
/// well-centered while panel seams show unmistakable steps and intra-panel
/// ring slants in the uncorrected cake and split/broadened 1D peaks.
const PANEL_OFFSETS: [(usize, usize, f64, f64, f64, f64); N_MOD_ROWS * N_MOD_COLS] = [
    (0, 0, -2.1, 1.6, 0.22, -0.24),
    (0, 1, 2.4, -1.4, -0.25, 0.28),
    (0, 2, -1.5, -2.3, 0.18, -0.18),
    (1, 0, 2.0, 2.2, -0.21, 0.22),
    (1, 1, -2.5, -1.1, 0.24, -0.30),
    (1, 2, 1.7, 2.5, -0.19, 0.26),
    (2, 0, -1.6, -2.6, -0.23, 0.29),
    (2, 1, 2.3, 1.9, 0.20, -0.20),
    (2, 2, -2.2, -1.5, -0.25, 0.16),
    (3, 0, 2.6, -1.9, 0.24, -0.28),
    (3, 1, -1.9, 2.4, -0.22, 0.24),
    (3, 2, 1.5, -2.2, 0.19, -0.22),
    (4, 0, -2.4, 1.7, -0.18, 0.19),
    (4, 1, 2.1, -2.5, 0.23, -0.26),
    (4, 2, -1.7, 2.0, -0.20, 0.30),
    (5, 0, 1.4, -2.1, 0.21, -0.15),
    (5, 1, -2.3, 2.0, -0.24, 0.23),
    (5, 2, 2.5, 1.3, 0.17, -0.27),
];

struct ExposureSpec {
    filename: &'static str,
    distance_m: f64,
    poni1_m: f64,
    poni2_m: f64,
    rot1_rad: f64,
    rot2_rad: f64,
    seed: u64,
}

/// Four laterally shifted beam-center positions at a fixed 180 mm distance so
/// rings cross each module from distinct directions, decoupling in-plane shifts,
/// in-plane rotations, and out-of-plane Δz across all 18 panels.
const EXPOSURES: [ExposureSpec; 4] = [
    ExposureSpec {
        filename: "eiger9m_ceo2_center.tif",
        distance_m: 0.180,
        poni1_m: 0.122,
        poni2_m: 0.116,
        rot1_rad: 0.010,
        rot2_rad: -0.008,
        seed: 20261201,
    },
    ExposureSpec {
        filename: "eiger9m_ceo2_top_left.tif",
        distance_m: 0.180,
        poni1_m: 0.160,
        poni2_m: 0.078,
        rot1_rad: 0.011,
        rot2_rad: -0.007,
        seed: 20261202,
    },
    ExposureSpec {
        filename: "eiger9m_ceo2_bottom_right.tif",
        distance_m: 0.180,
        poni1_m: 0.084,
        poni2_m: 0.154,
        rot1_rad: 0.009,
        rot2_rad: -0.009,
        seed: 20261203,
    },
    ExposureSpec {
        filename: "eiger9m_ceo2_top_right.tif",
        distance_m: 0.180,
        poni1_m: 0.156,
        poni2_m: 0.152,
        rot1_rad: 0.012,
        rot2_rad: -0.006,
        seed: 20261204,
    },
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = PathBuf::from(
        env::args()
            .nth(1)
            .ok_or("Usage: distortion_eiger9m_fixture <output-dir>")?,
    );
    fs::create_dir_all(&out_dir)?;

    let base_det = detector::named("Eiger2CdTe_9M")?;
    assert_eq!(base_det.max_shape, Some([DIM1, DIM2]));
    let builtin_mask = base_det.builtin_mask([DIM1, DIM2])?;

    let offsets: Vec<ModuleOffset> = PANEL_OFFSETS
        .iter()
        .map(
            |&(row_index, col_index, dd1_px, dd2_px, rot_deg, dz_mm)| ModuleOffset {
                row_index,
                col_index,
                dd1_px,
                dd2_px,
                rot_rad: rot_deg.to_radians(),
                dz_m: dz_mm * 1e-3,
                n_points: 0,
            },
        )
        .collect();

    let field = DistortionField::PerModule {
        module_height: MODULE_H,
        module_width: MODULE_W,
        gap_height: GAP_H,
        gap_width: GAP_W,
        n_mod_rows: N_MOD_ROWS,
        n_mod_cols: N_MOD_COLS,
        offsets,
    };

    let distorted_det = Arc::new(
        field
            .to_detector(DIM1, DIM2, PIXEL_M, PIXEL_M, Some(&base_det))
            .map_err(|e| format!("to_detector failed: {e}"))?,
    );
    let calibrant = Calibrant::builtin("CeO2")?;

    let mut exposure_records = Vec::new();
    for spec in &EXPOSURES {
        let poni = Poni {
            pixel1: PIXEL_M,
            pixel2: PIXEL_M,
            distance: spec.distance_m,
            poni1: spec.poni1_m,
            poni2: spec.poni2_m,
            rot1: spec.rot1_rad,
            rot2: spec.rot2_rad,
            rot3: 0.0,
            wavelength: WAVELENGTH_M,
            spline_file: String::new(),
        };
        let geom = Geometry::new(DIM1, DIM2, poni.clone())
            .with_detector(distorted_det.clone())
            .map_err(|e| format!("Geometry::with_detector failed: {e}"))?;

        let options = SimulationOptions {
            profile: PeakProfile::PseudoVoigt { eta: 0.25 },
            fwhm_rad: 0.0008,
            i_max: 6000.0,
            background: 45.0,
            ring_intensity: RingIntensity::FromCalibrant { fallback: 0.1 },
            spotty: None,
            oversampling: 2,
            apply_solid_angle: true,
            polarization_factor: Some(0.95),
            mask_value: Some(u32::MAX as f64),
            poisson_noise: true,
            readout_noise: 3.0,
            rng_seed: spec.seed,
        };

        let frame = simulate_diffraction(&geom, &calibrant, &options)?;

        // Dioptas reads TIFFs top-down and flips rows once into its internal
        // bottom-up array, so store rows reversed here to preserve the exact
        // PONI and module-grid coordinates inside Dioptas.
        let mut stored = vec![0u32; DIM1 * DIM2];
        for r in 0..DIM1 {
            let stored_row = DIM1 - 1 - r;
            let src_off = r * DIM2;
            let dst_off = stored_row * DIM2;
            for c in 0..DIM2 {
                if builtin_mask[src_off + c] != 0 {
                    stored[dst_off + c] = u32::MAX;
                } else {
                    let v = frame.data[src_off + c].round();
                    stored[dst_off + c] = if !v.is_finite() || v <= 0.0 {
                        0
                    } else if v >= (u32::MAX - 1) as f64 {
                        u32::MAX - 1
                    } else {
                        v as u32
                    };
                }
            }
        }

        let out_path = out_dir.join(spec.filename);
        let file = File::create(&out_path)?;
        TiffEncoder::new(file)?.write_image::<tiff::encoder::colortype::Gray32>(
            DIM2 as u32,
            DIM1 as u32,
            &stored,
        )?;
        println!(
            "Wrote {} ({}x{}, poni1={:.1} mm, poni2={:.1} mm, distance={} mm)",
            out_path.display(),
            DIM1,
            DIM2,
            spec.poni1_m * 1000.0,
            spec.poni2_m * 1000.0,
            spec.distance_m * 1000.0
        );

        exposure_records.push(json!({
            "filename": spec.filename,
            "distance_m": spec.distance_m,
            "poni1_m": spec.poni1_m,
            "poni2_m": spec.poni2_m,
            "rot1_rad": spec.rot1_rad,
            "rot2_rad": spec.rot2_rad,
            "wavelength_m": WAVELENGTH_M,
            "rng_seed": spec.seed,
        }));
    }

    let truth = json!({
        "synthetic": true,
        "note": "Synthetic CeO2 diffraction frames simulated for Eiger2 CdTe 9M with artificial per-module shifts, in-plane rotations, and out-of-plane offsets across four shifted beam-center positions. Not real experimental data.",
        "detector": "Eiger2CdTe_9M",
        "shape": [DIM1, DIM2],
        "pixel_size_m": PIXEL_M,
        "module_layout": {
            "module_height": MODULE_H,
            "module_width": MODULE_W,
            "gap_height": GAP_H,
            "gap_width": GAP_W,
            "n_mod_rows": N_MOD_ROWS,
            "n_mod_cols": N_MOD_COLS
        },
        "calibrant": "CeO2",
        "wavelength_m": WAVELENGTH_M,
        "panel_offsets": PANEL_OFFSETS.iter().map(|&(r, c, dd1, dd2, rot_deg, dz_mm)| json!({
            "row_index": r,
            "col_index": c,
            "dd1_px": dd1,
            "dd2_px": dd2,
            "rot_deg": rot_deg,
            "rot_rad": rot_deg.to_radians(),
            "dz_mm": dz_mm,
        })).collect::<Vec<_>>(),
        "exposures": exposure_records,
    });
    let truth_path = out_dir.join("ground_truth.json");
    fs::write(&truth_path, serde_json::to_string_pretty(&truth)? + "\n")?;
    println!("Wrote {}", truth_path.display());

    Ok(())
}
