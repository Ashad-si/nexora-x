//! PC Tune-Up: temp-file scan/clean and the Windows startup list.

use crate::util::{bg, ps};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct Junk {
    pub name: String,
    pub bytes: u64,
}

fn dir_size(p: &Path) -> u64 {
    fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => dir_size(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum::<u64>()
        })
        .unwrap_or(0)
}

fn clear_dir(p: &Path) -> u64 {
    let mut freed = 0;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            let size = match e.metadata() {
                Ok(m) if m.is_dir() => dir_size(&path),
                Ok(m) => m.len(),
                Err(_) => 0,
            };
            let ok = if path.is_dir() { fs::remove_dir_all(&path).is_ok() } else { fs::remove_file(&path).is_ok() };
            if ok {
                freed += size;
            }
        }
    }
    freed
}

/// Junk categories: (label, folders whose *contents* are junk).
/// Only well-known cache/temp locations — never app data, saves or
/// settings. Locked files (app running) are skipped by clear_dir.
fn junk_categories() -> Vec<(String, Vec<PathBuf>)> {
    let local = std::env::var("LOCALAPPDATA").map(PathBuf::from).ok();
    let roaming = std::env::var("APPDATA").map(PathBuf::from).ok();
    let windir = std::env::var("WINDIR").map(PathBuf::from).ok();
    let mut v: Vec<(String, Vec<PathBuf>)> = vec![
        ("User temp files".into(), vec![std::env::temp_dir()]),
    ];
    if let Some(w) = &windir {
        v.push(("Windows temp files".into(), vec![w.join("Temp")]));
        v.push((
            "Windows Update cache".into(),
            vec![w.join("SoftwareDistribution").join("Download")],
        ));
    }
    // Browser caches: every profile's Cache / Code Cache / GPUCache.
    let browser = |base: PathBuf| -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(&base) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    for sub in ["Cache", "Code Cache", "GPUCache"] {
                        out.push(e.path().join(sub));
                    }
                }
            }
        }
        out
    };
    if let Some(l) = &local {
        v.push(("Chrome cache".into(), browser(l.join("Google/Chrome/User Data"))));
        v.push(("Edge cache".into(), browser(l.join("Microsoft/Edge/User Data"))));
        v.push(("Brave cache".into(), browser(l.join("BraveSoftware/Brave-Browser/User Data"))));
        v.push((
            "Shader caches (DirectX / NVIDIA / AMD)".into(),
            vec![
                l.join("D3DSCache"),
                l.join("NVIDIA/DXCache"),
                l.join("NVIDIA/GLCache"),
                l.join("AMD/DxCache"),
                l.join("AMD/DxcCache"),
            ],
        ));
        v.push((
            "Crash dumps & error reports".into(),
            vec![
                l.join("CrashDumps"),
                l.join("Microsoft/Windows/WER"),
            ],
        ));
        v.push(("Spotify cache".into(), vec![l.join("Spotify/Data")]));
    }
    if let Some(r) = &roaming {
        v.push((
            "Discord cache".into(),
            vec![
                r.join("discord/Cache"),
                r.join("discord/Code Cache"),
                r.join("discord/GPUCache"),
            ],
        ));
    }
    // Recycle Bin on the system drive.
    if let Some(w) = &windir {
        if let Some(drive) = w.components().next() {
            v.push((
                "Recycle Bin".into(),
                vec![PathBuf::from(drive.as_os_str()).join("$Recycle.Bin")],
            ));
        }
    }
    // Keep only categories with at least one existing folder.
    v.retain(|(_, dirs)| dirs.iter().any(|d| d.is_dir()));
    v
}

/// Junk scan with live progress on the `junk-progress` event
/// ({ bytes, files, done }): the UI bar fills as junk is found. The
/// total is unknown until the walk ends, so progress is bytes found
/// so far; the bar animates and the counter climbs.
#[tauri::command]
pub async fn scan_junk(app: tauri::AppHandle) -> Result<Vec<Junk>, String> {
    use tauri::Emitter;
    bg(move || {
        let mut found: u64 = 0;
        let mut files: u64 = 0;
        let mut last_emit = std::time::Instant::now();
        let mut out = Vec::new();
        for (name, dirs) in junk_categories() {
            let mut bytes = 0;
            for dir in &dirs {
                bytes += dir_size_progress(dir, &mut found, &mut files, &mut last_emit, &app);
            }
            out.push(Junk { name, bytes });
        }
        let _ = app.emit(
            "junk-progress",
            serde_json::json!({"bytes": found, "files": files, "done": true}),
        );
        Ok(out)
    })
    .await
}

fn dir_size_progress(
    p: &Path,
    found: &mut u64,
    files: &mut u64,
    last_emit: &mut std::time::Instant,
    app: &tauri::AppHandle,
) -> u64 {
    use tauri::Emitter;
    let mut total = 0u64;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => {
                    total += dir_size_progress(&e.path(), found, files, last_emit, app);
                }
                Ok(m) => {
                    total += m.len();
                    *found += m.len();
                    *files += 1;
                    if last_emit.elapsed() >= std::time::Duration::from_millis(200) {
                        *last_emit = std::time::Instant::now();
                        let _ = app.emit(
                            "junk-progress",
                            serde_json::json!({"bytes": *found, "files": *files, "done": false}),
                        );
                    }
                }
                Err(_) => {}
            }
        }
    }
    total
}

