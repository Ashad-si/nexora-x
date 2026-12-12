//! Drive scan: list the PC's fixed drives and scan them for games.
//!
//! The scan is the main way games get into the library (v0.6.0): the user
//! picks their drives, the app finds the games on them, and shows them with
//! cover art and play hours. Hours start counting when a game is launched
//! from the app — the session watcher in playtime.rs already does that
//! (`track_game` on Play, 30 s ticks), and Steam hours come from the
//! local VDF via `steam_playtime`.
//!
//! How it finds games: the launcher scanners (Steam / Epic / GOG /
//! Ubisoft / EA) already enumerate each launcher's libraries across all
//! drives, so the scan runs those, plus the no-sign-in owned-library
//! routes (GOG Galaxy DB, Ubisoft protobuf cache) for games that are
//! owned but not installed. Results are returned as `AccountGame`s so the
//! frontend merges them exactly like account libraries. A game whose
//! known .exe lives on a drive the user did not select is left out;
//! games with no known path (e.g. Steam, which the scanner identifies by
//! appid only) are always included. Progress is emitted on the
//! `scan-progress` event so the UI can animate while it runs.

use crate::accounts::AccountGame;
use crate::launchers::LauncherGame;
use serde::Serialize;
use std::collections::HashSet;
use tauri::{AppHandle, Emitter};

#[derive(Clone, Serialize)]
pub struct Drive {
    pub letter: String,
    pub label: String,
    pub total_gb: f64,
    pub free_gb: f64,
}

#[derive(Clone, Serialize)]
struct ScanProgress {
    launcher: String,
    found: usize,
    done: bool,
}

fn emit(app: &AppHandle, launcher: &str, found: usize, done: bool) {
    let _ = app.emit(
        "scan-progress",
        ScanProgress {
            launcher: launcher.to_string(),
            found,
            done,
        },
    );
}

#[cfg(windows)]
fn list_drives_blocking() -> Result<Vec<Drive>, String> {
    let out = crate::util::ps(
        "Get-CimInstance Win32_LogicalDisk -Filter \"DriveType=3\" | Select-Object DeviceID,VolumeName,Size,FreeSpace | ConvertTo-Json -Compress",
    )?;
    Ok(parse_drives(&out))
}

#[cfg(not(windows))]
fn list_drives_blocking() -> Result<Vec<Drive>, String> {
    Ok(Vec::new())
}

/// Fixed local drives (C:, D:, …) with label and size.
#[tauri::command]
pub async fn list_drives() -> Result<Vec<Drive>, String> {
    crate::util::bg(list_drives_blocking).await
}

/// PowerShell returns a bare object for one drive, an array for several.
fn parse_drives(json: &str) -> Vec<Drive> {
    let value: serde_json::Value = match serde_json::from_str(json.trim()) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let items: Vec<&serde_json::Value> = match &value {
        serde_json::Value::Array(a) => a.iter().collect(),
        serde_json::Value::Object(_) => vec![&value],
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|v| {
            let letter = v.get("DeviceID")?.as_str()?.to_string();
            let label = v
                .get("VolumeName")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let gb = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0) as f64 / 1e9;
            Some(Drive {
                letter,
                label,
                total_gb: (gb("Size") * 10.0).round() / 10.0,
                free_gb: (gb("FreeSpace") * 10.0).round() / 10.0,
            })
        })
        .collect()
}

/// "D:\Games\x.exe" -> "D:"; anything else -> None.
fn drive_of(path: &str) -> Option<String> {
    let mut chars = path.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if chars.next() == Some(':') {
        Some(format!("{}:", first.to_ascii_uppercase()))
    } else {
        None
    }
}

fn normalize_drives(drives: &[String]) -> HashSet<String> {
    drives
        .iter()
        .filter_map(|d| {
            let d = d.trim().to_ascii_uppercase();
            let letter = d.chars().next()?;
            if !letter.is_ascii_alphabetic() {
                return None;
            }
            Some(format!("{letter}:"))
        })
        .collect()
}

