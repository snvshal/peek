use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::buffer::TextBuffer;
use crate::editor;
use crate::events::{self, Action};
use crate::filesystem;
use crate::state::{
    AppState, FilePrompt, Mode, SearchMode, SearchResult, ViewDiffState, backspace_at, delete_at,
    insert_char_at,
};
use crate::ui;
use crate::viewer;

const FAST_SCROLL_STEP: usize = 10;
const HORIZONTAL_PAN_STEP: usize = 4;
const GIT_AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

pub fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, dir: &Path) -> io::Result<()> {
    let current_dir = dir.to_path_buf();
    let mut state = AppState::new(current_dir);
    state.refresh()?;
    let mut last_git_refresh = Instant::now();

    loop {
        if state.mode == Mode::GitStatus
            && state.file_prompt == FilePrompt::None
            && last_git_refresh.elapsed() >= GIT_AUTO_REFRESH_INTERVAL
        {
            // Keep any existing error message visible so users can read failed commit/stage errors.
            let _ = state.refresh_git_preserving_selection();
            last_git_refresh = Instant::now();
        }

        terminal.draw(|frame| ui::render(frame, &mut state))?;

        let action = events::poll_action(
            Duration::from_millis(50),
            state.mode,
            state.search_mode,
            state.goto_line_active,
            state.prompt_mode(),
        )?;

        match action {
            Action::Quit => {
                break;
            }
            Action::Back => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { input, cursor, .. }
                        | FilePrompt::NewDir { input, cursor, .. }
                        | FilePrompt::Rename { input, cursor, .. }
                        | FilePrompt::GitCommit { input, cursor } => {
                            backspace_at(input, cursor);
                        }
                        _ => {}
                    }
                    continue;
                }
                if state.goto_line_active {
                    backspace_at(&mut state.goto_line_query, &mut state.goto_line_cursor);
                    continue;
                }
                if state.mode == Mode::Edit && state.search_mode == SearchMode::Off {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.backspace();
                    }
                    continue;
                }
                if state.search_mode != SearchMode::Off {
                    if state.search_query.is_empty() {
                        state.cancel_search();
                    } else if backspace_at(&mut state.search_query, &mut state.search_cursor) {
                        match state.search_mode {
                            SearchMode::FileName => {
                                if !state.search_query.is_empty() {
                                    let results = run_file_search(
                                        &state.search_query,
                                        &state.current_path,
                                        state.case_sensitive,
                                        state.whole_word,
                                        state.show_hidden,
                                    );
                                    state.populate_search_results(results);
                                } else {
                                    state.populate_search_results(Vec::new());
                                }
                            }
                            SearchMode::RepoContent => {
                                if !state.search_query.is_empty() {
                                    let results = run_content_search(
                                        &state.search_query,
                                        &state.current_path,
                                        state.case_sensitive,
                                        state.whole_word,
                                        state.show_hidden,
                                    );
                                    state.populate_search_results(results);
                                } else {
                                    state.populate_search_results(Vec::new());
                                }
                            }
                            SearchMode::InFile => {
                                if state.mode == Mode::Edit {
                                    state.update_editor_search();
                                } else {
                                    state.update_infile_search();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Action::Cancel => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    state.file_prompt = FilePrompt::None;
                } else if state.goto_line_active {
                    state.goto_line_active = false;
                    state.goto_line_query.clear();
                    state.goto_line_cursor = 0;
                } else if state.search_mode != SearchMode::Off {
                    state.cancel_search();
                }
            }
            Action::ExitMode => {
                if state.mode == Mode::Edit {
                    if let Some(buf) = state.edit_buffer.as_mut() {
                        if buf.confirm_exit {
                            buf.confirm_exit = false;
                            buf.status_message = None;
                        } else if buf.dirty {
                            buf.confirm_exit = true;
                        } else {
                            exit_edit_mode(&mut state);
                        }
                    } else {
                        exit_edit_mode(&mut state);
                    }
                } else if state.mode == Mode::View {
                    state.goto_line_active = false;
                    state.goto_line_query.clear();
                    state.error_message = None;
                    if state.view_from_git {
                        state.mode = Mode::GitStatus;
                        state.view_diff_state = ViewDiffState::Normal;
                    } else {
                        state.mode = Mode::Browse;
                        state.view_diff_state = ViewDiffState::Normal;
                    }
                } else if state.mode == Mode::GitStatus {
                    state.error_message = None;
                    state.mode = Mode::Browse;
                }
            }
            Action::ToggleActionMenu => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    state.error_message = None;
                    state.file_prompt = if state.file_prompt == FilePrompt::ActionMenu {
                        FilePrompt::None
                    } else {
                        FilePrompt::ActionMenu
                    };
                }
            }
            Action::NewFile => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    let base_dir = state
                        .selected_entry()
                        .map(|e| {
                            if e.is_dir && e.is_expanded {
                                e.path.clone()
                            } else {
                                e.path
                                    .parent()
                                    .map(|p| p.to_path_buf())
                                    .unwrap_or_else(|| state.current_path.clone())
                            }
                        })
                        .unwrap_or_else(|| state.current_path.clone());
                    state.error_message = None;
                    state.file_prompt = FilePrompt::NewFile {
                        base_dir,
                        input: String::new(),
                        cursor: 0,
                    };
                }
            }
            Action::NewDir => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    let base_dir = state
                        .selected_entry()
                        .map(|e| {
                            if e.is_dir && e.is_expanded {
                                e.path.clone()
                            } else {
                                e.path
                                    .parent()
                                    .map(|p| p.to_path_buf())
                                    .unwrap_or_else(|| state.current_path.clone())
                            }
                        })
                        .unwrap_or_else(|| state.current_path.clone());
                    state.error_message = None;
                    state.file_prompt = FilePrompt::NewDir {
                        base_dir,
                        input: String::new(),
                        cursor: 0,
                    };
                }
            }
            Action::Rename => {
                if state.mode == Mode::Browse
                    && state.search_mode == SearchMode::Off
                    && let Some(entry) = state.selected_entry().cloned()
                {
                    if entry.name == ".git" {
                        state.error_message = Some("Cannot rename .git".to_string());
                    } else {
                        state.error_message = None;
                        let parent_dir = entry
                            .path
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_else(|| state.current_path.clone());
                        let cursor = entry.name.chars().count();
                        state.file_prompt = FilePrompt::Rename {
                            parent_dir,
                            original: entry.name.clone(),
                            input: entry.name,
                            cursor,
                        };
                    }
                }
            }
            Action::DeleteEntry => {
                if state.mode == Mode::Browse
                    && state.search_mode == SearchMode::Off
                    && let Some(entry) = state.selected_entry().cloned()
                {
                    if entry.name == ".git" {
                        state.error_message = Some("Cannot delete .git".to_string());
                    } else {
                        state.error_message = None;
                        let parent_dir = entry
                            .path
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_else(|| state.current_path.clone());
                        state.file_prompt = FilePrompt::ConfirmDelete {
                            parent_dir,
                            name: entry.name,
                            is_dir: entry.is_dir && !entry.is_symlink,
                        };
                    }
                }
            }
            Action::GoToLine => {
                if state.mode == Mode::View && !state.view_is_binary {
                    state.goto_line_active = true;
                    state.goto_line_query.clear();
                    state.goto_line_cursor = 0;
                    state.error_message = None;
                } else if state.mode == Mode::Edit
                    && let Some(buf) = state.edit_buffer.as_ref()
                    && !buf.confirm_exit
                {
                    state.cancel_search();
                    state.goto_line_active = true;
                    state.goto_line_query.clear();
                    state.goto_line_cursor = 0;
                }
            }
            Action::FastUp => {
                state.error_message = None;
                match state.mode {
                    Mode::Browse => state.up_by(FAST_SCROLL_STEP),
                    Mode::View => state.view_scroll_up_by(FAST_SCROLL_STEP),
                    Mode::GitStatus => state.git_up_by(FAST_SCROLL_STEP),
                    Mode::Edit => {
                        if let Some(buf) = state.edit_buffer.as_mut()
                            && !buf.confirm_exit
                        {
                            buf.move_page_up(FAST_SCROLL_STEP + 2);
                        }
                    }
                }
            }
            Action::FastDown => {
                state.error_message = None;
                match state.mode {
                    Mode::Browse => state.down_by(FAST_SCROLL_STEP),
                    Mode::View => state.view_scroll_down_by(FAST_SCROLL_STEP),
                    Mode::GitStatus => state.git_down_by(FAST_SCROLL_STEP),
                    Mode::Edit => {
                        if let Some(buf) = state.edit_buffer.as_mut()
                            && !buf.confirm_exit
                        {
                            buf.move_page_down(FAST_SCROLL_STEP + 2);
                        }
                    }
                }
            }
            Action::Up => {
                if state.mode == Mode::Edit && state.search_mode == SearchMode::Off {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.move_up();
                    }
                } else if state.search_mode == SearchMode::FileName
                    || state.search_mode == SearchMode::RepoContent
                {
                    state.search_up();
                } else if state.search_mode == SearchMode::InFile {
                    state.prev_infile_match();
                } else {
                    state.error_message = None;
                    match state.mode {
                        Mode::Browse => state.up(),
                        Mode::View => state.view_scroll_up(),
                        Mode::GitStatus => state.git_up(),
                        Mode::Edit => {}
                    }
                }
            }
            Action::Down => {
                if state.mode == Mode::Edit && state.search_mode == SearchMode::Off {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.move_down();
                    }
                } else if state.search_mode == SearchMode::FileName
                    || state.search_mode == SearchMode::RepoContent
                {
                    state.search_down();
                } else if state.search_mode == SearchMode::InFile {
                    state.next_infile_match();
                } else {
                    state.error_message = None;
                    match state.mode {
                        Mode::Browse => state.down(),
                        Mode::View => state.view_scroll_down(),
                        Mode::GitStatus => state.git_down(),
                        Mode::Edit => {}
                    }
                }
            }
            Action::Left => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { cursor, .. }
                        | FilePrompt::NewDir { cursor, .. }
                        | FilePrompt::Rename { cursor, .. }
                        | FilePrompt::GitCommit { cursor, .. } => {
                            *cursor = cursor.saturating_sub(1);
                        }
                        _ => {}
                    }
                } else if state.goto_line_active {
                    state.goto_line_cursor = state.goto_line_cursor.saturating_sub(1);
                } else if state.search_mode != SearchMode::Off {
                    state.search_cursor = state.search_cursor.saturating_sub(1);
                } else if state.mode == Mode::Edit {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.move_left();
                    }
                } else if state.mode == Mode::View {
                    state.view_pan_left(HORIZONTAL_PAN_STEP);
                }
            }
            Action::Right => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { input, cursor, .. }
                        | FilePrompt::NewDir { input, cursor, .. }
                        | FilePrompt::Rename { input, cursor, .. }
                        | FilePrompt::GitCommit { input, cursor } => {
                            let len = input.chars().count();
                            *cursor = (*cursor + 1).min(len);
                        }
                        _ => {}
                    }
                } else if state.goto_line_active {
                    let len = state.goto_line_query.chars().count();
                    state.goto_line_cursor = (state.goto_line_cursor + 1).min(len);
                } else if state.search_mode != SearchMode::Off {
                    let len = state.search_query.chars().count();
                    state.search_cursor = (state.search_cursor + 1).min(len);
                } else if state.mode == Mode::Edit {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.move_right();
                    }
                } else if state.mode == Mode::View {
                    state.view_pan_right(HORIZONTAL_PAN_STEP);
                }
            }
            Action::ToggleWrap => {
                if state.mode == Mode::View {
                    state.view_toggle_wrap();
                }
            }
            Action::ToggleHidden => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    state.toggle_hidden();
                }
            }
            Action::ToggleExpand => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    state.toggle_expand_selected();
                } else if state.mode == Mode::GitStatus {
                    state.git_toggle_expand_selected();
                }
            }
            Action::ToggleSpace => {
                if state.file_prompt == FilePrompt::ActionMenu {
                    state.file_prompt = FilePrompt::None;
                }
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    state.toggle_space_selected();
                } else if state.mode == Mode::GitStatus {
                    state.git_toggle_space_selected();
                }
            }
            Action::CollapseOrParent => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    state.collapse_or_parent();
                } else if state.mode == Mode::GitStatus {
                    state.git_collapse_or_header();
                }
            }
            Action::Home => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { cursor, .. }
                        | FilePrompt::NewDir { cursor, .. }
                        | FilePrompt::Rename { cursor, .. }
                        | FilePrompt::GitCommit { cursor, .. } => {
                            *cursor = 0;
                        }
                        _ => {}
                    }
                } else if state.goto_line_active {
                    state.goto_line_cursor = 0;
                } else if state.search_mode != SearchMode::Off {
                    state.search_cursor = 0;
                } else if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.move_home();
                }
            }
            Action::End => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { input, cursor, .. }
                        | FilePrompt::NewDir { input, cursor, .. }
                        | FilePrompt::Rename { input, cursor, .. }
                        | FilePrompt::GitCommit { input, cursor } => {
                            *cursor = input.chars().count();
                        }
                        _ => {}
                    }
                } else if state.goto_line_active {
                    state.goto_line_cursor = state.goto_line_query.chars().count();
                } else if state.search_mode != SearchMode::Off {
                    state.search_cursor = state.search_query.chars().count();
                } else if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.move_end();
                }
            }
            Action::PageUp => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.move_page_up(state.edit_viewport_height);
                }
            }
            Action::PageDown => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.move_page_down(state.edit_viewport_height);
                }
            }
            Action::WordLeft => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.move_word_left();
                }
            }
            Action::WordRight => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.move_word_right();
                }
            }
            Action::Tab => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.insert_tab();
                }
            }
            Action::Delete => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { input, cursor, .. }
                        | FilePrompt::NewDir { input, cursor, .. }
                        | FilePrompt::Rename { input, cursor, .. }
                        | FilePrompt::GitCommit { input, cursor } => {
                            delete_at(input, cursor);
                        }
                        _ => {}
                    }
                } else if state.goto_line_active {
                    delete_at(&mut state.goto_line_query, &mut state.goto_line_cursor);
                } else if state.search_mode != SearchMode::Off {
                    if delete_at(&mut state.search_query, &mut state.search_cursor) {
                        match state.search_mode {
                            SearchMode::FileName => {
                                if !state.search_query.is_empty() {
                                    let results = run_file_search(
                                        &state.search_query,
                                        &state.current_path,
                                        state.case_sensitive,
                                        state.whole_word,
                                        state.show_hidden,
                                    );
                                    state.populate_search_results(results);
                                } else {
                                    state.populate_search_results(Vec::new());
                                }
                            }
                            SearchMode::RepoContent => {
                                if !state.search_query.is_empty() {
                                    let results = run_content_search(
                                        &state.search_query,
                                        &state.current_path,
                                        state.case_sensitive,
                                        state.whole_word,
                                        state.show_hidden,
                                    );
                                    state.populate_search_results(results);
                                } else {
                                    state.populate_search_results(Vec::new());
                                }
                            }
                            SearchMode::InFile => {
                                if state.mode == Mode::Edit {
                                    state.update_editor_search();
                                } else {
                                    state.update_infile_search();
                                }
                            }
                            _ => {}
                        }
                    }
                } else if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.delete();
                }
            }
            Action::Save => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                    && let Err(e) = buf.save()
                {
                    buf.status_message = Some(format!("Save failed: {}", e));
                }
            }
            Action::Undo => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.undo();
                }
            }
            Action::Redo => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.redo();
                }
            }
            Action::Open => {
                if state.file_prompt == FilePrompt::ActionMenu {
                    state.file_prompt = FilePrompt::None;
                    if state.mode == Mode::Browse {
                        handle_open(&mut state)?;
                    }
                    continue;
                }
                if !matches!(state.file_prompt, FilePrompt::None) {
                    apply_file_prompt(&mut state);
                    continue;
                }
                if state.goto_line_active {
                    if let Some((line_opt, col_opt)) = parse_goto_target(&state.goto_line_query) {
                        if state.mode == Mode::Edit {
                            if let Some(buf) = state.edit_buffer.as_mut() {
                                let target_line = line_opt.unwrap_or(buf.cursor_line);
                                buf.jump_to_line_col(target_line, col_opt.unwrap_or(0));
                            }
                        } else if state.mode == Mode::View
                            && let Some(line_idx) = line_opt
                        {
                            state.view_pending_line = Some(line_idx);
                        }
                    }
                    state.goto_line_active = false;
                    state.goto_line_query.clear();
                    state.goto_line_cursor = 0;
                    continue;
                }
                if state.mode == Mode::Edit && state.search_mode == SearchMode::Off {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.insert_newline();
                    }
                    continue;
                }
                match state.search_mode {
                    SearchMode::FileName => {
                        if let Some(result) = state.search_result_entry().cloned() {
                            state.cancel_search();
                            open_entry(&mut state, result.path)?;
                        }
                    }
                    SearchMode::RepoContent => {
                        if let Some(result) = state.search_result_entry().cloned() {
                            let query = state.search_query.clone();
                            let cs = state.case_sensitive;
                            let ww = state.whole_word;
                            let target_line = result.line;
                            state.cancel_search();
                            open_entry(&mut state, result.path)?;
                            state.search_mode = SearchMode::InFile;
                            state.search_query = query;
                            state.search_cursor = state.search_query.chars().count();
                            state.case_sensitive = cs;
                            state.whole_word = ww;
                            state.update_infile_search();
                            state.view_pending_line = Some(target_line.saturating_sub(5));
                        }
                    }
                    SearchMode::InFile => {
                        if state.mode == Mode::Edit {
                            state.next_infile_match();
                        }
                    }
                    SearchMode::Off => match state.mode {
                        Mode::Browse => handle_open(&mut state)?,
                        Mode::GitStatus => handle_git_open(&mut state)?,
                        _ => {}
                    },
                }
            }
            Action::Char(c) => {
                if !matches!(state.file_prompt, FilePrompt::None) {
                    match &mut state.file_prompt {
                        FilePrompt::NewFile { input, cursor, .. }
                        | FilePrompt::NewDir { input, cursor, .. }
                        | FilePrompt::Rename { input, cursor, .. }
                        | FilePrompt::GitCommit { input, cursor } => {
                            insert_char_at(input, cursor, c);
                        }
                        _ => {}
                    }
                    continue;
                }
                if state.goto_line_active {
                    let allow = if c == ':' {
                        state.mode == Mode::Edit && !state.goto_line_query.contains(':')
                    } else {
                        c.is_ascii_digit()
                    };
                    if allow && state.goto_line_query.len() < 16 {
                        insert_char_at(&mut state.goto_line_query, &mut state.goto_line_cursor, c);
                    }
                    continue;
                }
                if state.mode == Mode::Edit && state.search_mode == SearchMode::Off {
                    let mut should_exit = false;
                    if let Some(buf) = state.edit_buffer.as_mut() {
                        if buf.confirm_exit {
                            match c {
                                'y' | 'Y' => match buf.save() {
                                    Ok(()) => should_exit = true,
                                    Err(e) => {
                                        buf.confirm_exit = false;
                                        buf.status_message = Some(format!("Save failed: {}", e));
                                    }
                                },
                                'n' | 'N' => {
                                    should_exit = true;
                                }
                                'c' | 'C' => {
                                    buf.confirm_exit = false;
                                    buf.status_message = None;
                                }
                                _ => {}
                            }
                        } else {
                            buf.insert_char(c);
                        }
                    }
                    if should_exit {
                        exit_edit_mode(&mut state);
                    }
                } else if state.search_mode != SearchMode::Off {
                    insert_char_at(&mut state.search_query, &mut state.search_cursor, c);
                    match state.search_mode {
                        SearchMode::FileName => {
                            let results = run_file_search(
                                &state.search_query,
                                &state.current_path,
                                state.case_sensitive,
                                state.whole_word,
                                state.show_hidden,
                            );
                            state.populate_search_results(results);
                        }
                        SearchMode::RepoContent => {
                            let results = run_content_search(
                                &state.search_query,
                                &state.current_path,
                                state.case_sensitive,
                                state.whole_word,
                                state.show_hidden,
                            );
                            state.populate_search_results(results);
                        }
                        SearchMode::InFile => {
                            if state.mode == Mode::Edit {
                                state.update_editor_search();
                            } else {
                                state.update_infile_search();
                            }
                        }
                        _ => {}
                    }
                }
            }
            Action::ActivateSearch => match state.mode {
                Mode::Browse => state.enter_file_search(),
                Mode::View if state.view_diff_state == ViewDiffState::Normal => {
                    state.enter_infile_search()
                }
                Mode::Edit if state.edit_buffer.as_ref().is_some_and(|b| !b.confirm_exit) => {
                    state.goto_line_active = false;
                    state.goto_line_query.clear();
                    state.goto_line_cursor = 0;
                    state.enter_infile_search();
                }
                _ => {}
            },
            Action::RepoSearch => {
                if state.mode == Mode::Browse {
                    state.enter_content_search();
                }
            }
            Action::ParentDir => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    state.go_to_parent();
                }
            }
            Action::Edit => {
                if state.file_prompt == FilePrompt::ActionMenu {
                    if state.selected_entry().is_none_or(|e| e.is_dir) {
                        continue;
                    }
                    state.file_prompt = FilePrompt::None;
                }
                if state.search_mode == SearchMode::Off {
                    if state.mode == Mode::GitStatus
                        || state.mode == Mode::Edit
                        || (state.mode == Mode::View && is_readonly_git_view(&state))
                    {
                        // Disabled here
                    } else {
                        handle_builtin_edit(&mut state);
                    }
                }
            }
            Action::ExternalEdit => {
                if state.file_prompt == FilePrompt::ActionMenu {
                    if state.selected_entry().is_none_or(|e| e.is_dir) {
                        continue;
                    }
                    state.file_prompt = FilePrompt::None;
                }
                if state.search_mode == SearchMode::Off {
                    if state.mode == Mode::GitStatus
                        || state.mode == Mode::Edit
                        || (state.mode == Mode::View && is_readonly_git_view(&state))
                    {
                        // Disable editing in Git Mode list or combined diff views
                    } else {
                        handle_edit(&mut state, terminal)?;
                        if state.mode == Mode::View {
                            if state.view_from_git {
                                state.mode = Mode::GitStatus;
                                if let Err(e) = state.load_git_entries() {
                                    state.error_message = Some(e.to_string());
                                }
                            } else {
                                state.mode = Mode::Browse;
                            }
                        }
                    }
                }
            }
            Action::ToggleCaseSensitive => {
                state.toggle_case_sensitive();
                match state.search_mode {
                    SearchMode::FileName => {
                        let results = run_file_search(
                            &state.search_query,
                            &state.current_path,
                            state.case_sensitive,
                            state.whole_word,
                            state.show_hidden,
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::RepoContent => {
                        let results = run_content_search(
                            &state.search_query,
                            &state.current_path,
                            state.case_sensitive,
                            state.whole_word,
                            state.show_hidden,
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::InFile => {
                        if state.mode == Mode::Edit {
                            state.update_editor_search();
                        } else {
                            state.update_infile_search();
                        }
                    }
                    _ => {}
                }
            }
            Action::ToggleWholeWord => {
                state.toggle_whole_word();
                match state.search_mode {
                    SearchMode::FileName => {
                        let results = run_file_search(
                            &state.search_query,
                            &state.current_path,
                            state.case_sensitive,
                            state.whole_word,
                            state.show_hidden,
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::RepoContent => {
                        let results = run_content_search(
                            &state.search_query,
                            &state.current_path,
                            state.case_sensitive,
                            state.whole_word,
                            state.show_hidden,
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::InFile => {
                        if state.mode == Mode::Edit {
                            state.update_editor_search();
                        } else {
                            state.update_infile_search();
                        }
                    }
                    _ => {}
                }
            }
            Action::GitMode => {
                if state.is_git_repo {
                    if state.mode == Mode::Browse {
                        match state.load_git_entries() {
                            Ok(()) => {
                                state.mode = Mode::GitStatus;
                                last_git_refresh = Instant::now();
                            }
                            Err(e) => {
                                state.error_message = Some(e.to_string());
                            }
                        }
                    } else if state.mode == Mode::View {
                        if is_readonly_git_view(&state) {
                            continue;
                        }
                        let (has_staged, has_unstaged, is_untracked) =
                            get_file_git_status(&state.current_path, &state.view_path);
                        state.view_has_staged = has_staged;
                        state.view_has_unstaged = has_unstaged;
                        state.view_is_untracked = is_untracked;

                        if state.view_from_git {
                            if state.view_diff_state != ViewDiffState::Normal {
                                match viewer::load_file(&state.view_path) {
                                    Ok(content) => {
                                        state.view_content = content.content;
                                        state.view_scroll = 0;
                                        state.view_hscroll = 0;
                                        state.view_max_hscroll = 0;
                                        state.view_top_logical_line = 0;
                                        state.view_is_binary = content.is_binary;
                                        state.view_truncated = content.truncated;
                                        state.view_line_count = content.line_count;
                                        state.view_diff_state = ViewDiffState::Normal;
                                        state.error_message = None;
                                    }
                                    Err(e) => {
                                        state.error_message =
                                            Some(format!("Cannot read file: {}", e));
                                    }
                                }
                            } else {
                                let target_state = match state.view_file_status.as_deref() {
                                    Some("Staged") => ViewDiffState::Staged,
                                    Some("Unstaged") => ViewDiffState::Unstaged,
                                    Some("Untracked") => ViewDiffState::Untracked,
                                    _ => ViewDiffState::Unstaged,
                                };
                                let diff_content = match target_state {
                                    ViewDiffState::Staged => {
                                        get_staged_diff(&state.current_path, &state.view_path)
                                    }
                                    ViewDiffState::Unstaged => {
                                        get_unstaged_diff(&state.current_path, &state.view_path)
                                    }
                                    ViewDiffState::Untracked => {
                                        get_untracked_diff(&state.current_path, &state.view_path)
                                    }
                                    ViewDiffState::Normal => String::new(),
                                };
                                state.view_content = diff_content;
                                state.view_scroll = 0;
                                state.view_hscroll = 0;
                                state.view_max_hscroll = 0;
                                state.view_top_logical_line = 0;
                                state.view_diff_state = target_state;
                                state.view_line_count = state.view_content.lines().count();
                                state.view_is_binary = false;
                                state.view_truncated = false;
                            }
                        } else {
                            let next_state = match state.view_diff_state {
                                ViewDiffState::Normal => {
                                    if has_unstaged {
                                        ViewDiffState::Unstaged
                                    } else if has_staged {
                                        ViewDiffState::Staged
                                    } else if is_untracked {
                                        ViewDiffState::Untracked
                                    } else {
                                        ViewDiffState::Unstaged
                                    }
                                }
                                ViewDiffState::Unstaged => {
                                    if has_staged {
                                        ViewDiffState::Staged
                                    } else {
                                        ViewDiffState::Normal
                                    }
                                }
                                ViewDiffState::Staged => ViewDiffState::Normal,
                                ViewDiffState::Untracked => ViewDiffState::Normal,
                            };

                            match next_state {
                                ViewDiffState::Normal => {
                                    match viewer::load_file(&state.view_path) {
                                        Ok(content) => {
                                            state.view_content = content.content;
                                            state.view_scroll = 0;
                                            state.view_is_binary = content.is_binary;
                                            state.view_truncated = content.truncated;
                                            state.view_line_count = content.line_count;
                                            state.view_diff_state = ViewDiffState::Normal;
                                            state.view_file_status = None;
                                            state.error_message = None;
                                        }
                                        Err(e) => {
                                            state.error_message =
                                                Some(format!("Cannot read file: {}", e));
                                        }
                                    }
                                }
                                ViewDiffState::Unstaged => {
                                    let diff_content =
                                        get_unstaged_diff(&state.current_path, &state.view_path);
                                    let label = if has_unstaged {
                                        "Unstaged"
                                    } else {
                                        "No Changes"
                                    };
                                    state.enter_view(
                                        state.view_path.clone(),
                                        diff_content,
                                        ViewDiffState::Unstaged,
                                        false,
                                        Some(label.to_string()),
                                    );
                                }
                                ViewDiffState::Staged => {
                                    let diff_content =
                                        get_staged_diff(&state.current_path, &state.view_path);
                                    state.enter_view(
                                        state.view_path.clone(),
                                        diff_content,
                                        ViewDiffState::Staged,
                                        false,
                                        Some("Staged".to_string()),
                                    );
                                }
                                ViewDiffState::Untracked => {
                                    let diff_content =
                                        get_untracked_diff(&state.current_path, &state.view_path);
                                    state.enter_view(
                                        state.view_path.clone(),
                                        diff_content,
                                        ViewDiffState::Untracked,
                                        false,
                                        Some("Untracked".to_string()),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Action::GitToggleStage => {
                if state.mode == Mode::GitStatus {
                    handle_git_toggle_stage(&mut state);
                    last_git_refresh = Instant::now();
                }
            }
            Action::GitRefresh => {
                if state.mode == Mode::GitStatus {
                    match state.refresh_git_preserving_selection() {
                        Ok(()) => state.error_message = None,
                        Err(e) => state.error_message = Some(e.to_string()),
                    }
                    last_git_refresh = Instant::now();
                }
            }
            Action::GitCommit => {
                if state.mode == Mode::GitStatus {
                    let has_staged = state
                        .git_entries
                        .iter()
                        .any(|e| !e.is_header && e.category == crate::state::GitCategory::Staged);
                    if has_staged {
                        state.error_message = None;
                        state.file_prompt = FilePrompt::GitCommit {
                            input: String::new(),
                            cursor: 0,
                        };
                    } else {
                        state.error_message = Some("No staged changes to commit".to_string());
                    }
                }
            }
            Action::GitLog => {
                if state.mode == Mode::GitStatus {
                    handle_git_log(&mut state);
                }
            }
            Action::None => {}
        }
    }

    Ok(())
}

fn open_entry(state: &mut AppState, filepath: PathBuf) -> io::Result<()> {
    if filepath.is_dir() {
        state.enter_directory_path(filepath);
        return Ok(());
    }
    match viewer::load_file(&filepath) {
        Ok(content) => {
            let (has_staged, has_unstaged, is_untracked) =
                get_file_git_status(&state.current_path, &filepath);
            state.enter_view(
                filepath,
                content.content,
                ViewDiffState::Normal,
                false,
                None,
            );
            state.view_is_binary = content.is_binary;
            state.view_truncated = content.truncated;
            state.view_line_count = content.line_count;
            state.view_has_staged = has_staged;
            state.view_has_unstaged = has_unstaged;
            state.view_is_untracked = is_untracked;
        }
        Err(e) => {
            state.error_message = Some(format!("Cannot read file: {}", e));
        }
    }
    Ok(())
}

fn handle_open(state: &mut AppState) -> io::Result<()> {
    let Some(entry) = state.selected_entry().cloned() else {
        return Ok(());
    };
    if entry.is_dir {
        state.enter_directory_path(entry.path);
    } else {
        open_entry(state, entry.path)?;
    }
    Ok(())
}

fn handle_git_open(state: &mut AppState) -> io::Result<()> {
    if state.git_entries.is_empty() {
        return Ok(());
    }
    let entry = &state.git_entries[state.git_selected];
    if entry.is_header {
        let mut args: Vec<&str> = Vec::new();
        match entry.display_path.as_str() {
            "Staged Changes" => {
                args.extend(&["diff", "--cached", "--color=never"]);
            }
            "Unstaged Changes" => {
                args.extend(&["diff", "--color=never"]);
            }
            "Untracked Files" => {
                let mut diff_str = String::new();
                for git_ent in &state.git_entries {
                    if git_ent.category == crate::state::GitCategory::Untracked
                        && !git_ent.is_header
                    {
                        let out = Command::new("git")
                            .args(["diff", "--no-index", "--color=never", "/dev/null"])
                            .arg(&git_ent.path)
                            .current_dir(&state.current_path)
                            .output();
                        if let Ok(out) = out {
                            diff_str.push_str(&String::from_utf8_lossy(&out.stdout));
                            diff_str.push('\n');
                        }
                    }
                }
                state.enter_view(
                    state.root_path.clone(),
                    diff_str,
                    ViewDiffState::Untracked,
                    true,
                    Some("Untracked (All)".to_string()),
                );
                return Ok(());
            }
            _ => return Ok(()),
        }

        let output = Command::new("git")
            .args(&args)
            .current_dir(&state.current_path)
            .output();

        match output {
            Ok(out) => {
                if out.status.code().is_some_and(|c| c > 1) {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    state.error_message = Some(format!("git diff failed: {}", stderr));
                    return Ok(());
                }
                let raw_diff = String::from_utf8_lossy(&out.stdout).to_string();
                let content = if raw_diff.is_empty() {
                    match entry.display_path.as_str() {
                        "Staged Changes" => {
                            "No staged changes in Git for this repository".to_string()
                        }
                        "Unstaged Changes" => {
                            "No unstaged changes in Git for this repository".to_string()
                        }
                        _ => "No changes in Git".to_string(),
                    }
                } else {
                    raw_diff
                };
                let diff_state = match entry.display_path.as_str() {
                    "Staged Changes" => ViewDiffState::Staged,
                    "Unstaged Changes" => ViewDiffState::Unstaged,
                    _ => ViewDiffState::Normal,
                };
                let file_status = match entry.display_path.as_str() {
                    "Staged Changes" => "Staged (All)",
                    "Unstaged Changes" => "Unstaged (All)",
                    _ => "",
                };
                state.enter_view(
                    state.root_path.clone(),
                    content,
                    diff_state,
                    true,
                    Some(file_status.to_string()),
                );
            }
            Err(e) => {
                state.error_message = Some(format!("Failed to run git diff: {}", e));
            }
        }
        return Ok(());
    }

    let path = &entry.path;
    let args: &[&str] = match entry.category {
        crate::state::GitCategory::Staged => &["diff", "--cached", "--color=never", "--"],
        crate::state::GitCategory::Unstaged => &["diff", "--color=never", "--"],
        crate::state::GitCategory::Untracked => {
            &["diff", "--no-index", "--color=never", "/dev/null"]
        }
        _ => return Ok(()),
    };

    let output = Command::new("git")
        .args(args)
        .arg(path)
        .current_dir(&state.current_path)
        .stdin(std::process::Stdio::null())
        .output();

    match output {
        Ok(out) => {
            if out.status.code().is_some_and(|c| c > 1) {
                let stderr = String::from_utf8_lossy(&out.stderr);
                state.error_message = Some(format!("git diff failed: {}", stderr));
                return Ok(());
            }
            let (has_staged, has_unstaged, is_untracked) =
                get_file_git_status(&state.current_path, path);
            let diff_str = String::from_utf8_lossy(&out.stdout).to_string();
            let diff_state = match entry.category {
                crate::state::GitCategory::Staged => ViewDiffState::Staged,
                crate::state::GitCategory::Unstaged => ViewDiffState::Unstaged,
                crate::state::GitCategory::Untracked => ViewDiffState::Untracked,
                _ => ViewDiffState::Normal,
            };
            let file_status = match entry.category {
                crate::state::GitCategory::Staged => "Staged",
                crate::state::GitCategory::Unstaged => "Unstaged",
                crate::state::GitCategory::Untracked => "Untracked",
                _ => "",
            };
            state.enter_view(
                path.clone(),
                diff_str,
                diff_state,
                true,
                Some(file_status.to_string()),
            );
            state.view_has_staged = has_staged;
            state.view_has_unstaged = has_unstaged;
            state.view_is_untracked = is_untracked;
        }
        Err(e) => {
            state.error_message = Some(format!("Failed to run git diff: {}", e));
        }
    }
    Ok(())
}

fn git_commit_message(dir: &Path, message: &str) -> Result<(), String> {
    match Command::new("git")
        .args(["commit", "-m", message])
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !stderr.is_empty() {
                Err(stderr)
            } else if !stdout.is_empty() {
                Err(stdout)
            } else {
                Err("git commit failed".to_string())
            }
        }
        Err(e) => Err(format!("Failed to run git commit: {}", e)),
    }
}

fn is_readonly_git_view(state: &AppState) -> bool {
    state
        .view_file_status
        .as_deref()
        .is_some_and(|s| s.ends_with("(All)") || s == "Log")
}

fn handle_git_log(state: &mut AppState) {
    let output = Command::new("git")
        .args([
            "log",
            "-n",
            "100",
            "--date=short",
            "--pretty=format:%h%x09%ad%x09%an%x09%s",
        ])
        .current_dir(&state.current_path)
        .stdin(std::process::Stdio::null())
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let log = String::from_utf8_lossy(&out.stdout).to_string();
            let content = if log.trim().is_empty() {
                "No commits yet".to_string()
            } else {
                log
            };
            state.enter_view(
                PathBuf::from("git log"),
                content,
                ViewDiffState::Normal,
                true,
                Some("Log".to_string()),
            );
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if stderr.contains("does not have any commits") {
                state.enter_view(
                    PathBuf::from("git log"),
                    "No commits yet".to_string(),
                    ViewDiffState::Normal,
                    true,
                    Some("Log".to_string()),
                );
            } else {
                state.error_message = Some(if stderr.is_empty() {
                    "git log failed".to_string()
                } else {
                    stderr
                });
            }
        }
        Err(e) => {
            state.error_message = Some(format!("Failed to run git log: {}", e));
        }
    }
}

fn git_has_head(dir: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn git_run_paths(dir: &Path, args: &[&str], paths: &[PathBuf]) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null());
    for p in paths {
        cmd.arg(p);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                Err(format!("git {} failed", args.join(" ")))
            } else {
                Err(err)
            }
        }
        Err(e) => Err(format!("Failed to run git: {}", e)),
    }
}

fn git_stage_paths(dir: &Path, paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    git_run_paths(dir, &["add", "--"], paths)
}

fn git_unstage_paths(dir: &Path, paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if !git_has_head(dir) {
        return git_run_paths(dir, &["rm", "--cached", "-r", "--"], paths);
    }
    // Prefer `git restore --staged`; fall back to `git reset HEAD` for older git versions.
    if git_run_paths(dir, &["restore", "--staged", "--"], paths).is_ok() {
        return Ok(());
    }
    git_run_paths(dir, &["reset", "HEAD", "--"], paths)
}

fn handle_git_toggle_stage(state: &mut AppState) {
    use crate::state::GitCategory;

    let Some(entry) = state.git_entries.get(state.git_selected).cloned() else {
        return;
    };

    let res = if entry.is_header {
        let paths = match state.git_paths_for_section(&entry.display_path) {
            Ok(p) => p,
            Err(e) => {
                state.error_message = Some(e.to_string());
                return;
            }
        };
        match entry.display_path.as_str() {
            "Staged Changes" => git_unstage_paths(&state.current_path, &paths),
            "Unstaged Changes" | "Untracked Files" => git_stage_paths(&state.current_path, &paths),
            _ => Ok(()),
        }
    } else {
        match entry.category {
            GitCategory::Staged => git_unstage_paths(&state.current_path, &[entry.path]),
            GitCategory::Unstaged | GitCategory::Untracked => {
                git_stage_paths(&state.current_path, &[entry.path])
            }
            GitCategory::Header => Ok(()),
        }
    };

    match res {
        Ok(()) => match state.refresh_git_preserving_selection() {
            Ok(()) => state.error_message = None,
            Err(e) => state.error_message = Some(e.to_string()),
        },
        Err(e) => state.error_message = Some(e),
    }
}

fn get_file_git_status(current_path: &Path, file_path: &Path) -> (bool, bool, bool) {
    let output = Command::new("git")
        .args(["status", "--porcelain", "--"])
        .arg(file_path)
        .current_dir(current_path)
        .stdin(std::process::Stdio::null())
        .output();
    if let Ok(out) = output {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(line) = stdout.lines().next().filter(|l| l.len() >= 2) {
            let x = line.chars().next().unwrap_or(' ');
            let y = line.chars().nth(1).unwrap_or(' ');
            if x == '?' && y == '?' {
                return (false, false, true);
            }
            let has_staged = x != ' ' && x != '?' && x != '!';
            let has_unstaged = y != ' ' && y != '?' && y != '!';
            return (has_staged, has_unstaged, false);
        }
    }
    (false, false, false)
}

fn get_unstaged_diff(current_path: &Path, file_path: &Path) -> String {
    let output = Command::new("git")
        .args(["diff", "--color=never", "--"])
        .arg(file_path)
        .current_dir(current_path)
        .stdin(std::process::Stdio::null())
        .output();

    match output {
        Ok(out) => {
            let diff = String::from_utf8_lossy(&out.stdout).to_string();
            if diff.is_empty() {
                "No unstaged changes in Git for this file".to_string()
            } else {
                diff
            }
        }
        Err(e) => format!("Failed to run git diff: {}", e),
    }
}

fn get_staged_diff(current_path: &Path, file_path: &Path) -> String {
    let output = Command::new("git")
        .args(["diff", "--cached", "--color=never", "--"])
        .arg(file_path)
        .current_dir(current_path)
        .stdin(std::process::Stdio::null())
        .output();

    match output {
        Ok(out) => {
            let diff = String::from_utf8_lossy(&out.stdout).to_string();
            if diff.is_empty() {
                "No staged changes in Git for this file".to_string()
            } else {
                diff
            }
        }
        Err(e) => format!("Failed to run git diff: {}", e),
    }
}

fn get_untracked_diff(current_path: &Path, file_path: &Path) -> String {
    let output = Command::new("git")
        .args(["diff", "--no-index", "--color=never", "/dev/null"])
        .arg(file_path)
        .current_dir(current_path)
        .stdin(std::process::Stdio::null())
        .output();

    match output {
        Ok(out) => {
            let diff = String::from_utf8_lossy(&out.stdout).to_string();
            if diff.is_empty() {
                "No changes in Git for this file".to_string()
            } else {
                diff
            }
        }
        Err(e) => format!("Failed to run git diff: {}", e),
    }
}

fn filter_hidden_results(
    results: Vec<SearchResult>,
    base_dir: &Path,
    show_hidden: bool,
) -> Vec<SearchResult> {
    if show_hidden || !filesystem::SUPPORTS_OS_HIDDEN {
        return results;
    }
    let mut cache: std::collections::HashMap<PathBuf, bool> = std::collections::HashMap::new();
    results
        .into_iter()
        .filter(|r| !is_path_or_ancestor_hidden(&r.path, base_dir, &mut cache))
        .collect()
}

fn is_path_or_ancestor_hidden(
    path: &Path,
    base_dir: &Path,
    cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    let mut cur = path;
    loop {
        if cur == base_dir {
            return false;
        }
        let hidden = if let Some(&cached) = cache.get(cur) {
            cached
        } else {
            let is_hidden = std::fs::symlink_metadata(cur)
                .map(|m| filesystem::is_hidden_entry(&m))
                .unwrap_or(false);
            cache.insert(cur.to_path_buf(), is_hidden);
            is_hidden
        };
        if hidden {
            return true;
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => return false,
        }
    }
}

fn run_file_search(
    query: &str,
    dir: &Path,
    case_sensitive: bool,
    whole_word: bool,
    show_hidden: bool,
) -> Vec<SearchResult> {
    for cmd in ["fd", "fdfind"] {
        let mut args: Vec<String> = vec![
            "--hidden".to_string(),
            "--exclude".to_string(),
            ".git".to_string(),
        ];
        if !case_sensitive {
            args.push("-i".to_string());
        }
        args.push("--".to_string());
        args.push(query.to_string());
        if let Ok(output) = Command::new(cmd)
            .args(&args)
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .output()
        {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let results =
                    filter_hidden_results(parse_file_output(&stdout, dir), dir, show_hidden);
                if whole_word {
                    let lower_query = query.to_lowercase();
                    return results
                        .into_iter()
                        .filter(|r| {
                            let name = r.content.as_str();
                            let lower_name = if case_sensitive {
                                name.to_string()
                            } else {
                                name.to_lowercase()
                            };
                            let search = if case_sensitive {
                                query.to_string()
                            } else {
                                lower_query.clone()
                            };
                            is_whole_word(&lower_name, &search)
                        })
                        .collect();
                }
                return results;
            }
            break;
        }
    }
    Vec::new()
}

fn parse_file_output(output: &str, base_dir: &Path) -> Vec<SearchResult> {
    output
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let rel = l.strip_prefix("./").unwrap_or(l);
            SearchResult {
                path: base_dir.join(rel),
                line: 0,
                content: rel.to_string(),
            }
        })
        .collect()
}

fn run_content_search(
    query: &str,
    dir: &Path,
    case_sensitive: bool,
    whole_word: bool,
    show_hidden: bool,
) -> Vec<SearchResult> {
    let mut args: Vec<String> = vec![
        "--no-heading".to_string(),
        "-n".to_string(),
        "--hidden".to_string(),
        "--glob".to_string(),
        "!.git".to_string(),
    ];
    if case_sensitive {
        args.push("--case-sensitive".to_string());
    } else {
        args.push("--ignore-case".to_string());
    }
    if whole_word {
        args.push("--word-regexp".to_string());
    }
    args.push("--".to_string());
    args.push(query.to_string());
    if let Ok(output) = Command::new("rg")
        .args(&args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        return filter_hidden_results(parse_search_output(&stdout, dir), dir, show_hidden);
    }
    Vec::new()
}

fn parse_search_output(output: &str, base_dir: &Path) -> Vec<SearchResult> {
    output
        .lines()
        .filter_map(|line| {
            if line.is_empty() {
                return None;
            }
            let bytes = line.as_bytes();
            let colon_positions: Vec<usize> = bytes
                .iter()
                .enumerate()
                .filter(|&(_, &b)| b == b':')
                .map(|(i, _)| i)
                .collect();
            if colon_positions.len() < 2 {
                return None;
            }
            // Fast path: assume first colon pair is path:line
            let first_num_end = colon_positions[1];
            if let Ok(line_num) = line[colon_positions[0] + 1..first_num_end].parse::<usize>() {
                let path = base_dir.join(&line[..colon_positions[0]]);
                let content = line[colon_positions[1] + 1..].to_string();
                return Some(SearchResult {
                    path,
                    line: line_num,
                    content,
                });
            }
            // Fallback: path contains colons (Windows drive or colons in filename).
            // Find the first :NUMBER: pair that works as a line number.
            for i in 1..colon_positions.len() - 1 {
                let num_start = colon_positions[i] + 1;
                let num_end = colon_positions[i + 1];
                if let Ok(line_num) = line[num_start..num_end].parse::<usize>() {
                    let path = base_dir.join(&line[..colon_positions[i]]);
                    let content = line[colon_positions[i + 1] + 1..].to_string();
                    return Some(SearchResult {
                        path,
                        line: line_num,
                        content,
                    });
                }
            }
            None
        })
        .collect()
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
            entry.path
        }
        _ => return Ok(()),
    };

    edit_file(&filepath, state, terminal)
}

