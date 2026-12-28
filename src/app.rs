use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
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
use crate::git;
use crate::process::{
    bytes_to_utf8_capped, drop_partial_last_line, first_stderr_line, run_command_capped,
};
use crate::state::{
    AppState, FilePrompt, GitCategory, Mode, PREVIEW_MIN_WIDTH, PreviewTarget, SearchMode,
    SearchResult, ViewDiffState, backspace_at, compute_view_signature, delete_at, insert_char_at,
};
use crate::ui;
use crate::viewer;

const FAST_SCROLL_STEP: usize = 10;
const HORIZONTAL_PAN_STEP: usize = 4;
const GIT_AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const GIT_AUTO_REFRESH_TRUNCATED_INTERVAL: Duration = Duration::from_secs(15);
const GIT_AUTO_REFRESH_MAX_INTERVAL: Duration = Duration::from_secs(30);

fn next_git_refresh_interval(elapsed: Duration, truncated: bool) -> Duration {
    let base = if truncated {
        GIT_AUTO_REFRESH_TRUNCATED_INTERVAL
    } else {
        GIT_AUTO_REFRESH_INTERVAL
    };
    let scaled = elapsed.saturating_mul(5);
    scaled.max(base).min(GIT_AUTO_REFRESH_MAX_INTERVAL)
}
const VIEW_POLL_INTERVAL: Duration = Duration::from_millis(500);
const VIEW_COMBINED_POLL_INTERVAL: Duration = Duration::from_secs(2);
const VIEW_NOTICE_DURATION: Duration = Duration::from_secs(3);
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(60);
const PREVIEW_LEFT_GUARD: Duration = Duration::from_millis(250);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);
const MAX_SEARCH_RESULTS: usize = 500;
const MAX_SEARCH_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

struct SearchResponse {
    generation: u64,
    mode: SearchMode,
    results: Vec<SearchResult>,
    error: Option<String>,
    truncated: bool,
}

struct SearchRunner {
    tx: mpsc::Sender<SearchResponse>,
    rx: mpsc::Receiver<SearchResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    debounce_deadline: Option<Instant>,
    in_flight: bool,
    pending_open: bool,
}

