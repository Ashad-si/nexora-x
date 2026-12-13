//! Small shared helpers: blocking work, process execution, filename safety.

use std::path::PathBuf;

/// Run a closure on the blocking thread pool (Tauri commands are async).
pub async fn bg<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

/// Run a program without a console window on Windows; return trimmed stdout.
pub fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let o = c.output().map_err(|e| e.to_string())?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// Run a PowerShell script (no profile, bypass policy, no window).
pub fn ps(script: &str) -> Result<String, String> {
    run(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script],
    )
}

/// Keep only filename-safe characters; never trust a remote name as a path.
pub fn safe_name(s: &str) -> String {
    let n: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if n.is_empty() || n.starts_with('.') {
        "download.bin".into()
    } else {
        n
    }
}

/// Default download folder: %USERPROFILE%\Downloads on Windows, else the
/// current directory.
pub fn default_download_dir() -> PathBuf {
    if let Ok(p) = std::env::var("USERPROFILE") {
        let d = PathBuf::from(p).join("Downloads");
        if d.is_dir() {
            return d;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Shared HTTP client for store-data lookups (cover art, deals). These are
/// read-only data feeds — the app never signs in to or launches a store.
pub fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("NEXORA-X/0.11.2 (https://github.com/Ashad-si/nexora-x)")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_keeps_safe_chars() {
        assert_eq!(safe_name("game-windows.zip"), "game-windows.zip");
        assert_eq!(safe_name("My Game v1.2.exe"), "MyGamev1.2.exe");
    }

    #[test]
    fn safe_name_rejects_empty_and_dotfiles() {
        assert_eq!(safe_name(""), "download.bin");
        assert_eq!(safe_name("..."), "download.bin");
        // Traversal attempt: dots survive the filter, so the leading-dot
        // rule rejects the whole name and falls back.
        assert_eq!(safe_name("../../etc/passwd"), "download.bin");
    }
}
