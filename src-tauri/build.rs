//! Release builds run elevated (many tweaks need admin: DNS, telemetry,
//! restore points, AppX removal). Dev builds stay unelevated so
//! `cargo tauri dev` works from a normal terminal.
//!
//! NOTE: build scripts see `PROFILE=release`/`debug` for the crate being
//! built — `cfg!(debug_assertions)` would be wrong here, because build
//! scripts are compiled in debug mode even for release builds.

fn main() {
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;
        let attrs = tauri_build::Attributes::new().windows_attributes(
            tauri_build::WindowsAttributes::new().app_manifest(manifest),
        );
        tauri_build::try_build(attrs).expect("failed to run tauri-build");
    } else {
        tauri_build::build()
    }
}