impl SearchRunner {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            debounce_deadline: None,
            in_flight: false,
            pending_open: false,
        }
    }

    fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce_deadline = None;
        self.in_flight = false;
        self.pending_open = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn schedule_or_run(&mut self, state: &mut AppState) {
        match state.search_mode {
            SearchMode::FileName | SearchMode::RepoContent => {
                self.cancel_pending();
                state.search_query_error = None;
                state.search_truncated = false;
                state.populate_search_results(Vec::new());
                if state.search_query.is_empty() || state.search_tool_error.is_some() {
                    state.search_loading = false;
                } else {
                    state.search_loading = true;
                    self.debounce_deadline = Some(Instant::now() + SEARCH_DEBOUNCE);
                }
            }
            SearchMode::InFile => {
                self.cancel_pending();
                state.search_loading = false;
                state.search_query_error = None;
                if state.mode == Mode::Edit {
                    state.update_editor_search();
                } else {
                    state.update_infile_search();
                }
            }
            SearchMode::Off => {
                self.cancel_pending();
                state.search_loading = false;
            }
        }
    }

    fn dispatch_now(&mut self, state: &mut AppState) {
        match state.search_mode {
            SearchMode::FileName | SearchMode::RepoContent => {
                self.cancel_pending();
                state.search_query_error = None;
                state.search_truncated = false;
                state.populate_search_results(Vec::new());
                if state.search_tool_error.is_some() || state.search_query.is_empty() {
                    state.search_loading = false;
                    return;
                }
                let generation = self.generation;
                let mode = state.search_mode;
                let query = state.search_query.clone();
                let dir = state.current_path.clone();
                let case_sensitive = state.case_sensitive;
                let whole_word = state.whole_word;
                let show_hidden = state.show_hidden;
                let cancel = Arc::new(AtomicBool::new(false));
                self.cancel = Some(Arc::clone(&cancel));
                self.in_flight = true;
                state.search_loading = true;
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let (results, error, truncated) = match mode {
                        SearchMode::FileName => run_file_search(
                            &query,
                            &dir,
                            case_sensitive,
                            whole_word,
                            show_hidden,
                            Some(&cancel),
                        ),
                        SearchMode::RepoContent => run_content_search(
                            &query,
                            &dir,
                            case_sensitive,
                            whole_word,
                            show_hidden,
                            Some(&cancel),
                        ),
                        _ => (Vec::new(), None, false),
                    };
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(SearchResponse {
                            generation,
                            mode,
                            results,
                            error,
                            truncated,
                        });
                    }
                });
            }
            SearchMode::InFile => {
                self.cancel_pending();
                state.search_loading = false;
                state.search_query_error = None;
                if state.mode == Mode::Edit {
                    state.update_editor_search();
                } else {
                    state.update_infile_search();
                }
            }
            SearchMode::Off => {
                self.cancel_pending();
                state.search_loading = false;
            }
        }
    }

    /// Returns `true` if results are already fresh for the current query and can be opened now.
    /// Otherwise dispatches any pending debounce immediately and queues open for when results arrive.
    fn request_open(&mut self, state: &mut AppState) -> bool {
        if state.search_tool_error.is_some() || state.search_query.is_empty() {
            return false;
        }
        if self.debounce_deadline.is_some() {
            self.dispatch_now(state);
            self.pending_open = self.in_flight;
            return false;
        }
        if self.in_flight {
            self.pending_open = true;
            return false;
        }
        true
    }

    fn poll(&mut self, state: &mut AppState) -> io::Result<()> {
        if self.debounce_deadline.is_some_and(|d| Instant::now() >= d) {
            self.debounce_deadline = None;
            self.dispatch_now(state);
        }
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation && state.search_mode == resp.mode {
                self.in_flight = false;
                self.cancel = None;
                state.search_loading = false;
                let has_error = resp.error.is_some();
                state.search_query_error = resp.error;
                state.populate_search_results(resp.results);
                state.search_truncated = resp.truncated;
                if self.pending_open {
                    self.pending_open = false;
                    if !has_error && let Some(result) = state.search_result_entry().cloned() {
                        open_search_result(state, self, result)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn open_search_result(
    state: &mut AppState,
    search_runner: &mut SearchRunner,
    result: SearchResult,
) -> io::Result<()> {
    let mode = state.search_mode;
    let query = state.search_query.clone();
    let cs = state.case_sensitive;
    let ww = state.whole_word;
    let target_line = result.line;
    search_runner.cancel_pending();
    state.cancel_search();
    open_entry(state, result.path)?;
    if mode == SearchMode::RepoContent {
        state.search_mode = SearchMode::InFile;
        state.search_query = query;
        state.search_cursor = state.search_query.chars().count();
        state.case_sensitive = cs;
        state.whole_word = ww;
        state.update_infile_search();
        state.view_pending_line = Some(target_line.saturating_sub(5));
    }
    Ok(())
}

struct GitRefreshResponse {
    generation: u64,
    elapsed: Duration,
    payload: Option<git::GitStatusResult>,
}

struct GitRefreshRunner {
    tx: mpsc::Sender<GitRefreshResponse>,
    rx: mpsc::Receiver<GitRefreshResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    in_flight: bool,
    interval: Duration,
}

impl GitRefreshRunner {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            in_flight: false,
            interval: GIT_AUTO_REFRESH_INTERVAL,
        }
    }

    fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn reset_interval(&mut self) {
        self.interval = GIT_AUTO_REFRESH_INTERVAL;
    }

    fn dispatch(&mut self, dir: &Path) {
        if self.in_flight {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let dir = dir.to_path_buf();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.in_flight = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let payload = git::repo_root(&dir).and_then(|root| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                git::read_status(&root, Some(&cancel)).ok()
            });
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(GitRefreshResponse {
                    generation,
                    elapsed: started.elapsed(),
                    payload,
                });
            }
        });
    }

    fn poll(&mut self, state: &mut AppState) {
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation {
                self.in_flight = false;
                self.cancel = None;
                let truncated = resp.payload.as_ref().is_some_and(|res| res.truncated);
                self.interval = next_git_refresh_interval(resp.elapsed, truncated);
                if let Some(res) = resp.payload
                    && state.mode == Mode::GitStatus
                    && state.file_prompt == FilePrompt::None
                {
                    state.apply_git_refresh(res.groups, res.truncated, res.branch);
                }
            }
        }
    }
}

struct ViewRefreshResponse {
    generation: u64,
    signature: Option<crate::state::ViewSignature>,
    payload: Option<ViewRefreshOutput>,
}

