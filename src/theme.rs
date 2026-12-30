use std::path::Path;

use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// Refined 256-color palette (works consistently across terminals, tmux, and Windows Terminal)
pub const ACCENT: Color = Color::Indexed(74); // Bluish teal
pub const ACCENT_DIM: Color = Color::Indexed(67); // Muted slate blue
pub const DIR: Color = Color::Indexed(111); // Soft periwinkle
pub const SYMLINK: Color = Color::Indexed(80); // Teal
pub const EXEC: Color = Color::Indexed(114); // Soft green
pub const BRANCH: Color = Color::Indexed(221); // Warm amber
pub const STAGED: Color = Color::Indexed(114); // Soft green
pub const UNSTAGED: Color = Color::Indexed(221); // Warm amber
pub const UNTRACKED: Color = Color::Indexed(183); // Soft lavender
pub const ERROR: Color = Color::Indexed(210); // Soft coral red
pub const DIFF_ADD: Color = Color::Indexed(114); // Soft green
pub const DIFF_DEL: Color = Color::Indexed(210); // Soft coral red
pub const DIFF_HUNK: Color = Color::Indexed(74); // Bluish teal
pub const MATCH_BG: Color = Color::Indexed(221); // Warm amber highlight
pub const MATCH_ACTIVE_BG: Color = Color::Indexed(214); // Deeper gold for active match
pub const MATCH_FG: Color = Color::Indexed(234); // Near-black text on highlights

pub const BORDER: Color = Color::Indexed(240); // Subtle graphite
pub const MUTED: Color = Color::Indexed(244); // Muted gray
pub const SUBTLE: Color = Color::Indexed(248); // Light gray
pub const TEXT: Color = Color::Indexed(252); // Soft white
pub const SELECT_BG: Color = Color::Indexed(237); // Dark slate selection bar
pub const SELECT_FG: Color = Color::Indexed(255); // Crisp white on selection bar
pub const STATUS_BG: Color = Color::Indexed(236); // Status / action bar
pub const SCROLL_TRACK_FG: Color = Color::Indexed(238); // Scrollbar track
pub const KEY_FG: Color = Color::Indexed(253); // Crisp keycap label
pub const PREVIEW_TITLE: Color = Color::Indexed(75); // Bright blue focused file heading

// Shared glyph constants (pure Unicode, no Nerd Font required)
pub const SELECT_BAR: &str = "▌";
pub const DIR_GLYPH: &str = "▸ ";
pub const DIR_EXPANDED_GLYPH: &str = "▾ ";
pub const FILE_GLYPH: &str = "  ";
pub const LINK_GLYPH: &str = "↪ ";
pub const EXEC_GLYPH: &str = "▪ ";
pub const TREE_GUIDE: &str = "│ ";
pub const SCROLL_TRACK: &str = "│";
pub const SCROLL_THUMB: &str = "┃";

pub fn border_style() -> Style {
    Style::new().fg(BORDER)
}

pub fn accent_style() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}

pub fn muted_style() -> Style {
    Style::new().fg(MUTED)
}

pub fn subtle_style() -> Style {
    Style::new().fg(SUBTLE)
}

pub fn text_style() -> Style {
    Style::new().fg(TEXT)
}

pub fn select_style() -> Style {
    Style::new()
        .bg(SELECT_BG)
        .fg(SELECT_FG)
        .add_modifier(Modifier::BOLD)
}

pub fn select_bar_style() -> Style {
    Style::new().bg(SELECT_BG).fg(ACCENT)
}

pub fn select_muted_style() -> Style {
    Style::new().bg(SELECT_BG).fg(SUBTLE)
}

pub fn branch_style() -> Style {
    Style::new().fg(MUTED)
}

pub fn mode_style() -> Style {
    Style::new().fg(MUTED)
}

