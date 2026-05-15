use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Cell, Clear, Gauge, Paragraph, Row, Table, Wrap,
    },
    Frame,
};

use crate::app::{AppEntry, AppState, BrewMatch, ChooserState, Confidence, Filter, JobStatus, MatchInfo, Screen};

pub fn render(f: &mut Frame, state: &AppState) {
    let area = f.area();
    let show_output_panel = (state.options.show_output || state.pinned_output_index.is_some())
        && (state.screen == Screen::Running
            || state.screen == Screen::Done
            || !state.output_lines.is_empty());

    let constraints = if show_output_panel {
        vec![
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(10),
            Constraint::Length(4),
            Constraint::Length(1),
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(4),
            Constraint::Length(1),
        ]
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    render_header(f, chunks[0], state);

    match state.screen {
        Screen::Loading => render_loading(f, chunks[1], state),
        Screen::AppList | Screen::Confirm | Screen::Running | Screen::Done => {
            render_table(f, chunks[1], state)
        }
    }

    if show_output_panel {
        render_output_panel(f, chunks[2], state);
        render_options(f, chunks[3], state);
        render_status_bar(f, chunks[4], state);
    } else {
        render_options(f, chunks[2], state);
        render_status_bar(f, chunks[3], state);
    }

    if state.screen == Screen::Confirm {
        render_confirm_modal(f, area, state);
    }
    if state.screen == Screen::Done {
        render_done_modal(f, area, state);
    }
    if state.help_visible {
        render_help_modal(f, area);
    }
    if state.details_visible {
        render_details_modal(f, area, state);
    }
    if let Some(chooser) = &state.chooser {
        render_chooser_modal(f, area, state, chooser);
    }
}

fn render_header(f: &mut Frame, area: Rect, state: &AppState) {
    let title = match state.screen {
        Screen::Loading => "Loading…",
        Screen::AppList => "Apps",
        Screen::Confirm => "Confirm",
        Screen::Running => "Running",
        Screen::Done => "Done",
    };
    let total = state.apps.len();
    let replaceable = state.apps.iter().filter(|a| a.replaceable()).count();
    let selected = state.selected_count();

    let line = Line::from(vec![
        Span::styled(
            "  convertToHomeBrew  ",
            Style::default().fg(Color::Black).bg(Color::Cyan).bold(),
        ),
        Span::raw("  "),
        Span::styled(title, Style::default().fg(Color::White).bold()),
        Span::raw("   "),
        Span::styled(format!("{total} apps"), Style::default().fg(Color::DarkGray)),
        Span::raw("  · "),
        Span::styled(
            format!("{replaceable} brewable"),
            Style::default().fg(Color::Green),
        ),
        Span::raw("  · "),
        Span::styled(
            format!("{selected} selected"),
            Style::default().fg(Color::Yellow),
        ),
    ]);

    let block = Block::default()
        .borders(Borders::BOTTOM)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray));
    let para = Paragraph::new(line).block(block);
    f.render_widget(para, area);
}

fn render_loading(f: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Initialising ");
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "🍺  Preparing migration…",
            Style::default().fg(Color::Cyan).bold(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            &state.loading_message,
            Style::default().fg(Color::White),
        )),
    ];
    if let Some(err) = &state.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.clone(),
            Style::default().fg(Color::Red),
        )));
    }
    let para = Paragraph::new(lines).alignment(Alignment::Center);
    f.render_widget(para, inner);
}

