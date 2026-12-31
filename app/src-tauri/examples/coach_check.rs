//! Full coaching run for the local player of a replay, with a saved key.
//! Usage: cargo run --example coach_check -- <demo.dem> <provider> <model>

use std::path::Path;

use coachlock_core::{analysis, assets, llm, locate, prompt, review};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let provider: llm::Provider = serde_json::from_value(serde_json::json!(a[2])).unwrap();
    let key = keyring::Entry::new("coachlock", provider.key_name()).unwrap().get_password().unwrap();
    let m = coachlock_core::parse_demo(Path::new(&a[1]), |_| {}).unwrap();
    let me = m.player_by_steam(locate::local_steam_id().unwrap()).unwrap();
    let r = analysis::analyze(&m, me.slot).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let catalog = assets::fetch_catalog(now).await.ok();
    let stats = assets::fetch_item_stats(me.hero_id, now - 30 * 86400).await.unwrap_or_default();
    let user = prompt::build(&m, &r, prompt::Extras { catalog: catalog.as_ref(), item_stats: &stats, farm: None, benchmark: None });
    let started = std::time::Instant::now();
    let text = llm::complete_json(provider, &key, &a[3], prompt::SYSTEM, &user).await.unwrap();
    eprintln!("{} in {:.1}s, prompt ~{} tokens", a[3], started.elapsed().as_secs_f32(), user.len() / 4);
    match review::parse(&text) {
        Some(r) => eprintln!("typed review: {} good, {} mistakes, {} swaps, {} phases", r.good.len(), r.mistakes.len(), r.build_swaps.len(), r.build_next.len()),
        None => eprintln!("answer is not a typed review"),
    }
    println!("{text}");
}
