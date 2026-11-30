// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Source text and locations shared by the AST and diagnostics.
//!
//! A [`Span`] carries its own [`SourceFile`], so resolving a location goes
//! through the node that owns it and never through whatever environment is
//! current. A parsed tree whose spans were not preserved carries [`SpanSource::Detached`]
//! spans, which render without a snippet.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::OnceLock;

/// Source text with the offset and line at which it starts.
///
/// A window is what a diagnostic carries across a process boundary: enough
/// text to render the label without shipping a whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceText {
    Full(Arc<str>),
    Window {
        /// 1-based line number of the window's first line in the source file.
        first_line: u32,
        /// Byte offset of the window's first byte in the source file.
        first_offset: usize,
        text: Arc<str>,
    },
}

impl SourceText {
    pub fn text(&self) -> &str {
        match self {
            SourceText::Full(text) | SourceText::Window { text, .. } => text,
        }
    }

    pub fn first_line(&self) -> u32 {
        match self {
            SourceText::Full(_) => 1,
            SourceText::Window { first_line, .. } => *first_line,
        }
    }

    pub fn first_offset(&self) -> usize {
        match self {
            SourceText::Full(_) => 0,
            SourceText::Window { first_offset, .. } => *first_offset,
        }
    }

    pub fn is_full(&self) -> bool {
        matches!(self, SourceText::Full(_))
    }
}

/// A source file as a diagnostic sees it.
///
/// Equality is name plus content hash. A window and a full file never compare
/// equal even when the text coincides, because their offsets and line numbers
/// mean different things.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceFile {
    name: String,
    text: SourceText,
    #[serde(skip)]
    hash: OnceLock<u64>,
}

impl SourceFile {
    pub fn new(name: impl Into<String>, text: impl Into<Arc<str>>) -> Self {
        Self {
            name: name.into(),
            text: SourceText::Full(text.into()),
            hash: OnceLock::new(),
        }
    }