fn render_table(f: &mut Frame, area: Rect, state: &AppState) {
    let visible = state.visible_indices();

    let header_cells = ["", "App", "Version", "Brew", "Status"]
        .iter()
        .map(|h| {
            Cell::from(*h).style(
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )
        });
    let header = Row::new(header_cells).height(1);

    // Approximate the status column width so we can truncate long failure
    // messages instead of letting them spill past the table edge. Mirrors the
    // widths array below.
    let inner_width = area.width.saturating_sub(2);
    let fixed = 3u16 + 10 + 3 /* gutters */;
    let dynamic = inner_width.saturating_sub(fixed);
    let status_col_width = dynamic.saturating_mul(40) / 100;
    let status_col_width = status_col_width.max(20) as usize;

    let rows: Vec<Row> = visible
        .iter()
        .map(|&i| {
            let app = &state.apps[i];
            let check = if app.selected {
                Span::styled("[x]", Style::default().fg(Color::Cyan).bold())
            } else if app.needs_choice() {
                Span::styled("[?]", Style::default().fg(Color::Yellow).bold())
            } else if app.replaceable() {
                Span::styled("[ ]", Style::default().fg(Color::DarkGray))
            } else {
                Span::styled(" - ", Style::default().fg(Color::DarkGray))
            };
            let name_style = if app.replaceable() || app.needs_choice() {
                Style::default().fg(Color::White)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let version = app.version.clone().unwrap_or_default();

            let brew_cell = match &app.brew {
                BrewMatch::Available(m) => brew_badge(m, false),
                BrewMatch::UserPicked { chosen, .. } => {
                    let mut line = brew_badge(chosen, false);
                    line.spans.push(Span::styled(
                        " *picked",
                        Style::default().fg(Color::Cyan),
                    ));
                    line
                }
                BrewMatch::AlreadyManaged(m) => Line::from(Span::styled(
                    format!("⌂ {}", m.token),
                    Style::default().fg(Color::Blue),
                )),
                BrewMatch::NeedsChoice(ms) => {
                    let plausible = ms.iter().filter(|m| m.confidence != Confidence::Conflicting).count();
                    let total = ms.len();
                    let text = if plausible > 0 {
                        format!("? {plausible} candidate(s) — press → to choose")
                    } else {
                        format!("⚠ {total} match(es) but bundle IDs disagree — press → to inspect")
                    };
                    let color = if plausible > 0 { Color::Yellow } else { Color::Red };
                    Line::from(Span::styled(text, Style::default().fg(color).bold()))
                }
                BrewMatch::NotInBrew => {
                    Line::from(Span::styled("—", Style::default().fg(Color::DarkGray)))
                }
            };

            let status = render_job_status(
                &app.status,
                app.status_detail.as_deref(),
                status_col_width,
            );

            Row::new(vec![
                Cell::from(check),
                Cell::from(Span::styled(app.display_name.clone(), name_style)),
                Cell::from(Span::styled(version, Style::default().fg(Color::DarkGray))),
                Cell::from(brew_cell),
                Cell::from(status),
            ])
            .height(1)
        })
        .collect();

    let widths = [
        Constraint::Length(3),
        Constraint::Percentage(35),
        Constraint::Length(10),
        Constraint::Percentage(25),
        Constraint::Percentage(40),
    ];

    let title = match state.filter {
        Filter::Replaceable => " Apps  (filter: replaceable)  press [f] to show all ",
        Filter::All => " Apps  (filter: all)  press [f] to show only replaceable ",
    };

    let table = Table::new(rows, widths)
        .header(header)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::DarkGray))
                .title(title),
        )
        .row_highlight_style(
            Style::default()
                .bg(Color::Rgb(40, 40, 70))
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");

    let mut ts = state.table_state.clone();
    f.render_stateful_widget(table, area, &mut ts);
}

fn brew_badge(m: &MatchInfo, _detail: bool) -> Line<'static> {
    let (icon, color) = match m.confidence {
        Confidence::Verified => ("✓", Color::Green),
        Confidence::Likely => ("≈", Color::Green),
        Confidence::Unverified => ("?", Color::Yellow),
        Confidence::Conflicting => ("⚠", Color::Red),
    };
    let label = match m.confidence {
        Confidence::Verified => "verified",
        Confidence::Likely => "likely",
        Confidence::Unverified => "unverified",
        Confidence::Conflicting => "wrong",
    };
    let mut spans = vec![
        Span::styled(format!("{icon} "), Style::default().fg(color).bold()),
        Span::styled(m.token.clone(), Style::default().fg(color).bold()),
        Span::styled(
            format!("  ({label})"),
            Style::default().fg(Color::DarkGray),
        ),
    ];
    if !m.alternatives.is_empty() {
        spans.push(Span::styled(
            format!("  +{}", m.alternatives.len()),
            Style::default().fg(Color::Cyan),
        ));
    }
    Line::from(spans)
}

