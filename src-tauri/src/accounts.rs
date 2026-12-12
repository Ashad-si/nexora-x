//! Shared helpers for account connections (Steam / Epic / GOG):
//! token and key files in the app-data dir, an HTTP client, and the
//! `AccountGame` shape the frontend merges into its library.
//!
//! Tokens are stored as plain JSON in the app-data dir, the same pattern
//! the X Vault Admin Panel uses for its GitHub token. That is not as
//! strong as Windows Credential Manager / DPAPI; moving tokens there is
//! a follow-up. Never store a password here — Ubisoft's account API
//! needs one, which is why Ubisoft has no account connect in this app.

use serde::{de::DeserializeOwned, Serialize};
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

pub fn app_data_file(app: &AppHandle, name: &str) -> PathBuf {
    let dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("nexora-x"));
    let _ = fs::create_dir_all(&dir);
    dir.join(name)
}

pub fn load_json<T: DeserializeOwned>(app: &AppHandle, name: &str) -> Option<T> {
    let text = fs::read_to_string(app_data_file(app, name)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_json<T: Serialize>(app: &AppHandle, name: &str, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(app_data_file(app, name), text).map_err(|e| e.to_string())
}

pub fn delete_file(app: &AppHandle, name: &str) {
    let _ = fs::remove_file(app_data_file(app, name));
}

pub fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("NEXORA-X/0.6.0 (https://github.com/Ashad-si/nexora-x)")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// One owned game from an account, in the shape the frontend merges into
/// its library. `installed` decides Play vs Install; `cover` (when the
/// account API already gave us art) is cached straight into nx_covers.
#[derive(Clone, Serialize)]
pub struct AccountGame {
    pub id: String,
    pub name: String,
    pub launcher: String,
    pub exe: Option<String>,
    pub uri: Option<String>,
    pub installed: bool,
    pub hours: f32,
    pub cover: Option<String>,
    pub install_uri: Option<String>,
    pub install_url: Option<String>,
}

impl AccountGame {
    pub fn owned(id: String, name: String, launcher: &str) -> Self {
        Self {
            id,
            name,
            launcher: launcher.to_string(),
            exe: None,
            uri: None,
            installed: false,
            hours: 0.0,
            cover: None,
            install_uri: None,
            install_url: None,
        }
    }
}
