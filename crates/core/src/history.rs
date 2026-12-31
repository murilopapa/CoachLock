//! Cross-match tracking: the player's match history from deadlock-api.com and,
//! per match, a few checks computed from the match metadata alone (no replay
//! needed), plus their trend over the last matches.
//!
//! The metadata is ~1.5 MB per match; [`fetch_meta`] keeps only what the checks
//! use ([`MatchMeta`]), which is small enough to cache on disk forever.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::analysis::{LOST_FIGHT_RADIUS, LOST_FIGHT_S};
use crate::assets::AssetError;
use crate::farm::FarmSnapshot;
use crate::model::NEAR_RADIUS;

const API_URL: &str = "https://api.deadlock-api.com/v1";
/// Bump when [`MatchMeta`] changes, so old disk caches are ignored.
pub const META_VERSION: u32 = 1;
/// A death with this many allies alive or fewer happened after the team fell.
const TEAM_DOWN_ALIVE: usize = 2;
/// Trends cover at most this many matches (the newest ones with metadata).
pub const TREND_MATCHES: usize = 15;
/// A problem in at least `NOTE_MIN` of the last `NOTE_WINDOW` matches gets a note.
const NOTE_WINDOW: usize = 5;
const NOTE_MIN: usize = 3;
/// The focus baseline is the average of this many matches before it was set.
pub const FOCUS_BASELINE: usize = 5;

/// Shared client, so the many metadata requests reuse connections.
pub(crate) fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("CoachLock/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default()
    })
}

/// `Ok(None)` on 404.
async fn get_json<T: for<'de> Deserialize<'de>>(url: &str) -> Result<Option<T>, AssetError> {
    let res = http().get(url).send().await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(AssetError::Status(res.status().as_u16()));
    }
    Ok(Some(res.json().await?))
}

// ---------- Match history ----------

/// One match of `GET /v1/players/{account_id}/match-history` (the fields used here).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    pub account_id: u64,
    pub match_id: u64,
    pub hero_id: i64,
    /// Seconds since the Unix epoch.
    pub start_time: u64,
    pub game_mode: i64,
    pub match_mode: i64,
    pub player_team: i64,
    pub player_kills: i64,
    pub player_deaths: i64,
    pub player_assists: i64,
    pub net_worth: i64,
    pub match_duration_s: f32,
    /// The winning team.
    pub match_result: i64,
    pub ranked_display_badge: Option<i64>,
}

impl HistoryEntry {
    pub fn won(&self) -> bool {
        self.match_result == self.player_team
    }
}

/// The player's matches, newest first.
pub async fn fetch_history(account_id: u64) -> Result<Vec<HistoryEntry>, AssetError> {
    let url = format!("{API_URL}/players/{account_id}/match-history");
    let mut list: Vec<HistoryEntry> = get_json(&url).await?.unwrap_or_default();
    list.sort_by_key(|e| std::cmp::Reverse(e.start_time));
    Ok(list)
}

// ---------- Trimmed match metadata ----------

/// The parts of `GET /v1/matches/{id}/metadata` the checks use.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchMeta {
    pub match_id: u64,
    pub duration_s: f32,
    pub winning_team: Option<i64>,
    /// False when the API had no `match_paths`: deaths then cannot be judged
    /// as "alone" (see [`checks`]). Such metadata should not be cached forever.
    pub has_paths: bool,
    pub players: Vec<MetaPlayer>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaPlayer {
    pub account_id: u64,
    pub slot: i32,
    pub team: i64,
    pub hero_id: i64,
    pub deaths: Vec<MetaDeath>,
    /// Last stats snapshot (end of the match), when the API had one.
    pub end: Option<FarmSnapshot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaDeath {
    /// Game time of the death, in seconds.
    pub t: f32,
    pub pos: [f32; 2],
    pub killer_slot: Option<i32>,
    /// Seconds until respawn.
    pub respawn_s: f32,
    /// Every other player at the second of the death, from `match_paths`.
    pub around: Vec<Seen>,
}

/// A player's position at one second of the match.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Seen {
    pub slot: i32,
    pub pos: [f32; 2],
    /// Health in percent; 0 while dead.
    pub hp: u8,
}

