// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Terminal output read back as text: every escape sequence a terminal
//! interprets is set apart from the text around it, whole, so stripping it
//! leaves exactly what the terminal would print.

use fshell_tty::ansi::{Segment, segments, strip};

#[test]
fn each_kind_of_escape_sequence_is_one_segment() {
    let output =
        "a\x1b[1;31mb\x1b]8;;https://x.test/\x1b\\c\x1b]0;title\x07d\x1bPq#0\x1b\\e\x1b(Bf\x1b7g";
    assert_eq!(
        segments(output).collect::<Vec<_>>(),
        vec![
            Segment::Text("a"),
            Segment::Escape("\x1b[1;31m"),
            Segment::Text("b"),
            Segment::Escape("\x1b]8;;https://x.test/\x1b\\"),
            Segment::Text("c"),
            Segment::Escape("\x1b]0;title\x07"),
            Segment::Text("d"),
            Segment::Escape("\x1bPq#0\x1b\\"),
            Segment::Text("e"),
            Segment::Escape("\x1b(B"),
            Segment::Text("f"),
            Segment::Escape("\x1b7"),
            Segment::Text("g"),
        ]
    );
    assert_eq!(strip(output), "abcdefg");
}

/// A malformed sequence ends where its grammar does, so the text after it
/// survives, multibyte characters included.
#[test]
fn a_sequence_ends_at_the_first_byte_its_grammar_does_not_allow() {
    assert_eq!(strip("\x1b[3é"), "é");
    assert_eq!(strip("\x1b]title\x1b[0mtext"), "text");
    assert_eq!(strip("\x1b\x1b[0mtext"), "text");
    assert_eq!(strip("\x1bé"), "é");
}

#[test]
fn a_sequence_cut_off_by_the_end_of_the_output_runs_to_its_end() {
    assert_eq!(strip("text\x1b[38;5"), "text");
    assert_eq!(strip("text\x1b]8;;https://x.test/"), "text");
    assert_eq!(strip("text\x1b"), "text");
    assert_eq!(segments("").next(), None);
}
