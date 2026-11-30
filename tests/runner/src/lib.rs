// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Orchestration data and guards shared by the runner and its fault probe.
//!
//! Selection is explicit. Suites name their packages and test targets, curated
//! crate-local replacement families live here (not in nextest profiles), Cargo
//! metadata must classify every specification target, and a machine-readable
//! listing must show a live test for every curated family before anything
//! executes. A renamed or deleted family therefore fails the run instead of
//! silently dropping coverage.

use clap::{Parser, ValueEnum};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Suite {
    /// Portable support, library and executable checks.
    All,
    Support,
    Library,
    Executable,
    /// Linux kernel containment probes; requires user/PID namespaces and pidfds.
    Containment,
}

impl Suite {
    pub fn needs_shell(self) -> bool {
        matches!(self, Self::All | Self::Executable)
    }

    pub fn profile(self) -> &'static str {
        match self {
            Self::All => "specifications",
            Self::Support => "support",
            Self::Library => "library",
            Self::Executable => "executable",
            Self::Containment => "containment",
        }
    }

    fn packages(self) -> &'static [&'static str] {
        match self {
            Self::All => &[
                "fshell-test-support",
                "fshell-specifications",
                "fshell-test-runner",
                "fshell-posix",
                "fshell-core",
                "fshell-ir",
                "fshell-engine",
                "fshell-history",
                "fshell-repl",
                "fshell-builtins",
                "fshell",
                "fshell-tty",
                "fshell-terminal",
            ],
            Self::Support => &["fshell-test-support", "fshell-test-runner"],
            Self::Library => &[
                "fshell-specifications",
                "fshell-posix",
                "fshell-core",
                "fshell-ir",
                "fshell-engine",
                "fshell-history",
                "fshell-repl",
                "fshell-builtins",
                "fshell",
                "fshell-tty",
                "fshell-terminal",
            ],
            Self::Executable => &["fshell-specifications"],
            Self::Containment => &["fshell-test-support"],
        }
    }

    fn select_targets(self, args: &mut Vec<OsString>) {
        match self {
            // Include runner unit tests; examples and benchmarks are not selected.
            Self::All | Self::Support => {
                args.extend(["--lib", "--bins", "--tests"].map(OsString::from));
            }
            Self::Containment => {
                args.extend(["--test", "namespace_containment"].map(OsString::from));
            }
            Self::Library | Self::Executable => {
                if self == Self::Library {
                    args.push("--lib".into());
                }
                for (target, suite) in SPECIFICATION_TARGETS {
                    if *suite == self {
                        args.extend(["--test", target].map(OsString::from));
                    }
                }
            }
        }
    }
}

#[derive(Debug, Parser)]
#[command(about = "Run fshell specifications with explicit artifacts and per-test isolation")]
pub struct Arguments {
    #[arg(long, value_enum, default_value = "all")]
    pub suite: Suite,
    /// Build the selected artifacts and specifications in release mode.
    #[arg(long)]
    pub release: bool,
    /// Explicit native Rust target. Cross execution is not supported here.
    /// Without it, artifacts share Cargo's default host layout (`target/debug`)
    /// with ordinary `cargo build`/`cargo test` instead of a second tree.
    #[arg(long)]
    pub target: Option<String>,
    /// Nextest filter expression. An empty selection fails.
    #[arg(long)]
    pub filter: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subcommand {
    Run,
    List,
}

impl Subcommand {
    fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::List => "list",
        }
    }
}

// One test binary per suite: each specification file is a module of the root
// that classifies it (`tests/specifications/tests/{library,executable}.rs`),
// and a test in `library` fails if a file is declared in neither or both.
// Cargo metadata is checked before builds, so an unexpected target fails.
pub const SPECIFICATION_TARGETS: &[(&str, Suite)] = &[
    ("library", Suite::Library),
    ("executable", Suite::Executable),
];

