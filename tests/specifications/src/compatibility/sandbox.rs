//! One case's sandbox: the fixture every shell runs in, and the tools on its
//! `PATH`.
//!
//! Every invocation — reference shell or fsh — runs in the same absolute
//! directories with the same environment, reset to the same tree immediately
//! before it starts. Identical paths keep `$HOME`, `$PWD` and glob results
//! comparable across shells; the reset keeps one shell's effects (`> out`)
//! from reaching the next.

use super::case::Case;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ExecutionLimits, ProcessErrorKind};
use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

/// Files every case starts from, so the corpus can glob, list and read
/// without each case restating the same tree. A case's own tree replaces
/// entries with the same path.
const STANDARD_TREE: &[(&str, &str)] = &[
    ("a.txt", "alpha\n"),
    ("b.txt", "bravo\n"),
    ("c.txt", "charlie\n"),
    ("lines.txt", "first\nsecond\nthird\n"),
    ("a.rs", "fn a() {}\n"),
    ("b.rs", "fn b() {}\n"),
    ("space file.txt", "spaced\n"),
    ("empty", ""),
    ("dir/nested.txt", "nested text\n"),
    ("dir/nested.rs", "fn nested() {}\n"),
    // Cargo's marker, so directory walkers can be observed skipping `target/`.
    (
        "target/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    ),
];

/// Directories with no standard file in them.
const STANDARD_DIRECTORIES: &[&str] = &["space dir", "target/debug"];

/// Variables the corpus expands. `IFS` is deliberately absent: unset means the
/// default, which is what the cases assume.
const CORPUS_VARIABLES: &[(&str, &str)] = &[
    ("FOO", "hello"),
    ("BAR", "a b"),
    ("EMPTY", ""),
    ("NUMBER", "42"),
    ("COLON", "one:two:three"),
];

/// Per-invocation deadline. A case runs at most five invocations, which keeps
/// even an all-hanging case inside the nextest termination window.
const DEADLINE: Duration = Duration::from_secs(3);

/// How a process finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Termination {
    Exited(i32),
    Signaled(i32),
    TimedOut,
}

impl Termination {
    pub fn label(self) -> String {
        match self {
            Termination::Exited(code) => format!("exit {code}"),
            Termination::Signaled(signal) => format!("signal {signal}"),
            Termination::TimedOut => "timeout".into(),
        }
    }
}

/// A captured workspace file: its bytes, or why it could not be read.
pub type FileObservation = Result<Vec<u8>, io::ErrorKind>;

/// Everything observable about one invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub termination: Termination,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub files: BTreeMap<&'static str, FileObservation>,
}

impl Observation {
    pub fn summary(&self) -> String {
        format!(
            "{} stdout={:?} stderr={:?}",
            self.termination.label(),
            String::from_utf8_lossy(&self.stdout),
            String::from_utf8_lossy(&self.stderr)
        )
    }
}

/// The artifacts the runner prepared for the executable suite.
pub struct Artifacts {
    pub fsh: PathBuf,
    pub argvdump: PathBuf,
    pub emit: PathBuf,
    pub bash: PathBuf,
    pub dash: PathBuf,
}

impl Artifacts {
    pub fn from_runner() -> io::Result<Self> {
        Ok(Self {
            fsh: crate::shell_executable()?,
            argvdump: crate::artifact("FSHELL_TEST_ARGVDUMP")?,
            emit: crate::artifact("FSHELL_TEST_EMIT")?,
            bash: crate::artifact("FSHELL_REFERENCE_BASH")?,
            dash: crate::artifact("FSHELL_REFERENCE_DASH")?,
        })
    }
}

pub struct Sandbox {
    fixture: ShellFixture,
    /// Instruments and stubs. Outside the workspace, so no glob or listing
    /// sees them, and never reset: they are tools, not state.
    tools: TempDir,
    tree: Vec<(&'static str, &'static str)>,
}

impl Sandbox {
    pub fn new(case: &Case, artifacts: &Artifacts) -> io::Result<Self> {
        let tools = tempfile::Builder::new()
            .prefix("fshell-compatibility-tools-")
            .tempdir()?;
        std::os::unix::fs::symlink(&artifacts.argvdump, tools.path().join("argvdump"))?;
        std::os::unix::fs::symlink(&artifacts.emit, tools.path().join("emit"))?;
        for (name, script) in case.stubs {
            let path = tools.path().join(name);
            std::fs::write(&path, script)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        }
        let mut tree: Vec<_> = STANDARD_TREE
            .iter()
            .filter(|(path, _)| !case.tree.iter().any(|(own, _)| own == path))
            .copied()
            .collect();
        tree.extend_from_slice(case.tree);
        Ok(Self {
            fixture: ShellFixture::new()?,
            tools,
            tree,
        })
    }

    pub fn home(&self) -> PathBuf {
        self.fixture.home()
    }

    /// Where fsh records its routing decisions. Outside the workspace, so a
    /// case that globs `*` never observes the instrument.
    fn engine_trace(&self) -> PathBuf {
        self.fixture.state().join("engine-trace")
    }

    /// The routing record of the last invocation, if one was written.
    pub fn read_engine_trace(&self) -> io::Result<Option<String>> {
        match std::fs::read_to_string(self.engine_trace()) {
            Ok(trace) => Ok(Some(trace)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Reset the fixture, run `program args…` in it and observe the result.
    /// A deadline is an observation (the shell hung); every other process
    /// failure is an infrastructure error.
    pub fn invoke(
        &self,
        program: &Path,
        args: &[&str],
        files: &'static [&'static str],
    ) -> io::Result<Observation> {
        self.fixture.reset()?;
        for directory in STANDARD_DIRECTORIES {
            self.fixture.create_directory(directory)?;
        }
        for (path, contents) in &self.tree {
            self.fixture.create_file(path, contents.as_bytes())?;
        }
        let mut path = self.tools.path().as_os_str().to_owned();
        path.push(":/usr/bin:/bin");
        let mut command = self
            .fixture
            .command(program)
            .env("PATH", path)
            .env("NO_COLOR", "1")
            // Every shell gets it, so the environment stays identical; only
            // fsh acts on it.
            .env("FSH_ENGINE_TRACE", self.engine_trace())
            .args(args)
            .limits(ExecutionLimits {
                deadline: DEADLINE,
                ..ExecutionLimits::default()
            });
        for (name, value) in CORPUS_VARIABLES {
            command = command.env(name, value);
        }
        let (termination, stdout, stderr) = match command.run() {
            Ok(output) => {
                let termination = match (output.status.code(), output.status.signal()) {
                    (Some(code), _) => Termination::Exited(code),
                    (None, Some(signal)) => Termination::Signaled(signal),
                    (None, None) => {
                        return Err(io::Error::other(format!(
                            "unclassifiable exit status {:?}",
                            output.status
                        )));
                    }
                };
                (termination, output.capture.stdout, output.capture.stderr)
            }
            Err(error) if matches!(error.kind, ProcessErrorKind::Deadline) => (
                Termination::TimedOut,
                error.capture.stdout,
                error.capture.stderr,
            ),
            Err(error) => return Err(io::Error::other(error.to_string())),
        };
        let files = files
            .iter()
            .map(|path| (*path, self.fixture.read_file(path).map_err(|e| e.kind())))
            .collect();
        Ok(Observation {
            termination,
            stdout,
            stderr,
            files,
        })
    }

    pub fn close(self) -> io::Result<()> {
        self.fixture.close()?;
        self.tools.close()
    }
}
