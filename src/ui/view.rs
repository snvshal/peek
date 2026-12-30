use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, SearchMode, ViewDiffState};
use crate::theme;

use super::browse::render_search_input_bar;
use super::{
    chrome_inner, highlight_text, highlight_text_owned, parse_hunk_header, render_chrome,
    render_divider, render_goto_line_bar, render_scrollbar, render_status_bar,
    slice_by_display_width, slice_spans_by_display_width,
};

// ---------------------------------------------------------------------------
// Viewer & Diff Mode
// ---------------------------------------------------------------------------

pub(super) fn render_view(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let raw_inner = chrome_inner(area);

    let show_goto_bar = state.goto_line_active;
    let show_search_bar = !show_goto_bar && state.search_mode == SearchMode::InFile;
    let show_top_bar = show_goto_bar || show_search_bar;
    let show_trunc_bar = state.view_truncated;
    let show_error_bar = state.error_message.is_some();
    let show_notice_bar = state.view_update_notice.is_some() || state.status_notice.is_some();

    let inner = raw_inner;

    if inner.height > 0 && inner.width > 0 {
        let mut constraints = Vec::new();
        let has_top_bar = show_top_bar && inner.height >= 3;
        if has_top_bar {
            constraints.push(Constraint::Length(1));
            constraints.push(Constraint::Length(1));
        }
        constraints.push(Constraint::Fill(1));
        let min_height_for_bottom = if has_top_bar { 4 } else { 2 };
        let has_bottom_bar = (show_trunc_bar || show_error_bar || show_notice_bar)
            && inner.height >= min_height_for_bottom;
        if has_bottom_bar {
            constraints.push(Constraint::Length(1));
        }

        let chunks = Layout::vertical(constraints).split(inner);
        let mut idx = 0;

        if has_top_bar {
            if show_goto_bar {
                let total = if state.view_diff_state != ViewDiffState::Normal {
                    diff_max_file_line(&state.view_content)
                } else {
                    state.view_line_count
                };
                render_goto_line_bar(
                    frame,
                    chunks[idx],
                    &state.goto_line_query,
                    state.goto_line_cursor,
                    total,
                    false,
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
                    chunks[idx],
                    " Find: ",
                    &state.search_query,
                    state.search_cursor,
                    &count_str,
                    state.case_sensitive,
                    state.whole_word,
                    true,
                );
            }
            idx += 1;
            render_divider(frame, chunks[idx]);
            idx += 1;
        }

        let content_area = chunks[idx];
        idx += 1;

        render_view_content(frame, content_area, state);

        if has_bottom_bar && idx < chunks.len() {
            let bar_area = chunks[idx];
            let (text, fg) = if let Some(err) = &state.error_message {
                (format!(" ! {}", err), theme::ERROR)
            } else if let Some((notice, _)) = &state.status_notice {
                (format!(" ✓ {}", notice), theme::ACCENT)
            } else if let Some((notice, _)) = &state.view_update_notice {
                (format!(" ↻ {}", notice), theme::ACCENT)
            } else if state.view_diff_state != ViewDiffState::Normal {
                (
                    " ⚠ Diff truncated — showing first 100 KB".to_string(),
                    theme::BRANCH,
                )
            } else {
                (
                    " ⚠ File truncated — showing first 100 KB".to_string(),
                    theme::BRANCH,
                )
            };
            render_status_bar(frame, bar_area, text, fg);
        }
    }

    let shortcuts = view_shortcuts(state);
    let line_count = if state.view_diff_state != ViewDiffState::Normal {
        state.view_content.lines().count()
    } else {
        state.view_line_count
    };

    let mut right_spans: Vec<Span> = vec![Span::raw(" ")];
    let mut right_width = 1usize;

    let is_log_view = state.view_file_status.as_deref() == Some("Log");
    if !is_log_view && state.view_diff_state != ViewDiffState::Normal {
        if let Some(status) = &state.view_file_status {
            let color = match status.as_str() {
                s if s.starts_with("Staged") => theme::STAGED,
                s if s.starts_with("Unstaged") => theme::UNSTAGED,
                s if s.starts_with("Untracked") => theme::UNTRACKED,
                _ => theme::MUTED,
            };
            push_header_status(
                &mut right_spans,
                &mut right_width,
                &status.to_ascii_lowercase(),
                color,
            );
        }
    } else if !is_log_view {
        if state.view_has_staged {
            push_header_status(&mut right_spans, &mut right_width, "staged", theme::STAGED);
        }
        if state.view_has_unstaged {
            push_header_status(
                &mut right_spans,
                &mut right_width,
                "unstaged",
                theme::UNSTAGED,
            );
        }
        if state.view_is_untracked {
            push_header_status(
                &mut right_spans,
                &mut right_width,
                "untracked",
                theme::UNTRACKED,
            );
        }
    }

    if let Some(branch) = state.git_branch.as_ref() {
        let label = theme::truncate_right(branch, 16);
        right_width += label.width() + 3;
        right_spans.push(Span::styled(label, theme::branch_style()));
        right_spans.push(Span::styled(" · ", theme::muted_style()));
    }

    if is_log_view {
        right_width += "log".width() + 3;
        right_spans.push(Span::styled("log", theme::mode_style()));
        right_spans.push(Span::styled(" · ", theme::muted_style()));
    } else if state.view_diff_state != ViewDiffState::Normal {
        right_width += "diff".width() + 3;
        right_spans.push(Span::styled("diff", theme::mode_style()));
        right_spans.push(Span::styled(" · ", theme::muted_style()));
    } else {
        right_width += "view".width() + 3;
        right_spans.push(Span::styled("view", theme::mode_style()));
        right_spans.push(Span::styled(" · ", theme::muted_style()));
    }

    if !state.view_wrap {
        right_width += "nowrap".width() + 3;
        right_spans.push(Span::styled("nowrap", theme::muted_style()));
        right_spans.push(Span::styled(" · ", theme::muted_style()));
    }

    let pos_label = if state.view_is_binary {
        "BINARY".to_string()
    } else if line_count == 0 {
        "Empty".to_string()
    } else if is_log_view {
        let noun = if line_count == 1 { "commit" } else { "commits" };
        format!("{} {}", line_count, noun)
    } else {
        format!("{} lines", line_count)
    };
    right_width += pos_label.width() + 1;
    right_spans.push(Span::styled(pos_label, theme::subtle_style()));
    right_spans.push(Span::raw(" "));

    let raw_path = theme::shorten_path(&state.view_path);
    let path_budget = (area.width as usize).saturating_sub(right_width + 2);
    let display_path = theme::truncate_left(&raw_path, path_budget);
    let left_title = Line::from(vec![
        Span::raw(" "),
        Span::styled(display_path, theme::accent_style()),
        Span::raw(" "),
    ]);

    let hairline = if show_top_bar {
        theme::ACCENT_DIM
    } else {
        theme::BORDER
    };

    render_chrome(
        frame,
        area,
        left_title,
        Line::from(right_spans),
        &shortcuts,
        hairline,
    );
}

