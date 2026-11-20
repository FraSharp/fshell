// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The roles a parse gave to the words of its input.
//!
//! Whether a word is a keyword, a command or a native pipeline stage depends
//! on where it stands, not on how it is spelt: `sort size` is a stage and
//! `sort -n` a command, `if` opens a block in one place and is an argument in
//! another. Only the parser knows, so an editor colours words from what the
//! parser recorded instead of re-deriving the grammar from a word list.

use crate::span::SpanRange;

/// The role of a word in the parsed input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxClass {
    /// A reserved word of the grammar the input was parsed with.
    Keyword,
    /// The name a command is invoked by.
    Command,
    /// The verb of a native record stage (`filter`, `map`, `sort size`, ...).
    Stage,
}

/// One classified word: its byte range in the input and its role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SyntaxSpan {
    pub range: SpanRange,
    pub class: SyntaxClass,
}

impl SyntaxSpan {
    pub fn new(range: SpanRange, class: SyntaxClass) -> Self {
        Self { range, class }
    }
}
