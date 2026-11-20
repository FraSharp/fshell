// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

/// Resolves the record fields a builtin emits from the words it was given:
/// every field one of its records may carry, or `None` when the words leave
/// the shape open. A field outside the list is one no record will hold.
pub type RecordSchema = fn(&[fshell_core::Val]) -> Option<&'static [&'static str]>;

/// Preferred representation of an external producer's stdout. Native typed
/// producers retain their records; this preference never stringifies them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputPreference {
    #[default]
    Records,
    Bytes,
}
