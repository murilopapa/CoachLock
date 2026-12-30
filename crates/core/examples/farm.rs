//! Print the per-source soul fields of every controller at a few ticks.
//! Usage: cargo run -p coachlock-core --example farm -- <demo.dem>
use std::path::Path;

const FIELDS: &[&str] = &[
    "m_iCreepGold", "m_iCreepGoldKill", "m_iCreepGoldAirOrb", "m_iCreepGoldGroundOrb",
    "m_iCreepGoldDeny", "m_iCreepGoldNeutral", "m_iCreepGoldSoloBonus", "m_iNPCKills",
    "m_iFarmBaseline", "m_iLastHits", "m_iDenies", "m_iGoldNetWorth",
];

fn main() {
    let path = std::env::args().nth(1).expect("usage: farm <demo.dem>");
    for tick in [40_000, 90_000, 170_000] {
        let parser = boon::Parser::from_file(Path::new(&path)).unwrap();
        let ctx = parser.parse_to_tick(tick).unwrap();
        let ser = ctx.serializers().get("CCitadelPlayerController").unwrap();
        let keys: Vec<_> = FIELDS.iter().map(|f| ser.resolve_field_key(&format!("m_PlayerDataGlobal.{f}"))).collect();
        let hero = ser.resolve_field_key("m_PlayerDataGlobal.m_nHeroID");
        println!("tick {tick}: {}", FIELDS.iter().map(|f| f.trim_start_matches("m_i")).collect::<Vec<_>>().join(" "));
        for (_, e) in ctx.entities().iter() {
            if e.class_name.as_ref() != "CCitadelPlayerController" { continue; }
            let vals: Vec<String> = keys.iter().map(|&k| e.get_i64(k).to_string()).collect();
            println!("  hero {:>3}: {}", e.get_i64(hero), vals.join(" "));
        }
    }
}
