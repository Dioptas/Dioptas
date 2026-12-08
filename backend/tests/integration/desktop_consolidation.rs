use dioptas_backend::{
    Session,
    protocol::{Reply, Request},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}
fn invoke(s: &mut Session, action: &str, payload: Value) -> Reply {
    s.invoke(&Request {
        id: 1,
        action: action.into(),
        payload,
        cached_buffers: vec![],
    })
}
fn call(s: &mut Session, action: &str, payload: Value) -> Reply {
    let reply = invoke(s, action, payload);
    assert_eq!(reply.result["ok"], true, "{action}: {}", reply.result);
    reply
}
fn image(path: &Path, shape: [usize; 2], value: u16) {
    tiff::encoder::TiffEncoder::new(std::fs::File::create(path).unwrap())
        .unwrap()
        .write_image::<tiff::encoder::colortype::Gray16>(
            shape[1] as u32,
            shape[0] as u32,
            &vec![value; shape[0] * shape[1]],
        )
        .unwrap();
}
fn geometry(s: &mut Session) {
    call(
        s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
        "dist":150.,"poni1":1.2,"poni2":1.6,"rot1":0.,"rot2":0.,"rot3":0.,
        "wavelength":0.4,"pixel1":100.,"pixel2":100.,"polarization_factor":0.99}}),
    );
    call(s, "integration_settings", json!({"bins":24,"cake_bins":12}));
}
fn y(reply: &Reply) -> Vec<f64> {
    reply.result["pattern"]["y"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}
fn proportional(actual: &[f64], expected: &[f64], factor: f64) {
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected) {
        assert!(
            (a - factor * b).abs() < 1e-10 * (1. + (factor * b).abs()),
            "{a} vs {}",
            factor * b
        );
    }
}

#[test]
fn image_size_prompt_is_readonly_and_reset_keeps_references() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("image_001.tif");
    let b = temp.path().join("image_002.tif");
    image(&a, [24, 32], 10);
    image(&b, [16, 20], 30);
    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":a}));
    geometry(&mut s);
    call(
        &mut s,
        "mask_stroke",
        json!({"points":[[10,10]],"radius":3}),
    );
    call(
        &mut s,
        "integration_overlay",
        json!({"operation":"capture"}),
    );
    call(&mut s, "integration_image_background", json!({"path":a}));
    let before = call(&mut s, "state", json!({}));
    let pending = call(&mut s, "open_image", json!({"path":b}));
    assert_eq!(
        pending.result["imageChange"]["previousShape"],
        json!([24, 32])
    );
    assert_eq!(pending.result["imageChange"]["newShape"], json!([16, 20]));
    assert_eq!(pending.result["cancelled"], true);
    assert_eq!(call(&mut s, "state", json!({})).result, before.result);
    assert_eq!(
        call(&mut s, "next_image", json!({"direction":1})).result["imageChange"],
        pending.result["imageChange"]
    );
    let reset = call(
        &mut s,
        "open_image",
        json!({"path":b,"reset_calibration":true}),
    );
    assert_eq!(reset.result["calibrationReset"], true);
    assert_eq!(reset.result["state"]["calibrated"], false);
    assert_eq!(reset.result["state"]["shape"], json!([16, 20]));
    assert_eq!(reset.result["state"]["maskedPixels"], 0);
    assert!(reset.result["pattern"].is_null() && reset.result["cake"].is_null());
    assert_eq!(
        reset.result["state"]["integration"]["overlays"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(reset.result["state"]["integration"]["imageBackground"]["filename"].is_null());
    assert_eq!(invoke(&mut s, "integrate", json!({})).result["ok"], false);
    assert_eq!(
        invoke(
            &mut s,
            "integration_save_pattern",
            json!({"path":temp.path().join("stale.xy")})
        )
        .result["ok"],
        false
    );
    geometry(&mut s);
    assert!(call(&mut s, "state", json!({})).result["pattern"].is_object());
}

#[test]
fn same_shape_and_unreadable_image_preserve_geometry_and_rotations() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a.tif");
    let b = temp.path().join("b.tif");
    image(&a, [24, 32], 10);
    image(&b, [24, 32], 30);
    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":a}));
    geometry(&mut s);
    call(
        &mut s,
        "image_transform",
        json!({"operation":"rotate_right"}),
    );
    let before = call(&mut s, "state", json!({}));
    let same = call(&mut s, "open_image", json!({"path":b}));
    assert_eq!(
        same.result["state"]["geometry"],
        before.result["state"]["geometry"]
    );
    assert_eq!(same.result["state"]["shape"], json!([32, 24]));
    let state = call(&mut s, "state", json!({}));
    let missing = invoke(
        &mut s,
        "open_image",
        json!({"path":temp.path().join("missing.tif"),"reset_calibration":true}),
    );
    assert_eq!(missing.result["ok"], false);
    assert_eq!(call(&mut s, "state", json!({})).result, state.result);
    let reset = call(&mut s, "reset_calibration", json!({}));
    assert_eq!(reset.result["state"]["shape"], json!([24, 32]));
    assert_eq!(
        reset.result["state"]["calibration"]["setupConfirmed"],
        false
    );
}

