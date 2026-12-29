use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;

pub const MAX_EDIT_SIZE: usize = 1024 * 1024; // 1 MB
const MAX_UNDO: usize = 200;
const MAX_UNDO_BYTES: usize = 8 * 1024 * 1024; // 8 MB cap across undo snapshots
const PASTE_BURST_WINDOW: Duration = Duration::from_millis(15);
pub const TAB_WIDTH: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        }
    }
}

#[derive(Debug)]
pub enum BufferError {
    Binary,
    InvalidUtf8,
    TooLarge(u64),
    Io(io::Error),
}

impl fmt::Display for BufferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BufferError::Binary => {
                write!(f, "Cannot edit binary file — press E for external editor")
            }
            BufferError::InvalidUtf8 => {
                write!(f, "Non-UTF-8 file — press E for external editor")
            }
            BufferError::TooLarge(bytes) => write!(
                f,
                "File too large ({:.1} MB > 1.0 MB) — press E for external editor",
                *bytes as f64 / (1024.0 * 1024.0)
            ),
            BufferError::Io(e) => write!(f, "Cannot open file: {}", e),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    lines: Vec<String>,
    cursor_line: usize,
    cursor_col: usize,
    trailing_newline: bool,
    revision: usize,
}

pub struct TextBuffer {
    pub path: PathBuf,
    pub lines: Vec<String>,
    pub cursor_line: usize,
    pub cursor_col: usize,
    pub scroll_row: usize,
    pub scroll_col: usize,
    pub line_ending: LineEnding,
    pub trailing_newline: bool,
    pub dirty: bool,
    pub confirm_exit: bool,
    pub status_message: Option<String>,
    pub selection_anchor: Option<(usize, usize)>,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    last_insert_at: Option<Instant>,
    next_revision: usize,
    current_revision: usize,
    saved_revision: usize,
}

impl TextBuffer {
    pub fn from_file(path: &Path) -> Result<Self, BufferError> {
        let meta = fs::metadata(path).map_err(BufferError::Io)?;
        if meta.len() > MAX_EDIT_SIZE as u64 {
            return Err(BufferError::TooLarge(meta.len()));
        }

        let data = fs::read(path).map_err(BufferError::Io)?;
        if data.contains(&0) {
            return Err(BufferError::Binary);
        }

        let content = std::str::from_utf8(&data).map_err(|_| BufferError::InvalidUtf8)?;
        Ok(Self::from_str_with_path(path.to_path_buf(), content))
    }

    pub fn from_str_with_path(path: PathBuf, content: &str) -> Self {
        let line_ending = if content.contains("\r\n") {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        };
        let trailing_newline = content.ends_with('\n');

        let mut lines: Vec<String> = if content.is_empty() {
            vec![String::new()]
        } else {
            content
                .split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
                .collect()
        };

        if trailing_newline && lines.len() > 1 && lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        if lines.is_empty() {
            lines.push(String::new());
        }

        Self {
            path,
            lines,
            cursor_line: 0,
            cursor_col: 0,
            scroll_row: 0,
            scroll_col: 0,
            line_ending,
            trailing_newline,
            dirty: false,
            confirm_exit: false,
            status_message: None,
            selection_anchor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_insert_at: None,
            next_revision: 1,
            current_revision: 0,
            saved_revision: 0,
        }
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn current_line_len(&self) -> usize {
        self.lines
            .get(self.cursor_line)
            .map(|l| l.chars().count())
            .unwrap_or(0)
    }

    pub fn to_file_string(&self) -> String {
        let mut out = self.lines.join(self.line_ending.as_str());
        if self.trailing_newline {
            out.push_str(self.line_ending.as_str());
        }
        out
    }

    pub fn save(&mut self) -> io::Result<()> {
        let content = self.to_file_string();
        // Follow symlinks so atomic rename writes through the link instead of replacing it.
        let target_path =
            if fs::symlink_metadata(&self.path).is_ok_and(|m| m.file_type().is_symlink()) {
                fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone())
            } else {
                self.path.clone()
            };
        let orig_perms = fs::metadata(&target_path).ok().map(|m| m.permissions());

        let parent = target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = target_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let tmp_path = parent.join(format!(".{}.peek.{}.tmp", file_name, std::process::id()));

        let write_result = (|| -> io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(content.as_bytes())?;
            file.sync_all()
        })();
        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        if let Some(perms) = orig_perms {
            let _ = fs::set_permissions(&tmp_path, perms);
        }
        if let Err(e) = fs::rename(&tmp_path, &target_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        #[cfg(unix)]
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }

