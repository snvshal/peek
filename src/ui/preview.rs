use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, BrowseGitMark, GitCategory, PreviewTarget};
use crate::theme;

use super::{render_divider, render_scrollbar};

fn preview_title_style(state: &AppState, focused: bool) -> Style {
    if !focused {
        return theme::text_style();
    }
    match &state.preview.target {
        Some(PreviewTarget::GitDiff { category, .. }) => {
            let color = match category {
                GitCategory::Staged => theme::STAGED,
                GitCategory::Unstaged => theme::UNSTAGED,
                GitCategory::Untracked => theme::UNTRACKED,
                GitCategory::Header => theme::PREVIEW_TITLE,
            };
            Style::new().fg(color).add_modifier(Modifier::BOLD)
        }
        Some(PreviewTarget::File(path)) => {
            let color = path
                .strip_prefix(&state.current_path)
                .ok()
                .and_then(|rel| {
                    let key = rel.to_string_lossy().replace('\\', "/");
                    state.browse_git_marks.get(&key).copied()
                })
                .map(|mark| match mark {
                    BrowseGitMark::Staged => theme::STAGED,
                    BrowseGitMark::Unstaged => theme::UNSTAGED,
                    BrowseGitMark::Untracked => theme::UNTRACKED,
                })
                .unwrap_or(theme::PREVIEW_TITLE);
            Style::new().fg(color).add_modifier(Modifier::BOLD)
        }
        None => Style::new()
            .fg(theme::PREVIEW_TITLE)
            .add_modifier(Modifier::BOLD),
    }
}

pub(super) fn preview_focused_shortcuts(state: &AppState) -> Vec<(&'static str, &'static str)> {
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

pub(super) fn render_preview_pane(frame: &mut Frame, area: Rect, state: &mut AppState) {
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
        "diff"
    } else if state.preview.target.is_some() {
        "file"
    } else {
        ""
    };
    let trunc_text = if state.preview.truncated {
        "100 KB cap"
    } else {
        ""
    };
    let right_w = badge_text.width()
        + trunc_text.width()
        + if !badge_text.is_empty() && !trunc_text.is_empty() {
            3
        } else {
            0
        }
        + 2;
    let title_budget = (chunks[0].width as usize).saturating_sub(right_w + 2);
    let display_title = if state.preview.title.is_empty() {
        "preview".to_string()
    } else {
        theme::truncate_right(&state.preview.title, title_budget)
    };
    let title_style = preview_title_style(state, focused);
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
        if !badge_text.is_empty() {
            header_spans.push(Span::styled(" · ", theme::muted_style()));
        }
    }
    if !badge_text.is_empty() {
        header_spans.push(Span::styled(badge_text, theme::muted_style()));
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

    let max_line_w = all_lines
        .iter()
        .map(|raw| {
            if raw.contains('\t') {
                expand_tabs_for_preview(raw).width()
            } else {
                raw.width()
            }
        })
        .max()
        .unwrap_or(0);
    let visible: Vec<(&str, String)> = all_lines
        .into_iter()
        .skip(scroll)
        .take(height)
        .map(|raw| (raw, expand_tabs_for_preview(raw)))
        .collect();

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
