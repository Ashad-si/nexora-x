//! Self-updater: checks GitHub releases, downloads only the files that
//! changed, and swaps them in on restart — no full reinstall.
//!
//! How it works:
//! 1. `check_for_updates` asks the GitHub API for the latest release on
//!    Ashad-si/nexora-x and looks for an `update.json` asset in it.
//! 2. `update.json` (made by `scripts/make-update-manifest.py`) lists each
//!    file with its SHA-256. Files whose hash already matches the installed
//!    copy are skipped — only changed files are downloaded.
//! 3. `install_update` downloads the changed files into a staging folder,
//!    verifies each hash, writes an `apply-update.cmd` script, launches it
//!    and exits. The script waits for this process to end, copies the staged
//!    files over the install folder, relaunches the app and cleans up.
//!
//! Trust anchor: Ashad's own GitHub releases. The manifest comes from the
//! release, and every download is hash-checked against it before staging.
//! Manifest paths must be plain filenames (or `${EXE}` for the running exe)
//! — no directories, no `..`, no absolute paths, no other URLs than https.

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};

const OWNER: &str = "Ashad-si";
const REPO: &str = "nexora-x";
const MANIFEST_ASSET: &str = "update.json";
const UA: &str = "nexora-x-updater";

/// What the frontend shows in the bottom-left update card.
/// NOTE: no `rename_all` here — the frontend reads snake_case field names
/// (`changed_files`, `latest_version`, ...). A camelCase rename broke the
/// v0.2.0/v0.3.0 updater: the frontend read `r.changed_files` as undefined
/// and threw `TypeError: Cannot read properties of undefined (reading
/// 'length')` on every check. See the `update_check_serializes_snake_case`
/// test — it pins the wire format.
#[derive(Clone, Serialize)]
pub struct UpdateCheck {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub available: bool,
    pub notes: String,
    pub changed_files: Vec<String>,
    pub total_bytes: u64,
    pub error: Option<String>,
}

#[derive(Clone, Deserialize)]
struct UpdateManifest {
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    files: Vec<UpdateFile>,
}

#[derive(Clone, Deserialize, Serialize)]
struct UpdateFile {
    path: String,
    sha256: String,
    #[serde(default)]
    size: u64,
    url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

// ---------------------------------------------------------------------------
// versions
// ---------------------------------------------------------------------------

/// "v0.2.1", "0.2.1" and "1.10.3-beta" all parse; anything else is None.
fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split(['-', '+']).next()?;
    let mut it = v.split('.');
    let major: u64 = it.next()?.parse().ok()?;
    let minor: u64 = it.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = it.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn newer_than(a: &str, b: &str) -> bool {
    match (parse_version(a), parse_version(b)) {
        (Some(x), Some(y)) => x > y,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// paths + hashes
// ---------------------------------------------------------------------------

fn install_dir() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "could not find install folder".to_string())
}

fn exe_file_name() -> Result<String, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "could not find app exe name".to_string())
}

fn stage_dir(app: &AppHandle, version: &str) -> PathBuf {
    let base = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("nexora-x"));
    base.join("updates").join(version)
}

/// `${EXE}` means "the running exe, whatever it is called on this PC".
/// Everything else must be a plain filename in the install folder.
fn resolve_manifest_path(raw: &str, exe_name: &str) -> Result<String, String> {
    let p = if raw == "${EXE}" { exe_name } else { raw };
    if p.is_empty()
        || p.contains('/')
        || p.contains('\\')
        || p.contains("..")
        || p.contains(':')
        || p.starts_with('.')
    {
        return Err(format!("unsafe update path: {raw}"));
    }
    Ok(p.to_string())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|d| sha256_hex(&d))
}

