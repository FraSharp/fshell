// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::terminal_mode::FullscreenTerminalGuard;
use fshell_core::{Pipeline, Val};
use fshell_engine::Env;
use fshell_engine::presentation::render_val_to_string;
use fshell_terminal::input::{InputEvent, InputPoll, Key, UnixEventSource};
use std::io::IsTerminal;
use std::sync::Arc;

pub use fshell_engine::presentation::{FieldKinds, format_val_compact};

fn apply_horizontal_offset(
    spans: Vec<ratatui::text::Span<'static>>,
    offset_x: usize,
) -> Vec<ratatui::text::Span<'static>> {
    if offset_x == 0 {
        return spans;
    }
    let mut skipped = 0;
    let mut result = Vec::new();
    for span in spans {
        let char_count = span.content.chars().count();
        if skipped + char_count <= offset_x {
            skipped += char_count;
            continue;
        }
        let to_skip = offset_x.saturating_sub(skipped);
        let remaining: String = span.content.chars().skip(to_skip).collect();
        skipped += char_count;
        result.push(ratatui::text::Span::styled(remaining, span.style));
    }
    result
}

pub fn show_text_pager(text: &str) {
    show_text_pager_with_theme(text, &fshell_core::theme::Theme::default_theme());
}

pub fn show_text_pager_with_theme(text: &str, theme: &fshell_core::theme::Theme) {
    let raw_lines: Vec<&str> = text.lines().collect();
    if raw_lines.is_empty() {
        return;
    }

    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        print!("{}", text);
        return;
    }

    let _guard = match FullscreenTerminalGuard::enter(false) {
        Ok(g) => g,
        Err(_) => {
            print!("{}", text);
            return;
        }
    };

    let backend = fshell_terminal::FshellBackend::new(std::io::stdout());
    let mut terminal = match ratatui::Terminal::new(backend) {
        Ok(t) => t,
        Err(_) => {
            print!("{}", text);
            return;
        }
    };
    let _ = terminal.clear();

    let mut input = UnixEventSource::new();
    let mut offset_y: usize = 0;
    let mut offset_x: usize = 0;
    let mut show_line_numbers = false;
    let mut search_bar = crate::tui::components::SearchBarState::new();
    let mut searching = false;
    let mut matches: Vec<usize> = Vec::new();
    let mut match_idx: usize = 0;

    let line_count = raw_lines.len();

    loop {
        let mut visible_height = 20usize;

        let draw_res = terminal.draw(|frame| {
            let size = frame.area();
            if size.width < 10 || size.height < 3 {
                return;
            }

            let constraints = if searching {
                vec![
                    ratatui::layout::Constraint::Min(2),
                    ratatui::layout::Constraint::Length(1),
                    ratatui::layout::Constraint::Length(1),
                ]
            } else {
                vec![
                    ratatui::layout::Constraint::Min(2),
                    ratatui::layout::Constraint::Length(1),
                ]
            };

            let chunks = ratatui::layout::Layout::default()
                .direction(ratatui::layout::Direction::Vertical)
                .constraints(constraints)
                .split(size);

            let content_area = chunks[0];
            visible_height = content_area.height as usize;

            if offset_y + visible_height > line_count {
                offset_y = line_count.saturating_sub(visible_height);
            }

            let max_digits = format!("{}", line_count).len();
            let mut formatted_lines = Vec::new();

            for (idx_rel, line_str) in raw_lines
                .iter()
                .skip(offset_y)
                .take(visible_height)
                .enumerate()
            {
                let line_idx = offset_y + idx_rel;
                let mut line_spans = Vec::new();

                if show_line_numbers {
                    let num_str = format!("{:>width$} │ ", line_idx + 1, width = max_digits);
                    line_spans.push(ratatui::text::Span::styled(
                        num_str,
                        crate::tui::theme::muted_style(theme),
                    ));
                }

                let line_text = if !search_bar.query.is_empty() {
                    highlight_match(line_str, &search_bar.query)
                } else {
                    line_str.to_string()
                };

                let content_spans = crate::ftui::ansi::ansi_to_spans(&line_text);
                let trimmed_spans = apply_horizontal_offset(content_spans, offset_x);
                line_spans.extend(trimmed_spans);

                formatted_lines.push(ratatui::text::Line::from(line_spans));
            }

            frame.render_widget(
                ratatui::widgets::Paragraph::new(formatted_lines),
                content_area,
            );

            let mut scroll_state = crate::tui::components::ScrollState::new();
            scroll_state.update(line_count, visible_height);
            scroll_state.offset = offset_y;
            scroll_state.render_scrollbar(content_area, frame.buffer_mut(), theme);

            let footer_chunk = if searching {
                search_bar.render(
                    chunks[1],
                    frame.buffer_mut(),
                    theme,
                    " / ",
                    "Type to search...",
                    true,
                );
                chunks[2]
            } else {
                chunks[1]
            };

            let pct = if line_count > visible_height {
                (offset_y * 100 / line_count.saturating_sub(visible_height)).min(100)
            } else {
                100
            };
            let status_text = format!(
                "{:>3}% │ {}:{} (col {})",
                pct,
                offset_y + 1,
                line_count,
                offset_x + 1
            );

            let hints: &[crate::tui::components::KeyHint] = if searching {
                &[
                    crate::tui::components::KeyHint::new("Enter", "Done"),
                    crate::tui::components::KeyHint::new("Esc", "Cancel"),
                ]
            } else {
                &[
                    crate::tui::components::KeyHint::new("/", "Search"),
                    crate::tui::components::KeyHint::new("n/N", "Next/Prev"),
                    crate::tui::components::KeyHint::new("h/l", "Pan"),
                    crate::tui::components::KeyHint::new("#", "Numbers"),
                    crate::tui::components::KeyHint::new("g/G", "Top/Bot"),
                    crate::tui::components::KeyHint::new("q", "Quit"),
                ]
            };

            let status_span = if searching {
                if !search_bar.query.is_empty() {
                    if !matches.is_empty() {
                        ratatui::text::Span::styled(
                            format!(" Match {}/{} ", match_idx + 1, matches.len()),
                            crate::tui::theme::status_ok_style(theme),
                        )
                    } else {
                        ratatui::text::Span::styled(
                            " No matches ",
                            crate::tui::theme::status_error_style(theme),
                        )
                    }
                } else {
                    ratatui::text::Span::styled(
                        " Search Mode ",
                        crate::tui::theme::title_style(theme),
                    )
                }
            } else {
                ratatui::text::Span::styled(status_text, crate::tui::theme::title_style(theme))
            };

            crate::tui::components::StatusFooter::new(theme, hints)
                .with_status(status_span)
                .render(footer_chunk, frame.buffer_mut());
        });

        if draw_res.is_err() {
            break;
        }

        let key = match input.poll(std::time::Duration::from_millis(100)) {
            Ok(InputPoll::Event(InputEvent::Key(key))) => key,
            Ok(InputPoll::Event(_) | InputPoll::Timeout) => continue,
            Ok(InputPoll::Closed) | Err(_) => break,
        };

        if searching {
            match key.key {
                Key::Enter => {
                    searching = false;
                }
                Key::Escape => {
                    searching = false;
                    search_bar.clear();
                    matches.clear();
                }
                _ => {
                    if search_bar.handle_key(&key) {
                        let q = search_bar.query.to_lowercase();
                        matches = raw_lines
                            .iter()
                            .enumerate()
                            .filter(|(_, l)| fshell_tty::ansi::strip(l).to_lowercase().contains(&q))
                            .map(|(i, _)| i)
                            .collect();
                        if !matches.is_empty() {
                            match_idx = 0;
                            offset_y = matches[0].saturating_sub(visible_height / 3);
                        }
                    }
                }
            }
        } else {
            match key.key {
                Key::Character('q') | Key::Escape => break,
                Key::Character('c')
                    if key
                        .modifiers
                        .contains(fshell_terminal::input::Modifiers::CONTROL) =>
                {
                    break;
                }
                Key::Up | Key::Character('k') => {
                    offset_y = offset_y.saturating_sub(1);
                }
                Key::Down | Key::Character('j') => {
                    if offset_y + 1 < line_count {
                        offset_y += 1;
                    }
                }
                Key::Left | Key::Character('h') => {
                    offset_x = offset_x.saturating_sub(4);
                }
                Key::Right | Key::Character('l') => {
                    offset_x = offset_x.saturating_add(4);
                }
                Key::PageUp | Key::Character('u')
                    if key
                        .modifiers
                        .contains(fshell_terminal::input::Modifiers::CONTROL) =>
                {
                    offset_y = offset_y.saturating_sub(visible_height);
                }
                Key::PageUp => {
                    offset_y = offset_y.saturating_sub(visible_height);
                }
                Key::PageDown | Key::Character('d')
                    if key
                        .modifiers
                        .contains(fshell_terminal::input::Modifiers::CONTROL) =>
                {
                    offset_y = (offset_y + visible_height).min(line_count.saturating_sub(1));
                }
                Key::PageDown => {
                    offset_y = (offset_y + visible_height).min(line_count.saturating_sub(1));
                }
                Key::Home | Key::Character('g') => {
                    offset_y = 0;
                }
                Key::End | Key::Character('G') => {
                    offset_y = line_count.saturating_sub(visible_height);
                }
                Key::Character('#') => {
                    show_line_numbers = !show_line_numbers;
                }
                Key::Character('/') => {
                    searching = true;
                }
                Key::Character('n') if !matches.is_empty() => {
                    match_idx = (match_idx + 1) % matches.len();
                    offset_y = matches[match_idx].saturating_sub(visible_height / 3);
                }
                Key::Character('N') if !matches.is_empty() => {
                    match_idx = if match_idx == 0 {
                        matches.len() - 1
                    } else {
                        match_idx - 1
                    };
                    offset_y = matches[match_idx].saturating_sub(visible_height / 3);
                }
                _ => {}
            }
        }
    }
}

