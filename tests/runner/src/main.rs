// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Artifact-aware orchestration. Nextest owns discovery, scheduling and verdicts.

use clap::Parser;
use fshell_test_runner::{
    AMBIENT_TARGET_VARIABLE, Arguments, BASH_VERSION_PROBE, EXECUTABLE_VARIABLE, INSTRUMENTS,
    REFERENCE_SHELLS, REFERENCE_UTILITIES, Subcommand, Suite, artifact_variables, bin_artifact,
    build_arguments, find_program, instrument_build_arguments, native_target, nextest_arguments,
    reject_shell_shim, validate_bash_version, validate_library_listing, validate_package_metadata,
    validate_target,
};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

fn main() -> ExitCode {
    match run(Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fshell-test-runner: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Arguments) -> Result<(), Box<dyn std::error::Error>> {
    if arguments.suite == Suite::Containment && !cfg!(target_os = "linux") {
        return Err(
            io::Error::other("PID-namespace containment requires a native Linux host").into(),
        );
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let nextest = Command::new(&cargo)
        .args(["nextest", "--version"])
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()?;
    if !nextest.status.success() {
        return Err(io::Error::other("cargo-nextest is required; install with: cargo install cargo-nextest --version 0.9.114 --locked").into());
    }
    io::stdout().write_all(&nextest.stdout)?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = Command::new(rustc)
        .arg("-vV")
        .stdin(Stdio::null())
        .output()?;
    if !version.status.success() {
        return Err(io::Error::other("could not determine the native compiler target").into());
    }
    let host = native_target(&version.stdout)?;
    let target = validate_target(arguments.target.as_deref(), &host)?;
    if !matches!(arguments.suite, Suite::Support | Suite::Containment) {
        let metadata = Command::new(&cargo)
            .args(["metadata", "--locked", "--no-deps", "--format-version=1"])
            .current_dir(&root)
            .stdin(Stdio::null())
            .output()?;
        io::stderr().write_all(&metadata.stderr)?;
        if !metadata.status.success() {
            return Err(
                io::Error::other(format!("Cargo metadata failed: {}", metadata.status)).into(),
            );
        }
        validate_package_metadata(&metadata.stdout)?;
    }
    // The listing guard runs before any build or execution: a curated family
    // that no longer exists must fail the selection, not silently shrink it.
    if matches!(arguments.suite, Suite::All | Suite::Library) {
        let listing = Command::new(&cargo)
            .args(nextest_arguments(
                &arguments,
                target.as_deref(),
                &root,
                Subcommand::List,
            ))
            .env_remove(AMBIENT_TARGET_VARIABLE)
            .current_dir(&root)
            .stdin(Stdio::null())
            .output()?;
        io::stderr().write_all(&listing.stderr)?;
        if !listing.status.success() {
            return Err(
                io::Error::other(format!("selection listing failed: {}", listing.status)).into(),
            );
        }
        let selection = validate_library_listing(&listing.stdout)?;
        eprintln!("library selection: {selection}");
    }
    // Artifacts handed to the executable suite, as (variable, absolute path).
    let mut artifacts: Vec<(&str, PathBuf)> = Vec::new();
    if arguments.suite.needs_shell() {
        // Resolve the oracles first: they need no build, so a host without
        // them fails in milliseconds instead of after compiling the shell.
        for (name, variable) in REFERENCE_SHELLS {
            let path = find_program(name, std::env::var_os("PATH").as_deref())?;
            if *name == "bash" {
                let probe = Command::new(&path)
                    .args(BASH_VERSION_PROBE)
                    .env_clear()
                    .stdin(Stdio::null())
                    .output()?;
                if !probe.status.success() {
                    return Err(io::Error::other(format!(
                        "reference bash {} failed its version probe: {}",
                        path.display(),
                        probe.status
                    ))
                    .into());
                }
                validate_bash_version(&probe.stdout)?;
            }
            println!("reference shell: {}", path.display());
            artifacts.push((variable, path));
        }
        for (name, variable) in REFERENCE_UTILITIES {
            let path = find_program(name, std::env::var_os("PATH").as_deref())?;
            reject_shell_shim(name, &path)?;
            println!("reference utility: {}", path.display());
            artifacts.push((variable, path));
        }
        let shell = cargo_build(
            &cargo,
            &root,
            build_arguments(&arguments, target.as_deref()),
        )?;
        artifacts.push((EXECUTABLE_VARIABLE, existing(bin_artifact(&shell, "fsh")?)?));
        let instruments = cargo_build(
            &cargo,
            &root,
            instrument_build_arguments(&arguments, target.as_deref()),
        )?;
        for (name, variable) in INSTRUMENTS {
            artifacts.push((variable, existing(bin_artifact(&instruments, name)?)?));
        }
        for (variable, path) in &artifacts {
            println!("artifact {variable}: {}", path.display());
        }
    }
    let mut nextest = Command::new(&cargo);
    nextest.args(nextest_arguments(
        &arguments,
        target.as_deref(),
        &root,
        Subcommand::Run,
    ));
    nextest
        .env_remove(AMBIENT_TARGET_VARIABLE)
        .current_dir(&root)
        .stdin(Stdio::null());
    // Only artifacts this run prepared reach the tests; a caller's stale
    // values never do, whatever the selection.
    for variable in artifact_variables() {
        nextest.env_remove(variable);
    }
    for (variable, path) in artifacts {
        nextest.env(variable, path);
    }
    let status = nextest.status()?;
    if !status.success() {
        return Err(io::Error::other(format!("specifications failed: {status}")).into());
    }
    Ok(())
}

/// Run one Cargo build and return its JSON message stream.
fn cargo_build(
    cargo: &OsString,
    root: &Path,
    args: Vec<OsString>,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let output = Command::new(cargo)
        .args(args)
        .env_remove(AMBIENT_TARGET_VARIABLE)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()?;
    io::stderr().write_all(&output.stderr)?;
    if !output.status.success() {
        return Err(io::Error::other(format!("build failed: {}", output.status)).into());
    }
    Ok(output.stdout)
}

fn existing(path: PathBuf) -> io::Result<PathBuf> {
    if path.is_file() {
        Ok(path)
    } else {
        Err(io::Error::other(format!(
            "Cargo artifact does not exist: {}",
            path.display()
        )))
    }
}
