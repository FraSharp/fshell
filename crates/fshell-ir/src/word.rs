// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::expr::Expr;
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
    /// Where tilde expansion applies to the word's literal text. A tilde the
    /// source spelled out is a [`WordPart::Tilde`] instead.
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

/// Where a word's literal text is subject to tilde expansion.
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
    Lit {
        text: String,
        quote: QuoteKind,
    },
    Expr {
        expr: Box<Expr>,
        quote: QuoteKind,
    },
    /// `~`, `~user`, `~+`, `~-`, `~N`, `~+N`, `~-N`: a tilde the source
    /// spelled out, with the entry it names.
    Tilde(Tilde),
    /// `$"…"`: a double-quoted sequence whose text is translated through the
    /// message catalog first. With no catalog it is used as written.
    Translatable {
        parts: Vec<WordPart>,
        span: Span,
    },
}

impl WordPart {
    /// The quoting of this fragment. A tilde expansion is never quoted: a
    /// quoted tilde is literal text.
    pub fn quote(&self) -> Option<QuoteKind> {
        match self {
            WordPart::Lit { quote, .. } | WordPart::Expr { quote, .. } => Some(*quote),
            WordPart::Tilde(_) => None,
            WordPart::Translatable { .. } => Some(QuoteKind::Double),
        }
    }
}

/// What a tilde a source spelled out expands to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Tilde {
    /// `~`: the current user's home directory.
    Home,
    /// `~user`: that user's home directory.
    User(String),
    /// `~+`: the working directory.
    WorkingDir,
    /// `~-`: the previous working directory.
    OldWorkingDir,
    /// `~N` or `~+N`: the N-th directory of the stack, counting from the top,
    /// with `explicit_plus` saying whether the `+` was written.
    FromTop { n: usize, explicit_plus: bool },
    /// `~-N`: the N-th directory of the stack, counting from the bottom.
    FromBottom { n: usize },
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
        assert!(word.parts[0].quote().is_some_and(QuoteKind::is_literal));
        assert!(word.parts[1].quote().is_some_and(QuoteKind::is_literal));
        assert_eq!(word.parts.len(), 2);
    }

    #[test]
    fn a_tilde_expansion_names_its_entry_and_carries_no_quoting() {
        let word = Word::new(
            vec![WordPart::Tilde(Tilde::User("root".to_string()))],
            located(0, 5),
        )
        .expect("a located tilde word");
        assert_eq!(word.parts[0].quote(), None);

        let encoded = serde_json::to_string(&word).expect("a word serializes");
        let decoded: Word = serde_json::from_str(&encoded).expect("a word deserializes");
        assert_eq!(decoded, word);
    }
}
