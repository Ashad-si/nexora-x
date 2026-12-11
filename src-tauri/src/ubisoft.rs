//! Ubisoft Connect owned library — no login, no password, no web API
//! (Playnite-style).
//!
//! Ubisoft Connect keeps a local cache of the user's full owned library
//! (including uninstalled games) at
//! `%LOCALAPPDATA%\Ubisoft Game Launcher\cache\configuration\configurations`.
//! It is a protobuf blob:
//! `UplayCacheGameCollection { [1] repeated UplayCacheGame }` with
//! `UplayCacheGame { [1] uint UplayId, [2] uint InstallId, [3] string GameInfo }`.
//! Each `GameInfo` is a YAML `ProductInformation` document with the name,
//! cover art, visibility flags and start info. The protobuf envelope is
//! decoded by hand (tiny fixed schema, no new dependency); the YAML is
//! parsed with yaml-rust2.
//!
//! Installed state comes from the registry
//! (`HKLM\SOFTWARE\ubisoft\Launcher\Installs\<id>\InstallDir`).
//! The file only exists after Ubisoft Connect has run at least once —
//! if it is missing, the user is told to open Ubisoft Connect first.

use crate::accounts::AccountGame;
use crate::launchers;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;
use yaml_rust2::YamlLoader;

const CACHE_REL: &str = "Ubisoft Game Launcher/cache/configuration/configurations";
const ASSET_BASE: &str = "https://ubistatic3-a.akamaihd.net/orbit/uplay_launcher_3_0/assets/";

fn cache_path() -> Option<PathBuf> {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.is_empty() {
            return Some(PathBuf::from(local).join(CACHE_REL));
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        return Some(
            PathBuf::from(home)
                .join("AppData")
                .join("Local")
                .join(CACHE_REL),
        );
    }
    None
}

// ---------------------------------------------------------------------------
// minimal protobuf reader (varint + length-delimited, fixed 3-field schema)
// ---------------------------------------------------------------------------

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut out: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *data.get(*pos)?;
        *pos += 1;
        out |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(out);
        }
        shift += 7;
        if shift >= 70 {
            return None;
        }
    }
}

fn skip_field(data: &[u8], pos: &mut usize, wire: u64) -> Option<()> {
    match wire {
        0 => {
            read_varint(data, pos)?;
        }
        1 => *pos += 8,
        2 => {
            let n = read_varint(data, pos)? as usize;
            *pos += n;
        }
        5 => *pos += 4,
        _ => return None,
    }
    if *pos > data.len() {
        None
    } else {
        Some(())
    }
}

struct UbiCacheGame {
    uplay_id: u32,
    game_info: String,
}

/// Parse the top-level collection: repeated field 1, each a nested message.
fn parse_cache(data: &[u8]) -> Vec<UbiCacheGame> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(tag) = read_varint(data, &mut pos) else {
            break;
        };
        let (field, wire) = (tag >> 3, tag & 7);
        if field == 1 && wire == 2 {
            let Some(n) = read_varint(data, &mut pos).map(|v| v as usize) else {
                break;
            };
            let end = (pos + n).min(data.len());
            let msg = &data[pos..end];
            pos = end;
            let mut g = UbiCacheGame {
                uplay_id: 0,
                game_info: String::new(),
            };
            let mut mp = 0usize;
            while mp < msg.len() {
                let Some(mtag) = read_varint(msg, &mut mp) else {
                    break;
                };
                let (mf, mw) = (mtag >> 3, mtag & 7);
                match (mf, mw) {
                    (1, 0) => g.uplay_id = read_varint(msg, &mut mp).unwrap_or(0) as u32,
                    (3, 2) => {
                        let Some(n) = read_varint(msg, &mut mp).map(|v| v as usize) else {
                            break;
                        };
                        let e = (mp + n).min(msg.len());
                        g.game_info = String::from_utf8_lossy(&msg[mp..e]).into_owned();
                        mp = e;
                    }
                    _ => {
                        if skip_field(msg, &mut mp, mw).is_none() {
                            break;
                        }
                    }
                }
            }
            if g.uplay_id != 0 && !g.game_info.is_empty() {
                out.push(g);
            }
        } else if skip_field(data, &mut pos, wire).is_none() {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// GameInfo YAML
// ---------------------------------------------------------------------------

fn yaml_str<'a>(h: &'a yaml_rust2::Yaml, key: &str) -> Option<&'a str> {
    h[key].as_str()
}

