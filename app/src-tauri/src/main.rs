// No console window on Windows, in dev builds too.
#![windows_subsystem = "windows"]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use coachlock_core::analysis::{self, Report};
use coachlock_core::assets::{self, Catalog, ItemStat};
use coachlock_core::benchmark::{self, BadgeInfo, Benchmark, Reference};
use coachlock_core::download::{self, Availability};
use coachlock_core::farm::{self, FarmReport, MatchFarm, STEAM64_BASE};
use coachlock_core::history::{self, FocusResult, HistoryEntry, MatchChecks, MatchMeta, Trend};
use coachlock_core::llm::{self, Provider};
use coachlock_core::locate::{self, DemoFile};
use coachlock_core::review::{self, Review};
use coachlock_core::{Match, prompt};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

/// Bump when the parsed `Match` shape changes, so old caches are ignored.
const CACHE_VERSION: u32 = 6;
const KEYRING_SERVICE: &str = "coachlock";
/// Names used before the app was renamed from LockCoach; data is moved over once.
const LEGACY_KEYRING_SERVICE: &str = "lockcoach";
const LEGACY_IDENTIFIER: &str = "dev.lockcoach.app";
/// Hero/item data and win rates are refreshed once a day.
const ASSET_TTL_S: u64 = 24 * 3600;
const WIN_RATE_WINDOW_S: u64 = 30 * 24 * 3600;
/// The current rank, used when the match itself has no badge, is refreshed this often.
const RANK_TTL_S: u64 = 6 * 3600;
/// The match history list is refetched after this long.
const HISTORY_TTL_S: u64 = 10 * 60;
/// Even a forced refresh reuses a list this recent: the UI forces one on every
/// `history-updated`, which must not turn into a request per event.
const HISTORY_FORCE_MIN_S: u64 = 30;
/// Minimum time between two `history-updated` events (the last one of a batch
/// is always sent).
const HISTORY_EVENT_EVERY: Duration = Duration::from_secs(1);
/// Matches the history view shows (and fetches metadata for).
const HISTORY_MATCHES: usize = 30;
/// Background requests to deadlock-api.com / Valve at once.
const HISTORY_WORKERS: usize = 3;
/// Missing metadata (very recent matches) is asked for again after this long.
const META_RETRY_S: u64 = 10 * 60;
/// A replay Valve still had is checked again after this long; one with an
/// unknown status sooner. Expired replays never come back.
const AVAILABLE_RECHECK_S: u64 = 6 * 3600;
const UNKNOWN_RECHECK_S: u64 = 3600;
/// Valve keeps replays one to two months; past this they count as expired.
const REPLAY_KEPT_S: u64 = 75 * 24 * 3600;
/// Minimum time between two `download-progress` events.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

type CmdResult<T> = Result<T, String>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    provider: Provider,
    /// Chosen model per provider key name.
    models: HashMap<String, String>,
    /// Extra replay folders picked by the user.
    extra_dirs: Vec<PathBuf>,
    /// Overrides the Steam account detected from the local Steam install.
    steam_id: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: Provider::Gemini,
            models: HashMap::new(),
            extra_dirs: Vec::new(),
            steam_id: None,
        }
    }
}

/// What the replay list shows for a match, for the local player.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Summary {
    /// False when the local player is not in this match.
    found: bool,
    hero: String,
    hero_id: i64,
    won: Option<bool>,
    kills: i64,
    deaths: i64,
    assists: i64,
    net_worth: i64,
    duration_s: f32,
    /// Set when the replay could not be parsed; it is not retried.
    error: Option<String>,
}

#[derive(Default)]
struct AppState {
    matches: Mutex<HashMap<PathBuf, Arc<Match>>>,
    settings: Mutex<Settings>,
    /// Keyed by `cache_key`, persisted in `summaries.json`.
    summaries: Mutex<HashMap<String, Summary>>,
    preloading: AtomicBool,
    catalog: Mutex<Option<Arc<Catalog>>>,
    item_stats: Mutex<HashMap<i64, Arc<Vec<ItemStat>>>>,
    /// Match metadata from deadlock-api.com, by match id.
    farms: Mutex<HashMap<u64, Arc<MatchFarm>>>,
    /// Match history of the local account.
    history: Mutex<Option<HistoryList>>,
    /// Trimmed match metadata for the history checks, by match id.
    metas: Mutex<HashMap<u64, Arc<MatchMeta>>>,
    /// When the API last had no metadata for a match, by match id.
    meta_missing: Mutex<HashMap<u64, u64>>,
    /// Valve's copy of each replay, persisted in `replay-status.json`.
    remote: Mutex<HashMap<u64, RemoteReplay>>,
    /// Background metadata and replay-status requests.
    jobs: Mutex<Jobs>,
    /// Matches being downloaded right now.
    downloading: Mutex<HashSet<u64>>,
    /// Where downloaded replays go; scanned like the Steam replay folders.
    downloads_dir: OnceLock<PathBuf>,
}

