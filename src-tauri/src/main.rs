#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! NEXORA X — Windows gaming utility (Tauri 2 + Rust).
//!
//! Backend commands live in modules: stats, network, optimizer, tuneup,
//! tweaks, debloat, repair, installer, library, recognize, deals,
//! torrent, downloader, updater. Games are played straight from their
//! .exe — no store client is ever opened to launch one. Store data is
//! read-only: cover-art images and the Deals & Free Games feeds.

mod browser;
mod covers;
mod debloat;
mod deals;
mod downloader;
mod drivers;
mod icons;
mod installer;
mod library;
mod network;
mod optimizer;
mod playtime;
mod recognize;
mod settings;
mod repair;
mod speedtest;
mod stats;
mod torrent;
mod tuneup;
mod tweaks;
mod updater;
mod util;

use downloader::{DownloadDir, HttpState};
use playtime::PlaytimeState;
use stats::Sampler;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tauri::Manager;
use torrent::TorrentState;


fn show_main(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// System tray icon: click shows the app; menu has Show / Quit.
/// The icon is always present so minimize-to-tray can be turned on
/// at any time; closing only hides when the setting is enabled.
fn build_tray(app: &tauri::AppHandle) {
    use tauri::menu::{MenuBuilder, MenuItemBuilder};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let show = MenuItemBuilder::with_id("show", "Show NEXORA X").build(app);
    let quit = MenuItemBuilder::with_id("quit", "Quit").build(app);
    let (Ok(show), Ok(quit)) = (show, quit) else {
        return;
    };
    let Ok(menu) = MenuBuilder::new(app).items(&[&show, &quit]).build() else {
        return;
    };
    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("NEXORA X")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    let _ = builder.build(app);
}

fn main() {
    // Chrome native messaging host mode (see browser.rs).
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--native-host") {
        browser::run_native_host();
        return;
    }
    tauri::Builder::default()
        // Single instance: magnet clicks / extension links forward to
        // the running app instead of spawning a second copy.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(payload) = browser::payload_from_args(&argv) {
                browser::deliver(app, payload);
            } else if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let app_data = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("nexora-x"));
            let _ = std::fs::create_dir_all(&app_data);

            app.manage(Sampler(Arc::new(Mutex::new(stats::Sample::default()))));
            let sampler = app.state::<Sampler>().0.clone();
            stats::spawn_sampler(sampler);
            let playtime = Arc::new(PlaytimeState::new(app_data.join("playtime.json")));
            playtime::spawn_playtime_watcher(playtime.clone());
            app.manage(playtime);
            app.manage(TorrentState::new(app_data.join("torrent-session")));
            app.manage(DownloadDir(Mutex::new(util::default_download_dir())));
            app.manage(HttpState(Mutex::new(std::collections::HashMap::new())));
            app.manage(browser::PendingLinks::default());
            // Settings: minimize-to-tray choice persisted across runs.
            let tray_state = settings::TrayState(std::sync::atomic::AtomicBool::new(
                settings::load_minimize_to_tray(app.handle()),
            ));
            app.manage(tray_state);
            build_tray(app.handle());
            if let Some(win) = app.get_webview_window("main") {
                let handle = app.handle().clone();
                win.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        let to_tray = handle
                            .try_state::<settings::TrayState>()
                            .map(|t| t.0.load(Ordering::Relaxed))
                            .unwrap_or(false);
                        if to_tray {
                            api.prevent_close();
                            if let Some(w) = handle.get_webview_window("main") {
                                let _ = w.hide();
                            }
                        }
                    }
                });
            }
            // Magnet links clicked in Chrome open in NEXORA X.
            browser::register_magnet_handler();
            // Cold start from a magnet click / extension link.
            if let Some(payload) = browser::payload_from_args(&std::env::args().collect::<Vec<_>>()) {
                app.state::<browser::PendingLinks>().push(payload);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // stats / network
            stats::get_stats,
            stats::get_specs,
            stats::ping_ms,
            speedtest::speed_test,
            network::set_dns,
            // optimizer / tune-up / tweaks / debloat / repair
            optimizer::run_tweak,
            optimizer::background_apps,
            optimizer::set_background_app,
            tuneup::scan_junk,
            tuneup::clean_temp,
            tuneup::get_startup,
            tuneup::set_startup_enabled,
            tweaks::tweak_list,
            tweaks::tweak_apply,
            tweaks::tweak_revert,
            debloat::appx_list,
            debloat::create_restore_point,
            debloat::remove_appx,
            repair::repair_run,
            repair::runtime_download,
            repair::runtime_cancel,
            repair::runtime_open_setup,
            // installer / drivers
            installer::apps_installed,
            installer::download_app,
            installer::download_hdsentinel,
            installer::cancel_app_download,
            installer::pick_app_folder,
            installer::winget_uninstall,
            installer::detect_gpu,
            installer::open_url,
            drivers::nvidia_models,
            drivers::nvidia_driver,
            drivers::amd_driver,
            drivers::download_driver,
            drivers::pause_driver_download,
            drivers::cancel_driver_download,
            drivers::resume_driver_download,
            drivers::pick_driver_folder,
            drivers::install_driver,
            // library: add a game by folder, play it from its exe
            recognize::pick_game_folder,
            recognize::recognize_game,
            library::launch_exe,
            library::open_folder,
            library::folder_size,
            covers::resolve_covers,
            playtime::get_playtime,
            playtime::track_game,
            // deals
            deals::fetch_free_games,
            deals::fetch_deals,
            // downloader
            downloader::get_download_dir,
            downloader::pick_download_dir,
            downloader::pick_torrent_file,
            downloader::http_download,
            downloader::http_pause,
            downloader::http_resume,
            downloader::http_cancel,
            downloader::torrent_add,
            downloader::torrent_add_file,
            downloader::torrent_pause,
            downloader::torrent_resume,
            downloader::torrent_remove,
            downloader::torrent_list,
            // browser integration (magnet handler + Chrome extension)
            browser::take_pending_links,
            browser::install_chrome_extension,
            browser::save_extension_file,
            // settings
            settings::get_settings,
            settings::set_autostart,
            settings::set_minimize_to_tray,
            // self-updater (GitHub releases, changed files only)
            updater::get_app_version,
            updater::check_for_updates,
            updater::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEXORA X");
}
