mod actions;
mod runners;
mod search;

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::events::{self, Action};
use crate::state::{
    AppState, FilePrompt, Mode, PREVIEW_MIN_WIDTH, SearchMode, ViewDiffState, backspace_at,
    delete_at, insert_char_at,
};
use crate::ui;

use actions::{
    apply_file_prompt, exit_edit_mode, handle_builtin_edit, handle_copy_path, handle_edit,
    handle_git_log, handle_git_open, handle_git_toggle_stage, handle_open, handle_view_git_cycle,
    is_readonly_git_view, read_system_clipboard, write_osc52,
};
use runners::{
    BrowseGitRunner, GitRefreshRunner, PreviewRunner, SearchRunner, ViewRefreshRunner,
    open_search_result, poll_view_live_update,
};

const FAST_SCROLL_STEP: usize = 10;
const HORIZONTAL_PAN_STEP: usize = 4;
const FAST_HORIZONTAL_PAN_STEP: usize = 16;
const PREVIEW_LEFT_GUARD: Duration = Duration::from_millis(250);

pub fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, dir: &Path) -> io::Result<()> {
    let current_dir = dir.to_path_buf();
    let mut state = AppState::new(current_dir);
    state.refresh()?;
    let mut last_git_refresh = Instant::now();
    let mut last_view_poll = Instant::now();
    let mut last_preview_left: Option<Instant> = None;
    let mut search_runner = SearchRunner::new();
    let mut git_runner = GitRefreshRunner::new();
    let mut view_runner = ViewRefreshRunner::new();
    let mut preview_runner = PreviewRunner::new();
    let mut browse_git_runner = BrowseGitRunner::new();

    loop {
        git_runner.poll(&mut state);
        if state.mode == Mode::GitStatus
            && state.file_prompt == FilePrompt::None
            && last_git_refresh.elapsed() >= git_runner.interval
        {
            // Keep any existing error message visible so users can read failed commit/stage errors.
            git_runner.dispatch(&state.current_path);
            last_git_refresh = Instant::now();
        }

        view_runner.poll(&mut state);
        poll_view_live_update(&mut state, &mut last_view_poll, &mut view_runner);

        search_runner.poll(&mut state)?;

        let term_width = terminal.size()?.width;
        preview_runner.sync(&mut state, term_width);
        preview_runner.poll(&mut state);

        browse_git_runner.poll(&mut state);
        browse_git_runner.sync(&mut state);

        if state
            .status_notice
            .as_ref()
            .is_some_and(|(_, expires)| Instant::now() >= *expires)
        {
            state.status_notice = None;
        }

        terminal.draw(|frame| ui::render(frame, &mut state))?;

        let action = events::poll_action(
            Duration::from_millis(50),
            state.mode,
            state.search_mode,
            state.goto_line_active,
            state.prompt_mode(),
        )?;

        if !matches!(
            action,
            Action::CollapseOrParent | Action::Left | Action::None
        ) {
            last_preview_left = None;
        }

        let edit_focused = state.mode == Mode::Edit
            && state.search_mode == SearchMode::Off
            && !state.goto_line_active
            && state.file_prompt == FilePrompt::None;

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
                        search_runner.cancel_pending();
                        state.cancel_search();
                    } else if backspace_at(&mut state.search_query, &mut state.search_cursor) {
                        search_runner.schedule_or_run(&mut state);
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
                    search_runner.cancel_pending();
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
                            exit_edit_mode(&mut state, &mut view_runner);
                        }
                    } else {
                        exit_edit_mode(&mut state, &mut view_runner);
                    }
                } else if state.mode == Mode::View {
                    exit_view_mode(&mut state, &mut view_runner, &mut last_git_refresh);
                } else if state.mode == Mode::GitStatus {
                    if state.preview.open
                        && state.preview.focused
                        && term_width >= PREVIEW_MIN_WIDTH
                    {
                        state.preview.focused = false;
                    } else {
                        git_runner.cancel_pending();
                        preview_runner.cancel_pending();
                        state.close_preview();
                        state.git_loading = false;
                        state.error_message = None;
                        state.mode = Mode::Browse;
                        browse_git_runner.mark_dirty();
                    }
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
                let combined_diff = state
                    .view_file_status
                    .as_deref()
                    .is_some_and(|s| s.ends_with("(All)"));
                if state.mode == Mode::View
                    && !state.view_is_binary
                    && !state.view_loading
                    && !combined_diff
                {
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
                if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                    && state.search_mode == SearchMode::Off
                {
                    state.preview_scroll_up(FAST_SCROLL_STEP);
                } else {
                    match state.mode {
                        Mode::Browse => state.up_by(FAST_SCROLL_STEP),
                        Mode::View => state.view_scroll_up_by(FAST_SCROLL_STEP),
                        Mode::GitStatus => state.git_up_by(FAST_SCROLL_STEP),
                        Mode::Edit => {
                            if let Some(buf) = state.edit_buffer.as_mut()
                                && !buf.confirm_exit
                            {
                                buf.clear_selection();
                                buf.move_page_up(FAST_SCROLL_STEP + 2);
                            }
                        }
                    }
                }
            }
            Action::FastDown => {
                state.error_message = None;
                if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                    && state.search_mode == SearchMode::Off
                {
                    state.preview_scroll_down(FAST_SCROLL_STEP);
                } else {
                    match state.mode {
                        Mode::Browse => state.down_by(FAST_SCROLL_STEP),
                        Mode::View => state.view_scroll_down_by(FAST_SCROLL_STEP),
                        Mode::GitStatus => state.git_down_by(FAST_SCROLL_STEP),
                        Mode::Edit => {
                            if let Some(buf) = state.edit_buffer.as_mut()
                                && !buf.confirm_exit
                            {
                                buf.clear_selection();
                                buf.move_page_down(FAST_SCROLL_STEP + 2);
                            }
                        }
                    }
                }
            }
            Action::FastLeft => {
                if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                    && state.search_mode == SearchMode::Off
                {
                    state.preview_pan_left(FAST_HORIZONTAL_PAN_STEP);
                } else if state.mode == Mode::View {
                    state.view_pan_left(FAST_HORIZONTAL_PAN_STEP);
                }
            }
            Action::FastRight => {
                if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                    && state.search_mode == SearchMode::Off
                {
                    state.preview_pan_right(FAST_HORIZONTAL_PAN_STEP);
                } else if state.mode == Mode::View {
                    state.view_pan_right(FAST_HORIZONTAL_PAN_STEP);
                }
            }
            Action::Up => {
                if state.mode == Mode::Edit && state.search_mode == SearchMode::Off {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.clear_selection();
                        buf.move_up();
                    }
                } else if state.search_mode == SearchMode::FileName
                    || state.search_mode == SearchMode::RepoContent
                {
                    state.search_up();
                } else if state.search_mode == SearchMode::InFile {
                    state.prev_infile_match();
                } else if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                {
                    state.preview_scroll_up(1);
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
                        buf.clear_selection();
                        buf.move_down();
                    }
                } else if state.search_mode == SearchMode::FileName
                    || state.search_mode == SearchMode::RepoContent
                {
                    state.search_down();
                } else if state.search_mode == SearchMode::InFile {
                    state.next_infile_match();
                } else if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                {
                    state.preview_scroll_down(1);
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
                        buf.clear_selection();
                        buf.move_left();
                    }
                } else if state.mode == Mode::View {
                    let now = Instant::now();
                    let is_held_repeat = last_preview_left
                        .is_some_and(|t| now.duration_since(t) < PREVIEW_LEFT_GUARD);
                    if !state.view_wrap && state.view_hscroll > 0 {
                        state.view_pan_left(HORIZONTAL_PAN_STEP);
                        last_preview_left = Some(now);
                    } else if is_held_repeat {
                        // Stop cleanly at column 0 while holding Left; require a fresh press to exit.
                        last_preview_left = Some(now);
                    } else {
                        exit_view_mode(&mut state, &mut view_runner, &mut last_git_refresh);
                        last_preview_left = None;
                    }
                }
            }
            Action::PanLeft => {
                if state.mode == Mode::View {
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
                        buf.clear_selection();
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
                    if let Some(entry) = state.selected_entry() {
                        if entry.is_dir {
                            state.toggle_expand_selected();
                        } else if term_width >= PREVIEW_MIN_WIDTH {
                            if !state.preview.open {
                                state.preview.open = true;
                            } else if !state.preview.focused && state.preview.target.is_some() {
                                state.preview.focused = true;
                            } else if state.preview.focused {
                                state.preview_pan_right(HORIZONTAL_PAN_STEP);
                            }
                        } else {
                            handle_open(&mut state)?;
                        }
                    }
                } else if state.mode == Mode::GitStatus
                    && let Some(entry) = state.git_entries.get(state.git_selected)
                {
                    if entry.is_header {
                        state.git_toggle_expand_selected();
                    } else if term_width >= PREVIEW_MIN_WIDTH {
                        if !state.preview.open {
                            state.preview.open = true;
                        } else if !state.preview.focused && state.preview.target.is_some() {
                            state.preview.focused = true;
                        } else if state.preview.focused {
                            state.preview_pan_right(HORIZONTAL_PAN_STEP);
                        }
                    } else {
                        handle_git_open(&mut state, &mut view_runner)?;
                    }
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
                if matches!(state.mode, Mode::Browse | Mode::GitStatus)
                    && state.search_mode == SearchMode::Off
                {
                    if state.preview.open {
                        let now = Instant::now();
                        let is_held_repeat = last_preview_left
                            .is_some_and(|t| now.duration_since(t) < PREVIEW_LEFT_GUARD);
                        if state.preview.focused && term_width >= PREVIEW_MIN_WIDTH {
                            if state.preview.hscroll > 0 {
                                state.preview_pan_left(HORIZONTAL_PAN_STEP);
                                last_preview_left = Some(now);
                            } else if is_held_repeat {
                                // Stop cleanly at column 0 while holding Left; require a fresh press to leave.
                                last_preview_left = Some(now);
                            } else {
                                state.preview.focused = false;
                                last_preview_left = Some(now);
                            }
                        } else if is_held_repeat {
                            // Don't close immediately on a held Left repeat right after leaving preview.
                            last_preview_left = Some(now);
                        } else {
                            preview_runner.cancel_pending();
                            state.close_preview();
                            last_preview_left = None;
                        }
                    } else if state.mode == Mode::Browse {
                        state.collapse_or_parent();
                    } else {
                        state.git_collapse_or_header();
                    }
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
                } else if state.mode == Mode::Edit {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.clear_selection();
                        buf.move_home();
                    }
                } else if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                {
                    state.error_message = None;
                    state.preview.scroll = 0;
                } else {
                    state.error_message = None;
                    match state.mode {
                        Mode::Browse => {
                            state.selected_index = 0;
                            state.scroll_offset = 0;
                        }
                        Mode::View => {
                            state.view_scroll = 0;
                        }
                        Mode::GitStatus => {
                            state.git_selected = 0;
                            state.git_scroll = 0;
                        }
                        Mode::Edit => {}
                    }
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
                } else if state.mode == Mode::Edit {
                    if let Some(buf) = state.edit_buffer.as_mut()
                        && !buf.confirm_exit
                    {
                        buf.clear_selection();
                        buf.move_end();
                    }
                } else if state.preview.open
                    && state.preview.focused
                    && term_width >= PREVIEW_MIN_WIDTH
                    && matches!(state.mode, Mode::Browse | Mode::GitStatus)
                {
                    state.error_message = None;
                    state.preview.scroll = state.preview.max_scroll;
                } else {
                    state.error_message = None;
                    match state.mode {
                        Mode::Browse => {
                            if !state.entries.is_empty() {
                                state.selected_index = state.entries.len() - 1;
                            }
                        }
                        Mode::View => {
                            state.view_scroll = state.view_max_scroll;
                        }
                        Mode::GitStatus => {
                            if !state.git_entries.is_empty() {
                                state.git_selected = state.git_entries.len() - 1;
                            }
                        }
                        Mode::Edit => {}
                    }
                }
            }
            Action::PageUp => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.clear_selection();
                    buf.move_page_up(state.edit_viewport_height);
                }
            }
            Action::PageDown => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.clear_selection();
                    buf.move_page_down(state.edit_viewport_height);
                }
            }
            Action::WordLeft => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.clear_selection();
                    buf.move_word_left();
                }
            }
            Action::WordRight => {
                if let Some(buf) = state.edit_buffer.as_mut()
                    && state.mode == Mode::Edit
                    && !buf.confirm_exit
                {
                    buf.clear_selection();
                    buf.move_word_right();
                }
            }
            Action::SelectLeft => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_left();
                }
            }
            Action::SelectRight => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_right();
                }
            }
            Action::SelectUp => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_up();
                }
            }
            Action::SelectDown => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_down();
                }
            }
            Action::SelectHome => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_home();
                }
            }
            Action::SelectEnd => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_end();
                }
            }
            Action::SelectWordLeft => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_word_left();
                }
            }
            Action::SelectWordRight => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_word_right();
                }
            }
            Action::SelectFastUp => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_page_up(FAST_SCROLL_STEP + 2);
                }
            }
            Action::SelectFastDown => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.begin_or_keep_selection();
                    buf.move_page_down(FAST_SCROLL_STEP + 2);
                }
            }
            Action::SelectAll => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    buf.select_all();
                }
            }
            Action::Copy => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    let (text, _) = buf.copy_text();
                    state.edit_clipboard = text.clone();
                    if let Err(e) = write_osc52(terminal, &text) {
                        buf.status_message = Some(format!("Copy failed: {}", e));
                    }
                }
            }
            Action::Cut => {
                if edit_focused
                    && let Some(buf) = state.edit_buffer.as_mut()
                    && !buf.confirm_exit
                {
                    let (text, _) = buf.cut_text();
                    if !text.is_empty() {
                        state.edit_clipboard = text.clone();
                        if let Err(e) = write_osc52(terminal, &text) {
                            buf.status_message = Some(format!("Cut failed: {}", e));
                        }
                    }
                }
            }
            Action::Paste => {
                let pasted = read_system_clipboard()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        (!state.edit_clipboard.is_empty()).then(|| state.edit_clipboard.clone())
                    });
                if let Some(text) = pasted {
                    paste_into_focused(&mut state, &text, &mut search_runner);
                }
            }
            Action::PasteText(text) => {
                paste_into_focused(&mut state, &text, &mut search_runner);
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
                        search_runner.schedule_or_run(&mut state);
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
                    if matches!(state.file_prompt, FilePrompt::ConfirmDiscard { .. }) {
                        git_runner.cancel_pending();
                        git_runner.reset_interval();
                        last_git_refresh = Instant::now();
                    }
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
                    SearchMode::FileName | SearchMode::RepoContent => {
                        if search_runner.request_open(&mut state)
                            && let Some(result) = state.search_result_entry().cloned()
                        {
                            open_search_result(&mut state, &mut search_runner, result)?;
                        }
                    }
                    SearchMode::InFile => {
                        if state.mode == Mode::Edit {
                            state.next_infile_match();
                        }
                    }
                    SearchMode::Off => match state.mode {
                        Mode::Browse => handle_open(&mut state)?,
                        Mode::GitStatus => handle_git_open(&mut state, &mut view_runner)?,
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
                        exit_edit_mode(&mut state, &mut view_runner);
                    }
                } else if state.search_mode != SearchMode::Off {
                    insert_char_at(&mut state.search_query, &mut state.search_cursor, c);
                    search_runner.schedule_or_run(&mut state);
                }
            }
            Action::ActivateSearch => {
                search_runner.cancel_pending();
                match state.mode {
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
                }
            }
            Action::RepoSearch => {
                if state.mode == Mode::Browse {
                    search_runner.cancel_pending();
                    state.enter_content_search();
                }
            }
            Action::ParentDir => {
                if state.mode == Mode::Browse && state.search_mode == SearchMode::Off {
                    if state.preview.open
                        && state.preview.focused
                        && term_width >= PREVIEW_MIN_WIDTH
                    {
                        state.preview.focused = false;
                    } else {
                        state.go_to_parent();
                    }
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
            Action::CopyPath => {
                if state.search_mode == SearchMode::Off {
                    handle_copy_path(&mut state, terminal);
                }
            }
            Action::ToggleCaseSensitive => {
                state.toggle_case_sensitive();
                search_runner.dispatch_now(&mut state);
            }
            Action::ToggleWholeWord => {
                state.toggle_whole_word();
                search_runner.dispatch_now(&mut state);
            }
            Action::GitMode => {
                if state.is_git_repo {
                    if state.mode == Mode::Browse {
                        state.mode = Mode::GitStatus;
                        state.git_entries.clear();
                        state.git_groups_cache = (Vec::new(), Vec::new(), Vec::new());
                        state.git_status_truncated = false;
                        state.git_selected = 0;
                        state.git_scroll = 0;
                        state.git_loading = true;
                        state.error_message = None;
                        preview_runner.cancel_pending();
                        state.close_preview();
                        git_runner.cancel_pending();
                        git_runner.reset_interval();
                        git_runner.dispatch(&state.current_path);
                        last_git_refresh = Instant::now();
                    } else if state.mode == Mode::View {
                        handle_view_git_cycle(&mut state, &mut view_runner);
                    }
                }
            }
            Action::GitToggleStage => {
                if state.mode == Mode::GitStatus {
                    git_runner.cancel_pending();
                    git_runner.reset_interval();
                    handle_git_toggle_stage(&mut state);
                    state.invalidate_preview();
                    last_git_refresh = Instant::now();
                }
            }
            Action::GitDiscard => {
                if state.mode == Mode::GitStatus {
                    match state.git_entries.get(state.git_selected).cloned() {
                        Some(entry)
                            if !entry.is_header
                                && entry.category == crate::state::GitCategory::Unstaged
                                && (entry.is_intent_to_add
                                    || crate::git::is_intent_to_add(
                                        &state.current_path,
                                        &entry.path,
                                    )) =>
                        {
                            state.error_message =
                                Some("Cannot discard an intent-to-add file".to_string());
                        }
                        Some(entry)
                            if !entry.is_header
                                && entry.category == crate::state::GitCategory::Unstaged =>
                        {
                            state.error_message = None;
                            state.file_prompt = FilePrompt::ConfirmDiscard {
                                path: entry.path,
                                display_path: entry.display_path,
                            };
                        }
                        _ => {
                            state.error_message =
                                Some("Select an unstaged file to discard".to_string());
                        }
                    }
                }
            }
            Action::GitRefresh => {
                if state.mode == Mode::GitStatus {
                    git_runner.cancel_pending();
                    git_runner.reset_interval();
                    match state.refresh_git_preserving_selection() {
                        Ok(()) => state.error_message = None,
                        Err(e) => state.error_message = Some(e.to_string()),
                    }
                    state.invalidate_preview();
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
                    handle_git_log(&mut state, &mut view_runner);
                }
            }
            Action::None => {}
        }
    }

    Ok(())
}

