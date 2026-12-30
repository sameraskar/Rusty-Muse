#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

#[cfg(windows)]
mod app_identity;
mod audit;
#[cfg(target_os = "linux")]
mod computer_linux;
mod computer_use;
#[cfg(windows)]
mod computer_windows;
mod config;
mod dialogs;
mod downloads;
mod file_bridge;
mod hotkeys;
mod icon_anim;
mod linux_render;
mod logging;
mod mcp_server;
mod navigation;
mod notify;
mod options;
mod own_ui;
mod permissions;
mod platform;
mod provision;
mod reconnect_ui;
mod report;
#[cfg(windows)]
mod screenshot;
mod secret_store;
mod state;
#[cfg(test)]
mod test_support;
mod tray;
mod tunnel;
mod update_ui;
mod updater;
mod util;
mod webview_hooks;
#[cfg(windows)]
mod webview_windows;
mod windowing;
mod zoom;

fn main() {
    // The logger and the panic hook come before anything that can fail or
    // panic, so a broken start still leaves a log and a crash trace (B2, B3).
    logging::install_panic_hook();
    let log_dir = logging::default_log_dir();
    logging::init(&log_dir);
    log::info!("Rusty Muse {} starting", env!("CARGO_PKG_VERSION"));
    #[cfg(target_os = "linux")]
    platform::apply_linux_startup_workarounds();

    tauri::Builder::default()
        // The single instance plugin has to be first so a second launch reaches it.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            log::info!("second launch detected, summoning the window");
            windowing::summon(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![state::AUTOSTART_ARG]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    hotkeys::on_shortcut(app, shortcut, event);
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            options::options_get_state,
            options::options_set_setting,
            options::options_run_action,
            options::options_pick_folder,
            options::options_remove_folder,
            options::options_set_allowed_apps,
            options::options_get_audit,
            options::options_kill_switch,
            options::options_rotate_token,
            options::options_tunnel_action,
            options::options_set_stable_endpoint,
            options::options_provision_cloud_endpoint,
            options::options_create_trusted_chat,
            options::options_revoke_trusted_chat,
            options::options_set_denied_apps,
            update_ui::update_get_offer,
            update_ui::update_respond,
            reconnect_ui::reconnect_get_state,
            reconnect_ui::reconnect_start,
            reconnect_ui::reconnect_respond,
        ])
        .setup(|app| {
            #[cfg(windows)]
            app_identity::install(app.handle());
            windowing::setup(app.handle())?;
            updater::start(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            windowing::on_window_event(window, event);
        })
        .build(tauri::generate_context!())
        .expect("failed to build the Rusty Muse application")
        .run(|app, event| {
            windowing::on_run_event(app, &event);
        });
}