#[test]
fn native_combination_scales_raw_contributions_keeps_masks_and_roundtrips() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("first.tif");
    let b = temp.path().join("second.tif");
    image(&a, [24, 32], 10);
    image(&b, [24, 32], 30);
    let mut s = Session::new(root());
    let host = call(&mut s, "__host__", json!({}));
    assert_eq!(host.result["runtime"], "rust");
    assert_eq!(host.result["engine"], "dioptrin");
    assert_eq!(host.result["qtApplication"], false);
    call(&mut s, "open_image", json!({"path":a}));
    geometry(&mut s);
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    call(&mut s, "open_image", json!({"path":b}));
    let combined = call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"cakes":true}),
    );
    assert_eq!(
        combined.result["state"]["combination"]["backends"]["pattern"],
        "Dioptrin · native Rust"
    );
    assert_eq!(
        combined.result["state"]["combination"]["backends"]["cake"],
        "Dioptrin · native Rust"
    );
    let initial = y(&combined);
    assert!(initial.iter().any(|v| *v > 0.));
    assert!(combined.result["cake"].is_object());
    let scaled = call(&mut s, "combination_settings", json!({"factor":3.}));
    proportional(&y(&scaled), &initial, 2.5);
    call(&mut s, "combination_settings", json!({"factor":1.}));
    let masked = call(
        &mut s,
        "mask_stroke",
        json!({"points":[[16,12]],"radius":100}),
    );
    proportional(&y(&masked), &initial, 0.5);
    let export = temp.path().join("combined.xy");
    call(&mut s, "save_combined_pattern", json!({"path":export}));
    assert!(
        std::fs::read_to_string(export)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .count()
            >= initial.len()
    );
    for (action, subtract) in [
        ("integration_save_pattern", true),
        ("export_pattern", false),
    ] {
        let output = temp.path().join(format!("{action}.xy"));
        call(
            &mut s,
            action,
            json!({"path":output,"subtract_background":subtract}),
        );
        let exported: Vec<f64> = std::fs::read_to_string(output)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .map(|line| line.split_whitespace().nth(1).unwrap().parse().unwrap())
            .collect();
        proportional(&exported, &y(&masked), 1.);
    }
    let project = temp.path().join("experiment.dio");
    call(&mut s, "save_project", json!({"path":project}));
    let mut restored = Session::new(root());
    let opened = call(&mut restored, "open_project", json!({"path":project}));
    assert_eq!(opened.result["state"]["combination"]["patterns"], true);
    assert_eq!(opened.result["state"]["combination"]["cakes"], true);
    proportional(&y(&opened), &y(&masked), 1.);
    let first = call(
        &mut restored,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    assert_eq!(first.result["state"]["maskedPixels"], 0);
    proportional(&y(&first), &y(&masked), 1.);
    let second = call(
        &mut restored,
        "configuration",
        json!({"operation":"select","index":1}),
    );
    assert_eq!(second.result["state"]["maskedPixels"], 24 * 32);
}

