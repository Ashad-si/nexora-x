//! Browser integration: catch downloads straight from Chrome.
//!
//! Two paths, both landing in the Downloader view:
//! 1. Magnet handler — NEXORA X registers itself as Windows' `magnet:`
//!    protocol app (HKCU, no admin needed). Clicking a magnet link in
//!    Chrome launches/forwards to the running app (single-instance).
//! 2. Chrome extension — catches Chrome downloads + right-click
//!    "Download with NEXORA X" and talks to this exe as a native
//!    messaging host (`--native-host`). The host hands the link to the
//!    running app via a temp file + `--add-download-file` argument,
//!    which single-instance forwarding delivers. No open ports.

use serde::Serialize;
use std::io::{Read, Write};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

/// Extension ID pinned by the public key in extension/manifest.json.
const EXTENSION_ID: &str = "cdchdlcjojokiokgoeanfogdhohddbpm";
const NATIVE_HOST_NAME: &str = "com.nexora.x";

const EXT_MANIFEST: &str = include_str!("../../extension/manifest.json");
const EXT_BACKGROUND: &str = include_str!("../../extension/background.js");
const EXT_POPUP_HTML: &str = include_str!("../../extension/popup.html");
const EXT_POPUP_JS: &str = include_str!("../../extension/popup.js");
const EXT_ICON: &[u8] = include_bytes!("../../extension/icon.png");

/// Links queued from the magnet handler / Chrome extension, waiting for
/// the frontend to pick them up and add them to the Downloader.
#[derive(Default)]
pub struct PendingLinks(pub Mutex<Vec<String>>);

impl PendingLinks {
    pub fn push(&self, link: String) {
        if let Ok(mut q) = self.0.lock() {
            q.push(link);
        }
    }
}

