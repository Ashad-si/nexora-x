//! Deals & free games, unified across Steam, Epic and GOG.
//!
//! Free games:
//! - Epic: the free-games promotions endpoint (currently free only).
//! - Steam: the store search endpoint with `maxprice=free`, top 50 by
//!   reviews; titles/appids are parsed out of its `results_html`.
//! - GOG: the embed catalogue filtered to free products.
//! Discounts: CheapShark, one request each for Steam, GOG and Epic,
//! paid discounts only (no $0 freebies).
//! CheapShark rejects requests without a descriptive User-Agent, which is
//! why the Discounts tab used to come back empty — every request here
//! carries one.
//!
//! Every source is best-effort: a failed source is skipped, never an
//! error for the whole tab.

use serde::Serialize;
use serde_json::Value;

#[derive(Serialize, Clone)]
pub struct FreeGame {
    pub title: String,
    pub store: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct Deal {
    pub title: String,
    pub store: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub sale_price: String,
    pub normal_price: String,
    pub savings: i64,
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("NEXORA-X/0.8.0 (https://github.com/Ashad-si/nexora-x)")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn fetch_json(u: &str) -> Result<Value, String> {
    http()
        .get(u)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

// ---------------------------------------------------------------------------
// free games
// ---------------------------------------------------------------------------
async fn epic_free() -> Vec<FreeGame> {
    let Ok(j) = fetch_json("https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions?locale=en-US&country=US&allowCountries=US").await else {
        return Vec::new();
    };
    let Some(elements) = j
        .get("data")
        .and_then(|d| d.get("Catalog"))
        .and_then(|c| c.get("searchStore"))
        .and_then(|s| s.get("elements"))
        .and_then(|e| e.as_array())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in elements {
        let free = e
            .get("price")
            .and_then(|p| p.get("totalPrice"))
            .and_then(|p| p.get("discountPrice"))
            .and_then(|p| p.as_i64())
            == Some(0);
        let has_offer = e
            .get("promotions")
            .and_then(|p| p.get("promotionalOffers"))
            .and_then(|o| o.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if !free || !has_offer {
            continue;
        }
        let title = e
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        if title.is_empty() {
            continue;
        }
        let images = e
            .get("keyImages")
            .and_then(|k| k.as_array())
            .cloned()
            .unwrap_or_default();
        let image = ["OfferImageTall", "Thumbnail", "OfferImageWide", "DieselStoreFrontWide"]
            .iter()
            .find_map(|want| {
                images.iter().find(|i| {
                    i.get("type").and_then(|t| t.as_str()) == Some(*want)
                })
            })
            .or_else(|| images.first())
            .and_then(|i| i.get("url"))
            .and_then(|u| u.as_str())
            .map(|s| s.to_string());
        let ends = e
            .get("promotions")
            .and_then(|p| p.get("promotionalOffers"))
            .and_then(|o| o.as_array())
            .and_then(|a| a.first())
            .and_then(|o| o.get("promotionalOffers"))
            .and_then(|o| o.as_array())
            .and_then(|a| a.first())
            .and_then(|o| o.get("endDate"))
            .and_then(|d| d.as_str())
            .and_then(|d| d.get(..10))
            .map(|s| format!("Ends {s}"));
        out.push(FreeGame {
            title,
            store: "Epic".into(),
            url: "https://store.epicgames.com/free-games".into(),
            image,
            ends,
        });
    }
    out
}

/// Parse Steam's search HTML: appids and titles, in document order.
fn parse_steam_free(html: &str) -> Vec<(String, String)> {
    let appids: Vec<&str> = {
        let mut v = Vec::new();
        let mut rest = html;
        while let Some(i) = rest.find("data-ds-appid=\"") {
            rest = &rest[i + 15..];
            if let Some(end) = rest.find('"') {
                v.push(&rest[..end]);
                rest = &rest[end..];
            } else {
                break;
            }
        }
        v
    };
    let titles: Vec<String> = {
        let mut v = Vec::new();
        let mut rest = html;
        while let Some(i) = rest.find("<span class=\"title\">") {
            rest = &rest[i + 20..];
            if let Some(end) = rest.find("</span>") {
                v.push(decode_entities(&rest[..end]));
                rest = &rest[end..];
            } else {
                break;
            }
        }
        v
    };
    appids
        .into_iter()
        .zip(titles)
        .map(|(a, t)| (a.to_string(), t))
        .collect()
}

async fn steam_free() -> Vec<FreeGame> {
    let url = "https://store.steampowered.com/search/results/?query&start=0&count=50&dynamic_data=&sort_by=Reviews_DESC&maxprice=free&category1=998&infinite=1";
    let Ok(j) = fetch_json(url).await else {
        return Vec::new();
    };
    let Some(html) = j.get("results_html").and_then(|h| h.as_str()) else {
        return Vec::new();
    };
    parse_steam_free(html)
        .into_iter()
        .map(|(appid, title)| FreeGame {
            url: format!("https://store.steampowered.com/app/{appid}/"),
            image: Some(format!(
                "https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/library_600x900_2x.jpg"
            )),
            title,
            store: "Steam".into(),
            ends: None,
        })
        .collect()
}

async fn gog_free() -> Vec<FreeGame> {
    let mut out = Vec::new();
    for page in 1..=3 {
        let Ok(j) = fetch_json(&format!(
            "https://embed.gog.com/games/ajax/filtered?mediaType=game&sort=popularity&page={page}"
        ))
        .await
        else {
            break;
        };
        let Some(products) = j.get("products").and_then(|p| p.as_array()) else {
            break;
        };
        if products.is_empty() {
            break;
        }
        for p in products {
            let is_free = p
                .get("price")
                .and_then(|x| x.get("isFree"))
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            if !is_free {
                continue;
            }
            let title = p
                .get("title")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                continue;
            }
            let image = p
                .get("image")
                .and_then(|i| i.as_str())
                .map(|i| {
                    if i.starts_with("//") {
                        format!("https:{i}")
                    } else {
                        i.to_string()
                    }
                });
            let url = p
                .get("url")
                .and_then(|u| u.as_str())
                .map(|u| format!("https://www.gog.com{u}"))
                .unwrap_or_else(|| "https://www.gog.com/en/games".to_string());
            out.push(FreeGame {
                title,
                store: "GOG".into(),
                url,
                image,
                ends: None,
            });
        }
    }
    out
}

#[tauri::command]
pub async fn fetch_free_games() -> Vec<FreeGame> {
    let (a, b, c) = futures_util::join!(epic_free(), steam_free(), gog_free());
    let mut out = a;
    out.extend(b);
    out.extend(c);
    out
}

// ---------------------------------------------------------------------------
// discounts: real paid discounts from Steam, GOG and Epic via CheapShark
// (one request per store so every store is represented, merged and
// de-duplicated). lowerPrice=1 + sortBy=Deal Rating is essential:
// sortBy=Savings alone fills the whole page with $0.00 / -100% Epic
// freebies, which belong in the Free tab, not Discounts (reported
// 2026-12-15). G2G has no public buyer API and its listings are
// JS-rendered behind bot protection, so it cannot be a live source;
// CheapShark's authorised retailers are.
// The command returns Err (not an empty list) when every fetch fails,
// so the UI can show the reason instead of "Nothing right now".
// ---------------------------------------------------------------------------
fn parse_deals(j: &Value) -> Vec<Deal> {
    let store = |id: i64| match id {
        1 => "Steam",
        7 => "GOG",
        25 => "Epic",
        _ => "Store",
    };
    let Some(arr) = j.as_array() else { return Vec::new() };
    arr.iter()
        .filter_map(|d| {
            let title = d.get("title")?.as_str()?.to_string();
            // CheapShark sends storeID as a string ("25"), not a number.
            let store_id = d
                .get("storeID")
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|t| t.parse().ok())))?;
            let sale = d.get("salePrice")?.as_str()?.to_string();
            let normal = d.get("normalPrice")?.as_str()?.to_string();
            // Discounts means paid games on sale: drop $0 / -100% freebies.
            let sale_f: f64 = sale.parse().ok()?;
            if sale_f <= 0.0 {
                return None;
            }
            let savings = d
                .get("savings")
                .and_then(|s| s.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|f| f.round() as i64)
                .unwrap_or(0);
            if savings <= 0 || savings >= 100 {
                return None;
            }
            let deal_id = d.get("dealID")?.as_str()?;
            let thumb = d.get("thumb").and_then(|t| t.as_str()).unwrap_or("");
            // CheapShark thumbs are small Steam capsules; upgrade Steam ones
            // to the portrait library art when the appid is in the URL.
            let image = {
                let appid = thumb
                    .split("steam/apps/")
                    .nth(1)
                    .and_then(|r| r.split('/').next())
                    .filter(|a| !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()));
                match appid {
                    Some(a) => Some(format!(
                        "https://cdn.cloudflare.steamstatic.com/steam/apps/{a}/library_600x900_2x.jpg"
                    )),
                    None if !thumb.is_empty() => Some(decode_entities(thumb)),
                    None => None,
                }
            };
            Some(Deal {
                title,
                store: store(store_id).into(),
                url: format!("https://www.cheapshark.com/redirect?dealID={deal_id}"),
                image,
                sale_price: sale,
                normal_price: normal,
                savings,
            })
        })
        .collect()
}