#[test]
fn capture_overlay_uses_combined_pattern_when_combination_is_active() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("det_a.tif");
    let b = temp.path().join("det_b.tif");
    image(&a, [24, 32], 10);
    image(&b, [24, 32], 50);

    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":a}));
    geometry(&mut s);
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    call(&mut s, "open_image", json!({"path":b}));

    // Select config 0 (intensity ~10) while combination combines 10 and 50 (~30).
    call(
        &mut s,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    let combined = call(&mut s, "combination_settings", json!({"patterns":true}));
    let combined_x = combined.result["pattern"]["x"].clone();
    let combined_y = combined.result["pattern"]["y"].clone();

    let captured = call(
        &mut s,
        "integration_overlay",
        json!({"operation":"capture"}),
    );
    let curves = captured.result["pattern"]["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 1);
    assert_eq!(curves[0]["name"], "Combined (2 detectors)");
    assert_eq!(curves[0]["x"], combined_x);
    assert_eq!(curves[0]["y"], combined_y);
}

#[test]
fn combination_outer_edge_trim_and_auto_match_factors_work_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("det_a.tif");
    let b = temp.path().join("det_b.tif");
    image(&a, [32, 32], 100);
    // Detector B has 100 counts/px at 2x distance (1/4 solid angle -> 4x brightness in Config-1 scale)
    // plus a 600x hot pixel in its farthest radial corner (row 0, col 0 -> pyFAI row 31, col 0),
    // which falls inside Detector A's overlap.
    let mut b_pixels = vec![100u16; 32 * 32];
    b_pixels[0] = 60_000;
    let mut encoder = tiff::encoder::TiffEncoder::new(std::fs::File::create(&b).unwrap()).unwrap();
    encoder
        .write_image::<tiff::encoder::colortype::Gray16>(32, 32, &b_pixels)
        .unwrap();
    drop(encoder);

    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":a}));
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.15,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
        }}),
    );
    call(
        &mut s,
        "integration_settings",
        json!({"bins":40,"cake_bins":12}),
    );
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    call(&mut s, "open_image", json!({"path":b}));
    // Place Detector B farther from the sample so its outer corner (31, 31) falls inside
    // Detector A's overlap rather than at the far end of the full combined pattern.
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.30,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
        }}),
    );

    // Default edge trim (5%) excludes Detector B's far corner hot pixel inside the overlap
    // without cutting the beginning or end of the full combined pattern, whereas 0% exposes it.
    let trimmed = call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"outer_edge_trim":0.05}),
    );
    let untrimmed = call(
        &mut s,
        "combination_settings",
        json!({"outer_edge_trim":0.0}),
    );
    let max_trimmed = y(&trimmed).into_iter().fold(0.0_f64, f64::max);
    let max_untrimmed = y(&untrimmed).into_iter().fold(0.0_f64, f64::max);
    assert!(
        max_untrimmed > max_trimmed * 5.0,
        "expected 0% trim to expose overlap corner spike ({max_untrimmed}) vs 5% trim ({max_trimmed})"
    );
    let trimmed_x: Vec<f64> = trimmed.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let untrimmed_x: Vec<f64> = untrimmed.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert!(
        (trimmed_x.first().unwrap() - untrimmed_x.first().unwrap()).abs() < 1e-12
            && (trimmed_x.last().unwrap() - untrimmed_x.last().unwrap()).abs() < 1e-12,
        "edge trim must not cut the start or end of the full combined pattern"
    );

    // Re-enable 5% outer trim and test all 4 factor matching algorithms (even starting from factor=0)
    call(
        &mut s,
        "combination_settings",
        json!({"outer_edge_trim":0.05,"factor":0.0}),
    );
    for method in ["median_ratio", "huber", "integral", "weighted_lsq"] {
        let matched = call(
            &mut s,
            "combination_settings",
            json!({"match_factors":true,"match_method":method,"match_reference":0}),
        );
        let f1 = matched.result["state"]["combination"]["configurations"][1]["factor"]
            .as_f64()
            .unwrap();
        assert!(
            (f1 - 0.25).abs() < 0.02,
            "method {method} expected ~0.25, got {f1}"
        );
        assert!(
            matched.result["combinationNotice"]
                .as_str()
                .unwrap()
                .contains("Matched factors")
        );
        assert_eq!(
            matched.result["state"]["combination"]["lastMatch"]["method"],
            method
        );
    }

    // Continuous auto-match: stays active across image reloads, persists in .dio projects,
    // and automatically turns off if the user manually overrides a non-reference factor.
    let auto_on = call(
        &mut s,
        "combination_settings",
        json!({"auto_match":true,"match_method":"median_ratio","match_reference":0,"outer_edge_trim":0.05}),
    );
    assert_eq!(auto_on.result["state"]["combination"]["autoMatch"], true);
    let f1_auto = auto_on.result["state"]["combination"]["configurations"][1]["factor"]
        .as_f64()
        .unwrap();
    assert!(
        (f1_auto - 0.25).abs() < 0.02,
        "expected ~0.25, got {f1_auto}"
    );

    // Load a 2x brighter image on Config 2 (still selected) -> auto-match re-runs automatically!
    let b2 = temp.path().join("det_b_brighter.tif");
    image(&b2, [32, 32], 200);
    let reloaded = call(&mut s, "open_image", json!({"path": b2}));
    assert_eq!(reloaded.result["state"]["combination"]["autoMatch"], true);
    let f1_reloaded = reloaded.result["state"]["combination"]["configurations"][1]["factor"]
        .as_f64()
        .unwrap();
    assert!(
        (f1_reloaded - 0.125).abs() < 0.01,
        "continuous auto-match should rescale on reload to ~0.125, got {f1_reloaded}"
    );

    // Verify outer_edge_trim, match_method, and auto_match round-trip through .dio project save/open
    let dio = temp.path().join("combo_settings.dio");
    call(
        &mut s,
        "combination_settings",
        json!({"outer_edge_trim":0.12,"match_method":"integral"}),
    );
    call(&mut s, "save_project", json!({"path":dio}));
    let mut restored = Session::new(root());
    let opened = call(&mut restored, "open_project", json!({"path":dio}));
    assert!(
        (opened.result["state"]["combination"]["outerEdgeTrim"]
            .as_f64()
            .unwrap()
            - 0.12)
            .abs()
            < 1e-12
    );
    assert_eq!(
        opened.result["state"]["combination"]["matchMethod"],
        "integral"
    );
    assert_eq!(opened.result["state"]["combination"]["autoMatch"], true);

    // Manually editing a non-reference detector's factor turns off continuous auto-match.
    let manual_override = call(
        &mut restored,
        "combination_settings",
        json!({"factor": 0.77}),
    );
    assert_eq!(
        manual_override.result["state"]["combination"]["autoMatch"],
        false
    );

    // Combined pattern and per-detector contribution curves share Config 1's single-detector
    // intensity scale at the same 2theta coordinate, not raw steradian-divided values (~10^8).
    let combined_now = call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"outer_edge_trim":0.05}),
    );
    call(&mut s, "combination_settings", json!({"patterns":false}));
    let single_cfg0 = call(
        &mut s,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    let single_x: Vec<f64> = single_cfg0.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let single_vals = y(&single_cfg0);

    let combined_xs: Vec<f64> = combined_now.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let combined_vals = y(&combined_now);
    let probe = 4usize.min(combined_vals.len() - 1);
    let target_x = combined_xs[probe];
    let nearest_single_idx = single_x
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - target_x).abs().total_cmp(&(*b - target_x).abs()))
        .map(|(i, _)| i)
        .unwrap();
    let single_at_target = single_vals[nearest_single_idx];
    let combined_at_probe = combined_vals[probe];
    assert!(
        (combined_at_probe - single_at_target).abs() <= 0.15 * single_at_target.abs().max(1.0),
        "expected Config 1 scale (~{single_at_target} at x={target_x:.2}), got {combined_at_probe}"
    );
    let contrib = combined_now.result["pattern"]["combinationCurves"]
        .as_array()
        .unwrap();
    assert_eq!(contrib.len(), 2);
    for (idx, c) in contrib.iter().enumerate() {
        let cx: Vec<f64> = c["x"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let cy: Vec<Option<f64>> = c["y"]
            .as_array()
            .unwrap()
            .iter()
            .map(Value::as_f64)
            .collect();
        let c_idx = cx
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (*a - target_x).abs().total_cmp(&(*b - target_x).abs()))
            .map(|(i, _)| i)
            .unwrap();
        let cat = cy[c_idx].expect("finite contribution at probe x");
        assert!(
            (cat - combined_at_probe).abs() <= 0.05 * combined_at_probe.abs().max(1.0),
            "contribution {idx} should match combined scale (~{combined_at_probe}), got {cat}"
        );
    }
}