/// Route pasted text to whichever text input currently has focus (prompt, go-to-line, search, or editor).
fn paste_into_focused(state: &mut AppState, text: &str, search_runner: &mut SearchRunner) {
    if !matches!(state.file_prompt, FilePrompt::None) {
        match &mut state.file_prompt {
            FilePrompt::NewFile { input, cursor, .. }
            | FilePrompt::NewDir { input, cursor, .. }
            | FilePrompt::Rename { input, cursor, .. }
            | FilePrompt::GitCommit { input, cursor } => {
                for c in text.chars().filter(|c| *c != '\r' && *c != '\n') {
                    insert_char_at(input, cursor, c);
                }
            }
            _ => {}
        }
    } else if state.goto_line_active {
        for c in text.chars() {
            let allow = if c == ':' {
                state.mode == Mode::Edit && !state.goto_line_query.contains(':')
            } else {
                c.is_ascii_digit()
            };
            if allow && state.goto_line_query.len() < 16 {
                insert_char_at(&mut state.goto_line_query, &mut state.goto_line_cursor, c);
            }
        }
    } else if state.search_mode != SearchMode::Off {
        let mut changed = false;
        for c in text.chars().filter(|c| *c != '\r' && *c != '\n') {
            insert_char_at(&mut state.search_query, &mut state.search_cursor, c);
            changed = true;
        }
        if changed {
            search_runner.schedule_or_run(state);
        }
    } else if state.mode == Mode::Edit
        && let Some(buf) = state.edit_buffer.as_mut()
        && !buf.confirm_exit
    {
        buf.paste_text(text);
    }
}

