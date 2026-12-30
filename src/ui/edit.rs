use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, SearchMode};
use crate::theme;

use super::browse::render_search_input_bar;
use super::{
    highlight_text, meta_span, render_chrome, render_divider, render_goto_line_bar,
    render_scrollbar, render_status_bar, slice_by_display_width, slice_spans_by_display_width,
};

// ---------------------------------------------------------------------------
// Built-in Quick Edit Mode
// ---------------------------------------------------------------------------

pub(super) fn render_edit(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let Some(buf) = state.edit_buffer.as_mut() else {
        return;
    };

    let show_goto_bar = state.goto_line_active;
    let show_search_bar = !show_goto_bar && state.search_mode == SearchMode::InFile;
    let show_top_bar = show_goto_bar || show_search_bar;

    let shortcuts: Vec<(&str, &str)> = if show_goto_bar {
        vec![("Enter", "Jump"), ("Esc", "Cancel")]
    } else if show_search_bar {
        vec![
            ("↑↓/Enter", "Matches"),
            ("Alt+c", "Case"),
            ("Alt+w", "Word"),
            ("Esc", "Cancel"),
        ]
    } else if buf.confirm_exit {
        vec![("y", "Save & Exit"), ("n", "Discard"), ("c/Esc", "Cancel")]
    } else {
        vec![
            ("Ctrl+S", "Save"),
            ("Ctrl+C/X/V", "Copy/Cut/Paste"),
            ("Ctrl+F", "Find"),
            ("Ctrl+Z", "Undo"),
            ("Esc/Ctrl+Q", "Exit"),
        ]
    };

    let eol_label = buf.line_ending.label();
    let pos_label = format!("Ln {}:{}", buf.cursor_line + 1, buf.cursor_col + 1);
    let base_right_w = 1 + "edit".width() + 3 + eol_label.width() + 3 + pos_label.width() + 1;
    let mut right_spans: Vec<Span> = vec![Span::raw(" ")];
    let mut right_width = base_right_w;

    if let Some(branch) = state.git_branch.as_ref() {
        let label = theme::truncate_right(branch, 14);
        let branch_w = label.width() + 3;
        if area.width as usize > base_right_w + branch_w + 20 {
            right_width += branch_w;
            right_spans.push(Span::styled(label, theme::branch_style()));
            right_spans.push(Span::styled(" · ", theme::muted_style()));
        }
    }

    right_spans.push(meta_span("edit", theme::mode_style()));
    right_spans.push(Span::styled(" · ", theme::muted_style()));
    right_spans.push(Span::styled(eol_label, theme::muted_style()));
    right_spans.push(Span::styled(" · ", theme::muted_style()));
    right_spans.push(Span::styled(pos_label.clone(), theme::subtle_style()));
    right_spans.push(Span::raw(" "));

    let raw_path = theme::shorten_path(&buf.path);
    let dirty_extra = if buf.dirty { 2 } else { 0 };
    let path_budget = (area.width as usize).saturating_sub(right_width + 2 + dirty_extra);
    let display_path = theme::truncate_left(&raw_path, path_budget);
    let mut left_spans = vec![
        Span::raw(" "),
        Span::styled(display_path, theme::accent_style()),
    ];
    if buf.dirty {
        left_spans.push(Span::styled(
            " ●",
            Style::new().fg(theme::BRANCH).add_modifier(Modifier::BOLD),
        ));
    }
    left_spans.push(Span::raw(" "));

    let hairline = if buf.confirm_exit {
        theme::BRANCH
    } else if show_top_bar {
        theme::ACCENT_DIM
    } else {
        theme::BORDER
    };
    let inner = render_chrome(
        frame,
        area,
        Line::from(left_spans),
        Line::from(right_spans),
        &shortcuts,
        hairline,
    );

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let show_status_bar = buf.confirm_exit || buf.status_message.is_some();
    let has_top_bar = show_top_bar && inner.height >= 3;
    let min_height_for_status = if has_top_bar { 4 } else { 2 };
    let has_status_bar = show_status_bar && inner.height >= min_height_for_status;
    let mut constraints = Vec::new();
    if has_top_bar {
        constraints.push(Constraint::Length(1));
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Fill(1));
    if has_status_bar {
        constraints.push(Constraint::Length(1));
    }
    let chunks = Layout::vertical(constraints).split(inner);
    let mut cidx = 0;

    if has_top_bar {
        if show_goto_bar {
            render_goto_line_bar(
                frame,
                chunks[cidx],
                &state.goto_line_query,
                state.goto_line_cursor,
                buf.line_count(),
                true,
            );
        } else {
            let total = state.search_matches.len();
            let count_str = if state.search_query.is_empty() {
                String::new()
            } else if total > 0 {
                format!("{}/{}", state.search_current_match + 1, total)
            } else {
                "0 matches".to_string()
            };
            render_search_input_bar(
                frame,
                chunks[cidx],
                " Find: ",
                &state.search_query,
                state.search_cursor,
                &count_str,
                state.case_sensitive,
                state.whole_word,
                true,
            );
        }
        cidx += 1;
        render_divider(frame, chunks[cidx]);
        cidx += 1;
    }

    let editor_area = chunks[cidx];
    cidx += 1;
    let visible_rows = editor_area.height as usize;
    state.edit_viewport_height = visible_rows;

    let line_count = buf.line_count();
    let line_width = line_count.to_string().len().max(2);
    let gutter_width = line_width + 4; // " " + num + " │ "
    let has_scrollbar = line_count > visible_rows;
    let visible_cols = (editor_area.width as usize)
        .saturating_sub(gutter_width + if has_scrollbar { 1 } else { 0 });

    buf.ensure_cursor_visible(visible_rows, visible_cols);

    let list_area = Rect {
        x: editor_area.x,
        y: editor_area.y,
        width: editor_area
            .width
            .saturating_sub(if has_scrollbar { 1 } else { 0 }),
        height: editor_area.height,
    };

    let should_highlight =
        state.search_mode == SearchMode::InFile && !state.search_query.is_empty();
    let current_match = if should_highlight {
        state
            .search_matches
            .get(state.search_current_match)
            .copied()
    } else {
        None
    };

    let selection_range = buf.selection_range();
    let selection_style = Style::new().bg(theme::MATCH_BG).fg(theme::MATCH_FG);

    let items: Vec<ListItem> = buf
        .lines
        .iter()
        .enumerate()
        .skip(buf.scroll_row)
        .take(visible_rows)
        .map(|(line_idx, line_text)| {
            let is_active = line_idx == buf.cursor_line;
            let num_str = format!(" {:>w$} ", line_idx + 1, w = line_width);
            let num_style = if is_active {
                Style::new()
                    .bg(theme::SELECT_BG)
                    .fg(theme::BRANCH)
                    .add_modifier(Modifier::BOLD)
            } else {
                theme::muted_style()
            };
            let sep_style = if is_active {
                Style::new().bg(theme::SELECT_BG).fg(theme::BRANCH)
            } else {
                theme::border_style()
            };
            let text_style = if is_active {
                Style::new().bg(theme::SELECT_BG).fg(theme::SELECT_FG)
            } else {
                theme::text_style()
            };

            let mut spans = vec![
                Span::styled(num_str, num_style),
                Span::styled("│ ", sep_style),
            ];
            let shown_w = if let Some(((sl, sc), (el, ec))) = selection_range
                && line_idx >= sl
                && line_idx <= el
            {
                let line_len = line_text.chars().count();
                let start_c = if line_idx == sl { sc } else { 0 };
                let end_c = if line_idx == el {
                    ec.min(line_len)
                } else {
                    line_len
                };
                let to_byte = |ci: usize| {
                    line_text
                        .char_indices()
                        .nth(ci)
                        .map(|(i, _)| i)
                        .unwrap_or(line_text.len())
                };
                let sb = to_byte(start_c);
                let eb = to_byte(end_c);
                let mut raw_spans = Vec::new();
                if sb > 0 {
                    raw_spans.push(Span::styled(line_text[..sb].to_string(), text_style));
                }
                if eb > sb {
                    raw_spans.push(Span::styled(line_text[sb..eb].to_string(), selection_style));
                }
                if line_idx < el {
                    raw_spans.push(Span::styled(" ".to_string(), selection_style));
                } else if eb < line_text.len() {
                    raw_spans.push(Span::styled(line_text[eb..].to_string(), text_style));
                }
                let sliced = slice_spans_by_display_width(raw_spans, buf.scroll_col, visible_cols);
                let w: usize = sliced.iter().map(|s| s.content.width()).sum();
                spans.extend(sliced);
                w
            } else if should_highlight {
                let current_match_pos =
                    current_match.and_then(|(ml, mc)| if line_idx == ml { Some(mc) } else { None });
                let hl_spans = highlight_text(
                    line_text,
                    &state.search_query,
                    state.case_sensitive,
                    state.whole_word,
                    current_match_pos,
                    text_style,
                );
                let sliced = slice_spans_by_display_width(hl_spans, buf.scroll_col, visible_cols);
                let w: usize = sliced.iter().map(|s| s.content.width()).sum();
                spans.extend(sliced);
                w
            } else {
                let visible_text = slice_by_display_width(line_text, buf.scroll_col, visible_cols);
                let w = visible_text.width();
                spans.push(Span::styled(visible_text, text_style));
                w
            };
            let pad = visible_cols.saturating_sub(shown_w);
            if is_active && pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), text_style));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    frame.render_widget(List::new(items), list_area);
    if has_scrollbar {
        render_scrollbar(frame, editor_area, line_count, buf.scroll_row);
    }

    if has_status_bar && cidx < chunks.len() {
        let bar_area = chunks[cidx];
        let (msg, fg) = if buf.confirm_exit {
            (
                " Unsaved changes — save before exiting?".to_string(),
                theme::BRANCH,
            )
        } else if let Some(s) = &buf.status_message {
            let color = if s.starts_with("Save failed") {
                theme::ERROR
            } else {
                theme::STAGED
            };
            (format!(" {}", s), color)
        } else {
            (String::new(), theme::MUTED)
        };
        render_status_bar(frame, bar_area, msg, fg);
    }

    if !show_top_bar && !buf.confirm_exit && visible_rows > 0 && visible_cols > 0 {
        let cursor_rel_row = buf.cursor_line.saturating_sub(buf.scroll_row);
        let cursor_rel_col = buf.cursor_display_col().saturating_sub(buf.scroll_col);
        let cursor_x = editor_area
            .x
            .saturating_add(gutter_width as u16)
            .saturating_add(cursor_rel_col as u16)
            .min(list_area.x + list_area.width.saturating_sub(1));
        let cursor_y = editor_area
            .y
            .saturating_add(cursor_rel_row as u16)
            .min(editor_area.y + editor_area.height.saturating_sub(1));
        frame.set_cursor_position(Position {
            x: cursor_x,
            y: cursor_y,
        });
    }
}
