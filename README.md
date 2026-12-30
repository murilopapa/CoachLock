# CoachLock

Desktop app that reads your Deadlock replays (`.dem`), shows what went well and what went
wrong, and can ask an LLM for a written coaching review. You bring your own API key
(Anthropic, OpenAI or Google Gemini).

The app is called **LockCoach** inside the code and the window title. The UI is in
Brazilian Portuguese.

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
- Deterministic checks split into "Pra melhorar" (to improve) and "Mandou bem" (did
  well). Examples: dying alone, dying with the ult ready, banking souls, multi-kills, ults
  that turned into kills.
- Optional AI review. The app sends a text summary of the match to the model you picked.
  The model answers with a summary, what went well, main mistakes, item swaps and a
  suggested build. Each review is cached, so you pay for it once.

## Build locally

Tested on Windows 10/11 only. The Tauri stack also runs on macOS and Linux, but nobody has
tried it there yet.

### Requirements

- [Rust](https://rustup.rs) stable, 1.88 or newer (edition 2024)
- Tauri CLI 2: `cargo install tauri-cli --version "^2" --locked`
- Windows: WebView2 (already installed on Windows 10/11) and the MSVC build tools
  (Visual Studio Build Tools, "Desktop development with C++")
- Linux: the [Tauri system packages](https://v2.tauri.app/start/prerequisites/#linux)
  (`webkit2gtk-4.1`, etc.)

No Node.js is needed. The frontend is plain HTML, CSS and JS.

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
`target/release/bundle/nsis/LockCoach_<version>_x64-setup.exe`.

### Tests

```sh
cargo test --workspace
```

## Getting replays

Deadlock only saves a replay after you watch it once in the game client. Open the match in
the client, start the replay, and the `.dem` file appears in the replays folder.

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
- Hero, item and map data and item win rates come from the community
  [deadlock-api.com](https://deadlock-api.com). These requests send no personal data.
- Parsed matches and reviews are cached in the app cache folder
  (`%LOCALAPPDATA%\dev.lockcoach.app` on Windows).

## Project layout

```
crates/core/        replay parsing, analysis and prompt (library: lockcoach-core)
  src/parse.rs      one pass over the demo with boon-deadlock: stats, positions, kills, casts
  src/abilities.rs  ability cooldowns, casts, ult readiness
  src/analysis.rs   deterministic findings (good and bad)
  src/prompt.rs     LLM system prompt and match summary
  src/llm.rs        Anthropic, OpenAI and Gemini clients, model listing
  src/assets.rs     deadlock-api.com catalog and item win rates
  src/locate.rs     Steam library and replay folder discovery
  examples/         debug probes (cargo run -p lockcoach-core --example dump -- file.dem)
app/src-tauri/      Tauri 2 backend: commands, caching, background preload, keyring
app/ui/             frontend (index.html, app.js, style.css)
```

Replay parsing uses [`boon-deadlock`](https://crates.io/crates/boon-deadlock). It supports
replays from the 2026-09-29 patch onward.