fn yaml_bool(h: &yaml_rust2::Yaml, key: &str) -> Option<bool> {
    h[key].as_bool()
}

/// Names/images in `root` may be keys into `localizations.default`.
fn localize<'a>(
    raw: Option<&'a str>,
    loc: Option<&'a yaml_rust2::Yaml>,
) -> Option<String> {
    let raw = raw?;
    if let Some(l) = loc {
        if let Some(v) = l[raw].as_str() {
            return Some(v.to_string());
        }
    }
    Some(raw.to_string())
}

struct UbiGame {
    name: String,
    cover: Option<String>,
}

/// Extract name + cover from one GameInfo document. Returns None for
/// entries Playnite skips: third-party platform games, ULC entries,
/// invisible entries, DLC (handled by the caller via addons), and
/// entries with no start info.
fn parse_game_info(yaml: &str) -> Option<(UbiGame, Vec<u32>)> {
    let docs = YamlLoader::load_from_str(yaml).ok()?;
    let doc = docs.into_iter().next()?;
    let root = &doc["root"];
    if root.is_badvalue() {
        return None;
    }
    // Third-party platform games (e.g. Steam-delivered) are not Ubisoft's.
    if !root["third_party_platform"].is_badvalue()
        && !matches!(root["third_party_platform"], yaml_rust2::Yaml::Null)
    {
        return None;
    }
    if yaml_bool(root, "is_ulc") == Some(true) {
        return None;
    }
    if yaml_bool(root, "is_visible") == Some(false) {
        return None;
    }
    if root["start_game"].is_badvalue() {
        return None;
    }
    let loc = &doc["localizations"]["default"];
    let loc = if loc.is_badvalue() { None } else { Some(loc) };
    let name = localize(yaml_str(root, "name"), loc)?;
    if name.is_empty() {
        return None;
    }
    let mut cover: Option<String> = None;
    for key in ["thumb_image", "background_image", "logo_image"] {
        if let Some(img) = localize(yaml_str(root, key), loc) {
            if !img.is_empty() {
                cover = Some(format!("{ASSET_BASE}{img}"));
                break;
            }
        }
    }
    let mut dlc: Vec<u32> = vec![];
    if let Some(addons) = root["addons"].as_vec() {
        for a in addons {
            if let Some(id) = a["id"].as_i64() {
                dlc.push(id as u32);
            }
        }
    }
    Some((UbiGame { name, cover }, dlc))
}

