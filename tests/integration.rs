// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The root package's integration suite as a single test binary.
//!
//! Each `tests/*_tests.rs` file is a module here rather than its own crate, so
//! the workspace and its dependencies are linked once for the whole suite.
//! Process-wide state (cwd, environment) is serialized by
//! `common::guard::ProcessLockGuard`, now shared by every module.
//! `every_test_file_is_a_declared_module` keeps a new file from being skipped.

mod common;

mod adversarial_and_deep_ast_tests;
mod builtins_extended_matrix_tests;
mod builtins_tests;
mod capability_security_matrix_tests;
mod config_and_multicall_tests;
mod conformance_tests;
mod control_flow_tests;
mod engine_robustness_tests;
mod entrypoint_tests;
mod evaluator_error_and_math_tests;
mod extract_tests;
mod fsh_script_execution_tests;
mod happy_path_tests;
mod harness_tests;
mod history_and_frecency_tests;
mod hybrid_and_posix_scripts_tests;
mod job_control_tests;
mod parameter_expansion_tests;
mod pipelines_tests;
mod posix_advanced_compliance_tests;
mod posix_compliance_tests;
mod posix_edge_cases_tests;
mod posix_fixture_tests;
mod posix_interop_tests;
mod property_tests;
mod publishing_tests;
mod reactive_tests;
mod sandbox_security_deep_tests;
mod sandbox_tests;
mod search_cli_tests;
mod search_stream_tests;
mod search_tests;
mod semantic_tests;
mod session_handoff_tests;
mod signals_and_process_lifecycle_tests;
mod system_and_bridge_tests;
mod terminal_pipeline_tests;
mod workload_tests;

/// `autotests = false` means Cargo no longer discovers `tests/*.rs` itself; a
/// file missing from the list above would compile into nothing and silently
/// drop its coverage.
#[test]
fn every_test_file_is_a_declared_module() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let root = std::fs::read_to_string(dir.join("integration.rs")).expect("read integration.rs");
    let declared: std::collections::BTreeSet<&str> = root
        .lines()
        .filter_map(|line| line.strip_prefix("mod ")?.strip_suffix(';'))
        .collect();
    let undeclared: Vec<String> = std::fs::read_dir(&dir)
        .expect("read tests directory")
        .map(|entry| entry.expect("tests directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
        .filter(|stem| stem != "integration" && !declared.contains(stem.as_str()))
        .collect();
    assert!(
        undeclared.is_empty(),
        "declare these in tests/integration.rs: {undeclared:?}"
    );
}
