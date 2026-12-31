//! Exercise the cross-match tracking against the live deadlock-api.com.
//!
//! Usage: cargo run -p coachlock-core --example history_check -- [steam64]
//!          [--compare <parsed-match.json|replay.dem>]...
//!          [--download <match_id> [--full <dir>]]
//!
//! Prints the history, the per-match checks and the trends. `--compare` runs
//! the replay analysis on a parsed match and prints its death tags next to the
//! metadata checks. `--download` HEADs the demo and reads its first 4 MB;
//! with `--full`, downloads it into `<dir>` (and deletes it afterwards).
use std::path::{Path, PathBuf};
use std::time::Instant;

use coachlock_core::download::{self, Availability};
use coachlock_core::farm::STEAM64_BASE;
use coachlock_core::history::{self, MatchChecks, MatchMeta};
use coachlock_core::{Match, analysis};

const MATCHES: usize = 30;
const PARTIAL_BYTES: u64 = 4 << 20;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let steam: u64 = args
        .first()
        .and_then(|a| a.parse().ok())
        .unwrap_or(76_561_198_044_570_106);
    let account = steam - STEAM64_BASE;
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let compares: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--compare")
        .filter_map(|(i, _)| args.get(i + 1))
        .collect();

    let started = Instant::now();
    let list = history::fetch_history(account).await.expect("history");
    println!("account {account}: {} matches ({:.1}s)", list.len(), started.elapsed().as_secs_f32());
    let newest: Vec<_> = list.iter().take(MATCHES).collect();

    // Metadata, three at a time.
    let started = Instant::now();
    let mut metas: Vec<Option<MatchMeta>> = Vec::new();
    for chunk in newest.chunks(3) {
        let get = |i: usize| async move {
            match chunk.get(i) {
                Some(e) => history::fetch_meta(e.match_id).await.unwrap_or_else(|err| {
                    println!("  meta {} failed: {err}", e.match_id);
                    None
                }),
                None => None,
            }
        };
        let (a, b, c) = tokio::join!(get(0), get(1), get(2));
        metas.extend([a, b, c].into_iter().take(chunk.len()));
    }
    let sizes: Vec<usize> = metas.iter().flatten().map(|m| serde_json::to_vec(m).unwrap().len()).collect();
    println!(
        "metadata: {} of {} ({:.1}s), trimmed {:.0} KB avg, {} without paths",
        sizes.len(),
        newest.len(),
        started.elapsed().as_secs_f32(),
        sizes.iter().sum::<usize>() as f32 / sizes.len().max(1) as f32 / 1024.0,
        metas.iter().flatten().filter(|m| !m.has_paths).count()
    );

    println!("\n{:<10} {:<10} {:>4} {} {:>8} {:>5} {:>5} {:>6} {:>5} {:>5} {:>6}  problems", "match", "date", "hero", "W", "K/D/A", "alone", "lost", "spm", "creep", "orbs", "neutr");
    let checks: Vec<Option<MatchChecks>> = metas
        .iter()
        .map(|m| m.as_ref().and_then(|m| history::checks(m, account)))
        .collect();
    for (e, c) in newest.iter().zip(&checks) {
        let kda = format!("{}/{}/{}", e.player_kills, e.player_deaths, e.player_assists);
        let day = e.start_time / 86_400;
        let head = format!("{:<10} {:<10} {:>4} {} {kda:>8}", e.match_id, day_str(day), e.hero_id, if e.won() { 'W' } else { 'L' });
        match c {
            Some(c) => println!(
                "{head} {:>5} {:>5} {:>6.0} {:>4.0}% {:>5.2} {:>6}  {}",
                c.deaths_alone,
                c.deaths_lost_fight,
                c.souls_per_min,
                c.creep_pct * 100.0,
                c.orb_ratio,
                c.neutral_souls,
                c.problems.join(",")
            ),
            None => println!("{head}  (sem metadata)"),
        }
    }

    let with_checks: Vec<(u64, &MatchChecks)> = newest
        .iter()
        .zip(&checks)
        .rev()
        .filter_map(|(e, c)| Some((e.match_id, c.as_ref()?)))
        .collect();
    println!("\ntrends (oldest -> newest):");
    for t in history::trends(&with_checks) {
        let values: Vec<String> = t.values.iter().map(|v| format!("{v:.2}")).collect();
        println!("  {} [{}, {:?}] {}  {}", t.label, t.unit, t.better, values.join(" "), t.note.unwrap_or_default());
    }
    println!("\ntrends JSON (first): {}", serde_json::to_string(&history::trends(&with_checks)[0]).unwrap());

    // Replay availability for the newest matches.
    let started = Instant::now();
    let mut available = Vec::new();
    let mut counts = [0; 3];
    for e in &newest {
        let status = match download::fetch_salts(e.match_id).await {
            Ok(Some(s)) => match &s.demo_url {
                Some(url) => download::availability(url).await,
                None => Availability::Unknown,
            },
            _ => Availability::Unknown,
        };
        counts[status as usize] += 1;
        if status == Availability::Available {
            available.push(e.match_id);
        }
    }
    println!(
        "\nreplays: {} available, {} expired, {} unknown ({:.1}s); available: {:?}",
        counts[0],
        counts[1],
        counts[2],
        started.elapsed().as_secs_f32(),
        available
    );

    for path in compares {
        compare(Path::new(path), &list, account, steam).await;
    }

    if let Some(id) = flag("--download").and_then(|s| s.parse::<u64>().ok()) {
        download_check(id, flag("--full").map(PathBuf::from)).await;
    }
}

