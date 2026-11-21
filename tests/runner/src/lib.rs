// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Orchestration data and guards shared by the runner and its fault probe.
//!
//! Selection is explicit. Suites name their packages and test targets, curated
//! crate-local replacement families live here (not in nextest profiles), Cargo
//! metadata must classify every specification target and keep the `full`
//! feature lists in parity, and a machine-readable listing must show a live
//! test for every curated family before anything executes. A renamed or
//! deleted family therefore fails the run instead of silently dropping
//! coverage.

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
    /// Build and test all optional shell features.
    #[arg(long)]
    pub full: bool,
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
];
/// The line editor's own models: what a keystroke does to a list whose rows the
/// widget windows, how a scroll offset is clamped, what a click on the prompt
/// points at, and how terminal output is highlighted, styled and captured as
/// text.
const REPL_LIBRARY_FAMILIES: &[&str] = &[
    "autocomplete::custom::tests::",
    "fixes::",
    "format::tests::",
    "ftui::ansi::tests::",
    "ftui::buffer::tests::",
    "ftui::capture::tests::",
    "ftui::click::tests::",
    "ftui::history_explorer::tests::",
    "ftui::render::tests::",
    "highlighter::tests::",
    "tui::lens::tests::",
    "tui::components::scrollable_pane::tests::",
];

/// The binary's own command line, start-up state handoff and panic report.
/// A family selects every test whose path contains it, so `tests::` takes in
/// `cli::tests::` too.
const SHELL_LIBRARY_FAMILIES: &[&str] = &["tests::"];

/// Text operations' character counting and line framing.
const BUILTINS_LIBRARY_FAMILIES: &[&str] = &["string_ops::tests::"];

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
    if arguments.full {
        args.extend(["--features".into(), "full".into()]);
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
    if arguments.full {
        args.extend(["--features".into(), "fshell-specifications/full".into()]);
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
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
    kind: Vec<String>,
}

/// Validate the specification target inventory and the feature parity between
/// the root package and the specification package in one metadata pass.
pub fn validate_package_metadata(output: &[u8]) -> io::Result<()> {
    let metadata: CargoMetadata = serde_json::from_slice(output)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    validate_specification_targets(&metadata)?;
    validate_feature_parity(&metadata)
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

/// Every plain feature enabled by the root `full` selection must also be a
/// feature of the specification package with the identical builtin forwarding.
/// Without this, `--full` could silently test a smaller feature set.
fn validate_feature_parity(metadata: &CargoMetadata) -> io::Result<()> {
    let root = unique_package(metadata, "fshell")?;
    let specifications = unique_package(metadata, "fshell-specifications")?;
    let root_full = root
        .features
        .get("full")
        .ok_or_else(|| io::Error::other("fshell must define a full feature"))?;
    let specification_full = specifications
        .features
        .get("full")
        .ok_or_else(|| io::Error::other("fshell-specifications must define a full feature"))?;
    for feature in root_full {
        // `dep:` and crate-relative forwards are wiring, not feature names.
        if feature.contains('/') || feature.contains(':') {
            continue;
        }
        if !specification_full.contains(feature) {
            return Err(io::Error::other(format!(
                "feature parity: fshell full enables {feature}, fshell-specifications full does not"
            )));
        }
        let forwards = |package: &MetadataPackage| -> Vec<String> {
            package
                .features
                .get(feature)
                .into_iter()
                .flatten()
                .filter(|value| value.starts_with("fshell-builtins/"))
                .cloned()
                .collect()
        };
        let root_forwards = forwards(root);
        let specification_forwards = forwards(specifications);
        if root_forwards != specification_forwards {
            return Err(io::Error::other(format!(
                "feature parity: {feature} forwards {root_forwards:?} in fshell versus {specification_forwards:?} in fshell-specifications"
            )));
        }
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
];

/// Reference shells the compatibility specifications judge fsh against, as
/// (program name, variable carrying its resolved absolute path). Both are
/// mandatory: a missing oracle fails the run instead of weakening the verdict.
pub const REFERENCE_SHELLS: &[(&str, &str)] = &[
    ("bash", "FSHELL_REFERENCE_BASH"),
    ("dash", "FSHELL_REFERENCE_DASH"),
];

/// Oldest bash whose POSIX mode and extensions the corpus is written against.
pub const MINIMUM_BASH_MAJOR: u32 = 5;

/// Every variable through which the runner hands an artifact to a test. A
/// selection that does not prepare them must not inherit a caller's values.
pub fn artifact_variables() -> impl Iterator<Item = &'static str> {
    std::iter::once(EXECUTABLE_VARIABLE)
        .chain(INSTRUMENTS.iter().map(|(_, variable)| *variable))
        .chain(REFERENCE_SHELLS.iter().map(|(_, variable)| *variable))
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
                "{name} is required as a reference shell for executable specifications \
                 and was not found on PATH"
            ))
        })
}

