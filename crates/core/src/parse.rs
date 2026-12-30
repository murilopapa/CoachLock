//! One streaming pass over a `.dem` file that builds a [`Match`].

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use boon::{CatalogNames, Context, Entity, Serializer};
use boon_proto::proto::{
    CCitadelUserMessageGameOver, CCitadelUserMessageItemPurchaseNotification,
    CCitadelUserMsgBossKilled, CCitadelUserMsgHeroKilled,
};
use prost::Message;

use crate::abilities::{self, AbilityTracker, SIGNATURE_SLOTS, ULT_SLOT};
use crate::model::*;

const CONTROLLER: &str = "CCitadelPlayerController";
const PAWN: &str = "CCitadelPlayerPawn";
const RULES: &str = "CCitadelGameRulesProxy";

const EV_HERO_KILLED: u32 = 319;
const EV_GAME_OVER: u32 = 346;
const EV_BOSS_KILLED: u32 = 347;
const EV_ITEM_PURCHASE: u32 = 360;

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("falha ao ler o replay: {0}")]
    Demo(#[from] boon::Error),
}

/// Field keys resolved once from each class serializer.
#[derive(Default)]
struct ControllerKeys {
    name: Option<u64>,
    steam: Option<u64>,
    team: Option<u64>,
    pawn: Option<u64>,
    lane: Option<u64>,
    hero: Option<u64>,
    alive: Option<u64>,
    kills: Option<u64>,
    deaths: Option<u64>,
    assists: Option<u64>,
    net_worth: Option<u64>,
    gold: Option<u64>,
    last_hits: Option<u64>,
    denies: Option<u64>,
    level: Option<u64>,
    hero_damage: Option<u64>,
    hero_healing: Option<u64>,
    self_healing: Option<u64>,
    objective_damage: Option<u64>,
    health_max: Option<u64>,
    tick_base: Option<u64>,
    upgrades: Option<u64>,
    upgrade_slots: Vec<Option<u64>>,
}

impl ControllerKeys {
    fn resolve(s: &Serializer) -> Self {
        let g = |f: &str| s.resolve_field_key(&format!("m_PlayerDataGlobal.{f}"));
        Self {
            name: s.resolve_field_key("m_iszPlayerName"),
            steam: s.resolve_field_key("m_steamID"),
            team: s.resolve_field_key("m_iTeamNum"),
            pawn: s.resolve_field_key("m_hPawn"),
            lane: s.resolve_field_key("m_nOriginalLaneAssignment"),
            hero: g("m_nHeroID"),
            alive: g("m_bAlive"),
            kills: g("m_iPlayerKills"),
            deaths: g("m_iDeaths"),
            assists: g("m_iPlayerAssists"),
            net_worth: g("m_iGoldNetWorth"),
            gold: g("m_iGold"),
            last_hits: g("m_iLastHits"),
            denies: g("m_iDenies"),
            level: g("m_iLevel"),
            hero_damage: g("m_iHeroDamage"),
            hero_healing: g("m_iHeroHealing"),
            self_healing: g("m_iSelfHealing"),
            objective_damage: g("m_iObjectiveDamage"),
            health_max: g("m_iHealthMax"),
            tick_base: s.resolve_field_key("m_nTickBase"),
            upgrades: g("m_vecUpgrades"),
            upgrade_slots: (0..32)
                .map(|i| s.resolve_field_key(&format!("m_PlayerDataGlobal.m_vecUpgrades.{i}")))
                .collect(),
        }
    }

    fn stats(&self, e: &Entity) -> Stats {
        Stats {
            kills: e.get_i64(self.kills),
            deaths: e.get_i64(self.deaths),
            assists: e.get_i64(self.assists),
            net_worth: e.get_i64(self.net_worth),
            gold_unspent: e.get_i64(self.gold),
            last_hits: e.get_i64(self.last_hits),
            denies: e.get_i64(self.denies),
            level: e.get_i64(self.level),
            hero_damage: e.get_i64(self.hero_damage),
            hero_healing: e.get_i64(self.hero_healing),
            self_healing: e.get_i64(self.self_healing),
            objective_damage: e.get_i64(self.objective_damage),
        }
    }
}

struct PawnKeys {
    cell: [Option<u64>; 3],
    offset: [Option<u64>; 3],
    health: Option<u64>,
}