fn render_job_status(
    status: &JobStatus,
    detail: Option<&str>,
    max_width: usize,
) -> Line<'static> {
    let (icon, text, color) = match status {
        JobStatus::Idle => ("", "".to_string(), Color::DarkGray),
        JobStatus::Queued => ("⏳", "queued".to_string(), Color::DarkGray),
        JobStatus::BackingUp => ("💾", "backing up settings".to_string(), Color::Yellow),
        JobStatus::Quitting => ("◐", "quitting app".to_string(), Color::Yellow),
        JobStatus::Trashing => ("🗑", "moving to Trash".to_string(), Color::Yellow),
        JobStatus::Installing => ("⬇", "brew install".to_string(), Color::Yellow),
        JobStatus::Done => ("✓", "done".to_string(), Color::Green),
        JobStatus::Failed(e) => ("✗", format!("failed: {e}"), Color::Red),
        JobStatus::Skipped(e) => ("·", format!("skipped: {e}"), Color::DarkGray),
    };

    // Build the unstyled string first, truncate, then split back into spans
    // so the icon retains its colour and a trailing ellipsis signals more.
    let icon_part = if icon.is_empty() {
        String::new()
    } else {
        format!("{icon} ")
    };
    let detail_part = match detail {
        Some(d) if !d.is_empty() => format!(" ({d})"),
        _ => String::new(),
    };

    let icon_len = icon_part.chars().count();
    let body_budget = max_width.saturating_sub(icon_len + 1); // 1 for ellipsis safety
    let body_full = format!("{text}{detail_part}");
    let (body, truncated) = if body_full.chars().count() > body_budget {
        let mut s: String = body_full.chars().take(body_budget.saturating_sub(1)).collect();
        s.push('…');
        (s, true)
    } else {
        (body_full, false)
    };

    let mut spans = Vec::new();
    if !icon_part.is_empty() {
        spans.push(Span::styled(icon_part, Style::default().fg(color)));
    }
    spans.push(Span::styled(body, Style::default().fg(color)));
    if truncated {
        spans.push(Span::styled(
            "  [d]",
            Style::default().fg(Color::Cyan).bold(),
        ));
    }
    Line::from(spans)
}

fn render_output_panel(f: &mut Frame, area: Rect, state: &AppState) {
    let pinned_app = state
        .pinned_output_index
        .and_then(|i| state.apps.get(i).map(|a| (i, a)));
    let title = if let Some((_, app)) = pinned_app {
        format!(
            " ⚠ Output (pinned to FAILED job: {})  press 'p' to unpin ",
            app.display_name
        )
    } else {
        match state.running_index.and_then(|i| state.apps.get(i)) {
            Some(app) => format!(" Output — {}  (o to hide) ", app.display_name),
            None => " Output  (o to hide) ".to_string(),
        }
    };
    let border_color = if pinned_app.is_some() {
        Color::Red
    } else {
        Color::DarkGray
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let visible_rows = inner.height as usize;
    if visible_rows == 0 {
        return;
    }

    // Filter to pinned job's lines if pinned, otherwise show everything.
    let filter_idx: Option<usize> = state.pinned_output_index;
    let lines: Vec<Line<'static>> = state
        .output_lines
        .iter()
        .filter(|(idx, _)| filter_idx.is_none_or(|p| *idx == p))
        .rev()
        .take(visible_rows)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|(_, line)| {
            let style = if line.contains("==>") {
                Style::default().fg(Color::Cyan).bold()
            } else if line.to_lowercase().starts_with("error") {
                Style::default().fg(Color::Red).bold()
            } else if line.to_lowercase().contains("warning") {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::White)
            };
            Line::from(Span::styled(line.clone(), style))
        })
        .collect();

    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    f.render_widget(para, inner);
}