    pub fn window(
        name: impl Into<String>,
        first_line: u32,
        first_offset: usize,
        text: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            name: name.into(),
            text: SourceText::Window {
                first_line,
                first_offset,
                text: text.into(),
            },
            hash: OnceLock::new(),
        }
    }

    pub fn command_line(text: impl Into<Arc<str>>) -> Self {
        Self::new("<command-line>", text)
    }

    pub fn stdin(text: impl Into<Arc<str>>) -> Self {
        Self::new("<stdin>", text)
    }

    pub fn repl(line: u32, text: impl Into<Arc<str>>) -> Self {
        Self::new(format!("<repl:{line}>"), text)
    }

    pub fn child(text: impl Into<Arc<str>>) -> Self {
        Self::new("<child>", text)
    }

    pub fn eval(text: impl Into<Arc<str>>) -> Self {
        Self::new("<eval>", text)
    }

    pub fn alias(name: &str, text: impl Into<Arc<str>>) -> Self {
        Self::new(format!("<alias:{name}>"), text)
    }

    pub fn internal(text: impl Into<Arc<str>>) -> Self {
        Self::new("<internal>", text)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn text(&self) -> &SourceText {
        &self.text
    }

    pub fn source_text(&self) -> &str {
        self.text.text()
    }

    fn content_hash(&self) -> u64 {
        *self.hash.get_or_init(|| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            match &self.text {
                SourceText::Full(text) => {
                    0u8.hash(&mut hasher);
                    text.hash(&mut hasher);
                }
                SourceText::Window {
                    first_line,
                    first_offset,
                    text,
                } => {
                    1u8.hash(&mut hasher);
                    first_line.hash(&mut hasher);
                    first_offset.hash(&mut hasher);
                    text.hash(&mut hasher);
                }
            }
            hasher.finish()
        })
    }

    /// The 1-based line, 1-based character column and 1-based UTF-16 column of
    /// an original-file byte offset.
    pub fn position(&self, offset: usize) -> Position {
        let first = self.text.first_offset();
        let local = offset.saturating_sub(first).min(self.text.text().len());
        let text = self.text.text();
        let before = &text[..local];
        let line_index = before.matches('\n').count() as u32;
        let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
        let column_text = &text[line_start..local];
        Position {
            line: self.text.first_line() + line_index,
            column: column_text.chars().count() as u32 + 1,
            column_utf16: column_text.encode_utf16().count() as u32 + 1,
        }
    }

    /// Clamp a range to the text this file holds and snap it to character
    /// boundaries. A window clamps to its own slice, whose offsets are still
    /// original-file offsets.
    pub fn clamp_range(&self, range: SpanRange) -> SpanRange {
        let first = self.text.first_offset();
        let last = first + self.text.text().len();
        let start = range.offset().clamp(first, last);
        let end = range.end().clamp(start, last);
        let start = floor_char_boundary(self.text.text(), start - first) + first;
        let end = ceil_char_boundary(self.text.text(), end - first) + first;
        SpanRange::new(start, end - start)
    }

    /// The text a range covers, when this source holds exactly that range.
    ///
    /// A range reaching outside the text, or one that does not fall on
    /// character boundaries, has no slice: an edit must not guess.
    pub fn slice(&self, range: SpanRange) -> Option<&str> {
        if self.clamp_range(range) != range {
            return None;
        }
        let first = self.text.first_offset();
        self.text
            .text()
            .get(range.offset() - first..range.end() - first)
    }

    /// A window covering the label and one context line on each side.
    pub fn snippet(&self, range: SpanRange) -> SourceFile {
        let range = self.clamp_range(range);
        let first_line = self.position(range.offset()).line;
        let last_line = self.position(range.end()).line;
        let first_line = first_line.saturating_sub(1).max(1);
        let last_line = (last_line + 1).min(self.line_count());
        let first_offset = self.line_start(first_line);
        let end = self.line_end(last_line);
        let text = &self.text.text()
            [first_offset - self.text.first_offset()..end - self.text.first_offset()];
        SourceFile::window(self.name.clone(), first_line, first_offset, text)
    }

    fn line_count(&self) -> u32 {
        let text = self.text.text();
        let newlines = text.bytes().filter(|byte| *byte == b'\n').count() as u32;
        self.text.first_line() + newlines
    }

    fn line_start(&self, line: u32) -> usize {
        let text = self.text.text();
        let first_line = self.text.first_line();
        let first_offset = self.text.first_offset();
        if line <= first_line {
            return first_offset;
        }
        let mut current = first_line;
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                current += 1;
                if current == line {
                    return first_offset + index + 1;
                }
            }
        }
        first_offset + text.len()
    }

    /// The byte just past the line, including its newline when it has one.
    fn line_end(&self, line: u32) -> usize {
        let text = self.text.text();
        let first_line = self.text.first_line();
        let mut current = first_line;
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                if current == line {
                    return self.text.first_offset() + index + 1;
                }
                current += 1;
            }
        }
        self.text.first_offset() + text.len()
    }
}

impl PartialEq for SourceFile {
    fn eq(&self, other: &Self) -> bool {
        let same_kind = matches!(
            (&self.text, &other.text),
            (SourceText::Full(_), SourceText::Full(_))
                | (SourceText::Window { .. }, SourceText::Window { .. })
        );
        same_kind && self.name == other.name && self.content_hash() == other.content_hash()
    }
}

impl Eq for SourceFile {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
    pub column_utf16: u32,
}

/// A half-open byte range in one source file.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
pub struct SpanRange {
    offset: usize,
    len: usize,
}

impl SpanRange {
    pub const fn new(offset: usize, len: usize) -> Self {
        Self { offset, len }
    }

    pub const fn offset(self) -> usize {
        self.offset
    }

    pub const fn len(self) -> usize {
        self.len
    }

    pub const fn end(self) -> usize {
        self.offset + self.len
    }

    pub const fn is_empty(self) -> bool {
        self.len == 0
    }
}

impl From<SpanRange> for std::ops::Range<usize> {
    fn from(range: SpanRange) -> Self {
        range.offset..range.end()
    }
}

/// Where a span's bytes live.
#[derive(Debug, Clone, Default)]
pub enum SpanSource {
    Source(Arc<SourceFile>),
    /// The node was deserialized or built without an origin. It renders with
    /// no snippet; it never stands in a fabricated file.
    #[default]
    Detached,
}

