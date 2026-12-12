//! Windows Debloat: remove preinstalled apps the user does not need.
//!
//! The catalog below is the allow-list — only these packages can be
//! removed, so a tampered frontend cannot remove arbitrary packages.
//! Installed state is checked live (`Get-AppxPackage`) so the UI badge
//! shows the truth. A restore point is available but optional: removal
//! works with or without one.

use crate::util::{bg, ps};
use serde::Serialize;
use std::collections::HashSet;

/// (package name, display name, description) — order matches the UI.
const APPS: &[(&str, &str, &str)] = &[
    ("Microsoft.3DBuilder", "3D Builder", "Legacy 3D modeling app most people never open."),
    ("Microsoft.BingWeather", "Weather", "Bing-powered weather app."),
    ("Microsoft.BingNews", "News", "Bing-powered news feed app."),
    ("Microsoft.GetHelp", "Get Help", "Microsoft support ticket app."),
    ("Microsoft.Getstarted", "Tips", "Windows tips/tutorial app."),
    ("Microsoft.Microsoft3DViewer", "3D Viewer", "3D model viewer."),
    ("Microsoft.MixedReality.Portal", "Mixed Reality Portal", "VR portal - only needed with a headset."),
    ("Microsoft.MicrosoftOfficeHub", "Office Hub", "Office promo tile - not Office itself."),
    ("Microsoft.MicrosoftSolitaireCollection", "Solitaire Collection", "Ad-supported card games."),
    ("Microsoft.People", "People", "Contacts hub most people don't use standalone."),
    ("Microsoft.Wallet", "Wallet", "Largely unused payments app."),
    ("Microsoft.SkypeApp", "Skype", "Consumer Skype app."),
    ("Microsoft.YourPhone", "Phone Link", "Android/iPhone linking app - keep if you use it."),
    ("Microsoft.ZuneMusic", "Groove Music", "Legacy media player."),
    ("Microsoft.ZuneVideo", "Movies & TV", "Legacy video player."),
    ("Microsoft.GamingApp", "Xbox App", "Skip this one if you play Game Pass titles."),
    ("Microsoft.XboxGamingOverlay", "Xbox Game Bar UI", "Xbox overlay UI components."),
    ("Microsoft.XboxIdentityProvider", "Xbox Identity Provider", "Xbox sign-in service app."),
    ("Microsoft.XboxSpeechToTextOverlay", "Xbox Speech Overlay", "Xbox voice-chat captions overlay."),
    ("Microsoft.WindowsFeedbackHub", "Feedback Hub", "Sends feedback to Microsoft."),
    ("Microsoft.WindowsMaps", "Maps", "Offline/online maps app."),
    ("Microsoft.WindowsSoundRecorder", "Voice Recorder", "Basic audio recorder."),
    ("Clipchamp.Clipchamp", "Clipchamp", "Preinstalled video editor."),
    ("MicrosoftTeams", "Teams (Consumer)", "Consumer Teams chat app."),
    ("Microsoft.549981C3F5F10", "Cortana", "Legacy Cortana assistant app."),
    ("microsoft.windowscommunicationsapps", "Mail and Calendar", "Built-in Mail/Calendar app."),
];

#[derive(Serialize)]
pub struct DebloatApp {
    pub package: String,
    pub name: String,
    pub desc: String,
    pub installed: bool,
}

/// Parse `Get-AppxPackage | Select-Object -ExpandProperty Name` output
/// (one package name per line) into a lowercase set for matching.
fn parse_installed(out: &str) -> HashSet<String> {
    out.lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect()
}

/// The debloat catalog with live installed state for each app.
#[tauri::command]
pub async fn appx_list() -> Result<Vec<DebloatApp>, String> {
    bg(|| {
        let out = ps("Get-AppxPackage | Select-Object -ExpandProperty Name")?;
        let installed = parse_installed(&out);
        Ok(APPS
            .iter()
            .map(|(package, name, desc)| DebloatApp {
                package: package.to_string(),
                name: name.to_string(),
                desc: desc.to_string(),
                installed: installed.contains(&package.to_ascii_lowercase()),
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn create_restore_point() -> Result<String, String> {
    bg(|| ps("Checkpoint-Computer -Description 'NEXORA X' -RestorePointType MODIFY_SETTINGS")).await
}

#[tauri::command]
pub async fn remove_appx(name: String) -> Result<String, String> {
    if !APPS.iter().any(|(package, _, _)| *package == name) {
        return Err("package not in allow-list".into());
    }
    bg(move || ps(&format!("Get-AppxPackage -Name '{name}' | Remove-AppxPackage"))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_26_unique_packages() {
        assert_eq!(APPS.len(), 26);
        let mut seen = HashSet::new();
        for (package, name, desc) in APPS {
            assert!(seen.insert(package.to_ascii_lowercase()), "dup {package}");
            assert!(!name.is_empty() && !desc.is_empty());
        }
    }

    #[test]
    fn parse_installed_matches_case_insensitively() {
        let out = "Microsoft.BingNews\r\nClipchamp.Clipchamp\r\n\r\nmicrosoft.windowscommunicationsapps\r\n";
        let set = parse_installed(out);
        assert!(set.contains("microsoft.bingnews"));
        assert!(set.contains("clipchamp.clipchamp"));
        assert!(set.contains("microsoft.windowscommunicationsapps"));
        assert!(!set.contains("microsoft.gethelp"));
    }
}