#[tauri::command]
pub async fn fetch_deals() -> Result<Vec<Deal>, String> {
    // Steam=1, GOG=7, Epic=25 on CheapShark.
    let url = |id: i64| {
        format!(
            "https://www.cheapshark.com/api/1.0/deals?storeID={id}&upperPrice=30&lowerPrice=1&pageSize=12&sortBy=Deal%20Rating&onSale=1"
        )
    };
    let (u1, u7, u25) = (url(1), url(7), url(25));
    let (steam, gog, epic) =
        futures_util::join!(fetch_json(&u1), fetch_json(&u7), fetch_json(&u25));
    let mut deals: Vec<Deal> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for r in [steam, gog, epic] {
        match r {
            Ok(j) => deals.extend(parse_deals(&j)),
            Err(e) => errors.push(e),
        }
    }
    if deals.is_empty() {
        return Err(format!(
            "could not load discounts: {}",
            errors.first().cloned().unwrap_or_else(|| "no deals returned".into())
        ));
    }
    // Cheapest copy of each title wins; biggest saving first.
    deals.sort_by(|a, b| {
        let pa: f64 = a.sale_price.parse().unwrap_or(f64::MAX);
        let pb: f64 = b.sale_price.parse().unwrap_or(f64::MAX);
        pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut seen = std::collections::HashSet::new();
    deals.retain(|d| seen.insert(d.title.to_lowercase()));
    deals.sort_by(|a, b| b.savings.cmp(&a.savings));
    deals.truncate(24);
    Ok(deals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_free_html_parses_appids_and_titles() {
        let html = r#"<a href="x" data-ds-appid="730" data-ds-itemkey="App_730"><div class="responsive_search_name_combined"><div class="col search_name ellipsis"><span class="title">Counter-Strike 2</span><p><span class="platform_img win"></span></p></div></div></a><a href="y" data-ds-appid="570"><div class="col search_name ellipsis"><span class="title">Dota 2 &amp; Friends</span></div></a>"#;
        let rows = parse_steam_free(html);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], ("730".to_string(), "Counter-Strike 2".to_string()));
        assert_eq!(rows[1], ("570".to_string(), "Dota 2 & Friends".to_string()));
    }

    #[test]
    fn entities_decode() {
        assert_eq!(decode_entities("A &amp; B &#39;C&#39;"), "A & B 'C'");
    }
}