/// A location in one parsed unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Span {
    /// Source provenance is not part of the location's serialized form: a
    /// deserialized span carries [`SpanSource::Detached`], and whoever owns
    /// the deserialized tree attaches its [`SourceFile`]. Equality, offsets
    /// and rendering of the range never depend on it.
    #[serde(skip)]
    pub source: SpanSource,
    pub range: SpanRange,
}

impl Span {
    pub fn new(source: Arc<SourceFile>, range: SpanRange) -> Self {
        Self {
            source: SpanSource::Source(source),
            range,
        }
    }

    pub const fn detached() -> Self {
        Self {
            source: SpanSource::Detached,
            range: SpanRange::new(0, 0),
        }
    }

    pub fn is_detached(&self) -> bool {
        matches!(self.source, SpanSource::Detached)
    }

    pub fn source(&self) -> Option<&Arc<SourceFile>> {
        match &self.source {
            SpanSource::Source(source) => Some(source),
            SpanSource::Detached => None,
        }
    }

    pub const fn offset(&self) -> usize {
        self.range.offset()
    }

    pub const fn len(&self) -> usize {
        self.range.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.range.is_empty()
    }
}

impl Default for Span {
    fn default() -> Self {
        Self::detached()
    }
}

impl From<(usize, usize)> for Span {
    fn from((offset, len): (usize, usize)) -> Self {
        Self {
            source: SpanSource::Detached,
            range: SpanRange::new(offset, len),
        }
    }
}

/// Source identity is provenance, not structure: two trees with the same
/// offsets compare equal whether or not they kept their sources.
impl PartialEq for Span {
    fn eq(&self, other: &Self) -> bool {
        self.range == other.range
    }
}

impl Eq for Span {}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.range.offset(), self.range.end())
    }
}

/// Move an offset down to the nearest UTF-8 boundary.
pub fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Move an offset up to the nearest UTF-8 boundary.
pub fn ceil_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset < text.len() && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_reports_original_line_and_offset() {
        let file = SourceFile::new("script.fsh", "first\nsecond line\nthird\n");
        let first = SourceFile::window("script.fsh", 2, 6, "second line\n");
        assert_eq!(
            first.position(9),
            Position {
                line: 2,
                column: 4,
                column_utf16: 4
            }
        );
        assert_eq!(file.position(9), first.position(9));
    }

    #[test]
    fn clamping_snaps_to_character_boundaries() {
        let file = SourceFile::new("utf8", "aé b");
        let range = SpanRange::new(2, 1);
        assert_eq!(file.clamp_range(range), SpanRange::new(1, 2));
    }

    #[test]
    fn a_snippet_covers_the_label_and_one_context_line() {
        let file = SourceFile::new("script.fsh", "one\ntwo\nthree\nfour\nfive\n");
        let snippet = file.snippet(SpanRange::new(9, 3));
        assert_eq!(snippet.name(), "script.fsh");
        assert_eq!(snippet.text().first_line(), 2);
        assert_eq!(snippet.text().first_offset(), 4);
        assert_eq!(snippet.source_text(), "two\nthree\nfour\n");
        assert_eq!(snippet.position(9), file.position(9));
    }

    #[test]
    fn full_and_window_sources_never_compare_equal() {
        let full = SourceFile::new("same", "text");
        let window = SourceFile::window("same", 1, 0, "text");
        assert_ne!(full, window);
        assert_eq!(full, full.clone());
        assert_eq!(SourceFile::new("same", "text"), full);
    }

    #[test]
    fn a_detached_span_has_no_source() {
        let span = Span::detached();
        assert!(span.is_detached());
        assert!(span.source().is_none());
        assert_eq!(span, Span::detached());
    }

    #[test]
    fn span_equality_ignores_the_source() {
        let first = Span::new(
            Arc::new(SourceFile::new("a.fsh", "echo hi")),
            SpanRange::new(0, 4),
        );
        let second = Span::new(
            Arc::new(SourceFile::new("b.fsh", "echo hi")),
            SpanRange::new(0, 4),
        );
        assert_eq!(first, second);
        assert_ne!(first, Span::detached());
        assert_ne!(
            first,
            Span::new(
                first.source().expect("source").clone(),
                SpanRange::new(0, 5)
            )
        );
    }
}
