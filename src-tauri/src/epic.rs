//! Epic Games account library via the community-documented legendary
//! flow. Primary sign-in (v0.5.0, Playnite-style): an in-app window opens
//! Epic's own login page and the app captures the authorization code from
//! the redirect — no pasting. Paste-a-code stays as the fallback.
//! Tokens are exchanged for the full owned library from library-service,
//! with titles/covers from the catalog bulk endpoint and real playtime
//! from the playtime endpoint. Epic offers no public API for this — these
//! are the Epic launcher's own client credentials, public knowledge used
//! by legendary/Heroic/Playnite for years. Tokens live in the app-data
//! dir; the access token lasts ~2 h and is refreshed from the refresh token.
//!
//! v0.5.0 correction: the v0.4.0 client_id was wrong
//! (`...159f3dbe0b8c7c5`); the launcher's real id is
//! `34a02cf8f4414e29b15921876da36f9a` (same secret) — Epic rejected every
//! v0.4.0 token exchange with invalid_client. Library host is the
//! `use1a` host Playnite uses.

use crate::accounts::{self, AccountGame};
use crate::launchers::LauncherGame;
use crate::launchers;
use base64::Engine;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;
use tauri::{AppHandle, WebviewUrl, WebviewWindowBuilder};

const CLIENT_ID: &str = "34a02cf8f4414e29b15921876da36f9a";
const CLIENT_SECRET: &str = "daafbccc737745039dffe53d94fc76cf";
const TOKEN_URL: &str =
    "https://account-public-service-prod03.ol.epicgames.com/account/api/oauth/token";
const LIBRARY_BASE: &str = "https://library-service.live.use1a.on.epicgames.com";
const LIBRARY_URL: &str = "https://library-service.live.use1a.on.epicgames.com/library/api/public/items";
const CATALOG_URL: &str =
    "https://catalog-public-service-prod06.ol.epicgames.com/catalog/api/shared/namespace";
const TOKENS_FILE: &str = "epic_tokens.json";

#[derive(Serialize, Deserialize, Clone)]
struct EpicTokens {
    access_token: String,
    refresh_token: String,
    account_id: String,
    display_name: String,
    expires_at: i64,
    refresh_expires_at: i64,
}

#[derive(Deserialize)]
struct TokenResp {
    access_token: String,
    refresh_token: String,
    account_id: String,
    #[serde(default)]
    display_name: String,
    expires_in: i64,
    refresh_expires: i64,
}

async fn token_exchange(client: &reqwest::Client, form: &[(&str, &str)]) -> Result<EpicTokens, String> {
    let basic = base64::engine::general_purpose::STANDARD
        .encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"));
    let resp = client
        .post(TOKEN_URL)
        .header("Authorization", format!("Basic {basic}"))
        .form(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let msg: serde_json::Value =
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        let detail = msg
            .get("errorMessage")
            .and_then(|v| v.as_str())
            .unwrap_or("Epic login failed");
        return Err(format!("{detail} ({status})"));
    }
    let t: TokenResp = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let now = accounts::now_unix();
    Ok(EpicTokens {
        access_token: t.access_token,
        refresh_token: t.refresh_token,
        account_id: t.account_id,
        display_name: t.display_name,
        expires_at: now + t.expires_in,
        refresh_expires_at: now + t.refresh_expires,
    })
}

#[tauri::command]
pub fn epic_login_url() -> String {
    format!("https://www.epicgames.com/id/login?redirectUrl=https://www.epicgames.com/id/api/redirect%3FclientId%3D{CLIENT_ID}%26responseType%3Dcode")
}

/// Primary sign-in (Playnite-style): open Epic's own login page in an
/// in-app window and capture the authorization code from the redirect to
/// `localhost/launcher/authorized?code=...`. The user types their
/// credentials into Epic's page only — Nexora never sees a password.
/// Falls back to the paste-a-code flow if this window can't complete.
#[tauri::command]
pub async fn epic_login_webview(app: AppHandle) -> Result<String, String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(1);
    let login_url = "https://www.epicgames.com/id/login?responseType=code".to_string();
    let win = WebviewWindowBuilder::new(
        &app,
        "epic-login",
        WebviewUrl::External(login_url.parse().map_err(|_| "bad Epic login URL".to_string())?),
    )
    .title("Sign in to Epic Games")
    .inner_size(580.0, 700.0)
    .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) EpicGamesLauncher")
    .on_navigation(move |url| {
        let s = url.as_str();
        // Epic redirects here after a successful login.
        if s.contains("localhost/launcher/authorized") {
            if let Some(code) = s
                .split("code=")
                .nth(1)
                .and_then(|c| c.split('&').next())
                .filter(|c| !c.is_empty())
            {
                let _ = tx.try_send(code.to_string());
                return false;
            }
        }
        true
    })
    .build()
    .map_err(|e| e.to_string())?;
    // 5 minutes to sign in; closing the window or timing out ends the wait.
    let code = tokio::time::timeout(Duration::from_secs(300), rx.recv())
        .await
        .map_err(|_| "Epic sign-in timed out or was closed — try again".to_string())?
        .ok_or("Epic sign-in window was closed — try again".to_string())?;
    let _ = win.close();
    let client = accounts::http_client()?;
    let tokens = token_exchange(
        &client,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("token_type", "eg1"),
        ],
    )
    .await?;
    let name = tokens.display_name.clone();
    accounts::save_json(&app, TOKENS_FILE, &tokens)?;
    Ok(name)
}

