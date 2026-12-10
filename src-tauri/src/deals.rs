//! Deals & free games: Epic's free-games promotions and CheapShark
//! discounts. The JSON is passed through to the frontend, which parses
//! the Epic shape (`data.Catalog.searchStore.elements`).

use serde_json::Value;

async fn fetch_json(u: &str) -> Result<Value, String> {
    reqwest::get(u).await.map_err(|e| e.to_string())?
        .error_for_status().map_err(|e| e.to_string())?
        .json().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fetch_free_games() -> Result<Value, String> {
    fetch_json("https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions?locale=en-US&country=US&allowCountries=US").await
}

#[tauri::command]
pub async fn fetch_deals() -> Result<Value, String> {
    fetch_json("https://www.cheapshark.com/api/1.0/deals?storeID=1,7,25&upperPrice=20&pageSize=12&sortBy=Savings").await
}
