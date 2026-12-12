//! Play-time tracking, counted by Nexora itself.
//!
//! When the user launches a game from the Library, its executable is
//! watched and every 30 s it is running adds 30 s to that game's tracked
//! time, persisted as JSON in the app-data dir. Hours are never imported
//! from Steam or any other store.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::State;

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
