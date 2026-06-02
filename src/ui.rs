use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{List, ListItem},
};

use crate::state::{AppState, Mode, SearchMode};
use unicode_width::UnicodeWidthStr;

pub fn render(frame: &mut Frame, state: &mut AppState) {
    match state.mode {
        Mode::Browse => render_browse(frame, state),
        Mode::View => render_view(frame, state),
    }
}

fn render_browse(frame: &mut Frame, state: &mut AppState) {
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .split(frame.area());

    if state.search_mode == SearchMode::Off {
        state.ensure_visible(chunks[1].height as usize);
        render_path(frame, chunks[0], state);
        render_list(frame, chunks[1], state);
        render_browse_help(frame, chunks[2], state);
    } else {
        state.ensure_search_visible(chunks[1].height as usize);
        render_search_header(frame, chunks[0], state);
        render_search_list(frame, chunks[1], state);
        render_search_help(frame, chunks[2], state);

        if state.search_tool_error.is_none() {
            let prefix_len = match state.search_mode {
                SearchMode::FileName => "File: ".len(),
                SearchMode::RepoContent => "Search: ".len(),
                _ => 0,
            };
            let cursor_x = chunks[0].x + prefix_len as u16 + state.search_query.width() as u16;
            frame.set_cursor_position(Position {
                x: cursor_x,
                y: chunks[0].y,
            });
        }
    }
}

fn render_path(frame: &mut Frame, area: Rect, state: &AppState) {
    let path_str = state.current_path.to_string_lossy().to_string();
    let path = Line::from(Span::styled(path_str, Style::new().fg(Color::Cyan).bold()));
    frame.render_widget(path, area);
}

fn render_list(frame: &mut Frame, area: Rect, state: &AppState) {
    let visible_height = area.height as usize;

    if let Some(err) = &state.error_message {
        let err_line = Line::from(Span::styled(
            format!(" Error: {}", err),
            Style::new().fg(Color::Red),
        ));
        frame.render_widget(err_line, area);
        return;
    }

    if state.entries.is_empty() {
        let empty_line = Line::from(Span::styled(
            " (empty directory)",
            Style::new().fg(Color::DarkGray),
        ));
        frame.render_widget(empty_line, area);
        return;
    }

    let iter = state
        .entries
        .iter()
        .enumerate()
        .skip(state.scroll_offset)
        .take(visible_height);

    let items: Vec<ListItem> = iter
        .map(|(i, entry)| {
            let suffix = if entry.is_symlink {
                "@"
            } else if entry.is_dir {
                "/"
            } else if entry.is_executable {
                "*"
            } else {
                ""
            };

            let display_name = format!("{}{}", entry.name, suffix);

            let style = if i == state.selected_index {
                Style::new()
                    .fg(Color::Black)
                    .bg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                let color = if entry.is_dir {
                    Color::Blue
                } else if entry.is_symlink {
                    Color::Cyan
                } else if entry.is_executable {
                    Color::Green
                } else {
                    Color::Reset
                };
                Style::new().fg(color)
            };

            let prefix = if i == state.selected_index { ">" } else { " " };

            ListItem::new(Line::from(Span::styled(
                format!(" {} {}", prefix, display_name),
                style,
            )))
        })
        .collect();

    let list = List::new(items);
    frame.render_widget(list, area);
}

fn render_browse_help(frame: &mut Frame, area: Rect, state: &AppState) {
    let can_edit = state.selected_entry().is_some_and(|e| !e.is_dir);
    let at_root = state.current_path == state.root_path;

    let help = match (can_edit, at_root) {
        (true, true) => {
            " \u{2191}\u{2193} Move  Enter Open  e Edit  f Find File  / Find Text  q Quit"
        }
        (true, false) => {
            " \u{2191}\u{2193} Move  Enter Open  b Parent  e Edit  f Find File  / Find Text  q Quit"
        }
        (false, true) => " \u{2191}\u{2193} Move  Enter Open  f Find File  / Find Text  q Quit",
        (false, false) => {
            " \u{2191}\u{2193} Move  Enter Open  b Parent  f Find File  / Find Text  q Quit"
        }
    };

    let help = Line::from(Span::styled(help, Style::new().fg(Color::DarkGray)));
    frame.render_widget(help, area);
}

