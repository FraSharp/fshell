// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What a record field's value means.
//!
//! A producer declares its record fields as names and kinds; the kind is the
//! one thing a display needs to write a value it knows nothing else about, so
//! it lives with the renderer that reads it. A producer declares it without
//! knowing how, or where, the value will be drawn.

/// What a record field's value means, which decides how a table writes it.
///
/// The kind is what lets a display format a value it knows nothing else about:
/// the field's name alone cannot say whether an integer counts bytes, a
/// percentage or a number of things.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Prose, or anything none of the other kinds describes.
    Text,
    /// A name of a file or directory, shown as written.
    Path,
    /// A quantity of bytes.
    Bytes,
    /// A quantity of kibibytes, 1024 bytes each.
    Kibibytes,
    /// A number of things, grouped in threes.
    Count,
    /// A share of a whole, in percent: no value of it is worth warning about.
    Percent,
    /// A percentage of a finite resource, worth warning about as it fills.
    CapacityPercent,
    /// An instant, written as a date.
    DateTime,
    /// A yes or no.
    Bool,
}

/// One field of a record: its name, and the kind of value it carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
}

impl Field {
    pub const fn new(name: &'static str, kind: Kind) -> Self {
        Self { name, kind }
    }
}