/// The player's matches (newest first) and when they were fetched.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryList {
    account_id: u64,
    fetched_at: u64,
    entries: Arc<Vec<HistoryEntry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RemoteReplay {
    demo_url: Option<String>,
    status: Availability,
    checked_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Job {
    Meta(u64),
    Replay(u64),
}

#[derive(Default)]
struct Jobs {
    pending: VecDeque<Job>,
    running: HashSet<Job>,
    workers: usize,
    /// A finished job brought something new that no event announced yet.
    dirty: bool,
    last_event: Option<Instant>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum ReplayState {
    /// `{match_id}.dem` is in a replay folder.
    Local,
    /// Valve still has it: it can be downloaded.
    Available,
    Expired,
    Unknown,
}

impl From<Availability> for ReplayState {
    fn from(a: Availability) -> Self {
        match a {
            Availability::Available => Self::Available,
            Availability::Expired => Self::Expired,
            Availability::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct HistoryMatch {
    match_id: u64,
    start_time: u64,
    hero_id: i64,
    won: bool,
    kills: i64,
    deaths: i64,
    assists: i64,
    net_worth: i64,
    duration_s: f32,
    badge: Option<i64>,
    replay: ReplayState,
    local_path: Option<String>,
    /// `None` until the match metadata arrives (or when the API lacks it).
    checks: Option<MatchChecks>,
}

#[derive(Debug, Clone, Serialize)]
struct History {
    account_id: u64,
    /// Rank badge from the newest ranked match.
    badge: Option<i64>,
    matches: Vec<HistoryMatch>,
    trends: Vec<Trend>,
}

#[derive(Serialize, Clone)]
struct DownloadProgress {
    match_id: u64,
    p: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Focus {
    text: String,
    /// A trend key; results are only computed with one.
    metric: Option<String>,
    /// Seconds since the Unix epoch.
    set_at: u64,
}

/// What `focus.json` holds.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredFocus {
    focus: Option<Focus>,
    /// The metric's average over the matches before `set_at`, fixed when the
    /// focus is set (older matches may lose their metadata later).
    baseline: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct FocusInput {
    text: String,
    metric: Option<String>,
}

#[derive(Debug, Serialize)]
struct FocusState {
    current: Option<Focus>,
    results: Vec<FocusResult>,
}

#[derive(Serialize)]
struct DemoEntry {
    #[serde(flatten)]
    demo: DemoFile,
    summary: Option<Summary>,
}

#[derive(Serialize)]
struct Scan {
    dirs: Vec<PathBuf>,
    demos: Vec<DemoEntry>,
    steam_id: Option<String>,
}

#[derive(Serialize, Clone)]
struct Progress {
    path: PathBuf,
    p: f32,
}

#[derive(Serialize, Clone)]
struct SummaryEvent {
    path: PathBuf,
    summary: Summary,
}

#[derive(Serialize)]
struct KeyStatus {
    anthropic: bool,
    openai: bool,
    gemini: bool,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn config_file(app: &AppHandle, name: &str) -> CmdResult<PathBuf> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(name))
}

fn config_path(app: &AppHandle) -> CmdResult<PathBuf> {
    config_file(app, "settings.json")
}

fn cache_root(app: &AppHandle) -> CmdResult<PathBuf> {
    let dir = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn cache_dir(app: &AppHandle) -> CmdResult<PathBuf> {
    let dir = cache_root(app)?.join("matches");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Identifies a replay file; changes when the file changes.
fn replay_key(path: &Path) -> CmdResult<String> {
    let meta = fs::metadata(path).map_err(|e| format!("replay não encontrado: {e}"))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let stem = path
        .file_stem()
        .map_or_else(|| "demo".into(), |s| s.to_string_lossy().into_owned());
    Ok(format!("{stem}-{}-{modified}", meta.len()))
}

/// Key of the parsed-match cache: also changes when the parser output changes.
fn cache_key(path: &Path) -> CmdResult<String> {
    Ok(format!("{}-v{CACHE_VERSION}", replay_key(path)?))
}

fn entry(provider: Provider) -> CmdResult<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, provider.key_name()).map_err(|e| e.to_string())
}

fn api_key(provider: Provider) -> Option<String> {
    entry(provider)
        .ok()?
        .get_password()
        .ok()
        .filter(|k| !k.is_empty())
}

fn steam_id(state: &AppState) -> Option<u64> {
    let override_id = state.settings.lock().unwrap().steam_id.clone();
    override_id
        .and_then(|s| s.trim().parse().ok())
        .or_else(locate::local_steam_id)
}

fn replay_dirs(state: &AppState) -> Vec<PathBuf> {
    let mut dirs = locate::replay_dirs();
    for dir in &state.settings.lock().unwrap().extra_dirs {
        locate::push_unique_dir(&mut dirs, dir.clone());
    }
    if let Some(dir) = state.downloads_dir.get() {
        locate::push_unique_dir(&mut dirs, dir.clone());
    }
    dirs
}

// ---------- Parsing, caching and the background preloader ----------

/// Parsed match from the disk cache, or parse it now (blocking) and cache it.
fn parse_cached(app: &AppHandle, path: &Path) -> CmdResult<Match> {
    let cache_file = cache_dir(app)?.join(format!("{}.json", cache_key(path)?));
    if let Some(m) = fs::read(&cache_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Match>(&bytes).ok())
    {
        return Ok(m);
    }
    let m = coachlock_core::parse_demo(path, |p| {
        let _ = app.emit(
            "parse-progress",
            Progress {
                path: path.to_path_buf(),
                p,
            },
        );
    })
    .map_err(|e| e.to_string())?;
    if let Ok(json) = serde_json::to_vec(&m) {
        let _ = fs::write(&cache_file, json);
    }
    Ok(m)
}

fn summarize(m: &Match, steam: Option<u64>) -> Summary {
    let me = steam.and_then(|id| m.player_by_steam(id));
    Summary {
        found: me.is_some(),
        hero: me.map(|p| p.hero.clone()).unwrap_or_default(),
        hero_id: me.map_or(0, |p| p.hero_id),
        won: me.and_then(|p| m.winner_team.map(|w| w == p.team)),
        kills: me.map_or(0, |p| p.stats.kills),
        deaths: me.map_or(0, |p| p.stats.deaths),
        assists: me.map_or(0, |p| p.stats.assists),
        net_worth: me.map_or(0, |p| p.stats.net_worth),
        duration_s: m.duration_s,
        error: None,
    }
}

fn save_summaries(app: &AppHandle) {
    let state = app.state::<AppState>();
    let json = serde_json::to_vec(&*state.summaries.lock().unwrap());
    if let (Ok(json), Ok(root)) = (json, cache_root(app)) {
        let _ = fs::write(root.join("summaries.json"), json);
    }
}

fn load_summaries(app: &AppHandle) -> HashMap<String, Summary> {
    cache_root(app)
        .ok()
        .and_then(|root| fs::read(root.join("summaries.json")).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn record_summary(app: &AppHandle, path: &Path, summary: Summary) {
    let Ok(key) = cache_key(path) else {
        return;
    };
    let state = app.state::<AppState>();
    state.summaries.lock().unwrap().insert(key, summary.clone());
    save_summaries(app);
    let _ = app.emit(
        "summary",
        SummaryEvent {
            path: path.to_path_buf(),
            summary,
        },
    );
}

/// Parse every replay that has no summary yet, one at a time, in the background.
fn start_preload(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.preloading.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let demos = locate::list_demos(&replay_dirs(&state));
        let steam = steam_id(&state);
        for demo in demos {
            let Ok(key) = cache_key(&demo.path) else {
                continue;
            };
            if state.summaries.lock().unwrap().contains_key(&key) {
                continue;
            }
            let summary = match parse_cached(&app, &demo.path) {
                Ok(m) => summarize(&m, steam),
                Err(e) => Summary {
                    found: false,
                    hero: String::new(),
                    hero_id: 0,
                    won: None,
                    kills: 0,
                    deaths: 0,
                    assists: 0,
                    net_worth: 0,
                    duration_s: 0.0,
                    error: Some(e),
                },
            };
            record_summary(&app, &demo.path, summary);
        }
        state.preloading.store(false, Ordering::SeqCst);
    });
}

#[tauri::command]
fn scan(app: AppHandle, state: State<AppState>) -> Scan {
    let dirs = replay_dirs(&state);
    let summaries = state.summaries.lock().unwrap().clone();
    let demos = locate::list_demos(&dirs)
        .into_iter()
        .map(|demo| DemoEntry {
            summary: cache_key(&demo.path)
                .ok()
                .and_then(|k| summaries.get(&k).cloned()),
            demo,
        })
        .collect();
    start_preload(&app);
    Scan {
        demos,
        dirs,
        steam_id: steam_id(&state).map(|id| id.to_string()),
    }
}

#[tauri::command]
async fn load_match(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
) -> CmdResult<Arc<Match>> {
    if let Some(m) = state.matches.lock().unwrap().get(&path) {
        return Ok(m.clone());
    }
    let parse_app = app.clone();
    let parse_path = path.clone();
    let m = tauri::async_runtime::spawn_blocking(move || parse_cached(&parse_app, &parse_path))
        .await
        .map_err(|e| e.to_string())??;
    let has_summary = cache_key(&path)
        .is_ok_and(|k| state.summaries.lock().unwrap().contains_key(&k));
    if !has_summary {
        record_summary(&app, &path, summarize(&m, steam_id(&state)));
    }
    let m = Arc::new(m);
    state.matches.lock().unwrap().insert(path, m.clone());
    Ok(m)
}

fn cached_match(state: &AppState, path: &Path) -> CmdResult<Arc<Match>> {
    state
        .matches
        .lock()
        .unwrap()
        .get(path)
        .cloned()
        .ok_or_else(|| "partida ainda não carregada".to_string())
}

#[tauri::command]
fn analyze(state: State<AppState>, path: PathBuf, slot: i32) -> CmdResult<Report> {
    let m = cached_match(&state, &path)?;
    analysis::analyze(&m, slot).ok_or_else(|| "jogador não encontrado na partida".into())
}

// ---------- Hero/item assets and win rates ----------

fn read_fresh<T: for<'de> Deserialize<'de>>(file: &Path, max_age_s: u64) -> Option<(T, bool)> {
    let meta = fs::metadata(file).ok()?;
    let age = meta
        .modified()
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map_or(u64::MAX, |d| d.as_secs());
    let value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    Some((value, age <= max_age_s))
}

async fn catalog(app: &AppHandle) -> CmdResult<Arc<Catalog>> {
    let state = app.state::<AppState>();
    if let Some(c) = state.catalog.lock().unwrap().clone() {
        return Ok(c);
    }
    let file = cache_root(app)?.join("catalog-v2.json");
    let disk = read_fresh::<Catalog>(&file, ASSET_TTL_S);
    let catalog = match disk {
        Some((c, true)) => c,
        stale => match assets::fetch_catalog(now_unix()).await {
            Ok(c) => {
                if let Ok(json) = serde_json::to_vec(&c) {
                    let _ = fs::write(&file, json);
                }
                c
            }
            Err(e) => stale.map(|(c, _)| c).ok_or_else(|| e.to_string())?,
        },
    };
    let catalog = Arc::new(catalog);
    *state.catalog.lock().unwrap() = Some(catalog.clone());
    Ok(catalog)
}

async fn hero_item_stats(app: &AppHandle, hero_id: i64) -> CmdResult<Arc<Vec<ItemStat>>> {
    let state = app.state::<AppState>();
    if let Some(s) = state.item_stats.lock().unwrap().get(&hero_id).cloned() {
        return Ok(s);
    }
    let file = cache_root(app)?.join(format!("itemstats-{hero_id}.json"));
    let stats = match read_fresh::<Vec<ItemStat>>(&file, ASSET_TTL_S) {
        Some((s, true)) => s,
        stale => match assets::fetch_item_stats(hero_id, now_unix() - WIN_RATE_WINDOW_S).await {
            Ok(s) => {
                if let Ok(json) = serde_json::to_vec(&s) {
                    let _ = fs::write(&file, json);
                }
                s
            }
            Err(e) => stale.map(|(s, _)| s).ok_or_else(|| e.to_string())?,
        },
    };
    let stats = Arc::new(stats);
    state
        .item_stats
        .lock()
        .unwrap()
        .insert(hero_id, stats.clone());
    Ok(stats)
}

#[tauri::command]
async fn get_catalog(app: AppHandle) -> CmdResult<Arc<Catalog>> {
    catalog(&app).await
}

#[tauri::command]
async fn item_stats(app: AppHandle, hero_id: i64) -> CmdResult<Arc<Vec<ItemStat>>> {
    hero_item_stats(&app, hero_id).await
}

/// Match id of a replay. Replay files are named after it.
fn match_id(m: &Match, path: &Path) -> Option<u64> {
    m.match_id
        .or_else(|| path.file_stem()?.to_str()?.parse().ok())
}

/// Farm metadata for a match, cached on disk once fetched (it never changes).
/// `Ok(None)` when deadlock-api.com does not have the match yet.
async fn match_farm(app: &AppHandle, match_id: u64) -> CmdResult<Option<Arc<MatchFarm>>> {
    let state = app.state::<AppState>();
    if let Some(f) = state.farms.lock().unwrap().get(&match_id).cloned() {
        return Ok(Some(f));
    }
    let file = cache_root(app)?.join(format!("farm-{match_id}.json"));
    let farm = match fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(f) => f,
        None => {
            let Some(f) = farm::fetch(match_id).await.map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            if let Ok(json) = serde_json::to_vec(&f) {
                let _ = fs::write(&file, json);
            }
            f
        }
    };
    let farm = Arc::new(farm);
    state.farms.lock().unwrap().insert(match_id, farm.clone());
    Ok(Some(farm))
}

async fn farm_report(app: &AppHandle, m: &Match, path: &Path, slot: i32) -> CmdResult<Option<FarmReport>> {
    let Some(id) = match_id(m, path) else {
        return Ok(None);
    };
    Ok(match_farm(app, id).await?.and_then(|f| farm::report(m, slot, &f)))
}

#[tauri::command]
async fn farm(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
    slot: i32,
) -> CmdResult<Option<FarmReport>> {
    let m = cached_match(&state, &path)?;
    farm_report(&app, &m, &path, slot).await
}

/// Badge of a player in a match. The match-time badge never changes, so it is
/// kept for good; the current-rank fallback is refetched after `RANK_TTL_S`.
async fn player_badge(app: &AppHandle, account: u64, match_id: Option<u64>) -> CmdResult<Option<BadgeInfo>> {
    let file = cache_root(app)?.join(format!("badge-{account}-{}.json", match_id.unwrap_or(0)));
    let disk = read_fresh::<BadgeInfo>(&file, RANK_TTL_S);
    if let Some((b, fresh)) = &disk
        && (*fresh || b.at_match)
    {
        return Ok(Some(b.clone()));
    }
    // The local player's history is usually cached already; others' is fetched
    // directly so it does not replace the local one in `history_list`'s cache.
    let at_match = match match_id {
        Some(id) => {
            let local = account_id(&app.state::<AppState>()).ok() == Some(account);
            let entries = if local {
                history_list(app, account, false).await.ok().map(|h| h.entries)
            } else {
                history::fetch_history(account).await.ok().map(Arc::new)
            };
            entries.and_then(|e| benchmark::badge_at_match(&e, account, id))
        }
        None => None,
    };
    let fetched = match at_match {
        Some(b) => Ok(Some(b)),
        None => benchmark::fetch_current_badge(account).await,
    };
    match fetched {
        Ok(Some(b)) => {
            if let Ok(json) = serde_json::to_vec(&b) {
                let _ = fs::write(&file, json);
            }
            Ok(Some(b))
        }
        Ok(None) => Ok(None),
        Err(e) => disk.map(|(b, _)| Some(b)).ok_or_else(|| e.to_string()),
    }
}

/// Rank reference for a hero and rank tier, cached on disk for `ASSET_TTL_S`
/// (the analytics queries are the costly part of the API budget).
async fn rank_reference(app: &AppHandle, hero_id: i64, badge: i64) -> CmdResult<Option<Reference>> {
    let file = cache_root(app)?.join(format!("bench-{hero_id}-{}-v1.json", badge / 10));
    let disk = read_fresh::<Reference>(&file, ASSET_TTL_S);
    if let Some((r, true)) = disk {
        return Ok(Some(r));
    }
    match benchmark::fetch_reference(hero_id, badge, now_unix()).await {
        Ok(Some(r)) => {
            if let Ok(json) = serde_json::to_vec(&r) {
                let _ = fs::write(&file, json);
            }
            Ok(Some(r))
        }
        Ok(None) => Ok(None),
        Err(e) => disk.map(|(r, _)| Some(r)).ok_or_else(|| e.to_string()),
    }
}

/// `Ok(None)` when the player has no rank or the API has no data for it.
async fn rank_benchmark(app: &AppHandle, m: &Match, path: &Path, slot: i32) -> CmdResult<Option<Benchmark>> {
    let me = m.player(slot).ok_or("jogador não encontrado na partida")?;
    let Some(account) = benchmark::account_id(me.steam_id) else {
        return Ok(None);
    };
    let Some(badge) = player_badge(app, account, match_id(m, path)).await? else {
        return Ok(None);
    };
    let Some(reference) = rank_reference(app, me.hero_id, badge.badge).await? else {
        return Ok(None);
    };
    Ok(benchmark::compare(m, slot, &badge, &reference))
}

#[tauri::command]
async fn benchmark(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
    slot: i32,
) -> CmdResult<Option<Benchmark>> {
    let m = cached_match(&state, &path)?;
    rank_benchmark(&app, &m, &path, slot).await
}

/// The coaching prompt, with item data, win rates, farm and the rank comparison when available.
async fn coaching_prompt(app: &AppHandle, m: &Match, path: &Path, report: &Report) -> String {
    let catalog = catalog(app).await.ok();
    let hero_id = m.player(report.slot).map_or(0, |p| p.hero_id);
    let stats = hero_item_stats(app, hero_id).await.ok();
    let farm = farm_report(app, m, path, report.slot).await.ok().flatten();
    let bench = rank_benchmark(app, m, path, report.slot).await.ok().flatten();
    let extras = prompt::Extras {
        catalog: catalog.as_deref(),
        item_stats: stats.as_deref().map_or(&[], Vec::as_slice),
        farm: farm.as_ref(),
        benchmark: bench.as_ref(),
    };
    prompt::build(m, report, extras)
}

// ---------- AI coaching ----------

#[derive(Serialize)]
struct Coaching {
    /// Raw model answer; shown as Markdown when `review` is `None`.
    text: String,
    review: Option<Review>,
    provider: Provider,
    model: String,
    cached: bool,
}

#[tauri::command]
async fn coach(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
    slot: i32,
    force: bool,
) -> CmdResult<Coaching> {
    let m = cached_match(&state, &path)?;
    let report = analysis::analyze(&m, slot).ok_or("jogador não encontrado na partida")?;
    let (provider, model) = {
        let s = state.settings.lock().unwrap();
        let model = s
            .models
            .get(s.provider.key_name())
            .cloned()
            .unwrap_or_else(|| s.provider.fallback_model().to_string());
        (s.provider, model)
    };
    let key = api_key(provider).ok_or_else(|| {
        format!(
            "Nenhuma API key de {} salva. Abra as Configurações e cole a sua.",
            provider.key_name()
        )
    })?;

    let safe_model: String = model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' })
        .collect();
    let cache_file = cache_dir(&app)?.join(format!(
        "{}-p{slot}-{}-{safe_model}-c3.txt",
        replay_key(&path)?,
        provider.key_name()
    ));
    if !force && let Ok(text) = fs::read_to_string(&cache_file) {
        return Ok(Coaching {
            review: review::parse(&text),
            text,
            provider,
            model,
            cached: true,
        });
    }

    let user = coaching_prompt(&app, &m, &path, &report).await;
    let text = llm::complete_json(provider, &key, &model, prompt::SYSTEM, &user)
        .await
        .map_err(|e| e.to_string())?;
    let _ = fs::write(&cache_file, &text);
    Ok(Coaching {
        review: review::parse(&text),
        text,
        provider,
        model,
        cached: false,
    })
}

#[tauri::command]
async fn prompt_preview(
    app: AppHandle,
    state: State<'_, AppState>,
    path: PathBuf,
    slot: i32,
) -> CmdResult<String> {
    let m = cached_match(&state, &path)?;
    let report = analysis::analyze(&m, slot).ok_or("jogador não encontrado na partida")?;
    let user = coaching_prompt(&app, &m, &path, &report).await;
    Ok(format!("{}\n\n---\n\n{user}", prompt::SYSTEM))
}

/// Debug builds only: replay to open at startup, from `COACHLOCK_AUTOLOAD`.
#[tauri::command]
fn debug_autoload() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var("COACHLOCK_AUTOLOAD").ok()
    } else {
        None
    }
}

// ---------- Match history ----------

/// deadlock-api.com account id of the local player.
fn account_id(state: &AppState) -> CmdResult<u64> {
    steam_id(state)
        .and_then(|id| id.checked_sub(STEAM64_BASE))
        .ok_or_else(|| "Conta Steam não encontrada. Informe seu SteamID nas Configurações.".into())
}

fn read_json<T: for<'de> Deserialize<'de>>(file: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

fn write_json<T: Serialize>(file: &Path, value: &T) {
    if let Ok(json) = serde_json::to_vec(value) {
        let _ = fs::write(file, json);
    }
}

/// The player's matches: from memory or disk while fresh, else from the API,
/// falling back to the stale copy when the API is unreachable. `force` only
/// shortens the freshness to `HISTORY_FORCE_MIN_S`.
async fn history_list(app: &AppHandle, account: u64, force: bool) -> CmdResult<HistoryList> {
    let state = app.state::<AppState>();
    let file = cache_root(app)?.join(format!("history-{account}.json"));
    let memory = state.history.lock().unwrap().clone();
    let cached = memory
        .or_else(|| read_json::<HistoryList>(&file))
        .filter(|h| h.account_id == account);
    let max_age = if force { HISTORY_FORCE_MIN_S } else { HISTORY_TTL_S };
    if let Some(h) = &cached
        && now_unix().saturating_sub(h.fetched_at) < max_age
    {
        *state.history.lock().unwrap() = Some(h.clone());
        return Ok(h.clone());
    }
    let list = match history::fetch_history(account).await {
        Ok(entries) => HistoryList {
            account_id: account,
            fetched_at: now_unix(),
            entries: Arc::new(entries),
        },
        Err(e) => return cached.ok_or_else(|| format!("não deu pra buscar o histórico: {e}")),
    };
    write_json(&file, &list);
    *state.history.lock().unwrap() = Some(list.clone());
    Ok(list)
}

fn meta_file(app: &AppHandle, match_id: u64) -> CmdResult<PathBuf> {
    let dir = cache_root(app)?.join("meta");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(format!("{match_id}-v{}.json", history::META_VERSION)))
}

/// Trimmed metadata already at hand (memory or disk), without the network.
fn known_meta(app: &AppHandle, match_id: u64) -> Option<Arc<MatchMeta>> {
    let state = app.state::<AppState>();
    if let Some(m) = state.metas.lock().unwrap().get(&match_id).cloned() {
        return Some(m);
    }
    let meta = Arc::new(read_json::<MatchMeta>(&meta_file(app, match_id).ok()?)?);
    state.metas.lock().unwrap().insert(match_id, meta.clone());
    Some(meta)
}

/// Whether to ask the API for metadata it did not have last time.
fn meta_due(state: &AppState, match_id: u64) -> bool {
    let missing = state.meta_missing.lock().unwrap();
    missing
        .get(&match_id)
        .is_none_or(|&t| now_unix().saturating_sub(t) >= META_RETRY_S)
}

/// Fetch and cache one match's metadata. True when it arrived.
async fn run_meta_job(app: &AppHandle, match_id: u64) -> bool {
    let state = app.state::<AppState>();
    let Ok(Some(meta)) = history::fetch_meta(match_id).await else {
        state.meta_missing.lock().unwrap().insert(match_id, now_unix());
        return false;
    };
    // Without paths the deaths cannot be judged yet: keep it for this run only.
    if meta.has_paths
        && let Ok(file) = meta_file(app, match_id)
    {
        write_json(&file, &meta);
    }
    state.meta_missing.lock().unwrap().remove(&match_id);
    state.metas.lock().unwrap().insert(match_id, Arc::new(meta));
    true
}

fn save_remote(app: &AppHandle) {
    let state = app.state::<AppState>();
    let remote = state.remote.lock().unwrap().clone();
    if let Ok(root) = cache_root(app) {
        write_json(&root.join("replay-status.json"), &remote);
    }
}

fn load_remote(app: &AppHandle) -> HashMap<u64, RemoteReplay> {
    cache_root(app)
        .ok()
        .and_then(|root| read_json(&root.join("replay-status.json")))
        .unwrap_or_default()
}

/// What is known about Valve's copy of a replay, and whether to check again.
fn remote_state(state: &AppState, match_id: u64) -> (ReplayState, bool) {
    let remote = state.remote.lock().unwrap();
    let Some(r) = remote.get(&match_id) else {
        return (ReplayState::Unknown, true);
    };
    let age = now_unix().saturating_sub(r.checked_at);
    let due = match r.status {
        Availability::Expired => false,
        Availability::Available => age >= AVAILABLE_RECHECK_S,
        Availability::Unknown => age >= UNKNOWN_RECHECK_S,
    };
    (r.status.into(), due)
}

fn set_remote(app: &AppHandle, match_id: u64, demo_url: Option<String>, status: Availability) {
    let state = app.state::<AppState>();
    let replay = RemoteReplay {
        demo_url,
        status,
        checked_at: now_unix(),
    };
    state.remote.lock().unwrap().insert(match_id, replay);
    save_remote(app);
}

/// Valve's URL for a replay: remembered, else from the salts endpoint.
async fn demo_url(app: &AppHandle, match_id: u64) -> Option<String> {
    let state = app.state::<AppState>();
    let known = state
        .remote
        .lock()
        .unwrap()
        .get(&match_id)
        .and_then(|r| r.demo_url.clone());
    match known {
        Some(url) => Some(url),
        None => download::fetch_salts(match_id).await.ok()??.demo_url,
    }
}

/// Look up the replay's URL and HEAD it. True when the status changed.
async fn run_replay_job(app: &AppHandle, match_id: u64) -> bool {
    let before = app.state::<AppState>().remote.lock().unwrap().get(&match_id).map(|r| r.status);
    let url = demo_url(app, match_id).await;
    let status = match &url {
        Some(url) => download::availability(url).await,
        None => Availability::Unknown,
    };
    set_remote(app, match_id, url, status);
    before != Some(status)
}

/// Queue `new` jobs (skipping ones already queued or running) and start
/// workers up to `HISTORY_WORKERS`.
fn enqueue(app: &AppHandle, new: Vec<Job>) {
    let state = app.state::<AppState>();
    let spawn = {
        let mut jobs = state.jobs.lock().unwrap();
        for job in new {
            if !jobs.running.contains(&job) && !jobs.pending.contains(&job) {
                jobs.pending.push_back(job);
            }
        }
        let n = jobs.pending.len().min(HISTORY_WORKERS.saturating_sub(jobs.workers));
        jobs.workers += n;
        n
    };
    for _ in 0..spawn {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { work(app).await });
    }
}

/// Run queued jobs until the queue is empty, announcing new data with
/// `history-updated` (throttled; the last job of a batch always announces).
async fn work(app: AppHandle) {
    loop {
        let job = {
            let state = app.state::<AppState>();
            let mut jobs = state.jobs.lock().unwrap();
            let Some(job) = jobs.pending.pop_front() else {
                jobs.workers -= 1;
                return;
            };
            jobs.running.insert(job);
            job
        };
        let changed = match job {
            Job::Meta(id) => run_meta_job(&app, id).await,
            Job::Replay(id) => run_replay_job(&app, id).await,
        };
        let announce = {
            let state = app.state::<AppState>();
            let mut jobs = state.jobs.lock().unwrap();
            jobs.running.remove(&job);
            jobs.dirty |= changed;
            let idle = jobs.pending.is_empty() && jobs.running.is_empty();
            let due = jobs.last_event.is_none_or(|t| t.elapsed() >= HISTORY_EVENT_EVERY);
            let announce = jobs.dirty && (idle || due);
            if announce {
                jobs.dirty = false;
                jobs.last_event = Some(Instant::now());
            }
            announce
        };
        if announce {
            let _ = app.emit("history-updated", ());
        }
    }
}

/// `{match_id}.dem` files in the replay folders, by match id.
fn local_replays(state: &AppState) -> HashMap<u64, String> {
    locate::list_demos(&replay_dirs(state))
        .into_iter()
        .filter_map(|d| {
            let id = d.path.file_stem()?.to_str()?.parse().ok()?;
            Some((id, d.path.to_string_lossy().into_owned()))
        })
        .collect()
}

fn positive(badge: Option<i64>) -> Option<i64> {
    badge.filter(|&b| b > 0)
}

/// One history row; queues what it still lacks in `jobs`.
fn history_match(
    app: &AppHandle,
    account: u64,
    e: &HistoryEntry,
    local: &HashMap<u64, String>,
    jobs: &mut Vec<Job>,
) -> HistoryMatch {
    let state = app.state::<AppState>();
    let meta = known_meta(app, e.match_id);
    if meta.is_none() && meta_due(&state, e.match_id) {
        jobs.push(Job::Meta(e.match_id));
    }
    let local_path = local.get(&e.match_id).cloned();
    let replay = if local_path.is_some() {
        ReplayState::Local
    } else {
        let (replay, due) = remote_state(&state, e.match_id);
        // Valve has deleted it by now: no lookup (old salts often lack the URL).
        let gone = now_unix().saturating_sub(e.start_time) > REPLAY_KEPT_S;
        if gone && !matches!(replay, ReplayState::Available) {
            ReplayState::Expired
        } else {
            if due {
                jobs.push(Job::Replay(e.match_id));
            }
            replay
        }
    };
    HistoryMatch {
        match_id: e.match_id,
        start_time: e.start_time,
        hero_id: e.hero_id,
        won: e.won(),
        kills: e.player_kills,
        deaths: e.player_deaths,
        assists: e.player_assists,
        net_worth: e.net_worth,
        duration_s: e.match_duration_s,
        badge: positive(e.ranked_display_badge),
        replay,
        local_path,
        checks: meta.and_then(|m| history::checks(&m, account)),
    }
}

/// The newest matches with their checks and trends. Missing metadata and
/// replay statuses are fetched in the background (`history-updated` tells
/// when to ask again); this returns right away with what is known.
#[tauri::command]
async fn history(app: AppHandle, state: State<'_, AppState>, force: bool) -> CmdResult<History> {
    let account = account_id(&state)?;
    let list = history_list(&app, account, force).await?;
    let newest = &list.entries[..list.entries.len().min(HISTORY_MATCHES)];
    let local = local_replays(&state);
    let mut jobs = Vec::new();
    let matches: Vec<HistoryMatch> = newest
        .iter()
        .map(|e| history_match(&app, account, e, &local, &mut jobs))
        .collect();
    // Metadata first: it fills the checks, the slower part of the view.
    jobs.sort_by_key(|j| matches!(j, Job::Replay(_)));
    enqueue(&app, jobs);

    let oldest_first: Vec<(u64, &MatchChecks)> = matches
        .iter()
        .rev()
        .filter_map(|m| Some((m.match_id, m.checks.as_ref()?)))
        .collect();
    Ok(History {
        account_id: account,
        badge: list.entries.iter().find_map(|e| positive(e.ranked_display_badge)),
        trends: history::trends(&oldest_first),
        matches,
    })
}

// ---------- Replay downloads ----------

/// Frees the match in `downloading` however the download ends.
struct DownloadSlot<'a>(&'a AppState, u64);

