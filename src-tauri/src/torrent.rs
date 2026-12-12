//! Torrent engine: a thin wrapper around librqbit 9.
//!
//! The downloader is generic — the user supplies a magnet link, a .torrent
//! URL or a local .torrent file. There is no catalog and no pre-filled
//! links. Behaviour the engine guarantees:
//! - resume after restart (librqbit persists session state in `session_dir`)
//! - piece hashes verified on completion (librqbit does this natively)
//! - dead torrents: no peers for `DEAD_TORRENT_TIMEOUT` while 0 bytes have
//!   arrived is reported as an error, not left spinning forever
//! - progress is emitted on the `dl-progress` event once a second

use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

/// No peers and no bytes for this long means the torrent is dead.
pub const DEAD_TORRENT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum DownloadStatus {
    Downloading,
    Paused,
    Seeding,
    Complete,
    Error,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    /// The librqbit torrent id.
    pub id: String,
    pub name: String,
    /// Where the torrent files are being written.
    pub dest: String,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    /// Current download speed in bytes/second.
    pub speed_bps: u64,
    /// Estimated seconds remaining, if known.
    pub eta_seconds: Option<u64>,
    pub peers: u32,
    pub status: DownloadStatus,
    pub error: Option<String>,
    pub source: String,
}

impl DownloadProgress {
    pub fn percent(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.downloaded_bytes as f64 / self.total_bytes as f64) * 100.0
        }
    }
}


/// Thin state kept next to each librqbit handle so we can detect dead
/// torrents.
struct TorrentRecord {
    name: String,
    dest: PathBuf,
    added_at: Instant,
    last_peer_seen: Option<Instant>,
    handle: std::sync::Arc<librqbit::ManagedTorrent>,
}

pub struct LibrqbitEngine {
    session: std::sync::Arc<librqbit::Session>,
    torrents: Mutex<HashMap<String, TorrentRecord>>,
}

impl LibrqbitEngine {
    /// Create the session. `session_dir` is where librqbit persists resume
    /// state (JSON persistence), so downloads survive an app restart. It is
    /// also the session's default output folder; per-torrent output folders
    /// override it in `add`.
    pub async fn new(session_dir: PathBuf) -> Result<Self, String> {
        let _ = std::fs::create_dir_all(&session_dir);
        let mut opts = librqbit::SessionOptions::default();
        opts.persistence = Some(librqbit::SessionPersistenceConfig::Json {
            folder: Some(session_dir.clone()),
        });
        // Fallback public trackers: many magnets copied from websites
        // carry no tracker list, and DHT alone can take minutes to find
        // peers. These well-known trackers make magnets catch fast.
        for t in [
            "udp://tracker.opentrackr.org:1337/announce",
            "udp://open.stealth.si:80/announce",
            "udp://tracker.torrent.eu.org:451/announce",
            "udp://tracker.bittor.pw:1337/announce",
            "udp://public.popcorn-tracker.org:6969/announce",
            "udp://tracker.dler.org:6969/announce",
            "udp://exodus.desync.com:6969/announce",
            "udp://open.demonii.com:1337/announce",
        ] {
            if let Ok(u) = t.parse() {
                opts.trackers.insert(u);
            }
        }
        // DHT state persistence is off: PersistentDht::create hard-fails
        // session startup on some PCs ("error initializing persistent
        // DHT"), which killed every magnet. DHT itself still works —
        // it just re-bootstraps on each launch.
        if let Some(dht) = opts.dht.as_mut() {
            dht.persistence = None;
        }
        let session = match librqbit::Session::new_with_opts(session_dir.clone(), opts).await {
            Ok(s) => s,
            Err(first) => {
                // Never let a session quirk kill magnets entirely: retry
                // with DHT off (trackers still find peers).
                let mut opts = librqbit::SessionOptions::default();
                opts.persistence = Some(librqbit::SessionPersistenceConfig::Json {
                    folder: Some(session_dir.clone()),
                });
                opts.dht = None;
                librqbit::Session::new_with_opts(session_dir, opts)
                    .await
                    .map_err(|e| format!("torrent engine failed to start: {first} / {e}"))?
            }
        };
        Ok(Self {
            session,
            torrents: Mutex::new(HashMap::new()),
        })
    }

    /// Shared add path: hand the torrent to the session, register the
    /// handle in the record map, and return its id.
    async fn add(&self, name: &str, add: librqbit::AddTorrent<'_>, dest: &Path) -> Result<String, String> {
        let _ = std::fs::create_dir_all(dest);
        // `overwrite` must be on so an interrupted download can resume and
        // seed over the files already on disk.
        let options = librqbit::AddTorrentOptions {
            output_folder: Some(dest.to_string_lossy().into_owned()),
            overwrite: true,
            ..Default::default()
        };
        let response = self
            .session
            .add_torrent(add, Some(options))
            .await
            .map_err(|e| e.to_string())?;
        let handle = response
            .into_handle()
            .ok_or_else(|| "torrent was added in list-only mode, no handle returned".to_string())?;
        let id = handle.id().to_string();
        let mut torrents = self.torrents.lock().unwrap();
        torrents.insert(
            id.clone(),
            TorrentRecord {
                name: name.to_string(),
                dest: dest.to_path_buf(),
                added_at: Instant::now(),
                last_peer_seen: None,
                handle,
            },
        );
        Ok(id)
    }

