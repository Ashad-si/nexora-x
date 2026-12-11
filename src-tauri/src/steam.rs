//! Steam account library — no API key, Playnite-style.
//!
//! The SteamID is detected from loginusers.vdf and the full owned library
//! (installed and uninstalled, with the playtime Steam records) comes from
//! the public games feed, `steamcommunity.com/profiles/<id>/games/?tab=all&xml=1`.
//! That feed only answers when the profile's Game details are Public.
//! If it is not public, there is no key fallback by design (Ashad's call):
//! the app tells the user to make the profile public instead.
//! Installed state comes from the local scan, so a game the user owns but
//! hasn't installed gets an Install button (`steam://install/<appid>`).

use crate::accounts::AccountGame;
use crate::launchers;
use crate::playtime::parse_vdf_text;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;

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

/// "Connected" for Steam means Steam is installed and a user has signed
/// in — connecting the library needs no key, just a public profile.
#[tauri::command]
pub fn steam_account_status(_app: AppHandle) -> SteamAccount {
    match steam_detect_id() {
        Some(mut a) => {
            a.connected = true;
            a
        }
        None => SteamAccount {
            steam_id: String::new(),
            name: String::new(),
            connected: false,
        },
    }
}

const NOT_PUBLIC_MSG: &str = "Steam is not showing this profile's games — in Steam go to Profile → Privacy Settings → Game details → Public, then connect again";

/// Text between `<tag>` and `</tag>` in a chunk, if present.
fn xml_tag(chunk: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = chunk.find(&open)? + open.len();
    let e = chunk[s..].find(&close)? + s;
    Some(decode_xml_entities(chunk[s..e].trim()))
}

/// The games feed escapes names (`&amp;`, `&quot;`, …) — decode the common ones.
fn decode_xml_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
}

struct XmlGame {
    appid: u64,
    name: String,
    hours: f32,
}

/// Parse the `<gamesList>` feed: one `<game>` block per owned game.
fn parse_games_xml(xml: &str) -> Option<Vec<XmlGame>> {
    if !xml.contains("<gamesList>") {
        return None;
    }
    let mut out = Vec::new();
    for chunk in xml.split("<game>").skip(1) {
        let body = chunk.split("</game>").next().unwrap_or("");
        let (Some(appid), Some(name)) = (
            xml_tag(body, "appID").and_then(|s| s.parse().ok()),
            xml_tag(body, "name"),
        ) else {
            continue;
        };
        let hours = xml_tag(body, "hoursOnRecord")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.0);
        out.push(XmlGame { appid, name, hours });
    }
    Some(out)
}

#[tauri::command]
pub async fn steam_account_library(
    _app: AppHandle,
    steam_id: Option<String>,
) -> Result<Vec<AccountGame>, String> {
    // A pasted 17-digit SteamID64 wins; otherwise detect from loginusers.vdf.
    let id = match steam_id.filter(|s| s.len() == 17 && s.bytes().all(|b| b.is_ascii_digit())) {
        Some(s) => s,
        None => steam_detect_id()
            .map(|a| a.steam_id)
            .ok_or("Steam is not installed or no user has signed in")?,
    };
    // No redirects: a private profile answers the games feed with a 302 to
    // the Steam login page, which reqwest would otherwise follow and return
    // as a 200 login page. A 302 here means "not public".
    let client = reqwest::Client::builder()
        .user_agent("NEXORA-X/0.5.0 (https://github.com/Ashad-si/nexora-x)")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("https://steamcommunity.com/profiles/{id}/games/?tab=all&xml=1");
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if resp.status().is_redirection() || !resp.status().is_success() {
        return Err(NOT_PUBLIC_MSG.into());
    }
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let games = parse_games_xml(&text).ok_or(NOT_PUBLIC_MSG)?;
    let installed: HashSet<String> = launchers::scan_launcher("Steam".into())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|g| g.id)
        .collect();
    Ok(games
        .into_iter()
        .map(|g| {
            let id = format!("steam:{}", g.appid);
            let inst = installed.contains(&id);
            let mut ag = AccountGame::owned(id, g.name, "Steam");
            ag.installed = inst;
            ag.hours = g.hours;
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

    #[test]
    fn games_xml_parses_owned_games_with_hours() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><gamesList><steamID64>76561198000000001</steamID64><games><game><appID>730</appID><name>Counter-Strike 2</name><logo>https://example.com/logo.jpg</logo><hoursOnRecord>556.3</hoursOnRecord></game><game><appID>620</appID><name>Portal 2</name><hoursOnRecord>0</hoursOnRecord></game><game><appID>570</appID><name>Dota 2 &amp; Friends</name></game></games></gamesList>"#;
        let games = parse_games_xml(xml).expect("parses");
        assert_eq!(games.len(), 3);
        assert_eq!(games[0].appid, 730);
        assert_eq!(games[0].name, "Counter-Strike 2");
        assert!((games[0].hours - 556.3).abs() < 0.01);
        assert_eq!(games[1].hours, 0.0);
        assert_eq!(games[2].name, "Dota 2 & Friends");
        assert_eq!(games[2].hours, 0.0);
    }

    #[test]
    fn games_xml_rejects_login_page() {
        // A private profile answers with the Steam login page, not a feed.
        assert!(parse_games_xml("<html><head><title>Sign In</title></head></html>").is_none());
    }
}
