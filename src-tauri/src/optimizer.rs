//! One-click Game Boost tweaks: power plan, Game Mode, DNS flush,
//! telemetry off. Each tweak id is allow-listed — unknown ids are refused.
//! Also reports the extra (third-party) apps running in the background,
//! so the Optimizer can show an accurate count.

use crate::util::{bg, run};
use serde::Serialize;
use std::collections::HashMap;

#[tauri::command]
pub async fn run_tweak(id: String) -> Result<String, String> {
    bg(move || match id.as_str() {
        "power_high" => run("powercfg", &["/setactive", "8c5e7fda-e8bf-4a96-9a85-a6e27a1c8f2e"]),
        "power_balanced" => run("powercfg", &["/setactive", "381b4222-f694-41f0-9685-ff5bb260df2e"]),
        "game_mode" => run("reg", &["add", "HKCU\\Software\\Microsoft\\GameBar", "/v", "AutoGameModeEnabled", "/t", "REG_DWORD", "/d", "1", "/f"]),
        "flush_dns" => run("ipconfig", &["/flushdns"]),
        "telemetry_off" => run("reg", &["add", "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "/v", "AllowTelemetry", "/t", "REG_DWORD", "/d", "0", "/f"]),
        _ => Err("unknown tweak".to_string()),
    })
    .await
}

#[derive(Serialize)]
pub struct BackgroundApp {
    pub name: String,
    pub mb: u64,
    pub processes: u32,
    /// The app's exe path, so its switch can relaunch it.
    pub exe: String,
}

#[derive(Serialize)]
pub struct BackgroundApps {
    /// How many extra (third-party) apps are running in the background.
    pub count: usize,
    pub total_mb: u64,
    pub apps: Vec<BackgroundApp>,
}

/// Is this process part of Windows itself? Core system processes have no
/// readable exe path or live under the Windows folder; everything else
/// (Steam, Discord, browsers, updaters…) counts as an extra app.
/// Windows' own processes that don't live under \Windows\ (Defender
/// runs from Program Files) or have no real exe (kernel pseudo-processes
/// like Memory Compression and Registry). Never counted as extra apps,
/// and their switches refuse to close them.
fn is_system_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "memory compression"
            | "registry"
            | "msmpeng"
            | "mssense"
            | "nissrv"
            | "securityhealthservice"
            | "system"
            | "system idle process"
            | "secure system"
            | "idle"
            | "nexora-x"
    )
}

fn is_system_process(exe_path: Option<&str>) -> bool {
    match exe_path {
        None => true,
        Some(p) => {
            let lower = p.to_ascii_lowercase().replace('/', "\\");
            lower.contains("\\windows\\") || lower.ends_with("\\nexora-x.exe")
        }
    }
}

/// Extra apps running in the background right now, grouped by app with
/// their memory use, biggest first.
#[tauri::command]
pub async fn background_apps() -> Result<BackgroundApps, String> {
    bg(|| {
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        let mut grouped: HashMap<String, (String, u64, u32, String)> = HashMap::new();
        for process in sys.processes().values() {
            let exe = process.exe().map(|p| p.to_string_lossy().into_owned());
            if is_system_process(exe.as_deref()) {
                continue;
            }
            let raw_name = process.name().to_string_lossy().into_owned();
            let display = raw_name
                .strip_suffix(".exe")
                .or_else(|| raw_name.strip_suffix(".EXE"))
                .unwrap_or(&raw_name)
                .to_string();
            if is_system_name(&display) {
                continue;
            }
            let key = display.to_ascii_lowercase();
            let entry = grouped
                .entry(key)
                .or_insert((display, 0, 0, exe.unwrap_or_default()));
            entry.1 += process.memory();
            entry.2 += 1;
        }
        let mut apps: Vec<BackgroundApp> = grouped
            .into_values()
            .map(|(name, bytes, processes, exe)| BackgroundApp {
                name,
                mb: bytes / 1_048_576,
                processes,
                exe,
            })
            .collect();
        apps.sort_by(|a, b| b.mb.cmp(&a.mb));
        let count = apps.len();
        let total_mb = apps.iter().map(|a| a.mb).sum();
        apps.truncate(30);
        Ok(BackgroundApps { count, total_mb, apps })
    })
    .await
}

/// The per-app switch: off closes every process of the app, on
/// relaunches it from its exe. System processes and NEXORA X itself
/// are refused — closing Defender or the app would help no one.
#[tauri::command]
pub async fn set_background_app(name: String, exe: String, enabled: bool) -> Result<String, String> {
    bg(move || {
        if is_system_name(&name) || is_system_process(Some(&exe)) {
            return Err(format!("{name} is part of Windows and stays running"));
        }
        if enabled {
            if exe.is_empty() || !std::path::Path::new(&exe).is_file() {
                return Err(format!("could not find {name} to relaunch it"));
            }
            let dir = std::path::Path::new(&exe)
                .parent()
                .map(|d| d.to_path_buf())
                .unwrap_or_default();
            std::process::Command::new(&exe)
                .current_dir(dir)
                .spawn()
                .map_err(|e| format!("could not start {name}: {e}"))?;
            Ok(format!("{name} started"))
        } else {
            let mut sys = sysinfo::System::new();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            let target = name.to_ascii_lowercase();
            let mut closed = 0;
            for process in sys.processes().values() {
                let raw = process.name().to_string_lossy().into_owned();
                let display = raw
                    .strip_suffix(".exe")
                    .or_else(|| raw.strip_suffix(".EXE"))
                    .unwrap_or(&raw)
                    .to_ascii_lowercase();
                if display == target && process.kill() {
                    closed += 1;
                }
            }
            if closed == 0 {
                Err(format!("{name} is not running"))
            } else {
                Ok(format!("{name} closed"))
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_processes_are_excluded() {
        assert!(is_system_process(None));
        assert!(is_system_process(Some(r"C:\Windows\System32\svchost.exe")));
        assert!(is_system_process(Some(r"C:\Windows\explorer.exe")));
        assert!(is_system_process(Some(r"C:\Program Files\NEXORA X\NEXORA-X.exe")));
        assert!(!is_system_process(Some(r"C:\Program Files (x86)\Steam\steam.exe")));
        assert!(!is_system_process(Some(r"C:\Users\EC\AppData\Local\Discord\app-1.0\Discord.exe")));
    }

    #[test]
    fn system_names_are_excluded() {
        assert!(is_system_name("Memory Compression"));
        assert!(is_system_name("Registry"));
        assert!(is_system_name("MsMpEng"));
        assert!(!is_system_name("chrome"));
        assert!(!is_system_name("Discord"));
    }
}
