//! Cover art for library / launcher / deals cards.
//!
//! Sources (best effort — a missing cover falls back to the gradient tile):
//! - Steam: the official Steam CDN, `library_600x900_2x.jpg` (portrait).
//!   No HTTP needed; the URL is built from the appid. The frontend falls
//!   back to `header.jpg` and then to the gradient if a game has no
//!   portrait art.
//! - GOG: `api.gog.com/products/<id>` returns an `images.background`.
//! - Epic: the store GraphQL `catalogOffer` lookup by namespace + offer
//!   id returns `keyImages` (portrait `OfferImageTall` preferred).
//! - Ubisoft / EA: no public cover API, so no cover is returned.

use serde::Deserialize;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

#[derive(Deserialize)]
pub struct CoverReq {
    pub id: String,
    pub launcher: String,
    #[allow(dead_code)]
    pub name: String,
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("NEXORA-X/0.3.0")
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn steam_cover(appid: &str) -> String {
    format!(
        "https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/library_600x900_2x.jpg"
    )
}

pub fn steam_header(appid: &str) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/header.jpg")
}

async fn gog_cover(id: String) -> Option<String> {
    let v: serde_json::Value = http()
        .get(format!("https://api.gog.com/products/{id}"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let img = v
        .get("images")?
        .get("background")
        .or_else(|| v.get("images")?.get("logo"))
        .and_then(|x| x.as_str())?;
    Some(if img.starts_with("//") {
        format!("https:{img}")
    } else {
        img.to_string()
    })
}

async fn epic_cover(id: String) -> Option<String> {
    // id looks like "epic:<namespace>:<item>:<app>".
    let parts: Vec<&str> = id.split(':').collect();
    if parts.len() < 4 {
        return None;
    }
    let (namespace, offer_id) = (parts[1], parts[2]);
    let body = serde_json::json!({
        "query": "query($namespace: String!, $offerId: String!) { Catalog { catalogOffer(namespace: $namespace, id: $offerId) { keyImages { type url } } } }",
        "variables": { "namespace": namespace, "offerId": offer_id },
    });
    let v: serde_json::Value = http()
        .post("https://store.epicgames.com/graphql")
        .json(&body)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let images = v
        .get("data")?
        .get("Catalog")?
        .get("catalogOffer")?
        .get("keyImages")?
        .as_array()?;
    let pick = ["OfferImageTall", "DieselGameBoxTall", "Thumbnail", "OfferImageWide"]
        .iter()
        .find_map(|want| {
            images.iter().find(|i| {
                i.get("type").and_then(|t| t.as_str()) == Some(*want)
            })
        })
        .or_else(|| images.first())?;
    pick.get("url").and_then(|u| u.as_str()).map(|s| s.to_string())
}

/// Resolve cover URLs for a batch of games. Returns id -> image URL for
/// the games a cover was found for; the rest keep the gradient tile.
#[tauri::command]
pub async fn resolve_covers(games: Vec<CoverReq>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut jobs: Vec<(String, Pin<Box<dyn Future<Output = Option<String>> + Send>>)> =
        Vec::new();
    for g in games {
        match g.launcher.as_str() {
            "Steam" => {
                if let Some(appid) = g.id.strip_prefix("steam:") {
                    if !appid.is_empty() && appid.bytes().all(|b| b.is_ascii_digit()) {
                        out.insert(g.id.clone(), steam_cover(appid));
                    }
                }
            }
            "GOG" => {
                if let Some(id) = g.id.strip_prefix("gog:") {
                    jobs.push((g.id.clone(), Box::pin(gog_cover(id.to_string()))));
                }
            }
            "Epic" => {
                jobs.push((g.id.clone(), Box::pin(epic_cover(g.id.clone()))));
            }
            _ => {}
        }
    }
    if !jobs.is_empty() {
        let results = futures_util::future::join_all(
            jobs.into_iter()
                .map(|(id, fut)| async move { (id, fut.await) }),
        )
        .await;
        for (id, cover) in results {
            if let Some(url) = cover {
                out.insert(id, url);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_cover_url_is_portrait_cdn() {
        assert_eq!(
            steam_cover("620"),
            "https://cdn.cloudflare.steamstatic.com/steam/apps/620/library_600x900_2x.jpg"
        );
        assert_eq!(
            steam_header("620"),
            "https://cdn.cloudflare.steamstatic.com/steam/apps/620/header.jpg"
        );
    }
}
