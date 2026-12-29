use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Browse,
    View,
    Edit,
    GitStatus,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ViewDiffState {
    Normal,
    Unstaged,
    Staged,
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SearchMode {
    Off,
    FileName,
    RepoContent,
    InFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMode {
    None,
    Text,
    Confirm,
    Actions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePrompt {
    None,
    ActionMenu,
    NewFile {
        base_dir: PathBuf,
        input: String,
        cursor: usize,
    },
    NewDir {
        base_dir: PathBuf,
        input: String,
        cursor: usize,
    },
    Rename {
        parent_dir: PathBuf,
        original: String,
        input: String,
        cursor: usize,
    },
    GitCommit {
        input: String,
        cursor: usize,
    },
    ConfirmDelete {
        parent_dir: PathBuf,
        name: String,
        is_dir: bool,
    },
    ConfirmDiscard {
        path: PathBuf,
        display_path: String,
    },
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub depth: usize,
    pub is_expanded: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_executable: bool,
    pub is_hidden: bool,
    pub git_ignored: bool,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub path: PathBuf,
    pub line: usize,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseGitMark {
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitCategory {
    Header,
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Debug, Clone)]
pub struct GitEntry {
    pub path: PathBuf,
    pub display_path: String,
    pub status: String,
    pub is_header: bool,
    pub category: GitCategory,
    pub count: usize,
    pub is_intent_to_add: bool,
}

type GitStatusGroups = (Vec<GitEntry>, Vec<GitEntry>, Vec<GitEntry>);

/// File metadata snapshot used to detect on-disk changes while viewing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewSignature {
    pub file: Option<(SystemTime, u64)>,
    pub index: Option<(SystemTime, u64)>,
    pub head: Option<(SystemTime, u64)>,
    pub branch_ref: Option<(SystemTime, u64)>,
    pub packed_refs: Option<(SystemTime, u64)>,
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub(crate) fn signature_with_git_meta(
    file_path: &Path,
    meta: Option<&crate::git::GitMetaPaths>,
) -> ViewSignature {
    let (index, head, branch_ref, packed_refs) = match meta {
        Some(m) => (
            file_stamp(&m.index),
            file_stamp(&m.head),
            m.branch_ref.as_deref().and_then(file_stamp),
            file_stamp(&m.packed_refs),
        ),
        None => (None, None, None, None),
    };
    ViewSignature {
        file: file_stamp(file_path),
        index,
        head,
        branch_ref,
        packed_refs,
    }
}

pub(crate) fn compute_view_signature(state: &AppState) -> ViewSignature {
    let track_git =
        state.is_git_repo || state.view_from_git || state.view_diff_state != ViewDiffState::Normal;
    let meta = track_git.then_some(state.view_git_meta.as_ref()).flatten();
    signature_with_git_meta(&state.view_path, meta)
}

pub(crate) fn compute_preview_signature(
    target: &PreviewTarget,
    git_meta: Option<&crate::git::GitMetaPaths>,
) -> ViewSignature {
    match target {
        PreviewTarget::File(path) => signature_with_git_meta(path, None),
        PreviewTarget::GitDiff { path, .. } => signature_with_git_meta(path, git_meta),
    }
}

pub const PREVIEW_MIN_WIDTH: u16 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewTarget {
    File(PathBuf),
    GitDiff {
        dir: PathBuf,
        path: PathBuf,
        category: GitCategory,
    },
}

#[derive(Debug, Default)]
pub struct PreviewState {
    pub open: bool,
    pub focused: bool,
    pub scroll: usize,
    pub max_scroll: usize,
    pub hscroll: usize,
    pub max_hscroll: usize,
    pub target: Option<PreviewTarget>,
    pub title: String,
    pub content: String,
    pub is_diff: bool,
    pub is_binary: bool,
    pub truncated: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub signature: Option<ViewSignature>,
    pub git_meta: Option<crate::git::GitMetaPaths>,
}

pub struct AppState {
    pub root_path: PathBuf,
    pub current_path: PathBuf,
    pub entries: Vec<FileEntry>,
    pub selected_index: usize,
    pub scroll_offset: usize,
    pub error_message: Option<String>,
    pub status_notice: Option<(String, Instant)>,
    pub mode: Mode,
    pub view_content: String,
    pub view_scroll: usize,
    pub view_max_scroll: usize,
    pub view_pending_line: Option<usize>,
    pub view_top_logical_line: usize,
    pub view_wrap: bool,
    pub view_hscroll: usize,
    pub view_max_hscroll: usize,
    pub view_path: PathBuf,
    pub view_is_binary: bool,
    pub view_truncated: bool,
    pub view_line_count: usize,
    pub view_update_notice: Option<(String, Instant)>,
    pub view_loading: bool,
    pub view_signature: Option<ViewSignature>,
    pub view_git_meta: Option<crate::git::GitMetaPaths>,
    pub search_mode: SearchMode,
    pub search_query: String,
    pub search_cursor: usize,
    pub search_results: Vec<SearchResult>,
    pub search_selected: usize,
    pub search_scroll: usize,
    pub search_matches: Vec<(usize, usize)>,
    pub search_current_match: usize,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub search_tool_error: Option<String>,
    pub search_query_error: Option<String>,
    pub search_loading: bool,
    pub search_truncated: bool,
    pub git_entries: Vec<GitEntry>,
    pub git_groups_cache: GitStatusGroups,
    pub git_status_truncated: bool,
    pub git_loading: bool,
    pub git_selected: usize,
    pub git_scroll: usize,
    pub view_diff_state: ViewDiffState,
    pub view_from_git: bool,
    pub view_file_status: Option<String>,
    pub view_has_staged: bool,
    pub view_has_unstaged: bool,
    pub view_is_untracked: bool,
    pub is_git_repo: bool,
    pub git_branch: Option<String>,
    pub browse_git_marks: HashMap<String, BrowseGitMark>,
    pub browse_git_marks_dir: Option<PathBuf>,
    pub edit_buffer: Option<crate::buffer::TextBuffer>,
    pub edit_return_mode: Mode,
    pub edit_viewport_height: usize,
    pub edit_clipboard: String,
    pub goto_line_active: bool,
    pub goto_line_query: String,
    pub goto_line_cursor: usize,
    pub file_prompt: FilePrompt,
    pub show_hidden: bool,
    pub expanded_dirs: HashSet<PathBuf>,
    pub collapsed_git_sections: HashSet<String>,
    pub preview: PreviewState,
}

impl AppState {
    pub fn new(path: PathBuf) -> Self {
        let root = path.clone();
        let is_git = Self::check_is_git_repo(&root);
        Self {
            root_path: root,
            current_path: path,
            entries: Vec::new(),
            selected_index: 0,
            scroll_offset: 0,
            error_message: None,
            status_notice: None,
            mode: Mode::Browse,
            view_content: String::new(),
            view_scroll: 0,
            view_max_scroll: 0,
            view_pending_line: None,
            view_top_logical_line: 0,
            view_wrap: true,
            view_hscroll: 0,
            view_max_hscroll: 0,
            view_path: PathBuf::new(),
            view_is_binary: false,
            view_truncated: false,
            view_line_count: 0,
            view_update_notice: None,
            view_loading: false,
            view_signature: None,
            view_git_meta: None,
            search_mode: SearchMode::Off,
            search_query: String::new(),
            search_cursor: 0,
            search_results: Vec::new(),
            search_selected: 0,
            search_scroll: 0,
            search_matches: Vec::new(),
            search_current_match: 0,
            case_sensitive: false,
            whole_word: false,
            search_tool_error: None,
            search_query_error: None,
            search_loading: false,
            search_truncated: false,
            git_entries: Vec::new(),
            git_groups_cache: (Vec::new(), Vec::new(), Vec::new()),
            git_status_truncated: false,
            git_loading: false,
            git_selected: 0,
            git_scroll: 0,
            view_diff_state: ViewDiffState::Normal,
            view_from_git: false,
            view_file_status: None,
            view_has_staged: false,
            view_has_unstaged: false,
            view_is_untracked: false,
            is_git_repo: is_git,
            git_branch: None,
            browse_git_marks: HashMap::new(),
            browse_git_marks_dir: None,
            edit_buffer: None,
            edit_return_mode: Mode::Browse,
            edit_viewport_height: 20,
            edit_clipboard: String::new(),
            goto_line_active: false,
            goto_line_query: String::new(),
            goto_line_cursor: 0,
            file_prompt: FilePrompt::None,
            show_hidden: false,
            expanded_dirs: HashSet::new(),
            collapsed_git_sections: HashSet::new(),
            preview: PreviewState::default(),
        }
    }

    fn check_is_git_repo(path: &PathBuf) -> bool {
        let output = Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(path)
            .stdin(std::process::Stdio::null())
            .output();
        if let Ok(out) = output {
            out.status.success()
        } else {
            false
        }
    }

    pub fn prompt_mode(&self) -> PromptMode {
        match &self.file_prompt {
            FilePrompt::None => PromptMode::None,
            FilePrompt::ActionMenu => PromptMode::Actions,
            FilePrompt::ConfirmDelete { .. } | FilePrompt::ConfirmDiscard { .. } => {
                PromptMode::Confirm
            }
            FilePrompt::NewFile { .. }
            | FilePrompt::NewDir { .. }
            | FilePrompt::Rename { .. }
            | FilePrompt::GitCommit { .. } => PromptMode::Text,
        }
    }

    pub fn selected_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.selected_index)
    }

    pub fn up(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        if self.selected_index > 0 {
            self.selected_index -= 1;
            if self.selected_index < self.scroll_offset {
                self.scroll_offset = self.selected_index;
            }
        } else {
            self.selected_index = self.entries.len() - 1;
        }
    }

    pub fn down(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        if self.selected_index + 1 < self.entries.len() {
            self.selected_index += 1;
        } else {
            self.selected_index = 0;
        }
    }

    pub fn go_to_parent(&mut self) {
        if self.current_path == self.root_path {
            return;
        }
        if let Some(parent) = self.current_path.parent() {
            if parent.to_string_lossy().is_empty() {
                return;
            }
            let prev_dir = self.current_path.clone();
            let prev_name = prev_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string());
            let prev_expanded = std::mem::take(&mut self.expanded_dirs);
            self.current_path = parent.to_path_buf();
            self.selected_index = 0;
            self.scroll_offset = 0;
            if let Err(e) = self.refresh() {
                self.current_path = prev_dir;
                self.expanded_dirs = prev_expanded;
                let _ = self.refresh();
                self.error_message = Some(format!("Cannot access parent: {}", e));
            } else if let Some(name) = prev_name
                && let Some(pos) = self.entries.iter().position(|e| e.name == name)
            {
                self.selected_index = pos;
            }
        }
    }

    pub fn enter_directory_path(&mut self, new_path: PathBuf) {
        if new_path.is_dir() {
            let prev = self.current_path.clone();
            let prev_expanded = std::mem::take(&mut self.expanded_dirs);
            self.current_path = new_path;
            self.selected_index = 0;
            self.scroll_offset = 0;
            if let Err(e) = self.refresh() {
                self.current_path = prev;
                self.expanded_dirs = prev_expanded;
                let _ = self.refresh();
                self.error_message = Some(format!("Cannot enter directory: {}", e));
            }
        }
    }

    pub fn toggle_expand_selected(&mut self) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        if !entry.is_dir || entry.is_symlink {
            return;
        }
        let target = entry.path.clone();
        if !self.expanded_dirs.remove(&target) {
            self.expanded_dirs.insert(target.clone());
        }
        if let Err(e) = self.refresh() {
            self.error_message = Some(format!("Cannot read directory: {}", e));
            return;
        }
        if let Some(pos) = self.entries.iter().position(|e| e.path == target) {
            self.selected_index = pos;
        }
    }

    pub fn toggle_space_selected(&mut self) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        if entry.is_dir && !entry.is_symlink {
            self.toggle_expand_selected();
        } else if entry.depth > 0
            && let Some(parent) = entry.path.parent()
        {
            let parent_path = parent.to_path_buf();
            self.expanded_dirs.remove(&parent_path);
            if let Err(e) = self.refresh() {
                self.error_message = Some(format!("Cannot read directory: {}", e));
                return;
            }
            if let Some(pos) = self.entries.iter().position(|e| e.path == parent_path) {
                self.selected_index = pos;
            }
        }
    }

    pub fn collapse_or_parent(&mut self) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        if entry.is_dir && entry.is_expanded {
            self.expanded_dirs.remove(&entry.path);
            if let Err(e) = self.refresh() {
                self.error_message = Some(format!("Cannot read directory: {}", e));
                return;
            }
            if let Some(pos) = self.entries.iter().position(|e| e.path == entry.path) {
                self.selected_index = pos;
            }
        } else if entry.depth > 0
            && let Some(parent) = entry.path.parent()
            && let Some(pos) = self.entries.iter().position(|e| e.path == parent)
        {
            self.selected_index = pos;
        }
    }

    pub fn close_preview(&mut self) {
        self.preview = PreviewState::default();
    }

    pub fn invalidate_preview(&mut self) {
        self.preview.target = None;
        self.preview.signature = None;
        self.preview.git_meta = None;
    }

    pub fn preview_scroll_up(&mut self, step: usize) {
        self.preview.scroll = self.preview.scroll.saturating_sub(step);
    }

    pub fn preview_scroll_down(&mut self, step: usize) {
        self.preview.scroll = self
            .preview
            .scroll
            .saturating_add(step)
            .min(self.preview.max_scroll);
    }

    pub fn preview_pan_left(&mut self, step: usize) {
        self.preview.hscroll = self.preview.hscroll.saturating_sub(step);
    }

    pub fn preview_pan_right(&mut self, step: usize) {
        self.preview.hscroll = self
            .preview
            .hscroll
            .saturating_add(step)
            .min(self.preview.max_hscroll);
    }

    pub fn current_preview_target(&self) -> Option<PreviewTarget> {
        match self.mode {
            Mode::Browse if self.search_mode == SearchMode::Off => {
                let entry = self.selected_entry()?;
                (!entry.is_dir).then(|| PreviewTarget::File(entry.path.clone()))
            }
            Mode::GitStatus => {
                let entry = self.git_entries.get(self.git_selected)?;
                (!entry.is_header).then(|| PreviewTarget::GitDiff {
                    dir: self.current_path.clone(),
                    path: entry.path.clone(),
                    category: entry.category,
                })
            }
            _ => None,
        }
    }

    pub fn ensure_visible(&mut self, visible_height: usize) {
        if visible_height == 0 {
            return;
        }
        if self.selected_index < self.scroll_offset {
            self.scroll_offset = self.selected_index;
        } else if self.selected_index >= self.scroll_offset + visible_height {
            self.scroll_offset = self.selected_index.saturating_sub(visible_height - 1);
        }
    }

    pub fn refresh(&mut self) -> Result<(), std::io::Error> {
        self.entries = crate::filesystem::read_directory_tree(
            &self.current_path,
            self.show_hidden,
            &self.expanded_dirs,
        )?;
        if self.selected_index >= self.entries.len() {
            self.selected_index = self.entries.len().saturating_sub(1);
        }
        self.error_message = None;
        self.is_git_repo = Self::check_is_git_repo(&self.current_path);
        self.git_branch = if self.is_git_repo {
            let paths: Vec<(PathBuf, bool)> = self
                .entries
                .iter()
                .map(|e| (e.path.clone(), e.is_dir))
                .collect();
            let ignored = crate::git::ignored_paths(&self.current_path, &paths);
            for entry in &mut self.entries {
                entry.git_ignored = ignored.contains(&entry.path);
            }
            self.get_git_branch()
        } else {
            self.browse_git_marks.clear();
            self.browse_git_marks_dir = None;
            None
        };
        Ok(())
    }

    pub fn toggle_hidden(&mut self) {
        if !crate::filesystem::SUPPORTS_OS_HIDDEN {
            return;
        }
        let prev_path = self.selected_entry().map(|e| e.path.clone());
        self.show_hidden = !self.show_hidden;
        if let Err(e) = self.refresh() {
            self.error_message = Some(format!("Cannot read directory: {}", e));
            return;
        }
        if let Some(path) = prev_path
            && let Some(pos) = self.entries.iter().position(|e| e.path == path)
        {
            self.selected_index = pos;
        } else if self.selected_index >= self.entries.len() {
            self.selected_index = self.entries.len().saturating_sub(1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enter_view(
        &mut self,
        path: PathBuf,
        content: String,
        diff_state: ViewDiffState,
        from_git: bool,
        file_status: Option<String>,
        truncated: bool,
    ) {
        self.view_line_count = content.lines().count();
        self.view_path = path;
        self.view_content = content;
        self.view_scroll = 0;
        self.view_max_scroll = 0;
        self.view_pending_line = None;
        self.view_top_logical_line = 0;
        self.view_hscroll = 0;
        self.view_max_hscroll = 0;
        self.view_diff_state = diff_state;
        self.view_from_git = from_git;
        self.view_file_status = file_status;
        self.view_is_binary = false;
        self.view_truncated = truncated;
        self.view_update_notice = None;
        self.view_loading = false;
        self.view_signature = None;
        self.view_git_meta = None;
        self.error_message = None;
        self.mode = Mode::View;
    }

    pub fn view_scroll_up(&mut self) {
        if self.view_scroll > 0 {
            self.view_scroll -= 1;
        }
    }

    pub fn view_scroll_down(&mut self) {
        if self.view_scroll < self.view_max_scroll {
            self.view_scroll += 1;
        }
    }

    pub fn view_scroll_up_by(&mut self, lines: usize) {
        self.view_scroll = self.view_scroll.saturating_sub(lines);
    }

    pub fn view_scroll_down_by(&mut self, lines: usize) {
        self.view_scroll = self
            .view_scroll
            .saturating_add(lines)
            .min(self.view_max_scroll);
    }

    pub fn view_toggle_wrap(&mut self) {
        self.view_wrap = !self.view_wrap;
        if self.view_wrap {
            self.view_hscroll = 0;
            self.view_max_hscroll = 0;
        }
    }

    pub fn view_pan_left(&mut self, cols: usize) {
        if !self.view_wrap {
            self.view_hscroll = self.view_hscroll.saturating_sub(cols);
        }
    }

    pub fn view_pan_right(&mut self, cols: usize) {
        if !self.view_wrap {
            self.view_hscroll = self
                .view_hscroll
                .saturating_add(cols)
                .min(self.view_max_hscroll);
        }
    }

    pub fn up_by(&mut self, steps: usize) {
        if self.entries.is_empty() {
            return;
        }
        self.selected_index = self.selected_index.saturating_sub(steps);
    }

    pub fn down_by(&mut self, steps: usize) {
        if self.entries.is_empty() {
            return;
        }
        self.selected_index = (self.selected_index + steps).min(self.entries.len() - 1);
    }

    pub fn git_up_by(&mut self, steps: usize) {
        if self.git_entries.is_empty() {
            return;
        }
        self.git_selected = self.git_selected.saturating_sub(steps);
    }

    pub fn git_down_by(&mut self, steps: usize) {
        if self.git_entries.is_empty() {
            return;
        }
        self.git_selected = (self.git_selected + steps).min(self.git_entries.len() - 1);
    }

    pub fn toggle_case_sensitive(&mut self) {
        self.case_sensitive = !self.case_sensitive;
    }

    pub fn toggle_whole_word(&mut self) {
        self.whole_word = !self.whole_word;
    }

    pub fn enter_file_search(&mut self) {
        self.search_mode = SearchMode::FileName;
        self.search_query = String::new();
        self.search_cursor = 0;
        self.search_results = Vec::new();
        self.search_selected = 0;
        self.search_scroll = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_tool_error = Self::check_fd();
        self.search_query_error = None;
        self.search_loading = false;
        self.search_truncated = false;
    }

    pub fn enter_content_search(&mut self) {
        self.search_mode = SearchMode::RepoContent;
        self.search_query = String::new();
        self.search_cursor = 0;
        self.search_results = Vec::new();
        self.search_selected = 0;
        self.search_scroll = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_tool_error = Self::check_rg();
        self.search_query_error = None;
        self.search_loading = false;
        self.search_truncated = false;
    }

    pub fn enter_infile_search(&mut self) {
        self.search_mode = SearchMode::InFile;
        self.search_query = String::new();
        self.search_cursor = 0;
        self.search_matches = Vec::new();
        self.search_current_match = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_query_error = None;
        self.search_loading = false;
        self.search_truncated = false;
    }

    pub fn cancel_search(&mut self) {
        self.search_mode = SearchMode::Off;
        self.search_query = String::new();
        self.search_cursor = 0;
        self.search_results = Vec::new();
        self.search_selected = 0;
        self.search_scroll = 0;
        self.search_matches = Vec::new();
        self.search_current_match = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_tool_error = None;
        self.search_query_error = None;
        self.search_loading = false;
        self.search_truncated = false;
    }

    fn check_fd() -> Option<String> {
        if Command::new("fd")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok()
            || Command::new("fdfind")
                .arg("--version")
                .stdin(std::process::Stdio::null())
                .output()
                .is_ok()
        {
            None
        } else {
            Some("fd/fdfind not found — install fd for file search".to_string())
        }
    }

    fn check_rg() -> Option<String> {
        if Command::new("rg")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok()
        {
            None
        } else {
            Some("rg not found — install ripgrep for text search".to_string())
        }
    }

    pub fn populate_search_results(&mut self, results: Vec<SearchResult>) {
        self.search_results = results;
        self.search_selected = 0;
        self.search_scroll = 0;
    }

    pub fn update_infile_search(&mut self) {
        self.update_infile_search_inner(true);
    }

    pub fn refresh_infile_search_preserving_position(&mut self) {
        self.update_infile_search_inner(false);
    }

    fn update_infile_search_inner(&mut self, jump_to_first: bool) {
        let prev_match = self.search_current_match;
        self.search_matches.clear();
        self.search_current_match = 0;
        if self.search_query.is_empty() {
            return;
        }
        let query_chars: Vec<char> = if self.case_sensitive {
            self.search_query.chars().collect()
        } else {
            self.search_query.to_lowercase().chars().collect()
        };
        let query_len = query_chars.len();
        let is_log = self.view_file_status.as_deref() == Some("Log");
        let log_author_w = is_log.then(|| crate::git::log_author_col_width(&self.view_content));
        let mut matches = Vec::new();
        for (line_idx, line) in self.view_content.lines().enumerate() {
            if let Some(author_w) = log_author_w {
                let display = crate::git::log_line_for_search(line, author_w);
                collect_line_matches(
                    &mut matches,
                    line_idx,
                    &display,
                    &query_chars,
                    query_len,
                    self.case_sensitive,
                    self.whole_word,
                );
            } else {
                collect_line_matches(
                    &mut matches,
                    line_idx,
                    line,
                    &query_chars,
                    query_len,
                    self.case_sensitive,
                    self.whole_word,
                );
            }
        }
        self.search_matches = matches;
        if !self.search_matches.is_empty() {
            if jump_to_first {
                self.search_current_match = 0;
                self.view_pending_line = Some(self.search_matches[0].0);
            } else {
                self.search_current_match = prev_match.min(self.search_matches.len() - 1);
            }
        }
    }

    pub fn update_editor_search(&mut self) {
        self.search_matches.clear();
        self.search_current_match = 0;
        if self.search_query.is_empty() {
            return;
        }
        let query_chars: Vec<char> = if self.case_sensitive {
            self.search_query.chars().collect()
        } else {
            self.search_query.to_lowercase().chars().collect()
        };
        let query_len = query_chars.len();
        let mut matches = Vec::new();
        if let Some(buf) = self.edit_buffer.as_ref() {
            for (line_idx, line) in buf.lines.iter().enumerate() {
                collect_line_matches(
                    &mut matches,
                    line_idx,
                    line,
                    &query_chars,
                    query_len,
                    self.case_sensitive,
                    self.whole_word,
                );
            }
        }
        self.search_matches = matches;
        if let Some(&(line_idx, col_idx)) = self.search_matches.first()
            && let Some(buf) = self.edit_buffer.as_mut()
        {
            self.search_current_match = 0;
            buf.jump_to_line_col(line_idx, col_idx);
        }
    }

    pub fn next_infile_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_current_match = (self.search_current_match + 1) % self.search_matches.len();
        if self.mode == Mode::Edit {
            let (line_idx, col_idx) = self.search_matches[self.search_current_match];
            if let Some(buf) = self.edit_buffer.as_mut() {
                buf.jump_to_line_col(line_idx, col_idx);
            }
        } else {
            self.view_pending_line = Some(self.search_matches[self.search_current_match].0);
        }
    }

    pub fn prev_infile_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_current_match = if self.search_current_match == 0 {
            self.search_matches.len() - 1
        } else {
            self.search_current_match - 1
        };
        if self.mode == Mode::Edit {
            let (line_idx, col_idx) = self.search_matches[self.search_current_match];
            if let Some(buf) = self.edit_buffer.as_mut() {
                buf.jump_to_line_col(line_idx, col_idx);
            }
        } else {
            self.view_pending_line = Some(self.search_matches[self.search_current_match].0);
        }
    }

    pub fn search_up(&mut self) {
        if self.search_results.is_empty() {
            return;
        }
        if self.search_selected > 0 {
            self.search_selected -= 1;
        } else {
            self.search_selected = self.search_results.len() - 1;
        }
    }

    pub fn search_down(&mut self) {
        if self.search_results.is_empty() {
            return;
        }
        if self.search_selected + 1 < self.search_results.len() {
            self.search_selected += 1;
        } else {
            self.search_selected = 0;
        }
    }

    pub fn search_result_entry(&self) -> Option<&SearchResult> {
        self.search_results.get(self.search_selected)
    }

    pub fn ensure_search_visible(&mut self, visible_height: usize) {
        let total = self.search_results.len();
        if total == 0 {
            return;
        }
        if self.search_selected < self.search_scroll {
            self.search_scroll = self.search_selected;
        } else if self.search_selected >= self.search_scroll + visible_height {
            self.search_scroll = self.search_selected.saturating_sub(visible_height - 1);
        }
    }

    fn get_repo_root(&self) -> Option<PathBuf> {
        let output = Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(&self.current_path)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if output.status.success() {
            let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Some(PathBuf::from(path_str))
        } else {
            None
        }
    }

    pub fn get_git_branch(&self) -> Option<String> {
        crate::git::get_branch(&self.current_path)
    }

    fn read_git_status_groups(&self) -> io::Result<(GitStatusGroups, bool)> {
        let repo_root = self
            .get_repo_root()
            .ok_or_else(|| io::Error::other("Not a git repository"))?;
        let res = crate::git::read_status(&repo_root, None)?;
        Ok((res.groups, res.truncated))
    }

    pub fn refresh_view_signature(&mut self) {
        self.view_git_meta = if self.is_git_repo
            || self.view_from_git
            || self.view_diff_state != ViewDiffState::Normal
        {
            crate::git::metadata_paths(&self.current_path)
        } else {
            None
        };
        self.view_signature = Some(compute_view_signature(self));
    }

    pub fn git_paths_for_section(&self, section: &str) -> io::Result<Vec<PathBuf>> {
        crate::git::section_paths(&self.current_path, section, None)
    }

    /// Apply freshly loaded git status while keeping the current selection/scroll.
    pub fn apply_git_refresh(
        &mut self,
        groups: GitStatusGroups,
        truncated: bool,
        branch: Option<String>,
    ) {
        let prev_idx = self.git_selected;
        let prev_scroll = self.git_scroll;
        let prev_key = self.git_entries.get(self.git_selected).map(|e| {
            (
                e.is_header,
                e.display_path.clone(),
                e.category,
                e.path.clone(),
            )
        });

        self.git_groups_cache = groups;
        self.git_status_truncated = truncated;
        self.git_loading = false;
        if let Some(branch) = branch {
            self.git_branch = Some(branch);
        }
        self.rebuild_git_entries();

        if !self.git_entries.is_empty()
            && let Some((is_header, display_path, category, path)) = prev_key
        {
            let restored = self.git_entries.iter().position(|e| {
                if is_header {
                    e.is_header && e.display_path == display_path
                } else {
                    !e.is_header && e.category == category && e.path == path
                }
            });
            self.git_selected =
                restored.unwrap_or_else(|| prev_idx.min(self.git_entries.len() - 1));
            self.git_scroll = prev_scroll.min(self.git_entries.len().saturating_sub(1));
        }
    }

    pub fn refresh_git_preserving_selection(&mut self) -> io::Result<()> {
        let repo_root = self
            .get_repo_root()
            .ok_or_else(|| io::Error::other("Not a git repository"))?;
        let res = crate::git::read_status(&repo_root, None)?;
        self.apply_git_refresh(res.groups, res.truncated, res.branch);
        Ok(())
    }

    pub fn load_git_entries(&mut self) -> io::Result<()> {
        let (groups, truncated) = self.read_git_status_groups()?;
        self.git_groups_cache = groups;
        self.git_status_truncated = truncated;
        self.rebuild_git_entries();
        Ok(())
    }

    /// Rebuild visible git entries from cached status without spawning `git status` again.
    pub fn rebuild_git_entries(&mut self) {
        let (staged, unstaged, untracked) = self.git_groups_cache.clone();
        let mut entries = Vec::new();

        if !staged.is_empty() {
            let count = staged.len();
            entries.push(GitEntry {
                path: PathBuf::new(),
                display_path: "Staged Changes".to_string(),
                status: String::new(),
                is_header: true,
                category: GitCategory::Header,
                count,
                is_intent_to_add: false,
            });
            if !self.collapsed_git_sections.contains("Staged Changes") {
                entries.extend(staged);
            }
        }

        if !unstaged.is_empty() {
            let count = unstaged.len();
            entries.push(GitEntry {
                path: PathBuf::new(),
                display_path: "Unstaged Changes".to_string(),
                status: String::new(),
                is_header: true,
                category: GitCategory::Header,
                count,
                is_intent_to_add: false,
            });
            if !self.collapsed_git_sections.contains("Unstaged Changes") {
                entries.extend(unstaged);
            }
        }

        if !untracked.is_empty() {
            let count = untracked.len();
            entries.push(GitEntry {
                path: PathBuf::new(),
                display_path: "Untracked Files".to_string(),
                status: String::new(),
                is_header: true,
                category: GitCategory::Header,
                count,
                is_intent_to_add: false,
            });
            if !self.collapsed_git_sections.contains("Untracked Files") {
                entries.extend(untracked);
            }
        }

        self.git_entries = entries;
        self.git_selected = 0;
        self.git_scroll = 0;

        // Select first non-header item
        if !self.git_entries.is_empty()
            && self.git_entries[0].is_header
            && self.git_entries.len() > 1
        {
            self.git_selected = 1;
        }
    }

    fn git_section_for_entry(entry: &GitEntry) -> &'static str {
        if entry.is_header {
            match entry.display_path.as_str() {
                "Staged Changes" => "Staged Changes",
                "Unstaged Changes" => "Unstaged Changes",
                "Untracked Files" => "Untracked Files",
                _ => "",
            }
        } else {
            match entry.category {
                GitCategory::Staged => "Staged Changes",
                GitCategory::Unstaged => "Unstaged Changes",
                GitCategory::Untracked => "Untracked Files",
                GitCategory::Header => "",
            }
        }
    }

    pub fn git_toggle_expand_selected(&mut self) {
        let Some(entry) = self.git_entries.get(self.git_selected).cloned() else {
            return;
        };
        if !entry.is_header {
            return;
        }
        let section = entry.display_path;
        if !self.collapsed_git_sections.remove(&section) {
            self.collapsed_git_sections.insert(section.clone());
        }
        self.rebuild_git_entries();
        if let Some(pos) = self
            .git_entries
            .iter()
            .position(|e| e.is_header && e.display_path == section)
        {
            self.git_selected = pos;
        }
    }

    pub fn git_toggle_space_selected(&mut self) {
        let Some(entry) = self.git_entries.get(self.git_selected).cloned() else {
            return;
        };
        if entry.is_header {
            self.git_toggle_expand_selected();
            return;
        }
        let section = Self::git_section_for_entry(&entry);
        if section.is_empty() {
            return;
        }
        self.collapsed_git_sections.insert(section.to_string());
        self.rebuild_git_entries();
        if let Some(pos) = self
            .git_entries
            .iter()
            .position(|e| e.is_header && e.display_path == section)
        {
            self.git_selected = pos;
        }
    }

    pub fn git_collapse_or_header(&mut self) {
        let Some(entry) = self.git_entries.get(self.git_selected).cloned() else {
            return;
        };
        if entry.is_header {
            if !self.collapsed_git_sections.contains(&entry.display_path) {
                self.git_toggle_expand_selected();
            }
            return;
        }
        let section = Self::git_section_for_entry(&entry);
        if let Some(pos) = self
            .git_entries
            .iter()
            .position(|e| e.is_header && e.display_path == section)
        {
            self.git_selected = pos;
        }
    }

    pub fn git_up(&mut self) {
        if self.git_entries.is_empty() {
            return;
        }
        if self.git_selected > 0 {
            self.git_selected -= 1;
        } else {
            self.git_selected = self.git_entries.len() - 1;
        }
    }

    pub fn git_down(&mut self) {
        if self.git_entries.is_empty() {
            return;
        }
        if self.git_selected + 1 < self.git_entries.len() {
            self.git_selected += 1;
        } else {
            self.git_selected = 0;
        }
    }

    pub fn git_ensure_visible(&mut self, visible_height: usize) {
        let total = self.git_entries.len();
        if total == 0 {
            return;
        }
        if self.git_selected < self.git_scroll {
            self.git_scroll = self.git_selected;
        } else if self.git_selected >= self.git_scroll + visible_height {
            self.git_scroll = self.git_selected.saturating_sub(visible_height - 1);
        }
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}

