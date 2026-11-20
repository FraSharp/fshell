// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Recursion over user input without overflowing the thread's stack.
//!
//! The parser and the evaluator recurse once per level of nesting in a
//! script. Each recursive entry point runs through [`guarded`], which moves
//! the work onto a fresh stack segment when the current one is nearly full.

/// What must remain on the stack for a recursive step to run without a
/// further check. It covers the deepest chain of frames between two guarded
/// calls in an unoptimized build, where every temporary of a large `match`
/// keeps its own slot: the statement parser alone reserves about 55 KiB.
pub const RED_ZONE: usize = 256 * 1024;

/// The size of each stack segment allocated once the red zone is reached.
pub const SEGMENT: usize = 4 * 1024 * 1024;

/// Run `step` with at least [`RED_ZONE`] bytes of stack available.
#[inline]
pub fn guarded<R>(step: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(RED_ZONE, SEGMENT, step)
}
