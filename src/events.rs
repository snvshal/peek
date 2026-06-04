use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use std::time::Duration;

use crate::state::{Mode, SearchMode};

pub enum Action {
    Up,
    Down,
    Open,
    ParentDir,
    Edit,
    Quit,
    Back,
    Cancel,
    Char(char),
    ActivateSearch,
    RepoSearch,
    ToggleCaseSensitive,
    ToggleWholeWord,
    GitMode,
    ExitMode,
    None,
}

pub fn poll_action(
    timeout: Duration,
    mode: Mode,
    search_mode: SearchMode,
) -> std::io::Result<Action> {
    if !event::poll(timeout)? {
        return Ok(Action::None);
    }

    match event::read()? {
        Event::Key(key) => {
            if search_mode != SearchMode::Off {
                return match key.code {
                    KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::ALT) => match c {
                        'c' => Ok(Action::ToggleCaseSensitive),
                        'w' => Ok(Action::ToggleWholeWord),
                        _ => Ok(Action::None),
                    },
                    KeyCode::Char(c) => Ok(Action::Char(c)),
                    KeyCode::Backspace => Ok(Action::Back),
                    KeyCode::Enter => Ok(Action::Open),
                    KeyCode::Esc => Ok(Action::Cancel),
                    KeyCode::Up => Ok(Action::Up),
                    KeyCode::Down => Ok(Action::Down),
                    _ => Ok(Action::None),
                };
            }

            match mode {
                Mode::View => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
                    KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
                    KeyCode::Char('/') => Ok(Action::ActivateSearch),
                    KeyCode::Char('e') => Ok(Action::Edit),
                    KeyCode::Char('g') => Ok(Action::GitMode),
                    KeyCode::Char('q') => Ok(Action::Quit),
                    KeyCode::Esc => Ok(Action::ExitMode),
                    _ => Ok(Action::None),
                },
                Mode::Browse => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
                    KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
                    KeyCode::Enter | KeyCode::Char('l') => Ok(Action::Open),
                    KeyCode::Char('e') => Ok(Action::Edit),
                    KeyCode::Char('q') => Ok(Action::Quit),
                    KeyCode::Esc => Ok(Action::ParentDir),
                    KeyCode::Char('f') => Ok(Action::ActivateSearch),
                    KeyCode::Char('/') => Ok(Action::RepoSearch),
                    KeyCode::Char('g') => Ok(Action::GitMode),
                    _ => Ok(Action::None),
                },
                Mode::GitStatus => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
                    KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
                    KeyCode::Enter | KeyCode::Char('l') => Ok(Action::Open),
                    KeyCode::Char('g') => Ok(Action::ExitMode),
                    KeyCode::Char('q') => Ok(Action::Quit),
                    _ => Ok(Action::None),
                },
            }
        }
        Event::Resize(_, _) => Ok(Action::None),
        _ => Ok(Action::None),
    }
}