fn day_str(days: u64) -> String {
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y}-{m:02}-{d:02}")
}

/// Replay analysis vs metadata checks for the same match.
async fn compare(path: &Path, list: &[history::HistoryEntry], account: u64, steam: u64) {
    let m: Match = if path.extension().is_some_and(|e| e == "dem") {
        coachlock_core::parse_demo(path, |_| {}).expect("parse")
    } else {
        serde_json::from_slice(&std::fs::read(path).expect("read")).expect("match json")
    };
    // Cached matches may lack the id; replay and cache files start with it.
    let stem = path.file_stem().unwrap().to_string_lossy();
    let id = m.match_id.or_else(|| stem.split('-').next()?.parse().ok()).unwrap_or(0);
    let me = m.player_by_steam(steam).expect("player in replay");
    let report = analysis::analyze(&m, me.slot).expect("analysis");
    let tag = |t: &str| report.deaths.iter().filter(|d| d.tags.contains(&t)).count();
    let won = list.iter().find(|e| e.match_id == id).map(|e| e.won());
    println!(
        "\ncompare {id} ({}): replay won={:?} history won={won:?}; replay deaths={} sozinho={} luta_perdida={} ult_pronta={}",
        me.hero,
        report.won,
        report.deaths.len(),
        tag("sozinho"),
        tag("aliados caíram antes") + tag("time já tinha caído"),
        tag("ult pronta"),
    );
    for d in &report.deaths {
        println!("  replay {}: {:?} allies_alive={} near={}", analysis::fmt_time(d.t), d.tags, d.allies_alive, d.allies_near);
    }
    let Ok(Some(meta)) = history::fetch_meta(id).await else {
        println!("  no metadata");
        return;
    };
    let c = history::checks(&meta, account).expect("player in metadata");
    let mine = meta.players.iter().find(|p| p.account_id == account).unwrap();
    println!(
        "  metadata deaths={} alone={} lost_fight={} spm={:.0} creep={:.0}% orbs={:.2} neutral={}",
        mine.deaths.len(),
        c.deaths_alone,
        c.deaths_lost_fight,
        c.souls_per_min,
        c.creep_pct * 100.0,
        c.orb_ratio,
        c.neutral_souls
    );
    for (t, kind) in history::death_kinds(&meta, account).unwrap() {
        println!("  metadata {}: {kind:?}", analysis::fmt_time(t));
    }
    println!(
        "  replay spm={:.0} (lobby {:.0})",
        report.compare.souls_per_min, report.compare.lobby_souls_per_min
    );
}

async fn download_check(match_id: u64, full: Option<PathBuf>) {
    let salts = download::fetch_salts(match_id).await.expect("salts").expect("known match");
    let url = salts.demo_url.expect("demo url");
    println!("\ndownload {match_id}: {url} -> {:?}", download::availability(&url).await);
    let tmp = std::env::temp_dir().join(format!("{match_id}.dem"));
    let mut last = -1.0;
    let started = Instant::now();
    let done = download::download_demo(&url, &tmp, Some(PARTIAL_BYTES), |p| {
        if p - last >= 0.005 {
            last = p;
            print!("{:.1}% ", p * 100.0);
        }
    })
    .await
    .expect("partial download");
    println!(
        "\n  partial: {} compressed -> {} decompressed bytes in {:.1}s, file left behind: {}",
        done.compressed,
        done.size,
        started.elapsed().as_secs_f32(),
        tmp.exists() || tmp.with_extension("dem.part").exists()
    );

    let Some(dir) = full else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join(format!("{match_id}.dem"));
    let started = Instant::now();
    let mut next = 0.0;
    let done = download::download_demo(&url, &dest, None, |p| {
        if p >= next {
            next += 0.1;
            print!("{:.0}% ", p * 100.0);
        }
    })
    .await
    .expect("full download");
    let size = std::fs::metadata(&dest).unwrap().len();
    println!(
        "\n  full: {} compressed -> {} decoded, {size} on disk, in {:.1}s",
        done.compressed,
        done.size,
        started.elapsed().as_secs_f32()
    );
    let m = coachlock_core::parse_demo(&dest, |_| {}).expect("downloaded demo parses");
    println!("  parsed: match {:?}, {} players, {:.0}s", m.match_id, m.players.len(), m.duration_s);
    std::fs::remove_file(&dest).unwrap();
    println!("  deleted {}", dest.display());
}