fn render_search_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let (label, count_str) = match state.search_mode {
        SearchMode::FileName => {
            let n = state.search_results.len();
            (
                "File",
                if n > 0 {
                    format!(" ({} results)", n)
                } else {
                    String::new()
                },
            )
        }
        SearchMode::RepoContent => {
            let n = state.search_results.len();
            if n > 0 {
                ("Search", format!(" ({} results)", n))
            } else {
                ("Search", String::new())
            }
        }
        _ => ("", String::new()),
    };
    let text = format!("{}: {}{}", label, state.search_query, count_str);
    let query_style = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let active = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let inactive = Style::new().fg(Color::DarkGray);
    let line = Line::from(vec![
        Span::styled(text, query_style),
        Span::styled(" [", inactive),
        Span::styled(
            "Aa",
            if state.case_sensitive {
                active
            } else {
                inactive
            },
        ),
        Span::styled("] [", inactive),
        Span::styled("Ww", if state.whole_word { active } else { inactive }),
        Span::styled("]", inactive),
    ]);
    frame.render_widget(line, area);
}

fn render_search_list(frame: &mut Frame, area: Rect, state: &AppState) {
    if let Some(err) = &state.search_tool_error {
        let msg = Line::from(Span::styled(
            format!(" {}", err),
            Style::new().fg(Color::Red),
        ));
        frame.render_widget(msg, area);
        return;
    }
    if state.search_results.is_empty() {
        let msg = if state.search_query.is_empty() {
            Line::from(Span::styled(
                " Type to search",
                Style::new().fg(Color::DarkGray),
            ))
        } else {
            Line::from(Span::styled(
                " No matches",
                Style::new().fg(Color::DarkGray),
            ))
        };
        frame.render_widget(msg, area);
        return;
    }

    let visible_height = area.height as usize;
    let items: Vec<ListItem> = state
        .search_results
        .iter()
        .enumerate()
        .skip(state.search_scroll)
        .take(visible_height)
        .map(|(i, result)| {
            let style = if i == state.search_selected {
                Style::new()
                    .fg(Color::Black)
                    .bg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::Reset)
            };
            let prefix = if i == state.search_selected { ">" } else { " " };
            let display = match state.search_mode {
                SearchMode::RepoContent => {
                    let path_str = result
                        .path
                        .strip_prefix(&state.current_path)
                        .unwrap_or(&result.path)
                        .to_string_lossy();
                    format!(
                        " {} {}:{}:{}",
                        prefix, path_str, result.line, result.content
                    )
                }
                _ => format!(" {} {}", prefix, result.content),
            };
            ListItem::new(Line::from(Span::styled(display, style)))
        })
        .collect();

    let list = List::new(items);
    frame.render_widget(list, area);
}

fn render_search_help(frame: &mut Frame, area: Rect, state: &AppState) {
    let help = if state.search_results.is_empty() {
        " Type to search  Alt+c Aa  Alt+w Ww  Esc Cancel"
    } else {
        " \u{2191}\u{2193} Navigate  Enter Open  Alt+c Aa  Alt+w Ww  Esc Cancel"
    };
    let help = Line::from(Span::styled(help, Style::new().fg(Color::DarkGray)));
    frame.render_widget(help, area);
}

fn render_view(frame: &mut Frame, state: &AppState) {
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .split(frame.area());

    render_view_header(frame, chunks[0], state);
    render_view_content(frame, chunks[1], state);
    render_view_help(frame, chunks[2], state);
}

fn render_view_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let path_str = state.view_path.to_string_lossy().to_string();

    if state.search_mode == SearchMode::InFile {
        let total = state.search_match_lines.len();
        let current = if total > 0 {
            state.search_current_match + 1
        } else {
            0
        };
        let count_str = if total > 0 {
            format!(" ({}/{})", current, total)
        } else {
            String::new()
        };
        let text = format!("  Find: {}{}", state.search_query, count_str);
        let active = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
        let inactive = Style::new().fg(Color::DarkGray);
        let line = Line::from(vec![
            Span::styled(&path_str, Style::new().fg(Color::Cyan).bold()),
            Span::styled(
                text,
                Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" [", inactive),
            Span::styled(
                "Aa",
                if state.case_sensitive {
                    active
                } else {
                    inactive
                },
            ),
            Span::styled("] [", inactive),
            Span::styled("Ww", if state.whole_word { active } else { inactive }),
            Span::styled("]", inactive),
        ]);
        frame.render_widget(line, area);

        let cursor_x = area.x
            + path_str.width() as u16
            + "  Find: ".len() as u16
            + state.search_query.width() as u16;
        frame.set_cursor_position(Position {
            x: cursor_x,
            y: area.y,
        });
    } else {
        let header = Line::from(Span::styled(path_str, Style::new().fg(Color::Cyan).bold()));
        frame.render_widget(header, area);
    }
}