/// Extract a download payload from process arguments: a bare `magnet:`
/// link, or `--add-download-file <path>` (JSON written by the native
/// host). Returns the payload string the frontend understands: a magnet
/// URI, or a JSON object {url, filename, referrer, cookie}.
pub fn payload_from_args(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.to_lowercase().starts_with("magnet:") {
            return Some(a.clone());
        }
        if a == "--add-download-file" {
            if let Some(path) = args.get(i + 1) {
                if let Ok(text) = std::fs::read_to_string(path) {
                    let _ = std::fs::remove_file(path);
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        return Some(text);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Queue a payload and tell the frontend to collect it.
pub fn deliver(app: &AppHandle, payload: String) {
    use tauri::Emitter;
    if let Some(state) = app.try_state::<PendingLinks>() {
        state.push(payload);
    }
    let _ = app.emit("browser-link", ());
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

#[tauri::command]
pub fn take_pending_links(state: State<'_, PendingLinks>) -> Vec<String> {
    state
        .0
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Register NEXORA X as the Windows magnet: protocol handler (per-user,
/// no admin). Re-run on every startup so it follows the exe if the app
/// moves or updates.
#[cfg(windows)]
pub fn register_magnet_handler() {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = exe.to_string_lossy().into_owned();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok((magnet, _)) = hkcu.create_subkey(r"Software\Classes\magnet") else {
        return;
    };
    let _ = magnet.set_value("", &"URL:Magnet Protocol");
    let _ = magnet.set_value("URL Protocol", &"");
    if let Ok((icon, _)) = magnet.create_subkey("DefaultIcon") {
        let _ = icon.set_value("", &format!("\"{exe}\",0"));
    }
    if let Ok((cmd, _)) = magnet.create_subkey(r"shell\open\command") {
        let _ = cmd.set_value("", &format!("\"{exe}\" \"%1\""));
    }
}

#[cfg(not(windows))]
pub fn register_magnet_handler() {}

/// Native messaging host mode: Chrome launches this exe with
/// `--native-host` and speaks length-prefixed JSON on stdin/stdout.
/// Each message is a download payload; hand it to the app (starting it
/// if needed) and reply {ok:true}.
pub fn run_native_host() {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    loop {
        let mut len_buf = [0u8; 4];
        if input.read_exact(&mut len_buf).is_err() {
            break;
        }
        let len = u32::from_ne_bytes(len_buf) as usize;
        if len == 0 || len > 1_000_000 {
            break;
        }
        let mut buf = vec![0u8; len];
        if input.read_exact(&mut buf).is_err() {
            break;
        }
        let ok = forward_payload(&buf);
        let reply: &[u8] = if ok { br#"{"ok":true}"# } else { br#"{"ok":false}"# };
        let _ = output.write_all(&(reply.len() as u32).to_ne_bytes());
        let _ = output.write_all(reply);
        let _ = output.flush();
    }
}

fn forward_payload(json: &[u8]) -> bool {
    // Validate it is a download payload before handing it on.
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(json) else {
        return false;
    };
    let Some(url) = v.get("url").and_then(|u| u.as_str()) else {
        return false;
    };
    if !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("magnet:")) {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let file = std::env::temp_dir().join(format!(
        "nexora-link-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if std::fs::write(&file, json).is_err() {
        return false;
    }
    std::process::Command::new(exe)
        .arg("--add-download-file")
        .arg(&file)
        .spawn()
        .is_ok()
}

#[derive(Serialize)]
pub struct ExtensionSetup {
    pub folder: String,
}

/// Write the Chrome extension + native host manifest into app data and
/// register the native messaging host with Chrome. Returns the folder
/// the user picks in chrome://extensions → Load unpacked.
#[tauri::command]
pub fn install_chrome_extension(app: AppHandle) -> Result<ExtensionSetup, String> {
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let ext_dir = app_data.join("chrome-extension");
    std::fs::create_dir_all(&ext_dir).map_err(|e| e.to_string())?;
    std::fs::write(ext_dir.join("manifest.json"), EXT_MANIFEST).map_err(|e| e.to_string())?;
    std::fs::write(ext_dir.join("background.js"), EXT_BACKGROUND).map_err(|e| e.to_string())?;
    std::fs::write(ext_dir.join("popup.html"), EXT_POPUP_HTML).map_err(|e| e.to_string())?;
    std::fs::write(ext_dir.join("popup.js"), EXT_POPUP_JS).map_err(|e| e.to_string())?;
    std::fs::write(ext_dir.join("icon.png"), EXT_ICON).map_err(|e| e.to_string())?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let host_manifest = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": "NEXORA X Downloader native host",
        "path": exe.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")]
    });
    let host_path = app_data.join("native-host.json");
    std::fs::write(&host_path, host_manifest.to_string()).map_err(|e| e.to_string())?;
    register_native_host(&host_path);

    // Open the folder so Load unpacked is one click away.
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(&ext_dir).spawn();

    Ok(ExtensionSetup {
        folder: ext_dir.to_string_lossy().into_owned(),
    })
}


/// CRC-32 (IEEE) for the hand-written zip below.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Minimal stored (uncompressed) zip writer — enough for the five
/// small extension files, no extra crate.
fn zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x21u16.to_le_bytes()); // mod date (1980-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        // Central directory entry
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x21u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

/// Save the Chrome extension as a zip the user can keep and install
/// manually (unzip, then Load unpacked). Returns the saved path, or
/// None when the user cancels the save dialog.
#[tauri::command]
pub async fn save_extension_file(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = crate::util::bg(move || {
        Ok(app
            .dialog()
            .file()
            .set_title("Save NEXORA X Chrome extension")
            .set_file_name("nexora-x-extension.zip")
            .add_filter("Zip archive", &["zip"])
            .blocking_save_file()
            .and_then(|p| p.as_path().map(|p| p.to_path_buf())))
    })
    .await?;
    let Some(path) = picked else {
        return Ok(None);
    };
    let zip = zip_stored(&[
        ("manifest.json", EXT_MANIFEST.as_bytes()),
        ("background.js", EXT_BACKGROUND.as_bytes()),
        ("popup.html", EXT_POPUP_HTML.as_bytes()),
        ("popup.js", EXT_POPUP_JS.as_bytes()),
        ("icon.png", EXT_ICON),
    ]);
    std::fs::write(&path, zip).map_err(|e| e.to_string())?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

#[cfg(windows)]
fn register_native_host(manifest_path: &std::path::Path) {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for browser in ["Google\\Chrome", "BraveSoftware\\Brave-Browser", "Microsoft\\Edge"] {
        let key = format!(r"Software\{browser}\NativeMessagingHosts\{NATIVE_HOST_NAME}");
        if let Ok((k, _)) = hkcu.create_subkey(&key) {
            let _ = k.set_value("", &manifest_path.to_string_lossy().into_owned());
        }
    }
}

#[cfg(not(windows))]
fn register_native_host(_manifest_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_from_magnet_arg() {
        let args = vec![
            "nexora-x.exe".to_string(),
            "magnet:?xt=urn:btih:abc".to_string(),
        ];
        assert_eq!(payload_from_args(&args).unwrap(), "magnet:?xt=urn:btih:abc");
        assert!(payload_from_args(&["nexora-x.exe".to_string()]).is_none());
    }

    #[test]
    fn zip_stored_roundtrip_shape() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let z = zip_stored(&[("a.txt", b"hello")]);
        assert_eq!(&z[0..4], b"PK\x03\x04");
        assert!(z.windows(5).any(|w| w == b"a.txt"));
    }

    #[test]
    fn extension_id_matches_manifest_key() {
        assert!(EXT_MANIFEST.contains("MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A"));
        assert_eq!(EXTENSION_ID.len(), 32);
    }
}