#[derive(Clone)]
enum ViewRefreshJob {
    Log {
        dir: PathBuf,
    },
    CombinedDiff {
        dir: PathBuf,
        diff_state: ViewDiffState,
    },
    File {
        dir: PathBuf,
        path: PathBuf,
        check_git_status: bool,
    },
    SingleDiff {
        dir: PathBuf,
        path: PathBuf,
        diff_state: ViewDiffState,
    },
}

type ViewRefreshOutput = (
    String,
    bool,
    bool,
    usize,
    &'static str,
    Option<(bool, bool, bool)>,
);

fn execute_view_refresh_job(job: ViewRefreshJob, cancel: &AtomicBool) -> Option<ViewRefreshOutput> {
    match job {
        ViewRefreshJob::Log { dir } => git::log(&dir, Some(cancel)).ok().map(|(c, t)| {
            let lc = c.lines().count();
            (c, t, false, lc, "Log updated", None)
        }),
        ViewRefreshJob::CombinedDiff { dir, diff_state } => {
            let reloaded = match diff_state {
                ViewDiffState::Staged => git::diff_all(&dir, "Staged Changes", Some(cancel)).ok(),
                ViewDiffState::Unstaged => {
                    git::diff_all(&dir, "Unstaged Changes", Some(cancel)).ok()
                }
                ViewDiffState::Untracked => {
                    git::section_paths(&dir, "Untracked Files", Some(cancel))
                        .ok()
                        .map(|paths| {
                            let (raw, t) =
                                git::collect_combined_untracked_diff(&dir, &paths, Some(cancel));
                            let content = if raw.is_empty() {
                                "No untracked files in Git for this repository".to_string()
                            } else {
                                raw
                            };
                            (content, t)
                        })
                }
                ViewDiffState::Normal => None,
            };
            reloaded.map(|(c, t)| {
                let lc = c.lines().count();
                (c, t, false, lc, "Diff updated", None)
            })
        }
        ViewRefreshJob::File {
            dir,
            path,
            check_git_status,
        } => {
            let loaded = viewer::load_file(&path).ok()?;
            let git_flags =
                check_git_status.then(|| git::get_file_git_status(&dir, &path, Some(cancel)));
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            Some((
                loaded.content,
                loaded.truncated,
                loaded.is_binary,
                loaded.line_count,
                "File updated on disk",
                git_flags,
            ))
        }
        ViewRefreshJob::SingleDiff {
            dir,
            path,
            diff_state,
        } => {
            let (content, truncated) = match diff_state {
                ViewDiffState::Staged => git::diff_staged(&dir, &path, Some(cancel)),
                ViewDiffState::Unstaged => git::diff_unstaged(&dir, &path, Some(cancel)),
                ViewDiffState::Untracked => git::diff_untracked(&dir, &path, Some(cancel)),
                ViewDiffState::Normal => return None,
            };
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let lc = content.lines().count();
            Some((content, truncated, false, lc, "Diff updated", None))
        }
    }
}

struct ViewRefreshRunner {
    tx: mpsc::Sender<ViewRefreshResponse>,
    rx: mpsc::Receiver<ViewRefreshResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    in_flight: bool,
}

impl ViewRefreshRunner {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            in_flight: false,
        }
    }

    fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn dispatch(
        &mut self,
        job: ViewRefreshJob,
        signature: Option<crate::state::ViewSignature>,
    ) -> bool {
        if self.in_flight {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.in_flight = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let payload = execute_view_refresh_job(job, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(ViewRefreshResponse {
                    generation,
                    signature,
                    payload,
                });
            }
        });
        true
    }

    fn poll(&mut self, state: &mut AppState) {
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation {
                self.in_flight = false;
                self.cancel = None;
                if let Some((content, truncated, is_binary, line_count, notice, git_flags)) =
                    resp.payload
                    && state.mode == Mode::View
                    && !state.goto_line_active
                    && state.file_prompt == FilePrompt::None
                {
                    // Commit the signature only after the reload succeeds so transient
                    // failures (e.g. unreadable file during atomic rename) retry automatically.
                    if let Some(sig) = resp.signature {
                        state.view_signature = Some(sig);
                    }
                    if let Some((has_staged, has_unstaged, is_untracked)) = git_flags {
                        state.view_has_staged = has_staged;
                        state.view_has_unstaged = has_unstaged;
                        state.view_is_untracked = is_untracked;
                    }
                    apply_view_reload(state, content, truncated, is_binary, line_count, notice);
                }
            }
        }
    }
}

