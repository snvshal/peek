use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, FilePrompt, GitCategory, PREVIEW_MIN_WIDTH};
use crate::theme;

use super::browse::render_file_input_bar;
use super::preview::{preview_focused_shortcuts, render_preview_pane};
use super::{
    apply_vertical_padding, badge_span, make_frame_block, render_divider, render_scrollbar,
    split_dir_and_name,
};

// ---------------------------------------------------------------------------
// Git Status Mode
// ---------------------------------------------------------------------------

pub(super) fn render_git_status(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let is_commit_prompt = matches!(state.file_prompt, FilePrompt::GitCommit { .. });
    let is_confirm_discard = matches!(state.file_prompt, FilePrompt::ConfirmDiscard { .. });
    let show_preview = state.preview.open && area.width >= PREVIEW_MIN_WIDTH;
    let shortcuts: Vec<(&str, &str)> = if is_commit_prompt {
        vec![("Enter", "Commit"), ("Esc", "Cancel")]
    } else if is_confirm_discard {
        vec![("y", "Discard"), ("n/Esc", "Cancel")]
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
        s.push(("s", stage_label));
        if selected.is_some_and(|e| {
            !e.is_header && e.category == GitCategory::Unstaged && !e.is_intent_to_add
        }) {
            s.push(("u", "Discard"));
        }
        s.extend([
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
    let count_label = if state.git_loading && state.git_entries.is_empty() {
        "Loading…".to_string()
    } else if total_files == 1 {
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
    let show_notice_bar = (is_confirm_discard
        || state.error_message.is_some()
        || state.status_notice.is_some()
        || state.git_status_truncated)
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
        let msg = if state.git_loading {
            Line::from(vec![
                Span::raw("  "),
                Span::styled("Loading…", theme::subtle_style()),
            ])
        } else {
            Line::from(vec![
                Span::raw("  "),
                Span::styled("✓ Working tree clean", Style::new().fg(theme::STAGED)),
            ])
        };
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

                    let guide_style = if is_selected {
                        Style::new().bg(theme::SELECT_BG).fg(theme::MUTED)
                    } else {
                        Style::new().fg(theme::BORDER)
                    };

                    let mut spans = vec![
                        Span::styled(bar, bar_style),
                        Span::styled(" ", row_bg),
                        Span::styled(theme::TREE_GUIDE, guide_style),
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
        let (text, fg) = if let FilePrompt::ConfirmDiscard { display_path, .. } = &state.file_prompt
        {
            (
                format!(
                    " Discard unstaged changes in \"{}\"?  [y] Discard   [n/Esc] Cancel",
                    display_path
                ),
                theme::ERROR,
            )
        } else if let Some(err) = &state.error_message {
            (format!(" ! {}", err), theme::ERROR)
        } else if let Some((notice, _)) = &state.status_notice {
            (format!(" ✓ {}", notice), theme::ACCENT)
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
