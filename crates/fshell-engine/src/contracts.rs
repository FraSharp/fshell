// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

pub use fshell_render::{Field, Kind};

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
