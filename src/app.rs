use std::collections::HashSet;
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

#[derive(Debug, Clone, PartialEq)]
pub enum BrewMatch {
    Available(String),
    Multiple(Vec<String>),
    AlreadyManaged(String),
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
            BrewMatch::Available(t) => Some(t.as_str()),
            BrewMatch::AlreadyManaged(t) => Some(t.as_str()),
            BrewMatch::Multiple(_) | BrewMatch::NotInBrew => None,
        }
    }

    pub fn replaceable(&self) -> bool {
        matches!(self.brew, BrewMatch::Available(_))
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
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backup: true,
            zip_backups: true,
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
    AllJobsComplete {
        backup_archive: Option<PathBuf>,
    },
}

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
    pub backup_archive: Option<PathBuf>,
    pub running_index: Option<usize>,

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
            backup_archive: None,
            running_index: None,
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
        let lower_filename = app.filename.to_lowercase();
        let lower_name = app
            .display_name
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_default();

        let mut tokens: Vec<String> = index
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

        let brew = if tokens.is_empty() {
            BrewMatch::NotInBrew
        } else if let Some(t) = tokens.iter().find(|t| already_managed.contains(t.as_str())) {
            BrewMatch::AlreadyManaged(t.clone())
        } else if tokens.len() == 1 {
            BrewMatch::Available(tokens.into_iter().next().unwrap())
        } else {
            BrewMatch::Multiple(tokens)
        };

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
            BrewMatch::Available(_) => 0,
            BrewMatch::Multiple(_) => 1,
            BrewMatch::AlreadyManaged(_) => 2,
            BrewMatch::NotInBrew => 3,
        };
        order(a)
            .cmp(&order(b))
            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
    });

    let _ = tx.send(WorkerMessage::LoadComplete(entries));
}
