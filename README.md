# CoachLock

[![CI](https://github.com/murilopapa/CoachLock/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/murilopapa/CoachLock/actions/workflows/ci.yml)

Desktop app that reads your Deadlock replays (`.dem`), shows what went well and what went
wrong, and lets you replay any moment on the minimap. It can also ask an LLM for a coaching
review, where every point links to the moment it talks about. You bring your own API key
(Anthropic, OpenAI or Google Gemini).

The UI is in Brazilian Portuguese.

> Not affiliated with Valve. Deadlock is in development, so a game patch can break replay
> parsing until the parser catches up.

## What it does

- Finds replays in every Steam library automatically (`game/citadel/replays` and
  `game/citadel/addons/replays`). You can also add folders by hand.
- Parses each replay in the background and caches the result, so reopening the app is
  instant.
- Per match and per player:
  - every death, with allies and enemies nearby, map side, and which abilities and ult
    were ready
  - ability and item casts, ult hold time
  - souls over time against lane opponents and the lobby average
  - minimap with your path, kills and deaths
  - final builds of all twelve players, with item win rates for your hero
  - farm on the wave and in the jungle: troopers taken out of the possible ones, souls
    from confirming soul orbs, denies (yours and your lane opponents'), and neutral
    camp souls per phase. Replays do not carry these numbers, so they come from the
    match metadata on deadlock-api.com.
- Deterministic checks split into "Pra melhorar" (to improve) and "Mandou bem" (did
  well). Examples: dying alone, dying with the ult ready, banking souls, multi-kills, ults
  that turned into kills.
- **Moment playback.** Click any time in the app to replay it on the minimap: a death in
  the deaths table, a check, or a point in the AI review. The playback shows all heroes
  with their health, ults and your casts, plus kills and an event list. The default
  window is 30 seconds before and after the moment, and you can widen it to ±60 s or
  ±120 s.
- **Match history and trends.** Your last 30 matches from deadlock-api.com, with checks
  computed from the match metadata alone (no replay needed): deaths alone, deaths in a
  lost fight, souls per minute, wave troopers, confirmed orbs and neutral souls. The
  trends cover the last 15 matches and point out a problem that repeats ("Você repetiu
  isso em 3 das últimas 5"). Deaths with the ult ready need the replay, so the history
  leaves them out.
- **Focus.** Pick one thing to work on, optionally tied to a trend. Each later match is
  compared to your average over the 5 matches before you set it.
- **Replay download.** Valve keeps replays for about one to two months. While a match's
  replay still exists, the app can download it into its own `replays` folder, so you
  don't have to watch it in the client first.
- **AI review (optional).** The app sends a text summary of the match to the model you
  picked. The model returns structured JSON: a summary, what went well, the main mistakes
  with the time of each one, item swaps and a suggested build per phase. Each review is
  cached, so you pay for it once.

## Download

Installers for Windows are attached to the
[releases](https://github.com/murilopapa/CoachLock/releases). Every push to `master`
publishes one.

The installer is not code-signed, so Windows SmartScreen shows a warning the first time
you run it. To continue, click "More info", then "Run anyway".

## Build locally

Tested on Windows 10/11 only. The Tauri stack also runs on macOS and Linux, but nobody has
tried it there yet.

### Requirements

- [Rust](https://rustup.rs) stable, 1.88 or newer (edition 2024)
- Tauri CLI 2. Install it with Cargo or npm (the npm package is prebuilt and faster):
  `cargo install tauri-cli --version "^2" --locked`, or use `npx @tauri-apps/cli@2` in
  place of `cargo tauri` in the commands below.
- Windows: WebView2 (already installed on Windows 10/11) and the MSVC build tools
  (Visual Studio Build Tools, "Desktop development with C++")
- Linux: the [Tauri system packages](https://v2.tauri.app/start/prerequisites/#linux)
  (`webkit2gtk-4.1`, etc.)

No Node.js is needed unless you use the npm CLI. The frontend is plain HTML, CSS and JS
with no build step.

### Run

```sh
git clone https://github.com/murilopapa/CoachLock.git
cd CoachLock/app/src-tauri
cargo tauri dev
```

The first build compiles the dependencies and takes a few minutes.

### Installer

```sh
cd app/src-tauri
cargo tauri build
```

On Windows this writes an NSIS installer to
`target/release/bundle/nsis/CoachLock_<version>_x64-setup.exe`.

### Tests

```sh
cargo test --workspace
```

## Getting replays

Deadlock only saves a replay after you watch it once in the game client. Open the match in
the client, start the replay, and the `.dem` file appears in the replays folder.

For recent matches (about the last one to two months) you can also download the replay
from the match history. Downloads go to the `replays` folder in the app data folder
(`%APPDATA%\dev.coachlock.app\replays` on Windows), which the app scans like the Steam
ones.

## AI setup

1. Open **Configurações** (settings).
2. Pick a provider and paste your API key.
3. Pick a model from the list, which comes from your key. Use **Testar** to check that it
   answers.

A fast, cheap tier is enough, because the prompt already contains the computed stats,
builds and item data. Good picks are Claude Haiku, `gpt-5-mini` and Gemini Flash. A
review is about 13k input tokens.

### Privacy

- API keys go to the OS credential store (Windows Credential Manager, macOS Keychain,
  Secret Service on Linux). They are never written to files.
- The AI review sends the match summary to the provider you picked. The summary includes
  player names, heroes, stats and builds. Use **Ver dados enviados** to see the exact
  text before you send it.
- Hero, item and map data, item win rates and match farm data come from the community
  [deadlock-api.com](https://deadlock-api.com). These requests send only public ids
  (hero id, match id), no personal data. The match history also sends your Steam account
  id, which is public. Replay downloads come straight from Valve's replay servers.
- Parsed matches and reviews are cached in the app cache folder
  (`%LOCALAPPDATA%\dev.coachlock.app` on Windows).

## Project layout

```
crates/core/        replay parsing, analysis and prompt (library: coachlock-core)
  src/parse.rs      one pass over the demo with boon-deadlock: stats, positions, health, kills, casts
  src/abilities.rs  ability cooldowns, casts, ult readiness
  src/analysis.rs   deterministic findings (good and bad)
  src/prompt.rs     LLM system prompt and match summary
  src/review.rs     typed AI review (JSON) with game times
  src/farm.rs       wave and jungle farm from the deadlock-api.com match metadata
  src/history.rs    match history, per-match checks from the metadata, trends, focus math
  src/download.rs   Valve replay lookup, availability check and download
  src/llm.rs        Anthropic, OpenAI and Gemini clients, model listing
  src/assets.rs     deadlock-api.com catalog and item win rates
  src/locate.rs     Steam library and replay folder discovery
  examples/         debug probes (cargo run -p coachlock-core --example dump -- file.dem)
app/src-tauri/      Tauri 2 backend: commands, caching, background preload, keyring
app/ui/             frontend (index.html, app.js, replay.js, style.css)
.github/workflows/  CI (dev and pull requests) and releases (master)
```

Replay parsing uses [`boon-deadlock`](https://crates.io/crates/boon-deadlock). It supports
replays from the 2026-09-29 patch onward.

## Branches

- `dev`: day-to-day work. Each push runs the tests and builds an installer artifact.
- `master`: releases. Each push publishes the installer as a GitHub release, named after
  the version in `app/src-tauri/tauri.conf.json`.

## License

[MIT](LICENSE)
