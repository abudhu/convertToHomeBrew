use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::app::{AppState, JumpTarget, Screen};

pub enum EventOutcome {
    Continue,
    Quit,
}

pub fn handle_key(state: &mut AppState, key: KeyEvent) -> EventOutcome {
    if key.kind == KeyEventKind::Release {
        return EventOutcome::Continue;
    }

    if state.help_visible {
        match key.code {
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') => state.help_visible = false,
            _ => {}
        }
        return EventOutcome::Continue;
    }

    if state.details_visible {
        match key.code {
            KeyCode::Esc | KeyCode::Char('d') | KeyCode::Char('q') | KeyCode::Enter => {
                state.details_visible = false;
            }
            _ => {}
        }
        return EventOutcome::Continue;
    }

    if state.chooser.is_some() {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => state.close_chooser(),
            KeyCode::Down | KeyCode::Char('j') => state.chooser_move(1),
            KeyCode::Up | KeyCode::Char('k') => state.chooser_move(-1),
            KeyCode::Enter | KeyCode::Char(' ') => state.chooser_confirm(),
            _ => {}
        }
        return EventOutcome::Continue;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return EventOutcome::Quit;
    }

    match state.screen {
        Screen::Loading => match key.code {
            KeyCode::Char('q') | KeyCode::Esc => EventOutcome::Quit,
            _ => EventOutcome::Continue,
        },

        Screen::AppList => {
            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => return EventOutcome::Quit,
                KeyCode::Down | KeyCode::Char('j') => state.move_cursor(1),
                KeyCode::Up | KeyCode::Char('k') => state.move_cursor(-1),
                KeyCode::PageDown => state.move_cursor(10),
                KeyCode::PageUp => state.move_cursor(-10),
                KeyCode::Home | KeyCode::Char('g') if key.modifiers == KeyModifiers::NONE => {
                    if matches!(key.code, KeyCode::Home) {
                        state.jump_to(JumpTarget::Top)
                    } else {
                        state.confirm_run();
                    }
                }
                KeyCode::End | KeyCode::Char('G') => state.jump_to(JumpTarget::Bottom),
                KeyCode::Char(' ') => state.toggle_selection(),
                KeyCode::Enter | KeyCode::Right => state.activate_current(),
                KeyCode::Char('c') => state.clear_current_pick(),
                KeyCode::Char('a') => state.select_all(),
                KeyCode::Char('n') => state.select_none(),
                KeyCode::Char('f') => state.toggle_filter(),
                KeyCode::Char('b') => state.options.backup = !state.options.backup,
                KeyCode::Char('z') => state.options.zip_backups = !state.options.zip_backups,
                KeyCode::Char('o') => state.options.show_output = !state.options.show_output,
                KeyCode::Char('r') => state.start_loading(),
                KeyCode::Char('d') => state.details_visible = true,
                KeyCode::Char('?') => state.help_visible = true,
                _ => {}
            }
            EventOutcome::Continue
        }

        Screen::Confirm => {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => state.start_run(),
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                    state.cancel_confirm()
                }
                _ => {}
            }
            EventOutcome::Continue
        }

        Screen::Running => {
            // Allow toggling the output panel and unpinning failed-job pin
            // even while jobs are running.
            match key.code {
                KeyCode::Char('o') => state.options.show_output = !state.options.show_output,
                KeyCode::Char('p') => state.pinned_output_index = None,
                _ => {}
            }
            EventOutcome::Continue
        }

        Screen::Done => match key.code {
            KeyCode::Char('q') | KeyCode::Esc | KeyCode::Enter => EventOutcome::Quit,
            KeyCode::Char('p') => {
                state.pinned_output_index = None;
                EventOutcome::Continue
            }
            KeyCode::Char('r') => {
                state.start_loading();
                EventOutcome::Continue
            }
            _ => EventOutcome::Continue,
        },
    }
}