fn apply_file_prompt(state: &mut AppState) {
    let prompt = std::mem::replace(&mut state.file_prompt, FilePrompt::None);
    let result: Result<Option<PathBuf>, io::Error> = match prompt {
        FilePrompt::None | FilePrompt::ActionMenu => return,
        FilePrompt::GitCommit { input, cursor } => {
            let msg = input.trim();
            if msg.is_empty() {
                state.error_message = Some("Commit message cannot be empty".to_string());
                state.file_prompt = FilePrompt::GitCommit { input, cursor };
                return;
            }
            match git_commit_message(&state.current_path, msg) {
                Ok(()) => {
                    state.error_message = None;
                    if let Err(e) = state.load_git_entries() {
                        state.error_message = Some(e.to_string());
                    }
                }
                Err(e) => {
                    state.error_message = Some(e);
                    state.file_prompt = FilePrompt::GitCommit { input, cursor };
                }
            }
            return;
        }
        FilePrompt::NewFile {
            base_dir, input, ..
        } => {
            let res = filesystem::create_file_or_dir(&base_dir, &input, false);
            res.map(|top| {
                if base_dir != state.current_path {
                    state.expanded_dirs.insert(base_dir.clone());
                }
                Some(base_dir.join(top))
            })
        }
        FilePrompt::NewDir {
            base_dir, input, ..
        } => {
            let res = filesystem::create_file_or_dir(&base_dir, &input, true);
            res.map(|top| {
                if base_dir != state.current_path {
                    state.expanded_dirs.insert(base_dir.clone());
                }
                Some(base_dir.join(top))
            })
        }
        FilePrompt::Rename {
            parent_dir,
            original,
            input,
            ..
        } => {
            let old_path = parent_dir.join(&original);
            let res = filesystem::rename_entry(&parent_dir, &original, &input);
            res.map(|new_name| {
                let new_path = parent_dir.join(new_name);
                if state.expanded_dirs.remove(&old_path) {
                    state.expanded_dirs.insert(new_path.clone());
                }
                Some(new_path)
            })
        }
        FilePrompt::ConfirmDelete {
            parent_dir, name, ..
        } => {
            let target = parent_dir.join(&name);
            filesystem::delete_entry(&parent_dir, &name).map(|()| {
                state.expanded_dirs.retain(|p| !p.starts_with(&target));
                None
            })
        }
    };

    match result {
        Ok(select_path) => {
            if let Err(e) = state.refresh() {
                state.error_message = Some(format!("Refresh failed: {}", e));
                return;
            }
            if let Some(target_path) = select_path {
                if let Some(pos) = state.entries.iter().position(|e| e.path == target_path) {
                    state.selected_index = pos;
                } else if !state.show_hidden && target_path.symlink_metadata().is_ok() {
                    // Reveal hidden entries so a newly created/renamed dotfile or hidden entry is visible and selected.
                    state.show_hidden = true;
                    if let Err(e) = state.refresh() {
                        state.error_message = Some(format!("Refresh failed: {}", e));
                        return;
                    }
                    if let Some(pos) = state.entries.iter().position(|e| e.path == target_path) {
                        state.selected_index = pos;
                    }
                }
            }
        }
        Err(e) => {
            state.error_message = Some(e.to_string());
        }
    }
}

