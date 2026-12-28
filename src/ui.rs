use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{
    AppState, BrowseGitMark, FilePrompt, GitCategory, Mode, PREVIEW_MIN_WIDTH, SearchMode,
    ViewDiffState,
};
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
        Mode::Browse => render_browse(frame, state),
        Mode::View => render_view(frame, state),
        Mode::Edit => render_edit(frame, state),
        Mode::GitStatus => render_git_status(frame, state),
    }
}

/// Build the outer rounded frame block with left/right top titles and a width-safe bottom help bar.
fn make_frame_block<'a>(
    left_title: Line<'a>,
    right_title: Line<'a>,
    shortcuts: &[(&'a str, &'a str)],
    total_width: u16,
    border_color: Color,
) -> Block<'a> {
    let help_line = build_help_line(shortcuts, total_width.saturating_sub(4) as usize);
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .title_top(left_title.left_aligned())
        .title_top(right_title.right_aligned())
        .title_bottom(help_line.left_aligned())
}

fn build_help_line<'a>(shortcuts: &[(&'a str, &'a str)], max_width: usize) -> Line<'a> {
    let mut spans: Vec<Span<'a>> = vec![Span::raw(" ")];
    let mut used_width = 1usize;

    for (i, &(key, label)) in shortcuts.iter().enumerate() {
        let sep_w = if i > 0 { 2 } else { 0 };
        let item_w = sep_w + key.width() + 1 + label.width();
        if used_width + item_w + 1 > max_width {
            break;
        }
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(key, theme::key_style()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(label, theme::key_desc_style()));
        used_width += item_w;
    }

    spans.push(Span::raw(" "));
    Line::from(spans)
}

fn render_scrollbar(frame: &mut Frame, area: Rect, total: usize, offset: usize) {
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
            Style::new().fg(Color::Indexed(238))
        };
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_symbol(symbol).set_style(style);
        }
    }
}

fn render_divider(frame: &mut Frame, area: Rect) {
    let line = "─".repeat(area.width as usize);
    frame.render_widget(Paragraph::new(line).style(theme::border_style()), area);
}

/// Add 1-row top & bottom breathing room inside the outer frame on normal-sized terminals.
fn apply_vertical_padding(inner: Rect) -> Rect {
    if inner.height >= 8 {
        Rect {
            x: inner.x,
            y: inner.y + 1,
            width: inner.width,
            height: inner.height - 2,
        }
    } else {
        inner
    }
}

fn input_window(text: &str, cursor_char: usize, max_width: usize) -> (String, usize) {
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

fn render_goto_line_bar(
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
fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ ")?;
    let mut parts = rest.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<usize>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<usize>().ok()?;
    Some((old_start, new_start))
}

fn badge_span(label: &str, style: Style) -> Span<'static> {
    Span::styled(format!(" {} ", label), style)
}

fn split_dir_and_name(path_str: &str) -> (&str, &str) {
    let normalized_idx = path_str.rfind(['/', '\\']);
    match normalized_idx {
        Some(idx) => (&path_str[..=idx], &path_str[idx + 1..]),
        None => ("", path_str),
    }
}

// ---------------------------------------------------------------------------
// Browse & Search Modes
// ---------------------------------------------------------------------------

fn render_browse(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    if state.search_mode == SearchMode::Off {
        render_browse_list_screen(frame, area, state);
    } else {
        render_browse_search_screen(frame, area, state);
    }
}

