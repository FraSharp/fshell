// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Interactive fullscreen Table Inspector for structured data exploration.

use crate::terminal_mode::FullscreenTerminalGuard;
use crate::tui::components::data_grid::{DataGrid, DataGridState};
use crate::tui::components::modal_dialog;
use crate::tui::components::search_bar::SearchBarState;
use crate::tui::lens::{Lens, Refusal, Step};
use crate::tui::theme;
use fshell_core::Val;
use fshell_core::theme::Theme;
use fshell_terminal::FshellBackend;
use fshell_terminal::input::{InputEvent, InputPoll, Key, Modifiers, UnixEventSource};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use std::io::IsTerminal;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// What a step being typed applies to.
enum Typing {
    /// The text a `Contains` step on this column looks for.
    Contains(String),
}

/// Run the interactive table inspector over `items`.
///
/// Narrowing and ordering the table builds a pipeline (see [`Lens`]). When
/// `offer` is set, leaving with `p` answers with that pipeline's text, for
/// the caller to put in place of the stage that opened the inspector; any
/// other way out answers `None`.
pub fn run_table_inspector(
    items: Vec<Val>,
    title: &str,
    theme: &Theme,
    offer: bool,
) -> Result<Option<String>, String> {
    if items.is_empty() || !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return Ok(None);
    }

    let _guard = FullscreenTerminalGuard::enter(false)
        .map_err(|e| format!("inspector: failed to enter raw terminal mode: {e}"))?;

    let backend = FshellBackend::new(std::io::stdout());
    let mut terminal = ratatui::Terminal::new(backend)
        .map_err(|e| format!("inspector: failed to create terminal backend: {e}"))?;
    let _ = terminal.clear();

    let mut input = UnixEventSource::new();
    let mut state = DataGridState::new();
    let mut search_bar = SearchBarState::new();
    let mut typing: Option<Typing> = None;
    let mut is_viewing_detail = false;
    let mut detail_scroll: usize = 0;
    let mut toast_message: Option<(String, bool, Instant)> = None;
    let mut lens = Lens::default();
    let mut chosen: Option<String> = None;

    let all_columns = DataGrid::extract_columns(&items);

    loop {
        if let Some((_, _, created)) = &toast_message
            && created.elapsed() > Duration::from_secs(3)
        {
            toast_message = None;
        }

        // While a filter is typed, the table shows it as if it were taken.
        let shown = match &typing {
            Some(Typing::Contains(column)) if !search_bar.query.is_empty() => {
                let mut preview = lens.clone();
                let step = Step::Contains {
                    column: column.clone(),
                    text: search_bar.query.clone(),
                };
                if preview.push(step, &all_columns).is_ok() {
                    preview
                } else {
                    lens.clone()
                }
            }
            _ => lens.clone(),
        };
        let columns = shown.columns(&all_columns);
        let rows = shown.rows(&items);
        let total_rows = rows.len();
        state.clamp(total_rows, columns.len());
        let active_column = columns.get(state.active_column_idx).cloned();
        let pipeline_text = shown.text(&all_columns);

        let draw_res = terminal.draw(|f| {
            let size = f.area();
            if size.width < 20 || size.height < 7 {
                let msg = Paragraph::new("Terminal too small for inspector")
                    .style(theme::error_style(theme));
                f.render_widget(msg, size);
                return;
            }

            let title_text = format!(" Table Inspector [{title}] ");
            let count_info = format!(" {total_rows} of {} items ", items.len());
            let outer_block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(theme::muted_style(theme))
                .title(Span::styled(title_text, theme::title_style(theme)))
                .title(
                    Line::from(Span::styled(count_info, theme::muted_style(theme))).right_aligned(),
                );
            f.render_widget(outer_block, size);

            let inner = Rect::new(
                size.x.saturating_add(1),
                size.y.saturating_add(1),
                size.width.saturating_sub(2),
                size.height.saturating_sub(2),
            );
            // The table, the selected record, the pipeline, and the keys.
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(3),
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);
            let (table_area, preview_area, pipeline_area, footer_area) =
                (chunks[0], chunks[1], chunks[2], chunks[3]);

            let grid = DataGrid {
                items: &items,
                rows: &rows,
                columns: &columns,
                sort: shown.sort(),
                theme,
                state: &mut state,
            };
            grid.render(table_area, f.buffer_mut());

            let sel_idx = state.selected();
            let preview_text = match rows.get(sel_idx) {
                Some(&index) => format!(
                    "Record {} of {total_rows}: {}",
                    sel_idx + 1,
                    format_val_compact_preview(&items[index], preview_area.width as usize)
                ),
                None => format!("Record 0 of {total_rows}"),
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("─ ", theme::muted_style(theme)),
                    Span::styled(preview_text, theme::foreground_style(theme)),
                ])),
                preview_area,
            );

            let pipeline_line = match &pipeline_text {
                Some(text) => Line::from(vec![
                    Span::styled("| ", theme::keyword_style(theme)),
                    Span::styled(text.clone(), theme::foreground_style(theme)),
                ]),
                None => Line::from(Span::styled(
                    "the pipeline you build appears here",
                    theme::muted_style(theme),
                )),
            };
            f.render_widget(Paragraph::new(pipeline_line), pipeline_area);

            if let Some(Typing::Contains(column)) = &typing {
                let prompt = format!("{column} contains: ");
                let prompt_width = prompt.width() as u16;
                let line = Line::from(vec![
                    Span::styled(prompt, theme::keyword_style(theme)),
                    Span::styled(search_bar.query.clone(), theme::foreground_style(theme)),
                ]);
                f.render_widget(Paragraph::new(line), footer_area);
                f.set_cursor_position((
                    (footer_area.x + prompt_width + search_bar.cursor as u16)
                        .min(footer_area.right().saturating_sub(1)),
                    footer_area.y,
                ));
            } else if let Some((message, ok, _)) = &toast_message {
                let (glyph, style) = if *ok {
                    ("✔ ", theme::ok_style(theme))
                } else {
                    ("✘ ", theme::error_style(theme))
                };
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(glyph, style),
                        Span::styled(message.as_str(), theme::title_style(theme)),
                    ])),
                    footer_area,
                );
            } else {
                let mut spans = Vec::new();
                for (key, action) in [
                    ("s", "sort"),
                    ("/", "contains"),
                    ("=", "equals"),
                    ("x", "hide"),
                    ("u", "undo"),
                    ("p", "to prompt"),
                    ("Enter", "detail"),
                    ("e", "export"),
                    ("q", "quit"),
                ]
                .into_iter()
                .filter(|(key, _)| offer || *key != "p")
                {
                    spans.push(Span::styled(key, theme::keyword_style(theme)));
                    spans.push(Span::styled(
                        format!(" {action}  "),
                        theme::muted_style(theme),
                    ));
                }
                f.render_widget(Paragraph::new(Line::from(spans)), footer_area);
            }

            if is_viewing_detail && let Some(&row_idx) = rows.get(sel_idx) {
                let sel_val = &items[row_idx];
                let dialog_area = modal_dialog::centered_percent(75, 70, size);
                let modal_area = modal_dialog::render_modal_frame(
                    dialog_area,
                    f.buffer_mut(),
                    theme,
                    &format!(
                        "Record Detail ({}/{}) — Esc/Enter to close",
                        sel_idx + 1,
                        total_rows
                    ),
                );
                let visible_lines: Vec<Line> = format_record_detail(sel_val, theme)
                    .into_iter()
                    .skip(detail_scroll)
                    .take(modal_area.height as usize)
                    .collect();
                f.render_widget(Paragraph::new(visible_lines), modal_area);
            }
        });
        if draw_res.is_err() {
            break;
        }

        let mut refuse = |result: Result<(), Refusal>| {
            if let Err(refusal) = result {
                toast_message = Some((refusal.to_string(), false, Instant::now()));
            }
        };

        match input.poll(Duration::from_millis(50)) {
            Ok(InputPoll::Event(InputEvent::Key(key_event))) => {
                if is_viewing_detail {
                    match key_event.key {
                        Key::Escape | Key::Character('q') | Key::Enter => {
                            is_viewing_detail = false;
                            detail_scroll = 0;
                        }
                        Key::Character('j') | Key::Down => detail_scroll += 1,
                        Key::Character('k') | Key::Up => {
                            detail_scroll = detail_scroll.saturating_sub(1);
                        }
                        Key::PageDown => detail_scroll = detail_scroll.saturating_add(10),
                        Key::PageUp => detail_scroll = detail_scroll.saturating_sub(10),
                        Key::Character('d') if key_event.modifiers.contains(Modifiers::CONTROL) => {
                            detail_scroll = detail_scroll.saturating_add(10);
                        }
                        Key::Character('u') if key_event.modifiers.contains(Modifiers::CONTROL) => {
                            detail_scroll = detail_scroll.saturating_sub(10);
                        }
                        _ => {}
                    }
                    continue;
                }

                if let Some(Typing::Contains(column)) = &typing {
                    match key_event.key {
                        Key::Escape => {
                            typing = None;
                            search_bar.clear();
                        }
                        Key::Enter => {
                            if !search_bar.query.is_empty() {
                                let step = Step::Contains {
                                    column: column.clone(),
                                    text: search_bar.query.clone(),
                                };
                                refuse(lens.push(step, &all_columns));
                            }
                            typing = None;
                            search_bar.clear();
                        }
                        _ => {
                            search_bar.handle_key(&key_event);
                        }
                    }
                    continue;
                }

                match key_event.key {
                    Key::Character('q') | Key::Escape => break,
                    Key::Character('c') if key_event.modifiers.contains(Modifiers::CONTROL) => {
                        break;
                    }
                    Key::Character('p') if offer => {
                        chosen = lens.text(&all_columns);
                        break;
                    }
                    Key::Character('j') | Key::Down => state.select_next(total_rows),
                    Key::Character('k') | Key::Up => state.select_prev(total_rows),
                    Key::PageDown => state.page_down(total_rows, 10),
                    Key::PageUp => state.page_up(10),
                    Key::Character('d') if key_event.modifiers.contains(Modifiers::CONTROL) => {
                        state.page_down(total_rows, 10);
                    }
                    Key::Character('u') if key_event.modifiers.contains(Modifiers::CONTROL) => {
                        state.page_up(10);
                    }
                    Key::Home | Key::Character('g') => state.table_state.select(Some(0)),
                    Key::End | Key::Character('G') => {
                        if total_rows > 0 {
                            state.table_state.select(Some(total_rows - 1));
                        }
                    }
                    Key::Character('l') | Key::Right => state.next_column(columns.len()),
                    Key::Character('h') | Key::Left => state.prev_column(columns.len()),
                    Key::Character('s') => {
                        if let Some(column) = &active_column {
                            refuse(lens.sort_by(column, &all_columns));
                        }
                    }
                    Key::Character('/') => {
                        if let Some(column) = &active_column {
                            typing = Some(Typing::Contains(column.clone()));
                        }
                    }
                    Key::Character('=') => {
                        if let (Some(column), Some(&index)) =
                            (&active_column, rows.get(state.selected()))
                        {
                            let value = match &items[index] {
                                Val::Map(map) => {
                                    map.get(&ustr::ustr(column)).cloned().unwrap_or(Val::Null)
                                }
                                other => other.clone(),
                            };
                            let step = Step::Equals {
                                column: column.clone(),
                                value,
                            };
                            refuse(lens.push(step, &all_columns));
                        }
                    }
                    Key::Character('x') => {
                        if let Some(column) = &active_column {
                            if columns.len() > 1 {
                                let step = Step::Hide {
                                    column: column.clone(),
                                };
                                refuse(lens.push(step, &all_columns));
                            } else {
                                toast_message =
                                    Some(("the last column stays".into(), false, Instant::now()));
                            }
                        }
                    }
                    Key::Character('u') => {
                        if !lens.undo() {
                            toast_message = Some(("nothing to undo".into(), false, Instant::now()));
                        }
                    }
                    Key::Enter => {
                        if total_rows > 0 {
                            is_viewing_detail = true;
                            detail_scroll = 0;
                        }
                    }
                    Key::Character('e') => {
                        let export_items: Vec<&Val> = rows.iter().map(|&idx| &items[idx]).collect();
                        toast_message = Some(match export_to_json(&export_items) {
                            Ok((count, path)) => (
                                format!("Exported {count} records to {}", path.display()),
                                true,
                                Instant::now(),
                            ),
                            Err(e) => (format!("Export failed: {e}"), false, Instant::now()),
                        });
                    }
                    _ => {}
                }
            }
            Ok(InputPoll::Event(InputEvent::Paste(text))) => {
                if typing.is_some() {
                    search_bar.query.push_str(&text);
                    search_bar.cursor = search_bar.query.chars().count();
                }
            }
            Ok(InputPoll::Event(_)) | Ok(InputPoll::Timeout) => {}
            Ok(InputPoll::Closed) | Err(_) => break,
        }
    }

    let _ = terminal.clear();
    Ok(chosen)
}

