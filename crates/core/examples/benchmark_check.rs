//! Print the rank benchmark of the local player in a replay, with live deadlock-api.com data.
//! Usage: cargo run -p coachlock-core --example benchmark_check -- <demo.dem> [steam_id64]
use std::path::Path;

use coachlock_core::benchmark;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = Path::new(a.get(1).expect("usage: benchmark_check <demo.dem> [steam_id64]"));
    let m = coachlock_core::parse_demo(path, |_| {}).unwrap();
    let steam = a
        .get(2)
        .and_then(|s| s.parse().ok())
        .or_else(coachlock_core::locate::local_steam_id)
        .expect("no steam id");
    let me = m.player_by_steam(steam).expect("player not in match");
    let match_id = m.match_id.or_else(|| path.file_stem()?.to_str()?.parse().ok());
    let st = &me.stats;
    println!(
        "{} ({}) match {match_id:?}, {:.1} min: nw {} dmg {} heal {}/{} (hero/self) obj {}",
        me.name, me.hero, m.duration_s / 60.0, st.net_worth, st.hero_damage, st.hero_healing, st.self_healing,
        st.objective_damage
    );

    let account = benchmark::account_id(steam).unwrap();
    let badge = benchmark::fetch_badge(account, match_id).await.unwrap().expect("unranked");
    println!("badge {} (at match: {})", badge.badge, badge.at_match);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let started = std::time::Instant::now();
    let reference = benchmark::fetch_reference(me.hero_id, badge.badge, now).await.unwrap().expect("no data");
    println!(
        "reference: badges {}..={}, {:?} matches, fetched in {:.1}s",
        reference.min_badge, reference.max_badge, reference.matches_sampled, started.elapsed().as_secs_f32()
    );
    let b = benchmark::compare(&m, me.slot, &badge, &reference).expect("no comparable metric");
    println!("{} | hero {} | sampled {:?}", b.badge_label, b.hero_id, b.matches_sampled);
    for x in &b.metrics {
        println!(
            "  {:<30} {:>8.1} {:<9} p25 {:>8.1}  p50 {:>8.1}  p75 {:>8.1}  -> percentile {:>5.1} ({})",
            x.label, x.value, x.unit, x.p25, x.p50, x.p75, x.percentile, x.better
        );
    }
    for p in b.curve.iter().filter(|p| (p.t as u32) % 600 == 0 || p.t <= 180.0) {
        println!(
            "  curve {:>5}s: p25 {:?} p50 {:.0} p75 {:?}",
            p.t, p.net_worth_p25.map(|v| v.round()), p.net_worth_p50, p.net_worth_p75.map(|v| v.round())
        );
    }
    println!("  {} curve points", b.curve.len());
    for s in &b.sources {
        println!("  source: {s}");
    }
    println!("{}", serde_json::to_string(&b).unwrap().len());
}
