//! Real play-time per game.
//!
//! Sources, in order of trust:
//! 1. Steam's `userdata/<id>/config/localconfig.vdf`, which records
//!    minutes played per app (`Apps > <appid> > Playtime`) — the history
//!    Steam itself keeps, so it covers games played long before Nexora.
//! 2. Sessions played through Nexora: when the user launches a game from
//!    the app, its executable is watched, and every 30 s it is running
//!    adds 30 s to that game's tracked time. This covers Epic, GOG,
//!    Ubisoft and EA games, which keep no local play-time file.
//! 3. Hours the user typed in manually when adding a game.
//!
//! The frontend merges them: hours = max(steam, tracked, manual).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::State;

// ---------------------------------------------------------------------------
// minimal VDF parser (quoted strings + { } blocks)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(crate) enum Vdf {
    Str(String),
    Obj(Vec<(String, Vdf)>),
}

impl Vdf {
    pub(crate) fn get<'a>(&'a self, key: &str) -> Option<&'a Vdf> {
        if let Vdf::Obj(pairs) = self {
            pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }
    pub(crate) fn as_str(&self) -> Option<&str> {
        if let Vdf::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }
    pub(crate) fn as_obj(&self) -> Option<&Vec<(String, Vdf)>> {
        if let Vdf::Obj(pairs) = self {
            Some(pairs)
        } else {
            None
        }
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let mut toks = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(ch) = chars.next() {
                    match ch {
                        '\\' => {
                            if let Some(e) = chars.next() {
                                s.push(e);
                            }
                        }
                        '"' => break,
                        _ => s.push(ch),
                    }
                }
                toks.push(s);
            }
            '{' => toks.push("{".into()),
            '}' => toks.push("}".into()),
            _ => {}
        }
    }
    toks
}

fn parse_pairs(toks: &[String], i: &mut usize) -> Vec<(String, Vdf)> {
    let mut out = Vec::new();
    while *i < toks.len() {
        let t = &toks[*i];
        if t == "}" {
            *i += 1;
            break;
        }
        let key = t.clone();
        *i += 1;
        if *i >= toks.len() {
            break;
        }
        if toks[*i] == "{" {
            *i += 1;
            out.push((key, Vdf::Obj(parse_pairs(toks, i))));
        } else {
            out.push((key, Vdf::Str(toks[*i].clone())));
            *i += 1;
        }
    }
    out
}

fn parse_vdf(text: &str) -> Option<Vdf> {
    let toks = tokenize(text);
    let mut i = 0;
    Some(Vdf::Obj(parse_pairs(&toks, &mut i)))
}

pub(crate) fn parse_vdf_text(text: &str) -> Option<Vdf> {
    parse_vdf(text)
}

// ---------------------------------------------------------------------------
// Steam play-time from localconfig.vdf
// ---------------------------------------------------------------------------
fn steam_userdata_dirs() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for env in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
        if let Ok(p) = std::env::var(env) {
            roots.push(PathBuf::from(p).join("Steam").join("userdata"));
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam\userdata"));
    roots.push(PathBuf::from(r"C:\Program Files\Steam\userdata"));
    roots
}

/// appid -> hours played, from every Steam user's localconfig.vdf.
pub fn steam_playtime_map() -> HashMap<String, f32> {
    let mut out: HashMap<String, f32> = HashMap::new();
    for userdata in steam_userdata_dirs() {
        let Ok(rd) = fs::read_dir(&userdata) else {
            continue;
        };
        for e in rd.flatten() {
            let cfg = e.path().join("config").join("localconfig.vdf");
            let Ok(text) = fs::read_to_string(&cfg) else {
                continue;
            };
            let Some(root) = parse_vdf(&text) else {
                continue;
            };
            let apps = root
                .get("UserLocalConfigStore")
                .and_then(|v| v.get("Software"))
                .and_then(|v| v.get("Valve"))
                .and_then(|v| v.get("Steam"))
                .and_then(|v| v.get("Apps"));
            let Some(Vdf::Obj(apps)) = apps else {
                continue;
            };
            for (appid, entry) in apps {
                if !appid.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if let Some(mins) = entry
                    .get("Playtime")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f32>().ok())
                {
                    let hours = mins / 60.0;
                    let key = format!("steam:{appid}");
                    let slot = out.entry(key).or_insert(0.0);
                    if hours > *slot {
                        *slot = hours;
                    }
                }
            }
        }
    }
    out
}