#[test]
fn unequal_detectors_and_combined_units_keep_independent_geometry() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("first.tif");
    let b = temp.path().join("second.tif");
    image(&a, [24, 32], 10);
    image(&b, [16, 20], 30);
    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":a}));
    geometry(&mut s);
    let first = call(&mut s, "state", json!({})).result["state"]["geometry"].clone();
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    call(
        &mut s,
        "open_image",
        json!({"path":b,"reset_calibration":true}),
    );
    geometry(&mut s);
    call(&mut s, "settings", json!({"unit":"q_A^-1"}));
    let combined = call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"cakes":true}),
    );
    assert_eq!(combined.result["pattern"]["unit"], "q_A^-1");
    assert_eq!(combined.result["cake"]["unit"], "q_A^-1");
    assert!(y(&combined).iter().all(|v| v.is_finite()));
    let d = call(&mut s, "settings", json!({"unit":"d_A"}));
    // Unit buttons retain the shared cake's scientific source grid.
    assert_eq!(d.result["cake"]["unit"], "q_A^-1");
    assert_eq!(
        d.result["cake"]["bufferId"],
        combined.result["cake"]["bufferId"]
    );
    let x = d.result["pattern"]["x"].as_array().unwrap();
    assert!(x[0].as_f64().unwrap() > x.last().unwrap().as_f64().unwrap());
    let one = call(
        &mut s,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    assert_eq!(one.result["state"]["shape"], json!([24, 32]));
    assert_eq!(one.result["state"]["geometry"], first);
}

#[test]
fn variable_size_frames_use_the_same_change_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("variable.tif");
    let mut encoder =
        tiff::encoder::TiffEncoder::new(std::fs::File::create(&file).unwrap()).unwrap();
    encoder
        .write_image::<tiff::encoder::colortype::Gray16>(32, 24, &vec![10; 32 * 24])
        .unwrap();
    encoder
        .write_image::<tiff::encoder::colortype::Gray16>(20, 16, &vec![30; 20 * 16])
        .unwrap();
    drop(encoder);
    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":file}));
    geometry(&mut s);
    let before = call(&mut s, "state", json!({}));
    let pending = call(&mut s, "next_image", json!({"direction":1}));
    assert_eq!(pending.result["imageChange"]["frame"], 1);
    assert_eq!(pending.result["imageChange"]["newShape"], json!([16, 20]));
    assert_eq!(call(&mut s, "state", json!({})).result, before.result);
    let accepted = call(
        &mut s,
        "open_image",
        json!({"path":file,"frame":1,"reset_calibration":true}),
    );
    assert_eq!(accepted.result["state"]["shape"], json!([16, 20]));
    assert_eq!(accepted.result["state"]["calibrated"], false);
}