/// Crate-local replacement families exercised by the portable library slice.
/// Each fragment is a nextest `test()` substring filter and must match at least
/// one listed, non-ignored test; [`validate_library_listing`] enforces that.
const POSIX_LIBRARY_FAMILIES: &[&str] = &[
    "eval::tests::builtin_output_",
    "expand::field_boundaries::",
    "expand::substitution_bytes::",
    "expand::bad_substitution::",
    "bridge::subshell_bindings::",
    "positional::ownership::",
    "eval::argument_iteration::",
    "posix_builtins::shift::argument_updates::",
    "eval::capture_transport::",
    "eval::redirection_ownership::",
    "eval::exit_trap_status::",
];
const CORE_LIBRARY_FAMILIES: &[&str] = &[
    "diagnostic::model::tests::",
    "linter::tests::",
    "parser::stmt::command_locations::",
    "prompt_config::tests::",
];
/// The lowered program's contract: a word keeps its fragments and their
/// quoting, a redirection without a source records why, a program and a plan
/// survive serialization, and lowered word properties do too.
const IR_LIBRARY_FAMILIES: &[&str] = &[
    "word::tests::",
    "redir::tests::",
    "program::tests::",
    "plan::tests::",
];
const ENGINE_LIBRARY_FAMILIES: &[&str] = &[
    "pipeline_completion::",
    "pipeline::expression_diagnostics::",
    // Which words the "command not found" message reports missing, and the
    // correction it offers.
    "pipeline::not_found::",
    // The POSIX `read` builtin's line splitting moved into the shared
    // descriptor helpers, and its tests moved with it.
    "read_input::tests::",
    // Login detection, the settings file's entries and atomic replacement,
    // and which login profiles a login shell sources.
    "login::tests::",
    "settings::tests::",
    "startup::tests::",
    // Signal names and numbers in every spelling `kill` and `trap` accept.
    "signals::tests::",
    // Which editor `$VISUAL`, `$EDITOR` and the fallback name, and how the
    // value splits into a program and its arguments.
    "editor::tests::",
    // The utility shims are never replaced, and the utility a shim hands a
    // command line to is neither a shim nor the shell itself.
    "multicall::tests::",
    // A script is trusted only by the SHA-256 digest of its exact text.
    "tests::tests::test_cryptographic_trust_profiles",
    // How a table's columns are fitted, and the renderer's bounded and natural
    // widths.
    "table::tests::",
    // How a value, a single record, a record table and a listing are written:
    // the shapes a table gives way through, the size, count and percentage
    // cells it writes, and the form a listing keeps through the stages after
    // it.
    "presentation::tests::",
    // How help and usage are laid out at a width: the reading order, the
    // wrapping that never splits a word, and the column a row starts at.
    "command::tests::",
];
/// The line editor's own models: what a keystroke does to a list whose rows the
/// widget windows, how a scroll offset is clamped, what a click on the prompt
/// points at, how terminal output is highlighted, styled and captured as text,
/// how text measures and truncates, what a command's signature hint shows, how
/// the prompt renders (its segments and which ones it hides, the jobs count and
/// cargo-run badge, the git-status service and watcher, and the `ftui::prompt`
/// widget that the same `prompt::tests::` substring selects), and the prompt
/// customizer's model: its undo history, moving a selected segment, and its
/// style toggles.
const REPL_LIBRARY_FAMILIES: &[&str] = &[
    "autocomplete::custom::tests::",
    "autocomplete::field_completion_tests::",
    "fixes::",
    "format::tests::",
    "ftui::ansi::tests::",
    "ftui::buffer::tests::",
    "ftui::capture::tests::",
    "ftui::click::tests::",
    "ftui::history_explorer::tests::",
    "ftui::render::tests::",
    "ftui::width::tests::",
    "highlighter::tests::",
    "hinter::tests::",
    "prompt::tests::",
    "prompt_customizer::tests::",
    "tui::lens::tests::",
    "tui::components::scrollable_pane::tests::",
];

/// The binary's own command line, start-up state handoff and panic report.
/// A family selects every test whose path contains it, so `tests::` takes in
/// `cli::tests::` too.
const SHELL_LIBRARY_FAMILIES: &[&str] = &["tests::"];

/// The record fields each query builtin declares; text operations' character
/// counting and line framing; the frecency database's ranking, filtering and
/// capacity; the conversion of a `u64` quantity to the `i64` a value holds.
const BUILTINS_LIBRARY_FAMILIES: &[&str] = &[
    "schema::tests::",
    "string_ops::tests::",
    "cmd::frecency::tests::",
    "cmd::fs::tests::",
    // A command's help rendered from its specification, and when it pages.
    "help::tests::",
    "cmd::chart::tests::",
    "utils::tests::",
];

/// The ledger's schema, migration, connection settings and queries.
const HISTORY_LIBRARY_FAMILIES: &[&str] = &["store::tests::"];

/// The escape sequences fshell writes, byte for byte.
const TTY_LIBRARY_FAMILIES: &[&str] = &["ansi::tests::"];

/// The inline renderer's mapping between surface cells and terminal cells.
const TERMINAL_LIBRARY_FAMILIES: &[&str] = &["backend::tests::"];

