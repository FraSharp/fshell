// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Filesystem primitives for fshell: directory scanning, disk usage and
//! filesystem space.
//!
//! This crate owns the `cfg` differences between Linux and Darwin, so its
//! dependents — listing, builtins — work with one normalized [`sys::Stat`].
//!
//! ```
//! use fshell_disk::human::human_size;
//! assert_eq!(human_size(4096), "4.0K");
//! ```

#![cfg(unix)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]

pub mod human;
pub mod space;
pub mod sys;
pub mod usage;

pub use space::{Space, filesystems, space};
pub use usage::{Node, NodeKind, Options, Usage, Walker, Warning};

/// Measure the bytes a path occupies, with default options.
pub fn usage(path: &std::path::Path) -> Usage {
    Walker::new(Options::default()).usage(path)
}
