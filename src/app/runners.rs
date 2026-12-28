use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::git;
use crate::state::{
    AppState, FilePrompt, GitCategory, Mode, PREVIEW_MIN_WIDTH, PreviewTarget, SearchMode,
    SearchResult, ViewDiffState, ViewSignature, compute_preview_signature, compute_view_signature,
    signature_with_git_meta,
};
use crate::viewer;

use super::actions::open_entry;
use super::search::{run_content_search, run_file_search};

const GIT_AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const GIT_AUTO_REFRESH_TRUNCATED_INTERVAL: Duration = Duration::from_secs(15);
const GIT_AUTO_REFRESH_MAX_INTERVAL: Duration = Duration::from_secs(30);
const VIEW_POLL_INTERVAL: Duration = Duration::from_millis(500);
const VIEW_COMBINED_POLL_INTERVAL: Duration = Duration::from_secs(2);
const VIEW_NOTICE_DURATION: Duration = Duration::from_secs(3);
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(60);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);

pub(super) fn next_git_refresh_interval(elapsed: Duration, truncated: bool) -> Duration {
    let base = if truncated {
        GIT_AUTO_REFRESH_TRUNCATED_INTERVAL
    } else {
        GIT_AUTO_REFRESH_INTERVAL
    };
    let scaled = elapsed.saturating_mul(5);
    scaled.max(base).min(GIT_AUTO_REFRESH_MAX_INTERVAL)
}

struct SearchResponse {
    generation: u64,
    mode: SearchMode,
    results: Vec<SearchResult>,
    error: Option<String>,
    truncated: bool,
}

pub(super) struct SearchRunner {
    tx: mpsc::Sender<SearchResponse>,
    rx: mpsc::Receiver<SearchResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    debounce_deadline: Option<Instant>,
    pub(super) in_flight: bool,
    pending_open: bool,
}

