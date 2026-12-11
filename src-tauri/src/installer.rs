//! App Installer (winget): install, uninstall, and installed-state checks.

use crate::util::{bg, ps, run};

/// Validate a winget package id (same allow-list as the installer).
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
}

#[tauri::command]
pub async fn winget_install(id: String) -> Result<String, String> {
    if !valid_id(&id) {
        return Err("invalid package id".into());
    }
    bg(move || {
        run("winget", &["install", "--id", id.as_str(), "-e", "--silent", "--accept-package-agreements", "--accept-source-agreements"])
    })
    .await
}

#[tauri::command]
pub async fn winget_uninstall(id: String) -> Result<String, String> {
    if !valid_id(&id) {
        return Err("invalid package id".into());
    }
    bg(move || {
        run("winget", &["uninstall", "--id", id.as_str(), "-e", "--silent", "--accept-source-agreements"])
    })
    .await
}

/// Which of the given package ids are currently installed, in order.
/// One `winget list` call; ids are matched case-insensitively against the
/// output. A failed list (winget missing, etc.) is an error the UI treats
/// as "unknown" rather than guessing.
#[tauri::command]
pub async fn winget_installed(ids: Vec<String>) -> Result<Vec<bool>, String> {
    bg(move || {
        let out = run("winget", &["list", "--accept-source-agreements"])?;
        let lower = out.to_ascii_lowercase();
        Ok(ids
            .iter()
            .map(|id| lower.contains(&id.to_ascii_lowercase()))
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn detect_gpu() -> Result<String, String> {
    bg(|| ps("(Get-CimInstance Win32_VideoController).Name -join ' | '")).await
}

#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    let allowed = [
        "https://store.epicgames.com/", "https://store.steampowered.com/",
        "https://www.cheapshark.com/redirect?dealID=", "https://www.nvidia.com/", "https://www.amd.com/",
        // account sign-in pages (Epic / GOG login, Steam API key page)
        "https://www.epicgames.com/", "https://auth.gog.com/", "https://steamcommunity.com/",
        "https://www.gog.com/",
    ];
    if !allowed.iter().any(|p| url.starts_with(p)) || url.contains(' ') || url.contains('"') {
        return Err("blocked url".into());
    }
    run("rundll32", &["url.dll,FileProtocolHandler", url.as_str()]).map(|_| ())
}
