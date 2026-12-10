# NEXORA X — handoff for the next AI builder

Stack: **Tauri 2 + Rust** backend, plain HTML/CSS/JS frontend. Keep the visual design and animations; harden and finish the items under "Not done".

## Status (NOT compiled or run on Windows by the author: first job is `cargo tauri dev` and fixing any compile/runtime errors)
| Area | State |
|---|---|
| Splash (logo reveal, rings, loading bar) -> app | Done (frontend) |
| Router + 11 views (Dashboard, Game Launcher, Library, PC Optimizer, Network Booster, PC Tune-Up, Windows Debloat, Deals & Free Games, App Installer, Drivers, Downloader) | UI done |
| Live CPU/RAM, ping, jitter, loss, sparkline | Written (sysinfo + TCP connect to 1.1.1.1:443) |
| Optimizer: power plan, Game Mode, flush DNS, revert | Written (powercfg / reg / ipconfig) |
| Network: set DNS on active adapters | Written (PowerShell, needs admin) |
| Tune-up: temp scan/clean, startup list | Written (user + Windows temp; Win32_StartupCommand) |
| Debloat: restore point, allow-listed AppX removal, telemetry off | Written (needs admin) |
| Deals: Epic free games + CheapShark discounts | Written; Epic JSON shape is parsed in JS and may need adjusting |
| Installer via winget (sequential, per-app status) | Written; **verify every winget id** (`winget search`), Riot id is a guess |
| Drivers: pick NVIDIA/AMD + series, detect GPU, open official page | Done; opens the vendor download page, does not auto-install |
| Downloader: HTTP with progress events | Written |
| Library: add games manually, hours/progress, persisted in localStorage | Done |
| Steam: detect + read installed games from appmanifests, launch via steam:// | Written |

## Not done (priority order)
1. **Torrent + magnet support.** UI accepts magnet/.torrent but only shows "waiting for torrent engine". Integrate `librqbit` (add torrent/magnet, progress events on `dl-progress`, pause/resume, save dir picker). Add pause/resume/cancel for HTTP too.
2. **Epic, GOG, Ubisoft, EA libraries.** Only installation detection exists. Read each launcher's local data (Epic manifests in `C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests`, GOG Galaxy DB, Ubisoft/EA registry + install folders). Add launch handlers (extend allow-list in `launch_uri`). Real play-time/progress needs per-launcher data or own process tracking.
3. **Admin elevation.** Add a Windows app manifest with `requireAdministrator` for release builds (tauri-build `WindowsAttributes::app_manifest`) or relaunch-elevated on demand. Avoid it in dev builds.
4. **Game Boost depth:** close user-chosen background apps, standby-list cleaning, before/after FPS-friendly metrics; GPU temp/usage (`nvml-wrapper`), real PC Health score.
5. **Tune-up depth:** browser caches, shader cache, disable/enable startup entries (registry Run keys / Task Scheduler), services review.
6. **Debloat depth:** more packages (keep an allow-list), per-tweak undo log, restore-point age check (Windows limits one per 24h by default).
7. **Self-host fonts** (Rajdhani, Space Grotesk) in `src/assets/fonts` for offline use. Settings screen, auto-update (tauri-plugin-updater), code signing.
8. Tests: mock `window.__TAURI__` for UI tests; unit-test `kv`, `safe_name`, allow-lists.

## Security rules already in code (keep them)
Frontend text is HTML-escaped; Rust commands validate inputs (`remove_appx` allow-list, winget id charset, IPv4 parsing for DNS, `open_url` host allow-list, `launch_uri` only `steam://rungameid/<digits>`, `launch_exe` only existing .exe, download filenames sanitized). Never build shell strings from raw user text. Always create a restore point before destructive tweaks.

## Design tokens
bg #0A0A0B · sidebar #0E0E0F · card #141415 · border #26262A · text #F5EFE8 · muted #A39A90 · accent gradient #FF4A14 → #FFB01F · accent text #FFA566 · fonts Rajdhani 700 (headings/numbers), Space Grotesk (body). Motion: `cubic-bezier(.2,.8,.2,1)`, hover lift 4px, fade-up .4–.6s, honour `prefers-reduced-motion`. Logo: `src/assets/logo.png` (cropped in CSS with `mix-blend-mode:screen`).

## File map
`src/index.html` (all views, CSS, JS) · `src-tauri/src/main.rs` (all commands) · `src-tauri/tauri.conf.json` · `src-tauri/Cargo.toml` · `src-tauri/capabilities/default.json`.
Recommended refactor: split main.rs into modules (stats, optimizer, network, tuneup, debloat, launchers, deals, installer, downloader) and index.html into per-view files.