fn highlight_text<'a>(
    text: &'a str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<Span<'a>> {
    if query.is_empty() {
        return vec![Span::raw(text)];
    }
    let query_chars: Vec<char> = if case_sensitive {
        query.chars().collect()
    } else {
        query.to_lowercase().chars().collect()
    };
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut spans = Vec::new();
    let mut pos = 0;
    let mut i = 0;
    while i < chars.len() {
        if i + query_chars.len() <= chars.len()
            && chars[i..i + query_chars.len()]
                .iter()
                .zip(&query_chars)
                .all(|(&(_, c), &q)| {
                    if case_sensitive {
                        c == q
                    } else {
                        c.to_lowercase().next() == Some(q)
                    }
                })
        {
            if whole_word {
                let is_word = |&c: &char| c.is_alphanumeric() || c == '_';
                let before_ok = i == 0 || !is_word(&chars[i - 1].1);
                let after_ok = i + query_chars.len() >= chars.len()
                    || !is_word(&chars[i + query_chars.len()].1);
                if !before_ok || !after_ok {
                    i += 1;
                    continue;
                }
            }
            let abs_start = chars[i].0;
            let last = chars[i + query_chars.len() - 1];
            let abs_end = last.0 + last.1.len_utf8();
            if abs_start > pos {
                spans.push(Span::raw(&text[pos..abs_start]));
            }
            spans.push(Span::styled(
                &text[abs_start..abs_end],
                Style::new().bg(Color::Yellow).fg(Color::Black),
            ));
            pos = abs_end;
            i += query_chars.len();
            continue;
        }
        i += 1;
    }
    if pos < text.len() {
        spans.push(Span::raw(&text[pos..]));
    }
    spans
}

fn render_view_content(frame: &mut Frame, area: Rect, state: &AppState) {
    if state.view_is_binary {
        let msg = Line::from(Span::styled(" (binary file)", Style::new().fg(Color::Red)));
        frame.render_widget(msg, area);
        return;
    }

    let line_width = state.view_line_count.to_string().len().max(1);
    let content_width = (area.width as usize).saturating_sub(line_width + 2);

    struct VisualLine<'a> {
        line_number: usize,
        text: &'a str,
        show_number: bool,
    }

    let mut visual_lines: Vec<VisualLine> = Vec::new();

    for (i, line) in state.view_content.lines().enumerate() {
        let num = i + 1;
        let display = if line.is_empty() { " " } else { line };

        if content_width == 0 || display.len() <= content_width {
            visual_lines.push(VisualLine {
                line_number: num,
                text: display,
                show_number: true,
            });
        } else {
            let mut remaining = display;
            let mut first = true;
            while !remaining.is_empty() {
                let split = remaining
                    .char_indices()
                    .nth(content_width)
                    .map(|(idx, _)| idx)
                    .unwrap_or(remaining.len());
                let chunk = &remaining[..split];
                visual_lines.push(VisualLine {
                    line_number: num,
                    text: chunk,
                    show_number: first,
                });
                first = false;
                remaining = &remaining[split..];
            }
        }
    }

    let visible_height = area.height as usize;
    let total_visual = visual_lines.len();

    let clamped_scroll = if total_visual > 0 {
        total_visual.saturating_sub(1).min(state.view_scroll)
    } else {
        0
    };

    let should_highlight =
        state.search_mode == SearchMode::InFile && !state.search_query.is_empty();

    let items: Vec<ListItem> = visual_lines
        .into_iter()
        .skip(clamped_scroll)
        .take(visible_height)
        .map(|vl| {
            let prefix = if vl.show_number {
                format!("{:>w$}│ ", vl.line_number, w = line_width)
            } else {
                format!("{:>w$}│ ", "", w = line_width)
            };
            let mut spans = vec![Span::styled(prefix, Style::new().fg(Color::DarkGray))];
            if should_highlight {
                spans.extend(highlight_text(
                    vl.text,
                    &state.search_query,
                    state.case_sensitive,
                    state.whole_word,
                ));
            } else {
                spans.push(Span::raw(vl.text));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let list = List::new(items);
    frame.render_widget(list, area);

    if state.view_truncated {
        let trunc = Line::from(Span::styled(
            " (file truncated, showing first 100KB)",
            Style::new().fg(Color::Yellow),
        ));
        frame.render_widget(
            trunc,
            Rect {
                x: area.x,
                y: area.y + area.height.saturating_sub(1),
                width: area.width,
                height: 1,
            },
        );
    }
}

fn render_view_help(frame: &mut Frame, area: Rect, state: &AppState) {
    let help = if state.search_mode == SearchMode::InFile {
        " \u{2191}\u{2193} Matches  Alt+c Aa  Alt+w Ww  Esc Cancel"
    } else {
        " \u{2191}\u{2193} Scroll  q Exit  e Edit  / Search"
    };
    let help = Line::from(Span::styled(help, Style::new().fg(Color::DarkGray)));
    frame.render_widget(help, area);
}
