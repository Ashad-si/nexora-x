//! PC Tune-Up tweaks: reversible Windows changes behind switches.
//!
//! Each tweak is a set of actions — registry DWORDs, services to disable,
//! scheduled tasks to disable. Applying a tweak first snapshots the prior
//! state into the app-data dir, so Revert restores exactly what was there
//! (a value that did not exist is deleted again, a service gets its old
//! start type back, a task is re-enabled only if it was enabled). The
//! switch state is always read live from Windows, never from a cached
//! flag, so it stays truthful even if the user changes things elsewhere.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tauri::{AppHandle, Manager};

#[derive(Clone, Copy, PartialEq)]
enum Hive {
    Hklm,
    Hkcu,
}

enum Action {
    /// Set a registry DWORD to `dword` when applied.
    Reg {
        hive: Hive,
        key: &'static str,
        value: &'static str,
        dword: u32,
    },
    /// Disable a service (Start = 4) when applied. `default_start` is the
    /// Windows default start type, used to revert when no backup exists.
    Service {
        name: &'static str,
        default_start: u32,
    },
    /// Disable a scheduled task (full path) when applied.
    Task { path: &'static str },
}

struct Tweak {
    id: &'static str,
    name: &'static str,
    desc: &'static str,
    recommended: bool,
    actions: &'static [Action],
}

const fn reg(hive: Hive, key: &'static str, value: &'static str, dword: u32) -> Action {
    Action::Reg { hive, key, value, dword }
}
const fn svc(name: &'static str, default_start: u32) -> Action {
    Action::Service { name, default_start }
}
const fn task(path: &'static str) -> Action {
    Action::Task { path }
}

use Hive::{Hkcu, Hklm};

const APP_PRIVACY: &str = r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy";
const CDM: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";

const TWEAKS: &[Tweak] = &[
    Tweak {
        id: "ceip_down", name: "Ceip Down", desc: "Disables CEIP tasks.", recommended: true,
        actions: &[
            task(r"\Microsoft\Windows\Customer Experience Improvement Program\Consolidator"),
            task(r"\Microsoft\Windows\Customer Experience Improvement Program\KernelCeipTask"),
            task(r"\Microsoft\Windows\Customer Experience Improvement Program\UsbCeip"),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\SQMClient\Windows", "CEIPEnable", 0),
        ],
    },
    Tweak {
        id: "cortana_off", name: "Cortana Off", desc: "Removes Cortana.", recommended: true,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\Windows Search", "AllowCortana", 0),
        ],
    },
    Tweak {
        id: "diag_tasks_off", name: "Diag Tasks Off", desc: "Disables diagnostic tasks.", recommended: true,
        actions: &[
            task(r"\Microsoft\Windows\Diagnosis\Scheduled"),
            task(r"\Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector"),
            task(r"\Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticResolver"),
        ],
    },
    Tweak {
        id: "net_qos_off", name: "Net Qos Off", desc: "Disables QoS reserve.", recommended: true,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\Psched", "NonBestEffortLimit", 0),
        ],
    },
    Tweak {
        id: "telemetry_cut", name: "Telemetry Cut", desc: "Blocks telemetry pipeline.", recommended: true,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\DataCollection", "AllowTelemetry", 0),
            reg(Hklm, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection", "AllowTelemetry", 0),
        ],
    },
    Tweak {
        id: "tips_off", name: "Tips Off", desc: "Blocks tips & bloat.", recommended: true,
        actions: &[
            reg(Hkcu, CDM, "SubscribedContent-338393Enabled", 0),
            reg(Hkcu, CDM, "SubscribedContent-353694Enabled", 0),
            reg(Hkcu, CDM, "SubscribedContent-353696Enabled", 0),
            reg(Hkcu, CDM, "SoftLandingEnabled", 0),
            reg(Hkcu, CDM, "SystemPaneSuggestionsEnabled", 0),
        ],
    },
    Tweak {
        id: "biometrics_off", name: "Biometrics Off", desc: "Disables Hello/biometrics.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Biometrics", "Enabled", 0),
        ],
    },
    Tweak {
        id: "compat_tasks", name: "Compat Tasks", desc: "Disables compat tasks.", recommended: false,
        actions: &[
            task(r"\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser"),
            task(r"\Microsoft\Windows\Application Experience\ProgramDataUpdater"),
            task(r"\Microsoft\Windows\Application Experience\StartupAppTask"),
        ],
    },
    Tweak {
        id: "ct_consumer_features", name: "Ct Consumer Features", desc: "Blocks consumer features.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\CloudContent", "DisableWindowsConsumerFeatures", 1),
            reg(Hkcu, CDM, "SilentInstalledAppsEnabled", 0),
        ],
    },
    Tweak {
        id: "ct_scheduled_clean", name: "Ct Scheduled Clean", desc: "Cleans scheduled tasks.", recommended: false,
        actions: &[
            task(r"\Microsoft\Windows\Feedback\Siuf\DmClient"),
            task(r"\Microsoft\Windows\Feedback\Siuf\DmClientOnScenarioDownload"),
            task(r"\Microsoft\Windows\Maps\MapsUpdateTask"),
            task(r"\Microsoft\Windows\Application Experience\AitAgent"),
            task(r"\Microsoft\Windows\Windows Error Reporting\QueueReporting"),
        ],
    },
    Tweak {
        id: "disable_connected_user", name: "Disable Connected User", desc: "Disables Connected User.", recommended: false,
        actions: &[svc("DiagTrack", 2)],
    },
    Tweak {
        id: "disable_shared_experience", name: "Disable Shared Experience", desc: "Disables Shared Experience.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\System", "EnableCdp", 0),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\System", "EnableMmx", 0),
        ],
    },
    Tweak {
        id: "disable_telemetry_host", name: "Disable Telemetry Host", desc: "Disables Telemetry host.", recommended: false,
        actions: &[svc("dmwappushservice", 3)],
    },
    Tweak {
        id: "disable_windows_update", name: "Disable Windows Update", desc: "Pauses Windows Update.", recommended: false,
        actions: &[
            svc("wuauserv", 3),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU", "NoAutoUpdate", 1),
        ],
    },
    Tweak {
        id: "error_mute", name: "Error Mute", desc: "Turns off Error Reporting.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Microsoft\Windows\Windows Error Reporting", "Disabled", 1),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\Windows Error Reporting", "Disabled", 1),
        ],
    },
    Tweak {
        id: "experiment_lock", name: "Experiment Lock", desc: "Blocks experimentation.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Microsoft\PolicyManager\current\device\System", "AllowExperimentation", 0),
        ],
    },
    Tweak {
        id: "feedback_zero", name: "Feedback Zero", desc: "Stops feedback prompts.", recommended: false,
        actions: &[
            reg(Hkcu, r"Software\Microsoft\Siuf\Rules", "NumberOfSIUFInPeriod", 0),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\DataCollection", "DoNotShowFeedbackNotifications", 1),
        ],
    },
    Tweak {
        id: "ink_tel", name: "Ink Tel", desc: "Stops handwriting sharing.", recommended: false,
        actions: &[
            reg(Hkcu, r"Software\Microsoft\InputPersonalization", "RestrictImplicitInkCollection", 1),
            reg(Hkcu, r"Software\Microsoft\InputPersonalization", "RestrictImplicitTextCollection", 1),
            reg(Hkcu, r"Software\Microsoft\InputPersonalization\TrainedDataStore", "HarvestContacts", 0),
        ],
    },
    Tweak {
        id: "location_off", name: "Location Off", desc: "Disables location.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Sensor\Overrides\{BFA794E4-F964-4FDB-90F6-51056BFE4B44}", "SensorPermissionState", 0),
        ],
    },
    Tweak {
        id: "location_service_off", name: "Location Service Off", desc: "Stops geolocation.", recommended: false,
        actions: &[svc("lfsvc", 3)],
    },
    Tweak {
        id: "lock_down_store_app_permissions", name: "Lock Down Store App Permissions",
        desc: "Denies background location/contacts/calendar/call-history access for Store apps.", recommended: false,
        actions: &[
            reg(Hklm, APP_PRIVACY, "LetAppsAccessLocation", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessContacts", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessCalendar", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessCallHistory", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessAccountInfo", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessEmail", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessMessaging", 2),
        ],
    },
    Tweak {
        id: "net_hyperv", name: "Net Hyperv", desc: "Disables Hyper-V services.", recommended: false,
        actions: &[svc("vmms", 3), svc("vmcompute", 3)],
    },
    Tweak {
        id: "net_llmnr_off", name: "Net Llmnr Off", desc: "Disables LLMNR.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient", "EnableMulticast", 0),
        ],
    },
    Tweak {
        id: "net_mapzone", name: "Net Mapzone", desc: "Disables MapsBroker.", recommended: false,
        actions: &[
            svc("MapsBroker", 2),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\Maps", "AutoDownloadAndUpdateMapData", 0),
        ],
    },
    Tweak {
        id: "net_peernet", name: "Net Peernet", desc: "Disables BranchCache.", recommended: false,
        actions: &[svc("PeerDistSvc", 3)],
    },
    Tweak {
        id: "net_smb", name: "Net Smb", desc: "Disables SMB discovery.", recommended: false,
        actions: &[svc("fdPHost", 3), svc("FDResPub", 3)],
    },
    Tweak {
        id: "net_sms", name: "Net Sms", desc: "Disables Messaging sync.", recommended: false,
        actions: &[
            svc("MessagingService", 3),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\Messaging", "AllowMessageSync", 0),
        ],
    },
    Tweak {
        id: "net_wmdrm", name: "Net Wmdrm", desc: "Disables WMDRM online.", recommended: false,
        actions: &[
            svc("WMPNetworkSvc", 3),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\WMDRM", "DisableOnline", 1),
        ],
    },
    Tweak {
        id: "news_off", name: "News Off", desc: "Disables News & Interests.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Dsh", "AllowNewsAndInterests", 0),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\Windows Feeds", "EnableFeeds", 0),
        ],
    },
    Tweak {
        id: "nvidia_tel", name: "Nvidia Tel", desc: "Disables NVIDIA telemetry.", recommended: false,
        actions: &[svc("NvTelemetryContainer", 2)],
    },
    Tweak {
        id: "office_tel", name: "Office Tel", desc: "Disables Office telemetry.", recommended: false,
        actions: &[
            reg(Hkcu, r"Software\Policies\Microsoft\Office\16.0\osm", "EnableLogging", 0),
            reg(Hkcu, r"Software\Policies\Microsoft\Office\16.0\osm", "EnableUpload", 0),
            reg(Hkcu, r"Software\Microsoft\Office\Common\ClientTelemetry", "DisableTelemetry", 1),
        ],
    },
    Tweak {
        id: "onedrive_off", name: "Onedrive Off", desc: "Disables OneDrive sync.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\OneDrive", "DisableFileSyncNGSC", 1),
        ],
    },
    Tweak {
        id: "reputation_off", name: "Reputation Off", desc: "Turns off SmartScreen.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\System", "EnableSmartScreen", 0),
        ],
    },
    Tweak {
        id: "sensor_lock", name: "Sensor Lock", desc: "Denies camera/location.", recommended: false,
        actions: &[
            reg(Hklm, APP_PRIVACY, "LetAppsAccessCamera", 2),
            reg(Hklm, APP_PRIVACY, "LetAppsAccessLocation", 2),
        ],
    },
    Tweak {
        id: "speech_freeze", name: "Speech Freeze", desc: "Blocks speech updates.", recommended: false,
        actions: &[
            reg(Hkcu, r"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy", "HasAccepted", 0),
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\InputPersonalization", "AllowInputPersonalization", 0),
        ],
    },
    Tweak {
        id: "sqm_wipe", name: "Sqm Wipe", desc: "Clears SQM/CEIP.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Microsoft\SQMClient\Windows", "CEIPEnable", 0),
            reg(Hkcu, r"Software\Microsoft\SQMClient\Windows", "CEIPEnable", 0),
        ],
    },
    Tweak {
        id: "toast_off", name: "Toast Off", desc: "Disables toast notifications.", recommended: false,
        actions: &[
            reg(Hkcu, r"Software\Microsoft\Windows\CurrentVersion\PushNotifications", "ToastEnabled", 0),
        ],
    },
    Tweak {
        id: "upnp_ssdp_off", name: "UPnP & SSDP Off", desc: "Disables UPnP/SSDP discovery.", recommended: false,
        actions: &[svc("SSDPSRV", 3), svc("upnphost", 3)],
    },
    Tweak {
        id: "delivery_optimization_off", name: "Delivery Optimization Off", desc: "Stops Windows sharing update files with other PCs and downloading in the background.", recommended: false,
        actions: &[
            reg(Hklm, r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization", "DODownloadMode", 0),
            svc("DoSvc", 3),
        ],
    },
    Tweak {
        id: "background_apps_off", name: "Background Apps Off", desc: "Stops apps running in the background when you are not using them.", recommended: false,
        actions: &[
            reg(Hkcu, r"Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications", "GlobalUserDisabled", 1),
            reg(Hklm, APP_PRIVACY, "LetAppsRunInBackground", 2),
        ],
    },
];