/// Show `text` at the shell's own standard output, paging it when it is taller
/// than the terminal.
fn show_text_or_pager(text: &str, theme: &fshell_core::theme::Theme) {
    let (_, term_height) = fshell_terminal::size().unwrap_or((80, 24));
    let is_terminal = std::io::stdout().is_terminal() && std::io::stdin().is_terminal();
    if is_terminal && text.lines().count() >= term_height.saturating_sub(4) as usize {
        show_text_pager_with_theme(text, theme);
    } else {
        print!("{text}");
    }
}

pub fn print_value_beautifully(
    val: &Val,
    kinds: Option<&FieldKinds>,
    theme: &fshell_core::theme::Theme,
    settings: &fshell_render::RenderSettings,
) {
    let text = render_val_to_string(val, kinds, theme, settings);
    show_text_or_pager(&text, theme);
}

/// Render a value without blocking the async REPL runtime while a pager or
/// other fullscreen formatter waits for terminal input.
pub async fn print_value_beautifully_async(
    val: Val,
    kinds: Option<FieldKinds>,
    theme: Arc<fshell_core::theme::Theme>,
    settings: fshell_render::RenderSettings,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        print_value_beautifully(&val, kinds.as_ref(), &theme, &settings)
    })
    .await
    .map_err(|error| format!("value formatter task failed: {error}"))
}

