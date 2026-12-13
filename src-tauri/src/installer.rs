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
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use tauri::{AppHandle, Emitter};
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

/// Progress for App Installer downloads, on the `app-progress` event.
/// winget does not report a percentage, so the bar is driven by the
/// downloaded MB (the setup file growing in the folder) + live Mbps.
#[derive(Clone, Serialize)]
struct AppProgress {
    id: String,
    mb: f64,
    mbps: f64,
    done: bool,
    ok: bool,
    cancelled: bool,
}

/// Package ids whose download the user cancelled.
static APP_CANCELS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn app_cancelled(id: &str) -> bool {
    APP_CANCELS.lock().map(|c| c.contains(id)).unwrap_or(false)
}

fn emit_app(app: &AppHandle, id: &str, mb: f64, mbps: f64, done: bool, ok: bool, cancelled: bool) {
    let _ = app.emit(
        "app-progress",
        AppProgress {
            id: id.to_string(),
            mb,
            mbps,
            done,
            ok,
            cancelled,
        },
    );
}

/// Cancel an App Installer download in progress.
#[tauri::command]
pub fn cancel_app_download(id: String) {
    if let Ok(mut c) = APP_CANCELS.lock() {
        c.insert(id);
    }
}

/// Total bytes of files in `dir` that were not there in `before`.
fn new_files_bytes(dir: &std::path::Path, before: &HashSet<std::path::PathBuf>) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| !before.contains(p))
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Download an app's official setup into `folder` (winget download —
/// always the vendor's latest), with a live progress bar and Cancel,
/// then open the setup for the user to install manually. Returns the
/// setup file name.
/// Open a downloaded setup the way double-clicking it would: exe runs
/// directly, msi goes through Windows Installer, msix/appx through the
/// shell. Always visible — the user installs it themselves.
fn open_setup(setup: &std::path::Path) -> std::io::Result<()> {
    let ext = setup
        .extension()
        .map(|x| x.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut cmd = match ext.as_str() {
        "msi" => {
            let mut c = std::process::Command::new("msiexec");
            c.arg("/i").arg(setup);
            c
        }
        "msix" | "appx" => {
            let mut c = std::process::Command::new("explorer");
            c.arg(setup);
            c
        }
        _ => std::process::Command::new(setup),
    };
    if let Some(parent) = setup.parent() {
        cmd.current_dir(parent);
    }
    cmd.spawn().map(|_| ())
}

#[tauri::command]
pub async fn download_app(app: AppHandle, id: String, folder: String) -> Result<String, String> {
    if !valid_id(&id) {
        return Err("invalid package id".into());
    }
    if let Ok(mut c) = APP_CANCELS.lock() {
        c.remove(&id);
    }
    let app2 = app.clone();
    let id2 = id.clone();
    bg(move || {
        let dir = std::path::PathBuf::from(&folder);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let before: HashSet<_> = std::fs::read_dir(&dir)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        // Microsoft Store ids (e.g. Movies & TV 9WZDNCRFJ3P2) are
        // Store-licensed: `winget download` refuses them (exit
        // -1978335114), so install them directly with winget instead
        // of fetching a setup file.
        let store_app = !id2.contains('.');
        let mut cmd = std::process::Command::new("winget");
        if store_app {
            cmd.args(["install", "--id", id2.as_str(), "-e", "--source", "msstore"]);
        } else {
            cmd.args(["download", "--id", id2.as_str(), "-e"]);
        }
        cmd.args(["--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"]);
        if !store_app {
            cmd.args(["--download-directory", folder.as_str()]);
        }
        // Null stdio, never piped-and-unread: a full pipe buffer would
        // block winget mid-download (stuck at 0 MB forever).
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let started = std::time::Instant::now();
        let status = loop {
            if app_cancelled(&id2) {
                let _ = child.kill();
                let _ = child.wait();
                // Remove the partial setup so a retry starts clean.
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if !before.contains(&p) {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
                emit_app(&app2, &id2, 0.0, 0.0, true, false, true);
                return Err("cancelled".into());
            }
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(status) => break status,
                None => {
                    let bytes = new_files_bytes(&dir, &before);
                    let secs = started.elapsed().as_secs_f64().max(0.001);
                    emit_app(
                        &app2,
                        &id2,
                        bytes as f64 / 1_048_576.0,
                        bytes as f64 * 8.0 / secs / 1_000_000.0,
                        false,
                        false,
                        false,
                    );
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
            }
        };
        if !status.success() {
            emit_app(&app2, &id2, 0.0, 0.0, true, false, false);
            if store_app {
                // winget's msstore source fails on some PCs (Store
                // agreements/account). Open the app's Microsoft Store
                // page instead — one click there installs it.
                let uri = format!("ms-windows-store://pdp/?ProductId={id2}");
                let _ = std::process::Command::new("cmd")
                    .args(["/C", "start", "", &uri])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                return Ok("store".into());
            }
            return Err(format!(
                "winget download failed (exit {})",
                status.code().unwrap_or(-1)
            ));
        }
        if store_app {
            emit_app(&app2, &id2, 0.0, 0.0, true, true, false);
            return Ok("installed".into());
        }
        // The setup is the newest installer file winget produced. A file
        // that already existed from an earlier attempt counts too when
        // winget just rewrote it (modified during this download) —
        // requiring a brand-new path meant the setup was never opened
        // on retry. winget also drops a .yaml manifest — not an installer.
        let started_sys = std::time::SystemTime::now()
            .checked_sub(started.elapsed() + std::time::Duration::from_secs(2))
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let mut setups: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let is_installer = p
                    .extension()
                    .map(|x| {
                        x.eq_ignore_ascii_case("exe")
                            || x.eq_ignore_ascii_case("msi")
                            || x.eq_ignore_ascii_case("msix")
                            || x.eq_ignore_ascii_case("appx")
                    })
                    .unwrap_or(false);
                if !is_installer {
                    return false;
                }
                if !before.contains(p) {
                    return true;
                }
                std::fs::metadata(p)
                    .and_then(|m| m.modified())
                    .map(|t| t >= started_sys)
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
        let bytes = std::fs::metadata(&setup).map(|m| m.len()).unwrap_or(0);
        let secs = started.elapsed().as_secs_f64().max(0.001);
        emit_app(
            &app2,
            &id2,
            bytes as f64 / 1_048_576.0,
            bytes as f64 * 8.0 / secs / 1_000_000.0,
            true,
            true,
            false,
        );
        // Open the setup automatically; the user installs it themselves.
        open_setup(&setup)
            .map_err(|e| format!("downloaded {name}, but could not open it: {e}"))?;
        Ok(name)
    })
    .await
}

/// Hard Disk Sentinel has no winget package; its official setup ships as
/// a zip from harddisksentinel.com. Download it (progress + Cancel like
/// every app), extract, open the setup.
#[tauri::command]
pub async fn download_hdsentinel(app: AppHandle, folder: String) -> Result<String, String> {
    let id = "hdsentinel";
    if let Ok(mut c) = APP_CANCELS.lock() {
        c.remove(id);
    }
    let dir = std::path::PathBuf::from(&folder);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip_path = dir.join("hdsentinel_setup.zip");
    let client = crate::util::http_client()?;
    let mut resp = client
        .get("https://www.harddisksentinel.com/hdsentinel_setup.zip")
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download failed: HTTP {}", resp.status()));
    }
    use std::io::Write;
    let mut file = std::fs::File::create(&zip_path).map_err(|e| e.to_string())?;
    let mut downloaded: u64 = 0;
    let started = std::time::Instant::now();
    let mut last_emit = std::time::Instant::now();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if app_cancelled(id) {
            drop(file);
            let _ = std::fs::remove_file(&zip_path);
            emit_app(&app, id, 0.0, 0.0, true, false, true);
            return Err("cancelled".into());
        }
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        downloaded += chunk.len() as u64;
        if last_emit.elapsed() >= std::time::Duration::from_millis(250) {
            last_emit = std::time::Instant::now();
            let secs = started.elapsed().as_secs_f64().max(0.001);
            emit_app(
                &app,
                id,
                downloaded as f64 / 1_048_576.0,
                downloaded as f64 * 8.0 / secs / 1_000_000.0,
                false,
                false,
                false,
            );
        }
    }
    drop(file);
    let secs = started.elapsed().as_secs_f64().max(0.001);
    emit_app(
        &app,
        id,
        downloaded as f64 / 1_048_576.0,
        downloaded as f64 * 8.0 / secs / 1_000_000.0,
        true,
        true,
        false,
    );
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
        open_setup(&setup)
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
        if id.contains('.') {
            run("winget", &["uninstall", "--id", id.as_str(), "-e", "--silent", "--accept-source-agreements"])
        } else {
            run("winget", &["uninstall", "--id", id.as_str(), "-e", "--source", "msstore", "--silent", "--accept-source-agreements"])
        }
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