struct BrowseGitResponse {
    generation: u64,
    dir: PathBuf,
    marks: Option<std::collections::HashMap<String, crate::state::BrowseGitMark>>,
}

struct BrowseGitRunner {
    tx: mpsc::Sender<BrowseGitResponse>,
    rx: mpsc::Receiver<BrowseGitResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    in_flight: bool,
    last_refresh: Option<Instant>,
    dirty: bool,
}

impl BrowseGitRunner {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            in_flight: false,
            last_refresh: None,
            dirty: true,
        }
    }

    fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn sync(&mut self, state: &mut AppState) {
        if !state.is_git_repo || state.mode != Mode::Browse || state.search_mode != SearchMode::Off
        {
            if !state.is_git_repo {
                self.cancel_pending();
                state.browse_git_marks.clear();
                state.browse_git_marks_dir = None;
            }
            return;
        }

        let dir_changed = state.browse_git_marks_dir.as_ref() != Some(&state.current_path);
        let timed_refresh = self
            .last_refresh
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3));
        if !dir_changed && !self.dirty && !timed_refresh {
            return;
        }
        if self.in_flight && !dir_changed {
            return;
        }

        if dir_changed {
            state.browse_git_marks.clear();
            state.browse_git_marks_dir = Some(state.current_path.clone());
        }
        self.cancel_pending();
        self.dirty = false;
        self.last_refresh = Some(Instant::now());
        let generation = self.generation;
        let dir = state.current_path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.in_flight = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let marks = git::browse_status_marks(&dir, Some(&cancel));
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(BrowseGitResponse {
                    generation,
                    dir,
                    marks,
                });
            }
        });
    }

    fn poll(&mut self, state: &mut AppState) {
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation {
                self.in_flight = false;
                self.cancel = None;
                if let Some(marks) = resp.marks
                    && state.current_path == resp.dir
                    && state.is_git_repo
                {
                    state.browse_git_marks = marks;
                    state.browse_git_marks_dir = Some(resp.dir);
                }
            }
        }
    }
}

struct PreviewResponse {
    generation: u64,
    content: String,
    is_diff: bool,
    is_binary: bool,
    truncated: bool,
    error: Option<String>,
}

struct PreviewRunner {
    tx: mpsc::Sender<PreviewResponse>,
    rx: mpsc::Receiver<PreviewResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    debounce_deadline: Option<Instant>,
    pending_target: Option<PreviewTarget>,
}

impl PreviewRunner {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            debounce_deadline: None,
            pending_target: None,
        }
    }

    fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce_deadline = None;
        self.pending_target = None;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn sync(&mut self, state: &mut AppState, term_width: u16) {
        if !state.preview.open
            || term_width < PREVIEW_MIN_WIDTH
            || !matches!(state.mode, Mode::Browse | Mode::GitStatus)
            || state.search_mode != SearchMode::Off
        {
            state.preview.focused = false;
            self.cancel_pending();
            if state.preview.loading {
                state.preview.target = None;
                state.preview.loading = false;
            }
            return;
        }

        let desired = state.current_preview_target();
        if desired != state.preview.target {
            self.cancel_pending();
            state.preview.target = desired.clone();
            state.preview.content.clear();
            state.preview.error = None;
            state.preview.truncated = false;
            state.preview.is_binary = false;
            state.preview.scroll = 0;
            state.preview.max_scroll = 0;
            state.preview.hscroll = 0;
            state.preview.max_hscroll = 0;
            match desired {
                Some(target) => {
                    state.preview.title = match &target {
                        PreviewTarget::File(path) | PreviewTarget::GitDiff { path, .. } => path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.to_string_lossy().into_owned()),
                    };
                    state.preview.is_diff = matches!(target, PreviewTarget::GitDiff { .. });
                    state.preview.loading = true;
                    self.pending_target = Some(target);
                    self.debounce_deadline = Some(Instant::now() + PREVIEW_DEBOUNCE);
                }
                None => {
                    state.preview.focused = false;
                    state.preview.title.clear();
                    state.preview.is_diff = false;
                    state.preview.loading = false;
                }
            }
        }
    }

    fn dispatch(&mut self, target: PreviewTarget) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let resp = load_preview_target(generation, target, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(resp);
            }
        });
    }

    fn poll(&mut self, state: &mut AppState) {
        if self.debounce_deadline.is_some_and(|d| Instant::now() >= d) {
            self.debounce_deadline = None;
            if let Some(target) = self.pending_target.take() {
                self.dispatch(target);
            }
        }
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation && state.preview.open {
                self.cancel = None;
                state.preview.content = resp.content;
                state.preview.is_diff = resp.is_diff;
                state.preview.is_binary = resp.is_binary;
                state.preview.truncated = resp.truncated;
                state.preview.error = resp.error;
                state.preview.loading = false;
            }
        }
    }
}

