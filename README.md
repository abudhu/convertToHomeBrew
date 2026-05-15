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
| `Space` | Toggle selection (on already-resolved rows) |
| `Enter` or `→` | On `[?]` rows: open chooser. On `[ ]/[x]` rows: toggle selection. |
| `c` | Clear a previous chooser pick (returns the row to `[?]`) |
| `a` / `n` | Select all / none |
| `d` | Show full details for the highlighted app (cask homepage, description, bundle IDs) |
| `f` | Toggle filter (replaceable + needs-choice ↔ all) |
| `b` | Toggle prefs backup |
| `z` | Toggle backup zipping |
| `o` | Toggle live brew install output panel |
| `g` | **Go** — confirm and start replacing |
| `r` | Re-scan |
| `?` | Help |
| `q` / `Esc` | Quit |

### Status icons

| Icon | Confidence | Meaning |
|---|---|---|
| `✓ <token>` | **Verified** | Local app's bundle ID matches one extracted from the cask's uninstall/zap stanzas. Safe to replace. |
| `≈ <token>` | **Likely** | No bundle-ID match, but the cask's homepage domain agrees with the app's vendor (e.g. `com.foo.*` ↔ `foo.com`). |
| `? <token>` | **Unverified** | Filename matches; cask exposes no bundle IDs to verify. Sanity-check before replacing. |
| `<token> *picked` | User chose this from a chooser modal |
| `? N candidate(s)` | Multiple casks match — press `→` to open the chooser and pick one |
| `⌂ <token>` | Already managed by Homebrew |
| `—` | Not in Homebrew |

### Choosing among ambiguous matches

Some apps map to multiple casks that aren't release-channel variants — e.g. an app named `Foo.app` from vendor A might share its filename with a cask that installs vendor B's `Foo.app`. The bundle-ID stage usually catches these and marks them as conflicting, but in cases where neither candidate has a bundle ID we trust, the row appears as `[?] App  ? 3 candidate(s) — press → to choose`.

Press `→` (or `Enter`) to open a chooser modal listing every candidate cask with its description, homepage, and bundle IDs. Pick the one that matches your install. Conflicting candidates (where the cask's bundle IDs disagree with your app's) are shown for context but cannot be selected.

After picking, the row becomes `[x] App  ✓ token *picked` and behaves like any other replaceable row. Press `c` on the row to clear the pick and re-choose.

### Why bundle-ID verification matters

Apps with the same `.app` filename can come from completely different vendors. Real example:

- **You install Microsoft Copilot** → `Copilot.app`, bundle ID `com.microsoft.copilot-mac`
- **The Homebrew cask `copilot-money`** also installs a `Copilot.app` — but it's a personal-finance app, bundle ID `com.copilot.money`

A naive filename matcher would happily suggest `brew install --cask copilot-money` to "replace" Microsoft Copilot. `cthb` extracts bundle IDs from the cask's `uninstall.quit`, `uninstall.pkgutil`, and `zap.trash` stanzas, compares them to the local app's `CFBundleIdentifier`, and refuses to suggest a swap when they disagree.

It also fetches metadata for **locally-installed casks** via `brew info --json=v2 --installed --cask`, so casks missing from the public `formulae.brew.sh` API still register as "already managed".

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
