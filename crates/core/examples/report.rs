use std::path::Path;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = lockcoach_core::parse_demo(Path::new(&a[1]), |_| {}).unwrap();
    let steam = lockcoach_core::locate::local_steam_id().unwrap();
    let me = m.player_by_steam(steam).expect("local player not in match");
    let r = lockcoach_core::analysis::analyze(&m, me.slot).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let catalog = lockcoach_core::assets::fetch_catalog(now).await.unwrap();
    let stats = lockcoach_core::assets::fetch_item_stats(me.hero_id, now - 30 * 86400).await.unwrap_or_default();
    let extras = lockcoach_core::prompt::Extras { catalog: Some(&catalog), item_stats: &stats };
    let user = lockcoach_core::prompt::build(&m, &r, extras);
    eprintln!("prompt chars={} (~{} tokens)", user.len(), user.len() / 4);
    println!("{user}");
}