    /// Add a torrent from a magnet link.
    pub async fn add_torrent(&self, name: &str, magnet: &str, dest: &Path) -> Result<String, String> {
        // `AddTorrent::from_url` accepts magnet links (and bare info-hashes);
        // it validates the magnet and returns an error for a malformed one.
        self.add(name, librqbit::AddTorrent::from_url(magnet), dest).await
    }

    /// Add a torrent from raw .torrent file bytes.
    pub async fn add_torrent_bytes(&self, name: &str, bytes: &[u8], dest: &Path) -> Result<String, String> {
        self.add(name, librqbit::AddTorrent::from_bytes(bytes.to_vec()), dest).await
    }

    pub async fn pause(&self, id: &str) -> Result<(), String> {
        let handle = {
            let torrents = self.torrents.lock().unwrap();
            torrents
                .get(id)
                .map(|r| r.handle.clone())
                .ok_or_else(|| format!("download {id} not found"))?
        };
        // Pause/resume live on the Session in librqbit 9 (the handle's own
        // pause is crate-private).
        self.session.pause(&handle).await.map_err(|e| e.to_string())
    }

    pub async fn resume(&self, id: &str) -> Result<(), String> {
        let handle = {
            let torrents = self.torrents.lock().unwrap();
            torrents
                .get(id)
                .map(|r| r.handle.clone())
                .ok_or_else(|| format!("download {id} not found"))?
        };
        self.session.unpause(&handle).await.map_err(|e| e.to_string())
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> Result<(), String> {
        let record = {
            let mut torrents = self.torrents.lock().unwrap();
            torrents
                .remove(id)
                .ok_or_else(|| format!("download {id} not found"))?
        };
        self.session
            .delete(
                librqbit::api::TorrentIdOrHash::Id(record.handle.id()),
                delete_files,
            )
            .await
            .map_err(|e| e.to_string())?;
        if delete_files {
            let _ = std::fs::remove_dir_all(&record.dest);
        }
        Ok(())
    }

    pub fn list_progress(&self) -> Vec<DownloadProgress> {
        let mut torrents = self.torrents.lock().unwrap();
        let mut out = Vec::new();
        for (id, record) in torrents.iter_mut() {
            // In librqbit 9, totals live on TorrentStats itself; the live
            // stats only carry speed and a peer snapshot.
            let stats = record.handle.stats();
            let downloaded = stats.progress_bytes;
            let total = stats.total_bytes;
            let (speed, peers) = match stats.live.as_ref() {
                Some(live) => (
                    live.download_speed.as_bytes(),
                    live.snapshot.peer_stats.live,
                ),
                None => (0, 0),
            };
            if peers > 0 {
                record.last_peer_seen = Some(Instant::now());
            }
            let dead = downloaded == 0
                && peers == 0
                && record.added_at.elapsed() > DEAD_TORRENT_TIMEOUT
                && record
                    .last_peer_seen
                    .map(|t| t.elapsed() > DEAD_TORRENT_TIMEOUT)
                    .unwrap_or(true);
            let status = if dead || stats.error.is_some() {
                DownloadStatus::Error
            } else if stats.finished {
                DownloadStatus::Complete
            } else if record.handle.is_paused() {
                DownloadStatus::Paused
            } else if downloaded > 0 && downloaded >= total && total > 0 {
                DownloadStatus::Seeding
            } else {
                DownloadStatus::Downloading
            };
            let eta = if speed > 0 && total > downloaded {
                Some((total - downloaded) / speed)
            } else {
                None
            };
            out.push(DownloadProgress {
                id: id.clone(),
                // Once metadata arrives the torrent knows its real name.
                name: record.handle.name().unwrap_or_else(|| record.name.clone()),
                dest: record.dest.to_string_lossy().into_owned(),
                total_bytes: total,
                downloaded_bytes: downloaded,
                speed_bps: speed,
                eta_seconds: eta,
                peers,
                error: if dead {
                    Some("No peers found — this torrent may be dead. Try again later.".into())
                } else {
                    stats.error.clone()
                },
                status,
                source: "torrent".into(),
            });
        }
        out
    }
}

/// Lazily-created session, held in app state. The engine starts on the
/// first torrent command so a user who never downloads torrents never pays
/// for the session; a 1-second progress emitter is spawned once alongside.
pub struct TorrentState {
    engine: tokio::sync::Mutex<Option<std::sync::Arc<LibrqbitEngine>>>,
    session_dir: PathBuf,
    emitter_started: AtomicBool,
}

impl TorrentState {
    pub fn new(session_dir: PathBuf) -> Self {
        Self {
            engine: tokio::sync::Mutex::new(None),
            session_dir,
            emitter_started: AtomicBool::new(false),
        }
    }

