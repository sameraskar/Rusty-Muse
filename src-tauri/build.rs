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
            "options_rotate_token",
            "options_tunnel_action",
            "options_set_stable_endpoint",
            "options_provision_cloud_endpoint",
            "options_create_trusted_chat",
            "options_revoke_trusted_chat",
            "options_set_denied_apps",
            "update_get_offer",
            "update_respond",
            "reconnect_get_state",
            "reconnect_start",
            "reconnect_respond",
        ]),
    ))
    .expect("failed to run tauri build");
}
