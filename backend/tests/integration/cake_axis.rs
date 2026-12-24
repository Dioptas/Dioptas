#![cfg(feature = "dioptrin")]
use dioptas_backend::{
    Session,
    protocol::{Reply, Request},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}
fn call(s: &mut Session, action: &str, mut args: Value, cake: bool) -> Reply {
    args["requested_products"] = json!({"cake":cake,"rings":false});
    let reply = s.invoke(&Request {
        id: 1,
        action: action.into(),
        payload: args,
        cached_buffers: vec![],
    });
    assert_eq!(reply.result["ok"], true, "{action}: {}", reply.result);
    reply
}
fn fixture(temp: &Path) -> (PathBuf, PathBuf) {
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/combined-counts.h5");
    let poni = temp.join("fixture.poni");
    std::fs::write(&poni,"PixelSize1: 0.0001\nPixelSize2: 0.0001\nDistance: 0.1\nPoni1: 0.003\nPoni2: 0.004\nRot1: 0\nRot2: 0\nRot3: 0\nSplineFile: None\nWavelength: 4e-11\n").unwrap();
    (image, poni)
}
fn setup(s: &mut Session, image: &Path, poni: &Path, cake: bool) -> Reply {
    call(
        s,
        "integration_settings",
        json!({"bins":48,"cake_bins":12,"trim_zeros":false}),
        cake,
    );
    call(s, "open_calibration", json!({"path":poni}), cake);
    call(
        s,
        "open_image",
        json!({"path":image,"dataset":"/counts"}),
        cake,
    )
}
fn diagnostics(s: &mut Session) -> Value {
    call(s, "integration_diagnostics", json!({}), false).result["integrationDiagnostics"].clone()
}
fn assert_same_cake(before: &Reply, after: &Reply) {
    assert_eq!(before.result["cake"], after.result["cake"]);
    let id = before.result["cake"]["bufferId"].as_str().unwrap();
    let pixels = |reply: &Reply| {
        reply
            .buffers
            .iter()
            .find(|b| b.id == id)
            .unwrap()
            .bytes
            .clone()
    };
    assert!(
        std::sync::Arc::ptr_eq(&pixels(before), &pixels(after)),
        "reuse the immutable buffer, not a recalculated copy"
    );
}

#[test]
fn individual_axis_changes_and_undo_reuse_the_scientific_cake_and_exports() {
    let temp = tempfile::tempdir().unwrap();
    let (image, poni) = fixture(temp.path());
    let mut s = Session::new(root());
    let original = setup(&mut s, &image, &poni, true);
    let count = diagnostics(&mut s)["cakeIntegrations"].clone();
    let export = |s: &mut Session, name: &str| {
        let path = temp.path().join(name);
        call(
            s,
            "integration_save_image",
            json!({"source":"cake","path":path}),
            true,
        );
        std::fs::read(path).unwrap()
    };
    let data = export(&mut s, "angular.csv");
    for unit in ["q_A^-1", "d_A", "2th_deg"] {
        let changed = call(&mut s, "integration_settings", json!({"unit":unit}), true);
        assert_same_cake(&original, &changed);
        assert_eq!(changed.result["pattern"]["unit"], unit);
        assert_eq!(data, export(&mut s, "changed.csv"));
        assert_eq!(diagnostics(&mut s)["cakeIntegrations"], count);
    }
    for action in ["undo_calibration", "redo_calibration"] {
        let changed = call(&mut s, action, json!({}), true);
        assert_same_cake(&original, &changed);
        assert_eq!(diagnostics(&mut s)["cakeIntegrations"], count);
    }
    let changed = call(&mut s, "integration_settings", json!({"cake_bins":9}), true);
    assert_ne!(
        changed.result["cake"]["height"],
        original.result["cake"]["height"]
    );
    assert!(diagnostics(&mut s)["cakeIntegrations"].as_u64().unwrap() > count.as_u64().unwrap());
}

