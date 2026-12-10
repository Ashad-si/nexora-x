//! Windows Debloat: restore point (always first) and allow-listed AppX
//! removal. Only the packages in `APPX` can be removed — anything else is
//! refused, so a tampered frontend cannot remove arbitrary packages.

use crate::util::{bg, ps};

const APPX: &[&str] = &[
    "Microsoft.BingNews", "Microsoft.BingWeather", "Microsoft.GetHelp", "Microsoft.Getstarted",
    "Microsoft.MicrosoftSolitaireCollection", "Microsoft.ZuneMusic", "Microsoft.ZuneVideo",
    "Microsoft.YourPhone", "Clipchamp.Clipchamp", "Microsoft.549981C3F5F10",
];

#[tauri::command]
pub async fn create_restore_point() -> Result<String, String> {
    bg(|| ps("Checkpoint-Computer -Description 'NEXORA X' -RestorePointType MODIFY_SETTINGS")).await
}

#[tauri::command]
pub async fn remove_appx(name: String) -> Result<String, String> {
    if !APPX.contains(&name.as_str()) {
        return Err("package not in allow-list".into());
    }
    bg(move || ps(&format!("Get-AppxPackage -Name '{name}' | Remove-AppxPackage"))).await
}