pub fn insert_char_at(s: &mut String, cursor: &mut usize, c: char) {
    let clamped = (*cursor).min(s.chars().count());
    let byte_idx = char_to_byte(s, clamped);
    s.insert(byte_idx, c);
    *cursor = clamped + 1;
}

pub fn backspace_at(s: &mut String, cursor: &mut usize) -> bool {
    let clamped = (*cursor).min(s.chars().count());
    if clamped == 0 {
        *cursor = 0;
        return false;
    }
    let start = char_to_byte(s, clamped - 1);
    let end = char_to_byte(s, clamped);
    s.replace_range(start..end, "");
    *cursor = clamped - 1;
    true
}

pub fn delete_at(s: &mut String, cursor: &mut usize) -> bool {
    let len = s.chars().count();
    let clamped = (*cursor).min(len);
    *cursor = clamped;
    if clamped >= len {
        return false;
    }
    let start = char_to_byte(s, clamped);
    let end = char_to_byte(s, clamped + 1);
    s.replace_range(start..end, "");
    true
}

fn collect_line_matches(
    out: &mut Vec<(usize, usize)>,
    line_idx: usize,
    line: &str,
    query_chars: &[char],
    query_len: usize,
    case_sensitive: bool,
    whole_word: bool,
) {
    let haystack: Vec<char> = if case_sensitive {
        line.chars().collect()
    } else {
        line.to_lowercase().chars().collect()
    };
    let mut start = 0;
    while start + query_len <= haystack.len() {
        if haystack[start..start + query_len] == query_chars[..]
            && (!whole_word || is_word_boundary(&haystack, start, query_len))
        {
            out.push((line_idx, start));
        }
        start += 1;
    }
}

