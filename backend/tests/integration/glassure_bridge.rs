#![cfg(feature = "dioptrin")]
use dioptas_backend::{
    Session,
    protocol::{Reply, Request},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn root() -> PathBuf {
    dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap()
}

fn call(session: &mut Session, action: &str, payload: Value) -> Reply {
    let reply = session.invoke(&Request {
        id: 1,
        action: action.into(),
        payload,
        cached_buffers: vec![],
    });
    assert_eq!(reply.result["ok"], true, "{action}: {}", reply.result);
    reply
}

fn call_err(session: &mut Session, action: &str, payload: Value) -> String {
    let reply = session.invoke(&Request {
        id: 1,
        action: action.into(),
        payload,
        cached_buffers: vec![],
    });
    assert_eq!(reply.result["ok"], false, "{action} unexpectedly succeeded");
    reply.result["error"].as_str().unwrap().to_string()
}

fn f64_vec(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.as_f64().unwrap())
        .collect()
}

fn decode_f64_buffer(reply: &Reply, descriptor: &Value) -> Vec<f64> {
    assert_eq!(descriptor["dtype"], "f64le");
    let buffer_id = descriptor["bufferId"].as_str().unwrap();
    let count = descriptor["count"].as_u64().unwrap() as usize;
    let offset = descriptor["offset"].as_u64().unwrap() as usize;
    let length = descriptor["length"].as_u64().unwrap() as usize;
    let buffer = reply
        .buffers
        .iter()
        .find(|b| b.id == buffer_id)
        .expect("missing f64le buffer");
    assert_eq!(buffer.bytes.len(), count * 8);
    assert!(offset + length <= count);
    (offset..offset + length)
        .map(|idx| f64::from_le_bytes(buffer.bytes[idx * 8..(idx + 1) * 8].try_into().unwrap()))
        .collect()
}

fn write_npy_f64(path: &Path, shape: [usize; 2], values: &[f64]) {
    let mut header = format!(
        "{{'descr': '<f8', 'fortran_order': False, 'shape': ({}, {}), }}",
        shape[0], shape[1]
    );
    while (10 + header.len() + 1) % 64 != 0 {
        header.push(' ');
    }
    header.push('\n');
    let mut bytes = b"\x93NUMPY\x01\x00".to_vec();
    bytes.extend_from_slice(&(header.len() as u16).to_le_bytes());
    bytes.extend_from_slice(header.as_bytes());
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}

fn write_poni(path: &Path, wavelength_m: f64) {
    fs::write(
        path,
        format!(
            "PixelSize1: 0.0001\n\
             PixelSize2: 0.0001\n\
             Distance: 0.15\n\
             Poni1: 0.0024\n\
             Poni2: 0.0032\n\
             Rot1: 0.0\n\
             Rot2: 0.0\n\
             Rot3: 0.0\n\
             SplineFile: None\n\
             Wavelength: {wavelength_m}\n"
        ),
    )
    .unwrap();
}

