fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "ring_hide",
            "ring_expand",
            "ring_notify",
            "ring_set_overlay_expanded",
            "code_pick_folder",
            "code_pick_file",
            "code_reveal_path",
            "notch_set_state",
            "notch_set_config",
            "notch_header_clearance",
            "notch_set_ignore_cursor",
            "notch_toggle_composer",
            "notch_can_auto_expand",
            "notch_read_clipboard",
            "notch_backdrop_status",
            "notch_open_main",
            "notch_start_artifact_drag",
        ]),
    ))
    .expect("tauri build failed");
}
