//! App Installer: download an app's official setup and open it so the
//! user installs it themselves, uninstall, and installed-state checks.
//!
//! Installed detection reads the Windows uninstall registry (the same
//! list Settings → Apps shows) plus `winget list`. Matching winget
//! package ids alone misses every app installed outside winget, because
//! those show up in winget as ARP entries, not package ids.
//!
//! Downloads use `winget download`, which fetches the official latest
//! installer from the vendor without installing it; the setup is then
//! opened visibly for the user to click through.

use crate::util::{bg, ps, run};
use serde::Deserialize;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

/// Validate a winget package id.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
}

#[derive(Deserialize)]
pub struct AppCheck {
    pub id: String,
    /// Display names to look for in the uninstall registry.
    pub names: Vec<String>,
}

/// Display names from the uninstall registry (machine 64/32-bit + user).
#[cfg(windows)]
fn uninstall_display_names() -> Vec<String> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;
    let mut out = Vec::new();
    let roots = [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];
    for (hive, path) in roots {
        let Ok(key) = RegKey::predef(hive).open_subkey(path) else {
            continue;
        };
        for sub in key.enum_keys().flatten() {
            if let Ok(entry) = key.open_subkey(&sub) {
                if let Ok(name) = entry.get_value::<String, _>("DisplayName") {
                    out.push(name.to_ascii_lowercase());
                }
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn uninstall_display_names() -> Vec<String> {
    Vec::new()
}

/// Does a registry display name match one of the app's names? Exact or
/// prefix match ("Google Chrome" vs "Google Chrome" / "Steam" vs
/// "Steam"), so "EA" never matches half the registry.
fn name_matches(display: &str, names: &[String]) -> bool {
    names.iter().any(|n| {
        let n = n.to_ascii_lowercase();
        display == n
            || display
                .strip_prefix(&n)
                .map(|rest| rest.starts_with([' ', '(', '-']))
                .unwrap_or(false)
    })
}

/// Which of the given apps are currently installed, in order.
#[tauri::command]
pub async fn apps_installed(checks: Vec<AppCheck>) -> Result<Vec<bool>, String> {
    bg(move || {
        let displays = uninstall_display_names();
        // winget list as a second source (catches Store/MSIX installs
        // that have no uninstall-registry entry).
        let winget = run("winget", &["list", "--accept-source-agreements"])
            .unwrap_or_default()
            .to_ascii_lowercase();
        Ok(checks
            .iter()
            .map(|c| {
                displays.iter().any(|d| name_matches(d, &c.names))
                    || (!c.id.is_empty() && winget.contains(&c.id.to_ascii_lowercase()))
            })
            .collect())
    })
    .await
}

/// Download an app's official setup into `folder` (winget download —
/// always the vendor's latest), then open the setup for the user to
/// install manually. Returns the setup file name.
#[tauri::command]
pub async fn download_app(id: String, folder: String) -> Result<String, String> {
    if !valid_id(&id) {
        return Err("invalid package id".into());
    }
    bg(move || {
        let dir = std::path::PathBuf::from(&folder);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let before: std::collections::HashSet<_> = std::fs::read_dir(&dir)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        run(
            "winget",
            &[
                "download",
                "--id",
                id.as_str(),
                "-e",
                "--download-directory",
                folder.as_str(),
                "--accept-package-agreements",
                "--accept-source-agreements",
            ],
        )?;
        // The setup is the newest .exe/.msi that appeared (winget also
        // drops a .yaml manifest beside it — not an installer).
        let mut setups: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                !before.contains(p)
                    && p.extension()
                        .map(|x| {
                            x.eq_ignore_ascii_case("exe") || x.eq_ignore_ascii_case("msi")
                        })
                        .unwrap_or(false)
            })
            .collect();
        setups.sort_by_key(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        });
        let setup = setups
            .pop()
            .ok_or("download finished but no setup file was found")?;
        let name = setup
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // Open the setup visibly; the user installs it themselves.
        std::process::Command::new(&setup)
            .spawn()
            .map_err(|e| format!("downloaded {name}, but could not open it: {e}"))?;
        Ok(name)
    })
    .await
}

/// Hard Disk Sentinel has no winget package; its official setup ships as
/// a zip from harddisksentinel.com. Download it, extract, open the setup.
#[tauri::command]
pub async fn download_hdsentinel(folder: String) -> Result<String, String> {
    let dir = std::path::PathBuf::from(&folder);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip_path = dir.join("hdsentinel_setup.zip");
    let client = crate::util::http_client()?;
    let resp = client
        .get("https://www.harddisksentinel.com/hdsentinel_setup.zip")
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download failed: HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    std::fs::write(&zip_path, &bytes).map_err(|e| e.to_string())?;
    bg(move || {
        let extract = dir.join("hdsentinel_setup");
        let _ = std::fs::remove_dir_all(&extract);
        ps(&format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            zip_path.display(),
            extract.display()
        ))?;
        // The setup exe inside the zip (hdsentinel_setup.exe or similar).
        let mut setups: Vec<_> = std::fs::read_dir(&extract)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .map(|x| x.eq_ignore_ascii_case("exe"))
                    .unwrap_or(false)
            })
            .collect();
        setups.sort();
        let setup = setups
            .into_iter()
            .find(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase().contains("setup"))
                    .unwrap_or(false)
            })
            .ok_or("no setup found inside the download")?;
        let name = setup
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        std::process::Command::new(&setup)
            .spawn()
            .map_err(|e| format!("downloaded {name}, but could not open it: {e}"))?;
        Ok(name)
    })
    .await
}

/// Folder picker for where App Installer downloads setups.
#[tauri::command]
pub async fn pick_app_folder(app: AppHandle) -> Result<Option<String>, String> {
    let picked = bg(move || {
        Ok(app
            .dialog()
            .file()
            .set_title("Choose where apps download")
            .blocking_pick_folder()
            .and_then(|p| p.as_path().map(|p| p.to_path_buf())))
    })
    .await?;
    Ok(picked.map(|p| p.to_string_lossy().into_owned()))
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

#[tauri::command]
pub async fn detect_gpu() -> Result<String, String> {
    bg(|| ps("(Get-CimInstance Win32_VideoController).Name -join ' | '")).await
}

#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    // Store pages for Deals & Free Games links, plus driver sites.
    // No account sign-in pages: the app never signs in to a store.
    let allowed = [
        "https://store.epicgames.com/", "https://store.steampowered.com/",
        "https://www.cheapshark.com/redirect?dealID=", "https://www.nvidia.com/", "https://www.amd.com/",
        "https://www.gog.com/",
    ];
    if !allowed.iter().any(|p| url.starts_with(p)) || url.contains(' ') || url.contains('"') {
        return Err("blocked url".into());
    }
    run("rundll32", &["url.dll,FileProtocolHandler", url.as_str()]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_matching() {
        let chrome = vec!["Google Chrome".to_string()];
        assert!(name_matches("google chrome", &chrome));
        assert!(!name_matches("google chrome canary", &vec!["Chrome".into()]));
        let steam = vec!["Steam".to_string()];
        assert!(name_matches("steam", &steam));
        assert!(!name_matches("steamcmd", &steam));
        let ea = vec!["EA app".to_string(), "EA Desktop".to_string()];
        assert!(name_matches("ea app", &ea));
        assert!(!name_matches("ea sports fc 25", &ea));
    }
}
