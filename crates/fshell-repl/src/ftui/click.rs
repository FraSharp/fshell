// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What a click on the inline prompt points at.
//!
//! The prompt never enables mouse reporting. It marks itself with
//! `ansi::PROMPT_START`, and a terminal that supports the mark reports a click
//! on the prompt as a left-button press. The backend resolves the click to a
//! cell of the surface, and the targets the last frame recorded resolve that
//! cell to what was drawn there.

use ratatui::layout::{Margin, Position, Rect};

/// Where the command line was drawn and how it was wrapped.
pub(crate) struct InputLayout {
    pub area: Rect,
    /// Layout rows scrolled out above `area`.
    pub scroll: usize,
    /// Rows before the first line of a multi-line command: its header and
    /// right prompt.
    pub header_rows: usize,
    /// Columns before every row's text: a multi-line command's gutter.
    pub gutter: usize,
    /// Columns the left prompt takes at the start of a single-line command,
    /// which wraps with its prompt.
    pub prompt_width: usize,
    /// Each line's wrapped row starts, as `render::wrap_row_starts` gives them.
    pub row_starts: Vec<Vec<usize>>,
}

impl InputLayout {
    /// The `(line, column)` of the command line's text drawn at `at`. A click
    /// on the prompt or the gutter is the start of its row's text, and one
    /// past a row's text is the row's end.
    fn hit(&self, at: Position) -> Option<(usize, usize)> {
        if !self.area.contains(at) {
            return None;
        }
        let row = usize::from(at.y - self.area.y) + self.scroll;
        let mut row = row.checked_sub(self.header_rows)?;
        let x = usize::from(at.x - self.area.x).saturating_sub(self.gutter);
        for (line, starts) in self.row_starts.iter().enumerate() {
            if let Some(&start) = starts.get(row) {
                let column = match starts.get(row + 1) {
                    Some(&next) => (start + x).min(next.saturating_sub(1)),
                    None => start + x,
                };
                return Some((line, column.saturating_sub(self.prompt_width)));
            }
            row -= starts.len();
        }
        None
    }
}

/// What a click selected.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Click {
    /// A position in the command line.
    Input { line: usize, column: usize },
    /// A cell of the completion menu drawn in `area`, scrolled by `scroll`.
    Completion {
        area: Rect,
        scroll: usize,
        at: Position,
    },
    /// The history list's entry at this index.
    History(usize),
}

/// The parts of the last frame that respond to a click.
#[derive(Default)]
pub(crate) struct ClickTargets {
    pub input: Option<InputLayout>,
    /// The completion menu's area and scroll offset.
    pub completions: Option<(Rect, usize)>,
    /// The history list's bordered area and scroll offset.
    pub history: Option<(Rect, usize)>,
}

impl ClickTargets {
    pub(crate) fn hit(&self, at: Position) -> Option<Click> {
        if let Some((area, scroll)) = self.completions
            && area.contains(at)
        {
            return Some(Click::Completion { area, scroll, at });
        }
        if let Some((area, scroll)) = self.history {
            let rows = area.inner(Margin::new(1, 1));
            return rows
                .contains(at)
                .then(|| Click::History(scroll + usize::from(at.y - rows.y)));
        }
        let (line, column) = self.input.as_ref()?.hit(at)?;
        Some(Click::Input { line, column })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single_line(row_starts: Vec<usize>) -> InputLayout {
        InputLayout {
            area: Rect::new(0, 0, 10, 3),
            scroll: 0,
            header_rows: 0,
            gutter: 0,
            prompt_width: 2,
            row_starts: vec![row_starts],
        }
    }

    fn input_at(targets: &ClickTargets, x: u16, y: u16) -> Option<(usize, usize)> {
        match targets.hit(Position::new(x, y)) {
            Some(Click::Input { line, column }) => Some((line, column)),
            _ => None,
        }
    }

    #[test]
    fn a_single_line_command_wraps_with_its_prompt() {
        // "$ " then 14 columns of text, wrapped at 10: rows start at 0 and 10.
        let targets = ClickTargets {
            input: Some(single_line(vec![0, 10])),
            ..ClickTargets::default()
        };
        assert_eq!(input_at(&targets, 2, 0), Some((0, 0)));
        assert_eq!(input_at(&targets, 9, 0), Some((0, 7)));
        assert_eq!(input_at(&targets, 3, 1), Some((0, 11)));
        // The prompt is the start of the text.
        assert_eq!(input_at(&targets, 0, 0), Some((0, 0)));
        // Below the last row is not the command line.
        assert_eq!(input_at(&targets, 0, 2), None);
    }

    #[test]
    fn a_click_past_a_wrapped_row_stays_on_that_row() {
        // A wide character that did not fit left the first row one short.
        let targets = ClickTargets {
            input: Some(single_line(vec![0, 9])),
            ..ClickTargets::default()
        };
        assert_eq!(input_at(&targets, 9, 0), Some((0, 6)));
    }

    #[test]
    fn a_multi_line_command_skips_its_header_and_gutter() {
        let targets = ClickTargets {
            input: Some(InputLayout {
                area: Rect::new(0, 2, 20, 5),
                scroll: 1,
                header_rows: 1,
                gutter: 6,
                prompt_width: 0,
                row_starts: vec![vec![0], vec![0, 14], vec![0]],
            }),
            ..ClickTargets::default()
        };
        // Area row 0 is layout row 1 once one row is scrolled out: line one.
        assert_eq!(input_at(&targets, 8, 2), Some((0, 2)));
        assert_eq!(input_at(&targets, 6, 3), Some((1, 0)));
        assert_eq!(input_at(&targets, 7, 4), Some((1, 15)));
        // The gutter is the start of the row's text.
        assert_eq!(input_at(&targets, 1, 5), Some((2, 0)));
        // The footer follows the last line.
        assert_eq!(input_at(&targets, 6, 6), None);
    }

    #[test]
    fn the_header_of_a_multi_line_command_is_not_text() {
        let targets = ClickTargets {
            input: Some(InputLayout {
                area: Rect::new(0, 0, 20, 4),
                scroll: 0,
                header_rows: 1,
                gutter: 6,
                prompt_width: 0,
                row_starts: vec![vec![0], vec![0]],
            }),
            ..ClickTargets::default()
        };
        assert_eq!(input_at(&targets, 8, 0), None);
    }

    #[test]
    fn menus_take_the_clicks_inside_them() {
        let menu = Rect::new(4, 3, 20, 6);
        let targets = ClickTargets {
            input: Some(single_line(vec![0])),
            completions: Some((menu, 3)),
            history: None,
        };
        assert_eq!(
            targets.hit(Position::new(5, 4)),
            Some(Click::Completion {
                area: menu,
                scroll: 3,
                at: Position::new(5, 4)
            })
        );

        let targets = ClickTargets {
            input: Some(single_line(vec![0])),
            completions: None,
            history: Some((Rect::new(0, 1, 30, 6), 7)),
        };
        assert_eq!(targets.hit(Position::new(3, 2)), Some(Click::History(7)));
        assert_eq!(targets.hit(Position::new(3, 5)), Some(Click::History(10)));
        // The list's border is not an entry.
        assert_eq!(targets.hit(Position::new(3, 1)), None);
        assert_eq!(targets.hit(Position::new(3, 6)), None);
    }
}
