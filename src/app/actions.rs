use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::buffer::TextBuffer;
use crate::editor;
use crate::filesystem;
use crate::git;
use crate::state::{AppState, FilePrompt, Mode, SearchMode, ViewDiffState};
use crate::theme;
use crate::viewer;

use super::runners::{ViewRefreshJob, ViewRefreshRunner};

pub(super) fn open_entry(state: &mut AppState, filepath: PathBuf) -> io::Result<()> {
    if filepath.is_dir() {
        state.enter_directory_path(filepath);
        return Ok(());
    }
    match viewer::load_file(&filepath) {
        Ok(content) => {
            let (has_staged, has_unstaged, is_untracked) =
                git::get_file_git_status(&state.current_path, &filepath, None);
            state.enter_view(
                filepath,
                content.content,
                ViewDiffState::Normal,
                false,
                None,
                content.truncated,
            );
            state.view_is_binary = content.is_binary;
            state.view_line_count = content.line_count;
            state.view_has_staged = has_staged;
            state.view_has_unstaged = has_unstaged;
            state.view_is_untracked = is_untracked;
            state.refresh_view_signature();
        }
        Err(e) => {
            state.error_message = Some(format!("Cannot read file: {}", e));
        }
    }
    Ok(())
}

pub(super) fn handle_open(state: &mut AppState) -> io::Result<()> {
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

pub(super) fn handle_git_open(
    state: &mut AppState,
    view_runner: &mut ViewRefreshRunner,
) -> io::Result<()> {
    if state.git_entries.is_empty() {
        return Ok(());
    }
    let entry = state.git_entries[state.git_selected].clone();
    if entry.is_header {
        let (diff_state, file_status) = match entry.display_path.as_str() {
            "Staged Changes" => (ViewDiffState::Staged, "Staged (All)"),
            "Unstaged Changes" => (ViewDiffState::Unstaged, "Unstaged (All)"),
            "Untracked Files" => (ViewDiffState::Untracked, "Untracked (All)"),
            _ => return Ok(()),
        };
        state.enter_view(
            state.root_path.clone(),
            "Loading…".to_string(),
            diff_state,
            true,
            Some(file_status.to_string()),
            false,
        );
        state.view_loading = true;
        view_runner.cancel_pending();
        view_runner.dispatch(
            ViewRefreshJob::CombinedDiff {
                dir: state.current_path.clone(),
                diff_state,
            },
            None,
            None,
        );
        return Ok(());
    }

    let path = entry.path;
    if entry.category == crate::state::GitCategory::Untracked && path.is_dir() {
        state.error_message = Some("Cannot diff an untracked directory directly".to_string());
        return Ok(());
    }
    let (diff_state, file_status) = match entry.category {
        crate::state::GitCategory::Staged => (ViewDiffState::Staged, "Staged"),
        crate::state::GitCategory::Unstaged => (ViewDiffState::Unstaged, "Unstaged"),
        crate::state::GitCategory::Untracked => (ViewDiffState::Untracked, "Untracked"),
        _ => return Ok(()),
    };
    let dir = state.current_path.clone();
    state.enter_view(
        path.clone(),
        "Loading…".to_string(),
        diff_state,
        true,
        Some(file_status.to_string()),
        false,
    );
    state.view_loading = true;
    view_runner.cancel_pending();
    view_runner.dispatch(
        ViewRefreshJob::SingleDiff {
            dir: dir.clone(),
            path: path.clone(),
            diff_state,
        },
        None,
        Some((dir, path)),
    );
    Ok(())
}

pub(super) fn is_readonly_git_view(state: &AppState) -> bool {
    state
        .view_file_status
        .as_deref()
        .is_some_and(|s| s.ends_with("(All)") || s == "Log")
}

pub(super) fn handle_git_log(state: &mut AppState, view_runner: &mut ViewRefreshRunner) {
    let dir = state.current_path.clone();
    state.enter_view(
        PathBuf::from("git log"),
        "Loading…".to_string(),
        ViewDiffState::Normal,
        true,
        Some("Log".to_string()),
        false,
    );
    state.view_loading = true;
    view_runner.cancel_pending();
    view_runner.dispatch(ViewRefreshJob::Log { dir }, None, None);
}

pub(super) fn handle_view_git_cycle(state: &mut AppState, view_runner: &mut ViewRefreshRunner) {
    if is_readonly_git_view(state) {
        return;
    }
    let dir = state.current_path.clone();
    let path = state.view_path.clone();

    let job = if state.view_from_git {
        if state.view_diff_state != ViewDiffState::Normal {
            state.view_diff_state = ViewDiffState::Normal;
            ViewRefreshJob::File {
                dir: dir.clone(),
                path: path.clone(),
                check_git_status: true,
            }
        } else {
            let target_state = match state.view_file_status.as_deref() {
                Some("Staged") => ViewDiffState::Staged,
                Some("Unstaged") => ViewDiffState::Unstaged,
                Some("Untracked") => ViewDiffState::Untracked,
                _ => ViewDiffState::Unstaged,
            };
            state.view_diff_state = target_state;
            ViewRefreshJob::SingleDiff {
                dir: dir.clone(),
                path: path.clone(),
                diff_state: target_state,
            }
        }
    } else {
        // Avoid re-running the same transition against a stale view_diff_state while loading.
        if state.view_loading {
            return;
        }
        ViewRefreshJob::CycleGit {
            dir: dir.clone(),
            path: path.clone(),
            current_state: state.view_diff_state,
        }
    };

    state.view_content = "Loading…".to_string();
    state.view_line_count = 1;
    state.view_scroll = 0;
    state.view_max_scroll = 0;
    state.view_hscroll = 0;
    state.view_max_hscroll = 0;
    state.view_top_logical_line = 0;
    state.view_pending_line = None;
    state.view_is_binary = false;
    state.view_truncated = false;
    state.view_update_notice = None;
    state.view_loading = true;
    state.error_message = None;
    view_runner.cancel_pending();
    view_runner.dispatch(job, None, Some((dir, path)));
}

pub(super) fn handle_git_toggle_stage(state: &mut AppState) {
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
            "Staged Changes" => git::unstage_paths(&state.current_path, &paths),
            "Unstaged Changes" | "Untracked Files" => git::stage_paths(&state.current_path, &paths),
            _ => Ok(()),
        }
    } else {
        match entry.category {
            GitCategory::Staged => git::unstage_paths(&state.current_path, &[entry.path]),
            GitCategory::Unstaged | GitCategory::Untracked => {
                git::stage_paths(&state.current_path, &[entry.path])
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

pub(super) fn handle_edit(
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

pub(super) fn apply_file_prompt(state: &mut AppState) {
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
            match git::commit_message(&state.current_path, msg) {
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
        FilePrompt::ConfirmDiscard { path, display_path } => {
            match git::discard_unstaged(&state.current_path, &path) {
                Ok(()) => {
                    state.error_message = None;
                    if let Err(e) = state.refresh_git_preserving_selection() {
                        state.error_message = Some(e.to_string());
                    } else {
                        let label = theme::truncate_left(&display_path, 48);
                        state.status_notice = Some((
                            format!("Discarded: {}", label),
                            Instant::now() + Duration::from_secs(2),
                        ));
                    }
                    state.invalidate_preview();
                    state.browse_git_marks_dir = None;
                }
                Err(e) => {
                    state.error_message = Some(e);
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
            state.browse_git_marks_dir = None;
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

pub(super) fn handle_builtin_edit(state: &mut AppState) {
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

pub(super) fn exit_edit_mode(state: &mut AppState, view_runner: &mut ViewRefreshRunner) {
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
        view_runner.cancel_pending();
        match state.view_diff_state {
            ViewDiffState::Normal => {
                match viewer::load_file(&path) {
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
                }
                if state.is_git_repo {
                    let dir = state.current_path.clone();
                    view_runner.dispatch(
                        ViewRefreshJob::File {
                            dir: dir.clone(),
                            path: path.clone(),
                            check_git_status: true,
                        },
                        None,
                        Some((dir, path)),
                    );
                } else {
                    state.refresh_view_signature();
                }
            }
            diff_state @ (ViewDiffState::Staged
            | ViewDiffState::Unstaged
            | ViewDiffState::Untracked) => {
                let dir = state.current_path.clone();
                state.view_content = "Loading…".to_string();
                state.view_line_count = 1;
                state.view_scroll = 0;
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
                state.view_top_logical_line = 0;
                state.view_pending_line = None;
                state.view_is_binary = false;
                state.view_truncated = false;
                state.view_update_notice = None;
                state.view_loading = true;
                view_runner.dispatch(
                    ViewRefreshJob::SingleDiff {
                        dir: dir.clone(),
                        path: path.clone(),
                        diff_state,
                    },
                    None,
                    Some((dir, path)),
                );
            }
        }
    }

    if let Some(e) = refresh_err {
        state.error_message = Some(format!("Refresh failed: {}", e));
    }
    state.invalidate_preview();
    state.browse_git_marks_dir = None;
}

pub(super) fn edit_file(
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
    execute!(
        terminal.backend_mut(),
        DisableBracketedPaste,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;

    let result = editor::open_file(&editor, filepath);

    enable_raw_mode()?;
    let mut guard = crate::TerminalGuard::new();
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
    let backend = CrosstermBackend::new(stdout);
    *terminal = Terminal::new(backend)?;
    guard.deactivate();

    let refresh_err = state.refresh().err();

    match result {
        Err(e) => state.error_message = Some(format!("Editor error: {}", e)),
        Ok(status) if !status.success() => {
            state.error_message = Some(format!("Editor exited with status {}", status));
        }
        Ok(_) => {
            if let Some(e) = refresh_err {
                state.error_message = Some(format!("Refresh failed: {}", e));
            }
        }
    }
    state.invalidate_preview();
    state.browse_git_marks_dir = None;

    Ok(())
}

pub(super) fn write_osc52(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    text: &str,
) -> io::Result<()> {
    let encoded = base64_encode(text.as_bytes());
    let seq = format!("\x1b]52;c;{}\x07", encoded);
    let backend = terminal.backend_mut();
    backend
        .write_all(seq.as_bytes())
        .and_then(|()| backend.flush())
}

pub(super) fn read_system_clipboard() -> Option<String> {
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $s = Get-Clipboard -Raw; if ($null -ne $s) { [Console]::Out.Write($s) }",
            ])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if out.status.success() {
            return String::from_utf8(out.stdout).ok();
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("pbpaste").stdin(Stdio::null()).output().ok()?;
        if out.status.success() {
            return String::from_utf8(out.stdout).ok();
        }
        None
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        for (prog, args) in [
            ("wl-paste", &["--no-newline"][..]),
            ("xclip", &["-o", "-selection", "clipboard"][..]),
            ("xsel", &["-ob"][..]),
        ] {
            if let Ok(out) = Command::new(prog).args(args).stdin(Stdio::null()).output()
                && out.status.success()
                && let Ok(text) = String::from_utf8(out.stdout)
            {
                return Some(text);
            }
        }
        None
    }
}

pub(super) fn handle_copy_path(
    state: &mut AppState,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) {
    let target = match state.mode {
        Mode::Browse if state.search_mode == SearchMode::Off => {
            state.selected_entry().map(|e| e.path.clone())
        }
        Mode::View if !is_readonly_git_view(state) => Some(state.view_path.clone()),
        Mode::GitStatus => state
            .git_entries
            .get(state.git_selected)
            .filter(|e| !e.is_header)
            .map(|e| e.path.clone()),
        _ => None,
    };
    let Some(path) = target else {
        return;
    };
    let text = path.to_string_lossy().into_owned();
    match write_osc52(terminal, &text) {
        Ok(()) => {
            let label = theme::truncate_left(&text, 48);
            state.error_message = None;
            state.status_notice = Some((
                format!("Copied: {}", label),
                Instant::now() + Duration::from_secs(2),
            ));
        }
        Err(e) => {
            state.error_message = Some(format!("Copy failed: {}", e));
        }
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64_encode;

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
