use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread;

use ratatui::widgets::TableState;

use crate::actions;
use crate::brew;
use crate::scanner;

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Loading,
    AppList,
    Confirm,
    Running,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    /// Local app's CFBundleIdentifier matches a bundle ID extracted from the cask
    /// (from uninstall.quit, zap.trash paths, etc.). Highest trust.
    Verified,
    /// Filename matches AND the cask's homepage domain matches the app's bundle-ID vendor.
    /// Strong but not perfect.
    Likely,
    /// Filename matches, but the cask exposed no bundle IDs we could verify against.
    /// Could still be correct, but user should sanity-check.
    Unverified,
    /// Filename matches but the cask DOES expose bundle IDs and they DISAGREE with the
    /// local app's bundle ID. Almost certainly the WRONG cask.
    Conflicting,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MatchInfo {
    pub token: String,
    pub confidence: Confidence,
    pub display_name: Option<String>,
    pub homepage: Option<String>,
    pub desc: Option<String>,
    pub cask_bundle_ids: Vec<String>,
    /// Other casks that ALSO match this app (e.g. release-channel variants like
    /// `ghostty@tip` when the primary is `ghostty`). Each is a separate cask
    /// the user could install instead of the primary.
    pub alternatives: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum BrewMatch {
    Available(MatchInfo),
    Multiple(Vec<MatchInfo>),
    Conflicting(Vec<MatchInfo>),
    AlreadyManaged(MatchInfo),
    NotInBrew,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobStatus {
    Idle,
    Queued,
    BackingUp,
    Quitting,
    Trashing,
    Installing,
    Done,
    Failed(String),
    Skipped(String),
}

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub path: PathBuf,
    pub display_name: String,
    pub bundle_id: Option<String>,
    pub version: Option<String>,
    pub brew: BrewMatch,
    pub selected: bool,
    pub status: JobStatus,
    pub status_detail: Option<String>,
}

impl AppEntry {
    pub fn cask_token(&self) -> Option<&str> {
        match &self.brew {
            BrewMatch::Available(m) => Some(m.token.as_str()),
            BrewMatch::AlreadyManaged(m) => Some(m.token.as_str()),
            BrewMatch::Multiple(_) | BrewMatch::Conflicting(_) | BrewMatch::NotInBrew => None,
        }
    }

    /// True if user can select this app for replacement without warnings.
    /// Conflicting matches are intentionally NOT replaceable.
    pub fn replaceable(&self) -> bool {
        match &self.brew {
            BrewMatch::Available(m) => !matches!(m.confidence, Confidence::Conflicting),
            _ => false,
        }
    }

    /// True if this match needs explicit user confirmation due to lower confidence.
    #[allow(dead_code)]
    pub fn needs_review(&self) -> bool {
        match &self.brew {
            BrewMatch::Available(m) => matches!(
                m.confidence,
                Confidence::Likely | Confidence::Unverified
            ),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Replaceable,
    All,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub backup: bool,
    pub zip_backups: bool,
    pub show_output: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backup: true,
            zip_backups: true,
            show_output: true,
        }
    }
}

#[derive(Debug)]
pub enum WorkerMessage {
    LoadStarted,
    LoadProgress(String),
    LoadComplete(Vec<AppEntry>),
    LoadFailed(String),
    JobUpdate {
        index: usize,
        status: JobStatus,
        detail: Option<String>,
    },
    JobOutput {
        index: usize,
        line: String,
    },
    AllJobsComplete {
        backup_archive: Option<PathBuf>,
    },
}

const OUTPUT_RING_CAPACITY: usize = 400;

pub struct AppState {
    pub screen: Screen,
    pub apps: Vec<AppEntry>,
    pub filter: Filter,
    pub options: Options,
    pub table_state: TableState,
    pub status_message: String,
    pub loading_message: String,
    pub error: Option<String>,
    pub help_visible: bool,
    pub details_visible: bool,
    pub backup_archive: Option<PathBuf>,
    pub running_index: Option<usize>,
    pub output_lines: VecDeque<(usize, String)>,

    rx: Option<Receiver<WorkerMessage>>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            screen: Screen::Loading,
            apps: Vec::new(),
            filter: Filter::Replaceable,
            options: Options::default(),
            table_state: TableState::default(),
            status_message: String::new(),
            loading_message: "Initialising…".to_string(),
            error: None,
            help_visible: false,
            details_visible: false,
            backup_archive: None,
            running_index: None,
            output_lines: VecDeque::with_capacity(OUTPUT_RING_CAPACITY),
            rx: None,
        }
    }

    pub fn start_loading(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.screen = Screen::Loading;
        self.loading_message = "Fetching Homebrew cask catalog…".to_string();
        self.error = None;

        thread::spawn(move || load_apps(tx));
    }

    pub fn poll_workers(&mut self) {
        let mut messages = Vec::new();
        if let Some(rx) = self.rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(msg) => messages.push(msg),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.rx = None;
                        break;
                    }
                }
            }
        }
        for msg in messages {
            self.handle_worker(msg);
        }
    }

    fn handle_worker(&mut self, msg: WorkerMessage) {
        match msg {
            WorkerMessage::LoadStarted => {}
            WorkerMessage::LoadProgress(s) => self.loading_message = s,
            WorkerMessage::LoadComplete(apps) => {
                self.apps = apps;
                self.screen = Screen::AppList;
                self.table_state.select(Some(0));
                self.status_message = format!(
                    "{} replaceable apps found ({} total scanned)",
                    self.apps.iter().filter(|a| a.replaceable()).count(),
                    self.apps.len()
                );
            }
            WorkerMessage::LoadFailed(e) => {
                self.error = Some(e);
                self.screen = Screen::AppList;
            }
            WorkerMessage::JobUpdate {
                index,
                status,
                detail,
            } => {
                if let Some(app) = self.apps.get_mut(index) {
                    app.status = status.clone();
                    app.status_detail = detail;
                }
                self.running_index = Some(index);
                if matches!(status, JobStatus::Done | JobStatus::Failed(_) | JobStatus::Skipped(_))
                {
                    self.running_index = None;
                }
            }
            WorkerMessage::JobOutput { index, line } => {
                if self.output_lines.len() >= OUTPUT_RING_CAPACITY {
                    self.output_lines.pop_front();
                }
                self.output_lines.push_back((index, line));
            }
            WorkerMessage::AllJobsComplete { backup_archive } => {
                self.screen = Screen::Done;
                self.backup_archive = backup_archive;
                self.running_index = None;
            }
        }
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        self.apps
            .iter()
            .enumerate()
            .filter(|(_, a)| match self.filter {
                Filter::Replaceable => a.replaceable() || a.selected,
                Filter::All => true,
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn current_app_index(&self) -> Option<usize> {
        let visible = self.visible_indices();
        let row = self.table_state.selected()?;
        visible.get(row).copied()
    }

    pub fn move_cursor(&mut self, delta: i32) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            return;
        }
        let cur = self.table_state.selected().unwrap_or(0) as i32;
        let len = visible.len() as i32;
        let next = ((cur + delta).rem_euclid(len)) as usize;
        self.table_state.select(Some(next));
    }

    pub fn jump_to(&mut self, position: JumpTarget) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            return;
        }
        let target = match position {
            JumpTarget::Top => 0,
            JumpTarget::Bottom => visible.len() - 1,
        };
        self.table_state.select(Some(target));
    }

    pub fn toggle_selection(&mut self) {
        if let Some(i) = self.current_app_index() {
            if let Some(app) = self.apps.get_mut(i) {
                if app.replaceable() {
                    app.selected = !app.selected;
                }
            }
        }
    }

    pub fn select_all(&mut self) {
        for a in &mut self.apps {
            if a.replaceable() {
                a.selected = true;
            }
        }
    }

    pub fn select_none(&mut self) {
        for a in &mut self.apps {
            a.selected = false;
        }
    }

    pub fn toggle_filter(&mut self) {
        self.filter = match self.filter {
            Filter::Replaceable => Filter::All,
            Filter::All => Filter::Replaceable,
        };
        let visible = self.visible_indices();
        if let Some(sel) = self.table_state.selected() {
            if sel >= visible.len() {
                self.table_state.select(visible.len().checked_sub(1));
            }
        } else if !visible.is_empty() {
            self.table_state.select(Some(0));
        }
    }

    pub fn selected_count(&self) -> usize {
        self.apps.iter().filter(|a| a.selected).count()
    }

    pub fn confirm_run(&mut self) {
        if self.selected_count() == 0 {
            self.status_message = "Nothing selected. Press Space to choose apps.".into();
            return;
        }
        self.screen = Screen::Confirm;
    }

    pub fn cancel_confirm(&mut self) {
        if self.screen == Screen::Confirm {
            self.screen = Screen::AppList;
        }
    }

    pub fn start_run(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.screen = Screen::Running;
        self.output_lines.clear();
        for a in &mut self.apps {
            if a.selected {
                a.status = JobStatus::Queued;
                a.status_detail = None;
            }
        }
        let jobs: Vec<(usize, AppEntry)> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| a.selected)
            .map(|(i, a)| (i, a.clone()))
            .collect();
        let opts = self.options;
        thread::spawn(move || actions::run_jobs(tx, jobs, opts));
    }
}

