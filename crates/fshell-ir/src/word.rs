// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::program::Expr;
use fshell_core::{QuoteKind, Span};
use serde::{Deserialize, Serialize};

/// A word after lowering: its fragments and the semantics its text has when
/// used.
///
/// The properties belong to the word, never to whoever expands it, so the same
/// word behaves identically in either syntax.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    /// The fragments, in source order. Concatenating their expansions is the
    /// word's text.
    pub parts: Vec<WordPart>,
    pub split: SplitMode,
    pub glob: bool,
    pub tilde: TildeMode,
    pub span: Span,
}

impl Word {
    /// A word with native word semantics: no field splitting, no globbing, no
    /// tilde expansion. A lowerer of POSIX surface syntax sets the properties
    /// its source's quoting calls for.
    ///
    /// A word always has text and a source location, so an empty word or a
    /// detached span is refused.
    pub fn new(parts: Vec<WordPart>, span: Span) -> Option<Self> {
        if parts.is_empty() || span.is_detached() {
            return None;
        }
        Some(Self {
            parts,
            split: SplitMode::Never,
            glob: false,
            tilde: TildeMode::None,
            span,
        })
    }
}

/// Whether the text of an expanded word is split on `IFS` where it is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SplitMode {
    /// Single-quoted text, assignment values, `"$@"` elements and native
    /// words: the word is used as written.
    Never,
    /// Unquoted expansion results: the text is split on `IFS` at use time.
    Ifs,
}

/// Where a word's text is subject to tilde expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TildeMode {
    /// No tilde in the word is expanded.
    None,
    /// A tilde that begins the word is expanded.
    Leading,
    /// A tilde that begins the word or follows a `:` is expanded, as in a
    /// `PATH`-style value.
    AfterColon,
}

/// One fragment of a word.
///
/// This is the parsed [`StringPart`](fshell_core::StringPart) with an IR
/// expression inside: literal text, or an embedded expansion, each with the
/// quoting it was written with. Quoting decides whether the fragment's
/// characters are data or pattern syntax, and must be kept per fragment
/// because one word can mix both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WordPart {
    Lit { text: String, quote: QuoteKind },
    Expr { expr: Box<Expr>, quote: QuoteKind },
}

impl WordPart {
    /// The quoting of this fragment, whichever variant it is.
    pub fn quote(&self) -> QuoteKind {
        match self {
            WordPart::Lit { quote, .. } | WordPart::Expr { quote, .. } => *quote,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::{SourceFile, SpanRange};
    use std::sync::Arc;

    fn located(offset: usize, len: usize) -> Span {
        Span::new(
            Arc::new(SourceFile::command_line("echo '* '")),
            SpanRange::new(offset, len),
        )
    }

    fn literal(text: &str, quote: QuoteKind) -> WordPart {
        WordPart::Lit {
            text: text.to_string(),
            quote,
        }
    }

    #[test]
    fn a_word_needs_fragments_and_a_source_location() {
        assert!(Word::new(Vec::new(), located(0, 4)).is_none());
        assert!(Word::new(vec![literal("echo", QuoteKind::Unquoted)], Span::detached()).is_none());

        let word = Word::new(vec![literal("echo", QuoteKind::Unquoted)], located(0, 4))
            .expect("a located word with one fragment");
        assert_eq!(word.split, SplitMode::Never);
        assert!(!word.glob);
        assert_eq!(word.tilde, TildeMode::None);
        assert_eq!(word.span, located(0, 4));
    }

    #[test]
    fn each_fragment_keeps_how_it_was_written() {
        let word = Word::new(
            vec![
                literal("a*", QuoteKind::Single),
                literal("b", QuoteKind::Double),
            ],
            located(0, 5),
        )
        .expect("a located word with two fragments");
        assert!(word.parts[0].quote().is_literal());
        assert!(word.parts[1].quote().is_literal());
        assert_eq!(word.parts.len(), 2);
    }
}