#[tauri::command]
pub async fn clean_temp() -> Result<u64, String> {
    bg(|| {
        Ok(junk_categories()
            .iter()
            .flat_map(|(_, dirs)| dirs.iter())
            .map(|p| clear_dir(p))
            .sum())
    })
    .await
}

// ---------------------------------------------------------------------------
// Startup apps: list (Win32_StartupCommand) + enable/disable via the
// StartupApproved registry key, the same mechanism Task Manager uses.
// Disabling writes a 12-byte REG_BINARY value whose first byte is 0x02;
// enabling deletes the value (absent = enabled). The entry itself is never
// deleted, so it can always be turned back on.
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct StartupApp {
    pub name: String,
    pub command: String,
    pub location: String,
    #[serde(default)]
    pub enabled: bool,
    /// The app's own icon as a data URL, extracted from its exe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Map a Win32_StartupCommand Location to the StartupApproved subkey that
/// holds its approval state. WOW6432Node (32-bit) Run entries live under
/// Run32; everything else from a Run key lives under Run; Startup-folder
/// shortcuts live under StartupFolder.
fn approved_subkey(location: &str) -> Option<&'static str> {
    let l = location.to_ascii_lowercase();
    if l.contains("wow6432node") {
        Some("Run32")
    } else if l.contains("currentversion\\run") {
        Some("Run")
    } else if l.contains("startup") {
        Some("StartupFolder")
    } else {
        None
    }
}

#[cfg(windows)]
fn startup_enabled(name: &str, location: &str) -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let Some(sub) = approved_subkey(location) else {
        return true;
    };
    let Ok(approved) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(format!(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\{sub}"
    )) else {
        return true;
    };
    match approved.get_raw_value(name) {
        Ok(v) => v.bytes.first().copied() != Some(2),
        Err(_) => true,
    }
}

#[cfg(not(windows))]
fn startup_enabled(_name: &str, _location: &str) -> bool {
    true
}

#[tauri::command]
pub async fn get_startup() -> Result<Vec<StartupApp>, String> {
    let json = bg(|| {
        ps("Get-CimInstance Win32_StartupCommand | Select-Object Name,Command,Location | ConvertTo-Json -Compress")
    })
    .await?;
    // PowerShell returns a single object (not an array) for one entry,
    // and nothing at all when there are none.
    let mut raw: Vec<StartupApp> = if json.trim().is_empty() {
        vec![]
    } else if json.trim_start().starts_with('[') {
        serde_json::from_str(&json).map_err(|e| e.to_string())?
    } else {
        vec![serde_json::from_str(&json).map_err(|e| e.to_string())?]
    };
    for a in raw.iter_mut() {
        a.enabled = startup_enabled(&a.name, &a.location);
    }
    // The same app often appears twice (HKCU + HKLM Run keys with the
    // identical command) — show it once. Icons come from the exe itself
    // so each row is recognizable without reading the path.
    let mut seen = std::collections::HashSet::new();
    raw.retain(|a| {
        seen.insert(format!(
            "{}|{}",
            a.name.to_ascii_lowercase(),
            a.command.to_ascii_lowercase()
        ))
    });
    bg(move || {
        for a in raw.iter_mut() {
            a.icon = crate::icons::command_exe_path(&a.command)
                .and_then(|p| crate::icons::exe_icon_data_url(&p));
        }
        Ok(raw)
    })
    .await
}

#[tauri::command]
pub fn set_startup_enabled(name: String, location: String, enabled: bool) -> Result<(), String> {
    if name.is_empty() || name.len() > 255 || name.contains('\0') {
        return Err("invalid startup entry name".into());
    }
    #[cfg(windows)]
    {
        use winreg::enums::REG_BINARY;
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::{RegKey, RegValue};
        let Some(sub) = approved_subkey(&location) else {
            return Err("unsupported startup location".into());
        };
        let path = format!(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\{sub}"
        );
        let base = RegKey::predef(HKEY_CURRENT_USER);
        let key = match base.open_subkey(&path) {
            Ok(k) => k,
            Err(_) => base
                .create_subkey(&path)
                .map(|(k, _)| k)
                .map_err(|e| e.to_string())?,
        };
        if enabled {
            // Absent = enabled; deleting a missing value is fine.
            let _ = key.delete_value(&name);
        } else {
            let mut bytes = [0u8; 12];
            bytes[0] = 2;
            key.set_raw_value(
                &name,
                &RegValue {
                    bytes: bytes.to_vec().into(),
                    vtype: REG_BINARY,
                },
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (name, location, enabled);
        Err("startup toggle is Windows-only".into())
    }
}
