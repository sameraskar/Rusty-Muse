#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

#[cfg(windows)]
mod app_identity;
mod config;
mod dialogs;
mod downloads;
mod hotkeys;
mod logging;
mod navigation;
mod notify;
mod permissions;
mod platform;
mod report;
#[cfg(windows)]
mod screenshot;
mod state;
mod tray;
mod updater;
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
    platform::apply_wayland_gpu_workaround();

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
        .setup(|app| {
            #[cfg(windows)]
            app_identity::install(app.handle());
            windowing::setup(app.handle())?;
            #[cfg(windows)]
            updater::start(app.handle().clone());
            #[cfg(target_os = "linux")]
            log::info!("updates are not wired for the Linux beta build, continuing without them");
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
