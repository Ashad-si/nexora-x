//! Live CPU/RAM stats and latency probing.

use crate::util::bg;
use serde::Serialize;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::System;
use tauri::State;

pub struct Sys(pub Mutex<System>);

#[derive(Serialize)]
pub struct Stats {
    pub cpu: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
}

#[tauri::command]
pub fn get_stats(state: State<Sys>) -> Stats {
    let mut sys = state.0.lock().unwrap();
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    let gb = 1024.0 * 1024.0 * 1024.0;
    Stats {
        cpu: sys.global_cpu_usage(),
        ram_used_gb: sys.used_memory() as f32 / gb,
        ram_total_gb: sys.total_memory() as f32 / gb,
    }
}

/// Latency = time to open a TCP connection to 1.1.1.1:443.
#[tauri::command]
pub async fn ping_ms() -> Result<u32, String> {
    bg(|| {
        let addr = ("1.1.1.1", 443)
            .to_socket_addrs()
            .map_err(|e| e.to_string())?
            .next()
            .ok_or("no address")?;
        let t = Instant::now();
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| e.to_string())?;
        Ok(t.elapsed().as_millis() as u32)
    })
    .await
}
