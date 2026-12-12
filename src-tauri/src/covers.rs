//! Cover art for Library cards.
//!
//! The image comes from the Steam CDN (`library_600x900_2x.jpg`, portrait)
//! using the appid the game was recognised with. This is an image lookup
//! only — no store client is opened and nothing is launched through a
//! store. A missing cover falls back to the gradient tile; the frontend
//! falls back to `header.jpg` first when a game has no portrait art.

use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
pub struct CoverReq {
    pub id: String,
    #[allow(dead_code)]
    pub name: String,
}

fn steam_cover(appid: &str) -> String {
    format!(
        "https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/library_600x900_2x.jpg"
    )
}

pub fn steam_header(appid: &str) -> String {
    format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/header.jpg")
}

/// Resolve cover URLs for a batch of games. Returns id -> image URL for
/// the games a cover was found for; the rest keep the gradient tile.
#[tauri::command]
pub async fn resolve_covers(games: Vec<CoverReq>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for g in games {
        if let Some(appid) = g.id.strip_prefix("steam:") {
            if !appid.is_empty() && appid.bytes().all(|b| b.is_ascii_digit()) {
                out.insert(g.id.clone(), steam_cover(appid));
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
