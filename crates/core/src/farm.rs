//! Farm breakdown from the deadlock-api.com match metadata: troopers and soul
//! orbs secured on the wave, denies, and neutral camps (jungle).
//!
//! Replays carry these per-source fields empty, so they come from the API.

use serde::{Deserialize, Serialize};

use crate::analysis::{Finding, Severity, fmt_time};
use crate::model::{Match, Player};

const API_URL: &str = "https://api.deadlock-api.com/v1";
/// SteamID64 of account id 0; the API identifies players by 32-bit account id.
pub const STEAM64_BASE: u64 = 76_561_197_960_265_728;
/// Phase boundaries for the jungle timeline, in seconds.
const PHASES: [f32; 2] = [600.0, 1200.0];

/// Cumulative farm counters at one point of the match.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FarmSnapshot {
    #[serde(alias = "time_stamp_s")]
    pub t: f32,
    pub net_worth: i64,
    /// Lane troopers the player killed.
    pub creep_kills: i64,
    /// Lane troopers the game counted as possible for the player (`possible_creeps`).
    pub possible_creeps: i64,
    pub neutral_kills: i64,
    pub denies: i64,
    /// Souls from killing troopers.
    pub gold_lane_creep: i64,
    /// Souls from securing the orbs troopers drop.
    pub gold_lane_creep_orbs: i64,
    pub gold_neutral_creep: i64,
    pub gold_denied: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerFarm {
    pub account_id: u64,
    pub stats: Vec<FarmSnapshot>,
}

/// The parts of the match metadata this module uses.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchFarm {
    pub players: Vec<PlayerFarm>,
}

#[derive(Deserialize)]
struct Envelope {
    match_info: MatchFarm,
}

/// `Ok(None)` when the API does not have the match (yet).
pub async fn fetch(match_id: u64) -> Result<Option<MatchFarm>, reqwest::Error> {
    let res = reqwest::get(format!("{API_URL}/matches/{match_id}/metadata")).await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let envelope: Envelope = res.error_for_status()?.json().await?;
    Ok(Some(envelope.match_info))
}

impl MatchFarm {
    fn of(&self, p: &Player) -> Option<&PlayerFarm> {
        let account = p.steam_id.checked_sub(STEAM64_BASE)?;
        self.players.iter().find(|f| f.account_id == account && !f.stats.is_empty())
    }
}

/// Counters at time `t`, interpolated between snapshots. Before the first
/// snapshot everything is scaled down from zero.
fn snapshot_at(stats: &[FarmSnapshot], t: f32) -> FarmSnapshot {
    let after = stats.iter().position(|s| s.t >= t);
    let (a, b) = match after {
        Some(0) => (&FarmSnapshot::default(), &stats[0]),
        Some(i) => (&stats[i - 1], &stats[i]),
        None => return stats.last().cloned().unwrap_or_default(),
    };
    let k = ((t - a.t) / (b.t - a.t).max(1.0)).clamp(0.0, 1.0);
    let mix = |x: i64, y: i64| x + ((y - x) as f32 * k).round() as i64;
    FarmSnapshot {
        t,
        net_worth: mix(a.net_worth, b.net_worth),
        creep_kills: mix(a.creep_kills, b.creep_kills),
        possible_creeps: mix(a.possible_creeps, b.possible_creeps),
        neutral_kills: mix(a.neutral_kills, b.neutral_kills),
        denies: mix(a.denies, b.denies),
        gold_lane_creep: mix(a.gold_lane_creep, b.gold_lane_creep),
        gold_lane_creep_orbs: mix(a.gold_lane_creep_orbs, b.gold_lane_creep_orbs),
        gold_neutral_creep: mix(a.gold_neutral_creep, b.gold_neutral_creep),
        gold_denied: mix(a.gold_denied, b.gold_denied),
    }
}

fn ratio(a: i64, b: i64) -> f32 {
    if b > 0 { a as f32 / b as f32 } else { 0.0 }
}