fn is_word_boundary(chars: &[char], pos: usize, len: usize) -> bool {
    let is_word = |&c: &char| c.is_alphanumeric() || c == '_';
    let before_ok = pos == 0 || !is_word(&chars[pos - 1]);
    let after_ok = pos + len >= chars.len() || !is_word(&chars[pos + len]);
    before_ok && after_ok
}

#[cfg(test)]
mod tests {
    use super::{backspace_at, delete_at, insert_char_at};

    #[test]
    fn line_input_cursor_editing_utf8() {
        let mut s = String::from("hélo");
        let mut cur = 2; // between 'é' and 'l'
        insert_char_at(&mut s, &mut cur, 'l');
        assert_eq!(s, "héllo");
        assert_eq!(cur, 3);

        assert!(backspace_at(&mut s, &mut cur));
        assert_eq!(s, "hélo");
        assert_eq!(cur, 2);

        assert!(delete_at(&mut s, &mut cur));
        assert_eq!(s, "héo");
        assert_eq!(cur, 2);

        cur = 0;
        assert!(!backspace_at(&mut s, &mut cur));
        cur = 3;
        assert!(!delete_at(&mut s, &mut cur));
    }

    #[test]
    fn log_infile_search_ignores_hidden_ref_prefixes() {
        use super::{AppState, ViewDiffState};
        use std::path::PathBuf;

        let mut state = AppState::new(std::env::temp_dir());
        state.enter_view(
            PathBuf::from("git log"),
            "abc1234\t2026-12-29\tVeryLongAuthorNameSuffixHidden\tHEAD -> refs/heads/main, refs/heads/feature/foo, refs/remotes/origin/feature/foo, tag: refs/tags/v1.0\tinit\n".to_string(),
            ViewDiffState::Normal,
            true,
            Some("Log".to_string()),
            false,
        );
        state.enter_infile_search();

        state.search_query = "SuffixHidden".to_string();
        state.update_infile_search();
        assert!(state.search_matches.is_empty());

        state.search_query = "refs/heads".to_string();
        state.update_infile_search();
        assert!(state.search_matches.is_empty());

        state.search_query = "refs/remotes".to_string();
        state.update_infile_search();
        assert!(state.search_matches.is_empty());

        state.search_query = "refs/tags".to_string();
        state.update_infile_search();
        assert!(state.search_matches.is_empty());

        state.search_query = "feature/foo".to_string();
        state.update_infile_search();
        assert_eq!(state.search_matches.len(), 2);

        state.search_query = "tag: v1.0".to_string();
        state.update_infile_search();
        assert_eq!(state.search_matches.len(), 1);
    }
}
