use std::collections::HashSet;
use std::path::Path;
use boon_proto::proto::CCitadelUserMsgBossKilled;
use prost::Message;

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let parser = boon::Parser::from_file(Path::new(&path)).unwrap();
    let filter: HashSet<&str> = ["CCitadelGameRulesProxy"].into_iter().collect();
    let mut keys = None;
    let mut n = 0;
    parser.run_to_end_with_properties(&filter, &[], None, |_, _| {}).ok();
    let evs = parser.events(None).unwrap();
    let mut want: Vec<(i32, String)> = Vec::new();
    for e in &evs {
        if e.name == "match_clock" { want.push((e.tick, format!("match_clock {:?}", e.keys))); }
        if e.msg_type == 347 { if let Ok(m) = CCitadelUserMsgBossKilled::decode(e.payload.as_slice()) { if n < 6 { n += 1; want.push((e.tick, format!("boss gametime={:?}", m.gametime))); } } }
    }
    let mut i = 0;
    parser.run_to_end_filtered(&filter, |ctx| {
        if keys.is_none() { if let Some(s) = ctx.serializers().get("CCitadelGameRulesProxy") { keys = Some((s.resolve_field_key("m_pGameRules.m_flGameStartTime"), s.resolve_field_key("m_pGameRules.m_nTotalPausedTicks"), s.resolve_field_key("m_pGameRules.m_bGamePaused"))); } }
        while i < want.len() && want[i].0 <= ctx.tick() {
            let (k0, k1, k2) = keys.unwrap();
            let r = ctx.entities().iter().find(|(_, e)| e.class_name.as_ref() == "CCitadelGameRulesProxy").unwrap().1;
            let start = r.get_f32(k0); let paused = r.get_i64(k1);
            let raw = ctx.tick() as f32 * ctx.tick_interval();
            println!("tick={} raw={:.2} start={:.2} pausedTicks={} paused={} mine={:.2} | {}", want[i].0, raw, start, paused, r.get_bool(k2), (ctx.tick() as f32 - paused as f32) * ctx.tick_interval() - start, want[i].1);
            i += 1;
        }
    }).unwrap();
}
