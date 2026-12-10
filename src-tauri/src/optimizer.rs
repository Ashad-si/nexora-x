//! One-click Game Boost tweaks: power plan, Game Mode, DNS flush,
//! telemetry off. Each tweak id is allow-listed — unknown ids are refused.

use crate::util::{bg, run};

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
