//! Save-format routing stays in the native dialog host, including detached Batch.
#[cfg(test)]
pub(super) use dioptas_contract::file_choices::batch_export_file_choice as file_choice;
pub(super) use dioptas_contract::file_choices::{
    batch_export_multifile as multifile, batch_export_suggested_name as suggested_name,
};
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn basename_dialog_uses_the_source_suggestion_without_path_components() {
        let payload = json!({"format":"xy","suggested_name":"garnet_processed_042.xy"});
        assert!(multifile(&payload));
        assert_eq!(
            suggested_name(&payload, "batch.xy"),
            "garnet_processed_042.xy"
        );
        assert!(!multifile(&json!({"format":"png"})));
        assert_eq!(
            suggested_name(&json!({"suggested_name":"../data.xy"}), "batch.xy"),
            "batch.xy"
        );
    }
    #[test]
    fn native_batch_filters_and_suggested_names() {
        for format in ["csv", "xy", "chi", "dat", "fxye", "png"] {
            let (label, extensions, name, save) = file_choice(&json!({"format":format}));
            assert!(!label.is_empty());
            assert_eq!(extensions, &[format]);
            assert!(name.ends_with(&format!(".{format}")));
            assert!(save);
        }
        assert_eq!(
            file_choice(&json!({"format":"nxs"})).1,
            &["h5", "hdf5", "nxs"]
        );
    }
}