impl PawnKeys {
    fn resolve(s: &Serializer) -> Self {
        let k = |f: &str| {
            s.resolve_field_key(&format!("CBodyComponent.m_skeletonInstance.m_vecOrigin.{f}"))
        };
        Self {
            cell: [k("m_cellX"), k("m_cellY"), k("m_cellZ")],
            offset: [k("m_vecX"), k("m_vecY"), k("m_vecZ")],
            health: s.resolve_field_key("m_iHealth"),
        }
    }
}

struct RulesKeys {
    start: Option<u64>,
    paused_ticks: Option<u64>,
    paused: Option<u64>,
    pause_start: Option<u64>,
}

/// Live state for one player while streaming.
#[derive(Default)]
struct PlayerAcc {
    name: String,
    steam_id: u64,
    team: i32,
    hero_id: i64,
    lane: i32,
    stats: Stats,
    hp_max: i64,
    samples: Vec<Sample>,
    purchases: Vec<Purchase>,
    track: Vec<TrackPoint>,
    motion: Vec<MotionPoint>,
    casts: Vec<Cast>,
    ult: UltStats,
    /// Start of the current alive stretch with the ultimate ready.
    ult_since: Option<f32>,
    /// Current inventory item ids.
    items: Vec<u32>,
}

impl PlayerAcc {
    fn close_ult_hold(&mut self, t: f32) {
        if let Some(since) = self.ult_since.take() {
            let len = t - since;
            self.ult.ready_alive_s += len;
            if len > self.ult.longest_hold_s {
                self.ult.longest_hold_s = len;
                self.ult.longest_hold_at = Some(since);
            }
        }
    }
}

/// Game clock at one tick.
#[derive(Clone, Copy)]
struct Clock {
    /// Seconds since the match started, pauses excluded.
    t: f32,
    /// Server time, the base of ability cooldown fields.
    now: f32,
}

/// Player pawns this tick: (controller slot, team, position, alive, health).
type Positions = Vec<(i32, i32, [f32; 3], bool, i32)>;

