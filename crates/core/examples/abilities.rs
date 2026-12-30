use std::collections::{BTreeMap, HashSet};
use std::path::Path;

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let parser = boon::Parser::from_file(Path::new(&path)).unwrap();
    let names = boon::CatalogNames::load(None).unwrap();
    let init = parser.parse_init().unwrap();
    let mut classes: Vec<String> = init.serializers().iter()
        .filter(|(_, s)| s.resolve_field_key("m_flCooldownEnd").is_some() && s.resolve_field_key("m_hOwnerEntity").is_some())
        .map(|(n, _)| n.to_string()).collect();
    classes.push("CCitadelPlayerPawn".into());
    classes.push("CCitadelGameRulesProxy".into());
    eprintln!("{} ability classes", classes.len());
    let filter: HashSet<&str> = classes.iter().map(String::as_str).collect();
    let mut tracker = boon::ability_ticks::AbilityTracker::default();
    let mut hero_key = None;
    let mut slots: BTreeMap<i32, BTreeMap<String, usize>> = BTreeMap::new();
    let mut printed = 0;
    let start = std::time::Instant::now();
    parser.run_to_end_filtered(&filter, |ctx| {
        if hero_key.is_none() {
            hero_key = ctx.serializers().get("CCitadelPlayerPawn").and_then(|s| s.resolve_field_key("m_CCitadelHeroComponent.m_spawnedHero.m_nHeroID"));
        }
        let now = ctx.tick() as f32 * ctx.tick_interval();
        tracker.update(ctx, hero_key, |st| {
            let n = names.ability_name(st.ability_id).to_string();
            *slots.entry(st.slot).or_default().entry(n.clone()).or_default() += 1;
            if st.hero_id == 19 && ctx.tick() > 150000 && printed < 12 && st.cooldown_start > 0.0 {
                printed += 1;
                eprintln!("tick={} now={:.2} slot={} {} cd_start={:.2} cd_end={:.2} charges={}", ctx.tick(), now, st.slot, n, st.cooldown_start, st.cooldown_end, st.remaining_charges);
            }
        });
    }).unwrap();
    eprintln!("parsed {:.1}s", start.elapsed().as_secs_f32());
    for (slot, m) in &slots {
        let mut v: Vec<_> = m.iter().collect(); v.sort_by(|a, b| b.1.cmp(a.1));
        eprintln!("slot {slot}: {} names, top: {:?}", m.len(), v.iter().take(6).map(|(n, c)| format!("{n}x{c}")).collect::<Vec<_>>());
    }
}
