//! GOG account library, two routes:
//! 1. The local Galaxy database — `LibraryReleases` holds owned-but-
//!    uninstalled games when Galaxy has synced, and `GameTimes` holds
//!    playtime. No sign-in needed.
//! 2. The GOG account API (OAuth, Galaxy client credentials, unchanged
//!    for 10+ years) — `getFilteredProducts` returns the full owned list
//!    with titles and art.
//! Both routes merge with the local installed scan; titles/covers for
//! DB-route games come from the GOG product API.

use crate::accounts::{self, AccountGame};
use crate::launchers;
use crate::launchers::LauncherGame;
use futures_util::stream::{self, StreamExt};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;

const CLIENT_ID: &str = "46899977096215655";
const CLIENT_SECRET: &str = "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
const REDIRECT_ENCODED: &str = "https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient";
const TOKENS_FILE: &str = "gog_tokens.json";

#[derive(Serialize, Deserialize, Clone)]
struct GogTokens {
    access_token: String,
    refresh_token: String,
    user_id: String,
    expires_at: i64,
}

#[derive(Deserialize)]
struct GogTokenResp {
    access_token: String,
    refresh_token: String,
    user_id: String,
    expires_in: i64,
}

#[tauri::command]
pub fn gog_login_url() -> String {
    format!("https://auth.gog.com/auth?client_id={CLIENT_ID}&redirect_uri={REDIRECT_ENCODED}&response_type=code&layout=client2")
}

async fn token_exchange(client: &reqwest::Client, grant: &str, secret: &str) -> Result<GogTokens, String> {
    // Note: the token endpoint takes a GET with query params, not a POST.
    let mut url = format!(
        "https://auth.gog.com/token?client_id={CLIENT_ID}&client_secret={CLIENT_SECRET}&grant_type={grant}"
    );
    if grant == "authorization_code" {
        url.push_str(&format!("&code={secret}&redirect_uri={REDIRECT_ENCODED}"));
    } else {
        url.push_str(&format!("&refresh_token={secret}"));
    }
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("GOG login failed ({})", resp.status()));
    }
    let t: GogTokenResp = resp.json().await.map_err(|e| e.to_string())?;
    Ok(GogTokens {
        access_token: t.access_token,
        refresh_token: t.refresh_token,
        user_id: t.user_id,
        expires_at: accounts::now_unix() + t.expires_in,
    })
}

#[tauri::command]
pub async fn gog_exchange_code(app: AppHandle, code: String) -> Result<String, String> {
    let code = code.trim();
    if code.is_empty() || code.len() > 256 {
        return Err("paste the authorization code from the GOG sign-in page".into());
    }
    let client = accounts::http_client()?;
    let tokens = token_exchange(&client, "authorization_code", code).await?;
    accounts::save_json(&app, TOKENS_FILE, &tokens)?;
    Ok(tokens.user_id)
}

async fn valid_access_token(app: &AppHandle, client: &reqwest::Client) -> Result<String, String> {
    let tokens: GogTokens =
        accounts::load_json(app, TOKENS_FILE).ok_or("GOG is not connected — sign in first")?;
    if tokens.expires_at > accounts::now_unix() + 60 {
        return Ok(tokens.access_token);
    }
    // The refresh call returns a new refresh token; persist the rotated one.
    let fresh = token_exchange(client, "refresh_token", &tokens.refresh_token).await?;
    accounts::save_json(app, TOKENS_FILE, &fresh)?;
    Ok(fresh.access_token)
}

#[derive(Clone, Serialize)]
pub struct GogAccount {
    pub connected: bool,
    pub user_id: String,
}

#[tauri::command]
pub fn gog_account_status(app: AppHandle) -> GogAccount {
    match accounts::load_json::<GogTokens>(&app, TOKENS_FILE) {
        Some(t) => GogAccount {
            connected: true,
            user_id: t.user_id,
        },
        None => GogAccount {
            connected: false,
            user_id: String::new(),
        },
    }
}

#[tauri::command]
pub fn gog_disconnect(app: AppHandle) {
    accounts::delete_file(&app, TOKENS_FILE);
}

// ---------------------------------------------------------------------------
// Local Galaxy database route
// ---------------------------------------------------------------------------

struct GogDb {
    owned: Vec<i64>,
    installed: HashSet<i64>,
    playtime: HashMap<i64, f32>,
}

fn galaxy_db_path() -> Option<PathBuf> {
    let pd = std::env::var("ProgramData").ok()?;
    let p = PathBuf::from(pd)
        .join("GOG.com")
        .join("Galaxy")
        .join("storage")
        .join("galaxy-2.0.db");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn read_gog_db() -> Option<GogDb> {
    let src = galaxy_db_path()?;
    // WAL mode: copy the db AND its -wal file to temp first, read-only.
    let tmp = std::env::temp_dir().join("nexora-gog-db");
    let _ = fs::create_dir_all(&tmp);
    let dst = tmp.join("galaxy-2.0.db");
    fs::copy(&src, &dst).ok()?;
    let wal_src = src.with_file_name("galaxy-2.0.db-wal");
    if wal_src.is_file() {
        let _ = fs::copy(&wal_src, dst.with_file_name("galaxy-2.0.db-wal"));
    }
    let conn = Connection::open_with_flags(&dst, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let mut owned = vec![];
    if let Ok(mut stmt) = conn.prepare("SELECT releaseKey FROM LibraryReleases") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for row in rows.flatten() {
                if let Some(id) = row.strip_prefix("gog_").and_then(|s| s.parse::<i64>().ok()) {
                    owned.push(id);
                }
            }
        }
    }
    let mut installed = HashSet::new();
    for table in ["InstalledProducts", "InstalledBaseProducts"] {
        if let Ok(mut stmt) = conn.prepare(&format!("SELECT productID FROM {table}")) {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
                for id in rows.flatten() {
                    installed.insert(id);
                }
            }
            if !installed.is_empty() {
                break;
            }
        }
    }
    let mut playtime = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT releaseKey, minutesInGame FROM GameTimes") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0), r.get::<_, i64>(1)))
        }) {
            for row in rows.flatten() {
                if let (Ok(key), Ok(mins)) = row {
                    if let Some(id) = key.strip_prefix("gog_").and_then(|s| s.parse::<i64>().ok()) {
                        playtime.insert(id, mins as f32 / 60.0);
                    }
                }
            }
        }
    }
    Some(GogDb {
        owned,
        installed,
        playtime,
    })
}