#[test]
fn individual_and_combined_cake_clicks_respect_radial_units_and_preserve_inspection_on_error() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("detector.tif");
    image(&source, [24, 32], 10);
    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path":source}));
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.15,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
        }}),
    );
    call(
        &mut s,
        "integration_settings",
        json!({"bins":24,"cake_bins":12}),
    );
    let theta: f64 = 0.5;
    let q = 4. * std::f64::consts::PI * (theta.to_radians() / 2.).sin() / 0.4;
    let spacing = 2. * std::f64::consts::PI / q;
    for combined in [false, true] {
        if combined {
            call(&mut s, "configuration", json!({"operation":"duplicate"}));
            call(
                &mut s,
                "combination_settings",
                json!({"cakes":true,"patterns":true}),
            );
        }
        let expected_cake_unit = if combined { "q_A^-1" } else { "2th_deg" };
        for display_unit in ["2th_deg", "q_A^-1", "d_A"] {
            let state = call(&mut s, "settings", json!({"unit":display_unit}));
            assert_eq!(
                state.result["cake"]["unit"],
                expected_cake_unit // Individual cake starts on 2th_deg; combined cake starts in d_A (Q grid); display units do not rebin it.
            );
            for (unit, x) in [("2th_deg", theta), ("q_A^-1", q), ("d_A", spacing)] {
                let selected = call(
                    &mut s,
                    "validation_position",
                    json!({"source":"cake","unit":unit,"x":x,"azimuth":393.}),
                );
                let linked = &selected.result["linked"];
                assert!((linked["twoTheta"].as_f64().unwrap() - theta).abs() < 1e-12);
                let expected = match display_unit {
                    "q_A^-1" => q,
                    "d_A" => spacing,
                    _ => theta,
                };
                assert!((linked["radial"].as_f64().unwrap() - expected).abs() < 1e-10);
                assert_eq!(linked["azimuth"], 33.);
                assert!(
                    linked["contours"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|line| !line["points"].as_array().unwrap().is_empty())
                );
            }
            // Map/frame restoration sends physical 2θ without a unit, even in Q/d mode.
            let before = call(
                &mut s,
                "validation_position",
                json!({"source":"cake","x":theta,"azimuth":33.}),
            );
            for payload in [
                json!({"unit":"unknown","x":theta}),
                json!({"unit":null,"x":theta}),
                json!({"unit":"q_A^-1","x":1000.}),
                json!({"unit":"2th_deg","x":-1.}),
            ] {
                let mut args = json!({"source":"cake"});
                args.as_object_mut()
                    .unwrap()
                    .extend(payload.as_object().unwrap().clone());
                assert_eq!(
                    invoke(&mut s, "validation_position", args).result["ok"],
                    false
                );
                assert_eq!(
                    call(&mut s, "state", json!({})).result["linked"],
                    before.result["linked"]
                );
            }
        }
    }
}

#[test]
fn combined_pattern_and_cake_caches_invalidate_on_mask_errors_and_geometry_changes() {
    for method in ["pyfai", "polygon"] {
        let temp = tempfile::tempdir().unwrap();
        let source_a = temp.path().join("det_a.tif");
        let source_b = temp.path().join("det_b.tif");
        image(&source_a, [24, 32], 10);
        image(&source_b, [24, 32], 500);
        let mut s = Session::new(root());
        call(&mut s, "open_image", json!({"path": source_a}));
        call(
            &mut s,
            "manual_geometry",
            json!({"convention":"pyfai","values":{
                "dist":0.15,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
                "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
            }}),
        );
        call(
            &mut s,
            "integration_settings",
            json!({"bins":24,"cake_bins":12,"method":method,"poisson_errors":false}),
        );
        call(&mut s, "configuration", json!({"operation":"duplicate"}));
        call(&mut s, "open_image", json!({"path": source_b}));
        let combined = call(
            &mut s,
            "combination_settings",
            json!({"patterns":true,"cakes":true}),
        );
        let base_y = combined.result["pattern"]["y"].clone();
        let base_cake_id = combined.result["cake"]["bufferId"].clone();
        assert!(combined.result["pattern"]["sigma"].is_null());

        // Switching configurations with unchanged inputs hits the pattern cache and keeps y identical.
        let switched = call(
            &mut s,
            "configuration",
            json!({"operation":"select","index":0}),
        );
        assert_eq!(switched.result["pattern"]["y"], base_y);
        assert_eq!(switched.result["cake"]["bufferId"], base_cake_id);

        // Masking detector 1 must invalidate both combined pattern and combined cake caches.
        let masked = call(
            &mut s,
            "mask_edit",
            json!({"operation":"rectangle","points":[[0,0],[32,24]]}),
        );
        assert_ne!(masked.result["pattern"]["y"], base_y);
        assert_ne!(masked.result["cake"]["bufferId"], base_cake_id);

        // Enabling poisson_errors after a cached errors-off combined pattern must produce sigma.
        let with_errors = call(
            &mut s,
            "integration_settings",
            json!({"poisson_errors":true}),
        );
        let sigma = with_errors.result["pattern"]["sigma"].as_array().unwrap();
        assert_eq!(
            sigma.len(),
            with_errors.result["pattern"]["y"].as_array().unwrap().len()
        );
        assert!(sigma.iter().any(|v| v.as_f64().unwrap_or(0.0) > 0.0));

        // Changing detector geometry must recompute cached radial coverage.
        let before_x = with_errors.result["pattern"]["x"].clone();
        let moved_geom = call(
            &mut s,
            "manual_geometry",
            json!({"convention":"pyfai","values":{
                "dist":0.08,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
                "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
            }}),
        );
        assert_ne!(moved_geom.result["pattern"]["x"], before_x);
    }
}

