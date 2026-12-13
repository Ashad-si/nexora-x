//! Downloader: HTTP downloads with progress events, pause/resume/cancel,
//! and torrent/magnet downloads through the librqbit engine (see
//! torrent.rs). The downloader is generic — the user supplies the link or
//! file. There is no catalog and no pre-filled links.
//!
//! Progress for both engines arrives on the existing `dl-progress` event
//! as `{id, got, total, bps}`, which the frontend already listens to.

use crate::torrent::{decode_torrent_bytes, fetch_torrent_bytes, DownloadProgress, TorrentState};
use crate::util::{bg, safe_name};
use futures_util::StreamExt;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;
use tokio::io::AsyncWriteExt;

/// The folder downloads go to. The user can change it from the Downloader
/// view; both HTTP and torrent downloads use it.
pub struct DownloadDir(pub Mutex<PathBuf>);

impl DownloadDir {
    pub fn get(&self) -> PathBuf {
        self.0.lock().unwrap().clone()
    }
    pub fn set(&self, dir: PathBuf) {
        *self.0.lock().unwrap() = dir;
    }
}

/// Pause/cancel flags for one in-flight HTTP download.
pub struct HttpDl {
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
}

pub struct HttpState(pub Mutex<HashMap<String, Arc<HttpDl>>>);

fn http_state_for(state: &State<HttpState>, id: &str) -> Result<Arc<HttpDl>, String> {
    state
        .0
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| format!("download {id} not found"))
}

// ---------------------------------------------------------------------------
// folder / file pickers
// ---------------------------------------------------------------------------
#[tauri::command]
pub fn get_download_dir(state: State<DownloadDir>) -> String {
    state.get().to_string_lossy().into_owned()
}

#[tauri::command]
pub async fn pick_download_dir(app: AppHandle, state: State<'_, DownloadDir>) -> Result<String, String> {
    let current = state.get();
    let picked = bg(move || {
        Ok(app
            .dialog()
            .file()
            .set_directory(&current)
            .set_title("Choose download folder")
            .blocking_pick_folder()
            .and_then(|p| p.as_path().map(|p| p.to_path_buf())))
    })
    .await?;
    match picked {
        Some(dir) => {
            state.set(dir.clone());
            Ok(dir.to_string_lossy().into_owned())
        }
        None => Err("no folder chosen".into()),
    }
}

#[tauri::command]
pub async fn pick_torrent_file(app: AppHandle) -> Result<Option<String>, String> {
    let picked = bg(move || {
        Ok(app
            .dialog()
            .file()
            .add_filter("Torrent files", &["torrent"])
            .set_title("Choose a .torrent file")
            .blocking_pick_file()
            .and_then(|p| p.as_path().map(|p| p.to_path_buf())))
    })
    .await?;
    Ok(picked.map(|p| p.to_string_lossy().into_owned()))
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------
#[tauri::command]
pub async fn http_download(
    app: AppHandle,
    id: String,
    url: String,
    filename: Option<String>,
    referrer: Option<String>,
    cookie: Option<String>,
    dir: State<'_, DownloadDir>,
    http: State<'_, HttpState>,
) -> Result<String, String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("invalid url".into());
    }
    let flags = Arc::new(HttpDl {
        paused: AtomicBool::new(false),
        cancelled: AtomicBool::new(false),
    });
    http.0.lock().unwrap().insert(id.clone(), flags.clone());

    let opts = HttpOpts { filename, referrer, cookie };
    let out = http_download_inner(&app, &id, &url, &opts, &dir.get(), &flags).await;
    http.0.lock().unwrap().remove(&id);
    out
}

/// Extra request details, mainly from the Chrome extension: the real
/// filename, plus referrer/cookies so downloads behind a login work.
#[derive(Default)]
pub struct HttpOpts {
    pub filename: Option<String>,
    pub referrer: Option<String>,
    pub cookie: Option<String>,
}

/// Filename from a Content-Disposition header, if present.
fn disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("filename*=") {
            // RFC 5987: UTF-8''percent-encoded
            let v = v.trim_matches('"');
            let enc = v.rsplit('\'').next().unwrap_or(v);
            let decoded = percent_decode(enc);
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
        if let Some(v) = part.strip_prefix("filename=") {
            let v = v.trim_matches('"').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

async fn http_download_inner(
    app: &AppHandle,
    id: &str,
    url: &str,
    opts: &HttpOpts,
    dir: &PathBuf,
    flags: &HttpDl,
) -> Result<String, String> {
    // No total timeout: big files take longer than any fixed limit.
    // Only the connection itself is time-boxed.
    let client = reqwest::Client::builder()
        .user_agent("NEXORA-X/0.12.4 (https://github.com/Ashad-si/nexora-x)")
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.get(url);
    if let Some(r) = opts.referrer.as_deref().filter(|r| !r.is_empty()) {
        req = req.header(reqwest::header::REFERER, r);
    }
    if let Some(c) = opts.cookie.as_deref().filter(|c| !c.is_empty()) {
        req = req.header(reqwest::header::COOKIE, c);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    let total = resp.content_length().unwrap_or(0);
    // Filename: extension-provided, then Content-Disposition, then URL.
    let from_header = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|h| h.to_str().ok())
        .and_then(disposition_filename);
    let raw = opts
        .filename
        .clone()
        .filter(|f| !f.trim().is_empty())
        .or(from_header)
        .unwrap_or_else(|| {
            url.split('?')
                .next()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        });
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(safe_name(&raw));
    let mut f = tokio::fs::File::create(&path).await.map_err(|e| e.to_string())?;
    let (mut got, start, mut last) = (0u64, Instant::now(), Instant::now());
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if flags.cancelled.load(Ordering::SeqCst) {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err("download cancelled".into());
        }
        // Pausing holds the connection open and waits; a very long pause
        // may be cut off by the server, in which case the download errors
        // and can be re-added.
        while flags.paused.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if flags.cancelled.load(Ordering::SeqCst) {
                drop(f);
                let _ = std::fs::remove_file(&path);
                return Err("download cancelled".into());
            }
        }
        let c = chunk.map_err(|e| e.to_string())?;
        f.write_all(&c).await.map_err(|e| e.to_string())?;
        got += c.len() as u64;
        if last.elapsed() > Duration::from_millis(150) {
            last = Instant::now();
            let bps = got as f64 / start.elapsed().as_secs_f64().max(0.001);
            app.emit(
                "dl-progress",
                serde_json::json!({ "id": id, "got": got, "total": total, "bps": bps }),
            )
            .ok();
        }
    }
    Ok(path.display().to_string())
}

