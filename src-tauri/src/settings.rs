//! Settings page: start with Windows + minimize to tray.
//!
//! Autostart is the per-user HKCU Run key (no admin). Minimize-to-tray
//! is persisted in app_data/settings.json so the close handler knows
//! the choice before the frontend loads; the tray icon itself is built
//! in main.rs setup.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, State};

#[derive(Default)]
pub struct TrayState(pub AtomicBool);

#[derive(Serialize, Deserialize, Default)]
struct StoredSettings {
    minimize_to_tray: bool,
}

fn settings_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("nexora-x"))
        .join("settings.json")
}

/// Load the persisted minimize-to-tray choice at startup.
pub fn load_minimize_to_tray(app: &AppHandle) -> bool {
    std::fs::read_to_string(settings_path(app))
        .ok()
        .and_then(|t| serde_json::from_str::<StoredSettings>(&t).ok())
        .map(|s| s.minimize_to_tray)
        .unwrap_or(false)
}

#[derive(Serialize)]
pub struct Settings {
    pub autostart: bool,
    pub minimize_to_tray: bool,
}

#[cfg(windows)]
fn autostart_enabled() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .and_then(|k| k.get_value::<String, _>("NEXORA X"))
        .is_ok()
}

#[cfg(not(windows))]
fn autostart_enabled() -> bool {
    false
}

#[tauri::command]
pub fn get_settings(app: AppHandle, tray: State<'_, TrayState>) -> Settings {
    let _ = &app;
    Settings {
        autostart: autostart_enabled(),
        minimize_to_tray: tray.0.load(Ordering::Relaxed),
    }
}

#[tauri::command]
pub fn set_autostart(enabled: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run, _) = hkcu
            .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .map_err(|e| e.to_string())?;
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            run.set_value("NEXORA X", &format!("\"{}\"", exe.to_string_lossy()))
                .map_err(|e| e.to_string())?;
        } else {
            let _ = run.delete_value("NEXORA X");
        }
    }
    #[cfg(not(windows))]
    let _ = enabled;
    Ok(autostart_enabled())
}

#[tauri::command]
pub fn set_minimize_to_tray(
    app: AppHandle,
    tray: State<'_, TrayState>,
    enabled: bool,
) -> Result<bool, String> {
    tray.0.store(enabled, Ordering::Relaxed);
    let stored = StoredSettings {
        minimize_to_tray: enabled,
    };
    let path = settings_path(&app);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(
        &path,
        serde_json::to_string(&stored).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(enabled)
}
