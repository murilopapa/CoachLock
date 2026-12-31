//! Deterministic checks that turn a parsed [`Match`] into coaching findings.

use serde::Serialize;

use crate::model::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    High,
    Medium,
    Low,
    Good,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub category: &'static str,
    pub title: String,
    pub detail: String,
    /// Game time the finding points at, if it is about a moment.
    pub at: Option<f32>,
}

/// Which half of the map a point is in, judged from each team's spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Own,
    Middle,
    Enemy,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Side::Own => "lado aliado",
            Side::Middle => "meio do mapa",
            Side::Enemy => "lado inimigo",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Death {
    pub t: f32,
    pub killer: Option<String>,
    pub assisters: Vec<String>,
    pub allies_near: u32,
    pub enemies_near: u32,
    pub nearest_ally: Option<f32>,
    pub side: Side,
    pub tags: Vec<&'static str>,
    pub pos: [f32; 3],
    /// `None` when the ultimate was not learned yet.
    pub ult_ready: Option<bool>,
    /// Abilities and active items that were off cooldown.
    pub ready: Vec<ReadyAbility>,
    /// Casts in the `REACTION_WINDOW_S` seconds before the death.
    pub used_before: Vec<String>,
    /// Allies alive at the moment of the death (out of 5).
    pub allies_alive: u32,
    /// Allies who died nearby shortly before: "Hero (-8s)".
    pub ally_deaths_before: Vec<String>,
    /// Seconds alive since the last respawn (or since the match started).
    pub alive_for: f32,
    /// Seconds from the last time health was above 90% to the death; `None`
    /// when health was not tracked.
    pub time_to_die: Option<f32>,
}

/// Window before a death in which casts count as a reaction.
pub const REACTION_WINDOW_S: f32 = 10.0;
/// Allied deaths this recent and this close mean the fight was already lost.
pub(crate) const LOST_FIGHT_S: f32 = 20.0;
pub(crate) const LOST_FIGHT_RADIUS: f32 = 3000.0;
/// Dying this soon after respawning counts as running back in too early.
const QUICK_DEATH_AFTER_RESPAWN_S: f32 = 40.0;
/// Below this, the death was a burst: no time to react.
const BURST_S: f32 = 1.5;

