//! Context of every death of the local player, to check the death heuristics.
//! Usage: cargo run --release -p coachlock-core --example audit -- <demo.dem>
use std::path::Path;

use coachlock_core::analysis;

fn main() {
    let path = std::env::args().nth(1).expect("usage: audit <demo.dem>");
    let m = coachlock_core::parse_demo(Path::new(&path), |_| {}).unwrap();
    let steam = coachlock_core::locate::local_steam_id().unwrap();
    let me = m.player_by_steam(steam).unwrap();
    let r = analysis::analyze(&m, me.slot).unwrap();
    println!("{} ({}) {} deaths", me.hero, me.name, r.deaths.len());
    for d in &r.deaths {
        println!(
            "{:>6} killer={:<10} near a/e={}/{} allies_alive={} alive_for={:>4.0}s die_in={:>5} ally_deaths=[{}]\n        tags={:?} ready={:?} used={:?}",
            analysis::fmt_time(d.t),
            d.killer.clone().unwrap_or_default(),
            d.allies_near,
            d.enemies_near,
            d.allies_alive,
            d.alive_for,
            d.time_to_die.map_or("-".into(), |s| format!("{s:.1}s")),
            d.ally_deaths_before.join(", "),
            d.tags,
            d.ready.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            d.used_before,
        );
    }
    for f in &r.findings {
        println!("  [{:?}] {}", f.severity, f.title);
    }
}
