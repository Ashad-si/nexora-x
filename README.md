# NEXORA X (Tauri 2 + Rust)

**[⬇️ Download](https://github.com/Ashad-si/nexora-x/releases/latest)** · **[💬 Join our Discord](https://discord.gg/NCq3M3bjUz)** · **[🌐 Website](https://ashad-si.github.io/nexora-x/)**

Windows gaming utility. Frontend: static HTML/CSS/JS in `src/index.html` (single page, hash router).
Backend: Rust commands in `src-tauri/src/main.rs`.

## Run
1. Install Rust (stable), Microsoft C++ Build Tools, WebView2 (preinstalled on Windows 11).
2. `cargo install tauri-cli --version "^2"`
3. `cargo tauri icon src/assets/logo.png`   # creates src-tauri/icons incl. icon.ico
4. `cargo tauri dev`   or   `cargo tauri build`  (NSIS + MSI)

Many tweaks (DNS, telemetry, restore point, appx removal) need an elevated process: run the dev terminal as Administrator.
You can also open `src/index.html` in a browser for a UI-only preview (Rust calls show a toast instead).