#[derive(Debug, Clone, Serialize)]
pub struct JunglePhase {
    pub label: &'static str,
    pub kills: i64,
    pub souls: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FarmReport {
    pub end: FarmSnapshot,
    /// At 10:00, when the match lasted that long.
    pub at_10: Option<FarmSnapshot>,
    /// Share of the possible troopers the player killed.
    pub creep_pct: f32,
    pub lobby_creep_pct: f32,
    /// Orb souls per trooper-kill soul: how many dropped orbs were secured.
    pub orb_ratio: f32,
    pub lobby_orb_ratio: f32,
    /// Denies by the lane opponents: orbs the player's side lost to them.
    pub lane_opp_denies: i64,
    pub lobby_neutral_souls: f32,
    pub neutral_rank: usize,
    pub players: usize,
    pub jungle: Vec<JunglePhase>,
    pub findings: Vec<Finding>,
}

pub fn report(m: &Match, slot: i32, farm: &MatchFarm) -> Option<FarmReport> {
    let me = m.player(slot)?;
    let mine = farm.of(me)?;
    let end = mine.stats.last()?.clone();
    let lobby: Vec<&FarmSnapshot> = m
        .players
        .iter()
        .filter_map(|p| farm.of(p)?.stats.last())
        .collect();
    let sum = |f: fn(&FarmSnapshot) -> i64| lobby.iter().map(|s| f(s)).sum::<i64>();
    let lobby_creep_pct = ratio(sum(|s| s.creep_kills), sum(|s| s.possible_creeps));
    let lobby_orb_ratio = ratio(sum(|s| s.gold_lane_creep_orbs), sum(|s| s.gold_lane_creep));
    let lobby_neutral_souls = sum(|s| s.gold_neutral_creep) as f32 / lobby.len().max(1) as f32;
    let neutral_rank = 1 + lobby
        .iter()
        .filter(|s| s.gold_neutral_creep > end.gold_neutral_creep)
        .count();
    let lane_opp_denies = m
        .players
        .iter()
        .filter(|p| p.team != me.team && p.lane == me.lane)
        .filter_map(|p| farm.of(p)?.stats.last())
        .map(|s| s.denies)
        .sum();

    let bounds = [0.0, PHASES[0], PHASES[1], end.t];
    let labels = ["até 10:00", "10:00 a 20:00", "depois de 20:00"];
    let jungle = (0..3)
        .filter(|&i| bounds[i] < end.t)
        .map(|i| {
            let a = snapshot_at(&mine.stats, bounds[i]);
            let b = snapshot_at(&mine.stats, bounds[i + 1].min(end.t));
            JunglePhase {
                label: labels[i],
                kills: b.neutral_kills - a.neutral_kills,
                souls: b.gold_neutral_creep - a.gold_neutral_creep,
            }
        })
        .collect();

    let mut r = FarmReport {
        at_10: (end.t > PHASES[0]).then(|| snapshot_at(&mine.stats, PHASES[0])),
        creep_pct: ratio(end.creep_kills, end.possible_creeps),
        lobby_creep_pct,
        orb_ratio: ratio(end.gold_lane_creep_orbs, end.gold_lane_creep),
        lobby_orb_ratio,
        lane_opp_denies,
        lobby_neutral_souls,
        neutral_rank,
        players: lobby.len(),
        jungle,
        findings: Vec::new(),
        end,
    };
    r.findings = findings(&r);
    Some(r)
}

fn findings(r: &FarmReport) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut push = |severity, category, title: String, detail: String, at| {
        out.push(Finding { severity, category, title, detail, at });
    };
    let e = &r.end;
    let pct = |v: f32| format!("{:.0}%", v * 100.0);

