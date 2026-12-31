//! How one match compares with other players of the same hero at the same
//! rank, from the deadlock-api.com analytics.
//!
//! The reference is every public match of the hero in the last
//! `WINDOW_DAYS` days whose average badge falls in the player's rank tier.
//! The API returns percentiles over single matches, so the percentile of a
//! value is interpolated between them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets::AssetError;
use crate::farm::STEAM64_BASE;
use crate::history::HistoryEntry;
use crate::model::Match;

const API: &str = "https://api.deadlock-api.com/v1";
pub const WINDOW_DAYS: u64 = 30;
/// Below this many matches in the rank tier, the neighbouring tiers are added.
pub const MIN_SAMPLES: i64 = 300;
/// Curve points averaged over fewer snapshots are dropped (only the longest matches reach them).
const MIN_CURVE_SAMPLES: i64 = 50;
/// z-score of the 25th/75th percentile of a normal distribution.
const Z_QUARTILE: f64 = 0.674_49;
const MAX_BADGE: i64 = 116;

/// The comparison for one player in one match. Shape shared with the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Benchmark {
    /// Badge the comparison is for: at match time when the API has it, else the current one.
    pub badge: Option<i64>,
    /// Official rank name plus subrank, e.g. "Arcanist 6".
    pub badge_label: String,
    pub hero_id: i64,
    /// Matches of the hero in the reference (snapshots at the earliest curve point).
    pub matches_sampled: Option<i64>,
    pub metrics: Vec<BenchMetric>,
    pub curve: Vec<CurvePoint>,
    /// Full request URLs the comparison is based on.
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchMetric {
    pub key: String,
    pub label: String,
    pub unit: String,
    pub value: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    /// 0-100, oriented so higher is better: for a "lower" metric it is `100 - raw percentile`.
    pub percentile: f64,
    /// "higher" or "lower".
    pub better: String,
}

/// Net worth of the reference at one point of the match.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurvePoint {
    /// Seconds of game time.
    pub t: f32,
    /// The API only gives mean and standard deviation per point: this is the mean.
    pub net_worth_p50: f64,
    /// Normal approximation, mean ∓ 0.674 std.
    pub net_worth_p25: Option<f64>,
    pub net_worth_p75: Option<f64>,
}

/// One metric's distribution over single matches, as the API returns it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetricValues {
    pub avg: Option<f64>,
    pub std: Option<f64>,
    pub percentile1: Option<f64>,
    pub percentile5: Option<f64>,
    pub percentile10: Option<f64>,
    pub percentile25: Option<f64>,
    pub percentile50: Option<f64>,
    pub percentile75: Option<f64>,
    pub percentile90: Option<f64>,
    pub percentile95: Option<f64>,
    pub percentile99: Option<f64>,
}

impl MetricValues {
    /// (percentile, value) pairs the API filled in, in order.
    fn points(&self) -> Vec<(f64, f64)> {
        [
            (1.0, self.percentile1),
            (5.0, self.percentile5),
            (10.0, self.percentile10),
            (25.0, self.percentile25),
            (50.0, self.percentile50),
            (75.0, self.percentile75),
            (90.0, self.percentile90),
            (95.0, self.percentile95),
            (99.0, self.percentile99),
        ]
        .into_iter()
        .filter_map(|(p, v)| Some((p, v.filter(|v| v.is_finite())?)))
        .collect()
    }
}

/// Where `value` falls in a distribution known by some percentiles, 0-100.
/// Linear between the known percentiles; a value shared by several of them
/// (common with small integer counts) gets the middle of that range. Values
/// beyond the 1st/99th percentile are clamped to 0.5/99.5.
pub fn estimate_percentile(points: &[(f64, f64)], value: f64) -> Option<f64> {
    let (first, last) = (points.first()?, points.last()?);
    if value < first.1 {
        return Some((first.0 / 2.0).max(0.5));
    }
    if value > last.1 {
        return Some(((100.0 + last.0) / 2.0).min(99.5));
    }
    let equal: Vec<f64> = points.iter().filter(|p| p.1 == value).map(|p| p.0).collect();
    if let (Some(lo), Some(hi)) = (equal.first(), equal.last()) {
        return Some((lo + hi) / 2.0);
    }
    let i = points.windows(2).position(|w| w[0].1 < value && value < w[1].1)?;
    let (a, b) = (points[i], points[i + 1]);
    Some(a.0 + (b.0 - a.0) * (value - a.1) / (b.1 - a.1))
}

