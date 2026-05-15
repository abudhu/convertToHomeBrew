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
    use crate::app::{BrewMatch, Confidence};
    use std::collections::HashSet;

    eprintln!("Fetching cask catalog…");
    let mut casks = brew::fetch_casks().context("fetching cask catalog")?;
    eprintln!("Reading details of locally-installed casks…");
    let installed_details = brew::fetch_installed_cask_details();
    brew::merge_casks(&mut casks, installed_details);
    eprintln!("Indexed {} casks. Scanning /Applications…", casks.len());
    let installed: HashSet<String> = brew::installed_casks().into_iter().collect();
    let is_managed = |full_token: &str| -> bool {
        installed.contains(brew::short_token(full_token))
            || installed.contains(full_token)
    };
    let index = brew::build_index(&casks);
    let raw = scanner::scan_applications();

    let mut verified = 0usize;
    let mut likely = 0usize;
    let mut unverified = 0usize;
    let mut needs_choice = 0usize;
    let mut managed = 0usize;
    let mut none = 0usize;

    println!("\nApps in /Applications matched against Homebrew casks:\n");
    let mut rows: Vec<(String, Option<String>, BrewMatch)> = Vec::new();
    for app in &raw {
        let app_bid = app.bundle_id.as_deref().map(str::to_lowercase);
        let lower_filename = app.filename.to_lowercase();
        let lower_name = app
            .display_name
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_default();

        let mut brew = BrewMatch::NotInBrew;

        // Stage 1: bundle ID
        if let Some(bid) = &app_bid {
            if let Some(tokens) = index.by_bundle_id.get(bid) {
                if let Some(t) = tokens.iter().find(|t| is_managed(t.as_str())) {
                    brew = BrewMatch::AlreadyManaged(make_scan_match(&index, t, Confidence::Verified, &[]));
                } else if let Some((primary, alts)) = pick_canonical_scan(tokens) {
                    brew = BrewMatch::Available(make_scan_match(&index, &primary, Confidence::Verified, &alts));
                } else {
                    brew = BrewMatch::NeedsChoice(
                        tokens.iter().map(|t| make_scan_match(&index, t, Confidence::Verified, &[])).collect(),
                    );
                }
            }
        }

        // Stage 2: filename
        if matches!(brew, BrewMatch::NotInBrew) {
            let mut tokens = index.by_app_filename.get(&lower_filename).cloned().unwrap_or_default();
            if tokens.is_empty() && !lower_name.is_empty() {
                tokens = index.by_display_name.get(&lower_name).cloned().unwrap_or_default();
            }
            if !tokens.is_empty() {
                if let Some(t) = tokens.iter().find(|t| is_managed(t.as_str())) {
                    brew = BrewMatch::AlreadyManaged(make_scan_match(&index, t, Confidence::Verified, &[]));
                } else {
                    let scored: Vec<crate::app::MatchInfo> = tokens
                        .iter()
                        .map(|t| {
                            let info = &index.by_token[t];
                            let conf = score_match_scan(app_bid.as_deref(), info);
                            crate::app::MatchInfo {
                                token: info.token.clone(),
                                confidence: conf,
                                display_name: info.display_names.first().cloned(),
                                homepage: info.homepage.clone(),
                                desc: info.desc.clone(),
                                cask_bundle_ids: info.bundle_ids.clone(),
                                alternatives: Vec::new(),
                            }
                        })
                        .collect();
                    let plausible: Vec<_> = scored.iter().filter(|m| m.confidence != Confidence::Conflicting).cloned().collect();
                    brew = if plausible.len() == 1 {
                        BrewMatch::Available(plausible.into_iter().next().unwrap())
                    } else if plausible.len() > 1 {
                        let plausible_tokens: Vec<String> = plausible.iter().map(|m| m.token.clone()).collect();
                        if let Some((primary, alts)) = pick_canonical_scan(&plausible_tokens) {
                            let primary_info = plausible.iter().find(|m| m.token == primary).cloned().unwrap();
                            BrewMatch::Available(crate::app::MatchInfo { alternatives: alts, ..primary_info })
                        } else {
                            BrewMatch::NeedsChoice(scored)
                        }
                    } else {
                        BrewMatch::NeedsChoice(scored)
                    };
                }
            }
        }

        match &brew {
            BrewMatch::Available(m) => match m.confidence {
                Confidence::Verified => verified += 1,
                Confidence::Likely => likely += 1,
                Confidence::Unverified => unverified += 1,
                Confidence::Conflicting => needs_choice += 1,
            },
            BrewMatch::AlreadyManaged(_) => managed += 1,
            BrewMatch::NeedsChoice(_) => needs_choice += 1,
            BrewMatch::UserPicked { .. } => verified += 1,
            BrewMatch::NotInBrew => none += 1,
        }

        let display = app.display_name.clone().unwrap_or_else(|| app.filename.trim_end_matches(".app").to_string());
        rows.push((display, app.bundle_id.clone(), brew));
    }
    rows.sort_by(|a, b| {
        let order = |m: &BrewMatch| match m {
            BrewMatch::Available(mi) | BrewMatch::UserPicked { chosen: mi, .. } => match mi.confidence {
                Confidence::Verified => 0,
                Confidence::Likely => 1,
                Confidence::Unverified => 2,
                Confidence::Conflicting => 3,
            },
            BrewMatch::NeedsChoice(_) => 4,
            BrewMatch::AlreadyManaged(_) => 5,
            BrewMatch::NotInBrew => 6,
        };
        order(&a.2).cmp(&order(&b.2)).then_with(|| a.0.cmp(&b.0))
    });
    for (name, bid, m) in &rows {
        let bid_show = bid.as_deref().unwrap_or("?");
        let badge = match m {
            BrewMatch::Available(mi) => {
                let icon = match mi.confidence {
                    Confidence::Verified => "✓ verified ",
                    Confidence::Likely => "≈ likely   ",
                    Confidence::Unverified => "? unverified",
                    Confidence::Conflicting => "⚠ wrong    ",
                };
                let alt = if mi.alternatives.is_empty() {
                    String::new()
                } else {
                    format!(" (+ alt: {})", mi.alternatives.join(", "))
                };
                format!("{icon} → brew install --cask {}{}", mi.token, alt)
            }
            BrewMatch::UserPicked { chosen, .. } => {
                format!("* picked   → brew install --cask {}", chosen.token)
            }
            BrewMatch::AlreadyManaged(mi) => format!("⌂ already managed ({})", mi.token),
            BrewMatch::NeedsChoice(ms) => {
                let toks: Vec<String> = ms.iter().map(|m| m.token.clone()).collect();
                let plausible = ms.iter().filter(|m| m.confidence != Confidence::Conflicting).count();
                if plausible > 0 {
                    format!("? choose: {}", toks.join(", "))
                } else {
                    format!("⚠ conflicting candidates: {}", toks.join(", "))
                }
            }
            BrewMatch::NotInBrew => "—".to_string(),
        };
        println!("  {:<35}  {:<35}  {}", trunc(name, 33), trunc(bid_show, 33), badge);
    }
    println!(
        "\nSummary: {verified} verified, {likely} likely, {unverified} unverified, \
         {needs_choice} need user choice, {managed} already managed, \
         {none} not in brew (total {} apps)",
        rows.len()
    );
    Ok(())
}