impl Drop for DownloadSlot<'_> {
    fn drop(&mut self) {
        self.0.downloading.lock().unwrap().remove(&self.1);
    }
}

/// Download a match's replay from Valve into the app's `replays` folder (which
/// is scanned like the Steam ones) and return its path. Emits
/// `download-progress` `{ match_id, p }` along the way.
#[tauri::command]
async fn download_replay(app: AppHandle, state: State<'_, AppState>, match_id: u64) -> CmdResult<String> {
    if let Some(path) = local_replays(&state).remove(&match_id) {
        return Ok(path);
    }
    let dir = state
        .downloads_dir
        .get()
        .cloned()
        .ok_or("pasta de downloads indisponível")?;
    if !state.downloading.lock().unwrap().insert(match_id) {
        return Err("Esse replay já está sendo baixado.".into());
    }
    let _slot = DownloadSlot(&state, match_id);
    let url = demo_url(&app, match_id)
        .await
        .ok_or("A Valve não publicou o replay dessa partida.")?;

    let dest = dir.join(format!("{match_id}.dem"));
    let mut last: Option<Instant> = None;
    let progress = |p: f32| {
        if last.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
            last = Some(Instant::now());
            let _ = app.emit("download-progress", DownloadProgress { match_id, p });
        }
    };
    match download::download_demo(&url, &dest, None, progress).await {
        Ok(_) => {
            let _ = app.emit("download-progress", DownloadProgress { match_id, p: 1.0 });
            set_remote(&app, match_id, Some(url), Availability::Available);
            // The row is "local" now.
            let _ = app.emit("history-updated", ());
            Ok(dest.to_string_lossy().into_owned())
        }
        Err(e) => {
            let status = download::availability(&url).await;
            set_remote(&app, match_id, Some(url), status);
            Err(e)
        }
    }
}