#[test]
fn integration_glassure_patterns_requires_calibration_with_wavelength() {
    let temp = tempfile::tempdir().unwrap();
    let sample = temp.path().join("sample.npy");
    write_npy_f64(&sample, [32, 40], &vec![100.0; 32 * 40]);

    let mut session = Session::new(root());
    call(&mut session, "open_image", json!({"path": sample}));
    let err = call_err(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(
        err,
        "Calibration with wavelength is required before sending patterns to Glassure."
    );
}

#[test]
fn integration_glassure_patterns_extracts_exact_2d_background_without_mutating_session() {
    let temp = tempfile::tempdir().unwrap();
    let shape = [48, 64];
    let n = shape[0] * shape[1];
    let sample_pixels: Vec<f64> = (0..n).map(|i| 500.0 + (i % 29) as f64 * 12.5).collect();
    let bkg_pixels: Vec<f64> = (0..n).map(|i| 80.0 + (i % 17) as f64 * 3.0).collect();
    let flat_pixels: Vec<f64> = (0..n).map(|i| 0.9 + (i % 11) as f64 * 0.02).collect();

    let sample_path = temp.path().join("sample_ceo2.npy");
    let bkg_path = temp.path().join("empty_capillary.npy");
    let flat_path = temp.path().join("flat.npy");
    let poni_path = temp.path().join("det.poni");
    write_npy_f64(&sample_path, shape, &sample_pixels);
    write_npy_f64(&bkg_path, shape, &bkg_pixels);
    write_npy_f64(&flat_path, shape, &flat_pixels);
    write_poni(&poni_path, 0.3344e-10);

    let mut session = Session::new(root());
    call(&mut session, "open_calibration", json!({"path": poni_path}));
    call(&mut session, "open_image", json!({"path": sample_path}));
    call(
        &mut session,
        "integration_settings",
        json!({"unit": "2th_deg", "bins": 80, "trim_zeros": true}),
    );
    call(
        &mut session,
        "integration_flat_field",
        json!({"path": flat_path, "enabled": true}),
    );
    call(
        &mut session,
        "integration_image_background",
        json!({"path": bkg_path, "scale": 1.35, "offset": 0.0}),
    );

    let state_before = call(&mut session, "state", json!({}));
    let rev_before = state_before.result["state"]["revision"].as_u64().unwrap();
    let diag_before = call(&mut session, "integration_diagnostics", json!({}));
    assert_eq!(state_before.result["state"]["unit"], "2th_deg");

    let glassure = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(glassure.result["backgroundKind"], "image2d");
    assert_eq!(glassure.result["backgroundName"], "empty_capillary.npy");
    assert_eq!(glassure.result["backgroundScale"], 1.35);
    assert_eq!(glassure.result["hasMultipleBackgrounds"], false);
    assert_eq!(glassure.result["name"], "sample_ceo2");
    assert_eq!(
        glassure.result["sourcePath"],
        dunce::canonicalize(&sample_path)
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    assert!(glassure.result["frameIndex"].is_null());
    assert!((glassure.result["wavelengthAngstrom"].as_f64().unwrap() - 0.3344).abs() < 1e-12);

    let sample_q = f64_vec(&glassure.result["sample"]["q"]);
    let sample_y = f64_vec(&glassure.result["sample"]["intensity"]);
    let unsub_q = f64_vec(&glassure.result["unsubtractedSample"]["q"]);
    let unsub_y = f64_vec(&glassure.result["unsubtractedSample"]["intensity"]);
    let bkg_q = f64_vec(&glassure.result["background"]["q"]);
    let bkg_y = f64_vec(&glassure.result["background"]["intensity"]);

    assert!(!sample_q.is_empty());
    assert!(sample_q.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(sample_q, unsub_q);
    assert_eq!(sample_q, bkg_q);

    // Since background offset is zero and integration is linear in pixel values,
    // sample == unsubtractedSample - scale * unscaledBackground on every bin.
    for i in 0..sample_q.len() {
        let expected = unsub_y[i] - 1.35 * bkg_y[i];
        assert!(
            (sample_y[i] - expected).abs() < 1e-9 * (1.0 + expected.abs()),
            "bin {i}: sample={}, expected={expected}",
            sample_y[i]
        );
    }

    // Compare integrated unscaled background directly against loading the
    // background image itself as the primary image with identical flat-field & q grid.
    let no_bg_reply = call(
        &mut session,
        "integration_glassure_patterns",
        json!({"include_background": false}),
    );
    assert!(no_bg_reply.result["background"].is_null());
    assert_eq!(no_bg_reply.result["backgroundKind"], "image2d");
    assert_eq!(no_bg_reply.result["sample"], glassure.result["sample"]);
    assert_eq!(
        no_bg_reply.result["unsubtractedSample"],
        glassure.result["unsubtractedSample"]
    );

    // Session state and live integration engine diagnostics must remain completely unmutated.
    let state_after = call(&mut session, "state", json!({}));
    let diag_after = call(&mut session, "integration_diagnostics", json!({}));
    assert_eq!(
        diag_after.result["integrationDiagnostics"],
        diag_before.result["integrationDiagnostics"]
    );
    assert_eq!(
        state_after.result["state"]["revision"].as_u64().unwrap(),
        rev_before
    );
    assert_eq!(state_after.result["state"]["unit"], "2th_deg");
    assert_eq!(
        state_after.result["state"]["integration"]["imageBackground"]["scale"],
        1.35
    );
    assert_eq!(
        state_after.result["pattern"],
        state_before.result["pattern"]
    );

    // Verify independent reference: opening empty_capillary.npy without 2D
    // background gives identical q/intensity to Glassure's extracted `background`.
    let mut ref_session = Session::new(root());
    call(
        &mut ref_session,
        "open_calibration",
        json!({"path": poni_path}),
    );
    call(&mut ref_session, "open_image", json!({"path": bkg_path}));
    call(
        &mut ref_session,
        "integration_settings",
        json!({"unit": "q_A^-1", "bins": 80, "trim_zeros": true}),
    );
    call(
        &mut ref_session,
        "integration_flat_field",
        json!({"path": flat_path, "enabled": true}),
    );
    let ref_pattern = call(&mut ref_session, "state", json!({}));
    let ref_q = f64_vec(&ref_pattern.result["pattern"]["x"]);
    let ref_y = f64_vec(&ref_pattern.result["pattern"]["y"]);
    assert_eq!(bkg_q, ref_q);
    for (actual, expected) in bkg_y.iter().zip(ref_y.iter()) {
        assert!((actual - expected).abs() < 1e-11 * (1.0 + expected.abs()));
    }

    // Dedicated glassure_engine must leave interactive self.engine diagnostics untouched.
    let diag_before = call(&mut session, "integration_diagnostics", json!({}));
    let before_builds = diag_before.result["integrationDiagnostics"]["patternPlanBuilds"]
        .as_u64()
        .unwrap();
    call(&mut session, "integration_glassure_patterns", json!({}));
    let diag_after = call(&mut session, "integration_diagnostics", json!({}));
    assert_eq!(
        diag_after.result["integrationDiagnostics"]["patternPlanBuilds"]
            .as_u64()
            .unwrap(),
        before_builds
    );
}

#[test]
fn integration_glassure_patterns_supports_1d_overlay_and_chebyshev_backgrounds() {
    let temp = tempfile::tempdir().unwrap();
    let shape = [32, 48];
    let n = shape[0] * shape[1];
    let pixels: Vec<f64> = (0..n)
        .map(|i| 1000.0 + ((i * 7) % 50) as f64 * 10.0)
        .collect();

    let sample_path = temp.path().join("sample.npy");
    let poni_path = temp.path().join("det.poni");
    write_npy_f64(&sample_path, shape, &pixels);
    write_poni(&poni_path, 0.25e-10);

    let mut session = Session::new(root());
    call(&mut session, "open_calibration", json!({"path": poni_path}));
    call(&mut session, "open_image", json!({"path": sample_path}));
    call(
        &mut session,
        "integration_settings",
        json!({"unit": "2th_deg", "bins": 60, "trim_zeros": true}),
    );

    let init = call(&mut session, "state", json!({}));
    let tth_x = f64_vec(&init.result["pattern"]["x"]);
    let bg_xy = temp.path().join("container_tth.xy");
    let raw_bg_lines: Vec<String> = tth_x
        .iter()
        .map(|&x| format!("{x:.15} {:.12}", 150.0 + 3.0 * x))
        .collect();
    fs::write(&bg_xy, raw_bg_lines.join("\n")).unwrap();

    let loaded_ovl = call(
        &mut session,
        "integration_overlay",
        json!({"operation": "load", "path": bg_xy}),
    );
    let ovl_uid = loaded_ovl.result["state"]["integration"]["overlays"][0]["uid"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &mut session,
        "integration_overlay",
        json!({"operation": "background", "uid": ovl_uid}),
    );
    call(
        &mut session,
        "integration_overlay",
        json!({"operation": "update", "uid": ovl_uid, "scale": 1.8, "offset": 12.0}),
    );

    let overlay_reply = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(overlay_reply.result["backgroundKind"], "overlay1d");
    assert_eq!(overlay_reply.result["backgroundName"], "container_tth");
    assert_eq!(overlay_reply.result["backgroundScale"], 1.8);
    assert_eq!(overlay_reply.result["hasMultipleBackgrounds"], false);

    let unsub_q = f64_vec(&overlay_reply.result["unsubtractedSample"]["q"]);
    let unsub_y = f64_vec(&overlay_reply.result["unsubtractedSample"]["intensity"]);
    let sample_q = f64_vec(&overlay_reply.result["sample"]["q"]);
    let sample_y = f64_vec(&overlay_reply.result["sample"]["intensity"]);
    let raw_bkg_q = f64_vec(&overlay_reply.result["background"]["q"]);
    let raw_bkg_y = f64_vec(&overlay_reply.result["background"]["intensity"]);
    assert_eq!(raw_bkg_y.len(), tth_x.len());
    let tau = std::f64::consts::TAU;
    let lambda_angstrom = 0.25;
    for ((&aq, &ay), &tth) in raw_bkg_q.iter().zip(raw_bkg_y.iter()).zip(tth_x.iter()) {
        let expected_q = 2.0 * tau * (tth.to_radians() / 2.0).sin() / lambda_angstrom;
        assert!((aq - expected_q).abs() < 1e-12);
        assert!((ay - (150.0 + 3.0 * tth)).abs() < 1e-4);
    }
    assert!(!sample_q.is_empty());
    assert!(sample_q.len() <= unsub_q.len());
    let interp = |xs: &[f64], ys: &[f64], x: f64| -> f64 {
        let k = xs.partition_point(|v| *v < x);
        if k == 0 {
            ys[0]
        } else if k == xs.len() {
            ys[k - 1]
        } else {
            ys[k - 1] + (x - xs[k - 1]) / (xs[k] - xs[k - 1]) * (ys[k] - ys[k - 1])
        }
    };
    // Because Patterns evaluates overlay1d interpolation in self.patterns.unit (2th_deg),
    // interpolating the raw overlay at each bin's 2th angle matches Dioptas's subtraction to ~1e-12.
    for (&sq, &sy) in sample_q.iter().zip(sample_y.iter()) {
        let pos = unsub_q.iter().position(|&uq| uq == sq).unwrap();
        let tth = 2.0 * (sq * lambda_angstrom / (2.0 * tau)).asin().to_degrees();
        let bkg_val = interp(&tth_x, &raw_bkg_y, tth);
        let expected = unsub_y[pos] - (1.8 * bkg_val + 12.0);
        assert!(
            (sy - expected).abs() < 1e-9,
            "overlay q={sq}: {sy} vs {expected}"
        );
    }

    // Clear overlay background and enable Chebyshev 1D background fit while KEEPING unit = "2th_deg".
    call(&mut session, "integration_clear_background", json!({}));
    call(
        &mut session,
        "integration_background",
        json!({"enabled": true, "smoothing": 1.2, "iterations": 15, "order": 4}),
    );
    let tth_cheb = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(tth_cheb.result["backgroundKind"], "pattern1d");
    assert_eq!(tth_cheb.result["backgroundName"], "Pattern background");
    assert_eq!(tth_cheb.result["backgroundScale"], 1.0);
    assert_eq!(tth_cheb.result["hasMultipleBackgrounds"], false);
    let tth_cheb_q = f64_vec(&tth_cheb.result["sample"]["q"]);
    let tth_cheb_sample = f64_vec(&tth_cheb.result["sample"]["intensity"]);
    let tth_cheb_unsub = f64_vec(&tth_cheb.result["unsubtractedSample"]["intensity"]);
    let tth_cheb_bkg = f64_vec(&tth_cheb.result["background"]["intensity"]);
    assert_eq!(tth_cheb_q, f64_vec(&tth_cheb.result["background"]["q"]));
    assert_eq!(
        tth_cheb_q,
        f64_vec(&tth_cheb.result["unsubtractedSample"]["q"])
    );
    for i in 0..tth_cheb_sample.len() {
        assert!((tth_cheb_sample[i] + tth_cheb_bkg[i] - tth_cheb_unsub[i]).abs() < 1e-8);
    }

    // Switch session to "d_A" (descending d-spacing) with Chebyshev 1D range & smoothing in d_A,
    // plus an active 2D background -> verifies d_A range safety and hasMultipleBackgrounds.
    call(&mut session, "integration_settings", json!({"unit": "d_A"}));
    let d_state = call(&mut session, "state", json!({}));
    let d_axis = f64_vec(&d_state.result["pattern"]["x"]);
    let d_low = d_axis.iter().copied().fold(f64::INFINITY, f64::min) + 0.05;
    let d_high = d_axis.iter().copied().fold(f64::NEG_INFINITY, f64::max) - 0.05;
    assert!(d_low < d_high);
    call(
        &mut session,
        "integration_background",
        json!({"enabled": true, "smoothing": 0.15, "iterations": 12, "order": 3, "range": [d_low, d_high]}),
    );
    let bkg2d_path = temp.path().join("bkg2d.npy");
    write_npy_f64(&bkg2d_path, shape, &vec![20.0; n]);
    call(
        &mut session,
        "integration_image_background",
        json!({"path": bkg2d_path, "scale": 1.25, "offset": 0.0}),
    );

    let d_combo = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(d_combo.result["backgroundKind"], "image2d");
    assert_eq!(d_combo.result["backgroundName"], "bkg2d.npy");
    assert_eq!(d_combo.result["backgroundScale"], 1.25);
    assert_eq!(d_combo.result["hasMultipleBackgrounds"], true);
    let d_sample_q = f64_vec(&d_combo.result["sample"]["q"]);
    let d_sample_y = f64_vec(&d_combo.result["sample"]["intensity"]);
    let d_unsub_q = f64_vec(&d_combo.result["unsubtractedSample"]["q"]);
    let d_bkg_q = f64_vec(&d_combo.result["background"]["q"]);
    assert!(!d_sample_q.is_empty());
    assert!(d_sample_q.len() < d_unsub_q.len());
    assert_eq!(d_bkg_q, d_unsub_q);
    assert!(d_sample_q.windows(2).all(|w| w[0] < w[1]));
    for &sq in &d_sample_q {
        assert!(
            d_unsub_q.contains(&sq),
            "exact q bit preserved for d_A bin {sq}"
        );
        let d_val = tau / sq;
        assert!(d_val > d_low && d_val < d_high);
    }
    assert!(d_sample_y.iter().all(|v| v.is_finite()));

    // Clear 2D background in d_A so pattern1d becomes primary with range intact, then also check q_A^-1.
    call(
        &mut session,
        "integration_image_background",
        json!({"reset": true}),
    );
    let d_cheb = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(d_cheb.result["backgroundKind"], "pattern1d");
    assert_eq!(d_cheb.result["hasMultipleBackgrounds"], false);
    let d_cheb_q = f64_vec(&d_cheb.result["sample"]["q"]);
    let d_cheb_sample = f64_vec(&d_cheb.result["sample"]["intensity"]);
    let d_cheb_unsub_q = f64_vec(&d_cheb.result["unsubtractedSample"]["q"]);
    let d_cheb_unsub_y = f64_vec(&d_cheb.result["unsubtractedSample"]["intensity"]);
    let d_cheb_bkg = f64_vec(&d_cheb.result["background"]["intensity"]);
    assert_eq!(d_cheb_q, f64_vec(&d_cheb.result["background"]["q"]));
    for (i, &sq) in d_cheb_q.iter().enumerate() {
        let pos = d_cheb_unsub_q.iter().position(|&uq| uq == sq).unwrap();
        assert!((d_cheb_sample[i] + d_cheb_bkg[i] - d_cheb_unsub_y[pos]).abs() < 1e-8);
    }

    call(
        &mut session,
        "integration_settings",
        json!({"unit": "q_A^-1"}),
    );
    call(
        &mut session,
        "integration_background",
        json!({"enabled": true, "smoothing": 0.5, "iterations": 15, "order": 4}),
    );
    let cheb_reply = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(cheb_reply.result["backgroundKind"], "pattern1d");
    assert_eq!(cheb_reply.result["backgroundName"], "Pattern background");
    let cheb_q = f64_vec(&cheb_reply.result["sample"]["q"]);
    let cheb_sample = f64_vec(&cheb_reply.result["sample"]["intensity"]);
    let cheb_unsub = f64_vec(&cheb_reply.result["unsubtractedSample"]["intensity"]);
    let cheb_bkg = f64_vec(&cheb_reply.result["background"]["intensity"]);
    assert_eq!(cheb_q, f64_vec(&cheb_reply.result["background"]["q"]));
    assert_eq!(
        cheb_q,
        f64_vec(&cheb_reply.result["unsubtractedSample"]["q"])
    );
    for i in 0..cheb_sample.len() {
        assert!((cheb_sample[i] + cheb_bkg[i] - cheb_unsub[i]).abs() < 1e-8);
    }
}

#[test]
fn batch_glassure_profiles_integrates_hdf5_stack_and_chunks_in_full_f64_precision() {
    let temp = tempfile::tempdir().unwrap();
    let h5_path = temp.path().join("ramp.h5");
    let [frames, h, w] = [4usize, 32usize, 48usize];
    let mut pixels = Vec::with_capacity(frames * h * w);
    for f in 0..frames {
        for r in 0..h {
            for c in 0..w {
                pixels.push(((f + 1) * 100 + r + c) as f64);
            }
        }
    }
    {
        let file = hdf5::File::create(&h5_path).unwrap();
        file.new_dataset::<f64>()
            .shape([frames, h, w])
            .create("data")
            .unwrap()
            .write_raw(&pixels)
            .unwrap();
    }
    let poni_path = temp.path().join("det.poni");
    write_poni(&poni_path, 0.4133e-10);

    let mut session = Session::new(root());
    call(&mut session, "open_calibration", json!({"path": poni_path}));
    call(
        &mut session,
        "integration_settings",
        json!({"unit": "2th_deg", "bins": 40, "trim_zeros": true}),
    );
    call(&mut session, "batch_load", json!({"paths": [h5_path]}));

    // Fetch chunk [1, 2]
    let chunk1 = call(
        &mut session,
        "batch_glassure_profiles",
        json!({"start_index": 1, "count": 2}),
    );
    assert_eq!(chunk1.result["startIndex"], 1);
    assert_eq!(chunk1.result["totalFrames"], 4);
    assert_eq!(chunk1.result["hasMore"], true);
    assert!((chunk1.result["wavelengthAngstrom"].as_f64().unwrap() - 0.4133).abs() < 1e-12);
    let q_batch = f64_vec(&chunk1.result["q"]);
    assert_eq!(q_batch.len(), 40);
    assert!(q_batch.windows(2).all(|w| w[0] < w[1]));

    let chunk_frames = chunk1.result["frames"].as_array().unwrap();
    assert_eq!(chunk_frames.len(), 2);
    assert_eq!(chunk_frames[0]["index"], 1);
    assert_eq!(chunk_frames[0]["name"], "ramp_00001");
    assert_eq!(chunk_frames[0]["frameIndex"], 1);
    let canonical_h5 = dunce::canonicalize(&h5_path).unwrap();
    let canonical_h5_str = canonical_h5.to_string_lossy();
    assert_eq!(chunk_frames[0]["sourcePath"], canonical_h5_str.as_ref());
    assert_eq!(chunk_frames[1]["index"], 2);
    assert_eq!(chunk_frames[1]["name"], "ramp_00002");
    assert_eq!(chunk_frames[1]["frameIndex"], 2);

    let y1 = decode_f64_buffer(&chunk1, &chunk_frames[0]["intensity"]);
    let y2 = decode_f64_buffer(&chunk1, &chunk_frames[1]["intensity"]);

    // Verify exact f64 equality against the 2theta batch source integrated frame,
    // plus coordinate conversion accuracy 2th_deg -> q_A^-1.
    call(
        &mut session,
        "integration_settings",
        json!({"unit": "2th_deg", "trim_zeros": false}),
    );
    let nav_tth = call(&mut session, "integration_navigation", json!({"frame": 2}));
    let tth_x = f64_vec(&nav_tth.result["pattern"]["x"]);
    let nav_tth_y = f64_vec(&nav_tth.result["pattern"]["y"]);
    assert_eq!(y1, nav_tth_y);
    let tau = std::f64::consts::TAU;
    for (&actual_q, &tth) in q_batch.iter().zip(tth_x.iter()) {
        let expected_q = 2.0 * tau * (tth.to_radians() / 2.0).sin() / 0.4133;
        assert!((actual_q - expected_q).abs() < 1e-12);
    }

    // Re-integrating the batch directly in q_A^-1 gives the uniform q_A^-1 grid
    // matching interactive Q-mode integration bit-for-bit.
    call(
        &mut session,
        "integration_settings",
        json!({"unit": "q_A^-1", "trim_zeros": false}),
    );
    call(&mut session, "batch_load", json!({"paths": [h5_path]}));
    let q_batch_direct = call(
        &mut session,
        "batch_glassure_profiles",
        json!({"start_index": 1, "count": 2}),
    );
    let q_direct = f64_vec(&q_batch_direct.result["q"]);
    let direct_frames = q_batch_direct.result["frames"].as_array().unwrap();
    let y1_direct = decode_f64_buffer(&q_batch_direct, &direct_frames[0]["intensity"]);
    let y2_direct = decode_f64_buffer(&q_batch_direct, &direct_frames[1]["intensity"]);

    let nav1 = call(&mut session, "integration_navigation", json!({"frame": 2}));
    assert_eq!(f64_vec(&nav1.result["pattern"]["x"]), q_direct);
    let nav1_y = f64_vec(&nav1.result["pattern"]["y"]);
    assert_eq!(y1_direct.len(), nav1_y.len());
    for (a, b) in y1_direct.iter().zip(nav1_y.iter()) {
        assert!((a - b).abs() < 1e-12 * (1.0 + b.abs()));
    }

    // Verify single-image Glassure query on a multi-frame stack emits frameIndex/name properly too.
    let single_frame_glassure = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(single_frame_glassure.result["name"], "ramp_00001");
    assert_eq!(single_frame_glassure.result["frameIndex"], 1);
    assert_eq!(
        single_frame_glassure.result["sourcePath"],
        canonical_h5_str.as_ref()
    );

    // Final chunk & sparse index selection
    let tail = call(
        &mut session,
        "batch_glassure_profiles",
        json!({"start_index": 3, "count": 5}),
    );
    assert_eq!(tail.result["startIndex"], 3);
    assert_eq!(tail.result["hasMore"], false);
    assert_eq!(tail.result["frames"].as_array().unwrap().len(), 1);

    let sparse = call(
        &mut session,
        "batch_glassure_profiles",
        json!({"indices": [2, 0]}),
    );
    assert!(sparse.result["startIndex"].is_null());
    assert_eq!(sparse.result["hasMore"], false);
    let sparse_frames = sparse.result["frames"].as_array().unwrap();
    assert_eq!(sparse_frames.len(), 2);
    assert_eq!(sparse_frames[0]["index"], 2);
    assert_eq!(sparse_frames[1]["index"], 0);
    assert_eq!(
        decode_f64_buffer(&sparse, &sparse_frames[0]["intensity"]),
        y2_direct
    );
    assert!(y2.len() == 40);

    // Enabling cut-only without background subtraction must keep batchBackgroundApplied = false.
    call(
        &mut session,
        "batch_background_settings",
        json!({"range": [q_direct[2], q_direct[25]], "unit": "q_A^-1", "cut": true, "subtract": false}),
    );
    let cut_only = call(
        &mut session,
        "batch_glassure_profiles",
        json!({"start_index": 0, "count": 2}),
    );
    assert_eq!(cut_only.result["batchBackgroundApplied"], false);
    assert!(cut_only.result["exportName"].is_null());

    // Extracting and enabling subtract=true sets batchBackgroundApplied = true.
    call(&mut session, "batch_background_extract", json!({}));
    call(
        &mut session,
        "batch_background_settings",
        json!({"subtract": true}),
    );
    let sub_active = call(
        &mut session,
        "batch_glassure_profiles",
        json!({"start_index": 0, "count": 2}),
    );
    assert_eq!(sub_active.result["batchBackgroundApplied"], true);
}

#[test]
fn integration_glassure_patterns_handles_combined_detectors_with_2d_background() {
    let temp = tempfile::tempdir().unwrap();
    let shape = [24usize, 32usize];
    let n = shape[0] * shape[1];
    let img_a = temp.path().join("det_a.npy");
    let img_b = temp.path().join("det_b.npy");
    let bkg_a = temp.path().join("bkg_a.npy");
    let poni_a = temp.path().join("det_a.poni");
    let poni_b = temp.path().join("det_b.poni");
    write_npy_f64(
        &img_a,
        shape,
        &(0..n).map(|i| 400.0 + i as f64).collect::<Vec<_>>(),
    );
    write_npy_f64(
        &img_b,
        shape,
        &(0..n).map(|i| 300.0 + 0.5 * i as f64).collect::<Vec<_>>(),
    );
    write_npy_f64(&bkg_a, shape, &vec![50.0; n]);
    write_poni(&poni_a, 0.35e-10);
    fs::write(
        &poni_b,
        "PixelSize1: 0.0001\nPixelSize2: 0.0001\nDistance: 0.15\nPoni1: 0.0040\nPoni2: 0.0010\nRot1: 0.12\nRot2: 0.0\nRot3: 0.0\nSplineFile: None\nWavelength: 3.5e-11\n",
    )
    .unwrap();

    let mut session = Session::new(root());
    call(&mut session, "open_calibration", json!({"path": poni_a}));
    call(&mut session, "open_image", json!({"path": img_a}));
    call(
        &mut session,
        "integration_settings",
        json!({"unit": "2th_deg", "bins": 40, "trim_zeros": true}),
    );
    call(
        &mut session,
        "integration_image_background",
        json!({"path": bkg_a, "scale": 1.5, "offset": 0.0}),
    );

    call(&mut session, "configuration", json!({"operation": "add"}));
    call(&mut session, "open_calibration", json!({"path": poni_b}));
    call(&mut session, "open_image", json!({"path": img_b}));
    call(
        &mut session,
        "combination_settings",
        json!({"patterns": true, "cakes": false}),
    );

    let reply = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(reply.result["backgroundKind"], "image2d");
    assert_eq!(reply.result["backgroundName"], "bkg_a.npy");
    assert_eq!(reply.result["backgroundScale"], 1.5);
    assert_eq!(reply.result["hasMultipleBackgrounds"], false);
    let sq = f64_vec(&reply.result["sample"]["q"]);
    let sy = f64_vec(&reply.result["sample"]["intensity"]);
    let uq = f64_vec(&reply.result["unsubtractedSample"]["q"]);
    let uy = f64_vec(&reply.result["unsubtractedSample"]["intensity"]);
    let bq = f64_vec(&reply.result["background"]["q"]);
    let by = f64_vec(&reply.result["background"]["intensity"]);
    assert_eq!(sq, uq);
    assert_eq!(sq, bq);
    for i in 0..sq.len() {
        let expected = uy[i] - 1.5 * by[i];
        assert!(
            (sy[i] - expected).abs() < 1e-8 * (1.0 + expected.abs()),
            "combined bin {i}: {} vs {expected}",
            sy[i]
        );
    }

    // Enable a Threshold Mask plugin ("below_value": 100.0 -> would mask zero-filled detector A bkg
    // OR unsubtracted/background detector B if masks weren't frozen from the real sample!).
    // Keep 2D background ONLY on detector A (config 0) while Threshold Mask runs on detector B (config 1),
    // and ensure detector B has pixels below threshold (at 50.0) that get masked identically in all 3 runs!
    let img_b_with_masked = (0..n)
        .map(|i| {
            if i % 5 == 0 {
                20.0
            } else {
                300.0 + 0.5 * i as f64
            }
        })
        .collect::<Vec<_>>();
    write_npy_f64(&img_b, shape, &img_b_with_masked);
    call(&mut session, "open_image", json!({"path": img_b}));
    call(
        &mut session,
        "mask_plugin",
        json!({
            "name": "Threshold Mask",
            "enabled": true,
            "settings": {
                "below_enabled": true,
                "below_value": 100.0,
                "above_enabled": false,
                "above_value": 10000.0
            }
        }),
    );

    let threshold_reply = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(threshold_reply.result["backgroundKind"], "image2d");
    assert_eq!(threshold_reply.result["backgroundName"], "bkg_a.npy");
    assert_eq!(threshold_reply.result["backgroundScale"], 1.5);
    assert_eq!(threshold_reply.result["name"], "Combined (2 detectors)");
    assert!(
        threshold_reply.result["sourcePath"]
            .as_str()
            .unwrap()
            .starts_with("combined:")
    );
    assert_eq!(threshold_reply.result["hasMultipleBackgrounds"], false);
    let t_sq = f64_vec(&threshold_reply.result["sample"]["q"]);
    let t_sy = f64_vec(&threshold_reply.result["sample"]["intensity"]);
    let t_uq = f64_vec(&threshold_reply.result["unsubtractedSample"]["q"]);
    let t_uy = f64_vec(&threshold_reply.result["unsubtractedSample"]["intensity"]);
    let t_bq = f64_vec(&threshold_reply.result["background"]["q"]);
    let t_by = f64_vec(&threshold_reply.result["background"]["intensity"]);
    assert_eq!(t_sq, t_uq);
    assert_eq!(t_sq, t_bq);
    for i in 0..t_sq.len() {
        let expected = t_uy[i] - 1.5 * t_by[i];
        assert!(
            (t_sy[i] - expected).abs() < 1e-8 * (1.0 + expected.abs()),
            "threshold combined bin {i}: {} vs {expected}",
            t_sy[i]
        );
    }

    // Even if an imported 1D pattern was left on the selected configuration, combination mode
    // must still take precedence over patterns.imported (matching combination.rs).
    let imported_xy = temp.path().join("imported.xy");
    fs::write(&imported_xy, "1.0 10.0\n2.0 20.0\n").unwrap();
    call(
        &mut session,
        "integration_open_pattern",
        json!({"path": imported_xy}),
    );
    call(
        &mut session,
        "combination_settings",
        json!({"patterns": true, "cakes": false}),
    );
    let precedent_reply = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(precedent_reply.result["backgroundKind"], "image2d");
    assert_eq!(
        precedent_reply.result["sample"],
        threshold_reply.result["sample"]
    );

    // Differing 2D background scales + non-zero offset across configs must pre-apply
    // scale * B + offset and return backgroundScale == 1.0 so unsub - 1.0 * bkg == sample.
    let bkg_b = temp.path().join("bkg_b.npy");
    write_npy_f64(&bkg_b, shape, &vec![40.0; n]);
    call(
        &mut session,
        "integration_image_background",
        json!({"path": bkg_b, "scale": 0.5, "offset": 12.0}),
    );
    let mixed_reply = call(&mut session, "integration_glassure_patterns", json!({}));
    assert_eq!(mixed_reply.result["backgroundKind"], "image2d");
    assert_eq!(mixed_reply.result["backgroundScale"], 1.0);
    assert_eq!(mixed_reply.result["hasMultipleBackgrounds"], true);
    let m_sy = f64_vec(&mixed_reply.result["sample"]["intensity"]);
    let m_uy = f64_vec(&mixed_reply.result["unsubtractedSample"]["intensity"]);
    let m_by = f64_vec(&mixed_reply.result["background"]["intensity"]);
    for i in 0..m_sy.len() {
        let expected = m_uy[i] - m_by[i];
        assert!(
            (m_sy[i] - expected).abs() < 1e-8 * (1.0 + expected.abs()),
            "mixed combined bkg bin {i}: {} vs {expected}",
            m_sy[i]
        );
    }
}
