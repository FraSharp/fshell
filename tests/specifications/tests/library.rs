// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Library specifications: the engine, parser and builtins exercised in-process.
//!
//! One test binary per runner suite (`fshell-test-runner --suite library`), so
//! the workspace is linked once rather than once per file. A file's suite is
//! the root that declares it; nextest still runs every test in its own process.

mod boundary_serialization;
mod builtin_reference;
mod builtin_registry;
mod capability_registry;
mod capability_values;
mod command_suggestions;
mod completion_sources;
mod diagnostics_flow;
mod diagnostics_sinks;
mod evaluation_effects;
mod evaluation_properties;
mod file_colors;
mod invocation_state;
mod ir_native_lowering;
mod ir_posix_lowering;
mod ir_representation;
mod job_table;
mod kept_results;
mod keymap_registry;
mod line_analysis;
mod native_evaluation;
mod native_parsing;
mod pipeline_execution;
mod pipeline_shape;
mod pipeline_values;
mod posix_evaluation;
mod posix_expansion;
mod posix_io_control;
mod posix_parsing;
mod process_substitution;
mod reactive_cells;
mod release_metadata;
mod search_streams;
mod semantic_lowering;
mod session_handoff;
mod shell_integrations;
mod shell_options;
mod source_layout;
mod source_writing;
mod terminal_output;
mod welcome_banner;
mod working_directory;

/// `autotests = false` means Cargo no longer discovers `tests/*.rs` itself.
/// Every file must be a module of exactly one suite binary, or it would compile
/// into nothing (or run twice) without any failure.
#[test]
fn every_specification_file_belongs_to_exactly_one_suite() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let roots = ["library", "executable"];
    let declared: Vec<String> = roots
        .iter()
        .flat_map(|root| {
            std::fs::read_to_string(dir.join(format!("{root}.rs")))
                .expect("read suite root")
                .lines()
                .filter_map(|line| Some(line.strip_prefix("mod ")?.strip_suffix(';')?.to_owned()))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .expect("read tests directory")
        .map(|entry| entry.expect("tests directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
        .filter(|stem| !roots.contains(&stem.as_str()))
        .collect();
    let mut modules = declared;
    files.sort_unstable();
    modules.sort_unstable();
    assert_eq!(
        modules, files,
        "each tests/*.rs must be declared once, in library.rs or executable.rs"
    );
}