#[tauri::command]
pub fn http_pause(id: String, state: State<HttpState>) -> Result<(), String> {
    http_state_for(&state, &id)?.paused.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn http_resume(id: String, state: State<HttpState>) -> Result<(), String> {
    http_state_for(&state, &id)?.paused.store(false, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn http_cancel(id: String, state: State<HttpState>) -> Result<(), String> {
    http_state_for(&state, &id)?.cancelled.store(true, Ordering::SeqCst);
    Ok(())
}

// ---------------------------------------------------------------------------
// torrents
// ---------------------------------------------------------------------------
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentAdded {
    pub id: String,
    pub name: String,
}

fn dest_for(dir: &PathBuf, name: &str) -> PathBuf {
    dir.join(safe_name(name))
}

#[tauri::command]
pub async fn torrent_add(
    app: AppHandle,
    input: String,
    name: Option<String>,
    torrent: State<'_, TorrentState>,
    dir: State<'_, DownloadDir>,
) -> Result<TorrentAdded, String> {
    let input = input.trim().to_string();
    let engine = torrent.engine(&app).await?;
    let base = dir.get();
    if input.starts_with("magnet:?") {
        // The magnet's dn= is the display name websites embed; use it for
        // the row and the destination folder so magnets don't collide.
        let name = name
            .filter(|n| !n.trim().is_empty())
            .or_else(|| magnet_display_name(&input))
            .unwrap_or_else(|| "magnet download".into());
        let dest = dest_for(&base, &name);
        let id = engine.add_torrent(&name, &input, &dest).await?;
        return Ok(TorrentAdded { id, name });
    }
    if input.starts_with("https://") || input.starts_with("http://") {
        let fname = input
            .split('?')
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("torrent");
        let name = name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                fname
                    .trim_end_matches(".torrent")
                    .trim_end_matches(".b64")
                    .to_string()
            });
        let name = if name.is_empty() { "torrent download".into() } else { name };
        let bytes = fetch_torrent_bytes(&input).await?;
        let dest = dest_for(&base, &name);
        let id = engine.add_torrent_bytes(&name, &bytes, &dest).await?;
        return Ok(TorrentAdded { id, name });
    }
    Err("not a magnet link or .torrent URL".into())
}

#[tauri::command]
pub async fn torrent_add_file(
    app: AppHandle,
    path: String,
    torrent: State<'_, TorrentState>,
    dir: State<'_, DownloadDir>,
) -> Result<TorrentAdded, String> {
    let p = PathBuf::from(&path);
    if !path.to_lowercase().ends_with(".torrent") || !p.is_file() {
        return Err("not an existing .torrent file".into());
    }
    let name = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "torrent download".into());
    let bytes = bg(move || std::fs::read(&p).map_err(|e| e.to_string())).await?;
    let bytes = decode_torrent_bytes(&bytes)?;
    let engine = torrent.engine(&app).await?;
    let dest = dest_for(&dir.get(), &name);
    let id = engine.add_torrent_bytes(&name, &bytes, &dest).await?;
    Ok(TorrentAdded { id, name })
}

async fn started_engine(torrent: &State<'_, TorrentState>) -> Result<Arc<crate::torrent::LibrqbitEngine>, String> {
    torrent
        .engine_if_started()
        .await
        .ok_or_else(|| "torrent engine not started".to_string())
}

#[tauri::command]
pub async fn torrent_pause(id: String, torrent: State<'_, TorrentState>) -> Result<(), String> {
    started_engine(&torrent).await?.pause(&id).await
}

#[tauri::command]
pub async fn torrent_resume(id: String, torrent: State<'_, TorrentState>) -> Result<(), String> {
    started_engine(&torrent).await?.resume(&id).await
}

#[tauri::command]
pub async fn torrent_remove(
    id: String,
    delete_files: bool,
    torrent: State<'_, TorrentState>,
) -> Result<(), String> {
    started_engine(&torrent).await?.remove(&id, delete_files).await
}

#[tauri::command]
pub async fn torrent_list(torrent: State<'_, TorrentState>) -> Result<Vec<DownloadProgress>, String> {
    Ok(torrent.list_progress().await)
}

/// The dn= display name inside a magnet link, percent-decoded.
fn magnet_display_name(magnet: &str) -> Option<String> {
    let query = magnet.split('?').nth(1)?;
    for pair in query.split('&') {
        if let Some(v) = pair.strip_prefix("dn=") {
            let decoded = percent_decode(v);
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_dn_is_decoded() {
        let m = "magnet:?xt=urn:btih:ABC123&dn=Grand+Theft%20Auto%20IV&tr=udp%3A%2F%2Ftracker.example%3A1337";
        assert_eq!(magnet_display_name(m).as_deref(), Some("Grand Theft Auto IV"));
        assert_eq!(magnet_display_name("magnet:?xt=urn:btih:ABC123"), None);
    }
}
