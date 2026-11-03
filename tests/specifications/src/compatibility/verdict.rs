//! Expectations, comparisons and the strict verdict of one case.

use super::case::{Case, Engine, Oracle, Stderr};
use super::sandbox::{FileObservation, Observation, Termination};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

/// A failed case, rendered with everything needed to reproduce it. `Debug`
/// is the report itself, because that is what the test harness prints.
pub struct Failure(String);

impl fmt::Debug for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Failure {
    pub(super) fn infrastructure(name: &str, error: std::io::Error) -> Self {
        Self(format!(
            "\ncompatibility case {name} could not run: {error}\n"
        ))
    }

    pub(super) fn misdeclared(name: &str, reason: &str) -> Self {
        Self(format!(
            "\ncompatibility case {name} is misdeclared: {reason}\n"
        ))
    }

    pub(super) fn disagreement(
        name: &str,
        case: &Case,
        observed: Vec<(&'static str, Observation)>,
    ) -> Self {
        let mut out = header(name, case, &oracle_label(case, &observed));
        out.push_str(
            "\nthe reference shells disagree, so the case observes behaviour POSIX leaves \
             unspecified; rewrite it to observe only what POSIX defines:\n",
        );
        for (label, observation) in &observed {
            let _ = writeln!(out, "  - {label}: {}", observation.summary());
        }
        Self(out)
    }
}

/// What every engine must reproduce.
pub(super) struct Expectation {
    termination: Termination,
    stdout: Vec<u8>,
    stderr: ExpectedStderr,
    /// Captured files, when the expectation came from a shell that ran.
    files: Option<BTreeMap<&'static str, FileObservation>>,
    /// The shells that produced it, primary first; empty for a literal.
    references: Vec<&'static str>,
}

/// Standard error as an expectation knows it.
enum ExpectedStderr {
    /// What a reference shell wrote.
    Bytes(Vec<u8>),
    /// A literal states only whether a diagnostic is due, never its wording.
    Diagnostic(bool),
}

impl Expectation {
    pub(super) fn literal(stdout: String, exit: i32, diagnostic: bool) -> Self {
        Self {
            termination: Termination::Exited(exit),
            stdout: stdout.into_bytes(),
            stderr: ExpectedStderr::Diagnostic(diagnostic),
            files: None,
            references: Vec::new(),
        }
    }

    fn observed(observation: &Observation, references: Vec<&'static str>) -> Self {
        Self {
            termination: observation.termination,
            stdout: observation.stdout.clone(),
            stderr: ExpectedStderr::Bytes(observation.stderr.clone()),
            files: Some(observation.files.clone()),
            references,
        }
    }