pub enum JumpTarget {
    Top,
    Bottom,
}

fn load_apps(tx: Sender<WorkerMessage>) {
    let _ = tx.send(WorkerMessage::LoadStarted);
    let _ = tx.send(WorkerMessage::LoadProgress(
        "Fetching Homebrew cask catalog…".into(),
    ));
    let casks = match brew::fetch_casks() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(WorkerMessage::LoadFailed(format!(
                "Failed to fetch cask catalog: {e}"
            )));
            return;
        }
    };
    let _ = tx.send(WorkerMessage::LoadProgress(
        "Reading details of locally-installed casks…".into(),
    ));
    let installed_details = brew::fetch_installed_cask_details();
    let mut casks = casks;
    brew::merge_casks(&mut casks, installed_details);
    let _ = tx.send(WorkerMessage::LoadProgress(format!(
        "Indexed {} casks. Scanning /Applications…",
        casks.len()
    )));
    let installed = brew::installed_casks();
    let index = brew::build_index(&casks);

    let raw_apps = scanner::scan_applications();
    let mut entries = Vec::with_capacity(raw_apps.len());
    let already_managed: HashSet<&str> = installed.iter().map(|s| s.as_str()).collect();

    for app in raw_apps {
        let app_bid = app.bundle_id.as_deref().map(str::to_lowercase);
        let lower_filename = app.filename.to_lowercase();
        let lower_name = app
            .display_name
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_default();

        let mut brew = BrewMatch::NotInBrew;

        // Stage 1: bundle-ID match (strongest signal — name collisions cannot fool this)
        if let Some(bid) = &app_bid {
            if let Some(tokens) = index.by_bundle_id.get(bid) {
                if let Some(t) = tokens.iter().find(|t| already_managed.contains(t.as_str())) {
                    brew = BrewMatch::AlreadyManaged(make_match(
                        &index, t, Confidence::Verified, &[],
                    ));
                } else if let Some((primary, alts)) = pick_canonical(tokens) {
                    brew = BrewMatch::Available(make_match(
                        &index,
                        &primary,
                        Confidence::Verified,
                        &alts,
                    ));
                } else {
                    brew = BrewMatch::Multiple(
                        tokens
                            .iter()
                            .map(|t| make_match(&index, t, Confidence::Verified, &[]))
                            .collect(),
                    );
                }
            }
        }

        // Stage 2: .app filename match (only if bundle-ID stage didn't match)
        if matches!(brew, BrewMatch::NotInBrew) {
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

            if !tokens.is_empty() {
                if let Some(t) = tokens.iter().find(|t| already_managed.contains(t.as_str())) {
                    brew = BrewMatch::AlreadyManaged(make_match(
                        &index, t, Confidence::Verified, &[],
                    ));
                } else {
                    let scored: Vec<MatchInfo> = tokens
                        .iter()
                        .map(|t| {
                            let info = &index.by_token[t];
                            let conf = score_match(app_bid.as_deref(), info);
                            make_match_with(info, conf, &[])
                        })
                        .collect();

                    let plausible: Vec<MatchInfo> = scored
                        .iter()
                        .filter(|m| m.confidence != Confidence::Conflicting)
                        .cloned()
                        .collect();

                    brew = if plausible.is_empty() {
                        BrewMatch::Conflicting(scored)
                    } else if plausible.len() == 1 {
                        BrewMatch::Available(plausible.into_iter().next().unwrap())
                    } else {
                        let plausible_tokens: Vec<String> =
                            plausible.iter().map(|m| m.token.clone()).collect();
                        if let Some((primary, alts)) = pick_canonical(&plausible_tokens) {
                            let primary_info = plausible
                                .iter()
                                .find(|m| m.token == primary)
                                .cloned()
                                .unwrap();
                            BrewMatch::Available(MatchInfo {
                                alternatives: alts,
                                ..primary_info
                            })
                        } else {
                            BrewMatch::Multiple(plausible)
                        }
                    };
                }
            }
        }

        entries.push(AppEntry {
            path: app.path,
            display_name: app
                .display_name
                .unwrap_or_else(|| app.filename.trim_end_matches(".app").to_string()),
            bundle_id: app.bundle_id,
            version: app.version,
            brew,
            selected: false,
            status: JobStatus::Idle,
            status_detail: None,
        });
    }

    entries.sort_by(|a, b| {
        let order = |e: &AppEntry| match &e.brew {
            BrewMatch::Available(m) => match m.confidence {
                Confidence::Verified => 0,
                Confidence::Likely => 1,
                Confidence::Unverified => 2,
                Confidence::Conflicting => 3,
            },
            BrewMatch::Multiple(_) => 4,
            BrewMatch::Conflicting(_) => 5,
            BrewMatch::AlreadyManaged(_) => 6,
            BrewMatch::NotInBrew => 7,
        };
        order(a)
            .cmp(&order(b))
            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
    });

    let _ = tx.send(WorkerMessage::LoadComplete(entries));
}

