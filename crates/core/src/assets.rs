//! Hero, item and map data from the community Deadlock API (deadlock-api.com).
//!
//! Item and ability ids match the `m_nSubclassID` values in replays, and hero
//! ids match `m_nHeroID`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const API: &str = "https://api.deadlock-api.com/v1";

#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("erro de rede: {0}")]
    Http(#[from] reqwest::Error),
    #[error("deadlock-api respondeu {0}")]
    Status(u16),
    #[error("resposta inválida do deadlock-api: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    /// Seconds since the Unix epoch when this was downloaded.
    pub fetched_at: u64,
    pub heroes: BTreeMap<i64, HeroAsset>,
    pub items: BTreeMap<u32, ItemAsset>,
    pub map: Option<MapAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeroAsset {
    pub id: i64,
    pub name: String,
    pub icon: Option<String>,
    pub card: Option<String>,
    pub hero_type: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemAsset {
    pub id: u32,
    pub name: String,
    pub class_name: String,
    /// `upgrade` for shop items, `ability` for hero abilities.
    pub kind: String,
    /// `weapon`, `vitality` or `spirit` for shop items.
    pub slot: Option<String>,
    pub tier: Option<u8>,
    pub cost: Option<u32>,
    pub active: bool,
    pub shopable: bool,
    /// Plain-text description plus the main stats.
    pub summary: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapAsset {
    /// World units from the map center to the image edge.
    pub radius: f32,
    pub image: String,
}

/// Public-match statistics for one item on one hero.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemStat {
    pub item_id: u32,
    pub wins: u64,
    pub matches: u64,
    pub avg_buy_time_s: f32,
}

impl ItemStat {
    pub fn win_rate(&self) -> f32 {
        self.wins as f32 / self.matches.max(1) as f32
    }
}

async fn get(http: &reqwest::Client, url: &str) -> Result<Value, AssetError> {
    let res = http.get(url).send().await?;
    if !res.status().is_success() {
        return Err(AssetError::Status(res.status().as_u16()));
    }
    Ok(res.json().await?)
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Remove HTML tags (including inline SVG icons) and collapse whitespace.
pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut depth_svg = 0usize;
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        if depth_svg == 0 {
            out.push_str(&rest[..start]);
        }
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        if tag.starts_with("svg") {
            depth_svg += 1;
        } else if tag.starts_with("/svg") {
            depth_svg = depth_svg.saturating_sub(1);
        } else if depth_svg == 0 && (tag.starts_with("br") || tag.starts_with("/p")) {
            out.push(' ');
        }
        rest = &rest[start + end + 1..];
    }
    if depth_svg == 0 {
        out.push_str(rest);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn item_summary(v: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(desc) = v.pointer("/description/desc").and_then(Value::as_str) {
        let text = strip_html(desc);
        if !text.is_empty() {
            parts.push(text);
        }
    }
    let mut stats: Vec<String> = Vec::new();
    if let Some(props) = v.get("properties").and_then(Value::as_object) {
        for p in props.values() {
            let Some(label) = p.get("label").and_then(Value::as_str) else {
                continue;
            };
            let section = p.get("tooltip_section").and_then(Value::as_str).unwrap_or("");
            if !matches!(section, "innate" | "passive" | "active") {
                continue;
            }
            let value = match p.get("value") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => continue,
            };
            if value.is_empty() || value == "0" || value == "0.0" {
                continue;
            }
            let postfix = p.get("postfix").and_then(Value::as_str).unwrap_or("");
            let postfix = if value.ends_with(postfix.trim()) { "" } else { postfix };
            let stat = format!("{label} {value}{postfix}");
            if !stats.iter().any(|s| s.starts_with(label)) {
                stats.push(stat);
            }
        }
    }
    stats.truncate(5);
    if !stats.is_empty() {
        parts.push(stats.join(", "));
    }
    parts.join(" | ")
}

pub async fn fetch_catalog(now_unix: u64) -> Result<Catalog, AssetError> {
    let http = reqwest::Client::new();
    let heroes_raw = get(&http, &format!("{API}/assets/heroes?language=english")).await?;
    let items_raw = get(&http, &format!("{API}/assets/items?language=english")).await?;
    let map_raw = get(&http, &format!("{API}/assets/map")).await.ok();

    let mut heroes = BTreeMap::new();
    for h in heroes_raw.as_array().into_iter().flatten() {
        let Some(id) = h.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let images = h.get("images").cloned().unwrap_or(Value::Null);
        heroes.insert(
            id,
            HeroAsset {
                id,
                name: str_field(h, "name").unwrap_or_default(),
                icon: str_field(&images, "icon_image_small_webp")
                    .or_else(|| str_field(&images, "icon_image_small")),
                card: str_field(&images, "icon_hero_card_webp")
                    .or_else(|| str_field(&images, "icon_hero_card")),
                hero_type: str_field(h, "hero_type"),
                tags: h
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|t| t.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default(),
            },
        );
    }

    let mut items = BTreeMap::new();
    for i in items_raw.as_array().into_iter().flatten() {
        let kind = str_field(i, "type").unwrap_or_default();
        if kind != "upgrade" && kind != "ability" {
            continue;
        }
        let Some(id) = i.get("id").and_then(Value::as_u64) else {
            continue;
        };
        items.insert(
            id as u32,
            ItemAsset {
                id: id as u32,
                name: str_field(i, "name")
                    .filter(|n| !n.starts_with("upgrade_"))
                    .unwrap_or_else(|| crate::parse::prettify(&str_field(i, "class_name").unwrap_or_default())),
                class_name: str_field(i, "class_name").unwrap_or_default(),
                slot: str_field(i, "item_slot_type"),
                tier: i.get("item_tier").and_then(Value::as_u64).map(|t| t as u8),
                cost: i.get("cost").and_then(Value::as_u64).map(|c| c as u32),
                active: i.get("is_active_item").and_then(Value::as_bool).unwrap_or(false),
                shopable: i.get("shopable").and_then(Value::as_bool).unwrap_or(false),
                summary: item_summary(i),
                icon: str_field(i, "image_webp")
                    .or_else(|| str_field(i, "image"))
                    .or_else(|| str_field(i, "shop_image_webp"))
                    .or_else(|| str_field(i, "shop_image")),
                kind,
            },
        );
    }

    let map = map_raw.and_then(|m| {
        Some(MapAsset {
            radius: m.get("radius")?.as_f64()? as f32,
            image: m.pointer("/images/minimap").and_then(Value::as_str)?.to_string(),
        })
    });

    Ok(Catalog {
        fetched_at: now_unix,
        heroes,
        items,
        map,
    })
}

/// Item win rates for `hero_id` in public matches since `since_unix`.
pub async fn fetch_item_stats(hero_id: i64, since_unix: u64) -> Result<Vec<ItemStat>, AssetError> {
    let http = reqwest::Client::new();
    let url = format!(
        "{API}/analytics/item-stats?hero_id={hero_id}&min_unix_timestamp={since_unix}&min_matches=100"
    );
    let v = get(&http, &url).await?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(ItemStat {
                item_id: r.get("item_id")?.as_u64()? as u32,
                wins: r.get("wins")?.as_u64()?,
                matches: r.get("matches")?.as_u64()?,
                avg_buy_time_s: r.get("avg_buy_time_s").and_then(Value::as_f64).unwrap_or(0.0)
                    as f32,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_tags_and_svg() {
        let html = r#"Your <svg width="1"><path d="M1"/></svg><span class="x">Bullet</span> hits<br>apply -35%"#;
        assert_eq!(strip_html(html), "Your Bullet hits apply -35%");
    }
}