#[derive(Deserialize)]
struct RawEnvelope {
    match_info: RawInfo,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawInfo {
    match_id: u64,
    duration_s: f32,
    winning_team: Option<i64>,
    players: Vec<RawPlayer>,
    match_paths: Option<RawPaths>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawPlayer {
    account_id: u64,
    player_slot: i32,
    team: i64,
    hero_id: i64,
    death_details: Vec<RawDeath>,
    stats: Vec<FarmSnapshot>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawDeath {
    game_time_s: f32,
    killer_player_slot: Option<i32>,
    death_pos: RawPos,
    death_duration_s: f32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawPos {
    x: f32,
    y: f32,
}

/// Per-player positions, one sample every `interval_s` seconds of game time
/// (index 0 is 0:00). Coordinates are quantized: `x_pos` goes from 0 at
/// `x_min` to `x_resolution` at `x_max`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawPaths {
    interval_s: f32,
    x_resolution: f32,
    y_resolution: f32,
    paths: Vec<RawPath>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawPath {
    player_slot: i32,
    x_min: f32,
    y_min: f32,
    x_max: f32,
    y_max: f32,
    x_pos: Vec<f32>,
    y_pos: Vec<f32>,
    health: Vec<f32>,
}

impl RawPaths {
    /// Where `path` was at game time `t`, or `None` past its end.
    fn seen(&self, path: &RawPath, t: f32) -> Option<Seen> {
        let i = (t / self.interval_s.max(0.1)).round().max(0.0) as usize;
        let (x, y) = (*path.x_pos.get(i)?, *path.y_pos.get(i)?);
        let scale = |q: f32, min: f32, max: f32, res: f32| min + q / res.max(1.0) * (max - min);
        Some(Seen {
            slot: path.player_slot,
            pos: [
                scale(x, path.x_min, path.x_max, self.x_resolution),
                scale(y, path.y_min, path.y_max, self.y_resolution),
            ],
            hp: path.health.get(i).map_or(100, |&h| h.clamp(0.0, 100.0) as u8),
        })
    }
}

fn trim(raw: RawInfo, match_id: u64) -> MatchMeta {
    let paths = raw.match_paths.filter(|p| !p.paths.is_empty());
    let players = raw
        .players
        .into_iter()
        .map(|p| {
            let deaths = p
                .death_details
                .iter()
                .map(|d| MetaDeath {
                    t: d.game_time_s,
                    pos: [d.death_pos.x, d.death_pos.y],
                    killer_slot: d.killer_player_slot,
                    respawn_s: d.death_duration_s,
                    around: paths.as_ref().map_or_else(Vec::new, |mp| {
                        mp.paths
                            .iter()
                            .filter(|path| path.player_slot != p.player_slot)
                            .filter_map(|path| mp.seen(path, d.game_time_s))
                            .collect()
                    }),
                })
                .collect();
            MetaPlayer {
                account_id: p.account_id,
                slot: p.player_slot,
                team: p.team,
                hero_id: p.hero_id,
                deaths,
                end: p.stats.last().cloned(),
            }
        })
        .collect();
    MatchMeta {
        match_id: if raw.match_id != 0 { raw.match_id } else { match_id },
        duration_s: raw.duration_s,
        winning_team: raw.winning_team,
        has_paths: paths.is_some(),
        players,
    }
}

/// Parse a raw metadata response body (the `{ match_info: ... }` envelope).
pub fn parse_meta(json: &[u8], match_id: u64) -> Result<MatchMeta, serde_json::Error> {
    let envelope: RawEnvelope = serde_json::from_slice(json)?;
    Ok(trim(envelope.match_info, match_id))
}

/// Trimmed metadata. `Ok(None)` when the API does not have the match (yet),
/// or has it without players.
pub async fn fetch_meta(match_id: u64) -> Result<Option<MatchMeta>, AssetError> {
    let url = format!("{API_URL}/matches/{match_id}/metadata");
    let res = http().get(&url).send().await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(AssetError::Status(res.status().as_u16()));
    }
    let body = res.bytes().await?;
    let meta = parse_meta(&body, match_id)?;
    Ok((!meta.players.is_empty()).then_some(meta))
}

// ---------- Checks ----------

/// Per-match checks computed from the metadata alone.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MatchChecks {
    /// Deaths with no living ally within 2000 units, outside a lost fight.
    pub deaths_alone: u32,
    /// Deaths after an ally fell within 20 s and 3000 units, or with 2 or
    /// fewer allies alive.
    pub deaths_lost_fight: u32,
    /// Always `None`: the metadata has no ability cooldowns over time, so it
    /// cannot tell whether the ult was ready at a death. Only the replay can.
    pub ult_ready_deaths: Option<u32>,
    /// Net worth per minute.
    pub souls_per_min: f32,
    /// Lane troopers killed out of the possible ones, 0..1.
    pub creep_pct: f32,
    /// Orb souls per trooper-kill soul (about 1.0 when every orb is secured).
    pub orb_ratio: f32,
    /// Souls from neutral camps.
    pub neutral_souls: i64,
    /// Keys of the checks that look like a problem in this match (compared to
    /// the lobby or a fixed bar). Feeds the trend notes; not sent to the UI.
    #[serde(skip)]
    pub problems: Vec<&'static str>,
}

/// How a death of `me` at `d` played out, from the metadata.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DeathContext {
    /// An ally died within `LOST_FIGHT_S` before (same second included) and
    /// `LOST_FIGHT_RADIUS` units of the death.
    ally_fell_before: bool,
    allies_alive: usize,
    /// A living ally within `NEAR_RADIUS`. True when positions are unknown,
    /// so a match without paths never counts deaths as "alone".
    ally_near: bool,
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Dead from the death second until respawn.
fn dead_at(p: &MetaPlayer, t: f32) -> bool {
    p.deaths.iter().any(|d| d.t <= t && t < d.t + d.respawn_s.max(1.0))
}

fn death_context(allies: &[&MetaPlayer], d: &MetaDeath) -> DeathContext {
    let ally_fell_before = allies.iter().any(|a| {
        a.deaths
            .iter()
            .any(|ad| ad.t <= d.t && d.t - ad.t <= LOST_FIGHT_S && dist(ad.pos, d.pos) <= LOST_FIGHT_RADIUS)
    });
    let allies_alive = allies.iter().filter(|a| !dead_at(a, d.t)).count();
    let ally_near = d.around.is_empty()
        || d.around.iter().any(|s| {
            s.hp > 0
                && dist(s.pos, d.pos) <= NEAR_RADIUS
                && allies.iter().any(|a| a.slot == s.slot && !dead_at(a, d.t))
        });
    DeathContext { ally_fell_before, allies_alive, ally_near }
}

fn ratio(a: i64, b: i64) -> f32 {
    if b > 0 { a as f32 / b as f32 } else { 0.0 }
}

/// How the metadata classifies a death.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeathKind {
    /// Like the replay's "aliados caíram antes" / "time já tinha caído".
    LostFight,
    /// Like the replay's "sozinho" (without its "an enemy nearby" part).
    Alone,
    Other,
}

/// Each death of `account_id` with its game time, oldest first.
pub fn death_kinds(meta: &MatchMeta, account_id: u64) -> Option<Vec<(f32, DeathKind)>> {
    let me = meta.players.iter().find(|p| p.account_id == account_id)?;
    let allies: Vec<&MetaPlayer> = meta
        .players
        .iter()
        .filter(|p| p.team == me.team && p.slot != me.slot)
        .collect();
    let kinds = me.deaths.iter().map(|d| {
        let c = death_context(&allies, d);
        let kind = if c.ally_fell_before || c.allies_alive <= TEAM_DOWN_ALIVE {
            DeathKind::LostFight
        } else if !c.ally_near {
            DeathKind::Alone
        } else {
            DeathKind::Other
        };
        (d.t, kind)
    });
    Some(kinds.collect())
}

/// Checks for `account_id`, or `None` when the player is not in the metadata.
pub fn checks(meta: &MatchMeta, account_id: u64) -> Option<MatchChecks> {
    let me = meta.players.iter().find(|p| p.account_id == account_id)?;
    let kinds = death_kinds(meta, account_id)?;
    let count = |k| kinds.iter().filter(|d| d.1 == k).count() as u32;
    let (alone, lost) = (count(DeathKind::Alone), count(DeathKind::LostFight));

    let end = me.end.clone().unwrap_or_default();
    let minutes = (meta.duration_s.max(end.t) / 60.0).max(1.0);
    let mut c = MatchChecks {
        deaths_alone: alone,
        deaths_lost_fight: lost,
        ult_ready_deaths: None,
        souls_per_min: end.net_worth as f32 / minutes,
        creep_pct: ratio(end.creep_kills, end.possible_creeps),
        orb_ratio: ratio(end.gold_lane_creep_orbs, end.gold_lane_creep),
        neutral_souls: end.gold_neutral_creep,
        problems: Vec::new(),
    };
    c.problems = problems(&c, meta, minutes);
    Some(c)
}

/// Which checks look bad, with the same bars as the single-match findings
/// (`analysis` and `farm`), measured against this match's lobby.
fn problems(c: &MatchChecks, meta: &MatchMeta, minutes: f32) -> Vec<&'static str> {
    let lobby: Vec<&FarmSnapshot> = meta.players.iter().filter_map(|p| p.end.as_ref()).collect();
    let sum = |f: fn(&FarmSnapshot) -> i64| lobby.iter().map(|s| f(s)).sum::<i64>();
    let n = lobby.len().max(1) as f32;
    let lobby_spm = sum(|s| s.net_worth) as f32 / n / minutes;
    let lobby_creep = ratio(sum(|s| s.creep_kills), sum(|s| s.possible_creeps));
    let lobby_orbs = ratio(sum(|s| s.gold_lane_creep_orbs), sum(|s| s.gold_lane_creep));
    let lobby_neutral = sum(|s| s.gold_neutral_creep) as f32 / n;

