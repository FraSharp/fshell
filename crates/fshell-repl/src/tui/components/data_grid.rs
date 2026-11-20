// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A scrolling table of records: the rows and columns it is given, with a
//! selected row and an active column.
//!
//! Which rows and columns those are, and in what order, is decided by its
//! owner; the grid only draws them.

use crate::tui::theme;
use fshell_core::Val;
use fshell_core::theme::Theme;
use fshell_hash::FxHashSet;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Style;
use ratatui::widgets::{Cell, Row, Table, TableState};
use unicode_width::UnicodeWidthStr;
use ustr::ustr;

/// The selection and the active column.
#[derive(Debug, Clone, Default)]
pub struct DataGridState {
    pub table_state: TableState,
    pub active_column_idx: usize,
}

impl DataGridState {
    pub fn new() -> Self {
        let mut state = Self::default();
        state.table_state.select(Some(0));
        state
    }

    pub fn selected(&self) -> usize {
        self.table_state.selected().unwrap_or(0)
    }

    /// Keep the selection and the active column inside a table of this size.
    pub fn clamp(&mut self, total_rows: usize, total_cols: usize) {
        self.table_state.select(match total_rows {
            0 => None,
            n => Some(self.selected().min(n - 1)),
        });
        self.active_column_idx = self.active_column_idx.min(total_cols.saturating_sub(1));
    }

    pub fn select_next(&mut self, total_rows: usize) {
        if total_rows == 0 {
            self.table_state.select(None);
            return;
        }
        let current = self.selected();
        self.table_state.select(Some(if current + 1 < total_rows {
            current + 1
        } else {
            0
        }));
    }

    pub fn select_prev(&mut self, total_rows: usize) {
        if total_rows == 0 {
            self.table_state.select(None);
            return;
        }
        let current = self.selected();
        self.table_state.select(Some(if current > 0 {
            current - 1
        } else {
            total_rows - 1
        }));
    }

    pub fn page_down(&mut self, total_rows: usize, page: usize) {
        if total_rows == 0 {
            return;
        }
        let next = (self.selected() + page).min(total_rows - 1);
        self.table_state.select(Some(next));
    }

    pub fn page_up(&mut self, page: usize) {
        self.table_state
            .select(Some(self.selected().saturating_sub(page)));
    }

    pub fn next_column(&mut self, total_cols: usize) {
        self.active_column_idx = if self.active_column_idx + 1 < total_cols {
            self.active_column_idx + 1
        } else {
            0
        };
    }

    pub fn prev_column(&mut self, total_cols: usize) {
        self.active_column_idx = if self.active_column_idx > 0 {
            self.active_column_idx - 1
        } else {
            total_cols.saturating_sub(1)
        };
    }
}

/// The table: `rows` index `items`, and `columns` name the fields shown.
pub struct DataGrid<'a> {
    pub items: &'a [Val],
    pub rows: &'a [usize],
    pub columns: &'a [String],
    /// The column the rows are sorted by, and whether descending.
    pub sort: Option<(&'a str, bool)>,
    pub theme: &'a Theme,
    pub state: &'a mut DataGridState,
}

impl<'a> DataGrid<'a> {
    /// Every field name the records carry, in the order first seen.
    pub fn extract_columns(items: &[Val]) -> Vec<String> {
        let mut keys = Vec::new();
        let mut seen = FxHashSet::default();
        for item in items {
            if let Val::Map(map) = item {
                for key in map.keys() {
                    if seen.insert(key.as_str()) {
                        keys.push(key.to_string());
                    }
                }
            }
        }
        keys
    }

    pub fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 10 || area.height < 3 || self.columns.is_empty() {
            return;
        }
        self.state.clamp(self.rows.len(), self.columns.len());

        // Widths and alignment from the first rows shown.
        let mut widths: Vec<usize> = self.columns.iter().map(|c| c.width().max(6)).collect();
        let mut is_numeric = vec![true; self.columns.len()];
        for &index in self.rows.iter().take(100) {
            for (i, column) in self.columns.iter().enumerate() {
                match cell(&self.items[index], column) {
                    Some(value) => {
                        widths[i] = widths[i].max(value.to_text().width().min(60));
                        if !matches!(value, Val::Int(_) | Val::Float(_)) {
                            is_numeric[i] = false;
                        }
                    }
                    None => is_numeric[i] = false,
                }
            }
        }

        let header_cells = self.columns.iter().enumerate().map(|(idx, column)| {
            let indicator = match self.sort {
                Some((sorted, descending)) if sorted == column => {
                    if descending {
                        " ▼"
                    } else {
                        " ▲"
                    }
                }
                _ => "",
            };
            let base_style = theme::title_style(self.theme);
            let style = if idx == self.state.active_column_idx {
                base_style.add_modifier(
                    ratatui::style::Modifier::UNDERLINED | ratatui::style::Modifier::BOLD,
                )
            } else {
                base_style
            };
            Cell::from(format!("{column}{indicator}")).style(style)
        });
        let header = Row::new(header_cells)
            .style(theme::title_style(self.theme))
            .bottom_margin(1);

        let selected = self.state.table_state.selected();
        let row_items: Vec<Row> = self
            .rows
            .iter()
            .enumerate()
            .map(|(position, &index)| {
                let cells: Vec<Cell> = self
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(c_idx, column)| {
                        let text = cell(&self.items[index], column)
                            .map(Val::to_text)
                            .unwrap_or_else(|| "—".to_string());
                        if is_numeric[c_idx] {
                            let pad = widths[c_idx].saturating_sub(text.width());
                            Cell::from(format!("{}{text}", " ".repeat(pad)))
                        } else {
                            Cell::from(text)
                        }
                    })
                    .collect();
                let style = if selected == Some(position) {
                    theme::selected_style(self.theme)
                } else {
                    Style::default()
                };
                Row::new(cells).style(style)
            })
            .collect();

        let constraints: Vec<Constraint> = widths
            .iter()
            .map(|w| Constraint::Length((*w as u16) + 2))
            .collect();
        let table = Table::new(row_items, constraints)
            .header(header)
            .row_highlight_style(theme::selected_style(self.theme))
            .highlight_symbol("❯ ");
        ratatui::widgets::StatefulWidget::render(table, area, buf, &mut self.state.table_state);
    }
}

fn cell<'v>(item: &'v Val, column: &str) -> Option<&'v Val> {
    match item {
        Val::Map(map) => map.get(&ustr(column)),
        _ => None,
    }
}