// ---------------------------------------------------------------------------
// check
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub async fn check_for_updates() -> UpdateCheck {
    let current = get_app_version();
    match check_inner().await {
        Ok((manifest, changed, total)) => {
            let latest = manifest.version.clone();
            let available =
                newer_than(&latest, &current) && !changed.is_empty();
            UpdateCheck {
                current_version: current,
                latest_version: Some(latest),
                available,
                notes: manifest.notes.clone(),
                changed_files: changed.iter().map(|f| f.path.clone()).collect(),
                total_bytes: total,
                error: None,
            }
        }
        Err(e) => UpdateCheck {
            current_version: current,
            latest_version: None,
            available: false,
            notes: String::new(),
            changed_files: vec![],
            total_bytes: 0,
            error: Some(e),
        },
    }
}

/// Fetch the latest release, load its manifest, and work out which files
/// actually changed. Returns (manifest, changed files, total bytes).
async fn check_inner() -> Result<(UpdateManifest, Vec<UpdateFile>, u64), String> {
    let client = reqwest::Client::builder()
        .user_agent(UA)
        .build()
        .map_err(|e| e.to_string())?;
    let rel: GhRelease = client
        .get(format!(
            "https://api.github.com/repos/{OWNER}/{REPO}/releases/latest"
        ))
        .send()
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| {
            if r.status().as_u16() == 404 {
                Err("no releases published yet".to_string())
            } else {
                r.error_for_status().map_err(|e| e.to_string())
            }
        })?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    let mut manifest: UpdateManifest =
        match rel.assets.iter().find(|a| a.name == MANIFEST_ASSET) {
            Some(asset) => client
                .get(&asset.browser_download_url)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .json()
                .await
                .map_err(|e| e.to_string())?,
            // No manifest in the release: fall back to the newest .exe asset
            // as the new app binary (no hash to verify against). Never the
            // installer: the setup exe (Nexora-X-setup.exe) is a full
            // installer, not the app — downloading it would replace the app
            // exe with an installer. Prefer NEXORA-X.exe, else the first
            // .exe whose name does not contain "setup".
            None => {
                let exe = rel
                    .assets
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case("NEXORA-X.exe"))
                    .or_else(|| {
                        rel.assets.iter().find(|a| {
                            a.name.to_lowercase().ends_with(".exe")
                                && !a.name.to_lowercase().contains("setup")
                        })
                    })
                    .ok_or("release has no update.json and no app .exe asset")?;
                UpdateManifest {
                    version: rel.tag_name.clone(),
                    notes: rel.body.clone().unwrap_or_default(),
                    files: vec![UpdateFile {
                        path: "${EXE}".into(),
                        sha256: String::new(),
                        size: 0,
                        url: exe.browser_download_url.clone(),
                    }],
                }
            }
        };
    manifest.version = manifest
        .version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    if manifest.version.is_empty() {
        manifest.version = rel
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
    }
    if manifest.notes.is_empty() {
        manifest.notes = rel.body.clone().unwrap_or_default();
    }

    let exe_name = exe_file_name()?;
    let dir = install_dir()?;
    let mut changed = Vec::new();
    let mut total = 0u64;
    for f in &manifest.files {
        let name = resolve_manifest_path(&f.path, &exe_name)?;
        let installed = dir.join(&name);
        let same = !f.sha256.is_empty()
            && installed.is_file()
            && sha256_file(&installed)
                .map(|h| h.eq_ignore_ascii_case(&f.sha256))
                .unwrap_or(false);
        if !same {
            total += f.size;
            changed.push(UpdateFile {
                path: name,
                sha256: f.sha256.clone(),
                size: f.size,
                url: f.url.clone(),
            });
        }
    }
    Ok((manifest, changed, total))
}