fn render_options(f: &mut Frame, area: Rect, state: &AppState) {
    let on = Style::default().fg(Color::Green).bold();
    let off = Style::default().fg(Color::DarkGray);
    let label = |b: bool, txt: &str| {
        if b {
            Span::styled(format!("[✓] {txt}"), on)
        } else {
            Span::styled(format!("[ ] {txt}"), off)
        }
    };

    let l1 = Line::from(vec![
        Span::styled(" Options:  ", Style::default().fg(Color::White).bold()),
        label(state.options.backup, "Backup ~/Library prefs (b)"),
        Span::raw("    "),
        label(state.options.zip_backups, "Zip backups into one archive (z)"),
        Span::raw("    "),
        label(state.options.show_output, "Show brew output (o)"),
    ]);
    let l2 = Line::from(vec![
        Span::styled(" Filter:   ", Style::default().fg(Color::White).bold()),
        Span::styled(
            match state.filter {
                Filter::Replaceable => "showing replaceable only",
                Filter::All => "showing all apps",
            },
            Style::default().fg(Color::Cyan),
        ),
        Span::raw("    "),
        Span::styled("(f) toggle", Style::default().fg(Color::DarkGray)),
    ]);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Settings ");
    let para = Paragraph::new(vec![l1, l2]).block(block);
    f.render_widget(para, area);
}