#[tauri::command]
pub async fn epic_exchange_code(app: AppHandle, code: String) -> Result<String, String> {
    let code = code.trim();
    if code.is_empty() || code.len() > 128 {
        return Err("paste the authorization code from the Epic sign-in page".into());
    }
    let client = accounts::http_client()?;
    let tokens = token_exchange(
        &client,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("token_type", "eg1"),
        ],
    )
    .await?;
    let name = tokens.display_name.clone();
    accounts::save_json(&app, TOKENS_FILE, &tokens)?;
    Ok(name)
}

async fn valid_access_token(app: &AppHandle, client: &reqwest::Client) -> Result<String, String> {
    let tokens: EpicTokens =
        accounts::load_json(app, TOKENS_FILE).ok_or("Epic is not connected — sign in first")?;
    if tokens.expires_at > accounts::now_unix() + 60 {
        return Ok(tokens.access_token);
    }
    let fresh = token_exchange(
        client,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &tokens.refresh_token),
            ("token_type", "eg1"),
        ],
    )
    .await?;
    accounts::save_json(app, TOKENS_FILE, &fresh)?;
    Ok(fresh.access_token)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryResp {
    #[serde(default)]
    records: Vec<LibraryRecord>,
    #[serde(default)]
    response_metadata: LibraryMeta,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LibraryMeta {
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryRecord {
    app_name: String,
    namespace: String,
    catalog_item_id: String,
    #[serde(default)]
    sandbox_type: String,
    #[serde(default)]
    platform: Vec<String>,
}

/// Title + cover for one catalog item. The bulk endpoint's shape varies
/// (object keyed by id, single item, or array), so all three are handled.
async fn catalog_title_cover(
    client: &reqwest::Client,
    namespace: &str,
    item_id: &str,
) -> Option<(String, Option<String>)> {
    let url = format!(
        "{CATALOG_URL}/{namespace}/bulk/items?id={item_id}&includeDLCDetails=true&includeMainGameDetails=true&country=US"
    );
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    let item = if let Some(obj) = v.as_object() {
        if let Some(x) = obj.get(item_id) {
            x.clone()
        } else if obj.contains_key("title") {
            v.clone()
        } else {
            obj.values().next()?.clone()
        }
    } else if let Some(arr) = v.as_array() {
        arr.first()?.clone()
    } else {
        return None;
    };
    let title = item.get("title")?.as_str()?.to_string();
    let cover = item
        .get("keyImages")
        .and_then(|k| k.as_array())
        .and_then(|imgs| {
            for pref in [
                "DieselGameBoxTall",
                "DieselGameBox",
                "Thumbnail",
                "OfferImageWide",
                "DieselStoreFrontWide",
            ] {
                if let Some(u) = imgs
                    .iter()
                    .find(|i| i.get("type").and_then(|t| t.as_str()) == Some(pref))
                    .and_then(|i| i.get("url"))
                    .and_then(|u| u.as_str())
                {
                    return Some(u.to_string());
                }
            }
            imgs.first()
                .and_then(|i| i.get("url"))
                .and_then(|u| u.as_str())
                .map(|s| s.to_string())
        });
    Some((title, cover))
}

/// Real Epic playtime: `totalTime` seconds per artifact, keyed by the
/// catalog item id. Best-effort — any failure returns an empty map and the
/// library still loads with session-tracked hours only.
async fn epic_playtime_map(
    client: &reqwest::Client,
    access: &str,
    account_id: &str,
) -> HashMap<String, f32> {
    let mut out = HashMap::new();
    let url = format!("{LIBRARY_BASE}/library/api/public/playtime/account/{account_id}/all");
    let Ok(resp) = client
        .get(url)
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
    else {
        return out;
    };
    if !resp.status().is_success() {
        return out;
    }
    let Ok(v) = resp.json::<serde_json::Value>().await else {
        return out;
    };
    let items = if let Some(arr) = v.as_array() {
        arr.clone()
    } else if let Some(arr) = v.get("items").and_then(|i| i.as_array()) {
        arr.clone()
    } else {
        return out;
    };
    for it in items {
        let (Some(id), Some(secs)) = (
            it.get("artifactId").and_then(|x| x.as_str()),
            it.get("totalTime").and_then(|x| x.as_f64()),
        ) else {
            continue;
        };
        out.insert(id.to_string(), (secs / 3600.0) as f32);
    }
    out
}

#[tauri::command]
pub async fn epic_account_library(app: AppHandle) -> Result<Vec<AccountGame>, String> {
    let client = accounts::http_client()?;
    let access = valid_access_token(&app, &client).await?;
    let account_id = accounts::load_json::<EpicTokens>(&app, TOKENS_FILE)
        .map(|t| t.account_id)
        .unwrap_or_default();
    let mut records: Vec<LibraryRecord> = vec![];
    let mut cursor: Option<String> = None;
    loop {
        let mut url = format!("{LIBRARY_URL}?includeMetadata=true");
        if let Some(c) = &cursor {
            url.push_str(&format!("&cursor={c}"));
        }
        let resp = client
            .get(&url)
            .header("Authorization", format!("Bearer {access}"))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if resp.status().as_u16() == 401 {
            return Err("Epic session expired — sign in again".into());
        }
        if !resp.status().is_success() {
            return Err(format!("Epic library returned {}", resp.status()));
        }
        let page: LibraryResp = resp.json().await.map_err(|e| e.to_string())?;
        records.extend(page.records);
        cursor = page.response_metadata.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let installed: HashMap<String, LauncherGame> = launchers::scan_launcher("Epic".into())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|g| (g.id.clone(), g))
        .collect();
    let jobs: Vec<(String, String)> = records
        .iter()
        .map(|r| (r.namespace.clone(), r.catalog_item_id.clone()))
        .collect();
    let infos = stream::iter(jobs.into_iter().map(|(ns, item)| {
        let c = client.clone();
        async move { catalog_title_cover(&c, &ns, &item).await }
    }))
    .buffer_unordered(8)
    .collect::<Vec<_>>()
    .await;
    let playtime = epic_playtime_map(&client, &access, &account_id).await;
    let mut out = vec![];
    for (rec, info) in records.iter().zip(infos) {
        if rec.namespace == "ue" || rec.sandbox_type == "PRIVATE" || rec.app_name == "1" {
            continue;
        }
        if !rec.platform.is_empty()
            && !rec
                .platform
                .iter()
                .any(|p| p == "Windows" || p == "Win32")
        {
            continue;
        }
        let id = format!("epic:{}:{}:{}", rec.namespace, rec.catalog_item_id, rec.app_name);
        let (title, cover) = match info {
            Some((t, c)) => (t, c),
            None => (rec.app_name.clone(), None),
        };
        let mut ag = AccountGame::owned(id, title, "Epic");
        ag.cover = cover;
        if let Some(h) = playtime.get(&rec.catalog_item_id) {
            ag.hours = *h;
        }
        if let Some(local) = installed.get(&ag.id) {
            ag.installed = true;
            ag.exe = local.exe.clone();
            ag.uri = local.uri.clone();
        } else {
            ag.install_uri = Some(format!(
                "com.epicgames.launcher://apps/{}%3A{}%3A{}?action=install",
                rec.namespace, rec.catalog_item_id, rec.app_name
            ));
        }
        out.push(ag);
    }
    Ok(out)
}

#[derive(Clone, Serialize)]
pub struct EpicAccount {
    pub connected: bool,
    pub display_name: String,
}

#[tauri::command]
pub fn epic_account_status(app: AppHandle) -> EpicAccount {
    match accounts::load_json::<EpicTokens>(&app, TOKENS_FILE) {
        Some(t) => EpicAccount {
            connected: true,
            display_name: t.display_name,
        },
        None => EpicAccount {
            connected: false,
            display_name: String::new(),
        },
    }
}

#[tauri::command]
pub async fn epic_disconnect(app: AppHandle) {
    // Best-effort session kill; the local tokens are deleted either way.
    if let Some(t) = accounts::load_json::<EpicTokens>(&app, TOKENS_FILE) {
        if let Ok(client) = accounts::http_client() {
            let _ = client
                .delete(format!(
                    "https://account-public-service-prod03.ol.epicgames.com/account/api/oauth/sessions/kill/{}",
                    t.access_token
                ))
                .send()
                .await;
        }
    }
    accounts::delete_file(&app, TOKENS_FILE);
}
