//! Print the game rules pause fields whenever they change.
//! Usage: cargo run -p coachlock-core --example pause -- <demo.dem>
use std::collections::HashSet;
use std::path::Path;

fn main() {
    let path = std::env::args().nth(1).expect("usage: pause <demo.dem>");
    let parser = boon::Parser::from_file(Path::new(&path)).unwrap();
    let classes: HashSet<&str> = ["CCitadelGameRulesProxy"].into_iter().collect();
    let mut last = String::new();
    parser
        .run_to_end_with_properties(&classes, &[], None, |ctx, _| {
            let Some(ser) = ctx.serializers().get("CCitadelGameRulesProxy") else { return };
            let k = |f: &str| ser.resolve_field_key(&format!("m_pGameRules.{f}"));
            let Some((_, e)) = ctx.entities().iter().find(|(_, e)| e.class_name.as_ref() == "CCitadelGameRulesProxy") else { return };
            let row = format!(
                "paused={} total_paused_ticks={} pause_start_tick={} start={}",
                e.get_bool(k("m_bGamePaused")),
                e.get_i64(k("m_nTotalPausedTicks")),
                e.get_i64(k("m_nPauseStartTick")),
                e.get_f32(k("m_flGameStartTime")),
            );
            if row != last {
                println!("tick {:>6} {row}", ctx.tick());
                last = row;
            }
        })
        .unwrap();
}
