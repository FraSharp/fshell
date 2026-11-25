// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Layout primitives shared by the two tables the shell draws from records:
//! the record table it presents a person and the text the `@table` operator
//! serializes.
//!
//! What they share is here: a table row is one terminal line, every cell is
//! reduced to a single line ([`cell_text`]) and measured in display columns
//! ([`width`]), text is cut to its column ending in [`ELLIPSIS`] ([`truncate`]),
//! and the columns are fitted to the width the table may occupy
//! ([`fit_columns`]) — the widest giving way first down to a floor, then the
//! rightmost columns dropped with [`ELLIPSIS`] standing in for them.
//!
//! They differ in everything the primitives do not decide. `@table` is a
//! serialization operator: its header is the field's name, each cell the
//! value's own text whatever the field holds, its frame is `|` on every line,
//! and it is neither coloured nor captioned. The presented record table writes
//! each cell the way the field's kind says, in a box, a ruled table or the
//! stacked values of a record too wide for its terminal, coloured and closed by
//! the caption of what it lists. See `docs/PIPELINES.md`.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What a cell shows when its text is cut short, and what stands in for the
/// columns that do not fit at all.
pub const ELLIPSIS: char = '…';

/// The narrowest a column is shrunk before columns start being dropped,
/// unless its widest cell is narrower still.
const FLOOR: usize = 10;

/// `text` as one line: every run of whitespace or control characters becomes
/// one space, so a multi-line value cannot break its row and an escape
/// sequence cannot move the cursor.
pub fn cell_text(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The display width of `text`.
pub fn width(text: &str) -> usize {
    text.width()
}

/// `text` cut to at most `width` display columns, ending in [`ELLIPSIS`] when
/// anything was cut.
pub fn truncate(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push(ELLIPSIS);
    }
    out
}

/// The widths of the columns to show, given each column's natural width
/// (its widest cell or header), the columns available and the gap between
/// columns.
///
/// The widest columns give way first, down to a floor; if the floors alone
/// do not fit, columns are dropped from the right and the caller shows one
/// [`ELLIPSIS`] column in their place, which the budget already accounts for.
/// The result holds one width per column kept.
pub fn fit_columns(
    natural: &[usize],
    headers: &[usize],
    available: usize,
    gap: usize,
) -> Vec<usize> {
    let floor: Vec<usize> = natural
        .iter()
        .zip(headers)
        .map(|(&natural, &header)| natural.min(header.max(FLOOR)))
        .collect();
    let used =
        |widths: &[usize]| widths.iter().sum::<usize>() + gap * widths.len().saturating_sub(1);
    let marker = |kept: usize| if kept < natural.len() { gap + 1 } else { 0 };

    let mut kept = natural.len();
    while kept > 1 && used(&floor[..kept]) + marker(kept) > available {
        kept -= 1;
    }
    let budget = available.saturating_sub(marker(kept));
    let mut widths = natural[..kept].to_vec();
    // A lone column still fits the budget, header floor or not.
    let floor_of = |column: usize| if kept == 1 { 1 } else { floor[column] };

    let mut excess = used(&widths).saturating_sub(budget);
    while excess > 0 {
        let Some(widest) = (0..kept)
            .filter(|&column| widths[column] > floor_of(column))
            .max_by_key(|&column| widths[column])
        else {
            break;
        };
        let runner_up = (0..kept)
            .filter(|&column| column != widest)
            .map(|column| widths[column])
            .max()
            .unwrap_or(0);
        // Shrink to the runner-up in one step, so equally wide columns then
        // shrink together and the loop runs per column, not per character.
        let step = (widths[widest] - floor_of(widest))
            .min(excess)
            .min(widths[widest].saturating_sub(runner_up).max(1));
        widths[widest] -= step;
        excess -= step;
    }
    widths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::render_table;
    use fshell_core::{FxIndexMap, Val};
    use ustr::ustr;

    fn record(fields: &[(&str, Val)]) -> Val {
        let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        for (name, value) in fields {
            map.insert(ustr(name), value.clone());
        }
        Val::Map(map)
    }

    #[test]
    fn a_cell_is_one_line_without_control_characters() {
        assert_eq!(
            cell_text("subject\n\nbody line\twith tab"),
            "subject body line with tab"
        );
        assert_eq!(cell_text("\x1b[31mred\x1b[0m"), "[31mred [0m");
        assert_eq!(cell_text("  padded  "), "padded");
    }

    #[test]
    fn truncation_counts_display_columns() {
        assert_eq!(truncate("hello", 5), "hello");
        assert_eq!(truncate("hello world", 5), "hell…");
        assert_eq!(truncate("日本語です", 5), "日本…");
        assert_eq!(width(&truncate("日本語です", 5)), 5);
        assert_eq!(truncate("hello", 1), "…");
    }

    #[test]
    fn columns_that_fit_keep_their_natural_width() {
        assert_eq!(fit_columns(&[4, 7, 3], &[4, 4, 3], 80, 2), vec![4, 7, 3]);
    }

    #[test]
    fn the_widest_column_gives_way_first() {
        // 7 + 2 + 400 must become 60: only the long column shrinks.
        assert_eq!(fit_columns(&[7, 400], &[5, 7], 60, 2), vec![7, 51]);
        // Two long columns end equally wide.
        assert_eq!(fit_columns(&[100, 300], &[3, 3], 62, 2), vec![30, 30]);
    }

    #[test]
    fn columns_beyond_the_floors_are_dropped_with_room_for_a_marker() {
        let widths = fit_columns(&[40, 40, 40, 40], &[3, 3, 3, 3], 30, 2);
        // 13 + gap + 12 + gap + "…" fill the 30 columns exactly.
        assert_eq!(widths, vec![13, 12]);
    }

    #[test]
    fn a_lone_column_shrinks_below_its_floor() {
        assert_eq!(fit_columns(&[40], &[20], 8, 2), vec![8]);
    }

    #[test]
    fn an_unbounded_table_keeps_every_cell_whole() {
        let cell = "x".repeat(200);
        let items = vec![record(&[
            ("name", Val::String(cell.clone())),
            ("size", Val::Int(1)),
        ])];

        let table = render_table(&items, None);

        assert_eq!(
            table,
            format!(
                "| {header:<width$} | size |\n|{rule}|{size_rule}|\n| {cell} | 1    |\n",
                header = "name",
                width = cell.len(),
                rule = "-".repeat(cell.len() + 2),
                size_rule = "-".repeat(6),
                cell = cell,
            )
        );
        assert!(!table.contains(ELLIPSIS));
    }

    #[test]
    fn a_terminal_bound_truncates_cells_and_marks_the_columns_it_drops() {
        let cell = "x".repeat(40);
        let items = vec![record(&[
            ("a", Val::String(cell.clone())),
            ("b", Val::String(cell.clone())),
            ("c", Val::String(cell)),
        ])];

        let table = render_table(&items, Some(20));
        let cut = format!("{}{ELLIPSIS}", "x".repeat(11));

        assert_eq!(
            table,
            format!(
                "| {header:<width$} | {ELLIPSIS} |\n|{rule}|---|\n| {cut} | {ELLIPSIS} |\n",
                header = "a",
                width = 12,
                rule = "-".repeat(14),
                cut = cut,
            )
        );
    }

    #[test]
    fn an_empty_stream_has_no_table() {
        assert_eq!(render_table(&[], None), "(no results)");
        assert_eq!(render_table(&[], Some(20)), "(no results)");
    }
}