/// Arguments that make bash report only its major version, `BASH_VERSINFO[0]`.
pub const BASH_VERSION_PROBE: [&str; 4] = [
    "--noprofile",
    "--norc",
    "-c",
    "printf %s \"${BASH_VERSINFO[0]}\"",
];

/// Validate the probe's output against [`MINIMUM_BASH_MAJOR`].
pub fn validate_bash_major(output: &[u8]) -> io::Result<u32> {
    let major = std::str::from_utf8(output)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .ok_or_else(|| io::Error::other("reference bash did not report its version"))?;
    if major < MINIMUM_BASH_MAJOR {
        return Err(io::Error::other(format!(
            "reference bash {major} is too old; bash {MINIMUM_BASH_MAJOR} or newer must come first on PATH"
        )));
    }
    Ok(major)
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
    fn profile_target_and_full_features_are_forwarded_to_both_builds() {
        let arguments = Arguments::parse_from(["runner", "--release", "--full"]);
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
        assert!(build.windows(2).any(|pair| pair == ["--features", "full"]));
        assert!(
            run.windows(2)
                .any(|pair| pair == ["--features", "fshell-specifications/full"])
        );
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

    fn metadata(
        root_full: &str,
        specs_full: &str,
        root_sandbox: &str,
        specs_sandbox: &str,
    ) -> Vec<u8> {
        format!(
            r#"{{"packages":[
                {{"name":"fshell","targets":[],"features":{{"full":{root_full},"sandbox":{root_sandbox}}}}},
                {{"name":"fshell-specifications","targets":[],"features":{{"full":{specs_full},"sandbox":{specs_sandbox}}}}}
            ]}}"#
        )
        .into_bytes()
    }

    #[test]
    fn feature_parity_accepts_mirrored_builtin_forwarding() {
        let output = metadata(
            r#"["sandbox"]"#,
            r#"["sandbox"]"#,
            r#"["fshell-builtins/sandbox","fshell-repl/sandbox"]"#,
            r#"["fshell-builtins/sandbox"]"#,
        );
        validate_feature_parity(
            &serde_json::from_slice::<CargoMetadata>(&output).expect("metadata"),
        )
        .expect("parity");
    }

    #[test]
    fn feature_parity_rejects_missing_names_and_forwarding() {
        let missing = metadata(
            r#"["sandbox","replace"]"#,
            r#"["sandbox"]"#,
            r#"[]"#,
            r#"[]"#,
        );
        let error = validate_feature_parity(
            &serde_json::from_slice::<CargoMetadata>(&missing).expect("metadata"),
        )
        .expect_err("missing feature");
        assert!(error.to_string().contains("replace"), "{error}");

        let forward = metadata(
            r#"["sandbox"]"#,
            r#"["sandbox"]"#,
            r#"["fshell-builtins/sandbox"]"#,
            r#"[]"#,
        );
        let error = validate_feature_parity(
            &serde_json::from_slice::<CargoMetadata>(&forward).expect("metadata"),
        )
        .expect_err("missing forwarding");
        assert!(
            error.to_string().contains("fshell-builtins/sandbox"),
            "{error}"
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
        let arguments = Arguments::parse_from(["runner", "--release", "--full"]);
        let build = instrument_build_arguments(&arguments, None);
        assert!(has_pair(&build, "--package", "fshell-test-support"));
        for (name, _) in INSTRUMENTS {
            assert!(has_pair(&build, "--bin", name), "{name}");
        }
        assert!(has_flag(&build, "--release"));
        // Instruments carry no shell features; `--full` must not reach them.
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
        assert_eq!(count, 1 + INSTRUMENTS.len() + REFERENCE_SHELLS.len());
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
    fn reference_bash_must_report_a_supported_major_version() {
        assert_eq!(validate_bash_major(b"5").expect("bash 5"), 5);
        assert_eq!(validate_bash_major(b"6\n").expect("bash 6"), 6);
        assert!(validate_bash_major(b"3").is_err());
        assert!(validate_bash_major(b"").is_err());
        assert!(validate_bash_major(b"5.2").is_err());
    }
}
