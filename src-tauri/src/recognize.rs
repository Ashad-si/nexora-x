//! Add a game by picking its folder: find the game's exe, recognise the
//! game, and return its name + exe + cover art for the Library. The game
//! is always played straight from its exe — recognition is only about
//! the name and the cover image, never about launching through a store.
//!
//! Recognition order:
//! 1. Steam manifest — if the folder is a Steam library install dir
//!    (`.../steamapps/common/<dir>`), the `appmanifest_*.acf` in the parent
//!    `steamapps` folder names the exact appid. This is precise.
//! 2. Steam store search — public, no key. The folder name (then the exe
//!    stem) is searched; the first result is accepted only when its name
//!    closely matches, so a wrong cover is never shown.
//! 3. Unmatched — the cleaned-up folder name, the exe, no cover art
//!    (the Library falls back to its gradient tile).

use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

#[derive(Serialize)]
pub struct RecognizedGame {
    pub name: String,
    pub exe: String,
    /// `steam:<appid>` when recognised — drives cover art only.
    pub id: Option<String>,
    pub cover: Option<String>,
}

/// Folder picker for the Add-game browse flow. Returns null on cancel.
#[tauri::command]
pub async fn pick_game_folder(app: AppHandle) -> Result<Option<String>, String> {
    let picked = crate::util::bg(move || {
        Ok(app
            .dialog()
            .file()
            .set_title("Choose the game's folder")
            .blocking_pick_folder()
            .and_then(|p| p.as_path().map(|p| p.to_path_buf())))
    })
    .await?;
    Ok(picked.map(|p| p.to_string_lossy().into_owned()))
}

/// Recognise the game in `folder` and return what the Library needs.
#[tauri::command]
pub async fn recognize_game(folder: String) -> Result<RecognizedGame, String> {
    let dir = PathBuf::from(&folder);
    if !dir.is_dir() {
        return Err("That folder does not exist".into());
    }
    let exes = list_exes(&dir);
    let exe = pick_main_exe(&dir, &exes).ok_or("No game executable found in that folder")?;
    let exe_str = exe.to_string_lossy().into_owned();

    // 1. Steam manifest — exact.
    if let Some((appid, name)) = steam_manifest_match(&dir) {
        return Ok(RecognizedGame {
            name,
            exe: exe_str,
            id: Some(format!("steam:{appid}")),
            cover: Some(steam_cover(&appid)),
        });
    }

    // 2. Steam store search by folder name, then by exe stem.
    let title = clean_title(&dir);
    for term in [title.clone(), exe_stem_clean(&exe)] {
        if term.is_empty() {
            continue;
        }
        if let Some((appid, found_name)) = steam_store_search(&term).await {
            if names_match(&term, &found_name) {
                return Ok(RecognizedGame {
                    name: found_name,
                    exe: exe_str,
                    id: Some(format!("steam:{appid}")),
                    cover: Some(steam_cover(&appid)),
                });
            }
        }
    }

    // 3. Unmatched — folder name + exe, no cover.
    Ok(RecognizedGame {
        name: title,
        exe: exe_str,
        id: None,
        cover: None,
    })
}

/// Steam portrait cover, same CDN URL as `covers::steam_cover`.
fn steam_cover(appid: &str) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/library_600x900_2x.jpg")
}