/// Raw net worth curve point, as the API returns it with `resolution=0`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RawCurvePoint {
    game_time: f64,
    net_worth_avg: f64,
    net_worth_std: f64,
    samples: i64,
}

/// Reference data for one hero and rank tier. Cache it: it is costly to query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reference {
    pub hero_id: i64,
    pub tier: i64,
    pub min_badge: i64,
    pub max_badge: i64,
    /// Official English rank name of `tier`, e.g. "Arcanist".
    pub rank_name: String,
    pub matches_sampled: Option<i64>,
    pub metrics: BTreeMap<String, MetricValues>,
    pub curve: Vec<CurvePoint>,
    pub sources: Vec<String>,
}

/// The badge a comparison is for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BadgeInfo {
    pub badge: i64,
    /// True when read from the match itself, false when it is the current rank.
    pub at_match: bool,
    pub source: String,
}

pub fn account_id(steam_id: u64) -> Option<u64> {
    steam_id.checked_sub(STEAM64_BASE).filter(|&a| a > 0 && a <= u32::MAX as u64)
}

async fn get(url: &str) -> Result<Value, AssetError> {
    let res = crate::history::http().get(url).send().await?;
    if !res.status().is_success() {
        return Err(AssetError::Status(res.status().as_u16()));
    }
    Ok(res.json().await?)
}

/// Badge shown after `match_id`, read from the player's match history.
pub fn badge_at_match(history: &[HistoryEntry], account_id: u64, match_id: u64) -> Option<BadgeInfo> {
    let badge = history
        .iter()
        .find(|e| e.match_id == match_id)?
        .ranked_display_badge
        .filter(|&b| b >= 10)?;
    Some(BadgeInfo {
        badge,
        at_match: true,
        source: format!("{API}/players/{account_id}/match-history"),
    })
}

/// The player's current rank. `Ok(None)` when unranked.
pub async fn fetch_current_badge(account_id: u64) -> Result<Option<BadgeInfo>, AssetError> {
    let url = format!("{API}/players/{account_id}/rank");
    let v = get(&url).await?;
    Ok(v.get("badge")
        .and_then(Value::as_i64)
        .filter(|&b| b >= 10)
        .map(|badge| BadgeInfo { badge, at_match: false, source: url }))
}

/// Badge at `match_id` from the match history, or the current rank when the
/// match has none (unranked, or not in the history). `Ok(None)` when unranked.
pub async fn fetch_badge(account_id: u64, match_id: Option<u64>) -> Result<Option<BadgeInfo>, AssetError> {
    if let Some(match_id) = match_id
        // A failure here only loses the match-time badge; the current rank still works.
        && let Ok(history) = crate::history::fetch_history(account_id).await
        && let Some(b) = badge_at_match(&history, account_id, match_id)
    {
        return Ok(Some(b));
    }
    fetch_current_badge(account_id).await
}

fn badge_range(tier: i64, widen: bool) -> (i64, i64) {
    let spread = i64::from(widen);
    (
        ((tier - spread) * 10 + 1).max(1),
        ((tier + spread) * 10 + 6).min(MAX_BADGE),
    )
}

