//! Windows Debloat: remove preinstalled apps the user does not need.
//!
//! The catalog below is the allow-list — only these packages can be
//! removed, so a tampered frontend cannot remove arbitrary packages.
//! Installed state is checked live (`Get-AppxPackage`) so the UI badge
//! shows the truth. A restore point is available but optional: removal
//! works with or without one.

use crate::util::{bg, ps};
use base64::Engine;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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
    /// The app's own icon as a data URL (installed apps only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Parse `Get-AppxPackage | Select-Object Name,InstallLocation |
/// ConvertTo-Json` output into lowercase package name -> install folder.
fn parse_installed(json: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return out;
    };
    let rows = match &value {
        serde_json::Value::Array(a) => a.clone(),
        serde_json::Value::Object(_) => vec![value.clone()],
        _ => vec![],
    };
    for row in rows {
        if let (Some(name), Some(loc)) = (
            row.get("Name").and_then(|v| v.as_str()),
            row.get("InstallLocation").and_then(|v| v.as_str()),
        ) {
            out.insert(name.to_ascii_lowercase(), loc.to_string());
        }
    }
    out
}

/// The app's logo from its package folder, as a PNG data URL. AppX
/// packages keep logos under Assets\ (Square44x44Logo and friends, often
/// with scale suffixes); prefer the 44x44 tile, then any Logo/StoreLogo.
fn package_icon(install_location: &str) -> Option<String> {
    let root = Path::new(install_location);
    let mut candidates: Vec<PathBuf> = Vec::new();
    for dir in [root.join("Assets"), root.to_path_buf()] {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x.eq_ignore_ascii_case("png")).unwrap_or(false) {
                    candidates.push(p);
                }
            }
        }
    }
    let score = |p: &PathBuf| -> u8 {
        let n = p.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        if n.contains("44x44") {
            0
        } else if n.contains("square44") {
            1
        } else if n.contains("storelogo") {
            2
        } else if n.contains("logo") {
            3
        } else {
            9
        }
    };
    candidates.sort_by_key(|p| (score(p), p.clone()));
    let best = candidates.into_iter().find(|p| score(p) < 9)?;
    let bytes = std::fs::read(&best).ok()?;
    if bytes.len() > 256 * 1024 {
        return None;
    }
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

/// The debloat catalog with live installed state and icons for each app.
#[tauri::command]
pub async fn appx_list() -> Result<Vec<DebloatApp>, String> {
    bg(|| {
        let out = ps(
            "Get-AppxPackage | Select-Object Name,InstallLocation | ConvertTo-Json -Compress",
        )?;
        let installed = parse_installed(&out);
        Ok(APPS
            .iter()
            .map(|(package, name, desc)| {
                let loc = installed.get(&package.to_ascii_lowercase());
                DebloatApp {
                    package: package.to_string(),
                    name: name.to_string(),
                    desc: desc.to_string(),
                    installed: loc.is_some(),
                    icon: loc.and_then(|l| package_icon(l)),
                }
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
    use std::collections::HashSet;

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
        let json = r#"[{"Name":"Microsoft.BingNews","InstallLocation":"C:\\Program Files\\WindowsApps\\Microsoft.BingNews_1.0"},
        {"Name":"Clipchamp.Clipchamp","InstallLocation":"C:\\Program Files\\WindowsApps\\Clipchamp"},
        {"Name":"microsoft.windowscommunicationsapps","InstallLocation":"C:\\Program Files\\WindowsApps\\comm"}]"#;
        let map = parse_installed(json);
        assert!(map.contains_key("microsoft.bingnews"));
        assert!(map.contains_key("clipchamp.clipchamp"));
        assert!(map.contains_key("microsoft.windowscommunicationsapps"));
        assert!(!map.contains_key("microsoft.gethelp"));
        assert!(parse_installed("").is_empty());
        assert!(parse_installed("not json").is_empty());
    }
}