fn make_scan_match(index: &brew::CaskIndex, token: &str, confidence: crate::app::Confidence, alternatives: &[String]) -> crate::app::MatchInfo {
    let info = &index.by_token[token];
    crate::app::MatchInfo {
        token: info.token.clone(),
        confidence,
        display_name: info.display_names.first().cloned(),
        homepage: info.homepage.clone(),
        desc: info.desc.clone(),
        cask_bundle_ids: info.bundle_ids.clone(),
        alternatives: alternatives.to_vec(),
    }
}

fn pick_canonical_scan(tokens: &[String]) -> Option<(String, Vec<String>)> {
    if tokens.is_empty() {
        return None;
    }
    if tokens.len() == 1 {
        return Some((tokens[0].clone(), Vec::new()));
    }
    let unsuffixed: Vec<&String> = tokens.iter().filter(|t| !t.contains('@')).collect();
    if unsuffixed.len() != 1 {
        return None;
    }
    let primary = unsuffixed[0].clone();
    let alts: Vec<String> = tokens.iter().filter(|t| **t != primary).cloned().collect();
    Some((primary, alts))
}

fn score_match_scan(app_bid: Option<&str>, info: &brew::CaskInfo) -> crate::app::Confidence {
    use crate::app::Confidence;
    let cask_bids: Vec<String> = info.bundle_ids.iter().map(|s| s.to_lowercase()).collect();
    if let Some(bid) = app_bid {
        if cask_bids.iter().any(|cb| {
            cb == bid || {
                let a: Vec<&str> = bid.split('.').collect();
                let b: Vec<&str> = cb.split('.').collect();
                let common = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
                common >= 3 && (common == a.len() || common == b.len())
            }
        }) {
            return Confidence::Verified;
        }
    }
    if cask_bids.is_empty() {
        return Confidence::Unverified;
    }
    if let Some(bid) = app_bid {
        if let Some(home) = &info.homepage {
            let parts: Vec<&str> = bid.split('.').collect();
            if parts.len() >= 2 {
                let domain = format!("{}.{}", parts[1], parts[0]);
                if home.to_lowercase().contains(&domain) {
                    return Confidence::Likely;
                }
            }
        }
        return Confidence::Conflicting;
    }
    Confidence::Unverified
}

fn trunc(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max - 1).collect();
        format!("{truncated}…")
    }
}