// ---------- Focus ----------

fn focus_file(app: &AppHandle) -> CmdResult<PathBuf> {
    config_file(app, "focus.json")
}

fn load_focus(app: &AppHandle) -> StoredFocus {
    focus_file(app).ok().and_then(|f| read_json(&f)).unwrap_or_default()
}

fn save_focus(app: &AppHandle, stored: &StoredFocus) -> CmdResult<()> {
    let json = serde_json::to_string_pretty(stored).map_err(|e| e.to_string())?;
    fs::write(focus_file(app)?, json).map_err(|e| e.to_string())
}

/// Every match of the history, oldest first, with its checks when the
/// metadata is already cached. `None` when the history is unavailable.
async fn focus_matches(app: &AppHandle) -> Option<Vec<(u64, u64, Option<MatchChecks>)>> {
    let account = account_id(&app.state::<AppState>()).ok()?;
    let list = history_list(app, account, false).await.ok()?;
    let rows = list.entries.iter().rev().map(|e| {
        let checks = known_meta(app, e.match_id).and_then(|m| history::checks(&m, account));
        (e.match_id, e.start_time, checks)
    });
    Some(rows.collect())
}

/// The focus and, with a metric, how each match since it was set went.
/// Fixes the baseline on first use when it could not be computed at set time.
async fn focus_state(app: &AppHandle) -> CmdResult<FocusState> {
    let mut stored = load_focus(app);
    let current = stored.focus.clone();
    let Some((metric, set_at)) = current.as_ref().and_then(|f| Some((f.metric.clone()?, f.set_at))) else {
        return Ok(FocusState { current, results: Vec::new() });
    };
    let Some(rows) = focus_matches(app).await else {
        return Ok(FocusState { current, results: Vec::new() });
    };
    let matches: Vec<history::FocusMatch> = rows.iter().map(|(id, t, c)| (*id, *t, c.as_ref())).collect();
    if stored.baseline.is_none() {
        stored.baseline = history::focus_baseline(&matches, &metric, set_at);
        if stored.baseline.is_some() {
            save_focus(app, &stored)?;
        }
    }
    let results = history::focus_results(&matches, &metric, set_at, stored.baseline);
    Ok(FocusState { current, results })
}