/// Reference for `hero_id` in the tier of `badge`, over the last `WINDOW_DAYS`
/// days before `now_unix`. `Ok(None)` when the API has no matches for it.
pub async fn fetch_reference(hero_id: i64, badge: i64, now_unix: u64) -> Result<Option<Reference>, AssetError> {
    let tier = badge / 10;
    if tier <= 0 || hero_id <= 0 {
        return Ok(None);
    }
    // Whole days, so the same query repeats exactly and hits the API's cache.
    let since = (now_unix.saturating_sub(WINDOW_DAYS * 86_400)) / 86_400 * 86_400;
    let mut sources = Vec::new();

    let ranks_url = format!("{API}/assets/ranks");
    let rank_name = get(&ranks_url)
        .await
        .ok()
        .and_then(|v| {
            v.as_array()?
                .iter()
                .find(|r| r.get("tier").and_then(Value::as_i64) == Some(tier))?
                .get("name")?
                .as_str()
                .map(str::to_owned)
        });
    if rank_name.is_some() {
        sources.push(ranks_url);
    }

    let mut widen = false;
    let (min_badge, max_badge, raw_curve) = loop {
        let (lo, hi) = badge_range(tier, widen);
        let url = format!(
            "{API}/analytics/player-performance-curve?hero_ids={hero_id}&min_average_badge={lo}\
             &max_average_badge={hi}&min_unix_timestamp={since}&resolution=0"
        );
        let raw: Vec<RawCurvePoint> = serde_json::from_value(get(&url).await?).unwrap_or_default();
        let samples = raw.iter().map(|p| p.samples).max().unwrap_or(0);
        if samples >= MIN_SAMPLES || widen {
            sources.push(url);
            break (lo, hi, raw);
        }
        widen = true;
    };
    let matches_sampled = raw_curve.iter().map(|p| p.samples).max().filter(|&n| n > 0);
    if matches_sampled.is_none() {
        return Ok(None);
    }
    let curve = raw_curve
        .iter()
        .filter(|p| p.samples >= MIN_CURVE_SAMPLES)
        .map(|p| {
            let spread = (p.net_worth_std > 0.0).then_some(p.net_worth_std * Z_QUARTILE);
            CurvePoint {
                t: p.game_time as f32,
                net_worth_p50: p.net_worth_avg,
                net_worth_p25: spread.map(|s| (p.net_worth_avg - s).max(0.0)),
                net_worth_p75: spread.map(|s| p.net_worth_avg + s),
            }
        })
        .collect();

    let url = format!(
        "{API}/analytics/player-stats/metrics?hero_ids={hero_id}&min_average_badge={min_badge}\
         &max_average_badge={max_badge}&min_unix_timestamp={since}"
    );
    let metrics: BTreeMap<String, MetricValues> =
        serde_json::from_value(get(&url).await?).unwrap_or_default();
    sources.push(url);

    Ok(Some(Reference {
        hero_id,
        tier,
        min_badge,
        max_badge,
        rank_name: rank_name.unwrap_or_else(|| format!("Rank {tier}")),
        matches_sampled,
        metrics,
        curve,
        sources,
    }))
}

/// Compared metrics: (our key, API metric, label, unit, lower is better).
const METRICS: &[(&str, &str, &str, &str, bool)] = &[
    ("souls_per_min", "net_worth_per_min", "Almas por minuto", "/min", false),
    ("kills", "kills", "Abates", "", false),
    ("deaths", "deaths", "Mortes", "", true),
    ("assists", "assists", "Assistências", "", false),
    ("last_hits", "last_hits", "Last hits", "", false),
    ("denies", "denies", "Denies", "", false),
    ("hero_damage_per_min", "player_damage_per_min", "Dano em heróis por minuto", "/min", false),
    ("healing_per_min", "player_healing_per_min", "Cura por minuto", "/min", false),
    ("objective_damage_per_min", "boss_damage_per_min", "Dano em objetivos por minuto", "/min", false),
];

