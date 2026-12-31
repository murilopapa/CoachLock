//! Compact text summary of a match, sent to the LLM for coaching.

use std::fmt::Write;

use crate::analysis::{Report, Severity, fmt_time, side_of};
use crate::assets::{Catalog, ItemStat};
use crate::benchmark::Benchmark;
use crate::farm::FarmReport;
use crate::model::*;

pub const SYSTEM: &str = "\
Você é um coach experiente de Deadlock (o MOBA/hero shooter 6v6 da Valve). \
Você recebe dados extraídos do arquivo de replay de UMA partida e analisa o desempenho de UM jogador. \
Responda em português do Brasil, direto, num tom de coach amigo.

Regras:
- Baseie cada crítica nos dados fornecidos e cite o minuto (mm:ss) sempre que possível.
- Não invente o que não está nos dados (visão, mira, posição exata no mapa). Se algo for suposição, diga que é suposição.
- Você TEM dados de habilidades: casts com horário, ult pronta ou não e habilidades disponíveis em cada morte. \"Pronta\" quer dizer fora de cooldown; o jogador pode ter estado stunado ou silenciado, e algumas ults têm condição de uso (ex.: alvo com vida baixa). Leve isso em conta e use o seu conhecimento do kit do herói (quais habilidades são de fuga, de defesa, de dano).
- Compare com a média da partida e com o oponente de lane quando fizer sentido.
- Priorize: o que mais custou a partida vem primeiro.
- Seja justo: reconheça o que o jogador fez bem com o mesmo cuidado que aponta os erros. Elogio também precisa de minuto e número.

Formato: responda SÓ com um objeto JSON válido, sem texto antes ou depois e sem bloco de código. Os textos podem usar **negrito**. Tempos no formato \"mm:ss\" (tempo de jogo, como nos dados). Use null em \"t\" quando o ponto não for sobre um momento.
{
  \"summary\": \"2-3 frases sobre a partida do jogador, com o ponto mais forte e o mais fraco.\",
  \"good\": [{\"title\": \"frase curta\", \"t\": \"mm:ss\" ou null, \"detail\": \"o que fez e por que ajudou o time, com número\"}],
  \"mistakes\": [{\"title\": \"frase curta\", \"t\": \"mm:ss\", \"what\": \"o que aconteceu\", \"why\": \"por que é ruim\", \"instead\": \"o que fazer no lugar\"}],
  \"build_swaps\": [{\"from\": \"item comprado\", \"to\": \"item no lugar\", \"t\": \"mm:ss da compra\", \"why\": \"motivo\"}],
  \"build_next\": [{\"phase\": \"early\", \"items\": [\"item\", \"item\"], \"why\": \"motivo\"}],
  \"focus\": \"uma única coisa concreta pra treinar na próxima partida\"
}

Conteúdo:
- good: 2 a 4 pontos concretos (kills importantes, ult bem usada, lane, farm, objetivos, build). Use os alertas BOM e procure outros nos dados.
- mistakes: 3 a 5 itens, o que mais custou a partida primeiro. Sempre que o erro for um momento (uma morte, uma luta, uma ult guardada), \"t\" é o minuto exato dele, porque o app abre o replay desse momento no minimapa. Um erro que se repete: use a ocorrência mais clara e cite as outras no texto.
- build_swaps: 2 a 4 trocas. Justifique com os heróis e itens inimigos, o kit do herói, o que aconteceu na partida (mortes, dano sofrido) e o winrate. Se a build estava boa, diga isso no summary e sugira só ajustes. Use os nomes exatos dos itens da lista da loja.
- build_next: três fases (early até ~10 min, mid, late) contra uma composição parecida com essa, itens em ordem, só itens da lista da loja.

Sobre winrate: itens caros e de late têm winrate inflado porque são comprados em jogos longos ou já ganhos. Compare itens de tier e horário de compra parecidos, e use o winrate como apoio, não como regra.";

/// Optional data from deadlock-api.com that enriches the analysis.
#[derive(Default, Clone, Copy)]
pub struct Extras<'a> {
    pub catalog: Option<&'a Catalog>,
    pub item_stats: &'a [ItemStat],
    pub farm: Option<&'a FarmReport>,
    pub benchmark: Option<&'a Benchmark>,
}