/// Show the records a pipeline produced at the shell's own standard output: the
/// engine's rendering of them, paged when it is taller than the terminal, or
/// the values themselves when no person is reading.
pub(crate) fn print_records(pipeline: &Pipeline, rows: &[Val], env: &Env) {
    if !fshell_engine::presentation::to_person(env) {
        for row in rows {
            println!("{}", fshell_engine::external_text(row));
        }
        return;
    }
    let mut rendered = Vec::new();
    if let Err(error) =
        fshell_engine::presentation::write_records(&mut rendered, pipeline, rows, env)
    {
        crate::output::report_formatter_error(env, error);
        return;
    }
    show_text_or_pager(&String::from_utf8_lossy(&rendered), &env.active_theme());
}

pub(crate) async fn print_records_async(
    pipeline: Pipeline,
    rows: Vec<Val>,
    env: Env,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || print_records(&pipeline, &rows, &env))
        .await
        .map_err(|error| format!("record formatter task failed: {error}"))
}

fn highlight_match(line: &str, query: &str) -> String {
    if query.is_empty() {
        return line.to_string();
    }

    let plain = fshell_tty::ansi::strip(line);
    let q_lower = query.to_lowercase();
    let p_lower = plain.to_lowercase();

    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    while let Some(pos) = p_lower[start..].find(&q_lower) {
        let abs_start = start + pos;
        let abs_end = abs_start + q_lower.len();
        ranges.push(abs_start..abs_end);
        start = abs_end;
    }

    if ranges.is_empty() {
        return line.to_string();
    }

    let mut result = String::new();
    let mut plain_byte = 0;
    let mut in_hl = false;

    for segment in fshell_tty::ansi::segments(line) {
        let text = match segment {
            fshell_tty::ansi::Segment::Escape(escape) => {
                result.push_str(escape);
                continue;
            }
            fshell_tty::ansi::Segment::Text(text) => text,
        };
        for c in text.chars() {
            let is_match = ranges
                .iter()
                .any(|r| r.start <= plain_byte && plain_byte < r.end);

            if is_match && !in_hl {
                result.push_str("\x1b[7m");
                in_hl = true;
            } else if !is_match && in_hl {
                result.push_str("\x1b[27m");
                in_hl = false;
            }

            result.push(c);
            plain_byte += c.len_utf8();
        }
    }

    if in_hl {
        result.push_str("\x1b[27m");
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_is_found_in_the_text_around_any_escape_sequence() {
        let line = "\x1b]8;;file:///b\x1b\\ab\x1b]8;;\x1b\\c";
        assert_eq!(
            highlight_match(line, "B"),
            "\x1b]8;;file:///b\x1b\\a\x1b[7mb\x1b]8;;\x1b\\\x1b[27mc"
        );
    }
}