/// Package-to-family manifest consumed by both the runner guard and the
/// orchestration fault probe.
pub fn guarded_library_families() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        ("fshell-posix", POSIX_LIBRARY_FAMILIES),
        ("fshell-core", CORE_LIBRARY_FAMILIES),
        ("fshell-ir", IR_LIBRARY_FAMILIES),
        ("fshell-engine", ENGINE_LIBRARY_FAMILIES),
        ("fshell-history", HISTORY_LIBRARY_FAMILIES),
        ("fshell-repl", REPL_LIBRARY_FAMILIES),
        ("fshell-builtins", BUILTINS_LIBRARY_FAMILIES),
        ("fshell", SHELL_LIBRARY_FAMILIES),
        ("fshell-tty", TTY_LIBRARY_FAMILIES),
        ("fshell-terminal", TERMINAL_LIBRARY_FAMILIES),
    ]
}

fn curated_filter_expression() -> String {
    guarded_library_families()
        .iter()
        .map(|(package, families)| {
            let families = families
                .iter()
                .map(|family| format!("test({family})"))
                .collect::<Vec<_>>()
                .join(" | ");
            format!("(package(={package}) & ({families}))")
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn library_selection_filter() -> String {
    format!(
        "package(=fshell-specifications) | {}",
        curated_filter_expression()
    )
}

pub fn all_selection_filter() -> String {
    format!(
        "(package(=fshell-test-support) & !binary(=namespace_containment)) | \
         package(=fshell-test-runner) | {}",
        library_selection_filter()
    )
}

pub fn build_arguments(arguments: &Arguments, target: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "build",
        "--locked",
        "--package",
        "fshell",
        "--bin",
        "fsh",
        "--message-format=json-render-diagnostics",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(target) = target {
        args.extend(["--target", target].map(OsString::from));
    }
    if arguments.release {
        args.push("--release".into());
    }
    args
}

pub fn nextest_arguments(
    arguments: &Arguments,
    target: Option<&str>,
    root: &Path,
    subcommand: Subcommand,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["nextest", subcommand.as_str(), "--locked", "--config-file"]
        .into_iter()
        .map(Into::into)
        .collect();
    args.push(root.join("tests/nextest.toml").into_os_string());
    if let Some(target) = target {
        args.extend(["--target", target].map(OsString::from));
    }
    for package in arguments.suite.packages() {
        args.extend(["--package", package].map(OsString::from));
    }
    arguments.suite.select_targets(&mut args);
    if arguments.release {
        args.push("--release".into());
    }
    match subcommand {
        Subcommand::Run => {
            args.extend(["--profile", arguments.suite.profile()].map(OsString::from));
            args.extend(["--no-tests", "fail"].map(OsString::from));
            if let Some(filter) = &arguments.filter {
                args.extend([OsString::from("--filter-expr"), filter.into()]);
            } else if matches!(arguments.suite, Suite::All | Suite::Library) {
                let filter = if arguments.suite == Suite::All {
                    all_selection_filter()
                } else {
                    library_selection_filter()
                };
                args.extend([OsString::from("--filter-expr"), filter.into()]);
            }
        }
        Subcommand::List => {
            args.extend(["--message-format", "json"].map(OsString::from));
        }
    }
    args
}

/// Families and listed tests confirmed by [`validate_library_listing`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibrarySelection {
    pub families: usize,
    pub tests: usize,
}

impl fmt::Display for LibrarySelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} curated families cover {} listed tests",
            self.families, self.tests
        )
    }
}

#[derive(Deserialize)]
struct TestListSummary {
    #[serde(rename = "rust-suites", default)]
    rust_suites: BTreeMap<String, RustSuite>,
}

#[derive(Deserialize)]
struct RustSuite {
    #[serde(rename = "package-name", default)]
    package_name: String,
    #[serde(default)]
    testcases: BTreeMap<String, TestCase>,
}

#[derive(Deserialize)]
struct TestCase {
    #[serde(default)]
    ignored: bool,
}