fn render_status_bar(f: &mut Frame, area: Rect, state: &AppState) {
    let keys = match state.screen {
        Screen::Loading => " q quit ",
        Screen::AppList => " ↑↓/jk move  Space sel  →/Enter choose  c clear  a all  n none  d details  f filter  b backup  z zip  o output  g GO  r rescan  ? help  q quit ",
        Screen::Confirm => " y/Enter confirm   n/Esc cancel ",
        Screen::Running => " (working — Ctrl+C to abort)   o toggle output   p unpin ",
        Screen::Done => " r rescan   p unpin output   q quit ",
    };
    let msg = if !state.status_message.is_empty() {
        format!("  {}", state.status_message)
    } else {
        String::new()
    };
    let line = Line::from(vec![
        Span::styled(
            keys,
            Style::default().fg(Color::Black).bg(Color::White).bold(),
        ),
        Span::styled(msg, Style::default().fg(Color::Yellow)),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

fn render_confirm_modal(f: &mut Frame, area: Rect, state: &AppState) {
    let popup = centered_rect(70, 60, area);
    f.render_widget(Clear, popup);
    let selected: Vec<&crate::app::AppEntry> =
        state.apps.iter().filter(|a| a.selected).collect();

    let mut lines = vec![
        Line::from(Span::styled(
            "Ready to migrate the following apps to Homebrew:",
            Style::default().fg(Color::White).bold(),
        )),
        Line::from(""),
    ];
    for a in &selected {
        if let Some(t) = a.cask_token() {
            let conf_label = match &a.brew {
                BrewMatch::Available(m) => match m.confidence {
                    Confidence::Verified => "verified",
                    Confidence::Likely => "likely",
                    Confidence::Unverified => "unverified",
                    Confidence::Conflicting => "wrong",
                },
                _ => "",
            };
            let conf_color = match &a.brew {
                BrewMatch::Available(m) => match m.confidence {
                    Confidence::Verified | Confidence::Likely => Color::Green,
                    Confidence::Unverified => Color::Yellow,
                    Confidence::Conflicting => Color::Red,
                },
                _ => Color::Gray,
            };
            lines.push(Line::from(vec![
                Span::styled("  • ", Style::default().fg(Color::Cyan)),
                Span::styled(a.display_name.clone(), Style::default().fg(Color::White).bold()),
                Span::raw("  →  "),
                Span::styled(format!("brew install --cask {t}"), Style::default().fg(Color::Green)),
                Span::raw("  "),
                Span::styled(format!("[{conf_label}]"), Style::default().fg(conf_color)),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Backup prefs:    ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            if state.options.backup { "yes" } else { "no" },
            Style::default().fg(if state.options.backup { Color::Green } else { Color::Red }),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Zip backups:     ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            if state.options.zip_backups { "yes" } else { "no" },
            Style::default().fg(if state.options.zip_backups { Color::Green } else { Color::Red }),
        ),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Settings in ~/Library will NOT be deleted; only the .app bundle is trashed.",
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" [y/Enter] ", Style::default().fg(Color::Black).bg(Color::Green).bold()),
        Span::raw(" go    "),
        Span::styled(" [n/Esc] ", Style::default().fg(Color::Black).bg(Color::Red).bold()),
        Span::raw(" cancel"),
    ]));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Color::Cyan))
        .title(" Confirm ");
    let para = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
    f.render_widget(para, popup);
}

fn render_done_modal(f: &mut Frame, area: Rect, state: &AppState) {
    let popup = centered_rect(75, 60, area);
    f.render_widget(Clear, popup);

    let done = state
        .apps
        .iter()
        .filter(|a| matches!(a.status, JobStatus::Done))
        .count();
    let failures: Vec<&AppEntry> = state
        .apps
        .iter()
        .filter(|a| matches!(a.status, JobStatus::Failed(_)))
        .collect();
    let skips: Vec<&AppEntry> = state
        .apps
        .iter()
        .filter(|a| matches!(a.status, JobStatus::Skipped(_)))
        .collect();

    let title_color = if !failures.is_empty() {
        Color::Yellow
    } else {
        Color::Green
    };
    let title = if !failures.is_empty() {
        "Migration finished with errors."
    } else {
        "Migration finished."
    };

    let mut lines = vec![
        Line::from(Span::styled(
            title,
            Style::default().fg(title_color).bold(),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("✓ ", Style::default().fg(Color::Green)),
            Span::raw(format!("{done} replaced")),
            Span::raw("    "),
            Span::styled("✗ ", Style::default().fg(Color::Red)),
            Span::raw(format!("{} failed", failures.len())),
            Span::raw("    "),
            Span::styled("· ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!("{} skipped", skips.len())),
        ]),
        Line::from(""),
    ];

    if !failures.is_empty() {
        lines.push(Line::from(Span::styled(
            "Failures:",
            Style::default().fg(Color::Red).bold(),
        )));
        for app in &failures {
            let err = match &app.status {
                JobStatus::Failed(e) => e.clone(),
                _ => String::new(),
            };
            lines.push(Line::from(vec![
                Span::styled("  ✗ ", Style::default().fg(Color::Red)),
                Span::styled(app.display_name.clone(), Style::default().fg(Color::White).bold()),
            ]));
            lines.push(Line::from(vec![
                Span::raw("      "),
                Span::styled(err, Style::default().fg(Color::Red)),
            ]));
            if let Some(d) = &app.status_detail {
                lines.push(Line::from(vec![
                    Span::raw("      "),
                    Span::styled(d.clone(), Style::default().fg(Color::DarkGray)),
                ]));
            }
        }
        lines.push(Line::from(""));
    }

    if !skips.is_empty() {
        lines.push(Line::from(Span::styled(
            "Skipped:",
            Style::default().fg(Color::DarkGray).bold(),
        )));
        for app in &skips {
            let why = match &app.status {
                JobStatus::Skipped(e) => e.clone(),
                _ => String::new(),
            };
            lines.push(Line::from(vec![
                Span::styled("  · ", Style::default().fg(Color::DarkGray)),
                Span::styled(app.display_name.clone(), Style::default().fg(Color::White)),
                Span::styled(format!(" — {why}"), Style::default().fg(Color::DarkGray)),
            ]));
            if let Some(d) = &app.status_detail {
                lines.push(Line::from(vec![
                    Span::raw("      "),
                    Span::styled(d.clone(), Style::default().fg(Color::DarkGray)),
                ]));
            }
        }
        lines.push(Line::from(""));
    }

    if let Some(p) = &state.backup_archive {
        lines.push(Line::from(vec![
            Span::styled("Backup: ", Style::default().fg(Color::DarkGray)),
            Span::styled(p.display().to_string(), Style::default().fg(Color::Cyan)),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            "No backup archive (option was off or nothing to back up).",
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Old apps are in your Trash. Empty it once you've verified.",
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" [r] ", Style::default().fg(Color::Black).bg(Color::Cyan).bold()),
        Span::raw(" rescan   "),
        Span::styled(" [q] ", Style::default().fg(Color::Black).bg(Color::White).bold()),
        Span::raw(" quit   "),
        Span::styled(" [p] ", Style::default().fg(Color::Black).bg(Color::Yellow).bold()),
        Span::raw(" unpin output"),
    ]));

    let border_color = if !failures.is_empty() {
        Color::Yellow
    } else {
        Color::Green
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(border_color))
        .title(" Done ");
    let para = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
    f.render_widget(para, popup);
}

fn render_details_modal(f: &mut Frame, area: Rect, state: &AppState) {
    let popup = centered_rect(75, 70, area);
    f.render_widget(Clear, popup);
    let Some(idx) = state.current_app_index() else {
        return;
    };
    let app = &state.apps[idx];

    let mut lines = vec![
        Line::from(Span::styled(
            app.display_name.clone(),
            Style::default().fg(Color::White).bold(),
        )),
        Line::from(Span::styled(
            app.path.display().to_string(),
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(""),
    ];

    let label = |k: &str, v: &str| {
        Line::from(vec![
            Span::styled(format!("  {k:<14}"), Style::default().fg(Color::DarkGray)),
            Span::styled(v.to_string(), Style::default().fg(Color::White)),
        ])
    };
    lines.push(label("Bundle ID:", app.bundle_id.as_deref().unwrap_or("(none)")));
    lines.push(label("Version:", app.version.as_deref().unwrap_or("(none)")));

    // Show the full status (especially useful for long failure messages that
    // got truncated in the table).
    let (status_label, status_color) = match &app.status {
        JobStatus::Idle => (None, Color::DarkGray),
        JobStatus::Queued => (Some("queued".to_string()), Color::DarkGray),
        JobStatus::BackingUp => (Some("backing up settings".into()), Color::Yellow),
        JobStatus::Quitting => (Some("quitting app".into()), Color::Yellow),
        JobStatus::Trashing => (Some("moving to Trash".into()), Color::Yellow),
        JobStatus::Installing => (Some("brew install".into()), Color::Yellow),
        JobStatus::Done => (Some("done".into()), Color::Green),
        JobStatus::Failed(e) => (Some(format!("FAILED: {e}")), Color::Red),
        JobStatus::Skipped(e) => (Some(format!("skipped: {e}")), Color::DarkGray),
    };
    if let Some(s) = status_label {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("  Status:        ", Style::default().fg(Color::DarkGray)),
            Span::styled(s, Style::default().fg(status_color).bold()),
        ]));
        if let Some(d) = &app.status_detail {
            lines.push(Line::from(vec![
                Span::styled("  Detail:        ", Style::default().fg(Color::DarkGray)),
                Span::styled(d.clone(), Style::default().fg(Color::White)),
            ]));
        }
    }
    lines.push(Line::from(""));

    let matches: Vec<&MatchInfo> = match &app.brew {
        BrewMatch::Available(m) | BrewMatch::AlreadyManaged(m) => vec![m],
        BrewMatch::UserPicked { chosen, rejected } => {
            let mut v = vec![chosen];
            v.extend(rejected.iter());
            v
        }
        BrewMatch::NeedsChoice(ms) => ms.iter().collect(),
        BrewMatch::NotInBrew => vec![],
    };

    if matches.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No Homebrew cask matches this app.",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        let header = match &app.brew {
            BrewMatch::NeedsChoice(_) => Span::styled(
                "  Press → on this row to open the chooser and pick a cask.",
                Style::default().fg(Color::Yellow).bold(),
            ),
            BrewMatch::UserPicked { .. } => Span::styled(
                "  You picked this cask. Press 'c' on the row to clear and re-choose.",
                Style::default().fg(Color::Cyan).bold(),
            ),
            _ => Span::styled(
                "  Cask details:",
                Style::default().fg(Color::Cyan).bold(),
            ),
        };
        lines.push(Line::from(header));
        lines.push(Line::from(""));

        for m in &matches {
            let conf_color = match m.confidence {
                Confidence::Verified | Confidence::Likely => Color::Green,
                Confidence::Unverified => Color::Yellow,
                Confidence::Conflicting => Color::Red,
            };
            lines.push(Line::from(vec![
                Span::styled("  • ", Style::default().fg(Color::Cyan)),
                Span::styled(
                    m.token.clone(),
                    Style::default().fg(Color::White).bold(),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("[{:?}]", m.confidence),
                    Style::default().fg(conf_color),
                ),
            ]));
            if let Some(d) = &m.display_name {
                lines.push(label("    name:", d));
            }
            if let Some(d) = &m.desc {
                lines.push(label("    desc:", d));
            }
            if let Some(h) = &m.homepage {
                lines.push(label("    home:", h));
            }
            if !m.cask_bundle_ids.is_empty() {
                lines.push(label(
                    "    bundles:",
                    &m.cask_bundle_ids.join(", "),
                ));
            }
            lines.push(label("    cmd:", &format!("brew install --cask {}", m.token)));
            if !m.alternatives.is_empty() {
                lines.push(Line::from(""));
                lines.push(label("    alts:", "(release-channel variants of the same product)"));
                for alt in &m.alternatives {
                    lines.push(label(
                        "       →",
                        &format!("brew install --cask {alt}"),
                    ));
                }
            }
            lines.push(Line::from(""));
        }
    }

    lines.push(Line::from(Span::styled(
        "Press d/Esc/Enter to close",
        Style::default().fg(Color::DarkGray),
    )));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Color::Cyan))
        .title(" Details ");
    let para = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
    f.render_widget(para, popup);
}

