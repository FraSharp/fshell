// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Nested syntax errors become typed lowering errors instead of panics.

use fshell_posix::lower::LowerError;

use super::support::{lower_error, span_of};

#[test]
fn command_substitution_syntax_errors_are_typed() {
    for (source, span_text) in [("echo $(if)", "$(if)"), ("echo `case`", "`case`")] {
        let error = lower_error(source);
        assert!(
            matches!(error, LowerError::Syntax { .. }),
            "wrong LowerError for {source}: {error:?}"
        );
        assert_eq!(error.span(), &span_of(source, span_text), "{source}");
        assert!(!error.message().is_empty(), "{source}");
    }
}

#[test]
fn an_unterminated_here_document_expansion_is_a_typed_error() {
    let source = "cat <<EOF\nhello $(if\nEOF\n";
    let error = lower_error(source);
    assert!(
        matches!(error, LowerError::Syntax { .. }),
        "wrong LowerError: {error:?}"
    );
    assert_eq!(error.span(), &span_of(source, "hello $(if\n"));
    assert!(!error.message().is_empty());
}