pub fn build(m: &Match, r: &Report, extras: Extras) -> String {
    let Some(me) = m.player(r.slot) else {
        return String::new();
    };
    let mut s = String::new();
    let result = match r.won {
        Some(true) => "VITÓRIA",
        Some(false) => "DERROTA",
        None => "resultado desconhecido",
    };
    let _ = writeln!(
        s,
        "# Partida\nDuração: {} | Resultado do jogador: {}",
        fmt_time(m.duration_s),
        result
    );
    let _ = writeln!(
        s,
        "\n# Jogador analisado\n{} jogando de {} (time {}), lane {}. Oponente(s) de lane: {}.",
        me.name,
        me.hero,
        team_label(me.team),
        me.lane,
        if r.compare.lane_opponents.is_empty() {
            "?".into()
        } else {
            r.compare.lane_opponents.join(", ")
        }
    );

    let _ = writeln!(s, "\n# Placar final (herói | time | K/D/A | souls | last hits | dano em heróis | dano em objetivos | cura)");
    let mut players: Vec<&Player> = m.players.iter().collect();
    players.sort_by_key(|p| (p.team, p.lane));
    for p in players {
        let marker = if p.slot == me.slot { " <== JOGADOR" } else { "" };
        let _ = writeln!(
            s,
            "{} | {} | lane {} | {}/{}/{} | {} | {} | {} | {} | {}{}",
            p.hero,
            team_label(p.team),
            p.lane,
            p.stats.kills,
            p.stats.deaths,
            p.stats.assists,
            p.stats.net_worth,
            p.stats.last_hits,
            p.stats.hero_damage,
            p.stats.objective_damage,
            p.stats.hero_healing,
            marker
        );
    }

    let c = &r.compare;
    let _ = writeln!(
        s,
        "\n# Comparação\nSouls/min: {:.0} (média da partida {:.0}, #{} de {})\n\
         Participação em kills: {:.0}%\nMortes: {} (média {:.1}), tempo morto ~{:.0}%\n\
         Dano em heróis: {} (média {:.0})\nDano em objetivos: {} (média do time {:.0})",
        c.souls_per_min,
        c.lobby_souls_per_min,
        c.souls_rank,
        m.players.len(),
        c.kill_participation * 100.0,
        c.deaths,
        c.lobby_deaths,
        c.time_dead_pct * 100.0,
        c.hero_damage,
        c.lobby_hero_damage,
        c.objective_damage,
        c.team_objective_damage,
    );
    if let (Some(nw), Some(lh)) = (c.lane_nw_diff_10, c.lane_lh_diff_10) {
        let _ = writeln!(s, "Aos 10:00 contra a lane: souls {nw:+}, last hits {lh:+}");
    }

    let _ = writeln!(s, "\n# Evolução do jogador (a cada 2 min: tempo | souls | souls guardadas | last hits | K/D/A | nível | diferença de souls vs lane)");
    for sample in me.samples.iter().filter(|x| (x.t as u32) % 120 < SAMPLE_EVERY_S as u32) {
        let diff = r
            .lane_nw_diff
            .iter()
            .find(|(t, _)| (*t - sample.t).abs() < 1.0)
            .map_or_else(|| "?".into(), |(_, d)| format!("{d:+}"));
        let st = &sample.stats;
        let _ = writeln!(
            s,
            "{} | {} | {} | {} | {}/{}/{} | {} | {}{}",
            fmt_time(sample.t),
            st.net_worth,
            st.gold_unspent,
            st.last_hits,
            st.kills,
            st.deaths,
            st.assists,
            st.level,
            diff,
            if sample.alive { "" } else { " (morto)" }
        );
    }

    let _ = writeln!(s, "\n# Mortes do jogador (tempo | matador | assistências | aliados perto | inimigos perto | aliado mais próximo | aliados vivos | aliados que caíram perto antes | vivo desde o respawn | tempo de vida cheia até morrer | local | tags | habilidades prontas ao morrer | usou nos 10s antes)
Uma morte com \"aliados caíram antes\" ou \"time já tinha caído\" não é andar sozinho: o jogador ficou por último numa luta perdida. Uma morte rápida (burst) não dá tempo de reagir com habilidades.");
    for d in &r.deaths {
        let _ = writeln!(
            s,
            "{} | {} | {} | {} | {} | {} | {}/5 | {} | {:.0}s | {} | {} | {} | {} | {}",
            fmt_time(d.t),
            d.killer.as_deref().unwrap_or("não-herói (tropa/torre)"),
            if d.assisters.is_empty() { "-".into() } else { d.assisters.join(", ") },
            d.allies_near,
            d.enemies_near,
            d.nearest_ally
                .map_or_else(|| "nenhum vivo".into(), |x| format!("{:.0}m", x * 0.0254)),
            d.allies_alive,
            if d.ally_deaths_before.is_empty() { "-".into() } else { d.ally_deaths_before.join(", ") },
            d.alive_for,
            d.time_to_die.map_or_else(|| "mais de 30s ou sem dado".into(), |s| format!("{s:.1}s")),
            d.side.label(),
            d.tags.join(", "),
            if d.ready.is_empty() {
                "nenhuma".into()
            } else {
                d.ready.iter().map(ready_label).collect::<Vec<_>>().join(", ")
            },
            if d.used_before.is_empty() { "nada".into() } else { d.used_before.join(", ") },
        );
    }

    let _ = writeln!(s, "\n# Kills do jogador (tempo | vítima | local)");
    for k in m.kills.iter().filter(|k| k.attacker == Some(me.slot)) {
        let victim = m.player(k.victim).map_or("?", |p| p.hero.as_str());
        let _ = writeln!(
            s,
            "{} | {} | {}",
            fmt_time(k.t),
            victim,
            side_of(m, me.team, k.pos).label()
        );
    }

    let _ = writeln!(s, "\n# Compras do jogador (tempo | item)");
    for b in &me.purchases {
        let _ = writeln!(
            s,
            "{} | {}{}",
            fmt_time(b.t),
            b.item,
            if b.sold { " (VENDIDO)" } else { "" }
        );
    }

    let _ = writeln!(s, "\n# Objetivos destruídos (tempo | time que perdeu)");
    for o in &m.objectives {
        let owner = if o.team == TEAM_AMBER || o.team == TEAM_SAPPHIRE { team_label(o.team) } else { "neutro (Mid Boss)" };
        let _ = writeln!(s, "{} | {}", fmt_time(o.t), owner);
    }

    build_sections(&mut s, m, me, extras);
    if let Some(f) = extras.farm {
        farm_section(&mut s, f);
    }
    if let Some(b) = extras.benchmark {
        benchmark_section(&mut s, b, &me.hero);
    }

    let _ = writeln!(s, "\n# Alertas automáticos (heurísticas já calculadas)");
    let farm_findings = extras.farm.map_or(&[][..], |f| f.findings.as_slice());
    for f in r.findings.iter().chain(farm_findings) {
        let sev = match f.severity {
            Severity::High => "ALTO",
            Severity::Medium => "MÉDIO",
            Severity::Low => "BAIXO",
            Severity::Good => "BOM",
        };
        let _ = writeln!(s, "[{sev}] {}: {}", f.title, f.detail);
    }

    let _ = writeln!(
        s,
        "\nAnalise o desempenho de {} ({}). Responda só com o JSON no formato pedido.",
        me.name, me.hero
    );
    s
}