pub fn parse_demo(path: &Path, mut progress: impl FnMut(f32)) -> Result<Match, ParseError> {
    let parser = boon::Parser::from_file(path)?;
    parser.verify()?;
    let header = parser.file_header()?;
    let info = parser.file_info()?;
    let total_ticks = info.playback_ticks.unwrap_or(0).max(1) as f32;
    let match_id = info
        .game_info
        .as_ref()
        .and_then(|g| g.dota.as_ref())
        .and_then(|d| d.match_id);
    let names = CatalogNames::load(None).ok();

    let ability_classes = abilities::ability_classes(parser.parse_init()?.serializers());
    let classes: HashSet<&str> = [CONTROLLER, PAWN, RULES]
        .into_iter()
        .chain(ability_classes.iter().map(String::as_str))
        .collect();
    let events: HashSet<u32> = [EV_HERO_KILLED, EV_GAME_OVER, EV_BOSS_KILLED, EV_ITEM_PURCHASE]
        .into_iter()
        .collect();

    let mut ck: Option<ControllerKeys> = None;
    let mut pk: Option<PawnKeys> = None;
    let mut rk: Option<RulesKeys> = None;
    let mut players: BTreeMap<i32, PlayerAcc> = BTreeMap::new();
    let mut kills = Vec::new();
    let mut objectives = Vec::new();
    let mut winner = None;
    let mut next_sample = 0.0f32;
    let mut next_track = 0.0f32;
    let mut next_motion = 0.0f32;
    let mut last_t = 0.0f32;
    let mut last_progress = 0.0f32;
    let mut tick_offset: Option<i64> = None;
    let mut tracker = AbilityTracker::default();
    let classify = |id: u32, slot: i32| -> Option<AbilityKind> {
        if SIGNATURE_SLOTS.contains(&slot) {
            return Some(if slot == ULT_SLOT {
                AbilityKind::Ultimate
            } else {
                AbilityKind::Ability
            });
        }
        names
            .as_ref()
            .filter(|n| n.ability_name(id).starts_with("upgrade_"))
            .map(|_| AbilityKind::Item)
    };

    // A property filter drops nested `m_PlayerDataGlobal` fields, so decode whole classes.
    parser.run_to_end_with_properties(&classes, &[], Some(&events), |ctx, evs| {
        let ser = ctx.serializers();
        if ck.is_none()
            && let Some(s) = ser.get(CONTROLLER)
        {
            ck = Some(ControllerKeys::resolve(s));
        }
        if pk.is_none()
            && let Some(s) = ser.get(PAWN)
        {
            pk = Some(PawnKeys::resolve(s));
        }
        if rk.is_none()
            && let Some(s) = ser.get(RULES)
        {
            rk = Some(RulesKeys {
                start: s.resolve_field_key("m_pGameRules.m_flGameStartTime"),
                paused_ticks: s.resolve_field_key("m_pGameRules.m_nTotalPausedTicks"),
                paused: s.resolve_field_key("m_pGameRules.m_bGamePaused"),
                pause_start: s.resolve_field_key("m_pGameRules.m_nPauseStartTick"),
            });
        }
        let (Some(ck), Some(pk), Some(rk)) = (&ck, &pk, &rk) else {
            return;
        };

        let p = ctx.tick() as f32 / total_ticks;
        if p - last_progress >= 0.01 {
            last_progress = p;
            progress(p.min(1.0));
        }

        if tick_offset.is_none() {
            tick_offset = server_tick_offset(ctx, ck);
        }
        let clock = tick_offset.and_then(|offset| game_clock(ctx, rk, offset));

        // Ability state must see every tick's updates, even before the match starts.
        tracker.update(
            ctx,
            |handle| pawn_slot(ctx, ck, (handle & boon::ENTITY_HANDLE_INDEX_MASK) as i32),
            classify,
            |player, id, kind| {
                let Some(c) = clock.filter(|c| c.t >= 0.0) else {
                    return;
                };
                if let Some(acc) = players.get_mut(&player) {
                    if kind == AbilityKind::Ultimate {
                        acc.ult.casts += 1;
                    }
                    acc.casts.push(Cast {
                        t: c.t,
                        ability_id: id,
                        ability: item_name(names.as_ref(), id),
                        kind,
                    });
                }
            },
        );

        let Some(clock) = clock.filter(|c| c.t >= 0.0) else {
            return;
        };
        let t = clock.t;
        last_t = t;

        let want_sample = t >= next_sample;
        let want_track = t >= next_track;
        let want_motion = t >= next_motion;
        if !(want_sample || want_track || want_motion || !evs.is_empty()) {
            return;
        }

        let positions = positions(ctx, ck, pk, &mut players, want_sample.then_some(t));
        if want_sample {
            next_sample = t + SAMPLE_EVERY_S;
        }
        if want_motion {
            next_motion = t + MOTION_EVERY_S;
            for &(slot, _, [x, y, _], alive, hp) in &positions {
                if alive && let Some(acc) = players.get_mut(&slot) {
                    acc.motion.push(MotionPoint(t, x.round() as i32, y.round() as i32, hp));
                }
            }
        }
        if want_track {
            next_track = t + TRACK_EVERY_S;
            for &(slot, _, [x, y, z], alive, hp) in &positions {
                let Some(acc) = players.get_mut(&slot) else {
                    continue;
                };
                if alive {
                    acc.track.push(TrackPoint {
                        t,
                        x,
                        y,
                        z,
                        hp,
                        hp_max: acc.hp_max as i32,
                    });
                }
                let ult = tracker.ult_ready(slot, clock.now);
                if ult.is_some() && acc.ult.learned_at.is_none() {
                    acc.ult.learned_at = Some(t);
                }
                if alive && ult == Some(true) {
                    acc.ult_since.get_or_insert(t);
                } else {
                    acc.close_ult_hold(t);
                }
            }
        }

        for ev in evs {
            match ev.msg_type {
                EV_HERO_KILLED => {
                    if let Ok(m) = CCitadelUserMsgHeroKilled::decode(ev.payload.as_slice()) {
                        if let Some(mut k) = kill_from(ctx, &m, t, &positions, &players) {
                            k.victim_ult_ready = tracker.ult_ready(k.victim, clock.now);
                            k.victim_ready = tracker
                                .ready(k.victim, clock.now)
                                .into_iter()
                                .map(|(id, kind)| ReadyAbility {
                                    id,
                                    name: item_name(names.as_ref(), id),
                                    kind,
                                })
                                .collect();
                            if let Some(acc) = players.get_mut(&k.victim) {
                                acc.close_ult_hold(t);
                            }
                            kills.push(k);
                        }
                    }
                }
                EV_ITEM_PURCHASE => {
                    if let Ok(m) =
                        CCitadelUserMessageItemPurchaseNotification::decode(ev.payload.as_slice())
                        && let Some(slot) = m.userid.map(|u| u + 1)
                        && let Some(acc) = players.get_mut(&slot)
                    {
                        let id = m.ability_id.unwrap_or(0);
                        acc.purchases.push(Purchase {
                            t,
                            item_id: id,
                            item: item_name(names.as_ref(), id),
                            sold: m.sell.unwrap_or(false),
                        });
                    }
                }
                EV_BOSS_KILLED => {
                    if let Ok(m) = CCitadelUserMsgBossKilled::decode(ev.payload.as_slice()) {
                        objectives.push(Objective {
                            t,
                            team: m.objective_team.unwrap_or(0),
                            class_id: m.entity_killed_class.unwrap_or(0),
                            killer: boon::protobuf_handle_index(m.entity_killer)
                                .and_then(|i| owner_slot(ctx, i, &positions)),
                        });
                    }
                }
                EV_GAME_OVER => {
                    if let Ok(m) = CCitadelUserMessageGameOver::decode(ev.payload.as_slice()) {
                        winner = m.winning_team;
                    }
                }
                _ => {}
            }
        }
    })?;
    progress(1.0);
    for acc in players.values_mut() {
        acc.close_ult_hold(last_t);
    }

    let players = players
        .into_iter()
        .filter(|(_, a)| a.team == TEAM_AMBER || a.team == TEAM_SAPPHIRE)
        .map(|(slot, a)| Player {
            slot,
            hero: names
                .as_ref()
                .map(|n| n.hero_name(a.hero_id).to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("hero_{}", a.hero_id)),
            name: a.name,
            steam_id: a.steam_id,
            team: a.team,
            hero_id: a.hero_id,
            lane: a.lane,
            stats: a.stats,
            samples: a.samples,
            purchases: a.purchases,
            track: a.track,
            motion: a.motion,
            casts: a.casts,
            ult: a.ult,
            items: a
                .items
                .iter()
                .map(|&id| OwnedItem {
                    id,
                    name: item_name(names.as_ref(), id),
                })
                .collect(),
        })
        .collect();

    Ok(Match {
        match_id,
        build: header.build_num,
        duration_s: last_t,
        winner_team: winner,
        players,
        kills,
        objectives,
    })
}