fn handle_builtin_edit(state: &mut AppState) {
    let (filepath, start_line) = match state.mode {
        Mode::View => {
            let line = if state.view_diff_state == ViewDiffState::Normal {
                state.view_top_logical_line
            } else {
                0
            };
            (state.view_path.clone(), line)
        }
        Mode::Browse => {
            let Some(entry) = state.selected_entry().cloned() else {
                return;
            };
            if entry.is_dir {
                return;
            }
            (entry.path, 0)
        }
        _ => return,
    };

    match TextBuffer::from_file(&filepath) {
        Ok(mut buf) => {
            buf.jump_to_line(start_line);
            state.cancel_search();
            state.edit_return_mode = state.mode;
            state.edit_buffer = Some(buf);
            state.error_message = None;
            state.mode = Mode::Edit;
        }
        Err(e) => {
            state.error_message = Some(e.to_string());
        }
    }
}

fn exit_edit_mode(state: &mut AppState) {
    state.cancel_search();
    state.goto_line_active = false;
    state.goto_line_query.clear();
    state.goto_line_cursor = 0;
    let return_mode = state.edit_return_mode;
    let edited_path = state.edit_buffer.take().map(|b| b.path);
    state.mode = return_mode;
    let refresh_err = state.refresh().err();

    if return_mode == Mode::View
        && let Some(path) = edited_path
    {
        match state.view_diff_state {
            ViewDiffState::Normal => match viewer::load_file(&path) {
                Ok(content) => {
                    state.view_content = content.content;
                    state.view_is_binary = content.is_binary;
                    state.view_truncated = content.truncated;
                    state.view_line_count = content.line_count;
                    state.view_max_scroll = 0;
                }
                Err(e) => {
                    state.error_message = Some(format!("Cannot reload file: {}", e));
                }
            },
            ViewDiffState::Staged => {
                state.view_content = get_staged_diff(&state.current_path, &path);
                state.view_line_count = state.view_content.lines().count();
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
            }
            ViewDiffState::Unstaged => {
                state.view_content = get_unstaged_diff(&state.current_path, &path);
                state.view_line_count = state.view_content.lines().count();
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
            }
            ViewDiffState::Untracked => {
                state.view_content = get_untracked_diff(&state.current_path, &path);
                state.view_line_count = state.view_content.lines().count();
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
            }
        }
        let (has_staged, has_unstaged, is_untracked) =
            get_file_git_status(&state.current_path, &path);
        state.view_has_staged = has_staged;
        state.view_has_unstaged = has_unstaged;
        state.view_is_untracked = is_untracked;
    }

    if let Some(e) = refresh_err {
        state.error_message = Some(format!("Refresh failed: {}", e));
    }
}

