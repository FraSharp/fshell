// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Lowering a parsed native program into the shared IR.
//!
//! Lowering lives in `fshell-ir`, not `fshell-engine`: the lowering is a
//! frontend-to-IR translation, and this crate is the frontend-neutral target
//! that already depends on `fshell-core`. The engine sits above the IR and
//! must not own syntax translation, so putting it here keeps the layering in
//! `tests/specifications/tests/source_layout.rs` intact: `fshell-core` knows
//! nothing about the IR, `fshell-ir` knows both syntaxes' parsed forms, and the
//! evaluator only sees the lowered tree.

pub mod native;

pub use native::{expression, program, program_with_source, statement, statements};
