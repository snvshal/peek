mod browse;
mod edit;
mod git;
mod preview;
mod view;

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, Mode};
use crate::theme;

pub fn render(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    if area.width < 20 || area.height < 5 {
        let msg = Paragraph::new("Terminal too small").style(theme::muted_style());
        frame.render_widget(msg, area);
        return;
    }

    match state.mode {
        Mode::Browse => browse::render_browse(frame, state),
        Mode::View => view::render_view(frame, state),
        Mode::Edit => edit::render_edit(frame, state),
        Mode::GitStatus => git::render_git_status(frame, state),
    }
}

pub(super) fn chrome_inner(area: Rect) -> Rect {
    if area.height >= 5 {
        Rect {
            x: area.x,
            y: area.y + 2,
            width: area.width,
            height: area.height.saturating_sub(4),
        }
    } else {
        Rect {
            x: area.x,
            y: area.y.saturating_add(1),
            width: area.width,
            height: area.height.saturating_sub(2),
        }
    }
}

/// Draw an open header, hairlines, and footer. Returns the content rect between the rules.
pub(super) fn render_chrome<'a>(
    frame: &mut Frame,
    area: Rect,
    left_title: Line<'a>,
    right_title: Line<'a>,
    shortcuts: &[(&'a str, &'a str)],
    hairline: Color,
) -> Rect {
    if area.width == 0 || area.height == 0 {
        return area;
    }

    render_header_row(
        frame,
        Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: 1,
        },
        left_title,
        right_title,
    );

    let show_rules = area.height >= 5;
    if show_rules {
        render_hairline(
            frame,
            Rect {
                x: area.x,
                y: area.y + 1,
                width: area.width,
                height: 1,
            },
            hairline,
        );
        render_hairline(
            frame,
            Rect {
                x: area.x,
                y: area.y + area.height - 2,
                width: area.width,
                height: 1,
            },
            hairline,
        );
    }

    let help_line = build_help_line(shortcuts, area.width.saturating_sub(1) as usize);
    frame.render_widget(
        Paragraph::new(help_line),
        Rect {
            x: area.x,
            y: area.y + area.height - 1,
            width: area.width,
            height: 1,
        },
    );

    chrome_inner(area)
}

fn line_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|span| span.content.width()).sum()
}

fn render_header_row(frame: &mut Frame, area: Rect, left_title: Line<'_>, right_title: Line<'_>) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let right_w = line_width(&right_title).min(area.width as usize);
    let left_w = area.width.saturating_sub(right_w as u16);
    if left_w > 0 {
        let left_area = Rect {
            x: area.x,
            y: area.y,
            width: left_w,
            height: 1,
        };
        frame.render_widget(Paragraph::new(left_title), left_area);
    }
    if right_w == 0 {
        return;
    }

    let right_area = Rect {
        x: area.x + left_w,
        y: area.y,
        width: right_w as u16,
        height: 1,
    };
    frame.render_widget(Paragraph::new(right_title), right_area);
}

fn render_hairline(frame: &mut Frame, area: Rect, color: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let line = "─".repeat(area.width as usize);
    frame.render_widget(Paragraph::new(line).style(Style::new().fg(color)), area);
}

pub(super) fn build_help_line(shortcuts: &[(&str, &str)], max_width: usize) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut used_width = 1usize;

    for (i, &(key, label)) in shortcuts.iter().enumerate() {
        let label = label.to_ascii_lowercase();
        let sep_w = if i > 0 { 3 } else { 0 };
        let item_w = sep_w + key.width() + 1 + label.width();
        if used_width + item_w + 1 > max_width {
            break;
        }
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(key.to_string(), theme::key_style()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(label, theme::key_desc_style()));
        used_width += item_w;
    }

    spans.push(Span::raw(" "));
    Line::from(spans)
}