#[test]
fn combined_cakes_retain_either_source_grid_on_unit_change_and_inspection() {
    for source in ["2th_deg", "q_A^-1"] {
        let temp = tempfile::tempdir().unwrap();
        let (image, poni) = fixture(temp.path());
        let mut s = Session::new(root());
        setup(&mut s, &image, &poni, true);
        call(&mut s, "integration_settings", json!({"unit":source}), true);
        call(
            &mut s,
            "configuration",
            json!({"operation":"duplicate"}),
            true,
        );
        let original = call(
            &mut s,
            "combination_settings",
            json!({"patterns":true,"cakes":true}),
            true,
        );
        assert_eq!(original.result["cake"]["unit"], source);
        let profile = call(
            &mut s,
            "cake_profile",
            json!({"two_theta":1.,"bins":3,"shift":90}),
            true,
        )
        .result["cakeProfile"]
            .clone();
        assert_eq!(profile["radialUnit"], source);
        assert!(
            profile["y"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_f64().unwrap() > 0.)
        );
        for unit in ["q_A^-1", "2th_deg", "d_A"] {
            let changed = call(&mut s, "integration_settings", json!({"unit":unit}), true);
            assert_same_cake(&original, &changed);
            assert_eq!(changed.result["pattern"]["unit"], unit);
            let relabeled_profile = call(
                &mut s,
                "cake_profile",
                json!({"two_theta":1.,"bins":3,"shift":90}),
                true,
            );
            assert_eq!(
                relabeled_profile.result["cakeProfile"], profile,
                "The display axis must not alter fractional radial extraction."
            );
            let linked = call(
                &mut s,
                "validation_position",
                json!({"source":"cake","unit":source,"x":original.result["cake"]["radialRange"][1],"azimuth":15}),
                true,
            );
            assert_same_cake(&original, &call(&mut s, "state", json!({}), true));
            assert!(
                linked.result["linked"]["twoTheta"]
                    .as_f64()
                    .unwrap()
                    .is_finite()
            );
        }
        let project = temp.path().join("axis.dio");
        let saved = call(&mut s, "save_project", json!({"path":project}), true);
        assert!(saved.result["savedPath"].is_string());
        assert_same_cake(&original, &call(&mut s, "state", json!({}), true));
        let mut reopened = Session::new(root());
        let opened = call(&mut reopened, "open_project", json!({"path":project}), true);
        assert_eq!(opened.result["state"]["unit"], "d_A");
        assert_eq!(
            call(
                &mut reopened,
                "cake_profile",
                json!({"two_theta":1.,"bins":3,"shift":90}),
                true
            )
            .result["cakeProfile"],
            profile
        );
        assert_eq!(
            opened.result["cake"]["unit"],
            original.result["cake"]["unit"]
        );
        assert_eq!(
            opened.result["cake"]["radialRange"],
            original.result["cake"]["radialRange"]
        );
        assert_eq!(
            opened.result["cake"]["bufferId"],
            original.result["cake"]["bufferId"]
        );
        // Hidden/lazy restore and resaving must retain the saved source unit too.
        let mut lazy = Session::new(root());
        call(&mut lazy, "open_project", json!({"path":project}), false);
        call(&mut lazy, "save_project", json!({"path":project}), false);
        let lazy_cake = call(&mut lazy, "display_products", json!({"cake":true}), true);
        assert_eq!(
            lazy_cake.result["cake"]["unit"],
            original.result["cake"]["unit"]
        );
        assert_eq!(
            lazy_cake.result["cake"]["bufferId"],
            original.result["cake"]["bufferId"]
        );
        let changed = call(
            &mut reopened,
            "integration_settings",
            json!({"unit":"q_A^-1"}),
            true,
        );
        assert_same_cake(&opened, &changed);
        let moved = call(&mut s, "integration_navigation", json!({"frame":2}), true);
        assert_ne!(
            original.result["cake"]["bufferId"],
            moved.result["cake"]["bufferId"]
        );
    }
}

#[test]
fn combined_cake_in_d_spacing_uses_q_source_grid_and_label() {
    let temp = tempfile::tempdir().unwrap();
    let (image, poni) = fixture(temp.path());
    let mut s = Session::new(root());
    setup(&mut s, &image, &poni, true);
    call(&mut s, "integration_settings", json!({"unit":"d_A"}), true);
    call(
        &mut s,
        "configuration",
        json!({"operation":"duplicate"}),
        true,
    );
    let combined = call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"cakes":true}),
        true,
    );
    assert_eq!(combined.result["pattern"]["unit"], "d_A");
    assert_eq!(
        combined.result["cake"]["unit"], "q_A^-1",
        "combined cake in d_A mode is computed on Q and must be labelled q_A^-1"
    );
    let cake_range = combined.result["cake"]["radialRange"].as_array().unwrap();
    let q_low = cake_range[0].as_f64().unwrap();
    let q_high = cake_range[1].as_f64().unwrap();
    assert!(q_low >= 0.0 && q_high > q_low);
    let d_x: Vec<f64> = combined.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    let q_from_d_min = 2.0 * std::f64::consts::PI / d_x.iter().copied().fold(0.0_f64, f64::max);
    let q_from_d_max =
        2.0 * std::f64::consts::PI / d_x.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(
        (q_low - q_from_d_min).abs() < 0.1 * q_high && (q_high - q_from_d_max).abs() < 0.1 * q_high,
        "expected cake radialRange [{q_low}, {q_high}] to match Q range [{q_from_d_min}, {q_from_d_max}]"
    );
    let project = temp.path().join("combined_d_a.dio");
    call(&mut s, "save_project", json!({"path":project}), true);
    let mut reopened = Session::new(root());
    let opened = call(&mut reopened, "open_project", json!({"path":project}), true);
    assert_eq!(opened.result["cake"]["unit"], "q_A^-1");
    assert_eq!(
        opened.result["cake"]["radialRange"],
        combined.result["cake"]["radialRange"]
    );
}

