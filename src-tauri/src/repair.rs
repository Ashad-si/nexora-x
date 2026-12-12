//! Repair & Runtimes: Windows system-file repair (SFC / DISM) and the
//! common runtimes games and apps expect to already be installed.
//!
//! Repairs open a real CMD window and run there, exactly like running
//! them natively in Windows — the user watches the genuine progress and
//! result in the console. Runtimes download the official installer from
//! Microsoft (always the latest version), then open the setup so the
//! user installs it themselves. Download progress streams to the UI on
//! the `repair-progress` event ({ id, line, done, ok }).

use serde::Serialize;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter};

static RUNTIME_BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize)]
struct RepairProgress {
    id: String,
    line: String,
    done: bool,
    ok: bool,
    /// Download percentage 0–100 (0 when unknown / not downloading).
    pct: u64,
    /// Downloaded so far, in MB.
    mb: f64,
    /// Live download speed in Mbps.
    mbps: f64,
    /// True when the user cancelled the download.
    cancelled: bool,
}

fn emit(app: &AppHandle, id: &str, line: &str, done: bool, ok: bool) {
    emit_full(app, id, line, done, ok, 0, 0.0, 0.0, false);
}

#[allow(clippy::too_many_arguments)]
fn emit_full(
    app: &AppHandle,
    id: &str,
    line: &str,
    done: bool,
    ok: bool,
    pct: u64,
    mb: f64,
    mbps: f64,
    cancelled: bool,
) {
    let _ = app.emit(
        "repair-progress",
        RepairProgress {
            id: id.to_string(),
            line: line.to_string(),
            done,
            ok,
            pct,
            mb,
            mbps,
            cancelled,
        },
    );
}

/// Set by `runtime_cancel`; the download loop checks it per chunk.
static RUNTIME_CANCEL: AtomicBool = AtomicBool::new(false);

/// The repair commands, allow-listed by id: the line typed into CMD.
fn repair_command_line(id: &str) -> Option<&'static str> {
    match id {
        "sfc" => Some("sfc /scannow"),
        "dism_check" => Some("DISM /Online /Cleanup-Image /CheckHealth"),
        "dism_scan" => Some("DISM /Online /Cleanup-Image /ScanHealth"),
        "dism_restore" => Some("DISM /Online /Cleanup-Image /RestoreHealth"),
        _ => None,
    }
}

/// Open a CMD window and run the repair in it, like Windows natively.
/// `/k` keeps the window open after the repair so the result stays
/// readable. The app already runs as administrator, so CMD inherits it.
#[tauri::command]
pub async fn repair_run(id: String) -> Result<bool, String> {
    let line = repair_command_line(&id).ok_or("unknown repair")?;
    crate::util::bg(move || {
        let mut cmd = std::process::Command::new("cmd.exe");
        cmd.args(["/k", line]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE
        }
        cmd.spawn().map_err(|e| e.to_string())?;
        Ok(true)
    })
    .await
}

/// The runtime installers, allow-listed by id: (official URL, file name).
/// aka.ms links always serve the latest build from Microsoft.
fn runtime_installer(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "vcredist_x64" => Some((
            "https://aka.ms/vs/17/release/vc_redist.x64.exe",
            "VC_redist.x64.exe",
        )),
        "vcredist_x86" => Some((
            "https://aka.ms/vs/17/release/vc_redist.x86.exe",
            "VC_redist.x86.exe",
        )),
        "dotnet8" => Some((
            "https://aka.ms/dotnet/8.0/windowsdesktop-runtime-win-x64.exe",
            "windowsdesktop-runtime-win-x64.exe",
        )),
        "directx" => Some((
            "https://download.microsoft.com/download/1/7/1/1718CCC4-6315-4D8E-9543-8E28A4E18C4C/dxwebsetup.exe",
            "dxwebsetup.exe",
        )),
        _ => None,
    }
}

fn runtime_dest(file_name: &str) -> std::path::PathBuf {
    crate::util::default_download_dir()
        .join("NEXORA X Runtimes")
        .join(file_name)
}

