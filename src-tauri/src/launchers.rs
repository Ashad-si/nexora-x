//! Game launchers: detect installs, list each launcher's installed games,
//! and launch them. Steam was already done; this adds Epic, GOG, Ubisoft
//! and EA. Real play-time/progress needs per-launcher data or own process
//! tracking — hours/progress stay with the manual library (localStorage)
//! for now; the games found here are merged into it with 0 h / 0%.
//!
//! Sources (all read-only, local data only):
//! - Epic:  C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests\*.item (JSON)
//! - GOG:   galaxy-2.0.db (copied to temp first, read-only) + goggame-*.info
//!          + HKLM\SOFTWARE\WOW6432Node\GOG.com\Games\<id> registry keys
//! - Ubi:   HKLM\SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs\<id>
//! - EA:    HKLM\SOFTWARE\EA Games\<title> (+ WOW6432Node / Origin Games)
//!          + <InstallDir>\__Installer\installerdata.xml

use crate::util::{bg, run};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// registry (Windows only; empty stubs elsewhere so the crate still checks)
// ---------------------------------------------------------------------------
#[cfg(windows)]
mod reg {
    use winreg::enums::*;
    use winreg::RegKey;

    const VIEWS: [u32; 2] = [KEY_READ | KEY_WOW64_64KEY, KEY_READ | KEY_WOW64_32KEY];

