//! Find Steam, the Deadlock replay folders, and the local Steam account.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;

const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;

#[derive(Debug, Clone, Serialize)]
pub struct DemoFile {
    pub path: PathBuf,
    pub file_name: String,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: u64,
}

pub fn steam_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam")
            && let Ok(path) = key.get_value::<String, _>("SteamPath")
        {
            let path = PathBuf::from(path);
            if path.exists() {
                return Some(path);
            }
        }
    }
    [
        r"C:\Program Files (x86)\Steam",
        r"C:\Program Files\Steam",
        "~/.steam/steam",
        "~/.local/share/Steam",
    ]
    .iter()
    .map(|p| expand_home(p))
    .find(|p| p.exists())
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    }
}

/// Every Steam library folder listed in `libraryfolders.vdf`.
pub fn library_dirs(steam: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![steam.to_path_buf()];
    let vdf = steam.join("steamapps").join("libraryfolders.vdf");
    if let Ok(text) = fs::read_to_string(vdf) {
        for (key, value) in vdf_pairs(&text) {
            if key.eq_ignore_ascii_case("path") {
                let dir = PathBuf::from(value.replace("\\\\", "\\"));
                if !dirs.iter().any(|d| same_path(d, &dir)) {
                    dirs.push(dir);
                }
            }
        }
    }
    dirs
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

/// Quoted `"key" "value"` pairs from a VDF file, in order.
fn vdf_pairs(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('"').collect();
        // `"key"  "value"` splits into ["", key, ws, value, ""].
        if parts.len() >= 5 {
            out.push((parts[1].to_string(), parts[3].to_string()));
        }
    }
    out
}

/// Folders where Deadlock writes downloaded replays.
pub fn replay_dirs() -> Vec<PathBuf> {
    let Some(steam) = steam_dir() else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for lib in library_dirs(&steam) {
        let citadel = lib
            .join("steamapps")
            .join("common")
            .join("Deadlock")
            .join("game")
            .join("citadel");
        for sub in [citadel.join("replays"), citadel.join("addons").join("replays")] {
            push_unique_dir(&mut dirs, sub);
        }
    }
    dirs
}

/// Add `dir` unless it is missing or resolves to a folder already listed.
/// `citadel/replays` is often a junction to `citadel/addons/replays`.
pub fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    let Ok(real) = fs::canonicalize(&dir) else {
        return;
    };
    if real.is_dir()
        && !dirs
            .iter()
            .any(|d| fs::canonicalize(d).is_ok_and(|r| r == real))
    {
        dirs.push(dir);
    }
}

/// All `.dem` files in `dirs`, newest first.
pub fn list_demos(dirs: &[PathBuf]) -> Vec<DemoFile> {
    let mut demos = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("dem"))
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            demos.push(DemoFile {
                file_name: entry.file_name().to_string_lossy().into_owned(),
                path,
                size: meta.len(),
                modified,
            });
        }
    }
    demos.sort_by(|a, b| b.modified.cmp(&a.modified));
    demos
}

/// SteamID64 of the account currently (or most recently) logged into Steam.
pub fn local_steam_id() -> Option<u64> {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Valve\Steam\ActiveProcess")
            && let Ok(account) = key.get_value::<u32, _>("ActiveUser")
            && account != 0
        {
            return Some(STEAM_ID64_BASE + u64::from(account));
        }
    }
    let text = fs::read_to_string(steam_dir()?.join("config").join("loginusers.vdf")).ok()?;
    most_recent_login(&text)
}

fn most_recent_login(text: &str) -> Option<u64> {
    let mut current: Option<u64> = None;
    let mut first: Option<u64> = None;
    for line in text.lines() {
        let trimmed = line.trim().trim_matches('"');
        if trimmed.len() == 17
            && let Ok(id) = trimmed.parse::<u64>()
        {
            current = Some(id);
            first.get_or_insert(id);
            continue;
        }
        for (key, value) in vdf_pairs(line) {
            if key.eq_ignore_ascii_case("MostRecent") && value == "1" {
                return current;
            }
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_most_recent_login() {
        let text = r#""users"
{
	"76561198000000001"
	{
		"AccountName"		"a"
		"MostRecent"		"0"
	}
	"76561198000000002"
	{
		"AccountName"		"b"
		"MostRecent"		"1"
	}
}"#;
        assert_eq!(most_recent_login(text), Some(76561198000000002));
    }

    #[test]
    fn reads_library_paths() {
        let text = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}";
        let pairs = vdf_pairs(text);
        assert_eq!(pairs, vec![("path".into(), "D:\\\\SteamLibrary".into())]);
    }
}
