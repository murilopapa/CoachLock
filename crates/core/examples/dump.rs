use std::path::Path;
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).expect("usage: dump <demo.dem> [out.json]");
    let start = Instant::now();
    let m = coachlock_core::parse_demo(Path::new(&path), |_| {}).unwrap();
    eprintln!("parsed in {:.1}s", start.elapsed().as_secs_f32());
    eprintln!("match={:?} build={:?} dur={:.0}s winner={:?} kills={} objectives={}",
        m.match_id, m.build, m.duration_s, m.winner_team, m.kills.len(), m.objectives.len());
    for p in &m.players {
        eprintln!("  slot={:>2} team={} lane={} {:<20} {:<14} K/D/A {}/{}/{} nw={} lh={} samples={} buys={} track={}",
            p.slot, p.team, p.lane, p.name, p.hero, p.stats.kills, p.stats.deaths, p.stats.assists,
            p.stats.net_worth, p.stats.last_hits, p.samples.len(), p.purchases.len(), p.track.len());
    }
    if let Some(p) = m.players.first() {
        for b in p.purchases.iter().take(12) { eprintln!("    {:>6.0}s {} sold={}", b.t, b.item, b.sold); }
    }
    for k in m.kills.iter().take(8) { eprintln!("  kill {:?}", k); }
    if let Some(me) = coachlock_core::locate::local_steam_id().and_then(|id| m.player_by_steam(id)) {
        let mut counts = std::collections::BTreeMap::new();
        for c in &me.casts { *counts.entry((format!("{:?}", c.kind), c.ability.clone())).or_insert(0) += 1; }
        eprintln!("  {} casts {:?}", me.casts.len(), counts);
        eprintln!("  ult {:?}", me.ult);
        for k in m.kills.iter().filter(|k| k.victim == me.slot) { eprintln!("  death {:.0}s ult_ready={:?} ready={:?}", k.t, k.victim_ult_ready, k.victim_ready.iter().map(|r| r.name.as_str()).collect::<Vec<_>>()); }
    }
    eprintln!("local steam = {:?}", coachlock_core::locate::local_steam_id());
    if let Some(out) = std::env::args().nth(2) {
        std::fs::write(&out, serde_json::to_string(&m).unwrap()).unwrap();
        eprintln!("json {} bytes", std::fs::metadata(&out).unwrap().len());
    }
}