// ---------------------------------------------------------------------------
// installed games (registry)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn installed_ids() -> HashMap<u32, String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    use winreg::RegKey;
    let mut out = HashMap::new();
    for flag in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
        let Ok(base) = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(r"SOFTWARE\ubisoft\Launcher\Installs", KEY_READ | flag)
        else {
            continue;
        };
        for name in base.enum_keys().flatten() {
            let Ok(id) = name.parse::<u32>() else {
                continue;
            };
            if let Ok(k) = base.open_subkey(&name) {
                if let Ok(dir) = k.get_value::<String, _>("InstallDir") {
                    out.entry(id).or_insert(dir);
                }
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn installed_ids() -> HashMap<u32, String> {
    HashMap::new()
}

#[tauri::command]
pub async fn ubisoft_account_library(_app: AppHandle) -> Result<Vec<AccountGame>, String> {
    let path = cache_path().ok_or(
        "Ubisoft Connect library cache not found — open Ubisoft Connect once, then connect again",
    )?;
    let data = fs::read(&path).map_err(|_| {
        "Ubisoft Connect hasn't created its library cache yet — open Ubisoft Connect once, then connect again"
            .to_string()
    })?;
    let games = parse_cache(&data);
    if games.is_empty() {
        return Err(
            "Ubisoft Connect library cache is empty — open Ubisoft Connect once, then connect again"
                .into(),
        );
    }
    let installed = installed_ids();
    let mut parsed: Vec<(u32, UbiGame)> = vec![];
    let mut dlc_ids: HashSet<u32> = HashSet::new();
    for g in games {
        if let Some((game, dlc)) = parse_game_info(&g.game_info) {
            for d in dlc {
                dlc_ids.insert(d);
            }
            parsed.push((g.uplay_id, game));
        }
    }
    // Installed-only fallback: the local scan knows games the cache missed.
    let scanned = launchers::scan_launcher("Ubisoft".into())
        .await
        .unwrap_or_default();
    let mut out: Vec<AccountGame> = vec![];
    for (id, game) in parsed {
        if dlc_ids.contains(&id) {
            continue;
        }
        let sid = format!("ubisoft:{id}");
        let mut ag = AccountGame::owned(sid.clone(), game.name, "Ubisoft");
        ag.cover = game.cover;
        if installed.contains_key(&id) {
            ag.installed = true;
            ag.uri = Some(format!("uplay://launch/{id}"));
        }
        out.push(ag);
    }
    // Merge installed games the cache did not list.
    for s in scanned {
        if !out.iter().any(|g| g.id == s.id) {
            let mut ag = AccountGame::owned(s.id.clone(), s.name, "Ubisoft");
            ag.installed = true;
            ag.uri = s.uri;
            ag.exe = s.exe;
            out.push(ag);
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u64) -> Vec<u8> {
        let mut out = vec![];
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
        out
    }

    fn field_bytes(field: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = varint((field << 3) | 2);
        out.extend(varint(payload.len() as u64));
        out.extend_from_slice(payload);
        out
    }

    fn cache_game_bytes(uplay_id: u32, info: &str) -> Vec<u8> {
        let mut msg = varint((1 << 3) | 0);
        msg.extend(varint(uplay_id as u64));
        msg.extend(field_bytes(3, info.as_bytes()));
        field_bytes(1, &msg)
    }

    #[test]
    fn protobuf_cache_parses_games() {
        let mut data = vec![];
        data.extend(cache_game_bytes(1771, "root:\n  name: Test Game\n"));
        data.extend(cache_game_bytes(42, "root:\n  name: Second\n"));
        let games = parse_cache(&data);
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].uplay_id, 1771);
        assert_eq!(games[0].game_info, "root:\n  name: Test Game\n");
        assert_eq!(games[1].uplay_id, 42);
    }

    #[test]
    fn game_info_parses_name_and_cover() {
        let yaml = r#"root:
  name: Assassin's Creed
  thumb_image: ac_thumb.jpg
  background_image: ac_bg.jpg
  is_visible: true
  start_game:
    online: true
localizations:
  default:
    Assassin's Creed: "Assassin's Creed"
"#;
        let (game, dlc) = parse_game_info(yaml).expect("parses");
        assert_eq!(game.name, "Assassin's Creed");
        assert_eq!(
            game.cover.as_deref(),
            Some("https://ubistatic3-a.akamaihd.net/orbit/uplay_launcher_3_0/assets/ac_thumb.jpg")
        );
        assert!(dlc.is_empty());
    }

    #[test]
    fn game_info_skips_third_party_and_ulc() {
        let third_party = "root:\n  name: Steam Game\n  third_party_platform:\n    name: Steam\n  start_game:\n    online: true\n";
        assert!(parse_game_info(third_party).is_none());
        let ulc = "root:\n  name: ULC\n  is_ulc: true\n  start_game:\n    online: true\n";
        assert!(parse_game_info(ulc).is_none());
        let hidden = "root:\n  name: Hidden\n  is_visible: false\n  start_game:\n    online: true\n";
        assert!(parse_game_info(hidden).is_none());
    }
}
