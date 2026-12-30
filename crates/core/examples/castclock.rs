use std::collections::{HashMap, HashSet};
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let parser = boon::Parser::from_file(Path::new(&a[1])).unwrap();
    let filter: HashSet<&str> = ["CCitadel_Ability_ShivDagger", "CCitadel_Ability_Shiv_KillingBlow", "CCitadelGameRulesProxy"].into_iter().collect();
    let mut last: HashMap<i32, f32> = HashMap::new();
    let mut n = 0;
    parser.run_to_end_filtered(&filter, |ctx| {
        let rules = ctx.entities().iter().find(|(_, e)| e.class_name.as_ref() == "CCitadelGameRulesProxy").map(|x| x.1);
        let Some(rules) = rules else { return };
        let rs = ctx.serializers().get("CCitadelGameRulesProxy").unwrap();
        let paused = rules.get_i64(rs.resolve_field_key("m_pGameRules.m_nTotalPausedTicks"));
        for (idx, e) in ctx.entities().iter() {
            if !e.class_name.contains("Shiv") { continue; }
            let s = ctx.serializers().get(&e.class_name).unwrap();
            let cast = e.get_f32(s.resolve_field_key("m_flCastCompletedTime"));
            let prev = last.insert(idx, cast);
            if prev.is_some_and(|p| p != cast) && n < 25 {
                n += 1;
                let raw = ctx.tick() as f32 * ctx.tick_interval();
                println!("tick={} raw={:.2} raw-paused={:.2} cast={:.2} diff_raw={:.2} diff_rp={:.2} {}", ctx.tick(), raw, raw - paused as f32 / 64.0, cast, cast - raw, cast - (raw - paused as f32 / 64.0), e.class_name);
            }
        }
    }).unwrap();
}
