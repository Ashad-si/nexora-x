//! PC Tune-Up: temp-file scan/clean and the Windows startup list.

use crate::util::{bg, ps};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct Junk {
    pub name: String,
    pub bytes: u64,
}

fn dir_size(p: &Path) -> u64 {
    fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => dir_size(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum::<u64>()
        })
        .unwrap_or(0)
}

fn clear_dir(p: &Path) -> u64 {
    let mut freed = 0;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            let size = match e.metadata() {
                Ok(m) if m.is_dir() => dir_size(&path),
                Ok(m) => m.len(),
                Err(_) => 0,
            };
            let ok = if path.is_dir() { fs::remove_dir_all(&path).is_ok() } else { fs::remove_file(&path).is_ok() };
            if ok {
                freed += size;
            }
        }
    }
    freed
}

fn temp_dirs() -> Vec<(String, PathBuf)> {
    let mut v = vec![("User temp files".to_string(), std::env::temp_dir())];
    if let Ok(w) = std::env::var("WINDIR") {
        v.push(("Windows temp files".to_string(), PathBuf::from(w).join("Temp")));
    }
    v
}

#[tauri::command]
pub async fn scan_junk() -> Result<Vec<Junk>, String> {
    bg(|| Ok(temp_dirs().into_iter().map(|(name, p)| Junk { name, bytes: dir_size(&p) }).collect())).await
}

#[tauri::command]
pub async fn clean_temp() -> Result<u64, String> {
    bg(|| Ok(temp_dirs().iter().map(|(_, p)| clear_dir(p)).sum())).await
}

#[tauri::command]
pub async fn get_startup() -> Result<String, String> {
    bg(|| ps("Get-CimInstance Win32_StartupCommand | Select-Object Name,Command,Location | ConvertTo-Json -Compress")).await
}