fn load_preview_target(
    generation: u64,
    target: PreviewTarget,
    cancel: &AtomicBool,
) -> PreviewResponse {
    match target {
        PreviewTarget::File(path) => match viewer::load_file(&path) {
            Ok(loaded) => PreviewResponse {
                generation,
                content: loaded.content,
                is_diff: false,
                is_binary: loaded.is_binary,
                truncated: loaded.truncated,
                error: None,
            },
            Err(e) => PreviewResponse {
                generation,
                content: String::new(),
                is_diff: false,
                is_binary: false,
                truncated: false,
                error: Some(format!("Cannot read file: {}", e)),
            },
        },
        PreviewTarget::GitDiff {
            dir,
            path,
            category,
        } => {
            let (content, truncated) = match category {
                GitCategory::Staged => git::diff_staged(&dir, &path, Some(cancel)),
                GitCategory::Unstaged => git::diff_unstaged(&dir, &path, Some(cancel)),
                GitCategory::Untracked => git::diff_untracked(&dir, &path, Some(cancel)),
                GitCategory::Header => (String::new(), false),
            };
            PreviewResponse {
                generation,
                content,
                is_diff: true,
                is_binary: false,
                truncated,
                error: None,
            }
        }
    }
}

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

        terminal.draw(|frame| ui::render(frame, &mut state))?;

        let action = events::poll_action(
            Duration::from_millis(50),
            state.mode,
            state.search_mode,
            state.goto_line_active,
            state.prompt_mode(),
        )?;

        if !matches!(action, Action::CollapseOrParent | Action::None) {
            last_preview_left = None;
        }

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
                            exit_edit_mode(&mut state);
                        }
                    } else {
                        exit_edit_mode(&mut state);
                    }
                } else if state.mode == Mode::View {
                    view_runner.cancel_pending();
                    state.goto_line_active = false;
                    state.goto_line_query.clear();
                    state.error_message = None;
                    if state.view_from_git {
                        state.mode = Mode::GitStatus;
                        state.view_diff_state = ViewDiffState::Normal;
                        last_git_refresh = Instant::now();
                    } else {
                        state.mode = Mode::Browse;
                        state.view_diff_state = ViewDiffState::Normal;
                    }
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
                                buf.move_page_down(FAST_SCROLL_STEP + 2);
                            }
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
                        handle_git_open(&mut state)?;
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
                        match state.load_git_entries() {
                            Ok(()) => {
                                state.mode = Mode::GitStatus;
                                preview_runner.cancel_pending();
                                state.close_preview();
                                git_runner.cancel_pending();
                                git_runner.interval = next_git_refresh_interval(
                                    Duration::ZERO,
                                    state.git_status_truncated,
                                );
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
                            git::get_file_git_status(&state.current_path, &state.view_path, None);
                        state.view_has_staged = has_staged;
                        state.view_has_unstaged = has_unstaged;
                        state.view_is_untracked = is_untracked;
                        view_runner.cancel_pending();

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
                                        state.view_update_notice = None;
                                        state.refresh_view_signature();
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
                                let (diff_content, truncated) = match target_state {
                                    ViewDiffState::Staged => git::diff_staged(
                                        &state.current_path,
                                        &state.view_path,
                                        None,
                                    ),
                                    ViewDiffState::Unstaged => git::diff_unstaged(
                                        &state.current_path,
                                        &state.view_path,
                                        None,
                                    ),
                                    ViewDiffState::Untracked => git::diff_untracked(
                                        &state.current_path,
                                        &state.view_path,
                                        None,
                                    ),
                                    ViewDiffState::Normal => (String::new(), false),
                                };
                                state.view_content = diff_content;
                                state.view_scroll = 0;
                                state.view_hscroll = 0;
                                state.view_max_hscroll = 0;
                                state.view_top_logical_line = 0;
                                state.view_diff_state = target_state;
                                state.view_line_count = state.view_content.lines().count();
                                state.view_is_binary = false;
                                state.view_truncated = truncated;
                                state.view_update_notice = None;
                                state.refresh_view_signature();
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
                                            state.view_update_notice = None;
                                            state.refresh_view_signature();
                                            state.error_message = None;
                                        }
                                        Err(e) => {
                                            state.error_message =
                                                Some(format!("Cannot read file: {}", e));
                                        }
                                    }
                                }
                                ViewDiffState::Unstaged => {
                                    let (diff_content, truncated) = git::diff_unstaged(
                                        &state.current_path,
                                        &state.view_path,
                                        None,
                                    );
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
                                        truncated,
                                    );
                                    state.refresh_view_signature();
                                }
                                ViewDiffState::Staged => {
                                    let (diff_content, truncated) = git::diff_staged(
                                        &state.current_path,
                                        &state.view_path,
                                        None,
                                    );
                                    state.enter_view(
                                        state.view_path.clone(),
                                        diff_content,
                                        ViewDiffState::Staged,
                                        false,
                                        Some("Staged".to_string()),
                                        truncated,
                                    );
                                    state.refresh_view_signature();
                                }
                                ViewDiffState::Untracked => {
                                    let (diff_content, truncated) = git::diff_untracked(
                                        &state.current_path,
                                        &state.view_path,
                                        None,
                                    );
                                    state.enter_view(
                                        state.view_path.clone(),
                                        diff_content,
                                        ViewDiffState::Untracked,
                                        false,
                                        Some("Untracked".to_string()),
                                        truncated,
                                    );
                                    state.refresh_view_signature();
                                }
                            }
                        }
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
                    handle_git_log(&mut state);
                }
            }
            Action::None => {}
        }
    }

    Ok(())
}