/// Step 1: download a runtime installer from Microsoft (latest version)
/// with a live progress bar. The setup is NOT opened yet — the UI shows
/// an Install button when this finishes. Cancellable via runtime_cancel.
#[tauri::command]
pub async fn runtime_download(app: AppHandle, id: String) -> Result<String, String> {
    let (url, file_name) = runtime_installer(&id).ok_or("unknown runtime")?;
    if RUNTIME_BUSY.swap(true, Ordering::SeqCst) {
        return Err("a runtime download is already running".into());
    }
    RUNTIME_CANCEL.store(false, Ordering::SeqCst);
    let result = download_runtime(&app, &id, url, file_name).await;
    RUNTIME_BUSY.store(false, Ordering::SeqCst);
    result
}

/// Cancel the runtime download in progress; the partial file is deleted.
#[tauri::command]
pub fn runtime_cancel() {
    RUNTIME_CANCEL.store(true, Ordering::SeqCst);
}

/// Step 2: open the downloaded setup so the user installs it manually.
#[tauri::command]
pub async fn runtime_open_setup(id: String) -> Result<String, String> {
    let (_, file_name) = runtime_installer(&id).ok_or("unknown runtime")?;
    let dest = runtime_dest(file_name);
    if !dest.is_file() {
        return Err("setup not downloaded yet — press Download first".into());
    }
    std::process::Command::new(&dest)
        .spawn()
        .map_err(|e| format!("could not open the setup: {e}"))?;
    Ok(dest.to_string_lossy().into_owned())
}

async fn download_runtime(
    app: &AppHandle,
    id: &str,
    url: &str,
    file_name: &str,
) -> Result<String, String> {
    let dest = runtime_dest(file_name);
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    emit(app, id, &format!("Downloading {file_name} from Microsoft…"), false, false);
    let client = crate::util::http_client()?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download failed: HTTP {}", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
    let mut downloaded: u64 = 0;
    let started = std::time::Instant::now();
    let mut last_emit = std::time::Instant::now();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if RUNTIME_CANCEL.load(Ordering::SeqCst) {
            drop(file);
            let _ = std::fs::remove_file(&dest);
            emit_full(app, id, "Download cancelled.", true, false, 0, 0.0, 0.0, true);
            return Err("cancelled".into());
        }
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        downloaded += chunk.len() as u64;
        if last_emit.elapsed() >= std::time::Duration::from_millis(250) {
            last_emit = std::time::Instant::now();
            let pct = if total > 0 { downloaded * 100 / total } else { 0 };
            let secs = started.elapsed().as_secs_f64().max(0.001);
            let mbps = downloaded as f64 * 8.0 / secs / 1_000_000.0;
            emit_full(
                app,
                id,
                &format!("Downloading {file_name}…"),
                false,
                false,
                pct,
                downloaded as f64 / 1_048_576.0,
                mbps,
                false,
            );
        }
    }
    drop(file);
    let secs = started.elapsed().as_secs_f64().max(0.001);
    emit_full(
        app,
        id,
        &format!(
            "Downloaded to {}. Press Install to open the setup.",
            dest.display()
        ),
        true,
        true,
        100,
        downloaded as f64 / 1_048_576.0,
        downloaded as f64 * 8.0 / secs / 1_000_000.0,
        false,
    );
    Ok(dest.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_ids_are_allow_listed() {
        assert_eq!(repair_command_line("sfc"), Some("sfc /scannow"));
        assert_eq!(
            repair_command_line("dism_restore"),
            Some("DISM /Online /Cleanup-Image /RestoreHealth")
        );
        assert!(repair_command_line("format_c").is_none());
        assert!(repair_command_line("").is_none());
    }

    #[test]
    fn runtime_ids_are_allow_listed() {
        for id in ["vcredist_x64", "vcredist_x86", "dotnet8", "directx"] {
            let (url, file) = runtime_installer(id).unwrap();
            assert!(url.starts_with("https://"), "{id} url");
            assert!(file.ends_with(".exe"), "{id} file");
        }
        assert!(runtime_installer("chrome").is_none());
    }
}
