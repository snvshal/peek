use crossterm::event::{self, Event, KeyCode};
use std::time::Duration;

pub enum Action {
    Up,
    Down,
    Open,
    ParentDir,
    Edit,
    Quit,
    Back,
    None,
}

pub fn poll_action(timeout: Duration) -> std::io::Result<Action> {
    if !event::poll(timeout)? {
        return Ok(Action::None);
    }

    match event::read()? {
        Event::Key(key) => match key.code {
            KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
            KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
            KeyCode::Enter | KeyCode::Char('l') => Ok(Action::Open),
            KeyCode::Backspace | KeyCode::Char('h') => Ok(Action::ParentDir),
            KeyCode::Char('e') => Ok(Action::Edit),
            KeyCode::Char('q') => Ok(Action::Quit),
            KeyCode::Esc => Ok(Action::Back),
            _ => Ok(Action::None),
        },
        Event::Resize(_, _) => Ok(Action::None),
        _ => Ok(Action::None),
    }
}