fn edit_file(
    filepath: &Path,
    state: &mut AppState,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> io::Result<()> {
    let Some(editor) = editor::get_editor() else {
        state.error_message =
            Some("No external editor found — set $EDITOR or install edit/nano".to_string());
        return Ok(());
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    let result = editor::open_file(&editor, filepath);

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    *terminal = Terminal::new(backend)?;

    let refresh_err = state.refresh().err();

    if let Err(e) = result {
        state.error_message = Some(format!("Editor error: {}", e));
    } else if let Some(e) = refresh_err {
        state.error_message = Some(format!("Refresh failed: {}", e));
    }

    Ok(())
}

/// Parse `line`, `line:col`, or `:col` into 0-based indices, clamping `0` to `1` (index `0`).
/// A `None` line means keep the current line (for `:col`).
fn parse_goto_target(input: &str) -> Option<(Option<usize>, Option<usize>)> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == ":" {
        return None;
    }
    let mut parts = trimmed.split(':');
    let line_str = parts.next()?;
    let line_idx = if line_str.is_empty() {
        None
    } else {
        let line_num = line_str.parse::<usize>().ok()?;
        Some(line_num.max(1) - 1)
    };

    let col_idx = match parts.next() {
        None | Some("") => None,
        Some(col_str) => {
            let col_num = col_str.parse::<usize>().ok()?;
            Some(col_num.max(1) - 1)
        }
    };

    if parts.next().is_some() {
        return None;
    }

    if line_idx.is_none() && col_idx.is_none() {
        return None;
    }

    Some((line_idx, col_idx))
}

fn is_whole_word(text: &str, query: &str) -> bool {
    text.find(query).is_some_and(|byte_pos| {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let chars: Vec<char> = text.chars().collect();
        let query_chars: Vec<char> = query.chars().collect();
        let char_pos = text[..byte_pos].chars().count();
        let before_ok = char_pos == 0 || !is_word(chars[char_pos - 1]);
        let after_ok = char_pos + query_chars.len() >= chars.len()
            || !is_word(chars[char_pos + query_chars.len()]);
        before_ok && after_ok
    })
}

#[cfg(test)]
mod tests {
    use super::{SearchResult, filter_hidden_results, parse_goto_target};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn parse_goto_line_and_col() {
        assert_eq!(parse_goto_target("42"), Some((Some(41), None)));
        assert_eq!(parse_goto_target("100:35"), Some((Some(99), Some(34))));
        assert_eq!(parse_goto_target("0"), Some((Some(0), None)));
        assert_eq!(parse_goto_target("10:0"), Some((Some(9), Some(0))));
        assert_eq!(parse_goto_target("0:0"), Some((Some(0), Some(0))));
        assert_eq!(parse_goto_target("12:"), Some((Some(11), None)));
        assert_eq!(parse_goto_target(":5"), Some((None, Some(4))));
        assert_eq!(parse_goto_target(":0"), Some((None, Some(0))));
        assert_eq!(parse_goto_target(":"), None);
        assert_eq!(parse_goto_target(""), None);
        assert_eq!(parse_goto_target("1:2:3"), None);
        assert_eq!(parse_goto_target("abc"), None);
    }

    #[test]
    fn filter_hidden_search_results_respects_os_flags() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("peek_search_hidden_test_{}", nanos));
        let normal_dir = dir.join(".cargo_test");
        std::fs::create_dir_all(&normal_dir).unwrap();
        let dot_file = normal_dir.join("config.toml");
        std::fs::write(&dot_file, "ok").unwrap();

        let make_res = |path: PathBuf| SearchResult {
            path,
            line: 0,
            content: String::new(),
        };

        #[cfg(windows)]
        {
            let hidden_file = dir.join("secret.txt");
            std::fs::write(&hidden_file, "shh").unwrap();
            let hidden_dir = dir.join("hidden_sub");
            std::fs::create_dir_all(&hidden_dir).unwrap();
            let nested = hidden_dir.join("inside.txt");
            std::fs::write(&nested, "deep").unwrap();

            for target in [&dir, &hidden_file, &hidden_dir] {
                let status = std::process::Command::new("attrib")
                    .args(["+h", target.to_str().unwrap()])
                    .status()
                    .expect("failed to run attrib");
                assert!(status.success(), "attrib +h failed for {:?}", target);
            }

            let all = vec![
                make_res(dot_file.clone()),
                make_res(hidden_file.clone()),
                make_res(nested.clone()),
            ];

            // Even with base_dir itself hidden, dot_file stays; hidden file & ancestor dir are skipped.
            let filtered = filter_hidden_results(all.clone(), &dir, false);
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].path, dot_file);

            // With show_hidden=true, everything is kept.
            let unfiltered = filter_hidden_results(all, &dir, true);
            assert_eq!(unfiltered.len(), 3);
        }

        #[cfg(not(windows))]
        {
            let filtered = filter_hidden_results(vec![make_res(dot_file.clone())], &dir, false);
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].path, dot_file);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
