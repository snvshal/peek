use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::editor;
use crate::events::{self, Action};
use crate::state::{AppState, Mode, SearchMode, SearchResult, ViewDiffState};
use crate::ui;
use crate::viewer;

pub fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, dir: &Path) -> io::Result<()> {
    let current_dir = dir.to_path_buf();
    let mut state = AppState::new(current_dir);
    state.refresh()?;

    loop {
        terminal.draw(|frame| ui::render(frame, &mut state))?;

        let action = events::poll_action(Duration::from_millis(50), state.mode, state.search_mode)?;

        match action {
            Action::Quit => {
                break;
            }
            Action::Back => {
                if state.search_mode != SearchMode::Off {
                    if state.search_query.is_empty() {
                        state.cancel_search();
                    } else {
                        state.search_query.pop();
                        match state.search_mode {
                            SearchMode::FileName => {
                                if !state.search_query.is_empty() {
                                    let results = run_file_search(
                                        &state.search_query,
                                        &state.current_path,
                                        state.case_sensitive,
                                        state.whole_word,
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
                                    );
                                    state.populate_search_results(results);
                                } else {
                                    state.populate_search_results(Vec::new());
                                }
                            }
                            SearchMode::InFile => state.update_infile_search(),
                            _ => {}
                        }
                    }
                }
            }
            Action::Cancel => {
                if state.search_mode != SearchMode::Off {
                    state.cancel_search();
                }
            }
            Action::ExitMode => {
                if state.mode == Mode::View {
                    if state.view_from_git {
                        state.mode = Mode::GitStatus;
                        state.view_diff_state = ViewDiffState::Normal;
                    } else {
                        state.mode = Mode::Browse;
                        state.view_diff_state = ViewDiffState::Normal;
                    }
                } else if state.mode == Mode::GitStatus {
                    state.mode = Mode::Browse;
                }
            }
            Action::Up => {
                if state.search_mode == SearchMode::FileName
                    || state.search_mode == SearchMode::RepoContent
                {
                    state.search_up();
                } else if state.search_mode == SearchMode::InFile {
                    state.prev_infile_match();
                } else {
                    match state.mode {
                        Mode::Browse => state.up(),
                        Mode::View => state.view_scroll_up(),
                        Mode::GitStatus => state.git_up(),
                    }
                }
            }
            Action::Down => {
                if state.search_mode == SearchMode::FileName
                    || state.search_mode == SearchMode::RepoContent
                {
                    state.search_down();
                } else if state.search_mode == SearchMode::InFile {
                    state.next_infile_match();
                } else {
                    match state.mode {
                        Mode::Browse => state.down(),
                        Mode::View => state.view_scroll_down(),
                        Mode::GitStatus => state.git_down(),
                    }
                }
            }
            Action::Open => match state.search_mode {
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
                        state.case_sensitive = cs;
                        state.whole_word = ww;
                        state.update_infile_search();
                        state.view_scroll = target_line.saturating_sub(5);
                    }
                }
                SearchMode::InFile => {}
                SearchMode::Off => match state.mode {
                    Mode::Browse => handle_open(&mut state)?,
                    Mode::GitStatus => handle_git_open(&mut state)?,
                    _ => {}
                },
            },
            Action::Char(c) => {
                if state.search_mode != SearchMode::Off {
                    state.search_query.push(c);
                    match state.search_mode {
                        SearchMode::FileName => {
                            let results = run_file_search(
                                &state.search_query,
                                &state.current_path,
                                state.case_sensitive,
                                state.whole_word,
                            );
                            state.populate_search_results(results);
                        }
                        SearchMode::RepoContent => {
                            let results = run_content_search(
                                &state.search_query,
                                &state.current_path,
                                state.case_sensitive,
                                state.whole_word,
                            );
                            state.populate_search_results(results);
                        }
                        SearchMode::InFile => state.update_infile_search(),
                        _ => {}
                    }
                }
            }
            Action::ActivateSearch => match state.mode {
                Mode::Browse => state.enter_file_search(),
                Mode::View => state.enter_infile_search(),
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
                if state.search_mode == SearchMode::Off {
                    let is_all_diff = state
                        .view_file_status
                        .as_ref()
                        .is_some_and(|s| s.ends_with("(All)"));
                    if state.mode == Mode::GitStatus || (state.mode == Mode::View && is_all_diff) {
                        // Disable editing in Git Mode list or combined diff views
                    } else {
                        handle_edit(&mut state, terminal)?;
                        if state.mode == Mode::View {
                            if state.view_from_git {
                                state.mode = Mode::GitStatus;
                                if let Err(e) = state.load_git_entries() {
                                    state.error_message = Some(e);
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
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::RepoContent => {
                        let results = run_content_search(
                            &state.search_query,
                            &state.current_path,
                            state.case_sensitive,
                            state.whole_word,
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::InFile => state.update_infile_search(),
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
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::RepoContent => {
                        let results = run_content_search(
                            &state.search_query,
                            &state.current_path,
                            state.case_sensitive,
                            state.whole_word,
                        );
                        state.populate_search_results(results);
                    }
                    SearchMode::InFile => state.update_infile_search(),
                    _ => {}
                }
            }
            Action::GitMode => {
                if state.is_git_repo {
                    if state.mode == Mode::Browse {
                        match state.load_git_entries() {
                            Ok(()) => {
                                state.mode = Mode::GitStatus;
                            }
                            Err(e) => {
                                state.error_message = Some(e);
                            }
                        }
                    } else if state.mode == Mode::View {
                        let is_all_diff = state
                            .view_file_status
                            .as_ref()
                            .is_some_and(|s| s.ends_with("(All)"));
                        if is_all_diff {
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
                                    state.view_content = diff_content;
                                    state.view_scroll = 0;
                                    state.view_diff_state = ViewDiffState::Unstaged;
                                    let status_label = if has_unstaged {
                                        "Unstaged"
                                    } else {
                                        "No Changes"
                                    };
                                    state.view_file_status = Some(status_label.to_string());
                                    state.view_line_count = state.view_content.lines().count();
                                    state.view_is_binary = false;
                                    state.view_truncated = false;
                                }
                                ViewDiffState::Staged => {
                                    let diff_content =
                                        get_staged_diff(&state.current_path, &state.view_path);
                                    state.view_content = diff_content;
                                    state.view_scroll = 0;
                                    state.view_diff_state = ViewDiffState::Staged;
                                    state.view_file_status = Some("Staged".to_string());
                                    state.view_line_count = state.view_content.lines().count();
                                    state.view_is_binary = false;
                                    state.view_truncated = false;
                                }
                                ViewDiffState::Untracked => {
                                    let diff_content =
                                        get_untracked_diff(&state.current_path, &state.view_path);
                                    state.view_content = diff_content;
                                    state.view_scroll = 0;
                                    state.view_diff_state = ViewDiffState::Untracked;
                                    state.view_file_status = Some("Untracked".to_string());
                                    state.view_line_count = state.view_content.lines().count();
                                    state.view_is_binary = false;
                                    state.view_truncated = false;
                                }
                            }
                        }
                    }
                }
            }
            Action::None => {}
        }
    }

    Ok(())
}

fn open_entry(state: &mut AppState, filepath: PathBuf) -> io::Result<()> {
    if filepath.is_dir() {
        let name = filepath.file_name().unwrap().to_string_lossy().to_string();
        state.enter_directory(&name);
        return Ok(());
    }
    match viewer::load_file(&filepath) {
        Ok(content) => {
            let (has_staged, has_unstaged, is_untracked) =
                get_file_git_status(&state.current_path, &filepath);
            state.mode = Mode::View;
            state.view_content = content.content;
            state.view_scroll = 0;
            state.view_path = filepath;
            state.view_is_binary = content.is_binary;
            state.view_truncated = content.truncated;
            state.view_line_count = content.line_count;
            state.view_diff_state = ViewDiffState::Normal;
            state.view_from_git = false;
            state.view_file_status = None;
            state.view_has_staged = has_staged;
            state.view_has_unstaged = has_unstaged;
            state.view_is_untracked = is_untracked;
            state.error_message = None;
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
        state.enter_directory(&entry.name);
    } else {
        let filepath = state.current_path.join(&entry.name);
        open_entry(state, filepath)?;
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
                state.view_content = diff_str;
                state.view_path = state.root_path.clone();
                state.view_diff_state = ViewDiffState::Untracked;
                state.view_from_git = true;
                state.view_file_status = Some("Untracked (All)".to_string());
                state.view_scroll = 0;
                state.view_line_count = state.view_content.lines().count();
                state.view_is_binary = false;
                state.view_truncated = false;
                state.mode = Mode::View;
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
                let diff_str = String::from_utf8_lossy(&out.stdout).to_string();
                state.view_content = if diff_str.is_empty() {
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
                    diff_str
                };
                state.view_path = state.root_path.clone();
                state.view_diff_state = match entry.display_path.as_str() {
                    "Staged Changes" => ViewDiffState::Staged,
                    "Unstaged Changes" => ViewDiffState::Unstaged,
                    _ => ViewDiffState::Normal,
                };
                state.view_from_git = true;
                state.view_file_status = Some(match entry.display_path.as_str() {
                    "Staged Changes" => "Staged (All)".to_string(),
                    "Unstaged Changes" => "Unstaged (All)".to_string(),
                    _ => "".to_string(),
                });
                state.view_scroll = 0;
                state.view_line_count = state.view_content.lines().count();
                state.view_is_binary = false;
                state.view_truncated = false;
                state.mode = Mode::View;
            }
            Err(e) => {
                state.error_message = Some(format!("Failed to run git diff: {}", e));
            }
        }
        return Ok(());
    }

    let path = &entry.path;
    let mut args = Vec::new();
    match entry.category {
        crate::state::GitCategory::Staged => {
            args.extend(&["diff", "--cached", "--color=never", "--"]);
            args.push(path.to_str().unwrap_or(""));
        }
        crate::state::GitCategory::Unstaged => {
            args.extend(&["diff", "--color=never", "--"]);
            args.push(path.to_str().unwrap_or(""));
        }
        crate::state::GitCategory::Untracked => {
            args.extend(&["diff", "--no-index", "--color=never", "/dev/null"]);
            args.push(path.to_str().unwrap_or(""));
        }
        _ => return Ok(()),
    }

    let output = Command::new("git")
        .args(&args)
        .current_dir(&state.current_path)
        .output();

    match output {
        Ok(out) => {
            let (has_staged, has_unstaged, is_untracked) =
                get_file_git_status(&state.current_path, path);
            let diff_str = String::from_utf8_lossy(&out.stdout).to_string();
            state.view_content = diff_str;
            state.view_path = path.clone();
            state.view_diff_state = match entry.category {
                crate::state::GitCategory::Staged => ViewDiffState::Staged,
                crate::state::GitCategory::Unstaged => ViewDiffState::Unstaged,
                crate::state::GitCategory::Untracked => ViewDiffState::Untracked,
                _ => ViewDiffState::Normal,
            };
            state.view_from_git = true;
            state.view_file_status = Some(match entry.category {
                crate::state::GitCategory::Staged => "Staged".to_string(),
                crate::state::GitCategory::Unstaged => "Unstaged".to_string(),
                crate::state::GitCategory::Untracked => "Untracked".to_string(),
                _ => "".to_string(),
            });
            state.view_scroll = 0;
            state.view_line_count = state.view_content.lines().count();
            state.view_is_binary = false;
            state.view_truncated = false;
            state.view_has_staged = has_staged;
            state.view_has_unstaged = has_unstaged;
            state.view_is_untracked = is_untracked;
            state.mode = Mode::View;
        }
        Err(e) => {
            state.error_message = Some(format!("Failed to run git diff: {}", e));
        }
    }
    Ok(())
}

fn get_file_git_status(current_path: &Path, file_path: &Path) -> (bool, bool, bool) {
    let output = Command::new("git")
        .args(["status", "--porcelain", "--"])
        .arg(file_path)
        .current_dir(current_path)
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
    let mut args = vec!["diff", "--color=never", "--"];
    args.push(file_path.to_str().unwrap_or(""));

    let output = Command::new("git")
        .args(&args)
        .current_dir(current_path)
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
    let mut args = vec!["diff", "--cached", "--color=never", "--"];
    args.push(file_path.to_str().unwrap_or(""));

    let output = Command::new("git")
        .args(&args)
        .current_dir(current_path)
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
    let mut args = vec!["diff", "--no-index", "--color=never", "/dev/null"];
    args.push(file_path.to_str().unwrap_or(""));

    let output = Command::new("git")
        .args(&args)
        .current_dir(current_path)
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

fn run_file_search(
    query: &str,
    dir: &Path,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<SearchResult> {
    for cmd in ["fd", "fdfind"] {
        let mut args: Vec<String> = Vec::new();
        if !case_sensitive {
            args.push("-i".to_string());
        }
        args.push("--".to_string());
        args.push(query.to_string());
        if let Ok(output) = Command::new(cmd).args(&args).current_dir(dir).output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let results = parse_file_output(&stdout, dir);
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
) -> Vec<SearchResult> {
    let mut args: Vec<String> = vec!["--no-heading".to_string(), "-n".to_string()];
    if case_sensitive {
        args.push("--case-sensitive".to_string());
    } else {
        args.push("--smart-case".to_string());
    }
    if whole_word {
        args.push("--word-regexp".to_string());
    }
    args.push("--".to_string());
    args.push(query.to_string());
    if let Ok(output) = Command::new("rg").args(&args).current_dir(dir).output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        return parse_search_output(&stdout, dir);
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
            state.current_path.join(&entry.name)
        }
        _ => return Ok(()),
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

fn is_whole_word(text: &str, query: &str) -> bool {
    text.find(query).is_some_and(|pos| {
        let is_word = |&b: &u8| b.is_ascii_alphanumeric() || b == b'_';
        let before_ok = pos == 0 || !is_word(&text.as_bytes()[pos - 1]);
        let after_byte = pos + query.len();
        let after_ok = after_byte >= text.len() || !is_word(&text.as_bytes()[after_byte]);
        before_ok && after_ok
    })
}