fn format_val_compact_preview(val: &Val, max_width: usize) -> String {
    match val {
        Val::Map(map) => {
            let mut parts = Vec::new();
            for (k, v) in map {
                parts.push(format!("{}: {}", k.as_str(), v.to_text()));
            }
            let full = format!("{{ {} }}", parts.join(", "));
            if full.width() > max_width {
                let mut truncated = String::new();
                let mut w = 0;
                for c in full.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(1);
                    if w + cw + 3 > max_width {
                        break;
                    }
                    truncated.push(c);
                    w += cw;
                }
                truncated.push_str("...");
                truncated
            } else {
                full
            }
        }
        other => other.to_text(),
    }
}

fn format_record_detail<'a>(val: &'a Val, theme: &'a Theme) -> Vec<Line<'a>> {
    let mut lines = Vec::new();

    match val {
        Val::Map(map) => {
            for (k, v) in map {
                let key_span =
                    Span::styled(format!("{:<20}", k.as_str()), theme::keyword_style(theme));

                let (type_name, value_str) = match v {
                    Val::Null => ("null", "null".to_string()),
                    Val::Bool(b) => ("bool", b.to_string()),
                    Val::Int(i) => ("int", i.to_string()),
                    Val::Float(f) => ("float", format!("{f}")),
                    Val::String(s) => ("string", format!("\"{s}\"")),
                    Val::DateTime(dt) => ("datetime", dt.to_rfc3339()),
                    Val::List(l) => ("list", format!("[{} items]", l.len())),
                    Val::Map(m) => ("map", format!("{{{} fields}}", m.len())),
                    Val::Blob(b) => ("blob", format!("<{} bytes>", b.len())),
                    other => ("any", format!("{other:?}")),
                };

                let type_span =
                    Span::styled(format!("[{type_name:<8}] "), theme::muted_style(theme));

                let val_span = Span::styled(value_str, theme::foreground_style(theme));

                lines.push(Line::from(vec![key_span, type_span, val_span]));

                // If nested Map or List, indent child items
                if let Val::Map(nested_map) = v {
                    for (nk, nv) in nested_map {
                        lines.push(Line::from(vec![
                            Span::raw("    "),
                            Span::styled(format!("{}: ", nk.as_str()), theme::title_style(theme)),
                            Span::styled(nv.to_text(), theme::muted_style(theme)),
                        ]));
                    }
                } else if let Val::List(nested_list) = v {
                    for (idx, item) in nested_list.iter().take(10).enumerate() {
                        lines.push(Line::from(vec![
                            Span::raw("    "),
                            Span::styled(format!("[{idx}]: "), theme::title_style(theme)),
                            Span::styled(item.to_text(), theme::muted_style(theme)),
                        ]));
                    }
                    if nested_list.len() > 10 {
                        lines.push(Line::from(vec![
                            Span::raw("    "),
                            Span::styled(
                                format!("... and {} more items", nested_list.len() - 10),
                                theme::muted_style(theme),
                            ),
                        ]));
                    }
                }
            }
        }
        other => {
            lines.push(Line::from(Span::styled(
                other.to_text(),
                theme::foreground_style(theme),
            )));
        }
    }

    lines
}

/// Write the records as a JSON array to a new file in the temporary
/// directory, created under a name no one else holds.
fn export_to_json(items: &[&Val]) -> Result<(usize, std::path::PathBuf), String> {
    use std::io::Write;
    let json_items: Vec<serde_json::Value> = items
        .iter()
        .filter_map(|item| serde_json::to_value(item).ok())
        .collect();
    let json_text = serde_json::to_string_pretty(&json_items)
        .map_err(|e| format!("serialization error: {e}"))?;
    let mut file = tempfile::Builder::new()
        .prefix("fshell-export-")
        .suffix(".json")
        .tempfile()
        .map_err(|e| format!("failed to create file: {e}"))?;
    file.write_all(json_text.as_bytes())
        .map_err(|e| format!("write error: {e}"))?;
    let (_, path) = file
        .keep()
        .map_err(|e| format!("failed to keep file: {e}"))?;
    Ok((json_items.len(), path))
}