#[tauri::command]
async fn get_focus(app: AppHandle) -> CmdResult<FocusState> {
    focus_state(&app).await
}

/// Set what to work on next; empty text and no metric clears it. With a
/// metric (a trend key), later matches are compared to the 5 before now.
#[tauri::command]
async fn set_focus(app: AppHandle, focus: FocusInput) -> CmdResult<FocusState> {
    let text = focus.text.trim().to_string();
    let metric = focus.metric.filter(|m| !m.is_empty());
    if let Some(m) = &metric
        && !history::is_metric(m)
    {
        return Err(format!("métrica desconhecida: {m}"));
    }
    let stored = if text.is_empty() && metric.is_none() {
        StoredFocus::default()
    } else {
        let set_at = now_unix();
        let baseline = match (&metric, focus_matches(&app).await) {
            (Some(m), Some(rows)) => {
                let matches: Vec<history::FocusMatch> =
                    rows.iter().map(|(id, t, c)| (*id, *t, c.as_ref())).collect();
                history::focus_baseline(&matches, m, set_at)
            }
            _ => None,
        };
        StoredFocus {
            focus: Some(Focus { text, metric, set_at }),
            baseline,
        }
    };
    save_focus(&app, &stored)?;
    focus_state(&app).await
}

// ---------- Settings and API keys ----------

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(app: AppHandle, state: State<AppState>, settings: Settings) -> CmdResult<()> {
    let json = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    fs::write(config_path(&app)?, json).map_err(|e| e.to_string())?;
    *state.settings.lock().unwrap() = settings;
    Ok(())
}