    pub fn get_string(path: &str, name: &str) -> Option<String> {
        for flags in VIEWS {
            if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, flags) {
                if let Ok(v) = key.get_value::<String, _>(name) {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn subkeys(path: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for flags in VIEWS {
            if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, flags) {
                for name in key.enum_keys().flatten() {
                    if !out.contains(&name) {
                        out.push(name);
                    }
                }
            }
        }
        out
    }

}

#[cfg(not(windows))]
mod reg {
    pub fn get_string(_path: &str, _name: &str) -> Option<String> {
        None
    }
    pub fn subkeys(_path: &str) -> Vec<String> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// shared types
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherGame {
    /// e.g. "steam:620", "epic:ns:item:app", "gog:1444826419",
    /// "ubisoft:1771", "ea:Need for Speed".
    pub id: String,
    pub name: String,
    pub launcher: String,
    /// Absolute path to the game's executable, when known.
    pub exe: Option<String>,
    /// Launcher URI to start the game, when known.
    pub uri: Option<String>,
}

fn game(id: String, name: String, launcher: &str, exe: Option<String>, uri: Option<String>) -> LauncherGame {
    LauncherGame { id, name, launcher: launcher.to_string(), exe, uri }
}

/// A value is safe for a launch URI only if it is plain alphanumeric
/// (plus `-`/`_` for Epic AppNames). Anything else means "no URI".
fn uri_safe(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Basename of a path, with `/` normalised to `\` first (Ubisoft stores
/// forward slashes, sometimes wrapped in `{...}` braces).
fn base_name(p: &str) -> String {
    let p = p.trim().trim_start_matches('{').trim_end_matches('}');
    let p = p.replace('/', "\\");
    Path::new(&p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

/// Find the main .exe of a game folder: largest top-level .exe that is not
/// an uninstaller/setup/redist helper; one level deep as a fallback.
fn find_game_exe(dir: &Path) -> Option<PathBuf> {
    let skip = ["uninstall", "setup", "redist", "dxsetup", "vcredist", "eac", "easyanticheat"];
    let mut best: Option<(u64, PathBuf)> = None;
    let consider = |p: &Path, best: &mut Option<(u64, PathBuf)>| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !name.ends_with(".exe") || skip.iter().any(|s| name.contains(s)) {
            return;
        }
        if let Ok(m) = p.metadata() {
            let size = m.len();
            if best.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
                *best = Some((size, p.to_path_buf()));
            }
        }
    };
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                consider(&p, &mut best);
            }
        }
    }
    if best.is_none() {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Ok(rd2) = fs::read_dir(&p) {
                        for e2 in rd2.flatten() {
                            let p2 = e2.path();
                            if p2.is_file() {
                                consider(&p2, &mut best);
                            }
                        }
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

// ---------------------------------------------------------------------------
// detection (as before)
// ---------------------------------------------------------------------------
#[tauri::command]
pub fn detect_launchers() -> Vec<(String, bool)> {
    [
        ("Steam", r"C:\Program Files (x86)\Steam\steam.exe"),
        ("Epic", r"C:\Program Files (x86)\Epic Games\Launcher"),
        ("GOG", r"C:\Program Files (x86)\GOG Galaxy\GalaxyClient.exe"),
        ("Ubisoft", r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe"),
        ("EA", r"C:\Program Files\Electronic Arts\EA Desktop\EA Desktop\EADesktop.exe"),
    ]
    .iter()
    .map(|(n, p)| (n.to_string(), Path::new(p).exists()))
    .collect()
}

fn kv(line: &str) -> Option<(String, String)> {
    let p: Vec<&str> = line.split('"').collect();
    if p.len() >= 5 { Some((p[1].to_string(), p[3].to_string())) } else { None }
}

#[derive(Serialize)]
pub struct SteamGame {
    pub id: String,
    pub name: String,
}

#[tauri::command]
pub fn scan_steam() -> Vec<SteamGame> {
    let root = PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps");
    let mut libs = vec![root.clone()];
    if let Ok(t) = fs::read_to_string(root.join("libraryfolders.vdf")) {
        for l in t.lines() {
            if let Some((k, v)) = kv(l) {
                if k == "path" {
                    libs.push(PathBuf::from(v.replace("\\\\", "\\")).join("steamapps"));
                }
            }
        }
    }
    let (mut out, mut seen) = (vec![], HashSet::new());
    for lib in libs {
        let Ok(rd) = fs::read_dir(&lib) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !(n.starts_with("appmanifest_") && n.ends_with(".acf")) {
                continue;
            }
            let Ok(t) = fs::read_to_string(e.path()) else { continue };
            let (mut id, mut name) = (None, None);
            for l in t.lines() {
                if let Some((k, v)) = kv(l) {
                    match k.as_str() {
                        "appid" => id = Some(v),
                        "name" => name = Some(v),
                        _ => {}
                    }
                }
            }
            if let (Some(i), Some(nm)) = (id, name) {
                if seen.insert(i.clone()) {
                    out.push(SteamGame { id: format!("steam:{i}"), name: nm });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Epic
// ---------------------------------------------------------------------------
fn epic_manifests_dir() -> Option<PathBuf> {
    // Custom location from the registry, else the default ProgramData path.
    if let Some(appdata) = reg::get_string(
        r"SOFTWARE\WOW6432Node\Epic Games\EpicGamesLauncher",
        "AppDataPath",
    ) {
        let d = PathBuf::from(appdata).join("Manifests");
        if d.is_dir() {
            return Some(d);
        }
    }
    let pd = std::env::var("ProgramData").ok()?;
    let d = PathBuf::from(pd)
        .join("Epic")
        .join("EpicGamesLauncher")
        .join("Data")
        .join("Manifests");
    if d.is_dir() {
        Some(d)
    } else {
        None
    }
}

fn scan_epic() -> Vec<LauncherGame> {
    let Some(dir) = epic_manifests_dir() else {
        return Vec::new();
    };
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map(|x| x != "item").unwrap_or(true) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        // Skip incomplete installs and non-game apps (UE dev tools).
        if v.get("bIsIncompleteInstall").and_then(|b| b.as_bool()).unwrap_or(false) {
            continue;
        }
        if v.get("bIsApplication").and_then(|b| b.as_bool()).unwrap_or(true) == false {
            continue;
        }
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = s("DisplayName");
        let install = s("InstallLocation");
        let exe_rel = s("LaunchExecutable");
        if name.is_empty() || install.is_empty() {
            continue;
        }
        let app = s("AppName");
        let ns = s("CatalogNamespace");
        let item = s("CatalogItemId");
        // DLC entries launch through their base game identifiers.
        let (ns, item, app) = if !s("MainGameCatalogNamespace").is_empty() {
            (s("MainGameCatalogNamespace"), s("MainGameCatalogItemId"), s("MainGameAppName"))
        } else {
            (ns, item, app)
        };
        let exe = if exe_rel.is_empty() {
            None
        } else {
            let p = PathBuf::from(&install).join(&exe_rel);
            if p.is_file() {
                Some(p.to_string_lossy().into_owned())
            } else {
                None
            }
        };
        let uri = if uri_safe(&ns) && uri_safe(&item) && uri_safe(&app) {
            Some(format!(
                "com.epicgames.launcher://apps/{ns}%3A{item}%3A{app}?action=launch&silent=true"
            ))
        } else {
            None
        };
        out.push(game(
            format!("epic:{ns}:{item}:{app}"),
            name,
            "Epic",
            exe,
            uri,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// GOG
// ---------------------------------------------------------------------------
#[derive(Default, serde::Deserialize)]
struct GogInfo {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "gameId")]
    game_id: Option<String>,
    #[serde(default, rename = "playTasks")]
    play_tasks: Vec<GogTask>,
}

#[derive(Default, serde::Deserialize)]
struct GogTask {
    #[serde(default, rename = "isPrimary")]
    is_primary: bool,
    #[serde(default, rename = "isHidden")]
    is_hidden: bool,
    #[serde(default)]
    category: String,
    #[serde(default, rename = "type")]
    task_type: String,
    #[serde(default)]
    path: String,
}

fn gog_info_for(dir: &Path) -> Option<GogInfo> {
    let Ok(rd) = fs::read_dir(dir) else {
        return None;
    };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.starts_with("goggame-") && n.ends_with(".info") {
            if let Ok(text) = fs::read_to_string(e.path()) {
                if let Ok(info) = serde_json::from_str::<GogInfo>(&text) {
                    return Some(info);
                }
            }
        }
    }
    None
}

fn gog_primary_exe(dir: &Path, info: &GogInfo) -> Option<PathBuf> {
    let pick = info
        .play_tasks
        .iter()
        .find(|t| t.is_primary && !t.is_hidden && t.task_type == "FileTask" && !t.path.is_empty())
        .or_else(|| {
            info.play_tasks.iter().find(|t| {
                !t.is_hidden && t.category == "game" && t.task_type == "FileTask" && !t.path.is_empty()
            })
        });
    pick.map(|t| dir.join(&t.path)).filter(|p| p.is_file())
}

/// GOG Galaxy database: InstalledBaseProducts + title lookup. The DB is
/// WAL-locked while Galaxy runs, so it is copied to a temp file first and
/// opened read-only. Any schema surprise falls back to registry/.info.
fn gog_from_db() -> Vec<(String, PathBuf, Option<String>)> {
    let mut out = Vec::new();
    let pd = match std::env::var("ProgramData") {
        Ok(p) => p,
        Err(_) => return out,
    };
    let db = PathBuf::from(pd)
        .join("GOG.com")
        .join("Galaxy")
        .join("storage")
        .join("galaxy-2.0.db");
    if !db.is_file() {
        return out;
    }
    let tmp = std::env::temp_dir().join("nexora-galaxy-2.0.db");
    if fs::copy(&db, &tmp).is_err() {
        return out;
    }
    let conn = match rusqlite::Connection::open_with_flags(
        &tmp,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(c) => c,
        Err(_) => return out,
    };
    let mut stmt = match conn.prepare(
        "SELECT productId, installationPath FROM InstalledBaseProducts",
    ) {
        Ok(s) => s,
        Err(_) => return out,
    };
    let rows = match stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    }) {
        Ok(rows) => rows,
        Err(_) => return out,
    };
    for row in rows.flatten() {
        let (product_id, install_path) = row;
        let dir = PathBuf::from(&install_path);
        if !dir.is_dir() {
            continue;
        }
        // Skip DLC entries.
        let is_dlc: bool = conn
            .query_row(
                "SELECT isDlc FROM ReleaseProperties WHERE releaseKey = ?1",
                [format!("gog_{product_id}")],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .unwrap_or(false);
        if is_dlc {
            continue;
        }
        let title: Option<String> = conn
            .query_row(
                "SELECT gp.value FROM GamePieces gp \
                 JOIN GamePieceTypes t ON t.id = gp.gamePieceTypeId \
                 WHERE gp.releaseKey = ?1 AND t.type IN ('originalTitle','title') LIMIT 1",
                [format!("gog_{product_id}")],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<serde_json::Value>(&raw)
                    .ok()
                    .and_then(|v| v.get("title").and_then(|t| t.as_str()).map(|s| s.to_string()))
                    .or(Some(raw))
            });
        out.push((product_id.to_string(), dir, title));
    }
    let _ = fs::remove_file(&tmp);
    out
}

fn gog_add(
    found: &mut Vec<(String, PathBuf, Option<String>, Option<PathBuf>)>,
    seen: &mut HashSet<String>,
    id: String,
    dir: PathBuf,
    name: Option<String>,
    exe: Option<PathBuf>,
) {
    if seen.insert(id.clone()) {
        found.push((id, dir, name, exe));
    }
}

fn scan_gog() -> Vec<LauncherGame> {
    // gameId -> (dir, name, exe)
    let mut found: Vec<(String, PathBuf, Option<String>, Option<PathBuf>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Galaxy database.
    for (id, dir, title) in gog_from_db() {
        let info = gog_info_for(&dir);
        let exe = info.as_ref().and_then(|i| gog_primary_exe(&dir, i));
        let name = info
            .as_ref()
            .and_then(|i| i.name.clone())
            .or(title);
        gog_add(&mut found, &mut seen, id, dir, name, exe);
    }

    // 2. Registry keys (GOG.com\Games\<id>).
    for id in reg::subkeys(r"SOFTWARE\WOW6432Node\GOG.com\Games")
        .into_iter()
        .chain(reg::subkeys(r"SOFTWARE\GOG.com\Games"))
    {
        if !id.chars().all(|c| c.is_ascii_digit()) || seen.contains(&id) {
            continue;
        }
        let base = format!(r"SOFTWARE\WOW6432Node\GOG.com\Games\{id}");
        let base64 = format!(r"SOFTWARE\GOG.com\Games\{id}");
        let path = reg::get_string(&base, "PATH").or_else(|| reg::get_string(&base64, "PATH"));
        let name = reg::get_string(&base, "GAMENAME").or_else(|| reg::get_string(&base64, "GAMENAME"));
        let launch = reg::get_string(&base, "LAUNCHCOMMAND").or_else(|| reg::get_string(&base64, "LAUNCHCOMMAND"));
        if let Some(p) = path {
            let dir = PathBuf::from(&p);
            if !dir.is_dir() {
                continue;
            }
            let info = gog_info_for(&dir);
            let exe = launch
                .filter(|l| Path::new(l).is_file())
                .map(PathBuf::from)
                .or_else(|| info.as_ref().and_then(|i| gog_primary_exe(&dir, i)));
            let name = name.or_else(|| info.as_ref().and_then(|i| i.name.clone()));
            gog_add(&mut found, &mut seen, id, dir, name, exe);
        }
    }

    // 3. Scan default install folders for goggame-*.info files.
    let mut roots: Vec<PathBuf> = vec![
        PathBuf::from(r"C:\GOG Games"),
        PathBuf::from(r"D:\GOG Games"),
    ];
    if let Some(p) = reg::get_string(r"SOFTWARE\WOW6432Node\GOG.com", "DefaultPackPath") {
        roots.push(PathBuf::from(p));
    }
    for root in roots {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for e in rd.flatten() {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(info) = gog_info_for(&dir) else {
                continue;
            };
            let id = info.game_id.clone().unwrap_or_default();
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) || seen.contains(&id) {
                continue;
            }
            let exe = gog_primary_exe(&dir, &info);
            gog_add(&mut found, &mut seen, id, dir, info.name.clone(), exe);
        }
    }

    found
        .into_iter()
        .map(|(id, dir, name, exe)| {
            let name = name.unwrap_or_else(|| base_name(&dir.to_string_lossy()));
            let exe = exe
                .filter(|p| p.is_file())
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(|| find_game_exe(&dir).map(|p| p.to_string_lossy().into_owned()));
            game(format!("gog:{id}"), name, "GOG", exe, None)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Ubisoft
// ---------------------------------------------------------------------------
fn scan_ubisoft() -> Vec<LauncherGame> {
    let mut out = Vec::new();
    for id in reg::subkeys(r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs")
        .into_iter()
        .chain(reg::subkeys(r"SOFTWARE\Ubisoft\Launcher\Installs"))
    {
        if !id.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let base = format!(r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs\{id}");
        let base64 = format!(r"SOFTWARE\Ubisoft\Launcher\Installs\{id}");
        let raw = reg::get_string(&base, "InstallDir").or_else(|| reg::get_string(&base64, "InstallDir"));
        let Some(raw) = raw else {
            continue;
        };
        let clean = raw.trim().trim_start_matches('{').trim_end_matches('}').replace('/', "\\");
        let dir = PathBuf::from(&clean);
        if !dir.is_dir() {
            continue;
        }
        // Display name: uninstall key first, else the folder name.
        let name = reg::get_string(
            &format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Uplay Install {id}"),
            "DisplayName",
        )
        .or_else(|| reg::get_string(
            &format!(r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Uplay Install {id}"),
            "DisplayName",
        ))
        .unwrap_or_else(|| base_name(&clean));
        let exe = find_game_exe(&dir).map(|p| p.to_string_lossy().into_owned());
        out.push(game(
            format!("ubisoft:{id}"),
            name,
            "Ubisoft",
            exe,
            Some(format!("uplay://launch/{id}")),
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// EA App / Origin
// ---------------------------------------------------------------------------
/// Extract `<tag>value</tag>` from XML, case-insensitively. Indices line up
/// between the lowercased copy and the original, so values are sliced from
/// the original text.
fn xml_tag_value(text: &str, tag: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let tag = tag.to_lowercase();
    let open = format!("<{tag}");
    let start = lower.find(&open)?;
    let after_open = lower[start..].find('>')? + start + 1;
    let close = format!("</{tag}>");
    let end = lower[after_open..].find(&close)? + after_open;
    let v = text[after_open..end].trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

fn ea_exe_and_offer(dir: &Path) -> (Option<PathBuf>, Option<String>) {
    let xml_path = dir.join("__Installer").join("installerdata.xml");
    let Ok(text) = fs::read_to_string(&xml_path) else {
        return (None, None);
    };
    let offer = xml_tag_value(&text, "contentID")
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'));
    let exe = xml_tag_value(&text, "filePath").and_then(|fp| {
        // filePath looks like "[...]relative\path.exe" — strip bracket groups
        // and leading separators, then join onto the install dir.
        let mut rest = fp.as_str();
        while rest.starts_with('[') {
            match rest.find(']') {
                Some(i) => rest = &rest[i + 1..],
                None => break,
            }
        }
        let rest = rest.trim_start_matches(['\\', '/']);
        if rest.is_empty() {
            return None;
        }
        let p = dir.join(rest);
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    });
    (exe, offer)
}

fn ea_offer_from_install_data(title: &str) -> Option<String> {
    // C:\ProgramData\EA Desktop\InstallData\<Title>\base-<offerId>
    let pd = std::env::var("ProgramData").ok()?;
    let root = PathBuf::from(pd).join("EA Desktop").join("InstallData");
    let Ok(rd) = fs::read_dir(&root) else {
        return None;
    };
    let want = title.to_lowercase();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !name.contains(&want) && !want.contains(&name) {
            continue;
        }
        if let Ok(rd2) = fs::read_dir(e.path()) {
            for e2 in rd2.flatten() {
                let n = e2.file_name().to_string_lossy().to_string();
                if let Some(id) = n.strip_prefix("base-") {
                    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.') {
                        return Some(id.to_string());
                    }
                }
            }
        }
    }
    None
}

fn scan_ea() -> Vec<LauncherGame> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for base in [
        r"SOFTWARE\EA Games",
        r"SOFTWARE\WOW6432Node\EA Games",
        r"SOFTWARE\WOW6432Node\Origin Games",
    ] {
        for title in reg::subkeys(base) {
            if title.is_empty() || !seen.insert(title.clone()) {
                continue;
            }
            let key = format!("{base}\\{title}");
            let dir_s = reg::get_string(&key, "Install Dir")
                .or_else(|| reg::get_string(&key, "InstallDir"));
            let Some(dir_s) = dir_s else {
                continue;
            };
            let dir = PathBuf::from(&dir_s);
            if !dir.is_dir() {
                continue;
            }
            let (exe, offer) = ea_exe_and_offer(&dir);
            let offer = offer.or_else(|| ea_offer_from_install_data(&title));
            let uri = offer
                .as_ref()
                .map(|id| format!("origin2://game/launch?offerIds={id}&autoDownload=1"));
            let exe = exe
                .filter(|p| p.is_file())
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(|| find_game_exe(&dir).map(|p| p.to_string_lossy().into_owned()));
            let safe_id: String = title
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '-' })
                .collect();
            out.push(game(format!("ea:{safe_id}"), title, "EA", exe, uri));
        }
    }
    out
}

/// Scan one launcher only. The UI connects launchers manually — nothing
/// is scanned until the user connects that launcher.
#[tauri::command]
pub async fn scan_launcher(name: String) -> Result<Vec<LauncherGame>, String> {
    bg(move || match name.as_str() {
        "Steam" => Ok(scan_steam()
            .into_iter()
            .map(|s| {
                let id = s.id.clone();
                game(
                    id.clone(),
                    s.name,
                    "Steam",
                    None,
                    Some(format!("steam://rungameid/{}", &s.id[6..])),
                )
            })
            .collect()),
        "Epic" => Ok(scan_epic()),
        "GOG" => Ok(scan_gog()),
        "Ubisoft" => Ok(scan_ubisoft()),
        "EA" => Ok(scan_ea()),
        _ => Err("unknown launcher".into()),
    })
    .await
}

// ---------------------------------------------------------------------------
// unified scan + launch
// ---------------------------------------------------------------------------
#[tauri::command]
pub async fn scan_launcher_games() -> Result<Vec<LauncherGame>, String> {
    bg(|| {
        let mut out: Vec<LauncherGame> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push = |g: LauncherGame| {
            if seen.insert(g.id.clone()) {
                out.push(g);
            }
        };
        for s in scan_steam() {
            push(game(
                s.id.clone(),
                s.name,
                "Steam",
                None,
                Some(format!("steam://rungameid/{}", &s.id[6..])),
            ));
        }
        for g in scan_epic() {
            push(g);
        }
        for g in scan_gog() {
            push(g);
        }
        for g in scan_ubisoft() {
            push(g);
        }
        for g in scan_ea() {
            push(g);
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(out)
    })
    .await
}

/// A launch URI is allowed only if it matches one of the known launcher
/// schemes with a strict charset. Anything else is refused.
pub fn valid_launch_uri(uri: &str) -> bool {
    // steam://rungameid/<digits> and steam://install/<digits>
    if let Some(rest) = uri.strip_prefix("steam://rungameid/") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = uri.strip_prefix("steam://install/") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    // com.epicgames.launcher://apps/<ns>%3A<item>%3A<app>?action=launch[&silent=true]
    // or ?action=install (uninstalled account games)
    if let Some(rest) = uri.strip_prefix("com.epicgames.launcher://apps/") {
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let parts: Vec<&str> = path.split("%3A").collect();
        if parts.len() != 3
            || parts.iter().any(|p| !uri_safe(p))
        {
            return false;
        }
        return query == "action=launch" || query == "action=launch&silent=true" || query == "action=install";
    }
    // uplay://launch/<digits> (Playnite's form) or <digits>/0 (old form)
    if let Some(rest) = uri.strip_prefix("uplay://launch/") {
        if rest.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty() {
            return true;
        }
        let parts: Vec<&str> = rest.split('/').collect();
        return parts.len() == 2
            && !parts[0].is_empty()
            && parts[0].bytes().all(|b| b.is_ascii_digit())
            && parts[1] == "0";
    }
    // origin2://game/launch[/?]?offerIds=<id>[&...]
    if let Some(rest) = uri.strip_prefix("origin2://game/launch") {
        let q = rest.strip_prefix("/?").or_else(|| rest.strip_prefix('?'));
        let Some(q) = q else {
            return false;
        };
        if !q.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b',' | b'?' | b'&' | b'=' | b'_' | b'%' | b'+' | b'-')
        }) {
            return false;
        }
        return q.split('&').any(|kv| {
            kv.strip_prefix("offerIds=")
                .map(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'))
                .unwrap_or(false)
        });
    }
    // origin://LaunchGame/<id> and origin://launchgame/<id>[,...]
    for prefix in ["origin://LaunchGame/", "origin://launchgame/"] {
        if let Some(rest) = uri.strip_prefix(prefix) {
            let id = rest.split('?').next().unwrap_or("");
            return !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b',');
        }
    }
    false
}

#[tauri::command]
pub fn launch_uri(uri: String) -> Result<(), String> {
    if !valid_launch_uri(&uri) {
        return Err("blocked uri".into());
    }
    run("cmd", &["/C", "start", "", uri.as_str()]).map(|_| ())
}

#[tauri::command]
pub fn launch_exe(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !path.to_lowercase().ends_with(".exe") || !p.is_file() {
        return Err("not an existing .exe".into());
    }
    std::process::Command::new(p).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_parses_vdf_lines() {
        assert_eq!(
            kv(r#"		"appid"		"620""#),
            Some(("appid".to_string(), "620".to_string()))
        );
        assert_eq!(kv("garbage"), None);
    }

    #[test]
    fn launch_uri_allows_known_schemes() {
        assert!(valid_launch_uri("steam://rungameid/620"));
        assert!(valid_launch_uri("steam://install/620"));
        assert!(!valid_launch_uri("steam://install/abc"));
        assert!(!valid_launch_uri("steam://rungameid/abc"));
        assert!(!valid_launch_uri("steam://rungameid/620;rm"));
        assert!(valid_launch_uri(
            "com.epicgames.launcher://apps/742f165671424189aecdfdadf5ea9755%3A3524134c7a4e4cf2832d8d2a634baef8%3A9d2d0eb64d5c44529cece33fe2a46482?action=launch&silent=true"
        ));
        assert!(valid_launch_uri(
            "com.epicgames.launcher://apps/742f165671424189aecdfdadf5ea9755%3A3524134c7a4e4cf2832d8d2a634baef8%3A9d2d0eb64d5c44529cece33fe2a46482?action=install"
        ));
        assert!(!valid_launch_uri(
            "com.epicgames.launcher://apps/xyz?action=launch"
        ));
        assert!(valid_launch_uri("uplay://launch/1771"));
        assert!(valid_launch_uri("uplay://launch/1771/0"));
        assert!(!valid_launch_uri("uplay://launch/abc/0"));
        assert!(valid_launch_uri(
            "origin2://game/launch?offerIds=Origin.OFR.50.0000557&autoDownload=1"
        ));
        assert!(valid_launch_uri("origin://LaunchGame/Origin.OFR.50.0000557"));
        assert!(!valid_launch_uri("origin://launchgame/"));
        assert!(!valid_launch_uri("https://evil.example/x"));
        assert!(!valid_launch_uri("steam://rungameid/620\" & calc.exe"));
    }

    #[test]
    fn xml_tag_value_is_case_insensitive() {
        let xml = r#"<root><contentID>Origin.OFR.50.0000557</contentID><filePath>[Program Files]Game\game.exe</filePath></root>"#;
        assert_eq!(
            xml_tag_value(xml, "contentID"),
            Some("Origin.OFR.50.0000557".to_string())
        );
        assert_eq!(
            xml_tag_value(xml, "FILEPATH"),
            Some("[Program Files]Game\\game.exe".to_string())
        );
        assert_eq!(xml_tag_value(xml, "missing"), None);
    }

    #[test]
    fn gog_info_parses_play_tasks() {
        let json = r#"{"gameId":"1444826419","name":"Test Game","playTasks":[
            {"isPrimary":true,"name":"Test Game","path":"game.exe","type":"FileTask"},
            {"name":"Config","path":"cfg.exe","type":"FileTask"}]}"#;
        let info: GogInfo = serde_json::from_str(json).unwrap();
        assert_eq!(info.name.as_deref(), Some("Test Game"));
        let exe = gog_primary_exe(Path::new(r"C:\GOG Games\Test"), &info);
        // path does not exist on disk here, so the filter drops it
        assert!(exe.is_none());
        assert_eq!(info.play_tasks[0].path, "game.exe");
    }
}