    let mut out = Vec::new();
    let mut flag = |bad: bool, key| {
        if bad {
            out.push(key);
        }
    };
    flag(c.deaths_alone >= 1, "deaths_alone");
    flag(c.deaths_lost_fight >= 2, "deaths_lost_fight");
    flag(c.ult_ready_deaths.is_some_and(|n| n >= 1), "ult_ready_deaths");
    flag(c.souls_per_min < lobby_spm * 0.9, "souls_per_min");
    flag(c.creep_pct < lobby_creep - 0.08 && c.creep_pct < 0.7, "creep_pct");
    flag(c.orb_ratio < lobby_orbs * 0.8, "orb_ratio");
    flag((c.neutral_souls as f32) <= lobby_neutral * 0.5, "neutral_souls");
    out
}

// ---------- Trends ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Better {
    Lower,
    Higher,
}

struct CheckDef {
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    better: Better,
    value: fn(&MatchChecks) -> Option<f32>,
}

/// Every check, in display order. Units: `%` and `ratio` values are fractions
/// (0.85 is 85%).
const CHECKS: &[CheckDef] = &[
    CheckDef {
        key: "deaths_alone",
        label: "Mortes sozinho",
        unit: "mortes",
        better: Better::Lower,
        value: |c| Some(c.deaths_alone as f32),
    },
    CheckDef {
        key: "deaths_lost_fight",
        label: "Mortes com a luta perdida",
        unit: "mortes",
        better: Better::Lower,
        value: |c| Some(c.deaths_lost_fight as f32),
    },
    CheckDef {
        key: "ult_ready_deaths",
        label: "Mortes com a ult pronta",
        unit: "mortes",
        better: Better::Lower,
        value: |c| c.ult_ready_deaths.map(|n| n as f32),
    },
    CheckDef {
        key: "souls_per_min",
        label: "Almas por minuto",
        unit: "almas/min",
        better: Better::Higher,
        value: |c| Some(c.souls_per_min),
    },
    CheckDef {
        key: "creep_pct",
        label: "Troopers da wave",
        unit: "%",
        better: Better::Higher,
        value: |c| Some(c.creep_pct),
    },
    CheckDef {
        key: "orb_ratio",
        label: "Orbs confirmadas",
        unit: "ratio",
        better: Better::Higher,
        value: |c| Some(c.orb_ratio),
    },
    CheckDef {
        key: "neutral_souls",
        label: "Almas de neutros",
        unit: "almas",
        better: Better::Higher,
        value: |c| Some(c.neutral_souls as f32),
    },
];