fn farm_section(s: &mut String, f: &FarmReport) {
    let e = &f.end;
    let _ = writeln!(s, "
# Farm do jogador (deadlock-api.com)");
    let _ = writeln!(
        s,
        "Troopers da lane: {} de {} possíveis ({:.0}%; média da partida {:.0}%)",
        e.creep_kills,
        e.possible_creeps,
        f.creep_pct * 100.0,
        f.lobby_creep_pct * 100.0
    );
    let _ = writeln!(
        s,
        "Almas da wave: {} no abate + {} confirmando orbs ({:.0} em orbs a cada 100 de abate; média {:.0})",
        e.gold_lane_creep,
        e.gold_lane_creep_orbs,
        f.orb_ratio * 100.0,
        f.lobby_orb_ratio * 100.0
    );
    let _ = writeln!(s, "Denies: {} dele, {} dos oponentes de lane", e.denies, f.lane_opp_denies);
    let _ = writeln!(
        s,
        "Jungle: {} neutros, {} almas (#{} de {}; média {:.0})",
        e.neutral_kills, e.gold_neutral_creep, f.neutral_rank, f.players, f.lobby_neutral_souls
    );
    for p in &f.jungle {
        let _ = writeln!(s, "  {}: {} neutros, {} almas", p.label, p.kills, p.souls);
    }
    if let Some(t) = &f.at_10 {
        let _ = writeln!(
            s,
            "Aos 10:00: {} de {} troopers, {} neutros, {} denies",
            t.creep_kills, t.possible_creeps, t.neutral_kills, t.denies
        );
    }
}

fn benchmark_section(s: &mut String, b: &Benchmark, hero: &str) {
    let _ = writeln!(s, "\n# Comparação com o rank (deadlock-api.com)");
    let sample = b.matches_sampled.map_or_else(String::new, |n| format!(", ~{n} partidas"));
    let _ = writeln!(
        s,
        "Referência: partidas públicas de {hero} no tier de {} nos últimos {} dias{sample}. \
         Percentil: em quantas dessas partidas o jogador foi melhor (0-100, maior é melhor; \
         em mortes já está invertido). Totais como abates e mortes crescem com a duração da partida.",
        b.badge_label,
        crate::benchmark::WINDOW_DAYS
    );
    let _ = writeln!(s, "(métrica | valor | mediana | p25-p75 | percentil)");
    for x in &b.metrics {
        let unit = if x.unit.is_empty() { String::new() } else { format!(" {}", x.unit) };
        let _ = writeln!(
            s,
            "{} | {:.0}{unit} | {:.0} | {:.0}-{:.0} | {:.0}",
            x.label, x.value, x.p50, x.p25, x.p75, x.percentile
        );
    }
}

fn kind_label(kind: AbilityKind) -> &'static str {
    match kind {
        AbilityKind::Ability => "habilidade",
        AbilityKind::Ultimate => "ult",
        AbilityKind::Item => "item ativo",
    }
}