/// Verify a `cargo nextest list --message-format json` listing advertises at
/// least one non-ignored test for every curated family. Names are matched with
/// the same substring semantics as the generated `test()` filters.
pub fn validate_library_listing(bytes: &[u8]) -> io::Result<LibrarySelection> {
    let summary: TestListSummary = serde_json::from_slice(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut gaps = Vec::new();
    let mut families = 0usize;
    let mut tests = 0usize;
    for (package, package_families) in guarded_library_families() {
        for family in *package_families {
            families += 1;
            let mut listed = 0usize;
            let mut live = 0usize;
            for suite in summary
                .rust_suites
                .values()
                .filter(|suite| suite.package_name == *package)
            {
                for (name, case) in &suite.testcases {
                    if name.contains(family) {
                        listed += 1;
                        live += usize::from(!case.ignored);
                    }
                }
            }
            if live == 0 {
                gaps.push(format!(
                    "{package}::{family} ({})",
                    if listed == 0 {
                        "no listed test"
                    } else {
                        "every match is ignored"
                    }
                ));
            }
            tests += live;
        }
    }
    if !gaps.is_empty() {
        return Err(io::Error::other(format!(
            "library selection guard lost curated families: {}",
            gaps.join(", ")
        )));
    }
    Ok(LibrarySelection { families, tests })
}

#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<MetadataPackage>,
}

#[derive(Deserialize)]
struct MetadataPackage {
    name: String,
    #[serde(default)]
    targets: Vec<CargoTarget>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
    kind: Vec<String>,
}

/// Validate that the specification package's test targets are exactly the
/// classified ones.
pub fn validate_package_metadata(output: &[u8]) -> io::Result<()> {
    let metadata: CargoMetadata = serde_json::from_slice(output)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    validate_specification_targets(&metadata)
}

fn unique_package<'a>(metadata: &'a CargoMetadata, name: &str) -> io::Result<&'a MetadataPackage> {
    let packages: Vec<_> = metadata
        .packages
        .iter()
        .filter(|package| package.name == name)
        .collect();
    if packages.len() != 1 {
        return Err(io::Error::other(format!(
            "metadata must contain exactly one {name} package, found {}",
            packages.len()
        )));
    }
    Ok(packages[0])
}

fn validate_specification_targets(metadata: &CargoMetadata) -> io::Result<()> {
    let package = unique_package(metadata, "fshell-specifications")?;
    let mut actual: Vec<_> = package
        .targets
        .iter()
        .filter(|target| target.kind == ["test"])
        .map(|target| target.name.as_str())
        .collect();
    let mut expected: Vec<_> = SPECIFICATION_TARGETS
        .iter()
        .map(|(name, _)| *name)
        .collect();
    actual.sort_unstable();
    expected.sort_unstable();
    if actual != expected {
        return Err(io::Error::other(format!(
            "specification targets must be classified: expected {expected:?}, found {actual:?}"
        )));
    }
    Ok(())
}

pub fn native_target(output: &[u8]) -> io::Result<String> {
    let text = std::str::from_utf8(output)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let hosts: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("host: "))
        .collect();
    if hosts.len() != 1 || hosts[0].is_empty() {
        return Err(io::Error::other(
            "compiler output must identify exactly one native target",
        ));
    }
    Ok(hosts[0].into())
}

/// Ambient target selection the runner overrides so a default run is native.
/// `build.target` in a Cargo config file is the checkout's explicit choice and
/// is honoured; a foreign one fails loudly when its binaries cannot execute.
pub const AMBIENT_TARGET_VARIABLE: &str = "CARGO_BUILD_TARGET";

/// The `--target` to forward, if any. Only an explicit request is forwarded:
/// any `--target` makes Cargo build into `target/<triple>/`, a second full tree
/// that ordinary `cargo build`/`cargo test` never reuse. A default run leaves
/// the target unset (and clears [`AMBIENT_TARGET_VARIABLE`]), so Cargo builds
/// for the host in its default layout.
pub fn validate_target(requested: Option<&str>, host: &str) -> io::Result<Option<String>> {
    match requested {
        Some(target) if target != host => Err(io::Error::other(format!(
            "target {target} is not native ({host}); cross execution requires a separate adapter"
        ))),
        Some(target) => Ok(Some(target.into())),
        None => Ok(None),
    }
}

#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    target: Option<CargoTarget>,
    executable: Option<PathBuf>,
}

/// The single executable artifact Cargo reported for bin target `name`.
pub fn bin_artifact(output: &[u8], name: &str) -> io::Result<PathBuf> {
    let mut artifacts = Vec::new();
    for line in output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let message: CargoMessage = serde_json::from_slice(line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if message.reason == "compiler-artifact"
            && message
                .target
                .is_some_and(|target| target.name == name && target.kind == ["bin"])
            && let Some(path) = message.executable
        {
            if !path.is_absolute() {
                return Err(io::Error::other("Cargo executable path must be absolute"));
            }
            artifacts.push(path);
        }
    }
    if artifacts.len() != 1 {
        return Err(io::Error::other(format!(
            "expected exactly one {name} executable artifact, found {}",
            artifacts.len()
        )));
    }
    artifacts
        .pop()
        .ok_or_else(|| io::Error::other(format!("missing {name} executable artifact")))
}