    if r.creep_pct < r.lobby_creep_pct - 0.08 && r.creep_pct < 0.7 {
        push(
            Severity::Medium,
            "farm",
            format!("Perdeu troopers na wave: {} de {} ({})", e.creep_kills, e.possible_creeps, pct(r.creep_pct)),
            format!(
                "Dos troopers possíveis, a média da partida pegou {}. Foque no \
                 último tiro e não deixe a wave morrer sozinha na torre.",
                pct(r.lobby_creep_pct)
            ),
            None,
        );
    } else if r.creep_pct >= (r.lobby_creep_pct + 0.05).max(0.75) {
        push(
            Severity::Good,
            "farm",
            format!("Pegou {} dos troopers possíveis da wave", pct(r.creep_pct)),
            format!("{} de {}. A média da partida foi {}.", e.creep_kills, e.possible_creeps, pct(r.lobby_creep_pct)),
            None,
        );
    }

    let orbs_per_100 = r.orb_ratio * 100.0;
    let lobby_per_100 = r.lobby_orb_ratio * 100.0;
    if r.orb_ratio < r.lobby_orb_ratio * 0.8 {
        push(
            Severity::Medium,
            "farm",
            "Deixou orbs de alma pra trás".into(),
            format!(
                "Pra cada 100 almas de abate na wave você confirmou {orbs_per_100:.0} em orbs; a \
                 média da partida foi {lobby_per_100:.0}. Atire na orb que sai do trooper antes \
                 que ela suba ou que o inimigo negue."
            ),
            None,
        );
    } else if r.orb_ratio >= r.lobby_orb_ratio * 1.15 {
        push(
            Severity::Good,
            "farm",
            "Confirmou bem as orbs da wave".into(),
            format!(
                "{orbs_per_100:.0} almas em orbs pra cada 100 de abate, contra {lobby_per_100:.0} \
                 da média: {} almas só confirmando orb.",
                e.gold_lane_creep_orbs
            ),
            None,
        );
    }
    if r.lane_opp_denies >= 8 {
        push(
            Severity::Low,
            "lane",
            format!("Os oponentes de lane negaram {} orbs", r.lane_opp_denies),
            format!(
                "Você negou {}. Fique perto da wave na hora do abate pra confirmar a orb antes deles.",
                e.denies
            ),
            None,
        );
    }

    if e.gold_neutral_creep as f32 >= r.lobby_neutral_souls * 1.3 && e.neutral_kills >= 10 {
        push(
            Severity::Good,
            "jungle",
            format!("Farmou bem a jungle: {} almas de neutros (#{} da partida)", e.gold_neutral_creep, r.neutral_rank),
            format!(
                "{} neutros mortos; a média da partida foi {:.0} almas.",
                e.neutral_kills, r.lobby_neutral_souls
            ),
            None,
        );
    } else if (e.gold_neutral_creep as f32) <= r.lobby_neutral_souls * 0.5 {
        let late = r.jungle.iter().skip(1).map(|p| p.kills).sum::<i64>();
        push(
            if late <= 5 { Severity::Medium } else { Severity::Low },
            "jungle",
            format!("Quase não farmou jungle: {} almas de neutros", e.gold_neutral_creep),
            format!(
                "Média da partida: {:.0}. Depois da fase de lane, limpe os camps entre uma wave e \
                 outra, principalmente os do seu lado depois de {}.",
                r.lobby_neutral_souls,
                fmt_time(PHASES[0])
            ),
            None,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(t: f32, neutral: i64) -> FarmSnapshot {
        FarmSnapshot { t, neutral_kills: neutral, ..Default::default() }
    }

    #[test]
    fn interpolates_between_snapshots() {
        let stats = [snap(540.0, 10), snap(720.0, 22)];
        assert_eq!(snapshot_at(&stats, 600.0).neutral_kills, 14);
        assert_eq!(snapshot_at(&stats, 270.0).neutral_kills, 5);
        assert_eq!(snapshot_at(&stats, 900.0).neutral_kills, 22);
    }

    #[test]
    fn reads_api_field_names() {
        let s: FarmSnapshot =
            serde_json::from_str(r#"{"time_stamp_s":180,"creep_kills":3,"gold_sources":[]}"#).unwrap();
        assert_eq!((s.t, s.creep_kills), (180.0, 3));
    }
}
