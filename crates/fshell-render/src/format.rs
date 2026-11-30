// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The one formatting core: how a value becomes the bytes a destination reads.
//!
//! [`OutputMode::Data`] is what a pipe, file, capture or external command
//! receives, [`OutputMode::Display`] what a person reads. A value's own text
//! is the same in both: what display changes is the form of a record set — a
//! table rather than one record per line — and the sink lays that out from the
//! records themselves. [`FormatCtx`] is what the sink resolved once for its
//! destination, so nothing written here asks where its bytes are going.

use crate::kinds::Field;
use fshell_core::Val;
use fshell_core::theme::Theme;
use std::sync::LazyLock;

/// Lossless data mode: what a pipe, file, capture or external command gets.
/// Display mode: what a person gets. Same records in, different text out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    /// What a pipe, file, capture or external command receives: each value's
    /// own text, a blob's bytes verbatim.
    Data,
    /// What a person reads.
    Display,
}

/// What a destination resolved once, before the first value is written.
#[derive(Clone, Copy, Debug)]
pub struct FormatCtx<'a> {
    /// The fields the records carry, with their kinds, when the producer
    /// declares them; `None` for records of unknown shape.
    pub schema: Option<&'a [Field]>,
    /// The width a layout may use; `None` when nothing bounds it.
    pub width: Option<usize>,
    /// Whether the destination paints text.
    pub color: bool,
    /// The theme a display rendering paints with.
    pub theme: &'a Theme,
}

impl FormatCtx<'static> {
    /// The context of a byte destination: no schema, no bound, no colour.
    ///
    /// Data mode reads none of these, so a byte edge resolves nothing; the
    /// default theme is borrowed only to fill the shape a display rendering
    /// will read.
    pub fn data() -> Self {
        static THEME: LazyLock<Theme> = LazyLock::new(Theme::default_theme);
        Self {
            schema: None,
            width: None,
            color: false,
            theme: &THEME,
        }
    }
}

/// One value as the bytes a destination reads, without the line break a
/// record adds.
///
/// A value reads the same in both modes: a person and a pipe get the same
/// text, and a blob is its bytes to both. Display differs for a record set,
/// which the sink lays out from the records; that layout is what `ctx`
/// describes, so a single value's text never consults it.
pub fn format_value(value: &Val, _ctx: &FormatCtx<'_>, _mode: OutputMode) -> Vec<u8> {
    match value {
        Val::Blob(bytes) => bytes.clone(),
        other => other.to_text().into_bytes(),
    }
}

/// One record as the bytes a byte stream receives: the value's text and a
/// newline, or a blob's bytes verbatim.
pub fn format_record(value: &Val, ctx: &FormatCtx<'_>, mode: OutputMode) -> Vec<u8> {
    let mut bytes = format_value(value, ctx, mode);
    if !matches!(value, Val::Blob(_)) && bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    bytes
}