/// Conformance instruments the executable suite observes shells through, as
/// (`fshell-test-support` bin target, variable carrying its artifact path).
pub const INSTRUMENTS: &[(&str, &str)] = &[
    ("argvdump", "FSHELL_TEST_ARGVDUMP"),
    ("emit", "FSHELL_TEST_EMIT"),
    ("error-index", "FSHELL_TEST_ERROR_INDEX"),
    ("tty-mode", "FSHELL_TEST_TTY_MODE"),
];

/// Reference shells the compatibility specifications judge fsh against, as
/// (program name, variable carrying its resolved absolute path). Both are
/// mandatory: a missing oracle fails the run instead of weakening the verdict.
pub const REFERENCE_SHELLS: &[(&str, &str)] = &[
    ("bash", "FSHELL_REFERENCE_BASH"),
    ("dash", "FSHELL_REFERENCE_DASH"),
];

/// Standard utilities the differential specifications compare the shell's
/// in-process implementations with, as (program name, variable carrying its
/// resolved absolute path). Mandatory like the reference shells; an `fsh`
/// shim is refused by [`reject_shell_shim`].
pub const REFERENCE_UTILITIES: &[(&str, &str)] = &[
    ("ls", "FSHELL_REFERENCE_LS"),
    ("du", "FSHELL_REFERENCE_DU"),
    ("git", "FSHELL_REFERENCE_GIT"),
];

/// Oldest bash whose POSIX mode and extensions the corpus is written against,
/// as (major, minor). Before 5.3 a special builtin's error does not end a
/// shell in POSIX mode, so bash and dash disagree where POSIX does not.
pub const MINIMUM_BASH: (u32, u32) = (5, 3);

/// Every variable through which the runner hands an artifact to a test. A
/// selection that does not prepare them must not inherit a caller's values.
pub fn artifact_variables() -> impl Iterator<Item = &'static str> {
    std::iter::once(EXECUTABLE_VARIABLE)
        .chain(INSTRUMENTS.iter().map(|(_, variable)| *variable))
        .chain(REFERENCE_SHELLS.iter().map(|(_, variable)| *variable))
        .chain(REFERENCE_UTILITIES.iter().map(|(_, variable)| *variable))
}

pub const EXECUTABLE_VARIABLE: &str = "FSHELL_TEST_EXECUTABLE";

pub fn instrument_build_arguments(arguments: &Arguments, target: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "build",
        "--locked",
        "--package",
        "fshell-test-support",
        "--message-format=json-render-diagnostics",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    for (name, _) in INSTRUMENTS {
        args.extend(["--bin", name].map(OsString::from));
    }
    if let Some(target) = target {
        args.extend(["--target", target].map(OsString::from));
    }
    if arguments.release {
        args.push("--release".into());
    }
    args
}

/// Resolve `name` against the caller's `PATH` to an absolute executable file.
/// The developer's tool lookup belongs to orchestration; specifications only
/// ever receive the resolved path.
pub fn find_program(name: &str, path: Option<&std::ffi::OsStr>) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path =
        path.ok_or_else(|| io::Error::other(format!("cannot locate {name}: PATH is not set")))?;
    std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
        .ok_or_else(|| {
            io::Error::other(format!(
                "{name} is required as a reference program for executable specifications \
                 and was not found on PATH"
            ))
        })
}

/// Refuse a reference utility that is a symbolic link to the shell itself,
/// such as the `ls` shim the interactive shell deploys into a `PATH`
/// directory: comparing the shell with itself proves nothing.
pub fn reject_shell_shim(name: &str, path: &Path) -> io::Result<()> {
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    let target = std::fs::canonicalize(path).or_else(|_| std::fs::read_link(path));
    let names_the_shell = target.is_ok_and(|target| {
        matches!(
            target.file_name().and_then(|file| file.to_str()),
            Some("fsh" | "fshell")
        )
    });
    if is_link && names_the_shell {
        return Err(io::Error::other(format!(
            "reference {name} {} is a shim of the fsh shell; put the system {name} \
             before it on PATH",
            path.display()
        )));
    }
    Ok(())
}

/// Arguments that make bash report its version as `major.minor`, from
/// `BASH_VERSINFO`.
pub const BASH_VERSION_PROBE: [&str; 4] = [
    "--noprofile",
    "--norc",
    "-c",
    "printf %s.%s \"${BASH_VERSINFO[0]}\" \"${BASH_VERSINFO[1]}\"",
];