/// Server ticks that elapsed before the demo's first tick.
///
/// Demo ticks start at 0 while the server clock does not; the controllers'
/// `m_nTickBase` carries the server tick.
fn server_tick_offset(ctx: &Context, ck: &ControllerKeys) -> Option<i64> {
    ctx.entities()
        .iter()
        .filter(|(_, c)| c.class_name.as_ref() == CONTROLLER)
        .map(|(_, c)| c.get_i64(ck.tick_base))
        .filter(|&base| base > 0)
        .map(|base| base - i64::from(ctx.tick()))
        .min()
}

/// Game clock at this tick. `None` until the match start time is known.
fn game_clock(ctx: &Context, rk: &RulesKeys, offset: i64) -> Option<Clock> {
    let rules = ctx
        .entities()
        .iter()
        .find(|(_, e)| e.class_name.as_ref() == RULES)?
        .1;
    let start = rules.get_f32(rk.start);
    if start <= 0.0 {
        return None;
    }
    let server_tick = i64::from(ctx.tick()) + offset;
    // `m_nTotalPausedTicks` only grows when a pause ends, so add the running one.
    let mut paused = rules.get_i64(rk.paused_ticks);
    if rules.get_bool(rk.paused) {
        paused += (server_tick - rules.get_i64(rk.pause_start)).max(0);
    }
    let now = (server_tick - paused) as f32 * ctx.tick_interval();
    Some(Clock {
        t: now - start,
        now,
    })
}

/// Refresh player identity, optionally record a stat sample, and return the
/// position of every player pawn.
fn positions(
    ctx: &Context,
    ck: &ControllerKeys,
    pk: &PawnKeys,
    players: &mut BTreeMap<i32, PlayerAcc>,
    sample_at: Option<f32>,
) -> Positions {
    let ents = ctx.entities();
    let mut out = Vec::new();
    for (slot, c) in ents.iter() {
        if c.class_name.as_ref() != CONTROLLER {
            continue;
        }
        let acc = players.entry(slot).or_default();
        if let Some(name) = c.get_string(ck.name) {
            acc.name = name;
        }
        acc.steam_id = c.get_u64(ck.steam).unwrap_or(acc.steam_id);
        acc.team = c.get_i64(ck.team) as i32;
        acc.hero_id = c.get_i64(ck.hero);
        acc.lane = c.get_i64(ck.lane) as i32;
        acc.stats = ck.stats(c);
        acc.hp_max = c.get_i64(ck.health_max);
        if sample_at.is_some() {
            let count = (c.get_i64(ck.upgrades).max(0) as usize).min(ck.upgrade_slots.len());
            acc.items = ck.upgrade_slots[..count]
                .iter()
                .map(|&k| c.get_u32(k))
                .filter(|&id| id != 0)
                .collect();
        }
        let alive = c.get_bool(ck.alive);
        if let Some(t) = sample_at {
            acc.samples.push(Sample {
                t,
                alive,
                stats: acc.stats.clone(),
            });
        }
        let Some(pawn) = c.get_handle(ck.pawn).and_then(|h| ents.get_by_handle(h)) else {
            continue;
        };
        let pos = boon::world_position(pawn, pk.cell, pk.offset);
        let hp = pawn.get_i64(pk.health) as i32;
        out.push((slot, acc.team, [pos[0] as f32, pos[1] as f32, pos[2] as f32], alive, hp));
    }
    out
}