/// `.exe` files inside `dir` and its subfolders (depth 3) with
/// (path, size), skipping uninstallers, setups and redist installers.
/// Many games keep the real exe nested — Unreal titles use
/// `Binaries/Win64/<Game>.exe` (Days Gone), others `bin/x64/…` — so a
/// top-level-only scan misses them entirely.
fn list_exes(dir: &Path) -> Vec<(PathBuf, u64)> {
    const SKIP: &[&str] = &[
        "uninstall", "unins", "setup", "redist", "vcredist", "dxsetup", "crashhandler",
        "crashpad", "eacsetup", "easyanticheat", "battleye", "be_service",
    ];
    fn walk(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if depth < 3 {
                    walk(&p, depth + 1, out);
                }
                continue;
            }
            if !p
                .extension()
                .map(|x| x.eq_ignore_ascii_case("exe"))
                .unwrap_or(false)
            {
                continue;
            }
            let stem = p
                .file_stem()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_lowercase();
            if SKIP.iter().any(|s| stem.contains(s)) {
                continue;
            }
            out.push((p, entry.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out
}

/// Pick the game's main exe: name matching the folder first, then the
/// classic `Binaries/Win64` location, otherwise the largest exe.
fn pick_main_exe(dir: &Path, exes: &[(PathBuf, u64)]) -> Option<PathBuf> {
    if exes.is_empty() {
        return None;
    }
    if let Some(folder) = dir.file_name().and_then(|x| x.to_str()) {
        let want = norm(folder);
        let mut matches: Vec<&(PathBuf, u64)> = exes
            .iter()
            .filter(|(p, _)| {
                p.file_stem()
                    .and_then(|x| x.to_str())
                    .map(|s| norm(s) == want)
                    .unwrap_or(false)
            })
            .collect();
        // Shallowest match wins (a top-level exe beats a nested copy).
        matches.sort_by_key(|(p, _)| p.components().count());
        if let Some((p, _)) = matches.first() {
            return Some((*p).clone());
        }
    }
    let win64: Vec<&(PathBuf, u64)> = exes
        .iter()
        .filter(|(p, _)| {
            let lower = p.to_string_lossy().to_lowercase().replace('\\', "/");
            lower.contains("binaries/win64/") || lower.contains("bin/win64/")
        })
        .collect();
    if let Some((p, _)) = win64.iter().max_by_key(|(_, size)| *size) {
        return Some((*p).clone());
    }
    exes.iter().max_by_key(|(_, size)| *size).map(|(p, _)| p.clone())
}

/// If `folder` is `.../steamapps/common/<dir>`, read the appmanifest in
/// `steamapps` whose `installdir` matches and return (appid, name).
fn steam_manifest_match(folder: &Path) -> Option<(String, String)> {
    let common = folder.parent()?;
    if common.file_name().and_then(|x| x.to_str()) != Some("common") {
        return None;
    }
    let steamapps = common.parent()?;
    if steamapps.file_name().and_then(|x| x.to_str()) != Some("steamapps") {
        return None;
    }
    let dir_name = folder.file_name().and_then(|x| x.to_str())?;
    let rd = std::fs::read_dir(steamapps).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        let name = p.file_name().and_then(|x| x.to_str())?;
        if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
            continue;
        }
        let text = std::fs::read_to_string(&p).ok()?;
        if let Some((appid, app_name, installdir)) = parse_manifest(&text) {
            if installdir == dir_name {
                return Some((appid, app_name));
            }
        }
    }
    None
}

/// Parse an appmanifest `.acf`: `"key" "value"` lines; grab appid / name /
/// installdir. Returns None when any of the three is missing.
fn parse_manifest(text: &str) -> Option<(String, String, String)> {
    let mut appid = None;
    let mut name = None;
    let mut installdir = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split('"').collect();
        if parts.len() >= 4 {
            match parts[1] {
                "appid" => appid = Some(parts[3].to_string()),
                "name" => name = Some(parts[3].to_string()),
                "installdir" => installdir = Some(parts[3].to_string()),
                _ => {}
            }
        }
    }
    Some((appid?, name?, installdir?))
}

/// Search the public Steam store for `term`; return (appid, name) of the
/// first result.
async fn steam_store_search(term: &str) -> Option<(String, String)> {
    let client = crate::util::http_client().ok()?;
    let v: serde_json::Value = client
        .get("https://store.steampowered.com/api/storesearch/")
        .query(&[("term", term), ("l", "en"), ("cc", "US")])
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    parse_store_search(&v)
}

/// First item of a storesearch response as (appid, name).
fn parse_store_search(v: &serde_json::Value) -> Option<(String, String)> {
    let item = v.get("items")?.as_array()?.first()?;
    let appid = item.get("id")?.as_u64()?;
    let name = item.get("name")?.as_str()?;
    Some((appid.to_string(), name.to_string()))
}

/// Lowercase alphanumerics only — for loose name comparison.
fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// True when the two names are the same game: equal after normalisation,
/// or every word of the query appears in the found name with at most one
/// extra word (so "Grand Theft Auto" matches "Grand Theft Auto V", but
/// "Doom" does not match "Doom Eternal 2").
fn names_match(query: &str, found: &str) -> bool {
    let tokens = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect()
    };
    let qt = tokens(query);
    let ft = tokens(found);
    if qt.is_empty() || ft.is_empty() {
        return false;
    }
    qt == ft || (qt.iter().all(|t| ft.contains(t)) && ft.len() <= qt.len() + 1)
}