    /// The references' shared result, or their observations when they differ
    /// in anything the case compares.
    pub(super) fn agreed(
        stderr: Stderr,
        observed: Vec<(&'static str, Observation)>,
    ) -> Result<Self, Vec<(&'static str, Observation)>> {
        let references = observed.iter().map(|(label, _)| *label).collect();
        let primary = Self::observed(&observed[0].1, references);
        if observed[1..]
            .iter()
            .any(|(_, other)| difference(&primary, other, stderr).is_some())
        {
            return Err(observed);
        }
        Ok(primary)
    }

    fn summary(&self) -> String {
        let stderr = match &self.stderr {
            ExpectedStderr::Bytes(bytes) => format!("{:?}", String::from_utf8_lossy(bytes)),
            ExpectedStderr::Diagnostic(true) => "<a diagnostic>".into(),
            ExpectedStderr::Diagnostic(false) => "<none>".into(),
        };
        format!(
            "{} stdout={:?} stderr={stderr}",
            self.termination.label(),
            String::from_utf8_lossy(&self.stdout)
        )
    }
}

/// Why fsh's observation differs from the expectation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MismatchClass {
    Timeout,
    /// fsh refused the syntax where the reference ran it: a capability gap,
    /// not a wrong result.
    UnsupportedSyntax,
    Crash,
    Signal,
    ExitStatus,
    Stdout,
    Stderr,
    Filesystem,
}

pub(super) struct Mismatch {
    class: MismatchClass,
    detail: String,
}

/// Substrings by which fsh reports syntax it declines rather than mis-runs.
const UNSUPPORTED_MARKERS: &[&str] = &[
    "not supported",
    "unsupported",
    "not implemented",
    "unimplemented",
    "posix parse error",
];

/// The first difference between `expected` and `actual`, by priority: a hang
/// is a hang, a refusal is a gap, and only then do statuses and bytes count.
fn difference(expected: &Expectation, actual: &Observation, stderr: Stderr) -> Option<Mismatch> {
    let mismatch = |class, detail: String| Some(Mismatch { class, detail });
    if actual.termination == Termination::TimedOut && expected.termination != Termination::TimedOut
    {
        return mismatch(
            MismatchClass::Timeout,
            "did not finish before its deadline".into(),
        );
    }
    if expected.termination == Termination::Exited(0) {
        let lower = String::from_utf8_lossy(&actual.stderr).to_lowercase();
        if let Some(marker) = UNSUPPORTED_MARKERS.iter().find(|m| lower.contains(*m)) {
            return mismatch(
                MismatchClass::UnsupportedSyntax,
                format!("reported unsupported syntax ({marker:?}) where the reference succeeded"),
            );
        }
    }
    if actual.termination != expected.termination {
        let class = match actual.termination {
            Termination::Signaled(_) if actual.stdout.is_empty() => MismatchClass::Crash,
            Termination::Signaled(_) => MismatchClass::Signal,
            _ => MismatchClass::ExitStatus,
        };
        return mismatch(
            class,
            format!(
                "expected {}, got {}",
                expected.termination.label(),
                actual.termination.label()
            ),
        );
    }
    if actual.stdout != expected.stdout {
        return mismatch(
            MismatchClass::Stdout,
            format!(
                "stdout\n        expected {:?}\n        actual   {:?}",
                String::from_utf8_lossy(&expected.stdout),
                String::from_utf8_lossy(&actual.stdout)
            ),
        );
    }
    let stderr_differs = match (&expected.stderr, stderr) {
        (ExpectedStderr::Bytes(bytes), Stderr::Exact) => actual.stderr != *bytes,
        (ExpectedStderr::Bytes(bytes), Stderr::Presence) => {
            actual.stderr.is_empty() != bytes.is_empty()
        }
        (ExpectedStderr::Diagnostic(due), _) => actual.stderr.is_empty() == *due,
    };
    if stderr_differs {
        return mismatch(
            MismatchClass::Stderr,
            format!(
                "stderr ({stderr:?})\n        expected {}\n        actual   {:?}",
                expected.summary(),
                String::from_utf8_lossy(&actual.stderr)
            ),
        );
    }
    if let Some(files) = &expected.files
        && actual.files != *files
    {
        return mismatch(
            MismatchClass::Filesystem,
            format!(
                "files\n        expected {files:?}\n        actual   {:?}",
                actual.files
            ),
        );
    }
    None
}

/// The routing decision fsh recorded first: the top-level input's. Later
/// lines come from child shells a POSIX script starts.
pub(super) struct Trace {
    engine: String,
    reason: String,
}

impl Trace {
    pub(super) fn parse(trace: &str) -> Option<Self> {
        let line = trace.lines().find(|line| !line.trim().is_empty())?;
        let field = |key: &str| {
            line.split_whitespace()
                .find_map(|field| field.strip_prefix(key))
                .map(str::to_owned)
        };
        Some(Self {
            engine: field("engine=")?,
            reason: field("reason=").unwrap_or_default(),
        })
    }
}

pub(super) struct EngineResult {
    engine: Engine,
    observation: Observation,
    mismatch: Option<Mismatch>,
    /// For a routed auto-mode case: the trace when it names another engine
    /// or nothing at all. A required decision must be observed.
    misrouted: Option<Option<Trace>>,
}

impl EngineResult {
    pub(super) fn judge(
        case: &Case,
        engine: Engine,
        expectation: &Expectation,
        observation: Observation,
        trace: Option<Trace>,
    ) -> Self {
        let mismatch = difference(expectation, &observation, case.stderr);
        let misrouted = match case.route {
            Some(route) if engine == Engine::Auto => match trace {
                Some(trace) if trace.engine == route.trace_name() => None,
                other => Some(other),
            },
            _ => None,
        };
        Self {
            engine,
            observation,
            mismatch,
            misrouted,
        }
    }
}

/// Fail on every surprise: an unmarked mismatch, a misroute, or a marked
/// engine that now passes.
pub(super) fn conclude(
    name: &str,
    case: &Case,
    expectation: &Expectation,
    results: &[EngineResult],
) -> Result<(), Failure> {
    let marked = |engine| {
        case.known_failure
            .is_some_and(|known| known.engines.contains(&engine))
    };
    let mut out = String::new();
    for result in results {
        match (&result.mismatch, marked(result.engine)) {
            (Some(mismatch), false) => {
                let _ = writeln!(
                    out,
                    "  - {} [{:?}]\n      expected: {}\n      actual  : {}\n      detail  : {}",
                    result.engine.label(),
                    mismatch.class,
                    expectation.summary(),
                    result.observation.summary(),
                    mismatch.detail
                );
            }
            (None, true) => {
                let _ = writeln!(
                    out,
                    "  - {} now matches; remove its known_failure marker",
                    result.engine.label()
                );
            }
            (Some(_), true) | (None, false) => {}
        }
        if let (Some(trace), Some(route)) = (&result.misrouted, case.route) {
            let observed = trace.as_ref().map_or_else(
                || "no routing decision was recorded".to_string(),
                |trace| format!("ran {} (reason={})", trace.engine, trace.reason),
            );
            let _ = writeln!(
                out,
                "  - {} must run in the {} engine; {observed}",
                result.engine.label(),
                route.trace_name()
            );
        }
    }
    // A marker for an engine the case never runs can never be satisfied.
    if let Some(known) = case.known_failure {
        for engine in known.engines {
            if !case.engines.contains(engine) {
                let _ = writeln!(
                    out,
                    "  - known_failure names {} but the case does not run it",
                    engine.label()
                );
            }
        }
    }
    if out.is_empty() {
        return Ok(());
    }
    let mut report = header(name, case, &label(case, &expectation.references));
    report.push_str("\nunexpected results:\n");
    report.push_str(&out);
    report.push_str("\nreproduce:\n");
    for result in results {
        let flags = result.engine.flags().join(" ");
        let _ = writeln!(
            report,
            "    FSH_ENGINE_TRACE=/dev/stderr fsh {flags}{}-c {}",
            if flags.is_empty() { "" } else { " " },
            shell_quote(case.script)
        );
    }
    Err(Failure(report))
}

fn header(name: &str, case: &Case, oracle: &str) -> String {
    let mut out = format!("\n=== compatibility mismatch: {name} ===\n");
    let _ = writeln!(out, "oracle : {oracle}");
    let _ = writeln!(out, "script :\n    {}", case.script.replace('\n', "\n    "));
    if let Some(route) = case.route {
        let _ = writeln!(
            out,
            "routing: auto mode must run this in {}",
            route.trace_name()
        );
    }
    if let Some(known) = case.known_failure {
        let _ = writeln!(out, "known  : {} — {}", known.id, known.reason);
    }
    out
}

fn oracle_label(case: &Case, observed: &[(&'static str, Observation)]) -> String {
    let names: Vec<_> = observed.iter().map(|(label, _)| *label).collect();
    label(case, &names)
}

fn label(case: &Case, references: &[&'static str]) -> String {
    match case.oracle {
        Oracle::Expect { .. } => "literal expectation".into(),
        _ => references.join(" + "),
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observed(code: i32, stdout: &str, stderr: &str) -> Observation {
        Observation {
            termination: Termination::Exited(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
            files: BTreeMap::new(),
        }
    }

    fn reference(observation: &Observation) -> Expectation {
        Expectation::observed(observation, vec!["bash --posix"])
    }

    fn class(
        expected: &Expectation,
        actual: &Observation,
        stderr: Stderr,
    ) -> Option<MismatchClass> {
        difference(expected, actual, stderr).map(|mismatch| mismatch.class)
    }

    #[test]
    fn a_hang_and_a_refusal_outrank_status_and_bytes() {
        let expected = reference(&observed(0, "x\n", ""));
        let mut hung = observed(0, "", "");
        hung.termination = Termination::TimedOut;
        assert_eq!(
            class(&expected, &hung, Stderr::Presence),
            Some(MismatchClass::Timeout)
        );
        let refused = observed(2, "", "posix parse error: unsupported");
        assert_eq!(
            class(&expected, &refused, Stderr::Presence),
            Some(MismatchClass::UnsupportedSyntax)
        );
        assert_eq!(
            class(&expected, &observed(1, "x\n", ""), Stderr::Presence),
            Some(MismatchClass::ExitStatus)
        );
        assert_eq!(
            class(&expected, &observed(0, "y\n", ""), Stderr::Presence),
            Some(MismatchClass::Stdout)
        );
    }

    #[test]
    fn stderr_presence_ignores_wording_but_not_a_missing_or_spurious_diagnostic() {
        let silent = reference(&observed(1, "", ""));
        let noisy = reference(&observed(1, "", "bash: nope\n"));
        assert_eq!(
            class(&noisy, &observed(1, "", "fsh: no\n"), Stderr::Presence),
            None
        );
        assert_eq!(
            class(&silent, &observed(1, "", "fsh: no\n"), Stderr::Presence),
            Some(MismatchClass::Stderr)
        );
        assert_eq!(
            class(&noisy, &observed(1, "", ""), Stderr::Presence),
            Some(MismatchClass::Stderr)
        );
        assert_eq!(
            class(&noisy, &observed(1, "", "fsh: no\n"), Stderr::Exact),
            Some(MismatchClass::Stderr)
        );
        let literal = Expectation::literal(String::new(), 1, true);
        assert_eq!(
            class(&literal, &observed(1, "", "fsh: no\n"), Stderr::Presence),
            None
        );
        assert_eq!(
            class(&literal, &observed(1, "", ""), Stderr::Presence),
            Some(MismatchClass::Stderr)
        );
    }

    #[test]
    fn references_must_agree_on_everything_compared() {
        let agreeing = vec![
            ("bash --posix", observed(0, "a\n", "")),
            ("dash", observed(0, "a\n", "")),
        ];
        assert!(Expectation::agreed(Stderr::Presence, agreeing).is_ok());
        let status = vec![
            ("bash --posix", observed(1, "", "bash: x\n")),
            ("dash", observed(2, "", "dash: x\n")),
        ];
        assert!(Expectation::agreed(Stderr::Presence, status).is_err());
        let wording = vec![
            ("bash --posix", observed(1, "", "bash: x\n")),
            ("dash", observed(1, "", "dash: x\n")),
        ];
        assert!(Expectation::agreed(Stderr::Presence, wording).is_ok());
    }

    fn verdict(case: Case, actual: Observation, trace: Option<&str>) -> Result<(), Failure> {
        let expectation = reference(&observed(0, "ok\n", ""));
        let results: Vec<_> = case
            .engines
            .iter()
            .map(|engine| {
                EngineResult::judge(
                    &case,
                    *engine,
                    &expectation,
                    actual.clone(),
                    trace.and_then(Trace::parse),
                )
            })
            .collect();
        conclude("case", &case, &expectation, &results)
    }

    #[test]
    fn known_failures_are_strict_in_both_directions() {
        let right = observed(0, "ok\n", "");
        let wrong = observed(0, "no\n", "");
        let case = Case::posix_only("true");
        assert!(verdict(case, right.clone(), None).is_ok());
        assert!(verdict(case, wrong.clone(), None).is_err());
        let marked = case.known_failure("bug", "reason", &[Engine::Posix]);
        assert!(verdict(marked, wrong, None).is_ok());
        assert!(verdict(marked, right.clone(), None).is_err());
        let unrun = case.known_failure("bug", "reason", &[Engine::Native]);
        assert!(verdict(unrun, right, None).is_err());
    }

    #[test]
    fn auto_mode_must_be_observed_taking_the_required_engine() {
        let right = observed(0, "ok\n", "");
        let routed = Case::posix("true")
            .engines(&[Engine::Auto])
            .expect_engine(Engine::Posix);
        assert!(verdict(routed, right.clone(), Some("engine=posix reason=x")).is_ok());
        assert!(verdict(routed, right.clone(), Some("engine=native reason=x")).is_err());
        assert!(verdict(routed, right.clone(), None).is_err());
        // Only the first line is the top-level decision.
        let nested = "engine=posix reason=x\nengine=native reason=child\n";
        assert!(verdict(routed, right, Some(nested)).is_ok());
    }
}
