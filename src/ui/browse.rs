use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, BrowseGitMark, FilePrompt, PREVIEW_MIN_WIDTH, SearchMode};
use crate::theme;

use super::preview::{preview_focused_shortcuts, render_preview_pane};
use super::{
    apply_vertical_padding, badge_span, highlight_text_owned, input_window, make_frame_block,
    render_divider, render_scrollbar, split_dir_and_name,
};

// ---------------------------------------------------------------------------
// Browse & Search Modes
// ---------------------------------------------------------------------------

pub(super) fn render_browse(frame: &mut Frame, state: &mut AppState) {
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
        || ((state.error_message.is_some() || state.status_notice.is_some())
            && !state.entries.is_empty());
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
                } else if let Some((notice, _)) = &state.status_notice {
                    (format!(" ✓ {}", notice), theme::ACCENT)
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

pub(super) fn render_file_input_bar(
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
    let active_guide = state.selected_entry().and_then(|sel| {
        if sel.is_dir && sel.is_expanded {
            Some((sel.path.as_path(), sel.depth))
        } else if sel.depth > 0 {
            sel.path.parent().map(|parent| (parent, sel.depth - 1))
        } else {
            None
        }
    });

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

            let indent_width = entry.depth * 2;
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
            let left_fixed = 2 + indent_width + glyph.width();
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
            for level in 0..entry.depth {
                let is_active_guide = active_guide.is_some_and(|(parent, depth)| {
                    depth == level && entry.path.starts_with(parent)
                });
                let guide_style = if is_selected {
                    Style::new().bg(theme::SELECT_BG).fg(theme::MUTED)
                } else if is_active_guide {
                    Style::new().fg(theme::MUTED)
                } else {
                    Style::new().fg(theme::BORDER)
                };
                spans.push(Span::styled(theme::TREE_GUIDE, guide_style));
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
pub(super) fn render_search_input_bar(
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
