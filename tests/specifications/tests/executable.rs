// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Executable specifications: behaviour observed through the built `fsh`
//! binary (`FSHELL_TEST_EXECUTABLE`), selected by `--suite executable`.
//!
//! One test binary per runner suite; see `library.rs` for the guard that every
//! specification file is declared in exactly one of the two roots.

mod archive_extraction;
mod auto_compatibility;
mod bridge_execution;
mod builtin_validation;
mod capability_enforcement;
mod cli_execution;
mod complex_commands;
mod disk_usage;
mod doctor;
mod git_repository;
mod last_result;
mod process_signals;
mod sandbox_confinement;
