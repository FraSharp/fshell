// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Executable specifications: behaviour observed through the built `fsh`
//! binary (`FSHELL_TEST_EXECUTABLE`), selected by `--suite executable`.
//!
//! One test binary per runner suite; see `library.rs` for the guard that every
//! specification file is declared in exactly one of the two roots.

mod bridge_execution;
mod builtin_validation;
mod capability_enforcement;
mod cli_execution;
mod command_examples;
mod command_not_found;
mod compatibility_agent_commands;
mod compatibility_composition;
mod compatibility_dispatch;
mod compatibility_native_bindings;
mod compatibility_native_builtins;
mod compatibility_native_control_flow;
mod compatibility_native_words;
mod compatibility_posix_builtins;
mod compatibility_posix_islands;
mod compatibility_posix_programs;
mod compatibility_record_fields;
mod compatibility_redirection;
mod compatibility_routing;
mod compatibility_structured_streams;
mod compatibility_words;
mod completion_rules;
mod complex_commands;
mod diagnostics_classification;
mod diagnostics_fixes;
mod diagnostics_identity;
mod diagnostics_rendering;
mod directory_listing;
mod directory_navigation;
mod disk_usage;
mod doctor;
mod error_explanations;
mod error_index;
mod git_repository;
mod help_topics;
mod intent_builtin;
mod interactive_session;
mod item_selection;
mod key_bindings;
mod last_result;
mod person_output;
mod posix_diagnostics;
mod process_listing;
mod process_signals;
mod readme_examples;
mod running_binary;
mod sandbox_confinement;
mod session_commands;
mod startup_configuration;
mod terminal_interfaces;
mod text_replacement;
mod text_search;
mod undo_journal;
mod utility_differential;
mod welcome_banner_execution;
