//! Internet speed test (download / upload / ping), Ookla-style.
//!
//! Uses Cloudflare's public speed-test endpoints, which are built for
//! exactly this: `speed.cloudflare.com/__down` streams bytes down and
//! `/__up` accepts a POST body. No API key, no account. Each phase runs
//! for a fixed time window and the throughput is bytes / elapsed.
//! Progress is emitted on the `speed-progress` event so the UI can show
//! live numbers; the command resolves with the final result.

use serde::Serialize;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const DOWN_URL: &str = "https://speed.cloudflare.com/__down?bytes=100000000";
const UP_URL: &str = "https://speed.cloudflare.com/__up";
const PHASE_SECS: u64 = 6;
const UP_CHUNK: usize = 5 * 1024 * 1024;

#[derive(Clone, Serialize)]
pub struct SpeedResult {
    pub download_mbps: f64,
    pub upload_mbps: f64,
    pub ping_ms: f64,
    pub jitter_ms: f64,
}

#[derive(Clone, Serialize)]
struct SpeedProgress {
    phase: String,
    mbps: f64,
    done: bool,
}

fn mbps(bytes: u64, start: Instant) -> f64 {
    bytes as f64 * 8.0 / start.elapsed().as_secs_f64().max(0.001) / 1_000_000.0
}

fn emit(app: &AppHandle, phase: &str, value: f64, done: bool) {
    let _ = app.emit(
        "speed-progress",
        SpeedProgress {
            phase: phase.to_string(),
            mbps: value,
            done,
        },
    );
}

fn speed_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("NEXORA-X/0.5.0 (https://github.com/Ashad-si/nexora-x)")
        .build()
        .map_err(|e| e.to_string())
}

/// Ping = mean of 5 TCP connects to the speed-test host; jitter = mean
/// absolute difference between consecutive samples.
async fn ping_phase() -> (f64, f64) {
    let mut samples: Vec<f64> = vec![];
    if let Ok(mut addrs) = tokio::net::lookup_host("speed.cloudflare.com:443").await {
        if let Some(addr) = addrs.next() {
            for _ in 0..5 {
                let t = Instant::now();
                let ok = matches!(
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        tokio::net::TcpStream::connect(addr)
                    )
                    .await,
                    Ok(Ok(_))
                );
                if ok {
                    samples.push(t.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
    }
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let ping = samples.iter().sum::<f64>() / samples.len() as f64;
    let jitter = if samples.len() > 1 {
        samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (samples.len() - 1) as f64
    } else {
        0.0
    };
    (ping, jitter)
}

async fn download_phase(client: &reqwest::Client, app: &AppHandle) -> Result<f64, String> {
    let mut resp = client
        .get(DOWN_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| format!("download request failed: {e}"))?;
    let start = Instant::now();
    let deadline = start + Duration::from_secs(PHASE_SECS);
    let mut bytes: u64 = 0;
    let mut last_emit = Instant::now();
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                bytes += chunk.len() as u64;
                if last_emit.elapsed() >= Duration::from_millis(500) {
                    last_emit = Instant::now();
                    emit(app, "download", mbps(bytes, start), false);
                }
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return Err(e.to_string()),
            // A stall after data started flowing just ends the phase; a
            // stall before a single byte arrived is a failure, not 0 Mbps.
            Err(_) => {
                if bytes == 0 {
                    return Err(
                        "download timed out before any data arrived — check your connection and try again"
                            .into(),
                    );
                }
                break;
            }
        }
    }
    if bytes == 0 {
        return Err(
            "download returned no data — the speed-test server sent an empty response".into(),
        );
    }
    Ok(mbps(bytes, start))
}

async fn upload_phase(client: &reqwest::Client, app: &AppHandle) -> Result<f64, String> {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(PHASE_SECS);
    let mut bytes: u64 = 0;
    let mut last_emit = Instant::now();
    while Instant::now() < deadline {
        let body = vec![0u8; UP_CHUNK];
        client
            .post(UP_URL)
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        bytes += UP_CHUNK as u64;
        if last_emit.elapsed() >= Duration::from_millis(500) {
            last_emit = Instant::now();
            emit(app, "upload", mbps(bytes, start), false);
        }
    }
    Ok(mbps(bytes, start))
}

#[tauri::command]
pub async fn speed_test(app: AppHandle) -> Result<SpeedResult, String> {
    let client = speed_client()?;
    let (ping_ms, jitter_ms) = ping_phase().await;
    emit(&app, "ping", ping_ms, true);
    let download_mbps = download_phase(&client, &app).await?;
    emit(&app, "download", download_mbps, true);
    let upload_mbps = upload_phase(&client, &app).await?;
    emit(&app, "upload", upload_mbps, true);
    Ok(SpeedResult {
        download_mbps,
        upload_mbps,
        ping_ms,
        jitter_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mbps_converts_bytes_over_time() {
        let start = Instant::now() - Duration::from_secs(8);
        // 10 MB in 8 s = 10 Mbps.
        assert!((mbps(10_000_000, start) - 10.0).abs() < 0.01);
    }
}
