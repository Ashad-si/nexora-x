//! The Library: games the user added by folder, played straight from
//! their .exe. No store client is ever opened to launch a game.

use std::path::Path;

/// Launch a game directly from its executable file.
#[tauri::command]
pub fn launch_exe(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !path.to_lowercase().ends_with(".exe") || !p.is_file() {
        return Err("not an existing .exe".into());
    }
    let mut cmd = std::process::Command::new(p);
    // Run from the game's own folder: many games load assets relative to
    // the working directory and fail or misbehave without it.
    if let Some(dir) = p.parent() {
        cmd.current_dir(dir);
    }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}