fn apply_view_reload(
    state: &mut AppState,
    new_content: String,
    new_truncated: bool,
    new_is_binary: bool,
    new_line_count: usize,
    notice: &str,
) -> bool {
    let changed = state.view_content != new_content
        || state.view_truncated != new_truncated
        || state.view_is_binary != new_is_binary;
    if !changed {
        return false;
    }
    state.view_content = new_content;
    state.view_truncated = new_truncated;
    state.view_is_binary = new_is_binary;
    state.view_line_count = new_line_count;
    state.view_max_scroll = 0;
    if state.search_mode == SearchMode::InFile {
        state.refresh_infile_search_preserving_position();
    }
    state.view_update_notice = Some((notice.to_string(), Instant::now() + VIEW_NOTICE_DURATION));
    true
}

fn poll_view_live_update(
    state: &mut AppState,
    last_poll: &mut Instant,
    view_runner: &mut ViewRefreshRunner,
) {
    if state
        .view_update_notice
        .as_ref()
        .is_some_and(|(_, expires)| Instant::now() >= *expires)
    {
        state.view_update_notice = None;
    }

    if state.mode != Mode::View || state.goto_line_active || state.file_prompt != FilePrompt::None {
        view_runner.cancel_pending();
        return;
    }

    let is_log = state.view_file_status.as_deref() == Some("Log");
    let is_combined = state
        .view_file_status
        .as_deref()
        .is_some_and(|s| s.ends_with("(All)"));

    if is_log || is_combined {
        if last_poll.elapsed() < VIEW_COMBINED_POLL_INTERVAL {
            return;
        }
        *last_poll = Instant::now();
        let job = if is_log {
            ViewRefreshJob::Log {
                dir: state.current_path.clone(),
            }
        } else {
            ViewRefreshJob::CombinedDiff {
                dir: state.current_path.clone(),
                diff_state: state.view_diff_state,
            }
        };
        view_runner.dispatch(job, None);
        return;
    }

    if last_poll.elapsed() < VIEW_POLL_INTERVAL {
        return;
    }
    *last_poll = Instant::now();

    let sig = compute_view_signature(state);
    if state.view_signature.as_ref() == Some(&sig) {
        return;
    }

    let job = match state.view_diff_state {
        ViewDiffState::Normal => ViewRefreshJob::File {
            dir: state.current_path.clone(),
            path: state.view_path.clone(),
            check_git_status: state.is_git_repo,
        },
        diff_state => ViewRefreshJob::SingleDiff {
            dir: state.current_path.clone(),
            path: state.view_path.clone(),
            diff_state,
        },
    };
    view_runner.dispatch(job, Some(sig));
}

