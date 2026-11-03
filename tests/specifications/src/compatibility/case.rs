//! What a compatibility case is: a script, the engines it runs in, and how its
//! correct behaviour is established.

/// A way of invoking fsh.
///
/// The two engines are separate implementations, so a case names each one it
/// covers: a script can be right in one and wrong in the other, and success in
/// one must never hide a defect in the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// `--native`: the fsh language only.
    Native,
    /// `--posix`: the POSIX frontend.
    Posix,
    /// No flag: fsh routes each input to an engine. This is what a coding
    /// agent actually gets.
    Auto,
}

impl Engine {
    pub(crate) fn flags(self) -> &'static [&'static str] {
        match self {
            Engine::Native => &["--native"],
            Engine::Posix => &["--posix"],
            Engine::Auto => &[],
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Engine::Native => "native (fsh --native)",
            Engine::Posix => "posix (fsh --posix)",
            Engine::Auto => "auto (fsh)",
        }
    }

    /// The name the router records in `FSH_ENGINE_TRACE`. Auto is the absence
    /// of a choice, never a recorded decision.
    pub(crate) fn trace_name(self) -> &'static str {
        match self {
            Engine::Native => "native",
            Engine::Posix => "posix",
            Engine::Auto => "auto",
        }
    }
}

/// How a case's expected behaviour is established.
#[derive(Clone, Copy, Debug)]
pub enum Oracle {
    /// `bash --posix` and `dash` must agree; their shared result is expected.
    /// A disagreement fails the case: it observes something POSIX leaves
    /// unspecified and must be rewritten to observe only what POSIX defines.
    Posix,
    /// `bash --posix` alone, for syntax bash accepts in POSIX mode but a
    /// strict POSIX shell rightly rejects (`<<<`, `[[ ]]`).
    BashPosix,
    /// Plain `bash`, for extensions bash's own POSIX mode rejects (`<( )`)
    /// and for the bash-shaped commands agents emit.
    Bash,
    /// A literal expectation, for native behaviour no reference shell models.
    /// `{HOME}` in `stdout` is replaced by the fixture's home directory.
    /// `diagnostic` says whether stderr must carry one; its wording is fsh's.
    Expect {
        stdout: &'static str,
        exit: i32,
        diagnostic: bool,
    },
}

/// How a case judges standard error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stderr {
    /// fsh writes diagnostics exactly when the expectation does. Wording is
    /// shell-specific, but a spurious or a missing diagnostic is a defect.
    Presence,
    /// fsh's stderr bytes equal the expectation's, for output a deterministic
    /// instrument (`emit`) produced rather than a shell's own diagnostic.
    Exact,
}

/// A case that fails today for a recorded reason.
///
/// Strict: the listed engines must still fail. One that starts passing fails
/// the case until the marker is removed, so a defect can neither regress
/// silently nor be fixed while the corpus still claims it is open.
#[derive(Clone, Copy, Debug)]
pub struct KnownFailure {
    pub id: &'static str,
    pub reason: &'static str,
    pub engines: &'static [Engine],
}

/// One compatibility case. Its name is the test that declares it.
#[derive(Clone, Copy, Debug)]
pub struct Case {
    pub(crate) script: &'static str,
    pub(crate) engines: &'static [Engine],
    pub(crate) oracle: Oracle,
    pub(crate) stderr: Stderr,
    /// Workspace files whose bytes are part of the outcome.
    pub(crate) files: &'static [&'static str],
    /// Workspace files written before every invocation, after the standard tree.
    pub(crate) tree: &'static [(&'static str, &'static str)],
    /// Executable stand-ins put on `PATH` ahead of the system directories.
    pub(crate) stubs: &'static [(&'static str, &'static str)],
    pub(crate) known_failure: Option<KnownFailure>,
    /// The engine auto mode must choose.
    pub(crate) route: Option<Engine>,
    /// A builder combination that cannot mean anything; fails the case.
    pub(crate) misdeclared: Option<&'static str>,
}

impl Case {
    /// A POSIX case, run in `--posix` and in auto mode so a routing or native
    /// defect is caught as well as a POSIX-frontend one.
    pub const fn posix(script: &'static str) -> Self {
        Self {
            script,
            engines: &[Engine::Posix, Engine::Auto],
            oracle: Oracle::Posix,
            stderr: Stderr::Presence,
            files: &[],
            tree: &[],
            stubs: &[],
            known_failure: None,
            route: None,
            misdeclared: None,
        }
    }

    /// A POSIX case for the POSIX frontend only.
    pub const fn posix_only(script: &'static str) -> Self {
        Self::posix(script).engines(&[Engine::Posix])
    }

    /// A native-engine case with a literal expectation.
    pub const fn native(script: &'static str, stdout: &'static str, exit: i32) -> Self {
        Self {
            oracle: Oracle::Expect {
                stdout,
                exit,
                diagnostic: false,
            },
            engines: &[Engine::Native],
            ..Self::posix(script)
        }
    }

    /// A bash-shaped command as an agent emits it: auto mode, plain bash.
    pub const fn agent(script: &'static str) -> Self {
        Self {
            oracle: Oracle::Bash,
            engines: &[Engine::Auto],
            ..Self::posix(script)
        }
    }

    pub const fn engines(mut self, engines: &'static [Engine]) -> Self {
        self.engines = engines;
        self
    }

    pub const fn files(mut self, files: &'static [&'static str]) -> Self {
        self.files = files;
        self
    }

    pub const fn tree(mut self, tree: &'static [(&'static str, &'static str)]) -> Self {
        self.tree = tree;
        self
    }

    pub const fn stubs(mut self, stubs: &'static [(&'static str, &'static str)]) -> Self {
        self.stubs = stubs;
        self
    }

    /// A literal expectation that includes a diagnostic on stderr. Only a
    /// literal states this: a reference shell's own stderr is its expectation.
    pub const fn expect_diagnostic(mut self) -> Self {
        if let Oracle::Expect { stdout, exit, .. } = self.oracle {
            self.oracle = Oracle::Expect {
                stdout,
                exit,
                diagnostic: true,
            };
        } else {
            self.misdeclared = Some("expect_diagnostic() applies only to a literal expectation");
        }
        self
    }

    pub const fn exact_stderr(mut self) -> Self {
        self.stderr = Stderr::Exact;
        self
    }

    pub const fn bash_posix_only(mut self) -> Self {
        self.oracle = Oracle::BashPosix;
        self
    }

    pub const fn bash_only(mut self) -> Self {
        self.oracle = Oracle::Bash;
        self
    }

    pub const fn known_failure(
        mut self,
        id: &'static str,
        reason: &'static str,
        engines: &'static [Engine],
    ) -> Self {
        self.known_failure = Some(KnownFailure {
            id,
            reason,
            engines,
        });
        self
    }

    /// Require auto mode to run this script in `engine`, so a case cannot pass
    /// by producing the right bytes through the wrong engine.
    pub const fn expect_engine(mut self, engine: Engine) -> Self {
        self.route = Some(engine);
        self
    }
}
