// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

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

/// Resolves the record fields a builtin emits from the words it was given:
/// every field one of its records may carry, or `None` when the words leave
/// the shape open. A field outside the list is one no record will hold.
pub type RecordSchema = fn(&[fshell_core::Val]) -> Option<&'static [Field]>;

/// The representation a stage reads. The engine converts at the edge into
/// it, so a `Records` stage always receives values and a `Bytes` stage always
/// receives bytes, whoever the producer was; `Either` converts nothing. This
/// is the only place the two representations meet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputPreference {
    /// Values, one per record. A byte stream reaching the stage is decoded.
    #[default]
    Records,
    /// Bytes, exactly as written. A value stream reaching the stage is encoded.
    Bytes,
    /// Either, forwarded unchanged: the stage reads both representations and
    /// keeps the one it was given (`cat`, `grep`, the boundary operators).
    Either,
}
