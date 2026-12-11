#!/usr/bin/env python3
"""Build update.json for a Nexora X release.

The app's self-updater reads this file from the GitHub release: it lists
every file in the update with its SHA-256, and the app downloads only the
files whose hash differs from the installed copy.

Usage (run from the repo root after building):
  python3 scripts/make-update-manifest.py 0.2.1 "Fixed X, added Y" \
      --exe src-tauri/target/x86_64-pc-windows-msvc/release/nexora-x.exe \
      --asset-name NEXORA-X.exe

Then upload to the GitHub release (tag v0.2.1):
  - update.json            (this file, asset name must be exactly update.json)
  - NEXORA-X.exe           (the app exe, asset name must match --asset-name)
  - Nexora-X-0.2.1-x64-setup.exe  (the full installer, for new installs)

The manifest's file path is "${EXE}" on purpose: the updater resolves it to
the running exe's real filename on the user's PC, whatever the installer
named it.
"""

import argparse
import hashlib
import json
import sys
from pathlib import Path

REPO = "Ashad-si/nexora-x"


def sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    p = argparse.ArgumentParser(description="Build update.json for a Nexora X release.")
    p.add_argument("version", help="e.g. 0.2.1 (no leading v)")
    p.add_argument("notes", help="Release notes shown in the app's update card")
    p.add_argument("--exe", required=True, help="Path to the built app exe")
    p.add_argument(
        "--asset-name",
        default="NEXORA-X.exe",
        help="Name the exe will have as a release asset (default NEXORA-X.exe)",
    )
    p.add_argument(
        "--out", default="update.json", help="Where to write the manifest (default update.json)"
    )
    args = p.parse_args()

    version = args.version.lstrip("vV")
    exe = Path(args.exe)
    if not exe.is_file():
        print(f"exe not found: {exe}", file=sys.stderr)
        return 1

    manifest = {
        "version": version,
        "notes": args.notes,
        "files": [
            {
                "path": "${EXE}",
                "sha256": sha256_of(exe),
                "size": exe.stat().st_size,
                "url": f"https://github.com/{REPO}/releases/download/v{version}/{args.asset_name}",
            }
        ],
    }
    Path(args.out).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {args.out}: version {version}, exe {exe.stat().st_size} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