#[tauri::command]
fn set_api_key(provider: Provider, key: String) -> CmdResult<()> {
    let entry = entry(provider)?;
    let key = key.trim();
    if key.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        entry.set_password(key).map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn key_status() -> KeyStatus {
    KeyStatus {
        anthropic: api_key(Provider::Anthropic).is_some(),
        openai: api_key(Provider::OpenAI).is_some(),
        gemini: api_key(Provider::Gemini).is_some(),
    }
}

/// Send a tiny prompt to check that the saved key works with `model`.
#[tauri::command]
async fn test_model(provider: Provider, model: String) -> CmdResult<String> {
    let key = api_key(provider).ok_or("salve a API key primeiro")?;
    let started = std::time::Instant::now();
    llm::complete(provider, &key, &model, "Responda em uma palavra.", "Responda só: ok")
        .await
        .map_err(|e| e.to_string())?;
    Ok(format!("{model} funcionou ({:.1}s)", started.elapsed().as_secs_f32()))
}

#[tauri::command]
async fn list_models(provider: Provider) -> CmdResult<Vec<String>> {
    let key = api_key(provider).ok_or("salve a API key primeiro")?;
    llm::list_models(provider, &key)
        .await
        .map_err(|e| e.to_string())
}

/// Move settings, caches and API keys left by the LockCoach builds.
fn migrate_legacy(app: &AppHandle) {
    let paths = app.path();
    for dir in [paths.app_config_dir(), paths.app_cache_dir()].into_iter().flatten() {
        let old = dir.with_file_name(LEGACY_IDENTIFIER);
        let Ok(entries) = fs::read_dir(&old) else {
            continue;
        };
        // WebView2 may have created the new folder already, so move entry by entry.
        let _ = fs::create_dir_all(&dir);
        for entry in entries.flatten() {
            let target = dir.join(entry.file_name());
            if entry.file_name() != "EBWebView" && !target.exists() {
                let _ = fs::rename(entry.path(), target);
            }
        }
    }
    for provider in [Provider::Anthropic, Provider::OpenAI, Provider::Gemini] {
        let Ok(old) = keyring::Entry::new(LEGACY_KEYRING_SERVICE, provider.key_name()) else {
            continue;
        };
        let Ok(key) = old.get_password() else {
            continue;
        };
        if api_key(provider).is_none()
            && let Ok(new) = entry(provider)
            && new.set_password(&key).is_ok()
        {
            let _ = old.delete_credential();
        }
    }
}

/// Delete parsed-match caches written by older parser versions. AI reviews stay.
fn prune_match_cache(app: &AppHandle) {
    let Ok(entries) = cache_dir(app).and_then(|d| fs::read_dir(d).map_err(|e| e.to_string())) else {
        return;
    };
    let current = format!("-v{CACHE_VERSION}.json");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") && !name.ends_with(&current) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn load_settings(app: &AppHandle) -> Settings {
    config_path(app)
        .ok()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .setup(|app| {
            let handle = app.handle();
            let state = app.state::<AppState>();
            migrate_legacy(handle);
            prune_match_cache(handle);
            *state.settings.lock().unwrap() = load_settings(handle);
            *state.summaries.lock().unwrap() = load_summaries(handle);
            *state.remote.lock().unwrap() = load_remote(handle);
            if let Ok(dir) = app.path().app_data_dir().map(|d| d.join("replays"))
                && fs::create_dir_all(&dir).is_ok()
            {
                let _ = state.downloads_dir.set(dir);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            scan,
            load_match,
            analyze,
            get_catalog,
            item_stats,
            farm,
            benchmark,
            history,
            download_replay,
            get_focus,
            set_focus,
            coach,
            prompt_preview,
            debug_autoload,
            get_settings,
            save_settings,
            set_api_key,
            key_status,
            list_models,
            test_model,
        ])
        .run(tauri::generate_context!())
        .expect("falha ao iniciar o app");
}
