// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Platform dirent and stat helpers.
//!
//! The implementations live in `fshell_disk::sys` so that listing, disk usage
//! and filesystem-space measurement share one normalization of `d_namlen`,
//! `mode_t` and `dev_t`. This module keeps the listing crate's import paths.

pub use fshell_disk::sys::{clear_errno, current_errno, get_dirent_name, stat_device};