fn open_entry(state: &mut AppState, filepath: PathBuf) -> io::Result<()> {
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
    let entry = state.git_entries[state.git_selected].clone();
    if entry.is_header {
        let section = entry.display_path.as_str();
        let (content, truncated, diff_state, file_status) = match section {
            "Staged Changes" => match git::diff_all(&state.current_path, section, None) {
                Ok((c, t)) => (c, t, ViewDiffState::Staged, "Staged (All)"),
                Err(e) => {
                    state.error_message = Some(e);
                    return Ok(());
                }
            },
            "Unstaged Changes" => match git::diff_all(&state.current_path, section, None) {
                Ok((c, t)) => (c, t, ViewDiffState::Unstaged, "Unstaged (All)"),
                Err(e) => {
                    state.error_message = Some(e);
                    return Ok(());
                }
            },
            "Untracked Files" => {
                let paths = match state.git_paths_for_section("Untracked Files") {
                    Ok(p) => p,
                    Err(e) => {
                        state.error_message = Some(e.to_string());
                        return Ok(());
                    }
                };
                let (raw_diff, truncated) =
                    git::collect_combined_untracked_diff(&state.current_path, &paths, None);
                let content = if raw_diff.is_empty() {
                    "No untracked files in Git for this repository".to_string()
                } else {
                    raw_diff
                };
                (
                    content,
                    truncated,
                    ViewDiffState::Untracked,
                    "Untracked (All)",
                )
            }
            _ => return Ok(()),
        };
        state.enter_view(
            state.root_path.clone(),
            content,
            diff_state,
            true,
            Some(file_status.to_string()),
            truncated,
        );
        return Ok(());
    }

    let path = &entry.path;
    if entry.category == crate::state::GitCategory::Untracked && path.is_dir() {
        state.error_message = Some("Cannot diff an untracked directory directly".to_string());
        return Ok(());
    }
    let (diff_str, truncated, diff_state, file_status) = match entry.category {
        crate::state::GitCategory::Staged => {
            let (c, t) = git::diff_staged(&state.current_path, path, None);
            (c, t, ViewDiffState::Staged, "Staged")
        }
        crate::state::GitCategory::Unstaged => {
            let (c, t) = git::diff_unstaged(&state.current_path, path, None);
            (c, t, ViewDiffState::Unstaged, "Unstaged")
        }
        crate::state::GitCategory::Untracked => {
            let (c, t) = git::diff_untracked(&state.current_path, path, None);
            (c, t, ViewDiffState::Untracked, "Untracked")
        }
        _ => return Ok(()),
    };
    let (has_staged, has_unstaged, is_untracked) =
        git::get_file_git_status(&state.current_path, path, None);
    state.enter_view(
        path.clone(),
        diff_str,
        diff_state,
        true,
        Some(file_status.to_string()),
        truncated,
    );
    state.view_has_staged = has_staged;
    state.view_has_unstaged = has_unstaged;
    state.view_is_untracked = is_untracked;
    state.refresh_view_signature();
    Ok(())
}

fn is_readonly_git_view(state: &AppState) -> bool {
    state
        .view_file_status
        .as_deref()
        .is_some_and(|s| s.ends_with("(All)") || s == "Log")
}

