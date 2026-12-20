//! Host-agnostic file and folder chooser routing shared by Tauri and web hosts.
//!
//! Commands arrive from the frontend with `path: null` / `paths: null` when a
//! user selection is needed. Each host queries [`next_choice`] to obtain the
//! exact dialog specification (open/save/multi/folder, filters, suggested name)
//! without duplicating action-routing logic in JavaScript.

use crate::image_formats::{COMPRESSED_IMAGE_EXTENSIONS, DETECTOR_IMAGE_EXTENSIONS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileChoice {
    pub label: &'static str,
    pub extensions: &'static [&'static str],
    /// Second filter shown after the main one. Detector images use it for
    /// gzip/bzip2 files: native filters match only the final suffix, so `gz`
    /// in the main filter would show every tarball.
    pub compressed: Option<(&'static str, &'static [&'static str])>,
    pub name: &'static str,
    pub save: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChooserKind {
    OpenFile,
    OpenFiles,
    SaveFile,
    PickFolder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFilter {
    pub label: String,
    pub extensions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChooserRequest {
    pub action: String,
    pub kind: ChooserKind,
    pub title: String,
    pub target_field: String,
    pub direct_return: bool,
    pub allow_euxfel: bool,
    pub directory: Option<String>,
    pub default_name: Option<String>,
    pub filters: Vec<FileFilter>,
    pub strip_fields: Vec<String>,
}

pub fn batch_export_file_choice(
    payload: &Value,
) -> (&'static str, &'static [&'static str], &'static str, bool) {
    match payload["format"].as_str() {
        Some("h5" | "hdf5" | "nxs") => (
            "Processed batch HDF5 / NXS",
            &["h5", "hdf5", "nxs"],
            "integrated.h5",
            true,
        ),
        Some("csv") => ("Single-file batch CSV", &["csv"], "integrated.csv", true),
        Some("xy") => ("Per-frame XY", &["xy"], "batch.xy", true),
        Some("xye") => ("Per-frame XYE", &["xye"], "batch.xye", true),
        Some("chi") => ("Per-frame CHI", &["chi"], "batch.chi", true),
        Some("dat") => ("Per-frame DAT", &["dat"], "batch.dat", true),
        Some("fxye") => ("Per-frame GSAS FXYE", &["fxye"], "batch.fxye", true),
        Some("png") => ("Batch view image", &["png"], "batch.png", true),
        _ => (
            "Integrated batch",
            &[
                "h5", "hdf5", "nxs", "csv", "xy", "xye", "chi", "dat", "fxye", "png",
            ],
            "integrated.h5",
            true,
        ),
    }
}

pub fn batch_export_multifile(payload: &Value) -> bool {
    matches!(
        payload["format"].as_str(),
        Some("xy" | "xye" | "chi" | "dat" | "fxye")
    )
}

pub fn batch_export_suggested_name<'a>(payload: &'a Value, fallback: &'a str) -> &'a str {
    payload["suggested_name"]
        .as_str()
        .filter(|name| !name.is_empty() && !name.contains(['/', '\\', '\0']))
        .unwrap_or(fallback)
}

pub fn folder_choice(action: &str, payload: &Value) -> bool {
    matches!(
        action,
        "integration_output_directory"
            | "integration_image_directory"
            | "integration_batch"
            | "map_folder"
            | "batch_folder"
    ) && payload["path"].is_null()
}

pub fn batch_image_output_choice(action: &str, payload: &Value) -> bool {
    action == "open_image"
        && payload["batch_mode"] == "save"
        && payload["paths"]
            .as_array()
            .is_some_and(|paths| paths.len() > 1)
        && payload["output_directory"].is_null()
}

pub fn is_multi_file_action(action: &str, payload: &Value) -> bool {
    matches!(
        action,
        "scxrd_load"
            | "map_load"
            | "batch_load"
            | "batch_load_data"
            | "integration_overlay"
            | "integration_phase_files"
    ) || (action == "open_image" && payload["multiple"] == true)
}

pub fn file_choice(action: &str, payload: &Value) -> Option<FileChoice> {
    if matches!(action, "integration_phase_files" | "integration_phase")
        && payload.get("paths").is_some_and(|v| !v.is_null())
    {
        return None;
    }
    if matches!(
        action,
        "scxrd_load" | "map_load" | "batch_load" | "batch_load_data" | "open_image"
    ) && (payload.get("paths").is_some_and(|v| !v.is_null()) || payload["reintegrate"] == true)
    {
        return None;
    }
    if action == "integration_overlay" && payload.get("paths").is_some_and(|v| !v.is_null()) {
        return None;
    }
    if action == "integration_phase_export" && payload["save_current"] == true {
        return None;
    }
    if payload.get("path").is_some_and(|v| !v.is_null()) || payload["reset"] == true {
        return None;
    }
    if action == "integration_overlay" && payload["operation"] != "load" {
        return None;
    }
    if action == "integration_phase" && payload["operation"] != "load" {
        return None;
    }
    if action == "integration_open_pattern" && !payload["direction"].is_null() {
        return None;
    }
    if action == "integration_image_background"
        && (!payload["enabled"].is_null()
            || !payload["use_current"].is_null()
            || !payload["scale"].is_null()
            || !payload["offset"].is_null()
            || !payload["poisson"].is_null())
    {
        return None;
    }
    if ["integration_flat_field", "integration_transfer"].contains(&action)
        && !payload["enabled"].is_null()
    {
        return None;
    }
    if action == "scxrd_file" {
        let (label, extensions, name, save): (_, &[&str], _, _) =
            match payload["operation"].as_str()? {
                "use_calibration" | "protocol_builtin" => return None,
                "protocol" => ("PhaseSmith analysis protocol", &["json"], "", false),
                "audit" => (
                    "Lossless stage audit",
                    &["npz"],
                    "single-crystal-stages.npz",
                    true,
                ),
                "protocol_save" => (
                    "Effective PhaseSmith protocol",
                    &["json"],
                    "analysis-protocol.json",
                    true,
                ),
                "calibration" => ("PONI calibration", &["poni"], "", false),
                "open" | "preset" => ("Single-crystal recipe", &["json"], "", false),
                "save" => (
                    "Single-crystal recipe",
                    &["json"],
                    "single-crystal.scxrd.json",
                    true,
                ),
                "reflections" => (
                    "Unmerged reflection table",
                    &["txt"],
                    "reflections.txt",
                    true,
                ),
                "hkl" => ("HKLF4 intensities", &["hkl"], "reflections.hkl", true),
                "cif" => ("Structure candidate", &["cif"], "candidate.cif", true),
                _ => return None,
            };
        return Some(FileChoice {
            label,
            extensions,
            compressed: None,
            name,
            save,
        });
    }
    let (label, extensions, name, save): (_, &[&str], _, _) = match action {
        "open_image" => ("Detector images", DETECTOR_IMAGE_EXTENSIONS, "", false),
        "scxrd_load" | "map_load" | "batch_load" | "batch_load_data" => {
            ("Detector images", DETECTOR_IMAGE_EXTENSIONS, "", false)
        }
        "batch_open" | "map_batch" => ("Processed batch", &["h5", "hdf5", "nxs"], "", false),
        "map_export" => (
            "Map data",
            &["txt", "tiff", "png"],
            if payload.get("png_data").is_some() {
                "map.png"
            } else {
                "map.txt"
            },
            true,
        ),
        "open_calibration" => ("PONI calibration", &["poni"], "", false),
        "save_calibration" => ("PONI calibration", &["poni"], "calibration.poni", true),
        "load_peaks" => ("Dioptas calibration peaks", &["json"], "", false),
        "save_peaks" => (
            "Dioptas calibration peaks",
            &["json"],
            "calibration-peaks.json",
            true,
        ),
        "save_distortion" => (
            if payload["format"] == "h5" {
                "pyFAI NeXus detector"
            } else {
                "Fit2D / pyFAI distortion spline"
            },
            if payload["format"] == "h5" {
                &["h5", "hdf5"]
            } else {
                &["spline"]
            },
            if payload["format"] == "h5" {
                "detector-distortion.h5"
            } else {
                "distortion.spline"
            },
            true,
        ),
        "open_project" => ("Dioptas project", &["dio"], "", false),
        "save_project" => ("Dioptas project", &["dio"], "experiment.dio", true),
        "save_cake_profile" => (
            "Azimuthal profile (degrees, intensity)",
            &["xy", "dat", "txt", "csv"],
            "azimuthal-profile.xy",
            true,
        ),
        "export_pattern" => ("XY pattern", &["xy"], "pattern.xy", true),
        "integration_save_image" => (
            "Image or data",
            if payload["source"] == "cake" {
                &["png", "tif", "tiff", "txt", "csv"]
            } else {
                &["png", "tif", "tiff"]
            },
            if payload["source"] == "cake" {
                "cake.png"
            } else {
                "image.png"
            },
            true,
        ),
        "save_combined_pattern" => (
            "Combined diffraction pattern",
            &["xy", "xye", "chi", "dat", "fxye"],
            "combined.xy",
            true,
        ),
        "integration_save_pattern" if payload["format"] == "png" => {
            ("PNG pattern figure", &["png"], "pattern.png", true)
        }
        "integration_save_pattern" if payload["format"] == "svg" => {
            ("SVG vector pattern figure", &["svg"], "pattern.svg", true)
        }
        "integration_save_pattern" => (
            "Diffraction pattern",
            &["xy", "xye", "chi", "dat", "fxye"],
            "pattern.xy",
            true,
        ),
        "integration_save_spottiness" => ("Spottiness", &["csv"], "pattern_spottiness.csv", true),
        "integration_save_background" => (
            "Background pattern",
            &["xy", "chi", "dat"],
            "background.xy",
            true,
        ),
        "integration_open_pattern" | "integration_overlay" => (
            "Diffraction pattern",
            &["xy", "xye", "chi", "dat", "fxye"],
            "",
            false,
        ),
        "integration_phase_list" => (
            "Phase List",
            &["txt"],
            "phase_list.txt",
            payload["save"] == true,
        ),
        "integration_phase_export" if payload["format"] == "eosmat" => {
            ("Material", &["eosmat"], "material.eosmat", true)
        }
        "integration_phase_export" if payload["format"] == "txt" => {
            ("Reflection table", &["txt"], "reflections.txt", true)
        }
        "integration_phase_export" => (
            "Phase or material",
            &["eosmat", "jcpds", "txt"],
            "phase.eosmat",
            true,
        ),
        "integration_phase" | "integration_phase_files" => (
            "Diffraction phase",
            &["jcpds", "cif", "eosmat", "json"],
            "",
            false,
        ),
        "integration_image_background" | "integration_flat_field" | "integration_transfer" => {
            ("Detector image", DETECTOR_IMAGE_EXTENSIONS, "", false)
        }
        "integration_save_batch" => batch_export_file_choice(payload),
        "mask_file" => (
            "Detector mask",
            if payload["save"] == true {
                &["mask", "npy", "tif", "tiff", "edf"]
            } else {
                &["mask", "npy", "tif", "tiff", "edf", "txt", "dat"]
            },
            if payload["flipud"] == true {
                "mask.npy"
            } else {
                "mask.mask"
            },
            payload["save"] == true,
        ),
        "detector_file" => ("Detector definition", &["h5", "hdf5", "nxs"], "", false),
        "distortion_file" => ("Distortion spline", &["spline"], "", false),
        "open_calibrant" => (
            "Calibrant files (.D, .cif)",
            &["D", "d", "cif", "CIF"],
            "",
            false,
        ),
        _ => return None,
    };
    let compressed = (extensions == DETECTOR_IMAGE_EXTENSIONS)
        .then_some(("Compressed detector images", COMPRESSED_IMAGE_EXTENSIONS));
    Some(FileChoice {
        label,
        extensions,
        compressed,
        name,
        save,
    })
}

/// Return the next required file or folder chooser for `action` + `payload`,
/// or `None` if the payload already contains all required paths.
pub fn next_choice(action: &str, payload: &Value) -> Option<ChooserRequest> {
    let directory = payload["directory"]
        .as_str()
        .filter(|d| !d.is_empty())
        .map(ToOwned::to_owned);

    if action == "choose_hdf5_companion" {
        return Some(ChooserRequest {
            action: action.into(),
            kind: ChooserKind::OpenFile,
            title: "Choose the declared HDF5 source file".into(),
            target_field: "chosenPath".into(),
            direct_return: true,
            allow_euxfel: false,
            directory,
            default_name: None,
            filters: vec![FileFilter {
                label: "All files".into(),
                extensions: vec!["*".into()],
            }],
            strip_fields: Vec::new(),
        });
    }

    if folder_choice(action, payload) {
        return Some(ChooserRequest {
            action: action.into(),
            kind: ChooserKind::PickFolder,
            title: "Choose folder".into(),
            target_field: "path".into(),
            direct_return: false,
            allow_euxfel: false,
            directory,
            default_name: None,
            filters: Vec::new(),
            strip_fields: Vec::new(),
        });
    }

    if let Some(choice) = file_choice(action, payload) {
        let mut filters = vec![FileFilter {
            label: choice.label.into(),
            extensions: choice.extensions.iter().map(|s| (*s).to_owned()).collect(),
        }];
        if let Some((label, extensions)) = choice.compressed {
            filters.push(FileFilter {
                label: label.into(),
                extensions: extensions.iter().map(|s| (*s).to_owned()).collect(),
            });
        }
        filters.push(FileFilter {
            label: "All files".into(),
            extensions: vec!["*".into()],
        });

        let title = if action == "integration_save_batch" {
            if batch_export_multifile(payload) {
                "Choose Batch export basename".into()
            } else {
                "Save Batch data".into()
            }
        } else if choice.save {
            format!("Save {}", choice.label)
        } else {
            format!("Open {}", choice.label)
        };

        let allow_euxfel = action == "open_image";

        if is_multi_file_action(action, payload) {
            return Some(ChooserRequest {
                action: action.into(),
                kind: ChooserKind::OpenFiles,
                title,
                target_field: "paths".into(),
                direct_return: false,
                allow_euxfel,
                directory,
                default_name: None,
                filters,
                strip_fields: Vec::new(),
            });
        }

        if choice.save {
            let suggested = if action == "integration_save_batch" {
                batch_export_suggested_name(payload, choice.name)
            } else if matches!(
                action,
                "save_project"
                    | "integration_save_image"
                    | "integration_phase_export"
                    | "save_cake_profile"
                    | "integration_save_spottiness"
                    | "integration_save_pattern"
            ) {
                payload["suggested_name"].as_str().unwrap_or(choice.name)
            } else {
                choice.name
            };
            let strip_fields = if action == "save_project" {
                vec!["suggested_name".into(), "directory".into()]
            } else {
                Vec::new()
            };
            return Some(ChooserRequest {
                action: action.into(),
                kind: ChooserKind::SaveFile,
                title,
                target_field: "path".into(),
                direct_return: false,
                allow_euxfel: false,
                directory,
                default_name: Some(suggested.to_owned()),
                filters,
                strip_fields,
            });
        }

        return Some(ChooserRequest {
            action: action.into(),
            kind: ChooserKind::OpenFile,
            title,
            target_field: "path".into(),
            direct_return: false,
            allow_euxfel,
            directory,
            default_name: None,
            filters,
            strip_fields: Vec::new(),
        });
    }

    if batch_image_output_choice(action, payload) {
        return Some(ChooserRequest {
            action: action.into(),
            kind: ChooserKind::PickFolder,
            title: "Choose output directory".into(),
            target_field: "output_directory".into(),
            direct_return: false,
            allow_euxfel: false,
            directory,
            default_name: None,
            filters: Vec::new(),
            strip_fields: Vec::new(),
        });
    }

    None
}

/// Apply a user selection to `payload`. Returns `Some(direct_response)` when
/// the command is handled locally without calling the processor.
pub fn apply_choice(
    payload: &mut Value,
    spec: &ChooserRequest,
    selection: Vec<String>,
) -> Option<Value> {
    if spec.direct_return {
        let first = selection.into_iter().next()?;
        return Some(json!({ "ok": true, "chosenPath": first }));
    }
    if let Some(obj) = payload.as_object_mut() {
        match spec.kind {
            ChooserKind::OpenFiles => {
                obj.insert(spec.target_field.clone(), json!(selection));
            }
            ChooserKind::OpenFile | ChooserKind::SaveFile | ChooserKind::PickFolder => {
                if let Some(first) = selection.into_iter().next() {
                    obj.insert(spec.target_field.clone(), Value::String(first));
                }
            }
        }
        for field in &spec.strip_fields {
            obj.remove(field);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_image_single_and_multi_with_batch_output_directory() {
        let single = next_choice("open_image", &json!({})).unwrap();
        assert_eq!(single.kind, ChooserKind::OpenFile);
        assert_eq!(single.target_field, "path");
        assert_eq!(single.filters.len(), 3);

        let mut payload = json!({"multiple": true, "batch_mode": "save"});
        let multi = next_choice("open_image", &payload).unwrap();
        assert_eq!(multi.kind, ChooserKind::OpenFiles);
        assert_eq!(multi.target_field, "paths");
        assert!(apply_choice(&mut payload, &multi, vec!["a.tif".into(), "b.tif".into()]).is_none());

        let second = next_choice("open_image", &payload).unwrap();
        assert_eq!(second.kind, ChooserKind::PickFolder);
        assert_eq!(second.target_field, "output_directory");
        assert!(apply_choice(&mut payload, &second, vec!["/out".into()]).is_none());
        assert!(next_choice("open_image", &payload).is_none());
    }

    #[test]
    fn save_project_strips_transient_dialog_fields() {
        let mut payload = json!({"suggested_name": "run1.dio", "directory": "/tmp"});
        let spec = next_choice("save_project", &payload).unwrap();
        assert_eq!(spec.kind, ChooserKind::SaveFile);
        assert_eq!(spec.default_name.as_deref(), Some("run1.dio"));
        apply_choice(&mut payload, &spec, vec!["/tmp/run1.dio".into()]);
        assert_eq!(payload["path"], "/tmp/run1.dio");
        assert!(payload.get("suggested_name").is_none());
        assert!(payload.get("directory").is_none());
        assert!(next_choice("save_project", &payload).is_none());
    }

    #[test]
    fn choose_hdf5_companion_returns_directly() {
        let mut payload = json!({"directory": "/data"});
        let spec = next_choice("choose_hdf5_companion", &payload).unwrap();
        assert!(spec.direct_return);
        let response = apply_choice(&mut payload, &spec, vec!["/data/master.h5".into()]).unwrap();
        assert_eq!(
            response,
            json!({"ok": true, "chosenPath": "/data/master.h5"})
        );
    }

    #[test]
    fn image_background_enable_toggle_skips_file_chooser() {
        assert!(file_choice("integration_image_background", &json!({"enabled": true})).is_none());
        assert!(file_choice("integration_image_background", &json!({"enabled": false})).is_none());
        assert!(
            file_choice(
                "integration_image_background",
                &json!({"use_current": true})
            )
            .is_none()
        );
        assert!(file_choice("integration_image_background", &json!({})).is_some());
    }
}