fn check_def(key: &str) -> Option<&'static CheckDef> {
    CHECKS.iter().find(|c| c.key == key)
}

/// Whether `key` names a check.
pub fn is_metric(key: &str) -> bool {
    check_def(key).is_some()
}

/// The value of check `key` in `c`.
pub fn metric(c: &MatchChecks, key: &str) -> Option<f32> {
    (check_def(key)?.value)(c)
}

/// One check over the last matches.
#[derive(Debug, Clone, Serialize)]
pub struct Trend {
    pub key: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub better: Better,
    /// Oldest to newest, one per entry of `match_ids`.
    pub values: Vec<f32>,
    pub match_ids: Vec<u64>,
    /// Set when the problem showed up in most of the last matches.
    pub note: Option<String>,
}

/// One trend per check over the last `TREND_MATCHES` of `matches`, which go
/// oldest to newest. Checks without values (the ult one) are left out.
pub fn trends(matches: &[(u64, &MatchChecks)]) -> Vec<Trend> {
    let recent = &matches[matches.len().saturating_sub(TREND_MATCHES)..];
    CHECKS
        .iter()
        .filter_map(|def| {
            let points: Vec<(u64, f32, bool)> = recent
                .iter()
                .filter_map(|(id, c)| Some((*id, (def.value)(c)?, c.problems.contains(&def.key))))
                .collect();
            if points.is_empty() {
                return None;
            }
            let last = &points[points.len().saturating_sub(NOTE_WINDOW)..];
            let repeated = last.iter().filter(|p| p.2).count();
            Some(Trend {
                key: def.key,
                label: def.label,
                unit: def.unit,
                better: def.better,
                values: points.iter().map(|p| p.1).collect(),
                match_ids: points.iter().map(|p| p.0).collect(),
                note: (repeated >= NOTE_MIN)
                    .then(|| format!("Você repetiu isso em {repeated} das últimas {}", last.len())),
            })
        })
        .collect()
}