impl SearchRunner {
    pub(super) fn new() -> Self {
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

    pub(super) fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce_deadline = None;
        self.in_flight = false;
        self.pending_open = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn schedule_or_run(&mut self, state: &mut AppState) {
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

    pub(super) fn dispatch_now(&mut self, state: &mut AppState) {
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
    pub(super) fn request_open(&mut self, state: &mut AppState) -> bool {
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

    pub(super) fn poll(&mut self, state: &mut AppState) -> io::Result<()> {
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

pub(super) fn open_search_result(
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

pub(super) struct GitRefreshRunner {
    tx: mpsc::Sender<GitRefreshResponse>,
    rx: mpsc::Receiver<GitRefreshResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    pub(super) in_flight: bool,
    pub(super) interval: Duration,
}

impl GitRefreshRunner {
    pub(super) fn new() -> Self {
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

    pub(super) fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn reset_interval(&mut self) {
        self.interval = GIT_AUTO_REFRESH_INTERVAL;
    }

    pub(super) fn dispatch(&mut self, dir: &Path) {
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

    pub(super) fn poll(&mut self, state: &mut AppState) {
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation {
                self.in_flight = false;
                self.cancel = None;
                let truncated = resp.payload.as_ref().is_some_and(|res| res.truncated);
                self.interval = next_git_refresh_interval(resp.elapsed, truncated);
                if state.mode == Mode::GitStatus && state.file_prompt == FilePrompt::None {
                    if let Some(res) = resp.payload {
                        state.apply_git_refresh(res.groups, res.truncated, res.branch);
                    } else if state.git_loading {
                        state.git_loading = false;
                        state.error_message = Some("Failed to load Git status".to_string());
                    }
                }
            }
        }
    }
}

struct ViewRefreshResponse {
    generation: u64,
    signature: Option<crate::state::ViewSignature>,
    git_meta: Option<git::GitMetaPaths>,
    branch: Option<String>,
    next_view_state: Option<(ViewDiffState, Option<String>)>,
    payload: Option<ViewRefreshOutput>,
}

#[derive(Clone)]
pub(super) enum ViewRefreshJob {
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
    CycleGit {
        dir: PathBuf,
        path: PathBuf,
        current_state: ViewDiffState,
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

type ViewStateUpdate = (ViewDiffState, Option<String>);

fn execute_view_refresh_job(
    job: ViewRefreshJob,
    cancel: &AtomicBool,
) -> (Option<ViewRefreshOutput>, Option<ViewStateUpdate>) {
    match job {
        ViewRefreshJob::Log { dir } => (
            git::log(&dir, Some(cancel)).ok().map(|(c, t)| {
                let lc = c.lines().count();
                (c, t, false, lc, "Log updated", None)
            }),
            None,
        ),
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
            (
                reloaded.map(|(c, t)| {
                    let lc = c.lines().count();
                    (c, t, false, lc, "Diff updated", None)
                }),
                None,
            )
        }
        ViewRefreshJob::File {
            dir,
            path,
            check_git_status,
        } => {
            let Ok(loaded) = viewer::load_file(&path) else {
                return (None, None);
            };
            let git_flags =
                check_git_status.then(|| git::get_file_git_status(&dir, &path, Some(cancel)));
            if cancel.load(Ordering::Relaxed) {
                return (None, None);
            }
            (
                Some((
                    loaded.content,
                    loaded.truncated,
                    loaded.is_binary,
                    loaded.line_count,
                    "File updated on disk",
                    git_flags,
                )),
                None,
            )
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
                ViewDiffState::Normal => return (None, None),
            };
            let git_flags = git::get_file_git_status(&dir, &path, Some(cancel));
            if cancel.load(Ordering::Relaxed) {
                return (None, None);
            }
            let lc = content.lines().count();
            (
                Some((
                    content,
                    truncated,
                    false,
                    lc,
                    "Diff updated",
                    Some(git_flags),
                )),
                None,
            )
        }
        ViewRefreshJob::CycleGit {
            dir,
            path,
            current_state,
        } => {
            let (has_staged, has_unstaged, is_untracked) =
                git::get_file_git_status(&dir, &path, Some(cancel));
            if cancel.load(Ordering::Relaxed) {
                return (None, None);
            }
            let next_state = match current_state {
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
                ViewDiffState::Staged | ViewDiffState::Untracked => ViewDiffState::Normal,
            };
            let next_status = match next_state {
                ViewDiffState::Normal => None,
                ViewDiffState::Unstaged => Some(
                    if has_unstaged {
                        "Unstaged"
                    } else {
                        "No Changes"
                    }
                    .to_string(),
                ),
                ViewDiffState::Staged => Some("Staged".to_string()),
                ViewDiffState::Untracked => Some("Untracked".to_string()),
            };
            let (content, truncated, is_binary, lc) = match next_state {
                ViewDiffState::Normal => {
                    let Ok(loaded) = viewer::load_file(&path) else {
                        return (None, None);
                    };
                    (
                        loaded.content,
                        loaded.truncated,
                        loaded.is_binary,
                        loaded.line_count,
                    )
                }
                ViewDiffState::Unstaged => {
                    let (c, t) = git::diff_unstaged(&dir, &path, Some(cancel));
                    let lc = c.lines().count();
                    (c, t, false, lc)
                }
                ViewDiffState::Staged => {
                    let (c, t) = git::diff_staged(&dir, &path, Some(cancel));
                    let lc = c.lines().count();
                    (c, t, false, lc)
                }
                ViewDiffState::Untracked => {
                    let (c, t) = git::diff_untracked(&dir, &path, Some(cancel));
                    let lc = c.lines().count();
                    (c, t, false, lc)
                }
            };
            if cancel.load(Ordering::Relaxed) {
                return (None, None);
            }
            (
                Some((
                    content,
                    truncated,
                    is_binary,
                    lc,
                    "Diff updated",
                    Some((has_staged, has_unstaged, is_untracked)),
                )),
                Some((next_state, next_status)),
            )
        }
    }
}

pub(super) struct ViewRefreshRunner {
    tx: mpsc::Sender<ViewRefreshResponse>,
    rx: mpsc::Receiver<ViewRefreshResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    pub(super) in_flight: bool,
}

impl ViewRefreshRunner {
    pub(super) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            in_flight: false,
        }
    }

    pub(super) fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn dispatch(
        &mut self,
        job: ViewRefreshJob,
        signature: Option<crate::state::ViewSignature>,
        refresh_meta_for: Option<(PathBuf, PathBuf)>,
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
            let (git_meta, mut branch, signature) = match refresh_meta_for {
                Some((dir, file_path)) => {
                    let meta = git::metadata_paths(&dir);
                    let branch = git::get_branch(&dir);
                    let sig = signature_with_git_meta(&file_path, meta.as_ref());
                    (meta, branch, Some(sig))
                }
                None => (None, None, signature),
            };
            if branch.is_none() {
                match &job {
                    ViewRefreshJob::Log { dir }
                    | ViewRefreshJob::CombinedDiff { dir, .. }
                    | ViewRefreshJob::File {
                        dir,
                        check_git_status: true,
                        ..
                    } => {
                        branch = git::get_branch(dir);
                    }
                    _ => {}
                }
            }
            let (payload, next_view_state) = execute_view_refresh_job(job, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(ViewRefreshResponse {
                    generation,
                    signature,
                    git_meta,
                    branch,
                    next_view_state,
                    payload,
                });
            }
        });
        true
    }

    pub(super) fn poll(&mut self, state: &mut AppState) {
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation {
                self.in_flight = false;
                self.cancel = None;
                if state.mode == Mode::View
                    && !state.goto_line_active
                    && state.file_prompt == FilePrompt::None
                {
                    if let Some((content, truncated, is_binary, line_count, notice, git_flags)) =
                        resp.payload
                    {
                        // Commit the signature/meta only after the reload succeeds so transient
                        // failures (e.g. unreadable file during atomic rename) retry automatically.
                        if let Some(meta) = resp.git_meta {
                            state.view_git_meta = Some(meta);
                        }
                        if let Some(branch) = resp.branch {
                            state.git_branch = Some(branch);
                        }
                        if let Some(sig) = resp.signature {
                            state.view_signature = Some(sig);
                        }
                        if let Some((has_staged, has_unstaged, is_untracked)) = git_flags {
                            state.view_has_staged = has_staged;
                            state.view_has_unstaged = has_unstaged;
                            state.view_is_untracked = is_untracked;
                        }
                        if let Some((next_state, next_status)) = resp.next_view_state {
                            state.view_diff_state = next_state;
                            state.view_file_status = next_status;
                        }
                        if state.view_loading {
                            state.view_loading = false;
                            state.view_content = content;
                            state.view_truncated = truncated;
                            state.view_is_binary = is_binary;
                            state.view_line_count = line_count;
                            state.view_scroll = 0;
                            state.view_max_scroll = 0;
                            state.view_hscroll = 0;
                            state.view_max_hscroll = 0;
                            state.view_top_logical_line = 0;
                            state.view_pending_line = None;
                        } else {
                            apply_view_reload(
                                state, content, truncated, is_binary, line_count, notice,
                            );
                        }
                    } else if state.view_loading {
                        state.view_loading = false;
                        state.view_content = "Failed to load content".to_string();
                        state.view_line_count = 1;
                    }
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

pub(super) struct BrowseGitRunner {
    tx: mpsc::Sender<BrowseGitResponse>,
    rx: mpsc::Receiver<BrowseGitResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    pub(super) in_flight: bool,
    last_refresh: Option<Instant>,
    dirty: bool,
}

impl BrowseGitRunner {
    pub(super) fn new() -> Self {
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

    pub(super) fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub(super) fn sync(&mut self, state: &mut AppState) {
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

    pub(super) fn poll(&mut self, state: &mut AppState) {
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
    signature: ViewSignature,
    git_meta: Option<git::GitMetaPaths>,
}

pub(super) struct PreviewRunner {
    tx: mpsc::Sender<PreviewResponse>,
    rx: mpsc::Receiver<PreviewResponse>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    debounce_deadline: Option<Instant>,
    pending_target: Option<PreviewTarget>,
    in_flight: bool,
    last_poll: Instant,
}

impl PreviewRunner {
    pub(super) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            cancel: None,
            debounce_deadline: None,
            pending_target: None,
            in_flight: false,
            last_poll: Instant::now(),
        }
    }

    pub(super) fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce_deadline = None;
        self.pending_target = None;
        self.in_flight = false;
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn sync(&mut self, state: &mut AppState, term_width: u16) {
        if !state.preview.open
            || term_width < PREVIEW_MIN_WIDTH
            || !matches!(state.mode, Mode::Browse | Mode::GitStatus)
            || state.search_mode != SearchMode::Off
        {
            state.preview.focused = false;
            self.cancel_pending();
            if state.preview.loading {
                state.preview.target = None;
                state.preview.signature = None;
                state.preview.git_meta = None;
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
            state.preview.signature = None;
            state.preview.git_meta = None;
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
                    self.last_poll = Instant::now();
                }
                None => {
                    state.preview.focused = false;
                    state.preview.title.clear();
                    state.preview.is_diff = false;
                    state.preview.loading = false;
                }
            }
            return;
        }

        // Silent live reload when the open preview's file or git refs/index change on disk.
        if !state.preview.loading
            && !self.in_flight
            && self.pending_target.is_none()
            && self.last_poll.elapsed() >= VIEW_POLL_INTERVAL
            && let Some(target) = state.preview.target.clone()
        {
            self.last_poll = Instant::now();
            let sig = compute_preview_signature(&target, state.preview.git_meta.as_ref());
            if state.preview.signature.as_ref() != Some(&sig) {
                // Re-resolve git_meta if HEAD itself changed (e.g. switched branches).
                let head_changed = state
                    .preview
                    .signature
                    .as_ref()
                    .is_some_and(|prev| prev.head != sig.head);
                let reuse_meta = (!head_changed)
                    .then(|| state.preview.git_meta.clone())
                    .flatten();
                self.dispatch(target, reuse_meta);
            }
        }
    }

    pub(super) fn dispatch(
        &mut self,
        target: PreviewTarget,
        existing_git_meta: Option<git::GitMetaPaths>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.in_flight = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let resp = load_preview_target(generation, target, existing_git_meta, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(resp);
            }
        });
    }

    pub(super) fn poll(&mut self, state: &mut AppState) {
        if self.debounce_deadline.is_some_and(|d| Instant::now() >= d) {
            self.debounce_deadline = None;
            if let Some(target) = self.pending_target.take() {
                self.dispatch(target, None);
            }
        }
        while let Ok(resp) = self.rx.try_recv() {
            if resp.generation == self.generation && state.preview.open {
                self.in_flight = false;
                self.cancel = None;
                let had_error = resp.error.is_some();
                state.preview.content = resp.content;
                state.preview.is_diff = resp.is_diff;
                state.preview.is_binary = resp.is_binary;
                state.preview.truncated = resp.truncated;
                state.preview.error = resp.error;
                state.preview.loading = false;
                if resp.git_meta.is_some() {
                    state.preview.git_meta = resp.git_meta;
                }
                // Commit signature only after a successful load so transient errors retry.
                if !had_error {
                    state.preview.signature = Some(resp.signature);
                }
            }
        }
    }
}

fn load_preview_target(
    generation: u64,
    target: PreviewTarget,
    existing_git_meta: Option<git::GitMetaPaths>,
    cancel: &AtomicBool,
) -> PreviewResponse {
    match &target {
        PreviewTarget::File(path) => {
            let signature = compute_preview_signature(&target, None);
            match viewer::load_file(path) {
                Ok(loaded) => PreviewResponse {
                    generation,
                    content: loaded.content,
                    is_diff: false,
                    is_binary: loaded.is_binary,
                    truncated: loaded.truncated,
                    error: None,
                    signature,
                    git_meta: None,
                },
                Err(e) => PreviewResponse {
                    generation,
                    content: String::new(),
                    is_diff: false,
                    is_binary: false,
                    truncated: false,
                    error: Some(format!("Cannot read file: {}", e)),
                    signature,
                    git_meta: None,
                },
            }
        }
        PreviewTarget::GitDiff {
            dir,
            path,
            category,
        } => {
            let git_meta = existing_git_meta.or_else(|| git::metadata_paths(dir));
            let signature = compute_preview_signature(&target, git_meta.as_ref());
            let (content, truncated) = match category {
                GitCategory::Staged => git::diff_staged(dir, path, Some(cancel)),
                GitCategory::Unstaged => git::diff_unstaged(dir, path, Some(cancel)),
                GitCategory::Untracked => git::diff_untracked(dir, path, Some(cancel)),
                GitCategory::Header => (String::new(), false),
            };
            PreviewResponse {
                generation,
                content,
                is_diff: true,
                is_binary: false,
                truncated,
                error: None,
                signature,
                git_meta,
            }
        }
    }
}

pub(super) fn apply_view_reload(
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

pub(super) fn poll_view_live_update(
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
        if !state.view_loading || state.mode != Mode::View {
            view_runner.cancel_pending();
        }
        return;
    }
    if state.view_loading {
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
        view_runner.dispatch(job, None, None);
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

    let head_changed = state
        .view_signature
        .as_ref()
        .is_some_and(|prev| prev.head != sig.head);
    let track_git =
        state.is_git_repo || state.view_from_git || state.view_diff_state != ViewDiffState::Normal;
    let refresh_meta_for =
        (head_changed && track_git).then(|| (state.current_path.clone(), state.view_path.clone()));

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
    view_runner.dispatch(job, Some(sig), refresh_meta_for);
}

#[cfg(test)]
mod tests {
    use super::PreviewRunner;
    use crate::state::{AppState, FileEntry, PREVIEW_MIN_WIDTH};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn preview_runner_live_reloads_and_preserves_scroll() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("peek_preview_live_test_{}", nanos));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello.txt");
        std::fs::write(&file, "version-one\nline2\nline3\n").unwrap();

        let mut state = AppState::new(dir.clone());
        state.entries = vec![FileEntry {
            name: "hello.txt".to_string(),
            path: file.clone(),
            depth: 0,
            is_expanded: false,
            is_dir: false,
            is_symlink: false,
            is_executable: false,
            is_hidden: false,
            git_ignored: false,
            size: 24,
        }];
        state.preview.open = true;

        let mut runner = PreviewRunner::new();
        runner.sync(&mut state, PREVIEW_MIN_WIDTH);
        runner.debounce_deadline = Some(Instant::now() - Duration::from_millis(1));
        let deadline = Instant::now() + Duration::from_secs(2);
        while state.preview.loading && Instant::now() < deadline {
            runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.preview.content, "version-one\nline2\nline3\n");
        assert!(state.preview.signature.is_some());

        // Simulate user scrolled in preview, then external change on disk.
        state.preview.scroll = 1;
        state.preview.hscroll = 2;
        std::fs::write(&file, "version-two-live\nline2\nline3\n").unwrap();
        runner.last_poll = Instant::now() - Duration::from_secs(1);
        runner.sync(&mut state, PREVIEW_MIN_WIDTH);
        assert!(
            !state.preview.loading,
            "live reload should not flash loading state"
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        while state.preview.content != "version-two-live\nline2\nline3\n"
            && Instant::now() < deadline
        {
            runner.poll(&mut state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.preview.content, "version-two-live\nline2\nline3\n");
        assert_eq!(state.preview.scroll, 1);
        assert_eq!(state.preview.hscroll, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
