fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "ring_hide",
            "ring_expand",
            "ring_notify",
            "ring_set_overlay_expanded",
        ]),
    ))
    .expect("tauri build failed");
}