        self.saved_revision = self.current_revision;
        self.dirty = false;
        self.confirm_exit = false;
        self.last_insert_at = None;
        self.status_message = Some("Saved".to_string());
        Ok(())
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
            trailing_newline: self.trailing_newline,
            revision: self.current_revision,
        }
    }

    fn snapshot_bytes(snap: &Snapshot) -> usize {
        snap.lines.iter().map(|l| l.len() + 24).sum()
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(self.snapshot());
        let mut total_bytes: usize = self.undo_stack.iter().map(Self::snapshot_bytes).sum();
        while self.undo_stack.len() > 1
            && (self.undo_stack.len() > MAX_UNDO || total_bytes > MAX_UNDO_BYTES)
        {
            let removed = self.undo_stack.remove(0);
            total_bytes = total_bytes.saturating_sub(Self::snapshot_bytes(&removed));
        }
        self.redo_stack.clear();
        self.current_revision = self.next_revision;
        self.next_revision += 1;
        self.dirty = self.current_revision != self.saved_revision;
        self.status_message = None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.snapshot());
        self.lines = prev.lines;
        self.cursor_line = prev.cursor_line.min(self.lines.len().saturating_sub(1));
        self.cursor_col = prev.cursor_col.min(self.current_line_len());
        self.trailing_newline = prev.trailing_newline;
        self.current_revision = prev.revision;
        self.dirty = self.current_revision != self.saved_revision;
        self.confirm_exit = false;
        self.selection_anchor = None;
        self.last_insert_at = None;
        self.status_message = Some("Undone".to_string());
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.snapshot());
        self.lines = next.lines;
        self.cursor_line = next.cursor_line.min(self.lines.len().saturating_sub(1));
        self.cursor_col = next.cursor_col.min(self.current_line_len());
        self.trailing_newline = next.trailing_newline;
        self.current_revision = next.revision;
        self.dirty = self.current_revision != self.saved_revision;
        self.confirm_exit = false;
        self.selection_anchor = None;
        self.last_insert_at = None;
        self.status_message = Some("Redone".to_string());
        true
    }

    pub fn selection_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.selection_anchor?;
        let cursor = (self.cursor_line, self.cursor_col);
        if anchor == cursor {
            return None;
        }
        if anchor < cursor {
            Some((anchor, cursor))
        } else {
            Some((cursor, anchor))
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }

    pub fn begin_or_keep_selection(&mut self) {
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some((self.cursor_line, self.cursor_col));
        }
    }

    pub fn select_all(&mut self) {
        self.selection_anchor = Some((0, 0));
        self.cursor_line = self.lines.len().saturating_sub(1);
        self.cursor_col = self.current_line_len();
    }

    fn is_all_selected(&self) -> bool {
        let last_line = self.lines.len().saturating_sub(1);
        let last_col = self.lines.last().map(|l| l.chars().count()).unwrap_or(0);
        self.selection_range() == Some(((0, 0), (last_line, last_col)))
    }

    pub fn selected_text(&self) -> Option<String> {
        let ((sl, sc), (el, ec)) = self.selection_range()?;
        let all_selected = self.trailing_newline && self.is_all_selected();
        if sl == el {
            let line = &self.lines[sl];
            let sb = char_to_byte(line, sc);
            let eb = char_to_byte(line, ec);
            let mut out = line[sb..eb].to_string();
            if all_selected {
                out.push_str(self.line_ending.as_str());
            }
            return Some(out);
        }
        let mut parts = Vec::with_capacity(el - sl + 1);
        let first = &self.lines[sl];
        parts.push(&first[char_to_byte(first, sc)..]);
        for line in &self.lines[sl + 1..el] {
            parts.push(line.as_str());
        }
        let last = &self.lines[el];
        parts.push(&last[..char_to_byte(last, ec)]);
        let mut out = parts.join(self.line_ending.as_str());
        if all_selected {
            out.push_str(self.line_ending.as_str());
        }
        Some(out)
    }

    fn delete_selection_inner(&mut self) {
        let Some(((sl, sc), (el, ec))) = self.selection_range() else {
            self.selection_anchor = None;
            return;
        };
        let clear_trailing_nl = self.is_all_selected();
        if sl == el {
            let line = &mut self.lines[sl];
            let sb = char_to_byte(line, sc);
            let eb = char_to_byte(line, ec);
            line.replace_range(sb..eb, "");
        } else {
            let tail = {
                let last = &self.lines[el];
                last[char_to_byte(last, ec)..].to_string()
            };
            let first = &mut self.lines[sl];
            first.truncate(char_to_byte(first, sc));
            first.push_str(&tail);
            self.lines.drain(sl + 1..=el);
        }
        if clear_trailing_nl {
            self.trailing_newline = false;
        }
        self.cursor_line = sl;
        self.cursor_col = sc;
        self.selection_anchor = None;
    }

    pub fn copy_text(&mut self) -> (String, bool) {
        if let Some(sel) = self.selected_text() {
            self.status_message = Some("Copied selection".to_string());
            return (sel, false);
        }
        let text = format!(
            "{}{}",
            self.lines[self.cursor_line],
            self.line_ending.as_str()
        );
        self.status_message = Some("Copied line".to_string());
        (text, true)
    }

    pub fn cut_text(&mut self) -> (String, bool) {
        self.last_insert_at = None;
        if let Some(sel) = self.selected_text() {
            self.push_undo();
            self.delete_selection_inner();
            self.status_message = Some("Cut selection".to_string());
            return (sel, false);
        }
        if self.lines.len() == 1 && self.lines[0].is_empty() && !self.trailing_newline {
            self.selection_anchor = None;
            return (String::new(), true);
        }
        self.push_undo();
        let text = format!(
            "{}{}",
            self.lines[self.cursor_line],
            self.line_ending.as_str()
        );
        if self.lines.len() > 1 {
            self.lines.remove(self.cursor_line);
            if self.cursor_line >= self.lines.len() {
                self.cursor_line = self.lines.len() - 1;
            }
        } else {
            self.lines[0].clear();
            self.trailing_newline = false;
        }
        self.cursor_col = 0;
        self.selection_anchor = None;
        self.status_message = Some("Cut line".to_string());
        (text, true)
    }

    pub fn paste_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.last_insert_at = None;
        let norm = text.replace("\r\n", "\n").replace('\r', "\n");
        self.push_undo();
        if self.selection_range().is_some() {
            self.delete_selection_inner();
        }
        let mut segs: Vec<&str> = norm.split('\n').collect();
        let on_last_line = self.cursor_line == self.lines.len() - 1;
        let at_line_end = self.cursor_col == self.current_line_len();
        // When pasting text ending with '\n' at EOF of a buffer without a trailing newline,
        // store that final newline in `trailing_newline` instead of creating a phantom blank line.
        let promote_trailing_nl = on_last_line
            && at_line_end
            && !self.trailing_newline
            && segs.len() > 1
            && segs.last() == Some(&"");
        if promote_trailing_nl {
            segs.pop();
            self.trailing_newline = true;
        }
        if segs.len() == 1 {
            let line = &mut self.lines[self.cursor_line];
            let byte_idx = char_to_byte(line, self.cursor_col);
            line.insert_str(byte_idx, segs[0]);
            self.cursor_col += segs[0].chars().count();
        } else {
            let tail = {
                let line = &mut self.lines[self.cursor_line];
                let byte_idx = char_to_byte(line, self.cursor_col);
                let tail = line.split_off(byte_idx);
                line.push_str(segs[0]);
                tail
            };
            let last_idx = segs.len() - 1;
            for (offset, seg) in segs[1..last_idx].iter().enumerate() {
                self.lines
                    .insert(self.cursor_line + 1 + offset, (*seg).to_string());
            }
            let last_seg = segs[last_idx];
            let new_col = last_seg.chars().count();
            self.cursor_line += last_idx;
            self.lines
                .insert(self.cursor_line, format!("{}{}", last_seg, tail));
            self.cursor_col = new_col;
        }
        self.selection_anchor = None;
        self.status_message = Some("Pasted".to_string());
    }

    pub fn insert_char(&mut self, c: char) {
        let now = Instant::now();
        // Treat rapid character bursts (e.g. non-bracketed Windows terminal paste) as one undo step.
        let is_burst = self.selection_range().is_none()
            && self
                .last_insert_at
                .is_some_and(|prev| now.duration_since(prev) <= PASTE_BURST_WINDOW);
        if !is_burst {
            self.push_undo();
        }
        self.last_insert_at = Some(now);
        self.delete_selection_inner();
        let line = &mut self.lines[self.cursor_line];
        let byte_idx = char_to_byte(line, self.cursor_col);
        line.insert(byte_idx, c);
        self.cursor_col += 1;
    }

    pub fn insert_tab(&mut self) {
        self.last_insert_at = None;
        self.push_undo();
        self.delete_selection_inner();
        let line = &mut self.lines[self.cursor_line];
        let byte_idx = char_to_byte(line, self.cursor_col);
        let spaces = " ".repeat(TAB_WIDTH);
        line.insert_str(byte_idx, &spaces);
        self.cursor_col += TAB_WIDTH;
    }

    pub fn insert_newline(&mut self) {
        self.last_insert_at = None;
        self.push_undo();
        self.delete_selection_inner();
        let indent: String = self.lines[self.cursor_line]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let line = &mut self.lines[self.cursor_line];
        let byte_idx = char_to_byte(line, self.cursor_col);
        let tail = line.split_off(byte_idx);
        let new_line = format!("{}{}", indent, tail);
        let new_col = indent.chars().count();
        self.cursor_line += 1;
        self.lines.insert(self.cursor_line, new_line);
        self.cursor_col = new_col;
    }

    pub fn backspace(&mut self) {
        self.last_insert_at = None;
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_inner();
            return;
        }
        self.selection_anchor = None;
        if self.cursor_col > 0 {
            self.push_undo();
            let line = &mut self.lines[self.cursor_line];
            let start = char_to_byte(line, self.cursor_col - 1);
            let end = char_to_byte(line, self.cursor_col);
            line.replace_range(start..end, "");
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            self.push_undo();
            let current = self.lines.remove(self.cursor_line);
            self.cursor_line -= 1;
            let prev = &mut self.lines[self.cursor_line];
            let new_col = prev.chars().count();
            prev.push_str(&current);
            self.cursor_col = new_col;
        }
    }

    pub fn delete(&mut self) {
        self.last_insert_at = None;
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_inner();
            return;
        }
        self.selection_anchor = None;
        let len = self.current_line_len();
        if self.cursor_col < len {
            self.push_undo();
            let line = &mut self.lines[self.cursor_line];
            let start = char_to_byte(line, self.cursor_col);
            let end = char_to_byte(line, self.cursor_col + 1);
            line.replace_range(start..end, "");
        } else if self.cursor_line + 1 < self.lines.len() {
            self.push_undo();
            let next = self.lines.remove(self.cursor_line + 1);
            self.lines[self.cursor_line].push_str(&next);
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = self.current_line_len();
        }
    }

    pub fn move_right(&mut self) {
        let len = self.current_line_len();
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        }
    }

    pub fn move_up(&mut self) {
        if self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = self.cursor_col.min(self.current_line_len());
        }
    }

    pub fn move_down(&mut self) {
        if self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = self.cursor_col.min(self.current_line_len());
        }
    }

    pub fn move_home(&mut self) {
        let first_non_ws = self.lines[self.cursor_line]
            .chars()
            .take_while(|c| c.is_whitespace())
            .count();
        if self.cursor_col == first_non_ws || first_non_ws == self.current_line_len() {
            self.cursor_col = 0;
        } else {
            self.cursor_col = first_non_ws;
        }
    }

    pub fn move_end(&mut self) {
        self.cursor_col = self.current_line_len();
    }

    pub fn move_page_up(&mut self, page_height: usize) {
        let step = page_height.saturating_sub(2).max(1);
        self.cursor_line = self.cursor_line.saturating_sub(step);
        self.cursor_col = self.cursor_col.min(self.current_line_len());
    }

    pub fn move_page_down(&mut self, page_height: usize) {
        let step = page_height.saturating_sub(2).max(1);
        self.cursor_line = (self.cursor_line + step).min(self.lines.len().saturating_sub(1));
        self.cursor_col = self.cursor_col.min(self.current_line_len());
    }

    pub fn move_word_left(&mut self) {
        if self.cursor_col == 0 {
            if self.cursor_line > 0 {
                self.cursor_line -= 1;
                self.cursor_col = self.current_line_len();
            }
            return;
        }
        let chars: Vec<char> = self.lines[self.cursor_line].chars().collect();
        let mut i = self.cursor_col.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let target_word = is_word_char(chars[i - 1]);
            while i > 0
                && !chars[i - 1].is_whitespace()
                && is_word_char(chars[i - 1]) == target_word
            {
                i -= 1;
            }
        }
        self.cursor_col = i;
    }

    pub fn move_word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.cursor_line].chars().collect();
        let len = chars.len();
        if self.cursor_col >= len {
            if self.cursor_line + 1 < self.lines.len() {
                self.cursor_line += 1;
                self.cursor_col = 0;
            }
            return;
        }
        let mut i = self.cursor_col;
        if !chars[i].is_whitespace() {
            let target_word = is_word_char(chars[i]);
            while i < len && !chars[i].is_whitespace() && is_word_char(chars[i]) == target_word {
                i += 1;
            }
        }
        while i < len && chars[i].is_whitespace() {
            i += 1;
        }
        self.cursor_col = i;
    }

    pub fn cursor_display_col(&self) -> usize {
        self.lines
            .get(self.cursor_line)
            .map(|line| {
                let mut col = 0usize;
                for c in line.chars().take(self.cursor_col) {
                    if c == '\t' {
                        col += TAB_WIDTH - (col % TAB_WIDTH);
                    } else {
                        col += c.width().unwrap_or(0);
                    }
                }
                col
            })
            .unwrap_or(0)
    }

    pub fn ensure_cursor_visible(&mut self, visible_rows: usize, visible_cols: usize) {
        if visible_rows > 0 {
            if self.cursor_line < self.scroll_row {
                self.scroll_row = self.cursor_line;
            } else if self.cursor_line >= self.scroll_row + visible_rows {
                self.scroll_row = self.cursor_line.saturating_sub(visible_rows - 1);
            }
        }
        if visible_cols > 0 {
            let dcol = self.cursor_display_col();
            if dcol < self.scroll_col {
                self.scroll_col = dcol;
            } else if dcol >= self.scroll_col + visible_cols {
                self.scroll_col = dcol.saturating_sub(visible_cols - 1);
            }
        }
    }

    pub fn jump_to_line(&mut self, line_idx: usize) {
        self.cursor_line = line_idx.min(self.lines.len().saturating_sub(1));
        self.cursor_col = 0;
        self.selection_anchor = None;
    }

    pub fn jump_to_line_col(&mut self, line_idx: usize, col_idx: usize) {
        self.cursor_line = line_idx.min(self.lines.len().saturating_sub(1));
        self.cursor_col = col_idx.min(self.current_line_len());
        self.selection_anchor = None;
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_lf_and_crlf() {
        let lf = TextBuffer::from_str_with_path(PathBuf::from("a.txt"), "one\ntwo\n");
        assert_eq!(lf.line_ending, LineEnding::Lf);
        assert!(lf.trailing_newline);
        assert_eq!(lf.lines, vec!["one", "two"]);
        assert_eq!(lf.to_file_string(), "one\ntwo\n");

        let crlf = TextBuffer::from_str_with_path(PathBuf::from("b.txt"), "one\r\ntwo");
        assert_eq!(crlf.line_ending, LineEnding::CrLf);
        assert!(!crlf.trailing_newline);
        assert_eq!(crlf.lines, vec!["one", "two"]);
        assert_eq!(crlf.to_file_string(), "one\r\ntwo");
    }

    #[test]
    fn insert_utf8_newline_indent_and_join() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("u.txt"), "    héllo");
        buf.move_end();
        buf.insert_char('!');
        assert_eq!(buf.lines[0], "    héllo!");
        buf.insert_newline();
        assert_eq!(buf.lines, vec!["    héllo!", "    "]);
        assert_eq!(buf.cursor_line, 1);
        assert_eq!(buf.cursor_col, 4);
        buf.cursor_col = 0;
        buf.backspace();
        assert_eq!(buf.lines, vec!["    héllo!    "]);
        assert_eq!(buf.cursor_col, 10);
    }

    #[test]
    fn undo_redo_and_dirty_tracking() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("d.txt"), "");
        assert!(!buf.dirty);
        buf.insert_char('h');
        buf.last_insert_at = None;
        buf.insert_char('i');
        assert!(buf.dirty);
        assert_eq!(buf.lines[0], "hi");

        // Each character edit (spaced past the paste-burst window) is its own undo step.
        assert!(buf.undo());
        assert_eq!(buf.lines[0], "h");
        assert!(buf.dirty);
        assert!(buf.undo());
        assert_eq!(buf.lines[0], "");
        assert!(!buf.dirty);

        assert!(buf.redo());
        assert_eq!(buf.lines[0], "h");
        assert!(buf.dirty);
        assert!(buf.redo());
        assert_eq!(buf.lines[0], "hi");
        assert!(buf.dirty);

        // Rapid character bursts (e.g. non-bracketed terminal paste) undo together in one step.
        buf.insert_char('x');
        buf.insert_char('y');
        buf.insert_char('z');
        assert_eq!(buf.lines[0], "hixyz");
        assert!(buf.undo());
        assert_eq!(buf.lines[0], "hi");
    }

    #[test]
    fn smart_home_and_word_jumps() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("w.txt"), "  foo bar_baz");
        buf.move_end();
        buf.move_word_left();
        assert_eq!(buf.cursor_col, 6);
        buf.move_word_left();
        assert_eq!(buf.cursor_col, 2);
        buf.move_word_right();
        assert_eq!(buf.cursor_col, 6);
        buf.move_home();
        assert_eq!(buf.cursor_col, 2);
        buf.move_home();
        assert_eq!(buf.cursor_col, 0);
    }

    #[test]
    fn delete_merges_lines() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("m.txt"), "abc\ndef");
        buf.move_end();
        buf.delete();
        assert_eq!(buf.lines, vec!["abcdef"]);
        assert_eq!(buf.cursor_col, 3);
    }

    #[test]
    fn tab_display_col_uses_tab_stops() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("t.txt"), "\ta\tb");
        buf.cursor_col = 0;
        assert_eq!(buf.cursor_display_col(), 0);
        buf.cursor_col = 1; // after leading '\t' -> col 4
        assert_eq!(buf.cursor_display_col(), 4);
        buf.cursor_col = 2; // after 'a' -> col 5
        assert_eq!(buf.cursor_display_col(), 5);
        buf.cursor_col = 3; // after second '\t' -> next tab stop col 8
        assert_eq!(buf.cursor_display_col(), 8);
    }

    #[test]
    fn selection_replace_copy_cut_and_paste() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("s.txt"), "hello\nworld\nend");
        // Select "llo\nwo" across two lines.
        buf.cursor_line = 0;
        buf.cursor_col = 2;
        buf.begin_or_keep_selection();
        buf.cursor_line = 1;
        buf.cursor_col = 2;
        assert_eq!(buf.selected_text().as_deref(), Some("llo\nwo"));

        let (copied, is_line) = buf.copy_text();
        assert!(!is_line);
        assert_eq!(copied, "llo\nwo");

        // Typing replaces selection cleanly.
        buf.insert_char('!');
        assert_eq!(buf.lines, vec!["he!rld", "end"]);
        assert_eq!((buf.cursor_line, buf.cursor_col), (0, 3));
        assert!(buf.selection_range().is_none());

        // Undo restores both lines.
        assert!(buf.undo());
        assert_eq!(buf.lines, vec!["hello", "world", "end"]);

        // Copy & cut whole line when no selection.
        buf.cursor_line = 1;
        buf.cursor_col = 2;
        let (line_copy, is_line) = buf.copy_text();
        assert!(is_line);
        assert_eq!(line_copy, "world\n");

        let (line_cut, is_line) = buf.cut_text();
        assert!(is_line);
        assert_eq!(line_cut, "world\n");
        assert_eq!(buf.lines, vec!["hello", "end"]);
        assert_eq!((buf.cursor_line, buf.cursor_col), (1, 0));

        // Paste inserts cut line back at cursor.
        buf.paste_text(&line_cut);
        assert_eq!(buf.lines, vec!["hello", "world", "end"]);

        // Select all + backspace empties buffer cleanly.
        buf.select_all();
        buf.backspace();
        assert_eq!(buf.lines, vec![""]);
        assert_eq!((buf.cursor_line, buf.cursor_col), (0, 0));
    }

    #[test]
    fn select_all_includes_trailing_newline() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("nl.txt"), "hello\nworld\n");
        assert!(buf.trailing_newline);

        buf.select_all();
        let (copied, is_line) = buf.copy_text();
        assert!(!is_line);
        assert_eq!(copied, "hello\nworld\n");

        let (cut, _) = buf.cut_text();
        assert_eq!(cut, "hello\nworld\n");
        assert_eq!(buf.to_file_string(), "");
        assert!(!buf.trailing_newline);

        assert!(buf.undo());
        assert_eq!(buf.to_file_string(), "hello\nworld\n");
        assert!(buf.trailing_newline);

        buf.select_all();
        buf.backspace();
        assert_eq!(buf.to_file_string(), "");
        assert!(!buf.trailing_newline);

        assert!(buf.undo());
        assert_eq!(buf.to_file_string(), "hello\nworld\n");
        assert!(buf.trailing_newline);
    }

    #[test]
    fn cut_empty_buffer_is_noop() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("empty.txt"), "");
        assert!(!buf.dirty);
        let (cut, is_line) = buf.cut_text();
        assert!(is_line);
        assert_eq!(cut, "");
        assert!(!buf.dirty);
        assert!(!buf.undo());

        // A file with only a trailing newline removes that newline on cut.
        let mut nl = TextBuffer::from_str_with_path(PathBuf::from("only_nl.txt"), "\n");
        let (cut_nl, is_line) = nl.cut_text();
        assert!(is_line);
        assert_eq!(cut_nl, "\n");
        assert_eq!(nl.to_file_string(), "");
        assert!(nl.dirty);
        assert!(nl.undo());
        assert_eq!(nl.to_file_string(), "\n");
    }

    #[test]
    fn collapsed_selection_clears_anchor_before_editing() {
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("c.txt"), "xy");
        // Extend selection right then back to anchor (collapses selection_range to None).
        buf.begin_or_keep_selection();
        buf.move_right();
        buf.move_left();
        assert!(buf.selection_range().is_none());
        assert!(buf.selection_anchor.is_some());

        buf.insert_char('a');
        assert!(buf.selection_anchor.is_none());
        assert!(buf.selection_range().is_none());
        buf.insert_char('b');
        assert_eq!(buf.lines, vec!["abxy"]);
    }

    #[test]
    fn paste_trailing_newline_at_eof_sets_flag_without_phantom_line() {
        // Without a trailing newline: promotes final '\n' to trailing_newline (no phantom line).
        let mut buf = TextBuffer::from_str_with_path(PathBuf::from("eof.txt"), "hello");
        buf.move_end();
        buf.paste_text("world\n");
        assert_eq!(buf.lines, vec!["helloworld"]);
        assert!(buf.trailing_newline);
        assert_eq!(buf.to_file_string(), "helloworld\n");

        // Replacing all content via Select All + Paste round-trips cleanly.
        buf.select_all();
        buf.paste_text("a\nb\n");
        assert_eq!(buf.lines, vec!["a", "b"]);
        assert!(buf.trailing_newline);
        assert_eq!(buf.to_file_string(), "a\nb\n");

        // With an existing trailing newline: inserting "world\n" before it keeps both newlines.
        let mut with_nl = TextBuffer::from_str_with_path(PathBuf::from("nl.txt"), "hello\n");
        with_nl.move_end();
        with_nl.paste_text("world\n");
        assert_eq!(with_nl.lines, vec!["helloworld", ""]);
        assert!(with_nl.trailing_newline);
        assert_eq!(with_nl.to_file_string(), "helloworld\n\n");
    }
}
