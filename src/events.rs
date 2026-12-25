use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::time::Duration;

use crate::state::{Mode, PromptMode, SearchMode};

pub enum Action {
    Up,
    Down,
    FastUp,
    FastDown,
    GoToLine,
    NewFile,
    NewDir,
    Rename,
    DeleteEntry,
    ToggleActionMenu,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    WordLeft,
    WordRight,
    Open,
    ParentDir,
    Edit,
    ExternalEdit,
    Save,
    Undo,
    Redo,
    Tab,
    Delete,
    Quit,
    Back,
    Cancel,
    Char(char),
    ActivateSearch,
    RepoSearch,
    ToggleCaseSensitive,
    ToggleWholeWord,
    ToggleWrap,
    ToggleHidden,
    ToggleExpand,
    ToggleSpace,
    CollapseOrParent,
    GitMode,
    GitToggleStage,
    GitCommit,
    GitLog,
    ExitMode,
    None,
}

pub fn poll_action(
    timeout: Duration,
    mode: Mode,
    search_mode: SearchMode,
    goto_line_active: bool,
    prompt_mode: PromptMode,
) -> std::io::Result<Action> {
    if !event::poll(timeout)? {
        return Ok(Action::None);
    }

    match event::read()? {
        Event::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return Ok(Action::None);
            }
            if prompt_mode == PromptMode::Actions {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let alt = key.modifiers.contains(KeyModifiers::ALT);
                return match key.code {
                    KeyCode::Char('e') if !ctrl && !alt => Ok(Action::Edit),
                    KeyCode::Char('E') if !ctrl && !alt => Ok(Action::ExternalEdit),
                    KeyCode::Char('n') if !ctrl && !alt => Ok(Action::NewFile),
                    KeyCode::Char('N') if !ctrl && !alt => Ok(Action::NewDir),
                    KeyCode::Char('r') if !ctrl && !alt => Ok(Action::Rename),
                    KeyCode::Char('d') if !ctrl && !alt => Ok(Action::DeleteEntry),
                    KeyCode::Enter if ctrl => Ok(Action::Cancel),
                    KeyCode::Enter => Ok(Action::Open),
                    KeyCode::Char('l') if !ctrl && !alt => Ok(Action::Open),
                    KeyCode::Char(' ') if !ctrl && !alt => Ok(Action::ToggleSpace),
                    KeyCode::Char('a') if !ctrl && !alt => Ok(Action::Cancel),
                    KeyCode::Esc => Ok(Action::Cancel),
                    _ => Ok(Action::None),
                };
            }
            if prompt_mode == PromptMode::Confirm {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let alt = key.modifiers.contains(KeyModifiers::ALT);
                return match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') if !ctrl && !alt => Ok(Action::Open),
                    KeyCode::Char('n') | KeyCode::Char('N') if !ctrl && !alt => Ok(Action::Cancel),
                    KeyCode::Esc => Ok(Action::Cancel),
                    _ => Ok(Action::None),
                };
            }
            if prompt_mode == PromptMode::Text {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                return match key.code {
                    KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                        Ok(Action::Char(c))
                    }
                    KeyCode::Backspace => Ok(Action::Back),
                    KeyCode::Delete => Ok(Action::Delete),
                    KeyCode::Left => Ok(Action::Left),
                    KeyCode::Right => Ok(Action::Right),
                    KeyCode::Home => Ok(Action::Home),
                    KeyCode::End => Ok(Action::End),
                    KeyCode::Enter => Ok(Action::Open),
                    KeyCode::Esc => Ok(Action::Cancel),
                    _ => Ok(Action::None),
                };
            }
            if goto_line_active {
                let allow_colon = mode == Mode::Edit;
                return match key.code {
                    KeyCode::Char(c) if c.is_ascii_digit() || (allow_colon && c == ':') => {
                        Ok(Action::Char(c))
                    }
                    KeyCode::Backspace => Ok(Action::Back),
                    KeyCode::Delete => Ok(Action::Delete),
                    KeyCode::Left => Ok(Action::Left),
                    KeyCode::Right => Ok(Action::Right),
                    KeyCode::Home => Ok(Action::Home),
                    KeyCode::End => Ok(Action::End),
                    KeyCode::Enter => Ok(Action::Open),
                    KeyCode::Esc => Ok(Action::Cancel),
                    _ => Ok(Action::None),
                };
            }
            if search_mode != SearchMode::Off {
                return match key.code {
                    KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::ALT) => match c {
                        'c' => Ok(Action::ToggleCaseSensitive),
                        'w' => Ok(Action::ToggleWholeWord),
                        _ => Ok(Action::None),
                    },
                    KeyCode::Char(c) => Ok(Action::Char(c)),
                    KeyCode::Backspace => Ok(Action::Back),
                    KeyCode::Delete => Ok(Action::Delete),
                    KeyCode::Left => Ok(Action::Left),
                    KeyCode::Right => Ok(Action::Right),
                    KeyCode::Home => Ok(Action::Home),
                    KeyCode::End => Ok(Action::End),
                    KeyCode::Enter => Ok(Action::Open),
                    KeyCode::Esc => Ok(Action::Cancel),
                    KeyCode::Up => Ok(Action::Up),
                    KeyCode::Down => Ok(Action::Down),
                    _ => Ok(Action::None),
                };
            }

            match mode {
                Mode::Edit => {
                    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                    match key.code {
                        KeyCode::Char('s') if ctrl => Ok(Action::Save),
                        KeyCode::Char('q') if ctrl => Ok(Action::ExitMode),
                        KeyCode::Char('z') if ctrl => Ok(Action::Undo),
                        KeyCode::Char('y') if ctrl => Ok(Action::Redo),
                        KeyCode::Char('g') if ctrl => Ok(Action::GoToLine),
                        KeyCode::Left if ctrl => Ok(Action::WordLeft),
                        KeyCode::Right if ctrl => Ok(Action::WordRight),
                        KeyCode::Up if ctrl => Ok(Action::FastUp),
                        KeyCode::Down if ctrl => Ok(Action::FastDown),
                        KeyCode::Up => Ok(Action::Up),
                        KeyCode::Down => Ok(Action::Down),
                        KeyCode::Left => Ok(Action::Left),
                        KeyCode::Right => Ok(Action::Right),
                        KeyCode::Home => Ok(Action::Home),
                        KeyCode::End => Ok(Action::End),
                        KeyCode::PageUp => Ok(Action::PageUp),
                        KeyCode::PageDown => Ok(Action::PageDown),
                        KeyCode::Enter => Ok(Action::Open),
                        KeyCode::Tab => Ok(Action::Tab),
                        KeyCode::Backspace => Ok(Action::Back),
                        KeyCode::Delete => Ok(Action::Delete),
                        KeyCode::Esc => Ok(Action::ExitMode),
                        KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                            Ok(Action::Char(c))
                        }
                        _ => Ok(Action::None),
                    }
                }
                Mode::View => {
                    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                    match key.code {
                        KeyCode::Up if ctrl => Ok(Action::FastUp),
                        KeyCode::Down if ctrl => Ok(Action::FastDown),
                        KeyCode::PageUp => Ok(Action::FastUp),
                        KeyCode::PageDown => Ok(Action::FastDown),
                        KeyCode::Char('g') if ctrl => Ok(Action::GoToLine),
                        KeyCode::Char(':') => Ok(Action::GoToLine),
                        KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
                        KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
                        KeyCode::Left | KeyCode::Char('h') => Ok(Action::Left),
                        KeyCode::Right | KeyCode::Char('l') => Ok(Action::Right),
                        KeyCode::Char('w') => Ok(Action::ToggleWrap),
                        KeyCode::Char('/') => Ok(Action::ActivateSearch),
                        KeyCode::Char('e') => Ok(Action::Edit),
                        KeyCode::Char('E') => Ok(Action::ExternalEdit),
                        KeyCode::Char('g') => Ok(Action::GitMode),
                        KeyCode::Esc => Ok(Action::ExitMode),
                        _ => Ok(Action::None),
                    }
                }
                Mode::Browse => {
                    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                    let alt = key.modifiers.contains(KeyModifiers::ALT);
                    match key.code {
                        KeyCode::Up if ctrl => Ok(Action::FastUp),
                        KeyCode::Down if ctrl => Ok(Action::FastDown),
                        KeyCode::PageUp => Ok(Action::FastUp),
                        KeyCode::PageDown => Ok(Action::FastDown),
                        KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
                        KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
                        KeyCode::Enter if ctrl => Ok(Action::ToggleActionMenu),
                        KeyCode::Enter | KeyCode::Char('l') => Ok(Action::Open),
                        KeyCode::Char(' ') if !ctrl && !alt => Ok(Action::ToggleSpace),
                        KeyCode::Right if !ctrl && !alt => Ok(Action::ToggleExpand),
                        KeyCode::Left if !ctrl && !alt => Ok(Action::CollapseOrParent),
                        KeyCode::Char('a') => Ok(Action::ToggleActionMenu),
                        KeyCode::Char('e') => Ok(Action::Edit),
                        KeyCode::Char('E') => Ok(Action::ExternalEdit),
                        KeyCode::Char('n') => Ok(Action::NewFile),
                        KeyCode::Char('N') => Ok(Action::NewDir),
                        KeyCode::Char('r') => Ok(Action::Rename),
                        KeyCode::Char('d') => Ok(Action::DeleteEntry),
                        KeyCode::Char('q') => Ok(Action::Quit),
                        KeyCode::Esc => Ok(Action::ParentDir),
                        KeyCode::Char('f') => Ok(Action::ActivateSearch),
                        KeyCode::Char('/') => Ok(Action::RepoSearch),
                        KeyCode::Char('.') if !ctrl && !alt => Ok(Action::ToggleHidden),
                        KeyCode::Char('g') => Ok(Action::GitMode),
                        _ => Ok(Action::None),
                    }
                }
                Mode::GitStatus => {
                    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                    let alt = key.modifiers.contains(KeyModifiers::ALT);
                    match key.code {
                        KeyCode::Up if ctrl => Ok(Action::FastUp),
                        KeyCode::Down if ctrl => Ok(Action::FastDown),
                        KeyCode::PageUp => Ok(Action::FastUp),
                        KeyCode::PageDown => Ok(Action::FastDown),
                        KeyCode::Up | KeyCode::Char('k') => Ok(Action::Up),
                        KeyCode::Down | KeyCode::Char('j') => Ok(Action::Down),
                        KeyCode::Enter | KeyCode::Char('l') => Ok(Action::Open),
                        KeyCode::Char(' ') if !ctrl && !alt => Ok(Action::ToggleSpace),
                        KeyCode::Right if !ctrl && !alt => Ok(Action::ToggleExpand),
                        KeyCode::Left if !ctrl && !alt => Ok(Action::CollapseOrParent),
                        KeyCode::Char('s') if !ctrl && !alt => Ok(Action::GitToggleStage),
                        KeyCode::Char('c') if !ctrl && !alt => Ok(Action::GitCommit),
                        KeyCode::Char('h') if !ctrl && !alt => Ok(Action::GitLog),
                        KeyCode::Char('g') | KeyCode::Esc => Ok(Action::ExitMode),
                        _ => Ok(Action::None),
                    }
                }
            }
        }
        Event::Resize(_, _) => Ok(Action::None),
        _ => Ok(Action::None),
    }
}