// ---------- Focus ----------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FocusResult {
    pub match_id: u64,
    pub value: Option<f32>,
    /// Whether the value is at least as good as the baseline; `None` without
    /// a value or a baseline.
    pub met: Option<bool>,
}

/// A match for the focus math: id, start time and checks when known.
pub type FocusMatch<'a> = (u64, u64, Option<&'a MatchChecks>);

/// Average of `metric` over the `FOCUS_BASELINE` newest matches started
/// before `set_at` that have checks. `matches` go oldest to newest.
pub fn focus_baseline(matches: &[FocusMatch], metric_key: &str, set_at: u64) -> Option<f32> {
    let values: Vec<f32> = matches
        .iter()
        .rev()
        .filter(|m| m.1 < set_at)
        .filter_map(|m| metric(m.2?, metric_key))
        .take(FOCUS_BASELINE)
        .collect();
    (!values.is_empty()).then(|| values.iter().sum::<f32>() / values.len() as f32)
}

/// One result per match started at or after `set_at`, oldest to newest.
/// A tie with the baseline counts as met (e.g. zero deaths alone again).
pub fn focus_results(
    matches: &[FocusMatch],
    metric_key: &str,
    set_at: u64,
    baseline: Option<f32>,
) -> Vec<FocusResult> {
    let Some(def) = check_def(metric_key) else {
        return Vec::new();
    };
    matches
        .iter()
        .filter(|m| m.1 >= set_at)
        .map(|&(match_id, _, c)| {
            let value = c.and_then(|c| (def.value)(c));
            let met = value.zip(baseline).map(|(v, b)| match def.better {
                Better::Lower => v <= b,
                Better::Higher => v >= b,
            });
            FocusResult { match_id, value, met }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn death(t: f32, pos: [f32; 2], around: Vec<Seen>) -> MetaDeath {
        MetaDeath { t, pos, killer_slot: Some(9), respawn_s: 15.0, around }
    }

    fn player(slot: i32, team: i64, deaths: Vec<MetaDeath>) -> MetaPlayer {
        MetaPlayer { account_id: slot as u64 + 100, slot, team, deaths, ..Default::default() }
    }

    fn seen(slot: i32, x: f32, hp: u8) -> Seen {
        Seen { slot, pos: [x, 0.0], hp }
    }

    /// Me (slot 1) plus four allies (2..=5) and one enemy (7).
    fn lobby(my_deaths: Vec<MetaDeath>, ally_deaths: Vec<(i32, MetaDeath)>) -> MatchMeta {
        let mut players = vec![player(1, 0, my_deaths), player(7, 1, Vec::new())];
        for slot in 2..=5 {
            let deaths = ally_deaths.iter().filter(|(s, _)| *s == slot).map(|(_, d)| d.clone()).collect();
            players.push(player(slot, 0, deaths));
        }
        MatchMeta { match_id: 1, duration_s: 1800.0, has_paths: true, players, ..Default::default() }
    }

    #[test]
    fn alone_when_no_living_ally_within_2000() {
        let around = vec![seen(2, 2500.0, 80), seen(3, 1500.0, 0), seen(7, 100.0, 90)];
        let meta = lobby(vec![death(300.0, [0.0, 0.0], around)], Vec::new());
        let c = checks(&meta, 101).unwrap();
        assert_eq!((c.deaths_alone, c.deaths_lost_fight), (1, 0));
    }

    #[test]
    fn not_alone_with_a_living_ally_close() {
        let around = vec![seen(2, 1900.0, 40)];
        let meta = lobby(vec![death(300.0, [0.0, 0.0], around)], Vec::new());
        assert_eq!(checks(&meta, 101).unwrap().deaths_alone, 0);
    }

    #[test]
    fn ally_dying_close_before_means_lost_fight() {
        let around = vec![seen(2, 5000.0, 80)];
        let ally = (3, death(285.0, [2900.0, 0.0], Vec::new()));
        let meta = lobby(vec![death(300.0, [0.0, 0.0], around.clone())], vec![ally]);
        let c = checks(&meta, 101).unwrap();
        assert_eq!((c.deaths_alone, c.deaths_lost_fight), (0, 1));

        // Too long ago (21 s) or too far (3100 units): not a lost fight, so alone.
        for ally in [(3, death(279.0, [100.0, 0.0], Vec::new())), (3, death(290.0, [3100.0, 0.0], Vec::new()))] {
            let meta = lobby(vec![death(300.0, [0.0, 0.0], around.clone())], vec![ally]);
            let c = checks(&meta, 101).unwrap();
            assert_eq!((c.deaths_alone, c.deaths_lost_fight), (1, 0));
        }
    }

    #[test]
    fn team_down_means_lost_fight() {
        // Three allies dead far away and still waiting to respawn: 1 alive.
        let far = |slot, t| (slot, death(t, [9000.0, 9000.0], Vec::new()));
        let around = vec![seen(5, 6000.0, 100)];
        let meta = lobby(vec![death(300.0, [0.0, 0.0], around)], vec![far(2, 270.0), far(3, 275.0), far(4, 260.0)]);
        let mut meta = meta;
        for p in &mut meta.players {
            for d in &mut p.deaths {
                d.respawn_s = 60.0;
            }
        }
        let c = checks(&meta, 101).unwrap();
        assert_eq!((c.deaths_alone, c.deaths_lost_fight), (0, 1));
    }

    #[test]
    fn unknown_positions_never_count_as_alone() {
        let meta = lobby(vec![death(300.0, [0.0, 0.0], Vec::new())], Vec::new());
        assert_eq!(checks(&meta, 101).unwrap().deaths_alone, 0);
    }

    #[test]
    fn decodes_quantized_paths() {
        let json = br#"{"match_info":{"match_id":5,"duration_s":10,"players":[
            {"account_id":1,"player_slot":1,"team":0,"hero_id":2,"stats":[],
             "death_details":[{"game_time_s":2,"killer_player_slot":3,"death_pos":{"x":0,"y":0,"z":0},"death_duration_s":10}]},
            {"account_id":2,"player_slot":2,"team":0,"hero_id":3,"death_details":[],"stats":[]}],
            "match_paths":{"interval_s":1,"x_resolution":100,"y_resolution":100,"paths":[
            {"player_slot":2,"x_min":-1000,"x_max":1000,"y_min":0,"y_max":100,
             "x_pos":[0,50,75,100],"y_pos":[0,0,100,0],"health":[100,90,80,0]}]}}}"#;
        let meta = parse_meta(json, 5).unwrap();
        assert!(meta.has_paths);
        let around = &meta.players[0].deaths[0].around;
        assert_eq!(around.len(), 1);
        assert_eq!((around[0].slot, around[0].pos, around[0].hp), (2, [500.0, 100.0], 80));
    }

    fn with(alone: u32, problem: bool) -> MatchChecks {
        MatchChecks {
            deaths_alone: alone,
            problems: if problem { vec!["deaths_alone"] } else { Vec::new() },
            ..Default::default()
        }
    }

    #[test]
    fn trend_notes_repeated_problems() {
        let cs: Vec<MatchChecks> = [1, 0, 2, 0, 1, 3].iter().map(|&n| with(n, n > 0)).collect();
        let input: Vec<(u64, &MatchChecks)> = cs.iter().enumerate().map(|(i, c)| (i as u64, c)).collect();
        let t = trends(&input);
        assert!(t.iter().all(|t| t.key != "ult_ready_deaths"));
        let alone = t.iter().find(|t| t.key == "deaths_alone").unwrap();
        assert_eq!(alone.values, vec![1.0, 0.0, 2.0, 0.0, 1.0, 3.0]);
        assert_eq!(alone.match_ids, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(alone.note.as_deref(), Some("Você repetiu isso em 3 das últimas 5"));
        assert_eq!(alone.better, Better::Lower);
        let spm = t.iter().find(|t| t.key == "souls_per_min").unwrap();
        assert!(spm.note.is_none());
    }

    #[test]
    fn trend_keeps_the_last_15() {
        let cs: Vec<MatchChecks> = (0..20).map(|_| with(0, false)).collect();
        let input: Vec<(u64, &MatchChecks)> = cs.iter().enumerate().map(|(i, c)| (i as u64, c)).collect();
        let t = &trends(&input)[0];
        assert_eq!(t.match_ids.first(), Some(&5));
        assert_eq!(t.values.len(), TREND_MATCHES);
    }

    #[test]
    fn focus_compares_to_the_5_before() {
        let cs: Vec<MatchChecks> = [9, 2, 2, 2, 2, 2, 1, 3, 2].iter().map(|&n| with(n, false)).collect();
        let ms: Vec<FocusMatch> =
            cs.iter().enumerate().map(|(i, c)| (i as u64, 100 + i as u64 * 10, Some(c))).collect();
        let set_at = 160; // after the 6th match
        let base = focus_baseline(&ms, "deaths_alone", set_at);
        assert_eq!(base, Some(2.0));
        let r = focus_results(&ms, "deaths_alone", set_at, base);
        let met: Vec<Option<bool>> = r.iter().map(|r| r.met).collect();
        assert_eq!(r.iter().map(|r| r.match_id).collect::<Vec<_>>(), vec![6, 7, 8]);
        assert_eq!(met, vec![Some(true), Some(false), Some(true)]);
        assert!(focus_results(&ms, "nope", set_at, base).is_empty());
    }
}