fn ready_label(r: &ReadyAbility) -> String {
    match r.kind {
        AbilityKind::Ability => r.name.clone(),
        kind => format!("{} ({})", r.name, kind_label(kind)),
    }
}

fn item_line(catalog: Option<&Catalog>, id: u32, fallback: &str) -> String {
    let Some(item) = catalog.and_then(|c| c.items.get(&id)) else {
        return fallback.to_string();
    };
    let mut meta = Vec::new();
    if let Some(slot) = &item.slot {
        meta.push(slot.clone());
    }
    if let Some(tier) = item.tier {
        meta.push(format!("T{tier}"));
    }
    if let Some(cost) = item.cost {
        meta.push(cost.to_string());
    }
    if item.active {
        meta.push("ativo".into());
    }
    format!("{} ({}): {}", item.name, meta.join(", "), item.summary)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn build_sections(s: &mut String, m: &Match, me: &Player, extras: Extras) {
    let catalog = extras.catalog;
    let hero_info = |p: &Player| -> String {
        catalog
            .and_then(|c| c.heroes.get(&p.hero_id))
            .map(|h| {
                let mut info = h.hero_type.clone().unwrap_or_default();
                if !h.tags.is_empty() {
                    info = format!("{info} [{}]", h.tags.join(", "));
                }
                info
            })
            .unwrap_or_default()
    };

    let _ = writeln!(s, "\n# Builds finais (herói | time | lane | estilo | itens no fim da partida)");
    let mut players: Vec<&Player> = m.players.iter().collect();
    players.sort_by_key(|p| (p.team != me.team, p.lane));
    for p in players {
        let items: Vec<&str> = p.items.iter().map(|i| i.name.as_str()).collect();
        let _ = writeln!(
            s,
            "{} | {} | lane {} | {} | {}{}",
            p.hero,
            if p.team == me.team { "aliado" } else { "INIMIGO" },
            p.lane,
            hero_info(p),
            items.join(", "),
            if p.slot == me.slot { "  <== JOGADOR" } else { "" }
        );
    }

    let _ = writeln!(s, "\n# Itens que o jogador comprou (efeitos)");
    let mut seen = Vec::new();
    for b in &me.purchases {
        if b.sold || seen.contains(&b.item_id) {
            continue;
        }
        seen.push(b.item_id);
        let _ = writeln!(s, "{} — comprado em {}", item_line(catalog, b.item_id, &b.item), fmt_time(b.t));
    }

    if !extras.item_stats.is_empty() {
        let _ = writeln!(
            s,
            "\n# Winrate dos itens com {} (partidas públicas dos últimos 30 dias: item | slot | tier | winrate | partidas | compra média)",
            me.hero
        );
        let mut stats: Vec<&ItemStat> = extras
            .item_stats
            .iter()
            .filter(|st| {
                catalog
                    .and_then(|c| c.items.get(&st.item_id))
                    .is_some_and(|i| i.kind == "upgrade")
            })
            .collect();
        stats.sort_by(|a, b| b.matches.cmp(&a.matches));
        let bought: Vec<u32> = me.purchases.iter().map(|b| b.item_id).collect();
        for (i, st) in stats.iter().enumerate() {
            let mine = bought.contains(&st.item_id);
            if i >= 40 && !mine {
                continue;
            }
            let Some(item) = catalog.and_then(|c| c.items.get(&st.item_id)) else {
                continue;
            };
            let _ = writeln!(
                s,
                "{} | {} | T{} | {:.1}% | {} | {}{}",
                item.name,
                item.slot.as_deref().unwrap_or("?"),
                item.tier.unwrap_or(0),
                st.win_rate() * 100.0,
                st.matches,
                fmt_time(st.avg_buy_time_s),
                if mine { " | COMPROU" } else { "" }
            );
        }
    }

    if let Some(c) = catalog {
        let _ = writeln!(s, "\n# Loja (itens disponíveis: nome (slot, tier, custo, ativo): efeito)");
        let mut shop: Vec<_> = c
            .items
            .values()
            .filter(|i| i.kind == "upgrade" && i.shopable)
            .collect();
        shop.sort_by_key(|i| (i.slot.clone(), i.tier, i.cost));
        for item in shop {
            let _ = writeln!(s, "{}", truncate(&item_line(Some(c), item.id, &item.name), 160));
        }
    }
}