#[test]
fn combined_unequal_geometry_scale_contributions_inactive_match_and_deadlock_fix() {
    let temp = tempfile::tempdir().unwrap();
    let source_a = temp.path().join("det_near.tif");
    let source_b = temp.path().join("det_far.tif");
    image(&source_a, [24, 32], 100);
    image(&source_b, [24, 32], 50);

    let mut s = Session::new(root());
    call(&mut s, "open_image", json!({"path": source_a}));
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.15,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
        }}),
    );
    call(
        &mut s,
        "integration_settings",
        json!({"bins":40,"cake_bins":12,"method":"pyfai","poisson_errors":false}),
    );

    // Config 2 at 2x distance -> 1/4 solid angle -> 50 counts/px corresponds to ~200 in Config-1 scale.
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    call(&mut s, "open_image", json!({"path": source_b}));
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.30,"poni1":0.0012,"poni2":0.0016,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.0001,"pixel2":0.0001,"polarization_factor":0.99
        }}),
    );

    // Switch back to Config 1 so Config 2 is INACTIVE when we match factors.
    call(
        &mut s,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    let combined = call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"cakes":true,"outer_edge_trim":0.05}),
    );
    let curves = combined.result["pattern"]["combinationCurves"]
        .as_array()
        .unwrap();
    assert_eq!(curves.len(), 2);
    let mean_defined = |curve: &Value| -> f64 {
        let vals: Vec<f64> = curve["y"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_f64)
            .collect();
        vals.iter().sum::<f64>() / vals.len() as f64
    };
    let c0_before = mean_defined(&curves[0]);
    let c1_before = mean_defined(&curves[1]);
    // Both curves stay on Config 1's natural intensity scale (not ~1e9 sr^-1).
    assert!((c0_before - 100.0).abs() < 15.0, "c0_before={c0_before}");
    assert!((c1_before - 200.0).abs() < 25.0, "c1_before={c1_before}");

    // Capturing 1D pattern background while Combine patterns is on must return a clear error.
    let bkg_capture = invoke(
        &mut s,
        "integration_overlay",
        json!({"operation":"capture_background"}),
    );
    assert_eq!(bkg_capture.result["ok"], false);

    // Match factors with Config 1 as reference while Config 2 is inactive.
    let matched = call(
        &mut s,
        "combination_settings",
        json!({"match_factors":true,"match_method":"median_ratio","match_reference":0}),
    );
    let configs = matched.result["state"]["combination"]["configurations"]
        .as_array()
        .unwrap();
    let f0 = configs[0]["factor"].as_f64().unwrap();
    let f1 = configs[1]["factor"].as_f64().unwrap();
    assert!((f0 - 1.0).abs() < 1e-12);
    assert!((f1 - 0.5).abs() < 0.05, "expected ~0.5, got {f1}");

    let curves_after = matched.result["pattern"]["combinationCurves"]
        .as_array()
        .unwrap();
    let c0_after = mean_defined(&curves_after[0]);
    let c1_after = mean_defined(&curves_after[1]);
    assert!(
        (c0_after - c1_after).abs() < 5.0,
        "matched contributions should align: c0={c0_after}, c1={c1_after}"
    );

    // Switching to Config 2 and turning off Combine patterns must show the updated matched factor!
    call(
        &mut s,
        "configuration",
        json!({"operation":"select","index":1}),
    );
    let single_c2 = call(&mut s, "combination_settings", json!({"patterns":false}));
    let single_y: Vec<f64> = single_c2.result["pattern"]["y"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_f64)
        .filter(|&v| v > 0.0)
        .collect();
    let mean_single = single_y.iter().sum::<f64>() / single_y.len() as f64;
    assert!(
        (mean_single - 25.0).abs() < 5.0,
        "inactive config single pattern must reflect matched factor ~0.5 (50*0.5=25), got {mean_single}"
    );

    // Deadlock regression test: enable both patterns & cakes, make a 3rd config unready (no image),
    // and verify turning off patterns / cakes individually succeeds while turning them on still fails.
    call(
        &mut s,
        "combination_settings",
        json!({"patterns":true,"cakes":true}),
    );
    let poni = temp.path().join("det_far.poni");
    call(&mut s, "save_calibration", json!({"path": poni}));
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    let unready = call(
        &mut s,
        "open_calibration",
        json!({"path": poni, "clear_image": true}),
    );
    assert_eq!(unready.result["state"]["combination"]["ready"], false);
    let disable_patterns = call(&mut s, "combination_settings", json!({"patterns":false}));
    assert_eq!(
        disable_patterns.result["state"]["combination"]["patterns"],
        false
    );
    assert_eq!(
        disable_patterns.result["state"]["combination"]["cakes"],
        true
    );

    let enable_while_unready = invoke(&mut s, "combination_settings", json!({"patterns":true}));
    assert_eq!(enable_while_unready.result["ok"], false);

    let disable_cakes = call(&mut s, "combination_settings", json!({"cakes":false}));
    assert_eq!(disable_cakes.result["state"]["combination"]["cakes"], false);
}

