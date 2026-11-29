// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX source parses into a brush AST, and a failure names the construct
//! that stopped it: a prefix that ends before a compound command closes must
//! say which keyword is missing and point at the keyword that opened it.
//! Shells that only say "unexpected end of file" leave the writer to find the
//! missing `done` themselves.

use fshell_engine::EngineError;
use fshell_posix::parse_posix_script;
use std::io;

/// The message a failure reports, its label's byte offset, and its length.
fn failure(source: &str) -> io::Result<(String, usize, usize)> {
    let error = parse_posix_script(source).expect_err("an incomplete script is an error");
    let (message, span) = match error {
        EngineError::PosixSyntax { message, span } => (message, span),
        other => return Err(io::Error::other(format!("{source:?}: {other:?}"))),
    };
    let span = span.ok_or_else(|| io::Error::other(format!("{source:?}: no span")))?;
    Ok((message, span.offset(), span.len()))
}

#[test]
fn an_incomplete_compound_command_names_the_keyword_it_is_missing() -> io::Result<()> {
    for (source, keyword, closer) in [
        ("for i in 1 2 3; do echo $i", "for", "done"),
        ("while true; do echo hi", "while", "done"),
        ("until false; do echo hi", "until", "done"),
        ("if true; then echo hi", "if", "fi"),
        ("case x in a) echo a", "case", "esac"),
    ] {
        let (message, offset, length) = failure(source)?;
        assert!(
            message.contains(&format!("`{keyword}`")),
            "{source}: {message}"
        );
        assert!(
            message.contains(&format!("`{closer}`")),
            "{source}: {message}"
        );
        // The label covers the keyword that opened the construct.
        assert_eq!((offset, length), (0, keyword.len()), "{source}: {message}");
    }
    Ok(())
}

#[test]
fn the_innermost_open_compound_command_is_the_one_reported() -> io::Result<()> {
    for (source, closer) in [
        ("if true; then for i in 1 2; do echo $i", "done"),
        ("case x in a) if true; then echo hi", "fi"),
        ("while read l; do case $l in a) echo a", "esac"),
    ] {
        let (message, _, _) = failure(source)?;
        assert!(
            message.contains(&format!("`{closer}`")),
            "{source}: {message}"
        );
    }
    Ok(())
}

#[test]
fn an_unclosed_delimiter_keeps_the_generic_end_of_input_error() -> io::Result<()> {
    for source in ["echo a &&", "(echo hi"] {
        let (message, offset, _) = failure(source)?;
        assert_eq!(message, "syntax error: unexpected end of file", "{source}");
        assert_eq!(offset, source.len(), "{source}");
    }
    Ok(())
}
