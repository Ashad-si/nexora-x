#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! NEXORA X — Windows gaming utility (Tauri 2 + Rust).
//!
//! Backend commands live in modules: stats, network, optimizer, tuneup,
//! debloat, installer, launchers, deals, torrent, downloader, updater.

mod accounts;
mod covers;
mod drivers;
mod debloat;
mod deals;
mod downloader;
mod epic;
mod gog;
mod installer;
mod launchers;
mod network;
mod optimizer;
mod playtime;
mod recognize;
mod scan;
mod speedtest;
mod stats;
mod steam;
mod torrent;
mod tuneup;
mod ubisoft;
mod updater;
mod util;

use downloader::{DownloadDir, HttpState};
use playtime::PlaytimeState;
use stats::Sampler;
use std::sync::{Arc, Mutex};
use tauri::Manager;
use torrent::TorrentState;

fn main() {
    tauri::Builder::default()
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
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // stats / network
            stats::get_stats,
            stats::ping_ms,
            speedtest::speed_test,
            network::set_dns,
            // optimizer / tune-up / debloat
            optimizer::run_tweak,
            tuneup::scan_junk,
            tuneup::clean_temp,
            tuneup::get_startup,
            tuneup::set_startup_enabled,
            debloat::create_restore_point,
            debloat::remove_appx,
            // installer / drivers
            installer::winget_install,
            installer::winget_uninstall,
            installer::winget_installed,
            installer::detect_gpu,
            // accounts (Steam / Epic / GOG full owned libraries)
            steam::steam_detect_id,
            steam::steam_account_status,
            steam::steam_account_library,
            epic::epic_login_url,
            epic::epic_login_webview,
            epic::epic_exchange_code,
            epic::epic_disconnect,
            epic::epic_account_status,
            epic::epic_account_library,
            gog::gog_login_url,
            gog::gog_exchange_code,
            gog::gog_disconnect,
            gog::gog_account_status,
            gog::gog_db_library,
            gog::gog_account_library,
            ubisoft::ubisoft_account_library,
            drivers::nvidia_models,
            drivers::nvidia_driver,
            drivers::amd_driver,
            drivers::download_driver,
            drivers::pause_driver_download,
            drivers::resume_driver_download,
            drivers::pick_driver_folder,
            drivers::install_driver,
            installer::open_url,
            // drive scan (the main way games get into the library)
            scan::list_drives,
            scan::scan_drives,
            // add a game by picking its folder
            recognize::pick_game_folder,
            recognize::recognize_game,
            // launchers / library
            launchers::detect_launchers,
            launchers::scan_steam,
            launchers::scan_launcher,
            launchers::scan_launcher_games,
            launchers::launch_uri,
            launchers::launch_exe,
            covers::resolve_covers,
            playtime::steam_playtime,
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
            // self-updater (GitHub releases, changed files only)
            updater::get_app_version,
            updater::check_for_updates,
            updater::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEXORA X");
}
