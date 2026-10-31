// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The editor's one model of how wide text is on screen.
//!
//! The terminal backend draws each grapheme cluster with its string width,
//! so the cursor, horizontal scrolling and the renderer must all measure by
//! cluster too: `❤️` is two columns and `👨‍👩‍👧` is two, not six. A tab is
//! shown as one space, which is how the editor draws it.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Columns one grapheme cluster occupies.
pub(crate) fn grapheme_width(grapheme: &str) -> usize {
    if grapheme == "\t" {
        1
    } else {
        grapheme.width()
    }
}

/// Columns `text` occupies.
pub(crate) fn text_width(text: &str) -> usize {
    text.graphemes(true).map(grapheme_width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_and_tabs_measure_as_drawn() {
        assert_eq!(text_width("a\tb"), 3);
        assert_eq!(text_width("👨\u{200d}👩\u{200d}👧"), 2);
        assert_eq!(text_width("❤\u{fe0f}"), 2);
        assert_eq!(text_width("cafe\u{301}"), 4);
        assert_eq!(text_width("日本"), 4);
    }
}