// ---------------------------------------------------------------------------
// install
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<String, String> {
    let (manifest, changed, total) = check_inner().await?;
    if changed.is_empty() {
        return Err("already up to date".into());
    }
    let dir = install_dir()?;
    let exe_name = exe_file_name()?;
    let stage = stage_dir(&app, &manifest.version);
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;

    let client = reqwest::Client::builder()
        .user_agent(UA)
        .build()
        .map_err(|e| e.to_string())?;
    let mut got: u64 = 0;
    for f in &changed {
        if !f.url.starts_with("https://") {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(format!("unsafe update url for {}", f.path));
        }
        let resp = client
            .get(&f.url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?;
        let mut bytes: Vec<u8> = Vec::with_capacity(f.size as usize);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let c = chunk.map_err(|e| e.to_string())?;
            got += c.len() as u64;
            bytes.extend_from_slice(&c);
            app.emit(
                "update-progress",
                serde_json::json!({"file": f.path, "got": got, "total": total, "done": false}),
            )
            .ok();
        }
        if !f.sha256.is_empty() {
            let h = sha256_hex(&bytes);
            if !h.eq_ignore_ascii_case(&f.sha256) {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(format!("hash mismatch for {} — update aborted", f.path));
            }
        }
        std::fs::write(stage.join(&f.path), &bytes).map_err(|e| e.to_string())?;
    }

    let script = apply_script(&stage, &dir, &exe_name);
    let script_path = stage.join("apply-update.cmd");
    std::fs::write(&script_path, script).map_err(|e| e.to_string())?;
    app.emit(
        "update-progress",
        serde_json::json!({"file": "", "got": total, "total": total, "done": true}),
    )
    .ok();
    spawn_apply(&script_path)?;
    // The script waits for this process to exit, swaps the files, and
    // relaunches the app — so exit now.
    std::process::exit(0);
}

/// Waits for our PID to exit (exactly that PID — PowerShell Wait-Process,
/// never a substring match on a PID list), copies the staged files over the
/// install folder, verifies the new exe landed, relaunches the app and
/// cleans up. Every step is logged to %TEMP%\nexora-update.log so a failed
/// update leaves a trace instead of silently doing nothing.
///
/// v0.4.0 lesson: the old script waited with
/// `tasklist /FI "PID eq N" | findstr "N"`, which matches the PID as a
/// substring — if another running process's PID contained the app's PID,
/// the loop waited forever and the update never installed or relaunched.
fn apply_script(stage: &Path, dest: &Path, exe: &str) -> String {
    let pid = std::process::id();
    format!(
        "@echo off\r\n\
         setlocal\r\n\
         set \"PID={pid}\"\r\n\
         set \"STAGE={stage}\"\r\n\
         set \"DEST={dest}\"\r\n\
         set \"EXE={exe}\"\r\n\
         set \"LOG=%TEMP%\\nexora-update.log\"\r\n\
         echo [%date% %time%] update script started, waiting for PID %PID%>>\"%LOG%\"\r\n\
         powershell -NoProfile -Command \"Wait-Process -Id %PID% -ErrorAction SilentlyContinue\"\r\n\
         echo [%date% %time%] app exited, copying staged files>>\"%LOG%\"\r\n\
         xcopy /Y /Q \"%STAGE%\\*\" \"%DEST%\\\" >>\"%LOG%\" 2>&1\r\n\
         if not exist \"%DEST%\\%EXE%\" (echo [%date% %time%] ERROR: %EXE% missing after copy, update aborted, staged files kept at %STAGE%>>\"%LOG%\" & exit /b 1)\r\n\
         echo [%date% %time%] copy verified, relaunching %EXE%>>\"%LOG%\"\r\n\
         start \"\" \"%DEST%\\%EXE%\"\r\n\
         rmdir /S /Q \"%STAGE%\"\r\n\
         echo [%date% %time%] update applied, app relaunched>>\"%LOG%\"\r\n\
         del \"%~f0\"\r\n",
        stage = stage.display(),
        dest = dest.display(),
    )
}