/// Map an entity index (pawn or controller) to its controller slot.
fn owner_slot(ctx: &Context, index: i32, positions: &Positions) -> Option<i32> {
    if positions.iter().any(|p| p.0 == index) {
        return Some(index);
    }
    pawn_owner(ctx, index)
}

/// Like [`pawn_owner`] but with the `m_hPawn` key already resolved.
fn pawn_slot(ctx: &Context, ck: &ControllerKeys, pawn_index: i32) -> Option<i32> {
    ctx.entities()
        .iter()
        .filter(|(_, c)| c.class_name.as_ref() == CONTROLLER)
        .find(|(_, c)| {
            c.get_handle(ck.pawn)
                .is_some_and(|h| (h & boon::ENTITY_HANDLE_INDEX_MASK) as i32 == pawn_index)
        })
        .map(|(slot, _)| slot)
}

fn pawn_owner(ctx: &Context, pawn_index: i32) -> Option<i32> {
    let ents = ctx.entities();
    let ser = ctx.serializers().get(CONTROLLER)?;
    let key = ser.resolve_field_key("m_hPawn");
    ents.iter()
        .filter(|(_, c)| c.class_name.as_ref() == CONTROLLER)
        .find(|(_, c)| {
            c.get_handle(key)
                .is_some_and(|h| (h & boon::ENTITY_HANDLE_INDEX_MASK) as i32 == pawn_index)
        })
        .map(|(slot, _)| slot)
}

fn kill_from(
    ctx: &Context,
    m: &CCitadelUserMsgHeroKilled,
    t: f32,
    positions: &Positions,
    players: &BTreeMap<i32, PlayerAcc>,
) -> Option<Kill> {
    let victim = pawn_owner(ctx, m.entindex_victim?)?;
    let attacker = m.entindex_attacker.and_then(|i| pawn_owner(ctx, i));
    let assisters = m
        .entindex_assisters
        .iter()
        .filter_map(|&i| pawn_owner(ctx, i))
        .collect();
    let &(_, team, pos, _, _) = positions.iter().find(|p| p.0 == victim)?;

    let mut allies_near = 0;
    let mut enemies_near = 0;
    let mut nearest_ally: Option<f32> = None;
    for &(slot, other_team, other_pos, alive, _) in positions {
        if slot == victim || !alive {
            continue;
        }
        let d = dist(pos, other_pos);
        if other_team == team {
            nearest_ally = Some(nearest_ally.map_or(d, |n| n.min(d)));
            if d <= NEAR_RADIUS {
                allies_near += 1;
            }
        } else if d <= NEAR_RADIUS {
            enemies_near += 1;
        }
    }
    let acc = players.get(&victim);
    Some(Kill {
        t,
        victim,
        attacker,
        assisters,
        pos,
        allies_near,
        enemies_near,
        nearest_ally,
        victim_net_worth: acc.map_or(0, |a| a.stats.net_worth),
        victim_hp_max: acc.map_or(0, |a| a.hp_max),
        victim_ult_ready: None,
        victim_ready: Vec::new(),
    })
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn item_name(names: Option<&CatalogNames>, id: u32) -> String {
    let Some(names) = names else {
        return format!("item_{id}");
    };
    let internal = names.ability_name(id);
    if internal.is_empty() {
        return format!("item_{id}");
    }
    match names.ability_display_name(internal) {
        Some(display) => display.to_string(),
        None => prettify(internal),
    }
}

/// `upgrade_snow_shovel` -> `Snow Shovel`, for items the catalog has no label for.
pub(crate) fn prettify(internal: &str) -> String {
    let base = internal.strip_prefix("upgrade_").unwrap_or(internal);
    base.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}
