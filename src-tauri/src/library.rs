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

/// Open a game's folder in Explorer (selecting the exe when given one).
#[tauri::command]
pub fn open_folder(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err("folder not found".into());
    }
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("explorer");
        if p.is_file() {
            cmd.arg(format!("/select,{}", p.to_string_lossy()));
        } else {
            cmd.arg(p);
        }
        cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        Err("only supported on Windows".into())
    }
}

/// Total size of a game folder in bytes. Walks recursively with a
/// generous entry cap so a huge tree can never hang the app; symlinks
/// are not followed.
#[tauri::command]
pub async fn folder_size(path: String) -> Result<u64, String> {
    crate::util::bg(move || {
        let root = Path::new(&path);
        let root = if root.is_file() {
            root.parent().map(|p| p.to_path_buf()).unwrap_or_default()
        } else {
            root.to_path_buf()
        };
        if !root.is_dir() {
            return Err("folder not found".into());
        }
        let mut total: u64 = 0;
        let mut seen: u64 = 0;
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                seen += 1;
                if seen > 2_000_000 {
                    return Ok(total);
                }
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() {
                    stack.push(entry.path());
                } else if ft.is_file() {
                    if let Ok(m) = entry.metadata() {
                        total += m.len();
                    }
                }
            }
        }
        Ok(total)
    })
    .await
}