#[derive(Debug, Clone, Serialize)]
pub struct AbilityUse {
    pub id: u32,
    pub name: String,
    pub kind: AbilityKind,
    pub casts: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Compare {
    pub souls_per_min: f32,
    pub lobby_souls_per_min: f32,
    pub souls_rank: usize,
    pub kill_participation: f32,
    pub hero_damage: i64,
    pub lobby_hero_damage: f32,
    pub objective_damage: i64,
    pub team_objective_damage: f32,
    pub deaths: i64,
    pub lobby_deaths: f32,
    pub time_dead_pct: f32,
    pub lane_opponents: Vec<String>,
    /// Player net worth minus the lane opponents' average, sampled at 10 minutes.
    pub lane_nw_diff_10: Option<i64>,
    pub lane_lh_diff_10: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub slot: i32,
    pub won: Option<bool>,
    pub compare: Compare,
    pub deaths: Vec<Death>,
    pub findings: Vec<Finding>,
    /// Net worth minus the lane opponents' average, per sample.
    pub lane_nw_diff: Vec<(f32, i64)>,
    pub ult: UltStats,
    /// Cast count per ability, ultimate first, then abilities, then items.
    pub ability_use: Vec<AbilityUse>,
}

pub fn fmt_time(t: f32) -> String {
    let s = t.max(0.0) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

fn avg(values: impl Iterator<Item = f32>) -> f32 {
    let (sum, n) = values.fold((0.0, 0), |(s, n), v| (s + v, n + 1));
    if n == 0 { 0.0 } else { sum / n as f32 }
}

fn dist2(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Average first tracked position of each team, used as its base.
fn team_bases(m: &Match) -> [Option<[f32; 3]>; 2] {
    let base = |team: i32| {
        let points: Vec<[f32; 3]> = m
            .players
            .iter()
            .filter(|p| p.team == team)
            .filter_map(|p| p.track.first().map(|t| [t.x, t.y, t.z]))
            .collect();
        (!points.is_empty()).then(|| {
            let n = points.len() as f32;
            let s = points
                .iter()
                .fold([0.0; 3], |a, p| [a[0] + p[0], a[1] + p[1], a[2] + p[2]]);
            [s[0] / n, s[1] / n, s[2] / n]
        })
    };
    [base(TEAM_AMBER), base(TEAM_SAPPHIRE)]
}

pub fn side_of(m: &Match, team: i32, pos: [f32; 3]) -> Side {
    let [amber, sapphire] = team_bases(m);
    let (Some(own), Some(enemy)) = (if team == TEAM_AMBER {
        (amber, sapphire)
    } else {
        (sapphire, amber)
    }) else {
        return Side::Middle;
    };
    let d_own = dist2(pos, own);
    let d_enemy = dist2(pos, enemy);
    let ratio = (d_own - d_enemy) / (d_own + d_enemy).max(1.0);
    if ratio < -0.15 {
        Side::Own
    } else if ratio > 0.15 {
        Side::Enemy
    } else {
        Side::Middle
    }
}

fn hero_of(m: &Match, slot: i32) -> String {
    m.player(slot).map_or_else(|| "?".into(), |p| p.hero.clone())
}

fn sample_at(p: &Player, t: f32) -> Option<&Sample> {
    p.samples.iter().min_by(|a, b| {
        (a.t - t).abs().total_cmp(&(b.t - t).abs())
    })
}

pub fn analyze(m: &Match, slot: i32) -> Option<Report> {
    let me = m.player(slot)?;
    let minutes = (m.duration_s / 60.0).max(1.0);
    let team = me.team;
    let allies: Vec<&Player> = m.players.iter().filter(|p| p.team == team).collect();
    let enemies: Vec<&Player> = m.players.iter().filter(|p| p.team != team).collect();
    let lane_opps: Vec<&Player> = enemies.iter().copied().filter(|p| p.lane == me.lane).collect();

    // Lobby comparisons.
    let spm = |p: &Player| p.stats.net_worth as f32 / minutes;
    let mut by_souls: Vec<&Player> = m.players.iter().collect();
    by_souls.sort_by(|a, b| b.stats.net_worth.cmp(&a.stats.net_worth));
    let souls_rank = by_souls.iter().position(|p| p.slot == slot).unwrap_or(0) + 1;
    let team_kills: i64 = allies.iter().map(|p| p.stats.kills).sum();
    let kill_participation = if team_kills > 0 {
        (me.stats.kills + me.stats.assists) as f32 / team_kills as f32
    } else {
        0.0
    };
    let dead_samples = me.samples.iter().filter(|s| !s.alive).count();
    let time_dead_pct = dead_samples as f32 / me.samples.len().max(1) as f32;

    let lane_diff_at = |t: f32| -> Option<(i64, i64)> {
        let mine = sample_at(me, t)?;
        if lane_opps.is_empty() {
            return None;
        }
        let (nw, lh): (Vec<i64>, Vec<i64>) = lane_opps
            .iter()
            .filter_map(|o| sample_at(o, t))
            .map(|s| (s.stats.net_worth, s.stats.last_hits))
            .unzip();
        let n = nw.len().max(1) as i64;
        Some((
            mine.stats.net_worth - nw.iter().sum::<i64>() / n,
            mine.stats.last_hits - lh.iter().sum::<i64>() / n,
        ))
    };
    let lane_10 = (m.duration_s > 600.0).then(|| lane_diff_at(600.0)).flatten();
    let lane_nw_diff = me
        .samples
        .iter()
        .filter_map(|s| lane_diff_at(s.t).map(|(nw, _)| (s.t, nw)))
        .collect();

    let compare = Compare {
        souls_per_min: spm(me),
        lobby_souls_per_min: avg(m.players.iter().map(spm)),
        souls_rank,
        kill_participation,
        hero_damage: me.stats.hero_damage,
        lobby_hero_damage: avg(m.players.iter().map(|p| p.stats.hero_damage as f32)),
        objective_damage: me.stats.objective_damage,
        team_objective_damage: avg(allies.iter().map(|p| p.stats.objective_damage as f32)),
        deaths: me.stats.deaths,
        lobby_deaths: avg(m.players.iter().map(|p| p.stats.deaths as f32)),
        time_dead_pct,
        lane_opponents: lane_opps.iter().map(|p| p.hero.clone()).collect(),
        lane_nw_diff_10: lane_10.map(|d| d.0),
        lane_lh_diff_10: lane_10.map(|d| d.1),
    };

    let deaths = deaths_of(m, me);
    let mut findings = Vec::new();
    death_findings(&deaths, &compare, &mut findings);
    economy_findings(me, &compare, m, &mut findings);
    impact_findings(&compare, &mut findings);
    ability_findings(me, &deaths, m.duration_s, &mut findings);
    highlight_findings(m, me, &compare, &deaths, &mut findings);
    findings.sort_by_key(|f| f.severity);

    Some(Report {
        slot,
        won: m.winner_team.map(|w| w == team),
        compare,
        deaths,
        findings,
        lane_nw_diff,
        ult: me.ult.clone(),
        ability_use: ability_use(me),
    })
}

fn deaths_of(m: &Match, me: &Player) -> Vec<Death> {
    let mine: Vec<&Kill> = m.kills.iter().filter(|k| k.victim == me.slot).collect();
    mine.iter()
        .enumerate()
        .map(|(i, k)| {
            let side = side_of(m, me.team, k.pos);
            let allies: Vec<&Player> =
                m.players.iter().filter(|p| p.team == me.team && p.slot != me.slot).collect();
            let allies_alive = allies.iter().filter(|p| alive_at(p, k.t)).count() as u32;
            let ally_deaths_before: Vec<String> = m
                .kills
                .iter()
                .filter(|a| a.t < k.t && k.t - a.t <= LOST_FIGHT_S)
                .filter(|a| allies.iter().any(|p| p.slot == a.victim))
                .filter(|a| dist2(a.pos, k.pos) <= LOST_FIGHT_RADIUS)
                .map(|a| format!("{} (-{:.0}s)", hero_of(m, a.victim), k.t - a.t))
                .collect();
            let prev_death = i.checked_sub(1).map(|j| mine[j].t);
            // Respawn: the first track point after the gap that follows the previous death
            // (the track can run a second or two past the kill).
            let respawn = prev_death.map_or(0.0, |prev| {
                me.track
                    .windows(2)
                    .find(|w| w[1].t > prev && w[1].t - w[0].t > 4.0)
                    .map_or(prev, |w| w[1].t)
            });
            let alive_for = k.t - respawn;
            let time_to_die = time_to_die(me, k.t);
            let burst = time_to_die.is_some_and(|s| s < BURST_S);
            // Abilities never cast all match are passives (or unused): not a missed reaction.
            let ready: Vec<ReadyAbility> = k
                .victim_ready
                .iter()
                .filter(|r| me.casts.iter().any(|c| c.ability_id == r.id))
                .cloned()
                .collect();
            let used_before = count_names(
                me.casts
                    .iter()
                    .filter(|c| c.t <= k.t && k.t - c.t <= REACTION_WINDOW_S)
                    .map(|c| c.ability.as_str()),
            );

            let lost_fight = !ally_deaths_before.is_empty();
            let team_down = allies_alive <= 2;
            let mut tags = Vec::new();
            if lost_fight {
                tags.push("aliados caíram antes");
            } else if team_down {
                tags.push("time já tinha caído");
            } else if k.allies_near == 0 && k.enemies_near >= 1 {
                tags.push("sozinho");
            }
            if k.enemies_near >= k.allies_near + 2 {
                tags.push("em desvantagem numérica");
            }
            if !lost_fight && !team_down && k.nearest_ally.is_some_and(|d| d > 5000.0) {
                tags.push("longe do time");
            }
            // Pushing the enemy base with the team is not a positioning mistake.
            if side == Side::Enemy && k.allies_near < 2 {
                tags.push("no lado inimigo");
            }
            if prev_death.is_some() && alive_for < QUICK_DEATH_AFTER_RESPAWN_S {
                tags.push("morte logo após respawn");
            }
            if burst {
                tags.push("morte rápida (burst)");
            }
            if k.victim_ult_ready == Some(true) {
                tags.push("ult pronta");
            }
            if used_before.is_empty() && ready.len() >= 2 && !burst {
                tags.push("não usou habilidades");
            }
            Death {
                t: k.t,
                killer: k.attacker.filter(|&a| a != me.slot).map(|a| hero_of(m, a)),
                assisters: k.assisters.iter().map(|&a| hero_of(m, a)).collect(),
                allies_near: k.allies_near,
                enemies_near: k.enemies_near,
                nearest_ally: k.nearest_ally,
                side,
                tags,
                pos: k.pos,
                ult_ready: k.victim_ult_ready,
                ready,
                used_before,
                allies_alive,
                ally_deaths_before,
                alive_for,
                time_to_die,
            }
        })
        .collect()
}

/// Whether the player has a position within a second of `t` (tracks skip dead time).
fn alive_at(p: &Player, t: f32) -> bool {
    p.track.iter().any(|tp| (tp.t - t).abs() <= TRACK_EVERY_S)
}

/// Seconds from the last time the player was above 90% health to `t`, looking
/// back at most 30 s. `None` when health was not tracked or never that high.
fn time_to_die(p: &Player, t: f32) -> Option<f32> {
    let hp_max = p.track.iter().rev().find(|tp| tp.t <= t)?.hp_max;
    if hp_max <= 0 {
        return None;
    }
    let healthy = |hp: i32| hp as f32 >= hp_max as f32 * 0.9;
    let last = if p.motion.is_empty() {
        p.track.iter().rev().filter(|tp| tp.t <= t && t - tp.t <= 30.0).find(|tp| healthy(tp.hp)).map(|tp| tp.t)
    } else {
        p.motion.iter().rev().filter(|s| s.0 <= t && t - s.0 <= 30.0).find(|s| healthy(s.3)).map(|s| s.0)
    };
    last.map(|from| t - from)
}


fn death_findings(deaths: &[Death], c: &Compare, out: &mut Vec<Finding>) {
    let alone: Vec<&Death> = deaths.iter().filter(|d| d.tags.contains(&"sozinho")).collect();
    if !alone.is_empty() {
        let times: Vec<String> = alone.iter().map(|d| fmt_time(d.t)).collect();
        out.push(Finding {
            severity: if alone.len() >= 3 { Severity::High } else { Severity::Medium },
            category: "posicionamento",
            title: format!("{} morte(s) sem nenhum aliado por perto", alone.len()),
            detail: format!(
                "Em {} você morreu sem aliado num raio de ~{}m. Antes de avançar sozinho, \
                 confira no minimapa quantos inimigos estão sumidos.",
                times.join(", "),
                (NEAR_RADIUS * 0.0254).round()
            ),
            at: alone.first().map(|d| d.t),
        });
    }

    // Deaths while pushing with the team are left out (the tag needs fewer than 2 allies near).
    let enemy_side: Vec<&Death> = deaths.iter().filter(|d| d.tags.contains(&"no lado inimigo")).collect();
    if enemy_side.len() >= 3 {
        out.push(Finding {
            severity: Severity::Medium,
            category: "posicionamento",
            title: format!("{} mortes no lado inimigo sem o time junto", enemy_side.len()),
            detail: "Você morreu em território inimigo com menos de 2 aliados por perto. Avance \
                     quando a sua lane estiver empurrada e o time estiver junto, ou quando os \
                     inimigos estiverem aparecendo em outro lugar."
                .into(),
            at: enemy_side.first().map(|d| d.t),
        });
    }

    let stayed: Vec<&Death> = deaths
        .iter()
        .filter(|d| d.tags.contains(&"aliados caíram antes") || d.tags.contains(&"time já tinha caído"))
        .collect();
    if stayed.len() >= 2 {
        let times: Vec<String> = stayed.iter().map(|d| fmt_time(d.t)).collect();
        out.push(Finding {
            severity: Severity::Low,
            category: "decisão",
            title: format!("{} mortes depois que a luta já estava perdida", stayed.len()),
            detail: format!(
                "Em {} os aliados já tinham caído perto de você (ou o time quase todo estava \n                 morto). Não foi andar sozinho: foi ficar por último. Quando dois aliados caem, \n                 recue pra perto da torre e espere o time renascer.",
                times.join(", ")
            ),
            at: stayed.first().map(|d| d.t),
        });
    }

    let chained: Vec<&Death> = deaths
        .iter()
        .filter(|d| d.tags.contains(&"morte logo após respawn"))
        .collect();
    if chained.len() >= 2 {
        out.push(Finding {
            severity: Severity::Medium,
            category: "decisão",
            title: format!("{} mortes logo depois de renascer", chained.len()),
            detail: "Você morreu menos de 40s depois de renascer. Depois do respawn, \
                     junte-se ao time ou farme numa área segura até a luta seguinte."
                .into(),
            at: chained.first().map(|d| d.t),
        });
    }

    if c.deaths as f32 >= c.lobby_deaths * 1.3 && c.deaths >= 8 {
        out.push(Finding {
            severity: Severity::High,
            category: "sobrevivência",
            title: format!(
                "{} mortes, média da partida {:.1}",
                c.deaths, c.lobby_deaths
            ),
            detail: format!(
                "Você ficou morto ~{:.0}% da partida. Cada morte entrega souls ao inimigo e \
                 tira tempo de farm.",
                c.time_dead_pct * 100.0
            ),
            at: None,
        });
    } else if (c.deaths as f32) < c.lobby_deaths * 0.75 {
        out.push(Finding {
            severity: Severity::Good,
            category: "sobrevivência",
            title: format!("Poucas mortes ({} contra média de {:.1})", c.deaths, c.lobby_deaths),
            detail: "Você se manteve vivo bem acima da média da partida.".into(),
            at: None,
        });
    }
}

fn economy_findings(me: &Player, c: &Compare, m: &Match, out: &mut Vec<Finding>) {
    let ratio = c.souls_per_min / c.lobby_souls_per_min.max(1.0);
    if ratio < 0.9 {
        out.push(Finding {
            severity: if ratio < 0.8 { Severity::High } else { Severity::Medium },
            category: "farm",
            title: format!(
                "Farm abaixo da média: {:.0} souls/min contra {:.0} (#{} de {})",
                c.souls_per_min,
                c.lobby_souls_per_min,
                c.souls_rank,
                m.players.len()
            ),
            detail: "Entre lutas, limpe camps de neutros e pegue as waves que estão chegando. \
                     Faça o mesmo depois de cada objetivo."
                .into(),
            at: None,
        });
    } else if ratio > 1.1 {
        out.push(Finding {
            severity: Severity::Good,
            category: "farm",
            title: format!(
                "Bom farm: {:.0} souls/min (#{} da partida)",
                c.souls_per_min, c.souls_rank
            ),
            detail: "Seu ritmo de souls ficou acima da média da partida.".into(),
            at: None,
        });
    }

    if let (Some(nw), Some(lh)) = (c.lane_nw_diff_10, c.lane_lh_diff_10) {
        let opp = c.lane_opponents.join(" / ");
        if nw <= -1500 {
            out.push(Finding {
                severity: if nw <= -3000 { Severity::High } else { Severity::Medium },
                category: "lane",
                title: format!("Perdeu a lane: {nw} souls contra {opp} aos 10:00"),
                detail: format!(
                    "Diferença de last hits aos 10 min: {lh:+}. Foque em last hit e deny, e \
                     recue quando estiver com a vida baixa em vez de trocar dano."
                ),
                at: Some(600.0),
            });
        } else if nw >= 600 {
            out.push(Finding {
                severity: Severity::Good,
                category: "lane",
                title: format!("Ganhou a lane: +{nw} souls contra {opp} aos 10:00"),
                detail: format!("Diferença de last hits aos 10 min: {lh:+}."),
                at: Some(600.0),
            });
        }
    }

    // Souls held while alive: long stretches without spending.
    let mut worst: Option<(f32, i64)> = None;
    let mut run_start: Option<f32> = None;
    for s in &me.samples {
        let banking = s.alive && s.stats.gold_unspent >= 3000.max(s.stats.net_worth / 8);
        match (banking, run_start) {
            (true, None) => run_start = Some(s.t),
            (false, Some(start)) => {
                let len = s.t - start;
                if len >= 90.0 && worst.is_none_or(|(w, _)| len > w) {
                    worst = Some((len, start as i64));
                }
                run_start = None;
            }
            _ => {}
        }
    }
    if let Some((len, start)) = worst {
        out.push(Finding {
            severity: Severity::Medium,
            category: "itens",
            title: format!("Ficou {:.0}s vivo com muitas souls guardadas", len),
            detail: format!(
                "A partir de {} você ficou um bom tempo com 3000+ souls sem gastar. Souls \
                 guardadas não dão poder; volte pra loja quando a wave estiver segura.",
                fmt_time(start as f32)
            ),
            at: Some(start as f32),
        });
    }
}

fn impact_findings(c: &Compare, out: &mut Vec<Finding>) {
    if c.kill_participation < 0.4 {
        out.push(Finding {
            severity: Severity::Medium,
            category: "teamfight",
            title: format!(
                "Participação em kills baixa: {:.0}%",
                c.kill_participation * 100.0
            ),
            detail: "Você esteve em poucas das kills do time. Quando o time se juntar pra \
                     um objetivo, chegue junto em vez de ficar farmando longe."
                .into(),
            at: None,
        });
    } else if c.kill_participation > 0.6 {
        out.push(Finding {
            severity: Severity::Good,
            category: "teamfight",
            title: format!("Participou de {:.0}% das kills do time", c.kill_participation * 100.0),
            detail: "Boa presença nas lutas.".into(),
            at: None,
        });
    }
    if (c.hero_damage as f32) < c.lobby_hero_damage * 0.75 {
        out.push(Finding {
            severity: Severity::Low,
            category: "dano",
            title: format!(
                "Dano em heróis baixo: {} contra média de {:.0}",
                c.hero_damage, c.lobby_hero_damage
            ),
            detail: "Seu dano nas lutas ficou abaixo da média. Revise a build e o seu \
                     posicionamento nas lutas."
                .into(),
            at: None,
        });
    }
    if (c.objective_damage as f32) < c.team_objective_damage * 0.5 {
        out.push(Finding {
            severity: Severity::Low,
            category: "objetivos",
            title: format!(
                "Pouco dano em objetivos: {} contra média do time de {:.0}",
                c.objective_damage, c.team_objective_damage
            ),
            detail: "Depois de ganhar uma luta ou empurrar a wave, bata nas torres e guardians."
                .into(),
            at: None,
        });
    }
}

fn ability_use(me: &Player) -> Vec<AbilityUse> {
    let mut uses: Vec<AbilityUse> = Vec::new();
    for c in &me.casts {
        match uses.iter_mut().find(|u| u.name == c.ability) {
            Some(u) => u.casts += 1,
            None => uses.push(AbilityUse {
                id: c.ability_id,
                name: c.ability.clone(),
                kind: c.kind,
                casts: 1,
            }),
        }
    }
    let rank = |k: AbilityKind| match k {
        AbilityKind::Ultimate => 0,
        AbilityKind::Ability => 1,
        AbilityKind::Item => 2,
    };
    uses.sort_by(|a, b| rank(a.kind).cmp(&rank(b.kind)).then(b.casts.cmp(&a.casts)));
    uses
}

fn ability_findings(me: &Player, deaths: &[Death], duration_s: f32, out: &mut Vec<Finding>) {
    let ult_deaths: Vec<&Death> = deaths.iter().filter(|d| d.ult_ready == Some(true)).collect();
    if !ult_deaths.is_empty() {
        let times: Vec<String> = ult_deaths.iter().map(|d| fmt_time(d.t)).collect();
        out.push(Finding {
            severity: if ult_deaths.len() >= 3 { Severity::High } else { Severity::Medium },
            category: "habilidades",
            title: format!("Morreu {} vez(es) com a ult pronta", ult_deaths.len()),
            detail: format!(
                "Em {} a ult estava disponível quando você morreu. Se a luta já estava \
                 perdida, use a ult antes pra trocar pelo menos uma kill ou escapar. \
                 Algumas ults têm condição de uso, como alvo com vida baixa.",
                times.join(", ")
            ),
            at: ult_deaths.first().map(|d| d.t),
        });
    }

    let frozen: Vec<&Death> = deaths
        .iter()
        .filter(|d| d.tags.contains(&"não usou habilidades"))
        .collect();
    if !frozen.is_empty() {
        let times: Vec<String> = frozen.iter().map(|d| fmt_time(d.t)).collect();
        out.push(Finding {
            severity: if frozen.len() >= 3 { Severity::High } else { Severity::Medium },
            category: "habilidades",
            title: format!(
                "{} morte(s) sem usar nenhuma habilidade nos {:.0}s anteriores",
                frozen.len(),
                REACTION_WINDOW_S
            ),
            detail: format!(
                "Em {} você tinha 2 ou mais habilidades prontas e não usou nenhuma antes de \
                 morrer. Pode ter sido stun ou silence, mas confira no replay se dava pra \
                 reagir.",
                times.join(", ")
            ),
            at: frozen.first().map(|d| d.t),
        });
    }

    let ult = &me.ult;
    if ult.longest_hold_s >= 150.0 {
        out.push(Finding {
            severity: if ult.longest_hold_s >= 240.0 { Severity::Medium } else { Severity::Low },
            category: "habilidades",
            title: format!(
                "Ult ficou {} pronta sem ser usada",
                fmt_time(ult.longest_hold_s)
            ),
            detail: format!(
                "A partir de {} você ficou vivo esse tempo todo com a ult disponível. Ult \
                 guardada demais é poder perdido; procure uma luta ou objetivo pra usar.",
                ult.longest_hold_at.map_or_else(|| "?".into(), fmt_time)
            ),
            at: ult.longest_hold_at,
        });
    }

    if let Some(learned) = ult.learned_at {
        let minutes = ((duration_s - learned) / 60.0).max(1.0);
        let per_10 = ult.casts as f32 / minutes * 10.0;
        if ult.casts >= 3 && ult.longest_hold_s < 120.0 {
            out.push(Finding {
                severity: Severity::Good,
                category: "habilidades",
                title: format!("Boa frequência de ult: {} usos ({per_10:.1} a cada 10 min)", ult.casts),
                detail: "Você não ficou segurando a ult por muito tempo.".into(),
                at: None,
            });
        }
    }
}

/// Kills by the same player at most this far apart count as one multi-kill.
const MULTI_KILL_S: f32 = 12.0;
/// A kill or assist this soon after an ultimate cast counts as converted.
const ULT_CONVERT_S: f32 = 8.0;

/// Things the player did well, so the report is not only criticism.
fn highlight_findings(m: &Match, me: &Player, c: &Compare, deaths: &[Death], out: &mut Vec<Finding>) {
    let mut good = |category, title: String, detail: String, at| {
        out.push(Finding { severity: Severity::Good, category, title, detail, at });
    };
    let my_kills: Vec<&Kill> = m
        .kills
        .iter()
        .filter(|k| k.attacker == Some(me.slot) && k.victim != me.slot)
        .collect();

    // Longest streak of kills close together.
    let mut best = (1, 0.0);
    let mut run = (1, my_kills.first().map_or(0.0, |k| k.t));
    for w in my_kills.windows(2) {
        run = if w[1].t - w[0].t <= MULTI_KILL_S { (run.0 + 1, run.1) } else { (1, w[1].t) };
        if run.0 > best.0 {
            best = run;
        }
    }
    if best.0 >= 2 {
        let name = match best.0 {
            2 => "Double kill",
            3 => "Triple kill",
            _ => "Multi-kill",
        };
        good(
            "teamfight",
            format!("{name}: {} kills seguidas", best.0),
            format!(
                "Em {} você emendou {} kills com menos de {MULTI_KILL_S:.0}s entre elas.",
                fmt_time(best.1),
                best.0
            ),
            Some(best.1),
        );
    }

    // Kills on enemies with more souls than the player had at that moment.
    let richer: Vec<(&Kill, i64)> = my_kills
        .iter()
        .filter_map(|k| {
            let mine = sample_at(me, k.t)?.stats.net_worth;
            (k.victim_net_worth >= mine + 2000).then_some((*k, k.victim_net_worth - mine))
        })
        .collect();
    if let Some((k, diff)) = richer.iter().max_by_key(|(_, d)| *d) {
        good(
            "teamfight",
            if richer.len() == 1 {
                "Matou um herói mais forte que você".into()
            } else {
                format!("Matou {} heróis mais fortes que você", richer.len())
            },
            format!(
                "A maior foi {} em {}, com {diff} souls a mais que você. Kills assim \
                 rendem bounty alto.",
                hero_of(m, k.victim),
                fmt_time(k.t)
            ),
            Some(k.t),
        );
    }

    // Ultimates followed by a kill or assist.
    let ults: Vec<f32> = me
        .casts
        .iter()
        .filter(|c| c.kind == AbilityKind::Ultimate)
        .map(|c| c.t)
        .collect();
    let converted: Vec<f32> = ults
        .iter()
        .copied()
        .filter(|&t| {
            m.kills.iter().any(|k| {
                k.victim != me.slot
                    && k.t >= t
                    && k.t - t <= ULT_CONVERT_S
                    && (k.attacker == Some(me.slot) || k.assisters.contains(&me.slot))
            })
        })
        .collect();
    if converted.len() >= 2 || (converted.len() == 1 && ults.len() <= 2) {
        let times: Vec<String> = converted.iter().map(|&t| fmt_time(t)).collect();
        good(
            "habilidades",
            format!("Ult virou kill {} de {} vez(es)", converted.len(), ults.len()),
            format!(
                "Em {} você usou a ult e participou de uma kill nos {ULT_CONVERT_S:.0}s seguintes.",
                times.join(", ")
            ),
            converted.first().copied(),
        );
    }

    let kda = (me.stats.kills + me.stats.assists) as f32 / me.stats.deaths.max(1) as f32;
    if kda >= 3.0 {
        good(
            "sobrevivência",
            format!("KDA de {kda:.1}"),
            format!(
                "{}/{}/{}: você participou de bem mais kills do que entregou.",
                me.stats.kills, me.stats.deaths, me.stats.assists
            ),
            None,
        );
    }

    let rank_of = |key: fn(&Player) -> i64| {
        1 + m.players.iter().filter(|p| key(p) > key(me)).count()
    };
    if c.hero_damage as f32 >= c.lobby_hero_damage * 1.2 {
        good(
            "dano",
            format!(
                "Dano em heróis alto: {} (#{} da partida)",
                c.hero_damage,
                rank_of(|p| p.stats.hero_damage)
            ),
            format!("A média da partida foi {:.0}.", c.lobby_hero_damage),
            None,
        );
    }
    if c.objective_damage > 0 && c.objective_damage as f32 >= c.team_objective_damage * 1.3 {
        good(
            "objetivos",
            format!("Muito dano em objetivos: {}", c.objective_damage),
            format!(
                "A média do seu time foi {:.0}. Você converteu vantagem em estrutura.",
                c.team_objective_damage
            ),
            None,
        );
    }
    let lobby_healing = avg(m.players.iter().map(|p| p.stats.hero_healing as f32));
    if me.stats.hero_healing >= 3000 && me.stats.hero_healing as f32 >= lobby_healing * 1.5 {
        good(
            "suporte",
            format!("Cura alta: {}", me.stats.hero_healing),
            format!("A média da partida foi {lobby_healing:.0}."),
            None,
        );
    }

    let last_hits = m.objectives.iter().filter(|o| o.killer == Some(me.slot)).count();
    if last_hits >= 2 {
        good(
            "objetivos",
            format!("Deu o último golpe em {last_hits} objetivos"),
            "Você estava presente na hora de derrubar as estruturas.".into(),
            None,
        );
    }

    if deaths.len() >= 3 && !deaths.iter().any(|d| d.tags.contains(&"sozinho")) {
        good(
            "posicionamento",
            "Nenhuma morte sozinho".into(),
            "Em todas as suas mortes havia pelo menos um aliado por perto.".into(),
            None,
        );
    }

    let banked = me
        .samples
        .iter()
        .any(|s| s.alive && s.stats.gold_unspent >= 3000.max(s.stats.net_worth / 8));
    if !banked && m.duration_s >= 15.0 * 60.0 {
        good(
            "itens",
            "Gastou as souls rápido".into(),
            "Você não ficou com muitas souls guardadas: o dinheiro virou item logo.".into(),
            None,
        );
    }
}

/// `["A", "B", "A"]` -> `["A ×2", "B"]`, keeping first-seen order.
fn count_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for name in names {
        match counts.iter_mut().find(|(n, _)| *n == name) {
            Some((_, c)) => *c += 1,
            None => counts.push((name, 1)),
        }
    }
    counts
        .into_iter()
        .map(|(n, c)| if c > 1 { format!("{n} ×{c}") } else { n.to_string() })
        .collect()
}