fn render_browse_list_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let at_root = state.current_path == state.root_path;
    let prompt_active = !matches!(state.file_prompt, FilePrompt::None);
    let is_text_prompt = matches!(
        state.file_prompt,
        FilePrompt::NewFile { .. } | FilePrompt::NewDir { .. } | FilePrompt::Rename { .. }
    );
    let is_action_menu = state.file_prompt == FilePrompt::ActionMenu;
    let is_confirm_delete = matches!(state.file_prompt, FilePrompt::ConfirmDelete { .. });

    let show_preview = state.preview.open && area.width >= PREVIEW_MIN_WIDTH;
    let shortcuts: Vec<(&str, &str)> = if is_confirm_delete {
        vec![("y", "Delete"), ("n/Esc", "Cancel")]
    } else if is_action_menu {
        vec![("a/Esc", "Close")]
    } else if is_text_prompt {
        vec![("Enter", "Confirm"), ("Esc", "Cancel")]
    } else {
        let mut s = if show_preview && state.preview.focused {
            preview_focused_shortcuts(state)
        } else {
            let mut base = vec![("↑↓", "Move"), ("Enter", "Open")];
            if area.width >= PREVIEW_MIN_WIDTH {
                if show_preview {
                    if state.selected_entry().is_some_and(|e| !e.is_dir) {
                        base.push(("→", "Focus"));
                    }
                    base.push(("←", "Close"));
                } else if state.selected_entry().is_some_and(|e| !e.is_dir) {
                    base.push(("→", "Preview"));
                }
            }
            base
        };
        if !at_root && !(show_preview && state.preview.focused) {
            s.push(("Esc", "Parent"));
        }
        s.push(("a", "Actions"));
        if state.is_git_repo {
            s.push(("g", "Git"));
        }
        s.push(("f", "Files"));
        s.push(("/", "Text"));
        s.push(("q", "Quit"));
        s
    };

    // Right title: [branch]  BROWSE  pos/total
    let mut right_spans: Vec<Span> = vec![Span::raw(" ")];
    let mut right_width = 1usize;

    if let Some(branch) = state.git_branch.as_ref() {
        let label = theme::truncate_right(branch, 18);
        let text = format!(" {} ", label);
        right_width += text.width() + 1;
        right_spans.push(Span::styled(text, theme::branch_style()));
        right_spans.push(Span::raw(" "));
    }

    let pos_text = if state.entries.is_empty() {
        "0/0".to_string()
    } else {
        format!("{}/{}", state.selected_index + 1, state.entries.len())
    };
    right_width += " BROWSE ".width() + 1 + pos_text.width() + 1;
    right_spans.push(badge_span("BROWSE", theme::mode_badge_style(theme::ACCENT)));
    if state.show_hidden {
        right_width += " ALL ".width() + 1;
        right_spans.push(Span::raw(" "));
        right_spans.push(Span::styled(
            " ALL ",
            Style::new()
                .fg(theme::MUTED)
                .bg(theme::HEADER_BADGE_BG)
                .add_modifier(Modifier::BOLD),
        ));
    }
    right_spans.push(Span::raw(" "));
    right_spans.push(Span::styled(pos_text, theme::subtle_style()));
    right_spans.push(Span::raw(" "));

    // Left title: shortened path truncated cleanly
    let raw_path = theme::shorten_path(&state.current_path);
    let path_budget = (area.width as usize).saturating_sub(right_width + 6);
    let display_path = theme::truncate_left(&raw_path, path_budget);
    let left_title = Line::from(vec![
        Span::raw(" "),
        Span::styled(display_path, theme::accent_style()),
        Span::raw(" "),
    ]);
    let right_title = Line::from(right_spans);

    let border_color = if is_confirm_delete {
        theme::ERROR
    } else if prompt_active {
        theme::ACCENT_DIM
    } else {
        theme::BORDER
    };

    let block = make_frame_block(
        left_title,
        right_title,
        &shortcuts,
        area.width,
        border_color,
    );
    let raw_inner = block.inner(area);
    frame.render_widget(block, area);

    let inner = if is_text_prompt {
        if raw_inner.height >= 8 {
            Rect {
                x: raw_inner.x,
                y: raw_inner.y,
                width: raw_inner.width,
                height: raw_inner.height - 1,
            }
        } else {
            raw_inner
        }
    } else {
        apply_vertical_padding(raw_inner)
    };

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let has_top_bar = is_text_prompt && inner.height >= 3;
    let show_bottom_bar = is_confirm_delete
        || is_action_menu
        || (state.error_message.is_some() && !state.entries.is_empty());
    let min_height_for_bottom = if has_top_bar { 4 } else { 2 };
    let has_bottom_bar = show_bottom_bar && inner.height >= min_height_for_bottom;

    let mut constraints = Vec::new();
    if has_top_bar {
        constraints.push(Constraint::Length(1));
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Fill(1));
    if has_bottom_bar {
        constraints.push(Constraint::Length(1));
    }

    let chunks = Layout::vertical(constraints).split(inner);
    let mut cidx = 0;

    if has_top_bar {
        let (prompt, input, cursor, hint) = match &state.file_prompt {
            FilePrompt::NewFile { input, cursor, .. } => (
                " New file: ",
                input.as_str(),
                *cursor,
                "end with / for folder ",
            ),
            FilePrompt::NewDir { input, cursor, .. } => {
                (" New folder: ", input.as_str(), *cursor, "")
            }
            FilePrompt::Rename { input, cursor, .. } => {
                (" Rename to: ", input.as_str(), *cursor, "")
            }
            _ => (" ", "", 0, ""),
        };
        render_file_input_bar(frame, chunks[cidx], prompt, input, cursor, hint);
        cidx += 1;
        render_divider(frame, chunks[cidx]);
        cidx += 1;
    }

    let list_area = chunks[cidx];
    cidx += 1;

    if show_preview {
        let panes = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(list_area);
        state.ensure_visible(panes[0].height as usize);
        render_browse_entries(frame, panes[0], state);
        render_preview_pane(frame, panes[1], state);
    } else {
        state.ensure_visible(list_area.height as usize);
        render_browse_entries(frame, list_area, state);
    }

    if has_bottom_bar && cidx < chunks.len() {
        let bar_area = chunks[cidx];
        if is_action_menu {
            render_action_menu_bar(frame, bar_area, state);
        } else {
            let (text, fg) =
                if let FilePrompt::ConfirmDelete { name, is_dir, .. } = &state.file_prompt {
                    let msg = if *is_dir {
                        format!(
                            " Delete folder \"{}/\" and all contents?  [y] Delete   [n/Esc] Cancel",
                            name
                        )
                    } else {
                        format!(" Delete \"{}\"?  [y] Delete   [n/Esc] Cancel", name)
                    };
                    (msg, theme::ERROR)
                } else if let Some(err) = &state.error_message {
                    (format!(" ! {}", err), theme::ERROR)
                } else {
                    (String::new(), theme::MUTED)
                };
            let pad = (bar_area.width as usize).saturating_sub(text.width());
            let line = Line::from(vec![
                Span::styled(
                    text,
                    Style::new()
                        .bg(Color::Indexed(236))
                        .fg(fg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ".repeat(pad), Style::new().bg(Color::Indexed(236))),
            ]);
            frame.render_widget(Paragraph::new(line), bar_area);
        }
    }
}

fn render_action_menu_bar(frame: &mut Frame, area: Rect, state: &AppState) {
    let bg = Color::Indexed(236);
    let bg_style = Style::new().bg(bg);
    let key_style = Style::new()
        .bg(bg)
        .fg(theme::BRANCH)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::new().bg(bg).fg(theme::TEXT);

    let mut actions: Vec<(&str, &str)> = Vec::new();
    let title = if let Some(entry) = state.selected_entry() {
        if entry.is_dir {
            actions.push(("Enter", "Open"));
            if !entry.is_symlink {
                actions.push((
                    "Space",
                    if entry.is_expanded {
                        "Collapse"
                    } else {
                        "Expand"
                    },
                ));
            }
        } else {
            actions.push(("e", "Edit"));
            actions.push(("E", "Ext"));
            if entry.depth > 0 {
                actions.push(("Space", "Collapse"));
            }
        }
        if entry.name != ".git" {
            actions.push(("r", "Rename"));
            actions.push(("d", "Delete"));
        }
        actions.push(("n", "New"));
        actions.push(("N", "Folder"));
        let suffix = if entry.is_dir { "/" } else { "" };
        format!(" {}{} ", entry.name, suffix)
    } else {
        actions.push(("n", "New"));
        actions.push(("N", "Folder"));
        " Actions ".to_string()
    };

    let mut spans: Vec<Span> = vec![Span::styled(
        theme::truncate_right(&title, (area.width as usize).min(24)),
        Style::new()
            .bg(bg)
            .fg(theme::ACCENT)
            .add_modifier(Modifier::BOLD),
    )];
    let mut used = spans[0].content.width();

    for (key, label) in actions {
        let item_w = 2 + key.width() + 1 + label.width();
        if used + item_w + 1 > area.width as usize {
            break;
        }
        spans.push(Span::styled("  ", bg_style));
        spans.push(Span::styled(key, key_style));
        spans.push(Span::styled(" ", bg_style));
        spans.push(Span::styled(label, desc_style));
        used += item_w;
    }

    let pad = (area.width as usize).saturating_sub(used);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), bg_style));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_file_input_bar(
    frame: &mut Frame,
    area: Rect,
    prompt: &str,
    input: &str,
    cursor: usize,
    hint: &str,
) {
    let prompt_w = prompt.width();
    let show_hint = !hint.is_empty() && area.width as usize > prompt_w + hint.width() + 12;
    let hint_w = if show_hint { hint.width() } else { 0 };
    let input_budget = (area.width as usize).saturating_sub(prompt_w + hint_w + 1);
    let (visible_input, cursor_offset) = input_window(input, cursor, input_budget);
    let visible_w = visible_input.width();
    let gap = (area.width as usize).saturating_sub(prompt_w + visible_w + hint_w);

    let mut spans = vec![
        Span::styled(prompt, theme::accent_style()),
        Span::styled(
            visible_input,
            Style::new()
                .fg(theme::SELECT_FG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(gap)),
    ];
    if show_hint {
        spans.push(Span::styled(hint, theme::muted_style()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);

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

fn render_browse_entries(frame: &mut Frame, area: Rect, state: &AppState) {
    if state.entries.is_empty() {
        let msg = if let Some(err) = &state.error_message {
            Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("Error: {}", err), theme::error_style()),
            ])
        } else {
            Line::from(vec![
                Span::raw("  "),
                Span::styled("(empty directory)", theme::muted_style()),
            ])
        };
        frame.render_widget(Paragraph::new(msg), area);
        return;
    }

    let visible_height = area.height as usize;
    let has_scrollbar = state.entries.len() > visible_height;
    let content_width = (area.width as usize).saturating_sub(if has_scrollbar { 1 } else { 0 });
    let show_sizes = content_width >= 34;
    let size_col_width = if show_sizes { 9usize } else { 0 };
    let has_marks = state.is_git_repo && !state.browse_git_marks.is_empty();

    let list_area = Rect {
        x: area.x,
        y: area.y,
        width: content_width as u16,
        height: area.height,
    };

    let items: Vec<ListItem> = state
        .entries
        .iter()
        .enumerate()
        .skip(state.scroll_offset)
        .take(visible_height)
        .map(|(i, entry)| {
            let is_selected = i == state.selected_index;
            let (glyph, suffix, base_fg) = if entry.is_dir {
                let g = if entry.is_expanded {
                    theme::DIR_EXPANDED_GLYPH
                } else {
                    theme::DIR_GLYPH
                };
                (g, "/", theme::DIR)
            } else if entry.is_symlink {
                (theme::LINK_GLYPH, "@", theme::SYMLINK)
            } else if entry.is_executable {
                (theme::EXEC_GLYPH, "*", theme::EXEC)
            } else {
                (theme::FILE_GLYPH, "", theme::TEXT)
            };

            let indent = "  ".repeat(entry.depth);
            let raw_name = format!("{}{}", entry.name, suffix);
            let mark = if has_marks {
                entry
                    .path
                    .strip_prefix(&state.current_path)
                    .ok()
                    .and_then(|rel| {
                        let key = rel.to_string_lossy().replace('\\', "/");
                        state.browse_git_marks.get(&key).copied()
                    })
            } else {
                None
            };
            // Layout: [bar/sp][sp][indent][glyph(2)][name][gap][size(9)][sp]
            let left_fixed = 2 + indent.len() + glyph.width();
            let right_fixed = if show_sizes { size_col_width + 2 } else { 1 };
            let name_budget = content_width.saturating_sub(left_fixed + right_fixed);
            let display_name = theme::truncate_right(&raw_name, name_budget);
            let name_w = display_name.width();

            let size_str = if show_sizes && !entry.is_dir {
                theme::format_size(entry.size)
            } else {
                String::new()
            };
            let size_w = size_str.width();

            let used = left_fixed + name_w + if show_sizes { size_w + 1 } else { 1 };
            let gap = content_width.saturating_sub(used);

            let mark_fg = mark.map(|m| match m {
                BrowseGitMark::Staged => theme::STAGED,
                BrowseGitMark::Unstaged => theme::UNSTAGED,
                BrowseGitMark::Untracked => theme::UNTRACKED,
            });

            let (bar, bar_style, name_style, glyph_style, row_fill_style, size_style) =
                if is_selected {
                    let fg = if entry.is_hidden || entry.git_ignored {
                        theme::SUBTLE
                    } else if let Some(mfg) = mark_fg {
                        mfg
                    } else if entry.is_dir {
                        theme::ACCENT
                    } else if entry.is_symlink {
                        theme::SYMLINK
                    } else if entry.is_executable {
                        theme::EXEC
                    } else {
                        theme::SELECT_FG
                    };
                    (
                        theme::SELECT_BAR,
                        theme::select_bar_style(),
                        Style::new()
                            .bg(theme::SELECT_BG)
                            .fg(fg)
                            .add_modifier(Modifier::BOLD),
                        Style::new().bg(theme::SELECT_BG).fg(fg),
                        theme::select_style(),
                        theme::select_muted_style(),
                    )
                } else {
                    let fg = if entry.is_hidden || entry.git_ignored {
                        theme::MUTED
                    } else if let Some(mfg) = mark_fg {
                        mfg
                    } else {
                        base_fg
                    };
                    let ns = if entry.is_dir {
                        Style::new().fg(fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(fg)
                    };
                    (
                        " ",
                        Style::new(),
                        ns,
                        Style::new().fg(fg),
                        Style::new(),
                        theme::muted_style(),
                    )
                };

            let mut spans = vec![
                Span::styled(bar, bar_style),
                Span::styled(" ", row_fill_style),
            ];
            if !indent.is_empty() {
                spans.push(Span::styled(indent, row_fill_style));
            }
            spans.push(Span::styled(glyph, glyph_style));
            spans.push(Span::styled(display_name, name_style));
            spans.push(Span::styled(" ".repeat(gap), row_fill_style));
            if show_sizes {
                spans.push(Span::styled(size_str, size_style));
            }
            spans.push(Span::styled(" ", row_fill_style));

            ListItem::new(Line::from(spans))
        })
        .collect();

    frame.render_widget(List::new(items), list_area);
    if has_scrollbar {
        render_scrollbar(frame, area, state.entries.len(), state.scroll_offset);
    }
}

fn render_browse_search_screen(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let mut shortcuts = Vec::new();
    if !state.search_results.is_empty() {
        shortcuts.push(("↑↓", "Navigate"));
        shortcuts.push(("Enter", "Open"));
    }
    shortcuts.push(("Alt+c", "Case"));
    shortcuts.push(("Alt+w", "Word"));
    shortcuts.push(("Esc", "Cancel"));

    let (badge_label, badge_color) = match state.search_mode {
        SearchMode::FileName => ("FILES", theme::BRANCH),
        SearchMode::RepoContent => ("SEARCH", theme::BRANCH),
        _ => ("FIND", theme::ACCENT),
    };

    let mut right_spans: Vec<Span> = vec![Span::raw(" ")];
    let mut right_width = 1usize;
    if let Some(branch) = state.git_branch.as_ref() {
        let label = theme::truncate_right(branch, 16);
        let text = format!(" {} ", label);
        right_width += text.width() + 1;
        right_spans.push(Span::styled(text, theme::branch_style()));
        right_spans.push(Span::raw(" "));
    }
    let badge_text = format!(" {} ", badge_label);
    right_width += badge_text.width() + 1;
    right_spans.push(Span::styled(
        badge_text,
        theme::mode_badge_style(badge_color),
    ));
    right_spans.push(Span::raw(" "));

    let raw_path = theme::shorten_path(&state.current_path);
    let path_budget = (area.width as usize).saturating_sub(right_width + 6);
    let display_path = theme::truncate_left(&raw_path, path_budget);
    let left_title = Line::from(vec![
        Span::raw(" "),
        Span::styled(display_path, theme::accent_style()),
        Span::raw(" "),
    ]);

    let block = make_frame_block(
        left_title,
        Line::from(right_spans),
        &shortcuts,
        area.width,
        theme::ACCENT_DIM,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 3 || inner.width == 0 {
        return;
    }

    let bottom_pad = u16::from(inner.height >= 8);
    let chunks = Layout::vertical([
        Constraint::Length(1),          // Search input bar
        Constraint::Length(1),          // Subtle divider
        Constraint::Fill(1),            // Results list
        Constraint::Length(bottom_pad), // Bottom breathing room
    ])
    .split(inner);

    let prompt = match state.search_mode {
        SearchMode::FileName => " Find file: ",
        SearchMode::RepoContent => " Search: ",
        _ => " Find: ",
    };
    let count_str = search_count_str(state);

    render_search_input_bar(
        frame,
        chunks[0],
        prompt,
        &state.search_query,
        state.search_cursor,
        &count_str,
        state.case_sensitive,
        state.whole_word,
        state.search_tool_error.is_none(),
    );
    render_divider(frame, chunks[1]);

    state.ensure_search_visible(chunks[2].height as usize);
    render_search_results(frame, chunks[2], state);
}

fn search_count_str(state: &AppState) -> String {
    if state.search_query.is_empty()
        || state.search_loading
        || state.search_tool_error.is_some()
        || state.search_query_error.is_some()
    {
        return String::new();
    }
    let n = state.search_results.len();
    if n == 0 && state.search_truncated {
        String::new()
    } else if n == 1 {
        "1 match".to_string()
    } else if state.search_truncated {
        format!("{}+ matches", n)
    } else {
        format!("{} matches", n)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_search_input_bar(
    frame: &mut Frame,
    area: Rect,
    prompt: &str,
    query: &str,
    cursor: usize,
    count_str: &str,
    case_sensitive: bool,
    whole_word: bool,
    show_cursor: bool,
) {
    // Right controls: [count] [Aa] [Ww]
    let mut right_spans: Vec<Span> = Vec::new();
    let mut right_w = 1usize; // trailing space

    if !count_str.is_empty() {
        right_w += count_str.width() + 2;
        right_spans.push(Span::styled(count_str.to_string(), theme::subtle_style()));
        right_spans.push(Span::raw("  "));
    }
    right_spans.push(badge_span("Aa", theme::toggle_style(case_sensitive)));
    right_spans.push(Span::raw(" "));
    right_spans.push(badge_span("Ww", theme::toggle_style(whole_word)));
    right_spans.push(Span::raw(" "));
    right_w += 4 + 1 + 4; // " Aa " + " " + " Ww "

    let prompt_w = prompt.width();
    let query_budget = (area.width as usize).saturating_sub(prompt_w + right_w + 1);
    let (visible_query, cursor_offset) = input_window(query, cursor, query_budget);
    let visible_q_w = visible_query.width();
    let gap = (area.width as usize).saturating_sub(prompt_w + visible_q_w + right_w);

    let mut spans = vec![
        Span::styled(prompt, theme::accent_style()),
        Span::styled(
            visible_query,
            Style::new()
                .fg(theme::SELECT_FG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(gap)),
    ];
    spans.extend(right_spans);

    frame.render_widget(Paragraph::new(Line::from(spans)), area);

    if show_cursor && area.width > 0 {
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

fn render_search_results(frame: &mut Frame, area: Rect, state: &AppState) {
    if let Some(err) = state
        .search_tool_error
        .as_deref()
        .or(state.search_query_error.as_deref())
    {
        let msg = Line::from(vec![
            Span::raw("  "),
            Span::styled(err, theme::error_style()),
        ]);
        frame.render_widget(Paragraph::new(msg), area);
        return;
    }

    if state.search_results.is_empty() {
        let text = if state.search_loading {
            "Searching…"
        } else if state.search_truncated {
            "Results truncated — refine your query"
        } else if state.search_query.is_empty() {
            "Start typing to search…"
        } else {
            "No matches found"
        };
        let msg = Line::from(vec![
            Span::raw("  "),
            Span::styled(text, theme::muted_style()),
        ]);
        frame.render_widget(Paragraph::new(msg), area);
        return;
    }

    let visible_height = area.height as usize;
    let has_scrollbar = state.search_results.len() > visible_height;
    let content_width = (area.width as usize).saturating_sub(if has_scrollbar { 1 } else { 0 });
    let list_area = Rect {
        x: area.x,
        y: area.y,
        width: content_width as u16,
        height: area.height,
    };

    let items: Vec<ListItem> = state
        .search_results
        .iter()
        .enumerate()
        .skip(state.search_scroll)
        .take(visible_height)
        .map(|(i, result)| {
            let is_selected = i == state.search_selected;
            let bar = if is_selected { theme::SELECT_BAR } else { " " };
            let bar_style = if is_selected {
                theme::select_bar_style()
            } else {
                Style::new()
            };
            let row_bg = if is_selected {
                Style::new().bg(theme::SELECT_BG)
            } else {
                Style::new()
            };

            let mut spans = vec![Span::styled(bar, bar_style), Span::styled(" ", row_bg)];
            let mut used = 2usize;

            match state.search_mode {
                SearchMode::RepoContent => {
                    let rel = result
                        .path
                        .strip_prefix(&state.current_path)
                        .unwrap_or(&result.path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let loc_budget = content_width / 2;
                    let line_suffix = format!(":{}", result.line);
                    let path_part =
                        theme::truncate_left(&rel, loc_budget.saturating_sub(line_suffix.width()));
                    let path_style = if is_selected {
                        Style::new().bg(theme::SELECT_BG).fg(theme::ACCENT)
                    } else {
                        Style::new().fg(theme::ACCENT)
                    };
                    let line_num_style = if is_selected {
                        Style::new()
                            .bg(theme::SELECT_BG)
                            .fg(theme::BRANCH)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(theme::BRANCH)
                    };

                    spans.push(Span::styled(path_part.clone(), path_style));
                    spans.push(Span::styled(line_suffix.clone(), line_num_style));
                    spans.push(Span::styled("  ", row_bg));
                    used += path_part.width() + line_suffix.width() + 2;

                    let snippet_budget = content_width.saturating_sub(used + 1);
                    let trimmed = result.content.trim_start();
                    let snippet = theme::truncate_right(trimmed, snippet_budget);
                    let snippet_base = if is_selected {
                        Style::new().bg(theme::SELECT_BG).fg(theme::SELECT_FG)
                    } else {
                        theme::text_style()
                    };
                    let hl_spans = highlight_text_owned(
                        &snippet,
                        &state.search_query,
                        state.case_sensitive,
                        state.whole_word,
                        None,
                        snippet_base,
                    );
                    used += snippet.width();
                    spans.extend(hl_spans);
                }
                _ => {
                    let normalized = result.content.replace('\\', "/");
                    let name_budget = content_width.saturating_sub(used + 1);
                    let truncated = theme::truncate_left(&normalized, name_budget);
                    let (dir_part, file_part) = split_dir_and_name(&truncated);
                    let dir_style = if is_selected {
                        theme::select_muted_style()
                    } else {
                        theme::muted_style()
                    };
                    let file_style = if is_selected {
                        theme::select_style()
                    } else {
                        theme::text_style()
                    };

                    if !dir_part.is_empty() {
                        spans.push(Span::styled(dir_part.to_string(), dir_style));
                        used += dir_part.width();
                    }
                    let hl_spans = highlight_text_owned(
                        file_part,
                        &state.search_query,
                        state.case_sensitive,
                        state.whole_word,
                        None,
                        file_style,
                    );
                    used += file_part.width();
                    spans.extend(hl_spans);
                }
            }

            let gap = content_width.saturating_sub(used);
            if gap > 0 {
                spans.push(Span::styled(" ".repeat(gap), row_bg));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    frame.render_widget(List::new(items), list_area);
    if has_scrollbar {
        render_scrollbar(frame, area, state.search_results.len(), state.search_scroll);
    }
}

// ---------------------------------------------------------------------------
// Viewer & Diff Mode
// ---------------------------------------------------------------------------

fn render_view(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let raw_inner = Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };

    let show_goto_bar = state.goto_line_active;
    let show_search_bar = !show_goto_bar && state.search_mode == SearchMode::InFile;
    let show_top_bar = show_goto_bar || show_search_bar;
    let show_trunc_bar = state.view_truncated;
    let show_error_bar = state.error_message.is_some();
    let show_notice_bar = state.view_update_notice.is_some();

    let inner = if show_top_bar {
        if raw_inner.height >= 8 {
            Rect {
                x: raw_inner.x,
                y: raw_inner.y,
                width: raw_inner.width,
                height: raw_inner.height - 1,
            }
        } else {
            raw_inner
        }
    } else {
        apply_vertical_padding(raw_inner)
    };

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
                    state.view_content.lines().count()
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
            let pad = (bar_area.width as usize).saturating_sub(text.width());
            let line = Line::from(vec![
                Span::styled(
                    text,
                    Style::new()
                        .bg(Color::Indexed(236))
                        .fg(fg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ".repeat(pad), Style::new().bg(Color::Indexed(236))),
            ]);
            frame.render_widget(Paragraph::new(line), bar_area);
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

    if let Some(branch) = state.git_branch.as_ref() {
        let label = theme::truncate_right(branch, 16);
        let text = format!(" {} ", label);
        right_width += text.width() + 1;
        right_spans.push(Span::styled(text, theme::branch_style()));
        right_spans.push(Span::raw(" "));
    }

    let is_log_view = state.view_file_status.as_deref() == Some("Log");
    if is_log_view {
        let text = " LOG ";
        right_width += text.width() + 1;
        right_spans.push(Span::styled(text, theme::mode_badge_style(theme::ACCENT)));
        right_spans.push(Span::raw(" "));
    } else if state.view_diff_state != ViewDiffState::Normal
        && let Some(status) = &state.view_file_status
    {
        let color = match status.as_str() {
            s if s.starts_with("Staged") => theme::STAGED,
            s if s.starts_with("Unstaged") => theme::UNSTAGED,
            s if s.starts_with("Untracked") => theme::UNTRACKED,
            _ => theme::MUTED,
        };
        let text = format!(" {} ", status);
        right_width += text.width() + 1;
        right_spans.push(Span::styled(text, theme::mode_badge_style(color)));
        right_spans.push(Span::raw(" "));
    }

    if !state.view_wrap {
        let text = " NOWRAP ";
        right_width += text.width() + 1;
        right_spans.push(Span::styled(
            text,
            Style::new()
                .fg(theme::MUTED)
                .bg(theme::HEADER_BADGE_BG)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::raw(" "));
    }

    let pct = if line_count == 0 {
        100
    } else {
        (state.view_scroll.min(state.view_max_scroll) * 100)
            .checked_div(state.view_max_scroll)
            .unwrap_or(100)
            .min(100)
    };
    let pos_label = if state.view_is_binary {
        "BINARY".to_string()
    } else if line_count == 0 {
        "Empty".to_string()
    } else if is_log_view {
        let noun = if line_count == 1 { "commit" } else { "commits" };
        format!("{} {} · {}%", line_count, noun, pct)
    } else {
        format!("{} lines · {}%", line_count, pct)
    };
    right_width += pos_label.width() + 1;
    right_spans.push(Span::styled(pos_label, theme::subtle_style()));
    right_spans.push(Span::raw(" "));

    let raw_path = theme::shorten_path(&state.view_path);
    let path_budget = (area.width as usize).saturating_sub(right_width + 6);
    let display_path = theme::truncate_left(&raw_path, path_budget);
    let left_title = Line::from(vec![
        Span::raw(" "),
        Span::styled(display_path, theme::accent_style()),
        Span::raw(" "),
    ]);

    let border_color = if show_top_bar {
        theme::ACCENT_DIM
    } else {
        theme::BORDER
    };

    let block = make_frame_block(
        left_title,
        Line::from(right_spans),
        &shortcuts,
        area.width,
        border_color,
    );
    frame.render_widget(block, area);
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
            logical_idx: usize,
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

        for (logical_idx, line) in state.view_content.lines().enumerate() {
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
                logical_idx,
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
        let mut resolved_scroll: Option<usize> = None;
        let mut visual_lines: Vec<DiffVisualLine> = Vec::new();
        let mut max_line_w = 0usize;

        for row in raw_rows {
            if let Some(target) = pending_target
                && resolved_scroll.is_none()
                && row.logical_idx >= target
            {
                resolved_scroll = Some(visual_lines.len());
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
        if let Some(target_row) = resolved_scroll {
            state.view_scroll = target_row;
        } else if pending_target.is_some() {
            state.view_scroll = max_scroll;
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
        let author_col_w = state
            .view_content
            .lines()
            .filter_map(|line| line.split('\t').nth(2))
            .map(|a| a.width())
            .max()
            .unwrap_or(8)
            .clamp(8, 20);

        for (logical_idx, line) in state.view_content.lines().enumerate() {
            if let Some(target) = pending_target
                && resolved_scroll.is_none()
                && logical_idx >= target
            {
                resolved_scroll = Some(visual_rows.len());
            }

            let mut parts = line.splitn(4, '\t');
            let base_spans: Vec<Span<'static>> =
                match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some(hash), Some(date), Some(author), Some(subject)) => {
                        let author_trunc = theme::truncate_right(author, author_col_w);
                        let author_pad = author_col_w.saturating_sub(author_trunc.width());
                        let author_col = format!("{}{}", author_trunc, " ".repeat(author_pad));
                        if should_highlight {
                            let joined = format!("{}  {}  {}  {}", hash, date, author_col, subject);
                            let is_match_line =
                                current_match.is_some_and(|(ml, _)| ml == logical_idx);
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
                            vec![
                                Span::styled(
                                    hash.to_string(),
                                    Style::new().fg(theme::BRANCH).add_modifier(Modifier::BOLD),
                                ),
                                Span::raw("  "),
                                Span::styled(date.to_string(), theme::muted_style()),
                                Span::raw("  "),
                                Span::styled(author_col, Style::new().fg(theme::SYMLINK)),
                                Span::raw("  "),
                                Span::styled(subject.to_string(), theme::text_style()),
                            ]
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
    shortcuts.push(("Ctrl+G", "Line"));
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
                ViewDiffState::Normal => {
                    if state.view_has_unstaged {
                        "Unstaged"
                    } else if state.view_has_staged {
                        "Staged"
                    } else if state.view_is_untracked {
                        "Untracked"
                    } else {
                        "Diff"
                    }
                }
                ViewDiffState::Unstaged => {
                    if state.view_has_staged {
                        "Staged"
                    } else {
                        "File"
                    }
                }
                ViewDiffState::Staged | ViewDiffState::Untracked => "File",
            }
        };
        shortcuts.push(("g", g_label));
    }

    if state.view_diff_state == ViewDiffState::Normal {
        shortcuts.push(("/", "Find"));
    }
    shortcuts.push(("Esc", "Back"));
    shortcuts
}

fn highlight_text_owned(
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

fn highlight_text<'a>(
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

// ---------------------------------------------------------------------------
// Built-in Quick Edit Mode
// ---------------------------------------------------------------------------

fn slice_spans_by_display_width(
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

fn slice_by_display_width(s: &str, start_col: usize, max_cols: usize) -> String {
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

fn render_edit(frame: &mut Frame, state: &mut AppState) {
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
            ("Ctrl+F", "Find"),
            ("Ctrl+Z", "Undo"),
            ("Ctrl+G", "Line"),
            ("Esc", "Exit"),
        ]
    };

    let eol_label = buf.line_ending.label();
    let pos_label = format!("Ln {}:{}", buf.cursor_line + 1, buf.cursor_col + 1);
    let mut right_spans: Vec<Span> = vec![
        Span::raw(" "),
        badge_span("EDIT", theme::mode_badge_style(theme::BRANCH)),
        Span::raw(" "),
        Span::styled(eol_label, theme::muted_style()),
        Span::raw("  "),
        Span::styled(pos_label.clone(), theme::subtle_style()),
        Span::raw(" "),
    ];
    let mut right_width = 1 + " EDIT ".width() + 1 + eol_label.width() + 2 + pos_label.width() + 1;

    if let Some(branch) = state.git_branch.as_ref()
        && area.width as usize > right_width + 24
    {
        let label = theme::truncate_right(branch, 14);
        let text = format!(" {} ", label);
        right_width += 1 + text.width();
        let mut prefix = vec![Span::raw(" "), Span::styled(text, theme::branch_style())];
        prefix.append(&mut right_spans);
        right_spans = prefix;
    }

    let raw_path = theme::shorten_path(&buf.path);
    let dirty_extra = if buf.dirty { 2 } else { 0 };
    let path_budget = (area.width as usize).saturating_sub(right_width + 8 + dirty_extra);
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

    let border_color = if buf.confirm_exit {
        theme::BRANCH
    } else if show_top_bar {
        theme::ACCENT_DIM
    } else {
        Color::Indexed(179)
    };
    let block = make_frame_block(
        Line::from(left_spans),
        Line::from(right_spans),
        &shortcuts,
        area.width,
        border_color,
    );
    let raw_inner = block.inner(area);
    frame.render_widget(block, area);

    if raw_inner.height == 0 || raw_inner.width == 0 {
        return;
    }

    let inner = if show_top_bar {
        if raw_inner.height >= 8 {
            Rect {
                x: raw_inner.x,
                y: raw_inner.y,
                width: raw_inner.width,
                height: raw_inner.height - 1,
            }
        } else {
            raw_inner
        }
    } else {
        apply_vertical_padding(raw_inner)
    };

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
            let shown_w = if should_highlight {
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
                " Unsaved changes — [y] Save & exit   [n] Discard   [c/Esc] Cancel".to_string(),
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
        let pad = (bar_area.width as usize).saturating_sub(msg.width());
        let line = Line::from(vec![
            Span::styled(
                msg,
                Style::new()
                    .bg(Color::Indexed(236))
                    .fg(fg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ".repeat(pad), Style::new().bg(Color::Indexed(236))),
        ]);
        frame.render_widget(Paragraph::new(line), bar_area);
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

// ---------------------------------------------------------------------------
// Git Status Mode
// ---------------------------------------------------------------------------

fn render_git_status(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let is_commit_prompt = matches!(state.file_prompt, FilePrompt::GitCommit { .. });
    let show_preview = state.preview.open && area.width >= PREVIEW_MIN_WIDTH;
    let shortcuts: Vec<(&str, &str)> = if is_commit_prompt {
        vec![("Enter", "Commit"), ("Esc", "Cancel")]
    } else if state.git_entries.is_empty() {
        vec![("h", "Log"), ("g/Esc", "Back")]
    } else {
        let selected = state.git_entries.get(state.git_selected);
        let stage_label = match selected {
            Some(e) if e.is_header && e.display_path == "Staged Changes" => "Unstage",
            Some(e) if !e.is_header && e.category == GitCategory::Staged => "Unstage",
            _ => "Stage",
        };
        let space_label = match selected {
            Some(e) if e.is_header && state.collapsed_git_sections.contains(&e.display_path) => {
                "Expand"
            }
            _ => "Collapse",
        };
        let mut s = if show_preview && state.preview.focused {
            preview_focused_shortcuts(state)
        } else {
            let mut base = vec![("↑↓", "Move"), ("Enter", "Diff")];
            if area.width >= PREVIEW_MIN_WIDTH {
                if show_preview {
                    if selected.is_some_and(|e| !e.is_header) {
                        base.push(("→", "Focus"));
                    }
                    base.push(("←", "Close"));
                } else if selected.is_some_and(|e| !e.is_header) {
                    base.push(("→", "Preview"));
                }
            }
            base
        };
        s.extend([
            ("s", stage_label),
            ("Space", space_label),
            ("c", "Commit"),
            ("h", "Log"),
            ("g/Esc", "Back"),
        ]);
        s
    };

    let total_files: usize = state
        .git_entries
        .iter()
        .filter(|e| e.is_header)
        .map(|e| e.count)
        .sum();
    let count_label = if total_files == 1 {
        "1 file".to_string()
    } else {
        format!("{} files", total_files)
    };

    let mut right_spans: Vec<Span> = vec![Span::raw(" ")];
    let mut right_width = 1usize;
    if let Some(branch) = state.git_branch.as_ref() {
        let label = theme::truncate_right(branch, 16);
        let text = format!(" {} ", label);
        right_width += text.width() + 1;
        right_spans.push(Span::styled(text, theme::branch_style()));
        right_spans.push(Span::raw(" "));
    }
    right_width += " GIT ".width() + 1 + count_label.width() + 1;
    right_spans.push(badge_span("GIT", theme::mode_badge_style(theme::STAGED)));
    right_spans.push(Span::raw(" "));
    right_spans.push(Span::styled(count_label, theme::subtle_style()));
    right_spans.push(Span::raw(" "));

    let raw_path = theme::shorten_path(&state.root_path);
    let path_budget = (area.width as usize).saturating_sub(right_width + 6);
    let display_path = theme::truncate_left(&raw_path, path_budget);
    let left_title = Line::from(vec![
        Span::raw(" "),
        Span::styled(display_path, theme::accent_style()),
        Span::raw(" "),
    ]);

    let block = make_frame_block(
        left_title,
        Line::from(right_spans),
        &shortcuts,
        area.width,
        if is_commit_prompt {
            theme::ACCENT_DIM
        } else {
            theme::BORDER
        },
    );
    let raw_inner = block.inner(area);
    frame.render_widget(block, area);

    let inner = if is_commit_prompt {
        if raw_inner.height >= 8 {
            Rect {
                x: raw_inner.x,
                y: raw_inner.y,
                width: raw_inner.width,
                height: raw_inner.height - 1,
            }
        } else {
            raw_inner
        }
    } else {
        apply_vertical_padding(raw_inner)
    };

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let has_top_bar = is_commit_prompt && inner.height >= 3;
    let min_height_for_bottom = if has_top_bar { 4 } else { 2 };
    let show_notice_bar = (state.error_message.is_some() || state.git_status_truncated)
        && inner.height >= min_height_for_bottom;
    let mut constraints = Vec::new();
    if has_top_bar {
        constraints.push(Constraint::Length(1));
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Fill(1));
    if show_notice_bar {
        constraints.push(Constraint::Length(1));
    }
    let chunks = Layout::vertical(constraints).split(inner);
    let mut cidx = 0;

    if has_top_bar {
        if let FilePrompt::GitCommit { input, cursor } = &state.file_prompt {
            render_file_input_bar(
                frame,
                chunks[cidx],
                " Commit msg: ",
                input.as_str(),
                *cursor,
                "",
            );
        }
        cidx += 1;
        render_divider(frame, chunks[cidx]);
        cidx += 1;
    }

    let body_area = chunks[cidx];
    cidx += 1;

    if state.git_entries.is_empty() {
        let msg = Line::from(vec![
            Span::raw("  "),
            Span::styled("✓ Working tree clean", Style::new().fg(theme::STAGED)),
        ]);
        frame.render_widget(Paragraph::new(msg), body_area);
    } else {
        let (left_area, preview_area) = if show_preview {
            let panes =
                Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)])
                    .split(body_area);
            (panes[0], Some(panes[1]))
        } else {
            (body_area, None)
        };
        let visible_height = left_area.height as usize;
        state.git_ensure_visible(visible_height);
        let has_scrollbar = state.git_entries.len() > visible_height;
        let content_width =
            (left_area.width as usize).saturating_sub(if has_scrollbar { 1 } else { 0 });
        let list_area = Rect {
            x: left_area.x,
            y: left_area.y,
            width: content_width as u16,
            height: left_area.height,
        };

        let items: Vec<ListItem> = state
            .git_entries
            .iter()
            .enumerate()
            .skip(state.git_scroll)
            .take(visible_height)
            .map(|(i, entry)| {
                let is_selected = i == state.git_selected;
                let bar = if is_selected { theme::SELECT_BAR } else { " " };
                let bar_style = if is_selected {
                    theme::select_bar_style()
                } else {
                    Style::new()
                };
                let row_bg = if is_selected {
                    Style::new().bg(theme::SELECT_BG)
                } else {
                    Style::new()
                };

                if entry.is_header {
                    let header_color = match entry.display_path.as_str() {
                        "Staged Changes" => theme::STAGED,
                        "Unstaged Changes" => theme::UNSTAGED,
                        "Untracked Files" => theme::UNTRACKED,
                        _ => theme::ACCENT,
                    };
                    let glyph = if state.collapsed_git_sections.contains(&entry.display_path) {
                        "▸"
                    } else {
                        "▾"
                    };
                    let label = format!("{} {}", glyph, entry.display_path);
                    let count_text = format!(" ({})", entry.count);
                    let used = 2 + label.width() + count_text.width();
                    let gap = content_width.saturating_sub(used);

                    let title_style = if is_selected {
                        Style::new()
                            .bg(theme::SELECT_BG)
                            .fg(header_color)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(header_color).add_modifier(Modifier::BOLD)
                    };
                    let count_style = if is_selected {
                        theme::select_muted_style()
                    } else {
                        theme::muted_style()
                    };

                    ListItem::new(Line::from(vec![
                        Span::styled(bar, bar_style),
                        Span::styled(" ", row_bg),
                        Span::styled(label, title_style),
                        Span::styled(count_text, count_style),
                        Span::styled(" ".repeat(gap), row_bg),
                    ]))
                } else {
                    let status_color = match entry.category {
                        GitCategory::Staged => theme::STAGED,
                        GitCategory::Unstaged => theme::UNSTAGED,
                        GitCategory::Untracked => theme::UNTRACKED,
                        _ => theme::TEXT,
                    };
                    let status_badge = format!(" {} ", entry.status);
                    let normalized = entry.display_path.replace('\\', "/");
                    let prefix_fixed = 4 + status_badge.width() + 2;
                    let path_budget = content_width.saturating_sub(prefix_fixed + 1);
                    let truncated = theme::truncate_left(&normalized, path_budget);
                    let (dir_part, file_part) = split_dir_and_name(&truncated);

                    let status_style = if is_selected {
                        Style::new()
                            .bg(theme::SELECT_BG)
                            .fg(status_color)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(status_color).add_modifier(Modifier::BOLD)
                    };
                    let dir_style = if is_selected {
                        theme::select_muted_style()
                    } else {
                        theme::muted_style()
                    };
                    let file_style = if is_selected {
                        theme::select_style()
                    } else {
                        theme::text_style()
                    };

                    let used = prefix_fixed + dir_part.width() + file_part.width();
                    let gap = content_width.saturating_sub(used);

                    let mut spans = vec![
                        Span::styled(bar, bar_style),
                        Span::styled("   ", row_bg),
                        Span::styled(status_badge, status_style),
                        Span::styled("  ", row_bg),
                    ];
                    if !dir_part.is_empty() {
                        spans.push(Span::styled(dir_part.to_string(), dir_style));
                    }
                    spans.push(Span::styled(file_part.to_string(), file_style));
                    spans.push(Span::styled(" ".repeat(gap), row_bg));

                    ListItem::new(Line::from(spans))
                }
            })
            .collect();

        frame.render_widget(List::new(items), list_area);
        if has_scrollbar {
            render_scrollbar(frame, left_area, state.git_entries.len(), state.git_scroll);
        }
        if let Some(p_area) = preview_area {
            render_preview_pane(frame, p_area, state);
        }
    }

    if show_notice_bar && cidx < chunks.len() {
        let bar_area = chunks[cidx];
        let (text, fg) = if let Some(err) = &state.error_message {
            (format!(" ! {}", err), theme::ERROR)
        } else {
            (
                " ⚠ Git status truncated — showing first 4 MB".to_string(),
                theme::BRANCH,
            )
        };
        let pad = (bar_area.width as usize).saturating_sub(text.width());
        let line = Line::from(vec![
            Span::styled(
                text,
                Style::new()
                    .bg(Color::Indexed(236))
                    .fg(fg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ".repeat(pad), Style::new().bg(Color::Indexed(236))),
        ]);
        frame.render_widget(Paragraph::new(line), bar_area);
    }
}

fn preview_focused_shortcuts(state: &AppState) -> Vec<(&'static str, &'static str)> {
    if state.preview.hscroll > 0 {
        vec![("↑↓←→", "Scroll"), ("Esc", "List")]
    } else if state.preview.max_hscroll > 0 {
        vec![("↑↓→", "Scroll"), ("←/Esc", "List")]
    } else {
        vec![("↑↓", "Scroll"), ("←/Esc", "List")]
    }
}

fn expand_tabs_for_preview(line: &str) -> String {
    if !line.contains('\t') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len() + 8);
    let mut col = 0usize;
    for ch in line.chars() {
        if ch == '\t' {
            let spaces = crate::buffer::TAB_WIDTH - (col % crate::buffer::TAB_WIDTH);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        }
    }
    out
}

fn slice_expanded_line(s: &str, start_col: usize, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut col = 0usize;
    let mut out = String::new();
    let mut out_w = 0usize;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if col < start_col {
            col += cw;
            continue;
        }
        if out_w + cw > max_width {
            break;
        }
        out.push(ch);
        out_w += cw;
        col += cw;
    }
    out
}

fn render_preview_pane(frame: &mut Frame, area: Rect, state: &mut AppState) {
    if area.width < 4 || area.height == 0 {
        return;
    }

    let focused = state.preview.focused;

    // Left vertical separator column
    let sep_area = Rect {
        x: area.x,
        y: area.y,
        width: 1,
        height: area.height,
    };
    let sep_lines: Vec<Line> = (0..area.height)
        .map(|_| Line::from(Span::styled("│", Style::new().fg(theme::BORDER))))
        .collect();
    frame.render_widget(Paragraph::new(sep_lines), sep_area);

    let pane = Rect {
        x: area.x + 1,
        y: area.y,
        width: area.width - 1,
        height: area.height,
    };

    if pane.height < 3 || pane.width < 2 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .split(pane);

    // Header row: [title]  [DIFF/FILE]  [truncated]
    let badge_text = if state.preview.is_diff {
        " DIFF "
    } else if state.preview.target.is_some() {
        " FILE "
    } else {
        ""
    };
    let trunc_text = if state.preview.truncated {
        " 100 KB cap "
    } else {
        ""
    };
    let right_w = badge_text.width() + trunc_text.width() + 2;
    let title_budget = (chunks[0].width as usize).saturating_sub(right_w + 2);
    let display_title = if state.preview.title.is_empty() {
        "Preview".to_string()
    } else {
        theme::truncate_right(&state.preview.title, title_budget)
    };
    let title_style = if focused {
        Style::new()
            .fg(theme::SELECT_FG)
            .add_modifier(Modifier::BOLD)
    } else {
        theme::accent_style()
    };
    let mut header_spans = vec![Span::raw(" "), Span::styled(display_title, title_style)];
    let used = 1 + header_spans[1].content.width();
    let gap = (chunks[0].width as usize).saturating_sub(used + right_w);
    if gap > 0 {
        header_spans.push(Span::raw(" ".repeat(gap)));
    }
    if !trunc_text.is_empty() {
        header_spans.push(Span::styled(
            trunc_text,
            Style::new().fg(theme::BRANCH).add_modifier(Modifier::BOLD),
        ));
    }
    if !badge_text.is_empty() {
        let badge_style = if focused {
            theme::mode_badge_style(theme::MATCH_ACTIVE_BG)
        } else {
            let color = if state.preview.is_diff {
                theme::STAGED
            } else {
                theme::MUTED
            };
            Style::new()
                .fg(color)
                .bg(theme::HEADER_BADGE_BG)
                .add_modifier(Modifier::BOLD)
        };
        header_spans.push(Span::styled(badge_text, badge_style));
        header_spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(header_spans)), chunks[0]);
    render_divider(frame, chunks[1]);

    let body = chunks[2];
    let height = body.height as usize;

    let status_msg = if state.preview.target.is_none() {
        Some(("Select a file to preview", theme::muted_style()))
    } else if state.preview.loading {
        Some(("Loading preview…", theme::muted_style()))
    } else if let Some(err) = state.preview.error.as_deref() {
        Some((err, theme::error_style()))
    } else if state.preview.is_binary {
        Some(("Binary file — cannot preview", theme::muted_style()))
    } else if state.preview.content.is_empty() {
        Some(("(empty file)", theme::muted_style()))
    } else {
        None
    };

    if let Some((msg, style)) = status_msg {
        state.preview.scroll = 0;
        state.preview.max_scroll = 0;
        state.preview.hscroll = 0;
        state.preview.max_hscroll = 0;
        let text = theme::truncate_right(msg, (body.width as usize).saturating_sub(2));
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::raw(" "), Span::styled(text, style)])),
            body,
        );
        return;
    }

    let all_lines: Vec<&str> = state.preview.content.lines().collect();
    let total_lines = all_lines.len();
    let max_scroll = total_lines.saturating_sub(height);
    state.preview.max_scroll = max_scroll;
    state.preview.scroll = state.preview.scroll.min(max_scroll);
    let scroll = state.preview.scroll;

    let has_scrollbar = total_lines > height;
    let list_area = Rect {
        x: body.x,
        y: body.y,
        width: body.width.saturating_sub(if has_scrollbar { 1 } else { 0 }),
        height: body.height,
    };
    let content_w = list_area.width as usize;

    let visible: Vec<(&str, String)> = all_lines
        .into_iter()
        .skip(scroll)
        .take(height)
        .map(|raw| (raw, expand_tabs_for_preview(raw)))
        .collect();
    let max_line_w = visible
        .iter()
        .map(|(_, exp)| exp.width())
        .max()
        .unwrap_or(0);

    if state.preview.is_diff {
        let text_w = content_w.saturating_sub(1);
        let max_h = max_line_w.saturating_sub(text_w);
        state.preview.max_hscroll = max_h;
        state.preview.hscroll = state.preview.hscroll.min(max_h);
        let hscroll = state.preview.hscroll;
        let items: Vec<ListItem> = visible
            .into_iter()
            .map(|(raw, expanded)| {
                let style = theme::diff_line_style(raw);
                let text = slice_expanded_line(&expanded, hscroll, text_w);
                ListItem::new(Line::from(vec![Span::raw(" "), Span::styled(text, style)]))
            })
            .collect();
        frame.render_widget(List::new(items), list_area);
    } else {
        let num_w = total_lines.max(1).to_string().len().clamp(2, 5);
        let gutter_w = 1 + num_w + 3; // " {num} │ "
        let text_w = content_w.saturating_sub(gutter_w);
        let max_h = max_line_w.saturating_sub(text_w);
        state.preview.max_hscroll = max_h;
        state.preview.hscroll = state.preview.hscroll.min(max_h);
        let hscroll = state.preview.hscroll;
        let items: Vec<ListItem> = visible
            .into_iter()
            .enumerate()
            .map(|(i, (_, expanded))| {
                let text = slice_expanded_line(&expanded, hscroll, text_w);
                let num_str = format!(" {:>w$} ", scroll + i + 1, w = num_w);
                ListItem::new(Line::from(vec![
                    Span::styled(num_str, theme::muted_style()),
                    Span::styled("│ ", Style::new().fg(theme::BORDER)),
                    Span::styled(text, theme::text_style()),
                ]))
            })
            .collect();
        frame.render_widget(List::new(items), list_area);
    }

    if has_scrollbar {
        render_scrollbar(frame, body, total_lines, scroll);
    }
}

#[cfg(test)]
mod tests {
    use super::search_count_str;
    use crate::state::{AppState, SearchMode};

    #[test]
    fn search_count_indicates_truncated_results() {
        let mut state = AppState::new(std::path::PathBuf::from("."));
        state.search_query = "needle".to_string();
        assert_eq!(search_count_str(&state), "0 matches");

        state.search_truncated = true;
        assert_eq!(search_count_str(&state), "");

        state.search_results = vec![crate::state::SearchResult {
            path: std::path::PathBuf::from("a"),
            line: 0,
            content: "a".to_string(),
        }];
        assert_eq!(search_count_str(&state), "1 match");

        state.search_results.push(crate::state::SearchResult {
            path: std::path::PathBuf::from("b"),
            line: 0,
            content: "b".to_string(),
        });
        assert_eq!(search_count_str(&state), "2+ matches");

        state.search_loading = true;
        assert_eq!(search_count_str(&state), "");

        state.search_loading = false;
        state.search_mode = SearchMode::Off;
        state.search_query_error = Some("bad regex".to_string());
        assert_eq!(search_count_str(&state), "");
    }
}
