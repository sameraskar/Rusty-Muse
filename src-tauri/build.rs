fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "options_get_state",
            "options_set_setting",
            "options_run_action",
            "options_pick_folder",
            "options_remove_folder",
            "options_set_allowed_apps",
            "options_get_audit",
            "options_kill_switch",
            "options_tunnel_action",
        ]),
    ))
    .expect("failed to run tauri build");
}