#[test]
fn combined_patterns_phase_lines_cover_full_combined_range() {
    let temp = tempfile::tempdir().unwrap();
    let source_low = temp.path().join("det_low.tif");
    let source_high = temp.path().join("det_high.tif");
    image(&source_low, [32, 32], 100);
    image(&source_high, [32, 32], 100);

    let mut s = Session::new(root());
    // Config 1: low-2theta detector (~0..15 deg at wavelength 0.4 A).
    call(&mut s, "open_image", json!({"path": source_low}));
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.16,"poni1":0.032,"poni2":0.032,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.002,"pixel2":0.002,"polarization_factor":0.99
        }}),
    );
    call(
        &mut s,
        "integration_settings",
        json!({"bins":60,"cake_bins":12,"method":"pyfai","poisson_errors":false}),
    );

    // Config 2: tilted high-2theta detector extending past 30 deg.
    call(&mut s, "configuration", json!({"operation":"duplicate"}));
    call(&mut s, "open_image", json!({"path": source_high}));
    call(
        &mut s,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.16,"poni1":0.032,"poni2":0.032,"rot1":0.35,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.002,"pixel2":0.002,"polarization_factor":0.99
        }}),
    );

    // Switch back to Config 1 (low-2theta) with Combine patterns OFF.
    let cfg1 = call(
        &mut s,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    let cfg1_x_max = cfg1.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_f64)
        .fold(0.0, f64::max);
    assert!(
        cfg1_x_max < 20.0,
        "expected low-angle Config 1, got {cfg1_x_max}"
    );

    // Find a crystal-structure phase from the bundled catalog (e.g. Au / MgO).
    let catalog = call(&mut s, "integration_phase_catalog", json!({"query":"Au"}));
    let entry = catalog.result["phaseCatalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["diffraction"] == true && e["defaultReference"].as_i64().unwrap_or(-1) >= 0)
        .expect("bundled crystal phase");
    let mat_id = entry["id"].as_str().unwrap().to_owned();
    let ref_idx = entry["defaultReference"].as_i64().unwrap();

    // 1) Load phase while Config 1 is active and Combine patterns is OFF.
    let loaded_single = call(
        &mut s,
        "integration_phase",
        json!({"operation":"load_database","material_id":mat_id,"reference":ref_idx}),
    );
    let single_max_line = loaded_single.result["pattern"]["phaseLines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["x"].as_f64())
        .fold(0.0, f64::max);
    assert!(
        single_max_line < cfg1_x_max + 3.0,
        "expected initial reflections limited near Config 1 ({cfg1_x_max}), got {single_max_line}"
    );

    // 2) Turn Combine patterns ON while Config 1 (low-2theta) remains selected:
    //    existing phase reflections must automatically extend across Config 2's range.
    let combined = call(&mut s, "combination_settings", json!({"patterns":true}));
    let combined_x_max = combined.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_f64)
        .fold(0.0, f64::max);
    assert!(
        combined_x_max > cfg1_x_max + 10.0,
        "expected combined pattern ({combined_x_max}) wider than Config 1 ({cfg1_x_max})"
    );
    let combined_max_line = combined.result["pattern"]["phaseLines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["x"].as_f64())
        .fold(0.0, f64::max);
    assert!(
        combined_max_line > cfg1_x_max + 8.0,
        "expected combined phase lines ({combined_max_line}) to cover Config 2 beyond Config 1 ({cfg1_x_max})"
    );

    // 3) Suggesting minimumDSpacing for file import while Config 1 is selected with Combine
    //    patterns ON must also reflect the combined pattern's high-2theta range, and loading
    //    a second phase must immediately include reflections across the full combined range.
    let import_info = call(
        &mut s,
        "integration_phase_files",
        json!({"paths":[temp.path().join("dummy.cif")]}),
    );
    let suggested_d_min = import_info.result["phaseImport"]["minimumDSpacing"]
        .as_f64()
        .unwrap();
    let cfg1_d_min = 0.4 / (2.0 * (cfg1_x_max.to_radians() / 2.0).sin());
    assert!(
        suggested_d_min < cfg1_d_min * 0.7,
        "expected combined minimumDSpacing ({suggested_d_min}) << Config 1 d_min ({cfg1_d_min})"
    );

    let catalog2 = call(&mut s, "integration_phase_catalog", json!({"query":"MgO"}));
    let entry2 = catalog2.result["phaseCatalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["diffraction"] == true && e["defaultReference"].as_i64().unwrap_or(-1) >= 0)
        .expect("bundled MgO phase");
    let loaded_combined = call(
        &mut s,
        "integration_phase",
        json!({
            "operation":"load_database",
            "material_id":entry2["id"],
            "reference":entry2["defaultReference"]
        }),
    );
    let second_phase_max_line = loaded_combined.result["pattern"]["phaseLines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["phaseIndex"] == 1)
        .filter_map(|l| l["x"].as_f64())
        .fold(0.0, f64::max);
    assert!(
        second_phase_max_line > cfg1_x_max + 8.0,
        "expected newly loaded phase ({second_phase_max_line}) to span combined range beyond Config 1 ({cfg1_x_max})"
    );

    // 4) Switching to q_A^-1 and editing pressure while Combine patterns is ON keeps
    //    combined phase lines covering the full Q range.
    let q_combined = call(&mut s, "integration_settings", json!({"unit":"q_A^-1"}));
    let q_max = q_combined.result["pattern"]["x"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_f64)
        .fold(0.0, f64::max);
    let q_edited = call(
        &mut s,
        "integration_phase",
        json!({"operation":"update","index":0,"pressure":10.0}),
    );
    let q_max_line = q_edited.result["pattern"]["phaseLines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["phaseIndex"] == 0)
        .filter_map(|l| l["x"].as_f64())
        .fold(0.0, f64::max);
    assert!(
        q_max_line > q_max * 0.85,
        "expected Q-space combined phase lines ({q_max_line}) near combined Q max ({q_max})"
    );

    // 5) Manual reflection edits on an editable copy must NOT be overwritten when
    //    turning Combine patterns off and back on, nor across .dio save/open.
    call(&mut s, "combination_settings", json!({"patterns":false}));
    call(&mut s, "integration_settings", json!({"unit":"2th_deg"}));
    call(
        &mut s,
        "integration_phase",
        json!({"operation":"editor_copy","index":0}),
    );
    let custom_idx = 2;
    call(
        &mut s,
        "integration_phase",
        json!({"operation":"reflection","index":custom_idx,"action":"clear"}),
    );
    call(
        &mut s,
        "integration_phase",
        json!({"operation":"reflection","index":custom_idx,"action":"add"}),
    );
    let recombined = call(&mut s, "combination_settings", json!({"patterns":true}));
    let custom_lines_after: Vec<_> = recombined.result["pattern"]["phaseLines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["phaseIndex"] == custom_idx)
        .collect();
    assert_eq!(
        custom_lines_after.len(),
        1,
        "manual reflection edit must not be wiped by auto range extension"
    );

    // Save & reopen .dio project: manual reflection phase keeps auto_minimum=false.
    let proj_path = temp.path().join("phase_range.dio");
    call(&mut s, "save_project", json!({"path": proj_path}));
    let mut s_reopen = Session::new(root());
    let reopened = call(&mut s_reopen, "open_project", json!({"path": proj_path}));
    let custom_lines_reopened: Vec<_> = reopened.result["pattern"]["phaseLines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["phaseIndex"] == custom_idx)
        .collect();
    assert_eq!(
        custom_lines_reopened.len(),
        1,
        "manual reflection edit must persist auto_minimum=false across .dio save/load"
    );

    // 6) Shared undo history in Config 1 survives auto range extension in Config 2.
    let mut s_hist = Session::new(root());
    call(&mut s_hist, "open_image", json!({"path": source_low}));
    call(
        &mut s_hist,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.16,"poni1":0.032,"poni2":0.032,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.002,"pixel2":0.002,"polarization_factor":0.99
        }}),
    );
    call(
        &mut s_hist,
        "integration_phase",
        json!({"operation":"load_database","material_id":mat_id,"reference":ref_idx}),
    );
    call(
        &mut s_hist,
        "configuration",
        json!({"operation":"duplicate"}),
    );
    call(&mut s_hist, "open_image", json!({"path": source_high}));
    call(
        &mut s_hist,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.16,"poni1":0.032,"poni2":0.032,"rot1":0.35,"rot2":0.,"rot3":0.,
            "wavelength":4e-11,"pixel1":0.002,"pixel2":0.002,"polarization_factor":0.99
        }}),
    );
    // Switch back to Config 1: its phase load undo entry must still be available and undoable!
    let back_c1 = call(
        &mut s_hist,
        "configuration",
        json!({"operation":"select","index":0}),
    );
    assert_eq!(
        back_c1.result["state"]["calibration"]["canUndo"], true,
        "auto phase range extension in Config 2 must not wipe Config 1's shared undo history"
    );
    let undone = call(&mut s_hist, "undo_calibration", json!({}));
    assert_eq!(
        undone.result["state"]["integration"]["phases"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "undoing Config 1's preserved phase load entry should remove the phase"
    );

    // 7) Long-wavelength Cu K-alpha (1.5406 A) without a pattern still loads phases cleanly
    //    (d_floor > lambda/2).
    let mut s_cu = Session::new(root());
    call(
        &mut s_cu,
        "manual_geometry",
        json!({"convention":"pyfai","values":{
            "dist":0.16,"poni1":0.032,"poni2":0.032,"rot1":0.,"rot2":0.,"rot3":0.,
            "wavelength":1.5406e-10,"pixel1":0.002,"pixel2":0.002,"polarization_factor":0.99
        }}),
    );
    let cu_loaded = call(
        &mut s_cu,
        "integration_phase",
        json!({"operation":"load_database","material_id":mat_id,"reference":ref_idx}),
    );
    assert_eq!(cu_loaded.result["ok"], true);
}