pub fn mode_badge_style(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

pub fn toggle_style(active: bool) -> Style {
    if active {
        Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(MUTED)
    }
}

pub fn key_style() -> Style {
    Style::new().fg(KEY_FG).add_modifier(Modifier::BOLD)
}

pub fn status_bar_style(fg: Color) -> Style {
    Style::new().bg(STATUS_BG).fg(fg)
}

pub fn key_desc_style() -> Style {
    Style::new().fg(MUTED)
}

pub fn error_style() -> Style {
    Style::new().fg(ERROR)
}

pub fn diff_line_style(text: &str) -> Style {
    if text.starts_with("+++") || text.starts_with("---") {
        Style::new().fg(SUBTLE).add_modifier(Modifier::BOLD)
    } else if text.starts_with('+') {
        Style::new().fg(DIFF_ADD)
    } else if text.starts_with('-') {
        Style::new().fg(DIFF_DEL)
    } else if text.starts_with("@@") {
        Style::new().fg(DIFF_HUNK).add_modifier(Modifier::BOLD)
    } else if text.starts_with("diff ")
        || text.starts_with("index ")
        || text.starts_with("new file mode")
        || text.starts_with("deleted file mode")
        || text.starts_with("similarity index")
        || text.starts_with("rename ")
        || text.contains("changes in Git")
    {
        Style::new().fg(MUTED)
    } else {
        text_style()
    }
}

pub fn shorten_path(path: &Path) -> String {
    let raw = path.to_string_lossy().to_string();
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok();
    let display = if let Some(home_dir) = home.filter(|h| !h.is_empty()) {
        shorten_with_home(&raw, &home_dir, cfg!(windows))
    } else {
        raw
    };
    display.replace('\\', "/")
}

fn shorten_with_home(raw: &str, home_dir: &str, case_insensitive: bool) -> String {
    let home_trimmed = home_dir.trim_end_matches(['/', '\\']);
    if home_trimmed.is_empty() {
        return raw.to_string();
    }
    let rest_opt = if case_insensitive {
        strip_prefix_unicode_case_insensitive(raw, home_trimmed)
    } else {
        raw.strip_prefix(home_trimmed)
    };
    if let Some(rest) = rest_opt {
        if rest.is_empty() {
            return "~".to_string();
        }
        if rest.starts_with('/') || rest.starts_with('\\') {
            return format!("~{}", rest);
        }
    }
    raw.to_string()
}

fn strip_prefix_unicode_case_insensitive<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let mut s_indices = s.char_indices();
    let mut p_chars = prefix.chars();
    let mut end_byte = 0;

    loop {
        match (p_chars.next(), s_indices.next()) {
            (None, _) => return Some(&s[end_byte..]),
            (Some(_), None) => return None,
            (Some(pc), Some((idx, sc))) => {
                if !sc.to_lowercase().eq(pc.to_lowercase()) {
                    return None;
                }
                end_byte = idx + sc.len_utf8();
            }
        }
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    if bytes < 1024 {
        format!("{} B", bytes)
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} GB", bytes as f64 / GB)
    }
}

pub fn truncate_right(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let target = max_width - 1;
    let mut out = String::new();
    let mut width = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if width + cw > target {
            break;
        }
        out.push(ch);
        width += cw;
    }
    out.push('…');
    out
}

pub fn truncate_left(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let target = max_width - 1;
    let mut chars: Vec<char> = Vec::new();
    let mut width = 0;
    for ch in s.chars().rev() {
        let cw = ch.width().unwrap_or(0);
        if width + cw > target {
            break;
        }
        chars.push(ch);
        width += cw;
    }
    chars.reverse();
    let mut out = String::with_capacity(s.len());
    out.push('…');
    for ch in chars {
        out.push(ch);
    }
    out
}

/// Display width of a line expanding `'\t'` to 4-column tab stops.
pub fn display_width_with_tabs(line: &str) -> usize {
    use crate::buffer::TAB_WIDTH;

    let mut col = 0usize;
    for ch in line.chars() {
        if ch == '\t' {
            col += TAB_WIDTH - (col % TAB_WIDTH);
        } else {
            col += ch.width().unwrap_or(0);
        }
    }
    col
}

/// Split a single line into display-width-safe chunks (tab-stop aware) with their starting char offset.
pub fn wrap_line_by_width(line: &str, max_width: usize) -> Vec<(&str, usize)> {
    use crate::buffer::TAB_WIDTH;

    if max_width == 0 || line.is_empty() {
        return vec![(line, 0)];
    }
    if display_width_with_tabs(line) <= max_width {
        return vec![(line, 0)];
    }

    let mut chunks = Vec::new();
    let mut start_byte = 0;
    let mut start_char = 0;
    let mut cur_width = 0;
    let mut cur_chars = 0;

    for (idx, ch) in line.char_indices() {
        let cw = if ch == '\t' {
            TAB_WIDTH - (cur_width % TAB_WIDTH)
        } else {
            ch.width().unwrap_or(0)
        };
        if cur_width + cw > max_width && cur_width > 0 {
            chunks.push((&line[start_byte..idx], start_char));
            start_byte = idx;
            start_char += cur_chars;
            cur_width = 0;
            cur_chars = 0;
        }
        cur_width += cw;
        cur_chars += 1;
    }

    if start_byte < line.len() {
        chunks.push((&line[start_byte..], start_char));
    }

    if chunks.is_empty() {
        vec![(line, 0)]
    } else {
        chunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorten_path_requires_separator_boundary() {
        assert_eq!(shorten_with_home("/home/alice", "/home/alice", false), "~");
        assert_eq!(
            shorten_with_home("/home/alice/proj", "/home/alice", false),
            "~/proj"
        );
        assert_eq!(
            shorten_with_home("/home/alice2/proj", "/home/alice", false),
            "/home/alice2/proj"
        );
        assert_eq!(
            shorten_with_home(r"C:\users\alice\proj", r"C:\Users\Alice", true),
            r"~\proj"
        );
        assert_eq!(
            shorten_with_home(r"C:\Users\Alice2\proj", r"C:\Users\Alice", true),
            r"C:\Users\Alice2\proj"
        );
        assert_eq!(
            shorten_with_home(r"C:\users\josé\proj", r"C:\Users\José", true),
            r"~\proj"
        );
    }

    #[test]
    fn tab_width_and_wrap_match() {
        assert_eq!(display_width_with_tabs("\ta\tb"), 9);
        let chunks = wrap_line_by_width("\tabcd\te", 6);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], ("\tab", 0));
        assert_eq!(chunks[1], ("cd\te", 3));
    }
}