fn render_chooser_modal(f: &mut Frame, area: Rect, state: &AppState, chooser: &ChooserState) {
    let popup = centered_rect(80, 75, area);
    f.render_widget(Clear, popup);

    let Some(app) = state.apps.get(chooser.app_index) else {
        return;
    };
    let candidates: &[MatchInfo] = match &app.brew {
        BrewMatch::NeedsChoice(c) => c,
        _ => return,
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                "Choose a cask for ",
                Style::default().fg(Color::White).bold(),
            ),
            Span::styled(
                app.display_name.clone(),
                Style::default().fg(Color::Cyan).bold(),
            ),
        ]),
        Line::from(vec![
            Span::styled("  path:      ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                app.path.display().to_string(),
                Style::default().fg(Color::White),
            ),
        ]),
        Line::from(vec![
            Span::styled("  bundle ID: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                app.bundle_id.clone().unwrap_or_else(|| "(none)".into()),
                Style::default().fg(Color::White),
            ),
        ]),
        Line::from(vec![
            Span::styled("  version:   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                app.version.clone().unwrap_or_else(|| "(none)".into()),
                Style::default().fg(Color::White),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Candidates:",
            Style::default().fg(Color::Cyan).bold(),
        )),
        Line::from(""),
    ];

    for (i, m) in candidates.iter().enumerate() {
        let is_cursor = i == chooser.cursor;
        let (icon, color, label) = match m.confidence {
            Confidence::Verified => ("✓", Color::Green, "verified"),
            Confidence::Likely => ("≈", Color::Green, "likely (vendor domain)"),
            Confidence::Unverified => ("?", Color::Yellow, "unverified (no bundle IDs)"),
            Confidence::Conflicting => ("⚠", Color::Red, "conflicting (NOT pickable)"),
        };
        let cursor_marker = if is_cursor {
            Span::styled("▶ ", Style::default().fg(Color::Cyan).bold())
        } else {
            Span::raw("  ")
        };
        let token_style = if is_cursor {
            Style::default()
                .fg(color)
                .bg(Color::Rgb(40, 40, 70))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(color).bold()
        };
        lines.push(Line::from(vec![
            cursor_marker,
            Span::styled(format!("{icon} "), Style::default().fg(color).bold()),
            Span::styled(m.token.clone(), token_style),
            Span::styled(
                format!("  ({label})"),
                Style::default().fg(Color::DarkGray),
            ),
        ]));
        if let Some(d) = &m.display_name {
            lines.push(detail_line("name:", d));
        }
        if let Some(d) = &m.desc {
            lines.push(detail_line("desc:", d));
        }
        if let Some(h) = &m.homepage {
            lines.push(detail_line("home:", h));
        }
        if !m.cask_bundle_ids.is_empty() {
            lines.push(detail_line(
                "bundles:",
                &m.cask_bundle_ids.join(", "),
            ));
        }
        lines.push(Line::from(""));
    }

    lines.push(Line::from(vec![
        Span::styled(" [↑↓/jk] ", Style::default().fg(Color::Black).bg(Color::White).bold()),
        Span::raw(" move   "),
        Span::styled(" [Enter] ", Style::default().fg(Color::Black).bg(Color::Green).bold()),
        Span::raw(" pick   "),
        Span::styled(" [Esc] ", Style::default().fg(Color::Black).bg(Color::Red).bold()),
        Span::raw(" cancel"),
    ]));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Color::Yellow))
        .title(" Choose cask ");
    let para = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
    f.render_widget(para, popup);
}