/// The player's numbers in this match against `reference`.
pub fn compare(m: &Match, slot: i32, badge: &BadgeInfo, reference: &Reference) -> Option<Benchmark> {
    let me = m.player(slot)?;
    let st = &me.stats;
    let minutes = (f64::from(m.duration_s) / 60.0).max(1.0);
    let value = |key: &str| -> f64 {
        match key {
            "souls_per_min" => st.net_worth as f64 / minutes,
            "kills" => st.kills as f64,
            "deaths" => st.deaths as f64,
            "assists" => st.assists as f64,
            "last_hits" => st.last_hits as f64,
            "denies" => st.denies as f64,
            "hero_damage_per_min" => st.hero_damage as f64 / minutes,
            // The API's `player_healing` counts self-healing too.
            "healing_per_min" => st.hero_healing.max(st.self_healing) as f64 / minutes,
            "objective_damage_per_min" => st.objective_damage as f64 / minutes,
            _ => f64::NAN,
        }
    };
    let metrics: Vec<BenchMetric> = METRICS
        .iter()
        .filter_map(|&(key, api, label, unit, lower)| {
            let dist = reference.metrics.get(api)?;
            let (p25, p50, p75) = (dist.percentile25?, dist.percentile50?, dist.percentile75?);
            let value = value(key);
            let raw = estimate_percentile(&dist.points(), value)?;
            Some(BenchMetric {
                key: key.into(),
                label: label.into(),
                unit: unit.into(),
                value,
                p25,
                p50,
                p75,
                percentile: if lower { 100.0 - raw } else { raw },
                better: if lower { "lower" } else { "higher" }.into(),
            })
        })
        .collect();
    if metrics.is_empty() {
        return None;
    }
    let subrank = badge.badge % 10;
    let mut sources = vec![badge.source.clone()];
    sources.extend(reference.sources.iter().cloned());
    Some(Benchmark {
        badge: Some(badge.badge),
        badge_label: if subrank > 0 {
            format!("{} {subrank}", reference.rank_name)
        } else {
            reference.rank_name.clone()
        },
        hero_id: me.hero_id,
        matches_sampled: reference.matches_sampled,
        metrics,
        curve: reference.curve.clone(),
        sources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PTS: &[(f64, f64)] = &[
        (1.0, 100.0),
        (5.0, 200.0),
        (10.0, 300.0),
        (25.0, 400.0),
        (50.0, 500.0),
        (75.0, 700.0),
        (90.0, 900.0),
        (95.0, 1000.0),
        (99.0, 1200.0),
    ];

    #[test]
    fn interpolates_between_percentiles() {
        assert_eq!(estimate_percentile(PTS, 500.0), Some(50.0));
        assert_eq!(estimate_percentile(PTS, 450.0), Some(37.5));
        assert_eq!(estimate_percentile(PTS, 800.0), Some(82.5));
        assert_eq!(estimate_percentile(PTS, 150.0), Some(3.0));
    }

    #[test]
    fn clamps_outside_the_known_range() {
        assert_eq!(estimate_percentile(PTS, 10.0), Some(0.5));
        assert_eq!(estimate_percentile(PTS, 5000.0), Some(99.5));
        assert_eq!(estimate_percentile(&[(25.0, 1.0), (75.0, 3.0)], 0.0), Some(12.5));
        assert_eq!(estimate_percentile(&[], 1.0), None);
    }

    #[test]
    fn ties_take_the_middle() {
        // Small integer counts: several percentiles share a value.
        let denies = [(1.0, 0.0), (5.0, 0.0), (10.0, 0.0), (25.0, 1.0), (50.0, 2.0), (75.0, 2.0), (90.0, 4.0), (95.0, 5.0), (99.0, 8.0)];
        assert_eq!(estimate_percentile(&denies, 2.0), Some(62.5));
        assert_eq!(estimate_percentile(&denies, 0.0), Some(5.5));
        assert_eq!(estimate_percentile(&denies, 3.0), Some(82.5));
    }

    #[test]
    fn widens_to_neighbouring_tiers() {
        assert_eq!(badge_range(5, false), (51, 56));
        assert_eq!(badge_range(5, true), (41, 66));
        assert_eq!(badge_range(11, true), (101, 116));
        assert_eq!(badge_range(1, true), (1, 26));
    }

    #[test]
    fn badge_comes_from_the_match_in_history() {
        let entry = |match_id, badge| HistoryEntry { match_id, ranked_display_badge: badge, ..Default::default() };
        let history = [entry(1, Some(56)), entry(2, Some(0)), entry(3, None)];
        let b = badge_at_match(&history, 7, 1).unwrap();
        assert_eq!((b.badge, b.at_match), (56, true));
        assert!(b.source.ends_with("/players/7/match-history"));
        assert!(badge_at_match(&history, 7, 2).is_none());
        assert!(badge_at_match(&history, 7, 3).is_none());
        assert!(badge_at_match(&history, 7, 4).is_none());
    }

    #[test]
    fn reads_metric_values_with_nulls() {
        let m: BTreeMap<String, MetricValues> = serde_json::from_str(
            r#"{"kills":{"avg":7.1,"std":4.0,"percentile1":0,"percentile5":1,"percentile10":2,"percentile25":4,"percentile50":7,"percentile75":10,"percentile90":13,"percentile95":15,"percentile99":19},
                "first_permanent_buff_time_s":{"avg":null,"std":null,"percentile1":null,"percentile5":null,"percentile10":null,"percentile25":null,"percentile50":null,"percentile75":null,"percentile90":null,"percentile95":null,"percentile99":null}}"#,
        )
        .unwrap();
        assert_eq!(m["kills"].points().len(), 9);
        assert!(m["first_permanent_buff_time_s"].points().is_empty());
    }
}