pub(super) fn render_scrollbar(frame: &mut Frame, area: Rect, total: usize, offset: usize) {
    let height = area.height as usize;
    if total <= height || height == 0 || area.width == 0 {
        return;
    }

    let thumb_len = ((height * height) / total).max(1).min(height);
    let max_offset = total.saturating_sub(height);
    let clamped_offset = offset.min(max_offset);
    let max_thumb_pos = height.saturating_sub(thumb_len);
    let thumb_pos = (clamped_offset * max_thumb_pos)
        .checked_div(max_offset)
        .unwrap_or(0);

    let buf = frame.buffer_mut();
    let x = area.x + area.width - 1;
    for row in 0..height {
        let y = area.y + row as u16;
        let is_thumb = row >= thumb_pos && row < thumb_pos + thumb_len;
        let symbol = if is_thumb {
            theme::SCROLL_THUMB
        } else {
            theme::SCROLL_TRACK
        };
        let style = if is_thumb {
            Style::new().fg(theme::ACCENT_DIM)
        } else {
            Style::new().fg(theme::SCROLL_TRACK_FG)
        };
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_symbol(symbol).set_style(style);
        }
    }
}

pub(super) fn render_divider(frame: &mut Frame, area: Rect) {
    let line = "─".repeat(area.width as usize);
    frame.render_widget(Paragraph::new(line).style(theme::border_style()), area);
}

pub(super) fn render_status_bar(frame: &mut Frame, area: Rect, text: impl Into<String>, fg: Color) {
    let text = text.into();
    let pad = (area.width as usize).saturating_sub(text.width());
    let line = Line::from(vec![
        Span::styled(text, theme::status_bar_style(fg)),
        Span::styled(" ".repeat(pad), Style::new().bg(theme::STATUS_BG)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

pub(super) fn input_window(text: &str, cursor_char: usize, max_width: usize) -> (String, usize) {
    use crate::buffer::TAB_WIDTH;
    use unicode_width::UnicodeWidthChar;

    if max_width == 0 {
        return (String::new(), 0);
    }

    let total_w = theme::display_width_with_tabs(text);
    let mut cursor_col = 0usize;
    for c in text.chars().take(cursor_char) {
        if c == '\t' {
            cursor_col += TAB_WIDTH - (cursor_col % TAB_WIDTH);
        } else {
            cursor_col += c.width().unwrap_or(0);
        }
    }

    if total_w <= max_width {
        let expanded = slice_by_display_width(text, 0, max_width);
        return (expanded, cursor_col);
    }

    let start_col = if cursor_col >= max_width {
        cursor_col.saturating_sub(max_width.saturating_sub(1))
    } else {
        0
    };
    let visible = slice_by_display_width(text, start_col, max_width);
    let cursor_offset = cursor_col.saturating_sub(start_col).min(max_width);
    (visible, cursor_offset)
}

pub(super) fn render_goto_line_bar(
    frame: &mut Frame,
    area: Rect,
    query: &str,
    cursor: usize,
    max_lines: usize,
    allow_col: bool,
) {
    let prompt = if allow_col {
        " Go to: "
    } else {
        " Go to line: "
    };
    let hint = if allow_col && area.width >= 42 {
        format!("[line][:col]  1–{} ", max_lines.max(1))
    } else {
        format!("1–{} ", max_lines.max(1))
    };
    let prompt_w = prompt.width();
    let hint_w = hint.width();
    let query_budget = (area.width as usize).saturating_sub(prompt_w + hint_w + 1);
    let (visible_query, cursor_offset) = input_window(query, cursor, query_budget);
    let query_w = visible_query.width();
    let gap = (area.width as usize).saturating_sub(prompt_w + query_w + hint_w);

    let line = Line::from(vec![
        Span::styled(prompt, theme::accent_style()),
        Span::styled(
            visible_query,
            Style::new()
                .fg(theme::SELECT_FG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(gap)),
        Span::styled(hint, theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(line), area);

    if area.width > 0 {
        let cursor_x = area
            .x
            .saturating_add(prompt_w as u16)
            .saturating_add(cursor_offset as u16)
            .min(area.x + area.width.saturating_sub(1));
        frame.set_cursor_position(Position {
            x: cursor_x,
            y: area.y,
        });
    }
}

/// Parse a unified diff hunk header (`@@ -old[,count] +new[,count] @@`).
pub(super) fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ ")?;
    let mut parts = rest.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<usize>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<usize>().ok()?;
    Some((old_start, new_start))
}

pub(super) fn meta_span(label: &str, style: Style) -> Span<'static> {
    Span::styled(label.to_string(), style)
}

pub(super) fn split_dir_and_name(path_str: &str) -> (&str, &str) {
    let normalized_idx = path_str.rfind(['/', '\\']);
    match normalized_idx {
        Some(idx) => (&path_str[..=idx], &path_str[idx + 1..]),
        None => ("", path_str),
    }
}

pub(super) fn highlight_text_owned(
    text: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    current_match_pos: Option<usize>,
    base_style: Style,
) -> Vec<Span<'static>> {
    highlight_text(
        text,
        query,
        case_sensitive,
        whole_word,
        current_match_pos,
        base_style,
    )
    .into_iter()
    .map(|span| Span::styled(span.content.into_owned(), span.style))
    .collect()
}

pub(super) fn highlight_text<'a>(
    text: &'a str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    current_match_pos: Option<usize>,
    base_style: Style,
) -> Vec<Span<'a>> {
    if query.is_empty() {
        return vec![Span::styled(text, base_style)];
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
                spans.push(Span::styled(&text[pos..abs_start], base_style));
            }
            let is_current = current_match_pos.is_some_and(|p| p == i);
            let hl_style = if is_current {
                Style::new()
                    .bg(theme::MATCH_ACTIVE_BG)
                    .fg(theme::MATCH_FG)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new().bg(theme::MATCH_BG).fg(theme::MATCH_FG)
            };
            spans.push(Span::styled(&text[abs_start..abs_end], hl_style));
            pos = abs_end;
            i += query_chars.len();
            continue;
        }
        i += 1;
    }

    if pos < text.len() {
        spans.push(Span::styled(&text[pos..], base_style));
    }
    spans
}