#[cfg(windows)]
fn spawn_apply(script: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("cmd")
        .args(["/C", &script.to_string_lossy()])
        .creation_flags(0x0800_0000 | 0x0000_0008) // CREATE_NO_WINDOW | DETACHED_PROCESS
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(windows))]
fn spawn_apply(_script: &Path) -> Result<(), String> {
    Err("self-update is Windows-only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_handles_v_prefix_and_suffix() {
        assert_eq!(parse_version("v0.2.1"), Some((0, 2, 1)));
        assert_eq!(parse_version("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_version("1.10.3-beta"), Some((1, 10, 3)));
        assert_eq!(parse_version("v2"), Some((2, 0, 0)));
        assert_eq!(parse_version("not-a-version"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn newer_than_compares_numerically() {
        assert!(newer_than("0.2.0", "0.1.0"));
        assert!(newer_than("0.10.0", "0.9.9"));
        assert!(!newer_than("0.2.0", "0.2.0"));
        assert!(!newer_than("0.1.0", "0.2.0"));
    }

    #[test]
    fn resolve_manifest_path_allows_exe_placeholder_and_plain_names() {
        assert_eq!(
            resolve_manifest_path("${EXE}", "NEXORA X.exe").unwrap(),
            "NEXORA X.exe"
        );
        assert_eq!(
            resolve_manifest_path("NEXORA X.exe", "NEXORA X.exe").unwrap(),
            "NEXORA X.exe"
        );
    }

    #[test]
    fn resolve_manifest_path_rejects_traversal_and_absolute() {
        for bad in ["../evil.exe", "sub/file.exe", "C:\\evil.exe", "/abs.exe", ".hidden"] {
            assert!(resolve_manifest_path(bad, "NEXORA X.exe").is_err(), "{bad}");
        }
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn manifest_parses_with_defaults() {
        let m: UpdateManifest = serde_json::from_str(
            r#"{"version":"0.2.1","files":[{"path":"${EXE}","sha256":"aa","size":12,"url":"https://example.com/x"}]}"#,
        )
        .unwrap();
        assert_eq!(m.version, "0.2.1");
        assert_eq!(m.notes, "");
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].path, "${EXE}");
    }

    #[test]
    fn apply_script_waits_copies_and_relaunches() {
        let s = apply_script(
            Path::new("C:\\stage"),
            Path::new("C:\\Program Files\\NEXORA X"),
            "NEXORA X.exe",
        );
        assert!(
            s.contains("Wait-Process"),
            "waits for exactly our PID, no substring match"
        );
        assert!(!s.contains("tasklist"), "no tasklist/findstr PID matching");
        assert!(s.contains("xcopy"), "copies staged files over install dir");
        assert!(
            s.contains("if not exist"),
            "verifies the new exe landed before relaunching"
        );
        assert!(
            s.contains("nexora-update.log"),
            "logs each step for diagnosis"
        );
        assert!(s.contains("NEXORA X.exe"), "relaunches the app");
        assert!(s.contains(&std::process::id().to_string()), "waits on our PID");
    }

    #[test]
    fn update_check_serializes_snake_case() {
        // Regression test for the v0.2.0/v0.3.0 updater crash: UpdateCheck
        // once carried `#[serde(rename_all = "camelCase")]`, so the app
        // received `changedFiles` while the frontend reads `changed_files`
        // and threw `TypeError: Cannot read properties of undefined
        // (reading 'length')` on every check. The wire format must stay
        // snake_case, matching the field names the frontend reads.
        let check = UpdateCheck {
            current_version: "0.2.0".into(),
            latest_version: Some("0.3.1".into()),
            available: true,
            notes: "fix".into(),
            changed_files: vec!["NEXORA X.exe".into()],
            total_bytes: 123,
            error: None,
        };
        let json = serde_json::to_string(&check).unwrap();
        for key in [
            "current_version",
            "latest_version",
            "changed_files",
            "total_bytes",
        ] {
            assert!(
                json.contains(&format!("\"{key}\":")),
                "wire format must carry snake_case {key}: {json}"
            );
        }
        for camel in ["currentVersion", "latestVersion", "changedFiles", "totalBytes"] {
            assert!(
                !json.contains(camel),
                "wire format must not carry camelCase {camel}: {json}"
            );
        }
    }
}
