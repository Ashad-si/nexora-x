//! App Installer (winget) and Drivers (GPU detection + official pages).

use crate::util::{bg, ps, run};

#[tauri::command]
pub async fn winget_install(id: String) -> Result<String, String> {
    let ok = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'));
    if !ok {
        return Err("invalid package id".into());
    }
    bg(move || {
        run("winget", &["install", "--id", id.as_str(), "-e", "--silent", "--accept-package-agreements", "--accept-source-agreements"])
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
    ];
    if !allowed.iter().any(|p| url.starts_with(p)) || url.contains(' ') || url.contains('"') {
        return Err("blocked url".into());
    }
    run("rundll32", &["url.dll,FileProtocolHandler", url.as_str()]).map(|_| ())
}
