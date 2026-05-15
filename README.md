# convertToHomeBrew (`cthb`)

A terminal UI to migrate manually-installed macOS apps to Homebrew casks — **without losing your settings**.

Built in Rust with [ratatui](https://docs.rs/ratatui/latest/ratatui/).

```
┌ convertToHomeBrew ──────────────────────────────────────────────────┐
│  Apps   42 apps  · 11 brewable  · 3 selected                        │
├ Apps  (filter: replaceable)  press [f] to show all ─────────────────┤
│ ▶ [x] Zed                  0.140    ✓ zed                           │
│   [x] Rectangle            0.78     ✓ rectangle                     │
│   [x] Visual Studio Code   1.95     ✓ visual-studio-code            │
│   [ ] Notion               3.18     ✓ notion                        │
│   [ ] Firefox              132.0    ? 2 matches                     │
│    -  Slack                4.41     ⌂ slack       (already managed) │
├ Settings ───────────────────────────────────────────────────────────┤
│ Options: [✓] Backup ~/Library prefs (b)  [✓] Zip backups (z)        │
│ Filter:  showing replaceable only        (f) toggle                 │
└─────────────────────────────────────────────────────────────────────┘
 ↑↓/jk move  Space select  a all  n none  f filter  b backup  z zip  g GO  r rescan  ? help  q quit
```

## Why?

You probably installed some apps via drag-and-drop and others via Homebrew. Once an app is managed by `brew`, you get one-command upgrades, reproducible setup (`brew bundle`), and easy machine sync. This tool finds the drag-and-drop installs that are *also* available as casks and offers to swap them — preserving your settings in `~/Library`.

## How it preserves your settings

Apps store their settings in `~/Library/Preferences/<bundle-id>.plist`, `~/Library/Application Support/<App|bundle-id>/`, and `~/Library/Containers/<bundle-id>/`. **None of these are touched.** Only the `.app` bundle in `/Applications` is moved to the Trash, and Homebrew installs the same `.app` to the same path. Your settings, sign-ins, themes, and project history all carry over.

For extra safety, the `--backup` option (on by default in the TUI) snapshots all of those directories before each replacement, then `--zip` (also on by default) bundles them into a single timestamped archive at `~/brew-migrate-backups/<timestamp>.zip`.

## Install

```bash
git clone <this repo> && cd convertToHomeBrew
cargo build --release
# Binary is at target/release/cthb
cp target/release/cthb /usr/local/bin/   # or anywhere on PATH
```

Requires:
- macOS
- Rust toolchain (`brew install rust` or rustup)
- Homebrew (`brew`)

## Use

```bash
cthb
```

### Keys

| Key | Action |
|---|---|
| `↑/↓` or `j/k` | Move cursor |
| `PgUp/PgDn` | Jump 10 rows |
| `Home/End` | Top / bottom |
| `Space` or `Enter` | Toggle selection |
| `a` / `n` | Select all / none |
| `f` | Toggle filter (replaceable only ↔ all) |
| `b` | Toggle prefs backup |
| `z` | Toggle backup zipping |
| `g` | **Go** — confirm and start replacing |
| `r` | Re-scan |
| `?` | Help |
| `q` / `Esc` | Quit |

### Status icons

| Icon | Meaning |
|---|---|
| `✓ <token>` | Available as a Homebrew cask (replaceable) |
| `⌂ <token>` | Already managed by Homebrew |
| `? N matches` | Multiple casks match (skipped — install manually) |
| `—` | Not in Homebrew |

## Architecture

```
src/
├── main.rs       Terminal setup and event loop
├── app.rs        AppState, screens, worker channel handling
├── scanner.rs    Walks /Applications, reads Info.plist, filters MAS/Apple
├── brew.rs       Fetches formulae.brew.sh cask JSON, builds match index
├── actions.rs    Backup → zip → quit → trash → brew install (worker thread)
├── events.rs     Keyboard event mapping
└── ui.rs         ratatui rendering (header, table, options, modals)
```

Worker model: the TUI never blocks. Initial loading and the migration run both happen on background threads that send progress over `mpsc` channels; the main loop polls the channel each frame and re-renders.

## Roadmap ideas

- [ ] Generate a `Brewfile` from the matched/installed casks
- [ ] Show "version drift" — local app version vs. cask's latest version
- [ ] Detect and warn about apps with extra `~/Library` data not covered by bundle ID
- [ ] Bundle ID-based matching against cask `uninstall.quit`/`zap.trash` stanzas
- [ ] Mac App Store reverse-migration suggestions (`mas`)
- [ ] Profile/export & import for use across machines

## Caveats

- **Casks that need sudo (pkg installers).** Some casks invoke `installer(8)` and prompt for a password. The TUI captures stdout/stderr, so an interactive prompt will appear to hang. If a job stays in "brew install" for more than ~30s, abort with Ctrl+C and run `brew install --cask <token>` manually.
- **Ambiguous matches** (multiple casks for one app filename) are intentionally not auto-picked. They show as `? N matches`; install the right one manually.
- Mac App Store apps and Apple system apps are skipped automatically.

## License

MIT