    pub async fn engine(&self, app: &AppHandle) -> Result<std::sync::Arc<LibrqbitEngine>, String> {
        let mut slot = self.engine.lock().await;
        if let Some(e) = slot.as_ref() {
            return Ok(e.clone());
        }
        let engine = std::sync::Arc::new(LibrqbitEngine::new(self.session_dir.clone()).await?);
        *slot = Some(engine.clone());
        if !self.emitter_started.swap(true, Ordering::SeqCst) {
            let app2 = app.clone();
            let engine2 = engine.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    for p in engine2.list_progress() {
                        let _ = app2.emit(
                            "dl-progress",
                            json!({"id": p.id, "got": p.downloaded_bytes, "total": p.total_bytes, "bps": p.speed_bps,
                                   "peers": p.peers, "status": p.status, "error": p.error, "name": p.name, "eta": p.eta_seconds}),
                        );
                    }
                }
            });
        }
        Ok(engine)
    }

    /// The engine if it was already started, without starting it.
    /// Pause/resume/remove/list use this — they must not boot the session
    /// just to report that there is nothing to pause.
    pub async fn engine_if_started(&self) -> Option<std::sync::Arc<LibrqbitEngine>> {
        self.engine.lock().await.clone()
    }

    /// Progress without starting the engine (empty until the first torrent).
    pub async fn list_progress(&self) -> Vec<DownloadProgress> {
        if let Some(e) = self.engine.lock().await.as_ref() {
            e.list_progress()
        } else {
            Vec::new()
        }
    }
}

/// Fetch a .torrent file from a URL. The body may be raw .torrent bytes
/// (starts with `d`, the bencoded dict) or base64 text of those bytes
/// (the form some panels publish, e.g. `<id>.torrent.b64`).
pub async fn fetch_torrent_bytes(url: &str) -> Result<Vec<u8>, String> {
    let bytes = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("NEXORA X/0.1.0")
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?
        .to_vec();
    decode_torrent_bytes(&bytes)
}

/// Accept raw .torrent bytes, or base64 text of them.
pub fn decode_torrent_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if !bytes.is_empty() && bytes[0] == b'd' {
        return Ok(bytes.to_vec());
    }
    let text = String::from_utf8_lossy(bytes);
    decode_torrent_b64(&text)
}

/// Decode the base64 text of a published .torrent file into raw .torrent
/// bytes. Whitespace (line breaks the publisher may have added) is
/// stripped first; the result must be non-empty and start with `d`, the
/// bencoded dictionary that every .torrent file is.
pub fn decode_torrent_b64(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err("torrent file is empty — expected base64-encoded .torrent data".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&compact)
        .map_err(|e| format!("invalid base64 in torrent file: {e}"))?;
    if bytes.is_empty() || bytes[0] != b'd' {
        return Err(
            "decoded bytes are not a .torrent file (expected bencoded data starting with 'd')"
                .into(),
        );
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_torrent_b64_round_trips() {
        use base64::Engine;
        let raw = b"d8:announce4:test4:infod6:lengthi12345e4:name4:testee";
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        assert_eq!(decode_torrent_b64(&b64).unwrap(), raw);
    }

    #[test]
    fn decode_torrent_bytes_accepts_raw_and_b64() {
        use base64::Engine;
        let raw = b"d8:announce4:test4:infod6:lengthi12345e4:name4:testee";
        assert_eq!(decode_torrent_bytes(raw).unwrap(), raw);
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        assert_eq!(decode_torrent_bytes(b64.as_bytes()).unwrap(), raw);
    }

    #[test]
    fn decode_torrent_b64_rejects_garbage() {
        assert!(decode_torrent_b64("!!!not-base64!!!").is_err());
        assert!(decode_torrent_b64("").is_err());
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"hello world");
        assert!(decode_torrent_b64(&b64).is_err());
    }

    #[test]
    fn progress_percent() {
        let p = DownloadProgress {
            id: "1".into(),
            name: "T".into(),
            dest: "C:\\Dl\\T".into(),
            total_bytes: 200,
            downloaded_bytes: 50,
            speed_bps: 0,
            eta_seconds: None,
            peers: 0,
            status: DownloadStatus::Downloading,
            error: None,
            source: "torrent".into(),
        };
        assert!((p.percent() - 25.0).abs() < 0.001);
    }
}
