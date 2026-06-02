use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Browse,
    View,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SearchMode {
    Off,
    FileName,
    RepoContent,
    InFile,
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_executable: bool,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub path: PathBuf,
    pub line: usize,
    pub content: String,
}

pub struct AppState {
    pub root_path: PathBuf,
    pub current_path: PathBuf,
    pub entries: Vec<FileEntry>,
    pub selected_index: usize,
    pub scroll_offset: usize,
    pub error_message: Option<String>,
    pub mode: Mode,
    pub view_content: String,
    pub view_scroll: usize,
    pub view_path: PathBuf,
    pub view_is_binary: bool,
    pub view_truncated: bool,
    pub view_line_count: usize,
    pub search_mode: SearchMode,
    pub search_query: String,
    pub search_results: Vec<SearchResult>,
    pub search_selected: usize,
    pub search_scroll: usize,
    pub search_match_lines: Vec<usize>,
    pub search_current_match: usize,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub search_tool_error: Option<String>,
}

impl AppState {
    pub fn new(path: PathBuf) -> Self {
        let root = path.clone();
        Self {
            root_path: root,
            current_path: path,
            entries: Vec::new(),
            selected_index: 0,
            scroll_offset: 0,
            error_message: None,
            mode: Mode::Browse,
            view_content: String::new(),
            view_scroll: 0,
            view_path: PathBuf::new(),
            view_is_binary: false,
            view_truncated: false,
            view_line_count: 0,
            search_mode: SearchMode::Off,
            search_query: String::new(),
            search_results: Vec::new(),
            search_selected: 0,
            search_scroll: 0,
            search_match_lines: Vec::new(),
            search_current_match: 0,
            case_sensitive: false,
            whole_word: false,
            search_tool_error: None,
        }
    }

    pub fn selected_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.selected_index)
    }

    pub fn up(&mut self) {
        if self.selected_index > 0 {
            self.selected_index -= 1;
            if self.selected_index < self.scroll_offset {
                self.scroll_offset = self.selected_index;
            }
        }
    }

    pub fn down(&mut self) {
        if self.selected_index + 1 < self.entries.len() {
            self.selected_index += 1;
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
            self.current_path = parent.to_path_buf();
            self.selected_index = 0;
            self.scroll_offset = 0;
            if let Err(e) = self.refresh() {
                self.current_path = prev_dir;
                let _ = self.refresh();
                self.error_message = Some(format!("Cannot access parent: {}", e));
            }
        }
    }

    pub fn enter_directory(&mut self, name: &str) {
        let new_path = self.current_path.join(name);
        if new_path.is_dir() {
            let prev = self.current_path.clone();
            self.current_path = new_path;
            self.selected_index = 0;
            self.scroll_offset = 0;
            if let Err(e) = self.refresh() {
                self.current_path = prev;
                let _ = self.refresh();
                self.error_message = Some(format!("Cannot enter directory: {}", e));
            }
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
        self.entries = crate::filesystem::read_directory(&self.current_path)?;
        if self.selected_index >= self.entries.len() {
            self.selected_index = self.entries.len().saturating_sub(1);
        }
        self.error_message = None;
        Ok(())
    }

    pub fn view_scroll_up(&mut self) {
        if self.view_scroll > 0 {
            self.view_scroll -= 1;
        }
    }

    pub fn view_scroll_down(&mut self) {
        self.view_scroll += 1;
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
        self.search_results = Vec::new();
        self.search_selected = 0;
        self.search_scroll = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_tool_error = Self::check_fd();
    }

    pub fn enter_content_search(&mut self) {
        self.search_mode = SearchMode::RepoContent;
        self.search_query = String::new();
        self.search_results = Vec::new();
        self.search_selected = 0;
        self.search_scroll = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_tool_error = Self::check_rg();
    }

    pub fn enter_infile_search(&mut self) {
        self.search_mode = SearchMode::InFile;
        self.search_query = String::new();
        self.search_match_lines = Vec::new();
        self.search_current_match = 0;
        self.case_sensitive = false;
        self.whole_word = false;
    }

    pub fn cancel_search(&mut self) {
        self.search_mode = SearchMode::Off;
        self.search_query = String::new();
        self.search_results = Vec::new();
        self.search_selected = 0;
        self.search_scroll = 0;
        self.search_match_lines = Vec::new();
        self.search_current_match = 0;
        self.case_sensitive = false;
        self.whole_word = false;
        self.search_tool_error = None;
    }

    fn check_fd() -> Option<String> {
        if Command::new("fd").arg("--version").output().is_ok()
            || Command::new("fdfind").arg("--version").output().is_ok()
        {
            None
        } else {
            Some("fd/fdfind not found — install fd for file search".to_string())
        }
    }

    fn check_rg() -> Option<String> {
        if Command::new("rg").arg("--version").output().is_ok() {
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
        self.search_match_lines.clear();
        self.search_current_match = 0;
        if self.search_query.is_empty() {
            return;
        }
        let query_chars: Vec<char> = if self.case_sensitive {
            self.search_query.chars().collect()
        } else {
            self.search_query.to_lowercase().chars().collect()
        };
        for (i, line) in self.view_content.lines().enumerate() {
            let haystack_chars: Vec<char> = if self.case_sensitive {
                line.chars().collect()
            } else {
                line.to_lowercase().chars().collect()
            };
            if let Some(pos) = haystack_chars
                .windows(query_chars.len())
                .position(|w| w == query_chars)
            {
                if self.whole_word {
                    let is_word = |&c: &char| c.is_alphanumeric() || c == '_';
                    let before_ok = pos == 0 || !is_word(&haystack_chars[pos - 1]);
                    let after_ok = pos + query_chars.len() >= haystack_chars.len()
                        || !is_word(&haystack_chars[pos + query_chars.len()]);
                    if before_ok && after_ok {
                        self.search_match_lines.push(i);
                    }
                } else {
                    self.search_match_lines.push(i);
                }
            }
        }
        if !self.search_match_lines.is_empty() {
            self.search_current_match = 0;
            self.view_scroll = self.search_match_lines[0];
        }
    }

    pub fn next_infile_match(&mut self) {
        if self.search_match_lines.is_empty() {
            return;
        }
        self.search_current_match = (self.search_current_match + 1) % self.search_match_lines.len();
        self.view_scroll = self.search_match_lines[self.search_current_match];
    }

    pub fn prev_infile_match(&mut self) {
        if self.search_match_lines.is_empty() {
            return;
        }
        self.search_current_match = if self.search_current_match == 0 {
            self.search_match_lines.len() - 1
        } else {
            self.search_current_match - 1
        };
        self.view_scroll = self.search_match_lines[self.search_current_match];
    }

    pub fn search_up(&mut self) {
        if self.search_selected > 0 {
            self.search_selected -= 1;
        }
    }

    pub fn search_down(&mut self) {
        if self.search_selected + 1 < self.search_results.len() {
            self.search_selected += 1;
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
}
