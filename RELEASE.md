# Releasing a Nexora X update

The app checks GitHub releases by itself — no full reinstall. When a new
release is published, the app spots it on launch (and from **Check for
Updates** at the bottom left of the sidebar), shows a card at the bottom
left, and installs **only the files that changed**.

## How to ship an update

1. **Bump the version** in `src-tauri/Cargo.toml` and
   `src-tauri/tauri.conf.json` (both must match).
2. **Build** the Windows installer on the build machine:
   ```sh
   export $(cargo xwin env --target x86_64-pc-windows-msvc)
   CARGO_BUILD_JOBS=2 CARGO_PROFILE_RELEASE_LTO=false \
     CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 npx tauri build
   ```
   This produces `Nexora-X-setup.exe` (no version in the file name — the
   version is shown inside the app only) and the app exe at
   `src-tauri/target/x86_64-pc-windows-msvc/release/nexora-x.exe`.
3. **Make the update manifest:**
   ```sh
   python3 scripts/make-update-manifest.py <version> "What changed" \
       --exe src-tauri/target/x86_64-pc-windows-msvc/release/nexora-x.exe
   ```
   This writes `update.json` with the exe's SHA-256 and download URL.
4. **Create a GitHub release** on `Ashad-si/nexora-x` with tag
   `v<version>` and upload three assets:
   - `Nexora-X-setup.exe` — the full installer (new installs)
   - `NEXORA-X.exe` — the app exe (what the updater downloads)
   - `update.json` — the manifest (asset name must be exactly `update.json`)

## What users see

- On launch the app quietly checks the latest release. If one is newer, a
  card opens at the bottom left with the version, notes, and how many files
  will change.
- **Update Now** downloads only the changed files (each hash-checked
  against the manifest), then the app restarts itself and the new files are
  swapped in. Unchanged files are never re-downloaded.
- **Check for Updates** at the bottom left of the sidebar runs the same
  check on demand. If everything is current it says "You are up to date".

## Notes

- The updater's trust anchor is Ashad's own GitHub releases: the manifest
  comes from the release, and every download is verified against its
  SHA-256 before it is staged.
- If a release has no `update.json` asset, the updater falls back to the
  newest `.exe` asset in the release as the new app binary (without hash
  verification) — so always include the manifest.
- The app runs as administrator (release manifest), so the updater can
  write into the install folder under Program Files.
