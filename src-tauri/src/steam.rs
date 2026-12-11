//! Steam account library via the Steam Web API.
//!
//! The user pastes a free API key (steamcommunity.com/dev/apikey) once;
//! the SteamID is detected from loginusers.vdf. `GetOwnedGames` returns
//! the full owned library — installed and uninstalled — with the playtime
//! Steam itself records. Installed state comes from the local scan, so a
//! game the user owns but hasn't installed gets an Install button
//! (`steam://install/<appid>`) instead of Play.

use crate::accounts::{self, AccountGame};
use crate::launchers;
use crate::playtime::parse_vdf_text;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;

const KEY_FILE: &str = "steam_api_key.txt";

fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for env in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
        if let Ok(p) = std::env::var(env) {
            roots.push(PathBuf::from(p).join("Steam"));
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
    roots.push(PathBuf::from(r"C:\Program Files\Steam"));
    roots
}

#[derive(Clone, Serialize)]
pub struct SteamAccount {
    pub steam_id: String,
    pub name: String,
    pub connected: bool,
}

/// The most recently signed-in Steam user, from loginusers.vdf.
#[tauri::command]
pub fn steam_detect_id() -> Option<SteamAccount> {
    let mut best: Option<(i64, String, String)> = None;
    for root in steam_roots() {
        let Ok(text) = fs::read_to_string(root.join("config").join("loginusers.vdf")) else {
            continue;
        };
        let Some(vdf) = parse_vdf_text(&text) else {
            continue;
        };
        let Some(users) = vdf.get("users").and_then(|u| u.as_obj()) else {
            continue;
        };
        for (id, user) in users {
            let name = user
                .get("PersonaName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let ts: i64 = user
                .get("Timestamp")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if best.as_ref().map(|(t, _, _)| ts > *t).unwrap_or(true) {
                best = Some((ts, id.clone(), name));
            }
        }
    }
    best.map(|(_, steam_id, name)| SteamAccount {
        steam_id,
        name,
        connected: false,
    })
}

#[tauri::command]
pub fn steam_set_api_key(app: AppHandle, key: String) -> Result<(), String> {
    let k = key.trim();
    if k.len() != 32 || !k.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("a Steam Web API key is 32 hex characters".into());
    }
    fs::write(accounts::app_data_file(&app, KEY_FILE), k).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn steam_disconnect(app: AppHandle) {
    accounts::delete_file(&app, KEY_FILE);
}

#[tauri::command]
pub fn steam_account_status(app: AppHandle) -> SteamAccount {
    let has_key = fs::read_to_string(accounts::app_data_file(&app, KEY_FILE))
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    match steam_detect_id() {
        Some(mut a) => {
            a.connected = has_key;
            a
        }
        None => SteamAccount {
            steam_id: String::new(),
            name: String::new(),
            connected: false,
        },
    }
}

#[derive(Deserialize)]
struct OwnedGamesResp {
    response: OwnedGames,
}

#[derive(Deserialize)]
struct OwnedGames {
    #[serde(default)]
    games: Vec<OwnedGame>,
}

#[derive(Deserialize)]
struct OwnedGame {
    appid: u64,
    name: String,
    #[serde(default)]
    playtime_forever: u64,
}

#[tauri::command]
pub async fn steam_account_library(
    app: AppHandle,
    steam_id: Option<String>,
) -> Result<Vec<AccountGame>, String> {
    let key = fs::read_to_string(accounts::app_data_file(&app, KEY_FILE))
        .map(|s| s.trim().to_string())
        .map_err(|_| "no Steam API key saved — add one in the Accounts card".to_string())?;
    if key.is_empty() {
        return Err("no Steam API key saved — add one in the Accounts card".into());
    }
    // A pasted 17-digit SteamID64 wins; otherwise detect from loginusers.vdf.
    let id = match steam_id.filter(|s| s.len() == 17 && s.bytes().all(|b| b.is_ascii_digit())) {
        Some(s) => s,
        None => steam_detect_id()
            .map(|a| a.steam_id)
            .ok_or("Steam is not installed or no user has signed in")?,
    };
    let client = accounts::http_client()?;
    let url = format!(
        "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key={key}&steamid={id}&include_appinfo=1&include_played_free_games=1&format=json"
    );
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "Steam API returned {} — check the API key",
            resp.status()
        ));
    }
    let body: OwnedGamesResp = resp.json().await.map_err(|e| e.to_string())?;
    let installed: HashSet<String> = launchers::scan_launcher("Steam".into())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|g| g.id)
        .collect();
    Ok(body
        .response
        .games
        .into_iter()
        .map(|g| {
            let id = format!("steam:{}", g.appid);
            let inst = installed.contains(&id);
            let mut ag = AccountGame::owned(id, g.name, "Steam");
            ag.installed = inst;
            ag.hours = g.playtime_forever as f32 / 60.0;
            if inst {
                ag.uri = Some(format!("steam://rungameid/{}", g.appid));
            } else {
                ag.install_uri = Some(format!("steam://install/{}", g.appid));
            }
            ag
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loginusers_picks_latest_user() {
        let vdf = r#""users"
{
    "76561198000000001"
    {
        "AccountName" "old"
        "PersonaName" "OldOne"
        "Timestamp" "1700000000"
    }
    "76561198000000002"
    {
        "AccountName" "new"
        "PersonaName" "NewOne"
        "Timestamp" "1790000000"
    }
}"#;
        // Parse the same way steam_detect_id does, from a temp file.
        let dir = std::env::temp_dir().join("nexora-test-steam");
        let _ = fs::create_dir_all(dir.join("config"));
        fs::write(dir.join("config").join("loginusers.vdf"), vdf).unwrap();
        let text = fs::read_to_string(dir.join("config").join("loginusers.vdf")).unwrap();
        let parsed = parse_vdf_text(&text).unwrap();
        let users = parsed.get("users").and_then(|u| u.as_obj()).unwrap();
        let mut best: Option<(i64, String, String)> = None;
        for (id, user) in users {
            let name = user.get("PersonaName").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let ts: i64 = user.get("Timestamp").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()).unwrap_or(0);
            if best.as_ref().map(|(t, _, _)| ts > *t).unwrap_or(true) {
                best = Some((ts, id.clone(), name));
            }
        }
        let (_, id, name) = best.unwrap();
        assert_eq!(id, "76561198000000002");
        assert_eq!(name, "NewOne");
        let _ = fs::remove_dir_all(dir);
    }
}