fn detail_line(key: &str, val: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("      {key:<9}"),
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(val.to_string(), Style::default().fg(Color::White)),
    ])
}

fn render_help_modal(f: &mut Frame, area: Rect) {
    let popup = centered_rect(60, 60, area);
    f.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled("Keys", Style::default().bold().fg(Color::Cyan))),
        Line::from(""),
        Line::from("  ↑/↓ or j/k     move cursor"),
        Line::from("  PgUp/PgDn      page"),
        Line::from("  Home/End       jump to top/bottom"),
        Line::from("  Space          toggle selection (on already-resolved rows)"),
        Line::from("  Enter / →      open chooser on [?] rows; toggle on [ ]/[x]"),
        Line::from("  c              clear a previous chooser pick"),
        Line::from("  a / n          select all / none (replaceable apps)"),
        Line::from("  f              toggle filter (replaceable / all)"),
        Line::from("  b              toggle backup option"),
        Line::from("  z              toggle zip-backups option"),
        Line::from("  o              toggle live brew install output panel"),
        Line::from("  p              unpin output panel from a failed job"),
        Line::from("  g              GO — start replacing selected apps"),
        Line::from("  d              show full details for the highlighted app"),
        Line::from("  r              re-scan apps"),
        Line::from("  ?              this help"),
        Line::from("  q / Esc        quit"),
        Line::from(""),
        Line::from(Span::styled(
            "Press any key to close",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Color::Cyan))
        .title(" Help ");
    let para = Paragraph::new(lines).block(block);
    f.render_widget(para, popup);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

#[allow(dead_code)]
fn _gauge_widget(label: &str, ratio: f64) -> Gauge<'_> {
    Gauge::default()
        .block(Block::default().borders(Borders::ALL).title(label.to_string()))
        .gauge_style(Style::default().fg(Color::Cyan))
        .ratio(ratio.clamp(0.0, 1.0))
}