#[tauri::command]
pub fn steam_playtime() -> HashMap<String, f32> {
    steam_playtime_map()
}

// ---------------------------------------------------------------------------
// session tracking: watch launched exes, 30 s ticks, persisted JSON
// ---------------------------------------------------------------------------
pub struct PlaytimeState {
    /// game id -> tracked seconds (includes sessions from earlier runs).
    pub tracked: Mutex<HashMap<String, f64>>,
    /// game id -> exe basename being watched (lowercase, e.g. "game.exe").
    pub watched: Mutex<HashMap<String, String>>,
    pub file: PathBuf,
}

impl PlaytimeState {
    pub fn new(file: PathBuf) -> Self {
        let tracked = fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str::<HashMap<String, f64>>(&t).ok())
            .unwrap_or_default();
        Self {
            tracked: Mutex::new(tracked),
            watched: Mutex::new(HashMap::new()),
            file,
        }
    }

    fn save(&self) {
        if let Ok(t) = self.tracked.lock() {
            let _ = fs::write(
                &self.file,
                serde_json::to_string(&*t).unwrap_or_default(),
            );
        }
    }
}

/// Register a game to watch while it runs. Call right before launching.
#[tauri::command]
pub fn track_game(state: State<Arc<PlaytimeState>>, id: String, exe: String) {
    let base = Path::new(&exe)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !base.is_empty() {
        state.watched.lock().unwrap().insert(id, base);
    }
}

/// Tracked seconds per game id (sessions launched from Nexora).
#[tauri::command]
pub fn get_playtime(state: State<Arc<PlaytimeState>>) -> HashMap<String, f64> {
    state.tracked.lock().unwrap().clone()
}

/// 30 s tick: every watched exe that is running right now earns 30 s.
pub fn spawn_playtime_watcher(state: Arc<PlaytimeState>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        let watched: HashMap<String, String> =
            state.watched.lock().unwrap().clone();
        if watched.is_empty() {
            continue;
        }
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        let running: Vec<String> = sys
            .processes()
            .values()
            .filter_map(|p| {
                p.exe()
                    .and_then(|e| e.file_name())
                    .map(|n| n.to_string_lossy().to_lowercase())
            })
            .collect();
        let mut changed = false;
        if let Ok(mut tracked) = state.tracked.lock() {
            for (id, exe) in &watched {
                if running.iter().any(|r| r == exe) {
                    *tracked.entry(id.clone()).or_insert(0.0) += 30.0;
                    changed = true;
                }
            }
        }
        if changed {
            state.save();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#""UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"Apps"
				{
					"620"
					{
						"Playtime"		"1320"
						"LastPlayed"		"1765000000"
					}
					"730"
					{
						"Playtime"		"45"
					}
				}
			}
		}
	}
}"#;

    #[test]
    fn vdf_parses_steam_apps() {
        let root = parse_vdf(SAMPLE).unwrap();
        let apps = root
            .get("UserLocalConfigStore")
            .and_then(|v| v.get("Software"))
            .and_then(|v| v.get("Valve"))
            .and_then(|v| v.get("Steam"))
            .and_then(|v| v.get("Apps"));
        let Vdf::Obj(apps) = apps.unwrap() else {
            panic!("apps not an object");
        };
        assert_eq!(apps.len(), 2);
        let playtime = apps
            .iter()
            .find(|(k, _)| k == "620")
            .and_then(|(_, v)| v.get("Playtime"))
            .and_then(|v| v.as_str());
        assert_eq!(playtime, Some("1320"));
    }

    #[test]
    fn vdf_handles_escaped_quotes() {
        let root = parse_vdf(r#""A" { "B" "x\"y" }"#).unwrap();
        assert_eq!(
            root.get("A").and_then(|v| v.get("B")).and_then(|v| v.as_str()),
            Some("x\"y")
        );
    }
}