#[derive(Deserialize, Default)]
struct GogProduct {
    #[serde(default)]
    title: String,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    images: GogImages,
}

#[derive(Deserialize, Default)]
struct GogImages {
    #[serde(default)]
    background: Option<String>,
    #[serde(default)]
    logo: Option<String>,
}

async fn gog_product(client: &reqwest::Client, id: i64) -> Option<GogProduct> {
    let resp = client
        .get(format!("https://api.gog.com/products/{id}"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json().await.ok()
}

fn https_url(u: String) -> String {
    if u.starts_with("//") {
        format!("https:{u}")
    } else {
        u
    }
}

#[tauri::command]
pub async fn gog_db_library() -> Result<Vec<AccountGame>, String> {
    let db = read_gog_db().ok_or("GOG Galaxy database not found — is GOG Galaxy installed?")?;
    if db.owned.is_empty() {
        return Ok(vec![]);
    }
    let client = accounts::http_client()?;
    let products = stream::iter(db.owned.iter().copied().map(|id| {
        let c = client.clone();
        async move { gog_product(&c, id).await }
    }))
    .buffer_unordered(8)
    .collect::<Vec<_>>()
    .await;
    let mut out = vec![];
    for (id, prod) in db.owned.iter().zip(products) {
        let (title, cover, slug) = match prod {
            Some(p) => (
                if p.title.is_empty() {
                    format!("GOG {id}")
                } else {
                    p.title
                },
                p.images.background.or(p.images.logo).map(https_url),
                p.slug,
            ),
            None => (format!("GOG {id}"), None, String::new()),
        };
        let mut ag = AccountGame::owned(format!("gog:{id}"), title, "GOG");
        ag.cover = cover;
        ag.hours = db.playtime.get(id).copied().unwrap_or(0.0);
        ag.installed = db.installed.contains(id);
        if !ag.installed {
            ag.install_url = Some(if slug.is_empty() {
                format!("https://www.gog.com/games?query={}", ag.name.replace(' ', "+"))
            } else {
                format!("https://www.gog.com/en/game/{slug}")
            });
        }
        out.push(ag);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Account API route + merged library
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilteredResp {
    #[serde(default)]
    products: Vec<FilteredProduct>,
    #[serde(default)]
    total_pages: i64,
}

#[derive(Deserialize)]
struct FilteredProduct {
    id: i64,
    title: String,
    #[serde(default)]
    image: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    works_on: WorksOn,
}

#[derive(Deserialize, Default)]
struct WorksOn {
    #[serde(rename = "Windows", default)]
    windows: bool,
}

#[tauri::command]
pub async fn gog_account_library(app: AppHandle) -> Result<Vec<AccountGame>, String> {
    let mut out: HashMap<String, AccountGame> = HashMap::new();
    if let Ok(db_games) = gog_db_library().await {
        for g in db_games {
            out.insert(g.id.clone(), g);
        }
    }
    if let Ok(client) = accounts::http_client() {
        if let Ok(access) = valid_access_token(&app, &client).await {
            let mut page = 1i64;
            loop {
                let url = format!(
                    "https://embed.gog.com/account/getFilteredProducts?mediaType=1&page={page}"
                );
                let Ok(resp) = client
                    .get(&url)
                    .header("Authorization", format!("Bearer {access}"))
                    .send()
                    .await
                else {
                    break;
                };
                if !resp.status().is_success() {
                    break;
                }
                let Ok(body): Result<FilteredResp, _> = resp.json().await else {
                    break;
                };
                let total = body.total_pages.max(1);
                for p in body.products {
                    if !p.works_on.windows {
                        continue;
                    }
                    let id = format!("gog:{}", p.id);
                    let mut ag = out
                        .remove(&id)
                        .unwrap_or_else(|| AccountGame::owned(id.clone(), p.title.clone(), "GOG"));
                    ag.name = p.title.clone();
                    if !p.image.is_empty() {
                        ag.cover = Some(https_url(p.image));
                    }
                    if !ag.installed {
                        ag.install_url = Some(if p.url.is_empty() {
                            format!("https://www.gog.com/games?query={}", p.title.replace(' ', "+"))
                        } else {
                            format!("https://www.gog.com{}", p.url)
                        });
                    }
                    out.insert(id, ag);
                }
                page += 1;
                if page > total {
                    break;
                }
            }
        }
    }
    // Installed state + launch details from the local scan.
    let local: HashMap<String, LauncherGame> = launchers::scan_launcher("GOG".into())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|g| (g.id.clone(), g))
        .collect();
    let mut list: Vec<AccountGame> = out.into_values().collect();
    for g in list.iter_mut() {
        if let Some(l) = local.get(&g.id) {
            g.installed = true;
            g.exe = l.exe.clone();
            g.uri = l.uri.clone();
            g.install_url = None;
        }
    }
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(list)
}
