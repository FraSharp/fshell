// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::expr::Expr;
use crate::word::Word;
use fshell_core::Span;
use serde::{Deserialize, Serialize};

/// One redirection on a statement or a pipeline stage.
///
/// A redirection always has a span. Where the source parser recorded none, the
/// span is detached and [`Redir::span_note`] says why, so a diagnostic never
/// points at a location it does not have. A deserialized redirection's span is
/// detached whatever it was: a range's source file does not travel with it, so
/// whoever owns the deserialized program reattaches it by range. A note
/// distinguishes the two cases — a located redirection comes back with none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Redir {
    /// The descriptor the redirection acts on; `None` means its kind's
    /// default. The source parser keeps descriptors as 32-bit integers, and
    /// bash accepts descriptors beyond a byte (`exec 999>file`).
    pub fd: Option<i32>,
    pub kind: RedirKind,
    pub span: Span,
    span_note: Option<String>,
}

impl Redir {
    /// A redirection whose source location is known. A detached span is
    /// refused: a lowerer that cannot locate a redirection says so with
    /// [`Redir::without_source`].
    pub fn located(fd: Option<i32>, kind: RedirKind, span: Span) -> Option<Self> {
        if span.is_detached() {
            return None;
        }
        Some(Self {
            fd,
            kind,
            span,
            span_note: None,
        })
    }

    /// A redirection whose source parser recorded no span; `note` names the
    /// recovery failure.
    pub fn without_source(fd: Option<i32>, kind: RedirKind, note: impl Into<String>) -> Self {
        Self {
            fd,
            kind,
            span: Span::detached(),
            span_note: Some(note.into()),
        }
    }

    /// Why this redirection has no source location, when it has none.
    pub fn span_note(&self) -> Option<&str> {
        self.span_note.as_deref()
    }
}

/// What a redirection does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RedirKind {
    /// `<`, `>`, `>>`, `>|`, `<>`: open the path on the descriptor. The path
    /// may be a process substitution, as in `> >(tee log)`.
    File { path: Expr, mode: FileMode },
    /// `n>&m`, `n<&m`, `n>&-`, `n>&m-`, `n>&word`: duplicate, move or close a
    /// descriptor, or hand the expanded word the decision.
    Dup {
        direction: DupDirection,
        target: Descriptor,
    },
    /// `&>` and `&>>`: open the path once for both standard output and
    /// standard error. The redirection names no descriptor of its own.
    Both {
        path: Expr,
        /// `&>>`: append.
        append: bool,
    },
    /// `<<`, `<<-`: feed the document as input.
    Heredoc {
        /// The delimiter as written: quote removal yields the terminator, and
        /// a quoted part is what makes the content literal.
        delimiter: Word,
        /// The document as written: a body with no expansion is one literal
        /// fragment.
        content: Word,
        /// `<<-`: strip leading tabs from each content line.
        strip_tabs: bool,
        /// The delimiter was quoted, so the content is not expanded.
        quoted: bool,
    },
    /// `<<<`: feed the word as input, followed by a newline.
    HereString(Expr),
}

/// How a file is opened for a redirection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileMode {
    /// `<`.
    Read,
    /// `>`.
    Write,
    /// `>>`.
    Append,
    /// `>|`: write even where `noclobber` forbids truncating an existing
    /// file.
    Clobber,
    /// `<>`: open for reading and writing.
    ReadWrite,
}

/// Which way `<&` and `>&` duplicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DupDirection {
    /// `<&`.
    Input,
    /// `>&`.
    Output,
}

/// Where a descriptor redirection points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Descriptor {
    /// An existing descriptor to duplicate.
    Fd(i32),
    /// `n>&-`: close the descriptor.
    Close,
    /// `n>&m-`: duplicate descriptor m, then close it.
    Move(i32),
    /// `n>&word`: decided after expansion. A number duplicates, a number
    /// followed by `-` moves, a lone `-` closes, and any other text opens a
    /// file in the redirection's direction.
    Dynamic(Word),
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::{SourceFile, SpanRange, Val};
    use std::sync::Arc;

    fn located(offset: usize, len: usize) -> Span {
        Span::new(
            Arc::new(SourceFile::command_line("cat <<< hi")),
            SpanRange::new(offset, len),
        )
    }

    fn here_string() -> RedirKind {
        RedirKind::HereString(Expr::Value(Val::Int(1), located(9, 2)))
    }

    #[test]
    fn a_redirection_without_a_source_records_why() {
        let redir = Redir::without_source(
            None,
            here_string(),
            "brush records no span for a redirection",
        );
        assert!(redir.span.is_detached());
        assert_eq!(
            redir.span_note(),
            Some("brush records no span for a redirection")
        );
    }

    #[test]
    fn a_located_redirection_needs_a_real_span() {
        assert!(Redir::located(None, here_string(), Span::detached()).is_none());

        let redir = Redir::located(Some(0), here_string(), located(4, 5))
            .expect("a redirection with a source location");
        assert_eq!(redir.fd, Some(0));
        assert_eq!(redir.span_note(), None);
        assert_eq!(redir.span, located(4, 5));
    }
}
