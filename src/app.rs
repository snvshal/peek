use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::editor;
use crate::events::{self, Action};
use crate::state::{AppState, Mode};
use crate::ui;
use crate::viewer;

pub fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> io::Result<()> {
    let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut state = AppState::new(current_dir);
    state.refresh()?;

    loop {
        terminal.draw(|frame| ui::render(frame, &mut state))?;

        match events::poll_action(Duration::from_millis(50))? {
            Action::Quit => {
                if state.mode == Mode::View {
                    state.mode = Mode::Browse;
                } else {
                    break;
                }
            }
            Action::Back => {
                if state.mode == Mode::View {
                    state.mode = Mode::Browse;
                }
            }
            Action::Up => match state.mode {
                Mode::Browse => state.up(),
                Mode::View => state.view_scroll_up(),
            },
            Action::Down => match state.mode {
                Mode::Browse => state.down(),
                Mode::View => state.view_scroll_down(),
            },
            Action::Open => {
                if state.mode == Mode::Browse {
                    handle_open(&mut state)?;
                }
            }
            Action::ParentDir => {
                if state.mode == Mode::Browse {
                    state.go_to_parent();
                }
            }
            Action::Edit => {
                handle_edit(&mut state, terminal)?;
                if state.mode == Mode::View {
                    state.mode = Mode::Browse;
                }
            }
            Action::None => {}
        }
    }

    Ok(())
}

fn handle_open(state: &mut AppState) -> io::Result<()> {
    let Some(entry) = state.selected_entry().cloned() else {
        return Ok(());
    };
    if entry.is_dir {
        state.enter_directory(&entry.name);
    } else {
        let filepath = state.current_path.join(&entry.name);
        match viewer::load_file(&filepath) {
            Ok(content) => {
                state.mode = Mode::View;
                state.view_content = content.content;
                state.view_scroll = 0;
                state.view_path = filepath;
                state.view_is_binary = content.is_binary;
                state.view_truncated = content.truncated;
                state.view_line_count = content.line_count;
                state.error_message = None;
            }
            Err(e) => {
                state.error_message = Some(format!("Cannot read file: {}", e));
            }
        }
    }
    Ok(())
}

fn handle_edit(
    state: &mut AppState,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> io::Result<()> {
    let filepath = match state.mode {
        Mode::View => state.view_path.clone(),
        Mode::Browse => {
            let Some(entry) = state.selected_entry().cloned() else {
                return Ok(());
            };
            if entry.is_dir {
                return Ok(());
            }
            state.current_path.join(&entry.name)
        }
    };

    edit_file(&filepath, state, terminal)
}

fn edit_file(
    filepath: &Path,
    state: &mut AppState,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> io::Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    let editor = editor::get_editor();
    let result = editor::open_file(&editor, filepath);

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    *terminal = Terminal::new(backend)?;

    if let Err(e) = result {
        state.error_message = Some(format!("Editor error: {}", e));
    }

    let _ = state.refresh();
    Ok(())
}