pub(super) fn slice_spans_by_display_width(
    spans: Vec<Span<'_>>,
    start_col: usize,
    max_cols: usize,
) -> Vec<Span<'static>> {
    use crate::buffer::TAB_WIDTH;
    use unicode_width::UnicodeWidthChar;

    let mut out = Vec::new();
    let mut cur_col = 0usize;
    let mut out_cols = 0usize;
    let end_col = start_col.saturating_add(max_cols);

    for span in spans {
        if out_cols >= max_cols {
            break;
        }
        let mut piece = String::new();
        for ch in span.content.chars() {
            if ch == '\t' {
                let tw = TAB_WIDTH - (cur_col % TAB_WIDTH);
                for _ in 0..tw {
                    if cur_col >= end_col || out_cols >= max_cols {
                        break;
                    }
                    if cur_col >= start_col {
                        piece.push(' ');
                        out_cols += 1;
                    }
                    cur_col += 1;
                }
                if cur_col >= end_col || out_cols >= max_cols {
                    cur_col = end_col;
                    break;
                }
                continue;
            }
            let cw = ch.width().unwrap_or(0);
            if cur_col + cw <= start_col {
                cur_col += cw;
                continue;
            }
            if cur_col >= end_col || out_cols + cw > max_cols {
                cur_col = end_col;
                break;
            }
            if cur_col < start_col {
                let pad = (cur_col + cw).saturating_sub(start_col);
                piece.push_str(&" ".repeat(pad));
                out_cols += pad;
            } else {
                piece.push(ch);
                out_cols += cw;
            }
            cur_col += cw;
        }
        if !piece.is_empty() {
            out.push(Span::styled(piece, span.style));
        }
    }

    out
}

pub(super) fn slice_by_display_width(s: &str, start_col: usize, max_cols: usize) -> String {
    use crate::buffer::TAB_WIDTH;
    use unicode_width::UnicodeWidthChar;

    let mut out = String::new();
    let mut cur_col = 0usize;
    let mut out_cols = 0usize;
    let end_col = start_col.saturating_add(max_cols);

    for ch in s.chars() {
        if ch == '\t' {
            let tw = TAB_WIDTH - (cur_col % TAB_WIDTH);
            for _ in 0..tw {
                if cur_col >= end_col || out_cols >= max_cols {
                    break;
                }
                if cur_col >= start_col {
                    out.push(' ');
                    out_cols += 1;
                }
                cur_col += 1;
            }
            if cur_col >= end_col || out_cols >= max_cols {
                break;
            }
            continue;
        }
        let cw = ch.width().unwrap_or(0);
        if cur_col + cw <= start_col {
            cur_col += cw;
            continue;
        }
        if cur_col >= end_col || out_cols + cw > max_cols {
            break;
        }
        if cur_col < start_col {
            // Wide char partially clipped at left edge: substitute space
            let pad = (cur_col + cw).saturating_sub(start_col);
            out.push_str(&" ".repeat(pad));
            out_cols += pad;
        } else {
            out.push(ch);
            out_cols += cw;
        }
        cur_col += cw;
    }

    out
}