/// The folder name, tidied into a display title ("Grand_Theft_Auto-V" ->
/// "Grand Theft Auto V").
fn clean_title(dir: &Path) -> String {
    let raw = dir.file_name().and_then(|x| x.to_str()).unwrap_or("");
    raw.replace(['_', '-', '.'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The exe's file stem, tidied the same way ("GTA5" -> "GTA5").
fn exe_stem_clean(exe: &Path) -> String {
    let raw = exe.file_stem().and_then(|x| x.to_str()).unwrap_or("");
    raw.replace(['_', '-', '.'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("nexora-recognize-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_exe(dir: &Path, name: &str, size: usize) {
        let mut f = std::fs::File::create(dir.join(name)).unwrap();
        f.write_all(&vec![0u8; size]).unwrap();
    }

    #[test]
    fn pick_main_exe_prefers_folder_name_match() {
        let d = tmpdir("name-match");
        let game = d.join("My Game");
        std::fs::create_dir_all(&game).unwrap();
        write_exe(&game, "helper.exe", 9000);
        write_exe(&game, "My Game.exe", 100);
        let exes = list_exes(&game);
        assert_eq!(exes.len(), 2);
        assert_eq!(
            pick_main_exe(&game, &exes).unwrap(),
            game.join("My Game.exe")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pick_main_exe_skips_uninstallers_and_picks_largest() {
        let d = tmpdir("skip");
        write_exe(&d, "uninstall.exe", 99999);
        write_exe(&d, "setup.exe", 88888);
        write_exe(&d, "small.exe", 10);
        write_exe(&d, "big.exe", 5000);
        let exes = list_exes(&d);
        assert!(exes.iter().all(|(p, _)| !p
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .contains("uninstall")));
        assert_eq!(pick_main_exe(&d, &exes).unwrap(), d.join("big.exe"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pick_main_exe_none_when_only_skipped() {
        let d = tmpdir("only-skipped");
        write_exe(&d, "uninstall.exe", 100);
        let exes = list_exes(&d);
        assert!(exes.is_empty());
        assert!(pick_main_exe(&d, &exes).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parse_manifest_reads_appid_name_installdir() {
        let text = "\"AppState\"\n{\n\t\"appid\"\t\t\"570\"\n\t\"name\"\t\t\"Dota 2\"\n\t\"installdir\"\t\t\"dota 2 beta\"\n}\n";
        assert_eq!(
            parse_manifest(text).unwrap(),
            (
                "570".to_string(),
                "Dota 2".to_string(),
                "dota 2 beta".to_string()
            )
        );
        assert!(parse_manifest("\"AppState\"\n{\n\t\"appid\"\t\t\"570\"\n}\n").is_none());
    }

    #[test]
    fn steam_manifest_match_finds_game_in_fake_library() {
        let d = tmpdir("manifest");
        let common = d.join("steamapps").join("common");
        let game = common.join("dota 2 beta");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(
            d.join("steamapps").join("appmanifest_570.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"570\"\n\t\"name\"\t\t\"Dota 2\"\n\t\"installdir\"\t\t\"dota 2 beta\"\n}\n",
        )
        .unwrap();
        std::fs::write(
            d.join("steamapps").join("appmanifest_730.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n\t\"installdir\"\t\t\"Counter-Strike Global Offensive\"\n}\n",
        )
        .unwrap();
        assert_eq!(
            steam_manifest_match(&game).unwrap(),
            ("570".to_string(), "Dota 2".to_string())
        );
        assert!(steam_manifest_match(&d).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names_match_accepts_equal_and_contains() {
        assert!(names_match("Grand Theft Auto V", "Grand Theft Auto V"));
        assert!(names_match("Grand Theft Auto", "Grand Theft Auto V"));
        assert!(names_match("DEVOUR", "Devour"));
        assert!(!names_match("GTA5", "Grand Theft Auto V"));
        assert!(!names_match("Doom", "Doom Eternal 2"));
        assert!(!names_match("", "Doom"));
    }

    #[test]
    fn clean_title_tidies_separators() {
        assert_eq!(
            clean_title(Path::new("C:/Games/Grand_Theft_Auto-V")),
            "Grand Theft Auto V"
        );
        assert_eq!(clean_title(Path::new("D:/Games/DEVOUR")), "DEVOUR");
    }

    #[test]
    fn nested_unreal_exe_is_found() {
        // Days Gone layout: exe buried in Binaries/Win64.
        let dir = tmpdir("daysgone").join("Days Gone");
        let win64 = dir.join("Binaries").join("Win64");
        std::fs::create_dir_all(&win64).unwrap();
        std::fs::write(win64.join("DaysGone.exe"), vec![0u8; 4096]).unwrap();
        std::fs::write(dir.join("Uninstall.exe"), vec![0u8; 128]).unwrap();
        let exes = list_exes(&dir);
        let picked = pick_main_exe(&dir, &exes).unwrap();
        assert!(picked.ends_with("DaysGone.exe"), "{picked:?}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn parse_store_search_reads_first_item() {
        let v: serde_json::Value = serde_json::json!({
            "total": 2,
            "items": [
                {"id": 570, "name": "Dota 2", "tiny_image": "https://example/x.jpg"},
                {"id": 730, "name": "Counter-Strike 2", "tiny_image": "https://example/y.jpg"}
            ]
        });
        assert_eq!(
            parse_store_search(&v).unwrap(),
            ("570".to_string(), "Dota 2".to_string())
        );
        let empty: serde_json::Value = serde_json::json!({"total": 0, "items": []});
        assert!(parse_store_search(&empty).is_none());
    }
}
