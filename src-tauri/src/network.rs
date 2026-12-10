//! DNS tuning on the active network adapters (needs admin).

use crate::util::{bg, ps};
use std::net::Ipv4Addr;

#[tauri::command]
pub async fn set_dns(primary: String, secondary: String) -> Result<String, String> {
    bg(move || {
        let script = if primary.is_empty() {
            "Get-NetAdapter | Where-Object Status -eq 'Up' | ForEach-Object { Set-DnsClientServerAddress -InterfaceIndex $_.ifIndex -ResetServerAddresses }".to_string()
        } else {
            let p: Ipv4Addr = primary.parse().map_err(|_| "bad primary DNS".to_string())?;
            let s: Ipv4Addr = secondary.parse().map_err(|_| "bad secondary DNS".to_string())?;
            format!("Get-NetAdapter | Where-Object Status -eq 'Up' | ForEach-Object {{ Set-DnsClientServerAddress -InterfaceIndex $_.ifIndex -ServerAddresses ('{p}','{s}') }}")
        };
        ps(&script)
    })
    .await
}
