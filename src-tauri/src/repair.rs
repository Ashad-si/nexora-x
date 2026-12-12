//! Repair & Runtimes: Windows system-file repair (SFC / DISM) and the
//! common runtimes games and apps expect to already be installed.
//!
//! Repairs stream their output to the UI on the `repair-progress` event
//! ({ id, line, done, ok }) because SFC and DISM take minutes — the user
//! sees live progress instead of a frozen button. Only one repair runs
//! at a time. Runtime installs go through winget, the same route the App
//! Installer uses, with an allow-list of package ids.

use crate::util::{bg, run};
use serde::Serialize;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter};

static REPAIR_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize)]
struct RepairProgress {
    id: String,
    line: String,
    done: bool,
    ok: bool,
}

fn emit(app: &AppHandle, id: &str, line: &str, done: bool, ok: bool) {
    let _ = app.emit(
        "repair-progress",
        RepairProgress {
            id: id.to_string(),
            line: line.to_string(),
            done,
            ok,
        },
    );
}

/// The repair commands, allow-listed by id.
fn repair_command(id: &str) -> Option<(&'static str, &'static [&'static str])> {
    match id {
        "sfc" => Some(("sfc", &["/scannow"])),
        "dism_check" => Some(("DISM", &["/Online", "/Cleanup-Image", "/CheckHealth"])),
        "dism_scan" => Some(("DISM", &["/Online", "/Cleanup-Image", "/ScanHealth"])),
        "dism_restore" => Some(("DISM", &["/Online", "/Cleanup-Image", "/RestoreHealth"])),
        _ => None,
    }
}

/// Run a repair (SFC / DISM), streaming output lines to the UI.
/// Resolves when the repair finishes; `ok` in the final event and the
/// return value say whether it succeeded.
#[tauri::command]
pub async fn repair_run(app: AppHandle, id: String) -> Result<bool, String> {
    let (cmd, args) = repair_command(&id).ok_or("unknown repair")?;
    if REPAIR_RUNNING.swap(true, Ordering::SeqCst) {
        return Err("a repair is already running".into());
    }
    let result = bg(move || {
        let mut command = std::process::Command::new(cmd);
        command
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().map_err(|e| e.to_string())?;

        // SFC/DISM print progress with carriage returns; split the byte
        // stream on both \r and \n so each update becomes one line.
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let app2 = app.clone();
        let id2 = id.clone();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        while let Some(pos) =
                            pending.iter().position(|b| *b == b'\n' || *b == b'\r')
                        {
                            let line: Vec<u8> = pending.drain(..=pos).collect();
                            let text = String::from_utf8_lossy(&line).trim().to_string();
                            if !text.is_empty() {
                                emit(&app2, &id2, &text, false, false);
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let text = String::from_utf8_lossy(&pending).trim().to_string();
            if !text.is_empty() {
                emit(&app2, &id2, &text, false, false);
            }
        });

        let status = child.wait().map_err(|e| e.to_string())?;
        let _ = reader.join();
        let ok = status.success();
        emit(
            &app,
            &id,
            if ok { "Done." } else { "Finished with errors — see the output above." },
            true,
            ok,
        );
        Ok(ok)
    })
    .await;
    REPAIR_RUNNING.store(false, Ordering::SeqCst);
    result
}

/// The runtime installs, allow-listed by id -> winget package id.
fn runtime_package(id: &str) -> Option<&'static str> {
    match id {
        "vcredist_x64" => Some("Microsoft.VCRedist.2015+.x64"),
        "vcredist_x86" => Some("Microsoft.VCRedist.2015+.x86"),
        "dotnet8" => Some("Microsoft.DotNet.DesktopRuntime.8"),
        "directx" => Some("Microsoft.DirectX"),
        _ => None,
    }
}

/// Install one runtime via winget (silent, agreements accepted).
#[tauri::command]
pub async fn runtime_install(id: String) -> Result<String, String> {
    let package = runtime_package(&id).ok_or("unknown runtime")?;
    bg(move || {
        run(
            "winget",
            &[
                "install",
                "--id",
                package,
                "-e",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
            ],
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_ids_are_allow_listed() {
        for id in ["sfc", "dism_check", "dism_scan", "dism_restore"] {
            assert!(repair_command(id).is_some(), "{id}");
        }
        assert!(repair_command("format_c").is_none());
        assert!(repair_command("").is_none());
    }

    #[test]
    fn runtime_ids_are_allow_listed() {
        assert_eq!(runtime_package("vcredist_x64"), Some("Microsoft.VCRedist.2015+.x64"));
        assert_eq!(runtime_package("vcredist_x86"), Some("Microsoft.VCRedist.2015+.x86"));
        assert_eq!(runtime_package("dotnet8"), Some("Microsoft.DotNet.DesktopRuntime.8"));
        assert_eq!(runtime_package("directx"), Some("Microsoft.DirectX"));
        assert!(runtime_package("chrome").is_none());
    }
}