// ---------------------------------------------------------------------------
// prior-state backup (app-data/tweak-backup.json)
// ---------------------------------------------------------------------------

/// What was there before a tweak was applied. `None` = did not exist.
#[derive(Default, Serialize, Deserialize)]
struct Backup {
    /// "HKLM\<key>|<value>" -> old DWORD (None = value was absent)
    reg: HashMap<String, Option<u32>>,
    /// service name -> old Start type
    svc: HashMap<String, u32>,
    /// task path -> was enabled
    task: HashMap<String, bool>,
}

type Backups = HashMap<String, Backup>;

fn backup_file(app: &AppHandle) -> std::path::PathBuf {
    let dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("nexora-x"));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("tweak-backup.json")
}

fn load_backups(app: &AppHandle) -> Backups {
    std::fs::read_to_string(backup_file(app))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_backups(app: &AppHandle, backups: &Backups) {
    if let Ok(text) = serde_json::to_string_pretty(backups) {
        let _ = std::fs::write(backup_file(app), text);
    }
}

fn reg_key_id(hive: Hive, key: &str, value: &str) -> String {
    format!("{}|{}|{}", if hive == Hklm { "HKLM" } else { "HKCU" }, key, value)
}

// ---------------------------------------------------------------------------
// Windows operations
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::{Action, Backup, Hive, Tweak};
    use crate::util::{ps, run};
    use std::collections::HashMap;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    fn root(hive: Hive) -> RegKey {
        RegKey::predef(match hive {
            Hive::Hklm => HKEY_LOCAL_MACHINE,
            Hive::Hkcu => HKEY_CURRENT_USER,
        })
    }

    pub fn reg_read(hive: Hive, key: &str, value: &str) -> Option<u32> {
        root(hive).open_subkey(key).ok()?.get_value(value).ok()
    }

    pub fn reg_write(hive: Hive, key: &str, value: &str, dword: u32) -> Result<(), String> {
        let (k, _) = root(hive).create_subkey(key).map_err(|e| e.to_string())?;
        k.set_value(value, &dword).map_err(|e| e.to_string())
    }

    pub fn reg_delete(hive: Hive, key: &str, value: &str) {
        if let Ok(k) = root(hive).open_subkey(key) {
            let _ = k.delete_value(value);
        }
    }

    fn svc_key(name: &str) -> String {
        format!(r"SYSTEM\CurrentControlSet\Services\{name}")
    }

    pub fn svc_start(name: &str) -> Option<u32> {
        reg_read(Hive::Hklm, &svc_key(name), "Start")
    }

    pub fn svc_set_start(name: &str, start: u32) -> Result<(), String> {
        reg_write(Hive::Hklm, &svc_key(name), "Start", start)
    }

    /// path -> enabled, for every task the catalog touches. A task that
    /// does not exist on this PC is simply absent from the map and counts
    /// as already disabled.
    pub fn task_states() -> HashMap<String, bool> {
        let script = "Get-ScheduledTask | Select-Object @{n='Path';e={$_.TaskPath+$_.TaskName}},@{n='State';e={$_.State.ToString()}} | ConvertTo-Json -Compress";
        let mut out = HashMap::new();
        if let Ok(json) = ps(script) {
            if let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(&json) {
                for row in rows {
                    if let (Some(p), Some(s)) = (
                        row.get("Path").and_then(|v| v.as_str()),
                        row.get("State").and_then(|v| v.as_str()),
                    ) {
                        out.insert(p.to_ascii_lowercase(), s != "Disabled");
                    }
                }
            }
        }
        out
    }

    fn task_set(path: &str, enable: bool) {
        let (dir, name) = match path.rfind('\\') {
            Some(i) => (&path[..=i], &path[i + 1..]),
            None => ("\\", path),
        };
        let verb = if enable { "Enable-ScheduledTask" } else { "Disable-ScheduledTask" };
        // Best effort: a task that does not exist on this PC is fine.
        let _ = ps(&format!(
            "{verb} -TaskPath '{dir}' -TaskName '{name}' -ErrorAction SilentlyContinue | Out-Null"
        ));
    }

    pub fn action_applied(action: &Action, tasks: &HashMap<String, bool>) -> bool {
        match action {
            Action::Reg { hive, key, value, dword } => {
                reg_read(*hive, key, value) == Some(*dword)
            }
            Action::Service { name, .. } => svc_start(name) == Some(4),
            Action::Task { path } => {
                !tasks.get(&path.to_ascii_lowercase()).copied().unwrap_or(false)
            }
        }
    }

    pub fn tweak_applied(tweak: &Tweak, tasks: &HashMap<String, bool>) -> bool {
        tweak.actions.iter().all(|a| action_applied(a, tasks))
    }

    /// Snapshot the current state of everything the tweak touches.
    pub fn snapshot(tweak: &Tweak, tasks: &HashMap<String, bool>) -> Backup {
        let mut b = Backup::default();
        for action in tweak.actions {
            match action {
                Action::Reg { hive, key, value, .. } => {
                    b.reg.insert(
                        super::reg_key_id(*hive, key, value),
                        reg_read(*hive, key, value),
                    );
                }
                Action::Service { name, default_start } => {
                    b.svc.insert(
                        name.to_string(),
                        svc_start(name).unwrap_or(*default_start),
                    );
                }
                Action::Task { path } => {
                    b.task.insert(
                        path.to_string(),
                        tasks.get(&path.to_ascii_lowercase()).copied().unwrap_or(false),
                    );
                }
            }
        }
        b
    }

    pub fn apply(tweak: &Tweak) -> Result<(), String> {
        for action in tweak.actions {
            match action {
                Action::Reg { hive, key, value, dword } => {
                    reg_write(*hive, key, value, *dword)?;
                }
                Action::Service { name, .. } => {
                    svc_set_start(name, 4)?;
                    // Stop it now too; some services refuse, that is fine —
                    // the disabled start type takes effect on next boot.
                    let _ = run("sc.exe", &["stop", name]);
                }
                Action::Task { path } => task_set(path, false),
            }
        }
        Ok(())
    }

    pub fn revert(tweak: &Tweak, backup: Option<&Backup>) -> Result<(), String> {
        for action in tweak.actions {
            match action {
                Action::Reg { hive, key, value, .. } => {
                    match backup.and_then(|b| b.reg.get(&super::reg_key_id(*hive, key, value))) {
                        Some(Some(old)) => reg_write(*hive, key, value, *old)?,
                        // Was absent before (or no backup): remove the value
                        // so Windows falls back to its own default.
                        _ => reg_delete(*hive, key, value),
                    }
                }
                Action::Service { name, default_start } => {
                    let start = backup
                        .and_then(|b| b.svc.get(*name).copied())
                        .unwrap_or(*default_start);
                    svc_set_start(name, start)?;
                }
                Action::Task { path } => {
                    let was_enabled = backup
                        .and_then(|b| b.task.get(*path).copied())
                        .unwrap_or(true);
                    if was_enabled {
                        task_set(path, true);
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// commands
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct TweakState {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub recommended: bool,
    pub applied: bool,
}

fn find(id: &str) -> Result<&'static Tweak, String> {
    TWEAKS
        .iter()
        .find(|t| t.id == id)
        .ok_or_else(|| "unknown tweak".to_string())
}

/// The tweak catalog with each switch's live state.
#[tauri::command]
pub async fn tweak_list() -> Result<Vec<TweakState>, String> {
    crate::util::bg(|| {
        #[cfg(windows)]
        let tasks = win::task_states();
        Ok(TWEAKS
            .iter()
            .map(|t| {
                #[cfg(windows)]
                let applied = win::tweak_applied(t, &tasks);
                #[cfg(not(windows))]
                let applied = false;
                TweakState {
                    id: t.id.to_string(),
                    name: t.name.to_string(),
                    desc: t.desc.to_string(),
                    recommended: t.recommended,
                    applied,
                }
            })
            .collect())
    })
    .await
}

/// Apply a tweak (switch ON). Prior state is snapshotted first — the
/// first snapshot wins, so re-applying never overwrites the true original.
#[tauri::command]
pub async fn tweak_apply(app: AppHandle, id: String) -> Result<bool, String> {
    let tweak = find(&id)?;
    crate::util::bg(move || {
        #[cfg(windows)]
        {
            let mut backups = load_backups(&app);
            if !backups.contains_key(tweak.id) {
                let tasks = win::task_states();
                backups.insert(tweak.id.to_string(), win::snapshot(tweak, &tasks));
                save_backups(&app, &backups);
            }
            win::apply(tweak)?;
            let tasks = win::task_states();
            Ok(win::tweak_applied(tweak, &tasks))
        }
        #[cfg(not(windows))]
        {
            let _ = app;
            Err("tweaks are Windows-only".to_string())
        }
    })
    .await
}

/// Revert a tweak (switch OFF / Revert button): restore the snapshotted
/// prior state, or Windows defaults when there is no snapshot.
#[tauri::command]
pub async fn tweak_revert(app: AppHandle, id: String) -> Result<bool, String> {
    let tweak = find(&id)?;
    crate::util::bg(move || {
        #[cfg(windows)]
        {
            let mut backups = load_backups(&app);
            let backup = backups.remove(tweak.id);
            win::revert(tweak, backup.as_ref())?;
            save_backups(&app, &backups);
            let tasks = win::task_states();
            Ok(win::tweak_applied(tweak, &tasks))
        }
        #[cfg(not(windows))]
        {
            let _ = app;
            Err("tweaks are Windows-only".to_string())
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalog_has_38_tweaks_6_recommended() {
        assert_eq!(TWEAKS.len(), 40);
        assert_eq!(TWEAKS.iter().filter(|t| t.recommended).count(), 6);
        let mut ids = HashSet::new();
        for t in TWEAKS {
            assert!(ids.insert(t.id), "duplicate tweak id {}", t.id);
            assert!(!t.name.is_empty() && !t.desc.is_empty());
            assert!(!t.actions.is_empty(), "{} has no actions", t.id);
        }
    }

    #[test]
    fn backup_json_round_trips() {
        let mut b = Backup::default();
        b.reg.insert("HKLM|SOFTWARE\\X|Y".into(), Some(1));
        b.reg.insert("HKCU|Software\\X|Z".into(), None);
        b.svc.insert("DiagTrack".into(), 2);
        b.task.insert(r"\Microsoft\Windows\X\Y".into(), true);
        let mut all = Backups::new();
        all.insert("telemetry_cut".into(), b);
        let text = serde_json::to_string(&all).unwrap();
        let back: Backups = serde_json::from_str(&text).unwrap();
        let b = &back["telemetry_cut"];
        assert_eq!(b.reg["HKLM|SOFTWARE\\X|Y"], Some(1));
        assert_eq!(b.reg["HKCU|Software\\X|Z"], None);
        assert_eq!(b.svc["DiagTrack"], 2);
        assert_eq!(b.task[r"\Microsoft\Windows\X\Y"], true);
    }

    #[test]
    fn find_rejects_unknown_ids() {
        assert!(find("telemetry_cut").is_ok());
        assert!(find("rm_rf").is_err());
    }
}
