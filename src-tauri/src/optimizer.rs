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
        let mut grouped: HashMap<String, (String, u64, u32)> = HashMap::new();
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
            let key = display.to_ascii_lowercase();
            let entry = grouped.entry(key).or_insert((display, 0, 0));
            entry.1 += process.memory();
            entry.2 += 1;
        }
        let mut apps: Vec<BackgroundApp> = grouped
            .into_values()
            .map(|(name, bytes, processes)| BackgroundApp {
                name,
                mb: bytes / 1_048_576,
                processes,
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
}
