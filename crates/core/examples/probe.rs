use std::collections::BTreeMap;
use std::path::Path;

fn main() {
    let path = std::env::args().nth(1).expect("usage: probe <demo.dem>");
    let parser = boon::Parser::from_file(Path::new(&path)).unwrap();
    let info = parser.file_info().unwrap();
    println!("time={:?} ticks={:?}", info.playback_time, info.playback_ticks);
    if let Some(gi) = &info.game_info { if let Some(d) = &gi.dota {
        println!("match={:?} winner={:?}", d.match_id, d.game_winner);
        for p in &d.player_info { println!("  {:?} team={:?} hero={:?} steam={:?}", p.player_name, p.game_team, p.hero_name, p.steamid); }
    }}
    let events = parser.events(None).unwrap();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut sample: BTreeMap<String, String> = BTreeMap::new();
    for e in &events {
        *counts.entry(e.name.clone()).or_default() += 1;
        sample.entry(e.name.clone()).or_insert_with(|| {
            let kv: Vec<String> = e.keys.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let dec = boon::decode_event_payload(e.msg_type, &e.payload).unwrap_or_default();
            format!("{} | {}", kv.join(", "), dec.replace('\n', " ").chars().take(400).collect::<String>())
        });
    }
    for (k, v) in &counts { println!("{v:>7} {k}\n          {}", sample[k]); }
}
