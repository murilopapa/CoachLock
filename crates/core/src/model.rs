//! Serializable match data extracted from a replay.

use serde::{Deserialize, Serialize};

/// Team numbers as stored in the replay.
pub const TEAM_AMBER: i32 = 2;
pub const TEAM_SAPPHIRE: i32 = 3;

pub fn team_label(team: i32) -> &'static str {
    match team {
        TEAM_AMBER => "Amber",
        TEAM_SAPPHIRE => "Sapphire",
        _ => "?",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Match {
    pub match_id: Option<u64>,
    pub build: Option<i32>,
    /// Match length in seconds of game clock (pauses excluded).
    pub duration_s: f32,
    pub winner_team: Option<i32>,
    pub players: Vec<Player>,
    pub kills: Vec<Kill>,
    pub objectives: Vec<Objective>,
}

impl Player {
    /// Items still owned at the end: purchases minus sales, in buy order.
    pub fn final_build(&self) -> Vec<&Purchase> {
        let mut owned: Vec<&Purchase> = Vec::new();
        for p in &self.purchases {
            if p.sold {
                if let Some(i) = owned.iter().position(|o| o.item_id == p.item_id) {
                    owned.remove(i);
                }
            } else {
                owned.push(p);
            }
        }
        owned
    }
}

impl Match {
    pub fn player(&self, slot: i32) -> Option<&Player> {
        self.players.iter().find(|p| p.slot == slot)
    }

    pub fn player_by_steam(&self, steam_id: u64) -> Option<&Player> {
        self.players.iter().find(|p| p.steam_id == steam_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Player {
    /// Controller entity index (player slot + 1).
    pub slot: i32,
    pub name: String,
    /// Serialized as a string: SteamID64 does not fit in a JavaScript number.
    #[serde(with = "u64_string")]
    pub steam_id: u64,
    pub team: i32,
    pub hero_id: i64,
    pub hero: String,
    /// Original lane assignment (same value on both teams means lane opponents).
    pub lane: i32,
    pub stats: Stats,
    /// Stat snapshot every `SAMPLE_EVERY_S` seconds of game time.
    pub samples: Vec<Sample>,
    pub purchases: Vec<Purchase>,
    /// Position track while alive, every `TRACK_EVERY_S` seconds.
    pub track: Vec<TrackPoint>,
    /// Fine-grained position while alive, every `MOTION_EVERY_S` seconds, for playback.
    #[serde(default)]
    pub motion: Vec<MotionPoint>,
    /// Signature ability, ultimate and active item casts.
    pub casts: Vec<Cast>,
    pub ult: UltStats,
    /// Inventory at the end of the match (`m_vecUpgrades`).
    #[serde(default)]
    pub items: Vec<OwnedItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedItem {
    pub id: u32,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AbilityKind {
    Ability,
    Ultimate,
    Item,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cast {
    pub t: f32,
    #[serde(default)]
    pub ability_id: u32,
    pub ability: String,
    pub kind: AbilityKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadyAbility {
    #[serde(default)]
    pub id: u32,
    pub name: String,
    pub kind: AbilityKind,
}

/// How the ultimate was used, measured on alive time only.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UltStats {
    pub learned_at: Option<f32>,
    pub casts: u32,
    /// Seconds alive with the ultimate ready.
    pub ready_alive_s: f32,
    /// Longest stretch alive with the ultimate ready, and when it started.
    pub longest_hold_s: f32,
    pub longest_hold_at: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    pub kills: i64,
    pub deaths: i64,
    pub assists: i64,
    pub net_worth: i64,
    pub gold_unspent: i64,
    pub last_hits: i64,
    pub denies: i64,
    pub level: i64,
    pub hero_damage: i64,
    pub hero_healing: i64,
    pub self_healing: i64,
    pub objective_damage: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub t: f32,
    pub alive: bool,
    pub stats: Stats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Purchase {
    pub t: f32,
    #[serde(default)]
    pub item_id: u32,
    pub item: String,
    pub sold: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TrackPoint {
    pub t: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    /// Current and max health; 0 in caches from before they were tracked.
    #[serde(default)]
    pub hp: i32,
    #[serde(default)]
    pub hp_max: i32,
}

/// Compact playback sample: `[t, x, y, hp]`, position rounded to whole units.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MotionPoint(pub f32, pub i32, pub i32, pub i32);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kill {
    pub t: f32,
    pub victim: i32,
    pub attacker: Option<i32>,
    pub assisters: Vec<i32>,
    pub pos: [f32; 3],
    /// Living allies of the victim within `NEAR_RADIUS` units.
    pub allies_near: u32,
    /// Living enemies of the victim within `NEAR_RADIUS` units.
    pub enemies_near: u32,
    /// Distance to the closest living ally, if any is alive.
    pub nearest_ally: Option<f32>,
    pub victim_net_worth: i64,
    pub victim_hp_max: i64,
    /// `None` when the victim had not learned the ultimate yet.
    pub victim_ult_ready: Option<bool>,
    /// Victim's abilities and active items that were off cooldown.
    pub victim_ready: Vec<ReadyAbility>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Objective {
    pub t: f32,
    /// Team that owned the destroyed objective.
    pub team: i32,
    pub class_id: i32,
    pub killer: Option<i32>,
}

pub const SAMPLE_EVERY_S: f32 = 30.0;
pub const TRACK_EVERY_S: f32 = 1.0;
pub const MOTION_EVERY_S: f32 = 0.25;
/// Radius used for "nearby" checks around a death, in Hammer units.
pub const NEAR_RADIUS: f32 = 2000.0;

mod u64_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Num(u64),
            Str(String),
        }
        match Raw::deserialize(d)? {
            Raw::Num(n) => Ok(n),
            Raw::Str(s) => s.parse().map_err(serde::de::Error::custom),
        }
    }
}