#[test]
fn automatic_cake_azimuth_tracks_single_arc_across_methods_and_restores_full_circle() {
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/combined-counts.h5");
    let mut s = Session::new(root());
    call(
        &mut s,
        "integration_settings",
        json!({"bins":48,"cake_bins":24,"trim_zeros":false,"cake_azimuth_range":null}),
        true,
    );
    call(
        &mut s,
        "open_image",
        json!({"path":image,"dataset":"/counts"}),
        true,
    );

    // Off-center beam in Q1 (single arc, not crossing ±180°).
    let q1_geo = json!({
        "dist": 0.08,
        "poni1": -0.0013,
        "poni2": -0.0021,
        "rot1": 0.007,
        "rot2": -0.011,
        "rot3": 0.02,
        "pixel1": 0.0001,
        "pixel2": 0.00012,
        "wavelength": 5e-11,
        "polarization_factor": 0.0
    });
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":q1_geo}),
        true,
    );
    for (method, solid_angle) in [
        ("polygon", true),
        ("polygon", false),
        ("subpixel", true),
        ("pyfai_full", true),
    ] {
        let reply = call(
            &mut s,
            "integration_settings",
            json!({"method":method,"solid_angle":solid_angle,"cake_azimuth_range":null}),
            true,
        );
        let az = reply.result["cake"]["azimuthRange"].as_array().unwrap();
        let lo = az[0].as_f64().unwrap();
        let hi = az[1].as_f64().unwrap();
        let span = hi - lo;
        assert!(
            lo > 0.0 && hi < 90.0 && span < 90.0 && span > 20.0,
            "Q1 {method}/sa={solid_angle}: expected tight arc, got [{lo}, {hi}]"
        );
    }

    // Off-center beam crossing ±180° stays unwrapped as a tight arc.
    let seam_geo = json!({
        "dist": 0.08,
        "poni1": 0.0032,
        "poni2": 0.020,
        "rot1": 0.0,
        "rot2": 0.0,
        "rot3": 0.0,
        "pixel1": 0.0001,
        "pixel2": 0.0001,
        "wavelength": 4e-11,
        "polarization_factor": 0.0
    });
    let seam = call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":seam_geo}),
        true,
    );
    let az = seam.result["cake"]["azimuthRange"].as_array().unwrap();
    let lo = az[0].as_f64().unwrap();
    let hi = az[1].as_f64().unwrap();
    assert!(
        lo > 150.0 && hi > 180.0 && hi < 210.0,
        "seam arc: expected unwrapped arc across 180°, got [{lo}, {hi}]"
    );

    // Centered beam inside detector restores the full 360° circle.
    let center_geo = json!({
        "dist": 0.1,
        "poni1": 0.003,
        "poni2": 0.004,
        "rot1": 0.0,
        "rot2": 0.0,
        "rot3": 0.0,
        "pixel1": 0.0001,
        "pixel2": 0.0001,
        "wavelength": 4e-11,
        "polarization_factor": 0.0
    });
    let full = call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":center_geo}),
        true,
    );
    let az = full.result["cake"]["azimuthRange"].as_array().unwrap();
    let half_step = 180.0 / 24.0;
    assert!(
        (az[0].as_f64().unwrap() - (-180.0 + half_step)).abs() < 1e-9
            && (az[1].as_f64().unwrap() - (180.0 - half_step)).abs() < 1e-9,
        "full circle: expected [{}, {}], got {az:?}",
        -180.0 + half_step,
        180.0 - half_step
    );
}

#[test]
fn cake_intensity_levels_exclude_zero_background_bins() {
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/combined-counts.h5");
    let mut s = Session::new(root());
    call(
        &mut s,
        "integration_settings",
        json!({"bins":48,"cake_bins":24,"trim_zeros":false,"cake_azimuth_range":null}),
        true,
    );
    call(
        &mut s,
        "open_image",
        json!({"path":image,"dataset":"/counts"}),
        true,
    );
    // Single-arc geometry with unpopulated 0.0 corner bins in the 2D cake.
    let q1_geo = json!({
        "dist": 0.08,
        "poni1": -0.0013,
        "poni2": -0.0021,
        "rot1": 0.007,
        "rot2": -0.011,
        "rot3": 0.02,
        "pixel1": 0.0001,
        "pixel2": 0.00012,
        "wavelength": 5e-11,
        "polarization_factor": 0.0
    });
    let reply = call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":q1_geo}),
        true,
    );
    let init_lo = reply.result["cake"]["limits"][0].as_f64().unwrap();
    assert!(
        init_lo > 0.0,
        "expected cake initial lower limit > 0, got {init_lo}"
    );
    for mode in ["minmax", "percentile", "mean3std"] {
        let lv = call(
            &mut s,
            "image_levels",
            json!({"source":"cake","mode":mode,"filter_gaps":false}),
            true,
        );
        let lo = lv.result["levels"][0].as_f64().unwrap();
        let hi = lv.result["levels"][1].as_f64().unwrap();
        assert!(
            lo > 0.0 && hi > lo,
            "expected cake image_levels({mode}) lower limit > 0, got [{lo}, {hi}]"
        );
    }
}