/// Validate the probe's output against [`MINIMUM_BASH`].
pub fn validate_bash_version(output: &[u8]) -> io::Result<(u32, u32)> {
    let version = std::str::from_utf8(output)
        .ok()
        .and_then(|text| text.trim().split_once('.'))
        .and_then(|(major, minor)| Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?)))
        .ok_or_else(|| io::Error::other("reference bash did not report its version"))?;
    if version < MINIMUM_BASH {
        let ((major, minor), (floor_major, floor_minor)) = (version, MINIMUM_BASH);
        return Err(io::Error::other(format!(
            "reference bash {major}.{minor} is too old; bash {floor_major}.{floor_minor} or newer must come first on PATH"
        )));
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments() -> Arguments {
        Arguments::parse_from(["runner"])
    }

    fn has_pair(args: &[OsString], option: &str, value: &str) -> bool {
        args.windows(2)
            .any(|pair| pair[0] == option && pair[1] == value)
    }

    fn has_flag(args: &[OsString], flag: &str) -> bool {
        args.iter().any(|arg| arg == flag)
    }

    #[test]
    fn only_an_explicit_native_target_is_forwarded() {
        assert_eq!(
            validate_target(None, "aarch64-unknown-linux-gnu").expect("default host"),
            None
        );
        assert_eq!(
            validate_target(
                Some("aarch64-unknown-linux-gnu"),
                "aarch64-unknown-linux-gnu"
            )
            .expect("explicit native target")
            .as_deref(),
            Some("aarch64-unknown-linux-gnu")
        );
        assert!(validate_target(Some("x86_64-apple-darwin"), "aarch64-unknown-linux-gnu").is_err());
    }

    #[test]
    fn default_selection_uses_cargos_host_layout() {
        let arguments = arguments();
        let build = build_arguments(&arguments, None);
        let run = nextest_arguments(&arguments, None, Path::new("/workspace"), Subcommand::Run);
        for args in [&build, &run] {
            assert!(!has_flag(args, "--target"));
        }
    }

    #[test]
    fn compiler_host_must_be_unambiguous_and_utf8() {
        assert_eq!(
            native_target(b"release: 1.88.0\nhost: aarch64-apple-darwin\n").expect("host"),
            "aarch64-apple-darwin"
        );
        assert!(native_target(b"release: 1.88.0\n").is_err());
        assert!(native_target(b"host: one\nhost: two\n").is_err());
        assert!(native_target(&[255]).is_err());
    }

    #[test]
    fn profile_and_target_are_forwarded_to_both_builds() {
        let arguments = Arguments::parse_from(["runner", "--release"]);
        let build = build_arguments(&arguments, Some("aarch64-unknown-linux-gnu"));
        let run = nextest_arguments(
            &arguments,
            Some("aarch64-unknown-linux-gnu"),
            Path::new("/workspace"),
            Subcommand::Run,
        );
        for args in [&build, &run] {
            assert!(args.contains(&OsString::from("--locked")));
            assert!(args.contains(&OsString::from("--release")));
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["--target", "aarch64-unknown-linux-gnu"])
            );
        }
    }

    #[test]
    fn support_selection_builds_only_support_and_runner_tests() {
        let arguments = Arguments::parse_from(["runner", "--suite", "support"]);
        let args = nextest_arguments(&arguments, None, Path::new("/workspace"), Subcommand::Run);
        assert!(args.contains(&OsString::from("fshell-test-support")));
        assert!(args.contains(&OsString::from("fshell-test-runner")));
        assert!(!args.contains(&OsString::from("fshell-specifications")));
        assert!(args.windows(2).any(|pair| pair == ["--no-tests", "fail"]));
        assert!(!has_flag(&args, "--filter-expr"));
    }

    #[test]
    fn containment_selection_prepares_only_its_explicit_support_target() {
        let arguments = Arguments::parse_from(["runner", "--suite", "containment"]);
        assert!(!arguments.suite.needs_shell());
        let args = nextest_arguments(&arguments, None, Path::new("/workspace"), Subcommand::Run);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--test", "namespace_containment"])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--profile", "containment"])
        );
        assert!(!args.contains(&OsString::from("fshell-specifications")));
        assert!(!args.contains(&OsString::from("--tests")));
    }

    #[test]
    fn unknown_options_and_suites_are_rejected() {
        assert!(Arguments::try_parse_from(["runner", "--unknown"]).is_err());
        assert!(Arguments::try_parse_from(["runner", "--suite", "typo"]).is_err());
    }

    #[test]
    fn filters_are_forwarded_as_a_single_expression() {
        let mut arguments = arguments();
        arguments.filter = Some("test(arithmetic) | test(invocation)".into());
        let args = nextest_arguments(&arguments, None, Path::new("/workspace"), Subcommand::Run);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--filter-expr", "test(arithmetic) | test(invocation)"])
        );
    }

    #[test]
    fn library_filter_covers_every_guarded_family() {
        for (suite, filter) in [
            (Suite::Library, library_selection_filter()),
            (Suite::All, all_selection_filter()),
        ] {
            assert!(
                filter.contains("package(=fshell-specifications)"),
                "{suite:?}"
            );
            for (package, families) in guarded_library_families() {
                assert!(
                    filter.contains(&format!("package(={package})")),
                    "{suite:?}"
                );
                for family in *families {
                    assert!(filter.contains(&format!("test({family})")), "{family}");
                }
            }
        }
        assert!(all_selection_filter().contains("!binary(=namespace_containment)"));
    }

    #[test]
    fn run_selection_uses_the_suite_filter_and_list_uses_json() {
        for (name, suite) in [("all", Suite::All), ("library", Suite::Library)] {
            let arguments = Arguments::parse_from(["runner", "--suite", name]);
            let run = nextest_arguments(&arguments, None, Path::new("/workspace"), Subcommand::Run);
            let filter = if suite == Suite::All {
                all_selection_filter()
            } else {
                library_selection_filter()
            };
            assert!(has_pair(&run, "--filter-expr", &filter), "{suite:?}");
            let list =
                nextest_arguments(&arguments, None, Path::new("/workspace"), Subcommand::List);
            assert!(has_pair(&list, "--message-format", "json"), "{suite:?}");
            assert!(!has_flag(&list, "--filter-expr"), "{suite:?}");
            assert!(!has_flag(&list, "--profile"), "{suite:?}");
            assert!(!has_flag(&list, "--no-tests"), "{suite:?}");
        }
    }

    fn listing(tests: &[(&str, &str, bool)]) -> Vec<u8> {
        let mut suites: BTreeMap<&str, serde_json::Value> = BTreeMap::new();
        for (package, name, ignored) in tests {
            let suite = suites
                .entry(package)
                .or_insert_with(|| serde_json::json!({"package-name": package, "testcases": {}}));
            suite["testcases"][name] = serde_json::json!({"ignored": ignored});
        }
        serde_json::to_vec(&serde_json::json!({"rust-suites": suites})).expect("listing JSON")
    }

    fn full_listing() -> Vec<u8> {
        let mut tests = Vec::new();
        for (package, families) in guarded_library_families() {
            for family in *families {
                tests.push((*package, format!("{family}probe"), false));
            }
        }
        let borrowed: Vec<(&str, &str, bool)> = tests
            .iter()
            .map(|(package, name, ignored)| (*package, name.as_str(), *ignored))
            .collect();
        listing(&borrowed)
    }

    #[test]
    fn listing_guard_accepts_a_complete_manifest() {
        let selection = validate_library_listing(&full_listing()).expect("complete listing");
        let families: usize = guarded_library_families()
            .iter()
            .map(|(_, families)| families.len())
            .sum();
        assert_eq!(selection.families, families);
        assert_eq!(selection.tests, families);
    }

    #[test]
    fn listing_guard_reports_missing_and_ignored_families() {
        let family = guarded_library_families()[0].1[0];
        let missing = listing(&[(guarded_library_families()[0].0, "unrelated::test", false)]);
        assert!(
            validate_library_listing(&missing)
                .expect_err("missing family")
                .to_string()
                .contains(family)
        );
        let ignored = listing(&[(guarded_library_families()[0].0, family, true)]);
        assert!(
            validate_library_listing(&ignored)
                .expect_err("ignored family")
                .to_string()
                .contains("ignored")
        );
    }

    #[test]
    fn artifact_selection_uses_cargo_records_not_directory_conventions() {
        let output = br#"{"reason":"compiler-artifact","target":{"name":"fshell","kind":["lib"]},"executable":null}
{"reason":"compiler-artifact","target":{"name":"fsh","kind":["bin"]},"executable":"/custom-target/release/fsh","fresh":true}
{"reason":"build-finished","success":true}
"#;
        assert_eq!(
            bin_artifact(output, "fsh").expect("selected executable"),
            Path::new("/custom-target/release/fsh")
        );
    }

    #[test]
    fn absent_ambiguous_relative_and_malformed_artifacts_fail() {
        assert!(bin_artifact(b"{\"reason\":\"build-finished\"}\n", "fsh").is_err());
        let duplicate = br#"{"reason":"compiler-artifact","target":{"name":"fsh","kind":["bin"]},"executable":"/one/fsh"}
{"reason":"compiler-artifact","target":{"name":"fsh","kind":["bin"]},"executable":"/two/fsh"}"#;
        assert!(bin_artifact(duplicate, "fsh").is_err());
        assert!(
            bin_artifact(br#"{"reason":"compiler-artifact","target":{"name":"fsh","kind":["bin"]},"executable":"relative/fsh"}"#, "fsh").is_err()
        );
        assert!(bin_artifact(b"not a Cargo record", "fsh").is_err());
    }

    #[test]
    fn instruments_are_selected_by_bin_name_from_one_support_build() {
        let arguments = Arguments::parse_from(["runner", "--release"]);
        let build = instrument_build_arguments(&arguments, None);
        assert!(has_pair(&build, "--package", "fshell-test-support"));
        for (name, _) in INSTRUMENTS {
            assert!(has_pair(&build, "--bin", name), "{name}");
        }
        assert!(has_flag(&build, "--release"));
        assert!(!has_flag(&build, "--features"));
        let output = br#"{"reason":"compiler-artifact","target":{"name":"argvdump","kind":["bin"]},"executable":"/t/argvdump"}
{"reason":"compiler-artifact","target":{"name":"emit","kind":["bin"]},"executable":"/t/emit"}"#;
        assert_eq!(
            bin_artifact(output, "emit").expect("emit"),
            Path::new("/t/emit")
        );
        assert!(bin_artifact(output, "fsh").is_err());
    }

    #[test]
    fn every_artifact_variable_is_distinct() {
        let mut variables: Vec<_> = artifact_variables().collect();
        let count = variables.len();
        variables.sort_unstable();
        variables.dedup();
        assert_eq!(variables.len(), count);
        assert_eq!(
            count,
            1 + INSTRUMENTS.len() + REFERENCE_SHELLS.len() + REFERENCE_UTILITIES.len()
        );
    }

    #[test]
    fn programs_resolve_only_to_absolute_executable_files() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir()?;
        let plain = directory.path().join("plain");
        std::fs::create_dir(&plain)?;
        std::fs::write(plain.join("dash"), b"")?;
        let tools = directory.path().join("tools");
        std::fs::create_dir(&tools)?;
        let dash = tools.join("dash");
        std::fs::write(&dash, b"")?;
        std::fs::set_permissions(&dash, std::fs::Permissions::from_mode(0o755))?;
        std::fs::create_dir(tools.join("bash"))?;
        let path = std::env::join_paths(["relative".as_ref(), plain.as_path(), tools.as_path()])
            .map_err(io::Error::other)?;
        assert_eq!(find_program("dash", Some(&path))?, dash);
        assert!(find_program("bash", Some(&path)).is_err());
        assert!(find_program("dash", None).is_err());
        Ok(())
    }

    #[test]
    fn reference_bash_must_report_a_supported_version() {
        assert_eq!(validate_bash_version(b"5.3").expect("bash 5.3"), (5, 3));
        assert_eq!(validate_bash_version(b"6.0\n").expect("bash 6.0"), (6, 0));
        assert!(validate_bash_version(b"5.2").is_err());
        assert!(validate_bash_version(b"3.2").is_err());
        assert!(validate_bash_version(b"5").is_err());
        assert!(validate_bash_version(b"").is_err());
    }

    #[test]
    fn a_reference_utility_that_is_a_shell_shim_is_refused() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let shell = directory.path().join("fsh");
        std::fs::write(&shell, b"")?;
        let shim = directory.path().join("ls");
        std::os::unix::fs::symlink(&shell, &shim)?;
        let dangling = directory.path().join("du");
        std::os::unix::fs::symlink(directory.path().join("gone/fsh"), &dangling)?;
        let real = directory.path().join("real");
        std::fs::write(&real, b"")?;
        let other = directory.path().join("other");
        std::os::unix::fs::symlink(&real, &other)?;

        let refusal = reject_shell_shim("ls", &shim).expect_err("a shim of the shell");
        assert!(refusal.to_string().contains("is a shim of the fsh shell"));
        assert!(reject_shell_shim("du", &dangling).is_err());
        assert!(reject_shell_shim("ls", &real).is_ok());
        assert!(reject_shell_shim("ls", &other).is_ok());
        assert!(reject_shell_shim("ls", &shell).is_ok());
        Ok(())
    }
}
