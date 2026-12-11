//! GPU driver download + silent install, in-app (no website).
//!
//! NVIDIA: the GPU series/model resolve to psid/pfid via NVIDIA's
//! lookupValueSearch API, the latest WHQL driver via processFind
//! (`dtcid=1` = DCH is mandatory — without it the query returns nothing),
//! then the package is downloaded from us.download.nvidia.com and run
//! silently (`driver.exe /s /noreboot`; exit 0 = done, 1 = done + reboot).
//! AMD: Adrenalin is one universal package per release, so the current
//! download URL is scraped from the AMD product page for the series
//! (sent with an amd.com Referer, which AMD requires), then the package
//! is extracted and `Setup.exe -INSTALL` runs silently. AMD documents no
//! stable silent switch, so a failed silent install falls back to
//! launching AMD's own installer window. Both paths need admin; the app
//! already runs elevated.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const NVIDIA_LOOKUP: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx";
const NVIDIA_FIND: &str = "https://www.nvidia.com/Download/processFind.aspx";

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("NEXORA-X/0.5.0 (https://github.com/Ashad-si/nexora-x)")
        .build()
        .map_err(|e| e.to_string())
}

/// UI series name -> desktop product-series id (psid), verified live
/// 2026-12-11. Notebook ids in parentheses.
fn nvidia_psid(series: &str, notebook: bool) -> Option<&'static str> {
    match (series, notebook) {
        ("GeForce RTX 50 Series", false) => Some("131"),
        ("GeForce RTX 50 Series", true) => Some("133"),
        ("GeForce RTX 40 Series", false) => Some("127"),
        ("GeForce RTX 40 Series", true) => Some("129"),
        ("GeForce RTX 30 Series", false) => Some("120"),
        ("GeForce RTX 30 Series", true) => Some("123"),
        ("GeForce RTX 20 Series", false) => Some("107"),
        ("GeForce RTX 20 Series", true) => Some("111"),
        ("GeForce GTX 16 Series", false) => Some("112"),
        ("GeForce GTX 16 Series", true) => Some("104"),
        _ => None,
    }
}

/// Extract the text between `<tag>` and `</tag>` in a chunk, if present.
fn tag_text(chunk: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = chunk.find(&open)? + open.len();
    let e = chunk[s..].find(&close)? + s;
    Some(chunk[s..e].trim().to_string())
}

/// Parse `<LookupValue …><Name>…</Name><Value>…</Value>…</LookupValue>`
/// entries. NOTE: the live API writes the opening tag WITH an attribute,
/// `<LookupValue ParentID="107">` — splitting on the exact string
/// `<LookupValue>` never matches, so only the first Name/Value in the whole
/// document was ever returned (the top model of the series). Split on
/// `<LookupValue` instead; each chunk then holds one entry's Name/Value.
fn parse_lookup(xml: &str) -> Vec<GpuModel> {
    xml.split("<LookupValue")
        .filter_map(|c| {
            let name = tag_text(c, "Name")?;
            let pfid = tag_text(c, "Value")?;
            if name.is_empty() || pfid.is_empty() {
                return None;
            }
            Some(GpuModel { name, pfid })
        })
        .collect()
}

#[derive(Clone, Serialize)]
pub struct GpuModel {
    pub name: String,
    pub pfid: String,
}

#[tauri::command]
pub async fn nvidia_models(series: String, notebook: bool) -> Result<Vec<GpuModel>, String> {
    let psid = nvidia_psid(&series, notebook).ok_or("unknown GPU series")?;
    let client = http_client()?;
    let url = format!("{NVIDIA_LOOKUP}?TypeID=3&ParentID={psid}");
    let xml = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let models = parse_lookup(&xml);
    if models.is_empty() {
        return Err("NVIDIA returned no models for this series".into());
    }
    Ok(models)
}

/// Windows 11 (build >= 22000) -> osid 135, Windows 10 -> 57.
#[cfg(windows)]
fn windows_osid() -> String {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let build: u32 = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .and_then(|k| k.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if build >= 22000 {
        "135".into()
    } else {
        "57".into()
    }
}

#[cfg(not(windows))]
fn windows_osid() -> String {
    "135".into()
}

/// First `NNN.NN` version number after `marker` in the HTML, falling back
/// to the first such number anywhere in the page.
fn find_version(html: &str, marker: &str) -> Option<String> {
    let scan = |text: &str| -> Option<String> {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i + 4 < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'.' && j + 1 < bytes.len() && bytes[j + 1].is_ascii_digit() {
                    let mut k = j + 1;
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    let v = &text[i..k];
                    // Driver versions are 3+ digits before the dot.
                    if j - i >= 3 {
                        return Some(v.to_string());
                    }
                    i = k;
                    continue;
                }
            }
            i += 1;
        }
        None
    };
    if let Some(pos) = html.find(marker) {
        if let Some(v) = scan(&html[pos..]) {
            return Some(v);
        }
    }
    scan(html)
}

