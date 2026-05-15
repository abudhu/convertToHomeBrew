mod actions;
mod app;
mod brew;
mod events;
mod scanner;
mod ui;

use std::io;
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::app::AppState;
use crate::events::{handle_key, EventOutcome};

fn main() -> Result<()> {
    if which("brew").is_none() {
        eprintln!("Error: 'brew' not found in PATH. Install Homebrew from https://brew.sh first.");
        std::process::exit(1);
    }

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--scan" || a == "-s") {
        return run_scan_only();
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }

    enable_raw_mode().context("enabling raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture).context("entering alt screen")?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("creating terminal")?;

    let result = run(&mut terminal);

    disable_raw_mode().ok();
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )
    .ok();
    terminal.show_cursor().ok();

    if let Err(e) = &result {
        eprintln!("Error: {e:#}");
    }
    result
}

fn run<B: ratatui::backend::Backend>(terminal: &mut Terminal<B>) -> Result<()> {
    let mut state = AppState::new();
    state.start_loading();

    loop {
        state.poll_workers();

        terminal.draw(|f| ui::render(f, &state))?;

        if event::poll(Duration::from_millis(120))? {
            match event::read()? {
                Event::Key(key) => match handle_key(&mut state, key) {
                    EventOutcome::Quit => break,
                    EventOutcome::Continue => {}
                },
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}

fn which(cmd: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            let candidate = dir.join(cmd);
            if candidate.is_file() {
                Some(candidate)
            } else {
                None
            }
        })
    })
}

fn print_help() {
    println!(
        "cthb — convertToHomeBrew\n\
         \n\
         USAGE:\n  \
             cthb              launch the TUI\n  \
             cthb --scan       print a non-interactive report and exit\n  \
             cthb --help       show this message\n"
    );
}

fn run_scan_only() -> Result<()> {
    use crate::app::BrewMatch;
    use std::collections::HashSet;

    eprintln!("Fetching cask catalog…");
    let casks = brew::fetch_casks().context("fetching cask catalog")?;
    eprintln!("Indexed {} casks. Scanning /Applications…", casks.len());
    let installed: HashSet<String> = brew::installed_casks().into_iter().collect();
    let index = brew::build_index(&casks);
    let raw = scanner::scan_applications();

    let mut available = 0usize;
    let mut managed = 0usize;
    let mut multiple = 0usize;
    let mut none = 0usize;

    println!("\nApps in /Applications matched against Homebrew casks:\n");
    let mut rows: Vec<(String, BrewMatch)> = Vec::new();
    for app in &raw {
        let lower_filename = app.filename.to_lowercase();
        let lower_name = app
            .display_name
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_default();
        let mut tokens = index
            .by_app_filename
            .get(&lower_filename)
            .cloned()
            .unwrap_or_default();
        if tokens.is_empty() && !lower_name.is_empty() {
            tokens = index
                .by_display_name
                .get(&lower_name)
                .cloned()
                .unwrap_or_default();
        }
        let m = if tokens.is_empty() {
            none += 1;
            BrewMatch::NotInBrew
        } else if let Some(t) = tokens.iter().find(|t| installed.contains(t.as_str())) {
            managed += 1;
            BrewMatch::AlreadyManaged(t.clone())
        } else if tokens.len() == 1 {
            available += 1;
            BrewMatch::Available(tokens.into_iter().next().unwrap())
        } else {
            multiple += 1;
            BrewMatch::Multiple(tokens)
        };
        let display = app
            .display_name
            .clone()
            .unwrap_or_else(|| app.filename.trim_end_matches(".app").to_string());
        rows.push((display, m));
    }
    rows.sort_by(|a, b| {
        let order = |m: &BrewMatch| match m {
            BrewMatch::Available(_) => 0,
            BrewMatch::Multiple(_) => 1,
            BrewMatch::AlreadyManaged(_) => 2,
            BrewMatch::NotInBrew => 3,
        };
        order(&a.1).cmp(&order(&b.1)).then_with(|| a.0.cmp(&b.0))
    });
    for (name, m) in &rows {
        let badge = match m {
            BrewMatch::Available(t) => format!("✓ available  → brew install --cask {t}"),
            BrewMatch::AlreadyManaged(t) => format!("⌂ already managed ({t})"),
            BrewMatch::Multiple(toks) => format!("? ambiguous: {}", toks.join(", ")),
            BrewMatch::NotInBrew => "—".to_string(),
        };
        println!("  {:<40}  {}", trunc(name, 38), badge);
    }
    println!(
        "\nSummary: {available} replaceable, {managed} already managed, {multiple} ambiguous, {none} not in brew (total {} apps)",
        rows.len()
    );
    Ok(())
}

fn trunc(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max - 1).collect();
        format!("{truncated}…")
    }
}