/// Exit full Viewer/Diff mode back to Browse or Git Status.
fn exit_view_mode(
    state: &mut AppState,
    view_runner: &mut ViewRefreshRunner,
    last_git_refresh: &mut Instant,
) {
    view_runner.cancel_pending();
    state.goto_line_active = false;
    state.goto_line_query.clear();
    state.error_message = None;
    state.view_diff_state = ViewDiffState::Normal;
    if state.view_from_git {
        state.mode = Mode::GitStatus;
        *last_git_refresh = Instant::now();
    } else {
        state.mode = Mode::Browse;
    }
}

/// Parse `line`, `line:col`, or `:col` into 0-based indices.
/// Line and column numbers start at 1. `0` is rejected.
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
        if line_num == 0 {
            return None;
        }
        Some(line_num - 1)
    };

    let col_idx = match parts.next() {
        None | Some("") => None,
        Some(col_str) => {
            let col_num = col_str.parse::<usize>().ok()?;
            if col_num == 0 {
                return None;
            }
            Some(col_num - 1)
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

#[cfg(test)]
mod tests {
    use super::parse_goto_target;
    use super::runners::{ViewRefreshRunner, apply_view_reload, poll_view_live_update};
    use super::search::filter_hidden_results;
    use crate::state::SearchResult;
    use crate::state::{AppState, ViewDiffState};
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn live_view_reload_only_sets_notice_when_content_changes() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("peek_live_view_test_{}", nanos));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "v1\n").unwrap();

        let mut state = AppState::new(dir.clone());
        state.enter_view(
            file.clone(),
            "v1\n".to_string(),
            ViewDiffState::Normal,
            false,
            None,
            false,
        );
        state.refresh_view_signature();

        // Same content should not trigger an update notice.
        assert!(!apply_view_reload(
            &mut state,
            "v1\n".to_string(),
            false,
            false,
            1,
            "File updated on disk"
        ));
        assert!(state.view_update_notice.is_none());

        // Write a different length/content so metadata signature definitely changes.
        std::fs::write(&file, "v2 updated\n").unwrap();
        let mut runner = ViewRefreshRunner::new();
        let mut last_poll = Instant::now() - Duration::from_secs(1);
        poll_view_live_update(&mut state, &mut last_poll, &mut runner);
        let deadline = Instant::now() + Duration::from_secs(2);
        while state.view_content != "v2 updated\n" && Instant::now() < deadline {
            runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.view_content, "v2 updated\n");
        assert!(
            state
                .view_update_notice
                .as_ref()
                .is_some_and(|(m, _)| m == "File updated on disk")
        );

        // If another refresh is already in flight, polling must NOT advance view_signature
        // so the newer change is retried once the in-flight refresh finishes.
        std::fs::write(&file, "v3 longer content\n").unwrap();
        let prev_sig = state.view_signature.clone();
        runner.in_flight = true;
        let mut last_poll = Instant::now() - Duration::from_secs(1);
        poll_view_live_update(&mut state, &mut last_poll, &mut runner);
        assert_eq!(state.view_signature, prev_sig);
        runner.in_flight = false;
        let mut last_poll = Instant::now() - Duration::from_secs(1);
        poll_view_live_update(&mut state, &mut last_poll, &mut runner);
        let deadline = Instant::now() + Duration::from_secs(2);
        while state.view_content != "v3 longer content\n" && Instant::now() < deadline {
            runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.view_content, "v3 longer content\n");

        // If the open file disappears (reload fails), view_signature must NOT advance
        // so the viewer retries automatically if the file reappears.
        let sig_before_remove = state.view_signature.clone();
        std::fs::remove_file(&file).unwrap();
        let mut last_poll = Instant::now() - Duration::from_secs(1);
        poll_view_live_update(&mut state, &mut last_poll, &mut runner);
        let deadline = Instant::now() + Duration::from_secs(2);
        while runner.in_flight && Instant::now() < deadline {
            runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!runner.in_flight);
        assert_eq!(state.view_signature, sig_before_remove);
        assert_eq!(state.view_content, "v3 longer content\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_git_refresh_interval_backs_off_for_slow_and_truncated_status() {
        use super::runners::next_git_refresh_interval;
        assert_eq!(
            next_git_refresh_interval(Duration::from_millis(50), false),
            Duration::from_secs(2)
        );
        assert_eq!(
            next_git_refresh_interval(Duration::from_secs(1), false),
            Duration::from_secs(5)
        );
        assert_eq!(
            next_git_refresh_interval(Duration::from_millis(50), true),
            Duration::from_secs(15)
        );
        assert_eq!(
            next_git_refresh_interval(Duration::from_secs(10), true),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn live_view_reload_preserves_infile_search_position() {
        let mut state = AppState::new(std::env::temp_dir());
        state.enter_view(
            PathBuf::from("sample.txt"),
            "alpha one\nmid\nalpha two\n".to_string(),
            ViewDiffState::Normal,
            false,
            None,
            false,
        );
        state.enter_infile_search();
        state.search_query = "alpha".to_string();
        state.update_infile_search();
        assert_eq!(state.search_matches.len(), 2);
        state.next_infile_match();
        assert_eq!(state.search_current_match, 1);
        state.view_pending_line = None;

        assert!(apply_view_reload(
            &mut state,
            "alpha one\nmid edited\nalpha two\nalpha three\n".to_string(),
            false,
            false,
            4,
            "File updated on disk"
        ));
        assert_eq!(state.search_matches.len(), 3);
        assert_eq!(state.search_current_match, 1);
        assert_eq!(state.view_pending_line, None);
    }

    #[test]
    fn parse_goto_line_and_col() {
        assert_eq!(parse_goto_target("42"), Some((Some(41), None)));
        assert_eq!(parse_goto_target("100:35"), Some((Some(99), Some(34))));
        assert_eq!(parse_goto_target("0"), None);
        assert_eq!(parse_goto_target("10:0"), None);
        assert_eq!(parse_goto_target("0:0"), None);
        assert_eq!(parse_goto_target("12:"), Some((Some(11), None)));
        assert_eq!(parse_goto_target(":5"), Some((None, Some(4))));
        assert_eq!(parse_goto_target(":0"), None);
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

    #[test]
    fn view_git_cycle_loads_async_for_browse_and_git_status_views() {
        use super::actions::handle_view_git_cycle;
        use std::process::Command;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("peek_view_git_cycle_test_{}", nanos));
        std::fs::create_dir_all(&dir).unwrap();
        let git_ok = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .expect("git command failed to spawn");
            assert!(status.success(), "git {:?} failed", args);
        };
        git_ok(&["init"]);
        git_ok(&["config", "user.email", "test@example.com"]);
        git_ok(&["config", "user.name", "Test"]);
        let file = dir.join("tracked.txt");
        std::fs::write(&file, "base\n").unwrap();
        git_ok(&["add", "tracked.txt"]);
        git_ok(&["commit", "-m", "init"]);

        // Create both staged and unstaged edits.
        std::fs::write(&file, "staged\n").unwrap();
        git_ok(&["add", "tracked.txt"]);
        std::fs::write(&file, "unstaged\n").unwrap();

        let wait_loaded = |state: &mut AppState, runner: &mut ViewRefreshRunner| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while state.view_loading && Instant::now() < deadline {
                runner.poll(state);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!state.view_loading, "view stayed stuck loading");
        };

        // 1. Opened from Browse: cycles Normal -> Unstaged -> Staged -> Normal.
        let mut state = AppState::new(dir.clone());
        state.enter_view(
            file.clone(),
            "unstaged\n".to_string(),
            ViewDiffState::Normal,
            false,
            None,
            false,
        );
        let mut runner = ViewRefreshRunner::new();

        handle_view_git_cycle(&mut state, &mut runner);
        assert!(state.view_loading);
        assert_eq!(state.view_content, "Loading…");
        wait_loaded(&mut state, &mut runner);
        assert_eq!(state.view_diff_state, ViewDiffState::Unstaged);
        assert_eq!(state.view_file_status.as_deref(), Some("Unstaged"));
        assert!(state.view_content.contains("+unstaged"));

        handle_view_git_cycle(&mut state, &mut runner);
        assert!(state.view_loading);
        wait_loaded(&mut state, &mut runner);
        assert_eq!(state.view_diff_state, ViewDiffState::Staged);
        assert_eq!(state.view_file_status.as_deref(), Some("Staged"));
        assert!(state.view_content.contains("+staged"));

        handle_view_git_cycle(&mut state, &mut runner);
        assert!(state.view_loading);
        wait_loaded(&mut state, &mut runner);
        assert_eq!(state.view_diff_state, ViewDiffState::Normal);
        assert_eq!(state.view_file_status, None);
        assert_eq!(state.view_content, "unstaged\n");

        // 2. Opened from Git Status: toggles Staged -> Normal -> Staged.
        state.enter_view(
            file.clone(),
            "initial\n".to_string(),
            ViewDiffState::Staged,
            true,
            Some("Staged".to_string()),
            false,
        );
        handle_view_git_cycle(&mut state, &mut runner);
        assert!(state.view_loading);
        assert_eq!(state.view_diff_state, ViewDiffState::Normal);
        assert_eq!(state.view_file_status.as_deref(), Some("Staged"));
        wait_loaded(&mut state, &mut runner);
        assert_eq!(state.view_content, "unstaged\n");

        handle_view_git_cycle(&mut state, &mut runner);
        assert!(state.view_loading);
        assert_eq!(state.view_diff_state, ViewDiffState::Staged);
        wait_loaded(&mut state, &mut runner);
        assert!(state.view_content.contains("+staged"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_edit_mode_reloads_diff_async_and_git_runner_clears_loading() {
        use super::actions::exit_edit_mode;
        use super::runners::GitRefreshRunner;
        use crate::buffer::TextBuffer;
        use crate::state::Mode;
        use std::process::Command;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("peek_async_edit_git_test_{}", nanos));
        std::fs::create_dir_all(&dir).unwrap();
        let git_ok = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .expect("git command failed to spawn");
            assert!(status.success(), "git {:?} failed", args);
        };
        git_ok(&["init"]);
        git_ok(&["config", "user.email", "test@example.com"]);
        git_ok(&["config", "user.name", "Test"]);
        let file = dir.join("note.txt");
        std::fs::write(&file, "before\n").unwrap();
        git_ok(&["add", "note.txt"]);
        git_ok(&["commit", "-m", "init"]);

        // 1. Async initial Git status load via GitRefreshRunner.
        std::fs::write(&file, "after\n").unwrap();
        let mut state = AppState::new(dir.clone());
        state.mode = Mode::GitStatus;
        state.git_loading = true;
        let mut git_runner = GitRefreshRunner::new();
        git_runner.dispatch(&dir);
        let deadline = Instant::now() + Duration::from_secs(3);
        while state.git_loading && Instant::now() < deadline {
            git_runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!state.git_loading);
        assert!(!state.git_entries.is_empty());
        assert_eq!(state.git_selected, 1);
        assert!(!state.git_entries[state.git_selected].is_header);

        // 2. Exiting Quick Edit from an unstaged diff view reloads the diff asynchronously.
        state.enter_view(
            file.clone(),
            "old diff\n".to_string(),
            ViewDiffState::Unstaged,
            true,
            Some("Unstaged".to_string()),
            false,
        );
        state.edit_return_mode = Mode::View;
        state.edit_buffer = Some(TextBuffer::from_file(&file).unwrap());
        state.mode = Mode::Edit;
        let mut view_runner = ViewRefreshRunner::new();
        exit_edit_mode(&mut state, &mut view_runner);
        assert_eq!(state.mode, Mode::View);
        assert!(state.view_loading);
        assert_eq!(state.view_content, "Loading…");
        let deadline = Instant::now() + Duration::from_secs(3);
        while state.view_loading && Instant::now() < deadline {
            view_runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!state.view_loading);
        assert!(state.view_content.contains("+after"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