#[derive(Clone, Serialize)]
pub struct DriverInfo {
    pub version: String,
    pub url: String,
    pub vendor: String,
}

#[tauri::command]
pub async fn nvidia_driver(series: String, pfid: String, notebook: bool) -> Result<DriverInfo, String> {
    let psid = nvidia_psid(&series, notebook).ok_or("unknown GPU series")?;
    if pfid.is_empty() || !pfid.bytes().all(|b| b.is_ascii_digit()) {
        return Err("unknown GPU model".into());
    }
    let osid = windows_osid();
    let client = http_client()?;
    let url = format!(
        "{NVIDIA_FIND}?psid={psid}&pfid={pfid}&osid={osid}&lid=1&dtcid=1&whql=1&lang=en-us&ctk=0"
    );
    let html = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let version = find_version(&html, "Game Ready Driver")
        .ok_or("no driver found for this GPU on nvidia.com")?;
    let kind = if notebook { "notebook" } else { "desktop" };
    Ok(DriverInfo {
        version: version.clone(),
        url: format!(
            "https://us.download.nvidia.com/Windows/{version}/{version}-{kind}-win10-win11-64bit-international-dch-whql.exe"
        ),
        vendor: "NVIDIA".into(),
    })
}

/// AMD product page for a series + model slug, e.g.
/// `.../radeon-rx-9000-series/amd-radeon-rx-9070-xt.html`.
fn amd_product_page(series: &str, model_slug: &str) -> Option<String> {
    if model_slug.is_empty()
        || !model_slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    let gen: String = series
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(4)
        .collect();
    if gen.len() != 4 {
        return None;
    }
    Some(format!(
        "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-{gen}-series/amd-radeon-rx-{model_slug}.html"
    ))
}

/// First `https://drivers.amd.com/drivers/…*.exe` link in the page,
/// preferring an Adrenalin package.
fn find_amd_link(html: &str) -> Option<String> {
    let prefix = "https://drivers.amd.com/drivers/";
    let mut found: Option<String> = None;
    let mut rest = html;
    while let Some(pos) = rest.find(prefix) {
        let start = pos;
        let tail = &rest[start..];
        let end = tail
            .find(|c| c == '"' || c == '\'' || c == ' ' || c == '<')
            .unwrap_or(tail.len());
        let url = &tail[..end];
        if url.ends_with(".exe") {
            if url.contains("adrenalin") {
                return Some(url.to_string());
            }
            if found.is_none() {
                found = Some(url.to_string());
            }
        }
        rest = &rest[start + prefix.len()..];
    }
    found
}

fn amd_version(url: &str) -> String {
    // …-adrenalin-edition-26.12.1-win11-… -> 26.12.1
    let mut rest = url;
    while let Some(dash) = rest.find('-') {
        let tail = &rest[dash + 1..];
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let parts: Vec<&str> = digits.split('.').collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
            return digits;
        }
        rest = tail;
    }
    "latest".to_string()
}

#[tauri::command]
pub async fn amd_driver(series: String, model: String) -> Result<DriverInfo, String> {
    let page = amd_product_page(&series, &model).ok_or("unknown AMD GPU")?;
    let client = http_client()?;
    let html = client
        .get(&page)
        .header("Referer", "https://www.amd.com/en/support/downloads/drivers.html")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let url = find_amd_link(&html)
        .ok_or("could not find the current AMD driver download on AMD's page")?;
    Ok(DriverInfo {
        version: amd_version(&url),
        url,
        vendor: "AMD".into(),
    })
}

#[derive(Clone, Serialize)]
struct DriverProgress {
    got: u64,
    total: u64,
    done: bool,
}

#[tauri::command]
pub async fn download_driver(app: AppHandle, url: String, filename: String) -> Result<String, String> {
    let is_nvidia = url.starts_with("https://us.download.nvidia.com/");
    let is_amd = url.starts_with("https://drivers.amd.com/drivers/");
    if !is_nvidia && !is_amd {
        return Err("unsupported driver download URL".into());
    }
    let safe = crate::util::safe_name(&filename);
    if safe.is_empty() || !safe.ends_with(".exe") {
        return Err("bad driver filename".into());
    }
    let dir = std::env::temp_dir().join("nexora-drivers");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&safe);
    let client = http_client()?;
    let mut req = client.get(&url);
    if is_amd {
        // AMD rejects direct downloads without an amd.com referrer.
        req = req.header("Referer", "https://www.amd.com/en/support/downloads/drivers.html");
    }
    let mut resp = req.send().await.map_err(|e| e.to_string())?;
    let total = resp.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut got: u64 = 0;
    let mut last_emit = Instant::now();
    use std::io::Write;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        if last_emit.elapsed() >= Duration::from_millis(500) {
            last_emit = Instant::now();
            let _ = app.emit(
                "driver-progress",
                DriverProgress {
                    got,
                    total,
                    done: false,
                },
            );
        }
    }
    let _ = app.emit(
        "driver-progress",
        DriverProgress {
            got,
            total,
            done: true,
        },
    );
    Ok(path.to_string_lossy().to_string())
}