fn handle_git_log(state: &mut AppState) {
    match git::log(&state.current_path, None) {
        Ok((content, truncated)) => {
            state.enter_view(
                PathBuf::from("git log"),
                content,
                ViewDiffState::Normal,
                true,
                Some("Log".to_string()),
                truncated,
            );
        }
        Err(e) => {
            state.error_message = Some(e);
        }
    }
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
    cancel: Option<&AtomicBool>,
) -> (Vec<SearchResult>, Option<String>, bool) {
    let mut spawn_err = None;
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
        let mut command = Command::new(cmd);
        command.args(&args).current_dir(dir);
        match run_command_capped(&mut command, MAX_SEARCH_OUTPUT_BYTES, cancel) {
            Ok(output) => {
                if output.cancelled {
                    return (Vec::new(), None, false);
                }
                if output.truncated || output.status.success() {
                    let complete = drop_partial_last_line(&output.stdout, output.truncated);
                    let stdout = bytes_to_utf8_capped(complete, output.truncated);
                    let mut results =
                        filter_hidden_results(parse_file_output(&stdout, dir), dir, show_hidden);
                    if whole_word {
                        let lower_query = query.to_lowercase();
                        results.retain(|r| {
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
                        });
                    }
                    let truncated = output.truncated || results.len() > MAX_SEARCH_RESULTS;
                    results.truncate(MAX_SEARCH_RESULTS);
                    return (results, None, truncated);
                }
                let msg = first_stderr_line(
                    &output.stderr,
                    &format!("{} failed ({})", cmd, output.status),
                );
                return (Vec::new(), Some(msg), false);
            }
            Err(e) => {
                spawn_err = Some(e);
            }
        }
    }
    let err = if spawn_err.is_some_and(|e| e.kind() == io::ErrorKind::NotFound) {
        "fd/fdfind not found — install fd for file search".to_string()
    } else {
        "Failed to run fd/fdfind".to_string()
    };
    (Vec::new(), Some(err), false)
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
    cancel: Option<&AtomicBool>,
) -> (Vec<SearchResult>, Option<String>, bool) {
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
    let mut command = Command::new("rg");
    command.args(&args).current_dir(dir);
    match run_command_capped(&mut command, MAX_SEARCH_OUTPUT_BYTES, cancel) {
        Ok(output) => {
            if output.cancelled {
                return (Vec::new(), None, false);
            }
            if output.truncated {
                let complete = drop_partial_last_line(&output.stdout, true);
                let stdout = bytes_to_utf8_capped(complete, true);
                let mut results =
                    filter_hidden_results(parse_search_output(&stdout, dir), dir, show_hidden);
                results.truncate(MAX_SEARCH_RESULTS);
                return (results, None, true);
            }
            match output.status.code() {
                Some(0) => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let mut results =
                        filter_hidden_results(parse_search_output(&stdout, dir), dir, show_hidden);
                    let truncated = results.len() > MAX_SEARCH_RESULTS;
                    results.truncate(MAX_SEARCH_RESULTS);
                    (results, None, truncated)
                }
                // rg exits 1 when there are simply no matches.
                Some(1) => (Vec::new(), None, false),
                _ => {
                    let msg = first_stderr_line(
                        &output.stderr,
                        &format!("rg failed ({})", output.status),
                    );
                    (Vec::new(), Some(msg), false)
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (
            Vec::new(),
            Some("rg not found — install ripgrep for text search".to_string()),
            false,
        ),
        Err(e) => (Vec::new(), Some(format!("Failed to run rg: {}", e)), false),
    }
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
                let (content, truncated) = git::diff_staged(&state.current_path, &path, None);
                state.view_content = content;
                state.view_truncated = truncated;
                state.view_line_count = state.view_content.lines().count();
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
            }
            ViewDiffState::Unstaged => {
                let (content, truncated) = git::diff_unstaged(&state.current_path, &path, None);
                state.view_content = content;
                state.view_truncated = truncated;
                state.view_line_count = state.view_content.lines().count();
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
            }
            ViewDiffState::Untracked => {
                let (content, truncated) = git::diff_untracked(&state.current_path, &path, None);
                state.view_content = content;
                state.view_truncated = truncated;
                state.view_line_count = state.view_content.lines().count();
                state.view_max_scroll = 0;
                state.view_hscroll = 0;
                state.view_max_hscroll = 0;
            }
        }
        let (has_staged, has_unstaged, is_untracked) =
            git::get_file_git_status(&state.current_path, &path, None);
        state.view_has_staged = has_staged;
        state.view_has_unstaged = has_unstaged;
        state.view_is_untracked = is_untracked;
        state.refresh_view_signature();
    }

    if let Some(e) = refresh_err {
        state.error_message = Some(format!("Refresh failed: {}", e));
    }
    state.invalidate_preview();
    state.browse_git_marks_dir = None;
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
    let mut guard = crate::TerminalGuard::new();
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    *terminal = Terminal::new(backend)?;
    guard.deactivate();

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
    use super::{
        SearchResult, ViewRefreshRunner, apply_view_reload, filter_hidden_results,
        parse_goto_target, poll_view_live_update,
    };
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
        use super::next_git_refresh_interval;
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