fn to_account(g: LauncherGame) -> AccountGame {
    AccountGame {
        id: g.id,
        name: g.name,
        launcher: g.launcher,
        exe: g.exe,
        uri: g.uri,
        installed: true,
        hours: 0.0,
        cover: None,
        install_uri: None,
        install_url: None,
    }
}

/// Scan the selected drives for games: the five launcher scanners plus
/// the GOG Galaxy DB and Ubisoft cache routes, merged and deduped.
#[tauri::command]
pub async fn scan_drives(app: AppHandle, drives: Vec<String>) -> Result<Vec<AccountGame>, String> {
    let want = normalize_drives(&drives);
    if want.is_empty() {
        return Err("select at least one drive to scan".into());
    }
    let mut out: Vec<AccountGame> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    // Games whose known .exe sits on an unselected drive are left out.
    let push = |out: &mut Vec<AccountGame>, seen: &mut HashSet<String>, a: AccountGame| {
        if a.exe
            .as_deref()
            .and_then(drive_of)
            .map(|d| !want.contains(&d))
            .unwrap_or(false)
        {
            return;
        }
        if seen.insert(a.id.clone()) {
            out.push(a);
        }
    };
    for name in ["Steam", "Epic", "GOG", "Ubisoft", "EA"] {
        emit(&app, name, 0, false);
        if let Ok(list) = crate::launchers::scan_launcher(name.to_string()).await {
            let n = list.len();
            for g in list {
                push(&mut out, &mut seen, to_account(g));
            }
            emit(&app, name, n, false);
        }
    }
    // Owned-but-uninstalled games need no sign-in for GOG (Galaxy DB) and
    // Ubisoft (local protobuf cache); merge them in too.
    emit(&app, "GOG owned", 0, false);
    if let Ok(list) = crate::gog::gog_db_library().await {
        let n = list.len();
        for a in list {
            push(&mut out, &mut seen, a);
        }
        emit(&app, "GOG owned", n, false);
    }
    emit(&app, "Ubisoft owned", 0, false);
    if let Ok(list) = crate::ubisoft::ubisoft_account_library(app.clone()).await {
        let n = list.len();
        for a in list {
            push(&mut out, &mut seen, a);
        }
        emit(&app, "Ubisoft owned", n, false);
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let total = out.len();
    emit(&app, "Done", total, true);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_drives_handles_one_and_many() {
        let many = r#"[{"DeviceID":"C:","VolumeName":"Windows","Size":500000000000,"FreeSpace":120000000000},{"DeviceID":"D:","VolumeName":"Games","Size":1000000000000,"FreeSpace":400000000000}]"#;
        let d = parse_drives(many);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].letter, "C:");
        assert_eq!(d[0].label, "Windows");
        assert!((d[0].total_gb - 500.0).abs() < 0.01);
        assert!((d[1].free_gb - 400.0).abs() < 0.01);
        let one = r#"{"DeviceID":"C:","VolumeName":null,"Size":250000000000,"FreeSpace":50000000000}"#;
        let d = parse_drives(one);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].label, "");
        assert!(parse_drives("not json").is_empty());
    }

    #[test]
    fn drive_of_extracts_letter() {
        assert_eq!(drive_of("D:\\Games\\x.exe").as_deref(), Some("D:"));
        assert_eq!(drive_of("c:\\a\\b.exe").as_deref(), Some("C:"));
        assert_eq!(drive_of("/usr/bin/game"), None);
        assert_eq!(drive_of("relative\\x.exe"), None);
    }

    #[test]
    fn normalize_drives_uppercases_and_dedupes() {
        let want = normalize_drives(&["c:".into(), "D".into(), "C:".into(), "x".into()]);
        assert!(want.contains("C:"));
        assert!(want.contains("D:"));
        assert!(want.contains("X:"));
        assert_eq!(want.len(), 3);
        assert!(normalize_drives(&["".into(), "1".into()]).is_empty());
    }
}