/// Run a command, waiting at most `secs` seconds; kill it on timeout.
fn run_timeout(path: &Path, args: &[&str], secs: u64) -> std::io::Result<Option<std::process::ExitStatus>> {
    let mut child = Command::new(path).args(args).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn install_driver_blocking(path: &Path, vendor: &str) -> Result<String, String> {
    match vendor {
        "NVIDIA" => {
            // Proven by winget's Nvidia package: /s silent, /noreboot.
            // Exit 0 = installed, 1 = installed + reboot needed.
            let status = Command::new(path)
                .args(["/s", "/noreboot"])
                .status()
                .map_err(|e| e.to_string())?;
            match status.code() {
                Some(0) => Ok("Driver installed.".into()),
                Some(1) => Ok("Driver installed. Restart your PC to finish.".into()),
                code => Err(format!("driver installer exited with code {code:?}")),
            }
        }
        "AMD" => {
            // Try a silent extract (7z SFX convention), then Setup.exe
            // -INSTALL. The extract step is time-boxed: if the package
            // shows a GUI instead, kill it and fall back to the GUI.
            let extract = std::env::temp_dir().join("nexora-drivers").join("amd-extract");
            let _ = std::fs::remove_dir_all(&extract);
            std::fs::create_dir_all(&extract).map_err(|e| e.to_string())?;
            let extracted = run_timeout(path, &[&format!("-o{}", extract.display()), "-y"], 60)
                .map_err(|e| e.to_string())?;
            let setup = extract.join("Setup.exe");
            if matches!(extracted, Some(s) if s.success()) && setup.is_file() {
                let st = Command::new(&setup)
                    .args(["-INSTALL"])
                    .status()
                    .map_err(|e| e.to_string())?;
                if st.success() {
                    return Ok("Driver installed.".into());
                }
                return Err("AMD silent install failed — run the downloaded installer manually.".into());
            }
            Command::new(path)
                .spawn()
                .map_err(|e| e.to_string())?;
            Ok("AMD installer opened — finish the install in the AMD window.".into())
        }
        _ => Err("unknown GPU vendor".into()),
    }
}

#[tauri::command]
pub async fn install_driver(path: String, vendor: String) -> Result<String, String> {
    // Only ever run a file the app itself downloaded into its own dir.
    let dir = std::env::temp_dir().join("nexora-drivers");
    let p = PathBuf::from(&path);
    if !p.starts_with(&dir) || !p.is_file() {
        return Err("driver file not found".into());
    }
    crate::util::bg(move || install_driver_blocking(&p, &vendor)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_parses_models() {
        // Fixture in the REAL live format: opening tag carries ParentID.
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><LookupValueSearch><LookupValues><LookupValue ParentID="107"><Name>GeForce RTX 2080 Ti</Name><Value>877</Value></LookupValue><LookupValue ParentID="107"><Name>GeForce RTX 2080 SUPER</Name><Value>904</Value></LookupValue><LookupValue ParentID="107"><Name>GeForce RTX 2080</Name><Value>879</Value></LookupValue></LookupValues></LookupValueSearch>"#;
        let m = parse_lookup(xml);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].name, "GeForce RTX 2080 Ti");
        assert_eq!(m[0].pfid, "877");
        assert_eq!(m[2].name, "GeForce RTX 2080");
    }

    #[test]
    fn version_found_after_marker() {
        let html = "<table><tr><td>GeForce Game Ready Driver WHQL</td><td>621.47</td></tr></table>";
        assert_eq!(find_version(html, "Game Ready Driver").as_deref(), Some("621.47"));
    }

    #[test]
    fn amd_link_and_version() {
        let html = r#"href="https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-dec-vega-polaris.exe""#;
        let url = find_amd_link(html).unwrap();
        assert!(url.ends_with(".exe"));
        assert_eq!(amd_version(&url), "26.12.1");
    }

    #[test]
    fn amd_product_page_uses_series_and_slug() {
        let page = amd_product_page("Radeon RX 9000 Series", "9070-xt").unwrap();
        assert!(page.contains("radeon-rx-9000-series/amd-radeon-rx-9070-xt.html"));
        assert!(amd_product_page("Radeon RX 9000 Series", "../evil").is_none());
    }

    #[test]
    fn nvidia_psid_known_series() {
        assert_eq!(nvidia_psid("GeForce RTX 50 Series", false), Some("131"));
        assert_eq!(nvidia_psid("GeForce RTX 50 Series", true), Some("133"));
        assert_eq!(nvidia_psid("GeForce RTX 40 Series", false), Some("127"));
        assert_eq!(nvidia_psid("Nope", false), None);
    }
}