fn render_view_content(frame: &mut Frame, area: Rect, state: &mut AppState) {
    if state.view_is_binary {
        state.view_max_scroll = 0;
        let msg = Line::from(vec![
            Span::raw("  "),
            Span::styled("(binary file — cannot preview)", theme::error_style()),
        ]);
        frame.render_widget(Paragraph::new(msg), area);
        return;
    }

    let visible_height = area.height as usize;
    if visible_height == 0 || area.width == 0 {
        state.view_max_scroll = 0;
        return;
    }

    if state.view_diff_state != ViewDiffState::Normal {
        struct DiffVisualLine<'a> {
            text: &'a str,
            style: Style,
            gutter_char: &'static str,
            gutter_color: Color,
            old_num: Option<usize>,
            new_num: Option<usize>,
            show_nums: bool,
        }

        struct DiffRawRow<'a> {
            old_num: Option<usize>,
            new_num: Option<usize>,
            display: &'a str,
            style: Style,
            gutter_char: &'static str,
            gutter_color: Color,
        }

        let mut raw_rows: Vec<DiffRawRow> = Vec::new();
        let mut old_cur: Option<usize> = None;
        let mut new_cur: Option<usize> = None;
        let mut max_num: usize = 0;

        for line in state.view_content.lines() {
            let display = if line.is_empty() { " " } else { line };
            let base_style = theme::diff_line_style(display);

            let (old_n, new_n, g_char, g_color) = if let Some((o, n)) = parse_hunk_header(display) {
                old_cur = Some(o);
                new_cur = Some(n);
                max_num = max_num.max(o).max(n);
                (None, None, "│", theme::DIFF_HUNK)
            } else if display.starts_with("+++")
                || display.starts_with("---")
                || display.starts_with("diff ")
                || display.starts_with("index ")
                || display.starts_with("new file mode")
                || display.starts_with("deleted file mode")
                || display.starts_with("similarity index")
                || display.starts_with("rename ")
                || display.contains("changes in Git")
            {
                (None, None, " ", theme::BORDER)
            } else if display.starts_with('+') {
                let n = new_cur;
                if let Some(v) = new_cur.as_mut() {
                    max_num = max_num.max(*v);
                    *v += 1;
                }
                (None, n, "▌", theme::DIFF_ADD)
            } else if display.starts_with('-') {
                let o = old_cur;
                if let Some(v) = old_cur.as_mut() {
                    max_num = max_num.max(*v);
                    *v += 1;
                }
                (o, None, "▌", theme::DIFF_DEL)
            } else if display.starts_with('\\') {
                (None, None, " ", theme::BORDER)
            } else {
                let o = old_cur;
                let n = new_cur;
                if let Some(v) = old_cur.as_mut() {
                    max_num = max_num.max(*v);
                    *v += 1;
                }
                if let Some(v) = new_cur.as_mut() {
                    max_num = max_num.max(*v);
                    *v += 1;
                }
                (o, n, " ", theme::BORDER)
            };

            raw_rows.push(DiffRawRow {
                old_num: old_n,
                new_num: new_n,
                display,
                style: base_style,
                gutter_char: g_char,
                gutter_color: g_color,
            });
        }

        let num_w = max_num.to_string().len().clamp(2, 5);
        let has_numbers = max_num > 0;
        // Gutter: [bar(1)][sp(1)][old(num_w)][sp(1)][new(num_w)][sp(1)]["│ "(2)]
        let gutter_w = if has_numbers {
            2 + num_w + 1 + num_w + 3
        } else {
            2
        };
        let content_width = (area.width as usize).saturating_sub(gutter_w + 1);

        let pending_target = state.view_pending_line.take();
        let target_line = pending_target.map(|idx| idx + 1);
        let mut resolved_scroll: Option<usize> = None;
        let mut old_line_fallback: Option<usize> = None;
        let mut nearest_scroll: Option<(usize, usize)> = None;
        let mut visual_lines: Vec<DiffVisualLine> = Vec::new();
        let mut max_line_w = 0usize;

        for row in raw_rows {
            let row_start = visual_lines.len();
            if let Some(line) = target_line
                && resolved_scroll.is_none()
                && row.new_num == Some(line)
            {
                resolved_scroll = Some(row_start);
            } else if let Some(line) = target_line
                && old_line_fallback.is_none()
                && row.old_num == Some(line)
            {
                old_line_fallback = Some(row_start);
            }
            if let Some(line) = target_line
                && let Some(shown) = row.new_num.or(row.old_num)
            {
                let dist = shown.abs_diff(line);
                if nearest_scroll.is_none_or(|(best, _)| dist < best) {
                    nearest_scroll = Some((dist, row_start));
                }
            }
            if state.view_wrap {
                for (i, (chunk, _)) in theme::wrap_line_by_width(row.display, content_width)
                    .into_iter()
                    .enumerate()
                {
                    visual_lines.push(DiffVisualLine {
                        text: chunk,
                        style: row.style,
                        gutter_char: if i == 0 { row.gutter_char } else { " " },
                        gutter_color: row.gutter_color,
                        old_num: row.old_num,
                        new_num: row.new_num,
                        show_nums: i == 0,
                    });
                }
            } else {
                max_line_w = max_line_w.max(theme::display_width_with_tabs(row.display));
                visual_lines.push(DiffVisualLine {
                    text: row.display,
                    style: row.style,
                    gutter_char: row.gutter_char,
                    gutter_color: row.gutter_color,
                    old_num: row.old_num,
                    new_num: row.new_num,
                    show_nums: true,
                });
            }
        }

        if state.view_wrap {
            state.view_hscroll = 0;
            state.view_max_hscroll = 0;
        } else {
            let max_h = max_line_w.saturating_sub(content_width);
            state.view_max_hscroll = max_h;
            state.view_hscroll = state.view_hscroll.min(max_h);
        }
        let hscroll = state.view_hscroll;
        let wrap_on = state.view_wrap;

        let total_visual = visual_lines.len();
        let max_scroll = total_visual.saturating_sub(visible_height);
        state.view_max_scroll = max_scroll;
        if let Some(target_row) = resolved_scroll
            .or(old_line_fallback)
            .or(nearest_scroll.map(|(_, row)| row))
        {
            state.view_scroll = target_row;
        } else if pending_target.is_some() {
            state.view_scroll = 0;
        }
        let clamped_scroll = state.view_scroll.min(max_scroll);
        state.view_scroll = clamped_scroll;

        let has_scrollbar = total_visual > visible_height;
        let list_area = Rect {
            x: area.x,
            y: area.y,
            width: area.width.saturating_sub(if has_scrollbar { 1 } else { 0 }),
            height: area.height,
        };

        let items: Vec<ListItem> = visual_lines
            .into_iter()
            .skip(clamped_scroll)
            .take(visible_height)
            .map(|vl| {
                let mut spans = vec![
                    Span::styled(vl.gutter_char, Style::new().fg(vl.gutter_color)),
                    Span::raw(" "),
                ];
                if has_numbers {
                    let old_s = if vl.show_nums {
                        vl.old_num
                            .map(|n| format!("{:>w$}", n, w = num_w))
                            .unwrap_or_else(|| " ".repeat(num_w))
                    } else {
                        " ".repeat(num_w)
                    };
                    let new_s = if vl.show_nums {
                        vl.new_num
                            .map(|n| format!("{:>w$}", n, w = num_w))
                            .unwrap_or_else(|| " ".repeat(num_w))
                    } else {
                        " ".repeat(num_w)
                    };
                    let old_color = if vl.old_num.is_some() && vl.new_num.is_none() {
                        theme::DIFF_DEL
                    } else {
                        theme::MUTED
                    };
                    let new_color = if vl.new_num.is_some() && vl.old_num.is_none() {
                        theme::DIFF_ADD
                    } else {
                        theme::MUTED
                    };
                    spans.push(Span::styled(old_s, Style::new().fg(old_color)));
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(new_s, Style::new().fg(new_color)));
                    spans.push(Span::styled(" │ ", theme::border_style()));
                }
                if wrap_on {
                    let expanded = slice_by_display_width(vl.text, 0, content_width);
                    spans.push(Span::styled(expanded, vl.style));
                } else {
                    let sliced = slice_by_display_width(vl.text, hscroll, content_width);
                    spans.push(Span::styled(sliced, vl.style));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();

        frame.render_widget(List::new(items), list_area);
        if has_scrollbar {
            render_scrollbar(frame, area, total_visual, clamped_scroll);
        }
        return;
    }

    // Git log view: no fake line-number gutter, theme-colored columns (hash, date, author, message)
    if state.view_file_status.as_deref() == Some("Log") {
        let content_width = (area.width as usize).saturating_sub(3); // "  " left pad + optional scrollbar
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

        let pending_target = state.view_pending_line.take();
        let mut resolved_scroll: Option<usize> = None;
        let mut visual_rows: Vec<(usize, Vec<Span<'static>>)> = Vec::new();
        let mut max_line_w = 0usize;

        // Compute dynamic aligned author column width (clamped 8..=20) so messages line up cleanly.
        let author_col_w = crate::git::log_author_col_width(&state.view_content);

        for (logical_idx, line) in state.view_content.lines().enumerate() {
            if let Some(target) = pending_target
                && resolved_scroll.is_none()
                && logical_idx >= target
            {
                resolved_scroll = Some(visual_rows.len());
            }

            let mut parts = line.splitn(5, '\t');
            let base_spans: Vec<Span<'static>> = match (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) {
                (Some(hash), Some(date), Some(author), Some(refs), Some(subject)) => {
                    let author_trunc = theme::truncate_right(author, author_col_w);
                    let author_pad = author_col_w.saturating_sub(author_trunc.width());
                    let author_col = format!("{}{}", author_trunc, " ".repeat(author_pad));
                    if should_highlight {
                        let joined = crate::git::log_line_for_search(line, author_col_w);
                        let is_match_line = current_match.is_some_and(|(ml, _)| ml == logical_idx);
                        let base_style = if is_match_line {
                            Style::new().fg(theme::SELECT_FG)
                        } else {
                            theme::text_style()
                        };
                        highlight_text_owned(
                            &joined,
                            &state.search_query,
                            state.case_sensitive,
                            state.whole_word,
                            None,
                            base_style,
                        )
                    } else {
                        let mut spans = vec![
                            Span::styled(
                                hash.to_string(),
                                Style::new().fg(theme::BRANCH).add_modifier(Modifier::BOLD),
                            ),
                            Span::raw("  "),
                            Span::styled(date.to_string(), theme::muted_style()),
                            Span::raw("  "),
                            Span::styled(author_col, Style::new().fg(theme::SYMLINK)),
                            Span::raw("  "),
                        ];
                        if !refs.is_empty() {
                            spans.push(Span::styled("(", theme::muted_style()));
                            for (ri, r) in refs.split(", ").enumerate() {
                                if ri > 0 {
                                    spans.push(Span::styled(", ", theme::muted_style()));
                                }
                                let (label, fg) = format_log_ref(r);
                                spans.push(Span::styled(
                                    label,
                                    Style::new().fg(fg).add_modifier(Modifier::BOLD),
                                ));
                            }
                            spans.push(Span::styled(") ", theme::muted_style()));
                        }
                        spans.push(Span::styled(subject.to_string(), theme::text_style()));
                        spans
                    }
                }
                _ => vec![Span::styled(line.to_string(), theme::muted_style())],
            };

            let row_width: usize = base_spans.iter().map(|s| s.content.width()).sum();
            if state.view_wrap {
                if content_width == 0 || row_width <= content_width {
                    visual_rows.push((logical_idx, base_spans));
                } else {
                    let mut start = 0usize;
                    while start < row_width {
                        let sliced =
                            slice_spans_by_display_width(base_spans.clone(), start, content_width);
                        visual_rows.push((logical_idx, sliced));
                        start += content_width;
                    }
                }
            } else {
                max_line_w = max_line_w.max(row_width);
                visual_rows.push((logical_idx, base_spans));
            }
        }

        if state.view_wrap {
            state.view_hscroll = 0;
            state.view_max_hscroll = 0;
        } else {
            let max_h = max_line_w.saturating_sub(content_width);
            state.view_max_hscroll = max_h;
            state.view_hscroll = state.view_hscroll.min(max_h);
        }
        let hscroll = state.view_hscroll;
        let wrap_on = state.view_wrap;

        let total_visual = visual_rows.len();
        let max_scroll = total_visual.saturating_sub(visible_height);
        state.view_max_scroll = max_scroll;
        if let Some(target_row) = resolved_scroll {
            state.view_scroll = target_row;
        } else if pending_target.is_some() {
            state.view_scroll = max_scroll;
        }
        let clamped_scroll = state.view_scroll.min(max_scroll);
        state.view_scroll = clamped_scroll;
        state.view_top_logical_line = visual_rows
            .get(clamped_scroll)
            .map(|(li, _)| *li)
            .unwrap_or(0);

        let has_scrollbar = total_visual > visible_height;
        let list_area = Rect {
            x: area.x,
            y: area.y,
            width: area.width.saturating_sub(if has_scrollbar { 1 } else { 0 }),
            height: area.height,
        };

        let items: Vec<ListItem> = visual_rows
            .into_iter()
            .skip(clamped_scroll)
            .take(visible_height)
            .map(|(_, row_spans)| {
                let mut spans = vec![Span::raw("  ")];
                if wrap_on {
                    spans.extend(row_spans);
                } else {
                    spans.extend(slice_spans_by_display_width(
                        row_spans,
                        hscroll,
                        content_width,
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();

        frame.render_widget(List::new(items), list_area);
        if has_scrollbar {
            render_scrollbar(frame, area, total_visual, clamped_scroll);
        }
        return;
    }

    // Normal file viewer with line numbers & match highlighting
    let line_width = state.view_line_count.to_string().len().max(2);
    // Gutter layout: " " + num(line_width) + " │ "  => line_width + 4
    let gutter_width = line_width + 4;
    let content_width = (area.width as usize).saturating_sub(gutter_width + 1);

    struct VisualLine<'a> {
        line_number: usize,
        text: &'a str,
        show_number: bool,
        char_offset: usize,
    }

    let pending_target = state.view_pending_line.take();
    let mut resolved_scroll: Option<usize> = None;
    let mut visual_lines: Vec<VisualLine> = Vec::new();
    let mut max_line_w = 0usize;
    for (i, line) in state.view_content.lines().enumerate() {
        if let Some(target) = pending_target
            && resolved_scroll.is_none()
            && i >= target
        {
            resolved_scroll = Some(visual_lines.len());
        }
        let num = i + 1;
        let display = if line.is_empty() { " " } else { line };
        if state.view_wrap {
            for (chunk_idx, (chunk, char_offset)) in
                theme::wrap_line_by_width(display, content_width)
                    .into_iter()
                    .enumerate()
            {
                visual_lines.push(VisualLine {
                    line_number: num,
                    text: chunk,
                    show_number: chunk_idx == 0,
                    char_offset,
                });
            }
        } else {
            max_line_w = max_line_w.max(theme::display_width_with_tabs(display));
            visual_lines.push(VisualLine {
                line_number: num,
                text: display,
                show_number: true,
                char_offset: 0,
            });
        }
    }

    if state.view_wrap {
        state.view_hscroll = 0;
        state.view_max_hscroll = 0;
    } else {
        let max_h = max_line_w.saturating_sub(content_width);
        state.view_max_hscroll = max_h;
        state.view_hscroll = state.view_hscroll.min(max_h);
    }
    let hscroll = state.view_hscroll;
    let wrap_on = state.view_wrap;

    let total_visual = visual_lines.len();
    let max_scroll = total_visual.saturating_sub(visible_height);
    state.view_max_scroll = max_scroll;
    if let Some(target_row) = resolved_scroll {
        state.view_scroll = target_row;
    } else if pending_target.is_some() {
        state.view_scroll = max_scroll;
    }
    let clamped_scroll = state.view_scroll.min(max_scroll);
    state.view_scroll = clamped_scroll;
    state.view_top_logical_line = visual_lines
        .get(clamped_scroll)
        .map(|vl| vl.line_number.saturating_sub(1))
        .unwrap_or(0);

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

    let has_scrollbar = total_visual > visible_height;
    let list_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width.saturating_sub(if has_scrollbar { 1 } else { 0 }),
        height: area.height,
    };

    let items: Vec<ListItem> = visual_lines
        .into_iter()
        .skip(clamped_scroll)
        .take(visible_height)
        .map(|vl| {
            let is_match_line =
                current_match.is_some_and(|(ml, _)| vl.line_number.saturating_sub(1) == ml);

            let num_str = if vl.show_number {
                format!(" {:>w$} ", vl.line_number, w = line_width)
            } else {
                format!(" {:>w$} ", "", w = line_width)
            };
            let num_style = if is_match_line {
                Style::new().fg(theme::BRANCH).add_modifier(Modifier::BOLD)
            } else {
                theme::muted_style()
            };
            let sep_style = if is_match_line {
                Style::new().fg(theme::BRANCH)
            } else {
                theme::border_style()
            };

            let mut spans = vec![
                Span::styled(num_str, num_style),
                Span::styled("│ ", sep_style),
            ];

            if should_highlight {
                let current_match_pos = current_match.and_then(|(match_line, match_char)| {
                    if vl.line_number.saturating_sub(1) == match_line
                        && match_char >= vl.char_offset
                    {
                        Some(match_char - vl.char_offset)
                    } else {
                        None
                    }
                });
                let hl_spans = highlight_text(
                    vl.text,
                    &state.search_query,
                    state.case_sensitive,
                    state.whole_word,
                    current_match_pos,
                    theme::text_style(),
                );
                if wrap_on {
                    spans.extend(slice_spans_by_display_width(hl_spans, 0, content_width));
                } else {
                    spans.extend(slice_spans_by_display_width(
                        hl_spans,
                        hscroll,
                        content_width,
                    ));
                }
            } else if wrap_on {
                let expanded = slice_by_display_width(vl.text, 0, content_width);
                spans.push(Span::styled(expanded, theme::text_style()));
            } else {
                let sliced = slice_by_display_width(vl.text, hscroll, content_width);
                spans.push(Span::styled(sliced, theme::text_style()));
            }

            ListItem::new(Line::from(spans))
        })
        .collect();

    frame.render_widget(List::new(items), list_area);
    if has_scrollbar {
        render_scrollbar(frame, area, total_visual, clamped_scroll);
    }
}

/// Format a `--decorate=full` ref into its short display label and theme color.
fn format_log_ref(raw: &str) -> (String, Color) {
    let (label, kind) = crate::git::parse_log_ref(raw);
    let color = match kind {
        crate::git::LogRefKind::Head => theme::ACCENT,
        crate::git::LogRefKind::Tag => theme::BRANCH,
        crate::git::LogRefKind::Remote => theme::ERROR,
        crate::git::LogRefKind::Local => theme::STAGED,
        crate::git::LogRefKind::Other => theme::MUTED,
    };
    (label, color)
}

fn diff_max_file_line(content: &str) -> usize {
    let mut old_cur: Option<usize> = None;
    let mut new_cur: Option<usize> = None;
    let mut max_num = 0usize;

    for line in content.lines() {
        let display = if line.is_empty() { " " } else { line };
        if let Some((old, new)) = parse_hunk_header(display) {
            old_cur = Some(old);
            new_cur = Some(new);
            max_num = max_num.max(old).max(new);
        } else if display.starts_with('+') && !display.starts_with("+++") {
            if let Some(v) = new_cur.as_mut() {
                max_num = max_num.max(*v);
                *v += 1;
            }
        } else if display.starts_with('-') && !display.starts_with("---") {
            if let Some(v) = old_cur.as_mut() {
                max_num = max_num.max(*v);
                *v += 1;
            }
        } else if !display.starts_with("+++")
            && !display.starts_with("---")
            && !display.starts_with("diff ")
            && !display.starts_with("index ")
            && !display.starts_with('\\')
        {
            if let Some(v) = old_cur.as_mut() {
                max_num = max_num.max(*v);
                *v += 1;
            }
            if let Some(v) = new_cur.as_mut() {
                max_num = max_num.max(*v);
                *v += 1;
            }
        }
    }

    max_num
}

fn push_header_status(
    spans: &mut Vec<Span<'static>>,
    width: &mut usize,
    label: &str,
    color: Color,
) {
    *width += label.width() + 3;
    spans.push(Span::styled(
        label.to_string(),
        theme::mode_badge_style(color),
    ));
    spans.push(Span::styled(" · ", theme::muted_style()));
}

fn view_shortcuts(state: &AppState) -> Vec<(&'static str, &'static str)> {
    if state.goto_line_active {
        return vec![("Enter", "Jump"), ("Esc", "Cancel")];
    }
    if state.search_mode == SearchMode::InFile {
        return vec![
            ("↑↓", "Matches"),
            ("Alt+c", "Case"),
            ("Alt+w", "Word"),
            ("Esc", "Cancel"),
        ];
    }

    let mut shortcuts = vec![("↑↓", "Scroll")];
    if !state.view_wrap {
        shortcuts.push(("←→", "Pan"));
    }
    shortcuts.push(("w", if state.view_wrap { "Unwrap" } else { "Wrap" }));
    let is_combined = state
        .view_file_status
        .as_deref()
        .is_some_and(|s| s.ends_with("(All)"));
    if !is_combined {
        shortcuts.push(("Ctrl+G", "Line"));
    }
    let is_readonly = state
        .view_file_status
        .as_deref()
        .is_some_and(|s| s.ends_with("(All)") || s == "Log");

    if !is_readonly {
        shortcuts.push(("e", "Edit"));
        shortcuts.push(("E", "Ext"));
    }

    if state.is_git_repo && !is_readonly {
        let g_label = if state.view_from_git {
            if state.view_diff_state != ViewDiffState::Normal {
                "File"
            } else {
                "Diff"
            }
        } else {
            match state.view_diff_state {
                ViewDiffState::Normal => "Diff",
                ViewDiffState::Unstaged if state.view_has_staged => "Diff",
                ViewDiffState::Unstaged | ViewDiffState::Staged | ViewDiffState::Untracked => {
                    "File"
                }
            }
        };
        shortcuts.push(("g", g_label));
    }

    if state.view_diff_state == ViewDiffState::Normal {
        shortcuts.push(("/", "Find"));
    }
    let back_key = if state.view_wrap || state.view_hscroll == 0 {
        "←/Esc"
    } else {
        "Esc"
    };
    shortcuts.push((back_key, "Back"));
    shortcuts
}

#[cfg(test)]
mod tests {
    use super::format_log_ref;
    use crate::theme;

    #[test]
    fn format_log_ref_distinguishes_local_slash_branch_from_remote() {
        assert_eq!(format_log_ref("HEAD"), ("HEAD".to_string(), theme::ACCENT));
        assert_eq!(
            format_log_ref("HEAD -> refs/heads/main"),
            ("HEAD -> main".to_string(), theme::ACCENT)
        );
        assert_eq!(
            format_log_ref("refs/heads/feature/foo"),
            ("feature/foo".to_string(), theme::STAGED)
        );
        assert_eq!(
            format_log_ref("refs/remotes/origin/feature/foo"),
            ("origin/feature/foo".to_string(), theme::ERROR)
        );
        assert_eq!(
            format_log_ref("tag: refs/tags/v1.0"),
            ("tag: v1.0".to_string(), theme::BRANCH)
        );
        assert_eq!(
            format_log_ref("refs/stash"),
            ("stash".to_string(), theme::MUTED)
        );
    }
}