fn make_match(
    index: &brew::CaskIndex,
    token: &str,
    confidence: Confidence,
    alternatives: &[String],
) -> MatchInfo {
    let info = &index.by_token[token];
    make_match_with(info, confidence, alternatives)
}

fn make_match_with(
    info: &brew::CaskInfo,
    confidence: Confidence,
    alternatives: &[String],
) -> MatchInfo {
    MatchInfo {
        token: info.token.clone(),
        confidence,
        display_name: info.display_names.first().cloned(),
        homepage: info.homepage.clone(),
        desc: info.desc.clone(),
        cask_bundle_ids: info.bundle_ids.clone(),
        alternatives: alternatives.to_vec(),
    }
}

/// When several casks all match an app (typically because they're release-channel
/// variants of the same product — e.g. `ghostty` (stable) + `ghostty@tip` (nightly)),
/// pick the canonical one and return the rest as alternatives.
///
/// Returns `Some((primary, alternatives))` when:
///  - there's only one token (trivial case)
///  - exactly one token has no `@` suffix (treated as canonical/stable)
///
/// Returns `None` only when the situation is genuinely ambiguous (zero or
/// multiple non-suffixed tokens), in which case the caller should fall back
/// to `BrewMatch::Multiple`.
fn pick_canonical(tokens: &[String]) -> Option<(String, Vec<String>)> {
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
    let alts: Vec<String> = tokens
        .iter()
        .filter(|t| **t != primary)
        .cloned()
        .collect();
    Some((primary, alts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_canonical_single() {
        let tokens = vec!["bloom".to_string()];
        assert_eq!(
            pick_canonical(&tokens),
            Some(("bloom".to_string(), vec![]))
        );
    }

    #[test]
    fn pick_canonical_release_channel_variants() {
        let tokens = vec!["ghostty".to_string(), "ghostty@tip".to_string()];
        assert_eq!(
            pick_canonical(&tokens),
            Some(("ghostty".to_string(), vec!["ghostty@tip".to_string()]))
        );
    }

    #[test]
    fn pick_canonical_genuinely_ambiguous() {
        // Two unsuffixed tokens → really ambiguous, can't auto-pick
        let tokens = vec!["foo".to_string(), "bar".to_string()];
        assert_eq!(pick_canonical(&tokens), None);
    }

    #[test]
    fn pick_canonical_only_suffixed() {
        // Both have @-suffix, no obvious canonical
        let tokens = vec!["foo@beta".to_string(), "foo@nightly".to_string()];
        assert_eq!(pick_canonical(&tokens), None);
    }
}

/// Decide how confident we are that `info` is the right cask for an app whose local
/// bundle ID is `app_bid` (already lowercased), based on bundle-ID overlap and
/// vendor-domain agreement with the cask homepage.
#[allow(dead_code)]
fn score_match(app_bid: Option<&str>, info: &brew::CaskInfo) -> Confidence {
    let cask_bids: Vec<String> = info
        .bundle_ids
        .iter()
        .map(|s| s.to_lowercase())
        .collect();

    if let Some(bid) = app_bid {
        if cask_bids.iter().any(|cb| bundle_ids_compatible(bid, cb)) {
            return Confidence::Verified;
        }
    }

    if cask_bids.is_empty() {
        // We have no way to verify — accept on filename alone.
        return Confidence::Unverified;
    }

    if let Some(bid) = app_bid {
        if let Some(home) = &info.homepage {
            if vendor_domain_matches(bid, home) {
                return Confidence::Likely;
            }
        }
        // Cask DOES expose bundle IDs, none agree with ours, no vendor match → conflict.
        return Confidence::Conflicting;
    }

    // Local app has no bundle ID at all — best we can do is "unverified".
    Confidence::Unverified
}

/// Two bundle IDs are "compatible" if they're equal or one is a 3+-component prefix
/// of the other (e.g. "com.microsoft.copilot" vs "com.microsoft.copilot.macos").
fn bundle_ids_compatible(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let a_parts: Vec<&str> = a.split('.').collect();
    let b_parts: Vec<&str> = b.split('.').collect();
    let common = a_parts
        .iter()
        .zip(b_parts.iter())
        .take_while(|(x, y)| x == y)
        .count();
    common >= 3 && (common == a_parts.len() || common == b_parts.len())
}

/// True if the reverse-DNS prefix of `bundle_id` matches the registered domain
/// found in `homepage`. Example: bundle "com.microsoft.copilot-mac" matches a
/// homepage containing "microsoft.com".
fn vendor_domain_matches(bundle_id: &str, homepage: &str) -> bool {
    let parts: Vec<&str> = bundle_id.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let tld = parts[0];
    let vendor = parts[1];
    if vendor.is_empty() {
        return false;
    }
    let domain = format!("{vendor}.{tld}");
    homepage.to_lowercase().contains(&domain)
}
