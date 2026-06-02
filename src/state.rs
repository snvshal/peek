use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Browse,
    View,
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_executable: bool,
}

pub struct AppState {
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
}

impl AppState {
    pub fn new(path: PathBuf) -> Self {
        Self {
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
        let max_scroll = self.view_line_count.saturating_sub(1);
        if self.view_scroll < max_scroll {
            self.view_scroll += 1;
        }
    }
}
